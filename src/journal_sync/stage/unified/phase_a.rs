use super::*;
const AFTER: &str = "ep_88428e3d0cdb4315:12";
const IDS: [&str; 4] = [
    "ra_d01d2c3483a14846818b8251",
    "ra_1f3a374c2a6a4632904737a8",
    "ra_ea2557c2d3c44707a096c9c3",
    "ra_13a9a029882147978ffdb074",
];
pub(super) fn check_after(db: &Archive, old: &Archive) -> Result<()> {
    ensure!(
        db.committed()?.context("no cursor")?.cursor == AFTER && db.pending()?.is_none(),
        "unexpected cursor"
    );
    for k in ["messages", "todos", "category_corrections"] {
        ensure!(db.all(k)? == old.all(k)?, "unexpected change {k}");
    }
    ensure!(
        db.p1_attachment_refs()? == old.p1_attachment_refs()?,
        "refs"
    );
    let cards = db.all("cards")?;
    ensure!(
        cards.len() == 5
            && cards.iter().any(|c| c["id"] == 5
                && c["status"] == "replied"
                && c["actioned_source"] == "web"
                && c["actioned_at"] == "2026-12-23T22:49:12+08:00"),
        "card 5 state"
    );
    for c in old.all("cards")? {
        ensure!(c["id"] == 5 || cards.contains(&c), "other cards changed");
    }
    let replies = db.all("reply_logs")?;
    let audits = db.all("audit_logs")?;
    ensure!(
        replies.len() == 6
            && audits.len() == 5
            && old.all("reply_logs")?.iter().all(|r| replies.contains(r))
            && old.all("audit_logs")?.iter().all(|r| audits.contains(r)),
        "historical rows"
    );
    for (i, id) in IDS.iter().enumerate() {
        let r = replies
            .iter()
            .find(|r| r["reply_attempt_id"] == *id)
            .context("missing attempt")?;
        let a = audits
            .iter()
            .find(|a| a["details"]["reply_attempt_id"] == *id)
            .context("missing audit")?;
        ensure!(
            a["id"] == i + 2 && a["action"] == "reply_card" && a["details"]["ok"] == (i == 3),
            "audit mismatch"
        );
        ensure!(
            r["id"] == i + 3
                && r["card_id"] == 5
                && r["status"] == if i == 3 { "sent" } else { "failed" },
            "attempt mismatch"
        );
        ensure!(
            r["open_task_id"]
                == [
                    "",
                    "MOCK_TASK_FAIL_2_cdbc50fe0d",
                    "MOCK_TASK_FAIL_3_8e01e66229",
                    "MOCK_TASK_4_36c06c7c03"
                ][i],
            "reply task id"
        );
        match i {
            0 => ensure!(r["send_status"] == "TIMEOUT", "timeout"),
            1 | 2 => ensure!(
                r["content"] == "统一联调同秒失败重试"
                    && r["created_at"] == "2026-12-23T22:45:00+08:00",
                "retries"
            ),
            _ => ensure!(r["send_status"] == "SUCCESS", "final success"),
        }
    }
    ensure!(
        db.history("reply_logs")?.len() == 6 && db.timeline("", "", 100, 0)?.len() == 12,
        "diary count"
    );
    for (source, search, count) in [
        (Origin::Failed, "", 5),
        (Origin::Sent, "", 1),
        (Origin::Failed, "统一联调同秒失败重试", 2),
    ] {
        ensure!(
            db.filtered_timeline("", search, source, 100, 0)?.len() == count,
            "journal filters"
        );
    }
    Ok(())
}
pub(super) fn login() -> Result<Login> {
    let arch = Login::archive(ARCH).map_err(|_| anyhow::anyhow!("missing archive session"))?;
    ensure!(
        arch.site.web() == ROOT
            && isolation::check_stage(&arch, &AtomicBool::new(false))? == State::Ready,
        "mock gate"
    );
    Ok(arch)
}
#[test]
#[ignore = "GET only, unified mock, after reply-retries"]
fn phase_a_delta() -> Result<()> {
    let root = root()?;
    let old = Archive::reader(root.join("journal-baseline-4.sqlite"))?;
    archive_baseline(&old)?;
    let auth = login()?;
    let session = Session::start(&root, ARCH)?;
    let mut db = Archive::open(session.path())?;
    let mut replay = Archive::open(":memory:")?;
    ensure!(
        pull(&mut replay, &auth, 3, 3)? == (Status::Updated, vec![0], 2),
        "independent snapshot"
    );
    check_after(&replay, &old)?;
    println!(
        "PASS fresh snapshot at 12, audit/attempt pairs, 5 failed + 1 sent, 12 journal entries"
    );
    let pause = AtomicBool::new(false);
    let mut seq = 5usize;
    let mut pages = vec![];
    if db.committed()?.context("missing run")?.cursor != CURSOR {
        let path = root.join(format!("recheck-{}.sqlite", std::process::id()));
        ensure!(!path.exists(), "recheck path occupied");
        std::fs::copy(root.join("journal-baseline-4.sqlite"), &path)?;
        db = Archive::open(path)?;
    }
    archive_baseline(&db)?;
    let state = sync(&mut db, &pause, 3, 4, |path| {
        ensure!(
            path.starts_with("/api/v1/sync/changes?"),
            "unexpected snapshot"
        );
        let r = get(&auth, path, &pause)?;
        ensure!(
            r.code == 200 && r.body["after_seq"] == seq - 1 && r.body["server_max_seq"] == 12,
            "delta boundaries"
        );
        let events = r.body["events"].as_array().context("events")?;
        pages.push(events.len());
        for e in events {
            let i = (seq - 5) / 2;
            let (kind, key, id) = if seq % 2 == 1 {
                ("reply_log.created", "reply_log", i + 3)
            } else {
                ("audit.recorded", "audit_log", i + 2)
            };
            let row = &e["payload"][key];
            ensure!(
                i < 4
                    && e["seq"] == seq
                    && e["card_id"] == 5
                    && e["event_type"] == kind
                    && row["id"] == id,
                "event identity at {seq}"
            );
            ensure!(
                if seq % 2 == 1 {
                    row["reply_attempt_id"] == IDS[i]
                } else {
                    row["details"]["reply_attempt_id"] == IDS[i]
                },
                "audit association"
            );
            seq += 1;
        }
        Ok(r)
    })?;
    ensure!(state == Status::Updated && seq == 13, "incomplete delta");
    check_after(&db, &old)?;
    for k in KINDS {
        ensure!(db.all(k)? == replay.all(k)?, "snapshot vs delta: {k}");
    }
    ensure!(
        pull(&mut db, &auth, 10, 1)? == (Status::Updated, vec![0], 0),
        "idle"
    );
    println!("PASS delta 5..12 {pages:?}, all 6 record groups equal, idle poll at 12");
    Ok(())
}

#[test]
#[ignore = "unified mock only: create two new test rows before operator restart"]
fn prepare_restart() -> Result<()> {
    let root = root()?;
    let old = Archive::reader(root.join("journal-baseline-4.sqlite"))?;
    let todo = archive_baseline(&old)?;
    let arch = login()?;
    let session = Session::start(&root, ARCH)?;
    let mut journal = Archive::open(session.path())?;
    check_after(&journal, &old)?;
    ensure!(
        pull(&mut journal, &arch, 10, 1)? == (Status::Updated, vec![0], 0),
        "archive moved before test"
    );
    let task_login =
        || Login::isolated(TASK).map_err(|_| anyhow::anyhow!("missing task credential"));
    let profile = Profile::create(&root, TASK, ROOT.to_owned(), Area::Tasks)?;
    let mut tasks = Store::open(&profile.path)?;
    let pages = crate::task_sync::unified_catalog(task_login()?, &mut tasks)?;
    tasks_baseline(&tasks, &pages, &todo)?;
    crate::task_sync::unified_writes(&root, &mut tasks, task_login()?)?;
    drop(tasks);
    let mut tasks = Store::open(&profile.path)?;
    let after = crate::task_sync::unified_catalog(task_login()?, &mut tasks)?;
    for key in [WORK, PERSONAL] {
        let before = pages
            .iter()
            .find(|p| p["tasklist_id"] == key)
            .context("before")?;
        let now = after
            .iter()
            .find(|p| p["tasklist_id"] == key)
            .context("after")?;
        ensure!(before["items"] == now["items"], "seeded rows changed");
    }
    ensure!(
        tasks.total()? == Some(6) && tasks.queue_counts()? == (0, 0),
        "reopened tasks"
    );
    ensure!(
        pull(&mut journal, &arch, 10, 1)? == (Status::Updated, vec![0], 0),
        "archive changed after tasks"
    );
    check_after(&journal, &old)?;
    println!("PASS all seeded tasks unchanged, 6 open, P1 cursor still at 12");
    Ok(())
}

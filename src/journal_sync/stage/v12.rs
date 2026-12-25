//! Read-only P1 v1.2 HTTPS exercises. Scenario writes belong to the operator.
use super::*;

const CLIENT: &str = "desktop_p1_v12_stage_01";
const SITE: &str = "https://p1-v12-stage.example.invalid/";
const EPOCH: &str = "ep_567fba4212954d7b";
const LEGACY: [&str; 2] = [
    "ra_leg_873db4b3fac2ef744d124ded",
    "ra_leg_c9bbd6de8b8991a611c1c793",
];

fn directory() -> Result<std::path::PathBuf> {
    let id = std::env::var("SHANHE_P1_TEST_RUN")?;
    ensure!(
        id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit()),
        "invalid test directory"
    );
    Ok(Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("out/archive-checks")
        .join(format!("p1-https-{id}")))
}
fn history_keys(db: &Archive) -> Result<Vec<String>> {
    Ok(db
        .timeline("", "", 100, 0)?
        .into_iter()
        .map(|r| r.key)
        .collect())
}
fn baseline(db: &Archive) -> Result<()> {
    check(db, 34, EPOCH)?;
    for (n, (card, status)) in [(1, "sent"), (4, "failed")].into_iter().enumerate() {
        let reply = db
            .get("reply_logs", &(n + 1).to_string())?
            .context("missing migrated row")?;
        ensure!(
            reply["reply_attempt_id"] == LEGACY[n]
                && reply["card_id"] == card
                && reply["status"] == status,
            "cloud migration mismatch"
        );
    }
    ensure!(
        db.history("reply_logs")?.len() == 2 && db.history("messages")?.len() == 9,
        "unexpected duplicate"
    );
    ensure!(
        db.filtered_timeline("", "归档清单", Origin::All, 100, 0)?
            .len()
            == 3,
        "search"
    );
    Ok(())
}

#[test]
#[ignore = "only the dedicated P1 v1.2 mock HTTPS host at seq 34"]
fn initial_https() -> Result<()> {
    let root = directory()?;
    let auth =
        Login::archive(CLIENT).map_err(|_| anyhow::anyhow!("archive credential unavailable"))?;
    ensure!(auth.site.web() == SITE, "wrong stage");
    let session = Session::start(&root, CLIENT)?;
    let mut db = Archive::open(session.path())?;
    let pause = AtomicBool::new(false);
    ensure!(
        isolation::check_stage(&auth, &pause)? == State::Ready,
        "mock required"
    );
    let mut pages = Vec::new();
    let mut fetch = |url: &str| -> Result<Reply> {
        let r = get(&auth, url, &pause)?;
        ensure!(r.code == 200, "unexpected HTTP {}", r.code);
        if url.starts_with("/api/v1/sync/snapshot?") {
            ensure!(
                r.body["epoch_id"] == EPOCH
                    && r.body["snapshot_seq"] == 34
                    && r.body["items"].as_array().is_some_and(|a| a.len() == 2),
                "expected frozen seq34"
            );
            pages.push(r.body.clone());
        } else {
            ensure!(
                r.body["events"] == serde_json::json!([]) && r.body["server_max_seq"] == 34,
                "not idle"
            );
        }
        Ok(r)
    };
    ensure!(
        db.committed()?.is_none() && db.pending()?.is_none(),
        "use a new run"
    );
    ensure!(
        sync(&mut db, &pause, 2, 1, &mut fetch)? == Status::More && db.pending()?.is_some(),
        "first page"
    );
    ensure!(
        Archive::reader(session.path())?
            .timeline("", "", 50, 0)?
            .is_empty(),
        "staged rows leaked"
    );
    drop(db);
    let mut db = Archive::open(session.path())?;
    ensure!(
        sync(&mut db, &pause, 2, 3, &mut fetch)? == Status::Updated,
        "resume"
    );
    ensure!(pages.len() == 3, "expected three pages");
    baseline(&Archive::reader(session.path())?)?;
    let stable = db.committed()?;
    ensure!(
        pull(&mut db, &auth, 7, 1)? == (Status::Updated, vec![0], 0) && db.committed()? == stable,
        "unstable poll"
    );
    println!("PASS 3x2 cards, resume after page 1, two idle polls, both IDs match");

    // No request uses the legacy profile. Only replay already received JSON
    // against a separate disposable copy of the previous mock database.
    let file = root.join("legacy-input.sqlite");
    ensure!(file.is_file(), "missing offline copy");
    let mut old = Archive::open(&file)?;
    ensure!(
        old.committed()? == stable && old.pending()?.is_none(),
        "wrong fixture boundary"
    );
    let expected = history_keys(&db)?;
    ensure!(
        history_keys(&old)? == expected,
        "derived vs authoritative IDs"
    );
    for k in KINDS {
        let mut fresh = db.all(k)?;
        if k == "reply_logs" {
            for row in &mut fresh {
                row.as_object_mut()
                    .context("row")?
                    .remove("reply_attempt_id");
            }
        }
        ensure!(old.all(k)? == fresh, "pre-upgrade difference in {k}");
    }
    let mut after = None;
    for page in &pages {
        old.p1_snapshot(after, page)?;
        after = page["next_cursor"].as_str();
        ensure!(history_keys(&old)? == expected, "timeline key drift");
    }
    drop(old);
    let old = Archive::reader(file)?;
    baseline(&old)?;
    for k in KINDS {
        ensure!(old.all(k)? == db.all(k)?, "upgraded {k}");
    }
    ensure!(
        old.p1_attachment_refs()? == db.p1_attachment_refs()? && old.committed()? == stable,
        "references or cursor"
    );
    println!("PASS offline migration, 6 entity types and attachment references match fresh store, all 11 timeline keys stable");
    Ok(())
}

const EMPTY_ID: &str = "ra_ca87f53e8dc44d428789a6af";
const EMPTY_TEXT: &str = "v1.2无taskId失败回复测试";

fn card6_status(seq: i64) -> &'static str {
    if seq >= 41 {
        "replied"
    } else {
        "pending"
    }
}

fn empty_failure(db: &Archive, seq: i64) -> Result<()> {
    let audited = seq >= 36;
    let logs = db.all("reply_logs")?;
    let linked = logs
        .iter()
        .filter(|v| v["reply_attempt_id"] == EMPTY_ID)
        .collect::<Vec<_>>();
    ensure!(linked.len() == 1, "expected exactly one reply");
    let r = linked[0];
    ensure!(
        r["card_id"] == 6
            && r["status"] == "failed"
            && r["open_task_id"] == ""
            && r["send_status"] == "TIMEOUT"
            && r["content"] == EMPTY_TEXT,
        "timeout reply mismatch"
    );
    let audits = db.all("audit_logs")?;
    let matches = audits
        .iter()
        .filter(|a| a["details"]["reply_attempt_id"] == EMPTY_ID)
        .collect::<Vec<_>>();
    ensure!(
        matches.len() == usize::from(audited),
        "wrong linked audit count"
    );
    if audited {
        let a = matches[0];
        ensure!(
            a["action"] == "reply_card"
                && a["target_id"] == "6"
                && a["details"]["ok"] == false
                && a["details"]["send_status"] == "TIMEOUT"
                && a["details"]["open_task_id"] == "",
            "audit link"
        );
    }
    let items = db.filtered_timeline("", EMPTY_TEXT, Origin::Failed, 100, 0)?;
    ensure!(
        items.len() == 1
            && items[0].key == format!("reply_logs/{EMPTY_ID}")
            && items[0].card_status == card6_status(seq),
        "failed reply missing or duplicated"
    );
    ensure!(
        db.filtered_timeline("", EMPTY_TEXT, Origin::Sent, 100, 0)?
            .is_empty(),
        "failed reply marked sent"
    );
    Ok(())
}

#[test]
#[ignore = "only the dedicated P1 v1.2 mock HTTPS host at seq 36"]
fn empty_otid_https() -> Result<()> {
    reply_phase(34, &[EMPTY_ID])
}

const RETRY_TEXT: &str = "v1.2同秒同正文失败重试";
const RETRY_TIME: &str = "2026-12-23T21:10:00+08:00";
const RETRY_IDS: [&str; 2] = ["ra_d84c75f9bdc44b918ecea262", "ra_a056c5c9ed5d4b6fb01bcdba"];
const RETRY_TASKS: [&str; 2] = ["MOCK_TASK_FAIL_1_853edf2505", "MOCK_TASK_FAIL_2_76b109d277"];

fn retries(db: &Archive, seq: i64) -> Result<()> {
    let logs = db.all("reply_logs")?;
    let audits = db.all("audit_logs")?;
    let found = db.filtered_timeline("", RETRY_TEXT, Origin::Failed, 100, 0)?;
    let count = usize::from(seq >= 37) + usize::from(seq >= 39);
    ensure!(
        found.len() == count
            && db
                .filtered_timeline("", RETRY_TEXT, Origin::Sent, 100, 0)?
                .is_empty(),
        "incorrect retry count"
    );
    for (i, &id) in RETRY_IDS.iter().enumerate() {
        let rows: Vec<_> = logs
            .iter()
            .filter(|r| r["reply_attempt_id"] == id)
            .collect();
        let linked: Vec<_> = audits
            .iter()
            .filter(|a| a["details"]["reply_attempt_id"] == id)
            .collect();
        ensure!(
            rows.len() == usize::from(i < count)
                && linked.len() == usize::from(seq >= 38 + 2 * i as i64),
            "reply/audit association {i}"
        );
        if i >= count {
            continue;
        }
        let r = rows[0];
        ensure!(
            r["card_id"] == 6
                && r["status"] == "failed"
                && r["created_at"] == RETRY_TIME
                && r["content"] == RETRY_TEXT
                && r["open_task_id"] == RETRY_TASKS[i],
            "retry fields {i}"
        );
        ensure!(
            found
                .iter()
                .filter(|e| e.key == format!("reply_logs/{id}")
                    && e.at == RETRY_TIME
                    && e.card_status == card6_status(seq))
                .count()
                == 1,
            "missing or duplicated retry {i}"
        );
        if let Some(a) = linked.first() {
            ensure!(
                a["action"] == "reply_card"
                    && a["target_id"] == "6"
                    && a["details"]["ok"] == false
                    && a["details"]["open_task_id"] == RETRY_TASKS[i]
                    && a["details"]["send_status"] == r["send_status"],
                "wrong audit {i}"
            );
        }
    }
    for offset in 0..=count {
        let page = db.filtered_timeline("", RETRY_TEXT, Origin::Failed, 1, offset as u32)?;
        ensure!(
            page.len() == usize::from(offset < count)
                && page.first().map(|e| &e.key) == found.get(offset).map(|e| &e.key),
            "unstable retry page"
        );
    }
    Ok(())
}

#[test]
#[ignore = "only the dedicated P1 v1.2 mock HTTPS host at seq 40"]
fn same_time_retries_https() -> Result<()> {
    reply_phase(36, &RETRY_IDS)
}

const SUCCESS_ID: &str = "ra_c5732b0b5691448dbcb921ca";
const SUCCESS_TASK: &str = "MOCK_TASK_1_bbd2b6e869";
const SUCCESS_TEXT: &str = "v1.2成功回复幂等重放测试";

fn success(db: &Archive, seq: i64) -> Result<()> {
    let card = db.get("cards", "6")?.context("missing card 6")?;
    ensure!(card["status"] == "replied", "card 6 not replied");
    let logs = db.all("reply_logs")?;
    let matches: Vec<_> = logs
        .iter()
        .filter(|r| {
            r["reply_attempt_id"] == SUCCESS_ID
                || r["open_task_id"] == SUCCESS_TASK
                || r["content"] == SUCCESS_TEXT
        })
        .collect();
    ensure!(
        logs.len() == 6 && matches.len() == 1,
        "duplicate or absent successful reply"
    );
    let r = matches[0];
    ensure!(
        r["card_id"] == 6
            && r["status"] == "sent"
            && r["send_status"] == "SUCCESS"
            && r["reply_attempt_id"] == SUCCESS_ID
            && r["open_task_id"] == SUCCESS_TASK
            && r["content"] == SUCCESS_TEXT,
        "success identity mismatch"
    );
    let audits = db.all("audit_logs")?;
    let linked: Vec<_> = audits
        .iter()
        .filter(|a| {
            a["details"]["reply_attempt_id"] == SUCCESS_ID
                || a["idempotency_key"] == "v12-idem-success-c6"
                || a["details"]["open_task_id"] == SUCCESS_TASK
        })
        .collect();
    let expected = usize::from(seq >= 42);
    ensure!(
        linked.len() == expected && (seq > 42 || audits.len() == 10 + expected),
        "duplicate or missing audit"
    );
    if let Some(a) = linked.first() {
        let d = &a["details"];
        ensure!(
            a["action"] == "reply_card"
                && a["target_id"] == "6"
                && a["idempotency_key"] == "v12-idem-success-c6"
                && d["reply_attempt_id"] == SUCCESS_ID
                && d["open_task_id"] == SUCCESS_TASK
                && d["ok"] == true
                && d["send_status"] == "SUCCESS",
            "unexpected success audit"
        );
    }
    let rows = db.filtered_timeline("", SUCCESS_TEXT, Origin::Sent, 100, 0)?;
    ensure!(
        rows.len() == 1
            && rows[0].key == format!("reply_logs/{SUCCESS_ID}")
            && rows[0].card_status == "replied"
            && db
                .filtered_timeline("", SUCCESS_TEXT, Origin::Failed, 100, 0)?
                .is_empty()
            && (seq > 42 || db.timeline("", "", 100, 0)?.len() == 15),
        "success projection"
    );
    Ok(())
}

fn check_replies(db: &Archive, seq: i64) -> Result<()> {
    empty_failure(db, seq)?;
    if seq >= 36 {
        retries(db, seq)?;
    }
    if seq >= 41 {
        success(db, seq)?;
    }
    Ok(())
}

#[test]
#[ignore = "only the dedicated P1 v1.2 mock HTTPS host at seq 42"]
fn idempotent_replay_https() -> Result<()> {
    reply_phase(40, &[SUCCESS_ID])
}

fn reply_phase(start: i64, attempts: &[&str]) -> Result<()> {
    let root = directory()?;
    let end = start + 2 * attempts.len() as i64;
    let original = Archive::reader(root.join(format!("baseline-{start}.sqlite")))?;
    if start == 34 {
        baseline(&original)?;
    } else {
        check(&original, start, EPOCH)?;
        check_replies(&original, start)?;
    }
    let auth =
        Login::archive(CLIENT).map_err(|_| anyhow::anyhow!("archive credential unavailable"))?;
    ensure!(auth.site.web() == SITE, "unexpected host");
    let session = Session::start(&root, CLIENT)?;
    let pause = AtomicBool::new(false);
    ensure!(
        isolation::check_stage(&auth, &pause)? == State::Ready,
        "mock required"
    );
    for seq in start + 1..=end {
        let (kind, entity) = if seq % 2 == 1 {
            ("reply_log.created", "reply_log")
        } else {
            ("audit.recorded", "audit_log")
        };
        let expected_id = attempts[((seq - start - 1) / 2) as usize];
        let mut db = Archive::open(session.path())?;
        let p = db.committed()?.context("baseline")?;
        ensure!(
            p.epoch == EPOCH && (start..=end).contains(&p.seq) && db.pending()?.is_none(),
            "unexpected phase"
        );
        if p.seq >= seq {
            continue;
        }
        ensure!(p.seq + 1 == seq, "gap");
        let status = sync(&mut db, &pause, 1, 1, |url| {
            ensure!(url == uri(false, Some(&p.cursor), 1)?, "unexpected route");
            let reply = get(&auth, url, &pause)?;
            let body = &reply.body;
            let e = &body["events"][0];
            let payload = &e["payload"][entity];
            let attempt = if seq % 2 == 1 {
                payload
            } else {
                &payload["details"]
            };
            ensure!(
                reply.code == 200
                    && body["server_max_seq"] == end
                    && attempt["reply_attempt_id"] == expected_id
                    && body["next_seq"] == seq
                    && body["events"]
                        .as_array()
                        .is_some_and(|rows| rows.len() == 1)
                    && e["seq"] == seq
                    && e["card_id"] == 6
                    && e["event_type"] == kind
                    && e["entity_type"] == entity,
                "unexpected event"
            );
            Ok(reply)
        })?;
        ensure!(
            status
                == if seq < end {
                    Status::More
                } else {
                    Status::Updated
                },
            "invalid page state {status:?}"
        );
        drop(db);
        let reader = Archive::reader(session.path())?;
        ensure!(
            reader.committed()?.context("position")?.cursor == format!("{EPOCH}:{seq}"),
            "position"
        );
        check_replies(&reader, seq)?;
        println!(
            "PASS HTTP 200 seq={seq} {kind}, card=6, linked identity and visible rows checked"
        );
    }
    let mut db = Archive::open(session.path())?;
    ensure!(
        pull(&mut db, &auth, 7, 1)? == (Status::Updated, vec![0], 0),
        "idle poll"
    );
    check(&db, end, EPOCH)?;
    check_replies(&db, end)?;
    let old = history_keys(&original)?;
    let new = history_keys(&db)?;
    ensure!(
        old.iter().all(|k| new.contains(k)) && new.len() == old.len() + attempts.len(),
        "history changed"
    );
    reconcile_full(&db, &auth, 3)?;
    println!(
        "PASS fresh snapshot and incremental agree including audit, all {} previous keys retained",
        old.len()
    );
    Ok(())
}

fn reconcile_full(db: &Archive, auth: &Login, pages: usize) -> Result<()> {
    let mut full = Archive::open(":memory:")?;
    ensure!(
        pull(&mut full, auth, 2, pages + 1)? == (Status::Updated, vec![0], pages),
        "independent snapshot"
    );
    for k in KINDS {
        ensure!(db.all(k)? == full.all(k)?, "delta vs full mismatch {k}");
    }
    ensure!(
        db.committed()? == full.committed()?
            && db.p1_attachment_refs()? == full.p1_attachment_refs()?
            && history_keys(&full)? == history_keys(db)?,
        "reconciliation"
    );
    Ok(())
}

const TASK_IDS: [&str; 2] = ["mock-gtask-card_7-7879f95e", "mock-gtask-card_8-70bd603d"];

fn todo_progress(db: &Archive, seq: i64) -> Result<()> {
    let todos = db.all("todos")?;
    let audits = db.all("audit_logs")?;
    let count = usize::from(seq >= 43) + usize::from(seq >= 44);
    ensure!(
        todos.len() == 2 + usize::from(seq >= 47) + usize::from(seq >= 50)
            && audits.len() == 11 + usize::from(seq >= 48) + usize::from(seq >= 51)
            && db.timeline("", "", 100, 0)?.len() == 15 + count,
        "wrong totals at {seq}"
    );
    for (i, (mid, cid, group, org, sender, stamp)) in [
        (
            "msg_stage_010",
            "cidSTAGE_V12_T1",
            "示例待办测试群甲",
            "示例组织A",
            "陈晨",
            "2026-12-23T11:25:00+08:00",
        ),
        (
            "msg_stage_011",
            "cidSTAGE_V12_T2",
            "示例待办测试群乙",
            "示例组织B",
            "周明",
            "2026-12-23T11:26:00+08:00",
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let card = 7 + i;
        let key = format!("card_{card}");
        let created = 47 + 3 * i as i64;
        let entries = db.filtered_timeline("", group, Origin::Received, 100, 0)?;
        ensure!(
            entries.len() == usize::from(i < count),
            "wrong group count at {seq}"
        );
        if i < count {
            let c = db.get("cards", &card.to_string())?.context("card")?;
            let m = db.get("messages", mid)?.context("message")?;
            ensure!(
                c["conversation_id"] == cid
                    && c["conversation_title"] == group
                    && c["org_name"] == org
                    && m["card_id"] == card
                    && m["conversation_id"] == cid
                    && m["org_name"] == org
                    && m["sender"] == sender
                    && m["create_time"] == stamp
                    && entries[0].key == format!("messages/{mid}")
                    && entries[0].person == sender
                    && entries[0].conversation == group,
                "message link at {seq}"
            );
            if seq >= created {
                ensure!(
                    c["status"] == "todo" && entries[0].card_status == "todo",
                    "wrong card status"
                );
            }
        }
        let matches: Vec<_> = todos
            .iter()
            .filter(|r| {
                r["card_id"] == card || r["sync_key"] == key || r["google_task_id"] == TASK_IDS[i]
            })
            .collect();
        ensure!(
            matches.len() == usize::from(seq >= created),
            "todo duplication at {seq}"
        );
        if let Some(t) = matches.first() {
            let synced = seq >= created + 2;
            ensure!(
                t["id"] == 3 + i
                    && t["card_id"] == card
                    && t["sync_key"] == key
                    && t["sync_status"] == if synced { "synced" } else { "pending" }
                    && t["google_task_id"] == if synced { TASK_IDS[i] } else { "" },
                "wrong task link at {seq}"
            );
        }
        let linked: Vec<_> = audits
            .iter()
            .filter(|a| a["details"]["sync_key"] == key)
            .collect();
        ensure!(
            linked.len() == usize::from(seq > created),
            "audit count at {seq}"
        );
        if let Some(a) = linked.first() {
            ensure!(
                a["action"] == "create_todo"
                    && a["details"]["card_id"] == card
                    && a["details"]["deduplicated"] == false,
                "wrong audit at {seq}"
            );
        }
    }
    Ok(())
}

#[test]
#[ignore = "only the dedicated P1 v1.2 mock HTTPS host at seq 52"]
fn multi_todos_https() -> Result<()> {
    let root = directory()?;
    let original = Archive::reader(root.join("baseline-42.sqlite"))?;
    check(&original, 42, EPOCH)?;
    check_replies(&original, 42)?;
    let auth =
        Login::archive(CLIENT).map_err(|_| anyhow::anyhow!("archive credential unavailable"))?;
    ensure!(auth.site.web() == SITE, "wrong stage");
    let session = Session::start(&root, CLIENT)?;
    let pause = AtomicBool::new(false);
    ensure!(
        isolation::check_stage(&auth, &pause)? == State::Ready,
        "mock required"
    );
    let expected = [
        (7, "message.created"),
        (8, "message.created"),
        (7, "card.upserted"),
        (8, "card.upserted"),
        (7, "todo.upserted"),
        (7, "audit.recorded"),
        (7, "todo.upserted"),
        (8, "todo.upserted"),
        (8, "audit.recorded"),
        (8, "todo.upserted"),
    ];
    for (i, (card, kind)) in expected.into_iter().enumerate() {
        let seq = 43 + i as i64;
        let mut db = Archive::open(session.path())?;
        let p = db.committed()?.context("position")?;
        ensure!(
            p.epoch == EPOCH && (42..=52).contains(&p.seq) && db.pending()?.is_none(),
            "unexpected phase"
        );
        if p.seq >= seq {
            continue;
        }
        ensure!(p.seq + 1 == seq, "gap");
        let status = sync(&mut db, &pause, 1, 1, |url| {
            ensure!(url == uri(false, Some(&p.cursor), 1)?, "unexpected route");
            let r = get(&auth, url, &pause)?;
            let b = &r.body;
            let e = &b["events"][0];
            ensure!(
                r.code == 200
                    && b["server_max_seq"] == 52
                    && b["next_seq"] == seq
                    && b["events"].as_array().is_some_and(|a| a.len() == 1)
                    && e["seq"] == seq
                    && e["card_id"] == card
                    && e["event_type"] == kind,
                "unexpected event {seq}"
            );
            Ok(r)
        })?;
        ensure!(
            status
                == if seq == 52 {
                    Status::Updated
                } else {
                    Status::More
                },
            "page {seq}: {status:?}"
        );
        drop(db);
        let reader = Archive::reader(session.path())?;
        ensure!(
            reader.committed()?.context("position")?.cursor == format!("{EPOCH}:{seq}"),
            "cursor"
        );
        todo_progress(&reader, seq)?;
        println!("PASS seq={seq} {kind}, card={card}, reopened and verified");
    }
    let mut db = Archive::open(session.path())?;
    ensure!(
        pull(&mut db, &auth, 7, 1)? == (Status::Updated, vec![0], 0),
        "idle poll"
    );
    check(&db, 52, EPOCH)?;
    check_replies(&db, 52)?;
    todo_progress(&db, 52)?;
    for k in KINDS {
        let current = db.all(k)?;
        ensure!(
            original.all(k)?.iter().all(|v| current.contains(v)),
            "changed earlier {k}"
        );
    }
    ensure!(
        db.history("todos")?.len() == 4
            && db.p1_attachment_refs()? == original.p1_attachment_refs()?,
        "task history or reference drift"
    );
    reconcile_full(&db, &auth, 4)?;
    println!("PASS all existing records unchanged, 4 distinct todo rows and 2 new Google IDs, full snapshot matches");
    Ok(())
}

const ROTATED: &str = "ep_09474463bc794cfc";

fn verify_rotated(db: &Archive, old: &Archive) -> Result<()> {
    check(db, 53, ROTATED)?;
    check_replies(db, 53)?;
    todo_progress(db, 53)?;
    for kind in KINDS {
        let mut rows = old.all(kind)?;
        if kind == "cards" {
            for row in &mut rows {
                row["change_seq"] = V::from(53);
            }
        }
        ensure!(db.all(kind)? == rows, "unexpected change in {kind}");
        if matches!(kind, "reply_logs" | "messages" | "todos") {
            let shown = db.history(kind)?;
            ensure!(
                shown.len() == rows.len() && shown.iter().all(|(epoch, _)| epoch == ROTATED),
                "stale or duplicate {kind} visible"
            );
        }
    }
    let ids: std::collections::BTreeSet<_> = db
        .all("reply_logs")?
        .into_iter()
        .map(|r| {
            r["reply_attempt_id"]
                .as_str()
                .unwrap_or_default()
                .to_owned()
        })
        .collect();
    let expected = [
        LEGACY[0],
        LEGACY[1],
        EMPTY_ID,
        RETRY_IDS[0],
        RETRY_IDS[1],
        SUCCESS_ID,
    ];
    ensure!(
        ids.len() == 6 && expected.iter().all(|&id| ids.contains(id)),
        "reply identity"
    );
    for (i, (card, google)) in [
        (1, "mock-gtask-1"),
        (5, "mock-gtask-1"),
        (7, TASK_IDS[0]),
        (8, TASK_IDS[1]),
    ]
    .into_iter()
    .enumerate()
    {
        let todo = db
            .get("todos", &(i + 1).to_string())?
            .context("missing todo")?;
        ensure!(
            todo["card_id"] == card
                && todo["sync_key"] == format!("card_{card}")
                && todo["sync_status"] == "synced"
                && todo["google_task_id"] == google,
            "task identity"
        );
    }
    ensure!(
        history_keys(db)? == history_keys(old)?
            && db.p1_attachment_refs()? == old.p1_attachment_refs()?,
        "timeline or attachment drift"
    );
    Ok(())
}

#[test]
#[ignore = "dedicated P1 v1.2 mock HTTPS rotation from 52 to 53 only"]
fn rotated_https() -> Result<()> {
    let root = directory()?;
    let old = Archive::reader(root.join("baseline-52.sqlite"))?;
    check(&old, 52, EPOCH)?;
    check_replies(&old, 52)?;
    todo_progress(&old, 52)?;
    let auth =
        Login::archive(CLIENT).map_err(|_| anyhow::anyhow!("archive credential unavailable"))?;
    ensure!(auth.site.web() == SITE, "wrong host");
    let session = Session::start(&root, CLIENT)?;
    let pause = AtomicBool::new(false);
    ensure!(
        isolation::check_stage(&auth, &pause)? == State::Ready,
        "mock required"
    );
    let reader = Archive::reader(session.path())?;
    ensure!(
        reader.committed()? == old.committed()? && reader.pending()?.is_none(),
        "expected clean seq 52"
    );
    let mut snapshot = None;
    let mut cursor = None;
    for page in 1..=4 {
        // Use the same read connection throughout. Reopen the writer at every page boundary.
        let mut writer = Archive::open(session.path())?;
        let mut need_410 = page == 1;
        let expected_url = uri(true, cursor.as_deref(), 2)?;
        let mut got_page = false;
        let status = sync(
            &mut writer,
            &pause,
            2,
            if need_410 { 2 } else { 1 },
            |url| {
                if need_410 {
                    ensure!(
                        url == uri(false, Some(&format!("{EPOCH}:52")), 2)?,
                        "expected old cursor"
                    );
                    let r = get(&auth, url, &pause)?;
                    ensure!(
                        r.code == 410
                            && r.body["error"]["code"] == "EPOCH_CHANGED"
                            && r.body["cursor_epoch_id"] == EPOCH
                            && r.body["current_epoch_id"] == ROTATED
                            && r.body["rebuild_required"] == true,
                        "unexpected 410"
                    );
                    need_410 = false;
                    println!("PASS first GET seq=52 -> HTTP 410 EPOCH_CHANGED, both epochs and rebuild_required verified");
                    return Ok(r);
                }
                ensure!(url == expected_url, "wrong resume token");
                let r = get(&auth, url, &pause)?;
                let b = &r.body;
                ensure!(
                    r.code == 200
                        && b["epoch_id"] == ROTATED
                        && b["snapshot_seq"] == 53
                        && b["has_more"] == (page < 4)
                        && b["items"].as_array().is_some_and(|a| a.len() == 2),
                    "wrong page {page}"
                );
                let id = b["snapshot_id"].as_str().context("snapshot id")?;
                ensure!(
                    snapshot.get_or_insert_with(|| id.to_owned()) == id,
                    "snapshot changed"
                );
                cursor = b["next_cursor"].as_str().map(str::to_owned);
                got_page = true;
                Ok(r)
            },
        )?;
        ensure!(
            status == Status::More && !need_410 && got_page,
            "unexpected status page {page}: {status:?}"
        );
        drop(writer);
        if page < 4 {
            let (id, p) = reader.pending()?.context("missing staged snapshot")?;
            ensure!(
                snapshot.as_ref() == Some(&id)
                    && p.epoch == ROTATED
                    && p.seq == 53
                    && cursor.as_ref() == Some(&p.cursor)
                    && reader.committed()? == old.committed()?
                    && history_keys(&reader)? == history_keys(&old)?,
                "premature publish"
            );
            for k in KINDS {
                ensure!(reader.all(k)? == old.all(k)?, "partial {k} visible");
            }
            println!("PASS page {page}/4 staged, old seq 52 and all 17 entries remain visible");
        } else {
            verify_rotated(&reader, &old)?;
            println!("PASS page 4/4 switched to 53: 17 entries, 6 attempts and 4 tasks preserved");
        }
    }
    let mut db = Archive::open(session.path())?;
    ensure!(
        pull(&mut db, &auth, 7, 1)? == (Status::Updated, vec![0], 0),
        "post-recovery idle poll"
    );
    verify_rotated(&db, &old)?;
    reconcile_full(&db, &auth, 4)?;
    println!("PASS reopened seq 53 and independent fresh four-page snapshot agree");
    Ok(())
}

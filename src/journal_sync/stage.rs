//! Dedicated P1 v1.1 sandbox acceptance. The test executable only issues
//! GET requests. The stage operator advances the synthetic data between runs.
use super::*;
use shanhe_archive::Origin;
mod unified;
mod v12;
const KINDS: [&str; 6] = [
    "cards",
    "messages",
    "todos",
    "reply_logs",
    "category_corrections",
    "audit_logs",
];
const ID: &str = "desktop_p1_stage_01";
const BASE: &str = "https://p1-stage.example.invalid/";

fn check(db: &Archive, seq: i64, epoch: &str) -> Result<()> {
    let live = db.committed()?.context("no committed data")?;
    ensure!(
        live.cursor == format!("{epoch}:{seq}") && db.pending()?.is_none(),
        "wrong committed boundary"
    );
    let (expected, statuses, refs, entries) = match seq {
        16 => ([4, 5, 1, 1, 0, 3], [1, 2, 0, 1], 2, 6),
        24 => ([5, 6, 1, 2, 1, 6], [1, 3, 0, 1], 3, 8),
        29 => ([5, 7, 2, 2, 1, 7], [0, 3, 1, 1], 3, 9),
        // Complete v1.1 rows derive the same IDs as the v1.2 server migration.
        30 => ([5, 7, 2, 2, 1, 7], [0, 4, 0, 1], 3, 9),
        34 => ([6, 9, 2, 2, 1, 7], [1, 4, 0, 1], 4, 11),
        36 => ([6, 9, 2, 3, 1, 8], [1, 4, 0, 1], 4, 12),
        40 => ([6, 9, 2, 5, 1, 10], [1, 4, 0, 1], 4, 14),
        42 => ([6, 9, 2, 6, 1, 11], [0, 4, 0, 2], 4, 15),
        52 | 53 => ([8, 11, 4, 6, 1, 13], [0, 4, 2, 2], 4, 17),
        _ => anyhow::bail!("unrecognized phase"),
    };
    let cards = db.all("cards")?;
    let mut totals = Vec::new();
    for kind in KINDS {
        totals.push(db.all(kind)?.len());
    }
    let by_status = ["pending", "ignored", "todo", "replied"]
        .map(|key| cards.iter().filter(|r| r["status"] == key).count());
    let distinct = db.p1_attachment_refs()?;
    let diary = db.timeline("", "", 100, 0)?;
    println!(
        "seq={seq} counts={totals:?} status={by_status:?} refs={} diary={}",
        distinct.len(),
        diary.len()
    );
    ensure!(
        totals == expected
            && by_status == statuses
            && refs == distinct.len()
            && diary.len() == entries,
        "count mismatch"
    );
    let messages = db.all("messages")?;
    for key in ["msg_stage_001", "msg_stage_002"] {
        ensure!(
            messages
                .iter()
                .filter(|r| r["message_id"] == key && r["card_id"] == 1)
                .count()
                == 1,
            "merged messages"
        );
    }
    ensure!(
        diary
            .iter()
            .any(|e| e.card_status == "ignored" && e.origin == "other_user"),
        "ignored DM missing"
    );
    for (origin, n) in [
        (Origin::Mine, 1 + usize::from(seq >= 34)),
        (Origin::Sent, 1 + usize::from(seq >= 42)),
        (
            Origin::Failed,
            usize::from(seq > 16) + usize::from(seq >= 36) + 2 * usize::from(seq >= 40),
        ),
    ] {
        ensure!(
            db.filtered_timeline("", "", origin, 100, 0)?.len() == n,
            "diary source counts"
        );
    }
    for key in ["$MEDIA_STAGE_001", "FILE_STAGE_001"] {
        ensure!(
            distinct.iter().any(|(_, id)| id == key),
            "missing shared reference"
        );
    }
    for name in ["参考v1.pdf", "参考v2.pdf"] {
        ensure!(
            messages
                .iter()
                .any(|m| m["attachment_refs"].as_array().is_some_and(|a| a
                    .iter()
                    .any(|r| r["file_name"] == name && r["source_ref"] == "FILE_STAGE_001"))),
            "renamed file reference"
        );
    }
    if seq > 16 {
        let c = db.get("cards", "4")?.context("missing card 4")?;
        ensure!(
            c["status"] == "ignored" && c["category_code"] == "schedule_notice",
            "correction or ignore mismatch"
        );
        let n = if seq == 24 { 1 } else { 2 };
        ensure!(
            db.get("cards", "5")?.context("card 5")?["message_count"] == n
                && messages.iter().filter(|r| r["card_id"] == 5).count() == n,
            "card 5 merge mismatch"
        );
        ensure!(
            distinct.iter().any(|(_, id)| id == "FILE_STAGE_002"),
            "missing new reference"
        );
    }
    ensure!(
        db.all("todos")?.iter().all(|r| r["google_task_id"]
            .as_str()
            .is_some_and(|id| !id.is_empty())),
        "missing mock task ID"
    );
    Ok(())
}

fn pull(
    db: &mut Archive,
    auth: &Login,
    limit: u32,
    budget: usize,
) -> Result<(Status, Vec<usize>, usize)> {
    let pause = AtomicBool::new(false);
    ensure!(
        isolation::check_stage(auth, &pause)? == State::Ready,
        "mock flag required"
    );
    let mut sizes = vec![];
    let mut snapshots = 0;
    let s = sync(db, &pause, limit, budget, |path| {
        let reply = get(auth, path, &pause)?;
        ensure!(reply.code == 200, "unexpected HTTP {}", reply.code);
        if path.starts_with("/api/v1/sync/snapshot?") {
            snapshots += 1;
            println!(
                "snapshot HTTP 200 items={}",
                reply.body["items"].as_array().context("items")?.len()
            );
        } else {
            let events = reply.body["events"].as_array().context("events")?;
            let from = reply.body["after_seq"].as_i64().context("after_seq")?;
            let to = reply.body["next_seq"].as_i64().context("next_seq")?;
            println!("delta HTTP 200 from={from} to={to} events={}", events.len());
            ensure!(
                events
                    .iter()
                    .enumerate()
                    .all(|(i, e)| e["seq"] == from + 1 + i as i64),
                "gap in fixture events"
            );
            for e in events {
                if let Some(n @ 31..=34) = e["seq"].as_u64() {
                    let kind = if n <= 32 {
                        "message.created"
                    } else {
                        "card.upserted"
                    };
                    let card = if n % 2 == 1 { 3 } else { 6 };
                    ensure!(
                        e["event_type"] == kind && e["card_id"] == card,
                        "wrong recovery delta order"
                    );
                }
                if e["seq"] == 23 || e["seq"] == 24 {
                    let expected = if e["seq"] == 23 {
                        "message.created"
                    } else {
                        "card.upserted"
                    };
                    ensure!(
                        e["event_type"] == expected && e["card_id"] == 5,
                        "unexpected split event"
                    );
                }
            }
            sizes.push(events.len());
        }
        Ok(reply)
    })?;
    Ok((s, sizes, snapshots))
}

fn rebuild(path: &Path, auth: &Login, old: &str, new: &str) -> Result<()> {
    let mut db = Archive::open(path)?;
    let reader = Archive::reader(path)?;
    check(&reader, 29, old)?;
    let pause = AtomicBool::new(false);
    ensure!(
        isolation::check_stage(auth, &pause)? == State::Ready,
        "mock flag required"
    );
    let mut call = 0;
    let s = sync(&mut db, &pause, 2, 2, |url| {
        call += 1;
        let r = get(auth, url, &pause)?;
        if call == 1 {
            ensure!(
                url == uri(false, Some(&format!("{old}:29")), 2)?
                    && r.code == 410
                    && r.body["error"]["code"] == "EPOCH_CHANGED"
                    && r.body["rebuild_required"] == true
                    && r.body["cursor_epoch_id"] == old
                    && r.body["current_epoch_id"] == new,
                "wrong epoch response"
            );
            println!("PASS old cursor 29 -> HTTP 410 EPOCH_CHANGED with matching epochs");
        } else {
            ensure!(
                url == uri(true, None, 2)? && r.code == 200 && r.body["snapshot_seq"] == 30,
                "wrong rebuild page"
            );
        }
        Ok(r)
    })?;
    ensure!(s == Status::More && call == 2, "unexpected rebuild");
    for page in 1..=2 {
        let (_, p) = reader.pending()?.context("expected pending rebuild")?;
        ensure!(
            p.epoch == new
                && p.seq == 30
                && reader.committed()?.context("live")?.cursor == format!("{old}:29"),
            "premature publish"
        );
        ensure!(
            reader.get("cards", "5")?.context("old card 5")?["status"] == "todo"
                && reader.timeline("", "", 100, 0)?.len() == 9,
            "partial data visible"
        );
        println!("PASS staged page {page}: old card 5 and nine entries remain visible");
        drop(db);
        db = Archive::open(path)?;
        let r = pull(&mut db, auth, 2, 1)?;
        ensure!(r == (Status::More, vec![], 1), "resume mismatch {r:?}");
    }
    ensure!(
        reader.pending()?.is_none()
            && reader.committed()?.context("new live")?.cursor == format!("{new}:30"),
        "missing atomic switch"
    );
    Ok(())
}
fn preserved(path: &Path, db: &Archive, old: &str, phase: i64) -> Result<()> {
    let backup = Archive::reader(path.with_file_name("before-epoch-29.sqlite"))?;
    check(&backup, 29, old)?;
    let c = db.get("cards", "5")?.context("new card 5")?;
    ensure!(
        c["status"] == "ignored"
            && c["actioned_source"] == "legacy_rollback_window"
            && c["actioned_at"] == "2026-12-23T20:36:44+08:00"
            && c["updated_at"] == c["actioned_at"],
        "rollback data mismatch"
    );
    let conn =
        rusqlite::Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    ensure!(
        conn.query_row("PRAGMA integrity_check", [], |r| r.get::<_, String>(0))? == "ok",
        "integrity"
    );
    for kind in KINDS {
        let mut stmt=conn.prepare("SELECT body FROM records JOIN archive_epochs ON stage=slot WHERE kind=? AND epoch=? ORDER BY key")?;
        let rows = stmt.query_map([kind, old], |r| r.get::<_, String>(0))?;
        let stored = rows
            .map(|v| Ok(serde_json::from_str::<V>(&v?)?))
            .collect::<Result<Vec<_>>>()?;
        ensure!(
            stored == backup.all(kind)?,
            "retired archive mismatch {kind}"
        );
    }
    for n in 1..=7 {
        let key = format!("msg_stage_{n:03}");
        ensure!(
            db.get("messages", &key)? == backup.get("messages", &key)?,
            "message changed {n}"
        );
    }
    for kind in ["todos", "reply_logs", "audit_logs", "category_corrections"] {
        ensure!(db.all(kind)? == backup.all(kind)?, "unstable {kind}");
    }
    let n = if phase == 30 { 7 } else { 9 };
    ensure!(
        db.history("messages")?.len() == n
            && db.history("todos")?.len() == 2
            && db.history("reply_logs")?.len() == 2,
        "history projection"
    );
    println!("PASS old records match seq 29 backup, card 5 ignored, history messages={n} todos=2 sent=1 failed=1 (2 raw versions)");
    if phase == 34 {
        let m8 = db
            .get("messages", "msg_stage_008")?
            .context("missing 008")?;
        let m9 = db
            .get("messages", "msg_stage_009")?
            .context("missing 009")?;
        let card = db.get("cards", "3")?.context("card 3")?;
        ensure!(
            m8["card_id"] == 3
                && card["message_count"] == 2
                && card["last_message_at"] == m8["create_time"]
                && m8["create_time"] == "2026-12-23T09:25:00+08:00",
            "append mismatch"
        );
        ensure!(
            m9["card_id"] == 6
                && m9["conversation_id"] == "cidSTAGE_GRP_03"
                && db.get("cards", "6")?.context("card 6")?["status"] == "pending",
            "new conversation missing"
        );
        for (m, key, name) in [
            (&m8, "$MEDIA_STAGE_001", ""),
            (&m9, "FILE_STAGE_002", "归档清单_复核版.xlsx"),
            (&m9, "FILE_STAGE_003", "恢复演练记录.pdf"),
        ] {
            ensure!(
                m["attachment_refs"].as_array().is_some_and(|refs| {
                    refs.iter().any(|r| {
                        r["source_ref"] == key && (name.is_empty() || r["file_name"] == name)
                    })
                }),
                "reference mismatch {key}"
            );
        }
        println!("PASS existing message append, new group, two reused and one new file references");
    }
    Ok(())
}
#[test]
#[ignore = "dedicated P1 mock only; run once per operator-controlled phase"]
fn staged_https() -> Result<()> {
    let phase = std::env::var("SHANHE_P1_PHASE")?.parse::<i64>()?;
    let run_id = std::env::var("SHANHE_P1_TEST_RUN")?;
    ensure!(
        run_id.len() == 32 && run_id.bytes().all(|b| b.is_ascii_hexdigit()),
        "invalid test directory"
    );
    let epoch = std::env::var("SHANHE_P1_EPOCH")?;
    ensure!(isolation::valid_id(&epoch), "bad epoch");
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("out/archive-checks")
        .join(format!("p1-https-{run_id}"));
    let auth = Login::archive(ID).map_err(|_| anyhow::anyhow!("archive credential unavailable"))?;
    ensure!(auth.site.web() == BASE, "unexpected stage origin");
    let session = Session::start(&root, ID)?;
    let mut db = Archive::open(session.path())?;
    let start = db.committed()?.map(|p| p.seq);
    let old = std::env::var("SHANHE_P1_OLD_EPOCH").unwrap_or_default();
    if start != Some(phase) {
        match phase {
            16 => {
                ensure!(start.is_none(), "fresh store required");
                let (s, _, pages) = pull(&mut db, &auth, 2, 1)?;
                ensure!(
                    s == Status::More
                        && pages == 1
                        && db.pending()?.is_some()
                        && db.committed()?.is_none(),
                    "first snapshot page"
                );
                ensure!(
                    Archive::reader(session.path())?
                        .timeline("", "", 100, 0)?
                        .is_empty(),
                    "partial page visible"
                );
                drop(db);
                db = Archive::open(session.path())?;
                let result = pull(&mut db, &auth, 2, 5)?;
                ensure!(
                    result == (Status::Updated, vec![0], 1),
                    "snapshot continuation {result:?}"
                );
            }
            24 => {
                ensure!(
                    start == Some(16) || start == Some(23),
                    "unexpected first delta baseline"
                );
                if start == Some(16) {
                    let result = pull(&mut db, &auth, 7, 1)?;
                    ensure!(
                        result == (Status::More, vec![7], 0)
                            && db.committed()?.context("progress")?.seq == 23,
                        "first split page {result:?}"
                    );
                    drop(db);
                    db = Archive::open(session.path())?;
                }
                ensure!(
                    db.all("messages")?
                        .iter()
                        .filter(|m| m["card_id"] == 5)
                        .count()
                        == 1,
                    "split message missing"
                );
                let result = pull(&mut db, &auth, 7, 3)?;
                ensure!(
                    result == (Status::Updated, vec![1], 0),
                    "second split page {result:?}"
                );
            }
            29 => {
                ensure!(start == Some(24), "unexpected second delta baseline");
                let result = pull(&mut db, &auth, 7, 3)?;
                ensure!(
                    result == (Status::Updated, vec![5], 0),
                    "second batch {result:?}"
                );
            }
            30 => {
                ensure!(
                    start == Some(29) && isolation::valid_id(&old) && old != epoch,
                    "invalid recovery baseline"
                );
                drop(db);
                rebuild(session.path(), &auth, &old, &epoch)?;
                db = Archive::open(session.path())?;
            }
            34 => {
                ensure!(
                    start == Some(30) || start == Some(32),
                    "invalid batch 3 start"
                );
                if start == Some(30) {
                    let result = pull(&mut db, &auth, 2, 1)?;
                    ensure!(
                        result == (Status::More, vec![2], 0)
                            && db.committed()?.context("progress")?.seq == 32,
                        "first half {result:?}"
                    );
                    drop(db);
                    db = Archive::open(session.path())?;
                }
                let result = pull(&mut db, &auth, 2, 1)?;
                ensure!(
                    result == (Status::Updated, vec![2], 0),
                    "second half {result:?}"
                );
            }
            _ => anyhow::bail!("invalid test phase"),
        }
    }
    check(&Archive::reader(session.path())?, phase, &epoch)?;
    if phase >= 30 {
        preserved(session.path(), &db, &old, phase)?;
    }
    let stable = pull(&mut db, &auth, 7, 1)?;
    ensure!(
        stable == (Status::Updated, vec![0], 0),
        "expected idle poll {stable:?}"
    );
    let mut fresh = Archive::open(":memory:")?;
    let full = pull(&mut fresh, &auth, 2, 8)?;
    ensure!(
        full == (Status::Updated, vec![0], if phase == 16 { 2 } else { 3 })
            && fresh.committed()? == db.committed()?,
        "unexpected independent snapshot {full:?}"
    );
    for kind in KINDS {
        let a = db.all(kind)?;
        let b = fresh.all(kind)?;
        if a != b {
            for (ar, br) in a.iter().zip(&b) {
                if ar != br {
                    for k in ar.as_object().context("row")?.keys() {
                        if ar[k] != br[k] {
                            println!("mismatch {kind} field {k}");
                        }
                    }
                }
            }
            anyhow::bail!("full/delta mismatch in {kind}");
        }
    }
    ensure!(
        fresh.p1_attachment_refs()? == db.p1_attachment_refs()?,
        "reference mismatch"
    );
    println!("PASS seq={phase} empty poll stable, independent full archive matches all six entity types and references");
    Ok(())
}

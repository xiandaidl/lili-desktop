use super::*;
#[test]
fn desk_refresh_respects_normal_interval_and_does_not_revive_a_stopped_reader() {
    let now=Instant::now();
    let next=now+Status::Updated.delay().unwrap();
    assert_eq!(after_desk_click(None,now),None);
    assert_eq!(after_desk_click(Some(next),now+Duration::from_secs(29)),Some(next));
    let due=now+Duration::from_secs(30);
    assert_eq!(after_desk_click(Some(next),due),Some(due));
    assert_eq!(after_desk_click(Some(next),next+Duration::from_secs(1)),Some(next));
}
use crate::isolation::fixture::server;
use serde_json::json;
use std::{fs, path::PathBuf};

mod unified;
mod oversize;

fn dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("archive/tests")
}
fn sample(name: &str) -> (u64, String, String) {
    let body = fs::read_to_string(dir().join(name)).unwrap();
    (
        if name.contains("410") { 410 } else { 200 },
        String::new(),
        body,
    )
}
fn wire(n: usize) -> (u64, String, String) {
    let file = [
        "01_snapshot_page1",
        "02_snapshot_page2",
        "03_delta_page1",
        "04_delta_page2",
        "05_delta_page3_empty",
        "06_crosscheck_snapshot_page1",
        "07_crosscheck_snapshot_page2",
    ][n - 1];
    sample(&format!("wire-v1.1/{file}.json"))
}
fn recovery_page(n: usize) -> (u64, String, String) {
    let file = [
        "01_pre_rotate_snapshot_page1",
        "02_pre_rotate_snapshot_page2",
        "03_error_410_epoch_changed",
        "04_post_rotate_snapshot_page1",
        "05_post_rotate_snapshot_page2",
        "06_post_rotate_delta_page1",
        "07_post_rotate_delta_empty",
    ][n - 1];
    sample(&format!("recovery-v1.1/{file}.json"))
}
fn replay(db: &mut Archive, replies: Vec<(u64, String, String)>) -> Result<(Status, Vec<String>)> {
    replay_limit(db, replies, 2)
}
fn replay_limit(
    db: &mut Archive,
    replies: Vec<(u64, String, String)>,
    limit: u32,
) -> Result<(Status, Vec<String>)> {
    let budget = replies.len();
    let (auth, h) = server(replies);
    let pause = AtomicBool::new(false);
    let state = sync(db, &pause, limit, budget, |url| get(&auth, url, &pause));
    let logs = h
        .join()
        .unwrap()
        .into_iter()
        .map(|(hdr, body)| {
            assert_eq!(body, V::Null);
            assert!(hdr.starts_with("GET /api/v1/sync/"));
            hdr.lines().next().unwrap().to_owned()
        })
        .collect();
    Ok((state?, logs))
}
fn fresh() -> Archive {
    Archive::open(":memory:").unwrap()
}
#[test]
fn p1_v12_nine_wire_responses_through_winhttp() -> Result<()> {
    use shanhe_archive::Origin;
    use std::collections::BTreeSet;
    let manifest: V = serde_json::from_slice(&fs::read(dir().join("wire-v1.2/manifest.json"))?)?;
    let steps = manifest["steps"].as_array().unwrap();
    assert_eq!(steps.len(), 9);
    let run = |db: &mut Archive, first: usize, last: usize, limit: u32| -> Result<Status> {
        let pages = steps[first - 1..last]
            .iter()
            .map(|s| {
                let filename = s["file"].as_str().unwrap();
                assert_eq!(Path::new(filename).file_name().unwrap(), filename);
                let file = sample(&format!("wire-v1.2/{filename}"));
                assert_eq!(file.0, s["http_status"].as_u64().unwrap());
                file
            })
            .collect();
        let (status, logs) = replay_limit(db, pages, limit)?;
        assert_eq!(logs.len(), last - first + 1);
        for (line, step) in logs.iter().zip(&steps[first - 1..last]) {
            let req = &step["request"];
            assert!(line.starts_with(&format!("GET {}?", req["path"].as_str().unwrap())));
            if let Some(cursor) = req["params"]["cursor"].as_str() {
                let token = if cursor.starts_with('<') {
                    let prev = &steps[step["step"].as_u64().unwrap() as usize - 2];
                    let page: V = serde_json::from_slice(&fs::read(
                        dir().join("wire-v1.2").join(prev["file"].as_str().unwrap()),
                    )?)?;
                    page["next_cursor"].as_str().unwrap().to_owned()
                } else {
                    cursor.to_owned()
                };
                assert!(line.contains(&format!("cursor={}", isolation::escape(&token))));
            }
        }
        Ok(status)
    };
    let path = dir().join("../../out/archive-checks").join(format!(
        "wire12-{}.sqlite",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_nanos()
    ));
    fs::create_dir_all(path.parent().unwrap())?;
    let mut db = Archive::open(&path)?;
    assert_eq!(run(&mut db, 1, 2, 2)?, Status::More);
    assert_eq!(db.committed()?.unwrap().seq, 1);
    assert_eq!(db.all("reply_logs")?.len(), 2);
    assert_eq!(run(&mut db, 3, 3, 6)?, Status::More);
    assert_eq!(db.committed()?.unwrap().seq, 7);
    assert_eq!(db.all("reply_logs")?.len(), 5);
    assert_eq!(run(&mut db, 4, 4, 50)?, Status::Updated);
    let old = db.committed()?;
    assert_eq!(old.as_ref().unwrap().seq, 19);
    assert_eq!(run(&mut db, 5, 5, 50)?, Status::Updated);
    assert_eq!(db.committed()?, old);
    let before = db.all("reply_logs")?;
    let tasks = db.all("todos")?;
    let messages = db.all("messages")?;
    let audits = db.all("audit_logs")?;
    let refs = db.p1_attachment_refs()?;
    let mut cards = db.all("cards")?;
    let ids = |rows: &[V], key: &str| {
        rows.iter()
            .map(|r| r[key].as_str().unwrap().to_owned())
            .collect::<BTreeSet<_>>()
    };
    let expected = &steps[7]["expected"];
    let expected_set = |key: &str| {
        expected[key]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap().to_owned())
            .collect::<BTreeSet<_>>()
    };
    assert_eq!(
        ids(&before, "reply_attempt_id"),
        expected_set("reply_attempt_ids")
    );
    assert_eq!(
        ids(&tasks, "google_task_id"),
        expected_set("google_task_ids")
    );
    assert_eq!(ids(&tasks, "google_task_id").len(), 2);
    assert_eq!(before.len(), 6);
    assert!(before
        .iter()
        .any(|r| r["status"] == "failed" && r["open_task_id"] == ""));
    // A recovery uses one limit for both requests. The frozen 410 carries no page.
    assert_eq!(run(&mut db, 6, 7, 3)?, Status::More);
    assert_eq!(db.committed()?, old);
    assert_eq!(db.pending()?.unwrap().1.seq, 20);
    assert_eq!(db.timeline("", "", 50, 0)?.len(), 11);
    drop(db);
    let mut db = Archive::open(&path)?;
    assert_eq!(run(&mut db, 8, 8, 3)?, Status::More);
    let new = db.committed()?;
    assert_eq!(new.as_ref().unwrap().cursor, manifest["final_cursor"]);
    assert_eq!(run(&mut db, 9, 9, 50)?, Status::Updated);
    assert_eq!(db.committed()?, new);
    assert!(db.pending()?.is_none());
    assert_eq!(db.all("reply_logs")?, before);
    assert_eq!(db.all("todos")?, tasks);
    assert_eq!(db.all("messages")?, messages);
    assert_eq!(db.all("audit_logs")?, audits);
    assert_eq!(db.p1_attachment_refs()?, refs);
    for card in &mut cards {
        card["change_seq"] = json!(20);
    }
    assert_eq!(db.all("cards")?, cards);
    for (status, total) in manifest["final_counts"]["cards_by_status"]
        .as_object()
        .unwrap()
    {
        assert_eq!(
            cards
                .iter()
                .filter(|c| c["status"] == status.as_str())
                .count(),
            total.as_u64().unwrap() as usize
        );
    }
    for k in [
        "cards",
        "messages",
        "todos",
        "reply_logs",
        "category_corrections",
        "audit_logs",
    ] {
        assert_eq!(
            db.all(k)?.len(),
            manifest["final_counts"][k].as_u64().unwrap() as usize
        );
    }
    assert_eq!(db.p1_attachment_refs()?.len(), 3);
    assert_eq!(db.history("reply_logs")?.len(), 6);
    assert_eq!(db.history("todos")?.len(), 2);
    assert_eq!(db.timeline("", "", 50, 0)?.len(), 11);
    assert_eq!(db.filtered_timeline("", "", Origin::Sent, 50, 0)?.len(), 2);
    assert_eq!(
        db.filtered_timeline("", "", Origin::Failed, 50, 0)?.len(),
        4
    );
    let retries = db.filtered_timeline("", "同秒同正文失败重试", Origin::Failed, 50, 0)?;
    assert_eq!(retries.len(), 2);
    assert_eq!(retries[0].at, retries[1].at);
    assert_ne!(retries[0].key, retries[1].key);
    let audit: Vec<_> = db
        .all("audit_logs")?
        .into_iter()
        .filter(|r| r["action"] == "reply_card")
        .map(|r| r["details"].clone())
        .collect();
    assert_eq!(audit.len(), 4);
    assert_eq!(
        ids(&audit, "reply_attempt_id"),
        ids(&before[2..], "reply_attempt_id")
    );
    Ok(())
}
#[test]
fn journal_http_snapshot_and_delta_converge() -> Result<()> {
    let mut db = fresh();
    let (s, logs) = replay(&mut db, (1..=4).map(wire).collect())?;
    assert_eq!(s, Status::Updated);
    assert!(logs[0].starts_with("GET /api/v1/sync/snapshot?limit=2 "));
    assert!(logs[1].contains("cursor=ey"));
    assert!(logs[2].contains("changes?limit=2&cursor=ep_375c10f564084f1b%3A16 "));
    assert_eq!(db.timeline("", "", 100, 0)?.len(), 8);
    assert_eq!(db.p1_attachment_refs()?.len(), 3);
    assert_eq!(replay(&mut db, vec![wire(5)])?.0, Status::Updated);
    let mut check = fresh();
    replay(&mut check, vec![wire(6), wire(7), wire(5)])?;
    assert_eq!(db.committed()?, check.committed()?);
    for kind in [
        "cards",
        "messages",
        "todos",
        "reply_logs",
        "category_corrections",
        "audit_logs",
    ] {
        assert_eq!(db.all(kind)?, check.all(kind)?);
    }
    Ok(())
}
#[test]
fn journal_http_epoch_change_page_restart() -> Result<()> {
    let file = std::env::temp_dir().join(format!(
        "shanhe-restart-{}-{}.sqlite",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_nanos()
    ));
    for n in 1..=7 {
        let mut db = Archive::open(&file)?;
        if n == 3 {
            continue;
        }
        let items = if n == 4 {
            vec![recovery_page(3), recovery_page(4)]
        } else {
            vec![recovery_page(n)]
        };
        replay(&mut db, items)?;
        if n == 4 {
            assert_eq!(db.committed()?.unwrap().seq, 12);
            assert_eq!(db.pending()?.unwrap().1.seq, 13);
            assert_eq!(
                Archive::reader(&file)?.get("cards", "2")?.unwrap()["status"],
                "pending"
            );
        }
    }
    let reader = Archive::reader(&file)?;
    assert_eq!(
        reader.committed()?.unwrap().cursor,
        "ep_a64f731bf2b149a9:17"
    );
    assert_eq!(reader.timeline("", "", 100, 0)?.len(), 6);
    assert_eq!(reader.get("cards", "2")?.unwrap()["status"], "ignored");
    assert_eq!(reader.p1_attachment_refs()?.len(), 2);
    drop(reader);
    fs::remove_file(file)?;
    Ok(())
}
#[test]
fn journal_http_expiry_rebuild_and_protect_live_on_rollback() -> Result<()> {
    let mut db = fresh();
    let pages = vec![
        wire(1),
        sample("wire-v1.1/error_410_snapshot_expired.json"),
        wire(1),
        wire(2),
        wire(3),
        wire(4),
    ];
    let (s, logs) = replay(&mut db, pages)?;
    assert_eq!(s, Status::Updated);
    assert_eq!(logs[0], logs[2]);
    let original = db.committed()?;
    let cursor_expired = (
        410,
        String::new(),
        json!({"api_version":"1","error":{"code":"CURSOR_EXPIRED"},"rebuild_required":true})
            .to_string(),
    );
    assert_eq!(
        replay(&mut db, vec![cursor_expired, wire(6), wire(7), wire(5)])?.0,
        Status::Updated
    );
    assert_eq!(
        replay(
            &mut db,
            vec![sample("wire-v1.1/error_410_cursor_ahead.json")]
        )?
        .0,
        Status::Ahead
    );
    assert!(replay(
        &mut db,
        vec![sample("wire-v1.1/error_410_epoch_changed.json"), wire(6)]
    )
    .is_err());
    assert_eq!(original, db.committed()?);
    assert!(db.pending()?.is_none());
    Ok(())
}
#[test]
fn journal_http_block_auth_rate_and_malformed_pages() -> Result<()> {
    let mut db = fresh();
    replay(&mut db, vec![wire(1), wire(2)])?;
    let old = db.committed()?;
    for (http, want) in [
        (401, Status::Auth),
        (403, Status::Auth),
        (429, Status::Backoff(95)),
        (503, Status::Unavailable),
        (302, Status::Invalid),
    ] {
        let (s, _) = replay(
            &mut db,
            vec![(
                http,
                "Retry-After: 95\r\n".into(),
                r#"{"error":{"retry_after_seconds":60}}"#.into(),
            )],
        )?;
        assert_eq!(s, want);
        if http == 401 || http == 403 {
            assert_eq!(s.delay(), None);
        }
    }
    let mut bad = wire(3);
    let mut b: V = serde_json::from_str(&bad.2)?;
    b["events"][1]["epoch_id"] = json!("unrelated");
    bad.2 = b.to_string();
    assert!(replay(&mut db, vec![bad]).is_err());
    assert_eq!(old, db.committed()?);
    assert_eq!(
        sync(&mut db, &AtomicBool::new(true), 50, 3, |_| panic!())?,
        Status::Paused
    );
    assert!(uri(true, Some("a?&+/#"), 50)?.ends_with("cursor=a%3F%26%2B%2F%23"));
    Ok(())
}
#[test]
fn journal_mock_gate_never_exposes_bearer_to_non_mock() -> Result<()> {
    let root = std::env::temp_dir().join(format!("shanhe-journal-gate-{}", std::process::id()));
    fs::create_dir(&root)?;
    let (auth, h) = server(vec![(
        200,
        String::new(),
        r#"{"ok":true,"mock_mode":false}"#.into(),
    )]);
    let p = Profile::create(&root, "gate", auth.site.web(), Area::Archive)?;
    let path = p.path.clone();
    assert_eq!(
        run(&p, &AtomicBool::new(false), Some(auth), 2)?,
        Status::Unsafe
    );
    assert_eq!(h.join().unwrap().len(), 1);
    drop(p);
    let sub = path.parent().unwrap();
    fs::remove_file(&path)?;
    fs::remove_file(sub.join("session.lock"))?;
    fs::remove_dir(sub)?;
    fs::remove_dir(root)?;
    Ok(())
}

#[test]
fn journal_worker_locked_resume_and_idle() -> Result<()> {
    let mut replies = vec![(200, String::new(), r#"{"ok":true,"mock_mode":true}"#.into())];
    replies.extend((1..=4).map(wire));
    let (login, h) = server(replies);
    let root = std::env::temp_dir().join(format!(
        "shanhe-worker-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_nanos()
    ));
    let profile = Profile::create(&root, "worker", login.site.web(), Area::Archive)?;
    let path = profile.path.clone();
    Archive::open(&path)?;
    let reader = Archive::reader(&path)?;
    let mut s = Session {
        profile: Arc::new(profile),
        pause: Arc::default(),
        next: Some(Instant::now()),
        running: None,
        pending_cards: None,
        label: Status::Paused.label(),
    };
    assert!(!s.tick_with(true, |_| panic!()));
    assert!(s.running.is_none());
    assert!(!s.tick_with(false, move |_| Some(login)));
    let until = Instant::now() + Duration::from_secs(10);
    while !s.tick_with(false, |_| panic!()) {
        ensure!(Instant::now() < until, "worker timeout");
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(s.label, Status::Updated.label());
    assert_eq!(reader.timeline("", "", 100, 0)?.len(), 8);
    assert_eq!(h.join().unwrap().len(), 5);
    assert!(!s.tick_with(false, |_| panic!()));
    assert!(s.running.is_none());
    drop(reader);
    drop(s);
    let sub = path.parent().unwrap();
    fs::remove_file(&path)?;
    fs::remove_file(sub.join("session.lock"))?;
    fs::remove_dir(sub)?;
    fs::remove_dir(root)?;
    Ok(())
}

#[test]
fn journal_rotation_while_snapshot_incomplete() -> Result<()> {
    let mut db = fresh();
    replay(
        &mut db,
        vec![
            recovery_page(1),
            recovery_page(3),
            recovery_page(4),
            recovery_page(5),
            recovery_page(6),
        ],
    )?;
    assert_eq!(db.committed()?.unwrap().seq, 17);
    assert!(db.pending()?.is_none());
    Ok(())
}

/// Run separately with a dedicated Windows credential. Print only counts.
#[test]
#[ignore = "requires an explicit HTTPS mock origin and a temporary archive:read credential"]
fn windows_https() -> Result<()> {
    let id = std::env::var("SHANHE_ARCHIVE_STAGE_ID")?;
    let origin = std::env::var("SHANHE_ARCHIVE_STAGE_ORIGIN")?;
    ensure!(isolation::valid_id(&id), "invalid archive id");
    let auth = Login::archive(&id).map_err(|_| anyhow::anyhow!("missing archive credential"))?;
    ensure!(
        auth.site.web() == origin && auth.site.host != "127.0.0.1",
        "unexpected origin"
    );
    let pause = AtomicBool::new(false);
    let mut db = Archive::open(":memory:")?;
    for pass in 1..=2 {
        ensure!(
            isolation::check_stage(&auth, &pause)? == State::Ready,
            "mock flag required"
        );
        let (mut snapshots, mut deltas, mut events) = (0, 0, 0);
        let status = sync(&mut db, &pause, 2, 20, |url| {
            let response = get(&auth, url, &pause)?;
            if url.starts_with("/api/v1/sync/snapshot?") {
                snapshots += 1;
            } else {
                deltas += 1;
                events += response.body["events"].as_array().map_or(0, Vec::len);
            }
            println!("P1 GET status={}", response.code);
            Ok(response)
        })?;
        ensure!(
            status == Status::Updated && db.pending()?.is_none(),
            "incomplete sync {status:?}"
        );
        let seq = db.committed()?.context("no progress")?.seq;
        println!(
            "pass={pass} snapshot_pages={snapshots} delta_pages={deltas} events={events} seq={seq}"
        );
        for kind in [
            "cards",
            "messages",
            "todos",
            "reply_logs",
            "category_corrections",
            "audit_logs",
        ] {
            println!("{kind}={}", db.all(kind)?.len());
        }
        println!(
            "refs={} timeline_first_500={}",
            db.p1_attachment_refs()?.len(),
            db.timeline("", "", 500, 0)?.len()
        );
    }
    Ok(())
}

#[test]
#[ignore = "explicit production read-only acceptance only"]
fn production_reader_full_and_delta() -> Result<()> {
    use crate::isolation::{check_environment, PROD};
    ensure!(
        std::env::var("SHANHE_PROD_READONLY").as_deref() == Ok(PROD),
        "not enabled"
    );
    let auth =
        Login::production_check(true).map_err(|_| anyhow::anyhow!("credentials unavailable"))?;
    let pause = AtomicBool::new(false);
    ensure!(
        check_environment(&auth, &pause, true)? == State::Ready,
        "production gate"
    );
    let mut db = Archive::open(":memory:")?;
    for pass in 1..=2 {
        let mut calls = 0;
        let result = sync(&mut db, &pause, 50, 12, |url| {
            calls += 1;
            if pass == 2 {
                ensure!(
                    url.starts_with("/api/v1/sync/changes?"),
                    "unexpected rebuild"
                );
            }
            get(&auth, url, &pause)
        })
        .map_err(|_| anyhow::anyhow!("archive validation failed"))?;
        ensure!(
            result == Status::Updated && db.pending()?.is_none(),
            "incomplete"
        );
        let msgs = db.all("messages")?.len();
        let replies = db.all("reply_logs")?.len();
        let mut shown = 0;
        loop {
            let n = db.timeline("", "", 50, u32::try_from(shown)?)?.len();
            shown += n;
            if n < 50 {
                break;
            }
        }
        ensure!(shown == msgs + replies, "timeline mismatch");
        println!(
            "PASS pass={pass} calls={calls} messages={msgs} replies={replies} timeline={shown}"
        );
    }
    Ok(())
}

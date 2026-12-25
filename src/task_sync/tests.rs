use super::*;
use serde_json::json;
use std::path::PathBuf;
use std::{fs, thread};
type Reply = (u64, String, String);

/// Single recorded response, using the same WinHTTP path as a live task client.
pub(crate) fn replay_one(request: &V, reply: Reply) -> Result<(u64, V)> {
    let (mut c, handle) = server(vec![reply]);
    let (code, body) = c.send(request)?;
    let log = handle.join().unwrap();
    assert_eq!(log.len(), 1);
    let (method, path) = target(request)?;
    assert!(log[0].0.starts_with(&format!("{method} {path} ")));
    assert_eq!(log[0].1, request["body"]);
    if code == 403 {
        assert_eq!(State::classify(code, &body), State::Auth);
    }
    if method != "GET" {
        let key = request["headers"]["Idempotency-Key"].as_str().unwrap();
        assert!(log[0].0.contains(&format!("Idempotency-Key: {key}\r\n")));
    }
    Ok((code, body))
}
fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("archive/tests/p2a-wire-v1.1")
}
fn steps() -> Vec<V> {
    let manifest: V =
        serde_json::from_slice(&fs::read(fixtures().join("manifest.json")).unwrap()).unwrap();
    manifest["steps"].as_array().unwrap().clone()
}
fn sample(s: &V) -> Reply {
    (
        s["http_status"].as_u64().unwrap(),
        String::new(),
        fs::read_to_string(fixtures().join(s["file"].as_str().unwrap())).unwrap(),
    )
}
fn server(replies: Vec<Reply>) -> (Client<'static>, thread::JoinHandle<Vec<(String, V)>>) {
    static PAUSE: AtomicBool = AtomicBool::new(false);
    let (auth, handle) = crate::isolation::fixture::server(replies);
    (
        Client {
            auth,
            pause: &PAUSE,
            loopback: true,
        },
        handle,
    )
}
#[test]
fn tasks_http_all_27_real_response_bodies() {
    let all = steps();
    assert_eq!(all.len(), 27);
    let (mut c, h) = server(all.iter().map(sample).collect());
    for step in &all {
        let mut request = step["request"].clone();
        if request["method"] != "GET" {
            let id = if request["method"] == "DELETE" {
                &request["query"]["operation_id"]
            } else {
                &request["body"]["operation_id"]
            };
            request["headers"] = json!({"Idempotency-Key":id});
        }
        let (code, b) = c.send(&request).unwrap();
        assert_eq!(code, step["http_status"]);
        assert_eq!(b, serde_json::from_str::<V>(&sample(step).2).unwrap());
    }
    let logs = h.join().unwrap();
    for ((header, body), s) in logs.iter().zip(&all) {
        let req = &s["request"];
        assert!(header.starts_with(&format!(
            "{} {}",
            req["method"].as_str().unwrap(),
            req["path"].as_str().unwrap()
        )));
        assert_eq!(body, &req["body"]);
        if req["method"] == "GET" {
            assert!(!header.contains("Idempotency-Key"))
        } else {
            let op = if body.is_null() {
                &req["query"]["operation_id"]
            } else {
                &body["operation_id"]
            };
            assert!(header.contains(&format!("Idempotency-Key: {}\r\n", op.as_str().unwrap())));
        }
    }
    assert!(logs[20].0.contains("expected_etag=%22etag-mock-0017%22"));
    assert!(logs[11].0.contains("?reconcile=true "));
}
fn temp() -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "shanhe-sandbox-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir(&dir).unwrap();
    dir
}
#[test]
fn tasks_http_real_queue_lost_reply_restart_and_reconcile() {
    let dir = temp();
    let path = dir.join(FILE);
    let mut db = Store::open(&path).unwrap();
    let all = steps();
    let (mut c, h) = server(all[..6].iter().map(sample).collect());
    let out = round(&mut db, &mut c, true, true, 100);
    assert_eq!(out.state, State::Ready);
    assert_eq!(out.total, Some(3));
    let log = h.join().unwrap();
    assert!(log[3].0.contains("page_token=2"));
    assert_eq!(
        db.watermark("list_work_01").unwrap().unwrap(),
        "2026-12-23T02:00:10Z"
    );
    db.save(None, "list_work_01", "响应丢失核对任务", "模拟超时", "")
        .unwrap();
    let id = db.pending().unwrap()[0].op.clone();
    let (mut c, h) = server(vec![(0, String::new(), String::new())]);
    let out = round(&mut db, &mut c, false, false, 101);
    assert_eq!(out.state, State::Offline);
    assert_eq!(h.join().unwrap()[0].1["operation_id"], id);
    assert_eq!(db.next_dispatch().unwrap(), Some(116));
    drop(db);
    let mut db = Store::open(&path).unwrap();
    let mut recovery = sample(&all[11]);
    recovery.2 = recovery.2.replace("op-wire-lost-1", &id);
    let (mut c, h) = server(vec![recovery]);
    let out = round(&mut db, &mut c, false, false, 132);
    let requests = h.join().unwrap();
    assert!(requests[0]
        .0
        .starts_with(&format!("GET {ROOT}/operations/{id}?reconcile=true ")));
    assert_eq!(out.total, Some(4));
    assert_eq!(out.retry, None);
    assert_eq!(db.queue_counts().unwrap(), (0, 0));
    drop(db);
    fs::remove_file(path).unwrap();
    fs::remove_dir(dir).unwrap();
}
#[test]
fn tasks_http_redirect_auth_and_backoff() {
    let all = steps();
    let mut replies: Vec<_> = all[24..].iter().map(sample).collect();
    replies[1].1 = "Retry-After: 95\r\n".into();
    replies.push((
        302,
        "Location: http://127.0.0.1:1/other\r\n".into(),
        "{}".into(),
    ));
    let (mut c, h) = server(replies);
    let mut db = Store::open(Path::new(":memory:")).unwrap();
    for expected in [State::Auth, State::Limited(95), State::Auth, State::Offline] {
        assert_eq!(round(&mut db, &mut c, true, true, 100).state, expected);
    }
    assert_eq!(h.join().unwrap().len(), 4);
}
#[test]
fn sandbox_binding_and_route_boundaries() {
    let dir = temp();
    let bind = |host: &str| Profile::bind(&dir, "test-1", host.into());
    let profile = bind("https://a.test/").unwrap();
    assert!(bind("https://a.test/").is_err());
    drop(profile);
    assert!(bind("https://b.test/").is_err());
    assert!(bind("https://a.test/").is_ok());
    assert!(!valid_id("../other"));
    for path in [
        "/api/v1/cards",
        "/api/v1/tasks/../reply",
        "/api/v1/tasks/%2e%2e/abc",
        "/api/v1/tasks/list/abc?a",
        "/api/v1/tasks/list/abc%2freply",
    ] {
        assert!(target(&json!({"method":"PATCH","path":path,"query":{}})).is_err());
    }
    assert_eq!(
        target(&json!({"method":"GET","path":ROOT,"query":{"page_token":"中+/?&"}}))
            .unwrap()
            .1,
        "/api/v1/tasks?page_token=%E4%B8%AD%2B%2F%3F%26"
    );
    let p = dir.join("tasks-test-test-1");
    fs::remove_file(p.join(FILE)).unwrap();
    fs::remove_file(p.join("session.lock")).unwrap();
    fs::remove_dir(p).unwrap();
    fs::remove_dir(dir).unwrap();
}
#[test]
fn scheduler_respects_backoff_auth_and_writes_during_sync() {
    let now = Instant::now();
    let mut s = Schedule::new(now);
    assert!(s.due(now));
    s.finish(now, &Outcome::fail(State::Ready), true, true);
    assert!(!s.due(now + Duration::from_secs(299)));
    assert!(s.due(now + Duration::from_secs(300)));
    s.write = Some(now);
    s.finish(now, &Outcome::fail(State::Limited(95)), false, false);
    assert!(!s.due(now + Duration::from_secs(94)));
    assert!(s.due(now + Duration::from_secs(95)));
    s.finish(now, &Outcome::fail(State::Auth), true, false);
    assert!(!s.due(now + Duration::from_secs(86400)));
}

#[test]
fn tasks_http_background_worker_lock_resume_and_idle() {
    let dir = temp();
    let mut replies = vec![(
        200,
        String::new(),
        json!({"ok":true,"mock_mode":true}).to_string(),
    )];
    replies.extend(steps()[..6].iter().map(sample));
    let (c, h) = server(replies);
    let profile = Profile::bind(&dir, "worker", c.auth.site.web()).unwrap();
    let path = profile.path.clone();
    let mut session = Session::with_profile(Arc::new(profile));
    assert_eq!(session.profile.id, "worker");
    session.test_login = Some(c.auth);
    assert_eq!(session.tick(true), None);
    assert!(session.running.is_none());
    assert_eq!(session.tick(false), None);
    assert!(session.running.is_some());
    let until = Instant::now() + Duration::from_secs(10);
    loop {
        if let Some(n) = session.tick(false) {
            assert_eq!(n, Some(3));
            break;
        }
        assert!(Instant::now() < until);
        thread::sleep(Duration::from_millis(4));
    }
    assert!(session.connected);
    assert_eq!(h.join().unwrap().len(), 7);
    assert_eq!(Store::cached_total(&path).unwrap(), Some(3));
    assert_eq!(session.tick(false), None);
    assert!(session.running.is_none());
    drop(session);
    let sub = path.parent().unwrap();
    fs::remove_file(&path).unwrap();
    fs::remove_file(sub.join("session.lock")).unwrap();
    fs::remove_dir(sub).unwrap();
    fs::remove_dir(dir).unwrap();
}

#[test]
fn tasks_http_stop_before_authorization_on_unconfirmed_mock() {
    let cases = [
        json!({"ok":true}),
        json!({"ok":true,"mock_mode":false}),
        json!({"ok":true,"mock_mode":"true"}),
        json!({"ok":false,"mock_mode":true}),
    ];
    let (c, h) = server(
        cases
            .iter()
            .map(|b| (200, String::new(), b.to_string()))
            .collect(),
    );
    for expected in [
        State::UnsafeOrigin,
        State::UnsafeOrigin,
        State::UnsafeOrigin,
        State::Offline,
    ] {
        assert_eq!(c.check_stage().unwrap(), expected);
    }
    assert!(h
        .join()
        .unwrap()
        .iter()
        .all(|(h, _)| h.starts_with("GET /api/v1/health ")));
}
#[test]
fn tasks_http_interrupted_incremental_keeps_first_watermark() {
    let all = steps();
    let mut db = Store::open(Path::new(":memory:")).unwrap();
    let (mut c, h) = server(all[..6].iter().map(sample).collect());
    assert_eq!(round(&mut db, &mut c, true, true, 100).total, Some(3));
    h.join().unwrap();
    let list = "list_work_01";
    db.select(None, false).unwrap();
    db.select(Some(list), true).unwrap();
    let mark = db.watermark(list).unwrap();
    let (mut c, h) = server(vec![
        sample(&all[0]),
        sample(&all[1]),
        sample(&all[16]),
        (503, String::new(), "{}".into()),
    ]);
    assert_eq!(
        round(&mut db, &mut c, true, false, 101).state,
        State::Offline
    );
    assert!(h.join().unwrap()[3].0.contains("page_token="));
    assert_eq!(db.total().unwrap(), None);
    assert_eq!(db.watermark(list).unwrap(), mark);
    let (mut c, h) = server(
        [0, 1, 17, 18, 0, 1, 23]
            .into_iter()
            .map(|i| sample(&all[i]))
            .collect(),
    );
    assert_eq!(round(&mut db, &mut c, true, false, 102).total, Some(5));
    assert_eq!(db.watermark(list).unwrap().unwrap(), "2026-12-23T02:03:45Z");
    assert_eq!(round(&mut db, &mut c, true, false, 103).total, Some(4));
    let log = h.join().unwrap();
    assert!(log[2].0.contains("updated_min=2026-12-23T02%3A00%3A10Z"));
    assert!(!log[2].0.contains("page_token="));
    assert!(log[6].0.contains("updated_min=2026-12-23T02%3A03%3A45Z"));
}

#[test]
fn production_reader_no_mutations() -> Result<()> {
    for s in steps() {
        let req = &s["request"];
        let safe = req["method"] == "GET"
            && (req["path"] == "/api/v1/tasks" || req["path"] == "/api/v1/tasks/lists");
        assert_eq!(read_request(req).is_ok(), safe);
    }
    let mut db = Store::open(Path::new(":memory:"))?;
    let all = steps();
    let (mut c, h) = server(all[..6].iter().map(sample).collect());
    let out = sync_round(&mut db, &mut c, true, true, 100, true);
    assert_eq!(out.state, State::Ready);
    assert_eq!(out.total, Some(3));
    assert_eq!(out.retry, None);
    let log = h.join().unwrap();
    assert_eq!(log.len(), 6);
    assert!(log
        .iter()
        .all(|(head, b)| head.starts_with("GET ") && b.is_null()));
    db.save(None, "list_work_01", "test", "", "")?;
    let (mut c, h) = server(vec![]);
    assert_ne!(
        sync_round(&mut db, &mut c, true, true, 101, true).state,
        State::Ready
    );
    assert!(h.join().unwrap().is_empty());
    assert_eq!(db.queue_counts()?.0, 1);
    Ok(())
}

#[test]
fn production_profiles_never_share_sandbox() -> Result<()> {
    let root = temp();
    let profile = Profile::readonly(&root, Area::Tasks)?;
    let archive = Profile::readonly(&root, Area::Archive)?;
    assert!(profile.production && archive.production);
    assert_ne!(profile.path, archive.path);
    assert!(Profile::readonly(&root, Area::Tasks).is_err());
    let other = Profile::create(&root, &profile.id, profile.origin.clone(), Area::Tasks)?;
    assert_ne!(other.path, profile.path);
    assert!(!other.production);
    let (client, log) = server(vec![]);
    assert_eq!(
        profile.check(&client.auth, client.pause)?,
        State::UnsafeOrigin
    );
    assert!(log.join().unwrap().is_empty());
    let mut s = Session::with_profile(Arc::new(profile));
    s.wake(false);
    assert!(s.schedule.write.is_none());
    assert!(s.tick(true).is_none() && s.running.is_none());
    drop((s, archive, other));
    fs::remove_dir_all(root)?;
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
        Login::production_check(false).map_err(|_| anyhow::anyhow!("credentials unavailable"))?;
    let pause = AtomicBool::new(false);
    ensure!(
        check_environment(&auth, &pause, true)? == State::Ready,
        "production gate"
    );
    let mut client = Client {
        auth,
        pause: &pause,
        loopback: false,
    };
    let mut db = Store::open(Path::new(":memory:"))?;
    for full in [true, false] {
        let out = sync_round(&mut db, &mut client, true, full, epoch(), true);
        ensure!(
            out.state == State::Ready && out.retry.is_none() && db.queue_counts()? == (0, 0),
            "task refresh failed"
        );
        let lists = db.lists()?;
        ensure!(
            !lists.is_empty()
                && lists
                    .iter()
                    .all(|l| db.watermark(&l.id).ok().flatten().is_some()),
            "invalid watermark"
        );
        let count = out.total.context("incomplete counts")?;
        let visible = db.view(0, "", "2026-12-24")?.len();
        ensure!(count == visible, "board mismatch");
        println!(
            "PASS full={} lists={} open={count} queued=0",
            full as u8,
            lists.len()
        );
    }
    Ok(())
}

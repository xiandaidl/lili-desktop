//! Opt-in post-deployment acceptance, compiled only in the Windows test binary.
//! Both databases are in-memory. Only aggregate counts may leave this module.
use super::*;
use crate::isolation::PROD;

fn health(b: &V) -> bool {
    b["ok"] == true && b["mock_mode"] == false && b["timezone"] == "Asia/Shanghai"
}

pub(super) fn tasks(login: &Login, todos: &[V]) -> Result<(usize, usize, usize)> {
    let mut db = Store::open(Path::new(":memory:"))?;
    let pause = AtomicBool::new(false);
    let (mut catalog, mut pages) = (Vec::new(), Vec::new());
    let mut fetch = |req: &V| {
        ensure!(
            catalog.len() + pages.len() < 55,
            "task request budget reached"
        );
        let (method, url) = crate::task_sync::target(req)?;
        ensure!(
            method == "GET"
                && matches!(
                    req["path"].as_str(),
                    Some("/api/v1/tasks/lists" | "/api/v1/tasks")
                ),
            "read route required"
        );
        let reply = get(login, &url, &pause)?;
        ensure!(reply.code == 200, "task read HTTP {}", reply.code);
        if req["path"] == "/api/v1/tasks/lists" {
            catalog.push(reply.body.clone());
        } else {
            pages.push(reply.body.clone());
        }
        Ok((200, reply.body))
    };
    db.pull_catalog(&mut fetch)?;
    let lists = db.lists()?;
    for list in &lists {
        db.pull_list(&list.id, true, &mut fetch)?;
    }
    let linked = verify_links(todos, &catalog, &pages)?;
    ensure!(db.queue_counts()? == (0, 0), "unexpected pending write");
    let remote: usize = pages
        .iter()
        .map(|p| p["items"].as_array().unwrap().len())
        .sum();
    println!(
        "PASS catalog_pages={} task_pages={} remote={remote} queued=0",
        catalog.len(),
        pages.len()
    );
    Ok((lists.len(), db.total()?.context("unknown count")?, linked))
}

fn archive(login: &Login) -> Result<Archive> {
    let pause = AtomicBool::new(false);
    let mut db = Archive::open(":memory:")?;
    let mut id = None;
    let mut token = None;
    let mut attempts = HashSet::new();
    for page in 1..=55 {
        let r = get(login, &uri(true, token.as_deref(), 50)?, &pause)?;
        ensure!(r.code == 200, "snapshot HTTP {}", r.code);
        for item in r.body["items"].as_array().context("snapshot items")? {
            for reply in item["reply_logs"].as_array().context("reply logs")? {
                let id = reply["reply_attempt_id"]
                    .as_str()
                    .context("reply attempt ID")?;
                ensure!(
                    !id.trim().is_empty() && attempts.insert(id.to_owned()),
                    "invalid or duplicate reply attempt"
                );
            }
        }
        let current = r.body["snapshot_id"].as_str().context("no snapshot ID")?;
        ensure!(
            id.get_or_insert_with(|| current.to_owned()) == current,
            "snapshot changed"
        );
        db.p1_snapshot(token.as_deref(), &r.body)?;
        if r.body["has_more"] == false {
            ensure!(
                db.committed()?.is_some() && db.pending()?.is_none(),
                "incomplete publication"
            );
            for k in KINDS {
                ensure!(
                    r.body["snapshot_counts"][k] == db.all(k)?.len(),
                    "count mismatch for {k}"
                );
            }
            ensure!(
                r.body["snapshot_counts"]["distinct_attachment_refs"]
                    == db.p1_attachment_refs()?.len(),
                "reference mismatch"
            );
            ensure!(
                attempts.len() == db.all("reply_logs")?.len(),
                "reply count mismatch"
            );
            println!(
                "PASS snapshot_pages={page} attempts={} corrections={} audits={} references={}",
                attempts.len(),
                db.all("category_corrections")?.len(),
                db.all("audit_logs")?.len(),
                db.p1_attachment_refs()?.len()
            );
            return Ok(db);
        }
        token = Some(
            r.body["next_cursor"]
                .as_str()
                .context("missing cursor")?
                .to_owned(),
        );
    }
    anyhow::bail!("archive request budget reached")
}

#[test]
fn frozen_pages_offline() -> Result<()> {
    for b in [
        json!({"ok":true}),
        json!({"ok":true,"mock_mode":true,"timezone":"Asia/Shanghai"}),
        json!({"ok":false,"mock_mode":false,"timezone":"Asia/Shanghai"}),
    ] {
        assert!(!health(&b));
    }
    let (login, h) = crate::isolation::fixture::server(
        [
            include_str!("../../../../../archive/tests/unified-v1/01_p1_snapshot_page1.json"),
            include_str!("../../../../../archive/tests/unified-v1/02_p1_snapshot_page2.json"),
        ]
        .iter()
        .map(|s| (200, String::new(), s.to_string()))
        .collect(),
    );
    let db = archive(&login)?;
    assert_eq!(db.all("todos")?.len(), 3);
    let requests = h.join().unwrap();
    assert!(requests
        .iter()
        .all(|(hdr, b)| hdr.starts_with("GET /api/v1/sync/snapshot?") && b.is_null()));
    assert!(requests[1].0.contains("cursor="));
    Ok(())
}

#[test]
#[ignore = "only after an explicitly approved production deployment and read-only credential handoff"]
fn production_readonly_acceptance() -> Result<()> {
    ensure!(
        std::env::var("SHANHE_PROD_READONLY").as_deref() == Ok(PROD),
        "production acceptance not enabled"
    );
    let arch = Login::production_check(true)
        .map_err(|_| anyhow::anyhow!("archive credential unavailable"))?;
    let task = Login::production_check(false)
        .map_err(|_| anyhow::anyhow!("tasks credential unavailable"))?;
    ensure!(
        arch.site.web() == PROD && task.site.web() == PROD && arch.headers != task.headers,
        "wrong credential binding"
    );
    let pause = AtomicBool::new(false);
    let req = Request::open(
        &arch.site.host,
        arch.site.port,
        "/api/v1/health",
        None,
        "GET",
        false,
    )?;
    ensure!(
        req.send(None)? == 200
            && health(&serde_json::from_slice(
                &req.body(8192, &pause).context("health missing")?
            )?),
        "production health check failed"
    );
    denied(&arch, "/api/v1/tasks/lists", &pause)?;
    denied(&task, "/api/v1/sync/snapshot?limit=1", &pause)?;
    println!("PASS health=200 archive_denied=403 tasks_denied=403");
    let mut db = archive(&arch).map_err(|_| anyhow::anyhow!("archive verification incomplete"))?;
    let todos = db.all("todos")?;
    ensure!(
        !todos.is_empty() && todos.iter().any(|t| t["sync_status"] == "synced"),
        "no delivered tasks to check"
    );
    let (n, open, linked) = tasks(&task, &todos)
        .map_err(|_| anyhow::anyhow!("task or delivery verification incomplete"))?;
    let boundary = db.committed()?.context("missing snapshot boundary")?;
    let delta = get(&arch, &uri(false, Some(&boundary.cursor), 50)?, &pause)?;
    ensure!(delta.code == 200, "delta HTTP {}", delta.code);
    let events = delta.body["events"].as_array().context("missing events")?;
    ensure!(delta.body["has_more"] == false, "delta requires catch-up");
    db.p1_delta(&delta.body)
        .map_err(|_| anyhow::anyhow!("delta validation failed"))?;
    let after = db.committed()?.context("missing delta boundary")?;
    println!(
        "PASS snapshot_seq={} events={} final_seq={}",
        boundary.seq,
        events.len(),
        after.seq
    );
    ensure!(
        events.is_empty() && boundary.cursor == after.cursor,
        "live changes during verification, rerun for stable comparison"
    );
    println!(
        "PASS cards={} messages={} replies={} deliveries={} linked={linked} lists={n} open={open}",
        db.all("cards")?.len(),
        db.all("messages")?.len(),
        db.all("reply_logs")?.len(),
        todos.len()
    );
    Ok(())
}

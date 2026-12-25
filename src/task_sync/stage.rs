//! Manual, opt-in HTTPS acceptance test. Only use a temporary session
//! credential for the named mock service. Never edit any pre-seeded row.
use super::*;
use serde_json::json;
use shanhe_archive::tasks::Task;
mod unified;
pub(crate) use unified::{unified_after_epoch, unified_restart, unified_writes};

const ID: &str = "desktop_p2a_stage_01";
const ORIGIN: &str = "https://p2a-stage.example.invalid/";
const LIST: &str = "list_empty_01";
const DAY: &str = "2026-12-23";

/// Expose only the catalog and full-list GET operations to the joint baseline.
pub(crate) fn unified_catalog(auth: Login, db: &mut Store) -> Result<Vec<V>> {
    ensure!(
        auth.site.web() == "https://unified-stage.example.invalid/",
        "wrong task sandbox"
    );
    let pause = AtomicBool::new(false);
    let mut client = Client {
        auth,
        pause: &pause,
        loopback: false,
    };
    ensure!(client.check_stage()? == State::Ready, "mock required");
    read_catalog(&mut client, db)
}

fn read_catalog(client: &mut Client, db: &mut Store) -> Result<Vec<V>> {
    let mut pages = Vec::new();
    let mut read = |req: &V| {
        ensure!(req["method"] == "GET", "read-only baseline");
        let (code, b) = client.send(req)?;
        ensure!(code == 200, "unexpected tasks status {code}");
        pages.push(b.clone());
        Ok((code, b))
    };
    db.pull_catalog(&mut read)?;
    let lists = db.lists()?;
    ensure!(lists.len() == 3, "unexpected catalog");
    for list in lists {
        db.pull_list(&list.id, true, &mut read)?;
    }
    Ok(pages)
}

fn login() -> Result<Login> {
    let login = Login::isolated(ID).map_err(|_| anyhow::anyhow!("credential unavailable"))?;
    ensure!(login.site.web() == ORIGIN, "wrong sandbox");
    Ok(login)
}
fn initial(db: &Store) -> Result<()> {
    let lists = db.lists()?;
    let open = db.view(0, "", DAY)?;
    let done = db.view(5, "", DAY)?;
    ensure!(
        lists.len() == 3
            && ["list_work_01", "list_personal_01", LIST]
                .iter()
                .all(|id| lists.iter().any(|l| l.id == *id)),
        "unexpected lists"
    );
    ensure!(
        open.len() == 3
            && done.len() == 1
            && db.total()? == Some(3)
            && done[0].remote.as_deref() == Some("gtask_w_03"),
        "unexpected initial data"
    );
    ensure!(
        open.iter()
            .any(|r| r.remote.as_deref() == Some("gtask_w_01")
                && r.due == "2026-12-28"
                && !r.notes.contains("[sync:")),
        "card projection"
    );
    ensure!(
        open.iter().chain(&done).all(|t| t.list != LIST),
        "test list is in use"
    );
    Ok(())
}
fn row(db: &Store, title: &str, done: bool) -> Result<Task> {
    let mut items = db.view(if done { 5 } else { 0 }, title, DAY)?;
    ensure!(
        items.len() == 1 && items[0].title == title && items[0].list == LIST,
        "test row mismatch"
    );
    Ok(items.remove(0))
}
fn send(c: &mut Client, r: &V) -> Result<(u64, V)> {
    let (status, b) = c.send(r)?;
    println!(
        "{} /tasks{} -> {status}",
        r["method"].as_str().unwrap_or("?"),
        if r["path"] == ROOT { "" } else { "/…" }
    );
    Ok((status, b))
}
fn step(db: &mut Store, c: &mut Client, status: u64) -> Result<V> {
    let d = db.claim(epoch())?.context("missing pending request")?;
    let (code, body) = send(c, &d.request)?;
    ensure!(code == status, "unexpected status {code}");
    db.receive(&d, code, &body, epoch())?;
    Ok(body)
}
fn one_list(db: &mut Store, c: &mut Client, full: bool) -> Result<()> {
    db.pull_list(LIST, full, &mut |r| send(c, r))
}
fn exercise(
    db: &mut Store,
    c: &mut Client,
    title: &str,
    d: &shanhe_archive::tasks::Dispatch,
) -> Result<()> {
    let (status, b) = send(c, &d.request)?;
    ensure!(
        status == 201 && b["task"]["tasklist_id"] == LIST && b["task"]["title"] == title,
        "create failed"
    );
    let (status, replay) = send(c, &d.request)?;
    ensure!(
        status == 201
            && replay["idempotent_replay"] == true
            && replay["task"]["google_task_id"] == b["task"]["google_task_id"],
        "idempotency"
    );
    let mut different = d.request.clone();
    different["body"]["user_notes"] = json!("不同载荷");
    let (code, body) = send(c, &different)?;
    ensure!(
        code == 409 && body["error"]["code"] == "IDEMPOTENCY_CONFLICT",
        "payload conflict"
    );
    // Discard the first receipt. The actual queue must issue a lookup, not create again.
    let lookup = db.claim(epoch() + 16)?.context("lookup missing")?;
    ensure!(
        lookup.lookup && lookup.operation_id == d.operation_id,
        "unsafe retry"
    );
    let (code, body) = send(c, &lookup.request)?;
    ensure!(code == 200, "lookup failed");
    db.receive(&lookup, code, &body, epoch())?;
    ensure!(db.queue_counts()? == (0, 0), "unresolved operation");
    one_list(db, c, false)?;
    let item = row(db, title, false)?;
    ensure!(
        item.due == "2026-12-29"
            && item.notes == "本机联调"
            && item.remote.as_deref() == b["task"]["google_task_id"].as_str(),
        "wrong row"
    );
    println!("PASS create, replay, payload conflict, dropped receipt and lookup");

    let mut other = Store::open(Path::new(":memory:"))?;
    other.pull_catalog(&mut |r| send(c, r))?;
    one_list(&mut other, c, true)?;
    let stale = row(&other, title, false)?;
    other.save(Some(&stale), LIST, title, "另一端编辑", &stale.due)?;
    db.save(Some(&item), LIST, title, "中文备注更新", &item.due)?;
    let patch = step(db, c, 200)?;
    ensure!(
        patch["task"]["notes"]
            .as_str()
            .is_some_and(|v| v.contains(&format!("[op:{}]", d.operation_id))),
        "lost system marker"
    );
    let updated = row(db, title, false)?;
    ensure!(
        updated.notes == "中文备注更新" && updated.due == item.due,
        "date changed or marker leaked"
    );
    let conflict = step(&mut other, c, 409)?;
    ensure!(
        conflict["error"]["code"] == "TASK_CONFLICT" && other.queue_counts()? == (1, 1),
        "no conflict"
    );
    let draft = other.pending()?.remove(0);
    other.resolve(&draft, false)?;
    ensure!(
        row(&other, title, false)?.notes == "中文备注更新",
        "conflict resolution"
    );
    db.save(Some(&updated), LIST, title, &updated.notes, "")?;
    step(db, c, 200)?;
    let item = row(db, title, false)?;
    ensure!(item.due.is_empty(), "date was not cleared");
    db.change(&item, false)?;
    step(db, c, 200)?;
    let complete = row(db, title, true)?;
    ensure!(db.total()? == Some(3), "completed count");
    db.change(&complete, false)?;
    step(db, c, 200)?;
    let open = row(db, title, false)?;
    ensure!(db.total()? == Some(4), "reopened count");
    println!("PASS notes, marker, date, two-client stale etag, complete and reopen");
    db.change(&open, true)?;
    let delete = db.claim(epoch())?.context("no delete")?;
    let (code, b) = send(c, &delete.request)?;
    ensure!(code == 200, "delete failed");
    db.receive(&delete, code, &b, epoch())?;
    let mut again = delete.request.clone();
    let key = format!("{}-again", delete.operation_id);
    again["query"]["operation_id"] = json!(key);
    again["headers"]["Idempotency-Key"] = json!(key);
    let (code, b) = send(c, &again)?;
    ensure!(code == 200 && b["already_deleted"] == true, "repeat delete");
    let old = row(&other, title, false)?;
    other.save(Some(&old), LIST, title, "删除后编辑", &old.due)?;
    let gone = step(&mut other, c, 404)?;
    ensure!(
        gone["error"]["code"] == "TASK_DELETED",
        "missing delete notice"
    );
    one_list(&mut other, c, false)?;
    one_list(db, c, false)?;
    ensure!(
        db.queue_counts()? == (0, 0)
            && db.total()? == Some(3)
            && db.view(0, title, DAY)?.is_empty(),
        "resurrection"
    );
    println!("PASS delete, repeat delete, 404 and delta");
    Ok(())
}
#[test]
#[ignore = "manual HTTPS sandbox only, writes and cleans a uniquely identified synthetic task"]
fn windows_https() -> Result<()> {
    ensure!(
        std::env::var("SHANHE_STAGE_ACCEPT").ok().as_deref() == Some(ID),
        "explicit sandbox opt-in required"
    );
    let pause = AtomicBool::new(false);
    let mut c = Client {
        auth: login()?,
        pause: &pause,
        loopback: false,
    };
    ensure!(c.check_stage()? == State::Ready, "mock flag required");
    let root =
        std::env::temp_dir().join(format!("shanhe-accept-{}-{}", std::process::id(), epoch()));
    std::fs::create_dir(&root)?;
    let mut session = Session::start(&root, ID)?;
    session.test_login = Some(login()?);
    let limit = Instant::now() + Duration::from_secs(50);
    loop {
        if let Some(total) = session.tick(false) {
            ensure!(
                session.connected && total == Some(3),
                "background sync {}",
                session.label
            );
            break;
        }
        ensure!(Instant::now() < limit, "worker timeout");
        std::thread::sleep(Duration::from_millis(60));
    }
    let path = session.path().to_owned();
    let mut db = Store::open(&path)?;
    initial(&db)?;
    println!(
        "PASS Windows credential, TLS, mock gate and background sync: 3 lists, 4 tasks, 3 open"
    );
    let title = format!("狸狸通讯社联调-{}-{}", epoch(), std::process::id());
    db.save(None, LIST, &title, "本机联调", "2026-12-29")?;
    let d = db.claim(epoch())?.context("create packet")?;
    let result = exercise(&mut db, &mut c, &title, &d);
    // On any failure only remove the exact row bearing our fresh operation marker.
    ensure!(
        c.check_stage()? == State::Ready,
        "mock check failed before cleanup"
    );
    let mut verify = Store::open(Path::new(":memory:"))?;
    verify.pull_catalog(&mut |r| send(&mut c, r))?;
    let mut owned = None;
    verify.pull_list(LIST, true, &mut |r| {
        let (code, page) = send(&mut c, r)?;
        for item in page["items"].as_array().context("items")? {
            if item["title"] == title
                && item["tasklist_id"] == LIST
                && item["is_deleted"] == false
                && item["notes"]
                    .as_str()
                    .is_some_and(|s| s.contains(&format!("[op:{}]", d.operation_id)))
            {
                owned = item["google_task_id"].as_str().map(str::to_owned);
            }
        }
        Ok((code, page))
    })?;
    if let Some(id) = owned {
        let target = row(&verify, &title, false).or_else(|_| row(&verify, &title, true))?;
        ensure!(target.remote.as_ref() == Some(&id), "cleanup mismatch");
        verify.change(&target, true)?;
        step(&mut verify, &mut c, 200)?;
    }
    for list in verify.lists()? {
        verify.pull_list(&list.id, true, &mut |r| send(&mut c, r))?;
    }
    initial(&verify)?;
    println!("PASS final recount, 3 lists, 4 original tasks, 3 open, test list empty");
    drop(db);
    drop(session);
    let parent = path.parent().unwrap();
    std::fs::remove_file(&path)?;
    std::fs::remove_file(parent.join("session.lock"))?;
    std::fs::remove_dir(parent)?;
    std::fs::remove_dir(root)?;
    result
}

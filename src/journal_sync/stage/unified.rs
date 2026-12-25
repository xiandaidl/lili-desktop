//! Opt-in joint acceptance. Initial checks are GET-only. Each later phase runs separately.
use super::*;
use serde_json::json;
use shanhe_archive::tasks::Store;
mod phase_a;
mod phase_b;
mod phase_c;
mod preflight;

const ROOT: &str = "https://unified-stage.example.invalid/";
const ARCH: &str = "desktop_unified_arch_01";
const TASK: &str = "desktop_unified_tasks_01";
const CURSOR: &str = "ep_88428e3d0cdb4315:4";
const WORK: &str = "list_work_01";
const PERSONAL: &str = "list_personal_01";
const EMPTY: &str = "list_empty_01";
const LINK: &str = "mock-gtask-card_1-2598fa76";

fn root() -> Result<std::path::PathBuf> {
    let run = std::env::var("SHANHE_UNIFIED_RUN")?;
    ensure!(
        run.len() == 32 && run.bytes().all(|c| c.is_ascii_hexdigit()),
        "invalid run"
    );
    Ok(Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("out/archive-checks")
        .join(format!("unified-{run}")))
}
fn denied(auth: &Login, path: &str, pause: &AtomicBool) -> Result<()> {
    let req = Request::open(&auth.site.host, auth.site.port, path, None, "GET", false)?;
    ensure!(req.send(Some(&auth.headers))? == 403, "expected 403 {path}");
    let b: V = serde_json::from_slice(&req.body(65536, pause).context("missing denial")?)?;
    ensure!(
        b["error"]["code"] == "INSUFFICIENT_SCOPE",
        "wrong error {path}"
    );
    Ok(())
}
fn archive_baseline(db: &Archive) -> Result<V> {
    ensure!(
        db.committed()?.context("unpublished")?.cursor == CURSOR && db.pending()?.is_none(),
        "unexpected cursor"
    );
    for (kind, count) in KINDS.into_iter().zip([5, 6, 3, 2, 0, 1]) {
        ensure!(db.all(kind)?.len() == count, "wrong {kind} count");
    }
    let cards = db.all("cards")?;
    ensure!(
        ["pending", "ignored", "todo", "replied"]
            .map(|s| cards.iter().filter(|c| c["status"] == s).count())
            == [1, 1, 3, 0],
        "card states"
    );
    ensure!(
        cards
            .iter()
            .any(|c| c["id"] == 4 && c["status"] == "ignored")
            && cards
                .iter()
                .any(|c| c["id"] == 5 && c["status"] == "pending"),
        "unexpected source state"
    );
    ensure!(
        db.all("messages")?
            .iter()
            .filter(|m| m["card_id"] == 1)
            .count()
            == 2,
        "merged messages"
    );
    let refs = db.p1_attachment_refs()?;
    ensure!(
        refs.len() == 3
            && ["$MEDIA_UNI_001", "FILE_UNI_001", "FILE_UNI_002"]
                .iter()
                .all(|k| refs.iter().any(|(_, id)| id == k)),
        "reference count"
    );
    let replies = db.all("reply_logs")?;
    for key in [
        "ra_leg_1da924a510ed08831766e30f",
        "ra_leg_1da924a510ed08831766e30f_2",
    ] {
        ensure!(
            replies
                .iter()
                .any(|r| r["status"] == "failed" && r["reply_attempt_id"] == key),
            "legacy attempts"
        );
    }
    ensure!(
        db.timeline("", "", 100, 0)?.len() == 8
            && db.filtered_timeline("", "", Origin::Failed, 100, 0)?.len() == 2,
        "journal projection"
    );
    ensure!(
        db.filtered_timeline("", "", Origin::Mine, 100, 0)?
            .iter()
            .any(|e| e.card_status == "ignored"),
        "ignored self message"
    );
    let todos = db.all("todos")?;
    for id in [2, 3] {
        ensure!(
            todos.iter().any(|t| t["card_id"] == id
                && t["google_tasklist_id"] == "@default"
                && t["google_task_id"] == "mock-gtask-1"),
            "missing historical todo"
        );
    }
    let todo = todos
        .into_iter()
        .find(|t| t["card_id"] == 1)
        .context("missing Outbox todo")?;
    ensure!(
        todo["id"] == 3
            && todo["google_task_id"] == LINK
            && todo["google_tasklist_id"] == WORK
            && todo["sync_status"] == "synced",
        "Outbox identity"
    );
    Ok(todo)
}
fn tasks_baseline(db: &Store, pages: &[V], todo: &V) -> Result<()> {
    ensure!(
        pages.len() == 4
            && pages[0]["lists"].as_array().is_some_and(|a| a
                .iter()
                .any(|l| l["tasklist_id"] == WORK && l["is_default"] == true)),
        "catalog"
    );
    for (list, len, open) in [(WORK, 4, 3), (PERSONAL, 2, 2), (EMPTY, 0, 0)] {
        let page = pages
            .iter()
            .find(|p| p["tasklist_id"] == list)
            .context("missing list response")?;
        let items = page["items"].as_array().context("missing items")?;
        ensure!(
            page["sync_state"] == "complete"
                && page["open_count_known"] == true
                && page["open_count"] == open
                && items.len() == len,
            "list baseline {list}"
        );
        if list != EMPTY {
            let external = items
                .iter()
                .find(|t| t["google_task_id"] == "mock-gtask-1")
                .context("missing same ID")?;
            ensure!(
                external["origin"] == "external_google"
                    && external.get("card_id") == Some(&V::Null)
                    && external.get("workbench_todo_id") == Some(&V::Null),
                "ambiguous association"
            );
        }
        if list == WORK {
            let link = items
                .iter()
                .find(|t| t["google_task_id"] == todo["google_task_id"])
                .context("no task link")?;
            ensure!(
                link["origin"] == "workbench_card"
                    && link["card_id"] == todo["card_id"]
                    && link["workbench_todo_id"] == todo["id"]
                    && link["system_markers"] == json!(["[sync:card_1]"]),
                "source marker"
            );
            ensure!(
                items
                    .iter()
                    .any(|t| t["google_task_id"] == "gtask_ext_work_01"
                        && t["has_google_deadline"] == true),
                "deadline"
            );
        }
        db.select(None, false)?;
        db.select(Some(list), true)?;
        ensure!(db.total()? == Some(open), "local total {list}");
    }
    db.select(None, true)?;
    let rows = db.view(0, "", "2026-12-23")?;
    let done = db.view(5, "", "2026-12-23")?;
    ensure!(
        db.total()? == Some(5)
            && rows.len() == 5
            && done.len() == 1
            && done[0].remote.as_deref() == Some("gtask_ext_done_01"),
        "combined totals"
    );
    ensure!(
        rows.iter()
            .filter(|t| t.remote.as_deref() == Some("mock-gtask-1"))
            .count()
            == 2
            && rows.iter().all(|t| !t.notes.contains("[sync:")),
        "projected task identity"
    );
    ensure!(db.queue_counts()? == (0, 0), "unexpected local writes");
    Ok(())
}
#[test]
#[ignore = "GET-only, requires the unified mock HTTPS baseline at seq 4"]
fn unified_https_initial() -> Result<()> {
    let root = root()?;
    ensure!(!root.exists(), "use a fresh run");
    let arch = Login::archive(ARCH).map_err(|_| anyhow::anyhow!("missing archive session"))?;
    let task = Login::isolated(TASK).map_err(|_| anyhow::anyhow!("missing task session"))?;
    let pause = AtomicBool::new(false);
    ensure!(
        arch.site.web() == ROOT && task.site.web() == ROOT,
        "wrong origin"
    );
    ensure!(
        isolation::check_stage(&arch, &pause)? == State::Ready,
        "mock only"
    );
    denied(&arch, "/api/v1/tasks/lists", &pause)?;
    denied(&task, "/api/v1/sync/snapshot?limit=1", &pause)?;
    println!("PASS shared HTTPS mock origin, bidirectional GET 403 INSUFFICIENT_SCOPE");
    let session = Session::start(&root, ARCH)?;
    let profile = Profile::create(&root, TASK, ROOT.to_owned(), Area::Tasks)?;
    let mut db = Archive::open(session.path())?;
    ensure!(
        pull(&mut db, &arch, 3, 1)? == (Status::More, vec![], 1),
        "first page"
    );
    ensure!(
        db.pending()?.is_some()
            && Archive::reader(session.path())?
                .timeline("", "", 100, 0)?
                .is_empty(),
        "partial publish"
    );
    drop(db);
    let mut db = Archive::open(session.path())?;
    ensure!(
        pull(&mut db, &arch, 3, 2)? == (Status::Updated, vec![0], 1),
        "resume"
    );
    let todo = archive_baseline(&db)?;
    println!("PASS P1 {CURSOR}, 5 cards / 6 messages / 3 todos / 2 replies / 0 corrections / 1 audit / 3 refs, 8 entries");
    let mut tasks = Store::open(&profile.path)?;
    let pages = crate::task_sync::unified_catalog(task, &mut tasks)?;
    tasks_baseline(&tasks, &pages, &todo)?;
    drop(tasks);
    ensure!(
        Store::open(&profile.path)?.total()? == Some(5),
        "local reopen"
    );
    println!("PASS P2-A enabled lists 3+2+0, 1 done, Outbox card 1 -> todo 3, 2 unlinked rows with same ID");
    ensure!(
        pull(&mut db, &arch, 3, 1)? == (Status::Updated, vec![0], 0),
        "unexpected change"
    );
    ensure!(archive_baseline(&db)? == todo, "delivery changed");
    println!("PASS second idle poll, local reopen, no task writes");
    Ok(())
}

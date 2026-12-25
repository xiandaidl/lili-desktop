//! Read-only acceptance check for an already collected P1 snapshot and P2-A
//! full pages. No account, environment, credential or transport is selected here.
use super::*;
use std::collections::{HashMap, HashSet};
mod readonly;

pub(super) fn verify_links(todos: &[V], catalog: &[V], pages: &[V]) -> Result<usize> {
    let mut default = None;
    let mut lists = HashSet::new();
    for p in catalog {
        for list in p["lists"].as_array().context("catalog")? {
            let id = list["tasklist_id"].as_str().context("list ID")?;
            ensure!(
                !id.is_empty() && id != "@default" && lists.insert(id),
                "missing or repeated list ID"
            );
            if list["is_default"].as_bool().context("default flag")? {
                ensure!(default.replace(id).is_none(), "multiple defaults");
            }
        }
    }
    let default = default.context("unresolved default")?;
    let mut expected = HashMap::new();
    for t in todos.iter().filter(|t| t["sync_status"] == "synced") {
        let list = match t["google_tasklist_id"].as_str().context("delivery list")? {
            "" | "@default" => default,
            id => id,
        };
        let task = t["google_task_id"]
            .as_str()
            .filter(|s| !s.is_empty())
            .context("delivery ID")?;
        let pair = (
            t["card_id"].as_i64().context("card ID")?,
            t["id"].as_i64().context("todo ID")?,
        );
        ensure!(
            expected.insert((list, task), pair).is_none(),
            "ambiguous delivery IDs; review needed"
        );
    }
    let total = expected.len();
    let mut seen = HashSet::new();
    for p in pages {
        let list = p["tasklist_id"].as_str().context("page ID")?;
        ensure!(
            lists.contains(list) && p["sync_mode"] == "full",
            "unexpected task page"
        );
        for t in p["items"].as_array().context("items")? {
            let id = t["google_task_id"].as_str().context("task ID")?;
            ensure!(
                t["tasklist_id"] == list && seen.insert((list, id)),
                "wrong or repeated task"
            );
            if t["is_deleted"]
                .as_bool()
                .context("unknown deletion state")?
            {
                continue;
            }
            if let Some((card, todo)) = expected.remove(&(list, id)) {
                ensure!(
                    t["origin"] == "workbench_card"
                        && t["card_id"] == card
                        && t["workbench_todo_id"] == todo,
                    "wrong card or delivery"
                );
            } else {
                ensure!(
                    t.get("workbench_todo_id") == Some(&V::Null)
                        && t.get("card_id") == Some(&V::Null)
                        && t["origin"] != "workbench_card",
                    "unexpected delivery association"
                );
            }
        }
    }
    ensure!(
        expected.is_empty(),
        "{} deliveries missing or deleted; review separately",
        expected.len()
    );
    Ok(total)
}

#[test]
fn default_list_readonly_preflight() -> Result<()> {
    let mut catalog: V = serde_json::from_str(include_str!(
        "../../../../archive/tests/unified-v1/03_p2a_lists.json"
    ))?;
    let mut work: V = serde_json::from_str(include_str!(
        "../../../../archive/tests/unified-v1/04_p2a_tasks_work_outbox_linked.json"
    ))?;
    let mut personal: V = serde_json::from_str(include_str!(
        "../../../../archive/tests/unified-v1/05_p2a_tasks_personal_cross_list_safe.json"
    ))?;
    let mut last = catalog.clone();
    last["lists"] = json!([catalog["lists"][0]]);
    catalog["lists"] = json!([catalog["lists"][1]]);
    catalog["has_more"] = json!(true);
    catalog["next_page_token"] = json!("next");
    let mut lists = [catalog, last];
    let mut todos = vec![];
    let mut tasks = vec![];
    for i in 1..=15 {
        let id = format!("test-id-{i}");
        todos.push(json!({"id":i+100,"card_id":i,"google_task_id":id,"google_tasklist_id":"@default","sync_status":"synced"}));
        let mut t = work["items"][1].clone();
        t["google_task_id"] = json!(id);
        t["card_id"] = json!(i);
        t["workbench_todo_id"] = json!(i + 100);
        t["system_markers"] = json!([format!("[sync:card_{i}]")]);
        t["notes"] = json!(format!("示例\n\n[sync:card_{i}]"));
        tasks.push(t);
    }
    work["items"] = json!(tasks);
    work["page_open_count"] = json!(15);
    work["open_count"] = json!(15);
    personal["items"][0]["google_task_id"] = json!("test-id-1");
    let mut pages = [personal, work];
    let mut store = Store::open(Path::new(":memory:"))?;
    let mut responses = lists.iter().chain(&pages);
    let mut read = |req: &V| {
        ensure!(req["method"] == "GET", "expected read");
        let page = responses.next().context("unexpected request")?;
        if page["tasklist_id"].is_string() {
            ensure!(
                req["query"]["tasklist_id"] == page["tasklist_id"],
                "wrong list request"
            );
        }
        Ok((200, page.clone()))
    };
    store.pull_catalog(&mut read)?;
    for list in store.lists()? {
        store.pull_list(&list.id, true, &mut read)?;
    }
    assert_eq!(store.total()?, Some(16));
    assert_eq!(store.queue_counts()?, (0, 0));
    assert_eq!(verify_links(&todos, &lists, &pages)?, 15);
    let (auth, handle) = crate::isolation::fixture::server(
        lists
            .iter()
            .chain(&pages)
            .map(|b| (200, String::new(), b.to_string()))
            .collect(),
    );
    let report = readonly::tasks(&auth, &todos)?;
    assert_eq!(report, (2, 16, 15));
    assert!(handle
        .join()
        .unwrap()
        .iter()
        .all(|(headers, body)| headers.starts_with("GET ") && body.is_null()));
    lists[1]["lists"][0]["is_default"] = json!(false);
    assert!(verify_links(&todos, &lists, &pages).is_err());
    lists[1]["lists"][0]["is_default"] = json!(true);
    lists[0]["lists"][0]["is_default"] = json!(true);
    assert!(verify_links(&todos, &lists, &pages).is_err());
    lists[0]["lists"][0]["is_default"] = json!(false);
    pages[0]["items"][0]["workbench_todo_id"] = json!(101);
    assert!(verify_links(&todos, &lists, &pages).is_err());
    pages[0]["items"][0]["workbench_todo_id"] = V::Null;
    pages[0]["items"][0]["card_id"] = json!(1);
    assert!(verify_links(&todos, &lists, &pages).is_err());
    pages[0]["items"][0]["card_id"] = V::Null;
    // A historical delivery can outlive the Google task. It must not prove
    // a current link, and checking it must not erase the original delivery.
    pages[1]["items"][0]["is_deleted"] = json!(true);
    assert!(verify_links(&todos, &lists, &pages).is_err());
    pages[1]["items"][0]["is_deleted"] = V::Null;
    assert!(verify_links(&todos, &lists, &pages).is_err());
    pages[1]["items"][0]["is_deleted"] = json!(false);
    let mut missing_id = todos.clone();
    missing_id[0]["google_task_id"] = json!("");
    let mut missing_task = pages.clone();
    missing_task[1]["items"].as_array_mut().unwrap().remove(0);
    assert!(verify_links(&missing_id, &lists, &missing_task).is_err());
    let mut duplicated = pages.clone();
    duplicated[1]["items"]
        .as_array_mut()
        .unwrap()
        .push(pages[1]["items"][0].clone());
    assert!(verify_links(&todos, &lists, &duplicated).is_err());
    assert_eq!(verify_links(&todos, &lists, &pages)?, 15);
    pages[1]["items"][0]["workbench_todo_id"] = V::Null;
    assert!(verify_links(&todos, &lists, &pages).is_err());
    Ok(())
}

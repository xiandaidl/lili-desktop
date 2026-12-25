//! Only the two original creates may be replayed, after all six receipts and
//! the persisted tasks have been independently verified on the mock origin.
use super::*;
use rusqlite::{Connection, OpenFlags};
use std::collections::BTreeMap;
const OPS: [&str; 6] = [
    "op-c07b865435ec553370f6fa27bd2e78e3",
    "op-cfe5533ac4e254562347a298c9c57232",
    "op-eedb6e621baa60aac918d9366712cc3e",
    "op-bb441cf3054d3eea91772728381a439f",
    "op-675abbcaa4266187a9518912873df1f6",
    "op-1ca36915187f34dea66ba746ea3ed6bb",
];
const KEEP: &str = "gtask-desk-1";
const GONE: &str = "gtask-desk-2";
fn receipts(c: &mut Client) -> Result<Vec<V>> {
    let mut all = vec![];
    for (i, op) in OPS.iter().enumerate() {
        let req = json!({"method":"GET","path":format!("{ROOT}/operations/{op}"),"body":null,"query":{"reconcile":false}});
        let (code, b) = send(c, &req)?;
        ensure!(
            code == 200 && b["operation_id"] == *op && b["operation_state"] == "succeeded",
            "receipt state {i}, HTTP {code}"
        );
        ensure!(
            b["tasklist_id"] == LIST && b["google_task_id"] == if i < 4 { KEEP } else { GONE },
            "receipt target {i}"
        );
        ensure!(
            b["action"] == ["create", "update", "complete", "reopen", "create", "delete"][i]
                && b["http_status"] == if i == 0 || i == 4 { 201 } else { 200 },
            "receipt action/status {i}"
        );
        ensure!(
            b.get("error_code") == Some(&V::Null) && b.get("error_message") == Some(&V::Null),
            "receipt errors {i}"
        );
        all.push(b);
    }
    println!("PASS 6/6 operations succeeded, IDs, actions, original statuses and targets correct");
    Ok(all)
}
fn snapshot(c: &mut Client, baseline: &Connection) -> Result<BTreeMap<(String, String), V>> {
    let mut db = Store::open(Path::new(":memory:"))?;
    let pages = read_catalog(c, &mut db)?;
    let mut all = BTreeMap::new();
    ensure!(
        pages.len() == 4 && db.total()? == Some(6) && db.view(5, "", DAY)?.len() == 1,
        "list totals"
    );
    for (list, n, open) in [
        ("list_work_01", 4, 3),
        ("list_personal_01", 2, 2),
        (LIST, 2, 1),
    ] {
        let p = pages
            .iter()
            .find(|p| p["tasklist_id"] == list)
            .context("list missing")?;
        let items = p["items"].as_array().context("tasks")?;
        ensure!(
            p["open_count_known"] == true && p["open_count"] == open && items.len() == n,
            "count {list}"
        );
        for t in items {
            let id = t["google_task_id"].as_str().context("missing id")?;
            ensure!(
                all.insert((list.to_owned(), id.to_owned()), t.clone())
                    .is_none(),
                "duplicate task"
            );
            if id == GONE {
                ensure!(
                    list == LIST && t["is_deleted"] == true && t["etag"] == "\"etag-mock-0015\"",
                    "deleted row changed"
                );
                continue;
            }
            ensure!(t["is_deleted"] == false, "unexpected delete");
            let stored:bool=baseline.query_row(
                "SELECT title=?3 AND user_notes=?4 AND due IS ?5 AND done=?6 AND deleted=0 AND etag=?7 FROM tasks WHERE list=?1 AND id=?2",
                rusqlite::params![list,id,t["title"].as_str(),t["user_notes"].as_str(),t["due_date"].as_str(),t["task_status"]=="completed",t["etag"].as_str()],|r|r.get(0))?;
            ensure!(stored, "persisted fields differ for {id}");
        }
    }
    let saved = all
        .get(&(LIST.to_owned(), KEEP.to_owned()))
        .context("missing retained row")?;
    ensure!(
        saved["user_notes"] == "重启前修订"
            && saved["due_date"] == "2026-12-29"
            && saved["etag"] == "\"etag-mock-0013\""
            && saved["task_status"] == "needsAction",
        "old revision restored"
    );
    ensure!(
        all.contains_key(&(LIST.to_owned(), GONE.to_owned())),
        "missing tombstone"
    );
    println!("PASS full pull 3+2+1 open, 1 complete, 1 tombstone, all active tasks match SQLite baseline");
    Ok(all)
}
// Phase C must never replay writes, even those with an idempotency key.
pub(crate) fn unified_after_epoch(root: &Path, auth: Login) -> Result<()> {
    let pause = AtomicBool::new(false);
    let mut client = mock_client(auth, &pause)?;
    let baseline = Connection::open_with_flags(
        root.join("tasks-baseline-12.sqlite"),
        OpenFlags::SQLITE_OPEN_READ_ONLY,
    )?;
    let rows = snapshot(&mut client, &baseline)?;
    let linked = rows
        .get(&("list_work_01".into(), "mock-gtask-card_1-2598fa76".into()))
        .context("missing Outbox task")?;
    ensure!(
        linked["origin"] == "workbench_card"
            && linked["card_id"] == 1
            && linked["workbench_todo_id"] == 3
            && linked["system_markers"] == json!(["[sync:card_1]"]),
        "Outbox mapping changed"
    );
    for list in ["list_work_01", "list_personal_01"] {
        let row = rows
            .get(&(list.into(), "mock-gtask-1".into()))
            .context("missing unlinked task")?;
        ensure!(
            row["origin"] == "external_google"
                && row.get("card_id") == Some(&V::Null)
                && row.get("workbench_todo_id") == Some(&V::Null),
            "ambiguous link"
        );
    }
    receipts(&mut client)?;
    println!("PASS Outbox association retained and ambiguous IDs remain unlinked");
    Ok(())
}

fn mock_client(auth: Login, pause: &AtomicBool) -> Result<Client<'_>> {
    ensure!(
        auth.site.web() == "https://unified-stage.example.invalid/",
        "wrong host"
    );
    let c = Client {
        auth,
        pause,
        loopback: false,
    };
    ensure!(c.check_stage()? == State::Ready, "mock only");
    Ok(c)
}

pub(crate) fn unified_restart(root: &Path, auth: Login) -> Result<()> {
    let pause = AtomicBool::new(false);
    let mut c = mock_client(auth, &pause)?;
    let baseline = Connection::open_with_flags(
        root.join("tasks-baseline-12.sqlite"),
        OpenFlags::SQLITE_OPEN_READ_ONLY,
    )?;
    let packets = std::fs::read_to_string(root.join("before-restart.jsonl"))?
        .lines()
        .map(serde_json::from_str)
        .collect::<serde_json::Result<Vec<V>>>()?;
    ensure!(
        packets.len() == 6
            && packets
                .iter()
                .zip(OPS)
                .all(|(r, op)| r["headers"]["Idempotency-Key"] == op),
        "wrong operation set"
    );
    let log = receipts(&mut c)?;
    let before = snapshot(&mut c, &baseline)?;
    for (i, target, title, note) in [
        (0, KEEP, "狸狸通讯社-联合复验-1798037678-保留", "重启前初稿"),
        (4, GONE, "狸狸通讯社-联合复验-1798037678-删除", "删除样本"),
    ] {
        let mut body =
            json!({"operation_id":OPS[i],"tasklist_id":LIST,"title":title,"user_notes":note});
        if i == 0 {
            body["due_date"] = json!("2026-12-29");
        }
        let req = &packets[i];
        ensure!(
            *req == json!({"method":"POST","path":ROOT,"body":body,"headers":{"Idempotency-Key":OPS[i]},"query":{}}),
            "unexpected replay packet"
        );
        ensure!(c.check_stage()? == State::Ready, "mock gate");
        let (code, b) = send(&mut c, req)?;
        ensure!(
            code == 201
                && b["idempotent_replay"] == true
                && b["operation_id"] == OPS[i]
                && created(&b)? == target,
            "unexpected replay {i}"
        );
        println!("PASS idempotent replay {target}");
    }
    ensure!(
        snapshot(&mut c, &baseline)? == before,
        "replay changed task payloads"
    );
    ensure!(
        receipts(&mut c)? == log,
        "replay changed operation receipts"
    );
    println!("PASS 8 task records and 6 operation receipts unchanged after both replays");
    Ok(())
}

//! Unified P1 + P2-A. The export records raw responses, but not write bodies.
//! Exercise real WinHTTP and both SQLite stores without a network account.
use super::*;
use crate::task_sync::tests::replay_one;
use shanhe_archive::tasks::{Store, Task};
use std::collections::BTreeSet;

const WORK: &str = "list_work_01";
const PERSONAL: &str = "list_personal_01";
const LINKED: &str = "mock-gtask-card_1-2598fa76";
const TODAY: &str = "2026-12-23";

struct Pack(V);
impl Pack {
    fn step(&self, n: usize) -> &V {
        let s = &self.0["steps"][n - 1];
        assert_eq!(s["step"], n);
        s
    }
    fn response(&self, n: usize) -> (u64, String, String) {
        let s = self.step(n);
        let file = s["file"].as_str().unwrap();
        assert!(file.starts_with(&format!("{n:02}_")) && !file.contains(['/', '\\']));
        (
            s["http_status"].as_u64().unwrap(),
            String::new(),
            fs::read_to_string(dir().join("unified-v1").join(file)).unwrap(),
        )
    }
    fn body(&self, n: usize) -> V {
        serde_json::from_str(&self.response(n).2).unwrap()
    }
    fn journal(
        &self,
        db: &mut Archive,
        start: usize,
        end: usize,
        limit: u32,
        expected: Status,
    ) -> Result<()> {
        let (status, logs) =
            replay_limit(db, (start..=end).map(|n| self.response(n)).collect(), limit)?;
        assert_eq!(status, expected, "P1 step {start}");
        assert_eq!(logs.len(), end - start + 1);
        for (n, line) in (start..=end).zip(logs) {
            let req = &self.step(n)["request"];
            assert!(line.starts_with(&format!("GET {}?", req["path"].as_str().unwrap())));
            if let Some(cursor) = req["params"]["cursor"].as_str() {
                let token = if n == 2 {
                    self.body(1)["next_cursor"].as_str().unwrap().to_owned()
                } else {
                    cursor.to_owned()
                };
                assert!(line.contains(&format!("cursor={}", isolation::escape(&token))));
            }
        }
        Ok(())
    }
    fn task(&self, n: usize, r: &V) -> Result<(u64, V)> {
        let req = &self.step(n)["request"];
        assert_eq!(r["method"], req["method"]);
        assert_eq!(r["path"], req["path"]);
        let (status, b) = replay_one(r, self.response(n))?;
        assert_eq!(status, self.step(n)["http_status"]);
        assert_eq!(b, self.body(n));
        Ok((status, b))
    }
}

fn linked(db: &Store, done: bool) -> Result<Task> {
    db.view(if done { 5 } else { 0 }, "", TODAY)?
        .into_iter()
        .find(|t| t.list == WORK && t.remote.as_deref() == Some(LINKED))
        .context("missing Outbox task")
}
fn check_link(t: &V, todo: &V) {
    assert_eq!(t["tasklist_id"], WORK);
    assert_eq!(t["google_task_id"], LINKED);
    assert_eq!(t["origin"], "workbench_card");
    assert_eq!(t["card_id"], todo["card_id"]);
    assert_eq!(t["workbench_todo_id"], todo["id"]);
    assert_eq!(t["system_markers"], json!(["[sync:card_1]"]));
}

#[test]
fn unified_winhttp_both_stores_21_steps() -> Result<()> {
    let p = Pack(serde_json::from_slice(&fs::read(
        dir().join("unified-v1/manifest.json"),
    )?)?);
    assert_eq!(p.0["steps"].as_array().unwrap().len(), 21);
    let root = std::env::temp_dir().join(format!(
        "shanhe-unified-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_nanos()
    ));
    fs::create_dir(&root)?;
    let jp = root.join("archive.sqlite");
    let tp = root.join("tasks.sqlite");
    let denied_path = root.join("denied.sqlite");
    let mut journal = Archive::open(&jp)?;
    p.journal(&mut journal, 1, 2, 2, Status::More)?;
    let initial = journal.committed()?.unwrap();
    assert_eq!(initial.cursor, "ep_7f5c6e712140499e:4");
    let todos = journal.all("todos")?;
    assert_eq!(todos.len(), 3);
    let outbox = todos.iter().find(|t| t["card_id"] == 1).unwrap();
    assert_eq!(outbox["google_tasklist_id"], WORK);
    assert_eq!(outbox["google_task_id"], LINKED);
    assert_eq!(
        todos
            .iter()
            .filter(
                |t| t["google_task_id"] == "mock-gtask-1" && t["google_tasklist_id"] == "@default"
            )
            .count(),
        2
    );
    assert_eq!(journal.history("reply_logs")?.len(), 2);

    let mut db = Store::open(&tp)?;
    db.pull_catalog(&mut |r| p.task(3, r))?;
    assert_eq!(db.lists()?.len(), 3);
    db.select(None, true)?;
    for (n, list) in [(4, WORK), (5, PERSONAL)] {
        db.pull_list(list, true, &mut |r| {
            assert_eq!(r["query"]["tasklist_id"], list);
            p.task(n, r)
        })?;
        let page = p.body(n);
        let items = page["items"].as_array().unwrap();
        let external = items
            .iter()
            .find(|t| t["google_task_id"] == "mock-gtask-1")
            .unwrap();
        assert_eq!(external["origin"], "external_google");
        assert_eq!(external.get("card_id"), Some(&V::Null));
        assert_eq!(external.get("workbench_todo_id"), Some(&V::Null));
        if n == 4 {
            check_link(
                items
                    .iter()
                    .find(|t| t["google_task_id"] == LINKED)
                    .unwrap(),
                outbox,
            );
        }
    }
    // The third list is advertised but has no response page in this export.
    assert_eq!(db.total()?, None);
    db.select(Some("list_empty_01"), false)?;
    assert_eq!(db.total()?, Some(3));
    let baseline = db.view(0, "", TODAY)?;
    let untouched = baseline
        .iter()
        .filter(|t| t.remote.as_deref() == Some("mock-gtask-1"))
        .collect::<Vec<_>>();
    assert_eq!(untouched.len(), 2);
    assert_ne!(untouched[0].id, untouched[1].id);
    assert_ne!(untouched[0].list, untouched[1].list);
    let first = linked(&db, false)?;
    assert_eq!(first.notes, "教务处周五截止");
    let mut etag = first.etag.clone();
    for n in 6..=13 {
        match n {
            6 => {
                db.save(
                    Some(&first),
                    WORK,
                    "提交年度教学评估报告（桌面修订）",
                    "保留 sync 标记",
                    &first.due,
                )?;
            }
            7 | 8 | 13 => db.change(&linked(&db, n == 8)?, n == 13)?,
            9 | 10 => {
                db.save(None, PERSONAL, "周报归档", &format!("第{}份", n - 8), "")?;
            }
            11 => {
                db.save(None, WORK, "重启恢复验证任务", "响应丢失", "")?;
            }
            12 => {
                drop(db);
                // Fork the closed pre-recovery queue for the denied lookup in step 19.
                fs::copy(&tp, &denied_path)?;
                db = Store::open(&tp)?;
            }
            _ => unreachable!(),
        }
        let b = p.body(n);
        let op = b["operation_id"].as_str().unwrap();
        if n != 12 {
            // Bind the recorded operation ID before the queue freezes the packet.
            assert_eq!(
                rusqlite::Connection::open(&tp)?.execute(
                    "UPDATE pending SET op=? WHERE state='queued' AND packet IS NULL",
                    [op]
                )?,
                1
            );
        }
        assert!(db.push_one(100 * n as i64, &mut |r| {
            if n == 12 {
                assert_eq!(r["query"]["reconcile"], true);
            } else {
                assert_eq!(r["headers"]["Idempotency-Key"], op);
                let fields = if n == 13 { &r["query"] } else { &r["body"] };
                assert_eq!(fields["operation_id"], op);
                if matches!(n, 6..=8 | 13) {
                    assert_eq!(fields["expected_etag"], etag);
                }
                if n == 6 {
                    assert_eq!(fields["user_notes"], "保留 sync 标记");
                    assert!(fields.get("notes").is_none() && fields.get("due_date").is_none());
                }
            }
            p.task(n, r)
        })?);
        if n == 11 {
            assert_eq!(b["error"]["code"], "UPSTREAM_TIMEOUT");
            assert_eq!(db.pending()?[0].state, "unknown");
            assert_eq!(db.next_dispatch()?, Some(1115));
            continue;
        }
        assert_eq!(db.queue_counts()?, (0, 0));
        match n {
            6..=8 => {
                check_link(&b["task"], outbox);
                let row = linked(&db, n == 7)?;
                assert_eq!(row.id, first.id);
                assert_eq!(row.notes, "保留 sync 标记");
                assert_eq!(row.due, "2026-12-27");
                assert_ne!(row.etag, etag);
                etag = row.etag;
            }
            9 | 10 => {
                let rows = db.view(0, "周报归档", TODAY)?;
                assert_eq!(rows.len(), n - 8);
                assert!(rows.iter().all(|t| t.list == PERSONAL));
                assert!(rows
                    .iter()
                    .any(|t| t.remote.as_deref() == Some(&format!("gtask-desk-{}", n - 8))));
            }
            12 => {
                assert_eq!(b["previous_error"]["http_status"], 504);
                assert_eq!(b["previous_error"]["code"], "UPSTREAM_TIMEOUT");
                assert_eq!(b["http_status"], 200);
                assert_eq!(b.get("error_code"), Some(&V::Null));
                let rows = db.view(0, "重启恢复验证任务", TODAY)?;
                assert_eq!(rows.len(), 1);
                assert_eq!(rows[0].remote.as_deref(), Some("gtask-desk-3"));
            }
            13 => {
                assert_eq!(b["already_deleted"], false);
                assert!(linked(&db, false).is_err() && linked(&db, true).is_err());
            }
            _ => unreachable!(),
        }
        assert_eq!(db.total()?, Some([3, 2, 3, 4, 5, 6, 6, 5][n - 6]));
    }

    let remaining = db.view(0, "", TODAY)?;
    for row in untouched {
        assert!(remaining.contains(row));
    }
    assert!(remaining.iter().all(|t| !t.notes.contains("[op:")));
    p.journal(&mut journal, 14, 14, 50, Status::Updated)?;
    assert_eq!(journal.committed()?.unwrap(), initial);
    assert_eq!(journal.all("todos")?, todos);
    assert_eq!(journal.all("audit_logs")?.len(), 1);
    p.journal(&mut journal, 15, 15, 50, Status::Updated)?;
    assert_eq!(journal.committed()?.unwrap().seq, 12);
    let replies = journal.all("reply_logs")?;
    let audits = journal.all("audit_logs")?;
    let messages = journal.all("messages")?;
    let refs = journal.p1_attachment_refs()?;
    let mut cards = journal.all("cards")?;
    assert_eq!(replies.len(), 6);
    assert_eq!(audits.len(), 5);
    assert_eq!(messages.len(), 3);
    assert_eq!(refs.len(), 2);
    assert_eq!(cards.len(), 3);
    assert_eq!(cards.iter().filter(|c| c["status"] == "todo").count(), 2);
    assert_eq!(cards.iter().filter(|c| c["status"] == "replied").count(), 1);
    let ids = replies
        .iter()
        .map(|t| t["reply_attempt_id"].as_str().unwrap())
        .collect::<BTreeSet<_>>();
    assert_eq!(ids.len(), 6);
    assert!(ids.contains("ra_leg_1da924a510ed08831766e30f_2"));
    for v in p.step(17)["expected"]["reply_attempt_ids"]
        .as_array()
        .unwrap()
    {
        assert!(ids.contains(v.as_str().unwrap()));
    }
    drop(journal);
    let mut journal = Archive::open(&jp)?;
    // Recovery uses one limit for both requests. Step 16 is an error with no page.
    p.journal(&mut journal, 16, 17, 10, Status::More)?;
    assert_eq!(journal.committed()?.unwrap().cursor, p.0["final_p1_cursor"]);
    assert!(journal.pending()?.is_none());
    assert_eq!(journal.all("reply_logs")?, replies);
    assert_eq!(journal.history("reply_logs")?.len(), 6);
    assert_eq!(journal.all("todos")?, todos);
    assert_eq!(journal.history("todos")?.len(), 3);
    assert_eq!(journal.all("audit_logs")?, audits);
    assert_eq!(journal.all("messages")?, messages);
    assert_eq!(journal.p1_attachment_refs()?, refs);
    assert!(journal.all("category_corrections")?.is_empty());
    for c in &mut cards {
        c["change_seq"] = json!(13);
    }
    assert_eq!(journal.all("cards")?, cards);
    assert_eq!(journal.timeline("", "", 50, 0)?.len(), 9);

    let mut blocked = Store::open(&denied_path)?;
    let cached = blocked.view(0, "", TODAY)?;
    for n in 18..=20 {
        let mut seen = false;
        let mut reject = |r: &V| {
            let (code, err) = p.task(n, r)?;
            assert_eq!(code, 403);
            assert_eq!(err["error"]["code"], p.step(n)["expected"]["error_code"]);
            seen = true;
            Ok((code, err))
        };
        if n == 19 {
            assert!(blocked.push_one(1200, &mut reject)?);
            assert_eq!(blocked.pending()?[0].state, "unknown");
            assert!(blocked.claim(1499)?.is_none());
            let retry = blocked.claim(1500)?.unwrap();
            assert!(retry.lookup);
            assert_eq!(retry.operation_id, "op-u-lost-1");
        } else {
            assert!(blocked.pull_catalog(&mut reject).is_err());
            assert_eq!(blocked.total()?, None);
        }
        assert!(seen);
        assert_eq!(
            blocked
                .view(0, "", TODAY)?
                .iter()
                .map(|t| t.id)
                .collect::<Vec<_>>(),
            cached.iter().map(|t| t.id).collect::<Vec<_>>()
        );
    }
    drop(blocked);
    let mut denied = Archive::open(":memory:")?;
    p.journal(&mut denied, 21, 21, 10, Status::Auth)?;
    assert!(denied.committed()?.is_none());
    assert_eq!(db.view(0, "", TODAY)?, remaining);
    drop(journal);
    drop(db);
    fs::remove_file(jp)?;
    fs::remove_file(tp)?;
    fs::remove_file(denied_path)?;
    fs::remove_dir(root)?;
    Ok(())
}

use super::*;
use serde_json::json;
const W: &str = "list_work_01";
const DAY: &str = "2026-12-23";
fn fixtures() -> Vec<(V, V)> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/p2a-wire-v1.1");
    let m: V = serde_json::from_slice(&std::fs::read(dir.join("manifest.json")).unwrap()).unwrap();
    m["steps"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| {
            (
                s["request"].clone(),
                serde_json::from_slice(
                    &std::fs::read(dir.join(s["file"].as_str().unwrap())).unwrap(),
                )
                .unwrap(),
            )
        })
        .collect()
}
fn memory() -> Result<Store> {
    Store::preview(Path::new(":memory:"))
}

#[test]
fn local_message_queue_is_atomic_and_private() -> Result<()> {
    let path = file()?;
    let first = Store::preview(&path)?;
    first.db.execute_batch(
        "CREATE TABLE sandbox(k,client,origin); INSERT INTO sandbox VALUES(1,'fake','local');",
    )?;
    let token = "a".repeat(64);
    let mut db = Store::open_bound(&path, "fake", "local", true)?;
    assert!(Store::open_bound(&path, "wrong", "local", true).is_err());
    assert!(!db.message_linked(&token)?);
    for (name, date) in [(" \t标题", ""), ("标题", "2027-02-29"), ("", "")] {
        assert!(db.queue_message(&token, W, name, date).is_err());
    }
    assert!(db.queue_message(&token, "missing", "标题", "").is_err());
    assert!(!db.message_linked(&token)?);
    db.queue_message(&token, W, "用户标题", "2028-02-29")?;
    let mut other = Store::open_bound(&path, "fake", "local", true)?;
    assert!(other.message_linked(&token)?);
    assert!(other.queue_message(&token, W, "不同标题", "").is_err());
    let draft = db.pending()?.pop().unwrap();
    db.resolve(&draft, false)?;
    assert!(!other.message_linked(&token)?);
    first.db.execute_batch("CREATE TRIGGER fail_link BEFORE UPDATE OF local_source ON identity_map BEGIN SELECT RAISE(ABORT,'fixture'); END;")?;
    assert!(db.queue_message(&token, W, "用户标题", "").is_err());
    assert!(db.pending()?.is_empty() && !db.message_linked(&token)?);
    first.db.execute_batch("DROP TRIGGER fail_link;")?;
    db.queue_message(&token, W, "用户标题", "2028-02-29")?;
    let d = other.claim(0)?.unwrap();
    assert_eq!(
        d.request["body"],
        json!({"title":"用户标题","user_notes":"","tasklist_id":W,"operation_id":d.operation_id,"due_date":"2028-02-29"})
    );
    assert!(!d.request.to_string().contains(&token));
    assert!(db.message_linked(&token)?);
    assert!(db.queue_message(&token, W, "再次提交", "").is_err());
    assert_eq!(other.pending()?.len(), 1);
    Ok(())
}
fn file() -> Result<std::path::PathBuf> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../out/archive-checks");
    std::fs::create_dir_all(&root)?;
    Ok(root.join(format!(
        "client-{}-{}.sqlite",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_nanos()
    )))
}
fn row1(db: &Store) -> Task {
    db.view(0, "", DAY)
        .unwrap()
        .into_iter()
        .find(|t| t.remote.as_deref() == Some("gtask_w_01"))
        .unwrap()
}
// Inject only the recorded operation ID. Compare the generated method, URL,
// query, body and idempotency key before applying the untouched HTTP body.
fn send(db: &mut Store, req: &V, b: &V, status: u64) -> Result<Dispatch> {
    let op = b["operation_id"].as_str().unwrap();
    assert_eq!(
        db.db
            .execute("UPDATE pending SET op=? WHERE state='queued'", [op])?,
        1
    );
    let d = db.claim(0)?.unwrap();
    let mut normalized = d.request.clone();
    let headers = normalized
        .as_object_mut()
        .unwrap()
        .remove("headers")
        .unwrap();
    assert_eq!(headers["Idempotency-Key"], op);
    assert_eq!(&normalized, req);
    db.receive(&d, status, b, 0)?;
    Ok(d)
}
#[test]
fn board_completion_and_reopen_before_dispatch() -> Result<()> {
    let mut db = memory()?;
    let initial = db.view(0, "", DAY)?;
    assert_eq!(initial.len(), 3);
    for row in &initial {
        db.change(row, false)?;
    }
    assert_eq!(db.total()?, Some(0));
    assert!(db.view(0, "", DAY)?.is_empty());
    let completed = db.view(5, "", DAY)?;
    for row in &initial {
        let done = completed.iter().find(|t| t.id == row.id).unwrap();
        db.change(done, false)?;
    }
    assert_eq!(db.total()?, Some(3));
    assert!(db.pending()?.is_empty());
    Ok(())
}

#[test]
fn packet_roundtrip_conflict_and_delete() -> Result<()> {
    let r = fixtures();
    let mut db = memory()?;
    assert_eq!(db.total()?, Some(3));
    for n in [7, 8] {
        let (req, b) = &r[n - 1];
        let body = &req["body"];
        db.save(
            None,
            W,
            body["title"].as_str().unwrap(),
            body["user_notes"].as_str().unwrap(),
            body["due_date"].as_str().unwrap_or(""),
        )?;
        let d = send(&mut db, req, b, 201)?;
        db.receive(&d, 201, b, 1)?;
    }
    assert_eq!(db.view(0, "同名", DAY)?.len(), 2);
    for n in 13..=16 {
        let t = if n == 16 {
            db.view(5, "教学检查", DAY)?.remove(0)
        } else {
            row1(&db)
        };
        if n <= 14 {
            db.save(
                Some(&t),
                W,
                &t.title,
                "桌面更新后的纯净备注",
                if n == 13 { &t.due } else { "" },
            )?;
        } else {
            db.change(&t, false)?;
        }
        send(&mut db, &r[n - 1].0, &r[n - 1].1, 200)?;
        assert!(db.pending()?.is_empty());
    }
    let t = row1(&db);
    db.save(Some(&t), W, "桌面旧etag改名", &t.notes, &t.due)?;
    send(&mut db, &r[19].0, &r[19].1, 409)?;
    let conflict = db.pending()?.remove(0);
    assert_eq!(conflict.state, "conflict");
    assert_eq!(conflict.title, "桌面旧etag改名");
    assert!(db.latest(&conflict)?.unwrap().title.contains("手机已改"));
    assert!(db.claim(500)?.is_none());
    db.resolve(&conflict, false)?;
    db.change(&row1(&db), true)?;
    send(&mut db, &r[20].0, &r[20].1, 200)?;
    assert!(db.view(0, "手机已改", DAY)?.is_empty());
    assert_eq!(
        kinds(&db)?,
        [
            "新建",
            "新建",
            "编辑",
            "取消截止日期",
            "完成",
            "恢复未完成",
            "编辑",
            "删除"
        ]
    );
    assert_eq!(
        db.db.query_row(
            "SELECT count(DISTINCT id) FROM task_events WHERE kind='新建'",
            [],
            |r| r.get::<_, i64>(0)
        )?,
        2
    );
    Ok(())
}
#[test]
fn lookup_after_restart_and_throttle() -> Result<()> {
    let r = fixtures();
    let path = file()?;
    let mut db = Store::preview(&path)?;
    db.save(None, W, "响应丢失核对任务", "模拟超时", "")?;
    send(&mut db, &r[10].0, &r[10].1, 504)?;
    drop(db);
    let mut db = Store::preview(&path)?;
    assert!(db.claim(10)?.is_none());
    let lookup = db.claim(20)?.unwrap();
    assert_eq!(lookup.request, r[11].0);
    db.receive(&lookup, 200, &r[11].1, 21)?;
    assert_eq!(db.total()?, Some(4));
    assert!(db.pending()?.is_empty());
    let t = row1(&db);
    db.change(&t, false)?;
    let first = db.claim(30)?.unwrap();
    db.receive(&first, 429, &r[25].1, 31)?;
    assert!(db.claim(90)?.is_none());
    assert_eq!(db.claim(91)?.unwrap(), first);
    Ok(())
}
#[test]
fn interrupted_incremental_and_local_edits() -> Result<()> {
    let r = fixtures();
    let path = file()?;
    let mut db = Store::preview(&path)?;
    let t = row1(&db);
    assert!(db
        .save(Some(&t), "list_personal_02", "替换", "", "")
        .is_err());
    db.save(Some(&t), W, "本地草稿", &t.notes, "")?;
    drop(db.page(Default::default(), &r[16].0["query"], &r[16].1)?);
    drop(db);
    let mut db = Store::preview(&path)?;
    assert_eq!(db.total()?, None);
    assert_eq!(db.watermark(W)?.unwrap(), "2026-12-23T02:00:10Z");
    let round = db
        .page(Default::default(), &r[17].0["query"], &r[17].1)?
        .unwrap();
    db.page(round, &r[18].0["query"], &r[18].1)?;
    assert_eq!(db.watermark(W)?.unwrap(), "2026-12-23T02:03:45Z");
    let visible = row1(&db);
    assert!(visible.title.contains("手机已改"));
    assert_eq!(visible.state, "conflict");
    drop(db);
    let mut db = Store::open(&path)?;
    let t = db.pending()?.remove(0);
    assert_eq!(t.id, visible.id);
    assert_eq!(t.op, visible.op);
    assert_eq!(t.title, "本地草稿");
    assert_eq!(t.state, "conflict");
    assert_eq!(db.latest(&t)?.unwrap().title, visible.title);
    db.resolve(&t, true)?;
    let req = db.claim(0)?.unwrap();
    assert_eq!(
        req.request["body"]["expected_etag"],
        r[19].1["latest_task"]["etag"]
    );
    assert_eq!(req.request["body"]["title"], "本地草稿");
    assert_ne!(req.operation_id, t.op);
    Ok(())
}

#[test]
fn conflict_and_failure_keep_remote_counts_and_local_intent() -> Result<()> {
    for delete in [false, true] {
        for conflict in [false, true] {
            let mut db = memory()?;
            let old = row1(&db);
            db.change(&old, delete)?;
            assert_eq!(db.total()?, Some(2));
            if conflict {
                db.db.execute(
                    "UPDATE tasks SET title='手机更新',etag='v2' WHERE list=? AND id=?",
                    params![W, old.remote],
                )?;
                publish(&db.db, W, &[])?;
            } else {
                let d = db.claim(0)?.unwrap();
                db.receive(
                    &d,
                    422,
                    &json!({"api_version":"1","error":{"code":"INVALID"}}),
                    1,
                )?;
            }
            let visible = row1(&db);
            assert_eq!(visible.state, if conflict { "conflict" } else { "failed" });
            assert!(!visible.done && !visible.deleted);
            assert_eq!(
                visible.title,
                if conflict {
                    "手机更新"
                } else {
                    old.title.as_str()
                }
            );
            assert_eq!(db.total()?, Some(3));
            let draft = db.pending()?.remove(0);
            assert_eq!((draft.done, draft.deleted), (!delete, delete));
            assert_eq!(draft.title, old.title);
            db.resolve(&draft, false)?;
            assert_eq!(db.total()?, Some(3));
        }
    }
    Ok(())
}

#[test]
fn offline_create_visible_until_rejected_then_queue_only() -> Result<()> {
    let mut db = memory()?;
    db.save(None, W, "离线新建", "", "")?;
    assert_eq!(db.total()?, Some(4));
    assert_eq!(db.view(0, "离线新建", DAY)?.len(), 1);
    let d = db.claim(0)?.unwrap();
    db.receive(
        &d,
        422,
        &json!({"api_version":"1","error":{"code":"INVALID"}}),
        1,
    )?;
    assert_eq!(db.total()?, Some(3));
    assert!(db.view(0, "离线新建", DAY)?.is_empty());
    assert_eq!(db.pending()?[0].title, "离线新建");
    Ok(())
}

fn lookup_miss(db: &mut Store, now: i64) -> Result<Dispatch> {
    let d = db.claim(now)?.unwrap();
    assert!(d.lookup && d.request["method"] == "GET");
    db.receive(
        &d,
        404,
        &json!({"api_version":"1","error":{"code":"OPERATION_NOT_FOUND"}}),
        now,
    )?;
    Ok(d)
}

#[test]
fn ambiguous_lookup_cannot_be_discarded_or_manually_closed() -> Result<()> {
    let mut db = memory()?;
    db.save(None, W, "仅测试", "", "")?;
    let original = db.claim(0)?.unwrap();
    let lookup = db.claim(16)?.unwrap();
    assert!(lookup.lookup && lookup.operation_id == original.operation_id);
    db.receive(&lookup, 404, &json!({"api_version":"1"}), 16)?;
    let draft = db.pending()?.remove(0);
    assert_eq!(draft.state, "unknown");
    assert!(db.resolve(&draft, false).is_err());
    assert!(db.settle_missing(&draft, None).is_err());
    assert_eq!(db.claim(76)?.unwrap(), lookup);
    Ok(())
}

#[test]
fn upgrade_keeps_old_draft_and_requires_individual_review() -> Result<()> {
    let path = file()?;
    let mut db = Store::preview(&path)?;
    let old = row1(&db);
    db.change(&old, true)?;
    let d = db.claim(0)?.unwrap();
    db.db.execute_batch(
        "DROP VIEW projected; DROP VIEW task_intent;
         ALTER TABLE identity_map DROP COLUMN manual_reviews;
         CREATE VIEW projected AS SELECT k FROM pending;
         UPDATE pending SET reason='未找到操作，请人工核对', retry_at=3616;",
    )?;
    drop(db);
    let mut db = Store::open(&path)?;
    let draft = db.pending()?.remove(0);
    assert_eq!(draft.op, d.operation_id);
    assert!(draft.deleted && draft.state == "review");
    assert_eq!(row1(&db).title, old.title);
    assert_eq!(db.total()?, Some(3));
    assert!(db.settle_missing(&draft, None).is_err());
    let latest = db.latest(&draft)?;
    db.settle_missing(&draft, latest.as_ref())?;
    assert!(db.pending()?.is_empty());
    assert_eq!(db.total()?, Some(3));
    Ok(())
}

#[test]
fn interrupted_before_send_manual_review_is_atomic_and_per_operation() -> Result<()> {
    let path = file()?;
    let mut db = Store::preview(&path)?;
    let k = db.save(None, W, "模拟新建", "不写入核销证据", "")?;
    let first = db.claim(0)?.unwrap();
    drop(db); // stopped before network I/O
    let mut db = Store::open(&path)?;
    let unknown = db.pending()?.remove(0);
    assert!(db.settle_missing(&unknown, None).is_err());
    assert_eq!(lookup_miss(&mut db, 16)?.operation_id, first.operation_id);
    let draft = db.pending()?.remove(0);
    assert_eq!(draft.state, "review");
    assert!(db.resolve(&draft, false).is_err());
    assert_eq!(db.queue_counts()?, (1, 1));
    db.save(None, W, "另一笔", "", "")?;
    db.db.execute_batch("CREATE TRIGGER fail_review BEFORE UPDATE OF manual_reviews ON identity_map BEGIN SELECT RAISE(ABORT,'test'); END;")?;
    assert!(db.settle_missing(&draft, None).is_err());
    assert_eq!(db.queue_counts()?, (2, 1));
    db.db.execute_batch("DROP TRIGGER fail_review;")?;
    db.settle_missing(&draft, None)?;
    assert!(db.settle_missing(&draft, None).is_err());
    drop(db);
    let mut db = Store::open(&path)?;
    let audit: String = db.db.query_row(
        "SELECT manual_reviews FROM identity_map WHERE k=?",
        [k],
        |r| r.get(0),
    )?;
    let record: V = serde_json::from_str(&audit)?;
    assert_eq!(record[0]["operation_id"], first.operation_id);
    assert_eq!(record[0]["lookup_code"], "OPERATION_NOT_FOUND");
    assert!(!audit.contains("不写入核销证据"));
    let other = db.pending()?.remove(0);
    assert_eq!(other.title, "另一笔");
    db.resolve(&other, false)?;
    assert!(db.claim(99999)?.is_none());
    assert!(kinds(&db)?.is_empty());
    Ok(())
}

#[test]
fn interrupted_after_send_missing_then_success_never_resends() -> Result<()> {
    let r = fixtures();
    let path = file()?;
    let mut db = Store::preview(&path)?;
    db.save(None, W, "响应丢失核对任务", "模拟超时", "")?;
    let post = send(&mut db, &r[10].0, &r[10].1, 504)?;
    drop(db);
    let mut db = Store::open(&path)?;
    assert_eq!(lookup_miss(&mut db, 20)?.operation_id, post.operation_id);
    let stale = db.pending()?.remove(0);
    assert!(db.claim(3619)?.is_none());
    let again = db.claim(3620)?.unwrap();
    assert!(again.lookup);
    assert_eq!(again.request, r[11].0);
    assert!(db.settle_missing(&stale, None).is_err());
    db.receive(&again, 200, &r[11].1, 3621)?;
    assert!(db.pending()?.is_empty() && db.claim(99999)?.is_none());
    assert_eq!(db.view(0, "响应丢失", DAY)?.len(), 1);
    assert!(db.settle_missing(&stale, None).is_err());
    Ok(())
}
#[test]
fn dynamic_catalog_and_unsent_changes() -> Result<()> {
    let mut s = memory()?;
    let lists = s.lists()?;
    assert_eq!(lists.len(), 3);
    assert!(s.view(0, "sync:card", DAY)?.is_empty());
    let page = json!({"api_version":"1","sync_ok":true,"has_more":false,"next_page_token":null,
        "lists":(0..15).map(|n|json!({"tasklist_id":format!("id{n}"),"title":"相同名称"})).collect::<Vec<_>>()});
    s.catalog(&[(json!({}), page)])?;
    assert_eq!(s.lists()?.len(), 15);
    s.select(None, false)?;
    s.save(None, "id13", "稿件", "行一\r\n行二", DAY)?;
    let t = s.view(2, "行二", DAY)?.remove(0);
    s.save(Some(&t), "id13", "稿件修订", "新", "")?;
    assert!(s.change(&t, true).is_err());
    let pending = s.pending()?;
    assert_eq!(pending.len(), 1);
    s.change(&pending[0], true)?;
    assert!(s.pending()?.is_empty());
    assert!(s.claim(1)?.is_none());
    Ok(())
}

#[test]
fn transport_interrupt_and_recovery() -> Result<()> {
    let mut db = memory()?;
    let r = fixtures();
    let old = db.watermark(W)?;
    let mut calls = 0;
    let result = db.pull_list(W, false, &mut |q| {
        calls += 1;
        assert_eq!(q["query"]["updated_min"], old.as_deref().unwrap());
        if calls == 1 {
            return Ok((200, r[16].1.clone()));
        }
        assert_eq!(q["query"]["page_token"], "2");
        anyhow::bail!("simulated offline")
    });
    assert!(result.is_err());
    assert_eq!(calls, 2);
    assert_eq!(db.total()?, None);
    assert_eq!(old, db.watermark(W)?);
    db.pull_list(W, false, &mut |req| {
        assert_eq!(req["query"]["updated_min"], old.as_deref().unwrap());
        assert_eq!(req["query"]["show_assigned"], false);
        let n = if req["query"]["page_token"].is_null() {
            17
        } else {
            18
        };
        Ok((200, r[n].1.clone()))
    })?;
    assert_eq!(db.watermark(W)?.unwrap(), "2026-12-23T02:03:45Z");
    assert_eq!(db.total()?, Some(6));
    db.pull_list(W, false, &mut |req| {
        assert_eq!(req["query"]["updated_min"], "2026-12-23T02:03:45Z");
        Ok((200, r[23].1.clone()))
    })?;
    assert_eq!(db.total()?, Some(5));
    assert!(!db
        .view(0, "", DAY)?
        .iter()
        .any(|t| t.remote.as_deref() == Some("gtask_w_01")));
    let before = db.lists()?;
    assert!(db.pull_catalog(&mut |_| Ok((200, r[0].1.clone()))).is_err());
    assert_eq!(before, db.lists()?);
    assert_eq!(db.total()?, None);
    Ok(())
}

#[test]
fn coalesced_create_then_complete_and_cancel_delete() -> Result<()> {
    let mut db = memory()?;
    let r = fixtures();
    db.save(None, W, "同名巡检任务", "第1份巡检", "2026-12-27")?;
    let first = db.pending()?.remove(0);
    db.change(&first, false)?;
    send(&mut db, &r[6].0, &r[6].1, 201)?;
    let follow = db.pending()?.remove(0);
    assert!(follow.done);
    assert_ne!(follow.op, "op-wire-same-1");
    assert!(db
        .push_one(1, &mut |req| {
            assert_eq!(
                req["path"],
                "/api/v1/tasks/list_work_01/gtask-desk-1/complete"
            );
            assert_eq!(req["body"]["expected_etag"], r[6].1["task"]["etag"]);
            anyhow::bail!("connection dropped")
        })
        .is_err());
    assert!(db.claim(100)?.unwrap().lookup);
    let t = row1(&db);
    db.change(&t, true)?;
    assert_eq!(db.total()?, Some(2));
    let removed = db.pending()?.into_iter().find(|p| p.deleted).unwrap();
    db.resolve(&removed, false)?;
    assert_eq!(db.total()?, Some(3));
    Ok(())
}

#[test]
fn pull_before_lookup_keeps_one_identity() -> Result<()> {
    let r = fixtures();
    let mut db = memory()?;
    let k = db.save(None, W, "响应丢失核对任务", "模拟超时", "")?;
    send(&mut db, &r[10].0, &r[10].1, 504)?;
    let mut pages = [18, 19].into_iter();
    db.pull_list(W, false, &mut |_| {
        Ok((200, r[pages.next().unwrap() - 1].1.clone()))
    })?;
    let check = |s: &Store| -> Result<()> {
        assert_eq!(s.total()?, Some(6));
        let matches = s.view(0, "响应丢失", DAY)?;
        assert_eq!(matches.len(), 1);
        assert_eq!(matches[0].id, k);
        Ok(())
    };
    check(&db)?;
    assert_eq!(
        db.db.query_row(
            "SELECT kind,at FROM task_events WHERE id='gtask_mobile_new_01'",
            [],
            |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        )?,
        ("首次发现".into(), "2026-12-23 10:03:10".into())
    );
    db.push_one(20, &mut |q| {
        assert_eq!(q, &r[11].0);
        Ok((200, r[11].1.clone()))
    })?;
    assert!(db.pending()?.is_empty());
    check(&db)?;
    assert_eq!(
        db.db.query_row(
            "SELECT count(*) FROM task_events WHERE id='gtask-desk-3'",
            [],
            |r| r.get::<_, i64>(0)
        )?,
        1
    );
    Ok(())
}

fn kinds(db: &Store) -> Result<Vec<String>> {
    let mut q = db.db.prepare("SELECT kind FROM task_events ORDER BY seq")?;
    let rows = q.query_map([], |r| r.get(0))?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}
#[test]
fn old_tasks_upgrade_full_replay_and_late_events() -> Result<()> {
    let path = file()?;
    let db = Store::preview(&path)?;
    assert!(kinds(&db)?.is_empty());
    db.db.execute("DROP TABLE task_events", [])?;
    drop(db);
    let mut db = Store::open(&path)?;
    let r = fixtures();
    let full = |db: &mut Store, a: &V, b: &V| -> Result<()> {
        let staged = db.page(Default::default(), &r[2].0["query"], a)?.unwrap();
        db.page(staged, &r[3].0["query"], b)?;
        Ok(())
    };
    full(&mut db, &r[2].1, &r[3].1)?;
    assert!(kinds(&db)?.is_empty());
    let mut a = r[2].1.clone();
    let item = &mut a["items"][1];
    item["title"] = json!("合成延期");
    item["user_notes"] = json!("不写入历史正文");
    item["due_date"] = json!("2027-01-01");
    item["etag"] = json!("revision-new");
    item["updated_at"] = json!("2026-12-31T16:00:00Z");
    let mut bad = r[3].1.clone();
    bad["open_count_known"] = json!(true);
    bad["open_count"] = json!(50);
    assert!(full(&mut db, &a, &bad).is_err());
    assert!(kinds(&db)?.is_empty());
    full(&mut db, &a, &r[3].1)?;
    full(&mut db, &a, &r[3].1)?;
    assert_eq!(kinds(&db)?.len(), 2);
    assert_eq!(db.db.query_row("SELECT count(*) FROM task_events WHERE at='2027-01-01 00:00:00' AND detail NOT LIKE '%不写入历史正文%'",[],|r|r.get::<_,i64>(0))?,2);
    let mut m = a["items"][1].clone();
    m["due_date"] = json!("2027-02-01");
    m["updated_at"] = json!("bad");
    m["etag"] = json!("revision-later");
    history::receipt(&db.db, W, &m, false)?;
    assert_eq!(
        db.db.query_row(
            "SELECT kind FROM task_events WHERE source_at IS NULL",
            [],
            |r| r.get::<_, String>(0)
        )?,
        "延期"
    );
    Ok(())
}
#[test]
fn completed_time_differs_from_update_and_projection_is_not_an_event() -> Result<()> {
    let mut db = memory()?;
    let t = row1(&db);
    db.change(&t, false)?;
    assert!(kinds(&db)?.is_empty());
    let mut m = fixtures()[2].1["items"][0].clone();
    m["task_status"] = json!("completed");
    m["updated_at"] = json!("2026-12-25T05:00:00Z");
    m["completed_at"] = json!("2026-12-23T15:59:59Z");
    m["etag"] = json!("completed");
    history::receipt(&db.db, W, &m, false)?;
    assert_eq!(
        db.db
            .query_row("SELECT at FROM task_events WHERE kind='完成'", [], |r| {
                r.get::<_, String>(0)
            })?,
        "2026-12-23 23:59:59"
    );
    m["is_deleted"] = json!(true);
    history::receipt(&db.db, W, &m, false)?;
    history::receipt(&db.db, W, &m, false)?;
    assert_eq!(kinds(&db)?, ["完成", "删除"]);
    Ok(())
}

#[test]
fn link_migration_and_marker_provenance() -> Result<()> {
    let path = file()?;
    let db = Store::preview(&path)?;
    let marker = |s: &Store| -> Result<Option<String>> {
        Ok(s.db.query_row(
            "SELECT task_link FROM identity_map WHERE list=? AND remote='gtask_w_01'",
            [W],
            |r| r.get(0),
        )?)
    };
    assert_eq!(marker(&db)?.as_deref(), Some(r#"["card_1001",1001,null]"#));
    db.db
        .execute("ALTER TABLE identity_map DROP COLUMN task_link", [])?;
    drop(db);
    let db = Store::open(&path)?;
    assert!(marker(&db)?.is_none());
    let mut t = fixtures()[2].1["items"][0].clone();
    history::remember_link(&db.db, W, &t)?;
    assert!(marker(&db)?.is_some());
    t["system_markers"] = json!(["[sync:card_1001]", "[sync:another]"]);
    history::remember_link(&db.db, W, &t)?;
    assert!(marker(&db)?.is_none());
    t["system_markers"] = json!([]);
    t["user_notes"] = json!("[sync:card_1001]");
    history::remember_link(&db.db, W, &t)?;
    assert!(marker(&db)?.is_none());
    Ok(())
}

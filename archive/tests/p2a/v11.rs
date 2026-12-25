//! Offline regression against the unmodified v1.1 response bodies.
use super::*;
use rusqlite::Connection;

fn timestamp(db: &Connection, value: &V) -> Result<i64> {
    Ok(db.query_row(
        "SELECT strftime('%s',?)+0",
        [value.as_str().context("timestamp")?],
        |r| r.get(0),
    )?)
}
fn work_item(b: &V) -> Result<&V> {
    b["items"]
        .as_array()
        .context("items")?
        .iter()
        .find(|t| t["tasklist_id"] == WORK && t["google_task_id"] == "gtask_w_01")
        .context("missing work task")
}
fn deleted(db: &Connection) -> Result<bool> {
    Ok(db.query_row(
        "SELECT deleted FROM tasks WHERE list=? AND id='gtask_w_01'",
        [WORK],
        |r| r.get(0),
    )?)
}
fn assert_unpublished(db: &Connection) -> Result<()> {
    assert_eq!(mark(db, WORK)?.as_deref(), Some("2026-12-23T02:00:10Z"));
    assert_eq!(count(db, &ALL)?, None);
    assert_eq!(count(db, &[PERSONAL])?, Some(1));
    assert!(!db.query_row(
        "SELECT done FROM tasks WHERE list=? AND id='gtask_w_02'",
        [WORK],
        |r| r.get::<_, bool>(0)
    )?);
    Ok(())
}

#[test]
fn replay_27_steps() -> Result<()> {
    let steps = load_steps("v1.1", 27);
    let file = path()?;
    let mut db = open(&file)?;
    let mut pending: Option<Round> = None;
    let mut catalog = Vec::new();
    let mut token = V::Null;
    let status = [
        200, 200, 200, 200, 200, 200, 201, 201, 201, 409, 504, 200, 200, 200, 200, 200, 200, 200,
        200, 409, 200, 200, 404, 200, 503, 429, 403,
    ];
    let mut checks = 0;
    for (i, (s, b)) in steps.iter().enumerate() {
        let n = i + 1;
        let http = s["http_status"].as_u64().unwrap();
        assert_eq!(status[i], http);
        assert_eq!(b["api_version"], "1");
        let req = &s["request"];
        let query = &req["query"];
        let mut facts = json!({});
        match n {
            1 | 2 => {
                assert_eq!(req["method"], "GET");
                assert_eq!(req["path"], "/api/v1/tasks/lists");
                assert_eq!(query["page_token"], token);
                assert_eq!(b["sync_ok"], true);
                token = b["next_page_token"].clone();
                assert_eq!(b["has_more"], !token.is_null());
                for list in b["lists"].as_array().unwrap() {
                    catalog.push(list["tasklist_id"].as_str().unwrap());
                }
                if n == 2 {
                    assert_eq!(catalog, ALL);
                }
            }
            3..=6 | 17..=19 | 24 => {
                assert_eq!(req["method"], "GET");
                assert_eq!(req["path"], "/api/v1/tasks");
                assert_eq!(
                    timestamp(&db, &b["synced_at"])? - timestamp(&db, &b["watermark_candidate"])?,
                    5
                );
                pending = pending
                    .take()
                    .unwrap_or_default()
                    .page(&mut db, query, b)
                    .with_context(|| format!("sync step {n}"))?;
                assert_eq!(pending.is_some(), matches!(n, 3 | 17 | 18));
            }
            7..=16 | 20..=23 => {
                operation(&mut db, req, http, b).with_context(|| format!("operation step {n}"))?
            }
            25..=27 => {
                let action = read_error(&db, req, http, b)?;
                assert_eq!(
                    action,
                    match n {
                        25 => ReadError::ReauthorizeGoogle,
                        26 => ReadError::Backoff(60),
                        _ => ReadError::CheckScope,
                    }
                );
                assert_eq!(mark(&db, WORK)?.as_deref(), Some("2026-12-23T02:05:05Z"));
            }
            _ => unreachable!(),
        }
        match n {
            3 => assert_eq!(mark(&db, WORK)?, None),
            4 | 19 => {
                let first = &steps[i - 1].1["watermark_candidate"];
                let last = &b["watermark_candidate"];
                facts["watermark_strictly_after_first_page"] =
                    json!(timestamp(&db, last)? > timestamp(&db, first)?);
                assert_eq!(mark(&db, WORK)?.as_deref(), first.as_str());
                assert_eq!(count(&db, &[WORK])?, Some(if n == 4 { 2 } else { 5 }));
                if n == 19 {
                    assert_eq!(first, "2026-12-23T02:03:45Z");
                    assert_eq!(last, "2026-12-23T02:04:05Z");
                    assert_eq!(
                        db.query_row("SELECT count(*) FROM tasks WHERE list=?", [WORK], |r| r
                            .get::<_, i64>(0))?,
                        7
                    );
                    assert!(db.query_row(
                        "SELECT done FROM tasks WHERE list=? AND id='gtask_w_02'",
                        [WORK],
                        |r| r.get::<_, bool>(0)
                    )?);
                    assert!(db.query_row(
                        "SELECT deleted FROM tasks WHERE list=? AND id='gtask_w_03'",
                        [WORK],
                        |r| r.get::<_, bool>(0)
                    )?);
                }
            }
            6 => assert_eq!(count(&db, &[EMPTY])?, Some(0)),
            8 => {
                let first = &steps[6].1["task"];
                assert_eq!(first["title"], b["task"]["title"]);
                facts["distinct_google_task_id"] =
                    json!(first["google_task_id"] != b["task"]["google_task_id"]);
            }
            9 | 10 => {
                let (original, state, id) = db.query_row(
                    "SELECT request,state,task_id FROM operations WHERE op=?",
                    [req["body"]["operation_id"].as_str().unwrap()],
                    |r| {
                        Ok((
                            r.get::<_, String>(0)?,
                            r.get::<_, String>(1)?,
                            r.get::<_, String>(2)?,
                        ))
                    },
                )?;
                assert_eq!(original, steps[6].0["request"].to_string());
                assert_eq!(state, "succeeded");
                assert_eq!(id, "gtask-desk-1");
                assert_eq!(
                    db.query_row(
                        "SELECT count(*) FROM tasks WHERE title='同名巡检任务'",
                        [],
                        |r| r.get::<_, i64>(0)
                    )?,
                    2
                );
            }
            11 => {
                drop(db);
                db = open(&file)?;
                assert_eq!(db.query_row("SELECT op FROM operations WHERE state='unknown' AND accepted AND NOT synced",[],|r|r.get::<_,String>(0))?,"op-wire-lost-1");
            }
            12 => {
                assert_eq!(b.get("http_status"), Some(&json!(http)));
                assert_eq!(b.get("error_code"), Some(&V::Null));
                assert_eq!(b.get("error_message"), Some(&V::Null));
                assert_eq!(
                    b["previous_error"]["message"],
                    steps[10].1["error"]["message"]
                );
                assert_eq!(db.query_row("SELECT task_id FROM operations WHERE op='op-wire-lost-1' AND state='succeeded' AND synced",[],|r|r.get::<_,String>(0))?,"gtask-desk-3");
            }
            13 | 14 => {
                assert_eq!(
                    req["body"].get("due_date"),
                    if n == 13 { None } else { Some(&V::Null) }
                );
                let (notes, due) = db.query_row(
                    "SELECT user_notes,due FROM tasks WHERE list=? AND id='gtask_w_01'",
                    [WORK],
                    |r| Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?)),
                )?;
                assert_eq!(notes, "桌面更新后的纯净备注");
                assert_eq!(due.as_deref(), (n == 13).then_some("2026-12-25"));
                assert!(b["task"]["notes"]
                    .as_str()
                    .unwrap()
                    .contains("[sync:card_1001]"));
            }
            17 => {
                assert_eq!(b["watermark_candidate"], "2026-12-23T02:03:20Z");
                drop(pending.take());
                drop(db);
                db = open(&file)?;
                assert_unpublished(&db)?;
            }
            18 => {
                assert_unpublished(&db)?;
                assert_eq!(query, &steps[16].0["request"]["query"]);
                assert_eq!(b["items"], steps[16].1["items"]);
            }
            20 => {
                let mobile = work_item(&steps[17].1)?;
                assert_eq!(b["latest_task"], *mobile);
                assert_ne!(req["body"]["expected_etag"], mobile["etag"]);
                assert_eq!(
                    db.query_row(
                        "SELECT title FROM tasks WHERE list=? AND id='gtask_w_01'",
                        [WORK],
                        |r| r.get::<_, String>(0)
                    )?,
                    mobile["title"]
                );
            }
            21 => {
                let mobile = work_item(&steps[17].1)?;
                assert_eq!(query["expected_etag"], mobile["etag"]);
                facts["deleted_after_mobile_edit"] = json!(
                    timestamp(&db, &b["deleted_at"])? > timestamp(&db, &mobile["updated_at"])?
                );
            }
            22 => {
                assert_ne!(b["operation_id"], steps[20].1["operation_id"]);
                assert_eq!(b["idempotent_replay"], false);
            }
            24 => {
                let tombstone = work_item(b)?;
                facts["gtask_w_01_is_deleted"] = tombstone["is_deleted"].clone();
                facts["gtask_w_01_updated_after_mobile_edit"] = json!(
                    timestamp(&db, &tombstone["updated_at"])?
                        > timestamp(&db, &work_item(&steps[17].1)?["updated_at"])?
                );
                assert_eq!(tombstone["updated_at"], steps[20].1["deleted_at"]);
                assert_eq!(query["updated_min"], steps[17].1["watermark_candidate"]);
                drop(db);
                db = open(&file)?;
                assert_eq!(count(&db, &[WORK])?, Some(4));
            }
            _ => {}
        }
        if n >= 21 {
            assert!(deleted(&db)?);
        }
        expectations(s, b, &db, &facts)?;
        checks += s["expected"].as_object().unwrap().len();
        let total = count(&db, &ALL)?;
        assert_eq!(
            total,
            match n {
                1..=5 | 17 | 18 | 25..=27 => None,
                6 => Some(3),
                7 => Some(4),
                8..=11 | 15 | 21..=24 => Some(5),
                _ => Some(6),
            },
            "step {n}"
        );
        println!(
            "{n:02} HTTP {http} selected={total:?} work_mark={:?}",
            mark(&db, WORK)?
        );
    }
    assert_eq!(checks, 81);
    println!("27 steps, {checks} expectations");
    Ok(())
}

#[test]
fn allow_capacity_changes_only_within_valid_stable_query() -> Result<()> {
    let raw = load_steps("v1.1", 27);
    let mut db = open(Path::new(":memory:"))?;
    let start =
        |db: &mut Connection| Round::default().page(db, &raw[2].0["request"]["query"], &raw[2].1);
    for (key, value) in [
        ("page_size", json!(0)),
        ("page_size", json!(101)),
        ("page_token", json!("7")),
        ("show_deleted", json!(false)),
        ("tasklist_id", json!(PERSONAL)),
    ] {
        let mut query = raw[3].0["request"]["query"].clone();
        query[key] = value;
        assert!(start(&mut db)?
            .unwrap()
            .page(&mut db, &query, &raw[3].1)
            .is_err());
        assert_eq!(mark(&db, WORK)?, None);
    }
    Ok(())
}

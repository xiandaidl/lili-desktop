//! Replay exported responses with Windows SQLite. Never talks to the upstream.
#[path = "p2a/store.rs"]
mod store;
#[path = "p2a/v11.rs"]
mod v11;
use anyhow::{Context, Result};
use serde_json::{json, Value as V};
use std::path::{Path, PathBuf};
use store::{count, mark, open, operation, read_error, ReadError, Round};

const WORK: &str = "list_work_01";
const PERSONAL: &str = "list_personal_02";
const EMPTY: &str = "list_empty_03";
const ALL: [&str; 3] = [WORK, PERSONAL, EMPTY];
fn data() -> Vec<(V, V)> {
    load_steps("v1", 22)
}
fn load_steps(version: &str, size: usize) -> Vec<(V, V)> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join(format!("tests/p2a-wire-{version}"));
    let m: V = serde_json::from_slice(&std::fs::read(root.join("manifest.json")).unwrap()).unwrap();
    assert_eq!(m["format"], format!("shanhe-p2a-wire-{version}"));
    let steps = m["steps"].as_array().unwrap();
    assert_eq!(steps.len(), size);
    steps
        .iter()
        .enumerate()
        .map(|(i, s)| {
            let name = s["file"].as_str().unwrap();
            assert_eq!(Path::new(name).file_name().unwrap(), name);
            assert!(name.starts_with(&format!("{:02}_", i + 1)));
            assert_eq!(s["step"], i + 1);
            let body = serde_json::from_slice(&std::fs::read(root.join(name)).unwrap()).unwrap();
            (s.clone(), body)
        })
        .collect()
}
fn path() -> Result<PathBuf> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../out/archive-checks");
    std::fs::create_dir_all(&dir)?;
    let ns = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)?
        .as_nanos();
    Ok(dir.join(format!("p2a-{}-{ns}.sqlite", std::process::id())))
}
fn expectations(s: &V, b: &V, db: &rusqlite::Connection, derived: &V) -> Result<()> {
    for (key, want) in s["expected"].as_object().unwrap() {
        let got = match key.as_str() {
            "http_status" if b.get("http_status").is_none() => s["http_status"].clone(),
            "error_code" if b.get("error").is_some() => {
                b["error"].get("code").context("error code")?.clone()
            }
            "previous_error_code" => b["previous_error"]["code"].clone(),
            "previous_http_status" => b["previous_error"]["http_status"].clone(),
            "retryable" => b["error"]["retryable"].clone(),
            "list_count" => json!(b["lists"].as_array().unwrap().len()),
            "item_count" => json!(b["items"].as_array().unwrap().len()),
            "local_list_open_count_after_merge" => json!(count(db, &[WORK])?),
            "latest_title" => b["latest_task"]["title"].clone(),
            "completed_at_not_null" => json!(b["task"]["completed_at"].is_string()),
            "marker_preserved" => {
                assert!(b["task"]["system_markers"]
                    .as_array()
                    .unwrap()
                    .contains(want));
                assert!(b["task"]["notes"]
                    .as_str()
                    .unwrap()
                    .contains(want.as_str().unwrap()));
                assert!(!b["task"]["user_notes"]
                    .as_str()
                    .unwrap()
                    .contains(want.as_str().unwrap()));
                want.clone()
            }
            _ if derived.get(key).is_some() => derived[key].clone(),
            _ => b
                .get(key)
                .or_else(|| b["task"].get(key))
                .with_context(|| format!("missing {key}"))?
                .clone(),
        };
        assert_eq!(&got, want, "step {}: {key}", s["step"]);
    }
    Ok(())
}
#[test]
fn replay_22_steps() -> Result<()> {
    let file = path()?;
    let mut db = open(&file)?;
    let raw = data();
    let mut round = None;
    let mut lists = vec![];
    let mut token = V::Null;
    let status = [
        200, 200, 200, 200, 200, 200, 201, 201, 201, 504, 200, 200, 200, 200, 200, 200, 409, 200,
        404, 503, 429, 403,
    ];
    for (i, (s, b)) in raw.iter().enumerate() {
        let n = i + 1;
        assert_eq!(b["api_version"], "1");
        let http = s["http_status"].as_u64().unwrap();
        assert_eq!(http, status[i]);
        let req = &s["request"];
        let query = &req["query"];
        match n {
            1 | 2 => {
                assert_eq!(req["path"], "/api/v1/tasks/lists");
                assert_eq!(b["sync_ok"], true);
                assert_eq!(query["page_token"], token);
                token = b["next_page_token"].clone();
                assert_eq!(b["has_more"], !token.is_null());
                for x in b["lists"].as_array().unwrap() {
                    lists.push(x["tasklist_id"].as_str().unwrap());
                }
                if n == 2 {
                    assert_eq!(lists, ALL);
                    assert!(token.is_null());
                }
            }
            3..=6 | 16 => {
                assert_eq!(req["path"], "/api/v1/tasks");
                let start: Round = round.take().unwrap_or_default();
                round = start.page(&mut db, query, b)?;
                assert_eq!(round.is_some(), n == 3);
            }
            7..=15 | 17..=19 => operation(&mut db, req, http, b)?,
            20..=22 => {
                read_error(&db, req, http, b)?;
            }
            _ => unreachable!(),
        }
        expectations(s, b, &db, &V::Null)?;
        match n {
            3 => {
                assert_eq!(mark(&db, WORK)?, None);
                assert_eq!(count(&db, &[WORK])?, None);
            }
            4 => {
                assert_eq!(b["open_count_known"], false);
                assert_eq!(count(&db, &[WORK])?, Some(2));
            }
            5 => assert_eq!(count(&db, &[WORK, PERSONAL])?, Some(3)),
            6 => assert_eq!(count(&db, &[EMPTY])?, Some(0)),
            8 | 9 => assert_eq!(
                db.query_row(
                    "SELECT count(*) FROM tasks WHERE title='同名巡检任务'",
                    [],
                    |r| r.get::<_, i64>(0)
                )?,
                2
            ),
            10 => {
                drop(db);
                db = open(&file)?;
                assert_eq!(db.query_row("SELECT op FROM operations WHERE state='unknown' AND accepted AND NOT synced",[],|r|r.get::<_,String>(0))?,"op-wire-lost-1");
            }
            11 => {
                assert_eq!(db.query_row("SELECT task_id FROM operations WHERE op='op-wire-lost-1' AND state='succeeded' AND synced",[],|r|r.get::<_,String>(0))?,"gtask-desk-3");
                assert_eq!(b["http_status"], 504); // v1 retains the historical transport error
            }
            12 | 13 => {
                assert_eq!(
                    req["body"].get("due_date"),
                    if n == 12 { None } else { Some(&V::Null) }
                );
                let (text, due) = db.query_row(
                    "SELECT user_notes,due FROM tasks WHERE id='gtask_w_01'",
                    [],
                    |r| Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?)),
                )?;
                assert_eq!(text, "桌面更新后的纯净备注");
                assert_eq!(due.as_deref(), (n == 12).then_some("2026-12-25"));
                assert!(b["task"]["notes"]
                    .as_str()
                    .unwrap()
                    .contains("[sync:card_1001]"));
            }
            16 => {
                assert_eq!(db.query_row("SELECT sum(deleted),sum(done AND NOT deleted),count(*) FROM tasks WHERE list=?",[WORK],|r|Ok((r.get::<_,i64>(0)?,r.get::<_,i64>(1)?,r.get::<_,i64>(2)?)))?,(1,1,7));
                assert_eq!(
                    db.query_row(
                        "SELECT title FROM tasks WHERE id='gtask_mobile_new_01'",
                        [],
                        |r| r.get::<_, String>(0)
                    )?,
                    "手机端新建：周四前补齐材料"
                );
            }
            17 => {
                let latest = &b["latest_task"];
                assert_ne!(latest["etag"], req["body"]["expected_etag"]);
                assert_eq!(
                    db.query_row("SELECT title FROM tasks WHERE id='gtask_w_01'", [], |r| {
                        r.get::<_, String>(0)
                    })?,
                    latest["title"]
                );
            }
            18 | 19 => assert!(db.query_row(
                "SELECT deleted FROM tasks WHERE id='gtask_w_01'",
                [],
                |r| r.get::<_, bool>(0)
            )?),
            20..=22 => {
                assert_eq!(count(&db, &[PERSONAL])?, (n == 20).then_some(1));
                assert!(mark(&db, WORK)?.is_some());
            }
            _ => {}
        }
        let total = count(&db, &ALL)?;
        assert_eq!(
            total,
            match n {
                1..=5 | 20..=22 => None,
                6 => Some(3),
                7 => Some(4),
                8..=10 | 14 | 18 | 19 => Some(5),
                _ => Some(6),
            },
            "step {n}"
        );
        println!("{n:02} HTTP {http} selected={total:?}");
    }
    Ok(())
}

#[test]
fn interrupted_round_restarts_from_first_page_and_first_watermark() -> Result<()> {
    let raw = data();
    let file = path()?;
    let mut db = open(&file)?;
    let (s, a) = &raw[2];
    let (t, b) = &raw[3];
    let q = &s["request"]["query"];
    let next = &t["request"]["query"];
    let first = || Round::default();
    drop(first().page(&mut db, q, a)?);
    drop(db);
    db = open(&file)?;
    assert_eq!(mark(&db, WORK)?, None);
    assert!(first().page(&mut db, next, b).is_err());
    assert!(first()
        .page(&mut db, &raw[15].0["request"]["query"], &raw[15].1)
        .is_err());
    let mut later = b.clone();
    later["watermark_candidate"] = json!("2026-12-23T10:26:06Z");
    first()
        .page(&mut db, q, a)?
        .unwrap()
        .page(&mut db, next, &later)?;
    let saved = mark(&db, WORK)?;
    assert_eq!(saved.as_deref(), a["watermark_candidate"].as_str());
    for (s, part) in [&raw[15], &raw[15]] {
        first().page(&mut db, &s["request"]["query"], part)?;
        assert_eq!(count(&db, &[WORK])?, Some(5));
    }
    let mut broken = later;
    broken["items"][0]["tasklist_id"] = json!(PERSONAL);
    assert!(first()
        .page(&mut db, q, a)?
        .unwrap()
        .page(&mut db, next, &broken)
        .is_err());
    assert_eq!(count(&db, &[WORK])?, None);
    assert_eq!(mark(&db, WORK)?, saved);
    assert_eq!(
        db.query_row("SELECT count(*) FROM tasks", [], |r| r.get::<_, i64>(0))?,
        7
    );
    Ok(())
}
#[test]
fn identity_and_replay_guards() -> Result<()> {
    let r = data();
    let mut db = open(Path::new(":memory:"))?;
    let mut personal = r[4].1.clone();
    personal["items"][0]["google_task_id"] = json!("gtask_w_01");
    Round::default()
        .page(&mut db, &r[2].0["request"]["query"], &r[2].1)?
        .unwrap()
        .page(&mut db, &r[3].0["request"]["query"], &r[3].1)?;
    Round::default().page(&mut db, &r[4].0["request"]["query"], &personal)?;
    assert_eq!(count(&db, &[WORK, PERSONAL, WORK])?, Some(3));
    let req = &r[6].0["request"];
    operation(&mut db, req, 201, &r[6].1)?;
    let mut altered = req.clone();
    altered["body"]["title"] = json!("changed");
    assert!(operation(&mut db, &altered, 201, &r[8].1).is_err());
    operation(&mut db, &r[17].0["request"], 200, &r[17].1)?;
    operation(&mut db, &r[17].0["request"], 200, &r[17].1)?;
    assert_eq!(count(&db, &[WORK])?, Some(2));
    assert_eq!(count(&db, &[PERSONAL])?, Some(1));
    Ok(())
}

#[test]
fn independent_read_failures() -> Result<()> {
    let steps = data();
    for ((s, p), want) in steps[19..].iter().zip([
        ReadError::ReauthorizeGoogle,
        ReadError::Backoff(60),
        ReadError::CheckScope,
    ]) {
        let mut db = open(Path::new(":memory:"))?;
        let baseline = |db: &mut rusqlite::Connection| -> Result<()> {
            Round::default()
                .page(db, &steps[2].0["request"]["query"], &steps[2].1)?
                .unwrap()
                .page(db, &steps[3].0["request"]["query"], &steps[3].1)?;
            Ok(())
        };
        baseline(&mut db)?;
        let saved = mark(&db, WORK)?;
        assert_eq!(count(&db, &[WORK])?, Some(2));
        assert_eq!(
            read_error(&db, &s["request"], s["http_status"].as_u64().unwrap(), p)?,
            want
        );
        assert_eq!(count(&db, &[WORK])?, None);
        assert_eq!(mark(&db, WORK)?, saved);
        assert_eq!(
            db.query_row("SELECT count(*) FROM tasks", [], |r| r.get::<_, i64>(0))?,
            3
        );
        baseline(&mut db)?;
        assert_eq!(count(&db, &[WORK])?, Some(2));
    }
    Ok(())
}

#[test]
fn late_replay_cannot_resurrect_deleted_task() -> Result<()> {
    let steps = data();
    let mut db = open(Path::new(":memory:"))?;
    Round::default()
        .page(&mut db, &steps[2].0["request"]["query"], &steps[2].1)?
        .unwrap()
        .page(&mut db, &steps[3].0["request"]["query"], &steps[3].1)?;
    for index in [11, 12, 13, 14, 17, 11] {
        let (s, b) = &steps[index];
        operation(&mut db, &s["request"], 200, b)?;
    }
    assert_eq!(count(&db, &[WORK])?, Some(1));
    Ok(())
}

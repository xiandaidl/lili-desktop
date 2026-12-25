//! Locally constructed compatibility cases, not a P1 v1.2 wire export.
use anyhow::Result;
use serde_json::{json, Value as V};
use shanhe_archive::{Archive, Origin};

const A: &str = "ra_111111111111111111111111";
const B: &str = "ra_222222222222222222222222";
fn load(s: &str) -> V {
    serde_json::from_str(s).unwrap()
}
fn reply(id: i64, attempt: Option<&str>) -> V {
    let mut r =
        load(include_str!("p1-v1.1/01_snapshot_page1.json"))["items"][0]["reply_logs"][0].clone();
    r["id"] = json!(id);
    r["status"] = json!("failed");
    r["send_status"] = json!("FAILED");
    r["open_task_id"] = json!("");
    if let Some(a) = attempt {
        r["reply_attempt_id"] = json!(a)
    }
    r
}
fn pages(epoch: &str, rows: Vec<V>) -> [V; 2] {
    let mut a = load(include_str!("p1-v1.1/01_snapshot_page1.json"));
    let mut b = load(include_str!("p1-v1.1/02_snapshot_page2.json"));
    b["snapshot_counts"]["reply_logs"] = json!(rows.len());
    a["items"][0]["reply_logs"] = json!(rows);
    for page in [&mut a, &mut b] {
        page["epoch_id"] = json!(epoch)
    }
    b["resume_delta_cursor"] = json!(format!("{epoch}:10"));
    [a, b]
}
fn publish(db: &mut Archive, epoch: &str, rows: Vec<V>) -> Result<()> {
    let [a, b] = pages(epoch, rows);
    if let Some(prev) = db.committed()?.filter(|p| p.epoch != epoch) {
        let mut e = load(include_str!(
            "p1-v1.1/07_cursor_errors_and_db_recovery.json"
        ))["epoch_changed_db_restored_http_410"]
            .clone();
        e["cursor_epoch_id"] = json!(prev.epoch);
        e["current_epoch_id"] = json!(epoch);
        db.p1_rebuild(410, &e, None, &a)?;
        db.p1_rebuild(410, &e, a["next_cursor"].as_str(), &b)
    } else {
        db.p1_snapshot(None, &a)?;
        db.p1_snapshot(a["next_cursor"].as_str(), &b)
    }
}
fn failed(db: &Archive) -> Result<Vec<String>> {
    Ok(db
        .filtered_timeline("", "", Origin::Failed, 50, 0)?
        .into_iter()
        .map(|e| e.key)
        .collect())
}

#[test]
fn same_second_retries_without_open_task_id_are_distinct_and_replay_is_stable() -> Result<()> {
    let mut db = Archive::open(":memory:")?;
    publish(&mut db, "one", vec![reply(1, Some(A)), reply(2, Some(B))])?;
    let keys = failed(&db)?;
    assert_eq!(keys, [format!("reply_logs/{A}"), format!("reply_logs/{B}")]);
    publish(&mut db, "two", vec![reply(99, Some(B))])?;
    assert_eq!(failed(&db)?, keys);
    publish(
        &mut db,
        "three",
        vec![reply(10, Some(A)), reply(1, Some(B))],
    )?;
    publish(
        &mut db,
        "three",
        vec![reply(10, Some(A)), reply(1, Some(B))],
    )?;
    assert_eq!(failed(&db)?, keys);
    assert_eq!(db.history("reply_logs")?.len(), 2);
    Ok(())
}

#[test]
fn legacy_numeric_order_suffix_and_cloud_backfill_agree() -> Result<()> {
    let mut db = Archive::open(":memory:")?;
    publish(&mut db, "one", vec![reply(10, None), reply(2, None)])?;
    let keys = failed(&db)?;
    assert_eq!(keys.len(), 2);
    assert!(keys[0].starts_with("reply_logs/ra_leg_"));
    assert_eq!(keys[1], format!("{}_2", keys[0]));
    let base = keys[0].trim_start_matches("reply_logs/");
    publish(
        &mut db,
        "two",
        vec![
            reply(22, Some(base)),
            reply(23, Some(&format!("{base}_2"))),
            reply(24, Some(A)),
        ],
    )?;
    assert_eq!(failed(&db)?.len(), 3);
    assert!(db
        .history("reply_logs")?
        .iter()
        .all(|(epoch, _)| epoch == "two"));
    Ok(())
}

#[test]
fn different_authoritative_ids_win_over_identical_success_task_id() -> Result<()> {
    let mut db = Archive::open(":memory:")?;
    let sent = |id, attempt| {
        let mut r = reply(id, Some(attempt));
        r["status"] = json!("sent");
        r["send_status"] = json!("SUCCESS");
        r["open_task_id"] = json!("same");
        r
    };
    publish(&mut db, "one", vec![sent(1, A)])?;
    publish(&mut db, "two", vec![sent(1, B)])?;
    publish(&mut db, "three", vec![sent(88, B)])?;
    assert_eq!(db.filtered_timeline("", "", Origin::Sent, 50, 0)?.len(), 2);
    Ok(())
}

#[test]
fn optional_fields_default_to_empty_and_time_offsets_normalize() -> Result<()> {
    let mut db = Archive::open(":memory:")?;
    let mut partial = reply(1, None);
    partial.as_object_mut().unwrap().remove("actor");
    publish(&mut db, "one", vec![partial.clone(), reply(2, None)])?;
    let mut utc = reply(12, None);
    utc["created_at"] = json!("2026-12-23T01:10:00.9999Z");
    partial["actor"] = V::Null;
    publish(&mut db, "two", vec![partial, utc])?;
    assert_eq!(failed(&db)?.len(), 2);
    Ok(())
}

#[test]
fn same_epoch_authority_corrects_derived_ids_across_retired_copies() -> Result<()> {
    let mut db = Archive::open(":memory:")?;
    publish(&mut db, "one", vec![reply(20, None)])?;
    publish(&mut db, "two", vec![reply(4, None)])?;
    let mut confirmed = reply(4, Some(A));
    confirmed["actor"] = json!("corrected");
    publish(&mut db, "two", vec![confirmed])?;
    assert_eq!(failed(&db)?, [format!("reply_logs/{A}")]);
    publish(&mut db, "three", vec![reply(4, Some(B))])?;
    assert_eq!(failed(&db)?.len(), 2);
    Ok(())
}

#[test]
fn wire12_five_legacy_vectors_match_including_suffix() -> Result<()> {
    verify_vectors(load(include_str!(
        "wire-v1.2/test_vectors_legacy_backfill.json"
    )))
}

#[test]
fn unified_five_legacy_vectors_match_including_suffix() -> Result<()> {
    verify_vectors(load(include_str!(
        "unified-v1/test_vectors_legacy_backfill.json"
    )))
}

fn verify_vectors(cases: V) -> Result<()> {
    let vectors = cases["vectors"].as_array().unwrap();
    assert_eq!(vectors.len(), 5);
    let mut rows = vec![];
    let mut expected = vec![];
    for (n, case) in vectors.iter().enumerate() {
        let mut r = case["input"].clone();
        r["id"] = json!(n + 1);
        r["card_id"] = json!(1001);
        rows.push(r);
        expected.push(format!(
            "reply_logs/{}",
            case["expected_reply_attempt_id"].as_str().unwrap()
        ));
    }
    let mut db = Archive::open(":memory:")?;
    rows.reverse();
    publish(&mut db, "legacy", rows)?;
    let mut keys = db
        .timeline("", "", 50, 0)?
        .into_iter()
        .map(|r| r.key)
        .filter(|k| k.starts_with("reply_logs/"))
        .collect::<Vec<_>>();
    keys.sort();
    expected.sort();
    assert_eq!(keys, expected);
    Ok(())
}

#[test]
fn wire12_migrated_snapshot_ids_reproduced_from_legacy_rows() -> Result<()> {
    let mut first = load(include_str!(
        "wire-v1.2/01_legacy_migrated_snapshot_page1.json"
    ));
    let last = load(include_str!(
        "wire-v1.2/02_legacy_migrated_snapshot_page2.json"
    ));
    let mut expected = vec![];
    for item in first["items"].as_array_mut().unwrap() {
        for log in item["reply_logs"].as_array_mut().unwrap() {
            let id = log
                .as_object_mut()
                .unwrap()
                .remove("reply_attempt_id")
                .unwrap();
            expected.push(format!("reply_logs/{}", id.as_str().unwrap()));
        }
    }
    let mut db = Archive::open(":memory:")?;
    db.p1_snapshot(None, &first)?;
    db.p1_snapshot(first["next_cursor"].as_str(), &last)?;
    let mut actual = db
        .timeline("", "", 50, 0)?
        .into_iter()
        .map(|r| r.key)
        .filter(|key| key.starts_with("reply_logs/"))
        .collect::<Vec<_>>();
    expected.sort();
    actual.sort();
    assert_eq!(expected.len(), 2);
    assert_eq!(actual, expected);
    Ok(())
}

#[test]
fn invalid_attempts_rollback_rebuild_and_delta() -> Result<()> {
    let mut db = Archive::open(":memory:")?;
    publish(&mut db, "ep_demo_0001", vec![reply(1, Some(A))])?;
    let before = db.committed()?;
    for bad in ["", "other", "ra_leg_111111111111111111111111_1"] {
        assert!(publish(&mut db, "bad", vec![reply(3, Some(bad))]).is_err());
        assert!(db.pending()?.is_none());
    }
    assert!(publish(&mut db, "bad", vec![reply(3, Some(B)), reply(4, Some(B))]).is_err());
    assert_eq!(db.committed()?, before);
    assert_eq!(failed(&db)?.len(), 1);
    db.discard_partial()?;
    let mut d = load(include_str!("p1-v1.1/03_delta_baseline_seq11_14.json"));
    let log = &mut d["events"][0]["payload"]["reply_log"];
    log["reply_attempt_id"] = json!(A);
    assert!(db.p1_delta(&d).is_err());
    assert_eq!(db.committed()?, before);
    d["events"][0]["payload"]["reply_log"] = reply(1, Some(B));
    assert!(db.p1_delta(&d).is_err());
    assert_eq!(db.committed()?, before);
    d["events"][0]["payload"]["reply_log"] = reply(302, Some(B));
    db.p1_delta(&d)?;
    assert_eq!(failed(&db)?.len(), 2);
    Ok(())
}

#[test]
fn v2_upgrade_failure_rolls_back_view_index_and_version() -> Result<()> {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../out/archive-checks");
    std::fs::create_dir_all(&dir)?;
    let path = dir.join(format!(
        "v2-{}.sqlite",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_nanos()
    ));
    {
        let old = rusqlite::Connection::open(&path)?;
        old.execute_batch("CREATE TABLE progress(slot TEXT PRIMARY KEY,epoch TEXT,cursor TEXT,seq INTEGER,snapshot TEXT);
        CREATE TABLE records(stage INTEGER,kind TEXT,key TEXT,body TEXT,PRIMARY KEY(stage,kind,key)) WITHOUT ROWID;
        CREATE TABLE excluded(key TEXT PRIMARY KEY);
        CREATE VIEW diary_records AS SELECT 'old' AS marker;
        INSERT INTO progress VALUES('live','before','before:10',10,NULL);
        INSERT INTO excluded VALUES('private');
        PRAGMA user_version=2;")?;
        for n in 1..=2 {
            old.execute(
                "INSERT INTO records VALUES(0,'reply_logs',?,?)",
                [n.to_string(), reply(n, Some(A)).to_string()],
            )?;
        }
    }
    assert!(Archive::open(&path).is_err());
    {
        let old = rusqlite::Connection::open(&path)?;
        assert_eq!(
            old.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))?,
            2
        );
        assert_eq!(
            old.query_row("SELECT marker FROM diary_records", [], |r| r
                .get::<_, String>(0))?,
            "old"
        );
        assert_eq!(
            old.query_row(
                "SELECT count(*) FROM sqlite_master WHERE name='reply_identity'",
                [],
                |r| r.get::<_, i64>(0)
            )?,
            0
        );
        assert_eq!(
            old.query_row("SELECT count(*) FROM records", [], |r| r.get::<_, i64>(0))?,
            2
        );
        old.execute(
            "UPDATE records SET body=? WHERE key='2'",
            [reply(2, None).to_string()],
        )?;
    }
    let db = Archive::open(&path)?;
    assert_eq!(db.committed()?.unwrap().cursor, "before:10");
    assert_eq!(failed(&db)?.len(), 2);
    drop(db);
    assert_eq!(failed(&Archive::reader(&path)?)?.len(), 2);
    Ok(())
}

#[test]
#[ignore = "only a new local copy of the old synthetic seq34 HTTPS database"]
fn copied_v19_stage_upgrade() -> Result<()> {
    let run = std::env::var("SHANHE_P1_TEST_RUN")?;
    assert!(run.len() == 32 && run.bytes().all(|b| b.is_ascii_hexdigit()));
    let file = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../out/archive-checks")
        .join(format!(
            "p1-https-{run}/archive-test-desktop_p1_stage_01/journal-isolated-v19.sqlite"
        ));
    assert!(file.is_file() && file.with_extension("copy").is_file());
    let expected = [
        "reply_logs/ra_leg_873db4b3fac2ef744d124ded",
        "reply_logs/ra_leg_c9bbd6de8b8991a611c1c793",
    ];
    for _ in 0..2 {
        let db = Archive::open(&file)?;
        assert_eq!(db.committed()?.unwrap().cursor, "ep_567fba4212954d7b:34");
        assert_eq!(db.timeline("", "", 100, 0)?.len(), 11);
        assert_eq!(
            db.filtered_timeline("", "", Origin::Sent, 50, 0)?[0].key,
            expected[0]
        );
        assert_eq!(failed(&db)?, expected[1..]);
        assert_eq!(db.history("reply_logs")?.len(), 2);
        assert!(db
            .all("reply_logs")?
            .iter()
            .all(|v| v.get("reply_attempt_id").is_none()));
    }
    Ok(())
}

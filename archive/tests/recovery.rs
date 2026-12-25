//! Isolated restore simulations. All payloads start with the cloud's fictitious fixtures.
use anyhow::Result;
use serde_json::{json, Value as V};
use shanhe_archive::Archive;

fn load(raw: &str) -> V {
    serde_json::from_str(raw).unwrap()
}
fn pages() -> [V; 2] {
    [
        load(include_str!("p1-v1.1/01_snapshot_page1.json")),
        load(include_str!("p1-v1.1/02_snapshot_page2.json")),
    ]
}
fn initial(db: &mut Archive) -> Result<()> {
    let [a, b] = pages();
    db.p1_snapshot(None, &a)?;
    db.p1_snapshot(a["next_cursor"].as_str(), &b)?;
    for raw in [
        include_str!("p1-v1.1/03_delta_baseline_seq11_14.json"),
        include_str!("p1-v1.1/04a_delta_extended_page1_seq15_18.json"),
        include_str!("p1-v1.1/04b_delta_extended_page2_seq19_22.json"),
    ] {
        db.p1_delta(&load(raw))?;
    }
    Ok(())
}
fn rotated(old: &str, new: &str) -> [V; 3] {
    let mut change = load(include_str!(
        "p1-v1.1/07_cursor_errors_and_db_recovery.json"
    ))["epoch_changed_db_restored_http_410"]
        .clone();
    change["cursor_epoch_id"] = json!(old);
    change["current_epoch_id"] = json!(new);
    let [mut a, mut b] = pages();
    for p in [&mut a, &mut b] {
        p["epoch_id"] = json!(new);
        p["snapshot_id"] = json!(format!("snap_{new}"));
    }
    b["resume_delta_cursor"] = json!(format!("{new}:10"));
    [change, a, b]
}
fn publish(db: &mut Archive, [e, a, b]: [V; 3]) -> Result<()> {
    db.p1_rebuild(410, &e, None, &a)?;
    db.p1_rebuild(410, &e, a["next_cursor"].as_str(), &b)
}

#[test]
fn rebuild_reopens_rolls_back_and_never_joins_old_messages_to_new_cards() -> Result<()> {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../out/archive-checks");
    std::fs::create_dir_all(&root)?;
    let path = root.join(format!(
        "epoch-{}.sqlite",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_nanos()
    ));
    let [e, mut a, b] = rotated("ep_demo_0001", "ep_demo_0002");
    // A different stable message reuses the same numeric row ID. Old msg_ex_001 remains historical.
    let msg = &mut a["items"][0]["messages"][0];
    msg["message_id"] = json!("new_msg");
    msg["open_message_id"] = json!("new_msg");
    msg["text_content"] = json!("全新内容");
    a["items"][0]["reply_logs"][0]["id"] = json!(8301);
    a["items"][0]["todos"][0]["id"] = json!(8501);
    {
        let mut db = Archive::open(&path)?;
        initial(&mut db)?;
        assert!(db.p1_snapshot(None, &a).is_err());
        db.p1_rebuild(410, &e, None, &a)?;
        assert_eq!(db.timeline("", "", 50, 0)?.len(), 10);
        assert!(db.timeline("", "全新内容", 50, 0)?.is_empty());
    }
    let mut db = Archive::open(&path)?;
    let next = db.pending()?.unwrap().1.cursor;
    let mut bad = b.clone();
    bad["snapshot_counts"]["messages"] = json!(0);
    assert!(db.p1_rebuild(410, &e, Some(&next), &bad).is_err());
    assert_eq!(db.committed()?.unwrap().seq, 22);
    assert_eq!(db.history("cards")?.len(), 5);
    db.p1_rebuild(410, &e, Some(&next), &b)?;
    assert!(db.pending()?.is_none());
    assert_eq!(db.committed()?.unwrap().cursor, "ep_demo_0002:10");
    assert_eq!(db.history("cards")?.len(), 9);
    assert_eq!(db.history("audit_logs")?.len(), 8);
    assert_eq!(db.history("reply_logs")?.len(), 3);
    assert_eq!(db.history("todos")?.len(), 2);
    assert_eq!(db.history("messages")?.len(), 8);
    let rows = db.timeline("", "", 50, 0)?;
    assert_eq!(rows.len(), 11);
    assert_eq!(
        rows.iter()
            .find(|r| r.key == "messages/msg_ex_001")
            .unwrap()
            .card_status,
        "ignored"
    );
    assert_eq!(
        rows.iter()
            .find(|r| r.key == "messages/new_msg")
            .unwrap()
            .card_status,
        "replied"
    );
    assert_eq!(
        rows.iter().filter(|r| r.origin == "reply_failed").count(),
        1
    );
    db.forget_message("msg_ex_001")?;
    assert_eq!(db.timeline("", "", 50, 0)?.len(), 10);
    Ok(())
}

#[test]
fn deletion_during_rebuild_survives_repeated_rotations_and_deltas() -> Result<()> {
    let mut db = Archive::open(":memory:")?;
    initial(&mut db)?;
    let [e, a, b] = rotated("ep_demo_0001", "second");
    db.p1_rebuild(410, &e, None, &a)?;
    db.forget_message("msg_ex_003")?;
    db.p1_rebuild(410, &e, a["next_cursor"].as_str(), &b)?;
    // Older-only messages and replies become current again on delta without a second entry.
    let mut d = load(include_str!("p1-v1.1/03_delta_baseline_seq11_14.json"));
    d["epoch_id"] = json!("second");
    d["after_cursor"] = json!("second:10");
    d["next_cursor"] = json!("second:14");
    db.p1_delta(&d)?;
    assert_eq!(db.timeline("", "", 50, 0)?.len(), 9);
    db.forget_message("msg_ex_006")?;
    publish(&mut db, rotated("second", "third"))?;
    assert_eq!(db.history("messages")?.len(), 5);
    assert_eq!(db.timeline("", "", 50, 0)?.len(), 8);
    assert!(!db
        .history("messages")?
        .iter()
        .any(|(_, m)| matches!(m["message_id"].as_str(), Some("msg_ex_003" | "msg_ex_006"))));
    assert!(publish(&mut db, rotated("third", "ep_demo_0001")).is_err());
    assert!(db.pending()?.is_none());
    Ok(())
}

#[test]
fn numeric_collisions_are_not_stable_ids() -> Result<()> {
    let mut db = Archive::open(":memory:")?;
    initial(&mut db)?;
    let [e, mut a, b] = rotated("ep_demo_0001", "second");
    a["items"][0]["todos"][0]["google_task_id"] = json!("");
    let reply = &mut a["items"][0]["reply_logs"][0];
    reply["status"] = json!("failed");
    reply["send_status"] = json!("FAILED");
    reply["open_task_id"] = json!("");
    publish(&mut db, [e, a, b])?;
    assert_eq!(db.history("reply_logs")?.len(), 4);
    assert_eq!(db.history("todos")?.len(), 3);
    let rows = db.timeline("", "", 50, 0)?;
    assert_eq!(
        rows.iter().filter(|r| r.origin == "reply_failed").count(),
        2
    );
    assert_eq!(
        rows.iter()
            .map(|r| &r.key)
            .collect::<std::collections::HashSet<_>>()
            .len(),
        11
    );
    Ok(())
}

#[test]
fn reject_wrong_error_generation_and_unconfirmed_rollback() -> Result<()> {
    let mut db = Archive::open(":memory:")?;
    initial(&mut db)?;
    let [e, a, b] = rotated("ep_demo_0001", "second");
    let errors = load(include_str!(
        "p1-v1.1/07_cursor_errors_and_db_recovery.json"
    ));
    assert!(db
        .p1_rebuild(410, &errors["cursor_ahead_rollback_http_410"], None, &a)
        .is_err());
    assert!(db.p1_rebuild(400, &e, None, &a).is_err());
    for field in ["cursor_epoch_id", "current_epoch_id", "rebuild_required"] {
        let mut bad = e.clone();
        bad[field] = json!("wrong");
        assert!(db.p1_rebuild(410, &bad, None, &a).is_err());
    }
    db.p1_rebuild(410, &e, None, &a)?;
    db.discard_partial()?;
    assert!(db
        .p1_rebuild(410, &e, a["next_cursor"].as_str(), &b)
        .is_err());
    assert_eq!(db.committed()?.unwrap().seq, 22);
    assert_eq!(db.history("messages")?.len(), 7);
    Ok(())
}

#[test]
fn upgrade_v1_keeps_old_progress_and_exclusions() -> Result<()> {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../out/archive-checks");
    std::fs::create_dir_all(&root)?;
    let path = root.join(format!(
        "v1-{}.sqlite",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_nanos()
    ));
    {
        let old = rusqlite::Connection::open(&path)?;
        old.execute_batch(
            "CREATE TABLE progress(slot TEXT PRIMARY KEY,epoch TEXT NOT NULL,
            cursor TEXT NOT NULL,seq INTEGER NOT NULL,snapshot TEXT);
            CREATE TABLE records(stage INTEGER NOT NULL,kind TEXT NOT NULL,key TEXT NOT NULL,
            body TEXT, PRIMARY KEY(stage,kind,key)) WITHOUT ROWID;
            CREATE TABLE excluded(key TEXT PRIMARY KEY);
            INSERT INTO progress VALUES('live','ep_demo_0001','ep_demo_0001:22',22,NULL);
            INSERT INTO excluded VALUES('msg_ex_001');
            PRAGMA user_version=1;",
        )?;
        let [a, _] = pages();
        old.execute(
            "INSERT INTO records VALUES(0,'messages','msg_ex_002',?)",
            [a["items"][0]["messages"][1].to_string()],
        )?;
    }
    let mut db = Archive::open(&path)?;
    assert_eq!(db.committed()?.unwrap().seq, 22);
    assert_eq!(db.timeline("", "", 50, 0)?.len(), 1);
    publish(&mut db, rotated("ep_demo_0001", "second"))?;
    drop(db);
    let db = Archive::open(&path)?;
    assert_eq!(db.history("messages")?.len(), 4);
    assert!(db.get("messages", "msg_ex_001")?.is_none());
    Ok(())
}

//! Separate dataset from the two-path check. Never splice cursors across the two runs.
use super::{counts, read_fixture};
use anyhow::Result;
use serde_json::{json, Value as V};
use shanhe_archive::{
    p1::{recovery, Recovery},
    Archive,
};
use std::path::{Path, PathBuf};

fn fixture(name: &str) -> V {
    read_fixture("tests/recovery-v1.1", name)
}
fn temp_db() -> Result<PathBuf> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../out/archive-checks");
    std::fs::create_dir_all(&dir)?;
    let t = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)?
        .as_nanos();
    Ok(dir.join(format!(
        "rotation-{}-{t}.sqlite",
        std::thread::current()
            .name()
            .unwrap_or("test")
            .replace(':', "_")
    )))
}
fn ids(db: &Archive, kind: &str, field: &str) -> Result<V> {
    let mut values = db
        .history(kind)?
        .into_iter()
        .map(|(_, r)| r[field].as_str().unwrap().to_owned())
        .collect::<Vec<_>>();
    values.sort();
    Ok(json!(values))
}
fn check_history(db: &Archive, stable: &V, messages: &str) -> Result<()> {
    assert_eq!(ids(db, "messages", "message_id")?, stable[messages]);
    assert_eq!(
        ids(db, "todos", "google_task_id")?,
        stable["google_task_ids"]
    );
    assert_eq!(
        ids(db, "reply_logs", "open_task_id")?,
        stable["sent_reply_open_task_ids"]
    );
    let rows = db.timeline("", "", 50, 0)?;
    assert_eq!(rows.len(), stable[messages].as_array().unwrap().len() + 1);
    assert_eq!(rows.iter().filter(|r| r.origin == "reply_sent").count(), 1);
    assert_eq!(rows.iter().filter(|r| r.origin == "self_direct").count(), 1);
    Ok(())
}

#[test]
fn restart_without_error_body_preserves_local_deletion_and_rejects_wrong_pages() -> Result<()> {
    let path = temp_db()?;
    let m = fixture("manifest.json");
    let pages = m["replay_order"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| fixture(s["file"].as_str().unwrap()))
        .collect::<Vec<_>>();
    {
        let mut db = Archive::open(&path)?;
        db.p1_snapshot(None, &pages[0])?;
        db.p1_snapshot(pages[0]["next_cursor"].as_str(), &pages[1])?;
        assert!(db.p1_resume_rebuild("unverified", &pages[3]).is_err());
        db.p1_rebuild(410, &pages[2], None, &pages[3])?;
        db.forget_message("msg_rec_003")?;
    }
    {
        let mut db = Archive::open(&path)?;
        let (snap, position) = db.pending()?.unwrap();
        assert_eq!(snap, pages[3]["snapshot_id"]);
        assert_eq!(position.epoch, m["new_epoch_id"]);
        assert_eq!(position.cursor, pages[3]["next_cursor"]);
        assert!(db.p1_resume_rebuild("wrong", &pages[4]).is_err());
        assert!(db.p1_resume_rebuild(&position.cursor, &pages[1]).is_err());
        assert!(db.p1_delta(&pages[5]).is_err());
        let mut broken = pages[4].clone();
        broken["snapshot_counts"]["messages"] = json!(99);
        assert!(db.p1_resume_rebuild(&position.cursor, &broken).is_err());
        assert_eq!(db.pending()?.unwrap().1, position);
        assert_eq!(
            db.committed()?.unwrap().cursor,
            m["old_cursor_before_rotation"]
        );
        assert_eq!(db.get("cards", "2")?.unwrap()["status"], "pending");
        db.p1_resume_rebuild(&position.cursor, &pages[4])?;
        assert!(db.p1_resume_rebuild(&position.cursor, &pages[4]).is_err());
        assert_eq!(
            db.committed()?.unwrap().cursor,
            m["post_rotate_resume_cursor"]
        );
    }
    let mut db = Archive::open(&path)?;
    db.p1_delta(&pages[5])?;
    assert!(db.p1_delta(&pages[5]).is_err());
    db.p1_delta(&pages[6])?;
    assert_eq!(db.committed()?.unwrap().cursor, m["final_cursor"]);
    assert_eq!(
        ids(&db, "messages", "message_id")?,
        json!(["msg_rec_001", "msg_rec_002", "msg_rec_004", "msg_rec_005"])
    );
    assert_eq!(db.timeline("", "", 50, 0)?.len(), 5);
    // Deleted msg_rec_003 was the sole media reference. The shared document
    // remains attached to both msg_rec_001 and msg_rec_005 and counts once.
    assert_eq!(
        db.p1_attachment_refs()?,
        std::collections::BTreeSet::from([("drive_file_id".to_owned(), "FILE_REC_001".to_owned())])
    );
    for id in ["msg_rec_001", "msg_rec_005"] {
        assert_eq!(
            db.get("messages", id)?.unwrap()["attachment_refs"][0]["source_ref"],
            "FILE_REC_001"
        );
    }
    assert!(db.get("messages", "msg_rec_003")?.is_none());
    Ok(())
}

#[test]
fn discarded_rotation_cannot_be_resumed_without_fresh_validation() -> Result<()> {
    let mut db = Archive::open(":memory:")?;
    let first = fixture("01_pre_rotate_snapshot_page1.json");
    db.p1_snapshot(None, &first)?;
    db.p1_snapshot(
        first["next_cursor"].as_str(),
        &fixture("02_pre_rotate_snapshot_page2.json"),
    )?;
    let before = db.committed()?;
    let first = fixture("04_post_rotate_snapshot_page1.json");
    let error = fixture("03_error_410_epoch_changed.json");
    db.p1_rebuild(410, &error, None, &first)?;
    let cursor = db.pending()?.unwrap().1.cursor;
    db.discard_partial()?;
    let last = fixture("05_post_rotate_snapshot_page2.json");
    assert!(db.p1_resume_rebuild(&cursor, &last).is_err());
    assert_eq!(db.committed()?, before);
    assert!(db.pending()?.is_none());
    db.p1_rebuild(410, &error, None, &first)?;
    db.p1_resume_rebuild(&cursor, &last)?;
    assert_eq!(db.committed()?.unwrap().seq, 13);
    Ok(())
}

#[test]
fn actual_epoch_rotation_recovers_unlogged_change_and_resumes_delta() -> Result<()> {
    let path = temp_db()?;
    let m = fixture("manifest.json");
    let stable = &m["stable_identifiers"];
    let steps = m["replay_order"].as_array().unwrap();
    assert_eq!(steps.len(), 7);
    let mut rotation = None;
    for (index, step) in steps.iter().enumerate() {
        let mut db = Archive::open(&path)?;
        assert_eq!(step["step"], index + 1);
        let page = fixture(step["file"].as_str().unwrap());
        let cursor = step["request"]["query"]["cursor"].as_str();
        let before = db.committed()?;
        if step["http_status"] == 410 {
            assert_eq!(index, 2);
            assert_eq!(page["error"]["code"], step["expected_error_code"]);
            assert_eq!(
                recovery(410, page["error"]["code"].as_str().unwrap()),
                Recovery::ReconcileEpoch
            );
            assert_eq!(page["cursor_epoch_id"], m["old_epoch_id"]);
            assert_eq!(page["current_epoch_id"], m["new_epoch_id"]);
            assert_eq!(cursor, Some(before.as_ref().unwrap().cursor.as_str()));
            assert!(db.p1_delta(&page).is_err());
            assert_eq!(db.committed()?, before);
            rotation = Some(page);
            continue;
        }
        assert_eq!(step["http_status"], 200);
        match index {
            0 | 1 => db.p1_snapshot(cursor, &page)?,
            3 | 4 => {
                assert!(db.p1_snapshot(cursor, &page).is_err());
                db.p1_rebuild(410, rotation.as_ref().unwrap(), cursor, &page)?;
            }
            5 | 6 => {
                assert_eq!(cursor, page["after_cursor"].as_str());
                db.p1_delta(&page)?;
                if index == 6 {
                    assert_eq!(page["events"], json!([]));
                    assert_eq!(db.committed()?, before);
                }
            }
            _ => panic!("unexpected step"),
        }
        assert_eq!(
            counts(&path, db.pending()?.is_some())?,
            step["expected_counts"]
        );
        if index == 0 {
            assert!(db.timeline("", "", 50, 0)?.is_empty());
            continue;
        }
        let card = db.get("cards", "2")?.unwrap();
        let current = db.committed()?.unwrap();
        if index < 4 {
            assert_eq!(current.cursor, m["old_cursor_before_rotation"]);
            assert_eq!(card["status"], "pending");
            check_history(&db, stable, "message_ids_pre_rotate")?;
        } else {
            assert_eq!(card["status"], "ignored");
            assert_eq!(card["actioned_source"], "legacy_rollback_window");
            assert_eq!(current.epoch, m["new_epoch_id"]);
            if index == 4 {
                assert_eq!(current.cursor, m["post_rotate_resume_cursor"]);
                check_history(&db, stable, "message_ids_post_rotate_snapshot")?;
            } else {
                assert_eq!(current.cursor, m["final_cursor"]);
                assert_eq!(current.seq, m["final_seq"]);
                check_history(&db, stable, "message_ids_final")?;
            }
        }
    }
    let db = Archive::open(&path)?;
    assert!(db.pending()?.is_none());
    let cards = m["final_cards_state"].as_object().unwrap();
    assert_eq!(cards.len(), 4);
    for (id, expected) in cards {
        assert_eq!(expected.as_object().unwrap().len(), 23);
        assert_eq!(db.get("cards", id)?.as_ref(), Some(expected));
    }
    let mut conversations = db
        .all("messages")?
        .iter()
        .map(|r| r["conversation_id"].as_str().unwrap().to_owned())
        .collect::<Vec<_>>();
    conversations.sort();
    conversations.dedup();
    assert_eq!(json!(conversations), stable["conversation_ids"]);
    assert_eq!(db.p1_attachment_refs()?.len(), 2);
    assert_eq!(
        db.timeline("", "", 50, 0)?
            .iter()
            .filter(|r| r.key == "messages/msg_rec_005")
            .count(),
        1
    );
    let versions = db.history("cards")?;
    assert!(versions
        .iter()
        .any(|(epoch, c)| epoch == &m["old_epoch_id"] && c["id"] == 2 && c["status"] == "pending"));
    Ok(())
}

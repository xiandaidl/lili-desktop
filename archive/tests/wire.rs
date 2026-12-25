//! Unmodified FastAPI response bodies from the isolated P1 v1.1 service.
use anyhow::Result;
use rusqlite::{params, Connection};
use serde_json::{json, Value as V};
use shanhe_archive::{
    p1::{recovery, Recovery::*},
    Archive,
};
use std::path::Path;

#[path = "wire/recovery.rs"]
mod recovery_run;

fn fixture(name: &str) -> V {
    read_fixture("tests/wire-v1.1", name)
}

fn read_fixture(folder: &str, name: &str) -> V {
    assert_eq!(
        Path::new(name).file_name().and_then(|s| s.to_str()),
        Some(name)
    );
    let file = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join(folder)
        .join(name);
    serde_json::from_slice(&std::fs::read(file).unwrap()).unwrap()
}

// Independent SQL checks include the staging area before a snapshot has been published.
fn counts(path: &Path, stage: bool) -> Result<V> {
    let db = Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let mut result = json!({"cards_by_status":{"ignored":0,"replied":0,"todo":0,"pending":0}});
    for kind in [
        "cards",
        "messages",
        "todos",
        "reply_logs",
        "audit_logs",
        "category_corrections",
    ] {
        let n: i64 = db.query_row(
            "SELECT count(*) FROM records WHERE stage=? AND kind=?",
            params![stage, kind],
            |r| r.get(0),
        )?;
        result[kind] = json!(n);
    }
    let mut query=db.prepare("SELECT json_extract(body,'$.status'),count(*) FROM records WHERE stage=? AND kind='cards' GROUP BY 1")?;
    for row in query.query_map([stage], |r| {
        Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?))
    })? {
        let (status, n) = row?;
        result["cards_by_status"][status] = json!(n);
    }
    let mut refs = std::collections::HashSet::new();
    let mut query = db.prepare("SELECT body FROM records WHERE stage=? AND kind='messages'")?;
    for body in query.query_map([stage], |r| r.get::<_, String>(0))? {
        let message: V = serde_json::from_str(&body?)?;
        for item in message["attachment_refs"].as_array().unwrap() {
            refs.insert((item["source_type"].clone(), item["source_ref"].clone()));
        }
    }
    result["distinct_attachment_refs"] = json!(refs.len());
    Ok(result)
}

fn replay(manifest: &V, route: &str) -> Result<Archive> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../out/archive-checks");
    std::fs::create_dir_all(&dir)?;
    let time = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)?
        .as_nanos();
    let path = dir.join(format!("wire-{route}-{time}.sqlite"));
    for step in manifest[route].as_array().unwrap() {
        let mut db = Archive::open(&path)?;
        let page = fixture(step["file"].as_str().unwrap());
        assert_eq!(step["http_status"], 200);
        let cursor = step["request"]["query"]["cursor"].as_str();
        assert_eq!(page["epoch_id"], manifest["epoch_id"]);
        if page["mode"] == "snapshot" {
            db.p1_snapshot(cursor, &page)?;
        } else {
            assert_eq!(cursor, page["after_cursor"].as_str());
            let before = db.committed()?;
            db.p1_delta(&page)?;
            match page["next_seq"].as_i64().unwrap() {
                23 => {
                    let last = page["events"].as_array().unwrap().last().unwrap();
                    assert_eq!(last["event_type"], "message.created");
                    assert_eq!(db.get("messages", "msg_wire_006")?.unwrap()["card_id"], 5);
                    assert_eq!(db.get("cards", "5")?.unwrap()["triage_mode"], "pending");
                    assert!(db.p1_delta(&page).is_err());
                }
                24 if page["events"] == json!([]) => assert_eq!(db.committed()?, before),
                24 => {
                    assert_eq!(page["events"][0]["event_type"], "card.upserted");
                    assert_eq!(db.get("cards", "5")?.unwrap()["triage_mode"], "mock");
                }
                _ => panic!("unexpected boundary"),
            }
        }
        let staged = db.pending()?.is_some();
        assert_eq!(
            counts(&path, staged)?,
            step["expected_cumulative_counts"],
            "{} {}",
            route,
            step["step"]
        );
        if staged {
            assert!(db.committed()?.is_none() && db.timeline("", "", 50, 0)?.is_empty());
        } else {
            assert_eq!(
                db.p1_attachment_refs()?.len(),
                step["expected_cumulative_counts"]["distinct_attachment_refs"]
            );
        }
    }
    let db = Archive::open(path)?;
    assert!(db.pending()?.is_none());
    assert_eq!(db.committed()?.unwrap().cursor, manifest["terminal_cursor"]);
    let cards = manifest["final_cards_state"].as_object().unwrap();
    assert_eq!(cards.len(), 5);
    for (id, card) in cards {
        assert_eq!(card.as_object().unwrap().len(), 23);
        assert_eq!(db.get("cards", id)?.as_ref(), Some(card));
    }
    Ok(db)
}

#[test]
fn raw_pages_match_manifest_after_each_restart_and_converge() -> Result<()> {
    let manifest = fixture("manifest.json");
    let a = replay(&manifest, "path_a_replay_order")?;
    let b = replay(&manifest, "path_b_crosscheck_snapshot_order")?;
    assert_eq!(a.committed()?, b.committed()?);
    for kind in [
        "cards",
        "messages",
        "todos",
        "reply_logs",
        "category_corrections",
        "audit_logs",
        "attachments",
    ] {
        assert_eq!(a.all(kind)?, b.all(kind)?, "{kind}");
    }
    assert_eq!(a.p1_attachment_refs()?, b.p1_attachment_refs()?);
    assert_eq!(a.p1_attachment_refs()?.len(), 3);
    assert!(a.all("attachments")?.is_empty());
    let rows = a.timeline("", "", 50, 0)?;
    assert_eq!(rows.len(), 8);
    for origin in ["reply_sent", "reply_failed", "self_direct"] {
        assert_eq!(rows.iter().filter(|r| r.origin == origin).count(), 1);
    }
    assert!(rows
        .iter()
        .any(|r| r.origin == "reply_failed" && r.person == "示例资料共享群"));
    assert_eq!(
        rows.iter()
            .filter(|r| r.key == "messages/msg_wire_006")
            .count(),
        1
    );
    Ok(())
}

#[test]
fn actual_410_bodies_select_recovery_without_mutating_committed_data() -> Result<()> {
    let mut db = Archive::open(":memory:")?;
    let a = fixture("06_crosscheck_snapshot_page1.json");
    let b = fixture("07_crosscheck_snapshot_page2.json");
    db.p1_snapshot(None, &a)?;
    db.p1_snapshot(a["next_cursor"].as_str(), &b)?;
    let before = db.committed()?;
    let manifest = fixture("manifest.json");
    for case in manifest["isolated_error_responses"].as_array().unwrap() {
        let body = fixture(case["file"].as_str().unwrap());
        let code = body["error"]["code"].as_str().unwrap();
        assert_eq!(case["expected_error_code"], code);
        assert_eq!(case["http_status"], 410);
        assert!(body["rebuild_required"] == true && body["error"]["retryable"] == false);
        assert!(db.p1_delta(&body).is_err());
        match code {
            "SNAPSHOT_EXPIRED" => {
                assert_eq!(recovery(410, code), RestartSnapshot);
                db.p1_snapshot(None, &a)?;
                db.discard_partial()?;
                assert!(db.p1_snapshot(a["next_cursor"].as_str(), &b).is_err());
                db.p1_snapshot(None, &a)?;
                db.p1_snapshot(a["next_cursor"].as_str(), &b)?;
            }
            "CURSOR_AHEAD" | "EPOCH_CHANGED" => {
                assert_eq!(recovery(410, code), ReconcileEpoch);
                // The package has no snapshot after rotation. Old pages must never replace history.
                assert!(db.p1_rebuild(410, &body, None, &a).is_err());
            }
            _ => panic!("unexpected error code"),
        }
        assert!(db.pending()?.is_none());
        assert_eq!(db.committed()?, before);
        assert_eq!(db.timeline("", "", 50, 0)?.len(), 8);
    }
    Ok(())
}

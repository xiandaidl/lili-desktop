//! The JSON files are verbatim v1.1 handoff fixtures. Server-shaped variants are built in memory.
use serde_json::{json, Value as V};
use shanhe_archive::Archive;
use std::path::Path;

fn fixture(name: &str) -> V {
    assert_eq!(
        Path::new(name).file_name().and_then(|s| s.to_str()),
        Some(name)
    );
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/p1-v1.1")
        .join(name);
    serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap()
}

#[test]
fn six_steps_survive_reopen_and_match_manifest() -> anyhow::Result<()> {
    let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("../out/archive-checks");
    std::fs::create_dir_all(&folder)?;
    let time = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)?
        .as_nanos();
    let path = folder.join(format!("p1-v11-{time}.sqlite"));
    let manifest = fixture("manifest.json");
    let mut steps = manifest["baseline_replay_order"]
        .as_array()
        .unwrap()
        .clone();
    steps.extend_from_slice(manifest["extended_replay_order"].as_array().unwrap());
    assert_eq!(steps.len(), 6);
    for (index, step) in steps.iter().enumerate() {
        let mut db = Archive::open(&path)?;
        let page = fixture(step["file"].as_str().unwrap());
        assert_eq!(step["step"], index + 1);
        match index {
            0 => {
                db.p1_snapshot(None, &page)?;
                assert!(db.committed()?.is_none());
                assert!(db.all("cards")?.is_empty());
            }
            1 => db.p1_snapshot(Some(&db.pending()?.unwrap().1.cursor), &page)?,
            _ => db.p1_delta(&page)?,
        }
        let expected = &step["expected_cumulative_counts"];
        let conn = rusqlite::Connection::open(&path)?;
        let stage = index == 0;
        for (key, value) in expected.as_object().unwrap() {
            if key == "cards_by_status" {
                for (status, n) in value.as_object().unwrap() {
                    let count:i64=conn.query_row("SELECT count(*) FROM records WHERE stage=? AND kind='cards' AND json_extract(body,'$.status')=?",rusqlite::params![stage,status],|r|r.get(0))?;
                    assert_eq!(count, n.as_i64().unwrap(), "step {} {status}", index + 1);
                }
            } else {
                let kind = if key == "distinct_attachments" {
                    "attachments"
                } else {
                    key
                };
                let count: i64 = conn.query_row(
                    "SELECT count(*) FROM records WHERE stage=? AND kind=?",
                    rusqlite::params![stage, kind],
                    |r| r.get(0),
                )?;
                assert_eq!(count, value.as_i64().unwrap(), "step {} {key}", index + 1);
            }
        }
        if index == 2 || index == 5 {
            let key = if index == 2 {
                "expected_cards_after_baseline"
            } else {
                "expected_cards_after_extended"
            };
            let cards = manifest[key].as_object().unwrap();
            assert_eq!(cards.len(), 5);
            for (id, card) in cards {
                assert_eq!(card.as_object().unwrap().len(), 23);
                assert_eq!(db.get("cards", id)?.as_ref(), Some(card), "{key} {id}");
            }
        }
    }
    let db = Archive::open(&path)?;
    assert_eq!(db.committed()?.unwrap().seq, 22);
    let rows = db.timeline("2026-12-23", "", 50, 0)?;
    assert_eq!(rows.len(), 10);
    assert!(rows.iter().all(|r| r.card_status == "ignored"));
    assert_eq!(
        rows.iter().filter(|r| r.origin == "reply_failed").count(),
        1
    );
    Ok(())
}

// Reproduce the four reported differences without modifying the handoff files.
fn server_shape() -> [V; 4] {
    let mut a = fixture("01_snapshot_page1.json");
    let mut b = fixture("02_snapshot_page2.json");
    let mut delta = fixture("03_delta_baseline_seq11_14.json");
    let mut cards = std::collections::HashMap::new();
    for page in [&mut a, &mut b] {
        for item in page["items"].as_array_mut().unwrap() {
            cards.insert(item["card"]["id"].as_i64().unwrap(), item["card"].clone());
            item.as_object_mut().unwrap().remove("attachments");
            for m in item["messages"].as_array_mut().unwrap() {
                m.as_object_mut().unwrap().remove("attachment_ids");
            }
        }
    }
    let counts = b["snapshot_counts"].as_object_mut().unwrap();
    let n = counts.remove("distinct_attachments").unwrap();
    counts.insert("distinct_attachment_refs".into(), n);
    for event in delta["events"].as_array_mut().unwrap() {
        let id = event["card_id"].as_i64().unwrap();
        let p = &mut event["payload"];
        p.as_object_mut().unwrap().remove("attachments");
        if id == 1005 {
            p["message"] = p["messages"][0].clone();
            p.as_object_mut().unwrap().remove("messages");
        }
        if let Some(m) = p.get_mut("message") {
            m.as_object_mut().unwrap().remove("attachment_ids");
        }
        let card = cards.entry(id).or_insert_with(|| json!({}));
        card.as_object_mut()
            .unwrap()
            .extend(p["card_patch"].as_object().unwrap().clone());
        assert_eq!(card.as_object().unwrap().len(), 23);
        p["card_patch"] = card.clone();
    }
    let first = &mut delta["events"][3];
    let mut final_card = first["payload"]["card_patch"].clone();
    first["event_type"] = json!("message.created");
    first["payload"]["card_patch"]["status"] = json!("pending");
    first["payload"]["card_patch"]["actioned_at"] = V::Null;
    final_card["change_seq"] = json!(15);
    delta["server_max_seq"] = json!(15);
    delta["has_more"] = json!(true);
    let next = json!({"api_version":"1","mode":"delta","epoch_id":delta["epoch_id"],
        "after_cursor":delta["next_cursor"],"after_seq":14,"next_seq":15,"server_max_seq":15,
        "next_cursor":"ep_demo_0001:15","has_more":false,"events":[
            {"seq":15,"event_type":"card.upserted","card_id":1005,
             "payload":{"reason":"auto_self_sent","card_patch":final_card}}]});
    [a, b, delta, next]
}

#[test]
fn reference_only_and_split_creation() -> anyhow::Result<()> {
    let [a, b, delta, next] = server_shape();
    let mut db = Archive::open(":memory:")?;
    db.p1_snapshot(None, &a)?;
    db.p1_snapshot(a["next_cursor"].as_str(), &b)?;
    db.p1_delta(&delta)?;
    assert_eq!(db.get("cards", "1005")?.unwrap()["status"], "pending");
    assert_eq!(db.get("messages", "msg_ex_007")?.unwrap()["card_id"], 1005);
    assert!(db.p1_delta(&delta).is_err());
    db.p1_delta(&next)?;
    let mut expected = fixture("manifest.json")["expected_cards_after_baseline"].clone();
    expected["1005"]["change_seq"] = json!(15);
    for (id, card) in expected.as_object().unwrap() {
        assert_eq!(db.get("cards", id)?.as_ref(), Some(card));
    }
    assert!(db.all("attachments")?.is_empty());
    let messages = db.all("messages")?;
    assert_eq!(messages.len(), 7);
    let mut refs = std::collections::HashSet::new();
    for msg in &messages {
        for r in msg["attachment_refs"].as_array().unwrap() {
            refs.insert((&r["source_type"], &r["source_ref"]));
        }
    }
    assert_eq!(refs.len(), 4);
    Ok(())
}

#[test]
fn reference_mismatch_keeps_progress_and_exclusions() -> anyhow::Result<()> {
    let [a, mut b, _, _] = server_shape();
    let mut db = Archive::open(":memory:")?;
    let cursor = a["next_cursor"].as_str();
    db.p1_snapshot(None, &a)?;
    db.p1_snapshot(cursor, &b)?;
    db.p1_snapshot(None, &a)?;
    db.forget_message("msg_ex_003")?;
    let start = (db.committed()?, db.pending()?);
    let mut broken = b.clone();
    broken["snapshot_counts"]["distinct_attachment_refs"] = json!(4);
    assert!(db.p1_snapshot(cursor, &broken).is_err());
    broken = b.clone();
    broken["items"][1]["messages"][0]["attachment_refs"][0]["source_ref"] = V::Null;
    assert!(db.p1_snapshot(cursor, &broken).is_err());
    assert_eq!((db.committed()?, db.pending()?), start);
    b["items"][1]["messages"][0]["attachment_refs"][0]["file_name"] = json!("another-name.png");
    db.p1_snapshot(cursor, &b)?;
    assert!(db.pending()?.is_none());
    assert!(db.get("messages", "msg_ex_003")?.is_none());
    assert_eq!(db.all("messages")?.len(), 4);
    Ok(())
}

#[test]
fn bad_boundaries_and_invalid_parents_roll_back_whole_page() -> anyhow::Result<()> {
    let [a, b, delta, _] = server_shape();
    let mut db = Archive::open(":memory:")?;
    db.p1_snapshot(None, &a)?;
    db.p1_snapshot(a["next_cursor"].as_str(), &b)?;
    for key in ["after_seq", "next_seq", "server_max_seq"] {
        let mut bad = delta.clone();
        bad[key] = json!(9);
        assert!(db.p1_delta(&bad).is_err());
    }
    let mut bad = delta.clone();
    bad["events"][3]["payload"]["message"]["card_id"] = json!(1004);
    assert!(db.p1_delta(&bad).is_err());
    let mut bad = delta.clone();
    bad["events"][3]["payload"]["card_patch"]["conversation_id"] = V::Null;
    assert!(db.p1_delta(&bad).is_err());
    assert_eq!(db.committed()?.unwrap().seq, 10);
    assert_eq!(db.all("reply_logs")?.len(), 1);
    assert_eq!(db.all("messages")?.len(), 5);
    assert!(db.get("cards", "1005")?.is_none());
    db.p1_delta(&delta)?;
    Ok(())
}

#[test]
fn scenario_envelopes_are_not_sync_pages() -> anyhow::Result<()> {
    use shanhe_archive::p1::{recovery, Recovery::*};
    let concurrent = fixture("06_concurrent_snapshot_and_delta.json");
    let cursor = fixture("07_cursor_errors_and_db_recovery.json");
    let auth = fixture("08_auth_and_scope_errors.json");
    for (body, status, expected) in [
        (
            &concurrent["snapshot_expired_error_http_410"],
            410,
            RestartSnapshot,
        ),
        (&cursor["invalid_cursor_http_400"], 400, Inspect),
        (
            &cursor["cursor_expired_pruned_http_410"],
            410,
            RestartSnapshot,
        ),
        (
            &cursor["cursor_ahead_rollback_http_410"],
            410,
            ReconcileEpoch,
        ),
        (
            &cursor["epoch_changed_db_restored_http_410"],
            410,
            ReconcileEpoch,
        ),
        (&auth["token_expired_http_401"], 401, StopForAuthorization),
        (&auth["token_revoked_http_401"], 401, StopForAuthorization),
        (
            &auth["insufficient_scope_archive_calling_reply_http_403"],
            403,
            StopForAuthorization,
        ),
        (&auth["rate_limited_http_429"], 429, WaitForRetryAfter),
    ] {
        assert_eq!(
            recovery(status, body["error"]["code"].as_str().unwrap()),
            expected
        );
    }
    assert_eq!(
        auth["rate_limited_http_429"]["error"]["retry_after_seconds"],
        12
    );
    let mut db = Archive::open(":memory:")?;
    let first = fixture(concurrent["step_1_snapshot_page1_ref"].as_str().unwrap());
    let last = fixture(
        concurrent["step_3_snapshot_page2_frozen_ref"]
            .as_str()
            .unwrap(),
    );
    let delta = fixture(concurrent["step_4_resume_delta_ref"].as_str().unwrap());
    db.p1_snapshot(None, &first)?;
    db.discard_partial()?;
    assert!(db
        .p1_snapshot(first["next_cursor"].as_str(), &last)
        .is_err());
    db.p1_snapshot(None, &first)?;
    assert!(db.p1_delta(&delta).is_err());
    db.p1_snapshot(first["next_cursor"].as_str(), &last)?;
    db.p1_delta(&delta)?;
    for file in [
        "09_p2_attachments_preview.json",
        "10_p2_google_tasks_preview.json",
    ] {
        let p = fixture(file);
        assert!(p["stage"]
            .as_str()
            .unwrap()
            .ends_with("_PLANNED_NOT_IMPLEMENTED_IN_P1"));
        assert!(db.p1_delta(&p).is_err());
    }
    assert_eq!(db.committed()?.unwrap().seq, 14);
    Ok(())
}

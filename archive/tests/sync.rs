use serde_json::{json, Value as V};
use shanhe_archive::Archive;
use std::path::PathBuf;

mod fixtures;
use fixtures::examples;
fn load(a: &mut Archive) {
    let [first, last, _] = examples();
    a.snapshot(None, &first).unwrap();
    a.snapshot(first["next_cursor"].as_str(), &last).unwrap();
}
fn full() -> Archive {
    let mut a = Archive::open(":memory:").unwrap();
    load(&mut a);
    a
}
#[test]
fn disk_resume_after_close() {
    let folder = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../out/archive-checks");
    std::fs::create_dir_all(&folder).unwrap();
    let t = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let path = folder.join(format!("demo-{t}.sqlite"));
    let [first, last, d] = examples();
    {
        let mut a = Archive::open(&path).unwrap();
        a.snapshot(None, &first).unwrap();
        assert!(a.all("messages").unwrap().is_empty());
        assert!(a.committed().unwrap().is_none());
    }
    {
        let mut a = Archive::open(&path).unwrap();
        let (s, progress) = a.pending().unwrap().unwrap();
        assert_eq!(s, "test-snapshot");
        assert_eq!(progress.cursor, first["next_cursor"]);
        a.snapshot(Some(&progress.cursor), &last).unwrap();
        assert_eq!(a.all("messages").unwrap().len(), 5);
        assert!(a.pending().unwrap().is_none());
    }
    {
        let mut a = Archive::open(&path).unwrap();
        assert_eq!(a.committed().unwrap().unwrap().cursor, "seq:10");
        a.delta(&d).unwrap();
    }
    let a = Archive::open(&path).unwrap();
    assert_eq!(a.committed().unwrap().unwrap().cursor, "seq:14");
    assert_eq!(a.timeline("2026-12-23", "", 50, 0).unwrap().len(), 9);
    for (k, n) in [
        ("cards", 5),
        ("messages", 7),
        ("todos", 1),
        ("reply_logs", 2),
        ("category_corrections", 1),
        ("attachments", 4),
    ] {
        assert_eq!(a.all(k).unwrap().len(), n);
    }
    println!("Offline sample database: {}", path.display());
}
#[test]
fn mixed_or_inconsistent_snapshot_keeps_live_archive() {
    let mut a = full();
    let [first, last, d] = examples();
    a.snapshot(None, &first).unwrap();
    let token = first["next_cursor"].as_str();
    assert!(a.delta(&d).is_err());
    for key in ["snapshot_id", "epoch_id", "snapshot_seq"] {
        let mut bad = last.clone();
        bad[key] = json!("other");
        assert!(a.snapshot(token, &bad).is_err());
    }
    let mut bad = last.clone();
    bad["items"][1]["card"]["status"] = json!("replied");
    assert!(a.snapshot(token, &bad).is_err());
    bad = last.clone();
    bad["snapshot_counts"]["messages"] = json!(4);
    assert!(a.snapshot(token, &bad).is_err());
    assert_eq!(a.all("messages").unwrap().len(), 5);
    assert_eq!(a.committed().unwrap().unwrap().seq, 10);
    a.snapshot(token, &last).unwrap();
    a.delta(&d).unwrap();
    assert!(a.snapshot(None, &first).is_err());
}
#[test]
fn partial_page_failure_rolls_back_rows_and_progress() {
    let mut a = full();
    let [_, _, d] = examples();
    for bad in ["unhandled", "bad_seq", "wrong_parent", "missing_time"] {
        let mut p = d.clone();
        match bad {
            "unhandled" => p["events"][2]["event_type"] = json!("future.event"),
            "bad_seq" => p["events"][2]["seq"] = json!(11),
            "missing_time" => p["events"][1]["payload"]["message"]["create_time"] = V::Null,
            _ => p["events"][2]["payload"]["card_patch"]["id"] = json!(1002),
        }
        assert!(a.delta(&p).is_err());
        assert_eq!(a.all("reply_logs").unwrap().len(), 1);
        assert_eq!(a.all("messages").unwrap().len(), 5);
        assert_eq!(a.committed().unwrap().unwrap().seq, 10);
    }
    a.delta(&d).unwrap();
    assert!(a.delta(&d).is_err());
    assert_eq!(a.all("reply_logs").unwrap().len(), 2);
}
#[test]
fn deletion_survives_pending_snapshot_and_reimport() {
    let mut a = full();
    let [first, last, d] = examples();
    a.snapshot(None, &first).unwrap();
    a.forget_message("msg_ex_003").unwrap();
    a.snapshot(first["next_cursor"].as_str(), &last).unwrap();
    load(&mut a);
    a.delta(&d).unwrap();
    assert!(a.get("messages", "msg_ex_003").unwrap().is_none());
    assert_eq!(a.all("messages").unwrap().len(), 6);
    assert!(a.get("messages", "msg_ex_005").unwrap().is_some());
    assert!(a.get("attachments", "att_ex_001").unwrap().is_some());
}
#[test]
fn archive_all_origins_and_keep_independent_actions() {
    let mut a = full();
    a.delta(&examples()[2]).unwrap();
    let get = |kind, id| a.get(kind, id).unwrap().unwrap();
    assert_eq!(get("messages", "msg_ex_004")["origin_kind"], "self_direct");
    assert_eq!(
        get("messages", "msg_ex_007")["origin_kind"],
        "self_refetched_card_unlinked"
    );
    assert_eq!(get("cards", "1002")["status"], "ignored");
    assert_eq!(get("cards", "1001")["change_seq"], 11);
    assert_eq!(get("todos", "501")["card_id"], 1001);
    assert_eq!(get("reply_logs", "301")["card_id"], 1001);
    assert_eq!(get("cards", "1004")["category_code"], "schedule_notice");
    assert_eq!(get("cards", "1004")["needs_refresh"], true);
    assert_eq!(get("cards", "1004")["change_seq"], 13);
}
#[test]
fn changed_epoch_or_missing_ids_cannot_replace_history() {
    let mut a = full();
    let [mut first, _, mut d] = examples();
    for v in [V::Null, json!("rebuilt")] {
        first["epoch_id"] = v.clone();
        d["epoch_id"] = v;
        assert!(a.snapshot(None, &first).is_err());
        assert!(a.delta(&d).is_err());
    }
    assert_eq!(a.committed().unwrap().unwrap().seq, 10);
}
#[test]
fn empty_poll_and_expired_cursor() {
    let mut a = full();
    let mut p = examples()[2].clone();
    p["events"] = json!([]);
    p["next_cursor"] = p["after_cursor"].clone();
    a.delta(&p).unwrap();
    p["cursor_expired"] = json!(true);
    assert!(a.delta(&p).is_err());
    assert_eq!(a.committed().unwrap().unwrap().seq, 10);
}

#[test]
fn timeline_keeps_ignored_messages_and_excludes_drafts() {
    let mut a = full();
    a.delta(&examples()[2]).unwrap();
    let rows = a.timeline("2026-12-23", "", 50, 0).unwrap();
    assert_eq!(rows.len(), 9);
    assert!(rows.windows(2).all(|w| w[0].at <= w[1].at));
    assert_eq!(
        a.timeline("", "历史参考", 10, 0).unwrap()[0].card_status,
        "ignored"
    );
    assert_eq!(a.timeline("", "封面页", 10, 0).unwrap().len(), 2);
    assert!(a.timeline("", "下周二前回复", 10, 0).unwrap().is_empty());
    assert_eq!(a.timeline("", "周明", 10, 0).unwrap().len(), 3);
    assert_eq!(a.timeline("", "", 3, 3).unwrap()[0].key, rows[3].key);
    a.forget_message("msg_ex_003").unwrap();
    assert!(a.timeline("", "历史参考", 10, 0).unwrap().is_empty());
}

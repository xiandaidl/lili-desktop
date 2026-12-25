//! Synthetic regression cases reconstructed from the status report.
//! These are not the server's v1.1 fixture files or proof of wire compatibility.
mod fixtures;
use serde_json::{json, Value};
use shanhe_archive::{
    p1::{recovery, Recovery::*},
    Archive,
};

fn delta(from: u32, to: u32, events: Value, more: bool) -> Value {
    json!({"api_version":"1","mode":"delta","epoch_id":"ep_demo_0001",
        "after_cursor":format!("ep_demo_0001:{from}"),"next_cursor":format!("ep_demo_0001:{to}"),
        "events":events,"has_more":more})
}
fn pages() -> [Value; 6] {
    let [mut first, mut last, mut base] = fixtures::examples();
    for p in [&mut first, &mut last, &mut base] {
        p["epoch_id"] = json!("ep_demo_0001");
    }
    first["items"][0]["reply_logs"][0]["actor"] = json!("desktop_interactive_01");
    first["audit_logs"] = json!([{"id":1},{"id":2},{"id":3}]);
    last["snapshot_counts"]["audit_logs"] = json!(3);
    last["resume_delta_cursor"] = json!("ep_demo_0001:10");
    base["after_cursor"] = last["resume_delta_cursor"].clone();
    base["next_cursor"] = json!("ep_demo_0001:14");
    for event in base["events"].as_array_mut().unwrap() {
        let seq = event["seq"].clone();
        let id = event["card_id"].clone();
        let p = &mut event["payload"];
        if seq == 11 {
            *p = json!({"reply_log":p.clone()});
        }
        if seq == 12 {
            p["card_patch"] =
                json!({"message_count":2,"last_message_at":"2026-12-23T10:05:00+08:00"});
        }
        p["card_patch"]["id"] = id;
        p["card_patch"]["change_seq"] = seq;
    }
    let status = |seq: u32, id: u32| {
        json!({"seq":seq,"event_type":"card.status_changed","card_id":id,
        "payload":{"card_patch":{"id":id,"change_seq":seq,"status":"ignored"}}})
    };
    let audit = |seq: u32, id: u32, cards: Vec<u32>| {
        json!({"seq":seq,"event_type":"audit.recorded",
        "payload":{"audit_log":{"id":id,"card_ids":cards}}})
    };
    let todo = |seq: u32, s: &str| {
        json!({"seq":seq,"event_type":"todo.upserted","card_id":1002,
        "payload":{"todo":{"id":502,"card_id":1002,"sync_status":s},
        "card_patch":{"id":1002,"status":"todo","change_seq":seq}}})
    };
    let a = delta(
        14,
        18,
        json!([
            status(15, 1004),
            audit(16, 4, vec![1004]),
            todo(17, "retry_wait"),
            todo(18, "synced")
        ]),
        true,
    );
    let failed = json!({"seq":19,"event_type":"reply_log.created","card_id":1004,
        "payload":{"reply_log":{"id":303,"card_id":1004,"content":"虚构失败回复","target_ref":"周明",
          "created_at":"2026-12-23T10:25:00+08:00","status":"failed"},
          "card_patch":{"id":1004,"change_seq":19,"draft_reply":null}}});
    let b = delta(
        18,
        22,
        json!([
            failed,
            status(20, 1001),
            status(21, 1002),
            audit(22, 5, vec![1001, 1002])
        ]),
        false,
    );
    [first, last, base, a, b, delta(22, 22, json!([]), false)]
}
fn staged() -> (Archive, Value) {
    let [first, last, ..] = pages();
    let mut db = Archive::open(":memory:").unwrap();
    db.p1_snapshot(None, &first).unwrap();
    (db, last)
}
fn full() -> Archive {
    let (mut db, last) = staged();
    db.p1_snapshot(Some(&db.pending().unwrap().unwrap().1.cursor), &last)
        .unwrap();
    db
}
fn counts(db: &Archive) -> [usize; 7] {
    [
        "cards",
        "messages",
        "todos",
        "reply_logs",
        "category_corrections",
        "audit_logs",
        "attachments",
    ]
    .map(|k| db.all(k).unwrap().len())
}
#[test]
fn six_steps_and_failed_reply() {
    let mut db = full();
    let [_, _, base, a, b, empty] = pages();
    assert_eq!(counts(&db), [4, 5, 1, 1, 0, 3, 3]);
    db.p1_delta(&base).unwrap();
    assert_eq!(counts(&db), [5, 7, 1, 2, 1, 3, 4]);
    let card = db.get("cards", "1004").unwrap().unwrap();
    assert_eq!(card["message_count"], 2);
    assert_eq!(card["change_seq"], 13);
    assert_eq!(card["last_message_at"], "2026-12-23T10:05:00+08:00");
    db.p1_delta(&a).unwrap();
    assert_eq!(counts(&db), [5, 7, 2, 2, 1, 4, 4]);
    assert_eq!(
        db.get("todos", "502").unwrap().unwrap()["sync_status"],
        "synced"
    );
    db.p1_delta(&b).unwrap();
    db.p1_delta(&empty).unwrap();
    assert_eq!(db.committed().unwrap().unwrap().seq, 22);
    assert_eq!(counts(&db), [5, 7, 2, 3, 1, 5, 4]);
    for (id, n) in [("1001", 20), ("1002", 21), ("1004", 19)] {
        let card = db.get("cards", id).unwrap().unwrap();
        assert_eq!(card["status"], "ignored");
        assert_eq!(card["change_seq"], n);
    }
    let c = db.get("cards", "1004").unwrap().unwrap();
    assert_eq!(c["category_code"], "schedule_notice");
    assert_eq!(c.get("draft_reply"), Some(&Value::Null));
    assert_eq!(
        db.timeline("", "虚构失败回复", 10, 0).unwrap()[0].origin,
        "reply_failed"
    );
    assert_eq!(db.all("audit_logs").unwrap().len(), 5);
}
#[test]
fn bad_snapshot_keeps_staging() {
    let (mut db, mut last) = staged();
    let next = db.pending().unwrap().unwrap().1.cursor;
    last["resume_delta_cursor"] = json!("ep_previous:10");
    assert!(db.p1_snapshot(Some(&next), &last).is_err());
    last["resume_delta_cursor"] = json!("ep_demo_0001:10");
    last["snapshot_counts"]["audit_logs"] = json!(4);
    assert!(db.p1_snapshot(Some(&next), &last).is_err());
    assert!(db.committed().unwrap().is_none());
    assert_eq!(db.pending().unwrap().unwrap().1.cursor, next);
}
#[test]
fn invalid_pages_never_advance() {
    let mut db = full();
    for case in 0..5 {
        let mut bad = pages()[2].clone();
        match case {
            0 => bad["next_cursor"] = json!("ep_demo_0001:15"),
            1 => bad["events"][1]["payload"]["card_patch"]["change_seq"] = json!(13),
            2 => bad["events"][1]["payload"]["card_patch"]["last_message_at"] = Value::Null,
            3 => bad["events"][0]["payload"]["card_patch"] = Value::Null,
            _ => bad["events"][3]["payload"]["card_patch"]["status"] = json!("other"),
        }
        assert!(db.p1_delta(&bad).is_err());
        assert_eq!(db.committed().unwrap().unwrap().seq, 10);
        assert_eq!(counts(&db), [4, 5, 1, 1, 0, 3, 3]);
    }
}
#[test]
fn errors_have_distinct_recovery_paths() {
    assert_eq!(recovery(410, "SNAPSHOT_EXPIRED"), RestartSnapshot);
    assert_eq!(recovery(410, "CURSOR_EXPIRED"), RestartSnapshot);
    assert_eq!(recovery(410, "CURSOR_AHEAD"), ReconcileEpoch);
    assert_eq!(recovery(410, "EPOCH_CHANGED"), ReconcileEpoch);
    assert_eq!(recovery(403, "INSUFFICIENT_SCOPE"), StopForAuthorization);
    assert_eq!(recovery(401, "TOKEN_REVOKED"), StopForAuthorization);
    assert_eq!(recovery(429, "RATE_LIMITED"), WaitForRetryAfter);
    assert_eq!(recovery(400, "INVALID_CURSOR"), Inspect);
}

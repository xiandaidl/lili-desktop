use crate::{Archive, Origin, Result, KINDS, V};
use serde_json::json;

fn db() -> Result<Archive> {
    let db = Archive::open(":memory:")?;
    db.0.execute(
        "INSERT INTO progress VALUES('live','demo','demo:0',0,NULL)",
        [],
    )?;
    Ok(db)
}
fn card(id: i64, n: i64) -> V {
    json!({"id":id,"change_seq":n,"conversation_id":"group","profile_id":"A","org_name":"甲",
           "message_count":1,"status":"pending","last_message_at":"2026-12-20T12:00:00+08:00"})
}
fn message(id: i64) -> V {
    json!({"message_id":"first","card_id":id,"conversation_id":"group","org_name":"甲","profile_id":"A",
       "is_self":true,"create_time":"2026-12-20T12:00:00+08:00","text_content":"最初"})
}
fn event(n: i64, kind: &str, p: V) -> V {
    json!({"seq":n,"card_id":p["card_patch"]["id"],"event_type":kind,"payload":p})
}
fn delta(start: i64, events: Vec<V>) -> V {
    json!({"epoch_id":"demo","api_version":"1","mode":"delta","has_more":false,"after_cursor":format!("demo:{start}"),
        "next_cursor":format!("demo:{}", start+events.len() as i64),"events":events})
}
fn initial() -> V {
    delta(
        0,
        vec![event(
            1,
            "message.created",
            json!({"message":message(1),"card_patch":card(1,1)}),
        )],
    )
}

fn blank_source(mut row: V) -> V {
    row["profile_id"] = json!("  ");
    row["org_name"] = V::Null;
    row.as_object_mut().unwrap().remove("conversation_id");
    row
}

#[test]
fn source_survives_blank_delta_and_snapshot_then_rejects_other_owner() -> Result<()> {
    for snapshot in [false, true] {
        let mut db = db()?;
        db.p1_delta(&initial())?;
        let blank_card = blank_source(card(1, 2));
        let mut blank_msg = blank_source(message(1));
        blank_msg["text_content"] = json!("合法更新");
        if snapshot {
            db.p1_snapshot(None, &json!({
                "api_version":"1","mode":"snapshot","epoch_id":"demo","snapshot_id":"s",
                "snapshot_seq":2,"has_more":false,"resume_delta_cursor":"demo:2",
                "items":[{"card":blank_card,"messages":[blank_msg]}],
                "snapshot_counts":{"cards":1,"messages":1,"reply_logs":0,"todos":0,
                    "category_corrections":0,"audit_logs":0,"distinct_attachment_refs":0,
                    "cards_by_status":{"pending":1}}
            }))?;
        } else {
            db.p1_delta(&delta(1, vec![event(2, "card.upserted", json!({
                "card":blank_card,"card_patch":blank_card,"messages":[blank_msg]
            }))]))?;
        }
        let kept = db.get("messages", "first")?.unwrap();
        assert_eq!(kept["text_content"], "合法更新");
        for row in [kept.clone(), db.get("cards", "1")?.unwrap()] {
            assert_eq!(row["profile_id"], "A");
            assert_eq!(row["org_name"], "甲");
            assert_eq!(row["conversation_id"], "group");
        }
        for field in ["profile_id", "org_name", "conversation_id"] {
            let mut other = message(1);
            other[field] = json!("B");
            let invalid = delta(2, vec![
                event(3, "card.upserted", json!({"card_patch":card(2,3)})),
                event(4, "message.created", json!({"card_patch":card(1,4),"message":other})),
            ]);
            assert!(db.p1_delta(&invalid).is_err());
            assert_eq!(db.committed()?.unwrap().seq, 2);
            assert!(db.get("cards","2")?.is_none());
            assert_eq!(db.get("messages", "first")?.unwrap(), kept);
        }
    }
    Ok(())
}

#[test]
fn history_requires_existing_message_on_existing_card_and_rolls_back() -> Result<()> {
    let mut db = db()?;
    db.p1_delta(&initial())?;
    let mut second = message(2);
    second["message_id"] = json!("second");
    db.p1_delta(&delta(1, vec![event(2,"message.created",
        json!({"card_patch":card(2,2),"message":second}))]))?;
    for (id, mid) in [(1,"unseen"), (1,"second"), (9,"unseen")] {
        for bundled in [false, true] {
            let mut m = message(id);
            m["message_id"] = json!(mid);
            let mut p = json!({"card_patch":card(id,4),"messages":[m],"reason":"history_enriched"});
            if bundled {
                p["card"] = card(id,4);
            }
            let page = delta(2, vec![
                event(3, "card.upserted", json!({"card_patch":card(3,3)})),
                event(4, "card.upserted", p),
            ]);
            assert!(db.p1_delta(&page).is_err());
            assert_eq!(db.committed()?.unwrap().seq, 2);
            assert_eq!(db.all("cards")?.len(), 2);
            assert_eq!(db.all("messages")?.len(), 2);
            assert!(db.get("messages","unseen")?.is_none());
        }
    }
    Ok(())
}

#[test]
fn enrichment_preserves_ignored_and_does_not_restore_forgotten_messages() -> Result<()> {
    let mut db = db()?;
    db.p1_delta(&initial())?;
    let ignored = |n| {
        let mut c = card(1,n);
        c["status"] = json!("ignored");
        c
    };
    db.p1_delta(&delta(1, vec![event(2, "card.status_changed",
        json!({"card_patch":ignored(2)}))]))?;
    let mut m = message(1);
    m["text_content"] = json!("补全");
    let enrich = |n| event(n, "card.upserted",
        json!({"card_patch":ignored(n),"reason":"history_enriched","messages":[m]}));
    db.p1_delta(&delta(2, vec![enrich(3)]))?;
    assert_eq!(db.all("messages")?, vec![m.clone()]);
    assert_eq!(db.get("cards","1")?.unwrap()["status"], "ignored");
    db.forget_message("first")?;
    db.p1_delta(&delta(3, vec![enrich(4)]))?;
    assert!(db.all("messages")?.is_empty());
    assert_eq!(db.committed()?.unwrap().seq, 4);
    Ok(())
}
#[test]
fn enrichment_keeps_reply_and_message_identity() -> Result<()> {
    let mut db = db()?;
    db.p1_delta(&initial())?;
    let mut m = message(1);
    m["text_content"] = json!("补全后的原文");
    let r = json!({"content":"回复","created_at":"2026-12-20T12:01:00+08:00","card_id":1,"id":8,
        "status":"sent","send_status":"SUCCESS","reply_attempt_id":"ra_1234567890abcdef12345678"});
    let change = |n| {
        event(
            n,
            "card.upserted",
            json!({"card_patch":card(1,n),"messages":[m],"reason":"history_enriched"}),
        )
    };
    let reply = |n| {
        event(
            n,
            "reply_log.created",
            json!({"card_patch":card(1,n),"reply_log":r}),
        )
    };
    let page = delta(1, vec![reply(2), change(3), change(4), reply(5)]);
    db.p1_delta(&page)?;
    assert!(db.p1_delta(&page).is_err());
    assert_eq!(db.all("messages")?, vec![m]);
    assert_eq!(db.all("reply_logs")?, vec![r]);
    assert_eq!(
        db.recent_communications("", Origin::Mine, 10, 0)?[0].content,
        "补全后的原文"
    );
    assert_eq!(db.timeline("", "", 10, 0)?.len(), 2);
    assert_eq!(db.get("cards", "1")?.unwrap()["message_count"], 1);
    Ok(())
}
#[test]
fn ownership_conflicts_roll_back_whole_page_and_snapshot() -> Result<()> {
    let mut db = db()?;
    db.p1_delta(&initial())?;
    for key in [
        "profile_id",
        "org_name",
        "conversation_id",
        "card_id",
        "status",
        "message_count",
        "missing",
    ] {
        let id = if key == "card_id" { 2 } else { 1 };
        let mut c = card(id, 3);
        let mut m = message(id);
        match key {
            "card_id" | "missing" => {}
            "status" => c[key] = json!("ignored"),
            "message_count" => c[key] = json!(2),
            _ => m[key] = json!("other"),
        }
        let mut payload = json!({"card_patch":c,"messages":[m],"reason":"history_enriched"});
        if key == "missing" {
            payload["messages"] = V::Null;
        }
        let page = delta(
            1,
            vec![
                event(2, "card.upserted", json!({"card_patch":card(3,2)})),
                event(3, "card.upserted", payload),
            ],
        );
        assert!(db.p1_delta(&page).is_err(), "{key}");
        assert!(db.get("cards", "3")?.is_none());
    }
    let page = json!({"api_version":"1","mode":"snapshot","epoch_id":"demo","snapshot_id":"s","snapshot_seq":2,"has_more":false,
        "resume_delta_cursor":"demo:2","items":[{"card":card(2,2),"messages":[message(2)]}],
        "snapshot_counts":{"cards":1,"messages":1,"reply_logs":0,"todos":0,"category_corrections":0,
            "audit_logs":0,"distinct_attachment_refs":0,"cards_by_status":{"pending":1}}});
    assert!(db
        .p1_snapshot(None, &page)
        .unwrap_err()
        .to_string()
        .contains("moved"));
    assert_eq!(db.committed()?.unwrap().seq, 1);
    assert_eq!(db.all("messages")?, vec![message(1)]);
    Ok(())
}

#[test]
fn legacy_mixed_card_retains_raw_but_never_joins_foreign_context() -> Result<()> {
    let mut db = db()?;
    db.p1_delta(&initial())?;
    let mut other = message(1);
    other["message_id"] = json!("foreign");
    other["profile_id"] = json!("other");
    other["text_content"] = json!("另一身份");
    let mut c = card(1, 2);
    c["message_count"] = json!(2);
    db.p1_delta(&delta(
        1,
        vec![event(
            2,
            "message.created",
            json!({"message":other,"card_patch":c}),
        )],
    ))?;
    let lines = db.conversation_page("", 20, 0)?;
    assert_eq!(lines.len(), 2);
    assert!(lines
        .iter()
        .all(|l| l.before.is_none() && l.after.is_none()));
    let isolated = lines
        .iter()
        .find(|l| l.hit.item.content == "另一身份")
        .unwrap();
    assert!(!isolated.reliable && isolated.hit.item.card_status.is_empty());
    assert_eq!(db.get("messages", "foreign")?, Some(other));
    Ok(())
}

#[test]
#[ignore = "requires the optional synthetic RT-032 handoff from group 05"]
fn rt032_wire() -> Result<()> {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../out/rt-032-wire");
    let load = |name: &str| -> Result<V> {
        assert_eq!(std::path::Path::new(name).file_name().unwrap(), name);
        Ok(serde_json::from_slice(&std::fs::read(dir.join(name))?)?)
    };
    let manifest = load("manifest.json")?;
    assert_eq!(manifest["synthetic"], true);
    let snapshot = |kind: &str| -> Result<Archive> {
        let mut db = Archive::open(":memory:")?;
        for f in manifest[kind].as_array().unwrap() {
            let page = load(f.as_str().unwrap())?;
            let pos = db.pending()?.map(|(_, p)| p.cursor);
            db.p1_snapshot(pos.as_deref(), &page)?;
        }
        Ok(db)
    };
    let mut db = snapshot("snapshot_files")?;
    for f in manifest["delta_files"].as_array().unwrap() {
        let page = load(f.as_str().unwrap())?;
        db.p1_delta(&page)?;
        assert!(db.p1_delta(&page).is_err());
    }
    let other = snapshot("final_snapshot_files")?;
    assert_eq!(db.committed()?, other.committed()?);
    for kind in KINDS {
        assert_eq!(db.all(kind)?, other.all(kind)?, "{kind}");
    }
    let rows = db.conversation_page("", 20, 0)?;
    assert_eq!(rows.len(), 8);
    assert_eq!(db.all("cards")?.len(), 4);
    assert_eq!(db.get("cards", "1")?.unwrap()["status"], "ignored");
    assert_eq!(
        db.get("messages", "live-1")?.unwrap()["text_content"],
        manifest["expected"]["enriched_text"]
    );
    assert_eq!(
        db.recent_communications("", Origin::Mine, 10, 0)?[0].key,
        "messages/own"
    );
    for row in rows {
        for (line, _) in row.before.iter().chain(row.after.iter()) {
            assert_eq!(row.hit.org, line.org);
            let profile = |key: &str| {
                db.get("messages", key.strip_prefix("messages/").unwrap())
                    .unwrap()
                    .unwrap()["profile_id"]
                    .clone()
            };
            assert_eq!(profile(&row.hit.item.key), profile(&line.item.key));
        }
    }
    Ok(())
}

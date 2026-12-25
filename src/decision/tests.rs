use super::*;
#[test]
fn category_and_explicit_low_priority_fixture() {
    let rows: Vec<Value> = serde_json::from_str(include_str!("category-wire.json")).unwrap();
    assert_eq!(rows.len(), 19);
    let response = |name: &str| {
        let row = rows.iter().find(|r| r["case"] == name).unwrap();
        (
            row["status"].as_u64().unwrap() as u32,
            row["response"].clone(),
        )
    };
    let (_, snap) = response("snapshot");
    let card = |n: usize| {
        let item = &snap["items"][n - 1];
        let mut c = item["card"].clone();
        c["_verified"] = json!(true);
        c["_epoch"] = snap["epoch_id"].clone();
        c["_message_ids"] = json!(item["messages"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| &v["message_id"])
            .collect::<Vec<_>>());
        c
    };
    let tmp = Store::new();
    let mut mock = Mock::default();
    let change = Action::Category("todo_request".into());
    let p = response("category_before");
    assert!(Action::Category("self_sent".into())
        .payload(&card(1), &p.1)
        .is_err());
    let mut old = p.1.clone();
    old.as_object_mut().unwrap().remove("category_options");
    assert!(change.payload(&card(1), &old).is_err());
    assert!(Action::IgnoreLow.payload(&card(1), &old).is_err());
    mock.queue.extend([Some(p), Some(response("category"))]);
    assert!(matches!(
        decide(&mut mock, &tmp.0, &card(1), &change),
        Ok(Outcome::Submitted(_))
    ));
    assert_eq!(
        mock.calls[1].1.as_ref().unwrap().1["category_code"],
        "todo_request"
    );
    for case in ["category_replay", "category_lookup"] {
        assert!(success(&response(case), 1, "category").is_some())
    }
    for case in ["key_conflict", "changed"] {
        assert!(success(&response(case), 1, "category").is_none())
    }
    assert!(Action::IgnoreLow
        .payload(&card(1), &response("category_after").1)
        .is_err());
    for n in 2..=5 {
        let before = response(&format!("low_before_{n}"));
        let post = response(&format!("low_{n}"));
        mock.queue.push_back(Some(before));
        if n <= 3 {
            if n == 2 {
                mock.queue.push_back(None)
            }
            mock.queue.push_back(Some(if n == 2 {
                response("low_lookup_2")
            } else {
                post
            }));
            assert!(matches!(
                decide(&mut mock, &tmp.0, &card(n), &Action::IgnoreLow),
                Ok(Outcome::Submitted(_))
            ));
            assert!(success(
                &response(&format!("low_lookup_{n}")),
                n as u64,
                "ignore-low"
            )
            .is_some());
        } else {
            assert_eq!(post.0, 409);
            assert!(decide(&mut mock, &tmp.0, &card(n), &Action::IgnoreLow).is_err());
        }
    }
    let posts: Vec<_> = mock
        .calls
        .iter()
        .filter(|(_, b)| b.is_some())
        .map(|(p, _)| p.as_str())
        .collect();
    assert_eq!(
        posts,
        [
            "/api/v1/cards/1/decisions/category",
            "/api/v1/cards/2/decisions/ignore-low",
            "/api/v1/cards/3/decisions/ignore-low"
        ]
    );
    assert_eq!(response("delta").1["events"].as_array().unwrap().len(), 6);
}
use std::{collections::VecDeque, path::PathBuf};
struct Store(PathBuf);
impl Store {
    fn new() -> Self {
        Self(std::env::temp_dir().join(format!(
            "shanhe-decision-{:032x}",
            windows::core::GUID::new().unwrap().to_u128()
        )))
    }
}
impl Drop for Store {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
#[derive(Default)]
struct Mock {
    queue: VecDeque<Option<Response>>,
    calls: Vec<(String, Option<(String, Value)>)>,
}
impl Service for Mock {
    fn call(&mut self, path: &str, body: Option<(&str, &Value)>) -> Option<Response> {
        self.calls.push((
            path.to_string(),
            body.map(|(k, b)| (k.to_string(), b.clone())),
        ));
        self.queue.pop_front().expect("unexpected request")
    }
}
fn data() -> (Value, Value) {
    let c = json!({"id":8,"status":"pending","_epoch":"ep_trial","conversation_id":"cid","conversation_type":"direct","profile_id":"acct","org_name":"A","conversation_title":"张老师","updated_at":"2026-12-24T12:02:00+08:00","message_count":2,"_message_ids":["first","last"],"_verified":true,"_sender":"张老师","_sender_id":"synthetic","_sender_message_id":"last"});
    let p = json!({"api_version":"1","ok":true,"card_id":8,"epoch_id":"ep_trial","conversation_id":"cid","conversation_type":"direct","profile_id":"acct","org_name":"A","conversation_title":"张老师","updated_at":"2026-12-24T12:02:00+08:00","status":"pending","version":"v2","message_count":2,"message_ids":["last","first"],"can_reply":true,"can_ignore":true,"can_todo":true,"reply_target":{"type":"dm","name":"张老师","message_id":"last"}});
    (c, p)
}
fn done(action: &str) -> Value {
    let status = match action {
        "reply" => "replied",
        "todo" => "todo",
        _ => "ignored",
    };
    json!({"api_version":"1","ok":true,"card_id":8,"action":action,"operation_state":"succeeded","status":status,"reply_attempt_id":"ra_test","todo_id":3,"deduplicated":false})
}
#[test]
fn one_post_to_expected_endpoint_per_confirmation() {
    let (card, p) = data();
    let dir = Store::new();
    for a in [
        Action::Reply("正文".into()),
        Action::Ignore,
        Action::Todo("标题".into()),
    ] {
        let mut client = Mock::default();
        client
            .queue
            .extend([Some((200, p.clone())), Some((200, done(a.name())))]);
        assert!(matches!(
            decide(&mut client, &dir.0, &card, &a),
            Ok(Outcome::Submitted(_))
        ));
        assert_eq!(client.calls.len(), 2);
        assert_eq!(
            client.calls[0],
            ("/api/v1/cards/8/preflight".to_string(), None)
        );
        assert_eq!(
            client.calls[1].0,
            format!("/api/v1/cards/8/decisions/{}", a.name())
        );
        let (key, body) = client.calls[1].1.as_ref().unwrap();
        assert!(key.len() >= 16 && isolation::valid_id(key));
        assert_eq!(body["expected_version"], "v2");
        assert_eq!(body["expected_updated_at"], p["updated_at"]);
        assert!(body.get("target").is_none());
        match a {
            Action::Reply(_) => assert_eq!(body["content"], "正文"),
            Action::Todo(_) => assert_eq!(body["title"], "标题"),
            _ => assert_eq!(body.as_object().unwrap().len(), 2),
        }
    }
}
#[test]
fn no_post_when_card_changed_or_target_is_unsafe() {
    let (c, p) = data();
    let dir = Store::new();
    let a = Action::Reply("收到".into());
    for (key, val) in [
        ("profile_id", json!("another")),
        ("epoch_id", json!("other")),
        ("status", json!("ignored")),
        ("message_ids", json!(["last", "other"])),
        ("can_reply", json!(false)),
        (
            "reply_target",
            json!({"type":"dm","name":"张老师","message_id":"first"}),
        ),
        ("block_reason", json!("UNSAFE_CARD")),
    ] {
        let mut bad = p.clone();
        bad[key] = val;
        let mut client = Mock::default();
        client.queue.push_back(Some((200, bad)));
        assert!(decide(&mut client, &dir.0, &c, &a).is_err());
        assert_eq!(client.calls.len(), 1);
    }
    let mut bot = c.clone();
    bot["conversation_title"] = json!("OA 审批助手");
    assert!(recipient(&bot).is_none() && a.validate(&bot).is_err());
    assert!(Action::Ignore.validate(&bot).is_ok());
    assert!(Action::Todo("标题".into()).validate(&bot).is_ok());
    bot["_verified"] = json!(false);
    assert!(Action::Ignore.validate(&bot).is_err());
    assert!(Action::Reply(" ".into()).validate(&c).is_err());
    assert!(Action::Todo("字".repeat(201)).validate(&c).is_err());
}
#[test]
fn pending_publish_never_overwrites_or_exposes_partial_json() {
    let dir = Store::new();
    fs::create_dir_all(&dir.0).unwrap();
    let path = dir.0.join("8.json");
    let marker =
        json!({"epoch":"ep_trial","action":"ignore","key":"desk-11111111111111111111111111111111"});
    let orphan = dir.0.join("8.aborted.tmp");
    fs::write(&orphan, b"{").unwrap();
    assert!(pending::read(&path).unwrap().is_none());
    pending::save(&path, &marker).unwrap();
    assert!(pending::save(&path, &json!({"different":true})).is_err());
    assert_eq!(pending::read(&path).unwrap(), Some(marker));
    assert_eq!(fs::read_dir(&dir.0).unwrap().count(), 2);
    assert_eq!(fs::read(&orphan).unwrap(), b"{");
}

#[test]
fn damaged_decision_is_quarantined_and_blocks_future_posts() {
    for damaged in ["", "{", r#"{"epoch":"ep_trial","action":"ignore"}"#] {
        let dir = Store::new();
        fs::create_dir_all(&dir.0).unwrap();
        let path = dir.0.join("8.json");
        fs::write(&path, damaged).unwrap();
        let (c, _) = data();
        let mut client = Mock::default();
        for action in [Action::Ignore, Action::Todo("不得重发".into())] {
            assert!(decide(&mut client, &dir.0, &c, &action)
                .unwrap_err()
                .contains("损坏"));
        }
        assert!(client.calls.is_empty());
        assert!(!path.exists());
        assert_eq!(
            fs::read_to_string(path.with_extension("damaged")).unwrap(),
            damaged
        );
        assert!(pending::save(&path, &json!({})).is_err());
        assert!(!path.exists());
    }
}

#[test]
fn lost_response_then_restart_only_queries_original_key() {
    let (c, p) = data();
    let dir = Store::new();
    let mut client = Mock::default();
    let a = Action::Reply("绝不保存的文本".into());
    client
        .queue
        .extend([Some((200, p)), None, Some((404, Value::Null))]);
    assert!(decide(&mut client, &dir.0, &c, &a).is_err());
    let key = &client.calls[1].1.as_ref().unwrap().0;
    let op = format!("/api/v1/cards/8/decisions/operations/{key}");
    assert_eq!(client.calls[2].0, op);
    let stored = fs::read_to_string(dir.0.join("8.json")).unwrap();
    assert!(!stored.contains("绝不保存") && !stored.contains("张老师"));
    let mut next = Mock::default();
    next.queue.extend([
        Some((202, json!({"operation_state":"unknown"}))),
        Some((200, done("reply"))),
    ]);
    assert!(decide(&mut next, &dir.0, &c, &Action::Ignore).is_err());
    let mut later = c.clone();
    later["_message_ids"] = json!(["first", "last", "new"]);
    later["message_count"] = json!(3);
    assert!(matches!(decide(&mut next, &dir.0, &later, &Action::Ignore),
        Ok(Outcome::Recovered(msg)) if msg.contains("本次未提交") && msg.contains("回复已发送")));
    assert!(next
        .calls
        .iter()
        .all(|(path, post)| post.is_none() && path == &op));
    assert!(!dir.0.join("8.json").exists());
}
#[test]
fn old_epoch_only_checks_the_original_operation_and_never_submits_the_new_card() {
    let (mut c, p) = data();
    let dir = Store::new();
    let mut before = Mock::default();
    before.queue.extend([Some((200, p)), None, None]);
    assert!(decide(&mut before, &dir.0, &c, &Action::Ignore).is_err());
    let original = &before.calls[2];
    c["_epoch"] = json!("ep_new");
    c["conversation_id"] = json!("unrelated");
    c["_message_ids"] = json!(["other", "new"]);
    let mut after = Mock::default();
    after
        .queue
        .extend([Some((404, Value::Null)), Some((200, done("ignore")))]);
    let action = Action::Todo("新待办".into());
    assert!(decide(&mut after, &dir.0, &c, &action)
        .unwrap_err()
        .contains("旧卡片"));
    assert!(dir.0.join("8.json").exists());
    assert!(matches!(decide(&mut after, &dir.0, &c, &action),
        Ok(Outcome::Recovered(msg)) if msg.contains("旧归档") && msg.contains("当前卡片未提交")));
    assert_eq!(after.calls.len(), 2);
    assert!(after
        .calls
        .iter()
        .all(|call| call == original && call.1.is_none()));
    assert!(!dir.0.join("8.json").exists());
}
#[test]
fn group_and_malformed_or_mismatched_responses() {
    let (mut c, mut p) = data();
    let a = Action::Reply("消息".into());
    c["conversation_type"] = json!("group");
    p["conversation_type"] = json!("group");
    assert!(a.payload(&c, &p).is_err());
    p["reply_target"] = json!({"type":"group","name":"张老师"});
    assert!(a.payload(&c, &p).is_ok());
    assert!(success(&(200, done("reply")), 7, "reply").is_none());
    assert!(success(&(200, done("todo")), 8, "reply").is_none());
    assert!(success(&(200, json!({"ok":true})), 8, "ignore").is_none());
    assert!(success(&(202, done("reply")), 8, "reply").is_none());
}

// Synthetic TestClient responses exported by 05. No login or network.
#[test]
fn decisions_against_cloud_fixtures() {
    let wire: std::collections::HashMap<String, Response> =
        serde_json::from_str(include_str!("fixtures.json")).unwrap();
    let snapshot = &wire["p1"].1;
    let card = |id: u64| {
        let item = snapshot["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|v| v["card"]["id"] == id)
            .unwrap();
        let mut c = item["card"].clone();
        let messages = item["messages"].as_array().unwrap();
        c["_epoch"] = snapshot["epoch_id"].clone();
        c["_verified"] = json!(true);
        c["_message_ids"] = json!(messages
            .iter()
            .map(|m| &m["message_id"])
            .collect::<Vec<_>>());
        if let Some(m) = messages.iter().rev().find(|m| m["is_self"] == false) {
            c["_sender"] = m["sender"].clone();
            c["_sender_id"] = m["sender_id"].clone();
            c["_sender_message_id"] = m["message_id"].clone();
        }
        c
    };
    let tmp = Store::new();
    for (id, a) in [
        (1, Action::Reply("合成回复".into())),
        (2, Action::Todo("合成待办".into())),
        (3, Action::Ignore),
    ] {
        let name = a.name();
        let mut client = Mock::default();
        client.queue.extend([
            Some(wire[&format!("preflight_{name}")].clone()),
            Some(wire[name].clone()),
        ]);
        decide(&mut client, &tmp.0, &card(id), &a).unwrap();
        assert_eq!(client.calls.len(), 2);
        for kind in ["lookup", "replay"] {
            assert!(success(&wire[&format!("{name}_{kind}")], id, name).is_some());
        }
    }
    let oa = card(4);
    assert!(recipient(&oa).is_none());
    assert!(Action::Ignore.payload(&oa, &wire["oa"].1).is_ok());
    let mut client = Mock::default();
    client.queue.extend(
        ["group", "unknown", "unknown_lookup", "cross_client"].map(|k| Some(wire[k].clone())),
    );
    assert_eq!(
        decide(
            &mut client,
            &tmp.0,
            &card(6),
            &Action::Reply("合成超时".into())
        ),
        Err(UNKNOWN.into())
    );
    assert_eq!(
        decide(&mut client, &tmp.0, &card(6), &Action::Ignore),
        Err(UNKNOWN.into())
    );
    assert_eq!(client.calls.iter().filter(|c| c.1.is_some()).count(), 1);
}

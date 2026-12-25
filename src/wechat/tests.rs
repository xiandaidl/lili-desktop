use super::reader::{sync, Source};
use super::*;
use serde_json::{json, Value};
const T: i64 = 1_800_000_000;
fn mem() -> Result<Store> {
    Store::open(Path::new(":memory:"))
}
#[derive(Default)]
struct Fake {
    calls: Vec<String>,
    account: String,
    pages: usize,
    fail: bool,
    invalid: bool,
    duplicate: bool,
}
impl Source for Fake {
    fn identity(&self) -> Result<String> {
        Ok(format!("demo{}", self.account))
    }
    fn json(&mut self, args: &[&str]) -> Result<Value> {
        self.calls.push(args.join(" "));
        let meta = json!({"status":"ok","unknown_shards":[]});
        match args[0] {
            "sessions" => Ok(json!({"sessions":[
                {"username":"one","chat_type":"private","is_group":false,"timestamp":T},
                {"username":"two","chat_type":"private","is_group":false,"timestamp":T},
                {"username":"three","chat_type":"private","is_group":false,"timestamp":T},
                {"username":"missing","chat_type":"private","is_group":false,"timestamp":T},
                {"username":"gh_x","chat_type":"private","is_group":false,"timestamp":T},
                {"username":"g@chatroom","chat_type":"private","is_group":false,"timestamp":T},
                {"username":"a","chat_type":"group","is_group":true,"timestamp":T},
                {"username":"b","chat_type":"official_account","is_group":false,"timestamp":T},
                {"username":"c","chat_type":"folded","is_group":false,"timestamp":T},
                {"username":"d","chat_type":"private","is_group":true,"timestamp":T},
                {"username":"e","chat_type":"private","is_group":false,"timestamp":T-90}
            ],"meta":meta})),
            "contacts" => Ok(
                json!([{"username":"one","display":"示例甲"},{"username":"two","display":"示例乙"},{"username":"three","display":"小明"},{"username":"four","display":if self.duplicate{"示例甲"}else{"小雨"}},{"username":"gh_x","display":"公众号"},{"username":"g@chatroom","display":"群聊"},{"username":"a"},{"username":"b"}]),
            ),
            "history" => {
                ensure!(
                    ["one", "two", "three"].contains(&args[1]),
                    "读取了非个人会话"
                );
                self.pages += 1;
                let offset = args[9].parse::<usize>()?;
                if self.fail && offset > 0 {
                    anyhow::bail!("分页超时")
                }
                let mut rows = vec![
                    json!({"local_id":1,"timestamp":T-20,"content":"不应保留","sender":""}),
                    json!({"local_id":2,"timestamp":T,"content":"收到","sender":"me"}),
                    json!({"local_id":3,"timestamp":T,"content":"收到","sender":""}),
                ];
                if args[1] == "one" {
                    rows.extend((4..=105).map(
                        |id| json!({"local_id":id,"timestamp":T,"content":"同秒","sender":""}),
                    ));
                }
                let page: Vec<_> = rows.into_iter().skip(offset).take(100).collect();
                Ok(
                    json!({"username":args[1],"is_group":false,"chat_type":if self.invalid{"group"}else{"private"},"messages":page,"count":page.len(),"meta":meta}),
                )
            }
            _ => anyhow::bail!("非只读命令"),
        }
    }
}
#[test]
fn recorded_only_after_opt_in_ignores_non_contacts_groups_and_replays() -> Result<()> {
    let mut db = mem()?;
    let mut f = Fake::default();
    sync(&mut db, &mut f, T)?;
    assert!(f.calls.is_empty());
    db.enable_at(true, T - 20)?;
    sync(&mut db, &mut f, T)?;
    sync(&mut db, &mut f, T + 30)?;
    assert_eq!(f.pages, 8);
    assert_eq!(db.contacts()?.len(), 3);
    for c in db.contacts()? {
        let items = db.messages(&c.id)?;
        assert_eq!(items.len(), if c.name == "示例甲" { 104 } else { 2 });
        assert_eq!(c.work, c.name != "小明");
        assert_eq!(items.iter().filter(|m| m.mine).count(), 1);
        assert!(!items.iter().any(|m| m.text == "不应保留"));
    }
    assert_eq!(db.work_day(&local(T)?.0)?.len(), 106);
    Ok(())
}
#[test]
fn interrupted_page_and_identity_change_do_not_advance_cursor() -> Result<()> {
    let mut db = mem()?;
    let mut f = Fake {
        fail: true,
        ..Default::default()
    };
    db.enable_at(true, T - 20)?;
    assert!(sync(&mut db, &mut f, T).is_err());
    assert_eq!(
        db.conn
            .query_row("SELECT watermark FROM prefs", [], |r| r.get::<_, i64>(0))?,
        0
    );
    f.fail = false;
    sync(&mut db, &mut f, T + 1)?;
    f.account = "other".into();
    let n = f.calls.len();
    assert!(sync(&mut db, &mut f, T + 2).is_err());
    assert_eq!(f.calls.len(), n);
    assert_eq!(db.work_day(&local(T)?.0)?.len(), 106);
    Ok(())
}
#[test]
fn duplicate_names_need_manual_classification_and_mismatched_history_rejected() -> Result<()> {
    let mut db = mem()?;
    let mut f = Fake {
        invalid: true,
        duplicate: true,
        ..Default::default()
    };
    db.enable_at(true, T - 20)?;
    assert!(sync(&mut db, &mut f, T).is_err());
    assert!(db.contacts()?.is_empty());
    f.invalid = false;
    sync(&mut db, &mut f, T)?;
    assert_eq!(db.work_day(&local(T)?.0)?.len(), 2);
    let c = db
        .contacts()?
        .into_iter()
        .find(|c| c.name == "示例甲")
        .unwrap();
    db.follow_at(&c.id, false, T)?;
    f.calls.clear();
    sync(&mut db, &mut f, T + 2)?;
    assert!(!f.calls.iter().any(|a| a.starts_with("history one ")));
    Ok(())
}
#[test]
fn pause_blocks_inflight_renames_delayed_pages_and_restart() -> Result<()> {
    let file = std::env::temp_dir().join(format!(
        "shanhe-private-{}-{}.sqlite",
        std::process::id(),
        SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos()
    ));
    let mut db = Store::open(&file)?;
    db.enable_at(true, T - 1)?;
    db.bind("demo")?;
    let save = |db: &mut Store, t: i64, n: &str| {
        db.save(
            "demo",
            "peer",
            n,
            false,
            &[Incoming {
                ts: t,
                id: t,
                text: "模拟".into(),
                mine: true,
            }],
            t,
        )
    };
    save(&mut db, T, "初名")?;
    let c = db.contacts()?[0].id.clone();
    db.classify_at(&c, true, T + 2)?;
    save(&mut db, T + 1, "初名")?;
    save(&mut db, T + 3, "初名")?;
    db.follow_at(&c, false, T + 4)?;
    save(&mut db, T + 5, "改名")?;
    drop(db);
    let mut db = Store::open(&file)?;
    assert!(!db.contacts()?[0].followed);
    db.follow_at(&c, true, T + 6)?;
    save(&mut db, T + 5, "改名")?;
    save(&mut db, T + 6, "改名")?;
    save(&mut db, T + 7, "改名")?;
    db.enable_at(false, T + 8)?;
    save(&mut db, T + 9, "改名")?;
    db.enable_at(true, T + 10)?;
    save(&mut db, T + 9, "改名")?;
    db.classify_at(&c, false, T + 10)?;
    save(&mut db, T + 11, "改名")?;
    assert_eq!(db.contacts()?.len(), 1);
    assert_eq!(
        db.messages(&c)?.iter().map(|m| m.work).collect::<Vec<_>>(),
        [false, true, true, false, false]
    );
    drop(db);
    std::fs::remove_file(file)?;
    Ok(())
}

#[test]
fn default_names_stay_bound_across_rename_replay_and_manual_choices() -> Result<()> {
    struct Swap(Fake, bool);
    impl Source for Swap {
        fn identity(&self) -> Result<String> {
            self.0.identity()
        }
        fn json(&mut self, args: &[&str]) -> Result<Value> {
            let mut v = self.0.json(args)?;
            if args[0] == "contacts" {
                if self.1 {
                    v[0]["display"] = json!("已改名");
                    v[2]["display"] = json!("示例甲");
                } else {
                    v.as_array_mut().unwrap().remove(2);
                }
            }
            Ok(v)
        }
    }
    for legacy in [false, true] {
        let mut db = mem()?;
        db.enable_at(true, T - 20)?;
        let mut source = Swap(Fake::default(), false);
        sync(&mut db, &mut source, T)?;
        let first = db
            .contacts()?
            .into_iter()
            .find(|c| c.name == "示例甲")
            .unwrap();
        assert!(first.work);
        if legacy {
            // A previous version has only the historical message name.
            db.conn.execute("DELETE FROM work_defaults", [])?;
            db.conn
                .execute("UPDATE contacts SET name='已改名' WHERE peer='one'", [])?;
        }
        source.1 = true;
        sync(&mut db, &mut source, T + 1)?;
        let records = db.contacts()?;
        assert_eq!(records.iter().filter(|c| c.work).count(), 2);
        assert!(records
            .iter()
            .any(|c| c.id == first.id && c.work && c.name == "已改名"));
        assert!(records
            .iter()
            .any(|c| c.name == "示例甲" && !c.work && c.id != first.id));
        assert_eq!(db.work_day(&local(T)?.0)?.len(), 106);
        db.classify_at(&first.id, false, T + 2)?;
        sync(&mut db, &mut source, T + 3)?;
        assert!(
            !db.contacts()?
                .iter()
                .find(|c| c.id == first.id)
                .unwrap()
                .work
        );
        assert_eq!(db.work_day(&local(T)?.0)?.len(), 106);
    }
    Ok(())
}

#[test]
fn one_batch_or_none_even_if_the_last_contact_write_fails() -> Result<()> {
    let mut db = mem()?;
    db.enable_at(true, T - 20)?;
    let mut source = Fake {
        fail: true,
        ..Default::default()
    };
    assert!(sync(&mut db, &mut source, T).is_err());
    assert!(db.contacts()?.is_empty());
    assert!(db.work_day(&local(T)?.0)?.is_empty());
    source.fail = false;
    db.conn.execute_batch(
        "CREATE TRIGGER abort_last BEFORE INSERT ON contacts WHEN NEW.peer='three'
        BEGIN SELECT RAISE(ABORT,'fixture'); END;",
    )?;
    assert!(sync(&mut db, &mut source, T + 1).is_err());
    assert!(db.contacts()?.is_empty());
    assert_eq!(
        db.conn
            .query_row("SELECT watermark FROM prefs", [], |r| r.get::<_, i64>(0))?,
        0
    );
    assert_eq!(
        db.conn
            .query_row("SELECT count(*) FROM work_defaults", [], |r| r
                .get::<_, usize>(0))?,
        0
    );
    db.conn.execute_batch("DROP TRIGGER abort_last")?;
    sync(&mut db, &mut source, T + 2)?;
    sync(&mut db, &mut source, T + 3)?;
    assert_eq!(db.work_day(&local(T)?.0)?.len(), 106);
    assert_eq!(
        db.conn
            .query_row("SELECT watermark FROM prefs", [], |r| r.get::<_, i64>(0))?,
        T + 3
    );
    Ok(())
}

#[test]
fn bind_write_failure_retries_but_changed_identity_stops_without_erasing_history() -> Result<()> {
    let mut db = mem()?;
    db.enable_at(true, T - 20)?;
    let mut source = Fake::default();
    db.conn.execute_batch("PRAGMA query_only=ON")?;
    let error = sync(&mut db, &mut source, T).unwrap_err();
    assert!(error.downcast_ref::<reader::IdentityChanged>().is_none());
    assert!(db.enabled()? && source.calls.is_empty());
    db.conn.execute_batch("PRAGMA query_only=OFF")?;
    sync(&mut db, &mut source, T)?;
    let count = |db: &Store| {
        db.conn.query_row(
       "SELECT count(*) FROM messages m JOIN contacts c ON c.id=m.contact JOIN prefs p ON p.slot=1
        WHERE m.work=1 AND c.followed=1 AND (p.enabled=1 OR m.stamp<p.start)",[],|r|r.get::<_,usize>(0))
    };
    assert_eq!(count(&db)?, 106);
    source.account = "other".into();
    let error = sync(&mut db, &mut source, T + 10).unwrap_err();
    assert!(error.downcast_ref::<reader::IdentityChanged>().is_some());
    assert!(!db.enabled()?);
    let state = db
        .conn
        .query_row("SELECT account,start,watermark FROM prefs", [], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, i64>(2)?,
            ))
        })?;
    assert_eq!(state, ("demo".into(), T + 11, 0));
    assert_eq!(count(&db)?, 106);
    assert_eq!(db.work_day(&local(T)?.0)?.len(), 106);
    db.enable_at(true, T + 30)?;
    let peer = db
        .contacts()?
        .into_iter()
        .find(|c| c.name == "示例甲")
        .unwrap();
    db.save(
        "demo",
        "one",
        "示例甲",
        true,
        &[T + 10, T + 11, T + 30, T + 31].map(|ts| Incoming {
            ts,
            id: ts,
            text: "模拟".into(),
            mine: false,
        }),
        T + 31,
    )?;
    let times = db.messages(&peer.id)?;
    assert_eq!(times.len(), 105);
    assert!(times[0].work);
    assert_eq!(times.iter().filter(|m| m.text == "模拟").count(), 1);
    Ok(())
}

#[test]
fn stopped_contact_invalidates_a_previously_confirmed_submission() -> Result<()> {
    let mut db = mem()?;
    seed(&mut db)?;
    let contact = db.contacts()?.into_iter().find(|c| c.work).unwrap();
    let existing = db.messages(&contact.id)?.len();
    let old = summary_revision();
    db.follow(&contact.id, false)?;
    assert!(summary_submit_guard(old).is_err());
    db.follow(&contact.id, true)?;
    assert!(summary_submit_guard(old).is_err());
    assert_eq!(db.messages(&contact.id)?.len(), existing);
    Ok(())
}

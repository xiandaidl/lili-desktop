//! Round-trip the cloud team's synthetic P1 snapshot + actual deltas through
//! the same archive and reminder state machine that the desktop uses.
use super::*;
use anyhow::{ensure, Context, Result};
use serde_json::Value;
use shanhe_archive::Archive;
use std::path::{Path, PathBuf};

struct Scratch(PathBuf);
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}
fn pages(root: &Path, manifest: &Value, key: &str) -> Result<Vec<Value>> {
    let mut pages = vec![];
    for item in manifest[key].as_array().context("missing file list")? {
        let name = item.as_str().context("expected relative JSON file")?;
        ensure!(
            name.ends_with(".json")
                && name
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b))
        );
        pages.push(serde_json::from_slice(&std::fs::read(root.join(name))?)?);
    }
    ensure!(!pages.is_empty());
    Ok(pages)
}
fn load(db: &mut Archive, pages: &[Value]) -> Result<()> {
    let mut cursor = None;
    for page in pages {
        db.p1_snapshot(cursor, page)?;
        cursor = page["next_cursor"].as_str();
    }
    ensure!(db.committed()?.is_some() && db.pending()?.is_none());
    Ok(())
}
fn committed(db: &mut Connection) -> Result<Batch> {
    let count=db.query_row("SELECT count(*) FROM records WHERE kind='cards' AND stage=0 AND json_extract(body,'$.status')='pending'",[],|r|r.get::<_,usize>(0))?;
    snapshot(db, count, None).context("live pending set unreadable")
}
#[test]
fn p1_history_enrichment_and_reconnect() -> Result<()> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("archive/tests/rt-v1");
    let manifest: Value = serde_json::from_slice(&std::fs::read(root.join("manifest.json"))?)?;
    let temp = Scratch(std::env::temp_dir().join(format!(
        "shanhe-{:032x}.sqlite",
        windows::core::GUID::new().unwrap().to_u128()
    )));
    let mut db = Archive::open(&temp.0)?;
    let mut viewer = Connection::open(&temp.0)?;
    viewer.execute_batch("CREATE TABLE sandbox(k INTEGER PRIMARY KEY,client TEXT,origin TEXT)")?;
    viewer.execute(
        "INSERT INTO sandbox VALUES(1,?1,?2)",
        (CLIENT, isolation::PROD),
    )?;
    load(&mut db, &pages(&root, &manifest, "snapshot_files")?)?;
    assert_eq!(
        db.committed()?.unwrap().cursor,
        manifest["resume_delta_cursor"]
    );
    let mut history = History::default();
    assert_eq!(history.observe(committed(&mut viewer)?), 0);
    let mut enriched = 0;
    for page in pages(&root, &manifest, "delta_files")? {
        let before = committed(&mut viewer)?;
        let events = page["events"].as_array().context("events")?;
        let mut changed = vec![];
        for e in events {
            if e["payload"]["reason"] == "history_enriched" {
                for m in e["payload"]["messages"]
                    .as_array()
                    .context("complete messages")?
                {
                    let id = m["message_id"].as_str().context("stable message ID")?;
                    let prev = db
                        .get("messages", id)?
                        .context("enrichment requires existing message")?;
                    assert_eq!(prev["card_id"], m["card_id"]);
                    assert_ne!(prev["text_content"], m["text_content"]);
                    changed.push((id, m));
                }
            }
        }
        db.p1_delta(&page)?;
        drop(db);
        db = Archive::open(&temp.0)?;
        let after = committed(&mut viewer)?;
        // A page can contain a backfill AND several real arrivals. Only
        // the latter can add a new identifier to the reminder snapshot.
        let added: HashSet<_> = events
            .iter()
            .filter(|e| e["event_type"] == "message.created")
            .filter_map(|e| e["payload"]["message"]["message_id"].as_str())
            .collect();
        for (_, id) in after.messages.difference(&before.messages) {
            assert!(added.contains(id.as_ref()));
        }
        for (id, m) in changed {
            let stored = db
                .get("messages", id)?
                .context("enriched message missing")?;
            assert_eq!(stored["text_content"], m["text_content"]);
            enriched += 1;
        }
        if !events.is_empty() {
            assert!(db.p1_delta(&page).is_err());
            assert_eq!(committed(&mut viewer)?, after);
        }
        assert_eq!(history.observe(after.clone()), 0);
        let n = history.observe(after.clone());
        if before.ids == after.ids && before.messages == after.messages {
            assert_eq!(n, 0);
        }
        assert_eq!(history.observe(after), 0);
    }
    assert!(enriched > 0);
    let want = &manifest["expected"];
    let row = db
        .get("messages", want["enriched_message_id"].as_str().unwrap())?
        .unwrap();
    assert_eq!(row["text_content"], want["enriched_text"]);
    assert_eq!(row["sender_id"], want["enriched_sender_id"]);
    assert_eq!(
        db.get("messages", want["self_message_id"].as_str().unwrap())?
            .unwrap()["is_self"],
        true
    );
    assert_eq!(
        db.get("cards", &want["preserved_ignored_card"].to_string())?
            .unwrap()["status"],
        "ignored"
    );
    assert_eq!(db.committed()?.unwrap().cursor, manifest["next_cursor"]);
    assert_eq!(
        db.all("messages")?.len() as u64,
        manifest["final_snapshot_counts"]["messages"]
    );
    assert_eq!(
        db.all("cards")?.len() as u64,
        manifest["final_snapshot_counts"]["cards"]
    );
    let mut fresh = Archive::open(":memory:")?;
    load(
        &mut fresh,
        &pages(&root, &manifest, "final_snapshot_files")?,
    )?;
    assert_eq!(db.committed()?, fresh.committed()?);
    for kind in [
        "messages",
        "cards",
        "todos",
        "reply_logs",
        "audit_logs",
        "category_corrections",
    ] {
        let normalize = |a: &Archive| -> Result<Vec<String>> {
            let mut rows = a
                .all(kind)?
                .into_iter()
                .map(|v| v.to_string())
                .collect::<Vec<_>>();
            rows.sort();
            Ok(rows)
        };
        assert_eq!(normalize(&db)?, normalize(&fresh)?, "{kind}");
    }
    Ok(())
}

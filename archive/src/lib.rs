//! Single-account offline archive. P1 v1.1 envelope with v1.2 reply identities.
use anyhow::{bail, ensure, Context, Result};
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::Value as V;
use std::path::Path;

const KINDS: [&str; 7] = [
    "cards",
    "messages",
    "todos",
    "reply_logs",
    "category_corrections",
    "attachments",
    "audit_logs",
];

pub struct Archive(Connection);
mod attempts;
pub use attempts::diary_reference;
#[cfg(feature = "demo")]
pub mod demo;
mod history;
pub mod notes;
mod ownership;
pub mod p1;
pub mod tasks;
mod timeline;
pub use timeline::{ContextLine, Entry, Origin};
#[derive(Debug, PartialEq)]
pub struct Position {
    pub epoch: String,
    pub cursor: String,
    pub seq: i64,
}
fn text<'a>(v: &'a V, k: &str) -> Result<&'a str> {
    v[k].as_str()
        .filter(|s| !s.trim().is_empty())
        .with_context(|| format!("missing {k}"))
}
fn num(v: &V, k: &str) -> Result<i64> {
    v[k].as_i64()
        .filter(|n| *n >= 0)
        .with_context(|| format!("invalid {k}"))
}
fn array<'a>(v: &'a V, k: &str) -> Result<&'a [V]> {
    v[k].as_array()
        .map(Vec::as_slice)
        .with_context(|| format!("invalid {k}"))
}
fn position(db: &Connection, slot: &str) -> Result<Option<Position>> {
    Ok(db
        .query_row(
            "SELECT epoch,cursor,seq FROM progress WHERE slot=?",
            [slot],
            |r| {
                Ok(Position {
                    epoch: r.get(0)?,
                    cursor: r.get(1)?,
                    seq: r.get(2)?,
                })
            },
        )
        .optional()?)
}

impl Archive {
    /// A panel never needs a writer connection or the schema migration lock.
    pub fn reader(path: impl AsRef<Path>) -> Result<Self> {
        let db = Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        db.busy_timeout(std::time::Duration::from_millis(100))?;
        ensure!(
            db.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))? == 3,
            "uninitialized journal"
        );
        Ok(Self(db))
    }
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        let db = Connection::open(path)?;
        db.execute_batch("PRAGMA secure_delete=ON; BEGIN IMMEDIATE;")?;
        let version: i64 = db.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        ensure!(version <= 3, "unsupported schema");
        db.execute_batch(
            "CREATE TABLE IF NOT EXISTS progress(slot TEXT PRIMARY KEY,epoch TEXT NOT NULL,
            cursor TEXT NOT NULL,seq INTEGER NOT NULL,snapshot TEXT);
        CREATE TABLE IF NOT EXISTS records(
            stage INTEGER NOT NULL, kind TEXT NOT NULL, key TEXT NOT NULL,
            body TEXT, PRIMARY KEY(stage,kind,key)) WITHOUT ROWID;
        CREATE TABLE IF NOT EXISTS excluded(key TEXT PRIMARY KEY);
        ",
        )?;
        // Older v3 views shadowed every historical task with the same
        // remote ID, including tasks belonging to a different list.
        if version < 3 || db.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='view' AND name='diary_records' AND instr(sql,'google_tasklist_id')=0)",
            [],|r|r.get::<_,bool>(0))? {
            db.execute_batch("DROP VIEW IF EXISTS diary_records;")?;
        }
        db.execute_batch(include_str!("history.sql"))?;
        if version < 3 {
            attempts::migrate(&db)?;
            db.execute_batch("PRAGMA user_version=3;")?;
        }
        db.execute_batch("COMMIT;")?;
        Ok(Self(db))
    }
    pub fn committed(&self) -> Result<Option<Position>> {
        position(&self.0, "live")
    }
    pub fn pending(&self) -> Result<Option<(String, Position)>> {
        let Some(pos) = position(&self.0, "stage")? else {
            return Ok(None);
        };
        let id = self.0.query_row(
            "SELECT snapshot FROM progress WHERE slot='stage'",
            [],
            |r| r.get(0),
        )?;
        Ok(Some((id, pos)))
    }
    pub fn discard_partial(&mut self) -> Result<()> {
        let tx = self.0.transaction()?;
        tx.execute("DELETE FROM records WHERE stage=1", [])?;
        tx.execute("DELETE FROM progress WHERE slot='stage'", [])?;
        tx.commit()?;
        Ok(())
    }
    pub fn forget_message(&mut self, id: &str) -> Result<()> {
        let tx = self.0.transaction()?;
        ensure!(
            tx.execute(
                "DELETE FROM records WHERE stage<>1 AND kind='messages' AND key=?",
                [id]
            )? > 0,
            "missing message"
        );
        tx.execute("INSERT INTO excluded VALUES(?)", [id])?;
        // Retain the key for count reconciliation even during a full re-sync.
        tx.execute(
            "UPDATE records SET body=NULL WHERE stage=1 AND kind='messages' AND key=?",
            [id],
        )?;
        tx.commit()?;
        Ok(())
    }
    pub fn get(&self, kind: &str, id: &str) -> Result<Option<V>> {
        lookup(&self.0, kind, id)
    }
    pub fn all(&self, kind: &str) -> Result<Vec<V>> {
        let mut stmt = self
            .0
            .prepare("SELECT body FROM records WHERE stage=0 AND kind=? ORDER BY key")?;
        let result = stmt
            .query_map([kind], |row| row.get::<_, String>(0))?
            .map(|s| Ok(serde_json::from_str(&s?)?))
            .collect();
        result
    }
    /// 'after' is the exact opaque cursor that was used to request this page.
    pub fn snapshot(&mut self, after: Option<&str>, page: &V) -> Result<()> {
        self.store_snapshot(after, page, None)
    }
    fn store_snapshot(
        &mut self,
        after: Option<&str>,
        page: &V,
        expected_old_epoch: Option<&str>,
    ) -> Result<()> {
        ensure!(
            page["api_version"] == "1" && page["mode"] == "snapshot",
            "unexpected snapshot"
        );
        let epoch = text(page, "epoch_id")?;
        let id = text(page, "snapshot_id")?;
        let seq = num(page, "snapshot_seq")?;
        let more = page["has_more"].as_bool().context("missing pagination")?;
        let tx = self.0.transaction()?;
        let current = position(&tx, "live")?;
        if let Some(old) = expected_old_epoch {
            ensure!(
                current.as_ref().is_some_and(|live| live.epoch == old) && old != epoch,
                "stale epoch recovery"
            );
            history::check_new_epoch(&tx, epoch)?;
        } else if let Some(live) = current {
            ensure!(
                live.epoch == epoch && live.seq <= seq,
                "epoch changed or snapshot stale"
            );
        }
        if let Some(prev) = position(&tx, "stage")? {
            let current: String = tx.query_row(
                "SELECT snapshot FROM progress WHERE slot='stage'",
                [],
                |r| r.get(0),
            )?;
            ensure!(
                current == id
                    && prev.seq == seq
                    && prev.epoch == epoch
                    && after == Some(&prev.cursor),
                "mixed pages"
            );
        } else {
            ensure!(after.is_none(), "first page required");
        }
        for item in array(page, "items")? {
            ensure!(num(&item["card"], "change_seq")? <= seq, "future card");
            bundle(&tx, true, item)?;
        }
        if page.get("audit_logs").is_some() {
            for audit in array(page, "audit_logs")? {
                put(&tx, true, "audit_logs", audit)?;
            }
        }
        if more {
            let next = text(page, "next_cursor")?;
            ensure!(Some(next) != after, "cursor did not advance");
            tx.execute(
                "INSERT OR REPLACE INTO progress VALUES('stage',?,?,?,?)",
                params![epoch, next, seq, id],
            )?;
        } else {
            reconcile(&tx, &page["snapshot_counts"])?;
            let next = text(page, "resume_delta_cursor")?;
            if let Some(old) = expected_old_epoch {
                history::archive_current(&tx, old)?;
            }
            ownership::check_snapshot(&tx)?;
            attempts::check_snapshot(&tx)?;
            // Preserve local history absent from the server. Do not replace the archive wholesale.
            tx.execute(
                "INSERT OR REPLACE INTO records SELECT 0,kind,key,body FROM records
                        WHERE stage=1 AND body IS NOT NULL",
                [],
            )?;
            attempts::rebuild(&tx, 0)?;
            tx.execute("DELETE FROM records WHERE stage=1", [])?;
            tx.execute("DELETE FROM progress WHERE slot='stage'", [])?;
            tx.execute(
                "INSERT OR REPLACE INTO progress VALUES('live',?,?,?,NULL)",
                params![epoch, next, seq],
            )?;
        }
        tx.commit()?;
        Ok(())
    }
    pub fn delta(&mut self, page: &V) -> Result<()> {
        ensure!(
            page["api_version"] == "1"
                && page["mode"] == "delta"
                && page["cursor_expired"] != true
                && page["has_more"].is_boolean(),
            "invalid delta"
        );
        let tx = self.0.transaction()?;
        ensure!(position(&tx, "stage")?.is_none(), "snapshot incomplete");
        let prev = position(&tx, "live")?.context("snapshot required")?;
        ensure!(
            text(page, "epoch_id")? == prev.epoch && text(page, "after_cursor")? == prev.cursor,
            "stale page or new epoch"
        );
        let next = text(page, "next_cursor")?;
        let events = array(page, "events")?;
        ensure!(
            next != prev.cursor || (events.is_empty() && page["has_more"] == false),
            "cursor did not advance"
        );
        if next == prev.cursor {
            // Validated empty poll. Avoid rewriting the same progress row.
            return Ok(());
        }
        let mut seq = prev.seq;
        let mut legacy_replies = false;
        for e in events {
            let n = num(e, "seq")?;
            ensure!(n > seq, "event order violation");
            apply_event(&tx, e, n)?;
            let payload = &e["payload"];
            legacy_replies |= match e["event_type"].as_str() {
                Some("reply_log.created") => payload
                    .get("reply_log")
                    .unwrap_or(payload)
                    .get("reply_attempt_id")
                    .is_none(),
                Some("card.upserted") => payload["reply_logs"]
                    .as_array()
                    .is_some_and(|rows| rows.iter().any(|r| r.get("reply_attempt_id").is_none())),
                _ => false,
            };
            seq = n;
        }
        if legacy_replies {
            attempts::rebuild(&tx, 0)?;
        }
        tx.execute(
            "UPDATE progress SET cursor=?,seq=? WHERE slot='live'",
            params![next, seq],
        )?;
        tx.commit()?;
        Ok(())
    }
}

fn lookup(db: &Connection, kind: &str, key: &str) -> Result<Option<V>> {
    let value: Option<String> = db
        .query_row(
            "SELECT body FROM records WHERE stage=0 AND kind=? AND key=?",
            params![kind, key],
            |r| r.get(0),
        )
        .optional()?;
    Ok(value.map(|s| serde_json::from_str(&s)).transpose()?)
}
fn put(db: &Connection, stage: bool, kind: &str, v: &V) -> Result<()> {
    // Never advance a page past a row that the diary cannot display.
    match kind {
        "messages" => {
            text(v, "create_time")?;
            ensure!(v["text_content"].is_string(), "missing message text");
            if v.get("attachment_refs").is_some() {
                for reference in array(v, "attachment_refs")? {
                    let identity = (
                        text(reference, "source_type")?,
                        text(reference, "source_ref")?,
                    );
                    if stage {
                        // Count even excluded messages during reconciliation. NULL bodies
                        // never publish, and the keys disappear when the snapshot ends.
                        db.execute(
                            "INSERT OR IGNORE INTO records VALUES(1,'snapshot_ref',?,NULL)",
                            [serde_json::to_string(&identity)?],
                        )?;
                    }
                }
            }
        }
        "reply_logs" => {
            text(v, "created_at")?;
            ensure!(v["content"].is_string(), "missing reply content");
            attempts::explicit(v)?;
        }
        "cards" => {
            text(v, "status")?;
        }
        _ => {}
    }
    let key = match kind {
        "messages" => text(v, "message_id")?.to_owned(),
        "attachments" => text(v, "attachment_id")?.to_owned(),
        _ => num(v, "id")?.to_string(),
    };
    let excluded = kind == "messages"
        && db.query_row(
            "SELECT EXISTS(SELECT 1 FROM excluded WHERE key=?)",
            [&key],
            |r| r.get::<_, bool>(0),
        )?;
    if excluded && !stage {
        return Ok(());
    }
    if stage {
        let body = (!excluded).then(|| v.to_string());
        // Shared attachments may legitimately recur on two different pages.
        let inserted = db.execute(
            "INSERT OR IGNORE INTO records VALUES(1,?,?,?)",
            params![kind, key, body],
        )?;
        if inserted == 0 {
            let same: bool = db.query_row(
                "SELECT body IS ? FROM records WHERE stage=1 AND kind=? AND key=?",
                params![body, kind, key],
                |r| r.get(0),
            )?;
            ensure!(same, "conflicting snapshot rows");
        }
    } else {
        let merged = ownership::check_delta(db, kind, &key, v)?;
        let v = merged.as_ref().unwrap_or(v);
        if kind == "reply_logs" {
            attempts::index_delta(db, &key, v)?;
        }
        db.execute(
            "INSERT OR REPLACE INTO records VALUES(0,?,?,?)",
            params![kind, key, v.to_string()],
        )?;
    }
    Ok(())
}
fn bundle(db: &Connection, stage: bool, item: &V) -> Result<()> {
    let card = &item["card"];
    let id = num(card, "id")?;
    text(card, "status")?;
    put(db, stage, "cards", card)?;
    let mut seen = std::collections::HashMap::new();
    for kind in &KINDS[1..] {
        if item.get(*kind).is_none() {
            continue;
        }
        for v in array(item, kind)? {
            if !matches!(*kind, "attachments" | "audit_logs") {
                ensure!(num(v, "card_id")? == id, "wrong parent");
            }
            if *kind == "messages" {
                if let Some(previous) = seen.insert(text(v, "message_id")?, v) {
                    ensure!(previous == v, "conflicting messages in one bundle");
                    continue;
                }
            }
            put(db, stage, kind, v)?;
        }
    }
    Ok(())
}
fn reconcile(db: &Connection, expected: &V) -> Result<()> {
    let refs = expected.get("distinct_attachment_refs").is_some();
    if refs {
        let count: i64 = db.query_row(
            "SELECT COUNT(*) FROM records WHERE stage=1 AND kind='snapshot_ref'",
            [],
            |r| r.get(0),
        )?;
        ensure!(
            count == num(expected, "distinct_attachment_refs")?,
            "attachment reference count mismatch"
        );
    }
    for kind in KINDS {
        let count: i64 = db.query_row(
            "SELECT COUNT(*) FROM records WHERE stage=1 AND kind=?",
            [kind],
            |r| r.get(0),
        )?;
        let field = if kind == "attachments" {
            "distinct_attachments"
        } else {
            kind
        };
        // Early preview fixtures predate audit export.
        if field == "audit_logs" && expected.get(field).is_none() && count == 0 {
            continue;
        }
        if kind == "attachments" && refs && expected.get(field).is_none() && count == 0 {
            continue;
        }
        ensure!(num(expected, field)? == count, "count mismatch: {field}");
    }
    let mut left = expected["cards_by_status"]
        .as_object()
        .context("missing statuses")?
        .clone();
    let mut stmt = db.prepare("SELECT body FROM records WHERE stage=1 AND kind='cards'")?;
    for body in stmt.query_map([], |r| r.get::<_, String>(0))? {
        let card: V = serde_json::from_str(&body?)?;
        let n = left
            .get_mut(text(&card, "status")?)
            .context("unknown status")?;
        *n = V::from(
            n.as_u64()
                .and_then(|n| n.checked_sub(1))
                .context("status mismatch")?,
        );
    }
    ensure!(left.values().all(|x| x == 0), "incomplete statuses");
    Ok(())
}

fn apply_event(db: &Connection, e: &V, seq: i64) -> Result<()> {
    let p = &e["payload"];
    let kind = text(e, "event_type")?;
    if kind == "system.baseline" {
        return Ok(());
    }
    if kind == "audit.recorded" {
        // One audit action may describe multiple cards. It never advances card.change_seq.
        return put(db, false, "audit_logs", p.get("audit_log").unwrap_or(p));
    }
    if kind == "attachment.updated" {
        return put(db, false, "attachments", p);
    }
    let id = num(e, "card_id")?;
    if kind == "card.upserted" && p["reason"] == "history_enriched" {
        let messages = array(p, "messages")?;
        ensure!(!messages.is_empty(), "missing history rows");
        let old = lookup(db, "cards", &id.to_string())?.context("unknown history card")?;
        let updated = p.get("card").unwrap_or(&p["card_patch"]);
        ensure!(old["status"] == updated["status"], "history changed card status");
        ensure!(
            num(&old, "message_count")? == num(updated, "message_count")?,
            "history changed message count"
        );
        for row in messages {
            let mid = text(row, "message_id")?;
            ensure!(num(row, "card_id")? == id, "wrong history parent");
            if let Some(original) = lookup(db, "messages", mid)? {
                ensure!(num(&original, "card_id")? == id, "history moved between cards");
            } else {
                // A local deletion keeps only a tombstone. put() skips these
                // rows, so they cannot be resurrected or block future sync.
                ensure!(
                    db.query_row("SELECT EXISTS(SELECT 1 FROM excluded WHERE key=?)", [mid],
                        |r| r.get::<_, bool>(0))?,
                    "unknown history message"
                );
            }
        }
    }
    if kind == "card.upserted" && p.get("card").is_some() {
        ensure!(
            num(&p["card"], "id")? == id && num(&p["card"], "change_seq")? == seq,
            "invalid card update"
        );
        return bundle(db, false, p);
    }
    let mut card = match lookup(db, "cards", &id.to_string())? {
        Some(card) => card,
        None if matches!(kind, "card.upserted" | "message.created") => {
            // A new card can arrive with its first message, before triage.
            let patch = &p["card_patch"];
            text(patch, "conversation_id")?;
            text(patch, "status")?;
            text(patch, "last_message_at")?;
            num(patch, "message_count")?;
            V::Object(Default::default())
        }
        None => bail!("unknown card"),
    };
    let linked = |kind: &str, v: &V| -> Result<()> {
        ensure!(num(v, "card_id")? == id, "wrong event parent");
        put(db, false, kind, v)
    };
    match kind {
        "card.upserted" => {
            ensure!(p.get("card_patch").is_some(), "missing card data");
        }
        "reply_log.created" => linked("reply_logs", p.get("reply_log").unwrap_or(p))?,
        "todo.upserted" => linked("todos", p.get("todo").unwrap_or(p))?,
        "category_correction.created" => linked("category_corrections", &p["correction"])?,
        "message.created" => {
            let m = &p["message"];
            linked("messages", m)?;
            if p.get("attachments").is_some() {
                for f in array(p, "attachments")? {
                    put(db, false, "attachments", f)?;
                }
            }
            // The initial fixture lacks card_patch. Never guess totals on duplicate messages.
            if p.get("card_patch").is_none() {
                card["needs_refresh"] = V::Bool(true);
            }
        }
        "card.status_changed" => {
            text(&p["card_patch"], "status")?;
        }
        _ => bail!("unknown event shape, keeping current cursor"),
    }
    if let Some(patch) = p.get("card_patch") {
        ensure!(num(patch, "id")? == id, "wrong patch parent");
        if patch.get("change_seq").is_some() {
            ensure!(num(patch, "change_seq")? == seq, "patch sequence mismatch");
        }
        if patch.get("message_count").is_some() && patch.get("last_message_at").is_some() {
            card.as_object_mut()
                .context("invalid card")?
                .remove("needs_refresh");
        }
        for (k, v) in patch.as_object().context("invalid patch")? {
            card[k] = v.clone();
        }
    }
    card["change_seq"] = V::from(seq);
    if kind == "card.upserted" {
        let mut item = p.clone();
        item["card"] = card;
        return bundle(db, false, &item);
    }
    put(db, false, "cards", &card)
}

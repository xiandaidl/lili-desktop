//! Shared v1.1 remote snapshot and pagination rules.
use anyhow::{ensure, Context, Result};
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::Value as V;
use std::{collections::HashSet, path::Path};

pub fn open(path: &Path) -> Result<Connection> {
    let db = Connection::open(path)?;
    db.execute_batch(
        "
    CREATE TABLE IF NOT EXISTS baseline(list TEXT PRIMARY KEY,mark TEXT,available INTEGER NOT NULL);
    CREATE TABLE IF NOT EXISTS tasks(list TEXT NOT NULL,id TEXT NOT NULL,title TEXT NOT NULL,
        user_notes TEXT NOT NULL,due TEXT,done INTEGER NOT NULL,deleted INTEGER NOT NULL,
        etag TEXT NOT NULL,PRIMARY KEY(list,id));
    ",
    )?;
    Ok(db)
}
pub fn mark(db: &Connection, list: &str) -> Result<Option<String>> {
    Ok(db
        .query_row("SELECT mark FROM baseline WHERE list=?", [list], |r| {
            r.get(0)
        })
        .optional()?
        .flatten())
}
pub fn count(db: &Connection, selected: &[&str]) -> Result<Option<i64>> {
    let mut n = 0;
    let lists: HashSet<_> = selected.iter().copied().collect();
    if lists.is_empty() {
        return Ok(None);
    }
    for list in lists {
        let c = db
            .query_row(
                "SELECT (SELECT count(*) FROM tasks WHERE list=?1 AND NOT done AND NOT deleted)
            FROM baseline WHERE list=?1 AND available AND mark IS NOT NULL",
                [list],
                |r| r.get::<_, i64>(0),
            )
            .optional()?;
        let Some(c) = c else { return Ok(None) };
        n += c;
    }
    Ok(Some(n))
}
#[derive(Debug, PartialEq)]
pub enum ReadError {
    ReauthorizeGoogle,
    CheckScope,
    Backoff(u64),
}
pub fn read_error(db: &Connection, req: &V, http: u64, p: &V) -> Result<ReadError> {
    let error = &p["error"];
    let action = match (http, error["code"].as_str(), error["retryable"].as_bool()) {
        (503, Some("GOOGLE_AUTH_EXPIRED"), Some(false)) => {
            ensure!(
                p["sync_ok"] == false
                    && p["sync_state"] == "auth_error"
                    && p["open_count_known"] == false
                    && p.get("open_count") == Some(&V::Null)
                    && p["baseline_invalidation"] == false,
                "malformed auth error"
            );
            ReadError::ReauthorizeGoogle
        }
        (403, Some("INSUFFICIENT_SCOPE"), Some(false)) => ReadError::CheckScope,
        (429, Some("RATE_LIMITED"), Some(true)) => ReadError::Backoff(
            error["retry_after_seconds"]
                .as_u64()
                .filter(|v| *v > 0)
                .context("retry delay")?,
        ),
        _ => anyhow::bail!("unexpected read error"),
    };
    // A failed catalog refresh affects combined totals. Preserve all committed marks.
    if req["path"] == "/api/v1/tasks/lists" {
        db.execute("UPDATE baseline SET available=0", [])?;
    } else {
        unavailable(db, req["query"]["tasklist_id"].as_str().context("list")?)?;
    }
    Ok(action)
}
pub(super) fn unavailable(db: &Connection, list: &str) -> Result<()> {
    db.execute(
        "INSERT INTO baseline VALUES(?,NULL,0) ON CONFLICT(list) DO UPDATE SET available=0",
        [list],
    )?;
    Ok(())
}

pub fn put(db: &Connection, list: &str, t: &V) -> Result<()> {
    ensure!(t["tasklist_id"] == list, "task in wrong list");
    let id = t["google_task_id"]
        .as_str()
        .filter(|v| !v.is_empty())
        .context("missing task id")?;
    let deleted = t["is_deleted"]
        .as_bool()
        .context("missing deletion state")?;
    if deleted {
        db.execute(
            "UPDATE tasks SET deleted=1 WHERE list=? AND id=?",
            params![list, id],
        )?;
        return Ok(());
    }
    let done = t["task_status"] == "completed";
    ensure!(
        (done && t["completed_at"].is_string())
            || (t["task_status"] == "needsAction" && t.get("completed_at") == Some(&V::Null)),
        "malformed completion"
    );
    let due = t.get("due_date").context("missing due_date")?;
    if !due.is_null() {
        let date = due.as_str().context("date")?;
        ensure!(
            date.len() == 10
                && db.query_row("SELECT coalesce(date(?1,'+0 days')=?1,0)", [date], |r| r
                    .get::<_, bool>(
                    0
                ))?,
            "invalid date"
        )
    }
    db.execute(
        "INSERT INTO tasks VALUES(?,?,?,?,?,?,0,?)
        ON CONFLICT(list,id) DO UPDATE SET title=excluded.title,user_notes=excluded.user_notes,
        due=excluded.due,done=excluded.done,deleted=0,etag=excluded.etag",
        params![
            list,
            id,
            t["title"].as_str().context("title")?,
            t["user_notes"].as_str().context("user_notes")?,
            due.as_str(),
            done,
            t["etag"].as_str().context("etag")?
        ],
    )?;
    Ok(())
}

/// Only the starting watermark survives an interrupted round. Pages are private
/// until the final transaction. Consuming self discards staging on any error.
#[derive(Default)]
pub struct Round {
    first_query: Option<V>,
    candidate: String,
    next: Option<String>,
    tokens: HashSet<String>,
    rows: Vec<V>,
}
impl Round {
    pub fn page(self, db: &mut Connection, query: &V, p: &V) -> Result<Option<Self>> {
        self.page_with(db, query, p, |_, _, _| Ok(()), |_, _, _| Ok(()))
    }
    pub(super) fn page_with(
        mut self,
        db: &mut Connection,
        query: &V,
        p: &V,
        observe: impl FnOnce(&Connection, &str, &[V]) -> Result<()>,
        publish: impl FnOnce(&Connection, &str, &[V]) -> Result<()>,
    ) -> Result<Option<Self>> {
        let list = query["tasklist_id"].as_str().context("list")?;
        let delta = query.get("updated_min").is_some();
        ensure!(
            p["api_version"] == "1"
                && p["tasklist_id"] == list
                && p["sync_ok"] == true
                && p["show_assigned"] == false
                && p["baseline_invalidation"] == false,
            "invalid page"
        );
        ensure!(
            p["sync_mode"] == if delta { "incremental" } else { "full" },
            "sync mode"
        );
        if delta {
            let saved = mark(db, list)?.context("no baseline")?;
            ensure!(query["updated_min"] == saved, "wrong watermark")
        }
        let mut stable = query.clone();
        let options = stable.as_object_mut().context("query")?;
        let token = options.remove("page_token");
        // v1.1 steps 18–19 change the page capacity but not the selection.
        let capacity = options
            .remove("page_size")
            .map(|n| n.as_u64().context("page_size"))
            .transpose()?;
        if let Some(size) = capacity {
            ensure!((1..=100).contains(&size), "invalid page_size");
        }
        ensure!(
            token == self.next.take().map(V::String),
            "page out of order"
        );
        if let Some(first) = &self.first_query {
            ensure!(first == &stable, "query changed mid-round");
        } else {
            self.first_query = Some(stable);
            self.candidate = p["watermark_candidate"]
                .as_str()
                .filter(|v| !v.is_empty())
                .context("watermark")?
                .into();
            unavailable(db, list)?;
        }
        let more = p["has_more"].as_bool().context("has_more")?;
        ensure!(
            p["sync_state"] == if delta || more { "partial" } else { "complete" },
            "bad sync state"
        );
        let items = p["items"].as_array().context("items")?;
        if let Some(size) = capacity {
            ensure!(items.len() <= size as usize, "oversized page");
        }
        let open = items
            .iter()
            .filter(|t| t["is_deleted"] == false && t["task_status"] == "needsAction")
            .count();
        ensure!(p["page_open_count"] == open, "bad page count");
        self.rows.extend(items.iter().cloned());
        let known = p["open_count_known"].as_bool().context("known")?;
        if !known {
            ensure!(p.get("open_count") == Some(&V::Null), "unknown is not zero");
        }
        ensure!(
            !known || (!more && !delta),
            "partial count reported as complete"
        );
        if more {
            let next = p["next_page_token"]
                .as_str()
                .filter(|t| !t.is_empty())
                .context("next token")?;
            ensure!(self.tokens.insert(next.into()), "token repeated");
            self.next = Some(next.into());
            return Ok(Some(self));
        }
        ensure!(
            p.get("next_page_token") == Some(&V::Null),
            "unexpected token"
        );
        let tx = db.transaction()?;
        // Compare against the committed list before a full refresh replaces
        // it. A bad row or aggregate rolls the events back with the snapshot.
        observe(&tx, list, &self.rows)?;
        if !delta {
            tx.execute("DELETE FROM tasks WHERE list=?", [list])?;
        }
        for t in &self.rows {
            put(&tx, list, t)?;
        }
        tx.execute(
            "UPDATE baseline SET mark=?,available=1 WHERE list=?",
            params![self.candidate, list],
        )?;
        if known {
            ensure!(
                p["open_count"].as_i64() == count(&tx, &[list])?,
                "aggregate mismatch"
            );
        }
        publish(&tx, list, &self.rows)?;
        tx.commit()?;
        Ok(None)
    }
}

//! Offline-first task store. Transport is provided separately. Preview data
//! always uses a dedicated file, with no path to a live account.
mod history;
mod queue;
mod sync;
#[cfg(all(test, feature = "demo"))]
mod tests;
pub mod wire;
use anyhow::{ensure, Context, Result};
pub use queue::Dispatch;
use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};
use serde_json::Value as V;
use std::{collections::HashSet, path::Path};

#[derive(Clone, Debug, PartialEq)]
pub struct List {
    pub id: String,
    pub title: String,
    pub selected: bool,
    pub preferred: bool,
}
#[derive(Debug, Clone, PartialEq)]
pub struct Task {
    pub id: i64,
    pub list: String,
    pub list_name: String,
    pub remote: Option<String>,
    pub title: String,
    pub notes: String,
    pub due: String,
    pub done: bool,
    pub deleted: bool,
    pub state: String,
    pub reason: String,
    pub etag: String,
    pub op: String,
}
impl Task {
    pub fn status(&self, today: &str) -> &'static str {
        if self.deleted {
            "待删除"
        } else if self.done {
            "已完成"
        } else if self.due == today {
            "今天"
        } else if !self.due.is_empty() && self.due.as_str() < today {
            "已逾期"
        } else {
            "待办"
        }
    }
}
const FIELDS: &str = "k,list,list_name,remote,title,notes,due,done,deleted,state,reason,etag,op";
fn row(r: &rusqlite::Row) -> rusqlite::Result<Task> {
    Ok(Task {
        id: r.get(0)?,
        list: r.get(1)?,
        list_name: r.get(2)?,
        remote: r.get(3)?,
        title: r.get(4)?,
        notes: r.get(5)?,
        due: r.get(6)?,
        done: r.get(7)?,
        deleted: r.get(8)?,
        state: r.get(9)?,
        reason: r.get(10)?,
        etag: r.get(11)?,
        op: r.get(12)?,
    })
}
fn current(db: &Connection, id: i64) -> Result<Task> {
    Ok(db.query_row(
        &format!("SELECT {FIELDS} FROM task_intent WHERE k=?"),
        [id],
        row,
    )?)
}
fn verify(db: &Connection, t: &Task) -> Result<()> {
    ensure!(current(db, t.id)? == *t, "任务已更新，请刷新后重试");
    Ok(())
}
fn publish(db: &Connection, list: &str, items: &[V]) -> Result<()> {
    // A pull can see a creation before the corresponding lookup comes back.
    // Bind that row to the original local key, without declaring success yet.
    let mut bind=db.prepare("UPDATE identity_map SET remote=?1 WHERE list=?2 AND remote IS NULL
        AND k=(SELECT k FROM pending WHERE op=?3 AND packet IS NOT NULL AND state IN ('unknown','retry','review'))")?;
    for item in items {
        if item["origin"] == "desktop_standalone" && item["is_deleted"] == false {
            if let Some(op) = item["operation_id"].as_str() {
                bind.execute(params![
                    item["google_task_id"].as_str().context("task id")?,
                    list,
                    op
                ])?;
            }
        }
    }
    db.execute(
        "INSERT OR IGNORE INTO identity_map(list,remote) SELECT list,id FROM tasks WHERE list=?",
        [list],
    )?;
    for item in items {
        history::remember_link(db, list, item)?;
    }
    db.execute("UPDATE pending SET state='conflict',reason='其他设备已修改或删除'
        WHERE state='queued' AND k IN (SELECT m.k FROM identity_map m
        LEFT JOIN tasks t ON t.list=m.list AND t.id=m.remote
        WHERE m.list=? AND m.remote IS NOT NULL AND (t.id IS NULL OR t.deleted OR pending.base<>t.etag))",[list])?;
    Ok(())
}
pub struct Store {
    db: Connection,
}
impl Store {
    pub fn open(path: &Path) -> Result<Self> {
        let mut db = wire::open(path)?;
        db.busy_timeout(std::time::Duration::from_millis(350))?;
        db.execute_batch("PRAGMA foreign_keys=ON;")?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        // Replace the pre-0.43 projection once, inside the migration transaction.
        if !tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='view' AND name='task_intent')",
            [],
            |r| r.get::<_, bool>(0),
        )? {
            tx.execute_batch("DROP VIEW IF EXISTS projected")?;
        }
        tx.execute_batch(include_str!("tasks/schema.sql"))?;
        if !tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM pragma_table_info('identity_map') WHERE name='manual_reviews')",
            [],
            |r| r.get::<_, bool>(0),
        )? {
            tx.execute("ALTER TABLE identity_map ADD COLUMN manual_reviews TEXT", [])?;
            // Older clients had already received OPERATION_NOT_FOUND for these.
            tx.execute("UPDATE pending SET state='review' WHERE state='unknown' AND reason='未找到操作，请人工核对' AND packet IS NOT NULL", [])?;
        }
        if !tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM pragma_table_info('identity_map') WHERE name='task_link')",
            [],
            |r| r.get::<_, bool>(0),
        )? {
            tx.execute("ALTER TABLE identity_map ADD COLUMN task_link TEXT", [])?;
        }
        tx.commit()?;
        Ok(Self { db })
    }
    // Only replace the catalog after a complete, validated page chain.
    pub fn catalog(&mut self, pages: &[(V, V)]) -> Result<()> {
        ensure!(!pages.is_empty(), "empty catalog response");
        let mut next = V::Null;
        let mut tokens = HashSet::new();
        let mut lists = HashSet::new();
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute("UPDATE catalog SET active=0", [])?;
        for (i, (q, b)) in pages.iter().enumerate() {
            ensure!(
                q["page_token"] == next && b["api_version"] == "1" && b["sync_ok"] == true,
                "invalid catalog page"
            );
            let more = i + 1 < pages.len();
            next = b
                .get("next_page_token")
                .context("missing catalog token")?
                .clone();
            ensure!(
                b["has_more"] == more
                    && if more {
                        next.as_str()
                            .is_some_and(|s| !s.is_empty() && tokens.insert(s.to_string()))
                    } else {
                        next.is_null()
                    },
                "incomplete catalog"
            );
            for item in b["lists"].as_array().context("no lists")? {
                let id = item["tasklist_id"].as_str().context("list id")?;
                let name = item["title"].as_str().context("list title")?;
                ensure!(
                    !id.is_empty() && !name.contains('\0') && lists.insert(id),
                    "invalid list"
                );
                tx.execute("INSERT INTO catalog(list,title,position) VALUES(?,?,?)
                 ON CONFLICT(list) DO UPDATE SET active=1,title=excluded.title,position=excluded.position",params![id,name,lists.len() as i64])?;
            }
        }
        tx.execute("UPDATE baseline SET available=0 WHERE list IN (SELECT list FROM catalog WHERE NOT active)",[])?;
        tx.commit()?;
        Ok(())
    }
    pub fn page(&mut self, round: wire::Round, q: &V, b: &V) -> Result<Option<wire::Round>> {
        round.page_with(&mut self.db, q, b, history::observe, publish)
    }
    pub fn watermark(&self, list: &str) -> Result<Option<String>> {
        wire::mark(&self.db, list)
    }
    pub fn read_error(&self, req: &V, http: u64, b: &V) -> Result<wire::ReadError> {
        wire::read_error(&self.db, req, http, b)
    }
    pub fn lists(&self) -> Result<Vec<List>> {
        let mut stmt = self.db.prepare(
            "SELECT list,title,selected,preferred FROM catalog WHERE active ORDER BY position",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok(List {
                id: r.get(0)?,
                title: r.get(1)?,
                selected: r.get(2)?,
                preferred: r.get(3)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }
    pub fn select(&self, id: Option<&str>, selected: bool) -> Result<()> {
        self.db.execute(
            "UPDATE catalog SET selected=?1 WHERE active AND (?2 IS NULL OR list=?2)",
            params![selected, id],
        )?;
        Ok(())
    }
    pub fn cached_total(path: &Path) -> Result<Option<usize>> {
        let db = Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        db.busy_timeout(std::time::Duration::from_millis(100))?;
        Self { db }.total()
    }
    pub fn queue_counts(&self) -> Result<(usize, usize)> {
        Ok(self.db.query_row(
            "SELECT count(*),coalesce(sum(state IN ('conflict','failed','review')),0) FROM pending",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?)
    }
    pub fn pending(&self) -> Result<Vec<Task>> {
        let mut stmt = self.db.prepare(&format!(
            "SELECT {FIELDS} FROM task_intent WHERE state<>'' ORDER BY state='queued',k"
        ))?;
        let rows = stmt.query_map([], row)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }
    pub fn total(&self) -> Result<Option<usize>> {
        Ok(self.db.query_row("SELECT CASE WHEN EXISTS(SELECT 1 FROM catalog c LEFT JOIN baseline b USING(list)
            WHERE active AND selected AND (mark IS NULL OR NOT available)) THEN NULL
            ELSE (SELECT count(*) FROM projected WHERE active AND selected AND NOT done AND NOT deleted) END",[],|r|r.get(0))?)
    }
    pub fn view(&self, filter: usize, search: &str, today: &str) -> Result<Vec<Task>> {
        let mut stmt=self.db.prepare(&format!("SELECT {FIELDS} FROM projected WHERE active AND selected AND NOT deleted
            AND instr(lower(title||char(10)||notes),lower(?1))>0 AND
            CASE ?2 WHEN 0 THEN NOT done WHEN 1 THEN NOT done AND due<>'' AND due<?3
            WHEN 2 THEN NOT done AND due=?3 WHEN 3 THEN NOT done AND due>?3 AND due<=date(?3,'+7 days')
            WHEN 4 THEN NOT done AND due='' WHEN 5 THEN done ELSE 0 END
            ORDER BY due='',due,title,k"))?;
        let rows = stmt.query_map(params![search, filter as i64, today], row)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }
    #[cfg(feature = "demo")]
    pub fn preview(path: &Path) -> Result<Self> {
        let mut s = Self::open(path)?;
        if s.db
            .query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))?
            == 0
        {
            // Seed only once. A crash before finishing can safely replay the pages.
            macro_rules! page {
                ($f:literal) => {
                    serde_json::from_slice::<V>(include_bytes!(concat!(
                        "../tests/p2a-wire-v1.1/",
                        $f
                    )))?
                };
            }
            let pages = [
                page!("01_lists_page1.json"),
                page!("02_lists_page2.json"),
                page!("03_work_tasks_page1_partial.json"),
                page!("04_work_tasks_page2_complete.json"),
                page!("05_personal_tasks_single_complete.json"),
                page!("06_empty_list_complete.json"),
            ];
            let mut responses = pages.into_iter();
            let mut fetch = |_: &V| Ok((200, responses.next().context("预览数据不完整")?));
            s.pull_catalog(&mut fetch)?;
            for list in s.lists()? {
                s.pull_list(&list.id, true, &mut fetch)?;
            }
            ensure!(responses.next().is_none(), "预览页未用完");
            s.db.execute_batch("PRAGMA user_version=1;")?;
        }
        Ok(s)
    }
}

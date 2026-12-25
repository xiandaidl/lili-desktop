use super::*;
use serde_json::json;
const REVIEW_INTERVAL: i64 = 3600;

#[derive(Debug, PartialEq)]
pub struct Dispatch {
    pub operation_id: String,
    pub request: V,
    pub lookup: bool,
}
fn remote(db: &Connection, t: &Task) -> Result<Option<Task>> {
    Ok(db.query_row("SELECT m.k,m.list,c.title,m.remote,r.title,r.user_notes,coalesce(r.due,''),r.done,r.deleted,'','',r.etag,''
        FROM identity_map m JOIN catalog c USING(list) JOIN tasks r ON r.list=m.list AND r.id=m.remote WHERE m.k=?",[t.id],row).optional()?)
}
fn validate(db: &Connection, title: &str, notes: &str, due: &str) -> Result<()> {
    ensure!(
        !title.is_empty()
            && !title.contains(['\0', '\n', '\r', '\t'])
            && title.encode_utf16().count() <= 1024,
        "请填写单行标题，最多 1024 个字符"
    );
    ensure!(
        !notes.contains('\0') && notes.encode_utf16().count() <= 8100,
        "备注过长或包含无效字符"
    );
    if !due.is_empty() {
        ensure!(
            due.len() == 10
                && due >= "0001-01-01"
                && db.query_row("SELECT coalesce(date(?1,'+0 days')=?1,0)", [due], |r| r
                    .get::<_, bool>(0))?,
            "请填写有效日期，例如 2026-12-24，或留空"
        );
    }
    Ok(())
}
// Replace an unsent draft atomically. A packet that might have reached the
// server cannot be rewritten. It must first be reconciled under its original ID.
fn plan(db: &Connection, t: &Task) -> Result<()> {
    let base = remote(db, t)?;
    db.execute("DELETE FROM pending WHERE k=?", [t.id])?;
    if t.remote.is_none() && t.deleted {
        db.execute("DELETE FROM identity_map WHERE k=?", [t.id])?;
        return Ok(());
    }
    if let Some(old) = &base {
        ensure!(!old.deleted, "任务已在另一端删除");
        if !t.deleted
            && old.title == t.title
            && old.notes == t.notes
            && old.due == t.due
            && old.done == t.done
        {
            return Ok(());
        }
    } else {
        ensure!(t.remote.is_none(), "没有可编辑的远端任务");
    }
    db.execute(
        "INSERT INTO pending(k,op,title,notes,due,done,deleted,base,state)
        VALUES(?,'op-'||lower(hex(randomblob(16))),?,?,?,?,?,?,'queued')",
        params![
            t.id,
            t.title,
            t.notes,
            t.due,
            t.done,
            t.deleted,
            base.map(|r| r.etag).unwrap_or_default()
        ],
    )?;
    Ok(())
}
fn editable(db: &Connection, t: &Task) -> Result<()> {
    verify(db, t)?;
    ensure!(
        matches!(t.state.as_str(), "" | "queued") && !t.deleted,
        "请先核对同步队列"
    );
    Ok(())
}
fn segment(value: &str) -> String {
    let mut out = String::new();
    for b in value.bytes() {
        if b.is_ascii_alphanumeric() || b"-_~.".contains(&b) {
            out.push(b as char)
        } else {
            out.push_str(&format!("%{b:02X}"))
        }
    }
    out
}
fn packet(db: &Connection, t: &Task) -> Result<V> {
    let mut body = json!({"operation_id":t.op});
    let mut query = json!({});
    let mut path = "/api/v1/tasks".to_string();
    let mut method = "POST";
    let due = if t.due.is_empty() {
        V::Null
    } else {
        json!(t.due)
    };
    if let Some(id) = &t.remote {
        let old = remote(db, t)?.context("missing base")?;
        ensure!(!old.deleted && !old.etag.is_empty(), "missing etag");
        path += &format!("/{}/{}", segment(&t.list), segment(id));
        body["expected_etag"] = json!(old.etag);
        if t.deleted {
            method = "DELETE";
            query = body;
            body = V::Null;
        } else if (old.title.as_str(), old.notes.as_str(), old.due.as_str())
            != (t.title.as_str(), t.notes.as_str(), t.due.as_str())
        {
            method = "PATCH";
            if old.title != t.title {
                body["title"] = json!(t.title)
            }
            if old.notes != t.notes {
                body["user_notes"] = json!(t.notes)
            }
            if old.due != t.due {
                body["due_date"] = due
            }
        } else {
            ensure!(old.done != t.done, "redundant operation");
            path += if t.done { "/complete" } else { "/reopen" };
        }
    } else {
        body["title"] = json!(t.title);
        body["tasklist_id"] = json!(t.list);
        body["user_notes"] = json!(t.notes);
        if !due.is_null() {
            body["due_date"] = due;
        }
    }
    Ok(
        json!({"method":method,"path":path,"query":query,"body":body,"headers":{"Idempotency-Key":t.op}}),
    )
}

fn has_source_column(db: &Connection) -> Result<bool> {
    Ok(db.query_row(
        "SELECT EXISTS(SELECT 1 FROM pragma_table_info('identity_map') WHERE name='local_source')",
        [],
        |r| r.get(0),
    )?)
}
fn linked(db: &Connection, digest: &str) -> Result<bool> {
    Ok(db.query_row(
        "SELECT EXISTS(SELECT 1 FROM identity_map WHERE local_source=?)",
        [digest],
        |r| r.get(0),
    )?)
}

impl Store {
    /// Never create or initialize an unbound queue when a source is missing.
    pub fn open_bound(path: &Path, client: &str, origin: &str, write: bool) -> Result<Self> {
        use rusqlite::OpenFlags;
        let flags = if write {
            OpenFlags::SQLITE_OPEN_READ_WRITE
        } else {
            OpenFlags::SQLITE_OPEN_READ_ONLY
        };
        let db = Connection::open_with_flags(path, flags)?;
        db.busy_timeout(std::time::Duration::from_millis(350))?;
        db.execute_batch("PRAGMA foreign_keys=ON; PRAGMA trusted_schema=OFF")?;
        ensure!(
            db.query_row(
                "SELECT client=?1 AND origin=?2 FROM sandbox WHERE k=1",
                (client, origin),
                |r| r.get::<_, bool>(0)
            )?,
            "任务库来源不符"
        );
        Ok(Self { db })
    }

    pub fn message_linked(&self, digest: &str) -> Result<bool> {
        if !has_source_column(&self.db)? {
            return Ok(false);
        }
        linked(&self.db, digest)
    }

    /// Source digests stay out of projected, pending and wire packets.
    /// Discarding an unsent draft frees its link.
    pub fn queue_message(
        &mut self,
        digest: &str,
        list: &str,
        title: &str,
        due: &str,
    ) -> Result<()> {
        ensure!(
            digest.len() == 64
                && digest
                    .bytes()
                    .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()),
            "消息标识无效"
        );
        ensure!(
            !title.chars().any(char::is_control) && !due.chars().any(char::is_control),
            "标题或日期含控制字符"
        );
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        if !has_source_column(&tx)? {
            tx.execute("ALTER TABLE identity_map ADD COLUMN local_source TEXT", [])?;
        }
        tx.execute("CREATE UNIQUE INDEX IF NOT EXISTS identity_local_source ON identity_map(local_source) WHERE local_source IS NOT NULL", [])?;
        ensure!(!linked(&tx, digest)?, "该条消息已转待办，请勿重复提交");
        let key = Self::save_in(&tx, None, list, title, "", due)?;
        ensure!(
            tx.execute(
                "UPDATE identity_map SET local_source=? WHERE k=?",
                (digest, key)
            )? == 1,
            "无法保存来源关联"
        );
        tx.commit()?;
        Ok(())
    }

    pub fn save(
        &mut self,
        existing: Option<&Task>,
        list: &str,
        title: &str,
        notes: &str,
        due: &str,
    ) -> Result<i64> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let key = Self::save_in(&tx, existing, list, title, notes, due)?;
        tx.commit()?;
        Ok(key)
    }
    fn save_in(
        tx: &Connection,
        existing: Option<&Task>,
        list: &str,
        title: &str,
        notes: &str,
        due: &str,
    ) -> Result<i64> {
        let title = title.trim();
        let due = due.trim();
        let notes = notes.replace("\r\n", "\n");
        validate(tx, title, &notes, due)?;
        ensure!(
            tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM catalog WHERE active AND list=?)",
                [list],
                |r| r.get::<_, bool>(0)
            )?,
            "清单不可用"
        );
        let mut desired = if let Some(t) = existing {
            editable(tx, t)?;
            ensure!(t.list == list, "已有任务不能移动清单");
            t.clone()
        } else {
            tx.execute("INSERT INTO identity_map(list) VALUES(?)", [list])?;
            let key = tx.last_insert_rowid();
            tx.execute(
                "UPDATE catalog SET preferred=(list=?1),selected=selected OR list=?1",
                [list],
            )?;
            Task {
                id: key,
                list: list.into(),
                remote: None,
                done: false,
                deleted: false,
                title: String::new(),
                notes: String::new(),
                due: String::new(),
                list_name: String::new(),
                etag: String::new(),
                op: String::new(),
                state: String::new(),
                reason: String::new(),
            }
        };
        desired.title = title.to_owned();
        desired.notes = notes;
        desired.due = due.into();
        plan(tx, &desired)?;
        Ok(desired.id)
    }
    pub fn change(&mut self, t: &Task, delete: bool) -> Result<()> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        editable(&tx, t)?;
        let mut desired = t.clone();
        if delete {
            desired.deleted = true;
        } else {
            desired.done = !desired.done;
        }
        plan(&tx, &desired)?;
        tx.commit()?;
        Ok(())
    }
    pub fn latest(&self, t: &Task) -> Result<Option<Task>> {
        remote(&self.db, t)
    }
    pub fn resolve(&mut self, t: &Task, keep_local: bool) -> Result<()> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        verify(&tx, t)?;
        ensure!(
            matches!(t.state.as_str(), "conflict" | "queued" | "failed"),
            "结果尚未确认，请先查单"
        );
        if keep_local {
            ensure!(t.state == "conflict", "只能重试有冲突的任务");
            plan(&tx, t)?;
        } else {
            tx.execute("DELETE FROM pending WHERE k=?", [t.id])?;
            if t.remote.is_none() {
                tx.execute("DELETE FROM identity_map WHERE k=?", [t.id])?;
            }
        }
        tx.commit()?;
        Ok(())
    }
    /// Close only a specific, manually checked OPERATION_NOT_FOUND. This is
    /// not a success receipt. Keep the original key, source binding and audit
    /// evidence, never the message text or a replayable request.
    pub fn settle_missing(&mut self, t: &Task, seen: Option<&Task>) -> Result<()> {
        ensure!(t.state == "review", "仅可核销明确查无记录的操作");
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        verify(&tx, t)?;
        ensure!(
            remote(&tx, t)?.as_ref() == seen,
            "远端版本已变化，请重新核对"
        );
        let (raw, base, retry): (String, String, i64) = tx.query_row(
            "SELECT packet,base,retry_at FROM pending WHERE k=? AND op=? AND state='review'",
            params![t.id, t.op],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )?;
        let packet: V = serde_json::from_str(&raw)?;
        ensure!(
            packet["headers"]["Idempotency-Key"] == t.op,
            "原操作编号不符"
        );
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_secs();
        let record = json!({
            "operation_id": t.op, "list": t.list, "remote": t.remote,
            "method": packet["method"], "path": packet["path"], "base": base,
            "latest_etag": seen.map(|r| &r.etag), "latest_deleted": seen.map(|r| r.deleted),
            "lookup_http":404, "lookup_code":"OPERATION_NOT_FOUND",
            "lookup_round_at":retry.saturating_sub(REVIEW_INTERVAL), "manually_closed_at":now
        });
        ensure!(tx.execute(
            "UPDATE identity_map SET manual_reviews=json_insert(coalesce(manual_reviews,'[]'),'$[#]',json(?))
             WHERE k=? AND json_type(coalesce(manual_reviews,'[]'))='array'",
            params![record.to_string(),t.id],
        )? == 1, "无法保存核销证据");
        ensure!(
            tx.execute(
                "DELETE FROM pending WHERE k=? AND op=? AND state='review'",
                params![t.id, t.op]
            )? == 1,
            "操作状态已变化，请重新核对"
        );
        tx.commit()?;
        Ok(())
    }
    /// Claim before I/O. A process exit between claim and receipt forces a
    /// status lookup, never a second blind write. Only one dispatcher per account.
    pub fn claim(&mut self, now: i64) -> Result<Option<Dispatch>> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let Some(k)=tx.query_row("SELECT p.k FROM pending p JOIN identity_map m USING(k) JOIN catalog c USING(list)
            WHERE (p.state IN ('unknown','review') OR (c.active AND p.state IN ('queued','retry'))) AND p.retry_at<=? ORDER BY p.retry_at,p.rowid LIMIT 1",[now],|r|r.get::<_,i64>(0)).optional()? else{return Ok(None)};
        let t = current(&tx, k)?;
        let lookup = matches!(t.state.as_str(), "unknown" | "review");
        let request = if lookup {
            json!({"method":"GET","path":format!("/api/v1/tasks/operations/{}",segment(&t.op)),"query":{"reconcile":true},"body":null})
        } else if t.state == "retry" {
            serde_json::from_str(&tx.query_row(
                "SELECT packet FROM pending WHERE k=?",
                [k],
                |r| r.get::<_, String>(0),
            )?)?
        } else {
            packet(&tx, &t)?
        };
        tx.execute("UPDATE pending SET packet=coalesce(packet,?1),state='unknown',reason='等待查单',retry_at=?2 WHERE k=?3",params![request.to_string(),now+15,k])?;
        tx.commit()?;
        Ok(Some(Dispatch {
            operation_id: t.op,
            request,
            lookup,
        }))
    }
    pub fn receive(&mut self, d: &Dispatch, http: u64, b: &V, now: i64) -> Result<()> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let Some((key, raw)) = tx
            .query_row(
                "SELECT k,packet FROM pending WHERE op=? AND state='unknown'",
                [&d.operation_id],
                |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)),
            )
            .optional()?
        else {
            return Ok(());
        };
        let t = current(&tx, key)?;
        let original: V = serde_json::from_str(&raw)?;
        ensure!(d.lookup || original == d.request, "request changed");
        ensure!(
            b["api_version"] == "1" && b.get("operation_id").is_none_or(|id| *id == t.op),
            "unexpected receipt"
        );
        let code = b["error"]["code"].as_str().unwrap_or("");
        let defer = |state: &str, reason: &str, delay: i64| -> Result<()> {
            tx.execute(
                "UPDATE pending SET state=?,reason=?,retry_at=? WHERE k=?",
                params![state, reason, now + delay, key],
            )?;
            Ok(())
        };
        if matches!(http, 200 | 201) && b["operation_state"] == "succeeded" {
            ensure!(
                b["operation_id"] == t.op
                    && b["server_accepted"] == true
                    && b["google_synced"] == true,
                "unconfirmed outcome"
            );
            if original["method"] == "DELETE" {
                ensure!(
                    b["tasklist_id"] == t.list
                        && b["google_task_id"].as_str() == t.remote.as_deref()
                        && b["is_deleted"] == true,
                    "wrong delete"
                );
                history::receipt(&tx, &t.list, b, false)?;
                tx.execute("DELETE FROM pending WHERE k=?", [key])?;
            } else {
                let item = &b["task"];
                let id = item["google_task_id"].as_str().context("missing task ID")?;
                ensure!(
                    item["tasklist_id"] == t.list && item["is_deleted"] == false,
                    "wrong receipt"
                );
                let create = original["path"] == "/api/v1/tasks" && original["method"] == "POST";
                if create {
                    ensure!(item["operation_id"] == t.op, "wrong create id");
                }
                if let Some(old) = &t.remote {
                    ensure!(id == old, "wrong task id");
                    let base: String =
                        tx.query_row("SELECT base FROM pending WHERE k=?", [key], |r| r.get(0))?;
                    // A delayed receipt must not roll a fresher remote snapshot back.
                    if remote(&tx, &t)?.is_none_or(|latest| {
                        latest.deleted || (latest.etag != base && item["etag"] != latest.etag)
                    }) {
                        defer("conflict", "回执与最近同步的版本不同", 0)?;
                        tx.commit()?;
                        return Ok(());
                    }
                } else {
                    ensure!(create, "missing remote target");
                    tx.execute("DELETE FROM identity_map WHERE list=? AND remote=? AND manual_reviews IS NULL AND k NOT IN (SELECT k FROM pending)",params![t.list,id])?;
                    tx.execute(
                        "UPDATE identity_map SET remote=? WHERE k=?",
                        params![id, key],
                    )?;
                }
                history::receipt(&tx, &t.list, item, create)?;
                tx.execute("DELETE FROM pending WHERE k=?", [key])?;
                // An offline create/edit and completion need two distinct writes.
                if (original["method"] == "PATCH" || create)
                    && t.done != item["task_status"].eq("completed")
                {
                    let mut follow = current(&tx, key)?;
                    follow.done = t.done;
                    plan(&tx, &follow)?;
                }
            }
        } else if http == 409 && code == "TASK_CONFLICT" {
            let latest = &b["latest_task"];
            ensure!(
                t.remote.is_some() && latest["google_task_id"].as_str() == t.remote.as_deref(),
                "wrong conflict"
            );
            history::receipt(&tx, &t.list, latest, false)?;
            defer("conflict", "其他设备已修改", 0)?;
        } else if http == 404 && code == "TASK_DELETED" && t.remote.is_some() {
            history::receipt(
                &tx,
                &t.list,
                &json!({
                    "tasklist_id":t.list,"google_task_id":t.remote,"is_deleted":true
                }),
                false,
            )?;
            if t.deleted {
                tx.execute("DELETE FROM pending WHERE k=?", [key])?;
            } else {
                defer("conflict", "其他设备已删除", 0)?;
            }
        } else if http == 429 {
            let seconds = b["error"]["retry_after_seconds"]
                .as_i64()
                .unwrap_or(60)
                .clamp(1, 86400);
            defer(
                if d.lookup { "unknown" } else { "retry" },
                "限流，稍后重试",
                seconds,
            )?;
        } else if d.lookup && http == 404 && code == "OPERATION_NOT_FOUND" {
            defer("review", "未找到操作，请人工核对", REVIEW_INTERVAL)?;
        } else if http == 504
            || code == "OPERATION_IN_PROGRESS"
            || b["operation_state"] == "unknown"
            || b["operation_state"] == "processing"
        {
            defer("unknown", "等待查单", 15)?;
        } else if matches!(http, 401 | 403) || code == "GOOGLE_AUTH_EXPIRED" {
            defer(if d.lookup { "unknown" } else { "retry" }, "需要授权", 300)?;
        } else if http >= 500 {
            defer("unknown", "服务异常，等待查单", 60)?;
        } else if d.lookup && !(b["operation_id"] == t.op && b["operation_state"] == "failed") {
            // A generic lookup failure is not evidence of a failed write.
            defer("unknown", "查单结果无法核实，等待重查", 60)?;
        } else {
            defer("failed", "请求失败，请核对", 0)?;
        }
        tx.commit()?;
        Ok(())
    }
}

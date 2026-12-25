//! Operation history assertions specific to the exported fixtures.
use anyhow::{ensure, Context, Result};
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::Value as V;
use shanhe_archive::tasks::wire::put;
pub use shanhe_archive::tasks::wire::{count, mark, read_error, ReadError, Round};
use std::path::Path;
pub fn open(path: &Path) -> Result<Connection> {
    let db = shanhe_archive::tasks::wire::open(path)?;
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS operations(op TEXT PRIMARY KEY,request TEXT NOT NULL,
        state TEXT NOT NULL,accepted INTEGER NOT NULL,synced INTEGER NOT NULL,task_id TEXT);",
    )?;
    Ok(db)
}
pub fn operation(db: &mut Connection, req: &V, http: u64, p: &V) -> Result<()> {
    let path = req["path"]
        .as_str()
        .context("path")?
        .strip_prefix("/api/v1/tasks")
        .context("route")?;
    let lookup = path.strip_prefix("/operations/");
    let op = lookup
        .or_else(|| req["body"]["operation_id"].as_str())
        .or_else(|| req["query"]["operation_id"].as_str())
        .context("operation id")?;
    let tx = db.transaction()?;
    let previous = tx
        .query_row(
            "SELECT request,state,task_id FROM operations WHERE op=?",
            [op],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, Option<String>>(2)?,
                ))
            },
        )
        .optional()?;
    // A rejected conflicting request has no new operation. Never overwrite
    // the original successful row with the error of the second caller.
    if http == 409 && p["error"]["code"] == "IDEMPOTENCY_CONFLICT" {
        ensure!(
            lookup.is_none()
                && p["error"]["retryable"] == false
                && previous
                    .as_ref()
                    .is_some_and(|(original, _, _)| *original != req.to_string()),
            "unsubstantiated idempotency conflict"
        );
        return Ok(());
    }
    ensure!(p["operation_id"] == op, "mismatched response");
    let request = if let Some((original, state, id)) = previous {
        ensure!(
            lookup.is_some() || original == req.to_string(),
            "operation payload changed"
        );
        if state == "succeeded" {
            ensure!(
                p["operation_state"] == "succeeded"
                    && (p["task"]["google_task_id"]
                        .as_str()
                        .or_else(|| p["google_task_id"].as_str()))
                        == id.as_deref(),
                "inconsistent replay"
            );
            return Ok(());
        }
        ensure!(state == "unknown" && lookup.is_some(), "unexpected retry");
        serde_json::from_str(&original)?
    } else {
        ensure!(lookup.is_none(), "untracked operation");
        req.clone()
    };
    let route = request["path"]
        .as_str()
        .context("path")?
        .trim_start_matches("/api/v1/tasks")
        .trim_start_matches('/');
    let mut parts = route.split('/');
    let list = if route.is_empty() {
        request["body"]["tasklist_id"].as_str()
    } else {
        parts.next()
    }
    .context("list")?;
    let target = if route.is_empty() {
        ensure!(request["method"] == "POST", "expected create");
        None
    } else {
        let key = parts.next().filter(|s| !s.is_empty()).context("task id")?;
        match (request["method"].as_str(), parts.next()) {
            (Some("PATCH" | "DELETE"), None) => (),
            (Some("POST"), Some("complete" | "reopen")) => (),
            _ => anyhow::bail!("wrong method or path"),
        }
        ensure!(parts.next().is_none(), "unexpected path suffix");
        Some(key)
    };
    let state = p["operation_state"].as_str().context("operation_state")?;
    let accepted = p["server_accepted"].as_bool().context("accepted")?;
    let synced = p["google_synced"].as_bool().context("synced")?;
    let mut id = target;
    match (http, state, p["error"]["code"].as_str()) {
        (200 | 201, "succeeded", None) if accepted && synced => {
            if request["method"] == "DELETE" {
                ensure!(
                    p["tasklist_id"] == list
                        && p["google_task_id"].as_str() == target
                        && p["is_deleted"] == true,
                    "wrong delete target"
                );
                put(&tx, list, p)?;
            } else {
                let t = &p["task"];
                id = t["google_task_id"].as_str();
                ensure!(
                    target.map_or(t["operation_id"] == op, |key| id == Some(key)),
                    "wrong task"
                );
                if lookup.is_some() {
                    ensure!(
                        p["tasklist_id"] == list && p["google_task_id"].as_str() == id,
                        "lookup mismatch"
                    );
                }
                put(&tx, list, t)?;
            }
        }
        (504, "unknown", Some("UPSTREAM_TIMEOUT")) if accepted && !synced => {}
        (409, "failed", Some("TASK_CONFLICT")) if !synced => {
            ensure!(
                p["latest_task"]["google_task_id"].as_str() == target && target.is_some(),
                "conflict identity"
            );
            put(&tx, list, &p["latest_task"])?;
        }
        (404, "failed", Some("TASK_DELETED")) if !synced => {
            let key = target.context("missing deletion target")?;
            tx.execute(
                "UPDATE tasks SET deleted=1 WHERE list=? AND id=?",
                params![list, key],
            )?;
        }
        _ => anyhow::bail!("unexpected operation outcome"),
    }
    tx.execute("INSERT INTO operations VALUES(?,?,?,?,?,?) ON CONFLICT(op) DO UPDATE SET
         state=excluded.state,accepted=excluded.accepted,synced=excluded.synced,task_id=excluded.task_id",
         params![op,request.to_string(),state,accepted,synced,id])?;
    tx.commit()?;
    Ok(())
}

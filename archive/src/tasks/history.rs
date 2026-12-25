//! Record only confirmed remote versions, in the same transaction as tasks.
//! The projected view also contains unsent drafts and must never be evidence.
use super::*;

pub(super) fn observe(db: &Connection, list: &str, items: &[V]) -> Result<()> {
    let baseline = wire::mark(db, list)?.is_some();
    let mut ids = std::collections::HashMap::new();
    for item in items {
        let id = item["google_task_id"].as_str().context("missing task id")?;
        if let Some(prev) = ids.insert(id, item) {
            ensure!(prev == item, "conflicting task versions in one snapshot");
            continue;
        }
        // A pull may see a locally submitted create before its lookup receipt.
        let created = item["origin"] == "desktop_standalone"
            && item["operation_id"].is_string()
            && db.query_row(
                "SELECT EXISTS(SELECT 1 FROM pending p JOIN identity_map m USING(k)
              WHERE m.list=?1 AND p.op=?2 AND p.packet IS NOT NULL AND m.remote IS NULL
               AND p.state IN ('unknown','retry','review'))",
                params![list, item["operation_id"].as_str()],
                |r| r.get::<_, bool>(0),
            )?;
        if baseline || created {
            record(db, list, item, created)?;
        }
    }
    Ok(())
}

pub(super) fn receipt(db: &Connection, list: &str, item: &V, create: bool) -> Result<()> {
    record(db, list, item, create)?;
    wire::put(db, list, item)?;
    remember_link(db, list, item)
}

// Only a structured, unique P2 system marker is admissible. User notes
// can contain identical-looking text and are never examined here.
pub(super) fn remember_link(db: &Connection, list: &str, item: &V) -> Result<()> {
    if item["is_deleted"] == true {
        return Ok(());
    }
    let link = (|| -> Option<String> {
        if item["origin"] != "workbench_card" {
            return None;
        }
        let mut markers = item["system_markers"]
            .as_array()?
            .iter()
            .filter_map(|s| s.as_str()?.strip_prefix("[sync:"));
        let sync = markers.next()?.strip_suffix(']')?;
        if markers.next().is_some()
            || sync.is_empty()
            || sync.len() > 160
            || sync
                .chars()
                .any(|c| c.is_whitespace() || c.is_control() || matches!(c, '[' | ']'))
        {
            return None;
        }
        let card = &item["card_id"];
        let todo = &item["workbench_todo_id"];
        if [card, todo]
            .iter()
            .any(|v| !v.is_null() && !v.as_i64().is_some_and(|n| n > 0))
        {
            return None;
        }
        Some(serde_json::json!([sync, card, todo]).to_string())
    })();
    db.prepare_cached(
        "UPDATE identity_map SET task_link=?1 WHERE list=?2 AND remote=?3 AND task_link IS NOT ?1",
    )?
    .execute(params![link, list, item["google_task_id"].as_str()])?;
    Ok(())
}

struct Prior {
    title: String,
    notes: String,
    due: String,
    done: bool,
    deleted: bool,
    etag: String,
}

fn record(db: &Connection, list: &str, item: &V, create: bool) -> Result<()> {
    let id = item["google_task_id"].as_str().context("missing task id")?;
    let prior = db
        .prepare_cached(
            "SELECT title,user_notes,coalesce(due,''),done,deleted,etag
        FROM tasks WHERE list=? AND id=?",
        )?
        .query_row([list, id], |r| {
            Ok(Prior {
                title: r.get(0)?,
                notes: r.get(1)?,
                due: r.get(2)?,
                done: r.get(3)?,
                deleted: r.get(4)?,
                etag: r.get(5)?,
            })
        })
        .optional()?;
    let deleted = item["is_deleted"] == true;
    if deleted && prior.as_ref().is_none_or(|old| old.deleted) {
        return Ok(());
    }
    let title = if deleted {
        prior.as_ref().unwrap().title.as_str()
    } else {
        item["title"].as_str().context("title")?
    };
    let revision = if deleted {
        format!("delete/{}", prior.as_ref().unwrap().etag)
    } else {
        format!("version/{}", item["etag"].as_str().context("etag")?)
    };
    let emit = |kind: &str, detail: &str, stamp: Option<&str>| -> Result<()> {
        // Keep the original offset. A bare date, invalid or zone-less string
        // is not an event time. Clearly distinguish the observed clock.
        db.prepare_cached("WITH evidence AS (SELECT strftime('%Y-%m-%dT%H:%M:%fZ','now') observed,
           CASE WHEN ?7 GLOB '????-??-??T??:??:??*'
                AND (substr(?7,-1)='Z' OR substr(?7,-6,1) IN ('+','-'))
                AND date(substr(?7,1,10),'+0 days')=substr(?7,1,10) AND datetime(?7,'+8 hours') IS NOT NULL
                THEN ?7 END stamp)
           INSERT INTO task_events(list,id,revision,kind,title,detail,source_at,observed_at,at)
           SELECT ?1,?2,?3,?4,?5,?6,stamp,observed,datetime(coalesce(stamp,observed),'+8 hours')
           FROM evidence WHERE true ON CONFLICT(list,id,revision,kind) DO NOTHING")?
           .execute(params![list,id,revision,kind,title,detail,stamp])?;
        Ok(())
    };
    let updated = item["updated_at"].as_str();
    if deleted {
        let stamp = if item["already_deleted"] == true {
            None
        } else {
            item["deleted_at"].as_str().or(updated)
        };
        return emit("删除", "", stamp);
    }
    let due = item["due_date"].as_str().unwrap_or_default();
    let done = item["task_status"] == "completed";
    let completed = item["completed_at"].as_str();
    let Some(old) = &prior else {
        // A missing row after a full refresh is not proof of deletion or
        // re-creation. Keep the old identity and suppress false additions.
        let known = db.query_row(
            "SELECT EXISTS(SELECT 1 FROM identity_map WHERE list=? AND remote=?)",
            [list, id],
            |r| r.get::<_, bool>(0),
        )?;
        if known && !create {
            return Ok(());
        }
        let detail = if due.is_empty() {
            String::new()
        } else {
            format!("截止日期 {due}")
        };
        if create {
            emit("新建", &detail, updated)?;
        } else if item["origin"] != "workbench_card" {
            // P1 already represents workbench delivery. Other remote tasks
            // have no creation timestamp in P2. The source clock describes
            // the most recent update and is labelled as such in the diary.
            emit("首次发现", &detail, updated)?;
        }
        if done && completed.is_some() {
            emit("完成", "", completed)?;
        }
        return Ok(());
    };
    if old.deleted {
        emit("恢复已删除任务", "", updated)?;
    }
    if title != old.title || item["user_notes"].as_str() != Some(old.notes.as_str()) {
        let mut changes = vec![];
        if title != old.title {
            changes.push(format!("原题 {}", old.title));
        }
        if item["user_notes"].as_str() != Some(old.notes.as_str()) {
            changes.push("备注已修改".into());
        }
        emit("编辑", &changes.join(" · "), updated)?;
    }
    if due != old.due {
        let (kind, detail) = if due.is_empty() {
            ("取消截止日期", format!("原截止日期 {}", old.due))
        } else if old.due.is_empty() {
            ("设置截止日期", due.to_string())
        } else {
            (
                if due > old.due.as_str() {
                    "延期"
                } else {
                    "提前"
                },
                format!("{} → {due}", old.due),
            )
        };
        emit(kind, &detail, updated)?;
    }
    if done != old.done {
        if done {
            emit("完成", "", completed)?;
        } else {
            emit("恢复未完成", "", updated)?;
        }
    }
    Ok(())
}

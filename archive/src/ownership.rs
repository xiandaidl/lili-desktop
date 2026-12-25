//! P1 keys identify records, not positions in a page. A corrected body
//! may replace its prior version, but it must never silently change owner.
use super::{ensure, Connection, Result, V};

fn check(kind: &str, old: &V, new: &mut V, same_epoch: bool) -> Result<bool> {
    if same_epoch && kind != "cards" {
        ensure!(
            old["card_id"] == new["card_id"],
            "record moved between cards"
        );
    }
    let mut inherited = false;
    for field in ["profile_id", "org_name", "conversation_id"] {
        let known = |v: &V| v[field].as_str().is_some_and(|s| !s.trim().is_empty());
        if !known(old) {
            continue;
        }
        if !known(new) {
            ensure!(
                new[field].is_null() || new[field].is_string(),
                "invalid {kind} source: {field}"
            );
            new[field] = old[field].clone();
            inherited = true;
        } else {
            ensure!(old[field] == new[field], "conflicting {kind} source: {field}");
        }
    }
    Ok(inherited)
}

pub(super) fn check_delta(db: &Connection, kind: &str, key: &str, value: &V) -> Result<Option<V>> {
    if !matches!(kind, "messages" | "cards" | "reply_logs") {
        return Ok(None);
    }
    // A message_id, unlike a numeric card or reply row ID, also shadows
    // retired generations in diary_records. Check those owners as well.
    let mut query = db.prepare_cached(if kind == "messages" {
        "SELECT stage,body FROM records WHERE kind='messages' AND key=?1 AND stage<>1"
    } else {
        "SELECT stage,body FROM records WHERE stage=0 AND kind=?2 AND key=?1"
    })?;
    let mut rows = if kind == "messages" {
        query.query([key])?
    } else {
        query.query([key, kind])?
    };
    let mut merged = None;
    while let Some(r) = rows.next()? {
        let old = serde_json::from_str(&r.get::<_, String>(1)?)?;
        check(kind, &old, merged.get_or_insert_with(|| value.clone()), r.get::<_, i64>(0)? == 0)?;
    }
    Ok(merged)
}

pub(super) fn check_snapshot(db: &Connection) -> Result<()> {
    // Called after retiring the old epoch, still inside the publishing
    // transaction. Also covers staged pages left by an older client.
    let mut query = db.prepare(
        "SELECT s.kind, l.body, s.body, l.stage, s.key FROM records s JOIN records l
          ON l.stage=0 AND l.kind=s.kind AND l.key=s.key
         WHERE s.stage=1 AND s.body IS NOT NULL AND s.kind IN ('cards','messages','reply_logs')
         UNION ALL
         SELECT s.kind, l.body, s.body, l.stage, s.key FROM records s JOIN records l
          ON l.kind='messages' AND l.key=s.key AND l.stage>=2
         WHERE s.stage=1 AND s.body IS NOT NULL AND s.kind='messages'",
    )?;
    // A message may match several retired epochs. Validate against the combined
    // known identity, and update staging only after the SELECT has finished.
    let mut changes = std::collections::HashMap::<(String, String), V>::new();
    let mut rows = query.query([])?;
    while let Some(r) = rows.next()? {
        let key = (r.get::<_, String>(0)?, r.get::<_, String>(4)?);
        let old = serde_json::from_str(&r.get::<_, String>(1)?)?;
        let same_epoch = r.get::<_, i64>(3)? == 0;
        if let Some(new) = changes.get_mut(&key) {
            check(&key.0, &old, new, same_epoch)?;
        } else {
            let mut new = serde_json::from_str(&r.get::<_, String>(2)?)?;
            if check(&key.0, &old, &mut new, same_epoch)? {
                changes.insert(key, new);
            }
        }
    }
    drop(rows);
    for ((kind, key), body) in changes {
        db.execute(
            "UPDATE records SET body=? WHERE stage=1 AND kind=? AND key=?",
            rusqlite::params![body.to_string(), kind, key],
        )?;
    }
    Ok(())
}

#[cfg(test)]
mod tests;

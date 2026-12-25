//! P1 v1.2 reply identity. Only the derived index is migrated. The cloud
//! assigns new IDs. We may reproduce its deterministic pre-v1.2 IDs only.
use super::{lookup, V};
use anyhow::{ensure, Result};
use rusqlite::{params, Connection};

pub(super) fn explicit(v: &V) -> Result<Option<&str>> {
    let Some(value) = v.get("reply_attempt_id") else {
        return Ok(None);
    };
    let id = value.as_str().unwrap_or_default();
    let valid = |s: &str| {
        s.len() == 24
            && s.bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    };
    let ok = if let Some(legacy) = id.strip_prefix("ra_leg_") {
        match legacy.split_once('_') {
            None => valid(legacy),
            Some((base, n)) => {
                valid(base) && n.parse::<u64>().is_ok_and(|i| i >= 2 && i.to_string() == n)
            }
        }
    } else {
        id.strip_prefix("ra_").is_some_and(valid)
    };
    ensure!(ok, "invalid reply_attempt_id");
    Ok(Some(id))
}

// Hash the exact cloud UTF-8 representation with the Windows system provider.
// No crypto state lives beyond this call.
fn fingerprint(bytes: &[u8]) -> Result<u128> {
    #[link(name = "crypt32")]
    extern "system" {
        fn CryptHashCertificate2(
            algorithm: *const u16,
            flags: u32,
            reserved: *mut std::ffi::c_void,
            input: *const u8,
            len: u32,
            output: *mut u8,
            size: *mut u32,
        ) -> i32;
    }
    let algorithm = [83u16, 72, 65, 50, 53, 54, 0]; // SHA256
    let mut out = [0u8; 32];
    let mut size = out.len() as u32;
    // SAFETY: terminated algorithm name, checked lengths, live and disjoint buffers.
    let ok = unsafe {
        CryptHashCertificate2(
            algorithm.as_ptr(),
            0,
            std::ptr::null_mut(),
            bytes.as_ptr(),
            bytes.len().try_into()?,
            out.as_mut_ptr(),
            &mut size,
        )
    };
    ensure!(ok != 0 && size == 32, "cannot derive legacy reply ID");
    let prefix = u128::from_be_bytes(out[..16].try_into().unwrap()) >> 32;
    Ok(prefix)
}
fn legacy_hash(bytes: &[u8]) -> Result<String> {
    Ok(format!("ra_leg_{:024x}", fingerprint(bytes)?))
}

/// Use a typed, length-delimited input and an alphabetic label so a journal
/// reference cannot be mistaken for an account number or a phone number.
/// Equality decisions always use the original source tuple, never this label.
pub fn diary_reference(parts: &[&str]) -> Result<String> {
    let n = fingerprint(&serde_json::to_vec(parts)?)?;
    Ok((0..18)
        .map(|i| (b'a' + ((n >> (i * 4)) & 15) as u8) as char)
        .collect())
}

fn legacy(db: &Connection, v: &V) -> Result<Option<String>> {
    // Contract §2.1 treats absent optional strings as null. Unexpected types
    // cannot be interpreted as a string without guessing.
    let mut parts = vec!["v1"];
    for key in [
        "profile_id",
        "target_type",
        "target_ref",
        "status",
        "open_task_id",
        "send_status",
        "source",
        "actor",
    ] {
        let s = match v.get(key) {
            Some(V::String(s)) => s.as_str(),
            Some(V::Null) | None => "",
            _ => return Ok(None),
        };
        parts.push(if key == "source" {
            match s.trim() {
                "" => "web",
                other => other,
            }
        } else {
            s
        });
    }
    let raw = v["created_at"].as_str().unwrap_or_default().trim();
    let content = v["content"].as_str().unwrap_or_default();
    let normalized = normalize_time(db, raw)?;
    parts.extend([normalized.as_deref().unwrap_or(raw), content]);
    Ok(Some(legacy_hash(parts.join("\x1f").as_bytes())?))
}

fn normalize_time(db: &Connection, raw: &str) -> Result<Option<String>> {
    let seconds = (raw.len() == 16).then(|| format!("{raw}:00"));
    let t = seconds.as_deref().unwrap_or(raw);
    // The wire format is Shanghai ISO with seconds. Treat naive timestamps as
    // Shanghai. Strip fractional seconds before SQLite can round them up.
    let Some(head) = t.get(..19) else {
        return Ok(None);
    };
    let suffix = &t[19..];
    let zone = if head.as_bytes()[10] == b' ' {
        ""
    } else if let Some(frac) = suffix.strip_prefix('.') {
        frac.trim_start_matches(|c: char| c.is_ascii_digit())
    } else {
        suffix
    };
    let zone = match zone {
        "" => "+08:00",
        "z" => "Z",
        value => value,
    };
    let normalized: Option<String> = db
        .prepare_cached("SELECT strftime('%Y-%m-%dT%H:%M:%S+08:00',?,'+8 hours')")?
        .query_row([format!("{head}{zone}")], |r| r.get(0))?;
    Ok(normalized)
}

pub(super) fn migrate(db: &Connection) -> Result<()> {
    let mut q = db.prepare("SELECT 0 UNION ALL SELECT slot FROM archive_epochs")?;
    for s in q.query_map([], |r| r.get(0))? {
        rebuild(db, s?)?;
    }
    Ok(())
}

pub(super) fn rebuild(db: &Connection, stage: i64) -> Result<()> {
    db.execute("DELETE FROM reply_identity WHERE stage=?", [stage])?;
    // Reserve authoritative IDs first. Number indistinguishable old retries
    // in ascending numeric ID order, independent of snapshot pagination.
    let mut q = db.prepare(
        "SELECT key,body FROM records WHERE stage=? AND kind='reply_logs'
        ORDER BY json_type(body,'$.reply_attempt_id') IS NULL, CAST(key AS INTEGER)",
    )?;
    let mut rows = q.query([stage])?;
    let mut insert = db.prepare_cached("INSERT INTO reply_identity VALUES(?,?,?)")?;
    let mut used = std::collections::HashMap::new();
    while let Some(row) = rows.next()? {
        let key: String = row.get(0)?;
        let v: V = serde_json::from_str(&row.get::<_, String>(1)?)?;
        if let Some(id) = explicit(&v)? {
            insert.execute(params![stage, key, id])?;
        } else if let Some(base) = legacy(db, &v)? {
            let n = used.entry(base.clone()).or_insert(0u64);
            loop {
                *n += 1;
                let id = if *n == 1 {
                    base.clone()
                } else {
                    format!("{base}_{n}")
                };
                if db
                    .prepare_cached("INSERT OR IGNORE INTO reply_identity VALUES(?,?,?)")?
                    .execute(params![stage, key, id])?
                    == 1
                {
                    break;
                }
            }
        }
    }
    Ok(())
}

pub(super) fn check_snapshot(db: &Connection) -> Result<()> {
    let mismatch:bool=db.query_row("SELECT EXISTS(SELECT 1 FROM records s JOIN records l
        ON l.stage=0 AND l.kind='reply_logs' AND l.key=s.key
        WHERE s.stage=1 AND s.kind='reply_logs' AND json_extract(l.body,'$.reply_attempt_id') IS NOT NULL
        AND json_extract(l.body,'$.reply_attempt_id') IS NOT json_extract(s.body,'$.reply_attempt_id'))",[],|r|r.get(0))?;
    ensure!(!mismatch, "reply attempt changed in same epoch");
    // After rotation there are no stage-0 rows here. Never bind by numeric
    // server ID across different generations.
    let mut q = db.prepare(
        "SELECT s.key,json_extract(s.body,'$.reply_attempt_id')
        FROM records s JOIN reply_identity i ON i.stage=0 AND i.key=s.key
        WHERE s.stage=1 AND s.kind='reply_logs'
          AND json_extract(s.body,'$.reply_attempt_id')<>i.attempt",
    )?;
    let updates = q
        .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for (key, id) in updates {
        align_history(db, &key, &id)?;
    }
    Ok(())
}

// Only update the derived identity of retired copies. Never rewrite the
// evidence, or relabel an authoritative ID from a different generation.
fn align_history(db: &Connection, key: &str, id: &str) -> Result<()> {
    db.execute(
        "UPDATE reply_identity SET attempt=?1 WHERE stage>=2
        AND attempt=(SELECT attempt FROM reply_identity WHERE stage=0 AND key=?2)
        AND attempt<>?1 AND EXISTS(SELECT 1 FROM records r WHERE r.stage=reply_identity.stage
            AND r.kind='reply_logs' AND r.key=reply_identity.key
            AND json_type(r.body,'$.reply_attempt_id') IS NULL)",
        params![id, key],
    )?;
    Ok(())
}

pub(super) fn index_delta(db: &Connection, key: &str, v: &V) -> Result<()> {
    let id = explicit(v)?;
    if let Some(old) = lookup(db, "reply_logs", key)? {
        if let Some(prior) = explicit(&old)? {
            ensure!(Some(prior) == id, "reply attempt changed in same epoch");
            return Ok(());
        }
        if let Some(id) = id {
            align_history(db, key, id)?;
        }
    }
    if let Some(id) = id {
        db.execute("DELETE FROM reply_identity WHERE stage=0 AND key=?", [key])?;
        db.execute("INSERT INTO reply_identity VALUES(0,?,?)", params![key, id])?;
    }
    Ok(())
}

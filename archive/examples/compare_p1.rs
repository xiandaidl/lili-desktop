//! Offline conformance check. Read explicitly named JSON response bodies only.
//! No HTTP client, persistent database, message contents or identifiers in diagnostics.
use anyhow::{ensure, Context, Result};
use serde_json::Value;
use shanhe_archive::Archive;
use std::{ffi::OsString, fs};

fn replay(files: &[OsString], incremental: bool) -> Result<Archive> {
    let mut db = Archive::open(":memory:")?;
    let mut snapshots = 0;
    let mut changes = 0;
    let mut events = 0;
    let mut empty = false;
    for (i, file) in files.iter().enumerate() {
        let page: Value = serde_json::from_slice(
            &fs::read(file).with_context(|| format!("cannot read page {}", i + 1))?,
        )
        .with_context(|| format!("invalid JSON page {}", i + 1))?;
        match page["mode"].as_str() {
            Some("snapshot") => {
                ensure!(db.committed()?.is_none(), "unexpected second snapshot");
                let pending = db.pending()?;
                let after = pending.as_ref().map(|(_, p)| p.cursor.as_str());
                db.p1_snapshot(after, &page)
                    .with_context(|| format!("invalid snapshot page {}", i + 1))?;
                snapshots += 1;
            }
            Some("delta") if incremental => {
                db.p1_delta(&page)
                    .with_context(|| format!("invalid changes page {}", i + 1))?;
                let n = page["events"].as_array().context("events")?.len();
                events += n;
                changes += 1;
                empty = n == 0 && page["has_more"] == false;
            }
            _ => anyhow::bail!("unexpected response type at page {}", i + 1),
        }
    }
    ensure!(
        db.committed()?.is_some() && db.pending()?.is_none(),
        "incomplete snapshot"
    );
    if incremental {
        ensure!(
            events > 0 && empty,
            "require changes followed by a final empty poll"
        );
    }
    println!("snapshots={snapshots} changes={changes} events={events}");
    Ok(db)
}

fn compare(a: &Archive, b: &Archive) -> Result<()> {
    ensure!(
        a.committed()?.is_some() && a.committed()? == b.committed()?,
        "endpoints differ"
    );
    let mut mismatches = 0;
    let left_refs = a.p1_attachment_refs()?;
    let right_refs = b.p1_attachment_refs()?;
    let diff = left_refs.symmetric_difference(&right_refs).count();
    println!(
        "distinct_attachment_refs incremental={} full={} different={diff}",
        left_refs.len(),
        right_refs.len()
    );
    mismatches += diff;
    for kind in [
        "cards",
        "messages",
        "todos",
        "reply_logs",
        "category_corrections",
        "audit_logs",
        "attachments",
    ] {
        let left = a.all(kind)?;
        let key = match kind {
            "messages" => "message_id",
            "attachments" => "attachment_id",
            _ => "id",
        };
        let mut right = std::collections::HashMap::new();
        for row in b.all(kind)? {
            right.insert(row[key].clone(), row);
        }
        let total = right.len();
        let mut different = 0;
        let mut fields = std::collections::BTreeSet::new();
        for x in &left {
            let Some(y) = right.remove(&x[key]) else {
                different += 1;
                continue;
            };
            if x != &y {
                different += 1;
                for k in [x, &y]
                    .iter()
                    .flat_map(|row| row.as_object().into_iter().flat_map(|o| o.keys()))
                {
                    if x.get(k) != y.get(k)
                        && k.len() <= 48
                        && k.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
                    {
                        fields.insert(k.clone());
                    }
                }
            }
        }
        different += right.len();
        println!(
            "{kind} incremental={} full={total} different={different} fields={fields:?}",
            left.len()
        );
        mismatches += different;
    }
    ensure!(mismatches == 0, "snapshot and delta results differ");
    Ok(())
}

fn main() -> Result<()> {
    let files: Vec<_> = std::env::args_os().skip(1).collect();
    let mut groups = files.split(|s| s == "--against");
    let left = groups.next().context("missing pages")?;
    let right = groups
        .next()
        .context("expected: snapshot... delta... empty --against final_snapshot...")?;
    ensure!(groups.next().is_none(), "one --against separator required");
    let a = replay(left, true).context("incremental replay")?;
    let b = replay(right, false).context("final snapshot")?;
    compare(&a, &b)?;
    println!("PASS");
    Ok(())
}

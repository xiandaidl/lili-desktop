//! A browse-only catalogue. Backup files cannot establish a run or consent.
use super::*;

const MARKER: &str = "<!-- shanhe-history/v1 -->\n";

pub fn rebuild_history(root: &Path) -> Result<String, String> {
    build(root).map_err(|e| e.to_string())
}

pub(super) struct Item {
    pub file: String,
    pub id: String,
    pub recovered: bool,
    pub title: String,
    pub digest: String,
    end: String,
}

// The local ledger orders committed reports across manual and scheduled runs.
// Backups have no ledger. Never create one from the report files.
fn ledger(base: &Path) -> Result<std::collections::HashMap<String, (i64, Option<String>)>> {
    let path = index_path(base)?;
    if !path.try_exists()? {
        return Ok(Default::default());
    }
    let db = Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    db.execute_batch("PRAGMA trusted_schema=OFF;")?;
    let mut stmt = db.prepare("SELECT id,rowid,report FROM runs")?;
    let rows = stmt.query_map([], |r| Ok((r.get(0)?, (r.get(1)?, r.get(2)?))))?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}
pub(super) fn catalogue(base: &Path) -> Result<(Vec<Item>, usize)> {
    let dir = base.join("archive");
    normal(&dir, true)?;
    let recorded = ledger(base)?;
    let mut chosen = std::collections::BTreeMap::new();
    let mut invalid = 0;
    for entry in fs::read_dir(&dir)? {
        let entry = entry?;
        let Ok(file) = entry.file_name().into_string() else {
            continue;
        };
        let Some(stem) = file.strip_suffix(".md") else {
            continue;
        };
        let (id, recovered) = match stem.split_once("-recovered-") {
            Some((id, s))
                if s.len() == 16
                    && s.bytes()
                        .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()) =>
            {
                (id, true)
            }
            None => (stem, false),
            _ => continue,
        };
        if !is_valid_id(id) {
            continue;
        }
        let Ok(text) = read(&entry.path(), MAX_REPORT) else {
            invalid += 1;
            continue;
        };
        let Ok(p) = archived_period(id, &text) else {
            invalid += 1;
            continue;
        };
        let digest = sha(&text)?;
        let order = match recorded.get(id) {
            Some((order, Some(expected))) if *expected == digest => Some(*order),
            Some(_) if !recovered => {
                invalid += 1;
                continue;
            }
            _ => None,
        };
        let group = match p.kind.as_str() {
            "mday" | "day" => format!("day-{}", p.start),
            "mweek" | "week" => format!("week-{}", p.start),
            "mmonth" | "month" => format!("month-{}", p.start),
            _ => p.key.clone(),
        };
        let (_, rest) = id.split_once('-').unwrap();
        // Prefer local successes, then the widest coverage and highest
        // revision when restoring portable Markdown without its task index.
        let rank = (
            order,
            !recovered,
            p.end.clone(),
            rest[23..29].to_owned(),
            file.clone(),
        );
        let item = Item {
            file: file.clone(),
            id: id.to_owned(),
            recovered,
            title: p.title,
            end: p.end,
            digest,
        };
        if chosen.get(&group).is_none_or(|(old, _)| rank > *old) {
            chosen.insert(group, (rank, item));
        }
        ensure!(chosen.len() <= 10000, "历史报告超过一万份，请整理归档");
    }
    let mut items: Vec<_> = chosen.into_values().map(|(_, item)| item).collect();
    items.sort_by(|a, b| b.end.cmp(&a.end).then_with(|| b.id.cmp(&a.id)));
    Ok((items, invalid))
}

fn build(root: &Path) -> Result<String> {
    normal(root, true)?;
    let base = directory(root, "summary")?;
    directory(&base, "archive")?;
    let (items, invalid) = catalogue(&base)?;
    let mut body = format!(
        "{MARKER}# 工作总结历史\n\n共 {} 份。此目录只供查阅，恢复的报告不授予生成权限。\n\n",
        items.len()
    );
    for item in &items {
        let suffix = if item.recovered {
            " · 恢复副本"
        } else {
            ""
        };
        body.push_str(&format!(
            "- [{}{}](archive/{})\n",
            item.title, suffix, item.file
        ));
    }
    let target = base.join("history.md");
    let mut changed = true;
    if target.try_exists()? {
        let old = read(&target, MAX_INPUT)?;
        ensure!(
            old.starts_with(MARKER),
            "history.md 中有手工内容，已保留原文件"
        );
        changed = body != old;
    }
    if changed {
        crate::settings::replace(&base, "history.md", &body)?;
    }
    Ok(format!(
        "已核对 {} 份报告，未收录 {invalid} 份异常文件。\n{}",
        items.len(),
        target.display()
    ))
}

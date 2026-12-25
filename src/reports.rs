//! Local report exchange. The caller owns source access, consent and model execution.
use anyhow::{ensure, Context, Result};
use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};
use serde_json::json;
use std::{
    fs::{self, File, OpenOptions},
    io::{Read, Write},
    os::windows::fs::MetadataExt,
    path::{Path, PathBuf},
};
pub(crate) mod center;
#[path = "backup/digest.rs"]
mod digest;
mod history;
mod material;
mod period;
mod schedule;
mod temporary;
pub use history::rebuild_history;
pub use schedule::catch_up;
pub(crate) use temporary::record_generated;
#[cfg(test)]
mod tests;
use material::Materials;
use period::Period;

const MAX_REPORT: usize = 256 * 1024;
const MAX_INPUT: usize = 8 * 1024 * 1024;
const LIMIT: usize = 20000;
type Row = (String, String, String);

#[derive(Debug)]
struct MaterialLimit;
impl std::fmt::Display for MaterialLimit {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("本期材料超出单次分析容量，未截断记录。请缩短日期范围或减少来源。")
    }
}
impl std::error::Error for MaterialLimit {}

fn check_online_size(body: &str, manifest_bytes: usize) -> Result<()> {
    let max = crate::report_runner::MAX_MATERIAL;
    ensure!(
        body.len() <= max
            && manifest_bytes <= 1024 * 1024
            && serde_json::to_string(body)?.len() <= max + 16384,
        MaterialLimit
    );
    Ok(())
}

pub(crate) fn prepare(root: &Path, day: &str, rows: &[Row]) -> Result<String, String> {
    exchange(root, "day", day, "", Some(rows), false)
}
#[cfg(test)]
pub(crate) fn import(root: &Path, day: &str) -> Result<String, String> {
    exchange(root, "day", day, "", None, true)
}
pub(crate) fn import_checked(root: &Path, day: &str, rows: &[Row]) -> Result<String, String> {
    exchange(root, "day", day, "", Some(rows), true)
}
/// Validate a fresh snapshot before using a daily report in a longer period.
pub(crate) fn check_day(root: &Path, day: &str, rows: &[Row]) -> Result<(), String> {
    (|| -> Result<()> {
        normal(root, true)?;
        let base = root.join("summary");
        normal(&base, true)?;
        let path = index_path(&base)?;
        let db = Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        db.execute_batch("PRAGMA trusted_schema=OFF;")?;
        let p = Period::new(&db, "day", day, "")?;
        let r = latest(&db, &p.key)?.context("请先准备当日日报")?;
        let m = material::daily(day, rows)?;
        ensure!(
            r.scope == m.scope && r.digest == sha(&m.body)?,
            "日记范围或已选随笔已变化，请重新准备当日日报"
        );
        ensure!(r.entries == 0 || r.report.is_some(), "请先导入当日最新日报");
        Ok(())
    })()
    .map_err(|e| format!("{day} · {e}"))
}
pub(crate) fn prepare_period(
    root: &Path,
    kind: &str,
    start: &str,
    end_exclusive: &str,
) -> Result<String, String> {
    exchange(root, kind, start, end_exclusive, None, false)
}
pub(crate) fn import_period(
    root: &Path,
    kind: &str,
    start: &str,
    end_exclusive: &str,
) -> Result<String, String> {
    exchange(root, kind, start, end_exclusive, None, true)
}

fn index_path(base: &Path) -> Result<PathBuf> {
    for name in [
        "index.sqlite",
        "index.sqlite-journal",
        "index.sqlite-wal",
        "index.sqlite-shm",
    ] {
        let path = base.join(name);
        if path.try_exists()? {
            normal(&path, false)?;
        }
    }
    Ok(base.join("index.sqlite"))
}

fn open_index(base: &Path) -> Result<Connection> {
    let db = Connection::open(index_path(base)?)?;
    db.execute_batch(
        "PRAGMA trusted_schema=OFF;
        CREATE TABLE IF NOT EXISTS runs(
            period TEXT NOT NULL, revision INTEGER NOT NULL, id TEXT UNIQUE NOT NULL,
            digest TEXT NOT NULL, entries INTEGER NOT NULL, manifest TEXT NOT NULL,
            task TEXT NOT NULL, report TEXT, scope TEXT NOT NULL, created TEXT DEFAULT CURRENT_TIMESTAMP,
            PRIMARY KEY(period, revision));
        CREATE TABLE IF NOT EXISTS online_pending(id TEXT PRIMARY KEY,output_sha TEXT);",
    )?;
    temporary::recover(&db, base)?;
    Ok(db)
}

// A single writer reserves the next revision and publishes the run directory before
// committing it. Orphans after an interrupted write cannot become the latest run.
fn exchange(
    root: &Path,
    kind: &str,
    start: &str,
    end: &str,
    rows: Option<&[Row]>,
    importing: bool,
) -> Result<String, String> {
    (|| -> Result<_> {
        normal(root, true)?;
        let base = directory(root, "summary")?;
        let mut db = open_index(&base)?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let p = Period::new(&tx, kind, start, end)?;
        let old = latest(&tx, &p.key)?;
        let materials = if kind != "day" {
            Some(period::collect(&tx, &base, &p)?)
        } else {
            rows.map(|r| material::daily(start, r)).transpose()?
        };
        let message = if importing {
            let run = old.context("请先准备这段时间的总结材料")?;
            ensure!(run.entries != 0, "这段时间没有材料，已跳过");
            if let Some(m) = materials {
                ensure!(
                    run.digest == sha(&m.body)? && run.scope == m.scope,
                    "日记范围、已选随笔或下级报告已变化，请重新准备材料"
                );
            }
            accept(&tx, &base, &p, &run)?
        } else {
            publish(
                &tx,
                &base,
                &p,
                old,
                materials.context("缺少日记记录")?,
                false,
            )?
        };
        tx.commit()?;
        Ok(message)
    })()
    .map_err(|e| e.to_string())
}

struct Run {
    scope: String,
    rev: u32,
    id: String,
    digest: String,
    entries: usize,
    manifest: String,
    task: String,
    report: Option<String>,
}
fn latest(db: &Connection, key: &str) -> Result<Option<Run>> {
    let run = db
        .query_row(
            "SELECT revision,id,digest,entries,manifest,task,report,scope FROM runs
        WHERE period=?1 ORDER BY revision DESC LIMIT 1",
            [key],
            |r| {
                Ok(Run {
                    rev: r.get(0)?,
                    id: r.get(1)?,
                    digest: r.get(2)?,
                    entries: r.get(3)?,
                    manifest: r.get(4)?,
                    task: r.get(5)?,
                    report: r.get(6)?,
                    scope: r.get(7)?,
                })
            },
        )
        .optional()?;
    if let Some(r) = &run {
        ensure!(
            is_valid_id(&r.id)
                && r.id.starts_with(&format!("{key}-r{:06}-", r.rev))
                && r.entries <= LIMIT,
            "总结索引异常"
        );
    }
    Ok(run)
}
pub(crate) fn is_valid_id(id: &str) -> bool {
    let Some((kind, rest)) = id.split_once('-') else {
        return false;
    };
    matches!(
        kind,
        "day" | "week" | "month" | "semester" | "year" | "range" | "mday" | "mweek" | "mmonth"
    ) && rest.is_ascii()
        && rest.len() == 46
        && period::date_shape(&rest[..10])
        && &rest[10..11] == "-"
        && period::date_shape(&rest[11..21])
        && &rest[..10] < &rest[11..21]
        && &rest[21..23] == "-r"
        && rest[23..29].bytes().all(|c| c.is_ascii_digit())
        && &rest[23..29] != "000000"
        && &rest[29..30] == "-"
        && rest[30..]
            .bytes()
            .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
}
/// Standalone backup validation has no access to the original materials index.
pub(crate) fn validate_archived(id: &str, text: &str) -> Result<()> {
    archived_period(id, text).map(|_| ())
}
fn archived_period(id: &str, text: &str) -> Result<Period> {
    ensure!(
        is_valid_id(id) && text.len() <= MAX_REPORT && !text.contains('\r'),
        "归档编号或大小无效"
    );
    let (kind, rest) = id.split_once('-').context("归档编号无效")?;
    let db = Connection::open_in_memory()?;
    let period = Period::new(
        &db,
        kind,
        &rest[..10],
        if kind == "day" { "" } else { &rest[11..21] },
    )?;
    ensure!(period.end == rest[11..21], "归档周期无效");
    let hash = text
        .lines()
        .next()
        .and_then(|s| s.split_ascii_whitespace().nth(3))
        .context("缺少材料摘要")?;
    ensure!(
        hash.len() == 64
            && hash
                .bytes()
                .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase()),
        "材料摘要格式无效"
    );
    material::validate_text(&period, id, hash, LIMIT, text)?;
    Ok(period)
}
fn sha(data: &str) -> Result<String> {
    digest::sha(data.as_bytes())
}
fn normal(path: &Path, dir: bool) -> Result<()> {
    let m = fs::symlink_metadata(path)?;
    ensure!(
        m.file_attributes() & 0x400 == 0 && if dir { m.is_dir() } else { m.is_file() },
        "总结路径类型异常或含重解析点"
    );
    Ok(())
}
fn directory(parent: &Path, name: &str) -> Result<PathBuf> {
    let path = parent.join(name);
    if !path.try_exists()? {
        fs::create_dir(&path)?;
    }
    normal(&path, true)?;
    Ok(path)
}
fn read(path: &Path, max: usize) -> Result<String> {
    normal(path, false)?;
    let mut text = String::new();
    File::open(path)?
        .take((max + 1) as u64)
        .read_to_string(&mut text)
        .context("总结文件不是有效的 UTF-8 文本")?;
    ensure!(text.len() <= max, "总结文件超出大小限制");
    Ok(text)
}
fn write(path: &Path, text: &str) -> Result<()> {
    let mut f = OpenOptions::new().write(true).create_new(true).open(path)?;
    f.write_all(text.as_bytes())?;
    f.sync_all()?;
    Ok(())
}
fn verify(base: &Path, r: &Run) -> Result<PathBuf> {
    let input = base.join("input");
    normal(&input, true)?;
    let path = input.join(&r.id);
    normal(&path, true)?;
    for (name, expected) in [
        ("manifest.json", &r.manifest),
        ("materials.md", &r.digest),
        ("task.md", &r.task),
    ] {
        ensure!(
            sha(&read(&path.join(name), MAX_INPUT)?)? == *expected,
            "材料包已变化，停止使用本次任务"
        );
    }
    Ok(path)
}
fn publish(
    db: &Connection,
    base: &Path,
    p: &Period,
    old: Option<Run>,
    m: Materials,
    online: bool,
) -> Result<String> {
    let hash = sha(&m.body)?;
    let count = m.refs.len();
    let skip = format!("{}没有可用记录，已跳过，未生成任务。", p.title);
    if let Some(r) = &old {
        if !online && r.digest == hash && r.scope == m.scope {
            if count == 0 {
                return Ok(skip);
            }
            let path = verify(base, r)?;
            return Ok(format!(
                "材料未变化，沿用第 {} 版。请先检查脱敏结果，再按 task.md 操作。\n{}",
                r.rev,
                path.display()
            ));
        }
    }
    let rev = old.as_ref().map_or(1, |r| r.rev + 1);
    let nonce: String = db.query_row("SELECT lower(hex(randomblob(8)))", [], |row| row.get(0))?;
    let id = format!("{}-r{rev:06}-{nonce}", p.key);
    ensure!(is_valid_id(&id), "总结版本编号无效");
    let task = material::instructions(p, &id, &hash);
    let manifest = serde_json::to_string_pretty(&json!({
        "schema":1,"run_id":id,"revision":rev,"period":p.kind,"start":p.start,
        "end_exclusive":p.end,"timezone":"Asia/Shanghai","materials_sha256":hash,
        "redaction":"local-v1","coverage":m.coverage,"references":m.refs,
        "parent":old.as_ref().map(|r| &r.id)
    }))?;
    ensure!(
        count <= LIMIT && m.body.len() <= MAX_INPUT && manifest.len() <= MAX_INPUT,
        MaterialLimit
    );
    if online && count != 0 {
        check_online_size(&m.body, manifest.len())?;
        db.execute("INSERT INTO online_pending(id) VALUES(?1)", [&id])?;
    }
    let message = if count == 0 {
        skip
    } else {
        let input = directory(base, "input")?;
        let tmp = input.join(format!(".{id}.tmp"));
        fs::create_dir(&tmp)?;
        write(&tmp.join("materials.md"), &m.body)?;
        write(&tmp.join("manifest.json"), &manifest)?;
        write(&tmp.join("task.md"), &task)?;
        let out = directory(base, "output")?;
        fs::create_dir(out.join(&id))?;
        let final_dir = input.join(&id);
        fs::rename(&tmp, &final_dir)?;
        format!(
            "{}第 {rev} 版，共 {count} 条。仅存本机，请先检查脱敏结果，再按 task.md 操作。\n{}",
            p.title,
            final_dir.display()
        )
    };
    db.execute(
        "INSERT INTO runs(period,revision,id,digest,entries,manifest,task,scope)
        VALUES(?1,?2,?3,?4,?5,?6,?7,?8)",
        params![
            p.key,
            rev,
            id,
            hash,
            count,
            sha(&manifest)?,
            sha(&task)?,
            m.scope
        ],
    )?;
    // Retire only application-generated excerpts. Never delete edited files or old reports.
    if let Some(r) = old.filter(|r| {
        r.entries > 0
            && (!(matches!(p.kind.as_str(), "range" | "mday" | "mweek" | "mmonth"))
                || r.report.is_none())
    }) {
        if let Ok(path) = verify(base, &r) {
            fs::remove_file(path.join("materials.md"))?;
        }
    }
    Ok(message)
}
fn archive(base: &Path, r: &Run) -> Result<PathBuf> {
    Ok(directory(base, "archive")?.join(format!("{}.md", r.id)))
}
fn checked_report(base: &Path, r: &Run) -> Result<String> {
    let hash = r.report.as_ref().context("请先导入对应报告")?;
    let text = read(&archive(base, r)?, MAX_REPORT)?;
    ensure!(
        sha(&text)? == *hash,
        "归档报告有改动，已保留原文件，未继续汇总"
    );
    Ok(text)
}
fn accept(db: &Connection, base: &Path, p: &Period, r: &Run) -> Result<String> {
    let target = archive(base, r)?;
    if r.report.is_some() {
        checked_report(base, r)?;
        return Ok(format!("本版已导入，未重复写入。\n{}", target.display()));
    }
    verify(base, r)?;
    let parent = base.join("output");
    normal(&parent, true)?;
    let output = parent.join(&r.id);
    normal(&output, true)?;
    let path = output.join("report.md");
    ensure!(path.try_exists()?, "请将本版报告保存到\n{}", path.display());
    let text = read(&path, MAX_REPORT)?
        .trim_start_matches('\u{feff}')
        .replace("\r\n", "\n");
    material::validate(p, r, &text)?;
    let hash = sha(&text)?;
    if target.try_exists()? {
        ensure!(
            read(&target, MAX_REPORT)? == text,
            "同名归档已有不同内容，未覆盖"
        );
    } else {
        // Use exclusive creation on Windows. No reader can back up a partially
        // written report or replace it before the initial sync completes.
        use std::os::windows::fs::OpenOptionsExt;
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .share_mode(0)
            .open(&target)
            .context("无法新建归档报告，请检查目录权限或同名文件")?;
        if let Err(e) = file
            .write_all(text.as_bytes())
            .and_then(|_| file.sync_all())
        {
            drop(file);
            let _ = fs::remove_file(&target);
            return Err(e).context("报告未能完整写入");
        }
    }
    db.execute("UPDATE runs SET report=?1 WHERE id=?2", params![hash, r.id])?;
    db.execute("DELETE FROM online_pending WHERE id=?1", [&r.id])?;
    Ok(format!(
        "{}第 {} 版已导入。\n{}",
        p.title,
        r.rev,
        target.display()
    ))
}

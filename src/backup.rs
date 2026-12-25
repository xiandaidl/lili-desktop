//! Local, per-database consistent production snapshots. Never enumerate the user profile.
use anyhow::{ensure, Context, Result};
use rusqlite::{
    backup::{Backup, StepResult},
    Connection, OpenFlags,
};
use serde_json::{json, Value};
use std::{
    fs::{self, File, OpenOptions},
    io::Write,
    os::windows::fs::{MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
mod digest;
pub(crate) mod drive;
mod recovery;
mod summaries;
pub use recovery::{check_restore, recover, restore};
#[cfg(test)]
mod tests;

const SETTINGS: usize = 3;
pub(crate) const PATHS: [&str; 4] = [
    "notes.sqlite",
    "production-readonly/desktop_demo_archive_01/journal-readonly.sqlite",
    "production/desktop_demo_tasks_rw_01/tasks-rw.sqlite",
    "office-settings.json",
];
const NAMES: [&str; 4] = [
    "notes.sqlite",
    "journal-readonly.sqlite",
    "tasks-rw.sqlite",
    "office-settings.json",
];
fn settings(path: &Path) -> Result<Value> {
    normal(path, false)?;
    ensure!(path.metadata()?.len() <= 16384, "偏好设置文件过大");
    let v: Value = serde_json::from_slice(&fs::read(path)?)?;
    ensure!(
        matches!(v["weather"].as_str(), Some("auto" | "cache" | "manual"))
            && v["center"].is_boolean()
            && v["follow"].is_boolean(),
        "偏好设置格式无效"
    );
    Ok(json!({"weather":v["weather"],"center":v["center"],"follow":v["follow"]}))
}
const SIDES: [&str; 4] = ["", "-wal", "-shm", "-journal"];
const ACTIVE: &str = ".shanhe-restore-active";
fn stamp() -> Result<String> {
    Ok(format!(
        "{:020}",
        SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos()
    ))
}
fn normal(p: &Path, dir: bool) -> Result<()> {
    let m = fs::symlink_metadata(p)?;
    ensure!(
        m.file_attributes() & 0x400 == 0 && if dir { m.is_dir() } else { m.is_file() },
        "备份路径类型异常或存在重解析点：{}",
        p.display()
    );
    Ok(())
}
fn live(root: &Path, i: usize) -> Result<PathBuf> {
    let mut path = root.to_owned();
    for c in PATHS[i].split('/') {
        path.push(c);
        if path.try_exists()? {
            normal(&path, c != NAMES[i])?;
        }
    }
    Ok(path)
}
fn lock(dir: &Path, name: &str) -> Result<File> {
    let path = dir.join(name);
    if path.try_exists()? {
        normal(&path, false)?;
    }
    OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .share_mode(0)
        .open(path)
        .context("备份、恢复或同步正在使用该目录，请关闭其他实例后重试")
}
fn durable(path: &Path, data: &[u8]) -> Result<()> {
    let mut f = File::create_new(path)?;
    f.write_all(data)?;
    f.sync_all()?;
    Ok(())
}
fn fingerprint(path: &Path) -> Result<Value> {
    normal(path, false)?;
    let f = File::open(path)?;
    Ok(json!({"bytes":f.metadata()?.len(),"sha256":digest::sha(f)?}))
}
fn seal(dir: &Path, value: Value) -> Result<()> {
    let data = serde_json::to_vec_pretty(&value)?;
    ensure!(
        data.len() <= 4 * 1024 * 1024,
        "清单过大，未提交不完整的恢复点"
    );
    durable(&dir.join("manifest.json"), &data)?;
    durable(
        &dir.join("manifest.sha256"),
        digest::sha(&data[..])?.as_bytes(),
    )
}
fn unseal(dir: &Path) -> Result<Value> {
    normal(dir, true)?;
    let load = |name: &str| -> Result<Vec<u8>> {
        let p = dir.join(name);
        normal(&p, false)?;
        let limit = if name == "manifest.json" {
            4 * 1024 * 1024
        } else {
            64
        };
        ensure!(p.metadata()?.len() <= limit, "备份清单过大");
        Ok(fs::read(p)?)
    };
    let bytes = load("manifest.json")?;
    ensure!(
        digest::sha(&bytes[..])?.as_bytes() == load("manifest.sha256")?,
        "备份清单校验失败"
    );
    Ok(serde_json::from_slice(&bytes)?)
}
fn ro(p: &Path) -> Result<Connection> {
    normal(p, false)?;
    let db = Connection::open_with_flags(p, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    db.busy_timeout(Duration::from_secs(2))?;
    db.execute_batch("PRAGMA trusted_schema=OFF; PRAGMA query_only=ON;")?;
    Ok(db)
}
fn validate(db: &Connection, i: usize) -> Result<()> {
    let tables = match i {
        0 => "notes",
        1 => "sandbox progress records excluded archive_epochs reply_identity",
        _ => "sandbox baseline tasks catalog identity_map pending",
    };
    let mut stmt = db.prepare(
        "SELECT name FROM sqlite_schema WHERE type='table' AND name NOT LIKE 'sqlite_%'",
    )?;
    let actual = stmt
        .query_map([], |r| r.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let has_events = i == 2 && actual.iter().any(|s| s == "task_events");
    ensure!(
        actual.len() == tables.split_whitespace().count() + usize::from(has_events)
            && tables
                .split_whitespace()
                .all(|s| actual.iter().any(|a| a == s)),
        "{} 表结构与正式库不符",
        NAMES[i]
    );
    ensure!(
        !db.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='trigger')",
            [],
            |r| r.get::<_, bool>(0)
        )?,
        "不支持带触发器的备份"
    );
    if i != 0 {
        let client = if i == 1 {
            "desktop_demo_archive_01"
        } else {
            "desktop_demo_tasks_rw_01"
        };
        ensure!(
            db.query_row(
                "SELECT client=?1 AND origin=?2 FROM sandbox WHERE k=1",
                (client, crate::isolation::PROD),
                |r| r.get::<_, bool>(0)
            )?,
            "非正式库或绑定不一致"
        );
    }
    match i {
        0 => {
            db.prepare("SELECT id,revision,text,pinned,include,draft,updated,deleted FROM notes")?;
        }
        1 => {
            ensure!(
                db.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))? == 3,
                "归档版本不兼容"
            );
            db.prepare("SELECT stage,kind,key,body FROM records")?;
            db.prepare("SELECT slot,epoch,cursor,seq,snapshot FROM progress")?;
        }
        _ => {
            if has_events {
                db.prepare("SELECT seq,list,id,revision,kind,title,detail,source_at,observed_at,at FROM task_events")?;
            }
            db.prepare(
                "SELECT k,list,title,notes,due,done,deleted,active,selected FROM projected",
            )?;
            ensure!(!db.query_row("SELECT EXISTS(SELECT 1 FROM pending)",[],|r|r.get::<_,bool>(0))?,
                "Google Tasks 存在未完成写入，请先同步或处理队列。为避免覆盖或重放旧操作，已拒绝备份或恢复");
        }
    }
    ensure!(
        db.query_row("PRAGMA integrity_check", [], |r| r.get::<_, String>(0))? == "ok",
        "{} 完整性校验失败",
        NAMES[i]
    );
    ensure!(
        !db.prepare("PRAGMA foreign_key_check")?.exists([])?,
        "外键校验失败"
    );
    Ok(())
}
fn snapshot(src: &Path, dst: &Path, i: usize) -> Result<()> {
    let from = ro(src)?;
    File::create_new(dst)?;
    let mut to = Connection::open(dst)?;
    {
        let copy = Backup::new(&from, &mut to)?;
        let start = Instant::now();
        loop {
            match copy.step(256)? {
                StepResult::Done => break,
                StepResult::More => {}
                _ => std::thread::sleep(Duration::from_millis(30)),
            }
            ensure!(
                start.elapsed() < Duration::from_secs(120),
                "在线备份超时，请稍后重试"
            );
        }
    }
    let mode: String = to.query_row("PRAGMA journal_mode=DELETE", [], |r| r.get(0))?;
    ensure!(mode == "delete", "无法生成独立数据库");
    validate(&to, i)?;
    to.close().map_err(|(_, e)| e)?;
    OpenOptions::new().write(true).open(dst)?.sync_all()?;
    Ok(())
}
fn point_info(dir: &Path, full: bool) -> Result<(String, bool, Vec<usize>, Value)> {
    inspect_point(dir, dir.file_name().context("恢复点名称无效")?, full)
}
fn inspect_point(
    dir: &Path,
    expected: &std::ffi::OsStr,
    full: bool,
) -> Result<(String, bool, Vec<usize>, Value)> {
    let m = unseal(dir)?;
    summaries::omissions(&m)?;
    let stamp = m["stamp"].as_str().context("缺少备份时间")?;
    let day = m["day"].as_str().context("缺少本地日期")?;
    let daily = m["daily"].as_bool().context("缺少备份类型")?;
    ensure!(
        stamp.len() == 20
            && day.len() == 8
            && stamp.bytes().chain(day.bytes()).all(|b| b.is_ascii_digit()),
        "无效备份时间"
    );
    let name = point_name(day, daily, stamp);
    let with_reports = m["format"] == "shanhe-local-v2";
    ensure!(
        (with_reports || m["format"] == "shanhe-local-v1")
            && m.get("reports").is_some() == with_reports
            && expected == std::ffi::OsStr::new(&name),
        "恢复点标识与清单不一致"
    );
    let files = m["files"].as_object().context("缺少文件清单")?;
    ensure!(
        fs::read_dir(dir)?
            .collect::<std::io::Result<Vec<_>>>()?
            .len()
            == files.len() + 2 + usize::from(with_reports),
        "备份中含未知文件或日志"
    );
    ensure!(
        files.keys().all(|k| NAMES.contains(&k.as_str())),
        "备份包含非白名单文件"
    );
    let mut ids = vec![];
    for (i, n) in NAMES.iter().enumerate() {
        if (i == 0 || i == SETTINGS) && !files.contains_key(*n) {
            continue;
        }
        let entry = files.get(*n).context("缺少正式数据库")?;
        let path = dir.join(n);
        normal(&path, false)?;
        ensure!(
            entry["bytes"] == path.metadata()?.len()
                && entry["sha256"].as_str().is_some_and(|s| s.len() == 64),
            "{} 文件长度或摘要异常",
            n
        );
        if full {
            ensure!(&fingerprint(&path)? == entry, "{} 摘要不匹配，拒绝恢复", n);
            if i == SETTINGS {
                ensure!(
                    settings(&path)? == serde_json::from_slice::<Value>(&fs::read(&path)?)?,
                    "备份含未授权的设置项"
                );
            } else {
                validate(&ro(&path)?, i)?;
            }
        }
        ids.push(i);
    }
    ensure!(files.len() == ids.len(), "备份文件清单不一致");
    if with_reports {
        summaries::verify(dir, &m["reports"], full)?;
    }
    Ok((stamp.to_owned(), daily, ids, m))
}
fn point_name(day: &str, daily: bool, stamp: &str) -> String {
    format!(
        "SHYJ-{}-{day}-{stamp}",
        if daily { "daily" } else { "manual" }
    )
}
fn points(base: &Path) -> Result<Vec<(String, bool, PathBuf)>> {
    let mut out = vec![];
    if !base.try_exists()? {
        return Ok(out);
    }
    for e in fs::read_dir(base)? {
        let e = e?;
        if !e.file_name().to_string_lossy().starts_with("SHYJ-") {
            continue;
        }
        if let Ok((t, d, _, _)) = point_info(&e.path(), false) {
            out.push((t, d, e.path()));
        }
    }
    out.sort_unstable_by(|a, b| b.0.cmp(&a.0));
    Ok(out)
}
pub fn list(base: &Path) -> Result<Vec<PathBuf>> {
    Ok(points(base)?.into_iter().map(|p| p.2).collect())
}
pub(crate) fn partial_warning(point: &Path) -> Result<Option<String>> {
    let count = summaries::omissions(&unseal(point)?)?;
    Ok((count > 0).then(|| {
        format!(
            "部分成功，{count} 份总结未通过读取或校验，漏备文件见 manifest.json 的 omitted_reports"
        )
    }))
}

#[allow(dead_code)]
pub fn create(root: &Path, base: &Path, daily: bool) -> Result<PathBuf> {
    Ok(create_detailed(root, base, daily)?.0)
}
pub(crate) fn create_detailed(
    root: &Path,
    base: &Path,
    daily: bool,
) -> Result<(PathBuf, Option<String>)> {
    let t = unsafe { windows::Win32::System::SystemInformation::GetLocalTime() };
    let point = create_day(
        root,
        base,
        daily,
        &format!("{:04}{:02}{:02}", t.wYear, t.wMonth, t.wDay),
    )?;
    // The independent local snapshot and its rotation always commit first.
    // Drive errors are visible through drive::status and cannot undo the point.
    let mut warning = partial_warning(&point)?;
    if let Err(error) = drive::mirror(root, &point) {
        let message = format!("本地已保存，镜像未完成 · {error}");
        warning = Some(match warning {
            Some(w) => format!("{w}。{message}"),
            None => message,
        });
    }
    Ok((point, warning))
}
fn create_day(root: &Path, base: &Path, daily: bool, day: &str) -> Result<PathBuf> {
    normal(root, true)?;
    let _source = lock(root, ".shanhe-backup.lock")?;
    ensure!(
        !root.join(ACTIVE).try_exists()?,
        "上次恢复中断，请先执行恢复保护"
    );
    fs::create_dir_all(base)?;
    normal(base, true)?;
    let _target = lock(base, ".shanhe-points.lock")?;
    let previous = points(base)?;
    if daily {
        for (_, d, path) in &previous {
            if *d
                && path
                    .file_name()
                    .unwrap()
                    .to_string_lossy()
                    .starts_with(&format!("SHYJ-daily-{day}-"))
                && point_info(path, true).is_ok()
            {
                return Ok(path.clone());
            }
        }
    }
    let ts = stamp()?;
    let name = point_name(day, daily, &ts);
    let temp = base.join(format!(".partial-{ts}"));
    let dest = base.join(&name);
    fs::create_dir(&temp)?;
    let result = (|| -> Result<()> {
        let mut files = json!({});
        for i in [2, 1, 0] {
            let src = live(root, i)?;
            if i == 0 && !src.try_exists()? {
                ensure!(
                    SIDES[1..]
                        .iter()
                        .all(|s| !root.join(format!("notes.sqlite{s}")).exists()),
                    "随笔库缺失且残留日志"
                );
                continue;
            }
            let dst = temp.join(NAMES[i]);
            snapshot(&src, &dst, i)
                .map_err(|e| anyhow::anyhow!("备份 {} 失败：{e:#}", NAMES[i]))?;
            files[NAMES[i]] = fingerprint(&dst)?;
        }
        let prefs = live(root, SETTINGS)?;
        if prefs.try_exists()? {
            let dst = temp.join(NAMES[SETTINGS]);
            durable(&dst, &serde_json::to_vec(&settings(&prefs)?)?)?;
            files[NAMES[SETTINGS]] = fingerprint(&dst)?;
        }
        let mut manifest =
            json!({"format":"shanhe-local-v1","day":day,"stamp":ts,"daily":daily,"files":files});
        summaries::save(root, &temp, &mut manifest)?;
        seal(&temp, manifest)?;
        inspect_point(&temp, name.as_ref(), true).context("备份提交前完整校验失败")?;
        ensure!(!dest.try_exists()?, "备份名称冲突");
        fs::rename(&temp, &dest)?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_dir_all(&temp);
    }
    result?;
    if daily {
        let mut kept = 1;
        for (_, d, path) in previous {
            if !d {
                continue;
            }
            let Ok((_, true, ids, manifest)) = point_info(&path, true) else {
                continue;
            };
            if kept < 7 {
                kept += 1;
                continue;
            }
            let retired = base.join(format!(".retired-{}", stamp()?));
            fs::rename(&path, &retired)?;
            if let Some(reports) = manifest.get("reports") {
                summaries::discard(&retired, reports)?;
            }
            for i in ids {
                fs::remove_file(retired.join(NAMES[i]))?;
            }
            for n in ["manifest.json", "manifest.sha256"] {
                fs::remove_file(retired.join(n))?;
            }
            fs::remove_dir(retired)?;
        }
    }
    Ok(dest)
}

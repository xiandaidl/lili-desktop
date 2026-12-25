//! Only standalone, validated archive editions. Never traverse input/output,
//! source caches or the local index. Restoring a file does not publish a run.
use super::*;
use std::io::Read;
use windows::{core::HSTRING, Win32::Storage::FileSystem::MoveFileW};

const DIR: &str = "reports";
const MAX_SIZE: u64 = 256 * 1024;
const MAX_COUNT: usize = 10000;
type Entries = serde_json::Map<String, Value>;

fn archive(root: &Path, create: bool) -> Result<PathBuf> {
    let mut dir = root.to_owned();
    for part in ["summary", "archive"] {
        dir.push(part);
        if !dir.try_exists()? {
            if !create {
                return Ok(root.join("summary/archive"));
            }
            fs::create_dir(&dir)?;
        }
        normal(&dir, true)?;
    }
    Ok(dir)
}

fn hex(s: &str, n: usize) -> bool {
    s.len() == n
        && s.bytes()
            .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
}

// Paths from a manifest are never joined without first matching this grammar.
fn id(name: &str) -> Option<&str> {
    let stem = name.strip_suffix(".md")?;
    let run = match stem.split_once("-recovered-") {
        Some((run, suffix)) if hex(suffix, 16) => run,
        Some(_) => return None,
        None => stem,
    };
    crate::reports::is_valid_id(run).then_some(run)
}

pub(super) fn entries(value: &Value) -> Result<&Entries> {
    let map = value.as_object().context("无效的总结清单")?;
    ensure!((1..=MAX_COUNT).contains(&map.len()), "总结份数异常");
    for (name, data) in map {
        ensure!(
            id(name).is_some()
                && data["bytes"]
                    .as_u64()
                    .is_some_and(|n| n > 0 && n <= MAX_SIZE)
                && data["sha256"].as_str().is_some_and(|s| hex(s, 64)),
            "总结清单含非法文件名、长度或摘要"
        );
    }
    Ok(map)
}

fn read(dir: &Path, name: &str) -> Result<String> {
    let run = id(name).context("无效的总结版本号")?;
    let path = dir.join(name);
    normal(&path, false)?;
    let mut text = String::new();
    File::open(path)?
        .take(MAX_SIZE + 1)
        .read_to_string(&mut text)?;
    ensure!(text.len() as u64 <= MAX_SIZE, "归档总结过大");
    crate::reports::validate_archived(run, &text)?;
    Ok(text)
}
fn info(text: &str) -> Result<Value> {
    Ok(json!({"bytes":text.len(),"sha256":digest::sha(text.as_bytes())?}))
}

// The exclusion list contains edition names only. Never record the rejected
// text or validator's error message, and never interpret omissions as paths.
pub(super) fn omissions(manifest: &Value) -> Result<usize> {
    let Some(value) = manifest.get("omitted_reports") else {
        return Ok(0);
    };
    let list = value.as_array().context("漏备总结清单类型无效")?;
    let mut seen = std::collections::BTreeSet::new();
    ensure!((1..=MAX_COUNT).contains(&list.len()), "漏备总结数量异常");
    for entry in list {
        let name = entry.as_str().context("漏备总结名称无效")?;
        ensure!(
            id(name).is_some() && seen.insert(name) && manifest["reports"].get(name).is_none(),
            "漏备总结清单含非法、重复或已备份项"
        );
    }
    Ok(list.len())
}

pub(super) fn save(root: &Path, point: &Path, manifest: &mut Value) -> Result<()> {
    let src = archive(root, false)?;
    if !src.try_exists()? {
        return Ok(());
    }
    let dir = point.join(DIR);
    let mut out = Entries::new();
    let mut omitted = Vec::new();
    for entry in fs::read_dir(&src)? {
        let Ok(name) = entry?.file_name().into_string() else {
            continue;
        };
        if id(&name).is_none() {
            continue;
        }
        ensure!(out.len() < MAX_COUNT, "归档总结数量超过上限，未截断备份");
        let text = match read(&src, &name) {
            Ok(text) => text,
            Err(_) => {
                ensure!(omitted.len() < MAX_COUNT, "漏备总结清单超出上限");
                omitted.push(name);
                continue;
            }
        };
        if out.is_empty() {
            fs::create_dir(&dir)?;
        }
        durable(&dir.join(&name), text.as_bytes())?;
        out.insert(name, info(&text)?);
    }
    if !out.is_empty() {
        manifest["format"] = json!("shanhe-local-v2");
        manifest["reports"] = Value::Object(out);
    }
    if !omitted.is_empty() {
        omitted.sort_unstable();
        manifest["omitted_reports"] = json!(omitted);
    }
    Ok(())
}

pub(super) fn verify(point: &Path, reports: &Value, full: bool) -> Result<()> {
    let map = entries(reports)?;
    let dir = point.join(DIR);
    normal(&dir, true)?;
    let mut count = 0;
    for file in fs::read_dir(&dir)? {
        let file = file?;
        let name = file.file_name();
        let name = name.to_str().context("总结名称无效")?;
        let hash = map.get(name).context("总结备份中有未知文件")?;
        normal(&file.path(), false)?;
        ensure!(hash["bytes"] == file.metadata()?.len(), "总结长度不匹配");
        if full {
            ensure!(info(&read(&dir, name)?)? == *hash, "归档总结校验失败");
        }
        count += 1;
    }
    ensure!(count == map.len(), "归档总结缺失");
    Ok(())
}

// An existing manual edition always wins its filename. A deterministic
// alternate name makes a second restore of the same point a no-op.
pub(super) fn stage(
    root: &Path,
    point: &Path,
    temp: Option<&Path>,
    reports: &Value,
) -> Result<Option<Value>> {
    let live = archive(root, false)?;
    let mut add = Entries::new();
    let src = point.join(DIR);
    normal(&src, true)?;
    for (name, hash) in entries(reports)? {
        let alt = format!(
            "{}-recovered-{}.md",
            id(name).unwrap(),
            &hash["sha256"].as_str().unwrap()[..16]
        );
        let mut dest = name;
        if let Some(existing) = super::recovery::existing(&live.join(name))? {
            if existing == *hash {
                continue;
            }
            dest = &alt;
            if let Some(other) = super::recovery::existing(&live.join(dest))? {
                ensure!(other == *hash, "总结副本已被编辑，已保留原稿并停止恢复");
                continue;
            }
        }
        if let Some(existing) = add.get(dest) {
            ensure!(existing == hash, "总结副本名称冲突");
            continue;
        }
        if let Some(temp) = temp {
            let text = read(&src, name)?;
            ensure!(info(&text)? == *hash, "恢复期间归档总结已变化");
            let dir = temp.join("new").join(DIR);
            if add.is_empty() {
                fs::create_dir(&dir)?;
            }
            durable(&dir.join(dest), text.as_bytes())?;
        }
        add.insert(dest.clone(), hash.clone());
    }
    Ok((!add.is_empty()).then_some(Value::Object(add)))
}

// MoveFileW refuses to replace a file even if it appears after preflight.
pub(super) fn move_new(from: &Path, to: &Path) -> Result<()> {
    // Rust's filesystem calls already handle long paths. Give MoveFileW the
    // same verbatim absolute paths for long user profiles and conflict names.
    let absolute = |path: &Path| -> Result<PathBuf> {
        Ok(fs::canonicalize(path.parent().context("缺少总结目录")?)?
            .join(path.file_name().context("缺少总结文件名")?))
    };
    let (from, to) = (absolute(from)?, absolute(to)?);
    unsafe {
        MoveFileW(
            &HSTRING::from(from.as_os_str()),
            &HSTRING::from(to.as_os_str()),
        )
        .context("移动文件或目录失败，未覆盖同名目标")?;
    }
    Ok(())
}
pub(super) fn apply(root: &Path, temp: &Path, reports: &Value, rollback: bool) -> Result<()> {
    let map = entries(reports)?;
    let dir = temp.join("new").join(DIR);
    let phase = if rollback {
        "回滚总结"
    } else {
        "恢复总结"
    };
    recovery::step(phase, &dir, || normal(&dir, true))?;
    let live = recovery::step(phase, Path::new("archive"), || archive(root, !rollback))?;
    for (name, hash) in map {
        let staged = dir.join(name);
        let target = live.join(name);
        recovery::step(phase, &target, || {
            if rollback {
                // A still-staged file was never installed. Preserve any user edits
                // made since the interruption, including deletions.
                if !staged.try_exists()?
                    && super::recovery::existing(&target)?.as_ref() == Some(hash)
                {
                    move_new(&target, &staged)?;
                }
            } else {
                ensure!(fingerprint(&staged)? == *hash, "暂存总结校验失败");
                move_new(&staged, &target)?;
            }
            Ok(())
        })?;
        if !rollback {
            ensure!(
                recovery::step("核验恢复总结", &target, || fingerprint(&target))? == *hash,
                "恢复后总结校验失败"
            );
        }
    }
    Ok(())
}

pub(super) fn discard(parent: &Path, reports: &Value) -> Result<()> {
    let dir = parent.join(DIR);
    normal(&dir, true)?;
    for (name, hash) in entries(reports)? {
        let path = dir.join(name);
        if path.try_exists()? && fingerprint(&path)? == *hash {
            fs::remove_file(path)?;
        }
    }
    fs::remove_dir(dir)?;
    Ok(())
}

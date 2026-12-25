//! Optional, user-selected local sync directory. No Drive API or credentials.
//! A verified file on disk is not evidence of successful remote synchronization.
//! The normal recovery workflow remains a separate, explicitly confirmed action.
use super::*;
use std::collections::BTreeMap;
use std::path::{Component, Prefix};
use std::sync::Mutex;
mod package;
mod protect;

const CONFIG: &str = "drive-backup-v1.json";
const LOCK: &str = ".shanhe-drive.lock";
const DIR: &str = "Shanhe-Encrypted";
const OFF: &str = "Google Drive 镜像未开启";

// Point name -> (digest of the verified manifest, next UTC second, attempts).
// Do not persist arbitrary source paths. A retry can only read the actual
// local backup directory, and only upload the exact point originally queued.
type Pending = BTreeMap<String, (String, u64, u32)>;
static NEXT: Mutex<BTreeMap<PathBuf, u64>> = Mutex::new(BTreeMap::new());
fn clock() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}
fn remember(root: &Path, pending: &Pending) {
    if let Ok(mut cache) = NEXT.lock() {
        cache.insert(
            root.to_owned(),
            pending.values().map(|p| p.1).min().unwrap_or(u64::MAX),
        );
    }
}
/// UI-safe. On the first poll only, wake a worker to read the persisted queue.
pub(crate) fn retry_due(root: &Path) -> bool {
    NEXT.try_lock()
        .is_ok_and(|cache| cache.get(root).is_none_or(|&t| t <= clock()))
}
fn config(root: &Path) -> Result<Option<(PathBuf, String, Pending)>> {
    let path = root.join(CONFIG);
    if !path.try_exists()? {
        return Ok(None);
    }
    normal(&path, false)?;
    ensure!(path.metadata()?.len() <= 1024 * 1024, "同步盘设置异常");
    let v: Value = serde_json::from_slice(&fs::read(path)?)?;
    ensure!(v["version"] == 1, "同步盘设置版本不兼容");
    let path = PathBuf::from(v["dir"].as_str().context("同步盘目录未指定")?);
    ensure!(path.ends_with(DIR) && path.is_absolute(), "同步盘路径无效");
    let pending: Pending = v
        .get("pending")
        .cloned()
        .map(serde_json::from_value)
        .transpose()?
        .unwrap_or_default();
    for (name, (hash, _, _)) in &pending {
        let filename = format!("{name}.shyj");
        ensure!(
            key(Path::new(&filename)).is_some_and(|(stem, _)| stem == name)
                && hash.len() == 64
                && hash.bytes().all(|c| c.is_ascii_hexdigit()),
            "待补镜像清单异常"
        );
    }
    Ok(Some((
        path,
        v["state"].as_str().context("同步盘状态缺失")?.to_owned(),
        pending,
    )))
}

// Config and the most recent result are one atomic, local-only record. The
// configuration lock prevents a finishing export from re-enabling a disabled job.
fn save(root: &Path, dir: &Path, state: &str, pending: &Pending) -> Result<()> {
    let data = serde_json::to_vec(
        &json!({"version":1,"dir":dir.to_str().context("同步盘路径编码无效")?,"state":state,"pending":pending}),
    )?;
    ensure!(data.len() <= 1024 * 1024, "待补镜像清单已满，未登记新任务");
    let tmp = root.join(format!(".drive-{}.tmp", stamp()?));
    durable(&tmp, &data)?;
    if let Err(e) = fs::rename(&tmp, root.join(CONFIG)) {
        let _ = fs::remove_file(&tmp);
        return Err(e.into());
    }
    remember(root, pending);
    Ok(())
}

pub(crate) fn status(root: &Path) -> String {
    match config(root) {
        Ok(None) => OFF.into(),
        Ok(Some((_, state, pending))) if !pending.is_empty() => {
            format!("待补镜像 {} 份 · {state}", pending.len())
        }
        Ok(Some((_, state, _))) => state,
        Err(_) => "同步盘设置无法读取，请重新选择目录".into(),
    }
}
pub(crate) fn folder(root: &Path) -> Result<Option<PathBuf>> {
    Ok(config(root)?.map(|(path, _, _)| path))
}

/// Called before changing the user-selected plaintext backup destination.
/// Keep the entire selected sync folder separate, not just its encrypted child.
pub(crate) fn check_base(root: &Path, base: &Path) -> Result<()> {
    if let Some(dir) = folder(root)? {
        separate(root, base, dir.parent().context("同步目录无效")?)?;
    }
    Ok(())
}

// Reject UNC/device paths, alternate streams and junctions anywhere on the
// route. A disconnected sync folder must never be recreated in the background.
fn directory(dir: &Path, missing_leaf: bool) -> Result<()> {
    ensure!(
        dir.is_absolute()
            && matches!(dir.components().next(),Some(Component::Prefix(p)) if matches!(p.kind(),Prefix::Disk(_))),
        "请选择本地盘符下的同步目录"
    );
    for c in dir.components() {
        match c {
            Component::RootDir | Component::Prefix(_) => (),
            Component::Normal(s)
                if s.to_str()
                    .is_some_and(|v| !v.contains(':') && !v.ends_with([' ', '.'])) =>
            {
                ()
            }
            _ => anyhow::bail!("目录路径无效"),
        }
    }
    for path in dir.ancestors().collect::<Vec<_>>().into_iter().rev() {
        if missing_leaf && path == dir && !path.try_exists()? {
            continue;
        }
        normal(path, true).context("目录不可用，请检查同步盘及离线可用状态")?;
    }
    Ok(())
}

fn separate(root: &Path, base: &Path, sync: &Path) -> Result<()> {
    directory(root, false)?;
    directory(base, true)?;
    directory(sync, false)?;
    let canonical = |p: &Path| -> Result<PathBuf> {
        let path = if p.try_exists()? {
            fs::canonicalize(p)?
        } else {
            fs::canonicalize(p.parent().context("目录无上级")?)?
                .join(p.file_name().context("目录无名称")?)
        };
        Ok(PathBuf::from(path.to_string_lossy().to_lowercase()))
    };
    let synced = canonical(sync)?;
    for path in [root, base] {
        let local = canonical(path)?;
        ensure!(
            !synced.starts_with(&local) && !local.starts_with(&synced),
            "同步目录须与本机数据和未加密备份目录分开"
        );
    }
    Ok(())
}

pub(crate) fn configure(root: &Path, base: &Path, selected: Option<&Path>) -> Result<()> {
    normal(root, true)?;
    let _guard = lock(root, LOCK)?;
    let Some(selected) = selected else {
        let path = root.join(CONFIG);
        if path.try_exists()? {
            normal(&path, false)?;
            fs::remove_file(path)?;
        }
        remember(root, &Pending::new());
        return Ok(());
    };
    separate(root, base, selected)?;
    let dir = selected.join(DIR);
    if !dir.try_exists()? {
        fs::create_dir(&dir)?;
    }
    directory(&dir, false)?;
    // A newly selected location must not receive old queued data.
    let pending = config(root)?
        .filter(|(old, _, _)| old == &dir)
        .map(|x| x.2)
        .unwrap_or_default();
    save(root, &dir, "Google Drive 镜像已开启，等待备份", &pending)
}

fn active(root: &Path) -> Result<PathBuf> {
    let dir = folder(root)?.context(OFF)?;
    directory(&dir, false)?;
    Ok(dir)
}

fn key(file: &Path) -> Option<(&str, &str)> {
    let stem = file.file_name()?.to_str()?.strip_suffix(".shyj")?;
    let mut s = stem.split('-');
    if s.next()? != "SHYJ" || !matches!(s.next()?, "manual" | "daily") {
        return None;
    }
    let (day, time) = (s.next()?, s.next()?);
    (day.len() == 8
        && time.len() == 20
        && s.next().is_none()
        && day.bytes().chain(time.bytes()).all(|b| b.is_ascii_digit()))
    .then_some((stem, time))
}

pub(crate) fn list(root: &Path) -> Result<Vec<PathBuf>> {
    let mut points = vec![];
    for e in fs::read_dir(active(root)?)? {
        let path = e?.path();
        if let Some((_, time)) = key(&path) {
            if normal(&path, false).is_ok() {
                points.push((time.to_owned(), path));
            }
        }
    }
    points.sort_unstable_by(|a, b| b.0.cmp(&a.0));
    Ok(points.into_iter().map(|(_, p)| p).collect())
}

pub(crate) fn mirror(root: &Path, point: &Path) -> Result<Option<PathBuf>> {
    if !root.join(CONFIG).try_exists()? {
        return Ok(None);
    }
    normal(root, true)?;
    let _guard = lock(root, LOCK)?;
    let Some((dir, _, mut pending)) = config(root)? else {
        return Ok(None);
    };
    attempt(root, &dir, point, &mut pending, clock()).map(Some)
}

pub(crate) fn retry_one(root: &Path, base: &Path) -> Result<Option<String>> {
    retry_at(root, base, clock())
}
pub(super) fn retry_at(root: &Path, base: &Path, now: u64) -> Result<Option<String>> {
    normal(root, true)?;
    if !root.join(CONFIG).try_exists()? {
        remember(root, &Pending::new());
        return Ok(None);
    }
    let _guard = lock(root, LOCK)?;
    let Some((dir, _, mut pending)) = config(root)? else {
        remember(root, &Pending::new());
        return Ok(None);
    };
    remember(root, &pending);
    let Some(name) = pending
        .iter()
        .filter(|(_, v)| v.1 <= now)
        .min_by_key(|(_, v)| v.1)
        .map(|(name, _)| name.clone())
    else {
        return Ok(None);
    };
    attempt(root, &dir, &base.join(name), &mut pending, now)?;
    Ok(Some(status(root)))
}

fn attempt(
    root: &Path,
    dir: &Path,
    point: &Path,
    pending: &mut Pending,
    now: u64,
) -> Result<PathBuf> {
    let name = point
        .file_name()
        .and_then(|s| s.to_str())
        .context("缺少恢复点名称")?;
    let base = point.parent().context("缺少本地恢复点目录")?;
    let result = (|| -> Result<PathBuf> {
        directory(base, false)?;
        let _base = lock(base, ".shanhe-points.lock")?;
        if !point.try_exists()? {
            pending.remove(name);
            anyhow::bail!("待补恢复点已不在当前目录，未改传其他备份");
        }
        let (_, _, _, manifest) = point_info(point, true).context("本地恢复点未通过校验")?;
        let hash = digest::sha(serde_json::to_vec(&manifest)?.as_slice())?;
        let ticket = pending
            .entry(name.to_owned())
            .or_insert((hash.clone(), now, 0));
        ensure!(ticket.0 == hash, "待补恢复点内容已改变，已阻止镜像");
        // Persist intent before touching removable media. A crash after the
        // final rename is safe: the next attempt verifies the existing file.
        ticket.1 = now.saturating_add(60);
        save(root, dir, "等待加密镜像", pending).context("镜像任务登记失败")?;
        publish(root, dir, point, &manifest)
    })();
    let state = match &result {
        Ok(_) => {
            pending.remove(name);
            "加密镜像已核验，云端进度请查看 Drive".into()
        }
        Err(e) => {
            if let Some(ticket) = pending.get_mut(name) {
                let delay = (60u64 << ticket.2.min(6)).min(3600);
                ticket.1 = now.saturating_add(delay);
                ticket.2 = ticket.2.saturating_add(1);
                format!("镜像失败，{} 分钟后重试 · {e}", delay / 60)
            } else {
                format!("镜像失败 · {e}")
            }
        }
    };
    save(root, dir, &state, pending).context("镜像状态写入失败，请核对本机目录")?;
    result
}
fn publish(root: &Path, dir: &Path, point: &Path, manifest: &Value) -> Result<PathBuf> {
    let base = point.parent().context("缺少本地恢复点目录")?;
    separate(root, base, dir.parent().context("同步目录无效")?)?;
    directory(dir, false)?;
    let name = point.file_name().context("缺少恢复点名称")?;
    let dest = dir.join(name).with_extension("shyj");
    if dest.try_exists()? {
        package::check(&dest, manifest).context("同名加密镜像不符，原件已保留")?;
        return Ok(dest);
    }
    let tmp = dir.join(format!(".partial-{}.tmp", stamp()?));
    let mut writer = File::create_new(&tmp)?;
    let publish = (|| -> Result<()> {
        package::write(point, manifest, &mut writer)?;
        writer.sync_all()?;
        drop(writer);
        package::check(&tmp, manifest).context("加密镜像回读校验失败")?;
        summaries::move_new(&tmp, &dest)?;
        Ok(())
    })();
    if publish.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    publish?;
    Ok(dest)
}

/// Decrypt into local staging only. The selected cloud file and existing
/// recovery points are never overwritten, and no production database is opened.
pub(crate) fn import(root: &Path, base: &Path, file: &Path) -> Result<PathBuf> {
    normal(root, true)?;
    let _guard = lock(root, LOCK)?;
    let dir = active(root)?;
    separate(root, base, dir.parent().context("同步目录无效")?)?;
    ensure!(
        file.parent() == Some(dir.as_path()),
        "请选择已设置目录中的镜像"
    );
    let (name, _) = key(file).context("镜像名称无效")?;
    if !base.try_exists()? {
        fs::create_dir(base)?;
    }
    normal(base, true)?;
    let _base = lock(base, ".shanhe-points.lock")?;
    let dest = base.join(name);
    if dest.try_exists()? {
        let (_, _, _, existing) = point_info(&dest, true).context("本地同名恢复点异常，未覆盖")?;
        package::check(file, &existing).context("同名恢复点内容不一致或镜像已损坏")?;
        return Ok(dest);
    }
    let tmp = base.join(format!(".drive-import-{}", stamp()?));
    fs::create_dir(&tmp)?;
    let result = (|| -> Result<()> {
        package::extract(file, &tmp)?;
        inspect_point(&tmp, name.as_ref(), true).context("镜像内容不符合恢复要求")?;
        summaries::move_new(&tmp, &dest)?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_dir_all(&tmp);
    }
    result?;
    Ok(dest)
}

use super::*;

// Retry individual reads and create-only moves, never the whole installation.
// Checksum, queue and schema failures are not transient file sharing errors.
pub(super) fn step<T>(
    phase: &str,
    path: &Path,
    mut action: impl FnMut() -> Result<T>,
) -> Result<T> {
    const WAIT_MS: [u64; 3] = [30, 90, 240];
    let mut attempts = 0;
    loop {
        match action() {
            Ok(value) => return Ok(value),
            Err(error) => {
                let code = error
                    .downcast_ref::<std::io::Error>()
                    .and_then(|e| e.raw_os_error())
                    .or_else(|| {
                        error.downcast_ref::<windows::core::Error>().and_then(|e| {
                            let hr = e.code().0 as u32;
                            (hr >> 16 == 0x8007).then_some((hr & 0xffff) as i32)
                        })
                    });
                if matches!(code, Some(5 | 32 | 33)) && attempts < WAIT_MS.len() {
                    std::thread::sleep(Duration::from_millis(WAIT_MS[attempts]));
                    attempts += 1;
                    continue;
                }
                let name = path.file_name().unwrap_or_default().to_string_lossy();
                let os = code
                    .map(|n| format!(" · Windows 错误 {n}"))
                    .unwrap_or_default();
                return Err(
                    error.context(format!("{phase} · {name}{os} · 尝试 {} 次", attempts + 1))
                );
            }
        }
    }
}

fn move_checked(phase: &str, from: &Path, to: &Path, expected: &Value) -> Result<()> {
    step(phase, to, || {
        ensure!(
            fingerprint(from)? == *expected,
            "文件在移动前已变化，已停止"
        );
        summaries::move_new(from, to)
    })
}

// Only fixed database names and strictly validated edition IDs are accepted.
// Until the final directory rename, revert on boot.
fn sessions(root: &Path) -> Result<Vec<File>> {
    let mut locks = vec![];
    for i in [1, 2] {
        let path = live(root, i)?;
        let dir = path.parent().unwrap();
        fs::create_dir_all(dir)?;
        normal(dir, true)?;
        locks.push(lock(dir, "session.lock")?);
    }
    Ok(locks)
}
fn parts(i: usize) -> impl Iterator<Item = String> {
    SIDES[..if i == SETTINGS { 1 } else { 4 }]
        .iter()
        .map(move |s| format!("{}{s}", NAMES[i]))
}
pub(super) fn existing(path: &Path) -> Result<Option<Value>> {
    if path.try_exists()? {
        Ok(Some(fingerprint(path)?))
    } else {
        Ok(None)
    }
}
fn current(root: &Path, ids: &[usize]) -> Result<()> {
    for &i in ids {
        let path = live(root, i)?;
        let present = path.try_exists()?;
        for name in parts(i).skip(1) {
            let side = path.with_file_name(name);
            if side.try_exists()? {
                normal(&side, false)?;
                ensure!(present, "{} 主库缺失且残留日志，需先人工核对", NAMES[i]);
            }
        }
        if i == 2 && present {
            // Never silently discard unresolved live writes, even when the
            // chosen restore point itself contains no pending operations.
            let db = ro(&path).context("当前 Tasks 库无法读取，不能确认写入队列")?;
            validate(&db, i).map_err(|e| anyhow::anyhow!("当前 Tasks 库安全检查失败：{e:#}"))?;
        }
    }
    Ok(())
}
pub fn check_restore(root: &Path, point: &Path) -> Result<()> {
    let (_, _, ids, manifest) = point_info(point, true)?;
    if root.try_exists()? {
        normal(root, true)?;
        ensure!(
            !root.join(ACTIVE).try_exists()?,
            "上次恢复尚未回滚，请先重启"
        );
        current(root, &ids)?;
        if let Some(reports) = manifest.get("reports") {
            summaries::stage(root, point, None, reports)?;
        }
    }
    Ok(())
}
pub(super) fn prepare(root: &Path, point: &Path, temp: &Path) -> Result<()> {
    let (_, _, ids, manifest) = point_info(point, true)?;
    current(root, &ids)?;
    let mut old = json!({});
    let mut new = json!({});
    fs::create_dir(temp.join("old"))?;
    fs::create_dir(temp.join("new"))?;
    for i in ids {
        let target = live(root, i)?;
        let name = NAMES[i];
        let dst = temp.join("new").join(name);
        let mut input = File::open(point.join(name))?;
        let mut output = File::create_new(&dst)?;
        std::io::copy(&mut input, &mut output)?;
        output.sync_all()?;
        drop(output);
        let digest = fingerprint(&dst)?;
        ensure!(
            digest == manifest["files"][name],
            "恢复点在复制期间发生变化"
        );
        if i == SETTINGS {
            ensure!(
                settings(&dst)? == serde_json::from_slice::<Value>(&fs::read(&dst)?)?,
                "设置项不在白名单"
            );
        } else {
            validate(&ro(&dst)?, i)?;
        }
        new[name] = digest;
        for part in parts(i) {
            old[&part] = existing(&target.with_file_name(&part))?.unwrap_or(Value::Null);
        }
    }
    let mut undo = json!({"format":"shanhe-undo-v1","old":old,"new":new});
    if let Some(reports) = manifest.get("reports") {
        if let Some(add) = summaries::stage(root, point, Some(temp), reports)? {
            undo["format"] = json!("shanhe-undo-v2");
            undo["reports"] = add;
        }
    }
    seal(temp, undo)
}
fn plan(dir: &Path) -> Result<(Value, Vec<usize>)> {
    let m = unseal(dir)?;
    normal(&dir.join("old"), true)?;
    normal(&dir.join("new"), true)?;
    ensure!(
        m["format"]
            == if m.get("reports").is_some() {
                "shanhe-undo-v2"
            } else {
                "shanhe-undo-v1"
            },
        "恢复保护记录格式无效"
    );
    let ids: Vec<_> = (0..NAMES.len())
        .filter(|&i| m["new"][NAMES[i]].is_object())
        .collect();
    ensure!(ids.contains(&1) && ids.contains(&2), "保护记录不完整");
    for &i in &ids {
        for part in parts(i) {
            ensure!(m["old"].get(&part).is_some(), "缺少原库保护记录");
        }
    }
    Ok((m, ids))
}
pub(super) fn install(root: &Path, dir: &Path, fail_after: Option<usize>) -> Result<()> {
    let (m, ids) = step("读取安装清单", &dir.join("manifest.json"), || {
        plan(dir)
    })?;
    if let Some(reports) = m.get("reports") {
        summaries::apply(root, dir, reports, false)?;
    }
    for (n, i) in ids.into_iter().enumerate() {
        let path = step("检查安装目录", Path::new(NAMES[i]), || live(root, i))?;
        for part in parts(i) {
            let src = path.with_file_name(&part);
            let before = step("检查原库", &src, || existing(&src))?.unwrap_or(Value::Null);
            ensure!(before == m["old"][&part], "原库已变化，停止恢复");
            if !before.is_null() {
                move_checked("保存原库", &src, &dir.join("old").join(part), &before)?;
            }
        }
        let name = NAMES[i];
        move_checked(
            "安装恢复文件",
            &dir.join("new").join(name),
            &path,
            &m["new"][name],
        )?;
        ensure!(
            step("核验恢复文件", &path, || fingerprint(&path))? == m["new"][name],
            "恢复后文件校验失败"
        );
        ensure!(fail_after != Some(n + 1), "模拟中断");
    }
    Ok(())
}
fn rollback(root: &Path) -> Result<()> {
    let result = rollback_once(root);
    if let Err(error) = &result {
        // A startup failure may close the GUI before it can show the cause.
        // Keep only the stage and component name, never data from a database.
        let record = || -> Result<()> {
            let dst = root.join(".shanhe-last-rollback-error.txt");
            if dst.try_exists()? {
                normal(&dst, false)?;
            }
            let time = stamp()?;
            let tmp = root.join(format!(".rollback-error-{time}.tmp"));
            durable(&tmp, format!("{time} · {error}\n").as_bytes())?;
            if let Err(e) = fs::rename(&tmp, &dst) {
                let _ = fs::remove_file(tmp);
                return Err(e.into());
            }
            Ok(())
        };
        let _ = record();
    }
    result
}
fn rollback_once(root: &Path) -> Result<()> {
    let dir = root.join(ACTIVE);
    let (m, ids) = step("读取回滚清单", &dir.join("manifest.json"), || {
        plan(&dir)
    })?;
    for i in ids.into_iter().rev() {
        let path = step("检查回滚目录", Path::new(NAMES[i]), || live(root, i))?;
        for part in parts(i) {
            let target = path.with_file_name(&part);
            let original = dir.join("old").join(&part);
            let before = &m["old"][&part];
            let now = step("回滚前核对", &target, || existing(&target))?.unwrap_or(Value::Null);
            if now == *before {
                continue;
            }
            if !before.is_null() {
                ensure!(
                    step("核对原库保护文件", &original, || fingerprint(
                        &original
                    ))? == *before,
                    "{part} 原库保护文件校验失败，已停止回滚"
                );
            }
            if !now.is_null() {
                ensure!(
                    part == NAMES[i] && now == m["new"][&part],
                    "{part} 检测到恢复后新增写入，已停止回滚"
                );
                let dest = dir.join("new").join(&part);
                move_checked("撤回已安装文件", &target, &dest, &now)?;
            }
            if !before.is_null() {
                move_checked("回滚原库", &original, &target, before)?;
            }
            ensure!(
                step("回滚后核对", &target, || existing(&target))?.unwrap_or(Value::Null)
                    == *before,
                "{part} 原库回滚校验失败"
            );
        }
    }
    if let Some(reports) = m.get("reports") {
        summaries::apply(root, &dir, reports, true)?;
    }
    let done = root.join(format!(".shanhe-reverted-{}", stamp()?));
    step("提交回滚记录", &dir, || {
        summaries::move_new(&dir, &done)
    })?;
    // A failed attempt may contain files that were never installed.
    // Leave unrecognized files alone; only remove our own staging files.
    for name in NAMES {
        let _ = fs::remove_file(done.join("new").join(name));
    }
    if let Some(reports) = m.get("reports") {
        let _ = summaries::discard(&done.join("new"), reports);
    }
    for name in ["manifest.json", "manifest.sha256"] {
        let _ = fs::remove_file(done.join(name));
    }
    for name in ["old", "new"] {
        let _ = fs::remove_dir(done.join(name));
    }
    let _ = fs::remove_dir(done);
    Ok(())
}
/// Must run before any production sessions are opened, including after a crash.
pub fn recover(root: &Path) -> Result<()> {
    if !root.join(ACTIVE).try_exists()? {
        return Ok(());
    }
    normal(root, true)?;
    let _guard = step("取得回滚锁", Path::new(".shanhe-backup.lock"), || {
        lock(root, ".shanhe-backup.lock")
    })?;
    let _sessions = step("取得业务库锁", Path::new("session.lock"), || {
        sessions(root)
    })?;
    rollback(root).context("恢复中断，无法安全回滚，请勿启动同步")
}
pub fn restore(root: &Path, point: &Path) -> Result<()> {
    restore_inner(root, point, None)
}
pub(super) fn restore_inner(root: &Path, point: &Path, fail_after: Option<usize>) -> Result<()> {
    fs::create_dir_all(root)?;
    normal(root, true)?;
    let _guard = lock(root, ".shanhe-backup.lock")?;
    let _sessions = sessions(root)?;
    let active = root.join(ACTIVE);
    ensure!(!active.try_exists()?, "上次恢复未完成，请先回滚");
    let id = stamp()?;
    let temp = root.join(format!(".shanhe-prepare-{id}"));
    let saved = root.join(format!(".shanhe-before-restore-{id}"));
    fs::create_dir(&temp)?;
    if let Err(e) = prepare(root, point, &temp).and_then(|_| {
        step("启用恢复保护", &active, || {
            summaries::move_new(&temp, &active)
        })
    }) {
        let _ = fs::remove_dir_all(&temp);
        return Err(e);
    }
    if let Err(e) = install(root, &active, fail_after).and_then(|_| {
        step("提交恢复记录", &active, || {
            summaries::move_new(&active, &saved)
        })
    }) {
        if let Err(undo) = rollback(root) {
            anyhow::bail!(
                "恢复失败：{e:#}。回滚未完成：{undo:#}。请勿启动业务，保留 {}",
                active.display()
            );
        }
        anyhow::bail!("恢复失败，已回滚：{e:#}");
    }
    Ok(())
}

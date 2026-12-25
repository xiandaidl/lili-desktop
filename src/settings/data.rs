use super::*;
use crate::codex_diary::Scope;
use rusqlite::{Connection, OpenFlags};

pub(super) fn scope_label(root: &Path) -> String {
    match Scope::read(root) {
        Ok(v) if v.paused => "已暂停会话索引".into(),
        Ok(v) if crate::codex_diary::enabled(root) => {
            format!("工作识别已开 · 排除 {} 个目录", v.excluded.len())
        }
        Ok(v) if !v.excluded.is_empty() => format!("已排除 {} 个目录及其子目录", v.excluded.len()),
        Ok(_) => "使用本机会话名称和更新时间".into(),
        Err(_) => "项目规则损坏，读取已停止".into(),
    }
}

pub(super) unsafe fn choose(h: HWND, root: &Path) -> std::result::Result<bool, String> {
    let mut scope = Scope::read(root)?;
    let projects = crate::codex_diary::projects();
    let offline = projects.is_err();
    let mut options = projects.unwrap_or_default();
    for k in &scope.excluded {
        options.entry(k.clone()).or_insert_with(|| k.clone());
    }
    let menu = CreatePopupMenu().map_err(|_| "无法创建项目菜单")?;
    let _ = AppendMenuW(
        menu,
        MF_STRING,
        1,
        if scope.paused {
            w!("恢复读取会话索引")
        } else {
            w!("暂停读取全部 Codex 会话")
        },
    );
    let detail = crate::codex_diary::enabled(root);
    let _ = AppendMenuW(
        menu,
        MF_STRING,
        2,
        if detail {
            w!("停止识别工作 · 只看索引")
        } else {
            w!("开启工作识别…")
        },
    );
    let _ = AppendMenuW(menu, MF_SEPARATOR, 0, None);
    let _ = AppendMenuW(
        menu,
        MF_STRING | MF_DISABLED,
        0,
        if offline {
            w!("索引不可用，仅列出已排除项")
        } else {
            w!("勾选表示纳入日记 · 选择目录切换")
        },
    );
    for (i, (key, display)) in options.iter().enumerate() {
        let blocked = scope.excluded.contains(key);
        let parent = !blocked && crate::codex_diary::excluded_by_parent(&scope, key);
        let flag = if parent {
            MF_DISABLED
        } else if blocked {
            MF_UNCHECKED
        } else {
            MF_CHECKED
        };
        let mut text = display.replace('&', "&&").replace(['\t', '\r', '\n'], " ");
        if parent {
            text.push_str("   （上级已排除）")
        }
        let _ = AppendMenuW(menu, MF_STRING | flag, 10 + i, &HSTRING::from(text));
    }
    let mut r = RECT::default();
    let _ = GetWindowRect(h, &mut r);
    let action = TrackPopupMenu(
        menu,
        TPM_RETURNCMD | TPM_RIGHTBUTTON,
        r.left + (r.right - r.left) / 2,
        r.top + (r.bottom - r.top) * 2 / 5,
        0,
        h,
        None,
    )
    .0;
    let _ = DestroyMenu(menu);
    if action == 2 {
        if !detail && crate::confirm::ask(h,w!("从纳入的项目中读取本机用户会话的需求、明确确认、文件修改结果与结束回报。日记中显示简短摘录，导出及工作总结可能包含这些摘录。自动总结开启时，脱敏摘录会提交给 Codex。\n不采集推理和工具输出。是否开启？"),w!("工作识别"),MB_YESNO|MB_DEFBUTTON2|MB_ICONQUESTION)!=IDYES{return Ok(false);}
        crate::codex_diary::set_enabled(root, !detail)?;
        return Ok(true);
    }
    if action == 1 {
        scope.paused = !scope.paused;
    } else if action >= 10 {
        let Some(k) = options.keys().nth((action - 10) as usize) else {
            return Ok(false);
        };
        if !scope.excluded.remove(k) {
            scope.excluded.insert(k.clone());
        }
    } else {
        return Ok(false);
    }
    scope.save(root)?;
    Ok(true)
}

fn count(path: &Path, sql: &str) -> String {
    let n = (|| -> rusqlite::Result<u64> {
        let c = Connection::open_with_flags(
            path,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;
        c.busy_timeout(Duration::from_millis(70))?;
        c.execute_batch("PRAGMA query_only=ON; PRAGMA trusted_schema=OFF;")?;
        c.query_row(sql, [], |r| r.get(0))
    })();
    n.map(|n| n.to_string()).unwrap_or_else(|_| "—".into())
}
fn bytes(path: &Path) -> u64 {
    fs::symlink_metadata(path)
        .ok()
        .filter(|m| m.is_file())
        .map(|m| m.len())
        .unwrap_or_default()
}
fn usage(v: u64) -> String {
    if v >= 1024 * 1024 {
        format!("{:.1} MB", v as f64 / 1048576.)
    } else {
        format!("{} KB", v.div_ceil(1024))
    }
}
pub(super) fn summary(root: &Path, points: Option<&[PathBuf]>) -> String {
    let paths = &crate::backup::PATHS[..3];
    let files = paths.iter().map(|p| root.join(p)).collect::<Vec<_>>();
    let mut total = 0;
    for file in &files {
        total += bytes(file);
        let mut wal = file.as_os_str().to_owned();
        wal.push("-wal");
        total += bytes(Path::new(&wal));
    }
    let backups = points
        .map(|ps| {
            usage(
                ps.iter()
                    .flat_map(|p| fs::read_dir(p).into_iter().flatten().flatten())
                    .map(|e| bytes(&e.path()))
                    .sum(),
            )
        })
        .unwrap_or_else(|| "—".into());
    let notes = count(
        &files[0],
        "SELECT count(*) FROM notes WHERE deleted IS NULL AND draft=0",
    );
    let msgs=count(&files[1],"SELECT CASE WHEN EXISTS (SELECT 1 FROM progress WHERE slot='live') THEN (SELECT count(*) FROM diary_records WHERE kind='messages' AND body IS NOT NULL) END");
    let tasks=count(&files[2],"SELECT CASE WHEN EXISTS (SELECT 1 FROM baseline WHERE available=1) THEN (SELECT count(*) FROM tasks WHERE deleted=0) END");
    format!(
        "消息 {msgs}    随笔 {notes}    任务 {tasks}      /      数据库 {}    备份 {backups}",
        usage(total)
    )
}

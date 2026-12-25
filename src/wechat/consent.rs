//! Independent of the collection switch and automatic report schedule.
use super::*;
use std::sync::{
    atomic::{AtomicU64, Ordering},
    Mutex, MutexGuard,
};

const FILE: &str = "wechat-work-summary-v1.txt";
static REVISION: AtomicU64 = AtomicU64::new(0);

// SERIAL (when held) precedes SUBMISSION. The contact UI only needs the
// latter. Never acquire SERIAL, wait on a worker or start a model under it.
static SUBMISSION: Mutex<()> = Mutex::new(());

pub(crate) fn summary_submit_guard(expected: u64) -> Result<MutexGuard<'static, ()>, String> {
    let guard = SUBMISSION
        .lock()
        .map_err(|_| "无法核对工作微信授权，本次未提交")?;
    if summary_revision() != expected {
        return Err("工作微信关注或授权已变化，材料未提交，请重新预览。".into());
    }
    Ok(guard)
}
pub(super) fn change_guard() -> Result<MutexGuard<'static, ()>> {
    // Do not block the UI on a child that has stopped draining stdin.
    SUBMISSION.try_lock().map_err(|_| {
        anyhow::anyhow!("正在提交工作微信摘要，已提交内容无法撤回。本次变更未保存，请稍后重试。")
    })
}

pub(crate) fn summary_enabled(root: &Path) -> bool {
    std::fs::read(root.join(FILE)).is_ok_and(|v| v == b"work-only")
}
pub(crate) fn summary_revision() -> u64 {
    REVISION.load(Ordering::Acquire)
}
pub(super) fn changed() {
    REVISION.fetch_add(1, Ordering::AcqRel);
}
pub(crate) fn set_summary_enabled(root: &Path, on: bool) -> Result<()> {
    let _lock = crate::automatic::SERIAL
        .try_lock()
        .map_err(|_| anyhow::anyhow!("正在生成总结，请等本轮结束后再调整工作微信。"))?;
    let _submission = change_guard()?;
    crate::settings::replace(root, FILE, if on { "work-only" } else { "off" })?;
    changed();
    Ok(())
}
#[cfg(test)]
#[test]
fn work_scope_is_separate_and_opt_in() -> Result<()> {
    let path = std::env::temp_dir().join(format!("wechat-scope-{}-{}", std::process::id(), now()));
    std::fs::create_dir(&path)?;
    assert!(!summary_enabled(&path));
    std::fs::write(path.join(FILE), "on")?;
    assert!(!summary_enabled(&path));
    set_summary_enabled(&path, true)?;
    assert!(summary_enabled(&path));
    assert!(crate::automatic::load(&path)?.0.is_none());
    assert!(!path.join("wechat-local.sqlite").exists());
    set_summary_enabled(&path, false)?;
    assert!(!summary_enabled(&path));
    std::fs::remove_file(path.join(FILE))?;
    std::fs::remove_dir(path)?;
    Ok(())
}

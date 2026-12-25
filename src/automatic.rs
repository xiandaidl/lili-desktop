//! Report scheduling only runs inside the desktop session, after both sources are ready.
use anyhow::{ensure, Result};
use rusqlite::Connection;
use std::sync::atomic::{AtomicBool, Ordering};
use std::{
    fs,
    path::Path,
    sync::Mutex,
    time::{Duration, SystemTime, UNIX_EPOCH},
};
static ENABLED: AtomicBool = AtomicBool::new(false);
pub(crate) fn is_enabled() -> bool {
    ENABLED.load(Ordering::Acquire)
}

// Only the signed-in desktop owns the databases, model runner and consent.
// The external task wakes the same due-check without forcing a retry.
pub(crate) unsafe fn signal_desktop() -> i32 {
    use windows::{
        core::w,
        Win32::{
            Foundation::{LPARAM, WPARAM},
            UI::WindowsAndMessaging::{FindWindowW, GetPropW, PostMessageW},
        },
    };
    let Ok(h) = FindWindowW(w!("Shanhe.ActorPreview"), None) else {
        return 0;
    };
    if GetPropW(h, w!("Shanhe.Office.Tray")).0.is_null() {
        return 0;
    }
    let request = std::process::id() as usize;
    if PostMessageW(h, crate::SUMMARY_TICK, WPARAM(request), LPARAM(0)).is_err() {
        return 3;
    }
    for _ in 0..100 {
        std::thread::sleep(Duration::from_millis(50));
        if GetPropW(h, w!("Shanhe.Summary.Checked")).0 as usize == request {
            return 0;
        }
    }
    4
}
static CANCEL: AtomicBool = AtomicBool::new(false);
pub(crate) fn cancelled() -> bool {
    CANCEL.load(Ordering::Acquire)
}
pub(crate) fn cancel() {
    CANCEL.store(true, Ordering::Release)
}
// Manual and scheduled calls share a single runner. A cancellation left by
// switching off the scheduler belongs to the previous job only.
pub(crate) fn manual_lock() -> Result<std::sync::MutexGuard<'static, ()>, String> {
    let guard = SERIAL
        .try_lock()
        .map_err(|_| "另一个总结正在处理，请稍后再试。")?;
    CANCEL.store(false, Ordering::Release);
    Ok(guard)
}
const POLICY: &str = "report-periods-v1.json";
pub(crate) static SERIAL: Mutex<()> = Mutex::new(());
type Terms = Vec<(String, String)>;
type Config = (Option<String>, Terms);
pub fn load(root: &Path) -> Result<Config> {
    let raw = match fs::read(root.join(POLICY)) {
        Ok(v) => v,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok((None, vec![])),
        Err(e) => return Err(e.into()),
    };
    ensure!(raw.len() < 16384, "总结设置过长");
    let (start, mut terms): Config = serde_json::from_slice(&raw)?;
    validate(start.as_deref(), &mut terms)?;
    Ok((start, terms))
}
fn validate(start: Option<&str>, terms: &mut [(String, String)]) -> Result<()> {
    let db = Connection::open_in_memory()?;
    let valid = |s: &str| {
        s.len() == 10
            && s.is_ascii()
            && db
                .query_row("SELECT date(?1,'+0 days')=?1", [s], |r| r.get::<_, bool>(0))
                .unwrap_or(false)
    };
    ensure!(start.is_none_or(valid), "起始日期无效");
    terms.sort();
    ensure!(
        terms.len() <= 64
            && terms.iter().all(|(a, b)| valid(a)
                && valid(b)
                && a < b
                && db
                    .query_row("SELECT julianday(?2)-julianday(?1)<366", [a, b], |r| r
                        .get::<_, bool>(0))
                    .unwrap_or(false))
            && terms.windows(2).all(|w| w[0].1 < w[1].0),
        "学期日期无效或与已有学期重叠"
    );
    Ok(())
}
fn save(root: &Path, mut policy: Config) -> Result<()> {
    validate(policy.0.as_deref(), &mut policy.1)?;
    crate::settings::replace(root, POLICY, &serde_json::to_string(&policy)?)?;
    Ok(())
}
pub fn toggle_term(root: &Path, from: String, through: String) -> Result<()> {
    let _lock = SERIAL
        .try_lock()
        .map_err(|_| anyhow::anyhow!("请等本轮总结结束再改学期。"))?;
    let mut config = load(root)?;
    let term = (from, through);
    if config.1.contains(&term) {
        config.1.retain(|t| t != &term)
    } else {
        config.1.push(term)
    }
    save(root, config)
}
pub fn enable(root: &Path, on: bool) -> Result<()> {
    let (previous, terms) = load(root)?;
    if on && previous.is_some() {
        ENABLED.store(true, Ordering::Release);
        return Ok(());
    }
    let start = if on {
        ensure!(crate::PRODUCTION && !cfg!(test), "只能在正式桌面启用");
        Some(
            Connection::open_in_memory()?
                .query_row("SELECT date('now','+8 hours')", [], |r| r.get(0))?,
        )
    } else {
        None
    };
    save(root, (start, terms))?;
    ENABLED.store(on, Ordering::Release);
    Ok(())
}
fn run(root: &Path) -> Result<String, String> {
    let _lock = SERIAL
        .try_lock()
        .map_err(|_| "正在处理手动总结，稍后补跑")?;
    let config = load(root).map_err(|_| "总结设置不可用")?;
    let Some(start) = &config.0 else {
        return Err("已关闭自动总结".into());
    };
    let scope = crate::codex_diary::Scope::read(root)?;
    let detail = crate::codex_diary::enabled(root);
    let chat_scope = crate::wechat::summary_enabled(root);
    let chat_revision = crate::wechat::summary_revision();
    let allowed = || {
        if cancelled()
            || load(root).ok().as_ref() != Some(&config)
            || scope != crate::codex_diary::Scope::read(root)?
            || detail != crate::codex_diary::enabled(root)
            || chat_scope != crate::wechat::summary_enabled(root)
            || (chat_scope && chat_revision != crate::wechat::summary_revision())
        {
            return Err("来源或授权已变更，本轮停止".to_string());
        }
        Ok(())
    };
    let result = crate::reports::catch_up(
        root,
        start,
        &config.1,
        |a, b| {
            allowed()?;
            crate::panels::output::grouped(root, a, b)
        },
        |kind, input, output| {
            allowed()?;
            crate::report_runner::generate(
                kind, input, output, chat_scope.then_some(chat_revision),
            )?;
            allowed()
        },
    )?;

    Ok(result)
}
pub struct Schedule {
    pub active: bool,
    pub status: String,
    pub retry: bool,
    last: Option<u64>,
    pub job: Option<std::thread::JoinHandle<std::result::Result<String, String>>>,
}
impl Schedule {
    pub fn new(root: &Path) -> Self {
        let config = load(root);
        let active = config.as_ref().is_ok_and(|v| v.0.is_some());
        ENABLED.store(active, Ordering::Release);
        let status = if config.is_err() {
            "设置异常，已停用"
        } else if active {
            "等待两端同步"
        } else {
            "未开启"
        };
        Self {
            active,
            status: status.into(),
            retry: false,
            last: None,
            job: None,
        }
    }
    fn claim_slot(&mut self, slot: u64) -> bool {
        if self.last == Some(slot) && !self.retry {
            return false;
        }
        self.last = Some(slot);
        self.retry = false;
        true
    }
    pub fn tick(&mut self, root: &Path, ready: bool) -> bool {
        if self.job.as_ref().is_some_and(|h| h.is_finished()) {
            let res = self
                .job
                .take()
                .unwrap()
                .join()
                .unwrap_or_else(|_| Err("本次未完成".into()));
            self.status = if !self.active {
                "已关闭".into()
            } else {
                let msg = match res {
                    Ok(s) => s,
                    Err(s) => format!("等待重试 · {s}"),
                };
                let now = seconds() / 60;
                format!("{:02}:{:02}  {}", (now / 60 + 8) % 24, now % 60, msg)
            };
            return true;
        }
        if !self.active || !ready || self.job.is_some() || !crate::PRODUCTION || cfg!(test) {
            return false;
        }
        if !self.claim_slot(seconds() / 1800) {
            return false;
        }
        CANCEL.store(false, Ordering::Release);
        let dir = root.to_owned();
        self.job = std::thread::Builder::new()
            .name("office-reports".into())
            .spawn(move || run(&dir))
            .ok();
        self.status = if self.job.is_some() {
            "核对材料与到期报告…".into()
        } else {
            "未能启动，下轮重试".into()
        };
        true
    }
}
fn seconds() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn explicit_terms_and_safe_default() {
        let d =
            std::env::temp_dir().join(format!("shanhe-term-{}-{}", std::process::id(), seconds()));
        fs::create_dir(&d).unwrap();
        let mut schedule = Schedule::new(&d);
        assert!(!schedule.tick(&d, true) && !schedule.active);
        assert!(schedule.claim_slot(12));
        assert!(!schedule.claim_slot(12));
        assert!(schedule.claim_slot(13));
        schedule.retry = true;
        assert!(schedule.claim_slot(13));
        assert!(!schedule.claim_slot(13));
        let term = || toggle_term(&d, "2026-09-01".into(), "2027-01-15".into());
        term().unwrap();
        assert!(toggle_term(&d, "2027-01-10".into(), "2027-03-15".into()).is_err());
        assert!(toggle_term(&d, "2027-02-29".into(), "2027-03-15".into()).is_err());
        assert_eq!(load(&d).unwrap().1.len(), 1);
        term().unwrap();
        assert_eq!(load(&d).unwrap(), (None, vec![]));
        assert!(enable(&d, true).is_err());
        save(&d, (Some("2026-12-25".into()), vec![])).unwrap();
        enable(&d, true).unwrap();
        assert!(is_enabled());
        assert_eq!(load(&d).unwrap().0.as_deref(), Some("2026-12-25"));
        enable(&d, false).unwrap();
        assert!(!is_enabled());
        fs::remove_file(d.join(POLICY)).unwrap();
        fs::remove_dir(d).unwrap();
    }
}

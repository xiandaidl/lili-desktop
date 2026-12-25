//! Opt-in, stored locally for interactive production only. Never start, stop, poll HTTP or read settings of the old service.
use super::*;
use std::time::Duration;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    RegisterHotKey, UnregisterHotKey, MOD_ALT, MOD_CONTROL, MOD_NOREPEAT,
};

pub(super) const KEY: usize = 0x5344;
use super::legacy::free;

const PREF: &str = "dingtalk-alerts-v1.txt";
const ACTIVE: PCWSTR = w!("Shanhe.DingAlerts");

fn read_preference() -> Option<String> {
    if !crate::PRODUCTION || cfg!(test) {
        return None;
    }
    let root = crate::settings::root().ok()?;
    std::fs::read_to_string(root.join(PREF)).ok()
}
fn save_preference(value: &str) -> bool {
    if !crate::PRODUCTION || cfg!(test) {
        return false;
    }
    let Ok(root) = crate::settings::root() else {
        return false;
    };
    std::fs::create_dir_all(&root)
        .and_then(|_| crate::settings::replace(&root, PREF, value))
        .is_ok()
}

// Distinguish saved consent from the actual hotkey (temporarily unavailable
// on lock, bridge conflict or registration failure).
#[derive(Default)]
struct Preference(Option<bool>);
impl Preference {
    fn load_once(&mut self, read: impl FnOnce() -> Option<String>) -> bool {
        if self.0.is_some() {
            return false;
        }
        let on = read().is_some_and(|v| v.trim() == "on");
        self.0 = Some(on);
        on
    }
    fn toggle(&mut self, save: impl FnOnce(&str) -> bool) -> Option<bool> {
        let next = !self.0?;
        if !save(if next { "on" } else { "off" }) {
            return None;
        }
        self.0 = Some(next);
        Some(next)
    }
}

#[derive(Default)]
pub(super) struct Alerts {
    preference: Preference,
    registered: bool,
    release_pending: bool,
    suspended: bool,
    checked: Option<Instant>,
    monitor: crate::bridge::notice::Monitor,
}
impl Alerts {
    pub fn requested(&self) -> bool {
        self.preference.0 == Some(true)
    }
    pub unsafe fn restore(&mut self, h: HWND) {
        if self.preference.load_once(read_preference) {
            // Startup must not block the desktop. Show conflicts in the menu.
            let _ = self.start(h);
        }
    }
    pub fn enabled(&self) -> bool {
        self.registered
    }
    fn release(&mut self, suspend: bool, unbind: impl FnOnce() -> bool) {
        self.suspended = suspend && (self.registered || self.suspended);
        self.release_pending = (self.registered || self.release_pending) && !unbind();
        self.registered = false;
        self.checked = None;
        self.monitor.suspend();
    }
    unsafe fn unregister(h: HWND) -> bool {
        let _ = RemovePropW(h, ACTIVE);
        match UnregisterHotKey(h, KEY as i32) {
            Ok(()) => true,
            Err(e) => e.code() == windows::Win32::Foundation::WIN32_ERROR(1419).to_hresult(),
        }
    }
    pub unsafe fn retry_release(&mut self, h: HWND) {
        if self.release_pending && Self::unregister(h) {
            self.release_pending = false;
        }
    }
    pub unsafe fn stop(&mut self, h: HWND) {
        self.release(false, || Self::unregister(h));
    }
    pub unsafe fn pause(&mut self, h: HWND) {
        self.release(true, || Self::unregister(h));
    }
    pub unsafe fn resume(&mut self, h: HWND) {
        if std::mem::take(&mut self.suspended) {
            let _ = self.start(h);
        }
    }
    pub unsafe fn toggle(&mut self, h: HWND) {
        let reason = match self.preference.toggle(save_preference) {
            Some(false) => {
                self.stop(h);
                return;
            }
            Some(true) => match self.start(h) {
                Ok(()) => return,
                Err(reason) => reason,
            },
            None if self.requested() => {
                self.stop(h);
                w!("无法保存关闭设置。提醒和热键已暂停，下次启动仍可能启用，请重试。")
            }
            None => w!("无法保存钉钉提醒设置，提醒和热键未开启。请检查本机数据目录写入权限。"),
        };
        MessageBoxW(h, reason, w!("钉钉提醒"), MB_OK | MB_ICONINFORMATION);
    }
    unsafe fn start(&mut self, h: HWND) -> std::result::Result<(), PCWSTR> {
        self.retry_release(h);
        self.enable(free(), || {
            RegisterHotKey(
                h,
                KEY as i32,
                MOD_CONTROL | MOD_ALT | MOD_NOREPEAT,
                b'D' as u32,
            )
            .is_ok()
        })?;
        if SetPropW(h, ACTIVE, HANDLE(1 as _)).is_err() {
            self.stop(h);
            return Err(w!("无法标记热键状态，已暂停钉钉提醒与热键。"));
        }
        Ok(())
    }
    fn enable(
        &mut self,
        clear: bool,
        bind: impl FnOnce() -> bool,
    ) -> std::result::Result<(), PCWSTR> {
        if !clear || self.release_pending || self.suspended || self.registered {
            return Err(w!(
                "检测到旧桥接、端口冲突或无法核实状态。为避免重复提醒，本次未启用。"
            ));
        }
        if !bind() {
            return Err(w!("Ctrl+Alt+D 已被占用或不可用。提醒和热键均未启用。"));
        }
        self.registered = true;
        self.checked = Some(Instant::now());
        Ok(())
    }
    // Manual opening consumes any concurrent observation. The next committed
    // snapshot is a silent baseline so it cannot immediately reopen the desk.
    pub fn opened_manually(&mut self) {
        self.monitor.suspend();
    }
    pub unsafe fn shortcut(&mut self, h: HWND) -> bool {
        if !self.registered {
            return false;
        }
        if !free() {
            self.stop(h);
            return false;
        }
        true
    }
    pub unsafe fn tick(&mut self, h: HWND, count: Option<usize>) -> bool {
        if !self.registered {
            return false;
        }
        let now = Instant::now();
        let fresh = self.monitor.poll(count, now) > 0;
        if fresh
            || self
                .checked
                .is_none_or(|t| now.duration_since(t) >= Duration::from_secs(2))
        {
            if !free() {
                self.stop(h);
                return false;
            }
            self.checked = Some(now);
        }
        fresh
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_explicit_on_restores_once() {
        for (raw, on) in [
            (None, false),
            (Some(""), false),
            (Some("off"), false),
            (Some("ON"), false),
            (Some("on extra"), false),
            (Some(" on\r\n"), true),
        ] {
            let mut p = Preference::default();
            assert_eq!(p.load_once(|| raw.map(str::to_owned)), on);
            assert!(!p.load_once(|| panic!("read twice")));
            assert_eq!(p.0, Some(on));
        }
        assert!(read_preference().is_none());
        assert!(!save_preference("on"));
    }
    #[test]
    fn persisted_consent_survives_conflict_and_save_errors() {
        let mut a = Alerts::default();
        assert!(!a.preference.load_once(|| None));
        assert_eq!(
            a.preference.toggle(|v| {
                assert_eq!(v, "on");
                false
            }),
            None
        );
        assert!(!a.requested());
        assert_eq!(a.preference.toggle(|v| v == "on"), Some(true));
        assert!(a.enable(false, || panic!()).is_err());
        assert!(a.requested() && !a.enabled());
        assert_eq!(a.preference.toggle(|_| false), None);
        assert!(a.requested());
        assert_eq!(a.preference.toggle(|v| v == "off"), Some(false));
        assert!(!a.requested());
    }
    #[test]
    fn disabled_and_legacy_conflicts_fail_closed() {
        assert!(!Alerts::default().enabled());
    }
    #[test]
    fn no_registration_on_conflict_and_no_reminders_on_bind_failure() {
        let mut a = Alerts::default();
        assert!(a.enable(false, || panic!("must not register")).is_err());
        assert!(!a.enabled());
        assert!(a.enable(true, || false).is_err());
        assert!(!a.enabled());
        assert!(a.enable(true, || true).is_ok());
        assert!(a.enabled());
    }
    #[test]
    fn lock_and_failed_release_block_rebind() {
        let mut a = Alerts::default();
        a.release(true, || panic!());
        assert!(!a.suspended);
        a.enable(true, || true).unwrap();
        a.release(true, || false);
        assert!(a.suspended && a.release_pending && !a.enabled());
        assert!(a.enable(true, || panic!()).is_err());
        a.release(true, || true);
        assert!(a.suspended && !a.release_pending);
        assert!(std::mem::take(&mut a.suspended));
        assert!(a.enable(false, || panic!()).is_err());
        assert!(!a.enabled());
        a.enable(true, || true).unwrap();
        a.release(false, || true);
        assert!(!a.suspended && !a.enabled());
    }
    #[test]
    fn disabled_or_conflicted_shortcuts_and_alerts_never_open() {
        let mut a = Alerts::default();
        unsafe {
            assert!(!a.shortcut(HWND::default()));
            assert!(!a.tick(HWND::default(), Some(1)));
        }
    }
}

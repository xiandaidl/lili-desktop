//! Controller lifecycle only. The existing CHECK timer drives retries; no
//! polling thread or additional timers. Never tear down editors on a retry.
use super::*;

pub(super) const POWER_EVENT: u32 = WM_APP + 202;

// The shared window procedure turns all power events into a plain REDRAW.
// Keep the suspend/resume reason for the office controller only. Never retain
// lParam, which can point to memory owned by the broadcast sender.
pub(super) unsafe extern "system" fn window_proc(
    h: HWND,
    msg: u32,
    w: WPARAM,
    l: LPARAM,
) -> LRESULT {
    if msg == WM_POWERBROADCAST
        && matches!(
            w.0 as u32,
            PBT_APMSUSPEND
                | PBT_APMRESUMEAUTOMATIC
                | PBT_APMRESUMESUSPEND
                | PBT_APMRESUMECRITICAL
                | PBT_APMRESUMESTANDBY
        )
    {
        let _ = PostMessageW(h, POWER_EVENT, w, LPARAM(0));
        return LRESULT(1);
    }
    super::proc(h, msg, w, l)
}

#[derive(Default)]
pub(super) struct Power {
    suspend_until: Option<Instant>,
    unknown_ac: bool,
}
impl Power {
    pub(super) fn notice(&mut self, event: u32, now: Instant) {
        // Windows does not dispatch CHECK during sleep. Bound the wait after
        // pumping resumes in case the paired resume notification was lost.
        self.suspend_until = (event == PBT_APMSUSPEND).then(|| now + Duration::from_secs(5));
    }
    pub(super) fn blocked(&self, locked: bool, now: Instant) -> bool {
        locked || self.suspend_until.is_some_and(|until| now < until)
    }
    pub(super) unsafe fn sample(&mut self, scene: &mut Scene) {
        let mut status = SYSTEM_POWER_STATUS::default();
        let reading = GetSystemPowerStatus(&mut status).ok().map(|_| status);
        self.apply(scene, reading);
    }
    fn apply(&mut self, scene: &mut Scene, reading: Option<SYSTEM_POWER_STATUS>) {
        self.unknown_ac = true;
        if let Some(p) = reading {
            scene.conditions.saving = p.SystemStatusFlag & 1 != 0;
            if p.ACLineStatus <= 1 {
                scene.conditions.battery = p.ACLineStatus == 0;
                self.unknown_ac = false;
            }
        }
    }
    pub(super) fn schedule(&self, scene: &Scene) -> Schedule {
        match scene.conditions.schedule() {
            Schedule::Live(_) if self.unknown_ac => Schedule::Still,
            other => other,
        }
    }
}

pub(super) fn style(production: bool) -> WINDOW_EX_STYLE {
    if production {
        WS_EX_TOOLWINDOW
    } else {
        WINDOW_EX_STYLE::default()
    }
}

#[derive(PartialEq, Debug)]
pub(super) enum Close {
    Return,
    Exit,
}
pub(super) fn close(production: bool, explicit: bool) -> Close {
    if production && !explicit {
        Close::Return
    } else {
        Close::Exit
    }
}

const BACKOFF: [u64; 6] = [1, 2, 4, 8, 15, 30];
const STABLE: Duration = Duration::from_secs(15);
const RECHECK: Duration = Duration::from_secs(60);

#[derive(Default)]
pub(super) struct Recovery {
    failures: usize,
    due: Option<Instant>,
    attached: Option<Instant>,
    fallback_check: Option<Instant>,
}
impl Recovery {
    pub(super) fn start(&mut self, now: Instant) {
        // Duplicate close/reload notifications must not bypass the delay.
        if self.due.is_none() && self.attached.is_none() {
            self.failures = 0;
            self.due = Some(now);
            self.fallback_check = None;
        }
    }
    pub(super) fn pending(&self) -> bool {
        // Only the initial burst hides the controller. Background checks
        // must leave window fallback usable until a mount actually succeeds.
        self.due.is_some()
    }
    pub(super) fn retry_desktop(&mut self, now: Instant) {
        if self.fallback_check.is_some() {
            self.fallback_check = Some(now);
        } else {
            self.start(now);
        }
    }
    pub(super) fn desktop_ready(&mut self, now: Instant, blocked: bool) -> bool {
        if self.ready(now, blocked) {
            return true;
        }
        if !blocked && self.fallback_check.is_some_and(|at| now >= at) {
            self.fallback_check = Some(now + RECHECK);
            return true;
        }
        false
    }
    pub(super) fn ready(&mut self, now: Instant, locked: bool) -> bool {
        let Some(due) = self.due.as_mut() else {
            return false;
        };
        if locked {
            // Do not keep a long pre-lock delay on unlock. Keep the retry
            // budget, and never push the deadline out on repeated lock ticks.
            *due = (*due).min(now + Duration::from_secs(BACKOFF[0]));
            return false;
        }
        now >= *due
    }
    pub(super) fn attached(&mut self, now: Instant) {
        self.due = None;
        self.fallback_check = None;
        self.attached = Some(now);
    }
    // Brief success followed by immediate shell loss still consumes a retry.
    pub(super) fn lost(&mut self, now: Instant) {
        if self
            .attached
            .take()
            .is_some_and(|t| now.duration_since(t) >= STABLE)
        {
            self.failures = 0;
        }
        self.due = BACKOFF
            .get(self.failures)
            .map(|&s| now + Duration::from_secs(s));
        self.fallback_check = self.due.is_none().then(|| now + RECHECK);
        self.failures = self.failures.saturating_add(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn resume_never_unlocks_a_locked_session_and_a_lost_resume_is_bounded() {
        let now = Instant::now();
        for notice in [
            PBT_APMRESUMESUSPEND,
            PBT_APMRESUMEAUTOMATIC,
            PBT_APMRESUMECRITICAL,
            PBT_APMRESUMESTANDBY,
        ] {
            let mut p = Power::default();
            p.notice(PBT_APMSUSPEND, now);
            assert!(p.blocked(false, now));
            p.notice(notice, now);
            assert!(p.blocked(true, now));
            assert!(!p.blocked(false, now));
        }
        let mut p = Power::default();
        p.notice(PBT_APMSUSPEND, now);
        assert!(p.blocked(false, now + Duration::from_secs(4)));
        assert!(!p.blocked(false, now + Duration::from_secs(5)));
        assert!(p.blocked(true, now + Duration::from_secs(500)));
    }

    #[test]
    fn unplug_saver_and_uncertain_power_never_animate() {
        let mut p = Power::default();
        let mut scene = Scene::default();
        scene.conditions.high_rate = true;
        for (ac, saver, expected) in [
            (1, 0, Schedule::Live(30)),
            (0, 0, Schedule::Still),
            (255, 0, Schedule::Still),
            (1, 1, Schedule::Still),
            (1, 0, Schedule::Live(30)),
            (255, 0, Schedule::Still),
        ] {
            p.apply(
                &mut scene,
                Some(SYSTEM_POWER_STATUS {
                    ACLineStatus: ac,
                    SystemStatusFlag: saver,
                    ..Default::default()
                }),
            );
            assert_eq!(p.schedule(&scene), expected);
        }
        p.apply(&mut scene, None);
        assert_eq!(p.schedule(&scene), Schedule::Still);
        scene.conditions.covered = true;
        assert_eq!(p.schedule(&scene), Schedule::Hidden);
    }

    #[test]
    fn only_explicit_exit_stops_production() {
        assert_eq!(style(true).0 & WS_EX_APPWINDOW.0, 0);
        assert_ne!(style(true).0 & WS_EX_TOOLWINDOW.0, 0);
        assert_eq!(style(false).0, 0);
        assert_eq!(close(true, false), Close::Return);
        assert_eq!(close(true, true), Close::Exit);
        assert_eq!(close(false, false), Close::Exit);
    }
    #[test]
    fn desktop_fallback_keeps_window_usable_and_rechecks_after_unlock() {
        let mut r = Recovery::default();
        let mut t = Instant::now();
        r.start(t);
        for sec in BACKOFF {
            assert!(r.desktop_ready(t, false));
            r.lost(t);
            t += Duration::from_secs(sec);
        }
        assert!(r.desktop_ready(t, false));
        r.lost(t);
        assert!(!r.pending());
        for _ in 0..3 {
            assert!(!r.desktop_ready(t + RECHECK - Duration::from_millis(1), false));
            t += RECHECK;
            assert!(!r.ready(t, false)); // Island retries stay bounded.
            assert!(r.desktop_ready(t, false));
            r.lost(t);
            assert!(!r.pending());
        }
        t += RECHECK * 4;
        assert!(!r.desktop_ready(t, true));
        assert!(r.desktop_ready(t, false));
        r.lost(t);
        r.retry_desktop(t); // Ctrl+D need not wait another minute.
        assert!(!r.pending());
        assert!(r.desktop_ready(t, false));
        r.attached(t);
        assert!(!r.desktop_ready(t + RECHECK, false));
        r.lost(t + RECHECK);
        assert!(r.pending());
    }

    #[test]
    fn late_shell_and_duplicate_notifications_are_bounded() {
        let mut r = Recovery::default();
        let mut t = Instant::now();
        r.start(t);
        assert!(r.ready(t, false));
        for sec in BACKOFF {
            r.lost(t);
            r.start(t);
            assert!(!r.ready(t, false));
            t += Duration::from_secs(sec);
            assert!(!r.ready(t, true));
            assert!(r.ready(t, false));
        }
        r.lost(t);
        assert!(!r.pending());
        assert!(!r.ready(t + Duration::from_secs(3600), false));
        r.start(t);
        assert!(r.ready(t, false));
    }
    #[test]
    fn unlock_shortens_a_long_retry_without_restarting_the_budget() {
        let mut r = Recovery::default();
        let mut t = Instant::now();
        r.start(t);
        for sec in &BACKOFF[..BACKOFF.len() - 1] {
            r.lost(t);
            t += Duration::from_secs(*sec);
            assert!(r.ready(t, false));
        }
        r.lost(t);
        assert!(!r.ready(t + Duration::from_millis(50), false));
        for i in 1..=10 {
            assert!(!r.ready(t + Duration::from_millis(i * 200), true));
        }
        t += Duration::from_secs(2);
        assert!(r.ready(t, false));
        r.lost(t);
        assert!(!r.pending());
        assert!(!r.ready(t, true));
        assert!(!r.ready(t + Duration::from_secs(60), false));
    }
    #[test]
    fn stable_mount_resets_budget_but_flapping_does_not() {
        let mut r = Recovery::default();
        let mut t = Instant::now();
        for _ in 0..=BACKOFF.len() {
            r.attached(t);
            assert!(!r.pending());
            r.lost(t);
            t += Duration::from_secs(30);
        }
        assert!(!r.pending());
        r.attached(t);
        t += STABLE;
        r.lost(t);
        assert!(!r.ready(t, false));
        assert!(r.ready(t + Duration::from_secs(1), false));
    }
}

use super::*;
use std::{
    path::PathBuf,
    time::{Duration, Instant},
};

// No fallback to the real user profile, even on an uninitialized test thread.
thread_local! {
    static AUTHORIZED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static ROOT: RefCell<Option<PathBuf>> = const {RefCell::new(None)};
}
pub(super) fn authorized() -> bool {
    AUTHORIZED.with(|v| v.get())
}
pub(super) fn preference_root() -> Result<PathBuf> {
    ROOT.with(|v| v.borrow().clone())
        .context("missing isolated test directory")
}
struct Fixture(PathBuf);
impl Fixture {
    fn new() -> Result<Self> {
        let path = std::env::temp_dir().join(format!(
            "shanhe-manual-summary-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)?
                .as_nanos()
        ));
        std::fs::create_dir(&path)?;
        ROOT.with(|v| *v.borrow_mut() = Some(path.clone()));
        AUTHORIZED.with(|v| v.set(false));
        Ok(Self(path))
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        ROOT.with(|v| *v.borrow_mut() = None);
        AUTHORIZED.with(|v| v.set(false));
        let _ = std::fs::remove_dir(&self.0);
    }
}
static UI: std::sync::Mutex<()> = std::sync::Mutex::new(());
static HOLD_GENERATION: std::sync::Mutex<Option<std::sync::mpsc::Receiver<()>>> =
    std::sync::Mutex::new(None);

// The test binary cannot reach a real collection, model or archive.
pub(super) fn mock(job: Job) -> Output {
    match job {
        Job::Preview(r) => Ok(Reply::Preview(r, engine::sample_preview())),
        Job::Generate(r, p) => {
            let gate = HOLD_GENERATION.lock().unwrap().take();
            if let Some(gate) = gate {
                gate.recv_timeout(Duration::from_secs(5))
                    .map_err(|_| "模拟生成超时")?;
            }
            if p.count == 0 || !r.sources.contains(&true) {
                return Err("空预览".into());
            }
            Ok(Reply::Generated(engine::sample_report()))
        }
        Job::History(q) => {
            let a = engine::sample_report();
            let mut b = a.clone();
            b.title = "往期示例 · 阅读活动".into();
            b.body = "虚构的读书会安排".into();
            b.evidence = "[B1] 虚构的随笔".into();
            Ok(Reply::History(
                vec![a, b]
                    .into_iter()
                    .filter(|r| r.title.contains(&q) || r.body.contains(&q))
                    .collect(),
            ))
        }
        Job::Ask(r, q) => Ok(Reply::Answer(
            q,
            format!(
                "模拟答复 · {}\r\n\r\n教室调整仍待教务处确认。 [E00004] [E00005]",
                r.title
            ),
        )),
    }
}

#[test]
fn history_versions_stay_visible() {
    assert_eq!(
        list_title("2026-12-24 至 2026-12-25 工作总结 · 第 1 版"),
        "第1版  26.12.24–12.25  总结"
    );
    assert_eq!(
        list_title("2026-12-24 至 2027-01-01 工作总结 · 第 22 版"),
        "第22版  26.12.24–27.01.01  总结"
    );
    assert!(list_title("2026-12-24 工作日报 · 第 3 版 · 恢复副本").starts_with("第3版·副本"));
}
#[test]
fn dates_validate_leap_days_and_monday_boundary() {
    assert!(valid("2028-02-29"));
    for bad in [
        "2027-02-29",
        "2027-02-30",
        "2027-00-01",
        "2027-01-00",
        "２０２７-1",
        "2026-1-2",
    ] {
        assert!(!valid(bad));
    }
    let sun = SYSTEMTIME {
        wYear: 2027,
        wMonth: 1,
        wDay: 3,
        wDayOfWeek: 0,
        ..Default::default()
    };
    assert_eq!(dates(sun, WEEK), ("2026-12-28".into(), "2027-01-03".into()));
    assert_eq!(dates(sun, MONTH).0, "2027-01-01");
    assert_eq!(dates(sun, TODAY).0, "2027-01-03");
}

struct Hidden(HWND);
impl Drop for Hidden {
    fn drop(&mut self) {
        unsafe {
            let _ = DestroyWindow(self.0);
        }
    }
}
fn state<T>(read: impl FnOnce(&Pane) -> T) -> T {
    PANEL.with(|slot| read(slot.borrow().as_ref().unwrap()))
}
impl Hidden {
    unsafe fn refresh_settings(&self) {
        SendMessageW(self.0, WM_EXITMENULOOP, WPARAM(1), LPARAM(0));
        let mut msg = MSG::default();
        assert!(PeekMessageW(
            &mut msg,
            self.0,
            native::REFRESH_SETTINGS,
            native::REFRESH_SETTINGS,
            PM_REMOVE
        )
        .as_bool());
        DispatchMessageW(&msg);
    }
    unsafe fn ctl(&self, id: usize) -> HWND {
        GetDlgItem(self.0, id as i32).unwrap()
    }
    unsafe fn click(&self, id: usize) {
        let code = if id == REPORTS { LBN_SELCHANGE } else { 0 };
        SendMessageW(
            self.0,
            WM_COMMAND,
            WPARAM(id | ((code as usize) << 16)),
            LPARAM(self.ctl(id).0 as _),
        );
        assert!(!IsWindowVisible(self.0).as_bool());
    }
    unsafe fn finish(&self) {
        let start = Instant::now();
        while state(|p| p.worker.is_some()) {
            assert!(start.elapsed() < Duration::from_secs(5));
            std::thread::sleep(Duration::from_millis(3));
            SendMessageW(self.0, WM_TIMER, WPARAM(POLL), LPARAM(0));
        }
    }
    unsafe fn proof(&self, name: &str) -> Result<()> {
        if let Some(base) = std::env::var_os("SHANHE_SUMMARY_PROOF") {
            let base = PathBuf::from(base);
            std::fs::create_dir_all(&base)?;
            crate::panels::capture(self.0, &base.join(format!("summary-{name}.bmp")), false)?;
        }
        Ok(())
    }
}
#[test]
fn slow_manual_report_blocks_restore_and_defers_exit_until_joined() -> Result<()> {
    let _guard = UI.lock().unwrap_or_else(|e| e.into_inner());
    let _fixture = Fixture::new()?;
    unsafe {
        let win = Hidden(open(HWND::default())?);
        win.click(PREVIEW);
        win.finish();
        win.click(GENERATE);
        let (resume, gate) = std::sync::mpsc::channel();
        *HOLD_GENERATION.lock().unwrap() = Some(gate);
        win.click(SEND);
        assert!(busy());
        assert!(pause_if_idle().is_none());
        SendMessageW(win.0, WM_CLOSE, WPARAM(0), LPARAM(0));
        assert!(IsWindow(win.0).as_bool() && busy());
        SendMessageW(win.0, WM_TIMER, WPARAM(POLL), LPARAM(0));
        assert!(busy());
        resume.send(())?;
        win.finish();
        assert!(!busy());
        assert!(state(|p| p.archive && p.reports.len() == 1));
        // A nested dialog may dispatch another command while the controller
        // is asking about unsaved editors. Reject any new work until it returns.
        let pause = pause_if_idle().unwrap();
        assert!(pause_if_idle().is_none());
        win.click(FIND);
        assert!(!busy());
        drop(pause);
        win.click(FIND);
        assert!(busy());
        win.finish();
        assert!(!busy());
    }
    Ok(())
}
#[test]
fn hidden_work_source_preference() -> Result<()> {
    let _guard = UI.lock().unwrap_or_else(|e| e.into_inner());
    let fixture = Fixture::new()?;
    unsafe {
        let source = FIRST + 3;
        let win = Hidden(open(HWND::default())?);
        assert_eq!(state(|p| p.get(COUNT)), "4 / 5");
        win.click(source);
        assert!(!state(|p| p.sources[3]));
        assert_eq!(std::fs::read_dir(&fixture.0)?.count(), 0);
        drop(win);

        AUTHORIZED.with(|v| v.set(true));
        let win = Hidden(open(HWND::default())?);
        assert_eq!(state(|p| p.get(COUNT)), "5 / 5");
        win.click(FIRST);
        win.click(source);
        assert_eq!(state(|p| p.sources), [false, true, true, false, true]);
        assert_eq!(std::fs::read_dir(&fixture.0)?.count(), 1);
        drop(win);
        // A fresh reader must obtain the exclusion from disk alone.
        let path = fixture.0.clone();
        assert!(!std::thread::spawn(move || {
            ROOT.with(|v| *v.borrow_mut() = Some(path));
            AUTHORIZED.with(|v| v.set(true));
            work::selected()
        })
        .join()
        .unwrap());
        let win = Hidden(open(HWND::default())?);
        assert_eq!(state(|p| p.sources), [true, true, true, false, true]);
        AUTHORIZED.with(|v| v.set(false));
        win.refresh_settings();
        AUTHORIZED.with(|v| v.set(true));
        win.refresh_settings();
        assert!(!state(|p| p.sources[3]));
        win.click(source);
        assert!(state(|p| p.sources[3]));
        assert_eq!(std::fs::read_dir(&fixture.0)?.count(), 0);
        drop(win);

        let win = Hidden(open(HWND::default())?);
        assert!(state(|p| p.sources[3]));
        win.click(PREVIEW);
        win.finish();
        win.click(GENERATE);
        assert!(state(|p| p.confirm.is_some()));
        AUTHORIZED.with(|v| v.set(false));
        win.refresh_settings();
        assert!(state(|p| !p.sources[3]
            && p.preview.is_none()
            && p.confirm.is_none()));
        assert_eq!(state(|p| p.get(COUNT)), "4 / 5");
        win.click(SEND);
        assert!(state(|p| p.worker.is_none() && p.reports.is_empty()));
        drop(win);

        let win = Hidden(open(HWND::default())?);
        assert!(!state(|p| p.sources[3]));
        AUTHORIZED.with(|v| v.set(true));
        win.refresh_settings();
        assert!(state(|p| p.sources[3]));
        win.click(PREVIEW);
        AUTHORIZED.with(|v| v.set(false));
        win.finish();
        assert!(state(|p| !p.sources[3] && p.preview.is_none()));
        AUTHORIZED.with(|v| v.set(true));
        win.refresh_settings();
        win.click(PREVIEW);
        win.finish();
        win.click(GENERATE);
        AUTHORIZED.with(|v| v.set(false));
        // No activation event here: confirmation itself must recheck.
        win.click(SEND);
        assert!(state(|p| !p.sources[3]
            && p.confirm.is_none()
            && p.preview.is_none()
            && p.worker.is_none()));
        assert_eq!(std::fs::read_dir(&fixture.0)?.count(), 0);
    }
    Ok(())
}
#[test]
fn hidden_summary_roundtrip() -> Result<()> {
    let _guard = UI.lock().unwrap_or_else(|e| e.into_inner());
    let _fixture = Fixture::new()?;
    unsafe {
        let win = Hidden(open(HWND::default())?);
        assert_eq!(open(HWND::default())?, win.0);
        assert!(!state(|p| p.sources[3]));
        for (id, selection) in [
            (WEEK, engine::Selection::Week),
            (MONTH, engine::Selection::Month),
            (TODAY, engine::Selection::Day),
        ] {
            win.click(id);
            assert_eq!(state(|p| p.range().unwrap().selection), selection);
        }
        AUTHORIZED.with(|v| v.set(true));
        win.refresh_settings();
        assert!(state(|p| p.sources[3]));
        win.click(PREVIEW);
        win.finish();
        assert!(state(|p| p.preview.is_some()));
        win.click(FIRST);
        assert!(state(|p| p.preview.is_none()));
        win.click(FIRST);
        win.click(PREVIEW);
        win.finish();
        SetWindowTextW(win.ctl(FROM), w!("2027-02-29"))?;
        assert!(state(|p| p.preview.is_none()));
        win.click(PREVIEW);
        assert!(state(|p| p.worker.is_none()));
        win.click(TODAY);
        SetWindowTextW(win.ctl(FROM), w!("2026-12-24"))?;
        SetWindowTextW(win.ctl(TO), w!("2026-12-25"))?;
        assert_eq!(
            state(|p| p.range().unwrap().selection),
            engine::Selection::Custom
        );
        win.click(PREVIEW);
        win.finish();
        win.proof("preview")?;
        win.click(GENERATE);
        assert!(state(
            |p| matches!(p.confirm, Some(Job::Generate(..))) && p.worker.is_none()
        ));
        win.proof("confirm")?;
        win.click(CANCEL);
        assert!(state(|p| p.confirm.is_none() && p.reports.is_empty()));
        win.click(GENERATE);
        win.click(SEND);
        win.finish();
        assert!(state(|p| p.archive && p.selected == Some(0)));
        win.click(ARCHIVE);
        win.finish();
        assert_eq!(state(|p| p.reports.len()), 2);
        win.proof("history")?;
        win.click(EVIDENCE);
        assert_eq!(state(|p| p.tab), EVIDENCE);
        win.proof("evidence")?;
        win.click(CHAT);
        win.click(ASK);
        assert!(state(|p| p.confirm.is_none()));
        SetWindowTextW(win.ctl(QUESTION), w!("哪些工作还需要跟进？"))?;
        win.click(ASK);
        assert!(state(
            |p| matches!(p.confirm, Some(Job::Ask(..))) && p.worker.is_none()
        ));
        win.proof("question")?;
        win.click(CANCEL);
        assert!(state(|p| p.answer.is_empty()));
        win.click(ASK);
        win.click(SEND);
        win.finish();
        assert!(state(|p| p.answer.contains("模拟答复")));
        win.proof("answer")?;
        SendMessageW(win.ctl(REPORTS), LB_SETCURSEL, WPARAM(1), LPARAM(0));
        win.click(REPORTS);
        assert!(state(|p| p.selected == Some(1) && p.answer.is_empty()));
        SetWindowTextW(win.ctl(SEARCH), w!("虚构的读书会安排"))?;
        win.click(FIND);
        win.finish();
        assert!(state(
            |p| p.reports.len() == 1 && p.report().unwrap().title.contains("阅读活动")
        ));
        win.proof("search")?;
        drop(win);
        assert_eq!(WINDOW.load(Ordering::Acquire), 0);
    }
    Ok(())
}

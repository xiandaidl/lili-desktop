//! Opt-in session or 60 second trial on a Windows 11 raised desktop.
//! Only a live office mount can ask Explorer to initialize its own background.
//! Never reparent the shell, change wallpaper or modify other programs' windows.
pub mod office_input;
use std::time::{Duration, Instant};
use windows::{
    core::*,
    Win32::{Foundation::*, System::LibraryLoader::GetModuleHandleW, UI::WindowsAndMessaging::*},
};

pub const DEADLINE: Duration = Duration::from_secs(60);
const LAYER: PCWSTR = w!("Shanhe.LocalLayer.v02");
fn unsupported() -> Error {
    Error::new(
        E_FAIL,
        "未检测到可安全试用的单屏桌面层。已保留原桌面，请使用窗口预览。",
    )
}
unsafe fn pid(w: HWND) -> u32 {
    let mut p = 0;
    GetWindowThreadProcessId(w, Some(&mut p));
    p
}
unsafe fn class_is(w: HWND, expected: &str) -> bool {
    let mut buf = [0; 96];
    let n = GetClassNameW(w, &mut buf);
    buf[..n as usize]
        .iter()
        .copied()
        .eq(expected.encode_utf16())
}
unsafe fn client(h: HWND) -> Result<RECT> {
    let mut r = RECT::default();
    GetClientRect(h, &mut r)?;
    if r.right <= 0 || r.bottom <= 0 {
        return Err(unsupported());
    }
    Ok(r)
}
#[derive(Clone, Copy, PartialEq, Debug)]
struct Host {
    root: HWND,
    owner: u32,
    icons: HWND,
    wall: Option<HWND>,
    area: RECT,
}
// A cold raised desktop may have no WorkerW at all. Walk direct siblings
// through a known last child: a failed lookup is not proof of absence.
// Rechecked before reveal and during the ordinary host health check.
unsafe fn background_worker(root: HWND, icons: HWND, owner: u32) -> Result<Option<HWND>> {
    let mut child = GetWindow(root, GW_CHILD)?;
    let last = GetWindow(icons, GW_HWNDLAST)?;
    let mut seen_icons = false;
    let mut wall = None;
    // A changing shell must not leave the UI thread chasing a sibling cycle.
    for _ in 0..64 {
        if GetParent(child).ok() != Some(root) {
            return Err(unsupported());
        }
        if child == icons {
            seen_icons = true;
        } else {
            let mut name = [0u16; 256];
            let n = GetClassNameW(child, &mut name);
            if n <= 0 {
                return Err(unsupported());
            }
            if name[..n as usize]
                .iter()
                .copied()
                .eq("WorkerW".encode_utf16())
            {
                if !valid_worker(
                    seen_icons,
                    wall.is_some(),
                    owner,
                    pid(child),
                    IsWindowVisible(child).as_bool(),
                ) {
                    return Err(unsupported());
                }
                wall = Some(child);
            }
        }
        if child == last {
            if !seen_icons
                || GetWindow(icons, GW_HWNDLAST).ok() != Some(last)
                || FindWindowExW(root, None, w!("WorkerW"), None).ok() != wall
            {
                return Err(unsupported());
            }
            return Ok(wall);
        }
        child = GetWindow(child, GW_HWNDNEXT)?;
    }
    Err(unsupported())
}
fn valid_worker(
    below_icons: bool,
    duplicate: bool,
    owner: u32,
    worker: u32,
    visible: bool,
) -> bool {
    below_icons && !duplicate && owner != 0 && worker == owner && visible
}
impl Host {
    unsafe fn discover() -> Result<Self> {
        let root = GetShellWindow();
        if root.0.is_null()
            || !class_is(root, "Progman")
            || GetSystemMetrics(SM_CMONITORS) != 1
            || GetWindowLongW(root, GWL_EXSTYLE) as u32 & WS_EX_NOREDIRECTIONBITMAP.0 == 0
        {
            return Err(unsupported());
        }
        let icons =
            FindWindowExW(root, None, w!("SHELLDLL_DefView"), None).map_err(|_| unsupported())?;
        let owner = pid(root);
        let area = client(root)?;
        if owner == 0
            || owner != pid(icons)
            || FindWindowExW(root, icons, w!("SHELLDLL_DefView"), None).is_ok()
            || !IsWindowVisible(icons).as_bool()
            || GetWindowLongW(icons, GWL_EXSTYLE) as u32 & WS_EX_LAYERED.0 == 0
            || area.right != GetSystemMetrics(SM_CXSCREEN)
            || area.bottom != GetSystemMetrics(SM_CYSCREEN)
        {
            return Err(unsupported());
        }
        Ok(Self {
            root,
            owner,
            icons,
            wall: background_worker(root, icons, owner)?,
            area,
        })
    }
    unsafe fn available() -> Result<Self> {
        let host = Self::discover()?;
        if FindWindowExW(host.root, None, LAYER, None).is_ok() {
            return Err(Error::new(E_FAIL, "已有一个桌面画面，请先结束上一次运行。"));
        }
        Ok(host)
    }
}

unsafe fn is_explorer(owner: u32) -> bool {
    use windows::Win32::System::{SystemInformation::GetWindowsDirectoryW, Threading::*};
    let mut dir = [0u16; 1024];
    let n = GetWindowsDirectoryW(Some(&mut dir)) as usize;
    if n == 0 || n >= dir.len() {
        return false;
    }
    let Ok(process) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, owner) else {
        return false;
    };
    let mut path = [0u16; 1024];
    let mut len = path.len() as u32;
    let read = QueryFullProcessImageNameW(
        process,
        PROCESS_NAME_WIN32,
        PWSTR(path.as_mut_ptr()),
        &mut len,
    );
    let _ = CloseHandle(process);
    read.is_ok()
        && String::from_utf16_lossy(&path[..len as usize]).eq_ignore_ascii_case(&format!(
            r"{}\explorer.exe",
            String::from_utf16_lossy(&dir[..n])
        ))
}

#[derive(Default)]
pub(crate) struct ShellInit {
    last: Option<Instant>,
    awaiting: Option<(HWND, u32)>,
}
impl ShellInit {
    // One completed handshake per missing background. Even after a timeout or
    // rapid shell churn the normal recovery timer may only probe for a minute.
    fn resolve(
        &mut self,
        host: Host,
        now: Instant,
        mut refresh: impl FnMut() -> Result<Host>,
        mut request: impl FnMut(isize) -> Result<()>,
    ) -> Result<Host> {
        let key = (host.root, host.owner);
        if host.wall.is_some() {
            self.awaiting = None;
            return Ok(host);
        }
        if self.awaiting == Some(key)
            || self
                .last
                .is_some_and(|at| now.duration_since(at) < Duration::from_secs(60))
        {
            return Err(unsupported());
        }
        // Revalidate after checking the process and after each synchronous
        // request. A successful send alone says nothing about the desktop.
        let mut probe = || -> Result<Host> {
            let current = refresh()?;
            if (Host {
                wall: None,
                ..current
            }) != host
            {
                return Err(unsupported());
            }
            Ok(current)
        };
        let mut current = probe()?;
        for phase in [0, 1] {
            if current.wall.is_some() {
                break;
            }
            self.last = Some(now);
            request(phase)?;
            if phase == 1 {
                self.awaiting = Some(key);
            }
            current = probe()?;
        }
        current.wall.ok_or_else(unsupported)?;
        self.awaiting = None;
        Ok(current)
    }
}
pub unsafe fn inspect() -> String {
    match Host::discover(){
      Ok(h)=> format!("Windows 11 raised desktop, single display {} x {}, icon layer found, WorkerW {}. Read-only inspection.",h.area.right,h.area.bottom,if h.wall.is_some() {"present"} else {"absent"}),
      Err(_)=>"No compatible raised desktop detected. Window preview only.".into()
   }
}

unsafe extern "system" fn surface_proc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    match m {
        WM_NCHITTEST => LRESULT(HTTRANSPARENT as isize),
        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
        WM_ERASEBKGND => LRESULT(1),
        _ => DefWindowProcW(h, m, w, l),
    }
}
pub unsafe fn register() -> Result<()> {
    let wc = WNDCLASSW {
        hInstance: GetModuleHandleW(None)?.into(),
        lpszClassName: LAYER,
        lpfnWndProc: Some(surface_proc),
        ..Default::default()
    };
    if RegisterClassW(&wc) == 0 {
        return Err(Error::from_win32());
    }
    Ok(())
}
pub struct Layer {
    pub hwnd: HWND,
    host: Host,
    start: Instant,
}
impl Drop for Layer {
    fn drop(&mut self) {
        unsafe {
            if IsWindow(self.hwnd).as_bool()
                && pid(self.hwnd) == std::process::id()
                && class_is(self.hwnd, "Shanhe.LocalLayer.v02")
            {
                let _ = DestroyWindow(self.hwnd);
            }
        }
    }
}
impl Layer {
    pub unsafe fn prepare() -> Result<Self> {
        Self::create(Host::available()?)
    }
    pub(crate) unsafe fn prepare_office(init: &mut ShellInit) -> Result<Self> {
        if !crate::PRODUCTION || cfg!(test) {
            return Err(unsupported());
        }
        let host = Host::available()?;
        if host.wall.is_none() && !is_explorer(host.owner) {
            return Err(unsupported());
        }
        let host = init.resolve(
            host,
            Instant::now(),
            || Host::available(),
            |phase| {
                let sent = SendMessageTimeoutW(
                    host.root,
                    0x052C,
                    WPARAM(13),
                    LPARAM(phase),
                    SMTO_BLOCK | SMTO_ABORTIFHUNG,
                    1000,
                    None,
                );
                if sent.0 == 0 {
                    return Err(unsupported());
                }
                Ok(())
            },
        )?;
        Self::create(host)
    }
    unsafe fn create(host: Host) -> Result<Self> {
        // An icon-only parent accepts our child but Explorer can still paint
        // the system wallpaper over it. Never mark this layout as mounted.
        host.wall.ok_or_else(unsupported)?;
        let hwnd = CreateWindowExW(
            WS_EX_NOACTIVATE | WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOOLWINDOW,
            LAYER,
            w!("狸狸通讯社 · 临时画面"),
            WS_CHILD | WS_DISABLED,
            0,
            0,
            host.area.right,
            host.area.bottom,
            host.root,
            None,
            GetModuleHandleW(None)?,
            None,
        )?;
        let layer = Self {
            hwnd,
            host,
            start: Instant::now(),
        };
        SetLayeredWindowAttributes(hwnd, COLORREF(0), 255, LWA_ALPHA)?;
        layer.place(false)?;
        Ok(layer)
    }
    unsafe fn place(&self, show: bool) -> Result<()> {
        let mut flags = SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE;
        if show {
            flags |= SWP_SHOWWINDOW
        }
        SetWindowPos(self.hwnd, self.host.icons, 0, 0, 0, 0, flags)?;
        if !self.in_position() {
            return Err(unsupported());
        }
        Ok(())
    }
    pub unsafe fn reveal(&self) -> Result<()> {
        if Host::discover()? != self.host {
            return Err(unsupported());
        }
        self.place(true)
    }
    unsafe fn in_position(&self) -> bool {
        GetParent(self.hwnd).ok() == Some(self.host.root)
            && GetWindow(self.hwnd, GW_HWNDPREV).ok() == Some(self.host.icons)
            && client(self.hwnd).ok() == Some(self.host.area)
    }
    pub unsafe fn finished(&self) -> bool {
        self.should_stop(true)
    }
    pub unsafe fn should_stop(&self, timed: bool) -> bool {
        timeout(timed, self.start.elapsed())
            || Host::discover().ok() != Some(self.host)
            || !self.in_position()
            || !IsWindowVisible(self.hwnd).as_bool()
    }
    unsafe fn opaque_frame(&self, window: HWND) -> Option<RECT> {
        if window.0.is_null()
            || window == self.host.root
            || Some(window) == self.host.wall
            || window == self.hwnd
            || IsIconic(window).as_bool()
            || !IsWindowVisible(window).as_bool()
        {
            return None;
        }
        let style = GetWindowLongW(window, GWL_EXSTYLE) as u32;
        if style & WS_EX_TRANSPARENT.0 != 0 {
            return None;
        }
        if style & WS_EX_LAYERED.0 != 0 {
            // Per-pixel alpha, colour keys and unknown opacity are inconclusive.
            let mut alpha = 0;
            let mut flags = LAYERED_WINDOW_ATTRIBUTES_FLAGS::default();
            GetLayeredWindowAttributes(window, None, Some(&mut alpha), Some(&mut flags)).ok()?;
            if flags != LWA_ALPHA || alpha != 255 {
                return None;
            }
        }
        let mut frame = RECT::default();
        GetWindowRect(window, &mut frame).ok()?;
        Some(frame)
    }
    pub unsafe fn covered(&self) -> bool {
        let Some(frame) = self.opaque_frame(GetForegroundWindow()) else {
            return false;
        };
        let mut work = RECT::default();
        if SystemParametersInfoW(
            SPI_GETWORKAREA,
            0,
            Some((&mut work as *mut RECT).cast()),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
        .is_err()
        {
            return false;
        }
        occluded(self.host.area, work, frame, |point| {
            self.opaque_frame(GetAncestor(WindowFromPoint(point), GA_ROOT))
        })
    }
}
fn timeout(timed: bool, elapsed: Duration) -> bool {
    timed && elapsed >= DEADLINE
}
fn covers(f: RECT, work: RECT) -> bool {
    f.left <= work.left && f.top <= work.top && f.right >= work.right && f.bottom >= work.bottom
}

// A dialog may be in front of a maximized window. Probe just one exposed
// strip to find a candidate, then require its entire frame to cover the work
// area. Never infer coverage from the hit alone or remember it across checks.
fn occluded(
    screen: RECT,
    work: RECT,
    front: RECT,
    probe: impl FnOnce(POINT) -> Option<RECT>,
) -> bool {
    if work.left >= work.right || work.top >= work.bottom || !covers(screen, work) {
        return false;
    }
    if covers(front, work) {
        return true;
    }
    let mut point = POINT {
        x: work.left.midpoint(work.right),
        y: work.top.midpoint(work.bottom),
    };
    if front.left > work.left {
        point.x = work.left.midpoint(front.left.min(work.right));
    } else if front.right < work.right {
        point.x = front.right.max(work.left).midpoint(work.right);
    } else if front.top > work.top {
        point.y = work.top.midpoint(front.top.min(work.bottom));
    } else {
        point.y = front.bottom.max(work.top).midpoint(work.bottom);
    }
    probe(point).is_some_and(|frame| covers(frame, work))
}

// Rehearse on a private, invisible window. No system desktop HWND is modified.
pub unsafe fn rehearsal<F: FnOnce(HWND) -> Result<()>>(paint: F) -> Result<()> {
    rehearsal_at(1200, 800, paint)
}
pub unsafe fn rehearsal_at<F: FnOnce(HWND) -> Result<()>>(
    width: i32,
    height: i32,
    paint: F,
) -> Result<()> {
    let module = GetModuleHandleW(None)?;
    let root = CreateWindowExW(
        WS_EX_NOACTIVATE,
        w!("STATIC"),
        None,
        WS_POPUP,
        0,
        0,
        width,
        height,
        None,
        None,
        module,
        None,
    )?;
    let run = (|| -> Result<()> {
        let child = || {
            CreateWindowExW(
                WINDOW_EX_STYLE::default(),
                w!("STATIC"),
                None,
                WS_CHILD,
                0,
                0,
                width,
                height,
                root,
                None,
                module,
                None,
            )
        };
        let icons = child()?;
        let wall = child()?;
        SetWindowPos(
            wall,
            HWND_BOTTOM,
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
        )?;
        let host = Host {
            root,
            owner: pid(root),
            icons,
            wall: Some(wall),
            area: client(root)?,
        };
        let tmp = Layer::create(host)?;
        let h = tmp.hwnd;
        paint(h)?;
        tmp.place(true)?;
        let pass = GetWindow(h, GW_HWNDNEXT).ok() == Some(wall)
            && GetWindowLongW(h, GWL_EXSTYLE) as u32 & WS_EX_TRANSPARENT.0 != 0
            && surface_proc(h, WM_NCHITTEST, WPARAM(0), LPARAM(0)).0 == HTTRANSPARENT as isize;
        drop(tmp);
        if !pass || IsWindow(h).as_bool() || GetWindow(icons, GW_HWNDNEXT).ok() != Some(wall) {
            return Err(Error::new(E_FAIL, "模拟桌面层级与退出检查失败"));
        }
        Ok(())
    })();
    let _ = DestroyWindow(root);
    run
}
#[cfg(test)]
mod tests {
    use super::*;

    fn simulated_host(ready: bool) -> Host {
        Host {
            root: HWND::default(),
            owner: 7,
            icons: HWND::default(),
            wall: ready.then(HWND::default),
            area: RECT::default(),
        }
    }

    #[test]
    fn shell_init_stops_as_soon_as_a_worker_appears() -> Result<()> {
        let cold = simulated_host(false);
        let ready = simulated_host(true);
        for after in 0..=2 {
            let mut init = ShellInit::default();
            let mut probes = 0;
            let mut sent = Vec::new();
            let result = init.resolve(
                cold,
                Instant::now(),
                || {
                    probes += 1;
                    Ok(if probes > after { ready } else { cold })
                },
                |phase| {
                    sent.push(phase);
                    Ok(())
                },
            )?;
            assert_eq!(result, ready);
            assert_eq!(sent, [0, 1][..after]);
            assert_eq!(
                init.resolve(ready, Instant::now(), || unreachable!(), |_| unreachable!())?,
                ready
            );
        }
        Ok(())
    }

    #[test]
    fn successful_sends_without_a_worker_never_mount_or_repeat() -> Result<()> {
        let cold = simulated_host(false);
        let ready = simulated_host(true);
        let now = Instant::now();
        let mut init = ShellInit::default();
        let mut sent = Vec::new();
        for seconds in [0, 1, 3, 60, 600] {
            assert!(init
                .resolve(
                    cold,
                    now + Duration::from_secs(seconds),
                    || Ok(cold),
                    |phase| {
                        sent.push(phase);
                        Ok(())
                    }
                )
                .is_err());
        }
        assert_eq!(sent, [0, 1]);
        assert_eq!(
            init.resolve(
                ready,
                now + Duration::from_secs(601),
                || unreachable!(),
                |_| unreachable!()
            )?,
            ready
        );
        assert_eq!(
            init.resolve(
                cold,
                now + Duration::from_secs(602),
                || Ok(ready),
                |_| unreachable!()
            )?,
            ready
        );
        Ok(())
    }

    #[test]
    fn timeout_and_shell_change_abort_the_pair_and_throttle_retries() {
        let cold = simulated_host(false);
        let now = Instant::now();
        for timeout in [true, false] {
            let mut init = ShellInit::default();
            let mut probes = 0;
            let mut sent = Vec::new();
            assert!(init
                .resolve(
                    cold,
                    now,
                    || {
                        probes += 1;
                        Ok(if probes == 1 {
                            cold
                        } else {
                            Host { owner: 8, ..cold }
                        })
                    },
                    |phase| {
                        sent.push(phase);
                        if timeout {
                            Err(unsupported())
                        } else {
                            Ok(())
                        }
                    }
                )
                .is_err());
            assert_eq!(sent, [0]);
            assert!(init
                .resolve(
                    cold,
                    now + Duration::from_secs(59),
                    || unreachable!(),
                    |_| unreachable!()
                )
                .is_err());
        }
    }

    #[test]
    fn test_build_cannot_initialize_explorer() {
        assert!(unsafe { Layer::prepare_office(&mut ShellInit::default()) }.is_err());
    }

    #[test]
    fn abnormal_worker_is_never_a_missing_background() {
        assert!(valid_worker(true, false, 7, 7, true));
        assert!(!valid_worker(false, false, 7, 7, true));
        assert!(!valid_worker(true, true, 7, 7, true));
        assert!(!valid_worker(true, false, 7, 8, true));
        assert!(!valid_worker(true, false, 7, 7, false));
        assert!(!valid_worker(true, false, 0, 0, true));
    }

    #[test]
    fn private_icon_only_host_cannot_report_a_successful_mount() -> Result<()> {
        unsafe {
            register()?;
            let module = GetModuleHandleW(None)?;
            // Synthetic, hidden STATIC windows only. Never discover Explorer.
            let root = CreateWindowExW(
                WS_EX_NOACTIVATE,
                w!("STATIC"),
                None,
                WS_POPUP,
                0,
                0,
                320,
                200,
                None,
                None,
                module,
                None,
            )?;
            let result = (|| -> Result<()> {
                let icons = CreateWindowExW(
                    WINDOW_EX_STYLE::default(),
                    w!("STATIC"),
                    None,
                    WS_CHILD,
                    0,
                    0,
                    320,
                    200,
                    root,
                    None,
                    module,
                    None,
                )?;
                let host = Host {
                    root,
                    owner: pid(root),
                    icons,
                    wall: background_worker(root, icons, pid(root))?,
                    area: client(root)?,
                };
                assert_eq!(host.wall, None);
                assert!(Layer::create(host).is_err());
                assert_eq!(background_worker(root, icons, pid(root))?, None);
                assert_eq!(GetWindow(root, GW_CHILD)?, icons);
                assert_eq!(GetWindow(icons, GW_HWNDLAST)?, icons);
                Ok(())
            })();
            let _ = DestroyWindow(root);
            result
        }
    }

    #[test]
    fn trial_deadline() {
        assert!(!timeout(true, Duration::from_millis(59999)));
        assert!(timeout(true, Duration::from_secs(60)));
        assert!(timeout(true, Duration::from_secs(61)));
        assert!(!timeout(false, Duration::from_secs(24 * 3600)));
    }
    #[test]
    fn dialog_over_maximized_window_stops_drawing_and_restores_without_stale_hits() {
        use crate::policy::{Conditions, Schedule};
        let screen = RECT {
            left: 0,
            top: 0,
            right: 3120,
            bottom: 2080,
        };
        let work = RECT {
            bottom: 1984,
            ..screen
        };
        let dialog = RECT {
            left: 1070,
            top: 700,
            right: 2050,
            bottom: 1320,
        };
        assert!(!covers(dialog, work));
        assert!(occluded(screen, work, work, |_| panic!(
            "unnecessary probe"
        )));
        let mut c = Conditions::default();
        for _ in 0..100 {
            c.covered = occluded(screen, work, dialog, |_| Some(work));
            assert_eq!(c.schedule(), Schedule::Hidden);
        }
        c.covered = occluded(screen, work, dialog, |_| None);
        assert_eq!(c.schedule(), Schedule::Live(15));
        c.locked = true;
        c.battery = true;
        assert_eq!(c.schedule(), Schedule::Hidden);
        c.locked = false;
        c.covered = occluded(screen, work, dialog, |_| {
            Some(RECT {
                right: 3119,
                ..work
            })
        });
        assert_eq!(c.schedule(), Schedule::Still);
    }
    #[test]
    fn probe_is_outside_front_and_bad_work_areas_cannot_suspend() {
        let screen = RECT {
            left: 0,
            top: 0,
            right: 3120,
            bottom: 2080,
        };
        let work = RECT {
            left: 80,
            top: 64,
            ..screen
        };
        for front in [
            RECT { left: 81, ..work },
            RECT { top: 65, ..work },
            RECT {
                right: 3119,
                ..work
            },
            RECT {
                bottom: 2079,
                ..work
            },
            RECT {
                left: 4000,
                right: 4800,
                ..work
            },
        ] {
            assert!(occluded(screen, work, front, |p| {
                let inside =
                    |r: RECT| (r.left..r.right).contains(&p.x) && (r.top..r.bottom).contains(&p.y);
                assert!(inside(work) && !inside(front));
                Some(screen)
            }));
        }
        for invalid in [
            RECT::default(),
            RECT {
                right: 3200,
                ..work
            },
        ] {
            assert!(!occluded(screen, invalid, screen, |_| panic!(
                "invalid work area"
            )));
        }
    }
    #[test]
    fn work_area_hides_for_maximized_and_fullscreen_only() {
        let work = RECT {
            left: 0,
            top: 0,
            right: 3120,
            bottom: 1984,
        };
        assert!(covers(work, work));
        assert!(covers(
            RECT {
                bottom: 2080,
                ..work
            },
            work
        ));
        assert!(covers(
            RECT {
                left: -8,
                top: -8,
                right: 3128,
                bottom: 1992
            },
            work
        ));
        assert!(!covers(RECT { left: 1560, ..work }, work));
        assert!(!covers(
            RECT {
                bottom: 1700,
                ..work
            },
            work
        ));
    }
}

//! Independent single-screen notch. No wallpaper texture, animation loop or global hooks.
use super::*;
use crate::{
    bridge::{Feed, Source},
    draw::island::{Face, Island, DRAFT, MINI_HEIGHT, MINI_WIDTH, SWITCH},
    modules::Sample,
};

use windows::{
    Foundation::Numerics::Matrix3x2,
    Win32::{System::Threading::*, UI::Input::KeyboardAndMouse::GetAsyncKeyState},
};
mod alerts;
mod ding;
mod eyes;
mod legacy;
mod motion;
mod paint;
use motion::{Motion, PANEL};
const HOVER: usize = 93;
const FRAME: usize = 94;
const WATCH: usize = 91;
const LEAVE: usize = 92;
const MENU: u32 = WM_APP + 65;
const CLASS: PCWSTR = w!("Shanhe.Notch.v06");

unsafe extern "system" fn window(h: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    match msg {
        WM_DESTROY => LRESULT(0),
        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
        WM_CONTEXTMENU => {
            let _ = PostMessageW(h, MENU, WPARAM(0), LPARAM(0));
            LRESULT(0)
        }
        WM_KILLFOCUS => DefWindowProcW(h, msg, w, l),
        _ => proc(h, msg, w, l),
    }
}
#[derive(Debug, Default, PartialEq, Eq, Clone, Copy)]
enum Style {
    #[default]
    Normal,
    Mini,
    Hidden,
}
fn direct_cards(office_prod: bool, message: u32, part: usize) -> bool {
    office_prod && message == WM_LBUTTONDOWN && matches!(part, 1 | draw::island::CARDS)
}
fn should_open_cards(manual: bool, fresh: bool, locked: bool, style: Style) -> bool {
    !locked && (manual || (fresh && style != Style::Hidden))
}
// Only a standalone island owns the panel collection. A mounted island may
// disappear without committing drafts or destroying any of the desktop tools.
pub(crate) unsafe fn close_island(embedded: bool, tools: &mut panels::Panels) -> bool {
    embedded || tools.finish()
}
fn policy(name: &str, full: bool, max: bool, overlap: bool) -> Style {
    if full
        || (overlap
            && matches!(
                name,
                "wps.exe" | "wpp.exe" | "et.exe" | "orca.exe" | "arke.exe"
            ))
    {
        return Style::Hidden;
    }
    if (max || overlap)
        && matches!(
            name,
            "chrome.exe" | "msedge.exe" | "firefox.exe" | "brave.exe" | "vivaldi.exe" | "opera.exe"
        )
    {
        Style::Mini
    } else {
        Style::Normal
    }
}
unsafe fn exe(h: HWND) -> String {
    let mut pid = 0;
    GetWindowThreadProcessId(h, Some(&mut pid));
    if pid == std::process::id() {
        return String::new();
    }
    let Ok(p) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else {
        return String::new();
    };
    let mut path = [0u16; 1024];
    let mut len = path.len() as u32;
    let ok = QueryFullProcessImageNameW(p, PROCESS_NAME_WIN32, PWSTR(path.as_mut_ptr()), &mut len);
    let _ = CloseHandle(p);
    if ok.is_err() {
        return String::new();
    }
    String::from_utf16_lossy(&path[..len as usize])
        .rsplit('\\')
        .next()
        .unwrap_or("")
        .to_ascii_lowercase()
}
#[derive(Default)]
struct Front {
    last: HWND,
    name: String,
}
impl Front {
    unsafe fn style(&mut self, sw: i32, sh: i32, anchor: i32, scale: f32) -> Style {
        if GetAsyncKeyState(VK_MENU.0 as i32) < 0 {
            return Style::Hidden;
        }
        let h = GetForegroundWindow();
        if h.0.is_null()
            || h == GetShellWindow()
            || h == GetDesktopWindow()
            || IsIconic(h).as_bool()
        {
            return Style::Normal;
        }
        if h != self.last {
            self.name = exe(h);
            self.last = h;
        }
        let mut rc = RECT::default();
        if GetWindowRect(h, &mut rc).is_err() {
            return Style::Normal;
        }
        let mut class = [0u16; 64];
        let len = GetClassNameW(h, &mut class) as usize;
        if matches!(
            String::from_utf16_lossy(&class[..len]).as_str(),
            "Progman" | "WorkerW" | "Shell_TrayWnd"
        ) {
            return Style::Normal;
        }
        let max = IsZoomed(h).as_bool();
        let borderless = GetWindowLongW(h, GWL_STYLE) as u32 & WS_CAPTION.0 == 0;
        let full = rc.left <= 0
            && rc.top <= 0
            && rc.right >= sw
            && rc.bottom >= sh
            && (!max || borderless);
        let span = ((draw::island::WIDTH_IDLE + 10.) * scale / 2.).ceil() as i32;
        let height = (Island::default().height() * scale).ceil() as i32;
        let overlap =
            rc.top < height && rc.bottom > 0 && rc.left < anchor + span && rc.right > anchor - span;
        policy(&self.name, full, max, overlap)
    }
}

unsafe fn sources(m: HMENU, selected: Source) -> Result<()> {
    if crate::PRODUCTION {
        return AppendMenuW(m, MF_STRING, 7, w!("刷新本机状态"));
    }
    for (id, source, title) in [
        (6, Source::Demo, w!("离线示例")),
        (
            7,
            Source::Native,
            w!("本机（Codex、Gemini 和网络按需查询）"),
        ),
        (
            8,
            Source::Workbench,
            w!("本机 + 钉钉工作台直连（联网只读）"),
        ),
        (2, Source::Legacy, w!("旧桥接（钉钉统计及网络，可能测速）")),
    ] {
        AppendMenuW(
            m,
            if selected == source {
                MF_STRING | MF_CHECKED
            } else {
                MF_STRING
            },
            id,
            title,
        )?;
    }
    Ok(())
}
fn select(feed: &mut Feed, id: i32) {
    feed.select(match id {
        2 => Source::Legacy,
        7 => Source::Native,
        8 => Source::Workbench,
        _ => Source::Demo,
    });
}
pub unsafe fn choose(h: HWND, feed: &mut Feed) -> Result<bool> {
    let mut p = POINT::default();
    GetCursorPos(&mut p)?;
    let m = CreatePopupMenu()?;
    let result = sources(m, feed.source())
        .map(|()| TrackPopupMenu(m, TPM_RETURNCMD | TPM_RIGHTBUTTON, p.x, p.y, 0, h, None).0);
    let _ = DestroyMenu(m);
    let id = result?;
    if id == 0 {
        return Ok(false);
    }
    select(feed, id);
    Ok(true)
}
unsafe fn weather_choices(menu: HMENU, selected: weather::Mode) -> Result<()> {
    use weather::Mode::*;
    for (id, mode, text) in [
        (14, Auto, w!("自动 · 优先使用小狸独立天气凭据")),
        (10, Manual, w!("手动晴雨（关闭天气读取）")),
        (11, Cache, w!("和风天气 · 只读岛仔实况缓存")),
        (12, Direct, w!("和风天气 · 独立直连（联网，每 15 分钟）")),
    ] {
        AppendMenuW(
            menu,
            if selected == mode {
                MF_STRING | MF_CHECKED
            } else {
                MF_STRING
            },
            id,
            text,
        )?;
    }
    Ok(())
}
fn change_weather(feed: &mut Feed, id: i32) {
    use weather::Mode::*;
    feed.weather.select(match id {
        14 => Auto,
        11 => Cache,
        12 => Direct,
        _ => Manual,
    });
}
pub unsafe fn choose_weather(h: HWND, feed: &mut Feed) -> Result<bool> {
    let mut p = POINT::default();
    GetCursorPos(&mut p)?;
    let menu = CreatePopupMenu()?;
    let command = weather_choices(menu, feed.weather.badge.mode)
        .map(|()| TrackPopupMenu(menu, TPM_RETURNCMD | TPM_RIGHTBUTTON, p.x, p.y, 0, h, None).0);
    let _ = DestroyMenu(menu);
    let id = command?;
    if id == 0 {
        return Ok(false);
    }
    change_weather(feed, id);
    Ok(true)
}
unsafe fn menu(
    h: HWND,
    center: bool,
    source: Source,
    weather: weather::Mode,
    office: bool,
    alerts: &alerts::Alerts,
) -> Result<i32> {
    let mut p = POINT::default();
    GetCursorPos(&mut p)?;
    let m = CreatePopupMenu()?;
    let r = (|| -> Result<i32> {
        AppendMenuW(
            m,
            MF_STRING,
            1,
            if center {
                w!("移到左上方（双岛并用）")
            } else {
                w!("移到顶部中央")
            },
        )?;
        sources(m, source)?;
        AppendMenuW(m, MF_SEPARATOR, 0, None)?;
        weather_choices(m, weather)?;
        AppendMenuW(m, MF_SEPARATOR, 0, None)?;
        AppendMenuW(
            m,
            MF_STRING,
            3,
            if crate::PRODUCTION {
                w!("工作日记（只读）")
            } else {
                w!("工作日记（示例）")
            },
        )?;
        if office && crate::PRODUCTION {
            AppendMenuW(m, MF_STRING, 17, w!("工作总结…"))?;
        }
        AppendMenuW(m, MF_STRING, 4, w!("个人随笔（本机）"))?;
        AppendMenuW(
            m,
            MF_STRING,
            5,
            if crate::PRODUCTION {
                w!("Google Tasks（同步）")
            } else {
                w!("Google Tasks（本地预览）")
            },
        )?;
        if office {
            if crate::PRODUCTION {
                AppendMenuW(
                    m,
                    if alerts.requested() {
                        MF_STRING | MF_CHECKED
                    } else {
                        MF_STRING
                    },
                    16,
                    if alerts.requested() && !alerts.enabled() {
                        w!("钉钉新待办提醒与热键（已暂停）\tCtrl+Alt+D")
                    } else {
                        w!("钉钉新待办提醒与热键\tCtrl+Alt+D")
                    },
                )?;
            }
            AppendMenuW(m, MF_SEPARATOR, 0, None)?;
            AppendMenuW(m, MF_STRING, 15, w!("设置中心…"))?;
        }
        AppendMenuW(m, MF_STRING, 13, w!("性能诊断"))?;
        AppendMenuW(m, MF_SEPARATOR, 0, None)?;
        AppendMenuW(m, MF_STRING, 9, w!("退出悬浮岛"))?;
        let _ = SetForegroundWindow(h);
        Ok(TrackPopupMenu(m, TPM_RETURNCMD | TPM_RIGHTBUTTON, p.x, p.y, 0, h, None).0)
    })();
    let _ = DestroyMenu(m);
    r
}

unsafe fn target(d: &ID2D1Factory, h: HWND) -> Result<(ID2D1HwndRenderTarget, Face)> {
    let rt = d.CreateHwndRenderTarget(
        &D2D1_RENDER_TARGET_PROPERTIES {
            dpiX: 96.,
            dpiY: 96.,
            ..Default::default()
        },
        &D2D1_HWND_RENDER_TARGET_PROPERTIES {
            hwnd: h,
            pixelSize: D2D_SIZE_U {
                width: 80,
                height: 57,
            },
            presentOptions: D2D1_PRESENT_OPTIONS_RETAIN_CONTENTS,
        },
    )?;
    let face = Face::new(&rt)?;
    Ok((rt, face))
}
const DEFAULT_CENTER: bool = true;

fn anchor_x(screen: i32, scale: f32, center: bool) -> i32 {
    if center {
        screen / 2
    } else {
        (screen / 4).max((280. * scale) as i32)
    }
}

#[derive(PartialEq, Eq, Clone, Copy, Debug, Default)]
struct Layout {
    x: i32,
    w: i32,
    h: i32,
    mini: bool,
    strip: bool,
    progress: u16,
}
impl Layout {
    fn frame(m: Motion, scale: f32, anchor: i32, screen: i32) -> Self {
        let (body, height) = m.size();
        let shoulders = if m.strip() { 0. } else { 10. + 25.2 * m.p };
        let w = ((body + shoulders) * scale).round() as i32;
        let h = (height * scale).round() as i32;
        Self {
            x: (anchor - w / 2).clamp(0, (screen - w).max(0)),
            w,
            h,
            mini: m.mini && !m.open,
            strip: m.strip(),
            progress: (1000. * m.p).round() as u16,
        }
    }
    fn hit(self, state: Island, x: f32, y: f32, scale: f32) -> Option<usize> {
        if x < 0. || y < 0. || x >= self.w as f32 || y >= self.h as f32 {
            return None;
        }
        if self.mini {
            return Some(draw::island::INERT);
        }
        let dx = (x - self.w as f32 * 0.5) / scale;
        if state.expanded {
            if self.progress < 970 {
                return Some(draw::island::INERT);
            }
            let top = ((self.h as f32 / scale - state.height() * PANEL) * 0.5).max(0.);
            return state
                .local_hit(dx / PANEL + 279., (y / scale - top) / PANEL)
                .or(Some(draw::island::INERT));
        }
        let width = state.width();
        state
            .hit_in_width(dx + width * 0.5, 15., width)
            .or(Some(draw::island::INERT))
    }
    fn outline(self, scale: f32) -> Vec<POINT> {
        motion::outline(
            self.w,
            self.h,
            scale,
            self.progress as f32 / 1000.,
            self.strip,
        )
    }
    unsafe fn apply(
        self,
        h: HWND,
        scale: f32,
        rt: &ID2D1HwndRenderTarget,
        test: bool,
    ) -> Result<()> {
        let (w, height) = (self.w, self.h);
        rt.Resize(&D2D_SIZE_U {
            width: w as u32,
            height: height as u32,
        })?;
        let points = self.outline(scale);
        let region = CreatePolygonRgn(&points, WINDING);
        if region.0.is_null() {
            return Err(Error::from_win32());
        }
        if SetWindowRgn(h, region, false) == 0 {
            let _ = DeleteObject(region);
            return Err(Error::from_win32());
        }
        SetWindowPos(
            h,
            if test { HWND_BOTTOM } else { HWND_TOPMOST },
            self.x,
            0,
            w,
            height,
            SWP_NOACTIVATE | SWP_NOOWNERZORDER,
        )?;
        Ok(())
    }
}

pub struct Dock {
    pub h: HWND,
    alerts: alerts::Alerts,
    ding: ding::Monitor,
    ding_focus: HWND,
    rt: ID2D1HwndRenderTarget,
    face: Face,
    state: Island,
    minute: Option<u16>,
    motion: Motion,
    last_step: Instant,
    animating: bool,
    intent: Option<usize>,
    leaving: bool,
    front: Front,
    last: Layout,
    style: Style,
    pub(crate) center: bool,
    visible: bool,
    rebuilding: bool,
    locked: bool,
    scale: f32,
    paints: usize,
    test: bool,
    player: eyes::Player,
}
impl Dock {
    pub(crate) fn ding_alerts_enabled(&self) -> bool {
        !self.test && !self.locked && self.alerts.enabled()
    }
    pub fn visible(&self) -> bool {
        self.visible
    }
    pub unsafe fn create(d: &ID2D1Factory, test: bool) -> Result<Option<Self>> {
        if !test && FindWindowW(CLASS, None).is_ok() {
            return Ok(None);
        }
        let module = GetModuleHandleW(None)?;
        if RegisterClassW(&WNDCLASSW {
            lpfnWndProc: Some(window),
            hInstance: module.into(),
            lpszClassName: CLASS,
            hCursor: LoadCursorW(None, IDC_ARROW)?,
            ..Default::default()
        }) == 0
        {
            if GetLastError() != ERROR_CLASS_ALREADY_EXISTS {
                return Err(Error::from_win32());
            }
        }
        let h = CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            CLASS,
            w!("狸狸通讯社 · 悬浮岛"),
            WS_POPUP,
            0,
            0,
            80,
            57,
            None,
            None,
            module,
            None,
        )?;

        let (rt, face) = match target(d, h) {
            Ok(pair) => pair,
            Err(e) => {
                let _ = DestroyWindow(h);
                return Err(e);
            }
        };
        let dock = Self {
            h,
            alerts: Default::default(),
            ding: Default::default(),
            ding_focus: HWND::default(),
            rt,
            face,
            test,
            front: Default::default(),
            state: Default::default(),
            minute: None,
            motion: Motion::default(),
            last_step: Instant::now(),
            animating: false,
            intent: None,
            leaving: false,
            last: Default::default(),
            style: Style::Normal,
            center: DEFAULT_CENTER,
            visible: false,
            rebuilding: false,
            locked: false,
            scale: 1.,
            paints: 0,
            player: Default::default(),
        };
        if test {
            for message in [
                REDRAW,
                WM_MOUSEMOVE,
                WM_LBUTTONDOWN,
                WM_MOUSELEAVE,
                WM_TIMER,
                WM_CLOSE,
            ] {
                PostMessageW(h, message, WPARAM(LEAVE), LPARAM(10 | (12 << 16)))?;
            }
        } else {
            WTSRegisterSessionNotification(h, NOTIFY_FOR_THIS_SESSION)?;
            if SetTimer(h, WATCH, 150, None) == 0 {
                return Err(Error::from_win32());
            }
            PostMessageW(h, REDRAW, WPARAM(0), LPARAM(0))?;
        }

        Ok(Some(dock))
    }
    pub unsafe fn dispatch(
        &mut self,
        d: &ID2D1Factory,
        msg: MSG,
        feed: &mut Feed,
        tools: &mut panels::Panels,
        owner: HWND,
        goal: mascot::State,
        live: diagnostics::Live,
        still: bool,
    ) -> Result<bool> {
        let h = self.h;
        let test = self.test;
        // WS_EX_NOACTIVATE: anchor a deliberate card hover to its foreground
        // window. Dropping focus must conceal the preview even during a pulse.
        let lost_focus = !self.ding_focus.0.is_null() && GetForegroundWindow() != self.ding_focus;
        if lost_focus {
            self.ding_focus = HWND::default();
            self.state.hot = None;
            self.ding.clear(&mut self.face.ding);
            PostMessageW(h, REDRAW, WPARAM(0), LPARAM(0))?;
        }
        // Eye frames use the last layout and snapshot. WATCH still owns visibility,
        // data refresh and reminders. FRAME advances both players during transitions.
        if msg.message == WM_TIMER && msg.wParam.0 == mascot::PULSE {
            if test
                || !self.visible
                || self.locked
                || self.animating
                || self.last.w == 0
                || !self.motion.show_face()
            {
                return Ok(true);
            }
            if self.player.update(h, self.last, self.scale, goal, still) {
                return self.paint_frame(d, feed, still);
            }
            return Ok(true);
        }
        let old = self.state;
        let mut manual_cards = false;
        let mut new_cards = false;
        let office = owner != h && !test;
        let reminders = office && crate::PRODUCTION && !cfg!(test);
        if reminders
            && !self.locked
            && matches!(msg.message, REDRAW | MENU | WM_RBUTTONUP | WM_TIMER)
        {
            self.alerts.restore(h);
        }
        let mut refresh = false;
        let mut dirty = msg.message == REDRAW || lost_focus;
        match msg.message {
            WM_CLOSE => return Ok(!close_island(owner != h, tools)),
            REDRAW => {}
            SESSION => match msg.wParam.0 as u32 {
                WTS_SESSION_LOCK => {
                    self.locked = true;
                    self.alerts.pause(h);
                    tools.close_desk();
                }
                WTS_SESSION_UNLOCK => {
                    self.locked = false;
                    if reminders {
                        self.alerts.resume(h);
                    }
                }
                _ => return Ok(true),
            },
            WM_HOTKEY
                if reminders
                    && !self.locked
                    && msg.wParam.0 == alerts::KEY
                    && self.alerts.enabled() =>
            {
                manual_cards = self.alerts.shortcut(h);
            }
            WM_TIMER if msg.wParam.0 == FRAME => {
                if !self.animating {
                    return Ok(true);
                }
            }
            WM_TIMER if msg.wParam.0 == HOVER => {
                let _ = KillTimer(h, HOVER);
                if let Some(part) = self.intent.take() {
                    self.motion.hover = false;
                    self.state.expanded = true;
                    if part < 3 {
                        self.state.tab = part;
                    }
                }
            }
            WM_TIMER if msg.wParam.0 == WATCH => {
                if reminders {
                    self.alerts.retry_release(h);
                }
                if reminders && !self.locked && self.alerts.enabled() {
                    new_cards = self.alerts.tick(h, tools.pending_cards());
                }
            }
            WM_TIMER if msg.wParam.0 == LEAVE => {
                if !self.leaving {
                    return Ok(true);
                }
                let _ = KillTimer(h, LEAVE);
                self.leaving = false;
                self.state.close();
            }
            WM_MOUSELEAVE => {
                let _ = KillTimer(h, HOVER);
                self.intent = None;
                self.motion.hover = false;
                if self.state.expanded {
                    self.leaving = true;
                    SetTimer(h, LEAVE, motion::LEAVE_MS, None);
                    self.state.hot = None;
                }
            }
            WM_RBUTTONUP | MENU => {
                let _ = KillTimer(h, LEAVE);
                self.leaving = false;
                let _ = KillTimer(h, HOVER);
                self.intent = None;
                self.motion.hover = false;
                let command = menu(
                    h,
                    self.center,
                    feed.source(),
                    feed.weather.badge.mode,
                    office,
                    &self.alerts,
                )?;
                self.state.close();
                match command {
                    1 => self.center = !self.center,
                    13 if !test => tools.show_diag(live, feed),
                    15 if office => {
                        PostMessageW(owner, crate::OPEN_SETTINGS, WPARAM(0), LPARAM(0))?
                    }
                    16 if reminders && !self.locked => self.alerts.toggle(h),
                    17 if office && crate::PRODUCTION => {
                        PostMessageW(owner, crate::OPEN_SUMMARY, WPARAM(0), LPARAM(0))?
                    }
                    10..=12 | 14 if !test => change_weather(feed, command),
                    7 if crate::PRODUCTION => feed.refresh(),
                    2 | 6 | 7 | 8 if !crate::PRODUCTION => {
                        tools.close_desk();
                        self.state.mode = Sample::Normal;
                        select(feed, command);
                    }
                    3..=5 => tools.open(owner, draw::JOURNAL + command as usize - 3),
                    9 if close_island(owner != h, tools) => return Ok(false),
                    _ => {}
                }
                dirty = true;
            }
            WM_MOUSEMOVE | WM_LBUTTONDOWN => {
                if !test && (self.locked || !self.visible || GetAsyncKeyState(VK_MENU.0 as i32) < 0)
                {
                    return Ok(true);
                }
                let x = msg.lParam.0 as i16 as f32;
                let y = (msg.lParam.0 >> 16) as i16 as f32;
                let _ = KillTimer(h, LEAVE);
                self.leaving = false;
                let _ = TrackMouseEvent(&mut TRACKMOUSEEVENT {
                    cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE,
                    hwndTrack: h,
                    dwHoverTime: 0,
                });
                let Some(part) = self.last.hit(self.state, x, y, self.scale) else {
                    return Ok(true);
                };
                if !test
                    && !still
                    && msg.message == WM_LBUTTONDOWN
                    && self.motion.show_face()
                    && part == draw::island::INERT
                    && (x - self.last.w as f32 * 0.5).abs() < 18. * self.scale
                    && y < 44. * self.scale
                {
                    self.player.praise();
                }
                if direct_cards(reminders, msg.message, part) {
                    manual_cards = true;
                } else if !self.state.expanded && msg.message == WM_MOUSEMOVE && !test {
                    if self.intent.replace(part).is_some() {
                        return Ok(true);
                    }
                    self.motion.hover = true;
                    SetTimer(h, HOVER, motion::dwell(self.last.mini), None);
                } else if !self.state.expanded {
                    let _ = KillTimer(h, HOVER);
                    self.intent = None;
                    self.motion.hover = false;
                    self.state.expanded = true;
                    if part < 3 {
                        self.state.tab = part
                    }
                } else {
                    self.state.hot = Some(part);
                    if crate::PRODUCTION
                        && !test
                        && self.state.tab == 1
                        && part == draw::island::CARDS
                    {
                        self.ding_focus = GetForegroundWindow();
                        if lost_focus || self.ding_focus.0.is_null() {
                            self.state.hot = None;
                        }
                    }
                    if msg.message == WM_LBUTTONDOWN {
                        match part {
                            0..=2 => {
                                self.state.tab = part;
                                self.state.draft = false;
                            }
                            3..=5 => {
                                self.state.close();
                                if !test {
                                    tools.open(owner, draw::JOURNAL + part - 3)
                                }
                            }
                            draw::island::CARDS
                                if !test
                                    && (crate::PRODUCTION
                                        || feed.source() == Source::Workbench
                                        || (feed.source() == Source::Demo
                                            && self.state.mode == Sample::Normal)) =>
                            {
                                manual_cards = true;
                            }
                            draw::island::GEMINI | draw::island::AUTO_GEMINI if !test => {
                                refresh = feed.gemini(part == draw::island::AUTO_GEMINI);
                                dirty |= refresh;
                            }
                            draw::island::SPEED if !test => {
                                refresh = feed.measure();
                                dirty |= refresh;
                            }
                            SWITCH
                                if !test
                                    && self.state.tab == 0
                                    && feed.snapshot.as_ref().is_some_and(|v| v.native) =>
                            {
                                refresh = feed.gemini(false);
                                dirty |= refresh;
                            }
                            SWITCH if crate::PRODUCTION || feed.snapshot.is_some() => {
                                feed.refresh();
                                refresh = true;
                            }
                            SWITCH => {
                                self.state.mode = self.state.mode.next();
                                self.state.draft = false;
                            }
                            DRAFT if !crate::PRODUCTION && feed.snapshot.is_none() => {
                                self.state.draft = !self.state.draft
                            }
                            _ => {}
                        }
                    }
                }
                if !manual_cards && old == self.state && !refresh && !self.motion.hover {
                    return Ok(true);
                }
            }
            _ => {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
                return Ok(true);
            }
        }
        let sw = GetSystemMetrics(SM_CXSCREEN);
        let sh = GetSystemMetrics(SM_CYSCREEN);
        self.scale = (GetDpiForWindow(h) as f32 / 96. * 1.05)
            .min(sw as f32 / 570.)
            .min(sh as f32 / 352.);
        let anchor = anchor_x(sw, self.scale, self.center);
        if !test {
            self.style = if self.locked {
                Style::Hidden
            } else {
                self.front.style(sw, sh, anchor, self.scale)
            };
        }
        // A dwell started over the old bar must not fire after it shrinks.
        if (self.style == Style::Mini) != self.motion.mini && self.intent.is_some() {
            let _ = KillTimer(h, HOVER);
            self.intent = None;
            self.motion.hover = false;
        }
        if should_open_cards(manual_cards, new_cards, self.locked, self.style) {
            if manual_cards {
                self.alerts.opened_manually();
            }
            self.state.close();
            self.motion.hover = false;
            self.intent = None;
            self.leaving = false;
            let _ = KillTimer(h, HOVER);
            let _ = KillTimer(h, LEAVE);
            tools.cards(owner, feed.source());
            dirty = true;
        }
        if !test {
            if self.style == Style::Hidden {
                self.ding_focus = HWND::default();
                self.ding.clear(&mut self.face.ding);
                if self.visible {
                    let _ = ShowWindow(h, SW_HIDE);
                    self.visible = false;
                    self.player.pause(h);
                    self.state.close();
                    self.motion = Motion::default();
                    self.intent = None;
                    self.leaving = false;
                    self.animating = false;
                    for id in [FRAME, HOVER, LEAVE] {
                        let _ = KillTimer(h, id);
                    }
                }
                return Ok(true);
            }
        }
        self.state.frame = match goal {
            mascot::State::Idle => 0,
            mascot::State::Work => 3,
            mascot::State::Wait => 2,
        };
        self.state.weather = feed.weather.tick();
        self.state.pending_cards = tools.pending_cards();
        if reminders && self.state.expanded && self.state.tab == 1 && !self.leaving && !self.locked
        {
            dirty |= self
                .ding
                .tick(&mut self.face.ding, self.state.pending_cards);
        } else {
            self.ding_focus = HWND::default();
            dirty |= self.ding.clear(&mut self.face.ding);
        }
        let status = self.alerts.requested().then(|| self.alerts.enabled());
        dirty |= self.face.ding_alerts != status && self.state.expanded && self.state.tab == 1;
        self.face.ding_alerts = status;
        dirty |= feed.tick(!still && !test);
        let now = Instant::now();
        let dt = if self.animating {
            (now - self.last_step).as_secs_f32()
        } else {
            0.
        };
        self.last_step = now;
        let moving = self
            .motion
            .advance(self.state, self.style == Style::Mini, dt, still || test);
        dirty |= moving || self.animating;
        if moving != self.animating {
            if moving {
                if SetTimer(h, FRAME, 16, None) == 0 {
                    return Err(Error::from_win32());
                }
            } else {
                let _ = KillTimer(h, FRAME);
            }
            self.animating = moving;
        }
        let place = Layout::frame(self.motion, self.scale, anchor, sw);
        let minute = Island {
            expanded: false,
            ..self.state
        }
        .clock(self.motion.mini || self.motion.reveal() >= 1.);
        dirty |= self.minute != minute;
        self.minute = minute;
        if place != self.last {
            place.apply(h, self.scale, &self.rt, test)?;
            self.last = place;
            dirty = true;
        }
        if self.motion.show_face() {
            dirty |= self
                .player
                .update(h, place, self.scale, goal, still || test);
        } else {
            self.player.pause(h);
        }
        if !dirty && self.state == old && self.visible {
            return Ok(true);
        }
        self.paint_frame(d, feed, still)
    }
    unsafe fn paint_frame(&mut self, d: &ID2D1Factory, feed: &Feed, still: bool) -> Result<bool> {
        let h = self.h;
        let test = self.test;
        self.rt.BeginDraw();
        self.rt.Clear(Some(&draw::island::background()));
        let rendered = paint::draw(
            &self.rt,
            &self.face,
            self.state,
            feed.snapshot.as_deref(),
            self.minute,
            self.motion,
            self.scale,
            if still || test {
                None
            } else {
                Some(&mut self.player)
            },
        );
        if let Err(e) = self.rt.EndDraw(None, None) {
            // A second failed frame must reach the controller's backoff, not
            // post an unbounded sequence of immediate REDRAW messages.
            if e.code() != D2DERR_RECREATE_TARGET || self.rebuilding {
                return Err(e);
            }
            self.rebuilding = true;
            self.player.lose_target();
            self.ding.clear(&mut self.face.ding);
            (self.rt, self.face) = target(d, h)?;
            self.last = Layout::default();
            PostMessageW(h, REDRAW, WPARAM(0), LPARAM(0))?;
            return Ok(true);
        }
        rendered?;
        self.rebuilding = false;
        self.paints += 1;
        if !test && !self.visible {
            let _ = ShowWindow(h, SW_SHOWNOACTIVATE);
            self.visible = true;
        }
        Ok(true)
    }
}
impl Drop for Dock {
    fn drop(&mut self) {
        unsafe {
            if !self.test {
                self.alerts.stop(self.h);
                let _ = WTSUnRegisterSessionNotification(self.h);
            }
            let _ = DestroyWindow(self.h);
        }
    }
}
pub unsafe fn run(d: &ID2D1Factory, test: bool) -> Result<()> {
    panels::Panels::register()?;
    let mut tools = panels::Panels::default();
    let Some(mut dock) = Dock::create(d, test)? else {
        return Ok(());
    };
    let mut watch = if !test && std::env::args().any(|s| s == "--follow") {
        Some(activity::Watch::open()?)
    } else {
        None
    };
    let mut feed = Feed::default();
    if !test && std::env::args().any(|s| s == "--local-status") {
        feed.select(Source::Native);
    }
    let mut goal = mascot::State::Idle;
    let mut scene = Scene::default();
    power(&mut scene);
    let mut msg = MSG::default();
    loop {
        match GetMessageW(&mut msg, None, 0, 0).0 {
            0 => break,
            -1 => return Err(Error::from_win32()),
            _ => {}
        }
        scene.conditions.locked = dock.locked;
        let live = diagnostics::Live {
            scene,
            island: dock.visible,
            follow: watch.is_some(),
            role: diagnostics::role(goal),
            cache: None,
        };
        if msg.hwnd != dock.h {
            if tools.diagnostic_event(&msg, live, &feed) {
                continue;
            }
            tools.dispatch(&msg);
            continue;
        }
        if msg.message == WM_TIMER && msg.wParam.0 == WATCH {
            power(&mut scene);
            if let Some(w) = &mut watch {
                goal = w.poll().unwrap_or_default();
            }
        }
        if !dock.dispatch(
            d,
            msg,
            &mut feed,
            &mut tools,
            dock.h,
            goal,
            live,
            !matches!(scene.conditions.schedule(), Schedule::Live(_)),
        )? {
            break;
        }
    }
    if test && (dock.paints < 3 || dock.state.expanded || IsWindowVisible(dock.h).as_bool()) {
        return Err(Error::new(E_FAIL, "独立岛测试未通过"));
    }
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn collapsed_layout_and_mini_follow_scale() {
        for scale in [0.8, 1.6, 2.1] {
            let mut s = Island::default();
            let anchor = anchor_x(3120, scale, DEFAULT_CENTER);
            assert_eq!(anchor_x(3120, scale, false), 780);
            let mut m = Motion::default();
            for mini in [false, true] {
                assert!(!m.advance(s, mini, 0., true));
                let l = Layout::frame(m, scale, anchor, 3120);
                assert_eq!(l.x + l.w / 2, 1560);
                if mini {
                    assert!(l.strip);
                    assert_eq!(l.w, (44. * scale).round() as i32);
                    assert_eq!(l.h, (4.5 * scale).round() as i32);
                    if scale == 2.1 {
                        assert_eq!((l.w, l.h), (92, 9));
                    }
                    let x = l.w as f32 * 0.5;
                    assert_eq!(l.hit(s, x, 0., scale), Some(draw::island::INERT));
                    assert_eq!(l.hit(s, x, l.h as f32, scale), None);
                    let path = l.outline(scale);
                    assert!(path[0].x > 0);
                    for (a, b) in path.iter().zip(path.iter().rev()) {
                        assert_eq!((a.x + b.x, a.y), (l.w, b.y));
                    }
                } else {
                    if scale == 2.1 {
                        assert_eq!((l.w, l.h), (729, 63));
                    }
                    for (x, part) in [(82., 6), (123., 6), (193., 2), (258., 1), (307., 0)] {
                        assert_eq!(
                            l.hit(s, ((x + 5.) * scale).round(), 15. * scale, scale),
                            Some(part)
                        );
                    }
                }
            }
            s.expanded = true;
            m.advance(s, true, 0., true);
            let l = Layout::frame(m, scale, anchor, 3120);
            assert!(!l.mini);
            assert_eq!(
                l.hit(
                    s,
                    l.w as f32 / 2. + (455. - 279.) * PANEL * scale,
                    25. * PANEL * scale,
                    scale
                ),
                Some(SWITCH)
            );
        }
    }
    #[test]
    fn ding_click_is_direct_but_hover_other_tabs_and_preview_are_unchanged() {
        for part in [1, draw::island::CARDS] {
            assert!(direct_cards(true, WM_LBUTTONDOWN, part));
            assert!(!direct_cards(true, WM_MOUSEMOVE, part));
            assert!(!direct_cards(false, WM_LBUTTONDOWN, part));
        }
        for part in [0, 2, draw::island::INERT] {
            assert!(!direct_cards(true, WM_LBUTTONDOWN, part));
        }
        assert!(should_open_cards(true, false, false, Style::Normal));
        assert!(should_open_cards(false, true, false, Style::Mini));
        assert!(!should_open_cards(false, true, false, Style::Hidden));
        assert!(!should_open_cards(true, true, true, Style::Normal));
        assert!(!should_open_cards(false, false, false, Style::Normal));
    }
    #[test]
    fn avatar_centre_matches_each_physical_frame() {
        for scale in [0.8, 1.05, 1.3125, 1.575, 2.1, 2.625, 3.15] {
            let mut m = Motion::default();
            let mut s = Island::default();
            for i in 0..220 {
                s.expanded = matches!(i,1..=6|10..=105|151..=188);
                s.tab = (i / 19) % 3;
                m.advance(s, i >= 140, 1. / 60., false);
                let frame = Layout::frame(m, scale, 1560, 3120);
                let cx = frame.w as f32 * 0.5;
                let zoom = PANEL * scale * (m.size().0 / 419.).clamp(0.8, 1.);
                let panel = Island {
                    expanded: true,
                    ..s
                };
                let y = ((m.size().1 * scale - panel.height() * zoom) * 0.5)
                    .max(0.)
                    .round();
                if !m.show_face() {
                    assert!(m.mini && (frame.x as f32 + cx - 1560.).abs() <= 0.5);
                    continue;
                }
                let (cy, k) = paint::portrait_pose(frame.h as f32, scale, m.p, y, zoom);
                if m.p == 0. {
                    assert_eq!(cy, frame.h as f32 * 0.5);
                }
                if m.p >= 0.55 {
                    assert!((cy - y - 31. * zoom).abs() < 0.001);
                }
                let t = Face::avatar_transform(cx, cy, k);
                let radius = (48. * k).round() * 0.5;
                let rendered = |anchor: f32| (anchor * k - radius).round() + radius;
                assert_eq!(t.M31 + rendered(39.), cx);
                assert!((t.M32 + rendered(28.5) - cy).abs() < 0.001);
                assert!(radius <= cy);
                assert!((frame.x as f32 + cx - 1560.).abs() <= 0.5);
            }
        }
    }
    #[test]
    fn desktop_rules() {
        assert_eq!(policy("wps.exe", false, true, true), Style::Hidden);
        assert_eq!(policy("orca.exe", false, false, false), Style::Normal);
        assert_eq!(policy("chrome.exe", false, true, true), Style::Mini);
        assert_eq!(policy("msedge.exe", true, true, true), Style::Hidden);
        assert_eq!(policy("other.exe", false, true, true), Style::Normal);
    }
}

#[cfg(test)]
mod proof;

use super::*;
use crate::diagnostics::canvas::Canvas;
use windows::Win32::UI::Input::KeyboardAndMouse::VK_SHIFT;

const CLASS: PCWSTR = w!("Shanhe.Office.Settings");
const W: i32 = 686;
const H: i32 = 554;
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Action {
    Center,
    Weather,
    Follow,
    Scope,
    Lines,
    Reports,
    Chats,
    Blocked,
    Drive,
    Diag,
    Backup,
    Open,
    Folder,
    Prev,
    Next,
    Restore,
    Close,
    Refresh,
}
use Action::*;
const BUTTONS: [(Action, i32, i32, i32, i32); 16] = [
    (Center, 427, 65, 102, 30),
    (Weather, 427, 108, 102, 30),
    (Follow, 427, 151, 102, 30),
    (Scope, 427, 194, 102, 30),
    (Lines, 539, 151, 110, 30),
    (Reports, 539, 194, 110, 30),
    (Drive, 427, 293, 102, 32),
    (Chats, 328, 10, 104, 30),
    (Blocked, 440, 10, 102, 30),
    (Diag, 550, 10, 116, 30),
    (Backup, 539, 293, 110, 32),
    (Open, 539, 350, 110, 30),
    (Folder, 427, 350, 102, 30),
    (Prev, 427, 414, 46, 30),
    (Next, 483, 414, 46, 30),
    (Restore, 539, 414, 110, 30),
];
pub(super) fn point_label(p: &Path) -> String {
    let name = p.file_name().unwrap_or_default().to_string_lossy();
    let v = name.split('-').collect::<Vec<_>>();
    if let ["SHYJ", kind, day, stamp] = v.as_slice() {
        if day.len() == 8 && day.bytes().all(|b| b.is_ascii_digit()) {
            let mut time = String::new();
            if let Ok(ns) = stamp.parse::<u64>() {
                use windows::Win32::System::Time::*;
                let ticks = ns / 100 + 116444736000000000;
                let ft = FILETIME {
                    dwLowDateTime: ticks as u32,
                    dwHighDateTime: (ticks >> 32) as u32,
                };
                let mut utc = SYSTEMTIME::default();
                let mut lt = SYSTEMTIME::default();
                unsafe {
                    if FileTimeToSystemTime(&ft, &mut utc).is_ok()
                        && SystemTimeToTzSpecificLocalTime(None, &utc, &mut lt).is_ok()
                    {
                        time = format!("  {:02}:{:02}:{:02}", lt.wHour, lt.wMinute, lt.wSecond);
                    }
                }
            }
            return format!(
                "{}-{}-{}{}   ·   {}",
                &day[..4],
                &day[4..6],
                &day[6..],
                time,
                if *kind == "manual" {
                    "手动"
                } else {
                    "自动"
                }
            );
        }
    }
    name.into_owned()
}
unsafe extern "system" fn window(h: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    match msg {
        WM_CLOSE => {
            let _ = PostMessageW(h, WM_CLOSE, WPARAM(0), LPARAM(0));
            LRESULT(0)
        }
        WM_ERASEBKGND => LRESULT(1),
        WM_PAINT | WM_PRINTCLIENT => {
            let mut ps = PAINTSTRUCT::default();
            let dest = if msg == WM_PAINT {
                BeginPaint(h, &mut ps)
            } else {
                HDC(w.0 as _)
            };
            let src = HDC(GetWindowLongPtrW(h, GWLP_USERDATA) as _);
            let mut rc = RECT::default();
            if !src.is_invalid() && GetClientRect(h, &mut rc).is_ok() {
                let _ = BitBlt(dest, 0, 0, rc.right, rc.bottom, src, 0, 0, SRCCOPY);
            }
            if msg == WM_PAINT {
                let _ = EndPaint(h, &ps);
            }
            LRESULT(0)
        }
        _ => DefWindowProcW(h, msg, w, l),
    }
}
pub(super) struct Page {
    pub h: HWND,
    buffer: Canvas,
    pub(super) dark: bool,
    scale: f32,
    focus: Option<usize>,
    pressed: Option<usize>,
    disabled: [bool; BUTTONS.len()],
}
impl Drop for Page {
    fn drop(&mut self) {
        unsafe {
            SetWindowLongPtrW(self.h, GWLP_USERDATA, 0);
            let _ = DestroyWindow(self.h);
        }
    }
}
impl Page {
    pub unsafe fn new() -> Result<Self> {
        let module = GetModuleHandleW(None)?.into();
        let cls = WNDCLASSW {
            hInstance: module,
            lpfnWndProc: Some(window),
            lpszClassName: CLASS,
            hCursor: LoadCursorW(None, IDC_ARROW)?,
            ..Default::default()
        };
        if RegisterClassW(&cls) == 0 && GetLastError() != ERROR_CLASS_ALREADY_EXISTS {
            return Err(Error::from_win32());
        }
        let mut work = RECT::default();
        SystemParametersInfoW(
            SPI_GETWORKAREA,
            0,
            Some((&mut work as *mut RECT).cast()),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )?;
        let dpi = GetDpiForSystem();
        let scale = (dpi as f32 / 96.)
            .min((work.right - work.left - 40) as f32 / W as f32)
            .min((work.bottom - work.top - 120) as f32 / H as f32);
        let mut rc = RECT {
            right: (W as f32 * scale).round() as i32,
            bottom: (H as f32 * scale).round() as i32,
            ..Default::default()
        };
        let buffer = Canvas::new(rc.right, rc.bottom, scale)?;
        let style = WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX;
        AdjustWindowRectExForDpi(&mut rc, style, false, WINDOW_EX_STYLE(0), dpi)?;
        let (w, h) = (rc.right - rc.left, rc.bottom - rc.top);
        let h = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            CLASS,
            w!("狸狸通讯社   ·   设置中心"),
            style,
            (work.left + work.right - w) / 2,
            (work.top + work.bottom - h) / 2,
            w,
            h,
            None,
            None,
            module,
            None,
        )?;
        SetWindowLongPtrW(h, GWLP_USERDATA, buffer.dc.0 as _);
        crate::skin::caption(h);
        Ok(Self {
            h,
            dark: crate::skin::night(),
            buffer,
            scale,
            focus: None,
            pressed: None,
            disabled: [false; BUTTONS.len()],
        })
    }
    fn hit(&self, lp: LPARAM) -> Option<usize> {
        let x = lp.0 as i16 as f32 / self.scale;
        let y = (lp.0 >> 16) as i16 as f32 / self.scale;
        BUTTONS
            .iter()
            .enumerate()
            .find(|(i, (_, l, t, w, h))| {
                !self.disabled[*i]
                    && x >= *l as f32
                    && y >= *t as f32
                    && x < (*l + *w) as f32
                    && y < (*t + *h) as f32
            })
            .map(|(i, _)| i)
    }
    pub unsafe fn handle(&mut self, m: &MSG) -> Option<Action> {
        match (m.message, m.wParam.0) {
            (WM_CLOSE, _) | (WM_KEYDOWN, 27) => Some(Close),
            (WM_KEYDOWN, 9) => {
                let delta = if GetKeyState(VK_SHIFT.0 as i32) < 0 {
                    BUTTONS.len() - 1
                } else {
                    1
                };
                let mut i = self
                    .focus
                    .unwrap_or(if delta == 1 { BUTTONS.len() - 1 } else { 0 });
                for _ in BUTTONS {
                    i = (i + delta) % BUTTONS.len();
                    if !self.disabled[i] {
                        self.focus = Some(i);
                        break;
                    }
                }
                Some(Refresh)
            }
            (WM_KEYDOWN, 13 | 32) if m.lParam.0 & (1 << 30) == 0 => self
                .focus
                .filter(|i| !self.disabled[*i])
                .map(|i| BUTTONS[i].0),
            (WM_MOUSEMOVE, _) => {
                let next = self.hit(m.lParam);
                if next.is_some() {
                    if let Ok(hand) = LoadCursorW(None, IDC_HAND) {
                        SetCursor(hand);
                    }
                }
                if self.focus == next {
                    return None;
                }
                self.focus = next;
                Some(Refresh)
            }
            (WM_LBUTTONDOWN, _) => {
                self.pressed = self.hit(m.lParam);
                self.focus = self.pressed;
                Some(Refresh)
            }
            (WM_LBUTTONUP, _) => {
                let hit = self.hit(m.lParam);
                let down = self.pressed.take();
                Some(if hit == down {
                    hit.map_or(Refresh, |i| BUTTONS[i].0)
                } else {
                    Refresh
                })
            }
            _ => {
                let _ = TranslateMessage(m);
                DispatchMessageW(m);
                None
            }
        }
    }
    pub unsafe fn paint(
        &mut self,
        s: &View,
        live: diagnostics::Live,
        feed: &bridge::Feed,
        center: bool,
    ) {
        let c = &self.buffer;
        let p = crate::skin::palette();
        if self.dark != crate::skin::night() {
            self.dark = crate::skin::night();
            crate::skin::caption(self.h);
        }
        c.fill(0, 0, W, H, p.bg);
        for (i, k) in [8, 3, 11].iter().enumerate() {
            let y = 18 + i as i32 * 7;
            c.fill(23, y, 18, 1, p.accent);
            c.plate(
                23 + k,
                y - 2,
                5,
                5,
                3,
                if i == 1 { p.orange } else { p.accent },
            );
        }
        c.text(52, 4, 190, 42, "桌面与记录", 5, p.ink, false);
        for (y, h) in [(50, 226), (284, 182)] {
            c.plate(18, y, W - 36, h, 10, p.line);
            c.plate(19, y + 1, W - 38, h - 2, 9, p.surface);
        }
        let mode = match feed.weather.badge.mode {
            Mode::Auto => "自动刷新",
            Mode::Cache => "只读缓存",
            Mode::Direct => "独立直连",
            Mode::Manual => "关闭读取",
        };
        let rows = [
            ("灵动岛位置", "调整屏幕顶部的常驻位置"),
            ("天气来源", "自动模式优先使用小狸独立天气凭据"),
            ("跟随 Codex", "忙时打字，待确认时招手。电池供电时静止"),
            ("Codex 日记", s.scope),
        ];
        for (i, (title, hint)) in rows.iter().enumerate() {
            let y = 65 + 43 * i as i32;
            c.text(36, y, 100, 30, title, 1, p.ink, false);
            c.text(140, y, 278, 30, hint, 0, p.muted, false);
            c.text(
                539,
                y,
                110,
                30,
                ["居中 / 左侧", "自动 / 缓存 / 关", "", ""][i],
                0,
                p.muted,
                true,
            );
        }
        c.fill(36, 234, W - 72, 1, p.line);
        c.text(36, 235, 610, 38, s.summary, 0, p.muted, false);
        c.text(36, 292, 122, 32, "本地备份", 5, p.ink, false);
        c.text(140, 292, 278, 32, s.status, 0, p.muted, false);
        c.fill(36, 333, W - 72, 1, p.line);
        c.text(36, 341, 366, 20, "备份位置", 0, p.muted, false);
        c.text(36, 361, 380, 23, s.path, 1, p.ink, false);
        c.fill(36, 395, W - 72, 1, p.line);
        c.text(
            36,
            403,
            380,
            19,
            &format!(
                "恢复点   {} / {}    ·    从新到旧",
                if s.len == 0 { 0 } else { s.pos + 1 },
                s.len
            ),
            0,
            p.muted,
            false,
        );
        c.text(36, 423, 380, 23, s.label, 1, p.ink, false);
        c.plate(25, 491, 6, 6, 3, p.orange);
        c.text(
            40,
            481,
            620,
            26,
            "自动备份每天一份，最多保留七份。手动备份长期保留。",
            1,
            p.ink,
            false,
        );
        c.text(
            40,
            507,
            623,
            22,
            "本地备份含日记、随笔、待办和偏好，不含账号凭据。文件未加密，请保存在私人目录。",
            0,
            p.muted,
            false,
        );
        for (i, (a, x, y, w, h)) in BUTTONS.into_iter().enumerate() {
            let inactive = match a {
                Prev => s.busy || s.pos == 0,
                Next => s.busy || s.pos + 1 >= s.len,
                Restore => s.busy || s.len == 0,
                Backup | Folder | Drive => s.busy,
                _ => false,
            };
            self.disabled[i] = inactive;
            let label = match a {
                Center => {
                    if center {
                        "顶部居中"
                    } else {
                        "靠左显示"
                    }
                }
                Weather => mode,
                Follow => {
                    if live.follow {
                        "已开启"
                    } else {
                        "已关闭"
                    }
                }
                Backup => {
                    if s.busy {
                        "请稍候…"
                    } else {
                        "立即备份"
                    }
                }
                Open => "打开目录",
                Folder => "更改位置",
                Scope => "项目范围",
                Lines => "小狸台词",
                Reports => "自动总结",
                Chats => "微信私聊",
                Blocked => "小黑屋",
                Drive => "同步盘备份",
                Diag => "性能诊断",
                Prev => "‹",
                Next => "›",
                Restore => "恢复此备份",
                _ => "",
            };
            let focus = self.focus == Some(i) && !inactive;
            let (bg, fg) = if inactive {
                (p.side, p.muted)
            } else if focus && self.pressed == Some(i) {
                (p.pressed, p.ink)
            } else if focus {
                (p.hover, p.ink)
            } else if a == Backup {
                (p.accent, p.on_accent)
            } else if matches!(a, Center | Weather | Follow) {
                (p.selected, p.accent)
            } else if matches!(a, Chats | Blocked | Diag) {
                (p.surface, p.ink)
            } else {
                (p.side, p.ink)
            };
            let edge = if focus {
                p.accent
            } else if matches!(a, Chats | Blocked | Diag) {
                p.line
            } else {
                bg
            };
            c.plate(x, y, w, h, 6, edge);
            c.round_button(x + 1, y + 1, w - 2, h - 2, bg, fg, label);
        }
        let _ = InvalidateRect(self.h, None, false);
    }
}
pub(super) struct View<'a> {
    pub summary: &'a str,
    pub scope: &'a str,
    pub path: &'a str,
    pub status: &'a str,
    pub label: &'a str,
    pub busy: bool,
    pub len: usize,
    pub pos: usize,
}

//! Transient launcher for the existing desktop tools. No secondary message loop.
use anyhow::{ensure, Result};
use std::cell::Cell;
use windows::{
    core::{w, PCWSTR},
    Win32::{
        Foundation::*,
        Graphics::Gdi::*,
        System::LibraryLoader::GetModuleHandleW,
        UI::{
            Controls::WM_MOUSELEAVE,
            HiDpi::{GetDpiForMonitor, GetDpiForSystem, MDT_EFFECTIVE_DPI},
            Input::KeyboardAndMouse::{
                GetKeyState, SetFocus, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT, VK_SHIFT,
            },
            WindowsAndMessaging::*,
        },
    },
};
const CLASS: PCWSTR = w!("Shanhe.QuickHub");
const W: i32 = 284;
const H: i32 = 433;
const ROWS: [(i32, &str, &str); 7] = [
    (85, "钉钉审批", "\u{e724}"),
    (126, "我的待办", "\u{e73a}"),
    (167, "个人随笔", "\u{e70f}"),
    (241, "工作日记", "\u{e82d}"),
    (282, "微信私聊", "\u{e8f2}"),
    (323, "工作总结", "\u{e9d2}"),
    (381, "系统设置", "\u{e713}"),
];
const CLOSE: usize = 8;
#[derive(Clone, Copy)]
struct Hub {
    h: HWND,
    owner: HWND,
    counts: [Option<usize>; 2],
    s: f32,
    hot: usize,
    down: usize,
}
thread_local! {static HUB:Cell<Option<Hub>>=const{Cell::new(None)};}

fn position(point: POINT, area: RECT, dpi: u32) -> (f32, i32, i32) {
    let width = (area.right - area.left).max(20);
    let height = (area.bottom - area.top).max(20);
    let s = (dpi.max(96) as f32 / 96.)
        .min((width - 16) as f32 / W as f32)
        .min((height - 16) as f32 / H as f32);
    let w = (W as f32 * s).round() as i32;
    let h = (H as f32 * s).round() as i32;
    let x = (point.x - 24).clamp(area.left + 8, area.right - w - 8);
    let y = if point.y - h - 12 >= area.top + 8 {
        point.y - h - 12
    } else {
        point.y + 12
    };
    (s, x, y.clamp(area.top + 8, area.bottom - h - 8))
}

pub(super) unsafe fn show(owner: HWND, pending: Option<usize>, tasks: Option<usize>) -> Result<()> {
    let mut pt = POINT::default();
    GetCursorPos(&mut pt)?;
    let monitor = MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST);
    let mut info = MONITORINFO {
        cbSize: std::mem::size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    ensure!(
        GetMonitorInfoW(monitor, &mut info).as_bool(),
        "未获取工作区"
    );
    let (mut dx, mut dy) = (0, 0);
    if GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dx, &mut dy).is_err() {
        dx = GetDpiForSystem();
    }
    let (s, x, y) = position(pt, info.rcWork, dx);
    let h = build(owner, [pending, tasks], s, x, y)?;
    if !cfg!(test) {
        let _ = ShowWindow(h, SW_SHOW);
        let _ = SetForegroundWindow(h);
        let _ = SetFocus(h);
    }
    Ok(())
}

unsafe fn build(owner: HWND, counts: [Option<usize>; 2], s: f32, x: i32, y: i32) -> Result<HWND> {
    let width = (W as f32 * s).round() as i32;
    let height = (H as f32 * s).round() as i32;
    let h = if let Some(p) = HUB.with(Cell::get) {
        SetWindowPos(p.h, HWND_TOPMOST, x, y, width, height, SWP_NOACTIVATE)?;
        p.h
    } else {
        let module: HINSTANCE = GetModuleHandleW(None)?.into();
        let wc = WNDCLASSW {
            hInstance: module,
            lpfnWndProc: Some(window),
            lpszClassName: CLASS,
            hCursor: LoadCursorW(None, IDC_ARROW)?,
            style: CS_DROPSHADOW,
            ..Default::default()
        };
        if RegisterClassW(&wc) == 0 && GetLastError() != ERROR_CLASS_ALREADY_EXISTS {
            return Err(windows::core::Error::from_win32().into());
        }
        CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
            CLASS,
            w!("小狸工作台"),
            WS_POPUP,
            x,
            y,
            width,
            height,
            owner,
            None,
            module,
            None,
        )?
    };
    HUB.with(|cell| {
        cell.set(Some(Hub {
            h,
            owner,
            counts,
            s,
            hot: 0,
            down: 0,
        }))
    });
    let corner = (20. * s).round() as i32;
    let region = CreateRoundRectRgn(0, 0, width + 1, height + 1, corner, corner);
    if !region.is_invalid() && SetWindowRgn(h, region, false) == 0 {
        let _ = DeleteObject(region);
    }
    let _ = InvalidateRect(h, None, false);
    Ok(h)
}

fn hit(x: i32, y: i32) -> usize {
    if (240..274).contains(&x) && (10..44).contains(&y) {
        return CLOSE;
    }
    if !(12..W - 12).contains(&x) {
        return 0;
    }
    ROWS.iter()
        .position(|&(top, _, _)| (top..top + 39).contains(&y))
        .map_or(0, |i| i + 1)
}

unsafe fn choose(p: Hub, id: usize) {
    if IsWindowVisible(p.h).as_bool() {
        let _ = ShowWindow(p.h, SW_HIDE);
    }
    if (1..=7).contains(&id) && !p.owner.0.is_null() {
        let _ = PostMessageW(p.owner, crate::HUB_ACTION, WPARAM(id), LPARAM(0));
    }
}
unsafe extern "system" fn window(h: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    let Some(mut p) = HUB.try_with(Cell::get).ok().flatten().filter(|p| p.h == h) else {
        return DefWindowProcW(h, msg, w, l);
    };
    let update = |p: Hub| {
        HUB.with(|cell| cell.set(Some(p)));
        let _ = InvalidateRect(h, None, false);
    };
    match msg {
        WM_NCDESTROY => {
            HUB.with(|cell| cell.set(None));
            return DefWindowProcW(h, msg, w, l);
        }
        WM_ACTIVATE if w.0 & 0xffff == WA_INACTIVE as usize => choose(p, 0),
        WM_ACTIVATEAPP if w.0 == 0 => choose(p, 0),
        WM_KILLFOCUS | WM_CLOSE | WM_CANCELMODE => choose(p, 0),
        WM_MOUSEMOVE | WM_LBUTTONDOWN | WM_LBUTTONUP => {
            let x = (l.0 as i16 as f32 / p.s).floor() as i32;
            let y = ((l.0 >> 16) as i16 as f32 / p.s).floor() as i32;
            let id = hit(x, y);
            if msg == WM_LBUTTONUP {
                let pressed = p.down;
                p.down = 0;
                update(p);
                if pressed != 0 && pressed == id {
                    choose(p, id);
                }
            } else {
                if msg == WM_LBUTTONDOWN {
                    p.down = id;
                }
                if p.hot != id || msg == WM_LBUTTONDOWN {
                    let mut event = TRACKMOUSEEVENT {
                        cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                        dwFlags: TME_LEAVE,
                        hwndTrack: h,
                        dwHoverTime: 0,
                    };
                    let _ = TrackMouseEvent(&mut event);
                    p.hot = id;
                    update(p);
                }
            }
        }
        WM_MOUSELEAVE => {
            p.hot = 0;
            p.down = 0;
            update(p);
        }
        WM_KEYDOWN => match w.0 {
            27 => choose(p, 0),
            13 | 32 if p.hot != 0 => choose(p, p.hot),
            9 | 38 | 40 => {
                let back = w.0 == 38 || (w.0 == 9 && GetKeyState(VK_SHIFT.0 as i32) < 0);
                p.hot = if back {
                    if p.hot <= 1 {
                        7
                    } else {
                        p.hot - 1
                    }
                } else {
                    p.hot % 7 + 1
                };
                update(p);
            }
            _ => {}
        },
        WM_ERASEBKGND => return LRESULT(1),
        WM_PRINTCLIENT => paint(p, HDC(w.0 as _)),
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let dc = BeginPaint(h, &mut ps);
            paint(p, dc);
            let _ = EndPaint(h, &ps);
        }
        _ => return DefWindowProcW(h, msg, w, l),
    }
    LRESULT(0)
}

fn count(value: Option<usize>) -> String {
    value.map_or_else(|| "—".to_owned(), |n| n.to_string())
}

unsafe fn paint(p: Hub, dc: HDC) {
    if dc.is_invalid() {
        return;
    }
    let c = crate::skin::palette();
    let px = |n: i32| (p.s * n as f32).round() as i32;
    let rgb = |color: u32| COLORREF(color.swap_bytes() >> 8);
    let saved = SaveDC(dc);
    SelectObject(dc, GetStockObject(NULL_PEN));
    SelectObject(dc, GetStockObject(DC_BRUSH));
    let _ = SetBkMode(dc, TRANSPARENT);
    let rect = |x, y, w, h| RECT {
        left: px(x),
        top: px(y),
        right: px(x + w),
        bottom: px(y + h),
    };
    let shape = |x, y, w, h, r, color| {
        let a = rect(x, y, w, h);
        SetDCBrushColor(dc, rgb(color));
        let _ = RoundRect(dc, a.left, a.top, a.right + 1, a.bottom + 1, px(r), px(r));
    };
    let font = |size, weight, face: PCWSTR| {
        CreateFontW(-px(size), 0, 0, 0, weight, 0, 0, 0, 1, 0, 0, 5, 0, face)
    };
    let ui = w!("Microsoft YaHei UI");
    let title = font(18, 600, ui);
    let regular = font(15, 400, ui);
    let small = font(13, 400, ui);
    let glyph = font(17, 400, w!("Segoe MDL2 Assets"));
    let label = |f: HFONT, value: &str, mut r: RECT, color, align: DRAW_TEXT_FORMAT| {
        SelectObject(dc, f);
        SetTextColor(dc, rgb(color));
        crate::panels::draw_label(
            dc,
            value,
            &mut r,
            DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX | DT_END_ELLIPSIS | align,
        );
    };
    shape(0, 0, W, H, 20, c.line);
    shape(1, 1, W - 2, H - 2, 19, c.surface);
    shape(17, 13, 30, 30, 16, c.accent);
    label(
        glyph,
        "\u{e80f}",
        rect(17, 13, 30, 30),
        c.on_accent,
        DT_CENTER,
    );
    label(title, "小狸工作台", rect(57, 8, 155, 40), c.ink, DT_LEFT);
    if p.hot == CLOSE {
        shape(241, 12, 30, 30, 12, c.hover);
    }
    label(regular, "×", rect(240, 10, 34, 34), c.muted, DT_CENTER);
    shape(18, 55, W - 36, 1, 1, c.line);
    label(small, "日常处理", rect(23, 59, 160, 25), c.muted, DT_LEFT);
    label(
        small,
        "记录与总结",
        rect(23, 213, 160, 26),
        c.muted,
        DT_LEFT,
    );
    shape(18, 372, W - 36, 1, 1, c.line);
    for (i, &(top, name, icon)) in ROWS.iter().enumerate() {
        let hot = p.hot == i + 1;
        if hot {
            shape(
                12,
                top,
                W - 24,
                39,
                14,
                if p.down == i + 1 {
                    c.pressed
                } else {
                    c.selected
                },
            );
        }
        label(glyph, icon, rect(19, top, 30, 39), c.accent, DT_CENTER);
        label(
            regular,
            name,
            rect(57, top, 85, 39),
            if hot { c.accent } else { c.ink },
            DT_LEFT,
        );
        if i < 2 {
            let value = count(p.counts[i]);
            let width = (value.len() as i32 * 8 + 14).clamp(32, 124);
            let bg = if hot { c.surface } else { c.side };
            shape(256 - width, top + 8, width, 23, 12, bg);
            if i == 0 && p.counts[0].is_some_and(|n| n > 0) {
                shape(246 - width, top + 17, 5, 5, 5, c.orange);
            }
            label(
                small,
                &value,
                rect(256 - width, top + 8, width, 23),
                if p.counts[i].is_some() {
                    c.accent
                } else {
                    c.muted
                },
                DT_CENTER,
            );
        } else {
            label(regular, "›", rect(230, top, 26, 39), c.muted, DT_CENTER);
        }
    }
    let _ = RestoreDC(dc, saved);
    for f in [title, regular, small, glyph] {
        let _ = DeleteObject(f);
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn placement_and_actions() {
        let area = RECT {
            left: -1920,
            top: 24,
            right: 0,
            bottom: 1040,
        };
        for dpi in [96, 144, 192, 288] {
            for (x, y) in [(-1920, 24), (-1, 1039), (-1920, 1039), (-1, 24)] {
                let (s, left, top) = position(POINT { x, y }, area, dpi);
                assert!(left >= area.left && top >= area.top);
                assert!(left + (s * W as f32).round() as i32 <= area.right);
                assert!(top + (s * H as f32).round() as i32 <= area.bottom);
            }
        }
        for (i, (y, _, _)) in ROWS.iter().enumerate() {
            assert_eq!(hit(75, *y + 20), i + 1);
        }
        assert_eq!(hit(40, 230), 0);
        assert_eq!(count(None), "—");
        assert_eq!(count(Some(0)), "0");
    }
    #[test]
    fn hidden_hub() -> Result<()> {
        unsafe {
            let h = build(HWND::default(), [Some(3), Some(2)], 1., 0, 0)?;
            assert_eq!(h, build(HWND::default(), [Some(3), None], 1., 0, 0)?);
            assert!(!IsWindowVisible(h).as_bool());
            if let Some(base) = std::env::var_os("SHANHE_HUB_PROOF") {
                let folder = std::path::PathBuf::from(base);
                std::fs::create_dir_all(&folder)?;
                crate::panels::capture(h, &folder.join("hub.bmp"), true)?;
            }
            SendMessageW(h, WM_KEYDOWN, WPARAM(40), LPARAM(0));
            assert_eq!(HUB.with(Cell::get).unwrap().hot, 1);
            SendMessageW(h, WM_KEYDOWN, WPARAM(27), LPARAM(0));
            // Use this same hidden HWND as the recipient. No desktop
            // dispatcher or actual work tool participates in the test.
            for id in 1..=7 {
                let mut fixture = HUB.with(Cell::get).unwrap();
                fixture.owner = h;
                fixture.hot = id;
                HUB.with(|cell| cell.set(Some(fixture)));
                SendMessageW(h, WM_KEYDOWN, WPARAM(13), LPARAM(0));
                let mut msg = MSG::default();
                assert!(
                    PeekMessageW(&mut msg, h, crate::HUB_ACTION, crate::HUB_ACTION, PM_REMOVE)
                        .as_bool()
                );
                assert_eq!(msg.wParam.0, id);
                assert_eq!(msg.lParam.0, 0);
            }
            DestroyWindow(h)?;
            assert!(HUB.with(Cell::get).is_none());
        }
        Ok(())
    }
}

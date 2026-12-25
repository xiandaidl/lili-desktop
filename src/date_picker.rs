//! One native month calendar shared by the existing Win32 date fields.
//! Keep the actual EDIT / COMBOBOX as the source of truth for validation,
//! asynchronous refresh, empty dates, and the existing change notifications.
use anyhow::{ensure, Result};
use std::{cell::Cell, mem::size_of};
use windows::{
    core::{w, HSTRING, PCWSTR},
    Win32::{
        Foundation::*,
        Graphics::Gdi::*,
        System::{LibraryLoader::GetModuleHandleW, SystemInformation::GetLocalTime},
        UI::{
            Controls::{
                InitCommonControlsEx, SetWindowTheme, DRAWITEMSTRUCT, EM_SETMARGINS,
                EM_SETREADONLY, EM_SETSEL, ICC_DATE_CLASSES, INITCOMMONCONTROLSEX, MCM_GETCURSEL,
                MCM_GETMINREQRECT, MCM_SETCOLOR, MCM_SETCURSEL, MCN_GETDAYSTATE, MCN_SELECT,
                MCSC_BACKGROUND, MCSC_MONTHBK, MCSC_TEXT, MCSC_TITLEBK, MCSC_TITLETEXT,
                MCSC_TRAILINGTEXT, MCS_DAYSTATE, MCS_NOSELCHANGEONNAV, MCS_NOTODAY,
                MONTHCAL_CLASSW, NMDAYSTATE, NMHDR,
            },
            HiDpi::GetDpiForWindow,
            Input::KeyboardAndMouse::{GetFocus, GetKeyState, IsWindowEnabled, SetFocus, VK_SHIFT},
            Shell::{DefSubclassProc, SetWindowSubclass},
            WindowsAndMessaging::*,
        },
    },
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    Required,
    Optional,
    // COMBOBOX of local dates with messages for the selected person.
    Recorded,
}
const CLASS: PCWSTR = w!("Shanhe.DatePopup");
const CAL: usize = 1;
const TODAY: usize = 2;
const CLEAR: usize = 3;
const CANCEL: usize = 4;
const TIP: usize = 5;
const CHOOSE: u32 = WM_APP + 617;
const CLOSE_POPUP: u32 = WM_APP + 618;
const KEY: usize = 0x51da;
#[derive(Clone, Copy)]
struct Popup {
    h: HWND,
    field: HWND,
    kind: Kind,
}
thread_local! {static OPEN:Cell<Option<Popup>>=const{Cell::new(None)};}
fn current() -> Option<Popup> {
    OPEN.try_with(Cell::get).ok().flatten()
}
fn stamp(d: SYSTEMTIME) -> String {
    format!("{:04}-{:02}-{:02}", d.wYear, d.wMonth, d.wDay)
}
fn parse(s: &str) -> Option<SYSTEMTIME> {
    if s.len() != 10 || !s.is_ascii() {
        return None;
    }
    let d = SYSTEMTIME {
        wYear: s[..4].parse().ok()?,
        wMonth: s[5..7].parse().ok()?,
        wDay: s[8..].parse().ok()?,
        ..Default::default()
    };
    let y = d.wYear;
    let limit = match d.wMonth {
        2 if y % 4 == 0 && (y % 100 != 0 || y % 400 == 0) => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        _ => 0,
    };
    (y > 0 && d.wDay > 0 && d.wDay <= limit && stamp(d) == s).then_some(d)
}
unsafe fn value(h: HWND) -> String {
    let mut buf = [0u16; 40];
    let n = GetWindowTextW(h, &mut buf);
    String::from_utf16_lossy(&buf[..n.max(0) as usize])
}
unsafe fn available(h: HWND, kind: Kind) -> bool {
    let style = GetWindowLongW(h, GWL_STYLE) as u32;
    style & WS_VISIBLE.0 != 0
        && IsWindowEnabled(h).as_bool()
        && (kind == Kind::Recorded || style & ES_READONLY as u32 == 0)
}
unsafe fn size(h: HWND) -> RECT {
    let mut r = RECT::default();
    let _ = GetClientRect(h, &mut r);
    r
}
const ICON_CLASS: PCWSTR = w!("Shanhe.DateButton");
const ICON_ID: i32 = 0x51db;
const OPEN_ICON: u32 = WM_APP + 619;
pub(crate) const EDIT_TASK_DATE: u32 = WM_APP + 620;

fn icon_rect(h: HWND, kind: Kind) -> RECT {
    let mut r = unsafe { size(h) };
    let height = r.bottom;
    // Leave the frame (and the native combobox arrow) untouched. Use actual
    // client pixels: small work areas can constrain the parent's DPI scale.
    if kind == Kind::Recorded {
        r.right -= height;
    }
    let pad = (height / 9).max(1);
    r.right -= pad;
    r.left = (r.right - (height * 3 / 4).max(12)).max(0);
    r.top = pad;
    r.bottom -= pad;
    r
}

unsafe fn layout(h: HWND, kind: Kind, icon: HWND) -> Result<()> {
    let r = icon_rect(h, kind);
    SetWindowPos(
        icon,
        HWND_TOP,
        r.left,
        r.top,
        r.right - r.left,
        r.bottom - r.top,
        SWP_NOACTIVATE,
    )?;
    if kind != Kind::Recorded {
        let margin = (size(h).right - r.left + 1).max(0);
        SendMessageW(h, EM_SETMARGINS, WPARAM(2), LPARAM((margin as isize) << 16));
    }
    Ok(())
}

pub(crate) unsafe fn bind(h: HWND, kind: Kind) -> Result<()> {
    let init = INITCOMMONCONTROLSEX {
        dwSize: size_of::<INITCOMMONCONTROLSEX>() as u32,
        dwICC: ICC_DATE_CLASSES,
    };
    ensure!(InitCommonControlsEx(&init).as_bool(), "无法初始化系统月历");
    let module: HINSTANCE = GetModuleHandleW(None)?.into();
    let wc = WNDCLASSW {
        lpfnWndProc: Some(icon_proc),
        hInstance: module,
        lpszClassName: ICON_CLASS,
        hCursor: LoadCursorW(None, IDC_HAND)?,
        ..Default::default()
    };
    if RegisterClassW(&wc) == 0 && GetLastError() != ERROR_CLASS_ALREADY_EXISTS {
        return Err(windows::core::Error::from_win32().into());
    }
    // An EDIT paints directly to its own DC for focus/selection/scrolling,
    // outside WM_PAINT. A clipped child owns the icon's pixels independently.
    let style = GetWindowLongW(h, GWL_STYLE);
    SetWindowLongW(h, GWL_STYLE, style | WS_CLIPCHILDREN.0 as i32);
    SetWindowPos(
        h,
        HWND_TOP,
        0,
        0,
        0,
        0,
        SWP_FRAMECHANGED | SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOSIZE | SWP_NOMOVE,
    )?;
    let icon = CreateWindowExW(
        WS_EX_NOPARENTNOTIFY,
        ICON_CLASS,
        w!("选择日期"),
        WS_CHILD | WS_VISIBLE | WS_CLIPSIBLINGS,
        0,
        0,
        1,
        1,
        h,
        HMENU(ICON_ID as _),
        module,
        None,
    )?;
    ensure!(
        SetWindowSubclass(h, Some(field_proc), KEY, kind as usize).as_bool(),
        "日期选择控件初始化失败"
    );
    layout(h, kind, icon)
}

fn rgb(color: u32) -> COLORREF {
    COLORREF(color.swap_bytes() >> 8)
}

// Only the Google Tasks detail view arms this shortcut. A read-only date in
// another window (e.g. a WeChat confirmation) must remain read-only.
pub(crate) unsafe fn task_shortcut(h: HWND, id: Option<i64>) {
    if let Ok(icon) = GetDlgItem(h, ICON_ID) {
        SetWindowLongPtrW(icon, GWLP_USERDATA, id.unwrap_or(0) as isize);
        let _ = InvalidateRect(icon, None, false);
    }
}
unsafe fn task_key(h: HWND) -> usize {
    GetDlgItem(h, ICON_ID)
        .map(|i| GetWindowLongPtrW(i, GWLP_USERDATA) as usize)
        .unwrap_or(0)
}
pub(crate) unsafe fn open_task(h: HWND) -> Result<()> {
    open(h, Kind::Optional).map(|_| ())
}

unsafe fn draw_icon(field: HWND, dc: HDC, r: RECT) {
    if dc.is_invalid() {
        return;
    }
    let saved = SaveDC(dc);
    let c = crate::skin::palette();
    let style = GetWindowLongW(field, GWL_STYLE) as u32;
    let readonly = style & ES_READONLY as u32 != 0;
    let enabled = IsWindowEnabled(field).as_bool() && (!readonly || task_key(field) != 0);
    let fg = if enabled { c.accent } else { c.muted };
    let owner = GetParent(field).unwrap_or_default();
    // Ask the parent for the same fill used by its EDIT/COMBOBOX.
    let bg = SendMessageW(
        owner,
        if readonly {
            WM_CTLCOLORSTATIC
        } else {
            WM_CTLCOLOREDIT
        },
        WPARAM(dc.0 as _),
        LPARAM(field.0 as _),
    );
    if bg.0 != 0 {
        FillRect(dc, &r, HBRUSH(bg.0 as _));
    } else {
        SetDCBrushColor(dc, rgb(c.surface));
        FillRect(dc, &r, HBRUSH(GetStockObject(DC_BRUSH).0));
    }
    // Integer-aligned strokes instead of a font glyph with a variable baseline.
    let edge = (r.right - r.left).min(r.bottom - r.top);
    let side = (edge * 4 / 5).max(8).min(edge);
    let x = r.left + (r.right - r.left - side) / 2;
    let y = r.top + (r.bottom - r.top - side) / 2;
    let t = ((side + 6) / 12).max(1);
    SetDCBrushColor(dc, rgb(fg));
    let line = |left: i32, top: i32, width: i32, height: i32| {
        let area = RECT {
            left: x + left,
            top: y + top,
            right: x + left + width,
            bottom: y + top + height,
        };
        FillRect(dc, &area, HBRUSH(GetStockObject(DC_BRUSH).0));
    };
    let top = side / 7;
    let mid = side * 2 / 5;
    line(t, top, side - 2 * t, t);
    line(0, top + t, t, side - top - 2 * t);
    line(side - t, top + t, t, side - top - 2 * t);
    line(t, side - t, side - 2 * t, t);
    line(t, mid, side - 2 * t, t);
    for cx in [side / 4, side - side / 4 - t] {
        line(cx, 0, t, top + 2 * t);
    }
    for cx in [side / 4, side / 2, side * 3 / 4] {
        line(cx - t / 2, side * 2 / 3, t, t);
    }
    let _ = RestoreDC(dc, saved);
}
unsafe extern "system" fn icon_proc(h: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    match msg {
        WM_ERASEBKGND => return LRESULT(1),
        WM_PAINT | WM_PRINT | WM_PRINTCLIENT => {
            let mut ps = PAINTSTRUCT::default();
            let dc = if msg == WM_PAINT {
                BeginPaint(h, &mut ps)
            } else {
                HDC(w.0 as _)
            };
            if let Ok(field) = GetParent(h) {
                draw_icon(field, dc, size(h));
            }
            if msg == WM_PAINT {
                let _ = EndPaint(h, &ps);
            }
            return LRESULT(0);
        }
        WM_LBUTTONDOWN => {
            if let Ok(field) = GetParent(h) {
                SendMessageW(field, OPEN_ICON, WPARAM(0), LPARAM(h.0 as _));
            }
            return LRESULT(0);
        }
        _ => {}
    }
    DefWindowProcW(h, msg, w, l)
}
unsafe extern "system" fn field_proc(
    h: HWND,
    msg: u32,
    w: WPARAM,
    l: LPARAM,
    _: usize,
    data: usize,
) -> LRESULT {
    let kind = match data {
        1 => Kind::Optional,
        2 => Kind::Recorded,
        _ => Kind::Required,
    };
    if let Some(p) = current().filter(|p| p.field == h) {
        if msg == WM_NCDESTROY
            || (matches!(msg, WM_SHOWWINDOW | WM_ENABLE) && w.0 == 0)
            || (msg == EM_SETREADONLY && w.0 != 0)
            || (kind == Kind::Recorded && msg == CB_RESETCONTENT)
        {
            let _ = DestroyWindow(p.h);
        }
    }
    let click = msg == OPEN_ICON
        || (msg == WM_LBUTTONDOWN && {
            let arrow = icon_rect(h, kind);
            let x = l.0 as i16 as i32;
            if kind == Kind::Recorded {
                x < arrow.right
            } else {
                GetFocus() != h || x >= arrow.left || task_key(h) != 0
            }
        });
    if click || (msg == WM_KEYDOWN && w.0 == 0x73) || (msg == WM_SYSKEYDOWN && w.0 == 40) {
        if available(h, kind) {
            if !cfg!(test) {
                let _ = SetFocus(h);
            }
            if open(h, kind).is_ok() {
                return LRESULT(0);
            }
        } else if kind == Kind::Optional && IsWindowEnabled(h).as_bool() {
            let key = task_key(h);
            if key != 0 && GetWindowLongW(h, GWL_STYLE) as u32 & WS_VISIBLE.0 != 0 {
                if let Ok(panel) = GetParent(h) {
                    let _ = PostMessageW(panel, EDIT_TASK_DATE, WPARAM(key), LPARAM(h.0 as _));
                    return LRESULT(0);
                }
            }
        }
    }
    let result = DefSubclassProc(h, msg, w, l);
    match msg {
        // Some existing owner-drawn faces consume WM_PRINT without forwarding
        // PRF_CHILDREN. Print the same glyph into their supplied DC as well.
        WM_PRINT | WM_PRINTCLIENT => draw_icon(h, HDC(w.0 as _), icon_rect(h, kind)),
        WM_SIZE => {
            if let Ok(icon) = GetDlgItem(h, ICON_ID) {
                let _ = layout(h, kind, icon);
            }
        }
        WM_SETTEXT | EM_SETREADONLY | WM_ENABLE | WM_KILLFOCUS | WM_SETFOCUS | WM_SETFONT => {
            let _ = InvalidateRect(h, None, false);
            if let Ok(icon) = GetDlgItem(h, ICON_ID) {
                let _ = InvalidateRect(icon, None, false);
            }
        }
        _ => {}
    }
    result
}

fn placement(field: RECT, work: RECT, width: i32, height: i32, gap: i32) -> (i32, i32) {
    let x = field
        .left
        .clamp(work.left, (work.right - width).max(work.left));
    let y = if field.bottom + gap + height <= work.bottom {
        field.bottom + gap
    } else {
        field.top - gap - height
    };
    (x, y.clamp(work.top, (work.bottom - height).max(work.top)))
}

unsafe fn open(field: HWND, kind: Kind) -> Result<HWND> {
    ensure!(available(field, kind), "当前日期不可修改");
    if let Some(old) = current() {
        let _ = DestroyWindow(old.h);
    }
    let owner = GetParent(field)?;
    let module: HINSTANCE = GetModuleHandleW(None)?.into();
    let wc = WNDCLASSW {
        lpfnWndProc: Some(window),
        hInstance: module,
        lpszClassName: CLASS,
        style: CS_DROPSHADOW,
        hCursor: LoadCursorW(None, IDC_ARROW)?,
        ..Default::default()
    };
    if RegisterClassW(&wc) == 0 && GetLastError() != ERROR_CLASS_ALREADY_EXISTS {
        return Err(windows::core::Error::from_win32().into());
    }
    let mut anchor = RECT::default();
    GetWindowRect(field, &mut anchor)?;
    let mut info = MONITORINFO {
        cbSize: size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    ensure!(
        GetMonitorInfoW(
            MonitorFromWindow(field, MONITOR_DEFAULTTONEAREST),
            &mut info
        )
        .as_bool(),
        "未获取日历工作区"
    );
    let h = CreateWindowExW(
        WS_EX_TOOLWINDOW,
        CLASS,
        w!("选择日期"),
        WS_POPUP | WS_CLIPCHILDREN,
        anchor.left,
        anchor.top,
        1,
        1,
        owner,
        None,
        module,
        None,
    )?;
    let p = Popup { h, field, kind };
    OPEN.with(|cell| cell.set(Some(p)));
    let result = (|| -> Result<()> {
        let dpi = GetDpiForWindow(field).max(96) as i32;
        let px = |v: i32| (v * dpi + 48) / 96;
        let font = SendMessageW(field, WM_GETFONT, WPARAM(0), LPARAM(0));
        let child = |id: usize,
                     class: PCWSTR,
                     name: &str,
                     style: u32,
                     x,
                     y,
                     width,
                     height|
         -> Result<HWND> {
            let child = CreateWindowExW(
                WINDOW_EX_STYLE(0),
                class,
                &HSTRING::from(name),
                WS_CHILD | WS_VISIBLE | WINDOW_STYLE(style),
                x,
                y,
                width,
                height,
                h,
                HMENU(id as _),
                module,
                None,
            )?;
            SendMessageW(child, WM_SETFONT, WPARAM(font.0 as _), LPARAM(0));
            if id != TIP {
                ensure!(
                    SetWindowSubclass(child, Some(keys), KEY, id).as_bool(),
                    "日期键盘导航初始化失败"
                );
            }
            Ok(child)
        };
        let pad = px(8);
        let cal = child(
            CAL,
            MONTHCAL_CLASSW,
            "",
            WS_TABSTOP.0
                | MCS_NOTODAY
                | MCS_NOSELCHANGEONNAV
                | if kind == Kind::Recorded {
                    MCS_DAYSTATE
                } else {
                    0
                },
            pad,
            pad,
            px(212),
            px(170),
        )?;
        // Comctl32's visual styles otherwise ignore the native MCM_SETCOLOR palette.
        let _ = SetWindowTheme(cal, w!(""), w!(""));
        let c = crate::skin::palette();
        for (part, color) in [
            (MCSC_BACKGROUND, c.surface),
            (MCSC_MONTHBK, c.surface),
            (MCSC_TEXT, c.ink),
            (MCSC_TITLEBK, c.accent),
            (MCSC_TITLETEXT, c.on_accent),
            (MCSC_TRAILINGTEXT, c.muted),
        ] {
            SendMessageW(
                cal,
                MCM_SETCOLOR,
                WPARAM(part as _),
                LPARAM(rgb(color).0 as _),
            );
        }
        if let Some(date) = parse(value(field).trim()) {
            SendMessageW(
                cal,
                MCM_SETCURSEL,
                WPARAM(0),
                LPARAM(&date as *const _ as _),
            );
        }
        let mut req = RECT::default();
        ensure!(
            SendMessageW(
                cal,
                MCM_GETMINREQRECT,
                WPARAM(0),
                LPARAM(&mut req as *mut _ as _)
            )
            .0 != 0,
            "无法测量系统月历"
        );
        let cw = (req.right - req.left).max(px(218));
        let ch = (req.bottom - req.top).max(px(148));
        MoveWindow(cal, pad, pad, cw, ch, false)?;
        let mut y = pad + ch + px(6);
        if kind == Kind::Recorded {
            child(
                TIP,
                w!("STATIC"),
                "粗体日期有记录",
                0x200 | 0x80,
                pad,
                y,
                cw,
                px(23),
            )?;
            y += px(26);
        }
        let ids: &[(usize, &str)] = if kind == Kind::Optional {
            &[(TODAY, "今天"), (CLEAR, "清空"), (CANCEL, "取消")]
        } else {
            &[(TODAY, "今天"), (CANCEL, "取消")]
        };
        let bw = (cw + pad) / ids.len() as i32;
        for (i, &(id, caption)) in ids.iter().enumerate() {
            child(
                id,
                w!("BUTTON"),
                caption,
                WS_TABSTOP.0 | BS_OWNERDRAW as u32,
                pad + bw * i as i32,
                y,
                bw - pad,
                px(30),
            )?;
        }
        let (width, height) = (cw + 2 * pad, y + px(30) + pad);
        let (x, y) = placement(anchor, info.rcWork, width, height, px(5));
        SetWindowPos(h, HWND_TOP, x, y, width, height, SWP_NOACTIVATE)?;
        let region = CreateRoundRectRgn(0, 0, width + 1, height + 1, px(14), px(14));
        if !region.is_invalid() && SetWindowRgn(h, region, false) == 0 {
            let _ = DeleteObject(region);
        }
        if !cfg!(test) {
            let _ = ShowWindow(h, SW_SHOW);
            let _ = SetFocus(cal);
        }
        Ok(())
    })();
    if let Err(e) = result {
        let _ = DestroyWindow(h);
        return Err(e);
    }
    Ok(h)
}

unsafe extern "system" fn keys(
    h: HWND,
    msg: u32,
    w: WPARAM,
    l: LPARAM,
    _: usize,
    id: usize,
) -> LRESULT {
    if msg == WM_KEYDOWN {
        if let Ok(parent) = GetParent(h) {
            match w.0 {
                27 | 13 => {
                    let choice = if w.0 == 27 { CANCEL } else { id };
                    let _ = PostMessageW(parent, CHOOSE, WPARAM(choice), LPARAM(0));
                    return LRESULT(0);
                }
                9 => {
                    if let Ok(next) =
                        GetNextDlgTabItem(parent, h, GetKeyState(VK_SHIFT.0 as i32) < 0)
                    {
                        let _ = SetFocus(next);
                    }
                    return LRESULT(0);
                }
                _ => {}
            }
        }
    }
    DefSubclassProc(h, msg, w, l)
}

// Request only date captions from the current contact's dropdown. No
// message text, identifiers or database handles enter the picker.
unsafe fn mark_days(field: HWND, state: &NMDAYSTATE) {
    if state.prgDayState.is_null() || !(1..=14).contains(&state.cDayState) {
        return;
    }
    let first = i32::from(state.stStart.wYear) * 12 + i32::from(state.stStart.wMonth);
    let masks = std::slice::from_raw_parts_mut(state.prgDayState, state.cDayState as usize);
    masks.fill(0);
    let n = SendMessageW(field, CB_GETCOUNT, WPARAM(0), LPARAM(0)).0;
    for i in 0..n {
        let index = WPARAM(i as _);
        if SendMessageW(field, CB_GETLBTEXTLEN, index, LPARAM(0)).0 != 10 {
            continue;
        }
        let mut buf = [0u16; 11];
        if SendMessageW(field, CB_GETLBTEXT, index, LPARAM(buf.as_mut_ptr() as _)).0 != 10 {
            continue;
        }
        if let Some(d) = parse(&String::from_utf16_lossy(&buf[..10])) {
            let month = i32::from(d.wYear) * 12 + i32::from(d.wMonth) - first;
            if let Some(mask) = masks.get_mut(month as usize) {
                *mask |= 1u32 << (d.wDay - 1);
            }
        }
    }
}

unsafe fn apply(p: Popup, id: usize) {
    if id == CANCEL || !available(p.field, p.kind) {
        let _ = DestroyWindow(p.h);
        return;
    }
    let chosen = match id {
        CLEAR if p.kind == Kind::Optional => String::new(),
        TODAY => stamp(GetLocalTime()),
        CAL => {
            let Ok(cal) = GetDlgItem(p.h, CAL as i32) else {
                return;
            };
            let mut day = SYSTEMTIME::default();
            if SendMessageW(
                cal,
                MCM_GETCURSEL,
                WPARAM(0),
                LPARAM(&mut day as *mut _ as _),
            )
            .0 == 0
            {
                return;
            }
            stamp(day)
        }
        _ => return,
    };
    let text = HSTRING::from(chosen);
    if p.kind == Kind::Recorded {
        let index = SendMessageW(
            p.field,
            CB_FINDSTRINGEXACT,
            WPARAM(usize::MAX),
            LPARAM(text.as_ptr() as _),
        )
        .0;
        if index < 0 {
            if let Ok(tip) = GetDlgItem(p.h, TIP as i32) {
                let _ = SetWindowTextW(tip, w!("当天无记录，请选粗体日期"));
            }
            return;
        }
        let _ = DestroyWindow(p.h);
        if SendMessageW(p.field, CB_SETCURSEL, WPARAM(index as _), LPARAM(0)).0 == index {
            if let Ok(parent) = GetParent(p.field) {
                let id = GetDlgCtrlID(p.field) as usize;
                SendMessageW(
                    parent,
                    WM_COMMAND,
                    WPARAM(id | ((CBN_SELCHANGE as usize) << 16)),
                    LPARAM(p.field.0 as _),
                );
            }
        }
    } else {
        let _ = DestroyWindow(p.h);
        // Single-line EDIT emits its original EN_CHANGE synchronously, including
        // the summary window's invalidation of a previously approved preview.
        let _ = SetWindowTextW(p.field, &text);
        SendMessageW(p.field, EM_SETSEL, WPARAM(0), LPARAM(-1));
    }
    if !cfg!(test) && available(p.field, p.kind) {
        let _ = SetFocus(p.field);
    }
}

unsafe fn button(di: &DRAWITEMSTRUCT) {
    let c = crate::skin::palette();
    let dc = di.hDC;
    let saved = SaveDC(dc);
    let selected = di.itemState.0 & 1 != 0;
    let focused = di.itemState.0 & 16 != 0;
    let primary = di.CtlID == TODAY as u32;
    let mut r = di.rcItem;
    let bg = if selected {
        c.pressed
    } else if primary {
        c.selected
    } else {
        c.side
    };
    let _ = SetDCBrushColor(dc, rgb(c.surface));
    FillRect(dc, &r, HBRUSH(GetStockObject(DC_BRUSH).0));
    SelectObject(dc, GetStockObject(NULL_PEN));
    SelectObject(dc, GetStockObject(DC_BRUSH));
    let _ = SetDCBrushColor(dc, rgb(bg));
    let corner = (r.bottom - r.top) / 3;
    let _ = RoundRect(dc, r.left, r.top, r.right, r.bottom, corner, corner);
    let font = SendMessageW(di.hwndItem, WM_GETFONT, WPARAM(0), LPARAM(0));
    SelectObject(dc, HGDIOBJ(font.0 as _));
    let _ = SetBkMode(dc, TRANSPARENT);
    SetTextColor(dc, rgb(if primary { c.accent } else { c.ink }));
    crate::panels::draw_label(
        dc,
        &value(di.hwndItem),
        &mut r,
        DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );
    if focused {
        let _ = InflateRect(&mut r, -3, -3);
        let _ = DrawFocusRect(dc, &r);
    }
    let _ = RestoreDC(dc, saved);
}

unsafe extern "system" fn window(h: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    let Some(p) = current().filter(|p| p.h == h) else {
        return DefWindowProcW(h, msg, w, l);
    };
    match msg {
        WM_NCDESTROY => {
            OPEN.with(|cell| cell.set(None));
            return DefWindowProcW(h, msg, w, l);
        }
        WM_ACTIVATE if w.0 & 0xffff == WA_INACTIVE as usize => {
            let _ = PostMessageW(h, CLOSE_POPUP, WPARAM(0), LPARAM(0));
        }
        WM_CLOSE | CLOSE_POPUP => {
            let _ = DestroyWindow(h);
        }
        WM_NOTIFY if l.0 != 0 => {
            let header = (l.0 as *const NMHDR).read_unaligned();
            if header.idFrom == CAL {
                if header.code == MCN_SELECT {
                    let _ = PostMessageW(h, CHOOSE, WPARAM(CAL), LPARAM(0));
                } else if header.code == MCN_GETDAYSTATE && p.kind == Kind::Recorded {
                    mark_days(p.field, &(l.0 as *const NMDAYSTATE).read_unaligned());
                }
            }
        }
        CHOOSE => apply(p, w.0),
        WM_COMMAND if w.0 >> 16 == 0 && (TODAY..=CANCEL).contains(&w.0) => {
            let _ = PostMessageW(h, CHOOSE, w, LPARAM(0));
        }
        WM_DRAWITEM if l.0 != 0 => {
            button(&*(l.0 as *const DRAWITEMSTRUCT));
            return LRESULT(1);
        }
        WM_CTLCOLORSTATIC => {
            let dc = HDC(w.0 as _);
            let c = crate::skin::palette();
            SetTextColor(dc, rgb(c.muted));
            SetBkColor(dc, rgb(c.surface));
            SetDCBrushColor(dc, rgb(c.surface));
            return LRESULT(GetStockObject(DC_BRUSH).0 as _);
        }
        WM_ERASEBKGND | WM_PRINTCLIENT => {
            let dc = HDC(w.0 as _);
            let c = crate::skin::palette();
            let mut r = size(h);
            let brush = HBRUSH(GetStockObject(DC_BRUSH).0);
            SetDCBrushColor(dc, rgb(c.line));
            FillRect(dc, &r, brush);
            let _ = InflateRect(&mut r, -1, -1);
            SetDCBrushColor(dc, rgb(c.surface));
            FillRect(dc, &r, brush);
            return LRESULT(1);
        }
        _ => return DefWindowProcW(h, msg, w, l),
    }
    LRESULT(0)
}

#[cfg(test)]
pub(crate) unsafe fn test_select(field: HWND, date: &str) -> Result<()> {
    let popup = current()
        .filter(|p| p.field == field)
        .ok_or_else(|| anyhow::anyhow!("missing task calendar"))?;
    ensure!(
        !IsWindowVisible(popup.h).as_bool(),
        "test calendar must remain hidden"
    );
    tests::select(popup.h, date)
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::UI::Controls::NMSELCHANGE;

    #[test]
    fn date_formats_and_monitor_edges() {
        for invalid in [
            "",
            "2026-02-29",
            "2026-2-12",
            "2026/12/25",
            "2026-13-01",
            "2026-03-00",
            "日期不对",
        ] {
            assert!(parse(invalid).is_none());
        }
        assert_eq!(stamp(parse("2028-02-29").unwrap()), "2028-02-29");
        let area = RECT {
            left: -1600,
            top: 24,
            right: 0,
            bottom: 850,
        };
        let field = RECT {
            left: -100,
            top: 800,
            right: -20,
            bottom: 832,
        };
        assert_eq!(placement(field, area, 400, 480, 6), (-400, 314));
    }
    unsafe extern "system" fn host(h: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
        if msg == WM_COMMAND && matches!((w.0 >> 16) as u32, EN_CHANGE | CBN_SELCHANGE) {
            SetWindowLongPtrW(h, GWLP_USERDATA, w.0 as isize);
        }
        DefWindowProcW(h, msg, w, l)
    }
    struct Hidden(HWND);
    impl Drop for Hidden {
        fn drop(&mut self) {
            unsafe {
                let _ = DestroyWindow(self.0);
            }
        }
    }
    unsafe fn clicked(field: HWND) -> Result<HWND> {
        SendMessageW(field, WM_LBUTTONDOWN, WPARAM(1), LPARAM(10 | (10 << 16)));
        let p = current().ok_or_else(|| anyhow::anyhow!("month calendar did not open"))?;
        assert!(!IsWindowVisible(p.h).as_bool());
        Ok(p.h)
    }
    unsafe fn dispatch_choice(h: HWND) {
        let mut msg = MSG::default();
        assert!(PeekMessageW(&mut msg, h, CHOOSE, CHOOSE, PM_REMOVE).as_bool());
        DispatchMessageW(&msg);
    }
    pub(super) unsafe fn select(h: HWND, s: &str) -> Result<()> {
        let cal = GetDlgItem(h, CAL as i32)?;
        let day = parse(s).unwrap();
        assert_ne!(
            SendMessageW(cal, MCM_SETCURSEL, WPARAM(0), LPARAM(&day as *const _ as _)).0,
            0
        );
        let change = NMSELCHANGE {
            nmhdr: NMHDR {
                hwndFrom: cal,
                idFrom: CAL,
                code: MCN_SELECT,
            },
            stSelStart: day,
            stSelEnd: day,
        };
        SendMessageW(h, WM_NOTIFY, WPARAM(CAL), LPARAM(&change as *const _ as _));
        dispatch_choice(h);
        Ok(())
    }
    unsafe fn proof(h: HWND, name: &str) -> Result<()> {
        if let Some(dir) = std::env::var_os("SHANHE_DATE_PROOF") {
            let folder = std::path::PathBuf::from(dir);
            std::fs::create_dir_all(&folder)?;
            crate::panels::capture(h, &folder.join(name), false)?;
        }
        Ok(())
    }
    #[test]
    fn hidden_native_date_picker() -> Result<()> {
        unsafe {
            let module: HINSTANCE = GetModuleHandleW(None)?.into();
            let name = w!("Shanhe.DateTest");
            let wc = WNDCLASSW {
                hInstance: module,
                lpfnWndProc: Some(host),
                lpszClassName: name,
                ..Default::default()
            };
            if RegisterClassW(&wc) == 0 && GetLastError() != ERROR_CLASS_ALREADY_EXISTS {
                return Err(windows::core::Error::from_win32().into());
            }
            let parent = Hidden(CreateWindowExW(
                WINDOW_EX_STYLE(0),
                name,
                w!(""),
                WS_POPUP,
                0,
                0,
                330,
                210,
                None,
                None,
                module,
                None,
            )?);
            let fixture = |id: i32, kind: Kind| -> Result<HWND> {
                let combo = kind == Kind::Recorded;
                let h = CreateWindowExW(
                    WINDOW_EX_STYLE(0),
                    if combo { w!("COMBOBOX") } else { w!("EDIT") },
                    w!(""),
                    WS_VISIBLE
                        | WS_CHILD
                        | WINDOW_STYLE(if combo {
                            CBS_DROPDOWNLIST as _
                        } else {
                            ES_AUTOHSCROLL as _
                        }),
                    10,
                    (id - 10) * 36,
                    156,
                    if combo { 180 } else { 28 },
                    parent.0,
                    HMENU(id as _),
                    module,
                    None,
                )?;
                SendMessageW(
                    h,
                    WM_SETFONT,
                    WPARAM(GetStockObject(DEFAULT_GUI_FONT).0 as _),
                    LPARAM(0),
                );
                bind(h, kind)?;
                Ok(h)
            };
            let due = fixture(10, Kind::Optional)?;
            let start = fixture(11, Kind::Required)?;
            let history = fixture(12, Kind::Recorded)?;
            for field in [due, start, history] {
                let button = GetDlgItem(field, ICON_ID)?;
                assert_eq!(GetParent(button)?, field);
                assert_ne!(
                    GetWindowLongW(field, GWL_STYLE) as u32 & WS_CLIPCHILDREN.0,
                    0
                );
                let rect = size(button);
                assert!(rect.right >= 12 && rect.bottom >= 12);
            }
            let h = clicked(due)?;
            assert!(value(due).is_empty());
            select(h, "2028-02-29")?;
            assert_eq!(value(due), "2028-02-29");
            assert_eq!(
                GetWindowLongPtrW(parent.0, GWLP_USERDATA) as usize,
                10 | ((EN_CHANGE as usize) << 16)
            );
            let h = clicked(due)?;
            proof(h, "date-picker.bmp")?;
            let clear = GetDlgItem(h, CLEAR as i32)?;
            SendMessageW(h, WM_COMMAND, WPARAM(CLEAR), LPARAM(clear.0 as _));
            dispatch_choice(h);
            assert!(value(due).is_empty());
            SendMessageW(due, EM_SETREADONLY, WPARAM(1), LPARAM(0));
            assert!(open(due, Kind::Optional).is_err());
            SetWindowTextW(start, w!("2026-12-25"))?;
            let h = clicked(start)?;
            assert!(GetDlgItem(h, CLEAR as i32).is_err());
            SendMessageW(
                GetDlgItem(h, CAL as i32)?,
                WM_KEYDOWN,
                WPARAM(27),
                LPARAM(0),
            );
            dispatch_choice(h);
            assert_eq!(value(start), "2026-12-25");
            select(clicked(GetDlgItem(start, ICON_ID)?)?, "2027-01-01")?;
            assert_eq!(value(start), "2027-01-01");
            for date in [w!("2026-12-25"), w!("2026-12-21")] {
                SendMessageW(history, CB_ADDSTRING, WPARAM(0), LPARAM(date.as_ptr() as _));
            }
            SendMessageW(history, CB_SETCURSEL, WPARAM(0), LPARAM(0));
            let h = clicked(GetDlgItem(history, ICON_ID)?)?;
            proof(h, "date-history.bmp")?;
            select(h, "2026-12-23")?;
            assert!(current().is_some());
            assert_eq!(
                SendMessageW(history, CB_GETCURSEL, WPARAM(0), LPARAM(0)).0,
                0
            );
            select(h, "2026-12-21")?;
            assert_eq!(
                SendMessageW(history, CB_GETCURSEL, WPARAM(0), LPARAM(0)).0,
                1
            );
            assert_eq!(
                GetWindowLongPtrW(parent.0, GWLP_USERDATA) as usize,
                12 | ((CBN_SELCHANGE as usize) << 16)
            );
            assert!(current().is_none());
            Ok(())
        }
    }
}

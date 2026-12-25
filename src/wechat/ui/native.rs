use super::*;
use windows::Win32::UI::{
    Controls::WM_MOUSELEAVE,
    HiDpi::GetDpiForSystem,
    Input::KeyboardAndMouse::{IsWindowEnabled, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT},
    Shell::{DefSubclassProc, SetWindowSubclass},
};

const CLASS: PCWSTR = w!("Shanhe.LocalChat");
const W: i32 = 846;
const H: i32 = 552;
const TOP: i32 = 44;
const FOOT: i32 = 484;
const ACTIONS_X: i32 = 548;
const BUTTON_H: i32 = 32;
const CORNER_DIAMETER: i32 = 12;
const MIN: usize = 126;
const EXIT: usize = 127;

pub(super) struct Fonts([HFONT; 4]);
impl Drop for Fonts {
    fn drop(&mut self) {
        unsafe {
            for font in self.0 {
                let _ = DeleteObject(font);
            }
        }
    }
}
pub(super) unsafe fn text(h: HWND) -> String {
    let mut data = vec![0u16; GetWindowTextLengthW(h).max(0) as usize + 1];
    let n = GetWindowTextW(h, &mut data) as usize;
    String::from_utf16_lossy(&data[..n])
}
// Only the closed face is painted here. Windows retains selection,
// accessibility, keyboard handling and the drop-down list.
unsafe fn field_face(h: HWND, dc: HDC, combo: bool) {
    let mut r = RECT::default();
    if GetClientRect(h, &mut r).is_err() {
        return;
    }
    let s = scale(GetParent(h).unwrap_or_default());
    let px = |x: i32| (x as f32 * s).round() as i32;
    let c = crate::skin::palette();
    let active = windows::Win32::UI::Input::KeyboardAndMouse::GetFocus() == h;
    let saved = SaveDC(dc);
    FillRect(dc, &r, brush(dc, c.surface));
    rounded(dc, r, px(12), if active { c.accent } else { c.line });
    let _ = InflateRect(&mut r, -px(1), -px(1));
    rounded(dc, r, px(10), c.surface);
    let font = SendMessageW(h, WM_GETFONT, WPARAM(0), LPARAM(0));
    SelectObject(dc, HGDIOBJ(font.0 as _));
    SetBkMode(dc, TRANSPARENT);
    SetTextColor(
        dc,
        rgb(if IsWindowEnabled(h).as_bool() {
            c.ink
        } else {
            c.muted
        }),
    );
    let align = DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX;
    if combo {
        let mut arrow = RECT {
            left: r.right - px(25),
            ..r
        };
        crate::panels::draw_label(dc, "▾", &mut arrow, align | DT_CENTER);
    }
    r.left += px(9);
    r.right -= px(if combo { 24 } else { 9 });
    crate::panels::draw_label(dc, &text(h), &mut r, align | DT_END_ELLIPSIS);
    let _ = RestoreDC(dc, saved);
}
unsafe extern "system" fn tab(
    h: HWND,
    m: u32,
    w: WPARAM,
    l: LPARAM,
    id: usize,
    _: usize,
) -> LRESULT {
    let combo = matches!(id, DAY | LIST);
    // Keep the real Windows editor while typing or selecting long text.
    // Show an outlined field at rest, including read-only task confirmation.
    if matches!(id, TITLE | DUE)
        && matches!(m, WM_SETFOCUS | WM_KILLFOCUS | EM_SETREADONLY | WM_SETTEXT)
    {
        let result = DefSubclassProc(h, m, w, l);
        let _ = InvalidateRect(h, None, false);
        return result;
    }
    if combo
        || (matches!(id, TITLE | DUE)
            && windows::Win32::UI::Input::KeyboardAndMouse::GetFocus() != h)
    {
        match m {
            WM_PAINT | WM_PRINTCLIENT | WM_PRINT => {
                let mut ps = PAINTSTRUCT::default();
                let dc = if m == WM_PAINT {
                    BeginPaint(h, &mut ps)
                } else {
                    HDC(w.0 as _)
                };
                if !dc.is_invalid() {
                    field_face(h, dc, combo);
                }
                if m == WM_PAINT {
                    let _ = EndPaint(h, &ps);
                }
                return LRESULT(0);
            }
            WM_SETFOCUS | WM_KILLFOCUS | CB_SETCURSEL | WM_ENABLE | WM_LBUTTONUP | WM_KEYUP => {
                let result = DefSubclassProc(h, m, w, l);
                let _ = InvalidateRect(h, None, false);
                return result;
            }
            _ => {}
        }
    }
    // Only our own owner-drawn buttons need hover invalidation. Keep the
    // original keyboard handling and native edit/IME behaviour intact.
    if !matches!(
        id,
        PEOPLE | ROWS | DAY | LIST | TITLE | DUE | BODY | RECAP_BODY
    ) {
        let hot = GetWindowLongPtrW(h, GWLP_USERDATA) != 0;
        if m == WM_MOUSEMOVE && !hot {
            let mut tracking = TRACKMOUSEEVENT {
                cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                dwFlags: TME_LEAVE,
                hwndTrack: h,
                dwHoverTime: 0,
            };
            if TrackMouseEvent(&mut tracking).is_ok() {
                SetWindowLongPtrW(h, GWLP_USERDATA, 1);
                let _ = InvalidateRect(h, None, false);
            }
        } else if hot && matches!(m, WM_MOUSELEAVE | WM_ENABLE | WM_SHOWWINDOW) {
            SetWindowLongPtrW(h, GWLP_USERDATA, 0);
            let _ = InvalidateRect(h, None, false);
        }
    }
    if m == WM_KEYDOWN && w.0 == 9 {
        if let Ok(root) = GetParent(h) {
            if let Ok(next) = GetNextDlgTabItem(root, h, GetKeyState(VK_SHIFT.0 as i32) < 0) {
                let _ = SetFocus(next);
            }
        }
        return LRESULT(0);
    }
    if m == WM_CHAR && w.0 == 9 {
        return LRESULT(0);
    }
    DefSubclassProc(h, m, w, l)
}
unsafe extern "system" fn window(h: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    match msg {
        WM_NCDESTROY => {
            let _ = PANEL.try_with(|cell| {
                if let Ok(mut panel) = cell.try_borrow_mut() {
                    if panel.as_ref().is_some_and(|p| p.h == h) {
                        panel.take();
                    }
                }
            });
        }
        WM_NCHITTEST => {
            let mut pt = POINT {
                x: l.0 as i16 as i32,
                y: (l.0 >> 16) as i16 as i32,
            };
            let _ = ScreenToClient(h, &mut pt);
            let s = scale(h);
            if pt.y < (s * TOP as f32).round() as i32
                && pt.x < (s * ACTIONS_X as f32).round() as i32
            {
                return LRESULT(HTCAPTION as isize);
            }
        }
        WM_COMMAND => {
            let id = w.0 & 65535;
            let code = (w.0 >> 16) as u32;
            let ctl = HWND(l.0 as _);
            if ctl.0.is_null()
                || GetDlgItem(h, id as i32).ok() != Some(ctl)
                || !IsWindowEnabled(ctl).as_bool()
            {
                return LRESULT(0);
            }
            let handle = match id {
                PEOPLE | ROWS => code == LBN_SELCHANGE,
                DAY => code == CBN_SELCHANGE,
                RECORD | REFRESH | ALL | BLOCK | CLASSIFY | FOLLOW | TASK | REVIEW | CANCEL
                | ACCEPT | MIN | EXIT | ORIGINAL | RECAP => code == 0,
                _ => false,
            };
            if handle {
                if id == EXIT {
                    let _ = DestroyWindow(h);
                } else if id == MIN {
                    let _ = ShowWindow(h, SW_MINIMIZE);
                } else {
                    // Native edits and list operations synchronously notify the
                    // parent. Never re-enter a partially updated selection.
                    PANEL.with(|cell| {
                        if let Ok(mut guard) = cell.try_borrow_mut() {
                            if let Some(p) = guard.as_mut().filter(|p| p.h == h) {
                                if let Err(e) = p.command(id) {
                                    p.set(INFO, &compact(&e.to_string(), 80));
                                }
                            }
                        }
                    });
                }
            }
            return LRESULT(0);
        }
        WM_TIMER if w.0 == 90 => {
            if GetWindowLongPtrW(h, GWLP_USERDATA) != crate::skin::night() as isize {
                let _ = InvalidateRect(h, None, false);
            }
            return LRESULT(0);
        }
        WM_PRINTCLIENT => {
            background(h, HDC(w.0 as _));
            return LRESULT(0);
        }
        WM_ERASEBKGND => return LRESULT(1),
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let dc = BeginPaint(h, &mut ps);
            background(h, dc);
            let _ = EndPaint(h, &ps);
            // WS_CLIPCHILDREN keeps the parent from refreshing the controls.
            // Repaint the whole family once when crossing a day/night boundary.
            let night = crate::skin::night() as isize;
            if GetWindowLongPtrW(h, GWLP_USERDATA) != night {
                SetWindowLongPtrW(h, GWLP_USERDATA, night);
                for id in [PEOPLE, ROWS, BODY, RECAP_BODY] {
                    if let Ok(child) = GetDlgItem(h, id as i32) {
                        crate::skin::scroll_theme(child);
                    }
                }
                let _ = RedrawWindow(h, None, None, RDW_INVALIDATE | RDW_ALLCHILDREN);
            }
            return LRESULT(0);
        }
        WM_CTLCOLORSTATIC | WM_CTLCOLOREDIT | WM_CTLCOLORLISTBOX => {
            let dc = HDC(w.0 as _);
            let id = GetDlgCtrlID(HWND(l.0 as _)) as usize;
            let c = crate::skin::palette();
            let bg = match id {
                HEADER | STATUS | INFO => c.bg,
                PEOPLE | BODY | RECAP_BODY | TITLE | DUE => c.side,
                _ => c.surface,
            };
            let ink = match id {
                STATUS | SUMMARY | DETAIL | LIST_LABEL | DUE_LABEL => c.muted,
                _ => c.ink,
            };
            SetTextColor(dc, rgb(ink));
            SetBkColor(dc, rgb(bg));
            return LRESULT(brush(dc, bg).0 as _);
        }
        WM_DRAWITEM if l.0 != 0 => {
            draw(h, &*(l.0 as *const DRAWITEMSTRUCT));
            return LRESULT(1);
        }
        _ => {}
    }
    DefWindowProcW(h, msg, w, l)
}

pub(super) unsafe fn build(owner: HWND) -> Result<(HWND, Fonts)> {
    let module: HINSTANCE = GetModuleHandleW(None)?.into();
    let wc = WNDCLASSW {
        hInstance: module,
        lpfnWndProc: Some(window),
        lpszClassName: CLASS,
        hCursor: LoadCursorW(None, IDC_ARROW)?,
        ..Default::default()
    };
    if RegisterClassW(&wc) == 0 && GetLastError() != ERROR_CLASS_ALREADY_EXISTS {
        return Err(windows::core::Error::from_win32().into());
    }
    let mut work = RECT::default();
    SystemParametersInfoW(
        SPI_GETWORKAREA,
        0,
        Some((&mut work as *mut RECT).cast()),
        SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
    )?;
    let s = (GetDpiForSystem() as f32 / 96.)
        .min((work.right - work.left - 28) as f32 / W as f32)
        .min((work.bottom - work.top - 36) as f32 / H as f32);
    let px = |v: i32| (v as f32 * s).round() as i32;
    let fonts = Fonts(
        [(14, 400), (16, 600), (13, 400), (14, 600)].map(|(size, weight)| {
            CreateFontW(
                -px(size),
                0,
                0,
                0,
                weight,
                0,
                0,
                0,
                1,
                0,
                0,
                5,
                0,
                w!("Microsoft YaHei UI"),
            )
        }),
    );
    ensure!(fonts.0.iter().all(|f| !f.is_invalid()), "字体初始化失败");
    let h = CreateWindowExW(
        WINDOW_EX_STYLE(0),
        CLASS,
        w!("微信私聊  ·  狸狸通讯社"),
        WS_POPUP | WS_CLIPCHILDREN | WS_SYSMENU | WS_MINIMIZEBOX,
        (work.left + work.right - px(W)) / 2,
        (work.top + work.bottom - px(H)) / 2,
        px(W),
        px(H),
        owner,
        None,
        module,
        None,
    )?;
    SetWindowLongPtrW(h, GWLP_USERDATA, crate::skin::night() as isize);
    let region = CreateRoundRectRgn(0, 0, px(W) + 1, px(H) + 1, px(18), px(18));
    if !region.is_invalid() && SetWindowRgn(h, region, false) == 0 {
        let _ = DeleteObject(region);
    }
    let result = (|| -> Result<()> {
        let add = |id: usize,
                   cls: PCWSTR,
                   title: &str,
                   style: u32,
                   x,
                   y,
                   width,
                   height,
                   font: usize|
         -> Result<HWND> {
            let control = CreateWindowExW(
                WINDOW_EX_STYLE(0),
                cls,
                &HSTRING::from(title),
                WS_CHILD
                    | WINDOW_STYLE(style)
                    | if FORM.contains(&id) || matches!(id, REVIEW | CANCEL | ACCEPT | RECAP_BODY) {
                        WINDOW_STYLE(0)
                    } else {
                        WS_VISIBLE
                    },
                px(x),
                px(y),
                px(width),
                px(height),
                h,
                HMENU(id as _),
                module,
                None,
            )?;
            if matches!(id, PEOPLE | ROWS | BODY | RECAP_BODY) {
                crate::skin::scroll_theme(control);
            }
            SendMessageW(control, WM_SETFONT, WPARAM(fonts.0[font].0 as _), LPARAM(0));
            if style & WS_TABSTOP.0 != 0 {
                ensure!(
                    SetWindowSubclass(control, Some(tab), id, 0).as_bool(),
                    "键盘导航初始化失败"
                );
            }
            Ok(control)
        };
        let button = |id, title: &str, x, y, width| {
            add(
                id,
                w!("BUTTON"),
                title,
                BS_OWNERDRAW as u32 | WS_TABSTOP.0,
                x,
                y,
                width,
                BUTTON_H,
                match id {
                    EXIT | MIN => 1,
                    TASK | REVIEW | ACCEPT => 3,
                    _ => 2,
                },
            )
        };
        let label = |id, title: &str, x, y, width, height, font| {
            add(
                id,
                w!("STATIC"),
                title,
                0x80 | if id == INFO { 0 } else { 0x4000 | 0x200 },
                x,
                y,
                width,
                height,
                font,
            )
        };
        let list = |id, x, y, width, height| -> Result<()> {
            let ctl = add(
                id,
                w!("LISTBOX"),
                "",
                WS_TABSTOP.0
                    | WS_VSCROLL.0
                    | (LBS_OWNERDRAWFIXED | LBS_HASSTRINGS | LBS_NOTIFY | LBS_NOINTEGRALHEIGHT)
                        as u32,
                x,
                y,
                width,
                height,
                0,
            )?;
            SendMessageW(ctl, LB_SETITEMHEIGHT, WPARAM(0), LPARAM(px(36) as _));
            Ok(())
        };
        let combo = |id, x, y, width| -> Result<()> {
            let ctl = add(
                id,
                w!("COMBOBOX"),
                "",
                WS_TABSTOP.0
                    | WS_VSCROLL.0
                    | (CBS_DROPDOWNLIST | CBS_OWNERDRAWFIXED | CBS_HASSTRINGS) as u32,
                x,
                y,
                width,
                222,
                0,
            )?;
            SendMessageW(ctl, CB_SETITEMHEIGHT, WPARAM(0), LPARAM(px(28) as _));
            SendMessageW(
                ctl,
                CB_SETITEMHEIGHT,
                WPARAM(usize::MAX),
                LPARAM(px(24) as _),
            );
            if id == DAY {
                crate::date_picker::bind(ctl, crate::date_picker::Kind::Recorded)?;
            }
            Ok(())
        };
        let edit = |id, x, y, width, height, style: u32| -> Result<()> {
            let ctl = add(
                id,
                w!("EDIT"),
                "",
                WS_TABSTOP.0 | style,
                x,
                y,
                width,
                height,
                0,
            )?;
            let n = px(8) as isize;
            SendMessageW(ctl, EM_SETMARGINS, WPARAM(3), LPARAM(n | (n << 16)));
            if id == DUE {
                crate::date_picker::bind(ctl, crate::date_picker::Kind::Optional)?;
            }
            if !matches!(id, BODY | RECAP_BODY) {
                SendMessageW(
                    ctl,
                    EM_SETLIMITTEXT,
                    WPARAM(if id == DUE { 32 } else { 1024 }),
                    LPARAM(0),
                );
            }
            Ok(())
        };
        let top_y = (TOP - BUTTON_H) / 2;
        label(HEADER, "微信私聊", 30, top_y, 96, BUTTON_H, 1)?;
        label(STATUS, "", 145, top_y, 388, BUTTON_H, 2)?;
        button(REFRESH, "刷新", ACTIONS_X, top_y, 76)?;
        button(RECORD, "开启记录", 632, top_y, 104)?;
        button(MIN, "−", 751, top_y, 36)?;
        button(EXIT, "×", 794, top_y, 36)?;
        button(ALL, "全部联系人", 14, 58, 119)?;
        button(BLOCK, "小黑屋", 139, 58, 87)?;
        list(PEOPLE, 12, 104, 216, 360)?;
        label(NAME, "", 261, 58, 337, BUTTON_H, 3)?;
        button(CLASSIFY, "转工作", 609, 58, 96)?;
        button(FOLLOW, "不关注", 715, 58, 110)?;
        combo(DAY, 261, 105, 151)?;
        label(SUMMARY, "", 426, 104, 221, 32, 2)?;
        button(ORIGINAL, "原文", 651, 104, 74)?;
        button(RECAP, "日回顾", 731, 104, 94)?;
        list(ROWS, 259, 146, 566, 180)?;
        label(DETAIL, "消息原文", 261, 332, 564, 30, 2)?;
        edit(
            BODY,
            261,
            365,
            564,
            101,
            WS_VSCROLL.0 | (ES_READONLY | ES_AUTOVSCROLL | ES_MULTILINE) as u32,
        )?;
        edit(
            RECAP_BODY,
            261,
            146,
            564,
            320,
            WS_VSCROLL.0 | (ES_READONLY | ES_AUTOVSCROLL | ES_MULTILINE) as u32,
        )?;
        label(
            TITLE_LABEL,
            "新待办标题   ·   请手动填写",
            261,
            162,
            420,
            30,
            3,
        )?;
        edit(TITLE, 261, 203, 562, 31, ES_AUTOHSCROLL as u32)?;
        label(LIST_LABEL, "Google Tasks 清单", 261, 249, 288, 30, 2)?;
        label(
            DUE_LABEL,
            "截止日期   ·   点击选择，可留空",
            564,
            249,
            260,
            30,
            2,
        )?;
        combo(LIST, 261, 286, 287)?;
        edit(DUE, 564, 286, 259, 31, ES_AUTOHSCROLL as u32)?;
        let foot_y = FOOT + (H - FOOT - BUTTON_H) / 2;
        label(INFO, "", 20, FOOT + 10, 580, 54, 2)?;
        button(TASK, "转待办", 706, foot_y, 118)?;
        // Keep review and final submission at different positions so a
        // double-click cannot advance both steps.
        button(REVIEW, "核对待办", 706, 161, 118)?;
        button(CANCEL, "取消", 608, foot_y, 90)?;
        button(ACCEPT, "确认", 706, foot_y, 118)?;
        Ok(())
    })();
    if let Err(e) = result {
        let _ = DestroyWindow(h);
        return Err(e);
    }
    SetTimer(h, 90, 30000, None);
    Ok((h, fonts))
}

fn rgb(c: u32) -> COLORREF {
    COLORREF(c.swap_bytes() >> 8)
}
unsafe fn brush(dc: HDC, c: u32) -> HBRUSH {
    let _ = SetDCBrushColor(dc, rgb(c));
    HBRUSH(GetStockObject(DC_BRUSH).0)
}
unsafe fn scale(h: HWND) -> f32 {
    let mut r = RECT::default();
    let _ = GetClientRect(h, &mut r);
    r.right as f32 / W as f32
}
unsafe fn rounded(dc: HDC, r: RECT, radius: i32, bg: u32) {
    let pen = SelectObject(dc, GetStockObject(NULL_PEN));
    let b = SelectObject(dc, brush(dc, bg));
    let _ = RoundRect(dc, r.left, r.top, r.right + 1, r.bottom + 1, radius, radius);
    SelectObject(dc, b);
    SelectObject(dc, pen);
}
unsafe fn background(h: HWND, dc: HDC) {
    let c = crate::skin::palette();
    let s = scale(h);
    let px = |v: i32| (v as f32 * s).round() as i32;
    let r = |x, y, w, ht| RECT {
        left: px(x),
        top: px(y),
        right: px(x + w),
        bottom: px(y + ht),
    };
    let fill = |area, bg| FillRect(dc, &area, brush(dc, bg));
    fill(r(0, 0, W, H), c.line);
    rounded(dc, r(1, 1, W - 2, H - 2), px(16), c.bg);
    fill(r(1, TOP, W - 2, FOOT - TOP), c.surface);
    fill(r(1, TOP, 239, FOOT - TOP), c.side);
    fill(r(240, TOP, 1, FOOT - TOP), c.line);
    fill(r(1, TOP - 1, W - 2, 1), c.line);
    fill(r(1, FOOT, W - 2, 1), c.line);
    fill(r(130, 14, 1, 16), c.line);
    rounded(dc, r(16, 19, 6, 6), px(6), c.orange);
}
unsafe fn draw(h: HWND, di: &DRAWITEMSTRUCT) {
    let (dc, id) = (di.hDC, di.CtlID as usize);
    let c = crate::skin::palette();
    let s = scale(h);
    let px = |v: i32| (v as f32 * s).round() as i32;
    let mut r = di.rcItem;
    let selected = di.itemState.0 & 1 != 0;
    let disabled = di.itemState.0 & 4 != 0;
    let combo = matches!(id, LIST | DAY);
    let list = combo || matches!(id, ROWS | PEOPLE);
    let surface = match id {
        ALL | BLOCK | PEOPLE => c.side,
        ROWS | CLASSIFY | FOLLOW | LIST | DAY | REVIEW | ORIGINAL | RECAP => c.surface,
        _ => c.bg,
    };
    FillRect(dc, &r, brush(dc, surface));
    let (label, fg) = if list {
        if di.itemID == u32::MAX {
            return;
        }
        let i = WPARAM(di.itemID as usize);
        let (len, get) = if combo {
            (CB_GETLBTEXTLEN, CB_GETLBTEXT)
        } else {
            (LB_GETTEXTLEN, LB_GETTEXT)
        };
        let n = SendMessageW(di.hwndItem, len, i, LPARAM(0)).0;
        if n <= 0 {
            return;
        }
        let mut buf = vec![0u16; n as usize + 1];
        if SendMessageW(di.hwndItem, get, i, LPARAM(buf.as_mut_ptr() as _)).0 < 0 {
            return;
        }
        if selected {
            let mut highlight = r;
            if !combo {
                let _ = InflateRect(&mut highlight, 0, -px(1));
            }
            rounded(dc, highlight, px(CORNER_DIAMETER), c.selected);
        }
        r.left += px(if combo { 7 } else { 9 });
        r.right -= px(6);
        (
            String::from_utf16_lossy(&buf[..n as usize]),
            if selected { c.accent } else { c.ink },
        )
    } else {
        let label = text(di.hwndItem);
        let active = label.starts_with('●');
        let hot = GetWindowLongPtrW(di.hwndItem, GWLP_USERDATA) != 0;
        let primary = matches!(id, TASK | REVIEW | ACCEPT);
        let (bg, fg) = if disabled {
            (surface, c.muted)
        } else if selected {
            (c.pressed, c.ink)
        } else if hot {
            (c.hover, c.ink)
        } else if primary {
            (c.accent, c.on_accent)
        } else if active {
            (c.selected, c.accent)
        } else if matches!(id, EXIT | MIN | ALL | BLOCK | ORIGINAL | RECAP) {
            (surface, c.muted)
        } else {
            (c.surface, c.ink)
        };
        if !matches!(id, ALL | BLOCK | MIN | EXIT | ORIGINAL | RECAP) && !primary && !disabled {
            rounded(dc, r, px(CORNER_DIAMETER), c.line);
            let _ = InflateRect(&mut r, -1, -1);
        }
        rounded(dc, r, px(CORNER_DIAMETER), bg);
        if active {
            let bar = RECT {
                left: r.left + px(8),
                right: r.left + px(11),
                top: r.top + px(9),
                bottom: r.bottom - px(9),
            };
            rounded(dc, bar, px(3), c.accent);
        }
        (label.trim_start_matches('●').trim_start().to_owned(), fg)
    };
    let old = SelectObject(
        dc,
        HGDIOBJ(SendMessageW(di.hwndItem, WM_GETFONT, WPARAM(0), LPARAM(0)).0 as _),
    );
    let _ = SetBkMode(dc, TRANSPARENT);
    let cell = |value: &str, mut rect: RECT, ink: u32, align: DRAW_TEXT_FORMAT| {
        if rect.right <= rect.left || value.is_empty() {
            return;
        }
        SetTextColor(dc, rgb(ink));
        crate::panels::draw_label(
            dc,
            value,
            &mut rect,
            DT_SINGLELINE | DT_NOPREFIX | DT_END_ELLIPSIS | DT_VCENTER | align,
        );
    };
    // Each field owns its ellipsis. A long name must never hide the recording
    // status or force the message text out of its column at high DPI.
    let mut fields = label.split('\t');
    let muted = if selected { c.ink } else { c.muted };
    match id {
        PEOPLE => {
            let name = fields.next().unwrap_or_default();
            let kind = fields.next().unwrap_or_default();
            let stopped = fields.next().unwrap_or_default();
            let kind_left = r.right - px(if stopped.is_empty() { 34 } else { 72 });
            cell(
                name,
                RECT {
                    right: kind_left - px(6),
                    ..r
                },
                fg,
                DT_LEFT,
            );
            cell(
                kind,
                RECT {
                    left: kind_left,
                    right: kind_left + px(34),
                    ..r
                },
                muted,
                DT_CENTER,
            );
            if !stopped.is_empty() {
                cell(
                    stopped,
                    RECT {
                        left: r.right - px(34),
                        ..r
                    },
                    c.accent,
                    DT_CENTER,
                );
            }
        }
        ROWS => {
            for (start, end, color) in [(0, 50, muted), (54, 140, fg), (146, 182, muted)] {
                let rect = RECT {
                    left: r.left + px(start),
                    right: r.left + px(end),
                    ..r
                };
                cell(fields.next().unwrap_or_default(), rect, color, DT_LEFT);
            }
            cell(
                fields.next().unwrap_or_default(),
                RECT {
                    left: r.left + px(190),
                    ..r
                },
                c.ink,
                DT_LEFT,
            );
        }
        _ => cell(&label, r, fg, if combo { DT_LEFT } else { DT_CENTER }),
    }
    SelectObject(dc, old);
    if di.itemState.0 & 16 != 0 {
        let mut focus = di.rcItem;
        let _ = InflateRect(&mut focus, -px(3), -px(3));
        let _ = DrawFocusRect(dc, &focus);
    }
}

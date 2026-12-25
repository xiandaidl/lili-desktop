use super::*;
const CLASS: PCWSTR = w!("Shanhe.WorkSummary");
const W: i32 = 1000;
const H: i32 = 644;
const BUTTON_H: i32 = 32;
pub(super) const REFRESH_SETTINGS: u32 = WM_APP + 429;
const SETTINGS_X: i32 = 708;

fn schedule_label() -> &'static str {
    if crate::automatic::is_enabled() {
        "自动总结设置  ·  已开启"
    } else {
        "自动总结设置  ·  已关闭"
    }
}

unsafe fn refresh_schedule(h: HWND) {
    if let Ok(button) = GetDlgItem(h, SETTINGS as i32) {
        let label = schedule_label();
        if text(button) != label {
            let _ = SetWindowTextW(button, &HSTRING::from(label));
            let _ = InvalidateRect(button, None, false);
        }
    }
}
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
// A single-line EDIT may omit its contents from WM_PRINT. Draw the same
// resting face in captures and on screen. Keep native caret/IME when focused.
unsafe fn field(h: HWND, id: usize, dc: HDC, active: bool) {
    let mut r = RECT::default();
    if dc.is_invalid() || GetClientRect(h, &mut r).is_err() {
        return;
    }
    let saved = SaveDC(dc);
    let s = scale(GetParent(h).unwrap_or_default());
    let px = |v: i32| (v as f32 * s).round() as i32;
    let c = crate::skin::palette();
    FillRect(dc, &r, brush(dc, c.surface));
    rounded(dc, r, px(12), if active { c.accent } else { c.line });
    let _ = InflateRect(&mut r, -px(1), -px(1));
    rounded(dc, r, px(10), c.side);
    let font = SendMessageW(h, WM_GETFONT, WPARAM(0), LPARAM(0));
    SelectObject(dc, HGDIOBJ(font.0 as _));
    let _ = SetBkMode(dc, TRANSPARENT);
    let value = text(h);
    let hint = match id {
        SEARCH => "搜索标题或正文",
        QUESTION => "输入关于当前报告的问题",
        _ => "YYYY-MM-DD",
    };
    SetTextColor(dc, rgb(if value.is_empty() { c.muted } else { c.ink }));
    let _ = InflateRect(&mut r, -px(7), 0);
    crate::panels::draw_label(
        dc,
        if value.is_empty() { hint } else { &value },
        &mut r,
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX | DT_END_ELLIPSIS,
    );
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
    if matches!(id, FROM | TO | QUESTION | SEARCH) {
        if matches!(m, WM_SETFOCUS | WM_KILLFOCUS | WM_SETTEXT | WM_ENABLE) {
            let result = DefSubclassProc(h, m, w, l);
            let _ = InvalidateRect(h, None, false);
            return result;
        }
        let active = windows::Win32::UI::Input::KeyboardAndMouse::GetFocus() == h;
        if matches!(m, WM_PRINT | WM_PRINTCLIENT) {
            field(h, id, HDC(w.0 as _), active);
            return LRESULT(0);
        }
        if m == WM_PAINT && !active {
            let mut ps = PAINTSTRUCT::default();
            let dc = BeginPaint(h, &mut ps);
            field(h, id, dc, false);
            let _ = EndPaint(h, &ps);
            return LRESULT(0);
        }
        if m == WM_PAINT && active {
            let result = DefSubclassProc(h, m, w, l);
            let dc = GetDC(h);
            let mut r = RECT::default();
            if !dc.is_invalid() && GetClientRect(h, &mut r).is_ok() {
                r.top = r.bottom - 2;
                FillRect(dc, &r, brush(dc, crate::skin::palette().accent));
            }
            ReleaseDC(h, dc);
            return result;
        }
    }
    // Only our own owner-drawn buttons need hover invalidation. Keep the
    // original keyboard handling and native edit/IME behaviour intact.
    if !matches!(id, FROM | TO | CONTENT | QUESTION | REPORTS | SEARCH) {
        let hot = GetWindowLongPtrW(h, GWLP_USERDATA) & 2 != 0;
        if m == WM_MOUSEMOVE && !hot {
            let mut tracking = TRACKMOUSEEVENT {
                cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                dwFlags: TME_LEAVE,
                hwndTrack: h,
                dwHoverTime: 0,
            };
            if TrackMouseEvent(&mut tracking).is_ok() {
                SetWindowLongPtrW(h, GWLP_USERDATA, GetWindowLongPtrW(h, GWLP_USERDATA) | 2);
                let _ = InvalidateRect(h, None, false);
            }
        } else if hot && matches!(m, WM_MOUSELEAVE | WM_ENABLE | WM_SHOWWINDOW) {
            SetWindowLongPtrW(h, GWLP_USERDATA, GetWindowLongPtrW(h, GWLP_USERDATA) & 1);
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
    // Enter in the question field can only open the confirmation step.
    if m == WM_CHAR && w.0 == 13 && matches!(id, SEARCH | QUESTION) {
        if let Ok(root) = GetParent(h) {
            let target = if id == SEARCH { FIND } else { ASK };
            if let Ok(button) = GetDlgItem(root, target as i32) {
                SendMessageW(root, WM_COMMAND, WPARAM(target), LPARAM(button.0 as _));
            }
        }
        return LRESULT(0);
    }
    DefSubclassProc(h, m, w, l)
}

unsafe fn dispatch(h: HWND, id: Option<usize>) {
    let _ = PANEL.try_with(|slot| {
        if let Ok(mut slot) = slot.try_borrow_mut() {
            if let Some(p) = slot.as_mut().filter(|p| p.h == h) {
                let result = match id {
                    Some(id) => p.command(id),
                    None => p.poll(),
                };
                if let Err(e) = result {
                    p.set(INFO, &e.to_string());
                    p.render();
                }
            }
        }
    });
}
unsafe extern "system" fn window(h: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    match msg {
        WM_NCDESTROY => {
            let _ = PANEL.try_with(|cell| {
                if let Ok(mut panel) = cell.try_borrow_mut() {
                    if panel.as_ref().is_some_and(|p| p.h == h) {
                        panel.take();
                        WINDOW.store(0, Ordering::Release);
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
            if pt.y < (s * 60.0).round() as i32
                && (pt.x < (s * 150.0).round() as i32
                    || (pt.x > (s * 370.0) as i32 && pt.x < (s * (SETTINGS_X - 4) as f32) as i32))
            {
                return LRESULT(HTCAPTION as isize);
            }
        }

        WM_CLOSE => {
            if super::busy() {
                let _ = ShowWindow(h, SW_HIDE);
            } else {
                let _ = DestroyWindow(h);
            }
            return LRESULT(0);
        }
        WM_COMMAND => {
            let id = w.0 & 65535;
            let code = (w.0 >> 16) as u32;
            let ctl = HWND(l.0 as _);
            if ctl.0.is_null()
                || GetDlgItem(h, id as i32).ok() != Some(ctl)
                || !IsWindowEnabled(ctl).as_bool()
                || GetWindowLongW(ctl, GWL_STYLE) as u32 & WS_VISIBLE.0 == 0
            {
                return LRESULT(0);
            }
            let action = match id {
                FROM | TO => code == EN_CHANGE,
                REPORTS => code == LBN_SELCHANGE,
                NEW
                | ARCHIVE
                | SETTINGS
                | MINIMIZE
                | CLOSE
                | RIGHTS
                | FIRST..=LAST
                | TODAY
                | WEEK
                | MONTH
                | PREVIEW
                | GENERATE
                | FIND
                | BODY
                | EVIDENCE
                | CHAT
                | ASK
                | CANCEL
                | SEND => code == 0,
                _ => false,
            };
            if action {
                match id {
                    CLOSE => {
                        SendMessageW(h, WM_CLOSE, WPARAM(0), LPARAM(0));
                    }
                    MINIMIZE => {
                        let _ = ShowWindow(h, SW_MINIMIZE);
                    }
                    _ => dispatch(h, Some(id)),
                }
            }
            return LRESULT(0);
        }
        // TrackPopupMenu returns before the settings handler commits the
        // new value. Defer the read until that handler yields to the UI.
        WM_EXITMENULOOP | WM_ACTIVATE | WM_ENABLE | WM_SHOWWINDOW
            if msg == WM_EXITMENULOOP || w.0 & 0xffff != 0 =>
        {
            let _ = PostMessageW(h, REFRESH_SETTINGS, WPARAM(0), LPARAM(0));
        }
        REFRESH_SETTINGS => {
            refresh_schedule(h);
            let _ = PANEL.try_with(|cell| {
                if let Ok(mut panel) = cell.try_borrow_mut() {
                    if let Some(p) = panel.as_mut().filter(|p| p.h == h) {
                        p.refresh_work();
                    }
                }
            });
            return LRESULT(0);
        }
        WM_TIMER if w.0 == POLL => {
            dispatch(h, None);
            return LRESULT(0);
        }
        WM_TIMER if w.0 == THEME => {
            refresh_schedule(h);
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
                for id in [REPORTS, CONTENT] {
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
                TITLE | INFO | MODEL => c.bg,
                FROM | TO | SEARCH | QUESTION => c.side,
                COUNT => c.selected,
                _ => c.surface,
            };
            let ink = match id {
                INFO | NOTE | UNTIL | SUB | MODEL => c.muted,
                COUNT => c.accent,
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
        w!("工作总结  ·  狸狸通讯社"),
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
                    | if matches!(
                        id,
                        CANCEL
                            | SEND
                            | SEARCH
                            | FIND
                            | REPORTS
                            | BODY
                            | EVIDENCE
                            | CHAT
                            | QUESTION
                            | ASK
                    ) {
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
            if matches!(id, CONTENT | REPORTS) {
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
                    CLOSE | MINIMIZE => 1,
                    PREVIEW | GENERATE | ASK | SEND => 3,
                    _ => 2,
                },
            )
        };
        let label = |id, title: &str, x, y, width, height, font| {
            add(
                id,
                w!("STATIC"),
                title,
                0x80 | if id == INFO {
                    0
                } else if id == COUNT {
                    1 | 0x200
                } else {
                    0x4000 | 0x200
                },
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

        let edit = |id, x, y, width, height| -> Result<()> {
            let style = if id == CONTENT {
                WS_VSCROLL.0 | (ES_MULTILINE | ES_AUTOVSCROLL | ES_READONLY) as u32
            } else {
                ES_AUTOHSCROLL as u32
            };
            let ctl = add(
                id,
                w!("EDIT"),
                "",
                style | WS_TABSTOP.0,
                x,
                y,
                width,
                height,
                0,
            )?;
            let n = px(if id == CONTENT { 1 } else { 7 }) as isize;
            SendMessageW(ctl, EM_SETMARGINS, WPARAM(3), LPARAM(n | (n << 16)));
            if matches!(id, FROM | TO) {
                crate::date_picker::bind(ctl, crate::date_picker::Kind::Required)?;
            }
            if id != CONTENT {
                SendMessageW(
                    ctl,
                    EM_SETLIMITTEXT,
                    WPARAM(match id {
                        FROM | TO => 32,
                        SEARCH => 160,
                        _ => 1024,
                    }),
                    LPARAM(0),
                );
            }
            Ok(())
        };
        label(TITLE, "工作总结", 37, 12, 110, 34, 1)?;
        button(NEW, "生成总结", 159, 13, 100)?;
        button(ARCHIVE, "历史报告", 265, 13, 100)?;
        label(
            MODEL,
            &format!("在线模型  ·  {}", crate::SUMMARY_MODEL_LABEL),
            499,
            13,
            200,
            32,
            2,
        )?;
        button(SETTINGS, schedule_label(), SETTINGS_X, 13, 882 - SETTINGS_X)?;
        button(MINIMIZE, "−", 898, 13, 38)?;
        button(CLOSE, "×", 942, 13, 38)?;
        label(LEFT, "材料来源", 38, 79, 150, 30, 1)?;
        label(COUNT, "", 211, 81, 58, 26, 3)?;
        label(NOTE, "", 38, 111, 236, 25, 2)?;
        for (i, (_, name, _)) in SOURCES.iter().enumerate() {
            add(
                FIRST + i,
                w!("BUTTON"),
                name,
                BS_OWNERDRAW as u32 | WS_TABSTOP.0,
                32,
                146 + 68 * i as i32,
                246,
                65,
                3,
            )?;
        }
        button(RIGHTS, "工作微信授权设置", 38, 515, 232)?;
        button(TODAY, "今天", 322, 82, 65)?;
        button(WEEK, "本周", 391, 82, 65)?;
        button(MONTH, "本月", 460, 82, 65)?;
        edit(FROM, 539, 85, 119, 27)?;
        label(UNTIL, "至", 667, 82, 20, 32, 2)?;
        edit(TO, 690, 85, 119, 27)?;
        button(PREVIEW, "预览材料", 838, 82, 122)?;
        edit(SEARCH, 38, 148, 156, 29)?;
        button(FIND, "查找", 201, 146, 70)?;
        list(REPORTS, 32, 193, 246, 360)?;
        button(BODY, "报告正文", 322, 82, 100)?;
        button(EVIDENCE, "引用依据", 430, 82, 100)?;
        button(CHAT, "智能问答", 538, 82, 100)?;
        label(HEADING, "", 324, 137, 634, 34, 1)?;
        label(SUB, "", 324, 172, 634, 25, 2)?;
        edit(CONTENT, 324, 207, 636, 344)?;
        edit(QUESTION, 324, 517, 524, 29)?;
        button(ASK, "提问", 859, 515, 101)?;
        label(INFO, "", 24, 592, 609, 47, 2)?;
        button(GENERATE, "生成总结", 836, 592, 144)?;
        button(SEND, "确认生成", 643, 592, 139)?;
        button(CANCEL, "取消", 850, 592, 130)?;
        Ok(())
    })();
    if let Err(e) = result {
        let _ = DestroyWindow(h);
        return Err(e);
    }
    SetTimer(h, THEME, 30000, None);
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

    for (x, width) in [(18, 274), (302, 680)] {
        rounded(dc, r(x, 62, width, 510), px(20), c.line);
        rounded(dc, r(x + 1, 63, width - 2, 508), px(19), c.surface);
    }
    rounded(dc, r(20, 25, 8, 8), px(8), c.orange);
    fill(r(137, 19, 1, 20), c.line);
    fill(r(324, 126, 636, 1), c.line);
    if let Ok(btn) = GetDlgItem(h, RIGHTS as i32) {
        if GetWindowLongW(btn, GWL_STYLE) as u32 & WS_VISIBLE.0 != 0 {
            fill(r(38, 497, 232, 1), c.line);
        }
    }
}
pub(super) unsafe fn resize_content(h: HWND, asking: bool) {
    let s = scale(h);
    let px = |v: i32| (v as f32 * s).round() as i32;
    if let Ok(c) = GetDlgItem(h, CONTENT as i32) {
        let _ = MoveWindow(
            c,
            px(324),
            px(207),
            px(636),
            px(if asking { 291 } else { 344 }),
            true,
        );
    }
}

unsafe fn draw(h: HWND, di: &DRAWITEMSTRUCT) {
    let (dc, id) = (di.hDC, di.CtlID as usize);
    let c = crate::skin::palette();
    let s = scale(h);
    let px = |x: i32| (s * x as f32).round() as i32;
    let r = di.rcItem;
    let area = |x, y, width, height| RECT {
        left: r.left + px(x),
        top: r.top + px(y),
        right: r.left + px(x + width),
        bottom: r.top + px(y + height),
    };
    let down = di.itemState.0 & 1 != 0;
    let disabled = di.itemState.0 & 4 != 0;
    let flags = GetWindowLongPtrW(di.hwndItem, GWLP_USERDATA);
    let active = flags & 1 != 0;
    let hot = flags & 2 != 0 && !disabled;
    let outside = matches!(
        id,
        NEW | ARCHIVE | SETTINGS | MINIMIZE | CLOSE | GENERATE | SEND | CANCEL
    );
    let base = if outside { c.bg } else { c.surface };
    FillRect(dc, &r, brush(dc, base));
    let label = |target: HWND, value: &str, mut cell: RECT, ink, align| {
        let font = SendMessageW(target, WM_GETFONT, WPARAM(0), LPARAM(0));
        let old = SelectObject(dc, HGDIOBJ(font.0 as _));
        let _ = SetBkMode(dc, TRANSPARENT);
        SetTextColor(dc, rgb(ink));
        crate::panels::draw_label(
            dc,
            value,
            &mut cell,
            DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX | DT_END_ELLIPSIS | align,
        );
        SelectObject(dc, old);
    };
    if id == REPORTS {
        if di.itemID == u32::MAX {
            return;
        }
        let i = WPARAM(di.itemID as usize);
        let len = SendMessageW(di.hwndItem, LB_GETTEXTLEN, i, LPARAM(0)).0;
        if len <= 0 {
            return;
        }
        let mut buf = vec![0u16; len as usize + 1];
        let n = SendMessageW(di.hwndItem, LB_GETTEXT, i, LPARAM(buf.as_mut_ptr() as _)).0;
        if n <= 0 {
            return;
        }
        if down {
            rounded(dc, r, px(12), c.selected);
        }
        let mut cell = r;
        let _ = InflateRect(&mut cell, -px(8), 0);
        label(
            di.hwndItem,
            &String::from_utf16_lossy(&buf[..n as usize]),
            cell,
            if down { c.accent } else { c.ink },
            DT_LEFT,
        );
    } else if (FIRST..=LAST).contains(&id) {
        let (mark, name, detail) = SOURCES[id - FIRST];
        if hot || down {
            rounded(dc, r, px(14), if down { c.pressed } else { c.hover });
        }
        let fg = if disabled {
            c.muted
        } else if active {
            c.accent
        } else {
            c.ink
        };
        rounded(
            dc,
            area(6, 17, 31, 31),
            px(13),
            if active { c.selected } else { c.side },
        );
        label(di.hwndItem, mark, area(6, 17, 31, 31), fg, DT_CENTER);
        label(
            di.hwndItem,
            name,
            area(46, 8, 148, 24),
            if disabled { c.muted } else { c.ink },
            DT_LEFT,
        );
        let normal = GetDlgItem(h, NOTE as i32).unwrap_or(di.hwndItem);
        label(normal, detail, area(46, 32, 153, 22), c.muted, DT_LEFT);
        rounded(
            dc,
            area(201, 22, 38, 21),
            px(21),
            if active { c.accent } else { c.line },
        );
        rounded(
            dc,
            area(if active { 221 } else { 204 }, 25, 15, 15),
            px(15),
            if active { c.on_accent } else { c.muted },
        );
        FillRect(dc, &area(6, 64, 233, 1), brush(dc, c.line));
    } else {
        let main = matches!(id, GENERATE | SEND | ASK | FIND);
        let framed = matches!(id, PREVIEW | RIGHTS | CANCEL | SETTINGS);
        let (bg, ink) = if disabled {
            (if active { c.selected } else { c.side }, c.muted)
        } else if down {
            (c.pressed, c.ink)
        } else if hot {
            (c.hover, c.ink)
        } else if main {
            (c.accent, c.on_accent)
        } else if active || id == PREVIEW {
            (c.selected, c.accent)
        } else if framed {
            (c.surface, c.ink)
        } else {
            (base, c.muted)
        };
        let mut cell = r;
        if framed && !disabled {
            rounded(dc, r, px(12), c.line);
            let _ = InflateRect(&mut cell, -1, -1);
        }
        rounded(dc, cell, px(12), bg);
        label(di.hwndItem, &text(di.hwndItem), cell, ink, DT_CENTER);
    }
    if di.itemState.0 & 16 != 0 {
        let mut focus = r;
        let _ = InflateRect(&mut focus, -px(3), -px(3));
        let _ = DrawFocusRect(dc, &focus);
    }
}

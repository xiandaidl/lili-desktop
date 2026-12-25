//! Native, on-demand panel chrome. Child EDITs retain IME, selection and undo.
use super::*;
pub(super) const MIN: usize = 150;
pub(super) const EXIT: usize = 151;
pub(super) const EMPTY: usize = 152;
pub(super) const TOP: i32 = 44;
use crate::skin::palette;
use windows::Win32::UI::Input::KeyboardAndMouse::GetFocus;

// Keep the native scrollbar and its keyboard behaviour for longer documents.
pub(super) unsafe fn scroll_if_needed(h: HWND) {
    use windows::Win32::UI::Controls::{ShowScrollBar, EM_GETLINECOUNT};
    let mut area = RECT::default();
    if GetClientRect(h, &mut area).is_err() {
        return;
    }
    let dc = GetDC(h);
    if dc.is_invalid() {
        return;
    }
    let font = SendMessageW(h, WM_GETFONT, WPARAM(0), LPARAM(0));
    let old = SelectObject(dc, HGDIOBJ(font.0 as _));
    let mut metrics = TEXTMETRICW::default();
    let _ = GetTextMetricsW(dc, &mut metrics);
    SelectObject(dc, old);
    ReleaseDC(h, dc);
    if metrics.tmHeight <= 0 {
        return;
    }
    let count = SendMessageW(h, EM_GETLINECOUNT, WPARAM(0), LPARAM(0)).0;
    let required = count > (area.bottom / metrics.tmHeight) as isize;
    if required != (GetWindowLongW(h, GWL_STYLE) as u32 & WS_VSCROLL.0 != 0) {
        let _ = ShowScrollBar(h, SB_VERT, required);
    }
}

fn rect(x: i32, y: i32, w: i32, h: i32) -> RECT {
    RECT {
        left: x,
        top: y,
        right: x + w,
        bottom: y + h,
    }
}
unsafe fn fill(dc: HDC, r: RECT, c: u32) {
    FillRect(dc, &r, brush(dc, c));
}
unsafe fn round(dc: HDC, r: RECT, k: i32, c: u32) {
    let p = SelectObject(dc, GetStockObject(NULL_PEN));
    let b = SelectObject(dc, brush(dc, c));
    let _ = RoundRect(dc, r.left, r.top, r.right + 1, r.bottom + 1, k, k);
    SelectObject(dc, b);
    SelectObject(dc, p);
}
unsafe fn poly(dc: HDC, points: &[POINT], c: u32) {
    let p = SelectObject(dc, GetStockObject(NULL_PEN));
    let b = SelectObject(dc, brush(dc, c));
    let _ = Polygon(dc, points);
    SelectObject(dc, b);
    SelectObject(dc, p);
}
unsafe fn text(dc: HDC, h: HWND, s: &str, mut r: RECT, c: u32, align: DRAW_TEXT_FORMAT) {
    let font = SendMessageW(h, WM_GETFONT, WPARAM(0), LPARAM(0));
    let prev = SelectObject(dc, HGDIOBJ(font.0 as _));
    let _ = SetBkMode(dc, TRANSPARENT);
    let _ = SetTextColor(dc, rgb(c));
    draw_label(
        dc,
        s,
        &mut r,
        align | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX | DT_END_ELLIPSIS,
    );
    SelectObject(dc, prev);
}
unsafe fn slot(h: HWND, id: usize) -> Option<RECT> {
    let mut r = RECT::default();
    GetWindowRect(GetDlgItem(h, id as i32).ok()?, &mut r).ok()?;
    let mut p = POINT::default();
    let _ = ClientToScreen(h, &mut p);
    let _ = OffsetRect(&mut r, -p.x, -p.y);
    Some(r)
}
unsafe fn is_notes(h: HWND) -> bool {
    GetDlgItem(h, EMPTY as i32).is_ok()
}
pub(super) fn field(id: usize) -> bool {
    matches!(
        id,
        BODY | FIND | LIST | TASK_TITLE | TASK_DATE | output::FROM | output::TO
    )
}

pub(super) unsafe fn backdrop(h: HWND, dc: HDC) -> LRESULT {
    let c = palette();
    let mut r = RECT::default();
    let _ = GetClientRect(h, &mut r);
    fill(dc, r, c.bg);
    let Some(head) = slot(h, HEADER) else {
        return LRESULT(1);
    };
    let px = |n: i32| (n * head.bottom + TOP / 2) / TOP;
    let hair = px(1).max(1);
    let notes = is_notes(h);
    if notes {
        fill(
            dc,
            rect(0, head.bottom, px(216), r.bottom - head.bottom),
            c.side,
        );
        fill(
            dc,
            rect(px(216), head.bottom, hair, r.bottom - head.bottom),
            c.line,
        );
    } else if let (Some(left), Some(right)) = (slot(h, LIST), slot(h, TASK_TITLE)) {
        // Use actual control bounds so the columns stay aligned at fractional DPI.
        let x = (left.right + right.left) / 2;
        fill(
            dc,
            rect(
                x,
                right.top - px(32),
                hair,
                left.bottom - right.top + px(32),
            ),
            c.line,
        );
    }
    fill(dc, rect(0, 0, r.right, head.bottom), c.surface);
    fill(dc, rect(0, head.bottom, r.right, hair), c.line);
    let focus = GetFocus();
    for id in [
        BODY,
        FIND,
        LIST,
        TASK_TITLE,
        TASK_DATE,
        output::FROM,
        output::TO,
    ] {
        if id == LIST && notes {
            continue;
        }
        let Ok(ctrl) = GetDlgItem(h, id as i32) else {
            continue;
        };
        // Use the child's style so hidden-window rendering also gets its frames.
        if GetWindowLongW(ctrl, GWL_STYLE) as u32 & WS_VISIBLE.0 == 0 {
            continue;
        }
        if let Some(mut area) = slot(h, id) {
            let pad = if id == BODY { px(8) } else { px(4) };
            let _ = InflateRect(&mut area, pad, pad);
            round(
                dc,
                area,
                px(12),
                if ctrl == focus { c.accent } else { c.line },
            );
            let _ = InflateRect(&mut area, -hair, -hair);
            round(dc, area, px(10), c.surface);
        }
    }
    LRESULT(1)
}
pub(super) unsafe fn colors(h: HWND, dc: HDC, id: usize) -> LRESULT {
    let c = palette();
    let bg = if matches!(id, LIST | HINT | EMPTY) && is_notes(h) {
        c.side
    } else if field(id) {
        c.surface
    } else {
        c.bg
    };
    let fg = if matches!(
        id,
        HELP | HINT | tasks::TIP | diary::INFO | output::LABEL | 140..=143
    ) {
        c.muted
    } else {
        c.ink
    };
    let _ = SetBkColor(dc, rgb(bg));
    let _ = SetTextColor(dc, rgb(fg));
    LRESULT(brush(dc, bg).0 as _)
}

unsafe fn header(di: &DRAWITEMSTRUCT) {
    let c = palette();
    let dc = di.hDC;
    let r = di.rcItem;
    let px = |n: i32| (n * r.bottom + TOP / 2) / TOP;
    fill(dc, r, c.surface);
    let hwnd = GetParent(di.hwndItem).unwrap_or_default();
    let icon = HICON(SendMessageW(hwnd, WM_GETICON, WPARAM(1), LPARAM(0)).0 as _);
    if !icon.is_invalid() {
        let _ = DrawIconEx(dc, px(16), px(9), icon, px(26), px(26), 0, None, DI_NORMAL);
    }
    round(dc, rect(px(38), px(28), px(6), px(6)), px(6), c.orange);
    text(
        dc,
        di.hwndItem,
        &string(di.hwndItem),
        rect(px(52), 0, r.right - px(62), r.bottom),
        c.ink,
        DT_LEFT,
    );
}

const HOT: PCWSTR = w!("Shanhe.Panel.Hot");
pub(super) unsafe fn track_button(m: &MSG) {
    use windows::Win32::UI::{
        Controls::WM_MOUSELEAVE,
        Input::KeyboardAndMouse::{TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT},
    };
    if !matches!(m.message, WM_MOUSEMOVE | WM_MOUSELEAVE) {
        return;
    }
    let c = m.hwnd;
    let id = GetDlgCtrlID(c) as usize;
    if !matches!(id,SAVE..=BIN|VIEW..=LIST_B|MIN|EXIT)
        && !diary::BUTTONS.contains(&id)
        && !output::BUTTONS.contains(&id)
        && !desk::ACTIONS.contains(&id)
    {
        return;
    }
    if m.message == WM_MOUSEMOVE {
        if !GetPropW(c, HOT).is_invalid() {
            return;
        }
        if TrackMouseEvent(&mut TRACKMOUSEEVENT {
            cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
            dwFlags: TME_LEAVE,
            hwndTrack: c,
            ..Default::default()
        })
        .is_err()
        {
            return;
        }
        let _ = SetPropW(c, HOT, HANDLE(1 as _));
    } else {
        let _ = RemovePropW(c, HOT);
    }
    let _ = InvalidateRect(c, None, false);
}

pub(super) unsafe fn draw(di: &DRAWITEMSTRUCT) -> LRESULT {
    let dc = di.hDC;
    let c = palette();
    let id = di.CtlID as usize;
    let s = string(di.hwndItem);
    let mut r = di.rcItem;
    let down = di.itemState.0 & 1 != 0;
    let disabled = di.itemState.0 & 4 != 0;
    let hot = !disabled && !GetPropW(di.hwndItem, HOT).is_invalid();
    let h = GetParent(di.hwndItem).unwrap_or_default();
    if id == HEADER {
        header(di);
        return LRESULT(1);
    }
    if id == EMPTY {
        fill(dc, r, c.side);
        let cx = r.right / 2;
        let cy = r.bottom / 2 - r.right / 9;
        let a = r.right / 27;
        for (x, y, k) in [(-6, -2, 3), (-3, -5, 3), (1, -5, 3), (4, -2, 3), (-3, 0, 7)] {
            round(
                dc,
                rect(cx + x * a, cy + y * a, k * a, k * a),
                k * a,
                c.line,
            );
        }
        r.top = cy + 9 * a;
        r.bottom = r.top + 6 * a;
        text(dc, di.hwndItem, &s, r, c.muted, DT_CENTER);
        return LRESULT(1);
    }
    if id == MIN || id == EXIT {
        fill(dc, r, c.surface);
        if down || hot {
            let mut hover = r;
            let d = (r.bottom / 11).max(1);
            let _ = InflateRect(&mut hover, -d, -d);
            round(
                dc,
                hover,
                r.bottom / 3,
                if down { c.pressed } else { c.hover },
            );
        }
        let x = r.right / 2;
        let y = r.bottom / 2;
        let d = (r.right / 7).max(3);
        let t = (r.right / 24).max(1);
        if id == MIN {
            fill(dc, rect(x - d, y, 2 * d, t), c.ink);
        } else {
            for sign in [-1, 1] {
                poly(
                    dc,
                    &[
                        POINT {
                            x: x - d,
                            y: y - sign * d,
                        },
                        POINT {
                            x: x - d + t,
                            y: y - sign * d,
                        },
                        POINT {
                            x: x + d + t,
                            y: y + sign * d,
                        },
                        POINT {
                            x: x + d,
                            y: y + sign * d,
                        },
                    ],
                    c.ink,
                );
            }
        }
        return LRESULT(1);
    }
    let notes = is_notes(h);
    let side = notes && matches!(id, NEW | BIN);
    let bg = if side { c.side } else { c.bg };
    let active = s.starts_with('✓');
    let primary = matches!(id, SAVE | NEW | desk::REPLY | desk::CONFIRM) || (id == SHARE && !notes);
    let caution = (id == REMOVE && s != "取消" && !s.contains("恢复")) || id == desk::IGNORE;
    let (face, fg, edge) = if disabled {
        (c.side, c.muted, c.line)
    } else if down {
        (c.pressed, c.ink, c.accent)
    } else if hot {
        (c.hover, c.ink, c.accent)
    } else if primary {
        (c.accent, c.on_accent, c.accent)
    } else if active {
        (c.selected, c.ink, c.accent)
    } else {
        (c.surface, c.ink, c.line)
    };
    let px = |v: i32| ((v * di.rcItem.bottom + 16) / 32).max(1);
    let inset = px(1);
    fill(dc, r, bg);
    round(dc, r, px(12), edge);
    let _ = InflateRect(&mut r, -inset, -inset);
    round(dc, r, px(10), face);
    if caution && !disabled {
        round(
            dc,
            rect(r.left + px(6), r.bottom / 2 - px(2), px(4), px(4)),
            px(4),
            c.orange,
        );
    }
    let _ = InflateRect(&mut r, -px(6), 0);
    // Retain the dropdown affordance even for a long task-list title.
    if let Some(name) = s.strip_suffix('▾') {
        let mut glyph = r;
        glyph.left = r.right - px(13);
        text(dc, di.hwndItem, "▾", glyph, fg, DT_RIGHT);
        r.right -= px(16);
        text(dc, di.hwndItem, name.trim_end(), r, fg, DT_CENTER);
    } else {
        text(dc, di.hwndItem, &s, r, fg, DT_CENTER);
    }
    if di.itemState.0 & 16 != 0 {
        let _ = InflateRect(&mut r, 0, -px(3));
        let _ = DrawFocusRect(dc, &r);
    }
    LRESULT(1)
}

pub(super) unsafe fn note_row(di: &DRAWITEMSTRUCT, line: &str) -> LRESULT {
    let c = palette();
    let dc = di.hDC;
    let mut r = di.rcItem;
    let px = |n: i32| n * (di.rcItem.bottom - di.rcItem.top) / 62;
    fill(dc, r, c.side);
    r.bottom -= px(5);
    let on = di.itemState.0 & 1 != 0;
    round(dc, r, px(12), if on { c.selected } else { c.surface });
    if on {
        round(
            dc,
            rect(r.left, r.top + px(10), px(3), px(37)),
            px(3),
            c.accent,
        );
    }
    let (stamp, label) = line.split_once("    ").unwrap_or(("", line));
    let left = r.left + px(11);
    let width = r.right - left - px(8);
    text(
        dc,
        di.hwndItem,
        label,
        rect(left, r.top + px(4), width, px(25)),
        c.ink,
        DT_LEFT,
    );
    text(
        dc,
        di.hwndItem,
        stamp,
        rect(left, r.top + px(28), width, px(23)),
        c.muted,
        DT_LEFT,
    );
    LRESULT(1)
}

pub(super) unsafe fn task_row(di: &DRAWITEMSTRUCT, line: &str) {
    let c = palette();
    let dc = di.hDC;
    let r = di.rcItem;
    let px = |n: i32| n * (r.bottom - r.top) / 48;
    let on = di.itemState.0 & 1 != 0;
    let mut values = line.splitn(4, '\t');
    let date = values.next().unwrap_or("");
    let list = values.next().unwrap_or("");
    let status = values.next().unwrap_or("");
    let name = values.next().unwrap_or("");
    let left = r.left + px(12);
    let width = r.right - left - px(9);
    if on {
        fill(dc, rect(r.left, r.top, px(3), r.bottom - r.top), c.accent);
    } else {
        fill(dc, rect(left, r.bottom - 1, width, 1), c.line);
    }
    text(
        dc,
        di.hwndItem,
        name,
        rect(left, r.top + px(1), width - px(103), px(23)),
        c.ink,
        DT_LEFT,
    );
    text(
        dc,
        di.hwndItem,
        list,
        rect(left, r.top + px(23), width - px(103), px(21)),
        c.muted,
        DT_LEFT,
    );
    if status == "已逾期" {
        round(
            dc,
            rect(r.right - px(61), r.top + px(31), px(5), px(5)),
            px(5),
            c.orange,
        );
    }
    let tone = c.ink;
    text(
        dc,
        di.hwndItem,
        date,
        rect(left, r.top + px(1), width, px(23)),
        tone,
        DT_RIGHT,
    );
    text(
        dc,
        di.hwndItem,
        status,
        rect(left, r.top + px(23), width, px(21)),
        tone,
        DT_RIGHT,
    );
}

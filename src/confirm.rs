//! Small Win32 modal dialogs. Use the native modal loop and preserve caller IDs.
use super::*;
use windows::Win32::UI::{
    Controls::{DRAWITEMSTRUCT, ODS_FOCUS, ODS_SELECTED},
    Input::KeyboardAndMouse::{GetFocus, SetFocus},
};

#[repr(C, align(4))]
struct Template {
    base: DLGTEMPLATE,
    // no menu, predefined dialog class, caption set in WM_INITDIALOG
    tail: [u16; 3],
}
fn template() -> Template {
    Template {
        base: DLGTEMPLATE {
            style: (WS_CAPTION | WS_SYSMENU | WS_POPUP).0 | DS_MODALFRAME as u32,
            cx: 200,
            cy: 100,
            ..Default::default()
        },
        tail: [0; 3],
    }
}
struct Dialog {
    message: PCWSTR,
    title: PCWSTR,
    choices: &'static [(MESSAGEBOX_RESULT, PCWSTR)],
    default: usize,
    font: HFONT,
    unit: f32,
    warning: bool,
}
fn choices(flags: MESSAGEBOX_STYLE) -> &'static [(MESSAGEBOX_RESULT, PCWSTR)] {
    const OK: &[(MESSAGEBOX_RESULT, PCWSTR)] = &[(IDOK, w!("确定"))];
    const YN: &[(MESSAGEBOX_RESULT, PCWSTR)] = &[(IDYES, w!("是")), (IDNO, w!("否"))];
    const OKC: &[(MESSAGEBOX_RESULT, PCWSTR)] = &[(IDOK, w!("确定")), (IDCANCEL, w!("取消"))];
    const YNC: &[(MESSAGEBOX_RESULT, PCWSTR)] =
        &[(IDYES, w!("是")), (IDNO, w!("否")), (IDCANCEL, w!("取消"))];
    match MESSAGEBOX_STYLE(flags.0 & 15) {
        MB_YESNO => YN,
        MB_YESNOCANCEL => YNC,
        MB_OKCANCEL => OKC,
        _ => OK,
    }
}
fn rgb(c: u32) -> COLORREF {
    COLORREF(c.swap_bytes() >> 8)
}
impl Drop for Dialog {
    fn drop(&mut self) {
        unsafe {
            if !self.font.is_invalid() {
                let _ = DeleteObject(self.font);
            }
        }
    }
}
impl Dialog {
    fn new(message: PCWSTR, title: PCWSTR, flags: MESSAGEBOX_STYLE) -> Self {
        let choices = choices(flags);
        Self {
            message,
            title,
            choices,
            default: (((flags.0 >> 8) & 3) as usize).min(choices.len() - 1),
            font: HFONT::default(),
            unit: 1.,
            warning: matches!(flags.0 & 0xf0, 16 | 48),
        }
    }
    fn px(&self, v: i32) -> i32 {
        (self.unit * v as f32).round() as i32
    }
    unsafe fn init(&mut self, h: HWND) -> Result<()> {
        let dpi = GetDpiForWindow(h).max(96);
        self.unit = dpi as f32 / 96.;
        let px = |x| self.px(x);
        self.font = CreateFontW(
            -px(14),
            0,
            0,
            0,
            400,
            0,
            0,
            0,
            1,
            0,
            0,
            5,
            0,
            w!("Microsoft YaHei UI"),
        );
        if self.font.is_invalid() {
            return Err(Error::from_win32());
        }
        let px = |x| self.px(x);
        skin::caption(h);
        SetWindowTextW(h, self.title)?;
        if self.warning {
            SendMessageW(
                h,
                WM_SETICON,
                WPARAM(0),
                LPARAM(LoadIconW(None, IDI_WARNING)?.0 as isize),
            );
        }
        let module = GetModuleHandleW(None)?;
        let mut work = RECT::default();
        SystemParametersInfoW(
            SPI_GETWORKAREA,
            0,
            Some((&mut work as *mut RECT).cast()),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )?;
        let width = px(424).min(work.right - work.left - px(40));
        let body = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("EDIT"),
            self.message,
            WS_CHILD
                | WS_VISIBLE
                | WS_VSCROLL
                | WINDOW_STYLE((ES_MULTILINE | ES_READONLY | ES_AUTOVSCROLL) as u32),
            px(21),
            px(18),
            width - px(42),
            px(150),
            h,
            HMENU(100 as _),
            module,
            None,
        )?;
        SendMessageW(body, WM_SETFONT, WPARAM(self.font.0 as usize), LPARAM(0));
        let lines = SendMessageW(
            body,
            windows::Win32::UI::Controls::EM_GETLINECOUNT,
            WPARAM(0),
            LPARAM(0),
        )
        .0 as i32;
        let dc = GetDC(body);
        if dc.is_invalid() {
            return Err(Error::from_win32());
        }
        let prev = SelectObject(dc, self.font);
        let mut m = TEXTMETRICW::default();
        let _ = GetTextMetricsW(dc, &mut m);
        SelectObject(dc, prev);
        ReleaseDC(body, dc);
        let desired = lines.max(1) * m.tmHeight.max(px(16)) + px(6);
        let height = desired
            .max(px(40))
            .min((work.bottom - work.top - px(180)).max(px(60)));
        let mut rc = RECT {
            right: width,
            bottom: height + px(92),
            ..Default::default()
        };
        AdjustWindowRectExForDpi(
            &mut rc,
            WINDOW_STYLE(template().base.style),
            false,
            WINDOW_EX_STYLE(0),
            dpi,
        )?;
        let (ww, hh) = (rc.right - rc.left, rc.bottom - rc.top);
        let mut anchor = work;
        if let Ok(parent) = GetWindow(h, GW_OWNER) {
            if IsWindowVisible(parent).as_bool() && !IsIconic(parent).as_bool() {
                let _ = GetWindowRect(parent, &mut anchor);
            }
        }
        let pos = |a: i32, b: i32, min: i32, max: i32, size: i32| {
            ((a + b - size) / 2).min(max - size).max(min)
        };
        SetWindowPos(
            h,
            None,
            pos(anchor.left, anchor.right, work.left, work.right, ww),
            pos(anchor.top, anchor.bottom, work.top, work.bottom, hh),
            ww,
            hh,
            SWP_NOZORDER | SWP_NOACTIVATE,
        )?;
        SetWindowPos(
            body,
            None,
            0,
            0,
            width - px(42),
            height,
            SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE,
        )?;
        if desired <= height {
            let _ = windows::Win32::UI::Controls::ShowScrollBar(body, SB_VERT, false);
        }
        for (i, (id, label)) in self.choices.iter().enumerate() {
            let button = CreateWindowExW(
                WINDOW_EX_STYLE(0),
                w!("BUTTON"),
                *label,
                WS_TABSTOP | WS_CHILD | WS_VISIBLE | WINDOW_STYLE(BS_OWNERDRAW as u32),
                width - px(12 + 90 * (self.choices.len() - i) as i32),
                height + px(44),
                px(82),
                px(31),
                h,
                HMENU(id.0 as _),
                module,
                None,
            )?;
            SendMessageW(button, WM_SETFONT, WPARAM(self.font.0 as usize), LPARAM(0));
        }
        let _ = SetFocus(GetDlgItem(h, self.choices[self.default].0 .0)?);
        Ok(())
    }
    unsafe fn draw(&self, di: &DRAWITEMSTRUCT) {
        let p = skin::palette();
        let dc = di.hDC;
        let mut r = di.rcItem;
        let Some((_, label)) = self.choices.iter().find(|(id, _)| id.0 == di.CtlID as i32) else {
            return;
        };
        let focus = di.itemState.0 & ODS_FOCUS.0 != 0;
        let (bg, fg) = if di.itemState.0 & ODS_SELECTED.0 != 0 {
            (p.pressed, p.ink)
        } else if focus {
            (p.accent, p.on_accent)
        } else {
            (p.selected, p.ink)
        };
        let pen = SelectObject(dc, GetStockObject(NULL_PEN));
        let brush = SelectObject(dc, GetStockObject(DC_BRUSH));
        SetDCBrushColor(dc, rgb(p.bg));
        FillRect(dc, &r, HBRUSH(GetStockObject(DC_BRUSH).0));
        SetDCBrushColor(dc, rgb(bg));
        let _ = RoundRect(
            dc,
            r.left,
            r.top,
            r.right,
            r.bottom,
            self.px(12),
            self.px(12),
        );
        SelectObject(dc, brush);
        SelectObject(dc, pen);
        let old = SelectObject(dc, self.font);
        SetBkMode(dc, TRANSPARENT);
        SetTextColor(dc, rgb(fg));

        crate::panels::draw_label(
            dc,
            &label.to_string().unwrap_or_default(),
            &mut r,
            DT_SINGLELINE | DT_CENTER | DT_VCENTER | DT_NOPREFIX,
        );
        SelectObject(dc, old);
    }
}
fn command(d: &Dialog, msg: u32, id: i32, keyboard: bool, focus: i32) -> i32 {
    if msg == WM_CLOSE {
        return IDCANCEL.0;
    }
    if id == IDOK.0 && keyboard {
        let (button, _) = d
            .choices
            .iter()
            .find(|(button, _)| button.0 == focus)
            .unwrap_or(&d.choices[d.default]);
        return button.0;
    }
    id
}
unsafe extern "system" fn proc(h: HWND, msg: u32, w: WPARAM, l: LPARAM) -> isize {
    if msg == WM_INITDIALOG {
        if (&mut *(l.0 as *mut Dialog)).init(h).is_err() {
            let _ = EndDialog(h, -1);
        } else {
            SetWindowLongPtrW(h, GWLP_USERDATA, l.0);
        }
        return 0;
    }
    let ptr = GetWindowLongPtrW(h, GWLP_USERDATA) as *const Dialog;
    if ptr.is_null() {
        return 0;
    }
    let d = &*ptr;
    match msg {
        WM_CTLCOLORDLG | WM_CTLCOLORSTATIC | WM_CTLCOLOREDIT => {
            let dc = HDC(w.0 as _);
            let p = skin::palette();
            SetBkColor(dc, rgb(p.bg));
            SetTextColor(dc, rgb(p.ink));
            SetDCBrushColor(dc, rgb(p.bg));
            GetStockObject(DC_BRUSH).0 as isize
        }
        WM_DRAWITEM if l.0 != 0 => {
            d.draw(&*(l.0 as *const DRAWITEMSTRUCT));
            1
        }
        WM_COMMAND | WM_CLOSE => {
            let id = command(
                d,
                msg,
                (w.0 & 65535) as i32,
                l.0 == 0,
                GetDlgCtrlID(GetFocus()),
            );
            if id == IDCANCEL.0 || d.choices.iter().any(|(v, _)| v.0 == id) {
                let _ = EndDialog(h, id as isize);
                1
            } else {
                0
            }
        }
        _ => 0,
    }
}

pub(crate) unsafe fn ask<T: Param<PCWSTR>, C: Param<PCWSTR>>(
    owner: HWND,
    message: T,
    title: C,
    flags: MESSAGEBOX_STYLE,
) -> MESSAGEBOX_RESULT {
    let m = message.param();
    let t = title.param();
    let mut d = Dialog::new(m.abi(), t.abi(), flags);
    let tpl = template();
    let n = DialogBoxIndirectParamW(
        GetModuleHandleW(None).unwrap_or_default(),
        &tpl.base,
        owner,
        Some(proc),
        LPARAM(&mut d as *mut _ as isize),
    );
    if n <= 0 {
        MessageBoxW(owner, d.message, d.title, flags)
    } else {
        MESSAGEBOX_RESULT(n as i32)
    }
}
#[test]
fn dialog_defaults_and_native_controls() -> anyhow::Result<()> {
    unsafe {
        for (style, default) in [
            (MB_OK, IDOK),
            (MB_OKCANCEL | MB_DEFBUTTON2, IDCANCEL),
            (MB_YESNO | MB_DEFBUTTON2, IDNO),
            (MB_YESNOCANCEL | MB_DEFBUTTON3, IDCANCEL),
        ] {
            let mut d = Dialog::new(
                w!("这条随笔有尚未保存的修改。\r\n是否放弃本次修改？"),
                w!("个人随笔"),
                style,
            );
            let tpl = template();
            let h = CreateDialogIndirectParamW(
                GetModuleHandleW(None)?,
                &tpl.base,
                None,
                Some(proc),
                LPARAM(&mut d as *mut _ as isize),
            )?;
            assert_eq!(d.choices[d.default].0, default);
            assert_eq!(command(&d, WM_COMMAND, IDOK.0, true, 100), default.0);
            assert_eq!(
                command(&d, WM_COMMAND, IDCANCEL.0, true, IDYES.0),
                IDCANCEL.0
            );
            assert_eq!(command(&d, WM_CLOSE, 0, true, IDYES.0), IDCANCEL.0);
            for (id, _) in d.choices {
                assert_eq!(command(&d, WM_COMMAND, IDOK.0, true, id.0), id.0);
                assert_eq!(command(&d, WM_COMMAND, id.0, false, default.0), id.0);
            }
            for (id, _) in d.choices {
                assert!(GetDlgItem(h, id.0).is_ok());
            }
            assert!(!IsWindowVisible(h).as_bool());
            if default == IDNO {
                if let Some(dir) = std::env::var_os("SHANHE_WECHAT_PROOF") {
                    crate::panels::capture(h, &PathBuf::from(dir).join("confirm.bmp"), false)?;
                }
            }
            DestroyWindow(h)?;
        }
    }
    Ok(())
}

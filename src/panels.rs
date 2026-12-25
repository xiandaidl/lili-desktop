//! On-demand Win32 tools. Keep state in the main loop, not in reentrant WndProc calls.
use anyhow::{ensure, Result};
use shanhe_archive::{
    notes::{Note, Notebook, Summary},
    Archive, Origin,
};
use std::path::{Path, PathBuf};
mod desk;
mod diary;
pub(crate) mod output;
mod screen;
mod tasks;
mod theme;
use tasks::{TaskPanel, TASK_DATE, TASK_TITLE};
#[cfg(test)]
mod tests;
#[cfg(test)]
pub(crate) unsafe fn with_unsaved_note(check: impl FnOnce(&mut Panels)) -> Result<()> {
    tests::register_test_panels()?;
    struct Owner(HWND);
    impl Drop for Owner {
        fn drop(&mut self) {
            unsafe {
                let _ = DestroyWindow(self.0);
            }
        }
    }
    let owner = Owner(CreateWindowExW(
        WINDOW_EX_STYLE(0),
        w!("STATIC"),
        None,
        WS_POPUP,
        0,
        0,
        640,
        480,
        None,
        None,
        GetModuleHandleW(None)?,
        None,
    )?);
    let mut tools = Panels::default();
    // Use the real hidden editor, with SQLite's private in-memory database.
    let pane = Pane::build(owner.0, Some(Path::new(":memory:")), false)?;
    let edit = pane.ctrl(BODY);
    let draft = "虚构草稿：核对第二页的图例";
    pane.set(BODY, draft)?;
    tools.tools[1] = Some(pane);
    check(&mut tools);
    let pane = tools.tools[1].as_ref().expect("island closed the editor");
    assert!(!IsWindowVisible(pane.h).as_bool());
    assert_eq!(pane.ctrl(BODY), edit);
    assert_eq!(string(edit), draft);
    assert_ne!(pane.note.body, draft);
    Ok(())
}
#[cfg(test)]
thread_local! {static TEST_SCALE: std::cell::Cell<Option<f32>>=const{std::cell::Cell::new(None)};}
use desk::Desk;
use windows::{
    core::{w, HSTRING, PCWSTR},
    Win32::{
        Foundation::*,
        Graphics::Gdi::*,
        System::LibraryLoader::GetModuleHandleW,
        UI::{
            Controls::{DRAWITEMSTRUCT, EM_SETLIMITTEXT, EM_SETMARGINS, EM_SETREADONLY, EM_SETSEL},
            HiDpi::GetDpiForWindow,
            Input::KeyboardAndMouse::{GetKeyState, SetFocus, VK_CONTROL},
            WindowsAndMessaging::*,
        },
    },
};

const CLASS: PCWSTR = w!("Shanhe.BookTool.v03");
const ACTION: u32 = WM_APP + 42;
const CLOSE: u32 = WM_APP + 43;
const REFLOW: u32 = WM_APP + 145;
const AUTO: usize = 35;
const FILTER: usize = 36;
const FIND: usize = 101;
const BODY: usize = 102;
const LIST: usize = 103;
const SAVE: usize = 104;
const PIN: usize = 105;
const SHARE: usize = 106;
const REMOVE: usize = 107;
const NEW: usize = 108;
const BIN: usize = 109;
const STATUS: usize = 110;
const HEADER: usize = 111;
const HELP: usize = 112;
const HINT: usize = 113;
const VIEW: usize = 120;
const LIST_A: usize = 126;
const LIST_B: usize = 127;
const JOURNAL_VIEWS: [(&str, Origin); 5] = [
    ("全部", Origin::All),
    ("收到的消息", Origin::Received),
    ("本人发言", Origin::Mine),
    ("工作台回复", Origin::Sent),
    ("回复失败", Origin::Failed),
];
const PAGE: u32 = 20;
const VIEWS: [&str; 6] = [
    "全部未完成",
    "已逾期",
    "今天",
    "未来七天",
    "无截止日期",
    "已完成",
];

fn rgb(x: u32) -> COLORREF {
    COLORREF(x.swap_bytes() >> 8)
}
unsafe fn string(h: HWND) -> String {
    let mut buf = vec![0; GetWindowTextLengthW(h).max(0) as usize + 1];
    let n = GetWindowTextW(h, &mut buf) as usize;
    String::from_utf16_lossy(&buf[..n])
}
// USER32 can inspect the first UTF-16 unit even for a zero character count.
// An empty Vec<u16> may point at 0x2. Never pass that pointer to DrawTextW.
pub(crate) unsafe fn draw_label(dc: HDC, text: &str, rect: &mut RECT, flags: DRAW_TEXT_FORMAT) {
    if text.is_empty() {
        return;
    }
    let mut units: Vec<u16> = text.encode_utf16().chain([0]).collect();
    let len = units.len() - 1;
    DrawTextW(dc, &mut units[..len], rect, flags);
}
unsafe fn brush(dc: HDC, c: u32) -> HBRUSH {
    let _ = SetDCBrushColor(dc, rgb(c));
    HBRUSH(GetStockObject(DC_BRUSH).0)
}
unsafe extern "system" fn proc(h: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    match msg {
        WM_NCHITTEST => {
            let mut p = POINT {
                x: l.0 as i16 as i32,
                y: (l.0 >> 16) as i16 as i32,
            };
            let _ = ScreenToClient(h, &mut p);
            if GetDlgItem(h, HEADER as i32).ok().is_some_and(|c| {
                let mut area = RECT::default();
                GetClientRect(c, &mut area).is_ok() && PtInRect(&area, p).as_bool()
            }) {
                return LRESULT(HTCAPTION as isize);
            }
            DefWindowProcW(h, msg, w, l)
        }
        WM_CLOSE => {
            let _ = PostMessageW(h, CLOSE, WPARAM(0), LPARAM(0));
            LRESULT(0)
        }
        REFLOW => {
            if let Ok(body) = GetDlgItem(h, BODY as i32) {
                theme::scroll_if_needed(body);
            }
            LRESULT(0)
        }
        WM_COMMAND => {
            let id = w.0 & 65535;
            let code = (w.0 >> 16) as u32;
            if theme::field(id)
                && matches!(
                    code,
                    EN_SETFOCUS | EN_KILLFOCUS | LBN_SETFOCUS | LBN_KILLFOCUS
                )
            {
                // Frames live on the parent, while native edits keep IME and selection.
                let _ = InvalidateRect(h, None, true);
            }
            if id == BODY && code == EN_CHANGE {
                let _ = PostMessageW(h, REFLOW, WPARAM(0), LPARAM(0));
                if GetDlgItem(h, desk::REPLY as i32).is_ok() {
                    let _ = PostMessageW(h, ACTION, WPARAM(desk::COUNT), LPARAM(0));
                }
            }
            if id == theme::EXIT && code == 0 {
                let _ = PostMessageW(h, WM_CLOSE, WPARAM(0), LPARAM(0));
            } else if id == theme::MIN && code == 0 {
                let _ = ShowWindow(h, SW_MINIMIZE);
            } else if id == BODY
                && code == EN_CHANGE
                && GetDlgItem(h, TASK_TITLE as i32).is_err()
                && GetDlgItem(h, SAVE as i32).is_ok()
            {
                SetTimer(h, AUTO, 550, None);
            } else if id == FIND && code == EN_CHANGE {
                SetTimer(h, FILTER, 140, None);
            } else if matches!(id, output::FROM | output::TO) && code == EN_CHANGE {
                let _ = PostMessageW(h, ACTION, WPARAM(output::DATE_CHANGED), LPARAM(0));
            } else if (id == LIST && code == LBN_SELCHANGE)
                || (((SAVE..=BIN).contains(&id)
                    || (VIEW..=LIST_B).contains(&id)
                    || diary::BUTTONS.contains(&id)
                    || output::BUTTONS.contains(&id)
                    || id == output::FILTER_DATES
                    || desk::ACTIONS.contains(&id))
                    && code == 0)
            {
                let _ = PostMessageW(h, ACTION, WPARAM(id), LPARAM(0));
            }
            LRESULT(0)
        }
        WM_ERASEBKGND => theme::backdrop(h, HDC(w.0 as _)),
        WM_CTLCOLORSTATIC | WM_CTLCOLOREDIT | WM_CTLCOLORLISTBOX => {
            theme::colors(h, HDC(w.0 as _), GetDlgCtrlID(HWND(l.0 as _)) as usize)
        }
        WM_DRAWITEM if l.0 != 0 => {
            let di = &*(l.0 as *const DRAWITEMSTRUCT);
            if di.CtlID as usize == LIST {
                tasks::draw_row(di)
            } else {
                theme::draw(di)
            }
        }
        _ => DefWindowProcW(h, msg, w, l),
    }
}
struct Pane {
    h: HWND,
    fonts: [HFONT; 3],
    icon: HICON,
    book: Option<Notebook>,
    desk: Option<Desk>,
    journal: Option<Archive>,
    diary: Option<diary::Feed>,
    output: Option<output::Job>,
    dates: output::DateFilter,
    isolated_journal: bool,
    tasks: Option<TaskPanel>,
    view: usize,
    offset: u32,
    more: bool,
    note: Note,
    rows: Vec<Summary>,
    trash: bool,
}
impl Drop for Pane {
    fn drop(&mut self) {
        unsafe {
            let _ = DestroyWindow(self.h);
            if !self.icon.is_invalid() {
                let _ = DestroyIcon(self.icon);
            }
            for f in self.fonts {
                let _ = DeleteObject(f);
            }
        }
    }
}
impl Pane {
    unsafe fn ctrl(&self, id: usize) -> HWND {
        GetDlgItem(self.h, id as i32).unwrap_or_default()
    }
    unsafe fn set(&self, id: usize, s: &str) -> Result<()> {
        let h = self.ctrl(id);
        SetWindowTextW(h, &HSTRING::from(s))?;
        if id == BODY {
            theme::scroll_if_needed(h);
        }
        let _ = InvalidateRect(h, None, true);
        Ok(())
    }
    unsafe fn send(&self, id: usize, m: u32, w: usize, l: isize) -> isize {
        SendMessageW(self.ctrl(id), m, WPARAM(w), LPARAM(l)).0
    }
    unsafe fn build(owner: HWND, path: Option<&Path>, tasks: bool) -> Result<Self> {
        Self::build_kind(owner, path, tasks, None)
    }
    unsafe fn build_kind(
        owner: HWND,
        path: Option<&Path>,
        tasks: bool,
        desk: Option<bool>,
    ) -> Result<Self> {
        Self::build_with_journal(owner, path, tasks, desk, None)
    }
    unsafe fn build_with_journal(
        owner: HWND,
        path: Option<&Path>,
        tasks: bool,
        desk: Option<bool>,
        archive_path: Option<&Path>,
    ) -> Result<Self> {
        let preview = !crate::PRODUCTION && !cfg!(test) && archive_path.is_none();
        Self::build_window(owner, path, tasks, desk, archive_path, preview)
    }
    unsafe fn build_window(
        owner: HWND,
        path: Option<&Path>,
        tasks: bool,
        desk: Option<bool>,
        archive_path: Option<&Path>,
        preview: bool,
    ) -> Result<Self> {
        let notes = !tasks && path.is_some();
        let module = GetModuleHandleW(None)?;
        let style = WS_POPUP | WS_SYSMENU | WS_MINIMIZEBOX | WS_CLIPCHILDREN;
        let (width, height) = if desk.is_some() {
            (624, 526)
        } else if tasks {
            (792, 502)
        } else if notes {
            (696, 434)
        } else {
            (790, 634)
        };
        let mut work = RECT::default();
        SystemParametersInfoW(
            SPI_GETWORKAREA,
            0,
            Some((&mut work as *mut RECT).cast()),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )?;
        let scale = (GetDpiForWindow(owner) as f32 / 96.)
            .min((work.right - work.left - 30) as f32 / width as f32)
            .min((work.bottom - work.top - 36) as f32 / height as f32);
        #[cfg(test)]
        let scale = TEST_SCALE.with(|v| v.take()).unwrap_or(scale);
        let px = |v: i32| (v as f32 * scale).round() as i32;
        let mut rc = RECT {
            left: 0,
            top: 0,
            right: px(width),
            bottom: px(height),
        };
        windows::Win32::UI::HiDpi::AdjustWindowRectExForDpi(
            &mut rc,
            style,
            false,
            WINDOW_EX_STYLE(0),
            GetDpiForWindow(owner),
        )?;
        let local_desk = desk == Some(true) && (crate::PRODUCTION || archive_path.is_some());
        let title = if local_desk {
            w!("钉钉审批台  ·  狸狸通讯社")
        } else if desk.is_some() {
            w!("钉钉工作台  ·  狸狸通讯社")
        } else if tasks {
            w!("Google Tasks  ·  狸狸通讯社")
        } else if notes {
            w!("个人随笔  ·  狸狸通讯社")
        } else {
            w!("工作日记  ·  狸狸通讯社")
        };
        let w = rc.right - rc.left;
        let ht = rc.bottom - rc.top;
        let h = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            CLASS,
            title,
            style,
            if tasks {
                work.right - w - px(18)
            } else {
                (work.left + work.right - w) / 2
            },
            (work.top + work.bottom - ht) / 2,
            w,
            ht,
            owner,
            None,
            module,
            None,
        )?;
        let icon = CreateIconFromResourceEx(
            include_bytes!("../美术资源/小狸/灵动岛-v02/交付/PNG-48/idle.png"),
            true,
            0x30000,
            px(26),
            px(26),
            LR_DEFAULTCOLOR,
        )
        .unwrap_or_default();
        if !icon.is_invalid() {
            SendMessageW(h, WM_SETICON, WPARAM(1), LPARAM(icon.0 as _));
        }
        let rad = px(20);
        let region = CreateRoundRectRgn(0, 0, w + 1, ht + 1, rad, rad);
        if !region.is_invalid() && SetWindowRgn(h, region, false) == 0 {
            let _ = DeleteObject(region);
        }
        let fonts = [(14, 400), (16, 600), (13, 400)].map(|(sz, weight)| {
            CreateFontW(
                -px(sz),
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
        });
        let mut p = Self {
            h,
            fonts,
            icon,
            book: None,
            desk: desk.map(|live| Desk::new(live, archive_path)),
            journal: None,
            diary: None,
            output: None,
            dates: output::DateFilter::default(),
            isolated_journal: archive_path.is_some(),
            tasks: None,
            view: 0,
            offset: 0,
            more: false,
            note: Note::default(),
            rows: Vec::new(),
            trash: false,
        };
        let add = |id: usize,
                   class: PCWSTR,
                   s: &str,
                   extra: u32,
                   x: i32,
                   y: i32,
                   w: i32,
                   hh: i32,
                   font: usize|
         -> Result<()> {
            let tab = if matches!(
                id,
                HEADER | STATUS | HINT | HELP | diary::INFO | output::LABEL | 140
                    ..=144 | theme::MIN | theme::EXIT | theme::EMPTY
            ) {
                0
            } else {
                WS_TABSTOP.0
            };
            // SS_NOPREFIX keeps literal ampersands. Single-line captions
            // ellipsize instead of wrapping into the next control.
            let extra = if matches!(
                id,
                STATUS | HINT | HELP | diary::INFO | output::LABEL | 140..=144
            ) {
                if id == tasks::TIP || (id == HINT && desk.is_some()) {
                    0x80
                } else {
                    0x80 | 0x4000 | 0x200
                }
            } else {
                extra
            };
            let c = CreateWindowExW(
                WINDOW_EX_STYLE(0),
                class,
                &HSTRING::from(s),
                WS_CHILD | WS_VISIBLE | WINDOW_STYLE(extra | tab),
                px(x),
                px(y),
                px(w),
                px(hh),
                h,
                HMENU(id as _),
                module,
                None,
            )?;
            SendMessageW(c, WM_SETFONT, WPARAM(fonts[font].0 as _), LPARAM(1));
            if matches!(id, BODY | LIST) {
                crate::skin::scroll_theme(c);
            }
            if matches!(
                id,
                FIND | BODY | TASK_TITLE | TASK_DATE | output::FROM | output::TO
            ) {
                let margin = px(10) as isize;
                SendMessageW(c, EM_SETMARGINS, WPARAM(3), LPARAM(margin | (margin << 16)));
            }
            match id {
                TASK_DATE => crate::date_picker::bind(c, crate::date_picker::Kind::Optional)?,
                output::FROM | output::TO => {
                    crate::date_picker::bind(c, crate::date_picker::Kind::Required)?;
                }
                _ => {}
            }
            Ok(())
        };
        let button = |id, s, x, y, w| add(id, w!("BUTTON"), s, BS_OWNERDRAW as u32, x, y, w, 32, 2);
        let heading = if local_desk {
            "钉钉审批台"
        } else if desk.is_some() {
            "钉钉工作台"
        } else if tasks {
            "Google Tasks"
        } else if notes {
            "个人随笔"
        } else {
            "工作日记"
        };
        add(
            HEADER,
            w!("STATIC"),
            heading,
            0x0d,
            0,
            0,
            width - 88,
            theme::TOP,
            1,
        )?;
        add(
            theme::MIN,
            w!("BUTTON"),
            "最小化",
            BS_OWNERDRAW as u32,
            width - 88,
            6,
            39,
            32,
            2,
        )?;
        add(
            theme::EXIT,
            w!("BUTTON"),
            "关闭",
            BS_OWNERDRAW as u32,
            width - 49,
            6,
            39,
            32,
            2,
        )?;
        let edit = (ES_MULTILINE | ES_AUTOVSCROLL | ES_WANTRETURN) as u32 | WS_VSCROLL.0;
        if let Some(live) = desk {
            add(STATUS, w!("STATIC"), "", 0, 388, 57, 212, 24, 2)?;
            add(
                HELP,
                w!("STATIC"),
                if live {
                    "钉钉审批台   ·   正在读取"
                } else {
                    "离线示例    /    只读    ·    不发送或更改消息"
                },
                0,
                27,
                57,
                358,
                24,
                2,
            )?;
            button(VIEW, "摘要", 26, 91, 103)?;
            button(VIEW + 1, "消息原文", 138, 91, 112)?;
            button(VIEW + 2, "回复草稿", 259, 91, 111)?;
            button(LIST_A, "上一张", 398, 91, 96)?;
            button(LIST_B, "下一张", 503, 91, 95)?;
            add(
                BODY,
                w!("EDIT"),
                "",
                edit | ES_READONLY as u32,
                26,
                143,
                572,
                if local_desk { 230 } else { 270 },
                0,
            )?;
            add(HINT, w!("STATIC"), "", 0, 27, 430, 570, 38, 2)?;
            button(
                VIEW + 3,
                if local_desk {
                    "同步刷新"
                } else {
                    "刷新列表"
                },
                26,
                470,
                101,
            )?;
            button(VIEW + 4, "复制内容", 135, 470, 101)?;
            if local_desk {
                button(desk::CATEGORY, "纠正分类", 26, 390, 130)?;
                button(desk::LOW, "勾选低优", 166, 390, 136)?;
                button(desk::BATCH, "复核忽略  0 / 8", 312, 390, 162)?;
                button(desk::CLEAR, "取消勾选", 484, 390, 114)?;
                button(desk::IGNORE, "忽略", 268, 470, 86)?;
                button(desk::TODO, "转待办", 363, 470, 108)?;
                button(desk::REPLY, "回复", 480, 470, 118)?;
                button(desk::CONFIRM, "确认提交", 26, 470, 150)?;
                button(desk::CANCEL, "返回修改", 194, 470, 124)?;
            }
            add(
                desk::ADDRESS,
                w!("EDIT"),
                "",
                (ES_READONLY | ES_MULTILINE) as u32,
                0,
                0,
                0,
                0,
                2,
            )?;
            let _ = ShowWindow(p.ctrl(desk::ADDRESS), SW_HIDE);
            p.desk_act(VIEW + 3)?;
        } else if tasks {
            p.tasks = Some(TaskPanel::new(
                path.ok_or_else(|| anyhow::anyhow!("缺少任务库路径"))?,
            )?);
            add(STATUS, w!("STATIC"), "", 0, 24, 60, 190, 23, 2)?;
            add(
                HELP,
                w!("STATIC"),
                if p.tasks.as_ref().is_some_and(|t| t.readonly) {
                    "正式只读   /   等待同步"
                } else if p.tasks.as_ref().is_some_and(|t| t.production_rw) {
                    "Google Tasks   /   保存后将提交到 Google"
                } else {
                    "离线预览    /    示例清单    ·    修改仅保存在本机，不上传"
                },
                0,
                219,
                60,
                550,
                24,
                2,
            )?;
            button(LIST_A, "选择清单", 24, 94, 192)?;
            button(LIST_B, "本地队列", 224, 94, 176)?;
            for (i, label) in VIEWS.iter().enumerate() {
                button(
                    VIEW + i,
                    label,
                    24 + 128 * (i % 3) as i32,
                    138 + 40 * (i / 3) as i32,
                    120,
                )?;
            }
            add(HINT, w!("STATIC"), "搜索", 0, 25, 228, 40, 25, 2)?;
            let field = (ES_MULTILINE | ES_AUTOHSCROLL) as u32;
            add(FIND, w!("EDIT"), "", field, 77, 228, 318, 25, 0)?;
            add(
                LIST,
                w!("LISTBOX"),
                "",
                WS_VSCROLL.0
                    | (LBS_NOTIFY | LBS_NOINTEGRALHEIGHT | LBS_OWNERDRAWFIXED | LBS_HASSTRINGS)
                        as u32,
                29,
                278,
                366,
                194,
                0,
            )?;
            p.send(LIST, LB_SETITEMHEIGHT, 0, px(48) as isize);
            add(140, w!("STATIC"), "任务标题", 0, 432, 95, 120, 24, 2)?;
            add(TASK_TITLE, w!("EDIT"), "", field, 437, 126, 326, 26, 0)?;
            add(141, w!("STATIC"), "所属清单", 0, 432, 170, 110, 24, 2)?;
            button(BIN, "选择目标", 432, 199, 171)?;
            add(142, w!("STATIC"), "截止日期", 0, 619, 170, 135, 24, 2)?;
            add(TASK_DATE, w!("EDIT"), "", field, 624, 202, 139, 26, 0)?;
            add(143, w!("STATIC"), "备注", 0, 432, 247, 80, 22, 2)?;
            add(BODY, w!("EDIT"), "", edit, 441, 283, 318, 79, 0)?;
            add(tasks::TIP, w!("STATIC"), "", 0, 432, 383, 338, 46, 2)?;
            button(NEW, "新建", 432, 443, 68)?;
            button(PIN, "编辑", 507, 443, 65)?;
            button(SHARE, "标为完成", 579, 443, 112)?;
            button(REMOVE, "删除", 698, 443, 70)?;
            button(SAVE, "保存", 579, 443, 112)?;
            p.refresh()?;
        } else if let Some(file) = path {
            p.book = Some(Notebook::open(file)?);
            button(NEW, "＋  新建随笔", 18, 66, 180)?;
            add(HINT, w!("STATIC"), "搜索", 0, 18, 117, 39, 22, 2)?;
            add(
                FIND,
                w!("EDIT"),
                "",
                ES_AUTOHSCROLL as u32,
                63,
                117,
                130,
                24,
                0,
            )?;
            add(
                LIST,
                w!("LISTBOX"),
                "",
                WS_VSCROLL.0
                    | (LBS_NOTIFY | LBS_NOINTEGRALHEIGHT | LBS_OWNERDRAWFIXED | LBS_HASSTRINGS)
                        as u32,
                18,
                164,
                180,
                198,
                2,
            )?;
            p.send(LIST, LB_SETITEMHEIGHT, 0, px(62) as isize);
            add(theme::EMPTY, w!("STATIC"), "", 0x0d, 18, 164, 180, 198, 2)?;
            button(BIN, "回收站", 18, 379, 180)?;
            button(PIN, "置顶", 241, 66, 89)?;
            button(SHARE, "纳入总结", 339, 66, 115)?;
            button(REMOVE, "移至回收站", 557, 66, 114)?;
            add(BODY, w!("EDIT"), "", edit, 250, 125, 412, 221, 0)?;
            p.send(BODY, EM_SETLIMITTEXT, 0, 0);
            add(STATUS, w!("STATIC"), "", 0, 241, 368, 297, 22, 2)?;
            add(
                HELP,
                w!("STATIC"),
                "草稿自动保留  ·  Ctrl+F 搜索",
                0,
                241,
                392,
                297,
                23,
                2,
            )?;
            button(SAVE, "保存   Ctrl+S", 541, 376, 130)?;
            p.refresh()?;
            if let Some(row) = p
                .rows
                .iter()
                .filter(|r| r.draft)
                .max_by_key(|r| (r.timestamp, r.id))
            {
                let n = p.book.as_ref().unwrap().load(row.id)?;
                p.load(n)?;
                p.refresh()?;
            }
            p.labels()?;
        } else {
            let live = crate::PRODUCTION
                && !cfg!(test)
                && archive_path.is_some_and(|db| {
                    db.file_name() == Some(crate::isolation::PROD_ARCHIVE_FILE.as_ref())
                });
            let caption = if live || preview {
                p.diary = Some(diary::Feed::new(archive_path.map(Path::to_owned)));
                if live {
                    "工作日记   ·   本机只读".to_owned()
                } else {
                    "三源工作日记   ·   离线示例，均为虚构数据".to_owned()
                }
            } else {
                let (archive, caption) = if let Some(db) = archive_path {
                    (
                        Archive::reader(db)?,
                        String::from(
                            if db.file_name() == Some(crate::isolation::PROD_ARCHIVE_FILE.as_ref())
                            {
                                "钉钉日记   ·   正式只读   /   等待同步"
                            } else {
                                "隔离联调    /    只读    ·    等待同步"
                            },
                        ),
                    )
                } else {
                    let (demo, stamp) = shanhe_archive::demo::wire_journal()?;
                    (
                        demo,
                        format!(
                            "钉钉沟通记录    /    {}    ·    离线示例，均为虚构数据",
                            stamp.get(..10).unwrap_or("")
                        ),
                    )
                };
                p.journal = Some(archive);
                caption
            };
            add(HELP, w!("STATIC"), &caption, 0, 29, 55, 733, 24, 2)?;
            add(HINT, w!("STATIC"), "搜索", 0, 30, 92, 46, 28, 0)?;
            add(
                FIND,
                w!("EDIT"),
                "",
                ES_AUTOHSCROLL as u32,
                88,
                92,
                if p.diary.is_some() { 358 } else { 488 },
                30,
                0,
            )?;
            add(STATUS, w!("STATIC"), "", 0, 600, 92, 169, 28, 2)?;
            for (index, (name, _)) in JOURNAL_VIEWS.iter().enumerate() {
                button(VIEW + index, name, 28 + 148 * index as i32, 139, 140)?;
            }
            let extra = if p.diary.is_some() {
                button(output::FILTER_DATES, "按日期筛选", 462, 91, 114)?;
                for (column, i) in [0, 1, 2, 4, 3].into_iter().enumerate() {
                    button(
                        diary::FIRST + i,
                        diary::LABELS[i],
                        28 + column as i32 * 148,
                        181,
                        140,
                    )?;
                }
                add(diary::INFO, w!("STATIC"), "", 0, 28, 576, 526, 28, 2)?;
                let day = output::today()?;
                add(
                    output::LABEL,
                    w!("STATIC"),
                    "日期范围",
                    0,
                    29,
                    231,
                    72,
                    26,
                    2,
                )?;
                for (id, x) in [(output::FROM, 110), (output::TO, 265)] {
                    add(
                        id,
                        w!("EDIT"),
                        &day,
                        ES_AUTOHSCROLL as u32,
                        x,
                        232,
                        139,
                        24,
                        2,
                    )?;
                    p.send(id, EM_SETLIMITTEXT, 10, 0);
                }
                button(output::EXPORT, "导出文件", 421, 228, 107)?;
                button(output::SUMMARY, "工作总结", 538, 228, 108)?;
                button(output::OPEN, "打开目录", 656, 228, 106)?;
                90
            } else {
                0
            };
            button(LIST_A, "上一页", 563, 576, 94)?;
            button(LIST_B, "下一页", 667, 576, 94)?;
            add(
                BODY,
                w!("EDIT"),
                "",
                edit | ES_READONLY as u32,
                28,
                189 + extra,
                734,
                370 - extra,
                0,
            )?;
            p.refresh()?;
        }
        theme::scroll_if_needed(p.ctrl(BODY));
        Ok(p)
    }
    unsafe fn refresh(&mut self) -> Result<()> {
        let query = string(self.ctrl(FIND));
        if self.tasks.is_some() {
            return self.task_refresh(&query);
        }
        if self.diary.is_some() {
            return self.refresh_dates(query.trim());
        }
        if let Some(j) = &self.journal {
            let mut rows = j.filtered_timeline(
                "",
                query.trim(),
                JOURNAL_VIEWS[self.view].1,
                PAGE + 1,
                self.offset,
            )?;
            self.more = rows.len() > PAGE as usize;
            rows.truncate(PAGE as usize);
            for (i, (name, _)) in JOURNAL_VIEWS.iter().enumerate() {
                self.set(
                    VIEW + i,
                    &format!("{}{name}", if i == self.view { "✓ " } else { "" }),
                )?;
            }
            let _ = windows::Win32::UI::Input::KeyboardAndMouse::EnableWindow(
                self.ctrl(LIST_A),
                self.offset > 0,
            );
            let _ = windows::Win32::UI::Input::KeyboardAndMouse::EnableWindow(
                self.ctrl(LIST_B),
                self.more,
            );
            let mut content = String::new();
            for e in &rows {
                let who = match e.origin.as_str() {
                    "self_direct" => format!("我 → {}    ·    直接发送", e.conversation),
                    "self_refetched_card_unlinked" => {
                        format!("我 → {}    ·    回抓记录，关联待确认", e.conversation)
                    }
                    "reply_sent" => format!("我 → {}    ·    工作台回复", e.person),
                    "reply_failed" => format!("回复失败    ·    {}", e.person),
                    "reply_unconfirmed" => format!("发送结果待确认    ·    {}", e.person),
                    "other_user" if e.person == e.conversation => format!("{} → 我", e.person),
                    _ => format!("{}    ·    {}", e.person, e.conversation),
                };
                let body = crate::modules::display_text(&crate::ding_links::clean(&e.content));
                content.push_str(&format!(
                    "{}     {who}\r\n{body}\r\n\r\n",
                    if self.isolated_journal {
                        e.at.get(..19).unwrap_or(&e.at).replace('T', " ")
                    } else {
                        e.at.get(11..19).unwrap_or(&e.at).to_owned()
                    }
                ));
            }
            let waiting = self.isolated_journal && j.committed()?.is_none();
            let status = if waiting {
                "等待首轮同步".to_owned()
            } else if self.offset == 0 && !self.more {
                format!("共 {} 条记录", rows.len())
            } else {
                format!("第 {} 页 · {} 条", self.offset / PAGE + 1, rows.len())
            };
            self.set(STATUS, &status)?;
            let text = if waiting {
                "首轮快照核对完成后，将在这里显示工作日记。"
            } else if rows.is_empty() {
                "没有匹配的记录"
            } else {
                &content
            };
            // An empty poll must not reset a reader's selection or scroll position.
            if self.isolated_journal && string(self.ctrl(BODY)) == text {
                return Ok(());
            }
            self.set(BODY, text)?;
            self.send(BODY, EM_SETSEL, 0, 0);
            self.send(BODY, windows::Win32::UI::Controls::EM_SCROLLCARET, 0, 0);
        }
        if let Some(book) = &self.book {
            self.rows = book.list(query.trim(), self.trash)?;
            let empty = self.rows.is_empty();
            self.set(
                theme::EMPTY,
                if !query.trim().is_empty() {
                    "没有匹配的随笔"
                } else if self.trash {
                    "回收站是空的"
                } else {
                    "还没有随笔"
                },
            )?;
            let _ = ShowWindow(self.ctrl(LIST), if empty { SW_HIDE } else { SW_SHOWNA });
            let _ = ShowWindow(
                self.ctrl(theme::EMPTY),
                if empty { SW_SHOWNA } else { SW_HIDE },
            );

            self.send(LIST, LB_RESETCONTENT, 0, 0);
            for (i, r) in self.rows.iter().enumerate() {
                let label = HSTRING::from(format!("{}    {}", local_stamp(r.timestamp)?, r.label));
                ensure!(
                    self.send(LIST, LB_ADDSTRING, 0, label.as_ptr() as _) >= 0,
                    "无法载入随笔列表"
                );
                if self.note.id == r.id {
                    self.send(LIST, LB_SETCURSEL, i, 0);
                }
            }
        }
        Ok(())
    }
    unsafe fn labels(&self) -> Result<()> {
        let n = &self.note;
        self.set(PIN, if n.pinned { "✓ 置顶" } else { "置顶" })?;
        self.set(
            SHARE,
            if n.include {
                "✓ 纳入总结"
            } else {
                "纳入总结"
            },
        )?;
        self.set(
            BIN,
            if self.trash {
                "返回随笔"
            } else {
                "回收站"
            },
        )?;
        self.set(
            REMOVE,
            if self.trash {
                "恢复随笔"
            } else {
                "移至回收站"
            },
        )?;
        self.set(
            STATUS,
            if self.trash {
                "回收站中的随笔保留 30 天，选择后可恢复"
            } else if n.id == 0 {
                if n.include {
                    "新随笔  ·  保存后纳入总结"
                } else {
                    "新随笔  ·  仅存本机"
                }
            } else if n.draft {
                "本机草稿  ·  保存后才能纳入总结"
            } else {
                "已保存至本机"
            },
        )?;
        self.send(BODY, EM_SETREADONLY, self.trash as usize, 0);
        Ok(())
    }
    unsafe fn load(&mut self, n: Note) -> Result<()> {
        self.set(BODY, &n.body)?;
        let _ = KillTimer(self.h, AUTO);
        self.note = n;
        self.labels()
    }
    unsafe fn flush(&mut self, explicit: bool) -> Result<()> {
        let Some(book) = &self.book else {
            return Ok(());
        };
        if self.trash {
            return Ok(());
        }
        let _ = KillTimer(self.h, AUTO);
        let body = string(self.ctrl(BODY));
        if !explicit && body == self.note.body {
            return Ok(());
        }
        let mut n = self.note.clone();
        n.body = body;
        book.save(&mut n, !explicit)?;
        self.note = n;
        self.labels()?;
        self.refresh()
    }
    unsafe fn act(&mut self, id: usize) -> Result<()> {
        if self.journal.is_some() || self.diary.is_some() {
            match id {
                output::FILTER_DATES if self.diary.is_some() && self.view != diary::WECHAT => {
                    self.dates.active = !self.dates.active;
                    self.offset = 0;
                }
                output::DATE_CHANGED if self.diary.is_some() => {
                    if self.dates.active || self.view == diary::WECHAT {
                        SetTimer(self.h, FILTER, 250, None);
                    }
                    return Ok(());
                }
                output::DATE_POLL if self.diary.is_some() => return self.poll_dates(),
                diary::POLL if self.dates.active => return Ok(()),
                output::POLL if self.diary.is_some() => return self.poll_output(),
                n if self.diary.is_some() && output::BUTTONS.contains(&n) => {
                    return self.start_output(n)
                }
                diary::POLL if self.diary.is_some() => return self.poll_diary(),
                n if self.diary.is_some() && diary::BUTTONS.contains(&n) => {
                    if n != diary::FIRST + 3 {
                        self.view = 5 + n - diary::FIRST;
                        self.offset = 0;
                    }
                }
                LIST_A => self.offset = self.offset.saturating_sub(PAGE),
                LIST_B if self.more => self.offset += PAGE,
                FILTER => {
                    let _ = KillTimer(self.h, FILTER);
                    self.offset = 0;
                }
                n if (VIEW..VIEW + JOURNAL_VIEWS.len()).contains(&n) => {
                    self.view = n - VIEW;
                    self.offset = 0;
                }
                _ => return Ok(()),
            }
            return self.refresh();
        }
        if self.tasks.is_some() {
            return self.task_act(id);
        }
        if id == FILTER {
            let _ = KillTimer(self.h, FILTER);
            return self.refresh();
        }
        if self.book.is_none() {
            return Ok(());
        }
        match id {
            AUTO | SAVE => self.flush(id == SAVE)?,
            LIST => {
                let i = self.send(LIST, LB_GETCURSEL, 0, 0) as usize;
                let Some(key) = self.rows.get(i).map(|r| r.id) else {
                    return Ok(());
                };
                self.flush(false)?;
                let n = self.book.as_ref().unwrap().load(key)?;
                self.load(n)?;
                self.refresh()?;
            }
            NEW | BIN => {
                self.flush(false)?;
                self.trash = id == BIN && !self.trash;
                self.load(Note::default())?;
                self.set(FIND, "")?;
                self.refresh()?;
                if !self.trash {
                    let _ = SetFocus(self.ctrl(BODY));
                }
            }
            PIN | SHARE if !self.trash => {
                self.flush(false)?;
                let mut n = self.note.clone();
                if id == PIN {
                    n.pinned = !n.pinned
                } else {
                    n.include = !n.include
                }
                if n.id != 0 {
                    let draft = n.draft;
                    self.book.as_ref().unwrap().save(&mut n, draft)?;
                }
                self.note = n;
                self.labels()?;
                self.refresh()?;
            }
            REMOVE => {
                self.flush(false)?;
                if self.note.id == 0 {
                    return self.set(STATUS, "请先选择一篇随笔");
                }
                self.book
                    .as_ref()
                    .unwrap()
                    .set_trash(&self.note, !self.trash)?;
                let restored = self.trash;
                self.load(Note::default())?;
                self.refresh()?;
                self.set(
                    STATUS,
                    if restored {
                        "已恢复至随笔列表"
                    } else {
                        "已移至回收站，30 天内可恢复"
                    },
                )?;
            }
            _ => {}
        }
        Ok(())
    }
}

#[derive(Default)]
pub struct Panels {
    dark: Option<bool>,
    pub(crate) diag: Option<crate::diagnostics::Page>,
    tools: [Option<Pane>; 4],
    board_cache: Option<u8>,
    screen_cache: Option<(usize, Vec<String>)>,
    sandbox: Option<crate::task_sync::Session>,
    archive_sync: Option<crate::journal_sync::Session>,
}
unsafe fn report(owner: HWND, e: anyhow::Error) {
    crate::confirm::ask(
        owner,
        &HSTRING::from(format!("{e:#}")),
        w!("狸狸通讯社 · 本地记录"),
        MB_ICONWARNING,
    );
}
unsafe fn local_stamp(ts: i64) -> Result<String> {
    use windows::Win32::System::Time::*;
    let ticks = (ts as i128 + 11644473600) * 10000000;
    let ticks = u64::try_from(ticks)?;
    let file = FILETIME {
        dwLowDateTime: ticks as u32,
        dwHighDateTime: (ticks >> 32) as u32,
    };
    let mut utc = SYSTEMTIME::default();
    let mut local = SYSTEMTIME::default();
    FileTimeToSystemTime(&file, &mut utc)?;
    SystemTimeToTzSpecificLocalTime(None, &utc, &mut local)?;
    Ok(format!(
        "{:02}/{:02} {:02}:{:02}",
        local.wMonth, local.wDay, local.wHour, local.wMinute
    ))
}
pub(crate) const TASK_FILE: &str = "tasks-preview-v17.sqlite";
fn notebook_path() -> Result<PathBuf> {
    let dir = PathBuf::from(
        std::env::var_os("LOCALAPPDATA").ok_or_else(|| anyhow::anyhow!("缺少应用数据目录"))?,
    )
    .join("LiliDesktop");
    std::fs::create_dir_all(&dir)?;
    Ok(dir.join("notes.sqlite"))
}
#[test]
fn pending_cards_refresh_without_tasks() -> Result<()> {
    let root = std::env::temp_dir().join(format!(
        "shanhe-panel-cards-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_nanos()
    ));
    std::fs::create_dir(&root)?;
    let mut panels = Panels::default();
    panels.archive_sync = Some(crate::journal_sync::Session::readonly(&root)?);
    assert_eq!(panels.pending_cards(), None);
    for (count, changed) in [
        (Some(2), true),
        (Some(2), false),
        (Some(0), true),
        (None, true),
    ] {
        panels
            .archive_sync
            .as_mut()
            .unwrap()
            .inject_card_result(count);
        assert_eq!(unsafe { panels.sync_tick(false, false) }, changed);
        assert_eq!(panels.pending_cards(), count);
    }
    drop(panels);
    std::fs::remove_dir_all(root)?;
    Ok(())
}

impl Panels {
    pub fn configure_sync(&mut self) -> windows::core::Result<()> {
        self.screen_cache = None;
        let args: Vec<_> = std::env::args().skip(1).collect();
        if crate::PRODUCTION
            || crate::isolation::production_mode(&args).map_err(|_| {
                windows::core::Error::new(
                    E_FAIL,
                    "请单独使用 --production-readonly，不能和测试环境混用。",
                )
            })?
        {
            let root = PathBuf::from(
                std::env::var_os("LOCALAPPDATA")
                    .ok_or_else(|| windows::core::Error::new(E_FAIL, "缺少应用数据目录"))?,
            )
            .join("LiliDesktop");
            let arch = crate::workbench::Login::production(true);
            let tasks = if crate::PRODUCTION {
                crate::workbench::Login::production_tasks_rw()
            } else {
                crate::workbench::Login::production(false)
            };
            if !matches!((&arch, &tasks), (Ok(a), Ok(t)) if a.headers != t.headers) {
                let msg = if arch.is_err() {
                    "缺少有效的工作日记只读凭据。请按使用说明配置 desktop_demo_archive_01。"
                } else if crate::PRODUCTION {
                    "请按使用说明配置独立的 Google Tasks 读写凭据 desktop_demo_tasks_rw_01。"
                } else {
                    "请按使用说明配置独立的 Google Tasks 只读凭据。"
                };
                return Err(windows::core::Error::new(E_FAIL, msg));
            }
            let j = crate::journal_sync::Session::readonly(&root).map_err(|_| {
                windows::core::Error::new(
                    E_FAIL,
                    "无法打开正式日记库。请确认没有重复运行并检查本机目录。",
                )
            })?;
            let t = if crate::PRODUCTION {
                crate::task_sync::Session::production_tasks(&root)
            } else {
                crate::task_sync::Session::readonly(&root)
            }
            .map_err(|_| {
                windows::core::Error::new(
                    E_FAIL,
                    "无法打开正式待办库。请检查是否重复运行或本机目录不可用。",
                )
            })?;
            self.archive_sync = Some(j);
            self.sandbox = Some(t);
            self.board_cache = None;
            return Ok(());
        }
        let mut archive_args = std::env::args()
            .skip(1)
            .filter(|a| a.starts_with("--archive-isolated"));
        if let Some(arg) = archive_args.next() {
            let id = arg
                .strip_prefix("--archive-isolated=")
                .filter(|_| archive_args.next().is_none())
                .ok_or_else(|| {
                    windows::core::Error::new(
                        E_FAIL,
                        "请指定一个归档客户端编号 --archive-isolated=编号",
                    )
                })?;
            let root = std::env::var_os("LOCALAPPDATA")
                .ok_or_else(|| windows::core::Error::new(E_FAIL, "缺少应用数据目录"))?;
            self.archive_sync=Some(crate::journal_sync::Session::start(&PathBuf::from(root).join("LiliDesktop"),id)
                .map_err(|_|windows::core::Error::new(E_FAIL,"工作日记隔离联调未启动。请核对归档专用凭据、编号和地址，确认没有重复运行。"))?);
        }
        let mut flags = std::env::args()
            .skip(1)
            .filter(|a| a.starts_with("--tasks-isolated"));
        let Some(flag) = flags.next() else {
            self.restore_board();
            return Ok(());
        };
        let id = flag
            .strip_prefix("--tasks-isolated=")
            .filter(|_| flags.next().is_none())
            .ok_or_else(|| {
                windows::core::Error::new(E_FAIL, "请指定一个隔离客户端编号 --tasks-isolated=编号")
            })?;
        let root = std::env::var_os("LOCALAPPDATA")
            .ok_or_else(|| windows::core::Error::new(E_FAIL, "缺少应用数据目录"))?;
        self.sandbox=Some(crate::task_sync::Session::start(&PathBuf::from(root).join("LiliDesktop"),id)
            .map_err(|_|windows::core::Error::new(E_FAIL,"待办隔离联调未启动。请核对专用凭据、客户端编号和绑定地址，确认没有重复运行。"))?);
        Ok(())
    }
    pub fn pending_cards(&self) -> Option<usize> {
        self.archive_sync.as_ref()?.pending_cards()
    }
    pub unsafe fn sync_tick(&mut self, locked: bool, reminders: bool) -> bool {
        let dark = crate::skin::night();
        if self.dark.replace(dark) != Some(dark) {
            for pane in self.tools.iter().flatten() {
                for id in [BODY, LIST] {
                    if let Ok(h) = GetDlgItem(pane.h, id as i32) {
                        crate::skin::scroll_theme(h);
                    }
                }
                let _ = RedrawWindow(
                    pane.h,
                    None,
                    None,
                    RDW_INVALIDATE | RDW_ERASE | RDW_ALLCHILDREN,
                );
            }
        }
        let before = self.pending_cards();
        if let Some(j) = &mut self.archive_sync {
            // Share the ordinary archive worker and its retry/backoff limits.
            if reminders && !locked {
                j.refresh_for_desk();
            }
            if j.tick(locked) {
                if let Some(p) = &mut self.tools[3] {
                    let _ = p.archive_status(j.pending_cards(), j.label, true);
                }
                if let Some(p) = &mut self.tools[0] {
                    let _ = p.set(HELP, j.label);
                    if p.refresh().is_err() {
                        let _ = p.set(HELP, "本机读取失败，请重新打开工作日记");
                    }
                }
            }
        }
        let changed = before != self.pending_cards();
        let Some(s) = self.sandbox.as_mut() else {
            return changed;
        };
        if !locked && crate::wechat::TASK_QUEUED.swap(false, std::sync::atomic::Ordering::AcqRel) {
            s.wake(false);
        }
        let Some(total) = s.tick(locked) else {
            return changed;
        };
        self.board_cache = total.map(|n| n.min(3) as u8);
        self.screen_cache = screen::read(s.path(), total);
        if let Some(p) = self.tools[0]
            .as_mut()
            .filter(|p| p.diary.is_some() && matches!(p.view, 0 | 6))
        {
            let _ = p.refresh();
        }
        if let Some(p) = &mut self.tools[2] {
            let _ = p.set(HELP, s.label);
            if let Some(t) = p.tasks.as_mut() {
                t.total = total;
                t.connected = s.connected;
            }
            if p.refresh().is_err() {
                self.screen_cache = None;
                let _ = p.set(HELP, "本机刷新失败，请重新打开待办");
            }
        }
        true
    }
    /// Last verified projection. Painting never opens the task database.
    pub fn task_screen(&self) -> Option<(usize, Vec<String>)> {
        self.screen_cache.clone()
    }
    pub fn screen_ready(&self) -> bool {
        self.screen_cache.is_some()
    }
    pub(crate) fn wechat_tasks_path(&self) -> Option<&Path> {
        self.sandbox.as_ref().map(|s| s.path()).filter(|p| {
            crate::PRODUCTION && p.file_name() == Some(crate::isolation::PROD_RW_FILE.as_ref())
        })
    }
    pub fn board(&self) -> u8 {
        self.tools[2]
            .as_ref()
            .and_then(|p| p.tasks.as_ref())
            .and_then(|t| t.total)
            .map(|v| v.min(3) as u8)
            .or(self.board_cache)
            .unwrap_or(3)
    }
    pub fn restore_board(&mut self) {
        self.screen_cache = None;
        if let Some(root) = std::env::var_os("LOCALAPPDATA") {
            let path = PathBuf::from(root).join("LiliDesktop").join(TASK_FILE);
            if path.is_file() {
                let total = shanhe_archive::tasks::Store::cached_total(&path)
                    .ok()
                    .flatten();
                self.board_cache = total.map(|n| n.min(3) as u8);
                self.screen_cache = screen::read(&path, total);
            }
        }
    }
    pub unsafe fn register() -> windows::core::Result<()> {
        crate::diagnostics::register()?;
        let wc = WNDCLASSW {
            style: CS_DROPSHADOW,
            hInstance: GetModuleHandleW(None)?.into(),
            lpszClassName: CLASS,
            lpfnWndProc: Some(proc),
            hCursor: LoadCursorW(None, IDC_ARROW)?,
            ..Default::default()
        };
        if RegisterClassW(&wc) == 0 {
            return Err(windows::core::Error::from_win32());
        }
        Ok(())
    }
    pub unsafe fn open(&mut self, owner: HWND, id: usize) {
        let notes = id == crate::draw::NOTES;
        let slot = &mut self.tools[id - crate::draw::JOURNAL];
        if slot.is_none() {
            if id == crate::draw::TASKS {
                self.screen_cache = None;
            }
            let result = (|| {
                if id == crate::draw::JOURNAL {
                    if let Some(j) = &self.archive_sync {
                        return Pane::build_with_journal(owner, None, false, None, Some(j.path()));
                    }
                }
                let path = if notes {
                    Some(notebook_path()?)
                } else if id == crate::draw::TASKS {
                    Some(match &self.sandbox {
                        Some(s) => s.path().to_owned(),
                        None => notebook_path()?.with_file_name(TASK_FILE),
                    })
                } else {
                    None
                };
                Pane::build(owner, path.as_deref(), id == crate::draw::TASKS)
            })();
            match result {
                Ok(p) => {
                    *slot = Some(p);
                }
                Err(e) => {
                    report(owner, e);
                    return;
                }
            }
        }
        if let Some(p) = slot {
            if let Some(j) = self.archive_sync.as_ref().filter(|_| p.isolated_journal) {
                let _ = p.set(HELP, j.label);
            }
            let mut refreshed = true;
            if let (Some(t), Some(s)) = (&mut p.tasks, &self.sandbox) {
                t.connected = s.connected;
                let _ = p.set(HELP, s.label);
                refreshed = p.refresh().is_ok();
            }
            if let Some(t) = &p.tasks {
                self.screen_cache = refreshed.then(|| t.screen()).flatten();
            }
            let _ = ShowWindow(p.h, SW_RESTORE);
            let _ = SetForegroundWindow(p.h);
            let _ = SetFocus(p.ctrl(if notes {
                BODY
            } else if p.task_editing() {
                TASK_TITLE
            } else {
                FIND
            }));
        }
    }
    pub fn close_desk(&mut self) {
        if let Some(p) = &mut self.tools[3] {
            if p.suspend_desk() {
                return;
            }
        }
        self.tools[3] = None;
    }
    pub unsafe fn cards(&mut self, owner: HWND, source: crate::bridge::Source) {
        if let Some(sync) = &mut self.archive_sync {
            sync.refresh_for_desk();
        }
        let live = crate::PRODUCTION
            || match source {
                crate::bridge::Source::Demo => false,
                crate::bridge::Source::Workbench => true,
                _ => return,
            };
        let archive = if crate::PRODUCTION {
            self.archive_sync.as_ref().map(|s| s.path().to_owned())
        } else {
            None
        };
        if self.tools[3]
            .as_ref()
            .and_then(|pane| pane.desk.as_ref())
            .is_none_or(|d| d.live != live)
        {
            self.close_desk();
            match Pane::build_with_journal(owner, None, false, Some(live), archive.as_deref()) {
                Ok(p) => self.tools[3] = Some(p),
                Err(e) => {
                    report(owner, e);
                    return;
                }
            }
        }
        if let Some(p) = &mut self.tools[3] {
            if let Some(j) = &self.archive_sync {
                let _ = p.archive_status(j.pending_cards(), j.label, false);
            }
            let _ = ShowWindow(p.h, SW_RESTORE);
            let _ = SetForegroundWindow(p.h);
            p.resume_desk();
            let _ = SetFocus(p.ctrl(BODY));
        }
    }
    pub unsafe fn dispatch(&mut self, m: &MSG) {
        if m.message == ACTION
            && m.wParam.0 == desk::REFRESH
            && self.tools[3].as_ref().is_some_and(|p| p.h == m.hwnd)
        {
            if let Some(sync) = &mut self.archive_sync {
                sync.refresh_for_desk();
            }
        }
        for slot in &mut self.tools {
            let Some(p) = slot else { continue };
            if m.hwnd != p.h && !IsChild(p.h, m.hwnd).as_bool() {
                continue;
            }
            let h = p.h;
            if p.output.is_some()
                && (m.message == CLOSE || m.message == WM_KEYDOWN && m.wParam.0 == 27)
            {
                let _ = p.set(HELP, "正在整理本地文件，请稍候再关闭。");
                return;
            }
            theme::track_button(m);
            let ctrl = GetKeyState(VK_CONTROL.0 as i32) < 0;
            if p.desk.is_some()
                && (m.message == CLOSE || m.message == WM_KEYDOWN && m.wParam.0 == 27)
                && p.suspend_desk()
            {
                return;
            }
            if p.task_editing() {
                if m.message == WM_KEYDOWN && m.wParam.0 == 27 {
                    if let Err(e) = p.task_act(REMOVE) {
                        report(h, e);
                    }
                    return;
                }
                if m.message == CLOSE && !p.discard_task() {
                    return;
                }
            }
            let res = match m.message {
                crate::date_picker::EDIT_TASK_DATE
                    if p.tasks.is_some()
                        && m.hwnd == h
                        && m.lParam.0 == p.ctrl(TASK_DATE).0 as isize =>
                {
                    p.task_date_click(m.wParam.0)
                }
                CLOSE => p.flush(false),
                WM_KEYDOWN if m.wParam.0 == 27 => p.flush(false),
                ACTION | WM_TIMER if p.desk.is_some() && m.hwnd == p.h => p.desk_act(m.wParam.0),
                WM_KEYDOWN if p.desk.is_some() && ctrl && matches!(m.wParam.0, 83 | 78 | 70) => {
                    return
                }
                WM_KEYDOWN if ctrl && m.wParam.0 == 83 => p.act(SAVE),
                WM_KEYDOWN if ctrl && m.wParam.0 == 78 => p.act(NEW),
                WM_KEYDOWN if ctrl && m.wParam.0 == 70 => {
                    let _ = SetFocus(p.ctrl(FIND));
                    return;
                }
                WM_KEYDOWN if ctrl && m.wParam.0 == 65 => {
                    SendMessageW(m.hwnd, EM_SETSEL, WPARAM(0), LPARAM(-1));
                    return;
                }
                ACTION => p.act(m.wParam.0),
                WM_TIMER if m.hwnd == p.h => p.act(m.wParam.0),
                _ => {
                    if !IsDialogMessageW(p.h, m).as_bool() {
                        let _ = TranslateMessage(m);
                        DispatchMessageW(m);
                    }
                    return;
                }
            };
            if let Some(t) = &p.tasks {
                if res.is_err() {
                    self.screen_cache = None;
                } else if m.message == ACTION
                    && matches!(m.wParam.0, SAVE | SHARE | REMOVE | LIST_A | LIST_B)
                    || m.message == WM_KEYDOWN && ctrl && m.wParam.0 == 83
                {
                    self.screen_cache = t.screen();
                    if let Some(s) = self.sandbox.as_mut() {
                        s.wake(m.message == ACTION && m.wParam.0 == LIST_A);
                    }
                }
            }
            if let Err(e) = res {
                report(h, e);
            } else if m.message == CLOSE || m.message == WM_KEYDOWN && m.wParam.0 == 27 {
                if let Some(n) = p.tasks.as_ref().and_then(|t| t.total) {
                    self.board_cache = Some(n.min(3) as u8);
                }
                *slot = None;
            }
            return;
        }
        let _ = TranslateMessage(m);
        DispatchMessageW(m);
    }
    pub fn close_diary_for_scope_change(&mut self) {
        self.tools[0] = None;
    }
    pub fn writing_diary(&self) -> bool {
        self.tools[0].as_ref().is_some_and(|p| p.output.is_some())
    }
    pub unsafe fn flush_notebook(&mut self) -> bool {
        if let Some(p) = self.tools[1].as_mut() {
            if let Err(e) = p.flush(false) {
                report(p.h, e);
                return false;
            }
        }
        true
    }
    pub unsafe fn finish(&mut self) -> bool {
        if self.tools[0].as_ref().is_some_and(|p| p.output.is_some()) {
            return false;
        }
        if self.tools[3].as_ref().is_some_and(Pane::desk_submitting) {
            if let Some(p) = &self.tools[3] {
                let _ = p.set(HINT, "正在提交，请收到结果后再退出。");
            }
            return false;
        }
        for p in self.tools.iter_mut().flatten() {
            if p.task_editing() && !p.discard_task() {
                return false;
            }
            if let Err(e) = p.flush(false) {
                report(p.h, e);
                return false;
            }
        }
        self.board_cache = Some(self.board());
        self.tools = [None, None, None, None];
        self.diag = None;
        true
    }
}

pub(crate) unsafe fn capture(h: HWND, path: &Path, client_only: bool) -> Result<()> {
    let mut rc = RECT::default();
    GetClientRect(h, &mut rc)?;
    let screen = GetDC(h);
    let dc = CreateCompatibleDC(screen);
    let bmp = CreateCompatibleBitmap(screen, rc.right, rc.bottom);
    let prev = SelectObject(dc, bmp);
    let mut corner = POINT::default();
    let _ = ClientToScreen(h, &mut corner);
    let mut frame = RECT::default();
    GetWindowRect(h, &mut frame)?;
    if client_only {
        SendMessageW(h, WM_PRINTCLIENT, WPARAM(dc.0 as usize), LPARAM(0));
    } else {
        SendMessageW(h, WM_ERASEBKGND, WPARAM(dc.0 as usize), LPARAM(0));
        let _ = SetViewportOrgEx(dc, frame.left - corner.x, frame.top - corner.y, None);
        SendMessageW(h, WM_PRINT, WPARAM(dc.0 as usize), LPARAM(4 | 16));
    }
    let _ = SelectObject(dc, prev);
    let mut info = BITMAPINFO::default();
    info.bmiHeader.biSize = 40;
    info.bmiHeader.biWidth = rc.right;
    info.bmiHeader.biHeight = rc.bottom;
    info.bmiHeader.biPlanes = 1;
    info.bmiHeader.biBitCount = 32;
    let mut data = vec![0u8; (rc.right * rc.bottom * 4) as usize];
    let count = GetDIBits(
        dc,
        bmp,
        0,
        rc.bottom as u32,
        Some(data.as_mut_ptr() as _),
        &mut info,
        DIB_RGB_COLORS,
    );
    let _ = DeleteObject(bmp);
    let _ = DeleteDC(dc);
    ReleaseDC(h, screen);
    ensure!(count == rc.bottom, "test rendering failed");
    let mut bytes = b"BM".to_vec();
    for field in [
        54 + data.len() as i32,
        0,
        54,
        40,
        rc.right,
        rc.bottom,
        0x200001,
        0,
        data.len() as i32,
        0,
        0,
        0,
        0,
    ] {
        bytes.extend_from_slice(&field.to_le_bytes());
    }
    bytes.extend_from_slice(&data);
    std::fs::write(path, bytes)?;
    Ok(())
}

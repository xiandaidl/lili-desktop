//! Modeless work summaries. Only explicit confirmation can start an online job.
use crate::summary_engine::{self as engine, Preview, Report};
use anyhow::{ensure, Context, Result};
use std::{
    cell::{Cell, RefCell},
    sync::atomic::{AtomicIsize, Ordering},
    thread::JoinHandle,
};
use windows::{
    core::{w, HSTRING, PCWSTR},
    Win32::{
        Foundation::*,
        Graphics::Gdi::*,
        System::{LibraryLoader::GetModuleHandleW, SystemInformation::GetLocalTime},
        UI::{
            Controls::{DRAWITEMSTRUCT, EM_SETLIMITTEXT, EM_SETMARGINS, WM_MOUSELEAVE},
            HiDpi::GetDpiForSystem,
            Input::KeyboardAndMouse::{
                EnableWindow, GetKeyState, IsWindowEnabled, SetFocus, TrackMouseEvent, TME_LEAVE,
                TRACKMOUSEEVENT, VK_SHIFT,
            },
            Shell::{DefSubclassProc, SetWindowSubclass},
            WindowsAndMessaging::*,
        },
    },
};
mod native;
#[cfg(test)]
mod tests;
mod work;
const NEW: usize = 101;
const ARCHIVE: usize = 102;
const SETTINGS: usize = 103;
const MINIMIZE: usize = 104;
const CLOSE: usize = 105;
const TITLE: usize = 106;
const LEFT: usize = 107;
const NOTE: usize = 108;
const RIGHTS: usize = 109;
const FIRST: usize = 110;
const LAST: usize = 114;
const TODAY: usize = 115;
const WEEK: usize = 116;
const MONTH: usize = 117;
const FROM: usize = 118;
const TO: usize = 119;
const UNTIL: usize = 120;
const PREVIEW: usize = 121;
const GENERATE: usize = 122;
const SEARCH: usize = 123;
const FIND: usize = 124;
const REPORTS: usize = 125;
const BODY: usize = 126;
const EVIDENCE: usize = 127;
const CHAT: usize = 128;
const QUESTION: usize = 129;
const ASK: usize = 130;
const CONTENT: usize = 131;
const INFO: usize = 132;
const CANCEL: usize = 133;
const SEND: usize = 134;
const HEADING: usize = 135;
const SUB: usize = 136;
const COUNT: usize = 137;
const MODEL: usize = 138;
const POLL: usize = 51;
const THEME: usize = 52;
const GUIDE: &str = "先预览本机材料，核对后再生成。日常私聊不参与工作总结。";
const SOURCES: [(&str, &str, &str); 5] = [
    ("钉", "钉钉", "通知、本人发言和回复"),
    ("✓", "Google Tasks", "已核实的任务变化"),
    ("‹›", "Codex", "项目活动和修改记录"),
    ("微", "工作微信", "仅限已授权的工作线索"),
    ("笔", "已选随笔", "仅取逐篇勾选的内容"),
];
thread_local! {
    static PANEL:RefCell<Option<Pane>>=const{RefCell::new(None)};
    static CLOSING:Cell<bool>=const{Cell::new(false)};
}
static WINDOW: AtomicIsize = AtomicIsize::new(0);

#[derive(Clone, PartialEq, Eq)]
struct Range {
    selection: engine::Selection,
    from: String,
    through: String,
    sources: [bool; 5],
}
enum Job {
    Preview(Range),
    Generate(Range, Preview),
    History(String),
    Ask(Report, String),
}
enum Reply {
    Preview(Range, Preview),
    Generated(Report),
    History(Vec<Report>),
    Answer(String, String),
}
type Output = std::result::Result<Reply, String>;

#[cfg(not(test))]
fn run(job: Job) -> Output {
    let check = |r: &Range| -> std::result::Result<(), String> {
        if r.sources[3] && !engine::work_enabled() {
            Err("工作微信未授权，请关闭该来源或先到设置中心授权，再重新预览。".into())
        } else {
            Ok(())
        }
    };
    match job {
        Job::Preview(r) => {
            check(&r)?;
            let p = engine::preview(&r.from, &r.through, r.sources, r.selection)?;
            Ok(Reply::Preview(r, p))
        }
        Job::Generate(r, p) => {
            check(&r)?;
            // The engine rechecks this exact preview (including its private
            // digest, auth revision and scope) before inference and archival.
            engine::generate(&p).map(Reply::Generated)
        }
        Job::History(q) => engine::history(&q).map(Reply::History),
        Job::Ask(r, q) => engine::ask(&r, &q).map(|a| Reply::Answer(q, a)),
    }
}
#[cfg(test)]
fn run(job: Job) -> Output {
    tests::mock(job)
}

fn days(y: i32, m: i32) -> i32 {
    match m {
        2 if y % 4 == 0 && (y % 100 != 0 || y % 400 == 0) => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        _ => 0,
    }
}
fn valid(s: &str) -> bool {
    if s.len() != 10
        || !s.bytes().enumerate().all(|(i, c)| {
            if matches!(i, 4 | 7) {
                c == b'-'
            } else {
                c.is_ascii_digit()
            }
        })
    {
        return false;
    }
    let y = s[..4].parse().unwrap_or(0);
    let m = s[5..7].parse().unwrap_or(0);
    let d = s[8..].parse().unwrap_or(0);
    y > 0 && d > 0 && d <= days(y, m)
}
// Keep the revision at the leading edge so even a long title or a restored
// copy remains distinguishable. The heading still shows the unabridged title.
fn list_title(title: &str) -> String {
    let clean = title.replace(['\r', '\n', '\0'], " ");
    let Some((name, revision)) = clean.rsplit_once(" · 第 ") else {
        return clean;
    };
    if name.ends_with("周工作总结")
        || name.ends_with("月工作总结")
        || name.ends_with("年度工作总结")
    {
        return name.to_string();
    }
    let prefix = format!(
        "第{}",
        &revision.replace(' ', "").replace("·恢复副本", "·副本")
    );
    let Some((date, kind)) = name.rsplit_once(' ') else {
        return format!("{prefix}  {name}");
    };
    let span = if let Some((a, b)) = date
        .split_once(" 至 ")
        .filter(|(a, b)| valid(a) && valid(b))
    {
        let end = if a[..4] == b[..4] { &b[5..] } else { &b[2..] };
        format!("{}–{}", &a[2..], end).replace('-', ".")
    } else if valid(date) {
        date[2..].replace('-', ".")
    } else {
        return format!("{prefix}  {name}");
    };
    format!(
        "{prefix}  {span}  {}",
        kind.strip_prefix("工作").unwrap_or(kind)
    )
}
fn dates(t: SYSTEMTIME, id: usize) -> (String, String) {
    let (mut y, mut m, mut d) = (i32::from(t.wYear), i32::from(t.wMonth), i32::from(t.wDay));
    let end = format!("{y:04}-{m:02}-{d:02}");
    if id == MONTH {
        d = 1;
    }
    if id == WEEK {
        d -= (i32::from(t.wDayOfWeek) + 6) % 7;
        if d <= 0 {
            m -= 1;
            if m == 0 {
                m = 12;
                y -= 1;
            }
            d += days(y, m);
        }
    }
    (format!("{y:04}-{m:02}-{d:02}"), end)
}

struct Pane {
    h: HWND,
    owner: HWND,
    _fonts: native::Fonts,
    archive: bool,
    tab: usize,
    preset: usize,
    sources: [bool; 5],
    preview: Option<(Range, Preview)>,
    reports: Vec<Report>,
    selected: Option<usize>,
    answer: String,
    confirm: Option<Job>,
    worker: Option<JoinHandle<Output>>,
}
impl Drop for Pane {
    fn drop(&mut self) {
        // Normally poll has already joined. An unexpected owner destruction
        // must not detach a thread still accessing the report directory.
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

// The controller, settings page and manual window share a UI thread. Keep
// new jobs out of nested confirmation loops during restore and final exit.
pub(crate) fn busy() -> bool {
    PANEL.with(|cell| {
        cell.try_borrow()
            .map_or(true, |p| p.as_ref().is_some_and(|p| p.worker.is_some()))
    })
}
pub(crate) struct Pause;
impl Drop for Pause {
    fn drop(&mut self) {
        CLOSING.with(|flag| flag.set(false));
    }
}
pub(crate) fn pause_if_idle() -> Option<Pause> {
    if busy() || CLOSING.with(|flag| flag.replace(true)) {
        return None;
    }
    Some(Pause)
}
pub(crate) fn window_handle() -> Option<HWND> {
    let raw = WINDOW.load(Ordering::Acquire);
    (raw != 0 && raw != -1).then_some(HWND(raw as _))
}
pub(crate) unsafe fn show(owner: HWND) -> Result<()> {
    let h = open(owner)?;
    if !cfg!(test) {
        let _ = ShowWindow(h, SW_RESTORE);
        let _ = SetForegroundWindow(h);
    }
    Ok(())
}
unsafe fn open(owner: HWND) -> Result<HWND> {
    if let Err(raw) = WINDOW.compare_exchange(0, -1, Ordering::AcqRel, Ordering::Acquire) {
        ensure!(raw != -1, "总结窗口正在初始化");
        return Ok(HWND(raw as _));
    }
    let (h, fonts) = native::build(owner).inspect_err(|_| WINDOW.store(0, Ordering::Release))?;
    let mut pane = Pane {
        h,
        owner,
        _fonts: fonts,
        archive: false,
        tab: BODY,
        preset: TODAY,
        sources: [true, true, true, work::selected(), true],
        preview: None,
        reports: Vec::new(),
        selected: None,
        answer: String::new(),
        confirm: None,
        worker: None,
    };
    pane.preset(TODAY);
    pane.render();
    PANEL.with(|slot| *slot.borrow_mut() = Some(pane));
    WINDOW.store(h.0 as isize, Ordering::Release);
    Ok(h)
}

impl Pane {
    unsafe fn ctrl(&self, id: usize) -> HWND {
        GetDlgItem(self.h, id as i32).unwrap_or_default()
    }
    unsafe fn set(&self, id: usize, value: &str) {
        let _ = SetWindowTextW(self.ctrl(id), &HSTRING::from(value.replace('\0', " ")));
    }
    unsafe fn get(&self, id: usize) -> String {
        native::text(self.ctrl(id)).trim().to_string()
    }
    unsafe fn display(&self, id: usize, on: bool) {
        let _ = ShowWindow(self.ctrl(id), if on { SW_SHOWNA } else { SW_HIDE });
    }
    unsafe fn enabled(&self, id: usize, on: bool) {
        let _ = EnableWindow(self.ctrl(id), on);
    }
    unsafe fn activate(&self, id: usize, on: bool) {
        let h = self.ctrl(id);
        SetWindowLongPtrW(h, GWLP_USERDATA, on as isize);
        let _ = InvalidateRect(h, None, false);
    }
    fn report(&self) -> Option<&Report> {
        self.selected.and_then(|i| self.reports.get(i))
    }
    unsafe fn range(&self) -> Result<Range> {
        let from = self.get(FROM);
        let through = self.get(TO);
        ensure!(
            valid(&from) && valid(&through) && from <= through,
            "请用日历选择有效的起止日期，开始日期不能晚于结束日期。"
        );
        ensure!(self.sources.contains(&true), "请至少选择一个来源。");
        Ok(Range {
            selection: match self.preset {
                TODAY => engine::Selection::Day,
                WEEK => engine::Selection::Week,
                MONTH => engine::Selection::Month,
                _ => engine::Selection::Custom,
            },
            from,
            through,
            sources: self.sources,
        })
    }
    unsafe fn preset(&mut self, id: usize) {
        let (start, end) = dates(GetLocalTime(), id);
        self.set(FROM, &start);
        self.set(TO, &end);
        self.preset = id;
        self.invalidate();
    }
    unsafe fn invalidate(&mut self) {
        self.preview = None;
        self.set(INFO, GUIDE);
    }
    unsafe fn refresh_work(&mut self) -> bool {
        let on = work::selected();
        if on == self.sources[3] {
            return false;
        }
        self.sources[3] = on;
        self.preview = None;
        if matches!(self.confirm, Some(Job::Generate(..))) {
            self.confirm = None;
        }
        if !self.archive {
            self.set(
                INFO,
                if on {
                    "工作微信已选中，请重新预览。"
                } else {
                    "工作微信已移出本次总结，请重新预览。"
                },
            );
        }
        self.render();
        true
    }
    unsafe fn start(&mut self, job: Job) -> Result<()> {
        ensure!(
            !CLOSING.with(Cell::get) && !crate::settings::requested(),
            "正在退出或恢复数据，请稍后再试。"
        );
        ensure!(self.worker.is_none(), "请等待当前操作完成。");
        let tip = match &job {
            Job::Preview(_) => "正在本机整理材料，尚未发送…",
            Job::History(_) => "正在查找历史报告…",
            Job::Generate(..) => "正在核对材料并生成工作总结，请稍候…",
            Job::Ask(..) => "正在根据所选报告回答问题…",
        };
        ensure!(SetTimer(self.h, POLL, 100, None) != 0, "无法启动进度检查。");
        let Ok(worker) = std::thread::Builder::new()
            .name("summary-window".into())
            .spawn(move || run(job))
        else {
            let _ = KillTimer(self.h, POLL);
            anyhow::bail!("无法启动后台处理。");
        };
        self.worker = Some(worker);
        self.set(INFO, tip);
        Ok(())
    }

    unsafe fn poll(&mut self) -> Result<()> {
        if !self.worker.as_ref().is_some_and(JoinHandle::is_finished) {
            return Ok(());
        }
        let result = self
            .worker
            .take()
            .unwrap()
            .join()
            .unwrap_or_else(|_| Err("后台处理意外结束，请核对历史报告。".into()));
        let _ = KillTimer(self.h, POLL);
        // Never put a now-revoked source back on screen from a late reply.
        self.refresh_work();
        match result.map_err(anyhow::Error::msg)? {
            Reply::Preview(range, p) => {
                ensure!(self.range()? == range, "材料范围已改变，请重新预览。");
                self.set(
                    INFO,
                    if p.count > 0 {
                        "请核对材料和引用编号。点击「生成总结」后还需确认发送。"
                    } else {
                        "当前范围暂无材料，请调整日期或来源。"
                    },
                );
                self.preview = Some((range, p));
            }
            Reply::Generated(r) => {
                self.archive = true;
                self.set(SEARCH, "");
                self.fill(vec![r])?;
                self.set(INFO, "已归档。点击「查找」可加载其他历史报告。");
            }
            Reply::History(list) => {
                self.fill(list)?;
                self.set(
                    INFO,
                    if self.reports.is_empty() {
                        "未找到匹配的报告，请更换关键词或清空后查找。"
                    } else {
                        "选择报告后可查看正文、回查依据或针对这份报告提问。"
                    },
                );
            }
            Reply::Answer(q, a) => {
                self.answer = format!("我的问题\r\n{q}\r\n\r\n回答\r\n{a}");
                self.set(QUESTION, "");
                self.set(INFO, "回答仅在当前窗口显示，请对照引用依据核实。");
            }
        }
        self.render();
        Ok(())
    }
    unsafe fn fill(&mut self, list: Vec<Report>) -> Result<()> {
        let h = self.ctrl(REPORTS);
        SendMessageW(h, LB_RESETCONTENT, WPARAM(0), LPARAM(0));
        self.reports = list;
        self.select(None);
        for (i, r) in self.reports.iter().enumerate() {
            let title = HSTRING::from(list_title(&r.title));
            ensure!(
                SendMessageW(h, LB_ADDSTRING, WPARAM(0), LPARAM(title.as_ptr() as _)).0
                    == i as isize,
                "报告列表加载失败。"
            );
        }
        if !self.reports.is_empty() {
            ensure!(
                SendMessageW(h, LB_SETCURSEL, WPARAM(0), LPARAM(0)).0 == 0,
                "无法选中报告。"
            );
            self.select(Some(0));
        }
        Ok(())
    }
    unsafe fn select(&mut self, index: Option<usize>) {
        self.selected = index;
        self.tab = BODY;
        self.answer.clear();
        self.set(QUESTION, "");
    }

    unsafe fn command(&mut self, id: usize) -> Result<()> {
        if self.worker.is_some() || CLOSING.with(Cell::get) || crate::settings::requested() {
            return Ok(());
        }
        if (matches!(id, PREVIEW | GENERATE)
            || (id == SEND && matches!(self.confirm, Some(Job::Generate(..))))
            || id == FIRST + 3)
            && self.refresh_work()
        {
            return Ok(());
        }
        if self.confirm.is_some() {
            if id == CANCEL {
                self.confirm = None;
                self.set(INFO, "已取消，未发送。");
            } else if id == SEND {
                let job = self.confirm.take().context("请重新确认。")?;
                match &job {
                    Job::Generate(r, _) => {
                        self.preview = None;
                        ensure!(
                            !self.archive && *r == self.range()?,
                            "范围已变化，请重新预览。"
                        );
                    }
                    Job::Ask(_, q) => ensure!(
                        self.archive && self.tab == CHAT && self.get(QUESTION) == *q,
                        "问题已变化，请重新确认。"
                    ),
                    _ => anyhow::bail!("请重新选择操作。"),
                }
                self.start(job)?;
            }
            self.render();
            return Ok(());
        }
        match id {
            NEW => {
                self.archive = false;
                self.set(INFO, GUIDE);
            }
            SETTINGS | RIGHTS => {
                self.invalidate();
                PostMessageW(
                    self.owner,
                    crate::OPEN_SUMMARY_SETTINGS,
                    WPARAM(0),
                    LPARAM(0),
                )?;
                self.set(
                    INFO,
                    "可在菜单里单独调整工作微信授权。更改后请核对来源并重新预览。",
                );
            }
            ARCHIVE | FIND => {
                self.archive = true;
                self.fill(Vec::new())?;
                self.start(Job::History(self.get(SEARCH)))?;
            }
            REPORTS => {
                let i =
                    SendMessageW(self.ctrl(REPORTS), LB_GETCURSEL, WPARAM(0), LPARAM(0)).0 as usize;
                if i < self.reports.len() && self.selected != Some(i) {
                    self.select(Some(i));
                    self.set(INFO, "已切换报告，问答仅使用当前报告。");
                }
            }
            BODY | EVIDENCE | CHAT => {
                self.tab = id;
                self.set(
                    INFO,
                    match id {
                        CHAT => "仅针对当前报告提问。发送前需要确认，回答不写入报告。",
                        EVIDENCE => "按正文的引用编号核对原始依据。",
                        _ => "可切换至「引用依据」核实报告内容。",
                    },
                );
            }
            ASK => {
                let q = self.get(QUESTION);
                ensure!(!q.is_empty(), "请先输入问题。");
                ensure!(
                    q.chars().count() <= 500,
                    "问题最多 500 字，请精简后再提问。"
                );
                self.confirm = Some(Job::Ask(
                    self.report().context("请先选择报告。")?.clone(),
                    q,
                ));
                self.set(
                    INFO,
                    &format!(
                        "仅将当前报告和问题发送给在线模型 {}。\r\n本次提问会消耗账号额度，确认发送吗？",
                        crate::SUMMARY_MODEL_LABEL
                    ),
                );
            }
            FIRST..=LAST => {
                self.invalidate();
                let i = id - FIRST;
                let on = !self.sources[i];
                if i == 3 {
                    work::choose(on)?;
                    self.set(
                        INFO,
                        "已记住手动总结的工作微信选项，不影响自动总结。请重新预览。",
                    );
                }
                self.sources[i] = on;
            }
            TODAY | WEEK | MONTH => self.preset(id),
            FROM | TO => {
                self.preset = 0;
                self.invalidate();
            }
            PREVIEW => {
                self.invalidate();
                self.start(Job::Preview(self.range()?))?;
            }
            GENERATE => {
                let (r, p) = self.preview.as_ref().context("请先预览材料。")?;
                ensure!(p.count > 0 && self.range()? == *r, "请重新预览有效材料。");
                self.set(
                    INFO,
                    &format!(
                        "将预览的 {} 条材料发送给在线模型 {}。\r\n生成会消耗账号额度，同类同周期保留最新结果。确认发送吗？",
                        p.count, crate::SUMMARY_MODEL_LABEL
                    ),
                );
                self.confirm = Some(Job::Generate(r.clone(), p.clone()));
            }
            _ => return Ok(()),
        }
        self.render();
        Ok(())
    }
    unsafe fn render(&self) {
        let history = self.archive;
        let asking = history && self.tab == CHAT;
        let confirming = self.confirm.is_some();
        let free = self.worker.is_none() && !confirming;
        for id in [
            NEW, ARCHIVE, SETTINGS, RIGHTS, SEARCH, FIND, REPORTS, FROM, TO, TODAY, WEEK, MONTH,
            PREVIEW,
        ] {
            self.enabled(id, free);
        }
        self.activate(NEW, !history);
        self.activate(ARCHIVE, history);
        for id in [RIGHTS, FROM, UNTIL, TO, TODAY, WEEK, MONTH, PREVIEW, COUNT] {
            self.display(id, !history);
        }
        for id in FIRST..=LAST {
            self.display(id, !history);
            self.enabled(id, free);
            self.activate(id, self.sources[id - FIRST]);
        }
        for id in TODAY..=MONTH {
            self.activate(id, self.preset == id);
        }
        for id in [SEARCH, FIND, REPORTS, BODY, EVIDENCE, CHAT] {
            self.display(id, history);
        }
        for id in [BODY, EVIDENCE, CHAT] {
            self.activate(id, self.tab == id);
            self.enabled(id, free && self.report().is_some());
        }
        for id in [QUESTION, ASK] {
            self.display(id, asking);
            self.enabled(id, free && self.report().is_some());
        }
        self.display(GENERATE, !history && !confirming);
        self.enabled(
            GENERATE,
            free && self.preview.as_ref().is_some_and(|(_, p)| p.count > 0),
        );
        self.display(CANCEL, confirming);
        self.display(SEND, confirming);
        self.enabled(CANCEL, confirming);
        self.enabled(SEND, confirming);
        self.set(
            SEND,
            if asking {
                "确认提问"
            } else {
                "确认生成"
            },
        );
        self.set(
            LEFT,
            if history {
                "历史报告"
            } else {
                "材料来源"
            },
        );
        self.set(
            COUNT,
            &format!("{} / 5", self.sources.iter().filter(|v| **v).count()),
        );
        let formatted;
        let content: &str = if history {
            self.set(
                NOTE,
                &format!("标题或正文关键词    ·    {} 份", self.reports.len()),
            );
            self.set(
                HEADING,
                self.report()
                    .map(|r| r.title.as_str())
                    .unwrap_or("请选择一份报告"),
            );
            self.set(
                SUB,
                match self.tab {
                    EVIDENCE => "引用编号对应生成时的材料摘录",
                    CHAT => "仅使用当前报告和本次问题    ·    问题最多 500 字",
                    _ => self.report().map(|r| r.coverage.as_str()).unwrap_or(""),
                },
            );
            match self.report() {
                None => {
                    self.set(SUB, "");
                    "输入关键词查找，留空查找全部历史报告。"
                }
                Some(r) => match self.tab {
                    EVIDENCE if r.evidence.trim().is_empty() => "本报告没有可回查的引用依据。",
                    EVIDENCE => &r.evidence,
                    CHAT if self.answer.is_empty() => concat!(
                        "针对这份报告提问\r\n\r\n",
                        "例如，哪些工作仍待跟进？请列出引用编号。\r\n\r\n",
                        "在下方输入问题，点击「提问」后核对发送范围。"
                    ),
                    CHAT => &self.answer,
                    _ => {
                        // Only format the display copy. Keep the original archived
                        // body and all evidence identifiers unchanged for questions.
                        formatted = r
                            .body
                            .lines()
                            .map(|line| {
                                if let Some(title) = line.strip_prefix("## ") {
                                    format!("【{title}】")
                                } else if let Some(item) = line.strip_prefix("- ") {
                                    format!("  •  {item}")
                                } else {
                                    line.to_owned()
                                }
                            })
                            .collect::<Vec<_>>()
                            .join("\n");
                        &formatted
                    }
                },
            }
        } else {
            self.set(NOTE, "选择本次总结使用的材料");
            self.set(HEADING, "材料预览");
            self.set(
                SUB,
                &self
                    .preview
                    .as_ref()
                    .map(|(_, p)| format!("{} 条材料  ·  本机预览", p.count))
                    .unwrap_or_else(|| "尚未发送".into()),
            );
            self.preview
                .as_ref()
                .map(|(_, p)| p.text.as_str())
                .unwrap_or(concat!(
                    "选择日期和来源后，点击「预览材料」。\r\n\r\n",
                    "点击日历选择日期，起止两天均计入范围。\r\n",
                    "本周从周一开始，本月从第一天开始，均截至今天。相同周期仅显示最新成功版本，手动改日期按自选范围保存。\r\n\r\n",
                    "预览会列出来源、材料数量和引用编号。\r\n",
                    "确认生成后才会向在线模型发送材料并消耗账号额度。"
                ))
        };
        native::resize_content(self.h, asking);
        let content = content.replace("\r\n", "\n").replace(['\n', '\r'], "\r\n");
        if native::text(self.ctrl(CONTENT)) != content {
            self.set(CONTENT, &content);
        }
        let _ = InvalidateRect(self.h, None, false);
    }
}

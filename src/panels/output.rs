//! Local-only output commands. Snapshot filters before leaving the UI thread.
use super::*;
use rusqlite::{Connection, OpenFlags};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use windows::Win32::UI::{Input::KeyboardAndMouse::EnableWindow, Shell::ShellExecuteW};

pub(super) const FROM: usize = 167;
pub(super) const TO: usize = 168;
pub(super) const LABEL: usize = 169;
pub(super) const EXPORT: usize = 180;
pub(super) const SUMMARY: usize = 181;
pub(super) const OPEN: usize = 182;
pub(super) const BUTTONS: std::ops::RangeInclusive<usize> = EXPORT..=OPEN;
pub(super) const POLL: usize = 183;
type Answer = std::result::Result<String, String>;
pub(super) type Job = Receiver<Answer>;
const FORMATS: [&str; 3] = ["md", "docx", "pdf"];
const KINDS: [&str; 5] = ["day", "week", "month", "semester", "year"];

pub(super) fn today() -> Result<String> {
    Ok(Connection::open_in_memory()?
        .query_row("SELECT date('now','+8 hours')", [], |r| r.get(0))?)
}

fn exclusive(from: &str, through: &str) -> Result<String> {
    let end:Option<String>=Connection::open_in_memory()?.query_row(
        "SELECT CASE WHEN ?1<=?2 AND date(?1,'+0 days')=?1 AND date(?2,'+0 days')=?2 THEN date(?2,'+1 day') END",
        [from,through],|r|r.get(0))?;
    end.ok_or_else(|| anyhow::anyhow!("请输入有效的起止日期，例如 2026-12-24，结束日期含当天。"))
}

type Row = (String, String, String);
type Days = std::collections::BTreeMap<String, Vec<Row>>;

pub(super) const FILTER_DATES: usize = 184;
pub(super) const DATE_CHANGED: usize = 185;
pub(super) const DATE_POLL: usize = 186;

#[derive(Default)]
pub(super) struct DateFilter {
    pub(super) active: bool,
    running: Option<Receiver<std::result::Result<DatePage, String>>>,
    queued: bool,
}
struct DatePage {
    body: String,
    more: bool,
    total: usize,
    info: String,
}

fn date_page(rows: Vec<Row>, offset: u32, from: &str, through: &str) -> DatePage {
    let total = rows.len();
    let mut body = String::new();
    for (at, who, text) in rows.into_iter().skip(offset as usize).take(PAGE as usize) {
        body.push_str(&format!("{at}    {who}\r\n{text}\r\n\r\n"));
    }
    if body.is_empty() {
        body.push_str("所选日期范围内没有匹配的记录。");
    }
    DatePage {
        body,
        total,
        more: total > offset.saturating_add(PAGE) as usize,
        info: format!("{from} 至 {through}   ·   含首尾两天   ·   北京时间"),
    }
}

impl Pane {
    // Filtering is opt-in. Keep the standard feed, the separate single-day
    // WeChat reader and the export/semester endpoints independent.
    pub(super) unsafe fn refresh_dates(&mut self, query: &str) -> Result<()> {
        let chat = self.view == diary::WECHAT;
        if chat {
            self.dates.active = false;
        }
        let _ = ShowWindow(
            self.ctrl(FILTER_DATES),
            if chat { SW_HIDE } else { SW_SHOWNA },
        );
        self.set(
            FILTER_DATES,
            if self.dates.active {
                "✓ 取消日期筛选"
            } else {
                "按日期筛选"
            },
        )?;
        if !self.dates.active {
            self.dates.queued = false;
            self.dates.running = None;
            let _ = KillTimer(self.h, DATE_POLL);
            self.request_diary(query)?;
            if !chat {
                self.set(LABEL, "日期范围")?;
            }
            return Ok(());
        }
        let _ = KillTimer(self.h, diary::POLL);
        for (id, label) in JOURNAL_VIEWS
            .iter()
            .enumerate()
            .map(|(i, v)| (VIEW + i, v.0))
            .chain(
                diary::LABELS
                    .iter()
                    .enumerate()
                    .filter(|(i, _)| *i != 3)
                    .map(|(i, v)| (diary::FIRST + i, *v)),
            )
        {
            let view = if id >= diary::FIRST {
                id - diary::FIRST + 5
            } else {
                id - VIEW
            };
            self.set(
                id,
                &format!("{}{label}", if self.view == view { "✓ " } else { "" }),
            )?;
        }
        self.more = false;
        let _ = EnableWindow(self.ctrl(LIST_A), false);
        let _ = EnableWindow(self.ctrl(LIST_B), false);
        self.set(BODY, "")?;
        self.set(STATUS, "正在筛选…")?;
        self.set(diary::INFO, "按日期及当前搜索条件筛选，不生成文件。")?;
        if self.dates.running.is_some() {
            self.dates.queued = true;
            return Ok(());
        }
        let from = string(self.ctrl(FROM));
        let through = string(self.ctrl(TO));
        let (offset, view, q) = (self.offset, self.view, query.to_owned());
        let (tx, rx) = mpsc::channel();
        ensure!(
            SetTimer(self.h, DATE_POLL, 100, None) != 0,
            "日期筛选计时器不可用"
        );
        let job = std::thread::Builder::new()
            .name("diary-date-filter".into())
            .spawn(move || {
                // The same read-only range query as export includes records beyond
                // the recent feed and applies the selected source and keyword.
                let result = exclusive(&from, &through)
                    .map_err(|e| e.to_string())
                    .and_then(|_| diary::export_rows(&from, &through, view, &q))
                    .map(|rows| date_page(rows, offset, &from, &through));
                let _ = tx.send(result);
            });
        if let Err(e) = job {
            let _ = KillTimer(self.h, DATE_POLL);
            return Err(e.into());
        }
        self.dates.running = Some(rx);
        Ok(())
    }

    pub(super) unsafe fn poll_dates(&mut self) -> Result<()> {
        let Some(rx) = self.dates.running.as_ref() else {
            return Ok(());
        };
        let result = match rx.try_recv() {
            Err(TryRecvError::Empty) => return Ok(()),
            Err(TryRecvError::Disconnected) => Err("读取日期范围失败，请重新筛选。".to_owned()),
            Ok(r) => r,
        };
        let _ = KillTimer(self.h, DATE_POLL);
        self.dates.running = None;
        if std::mem::take(&mut self.dates.queued) {
            return self.refresh();
        }
        match result {
            Err(e) => {
                self.set(STATUS, "无法筛选")?;
                self.set(BODY, &e)?;
            }
            Ok(page) => {
                self.more = page.more;
                self.set(BODY, &page.body)?;
                self.set(
                    STATUS,
                    &format!("第 {} 页 · 共 {} 条", self.offset / PAGE + 1, page.total),
                )?;
                self.set(diary::INFO, &page.info)?;
                let _ = EnableWindow(self.ctrl(LIST_A), self.offset > 0);
                let _ = EnableWindow(self.ctrl(LIST_B), self.more);
            }
        }
        Ok(())
    }
}

fn literal_matches<'a>(body: &str, terms: &'a str, limit: usize) -> Vec<&'a str> {
    let mut words: Vec<_> = terms
        .split_whitespace()
        .filter_map(|word| body.find(word).map(|pos| (pos, word)))
        .collect();
    words.sort_by_key(|(pos, word)| (*pos, std::cmp::Reverse(word.len())));
    let mut topics: Vec<&str> = Vec::new();
    let mut end = 0;
    for (pos, word) in words {
        if pos >= end && topics.len() < limit {
            topics.push(word);
            end = pos + word.len();
        }
    }
    topics
}

// Never forward a free-form chat line. Names (including third parties), peer
// identifiers, quoted messages and attachment captions cannot be reliably
// identified by a blacklist. Only report literal topics and communication cues, never a result
// inferred from a word like "完成" in a question or a negative sentence.
fn work_excerpt(body: &str) -> String {
    const TOPICS: &str = "课程表 课表 排课 调课 课时 备课 听课 评课 教研 公开课 教案 教学设计
        课程标准 教学标准 教学计划 人才培养方案 实训室 实训 教材 作业 课件 考试 考务 试卷 阅卷
        成绩 招生 实习 培训 竞赛 比赛 指导 支教 帮扶 班会 家长会 考勤 值班 会议 开会 会议纪要
        通知 报名 活动 方案 预算 经费 报销 采购 设备 维修 网络 服务器 系统 平台 信息化 网站 软件
        代码 测试 部署 故障 数据 统计 表格 材料 文件 文档 报告 总结 汇报 进度 计划 安排 反馈 审核 验收";
    const TIME_WORDS: &str = "今天 今晚 今早 明天 明早 明晚 后天 本周 这周 下周 下星期 下个月 下月
        下周一 下周二 下周三 下周四 下周五 下周六 下周日 下周末 周一 周二 周三 周四 周五 周六 周日
        周末 上午 中午 下午 晚上 早上 放学后 课后 会后";
    let topics = literal_matches(body, TOPICS, 8);
    let when = literal_matches(body, TIME_WORDS, 4);
    let has = |signals: &str| signals.split_whitespace().any(|word| body.contains(word));
    let question = has("？ ? 能否 是否 可否 什么时候 几点 哪天 怎么 可以吗");
    let unresolved = has(
        "待确认 尚未确认 还没确认 等确认 未确定 暂定 待定 再确认 待核实 待回复 待通知 没定 不确定",
    );
    let request = has(
        "请帮 请把 请发 请看 请于 请在 请确认 请核对 请提交 请安排 麻烦 烦请 帮忙 能否帮 辛苦你",
    ) && !has("不用麻烦 不必麻烦 不用帮忙 不再需要");
    let tentative = has("建议 拟于 打算 要不 能不能 方便吗 可以吗 计划在 计划于");
    let cancelled = has("取消 改期 推迟 延期 作废 暂缓 先不 不约");
    let agreed = !when.is_empty()
        && !question
        && !cancelled
        && !unresolved
        && !tentative
        && !request
        && !has("没 未 并非 不是 不再 假如 如果")
        && has("已约好 约定在 约定于 就定在 已定于 确定在 不见不散 准时见 到时见");
    let mut parts = Vec::new();
    if !topics.is_empty() {
        parts.push(format!("提及{}", topics.join("、")));
    }
    for (found, label) in [
        (question, "提问"),
        (request, "提出请求"),
        (unresolved, "待确认"),
        (tentative, "提议或计划"),
        (cancelled, "提及变更或暂缓"),
        (agreed, "提及约定时间"),
    ] {
        if found {
            parts.push(label.into());
        }
    }
    if !when.is_empty() {
        parts.push(format!("原话时间词「{}」", when.join("、")));
    }
    if parts.is_empty() {
        "内容隐去，语义与进展未知".into()
    } else {
        format!("{}，进展未核实", parts.join("；"))
    }
}

// The collector writes admitted messages only, checking enabled/start/resume
// at insert time. The current classification is not historical evidence.
fn work_rows(db: &Connection, days: &mut Days) -> Result<()> {
    let (Some(first), Some(last)) = (
        days.keys().next().cloned(),
        days.keys().next_back().cloned(),
    ) else {
        return Ok(());
    };
    // Both summary paths use the Beijing calendar. The local diary still
    // uses the original day and clock from the collector.
    let mut stmt = db.prepare(
        "SELECT date(m.stamp,'unixepoch','+8 hours'),m.contact,
                strftime('%H:%M',m.stamp,'unixepoch','+8 hours'),m.stamp,m.mine,m.body
         FROM messages m JOIN contacts c ON c.id=m.contact JOIN prefs p ON p.slot=1
         WHERE m.stamp>=unixepoch(?1,'-8 hours') AND m.stamp<unixepoch(?2,'-8 hours')+86400
           AND m.work=1 AND c.followed=1
           AND length(trim(c.id))>0 AND length(trim(p.account))>0
           AND m.mine IN(0,1) AND m.stamp>=0 AND m.stamp<=c.latest
           AND (p.enabled=1 OR (p.enabled=0 AND m.stamp<p.start))
           AND c.peer NOT LIKE '%@%' AND c.peer NOT GLOB 'gh_*' AND c.peer NOT GLOB 'biz_*'
         ORDER BY 1,m.contact,m.stamp,m.seq",
    )?;
    let mut q = stmt.query([first, last])?;
    let mut current = None;
    let mut tag = String::new();
    let mut seen = std::collections::HashSet::new();
    let mut ordinal = 0usize;
    while let Some(row) = q.next()? {
        let day: String = row.get(0)?;
        let contact: String = row.get(1)?;
        let clock: String = row.get(2)?;
        let stamp: i64 = row.get(3)?;
        let mine: bool = row.get(4)?;
        let body: String = row.get(5)?;
        ensure!(
            clock.len() == 5
                && clock.is_ascii()
                && clock.as_bytes()[2] == b':'
                && clock
                    .bytes()
                    .enumerate()
                    .all(|(i, x)| i == 2 || x.is_ascii_digit())
                && &clock[..2] < "24"
                && &clock[3..] < "60",
            "工作微信时间无效"
        );
        let pair = (day.clone(), contact);
        if current.as_ref() != Some(&pair) {
            let label = shanhe_archive::diary_reference(&["wechat-day", &day, &pair.1])?;
            tag = format!("W{}", &label[..12]);
            ensure!(
                seen.insert((day.clone(), tag.clone())),
                "工作微信会话标识冲突"
            );
            current = Some(pair);
            ordinal = 0;
        }
        ordinal += 1;
        let role = if mine { "我" } else { "对方" };
        let text = format!(
            "会话 {tag} · {role} · 第{ordinal}条 · {}",
            work_excerpt(&body)
        );
        days.get_mut(&day)
            .ok_or_else(|| anyhow::anyhow!("工作微信日期不在范围内"))?
            .push((
                format!("{day} {clock}:{:02}", stamp % 60),
                "工作微信".to_owned(),
                text,
            ));
    }
    Ok(())
}

// Capture the opt-in and contact revision at manual confirmation, not just
// when the worker eventually gets the reports lock.
fn wechat_scope(root: &Path) -> Option<u64> {
    crate::wechat::summary_enabled(root).then(crate::wechat::summary_revision)
}

fn check_wechat(root: &Path, expected: Option<u64>) -> std::result::Result<(), String> {
    if wechat_scope(root) != expected {
        return Err("工作微信授权已变化，请重新确认总结范围。".into());
    }
    Ok(())
}

fn append_wechat(
    root: &Path,
    days: &mut Days,
    expected: Option<u64>,
) -> std::result::Result<(), String> {
    append_chat_days(root, days, expected, true)
}
// Check the watermark in the same SQLite snapshot as the excerpts. A
// deliberate pause freezes history; it must not require an impossible sync
// for dates before recording was enabled or during a non-recording interval.
fn check_coverage(db: &Connection, days: &Days) -> std::result::Result<(), String> {
    let Some(last) = days.keys().next_back() else {
        return Ok(());
    };
    let covered = db
        .query_row(
            "WITH boundary AS (SELECT unixepoch(?1,'-8 hours')+86399 AS finish)
         SELECT enabled=0 OR start>finish OR (length(trim(account))>0 AND watermark>=finish)
         FROM prefs,boundary WHERE slot=1",
            [last],
            |r| r.get::<_, bool>(0),
        )
        .map_err(|_| "工作微信采集进度暂不可用，已暂停汇总。")?;
    if !covered {
        return Err(format!(
            "工作微信尚未完整读取至北京时间 {last} 日末，可能仍有缺页。请等待同步后重试。"
        ));
    }
    Ok(())
}
fn append_chat_days(
    root: &Path,
    days: &mut Days,
    expected: Option<u64>,
    require_coverage: bool,
) -> std::result::Result<(), String> {
    check_wechat(root, expected)?;
    if expected.is_none() {
        return Ok(());
    }
    let db = Connection::open_with_flags(
        root.join("wechat-local.sqlite"),
        OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .map_err(|_| "工作微信记录尚未就绪，请检查本机记录或关闭纳入总结。")?;
    db.busy_timeout(std::time::Duration::from_millis(350))
        .map_err(|_| "工作微信暂不可用")?;
    db.execute_batch("PRAGMA query_only=ON; PRAGMA trusted_schema=OFF; BEGIN")
        .map_err(|_| "工作微信暂不可用")?;
    if require_coverage {
        check_coverage(&db, days)?;
    }
    work_rows(&db, days).map_err(|_| "工作微信来源核对失败，已停止整理总结。")?;
    check_wechat(root, expected)
}
fn notes(db: &Connection, day: &str) -> rusqlite::Result<Vec<Row>> {
    let mut stmt = db.prepare(
        "SELECT datetime(updated,'unixepoch','+8 hours'), text FROM notes
        WHERE include=1 AND deleted IS NULL AND draft=0 AND trim(text)!=''
        AND date(updated,'unixepoch','+8 hours')=?1 ORDER BY updated,id",
    )?;
    let rows = stmt.query_map([day], |r| Ok((r.get(0)?, "个人随笔".to_owned(), r.get(1)?)))?;
    rows.collect()
}
fn calendar_days(from: &str, through: &str) -> std::result::Result<Days, String> {
    let mut groups = std::collections::BTreeMap::new();
    let calendar = Connection::open_in_memory().map_err(|_| "无法核对周期")?;
    if from.len() != 10
        || through.len() != 10
        || from < "0001-01-01"
        || from > through
        || !calendar
            .query_row(
                "SELECT coalesce(date(?1,'+0 days')=?1 AND date(?2,'+0 days')=?2,0)",
                [from, through],
                |r| r.get::<_, bool>(0),
            )
            .unwrap_or(false)
    {
        return Err("请输入有效的起止日期，格式为 YYYY-MM-DD。".into());
    }
    let mut day = from.to_owned();
    while day.as_str() <= through {
        if groups.len() >= 366 {
            return Err("每次汇总最多选择 366 天（含首尾日）。".into());
        }
        groups.insert(day.clone(), Vec::<Row>::new());
        if day == through {
            break;
        }
        day = calendar
            .query_row("SELECT date(?1,'+1 day')", [&day], |r| r.get(0))
            .map_err(|_| "日期范围无效")?;
    }
    Ok(groups)
}

pub(crate) fn grouped(root: &Path, from: &str, through: &str) -> std::result::Result<Days, String> {
    gather(root, from, through, None, true)
}

/// One-time scope in UI order: DingTalk, Google Tasks, Codex, work chats,
/// opted-in notes. No persistent permissions are changed by a selection.
pub(crate) fn selected(
    root: &Path,
    from: &str,
    through: &str,
    sources: [bool; 5],
) -> std::result::Result<Days, String> {
    if !crate::PRODUCTION || cfg!(test) {
        return Err("预览或测试模式不读取正式总结来源。".into());
    }
    gather(root, from, through, Some(sources), false)
}

fn gather(
    root: &Path,
    from: &str,
    through: &str,
    selection: Option<[bool; 5]>,
    require_coverage: bool,
) -> std::result::Result<Days, String> {
    let [ding, tasks, code, chat, include_notes] = selection.unwrap_or([true; 5]);
    if !(ding || tasks || code || chat || include_notes) {
        return Err("请至少选择一个总结来源。".into());
    }
    let mut groups = calendar_days(from, through)?;
    let wechat = if chat { wechat_scope(root) } else { None };
    if selection.is_some() && chat && wechat.is_none() {
        return Err("工作微信尚未授权纳入总结，请先在设置中心开启或取消勾选。".into());
    }
    let rows = if !(ding || tasks || code) {
        vec![]
    } else if selection.is_some() {
        diary::selected_rows(root, from, through, [ding, tasks, code])?
    } else if from == through {
        diary::summary_rows(from)?
    } else {
        diary::summary_range(from, through)?
    };
    for row in rows {
        let key = row.0.get(..10).ok_or("日记时间无效")?;
        groups
            .get_mut(key)
            .ok_or("工作日记与所选日期不符")?
            .push(row);
    }
    let path = root.join("notes.sqlite");
    if include_notes && path.try_exists().map_err(|_| "无法确认随笔授权")? {
        let db = Connection::open_with_flags(&path, OpenFlags::SQLITE_OPEN_READ_ONLY)
            .map_err(|_| "无法读取随笔")?;
        db.execute_batch("BEGIN").map_err(|_| "随笔暂不可用")?;
        for (day, rows) in &mut groups {
            rows.extend(notes(&db, day).map_err(|_| "无法核对随笔的授权和保存状态")?);
        }
    }
    if require_coverage {
        append_wechat(root, &mut groups, wechat)?;
    } else if chat {
        append_chat_days(root, &mut groups, wechat, false)?;
    }
    for rows in groups.values_mut() {
        rows.sort_by(|a, b| a.0.cmp(&b.0));
    }
    Ok(groups)
}

enum Task {
    Export {
        format: &'static str,
        view: usize,
        query: String,
    },
    Report {
        kind: &'static str,
        importing: bool,
        wechat: Option<u64>,
    },
}
fn run(root: &Path, task: Task, from: &str, through: &str, end: &str) -> Answer {
    let _guard = if matches!(task, Task::Report { .. }) {
        Some(
            crate::automatic::SERIAL
                .try_lock()
                .map_err(|_| "总结生成中，请稍后重试")?,
        )
    } else {
        None
    };
    match task {
        Task::Export {
            format,
            view,
            query,
        } => {
            let rows = diary::export_rows(from, through, view, &query)?;
            let path =
                crate::diary_export::write(&root.join("exports"), format, from, through, &rows)?;
            Ok(format!(
                "已导出 {} 条记录。\n{}",
                rows.len(),
                path.display()
            ))
        }
        Task::Report {
            kind: "day",
            importing,
            wechat,
        } => {
            check_wechat(root, wechat)?;
            let rows = gather(root, from, from, None, false)?
                .remove(from)
                .ok_or("未能读取当日材料")?;
            check_wechat(root, wechat)?;
            if importing {
                crate::reports::import_checked(root, from, &rows)
            } else {
                crate::reports::prepare(root, from, &rows)
            }
        }
        Task::Report {
            kind,
            importing,
            wechat,
        } => {
            check_wechat(root, wechat)?;
            for (day, rows) in gather(root, from, through, None, false)? {
                crate::reports::check_day(root, &day, &rows)?;
            }
            check_wechat(root, wechat)?;
            if importing {
                crate::reports::import_period(root, kind, from, end)
            } else {
                crate::reports::prepare_period(root, kind, from, end)
            }
        }
    }
}

impl Pane {
    unsafe fn open_summary_center(&self) -> Result<()> {
        PostMessageW(
            GetWindow(self.h, GW_OWNER)?,
            crate::OPEN_SUMMARY,
            WPARAM(0),
            LPARAM(0),
        )?;
        Ok(())
    }
    pub(super) unsafe fn output_buttons(&self, on: bool) {
        for id in BUTTONS.chain([FROM, TO]) {
            let _ = EnableWindow(
                self.ctrl(id),
                on && (self.view != diary::WECHAT || matches!(id, FROM | SUMMARY)),
            );
        }
    }
    pub(super) unsafe fn start_output(&mut self, id: usize) -> Result<()> {
        if self.view == diary::WECHAT {
            if id == SUMMARY && self.output.is_none() && crate::PRODUCTION && !cfg!(test) {
                return self.open_summary_center();
            }
            return Ok(());
        }
        if self.output.is_some() {
            return Ok(());
        }
        ensure!(crate::PRODUCTION && !cfg!(test), "离线示例不导出正式资料。");
        let root = crate::settings::root()?;
        let menu = |labels: &[&str]| {
            tasks::popup(
                self.h,
                self.ctrl(id),
                &labels
                    .iter()
                    .map(|s| (s.to_string(), false))
                    .collect::<Vec<_>>(),
            )
        };
        if id == OPEN {
            let Some(i) = menu(&["已导出文件", "总结材料", "待导入的总结", "已归档总结"])?
            else {
                return Ok(());
            };
            let path = root.join(
                [
                    "exports",
                    "summary/input",
                    "summary/output",
                    "summary/archive",
                ][i],
            );
            ensure!(path.is_dir(), "此目录尚未生成。");
            let ok = ShellExecuteW(
                self.h,
                w!("open"),
                &HSTRING::from(path.as_os_str()),
                None,
                None,
                SW_SHOWNORMAL,
            );
            ensure!(ok.0 as usize > 32, "无法打开本地目录。");
            return Ok(());
        }
        let from = string(self.ctrl(FROM));
        let through = string(self.ctrl(TO));
        let end;
        let (task, prompt) = if id == EXPORT {
            end = exclusive(&from, &through)?;
            let Some(i) = menu(&["Markdown (.md)", "Word (.docx)", "PDF (.pdf)"])? else {
                return Ok(());
            };
            let scope = match self.view {
                5..=7 => diary::LABELS[self.view - 5],
                v => JOURNAL_VIEWS[v].0,
            };
            let query = string(self.ctrl(FIND));
            let filter = if query.trim().is_empty() {
                ""
            } else {
                "，沿用当前搜索条件"
            };
            (Task::Export{format:FORMATS[i],view:self.view,query},
             format!("导出 {from} 至 {through} 的「{scope}」记录{filter}？\n包含所选范围的所有页，文件可能含私人原文。仅保存到本机。"))
        } else {
            let Some(i) = menu(&[
                "打开工作总结中心…",
                "准备日报材料",
                "导入日报",
                "准备周报材料",
                "导入周报",
                "准备月报材料",
                "导入月报",
                "准备学期总结材料",
                "导入学期总结",
                "准备年报材料",
                "导入年报",
                "将所选日期设为学期或取消",
            ])?
            else {
                return Ok(());
            };
            if i == 0 {
                return self.open_summary_center();
            }
            let i = i - 1;
            end = exclusive(&from, &through)?;
            if i == KINDS.len() * 2 {
                let (start, terms) = crate::automatic::load(&root)?;
                let mode = if terms.contains(&(from.clone(), through.clone())) {
                    "取消学期"
                } else {
                    "登记学期"
                };
                let note = match start {
                    Some(day) if from < day => "当前学期早于启用日，仅完整覆盖的周期自动生成。",
                    None => "自动总结尚未开启。",
                    _ => "学期结束次日 09:30 起按完整来源汇总。",
                };
                let msg = format!("{mode}  {from} 至 {through}（含首尾日）？\n{note}");
                if crate::confirm::ask(
                    self.h,
                    &HSTRING::from(msg),
                    w!("学期安排"),
                    MB_YESNO | MB_DEFBUTTON2 | MB_ICONQUESTION,
                ) == IDYES
                {
                    crate::automatic::toggle_term(&root, from, through)?;
                    crate::confirm::ask(self.h, w!("学期安排已更新。"), w!("工作总结"), MB_OK);
                }
                return Ok(());
            }
            let kind = KINDS[i / 2];
            let importing = i % 2 == 1;
            ensure!(
                kind != "day" || from == through,
                "日报的起止日期请填同一天。"
            );
            let source = if kind == "day" {
                "按全天本机记录取材，含钉钉、任务、获准的 Codex 活动和已保存且勾选的随笔。忽略当前搜索和来源筛选。"
            } else {
                "按所选完整周期核对下级报告。"
            };
            let verb = if importing {
                "校验并导入本机报告"
            } else {
                "准备本机材料"
            };
            let wechat = wechat_scope(&root);
            let work = if wechat.is_some() {
                "工作微信已纳入，仅整理仍关注的工作对话，逐条匿名摘取话题、沟通意图和时间词。"
            } else {
                "工作微信未纳入。"
            };
            (
                Task::Report { kind, importing, wechat },
                format!(
                    "{from} 至 {through}，{verb}？\n{source}\n{work}\n此操作不会自动调用模型或上传资料。"
                ),
            )
        };
        if crate::confirm::ask(
            self.h,
            &HSTRING::from(prompt),
            w!("工作日记 · 确认范围"),
            MB_YESNO | MB_DEFBUTTON2 | MB_ICONQUESTION,
        ) != IDYES
        {
            return Ok(());
        }
        let (tx, rx) = mpsc::channel();
        ensure!(SetTimer(self.h, POLL, 120, None) != 0, "无法启动进度检查");
        if let Err(e) = std::thread::Builder::new()
            .name("diary-output".into())
            .spawn(move || {
                let _ = tx.send(run(&root, task, &from, &through, &end));
            })
        {
            let _ = KillTimer(self.h, POLL);
            return Err(e.into());
        }
        self.output = Some(rx);
        self.output_buttons(false);
        self.set(HELP, "正在整理本地文件…")
    }
    pub(super) unsafe fn poll_output(&mut self) -> Result<()> {
        let Some(rx) = &self.output else {
            return Ok(());
        };
        let result = match rx.try_recv() {
            Err(TryRecvError::Empty) => return Ok(()),
            Err(TryRecvError::Disconnected) => Err("文件处理意外中断，请检查目录。".to_owned()),
            Ok(r) => r,
        };
        let _ = KillTimer(self.h, POLL);
        self.output = None;
        self.output_buttons(true);
        self.set(HELP, "工作日记   ·   本机只读")?;
        let msg = result.map_err(anyhow::Error::msg)?;
        crate::confirm::ask(
            self.h,
            &HSTRING::from(msg),
            w!("工作日记 · 本机文件"),
            MB_OK | MB_ICONINFORMATION,
        );
        Ok(())
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn date_filter_paginates_the_same_rows_without_exporting() {
        let page = |offset| {
            let rows = (0..=PAGE)
                .map(|i| {
                    (
                        "2028-02-29 08:30:00".into(),
                        "示例".into(),
                        format!("第{i}条"),
                    )
                })
                .collect();
            date_page(rows, offset, "2028-02-28", "2028-02-29")
        };
        let first = page(0);
        let last = page(PAGE);
        assert!(first.more && !last.more);
        assert!(first.info.contains("2028-02-28") && first.info.contains("2028-02-29"));
        assert!(first.body.contains("第0条") && !last.body.contains("第0条"));
        assert!(last.body.contains(&format!("第{PAGE}条")));
        assert_eq!(last.total, PAGE as usize + 1);
    }
    #[test]
    fn selection_calendar_keeps_both_endpoints_and_empty_days() {
        let days = calendar_days("2024-01-01", "2024-12-31").unwrap();
        assert_eq!(days.len(), 366);
        assert!(days["2024-02-29"].is_empty());
        assert!(days.contains_key("2024-01-01") && days.contains_key("2024-12-31"));
        for (from, end) in [
            ("2024-01-01", "2025-01-01"),
            ("2025-02-29", "2025-03-01"),
            ("2027-01-02", "2027-01-01"),
            ("2027-1-1", "2027-01-02"),
        ] {
            assert!(calendar_days(from, end).is_err());
        }
    }

    #[test]
    fn selected_sources_do_not_depend_on_other_stores() -> Result<()> {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("out/archive-checks")
            .join(format!(
                "selected-{}-{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)?
                    .as_nanos()
            ));
        std::fs::create_dir_all(&root)?;
        let day = "1970-01-02";
        let read = |sources| gather(&root, day, day, Some(sources), false);
        assert!(read([false; 5]).is_err());
        assert!(read([false, false, false, true, false])
            .unwrap_err()
            .contains("授权"));
        assert!(!root.join("wechat-local.sqlite").exists());
        let note = Connection::open(root.join("notes.sqlite"))?;
        note.execute_batch(
            "CREATE TABLE notes(id INTEGER PRIMARY KEY,updated,text,include,draft,deleted);
            INSERT INTO notes(updated,text,include,draft) VALUES(57599,'前一天',1,0),
            (57600,'勾选',1,0),(143999,'当天末尾',1,0),(144000,'次日',1,0),
            (60000,'草稿',1,1),(60000,'未勾选',0,0);",
        )?;
        let only = read([false, false, false, false, true]).map_err(anyhow::Error::msg)?;
        assert_eq!(
            only[day].iter().map(|r| r.2.as_str()).collect::<Vec<_>>(),
            ["勾选", "当天末尾"]
        );
        assert!(read([true, false, false, false, true])
            .unwrap_err()
            .contains("钉钉"));
        assert!(read([false, true, false, false, true])
            .unwrap_err()
            .contains("任务库"));
        assert!(read([false, false, true, false, true])
            .unwrap_err()
            .contains("Codex"));
        note.execute("DROP TABLE notes", [])?;
        let tasks = root.join("production/desktop_demo_tasks_rw_01/tasks-rw.sqlite");
        std::fs::create_dir_all(tasks.parent().unwrap())?;
        drop(shanhe_archive::tasks::Store::open(&tasks)?);
        let db = Connection::open(tasks)?;
        db.execute_batch(
            "CREATE TABLE sandbox(k,client,origin);
            INSERT INTO task_events(list,id,revision,kind,title,detail,at,observed_at)
            VALUES('L','t','1','编辑','虚构任务','','1970-01-02 01:00:00','1970-01-02 01:00:00'),
                  ('L','t','2','完成','虚构任务','','1970-01-02 02:00:00','1970-01-02 02:00:00');",
        )?;
        db.execute(
            "INSERT INTO sandbox VALUES(1,'desktop_demo_tasks_rw_01',?)",
            [crate::isolation::PROD],
        )?;
        let only = read([false, true, false, false, false]).map_err(anyhow::Error::msg)?;
        assert_eq!(only[day].len(), 1);
        assert!(
            only[day][0].2.contains("01:00:00 编辑") && only[day][0].2.contains("02:00:00 完成")
        );
        assert!(read([false, true, false, false, true]).is_err());
        Ok(())
    }

    #[test]
    fn selected_chat_uses_beijing_instead_of_computer_date() -> Result<()> {
        let db = Connection::open_in_memory()?;
        db.execute_batch(
            "CREATE TABLE prefs(slot,enabled,start,account);
            CREATE TABLE contacts(id,peer,followed,latest);
            CREATE TABLE messages(day,contact,clock,stamp,mine,body,work,seq);
            INSERT INTO prefs VALUES(1,1,1,'fixture');
            INSERT INTO contacts VALUES('a','peer_a',1,150000),('b','peer_b',0,150000);
            INSERT INTO messages VALUES
                ('1970-01-01','a','15:59',57599,0,'前一天',1,1),
                ('1970-01-01','a','16:00',57600,0,'请核对课表',1,2),
                ('1970-01-02','a','15:59',143999,1,'教案',1,3),
                ('1970-01-02','a','16:00',144000,0,'次日',1,4),
                ('1970-01-02','b','10:00',122400,0,'不关注',1,1),
                ('1970-01-02','a','10:00',122400,0,'日常',0,5);",
        )?;
        let mut days = Days::from([("1970-01-02".into(), vec![])]);
        work_rows(&db, &mut days)?;
        let rows = &days["1970-01-02"];
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].0, "1970-01-02 00:00:00");
        assert_eq!(rows[1].0, "1970-01-02 23:59:59");
        assert_eq!(rows[0].2.split('·').next(), rows[1].2.split('·').next());
        Ok(())
    }
    #[test]
    fn automatic_wechat_waits_for_last_beijing_second_and_matches_manual_days() -> Result<()> {
        let db = Connection::open_in_memory()?;
        db.execute_batch(
            "CREATE TABLE prefs(slot,enabled,start,account,watermark);
             INSERT INTO prefs VALUES(1,1,57500,'source',143998);
             CREATE TABLE contacts(id,peer,followed,latest);
             INSERT INTO contacts VALUES('a','p',1,144000);
             CREATE TABLE messages(day,contact,clock,stamp,mine,body,work,seq);
             INSERT INTO messages VALUES
               ('1970-01-01','a','16:30',59400,0,'明天备课',1,1),
               ('1970-01-02','a','16:00',144000,0,'课件',1,2);",
        )?;
        let day = "1970-01-02";
        let mut days = Days::from([(day.to_owned(), vec![])]);
        let error = check_coverage(&db, &days).unwrap_err();
        assert!(error.contains(day) && error.contains("缺页"));
        assert!(days[day].is_empty());
        db.execute("UPDATE prefs SET watermark=143999", [])?;
        check_coverage(&db, &days).map_err(anyhow::Error::msg)?;
        work_rows(&db, &mut days)?;
        assert_eq!(days[day].len(), 1);
        assert_eq!(days[day][0].0, "1970-01-02 00:30:00");
        assert!(days[day][0].2.contains("备课"));
        db.execute("UPDATE prefs SET enabled=0, start=144001,watermark=0", [])?;
        let mut historical = Days::from([(day.to_owned(), vec![])]);
        check_coverage(&db, &historical).map_err(anyhow::Error::msg)?;
        work_rows(&db, &mut historical)?;
        assert_eq!(historical, days);
        db.execute("UPDATE prefs SET enabled=1, start=144002", [])?;
        check_coverage(&db, &days).map_err(anyhow::Error::msg)?;
        Ok(())
    }

    #[test]
    fn wechat_explicit_signals_only() {
        let question = work_excerpt("李老师，请帮忙确认明天下午是否能核对课表？");
        assert!(
            question.contains("提问")
                && question.contains("提出请求")
                && question.contains("明天、下午")
        );
        assert!(!question.contains("李") && !question.contains("约定时间"));
        let agreed = work_excerpt("教研会议就定在下周三上午，到时见。");
        assert!(agreed.contains("约定时间") && agreed.contains("下周三、上午"));
        for sample in [
            "暂定明天开会，时间待确认",
            "已约好明天开会，现改期",
            "请确认是否已约好明天开会？",
        ] {
            assert!(!work_excerpt(sample).contains("约定时间"));
        }
        assert!(work_excerpt("下周计划待确认").contains("待确认"));
        assert!(work_excerpt("张三 13800000000").contains("语义与进展未知"));
        assert!(!work_excerpt("考试没有完成").contains("完成"));
    }
    #[test]
    fn wechat_day_uses_message_class_and_separate_anonymous_threads() -> Result<()> {
        let db = Connection::open_in_memory()?;
        db.execute_batch(
            "CREATE TABLE prefs(slot,enabled,start,account);
            CREATE TABLE contacts(id,peer,name,work,followed,resume,latest);
            CREATE TABLE messages(day,contact,clock,stamp,mine,body,work,seq);
            INSERT INTO prefs VALUES(1,0,1798156801,'fake-account');
            INSERT INTO contacts VALUES
              ('privateA','wxid_a','同名甲',0,1,0,1798243260),
              ('privateB','wxid_b','同名甲',1,1,0,1798243260),
              ('privateC','wxid_c','不关注',1,0,0,1798243260),
              ('privateD','room@chatroom','群聊',1,1,0,1798243260);
            INSERT INTO messages VALUES
              ('2026-12-24','privateA','14:25',1798093502,1,'同名甲 未核对课程表 wxid_a',1,2),
              ('2026-12-24','privateA','14:25',1798093502,0,'赵某建议核对课程表 13800000000',1,1),
              ('2026-12-24','privateA','14:25',1798093502,1,'同名甲 未核对课程表 wxid_a',1,3),
              ('2026-12-24','privateB','14:25',1798093503,0,'备课',1,1),
              ('2026-12-24','privateB','14:25',1798093504,0,'日常报名',0,2),
              ('2026-12-24','privateC','14:25',1798093504,0,'不关注考试',1,1),
              ('2026-12-24','privateD','14:25',1798093504,0,'群发会议纪要',1,1),
              ('2026-12-25','privateA','08:00',1798156800,0,'次日会议纪要',1,1),
              ('2026-12-25','privateA','08:01',1798156860,0,'暂停期采购',1,1),
              ('2026-12-26','privateA','08:00',1798243200,0,'范围外活动',1,1);",
        )?;
        let read = || -> Result<Days> {
            let mut days =
                Days::from([("2026-12-24".into(), vec![]), ("2026-12-25".into(), vec![])]);
            work_rows(&db, &mut days)?;
            Ok(days)
        };
        let grouped = read()?;
        let rows = &grouped["2026-12-24"];
        assert_eq!(rows.len(), 4);
        assert!(rows
            .iter()
            .all(|r| r.1 == "工作微信" && r.2.chars().count() <= 160));
        assert_eq!(rows[0].0, "2026-12-24 14:25:02");
        assert!(
            rows[0].2.contains("对方") && rows[1].2.contains("我") && rows[2].2.contains("第3条")
        );
        assert!(rows[0].2.contains("课程表") && rows[3].2.contains("备课"));
        fn label(r: &Row) -> &str {
            r.2.split('·').next().unwrap()
        }
        assert_eq!(label(&rows[0]), label(&rows[2]));
        assert_ne!(label(&rows[0]), label(&rows[3]));
        assert_eq!(grouped["2026-12-25"].len(), 1);
        assert_ne!(label(&rows[0]), label(&grouped["2026-12-25"][0]));
        let all = format!("{grouped:?}");
        for value in [
            "同名甲",
            "赵某",
            "13800000000",
            "wxid_",
            "private",
            "fake-account",
            "考试",
            "采购",
            "报名",
            "活动",
            "完成",
        ] {
            assert!(!all.contains(value));
        }
        db.execute(
            "UPDATE contacts SET name='改名',work=1 WHERE id='privateA'",
            [],
        )?;
        assert_eq!(read()?, grouped);
        db.execute("UPDATE contacts SET followed=0 WHERE id='privateA'", [])?;
        let revoked = read()?;
        assert_eq!(revoked["2026-12-24"].len(), 1);
        assert!(revoked["2026-12-25"].is_empty());
        Ok(())
    }
    #[test]
    fn wechat_off_never_creates_or_changes_a_source() -> Result<()> {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("out/archive-checks")
            .join(format!(
                "wx-no-summary-{}-{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)?
                    .as_nanos()
            ));
        std::fs::create_dir_all(&path)?;
        let old = Days::from([(
            "2026-12-24".into(),
            vec![(
                "2026-12-24 10:20:00".into(),
                "个人随笔".into(),
                "合成示例".into(),
            )],
        )]);
        let mut actual = old.clone();
        append_wechat(&path, &mut actual, None).map_err(anyhow::Error::msg)?;
        assert_eq!(actual, old);
        assert!(append_wechat(&path, &mut actual, Some(0)).is_err());
        assert_eq!(actual, old);
        assert!(!path.join("wechat-local.sqlite").exists());
        Ok(())
    }
    #[test]
    fn work_wechat_store_to_manual_materials() -> Result<()> {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("out/archive-checks")
            .join(format!(
                "wx-material-{}",
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)?
                    .as_nanos()
            ));
        std::fs::create_dir_all(&path)?;
        let db_path = path.join("wechat-local.sqlite");
        let mut store = crate::wechat::Store::open(&db_path)?;
        let db = Connection::open(db_path)?;
        db.execute_batch(
            "UPDATE prefs SET account='sample',enabled=1,start=1,watermark=unixepoch('2026-12-24 23:59:59','-8 hours');
            INSERT INTO contacts VALUES ('a','peer_a','模拟联系人',1,1,0,1798074126);
            INSERT INTO messages VALUES
            ('1','a',1,1798074002,'模拟联系人','2026-12-24','09:00','私聊原文 请核对明天课程表',0,1),
            ('2','a',2,1798074063,'模拟联系人','2026-12-24','09:01','收到，下午备课',1,1),
            ('3','a',3,1798074124,'模拟联系人','2026-12-24','09:02','日常报销',1,0);",
        )?;
        drop(db);
        let day = "2026-12-24";
        let empty = Days::from([(day.into(), vec![])]);
        let mut groups = empty.clone();
        crate::wechat::set_summary_enabled(&path, true)?;
        let consent = wechat_scope(&path);
        let mut manual = empty.clone();
        append_chat_days(&path, &mut manual, consent, false).map_err(anyhow::Error::msg)?;
        append_wechat(&path, &mut groups, consent).map_err(anyhow::Error::msg)?;
        assert_eq!(groups[day].len(), 2);
        assert_eq!(manual, groups);
        crate::reports::prepare(&path, day, &groups[day]).map_err(anyhow::Error::msg)?;
        let folder = std::fs::read_dir(path.join("summary/input"))?
            .next()
            .unwrap()?
            .path();
        let md = std::fs::read_to_string(folder.join("materials.md"))?;
        for word in ["工作微信", "对方", "我", "课程表", "明天", "备课"] {
            assert!(md.contains(word), "{word}");
        }
        for word in ["模拟联系人", "私聊原文", "报销", "peer_a"] {
            assert!(!md.contains(word));
        }
        store.follow("a", false)?;
        let mut after = empty.clone();
        assert!(append_wechat(&path, &mut after, consent).is_err());
        append_wechat(&path, &mut after, wechat_scope(&path)).map_err(anyhow::Error::msg)?;
        assert_eq!(after, empty);
        assert_eq!(store.work_day(day)?.len(), 2);
        Ok(())
    }
    #[test]
    fn inclusive_dates() {
        assert_eq!(exclusive("2024-02-28", "2024-02-29").unwrap(), "2024-03-01");
        assert!(exclusive("2025-02-29", "2025-03-01").is_err());
        assert!(exclusive("2026-01-02", "2026-01-01").is_err());
        assert_eq!(exclusive("2026-12-31", "2026-12-31").unwrap(), "2027-01-01");
    }
    #[test]
    fn only_selected_saved_notes_on_beijing_day() -> Result<()> {
        let db = Connection::open_in_memory()?;
        db.execute_batch("CREATE TABLE notes(id INTEGER PRIMARY KEY,updated INTEGER,text TEXT,include,draft,deleted);
            INSERT INTO notes(updated,text,include,draft,deleted) VALUES
            (57600,'ok',1,0,NULL),(57599,'previous',1,0,NULL),(57600,'private',0,0,NULL),
            (57600,'draft',1,1,NULL),(57600,'bin',1,0,1);")?;
        assert_eq!(
            notes(&db, "1970-01-02")?,
            vec![("1970-01-02 00:00:00".into(), "个人随笔".into(), "ok".into())]
        );
        Ok(())
    }
}

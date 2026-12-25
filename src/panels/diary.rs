//! Read-only merged view. The UI never opens source files or waits for a join.
use super::*;
use rusqlite::{Connection, OpenFlags};
use std::{
    ops::RangeInclusive,
    sync::mpsc::{self, Receiver, TryRecvError},
};
use windows::Win32::UI::Input::KeyboardAndMouse::EnableWindow;
pub(super) const FIRST: usize = 160;
pub(super) const BUTTONS: RangeInclusive<usize> = FIRST..=FIRST + 4;
pub(super) const LABELS: [&str; 5] = ["钉钉", "Google Tasks", "Codex", "刷新记录", "工作微信"];
// FIRST + 3 remains the existing refresh action. The next button maps to 9.
pub(super) const WECHAT: usize = 9;
pub(super) const POLL: usize = 165;
pub(super) const INFO: usize = 166;

mod export;
mod links;
mod wechat;
pub(super) use export::selected_rows;
pub(super) fn summary_range(
    from: &str,
    through: &str,
) -> std::result::Result<Vec<(String, String, String)>, String> {
    export::rows(from, through, 0, "", true)
}
pub(super) fn summary_rows(
    day: &str,
) -> std::result::Result<Vec<(String, String, String)>, String> {
    summary_range(day, day)
}
pub(super) fn export_rows(
    from: &str,
    through: &str,
    view: usize,
    query: &str,
) -> std::result::Result<Vec<(String, String, String)>, String> {
    export::rows(from, through, view, query, false)
}
struct Request {
    view: usize,
    offset: u32,
    query: String,
}
struct Page {
    text: String,
    info: String,
    count: usize,
    more: bool,
}
#[derive(Debug)]
struct Event {
    task: Option<links::Task>,
    at: String,
    key: String,
    who: String,
    text: String,
}
impl Event {
    fn matches(&self, q: &str) -> bool {
        q.is_empty()
            || [&self.who, &self.text, &self.at]
                .iter()
                .any(|v| v.to_lowercase().contains(q))
    }
}
fn communication(e: shanhe_archive::Entry) -> Event {
    let who = match e.origin.as_str() {
        "self_unknown" => format!("我 → {}    ·    发送途径待核实", e.conversation),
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
    Event {
        task: None,
        at: e.at.get(..19).unwrap_or(&e.at).replace('T', " "),
        key: format!("ding/{}", e.key),
        who: format!("钉钉    ·    {who}"),
        text: crate::modules::display_text(&crate::ding_links::clean(&e.content)),
    }
}
fn labelled(e: shanhe_archive::Entry, org: String, card: Option<i64>, stage: i64) -> Event {
    let state = card_state(&e.card_status);
    let location = if stage == 0 {
        String::new()
    } else {
        format!("历史批次 {stage} · ")
    };
    let badge = card.map_or_else(
        || "无关联卡".into(),
        |id| format!("{location}卡 #{id} · {state}"),
    );
    let original_time =
        e.at.strip_suffix("+08:00")
            .unwrap_or(&e.at)
            .replace('T', " ");
    let mut v = communication(e);
    v.at = original_time;
    if !org.is_empty() {
        v.who.push_str(&format!(" · {org}"));
    }
    v.who.push_str(&format!(" · {badge}"));
    v
}
fn card_state(status: &str) -> &str {
    match status {
        "pending" => "待处理",
        "ignored" => "已忽略",
        "todo" => "已转待办",
        "replied" => "已回复",
        "" => "状态未知",
        _ => "状态未知",
    }
}
// Material references use the same verified scope as the diary. No raw
// names, profile IDs, server card numbers or neighbouring bodies are added.
fn linked(h: shanhe_archive::ContextLine, summary: bool) -> Result<Event> {
    let reference = h.thread()?;
    let mut tags = vec![];
    if let Some(key) = reference {
        tags.push(format!("会话 C{}", &key[..if summary { 18 } else { 8 }]));
    } else {
        tags.push("单独显示".to_string());
    }
    if summary {
        tags.push(
            match h.item.origin.as_str() {
                "reply_sent" => "工作台回复已发送",
                "reply_failed" => "回复失败",
                "reply_unconfirmed" => "回复待确认",
                "self_direct" | "self_unknown" | "self_refetched_card_unlinked" => "本人发言",
                "other_user" => "收到",
                _ => "沟通",
            }
            .into(),
        );
        tags.push(card_state(&h.item.card_status).into());
    }
    if h.confirmed_echo {
        tags.push("与工作台回复为同一次发送".into());
    }
    if let Some(r) = h
        .relation
        .as_ref()
        .filter(|r| !summary || r.at.get(..10) == h.item.at.get(..10))
    {
        let cross = (r.stage, r.card) != (h.stage, h.card);
        if r.quoted || cross || r.gap {
            let kind = if r.quoted {
                "引用"
            } else {
                "同会话前条"
            };
            let target = if summary {
                if cross {
                    "跨卡 ".to_owned()
                } else {
                    String::new()
                }
            } else {
                r.card.map_or(String::new(), |id| {
                    if r.stage == 0 {
                        format!("卡 #{id} ")
                    } else {
                        format!("历史批次 {} 卡 #{id} ", r.stage)
                    }
                })
            };
            let at =
                r.at.strip_suffix("+08:00")
                    .unwrap_or(&r.at)
                    .replace('T', " ");
            // Summary links are same-day only. The report already carries the
            // date, so avoid a redundant long numeric prefix in the excerpt.
            let at = if summary {
                at.get(11..19).unwrap_or("时间未知")
            } else {
                at.as_str()
            };
            tags.push(format!("{kind} {target}{} {}", at, card_state(&r.state)));
            if r.gap {
                tags.push("间隔超 30 分钟".into());
            }
        }
    }
    let mut e = labelled(h.item, h.org, h.card, h.stage);
    if summary {
        e.text = format!("{} · {}", tags.join(" · "), e.text);
    } else {
        e.who.push_str(&format!(" · {}", tags.join(" · ")));
    }
    Ok(e)
}
fn contextual(db: &Archive, q: &str, limit: u32, offset: u32) -> Result<Vec<Event>> {
    let rows = db.conversation_page(q, limit, offset)?;
    // PAGE + 1 includes the pagination sentinel. Only suppress excerpts
    // whose full text actually appears on this page.
    let visible: std::collections::HashMap<_, _> = rows
        .iter()
        .take(PAGE as usize)
        .enumerate()
        .map(|(i, row)| (row.hit.item.key.clone(), i))
        .collect();
    let mut events = vec![];
    for (index, row) in rows.into_iter().enumerate() {
        let location = (row.hit.stage, row.hit.card);
        let mut e = linked(row.hit, false)?;
        let quoted = row.quoted.as_ref().map(|v| v.item.key.clone());
        for (label, adjacent) in [
            ("引用原文", row.quoted.map(|v| (v, false))),
            ("前一条", row.before),
            ("后一条", row.after),
        ] {
            let Some((other, gap)) = adjacent else {
                continue;
            };
            if label != "引用原文" && quoted.as_ref() == Some(&other.item.key) {
                continue;
            }
            if let Some(&at) = visible.get(&other.item.key) {
                // Within the same page, show each original just once.
                if label == "前一条" {
                    if gap {
                        e.text
                            .push_str("\r\n    ↳ 与前一条间隔超过 30 分钟，可能是另一段对话");
                    } else if index.abs_diff(at) == 1 {
                        if location != (other.stage, other.card) {
                            e.text.push_str("\r\n    ↳ 同一会话 · 前一条来自另一张卡");
                        }
                    } else {
                        e.text
                            .push_str(&format!("\r\n    ↳ 同一会话的前一条见本页第 {} 条", at + 1));
                    }
                }
                continue;
            }
            let v = labelled(other.item, other.org, other.card, other.stage);
            let mut excerpt = v
                .text
                .chars()
                .take(72)
                .collect::<String>()
                .replace(['\r', '\n'], " ");
            if v.text.chars().nth(72).is_some() {
                excerpt.push('…');
            }
            let hint = if gap {
                " · 间隔超过 30 分钟，可能是另一段对话"
            } else {
                ""
            };
            e.text.push_str(&format!(
                "\r\n    ↳ {label}  {}   {}{hint}\r\n       {excerpt}",
                v.at, v.who
            ));
        }
        events.push(e);
    }
    Ok(events)
}
fn codex(e: crate::codex_diary::Entry) -> Event {
    Event {
        task: None,
        at: e.at,
        key: format!("codex/{}", e.id),
        who: format!("Codex    ·    {}    ·    {}", e.project, e.kind),
        text: format!("{}\r\n{}", e.title, e.text),
    }
}
fn ro(p: &Path) -> Result<Connection> {
    let db = Connection::open_with_flags(p, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    db.busy_timeout(std::time::Duration::from_millis(300))?;
    Ok(db)
}
fn task_db(file: &Path) -> Result<Connection> {
    let root = file
        .ancestors()
        .nth(3)
        .ok_or_else(|| anyhow::anyhow!("任务路径不可用"))?;
    let db = ro(&root
        .join("production/desktop_demo_tasks_rw_01")
        .join(crate::isolation::PROD_RW_FILE))?;
    ensure!(
        db.query_row(
            "SELECT client='desktop_demo_tasks_rw_01' AND origin=?1 FROM sandbox WHERE k=1",
            [crate::isolation::PROD],
            |r| r.get::<_, bool>(0)
        )?,
        "任务来源无效"
    );
    Ok(db)
}
fn task_events(
    db: &Connection,
    q: &str,
    from: &str,
    through: &str,
    cap: Option<u32>,
) -> Result<Vec<Event>> {
    // A pre-upgrade task file is readable but has no recorded events yet.
    if !db.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='table' AND name='task_events')",
        [],
        |r| r.get::<_, bool>(0),
    )? {
        return Ok(vec![]);
    }
    let mut st = db.prepare(
        "SELECT e.seq,e.at,e.kind,e.title,e.detail,e.source_at IS NULL,coalesce(c.title,''),e.list,e.id
         FROM task_events e LEFT JOIN catalog c USING(list)
         WHERE e.at BETWEEN ?1||' 00:00:00' AND ?2||' 23:59:59'
         ORDER BY e.at DESC,e.seq DESC",
    )?;
    let mut rows = st.query([from, through])?;
    let mut result = vec![];
    while let Some(row) = rows.next()? {
        let seq: i64 = row.get(0)?;
        let kind: String = row.get(2)?;
        let mut text: String = row.get(3)?;
        let detail: String = row.get(4)?;
        let list: String = row.get(6)?;
        let mut who = format!("Google Tasks    ·    {kind}");
        if !list.is_empty() {
            who.push_str(&format!(" · {list}"));
        }
        let task = links::Task::new(row.get(7)?, row.get(8)?, &kind, false)?;
        who.push_str(&format!(" · 任务 {}", task.reference));
        if row.get::<_, bool>(5)? {
            who.push_str(" · 本机观察时间");
        } else if kind == "首次发现" {
            who.push_str(" · 远端更新时间");
        }
        if !detail.is_empty() {
            text.push_str(&format!("    ·    {detail}"));
        }
        let event = Event {
            task: Some(task),
            at: row.get(1)?,
            key: format!("tasks/event/{:019}", i64::MAX.saturating_sub(seq)),
            who,
            text,
        };
        if event.matches(q) {
            result.push(event);
            if cap.is_some_and(|n| result.len() >= n as usize) {
                break;
            }
        }
    }
    Ok(result)
}
// P1 timestamps describe delivery attempts. P2's done bit is a current
// remote state only. Never turn due dates, watermarks or imports into events.
fn deliveries(db: &Connection, tasks: Option<&Connection>, q: &str) -> Result<Vec<Event>> {
    let linked = links::verified(db, tasks)?;
    let mut stmt=db.prepare(
        "WITH evidence AS (
          SELECT epoch,key,json_extract(body,'$.title') title,json_extract(body,'$.sync_status') state,
            json_extract(body,'$.google_tasklist_id') list,json_extract(body,'$.google_task_id') task,
            nullif(json_extract(body,'$.last_attempt_at'),'') attempt,
            json_extract(body,'$.updated_at') updated
          FROM diary_records WHERE kind='todos'
        ) SELECT epoch,key,ifnull(title,''),ifnull(state,''),ifnull(list,''),ifnull(task,''),
          strftime('%Y-%m-%d %H:%M:%S',coalesce(attempt,updated),'+8 hours'),attempt IS NOT NULL
          FROM evidence WHERE coalesce(attempt,updated) GLOB '????-??-??T??:??:??*'
          AND (substr(coalesce(attempt,updated),-1)='Z' OR substr(coalesce(attempt,updated),-6,1) IN ('+','-'))")?;
    let mut lookup = tasks
        .map(|t| {
            t.prepare(
                "SELECT done FROM tasks JOIN baseline USING(list) WHERE list=?1 AND id=?2
         AND NOT deleted AND available AND mark IS NOT NULL",
            )
        })
        .transpose()?;
    let mut result = vec![];
    let mut rows = stmt.query([])?;
    while let Some(row) = rows.next()? {
        let Some(at) = row.get::<_, Option<String>>(6)? else {
            continue;
        };
        let state: String = row.get(3)?;
        let list: String = row.get(4)?;
        let task: String = row.get(5)?;
        let status = match state.as_str() {
            "synced" if !task.is_empty() => "已投递",
            "failed" | "error" => "投递失败",
            _ => "投递待确认",
        };
        let mut label = if row.get::<_, bool>(7)? {
            format!("投递尝试 · {status}")
        } else {
            format!("记录更新 · {status}")
        };
        let mut evidence = None;
        if status == "已投递" && linked.contains(&(list.clone(), task.clone())) {
            let matched = links::Task::new(list.clone(), task.clone(), status, true)?;
            label.push_str(&format!(" · 任务 {}", matched.reference));
            evidence = Some(matched);
            if let Some(s) = lookup.as_mut() {
                use rusqlite::OptionalExtension;
                if let Some(done) = s
                    .query_row((&list, &task), |r| r.get::<_, bool>(0))
                    .optional()?
                {
                    label.push_str(if done {
                        " · 当前已完成"
                    } else {
                        " · 当前未完成"
                    });
                }
            }
        }
        if status == "已投递" && evidence.is_none() {
            label.push_str(" · 关联待核实");
        }
        let event = Event {
            task: evidence,
            at,
            key: format!(
                "tasks/{}/{}",
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?
            ),
            who: format!("Google Tasks    ·    {label}"),
            text: row.get(2)?,
        };
        if event.matches(q) {
            result.push(event);
        }
    }
    Ok(result)
}
fn load(path: Option<&Path>, req: Request) -> Page {
    let mut events = Vec::new();
    let mut info = Vec::new();
    let q = req.query.to_lowercase();
    let tasks = matches!(req.view, 0 | 6);
    let code = matches!(req.view, 0 | 7);
    if let Some(file) = path {
        if tasks {
            let local = task_db(file).ok();
            if let Some(db) = &local {
                match task_events(
                    db,
                    &q,
                    "0001-01-01",
                    "9999-12-31",
                    Some(req.offset.saturating_add(PAGE + 1)),
                ) {
                    Ok(list) => events.extend(list),
                    Err(_) => info.push("任务历史暂不可用"),
                }
            }
            if local.is_none() {
                info.push("任务状态不可用");
            }
            match ro(file).and_then(|db| {
                ensure!(
                    db.query_row(
                        "SELECT EXISTS(SELECT 1 FROM progress WHERE slot='live')",
                        [],
                        |r| r.get::<_, bool>(0)
                    )?,
                    "等待归档"
                );
                deliveries(&db, local.as_ref(), &q)
            }) {
                Ok(list) => events.extend(list),
                Err(_) => info.push("投递记录不可用"),
            }
        }
        if code {
            match crate::codex_diary::recent(500) {
                Ok(entries) => {
                    events.extend(entries.into_iter().map(codex).filter(|e| e.matches(&q)))
                }
                Err(_) => info.push("Codex 暂不可用或已暂停"),
            }
        }
    } else {
        for (enabled, who, text, at) in [
            (
                tasks,
                "Google Tasks · 已投递 · 当前已完成",
                "校对示例课程表",
                "2026-12-23 15:20:00",
            ),
            (
                code,
                "Codex · 示例项目 · 讨论",
                "讨论课程表的展示方式",
                "2026-12-23 14:00:00",
            ),
        ] {
            let e = Event {
                task: None,
                at: at.into(),
                key: who.into(),
                who: who.into(),
                text: text.into(),
            };
            if enabled && e.matches(&q) {
                events.push(e);
            }
        }
    }
    let mut skip = req.offset;
    if req.view <= 5 {
        let source = JOURNAL_VIEWS.get(req.view).map_or(Origin::All, |v| v.1);
        let start = req.offset.saturating_sub(events.len() as u32);
        let ding = (|| -> Result<Vec<Event>> {
            let db = if let Some(p) = path {
                Archive::reader(p)?
            } else {
                shanhe_archive::demo::wire_journal()?.0
            };
            ensure!(db.committed()?.is_some(), "等待同步");
            if req.view == 5 {
                return contextual(&db, &req.query, PAGE + 1, req.offset);
            }
            let mut remaining = req.offset - start + PAGE + 1;
            let mut rows = Vec::new();
            while remaining > 0 {
                let limit = remaining.min(500);
                if req.view == 0 {
                    let page =
                        db.conversation_page(&req.query, limit, start + rows.len() as u32)?;
                    let n = page.len() as u32;
                    for h in page {
                        rows.push(linked(h.hit, false)?);
                    }
                    if n < limit {
                        break;
                    }
                    remaining -= n;
                    continue;
                }
                let page =
                    db.recent_communications(&req.query, source, limit, start + rows.len() as u32)?;
                let n = page.len() as u32;
                rows.extend(page.into_iter().map(communication));
                if n < limit {
                    break;
                }
                remaining -= limit;
            }
            Ok(rows)
        })();
        match ding {
            Ok(rows) => {
                // At most events.len() non-DingTalk rows can precede the requested page.
                skip -= start;
                events.extend(rows);
            }
            Err(_) => info.push("钉钉等待同步或读取失败"),
        }
    }
    let note = if !info.is_empty() {
        info.join(" · ")
    } else if req.view == 5 {
        "钉钉 · 前后文仅供参考，不计入检索条数".into()
    } else if req.view == 6 {
        "仅计已同步变更 · 首次发现和观察时间另标".into()
    } else if req.view == 7 {
        "北京时间 · 仅检索最近 500 条可用项目记录".into()
    } else if code {
        "北京时间 · Codex 最近 500 条 · 待办含投递及已同步变更".into()
    } else {
        "北京时间 · 按发生时间倒序".into()
    };
    page(events, skip, note, req.view == 5)
}
fn page(mut events: Vec<Event>, skip: u32, info: String, ordered: bool) -> Page {
    // Conversation pages already have a stable order from SQLite, including
    // their extra pagination row. Keep page references tied to that order.
    if !ordered {
        events.sort_by(|a, b| b.at.cmp(&a.at).then_with(|| a.key.cmp(&b.key)));
    }
    let mut it = events.into_iter().skip(skip as usize);
    let mut text = String::new();
    let mut count = 0;
    for e in it.by_ref().take(PAGE as usize) {
        text.push_str(&format!("{}    {}\r\n{}\r\n\r\n", e.at, e.who, e.text));
        count += 1;
    }
    if count == 0 {
        text = "当前可用记录中没有匹配项".into();
    }
    Page {
        text,
        info,
        count,
        more: it.next().is_some(),
    }
}
pub(super) struct Feed {
    path: Option<PathBuf>,
    running: Option<Receiver<Page>>,
    queued: Option<(Request, Option<String>)>,
    export_date: Option<String>,
    work_date: Option<String>,
}
impl Feed {
    pub(super) fn new(path: Option<PathBuf>) -> Self {
        Self {
            path,
            running: None,
            queued: None,
            export_date: None,
            work_date: None,
        }
    }
    fn start(&mut self, req: Request, day: Option<String>) -> Result<()> {
        if self.running.is_some() {
            self.queued = Some((req, day));
            return Ok(());
        }
        let path = self.path.clone();
        let (tx, rx) = mpsc::channel();
        std::thread::Builder::new()
            .name("diary-read".into())
            .spawn(move || {
                let result = if req.view == WECHAT {
                    wechat::load(day.as_deref().unwrap_or_default(), req)
                } else {
                    load(path.as_deref(), req)
                };
                let _ = tx.send(result);
            })?;
        self.running = Some(rx);
        Ok(())
    }
}
impl Pane {
    pub(super) unsafe fn request_diary(&mut self, q: &str) -> Result<()> {
        let day = self.wechat_controls()?;
        if self.view == WECHAT {
            self.set(output::SUMMARY, "工作总结中心")?;
        }
        for (id, name) in JOURNAL_VIEWS
            .iter()
            .enumerate()
            .map(|(i, v)| (VIEW + i, v.0))
            .chain(
                LABELS
                    .iter()
                    .enumerate()
                    .filter(|(i, _)| *i != 3)
                    .map(|(i, v)| (FIRST + i, *v)),
            )
        {
            let selected = if id >= FIRST {
                id - FIRST + 5 == self.view
            } else {
                id - VIEW == self.view
            };
            self.set(id, &format!("{}{name}", if selected { "✓ " } else { "" }))?;
        }
        self.diary.as_mut().unwrap().start(
            Request {
                view: self.view,
                offset: self.offset,
                query: q.into(),
            },
            day,
        )?;
        self.set(STATUS, "正在读取…")?;
        let _ = EnableWindow(self.ctrl(LIST_B), false);
        ensure!(
            SetTimer(self.h, POLL, 80, None) != 0,
            "日记刷新计时器不可用"
        );
        Ok(())
    }
    pub(super) unsafe fn poll_diary(&mut self) -> Result<()> {
        let feed = self.diary.as_mut().unwrap();
        let Some(rx) = &feed.running else {
            return Ok(());
        };
        let result = rx.try_recv();
        if matches!(result, Err(TryRecvError::Empty)) {
            return Ok(());
        }
        feed.running = None;
        if let Some((next, day)) = feed.queued.take() {
            return feed.start(next, day);
        }
        let _ = KillTimer(self.h, POLL);
        let Ok(page) = result else {
            return self.set(STATUS, "日记读取失败");
        };
        self.more = page.more;
        let _ = EnableWindow(self.ctrl(LIST_A), self.offset > 0);
        let _ = EnableWindow(self.ctrl(LIST_B), self.more);
        self.set(INFO, &page.info)?;
        self.set(
            STATUS,
            &format!("第 {} 页 · {} 条", self.offset / PAGE + 1, page.count),
        )?;
        if string(self.ctrl(BODY)) != page.text {
            self.set(BODY, &page.text)?;
            self.send(BODY, EM_SETSEL, 0, 0);
            self.send(BODY, windows::Win32::UI::Controls::EM_SCROLLCARET, 0, 0);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn fixture_sources_and_search() {
        let run = |view, q: &str| {
            load(
                None,
                Request {
                    view,
                    offset: 0,
                    query: q.into(),
                },
            )
        };
        let all = run(0, "");
        assert!(
            all.text.contains("钉钉")
                && all.text.contains("Google Tasks")
                && all.text.contains("Codex")
        );
        assert!(run(6, "校对").text.contains("当前已完成"));
        assert_eq!(run(7, "校对").count, 0);
        assert_eq!(run(7, "示例项目").count, 1);
        assert!(!run(5, "").text.contains("Codex"));
        assert!(run(4, "").text.contains("回复失败") || run(4, "").count == 0);
    }
    #[test]
    fn context_only_in_dingtalk_tab() -> Result<()> {
        let db = shanhe_archive::demo::wire_journal()?.0;
        let full = db.recent_communications("", Origin::All, 100, 0)?;
        let rows = contextual(&db, "", 100, 0)?;
        assert_eq!(rows.len(), full.len());
        assert!(rows.iter().any(|e| e.who.contains("卡 #")));
        assert!(rows.iter().any(|e| e.text.contains("↳ ")));
        assert!(rows
            .iter()
            .all(|e| !e.text.contains("↳ 前一条  ") && !e.text.contains("↳ 后一条  ")));
        assert!((0..rows.len()).any(|offset| {
            contextual(&db, "", 1, offset as u32)
                .unwrap()
                .iter()
                .any(|e| e.text.contains("↳ "))
        }));
        for (e, source) in rows.iter().zip(full) {
            let plain = communication(source);
            assert_eq!(plain.key, e.key);
            assert!(e.text.starts_with(&plain.text));
            assert!(!plain.text.contains("↳ "));
        }
        let run = |view| {
            load(
                None,
                Request {
                    view,
                    offset: 0,
                    query: "".into(),
                },
            )
        };
        assert!(!run(0).text.contains("↳ "));
        let ding = run(5);
        assert!(ding.text.contains("↳ "));
        assert_eq!(ding.count, rows.len().min(PAGE as usize));
        Ok(())
    }
    #[test]
    fn task_delivery_evidence() -> Result<()> {
        let a = Connection::open_in_memory()?;
        let t = Connection::open_in_memory()?;
        a.execute_batch("CREATE TABLE diary_records(epoch,key,kind,body)")?;
        t.execute_batch("CREATE TABLE baseline(list,mark,available); INSERT INTO baseline VALUES('L','ok',1);
        CREATE TABLE tasks(list,id,done,deleted); INSERT INTO tasks VALUES('L','id',1,0),('other','id',0,0),('L','stock',0,0);")?;
        for (k, status, at) in [
            ("1", "synced", "2026-12-31T16:01:02Z"),
            ("2", "failed", "2026-12-31T16:01:02Z"),
            ("3", "synced", ""),
        ] {
            let v = serde_json::json!({"title":"示例","google_task_id":"id","google_tasklist_id":"L","sync_status":status,"last_attempt_at":at,"due_at":"2027-01-02","notes":"不得输出"});
            a.execute(
                "INSERT INTO diary_records VALUES('e',?1,'todos',?2)",
                (k, v.to_string()),
            )?;
        }
        let mut events = deliveries(&a, Some(&t), "示例")?;
        assert_eq!(events.len(), 2);
        assert_eq!(events[0].at, "2027-01-01 00:01:02");
        events.reverse();
        let result = page(events, 0, String::new(), false);
        assert!(result.text.find("关联待核实").unwrap() < result.text.find("投递失败").unwrap());
        assert!(!result.text.contains("当前已完成"));
        assert!(!result.text.contains("不得输出"));
        Ok(())
    }
}

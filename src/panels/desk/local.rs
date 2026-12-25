use super::*;
use rusqlite::{Connection, OpenFlags};
use std::{
    collections::HashMap,
    sync::mpsc::{self, Receiver, TryRecvError},
};
use windows::Win32::UI::Controls::EM_SETREADONLY;

use crate::decision::{self, Action, Outcome};
use serde_json::Value;
use std::collections::HashSet;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};
type Key = (String, String);
type Done = HashSet<(String, String, i64)>;
type Answer = std::result::Result<Outcome, String>;
mod choices;
#[derive(Clone)]
struct Item {
    card: Value,
    key: (String, String),
    title: String,
    meta: String,
    summary: String,
    original: String,
    draft: String,
    index: usize,
    total: usize,
}
enum Loaded {
    Waiting,
    Empty,
    Card(Item),
    Failed,
}
fn line(s: String) -> String {
    s.replace('\0', "")
        .replace("\r\n", "\n")
        .replace('\n', "\r\n")
}
fn read(path: &Path, index: usize, done: &Done) -> Result<Loaded> {
    read_target(path, index, done, None)
}
fn read_target(path: &Path, index: usize, done: &Done, target: Option<&Key>) -> Result<Loaded> {
    ensure!(
        path.file_name() == Some(crate::isolation::PROD_ARCHIVE_FILE.as_ref()),
        "非正式日记库"
    );
    let mut db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    db.busy_timeout(std::time::Duration::from_millis(400))?;
    lookup_archive(&mut db, index, done, target)
}
#[cfg(test)]
fn read_archive(db: &mut Connection, index: usize, done: &Done) -> Result<Loaded> {
    lookup_archive(db, index, done, None)
}
fn lookup_archive(
    db: &mut Connection,
    index: usize,
    done: &Done,
    target: Option<&Key>,
) -> Result<Loaded> {
    let tx = db.transaction()?;
    ensure!(
        tx.query_row(
            "SELECT client='desktop_demo_archive_01' AND origin=?1 FROM sandbox WHERE k=1",
            [crate::isolation::PROD],
            |r| r.get::<_, bool>(0)
        )?,
        "归档来源无效"
    );
    use rusqlite::OptionalExtension;
    let Some(epoch)=tx.query_row("SELECT epoch FROM progress WHERE slot='live' AND snapshot IS NULL
      AND length(epoch)>0 AND length(cursor)>0 AND seq>=0 AND NOT EXISTS(SELECT 1 FROM progress WHERE slot='stage')",
      [],|r|r.get::<_,String>(0)).optional()? else{return Ok(Loaded::Waiting)};
    // Same validation and deletion rules as journal_sync::pending. Never join
    // messages across epochs, even if the server has reused a numeric card ID.
    let mut stmt=tx.prepare("SELECT key,json_type(body,'$.id')='integer' AND json_extract(body,'$.id')>=0
        AND CAST(json_extract(body,'$.id') AS TEXT)=key AND json_type(body,'$.status')='text'
        AND length(trim(json_extract(body,'$.status')))>0,
        json_extract(body,'$.status')='pending' AND NOT coalesce(json_extract(body,'$.is_deleted'),0)
        AND NOT coalesce(json_extract(body,'$.deleted'),0) AND json_extract(body,'$.deleted_at') IS NULL, coalesce(json_extract(body,'$.change_seq'),-1)
        FROM records WHERE stage=0 AND kind='cards' AND body IS NOT NULL
        ORDER BY json_extract(body,'$.last_message_at') DESC,CAST(key AS INTEGER) DESC")?;
    let mut rows = stmt.query([])?;
    let mut keys = vec![];
    while let Some(row) = rows.next()? {
        ensure!(row.get::<_, bool>(1)?, "卡片结构不完整");
        if row.get::<_, bool>(2)? {
            let key = row.get::<_, String>(0)?;
            if !done.contains(&(epoch.clone(), key.clone(), row.get(3)?)) {
                keys.push(key);
            }
        }
    }
    if keys.is_empty() {
        return Ok(Loaded::Empty);
    }
    let total = keys.len();
    let index = if let Some((source, id)) = target {
        ensure!(&epoch == source, "归档批次已变化");
        keys.iter()
            .position(|k| k == id)
            .ok_or_else(|| anyhow::anyhow!("卡片已不在待处理列表"))?
    } else {
        index.min(total - 1)
    };
    let key = &keys[index];
    let body: String = tx.query_row(
        "SELECT body FROM records WHERE stage=0 AND kind='cards' AND key=?",
        [key],
        |r| r.get(0),
    )?;
    let mut card: serde_json::Value = serde_json::from_str(&body)?;
    let field = |k: &str| line(card[k].as_str().unwrap_or_default().to_owned());
    let stamp = |s: String| {
        if s.ends_with("+08:00") {
            s[..s.len() - 6].replace('T', " ")
        } else {
            s
        }
    };
    let meta = [
        field("org_name"),
        field("conversation_title"),
        stamp(field("last_message_at")),
    ]
    .into_iter()
    .filter(|s| !s.is_empty())
    .collect::<Vec<_>>()
    .join("  ·  ");
    let mut messages = tx.prepare(
        "SELECT body,key FROM records WHERE stage=0 AND kind='messages'
      AND CAST(json_extract(body,'$.card_id') AS TEXT)=?1
      ORDER BY json_extract(body,'$.create_time'),CAST(json_extract(body,'$.id') AS INTEGER),key",
    )?;
    let mut rows = messages.query([key])?;
    let mut texts = vec![];
    let mut ids = Vec::new();
    let mut sender_message = Value::Null;
    let mut verified = true;
    let mut isolated = 0;
    let mut sender = Value::Null;
    let mut sender_id = Value::Null;
    while let Some(row) = rows.next()? {
        let m: Value = serde_json::from_str(&row.get::<_, String>(0)?)?;
        let mid = row.get::<_, String>(1)?;
        let same_source = ["org_name", "conversation_id", "profile_id"]
            .iter()
            .all(|k| card[*k].as_str().is_some_and(|v| !v.trim().is_empty()) && m[*k] == card[*k]);
        if !same_source
            || mid.trim().is_empty()
            || m.get("message_id").is_some_and(|id| id != &mid)
            || m["card_id"] != card["id"]
        {
            isolated += 1;
            verified = false;
            continue;
        }
        verified &= m["is_self"].is_boolean() && m["text_content"].is_string();
        ids.push(mid.clone());
        if m["is_self"] == false {
            if card["conversation_type"] == "direct"
                && !sender_id.is_null()
                && sender_id != m["sender_open_dingtalk_id"]
            {
                verified = false;
            }
            sender_message = Value::String(mid);
            sender = m["sender"].clone();
            sender_id = m["sender_open_dingtalk_id"].clone();
        }
        let content = crate::modules::display_text(m["text_content"].as_str().unwrap_or_default());
        texts.push(format!(
            "{}    {}\r\n{}",
            m["sender"].as_str().unwrap_or_default(),
            stamp(m["create_time"].as_str().unwrap_or_default().into()),
            content
        ));
    }
    let title = field("title");
    let summary = field("summary");
    let draft = field("draft_reply");
    verified &= !texts.is_empty()
        && card["message_count"]
            .as_u64()
            .is_none_or(|n| n == texts.len() as u64);
    if isolated > 0 {
        texts.push(format!(
            "有 {isolated} 条消息的归属无法核实，已隔离。请在工作日记中核对。"
        ));
    }
    if !verified {
        sender_message = Value::Null;
        sender = Value::Null;
        sender_id = Value::Null;
    }
    card["_epoch"] = Value::String(epoch.clone());
    card["_message_ids"] = serde_json::json!(ids);
    card["_sender_message_id"] = sender_message;
    card["_verified"] = Value::Bool(verified);
    card["_sender"] = sender;
    card["_sender_id"] = sender_id;
    Ok(Loaded::Card(Item {
        key: (epoch, key.clone()),
        index,
        total,
        title,
        card,
        meta,
        summary,
        original: line(texts.join("\r\n\r\n")),
        draft,
    }))
}

fn unchanged(latest: Result<Loaded>, card: &Value, original: &str) -> bool {
    matches!(latest,Ok(Loaded::Card(c)) if &c.card == card && c.original == original)
}

pub(super) struct Local {
    path: Option<PathBuf>,
    data: Loaded,
    job: Option<Receiver<Loaded>>,
    view: usize,
    drafts: HashMap<(String, String), String>,
    confirmed: Option<usize>,
    offline: bool,
    again: bool,
    titles: HashMap<Key, String>,
    done: Done,
    review: Option<Action>,
    sending: Option<Receiver<Vec<Answer>>>,
    choices: choices::Choices,
    cancel_before_submit: Arc<AtomicBool>,
    hidden: bool,
    notice: String,
    #[cfg(test)]
    simulated: Option<Answer>,
}
impl Local {
    pub(super) fn new(path: Option<&Path>) -> Self {
        Self {
            path: path.map(Path::to_owned),
            data: Loaded::Waiting,
            job: None,
            view: VIEW,
            drafts: HashMap::new(),
            confirmed: None,
            offline: false,
            again: false,
            titles: Default::default(),
            done: Default::default(),
            review: None,
            sending: None,
            choices: Default::default(),
            cancel_before_submit: Arc::default(),
            hidden: false,
            notice: String::new(),
            #[cfg(test)]
            simulated: None,
        }
    }
    fn item(&self) -> Option<&Item> {
        if let Loaded::Card(ref c) = self.data {
            Some(c)
        } else {
            None
        }
    }
    unsafe fn start(&mut self, p: &Pane, index: usize) -> Result<()> {
        let Some(path) = self.path.clone() else {
            return self.render(p);
        };
        let done = self.done.clone();
        let (tx, rx) = mpsc::channel();
        std::thread::Builder::new()
            .name("approval-local".into())
            .spawn(move || {
                let _ = tx.send(read(&path, index, &done).unwrap_or(Loaded::Failed));
            })?;
        ensure!(SetTimer(p.h, POLL, 100, None) != 0, "刷新计时器不可用");
        self.choices.reset_options();
        self.job = Some(rx);
        self.view = VIEW;
        self.render(p)
    }
    fn body(&self) -> String {
        let Some(c) = self.item() else {
            return String::new();
        };
        match self.view {
            DRAFT => self.drafts.get(&c.key).unwrap_or(&c.draft).clone(),
            TODO => self.titles.get(&c.key).unwrap_or(&c.title).clone(),
            ORIGINAL => c.original.clone(),
            _ => c.summary.clone(),
        }
    }
    unsafe fn header(&self, p: &Pane) -> Result<()> {
        let total = self.item().map_or(0, |c| c.total);
        p.set(
            HELP,
            if self.offline {
                "本机归档  ·  离线，仅供查阅"
            } else if self.confirmed == Some(total)
                && matches!(self.data, Loaded::Card(_) | Loaded::Empty)
            {
                "本机归档  ·  已同步"
            } else {
                "本机归档  ·  等待同步核对"
            },
        )
    }
    fn editing(&self) -> bool {
        matches!(self.view, DRAFT | TODO)
            && self.review.is_none()
            && self.choices.report.is_none()
            && self.sending.is_none()
            && self.job.is_none()
    }
    fn can_submit(&self) -> bool {
        !self.hidden
            && self.confirmed.is_some()
            && !self.offline
            && self.item().is_some_and(|c| c.card["_verified"] == true)
    }
    unsafe fn save_text(&mut self, p: &Pane) {
        if !self.editing() {
            return;
        }
        if let Loaded::Card(c) = &self.data {
            let value = string(p.ctrl(BODY));
            let (map, original) = if self.view == TODO {
                (&mut self.titles, &c.title)
            } else {
                (&mut self.drafts, &c.draft)
            };
            if &value == original {
                map.remove(&c.key);
            } else {
                map.insert(c.key.clone(), value);
            }
        }
    }
    unsafe fn count(&self, p: &Pane) -> Result<()> {
        if self.editing() && self.item().is_some() {
            let n = string(p.ctrl(BODY)).replace("\r\n", "\n").chars().count();
            let (label, max) = if self.view == TODO {
                ("标题", 200)
            } else {
                ("回复", 4000)
            };
            p.set(STATUS, &format!("{label}    {n} / {max} 字"))?;
        }
        Ok(())
    }
    unsafe fn render(&self, p: &Pane) -> Result<()> {
        let loading = self.job.is_some();
        let submitting = self.sending.is_some();
        let report = self.choices.report.is_some();
        let review = self.review.is_some() || report;
        let c = self.item().filter(|_| !loading);
        let ready = c.is_some() && !review && !submitting;
        let recipient = c.and_then(|c| decision::recipient(&c.card));
        let allowed = self.can_submit();
        self.header(p)?;
        self.extra_controls(p)?;
        for (id, label) in [(VIEW, "摘要"), (ORIGINAL, "消息原文"), (DRAFT, "回复草稿")] {
            let _ = EnableWindow(p.ctrl(id), ready);
            p.set(
                id,
                &format!("{}{label}", if self.view == id { "✓  " } else { "" }),
            )?;
        }
        for (id, ok) in [
            (LIST_A, ready && c.is_some_and(|v| v.index > 0)),
            (LIST_B, ready && c.is_some_and(|v| v.index + 1 < v.total)),
        ] {
            let _ = EnableWindow(p.ctrl(id), ok);
        }
        p.set(
            REPLY,
            if self.view == DRAFT {
                "复核回复"
            } else {
                "回复"
            },
        )?;
        p.set(
            TODO,
            if self.view == TODO {
                "复核待办"
            } else {
                "转待办"
            },
        )?;
        p.set(
            COPY,
            match self.view {
                DRAFT => "复制草稿",
                ORIGINAL => "复制原文",
                TODO => "复制标题",
                _ => "复制摘要",
            },
        )?;
        for (id, ok) in [
            (REFRESH, !loading),
            (COPY, ready),
            (IGNORE, ready && allowed),
            (TODO, ready && allowed),
            (REPLY, ready && allowed && recipient.is_some()),
            (CONFIRM, allowed && !submitting),
            (CANCEL, !submitting),
        ] {
            let visible = review == matches!(id, CONFIRM | CANCEL) && !(report && id == CONFIRM);
            let _ = ShowWindow(p.ctrl(id), if visible { SW_SHOWNA } else { SW_HIDE });
            let _ = EnableWindow(p.ctrl(id), visible && ok);
        }
        let editing = self.editing() && c.is_some();
        p.send(BODY, EM_SETREADONLY, (!editing) as usize, 0);
        let mut status = String::new();
        let mut hint = "本机只读归档 · 同步后更新".to_owned();
        let body = if let Some(text) = &self.choices.report {
            p.set(CANCEL, "返回列表")?;
            status = "逐卡处理结果".into();
            hint = "未成功的卡片仍保留，返回后请同步核对。".into();
            text.clone()
        } else if loading {
            "正在读取本机归档…".into()
        } else if let Some(c) = c {
            status = format!("待处理    {} / {} 张", c.index + 1, c.total);
            let title = if c.title.is_empty() {
                "待处理消息"
            } else {
                &c.title
            };
            if let Some(action) = &self.review {
                let (confirm,preview)=match action{
                    Action::Category(code)=>("确认改分类",self.choices.category_review(c,code)),
                    Action::IgnoreLow=>("确认低优忽略",self.choices.review()),
                    Action::Reply(text)=>("确认发送",format!("收件人    {}\r\n\r\n回复正文\r\n\r\n{}",recipient.as_deref().unwrap_or("无法确认"),line(text.clone()))),
                    Action::Todo(text)=>("确认转待办",format!("新建 Google Tasks 待办\r\n\r\n标题    {text}\r\n\r\n来源    {title}\r\n{}",c.meta)),
                    Action::Ignore=>("确认忽略",format!("将从待处理列表移除此消息\r\n\r\n{title}\r\n{}\r\n\r\n忽略消息不代表同意或驳回 OA 审批。",c.meta)),
                };
                p.set(
                    CONFIRM,
                    if submitting {
                        "正在提交…"
                    } else {
                        confirm
                    },
                )?;
                p.set(
                    CANCEL,
                    if matches!(
                        action,
                        Action::Ignore | Action::IgnoreLow | Action::Category(_)
                    ) {
                        "取消"
                    } else {
                        "返回修改"
                    },
                )?;
                hint = if submitting {
                    "已提交请求，正在等待结果，请勿重复操作。"
                } else {
                    "请逐项核对。只有点击确认按钮才会提交。 "
                }
                .into();
                status = if submitting {
                    "正在提交"
                } else {
                    "请核对操作"
                }
                .into();
                format!("\r\n{preview}")
            } else if editing {
                hint = if self.view == TODO {
                    "编辑单行待办标题，再点「复核待办」。".into()
                } else if let Some(target) = &recipient {
                    format!("回复给 {target} · 编辑后点「复核回复」")
                } else {
                    "审批助手或收件人无法核实，仅可编辑和复制草稿。".into()
                };
                self.body()
            } else {
                let raw = self.body();
                let content = if raw.is_empty() {
                    if self.view == ORIGINAL {
                        "本机尚无关联原文"
                    } else {
                        "本卡片暂无摘要"
                    }
                } else {
                    &raw
                };
                hint = if !allowed {
                    "当前仅供查阅，请先同步并核对卡片来源。"
                } else if recipient.is_none() {
                    "审批助手或收件人无法核实，不能直接回复。可转待办或忽略。"
                } else {
                    "回复、转待办和忽略仅处理工作台消息，不办理 OA 审批。"
                }
                .into();
                format!("\r\n{title}\r\n{}\r\n\r\n{content}", c.meta)
            }
        } else {
            match self.data {
                Loaded::Empty if self.confirmed == Some(0) => "当前没有待处理卡片",
                Loaded::Empty => "本机暂无待处理卡片，等待同步核对。",
                Loaded::Failed => "本机归档读取或校验失败，请稍后刷新。",
                _ => "归档尚未就绪，请等待同步完成。",
            }
            .into()
        };
        p.set(STATUS, &status)?;
        p.set(BODY, &body)?;
        p.send(BODY, EM_SETSEL, 0, 0);
        self.count(p)?;
        p.set(
            HINT,
            if self.notice.is_empty() {
                &hint
            } else {
                &self.notice
            },
        )
    }
    unsafe fn submit(&mut self, p: &Pane) -> Result<()> {
        if !self.can_submit() {
            return Ok(());
        }
        let (Some(action), Some(c), Some(path)) =
            (self.review.clone(), self.item(), self.path.clone())
        else {
            return Ok(());
        };
        let batch = matches!(action, Action::IgnoreLow);
        if let Action::Category(code) = &action {
            ensure!(
                self.choices.may_change(c, code),
                "分类选项已失效，请重新刷新"
            );
        }
        let selected = if batch {
            ensure!(
                self.choices.valid_batch(&c.key.0),
                "请重新勾选 1 至 8 张低优卡片"
            );
            self.choices.selected.clone()
        } else {
            vec![c.clone()]
        };
        self.choices.loading = None;
        self.cancel_before_submit = Arc::default();
        let cancelled = self.cancel_before_submit.clone();
        let done = self.done.clone();
        let (tx, rx) = mpsc::channel();
        #[cfg(test)]
        let simulated = self.simulated.take();
        ensure!(
            SetTimer(p.h, POLL, 100, None) != 0,
            "无法获取操作结果，未提交"
        );
        let spawned = std::thread::Builder::new()
            .name("approval-submit".into())
            .spawn(move || {
                let result = choices::serial(
                    &selected,
                    &action,
                    &cancelled,
                    |c| {
                        unchanged(
                            read_target(&path, c.index, &done, batch.then_some(&c.key)),
                            &c.card,
                            &c.original,
                        )
                    },
                    |c, action| {
                        #[cfg(test)]
                        {
                            let _ = (c, action);
                            simulated
                                .clone()
                                .unwrap_or_else(|| Err("合成测试未指定结果".into()))
                        }
                        #[cfg(not(test))]
                        decision::submit(c.card.clone(), action)
                    },
                );
                let _ = tx.send(result);
            });
        if let Err(e) = spawned {
            let _ = KillTimer(p.h, POLL);
            return Err(e.into());
        }
        self.sending = Some(rx);
        self.render(p)
    }
    unsafe fn poll_answer(&mut self, p: &Pane) -> Result<()> {
        let result = match self.sending.as_ref().unwrap().try_recv() {
            Ok(result) => result,
            Err(TryRecvError::Empty) => return Ok(()),
            Err(_) => vec![Err("未收到提交结果，请先核对同步状态，勿重复操作。".into())],
        };
        let _ = KillTimer(p.h, POLL);
        if matches!(self.review, Some(Action::IgnoreLow)) {
            self.finish_batch(result);
            self.render(p)?;
            if !self.hidden {
                let _ = SetFocus(p.ctrl(CANCEL));
            }
            return Ok(());
        }
        let result = result
            .into_iter()
            .next()
            .unwrap_or_else(|| Err("没有已确认的卡片，未提交。".into()));
        if let Some(index) = self.resolve(result) {
            return self.start(p, index);
        }
        self.render(p)?;
        if !self.hidden && self.editing() {
            let _ = SetFocus(p.ctrl(BODY));
        }
        Ok(())
    }
    fn resolve(&mut self, result: Answer) -> Option<usize> {
        self.sending = None;
        let category = matches!(self.review.take(), Some(Action::Category(_)));
        match result {
            Ok(Outcome::Submitted(msg)) => {
                self.notice = msg;
                let Loaded::Card(c) = std::mem::replace(&mut self.data, Loaded::Waiting) else {
                    return None;
                };
                self.choices.selected.retain(|s| s.key != c.key);
                if category {
                    return Some(c.index);
                }
                self.drafts.remove(&c.key);
                self.titles.remove(&c.key);
                self.done.insert((
                    c.key.0,
                    c.key.1,
                    c.card["change_seq"].as_i64().unwrap_or(-1),
                ));
                Some(c.index)
            }
            // A successful lookup covers only the prior operation. The card
            // may have reopened with new messages in the meantime.
            Ok(Outcome::Recovered(msg)) | Err(msg) => {
                self.notice = msg;
                None
            }
        }
    }
    unsafe fn act(&mut self, p: &Pane, id: usize) -> Result<()> {
        if self.sending.is_some() {
            return if id == POLL {
                self.poll_answer(p)
            } else {
                Ok(())
            };
        }
        if id == POLL && self.choices.loading.is_some() {
            return self.poll_options(p);
        }
        if id == POLL {
            let Some(rx) = &self.job else { return Ok(()) };
            let result = match rx.try_recv() {
                Ok(v) => v,
                Err(TryRecvError::Empty) => return Ok(()),
                Err(_) => Loaded::Failed,
            };
            self.job = None;
            let _ = KillTimer(p.h, POLL);
            self.data = result;
            if std::mem::take(&mut self.again) {
                return self.start(p, self.item().map_or(0, |c| c.index));
            }
            self.begin_options(p);
            return self.render(p);
        }
        if self.job.is_some() || self.hidden {
            return Ok(());
        }
        if self.choices.report.is_some() {
            if id == CANCEL {
                self.choices.report = None;
                return self.start(p, 0);
            }
            return Ok(());
        }
        if id == COUNT {
            return self.count(p);
        }
        if self.review.is_some() {
            if id == CONFIRM {
                return self.submit(p);
            }
            if id != CANCEL {
                return Ok(());
            }
            self.review = None;
            self.render(p)?;
            let _ = SetFocus(p.ctrl(BODY));
            return Ok(());
        }
        self.save_text(p);
        if matches!(id, CONFIRM | CANCEL) {
            return Ok(());
        }
        self.notice.clear();
        if id == REFRESH {
            return self.start(p, 0);
        }
        if id == CLEAR {
            self.choices.selected.clear();
            return self.render(p);
        }
        if matches!(id, CATEGORY | LOW | BATCH) {
            return self.choose(p, id);
        }
        let Some(c) = self.item() else { return Ok(()) };
        if matches!(id, REPLY | TODO | IGNORE) && !self.can_submit() {
            return p.set(HINT, "请先刷新同步并核对来源。");
        }
        match id {
            LIST_A if c.index > 0 => return self.start(p, c.index - 1),
            LIST_B if c.index + 1 < c.total => return self.start(p, c.index + 1),
            VIEW..=DRAFT if self.view != id => self.view = id,
            REPLY if decision::recipient(&c.card).is_none() => {
                return p.set(HINT, "无法核实收件人，不能直接回复。")
            }
            REPLY if self.view != DRAFT => self.view = DRAFT,
            TODO if self.view != TODO => self.view = TODO,
            REPLY | TODO => {
                let raw = self.body().replace("\r\n", "\n");
                let text = raw.trim().to_owned();
                if id == TODO
                    && (text.is_empty()
                        || text.chars().count() > 200
                        || text.contains(['\n', '\r']))
                {
                    return p.set(HINT, "请填写 1 至 200 字的单行待办标题。");
                }
                if id == REPLY && (text.is_empty() || text.chars().count() > 4000) {
                    return p.set(HINT, "请填写 1 至 4000 字的回复正文。");
                }
                self.review = Some(if id == TODO {
                    Action::Todo(text)
                } else {
                    Action::Reply(text)
                });
            }
            IGNORE => self.review = Some(Action::Ignore),
            COPY => {
                let text = self.body();
                if text.is_empty() {
                    return p.set(HINT, "当前内容为空，未复制。");
                }
                p.set(ADDRESS, &text)?;
                p.send(ADDRESS, EM_SETSEL, 0, -1);
                p.send(ADDRESS, WM_COPY, 0, 0);
                p.set(ADDRESS, "")?;
                return p.set(HINT, "已请求复制当前内容 · 未发送任何消息。");
            }
            _ => return Ok(()),
        }
        self.render(p)?;
        if self.review.is_some() {
            let _ = SetFocus(p.ctrl(CANCEL));
        } else if self.editing() {
            let _ = SetFocus(p.ctrl(BODY));
            p.send(
                BODY,
                EM_SETSEL,
                if self.view == TODO { 0 } else { usize::MAX },
                -1,
            );
        }
        Ok(())
    }
}
impl Pane {
    pub(in crate::panels) fn desk_submitting(&self) -> bool {
        self.desk
            .as_ref()
            .and_then(|d| d.local.as_ref())
            .is_some_and(|l| l.sending.is_some())
    }
    pub(in crate::panels) fn suspend_desk(&mut self) -> bool {
        let Some(mut local) = self.desk.as_mut().and_then(|d| d.local.take()) else {
            return false;
        };
        unsafe {
            local.save_text(self);
            local.cancel_before_submit.store(true, Ordering::Release);
            local.hidden = true;
            if local.sending.is_none() {
                local.review = None;
            }
            let _ = ShowWindow(self.h, SW_HIDE);
        }
        self.desk.as_mut().unwrap().local = Some(local);
        true
    }
    pub(in crate::panels) unsafe fn resume_desk(&mut self) {
        let Some(mut local) = self.desk.as_mut().and_then(|d| d.local.take()) else {
            return;
        };
        if local.hidden {
            local.hidden = false;
            if local.sending.is_none()
                && local.job.is_none()
                && !local.editing()
                && local.choices.report.is_none()
            {
                let _ = local.start(self, local.item().map_or(0, |c| c.index));
            } else {
                let _ = local.render(self);
            }
        }
        self.desk.as_mut().unwrap().local = Some(local);
    }
    #[cfg(test)]
    pub(in crate::panels) fn test_card(&self) -> Value {
        self.desk
            .as_ref()
            .unwrap()
            .local
            .as_ref()
            .unwrap()
            .item()
            .unwrap()
            .card
            .clone()
    }
    #[cfg(test)]
    pub(in crate::panels) fn mock_decision(&mut self, result: std::result::Result<String, String>) {
        self.desk
            .as_mut()
            .unwrap()
            .local
            .as_mut()
            .unwrap()
            .simulated = Some(result.map(Outcome::Submitted));
    }
    pub(in crate::panels) unsafe fn archive_status(
        &mut self,
        total: Option<usize>,
        label: &str,
        refresh: bool,
    ) -> Result<()> {
        let Some(mut local) = self.desk.as_mut().and_then(|d| d.local.take()) else {
            return Ok(());
        };
        let reconnected = local.confirmed.is_none() && total.is_some();
        local.confirmed = total;
        local.offline = total.is_none() && label.contains("离线");
        if total.is_none() {
            // The check can still be waiting for a SQLite reader. Once the
            // request has gone out, always process its actual result.
            local.cancel_before_submit.store(true, Ordering::Release);
        }
        let result = if local.sending.is_some() || local.hidden || local.choices.report.is_some() {
            local.header(self)
        } else if total.is_none() && local.review.is_some() {
            // Never save the read-only confirmation preview into the draft.
            local.review = None;
            local.render(self)
        } else if refresh && local.job.is_some() {
            local.again = true;
            local.header(self)
        } else if refresh && !local.editing() && local.review.is_none() {
            local.start(self, local.item().map_or(0, |c| c.index))
        } else if refresh && (total.is_none() || reconnected) {
            local.save_text(self);
            local.review = None;
            if reconnected {
                local.begin_options(self);
            }
            local.render(self)
        } else {
            local.header(self).and_then(|_| local.extra_controls(self))
        };
        self.desk.as_mut().unwrap().local = Some(local);
        result
    }
    pub(super) unsafe fn local_desk(&mut self, id: usize) -> Result<()> {
        let mut local = self.desk.as_mut().unwrap().local.take().unwrap();
        let result = local.act(self, id);
        self.desk.as_mut().unwrap().local = Some(local);
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn fixture() -> Result<Connection> {
        let db = Connection::open_in_memory()?;
        db.execute_batch(r#"
            CREATE TABLE sandbox(k,client,origin);
            CREATE TABLE progress(slot,epoch,cursor,seq,snapshot);
            INSERT INTO progress VALUES('live','epoch','epoch:4',4,NULL);
            CREATE TABLE records(stage,kind,key,body);
            INSERT INTO records VALUES
             (0,'cards','1','{"id":1,"status":"pending","org_name":"学校甲","profile_id":"p","conversation_id":"chat","conversation_type":"direct","conversation_title":"示例教师","message_count":1,"change_seq":4}'),
             (0,'messages','a','{"card_id":1,"message_id":"a","id":1,"sender":"示例教师","sender_open_dingtalk_id":"demo","is_self":false,"org_name":"学校甲","profile_id":"p","conversation_id":"chat","text_content":"首次消息","create_time":"2026-12-20T12:00:00+08:00"}');
        "#)?;
        db.execute(
            "INSERT INTO sandbox VALUES(1,'desktop_demo_archive_01',?1)",
            [crate::isolation::PROD],
        )?;
        Ok(db)
    }
    #[test]
    fn recovery_keeps_current_card_and_edits_until_own_success() -> Result<()> {
        let mut local = Local::new(None);
        local.data = read_archive(&mut fixture()?, 0, &local.done)?;
        let key = local.item().unwrap().key.clone();
        local.drafts.insert(key.clone(), "修改后正文".into());
        local.titles.insert(key.clone(), "修改后标题".into());
        for answer in [
            Err("查单中断".into()),
            Ok(Outcome::Recovered("上次操作已核实".into())),
        ] {
            local.review = Some(Action::Ignore);
            assert_eq!(local.resolve(answer), None);
            assert!(local.review.is_none() && local.done.is_empty());
            assert_eq!(local.item().unwrap().key, key);
            assert_eq!(local.drafts[&key], "修改后正文");
            assert_eq!(local.titles[&key], "修改后标题");
        }
        assert_eq!(
            local.resolve(Ok(Outcome::Submitted("本次成功".into()))),
            Some(0)
        );
        assert!(local.item().is_none() && local.done.len() == 1);
        assert!(local.drafts.is_empty() && local.titles.is_empty());
        Ok(())
    }
    #[test]
    fn confirmation_rechecks_original_and_version() -> Result<()> {
        let mut db = fixture()?;
        let done = Done::new();
        let Loaded::Card(c) = read_archive(&mut db, 0, &done)? else {
            panic!()
        };
        assert_eq!(c.card["_verified"], true);
        assert!(unchanged(
            read_archive(&mut db, 0, &done),
            &c.card,
            &c.original
        ));
        db.execute("UPDATE records SET body=json_set(body,'$.text_content','历史补全') WHERE kind='messages'",[])?;
        assert!(!unchanged(
            read_archive(&mut db, 0, &done),
            &c.card,
            &c.original
        ));
        let done = Done::from([("epoch".to_string(), "1".to_string(), 4)]);
        assert!(matches!(read_archive(&mut db, 0, &done)?, Loaded::Empty));
        db.execute(
            "UPDATE records SET body=json_set(body,'$.change_seq',5) WHERE kind='cards'",
            [],
        )?;
        assert!(matches!(read_archive(&mut db, 0, &done)?, Loaded::Card(_)));
        Ok(())
    }
    #[test]
    fn mixed_legacy_card_never_shows_foreign_original_or_target() -> Result<()> {
        for field in ["profile_id", "org_name", "conversation_id", "message_id"] {
            let mut db = fixture()?;
            db.execute("INSERT INTO records SELECT 0,'messages','b',json_set(body,'$.message_id','b',?1,'other','$.text_content','隔离原文') FROM records WHERE kind='messages'",[format!("$.{field}")])?;
            let Loaded::Card(c) = read_archive(&mut db, 0, &Done::new())? else {
                panic!()
            };
            assert_eq!(c.card["_verified"], false);
            assert!(c.card["_sender_id"].is_null() && decision::recipient(&c.card).is_none());
            assert!(
                !c.original.contains("隔离原文")
                    && c.original.contains("已隔离")
                    && c.original.contains("首次消息")
            );
        }
        Ok(())
    }
}

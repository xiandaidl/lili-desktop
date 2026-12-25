//! Desktop card decisions are distinct from both the read-only journal and Google Tasks.
use serde_json::Value;
use std::sync::atomic::{AtomicBool, Ordering};

static RESYNC: AtomicBool = AtomicBool::new(false);
#[cfg(test)]
mod tests;
pub(crate) fn take_resync() -> bool {
    RESYNC.swap(false, Ordering::AcqRel)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Action {
    Ignore,
    IgnoreLow,
    Category(String),
    Todo(String),
    Reply(String),
}

/// A successful lookup of an earlier operation says nothing about the
/// current card revision, or the draft that was just reviewed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Outcome {
    Submitted(String),
    Recovered(String),
}

fn field<'a>(card: &'a Value, k: &str) -> Option<&'a str> {
    card[k]
        .as_str()
        .filter(|s| !s.trim().is_empty() && !s.chars().any(char::is_control))
}

pub(crate) fn recipient(card: &Value) -> Option<String> {
    if card["status"] != "pending" || card["_verified"] != true {
        return None;
    }
    field(card, "profile_id")?;
    field(card, "conversation_id")?;
    let org = field(card, "org_name")?;
    let title = field(card, "conversation_title")?;
    match card["conversation_type"].as_str()? {
        "group" => Some(format!("{org} · 群聊「{title}」")),
        "direct" => {
            let sender = field(card, "_sender")?;
            field(card, "_sender_id")?;
            if [title, sender].iter().any(|s| {
                let key = s.to_lowercase().replace([' ', '　'], "");
                [
                    "审批助手",
                    "oa助手",
                    "机器人",
                    "系统通知",
                    "工作通知",
                    "钉钉通知",
                    "审批通知",
                ]
                .iter()
                .any(|k| key.contains(k))
            }) {
                return None;
            }
            Some(format!("{org} · 私聊「{sender}」"))
        }
        _ => None,
    }
}

use crate::{http::Request, isolation, workbench::Login};
use serde_json::json;
use std::{collections::BTreeSet, fs, path::Path, sync::Mutex};
mod pending;

const CHANGED: &str = "卡片或会话已变化，请刷新并重新核对。";
const UNKNOWN: &str = "结果待核实，已防止重复提交。请刷新或再次确认以查单。";
const LOCAL: &str = "无法记录提交状态，已停止操作。";
static WRITING: Mutex<()> = Mutex::new(());

impl Action {
    fn name(&self) -> &'static str {
        match self {
            Self::Ignore => "ignore",
            Self::IgnoreLow => "ignore-low",
            Self::Category(_) => "category",
            Self::Todo(_) => "todo",
            Self::Reply(_) => "reply",
        }
    }
    fn validate(&self, c: &Value) -> Result<u64, String> {
        let id = c["id"].as_u64().filter(|n| *n > 0).ok_or(CHANGED)?;
        if c["status"] != "pending"
            || c["_verified"] != true
            || ["profile_id", "conversation_id", "updated_at", "_epoch"]
                .iter()
                .any(|k| field(c, k).is_none())
            || ids(&c["_message_ids"]).is_none()
        {
            return Err("卡片来源或消息不完整，已阻止提交。请刷新。".into());
        }
        let valid =
            |s: &str, n| !s.trim().is_empty() && !s.contains('\0') && s.chars().count() <= n;
        match self {
            Self::Todo(title) if !valid(title, 200) => Err("待办标题需为 1 至 200 个字。".into()),
            Self::Reply(text) if !valid(text, 4000) => Err("回复内容需为 1 至 4000 个字。".into()),
            Self::Reply(_) if recipient(c).is_none() => Err("无法核实回复对象，未发送。".into()),
            _ => Ok(id),
        }
    }
    fn check_target(c: &Value, p: &Value) -> Result<(), String> {
        if p["api_version"] != "1"
            || p["ok"] != true
            || p["card_id"] != c["id"]
            || p["epoch_id"] != c["_epoch"]
            || p["status"] != "pending"
            || [
                "profile_id",
                "org_name",
                "conversation_id",
                "conversation_type",
                "conversation_title",
                "updated_at",
                "message_count",
            ]
            .iter()
            .any(|&k| p[k] != c[k])
            || ids(&p["message_ids"]) != ids(&c["_message_ids"])
            || p["message_count"].as_u64() != p["message_ids"].as_array().map(|a| a.len() as u64)
        {
            return Err(CHANGED.into());
        }
        if !p["block_reason"].is_null() || field(p, "version").is_none() {
            return Err("工作台未授权处理该卡片。".into());
        }
        Ok(())
    }
    fn payload(&self, c: &Value, p: &Value) -> Result<Value, String> {
        Self::check_target(c, p)?;
        let allowed = match self {
            Self::Category(code) => {
                c["category_code"] != code.as_str()
                    && available(c, p)?
                        .categories
                        .iter()
                        .any(|(key, _)| key == code)
            }
            Self::IgnoreLow => available(c, p)?.low,
            _ => p[format!("can_{}", self.name())] == true,
        };
        if !allowed {
            return Err("工作台不允许此操作，请刷新并核对消息来源。".into());
        }
        let mut v = json!({"expected_version":field(p,"version").ok_or(CHANGED)?,"expected_updated_at":p["updated_at"]});
        match self {
            Self::Ignore | Self::IgnoreLow => {}
            Self::Category(code) => v["category_code"] = json!(code),
            Self::Todo(title) => v["title"] = json!(title.trim()),
            Self::Reply(text) => {
                let t = &p["reply_target"];
                let same = match c["conversation_type"].as_str() {
                    Some("direct") => {
                        t["type"] == "dm"
                            && t["name"] == c["_sender"]
                            && field(c, "_sender_message_id").is_some()
                            && t["message_id"] == c["_sender_message_id"]
                            && ids(&c["_message_ids"]).is_some_and(|a| {
                                a.contains(c["_sender_message_id"].as_str().unwrap_or(""))
                            })
                    }
                    Some("group") => t["type"] == "group" && t["name"] == c["conversation_title"],
                    _ => false,
                };
                if !same {
                    return Err("回复对象已变化，未发送。请刷新并重新核对。".into());
                }
                v["content"] = json!(text.trim());
            }
        }
        Ok(v)
    }
}
mod categories;
use categories::available;
pub(crate) use categories::{options, Options};
fn ids(v: &Value) -> Option<BTreeSet<&str>> {
    let list = v.as_array()?;
    let keys: BTreeSet<_> = list
        .iter()
        .map(|k| k.as_str().filter(|s| !s.trim().is_empty()))
        .collect::<Option<_>>()?;
    (!keys.is_empty() && keys.len() == list.len()).then_some(keys)
}
type Response = (u32, Value);
trait Service {
    fn call(&mut self, path: &str, post: Option<(&str, &Value)>) -> Option<Response>;
}
impl Service for Login {
    fn call(&mut self, path: &str, post: Option<(&str, &Value)>) -> Option<Response> {
        let method = if post.is_some() { "POST" } else { "GET" };
        let req = Request::open(&self.site.host, self.site.port, path, None, method, false).ok()?;
        req.decision_timeout().ok()?;
        let len = self.headers.len();
        let data = if let Some((key, v)) = post {
            let payload = serde_json::to_vec(v).ok()?;
            self.headers.extend(
                format!(
                    "Content-Type: application/json; charset=utf-8\r\nIdempotency-Key: {key}\r\n"
                )
                .encode_utf16(),
            );
            payload
        } else {
            Vec::new()
        };
        let result = req.send_bytes(Some(&self.headers), &data);
        self.headers.truncate(len);
        let code = result.ok()?;
        let data = req.body(1024 * 1024, &AtomicBool::new(false))?;
        Some((code, serde_json::from_slice(&data).unwrap_or_default()))
    }
}

fn rejected(code: u32) -> String {
    match code {
        401 | 403 => "决策授权不可用，请核对专用凭据。",
        404 => "卡片或决策接口不可用，请刷新。",
        409 => CHANGED,
        422 => "提交格式不符合要求，请检查内容。",
        429 => "操作过于频繁，请稍后再试。",
        _ => "无法核实卡片，未提交。请稍后刷新。",
    }
    .into()
}
fn success(r: &Response, id: u64, action: &str) -> Option<&'static str> {
    let (code, b) = r;
    if *code != 200
        || b["api_version"] != "1"
        || b["ok"] != true
        || b["card_id"] != id
        || b["action"] != action
        || b["operation_state"] != "succeeded"
    {
        return None;
    }
    match action {
        "ignore" | "ignore-low" if b["status"] == "ignored" => {
            Some("已忽略，原消息仍可在日记中查看。")
        }
        "category"
            if b["status"] == "pending"
                && field(b, "category_code").is_some()
                && b["is_urgent"].is_boolean() =>
        {
            Some("分类已更新，卡片仍待处理。")
        }
        "todo"
            if b["status"] == "todo"
                && b["todo_id"].as_u64().is_some_and(|n| n > 0)
                && b["deduplicated"].is_boolean() =>
        {
            Some(if b["deduplicated"] == true {
                "已关联已有待办。"
            } else {
                "工作台已受理，Google 同步状态请查看待办。"
            })
        }
        "reply" if b["status"] == "replied" && field(b, "reply_attempt_id").is_some() => {
            Some("回复已发送。")
        }
        _ => None,
    }
}

// Persist only identifiers before POST. A crash, timeout or incomplete response
// turns all subsequent attempts on this card into status checks, never resends.
fn decide(
    service: &mut impl Service,
    dir: &Path,
    card: &Value,
    action: &Action,
) -> Result<Outcome, String> {
    let id = action.validate(card)?;
    let route = format!("/api/v1/cards/{id}");
    let pending = dir.join(format!("{id}.json"));
    let mut name = action.name().to_owned();
    let key;
    let mut result = None;
    let prior = pending::read(&pending)?;
    let existing = prior.is_some();
    let mut previous_epoch = false;
    let mut category = match action {
        Action::Category(c) => Some(c.clone()),
        _ => None,
    };
    if let Some(record) = prior {
        // The client-scoped operation key survives an epoch change. Only
        // query it; the card with the same number may now be unrelated.
        previous_epoch =
            field(&record, "epoch").ok_or(UNKNOWN)? != field(card, "_epoch").ok_or(CHANGED)?;
        name = field(&record, "action").ok_or(UNKNOWN)?.to_owned();
        category = if name == "category" {
            Some(field(&record, "category_code").ok_or(UNKNOWN)?.to_string())
        } else {
            None
        };
        key = field(&record, "key")
            .filter(|k| isolation::valid_id(k) && k.len() >= 16)
            .ok_or(UNKNOWN)?
            .to_owned();
    } else {
        let (status, p) = service
            .call(&format!("{route}/preflight"), None)
            .ok_or("连接工作台失败，未提交。")?;
        if status != 200 {
            return Err(rejected(status));
        }
        let payload = action.payload(card, &p)?;
        key = format!(
            "desk-{:032x}",
            windows::core::GUID::new().map_err(|_| LOCAL)?.to_u128()
        );
        fs::create_dir_all(dir).map_err(|_| LOCAL)?;
        let record =
            json!({"epoch":card["_epoch"],"action":name,"key":key,"category_code":category});
        pending::save(&pending, &record)?;
        result = service.call(&format!("{route}/decisions/{name}"), Some((&key, &payload)));
        if let Some((code, b)) = &result {
            if matches!(code, 401 | 403 | 404 | 422 | 429)
                || (*code == 409
                    && matches!(
                        b["error"]["code"].as_str(),
                        Some(
                            "CARD_CHANGED"
                                | "NOT_PENDING"
                                | "UNSAFE_CARD"
                                | "REPLY_BLOCKED"
                                | "NOT_LOW_PRIORITY"
                        )
                    ))
            {
                let _ = fs::remove_file(&pending);
                return Err(rejected(*code));
            }
        }
    }
    let verify = |r: &Response| {
        if let Some(expected) = &category {
            if r.1["category_code"] != expected.as_str() {
                return None;
            }
        }
        success(r, id, &name)
    };
    let mut done = result.as_ref().and_then(verify);
    if done.is_none() {
        let lookup = service.call(&format!("{route}/decisions/operations/{key}"), None);
        done = lookup.as_ref().and_then(verify);
    }
    if let Some(msg) = done {
        let _ = fs::remove_file(&pending);
        return Ok(if previous_epoch {
            Outcome::Recovered(format!(
                "旧归档中的操作已核实。{msg} 当前卡片未提交，请刷新后核对。"
            ))
        } else if existing {
            Outcome::Recovered(format!("上次操作已核实。{msg} 本次未提交，请刷新后核对。"))
        } else {
            Outcome::Submitted(msg.into())
        });
    }
    if previous_epoch {
        return Err(
            "同编号旧卡片的操作结果待核实。当前卡片未提交，请核对原记录，避免重复操作。".into(),
        );
    }
    Err(UNKNOWN.into())
}
pub(crate) fn submit(card: Value, action: Action) -> Result<Outcome, String> {
    if !crate::PRODUCTION || cfg!(test) {
        return Err("预览模式不可提交。".into());
    }
    let _guard = WRITING
        .try_lock()
        .map_err(|_| "另一项操作正在提交，请稍候。")?;
    action.validate(&card)?;
    let root = crate::settings::root()
        .map_err(|_| LOCAL)?
        .join("decision-pending");
    let mut login = production_login()?;
    let result = decide(&mut login, &root, &card, &action);
    RESYNC.store(true, Ordering::Release);
    result
}
fn production_login() -> Result<Login, String> {
    let login = Login::decision().map_err(|_| "未配置独立决策凭据，暂时只读。")?;
    if !matches!(
        isolation::check_environment(&login, &AtomicBool::new(false), true),
        Ok(isolation::State::Ready)
    ) {
        return Err("无法确认正式工作台，未提交。".into());
    }
    Ok(login)
}

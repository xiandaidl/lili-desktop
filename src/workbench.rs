//! Independent, opt-in workbench reader. No write routes, login file imports,
//! push notifications or sync triggers. Keep messages out of the island model.
use crate::{
    http::Request,
    modules::{self, Inbox},
};
use serde_json::Value;
use std::{
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc,
    },
    time::Instant,
};
use windows::{core::w, Win32::Security::Credentials::*};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Loading,
    Ready,
    Setup,
    Auth,
    Offline,
    Invalid,
    Limited,
}
impl Status {
    pub fn text(self) -> &'static str {
        match self {
            Self::Loading => "正在读取工作台",
            Self::Ready => "已连接",
            Self::Setup => "请配置工作台专用凭据",
            Self::Auth => "凭据失效或无读取权限",
            Self::Offline => "暂时无法连接工作台",
            Self::Invalid => "工作台返回的数据不完整",
            Self::Limited => "请求过于频繁，请稍后刷新",
        }
    }
}
type Read<T> = Result<T, Status>;
pub(crate) struct Site {
    pub(crate) host: String,
    pub(crate) port: u16,
}
impl Site {
    fn parse(input: &str) -> Option<Self> {
        let authority = input.strip_prefix("https://")?;
        let authority = authority.strip_suffix('/').unwrap_or(authority);
        let (host, port) = match authority.split_once(':') {
            Some((h, p)) if p.bytes().all(|b| b.is_ascii_digit()) => (h, p.parse::<u16>().ok()?),
            Some(_) => return None,
            None => (authority, 443),
        };
        if port == 0
            || host.len() > 253
            || !host.contains('.')
            || !host.split('.').all(|label| {
                (1..=63).contains(&label.len())
                    && !label.starts_with('-')
                    && !label.ends_with('-')
                    && label
                        .bytes()
                        .all(|c| c.is_ascii_alphanumeric() || c == b'-')
            })
        {
            return None;
        }
        Some(Self {
            host: host.to_owned(),
            port,
        })
    }
    pub(crate) fn web(&self) -> String {
        if self.port == 443 {
            format!("https://{}/", self.host)
        } else {
            format!("https://{}:{}/", self.host, self.port)
        }
    }
}
pub(crate) struct Login {
    pub(crate) site: Site,
    pub(crate) headers: Vec<u16>,
}
impl Drop for Login {
    fn drop(&mut self) {
        for unit in &mut self.headers {
            unsafe {
                std::ptr::write_volatile(unit, 0);
            }
        }
    }
}
impl Login {
    pub(crate) fn decision() -> Read<Self> {
        if !crate::PRODUCTION || cfg!(test) {
            return Err(Status::Setup);
        }
        let login = Self::read(w!("LiliDesktop/Production/desktop_demo_decide_01"))?;
        if login.site.web() != crate::isolation::PROD {
            return Err(Status::Setup);
        }
        Ok(login)
    }
    pub(crate) fn production_tasks_rw() -> Read<Self> {
        let login = Self::read(w!("LiliDesktop/Production/desktop_demo_tasks_rw_01"))?;
        if login.site.web() != crate::isolation::PROD {
            return Err(Status::Setup);
        }
        Ok(login)
    }
    pub(crate) fn production(archive: bool) -> Read<Self> {
        let name = if archive {
            w!("LiliDesktop/ProductionReadOnly/desktop_demo_archive_01")
        } else {
            w!("LiliDesktop/ProductionReadOnly/desktop_demo_tasks_01")
        };
        let login = Self::read(name)?;
        if login.site.web() != crate::isolation::PROD {
            return Err(Status::Setup);
        }
        Ok(login)
    }
    #[cfg(test)]
    pub(crate) fn production_check(archive: bool) -> Read<Self> {
        let name = if archive {
            w!("LiliDesktop/ProductionCheck/desktop_demo_archive_01")
        } else {
            w!("LiliDesktop/ProductionCheck/desktop_demo_tasks_01")
        };
        Self::read(name)
    }

    pub(crate) fn archive(id: &str) -> Read<Self> {
        let target = windows::core::HSTRING::from(format!("LiliDesktop/Archive-Isolated/{id}"));
        Self::read(windows::core::PCWSTR(target.as_ptr()))
    }
    fn load() -> Read<Self> {
        Self::read(w!("LiliDesktop/Workbench"))
    }
    pub(crate) fn isolated(id: &str) -> Read<Self> {
        let target = windows::core::HSTRING::from(format!("LiliDesktop/Tasks-Isolated/{id}"));
        Self::read(windows::core::PCWSTR(target.as_ptr()))
    }
    fn read(target: windows::core::PCWSTR) -> Read<Self> {
        let mut ptr = std::ptr::null_mut();
        unsafe {
            CredReadW(target, CRED_TYPE_GENERIC, 0, &mut ptr).map_err(|_| Status::Setup)?;
            let result = (|| {
                let c = ptr.as_ref()?;
                if c.UserName.is_null()
                    || c.CredentialBlob.is_null()
                    || c.CredentialBlobSize % 2 != 0
                    || !(2..=5120).contains(&c.CredentialBlobSize)
                {
                    return None;
                }
                let site = Site::parse(&c.UserName.to_string().ok()?)?;
                let raw =
                    std::slice::from_raw_parts(c.CredentialBlob, c.CredentialBlobSize as usize);
                if !raw
                    .chunks_exact(2)
                    .all(|b| b[1] == 0 && b[0].is_ascii_graphic())
                {
                    return None;
                }
                // Allow room for transient JSON and idempotency headers without
                // reallocating a buffer that already contains a bearer token.
                let mut headers = Vec::with_capacity(raw.len() / 2 + 256);
                headers.extend(
                    "Accept: application/json\r\nAuthorization: Bearer "
                        .encode_utf16()
                        .chain(raw.chunks_exact(2).map(|b| u16::from(b[0])))
                        .chain("\r\n".encode_utf16()),
                );
                Some(Self { site, headers })
            })();
            CredFree(ptr.cast());
            result.ok_or(Status::Setup)
        }
    }
}
#[derive(Clone, Copy)]
enum Route {
    Stats,
    Cards(u32),
}
impl Route {
    fn path(self) -> Read<String> {
        match self {
            Self::Stats => Ok("/api/v1/stats".into()),
            Self::Cards(page) if page > 0 => Ok(format!(
                "/api/v1/cards?status=pending&page={page}&page_size=25&include_messages=true"
            )),
            _ => Err(Status::Invalid),
        }
    }
}
fn status(code: u32) -> Read<()> {
    match code {
        200 => Ok(()),
        401 | 403 => Err(Status::Auth),
        429 => Err(Status::Limited),
        _ => Err(Status::Offline),
    }
}
fn get(route: Route, cancel: &AtomicBool) -> Read<(Value, String)> {
    let path = route.path()?;
    if cancel.load(Ordering::Acquire) {
        return Err(Status::Offline);
    }
    let login = Login::load()?;
    let url = login.site.web();
    let request = Request::new(&login.site.host, login.site.port, &path, None)
        .map_err(|_| Status::Offline)?;
    if cancel.load(Ordering::Acquire) {
        return Err(Status::Offline);
    }
    let code = request
        .send(Some(&login.headers))
        .map_err(|_| Status::Offline)?;
    drop(login);
    status(code)?;
    let limit = match route {
        Route::Stats => 256 * 1024,
        Route::Cards(_) => 4 * 1024 * 1024,
    };
    let data = request.body(limit, cancel).ok_or(Status::Offline)?;
    Ok((
        serde_json::from_slice(&data).map_err(|_| Status::Invalid)?,
        url,
    ))
}
pub fn stats(v: &Value) -> Option<Inbox> {
    let pending = usize::try_from(v["pending_total"].as_u64()?).ok()?;
    let total = usize::try_from(v["total_cards"].as_u64()?).ok()?;
    if pending > total {
        return None;
    }
    let time = v["sync"]["last_sync_at"]
        .as_str()
        .and_then(|t| t.get(11..16))
        .filter(|s| {
            s.as_bytes()[2] == b':'
                && s.bytes()
                    .enumerate()
                    .all(|(i, c)| i == 2 || c.is_ascii_digit())
                && &s[..2] < "24"
                && &s[3..] < "60"
        })
        .unwrap_or("--:--");
    Some(Inbox {
        pending,
        total,
        last_sync: time.into(),
        ..Default::default()
    })
}

pub struct Job<T> {
    rx: mpsc::Receiver<Read<T>>,
    cancel: Arc<AtomicBool>,
}
impl<T> Drop for Job<T> {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Release);
    }
}
impl<T: Send + 'static> Job<T> {
    fn new(f: impl FnOnce(&AtomicBool) -> Read<T> + Send + 'static) -> Self {
        let (tx, rx) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let check = cancel.clone();
        let _ = std::thread::Builder::new()
            .name("workbench-read".into())
            .spawn(move || {
                let result = f(&check);
                if !check.load(Ordering::Acquire) {
                    let _ = tx.send(result);
                }
            });
        Self { rx, cancel }
    }
    pub fn poll(&self) -> Option<Read<T>> {
        match self.rx.try_recv() {
            Ok(v) => Some(v),
            Err(mpsc::TryRecvError::Empty) => None,
            _ => Some(Err(Status::Offline)),
        }
    }
}
#[derive(Default)]
pub struct Monitor {
    job: Option<Job<Inbox>>,
    updated: Option<Instant>,
    stopped: bool,
}
impl Monitor {
    pub fn refresh(&mut self) {
        self.updated = None;
        self.stopped = false;
    }
    pub fn tick(&mut self, local: &mut std::rc::Rc<modules::Local>) -> bool {
        if let Some(job) = self.job.as_ref() {
            let Some(result) = job.poll() else {
                return false;
            };
            self.job = None;
            self.updated = Some(Instant::now());
            let data = std::rc::Rc::make_mut(local);
            let state = result.as_ref().err().copied().unwrap_or(Status::Ready);
            self.stopped = matches!(state, Status::Setup | Status::Auth | Status::Limited);
            data.work = Some(state);
            data.inbox = result.ok();
            return true;
        }
        if !self.stopped && self.updated.is_none_or(|t| t.elapsed().as_secs() >= 60) {
            self.job = Some(Job::new(|cancel| {
                stats(&get(Route::Stats, cancel)?.0).ok_or(Status::Invalid)
            }));
            std::rc::Rc::make_mut(local).work = Some(Status::Loading);
            return true;
        }
        false
    }
}

pub struct Card {
    pub title: String,
    pub meta: String,
    pub summary: String,
    pub original: String,
    pub draft: String,
}
pub struct Page {
    pub cards: Vec<Card>,
    pub more: bool,
}
fn field(v: &Value, k: &str) -> String {
    v[k].as_str()
        .unwrap_or("")
        .replace('\0', "")
        .trim()
        .to_owned()
}
impl Page {
    fn parse(v: &Value, page: u32, _url: String) -> Read<Self> {
        let items = v["items"]
            .as_array()
            .filter(|a| a.len() <= 25)
            .ok_or(Status::Invalid)?;
        let mut cards = Vec::new();
        let mut ids = std::collections::HashSet::new();
        for c in items {
            let id = c["id"]
                .as_u64()
                .filter(|id| *id > 0)
                .ok_or(Status::Invalid)?;
            if !ids.insert(id) || c.get("status").is_some_and(|s| s != "pending") {
                return Err(Status::Invalid);
            }
            let mut original = Vec::new();
            if let Some(messages) = c.get("messages").filter(|m| !m.is_null()) {
                for m in messages.as_array().ok_or(Status::Invalid)? {
                    if !m.is_object() {
                        return Err(Status::Invalid);
                    }
                    let text = modules::display_text(&field(m, "text_content"));
                    original.push(format!(
                        "{}    {}\r\n{}",
                        field(m, "sender"),
                        field(m, "create_time"),
                        text
                    ));
                }
            }
            let meta = ["org_name", "conversation_title", "last_message_at"]
                .map(|k| field(c, k))
                .into_iter()
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
                .join("   ·   ");
            cards.push(Card {
                title: field(c, "title"),
                meta,
                summary: field(c, "summary"),
                original: original.join("\r\n\r\n"),
                draft: field(c, "draft_reply"),
            });
        }
        let more = !items.is_empty()
            && v["has_more"].as_bool().unwrap_or_else(|| {
                v["total"]
                    .as_u64()
                    .map_or(items.len() == 25, |n| n > page as u64 * 25)
            });
        Ok(Self { cards, more })
    }
    pub fn fetch(page: u32) -> Job<Self> {
        Job::new(move |cancel| {
            let (v, url) = get(Route::Cards(page), cancel)?;
            Self::parse(&v, page, url)
        })
    }
    pub fn sample() -> Option<Self> {
        let i = modules::inbox()?;
        Some(Self {
            more: false,
            cards: vec![
                Card {
                    title: "归档资料核对".into(),
                    meta: i.sender.clone(),
                    summary: "请核对归档资料与附件清单。".into(),
                    original: i.message.clone(),
                    draft: i.draft.clone(),
                },
                Card {
                    title: "后续安排".into(),
                    meta: "示例教研组".into(),
                    summary: "请核对下周的教研活动安排。".into(),
                    original: "示例同事    周三上午\r\n下周教研活动安排已更新，请确认参加人员。"
                        .into(),
                    draft: "收到，我核对后回复。".into(),
                },
            ],
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn fixed_routes_only() {
        assert_eq!(Route::Stats.path().unwrap(), "/api/v1/stats");
        assert_eq!(
            Route::Cards(2).path().unwrap(),
            "/api/v1/cards?status=pending&page=2&page_size=25&include_messages=true"
        );
        assert!(Route::Cards(0).path().is_err());
        assert_eq!(
            Site::parse("https://desk.example:8443/").unwrap().web(),
            "https://desk.example:8443/"
        );
        for s in [
            "http://desk.example",
            "https://u@desk.example",
            "https://desk.example/a",
            "https://desk.example?x",
            "https://desk.example\\extra",
            "https://desk.example:0",
            "https://desk.example\r\n",
        ] {
            assert!(Site::parse(s).is_none());
        }
        for code in [301, 302, 307, 401, 403, 429, 500] {
            assert!(status(code).is_err());
        }
    }
    #[test]
    fn missing_never_means_empty() {
        for v in [
            json!({}),
            json!({"total_cards":1}),
            json!({"pending_total":2,"total_cards":1}),
        ] {
            assert!(stats(&v).is_none());
        }
        let i=stats(&json!({"pending_total":0,"total_cards":13,"sync":{"last_sync_at":"2026-12-23T13:05:19+08:00"},"cards":[{"draft_reply":"hidden"}]})).unwrap();
        assert_eq!((i.pending, i.total, i.last_sync.as_str()), (0, 13, "13:05"));
        assert!(i.draft.is_empty() && i.message.is_empty());
    }
    #[test]
    fn pages_keep_drafts_separate() {
        let card = json!({"id":7,"messages":[{"sender":"示例","text_content":"内容"},{"text_content":"[图片消息] fileId: xyz"}],"draft_reply":"草稿"});
        let page = Page::parse(&json!({"items":[card],"total":31}), 1, String::new()).unwrap();
        assert!(
            page.more
                && page.cards[0].original.contains("内容")
                && !page.cards[0].original.contains("xyz")
        );
        assert!(!page.cards[0].original.contains("草稿"));
        assert!(Page::parse(&json!({"items":[card,card]}), 1, String::new()).is_err());
        assert!(Page::parse(
            &json!({"items":[{"id":8,"status":"ignored"}]}),
            1,
            String::new()
        )
        .is_err());
    }
    #[test]
    fn rejected_login_stops_polling_and_clears_count() {
        let mut data = crate::bridge::empty(true, false);
        data.inbox = Some(Inbox {
            pending: 2,
            ..Default::default()
        });
        let mut local = std::rc::Rc::new(data);
        let (tx, rx) = mpsc::channel();
        let mut monitor = Monitor {
            job: Some(Job {
                rx,
                cancel: Arc::new(AtomicBool::new(false)),
            }),
            ..Default::default()
        };
        tx.send(Err(Status::Auth)).unwrap();
        assert!(monitor.tick(&mut local));
        assert_eq!(local.work, Some(Status::Auth));
        assert!(local.inbox.is_none() && !monitor.tick(&mut local));
    }
}

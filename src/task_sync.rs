//! P2-A isolated sync, production reader and separately bound task writer. No fallback to the inbox login or demo store.
use crate::{http::Request, workbench::Login};
use anyhow::{ensure, Context, Result};
use serde_json::Value as V;
use shanhe_archive::tasks::Store;
use std::{
    path::Path,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, TryRecvError},
        Arc,
    },
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
pub const FILE: &str = "tasks-isolated-v18.sqlite";
const ROOT: &str = "/api/v1/tasks";
use crate::isolation::{escape, valid_id, Area, Profile, State};
fn segment(s: &str) -> bool {
    let b = s.as_bytes();
    if b.is_empty() || matches!(s, "." | "..") {
        return false;
    }
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'%' if i + 2 < b.len() && b[i + 1..i + 3].iter().all(u8::is_ascii_hexdigit) => {
                let n = u8::from_str_radix(&s[i + 1..i + 3], 16).unwrap();
                if n < 32 || b"./\\%".contains(&n) {
                    return false;
                }
                i += 3;
            }
            c if c.is_ascii_alphanumeric() || b"-_.~".contains(&c) => i += 1,
            _ => return false,
        }
    }
    true
}
pub(crate) fn target(r: &V) -> Result<(&str, String)> {
    let verb = r["method"].as_str().context("verb")?;
    let path = r["path"].as_str().context("path")?;
    let tail = path.strip_prefix(ROOT).context("route")?;
    let parts: Vec<_> = tail.split('/').collect();
    ensure!(
        matches!(
            (verb, parts.as_slice()),
            ("GET" | "POST", [""])
                | ("GET", ["", "lists"])
                | ("GET", ["", "operations", _])
                | ("PATCH" | "DELETE", ["", _, _])
                | ("POST", ["", _, _, "complete" | "reopen"])
        ) && parts.iter().skip(1).all(|p| segment(p)),
        "invalid route"
    );
    let mut uri = path.to_owned();
    for (i, (k, v)) in r["query"].as_object().context("query")?.iter().enumerate() {
        ensure!(
            v.is_string() || v.is_number() || v.is_boolean(),
            "query type"
        );
        uri.push(if i == 0 { '?' } else { '&' });
        uri += &escape(k);
        uri.push('=');
        uri += &escape(
            &v.as_str()
                .map(str::to_owned)
                .unwrap_or_else(|| v.to_string()),
        );
    }
    ensure!(uri.len() <= 16384, "URI too long");
    Ok((verb, uri))
}
struct Client<'a> {
    auth: Login,
    pause: &'a AtomicBool,
    #[cfg(test)]
    loopback: bool,
}
impl Client<'_> {
    #[cfg(test)]
    fn check_stage(&self) -> Result<State> {
        crate::isolation::check_stage(&self.auth, self.pause)
    }
    fn send(&mut self, r: &V) -> Result<(u64, V)> {
        ensure!(!self.pause.load(Ordering::Acquire), "paused");
        let (verb, uri) = target(r)?;
        let body = if matches!(verb, "POST" | "PATCH") {
            ensure!(r["body"].is_object(), "JSON expected");
            serde_json::to_vec(&r["body"])?
        } else {
            ensure!(r["body"].is_null(), "unexpected body");
            Vec::new()
        };
        ensure!(body.len() <= 256 * 1024, "oversized payload");
        let mut extra = String::new();
        if verb != "GET" {
            let key = r["headers"]["Idempotency-Key"]
                .as_str()
                .context("missing idempotency key")?;
            let data = if verb == "DELETE" {
                &r["query"]
            } else {
                &r["body"]
            };
            ensure!(
                valid_id(key) && data["operation_id"] == key,
                "bad operation ID"
            );
            extra = format!("Idempotency-Key: {key}\r\n");
            if !body.is_empty() {
                extra += "Content-Type: application/json; charset=utf-8\r\n";
            }
        }
        #[cfg(test)]
        let test_http = self.loopback;
        #[cfg(not(test))]
        let test_http = false;
        let http = Request::open(
            &self.auth.site.host,
            self.auth.site.port,
            &uri,
            None,
            verb,
            test_http,
        )?;
        let n = self.auth.headers.len();
        self.auth.headers.extend(extra.encode_utf16());
        let status = http.send_bytes(Some(&self.auth.headers), &body);
        self.auth.headers.truncate(n);
        let status = status? as u64;
        ensure!(!(300..400).contains(&status), "redirect refused");
        let bytes = http
            .body(4 * 1024 * 1024, self.pause)
            .context("incomplete response")?;
        let mut b = serde_json::from_slice::<V>(&bytes).unwrap_or(V::Null);
        // Gate the whole round on HTTP errors, including a proxy's non-JSON reply.
        if status == 429 {
            let delay = b["error"]["retry_after_seconds"]
                .as_u64()
                .unwrap_or(0)
                .max(http.retry_seconds().unwrap_or_default() as u64);
            let delay = if delay == 0 { 60 } else { delay.min(86400) };
            if b["error"]["code"] == "RATE_LIMITED" {
                b["error"]["retry_after_seconds"] = V::from(delay);
            } else {
                b = serde_json::json!({"api_version":"1","error":{"code":"RATE_LIMITED","retryable":true,"retry_after_seconds":delay}});
            }
        }
        ensure!(
            matches!(status, 401 | 403 | 500..=599) || b.is_object(),
            "invalid body"
        );
        Ok((status, b))
    }
}

impl State {
    fn classify(code: u64, b: &V) -> Self {
        match code {
            401 | 403 => Self::Auth,
            503 if b["error"]["code"] == "GOOGLE_AUTH_EXPIRED" => Self::Auth,
            429 => Self::Limited(
                b["error"]["retry_after_seconds"]
                    .as_u64()
                    .unwrap_or(60)
                    .clamp(1, 86400),
            ),
            500..=599 => Self::Offline,
            _ => Self::Ready,
        }
    }
    fn label(self) -> &'static str {
        match self {
            Self::Ready => "隔离联调    /    已连接    ·    保存后自动提交至测试服务",
            Self::UnsafeOrigin => "隔离联调    /    未确认模拟环境，已停止。核对地址后重启",
            Self::Auth => "隔离联调    /    授权异常，已暂停。核对凭据后重启",
            Self::Offline => "隔离联调    /    暂不可用    ·    保留本机修改，稍后重试",
            Self::Limited(_) => "隔离联调    /    服务限流，等待后自动重试",
            Self::Paused => "隔离联调    /    等待同步",
        }
    }
}
fn reader_label(state: State, production: bool) -> &'static str {
    if !production {
        return state.label();
    }
    match state {
        State::Ready => "正式只读   /   已同步   ·   修改请使用 Google Tasks",
        State::UnsafeOrigin => "正式只读   /   无法确认正式服务，已停止连接",
        State::Auth => "正式只读   /   授权异常，请核对凭据后重启",
        State::Offline => "正式只读   /   暂时离线，显示本机缓存，稍后重试",
        State::Limited(_) => "正式只读   /   服务限流，等待后自动重试",
        State::Paused => "正式只读   /   等待同步",
    }
}
fn task_label(state: State, profile: &Profile) -> &'static str {
    if !profile.production_writer() {
        return reader_label(state, profile.production);
    }
    match state {
        State::Ready => "Google Tasks   /   已连接   ·   保存后自动同步到 Google",
        State::UnsafeOrigin => "无法确认正式站点，已停止同步。请核对凭据地址",
        State::Auth => "授权失效或权限不足，已暂停提交。请更新凭据后重启",
        State::Offline => "暂时离线   /   修改保存在本机，恢复连接后自动提交",
        State::Limited(_) => "服务限流   /   修改已保留，稍后自动重试",
        State::Paused => "Google Tasks   /   等待同步   ·   保存后将提交到 Google",
    }
}
fn read_request(r: &V) -> Result<()> {
    ensure!(
        r["method"] == "GET"
            && matches!(
                r["path"].as_str(),
                Some("/api/v1/tasks/lists" | "/api/v1/tasks")
            )
            && r["body"].is_null(),
        "read-only route required"
    );
    Ok(())
}

fn epoch() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64
}
#[derive(Debug)]
struct Outcome {
    state: State,
    total: Option<usize>,
    retry: Option<u64>,
}
impl Outcome {
    fn fail(state: State) -> Self {
        Self {
            state,
            total: None,
            retry: None,
        }
    }
}
fn round(db: &mut Store, c: &mut Client, refresh: bool, full: bool, now: i64) -> Outcome {
    sync_round(db, c, refresh, full, now, false)
}
fn sync_round(
    db: &mut Store,
    c: &mut Client,
    refresh: bool,
    full: bool,
    now: i64,
    readonly: bool,
) -> Outcome {
    let state = std::cell::Cell::new(State::Ready);
    let mut count = 0;
    let pause = c.pause;
    let mut send = |r: &V| {
        count += 1;
        ensure!(count <= 512, "page budget exceeded");
        if readonly {
            read_request(r)?;
        }
        let (code, b) = c.send(r)?;
        state.set(State::classify(code, &b));
        Ok((code, b))
    };
    let result = (|| -> Result<Outcome> {
        if readonly {
            ensure!(db.queue_counts()? == (0, 0), "unexpected local edits");
        }
        if refresh {
            db.pull_catalog(&mut send)?;
            for list in db.lists()?.into_iter().filter(|l| l.selected) {
                db.pull_list(&list.id, full, &mut send)?;
            }
        }
        if readonly {
            let total = if db.lists()?.is_empty() {
                None
            } else {
                db.total()?
            };
            return Ok(Outcome {
                state: state.get(),
                total,
                retry: None,
            });
        }
        for _ in 0..8 {
            if pause.load(Ordering::Acquire)
                || !db.push_one(now, &mut send)?
                || state.get() != State::Ready
            {
                break;
            }
        }
        let retry = db
            .next_dispatch()?
            .map(|ts| ts.saturating_sub(now).max(2) as u64);
        let total = if db.lists()?.is_empty() {
            None
        } else {
            db.total()?
        };
        Ok(Outcome {
            state: state.get(),
            total,
            retry,
        })
    })();
    if c.pause.load(Ordering::Acquire) {
        return Outcome::fail(State::Paused);
    }
    result.unwrap_or_else(|_| {
        Outcome::fail(if state.get() == State::Ready {
            State::Offline
        } else {
            state.get()
        })
    })
}
impl Profile {
    fn bind(root: &Path, id: &str, origin: String) -> Result<Self> {
        Self::create(root, id, origin, Area::Tasks)
    }
    fn run(&self, pause: &AtomicBool, refresh: bool, full: bool, login: Option<Login>) -> Outcome {
        let Some(auth) = login else {
            return Outcome::fail(State::Auth);
        };
        if auth.site.web() != self.origin {
            return Outcome::fail(State::Auth);
        }
        let mut client = Client {
            auth,
            pause,
            #[cfg(test)]
            loopback: true,
        };
        let gate = self.check(&client.auth, pause).unwrap_or(State::Offline);
        if gate != State::Ready {
            return Outcome::fail(gate);
        }
        let Ok(mut db) = Store::open(&self.path) else {
            return Outcome::fail(State::Offline);
        };
        if self.production && !self.production_writer() {
            sync_round(&mut db, &mut client, refresh, full, epoch(), true)
        } else {
            round(&mut db, &mut client, refresh, full, epoch())
        }
    }
}
struct Schedule {
    pull: Instant,
    full: Instant,
    write: Option<Instant>,
    blocked: Instant,
    auth_stop: bool,
}
impl Schedule {
    fn new(now: Instant) -> Self {
        Self {
            pull: now,
            full: now,
            write: None,
            blocked: now,
            auth_stop: false,
        }
    }
    fn due(&self, now: Instant) -> bool {
        !self.auth_stop
            && now >= self.blocked
            && (now >= self.pull || self.write.is_some_and(|t| now >= t))
    }
    fn finish(&mut self, now: Instant, out: &Outcome, refresh: bool, full: bool) {
        let after = |s| now + Duration::from_secs(s);
        match out.state {
            State::Auth | State::UnsafeOrigin => self.auth_stop = true,
            State::Limited(s) => {
                self.blocked = after(s);
                self.pull = now;
            }
            State::Offline => {
                self.blocked = after(30);
                self.pull = now;
            }
            State::Paused => self.pull = now,
            State::Ready => {
                if refresh {
                    self.pull = after(300);
                }
                if full {
                    self.full = after(86400);
                }
                if let Some(s) = out.retry {
                    let t = after(s.min(86400));
                    self.write = Some(self.write.map_or(t, |w| w.min(t)));
                }
            }
        }
    }
}
pub struct Session {
    profile: Arc<Profile>,
    pause: Arc<AtomicBool>,
    schedule: Schedule,
    running: Option<(Receiver<Outcome>, bool, bool)>,
    pub label: &'static str,
    pub connected: bool,
    repull: bool,
    #[cfg(test)]
    test_login: Option<Login>,
}
impl Drop for Session {
    fn drop(&mut self) {
        self.pause.store(true, Ordering::Release);
    }
}
impl Session {
    pub fn start(root: &Path, id: &str) -> Result<Self> {
        ensure!(valid_id(id), "client id");
        let auth =
            Login::isolated(id).map_err(|_| anyhow::anyhow!("missing isolated credential"))?;
        let profile = Arc::new(Profile::bind(root, id, auth.site.web())?);
        Ok(Self::with_profile(profile))
    }
    pub fn production_tasks(root: &Path) -> Result<Self> {
        let profile = Profile::tasks_rw(root)?;
        ensure!(profile.production_writer(), "invalid production binding");
        Store::open(&profile.path)?;
        Ok(Self::with_profile(Arc::new(profile)))
    }
    pub fn readonly(root: &Path) -> Result<Self> {
        let profile = Profile::readonly(root, Area::Tasks)?;
        ensure!(
            Store::open(&profile.path)?.queue_counts()? == (0, 0),
            "unexpected local edits"
        );
        Ok(Self::with_profile(Arc::new(profile)))
    }
    fn with_profile(profile: Arc<Profile>) -> Self {
        let label = task_label(State::Paused, &profile);
        Self {
            profile,
            pause: Arc::default(),
            schedule: Schedule::new(Instant::now()),
            running: None,
            label,
            connected: false,
            repull: false,
            #[cfg(test)]
            test_login: None,
        }
    }
    pub fn path(&self) -> &Path {
        &self.profile.path
    }
    pub fn wake(&mut self, refresh: bool) {
        let now = Instant::now();
        if refresh {
            self.schedule.pull = now;
            self.repull = self.running.is_some();
        }
        if !self.profile.production || self.profile.production_writer() {
            self.schedule.write = Some(now + Duration::from_secs(1));
        }
    }
    pub fn tick(&mut self, locked: bool) -> Option<Option<usize>> {
        self.pause.store(locked, Ordering::Release);
        let now = Instant::now();
        if let Some((rx, refresh, full)) = &self.running {
            let out = match rx.try_recv() {
                Ok(o) => o,
                Err(TryRecvError::Empty) => return None,
                Err(_) => Outcome::fail(State::Offline),
            };
            self.schedule.finish(now, &out, *refresh, *full);
            if std::mem::take(&mut self.repull) {
                self.schedule.pull = now;
            }
            self.label = task_label(out.state, &self.profile);
            self.connected = out.state == State::Ready;
            self.running = None;
            return Some(if self.connected { out.total } else { None });
        }
        if locked || !self.schedule.due(now) {
            return None;
        }
        let refresh = now >= self.schedule.pull;
        let full = refresh && now >= self.schedule.full;
        let (tx, rx) = mpsc::sync_channel(1);
        let profile = self.profile.clone();
        let pause = self.pause.clone();
        self.schedule.write = None;
        self.running = Some((rx, refresh, full));
        #[cfg(test)]
        let test_login = self.test_login.take();
        let _ = std::thread::Builder::new()
            .name("tasks-sync".into())
            .spawn(move || {
                #[cfg(test)]
                let login = test_login;
                #[cfg(not(test))]
                let login = if profile.production_writer() {
                    Login::production_tasks_rw().ok()
                } else if profile.production {
                    Login::production(false).ok()
                } else {
                    Login::isolated(&profile.id).ok()
                };
                let _ = tx.send(profile.run(&pause, refresh, full, login));
            });
        None
    }
}
#[cfg(test)]
mod stage;
#[cfg(test)]
pub(crate) use stage::{unified_after_epoch, unified_catalog, unified_restart, unified_writes};
#[cfg(test)]
pub(crate) mod tests;

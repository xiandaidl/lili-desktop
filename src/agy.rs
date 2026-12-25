//! Antigravity quota only. No prompts, login file access or persistent output.
#[cfg(test)]
mod tests;
use crate::modules::{Local, Window};
use serde_json::{json, Value};
use std::{
    io::Read,
    os::windows::process::CommandExt,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    rc::Rc,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc,
    },
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

const INTERVAL: Duration = Duration::from_secs(180);
const MAX_AGE: i64 = 900;
const MAX_BYTES: u64 = 512 * 1024;
fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum State {
    #[default]
    Idle,
    Loading,
    Ready,
    Missing,
    Old,
    Failed,
    Timeout,
    Unavailable,
    Expired,
}
#[derive(Clone, Default)]
pub struct View {
    pub short: Window,
    pub weekly: Window,
    pub state: State,
    pub automatic: bool,
    pub age: u32,
}
impl View {
    pub fn demo(ms: i64, warn: bool) -> Self {
        let stamp = ms / 1000;
        Report {
            stamp,
            short: Some(Limit {
                pct: if warn { 0. } else { 82. },
                until: stamp + 10800,
            }),
            weekly: Some(Limit {
                pct: if warn { 27. } else { 58. },
                until: stamp + 302400,
            }),
        }
        .view(stamp, false)
    }
    pub fn status(&self) -> String {
        if matches!(self.state, State::Failed | State::Timeout)
            && (self.short.left.is_some() || self.weekly.left.is_some())
        {
            return format!("刷新失败 · {} 分钟前", self.age);
        }
        match self.state {
            State::Idle => "Gemini 未查询",
            State::Loading => "正在查询 Gemini",
            State::Missing => "未找到 AGY",
            State::Old => "需 AGY 1.5.22 或更新",
            State::Failed => "查询失败，请检查登录",
            State::Timeout => "AGY 查询超时",
            State::Unavailable => "账户未返回可用额度",
            State::Expired => "额度记录已过期",
            State::Ready => {
                let when = if self.age == 0 {
                    "刚更新".to_string()
                } else {
                    format!("{} 分钟前", self.age)
                };
                return if self.short.left.is_some() {
                    format!(
                        "{} · 5h 重置 {}",
                        when,
                        self.short.reset.split(" · ").last().unwrap_or("--:--")
                    )
                } else {
                    format!("{} · 无 5h 数据", when)
                };
            }
        }
        .to_string()
    }
}
#[derive(Debug)]
struct Limit {
    pct: f64,
    until: i64,
}
impl Limit {
    fn window(&self, t: i64, weekly: bool) -> Window {
        if self.until <= t {
            return Window::default();
        }
        Window::read(
            &json!({"remainingPct":self.pct,"resetAt":self.until*1000}),
            t * 1000,
            weekly,
        )
    }
}
#[derive(Debug)]
struct Report {
    stamp: i64,
    short: Option<Limit>,
    weekly: Option<Limit>,
}
impl Report {
    fn view(&self, t: i64, automatic: bool) -> View {
        let age = t - self.stamp;
        let mut v = View {
            automatic,
            state: State::Expired,
            ..Default::default()
        };
        if (0..MAX_AGE).contains(&age) {
            v.age = (age / 60) as u32;
            if let Some(s) = &self.short {
                v.short = s.window(t, false);
            }
            if let Some(w) = &self.weekly {
                v.weekly = w.window(t, true);
            }
            if v.short.left.is_some() || v.weekly.left.is_some() {
                v.state = State::Ready;
            }
        }
        v
    }
}
type Answer = Result<Report, State>;
fn number(value: &Value) -> Option<f64> {
    value
        .as_f64()
        .or_else(|| value.as_str()?.parse().ok())
        .filter(|n| n.is_finite())
}
fn parse(bytes: &[u8], stamp: i64) -> Answer {
    let v: Value = serde_json::from_slice(bytes).map_err(|_| State::Unavailable)?;
    if v["status"] != "SUCCESS"
        || v["command"]["name"] != "usage"
        || number(&v["num_turns"]) != Some(0.)
        || number(&v["usage"]["total_tokens"]) != Some(0.)
    {
        return Err(State::Unavailable);
    }
    let groups = v["command"]["data"]["groups"]
        .as_array()
        .ok_or(State::Unavailable)?;
    let mut out = Report {
        stamp,
        short: None,
        weekly: None,
    };
    for b in groups
        .iter()
        .filter_map(|g| g["buckets"].as_array())
        .flatten()
    {
        if b["disabled"] == true {
            continue;
        }
        let slot = match b["id"].as_str() {
            Some("gemini-5h") => &mut out.short,
            Some("gemini-weekly") => &mut out.weekly,
            _ => continue,
        };
        let Some(frac) = number(&b["remaining_fraction"]).filter(|f| (0.0..=1.).contains(f)) else {
            continue;
        };
        let Some(until) = b["reset_time"]
            .as_str()
            .and_then(crate::passive::utc_seconds)
            .filter(|t| *t > stamp)
        else {
            continue;
        };
        if slot.is_some() {
            return Err(State::Unavailable);
        }
        *slot = Some(Limit {
            pct: frac * 100.,
            until,
        });
    }
    if out.short.is_none() && out.weekly.is_none() {
        return Err(State::Unavailable);
    }
    Ok(out)
}
fn supported(s: &str) -> bool {
    let Some(ver) = s
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().last())
    else {
        return false;
    };
    let mut parts = ver
        .trim_start_matches('v')
        .split('+')
        .next()
        .unwrap_or("")
        .split('.')
        .map(|x| x.parse::<u32>().ok());
    match (parts.next(), parts.next(), parts.next(), parts.next()) {
        (Some(Some(a)), Some(Some(b)), Some(Some(c)), None) => (a, b, c) >= (1, 5, 22),
        _ => false,
    }
}
fn executable() -> Option<PathBuf> {
    let bases = [
        std::env::var_os("LOCALAPPDATA").map(PathBuf::from),
        std::env::var_os("USERPROFILE").map(|p| PathBuf::from(p).join("AppData/Local")),
    ];
    bases
        .into_iter()
        .flatten()
        .filter(|p| p.is_absolute() && !p.to_string_lossy().starts_with(r"\\"))
        .flat_map(|p| {
            [
                p.join("agy/bin/agy.exe"),
                p.join("Microsoft/WinGet/Links/agy.exe"),
            ]
        })
        .find(|p| p.is_file())
}
fn run(exe: &Path, args: &[&str], seconds: u64, cancel: &AtomicBool) -> Result<Vec<u8>, State> {
    if cancel.load(Ordering::Acquire) {
        return Err(State::Failed);
    }
    let mut child = Command::new(exe)
        .args(args)
        .env("AGY_CLI_DISABLE_AUTO_UPDATE", "true")
        .current_dir(exe.parent().ok_or(State::Missing)?)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .creation_flags(0x08000000)
        .spawn()
        .map_err(|_| State::Failed)?;
    let _tracked = crate::diagnostics::Helper::track(&child);
    let started = Instant::now();
    let pipe = child.stdout.take().unwrap();
    let (tx, rx) = mpsc::channel();
    if thread::Builder::new()
        .name("quota-pipe".into())
        .spawn(move || {
            let mut bytes = Vec::new();
            let result = pipe.take(MAX_BYTES + 1).read_to_end(&mut bytes);
            let _ = tx.send(
                result
                    .ok()
                    .filter(|n| *n as u64 <= MAX_BYTES)
                    .map(|_| bytes),
            );
        })
        .is_err()
    {
        let _ = child.kill();
        let _ = child.wait();
        return Err(State::Failed);
    }
    loop {
        if cancel.load(Ordering::Acquire) || started.elapsed() >= Duration::from_secs(seconds) {
            let _ = child.kill();
            let _ = child.wait();
            return Err(State::Timeout);
        }
        match child.try_wait() {
            Ok(Some(status)) if status.success() => {
                return rx
                    .recv_timeout(Duration::from_millis(500))
                    .ok()
                    .flatten()
                    .ok_or(State::Failed)
            }
            Ok(Some(_)) => return Err(State::Failed),
            Ok(None) => thread::sleep(Duration::from_millis(80)),
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(State::Failed);
            }
        }
    }
}
fn query(cancel: &AtomicBool) -> Answer {
    let exe = executable().ok_or(State::Missing)?;
    let version = run(&exe, &["--version"], 5, cancel)?;
    if !supported(std::str::from_utf8(&version).unwrap_or("")) {
        return Err(State::Old);
    }
    let raw = run(&exe, &["usage", "--json"], 25, cancel)?;
    parse(&raw, now())
}
struct Job {
    rx: mpsc::Receiver<Answer>,
    cancel: Arc<AtomicBool>,
}
impl Drop for Job {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Release);
    }
}
#[derive(Default)]
pub struct Monitor {
    automatic: bool,
    job: Option<Job>,
    last: Option<Instant>,
    report: Option<Report>,
    render_at: i64,
}
impl Monitor {
    fn launch(&mut self) {
        let (tx, rx) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let flag = cancel.clone();
        let _ = thread::Builder::new()
            .name("gemini-quota".into())
            .spawn(move || {
                let _ = tx.send(query(&flag));
            });
        self.job = Some(Job { rx, cancel });
    }
    pub fn click(&mut self, data: &mut Rc<Local>, toggle: bool) -> bool {
        if !data.native {
            return false;
        }
        if toggle {
            self.automatic = !self.automatic;
        }
        let start = (!toggle || self.automatic)
            && self.job.is_none()
            && self.last.is_none_or(|t| {
                t.elapsed()
                    >= if toggle {
                        INTERVAL
                    } else {
                        Duration::from_secs(5)
                    }
            });
        if !toggle && !start {
            return false;
        }
        let v = &mut Rc::make_mut(data).data.quota.agy;
        v.automatic = self.automatic;
        if start {
            self.launch();
            v.state = State::Loading;
        }
        true
    }
    pub fn tick(&mut self, data: &mut Rc<Local>, allow_auto: bool) -> bool {
        // A reset or resume from sleep can happen even while the CLI is running.
        let changed = self.refresh_age(data);
        if let Some(job) = &self.job {
            let answer = match job.rx.try_recv() {
                Ok(r) => r,
                Err(mpsc::TryRecvError::Empty) => return changed,
                _ => Err(State::Failed),
            };
            self.job = None;
            self.last = Some(Instant::now());
            self.render_at = now();
            let v = &mut Rc::make_mut(data).data.quota.agy;
            match answer {
                Ok(report) => {
                    *v = report.view(self.render_at, self.automatic);
                    self.report = Some(report);
                }
                Err(state) => {
                    if matches!(state, State::Timeout | State::Failed) {
                        if let Some(last) = self.report.as_ref() {
                            let mut cached = last.view(self.render_at, self.automatic);
                            if cached.state == State::Ready {
                                cached.state = state;
                                *v = cached;
                                return true;
                            }
                        }
                    }
                    self.report = None;
                    // The switch also controls Codex. An AGY failure must not turn it off.
                    *v = View {
                        state,
                        automatic: self.automatic,
                        ..Default::default()
                    };
                }
            }
            return true;
        }
        if allow_auto && self.automatic && self.last.is_none_or(|t| t.elapsed() >= INTERVAL) {
            self.launch();
            Rc::make_mut(data).data.quota.agy.state = State::Loading;
            return true;
        }
        changed
    }
    fn refresh_age(&mut self, data: &mut Rc<Local>) -> bool {
        if let Some(r) = &self.report {
            let t = now();
            let crosses = |l: &Option<Limit>| {
                l.as_ref()
                    .is_some_and(|x| self.render_at < x.until && t >= x.until)
            };
            if t < self.render_at
                || t - self.render_at >= 60
                || crosses(&r.short)
                || crosses(&r.weekly)
                || (t - r.stamp >= MAX_AGE && self.render_at - r.stamp < MAX_AGE)
            {
                self.render_at = t;
                let mut view = r.view(t, self.automatic);
                if view.state == State::Expired {
                    self.report = None;
                }
                if self.job.is_some() {
                    view.state = State::Loading;
                } else if view.state == State::Ready
                    && matches!(data.data.quota.agy.state, State::Failed | State::Timeout)
                {
                    view.state = data.data.quota.agy.state;
                }
                Rc::make_mut(data).data.quota.agy = view;
                return true;
            }
        }
        false
    }
}

//! Short-lived stdio client. Only the CLI handles authentication. No turns or prompts.
use crate::modules::{Local, Window};
use serde_json::{json, Value};
use std::{
    io::{BufRead, BufReader, Read, Write},
    os::windows::process::CommandExt,
    path::PathBuf,
    process::{Command, Stdio},
    rc::Rc,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc,
    },
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

const TTL: i64 = 900;
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum State {
    #[default]
    Idle,
    Loading,
    Ready,
    Missing,
    Failed,
    Timeout,
    Unavailable,
    Expired,
}
pub(crate) fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64
}
#[derive(Clone, Copy, Debug, PartialEq)]
struct Limit {
    left: f64,
    reset: i64,
}
impl Limit {
    fn view(self, t: i64, week: bool) -> Window {
        if self.reset <= t {
            return Window::default();
        }
        Window::read(
            &json!({"remainingPct":self.left,"resetAt":self.reset*1000}),
            t * 1000,
            week,
        )
    }
}
#[derive(Clone, Copy)]
struct Report {
    scope: Option<u64>,
    stamp: i64,
    week: Option<Limit>,
    short: Option<Limit>,
}
// Only compare scope hints already supplied with the Codex quota bucket.
// Never open an account file, persist an identifier or issue an identity RPC.
pub(crate) fn scope(bucket: &Value) -> Option<u64> {
    use std::hash::{DefaultHasher, Hash, Hasher};
    let id = bucket
        .get("accountId")
        .or_else(|| bucket.get("account_id"))?;
    if id.is_null() || id.as_str().is_some_and(|s| s.trim().is_empty()) {
        return None;
    }
    let mut h = DefaultHasher::new();
    id.to_string().hash(&mut h);
    Some(h.finish())
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Point {
    stamp: i64,
    online: bool,
    limit: Limit,
}
impl Point {
    fn valid(self, t: i64) -> bool {
        let ttl = if self.online {
            TTL
        } else {
            crate::passive::AGE
        };
        (0..ttl).contains(&(t - self.stamp)) && t < self.limit.reset
    }
    fn key(self) -> (i64, bool) {
        (self.stamp, self.online)
    }
}

// One feed, one Codex bucket. Do not use the rounded display age to order
// observations or advance the other period's timestamp on a partial refresh.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Samples {
    scope: Option<u64>,
    week: Option<Point>,
    short: Option<Point>,
}
impl Samples {
    fn new(r: Report, online: bool) -> Self {
        let point = |limit| Point {
            stamp: r.stamp,
            online,
            limit,
        };
        Self {
            scope: r.scope,
            week: r.week.map(point),
            short: r.short.map(point),
        }
    }
    pub(crate) fn local(
        scope: Option<u64>,
        stamp: i64,
        week: Option<(f64, i64)>,
        short: Option<(f64, i64)>,
    ) -> Self {
        let limit = |(left, reset)| Limit { left, reset };
        Self::new(
            Report {
                scope,
                stamp,
                week: week.map(limit),
                short: short.map(limit),
            },
            false,
        )
    }
    fn points(self) -> impl Iterator<Item = Point> {
        [self.week, self.short].into_iter().flatten()
    }
    fn retain_valid(&mut self, t: i64) {
        self.week = self.week.filter(|p| p.valid(t));
        self.short = self.short.filter(|p| p.valid(t));
    }
    pub(crate) fn merge(&mut self, mut next: Self, t: i64) {
        self.retain_valid(t);
        next.retain_valid(t);
        let Some(newest) = next.points().map(Point::key).max() else {
            return;
        };
        if self.scope != next.scope {
            if self.points().all(|p| p.key() < newest) {
                *self = next;
            }
            return;
        }
        for (current, incoming) in [(&mut self.week, next.week), (&mut self.short, next.short)] {
            if incoming.map(Point::key) > current.map(Point::key) {
                *current = incoming;
            }
        }
    }
    pub(crate) fn complete(self) -> bool {
        self.week.is_some() && self.short.is_some()
    }
    #[cfg(test)]
    pub(crate) fn stamps(self) -> (Option<i64>, Option<i64>) {
        (self.week.map(|p| p.stamp), self.short.map(|p| p.stamp))
    }
}

fn parse(v: &Value, t: i64) -> Option<Report> {
    let bucket = if v["rateLimitsByLimitId"].is_object() {
        &v["rateLimitsByLimitId"]["codex"]
    } else {
        &v["rateLimits"]
    };
    if !bucket["limitId"].is_null() && bucket["limitId"] != "codex" {
        return None;
    }
    let window = |minutes: i64| {
        ["primary", "secondary"]
            .into_iter()
            .map(|key| &bucket[key])
            .find_map(|w| {
                if w["windowDurationMins"] != minutes {
                    return None;
                }
                let used = w["usedPercent"].as_f64()?;
                let reset = w["resetsAt"].as_i64()?;
                ((0.0..=100.).contains(&used) && reset > t && reset <= t + minutes * 60 + 60)
                    .then_some(Limit {
                        left: 100. - used,
                        reset,
                    })
            })
    };
    let report = Report {
        scope: scope(bucket),
        stamp: t,
        week: window(10080),
        short: window(300),
    };
    (report.short.is_some() || report.week.is_some()).then_some(report)
}
fn exchange(input: &mut impl Write, output: impl Read) -> Option<Report> {
    let mut lines = BufReader::new(output.take(1024 * 1024)).lines();
    let mut reply = |id: u64| -> Option<Value> {
        for line in lines.by_ref().take(128) {
            let value: Value = serde_json::from_str(&line.ok()?).ok()?;
            if value["id"] == id && value.get("method").is_none() {
                return value.get("result").cloned();
            }
        }
        None
    };
    writeln!(input,"{}",json!({"id":1,"method":"initialize","params":{"clientInfo":{"name":"shanhe_desktop","version":env!("CARGO_PKG_VERSION")}}})).ok()?;
    input.flush().ok()?;
    if !reply(1)?.is_object() {
        return None;
    }
    writeln!(input, "{}", json!({"method":"initialized"})).ok()?;
    writeln!(
        input,
        "{}",
        json!({"id":2,"method":"account/rateLimits/read","params":{}})
    )
    .ok()?;
    input.flush().ok()?;
    parse(&reply(2)?, now())
}
fn query(cancel: &AtomicBool) -> Result<Report, State> {
    let base = PathBuf::from(std::env::var_os("LOCALAPPDATA").ok_or(State::Missing)?);
    if !base.is_absolute()
        || base.to_string_lossy().starts_with(r"\\")
        || cancel.load(Ordering::Acquire)
    {
        return Err(State::Failed);
    }
    let exe = base.join("Programs/codex/codex.exe");
    let mut child = Command::new(&exe)
        .args(["app-server", "--listen", "stdio://"])
        .current_dir(exe.parent().ok_or(State::Missing)?)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .creation_flags(0x08000000)
        .spawn()
        .map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                State::Missing
            } else {
                State::Failed
            }
        })?;
    let (tx, rx) = mpsc::channel();
    let pipes = child.stdin.take().zip(child.stdout.take());
    let worker = thread::Builder::new()
        .name("codex-usage-pipe".into())
        .spawn(move || {
            let _ = tx.send(pipes.and_then(|(mut i, o)| exchange(&mut i, o)));
        });
    let start = Instant::now();
    let result = loop {
        if worker.is_err()
            || cancel.load(Ordering::Acquire)
            || start.elapsed() >= Duration::from_secs(20)
        {
            break Err(if start.elapsed() >= Duration::from_secs(20) {
                State::Timeout
            } else {
                State::Failed
            });
        }
        match rx.recv_timeout(Duration::from_millis(100)) {
            Ok(v) => break v.ok_or(State::Unavailable),
            Err(mpsc::RecvTimeoutError::Timeout) => continue,
            Err(_) => break Err(State::Failed),
        }
    };
    for _ in 0..10 {
        if let Ok(Some(_)) = child.try_wait() {
            return result;
        }
        thread::sleep(Duration::from_millis(30));
    }
    let _ = child.kill();
    let _ = child.wait();
    result
}
struct Job {
    rx: mpsc::Receiver<Result<Report, State>>,
    cancel: Arc<AtomicBool>,
}
impl Drop for Job {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Release)
    }
}
#[derive(Default)]
pub struct Monitor {
    state: State,
    job: Option<Job>,
    samples: Samples,
    last: Option<Instant>,
    rendered: i64,
}
impl Monitor {
    pub fn start(&mut self, manual: bool) -> bool {
        if cfg!(test)
            || !crate::PRODUCTION
            || self.job.is_some()
            || self
                .last
                .is_some_and(|s| s.elapsed() < Duration::from_secs(if manual { 10 } else { 180 }))
        {
            return false;
        }
        let (tx, rx) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let flag = cancel.clone();
        self.last = Some(Instant::now());
        if thread::Builder::new()
            .name("codex-usage".into())
            .spawn(move || {
                let _ = tx.send(query(&flag));
            })
            .is_err()
        {
            self.state = State::Failed;
            return true;
        }
        self.job = Some(Job { rx, cancel });
        self.state = State::Loading;
        true
    }
    pub(crate) fn local(&mut self, data: &mut Local, samples: Samples, t: i64) {
        self.samples.merge(samples, t);
        self.apply(data, t);
    }
    fn apply(&mut self, data: &mut Local, t: i64) -> bool {
        self.rendered = t;
        self.samples.retain_valid(t);
        let samples = self.samples;
        let age = samples.points().map(|p| t - p.stamp).max();
        if self.state == State::Ready && !samples.points().any(|p| p.online) {
            self.state = if age.is_some() {
                State::Idle
            } else {
                State::Expired
            };
        }
        let q = &mut data.data.quota;
        q.codex_state = self.state;
        q.codex = samples
            .week
            .map(|p| p.limit.view(t, true))
            .unwrap_or_default();
        q.codex_short = samples
            .short
            .map(|p| p.limit.view(t, false))
            .unwrap_or_default();
        // The shared age must never make the older period appear newly updated.
        q.codex_online = samples.week.or(samples.short).is_some_and(|p| p.online);
        data.age_minutes = age.map(|a| (a / 60) as u32);
        age.is_some()
    }
    pub fn tick(&mut self, data: &mut Rc<Local>, auto: bool) -> bool {
        let t = now();
        let mut changed = false;
        if let Some(job) = &self.job {
            match job.rx.try_recv() {
                Err(mpsc::TryRecvError::Empty) => {}
                value => {
                    self.last = Some(Instant::now());
                    self.job = None;
                    changed = true;
                    match value.unwrap_or(Err(State::Failed)) {
                        Ok(report) => {
                            self.samples.merge(Samples::new(report, true), t);
                            self.state = State::Ready;
                        }
                        Err(reason) => {
                            self.state = reason;
                        }
                    }
                }
            }
        }
        if auto && self.start(false) {
            changed = true;
        }
        changed |= data.data.quota.codex_state != self.state;
        if !changed
            && (self.samples.points().next().is_none()
                || ((0..60).contains(&(t - self.rendered))
                    && self.samples.points().all(|p| p.valid(t))))
        {
            return false;
        }
        self.apply(Rc::make_mut(data), t);
        true
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    fn answer(m: &mut Monitor, reply: Result<Report, State>) {
        let (tx, rx) = mpsc::channel();
        tx.send(reply).unwrap();
        m.job = Some(Job {
            rx,
            cancel: Arc::new(AtomicBool::new(false)),
        });
        m.state = State::Loading;
    }
    #[test]
    fn independent_failure_and_cache_expiration() {
        let mut data = Rc::new(crate::bridge::empty(true, false));
        let mut m = Monitor::default();
        let t = now();
        let report = Report {
            scope: None,
            stamp: t - 300,
            short: None,
            week: Some(Limit {
                left: 36.,
                reset: t + 4000,
            }),
        };
        answer(&mut m, Ok(report));
        assert!(m.tick(&mut data, false));
        assert_eq!(data.data.quota.codex_state, State::Ready);
        assert_eq!(data.age_minutes, Some(5));
        answer(&mut m, Err(State::Timeout));
        assert!(m.tick(&mut data, false));
        assert_eq!(data.data.quota.codex_state, State::Timeout);
        assert_eq!(data.age_minutes, Some(5));
        assert_eq!(data.data.quota.codex.left, Some(36.));
        assert_eq!(data.data.quota.agy.state, crate::agy::State::Idle);
        m.samples.week.as_mut().unwrap().stamp = t - TTL;
        assert!(m.tick(&mut data, false));
        assert!(!data.data.quota.codex_online);
        assert_eq!(data.age_minutes, None);
        assert_eq!(data.data.quota.codex.left, None);
        assert_eq!(data.data.quota.codex_state, State::Timeout);
    }
    #[test]
    fn status_survives_local_refresh_without_faking_an_observation() {
        let mut data = Rc::new(crate::bridge::empty(true, false));
        let mut m = Monitor::default();
        for s in [State::Unavailable, State::Missing, State::Failed] {
            answer(&mut m, Err(s));
            assert!(m.tick(&mut data, false));
            let mut local = crate::bridge::empty(true, false);
            assert!(!m.apply(&mut local, now()));
            assert_eq!(local.data.quota.codex_state, s);
            assert_eq!(local.data.quota.codex.left, None);
            assert_eq!(local.age_minutes, None);
        }
    }
    #[test]
    fn scoped_buckets_and_clock() {
        let t = 1800000000;
        let mut v = json!({"rateLimits":{"primary":{"windowDurationMins":10080,"usedPercent":2,"resetsAt":t+300}},"rateLimitsByLimitId":{"other":{}}});
        assert!(parse(&v, t).is_none());
        v["rateLimitsByLimitId"]["codex"] = json!({"primary":{"windowDurationMins":10080,"usedPercent":100,"resetsAt":t+500},"secondary":{"windowDurationMins":300,"usedPercent":29,"resetsAt":t+50}});
        let mut data = crate::bridge::empty(true, false);
        let mut m = Monitor {
            samples: Samples::new(parse(&v, t).unwrap(), true),
            ..Default::default()
        };
        assert!(m.apply(&mut data, t));
        assert_eq!(data.data.quota.codex.left, Some(0.));
        assert_eq!(data.data.quota.codex_short.left, Some(71.));
        assert!(m.apply(&mut data, t + 51));
        assert!(data.data.quota.codex_short.left.is_none());
        assert!(!m.apply(&mut data, t + 501));
        assert!(!m.apply(&mut data, t - 1));
    }
    #[test]
    fn partial_periods_keep_independent_sources_ages_and_zero() {
        let t = 1_800_000_000;
        for weekly in [false, true] {
            let report = Report {
                scope: None,
                stamp: t,
                week: Some(Limit {
                    left: 26.,
                    reset: t + 4000,
                }),
                short: Some(Limit {
                    left: 47.,
                    reset: t + 2000,
                }),
            };
            let mut m = Monitor {
                samples: Samples::new(report, true),
                state: State::Ready,
                ..Default::default()
            };
            let mut data = crate::bridge::empty(true, false);
            let partial = |stamp| {
                Samples::local(
                    None,
                    stamp,
                    weekly.then_some((0., t + 4000)),
                    (!weekly).then_some((0., t + 2000)),
                )
            };
            for stamp in [t - 1, t, t + 1] {
                m.local(&mut data, partial(stamp), t);
                assert_eq!(data.data.quota.codex.left, Some(26.));
                assert_eq!(data.data.quota.codex_short.left, Some(47.));
            }
            m.local(&mut data, partial(t + 1), t + 1);
            let q = &data.data.quota;
            assert_eq!(q.codex.left, Some(if weekly { 0. } else { 26. }));
            assert_eq!(q.codex_short.left, Some(if weekly { 47. } else { 0. }));
            assert_eq!(m.samples.week.unwrap().online, !weekly);
            assert_eq!(m.samples.short.unwrap().online, weekly);
            m.local(&mut data, Samples::default(), t + 60);
            assert_eq!(data.age_minutes, Some(1));
            assert!(m.apply(&mut data, t + TTL));
            assert_eq!(data.data.quota.codex.left, weekly.then_some(0.));
            assert_eq!(data.data.quota.codex_short.left, (!weekly).then_some(0.));
            assert!(!data.data.quota.codex_online);
            assert!(!m.apply(&mut data, t + 1 + crate::passive::AGE));
            assert_eq!(data.age_minutes, None);
        }
    }

    #[test]
    fn partial_online_refresh_preserves_local_until_reset_and_separates_scopes() {
        let t = 1_800_000_000;
        let mut data = crate::bridge::empty(true, false);
        let mut m = Monitor::default();
        let id = scope(&json!({"account_id":"alpha"}));
        m.local(
            &mut data,
            Samples::local(id, t, Some((8., t + 2000)), Some((0., t + 50))),
            t,
        );
        let report = parse(
            &json!({"rateLimits":{"accountId":"alpha","limitId":"codex",
            "primary":{"windowDurationMins":10080,"usedPercent":33,"resetsAt":t+2000}}}),
            t + 2,
        )
        .unwrap();
        m.samples.merge(Samples::new(report, true), t + 2);
        let data = &mut data;
        assert!(m.apply(data, t + 2));
        assert_eq!(data.data.quota.codex.left, Some(67.));
        assert_eq!(data.data.quota.codex_short.left, Some(0.));
        assert!(m.apply(data, t + 50));
        assert_eq!(data.data.quota.codex_short.left, None);
        let other = scope(&json!({"account_id":"beta"}));
        assert_ne!(id, other);
        m.local(
            data,
            Samples::local(other, t + 60, None, Some((11., t + 500))),
            t + 60,
        );
        assert_eq!(data.data.quota.codex.left, None);
        assert_eq!(data.data.quota.codex_short.left, Some(11.));
        m.local(
            data,
            Samples::local(id, t, Some((80., t + 500)), None),
            t + 60,
        );
        assert_eq!(data.data.quota.codex.left, None);
    }

    #[test]
    fn protocol_only_asks_for_limits() {
        let mut buf = Vec::new();
        let r = json!({"id":2,"result":{"rateLimits":{"primary":{"windowDurationMins":10080,"usedPercent":8,"resetsAt":now()+10000}}}});
        let input = format!("{{\"id\":1,\"result\":{{}}}}\n{{\"method\":\"notice\"}}\n{r}\n");
        let data = exchange(&mut buf, input.as_bytes()).unwrap();
        assert_eq!(data.week.unwrap().left, 92.);
        let methods: Vec<_> = String::from_utf8(buf)
            .unwrap()
            .lines()
            .map(|s| serde_json::from_str::<Value>(s).unwrap()["method"].clone())
            .collect();
        assert_eq!(
            methods,
            ["initialize", "initialized", "account/rateLimits/read"]
        );
    }
}

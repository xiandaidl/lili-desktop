//! One reader shared by the scene and island. Local cache works without network access.
mod source;
#[cfg(test)]
mod tests;
use serde_json::Value;
use std::{
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc,
    },
    time::{SystemTime, UNIX_EPOCH},
};
const TTL: i64 = 90 * 60;
// Only stroke opacity changes during the transition. Regrade the room once.
#[derive(Default)]
pub struct Shower {
    previous: Option<std::time::Instant>,
    wet: f32,
}
impl Shower {
    pub fn update(
        &mut self,
        automatic: Option<bool>,
        manual: bool,
        t: std::time::Instant,
        live: bool,
    ) -> f32 {
        let target = if automatic.unwrap_or(manual) { 1. } else { 0. };
        let gap = self
            .previous
            .replace(t)
            .map_or(10., |p| t.saturating_duration_since(p).as_secs_f32());
        if automatic.is_none() || !live || gap > 3.0 {
            self.wet = target;
        } else {
            let step = gap / 2.4;
            self.wet += (target - self.wet).clamp(-step, step);
        }
        self.wet
    }
}
fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Mode {
    #[default]
    Manual,
    Auto,
    Cache,
    Direct,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Fault {
    Setup,
    Offline,
    Invalid,
    Expired,
    Auth,
    Limit,
}
impl Fault {
    fn label(self) -> &'static str {
        match self {
            Self::Setup => "未配置专用凭据",
            Self::Offline => "暂时无法读取",
            Self::Invalid => "实况格式异常",
            Self::Expired => "实况已过期",
            Self::Auth => "请核对天气授权",
            Self::Limit => "已限流，暂停查询",
        }
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Reading {
    at: i64,
    rain: bool,
    text: [char; 8],
    temp: Option<i16>,
}
impl Reading {
    fn title(self) -> String {
        self.text.into_iter().take_while(|c| *c != '\0').collect()
    }
    fn fresh(self, t: i64) -> bool {
        (-300..TTL).contains(&(t - self.at))
    }
}
type Answer = Result<Reading, Fault>;
// Weather v1 supports local offsets and UTC, both with minute precision.
fn timestamp(s: &str) -> Option<i64> {
    if !s.is_ascii() {
        return None;
    }
    let (stamp, offset) = if let Some(z) = s.strip_suffix('Z') {
        (z, 0)
    } else {
        let (a, b) = s.split_at_checked(s.len().checked_sub(6)?)?;
        if &b[3..4] != ":"
            || !b[1..3]
                .bytes()
                .chain(b[4..].bytes())
                .all(|v| v.is_ascii_digit())
        {
            return None;
        }
        let h: i64 = b[1..3].parse().ok()?;
        let m: i64 = b[4..].parse().ok()?;
        if h > 14 || m > 59 || h == 14 && m != 0 {
            return None;
        }
        (
            a,
            match &b[..1] {
                "+" => 1,
                "-" => -1,
                _ => return None,
            } * (h * 3600 + m * 60),
        )
    };
    let suffix = if stamp.len() == 16 { ":00Z" } else { "Z" };
    crate::passive::utc_seconds(&format!("{stamp}{suffix}")).map(|v| v - offset)
}
fn parse(v: &Value) -> Answer {
    let at = v["validTime"]
        .as_str()
        .and_then(timestamp)
        .ok_or(Fault::Invalid)?;
    let c = &v["condition"];
    let code = c["code"]
        .as_u64()
        .or_else(|| c["code"].as_str()?.parse().ok())
        .filter(|v| (100..=998).contains(v))
        .ok_or(Fault::Invalid)?;
    let mut text = ['\0'; 8];
    let label = c["text"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.chars().any(char::is_control))
        .ok_or(Fault::Invalid)?;
    for (ch, v) in text.iter_mut().zip(label.chars()) {
        *ch = v;
    }
    // Never use an hourly accumulation or forecast probability for current rain.
    let rain = match v["precipitation"]["type"].as_str() {
        Some("rain") => true,
        Some("none" | "snow" | "ice" | "mixed") => false,
        Some("unknown") | None => {
            (300..400).contains(&code)
                && label.contains('雨')
                && !label.contains(['雪', '冻', '冰'])
        }
        _ => return Err(Fault::Invalid),
    };
    let temp = v["temperature"]["value"]
        .as_f64()
        .filter(|n| (-100.0..=70.).contains(n) && v["temperature"]["unit"] == "°C")
        .map(|n| n.round() as i16);
    Ok(Reading {
        at,
        rain,
        text,
        temp,
    })
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Badge {
    pub mode: Mode,
    reading: Option<Reading>,
    fault: Option<Fault>,
    age: u16,
}
impl Badge {
    pub(crate) fn available(self) -> bool {
        self.reading.is_some_and(|r|r.temp.is_some() && r.fresh(now()))
    }
    pub(crate) fn problem(self) -> Option<&'static str> {
        self.fault.map(Fault::label)
    }
    pub(crate) fn summary(self, rain: bool) -> String {
        let rain = self.reading.map_or(rain, |r| r.rain);
        let sky = if rain { "有雨" } else { "无雨" };
        let mode = match self.mode {
            Mode::Manual => return format!("手动 · {sky}"),
            Mode::Auto => "自动",
            Mode::Cache => "缓存",
            Mode::Direct => "直连",
        };
        if self.reading.is_some() {
            format!("{mode} · {sky} · {} 分钟前", self.age)
        } else {
            format!("{mode} · {}", self.problem().unwrap_or("正在读取"))
        }
    }
    pub fn rain(self) -> Option<bool> {
        // Automatic island readings leave the studio's manual weather untouched.
        matches!(self.mode, Mode::Cache | Mode::Direct).then(|| self.reading.is_some_and(|r| r.rain))
    }
    /// The office shares the island monitor. Missing or stale readings never
    /// leave rain stuck on the glass and never trigger a second fetch.
    pub(crate) fn office_rain(self) -> bool {
        self.office_rain_at(now())
    }
    fn office_rain_at(self, t: i64) -> bool {
        self.mode != Mode::Manual && self.reading.is_some_and(|r| r.rain && r.fresh(t))
    }
    pub(crate) fn compact(self) -> String {
        if self.mode == Mode::Manual {
            return "天气未启用".into();
        }
        let Some(r) = self.reading else {
            return match self.fault {
                None => "天气读取中",
                Some(Fault::Setup) => "天气未配置",
                Some(Fault::Expired) => "天气已过期",
                _ => "天气未知",
            }
            .into();
        };
        let title = r.title();
        let temp = r.temp.map_or_else(|| "—".into(), |t| format!("{t}°C"));
        let limit = if r.temp.is_some_and(|t| t <= -100) {
            3
        } else {
            4
        };
        let sky = if title.chars().count() > limit {
            format!("{}…", title.chars().take(limit - 1).collect::<String>())
        } else {
            title
        };
        format!("{sky} {temp}")
    }
    pub fn label(self) -> String {
        let src = match self.mode {
            Mode::Manual => return String::new(),
            Mode::Auto => "和风天气 · 自动",
            Mode::Cache => "和风天气 · 岛仔缓存",
            Mode::Direct => "和风天气 · 直连",
        };
        let Some(r) = self.reading else {
            return format!(
                "{src}   /   {}",
                if self.mode == Mode::Auto && self.fault == Some(Fault::Setup) {
                    "请检查小狸的和风天气凭据及位置"
                } else {
                    self.fault.map_or("正在读取", Fault::label)
                }
            );
        };
        let title = r.title();
        let temp = r.temp.map_or_else(String::new, |t| format!(" {t}°C"));
        let status = if self.fault.is_some() {
            "沿用缓存"
        } else {
            "观测"
        };
        format!(
            "{src}   /   {title}{temp}   ·   {status} {} 分钟前",
            self.age
        )
    }
    pub fn fixture() -> Self {
        Self {
            mode: Mode::Cache,
            reading: Some(Reading {
                at: 0,
                text: ['小', '雨', '\0', '\0', '\0', '\0', '\0', '\0'],
                rain: true,
                temp: Some(16),
            }),
            age: 8,
            fault: None,
        }
    }
}
struct Job {
    rx: mpsc::Receiver<Answer>,
    stop: Arc<AtomicBool>,
}
impl Drop for Job {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release)
    }
}
#[derive(Debug, PartialEq, Eq)]
enum Poll {
    Auto,
    AutoCache,
    Cache,
    Direct,
}
#[derive(Default)]
pub struct Monitor {
    pub badge: Badge,
    job: Option<Job>,
    due: i64,
    last: i64,
    held: bool,
}
impl Monitor {
    pub fn select(&mut self, mode: Mode) {
        if self.badge.mode == mode {
            return;
        }
        *self = Self::default();
        self.badge.mode = mode;
    }
    fn poll_kind(&self) -> Option<Poll> {
        match self.badge.mode {
            Mode::Manual => None,
            Mode::Auto if self.held => Some(Poll::AutoCache),
            Mode::Auto => Some(Poll::Auto),
            Mode::Cache => Some(Poll::Cache),
            Mode::Direct if self.held => None,
            Mode::Direct => Some(Poll::Direct),
        }
    }
    fn accept(&mut self, answer: Answer, t: i64) {
        let mode = self.badge.mode;
        let answer = answer.and_then(|r| {
            if r.at > t + 300 {
                Err(Fault::Invalid)
            } else if !r.fresh(t) {
                Err(Fault::Expired)
            } else {
                Ok(r)
            }
        });
        if mode == Mode::Auto && self.held {
            // The network remains suspended. A cache miss must not replace
            // a valid reading or the reason remote requests are on hold.
            if let Ok(r) = answer {
                if self
                    .badge
                    .reading
                    .is_none_or(|old| !old.fresh(t) || r.at >= old.at)
                {
                    self.badge.reading = Some(r);
                }
            }
            self.due = t + 60;
            return;
        }
        self.badge.fault = answer.err();
        match answer {
            Ok(r) => self.badge.reading = Some(r),
            Err(Fault::Expired) => self.badge.reading = None,
            Err(Fault::Auth | Fault::Setup | Fault::Limit) => {
                self.held = true;
                if answer != Err(Fault::Limit) {
                    self.badge.reading = None;
                }
            }
            _ => {}
        }
        self.due = t + if mode == Mode::Cache || (mode == Mode::Auto && self.held) {
            60
        } else {
            900
        };
        if mode == Mode::Auto {
            if let Ok(r) = answer {
                self.due = self.due.min(r.at + TTL);
            }
        }
    }
    fn age(&mut self, t: i64) {
        if let Some(r) = self.badge.reading {
            if r.fresh(t) {
                self.badge.age = ((t - r.at).max(0) / 60) as u16;
            } else {
                self.badge.reading = None;
                if !self.held {
                    self.badge.fault = Some(Fault::Expired);
                }
            }
        }
    }
    pub fn tick(&mut self) -> Badge {
        let mode = self.badge.mode;
        if mode == Mode::Manual {
            return self.badge;
        }
        let t = now();
        if t == self.last && self.job.is_none() {
            return self.badge;
        }
        if t < self.last {
            self.due = 0;
        }
        self.last = t;
        if let Some(job) = &self.job {
            let answer = match job.rx.try_recv() {
                Ok(r) => Some(r),
                Err(mpsc::TryRecvError::Empty) => None,
                _ => Some(Err(Fault::Offline)),
            };
            if let Some(r) = answer {
                self.job = None;
                self.accept(r, t);
            }
        }
        self.age(t);
        if self.job.is_none() && t >= self.due {
            let Some(poll) = self.poll_kind() else {
                return self.badge;
            };
            let (tx, rx) = mpsc::channel();
            let stop = Arc::new(AtomicBool::new(false));
            let cancel = stop.clone();
            let _ = std::thread::Builder::new()
                .name("weather-now".into())
                .spawn(move || {
                    let _ = tx.send(match poll {
                        Poll::Auto => source::automatic(&cancel),
                        Poll::AutoCache => source::automatic_cache(),
                        Poll::Cache => source::cache(),
                        Poll::Direct => source::direct(&cancel),
                    });
                });
            self.job = Some(Job { rx, stop });
        }
        self.badge
    }
}

//! Shared, display-only snapshots. A failed real source never falls back to samples.
use serde_json::{json, Value};
use std::sync::OnceLock;

const HOUR: i64 = 3_600_000;
const WEEK: i64 = 168 * HOUR;

#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub enum Sample {
    #[default]
    Normal,
    Warning,
    Offline,
}
impl Sample {
    pub fn next(self) -> Self {
        match self {
            Self::Normal => Self::Warning,
            Self::Warning => Self::Offline,
            Self::Offline => Self::Normal,
        }
    }
    pub fn name(self) -> &'static str {
        match self {
            Self::Normal => "常规",
            Self::Warning => "预警",
            Self::Offline => "离线",
        }
    }
}

#[derive(Default, Debug, Clone)]
pub struct Window {
    pub left: Option<f64>,
    pub prediction: Option<f64>,
    pub reset: String,
}
impl Window {
    pub(crate) fn read(data: &Value, now: i64, weekly: bool) -> Self {
        let left = data["remainingPct"]
            .as_f64()
            .filter(|p| (0.0..=100.).contains(p));
        let until = data["resetAt"].as_i64().filter(|t| *t > now);
        let mut out = Self {
            left,
            reset: "重置时间未知".into(),
            ..Default::default()
        };
        if let Some(t) = until {
            let minutes = (t / 60000 + 480).rem_euclid(1440);
            let hours = (t - now) / HOUR;
            let duration = match (hours / 24, hours % 24) {
                (0, 0) => "不足1小时".to_owned(),
                (0, h) => format!("{h}小时"),
                (d, 0) => format!("{d}天"),
                (d, h) => format!("{d}天{h}小时"),
            };
            out.reset = format!("{duration}后重置 · {:02}:{:02}", minutes / 60, minutes % 60);
            let elapsed = WEEK - (t - now);
            if weekly && elapsed >= 6 * HOUR {
                out.prediction = left.map(|p| (100. - p) * WEEK as f64 / elapsed as f64);
            }
        }
        out
    }
}
#[derive(Default, Clone)]
pub struct Quota {
    pub codex: Window,
    pub codex_short: Window,
    pub codex_online: bool,
    pub codex_state: crate::codex_quota::State,
    pub agy: crate::agy::View,
}
impl Quota {
    pub(crate) fn read(v: &Value) -> Self {
        let Some(now) = v["timestamp"].as_i64().filter(|n| *n > 0) else {
            return Self::default();
        };
        Self {
            agy: Default::default(),
            codex_online: false,
            codex_state: Default::default(),
            codex_short: if v["codex"]["ok"] == true {
                Window::read(&v["codex"]["short"], now, false)
            } else {
                Window::default()
            },
            codex: if v["codex"]["ok"] == true {
                Window::read(&v["codex"]["weekly"], now, true)
            } else {
                Window::default()
            },
        }
    }
}

#[derive(Clone)]
pub struct Network {
    pub running: bool,
    pub node: String,
    pub profile: String,
    pub group: String,
    pub latency: Option<u64>,
    pub sites: [Option<u64>; 3],
}
pub fn signal(ms: Option<u64>) -> usize {
    match ms {
        Some(0..=220) => 3,
        Some(221..=450) => 2,
        Some(_) => 1,
        None => 0,
    }
}
impl Network {
    pub(crate) fn read(v: &Value) -> Self {
        let running = v["coreRunning"] == true;
        let sites = ["google", "youtube", "bilibili"].map(|k| {
            if running {
                v["sites"][k]["latencyMs"].as_u64()
            } else {
                None
            }
        });
        let get = |k: &str| v[k].as_str().filter(|s| running && !s.trim().is_empty());
        Self {
            running,
            sites,
            latency: if running {
                sites[0].or_else(|| v["proxyLatencyMs"].as_u64())
            } else {
                None
            },
            node: get("activeNode")
                .or_else(|| get("activeGroup"))
                .unwrap_or("离线")
                .to_owned(),
            profile: get("profileName").unwrap_or("未知订阅").to_owned(),
            group: get("activeGroup").unwrap_or("未知分组").to_owned(),
        }
    }
}

#[derive(Default, Clone)]
pub struct Inbox {
    pub pending: usize,
    pub total: usize,
    pub last_sync: String,
    pub sender: String,
    pub message: String,
    pub draft: String,
}
impl Inbox {
    fn load() -> anyhow::Result<Self> {
        let (db, stamp) = shanhe_archive::demo::wire_journal()?;
        let cards = db.all("cards")?;
        let mut pending = cards.iter().filter(|c| c["status"] == "pending");
        let mut result = Inbox {
            pending: pending.clone().count(),
            total: cards.len(),
            last_sync: stamp.get(11..16).unwrap_or("--:--").to_owned(),
            ..Self::default()
        };
        if let Some(card) = pending.next() {
            result.sender = card["conversation_title"]
                .as_str()
                .unwrap_or("未知会话")
                .to_owned();
            result.draft = card["draft_reply"].as_str().unwrap_or("").to_owned();
            let messages = db.all("messages")?;
            result.message = messages
                .iter()
                .filter(|m| m["card_id"] == card["id"])
                .map(|m| display_text(m["text_content"].as_str().unwrap_or("")))
                .collect::<Vec<_>>()
                .join("  ")
                .replace("\r\n", "  ");
        }
        Ok(result)
    }
}
pub fn display_text(text: &str) -> String {
    text.lines()
        .map(|s| {
            if s.starts_with("[图片消息]") {
                "〔图片〕"
            } else if s.starts_with("[文件]") {
                s.split(" fileId:").next().unwrap_or(s)
            } else {
                s
            }
        })
        .collect::<Vec<_>>()
        .join("\r\n")
}
pub fn inbox() -> Option<&'static Inbox> {
    static DATA: OnceLock<Option<Inbox>> = OnceLock::new();
    DATA.get_or_init(|| {
        let mut sample = Inbox::load().ok()?;
        // The workbench demo includes one additional pending card for paging.
        // It never enters the journal or touches synced statistics.
        sample.pending += 1;
        sample.total += 1;
        Some(sample)
    })
    .as_ref()
}
#[derive(Clone)]
pub struct Dashboard {
    pub quota: Quota,
    pub network: Network,
}
#[derive(Clone)]
pub struct Local {
    pub native: bool,
    pub work: Option<crate::workbench::Status>,
    pub age_minutes: Option<u32>,
    pub flclash_process: Option<bool>,
    pub selection: Option<crate::flclash::Selection>,
    pub testing: bool,
    pub measured: Option<std::time::Instant>,
    pub data: Dashboard,
    pub inbox: Option<Inbox>,
    pub loading: bool,
}
pub fn dashboard(mode: Sample) -> &'static Dashboard {
    static DATA: [OnceLock<Dashboard>; 3] = [const { OnceLock::new() }; 3];
    DATA[mode as usize].get_or_init(||{
        let now=1_798_005_600_000i64;
        let warn=mode==Sample::Warning;
        let online=mode!=Sample::Offline;
        let mut quota=Quota::read(&json!({"timestamp":now,
            "codex":{"ok":online,"weekly":{"remainingPct":if warn{9}else{64},"resetAt":now+72*HOUR}}}));
        if online {quota.agy=crate::agy::View::demo(now,warn);}
        let network=Network::read(&json!({"coreRunning":online,"profileName":"山河示例","activeNode":"香港 01","activeGroup":"自动选择",
            "sites":{"google":{"latencyMs":if warn{536}else{79}},"youtube":{"latencyMs":if warn{-1}else{96}},"bilibili":{"latencyMs":38}}}));
        Dashboard{quota,network}
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn quota_windows_do_not_mix() {
        let q = &dashboard(Sample::Normal).quota;
        assert_eq!(q.codex.prediction, Some(63.));
        assert!(dashboard(Sample::Warning).quota.codex.prediction.unwrap() > 100.);
        assert_eq!(dashboard(Sample::Offline).quota.codex.left, None);
        let early = Window::read(&json!({"remainingPct":90,"resetAt":WEEK}), HOUR, true);
        assert!(early.prediction.is_none());
    }
    #[test]
    fn latency_states_and_fallback() {
        assert_eq!(
            [Some(220), Some(221), Some(450), Some(451), None].map(signal),
            [3, 2, 2, 1, 0]
        );
        assert_eq!(
            dashboard(Sample::Warning).network.sites,
            [Some(536), None, Some(38)]
        );
        assert_eq!(dashboard(Sample::Offline).network.latency, None);
        let n =
            Network::read(&json!({"coreRunning":true,"proxyLatencyMs":56,"activeGroup":"测试组"}));
        assert_eq!(n.node, "测试组");
        assert_eq!(n.latency, Some(56));
    }
    #[test]
    fn inbox_from_committed_journal() {
        let i = Inbox::load().unwrap();
        assert_eq!((i.pending, i.total), (1, 5));
        assert_eq!(i.sender, "赵宁");
        assert!(i.message.contains("归档清单.xlsx"));
        assert!(!i.message.contains("fileId"));
        assert!(!i.draft.is_empty());
    }
    #[test]
    fn demo_count_matches_visible_cards() {
        let preview = crate::workbench::Page::sample().unwrap();
        assert_eq!(inbox().unwrap().pending, preview.cards.len());
    }
}

//! Format only the observations supplied by Feed. Drawing never starts a query.
use super::*;
use crate::{agy::State as A, codex_quota::State as C};
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    Idle,
    Loading,
    Ready,
    Problem(&'static str),
}
impl From<C> for Phase {
    fn from(s: C) -> Self {
        match s {
            C::Idle => Self::Idle,
            C::Loading => Self::Loading,
            C::Ready => Self::Ready,
            C::Missing => Self::Problem("未找到 Codex"),
            C::Failed => Self::Problem("查询失败"),
            C::Timeout => Self::Problem("查询超时"),
            C::Unavailable => Self::Problem("额度不可用"),
            C::Expired => Self::Problem("记录已过期"),
        }
    }
}
impl From<A> for Phase {
    fn from(s: A) -> Self {
        match s {
            A::Idle => Self::Idle,
            A::Loading => Self::Loading,
            A::Ready => Self::Ready,
            A::Missing => Self::Problem("未找到 AGY"),
            A::Old => Self::Problem("需升级 AGY"),
            A::Failed => Self::Problem("查询失败"),
            A::Timeout => Self::Problem("查询超时"),
            A::Unavailable => Self::Problem("额度不可用"),
            A::Expired => Self::Problem("记录已过期"),
        }
    }
}
pub(super) struct Info {
    pub codex: (String, u32),
    pub gemini: (String, u32),
    pub busy: bool,
    pub badge: &'static str,
    pub tint: u32,
    pub reset: String,
}
fn status(state: Phase, present: bool, local: bool, age: Option<u32>) -> (String, u32) {
    let when = match age {
        Some(0) => "不足 1 分钟".into(),
        Some(n) => format!("{n} 分钟前"),
        None => "时间未知".into(),
    };
    let (what, tint) = match state {
        Phase::Problem(reason) => (reason, ORANGE),
        Phase::Loading => ("查询中", CYAN),
        Phase::Idle if !present => return ("尚未查询".into(), SOFT),
        Phase::Ready if !present => return ("未返回额度".into(), SOFT),
        _ => {
            return (
                format!(
                    "{} · {when}",
                    if local {
                        "本机记录"
                    } else {
                        "上次成功"
                    }
                ),
                SOFT,
            )
        }
    };
    if !present {
        return (what.into(), tint);
    }
    (
        format!("{what} · {} {when}", if local { "本机" } else { "旧值" }),
        tint,
    )
}
fn short_reset(w: &modules::Window) -> Option<&str> {
    w.left?;
    let time = w.reset.rsplit_once(" · ")?.1;
    (time.len() == 5 && time.as_bytes()[2] == b':').then_some(time)
}
impl Info {
    pub fn new(q: &modules::Quota, age: Option<u32>) -> Self {
        let c = Phase::from(q.codex_state);
        let g = Phase::from(q.agy.state);
        let (badge, tint) = match (c, g) {
            (Phase::Loading, Phase::Loading) => ("两项查询中", CYAN),
            (Phase::Loading, _) => ("Codex 查询中", CYAN),
            (_, Phase::Loading) => ("Gemini 查询中", CYAN),
            (Phase::Problem(_), Phase::Problem(_)) => ("刷新未成功", ORANGE),
            (Phase::Problem(_), _) => ("Codex 异常", ORANGE),
            (_, Phase::Problem(_)) => ("Gemini 异常", ORANGE),
            _ if q.agy.automatic => ("每 3 分钟", SOFT),
            _ => ("手动刷新", SOFT),
        };
        let reset = match (short_reset(&q.codex_short), short_reset(&q.agy.short)) {
            (Some(a), Some(b)) => format!("5h 重置  C {a}  G {b}"),
            (Some(a), None) => format!("Codex 5h 重置 {a}"),
            (None, Some(b)) => format!("Gemini 5h 重置 {b}"),
            _ => "5h 重置时间未知".into(),
        };
        Self {
            codex: status(
                c,
                q.codex.left.is_some() || q.codex_short.left.is_some(),
                !q.codex_online,
                age,
            ),
            gemini: status(
                g,
                q.agy.weekly.left.is_some() || q.agy.short.left.is_some(),
                false,
                Some(q.agy.age),
            ),
            busy: c == Phase::Loading || g == Phase::Loading,
            badge,
            tint,
            reset,
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn independent_age_error_and_loading() {
        let mut q = modules::Quota::default();
        q.codex_state = C::Timeout;
        q.codex_online = true;
        q.codex.left = Some(0.);
        q.agy.state = A::Loading;
        let i = Info::new(&q, Some(7));
        assert!(i.busy && i.codex.0.contains("超时") && i.codex.0.contains("旧值 7 分钟前"));
        assert_eq!(i.gemini.0, "查询中");
        q.codex_online = false;
        q.agy.state = A::Failed;
        q.agy.short.left = Some(0.);
        q.agy.age = 0;
        let i = Info::new(&q, Some(3));
        assert!(!i.busy && i.codex.0.contains("本机") && i.gemini.0.contains("旧值"));
        assert_eq!(i.tint, ORANGE);
    }
    #[test]
    fn unknown_short_is_never_a_weekly_reset() {
        let mut q = modules::Quota::default();
        q.codex.reset = "2天后重置 · 13:40".into();
        q.agy.weekly.left = Some(40.);
        q.agy.state = A::Ready;
        assert_eq!(Info::new(&q, None).reset, "5h 重置时间未知");
        q.codex_short.left = Some(0.);
        q.codex_short.reset = "1小时后重置 · 12:00".into();
        assert_eq!(Info::new(&q, None).reset, "Codex 5h 重置 12:00");
    }
}

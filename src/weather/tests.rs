use super::*;
use serde_json::json;
use std::time::{Duration, Instant};

// Fixed observation for the isolated island palette proof. No reader is started.
impl Badge {
    pub(crate) fn sunny_fixture() -> Self {
        let mut v = sample();
        v["condition"] = json!({"code":100,"text":"晴"});
        v["precipitation"]["type"] = json!("none");
        v["temperature"]["value"] = json!(22);
        Self {
            mode: Mode::Auto,
            reading: Some(parse(&v).unwrap()),
            age: 8,
            fault: None,
        }
    }
}

fn sample() -> Value {
    json!({"validTime":"2026-12-23T15:30+08:00","condition":{"code":"305","text":"小雨"},
        "precipitation":{"type":"rain","amount":{"value":0.0}},"temperature":{"value":14.8,"unit":"°C"}})
}
#[test]
fn office_uses_only_fresh_rain_including_automatic_mode() {
    let wet = parse(&sample()).unwrap();
    for mode in [Mode::Auto, Mode::Cache, Mode::Direct] {
        let mut m = Monitor::default();
        m.select(mode);
        assert!(!m.badge.office_rain_at(wet.at));
        m.accept(Ok(wet), wet.at);
        assert!(m.badge.office_rain_at(wet.at));
        m.accept(Err(Fault::Offline), wet.at + 60);
        assert!(m.badge.office_rain_at(wet.at + TTL - 1));
        assert!(!m.badge.office_rain_at(wet.at + TTL));
        assert!(!m.badge.office_rain_at(wet.at - 301));
        assert!(!Badge { mode: Mode::Manual, ..m.badge }.office_rain_at(wet.at));
        m.accept(Ok(Reading { rain: false, ..wet }), wet.at);
        assert!(!m.badge.office_rain_at(wet.at));
    }
}
#[test]
fn times_and_offsets() {
    let utc = timestamp("2026-12-23T07:30Z").unwrap();
    for s in [
        "2026-12-23T15:30+08:00",
        "2026-12-23T04:00:00-03:30",
        "2026-12-23T07:30:00.000Z",
    ] {
        assert_eq!(timestamp(s), Some(utc))
    }
    for s in [
        "",
        "now",
        "2026-12-23T07:30+20:00",
        "2026-12-23T07:30",
        "2026-02-29T07:30Z",
        "雨",
    ] {
        assert!(timestamp(s).is_none());
    }
}
#[test]
fn actual_not_forecast() {
    let mut v = sample();
    let r = parse(&v).unwrap();
    assert!(r.rain);
    assert_eq!(r.temp, Some(15));
    v["condition"]["code"] = json!(305);
    v["precipitation"]["type"] = json!("unknown");
    assert!(parse(&v).unwrap().rain);
    v["precipitation"]["amount"]["value"] = json!(12.5);
    v["probability"] = json!(100);
    for kind in ["none", "ice", "mixed", "snow"] {
        v["precipitation"]["type"] = json!(kind);
        assert!(!parse(&v).unwrap().rain)
    }
    v["condition"] = json!({"code":104,"text":"阴"});
    assert!(!parse(&v).unwrap().rain);
    v["validTime"] = Value::Null;
    assert_eq!(parse(&v), Err(Fault::Invalid));
}
#[test]
fn stale_never_means_real_clear() {
    let mut m = Monitor::default();
    assert_eq!(m.tick().rain(), None);
    assert!(m.job.is_none());
    m.select(Mode::Cache);
    let r = parse(&sample()).unwrap();
    m.accept(Ok(r), r.at);
    assert!(m.badge.label().contains("小雨 15°C"));
    assert_eq!(m.due, r.at + 60);
    m.accept(Err(Fault::Offline), r.at + 60);
    m.age(r.at + TTL - 1);
    assert_eq!(m.badge.rain(), Some(true));
    assert!(m.badge.label().contains("沿用缓存"));
    m.age(r.at + TTL);
    assert_eq!(m.badge.rain(), Some(false));
    assert!(m.badge.label().contains("过期"));
    assert!(!m.badge.label().contains("晴"));
    m.accept(Ok(r), r.at - 301);
    assert_eq!(m.badge.fault, Some(Fault::Invalid));
    m.accept(Ok(r), r.at + TTL);
    assert_eq!(m.badge.fault, Some(Fault::Expired));
    m.accept(Ok(r), r.at + 45);
    assert!(m.badge.fault.is_none());
    m.select(Mode::Direct);
    assert!(m.badge.reading.is_none());
    m.accept(Ok(r), r.at);
    assert_eq!(m.due, r.at + 900);
    m.accept(Err(Fault::Limit), r.at + 30);
    assert!(m.held);
    m.age(r.at + TTL);
    assert_eq!(m.badge.fault, Some(Fault::Limit));
}
#[test]
fn automatic_island_uses_real_conditions_without_changing_room() {
    let mut m = Monitor::default();
    m.select(Mode::Auto);
    let r = parse(&sample()).unwrap();
    m.accept(Ok(r),r.at);
    assert_eq!(m.due, r.at+900);
    assert_eq!(m.badge.rain(), None);
    assert!(m.badge.summary(false).contains("有雨"));
    m.accept(Ok(r),r.at+TTL-9);
    assert_eq!(m.due, r.at+TTL);
    m.age(r.at+TTL);
    assert_eq!(m.badge.compact(),"天气已过期");
    m.accept(Err(Fault::Setup),r.at+TTL);
    assert!(m.badge.label().contains("小狸的和风天气凭据及位置"));
    assert!(!m.badge.label().contains("岛仔"));
}
#[test]
fn automatic_hold_recovers_from_cache_only_until_mode_changes() {
    for reason in [Fault::Auth, Fault::Limit, Fault::Setup] {
        let mut m = Monitor::default();
        let r = parse(&sample()).unwrap();
        m.select(Mode::Auto);
        assert_eq!(m.poll_kind(), Some(Poll::Auto));
        m.accept(Err(reason), r.at);
        assert_eq!(m.poll_kind(), Some(Poll::AutoCache));
        assert_eq!(m.due, r.at + 60);
        let new = Reading { at: r.at + 60, ..r };
        m.accept(Ok(new), new.at);
        m.accept(Ok(r), new.at + 60);
        m.accept(Err(Fault::Expired), new.at + 120);
        assert_eq!(m.badge.reading, Some(new));
        assert_eq!(m.due, new.at + 180);
        m.age(new.at + TTL);
        assert!(m.badge.reading.is_none());
        assert_eq!(m.badge.fault, Some(reason));
        assert_eq!(m.poll_kind(), Some(Poll::AutoCache));
        m.select(Mode::Direct);
        m.accept(Err(reason), new.at);
        assert_eq!(m.poll_kind(), None);
        m.select(Mode::Manual);
        assert_eq!(m.poll_kind(), None);
        assert!(m.badge.reading.is_none());
    }
}
#[test]
fn one_job_for_both_views_and_no_late_response() {
    let mut m = Monitor::default();
    m.select(Mode::Cache);
    let (tx, rx) = mpsc::channel();
    let stop = Arc::new(AtomicBool::new(false));
    m.job = Some(Job {
        rx,
        stop: stop.clone(),
    });
    for _ in 0..20 {
        m.tick();
    }
    assert!(!stop.load(Ordering::Acquire));
    let r = Reading {
        at: now(),
        ..parse(&sample()).unwrap()
    };
    tx.send(Ok(r)).unwrap();
    assert_eq!(m.tick().rain(), Some(true));
    assert_eq!(m.tick().rain(), Some(true));
    assert!(m.job.is_none());
    let (tx, rx) = mpsc::channel();
    m.job = Some(Job {
        rx,
        stop: Arc::new(AtomicBool::new(false)),
    });
    m.select(Mode::Manual);
    assert!(tx.send(Ok(r)).is_err());
    assert_eq!(m.tick().rain(), None);
}
#[test]
fn fade_only_while_live() {
    let mut shower = Shower::default();
    let t = Instant::now();
    assert_eq!(shower.update(None, false, t, true), 0.);
    let mid = shower.update(Some(true), false, t + Duration::from_millis(1200), true);
    assert!((mid - 0.5).abs() < 0.001);
    assert_eq!(
        shower.update(Some(true), false, t + Duration::from_millis(1350), false),
        1.
    );
    assert_eq!(
        shower.update(Some(false), true, t + Duration::from_millis(1600), false),
        0.
    );
    assert_eq!(
        shower.update(Some(true), false, t + Duration::from_secs(100), true),
        1.
    );
    assert_eq!(
        shower.update(None, false, t + Duration::from_secs(101), true),
        0.
    );
}
#[test]
#[ignore = "reads only qweather-cache.json and outputs freshness, no location or values"]
fn local_weather_cache() {
    let r = source::cache().unwrap();
    let mut m = Monitor::default();
    m.select(Mode::Cache);
    let t = now();
    m.accept(Ok(r), t);
    assert_eq!(m.badge.reading.is_some(), r.fresh(t));
    eprintln!("current observation usable: {}", r.fresh(t));
}

#[test]
fn compact_weather_never_invents_a_reading() {
    let mut m = Monitor::default();
    assert_eq!(m.badge.compact(), "天气未启用");
    m.select(Mode::Cache);
    assert_eq!(m.badge.compact(), "天气读取中");
    let mut r = parse(&sample()).unwrap();
    m.accept(Err(Fault::Setup), r.at);
    assert_eq!(m.badge.compact(), "天气未配置");
    assert!(!m.badge.label().contains("无雨"));
    // Setup errors suspend polling until a source change.
    m.select(Mode::Direct);
    m.accept(Err(Fault::Offline), r.at);
    assert_eq!(m.badge.compact(), "天气未知");
    m.accept(Ok(r), r.at);
    assert_eq!(m.badge.compact(), "小雨 15°C");
    r.temp = None;
    m.accept(Ok(r), r.at);
    assert_eq!(m.badge.compact(), "小雨 —");
    r.temp = Some(-12);
    m.accept(Ok(r), r.at);
    assert_eq!(m.badge.compact(), "小雨 -12°C");
    m.age(r.at + TTL);
    assert_eq!(m.badge.compact(), "天气已过期");
}

use super::*;
const STAMP: i64 = 1767225600;
fn report() -> Value {
    json!({"status":"SUCCESS","num_turns":0,"usage":{"total_tokens":0},"command":{"name":"usage","data":{"groups":[{"buckets":[
        {"id":"other","remaining_fraction":1,"reset_time":"2026-01-02T00:00:00Z"},
        {"id":"gemini-weekly","remaining_fraction":0.58,"reset_time":"2026-01-04T12:00:00Z"},
        {"id":"gemini-5h","remaining_fraction":0.82,"reset_time":"2026-01-01T00:10:00Z"}
    ]}]}}})
}
#[test]
fn cached_on_timeout_never_crosses_reset() {
    let mut data = Rc::new(crate::bridge::empty(true, false));
    let (tx, rx) = mpsc::channel();
    let t = now();
    let mut m = Monitor {
        report: Some(Report {
            stamp: t - 190,
            short: Some(Limit {
                pct: 78.,
                until: t - 1,
            }),
            weekly: Some(Limit {
                pct: 22.,
                until: t + 1000,
            }),
        }),
        job: Some(Job {
            rx,
            cancel: Arc::new(AtomicBool::new(false)),
        }),
        ..Default::default()
    };
    tx.send(Err(State::Timeout)).unwrap();
    assert!(m.tick(&mut data, false));
    let v = &data.data.quota.agy;
    assert_eq!(v.short.left, None);
    assert_eq!(v.weekly.left, Some(22.));
    assert!(v.status().contains("刷新失败"));
    m.report.as_mut().unwrap().stamp = t - MAX_AGE;
    m.render_at = t - 60;
    assert!(m.tick(&mut data, false));
    assert!(data.data.quota.agy.weekly.left.is_none());
}
fn read(v: &Value) -> Answer {
    parse(&serde_json::to_vec(v).unwrap(), STAMP)
}
#[test]
fn accepts_only_versions_with_dedicated_usage() {
    for v in [
        "1.5.22",
        "Antigravity CLI version v1.6.1",
        "1.6.1\n",
        "agy 1.5.23+123",
    ] {
        assert!(supported(v));
    }
    for v in ["1.5.21", "1.4.9", "1.5.22-rc1", "1.6", ""] {
        assert!(!supported(v));
    }
}
#[test]
fn independent_periods_and_expiry() {
    let data = read(&report()).unwrap();
    let v = data.view(STAMP, true);
    assert_eq!(v.short.left, Some(82.));
    assert!(v.short.prediction.is_none());
    assert!((v.weekly.prediction.unwrap() - 84.).abs() < 0.0001);
    assert!(v.short.reset.ends_with("08:10"));
    let partial = data.view(STAMP + 600, true);
    assert!(partial.short.left.is_none() && partial.weekly.left.is_some());
    assert_eq!(data.view(STAMP + 900, false).state, State::Expired);
    assert_eq!(data.view(STAMP - 5, false).state, State::Expired);
}
#[test]
fn unknown_and_zero_are_distinct() {
    let mut v = report();
    let b = &mut v["command"]["data"]["groups"][0]["buckets"];
    b[1]["disabled"] = json!(true);
    b[2]["remaining_fraction"] = json!(0);
    let data = read(&v).unwrap().view(STAMP, false);
    assert_eq!(data.short.left, Some(0.));
    assert!(data.weekly.left.is_none());
    v["command"]["data"]["groups"][0]["buckets"][2]["remaining_fraction"] = json!(1.2);
    assert!(read(&v).is_err());
}
#[test]
fn malformed_and_non_usage_do_not_show_values() {
    for field in [
        "/status",
        "/usage/total_tokens",
        "/num_turns",
        "/command/name",
        "/command/data/groups",
    ] {
        let mut v = report();
        *v.pointer_mut(field).unwrap() = json!(1);
        assert!(read(&v).is_err());
    }
    assert!(parse(b"{}", STAMP).is_err());
}
#[test]
fn no_implicit_query_or_duplicate_in_flight() {
    let mut m = Monitor::default();
    let mut data = Rc::new(crate::bridge::empty(true, false));
    assert!(!m.tick(&mut data, true));
    m.automatic = true;
    assert!(!m.tick(&mut data, false));
    assert!(m.job.is_none());
    let (tx, rx) = mpsc::channel();
    let flag = Arc::new(AtomicBool::new(false));
    m.job = Some(Job {
        rx,
        cancel: flag.clone(),
    });
    assert!(!m.click(&mut data, false));
    tx.send(Err(State::Unavailable)).unwrap();
    assert!(m.tick(&mut data, true));
    assert!(flag.load(Ordering::Acquire));
    assert!(data.data.quota.agy.automatic);
    assert_eq!(data.data.quota.agy.state, State::Unavailable);
    assert!(!m.click(&mut data, false));
}
#[test]
fn accepts_numeric_strings_but_not_missing_or_nonfinite_values() {
    let mut v = report();
    v["num_turns"] = json!("0");
    v["usage"]["total_tokens"] = json!(0.0);
    v["command"]["data"]["groups"][0]["buckets"][2]["remaining_fraction"] = json!("0.75");
    assert_eq!(read(&v).unwrap().short.unwrap().pct, 75.);
    for invalid in [
        json!("NaN"),
        json!(""),
        json!(null),
        json!(false),
        json!("1"),
    ] {
        v["num_turns"] = invalid;
        assert!(read(&v).is_err());
    }
}
#[test]
fn stale_after_sleep_during_query() {
    let mut data = Rc::new(crate::bridge::empty(true, false));
    let mut old = read(&report()).unwrap();
    old.stamp = now() - MAX_AGE - 1;
    old.weekly.as_mut().unwrap().until = old.stamp + 86400;
    Rc::make_mut(&mut data).data.quota.agy = old.view(old.stamp, false);
    assert!(data.data.quota.agy.weekly.left.is_some());
    let (_tx, rx) = mpsc::channel();
    let mut m = Monitor {
        render_at: old.stamp,
        report: Some(old),
        job: Some(Job {
            rx,
            cancel: Arc::new(AtomicBool::new(false)),
        }),
        ..Default::default()
    };
    assert!(m.tick(&mut data, false));
    assert_eq!(data.data.quota.agy.state, State::Loading);
    assert!(data.data.quota.agy.weekly.left.is_none());
    assert!(m.report.is_none());
}
#[test]
fn refresh_cooldown_and_suspended_cycles_are_offline() {
    let mut m = Monitor::default();
    let mut data = Rc::new(crate::bridge::empty(true, false));
    // Emulate a completed request, then enable auto within the cooldown.
    m.last = Some(Instant::now());
    assert!(m.click(&mut data, true));
    assert!(data.data.quota.agy.automatic);
    assert!(!m.tick(&mut data, true));
    assert!(m.job.is_none());
    // Even long after the due time a suspended island must not issue requests.
    m.last = Some(Instant::now() - INTERVAL - Duration::from_secs(1));
    for _ in 0..3600 {
        assert!(!m.tick(&mut data, false));
        assert!(m.job.is_none());
    }
    assert!(m.click(&mut data, true));
    assert!(!data.data.quota.agy.automatic);
    assert!(!m.tick(&mut data, true));
    assert!(m.job.is_none());
}
#[test]
fn source_switch_clears_cache() {
    use crate::bridge::{Feed, Source};
    let mut f = Feed::default();
    assert!(!f.gemini(false));
    f.select(Source::Legacy);
    // Production maps every source to native. Never trigger the actual CLI in this test.
    if crate::PRODUCTION {
        assert!(f.snapshot.as_ref().unwrap().native);
    } else {
        assert!(!f.gemini(true));
    }
    f.select(Source::Native);
    Rc::make_mut(f.snapshot.as_mut().unwrap()).data.quota.agy = View::demo(STAMP * 1000, false);
    f.select(Source::Workbench);
    assert_eq!(
        f.snapshot.unwrap().data.quota.agy.weekly.left.is_some(),
        crate::PRODUCTION
    );
}
#[test]
#[ignore = "local CLI version only, no account data"]
fn installed_version() {
    let exe = executable().unwrap();
    let cancel = AtomicBool::new(false);
    let v = run(&exe, &["--version"], 5, &cancel).unwrap();
    assert!(supported(std::str::from_utf8(&v).unwrap()));
}

//! Production uses only native workers. The legacy HTTP reader is preview-only.
pub(crate) mod notice;
use crate::modules::*;
use serde_json::Value;
#[cfg(not(feature = "production"))]
use std::{
    io::{Read, Write},
    net::{SocketAddr, TcpStream},
};
use std::{
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc,
    },
    time::{Duration, Instant},
};

#[cfg(not(feature = "production"))]
fn read(addr: SocketAddr, path: &str) -> Option<Value> {
    let timeout = Duration::from_millis(1300);
    if !addr.ip().is_loopback() || !matches!(path, "flclash" | "dingtalk") {
        return None;
    }
    let mut stream = TcpStream::connect_timeout(&addr, Duration::from_millis(450)).ok()?;
    stream.set_write_timeout(Some(timeout)).ok()?;
    // HTTP/1.0 deliberately uses EOF framing with the existing Node service.
    write!(stream,"GET /{path} HTTP/1.0\r\nHost: {addr}\r\nConnection: close\r\nAccept: application/json\r\n\r\n").ok()?;
    let end = Instant::now() + timeout;
    let mut bytes = Vec::with_capacity(4096);
    let mut buf = [0; 8192];
    loop {
        stream
            .set_read_timeout(Some(end.checked_duration_since(Instant::now())?))
            .ok()?;
        let n = stream.read(&mut buf).ok()?;
        if n == 0 {
            break;
        }
        if bytes.len() + n > 1024 * 1024 {
            return None;
        }
        bytes.extend_from_slice(&buf[..n]);
    }
    let (headers, raw) = std::str::from_utf8(&bytes).ok()?.split_once("\r\n\r\n")?;
    let headers = headers.to_ascii_lowercase();
    if headers.lines().next()?.split_whitespace().nth(1) != Some("200")
        || !headers
            .lines()
            .any(|l| l.starts_with("content-type: application/json"))
    {
        return None;
    }
    serde_json::from_str(raw).ok()
}
#[cfg(not(feature = "production"))]
fn stats(v: &Value) -> Option<Inbox> {
    if v["connected"] != true {
        return None;
    }
    crate::workbench::stats(&v["stats"])
}
pub fn empty(native: bool, loading: bool) -> Local {
    Local {
        native,
        work: None,
        age_minutes: None,
        flclash_process: None,
        selection: None,
        testing: false,
        measured: None,
        inbox: None,
        loading,
        data: Dashboard {
            quota: Quota::default(),
            network: Network::read(&Value::Null),
        },
    }
}
pub struct Worker {
    rx: mpsc::Receiver<(Local, crate::codex_quota::Samples)>,
    cancel: Arc<AtomicBool>,
}
impl Drop for Worker {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Release);
    }
}
fn start(native: bool, target: Option<crate::flclash::Selection>) -> Worker {
    let (tx, rx) = mpsc::channel();
    let cancel = Arc::new(AtomicBool::new(false));
    let worker = Worker {
        rx,
        cancel: cancel.clone(),
    };
    let _ = std::thread::Builder::new()
        .name("local-status".into())
        .spawn(move || {
            if crate::PRODUCTION || native {
                if let Some(expected) = target {
                    if crate::flclash::selection().as_ref() == Some(&expected) {
                        if let Some(port) = expected.port {
                            let sites = crate::flclash::measure(port, &cancel);
                            if cancel.load(Ordering::Acquire) {
                                return;
                            }
                            let (mut out, samples) = crate::passive::read(&cancel);
                            if out.selection.as_ref() == Some(&expected) {
                                out.data.network.sites = sites;
                                out.data.network.latency = sites.iter().copied().flatten().next();
                                out.measured = Some(Instant::now());
                            }
                            let _ = tx.send((out, samples));
                            return;
                        }
                    }
                }
                let _ = tx.send(crate::passive::read(&cancel));
                return;
            }
            #[cfg(not(feature = "production"))]
            {
                let addr = SocketAddr::from(([127, 0, 0, 1], 17921));
                let get = |path| {
                    if cancel.load(Ordering::Acquire) {
                        Value::Null
                    } else {
                        read(addr, path).unwrap_or_default()
                    }
                };
                let mut snapshot = empty(false, false);
                snapshot.inbox = stats(&get("dingtalk"));
                snapshot.data.network = Network::read(&get("flclash"));

                let _ = tx.send((snapshot, Default::default()));
            }
        });
    worker
}

#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub enum Source {
    #[default]
    Demo,
    Native,
    Workbench,
    Legacy,
}
impl Source {
    fn permitted(self, production: bool) -> Self {
        if production {
            Self::Native
        } else {
            self
        }
    }
}
const PROBE_INTERVAL: Duration = Duration::from_secs(300);
const ROUTE_INTERVAL: Duration = Duration::from_secs(10);

// Count unsuccessful batches too. A site outage should not cause a tight retry loop.
fn due(live: &Local, now: Instant) -> bool {
    live.native
        && !live.loading
        && !live.testing
        && live.flclash_process == Some(true)
        && live
            .selection
            .as_ref()
            .and_then(|route| route.port)
            .is_some()
        && live
            .measured
            .is_none_or(|last| now.saturating_duration_since(last) >= PROBE_INTERVAL)
}

#[derive(Default)]
pub struct Feed {
    pub weather: crate::weather::Monitor,
    pub snapshot: Option<std::rc::Rc<Local>>,
    worker: Option<Worker>,
    monitor: Option<crate::workbench::Monitor>,
    agy: crate::agy::Monitor,
    codex: crate::codex_quota::Monitor,
    updated: Option<Instant>,
    route_checked: Option<Instant>,
    route_change: Option<mpsc::Receiver<bool>>,
}
impl Feed {
    pub fn source(&self) -> Source {
        match self.snapshot.as_deref() {
            None => Source::Demo,
            Some(_) if self.monitor.is_some() => Source::Workbench,
            Some(l) if l.native => Source::Native,
            _ => Source::Legacy,
        }
        .permitted(crate::PRODUCTION)
    }
    pub fn select(&mut self, source: Source) {
        let source = source.permitted(crate::PRODUCTION);
        if crate::PRODUCTION && self.snapshot.as_ref().is_some_and(|s| s.native) {
            self.refresh();
            return;
        }
        self.worker = None;
        self.route_change = None;
        self.route_checked = None;
        self.updated = None;
        self.agy = Default::default();
        self.codex = Default::default();
        self.monitor = (source == Source::Workbench).then(Default::default);
        self.snapshot = (source != Source::Demo).then(|| {
            let mut data = empty(source != Source::Legacy, true);
            data.work = self
                .monitor
                .as_ref()
                .map(|_| crate::workbench::Status::Loading);
            std::rc::Rc::new(data)
        });
    }
    pub fn measure(&mut self) -> bool {
        if self.worker.is_some() || !matches!(self.source(), Source::Native | Source::Workbench) {
            return false;
        }
        let Some(live) = self.snapshot.as_mut() else {
            return false;
        };
        let Some(target) = live
            .selection
            .as_ref()
            .filter(|s| s.port.is_some())
            .cloned()
        else {
            return false;
        };
        let data = std::rc::Rc::make_mut(live);
        data.testing = true;
        data.measured = None;
        data.data.network.sites = [None; 3];
        data.data.network.latency = None;
        self.route_change = None;
        self.worker = Some(start(true, Some(target)));
        true
    }
    pub fn refresh(&mut self) {
        if let Some(m) = &mut self.monitor {
            m.refresh();
        }
        if self.worker.is_none() {
            self.updated = None;
        }
    }
    // One request at a time. A mode change drops the old receiver, so its late
    // response cannot replace the newly selected source.
    pub fn gemini(&mut self, toggle: bool) -> bool {
        let Some(data) = self.snapshot.as_mut().filter(|d| d.native) else {
            return false;
        };
        let changed = self.agy.click(data, toggle);
        if !toggle || data.data.quota.agy.automatic {
            return self.codex.start(!toggle) || changed;
        }
        changed
    }
    pub fn tick(&mut self, allow_auto: bool) -> bool {
        let codex = self
            .snapshot
            .as_mut()
            .filter(|d| d.native)
            .is_some_and(|data| {
                let automatic = allow_auto && data.data.quota.agy.automatic;
                self.codex.tick(data, automatic)
            });
        let quota = self
            .snapshot
            .as_mut()
            .is_some_and(|data| self.agy.tick(data, allow_auto));
        let changed = self
            .monitor
            .as_mut()
            .zip(self.snapshot.as_mut())
            .is_some_and(|(m, data)| m.tick(data));
        self.tick_local() || changed || quota || codex
    }
    // Only inspect the local profile between regular status reads. File and
    // SQLite access stay off the UI thread, including during island animation.
    fn route_changed(&mut self, now: Instant) -> bool {
        if let Some(rx) = &self.route_change {
            let changed = match rx.try_recv() {
                Err(mpsc::TryRecvError::Empty) => return false,
                other => other.unwrap_or(false),
            };
            self.route_change = None;
            return changed;
        }
        if self
            .route_checked
            .is_some_and(|last| now.saturating_duration_since(last) < ROUTE_INTERVAL)
        {
            return false;
        }
        self.route_checked = Some(now);
        let Some(live) = self.snapshot.as_deref() else {
            return false;
        };
        let saved = live.selection.clone();
        let running = live.flclash_process;
        let (tx, rx) = mpsc::channel();
        if std::thread::Builder::new()
            .name("flclash-selection".into())
            .spawn(move || {
                let changed =
                    crate::passive::flclash() != running || crate::flclash::selection() != saved;
                let _ = tx.send(changed);
            })
            .is_ok()
        {
            self.route_change = Some(rx);
        }
        false
    }
    pub(crate) fn tick_local(&mut self) -> bool {
        if crate::PRODUCTION && self.snapshot.is_none() {
            self.select(Source::Native);
        }
        let source = self.source();
        if source == Source::Demo {
            return false;
        }
        let native = source != Source::Legacy;
        if let Some(worker) = &self.worker {
            let (mut result, samples) = match worker.rx.try_recv() {
                Err(mpsc::TryRecvError::Empty) => return false,
                r => r.unwrap_or_else(|_| (empty(native, false), Default::default())),
            };
            if let Some(old) = self.snapshot.as_deref() {
                if self.monitor.is_some() {
                    result.work = old.work;
                    result.inbox = old.inbox.clone();
                }
                result.data.quota.agy = old.data.quota.agy.clone();
                self.codex
                    .local(&mut result, samples, crate::codex_quota::now());
                retain_timings(old, &mut result);
            }
            self.snapshot = Some(std::rc::Rc::new(result));
            self.worker = None;
            self.updated = Some(Instant::now());
            self.route_checked = self.updated;
            return true;
        }
        let automatic = crate::PRODUCTION && !cfg!(test) && native;
        let now = Instant::now();
        if automatic
            && self.updated.is_some()
            && self.snapshot.as_deref().is_some_and(|live| due(live, now))
        {
            return self.measure();
        }
        let refresh = self.updated.is_none_or(|t| t.elapsed().as_secs() >= 60);
        let changed = automatic && !refresh && self.route_changed(now);
        if changed || refresh {
            self.route_change = None;
            if let Some(data) = self.snapshot.as_mut() {
                let data = std::rc::Rc::make_mut(data);
                data.loading = true;
                if changed || data.measured.is_some_and(|t| t.elapsed() >= PROBE_INTERVAL) {
                    data.measured = None;
                    data.data.network.sites = [None; 3];
                    data.data.network.latency = None;
                }
            }
            self.worker = Some(start(native, None));
            return true;
        }
        false
    }
}

fn retain_timings(old: &Local, next: &mut Local) {
    if old.native
        && next.native
        && old.selection.is_some()
        && old.selection == next.selection
        && old.flclash_process == next.flclash_process
        && next.measured.is_none()
        && old.measured.is_some_and(|t| t.elapsed() < PROBE_INTERVAL)
    {
        next.measured = old.measured;
        next.data.network.sites = old.data.network.sites;
        next.data.network.latency = old.data.network.latency;
    }
}
#[cfg(test)]
mod quota_check;
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn production_source_is_native_only() {
        for s in [
            Source::Demo,
            Source::Legacy,
            Source::Workbench,
            Source::Native,
        ] {
            assert_eq!(s.permitted(true), Source::Native);
            assert_eq!(s.permitted(false), s);
            if crate::PRODUCTION {
                let mut feed = Feed::default();
                feed.select(s);
                assert_eq!(feed.source(), Source::Native);
                assert!(feed.monitor.is_none());
                let live = feed.snapshot.unwrap();
                assert!(
                    live.native && live.inbox.is_none() && live.data.quota.codex.left.is_none()
                );
            }
        }
    }
    #[test]
    fn startup_and_five_minute_refresh_are_single_batch() {
        let now = Instant::now();
        let mut live = empty(true, false);
        live.flclash_process = Some(true);
        assert!(!due(&live, now));
        live.selection = Some(crate::flclash::Selection {
            id: 1,
            profile: "Test".into(),
            group: "A".into(),
            node: "B".into(),
            port: Some(7890),
        });
        assert!(due(&live, now));
        live.testing = true;
        assert!(!due(&live, now));
        live.testing = false;
        live.measured = Some(now);
        // All sites unavailable, still respect the same interval as success.
        assert!(!due(&live, now + Duration::from_secs(299)));
        assert!(due(&live, now + Duration::from_secs(300)));
        live.data.network.sites[0] = Some(40);
        assert!(!due(&live, now + Duration::from_secs(100)));
        let mut new = live.clone();
        new.measured = None;
        new.selection.as_mut().unwrap().node = "C".into();
        retain_timings(&live, &mut new);
        assert!(due(&new, now));
        new.flclash_process = Some(false);
        assert!(!due(&new, now));
        new.flclash_process = Some(true);
        new.native = false;
        assert!(!due(&new, now));
    }
    #[cfg(not(feature = "production"))]
    #[test]
    fn pending_route_read_is_consumed_once_and_cancelled_on_switch() {
        let mut f = Feed::default();
        f.select(Source::Native);
        let now = Instant::now();
        f.route_checked = Some(now);
        let (tx, rx) = mpsc::channel();
        f.route_change = Some(rx);
        assert!(!f.route_changed(now));
        tx.send(true).unwrap();
        assert!(f.route_changed(now));
        assert!(!f.route_changed(now));
        let (tx, rx) = mpsc::channel();
        f.route_change = Some(rx);
        f.select(Source::Demo);
        assert!(tx.send(true).is_err());
    }
    #[test]
    fn preserve_results_only_for_same_selection() {
        let mut old = empty(true, false);
        old.selection = Some(crate::flclash::Selection {
            id: 12,
            profile: "A".into(),
            group: "G".into(),
            node: "X".into(),
            port: Some(7890),
        });
        let mut next = old.clone();
        old.measured = Some(Instant::now());
        old.data.network.sites = [Some(80), None, Some(76)];
        let mut changed = next.clone();
        retain_timings(&old, &mut next);
        assert_eq!(next.data.network.sites, old.data.network.sites);
        changed.selection.as_mut().unwrap().node = "Y".into();
        retain_timings(&old, &mut changed);
        assert!(changed.measured.is_none());
        let mut expired = old.clone();
        expired.measured = None;
        old.measured = Some(Instant::now() - Duration::from_secs(301));
        retain_timings(&old, &mut expired);
        assert!(expired.measured.is_none());
    }
    #[cfg(not(feature = "production"))]
    #[test]
    fn workbench_selection_is_opt_in_and_cleared_on_exit() {
        let mut feed = Feed::default();
        assert!(feed.monitor.is_none());
        feed.select(Source::Native);
        assert!(feed.monitor.is_none());
        feed.select(Source::Workbench);
        assert_eq!(feed.source(), Source::Workbench);
        assert!(feed.monitor.is_some());
        let data = std::rc::Rc::make_mut(feed.snapshot.as_mut().unwrap());
        data.inbox = Some(Inbox {
            pending: 3,
            ..Default::default()
        });
        feed.select(Source::Native);
        assert!(feed.monitor.is_none());
        let local = feed.snapshot.unwrap();
        assert!(local.work.is_none() && local.inbox.is_none());
    }
    #[test]
    fn no_probe_before_manual_selection() {
        let mut f = Feed::default();
        assert!(!f.measure());
        f.select(Source::Legacy);
        assert!(!f.measure());
        f.select(Source::Native);
        assert!(!f.measure());
        assert!(f.worker.is_none());
    }
    #[cfg(not(feature = "production"))]
    #[test]
    fn source_change_discards_pending_worker() {
        let mut f = Feed::default();
        assert!(!f.tick(false));
        f.select(Source::Legacy);
        let (tx, rx) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        f.worker = Some(Worker {
            rx,
            cancel: cancel.clone(),
        });
        f.select(Source::Native);
        assert!(cancel.load(Ordering::Acquire));
        assert!(tx.send((empty(false, false), Default::default())).is_err());
        assert_eq!(f.source(), Source::Native);
        f.select(Source::Demo);
        assert!(!f.tick(false));
    }
    #[test]
    fn partial_worker_snapshots_preserve_both_codex_periods() {
        let mut feed = Feed::default();
        feed.select(Source::Native);
        let t = crate::codex_quota::now();
        for samples in [
            crate::codex_quota::Samples::local(None, t - 120, Some((0., t + 600)), None),
            crate::codex_quota::Samples::local(None, t - 1, None, Some((37., t + 300))),
        ] {
            let (tx, rx) = mpsc::channel();
            feed.worker = Some(Worker {
                rx,
                cancel: Arc::new(AtomicBool::new(false)),
            });
            assert!(tx.send((empty(true, false), samples)).is_ok());
            assert!(feed.tick_local());
        }
        let view = feed.snapshot.unwrap();
        assert_eq!(view.data.quota.codex.left, Some(0.));
        assert_eq!(view.data.quota.codex_short.left, Some(37.));
        assert_eq!(view.age_minutes, Some(2));
    }
    #[test]
    fn no_automatic_retry_or_fake_snapshot_on_failure() {
        let mut f = Feed::default();
        f.select(Source::Legacy);
        let (tx, rx) = mpsc::channel();
        f.worker = Some(Worker {
            rx,
            cancel: Arc::new(AtomicBool::new(false)),
        });
        drop(tx);
        assert!(f.tick(false));
        assert!(!f.tick(false));
        let local = f.snapshot.unwrap();
        assert!(!local.loading && local.inbox.is_none() && local.data.quota.codex.left.is_none());
    }
    #[cfg(not(feature = "production"))]
    #[test]
    fn loopback_fixture_only() {
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let addr = listener.local_addr().unwrap();
        assert!(read(addr, "dingtalk/sync").is_none());
        assert!(read(addr, "aiquota").is_none());
        let join = std::thread::spawn(move || {
            let (mut client, _) = listener.accept().unwrap();
            let mut request = Vec::new();
            while !request.ends_with(b"\r\n\r\n") {
                let mut b = [0];
                client.read_exact(&mut b).unwrap();
                request.push(b[0]);
            }
            assert!(request.starts_with(b"GET /dingtalk HTTP/1.0\r\n"));
            client.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: application/json; charset=utf-8\r\nConnection: close\r\n\r\n{\"connected\":true,\"cards\":[{\"draft\":\"hidden\"}],\"stats\":{\"pending_total\":4,\"total_cards\":23}}").unwrap();
        });
        let info = stats(&read(addr, "dingtalk").unwrap()).unwrap();
        join.join().unwrap();
        assert_eq!((info.total, info.pending), (23, 4));
        assert!(info.draft.is_empty() && info.message.is_empty());
        assert!(stats(&serde_json::json!({"connected":false})).is_none());
    }
}

//! Demand-driven samples. No process enumeration or periodic timer in the worker.
use std::{
    collections::HashMap,
    os::windows::io::{AsHandle, AsRawHandle, OwnedHandle},
    sync::{
        mpsc::{self, Receiver, SyncSender},
        Mutex,
    },
    time::Instant,
};
use windows::{
    core::{HSTRING, PCWSTR, PWSTR},
    Win32::{
        Foundation::*,
        System::{Performance::*, ProcessStatus::*, Threading::*},
    },
};
const MIB: f64 = 1048576.;
static HELPERS: Mutex<Vec<(u32, OwnedHandle)>> = Mutex::new(Vec::new());
// Keep a process handle rather than re-opening a stale PID after the CLI exits.
pub(crate) struct Helper(u32);
impl Helper {
    pub fn track(child: &std::process::Child) -> Self {
        if let (Ok(handle), Ok(mut list)) = (child.as_handle().try_clone_to_owned(), HELPERS.lock())
        {
            list.push((child.id(), handle));
        }
        Self(child.id())
    }
}
impl Drop for Helper {
    fn drop(&mut self) {
        if let Ok(mut list) = HELPERS.lock() {
            list.retain(|(pid, _)| *pid != self.0);
        }
    }
}

#[derive(Default, Debug)]
pub(super) struct Stats {
    pub cpu: Option<f64>,
    pub private: Option<f64>,
    pub working: Option<f64>,
    pub commit: Option<f64>,
    pub gpu: Option<f64>,
    pub shared: Option<f64>,
    pub dedicated: Option<f64>,
    pub helpers: usize,
    pub notes: Option<u64>,
}
fn note_size() -> Option<u64> {
    let root = std::path::PathBuf::from(std::env::var_os("LOCALAPPDATA")?).join("LiliDesktop");
    let mut n = 0;
    for file in ["notes.sqlite", "notes.sqlite-wal", "notes.sqlite-shm"] {
        match std::fs::metadata(root.join(file)) {
            Ok(m) => n += m.len(),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
            Err(_) => return None,
        }
    }
    Some(n)
}
#[derive(Default)]
struct Cpu {
    previous: HashMap<u32, u64>,
    last: Option<Instant>,
}
fn ticks(t: FILETIME) -> u64 {
    (t.dwHighDateTime as u64) << 32 | t.dwLowDateTime as u64
}
unsafe fn process(h: HANDLE) -> (Option<u64>, Option<PROCESS_MEMORY_COUNTERS_EX2>) {
    let [mut birth, mut end, mut kernel, mut user] = [FILETIME::default(); 4];
    let time = GetProcessTimes(h, &mut birth, &mut end, &mut kernel, &mut user)
        .ok()
        .map(|_| ticks(kernel) + ticks(user));
    let mut mem = PROCESS_MEMORY_COUNTERS_EX2::default();
    mem.cb = std::mem::size_of_val(&mem) as u32;
    let valid = K32GetProcessMemoryInfo(
        h,
        (&mut mem as *mut PROCESS_MEMORY_COUNTERS_EX2).cast(),
        mem.cb,
    )
    .as_bool();
    (time, valid.then_some(mem))
}
impl Cpu {
    fn read(&mut self, stats: &mut Stats) -> Vec<u32> {
        let mut times = HashMap::new();
        let mut bytes = [0usize; 3];
        let mut memory_ok = true;
        let mut ids = vec![];
        let mut record = |pid, h| {
            ids.push(pid);
            let (time, mem) = unsafe { process(h) };
            if let Some(t) = time {
                times.insert(pid, t);
            }
            if let Some(m) = mem {
                bytes[0] += m.PrivateWorkingSetSize;
                bytes[1] += m.WorkingSetSize;
                bytes[2] += m.PrivateUsage;
            } else {
                memory_ok = false;
            }
        };
        record(std::process::id(), unsafe { GetCurrentProcess() });
        if let Ok(list) = HELPERS.lock() {
            stats.helpers = list.len();
            for (pid, h) in list.iter() {
                record(*pid, HANDLE(h.as_raw_handle()));
            }
        }
        let now = Instant::now();
        if let Some(old) = self.last.replace(now) {
            let elapsed = (now - old).as_secs_f64();
            let n = unsafe { GetActiveProcessorCount(u16::MAX) };
            if elapsed > 0.
                && n > 0
                && times.len() == ids.len()
                && self.previous.contains_key(&std::process::id())
            {
                let delta = times
                    .iter()
                    .map(|(pid, t)| t.saturating_sub(*self.previous.get(pid).unwrap_or(t)))
                    .sum::<u64>();
                stats.cpu = Some((delta as f64 / 100000. / elapsed / n as f64).clamp(0., 100.));
            }
        }
        self.previous = times;
        if memory_ok {
            if bytes[0] > 0 {
                stats.private = Some(bytes[0] as f64 / MIB);
            }
            stats.working = Some(bytes[1] as f64 / MIB);
            stats.commit = Some(bytes[2] as f64 / MIB);
        }
        ids
    }
}
struct Gpu {
    query: isize,
    ids: Vec<u32>,
    counters: Vec<(usize, isize)>,
    created: Instant,
}
impl Drop for Gpu {
    fn drop(&mut self) {
        unsafe {
            PdhCloseQuery(self.query);
        }
    }
}
fn matches_pid(instance: &str, ids: &[u32]) -> bool {
    instance
        .strip_prefix("pid_")
        .and_then(|s| s.split_once('_'))
        .and_then(|(pid, _)| pid.parse::<u32>().ok())
        .is_some_and(|pid| ids.contains(&pid))
}
impl Gpu {
    unsafe fn register(&mut self, object: &str, fields: &[(usize, &str)]) {
        let name = HSTRING::from(object);
        let (mut counters, mut instances) = (0, 0);
        let items = |c, i, cn: &mut u32, in_: &mut u32| {
            PdhEnumObjectItemsW(
                PCWSTR::null(),
                PCWSTR::null(),
                &name,
                c,
                cn,
                i,
                in_,
                PERF_DETAIL_WIZARD,
                0,
            )
        };
        if items(PWSTR::null(), PWSTR::null(), &mut counters, &mut instances) != PDH_MORE_DATA
            || instances > 4_000_000
            || counters > 65536
        {
            return;
        }
        let mut c = vec![0u16; counters as usize + 32];
        let mut i = vec![0u16; instances as usize + 2048];
        counters = c.len() as u32;
        instances = i.len() as u32;
        if items(
            PWSTR(c.as_mut_ptr()),
            PWSTR(i.as_mut_ptr()),
            &mut counters,
            &mut instances,
        ) != 0
        {
            return;
        }
        for entry in i.split(|ch| *ch == 0).take_while(|s| !s.is_empty()) {
            let instance = String::from_utf16_lossy(entry);
            if !matches_pid(&instance, &self.ids) {
                continue;
            }
            for &(idx, key) in fields {
                let path = HSTRING::from(format!(r"\{object}({instance})\{key}"));
                let mut h = 0;
                if PdhAddEnglishCounterW(self.query, &path, 0, &mut h) == 0 {
                    self.counters.push((idx, h));
                }
            }
        }
    }
    unsafe fn open(ids: Vec<u32>) -> Option<Self> {
        let mut query = 0;
        if PdhOpenQueryW(PCWSTR::null(), 0, &mut query) != 0 {
            return None;
        }
        let mut g = Self {
            query,
            ids,
            counters: vec![],
            created: Instant::now(),
        };
        g.register("GPU Engine", &[(0, "Utilization Percentage")]);
        g.register(
            "GPU Process Memory",
            &[(1, "Shared Usage"), (2, "Dedicated Usage")],
        );
        Some(g)
    }
    unsafe fn read(&self, out: &mut Stats) {
        if self.counters.is_empty() || PdhCollectQueryData(self.query) != 0 {
            return;
        }
        for &(i, h) in &self.counters {
            let mut v = PDH_FMT_COUNTERVALUE::default();
            let fmt = if i == 0 {
                PDH_FMT_DOUBLE
            } else {
                PDH_FMT_LARGE
            };
            if PdhGetFormattedCounterValue(h, fmt, None, &mut v) != 0 || v.CStatus > 1 {
                continue;
            }
            if i == 0 {
                let load = v.Anonymous.doubleValue;
                if load.is_finite() && load >= 0. {
                    out.gpu = Some(out.gpu.unwrap_or(0.).max(load));
                }
            } else {
                let dest = if i == 1 {
                    &mut out.shared
                } else {
                    &mut out.dedicated
                };
                *dest = Some(dest.unwrap_or(0.) + v.Anonymous.largeValue as f64 / MIB);
            }
        }
    }
}
pub(super) struct Worker {
    ask: SyncSender<()>,
    rx: Receiver<Stats>,
}
impl Worker {
    pub fn new() -> std::io::Result<Self> {
        let (ask, requests) = mpsc::sync_channel(1);
        let (tx, rx) = mpsc::sync_channel(1);
        std::thread::Builder::new()
            .name("study-performance".into())
            .spawn(move || {
                let mut cpu = Cpu::default();
                let mut gpu: Option<Gpu> = None;
                while requests.recv().is_ok() {
                    let mut stats = Stats::default();
                    let ids = cpu.read(&mut stats);
                    if gpu.as_ref().is_none_or(|g| {
                        g.ids != ids
                            || g.created.elapsed().as_secs()
                                >= if g.counters.is_empty() { 10 } else { 60 }
                    }) {
                        gpu = unsafe { Gpu::open(ids) };
                    }
                    if let Some(g) = &gpu {
                        unsafe { g.read(&mut stats) }
                    }
                    stats.notes = note_size();
                    if tx.send(stats).is_err() {
                        break;
                    }
                }
            })?;
        Ok(Self { ask, rx })
    }
    pub fn next(&self) -> Option<Stats> {
        let value = self.rx.try_recv().ok();
        let _ = self.ask.try_send(());
        value
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn pid_is_exact() {
        assert!(matches_pid("pid_120_luid_0_phys_0", &[120]));
        assert!(!matches_pid("pid_120_luid_0", &[12]));
        assert!(!matches_pid("xpid_12_luid_0", &[12]));
    }
    #[test]
    fn live_process_only() {
        let worker = Worker::new().unwrap();
        for _ in 0..2 {
            worker.ask.send(()).unwrap();
            let stat = worker
                .rx
                .recv_timeout(std::time::Duration::from_secs(12))
                .unwrap();
            assert!(stat.working.is_some_and(|m| m > 0.));
            assert!(stat.commit.is_some_and(|m| m > 0.));
            assert!(stat
                .private
                .zip(stat.working)
                .is_some_and(|(p, w)| p > 0. && p <= w));
            assert_eq!(stat.helpers, 0);
        }
    }
}

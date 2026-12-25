//! Opt-in local Codex activity. Observe lifecycle record headers only.
//! Never parse user messages, tool arguments or responses into the application model.
use super::*;
use crate::mascot::State;
use std::{
    collections::{HashMap, HashSet},
    fs::{File, OpenOptions},
    io::{Read, Seek, SeekFrom},
    os::windows::{
        fs::{MetadataExt, OpenOptionsExt},
        io::AsRawHandle,
    },
    time::{Duration, SystemTime},
};
use windows::Win32::{
    Storage::FileSystem::*,
    System::{Threading::WaitForSingleObject, IO::*},
};
const MAX_AGE: Duration = Duration::from_secs(20 * 60);
const TAIL: u64 = 4 * 1024 * 1024;

#[derive(Default)]
struct Cursor {
    offset: u64,
    header: Vec<u8>,
    ignore: bool,
    state: State,
}
impl Cursor {
    fn feed(&mut self, bytes: &[u8]) {
        for part in bytes.split_inclusive(|&b| b == b'\n') {
            let end = part.last() == Some(&b'\n');
            if !self.ignore {
                // Keep only the fixed event envelope. The first quote after the
                // event name ends our inspection of this line.
                for &c in part {
                    if c == b'\n' {
                        break;
                    }
                    self.header.push(c);
                    if self.header.len() == 128 {
                        self.ignore = true;
                        break;
                    }
                    if c == b'"' && self.header.len() >= 36 {
                        let Some(kind) = event(&self.header) else {
                            continue;
                        };
                        self.state = match kind {
                            b"task_started" => State::Work,
                            b"task_complete" | b"turn_aborted" | b"turn_cancelled" => State::Idle,
                            b"exec_approval_request"
                            | b"apply_patch_approval_request"
                            | b"request_user_input"
                                if self.state != State::Idle =>
                            {
                                State::Wait
                            }
                            b"item_completed" | b"exec_command_end"
                                if self.state == State::Wait =>
                            {
                                State::Work
                            }
                            _ => self.state,
                        };
                        self.ignore = true;
                        break;
                    }
                }
            }
            if end {
                self.header.clear();
                self.ignore = false;
            }
        }
    }
    fn update(&mut self, file: &Path, len: u64) -> std::io::Result<()> {
        let mut f = File::open(file)?;
        if len < self.offset || len - self.offset > TAIL {
            *self = Self {
                offset: len.saturating_sub(TAIL),
                ignore: len > TAIL,
                ..Default::default()
            };
        }
        f.seek(SeekFrom::Start(self.offset))?;
        let mut left = len - self.offset;
        let mut block = [0u8; 16384];
        while left > 0 {
            let n = f.read(&mut block[..left.min(16384) as usize])?;
            if n == 0 {
                break;
            }
            self.feed(&block[..n]);
            self.offset += n as u64;
            left -= n as u64;
        }
        Ok(())
    }
}
pub(crate) fn event(line: &[u8]) -> Option<&[u8]> {
    let line = line.strip_prefix(b"{\"timestamp\":\"")?;
    let end = line.iter().position(|&x| x == b'"')?;
    let mut rest = line[end..].strip_prefix(b"\",")?;
    if let Some(ord) = rest.strip_prefix(b"\"ordinal\":") {
        let comma = ord.iter().position(|&b| b == b',')?;
        if !ord[..comma].iter().all(u8::is_ascii_digit) {
            return None;
        }
        rest = &ord[comma + 1..];
    }
    let kind = rest
        .strip_prefix(b"\"type\":\"event_msg\",\"payload\":{\"type\":\"")?
        .strip_suffix(b"\"")?;
    if kind.iter().all(|c| c.is_ascii_lowercase() || *c == b'_') {
        Some(kind)
    } else {
        None
    }
}
pub(crate) fn allowed(path: &Path) -> bool {
    let mut parts = path.components();
    for len in [4, 2, 2] {
        let Some(std::path::Component::Normal(value)) = parts.next() else {
            return false;
        };
        let s = value.to_string_lossy();
        if s.len() != len || !s.bytes().all(|v| v.is_ascii_digit()) {
            return false;
        }
    }
    let Some(std::path::Component::Normal(name)) = parts.next() else {
        return false;
    };
    let s = name.to_string_lossy();
    parts.next().is_none()
        && s.starts_with("rollout-")
        && s.ends_with(".jsonl")
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
}
pub struct Watch {
    root: PathBuf,
    dir: File,
    io: Box<OVERLAPPED>,
    buffer: Box<[u32; 4096]>,
    pending: bool,
    files: HashMap<PathBuf, (SystemTime, Cursor)>,
    retry: HashSet<PathBuf>,
}
impl Watch {
    pub(crate) fn root() -> Result<PathBuf> {
        let base = std::env::var_os("CODEX_HOME")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("USERPROFILE").map(|p| PathBuf::from(p).join(".codex")))
            .ok_or_else(|| Error::from(E_FAIL))?;
        Ok(base.join("sessions"))
    }
    pub fn open() -> Result<Self> {
        Self::new(Self::root()?)
    }
    fn new(root: PathBuf) -> Result<Self> {
        let dir = OpenOptions::new()
            .access_mode(FILE_LIST_DIRECTORY.0)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS.0 | FILE_FLAG_OVERLAPPED.0)
            .open(&root)?;
        let mut w = Self {
            root,
            dir,
            io: Box::default(),
            buffer: Box::new([0; 4096]),
            pending: false,
            files: HashMap::new(),
            retry: HashSet::new(),
        };
        w.arm()?;
        w.seed();
        Ok(w)
    }
    fn handle(&self) -> HANDLE {
        HANDLE(self.dir.as_raw_handle())
    }
    fn arm(&mut self) -> Result<()> {
        *self.io = OVERLAPPED::default();
        unsafe {
            ReadDirectoryChangesW(
                self.handle(),
                self.buffer.as_mut_ptr().cast(),
                16384,
                true,
                FILE_NOTIFY_CHANGE_FILE_NAME
                    | FILE_NOTIFY_CHANGE_LAST_WRITE
                    | FILE_NOTIFY_CHANGE_SIZE,
                None,
                Some(self.io.as_mut()),
                None,
            )?;
        }
        self.pending = true;
        Ok(())
    }
    fn seed(&mut self) {
        for relative in recent_dirs() {
            if let Ok(entries) = std::fs::read_dir(self.root.join(&relative)) {
                for item in entries.flatten() {
                    let path = relative.join(item.file_name());
                    if allowed(&path)
                        && item
                            .metadata()
                            .ok()
                            .and_then(|a| a.modified().ok())
                            .is_some_and(recent)
                    {
                        self.retry.insert(path);
                    }
                }
            }
        }
    }
    fn read_changes(&mut self) -> Result<()> {
        unsafe {
            let h = self.handle();
            if WaitForSingleObject(h, 0) == WAIT_TIMEOUT {
                return Ok(());
            }
            let mut len = 0;
            GetOverlappedResult(h, self.io.as_ref(), &mut len, false)?;
            self.pending = false;
            let bytes = std::slice::from_raw_parts(self.buffer.as_ptr().cast::<u8>(), len as usize);
            let mut pos = 0;
            while pos + 12 <= bytes.len() {
                let num = |k| {
                    u32::from_le_bytes(bytes[pos + k..pos + k + 4].try_into().unwrap()) as usize
                };
                let next = num(0);
                let n = num(8);
                if pos + 12 + n > bytes.len() {
                    break;
                }
                let name =
                    std::slice::from_raw_parts(bytes.as_ptr().add(pos + 12).cast::<u16>(), n / 2);
                let path = PathBuf::from(String::from_utf16_lossy(name));
                if allowed(&path) {
                    self.retry.insert(path);
                }
                if next < 12 || next % 4 != 0 {
                    break;
                }
                pos += next;
            }
            self.arm()?;
            if len == 0 {
                self.seed();
                self.retry.extend(self.files.keys().cloned());
            }
        }
        Ok(())
    }
    pub fn poll(&mut self) -> Result<State> {
        self.read_changes()?;
        for path in std::mem::take(&mut self.retry) {
            let file = self.root.join(&path);
            let Some(info) = file.symlink_metadata().ok().filter(|v| {
                v.is_file() && v.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0 == 0
            }) else {
                self.files.remove(&path);
                continue;
            };
            let Ok(stamp) = info.modified() else { continue };
            if !recent(stamp) {
                continue;
            }
            if !file.canonicalize()?.starts_with(self.root.canonicalize()?) {
                continue;
            }
            let (seen, cursor) = self
                .files
                .entry(path.clone())
                .or_insert_with(|| (stamp, Cursor::default()));
            *seen = stamp;
            if cursor.update(&file, info.len()).is_err() {
                self.retry.insert(path);
            }
        }
        self.files.retain(|_, (stamp, _)| recent(*stamp));
        let count = |state| {
            self.files
                .values()
                .filter(|(_, c)| c.state == state)
                .count()
        };
        Ok(State::combine(count(State::Work), count(State::Wait)))
    }
}
pub(crate) fn recent_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    let date = unsafe { GetLocalTime() };
    let (mut y, mut m, mut d) = (date.wYear, date.wMonth, date.wDay);
    for _ in 0..2 {
        let relative = PathBuf::from(format!("{y:04}/{m:02}/{d:02}"));
        dirs.push(relative);
        if d > 1 {
            d -= 1
        } else {
            if m == 1 {
                m = 12;
                y -= 1
            } else {
                m -= 1
            }
            d = match m {
                2 if y % 4 == 0 && (y % 100 != 0 || y % 400 == 0) => 29,
                2 => 28,
                4 | 6 | 9 | 11 => 30,
                _ => 31,
            }
        }
    }

    dirs
}
fn recent(stamp: SystemTime) -> bool {
    stamp.elapsed().unwrap_or_default() < MAX_AGE
}
impl Drop for Watch {
    fn drop(&mut self) {
        if self.pending {
            unsafe {
                let handle = self.handle();
                let _ = CancelIoEx(handle, Some(self.io.as_ref()));
                let _ = GetOverlappedResult(handle, self.io.as_ref(), &mut 0, true);
            }
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    fn line(name: &str) -> String {
        format!("{{\"timestamp\":\"2026-01-01T00:00:00Z\",\"type\":\"event_msg\",\"payload\":{{\"type\":\"{name}\"}}}}\n")
    }
    #[test]
    fn partial_start_wait_resume_stop() {
        let mut with_ordinal = Cursor::default();
        with_ordinal.feed(
            line("task_started")
                .replacen(",\"type\":", ",\"ordinal\":134,\"type\":", 1)
                .as_bytes(),
        );
        assert_eq!(with_ordinal.state, State::Work);
        let mut c = Cursor::default();
        c.feed(
            line("task_started")
                .replace("event_msg", "response_item")
                .as_bytes(),
        );
        assert_eq!(c.state, State::Idle);
        for (kind, expected) in [
            ("task_started", State::Work),
            ("exec_approval_request", State::Wait),
            ("item_completed", State::Work),
            ("turn_aborted", State::Idle),
            ("task_started", State::Work),
            ("task_complete", State::Idle),
        ] {
            for chunk in line(kind).as_bytes().chunks(3) {
                c.feed(chunk);
            }
            assert_eq!(c.state, expected)
        }
        assert!(!allowed(Path::new("2026/01/02/../other.jsonl")));
    }
    #[test]
    fn windows_directory_notifications() {
        use std::io::Write;
        let root = std::env::temp_dir().join(format!(
            "shanhe-watch-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(SystemTime::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let dir = root.join("2024/01/02");
        std::fs::create_dir_all(&dir).unwrap();
        let mut watch = Watch::new(root.clone()).unwrap();
        for (name, kind, want) in [
            ("a", "task_started", State::Work),
            ("a", "request_user_input", State::Wait),
            ("b", "task_started", State::Wait),
            ("b", "exec_approval_request", State::Wait),
            ("a", "item_completed", State::Wait),
            ("b", "item_completed", State::Work),
            ("a", "request_user_input", State::Wait),
            ("b", "task_complete", State::Wait),
            ("a", "task_complete", State::Idle),
        ] {
            let file = dir.join(format!("rollout-{name}.jsonl"));
            OpenOptions::new()
                .append(true)
                .create(true)
                .open(file)
                .unwrap()
                .write_all(line(kind).as_bytes())
                .unwrap();
            for _ in 0..75 {
                if watch.poll().unwrap() == want {
                    break;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            assert_eq!(watch.poll().unwrap(), want);
        }
        drop(watch);
        for name in ["a", "b"] {
            std::fs::remove_file(dir.join(format!("rollout-{name}.jsonl"))).unwrap()
        }
        for d in dir.ancestors().take(4) {
            std::fs::remove_dir(d).unwrap();
        }
    }
}

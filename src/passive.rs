//! Optional local observations. No network, subprocess, authentication or plugin settings.
use super::*;
use crate::codex_quota::Samples;
use serde_json::Value;
use std::{
    fs::File,
    io::{Read, Seek, SeekFrom},
    os::windows::fs::MetadataExt,
    sync::atomic::{AtomicBool, Ordering},
    time::SystemTime,
};
use windows::Win32::System::{Diagnostics::ToolHelp::*, Time::SystemTimeToFileTime};

pub(crate) const AGE: i64 = 1200;
const WEEK: i64 = 7 * 86400;
const TAIL: u64 = 1024 * 1024;
#[derive(Debug, PartialEq)]
struct Observation {
    scope: Option<u64>,
    stamp: i64,
    week: Option<(f64, i64)>,
    short: Option<(f64, i64)>,
}

pub(crate) fn utc_seconds(text: &str) -> Option<i64> {
    let bytes = text.as_bytes();
    if !text.is_ascii()
        || !matches!(bytes.len(), 20 | 24)
        || !text.ends_with('Z')
        || bytes[4] != b'-'
        || bytes[7] != b'-'
        || bytes[10] != b'T'
        || bytes[13] != b':'
        || bytes[16] != b':'
        || (bytes.len() == 24
            && (bytes[19] != b'.' || !bytes[20..23].iter().all(u8::is_ascii_digit)))
    {
        return None;
    }
    let time = SYSTEMTIME {
        wYear: text[..4].parse().ok()?,
        wMonth: text[5..7].parse().ok()?,
        wDay: text[8..10].parse().ok()?,
        wHour: text[11..13].parse().ok()?,
        wMinute: text[14..16].parse().ok()?,
        wSecond: text[17..19].parse().ok()?,
        ..Default::default()
    };
    let mut ticks = FILETIME::default();
    unsafe {
        SystemTimeToFileTime(&time, &mut ticks).ok()?;
    }
    Some(
        (((ticks.dwHighDateTime as u64) << 32) | ticks.dwLowDateTime as u64) as i64 / 10_000_000
            - 11644473600,
    )
}
fn parse(line: &[u8], now: i64) -> Option<Observation> {
    if line.len() > 8192 || !line.starts_with(b"{\"timestamp\":\"") {
        return None;
    }
    const MARK: &[u8] = br#""type":"event_msg","payload":{"type":"token_count""#;
    let header = &line[..line.len().min(128)];
    let pos = header.windows(MARK.len()).position(|w| w == MARK)?;
    if activity::event(&header[..pos + MARK.len()])? != b"token_count" {
        return None;
    }
    let v: Value = serde_json::from_slice(line).ok()?;
    if v["type"] != "event_msg" || v["payload"]["type"] != "token_count" {
        return None;
    }
    let stamp = utc_seconds(v["timestamp"].as_str()?)?;
    if !(0..AGE).contains(&(now - stamp)) {
        return None;
    }
    let limits = &v["payload"]["rate_limits"];
    if limits["limit_id"] != "codex" {
        return None;
    }
    let window = |minutes: i64| {
        ["primary", "secondary"].into_iter().find_map(|key| {
            let w = &limits[key];
            let percent = w["used_percent"].as_f64()?;
            let until = w["resets_at"].as_i64()?;
            (w["window_minutes"] == minutes
                && (0.0..=100.).contains(&percent)
                && until > now
                && until <= stamp + minutes * 60)
                .then_some((100. - percent, until))
        })
    };
    let week = window(WEEK / 60);
    let short = window(300);
    (week.is_some() || short.is_some()).then_some(Observation {
        scope: crate::codex_quota::scope(limits),
        stamp,
        week,
        short,
    })
}
fn latest(root: &Path, now: i64, cancel: &AtomicBool) -> Option<Samples> {
    let root = root.canonicalize().ok()?;
    let mut files = Vec::new();
    for rel in activity::recent_dirs() {
        let folder = root.join(&rel);
        if !folder.canonicalize().is_ok_and(|p| p.starts_with(&root)) {
            continue;
        }
        let Ok(entries) = std::fs::read_dir(folder) else {
            continue;
        };
        for entry in entries.flatten() {
            if cancel.load(Ordering::Relaxed) {
                return None;
            }
            if !activity::allowed(&rel.join(entry.file_name())) {
                continue;
            }
            let Ok(m) = entry.metadata() else { continue };
            if !m.is_file()
                || m.file_attributes()
                    & windows::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT.0
                    != 0
            {
                continue;
            }
            if let Ok(t) = m.modified() {
                if t.elapsed().is_ok_and(|a| a.as_secs() < AGE as u64) {
                    files.push((t, entry.path()));
                }
            }
        }
    }
    files.sort_unstable_by(|a, b| b.0.cmp(&a.0));
    let mut bytes = Vec::new();
    let mut best: Option<Samples> = None;
    for (_, path) in files.into_iter().take(4) {
        if cancel.load(Ordering::Relaxed) {
            return None;
        }
        let Ok(mut f) = File::open(path) else {
            continue;
        };
        let Ok(meta) = f.metadata() else { continue };
        let start = meta.len().saturating_sub(TAIL);
        bytes.clear();
        if f.seek(SeekFrom::Start(start)).is_err() || f.take(TAIL).read_to_end(&mut bytes).is_err()
        {
            continue;
        }
        let mut lines = bytes.split(|&c| c == b'\n');
        if start > 0 {
            lines.next();
        }
        let mut lines = lines.rev();
        lines.next(); // A writer may be appending a partial record.
        let mut file = Samples::default();
        for line in lines {
            if cancel.load(Ordering::Relaxed) {
                return None;
            }
            let Some(o) = parse(line, now) else { continue };
            file.merge(Samples::local(o.scope, o.stamp, o.week, o.short), now);
            if file.complete() {
                break;
            }
        }
        if file != Samples::default() {
            best.get_or_insert_with(Samples::default).merge(file, now);
        }
    }
    best
}

pub(crate) fn flclash() -> Option<bool> {
    unsafe {
        let handle = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0).ok()?;
        let mut entry = PROCESSENTRY32W {
            dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        let mut next = Process32FirstW(handle, &mut entry);
        let mut found = None;
        while next.is_ok() {
            let end = entry
                .szExeFile
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(entry.szExeFile.len());
            if String::from_utf16_lossy(&entry.szExeFile[..end]).eq_ignore_ascii_case("flclash.exe")
            {
                found = Some(true);
                break;
            }
            next = Process32NextW(handle, &mut entry);
        }
        if next.is_err_and(|e| e.code() == ERROR_NO_MORE_FILES.to_hresult()) {
            found = Some(false);
        }
        let _ = CloseHandle(handle);
        found
    }
}
pub(crate) fn read(cancel: &AtomicBool) -> (modules::Local, Samples) {
    let mut out = bridge::empty(true, false);
    let now = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64;
    let samples = activity::Watch::root()
        .ok()
        .and_then(|root| latest(&root, now, cancel))
        .unwrap_or_default();
    if !cancel.load(Ordering::Relaxed) {
        out.flclash_process = flclash();
        out.selection = crate::flclash::selection();
    }
    (out, samples)
}

#[cfg(test)]
mod tests {
    use super::*;
    const NOW: i64 = 1767225600;
    fn sample() -> String {
        format!(
            r#"{{"timestamp":"2026-01-01T00:00:00.321Z","ordinal":134,"type":"event_msg","payload":{{"type":"token_count","info":null,"rate_limits":{{"limit_id":"codex","primary":{{"window_minutes":300,"used_percent":97,"resets_at":1767235600}},"secondary":{{"window_minutes":10080,"used_percent":23.5,"resets_at":{}}}}}}}}}"#,
            NOW + WEEK
        )
    }
    #[test]
    fn weekly_by_duration() {
        let s = sample();
        assert_eq!(
            parse(s.as_bytes(), NOW).unwrap().week,
            Some((76.5, NOW + WEEK))
        );
        assert_eq!(
            parse(s.as_bytes(), NOW).unwrap().short,
            Some((3., 1767235600))
        );
        assert!(parse(s.replace("1767235600", "1767225600").as_bytes(), NOW)
            .unwrap()
            .short
            .is_none());
        let primary = s
            .replace("primary", "other")
            .replace("secondary", "primary")
            .replace("\"ordinal\":134,", "");
        assert_eq!(
            parse(primary.as_bytes(), NOW).unwrap().week,
            Some((76.5, NOW + WEEK))
        );
        assert!(parse(s.as_bytes(), NOW + AGE).is_none());
        assert!(parse(s.as_bytes(), NOW - 1).is_none());
    }
    #[test]
    fn short_only_when_week_is_missing_or_invalid() {
        for invalid in ["101", "-1", "null"] {
            let s = sample().replace("23.5", invalid);
            let o = parse(s.as_bytes(), NOW).unwrap();
            assert_eq!(o.week, None);
            assert_eq!(o.short, Some((3., 1767235600)));
        }
    }
    #[test]
    fn rejects_invalid_unrelated_and_expired() {
        for (a, b) in [
            ("codex", "other"),
            ("token_count", "response_item"),
            ("10080", "300"),
            ("23.5", "101"),
            ("23.5", "-1"),
            ("1767830400", "1767225600"),
            ("01-01", "02-30"),
        ] {
            assert!(
                parse(
                    sample().replace("1767235600", "0").replace(a, b).as_bytes(),
                    NOW
                )
                .is_none(),
                "{a}"
            );
        }
    }
    #[test]
    fn newest_complete_record() {
        let root = std::env::temp_dir().join(format!(
            "shanhe-observe-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(SystemTime::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let dir = root.join(&activity::recent_dirs()[0]);
        std::fs::create_dir_all(&dir).unwrap();
        let a = dir.join("rollout-a.jsonl");
        let b = dir.join("rollout-b.jsonl");
        std::fs::write(
            &a,
            format!(
                "{}\n{}",
                sample().replace("00:00:00", "00:00:02"),
                sample().replace("00:00:00", "00:00:04")
            ),
        )
        .unwrap();
        std::fs::write(&b, format!("{}\n", sample())).unwrap();
        assert_eq!(
            latest(&root, NOW + 10, &AtomicBool::new(false))
                .unwrap()
                .stamps(),
            (Some(NOW + 2), Some(NOW + 2))
        );
        let weekly = sample().replace("primary", "unused");
        let short = sample()
            .replace("secondary", "unused")
            .replace("00:00:00", "00:00:03");
        std::fs::write(&a, format!("{weekly}\n{short}\n")).unwrap();
        assert_eq!(
            latest(&root, NOW + 10, &AtomicBool::new(false))
                .unwrap()
                .stamps(),
            (Some(NOW), Some(NOW + 3))
        );
        assert_eq!(latest(&root, NOW + 10, &AtomicBool::new(true)), None);
        for f in [a, b] {
            std::fs::remove_file(f).unwrap();
        }
        for d in dir.ancestors().take(4) {
            std::fs::remove_dir(d).unwrap();
        }
    }
    #[test]
    #[ignore = "manual, no values or paths logged"]
    fn local_quota_present() {
        let (data, samples) = read(&AtomicBool::new(false));
        assert!(samples.stamps().0.is_some());
        assert!(data.flclash_process.is_some());
    }
}

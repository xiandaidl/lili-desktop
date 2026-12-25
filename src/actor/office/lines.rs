use std::{
    fs::{self, OpenOptions},
    io::{Read, Write},
    os::windows::fs::{MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
    time::{Duration, Instant, SystemTime},
};
use windows::Win32::Storage::FileSystem::{
    FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_OPEN_REPARSE_POINT,
};

const FILE: &str = "小狸台词.txt";
const MAX_BYTES: u64 = 8192;
const GROUPS: [&str; 3] = ["[休息]", "[忙碌]", "[等待]"];
pub(super) const DEFAULTS: [[&str; 3]; 3] = [
    ["今天先做哪件？", "喝口水，歇一歇", "我在这儿陪你"],
    ["认真干活呢", "键盘响起来啦", "我在忙着呢"],
    ["等你确认一下", "这里需要确认", "请看看这一步"],
];

fn template() -> String {
    let mut text = String::from(
        "# 小狸的气泡台词，请用 UTF-8 保存。保留下面三个分组标题。\r\n\
         # 每行一句，每句最多 8 个字符，标点也算。每组 1 至 16 句，组内重复会去掉。\r\n\
         # 忙碌时先说该组第一句。空行及以 # 开头的行会跳过。\r\n\
         # 保存后约 5 秒更新。格式有误时沿用上次有效内容。\r\n",
    );
    for (header, lines) in GROUPS.iter().zip(DEFAULTS) {
        text.push_str(&format!("\r\n{header}\r\n{}\r\n", lines.join("\r\n")));
    }
    text
}

fn regular(meta: &fs::Metadata) -> bool {
    meta.is_file() && meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0 == 0
}

/// Called only by the settings action. Never truncate an existing user's file.
pub(crate) fn prepare_lines(root: &Path) -> anyhow::Result<PathBuf> {
    fs::create_dir_all(root)?;
    let path = root.join(FILE);
    match OpenOptions::new().create_new(true).write(true).open(&path) {
        Ok(mut file) => {
            file.write_all(template().as_bytes())?;
            file.sync_all()?;
        }
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
            anyhow::ensure!(
                regular(&fs::symlink_metadata(&path)?),
                "台词路径不是普通文件"
            );
        }
        Err(e) => return Err(e.into()),
    }
    Ok(path)
}

// View is Copy. Keep the chosen UTF-16 text with the pose so that recreating
// a D2D target does not reset the current line or allocate per typing frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Line {
    units: [u16; 16],
    len: usize,
}
impl Line {
    pub(super) fn parse(text: &str) -> Option<Self> {
        if !(1..=8).contains(&text.chars().count()) || text.chars().any(char::is_control) {
            return None;
        }
        let mut result = Self {
            units: [0; 16],
            len: 0,
        };
        for u in text.encode_utf16() {
            result.units[result.len] = u;
            result.len += 1;
        }
        Some(result)
    }
    pub(super) fn first(group: usize) -> Self {
        Self::parse(DEFAULTS[group][0]).unwrap()
    }
    pub(super) fn text(&self) -> &[u16] {
        &self.units[..self.len]
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(super) struct Lines(pub(super) [Vec<Line>; 3]);
impl Default for Lines {
    fn default() -> Self {
        Self(DEFAULTS.map(|group| group.map(|s| Line::parse(s).unwrap()).to_vec()))
    }
}
impl Lines {
    fn parse(text: &str) -> Option<Self> {
        let mut groups: [Vec<Line>; 3] = Default::default();
        let mut seen = [false; 3];
        let mut group: Option<usize> = None;
        for raw in text.trim_start_matches('\u{feff}').lines() {
            let s = raw.trim();
            if s.is_empty() || s.starts_with('#') {
                continue;
            }
            if let Some(i) = GROUPS.iter().position(|h| *h == s) {
                if seen[i] {
                    return None;
                }
                seen[i] = true;
                group = Some(i);
            } else {
                if s.starts_with('[') {
                    return None;
                }
                let lines = &mut groups[group?];
                let line = Line::parse(s)?;
                if !lines.contains(&line) {
                    if lines.len() == 16 {
                        return None;
                    }
                    lines.push(line);
                }
            }
        }
        groups.iter().all(|g| !g.is_empty()).then_some(Self(groups))
    }
}

pub(super) struct Watch {
    path: PathBuf,
    next: Instant,
    stamp: Option<(SystemTime, u64)>,
}
impl Watch {
    pub(super) fn new(root: &Path, now: Instant) -> Self {
        Self {
            path: root.join(FILE),
            next: now,
            stamp: None,
        }
    }
    pub(super) fn poll(&mut self, now: Instant) -> Option<Lines> {
        if now < self.next {
            return None;
        }
        self.next = now + Duration::from_secs(5);
        let meta = fs::symlink_metadata(&self.path).ok()?;
        if !regular(&meta) || meta.len() > MAX_BYTES {
            return None;
        }
        let stamp = (meta.modified().ok()?, meta.len());
        if self.stamp == Some(stamp) {
            return None;
        }
        let file = OpenOptions::new()
            .read(true)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT.0)
            .open(&self.path)
            .ok()?;
        if !regular(&file.metadata().ok()?) {
            return None;
        }
        let mut text = String::new();
        file.take(MAX_BYTES + 1).read_to_string(&mut text).ok()?;
        if text.len() as u64 != stamp.1 {
            return None;
        }
        let lines = Lines::parse(&text)?;
        self.stamp = Some(stamp);
        Some(lines)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn template_and_utf8_limits() {
        assert_eq!(Lines::parse(&template()).unwrap(), Lines::default());
        let text = "\u{feff}[等待]\r\n等你\r\n[忙碌]\r\n干活\r\n干活\r\n[休息]\r\n一二三四五六七八";
        let lines = Lines::parse(text).unwrap();
        assert_eq!(lines.0[1].len(), 1);
        assert!(Lines::parse(&format!("{text}九")).is_none());
        assert!(Lines::parse(&format!("{text}\n[休息]\n重复")).is_none());
        assert!(Lines::parse(&text.replace("[等待]", "[其他]")).is_none());
        assert!(Lines::parse(&text.replace("等你", "")).is_none());
        assert!(Lines::parse(&format!(
            "{text}{}",
            (0..16).map(|n| format!("\n第{n}条")).collect::<String>()
        ))
        .is_none());
        assert_eq!(Line::parse("😊😊😊😊😊😊😊😊").unwrap().text().len(), 16);
    }

    #[test]
    fn watching_is_read_only_and_preparing_never_overwrites() -> anyhow::Result<()> {
        let root = std::env::temp_dir().join(format!(
            "shanhe-lines-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(SystemTime::UNIX_EPOCH)?
                .as_nanos()
        ));
        let now = Instant::now();
        let mut watch = Watch::new(&root, now);
        assert!(watch.poll(now).is_none());
        assert!(!root.exists());
        let path = prepare_lines(&root)?;
        assert_eq!(fs::read_to_string(&path)?, template());
        assert!(watch.poll(now + Duration::from_secs(4)).is_none());
        assert_eq!(
            watch.poll(now + Duration::from_secs(5)),
            Some(Lines::default())
        );
        assert!(watch.poll(now + Duration::from_secs(10)).is_none());
        fs::write(&path, b"\xff\xff")?;
        assert!(watch.poll(now + Duration::from_secs(15)).is_none());
        let custom = "[休息]\n小憩\n[忙碌]\n干活\n[等待]\n等你";
        fs::write(&path, custom)?;
        assert_eq!(prepare_lines(&root)?, path);
        assert_eq!(fs::read_to_string(&path)?, custom);
        assert_eq!(
            watch.poll(now + Duration::from_secs(20)),
            Lines::parse(custom)
        );
        fs::write(&path, vec![b' '; MAX_BYTES as usize + 1])?;
        assert!(watch.poll(now + Duration::from_secs(25)).is_none());
        fs::remove_file(path)?;
        fs::remove_dir(root)?;
        Ok(())
    }
}

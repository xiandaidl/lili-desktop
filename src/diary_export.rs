//! Local diary exports. No shell, printer, remote template or intermediate plaintext.
use std::{
    fs::{self, OpenOptions},
    io::{ErrorKind, Write},
    os::windows::fs::{MetadataExt, OpenOptionsExt},
    path::{Component, Path, PathBuf, Prefix},
};
use windows::{core::PCWSTR, Win32::Storage::FileSystem::GetDriveTypeW};
mod pdf;
#[cfg(test)]
mod tests;
mod word;

type Row = (String, String, String);

fn valid_date(day: &str) -> bool {
    let b = day.as_bytes();
    if b.len() != 10
        || b[4] != b'-'
        || b[7] != b'-'
        || !b
            .iter()
            .enumerate()
            .all(|(i, x)| i == 4 || i == 7 || x.is_ascii_digit())
    {
        return false;
    }
    let y = day[..4].parse::<u32>().unwrap_or(0);
    let d = day[8..].parse::<u32>().unwrap_or(0);
    let max = match &day[5..7] {
        "02" if y % 4 == 0 && (y % 100 != 0 || y % 400 == 0) => 29,
        "02" => 28,
        "04" | "06" | "09" | "11" => 30,
        "01" | "03" | "05" | "07" | "08" | "10" | "12" => 31,
        _ => 0,
    };
    y > 0 && (1..=max).contains(&d)
}

fn local(path: &Path) -> bool {
    let Some(Component::Prefix(prefix)) = path.components().next() else {
        return false;
    };
    let (Prefix::Disk(letter) | Prefix::VerbatimDisk(letter)) = prefix.kind() else {
        return false;
    };
    let root = [letter as u16, 58, 92, 0];
    // DRIVE_REMOVABLE, DRIVE_FIXED and DRIVE_RAMDISK.
    path.is_absolute() && matches!(unsafe { GetDriveTypeW(PCWSTR(root.as_ptr())) }, 2 | 3 | 6)
}

pub(crate) fn write(
    dir: &Path,
    format: &str,
    from: &str,
    through: &str,
    rows: &[Row],
) -> Result<PathBuf, String> {
    if !valid_date(from) || !valid_date(through) || from > through {
        return Err("导出日期范围无效".into());
    }
    if rows.is_empty() {
        return Err("没有可导出的日记条目".into());
    }
    if !local(dir) {
        return Err("请选择本机导出目录".into());
    }
    let period = if from == through {
        from.to_owned()
    } else {
        format!("{from} 至 {through}")
    };
    let subtitle = format!("{period}    共 {} 条", rows.len());
    let bytes = match format {
        "md" => markdown(&subtitle, rows),
        "docx" => word::build(&subtitle, rows)?,
        "pdf" => pdf::build(&subtitle, rows)?,
        _ => return Err("不支持此导出格式".into()),
    };
    let err = |e: std::io::Error| format!("无法写入日记文件（{e}）");
    // Never follow a directory junction, symlink or cloud placeholder into another tree.
    for part in dir.ancestors().collect::<Vec<_>>().into_iter().rev() {
        if matches!(part.components().next_back(), Some(Component::ParentDir)) {
            return Err("请选择本机导出目录".into());
        }
        if let Err(e) = fs::symlink_metadata(part) {
            if e.kind() != ErrorKind::NotFound {
                return Err(err(e));
            }
            if let Err(e) = fs::create_dir(part) {
                if e.kind() != ErrorKind::AlreadyExists {
                    return Err(err(e));
                }
            }
        }
        let meta = fs::symlink_metadata(part).map_err(err)?;
        if !meta.is_dir() || meta.file_attributes() & 0x400 != 0 {
            return Err("请选择普通本机目录，不能导出到链接或重定向目录".into());
        }
    }
    for i in 0..10000 {
        let suffix = if i == 0 {
            String::new()
        } else {
            format!(" ({i})")
        };
        let path = dir.join(format!("工作日记 {period}{suffix}.{format}"));
        let mut file = match OpenOptions::new()
            .write(true)
            .share_mode(0)
            .create_new(true)
            .open(&path)
        {
            Err(e) if e.kind() == ErrorKind::AlreadyExists => continue,
            result => result.map_err(err)?,
        };
        if let Err(e) = file.write_all(&bytes).and_then(|_| file.sync_all()) {
            drop(file);
            let _ = fs::remove_file(&path);
            return Err(err(e));
        }
        return Ok(path);
    }
    Err("导出目录中同名文件过多，请另选目录".into())
}

// Normalize line breaks and disallow XML control characters. Never interpret the source as markup.
fn clean(s: &str) -> String {
    s.replace("\r\n", "\n")
        .replace(['\r', '\u{2028}', '\u{2029}'], "\n")
        .replace('\t', "    ")
        .chars()
        .map(|c| {
            if c != '\n' && (c.is_control() || matches!(c, '\u{fffe}' | '\u{ffff}')) {
                '□'
            } else {
                c
            }
        })
        .collect()
}

fn heading(row: &Row) -> String {
    format!("{}    {}", clean(&row.0), clean(&row.1))
}

fn body(row: &Row) -> String {
    if row.1.split('·').next().map(str::trim) == Some("钉钉") {
        clean(&crate::ding_links::clean(&row.2))
    } else {
        clean(&row.2)
    }
}

fn markdown(subtitle: &str, rows: &[Row]) -> Vec<u8> {
    let mut out = format!("# 工作日记\n\n{subtitle}\n");
    for row in rows {
        out.push_str("\n## ");
        for c in heading(row).chars() {
            if c.is_ascii_punctuation() && !matches!(c, ':' | '-' | '.' | ',' | '/') {
                out.push('\\')
            }
            out.push(if c == '\n' { ' ' } else { c });
        }
        let body = body(row);
        // A longer fence protects literal Markdown, images, HTML and embedded code blocks.
        let n = body.split(|c| c != '~').map(str::len).max().unwrap_or(0);
        let fence = "~".repeat((n + 1).max(3));
        out.push_str(&format!("\n\n{fence}\n{body}\n{fence}\n"));
    }
    out.into_bytes()
}

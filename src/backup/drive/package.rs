//! Bounded streaming format: magic, one DPAPI-protected manifest, then
//! DPAPI-protected chunks in fixed database order and sorted report order.
//! No archive path or unbounded file length is accepted from the sync folder.
use super::*;
use std::io::{self, Read};

const MAGIC: &[u8] = b"SHYJ-DPAPI-1\n";
const CHUNK: usize = 1024 * 1024;
const MANIFEST: usize = 4 * 1024 * 1024;

fn put(out: &mut File, plain: &mut [u8]) -> Result<()> {
    let encrypted = protect::transform(plain, true)?;
    out.write_all(&u32::try_from(encrypted.len())?.to_le_bytes())?;
    out.write_all(&encrypted)?;
    Ok(())
}

fn get(input: &mut File, max: usize) -> Result<Vec<u8>> {
    let mut size = [0; 4];
    input.read_exact(&mut size)?;
    let size = u32::from_le_bytes(size) as usize;
    ensure!((1..=max + 65536).contains(&size), "加密数据块长度无效");
    let mut cipher = vec![0; size];
    input.read_exact(&mut cipher)?;
    let plain = protect::transform(&mut cipher, false)?;
    ensure!(
        !plain.is_empty() && plain.len() <= max,
        "解密数据块长度异常"
    );
    Ok(plain)
}

fn files(manifest: &Value) -> Result<Vec<(PathBuf, &Value)>> {
    let map = manifest.as_object().context("镜像清单缺失")?;
    let v2 = manifest["format"] == "shanhe-local-v2";
    let partial = summaries::omissions(manifest)? > 0;
    ensure!(
        (v2 || manifest["format"] == "shanhe-local-v1")
            && map.len() == 5 + usize::from(v2) + usize::from(partial)
            && manifest["day"].is_string()
            && manifest["daily"].is_boolean()
            && manifest["stamp"].is_string(),
        "镜像格式不兼容"
    );
    let source = manifest["files"].as_object().context("文件清单缺失")?;
    let mut files = Vec::new();
    for name in NAMES {
        if let Some(entry) = source.get(name) {
            files.push((PathBuf::from(name), entry));
        }
    }
    ensure!(
        source.contains_key(NAMES[1])
            && source.contains_key(NAMES[2])
            && source.len() == files.len(),
        "镜像含未知文件或缺少正式库"
    );
    if v2 {
        let reports = summaries::entries(&manifest["reports"])?;
        let mut ordered: Vec<_> = reports.iter().collect();
        ordered.sort_unstable_by_key(|(name, _)| *name);
        for (name, entry) in ordered {
            files.push((Path::new("reports").join(name), entry));
        }
    }
    for (_, entry) in &files {
        ensure!(
            entry.as_object().is_some_and(|o| o.len() == 2)
                && entry["bytes"].as_u64().is_some_and(|n| n > 0)
                && entry["sha256"]
                    .as_str()
                    .is_some_and(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit())),
            "镜像摘要或长度无效"
        );
    }
    Ok(files)
}

pub(super) fn write(point: &Path, manifest: &Value, out: &mut File) -> Result<()> {
    let entries = files(manifest)?;
    let mut header = serde_json::to_vec(manifest)?;
    ensure!(header.len() <= MANIFEST, "备份清单过大");
    out.write_all(MAGIC)?;
    put(out, &mut header)?;
    let mut buf = vec![0; CHUNK];
    for (relative, info) in entries {
        let path = point.join(relative);
        normal(&path, false)?;
        let mut f = File::open(path)?;
        let mut left = info["bytes"].as_u64().unwrap();
        ensure!(left == f.metadata()?.len(), "备份在加密期间发生变化");
        while left > 0 {
            let n = left.min(CHUNK as u64) as usize;
            f.read_exact(&mut buf[..n])?;
            let result = put(out, &mut buf[..n]);
            protect::erase(&mut buf[..n]);
            result?;
            left -= n as u64;
        }
    }
    Ok(())
}

// Expose exactly one file as a bounded stream. Verify by hashing the decrypted
// bytes directly, without a plaintext verification copy in the sync folder.
struct Part<'a> {
    source: &'a mut File,
    left: u64,
    bytes: Vec<u8>,
    pos: usize,
}
impl Drop for Part<'_> {
    fn drop(&mut self) {
        protect::erase(&mut self.bytes);
    }
}
impl Read for Part<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        if self.pos == self.bytes.len() {
            if self.left == 0 {
                return Ok(0);
            }
            protect::erase(&mut self.bytes);
            let n = self.left.min(CHUNK as u64) as usize;
            self.bytes = get(self.source, n).map_err(|e| io::Error::other(e.to_string()))?;
            if self.bytes.len() != n {
                return Err(io::Error::other("镜像分块不完整"));
            }
            self.left -= n as u64;
            self.pos = 0;
        }
        let n = buf.len().min(self.bytes.len() - self.pos);
        buf[..n].copy_from_slice(&self.bytes[self.pos..self.pos + n]);
        self.pos += n;
        Ok(n)
    }
}

fn read(file: &Path, expected: Option<&Value>, target: Option<&Path>) -> Result<()> {
    normal(file, false)?;
    let mut input = OpenOptions::new().read(true).share_mode(1).open(file)?;
    let mut magic = [0; MAGIC.len()];
    input.read_exact(&mut magic)?;
    ensure!(magic == MAGIC, "不是受支持的加密镜像");
    let manifest: Value = serde_json::from_slice(&get(&mut input, MANIFEST)?)?;
    let entries = files(&manifest)?;
    if let Some(expected) = expected {
        ensure!(expected == &manifest, "同名镜像清单不同");
    }
    if let Some(target) = target {
        let name = point_name(
            manifest["day"].as_str().unwrap(),
            manifest["daily"].as_bool().unwrap(),
            manifest["stamp"].as_str().unwrap(),
        );
        ensure!(
            file.file_stem() == Some(name.as_ref()),
            "镜像名称与内部清单不符"
        );
        if manifest.get("reports").is_some() {
            fs::create_dir(target.join("reports"))?;
        }
    }
    for (relative, info) in entries {
        let len = info["bytes"].as_u64().unwrap();
        let mut part = Part {
            source: &mut input,
            left: len,
            bytes: Vec::new(),
            pos: 0,
        };
        if let Some(dir) = target {
            // The caller performs complete point_info checks including each
            // digest and SQLite integrity check before publishing this folder.
            let mut f = File::create_new(dir.join(relative))?;
            ensure!(io::copy(&mut part, &mut f)? == len, "解密文件长度不符");
            f.sync_all()?;
        } else {
            ensure!(digest::sha(part)? == info["sha256"], "解密回读摘要不符");
        }
    }
    ensure!(input.read(&mut [0])? == 0, "镜像尾部存在多余数据");
    if let Some(dir) = target {
        seal(dir, manifest)?;
    }
    Ok(())
}
pub(super) fn check(file: &Path, expected: &Value) -> Result<()> {
    read(file, Some(expected), None)
}
pub(super) fn extract(file: &Path, target: &Path) -> Result<()> {
    read(file, None, Some(target))
}

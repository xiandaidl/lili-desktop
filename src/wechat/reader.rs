//! Only the installed CLI's read-only JSON interface. No shell, MCP or login handling.
use super::*;
use anyhow::Context;
use serde_json::Value as V;
use std::{
    collections::{HashMap, HashSet},
    fs,
    io::Read,
    os::windows::process::CommandExt,
    process::{Command, Stdio},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    thread,
    time::Instant,
};
#[path = "../backup/digest.rs"]
mod digest;
const BIN_HASH: &str = "cd905af71ab8adf53b675bfac33f5b263516c95222ef6041f1a950b300a7e672";
const PAGE: usize = 100;
const OVERLAP: i64 = 300;
// Never hold a SQLite write lock across WXCLI calls. If a backlog is unusually
// large, retry a shorter time window rather than publish a partial page.
const MAX_BATCH: usize = 64 * 1024 * 1024;

#[derive(Default)]
pub(crate) struct Poll {
    next: Option<Instant>,
    worker: Option<thread::JoinHandle<()>>,
    stop: Arc<AtomicBool>,
}
static UPDATED: AtomicBool = AtomicBool::new(false);
impl Drop for Poll {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
    }
}
impl Poll {
    pub(crate) unsafe fn tick(&mut self, locked: bool) {
        if !crate::PRODUCTION || cfg!(test) {
            return;
        }
        if locked {
            self.stop.store(true, Ordering::Release);
            return;
        }
        if UPDATED.swap(false, Ordering::AcqRel) {
            super::ui::updated()
        }
        if self.worker.as_ref().is_some_and(|h| !h.is_finished())
            || self.next.is_some_and(|n| n > Instant::now())
        {
            return;
        }
        self.next = Some(Instant::now() + Duration::from_secs(8));
        let Ok(file) = path() else { return };
        if !file.is_file() {
            return;
        }
        self.stop = Arc::new(AtomicBool::new(false));
        let cancel = self.stop.clone();
        self.worker = thread::Builder::new()
            .name("private-journal".into())
            .spawn(move || {
                let Ok(mut db) = Store::open(&file) else {
                    return;
                };
                if !db.enabled().unwrap_or(false) {
                    return;
                }
                let due = db
                    .conn
                    .query_row("SELECT watermark FROM prefs", [], |r| r.get::<_, i64>(0))
                    .unwrap_or(0);
                let t = now();
                if due > 0 && (0..40).contains(&(t - due)) {
                    return;
                }
                let result = Cli::new(cancel).and_then(|mut cli| sync(&mut db, &mut cli, t));
                struct Notify;
                impl Drop for Notify {
                    fn drop(&mut self) {
                        UPDATED.store(true, Ordering::Release);
                    }
                }
                let _notify = Notify;
                let label = match result {
                    Ok(()) => {
                        let covered = db
                            .conn
                            .query_row("SELECT watermark FROM prefs", [], |r| r.get::<_, i64>(0))
                            .unwrap_or(0);
                        if covered < t {
                            "正在分批补读，请稍候".into()
                        } else {
                            format!(
                                "上次读取 {}",
                                local(covered).map(|d| d.1).unwrap_or_default()
                            )
                        }
                    }
                    Err(e) => {
                        if e.downcast_ref::<IdentityChanged>().is_some() {
                            return;
                        } else if e.downcast_ref::<Install>().is_some() {
                            "请检查 WXCLI 版本或初始化".into()
                        } else {
                            "读取未完成，稍后重试".into()
                        }
                    }
                };
                let _ = db.conn.execute(
                    "UPDATE prefs SET label=? WHERE enabled AND start<=?",
                    params![label, t],
                );
            })
            .ok();
    }
}
#[derive(Debug)]
pub(super) struct IdentityChanged;
#[derive(Debug)]
struct Install;
impl std::fmt::Display for IdentityChanged {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("账号来源变化")
    }
}
impl std::error::Error for IdentityChanged {}
impl std::fmt::Display for Install {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("WXCLI 不可用")
    }
}
impl std::error::Error for Install {}

pub(super) trait Source {
    fn identity(&self) -> Result<String>;
    fn json(&mut self, args: &[&str]) -> Result<V>;
}
struct Cli {
    file: PathBuf,
    dir: PathBuf,
    stop: Arc<AtomicBool>,
}
impl Cli {
    fn new(stop: Arc<AtomicBool>) -> Result<Self> {
        ensure!(crate::PRODUCTION && !cfg!(test), "仅限用户开启的正式程序");
        let file =
            PathBuf::from(std::env::var_os("LOCALAPPDATA").context(Install)?).join("wx-cli/wx.exe");
        let dir = PathBuf::from(std::env::var_os("USERPROFILE").context(Install)?).join(".wx-cli");
        if digest::sha(fs::File::open(&file).context(Install)?)? != BIN_HASH {
            return Err(Install.into());
        }
        Ok(Self { file, dir, stop })
    }
}
impl Source for Cli {
    fn identity(&self) -> Result<String> {
        ensure!(!self.stop.load(Ordering::Acquire), "已暂停");
        // Scope to the CLI's configured source, never infer identity from display names.
        let json: V =
            serde_json::from_slice(&fs::read(self.dir.join("config.json")).context(Install)?)
                .context(Install)?;
        let base = Path::new(json["db_dir"].as_str().context(Install)?);
        if !base.is_absolute() || !base.is_dir() {
            return Err(Install.into());
        }
        let name = fs::canonicalize(base)?.to_string_lossy().to_lowercase();
        digest::sha(name.as_bytes())
    }
    fn json(&mut self, args: &[&str]) -> Result<V> {
        ensure!(
            !self.stop.load(Ordering::Acquire)
                && matches!(args.first(), Some(&"sessions" | &"history" | &"contacts")),
            "只读"
        );
        let mut child = Command::new(&self.file)
            .current_dir(&self.dir)
            .args(args)
            .arg("--json")
            .creation_flags(0x08000000)
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .stdout(Stdio::piped())
            .spawn()?;
        let out = child.stdout.take().context("无法读取")?;
        const LIMIT: u64 = 8 * 1024 * 1024;
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        let read = thread::Builder::new().spawn(move || {
            let mut buf = Vec::new();
            let ok = out.take(LIMIT + 1).read_to_end(&mut buf).is_ok();
            let _ = tx.send((ok, buf));
        });
        let start = Instant::now();
        let mut done = false;
        while read.is_ok()
            && start.elapsed() < Duration::from_secs(20)
            && !self.stop.load(Ordering::Acquire)
        {
            match child.try_wait() {
                Ok(Some(code)) => {
                    done = code.success();
                    break;
                }
                Ok(None) => thread::sleep(Duration::from_millis(80)),
                Err(_) => break,
            }
        }
        if !done {
            let _ = child.kill();
            let _ = child.wait();
            anyhow::bail!("WXCLI 读取中断")
        }
        let (ok, buf) = rx.recv_timeout(Duration::from_secs(2))?;
        ensure!(ok && buf.len() <= LIMIT as usize, "输出异常");
        Ok(serde_json::from_slice(&buf)?)
    }
}
fn valid(v: &V) -> bool {
    let p = v["username"].as_str().unwrap_or_default();
    let id = p.to_ascii_lowercase();
    v["chat_type"] == "private"
        && v["is_group"] == false
        && !id.is_empty()
        && id.len() <= 128
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-' || b == b'.')
        && ![
            "-",
            "gh_",
            "biz_",
            "weixin",
            "brandservice",
            "brandsession",
            "notification",
            "qqmail",
            "fmessage",
            "mphelper",
            "filehelper",
            "newsapp",
            "weibo",
            "qqsafe",
            "weixinteam",
            "floatbottle",
            "medianote",
            "feedsapp",
            "tmessage",
            "qmessage",
            "weixinreminder",
            "officialaccounts",
            "notifymessage",
            "opencustomerservicemsg",
        ]
        .iter()
        .any(|s| id.starts_with(s))
}
fn complete(v: &V) -> Result<()> {
    let m = &v["meta"];
    ensure!(
        m.is_object()
            && m["unknown_shards"].as_array().is_some_and(|a| a.is_empty())
            && matches!(m["status"].as_str(), Some("ok" | "windowed")),
        "上游数据不完整"
    );
    Ok(())
}
fn check(source: &impl Source, id: &str) -> Result<()> {
    if source.identity()? != id {
        return Err(IdentityChanged.into());
    }
    Ok(())
}

// No live contact is classified by display name in the public edition.
#[cfg(not(test))]
const WORK_DEFAULTS: &[&str] = &[];
#[cfg(test)]
const WORK_DEFAULTS: &[&str] = &["示例甲", "示例乙"];

// Exercise the legacy binding rules only with explicit fixtures.
// Legacy stores may have retained an old display name only in message rows.
// Ambiguous identities stay unbound even if a future roster becomes unique.
// Never modify an existing contact's manual category or its recorded history.
fn defaults(
    tx: &Connection,
    account: &str,
    names: &HashMap<String, String>,
) -> Result<HashSet<String>> {
    let mut bound = HashSet::new();
    for &label in WORK_DEFAULTS {
        let existing: Option<Option<String>> = tx
            .query_row(
                "SELECT peer FROM work_defaults WHERE account=?1 AND label=?2",
                params![account, label],
                |r| r.get(0),
            )
            .optional()?;
        let peer = if let Some(known) = existing {
            known
        } else {
            let mut q=tx.prepare(
                "SELECT peer FROM contacts WHERE name=?1
                 UNION SELECT c.peer FROM contacts c JOIN messages m ON m.contact=c.id WHERE m.name=?1 LIMIT 2")?;
            let historical = q
                .query_map([label], |r| r.get::<_, String>(0))?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            let candidate = match historical.as_slice() {
                [id] => Some(id.clone()),
                [] => {
                    let mut matched = names
                        .iter()
                        .filter(|(_, name)| name.as_str() == label)
                        .map(|(id, _)| id);
                    let first = matched.next();
                    if matched.next().is_none() {
                        first.cloned()
                    } else {
                        None
                    }
                }
                _ => None,
            };
            tx.execute(
                "INSERT INTO work_defaults(account,label,peer) VALUES(?,?,?)",
                params![account, label, candidate],
            )?;
            candidate
        };
        if let Some(id) = peer {
            bound.insert(id);
        }
    }
    Ok(bound)
}

pub(super) fn sync(db: &mut Store, src: &mut impl Source, through: i64) -> Result<()> {
    let Some((start, last)) = db
        .conn
        .query_row("SELECT start,watermark FROM prefs WHERE enabled", [], |r| {
            Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?))
        })
        .optional()?
    else {
        return Ok(());
    };
    ensure!(last <= through, "系统时间回退");
    let lower = start.max(last - OVERLAP);
    if through < lower {
        return Ok(());
    }
    let account = src.identity()?;
    let result = (|| -> Result<()> {
        db.bind(&account)?;
        let mut end = through;
        loop {
            if collect(db, src, &account, start, last, lower, end)? {
                return Ok(());
            }
            let floor = last.max(lower);
            ensure!(end > floor + 1, "单次微信记录过多，未发布不完整数据");
            end = floor + (end - floor) / 2;
        }
    })();
    if result
        .as_ref()
        .is_err_and(|e| e.downcast_ref::<IdentityChanged>().is_some())
    {
        // Polling may have run for minutes. Use the actual stop time in
        // production, but use the supplied synthetic clock in replay tests.
        let stopped = if cfg!(test) {
            through
        } else {
            through.max(now())
        };
        db.switch_at(false, stopped, "账号来源变化，读取已停止", Some(start))?;
    }
    result
}

// false means the buffered data would exceed MAX_BATCH. Nothing was published.
fn collect(
    db: &mut Store,
    src: &mut impl Source,
    account: &str,
    start: i64,
    last: i64,
    lower: i64,
    through: i64,
) -> Result<bool> {
    let mut batch = Vec::new();
    let mut bytes = 0usize;
    let mut names = HashMap::new();
    let mut limit = 100;
    let sessions = loop {
        let v = src.json(&["sessions", "-n", &limit.to_string()])?;
        complete(&v)?;
        let rows = v["sessions"].as_array().context("会话缺失")?;
        if rows.len() < limit
            || rows
                .iter()
                .any(|s| s["timestamp"].as_i64().is_some_and(|t| t < lower))
        {
            break v;
        }
        ensure!(limit < 10000, "会话过多");
        limit *= 10;
    };
    let mut peers = Vec::new();
    for s in sessions["sessions"].as_array().context("会话缺失")? {
        if !valid(s) {
            continue;
        }
        let peer = s["username"].as_str().context("标识缺失")?;
        let Some(floor) = db.cutoff(peer)? else {
            continue;
        };
        let latest = s["timestamp"].as_i64().context("时间缺失")?;
        if latest >= floor.max(lower) {
            peers.push((peer, latest));
        }
    }
    if !peers.is_empty() {
        check(src, account)?;
        let v = src.json(&["contacts", "-n", "50000"])?;
        let items = v.as_array().context("通讯录缺失")?;
        ensure!(items.len() < 50000, "联系人过多");
        check(src, account)?;
        for item in items {
            if let (Some(id), Some(display)) = (item["username"].as_str(), item["display"].as_str())
            {
                if let Some(old) = names.insert(id.to_owned(), display.to_owned()) {
                    ensure!(old == display, "同一微信联系人出现冲突名称");
                }
            }
        }
        for (peer, latest) in peers {
            if !names.contains_key(peer) {
                continue;
            }
            let Some(floor) = db.cutoff(peer)? else {
                continue;
            };
            let from = floor.max(lower);
            if from > through {
                continue;
            }
            let mut off = 0;
            let mut max_seen = 0;
            let mut msgs = Vec::new();
            loop {
                check(src, account)?;
                if db.cutoff(peer)? != Some(floor) {
                    break;
                }
                let v = src.json(&[
                    "history",
                    peer,
                    "--before",
                    &(from - 1).to_string(),
                    "--after",
                    &(through + 1).to_string(),
                    "-n",
                    &PAGE.to_string(),
                    "--offset",
                    &off.to_string(),
                ])?;
                check(src, account)?;
                ensure!(valid(&v) && v["username"] == peer, "会话不一致");
                complete(&v)?;
                let rows = v["messages"].as_array().context("消息缺失")?;
                ensure!(
                    v["count"].as_u64() == Some(rows.len() as u64) && rows.len() <= PAGE,
                    "数量不符"
                );

                for r in rows {
                    let ts = r["timestamp"].as_i64().context("时间缺失")?;
                    if ts < from || ts > through {
                        continue;
                    }
                    max_seen = max_seen.max(ts);
                    let id = r["local_id"]
                        .as_i64()
                        .filter(|n| *n > 0)
                        .context("缺消息编号")?;
                    let text = r["content"].as_str().context("正文缺失")?.replace('\0', "");
                    let sender = r["sender"].as_str().context("方向缺失")?;
                    let mine = !sender.is_empty() && sender != peer;
                    bytes = bytes.saturating_add(text.len() + 2 * std::mem::size_of::<Incoming>());
                    if bytes > MAX_BATCH {
                        return Ok(false);
                    }
                    msgs.push(Incoming {
                        ts,
                        id,
                        text: if text.trim().is_empty() {
                            "[非文字消息]".into()
                        } else {
                            text
                        },
                        mine,
                    });
                }
                if rows.len() < PAGE {
                    break;
                }
                off += PAGE;
                ensure!(off < 100000, "分页超限");
            }
            if db.cutoff(peer)? == Some(floor) && latest >= from && latest <= through {
                ensure!(max_seen >= latest, "会话消息尚未就绪")
            }
            if !msgs.is_empty() {
                batch.push((peer, msgs));
            }
        }
    }
    check(src, account)?;
    let tx = db
        .conn
        .transaction_with_behavior(TransactionBehavior::Immediate)?;
    let current = tx.execute(
        "UPDATE prefs SET watermark=? WHERE enabled AND start=? AND account=? AND watermark=?",
        params![through, start, account, last],
    )?;
    ensure!(current == 1, "微信记录状态已变化，未发布本批次");
    if !names.is_empty() {
        let bound = defaults(&tx, account, &names)?;
        for (peer, msgs) in batch {
            let name = names
                .get(peer)
                .map(String::as_str)
                .filter(|s| !s.trim().is_empty())
                .unwrap_or(peer);
            Store::save_in(
                &tx,
                account,
                peer,
                name,
                bound.contains(peer),
                &msgs,
                through,
            )?;
        }
    }
    tx.commit()?;
    Ok(true)
}

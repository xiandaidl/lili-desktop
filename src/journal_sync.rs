//! P1 read-only archive. Route and method are fixed here. No write, ack or attachment path.
use crate::{
    http::Request,
    isolation::{self, Area, Profile, State},
    workbench::Login,
};
use anyhow::{ensure, Context, Result};
use serde_json::Value as V;
use shanhe_archive::{
    p1::{recovery, Recovery},
    Archive,
};
use std::{
    path::Path,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, TryRecvError},
        Arc,
    },
    time::{Duration, Instant},
};

pub const FILE: &str = "journal-isolated-v19.sqlite";
mod pending;
#[derive(Debug, PartialEq, Clone, Copy)]
enum Status {
    Updated,
    More,
    Paused,
    Unavailable,
    Auth,
    Unsafe,
    Backoff(u64),
    Ahead,
    Oversized,
    Invalid,
}
impl Status {
    fn delay(self) -> Option<Duration> {
        Some(Duration::from_secs(match self {
            Self::Updated => 300,
            Self::More => 15,
            Self::Paused => 1,
            Self::Unavailable => 60,
            Self::Backoff(s) => s,
            Self::Auth | Self::Unsafe | Self::Ahead | Self::Oversized | Self::Invalid => return None,
        }))
    }
    fn display(self, production: bool) -> &'static str {
        if !production {
            return self.label();
        }
        match self {
            Self::Updated => "钉钉日记   ·   正式只读   /   已同步到本机",
            Self::More => "钉钉日记   ·   正式只读   /   正在同步，仅显示已核对的记录",
            Self::Paused => "钉钉日记   ·   正式只读   /   等待同步",
            Self::Unavailable => "钉钉日记   ·   离线   /   仅显示本机记录，稍后重试",
            Self::Auth => "钉钉日记   ·   授权异常   /   请核对归档凭据后重启",
            Self::Unsafe => "钉钉日记   ·   无法确认正式服务，已停止连接",
            Self::Backoff(_) => "钉钉日记   ·   服务限流，等待后自动继续",
            Self::Ahead => "钉钉日记   ·   服务端进度落后，保留本机记录",
            Self::Oversized => "钉钉日记   ·   单条归档响应超过 8 MiB，已保留进度并暂停同步",
            Self::Invalid => "钉钉日记   ·   归档校验未通过，已暂停同步",
        }
    }
    fn label(self) -> &'static str {
        match self {
            Self::Updated => "隔离联调    /    只读    ·    已同步到本机",
            Self::More => "隔离联调    /    正在分批同步    ·    仅显示已提交记录",
            Self::Paused => "隔离联调    /    等待同步",
            Self::Unavailable => "隔离联调    /    暂时离线，保留本机记录，稍后重试",
            Self::Auth => "隔离联调    /    授权异常，请核对归档凭据后重启",
            Self::Unsafe => "隔离联调    /    未确认模拟环境，已停止连接",
            Self::Backoff(_) => "隔离联调    /    服务限流，等待后自动继续",
            Self::Ahead => "隔离联调    /    服务端进度落后，已保留本机记录，请核对世代",
            Self::Oversized => "隔离联调    /    单条归档响应超过 8 MiB，已保留进度并暂停同步",
            Self::Invalid => "隔离联调    /    响应或本机归档校验未通过，已暂停",
        }
    }
}
struct Reply {
    code: u16,
    body: V,
    retry: u64,
    oversized: bool,
}
fn get(login: &Login, path: &str, pause: &AtomicBool) -> Result<Reply> {
    ensure!(
        !pause.load(Ordering::Acquire) && path.len() <= 16384,
        "paused or oversized request"
    );
    let req = Request::open(
        &login.site.host,
        login.site.port,
        path,
        None,
        "GET",
        cfg!(test),
    )?;
    let code = req.send(Some(&login.headers))? as u16;
    let retry = if code == 429 {
        req.retry_seconds().unwrap_or_default() as u64
    } else {
        0
    };
    let body = match code {
        200 => match req.page_body(8 * 1024 * 1024, pause) {
            Ok(bytes) => serde_json::from_slice(&bytes).unwrap_or(V::Null),
            Err(std::io::ErrorKind::FileTooLarge) => {
                return Ok(Reply { code, body: V::Null, retry, oversized: true });
            }
            Err(_) => anyhow::bail!("incomplete archive response"),
        },
        410 => {
            let bytes = req.body(64 * 1024, pause).context("incomplete reset response")?;
            serde_json::from_slice(&bytes).unwrap_or(V::Null)
        }
        // Retain the Retry-After header even if an error page exceeds its own cap.
        429 => req.body(64 * 1024, pause)
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or(V::Null),
        _ => V::Null,
    };
    Ok(Reply { code, body, retry, oversized: false })
}
fn uri(snapshot: bool, cursor: Option<&str>, limit: u32) -> Result<String> {
    let mut url = if snapshot {
        format!("/api/v1/sync/snapshot?limit={limit}")
    } else {
        ensure!(cursor.is_some(), "missing delta cursor");
        format!("/api/v1/sync/changes?limit={limit}")
    };
    if let Some(c) = cursor {
        ensure!(!c.is_empty() && c.len() <= 4096, "invalid cursor");
        url += "&cursor=";
        url += &isolation::escape(c);
    }
    Ok(url)
}
// The durable progress table is authoritative even after a crash mid-snapshot.
// A new epoch requires the original 410 plus a matching snapshot first page.
fn sync(
    db: &mut Archive,
    pause: &AtomicBool,
    limit: u32,
    budget: usize,
    mut fetch: impl FnMut(&str) -> Result<Reply>,
) -> Result<Status> {
    ensure!((1..=100).contains(&limit), "invalid limit");
    let mut page_size = limit;
    let mut force = false;
    let mut change = None;
    let mut resets = 0;
    let mut seen = std::collections::HashSet::new();
    for _ in 0..budget {
        if pause.load(Ordering::Acquire) {
            return Ok(Status::Paused);
        }
        let live = db.committed()?;
        let pending = db.pending()?;
        let snapshot = force || pending.is_some() || live.is_none();
        let cursor = if snapshot {
            pending.as_ref().map(|(_, p)| p.cursor.as_str())
        } else {
            live.as_ref().map(|p| p.cursor.as_str())
        };
        // Same frozen snapshot or delta cursor throughout. At most six extra
        // reads per worker, even if its last budgeted page is oversized.
        let Reply { code, body, retry, .. } = loop {
            let result = fetch(&uri(snapshot, cursor, page_size)?);
            if pause.load(Ordering::Acquire) {
                return Ok(Status::Paused);
            }
            let Ok(reply) = result else {
                return Ok(Status::Unavailable);
            };
            if !reply.oversized {
                break reply;
            }
            if page_size == 1 {
                return Ok(Status::Oversized);
            }
            page_size /= 2;
        };
        if code == 200 {
            if snapshot {
                if body["has_more"] == true {
                    let next = body["next_cursor"].as_str().context("missing page token")?;
                    ensure!(
                        next.len() <= 4096 && seen.insert(next.to_owned()),
                        "invalid snapshot cursor cycle"
                    );
                }
                if let Some(err) = change.take() {
                    db.p1_rebuild(410, &err, cursor, &body)?;
                } else if let (Some((_, p)), Some(old)) = (&pending, &live) {
                    if p.epoch != old.epoch {
                        db.p1_resume_rebuild(&p.cursor, &body)?;
                    } else {
                        db.p1_snapshot(cursor, &body)?;
                    }
                } else {
                    db.p1_snapshot(cursor, &body)?;
                }
                force = false;
            } else {
                ensure!(
                    body["events"].as_array().is_some_and(|items| items
                        .iter()
                        .all(|e| e["epoch_id"] == body["epoch_id"])),
                    "foreign event"
                );
                db.p1_delta(&body)?;
                if body["has_more"] == false {
                    return Ok(Status::Updated);
                }
            }
            continue;
        }
        let error = body["error"]["code"].as_str().unwrap_or("");
        if code == 410 {
            ensure!(
                body["api_version"] == "1" && body["rebuild_required"] == true,
                "invalid reset"
            );
            resets += 1;
            ensure!(resets <= 3, "repeated reset");
        }
        match recovery(code, error) {
            Recovery::StopForAuthorization => return Ok(Status::Auth),
            Recovery::WaitForRetryAfter => {
                let delay = retry.max(body["error"]["retry_after_seconds"].as_u64().unwrap_or(0));
                return Ok(Status::Backoff(if delay == 0 {
                    60
                } else {
                    delay.min(86400)
                }));
            }
            Recovery::RestartSnapshot if error == "SNAPSHOT_EXPIRED" && pending.is_some() => {
                // If a staged cross-epoch snapshot expired, request another verified
                // 410 from the last live cursor before accepting the next snapshot.
                force = live.is_none()
                    || live.as_ref().map(|l| &l.epoch) == pending.as_ref().map(|(_, p)| &p.epoch);
                db.discard_partial()?;
                seen.clear();
            }
            Recovery::RestartSnapshot if !snapshot && error == "CURSOR_EXPIRED" => force = true,
            Recovery::ReconcileEpoch if pending.is_some() && error == "EPOCH_CHANGED" => {
                // A rotation interrupted the frozen snapshot. Throw away only
                // the staging area and re-check the last committed cursor.
                let staged = &pending.as_ref().unwrap().1;
                ensure!(
                    body["cursor_epoch_id"] == staged.epoch
                        && body["current_epoch_id"]
                            .as_str()
                            .is_some_and(|s| !s.is_empty() && s != staged.epoch),
                    "wrong staged epoch"
                );
                db.discard_partial()?;
                seen.clear();
                force = live.is_none();
            }
            Recovery::ReconcileEpoch if !snapshot && error == "EPOCH_CHANGED" => {
                let old = live.as_ref().context("no old epoch")?;
                ensure!(
                    body["cursor_epoch_id"] == old.epoch
                        && body["current_epoch_id"]
                            .as_str()
                            .is_some_and(|s| !s.is_empty() && s != old.epoch),
                    "incorrect epoch change"
                );
                change = Some(body);
                force = true;
            }
            Recovery::ReconcileEpoch if error == "CURSOR_AHEAD" => return Ok(Status::Ahead),
            _ if code >= 500 => return Ok(Status::Unavailable),
            _ => return Ok(Status::Invalid),
        }
    }
    Ok(Status::More)
}
fn run(profile: &Profile, pause: &AtomicBool, login: Option<Login>, limit: u32) -> Result<Status> {
    let Some(auth) = login else {
        return Ok(Status::Auth);
    };
    if auth.site.web() != profile.origin {
        return Ok(Status::Unsafe);
    }
    match profile.check(&auth, pause).unwrap_or(State::Offline) {
        State::Ready => {}
        State::UnsafeOrigin => return Ok(Status::Unsafe),
        State::Limited(s) => return Ok(Status::Backoff(s)),
        _ => return Ok(Status::Unavailable),
    }
    let mut db = Archive::open(&profile.path)?;
    sync(&mut db, pause, limit, 12, |path| get(&auth, path, pause))
}

pub struct Session {
    profile: Arc<Profile>,
    pause: Arc<AtomicBool>,
    next: Option<Instant>,
    running: Option<Receiver<(Status, Option<usize>)>>,
    pending_cards: Option<usize>,
    pub label: &'static str,
}
impl Drop for Session {
    fn drop(&mut self) {
        self.pause.store(true, Ordering::Release);
    }
}
impl Session {
    pub fn start(root: &Path, id: &str) -> Result<Self> {
        ensure!(isolation::valid_id(id), "invalid client id");
        let auth =
            Login::archive(id).map_err(|_| anyhow::anyhow!("archive credential unavailable"))?;
        let profile = Profile::create(root, id, auth.site.web(), Area::Archive)?;
        Self::from_profile(profile)
    }
    pub fn readonly(root: &Path) -> Result<Self> {
        Self::from_profile(Profile::readonly(root, Area::Archive)?)
    }
    fn from_profile(profile: Profile) -> Result<Self> {
        Archive::open(&profile.path)?;
        let label = Status::Paused.display(profile.production);
        Ok(Self {
            profile: Arc::new(profile),
            pause: Arc::default(),
            next: Some(Instant::now()),
            running: None,
            pending_cards: None,
            label,
        })
    }
    pub fn path(&self) -> &Path {
        &self.profile.path
    }
    pub(crate) fn pending_cards(&self) -> Option<usize> {
        self.pending_cards
    }
    // Use the existing read-only worker. Only a completed production sync
    // provides a known count. Never replace a retry deadline or start a
    // second worker, even on repeated clicks.
    pub(crate) fn refresh_for_desk(&mut self) {
        if self.profile.production && self.running.is_none() && self.pending_cards.is_some()
            && !self.pause.load(Ordering::Acquire) {
            self.next = after_desk_click(self.next, Instant::now());
        }
    }
    #[cfg(test)]
    pub(crate) fn inject_card_result(&mut self, count: Option<usize>) {
        let (tx, rx) = mpsc::channel();
        let status = if count.is_some() { Status::Updated } else { Status::Unavailable };
        tx.send((status, count)).unwrap();
        self.running = Some(rx);
    }
    pub fn tick(&mut self, locked: bool) -> bool {
        let prod = self.profile.production;
        self.tick_with(locked, move |id| {
            if prod {
                Login::production(true).ok()
            } else {
                Login::archive(id).ok()
            }
        })
    }
    fn tick_with(
        &mut self,
        locked: bool,
        load: impl FnOnce(&str) -> Option<Login> + Send + 'static,
    ) -> bool {
        self.pause.store(locked, Ordering::Release);
        if locked {
            return false;
        }
        let now = Instant::now();
        if let Some(rx) = &self.running {
            let (status, count) = match rx.try_recv() {
                Ok(v) => v,
                Err(TryRecvError::Empty) => return false,
                Err(_) => (Status::Unavailable, None),
            };
            self.pending_cards = count;
            self.running = None;
            self.label = status.display(self.profile.production);
            self.next = status.delay().map(|d| now + d);
            return true;
        }
        // A decision may finish during an older read. Consume its signal only
        // after that worker finishes and never override auth or retry deadlines.
        if self.profile.production && self.pending_cards.is_some()
            && self.next.is_some() && crate::decision::take_resync()
        {
            self.next = Some(now);
        }
        if !self.next.is_some_and(|t| t <= now) {
            return false;
        }
        let profile = self.profile.clone();
        let pause = self.pause.clone();
        let (tx, rx) = mpsc::sync_channel(1);
        self.running = Some(rx);
        let _ = std::thread::Builder::new()
            .name("journal-reader".into())
            .spawn(move || {
                let login = load(&profile.id);
                let s = run(&profile, &pause, login, 50).unwrap_or(Status::Invalid);
                let count = pending::read(&profile, s);
                let _ = tx.send(if pause.load(Ordering::Acquire) {
                    (Status::Paused, None)
                } else {
                    (s, count)
                });
            });
        false
    }
}
fn after_desk_click(next: Option<Instant>, now: Instant) -> Option<Instant> {
    let interval = Status::Updated.delay()?;
    let next = next?;
    let earliest = next.checked_sub(interval)?.checked_add(Duration::from_secs(30))?;
    Some(if now >= earliest { next.min(now) } else { next })
}
#[cfg(test)]
mod stage;
#[cfg(test)]
mod tests;

//! Shared environment guard. Credentials and databases remain domain-specific.
use crate::{http::Request, workbench::Login};
#[cfg(test)]
pub mod fixture;
use anyhow::{ensure, Context, Result};
use serde_json::Value as V;
use std::{
    os::windows::fs::OpenOptionsExt,
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
};
pub(crate) const PROD: &str = "https://dingtalk.example.invalid/";
const PROD_RW_ID: &str = "desktop_demo_tasks_rw_01";
pub(crate) const PROD_RW_FILE: &str = "tasks-rw.sqlite";
pub(crate) const PROD_TASK_FILE: &str = "tasks-readonly.sqlite";
pub(crate) const PROD_ARCHIVE_FILE: &str = "journal-readonly.sqlite";

pub(crate) fn production_mode(args: &[String]) -> Result<bool> {
    let mut modes = args.iter().filter(|a| a.starts_with("--production"));
    let Some(mode) = modes.next() else {
        return Ok(false);
    };
    ensure!(
        mode == "--production-readonly"
            && modes.next().is_none()
            && !args
                .iter()
                .any(|a| a.starts_with("--archive-isolated") || a.starts_with("--tasks-isolated")),
        "incompatible sync modes"
    );
    Ok(true)
}

pub(crate) fn valid_id(id: &str) -> bool {
    (1..=64).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b))
}
pub(crate) fn escape(value: &str) -> String {
    let mut s = String::new();
    for b in value.bytes() {
        if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) {
            s.push(b as char)
        } else {
            s.push_str(&format!("%{b:02X}"))
        }
    }
    s
}
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum State {
    Ready,
    UnsafeOrigin,
    Offline,
    Auth,
    Limited(u64),
    Paused,
}
// Do not send a bearer token or claim an operation until the configured
// origin explicitly identifies itself as the isolated mock service.
pub(crate) fn check_stage(auth: &Login, pause: &AtomicBool) -> Result<State> {
    check_environment(auth, pause, false)
}

fn health(status: &V, production: bool) -> State {
    if status["mock_mode"] != !production || (production && status["timezone"] != "Asia/Shanghai") {
        State::UnsafeOrigin
    } else if status["ok"] != true {
        State::Offline
    } else {
        State::Ready
    }
}

pub(crate) fn check_environment(auth: &Login, pause: &AtomicBool, production: bool) -> Result<State> {
    if production && auth.site.web() != PROD {
        return Ok(State::UnsafeOrigin);
    }
    ensure!(!pause.load(Ordering::Acquire), "paused");
    let site = &auth.site;
    let http = Request::open(
        &site.host,
        site.port,
        "/api/v1/health",
        None,
        "GET",
        cfg!(test),
    )?;
    match http.send(None)? {
        200 => {
            let body = http.body(8192, pause).context("health response")?;
            let status = serde_json::from_slice::<V>(&body).unwrap_or_default();
            Ok(health(&status, production))
        }
        429 => Ok(State::Limited(
            http.retry_seconds().unwrap_or(60).clamp(1, 86400) as u64,
        )),
        300..=499 => Ok(State::UnsafeOrigin),
        _ => Ok(State::Offline),
    }
}
pub(crate) struct Profile {
    pub(crate) path: PathBuf,
    pub(crate) id: String,
    pub(crate) origin: String,
    pub(crate) production: bool,
    _lock: std::fs::File,
}
impl Profile {
    pub(crate) fn create(root: &Path, id: &str, origin: String, area: Area) -> Result<Self> {
        ensure!(valid_id(id), "invalid profile");
        let (name, file) = match area {
            Area::Tasks => ("tasks-test", crate::task_sync::FILE),
            Area::Archive => ("archive-test", crate::journal_sync::FILE),
        };
        let dir = root.join(format!("{name}-{id}"));
        Self::open_profile(dir, file, id, origin, false)
    }
    // Never reuse a demo, sandbox or reader database for production writes.
    pub(crate) fn tasks_rw(root: &Path) -> Result<Self> {
        Self::open_profile(
            root.join("production").join(PROD_RW_ID),
            PROD_RW_FILE, PROD_RW_ID, PROD.to_owned(), true,
        )
    }
    pub(crate) fn production_writer(&self) -> bool {
        self.production && self.id == PROD_RW_ID && self.origin == PROD
            && self.path.file_name() == Some(PROD_RW_FILE.as_ref())
    }
    pub(crate) fn readonly(root: &Path, area: Area) -> Result<Self> {
        let (id, file) = match area {
            Area::Tasks => ("desktop_demo_tasks_01", PROD_TASK_FILE),
            Area::Archive => ("desktop_demo_archive_01", PROD_ARCHIVE_FILE),
        };
        Self::open_profile(
            root.join("production-readonly").join(id),
            file,
            id,
            PROD.to_owned(),
            true,
        )
    }
    pub(crate) fn check(&self, auth: &Login, pause: &AtomicBool) -> Result<State> {
        if auth.site.web() != self.origin {
            return Ok(State::UnsafeOrigin);
        }
        if self.production {
            check_environment(auth, pause, true)
        } else {
            check_stage(auth, pause)
        }
    }
    fn open_profile(
        dir: PathBuf,
        file: &str,
        id: &str,
        origin: String,
        production: bool,
    ) -> Result<Self> {
        std::fs::create_dir_all(&dir)?;
        let lock = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(false)
            .share_mode(0)
            .open(dir.join("session.lock"))?;
        let path = dir.join(file);
        let conn = rusqlite::Connection::open(&path)?;
        conn.execute_batch("CREATE TABLE IF NOT EXISTS sandbox(k INTEGER PRIMARY KEY CHECK(k=1),client TEXT NOT NULL,origin TEXT NOT NULL)")?;
        conn.execute(
            "INSERT OR IGNORE INTO sandbox VALUES(1,?,?)",
            (&id, &origin),
        )?;
        ensure!(
            conn.query_row(
                "SELECT client=? AND origin=? FROM sandbox WHERE k=1",
                (&id, &origin),
                |r| r.get::<_, bool>(0)
            )?,
            "profile changed"
        );
        Ok(Self {
            path,
            id: id.to_owned(),
            origin,
            production,
            _lock: lock,
        })
    }
}
pub(crate) enum Area {
    Tasks,
    Archive,
}

#[cfg(test)]
mod production_tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn explicit_mode_and_strict_health() {
        let flag = String::from("--production-readonly");
        assert!(!production_mode(&[]).unwrap());
        assert!(production_mode(std::slice::from_ref(&flag)).unwrap());
        for other in [
            "--production-readonly",
            "--production-readonly=bad",
            "--tasks-isolated=test",
            "--archive-isolated=id",
        ] {
            assert!(production_mode(&[flag.clone(), other.into()]).is_err());
        }
        let prod = json!({"ok":true,"mock_mode":false,"timezone":"Asia/Shanghai"});
        assert_eq!(health(&prod, true), State::Ready);
        assert_eq!(health(&prod, false), State::UnsafeOrigin);
        for invalid in [
            json!({"ok":true}),
            json!({"ok":true,"mock_mode":true,"timezone":"Asia/Shanghai"}),
            json!({"ok":true,"mock_mode":false}),
            json!({"mock_mode":false,"timezone":"Asia/Shanghai"}),
        ] {
            assert_ne!(health(&invalid, true), State::Ready);
        }
    }
}

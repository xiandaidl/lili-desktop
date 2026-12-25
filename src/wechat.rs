//! Local chat journal. Only explicitly opted-in work excerpts can feed reports.
use anyhow::{ensure, Result};
use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};
use std::{
    path::{Path, PathBuf},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

mod consent;
pub mod link;
pub(crate) use consent::{
    set_summary_enabled, summary_enabled, summary_revision, summary_submit_guard,
};
pub(crate) mod reader;
#[cfg(test)]
mod tests;
pub mod ui;

pub(crate) static TASK_QUEUED: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);
#[cfg(test)]
thread_local! {pub(crate) static FIXTURE: std::cell::RefCell<Option<PathBuf>>=const{std::cell::RefCell::new(None)};}
pub fn path() -> Result<PathBuf> {
    #[cfg(test)]
    if let Some(p) = FIXTURE.with(|cell| cell.borrow().clone()) {
        return Ok(p);
    }
    ensure!(!cfg!(test), "测试仅允许指定临时库");
    let file = if crate::PRODUCTION {
        "wechat-local.sqlite"
    } else {
        "wechat-preview.sqlite"
    };
    Ok(crate::settings::root()?.join(file))
}

#[derive(Clone, Debug)]
pub struct Contact {
    pub id: String,
    pub name: String,
    pub work: bool,
    pub followed: bool,
}
#[derive(Clone, Debug)]
pub struct Message {
    pub id: String,
    pub contact: String,
    pub name: String,
    pub day: String,
    pub time: String,
    pub text: String,
    pub mine: bool,
    pub work: bool,
}
pub struct Store {
    conn: Connection,
}

fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64
}
fn local(ts: i64) -> Result<(String, String)> {
    use windows::Win32::{
        Foundation::{FILETIME, SYSTEMTIME},
        System::Time::*,
    };
    ensure!((0..=253402300799).contains(&ts), "无效时间");
    let ticks = (ts as u64 + 11644473600) * 10000000;
    let file = FILETIME {
        dwLowDateTime: ticks as u32,
        dwHighDateTime: (ticks >> 32) as u32,
    };
    let mut utc = SYSTEMTIME::default();
    let mut t = SYSTEMTIME::default();
    unsafe {
        FileTimeToSystemTime(&file, &mut utc)?;
        SystemTimeToTzSpecificLocalTime(None, &utc, &mut t)?;
    }
    Ok((
        format!("{:04}-{:02}-{:02}", t.wYear, t.wMonth, t.wDay),
        format!("{:02}:{:02}", t.wHour, t.wMinute),
    ))
}
const SELECT: &str = "SELECT id,contact,name,day,clock,body,mine,work FROM messages ";
fn row(r: &rusqlite::Row<'_>) -> rusqlite::Result<Message> {
    Ok(Message {
        id: r.get(0)?,
        contact: r.get(1)?,
        name: r.get(2)?,
        day: r.get(3)?,
        time: r.get(4)?,
        text: r.get(5)?,
        mine: r.get(6)?,
        work: r.get(7)?,
    })
}
impl Store {
    pub fn open(path: &Path) -> Result<Self> {
        let conn = Connection::open(path)?;
        conn.busy_timeout(Duration::from_millis(750))?;
        conn.execute_batch("PRAGMA foreign_keys=ON;
        CREATE TABLE IF NOT EXISTS prefs(slot INTEGER PRIMARY KEY CHECK(slot=1),enabled INTEGER NOT NULL,start INTEGER NOT NULL,account TEXT NOT NULL,watermark INTEGER NOT NULL,label TEXT NOT NULL);
        INSERT OR IGNORE INTO prefs VALUES(1,0,0,'',0,'未开启');
        CREATE TABLE IF NOT EXISTS contacts(id TEXT PRIMARY KEY DEFAULT(lower(hex(randomblob(12)))),peer TEXT UNIQUE NOT NULL,name TEXT NOT NULL,work INTEGER NOT NULL,followed INTEGER NOT NULL,resume INTEGER NOT NULL,latest INTEGER NOT NULL);
        CREATE TABLE IF NOT EXISTS classes(contact TEXT REFERENCES contacts(id),start INTEGER NOT NULL,work INTEGER NOT NULL,PRIMARY KEY(contact,start));
        CREATE TABLE IF NOT EXISTS messages(id TEXT PRIMARY KEY DEFAULT(lower(hex(randomblob(16)))),contact TEXT NOT NULL REFERENCES contacts(id),seq INTEGER NOT NULL,stamp INTEGER NOT NULL,name TEXT NOT NULL,day TEXT NOT NULL,clock TEXT NOT NULL,body TEXT NOT NULL,mine INTEGER NOT NULL,work INTEGER NOT NULL,UNIQUE(contact,stamp,seq));
        CREATE INDEX IF NOT EXISTS by_day ON messages(day,work,stamp);
        CREATE TABLE IF NOT EXISTS work_defaults(
            account TEXT NOT NULL, label TEXT NOT NULL, peer TEXT,
            PRIMARY KEY(account,label));")?;
        Ok(Self { conn })
    }
    pub fn contacts(&self) -> Result<Vec<Contact>> {
        let mut q = self
            .conn
            .prepare("SELECT id,name,work,followed FROM contacts ORDER BY latest DESC,id")?;
        let r = q.query_map([], |r| {
            Ok(Contact {
                id: r.get(0)?,
                name: r.get(1)?,
                work: r.get(2)?,
                followed: r.get(3)?,
            })
        })?;
        Ok(r.collect::<rusqlite::Result<_>>()?)
    }
    pub fn messages(&self, contact: &str) -> Result<Vec<Message>> {
        let mut q = self.conn.prepare(&format!(
            "{SELECT} WHERE contact=? ORDER BY stamp DESC,seq DESC"
        ))?;
        let rows = q.query_map([contact], row)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }
    pub fn work_day(&self, day: &str) -> Result<Vec<Message>> {
        let mut q = self.conn.prepare(&format!(
            "{SELECT} WHERE day=? AND work=1 ORDER BY stamp,seq"
        ))?;
        let rows = q.query_map([day], row)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }
    pub fn message(&self, id: &str) -> Result<Message> {
        Ok(self
            .conn
            .query_row(&format!("{SELECT} WHERE id=?"), [id], row)?)
    }
    pub fn classify(&mut self, contact: &str, work: bool) -> Result<()> {
        self.classify_at(contact, work, now())
    }
    fn classify_at(&mut self, contact: &str, work: bool, ts: i64) -> Result<()> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        ensure!(
            tx.execute(
                "UPDATE contacts SET work=? WHERE id=?",
                params![work, contact]
            )? == 1,
            "联系人不存在"
        );
        tx.execute(
            "INSERT OR REPLACE INTO classes VALUES(?,?,?)",
            params![contact, ts + 1, work],
        )?;
        tx.commit()?;
        Ok(())
    }
    pub fn follow(&mut self, contact: &str, followed: bool) -> Result<()> {
        self.follow_at(contact, followed, now())
    }
    fn follow_at(&mut self, contact: &str, on: bool, ts: i64) -> Result<()> {
        let _submission = consent::change_guard()?;
        ensure!(self.conn.execute("UPDATE contacts SET resume=CASE WHEN followed=0 AND ?1 THEN max(resume,?2) ELSE resume END,followed=?1 WHERE id=?3",params![on,ts+1,contact])?==1,"联系人不存在");
        consent::changed();
        Ok(())
    }
    pub fn enabled(&self) -> Result<bool> {
        Ok(self
            .conn
            .query_row("SELECT enabled FROM prefs", [], |r| r.get(0))?)
    }
    pub fn enable(&mut self, on: bool) -> Result<()> {
        ensure!(!on || cfg!(test) || crate::PRODUCTION, "仅正式版可开启");
        self.enable_at(on, now())
    }
    fn enable_at(&mut self, on: bool, ts: i64) -> Result<()> {
        self.switch_at(
            on,
            ts,
            if on {
                "等待首次读取"
            } else {
                "已暂停"
            },
            None,
        )
    }
    fn switch_at(&self, on: bool, ts: i64, label: &str, expected_start: Option<i64>) -> Result<()> {
        // A delayed poll must never stop a newer session. Keep already admitted
        // rows, including those saved earlier in the same second as the stop.
        self.conn.execute(
          "UPDATE prefs SET enabled=?1,start=max(start,?2,coalesce((SELECT max(latest)+1 FROM contacts),0)),
           watermark=0,label=?3 WHERE enabled<>?1 AND (?4 IS NULL OR start=?4)",
          params![on,ts+1,label,expected_start])?;
        Ok(())
    }
    pub fn status(&self) -> String {
        self.conn
            .query_row("SELECT label FROM prefs", [], |r| r.get(0))
            .unwrap_or_else(|_| "本机记录暂不可用".into())
    }
    fn bind(&self, account: &str) -> Result<()> {
        ensure!(!account.is_empty(), "微信来源标识暂不可用");
        let bound = self.conn.execute(
            "UPDATE prefs SET account=?1 WHERE enabled AND (account='' OR account=?1)",
            [account],
        )?;
        if bound == 0 {
            ensure!(self.enabled()?, "微信已暂停");
            return Err(reader::IdentityChanged.into());
        }
        Ok(())
    }
    fn cutoff(&self, peer: &str) -> Result<Option<i64>> {
        Ok(self.conn.query_row("SELECT max(p.start,coalesce(c.resume,0)) FROM prefs p LEFT JOIN contacts c ON c.peer=? WHERE enabled AND coalesce(c.followed,1)",[peer],|r|r.get(0)).optional()?)
    }
    #[cfg(test)]
    fn save(
        &mut self,
        account: &str,
        peer: &str,
        name: &str,
        default_work: bool,
        batch: &[Incoming],
        through: i64,
    ) -> Result<()> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        Self::save_in(&tx, account, peer, name, default_work, batch, through)?;
        tx.commit()?;
        Ok(())
    }

    fn save_in(
        tx: &Connection,
        account: &str,
        peer: &str,
        name: &str,
        default_work: bool,
        batch: &[Incoming],
        through: i64,
    ) -> Result<()> {
        let from:Option<i64>=tx.query_row("SELECT max(p.start,coalesce(c.resume,0)) FROM prefs p LEFT JOIN contacts c ON c.peer=? WHERE enabled AND account=? AND coalesce(c.followed,1)",params![peer,account],|r|r.get(0)).optional()?;
        let Some(from) = from else { return Ok(()) };
        for msg in batch.iter().filter(|m| m.ts >= from && m.ts <= through) {
            let (day, clock) = local(msg.ts)?;
            if tx.execute("INSERT INTO contacts(peer,name,work,followed,resume,latest) VALUES(?,?,?,1,0,?) ON CONFLICT(peer) DO NOTHING",params![peer,name,default_work,msg.ts])?==1{
                tx.execute("INSERT INTO classes SELECT id,0,work FROM contacts WHERE peer=?",[peer])?;
            }
            tx.execute("INSERT INTO messages(contact,seq,stamp,name,day,clock,body,mine,work)
            SELECT id,?2,?3,?4,?5,?6,?7,?8,(SELECT work FROM classes WHERE contact=c.id AND start<=?3 ORDER BY start DESC LIMIT 1)
            FROM contacts c WHERE peer=?1 ON CONFLICT(contact,stamp,seq) DO NOTHING",params![peer,msg.id,msg.ts,name,day,clock,msg.text,msg.mine])?;
            tx.execute(
                "UPDATE contacts SET name=?,latest=max(latest,?) WHERE peer=? AND latest<=?",
                params![name, msg.ts, peer, msg.ts],
            )?;
        }
        Ok(())
    }
}
struct Incoming {
    ts: i64,
    id: i64,
    text: String,
    mine: bool,
}

#[cfg(test)]
pub fn seed(db: &mut Store) -> Result<()> {
    let t = now() - 120;
    db.enable_at(true, t - 1)?;
    db.bind("fixture")?;
    for (peer, name, work) in [("p1", "示例甲", true), ("p2", "小明", false)] {
        db.save(
            "fixture",
            peer,
            name,
            work,
            &[
                Incoming {
                    ts: t,
                    id: 1,
                    text: "周一一起核对课程表".into(),
                    mine: false,
                },
                Incoming {
                    ts: t + 1,
                    id: 2,
                    text: "好的，下午见".into(),
                    mine: true,
                },
            ],
            t + 1,
        )?;
    }
    db.enable_at(false, t + 2)
}

pub(crate) unsafe fn open_window(
    owner: windows::Win32::Foundation::HWND,
    tools: &crate::panels::Panels,
    blocked: bool,
) {
    use windows::{core::w, Win32::UI::WindowsAndMessaging::*};
    if path()
        .and_then(|p| ui::show(owner, &p, tools.wechat_tasks_path(), blocked))
        .is_err()
    {
        if !cfg!(test) {
            crate::confirm::ask(
                owner,
                w!("无法打开微信记录。请先完成窗口中的确认，或检查本机目录。"),
                w!("狸狸通讯社"),
                MB_ICONWARNING,
            );
        }
    }
}

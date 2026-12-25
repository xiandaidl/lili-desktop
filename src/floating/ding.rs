//! Read only the committed card fields needed by the open DingTalk tab.
use crate::{draw::island::DingView, isolation};
use rusqlite::{Connection, OpenFlags};
use std::{
    sync::mpsc,
    time::{Duration, Instant},
};

const CLIENT: &str = "desktop_demo_archive_01";
const RECHECK: Duration = Duration::from_secs(15);
const TTL: Duration = Duration::from_secs(45);
type Revision = (String, i64);
enum Read {
    Same,
    New(DingView),
}

fn brief(raw: &str, limit: usize) -> String {
    let mut chars = raw.trim().chars().filter(|c| {
        !c.is_control() && !matches!(*c,'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}')
    });
    let mut value: String = chars.by_ref().take(limit).collect();
    if chars.next().is_some() {
        value.push('…');
    }
    value
}

fn snapshot(
    db: &mut Connection,
    expected: usize,
    last: Option<Revision>,
) -> Option<(Revision, Read)> {
    let tx = db.transaction().ok()?;
    let rev: Revision = tx.query_row(
        "SELECT epoch,seq FROM progress WHERE slot='live' AND snapshot IS NULL AND length(epoch)>0 AND length(cursor)>0 AND seq>=0
 AND NOT EXISTS(SELECT 1 FROM progress WHERE slot='stage')
 AND EXISTS(SELECT 1 FROM sandbox WHERE k=1 AND client=?1 AND origin=?2)",
        (CLIENT, isolation::PROD),
        |r| Ok((r.get(0)?, r.get(1)?)),
    ).ok()?;
    if last.as_ref() == Some(&rev) {
        return Some((rev, Read::Same));
    }
    type Row = (usize, Option<usize>, Option<String>, Option<String>);
    let (total, urgent, sender, summary): Row = tx.query_row(
 "WITH pending AS (
 SELECT key,body,julianday(json_extract(body,'$.last_message_at')) AS stamp,
 CASE WHEN json_type(body,'$.is_urgent') IN ('true','false') THEN json_extract(body,'$.is_urgent') END AS urgent
 FROM records WHERE stage=0 AND kind='cards' AND body IS NOT NULL
 AND json_extract(body,'$.status')='pending'
 AND json_type(body,'$.id')='integer' AND json_extract(body,'$.id')>=0
 AND CAST(json_extract(body,'$.id') AS TEXT)=key
 AND NOT coalesce(json_extract(body,'$.is_deleted'),0)
 AND NOT coalesce(json_extract(body,'$.deleted'),0) AND json_extract(body,'$.deleted_at') IS NULL),
 latest AS (SELECT body FROM pending WHERE stamp IS NOT NULL ORDER BY stamp DESC,CAST(key AS INTEGER) DESC LIMIT 1)
 SELECT count(*), CASE WHEN count(urgent)=count(*) THEN coalesce(sum(urgent),0) END,
 CASE WHEN count(stamp)=count(*) THEN (SELECT substr(json_extract(body,'$.primary_sender'),1,32) FROM latest) END,
 CASE WHEN count(stamp)=count(*) THEN (SELECT substr(json_extract(body,'$.summary'),1,80) FROM latest) END FROM pending",
        [],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
    ).ok()?;
    if total != expected {
        return None;
    }
    Some((
        rev,
        Read::New(DingView::Ready {
            urgent,
            sender: brief(&sender.unwrap_or_default(), 6),
            summary: brief(&summary.unwrap_or_default(), 17),
        }),
    ))
}

fn read(expected: usize, last: Option<Revision>) -> Option<(Revision, Read)> {
    if !crate::PRODUCTION || cfg!(test) {
        return None;
    }
    let path = std::path::PathBuf::from(std::env::var_os("LOCALAPPDATA")?)
        .join("LiliDesktop/production-readonly")
        .join(CLIENT)
        .join(isolation::PROD_ARCHIVE_FILE);
    let mut db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY).ok()?;
    db.busy_timeout(Duration::from_millis(200)).ok()?;
    db.execute_batch("PRAGMA query_only=ON; PRAGMA trusted_schema=OFF;")
        .ok()?;
    snapshot(&mut db, expected, last)
}

#[derive(Default)]
pub(super) struct Monitor {
    expected: Option<usize>,
    rev: Option<Revision>,
    checked: Option<Instant>,
    result: Option<mpsc::Receiver<Option<(Revision, Read)>>>,
    started: Option<Instant>,
}
impl Monitor {
    pub fn clear(&mut self, view: &mut DingView) -> bool {
        *self = Self::default();
        let dirty = !matches!(view, DingView::Unknown);
        *view = DingView::Unknown;
        dirty
    }
    pub fn tick(&mut self, view: &mut DingView, count: Option<usize>) -> bool {
        let Some(n) = count else {
            if self.expected.is_some() {
                self.clear(view);
                *view = DingView::Expired;
                return true;
            }
            return false;
        };
        let mut dirty = false;
        if self.expected != count {
            self.clear(view);
            self.expected = count;
            *view = DingView::Loading;
            dirty = true;
        }
        if n == 0 {
            if !matches!(view, DingView::Ready { .. }) {
                *view = DingView::Ready {
                    urgent: Some(0),
                    sender: String::new(),
                    summary: String::new(),
                };
                return true;
            }
            return dirty;
        }
        if self.checked.is_some_and(|t| t.elapsed() >= TTL)
            || self.started.is_some_and(|t| t.elapsed() >= TTL)
        {
            self.clear(view);
            self.expected = count;
            *view = DingView::Expired;
            dirty = true;
        }
        if let Some(rx) = &self.result {
            let answer = match rx.try_recv() {
                Err(mpsc::TryRecvError::Empty) => return dirty,
                Ok(v) => v,
                Err(_) => None,
            };
            self.result = None;
            self.started = None;
            self.checked = Some(Instant::now());
            if let Some((rev, data)) = answer {
                self.rev = Some(rev);
                if let Read::New(v) = data {
                    *view = v;
                    dirty = true;
                }
            } else {
                self.rev = None;
                *view = DingView::Expired;
                dirty = true;
            }
        }
        if self.checked.is_none_or(|t| t.elapsed() >= RECHECK) {
            let (tx, rx) = mpsc::channel();
            let last = self.rev.clone();
            self.started = Some(Instant::now());
            self.result = Some(rx);
            let _ = std::thread::Builder::new()
                .name("island-ding".into())
                .spawn(move || {
                    let _ = tx.send(read(n, last));
                });
        }
        dirty
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn committed_only_and_count_guard() {
        let mut db = Connection::open_in_memory().unwrap();
        db.execute_batch(r#"CREATE TABLE progress(slot,epoch,seq,snapshot,cursor);INSERT INTO progress VALUES('live','a',9,NULL,'ok');
 CREATE TABLE sandbox(k,client,origin); CREATE TABLE records(stage,kind,key,body);
 INSERT INTO records VALUES
 (0,'cards','1','{"id":1,"status":"pending","last_message_at":"2026-01-02T08:00:00+08:00","is_urgent":true}'),
 (0,'cards','2','{"id":2,"status":"pending","last_message_at":"2026-01-02T01:00:00Z","is_urgent":false,"primary_sender":"示例老师","summary":"确认教室"}'),
 (0,'cards','3','{"id":3,"status":"pending","deleted":true,"is_urgent":true}'),
 (0,'cards','4','{"id":4,"status":"done","is_urgent":true}'),
 (1,'cards','5','{"id":5,"status":"pending","is_urgent":true}');"#).unwrap();
        assert!(snapshot(&mut db, 2, None).is_none());
        db.execute(
            "INSERT INTO sandbox VALUES(1,?1,?2)",
            (CLIENT, isolation::PROD),
        )
        .unwrap();
        let (
            rev,
            Read::New(DingView::Ready {
                urgent,
                sender,
                summary,
            }),
        ) = snapshot(&mut db, 2, None).unwrap()
        else {
            panic!()
        };
        assert_eq!(
            (urgent, sender.as_str(), summary.as_str()),
            (Some(1), "示例老师", "确认教室")
        );
        assert!(matches!(
            snapshot(&mut db, 2, Some(rev)),
            Some((_, Read::Same))
        ));
        assert!(snapshot(&mut db, 3, None).is_none());
        db.execute_batch("BEGIN; UPDATE progress SET seq=10;
           UPDATE records SET body=json_set(body,'$.status','ignored') WHERE key='2';
           UPDATE records SET body=json_set(body,'$.status','pending','$.last_message_at','2026-01-03T00:00:00Z','$.summary','新卡') WHERE key='4'; COMMIT;").unwrap();
        assert!(matches!(snapshot(&mut db,2,Some(("a".into(),9))),
            Some(((_,10),Read::New(DingView::Ready{urgent:Some(2),summary,..}))) if summary=="新卡"));
        db.execute_batch("UPDATE records SET body=json_set(body,'$.status','pending') WHERE key='2'; UPDATE records SET body=json_set(body,'$.status','done') WHERE key='4';")
            .unwrap();
        db.execute_batch("UPDATE records SET body=json_remove(body,'$.is_urgent') WHERE key='1'; UPDATE records SET body=json_remove(body,'$.last_message_at') WHERE key='2';").unwrap();
        let (
            _,
            Read::New(DingView::Ready {
                urgent,
                summary,
                sender,
            }),
        ) = snapshot(&mut db, 2, None).unwrap()
        else {
            panic!()
        };
        assert!(urgent.is_none() && sender.is_empty() && summary.is_empty());
        db.execute_batch("INSERT INTO progress VALUES('stage','b',0,'s','c');")
            .unwrap();
        assert!(snapshot(&mut db, 2, None).is_none());
    }
    #[test]
    fn clear_on_loss() {
        let mut m = Monitor::default();
        let mut v = DingView::Unknown;
        assert!(m.tick(&mut v, Some(0)));
        assert!(matches!(
            v,
            DingView::Ready {
                urgent: Some(0),
                ..
            }
        ));
        assert!(m.tick(&mut v, None));
        assert!(matches!(v, DingView::Expired));
        assert!(m.clear(&mut v));
        assert!(matches!(v, DingView::Unknown));
        assert_eq!(brief("甲\r\n乙丙", 2), "甲乙…");
    }
}

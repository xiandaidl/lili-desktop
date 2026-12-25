//! Native reminders compare only pending card and message IDs. No message text or action API.
use crate::isolation;
use rusqlite::{Connection, OpenFlags};
use std::{
    collections::HashSet,
    sync::{mpsc, Arc},
    time::{Duration, Instant},
};

const CLIENT: &str = "desktop_demo_archive_01";
#[cfg(test)]
mod rt;

#[derive(Debug, PartialEq, Clone)]
struct Batch {
    epoch: String,
    seq: i64,
    ids: Arc<HashSet<i64>>,
    messages: Arc<HashSet<(i64, Arc<str>)>>,
}
// The journal commits before its count reaches the UI. That short gap is
// distinct from an unreadable archive, rebuild or disconnected session.
#[derive(Debug)]
enum Reading {
    Stable(Batch),
    CountChanged,
}
fn inspect(db: &mut Connection, expected: usize, saved: Option<Batch>) -> Option<Reading> {
    let tx = db.transaction().ok()?;
    let (epoch, seq) = tx
        .query_row(
            "SELECT epoch,seq FROM progress WHERE slot='live' AND snapshot IS NULL
        AND length(epoch)>0 AND length(cursor)>0 AND seq>=0
        AND NOT EXISTS(SELECT 1 FROM progress WHERE slot='stage')
        AND EXISTS(SELECT 1 FROM sandbox WHERE k=1 AND client=?1 AND origin=?2)",
            (CLIENT, isolation::PROD),
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .ok()?;
    // No archive change since the last accepted baseline: avoid decoding card JSON again.
    if let Some(same) =
        saved.filter(|v| v.epoch == epoch && v.seq == seq && v.ids.len() == expected)
    {
        return Some(Reading::Stable(same));
    }
    let mut stmt = tx
        .prepare(
            "SELECT key FROM records WHERE stage=0 AND kind='cards' AND body IS NOT NULL
        AND json_extract(body,'$.status')='pending'
        AND NOT coalesce(json_extract(body,'$.is_deleted'),0)
        AND NOT coalesce(json_extract(body,'$.deleted'),0)
        AND json_extract(body,'$.deleted_at') IS NULL
        AND json_type(body,'$.id')='integer' AND json_extract(body,'$.id')>=0
        AND CAST(json_extract(body,'$.id') AS TEXT)=key",
        )
        .ok()?;
    let ids: HashSet<i64> = stmt
        .query_map([], |r| r.get::<_, String>(0))
        .ok()?
        .map(|v| v.ok()?.parse().ok())
        .collect::<Option<_>>()?;
    if ids.len() != expected {
        return Some(Reading::CountChanged);
    }
    let mut messages = HashSet::new();
    if !ids.is_empty() {
        // records has a (stage,kind,key) primary key. Walk the live message
        // partition once, never once per card. Only project identity fields.
        let mut linked = tx
            .prepare(
                "SELECT json_extract(body,'$.card_id'),key
            FROM records WHERE stage=0 AND kind='messages' AND body IS NOT NULL
            AND json_type(body,'$.card_id')='integer'
            AND json_type(body,'$.message_id')='text'
            AND json_extract(body,'$.message_id')=key AND length(trim(key))>0
            AND NOT coalesce(json_extract(body,'$.is_deleted'),0)
            AND NOT coalesce(json_extract(body,'$.deleted'),0)
            AND json_extract(body,'$.deleted_at') IS NULL",
            )
            .ok()?;
        let mut rows = linked.query([]).ok()?;
        while let Some(row) = rows.next().ok()? {
            let card: i64 = row.get(0).ok()?;
            if ids.contains(&card) {
                let id = row.get_ref(1).ok()?.as_str().ok()?;
                messages.insert((card, Arc::from(id)));
            }
        }
    }
    Some(Reading::Stable(Batch {
        messages: Arc::new(messages),
        epoch,
        seq,
        ids: Arc::new(ids),
    }))
}

#[cfg(test)]
fn snapshot(db: &mut Connection, expected: usize, saved: Option<Batch>) -> Option<Batch> {
    match inspect(db, expected, saved)? {
        Reading::Stable(batch) => Some(batch),
        Reading::CountChanged => None,
    }
}

fn read(expected: usize, saved: Option<Batch>) -> Option<Reading> {
    if !crate::PRODUCTION || cfg!(test) {
        return None;
    }
    let path = std::path::PathBuf::from(std::env::var_os("LOCALAPPDATA")?)
        .join("LiliDesktop")
        .join("production-readonly")
        .join(CLIENT)
        .join(isolation::PROD_ARCHIVE_FILE);
    let mut db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY).ok()?;
    db.execute_batch("PRAGMA query_only=ON; PRAGMA trusted_schema=OFF;")
        .ok()?;
    inspect(&mut db, expected, saved)
}

#[derive(Default)]
struct History {
    baseline: Option<Batch>,
    seen: HashSet<i64>,
    seen_messages: HashSet<Arc<str>>,
    rebaseline: bool,
    candidate: Option<Batch>,
}
impl History {
    fn accept(&mut self, next: Batch) -> usize {
        let mut fresh: HashSet<i64> = next.ids.difference(&self.seen).copied().collect();
        for (card, id) in next.messages.iter() {
            if self.seen_messages.insert(id.clone()) {
                fresh.insert(*card);
            }
        }
        self.seen.extend(next.ids.iter().copied());
        self.baseline = Some(next);
        self.candidate = None;
        fresh.len()
    }
    // Require two matching reads. A replacement with an unchanged total is
    // still new. Startup, epoch changes, rollback and recovery only rebaseline.
    fn observe(&mut self, next: Batch) -> usize {
        let recovering = std::mem::take(&mut self.rebaseline);
        if self.baseline.as_ref() == Some(&next) {
            self.candidate = None;
            return 0;
        }
        if !recovering
            && self
                .baseline
                .as_ref()
                .is_some_and(|old| old.epoch == next.epoch && old.seq < next.seq)
        {
            if self.candidate.as_ref().is_none_or(|c| {
                c.epoch != next.epoch
                    || c.seq > next.seq
                    || c.ids != next.ids
                    || c.messages != next.messages
            }) {
                self.candidate = Some(next);
                return 0;
            }
            return self.accept(next);
        }
        if self
            .baseline
            .as_ref()
            .is_none_or(|old| old.epoch != next.epoch)
        {
            self.seen.clear();
            self.seen_messages.clear();
        }
        self.accept(next);
        0
    }
}

const IDLE: Duration = Duration::from_secs(15);
const VERIFY: Duration = Duration::from_secs(1);
const MAX_AGE: Duration = Duration::from_secs(12);

#[derive(Default)]
pub(crate) struct Monitor {
    watch: Option<Instant>,
    requested: Option<usize>,
    last: Option<Instant>,
    worker: Option<mpsc::Receiver<Option<Reading>>>,
    count_misses: u8,
    history: History,
}
impl Monitor {
    pub(crate) fn suspend(&mut self) {
        self.worker = None;
        self.last = None;
        self.watch = None;
        self.requested = None;
        self.count_misses = 0;
        self.history.candidate = None;
        self.history.rebaseline = true;
    }
    fn due(&self, count: usize, now: Instant) -> bool {
        let interval = if self.count_misses == 1 || self.history.candidate.is_some() {
            VERIFY
        } else {
            IDLE
        };
        self.requested != Some(count)
            || self
                .last
                .is_none_or(|last| now.saturating_duration_since(last) >= interval)
    }
    pub(crate) fn poll(&mut self, count: Option<usize>, now: Instant) -> usize {
        let Some(count) = count else {
            self.suspend();
            return 0;
        };
        // A changed count invalidates the in-flight read, not the accepted
        // history. Never compare a late result after a long UI stall.
        if self
            .watch
            .is_some_and(|last| now.saturating_duration_since(last) >= MAX_AGE)
        {
            self.suspend();
        }
        self.watch = Some(now);
        if self.requested != Some(count) {
            self.count_misses = 0;
            self.worker = None;
            self.history.candidate = None;
        } else if self
            .last
            .is_some_and(|last| now.saturating_duration_since(last) >= MAX_AGE)
            && (self.worker.is_some() || self.history.candidate.is_some())
        {
            self.suspend();
        }
        if let Some(rx) = &self.worker {
            let result = match rx.try_recv() {
                Err(mpsc::TryRecvError::Empty) => return 0,
                r => r.unwrap_or_default(),
            };
            self.worker = None;
            match result {
                Some(Reading::Stable(batch)) if batch.ids.len() == count => {
                    self.count_misses = 0;
                    return self.history.observe(batch);
                }
                Some(_) => {
                    self.history.candidate = None;
                    // One fast retry, then normal cadence on persistent skew.
                    // A changed UI count always wakes us immediately.
                    self.count_misses = self.count_misses.saturating_add(1);
                }
                None => self.suspend(),
            }
            self.requested = Some(count);
            self.last = Some(now);
        }
        if self.due(count, now) {
            self.requested = Some(count);
            self.last = Some(now);
            let (tx, rx) = mpsc::sync_channel(1);
            // A second, stable progress read confirms a candidate without
            // decoding every message again. A resume requires a fresh snapshot.
            let saved = if self.history.rebaseline {
                None
            } else {
                self.history
                    .candidate
                    .as_ref()
                    .or(self.history.baseline.as_ref())
                    .cloned()
            };
            if std::thread::Builder::new()
                .name("island-pending-keys".into())
                .spawn(move || {
                    let _ = tx.send(read(count, saved));
                })
                .is_ok()
            {
                self.worker = Some(rx);
            }
        }
        0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn batch(epoch: &str, seq: i64, ids: &[i64]) -> Batch {
        Batch {
            epoch: epoch.into(),
            seq,
            ids: Arc::new(ids.iter().copied().collect()),
            messages: Default::default(),
        }
    }
    #[test]
    fn no_replay_or_duplicate_including_equal_total() {
        let mut h = History::default();
        for (epoch, seq, ids, fresh) in [
            ("a", 1, &[1, 2][..], 0),
            ("a", 1, &[1, 2], 0),
            ("a", 2, &[1, 3], 0),
            ("a", 2, &[1, 3], 1),
            ("a", 2, &[1, 3], 0),
            ("a", 3, &[1, 2], 0),
            ("a", 3, &[1, 2], 0),
            ("a", 4, &[1, 2, 5, 6], 0),
            ("a", 4, &[1, 2, 5, 6], 2),
            ("b", 5, &[7], 0),
            ("b", 1, &[8], 0),
            ("b", 1, &[8], 0),
        ] {
            assert_eq!(h.observe(batch(epoch, seq, ids)), fresh);
        }
    }
    #[test]
    fn lock_and_unknown_count_drop_late_results_without_replaying_seen_keys() {
        let mut m = Monitor::default();
        let now = Instant::now();
        m.history.observe(batch("a", 1, &[1]));
        m.history.observe(batch("a", 2, &[2]));
        let (tx, rx) = mpsc::channel();
        m.worker = Some(rx);
        assert_eq!(m.poll(None, now), 0);
        assert!(tx.send(Some(Reading::Stable(batch("a", 2, &[2])))).is_err());
        assert_eq!(m.history.observe(batch("a", 2, &[2])), 0);
        for _ in 0..2 {
            assert_eq!(m.history.observe(batch("a", 3, &[1])), 0);
        }
        assert_eq!(m.history.observe(batch("a", 4, &[1, 3])), 0);
        assert_eq!(m.history.observe(batch("a", 4, &[1, 3])), 1);
    }
    #[test]
    fn count_change_fast_path_and_stable_recheck() {
        let now = Instant::now();
        let mut m = Monitor {
            last: Some(now),
            requested: Some(1),
            ..Default::default()
        };
        m.history.observe(batch("a", 1, &[1]));
        assert!(!m.due(1, now + IDLE - Duration::from_millis(1)));
        assert!(m.due(1, now + IDLE));
        assert!(m.due(2, now));
        m.requested = Some(2);
        for (t, expected) in [(now, 0), (now + VERIFY, 1), (now + IDLE, 0)] {
            let (tx, rx) = mpsc::channel();
            m.worker = Some(rx);
            m.last = Some(t);
            tx.send(Some(Reading::Stable(batch("a", 2, &[1, 2]))))
                .unwrap();
            assert_eq!(m.poll(Some(2), t), expected);
            if t == now {
                assert!(!m.due(2, now + Duration::from_millis(999)));
                assert!(m.due(2, now + VERIFY));
            }
        }
    }
    #[test]
    fn count_skew_retries_without_eating_new_cards_or_messages() {
        let now = Instant::now();
        for mut next in [
            batch("a", 2, &[1, 2]),
            batch("a", 2, &[2]),
            batch("a", 2, &[1]),
        ] {
            if next.ids == batch("a", 1, &[1]).ids {
                next.messages = Arc::new(HashSet::from([(1, Arc::<str>::from("new"))]));
            }
            let mut m = Monitor {
                requested: Some(1),
                last: Some(now),
                ..Default::default()
            };
            m.history.observe(batch("a", 1, &[1]));
            for i in 0..3 {
                let (tx, rx) = mpsc::channel();
                m.worker = Some(rx);
                tx.send(Some(Reading::CountChanged)).unwrap();
                let t = now + VERIFY * i;
                assert_eq!(m.poll(Some(1), t), 0);
                assert_eq!(m.due(1, t + VERIFY), i == 0);
                assert!(m.due(2, t));
                assert!(!m.history.rebaseline);
            }
            let count = next.ids.len();
            m.requested = Some(count);
            for (i, fresh) in [(3, 0), (4, 1), (5, 0)] {
                let (tx, rx) = mpsc::channel();
                m.worker = Some(rx);
                tx.send(Some(Reading::Stable(next.clone()))).unwrap();
                assert_eq!(m.poll(Some(count), now + VERIFY * i), fresh);
            }
        }
    }
    #[test]
    fn stale_or_manually_consumed_observations_never_reopen() {
        let now = Instant::now();
        for manual in [false, true] {
            let mut m = Monitor {
                last: Some(now),
                requested: Some(2),
                ..Default::default()
            };
            m.history.observe(batch("a", 1, &[1]));
            m.history.observe(batch("a", 2, &[1, 2]));
            let (tx, rx) = mpsc::channel();
            m.worker = Some(rx);
            tx.send(Some(Reading::Stable(batch("a", 2, &[1, 2]))))
                .unwrap();
            if manual {
                m.suspend();
            }
            assert_eq!(m.poll(Some(2), if manual { now } else { now + MAX_AGE }), 0);
            assert!(m.history.rebaseline);
            assert_eq!(m.history.observe(batch("a", 2, &[1, 2])), 0);
        }
    }
    #[test]
    fn sleep_gap_is_a_silent_baseline_even_if_the_total_changes() {
        let now = Instant::now();
        let mut m = Monitor {
            watch: Some(now),
            requested: Some(1),
            last: Some(now),
            ..Default::default()
        };
        m.history.observe(batch("a", 1, &[1]));
        assert_eq!(m.poll(Some(2), now + MAX_AGE), 0);
        assert!(m.history.rebaseline);
        assert_eq!(m.history.observe(batch("a", 2, &[1, 2])), 0);
        assert_eq!(m.history.observe(batch("a", 2, &[1, 2])), 0);
    }
    #[test]
    fn merged_messages_are_coalesced_and_never_replayed() {
        let mut h = History::default();
        let linked = |epoch: &str, seq, keys: &[&str]| {
            let mut b = batch(epoch, seq, &[1]);
            b.messages = Arc::new(keys.iter().map(|k| (1, Arc::<str>::from(*k))).collect());
            b
        };
        for (seq, keys, expected) in [
            (1, &["old"][..], 0),
            (2, &["old", "a", "b"], 0),
            (3, &["old", "a", "b"], 1),
            (4, &["a"], 0),
            (4, &["a"], 0),
            (5, &["a", "b"], 0),
            (5, &["a", "b"], 0),
            (6, &["c", "b"], 0),
            (6, &["c", "b"], 1),
        ] {
            assert_eq!(h.observe(linked("a", seq, keys)), expected);
        }
        h.rebaseline = true;
        assert_eq!(h.observe(linked("a", 7, &["silent"])), 0);
        assert_eq!(h.observe(linked("a", 7, &["silent"])), 0);
        assert_eq!(h.observe(linked("b", 1, &["different"])), 0);
        assert_eq!(h.observe(linked("b", 1, &["different"])), 0);
    }
    #[test]
    fn committed_keys_only() -> rusqlite::Result<()> {
        let mut db = Connection::open_in_memory()?;
        db.execute_batch(
            r#"
            CREATE TABLE sandbox(k,client,origin);
            CREATE TABLE progress(slot,epoch,cursor,seq,snapshot);
            CREATE TABLE records(stage,kind,key,body);
            INSERT INTO progress VALUES('live','demo','complete',1,NULL);
            INSERT INTO records VALUES
            (0,'cards','1','{"id":1,"status":"pending"}'),
            (0,'cards','2','{"id":2,"status":"pending","deleted":true}'),
            (0,'cards','3','{"id":3,"status":"ignored"}'),
            (1,'cards','4','{"id":4,"status":"pending"}');
        "#,
        )?;
        assert!(snapshot(&mut db, 1, None).is_none());
        db.execute(
            "INSERT INTO sandbox VALUES(1,?1,?2)",
            (CLIENT, isolation::PROD),
        )?;
        assert_eq!(snapshot(&mut db, 1, None), Some(batch("demo", 1, &[1])));
        assert!(matches!(
            inspect(&mut db, 2, None),
            Some(Reading::CountChanged)
        ));
        db.execute_batch(
            r#"INSERT INTO records VALUES
          (0,'messages','new','{"card_id":1,"message_id":"new"}'),
          (0,'messages','gone','{"card_id":1,"message_id":"gone","deleted":true}'),
          (0,'messages','other','{"card_id":3,"message_id":"other"}'),
          (1,'messages','stage','{"card_id":1,"message_id":"stage"}');
          UPDATE progress SET seq=2;"#,
        )?;
        let b = snapshot(&mut db, 1, None).unwrap();
        assert_eq!(*b.messages, HashSet::from([(1, Arc::<str>::from("new"))]));
        let cached = snapshot(&mut db, 1, Some(b.clone())).unwrap();
        assert!(Arc::ptr_eq(&b.messages, &cached.messages));
        db.execute("INSERT INTO progress VALUES('stage','demo','tmp',2,1)", [])?;
        assert!(snapshot(&mut db, 1, None).is_none());
        Ok(())
    }
    #[test]
    fn unknown_discards_late_result() {
        let mut m = Monitor::default();
        let (tx, rx) = mpsc::channel();
        m.worker = Some(rx);
        assert_eq!(m.poll(None, Instant::now()), 0);
        assert!(tx
            .send(Some(Reading::Stable(batch("demo", 2, &[10]))))
            .is_err());
    }
}

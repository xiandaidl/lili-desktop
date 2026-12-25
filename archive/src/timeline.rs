use super::Archive;
use anyhow::{ensure, Result};
use rusqlite::params;

#[derive(Clone, Copy, Debug)]
pub enum Origin {
    All,
    Received,
    Mine,
    Sent,
    Failed,
}

#[derive(Debug)]
pub struct Entry {
    pub key: String,
    pub at: String,
    pub person: String,
    pub conversation: String,
    pub origin: String,
    pub content: String,
    pub card_status: String,
}

impl Archive {
    /// Query local communications in chronological order. Dates use the server's +08:00 calendar.
    /// Reply destinations can be different from the conversation that prompted the reply.
    pub fn timeline(&self, day: &str, query: &str, limit: u32, offset: u32) -> Result<Vec<Entry>> {
        self.filtered_timeline(day, query, Origin::All, limit, offset)
    }
    pub fn filtered_timeline(
        &self,
        day: &str,
        query: &str,
        origin: Origin,
        limit: u32,
        offset: u32,
    ) -> Result<Vec<Entry>> {
        self.ordered_timeline(day, query, origin, limit, offset, false)
    }
    pub fn recent_communications(
        &self,
        query: &str,
        origin: Origin,
        limit: u32,
        offset: u32,
    ) -> Result<Vec<Entry>> {
        self.ordered_timeline("", query, origin, limit, offset, true)
    }
    fn ordered_timeline(
        &self,
        day: &str,
        query: &str,
        origin: Origin,
        limit: u32,
        offset: u32,
        newest: bool,
    ) -> Result<Vec<Entry>> {
        let source = origin_name(origin);
        ensure!((1..=500).contains(&limit), "invalid page size");
        let mut stmt = self.0.prepare_cached(TIMELINE)?;
        let list = stmt
            .query_map(params![day, query, limit, offset, source, newest], |r| {
                entry(r)
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(list)
    }
}

fn origin_name(origin: Origin) -> &'static str {
    match origin {
        Origin::All => "",
        Origin::Received => "other_user",
        Origin::Mine => "self_direct",
        Origin::Sent => "reply_sent",
        Origin::Failed => "reply_failed",
    }
}

fn entry(r: &rusqlite::Row<'_>) -> rusqlite::Result<Entry> {
    Ok(Entry {
        key: r.get(0)?,
        at: r.get(1)?,
        person: r.get(2)?,
        conversation: r.get(3)?,
        origin: r.get(4)?,
        content: r.get(5)?,
        card_status: r.get(6)?,
    })
}
macro_rules! entries { () => {r#"
        WITH entries AS (
          SELECT CASE WHEN r.kind='messages' THEN 'messages/' || r.key
                 WHEN i.attempt IS NOT NULL THEN 'reply_logs/' || i.attempt
                 ELSE json_array(r.kind,r.epoch,r.key) END AS entry_id,
            CASE r.kind WHEN 'messages' THEN json_extract(r.body,'$.create_time')
                ELSE json_extract(r.body,'$.created_at') END AS stamp,
            CASE WHEN r.kind='messages' THEN json_extract(r.body,'$.sender')
                WHEN json_extract(r.body,'$.target_type')='group'
                 AND json_extract(r.body,'$.target_ref')=json_extract(c.body,'$.conversation_id')
                THEN coalesce(nullif(json_extract(c.body,'$.conversation_title'),''),json_extract(r.body,'$.target_ref'))
                ELSE json_extract(r.body,'$.target_ref') END AS person,
            CASE r.kind WHEN 'messages' THEN json_extract(r.body,'$.conversation_title')
                ELSE json_extract(r.body,'$.target_type') END AS channel,
            CASE WHEN r.kind='messages' THEN coalesce(nullif(json_extract(r.body,'$.origin_kind'),''),
                    CASE WHEN json_type(r.body,'$.is_self')='true' THEN 'self_unknown'
                         WHEN json_type(r.body,'$.is_self')='false' THEN 'other_user' END)
                WHEN json_extract(r.body,'$.status')='sent' AND json_extract(r.body,'$.send_status')='SUCCESS' THEN 'reply_sent'
                WHEN json_extract(r.body,'$.status')='failed' THEN 'reply_failed'
                ELSE 'reply_unconfirmed' END AS origin,
            CASE r.kind WHEN 'messages' THEN json_extract(r.body,'$.text_content')
                ELSE json_extract(r.body,'$.content') END AS content,
            json_extract(c.body,'$.status') AS card_status,r.key AS src_key,r.stage AS src_stage,
            json_extract(r.body,'$.card_id') AS card_id,
            CASE WHEN r.kind='messages' THEN json_array(json_extract(r.body,'$.quote_message_id'),
                json_extract(r.body,'$.quoted_message_id'),json_extract(r.body,'$.reply_to_message_id')) END AS quotes,
            CASE WHEN r.kind='messages' AND json_type(r.body,'$.is_self')='true'
                     AND json_type(r.body,'$.linked_reply_log_id')='integer'
                 THEN CAST(json_extract(r.body,'$.linked_reply_log_id') AS TEXT)
                 WHEN r.kind='reply_logs' THEN r.key END AS reply_link,
            CASE WHEN r.kind='messages' THEN json_extract(r.body,'$.org_name')
                 ELSE json_extract(c.body,'$.org_name') END AS org,
            CASE WHEN r.kind='messages' THEN json_extract(r.body,'$.profile_id')
                 ELSE json_extract(c.body,'$.profile_id') END AS identity_id,
            CASE WHEN r.kind='messages'
                   AND (c.body IS NOT NULL OR NOT EXISTS(
                       SELECT 1 FROM records parent WHERE parent.stage=r.stage AND parent.kind='cards'
                       AND parent.key=CAST(json_extract(r.body,'$.card_id') AS TEXT)))
                 THEN json_extract(r.body,'$.conversation_id')
                 WHEN r.kind='reply_logs' AND json_extract(r.body,'$.target_type')='group'
                   AND json_extract(r.body,'$.target_ref')=json_extract(c.body,'$.conversation_id')
                   AND json_extract(r.body,'$.profile_id')=json_extract(c.body,'$.profile_id')
                   AND (json_extract(r.body,'$.org_name') IS NULL OR json_extract(r.body,'$.org_name')=json_extract(c.body,'$.org_name'))
                 THEN json_extract(r.body,'$.target_ref') END AS chat
          FROM diary_records r LEFT JOIN records c ON c.stage=r.stage AND c.kind='cards'
            AND c.key=CAST(json_extract(r.body,'$.card_id') AS TEXT)
            -- Older archives may contain mixed cards. Keep their original
            -- messages searchable without borrowing a foreign card's state.
            AND (json_extract(r.body,'$.profile_id') IS NULL OR json_extract(c.body,'$.profile_id') IS NULL
                 OR json_extract(r.body,'$.profile_id')=json_extract(c.body,'$.profile_id'))
            AND (json_extract(r.body,'$.org_name') IS NULL OR json_extract(c.body,'$.org_name') IS NULL
                 OR json_extract(r.body,'$.org_name')=json_extract(c.body,'$.org_name'))
            AND (r.kind!='messages' OR json_extract(r.body,'$.conversation_id') IS NULL
                 OR json_extract(c.body,'$.conversation_id') IS NULL
                 OR json_extract(r.body,'$.conversation_id')=json_extract(c.body,'$.conversation_id'))
          LEFT JOIN reply_identity i ON r.kind='reply_logs' AND i.stage=r.stage AND i.key=r.key
          WHERE r.kind IN ('messages','reply_logs')
        )
"#}; }
macro_rules! columns { () => {r#"        SELECT entry_id,stamp,ifnull(person,''),ifnull(channel,''),ifnull(origin,'unknown'),
            ifnull(content,''),ifnull(card_status,'')
"#}; }
const TIMELINE: &str = concat!(
    entries!(),
    columns!(),
    r#"        FROM entries
        WHERE (?1='' OR substr(stamp,1,10)=?1)
          AND (?5='' OR origin=?5 OR (?5='self_direct' AND origin IN ('self_refetched_card_unlinked','self_unknown')))
          AND (?2='' OR instr(lower(person),lower(?2))>0 OR instr(lower(channel),lower(?2))>0 OR instr(lower(content),lower(?2))>0)
        ORDER BY CASE WHEN ?6 THEN stamp END DESC,
            CASE WHEN NOT ?6 THEN stamp END,entry_id LIMIT ?3 OFFSET ?4
        "#
);

// Extra data is computed for the DingTalk-only view, never written back.
#[derive(Debug)]
pub struct ContextLine {
    pub item: Entry,
    pub org: String,
    pub card: Option<i64>,
    pub stage: i64,
    scope: Option<String>,
    time: Option<i64>,
    quote: Option<String>,
    reply_link: Option<String>,
    pub confirmed_echo: bool,
    pub relation: Option<Relation>,
}
#[derive(Debug)]
pub struct Relation {
    pub quoted: bool,
    pub at: String,
    pub card: Option<i64>,
    pub stage: i64,
    pub state: String,
    pub gap: bool,
}
impl ContextLine {
    pub fn thread(&self) -> Result<Option<String>> {
        self.scope
            .as_ref()
            .map(|scope| crate::diary_reference(&["conversation", scope]))
            .transpose()
    }
    fn relates(&self, prior: &Self, quoted: bool) -> Option<Relation> {
        let (time, prev) = (self.time?, prior.time?);
        if self.scope.is_none()
            || self.scope != prior.scope
            || time < prev
            || self.item.key == prior.item.key
        {
            return None;
        }
        Some(Relation {
            quoted,
            at: prior.item.at.clone(),
            card: prior.card,
            stage: prior.stage,
            state: prior.item.card_status.clone(),
            gap: time.abs_diff(prev) > 30 * 60 * 1000,
        })
    }
}
fn relate_range(lines: &mut [ContextLine]) {
    use std::collections::HashMap;
    let mut replies = HashMap::new();
    let mut echoes = HashMap::new();
    for (i, h) in lines.iter().enumerate() {
        if let Some(key) = &h.reply_link {
            let target = (h.stage, key.clone());
            if h.item.origin == "reply_sent" {
                replies.insert(target, i);
            } else if h.item.key.starts_with("messages/") {
                echoes.entry(target).or_insert_with(Vec::new).push(i);
            }
        }
    }
    for (key, ids) in echoes {
        let ([i], Some(&j)) = (ids.as_slice(), replies.get(&key)) else {
            continue;
        };
        let (m, r) = (&lines[*i], &lines[j]);
        if m.scope.is_some()
            && m.scope == r.scope
            && m.card.is_some()
            && m.card == r.card
            && m.item.at.get(..10) == r.item.at.get(..10)
            && m.item.content == r.item.content
        {
            lines[*i].confirmed_echo = true;
        }
    }
    let ids: HashMap<_, _> = lines
        .iter()
        .enumerate()
        .map(|(i, h)| (h.item.key.clone(), i))
        .collect();
    let mut last = HashMap::new();
    for i in (0..lines.len()).rev() {
        let h = &lines[i];
        let Some(scope) = &h.scope else {
            continue;
        };
        let prev = last.insert(scope.clone(), i);
        let relation = h
            .quote
            .as_ref()
            .and_then(|k| ids.get(k))
            .and_then(|&j| h.relates(&lines[j], true))
            .or_else(|| prev.and_then(|j| h.relates(&lines[j], false)));
        lines[i].relation = relation;
    }
}
#[derive(Debug)]
pub struct Conversation {
    pub hit: ContextLine,
    pub before: Option<(ContextLine, bool)>,
    pub after: Option<(ContextLine, bool)>,
    pub reliable: bool,
    pub quoted: Option<ContextLine>,
}

type Stamp = (i64, String);
#[derive(Default)]
struct Nearest {
    before: Option<Stamp>,
    after: Option<Stamp>,
}
impl Nearest {
    fn consider(&mut self, here: &Stamp, other: &Stamp) {
        if other < here && self.before.as_ref().is_none_or(|prev| prev < other) {
            self.before = Some(other.clone());
        }
        if other > here && self.after.as_ref().is_none_or(|next| next > other) {
            self.after = Some(other.clone());
        }
    }
}
macro_rules! context_columns {
    () => {
        concat!(
            columns!(),
            r#",
    ifnull(org,''),card_id,src_stage,identity_id,chat,
    CASE WHEN substr(stamp,-1)='Z' OR substr(stamp,-6,1) IN ('+','-')
        THEN CAST(round((julianday(stamp)-2440587.5)*86400000) AS INTEGER) END,quotes,reply_link
    FROM entries "#
        )
    };
}
fn context_line(row: &rusqlite::Row<'_>) -> rusqlite::Result<ContextLine> {
    let org: String = row.get(7)?;
    let identity = row.get::<_, Option<String>>(10)?.unwrap_or_default();
    let chat = row.get::<_, Option<String>>(11)?.unwrap_or_default();
    let time = row.get::<_, Option<i64>>(12)?;
    let scope = (time.is_some()
        && [&org, &identity, &chat]
            .iter()
            .all(|v| !v.trim().is_empty()))
    .then(|| serde_json::json!([org, identity, chat]).to_string());
    let quote = row.get::<_, Option<String>>(13)?.and_then(|v| {
        let refs: Vec<Option<String>> = serde_json::from_str(&v).ok()?;
        let mut keys = refs.into_iter().flatten().filter(|s| !s.trim().is_empty());
        let key = keys.next()?;
        keys.all(|s| s == key).then(|| format!("messages/{key}"))
    });
    Ok(ContextLine {
        item: entry(row)?,
        org,
        card: row.get(8)?,
        stage: row.get(9)?,
        scope,
        time,
        quote,
        reply_link: row.get(14)?,
        confirmed_echo: false,
        relation: None,
    })
}

impl Archive {
    /// Export original hits only. Read all pages in one transaction so a
    /// concurrent sync cannot shift an entry from one page to the next.
    pub fn communication_range(
        &self,
        from: &str,
        through: &str,
        query: &str,
        origin: Origin,
        include_org: bool,
    ) -> Result<Vec<ContextLine>> {
        let tx = self.0.unchecked_transaction()?;
        let mut stmt=tx.prepare_cached(concat!(entries!(),r#"
            SELECT entry_id,datetime(stamp,'+8 hours') local_time,ifnull(person,''),ifnull(channel,''),ifnull(origin,'unknown'),
              ifnull(content,''),ifnull(card_status,''),ifnull(org,''),card_id,src_stage,identity_id,chat,
              CAST(round((julianday(stamp)-2440587.5)*86400000) AS INTEGER),quotes,reply_link
            FROM entries
            WHERE (substr(stamp,-1)='Z' OR substr(stamp,-6,1) IN ('+','-'))
              AND substr(local_time,1,10) BETWEEN ?1 AND ?2
              AND (?3='' OR origin=?3 OR (?3='self_direct' AND origin IN ('self_refetched_card_unlinked','self_unknown')))
              AND (?4='' OR instr(lower(person),lower(?4))>0 OR instr(lower(channel),lower(?4))>0
                OR instr(lower(content),lower(?4))>0 OR (?5 AND instr(lower(org),lower(?4))>0))
            ORDER BY julianday(stamp) DESC,entry_id"#))?;
        // Advance one read cursor in batches. Reissuing OFFSET queries on a
        // large JSON archive would scan and sort the same entries repeatedly.
        let mut cursor = stmt.query_map(
            params![from, through, origin_name(origin), query, include_org],
            context_line,
        )?;
        let mut out = Vec::new();
        loop {
            let before = out.len();
            for row in cursor.by_ref().take(500) {
                out.push(row?);
            }
            if out.len() - before < 500 {
                break;
            }
        }
        relate_range(&mut out);
        Ok(out)
    }

    /// Page the search hits first. Neighbours use the unfiltered communication
    /// stream from the same SQLite snapshot and never consume result slots.
    pub fn conversation_page(
        &self,
        query: &str,
        limit: u32,
        offset: u32,
    ) -> Result<Vec<Conversation>> {
        use std::collections::{BTreeMap, HashMap, HashSet};
        ensure!((1..=500).contains(&limit), "invalid page size");
        let tx = self.0.unchecked_transaction()?;
        let mut hits = Vec::new();
        let mut groups: HashMap<String, BTreeMap<Stamp, usize>> = HashMap::new();
        {
            let mut stmt = tx.prepare_cached(concat!(
                entries!(),
                context_columns!(),
                r#"
              WHERE (?1='' OR instr(lower(person),lower(?1))>0 OR instr(lower(channel),lower(?1))>0
                     OR instr(lower(content),lower(?1))>0 OR instr(lower(org),lower(?1))>0)
              ORDER BY julianday(stamp) DESC,entry_id LIMIT ?2 OFFSET ?3"#
            ))?;
            let mut rows = stmt.query(params![query, limit, offset])?;
            while let Some(row) = rows.next()? {
                let hit = context_line(row)?;
                let reliable = hit.scope.is_some();
                if let (Some(t), Some(scope)) = (hit.time, &hit.scope) {
                    groups
                        .entry(scope.clone())
                        .or_default()
                        .insert((t, hit.item.key.clone()), hits.len());
                }
                hits.push(Conversation {
                    hit,
                    before: None,
                    after: None,
                    reliable,
                    quoted: None,
                });
            }
        }
        if groups.is_empty() {
            return Ok(hits);
        }
        // Only keys and timestamps cross the scan. Binary searches avoid a
        // full archive scan per hit, or grouping the entire history in memory.
        let mut near: Vec<Nearest> = (0..hits.len()).map(|_| Nearest::default()).collect();
        {
            let keys = serde_json::to_string(&groups.keys().collect::<Vec<_>>())?;
            let mut stmt = tx.prepare_cached(concat!(
                entries!(),
                r#"
                SELECT json_array(org,identity_id,chat) scope,entry_id,
                    CAST(round((julianday(stamp)-2440587.5)*86400000) AS INTEGER)
                FROM entries WHERE scope IN (SELECT value FROM json_each(?1))
                AND (substr(stamp,-1)='Z' OR substr(stamp,-6,1) IN ('+','-'))"#
            ))?;
            let mut rows = stmt.query([keys])?;
            while let Some(r) = rows.next()? {
                let Some(time) = r.get::<_, Option<i64>>(2)? else {
                    continue;
                };
                let Some(group) = groups.get(&r.get::<_, String>(0)?) else {
                    continue;
                };
                let other = (time, r.get::<_, String>(1)?);
                if let Some((anchor, i)) = group.range(..&other).next_back() {
                    near[*i].consider(anchor, &other);
                }
                if let Some((anchor, i)) = group
                    .range((
                        std::ops::Bound::Excluded(&other),
                        std::ops::Bound::Unbounded,
                    ))
                    .next()
                {
                    near[*i].consider(anchor, &other);
                }
            }
        }
        let mut quotes: HashMap<String, Vec<usize>> = HashMap::new();
        for (i, row) in hits.iter().enumerate().filter(|(_, h)| h.reliable) {
            if let Some(key) = &row.hit.quote {
                quotes.entry(key.clone()).or_default().push(i);
            }
        }
        let keys: HashSet<_> = near
            .iter()
            .flat_map(|n| n.before.iter().chain(&n.after))
            .map(|v| &v.1)
            .chain(quotes.keys())
            .collect();
        if keys.is_empty() {
            return Ok(hits);
        }
        let mut targets: HashMap<&str, Vec<(usize, bool, bool)>> = HashMap::new();
        for group in groups.values() {
            for ((time, _), &i) in group {
                for (before, slot) in [(true, &near[i].before), (false, &near[i].after)] {
                    if let Some((t, key)) = slot {
                        targets.entry(key).or_default().push((
                            i,
                            before,
                            t.abs_diff(*time) > 30 * 60 * 1000,
                        ));
                    }
                }
            }
        }
        let mut stmt = tx.prepare_cached(concat!(
            entries!(),
            context_columns!(),
            " WHERE entry_id IN (SELECT value FROM json_each(?1))"
        ))?;
        let mut rows = stmt.query([serde_json::to_string(&keys)?])?;
        while let Some(row) = rows.next()? {
            let key = row.get::<_, String>(0)?;
            if let Some(uses) = quotes.get(&key) {
                for &i in uses {
                    let candidate = context_line(row)?;
                    if let Some(link) = hits[i].hit.relates(&candidate, true) {
                        hits[i].hit.relation = Some(link);
                        hits[i].quoted = Some(candidate);
                    }
                }
            }
            if let Some(uses) = targets.get(key.as_str()) {
                for &(i, before, gap) in uses {
                    let dest = if before {
                        &mut hits[i].before
                    } else {
                        &mut hits[i].after
                    };
                    *dest = Some((context_line(row)?, gap));
                }
            }
        }
        for row in &mut hits {
            if row.hit.relation.is_none() {
                row.hit.relation = row
                    .before
                    .as_ref()
                    .and_then(|(prior, _)| row.hit.relates(prior, false));
            }
        }
        Ok(hits)
    }
}

#[cfg(test)]
mod context_tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn export_range_uses_beijing_dates_and_excludes_context() -> Result<()> {
        let db = Archive::open(":memory:")?;
        db.0.execute_batch(r#"
          INSERT INTO progress VALUES('live','epoch','epoch:1',1,NULL);
          WITH RECURSIVE n(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i<=1003)
          INSERT INTO records SELECT 0,'messages',i,json_object('text_content','合成'||i,'org_name','示例',
           'create_time',CASE i WHEN 1 THEN '2026-12-31T15:59:59Z' WHEN 2 THEN '2027-01-01T16:00:00Z'
           WHEN 3 THEN '2027-01-01T15:59:59Z' ELSE '2026-12-31T16:00:00Z' END,
           'is_self',json('true')) FROM n;"#)?;
        let day = "2027-01-01";
        let all = db.communication_range(day, day, "示例", Origin::Mine, true)?;
        assert_eq!(all.len(), 1002);
        assert_eq!(all.first().unwrap().item.at, "2027-01-01 23:59:59");
        assert_eq!(all.last().unwrap().item.at, "2027-01-01 00:00:00");
        assert!(db
            .communication_range(day, day, "", Origin::Received, false)?
            .is_empty());
        assert_eq!(
            db.communication_range(day, day, "合成1004", Origin::All, false)?
                .len(),
            1
        );
        Ok(())
    }
    #[test]
    fn quote_crosses_status_and_gap_but_never_profile() -> Result<()> {
        let db = Archive::open(":memory:")?;
        db.0.execute_batch("INSERT INTO progress VALUES('live','test','cursor',5,NULL)")?;
        for (id, state, hour, profile, quote) in [
            (1, "ignored", 8, "p", ""),
            (2, "todo", 9, "p", ""),
            (3, "replied", 10, "p", ""),
            (4, "pending", 11, "p", "m1"),
            (5, "pending", 12, "other", "m1"),
        ] {
            let mut body = json!({"id":id,"status":state,"profile_id":profile,"org_name":"示例","conversation_id":"c"});
            db.0.execute(
                "INSERT INTO records VALUES(0,'cards',?,?)",
                [id.to_string(), body.to_string()],
            )?;
            body["card_id"] = json!(id);
            body["quote_message_id"] = json!(quote);
            body["text_content"] = json!(format!("原文{id}"));
            body["is_self"] = json!(id == 3);
            body["create_time"] = json!(format!("2026-12-23T{hour:02}:01:00+08:00"));
            db.0.execute(
                "INSERT INTO records VALUES(0,'messages',?,?)",
                [format!("m{id}"), body.to_string()],
            )?;
        }
        let hit = db.conversation_page("原文4", 1, 0)?.remove(0);
        assert_eq!(hit.quoted.unwrap().item.content, "原文1");
        assert_eq!(hit.before.unwrap().0.item.content, "原文3");
        let target = hit.hit.relation.unwrap();
        assert!(target.quoted && target.gap && target.state == "ignored");
        let foreign = db.conversation_page("原文5", 1, 0)?.remove(0);
        assert!(foreign.quoted.is_none() && foreign.before.is_none());
        let all = db.communication_range("2026-12-23", "2026-12-23", "", Origin::All, true)?;
        assert_eq!(all.len(), 5);
        assert_ne!(all[0].thread()?, all[1].thread()?);
        assert_eq!(all[1].thread()?, all[4].thread()?);
        assert_eq!(all[1].relation.as_ref().unwrap().card, Some(1));
        assert_eq!(all[2].relation.as_ref().unwrap().state, "todo");
        let one = db.communication_range("2026-12-23", "2026-12-23", "原文4", Origin::All, true)?;
        assert!(one[0].relation.is_none());
        Ok(())
    }
    #[test]
    fn task_ids_are_list_scoped_across_epochs() -> Result<()> {
        let db = Archive::open(":memory:")?;
        db.0.execute_batch(r#"INSERT INTO progress VALUES('live','live','c',1,NULL);
          INSERT INTO archive_epochs VALUES(2,'old');
          INSERT INTO records VALUES(2,'todos','1','{"google_tasklist_id":"L1","google_task_id":"id","sync_key":"card_A"}'),
             (0,'todos','2','{"google_tasklist_id":"L2","google_task_id":"id","sync_key":"card_A"}');"#)?;
        assert_eq!(db.history("todos")?.len(), 2);
        db.0.execute(
            "UPDATE records SET body=json_set(body,'$.google_tasklist_id','L1') WHERE stage=0",
            [],
        )?;
        assert_eq!(db.history("todos")?.len(), 1);
        Ok(())
    }
    #[test]
    fn self_echo_needs_a_verified_reply_link() -> Result<()> {
        let db = Archive::open(":memory:")?;
        db.0.execute_batch(r#"
        INSERT INTO progress VALUES('live','epoch','epoch:1',1,NULL);
        INSERT INTO records VALUES
        (0,'cards','1','{"org_name":"A","conversation_id":"c","profile_id":"p","status":"replied"}'),
        (0,'reply_logs','2','{"card_id":1,"target_type":"group","target_ref":"c","profile_id":"p","content":"同文","created_at":"2026-12-24T09:01:02+08:00","status":"sent","send_status":"SUCCESS"}'),
        (0,'messages','m','{"card_id":1,"org_name":"A","profile_id":"p","conversation_id":"c","text_content":"同文","is_self":true,"create_time":"2026-12-24T09:01:02+08:00","linked_reply_log_id":2}');"#)?;
        let echoes = || -> Result<usize> {
            let rows = db.communication_range("2026-12-24", "2026-12-24", "", Origin::All, true)?;
            assert_eq!(rows.len(), 2);
            Ok(rows.iter().filter(|r| r.confirmed_echo).count())
        };
        assert_eq!(echoes()?, 1);
        db.0.execute("UPDATE records SET body=json_remove(body,'$.linked_reply_log_id') WHERE kind='messages'",[])?;
        assert_eq!(echoes()?, 0);
        Ok(())
    }
    #[test]
    fn context_across_page_boundary() -> Result<()> {
        let db = Archive::open(":memory:")?;
        db.0.execute_batch("INSERT INTO progress VALUES('live','demo','cursor',2500,NULL);
            WITH RECURSIVE numbers(n) AS (VALUES(1) UNION ALL SELECT n+1 FROM numbers WHERE n<2500)
            INSERT INTO records SELECT 0,'messages',printf('%06d',n),
             json_object('create_time',strftime('%Y-%m-%dT%H:%M:%S+08:00','2026-12-23','+'||n||' minutes'),
              'conversation_id','chat','profile_id','p','org_name','school','text_content','line-'||n,
              'origin_kind','other_user','card_id',n) FROM numbers;")?;
        let start = std::time::Instant::now();
        let page = db.conversation_page("line-", 20, 1000)?;
        println!("synthetic 2500 messages, page 51: {:?}", start.elapsed());
        assert_eq!(page.len(), 20);
        assert_eq!(page[0].hit.item.content, "line-1500");
        assert_eq!(page[0].after.as_ref().unwrap().0.item.content, "line-1501");
        assert_eq!(
            page[19].before.as_ref().unwrap().0.item.content,
            "line-1480"
        );
        Ok(())
    }
    #[test]
    fn cross_card_context_without_reclassification() -> Result<()> {
        let db = Archive::open(":memory:")?;
        db.0.execute(
            "INSERT INTO progress VALUES('live','demo','cursor',12,NULL)",
            [],
        )?;
        for (id, state) in [(1, "ignored"), (2, "todo"), (3, "replied"), (4, "pending")] {
            let body = json!({"id":id,"status":state,"org_name":"示例学校","profile_id":"p","conversation_id":"c","conversation_title":"教研组"});
            db.0.execute(
                "INSERT INTO records VALUES(0,'cards',?1,?2)",
                params![id.to_string(), body.to_string()],
            )?;
        }
        for (key, id, time, org, profile, chat, origin) in [
            ("a", Some(1), "09:00:00", "示例学校", "p", "c", "other_user"),
            (
                "b",
                Some(2),
                "09:30:00",
                "示例学校",
                "p",
                "c",
                "self_direct",
            ),
            ("c", Some(3), "10:00:01", "示例学校", "p", "c", "other_user"),
            (
                "new",
                Some(4),
                "10:00:02",
                "示例学校",
                "p",
                "c",
                "self_refetched_card_unlinked",
            ),
            ("org", None, "09:29:58", "另一学校", "p", "c", "other_user"),
            (
                "other",
                None,
                "09:29:59",
                "示例学校",
                "other",
                "c",
                "other_user",
            ),
            (
                "unknown",
                None,
                "09:30:01",
                "示例学校",
                "",
                "c",
                "other_user",
            ),
            (
                "chat",
                None,
                "09:30:02",
                "示例学校",
                "p",
                "different",
                "other_user",
            ),
            (
                "conflict",
                Some(1),
                "09:30:03",
                "示例学校",
                "p",
                "different",
                "other_user",
            ),
        ] {
            let body = json!({"message_id":key,"card_id":id,"org_name":org,"profile_id":profile,"conversation_id":chat,
                "create_time":format!("2026-12-24T{time}+08:00"),"sender":"示例发件人","conversation_title":"教研组",
                "origin_kind":origin,"text_content":format!("原文/{key}")});
            db.0.execute(
                "INSERT INTO records VALUES(0,'messages',?1,?2)",
                params![key, body.to_string()],
            )?;
        }
        for (id, target) in [(1, "c"), (2, "unrelated")] {
            let body = json!({"card_id":3,"profile_id":"p","status":"sent","send_status":"SUCCESS","target_ref":target,
            "target_type":"group","created_at":"2026-12-24T10:01:01+08:00","content":format!("答复/{id}")});
            db.0.execute(
                "INSERT INTO records VALUES(0,'reply_logs',?1,?2)",
                params![id.to_string(), body.to_string()],
            )?;
        }
        let plain = db.recent_communications("", Origin::All, 50, 0)?;
        let hits = db.conversation_page("原文/b", 1, 0)?;
        assert_eq!(hits.len(), 1);
        let row = &hits[0];
        assert_eq!(row.hit.item.origin, "self_direct");
        assert_eq!(row.hit.item.card_status, "todo");
        let (before, long) = row.before.as_ref().unwrap();
        assert_eq!(before.item.content, "原文/a");
        assert_eq!(before.item.card_status, "ignored");
        assert!(!long);
        let (after, long) = row.after.as_ref().unwrap();
        assert_eq!(after.item.content, "原文/c");
        assert_eq!(after.item.card_status, "replied");
        assert!(*long);
        assert!(db.conversation_page("原文/b", 1, 1)?.is_empty());
        for q in ["原文/unknown", "原文/conflict", "答复/2"] {
            let h = db.conversation_page(q, 1, 0)?.remove(0);
            assert!(!h.reliable && h.before.is_none() && h.after.is_none());
        }
        let isolated = db.conversation_page("原文/conflict", 1, 0)?.remove(0);
        assert_eq!(isolated.hit.item.card_status, "");
        assert_eq!(isolated.hit.card, Some(1));
        let sent = db.conversation_page("答复/1", 1, 0)?.remove(0);
        assert_eq!(
            sent.before.unwrap().0.item.origin,
            "self_refetched_card_unlinked"
        );
        let paged = db.conversation_page("", 3, 2)?;
        assert_eq!(
            paged.iter().map(|h| &h.hit.item.key).collect::<Vec<_>>(),
            plain[2..5].iter().map(|h| &h.key).collect::<Vec<_>>()
        );
        assert_eq!(
            db.recent_communications("原文/b", Origin::Mine, 5, 0)?[0].content,
            "原文/b"
        );
        Ok(())
    }
}

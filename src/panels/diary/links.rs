//! Link deliveries only after a unique, structured business marker agrees
//! with both stable Google identifiers. Titles and user-entered notes never bind.
use super::*;
use std::collections::{BTreeMap, HashMap, HashSet};
type Pair = (String, String);

#[derive(Debug)]
pub(super) struct Task {
    pair: Pair,
    kind: String,
    pub reference: String,
    delivery: bool,
}
impl Task {
    pub(super) fn new(list: String, id: String, kind: &str, delivery: bool) -> Result<Self> {
        ensure!(
            !list.trim().is_empty() && !id.trim().is_empty(),
            "缺少任务标识"
        );
        Ok(Self {
            reference: format!(
                "T{}",
                shanhe_archive::diary_reference(&["task", &list, &id])?
            ),
            pair: (list, id),
            kind: kind.to_string(),
            delivery,
        })
    }
}

pub(super) fn verified(journal: &Connection, tasks: Option<&Connection>) -> Result<HashSet<Pair>> {
    let mut out = HashSet::new();
    let Some(tasks) = tasks else { return Ok(out) };
    if !tasks.query_row(
        "SELECT EXISTS(SELECT 1 FROM pragma_table_info('identity_map') WHERE name='task_link')",
        [],
        |r| r.get::<_, bool>(0),
    )? {
        return Ok(out);
    }
    let mut candidates: HashMap<Pair, Vec<(String, Option<i64>, Option<i64>)>> = HashMap::new();
    let mut counts = HashMap::new();
    let mut q = journal.prepare(
        "SELECT json_extract(body,'$.google_tasklist_id'),json_extract(body,'$.google_task_id'),
        json_extract(body,'$.sync_key'),json_extract(body,'$.card_id'),json_extract(body,'$.id')
        FROM diary_records WHERE kind='todos' AND json_extract(body,'$.sync_status')='synced'",
    )?;
    let mut rows = q.query([])?;
    while let Some(r) = rows.next()? {
        let (Ok(list), Ok(id)) = (r.get::<_, String>(0), r.get::<_, String>(1)) else {
            continue;
        };
        if list.trim().is_empty() || id.trim().is_empty() {
            continue;
        }
        let marker = r.get::<_, String>(2).unwrap_or_default();
        *counts.entry(marker.clone()).or_insert(0usize) += 1;
        candidates
            .entry((list, id))
            .or_default()
            .push((marker, r.get(3).ok(), r.get(4).ok()));
    }
    let mut markers = HashMap::new();
    let mut q=tasks.prepare("SELECT list,remote,task_link FROM identity_map WHERE task_link IS NOT NULL AND remote IS NOT NULL")?;
    let mut rows = q.query([])?;
    while let Some(r) = rows.next()? {
        let key = (r.get::<_, String>(0)?, r.get::<_, String>(1)?);
        let Ok((marker, card, todo)) =
            serde_json::from_str::<(String, Option<i64>, Option<i64>)>(&r.get::<_, String>(2)?)
        else {
            continue;
        };
        if marker.trim().is_empty() || counts.get(&marker) != Some(&1) {
            continue;
        }
        let bucket = markers.entry(marker.clone()).or_insert_with(Vec::new);
        bucket.push((key, card, todo));
    }
    for (marker, targets) in markers {
        let [(key, card, todo)] = targets.as_slice() else {
            continue;
        };
        let Some(rows) = candidates.get(key) else {
            continue;
        };
        let [(sync, c, t)] = rows.as_slice() else {
            continue;
        };
        if sync == &marker && (card.is_none() || card == c) && (todo.is_none() || todo == t) {
            out.insert(key.clone());
        }
    }
    Ok(out)
}

// One evidence item per task per Beijing day. Show the event chain, not a
// second completed outcome for the delivery or for other revisions.
pub(super) fn daily(events: Vec<Event>) -> Vec<Event> {
    let mut out = vec![];
    let mut grouped: BTreeMap<(String, Pair), Vec<Event>> = BTreeMap::new();
    for mut e in events {
        if let Some(t) = &e.task {
            grouped
                .entry((e.at[..10].to_owned(), t.pair.clone()))
                .or_default()
                .push(e);
        } else {
            if e.who.starts_with("Google Tasks") && e.who.ends_with("关联待核实") {
                e.text.insert_str(0, "仅投递 · 关联待核实，不计完成 · ");
            }
            out.push(e);
        }
    }
    for (_, mut group) in grouped {
        // Same-second local changes have monotonically increasing sequence
        // numbers. The UI key encodes their reverse for newest-first display.
        group.sort_by(|a, b| {
            a.at.cmp(&b.at)
                .then_with(|| {
                    b.task
                        .as_ref()
                        .unwrap()
                        .delivery
                        .cmp(&a.task.as_ref().unwrap().delivery)
                })
                .then_with(|| b.key.cmp(&a.key))
        });
        let mut history = vec![];
        let mut state = None;
        let mut details = vec![];
        for e in &group {
            let t = e.task.as_ref().unwrap();
            let kind = t.kind.as_str();
            if matches!(kind, "完成" | "恢复未完成" | "删除" | "恢复已删除任务") {
                state = Some(kind.to_string());
            }
            let observed = if e.who.ends_with(" · 本机观察时间") {
                "（观察）"
            } else if kind == "首次发现" {
                "（更新）"
            } else {
                ""
            };
            let time = e.at.get(11..19).unwrap_or("时间未知");
            history.push(format!("{time} {kind}{observed}"));
            if details.last() != Some(&e.text) {
                details.push(e.text.clone());
            }
        }
        let mut last = group.pop().unwrap();
        let task = last.task.as_ref().unwrap();
        last.who = format!("Google Tasks · {}", state.as_deref().unwrap_or(&task.kind));
        last.text = format!(
            "任务 {} · {} · {}",
            task.reference,
            history.join(" → "),
            details.join(" / ")
        );
        out.push(last);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reliable_markers_only_and_one_material_per_task_day() -> Result<()> {
        let a = Connection::open_in_memory()?;
        a.execute_batch(r#"
        CREATE TABLE diary_records(epoch,key,kind,body);
        INSERT INTO diary_records VALUES('ep','1','todos','{"id":10,"card_id":1,"title":"同名","google_tasklist_id":"L","google_task_id":"t","sync_status":"synced","sync_key":"card_1","last_attempt_at":"2026-12-24T01:00:00Z"}');
        "#)?;
        let t = Connection::open_in_memory()?;
        t.execute_batch(
            r#"
        CREATE TABLE catalog(list,title);
        CREATE TABLE tasks(list,id,done,deleted);
        CREATE TABLE baseline(list,available,mark);
        CREATE TABLE identity_map(list,remote,task_link);
        CREATE TABLE task_events(seq,at,kind,title,detail,source_at,list,id);
        INSERT INTO baseline VALUES('L',1,'ok');
        INSERT INTO tasks VALUES('L','t',1,0);
        INSERT INTO identity_map VALUES('L','t','["card_1",1,10]');
        INSERT INTO task_events VALUES
         (1,'2026-12-24 09:05:00','完成','同名','','time','L','t'),
         (2,'2026-12-24 09:05:00','恢复未完成','同名','','time','L','t'),
         (3,'2026-12-24 09:06:00','完成','同名','','time','L','t'),
         (4,'2026-12-24 09:06:00','完成','同名','','time','M','t'),
         (5,'2026-12-25 00:01:00','编辑','改名','','time','L','t');
        "#,
        )?;
        let read = || -> Result<Vec<Event>> {
            let mut events = deliveries(&a, Some(&t), "")?;
            events.extend(task_events(&t, "", "2026-12-24", "2026-12-25", None)?);
            Ok(events)
        };
        let rows = read()?;
        assert_eq!(rows.len(), 6);
        let first = &rows[0];
        assert!(first.who.contains("已投递") && first.who.contains("当前已完成"));
        let reference = first.task.as_ref().unwrap().reference.clone();
        assert!(rows.iter().filter(|e| e.who.contains(&reference)).count() == 5);
        let material = daily(rows);
        assert_eq!(material.len(), 3);
        let group = material.iter().find(|e| e.text.contains("已投递")).unwrap();
        assert!(group
            .text
            .contains("09:00:00 已投递 → 09:05:00 完成 → 09:05:00 恢复未完成 → 09:06:00 完成"));
        assert_eq!(group.who, "Google Tasks · 完成");
        assert!(!group.text.contains("card_1"));
        for marker in [
            r#"["other",1,10]"#,
            r#"["card_1",2,10]"#,
            r#"["card_1",1,11]"#,
            "null",
        ] {
            t.execute("UPDATE identity_map SET task_link=?", [marker])?;
            let rows = read()?;
            assert!(rows[0].who.contains("关联待核实") && !rows[0].who.contains("当前已完成"));
            assert_eq!(daily(rows).len(), 4);
        }
        t.execute_batch(
            r#"UPDATE identity_map SET task_link='["card_1",1,10]';
            INSERT INTO identity_map VALUES('M','t','["card_1",1,10]');"#,
        )?;
        assert!(verified(&a, Some(&t))?.is_empty());
        t.execute("DELETE FROM identity_map WHERE list='M'", [])?;
        a.execute(
            "INSERT INTO diary_records SELECT epoch,'2',kind,body FROM diary_records",
            [],
        )?;
        assert!(verified(&a, Some(&t))?.is_empty());
        Ok(())
    }
}

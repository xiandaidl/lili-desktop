//! Preview builds only. Never load fixtures into a persistent user database.
/// Fixed demo date follows the fixture. No Google credentials or outbound calls.
pub struct TaskPreview(rusqlite::Connection);
pub const LISTS: [&str; 2] = ["工作默认清单", "个人事务"];
pub struct Task {
    pub id: i64,
    pub title: String,
    pub notes: String,
    pub list: usize,
    pub done: bool,
    pub due: String,
    pub status: String,
}
impl TaskPreview {
    pub fn new() -> anyhow::Result<Self> {
        let db = rusqlite::Connection::open_in_memory()?;
        db.execute_batch("CREATE TABLE tasks(id INTEGER PRIMARY KEY AUTOINCREMENT, title TEXT NOT NULL, notes TEXT NOT NULL, list_no INTEGER NOT NULL, done INTEGER DEFAULT 0, due TEXT);
        CREATE TABLE clock(today TEXT NOT NULL);")?;
        let fixture = include_str!("../tests/fixtures/tasks-preview.json");
        db.execute(
            "INSERT INTO clock SELECT substr(json_extract(?1,'$.synced_at'),1,10)",
            [fixture],
        )?;
        db.execute(
            "INSERT INTO tasks(title,notes,list_no,done,due)
            SELECT json_extract(i.value,'$.title'),coalesce(json_extract(i.value,'$.notes'),''),
             CAST(l.key AS INTEGER),json_extract(i.value,'$.task_status')='completed',
             substr(json_extract(i.value,'$.due_at'),1,10)
             FROM json_each(?1,'$.items') i JOIN json_each(?1,'$.lists') l
             ON json_extract(l.value,'$.tasklist_id')=json_extract(i.value,'$.tasklist_id')
             WHERE json_extract(i.value,'$.is_deleted')=0",
            [fixture],
        )?;
        Ok(Self(db))
    }
    pub fn save(
        &self,
        id: Option<i64>,
        title: &str,
        notes: &str,
        list: usize,
        due: &str,
    ) -> anyhow::Result<i64> {
        let title = title.trim();
        let due = due.trim();
        anyhow::ensure!(
            !title.is_empty() && !title.contains(['\n', '\r']),
            "请填写单行任务标题"
        );
        anyhow::ensure!(list < LISTS.len(), "请选择清单");
        if !due.is_empty() {
            let valid: bool = self.0.query_row(
                "SELECT coalesce(length(?1)=10 AND date(?1,'+0 days')=?1 AND ?1>='0001-01-01',0)",
                [due],
                |r| r.get(0),
            )?;
            anyhow::ensure!(valid, "请填写有效日期，例如 2026-12-24，或留空");
        }
        let params = rusqlite::params![title, notes, list as i64, due, id];
        if let Some(key) = id {
            anyhow::ensure!(
                self.0.execute(
                    "UPDATE tasks SET title=?1,notes=?2,list_no=?3,due=nullif(?4,'') WHERE id=?5",
                    params
                )? == 1,
                "任务不存在"
            );
            Ok(key)
        } else {
            self.0.execute(
                "INSERT INTO tasks(title,notes,list_no,due,id) VALUES(?1,?2,?3,nullif(?4,''),?5)",
                params,
            )?;
            Ok(self.0.last_insert_rowid())
        }
    }
    pub fn done(&self, id: i64, value: bool) -> anyhow::Result<()> {
        anyhow::ensure!(
            self.0.execute(
                "UPDATE tasks SET done=?2 WHERE id=?1",
                rusqlite::params![id, value]
            )? == 1,
            "任务不存在"
        );
        Ok(())
    }
    pub fn delete(&self, id: i64) -> anyhow::Result<()> {
        anyhow::ensure!(
            self.0.execute("DELETE FROM tasks WHERE id=?1", [id])? == 1,
            "任务不存在"
        );
        Ok(())
    }
    pub fn view(&self, mask: u8, filter: usize, q: &str) -> anyhow::Result<(usize, Vec<Task>)> {
        let total = self.0.query_row(
            "SELECT count(*) FROM tasks WHERE NOT done AND ((1<<list_no)&?)!=0",
            [mask],
            |r| r.get(0),
        )?;
        let mut stmt=self.0.prepare("SELECT id,title,notes,list_no,done,coalesce(due,''),
            CASE WHEN done THEN '已完成' WHEN due<today THEN '已逾期' WHEN due=today THEN '今天' ELSE '待办' END
            FROM tasks,clock WHERE ((1<<list_no)&?1)!=0 AND instr(lower(title||char(10)||notes),lower(?3))>0
            AND CASE ?2 WHEN 0 THEN NOT done WHEN 1 THEN NOT done AND due<today
            WHEN 2 THEN NOT done AND due=today WHEN 3 THEN NOT done AND due>today AND due<=date(today,'+7 days')
            WHEN 4 THEN NOT done AND due IS NULL WHEN 5 THEN done ELSE 0 END
            ORDER BY due IS NULL,due,title,id")?;
        let rows = stmt
            .query_map(rusqlite::params![mask, filter as i64, q], |r| {
                Ok(Task {
                    id: r.get(0)?,
                    title: r.get(1)?,
                    notes: r.get(2)?,
                    list: r.get(3)?,
                    done: r.get(4)?,
                    due: r.get(5)?,
                    status: r.get(6)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok((total, rows))
    }
}
#[test]
fn tasks_same_titles_dates_and_counts() -> anyhow::Result<()> {
    let t = TaskPreview::new()?;
    for due in [
        "2026-02-29",
        "2026-11-31",
        "2026-01-00",
        "2026-1-01",
        "2026-13-12",
    ] {
        assert!(t.save(None, "示例", "", 0, due).is_err());
    }
    assert!(t.save(None, " ", "", 0, "").is_err());
    let a = t.save(None, "同名", "第一项", 0, "2026-12-22")?;
    let b = t.save(None, "同名", "第二项", 1, "2026-12-23")?;
    assert_eq!(t.view(3, 0, "")?.1[0].id, a);
    assert_eq!(t.view(3, 1, "")?.1.len(), 1);
    assert_eq!(t.view(3, 2, "第二")?.1[0].id, b);
    assert_eq!(t.view(1, 5, "不存在")?.0, 3);
    t.done(a, true)?;
    t.done(a, true)?;
    assert_eq!(t.view(3, 5, "同名")?.0, 4);
    t.save(Some(a), "修改", "", 1, "2028-02-29")?;
    assert_eq!(t.view(2, 5, "修改")?.1[0].id, a);
    t.done(a, false)?;
    t.save(Some(a), "修改", "", 1, "2026-12-30")?;
    assert_eq!(t.view(2, 3, "修改")?.1.len(), 1);
    t.save(Some(a), "修改", "", 1, "2026-12-31")?;
    assert!(t.view(2, 3, "修改")?.1.is_empty());
    t.delete(a)?;
    assert!(t.done(a, false).is_err());
    assert_eq!(t.view(3, 0, "同名")?.1[0].id, b);
    assert_eq!(t.view(0, 0, "")?.0, 0);
    Ok(())
}
#[cfg(test)]
fn journal() -> anyhow::Result<crate::Archive> {
    let mut db = crate::Archive::open(":memory:")?;
    let first: serde_json::Value =
        serde_json::from_str(include_str!("../tests/p1-v1.1/01_snapshot_page1.json"))?;
    db.p1_snapshot(None, &first)?;
    db.p1_snapshot(
        first["next_cursor"].as_str(),
        &serde_json::from_str(include_str!("../tests/p1-v1.1/02_snapshot_page2.json"))?,
    )?;
    for raw in [
        include_str!("../tests/p1-v1.1/03_delta_baseline_seq11_14.json"),
        include_str!("../tests/p1-v1.1/04a_delta_extended_page1_seq15_18.json"),
        include_str!("../tests/p1-v1.1/04b_delta_extended_page2_seq19_22.json"),
        include_str!("../tests/p1-v1.1/05_delta_empty_page.json"),
    ] {
        db.p1_delta(&serde_json::from_str(raw)?)?;
    }
    Ok(db)
}

/// Single demo source for both the island inbox and searchable timeline.
pub fn wire_journal() -> anyhow::Result<(crate::Archive, String)> {
    let mut db = crate::Archive::open(":memory:")?;
    let first: serde_json::Value =
        serde_json::from_str(include_str!("../tests/wire-v1.1/01_snapshot_page1.json"))?;
    db.p1_snapshot(None, &first)?;
    db.p1_snapshot(
        first["next_cursor"].as_str(),
        &serde_json::from_str(include_str!("../tests/wire-v1.1/02_snapshot_page2.json"))?,
    )?;
    let mut stamp = String::new();
    for raw in [
        include_str!("../tests/wire-v1.1/03_delta_page1.json"),
        include_str!("../tests/wire-v1.1/04_delta_page2.json"),
        include_str!("../tests/wire-v1.1/05_delta_page3_empty.json"),
    ] {
        let page: serde_json::Value = serde_json::from_str(raw)?;
        db.p1_delta(&page)?;
        stamp = page["server_time"].as_str().unwrap_or_default().to_owned();
    }
    Ok((db, stamp))
}

#[test]
fn journal_keeps_ignored_rows_and_distinguishes_reply_targets() -> anyhow::Result<()> {
    let db = journal()?;
    let rows = db.timeline("", "", 50, 0)?;
    assert_eq!(rows.len(), 10);
    assert!(rows.iter().all(|r| r.card_status == "ignored"));
    assert_eq!(
        rows.iter()
            .filter(|r| r.origin == "reply_sent" && r.person == "陈晨")
            .count(),
        2
    );
    assert!(db
        .timeline("", "示例教务组群", 50, 0)?
        .iter()
        .any(|r| r.origin == "reply_failed"));
    assert!(rows
        .iter()
        .any(|r| r.origin == "self_refetched_card_unlinked"));
    Ok(())
}

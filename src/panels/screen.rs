use rusqlite::{Connection, OpenFlags};
use std::{path::Path, time::Duration};

// Keep the count and titles in one read snapshot, even during background sync.
// Match Store::total and Store::view(0, "", ...), without reading note bodies.
pub(super) fn read(path: &Path, expected: Option<usize>) -> Option<(usize, Vec<String>)> {
    let expected = expected?;
    let mut db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY).ok()?;
    db.busy_timeout(Duration::from_millis(100)).ok()?;
    let tx = db.transaction().ok()?;
    let total: usize = tx
        .query_row(
            "SELECT count(*) FROM projected WHERE active AND selected AND NOT done AND NOT deleted
             HAVING EXISTS (SELECT 1 FROM catalog WHERE active)
             AND NOT EXISTS (SELECT 1 FROM catalog LEFT JOIN baseline USING(list)
                 WHERE active AND selected AND (mark IS NULL OR NOT available))",
            [],
            |r| r.get(0),
        )
        .ok()?;
    if total != expected {
        return None;
    }
    let mut stmt = tx
        .prepare(
            "SELECT title FROM projected WHERE active AND selected AND NOT done AND NOT deleted
             ORDER BY due='',due,title,k LIMIT 3",
        )
        .ok()?;
    let titles = stmt
        .query_map([], |r| r.get::<_, String>(0))
        .ok()?
        .collect::<rusqlite::Result<Vec<_>>>()
        .ok()?;
    Some((total, titles))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::panels::Panels;
    use shanhe_archive::tasks::Store;
    use std::{fs, time::SystemTime};

    #[test]
    fn task_screen_projection_and_cache() -> anyhow::Result<()> {
        let dir = std::env::temp_dir().join(format!(
            "shanhe-screen-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(SystemTime::UNIX_EPOCH)?
                .as_nanos()
        ));
        fs::create_dir(&dir)?;
        let path = dir.join("fixture.sqlite");
        let mut panels = Panels::default();
        assert_eq!(panels.task_screen(), None);
        assert_eq!(read(&path, Some(0)), None);
        assert!(!path.exists());
        let mut db = Store::preview(&path)?;
        let lists = db.lists()?;
        db.select(None, true)?;
        let rows = db.view(0, "", "2026-12-23")?;
        for (i, row) in rows.iter().enumerate() {
            db.change(row, i == 0)?;
        }
        assert_eq!(read(&path, db.total()?), Some((0, vec![])));
        for (i, title) in ["D", "B", "C", "A"].into_iter().enumerate() {
            db.save(None, &lists[i % 2].id, title, "备注不可见", "")?;
        }
        assert!(db.view(0, "unmatched-999", "2026-12-23")?.is_empty());
        panels.screen_cache = read(&path, db.total()?);
        let expected = Some((4, vec!["A".into(), "B".into(), "C".into()]));
        assert_eq!(panels.task_screen(), expected);
        db.select(Some(&lists[0].id), false)?;
        assert_eq!(
            read(&path, db.total()?),
            Some((2, vec!["A".into(), "B".into()]))
        );
        assert_eq!(read(&path, Some(4)), None);
        assert_eq!(read(&path, None), None);
        let conn = Connection::open(&path)?;
        conn.execute("UPDATE baseline SET available=0", [])?;
        assert_eq!(read(&path, Some(2)), None);
        drop(conn);
        drop(db);
        fs::remove_file(&path)?;
        fs::remove_dir(dir)?;
        assert_eq!(panels.task_screen(), expected);
        Ok(())
    }
}

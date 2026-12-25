use super::{isolation, Profile, Status};
use rusqlite::{Connection, OpenFlags};

// Run only on the journal worker after the final delta. No message, title or
// draft leaves SQLite. A missing baseline or incomplete rebuild is unknown.
pub(super) fn read(profile: &Profile, status: Status) -> Option<usize> {
    if status != Status::Updated
        || !profile.production
        || profile.origin != isolation::PROD
        || profile.path.file_name() != Some(isolation::PROD_ARCHIVE_FILE.as_ref())
    {
        return None;
    }
    let db = Connection::open_with_flags(&profile.path, OpenFlags::SQLITE_OPEN_READ_ONLY).ok()?;
    db.query_row(
        "SELECT count(*) FILTER (WHERE json_extract(body,'$.status')='pending'
            AND NOT coalesce(json_extract(body,'$.is_deleted'),0)
            AND NOT coalesce(json_extract(body,'$.deleted'),0)
            AND json_extract(body,'$.deleted_at') IS NULL)
         FROM records WHERE stage=0 AND kind='cards' AND body IS NOT NULL
         HAVING EXISTS (SELECT 1 FROM sandbox WHERE k=1 AND client=?1 AND origin=?2)
            AND EXISTS (SELECT 1 FROM progress WHERE slot='live' AND snapshot IS NULL
                  AND length(epoch)>0 AND length(cursor)>0 AND seq>=0)
            AND NOT EXISTS (SELECT 1 FROM progress WHERE slot='stage')
            AND count(*)=count(*) FILTER (WHERE json_type(body,'$.id')='integer'
                  AND json_extract(body,'$.id')>=0
                  AND CAST(json_extract(body,'$.id') AS TEXT)=key
                  AND json_type(body,'$.status')='text'
                  AND length(trim(json_extract(body,'$.status')))>0)",
        (&profile.id, &profile.origin),
        |row| row.get(0),
    )
    .ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::isolation::Area;
    use shanhe_archive::Archive;

    #[test]
    fn pending_cards_live_only() -> anyhow::Result<()> {
        let root = std::env::temp_dir().join(format!(
            "shanhe-card-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)?
                .as_nanos()
        ));
        std::fs::create_dir(&root)?;
        let mut profile = Profile::readonly(&root, Area::Archive)?;
        drop(Archive::open(&profile.path)?);
        let db = Connection::open(&profile.path)?;
        assert_eq!(read(&profile, Status::Updated), None);
        db.execute_batch(
            r#"
            INSERT INTO progress VALUES('live','fixture','cursor',3,NULL);
            INSERT INTO records VALUES
              (1,'cards','1','{"id":1,"status":"pending"}'),
              (2,'cards','2','{"id":2,"status":"pending"}'),
              (0,'cards','3','{"id":3,"status":"ignored"}'),
              (0,'cards','4','{"id":4,"status":"pending","is_deleted":true}'),
              (0,'todos','5','{"id":5,"status":"pending"}');
        "#,
        )?;
        assert_eq!(read(&profile, Status::Updated), Some(0));
        db.execute_batch(
            r#"INSERT INTO records VALUES(0,'cards','6','{"id":6,"status":"pending"}')"#,
        )?;
        assert_eq!(read(&profile, Status::Updated), Some(1));
        for status in [
            Status::More,
            Status::Paused,
            Status::Unavailable,
            Status::Auth,
            Status::Invalid,
        ] {
            assert_eq!(read(&profile, status), None);
        }
        profile.production = false;
        assert_eq!(read(&profile, Status::Updated), None);
        profile.production = true;
        db.execute_batch("INSERT INTO progress VALUES('stage','fixture','partial',4,'rebuild')")?;
        assert_eq!(read(&profile, Status::Updated), None);
        db.execute_batch(
            "DELETE FROM progress WHERE slot='stage'; UPDATE records SET body='{}' WHERE key='6'",
        )?;
        assert_eq!(read(&profile, Status::Updated), None);
        drop(db);
        drop(profile);
        std::fs::remove_dir_all(root)?;
        Ok(())
    }
}

//! Retire the previous generation only in the transaction publishing the final page.
use super::{Archive, V};
use anyhow::{ensure, Result};
use rusqlite::{params, Connection, Transaction};

pub(super) fn check_new_epoch(db: &Connection, epoch: &str) -> Result<()> {
    let retired: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM archive_epochs WHERE epoch=?)",
        [epoch],
        |r| r.get(0),
    )?;
    ensure!(!retired, "cannot reactivate a retired epoch");
    Ok(())
}

pub(super) fn archive_current(tx: &Transaction<'_>, epoch: &str) -> Result<()> {
    tx.execute("INSERT INTO archive_epochs(slot,epoch) SELECT coalesce(max(slot),1)+1,? FROM archive_epochs", [epoch])?;
    tx.execute(
        "UPDATE reply_identity SET stage=(SELECT slot FROM archive_epochs WHERE epoch=?) WHERE stage=0",
        [epoch],
    )?;
    tx.execute(
        "UPDATE records SET stage=(SELECT slot FROM archive_epochs WHERE epoch=?) WHERE stage=0",
        [epoch],
    )?;
    Ok(())
}

impl Archive {
    /// Cross-epoch logical records for review. get/all stay scoped to the active epoch.
    pub fn history(&self, kind: &str) -> Result<Vec<(String, V)>> {
        let mut stmt = self
            .0
            .prepare("SELECT epoch,body FROM diary_records WHERE kind=? ORDER BY stage,key")?;
        let rows = stmt.query_map(params![kind], |r| Ok((r.get(0)?, r.get::<_, String>(1)?)))?;
        rows.map(|row| {
            let (epoch, body) = row?;
            Ok((epoch, serde_json::from_str(&body)?))
        })
        .collect()
    }
}

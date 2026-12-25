//! P1 v1.1 page validation. Earlier offline fixtures omit the redundant sequence fields.
use super::{array, num, text, Archive, V};
use anyhow::{ensure, Result};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Recovery {
    RestartSnapshot,
    ReconcileEpoch,
    StopForAuthorization,
    WaitForRetryAfter,
    Inspect,
}
pub fn recovery(status: u16, code: &str) -> Recovery {
    use Recovery::*;
    match (status, code) {
        (410, "SNAPSHOT_EXPIRED" | "CURSOR_EXPIRED") => RestartSnapshot,
        (410, "EPOCH_CHANGED" | "CURSOR_AHEAD") => ReconcileEpoch,
        (401 | 403, _) => StopForAuthorization,
        (429, _) => WaitForRetryAfter,
        _ => Inspect,
    }
}

fn cursor(epoch: &str, seq: i64) -> String {
    format!("{epoch}:{seq}")
}
impl Archive {
    /// References in committed P1 messages, independent of attachment binaries and display names.
    pub fn p1_attachment_refs(&self) -> Result<std::collections::BTreeSet<(String, String)>> {
        let mut query=self.0.prepare(
            "SELECT DISTINCT json_extract(f.value,'$.source_type'),json_extract(f.value,'$.source_ref')
             FROM records r JOIN json_each(r.body,'$.attachment_refs') f
             WHERE r.stage=0 AND r.kind='messages'")?;
        let rows = query.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }
    pub fn p1_snapshot(&mut self, after: Option<&str>, page: &V) -> Result<()> {
        self.p1_store(after, page, None)
    }
    /// Require the original HTTP 410 to start an explicitly requested rebuild.
    /// A same-epoch CURSOR_AHEAD is insufficient evidence that numeric IDs are safe to reuse.
    pub fn p1_rebuild(
        &mut self,
        status: u16,
        error: &V,
        after: Option<&str>,
        page: &V,
    ) -> Result<()> {
        ensure!(
            status == 410
                && error["api_version"] == "1"
                && error["error"]["code"] == "EPOCH_CHANGED"
                && error["rebuild_required"] == true
                && text(error, "current_epoch_id")? == text(page, "epoch_id")?,
            "expected matching epoch change"
        );
        self.p1_store(after, page, Some(text(error, "cursor_epoch_id")?))
    }
    /// Only a previous verified cross-epoch first page can produce this staged state.
    /// A mandatory cursor prevents starting a new rebuild without the 410 after restart.
    pub fn p1_resume_rebuild(&mut self, after: &str, page: &V) -> Result<()> {
        let live = self
            .committed()?
            .ok_or_else(|| anyhow::anyhow!("missing old archive"))?;
        // store_snapshot checks both epochs, snapshot ID, boundary and cursor in its transaction.
        self.p1_store(Some(after), page, Some(&live.epoch))
    }
    fn p1_store(&mut self, after: Option<&str>, page: &V, old: Option<&str>) -> Result<()> {
        let epoch = text(page, "epoch_id")?;
        let seq = num(page, "snapshot_seq")?;
        if page["has_more"] == false {
            ensure!(
                text(page, "resume_delta_cursor")? == cursor(epoch, seq),
                "invalid snapshot boundary"
            );
            num(&page["snapshot_counts"], "audit_logs")?;
        }
        self.store_snapshot(after, page, old)
    }
    pub fn p1_delta(&mut self, page: &V) -> Result<()> {
        let state = self
            .committed()?
            .ok_or_else(|| anyhow::anyhow!("snapshot required"))?;
        let epoch = text(page, "epoch_id")?;
        ensure!(
            epoch == state.epoch && text(page, "after_cursor")? == cursor(epoch, state.seq),
            "wrong epoch or start sequence"
        );
        if page.get("after_seq").is_some() {
            ensure!(num(page, "after_seq")? == state.seq, "wrong after_seq");
        }
        let mut seq = state.seq;
        for e in array(page, "events")? {
            seq = num(e, "seq")?;
            let p = &e["payload"];
            if matches!(text(e, "event_type")?, "audit.recorded" | "system.baseline") {
                ensure!(p["card_patch"].is_null(), "unexpected non-card patch");
                continue;
            }
            ensure!(
                e["event_type"] != "system.epoch_rotated",
                "epoch reconciliation required"
            );
            let patch = &p["card_patch"];
            ensure!(
                num(patch, "id")? == num(e, "card_id")? && num(patch, "change_seq")? == seq,
                "missing or conflicting card patch"
            );
            if e["event_type"] == "card.upserted" && p.get("card").is_some() {
                for (key, value) in patch.as_object().unwrap() {
                    ensure!(p["card"].get(key) == Some(value), "card and patch disagree");
                }
            }
            if e["event_type"] == "message.created" {
                num(patch, "message_count")?;
                text(patch, "last_message_at")?;
            }
        }
        ensure!(
            text(page, "next_cursor")? == cursor(epoch, seq),
            "cursor does not match last event"
        );
        if page.get("next_seq").is_some() {
            ensure!(num(page, "next_seq")? == seq, "wrong next_seq");
        }
        if page.get("server_max_seq").is_some() {
            let max = num(page, "server_max_seq")?;
            ensure!(
                seq <= max && page["has_more"] == (seq < max),
                "inconsistent delta boundary"
            );
        }
        self.delta(page)
    }
}

//! Explicit request/response boundary. The preview supplies a local fixture
//! transport; this module never chooses a host, reads credentials or opens a socket.
use super::*;
use serde_json::json;
pub type Reply = Result<(u64, V)>;
impl Store {
    /// Wake the worker only for eligible operations. Conflicts require user input.
    pub fn next_dispatch(&self) -> Result<Option<i64>> {
        Ok(self.db.query_row(
            "SELECT min(p.retry_at) FROM pending p JOIN identity_map m USING(k)
            JOIN catalog c USING(list) WHERE p.state IN ('unknown','review')
            OR (c.active AND p.state IN ('queued','retry'))",
            [],
            |r| r.get(0),
        )?)
    }
    pub fn pull_catalog(&mut self, fetch: &mut impl FnMut(&V) -> Reply) -> Result<()> {
        let result = (|| -> Result<()> {
            let mut pages = Vec::new();
            let mut seen = HashSet::new();
            let mut query = json!({"page_size":100});
            loop {
                let req =
                    json!({"method":"GET","path":"/api/v1/tasks/lists","body":null,"query":query});
                let (status, p) = fetch(&req)?;
                if status != 200 {
                    anyhow::bail!("{:?}", self.read_error(&req, status, &p)?)
                }
                let more = p["has_more"].as_bool().context("missing has_more")?;
                let next = p["next_page_token"].clone();
                pages.push((query.clone(), p));
                if !more {
                    break;
                }
                ensure!(
                    next.as_str().is_some_and(|v| !v.is_empty()) && seen.insert(next.clone()),
                    "invalid catalog cursor"
                );
                query["page_token"] = next;
            }
            self.catalog(&pages)
        })();
        if result.is_err() {
            self.db.execute("UPDATE baseline SET available=0", [])?;
        }
        result
    }
    pub fn pull_list(
        &mut self,
        list: &str,
        full: bool,
        fetch: &mut impl FnMut(&V) -> Reply,
    ) -> Result<()> {
        let result = (|| -> Result<()> {
            let mut q = json!({"page_size":100,"tasklist_id":list,"show_completed":true,"show_deleted":true,"show_hidden":true,"show_assigned":false});
            if !full {
                if let Some(mark) = self.watermark(list)? {
                    q["updated_min"] = json!(mark);
                }
            }
            let mut round = wire::Round::default();
            loop {
                let req = json!({"method":"GET","path":"/api/v1/tasks","body":null,"query":q});
                let (status, p) = fetch(&req)?;
                if status != 200 {
                    anyhow::bail!("{:?}", self.read_error(&req, status, &p)?)
                }
                match self.page(round, &q, &p)? {
                    Some(staged) => {
                        round = staged;
                        q["page_token"] = p["next_page_token"].clone();
                    }
                    None => return Ok(()),
                }
            }
        })();
        if result.is_err() {
            wire::unavailable(&self.db, list)?;
        }
        result
    }
    /// Send at most one queued operation. If I/O fails, the next claim will
    /// first reconcile the original operation ID, including after a restart.
    pub fn push_one(&mut self, now: i64, send: &mut impl FnMut(&V) -> Reply) -> Result<bool> {
        let Some(d) = self.claim(now)? else {
            return Ok(false);
        };
        let (status, body) = send(&d.request)?;
        self.receive(&d, status, &body, now)?;
        Ok(true)
    }
}

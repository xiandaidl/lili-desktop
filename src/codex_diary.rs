//! Index by default. The optional activity view uses a local subset of structured events.
mod events;
pub(crate) use events::{enabled, set_enabled};
use rusqlite::{Connection, OpenFlags};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    time::Duration,
};

#[derive(Debug, Clone)]
pub struct Entry {
    pub id: String,
    pub at: String,
    pub project: String,
    pub title: String,
    pub kind: String,
    pub text: String,
}

type Result<T> = std::result::Result<T, String>;
const RULES: &str = "codex-diary-projects.json";
const NO_INDEX: &str = "Codex 会话索引暂不可用";
const BAD_RULES: &str = "项目范围读取失败，Codex 记录已暂停";
const ELIGIBLE:&str="source IN ('vscode','cli') AND thread_source IN ('user','voice_chat') AND archived=0 AND agent_path IS NULL AND attached_thread_parent_id IS NULL AND trim(cwd)<>''";
#[derive(Default, Clone, Debug, PartialEq)]
pub(crate) struct Scope {
    pub paused: bool,
    pub excluded: BTreeSet<String>,
}
fn key(s: &str) -> String {
    let s = s.replace('/', "\\");
    s.strip_prefix(r"\\?\")
        .unwrap_or(&s)
        .trim_end_matches('\\')
        .to_lowercase()
}
fn project(cwd: &str) -> String {
    let clean = cwd.trim_end_matches(['\\', '/']);
    clean
        .rsplit(['\\', '/'])
        .next()
        .filter(|n| !n.is_empty())
        .unwrap_or("未命名项目")
        .chars()
        .filter(|x| !x.is_control())
        .take(80)
        .collect()
}
impl Scope {
    pub fn read(root: &Path) -> Result<Self> {
        let data = match std::fs::read(root.join(RULES)) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Self::default()),
            Ok(v) if v.len() <= 1024 * 1024 => v,
            _ => return Err(BAD_RULES.into()),
        };
        let (paused, excluded): (bool, Vec<String>) =
            serde_json::from_slice(&data).map_err(|_| BAD_RULES)?;
        if excluded.iter().any(|s| key(s).is_empty()) {
            return Err(BAD_RULES.into());
        }
        Ok(Self {
            paused,
            excluded: excluded.iter().map(|x| key(x)).collect(),
        })
    }
    pub fn save(&self, root: &Path) -> Result<()> {
        let data = serde_json::to_string(&(self.paused, &self.excluded)).map_err(|_| BAD_RULES)?;
        if data.len() > 1024 * 1024 {
            return Err("项目过多，设置未保存".into());
        }
        crate::settings::replace(root, RULES, &data).map_err(|_| "项目范围保存失败".to_owned())?;
        events::clear();
        Ok(())
    }
    fn excludes(&self, cwd: &str) -> bool {
        let k = key(cwd);
        self.paused
            || k.is_empty()
            || self.excluded.contains(&k)
            || k.match_indices('\\')
                .any(|(i, _)| self.excluded.contains(&k[..i]))
    }
}
pub fn excluded_by_parent(scope: &Scope, k: &str) -> bool {
    k.match_indices('\\')
        .any(|(i, _)| scope.excluded.contains(&k[..i]))
}
fn open() -> Result<Connection> {
    if !crate::PRODUCTION || cfg!(test) {
        return Err(NO_INDEX.into());
    }
    let dir = std::env::var_os("CODEX_HOME")
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("USERPROFILE").map(|p| PathBuf::from(p).join(".codex")))
        .ok_or(NO_INDEX)?;
    if !dir.is_absolute() || dir.to_string_lossy().starts_with(r"\\") {
        return Err(NO_INDEX.into());
    }
    let db = Connection::open_with_flags(
        dir.join("state_5.sqlite"),
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(|_| NO_INDEX)?;
    db.busy_timeout(Duration::from_millis(50))
        .map_err(|_| NO_INDEX)?;
    db.execute_batch("PRAGMA query_only=ON; PRAGMA trusted_schema=OFF;")
        .map_err(|_| NO_INDEX)?;
    Ok(db)
}
pub fn projects() -> Result<BTreeMap<String, String>> {
    let db = open()?;
    let mut st = db
        .prepare(&format!(
            "SELECT DISTINCT cwd FROM threads WHERE {ELIGIBLE} ORDER BY cwd"
        ))
        .map_err(|_| NO_INDEX)?;
    let mut out = BTreeMap::new();
    for item in st
        .query_map([], |r| r.get::<_, String>(0))
        .map_err(|_| NO_INDEX)?
    {
        let cwd = item.map_err(|_| NO_INDEX)?;
        out.insert(key(&cwd), cwd);
    }
    Ok(out)
}
fn clean_name(name: &str) -> String {
    let lower = name.to_lowercase();
    if name.trim().is_empty()
        || name.chars().any(char::is_control)
        || [
            "token",
            "secret",
            "密码",
            "密钥",
            "令牌",
            "sk-",
            "bearer ",
            "http:",
            "https:",
            "@",
            "-----begin",
            "password",
        ]
        .iter()
        .any(|s| lower.contains(s))
    {
        return "Codex 会话".to_owned();
    }
    name.trim().chars().take(90).collect()
}
fn query(db: &Connection, scope: &Scope, limit: usize) -> rusqlite::Result<Vec<Entry>> {
    indexed(db, scope, None, limit.min(1000))
}
// Bound the range before pagination. Keep a single SQLite read snapshot and
// advance over excluded projects as well as admitted rows, including ties.
fn indexed(
    db: &Connection,
    scope: &Scope,
    dates: Option<(&str, &str)>,
    limit: usize,
) -> rusqlite::Result<Vec<Entry>> {
    if scope.paused || limit == 0 {
        return Ok(Vec::new());
    }
    const PAGE: i64 = 256;
    let (from, through) = dates.unwrap_or(("1970-01-01", "9999-12-31"));
    let snapshot = db.unchecked_transaction()?;
    // Name only. The title fallback can be the first user message, so omit it.
    let mut st = snapshot.prepare(&format!(
        "SELECT id,cwd,coalesce(name,''),datetime(updated_at,'unixepoch','+8 hours'),updated_at
           FROM threads WHERE {ELIGIBLE} AND updated_at>0
            AND updated_at>=unixepoch(?1,'-8 hours')
            AND (updated_at,id)<(?2,?3)
           ORDER BY updated_at DESC,id DESC LIMIT ?4"
    ))?;
    let mut before: i64 =
        snapshot.query_row("SELECT unixepoch(?1,'-8 hours')+86400", [through], |r| {
            r.get(0)
        })?;
    let mut cursor = String::new();
    let mut out = vec![];
    loop {
        let mut rows = st.query(rusqlite::params![from, before, cursor, PAGE])?;
        let mut seen = 0;
        while let Some(row) = rows.next()? {
            seen += 1;
            before = row.get(4)?;
            cursor = row.get(0)?;
            let cwd: String = row.get(1)?;
            if scope.excludes(&cwd) {
                continue;
            }
            let Some(at) = row.get::<_, Option<String>>(3)? else {
                continue;
            };
            out.push(Entry {
                id: format!("codex:{cursor}"),
                at,
                project: project(&cwd),
                title: clean_name(&row.get::<_, String>(2)?),
                kind: "会话活动".into(),
                text: "最近更新 · 仅记录会话索引，未判断工作进度".into(),
            });
            if out.len() >= limit {
                return Ok(out);
            }
        }
        if seen < PAGE {
            return Ok(out);
        }
    }
}
pub fn recent(limit: usize) -> Result<Vec<Entry>> {
    if !crate::PRODUCTION || cfg!(test) {
        return Ok(Vec::new());
    }
    let root = crate::settings::root().map_err(|_| BAD_RULES)?;
    let scope = Scope::read(&root)?;
    if scope.paused {
        return Err("Codex 记录已暂停，可在设置中心调整".into());
    }
    let db = open()?;
    if enabled(&root) {
        return events::read(&db, &scope, None, limit);
    }
    query(&db, &scope, limit).map_err(|_| NO_INDEX.into())
}

pub fn range(from: &str, through: &str) -> Result<Vec<Entry>> {
    let root = crate::settings::root().map_err(|_| BAD_RULES)?;
    let scope = Scope::read(&root)?;
    if scope.paused {
        return Err("已暂停 Codex 日记".into());
    }
    let db = open()?;
    if enabled(&root) {
        return events::read(&db, &scope, Some((from, through)), usize::MAX);
    }
    indexed(&db, &scope, Some((from, through)), usize::MAX).map_err(|_| NO_INDEX.into())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn beijing_index_pages_keep_ties_and_old_windows() -> rusqlite::Result<()> {
        let db = Connection::open_in_memory()?;
        db.execute_batch(
            "CREATE TABLE threads(id TEXT PRIMARY KEY, cwd TEXT DEFAULT 'D:/Work',
             name TEXT,updated_at INTEGER,source TEXT DEFAULT 'vscode',
             thread_source TEXT DEFAULT 'user',archived INTEGER DEFAULT 0,
             agent_path TEXT,attached_thread_parent_id TEXT);
          INSERT INTO threads(id,updated_at) VALUES('older',57599),('next',144000);
          WITH RECURSIVE n(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i<999)
            INSERT INTO threads(id,updated_at) SELECT printf('x%04d',i),57600 FROM n;",
        )?;
        let mut scope = Scope::default();
        scope.excluded.insert(key("D:/Hidden"));
        let day = |date: &str| indexed(&db, &scope, Some((date, date)), usize::MAX);
        assert_eq!(day("1970-01-02")?.len(), 999);
        db.execute(
            "INSERT INTO threads(id,updated_at) VALUES('last',143999)",
            [],
        )?;
        assert_eq!(day("1970-01-02")?.len(), 1000);
        db.execute_batch("INSERT INTO threads(id,updated_at) VALUES('same',57600);
          WITH RECURSIVE n(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i<300)
            INSERT INTO threads(id,cwd,updated_at) SELECT printf('z%04d',i),'D:/Hidden/Sub',143999 FROM n;")?;
        let entries = day("1970-01-02")?;
        assert_eq!(entries.len(), 1001);
        assert_eq!(
            entries.iter().map(|e| &e.id).collect::<BTreeSet<_>>().len(),
            1001
        );
        assert_eq!(entries[0].at, "1970-01-02 23:59:59");
        assert_eq!(entries[1000].at, "1970-01-02 00:00:00");
        assert_eq!(day("1970-01-01")?[0].id, "codex:older");
        assert_eq!(day("1970-01-03")?[0].id, "codex:next");
        assert_eq!(query(&db, &scope, 2000)?.len(), 1000);
        Ok(())
    }
    #[test]
    fn only_user_index_and_local_day() -> rusqlite::Result<()> {
        let db = Connection::open_in_memory()?;
        db.execute_batch("CREATE TABLE threads(id text, cwd text, name text, updated_at integer,source text DEFAULT 'vscode',thread_source text,archived integer DEFAULT 0,agent_path text,attached_thread_parent_id text);
         INSERT INTO threads(id,cwd,name,updated_at,thread_source) VALUES
         ('1','D:/Work/Team','教案',57601,'user'), ('2','D:/Work/Team/sub','草稿',57602,'user'),
         ('3','D:/Work/Team2','password=private',57600,'voice_chat'),('4','D:/Other','工作日报',57609,'automation'),
         ('5','D:/Other','review',57610,'guardian_review'),('6','D:/Other','child',57611,'agent_created_thread'),
         ('7','D:/Other',null,57000,'user');")?;
        let mut s = Scope::default();
        let entries = query(&db, &s, 100)?;
        assert_eq!(entries.len(), 4);
        assert_eq!(entries[1].title, "教案");
        assert_eq!(entries[1].kind, "会话活动");
        assert!(entries[1].text.contains("索引"));
        assert_eq!(entries[1].project, "Team");
        assert_eq!(entries[3].title, "Codex 会话");
        s.excluded.insert(key(r"\\?\d:\WORK\team\"));
        let scoped = query(&db, &s, 1)?;
        assert_eq!(scoped[0].id, "codex:3");
        assert_eq!(scoped[0].at, "1970-01-02 00:00:00");
        assert_eq!(scoped[0].title, "Codex 会话");
        s.paused = true;
        assert!(query(&db, &s, 4)?.is_empty());
        assert!(recent(5).unwrap().is_empty());
        assert!(projects().is_err());
        Ok(())
    }
}

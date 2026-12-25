CREATE TABLE IF NOT EXISTS catalog(
 list TEXT PRIMARY KEY, title TEXT NOT NULL, position INTEGER NOT NULL,
 selected INTEGER NOT NULL DEFAULT 1, active INTEGER NOT NULL DEFAULT 1,
 preferred INTEGER NOT NULL DEFAULT 0
);
CREATE TABLE IF NOT EXISTS identity_map(
 k INTEGER PRIMARY KEY AUTOINCREMENT, list TEXT NOT NULL REFERENCES catalog(list),
 remote TEXT, task_link TEXT, manual_reviews TEXT, UNIQUE(list,remote)
);
-- Store the desired final state. Only an unsent intent may be replaced.
CREATE TABLE IF NOT EXISTS pending(
 k INTEGER PRIMARY KEY REFERENCES identity_map(k), op TEXT UNIQUE NOT NULL,
 title TEXT NOT NULL, notes TEXT NOT NULL, due TEXT NOT NULL, done INTEGER NOT NULL,
 deleted INTEGER NOT NULL, base TEXT NOT NULL, state TEXT NOT NULL,
 packet TEXT, reason TEXT NOT NULL DEFAULT '', retry_at INTEGER NOT NULL DEFAULT 0
);
-- Keep the requested fields for queue review, independent of what the
-- dashboard can display after a rejection or a missing operation lookup.
CREATE VIEW IF NOT EXISTS task_intent AS
 SELECT m.k,m.list,m.remote,c.title AS list_name,c.selected,c.active,
 coalesce(p.title,t.title) AS title,coalesce(p.notes,t.user_notes) AS notes,
 coalesce(p.due,t.due,'') AS due,coalesce(p.done,t.done) AS done,
 coalesce(p.deleted,t.deleted,1) AS deleted,coalesce(t.etag,'') AS etag,
 coalesce(p.state,'') AS state,coalesce(p.op,'') AS op,coalesce(p.reason,'') AS reason
 FROM identity_map m JOIN catalog c ON m.list=c.list
 LEFT JOIN tasks t ON t.list=m.list AND t.id=m.remote
 LEFT JOIN pending p ON p.k=m.k
 WHERE p.k IS NOT NULL OR t.id IS NOT NULL;

CREATE VIEW IF NOT EXISTS projected AS
 SELECT * FROM task_intent WHERE state NOT IN ('conflict','failed','review')
 UNION ALL
 SELECT i.k,i.list,i.remote,i.list_name,i.selected,i.active,
        t.title,t.user_notes,coalesce(t.due,''),t.done,t.deleted,t.etag,i.state,i.op,i.reason
 FROM task_intent i JOIN tasks t ON t.list=i.list AND t.id=i.remote
 WHERE i.state IN ('conflict','failed','review');

-- Additive upgrade. Existing task rows are comparison state, never events.
-- No raw notes, system markers or queued request bodies in the diary.
CREATE TABLE IF NOT EXISTS task_events(
 seq INTEGER PRIMARY KEY,
 list TEXT NOT NULL, id TEXT NOT NULL, revision TEXT NOT NULL, kind TEXT NOT NULL,
 title TEXT NOT NULL, detail TEXT NOT NULL, source_at TEXT, observed_at TEXT NOT NULL,
 at TEXT NOT NULL, UNIQUE(list,id,revision,kind)
);
CREATE INDEX IF NOT EXISTS task_events_date ON task_events(at DESC,seq DESC);

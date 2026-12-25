-- records.stage = 0 live, 1 uncommitted, >=2 retired in increasing order.
CREATE TABLE IF NOT EXISTS archive_epochs (
    slot INTEGER PRIMARY KEY CHECK(slot >= 2),
    epoch TEXT NOT NULL UNIQUE
);

-- Secondary indexes are limited to the kinds that have stable cross-epoch keys.
CREATE INDEX IF NOT EXISTS history_messages ON records(key,stage) WHERE kind='messages';
CREATE INDEX IF NOT EXISTS history_tasks ON records(json_extract(body,'$.google_task_id'),stage)
    WHERE kind='todos';
CREATE INDEX IF NOT EXISTS history_replies ON records(json_extract(body,'$.open_task_id'),stage)
    WHERE kind='reply_logs' AND json_extract(body,'$.status')='sent';

-- Derived, never written into the original wire JSON. Stage 1 stays invisible.
CREATE TABLE IF NOT EXISTS reply_identity (
    stage INTEGER NOT NULL CHECK(stage<>1),
    key TEXT NOT NULL,
    attempt TEXT NOT NULL,
    PRIMARY KEY(stage,key),
    UNIQUE(attempt,stage)
) WITHOUT ROWID;

-- Keep original versions for inspection. Only shadow a retired copy when the
-- same stable identity is found in the live archive or a more recent generation.
CREATE VIEW IF NOT EXISTS diary_records AS
SELECT r.stage, p.epoch, r.kind, r.key, r.body
FROM records r JOIN progress p ON p.slot='live' WHERE r.stage=0
UNION ALL
SELECT r.stage, a.epoch, r.kind, r.key, r.body
FROM archive_epochs a JOIN records r ON r.stage=a.slot
WHERE NOT coalesce((
    (r.kind='messages' AND EXISTS (
        SELECT 1 FROM records n WHERE n.kind='messages' AND n.key=r.key
        AND (n.stage=0 OR n.stage>r.stage)))
 OR (r.kind='todos' AND length(trim(json_extract(r.body,'$.google_task_id')))>0 AND EXISTS (
        SELECT 1 FROM records n WHERE n.kind='todos'
        AND json_extract(n.body,'$.google_task_id')=json_extract(r.body,'$.google_task_id')
        AND length(trim(json_extract(r.body,'$.google_tasklist_id')))>0
        AND json_extract(n.body,'$.google_tasklist_id')=json_extract(r.body,'$.google_tasklist_id')
        AND json_extract(n.body,'$.sync_key') IS json_extract(r.body,'$.sync_key')
        AND (n.stage=0 OR n.stage>r.stage)))
 OR (r.kind='reply_logs' AND EXISTS (
        SELECT 1 FROM reply_identity i JOIN reply_identity n ON n.attempt=i.attempt
        WHERE i.stage=r.stage AND i.key=r.key AND (n.stage=0 OR n.stage>r.stage)))
 -- Only unidentifiable old sent records can fall back to the old task anchor.
 OR (r.kind='reply_logs' AND json_extract(r.body,'$.status')='sent'
        AND length(trim(json_extract(r.body,'$.open_task_id')))>0 AND EXISTS (
        SELECT 1 FROM records n WHERE n.kind='reply_logs' AND json_extract(n.body,'$.status')='sent'
        AND json_extract(n.body,'$.open_task_id')=json_extract(r.body,'$.open_task_id')
        AND (NOT EXISTS (SELECT 1 FROM reply_identity WHERE stage=r.stage AND key=r.key)
             OR NOT EXISTS (SELECT 1 FROM reply_identity WHERE stage=n.stage AND key=n.key))
        AND (n.stage=0 OR n.stage>r.stage)))
),0);

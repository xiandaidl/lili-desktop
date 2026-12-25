//! Bounded catch-up. No transaction is held across external source or generator calls.
use super::*;
use std::{collections::BTreeMap, os::windows::fs::OpenOptionsExt};
type Days = BTreeMap<String, Vec<Row>>;
type Reader<'a> = dyn Fn(&str, &str) -> Result<Days, String> + 'a;
type Generator<'a> = dyn Fn(&str, &Path, &Path) -> Result<(), String> + 'a;
const MAX_CALLS: usize = 3;
const WINDOW: i64 = 92;

pub fn catch_up(
    root: &Path,
    start: &str,
    semesters: &[(String, String)],
    rows: impl Fn(&str, &str) -> Result<Days, String>,
    generate: impl Fn(&str, &Path, &Path) -> Result<(), String>,
) -> Result<String, String> {
    (|| -> Result<String> {
        let now: String = Connection::open_in_memory()?.query_row(
            "SELECT strftime('%Y-%m-%d %H:%M','now','+8 hours')",
            [],
            |r| r.get(0),
        )?;
        run(root, start, semesters, &rows, &generate, &now)
    })()
    .map_err(|e| e.to_string())
}

fn shift(db: &Connection, day: &str, modifier: &str) -> Result<String> {
    db.query_row("SELECT date(?1,?2)", [day, modifier], |r| r.get(0))
        .context("日期超出范围")
}
fn terms(db: &Connection, semesters: &[(String, String)]) -> Result<Vec<Period>> {
    let mut out = vec![];
    for (a, b) in semesters {
        let end = Period::new(db, "day", b, "")?.end;
        out.push(Period::new(db, "semester", a, &end)?);
    }
    out.sort_by(|a, b| a.start.cmp(&b.start));
    ensure!(
        out.windows(2).all(|w| w[0].end <= w[1].start),
        "学期日期重叠，请先核实学期范围"
    );
    Ok(out)
}

// A period is attached to its last day, so all child evidence has been visited
// before that period. An incomplete first week, month, term or year is not sent.
pub(super) fn due(
    db: &Connection,
    start: &str,
    day: &str,
    terms: &[Period],
    now: &str,
) -> Result<Vec<Period>> {
    let d = Period::new(db, "day", day, "")?;
    let end = d.end.clone();
    let mut jobs = vec![];
    let ready = |date: &str, clock: &str| format!("{date} {clock}").as_str() <= now;
    if ready(&end, "08:00") {
        jobs.push(d);
    }
    let monday: bool = db.query_row("SELECT strftime('%w',?1)='1'", [&end], |r| r.get(0))?;
    if monday && ready(&end, "08:30") {
        let a = shift(db, &end, "-7 days")?;
        if a.as_str() >= start {
            jobs.push(Period::new(db, "week", &a, &end)?);
        }
    }
    if end.ends_with("-01") && ready(&end, "09:00") {
        let a = shift(db, &end, "-1 month")?;
        if a.as_str() >= start {
            jobs.push(Period::new(db, "month", &a, &end)?);
        }
    }
    if ready(&end, "09:30") {
        for term in terms
            .iter()
            .filter(|t| t.end == end && t.start.as_str() >= start)
        {
            jobs.push(Period::new(db, "semester", &term.start, &end)?);
        }
    }
    if end.ends_with("-01-01") && ready(&shift(db, &end, "+1 day")?, "10:00") {
        let a = shift(db, &end, "-1 year")?;
        if a.as_str() >= start {
            jobs.push(Period::new(db, "year", &a, &end)?);
        }
    }
    Ok(jobs)
}
fn snapshot(db: &Connection, rows: &Reader<'_>, from: &str, end: &str) -> Result<Days> {
    let through = shift(db, end, "-1 day")?;
    let data = rows(from, &through).map_err(anyhow::Error::msg)?;
    let mut cursor = from.to_owned();
    for key in data.keys() {
        ensure!(
            *key == cursor && key.as_str() < end,
            "{cursor} 日记来源未就绪，未当作空日"
        );
        cursor = shift(db, key, "+1 day")?;
    }
    ensure!(cursor == end, "{cursor} 日记来源未就绪，未当作空日");
    Ok(data)
}
enum Work {
    Unchanged,
    Empty,
    Protected,
    Oversize,
    Generate(Run),
}

// A gap is not an empty report. Keep it across scan windows and restarts so a
// later roll-up cannot silently fall back to an obsolete successful revision.
fn missing(db: &Connection, p: &Period, terms: &[Period]) -> Result<bool> {
    if p.kind == "day" {
        return Ok(false);
    }
    let mut stmt = db.prepare("SELECT period,kind FROM report_gaps WHERE a>=?1 AND b<=?2")?;
    let mut rows = stmt.query([&p.start, &p.end])?;
    while let Some(row) = rows.next()? {
        let kind: String = row.get(1)?;
        let relevant = match kind.as_str() {
            "day" => true,
            "week" => matches!(p.kind.as_str(), "month" | "semester" | "year"),
            "month" => matches!(p.kind.as_str(), "semester" | "year"),
            "semester" if p.kind == "year" => {
                let key: String = row.get(0)?;
                terms.iter().any(|t| t.key == key)
            }
            _ => false,
        };
        if relevant {
            return Ok(true);
        }
    }
    Ok(false)
}

fn update_gap(db: &Connection, p: &Period, reason: Option<&str>) -> Result<()> {
    if let Some(reason) = reason {
        db.execute(
            "INSERT INTO report_gaps(period,kind,a,b,reason) VALUES(?1,?2,?3,?4,?5)
            ON CONFLICT(period) DO UPDATE SET reason=excluded.reason WHERE reason<>excluded.reason",
            params![p.key, p.kind, p.start, p.end, reason],
        )?;
    } else {
        db.execute("DELETE FROM report_gaps WHERE period=?1", [&p.key])?;
    }
    Ok(())
}

fn prepare_job(
    db: &mut Connection,
    base: &Path,
    p: &Period,
    day_rows: &[Row],
    terms: &[Period],
) -> Result<Work> {
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let old = latest(&tx, &p.key)?;
    if let Some(r) = &old {
        if r.report.is_some() {
            // A changed archive may be a manual edit. Don't change the current
            // revision or silently copy that text into another model request.
            if checked_report(base, r).is_err() {
                return Ok(Work::Protected);
            }
        } else if r.entries > 0 {
            let ours: bool = tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM automatic WHERE id=?1)",
                [&r.id],
                |r| r.get(0),
            )?;
            if !ours {
                return Ok(Work::Protected);
            }
        }
    }
    let mut m = if p.kind == "day" {
        material::daily(&p.start, day_rows)?
    } else {
        period::scheduled(&tx, base, p, terms)?
    };
    if let Some(r) = &old {
        if r.scope == m.scope && r.digest == sha(&m.body)? && (r.report.is_some() || r.entries == 0)
        {
            return Ok(Work::Unchanged);
        }
    }
    if p.kind == "day" {
        m.coverage["mode"] = json!("scheduled-local-snapshot");
        m.coverage["complete"] = json!(true);
    }
    // A failed or interrupted generator never owns the next output directory.
    publish(&tx, base, p, old, m, true)?;
    let r = latest(&tx, &p.key)?.context("未能登记总结任务")?;
    tx.execute("INSERT INTO automatic(id) VALUES(?1)", [&r.id])?;
    tx.commit()?;
    Ok(if r.entries == 0 {
        Work::Empty
    } else {
        Work::Generate(r)
    })
}

fn recheck(
    db: &Connection,
    base: &Path,
    p: &Period,
    run: &Run,
    rows: &Reader<'_>,
    terms: &[Period],
) -> Result<PathBuf> {
    let mut fresh = snapshot(db, rows, &p.start, &p.end)?;
    ensure!(
        latest(db, &p.key)?.is_some_and(|r| r.id == run.id && r.report.is_none()),
        "本期已有新版本，自动任务已停止"
    );
    let m = if p.kind == "day" {
        material::daily(&p.start, &fresh.remove(&p.start).context("缺少当日日记")?)?
    } else {
        for (day, records) in fresh {
            let d = Period::new(db, "day", &day, "")?;
            let r = latest(db, &d.key)?.context("下级日报缺失")?;
            let current = material::daily(&day, &records)?;
            ensure!(
                r.scope == current.scope
                    && r.digest == sha(&current.body)?
                    && (r.entries == 0 || r.report.is_some()),
                "{day} 的日记或授权发生变化，等待重新核对"
            );
        }
        period::scheduled(db, base, p, terms)?
    };
    ensure!(
        run.scope == m.scope && run.digest == sha(&m.body)?,
        "材料或授权发生变化，本轮已停止"
    );
    let input = verify(base, run)?;
    ensure!(
        fs::read_dir(&input)?.count() == 3,
        "本次输入目录含其他文件，自动任务已停止"
    );
    Ok(input)
}

fn generate_one(
    db: &mut Connection,
    base: &Path,
    p: &Period,
    r: &Run,
    rows: &Reader<'_>,
    generate: &Generator<'_>,
    terms: &[Period],
) -> Result<()> {
    let outputs = base.join("output");
    normal(&outputs, true)?;
    let output = outputs.join(&r.id);
    normal(&output, true)?;
    ensure!(
        fs::read_dir(&output)?.next().is_none(),
        "已有手工输出，未覆盖"
    );
    let input = recheck(db, base, p, r, rows, terms)?;
    generate(&p.kind, &input, &output).map_err(anyhow::Error::msg)?;
    recheck(db, base, p, r, rows, terms)?;
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    ensure!(
        latest(&tx, &p.key)?.is_some_and(|next| next.id == r.id && next.report.is_none()),
        "总结任务已变更，不导入旧结果"
    );
    accept(&tx, base, p, r)?;
    tx.commit()?;
    Ok(())
}

pub(super) fn run(
    root: &Path,
    start: &str,
    semesters: &[(String, String)],
    rows: &Reader<'_>,
    generate: &Generator<'_>,
    now: &str,
) -> Result<String> {
    normal(root, true)?;
    let base = directory(root, "summary")?;
    let lock = base.join("catch-up.lock");
    if lock.try_exists()? {
        normal(&lock, false)?;
    }
    let _guard = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .share_mode(0)
        .open(lock)
        .context("另一轮总结仍在运行或任务锁不可用")?;
    let mut db = open_index(&base)?;
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS report_gaps(period TEXT PRIMARY KEY,kind TEXT NOT NULL,
             a TEXT NOT NULL,b TEXT NOT NULL,reason TEXT NOT NULL);
        CREATE TABLE IF NOT EXISTS automatic(id TEXT PRIMARY KEY);
        CREATE TABLE IF NOT EXISTS catchup(k INTEGER PRIMARY KEY,enabled TEXT,cursor TEXT);",
    )?;
    Period::new(&db, "day", start, "")?;
    let terms = terms(&db, semesters)?;
    let today = &now[..10];
    let end = if &now[11..] >= "08:00" {
        today.to_owned()
    } else {
        shift(&db, today, "-1 day")?
    };
    if end.as_str() <= start {
        return Ok("尚无到期的总结任务。".into());
    }
    let first = db
        .query_row(
            "SELECT cursor FROM catchup WHERE k=1 AND enabled=?1",
            [start],
            |r| r.get::<_, String>(0),
        )
        .optional()?
        .filter(|s| s.as_str() >= start && s < &end && period::date_shape(s))
        .unwrap_or_else(|| start.into());
    let until = shift(&db, &first, &format!("+{WINDOW} days"))?.min(end.clone());
    let data = snapshot(&db, rows, &first, &until)?;
    let (mut calls, mut empty, mut protected) = (0usize, 0usize, 0usize);
    let mut next = if until < end {
        until.clone()
    } else {
        start.to_owned()
    };
    let mut pending = until < end;
    let mut incomplete = 0;
    'calendar: for (day, items) in data {
        for p in due(&db, start, &day, &terms, now)? {
            if missing(&db, &p, &terms)? {
                incomplete += 1;
                continue;
            }
            let work = match prepare_job(&mut db, &base, &p, &items, &terms) {
                Err(e) if e.is::<MaterialLimit>() => Work::Oversize,
                other => other?,
            };
            match work {
                Work::Unchanged => {}
                Work::Empty => empty += 1,
                Work::Oversize => {
                    update_gap(&db, &p, Some("超限"))?;
                    continue;
                }
                Work::Protected => {
                    protected += 1;
                    update_gap(&db, &p, Some("待核对"))?;
                    continue;
                }
                Work::Generate(run) => {
                    if let Err(e) = temporary::attempt(&mut db, &base, &run.id, |db| {
                        generate_one(db, &base, &p, &run, rows, generate, &terms)
                    }) {
                        db.execute("DELETE FROM catchup WHERE k=1", [])?;
                        return Err(e);
                    }
                    calls += 1;
                }
            }
            update_gap(&db, &p, None)?;
            if calls >= MAX_CALLS {
                next = day.clone();
                pending = true;
                break 'calendar;
            }
        }
    }
    db.execute(
        "INSERT OR REPLACE INTO catchup(k,enabled,cursor) VALUES(1,?1,?2)",
        params![start, next],
    )?;
    if calls > 0 || !base.join("history.md").try_exists()? {
        rebuild_history(root).map_err(anyhow::Error::msg)?;
    }
    let tail = if pending {
        "下轮继续核对。"
    } else {
        "本轮核对完成。"
    };
    let mut warnings = vec![];
    let mut gaps = db
        .prepare("SELECT a,reason,kind,period FROM report_gaps WHERE a>=?1 AND b<=?2 ORDER BY a")?;
    let mut q = gaps.query([start, end.as_str()])?;
    while let Some(row) = q.next()? {
        let (day, reason, kind, key): (String, String, String, String) =
            (row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?);
        if kind == "semester" && !terms.iter().any(|t| t.key == key) {
            continue;
        }
        let label = match kind.as_str() {
            "day" => "日报",
            "week" => "周报",
            "month" => "月报",
            "semester" => "学期总结",
            _ => "年报",
        };
        warnings.push(format!("{day} {label}{reason}"));
    }
    let warning = if warnings.is_empty() {
        String::new()
    } else {
        format!(
            "{}，共 {} 个缺项，关联汇总暂缓（本轮 {incomplete} 份）。",
            warnings[0],
            warnings.len()
        )
    };
    Ok(format!("{warning}已生成 {calls} 份，空材料跳过 {empty} 份，保护手工稿或待核对文件 {protected} 份。{tail}"))
}

use super::*;

pub(super) struct Period {
    pub kind: String,
    pub start: String,
    pub end: String,
    pub key: String,
    pub title: String,
    pub legacy_title: Option<String>,
}
pub(super) fn date_shape(s: &str) -> bool {
    s.len() == 10
        && s.bytes().enumerate().all(|(i, b)| {
            if i == 4 || i == 7 {
                b == b'-'
            } else {
                b.is_ascii_digit()
            }
        })
}
impl Period {
    pub fn new(db: &Connection, kind: &str, start: &str, end: &str) -> Result<Self> {
        ensure!(
            date_shape(start)
                && (if kind == "day" {
                    end.is_empty()
                } else {
                    date_shape(end)
                }),
            "日期应为 YYYY-MM-DD"
        );
        let (name, offset) = match kind {
            "day" => ("日报", "+1 day"),
            "week" => ("周报", "+7 days"),
            "month" => ("月报", "+1 month"),
            "range" => ("工作总结", "+0 days"),
            // Keep confirmed subsets out of the scheduler's complete-coverage ledger.
            "mday" => ("日报", "+1 day"),
            "mweek" => ("周报", "+7 days"),
            "mmonth" => ("月报", "+1 month"),
            "semester" => ("学期总结", "+0 days"),
            "year" => ("年度总结", "+1 year"),
            _ => anyhow::bail!("不支持该周期"),
        };
        let (next, weekday, valid): (String, String, bool) = db.query_row(
            "SELECT coalesce(date(?1,?3),''),coalesce(strftime('%w',?1),''),
            coalesce(date(?1,'+0 days')=?1 AND (?2='' OR (date(?2,'+0 days')=?2 AND
                julianday(?2)-julianday(?1) BETWEEN 1 AND 366)),0)",
            params![start, end, offset],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )?;
        ensure!(valid && !next.is_empty(), "日期不存在或周期超出范围");
        let end = if kind == "day" { &next } else { end };
        ensure!(
            (match kind {
                "semester" | "range" => true,
                "mweek" | "mmonth" => end <= next.as_str(),
                _ => next == end,
            }) && match kind {
                "week" | "mweek" => weekday == "1",
                "month" | "mmonth" => start.ends_with("-01"),
                "year" => start.ends_with("-01-01"),
                _ => true,
            },
            "周从周一开始，月份和年份从首日开始，结束日期为下一周期首日"
        );
        let title = if kind == "day" {
            format!("{start} 工作日报")
        } else {
            let last: String = db.query_row("SELECT date(?1,'-1 day')", [end], |r| r.get(0))?;
            if kind == "range" && last == start {
                format!("{start} 工作总结")
            } else {
                format!("{start} 至 {last} {name}")
            }
        };
        let legacy_title = matches!(kind, "week" | "month" | "year").then(|| title.clone());
        let title = match kind {
            "mday" => format!("{start} 工作日报"),
            "week" | "mweek" => {
                // ISO week-year is that of Thursday, even across New Year.
                let (year, ordinal): (String, u32) = db.query_row(
                    "SELECT strftime('%Y',?1,'+3 days'),CAST(strftime('%j',?1,'+3 days') AS INTEGER)",
                    [start], |r| Ok((r.get(0)?,r.get(1)?)))?;
                format!("{year}年第{}周工作总结", (ordinal - 1) / 7 + 1)
            }
            "month" | "mmonth" => {
                format!("{}年{}月工作总结", &start[..4], start[5..7].parse::<u32>()?)
            }
            "year" => format!("{}年度工作总结", &start[..4]),
            _ => title,
        };
        Ok(Self {
            legacy_title,
            kind: kind.into(),
            start: start.into(),
            end: end.into(),
            key: format!("{kind}-{start}-{end}"),
            title,
        })
    }
}

// Select only complete, disjoint child periods. A partly covered week or month
// falls back to daily evidence so an out-of-range event can never be included.
fn child(
    db: &Connection,
    base: &Path,
    p: &Period,
    day: &str,
    semesters: &[Period],
) -> Result<Option<(Period, Run)>> {
    let candidate = if let Some(s) = semesters.iter().find(|s| s.start == day) {
        Period::new(db, "semester", day, &s.end)?
    } else {
        let (kind, offset) = match p.kind.as_str() {
            "month"
                if db.query_row("SELECT strftime('%w',?1)='1'", [day], |r| {
                    r.get::<_, bool>(0)
                })? =>
            {
                ("week", "+7 days")
            }
            "year" | "semester" if day.ends_with("-01") => ("month", "+1 month"),
            _ => return Ok(None),
        };
        let end: String = db.query_row("SELECT date(?1,?2)", [day, offset], |r| r.get(0))?;
        if end > p.end
            || semesters
                .iter()
                .any(|s| day < s.start.as_str() && s.start < end)
        {
            return Ok(None);
        }
        Period::new(db, kind, day, &end)?
    };
    let Some(run) = latest(db, &candidate.key)?.filter(|r| r.report.is_some()) else {
        return Ok(None);
    };
    let fresh = collect(db, base, &candidate)?;
    if fresh.scope != run.scope || sha(&fresh.body)? != run.digest {
        return Ok(None);
    }
    Ok(Some((candidate, run)))
}
fn semesters(db: &Connection, p: &Period) -> Result<Vec<Period>> {
    if p.kind != "year" {
        return Ok(vec![]);
    }
    let mut stmt=db.prepare("SELECT DISTINCT period FROM runs WHERE period LIKE 'semester-%' AND report IS NOT NULL ORDER BY period")?;
    let mut ranges = vec![];
    for row in stmt.query_map([], |r| r.get::<_, String>(0))? {
        let key = row?;
        let Some(dates) = key
            .strip_prefix("semester-")
            .filter(|s| s.len() == 21 && s.is_ascii())
        else {
            continue;
        };
        let (start, end) = (&dates[..10], &dates[11..]);
        if start >= p.start.as_str() && end <= p.end.as_str() {
            ranges.push(Period::new(db, "semester", start, end)?);
        }
    }
    // Ambiguous semester boundaries are never guessed.
    if ranges.windows(2).any(|pair| pair[0].end > pair[1].start) {
        ranges.clear();
    }
    Ok(ranges)
}
// Recollect on import to detect late arrivals or changes in any child revision.
pub(super) fn collect(db: &Connection, base: &Path, p: &Period) -> Result<Materials> {
    let terms = semesters(db, p)?;
    scheduled(db, base, p, &terms)
}
pub(super) fn scheduled(
    db: &Connection,
    base: &Path,
    p: &Period,
    terms: &[Period],
) -> Result<Materials> {
    let mut m = Materials::new(json!({"mode":"non-overlapping-reports","periods":[]}));
    let terms: Vec<Period> = if p.kind == "year" {
        terms
            .iter()
            .filter(|s| s.start >= p.start && s.end <= p.end)
            .map(|s| Period::new(db, "semester", &s.start, &s.end))
            .collect::<Result<_>>()?
    } else {
        vec![]
    };
    let mut day = p.start.clone();
    while day < p.end {
        let (d, run) = if let Some(pair) = child(db, base, p, &day, &terms)? {
            pair
        } else {
            let d = Period::new(db, "day", &day, "")?;
            let run = latest(db, &d.key)?.with_context(|| {
                format!("请先准备 {day} 的日记材料，未确认的日期不能按空日处理")
            })?;
            (d, run)
        };
        if run.entries > 0 {
            let report = checked_report(base, &run)
                .with_context(|| format!("请先核对或导入最新的{}", d.title))?;
            material::validate(&d, &run, &report)?;
            let mut section = "";
            for line in report.lines() {
                if let Some(v) = line.strip_prefix("## ") {
                    section = v;
                }
                if let Some(item) = line.strip_prefix("- ") {
                    let (text, _) = item.split_once(" [").context("报告缺少引用")?;
                    m.push(
                        &format!("{} 第 {} 版 · {section} · {text}", d.title, run.rev),
                        &run.id,
                    )?;
                }
            }
        }
        m.coverage["periods"]
            .as_array_mut()
            .context("缺少日期索引")?
            .push(json!({"start":day,"end_exclusive":d.end,"id":run.id,"skipped":run.entries==0,"report":run.report}));
        day = d.end;
    }
    m.scope = sha(&m.coverage.to_string())?;
    Ok(m)
}

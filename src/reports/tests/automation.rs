use super::*;
use std::{
    cell::{Cell, RefCell},
    collections::BTreeMap,
};
type Days = BTreeMap<String, Vec<Row>>;
fn days(start: &str, last: &str, content: impl Fn(&str) -> Option<String>) -> Days {
    let db = Connection::open_in_memory().unwrap();
    let mut map = Days::new();
    let mut d = start.to_owned();
    while d.as_str() <= last {
        let lines = content(&d)
            .map(|s| (format!("{d} 09:15:25"), "钉钉 · 人名".into(), s))
            .into_iter()
            .collect();
        map.insert(d.clone(), lines);
        d = Period::new(&db, "day", &d, "").unwrap().end;
    }
    map
}
fn generate(_kind: &str, input: &Path, output: &Path) -> Result<(), String> {
    let task = fs::read_to_string(input.join("task.md")).unwrap();
    let header = task.split("\n\n").find(|s| s.starts_with("<!--")).unwrap();
    let text = format!("{header}\n\n## 主要工作及成果\n\n- 已核对实训安排。 [E00001]\n");
    let id = input.file_name().unwrap().to_str().unwrap();
    validate_archived(id, &text).unwrap();
    assert_eq!(input.file_name(), output.file_name());
    write(&output.join("report.md"), &text).unwrap();
    Ok(())
}
const NOW: &str = "2026-12-29 08:00";
fn single(a: &str, b: &str) -> Result<Days, String> {
    Ok(days(a, b, |_| Some("复核实训清单".into())))
}

#[test]
fn oversized_day_isolated_across_scans_then_recovers_with_its_week() -> Result<()> {
    let dir = Scratch::new();
    let excessive = Cell::new(true);
    let read = |a: &str, b: &str| {
        let mut map = days(a, b, |d| {
            matches!(d, DAY | "2026-12-29").then(|| "复核清单".into())
        });
        if excessive.get() {
            if let Some(day) = map.get_mut(DAY) {
                *day = (0..500)
                    .map(|i| {
                        (
                            format!("{DAY} 10:20:00"),
                            "钉钉 · 模拟".into(),
                            format!("{i}{}", "文".repeat(150)),
                        )
                    })
                    .collect();
            }
        }
        Ok(map)
    };
    let calls = RefCell::new(Vec::new());
    let runner = |kind: &str, input: &Path, output: &Path| {
        calls.borrow_mut().push(kind.to_owned());
        crate::report_runner::offline(kind, input, output)
    };
    let run = |now: &str| schedule::run(&dir.0, DAY, &[], &read, &runner, now);
    for at in ["2026-12-30 08:00", "2026-12-30 08:30"] {
        let status = run(at)?;
        assert!(status.contains("2026-12-28 日报超限"), "{status}");
    }
    let db = Connection::open(dir.0.join("summary/index.sqlite"))?;
    assert_eq!(
        db.query_row("SELECT COUNT(*) FROM runs", [], |r| r.get::<_, i64>(0))?,
        1
    );
    assert_eq!(fs::read_dir(dir.0.join("summary/input"))?.count(), 1);
    // The next scan starts after the rejected day, like a resumed window.
    db.execute("UPDATE catchup SET cursor='2026-12-29'", [])?;
    let status = run("2027-01-04 08:30")?;
    assert!(
        status.contains("缺项") && status.contains("本轮 1 份"),
        "{status}"
    );
    assert_eq!(&*calls.borrow(), &["day"]);
    assert!(latest(&db, &Period::new(&db, "week", DAY, END)?.key)?.is_none());
    excessive.set(false);
    assert!(!run("2027-01-04 09:00")?.contains("缺项"));
    assert_eq!(&*calls.borrow(), &["day", "day", "week"]);
    assert_eq!(dir.run("day").rev, 1);
    assert_eq!(dir.run("week").rev, 1);
    Ok(())
}

#[test]
fn online_preflight_counts_utf8_json_and_manifest_bytes() {
    let max = crate::report_runner::MAX_MATERIAL;
    assert!(check_online_size(&"文".repeat(max / 3), 1024 * 1024).is_ok());
    assert!(check_online_size(&"文".repeat(max / 3 + 1), 1).is_err());
    assert!(check_online_size(&"\"".repeat(max), 1).is_err());
    assert!(check_online_size("小", 1024 * 1024 + 1).is_err());
}
#[test]
fn no_early_invocation_and_period_boundaries() -> Result<()> {
    let dir = Scratch::new();
    schedule::run(
        &dir.0,
        DAY,
        &[],
        &|_, _| panic!("too early"),
        &generate,
        "2026-12-29 07:59",
    )?;
    let db = Connection::open_in_memory()?;
    let term = Period::new(&db, "semester", "2026-09-01", "2027-01-01")?;
    let kinds = |day: &str, now: &str| {
        schedule::due(&db, "2026-01-01", day, std::slice::from_ref(&term), now)
            .unwrap()
            .into_iter()
            .map(|p| p.kind)
            .collect::<Vec<_>>()
    };
    assert_eq!(kinds("2026-12-31", "2027-01-01 08:59"), ["day"]);
    assert_eq!(kinds("2026-12-31", "2027-01-01 09:00"), ["day", "month"]);
    assert_eq!(
        kinds("2026-12-31", "2027-01-01 09:30"),
        ["day", "month", "semester"]
    );
    assert_eq!(
        kinds("2026-12-31", "2027-01-02 10:00"),
        ["day", "month", "semester", "year"]
    );
    assert_eq!(kinds("2027-01-03", "2027-01-04 08:29"), ["day"]);
    assert_eq!(kinds("2027-01-03", "2027-01-04 08:30"), ["day", "week"]);
    assert!(schedule::run(
        &dir.0,
        DAY,
        &[(DAY.into(), DAY.into()), (DAY.into(), END.into())],
        &single,
        &generate,
        NOW
    )
    .is_err());
    Ok(())
}
#[test]
fn codex_accepted_kinds_only_use_clean_excerpts() -> Result<()> {
    let mut rows = vec![];
    for kind in [
        "提出需求",
        "确认决定",
        "已执行",
        "验证通过",
        "结果待核",
        "会话活动",
    ] {
        rows.push((
            format!("{DAY} 13:00:00"),
            format!("Codex    ·    私人路径    ·    {kind}"),
            format!("会话名\r\n摘录{kind}"),
        ));
    }
    rows.push((
        format!("{DAY} 13:00:01"),
        "Codex    ·    示例    ·    确认决定".into(),
        "Bearer secret-value".into(),
    ));
    let m = material::daily(DAY, &rows)?;
    assert_eq!(m.body.matches("会话名 摘录").count(), 5);
    for s in ["私人路径", "摘录会话活动", "secret-value"] {
        assert!(!m.body.contains(s))
    }
    Ok(())
}
#[test]
fn source_gaps_and_revoked_consent_do_not_publish() -> Result<()> {
    let dir = Scratch::new();
    assert!(schedule::run(
        &dir.0,
        DAY,
        &[],
        &|_, _| Err("尚未同步".into()),
        &generate,
        NOW
    )
    .is_err());
    assert!(schedule::run(&dir.0, DAY, &[], &|_, _| Ok(Days::new()), &generate, NOW).is_err());
    for revoke_at in [2, 3] {
        let reads = Cell::new(0);
        let called = Cell::new(0);
        let reader = |a: &str, b: &str| {
            reads.set(reads.get() + 1);
            if reads.get() >= revoke_at {
                Ok(days(a, b, |_| None))
            } else {
                single(a, b)
            }
        };
        let model = |k: &str, i: &Path, o: &Path| {
            called.set(called.get() + 1);
            generate(k, i, o)
        };
        assert!(schedule::run(&dir.0, DAY, &[], &reader, &model, NOW).is_err());
        assert_eq!(called.get(), revoke_at - 2);
        let r = dir.run("day");
        assert!(r.report.is_none());
        assert!(!dir.input(&r).join("materials.md").exists());
    }
    schedule::run(&dir.0, DAY, &[], &single, &generate, NOW)?;
    assert!(dir.run("day").report.is_some());
    Ok(())
}
#[test]
fn automatic_calls_are_bounded_resumable_and_idempotent() -> Result<()> {
    let dir = Scratch::new();
    let calls = RefCell::new(vec![]);
    let model = |k: &str, i: &Path, o: &Path| {
        calls.borrow_mut().push(k.to_owned());
        generate(k, i, o)
    };
    let run = || schedule::run(&dir.0, DAY, &[], &single, &model, "2027-01-04 08:30");
    run()?;
    assert_eq!(calls.borrow().len(), 3);
    run()?;
    assert_eq!(calls.borrow().len(), 6);
    run()?;
    assert_eq!(calls.borrow().len(), 8);
    assert_eq!(calls.borrow().last().unwrap(), "week");
    run()?;
    assert_eq!(calls.borrow().len(), 8);
    assert_eq!(dir.run("week").rev, 1);
    let reader = |a: &str, b: &str| {
        Ok(days(a, b, |d| {
            Some(if d == DAY {
                "迟到材料".into()
            } else {
                "复核实训清单".into()
            })
        }))
    };
    schedule::run(&dir.0, DAY, &[], &reader, &model, "2027-01-04 08:30")?;
    assert_eq!(calls.borrow().len(), 10);
    assert_eq!(dir.run("week").rev, 2);
    assert_eq!(dir.run("day").rev, 2);
    Ok(())
}
#[test]
fn empty_days_skip_and_manual_drafts_remain_untouched() -> Result<()> {
    let dir = Scratch::new();
    schedule::run(
        &dir.0,
        DAY,
        &[],
        &|a, b| Ok(days(a, b, |_| None)),
        &|_, _, _| panic!("empty"),
        NOW,
    )?;
    assert_eq!(dir.run("day").entries, 0);
    prepare(&dir.0, DAY, &[row("人工输入")]).unwrap();
    let r = dir.run("day");
    let path = dir.output(&r);
    write(&path, "手工稿")?;
    let count = Cell::new(0);
    let requested = |_: &str, _: &Path, _: &Path| {
        count.set(count.get() + 1);
        Ok(())
    };
    let msg = schedule::run(&dir.0, DAY, &[], &single, &requested, NOW)?;
    assert!(msg.contains("保护手工稿"));
    assert_eq!(fs::read_to_string(&path)?, "手工稿");
    assert_eq!(dir.run("day").id, r.id);
    assert_eq!(count.get(), 0);
    Ok(())
}
#[test]
fn recovery_catalogue_does_not_create_or_reauthorize_runs() -> Result<()> {
    let dir = Scratch::new();
    schedule::run(&dir.0, DAY, &[], &single, &generate, NOW)?;
    let r = dir.run("day");
    let path = dir.0.join("summary/archive").join(format!("{}.md", r.id));
    let restored = Scratch::new();
    let archive = restored.0.join("summary/archive");
    fs::create_dir_all(&archive)?;
    let name = format!("{}-recovered-0123456789abcdef.md", r.id);
    fs::copy(&path, archive.join(&name))?;
    write(&archive.join(format!("{}.md", r.id)), "伪造文件")?;
    rebuild_history(&restored.0).unwrap();
    let history = fs::read_to_string(restored.0.join("summary/history.md"))?;
    assert!(history.contains(&name));
    assert!(!history.contains("伪造文件"));
    assert!(!restored.0.join("summary/index.sqlite").exists());
    assert!(check_day(&restored.0, DAY, &[]).is_err());
    fs::write(&path, "原稿手工修改后")?;
    schedule::run(&dir.0, DAY, &[], &single, &|_, _, _| panic!("edited"), NOW)?;
    assert_eq!(fs::read_to_string(path)?, "原稿手工修改后");
    Ok(())
}

#[test]
fn full_offline_pipeline_crosses_windows_and_revocation_retires_every_parent() -> Result<()> {
    // Enrolment in December must not require the earlier part of that month.
    const START: &str = "2025-12-20";
    const ACTIVE: &str = "2026-05-08";
    let dir = Scratch::new();
    let db = Connection::open_in_memory()?;
    let terms = vec![("2026-02-20".into(), "2026-06-30".into())];
    let authorized = Cell::new(true);
    let calls = RefCell::new(Vec::new());
    let reader = |a: &str, b: &str| {
        assert!(a >= START);
        let mut map = days(a, b, |_| None);
        if authorized.get() {
            if let Some(rows) = map.get_mut(ACTIVE) {
                rows.push((
                    format!("{ACTIVE} 11:12:13"),
                    "个人随笔".into(),
                    "已核对教学安排".into(),
                ));
            }
        }
        Ok(map)
    };
    let model = |k: &str, i: &Path, o: &Path| {
        calls.borrow_mut().push(k.to_owned());
        crate::report_runner::offline(k, i, o)
    };
    let sweep = || -> Result<()> {
        for _ in 0..8 {
            let before = calls.borrow().len();
            let msg = schedule::run(&dir.0, START, &terms, &reader, &model, "2027-01-02 10:00")?;
            assert!(calls.borrow().len() - before <= 3);
            if msg.contains("本轮核对完成") {
                return Ok(());
            }
        }
        anyhow::bail!("离线积压未能在预期轮次内消化")
    };
    sweep()?;
    assert_eq!(
        &*calls.borrow(),
        &["day", "week", "month", "semester", "year"]
    );
    let index = Connection::open(dir.0.join("summary/index.sqlite"))?;
    let generated = |kind: &str, first: &str, end: &str| -> Result<Run> {
        latest(&index, &Period::new(&db, kind, first, end)?.key)?.context("缺少所需版本")
    };
    let year = generated("year", "2026-01-01", "2027-01-01")?;
    assert!(fs::read_to_string(dir.input(&year).join("materials.md"))?.contains("学期总结"));
    assert!(!index.query_row(
        "SELECT EXISTS(SELECT 1 FROM runs WHERE period LIKE 'month-2025-12-%')",
        [],
        |r| r.get::<_, bool>(0)
    )?);
    authorized.set(false);
    sweep()?;
    assert_eq!(calls.borrow().len(), 5);
    for (kind, first, end) in [
        ("day", ACTIVE, ""),
        ("week", "2026-05-04", "2026-05-11"),
        ("month", "2026-05-01", "2026-06-01"),
        ("semester", "2026-02-20", "2026-07-01"),
        ("year", "2026-01-01", "2027-01-01"),
    ] {
        let r = generated(kind, first, end)?;
        assert_eq!((r.rev, r.entries), (2, 0));
    }
    assert!(!dir.input(&year).join("materials.md").exists());
    assert_eq!(fs::read_dir(dir.0.join("summary/archive"))?.count(), 5);
    Ok(())
}

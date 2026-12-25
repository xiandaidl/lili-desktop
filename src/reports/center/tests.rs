use super::*;
use crate::reports::tests::Scratch;

fn prep() -> Result<(Preview, Materials)> {
    compose(
        "2026-12-24",
        "2026-12-25",
        [true; 5],
        fixture(),
        Selection::Custom,
    )
}
#[test]
fn production_entry_points_are_closed_in_tests() {
    let sample = sample_preview();
    assert!(!super::work_enabled());
    assert!(super::history("").is_err());
    assert!(super::preview(
        &sample.from,
        &sample.through,
        sample.sources,
        sample.selection
    )
    .is_err());
    assert!(super::generate(&sample).is_err());
    assert!(super::ask(&sample_report(), "核对了什么？").is_err());
}

fn assert_no_exchange_files(root: &Path) -> Result<()> {
    for folder in ["input", "output"] {
        for entry in fs::read_dir(root.join("summary").join(folder))? {
            let path = entry?.path();
            assert!(
                path.is_dir() && fs::read_dir(&path)?.next().is_none(),
                "{path:?}"
            );
        }
    }
    Ok(())
}
#[test]
fn mixed_dates_revisions_and_search() -> Result<()> {
    let dir = Scratch::new();
    fs::write(dir.0.join("wechat-work-summary-v1.txt"), "work-only")?;
    let v = sample_preview();
    assert_eq!(v.count, 5);
    for label in [
        "钉钉 1",
        "工作微信 1",
        "已选随笔 1",
        "[E00004] 2026-12-25 09:00:00",
    ] {
        assert!(v.text.contains(label), "{}", v.text);
    }
    for rev in 1..=2 {
        let report = submit(&dir.0, &v, prep, report_runner::offline)?;
        assert!(report.title.ends_with(&format!("第 {rev} 版")));
        assert!(report.body.contains("[E00001]"));
    }
    let found = browse(&dir.0, "核对教学")?;
    assert_eq!(found.len(), 1);
    assert!(found[0].title.contains("第 2 版"));
    assert!(found.iter().all(|r| r.evidence.contains("[E00005]")));
    assert!(browse(&dir.0, "个人随笔")?.is_empty());
    assert_eq!(browse(&dir.0, "2026-12-25")?.len(), 1);
    let base = dir.0.join("summary");
    let db = open_index(&base)?;
    assert!(latest(&db, "day-2026-12-24-2026-12-25")?.is_none());
    let id = latest(&db, "range-2026-12-24-2026-12-26")?.unwrap().id;
    fs::write(base.join("input").join(&id).join("materials.md"), "篡改")?;
    assert!(browse(&dir.0, "")?[0].evidence.contains("校验失败"));
    Ok(())
}
#[test]
fn changed_data_revocation_and_unselected_never_submit() -> Result<()> {
    let dir = Scratch::new();
    let v = sample_preview();
    assert!(submit(&dir.0, &v, prep, |_, _, _| panic!()).is_err());
    fs::write(dir.0.join("wechat-work-summary-v1.txt"), "work-only")?;
    let changed = || {
        let mut days = fixture();
        days.values_mut().next().unwrap()[0].2.push('新');
        compose(&v.from, &v.through, v.sources, days, Selection::Custom)
    };
    assert!(submit(&dir.0, &v, changed, |_, _, _| panic!()).is_err());
    assert!(compose(
        &v.from,
        &v.through,
        [true, true, true, false, true],
        fixture(),
        Selection::Custom
    )
    .is_err());
    let mut outside = fixture();
    outside.get_mut("2026-12-25").unwrap()[0].1 = "日常微信".into();
    assert!(compose(&v.from, &v.through, [true; 5], outside, Selection::Custom).is_err());
    assert!(submit(&dir.0, &v, prep, |_, _, _| Err("网络不可用".into())).is_err());
    assert!(browse(&dir.0, "")?.is_empty());
    assert_no_exchange_files(&dir.0)?;
    assert!(submit(&dir.0, &v, prep, |kind, input, out| {
        fs::write(dir.0.join("wechat-work-summary-v1.txt"), "off").unwrap();
        report_runner::offline(kind, input, out)
    })
    .is_err());
    assert!(browse(&dir.0, "")?.is_empty());
    assert_no_exchange_files(&dir.0)?;
    Ok(())
}
#[test]
fn failure_keeps_user_edits_and_archived_evidence() -> Result<()> {
    let root = Scratch::new();
    fs::write(root.0.join("wechat-work-summary-v1.txt"), "work-only")?;
    let v = sample_preview();
    let archived = submit(&root.0, &v, prep, report_runner::offline)?;
    let mut locations = None;
    let job = submit(&root.0, &v, prep, |kind, input, output| {
        report_runner::offline(kind, input, output)?;
        fs::write(output.join("report.md"), "手工稿").unwrap();
        fs::write(input.join("task.md"), "手工批注").unwrap();
        locations = Some((input.to_owned(), output.to_owned()));
        Err("用户取消".into())
    });
    assert!(job.is_err());
    let (input, output) = locations.unwrap();
    assert_eq!(fs::read_to_string(output.join("report.md"))?, "手工稿");
    assert_eq!(fs::read_to_string(input.join("task.md"))?, "手工批注");
    assert!(!input.join("materials.md").exists());
    let reports = browse(&root.0, "")?;
    assert_eq!(reports.len(), 1);
    assert_eq!(reports[0].evidence, archived.evidence);
    Ok(())
}

#[test]
fn next_writer_reaps_interrupted_attempt_without_touching_manual_packages() -> Result<()> {
    let root = Scratch::new();
    let base = directory(&root.0, "summary")?;
    let (view, m) = prep()?;
    let p = range(&view.from, &view.through, view.selection)?;
    let mut db = open_index(&base)?;
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    publish(&tx, &base, &p, None, m, true)?;
    let r = latest(&tx, &p.key)?.unwrap();
    tx.commit()?;
    let input = verify(&base, &r)?;
    let output = base.join("output").join(&r.id);
    report_runner::offline(&p.kind, &input, &output).unwrap();
    let manual = Period::new(&db, "day", "2026-12-24", "")?;
    let manual_m = material::daily(&manual.start, &fixture()[&manual.start])?;
    publish(&db, &base, &manual, None, manual_m, false)?;
    let saved = latest(&db, &manual.key)?.unwrap();
    drop(db);
    // Simulate restart after the callback but before final validation and accept.
    let reopened = open_index(&base)?;
    assert!(!input.join("materials.md").exists());
    assert!(!output.join("report.md").exists());
    assert!(verify(&base, &saved).is_ok());
    assert_eq!(
        reopened.query_row("SELECT count(*) FROM online_pending", [], |r| r
            .get::<_, i64>(0))?,
        0
    );
    Ok(())
}
#[test]
fn dates_and_limits() {
    assert!(range("2024-01-01", "2024-12-31", Selection::Custom).is_ok());
    assert!(range("2024-01-01", "2025-01-01", Selection::Custom).is_err());
    assert!(range("2026-02-01", "2026-02-29", Selection::Custom).is_err());
    assert!(range("2026-01-02", "2026-01-01", Selection::Custom).is_err());
    let day = "2026-12-25";
    let v = compose(day, day, [true; 5], Days::new(), Selection::Day)
        .unwrap()
        .0;
    assert_eq!(v.count, 0);
    let rows = vec![(format!("{day} 12:00:00"), "钉钉".into(), "试".repeat(150)); 500];
    assert!(compose(
        day,
        day,
        [true; 5],
        BTreeMap::from([(day.into(), rows)]),
        Selection::Day
    )
    .is_err());
}
#[test]
fn qa_only_sends_one_report_and_requires_its_citations() -> Result<()> {
    let mut r = sample_report();
    r.evidence = "不可上传原始摘录".into();
    r.body = "## 主要工作及成果\n- 已核对实训安排。 [E00005]".into();
    let q = "完成了什么？";
    let ans = answer(&r, q, |p| {
        assert!(!p.contains(&r.evidence) && p.contains(q));
        Ok("已核对安排。 [E00005]".into())
    })?;
    assert!(ans.contains("核对"));
    for bad in ["完成了。", "完成了。 [E00004]", "误判。 [E00005] [E00006]"] {
        assert!(answer(&r, q, |_| Ok(bad.into())).is_err())
    }
    assert_eq!(answer(&r, q, |_| Ok(UNKNOWN.into()))?, UNKNOWN);
    Ok(())
}

#[test]
fn manual_generation_after_scheduler_disabled() {
    automatic::cancel();
    let guard = automatic::manual_lock().unwrap();
    assert!(!automatic::cancelled());
    assert!(automatic::manual_lock().is_err());
    drop(guard);
}

#[test]
fn manual_and_scheduled_share_only_the_current_display_period() -> Result<()> {
    let root = Scratch::new();
    let start = "2026-12-28";
    let rows = |d: &str| {
        vec![(
            format!("{d} 09:00:00"),
            "钉钉 · 示例".into(),
            "核对清单".into(),
        )]
    };
    let prep = |selection, through: &str| {
        compose(
            start,
            through,
            [true, false, false, false, false],
            BTreeMap::from([(start.into(), rows(start))]),
            selection,
        )
    };
    let save = |selection, through: &str| {
        let v = prep(selection, through)?.0;
        submit(
            &root.0,
            &v,
            || prep(selection, through),
            report_runner::offline,
        )
    };
    save(Selection::Day, start)?;
    save(Selection::Week, start)?;
    save(Selection::Custom, start)?;
    assert_eq!(browse(&root.0, "")?.len(), 3);
    save(Selection::Week, "2026-12-30")?;
    let mut list = browse(&root.0, "第53周")?;
    assert_eq!(list.len(), 1);
    assert!(list[0].title.starts_with("2026年第53周工作总结"));
    assert!(list[0].coverage.contains("12-30"));
    let v = prep(Selection::Week, "2026-12-31")?.0;
    assert!(submit(
        &root.0,
        &v,
        || prep(Selection::Week, "2026-12-31"),
        |_, _, _| Err("断网".into())
    )
    .is_err());
    assert_eq!(browse(&root.0, "第53周")?[0].coverage, list[0].coverage);
    let reader = |a: &str, b: &str| {
        let days = [
            start,
            "2026-12-29",
            "2026-12-30",
            "2026-12-31",
            "2027-01-01",
            "2027-01-02",
            "2027-01-03",
        ];
        Ok(days
            .into_iter()
            .filter(|d| *d >= a && *d <= b)
            .map(|d| (d.to_string(), rows(d)))
            .collect())
    };
    for _ in 0..5 {
        schedule::run(
            &root.0,
            start,
            &[],
            &reader,
            &report_runner::offline,
            "2027-01-04 08:30",
        )?;
    }
    list = browse(&root.0, "第53周")?;
    assert_eq!(list.len(), 1);
    assert!(
        list[0].coverage.contains("2027-01-03"),
        "{}",
        list[0].coverage
    );
    assert_eq!(browse(&root.0, "工作日报")?.len(), 7);
    assert_eq!(browse(&root.0, "")?.len(), 9);
    rebuild_history(&root.0).unwrap();
    let index = fs::read_to_string(root.0.join("summary/history.md"))?;
    assert_eq!(index.matches("第53周").count(), 1);
    assert!(index.contains("archive/week-"));
    // A later manual daily revision supersedes the scheduled display entry,
    // without being promoted to a complete day for future automatic rollups.
    save(Selection::Day, start)?;
    let entries = browse(&root.0, "2026-12-28 工作日报")?;
    assert_eq!(entries.len(), 1);
    assert!(entries[0].coverage.contains("手动生成"));
    assert_eq!(browse(&root.0, "第53周")?.len(), 1);
    assert!(fs::read_dir(root.0.join("summary/archive"))?.count() > 9);
    Ok(())
}
#[test]
fn preset_constraints_and_iso_boundary() -> Result<()> {
    assert_eq!(
        range("2025-12-29", "2026-01-01", Selection::Week)?.title,
        "2026年第1周工作总结"
    );
    assert_eq!(
        range("2026-12-21", "2026-12-25", Selection::Week)?.title,
        "2026年第52周工作总结"
    );
    assert_eq!(
        range("2026-12-01", "2026-12-25", Selection::Month)?.title,
        "2026年12月工作总结"
    );
    assert!(range("2026-12-21", "2026-12-28", Selection::Week).is_err());
    assert!(range("2026-12-22", "2026-12-23", Selection::Week).is_err());
    assert!(range("2026-12-01", "2027-01-01", Selection::Month).is_err());
    let id = "week-2026-12-21-2026-12-28-r000001-aaaaaaaabbbbbbbb";
    let old=format!("<!-- shanhe-summary/v1 {id} {} -->\n# 2026-12-21 至 2026-12-27 周报\n## 主要工作及成果\n- 已核对材料。 [E00001]\n","0".repeat(64));
    validate_archived(id, &old)?;
    assert!(validate_archived(id, &old.replace("12-27", "12-28")).is_err());
    Ok(())
}

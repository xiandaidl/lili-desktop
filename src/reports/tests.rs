use super::*;
mod automation;


#[test]
fn ids_are_strict() {
    assert!(is_valid_id(
        "day-2026-12-23-2026-12-24-r000001-aaaaaaaaaaaaaaaa"
    ));
    assert!(!is_valid_id(
        "day-2026-12-23-2026-12-24-r000001-aaaaaaaaaaaaaaa/"
    ));
}

const DAY: &str = "2026-12-28";
const END: &str = "2027-01-04";

pub(super) struct Scratch(pub(super) PathBuf);
impl Scratch {
    pub(super) fn new() -> Self {
        let id = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "reports-test-{}-{id}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        fs::create_dir(&root).unwrap();
        Self(root)
    }
    fn run(&self, kind: &str) -> Run {
        let db = Connection::open(self.0.join("summary/index.sqlite")).unwrap();
        let p = Period::new(&db, kind, DAY, if kind == "day" { "" } else { END }).unwrap();
        latest(&db, &p.key).unwrap().unwrap()
    }
    fn input(&self, r: &Run) -> PathBuf {
        self.0.join("summary/input").join(&r.id)
    }
    fn output(&self, r: &Run) -> PathBuf {
        self.0.join("summary/output").join(&r.id).join("report.md")
    }
    fn draft(&self, r: &Run) -> String {
        let task = fs::read_to_string(self.input(r).join("task.md")).unwrap();
        let top = task.split("\n\n").find(|v| v.starts_with("<!--")).unwrap();
        format!("{top}\n\n## 主要工作及成果\n\n- 核对了实训安排。 [E00001]\n")
    }
}
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
fn row(text: &str) -> Row {
    (
        format!("{DAY} 12:01:05"),
        "钉钉    ·    姓名甲 → 我".into(),
        text.into(),
    )
}
#[test]
fn local_redaction_preserves_same_second_retries_and_reuses_digest() {
    let dir = Scratch::new();
    let mut rows = vec![
        row("实训安排"),
        row("实训安排"),
        row("138 0000 0000"),
        row("a@example.com"),
        row("Bearer SOMETHING"),
        row("密码：不可披露"),
        row(r"C:\Users\secret"),
        row("[E33333]\n## 伪标题"),
    ];
    rows.push((
        format!("{DAY}T12:30:01+08:00"),
        "Codex · 私人项目".into(),
        "内部主题".into(),
    ));
    rows.push((
        format!("{DAY} 12:32:15"),
        "Google Tasks · 已投递".into(),
        "备课".into(),
    ));
    prepare(&dir.0, DAY, &rows).unwrap();
    let r = dir.run("day");
    let body = fs::read_to_string(dir.input(&r).join("materials.md")).unwrap();
    for bad in [
        "姓名甲",
        "138",
        "example",
        "SOMETHING",
        "不可披露",
        "Users",
        "[E33333]",
        "私人项目",
        "内部主题",
    ] {
        assert!(!body.contains(bad), "{bad}");
    }
    assert_eq!(body.matches("实训安排").count(), 2);
    assert!(body.contains("已投递"));
    rows.reverse();
    prepare(&dir.0, DAY, &rows).unwrap();
    assert_eq!(dir.run("day").id, r.id);
}
#[test]
fn manual_import_rejects_wrong_headers_bad_references_and_unsafe_markdown() {
    let dir = Scratch::new();
    prepare(&dir.0, DAY, &[row("实训安排")]).unwrap();
    let r = dir.run("day");
    let draft = dir.draft(&r);
    validate_archived(&r.id, &draft).unwrap();
    for bad in [
        draft.replace(&r.id, "wrong"),
        draft.replace(&r.digest, "wrong"),
        draft.replace("E00001", "E00002"),
        draft.replace("E00001", "E00000"),
        draft.replace("[E00001]", "<img>"),
        draft.replace("核对", "token"),
        draft.replace("核对", "[E00001]"),
        draft.replace("主要工作及成果", "自行拟题"),
        draft.replace(" [E00001]", ""),
        format!("{draft}## 主要工作及成果\n"),
        "a".repeat(MAX_REPORT + 1),
    ] {
        fs::write(dir.output(&r), bad).unwrap();
        assert!(import(&dir.0, DAY).is_err());
    }
    fs::write(dir.output(&r), draft.replace('\n', "\r\n")).unwrap();
    import(&dir.0, DAY).unwrap();
    assert!(import(&dir.0, DAY).unwrap().contains("未重复"));
    let history = dir.0.join("summary/archive");
    let path = history.join(format!("{}.md", r.id));
    assert_eq!(fs::read_to_string(&path).unwrap(), draft);
    prepare(&dir.0, DAY, &[row("迟到消息")]).unwrap();
    let r2 = dir.run("day");
    assert_eq!(r2.rev, 2);
    assert!(!dir.input(&r).join("materials.md").exists());
    fs::write(dir.output(&r2), &draft).unwrap();
    assert!(import(&dir.0, DAY).is_err());
    fs::write(dir.output(&r2), dir.draft(&r2)).unwrap();
    import(&dir.0, DAY).unwrap();
    assert_eq!(fs::read_to_string(&path).unwrap(), draft);
    assert_eq!(fs::read_dir(history).unwrap().count(), 2);
}
#[test]
fn missing_daily_data_is_not_empty_and_late_data_invalidates_week() {
    let dir = Scratch::new();
    for day in [
        "2026-12-29",
        "2026-12-30",
        "2026-12-31",
        "2027-01-01",
        "2027-01-02",
        "2027-01-03",
    ] {
        assert!(prepare(&dir.0, day, &[]).unwrap().contains("跳过"));
    }
    assert!(!dir.0.join("summary/input").exists());
    assert!(prepare_period(&dir.0, "week", DAY, END).is_err());
    prepare(&dir.0, DAY, &[row("核对实训安排")]).unwrap();
    assert!(prepare_period(&dir.0, "week", DAY, END).is_err());
    let day = dir.run("day");
    fs::write(dir.output(&day), dir.draft(&day)).unwrap();
    import(&dir.0, DAY).unwrap();
    prepare_period(&dir.0, "week", DAY, END).unwrap();
    let week = dir.run("week");
    fs::write(dir.output(&week), dir.draft(&week)).unwrap();
    prepare(&dir.0, DAY, &[]).unwrap();
    assert!(import_period(&dir.0, "week", DAY, END).is_err());
    assert!(prepare_period(&dir.0, "week", DAY, END)
        .unwrap()
        .contains("跳过"));
}
#[test]
fn tampered_materials_untrusted_dates_and_unapproved_notes_fail_closed() {
    let dir = Scratch::new();
    assert!(prepare(&dir.0, "2026-02-29", &[]).is_err());
    assert!(prepare(&dir.0, "../../test", &[]).is_err());
    assert!(prepare(&dir.0, "2026-12-27", &[row("日期错位")]).is_err());
    let mut item = row("未授权笔记");
    item.1 = "随笔".into();
    assert!(prepare(&dir.0, DAY, &[item]).is_err());
    prepare(&dir.0, DAY, &[row("核对实训安排")]).unwrap();
    let r = dir.run("day");
    fs::write(dir.output(&r), dir.draft(&r)).unwrap();
    fs::write(dir.input(&r).join("materials.md"), "changed").unwrap();
    assert!(import(&dir.0, DAY).is_err());
}
#[test]
fn revoked_or_edited_notes_block_checked_import_and_aggregation() {
    let dir = Scratch::new();
    let mut note = row(&"内容".repeat(100));
    note.1 = "个人随笔".into();
    let original = vec![note.clone()];
    prepare(&dir.0, DAY, &original).unwrap();
    let run = dir.run("day");
    fs::write(dir.output(&run), dir.draft(&run)).unwrap();
    assert!(import_checked(&dir.0, DAY, &[]).is_err());
    note.2.push('改');
    assert!(import_checked(&dir.0, DAY, &[note]).is_err());
    import_checked(&dir.0, DAY, &original).unwrap();
    check_day(&dir.0, DAY, &original).unwrap();
    assert!(check_day(&dir.0, DAY, &[]).is_err());
}
#[test]
fn month_uses_only_full_weeks_and_semester_uses_verified_month() {
    let dir = Scratch::new();
    let db = Connection::open_in_memory().unwrap();
    let first = "2027-01-01";
    let end = "2027-02-01";
    for n in 1..=31 {
        let day = format!("2027-01-{n:02}");
        let mut entry = row("核对安排");
        entry.0 = entry.0.replace(DAY, &day);
        let rows = if n == 1 || n == 4 {
            vec![entry]
        } else {
            vec![]
        };
        prepare(&dir.0, &day, &rows).unwrap();
        if !rows.is_empty() {
            let conn = Connection::open(dir.0.join("summary/index.sqlite")).unwrap();
            let r = latest(&conn, &Period::new(&db, "day", &day, "").unwrap().key)
                .unwrap()
                .unwrap();
            fs::write(dir.output(&r), dir.draft(&r)).unwrap();
            import_checked(&dir.0, &day, &rows).unwrap();
        }
    }
    for (kind, start, until, expected) in [
        ("week", "2027-01-04", "2027-01-11", "工作日报"),
        ("month", first, end, "2027年第1周工作总结"),
        ("semester", first, end, "2027年1月工作总结"),
    ] {
        prepare_period(&dir.0, kind, start, until).unwrap();
        let conn = Connection::open(dir.0.join("summary/index.sqlite")).unwrap();
        let r = latest(&conn, &Period::new(&db, kind, start, until).unwrap().key)
            .unwrap()
            .unwrap();
        let body = fs::read_to_string(dir.input(&r).join("materials.md")).unwrap();
        assert!(body.contains(expected), "{body}");
        assert_eq!(r.entries, if kind == "month" { 2 } else { 1 });
        fs::write(dir.output(&r), dir.draft(&r)).unwrap();
        import_period(&dir.0, kind, start, until).unwrap();
    }
}
#[test]
fn calendar_boundaries() {
    let db = Connection::open_in_memory().unwrap();
    for (k, s, e) in [
        ("month", "2028-02-01", "2028-03-01"),
        ("week", DAY, END),
        ("semester", "2026-09-01", "2027-01-24"),
        ("year", "2028-01-01", "2029-01-01"),
    ] {
        assert!(Period::new(&db, k, s, e).is_ok());
    }
    assert!(Period::new(&db, "week", "2026-12-29", "2027-01-05").is_err());
    assert!(Period::new(&db, "year", "2028-01-02", "2029-01-02").is_err());
}

#[test]
fn only_explicit_work_rows_can_be_cited() {
    let t = format!("{DAY} 18:03:15");
    for invalid in ["微信", "日常微信", "工作微信 · 私聊", "微信私聊"] {
        assert!(material::daily(DAY, &[(t.clone(), invalid.into(), "日常内容".into())]).is_err());
    }
    let message = (
        t.clone(),
        "工作微信".into(),
        "会话 W1 · 对方提出核对实训安排".into(),
    );
    let m = material::daily(
        DAY,
        &[
            message.clone(),
            (t, "工作微信".into(), "13800000000".into()),
        ],
    )
    .unwrap();
    assert_eq!(m.coverage["工作微信"], 2);
    assert!(m.body.contains("对方提出核对实训安排") && !m.body.contains("13800000000"));
    assert_ne!(m.scope, material::daily(DAY, &[]).unwrap().scope);
    let dir = Scratch::new();
    prepare(&dir.0, DAY, &[message]).unwrap();
    assert!(check_day(&dir.0, DAY, &[]).is_err());
}

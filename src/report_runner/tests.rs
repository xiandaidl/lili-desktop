use super::*;
struct Data(PathBuf);
impl Drop for Data {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
fn fixture() -> (Data, PathBuf, PathBuf) {
    let root = std::env::temp_dir().join(format!(
        "shanhe-model-runner-{}-{}-{:?}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos(),
        std::thread::current().id()
    ));
    fs::create_dir(&root).unwrap();
    let rows = vec![(
        "2026-12-24 12:34:56".into(),
        "钉钉 · 甲".into(),
        "核对实训安排".into(),
    )];
    crate::reports::prepare(&root, "2026-12-24", &rows).unwrap();
    let input = fs::read_dir(root.join("summary/input"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let target = root
        .join("summary/output")
        .join(input.file_name().unwrap())
        .join("report.md");
    (Data(root), input, target)
}
const ANSWER: &str = "## 主要工作及成果\n- 核对了实训安排。 [E00001]";
#[test]
fn generated_body_is_bound_to_the_task() {
    let (_dir, input, target) = fixture();
    assert!(generate("day", &input, &target, None).is_err());
    run("day", &input, &target, |level, prompt| {
        assert_eq!(level, "low");
        assert!(prompt.contains("核对实训安排"));
        assert!(
            !prompt.contains("report.md")
                && !prompt.contains("sha256")
                && !prompt.contains(input.file_name().unwrap().to_str().unwrap())
        );
        Ok(ANSWER.into())
    })
    .unwrap();
    let body = fs::read_to_string(&target).unwrap();
    assert!(body.contains(ANSWER));
    crate::reports::validate_archived(input.file_name().unwrap().to_str().unwrap(), &body).unwrap();
    assert_eq!(
        run("day", &input, target.parent().unwrap(), |_, _| panic!()).unwrap_err(),
        EXISTS
    );
    assert_eq!(fs::read_to_string(target).unwrap(), body);
}
#[test]
fn refuses_unknown_refs_changed_input_and_late_conflicts() {
    let (_dir, input, target) = fixture();
    assert!(run("week", &input, &target, |_, _| panic!()).is_err());
    for bad in [
        "",
        "secret text",
        "## 今日工作概述\n- 失效 [E00002]",
        "## 今日工作概述\n- 访问 https://invalid [E00001]",
    ] {
        assert_eq!(
            run("day", &input, &target, |_, _| Ok(bad.into())).unwrap_err(),
            INVALID
        );
        assert!(!target.exists());
    }
    assert!(run("day", &input, &target, |_, _| {
        fs::write(&target, b"mine").unwrap();
        Ok(ANSWER.into())
    })
    .is_err());
    assert_eq!(fs::read(&target).unwrap(), b"mine");
    fs::remove_file(&target).unwrap();
    assert!(run("day", &input, &target, |_, _| {
        fs::write(input.join("materials.md"), "changed").unwrap();
        Ok(ANSWER.into())
    })
    .is_err());
    assert!(!target.exists());
    fs::write(input.join("materials.md"), vec![0; MAX_MATERIAL + 1]).unwrap();
    assert!(run("day", &input, &target, |_, _| panic!()).is_err());
}
#[test]
fn effort_map() {
    for (k, v) in [
        ("day", "low"),
        ("week", "medium"),
        ("month", "medium"),
        ("semester", "high"),
        ("year", "high"),
    ] {
        assert_eq!(effort(k), Some(v))
    }
    assert_eq!(effort("unknown"), None);
}

// Explicit release diagnostic only. The data is fixed, no application data is read.
#[test]
#[ignore = "optional online model probe with one synthetic excerpt, consumes Codex quota"]
fn astra_synthetic_smoke() {
    assert_eq!(
        std::env::var("SHANHE_SYNTHETIC_PROBE").as_deref(),
        Ok("gpt-6.3-astra")
    );
    let (_dir, input, target) = fixture();
    run("day", &input, &target, |level, prompt| {
        assert!(prompt.contains("核对实训安排"));
        assert_eq!(prompt.matches("    [E").count(), 1);
        cli::invoke(level, prompt, None)
    })
    .unwrap();
    let report = fs::read_to_string(target).unwrap();
    assert!(report.contains("[E00001]"));
}

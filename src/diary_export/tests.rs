use super::*;

#[test]
fn export_suppresses_only_ding_approval_links() {
    let url = "https://aflow.dingtalk.com/test/1";
    let mut row = (
        "2026-12-24 12:34".into(),
        "钉钉 · 测试".into(),
        format!("借用申请\r\n[{url}]({url})\r\n预计明日归还"),
    );
    assert_eq!(body(&row), "借用申请\n预计明日归还");
    let md = markdown("示例", std::slice::from_ref(&row));
    let doc = word::build("示例", std::slice::from_ref(&row)).unwrap();
    for bytes in [md, doc] {
        let s = String::from_utf8_lossy(&bytes);
        assert!(s.contains("借用申请") && s.contains("预计明日归还"));
        assert!(!s.contains(url));
    }
    row.1 = "Codex · 测试".into();
    assert!(body(&row).contains(url));
}

fn synthetic() -> Vec<Row> {
    vec![
        ("2026-12-24 12:34".into(),"钉钉 · 测试 <A&B>".into(),
        format!("第一行中文 Mixed English\r\n第二行\n\n~~~\n![原样](https://example.invalid/image)\n{}\n{}\n{}\n结束标记", "abcdefghij".repeat(120), (0x4e00..0x4f10).filter_map(char::from_u32).collect::<String>(), "重复行\n".repeat(90))),
        ("2026-12-24 13:30".into(),"任务".into(),"最后一条\u{0}工作记录".into())
    ]
}

#[test]
fn formats_and_existing_files() {
    let dir = std::env::temp_dir().join(format!(
        "shanhe-diary-test-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let rows = synthetic();
    let save = |format| write(&dir, format, "2026-12-24", "2026-12-24", &rows).unwrap();
    let md = save("md");
    let content = fs::read_to_string(&md).unwrap();
    assert!(content.contains("~~~~\n第一行中文 Mixed English\n第二行\n\n~~~"));
    assert!(content.contains("最后一条□工作记录"));
    fs::write(&md, b"existing").unwrap();
    let copy = save("md");
    assert_ne!(md, copy);
    assert_eq!(fs::read(&md).unwrap(), b"existing");
    let word = save("docx");
    let doc = fs::read(&word).unwrap();
    assert!(doc.starts_with(b"PK\x03\x04"));
    let xml = String::from_utf8_lossy(&doc);
    assert!(xml.contains("&lt;A&amp;B&gt;") && xml.contains("<w:br/>"));
    let pdf = save("pdf");
    let data = fs::read_to_string(&pdf).unwrap();
    assert!(data.starts_with("%PDF-1.5") && data.ends_with("%%EOF\n"));
    assert!(data.matches("/Type /Page ").count() >= 3);
    assert!(data.matches("/ToUnicode ").count() >= 3);
    assert!(data.contains("<5DE5>"));
    assert_eq!(fs::read_dir(&dir).unwrap().count(), 4);
    for p in [md, copy, word, pdf] {
        fs::remove_file(p).unwrap();
    }
    fs::remove_dir(dir).unwrap();
}

#[test]
fn rejects_invalid_inputs() {
    let dir = std::env::temp_dir();
    let rows = synthetic();
    assert!(valid_date("2024-02-29"));
    assert!(!valid_date("2026-02-29"));
    assert!(write(&dir, "md", "2026-12-25", "2026-12-24", &rows).is_err());
    assert!(write(&dir, "md", "../bad", "2026-12-24", &rows).is_err());
    assert!(write(&dir, "pdf", "2026-12-24", "2026-12-24", &[]).is_err());
    assert!(write(&dir, "../html", "2026-12-24", "2026-12-24", &rows).is_err());
    assert!(write(
        Path::new(r"\\server\share"),
        "docx",
        "2026-12-24",
        "2026-12-24",
        &rows
    )
    .is_err());
}

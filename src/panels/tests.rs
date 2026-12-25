use super::*;

// Window classes belong to the process, even when Rust runs tests on different threads.
pub(super) unsafe fn register_test_panels() -> windows::core::Result<()> {
    static CLASSES: std::sync::OnceLock<windows::core::Result<()>> = std::sync::OnceLock::new();
    CLASSES.get_or_init(|| Panels::register()).clone()
}

#[test]
fn board_cache_distinguishes_zero_from_missing() {
    let mut panels = Panels::default();
    assert_eq!(panels.board(), 3);
    for n in 0..=3 {
        panels.board_cache = Some(n);
        assert_eq!(panels.board(), n);
    }
}

#[test]
#[ignore = "reads only the designated P1 v1.1 synthetic acceptance database"]
fn archive_stage_panel() -> Result<()> {
    check_stage_panel("archive-test-desktop_p1_stage_01")
}

#[test]
#[ignore = "read only the designated P1 v1.2 mock journal"]
fn archive_v12_stage_panel() -> Result<()> {
    check_stage_panel("archive-test-desktop_p1_v12_stage_01")
}

fn check_stage_panel(profile: &str) -> Result<()> {
    let run_id = std::env::var("SHANHE_P1_TEST_RUN")?;
    ensure!(
        run_id.len() == 32 && run_id.bytes().all(|b| b.is_ascii_hexdigit()),
        "invalid test directory"
    );
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("out/archive-checks")
        .join(format!("p1-https-{run_id}"));
    let path = dir.join(profile).join(crate::journal_sync::FILE);
    let db = Archive::reader(&path)?;
    let seq = db
        .committed()?
        .ok_or_else(|| anyhow::anyhow!("no baseline"))?
        .seq;
    let counts = match seq {
        29 => [9, 6, 1, 1, 1],
        34 => [11, 7, 2, 1, 1],
        36 => [12, 7, 2, 1, 2],
        40 => [14, 7, 2, 1, 4],
        42 => [15, 7, 2, 2, 4],
        52 | 53 => [17, 9, 2, 2, 4],
        _ => anyhow::bail!("unexpected test phase"),
    };
    ensure!(
        db.committed()?
            .is_some_and(|p| p.epoch == std::env::var("SHANHE_P1_EPOCH").unwrap_or_default()),
        "unexpected stage position"
    );
    ensure!(
        db.all("messages")?.iter().all(|m| m["message_id"]
            .as_str()
            .is_some_and(|id| id.starts_with("msg_stage_"))),
        "stage only"
    );
    unsafe {
        let _ = windows::Win32::UI::HiDpi::SetProcessDpiAwarenessContext(
            windows::Win32::UI::HiDpi::DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
        );
        register_test_panels()?;
        let root = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("STATIC"),
            None,
            WS_POPUP,
            0,
            0,
            640,
            480,
            None,
            None,
            GetModuleHandleW(None)?,
            None,
        )?;
        let mut p = Pane::build_with_journal(root, None, false, None, Some(&path))?;
        p.set(HELP, "隔离联调    /    只读    ·    已同步到本机")?;
        for (index, count) in counts.into_iter().enumerate() {
            p.act(VIEW + index)?;
            ensure!(
                string(p.ctrl(STATUS)) == format!("共 {count} 条记录"),
                "wrong filter {index}"
            );
            let body = string(p.ctrl(BODY));
            ensure!(
                !body.contains("FILE_STAGE_") && !body.contains("$MEDIA_STAGE_"),
                "internal reference visible"
            );
            if index == 0 {
                ensure!(
                    body.contains("参考v1.pdf")
                        && body.contains("参考v2.pdf")
                        && body.contains("回复失败"),
                    "missing entries"
                );
                capture(p.h, &dir.join(format!("journal-stage-{seq}.bmp")), false)?;
            }
            if seq >= 42 {
                let matches = body.matches("v1.2成功回复幂等重放测试").count();
                ensure!(
                    matches == usize::from(index == 0 || index == 3)
                        && !body.contains("ra_c573")
                        && !body.contains("MOCK_TASK_")
                        && !body.contains("v12-idem-success-c6"),
                    "success displayed incorrectly"
                );
                if index == 3 {
                    capture(p.h, &dir.join(format!("journal-sent-{seq}.bmp")), false)?;
                }
            }
            if seq >= 34 && index == 4 {
                let failed = db.filtered_timeline("", "", Origin::Failed, 100, 0)?;
                ensure!(
                    failed.len() == count
                        && failed
                            .iter()
                            .filter(|r| r.key == "reply_logs/ra_leg_c9bbd6de8b8991a611c1c793")
                            .count()
                            == 1,
                    "unexpected failure history"
                );
                if seq >= 36 {
                    ensure!(
                        body.matches("v1.2无taskId失败回复测试").count() == 1
                            && !body.contains("ra_ca87")
                            && !body.contains("ra_leg_")
                            && !body.contains("MOCK_TASK_"),
                        "failure rendering"
                    );
                }
                capture(
                    p.h,
                    &dir.join(format!("journal-failure-history-{seq}.bmp")),
                    false,
                )?;
            }
        }
        if seq >= 52 {
            p.act(VIEW + 1)?;
            p.set(FIND, "示例待办测试群")?;
            p.act(FILTER)?;
            let body = string(p.ctrl(BODY));
            ensure!(
                string(p.ctrl(STATUS)) == "共 2 条记录"
                    && body.lines().any(|l| l.contains("11:25:00")
                        && l.contains("陈晨")
                        && l.contains("示例待办测试群甲"))
                    && body.lines().any(|l| l.contains("11:26:00")
                        && l.contains("周明")
                        && l.contains("示例待办测试群乙"))
                    && !body.contains("mock-gtask-")
                    && !body.contains("[sync:"),
                "task source results"
            );
            capture(
                p.h,
                &dir.join(format!("journal-todo-sources-{seq}.bmp")),
                false,
            )?;
            p.act(VIEW + 4)?;
        }
        if seq >= 40 {
            let text = "v1.2同秒同正文失败重试";
            p.set(FIND, text)?;
            p.act(FILTER)?;
            let body = string(p.ctrl(BODY));
            ensure!(
                string(p.ctrl(FIND)) == text
                    && string(p.ctrl(STATUS)) == "共 2 条记录"
                    && body.matches(text).count() == 2
                    && body.matches("21:10:00").count() == 2
                    && !body.contains("ra_")
                    && !body.contains("MOCK_TASK_"),
                "retry search"
            );
            capture(p.h, &dir.join(format!("journal-retries-{seq}.bmp")), false)?;
        }
        p.act(VIEW)?;
        p.set(FIND, "归档清单")?;
        p.act(FILTER)?;
        ensure!(
            string(p.ctrl(STATUS))
                == if seq == 29 {
                    "共 2 条记录"
                } else {
                    "共 3 条记录"
                }
                && string(p.ctrl(BODY)).contains("第 3 栏"),
            "missing appended message"
        );
        if seq >= 34 {
            let body = string(p.ctrl(BODY));
            ensure!(
                body.contains("归档清单_复核版.xlsx")
                    && body.contains("恢复演练记录.pdf")
                    && !body.contains("FILE_STAGE_"),
                "recovery attachments"
            );
        }
        capture(p.h, &dir.join(format!("journal-search-{seq}.bmp")), false)?;
        drop(p);
        DestroyWindow(root)?;
    }
    println!("PASS filters {counts:?}, ignored file, source masking, appended messages search, seq={seq}");
    Ok(())
}

#[test]
fn native_tools_round_trip() -> Result<()> {
    unsafe {
        let _ = windows::Win32::UI::HiDpi::SetProcessDpiAwarenessContext(
            windows::Win32::UI::HiDpi::DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
        );
        let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("out/panel-checks")
            .join(
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)?
                    .as_nanos()
                    .to_string(),
            );
        std::fs::create_dir_all(&dir)?;
        let path = dir.join("test.sqlite");
        register_test_panels()?;
        let root = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("STATIC"),
            None,
            WS_POPUP,
            0,
            0,
            640,
            480,
            None,
            None,
            GetModuleHandleW(None)?,
            None,
        )?;
        {
            let mut journal = Pane::build_window(root, None, false, None, None, true)?;
            let wait_for_result = |pane: &mut Pane| -> Result<()> {
                for _ in 0..400 {
                    pane.act(diary::POLL)?;
                    if string(pane.ctrl(STATUS)).starts_with("第 ") { return Ok(()); }
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
                anyhow::bail!("三源日记读取超时")
            };
            wait_for_result(&mut journal)?;
            let all=string(journal.ctrl(BODY));
            assert!(all.contains("Codex") && all.contains("Google Tasks") && all.contains("钉钉"));
            capture(journal.h,&dir.join("merged-journal.bmp"),false)?;
            journal.act(diary::FIRST+1)?;
            journal.set(FIND,"校对")?;
            journal.act(FILTER)?;
            journal.set(FIND,"示例项目")?;
            journal.act(FILTER)?;
            journal.act(diary::FIRST+2)?;
            wait_for_result(&mut journal)?;
            let current=string(journal.ctrl(BODY));
            assert!(current.contains("Codex") && !current.contains("Google Tasks"));
            journal.act(diary::FIRST+3)?;
            drop(journal);
        }
        {
            let mut desk = Pane::build_kind(root, None, false, Some(false))?;
            assert!(string(desk.ctrl(BODY)).contains("归档"));
            capture(desk.h, &dir.join("workbench.bmp"), false)?;
            desk.desk_act(LIST_B)?;
            assert!(string(desk.ctrl(BODY)).contains("后续安排"));
            desk.desk_act(VIEW + 2)?;
            assert!(string(desk.ctrl(BODY)).contains("未发送"));
            desk.desk_act(LIST_A)?;
            assert!(string(desk.ctrl(BODY)).contains("归档"));
            assert!(!string(desk.ctrl(BODY)).contains("未发送"));
            desk.desk_act(VIEW + 1)?;
            assert!(string(desk.ctrl(BODY)).contains("归档清单.xlsx"));
            assert!(!string(desk.ctrl(BODY)).contains("fileId"));
            desk.desk_act(VIEW + 2)?;
            assert!(string(desk.ctrl(BODY)).contains("未发送"));
            desk.desk_act(VIEW + 3)?;
            assert!(!string(desk.ctrl(BODY)).contains("未发送"));
            assert!(string(desk.ctrl(desk::ADDRESS)).is_empty());
            drop(desk);
            let path = dir.join(crate::journal_sync::FILE);
            let mut db = Archive::open(&path)?;
            let mut panel = Pane::build_with_journal(root, None, false, None, Some(&path))?;
            assert_eq!(string(panel.ctrl(STATUS)), "等待首轮同步");
            let load = |file: &str| -> Result<serde_json::Value> {
                Ok(serde_json::from_slice(&std::fs::read(
                    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                        .join("archive/tests/wire-v1.1")
                        .join(file),
                )?)?)
            };
            let first = load("01_snapshot_page1.json")?;
            db.p1_snapshot(None, &first)?;
            panel.refresh()?;
            assert_eq!(string(panel.ctrl(STATUS)), "等待首轮同步");
            db.p1_snapshot(
                first["next_cursor"].as_str(),
                &load("02_snapshot_page2.json")?,
            )?;
            panel.refresh()?;
            assert!(string(panel.ctrl(BODY)).contains("2026-"));
            assert!(!string(panel.ctrl(HELP)).contains("离线示例"));
            panel.set(FIND, "陈晨")?;
            panel.act(FILTER)?;
            for f in ["03_delta_page1.json", "04_delta_page2.json"] {
                db.p1_delta(&load(f)?)?;
            }
            panel.refresh()?;
            assert_eq!(string(panel.ctrl(FIND)), "陈晨");
            assert!(string(panel.ctrl(BODY)).contains("陈晨"));
            panel.set(FIND, "")?;
            panel.act(FILTER)?;
            assert_eq!(string(panel.ctrl(STATUS)), "共 8 条记录");
            panel.set(HELP, "隔离联调    /    只读    ·    已同步到本机")?;
            capture(panel.h, &dir.join("journal-isolated.bmp"), false)?;
            drop(panel);
            drop(db);
            let mut j = Pane::build(root, None, false)?;
            assert_eq!(string(j.ctrl(STATUS)), "共 8 条记录");
            assert!(string(j.ctrl(BODY)).contains("回复失败    ·    示例资料共享群"));
            assert!(string(j.ctrl(BODY)).contains("我 → 示例教务组群    ·    工作台回复"));
            assert!(!string(j.ctrl(BODY)).contains("cidEXAMPLE_"));
            assert!(string(j.ctrl(BODY)).contains("参考v1.pdf"));
            assert!(!string(j.ctrl(BODY)).contains("FILE_WIRE"));
            capture(j.h, &dir.join("journal.bmp"), false)?;
            for (i, n) in [8, 5, 1, 1, 1].into_iter().enumerate() {
                j.act(VIEW + i)?;
                assert_eq!(string(j.ctrl(STATUS)), format!("共 {n} 条记录"));
            }
            j.act(VIEW + 1)?;
            j.set(FIND, "PDF")?;
            j.act(FILTER)?;
            assert_eq!(string(j.ctrl(STATUS)), "共 2 条记录");
            assert!(string(j.ctrl(BODY)).contains("陈晨"));
            j.act(VIEW)?;
            j.set(FIND, "稍后核对附件")?;
            j.act(FILTER)?;
            assert_eq!(string(j.ctrl(STATUS)), "共 1 条记录");
            assert!(string(j.ctrl(BODY)).contains("回复失败"));
            // Go past the old 500-row ceiling and exercise the actual Win32 pager.
            use serde_json::json;
            let db = j.journal.as_mut().unwrap();
            let mut msg = db.get("messages", "msg_wire_006")?.unwrap();
            let pos = db.committed()?.unwrap();
            for batch in 0..5 {
                let start = pos.seq + batch * 100;
                let events = (1..=100)
                    .map(|n| {
                        let seq = start + n;
                        msg["message_id"] = json!(format!("paging_{seq:04}"));
                        msg["text_content"] = json!(format!("分页验证 {seq:04}"));
                        msg["create_time"] = json!("2026-12-23T22:00:00+08:00");
                        json!({"seq":seq,"event_type":"message.created","card_id":5,
                        "payload":{"message":msg,"card_patch":{"id":5,"change_seq":seq,
                        "last_message_at":msg["create_time"],"message_count":1+seq-pos.seq}}})
                    })
                    .collect::<Vec<_>>();
                db.p1_delta(&json!({"api_version":"1","mode":"delta","has_more":batch<4,
                    "epoch_id":pos.epoch,"after_cursor":format!("{}:{start}",pos.epoch),
                    "next_cursor":format!("{}:{}",pos.epoch,start+100),"events":events}))?;
            }
            j.set(FIND, "")?;
            j.act(FILTER)?;
            for _ in 0..25 {
                j.act(LIST_B)?;
            }
            assert_eq!(string(j.ctrl(STATUS)), "第 26 页 · 8 条");
            assert!(string(j.ctrl(BODY)).contains("分页验证 0524"));
            assert!(!j.more);
            j.act(LIST_A)?;
            assert_eq!(j.offset, 480);
            j.act(VIEW + 4)?;
            assert_eq!(j.offset, 0);
            assert_eq!(string(j.ctrl(STATUS)), "共 1 条记录");
        }
        {
            let file = dir.join(crate::task_sync::FILE);
            let mut isolated = Pane::build(root, Some(&file), true)?;
            assert_eq!(isolated.tasks.as_ref().unwrap().total, None);
            assert_eq!(isolated.send(LIST, LB_GETCOUNT, 0, 0), 0);
            assert!(isolated.act(NEW).is_err());
            assert!(shanhe_archive::tasks::Store::open(&file)?
                .lists()?
                .is_empty());
        }
        {
            let file = dir.join(crate::isolation::PROD_TASK_FILE);
            {
                let t = Pane::build(root, Some(&file), true)?;
                assert_eq!(t.send(LIST, LB_GETCOUNT, 0, 0), 0);
                assert!(t.tasks.as_ref().unwrap().readonly);
                assert!(string(t.ctrl(HELP)).contains("正式只读"));
            }
            // Populate only this temporary fixture, never the real profile.
            drop(shanhe_archive::tasks::Store::preview(&file)?);
            let mut t = Pane::build(root, Some(&file), true)?;
            t.tasks.as_mut().unwrap().connected = true;
            t.refresh()?;
            assert_eq!(t.tasks.as_ref().unwrap().total, Some(3));
            for action in [NEW, PIN, SAVE, SHARE, REMOVE, LIST_B] {
                t.act(action)?;
                assert!(!t.task_editing());
                assert!(
                    !windows::Win32::UI::Input::KeyboardAndMouse::IsWindowEnabled(t.ctrl(action))
                        .as_bool()
                );
            }
            t.act(VIEW + 5)?;
            assert_eq!(t.send(LIST, LB_GETCOUNT, 0, 0), 1);
            assert_eq!(
                shanhe_archive::tasks::Store::open(&file)?.queue_counts()?,
                (0, 0)
            );
        }
        {
            // A local fixture reproduces the last two completions with no transport.
            let file = dir.join(crate::isolation::PROD_RW_FILE);
            drop(shanhe_archive::tasks::Store::preview(&file)?);
            {
                let mut t = Pane::build(root, Some(&file), true)?;
                t.tasks.as_mut().unwrap().connected = true;
                t.tasks.as_mut().unwrap().toggle(1)?;
                t.refresh()?;
                assert_eq!(t.send(LIST, LB_GETCOUNT, 0, 0), 2);
                t.act(SHARE)?;
                t.act(SHARE)?;
                assert_eq!(t.send(LIST, LB_GETCOUNT, 0, 0), 0);
                assert_eq!(string(t.ctrl(BIN)), "—");
                capture(t.h, &dir.join("task-last-completed.bmp"), false)?;
                // Force the original empty button caption through WM_DRAWITEM.
                t.set(BIN, "")?;
                capture(t.h, &dir.join("task-empty-caption.bmp"), false)?;
                t.act(VIEW + 5)?;
                assert_ne!(string(t.ctrl(BIN)), "—");
                t.set(FIND, "no-match-715")?;
                t.act(FILTER)?;
                assert_eq!(string(t.ctrl(BIN)), "—");
                capture(t.h, &dir.join("task-empty-filter.bmp"), false)?;
            }
            let mut reopened = Pane::build(root, Some(&file), true)?;
            reopened.refresh()?;
            assert_eq!(reopened.send(LIST, LB_GETCOUNT, 0, 0), 0);
            assert_eq!(
                shanhe_archive::tasks::Store::open(&file)?.queue_counts()?,
                (2, 0)
            );
            capture(reopened.h, &dir.join("task-empty-reopened.bmp"), false)?;
        }
        {
            let file = dir.join("offline-tasks.sqlite");
            let mut t = Pane::build(root, Some(&file), true)?;
            t.tasks.as_mut().unwrap().day = Some("2026-12-23".into());
            t.refresh()?;
            capture(t.h, &dir.join("tasks.bmp"), false)?;
            for (filter, expected) in [3, 0, 0, 3, 0, 1].iter().enumerate() {
                t.act(VIEW + filter)?;
                assert_eq!(t.send(LIST, LB_GETCOUNT, 0, 0), *expected);
                assert_eq!(t.tasks.as_ref().unwrap().total, Some(3));
            }
            t.tasks.as_mut().unwrap().toggle(1)?;
            t.refresh()?;
            assert!(string(t.ctrl(STATUS)).ends_with('2'));
            t.act(VIEW + 5)?;
            assert_eq!(string(t.ctrl(TASK_TITLE)), "上周教研周报");
            t.set(FIND, "耗材")?;
            t.act(FILTER)?;
            assert!(string(t.ctrl(tasks::TIP)).contains("没有符合"));
            assert!(string(t.ctrl(STATUS)).ends_with('2'));
            t.act(NEW)?;
            t.set(TASK_TITLE, "补充实训记录")?;
            t.set(BODY, "整理上周材料")?;
            t.refresh()?;
            assert_eq!(string(t.ctrl(TASK_TITLE)), "补充实训记录");
            assert_eq!(string(t.ctrl(BODY)), "整理上周材料");
            t.set(TASK_DATE, "2026-02-29")?;
            assert!(t.act(SAVE).is_err());
            assert!(t.task_editing());
            t.set(TASK_DATE, "2026-12-23")?;
            t.tasks.as_mut().unwrap().choose("list_personal_02")?;
            t.set(BIN, "个人事务   ▾")?;
            assert_eq!(string(t.ctrl(BODY)), "整理上周材料");
            capture(t.h, &dir.join("task-edit.bmp"), false)?;
            t.act(SAVE)?;
            assert_eq!(t.tasks.as_ref().unwrap().total, Some(4));
            assert_eq!(string(t.ctrl(TASK_TITLE)), "补充实训记录");
            t.act(PIN)?;
            assert!(t.tasks.as_mut().unwrap().choose("list_work_01").is_err());
            t.set(TASK_TITLE, "更新实训记录")?;
            t.act(SAVE)?;
            capture(t.h, &dir.join("task-queue.bmp"), false)?;
            t.act(VIEW + 2)?;
            assert_eq!(string(t.ctrl(TASK_TITLE)), "更新实训记录");
            t.act(SHARE)?;
            assert_eq!(t.tasks.as_ref().unwrap().total, Some(3));
            t.act(VIEW + 5)?;
            assert_eq!(string(t.ctrl(TASK_TITLE)), "更新实训记录");
            t.act(SHARE)?;
            assert_eq!(t.tasks.as_ref().unwrap().total, Some(4));
            t.act(NEW)?;
            assert!(string(t.ctrl(BIN)).contains("个人事务"));
            t.act(REMOVE)?;
            t.tasks.as_mut().unwrap().toggle(0)?;
            t.refresh()?;
            let mut panels = Panels::default();
            panels.tools[2] = Some(t);
            assert_eq!(panels.board(), 2);
            assert!(panels.finish());
            assert_eq!(panels.board(), 2);
            assert_eq!(shanhe_archive::tasks::Store::cached_total(&file)?, Some(2));
            let mut restored = Pane::build(root, Some(&file), true)?;
            restored.tasks.as_mut().unwrap().day = Some("2026-12-23".into());
            restored.refresh()?;
            assert_eq!(string(restored.ctrl(TASK_TITLE)), "更新实训记录");
            assert_eq!(string(restored.ctrl(TASK_DATE)), "2026-12-23");
            restored.tasks.as_mut().unwrap().toggle(1)?;
            restored.refresh()?;
            assert_eq!(restored.tasks.as_ref().unwrap().total, Some(0));
            restored.tasks.as_mut().unwrap().toggle(0)?;
            restored.refresh()?;
            restored.act(SHARE)?;
            assert_eq!(restored.tasks.as_ref().unwrap().total, Some(1));
            restored.act(SHARE)?;
            assert_eq!(restored.tasks.as_ref().unwrap().total, Some(0));
            restored.act(VIEW + 5)?;
            restored.act(SHARE)?;
            assert_eq!(restored.tasks.as_ref().unwrap().total, Some(1));
        }
        let body = "下午整理教学检查表。\r\n下次教研活动讨论第三页的模板。";
        {
            let mut n = Pane::build(root, Some(&path), false)?;
            capture(n.h, &dir.join("notes-empty.bmp"), false)?;
            assert_eq!(
                GetWindowLongW(n.ctrl(BODY), GWL_STYLE) as u32 & WS_VSCROLL.0,
                0
            );
            n.set(BODY, &"长行测试\r\n".repeat(40))?;
            assert_ne!(
                GetWindowLongW(n.ctrl(BODY), GWL_STYLE) as u32 & WS_VSCROLL.0,
                0
            );
            assert_eq!(string(n.ctrl(theme::EMPTY)), "还没有随笔");
            let mut origin = POINT::default();
            let _ = ClientToScreen(n.h, &mut origin);
            let pos = LPARAM(
                (((origin.y + 24) as u16 as isize) << 16) | ((origin.x + 128) as u16 as isize),
            );
            assert_eq!(
                SendMessageW(n.h, WM_NCHITTEST, WPARAM(0), pos).0,
                HTCAPTION as isize
            );
            n.set(BODY, body)?;
            assert_eq!(
                GetWindowLongW(n.ctrl(BODY), GWL_STYLE) as u32 & WS_VSCROLL.0,
                0
            );
            n.flush(false)?;
            assert!(n.note.draft);
        }
        {
            let mut n = Pane::build(root, Some(&path), false)?;
            assert_eq!(string(n.ctrl(BODY)), body);
            n.act(PIN)?;
            n.act(SAVE)?;
            assert!(n.book.as_ref().unwrap().for_summary()?.is_empty());
            capture(n.h, &dir.join("notes.bmp"), false)?;
            n.act(SHARE)?;
            assert_eq!(n.book.as_ref().unwrap().for_summary()?, vec![body]);
            n.act(REMOVE)?;
            assert!(n.rows.is_empty());
            n.act(BIN)?;
            assert_eq!(n.rows.len(), 1);
            capture(n.h, &dir.join("notes-bin.bmp"), false)?;
            n.send(LIST, LB_SETCURSEL, 0, 0);
            n.act(LIST)?;
            assert_eq!(string(n.ctrl(BODY)), body);
            n.act(REMOVE)?;
            n.act(BIN)?;
            assert_eq!(n.rows.len(), 1);
            n.set(FIND, "不存在")?;
            n.act(FILTER)?;
            assert!(n.rows.is_empty());
            assert_eq!(string(n.ctrl(theme::EMPTY)), "没有匹配的随笔");
            // Exercise the new chrome using the same deferred close path as Alt+F4.
            let hwnd = n.h;
            let mut msg = MSG::default();
            n.send(theme::EXIT, BM_CLICK, 0, 0);
            assert!(PeekMessageW(&mut msg, hwnd, WM_CLOSE, WM_CLOSE, PM_REMOVE).as_bool());
            DispatchMessageW(&msg);
            assert!(PeekMessageW(&mut msg, hwnd, CLOSE, CLOSE, PM_REMOVE).as_bool());
            let mut panels = Panels::default();
            panels.tools[0] = Some(n);
            panels.dispatch(&msg);
            assert!(!IsWindow(hwnd).as_bool());
        }
        let mut page = crate::diagnostics::Page::new()?;
        let feed = crate::bridge::Feed::default();
        let mut live = crate::diagnostics::Live::default();
        page.refresh(live, &feed);
        live.scene.conditions.locked = true;
        page.refresh(live, &feed);
        let mut group = Panels::default();
        let mut event = MSG::default();
        event.hwnd = page.h;
        event.message = WM_KEYDOWN;
        event.wParam = WPARAM(27);
        group.diag = Some(page);
        assert!(group.diagnostic_event(&event, live, &feed));
        assert!(group.diag.is_none());
        assert!(!IsWindow(event.hwnd).as_bool());
        DestroyWindow(root)?;
        println!("Native panel checks: {}", dir.display());
    }
    Ok(())
}

#[test]
fn approval_fixture_window() -> Result<()> {
    use crate::isolation::{Area,Profile};
    let out=PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("out/panel-checks/approval-031");
    std::fs::create_dir_all(&out)?;
    let dir=std::env::temp_dir().join(format!("approval-fixture-{}-{}",std::process::id(),std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)?.as_nanos()));
    std::fs::create_dir(&dir)?;
    let profile=Profile::readonly(&dir,Area::Archive)?;
    drop(Archive::open(&profile.path)?);
    let db=rusqlite::Connection::open(&profile.path)?;
    unsafe{
        let _=windows::Win32::UI::HiDpi::SetProcessDpiAwarenessContext(windows::Win32::UI::HiDpi::DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        register_test_panels()?;
        let root=CreateWindowExW(WINDOW_EX_STYLE(0),w!("STATIC"),None,WS_POPUP,0,0,640,480,None,None,GetModuleHandleW(None)?,None)?;
        let mut pane=Pane::build_with_journal(root,None,false,Some(true),Some(&profile.path))?;
        let wait=|p:&mut Pane|->Result<String>{
            for _ in 0..300 {
                p.desk_act(desk::POLL)?;
                let v=string(p.ctrl(BODY));
                if !v.starts_with("正在读取"){return Ok(v);}
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            anyhow::bail!("等待审批卡片超时")
        };
        assert!(wait(&mut pane)?.contains("尚未就绪"));
        db.execute_batch(r#"
          INSERT INTO progress VALUES('live','fixture','ok',1,NULL);
          INSERT INTO records VALUES
          (0,'cards','1','{"id":1,"title":"核对课表","status":"pending","summary":"请核对课表。"}'),
          (0,'cards','2','{"id":2,"title":"实训室开放日安排","org_name":"示例学校","conversation_title":"教研活动组","status":"pending","summary":"请确认周五下午的开放时段，并核对两间实训室的设备清单。","draft_reply":"收到，我会在周四前核对设备清单并反馈可用时段。","last_message_at":"2026-12-24T13:30:00+08:00"}'),
          (0,'cards','3','{"id":3,"status":"ignored"}'),
          (0,'cards','4','{"id":4,"status":"pending","deleted":true}'),
          (1,'cards','5','{"id":5,"status":"pending"}'),
          (2,'cards','6','{"id":6,"status":"pending"}'),
          (0,'messages','a','{"card_id":2,"sender":"示例教师","create_time":"2026-12-24T13:30:00+08:00","text_content":"请确认周五开放时间。"}'),
          (2,'messages','b','{"card_id":2,"text_content":"不可显示的旧世代"}');
        "#)?;
        db.execute_batch(r#"
            UPDATE records SET body=json_set(body,'$.profile_id','demo','$.org_name','示例学校','$.conversation_id','demo-group','$.conversation_type','group','$.change_seq',1,'$.updated_at','2026-12-24T13:30:00+08:00') WHERE stage=0 AND kind='cards';
            UPDATE records SET body=json_set(body,'$.is_self',json('false'),'$.profile_id','demo','$.org_name','示例学校','$.conversation_id','demo-group','$.sender_open_dingtalk_id','demo-user','$.id',10,'$.message_id','a') WHERE stage=0 AND kind='messages';
            INSERT INTO records VALUES
            (0,'messages','z','{"card_id":2,"sender":"另一位教师","sender_open_dingtalk_id":"user-2","profile_id":"demo","org_name":"示例学校","conversation_id":"demo-group","id":2,"is_self":false,"create_time":"2026-12-24T13:30:00+08:00","text_content":"周五下午有安排吗？"}'),
            (0,'messages','self','{"card_id":2,"sender":"我","profile_id":"demo","org_name":"示例学校","conversation_id":"demo-group","id":11,"is_self":true,"create_time":"2026-12-24T13:30:00+08:00","text_content":"我先核对一下。"}'),
            (0,'messages','oa','{"card_id":1,"sender":"OA审批助手","sender_open_dingtalk_id":"app","profile_id":"demo","org_name":"示例学校","conversation_id":"oa","id":1,"is_self":false,"create_time":"2026-12-23T12:00:00+08:00","text_content":"申请人：示例教师"}');
            UPDATE records SET body=json_set(body,'$.conversation_title','OA审批助手','$.conversation_type','direct','$.conversation_id','oa') WHERE stage=0 AND kind='cards' AND key='1';
        "#)?;
        pane.archive_status(Some(2),"已同步",true)?;
        let first=wait(&mut pane)?;
        assert!(first.contains("开放日") && !first.contains("收到"));
        assert!(string(pane.ctrl(STATUS)).contains("1 / 2"));
        capture(pane.h,&out.join("summary.bmp"),false)?;
        pane.desk_act(VIEW+1)?;
        let raw=string(pane.ctrl(BODY));
        assert!(raw.contains("周五开放时间") && !raw.contains("旧世代"));
        capture(pane.h,&out.join("original.bmp"),false)?;
        pane.desk_act(VIEW+2)?;
        assert!(string(pane.ctrl(BODY)).starts_with("收到"));
        pane.set(BODY,"已确认周五下午开放，设备清单会在周四前反馈。")?;
        pane.archive_status(Some(2),"已同步",true)?;
        assert!(string(pane.ctrl(BODY)).starts_with("已确认"));
        capture(pane.h,&out.join("draft.bmp"),false)?;
        pane.desk_act(LIST_B)?;
        assert!(wait(&mut pane)?.contains("核对课表"));
        pane.desk_act(LIST_A)?;
        wait(&mut pane)?;
        pane.desk_act(VIEW+2)?;
        assert!(string(pane.ctrl(BODY)).starts_with("已确认"));
        pane.desk_act(VIEW+3)?;
        wait(&mut pane)?;
        pane.archive_status(None,"离线",true)?;
        assert!(wait(&mut pane)?.contains("开放日"));
        assert!(string(pane.ctrl(HELP)).contains("离线"));
        pane.archive_status(Some(2),"已同步",true)?;
        wait(&mut pane)?;
        let response=|p:&mut Pane|->Result<String>{
            for _ in 0..400{
                p.desk_act(desk::POLL)?;
                if !p.desk_submitting(){return wait(p);}
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            anyhow::bail!("模拟提交超时")
        };
        let first_card=pane.test_card();
        assert_eq!(first_card["_epoch"],"fixture");
        assert_eq!(first_card["_message_ids"],serde_json::json!(["z","a","self"]));
        assert_eq!(first_card["_sender_message_id"],"a");
        assert_eq!(first_card["_sender_id"],"demo-user");
        assert_eq!(first_card["_sender"],"示例教师");
        pane.desk_act(desk::REPLY)?;
        pane.set(BODY,&"字".repeat(4001))?;
        pane.desk_act(desk::REPLY)?;
        assert!(string(pane.ctrl(HINT)).contains("4000"));
        let edited="已确认周五下午开放。请于周四前核对设备清单。";
        pane.set(BODY,edited)?;
        pane.desk_act(desk::REPLY)?;
        assert!(string(pane.ctrl(BODY)).contains("群聊「教研活动组」"));
        capture(pane.h,&out.join("reply-review.bmp"),false)?;
        assert!(pane.suspend_desk());
        pane.desk_act(desk::CONFIRM)?;
        assert!(!pane.desk_submitting());
        pane.resume_desk();
        assert_eq!(string(pane.ctrl(BODY)),edited);
        pane.desk_act(desk::REPLY)?;
        pane.mock_decision(Err("模拟失败，未提交".into()));
        pane.desk_act(desk::CONFIRM)?;
        pane.desk_act(desk::CONFIRM)?;
        pane.desk_act(LIST_B)?;
        assert!(pane.desk_submitting());
        assert_eq!(response(&mut pane)?,edited);
        assert!(string(pane.ctrl(HINT)).contains("模拟失败"));
        pane.desk_act(desk::REPLY)?;
        pane.mock_decision(Ok("模拟回复成功".into()));
        pane.desk_act(desk::CONFIRM)?;
        assert!(response(&mut pane)?.contains("核对课表"));
        pane.archive_status(Some(2),"已同步",true)?;
        assert!(wait(&mut pane)?.contains("核对课表"));
        assert!(crate::decision::recipient(&pane.test_card()).is_none());
        pane.desk_act(desk::REPLY)?;
        assert!(string(pane.ctrl(HINT)).contains("不能直接回复"));
        capture(pane.h,&out.join("oa.bmp"),false)?;
        pane.desk_act(desk::TODO)?;
        pane.set(BODY,&"字".repeat(201))?;
        pane.desk_act(desk::TODO)?;
        assert!(string(pane.ctrl(HINT)).contains("200"));
        pane.set(BODY,"核对周五实训课表")?;
        pane.desk_act(desk::TODO)?;
        assert!(string(pane.ctrl(BODY)).contains("核对周五实训课表"));
        capture(pane.h,&out.join("todo-review.bmp"),false)?;
        pane.mock_decision(Ok("模拟转待办成功".into()));
        pane.desk_act(desk::CONFIRM)?;
        assert!(response(&mut pane)?.contains("暂无待处理"));
        db.execute_batch("UPDATE records SET body=json_set(body,'$.change_seq',2) WHERE kind='cards' AND stage=0 AND key='2'")?;
        pane.archive_status(Some(1),"已同步",true)?;
        assert!(wait(&mut pane)?.contains("开放日"));
        pane.desk_act(desk::IGNORE)?;
        assert!(string(pane.ctrl(BODY)).contains("不代表同意"));
        capture(pane.h,&out.join("ignore-review.bmp"),false)?;
        pane.desk_act(desk::CANCEL)?;
        assert!(!pane.desk_submitting());
        pane.desk_act(desk::IGNORE)?;
        db.execute_batch("UPDATE records SET body=json_set(body,'$.change_seq',3) WHERE kind='cards' AND stage=0 AND key='2'")?;
        pane.mock_decision(Ok("模拟忽略成功".into()));
        pane.desk_act(desk::CONFIRM)?;
        response(&mut pane)?;
        assert!(string(pane.ctrl(HINT)).contains("已变化"));
        pane.desk_act(desk::REFRESH)?;
        wait(&mut pane)?;
        pane.desk_act(desk::IGNORE)?;
        pane.mock_decision(Ok("模拟忽略成功".into()));
        pane.desk_act(desk::CONFIRM)?;
        assert!(response(&mut pane)?.contains("暂无待处理"));
        db.execute_batch("UPDATE records SET body=json_set(body,'$.status' ,'ignored') WHERE stage=0 AND kind='cards'")?;
        pane.archive_status(Some(0),"已同步",true)?;
        assert!(wait(&mut pane)?.contains("当前没有"));
        capture(pane.h,&out.join("empty.bmp"),false)?;
        drop(pane);
        DestroyWindow(root)?;
    }
    drop(db);
    drop(profile);
    std::fs::remove_dir_all(dir)?;
    Ok(())
}

use super::*;
use rusqlite::Connection;
use std::time::{SystemTime, UNIX_EPOCH};

#[test]
fn daily_recap_keeps_sources_order_changes_and_day_boundary() {
    let msg = |time: &str, mine: bool, text: &str| Message {
        id: format!("mock-{time}-{mine}"),
        contact: "person-key".into(),
        name: "虚构联系人".into(),
        day: "2027-01-02".into(),
        time: time.into(),
        mine,
        text: text.into(),
        work: false,
    };
    let mut old = msg("23:58", true, "昨天的事情");
    old.day = "2027-01-01".into();
    let chat = Conversation::load(
        vec![
            msg("19:42", true, "今天取消，不用等我"),
            msg("19:12", false, "今晚一起去散步？"),
            msg("09:12", true, "好的，下午见"),
            msg("09:12", false, "请记得带上相册"),
            msg("09:11", true, "早上好！"),
            old,
        ],
        None,
        None,
    );
    let s = recap::render(&chat);
    assert!(s.contains("09:12    对方") && s.contains("09:12    我方"));
    assert!(s.find("请记得带上相册").unwrap() < s.find("好的，下午见").unwrap());
    assert!(s.contains("19:12 – 19:42") && s.contains("今天取消，不用等我"));
    assert_eq!(s.matches("关键原话").count(), 2);
    assert!(s.contains("主题") && s.contains("待核实"));
    for absent in ["早上好", "昨天的事情", "已约定", "person-key", "mock-"] {
        assert!(!s.contains(absent));
    }
    let greetings = Conversation::load(vec![msg("12:00", true, "谢谢！")], None, None);
    assert!(recap::render(&greetings).contains("暂无可摘录"));
    assert!(recap::render(&Conversation::default()).contains("暂无"));
    let busy = Conversation::load(
        (0..12)
            .rev()
            .map(|i| {
                msg(
                    "12:00",
                    i % 2 == 0,
                    match i {
                        0 => "明天去看展览吗？",
                        6 => "明天取消",
                        10 => "等你消息",
                        11 => "我再看看",
                        _ => "其他内容",
                    },
                )
            })
            .collect(),
        None,
        None,
    );
    let s = recap::render(&busy);
    assert!(s.contains("明天取消") && s.contains("等你消息") && s.contains("我再看看"));
    assert!(s.contains('…') && !s.contains("其他内容"));
    let long = Conversation::load(vec![msg("17:30", false, &"🌲".repeat(200))], None, None);
    assert!(recap::render(&long).contains(&format!("{}…", "🌲".repeat(96))));
}

#[test]
fn validates_optional_dates_and_stable_message_selection() -> Result<()> {
    assert_eq!(date("  ")?, None);
    assert_eq!(date(" 2028-02-29 ")?.as_deref(), Some("2028-02-29"));
    for s in [
        "2026-02-29",
        "2027-2-9",
        "2028-02-30",
        "0000-01-02",
        "2028-13-01",
        "２０２６",
    ] {
        assert!(date(s).is_err());
    }
    let row = |id: &str, day: &str| Message {
        id: id.into(),
        contact: "p".into(),
        name: "同名".into(),
        day: day.into(),
        time: "12:34".into(),
        text: "同文".into(),
        mine: false,
        work: false,
    };
    let chat = Conversation::load(
        vec![
            row("a", "2026-11-02"),
            row("b", "2026-11-01"),
            row("c", "2026-11-01"),
        ],
        Some("2026-11-01"),
        Some("c"),
    );
    assert_eq!(chat.current().unwrap().id, "c");
    let chat = Conversation::load(
        vec![row("a", "2026-11-02"), row("b", "2026-11-01")],
        Some("2026-11-01"),
        Some("c"),
    );
    assert!(chat.current().is_none());
    Ok(())
}

struct Temporary(PathBuf);
impl Drop for Temporary {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
struct Invisible(HWND);
impl Drop for Invisible {
    fn drop(&mut self) {
        unsafe {
            let _ = DestroyWindow(self.0);
        }
    }
}
impl Invisible {
    unsafe fn ctl(&self, id: usize) -> HWND {
        GetDlgItem(self.0, id as i32).unwrap()
    }
    unsafe fn notify(&self, id: usize, code: u32) {
        SendMessageW(
            self.0,
            WM_COMMAND,
            WPARAM(id | ((code as usize) << 16)),
            LPARAM(self.ctl(id).0 as _),
        );
    }
    unsafe fn button(&self, id: usize) {
        self.notify(id, 0);
        assert!(!IsWindowVisible(self.0).as_bool());
    }
    unsafe fn choose(&self, id: usize, i: usize) {
        let combo = matches!(id, DAY | LIST);
        let message = if combo { CB_SETCURSEL } else { LB_SETCURSEL };
        assert!(SendMessageW(self.ctl(id), message, WPARAM(i), LPARAM(0)).0 >= 0);
        self.notify(id, if combo { CBN_SELCHANGE } else { LBN_SELCHANGE });
    }
    unsafe fn label(&self, id: usize) -> String {
        native::text(self.ctl(id))
    }
    unsafe fn edit(&self, id: usize, s: &str) -> Result<()> {
        SetWindowTextW(self.ctl(id), &HSTRING::from(s))?;
        Ok(())
    }
}
fn state<T>(read: impl FnOnce(&Pane) -> T) -> T {
    PANEL.with(|cell| read(cell.borrow().as_ref().unwrap()))
}

// The owner is null and the top-level window never receives ShowWindow.
// Messages are sent only to the private HWND. No global input, desktop,
// account, CLI, collector or remote task service is involved.
#[test]
fn hidden_native_private_chat_roundtrip() -> Result<()> {
    let root = std::env::temp_dir().join(format!(
        "shanhe-local-chat-{}-{}",
        std::process::id(),
        SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos()
    ));
    std::fs::create_dir(&root)?;
    let _cleanup = Temporary(root.clone());
    let path = root.join("fictional.sqlite");
    let tasks = root.join("tasks-rw.sqlite");
    let mut db = Store::open(&path)?;
    assert!(!db.enabled()?);
    crate::wechat::seed(&mut db)?;
    let people = db.contacts()?;
    let work = people
        .iter()
        .find(|c| c.name == "示例甲")
        .unwrap()
        .id
        .clone();
    let other = people.iter().find(|c| c.name == "小明").unwrap().id.clone();
    let fx = Connection::open(&path)?;
    fx.execute(
        "UPDATE messages SET day='2027-01-02' WHERE contact=?",
        [&work],
    )?;
    fx.execute("INSERT INTO contacts(peer,name,work,followed,resume,latest) VALUES('mock-colleague','示例乙',1,1,0,0)",[])?;
    fx.execute("INSERT INTO messages(contact,seq,stamp,name,day,clock,body,mine,work) VALUES(?,44,1,'示例甲','2027-01-01','08:00','前日示例',0,1)",[&work])?;
    fx.execute(
        "UPDATE messages SET day='2027-01-02',
        clock=CASE mine WHEN 1 THEN '09:18' ELSE '09:12' END,
        body=CASE mine WHEN 1 THEN '好，我来订票。' ELSE '周末一起去看摄影展吗？' END
        WHERE contact=?",
        [&other],
    )?;
    fx.execute(
        "INSERT INTO messages(contact,seq,stamp,name,day,clock,body,mine,work) VALUES
        (?1,60,4000000000,'小明','2027-01-02','15:24','周六下午有事，改到周日上午可以吗？',0,0),
        (?1,61,4000000010,'小明','2027-01-02','15:28','我先看看余票，晚上回复你。',1,0)",
        [&other],
    )?;
    let _local_tasks = shanhe_archive::tasks::Store::preview(&tasks)?;
    let conn = Connection::open(&tasks)?;
    conn.execute_batch("CREATE TABLE sandbox(k,client,origin)")?;
    conn.execute(
        "INSERT INTO sandbox VALUES(1,'desktop_demo_tasks_rw_01',?)",
        [crate::isolation::PROD],
    )?;
    unsafe {
        let win = Invisible(open(HWND::default(), &path, Some(&tasks), false, false)?);
        assert!(!IsWindowVisible(win.0).as_bool());
        assert_eq!(state(|p| p.contacts.len()), 3);
        win.button(RECORD);
        assert!(win.label(INFO).contains("未加密") && !db.enabled()?);
        win.button(CANCEL);
        assert!(!db.enabled()?);
        win.button(RECORD);
        win.button(ACCEPT);
        assert!(db.enabled()?);
        win.button(RECORD);
        win.button(ACCEPT);
        assert!(!db.enabled()?);
        win.choose(
            PEOPLE,
            state(|p| p.contacts.iter().position(|c| c.id == work).unwrap()),
        );
        assert_eq!(state(|p| p.chat.visible.len()), 2);
        assert!(win.label(DETAIL).starts_with('我'));
        if let Some(base) = std::env::var_os("SHANHE_WECHAT_PROOF") {
            crate::panels::capture(win.0, &PathBuf::from(base).join("chat.bmp"), false)?;
        }
        win.button(RECAP);
        assert!(win.label(RECAP_BODY).contains("周一一起核对课程表"));
        win.button(TASK);
        assert!(state(|p| p.draft.is_none()));
        win.choose(DAY, 1);
        assert!(win.label(RECAP_BODY).contains("前日示例"));
        assert!(!win.label(RECAP_BODY).contains("课程表"));
        win.button(ORIGINAL);
        assert!(win.label(SUMMARY).contains("2027-01-01"));
        assert_eq!(win.label(BODY), "前日示例");
        win.choose(DAY, 0);
        win.choose(ROWS, 1);
        let selected = state(|p| p.chat.selected.clone().unwrap());
        assert_eq!(win.label(BODY), "周一一起核对课程表");
        win.button(RECAP);
        fx.execute(
            "UPDATE contacts SET name='示例甲',latest=9999999999 WHERE id=?",
            [&other],
        )?;
        fx.execute("INSERT INTO messages(contact,seq,stamp,name,day,clock,body,mine,work) VALUES(?,55,9999999999,'示例甲','2027-01-02','17:00','新消息',0,1)",[&work])?;
        win.button(REFRESH);
        assert!(state(|p| p.recap));
        assert!(win.label(RECAP_BODY).contains("新消息"));
        win.button(ORIGINAL);
        assert!(win.label(RECAP_BODY).is_empty());
        assert_eq!(state(|p| p.person.clone().unwrap()), work);
        assert!(win.label(NAME).contains(&work[..6]));
        assert_eq!(state(|p| p.index(ROWS)), Some(2));
        assert_eq!(state(|p| p.chat.selected.clone().unwrap()), selected);
        assert_eq!(win.label(BODY), "周一一起核对课程表");
        win.button(CLASSIFY);
        win.button(ACCEPT);
        assert!(!state(|p| p.contact().unwrap().work));
        assert!(db.message(&selected)?.work);
        win.button(CLASSIFY);
        win.button(ACCEPT);
        assert!(state(|p| p.contact().unwrap().work));
        win.button(TASK);
        assert!(state(|p| p.draft.is_some()), "{}", win.label(INFO));
        win.button(RECAP);
        assert!(!state(|p| p.recap));
        assert_eq!(win.label(TITLE), "");
        win.edit(TITLE, "仅用手填的标题")?;
        win.choose(LIST, 0);
        win.edit(DUE, "2027-02-29")?;
        win.button(REVIEW);
        assert!(state(|p| p.confirm.is_none()));
        win.edit(DUE, "2028-02-29")?;
        win.button(REVIEW);
        assert!(state(|p| matches!(p.confirm, Some(Confirm::Queue { .. }))));
        assert_eq!(win.label(TITLE), "仅用手填的标题");
        assert_eq!(win.label(DUE), "2028-02-29");
        if let Some(base) = std::env::var_os("SHANHE_WECHAT_PROOF") {
            crate::panels::capture(win.0, &PathBuf::from(base).join("chat-task.bmp"), false)?;
        }
        assert!(!link::linked(&tasks, &selected)?);
        win.button(CANCEL);
        assert!(!link::linked(&tasks, &selected)?);
        win.button(REVIEW);
        win.button(ACCEPT);
        assert!(link::linked(&tasks, &selected)?, "{}", win.label(INFO));
        win.button(TASK);
        assert!(state(|p| p.draft.is_none()));
        win.button(FOLLOW);
        assert!(state(|p| p.contact().unwrap().followed));
        win.button(ACCEPT);
        assert_eq!(
            open(HWND::default(), &path, Some(&tasks), true, false)?,
            win.0
        );
        assert_eq!(state(|p| p.contacts.len()), 1);
        assert_eq!(state(|p| p.person.clone().unwrap()), work);
        assert_eq!(win.label(FOLLOW), "恢复关注");
        if let Some(base) = std::env::var_os("SHANHE_WECHAT_PROOF") {
            crate::panels::capture(win.0, &PathBuf::from(base).join("chat-blocked.bmp"), false)?;
        }
        assert!(
            !windows::Win32::UI::Input::KeyboardAndMouse::IsWindowEnabled(win.ctl(TASK)).as_bool()
        );
        win.button(FOLLOW);
        win.button(ACCEPT);
        assert!(state(|p| p.contacts.is_empty()));
        assert!(db.contacts()?.iter().all(|c| c.followed));
        assert!(link::linked(&tasks, &selected)?);
        fx.execute("UPDATE contacts SET name='小明' WHERE id=?", [&other])?;
        win.button(ALL);
        win.button(RECAP);
        win.choose(
            PEOPLE,
            state(|p| p.contacts.iter().position(|c| c.id == other).unwrap()),
        );
        assert!(!state(|p| p.contact().unwrap().work));
        let personal = state(|p| p.chat.selected.clone().unwrap());
        assert!(state(|p| p.recap));
        let summary = win.label(RECAP_BODY);
        assert!(summary.contains("摄影展") && summary.contains("晚上回复你"));
        assert!(!summary.contains("课程表"));
        assert!(!link::linked(&tasks, &personal)?);
        if let Some(base) = std::env::var_os("SHANHE_WECHAT_PROOF") {
            crate::panels::capture(win.0, &PathBuf::from(base).join("chat-review.bmp"), false)?;
        }
        win.button(ORIGINAL);
        assert_eq!(state(|p| p.chat.selected.clone().unwrap()), personal);
        win.button(TASK);
        win.button(REVIEW);
        assert!(state(|p| p.confirm.is_none()));
        win.edit(TITLE, "自填日常事项")?;
        win.button(REVIEW);
        assert!(state(|p| p.confirm.is_none()));
        win.choose(LIST, 0);
        win.button(REVIEW);
        assert!(!link::linked(&tasks, &personal)?);
        win.button(ACCEPT);
        assert!(link::linked(&tasks, &personal)?);
        drop(win);
        assert!(PANEL.with(|cell| cell.borrow().is_none()));
        let win = Invisible(open(HWND::default(), &path, None, true, false)?);
        assert!(state(|p| p.blocked));
        assert_eq!(win.label(HEADER), "微信小黑屋");
    }
    Ok(())
}

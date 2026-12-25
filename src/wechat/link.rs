//! A confirmed message can create one independent task. Never forward a
//! message, a sender, or the local source fingerprint to the Tasks API.
use anyhow::{ensure, Result};
use shanhe_archive::tasks::Store as Tasks;
use std::path::Path;

#[path = "../backup/digest.rs"]
mod digest;

/// Store::open initializes the collector. The journal must never create a
/// collector file, change preferences or run any migrations.
pub(crate) fn work_day(path: &Path, day: &str) -> Result<Vec<super::Message>> {
    let conn =
        rusqlite::Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    conn.busy_timeout(std::time::Duration::from_millis(350))?;
    conn.execute_batch("PRAGMA trusted_schema=OFF; PRAGMA query_only=ON;")?;
    super::Store { conn }.work_day(day)
}

fn open(path: &Path, write: bool) -> Result<Tasks> {
    ensure!(crate::PRODUCTION || cfg!(test), "预览模式不使用正式待办");
    Tasks::open_bound(
        path,
        "desktop_demo_tasks_rw_01",
        crate::isolation::PROD,
        write,
    )
    .map_err(|_| anyhow::anyhow!("独立待办库未就绪，请先打开待办并同步清单"))
}

fn source(id: &str) -> Result<String> {
    ensure!(!id.trim().is_empty(), "未选择消息");
    digest::sha(format!("wechat/message/v1\0{id}").as_bytes())
}

fn valid_field(s: &str) -> bool {
    !s.trim().is_empty()
        && !s.chars().any(|c| {
            c.is_control()
                || matches!(c,
        '\u{2028}' | '\u{2029}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        })
}

pub fn lists(tasks: &Path) -> Result<Vec<(String, String)>> {
    Ok(open(tasks, false)?
        .lists()?
        .into_iter()
        .filter(|l| valid_field(&l.id) && valid_field(&l.title))
        .map(|l| (l.id, l.title))
        .collect())
}

pub fn linked(tasks: &Path, msg_id: &str) -> Result<bool> {
    open(tasks, false)?.message_linked(&source(msg_id)?)
}

/// Called only after the user reviews and confirms the three task fields.
pub fn queue(
    tasks: &Path,
    db: &super::Store,
    msg_id: &str,
    list_id: &str,
    title: &str,
    due: Option<&str>,
) -> Result<()> {
    let token = source(msg_id)?;
    ensure!(
        valid_field(title) && title.encode_utf16().count() <= 1024,
        "请填写单行待办标题，最多 1024 个 UTF-16 单元"
    );
    ensure!(valid_field(list_id), "请选择有效清单");
    if let Some(day) = due {
        ensure!(
            day.len() == 10 && day.is_ascii() && day.trim() == day && valid_field(day),
            "日期请填 YYYY-MM-DD 或留空"
        );
    }
    let mut target = open(tasks, true)?;
    let m = db
        .message(msg_id)
        .map_err(|_| anyhow::anyhow!("原消息不可用，请重新选择"))?;
    ensure!(
        m.id == msg_id && !m.contact.trim().is_empty(),
        "原消息不匹配，请重新选择"
    );
    ensure!(
        db.contacts()?
            .iter()
            .any(|c| c.id == m.contact && c.followed),
        "该联系人未关注，无法从此消息新建待办"
    );
    target.queue_message(&token, list_id, title, due.unwrap_or(""))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wechat::{seed, Store};
    use rusqlite::Connection;
    #[test]
    fn confirmed_only_once_without_chat_fields() -> Result<()> {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("out/archive-checks")
            .join(format!(
                "wechat-link-{}-{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)?
                    .as_nanos()
            ));
        std::fs::create_dir_all(&root)?;
        let path = root.join("tasks-rw.sqlite");
        let mut wx = Store::open(&root.join("wechat.sqlite"))?;
        seed(&mut wx)?;
        assert!(lists(&path).is_err() && !path.exists());
        let mut t = Tasks::preview(&path)?;
        let conn = Connection::open(&path)?;
        conn.execute_batch("CREATE TABLE sandbox(k,client,origin)")?;
        conn.execute(
            "INSERT INTO sandbox VALUES(1,'desktop_demo_tasks_rw_01',?)",
            [crate::isolation::PROD],
        )?;
        let list = lists(&path)?[0].0.clone();
        let contacts = wx.contacts()?;
        let find = |name: &str| -> Result<String> {
            let c = contacts.iter().find(|c| c.name == name).unwrap();
            Ok(wx.messages(&c.id)?[0].id.clone())
        };
        let work = find("示例甲")?;
        let other = find("小明")?;
        assert!(queue(&path, &wx, "missing", &list, "虚构", None).is_err());
        assert!(queue(&path, &wx, &work, "missing", "虚构", None).is_err());
        for title in [
            "  ",
            "\n标题",
            "标题\u{7f}",
            "标题\u{2028}尾",
            &"长".repeat(1025),
            &"🌿".repeat(513),
        ] {
            assert!(queue(&path, &wx, &work, &list, title, None).is_err());
        }
        assert!(queue(&path, &wx, &work, &list, "自填", Some("2027-02-29")).is_err());
        assert!(!linked(&path, &work)? && t.pending()?.is_empty());
        queue(&path, &wx, &work, &list, " 自填 ", Some("2028-02-29"))?;
        assert!(linked(&path, &work)? && !linked(&path, &other)?);
        assert!(queue(&path, &wx, &work, &list, "另一标题", None).is_err());
        let d = t.claim(0)?.unwrap();
        assert_eq!(
            d.request["body"],
            serde_json::json!({"title":"自填","tasklist_id":list,"due_date":"2028-02-29","user_notes":"","operation_id":d.operation_id})
        );
        let id = wx.message(&other)?.contact;
        wx.follow(&id, false)?;
        assert!(queue(&path, &wx, &other, &list, "自填", None).is_err());
        wx.follow(&id, true)?;
        queue(&path, &wx, &other, &list, "自填", None)?;
        assert!(linked(&path, &other)? && t.pending()?.len() == 2);
        conn.execute("UPDATE sandbox SET origin='foreign'", [])?;
        assert!(lists(&path).is_err() && linked(&path, &work).is_err());
        Ok(())
    }
}

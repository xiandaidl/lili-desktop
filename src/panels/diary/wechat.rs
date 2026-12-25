//! The single-day view never exports messages. Summary consent is separate.
use super::*;
use windows::Win32::{Foundation::SYSTEMTIME, System::SystemInformation::GetLocalTime};

fn summary_hint(enabled: bool) -> String {
    let state = if enabled {
        "已纳入总结（仅仍关注）"
    } else {
        "未纳入总结"
    };
    format!("{state} · 设置中心 → 自动总结 · 不直接导出")
}

fn enabled() -> bool {
    crate::PRODUCTION
        && !cfg!(test)
        && crate::settings::root().is_ok_and(|root| crate::wechat::summary_enabled(&root))
}

fn unavailable(hint: &str) -> Page {
    Page {
        text: hint.into(),
        info: summary_hint(enabled()),
        count: 0,
        more: false,
    }
}

fn valid_day(day: &str) -> bool {
    day.len() == 10
        && day >= "0001-01-01"
        && Connection::open_in_memory()
            .and_then(|c| {
                c.query_row("SELECT coalesce(date(?1,'+0 days')=?1,0)", [day], |r| {
                    r.get::<_, bool>(0)
                })
            })
            .unwrap_or(false)
}

// The collector stores the Windows local day. Do not ask SQLite's VFS or
// localtime() for the current date, or fall back to a different calendar day.
fn local_day(now: SYSTEMTIME) -> Result<String> {
    let day = format!("{:04}-{:02}-{:02}", now.wYear, now.wMonth, now.wDay);
    ensure!(valid_day(&day), "无法确定本机日期，请检查系统时间后重试。");
    Ok(day)
}

pub(super) fn load(day: &str, req: Request) -> Page {
    if !valid_day(day) {
        return unavailable("请用日历选择查看日期，再点「刷新记录」。");
    }
    if !crate::PRODUCTION || cfg!(test) {
        return unavailable("预览和测试不读取本机微信记录。");
    }
    let rows = crate::wechat::path().and_then(|path| crate::wechat::link::work_day(&path, day));
    match rows {
        Ok(rows) => render(rows, day, &req),
        Err(_) => unavailable("微信工作记录尚未就绪或暂时无法读取，请稍后刷新。"),
    }
}

fn render(rows: Vec<crate::wechat::Message>, day: &str, req: &Request) -> Page {
    let q = req.query.trim().to_lowercase();
    // work_day is oldest first by stamp and sequence. Keep that order for
    // reading a conversation even if the display clock only shows minutes.
    let events = rows
        .into_iter()
        .filter(|m| m.work && m.day == day)
        .map(|m| {
            let name = crate::modules::display_text(&m.name);
            let who = if m.mine {
                format!("我 → {name}")
            } else {
                format!("{name} → 我")
            };
            Event {
                task: None,
                at: format!("{} {}", m.day, m.time),
                key: m.id,
                who: format!("微信 · {who}"),
                text: crate::modules::display_text(&m.text),
            }
        })
        .filter(|e| e.matches(&q))
        .collect();
    let mut result = page(
        events,
        req.offset,
        format!("{day} · {}", summary_hint(enabled())),
        true,
    );
    if result.count == 0 {
        result.text = format!("{day} 没有匹配的微信工作记录。");
    }
    result
}

impl Pane {
    pub(super) unsafe fn wechat_controls(&mut self) -> Result<Option<String>> {
        let was = self.diary.as_ref().unwrap().export_date.is_some();
        let active = self.view == WECHAT;
        if active != was {
            let today = active.then(|| local_day(GetLocalTime())).transpose()?;
            self.set(BODY, "")?;
            self.set(INFO, "")?;
            self.set(
                output::SUMMARY,
                if active {
                    "设置中心"
                } else {
                    "工作总结"
                },
            )?;
            self.set(
                HELP,
                if active {
                    "工作微信 · 本地日期，改日期或调整总结设置后请点「刷新记录」。"
                } else {
                    "工作日记   ·   本机只读"
                },
            )?;
            self.set(
                output::LABEL,
                if active {
                    "查看日期"
                } else {
                    "导出范围"
                },
            )?;
            let _ = ShowWindow(
                self.ctrl(output::TO),
                if active { SW_HIDE } else { SW_SHOWNA },
            );
            let _ = InvalidateRect(self.h, None, true);
            self.output_buttons(self.output.is_none());
            if let Some(today) = today {
                let old = string(self.ctrl(output::FROM));
                self.diary.as_mut().unwrap().export_date = Some(old);
                self.set(output::FROM, &today)?;
            } else {
                let feed = self.diary.as_mut().unwrap();
                feed.work_date = None;
                let old = feed.export_date.take().unwrap();
                self.set(output::FROM, &old)?;
            }
        }
        if !active {
            return Ok(None);
        }
        let day = string(self.ctrl(output::FROM));
        let feed = self.diary.as_mut().unwrap();
        if feed.work_date.as_ref() != Some(&day) {
            self.offset = 0;
            feed.work_date = Some(day.clone());
            self.set(BODY, "")?;
        }
        Ok(Some(day))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn missing_sqlite_clock_does_not_select_another_day() -> Result<()> {
        let now = SYSTEMTIME {
            wYear: 2028,
            wMonth: 2,
            wDay: 29,
            ..Default::default()
        };
        let path = std::env::temp_dir().join(format!(
            "shanhe-local-day-{}-{}.sqlite",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)?
                .as_nanos()
        ));
        // Synthetic messages straddle midnight in a UTC+8 fixture. Their
        // recorded local day must not be recalculated in the test PC's zone.
        Connection::open(&path)?.execute_batch(
            "CREATE TABLE messages(id,contact,name,day,clock,body,mine,work,stamp,seq);
             INSERT INTO messages VALUES
             ('a','c','甲','2028-02-28','23:59','前日',0,1,unixepoch('2028-02-28 15:59:59'),1),
             ('b','c','甲','2028-02-29','00:00','当日',1,1,unixepoch('2028-02-28 16:00:01'),2),
             ('c','c','甲','2028-03-01',NULL,'错误时间',0,1,unixepoch('2028-02-29 16:00:00'),3);",
        )?;
        let db = Connection::open_with_flags(&path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        let (missing, recorded): (Option<String>, String) = db.query_row(
            "SELECT date(NULL,'localtime'),datetime(stamp,'unixepoch','+8 hours')
             FROM messages WHERE id='b'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        assert_eq!(missing, None);
        let day = local_day(now)?;
        assert_eq!(recorded, format!("{day} 00:00:01"));
        let rows = crate::wechat::link::work_day(&path, &day)?;
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].id, "b");
        assert_eq!(rows[0].time, "00:00");
        assert!(crate::wechat::link::work_day(&path, "2028-03-01").is_err());
        assert!(local_day(SYSTEMTIME::default()).is_err());
        assert!(local_day(SYSTEMTIME { wYear: 2027, ..now }).is_err());
        drop(db);
        std::fs::remove_file(path)?;
        Ok(())
    }

    #[test]
    fn summary_scope_is_explicit() {
        assert!(summary_hint(false).contains("未纳入总结"));
        assert!(summary_hint(true).contains("仅仍关注"));
        assert!(summary_hint(true).contains("设置中心 → 自动总结"));
        assert!(!enabled());
    }
    #[test]
    fn local_day_direction_classification_and_no_export() -> Result<()> {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("out/archive-checks");
        std::fs::create_dir_all(&dir)?;
        let path = dir.join(format!(
            "wechat-day-{}-{}.sqlite",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)?
                .as_nanos()
        ));
        assert!(crate::wechat::link::work_day(&path, "2026-12-24").is_err());
        assert!(!path.exists());
        let mut db = crate::wechat::Store::open(&path)?;
        crate::wechat::seed(&mut db)?;
        let contacts = db.contacts()?;
        let c = contacts.iter().find(|c| c.name == "示例甲").unwrap();
        let other = contacts.iter().find(|c| c.name == "小明").unwrap();
        let day = db.messages(&c.id)?[0].day.clone();
        db.classify(&c.id, false)?;
        db.classify(&other.id, true)?;
        let mut rows = crate::wechat::link::work_day(&path, &day)?;
        assert!(!rows.is_empty() && rows.iter().all(|m| m.work && m.contact == c.id));
        let n = rows.len();
        let mut different = rows[0].clone();
        different.day = "1999-01-01".to_owned();
        rows.push(different);
        rows.extend(db.messages(&other.id)?);
        let req = |q: &str| Request {
            view: WECHAT,
            offset: 0,
            query: q.into(),
        };
        let output = render(rows.clone(), &day, &req(""));
        assert_eq!(output.count, n);
        assert!(output.text.contains("我 → 示例甲") && !output.text.contains("小明"));
        assert_eq!(render(rows, &day, &req("小明")).count, 0);
        assert!(valid_day("2028-02-29") && !valid_day("2026-02-29"));
        assert_eq!(load(&day, req("")).count, 0);
        assert!(super::super::export_rows(&day, &day, WECHAT, "").is_err());
        Ok(())
    }
}

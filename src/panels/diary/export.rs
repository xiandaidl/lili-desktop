//! Read-only worker entry. Export display text without adding neighbouring
//! excerpts, preview fixtures or any pending local edits.
use super::*;
type Rows = Vec<(String, String, String)>;

#[derive(Clone, Copy)]
enum Mode {
    Export,
    Summary,
    Selected([bool; 3]),
}

pub(in crate::panels) fn selected_rows(
    root: &Path,
    from: &str,
    through: &str,
    sources: [bool; 3],
) -> std::result::Result<Rows, String> {
    let path = root
        .join("production-readonly/desktop_demo_archive_01")
        .join(crate::isolation::PROD_ARCHIVE_FILE);
    let scope = || -> std::result::Result<_, String> {
        if !sources[2] {
            return Ok(None);
        }
        if !crate::PRODUCTION
            || cfg!(test)
            || crate::settings::root().map_err(|_| "无法定位 Codex 授权")? != root
        {
            return Err("无法核对 Codex 日记来源".into());
        }
        let policy = crate::codex_diary::Scope::read(root)?;
        if policy.paused {
            return Err("Codex 日记已暂停，请取消勾选或在设置中心恢复。".into());
        }
        Ok(Some((policy, crate::codex_diary::enabled(root))))
    };
    let initial = scope()?;
    let rows = collect(&path, from, through, 0, "", Mode::Selected(sources), || {
        // The index/detail policy and project exclusions are applied by range.
        crate::codex_diary::range(from, through)
    })?;
    if initial != scope()? {
        return Err("Codex 授权或项目范围已变化，请重新选择。".into());
    }
    Ok(rows)
}

pub(super) fn rows(
    from: &str,
    through: &str,
    view: usize,
    query: &str,
    summary: bool,
) -> std::result::Result<Rows, String> {
    if !crate::PRODUCTION || cfg!(test) {
        return Err("预览或测试模式不读取正式日记".into());
    }
    let root = crate::settings::root().map_err(|_| "无法定位工作日记")?;
    let path = root
        .join("production-readonly/desktop_demo_archive_01")
        .join(crate::isolation::PROD_ARCHIVE_FILE);
    let mode = if summary { Mode::Summary } else { Mode::Export };
    collect(&path, from, through, view, query, mode, || {
        if view == 0 && crate::codex_diary::Scope::read(&root)?.paused {
            // An explicitly paused source contributes no material to reports.
            return Ok(vec![]);
        }
        crate::codex_diary::range(from, through)
    })
}
fn collect(
    path: &Path,
    from: &str,
    through: &str,
    view: usize,
    query: &str,
    mode: Mode,
    code: impl FnOnce() -> std::result::Result<Vec<crate::codex_diary::Entry>, String>,
) -> std::result::Result<Rows, String> {
    let valid = Connection::open_in_memory()
        .and_then(|db| {
            db.query_row(
                "SELECT coalesce(?1<=?2 AND date(?1,'+0 days')=?1 AND date(?2,'+0 days')=?2,0)",
                [from, through],
                |r| r.get::<_, bool>(0),
            )
        })
        .unwrap_or(false);
    if view > 7 || !valid || from.len() != 10 || through.len() != 10 {
        return Err("请检查日期范围和来源".into());
    }
    let q = query.trim().to_lowercase();
    let mut events = vec![];
    let summary = !matches!(mode, Mode::Export);
    let [ding, tasks_on, codex_on] = match mode {
        Mode::Selected(sources) => sources,
        _ => [view <= 5, matches!(view, 0 | 6), matches!(view, 0 | 7)],
    };
    // A legacy Tasks export includes P1 delivery records. Per-run selection
    // may read those records only if both source stores are in scope.
    let include_delivery = tasks_on && (ding || !matches!(mode, Mode::Selected(_)));
    if codex_on {
        events.extend(code()?.into_iter().map(codex).filter(|e| e.matches(&q)));
    }
    let journal = if ding || include_delivery {
        let journal = ro(path).map_err(|_| "钉钉归档尚未就绪")?;
        journal
            .execute_batch("BEGIN")
            .map_err(|_| "无法读取钉钉归档快照")?;
        let bound=journal.query_row("SELECT client='desktop_demo_archive_01' AND origin=?1 AND EXISTS(SELECT 1 FROM progress WHERE slot='live') FROM sandbox WHERE k=1",
            [crate::isolation::PROD],|r|r.get::<_,bool>(0)).unwrap_or(false);
        if !bound {
            return Err("钉钉归档尚未完成同步或来源无效".into());
        }
        Some(journal)
    } else {
        None
    };
    if tasks_on {
        let tasks = task_db(path).map_err(|_| "任务库暂不可用，请同步后重试")?;
        tasks
            .execute_batch("BEGIN")
            .map_err(|_| "无法读取任务快照")?;
        events
            .extend(task_events(&tasks, &q, from, through, None).map_err(|_| "读取任务历史失败")?);
        if let Some(journal) = journal.as_ref() {
            events.extend(deliveries(journal, Some(&tasks), &q).map_err(|_| "读取投递记录失败")?);
        }
    }
    if ding {
        let origin = JOURNAL_VIEWS.get(view).map_or(Origin::All, |v| v.1);
        let db = Archive::reader(path).map_err(|_| "归档暂不可用")?;
        for h in db
            .communication_range(from, through, query.trim(), origin, matches!(view, 0 | 5))
            .map_err(|_| "读取钉钉日记失败")?
        {
            if summary && h.confirmed_echo {
                continue;
            }
            events.push(linked(h, summary).map_err(|_| "无法生成会话引用")?);
        }
    }
    events.retain(|e| {
        e.at.get(..10)
            .is_some_and(|day| from <= day && day <= through)
    });
    if summary {
        events = links::daily(events);
    }
    events.sort_by(|a, b| b.at.cmp(&a.at).then_with(|| a.key.cmp(&b.key)));
    Ok(events.into_iter().map(|e| (e.at, e.who, e.text)).collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn isolated_codex_never_requires_sqlite_sources() {
        let rows = collect(
            Path::new(""),
            "2027-01-01",
            "2027-01-01",
            0,
            "",
            Mode::Selected([false, false, true]),
            || {
                Ok(vec![crate::codex_diary::Entry {
                    id: "fake".into(),
                    at: "2027-01-01 10:00:00".into(),
                    project: "示例项目".into(),
                    title: "示例活动".into(),
                    kind: "验证通过".into(),
                    text: "仅虚构内容".into(),
                }])
            },
        )
        .unwrap();
        assert_eq!(rows.len(), 1);
        assert!(rows[0].1.starts_with("Codex") && rows[0].1.ends_with("验证通过"));
        let unavailable = collect(
            Path::new(""),
            "2027-01-01",
            "2027-01-01",
            0,
            "",
            Mode::Selected([false, false, true]),
            || Err("已暂停 Codex 日记".to_owned()),
        );
        assert_eq!(unavailable.unwrap_err(), "已暂停 Codex 日记");
    }
    #[test]
    fn isolated_export_and_screen_agree_on_dates_search_and_pages() -> Result<()> {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("out/archive-checks")
            .join(format!(
                "diary-{}-{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)?
                    .as_nanos()
            ));
        let journal =
            root.join("production-readonly/desktop_demo_archive_01/journal-readonly.sqlite");
        let tasks = root.join("production/desktop_demo_tasks_rw_01/tasks-rw.sqlite");
        std::fs::create_dir_all(journal.parent().unwrap())?;
        std::fs::create_dir_all(tasks.parent().unwrap())?;
        drop(Archive::open(&journal)?);
        drop(shanhe_archive::tasks::Store::open(&tasks)?);
        let a = Connection::open(&journal)?;
        let t = Connection::open(&tasks)?;
        for (db, id) in [
            (&a, "desktop_demo_archive_01"),
            (&t, "desktop_demo_tasks_rw_01"),
        ] {
            db.execute("CREATE TABLE sandbox(k,client,origin)", [])?;
            db.execute(
                "INSERT INTO sandbox VALUES(1,?,?)",
                [id, crate::isolation::PROD],
            )?;
        }
        a.execute_batch(r#"
          INSERT INTO progress VALUES('live','synthetic','s:1',1,NULL);
          WITH RECURSIVE n(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i<504)
            INSERT INTO records SELECT 0,'messages',i,json_object('sender','示例','origin_kind','other_user',
              'create_time',CASE i WHEN 1 THEN '2026-12-31T15:59:59Z' WHEN 2 THEN '2027-01-01T16:00:00Z'
                WHEN 3 THEN '2027-01-01T15:59:59Z' ELSE '2026-12-31T16:00:00Z' END,
              'text_content','原文'||i) FROM n;
          INSERT INTO records VALUES(0,'todos','1','{"title":"投递项","sync_status":"synced","google_task_id":"t","last_attempt_at":"2027-01-01T08:00:00Z"}');
        "#)?;
        t.execute_batch("INSERT INTO catalog(list,title,position) VALUES('L','示例组',1);
          WITH RECURSIVE n(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i<44)
            INSERT INTO task_events(list,id,revision,kind,title,detail,at,observed_at)
            SELECT 'L',i,'v1','延期','任务'||i,'原题 示例','2027-01-01 13:00:00','2027-01-01T05:00:00Z' FROM n;")?;
        let read = |view, query: &str| {
            collect(
                &journal,
                "2027-01-01",
                "2027-01-01",
                view,
                query,
                Mode::Export,
                || {
                    Ok(vec![crate::codex_diary::Entry {
                        id: "test".into(),
                        at: "2027-01-01 12:00:00".into(),
                        project: "示例项目".into(),
                        title: "示例标题".into(),
                        text: "示例内容".into(),
                        kind: "活动".into(),
                    }])
                },
            )
            .map_err(anyhow::Error::msg)
        };
        let rows = read(0, "")?;
        assert_eq!(rows.len(), 502 + 45 + 1);
        assert_eq!(rows.first().unwrap().0, "2027-01-01 23:59:59");
        assert_eq!(rows.last().unwrap().0, "2027-01-01 00:00:00");
        assert_eq!(read(1, "")?.len(), 502);
        assert!(read(2, "")?.is_empty());
        assert_eq!(read(5, "原文")?.len(), 502);
        assert_eq!(read(6, "延期")?.len(), 44);
        assert_eq!(read(7, "示例项目")?.len(), 1);
        assert!(read(6, "延期")?[0].1.contains("本机观察时间"));
        assert!(read(9, "").is_err());
        for (offset, n, more) in [(0, 20, true), (20, 20, true), (40, 4, false)] {
            let page = load(
                Some(&journal),
                Request {
                    view: 6,
                    offset,
                    query: "延期".into(),
                },
            );
            assert_eq!((page.count, page.more), (n, more));
        }
        assert!(super::super::export_rows("2027-01-01", "2027-01-01", 0, "").is_err());
        a.execute_batch(r#"
            UPDATE records SET body=json_set(body,'$.org_name','甲','$.profile_id','P',
                '$.conversation_id','C','$.card_id',CAST(key AS INTEGER))
                WHERE kind='messages' AND key IN ('3','4');
            UPDATE records SET body=json_set(body,'$.quote_message_id','4') WHERE kind='messages' AND key='3';
            UPDATE records SET body=json_set(body,'$.text_content','原文3 [借用清单](https://aflow.dingtalk.com/sample?id=3) 明日归还')
                WHERE kind='messages' AND key='3';
            UPDATE records SET body=json_set(body,'$.text_content','原文4 dingtalk://dingtalkclient/action/open_platform_link?pcLink=sample&mobileLink=example 共三台')
                WHERE kind='messages' AND key='4';
        "#)?;
        let exported = read(5, "借用清单")?;
        assert_eq!(exported.len(), 1);
        assert_eq!(exported[0].2, "原文3 借用清单 明日归还");
        let page = load(
            Some(&journal),
            Request {
                view: 5,
                offset: 0,
                query: "借用清单".into(),
            },
        );
        assert!(page.text.contains("原文3 借用清单 明日归还"));
        assert!(page.text.contains("引用原文") && page.text.contains("原文4 共三台"));
        assert!(!page.text.contains("aflow") && !page.text.contains("pcLink"));
        let summary = collect(
            &journal,
            "2027-01-01",
            "2027-01-01",
            0,
            "",
            Mode::Summary,
            || Ok(vec![]),
        )
        .map_err(anyhow::Error::msg)?;
        let quoted = &summary.first().unwrap().2;
        assert!(quoted.starts_with("会话 C") && quoted.contains("引用 跨卡 00:00:00"));
        assert!(quoted.contains("原文3 借用清单 明日归还"));
        assert!(!quoted.contains("aflow"));
        let raw: String = a.query_row(
            "SELECT body FROM records WHERE kind='messages' AND key='3'",
            [],
            |row| row.get(0),
        )?;
        assert!(raw.contains("aflow.dingtalk.com"));
        assert!(!quoted.contains("2027-01-01") && !quoted.contains("原文4"));
        assert!(summary
            .iter()
            .any(|r| r.2.starts_with("任务 T") && r.2.contains("延期")));
        assert!(summary.iter().any(|r| r.2.contains("关联待核实，不计完成")));
        let choose = |sources| {
            collect(
                &journal,
                "2027-01-01",
                "2027-01-01",
                0,
                "",
                Mode::Selected(sources),
                || panic!("未选择 Codex 时不得读取索引"),
            )
        };
        let both = choose([true, true, false]).map_err(anyhow::Error::msg)?;
        assert_eq!(both, summary);
        let tasks_only = choose([false, true, false]).map_err(anyhow::Error::msg)?;
        assert_eq!(tasks_only.len(), 44);
        assert!(tasks_only
            .iter()
            .all(|r| r.1.starts_with("Google Tasks") && !r.2.contains("投递项")));
        t.execute("UPDATE sandbox SET origin='foreign'", [])?;
        assert!(read(6, "").is_err());
        let ding_only = choose([true, false, false]).map_err(anyhow::Error::msg)?;
        assert_eq!(ding_only.len(), 502);
        assert_eq!(ding_only[0], summary[0]);
        assert!(ding_only.iter().all(|r| r.1.starts_with("钉钉")));
        assert!(choose([true, true, false]).is_err());
        Ok(())
    }
}

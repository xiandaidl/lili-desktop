//! The preflight belongs only to the current card. A selection keeps the
//! exact reviewed version and originals, never a page position.
use super::*;
const LIMIT: usize = 8;

#[derive(Default)]
pub(super) struct Choices {
    pub(super) loading: Option<Receiver<std::result::Result<decision::Options, String>>>,
    options: Option<decision::Options>,
    pub(super) selected: Vec<Item>,
    pub(super) report: Option<String>,
}

fn version(c: &Item) -> bool {
    c.card["_verified"] == true
        && !c.key.0.is_empty()
        && c.card["_epoch"] == c.key.0
        && c.card["id"]
            .as_u64()
            .is_some_and(|n| n > 0 && n.to_string() == c.key.1)
        && c.card["change_seq"].as_u64().is_some()
        && c.card["status"] == "pending"
        && [
            "org_name",
            "conversation_title",
            "updated_at",
            "category_code",
        ]
        .iter()
        .all(|k| {
            c.card[*k]
                .as_str()
                .is_some_and(|v| !v.trim().is_empty() && !v.chars().any(char::is_control))
        })
        && c.card["is_urgent"].is_boolean()
}
fn object(c: &Item) -> String {
    format!(
        "#{}  {}  ·  {}\r\n    {}",
        c.key.1,
        c.card["org_name"].as_str().unwrap_or(""),
        c.card["conversation_title"].as_str().unwrap_or(""),
        c.title.replace(['\r', '\n'], " ")
    )
}
impl Choices {
    pub(super) fn reset_options(&mut self) {
        self.loading = None;
        self.options = None;
    }
    fn selected(&self, c: &Item) -> bool {
        self.selected
            .iter()
            .any(|s| s.card == c.card && s.original == c.original)
    }
    fn low(&self, c: &Item) -> bool {
        version(c) && c.card["is_urgent"] == false && self.options.as_ref().is_some_and(|o| o.low)
    }
    fn toggle(&mut self, c: Item) -> std::result::Result<(), &'static str> {
        if self.selected(&c) {
            self.selected.retain(|s| s.key != c.key);
        } else {
            if !self.low(&c) {
                return Err("当前卡片没有通过低优预检。");
            }
            self.selected
                .retain(|s| s.key != c.key && s.key.0 == c.key.0);
            if self.selected.len() >= LIMIT {
                return Err("最多勾选 8 张，请先取消部分勾选。");
            }
            self.selected.push(c);
        }
        Ok(())
    }
    pub(super) fn valid_batch(&self, epoch: &str) -> bool {
        let mut keys = HashSet::new();
        (1..=LIMIT).contains(&self.selected.len())
            && self.selected.iter().all(|s| {
                version(s)
                    && s.key.0 == epoch
                    && s.card["is_urgent"] == false
                    && keys.insert(&s.key)
            })
    }
    fn categories(&self) -> &[(String, String)] {
        self.options
            .as_ref()
            .map_or(&[], |o| o.categories.as_slice())
    }
    pub(super) fn may_change(&self, c: &Item, code: &str) -> bool {
        version(c)
            && self.categories().iter().any(|(original, name)| {
                c.card["category_code"] == original.as_str() && !name.trim().is_empty()
            })
            && c.card["category_code"] != code
            && self.categories().iter().any(|(v, name)| {
                v == code
                    && [v, name]
                        .iter()
                        .all(|s| !s.trim().is_empty() && !s.chars().any(char::is_control))
            })
    }
    fn category(&self, code: &str) -> String {
        self.categories()
            .iter()
            .find(|(v, _)| v == code)
            .map_or_else(|| code.to_string(), |(_, name)| name.clone())
    }
    pub(super) fn category_review(&self, c: &Item, code: &str) -> String {
        format!(
            "{}\r\n\r\n当前分类    {}\r\n改为    {}\r\n\r\n仅更正分类，卡片继续待处理。",
            object(c),
            self.category(c.card["category_code"].as_str().unwrap_or("")),
            self.category(code)
        )
    }
    pub(super) fn review(&self) -> String {
        let mut text = format!(
            "将逐张忽略以下 {} 张低优卡片。遇到异常即停止。\r\n",
            self.selected.len()
        );
        for (i, c) in self.selected.iter().enumerate() {
            text.push_str(&format!("\r\n{}. {}\r\n", i + 1, object(c)));
        }
        text
    }
}

pub(super) fn serial(
    cards: &[Item],
    action: &Action,
    cancel: &AtomicBool,
    mut current: impl FnMut(&Item) -> bool,
    mut send: impl FnMut(&Item, Action) -> Answer,
) -> Vec<Answer> {
    if cards.is_empty()
        || cards.len() > LIMIT
        || cards.len() > 1 && !matches!(action, Action::IgnoreLow)
    {
        return vec![];
    }
    let mut results = vec![];
    for c in cards {
        let answer = if !current(c) {
            Err("卡片已变化，请同步刷新后重新核对。".into())
        } else if cancel.load(Ordering::Acquire) {
            Err("窗口已关闭、锁屏或同步中断，未提交，请重新复核。".into())
        } else {
            send(c, action.clone())
        };
        let stop = !matches!(answer, Ok(Outcome::Submitted(_)));
        results.push(answer);
        if stop {
            break;
        }
    }
    results
}

impl Local {
    pub(super) unsafe fn begin_options(&mut self, p: &Pane) {
        self.choices.reset_options();
        let Some(c) = self.item() else { return };
        let key = c.key.clone();
        let card = c.card.clone();
        let original = c.original.clone();
        let allowed = self.can_submit() && version(c);
        self.choices.selected.retain(|s| {
            s.key.0 == key.0 && (s.key != key || (s.card == card && s.original == original))
        });
        if !allowed || cfg!(test) || !crate::PRODUCTION {
            return;
        }
        let (tx, rx) = mpsc::channel();
        if SetTimer(p.h, POLL, 100, None) == 0 {
            return;
        }
        if std::thread::Builder::new()
            .name("approval-options".into())
            .spawn(move || {
                let _ = tx.send(decision::options(&card));
            })
            .is_ok()
        {
            self.choices.loading = Some(rx);
        } else {
            let _ = KillTimer(p.h, POLL);
        }
    }
    pub(super) unsafe fn poll_options(&mut self, p: &Pane) -> Result<()> {
        let answer = match self.choices.loading.as_ref().unwrap().try_recv() {
            Ok(v) => v.ok(),
            Err(TryRecvError::Empty) => return Ok(()),
            Err(_) => None,
        };
        let _ = KillTimer(p.h, POLL);
        self.choices.loading = None;
        self.choices.options = answer;
        if let Some(c) = self.item().filter(|c| !self.choices.low(c)) {
            let key = c.key.clone();
            self.choices.selected.retain(|s| s.key != key);
        }
        // Do not replace the edit control while a draft is being composed.
        self.extra_controls(p)
    }
    pub(super) unsafe fn extra_controls(&self, p: &Pane) -> Result<()> {
        let ready = self.review.is_none()
            && self.sending.is_none()
            && self.choices.report.is_none()
            && self.job.is_none()
            && !self.hidden;
        let allowed = ready && self.can_submit();
        let selected = self.item().is_some_and(|c| self.choices.selected(c));
        let category = self.item().is_some_and(|c| {
            self.choices
                .categories()
                .iter()
                .any(|(code, _)| self.choices.may_change(c, code))
        });
        let low = self.item().is_some_and(|c| self.choices.low(c));
        let count = self.choices.selected.len();
        p.set(
            CATEGORY,
            if self.choices.loading.is_some() {
                "预检中…"
            } else if self.choices.options.is_none() {
                "预检未就绪"
            } else {
                "纠正分类"
            },
        )?;
        p.set(
            LOW,
            if selected {
                "☑ 已勾选"
            } else {
                "☐ 勾选低优"
            },
        )?;
        p.set(BATCH, &format!("复核忽略  {count} / 8"))?;
        for (id, ok) in [
            (CATEGORY, allowed && category),
            (LOW, allowed && low && (selected || count < LIMIT)),
            (
                BATCH,
                allowed
                    && self.choices.options.is_some()
                    && self.choices.loading.is_none()
                    && self
                        .item()
                        .is_some_and(|c| self.choices.valid_batch(&c.key.0)),
            ),
            (CLEAR, ready && count > 0),
        ] {
            let _ = EnableWindow(p.ctrl(id), ok);
        }
        Ok(())
    }
    pub(super) unsafe fn choose(&mut self, p: &Pane, id: usize) -> Result<()> {
        if !self.can_submit() {
            return Ok(());
        }
        let Some(c) = self.item() else { return Ok(()) };
        match id {
            CATEGORY => {
                let mut bounds = RECT::default();
                GetWindowRect(p.ctrl(CATEGORY), &mut bounds)?;
                let menu = CreatePopupMenu()?;
                let selected = (|| -> Result<i32> {
                    for (i, (code, name)) in self.choices.categories().iter().enumerate() {
                        if !self.choices.may_change(c, code) {
                            continue;
                        }
                        AppendMenuW(
                            menu,
                            MF_STRING,
                            i + 1,
                            &HSTRING::from(name.replace('&', "&&")),
                        )?;
                    }
                    Ok(TrackPopupMenu(
                        menu,
                        TPM_RETURNCMD | TPM_NONOTIFY,
                        bounds.left,
                        bounds.bottom,
                        0,
                        p.h,
                        None,
                    )
                    .0)
                })();
                let _ = DestroyMenu(menu);
                let Some((code, _)) = self.choices.categories().get((selected? - 1) as usize)
                else {
                    return Ok(());
                };
                if !self.choices.may_change(c, code) {
                    return Ok(());
                }
                self.review = Some(Action::Category(code.clone()));
            }
            LOW => {
                let item = c.clone();
                if let Err(msg) = self.choices.toggle(item) {
                    return p.set(HINT, msg);
                }
            }
            BATCH
                if self.choices.loading.is_none()
                    && self.choices.options.is_some()
                    && self.choices.valid_batch(&c.key.0) =>
            {
                self.review = Some(Action::IgnoreLow)
            }
            _ => return Ok(()),
        }
        self.render(p)?;
        if self.review.is_some() {
            let _ = SetFocus(p.ctrl(CANCEL));
        }
        Ok(())
    }
    pub(super) fn finish_batch(&mut self, results: Vec<Answer>) {
        self.sending = None;
        self.review = None;
        self.notice.clear();
        let mut report = String::new();
        let mut remaining = vec![];
        for (i, c) in std::mem::take(&mut self.choices.selected)
            .into_iter()
            .enumerate()
        {
            report.push_str(&format!("{}. {}\r\n    ", i + 1, object(&c)));
            match results.get(i) {
                Some(Ok(Outcome::Submitted(msg))) => {
                    report.push_str(&format!("已忽略 · {msg}"));
                    self.done.insert((
                        c.key.0.clone(),
                        c.key.1.clone(),
                        c.card["change_seq"].as_i64().unwrap_or(-1),
                    ));
                    self.drafts.remove(&c.key);
                    self.titles.remove(&c.key);
                }
                result => {
                    match result {
                        Some(Ok(Outcome::Recovered(msg))) => {
                            report.push_str(&format!("仅查到上次结果 · {msg}"))
                        }
                        Some(Err(err)) => report.push_str(&format!("未确认成功 · {err}")),
                        _ => report.push_str("未执行"),
                    }
                    remaining.push(c);
                }
            }
            report.push_str("\r\n\r\n");
        }
        self.choices.selected = remaining;
        self.choices.report = Some(report);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    fn fixture() -> Result<Vec<Item>> {
        let rows: Vec<Value> =
            serde_json::from_str(include_str!("../../../decision/category-wire.json"))?;
        let snapshot = &rows[0]["response"];
        let mut db = Connection::open_in_memory()?;
        db.execute_batch(
            "CREATE TABLE progress(slot,epoch,cursor,seq,snapshot);
           CREATE TABLE sandbox(k,client,origin); CREATE TABLE records(stage,kind,key,body);",
        )?;
        db.execute(
            "INSERT INTO progress VALUES('live',?,'cursor',13,NULL)",
            [snapshot["epoch_id"].as_str()],
        )?;
        db.execute(
            "INSERT INTO sandbox VALUES(1,'desktop_demo_archive_01',?)",
            [crate::isolation::PROD],
        )?;
        for item in snapshot["items"].as_array().unwrap() {
            db.execute(
                "INSERT INTO records VALUES(0,'cards',?,?)",
                [item["card"]["id"].to_string(), item["card"].to_string()],
            )?;
            for m in item["messages"].as_array().unwrap() {
                db.execute(
                    "INSERT INTO records VALUES(0,'messages',?,?)",
                    [m["message_id"].as_str().unwrap(), &m.to_string()],
                )?;
            }
        }
        let mut list = vec![];
        for i in 1..=6 {
            let key = (
                snapshot["epoch_id"].as_str().unwrap().to_string(),
                i.to_string(),
            );
            let Loaded::Card(c) = lookup_archive(&mut db, 0, &Done::new(), Some(&key))? else {
                panic!()
            };
            assert!(version(&c), "card {i}");
            list.push(c);
        }
        Ok(list)
    }
    #[test]
    fn category_keeps_card_drafts_and_invalidates_low_selection() -> Result<()> {
        let mut local = Local::new(None);
        let c = fixture()?.remove(0);
        local.data = Loaded::Card(c.clone());
        let opts = &mut local.choices;
        assert!(!opts.may_change(&c, "todo_request"));
        assert!(opts.toggle(c.clone()).is_err());
        opts.options = Some(decision::Options {
            categories: vec![
                ("file_share".into(), "文件资料".into()),
                ("todo_request".into(), "待办请示".into()),
            ],
            low: true,
        });
        assert!(opts.may_change(&c, "todo_request"));
        assert!(!opts.may_change(&c, "file_share"));
        assert!(opts
            .category_review(&c, "todo_request")
            .contains("待办请示"));
        assert!(opts
            .category_review(&c, "todo_request")
            .contains("文件资料"));
        opts.toggle(c.clone()).unwrap();
        local.drafts.insert(c.key.clone(), "合成草稿".to_string());
        local.review = Some(Action::Category("todo_request".into()));
        assert_eq!(
            local.resolve(Ok(Outcome::Submitted("已改分类".into()))),
            Some(c.index)
        );
        assert!(local.done.is_empty() && local.choices.selected.is_empty());
        assert_eq!(local.drafts[&c.key], "合成草稿");
        Ok(())
    }
    #[test]
    fn explicit_selection_versions_and_serial_stop() -> Result<()> {
        let all = fixture()?;
        let mut local = Local::new(None);
        local.choices.options = Some(decision::Options {
            low: true,
            ..Default::default()
        });
        for i in [1, 2] {
            local.choices.toggle(all[i].clone()).unwrap();
            local.drafts.insert(all[i].key.clone(), "草稿".to_string());
        }
        assert!(local.choices.toggle(all[3].clone()).is_err());
        assert!(!local.choices.valid_batch("other"));
        let preview = local.choices.review();
        assert!(preview.contains("#2 ") && preview.contains("#3 ") && !preview.contains("#6 "));
        let mut changed = all[1].clone();
        changed.card["change_seq"] = json!(999);
        assert!(!local.choices.selected(&changed));
        let mut sent = vec![];
        let results = serial(
            &local.choices.selected,
            &Action::IgnoreLow,
            &AtomicBool::new(false),
            |_| true,
            |item, action| {
                assert_eq!(action, Action::IgnoreLow);
                sent.push(item.key.1.clone());
                Ok(Outcome::Recovered("上次结果".into()))
            },
        );
        assert_eq!(sent, ["2"]);
        local.finish_batch(results);
        assert_eq!(local.drafts.len(), 2);
        assert!(local.done.is_empty() && local.choices.report.as_ref().unwrap().contains("未执行"));
        let results = serial(
            &local.choices.selected,
            &Action::IgnoreLow,
            &AtomicBool::new(false),
            |item| item.key.1 == "2",
            |_, _| Ok(Outcome::Submitted("成功".into())),
        );
        local.finish_batch(results);
        assert_eq!(local.done.len(), 1);
        assert_eq!(local.drafts.len(), 1);
        assert_eq!(local.choices.selected[0].key.1, "3");
        let results = serial(
            &local.choices.selected,
            &Action::IgnoreLow,
            &AtomicBool::new(true),
            |_| true,
            |_, _| panic!("cancel must stop"),
        );
        assert!(results[0].is_err());
        Ok(())
    }
    #[test]
    fn empty_and_over_limit_cannot_submit() -> Result<()> {
        let mut opts = Choices::default();
        opts.options = Some(decision::Options {
            low: true,
            ..Default::default()
        });
        assert!(!opts.valid_batch("epoch"));
        assert!(serial(
            &[],
            &Action::IgnoreLow,
            &AtomicBool::new(false),
            |_| true,
            |_, _| panic!()
        )
        .is_empty());
        let mut c = fixture()?.remove(1);
        for id in 1..=9 {
            c.key.1 = id.to_string();
            c.card["id"] = json!(id);
            assert_eq!(opts.toggle(c.clone()).is_ok(), id <= 8);
        }
        assert!(opts.valid_batch(&c.key.0));
        let mut n = 0;
        let result = serial(
            &opts.selected,
            &Action::IgnoreLow,
            &AtomicBool::new(false),
            |_| true,
            |_, _| {
                n += 1;
                Err("权限变化".into())
            },
        );
        assert_eq!((n, result.len()), (1, 1));
        Ok(())
    }

    // Run alone so the process-local class registration cannot race the
    // existing panel tests. No visible window, popup, clipboard or network.
    #[test]
    #[ignore = "standalone hidden Win32 synthetic fixture"]
    fn hidden_controls_033() -> Result<()> {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("out/archive-checks")
            .join(format!(
                "choices-{}-{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)?
                    .as_nanos()
            ));
        let profile = crate::isolation::Profile::readonly(&root, crate::isolation::Area::Archive)?;
        let rows: Vec<Value> =
            serde_json::from_str(include_str!("../../../decision/category-wire.json"))?;
        let mut archive = Archive::open(&profile.path)?;
        archive.p1_snapshot(None, &rows[0]["response"])?;
        drop(archive);
        unsafe {
            Panels::register()?;
            let owner = CreateWindowExW(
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
            let mut pane =
                Pane::build_with_journal(owner, None, false, Some(true), Some(&profile.path))?;
            pane.archive_status(Some(6), "已同步", true)?;
            let wait = |p: &mut Pane| -> Result<()> {
                for _ in 0..400 {
                    p.desk_act(POLL)?;
                    let l = p.desk.as_ref().unwrap().local.as_ref().unwrap();
                    if l.job.is_none() && l.sending.is_none() {
                        return Ok(());
                    }
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
                anyhow::bail!("合成窗口等待超时")
            };
            let enabled =
                |p: &Pane, id| GetWindowLongW(p.ctrl(id), GWL_STYLE) as u32 & WS_DISABLED.0 == 0;
            wait(&mut pane)?;
            for id in [CATEGORY, LOW, BATCH, CLEAR] {
                assert!(!enabled(&pane, id));
            }
            for _ in 0..6 {
                if pane.test_card()["id"] == 2 {
                    break;
                }
                pane.desk_act(LIST_B)?;
                wait(&mut pane)?;
            }
            assert_eq!(pane.test_card()["id"], 2);
            let l = pane.desk.as_mut().unwrap().local.as_mut().unwrap();
            l.choices.options = Some(decision::Options {
                low: true,
                categories: vec![
                    ("file_share".into(), "文件资料".into()),
                    ("todo_request".into(), "待办请示".into()),
                ],
            });
            pane.desk_act(ORIGINAL)?;
            assert!(enabled(&pane, LOW) && enabled(&pane, CATEGORY));
            pane.desk_act(LOW)?;
            assert!(enabled(&pane, BATCH) && enabled(&pane, CLEAR));
            pane.desk_act(CLEAR)?;
            assert!(!enabled(&pane, BATCH) && !enabled(&pane, CLEAR));
            pane.desk_act(LOW)?;
            pane.desk_act(BATCH)?;
            assert!(
                string(pane.ctrl(BODY)).contains("#2 ") && !string(pane.ctrl(BODY)).contains("#6 ")
            );
            assert!(enabled(&pane, CONFIRM) && !enabled(&pane, LOW) && !enabled(&pane, CLEAR));
            pane.desk_act(CANCEL)?;
            assert!(enabled(&pane, BATCH));
            pane.desk_act(BATCH)?;
            pane.mock_decision(Ok("模拟低优忽略成功".into()));
            pane.desk_act(CONFIRM)?;
            pane.desk_act(CONFIRM)?;
            wait(&mut pane)?;
            assert!(string(pane.ctrl(BODY)).contains("已忽略"));
            assert!(!enabled(&pane, BATCH));
            pane.desk_act(CANCEL)?;
            wait(&mut pane)?;
            assert!(string(pane.ctrl(STATUS)).contains("/ 5"));
            drop(pane);
            DestroyWindow(owner)?;
        }
        Ok(())
    }
}

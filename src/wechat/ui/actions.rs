use super::*;

impl Pane {
    unsafe fn ask(&mut self, action: Confirm, label: &str, tip: &str) {
        self.confirm = Some(action);
        self.set(ACCEPT, label);
        self.set(INFO, tip);
        self.controls();
    }
    unsafe fn selected(&self) -> Result<&Message> {
        let row = self
            .index(ROWS)
            .and_then(|i| self.chat.visible.get(i))
            .and_then(|i| self.chat.messages.get(*i))
            .context("请选择单条消息")?;
        ensure!(
            Some(&row.id) == self.chat.selected.as_ref()
                && Some(&row.contact) == self.person.as_ref(),
            "选择已变化，请重新选择"
        );
        Ok(row)
    }
    unsafe fn begin(&mut self) -> Result<()> {
        ensure!(!self.recap, "请先切回原文选择单条消息");
        let row = self.selected()?;
        let tasks = self.tasks.as_deref().context("尚未连接待办库")?;
        ensure!(
            !link::linked(tasks, &row.id)?,
            "这条消息已经转过待办，请勿重复创建"
        );
        let lists = link::lists(tasks)?;
        ensure!(!lists.is_empty(), "还没有可用清单，请先在待办面板同步清单");
        self.fill(LIST, lists.iter().map(|(_, name)| name.clone()), None)?;
        self.set(TITLE, "");
        self.set(DUE, "");
        self.draft = Some(Draft {
            contact: row.contact.clone(),
            message: row.id.clone(),
            lists,
        });
        self.set(
            INFO,
            "手填标题并选择清单。日期可留空。原文、联系人和消息标识不会附在待办中。",
        );
        self.controls();
        if IsWindowVisible(self.h).as_bool() {
            let _ = SetFocus(self.ctrl(TITLE));
        }
        Ok(())
    }
    unsafe fn review(&mut self) -> Result<()> {
        let draft = self.draft.as_ref().context("请先选择消息")?;
        let title = native::text(self.ctrl(TITLE)).trim().to_string();
        ensure!(
            !title.is_empty() && !title.chars().any(char::is_control),
            "请填写单行待办标题"
        );
        let (list, name) = self
            .index(LIST)
            .and_then(|i| draft.lists.get(i))
            .context("请选择目标清单")?;
        let due = date(&native::text(self.ctrl(DUE)))?;
        let tip = format!(
            "请核对标题、清单和日期。确认后加入本机队列，联网后同步至 Google Tasks。\r\n{}  ·  {}",
            compact(name, 22),
            due.as_deref().unwrap_or("无截止日")
        );
        self.set(TITLE, &title);
        self.set(DUE, due.as_deref().unwrap_or(""));
        self.ask(
            Confirm::Queue {
                title,
                list: list.clone(),
                due,
            },
            "确认加入",
            &tip,
        );
        Ok(())
    }
    unsafe fn accept(&mut self) -> Result<()> {
        let action = self.confirm.clone().context("没有待确认的操作")?;
        let mut db = Store::open(&self.path)?;
        let result = match action {
            Confirm::Record(on) => {
                ensure!(db.enabled()? != on, "记录状态已变化，请取消后刷新");
                db.enable(on)?;
                if on {
                    "记录已开启，仅采集开启后的新私聊。"
                } else {
                    "记录已暂停，原记录保留。"
                }
            }
            Confirm::Follow(id, on) => {
                ensure!(
                    db.contacts()?
                        .iter()
                        .any(|c| c.id == id && c.followed != on),
                    "关注状态已变化，请取消后刷新"
                );
                db.follow(&id, on)?;
                if on {
                    "已恢复关注，停记期间不回补。"
                } else {
                    "已移入小黑屋，不再记录双方新消息。已提交的总结材料无法撤回。"
                }
            }
            Confirm::Category(id, work) => {
                ensure!(
                    db.contacts()?.iter().any(|c| c.id == id && c.work != work),
                    "分类已变化，请取消后刷新"
                );
                db.classify(&id, work)?;
                "已更新联系人分类，历史记录不变。"
            }
            Confirm::Queue { title, list, due } => {
                let draft = self.draft.as_ref().context("草稿已失效")?;
                let msg = db.message(&draft.message)?;
                ensure!(
                    msg.id == draft.message
                        && msg.contact == draft.contact
                        && self.selected()?.id == draft.message,
                    "来源已变化，请取消后重新选择消息"
                );
                let tasks = self.tasks.as_deref().context("待办库不可用")?;
                ensure!(!link::linked(tasks, &msg.id)?, "这条消息已经转过待办");
                ensure!(
                    link::lists(tasks)?
                        .iter()
                        .any(|l| l.0 == list && draft.lists.contains(l)),
                    "清单已变化，请取消后重新选择"
                );
                link::queue(tasks, &db, &msg.id, &list, &title, due.as_deref())?;
                super::super::TASK_QUEUED.store(true, std::sync::atomic::Ordering::Release);
                "已加入本机待办队列。原文与联系人未附加。"
            }
        };
        drop(db);
        self.confirm = None;
        self.draft = None;
        self.controls();
        if self.refresh(self.blocked, true).is_ok() {
            self.set(INFO, result);
        } else {
            self.set(INFO, "操作已保存，列表暂时未能更新，请刷新。");
        }
        Ok(())
    }

    pub(super) unsafe fn command(&mut self, id: usize) -> Result<()> {
        if id == CANCEL {
            if self.confirm.take().is_none() {
                self.draft = None;
            }
            self.controls();
            self.set(
                INFO,
                if self.draft.is_some() {
                    "可修改标题、清单及日期，再核对提交。"
                } else {
                    "操作已取消。"
                },
            );
            return Ok(());
        }
        if self.confirm.is_some() {
            if id == ACCEPT {
                self.accept()?;
            }
            return Ok(());
        }
        if self.draft.is_some() {
            if id == REVIEW {
                self.review()?;
            }
            return Ok(());
        }
        match id {
            ORIGINAL | RECAP => {
                self.recap = id == RECAP;
                self.view();
            }
            REFRESH => self.refresh(self.blocked, true)?,
            ALL | BLOCK => self.refresh(id == BLOCK, (id == BLOCK) == self.blocked)?,
            PEOPLE => {
                let Some(c) = self.index(PEOPLE).and_then(|i| self.contacts.get(i)) else {
                    return Ok(());
                };
                if Some(&c.id) == self.person.as_ref() {
                    return Ok(());
                }
                let id = c.id.clone();
                self.person = Some(id.clone());
                self.chat = Conversation::default();
                let messages = Store::open(&self.path).and_then(|db| db.messages(&id));
                if let Err(e) = messages {
                    self.render()?;
                    return Err(e);
                }
                self.chat = Conversation::load(messages?, None, None);
                self.render()?;
            }
            DAY => {
                let Some(day) = self.index(DAY).and_then(|i| self.chat.days.get(i)).cloned() else {
                    return Ok(());
                };
                if Some(&day) == self.chat.day.as_ref() {
                    return Ok(());
                }
                self.chat =
                    Conversation::load(std::mem::take(&mut self.chat.messages), Some(&day), None);
                self.render()?;
            }
            ROWS if !self.recap => {
                self.chat.selected = self
                    .index(ROWS)
                    .and_then(|i| self.chat.visible.get(i))
                    .map(|&i| self.chat.messages[i].id.clone());
                self.detail();
                self.controls();
                self.set(INFO, HELP);
            }
            RECORD => {
                if self.recording {
                    self.ask(
                        Confirm::Record(false),
                        "确认暂停",
                        "暂停后不再记录新消息，原记录保留。再次开启不会补录暂停期间的聊天。",
                    );
                } else {
                    self.ask(Confirm::Record(true),"确认开启","只读采集开启后的新私聊，双方消息保存在本机，未加密。\r\n不导入历史，不采集群聊、公众号或朋友圈，不会代发消息。");
                }
            }
            CLASSIFY | FOLLOW => {
                let c = self.contact().context("请选择联系人")?.clone();
                ensure!(
                    self.index(PEOPLE)
                        .and_then(|i| self.contacts.get(i))
                        .is_some_and(|row| row.id == c.id),
                    "联系人已变化，请刷新"
                );
                let name = compact(&c.name, 20);
                if id == CLASSIFY {
                    self.ask(
                        Confirm::Category(c.id, !c.work),
                        "确认分类",
                        &format!(
                            "将「{name}」转为{}。只影响后续消息，历史不搬迁，也不会更改关注状态。",
                            category(!c.work)
                        ),
                    );
                } else if c.followed {
                    self.ask(Confirm::Follow(c.id,false),"确认停记",&format!("不再关注「{name}」并移入小黑屋？后续双方消息不再记录或使用。\r\n原记录和已建任务保留，已提交的总结材料无法撤回。"));
                } else {
                    self.ask(
                        Confirm::Follow(c.id, true),
                        "确认恢复",
                        &format!(
                            "恢复关注「{name}」？保留{}分类，记录开启时只收之后的新消息，不回补。",
                            category(c.work)
                        ),
                    );
                }
            }
            TASK => self.begin()?,
            _ => {}
        }
        Ok(())
    }
}

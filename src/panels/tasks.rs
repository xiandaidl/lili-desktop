use super::*;
use shanhe_archive::tasks::{List, Store, Task};
use windows::Win32::UI::Input::KeyboardAndMouse::{EnableWindow, IsWindowEnabled};

pub(super) const TASK_TITLE: usize = 130;
pub(super) const TASK_DATE: usize = 131;
pub(super) const TIP: usize = 144;
pub(super) struct TaskPanel {
    db: Store,
    path: PathBuf,
    lists: Vec<List>,
    pub total: Option<usize>,
    pub connected: bool,
    pub(super) readonly: bool,
    pub(super) production_rw: bool,
    rows: Vec<Task>,
    selected: Option<i64>,
    target: String,
    mode: Mode,
    #[cfg(test)]
    pub day: Option<String>,
}
#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Browse,
    Create,
    Edit,
}
fn can_edit(row: &Task) -> bool {
    !row.deleted && matches!(row.state.as_str(), "" | "queued")
}
impl TaskPanel {
    pub fn new(path: &Path) -> Result<Self> {
        let readonly = path.file_name() == Some(crate::isolation::PROD_TASK_FILE.as_ref());
        let production_rw = path.file_name() == Some(crate::isolation::PROD_RW_FILE.as_ref());
        ensure!(
            !crate::PRODUCTION || cfg!(test) || production_rw,
            "正式版仅允许打开正式任务库"
        );
        let remote =
            production_rw || readonly || path.file_name() == Some(crate::task_sync::FILE.as_ref());
        let db = if remote {
            Store::open(path)?
        } else {
            Store::preview(path)?
        };
        Ok(Self {
            db,
            path: path.to_owned(),
            lists: vec![],
            total: None,
            connected: !remote,
            readonly,
            production_rw,
            rows: vec![],
            selected: None,
            target: String::new(),
            mode: Mode::Browse,
            #[cfg(test)]
            day: None,
        })
    }
    pub(super) fn screen(&self) -> Option<(usize, Vec<String>)> {
        if !self.connected {
            return None;
        }
        super::screen::read(&self.path, self.total)
    }
    fn today(&self) -> String {
        #[cfg(test)]
        if let Some(d) = &self.day {
            return d.clone();
        }
        let d = unsafe { windows::Win32::System::SystemInformation::GetLocalTime() };
        format!("{:04}-{:02}-{:02}", d.wYear, d.wMonth, d.wDay)
    }
    fn current(&self) -> Option<&Task> {
        self.rows.iter().find(|r| Some(r.id) == self.selected)
    }
    fn default_list(&self) -> Option<&List> {
        let mut selected = self.lists.iter().filter(|l| l.selected);
        let first = selected.next();
        if first.is_some() && selected.next().is_none() {
            return first;
        }
        self.lists
            .iter()
            .find(|l| l.preferred)
            .or(first)
            .or(self.lists.first())
    }
    pub(super) fn choose(&mut self, id: &str) -> Result<()> {
        ensure!(
            self.mode == Mode::Create && self.lists.iter().any(|l| l.id == id),
            "只能为新任务选择清单"
        );
        self.target = id.to_owned();
        Ok(())
    }
    pub(super) fn toggle(&mut self, index: usize) -> Result<()> {
        let l = &self.lists[index];
        self.db.select(Some(&l.id), !l.selected)
    }
}
fn safe(s: &str) -> String {
    s.replace(['\t', '\n', '\r'], " ")
}
fn row_text(t: &Task, today: &str) -> String {
    let due = t.due.get(5..).unwrap_or("无期限");
    let prefix = match t.state.as_str() {
        "" => "",
        "queued" => "·  ",
        "conflict" | "failed" | "review" => "!  ",
        _ => "…  ",
    };
    format!(
        "{due}\t{}\t{}\t{prefix}{}",
        safe(&t.list_name),
        t.status(today),
        safe(&t.title)
    )
}
pub(super) unsafe fn popup(
    owner: HWND,
    ctrl: HWND,
    items: &[(String, bool)],
) -> Result<Option<usize>> {
    let mut pos = RECT::default();
    GetWindowRect(ctrl, &mut pos)?;
    let menu = CreatePopupMenu()?;
    let result = (|| -> Result<Option<usize>> {
        for (i, (name, on)) in items.iter().enumerate() {
            let label = HSTRING::from(safe(name).replace('&', "&&"));
            AppendMenuW(
                menu,
                if *on {
                    MF_STRING | MF_CHECKED
                } else {
                    MF_STRING
                },
                i + 1,
                &label,
            )?;
        }
        let picked = TrackPopupMenu(
            menu,
            TPM_RETURNCMD | TPM_RIGHTBUTTON,
            pos.left,
            pos.bottom,
            0,
            owner,
            None,
        )
        .0;
        Ok((picked as usize)
            .checked_sub(1)
            .filter(|i| *i < items.len()))
    })();
    let _ = DestroyMenu(menu);
    result
}
pub(super) unsafe fn draw_row(di: &DRAWITEMSTRUCT) -> LRESULT {
    let dc = di.hDC;
    let idx = di.itemID as usize;
    let selected = di.itemState.0 & 1 != 0;
    let notes = GetDlgItem(
        GetParent(di.hwndItem).unwrap_or_default(),
        theme::EMPTY as i32,
    )
    .is_ok();
    let c = crate::skin::palette();
    let bg = if selected {
        c.selected
    } else if notes {
        c.side
    } else {
        c.surface
    };
    FillRect(dc, &di.rcItem, brush(dc, bg));
    if di.itemID == u32::MAX {
        return LRESULT(1);
    }
    let len = SendMessageW(di.hwndItem, LB_GETTEXTLEN, WPARAM(idx), LPARAM(0)).0;
    if len <= 0 {
        return LRESULT(1);
    }
    let mut text = vec![0u16; len as usize + 1];
    if SendMessageW(
        di.hwndItem,
        LB_GETTEXT,
        WPARAM(idx),
        LPARAM(text.as_mut_ptr() as isize),
    )
    .0 < 0
    {
        return LRESULT(1);
    }
    let line = String::from_utf16_lossy(&text[..len as usize]);
    if notes {
        return theme::note_row(di, &line);
    }
    theme::task_row(di, &line);
    LRESULT(1)
}
impl Pane {
    pub(super) fn task_editing(&self) -> bool {
        self.tasks.as_ref().is_some_and(|t| t.mode != Mode::Browse)
    }
    pub(super) unsafe fn discard_task(&self) -> bool {
        crate::confirm::ask(
            self.h,
            w!("放弃还没有保存的任务修改？"),
            w!("Google Tasks"),
            MB_YESNO | MB_DEFBUTTON2 | MB_ICONQUESTION,
        ) == IDYES
    }

    pub(super) unsafe fn task_refresh(&mut self, q: &str) -> Result<()> {
        let t = self.tasks.as_mut().unwrap();
        if t.mode != Mode::Browse {
            return Ok(());
        }
        let today = t.today();
        t.lists = t.db.lists()?;
        t.total = if !t.connected || t.lists.is_empty() {
            None
        } else {
            t.db.total()?
        };
        t.rows = t.db.view(self.view, q.trim(), &today)?;
        let idx = t
            .rows
            .iter()
            .position(|r| Some(r.id) == t.selected)
            .unwrap_or(0);
        t.selected = t.rows.get(idx).map(|r| r.id);
        let t = self.tasks.as_ref().unwrap();
        self.set(
            STATUS,
            &format!(
                "已选清单未完成  {}",
                t.total.map_or("—".into(), |n| n.to_string())
            ),
        )?;
        let selected = t.lists.iter().filter(|l| l.selected).collect::<Vec<_>>();
        let which = match selected.as_slice() {
            [] => "未选清单".into(),
            [l] => l.title.clone(),
            all if all.len() == t.lists.len() => format!("全部清单（{}）", all.len()),
            other => format!("已选 {}/{} 份清单", other.len(), t.lists.len()),
        };
        self.set(LIST_A, &format!("{which}   ▾"))?;
        let (n, conflicts) = t.db.queue_counts()?;
        self.set(
            LIST_B,
            &if t.readonly {
                "仅查看任务".to_string()
            } else if conflicts > 0 {
                format!("待核对  {conflicts}    ▾")
            } else if n > 0 {
                if t.production_rw {
                    format!("同步队列  {n}    ▾")
                } else {
                    format!("本地队列  {n}    ▾")
                }
            } else {
                if t.production_rw {
                    "同步队列为空".to_string()
                } else {
                    "本地队列为空".to_string()
                }
            },
        )?;
        let _ = EnableWindow(self.ctrl(LIST_B), n > 0);
        for (i, name) in VIEWS.iter().enumerate() {
            self.set(
                VIEW + i,
                &format!("{}{name}", if self.view == i { "✓ " } else { "" }),
            )?;
        }
        self.send(LIST, LB_RESETCONTENT, 0, 0);
        for r in &t.rows {
            let text = HSTRING::from(row_text(r, &today));
            ensure!(
                self.send(LIST, LB_ADDSTRING, 0, text.as_ptr() as _) >= 0,
                "无法载入任务"
            );
        }
        if t.selected.is_some() {
            self.send(LIST, LB_SETCURSEL, idx, 0);
        }
        self.task_details()
    }
    unsafe fn task_details(&self) -> Result<()> {
        let t = self.tasks.as_ref().unwrap();
        let edit = self.task_editing();
        let create = t.mode == Mode::Create;
        let row = t.current().filter(|_| !create);
        self.set(TASK_TITLE, row.map_or("", |r| &r.title))?;
        self.set(TASK_DATE, row.map_or("", |r| &r.due))?;
        self.set(
            BODY,
            &row.map(|r| r.notes.replace("\r\n", "\n").replace('\n', "\r\n"))
                .unwrap_or_default(),
        )?;
        let name = if create {
            t.lists
                .iter()
                .find(|l| l.id == t.target)
                .map_or("", |l| l.title.as_str())
        } else {
            row.map_or("", |r| r.list_name.as_str())
        };
        let caption = if name.is_empty() { "—" } else { name };
        self.set(
            BIN,
            &format!("{caption}{}", if create { "   ▾" } else { "" }),
        )?;
        self.set(
            SHARE,
            if row.is_some_and(|r| r.done) {
                "恢复未完成"
            } else {
                "标为完成"
            },
        )?;
        self.set(REMOVE, if edit { "取消" } else { "删除" })?;
        let can = row.is_some_and(can_edit);
        let tip = if t.readonly {
            if t.lists.is_empty() {
                "等待清单同步完成。"
            } else if !t.lists.iter().any(|l| l.selected) {
                "请在上方选择要查看的清单。"
            } else if t.total.is_none() {
                "当前仅显示本机缓存，未完成总数待核对。"
            } else if row.is_none() {
                "没有符合条件的任务"
            } else {
                "任务为只读。清单选择和筛选仅影响本机显示。"
            }
        } else if t.production_rw && edit {
            if !t.connected {
                "暂未连接。保存后会在下次联网时提交到 Google。"
            } else if create {
                "保存到所选 Google 清单。点击日历选择截止日，可留空。"
            } else {
                "保存后同步到 Google。清空日期可移除截止日期。"
            }
        } else if create {
            "点击日历选择截止日，留空表示无期限。"
        } else if edit {
            "已有任务的清单固定。清空日期后保存可取消期限。"
        } else if !t.lists.iter().any(|l| l.selected) {
            "请选择清单，或新建一项任务"
        } else if t.total.is_none() {
            "清单尚未同步完整，暂不显示总数。"
        } else if row.is_none() {
            "没有符合条件的任务"
        } else if !can {
            "此项需要核对，请打开上方队列。"
        } else if row.is_some_and(|r| r.state == "queued") {
            if t.production_rw {
                "等待同步到 Google。提交前可在上方队列撤销。"
            } else {
                "已保存在本机。可在上方队列中查看或撤销。"
            }
        } else {
            "仅显示用户备注。编辑不会改变任务所属清单。"
        };
        self.set(TIP, tip)?;
        for id in [TASK_TITLE, TASK_DATE, BODY] {
            self.send(id, EM_SETREADONLY, (!edit) as usize, 0);
        }
        crate::date_picker::task_shortcut(
            self.ctrl(TASK_DATE),
            row.filter(|_| !t.readonly && !edit && can).map(|r| r.id),
        );
        for id in (VIEW..=LIST_A).chain([FIND, LIST, NEW]) {
            let _ = EnableWindow(self.ctrl(id), !edit);
        }
        let _ = EnableWindow(self.ctrl(LIST_B), !edit && t.db.queue_counts()?.0 > 0);
        for id in [PIN, SHARE, REMOVE] {
            let _ = EnableWindow(self.ctrl(id), (!edit && can) || (id == REMOVE && edit));
        }
        let _ = EnableWindow(self.ctrl(BIN), create);
        for (id, on) in [(SAVE, edit), (SHARE, !edit)] {
            let _ = ShowWindow(self.ctrl(id), if on { SW_SHOWNA } else { SW_HIDE });
        }
        if t.readonly {
            for id in [NEW, PIN, SHARE, REMOVE, SAVE, LIST_B] {
                let _ = EnableWindow(self.ctrl(id), false);
                if id != LIST_B {
                    let _ = ShowWindow(self.ctrl(id), SW_HIDE);
                }
            }
        }
        if edit && IsWindowVisible(self.h).as_bool() {
            let _ = SetFocus(self.ctrl(TASK_TITLE));
        }
        Ok(())
    }
    unsafe fn queue_menu(&mut self) -> Result<()> {
        let t = self.tasks.as_ref().unwrap();
        let rows = t.db.pending()?;
        if rows.is_empty() {
            return Ok(());
        }
        let options = rows
            .iter()
            .map(|r| {
                let label = match r.state.as_str() {
                    "queued" if r.deleted => "删除",
                    "queued" if r.remote.is_none() => "新建",
                    "queued" => "修改",
                    _ => &r.reason,
                };
                (
                    format!(
                        "{label}  ·  {}  /  {}",
                        r.list_name,
                        r.title.chars().take(45).collect::<String>()
                    ),
                    false,
                )
            })
            .collect::<Vec<_>>();
        let Some(i) = popup(self.h, self.ctrl(LIST_B), &options)? else {
            return Ok(());
        };
        let draft = &rows[i];
        let latest = t.db.latest(draft)?;
        let describe = |r: &Task| {
            format!(
                "{}  ·  {}  ·  {}\n{}\n{}",
                r.list_name,
                r.status(&t.today()),
                if r.due.is_empty() {
                    "无期限"
                } else {
                    &r.due
                },
                r.title,
                r.notes
            )
        };
        let local = describe(draft);
        let server = latest.as_ref().filter(|r| !r.deleted).map(describe);
        let summary = format!(
            "本地修改\n{local}\n\n最近同步的版本\n{}",
            server.as_deref().unwrap_or("无可用版本")
        );
        if draft.state == "review" {
            let first = HSTRING::from(format!(
                "工作台未查到这笔操作，无法判定 Google 是否已经执行。\n操作编号 {}\n\n请先在 Google Tasks 逐项核对清单、任务和状态。已完成核对并继续核销？\n\n{summary}",
                draft.op
            ));
            if crate::confirm::ask(
                self.h,
                &first,
                w!("核对单笔任务"),
                MB_YESNO | MB_DEFBUTTON2 | MB_ICONQUESTION,
            ) != IDYES
            {
                return Ok(());
            }
            let second = HSTRING::from(format!(
                "仅核销「{}」中的「{}」？\n操作编号 {}\n\n本机将撤下这笔修改并停止查单，保留操作编号和核对记录。不会重发、撤销 Google 上的操作或标记同步成功。未同步的草稿将不再显示，核销后无法撤回。",
                draft.list_name, draft.title.chars().take(80).collect::<String>(), draft.op
            ));
            if crate::confirm::ask(
                self.h,
                &second,
                w!("确认单笔核销"),
                MB_YESNO | MB_DEFBUTTON2 | MB_ICONWARNING,
            ) != IDYES
            {
                return Ok(());
            }
            self.tasks
                .as_mut()
                .unwrap()
                .db
                .settle_missing(draft, latest.as_ref())?;
            return self.refresh();
        }
        let keep = if draft.state == "conflict" && server.is_some() {
            let action = if t.production_rw && draft.deleted {
                "删除 Google 上的最新版本"
            } else if t.production_rw {
                "将本地版本提交到 Google"
            } else {
                "用本地版本重新排队"
            };
            let msg = HSTRING::from(format!(
                "{summary}\n\n选“是”{action}，选“否”采用最近同步的版本。\n选“取消”暂不处理。"
            ));
            match crate::confirm::ask(
                self.h,
                &msg,
                w!("核对任务冲突"),
                MB_YESNOCANCEL | MB_DEFBUTTON3 | MB_ICONQUESTION,
            ) {
                IDYES => true,
                IDNO => false,
                _ => return Ok(()),
            }
        } else if matches!(draft.state.as_str(), "queued" | "failed" | "conflict") {
            let msg = HSTRING::from(format!(
                "{summary}\n\n是否撤销这项本地修改？尚未同步的新任务也会被移除。"
            ));
            if crate::confirm::ask(
                self.h,
                &msg,
                w!("本地队列"),
                MB_YESNO | MB_DEFBUTTON2 | MB_ICONQUESTION,
            ) != IDYES
            {
                return Ok(());
            }
            false
        } else {
            crate::confirm::ask(
                self.h,
                &HSTRING::from(format!("{summary}\n\n{}", draft.reason)),
                w!("等待核对"),
                MB_OK,
            );
            return Ok(());
        };
        self.tasks.as_mut().unwrap().db.resolve(draft, keep)?;
        self.refresh()
    }
    // A posted click may follow a refresh or a selection change. Check the
    // original task key against both the model and the actual list selection.
    pub(super) unsafe fn task_date_click(&mut self, key: usize) -> Result<()> {
        let Some(t) = self.tasks.as_ref() else {
            return Ok(());
        };
        if key == 0 || t.readonly || t.mode != Mode::Browse {
            return Ok(());
        }
        let index = self.send(LIST, LB_GETCURSEL, 0, 0) as usize;
        let Some(row) = t.rows.get(index) else {
            return Ok(());
        };
        if t.selected != Some(row.id)
            || row.id as usize != key
            || !can_edit(row)
            || !IsWindowEnabled(self.ctrl(PIN)).as_bool()
            || !IsWindowEnabled(self.ctrl(TASK_DATE)).as_bool()
        {
            return Ok(());
        }
        self.task_act(PIN)?;
        if self.task_editing() {
            crate::date_picker::open_task(self.ctrl(TASK_DATE))?;
        }
        Ok(())
    }
    pub(super) unsafe fn task_act(&mut self, id: usize) -> Result<()> {
        if id == FILTER {
            let _ = KillTimer(self.h, FILTER);
        }
        // Reject menu, accelerator and posted actions even when the buttons are hidden.
        if self.tasks.as_ref().is_some_and(|t| t.readonly)
            && !matches!(id, LIST_A | VIEW..=125 | FILTER | LIST)
        {
            return Ok(());
        }
        let anchor = self.ctrl(id);
        let t = self.tasks.as_mut().unwrap();
        if t.mode != Mode::Browse {
            match id {
                BIN if t.mode == Mode::Create => {
                    let options = t
                        .lists
                        .iter()
                        .map(|l| (l.title.clone(), l.id == t.target))
                        .collect::<Vec<_>>();
                    if let Some(i) = popup(self.h, anchor, &options)? {
                        t.choose(&t.lists[i].id.clone())?;
                        return self.set(BIN, &format!("{}   ▾", options[i].0));
                    }
                    return Ok(());
                }
                REMOVE => t.mode = Mode::Browse,
                SAVE => {
                    let (title, notes, due) = (
                        string(self.ctrl(TASK_TITLE)),
                        string(self.ctrl(BODY)),
                        string(self.ctrl(TASK_DATE)),
                    );
                    let t = self.tasks.as_mut().unwrap();
                    let old = t.current().filter(|_| t.mode == Mode::Edit).cloned();
                    let saved = t.db.save(old.as_ref(), &t.target, &title, &notes, &due)?;
                    t.selected = Some(saved);
                    t.mode = Mode::Browse;
                    self.view = if old.is_some_and(|r| r.done) { 5 } else { 0 };
                    self.set(FIND, "")?;
                    let _ = KillTimer(self.h, FILTER);
                }
                _ => return Ok(()),
            }
            return self.refresh();
        }
        match id {
            LIST_A => {
                let mut options = vec![
                    ("选择全部".to_string(), false),
                    ("全部取消".to_string(), false),
                ];
                options.extend(t.lists.iter().map(|l| (l.title.clone(), l.selected)));
                match popup(self.h, anchor, &options)? {
                    Some(0) => t.db.select(None, true)?,
                    Some(1) => t.db.select(None, false)?,
                    Some(n) => t.toggle(n - 2)?,
                    None => return Ok(()),
                }
            }
            LIST_B => return self.queue_menu(),
            VIEW..=125 => self.view = id - VIEW,
            FILTER => {}
            LIST => {
                let idx = self.send(LIST, LB_GETCURSEL, 0, 0) as usize;
                let t = self.tasks.as_mut().unwrap();
                t.selected = t.rows.get(idx).map(|r| r.id);
                return self.task_details();
            }
            NEW => {
                t.target = t
                    .default_list()
                    .ok_or_else(|| anyhow::anyhow!("目前没有可用清单"))?
                    .id
                    .clone();
                t.mode = Mode::Create;
                return self.task_details();
            }
            PIN | SHARE | REMOVE => {
                let Some(row) = t.current().cloned() else {
                    return Ok(());
                };
                match id {
                    PIN => {
                        if !can_edit(&row) {
                            return Ok(());
                        }
                        t.target = row.list.clone();
                        t.mode = Mode::Edit;
                        return self.task_details();
                    }
                    SHARE => t.db.change(&row, false)?,
                    _ => {
                        let msg = HSTRING::from(if t.production_rw && row.remote.is_some() {
                            format!("从 Google Tasks 的「{}」清单删除「{}」？\n该操作会同步到其他设备。离线时将在恢复连接后提交。", row.list_name, row.title)
                        } else if t.production_rw {
                            format!("取消创建尚未提交的本机任务「{}」？", row.title)
                        } else {
                            format!("删除任务「{}」？", row.title)
                        });
                        if crate::confirm::ask(
                            self.h,
                            &msg,
                            w!("Google Tasks"),
                            MB_YESNO | MB_DEFBUTTON2 | MB_ICONQUESTION,
                        ) != IDYES
                        {
                            return Ok(());
                        }
                        t.db.change(&row, true)?;
                    }
                }
            }
            _ => return Ok(()),
        }
        self.refresh()
    }
}

#[cfg(test)]
#[test]
fn hidden_task_date_shortcut_200pct() -> Result<()> {
    use crate::date_picker::{test_select, EDIT_TASK_DATE};
    use windows::Win32::UI::Controls::EM_GETMARGINS;
    let file = std::env::temp_dir().join(format!(
        "shanhe-date-{}-{}.sqlite",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_nanos()
    ));
    unsafe {
        super::tests::register_test_panels()?;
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
        TEST_SCALE.with(|v| v.set(Some(2.0)));
        let mut pane = Pane::build(root, Some(&file), true)?;
        pane.tasks.as_mut().unwrap().day = Some("2026-12-23".into());
        pane.refresh()?;
        let panel = pane.h;
        assert!(!IsWindowVisible(panel).as_bool());
        let field = pane.ctrl(TASK_DATE);
        let icon = GetWindow(field, GW_CHILD)?;
        // Exercise the real multiline EDIT's internal selection/focus paint code
        // without activating any window or moving the user's keyboard focus.
        SendMessageW(field, WM_SETFOCUS, WPARAM(0), LPARAM(0));
        pane.send(TASK_DATE, EM_SETSEL, 0, -1);
        let _ = RedrawWindow(
            field,
            None,
            None,
            RDW_ERASE | RDW_INVALIDATE | RDW_UPDATENOW | RDW_ALLCHILDREN,
        );
        let verify_icon = || -> Result<()> {
            assert_eq!(GetParent(icon)?, field);
            assert_ne!(
                GetWindowLongW(field, GWL_STYLE) as u32 & WS_CLIPCHILDREN.0,
                0
            );
            assert_ne!(GetWindowLongW(icon, GWL_STYLE) as u32 & WS_VISIBLE.0, 0);
            let mut bounds = RECT::default();
            let mut button = RECT::default();
            GetClientRect(field, &mut bounds)?;
            GetWindowRect(icon, &mut button)?;
            let mut origin = POINT::default();
            let _ = ClientToScreen(field, &mut origin);
            assert_eq!((bounds.right, bounds.bottom), (278, 52));
            assert!(button.right - button.left >= 32 && button.bottom - button.top >= 32);
            assert!(button.top > origin.y && button.bottom < origin.y + bounds.bottom);
            assert!((button.top + button.bottom - 2 * origin.y - bounds.bottom).abs() <= 1);
            let margin = (SendMessageW(field, EM_GETMARGINS, WPARAM(0), LPARAM(0)).0 >> 16) as i32;
            assert!(
                button.left >= origin.x + bounds.right - margin
                    && button.right <= origin.x + bounds.right
            );
            Ok(())
        };
        verify_icon()?;
        if let Some(out) = std::env::var_os("SHANHE_DATE_PROOF") {
            let folder = PathBuf::from(out);
            std::fs::create_dir_all(&folder)?;
            capture(panel, &folder.join("tasks-date-200.bmp"), false)?;
            capture(icon, &folder.join("tasks-calendar-icon-200.bmp"), true)?;
        }
        SendMessageW(field, WM_KILLFOCUS, WPARAM(0), LPARAM(0));
        let mut panels = Panels::default();
        panels.tools[2] = Some(pane);
        let click = |target: HWND| {
            SendMessageW(target, WM_LBUTTONDOWN, WPARAM(1), LPARAM(10 | (10 << 16)));
            let mut msg = MSG::default();
            PeekMessageW(&mut msg, panel, EDIT_TASK_DATE, EDIT_TASK_DATE, PM_REMOVE)
                .as_bool()
                .then_some(msg)
        };
        let stale = click(icon).unwrap();
        let pane = panels.tools[2].as_mut().unwrap();
        pane.send(LIST, LB_SETCURSEL, 1, 0);
        pane.act(LIST)?;
        panels.dispatch(&stale);
        assert!(!panels.tools[2].as_ref().unwrap().task_editing());
        let disabled = click(field).unwrap();
        let _ = EnableWindow(field, false);
        panels.dispatch(&disabled);
        assert!(!panels.tools[2].as_ref().unwrap().task_editing());
        let _ = EnableWindow(field, true);
        for target in [icon, field] {
            let before = string(field);
            panels.dispatch(&click(target).unwrap());
            let pane = panels.tools[2].as_mut().unwrap();
            assert!(pane.task_editing());
            test_select(field, "2028-02-29")?;
            assert_eq!(string(field), "2028-02-29");
            verify_icon()?;
            pane.act(REMOVE)?;
            assert_eq!(string(field), before);
            assert_eq!(pane.tasks.as_ref().unwrap().db.queue_counts()?, (0, 0));
        }
        let pane = panels.tools[2].as_mut().unwrap();
        pane.tasks.as_mut().unwrap().rows[1].state = "conflict".into();
        pane.task_details()?;
        assert!(click(icon).is_none());
        pane.act(PIN)?;
        assert!(!pane.task_editing());
        pane.tasks.as_mut().unwrap().readonly = true;
        pane.refresh()?;
        assert!(click(icon).is_none());
        assert_eq!(pane.tasks.as_ref().unwrap().db.queue_counts()?, (0, 0));
        drop(panels);
        DestroyWindow(root)?;
    }
    let _ = std::fs::remove_file(file);
    Ok(())
}

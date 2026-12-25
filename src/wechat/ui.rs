//! Modeless local private-message browser. Native child notifications are
//! handled by our own window on the existing UI thread, never a nested loop.
use super::{link, Contact, Message, Store};
use anyhow::{ensure, Context, Result};
use std::{
    cell::RefCell,
    path::{Path, PathBuf},
};
use windows::{
    core::{w, HSTRING, PCWSTR},
    Win32::{
        Foundation::*,
        Graphics::Gdi::*,
        System::LibraryLoader::GetModuleHandleW,
        UI::{
            Controls::{DRAWITEMSTRUCT, EM_SETLIMITTEXT, EM_SETMARGINS, EM_SETREADONLY},
            Input::KeyboardAndMouse::{EnableWindow, GetKeyState, SetFocus, VK_SHIFT},
            WindowsAndMessaging::*,
        },
    },
};
mod actions;
mod native;
mod recap;
#[cfg(test)]
mod tests;

const HEADER: usize = 100;
const STATUS: usize = 101;
const RECORD: usize = 102;
const REFRESH: usize = 103;
const ALL: usize = 104;
const BLOCK: usize = 105;
const PEOPLE: usize = 106;
const NAME: usize = 107;
const CLASSIFY: usize = 108;
const FOLLOW: usize = 109;
const DAY: usize = 110;
const SUMMARY: usize = 111;
const ROWS: usize = 112;
const DETAIL: usize = 113;
const BODY: usize = 114;
const INFO: usize = 115;
const TASK: usize = 116;
const TITLE: usize = 117;
const LIST: usize = 118;
const DUE: usize = 119;
const REVIEW: usize = 120;
const ACCEPT: usize = 121;
const CANCEL: usize = 122;
const TITLE_LABEL: usize = 123;
const LIST_LABEL: usize = 124;
const DUE_LABEL: usize = 125;
const ORIGINAL: usize = 128;
const RECAP: usize = 129;
const RECAP_BODY: usize = 130;
const FORM: [usize; 6] = [TITLE, LIST, DUE, TITLE_LABEL, LIST_LABEL, DUE_LABEL];
const HELP: &str = "新联系人默认归日常，可手动转为工作。更改分类仅影响后续消息。";

thread_local! { static PANEL: RefCell<Option<Pane>> = const { RefCell::new(None) }; }

struct Draft {
    contact: String,
    message: String,
    lists: Vec<(String, String)>,
}
#[derive(Clone)]
enum Confirm {
    Record(bool),
    Follow(String, bool),
    Category(String, bool),
    Queue {
        title: String,
        list: String,
        due: Option<String>,
    },
}

#[derive(Default)]
struct Conversation {
    messages: Vec<Message>,
    days: Vec<String>,
    day: Option<String>,
    visible: Vec<usize>,
    selected: Option<String>,
}
impl Conversation {
    fn load(messages: Vec<Message>, day: Option<&str>, selected: Option<&str>) -> Self {
        let mut days = messages.iter().map(|m| m.day.clone()).collect::<Vec<_>>();
        days.sort_unstable_by(|a, b| b.cmp(a));
        days.dedup();
        let day = day
            .and_then(|d| days.iter().find(|s| s.as_str() == d))
            .or(days.first())
            .cloned();
        let visible = messages
            .iter()
            .enumerate()
            .filter(|(_, m)| Some(&m.day) == day.as_ref())
            .map(|(i, _)| i)
            .collect::<Vec<_>>();
        // A refresh may prepend messages or remove a row. Never let the old
        // numeric position silently become a different task source.
        let selected = match selected {
            Some(id) => visible.iter().find(|&&i| messages[i].id == id),
            None => visible.first(),
        }
        .map(|&i| messages[i].id.clone());
        Self {
            messages,
            days,
            day,
            visible,
            selected,
        }
    }
    fn current(&self) -> Option<&Message> {
        let id = self.selected.as_ref()?;
        self.visible
            .iter()
            .map(|&i| &self.messages[i])
            .find(|m| &m.id == id)
    }
}

struct Pane {
    h: HWND,
    _fonts: native::Fonts,
    path: PathBuf,
    tasks: Option<PathBuf>,
    blocked: bool,
    contacts: Vec<Contact>,
    person: Option<String>,
    chat: Conversation,
    recap: bool,
    recording: bool,
    draft: Option<Draft>,
    confirm: Option<Confirm>,
}

pub unsafe fn show(owner: HWND, path: &Path, tasks: Option<&Path>, blocked: bool) -> Result<()> {
    open(owner, path, tasks, blocked, !cfg!(test))?;
    Ok(())
}

pub(super) unsafe fn updated() {
    PANEL.with(|cell| {
        if let Ok(mut slot) = cell.try_borrow_mut() {
            if let Some(p) = slot
                .as_mut()
                .filter(|p| p.draft.is_none() && p.confirm.is_none())
            {
                if p.refresh(p.blocked, true).is_err() {
                    p.set(INFO, "本机记录暂时不可用，请稍后刷新。");
                }
            }
        }
    })
}

#[cfg(test)]
pub(crate) fn test_window() -> Option<(HWND, bool, usize)> {
    PANEL.with(|slot| {
        slot.borrow()
            .as_ref()
            .map(|p| (p.h, p.blocked, p.contacts.len()))
    })
}
unsafe fn open(
    owner: HWND,
    path: &Path,
    tasks: Option<&Path>,
    blocked: bool,
    visible: bool,
) -> Result<HWND> {
    let h = PANEL.with(|slot| -> Result<HWND> {
        let mut guard = slot.try_borrow_mut().context("窗口正在更新")?;
        if let Some(p) = guard.as_mut() {
            ensure!(p.path == path, "请先关闭另一账户的私聊窗口");
            if p.draft.is_some() || p.confirm.is_some() {
                ensure!(p.blocked == blocked, "请先完成或取消当前操作");
            } else {
                p.tasks = tasks.map(Path::to_owned);
                p.refresh(blocked, true)?;
            }
            return Ok(p.h);
        }
        let (h, fonts) = native::build(owner)?;
        let mut p = Pane {
            h,
            _fonts: fonts,
            path: path.into(),
            tasks: tasks.map(Path::to_owned),
            blocked,
            contacts: Vec::new(),
            person: None,
            chat: Conversation::default(),
            recap: false,
            recording: false,
            draft: None,
            confirm: None,
        };
        if let Err(e) = p.refresh(blocked, false) {
            let _ = DestroyWindow(h);
            return Err(e);
        }
        *guard = Some(p);
        Ok(h)
    })?;
    if visible {
        let _ = ShowWindow(h, SW_RESTORE);
        let _ = SetForegroundWindow(h);
    }
    Ok(h)
}

fn category(work: bool) -> &'static str {
    if work {
        "工作"
    } else {
        "日常"
    }
}
fn compact(s: &str, limit: usize) -> String {
    let mut chars = s.chars().map(|c| if c.is_control() { ' ' } else { c });
    let mut value = chars.by_ref().take(limit).collect::<String>();
    if chars.next().is_some() {
        value.push('…');
    }
    value
}

// Use only the app's random local key for the short hint. It is display
// text, never a lookup key and never part of a task.
fn distinguish_names(contacts: &mut [Contact]) {
    let mut counts = std::collections::HashMap::new();
    for c in contacts.iter() {
        *counts.entry(c.name.clone()).or_insert(0usize) += 1;
    }
    for c in contacts {
        if counts[&c.name] > 1 || c.name.trim().is_empty() {
            let tag = c.id.chars().take(6).collect::<String>();
            c.name = format!("{} · {tag}", compact(&c.name, 4));
        }
    }
}

fn date(s: &str) -> Result<Option<String>> {
    let s = s.trim();
    if s.is_empty() {
        return Ok(None);
    }
    let valid = || -> Option<bool> {
        let b = s.as_bytes();
        if b.len() != 10
            || b[4] != b'-'
            || b[7] != b'-'
            || !b
                .iter()
                .enumerate()
                .all(|(i, v)| matches!(i, 4 | 7) || v.is_ascii_digit())
        {
            return None;
        }
        let y = s[..4].parse::<u32>().ok()?;
        let m = s[5..7].parse::<u32>().ok()?;
        let d = s[8..].parse::<u32>().ok()?;
        let max = match m {
            2 if y % 4 == 0 && (y % 100 != 0 || y % 400 == 0) => 29,
            2 => 28,
            4 | 6 | 9 | 11 => 30,
            1..=12 => 31,
            _ => 0,
        };
        Some(y > 0 && (1..=max).contains(&d))
    };
    ensure!(
        valid() == Some(true),
        "日期须为有效的 YYYY-MM-DD，或留空表示无截止日"
    );
    Ok(Some(s.to_string()))
}

impl Pane {
    unsafe fn ctrl(&self, id: usize) -> HWND {
        GetDlgItem(self.h, id as i32).unwrap_or_default()
    }
    unsafe fn set(&self, id: usize, text: &str) {
        let _ = SetWindowTextW(self.ctrl(id), &HSTRING::from(text.replace('\0', " ")));
    }
    unsafe fn enabled(&self, id: usize, on: bool) {
        let _ = EnableWindow(self.ctrl(id), on);
    }
    unsafe fn visible(&self, id: usize, on: bool) {
        let _ = ShowWindow(self.ctrl(id), if on { SW_SHOWNA } else { SW_HIDE });
    }
    unsafe fn index(&self, id: usize) -> Option<usize> {
        usize::try_from(
            SendMessageW(
                self.ctrl(id),
                if matches!(id, LIST | DAY) {
                    CB_GETCURSEL
                } else {
                    LB_GETCURSEL
                },
                WPARAM(0),
                LPARAM(0),
            )
            .0,
        )
        .ok()
    }
    unsafe fn fill(
        &self,
        id: usize,
        items: impl Iterator<Item = String>,
        pos: Option<usize>,
    ) -> Result<()> {
        let h = self.ctrl(id);
        let (reset, add, select) = if matches!(id, LIST | DAY) {
            (CB_RESETCONTENT, CB_ADDSTRING, CB_SETCURSEL)
        } else {
            (LB_RESETCONTENT, LB_ADDSTRING, LB_SETCURSEL)
        };
        SendMessageW(h, reset, WPARAM(0), LPARAM(0));
        for (i, s) in items.enumerate() {
            let text = HSTRING::from(s.replace('\0', " "));
            ensure!(
                SendMessageW(h, add, WPARAM(0), LPARAM(text.as_ptr() as _)).0 == i as isize,
                "列表加载失败，请刷新"
            );
        }
        if let Some(i) = pos {
            ensure!(
                SendMessageW(h, select, WPARAM(i), LPARAM(0)).0 == i as isize,
                "选择记录失败，请刷新"
            );
        }
        Ok(())
    }
    fn contact(&self) -> Option<&Contact> {
        self.contacts
            .iter()
            .find(|c| Some(&c.id) == self.person.as_ref())
    }
    unsafe fn refresh(&mut self, blocked: bool, preserve: bool) -> Result<()> {
        let db = Store::open(&self.path)?;
        let mut contacts = db.contacts()?;
        distinguish_names(&mut contacts);
        contacts.retain(|c| !blocked || !c.followed);
        let person = if preserve && blocked == self.blocked {
            contacts
                .iter()
                .find(|c| Some(&c.id) == self.person.as_ref())
        } else {
            None
        }
        .or(contacts.first())
        .map(|c| c.id.clone());
        let same = preserve && person == self.person && blocked == self.blocked;
        let messages = match &person {
            Some(id) => db.messages(id)?,
            None => Vec::new(),
        };
        let chat = Conversation::load(
            messages,
            if same { self.chat.day.as_deref() } else { None },
            if same {
                self.chat.selected.as_deref()
            } else {
                None
            },
        );
        self.recording = db.enabled()?;
        self.contacts = contacts;
        self.blocked = blocked;
        self.person = person;
        self.chat = chat;
        self.set(
            HEADER,
            if blocked {
                "微信小黑屋"
            } else {
                "微信私聊"
            },
        );
        self.set(
            STATUS,
            &format!(
                "{}    {}",
                if self.recording {
                    "记录中"
                } else {
                    "本机记录"
                },
                compact(&db.status(), 48)
            ),
        );
        self.set(
            RECORD,
            if self.recording {
                "暂停记录"
            } else {
                "开启记录"
            },
        );
        self.set(
            ALL,
            if blocked {
                "全部联系人"
            } else {
                "●  全部联系人"
            },
        );
        self.set(
            BLOCK,
            if blocked {
                "●  小黑屋"
            } else {
                "小黑屋"
            },
        );
        self.fill(
            PEOPLE,
            self.contacts.iter().map(|c| {
                format!(
                    "{}\t{}\t{}",
                    compact(&c.name, 24),
                    category(c.work),
                    if c.followed { "" } else { "停记" }
                )
            }),
            self.contacts
                .iter()
                .position(|c| Some(&c.id) == self.person.as_ref()),
        )?;
        self.render()?;
        Ok(())
    }
    unsafe fn view(&self) {
        self.set(ORIGINAL, if self.recap { "原文" } else { "● 原文" });
        self.set(
            RECAP,
            if self.recap {
                "● 日回顾"
            } else {
                "日回顾"
            },
        );
        self.set(
            SUMMARY,
            &format!(
                "{}  ·  {} 条  ·  {}",
                self.chat.day.as_deref().unwrap_or("暂无记录"),
                self.chat.visible.len(),
                if self.recap {
                    "时间正序"
                } else {
                    "最新在前"
                }
            ),
        );
        let body = if self.recap {
            recap::render(&self.chat)
        } else {
            String::new()
        };
        // Unrelated background updates should not reset the reader's scroll position.
        if native::text(self.ctrl(RECAP_BODY)) != body {
            self.set(RECAP_BODY, &body);
        }
        self.set(
            INFO,
            if self.recap && self.contact().is_some_and(|c| !c.followed) {
                "已停记，仅回顾原有记录。恢复关注后不会回补停记期间的消息。"
            } else if self.recap && self.tasks.is_some() {
                "仅在本机摘录。线索请结合上下文核实，切回「原文」可选单条消息转待办。"
            } else if self.recap {
                "仅在本机摘录。线索请结合上下文核实，切回「原文」可查看完整消息。"
            } else if self.blocked {
                "不关注期间不记录双方新消息。恢复关注后沿用原分类，不回补。"
            } else {
                HELP
            },
        );
        self.controls();
    }
    unsafe fn render(&self) -> Result<()> {
        let c = self.contact();
        let work = c.is_some_and(|c| c.work);
        let followed = c.is_some_and(|c| c.followed);
        self.set(
            NAME,
            &c.map(|c| {
                format!(
                    "{}   ·   {}{}",
                    compact(&c.name, 13),
                    category(c.work),
                    if followed { "" } else { " · 停记" }
                )
            })
            .unwrap_or_else(|| {
                if self.blocked {
                    "小黑屋为空".into()
                } else {
                    "暂无联系人".into()
                }
            }),
        );
        self.set(CLASSIFY, if work { "转日常" } else { "转工作" });
        self.set(
            FOLLOW,
            if followed {
                "不关注"
            } else {
                "恢复关注"
            },
        );
        self.fill(
            DAY,
            self.chat.days.iter().cloned(),
            self.chat
                .days
                .iter()
                .position(|d| Some(d) == self.chat.day.as_ref()),
        )?;
        self.fill(
            ROWS,
            self.chat.visible.iter().map(|&i| {
                let m = &self.chat.messages[i];
                format!(
                    "{}\t{}\t{}\t{}",
                    compact(&m.time, 8),
                    if m.mine {
                        "我".into()
                    } else {
                        compact(&m.name, 7)
                    },
                    category(m.work),
                    compact(&m.text, 72)
                )
            }),
            self.chat
                .visible
                .iter()
                .position(|&i| Some(&self.chat.messages[i].id) == self.chat.selected.as_ref()),
        )?;
        self.detail();
        self.view();
        Ok(())
    }
    unsafe fn detail(&self) {
        if let Some(m) = self.chat.current() {
            self.set(
                DETAIL,
                &format!(
                    "{}  ·  {} {}  ·  {}记录",
                    if m.mine {
                        "我".into()
                    } else {
                        compact(&m.name, 15)
                    },
                    m.day,
                    m.time,
                    category(m.work)
                ),
            );
            self.set(
                BODY,
                &m.text.replace("\r\n", "\n").replace(['\n', '\r'], "\r\n"),
            );
        } else {
            self.set(DETAIL, "消息原文");
            self.set(
                BODY,
                if self.chat.visible.is_empty() {
                    "暂无记录。仅保存开启记录并关注后收到或发出的新私聊。"
                } else {
                    "请选择一条消息。"
                },
            );
        }
    }
    unsafe fn controls(&self) {
        let editing = self.draft.is_some();
        let confirming = self.confirm.is_some();
        let free = !editing && !confirming;
        for id in [ALL, BLOCK, PEOPLE, REFRESH, RECORD, ORIGINAL, RECAP] {
            self.enabled(id, free);
        }
        for id in [CLASSIFY, FOLLOW] {
            self.enabled(id, free && self.contact().is_some());
        }
        self.enabled(DAY, free && !self.chat.days.is_empty());
        // Leave the read-only source below the form for visual comparison.
        self.visible(ROWS, !editing && !self.recap);
        self.enabled(ROWS, free && !self.recap);
        self.visible(DETAIL, !self.recap);
        self.visible(BODY, !self.recap);
        self.visible(RECAP_BODY, self.recap);
        for id in FORM {
            self.visible(id, editing);
        }
        self.enabled(LIST, !confirming);
        self.set(
            TITLE_LABEL,
            if confirming {
                "核对待办标题"
            } else {
                "新待办标题   ·   请手动填写"
            },
        );
        for id in [TITLE, DUE] {
            SendMessageW(
                self.ctrl(id),
                EM_SETREADONLY,
                WPARAM(confirming as usize),
                LPARAM(0),
            );
        }
        self.visible(TASK, free && !self.recap);
        let paused = self.contact().is_some_and(|c| !c.followed);
        self.enabled(
            TASK,
            free && !self.recap && !paused && self.chat.current().is_some() && self.tasks.is_some(),
        );
        self.set(
            TASK,
            if paused {
                "已停记"
            } else if self.tasks.is_some() {
                "转待办"
            } else {
                "待办未连接"
            },
        );
        self.visible(REVIEW, editing && !confirming);
        self.visible(ACCEPT, confirming);
        self.visible(CANCEL, !free);
        self.set(
            CANCEL,
            if editing && confirming {
                "返回修改"
            } else {
                "取消"
            },
        );
        let _ = InvalidateRect(self.h, None, false);
    }
}

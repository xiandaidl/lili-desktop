use super::*;
use crate::workbench::{Job, Page, Status};
use windows::Win32::UI::Input::KeyboardAndMouse::EnableWindow;
mod local;

pub(super) const ADDRESS: usize = 128;
pub(super) const POLL: usize = 129;
const ORIGINAL: usize = VIEW + 1;
const DRAFT: usize = VIEW + 2;
pub(super) const REFRESH: usize = VIEW + 3;
const COPY: usize = VIEW + 4;
pub(super) const REPLY: usize = 170;
pub(super) const TODO: usize = 171;
pub(super) const IGNORE: usize = 172;
pub(super) const CONFIRM: usize = 173;
pub(super) const CANCEL: usize = 174;
pub(super) const COUNT: usize = 175;
pub(super) const CATEGORY: usize = 176;
pub(super) const LOW: usize = 177;
pub(super) const BATCH: usize = 178;
pub(super) const CLEAR: usize = 179;
pub(super) const ACTIONS: std::ops::RangeInclusive<usize> = REPLY..=CLEAR;
pub(super) struct Desk {
    pub live: bool,
    local: Option<local::Local>,
    page: Option<Page>,
    loading: Option<Job<Page>>,
    number: u32,
    index: usize,
    view: usize,
    state: Status,
}
impl Desk {
    pub fn new(live: bool, path: Option<&Path>) -> Self {
        Self {
            live,
            local: (live && (crate::PRODUCTION || path.is_some())).then(|| local::Local::new(path)),
            page: None,
            loading: None,
            number: 1,
            index: 0,
            view: VIEW,
            state: Status::Loading,
        }
    }
    fn can_back(&self) -> bool {
        self.number > 1 || self.index > 0
    }
    fn can_next(&self) -> bool {
        self.page
            .as_ref()
            .is_some_and(|p| self.index + 1 < p.cards.len() || p.more)
    }
    fn begin(&mut self, number: u32, back: bool) {
        self.index = if back { usize::MAX } else { 0 };
        self.number = number;
        self.view = VIEW;
        self.page = None;
        if self.live {
            self.loading = Some(Page::fetch(number));
            self.state = Status::Loading;
        } else {
            self.page = Page::sample();
            self.state = if self.page.is_some() {
                Status::Ready
            } else {
                Status::Invalid
            };
        }
    }
    fn text(&self) -> (String, String, String) {
        let Some(p) = self.page.as_ref() else {
            return (
                self.state.text().into(),
                if self.state == Status::Setup {
                    "请在 Windows 凭据管理器中添加普通凭据。\r\n\r\n地址    LiliDesktop/Workbench\r\n用户名    工作台 HTTPS 根地址\r\n密码    工作台专用令牌\r\n\r\n设置完成后点击刷新列表。".to_owned()
                } else {
                    self.state.text().into()
                },
                "未更改任何消息".into(),
            );
        };
        let Some(card) = p.cards.get(self.index) else {
            return (
                format!("第 {} 页", self.number),
                "本页暂无待处理卡片".into(),
                "列表可能已更新，可刷新回到第一页".into(),
            );
        };
        let (kind, body) = match self.view {
            ORIGINAL => ("消息原文", &card.original),
            DRAFT => ("参考草稿 · 未发送", &card.draft),
            _ => ("工作摘要", &card.summary),
        };
        let position = format!(
            "第 {} 页     ·     本页 {}/{} 张",
            self.number,
            self.index + 1,
            p.cards.len()
        );
        let body = if body.is_empty() {
            "本项暂无内容"
        } else {
            body.as_str()
        };
        let text = format!(
            "\r\n{}\r\n{}\r\n\r\n{}\r\n\r\n{}",
            card.title,
            card.meta,
            kind,
            body.replace("\r\n", "\n").replace('\n', "\r\n")
        );
        (
            position,
            text,
            if self.live {
                "仅供查看".into()
            } else {
                "示例卡片仅供查看".into()
            },
        )
    }
}
impl Pane {
    pub(super) unsafe fn desk_act(&mut self, id: usize) -> Result<()> {
        if self.desk.as_ref().is_some_and(|d| d.local.is_some()) {
            return self.local_desk(id);
        }
        let Some(d) = self.desk.as_mut() else {
            return Ok(());
        };
        match id {
            POLL => {
                let Some(answer) = d.loading.as_ref().and_then(Job::poll) else {
                    return Ok(());
                };
                let _ = KillTimer(self.h, POLL);
                d.loading = None;
                match answer {
                    Ok(page) => {
                        d.index = d.index.min(page.cards.len().saturating_sub(1));
                        d.page = Some(page);
                        d.state = Status::Ready;
                    }
                    Err(e) => {
                        d.state = e;
                        d.index = 0;
                    }
                }
            }
            _ if d.loading.is_some() => return Ok(()),
            REFRESH => d.begin(1, false),
            LIST_B if d.can_next() => {
                d.view = VIEW;
                if d.page.as_ref().is_some_and(|p| d.index + 1 < p.cards.len()) {
                    d.index += 1;
                } else {
                    d.begin(d.number.saturating_add(1), false);
                }
            }
            LIST_A if d.can_back() => {
                d.view = VIEW;
                if d.index > 0 {
                    d.index -= 1;
                } else {
                    d.begin(d.number - 1, true);
                }
            }
            VIEW..=DRAFT => d.view = id,
            COPY => {
                let text = string(self.ctrl(BODY));
                self.set(ADDRESS, &text)?;
                self.send(ADDRESS, EM_SETSEL, 0, -1);
                self.send(ADDRESS, WM_COPY, 0, 0);
                self.set(ADDRESS, "")?;
                return Ok(());
            }
            _ => return Ok(()),
        }
        let busy = d.loading.is_some();
        if busy && SetTimer(self.h, POLL, 120, None) == 0 {
            d.loading = None;
            d.state = Status::Offline;
        }
        let enabled = d.loading.is_none();
        let has_card = d.page.as_ref().is_some_and(|p| !p.cards.is_empty());

        let (position, body, hint) = d.text();
        let prev = d.can_back();
        let next = d.can_next();
        let view = d.view;
        for (id, label) in [(VIEW, "摘要"), (ORIGINAL, "消息原文"), (DRAFT, "回复草稿")] {
            let _ = EnableWindow(self.ctrl(id), has_card);
            self.set(
                id,
                &if view == id {
                    format!("✓  {label}")
                } else {
                    label.to_owned()
                },
            )?;
        }
        for (id, allowed) in [
            (LIST_A, prev),
            (LIST_B, next),
            (REFRESH, true),
            (COPY, has_card),
        ] {
            let _ = EnableWindow(self.ctrl(id), enabled && allowed);
        }
        self.set(STATUS, &position)?;
        self.set(BODY, &body)?;
        self.send(BODY, EM_SETSEL, 0, 0);
        self.set(HINT, &hint)?;
        Ok(())
    }
}

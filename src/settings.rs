//! Desktop controller. Persistent preferences contain no credentials or business text.
use super::*;
use serde_json::{json, Value};
use std::{fs, thread::JoinHandle, time::Duration};
use weather::Mode;
mod data;
mod extras;
mod page;
mod startup;
#[cfg(test)]
mod tests;
mod tray;
use page::{Action, Page};

pub(super) const TRAY: u32 = WM_APP + 212;
pub(super) const TRAY_MENU: u32 = WM_APP + 213;
pub(super) const TRAY_RELOAD: u32 = WM_APP + 214;
pub(super) const OPEN_DIAG: u32 = WM_APP + 215;
pub(crate) const EXIT_APP: u32 = WM_APP + 216;
const OPEN_CHATS: u32 = WM_APP + 217;
const PREFS: &str = "office-settings.json";
const DEST: &str = "local-backup-folder.txt";
pub(crate) fn root() -> Result<PathBuf> {
    Ok(PathBuf::from(
        std::env::var_os("LOCALAPPDATA").ok_or_else(|| Error::new(E_FAIL, "未找到本机数据目录"))?,
    )
    .join("LiliDesktop"))
}
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Preferences {
    pub follow: bool,
    pub center: bool,
    pub weather: Mode,
}
impl Default for Preferences {
    fn default() -> Self {
        Self {
            follow: true,
            center: true,
            weather: Mode::Auto,
        }
    }
}
pub(crate) fn replace(root: &Path, file: &str, data: &str) -> std::io::Result<()> {
    use std::io::Write;
    let tmp = root.join(format!(".{file}.{}.tmp", std::process::id()));
    let mut out = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&tmp)?;
    let result = (|| {
        out.write_all(data.as_bytes())?;
        out.sync_all()?;
        drop(out);
        fs::rename(&tmp, root.join(file))
    })();
    if result.is_err() {
        let _ = fs::remove_file(tmp);
    }
    result
}
impl Preferences {
    fn read(root: &Path) -> Self {
        let Ok(raw) = fs::read(root.join(PREFS)) else {
            return Self::default();
        };
        let Ok(v) = serde_json::from_slice::<Value>(&raw) else {
            return Self {
                weather: Mode::Manual,
                ..Self::default()
            };
        };
        Self {
            center: v["center"].as_bool().unwrap_or(true),
            follow: v["follow"].as_bool().unwrap_or(true),
            weather: match v["weather"].as_str() {
                Some("auto") => Mode::Auto,
                Some("cache") => Mode::Cache,
                _ => Mode::Manual,
            },
        }
    }
    fn write(self, root: &Path) -> std::io::Result<()> {
        replace(
            root,
            PREFS,
            &json!({"center":self.center,"follow":self.follow,
             "weather":match self.weather{Mode::Auto=>"auto",Mode::Cache=>"cache",_=>"manual"}})
            .to_string(),
        )
    }
}
fn local_day() -> u32 {
    let t = unsafe { GetLocalTime() };
    t.wYear as u32 * 10000 + t.wMonth as u32 * 100 + t.wDay as u32
}
fn destination(root: &Path) -> PathBuf {
    fs::read_to_string(root.join(DEST))
        .ok()
        .map(PathBuf::from)
        .filter(|p| p.is_absolute() && p.ends_with("Shanhe-Backups"))
        .unwrap_or_else(|| root.join("backups"))
}
type Job = JoinHandle<(
    Option<anyhow::Result<(PathBuf, Option<String>)>>,
    Option<anyhow::Result<Option<String>>>,
    anyhow::Result<Vec<PathBuf>>,
    String,
)>;
pub struct Center {
    chats: crate::wechat::reader::Poll,
    root: PathBuf,
    base: PathBuf,
    pub prefs: Preferences,
    page: Option<Page>,
    tray: Option<tray::Tray>,
    points: Vec<PathBuf>,
    selected: usize,
    summary: String,
    scope: String,
    status: String,
    job: Option<Job>,
    daily: u32,
    offline_due: Instant,
    reports: crate::automatic::Schedule,
    manual_busy: bool,
    drive_job: Option<JoinHandle<anyhow::Result<PathBuf>>>,
    next: Instant,
}
impl Drop for Center {
    fn drop(&mut self) {
        if let Some(j) = self.drive_job.take() {
            let _ = j.join();
        }
        if !cfg!(test) { crate::automatic::cancel(); }
        if let Some(j) = self.reports.job.take() {
            let _ = j.join();
        }
        if let Some(work) = self.job.take() {
            let _ = work.join();
        }
    }
}
impl Center {
    pub unsafe fn new(h: HWND) -> Result<Self> {
        let root = root()?;
        fs::create_dir_all(&root)?;
        crate::backup::recover(&root).map_err(|e| {
            Error::new(
                E_FAIL,
                format!("上次恢复未完成或目录正在使用，已停止打开数据库。请保留恢复文件。\n{e:#}"),
            )
        })?;
        let mut s = Self::at(root);
        s.tray = Some(tray::Tray::new(h)?);
        Ok(s)
    }
    fn at(root: PathBuf) -> Self {
        Self {
            chats: Default::default(),
            prefs: Preferences::read(&root),
            base: destination(&root),
            summary: "正在核对本地数据…".into(),
            scope: data::scope_label(&root),
            reports: crate::automatic::Schedule::new(&root),
            manual_busy: false,
            drive_job: None,
            root,
            page: None,
            tray: None,
            points: vec![],
            selected: 0,
            status: "每日自动备份 · 等待同步就绪".into(),
            job: None,
            daily: 0,
            next: Instant::now(),
            offline_due: Instant::now() + Duration::from_secs(120),
        }
    }
    fn run_job(&mut self, daily: Option<bool>) {
        if self.job.is_some() {
            return;
        }
        let (root, base) = (self.root.clone(), self.base.clone());
        self.job = std::thread::Builder::new()
            .name("office-local-backup".into())
            .spawn(move || {
                let saved = daily.map(|daily| crate::backup::create_detailed(&root, &base, daily));
                let retry = (daily.is_none() && crate::backup::drive::retry_due(&root))
                    .then(|| crate::backup::drive::retry_one(&root, &base));
                let list = crate::backup::list(&base);
                let summary = data::summary(&root, list.as_deref().ok());
                (saved, retry, list, summary)
            })
            .ok();
        if self.job.is_none() {
            self.status = "无法启动备份线程".into();
            self.next = Instant::now() + Duration::from_secs(300);
        } else if daily.is_some() {
            self.status = "正在备份并校验本地数据库…".into();
        }
    }
    fn busy(&self) -> bool {
        self.job.is_some() || self.drive_job.is_some() || self.reports.job.is_some()
            || crate::summary_ui::busy()
    }
    pub unsafe fn check_reports(&mut self,ready:bool,live:diagnostics::Live,feed:&bridge::Feed,center:bool) {
        if self.reports.tick(
            &self.root,
            ready
                && !live.scene.conditions.locked
                && !crate::summary_ui::busy()
                && self.job.is_none()
                && self.drive_job.is_none(),
        ) {
            self.draw(live, feed, center);
        }
    }
    pub unsafe fn tick(
        &mut self,
        ready: bool,
        live: diagnostics::Live,
        feed: &bridge::Feed,
        center: bool,
    ) {
        if self.page.as_ref().is_some_and(|page| {
            page.dark != crate::skin::night() || self.manual_busy != crate::summary_ui::busy()
        }) {
            self.draw(live, feed, center);
        }
        if let Some(t) = &mut self.tray {
            t.retry();
            self.chats.tick(live.scene.conditions.locked);
        }
        if self.drive_job.as_ref().is_some_and(|j| j.is_finished()) {
            self.status = match self.drive_job.take().unwrap().join() {
                Ok(Ok(_)) => "已校验导入，请在恢复点中选择".into(),
                _ => "导入失败，请核对账号、文件与磁盘".into(),
            };
            self.run_job(None);
            self.draw(live, feed, center);
        }
        self.check_reports(ready, live, feed, center);
        if self.job.as_ref().is_some_and(|t| t.is_finished()) {
            let result = self.job.take().unwrap().join();
            match result {
                Ok((saved, retry, list, summary)) => {
                    match retry {
                        Some(Ok(Some(note))) => self.status = note,
                        Some(Err(e)) => self.status = format!("镜像补传未完成 · {e:#}"),
                        _ => {}
                    }
                    self.summary = summary;
                    if let Some(saved) = saved {
                        self.status = match saved {
                            Ok((p, warning)) => {
                                if p.file_name()
                                    .is_some_and(|n| n.to_string_lossy().starts_with("SHYJ-daily-"))
                                {
                                    self.daily = local_day();
                                }
                                warning.unwrap_or_else(|| format!("已校验 · {}", page::point_label(&p)))
                            }
                            Err(e) => {
                                self.next = Instant::now() + Duration::from_secs(300);
                                format!("未备份 · {e:#}")
                            }
                        };
                    }
                    match list {
                        Ok(v) => self.points = v,
                        Err(_) => {
                            self.points.clear();
                            self.status = "无法读取备份目录，请检查磁盘或换一个位置".into();
                        }
                    }
                    self.selected = 0;
                }
                Err(_) => self.status = "备份线程未正常结束".into(),
            }
            self.draw(live, feed, center);
        }
        if !live.scene.conditions.locked
            && !self.busy()
            && Instant::now() >= self.next
        {
            self.next = Instant::now() + Duration::from_secs(if ready { 60 } else { 15 });
            if self.daily != local_day() && (ready || Instant::now() >= self.offline_due) {
                self.run_job(Some(true));
                self.draw(live, feed, center);
            } else if crate::backup::drive::retry_due(&self.root) {
                self.run_job(None);
            }
        }
    }
    unsafe fn draw(&mut self, live: diagnostics::Live, feed: &bridge::Feed, center: bool) {
        let busy = self.busy();
        self.manual_busy = crate::summary_ui::busy();
        if let Some(p) = &mut self.page {
            let label = self
                .points
                .get(self.selected)
                .map(|v| page::point_label(v))
                .unwrap_or_else(|| "暂无可用备份".into());
            p.paint(
                &page::View {
                    summary: &self.summary,
                    scope: &self.scope,
                    status: &self.status,
                    path: &self.base.to_string_lossy(),
                    label: &label,
                    len: self.points.len(),
                    pos: self.selected,
                    busy,
                },
                live,
                feed,
                center,
            );
        }
    }
    pub unsafe fn open(&mut self, live: diagnostics::Live, feed: &bridge::Feed, center: bool) {
        if self.page.is_none() {
            match Page::new() {
                Ok(p) => self.page = Some(p),
                Err(_) => {
                    warn(HWND::default(), "未能打开设置中心");
                    return;
                }
            }
            self.run_job(None);
        }
        self.draw(live, feed, center);
        let h = self.page.as_ref().unwrap().h;
        let _ = ShowWindow(h, SW_RESTORE);
        let _ = SetForegroundWindow(h);
    }
    pub unsafe fn tray(&mut self, h: HWND, reload: bool, button: usize) {
        if let Some(t) = &mut self.tray {
            t.handle(h, reload, button);
        }
    }
    pub unsafe fn event(
        &mut self,
        m: &MSG,
        owner: HWND,
        live: diagnostics::Live,
        feed: &mut bridge::Feed,
        dock: &mut Option<floating::Dock>,
        tools: &mut panels::Panels,
    ) -> bool {
        if m.hwnd == owner && m.message == OPEN_SUMMARY_SETTINGS {
            if let Some(h) = crate::summary_ui::window_handle() {
                let _ = SetForegroundWindow(h);
                if let Err(e) = self.report_menu(h) {
                    warn(h, &format!("工作总结 · {e}"));
                }
            }
            return true;
        }
        if m.hwnd == owner && m.message == OPEN_CHATS {
            crate::wechat::open_window(owner, tools, false);
            return true;
        }
        let Some(p) = self.page.as_mut() else {
            return false;
        };
        if m.hwnd != p.h {
            return false;
        }
        let h = p.h;
        let Some(action) = p.handle(m) else {
            return true;
        };
        let mut save = false;
        let busy = self.busy();
        let mut center = dock.as_ref().map_or(self.prefs.center, |v| v.center);
        match action {
            Action::Close => {
                self.page = None;
                return true;
            }
            Action::Diag => tools.show_diag(live, feed),
            Action::Chats | Action::Blocked => {
                crate::wechat::open_window(owner, tools, action == Action::Blocked);
            }
            Action::Lines => {
                if let Err(e) = self.edit_lines(h) {
                    warn(h, &format!("无法打开小狸台词。{e}"));
                }
            }
            Action::Reports => {
                if let Err(e) = self.report_menu(h) {
                    warn(h, &format!("工作总结 · {e}"));
                }
            }
            Action::Drive if !busy => {
                if let Err(e) = self.drive_menu(h) {
                    warn(h, &format!("同步盘备份 · {e}"));
                }
            }
            Action::Scope if tools.writing_diary() => {
                warn(h, "日记正在整理文件，请完成后再调整项目范围。")
            }
            Action::Scope => match data::choose(h, &self.root) {
                Ok(true) => {
                    self.scope = data::scope_label(&self.root);
                    tools.close_diary_for_scope_change();
                }
                Err(e) => warn(h, &e),
                _ => {}
            },
            Action::Weather => {
                let next = match feed.weather.badge.mode {
                    Mode::Auto => Mode::Cache,
                    Mode::Cache => Mode::Manual,
                    _ => Mode::Auto,
                };
                self.prefs.weather = next;
                feed.weather.select(next);
                save = true;
            }
            Action::Center => {
                center = !center;
                self.prefs.center = center;
                if let Some(d) = dock {
                    d.center = center;
                }
                save = true;
            }
            Action::Follow => {
                let _ = PostMessageW(owner, WM_KEYDOWN, WPARAM(117), LPARAM(0));
                let _ = PostMessageW(owner, OPEN_SETTINGS, WPARAM(1), LPARAM(0));
            }
            Action::Backup if !busy && tools.flush_notebook() => self.run_job(Some(false)),
            Action::Open => {
                if self.base.is_dir() {
                    let _ = windows::Win32::UI::Shell::ShellExecuteW(
                        h,
                        w!("open"),
                        &HSTRING::from(self.base.as_os_str()),
                        None,
                        None,
                        SW_SHOWNORMAL,
                    );
                } else {
                    warn(h, "暂时没有备份目录，请先完成一次备份。");
                }
            }
            Action::Folder if !busy => {
                if let Err(e) = self.choose_base(h) {
                    warn(h, &format!("备份位置未修改。{e}"));
                }
            }
            Action::Prev if !busy && self.selected > 0 => self.selected -= 1,
            Action::Next if !busy && self.selected + 1 < self.points.len() => self.selected += 1,
            Action::Restore if !busy && !self.points.is_empty() => {
                let Some(_pause) = crate::summary_ui::pause_if_idle() else {
                    return true;
                };
                let point = &self.points[self.selected];
                if let Err(e) = crate::backup::check_restore(&self.root, point) {
                    warn(h, &format!("恢复前校验未通过，未更改本机数据。\n{e:#}"));
                    return true;
                }
                let warning = match crate::backup::partial_warning(point) {
                    Ok(Some(note)) => format!("{note}\n\n"),
                    Ok(None) => String::new(),
                    Err(e) => {
                        warn(h, &format!("无法确认恢复点完整性，未更改本机数据。\n{e:#}"));
                        return true;
                    }
                };
                let question=format!("{warning}将从以下本地备份恢复并重新打开狸狸通讯社。\n\n{}\n\n备份后的本地修改可能丢失，已删除的内容可能再次出现。请确认来源可信。不会向云端发送恢复指令。继续吗？",point.display());
                if crate::confirm::ask(
                    h,
                    &HSTRING::from(question),
                    w!("确认恢复本地数据"),
                    MB_ICONWARNING | MB_YESNO | MB_DEFBUTTON2,
                ) == IDYES
                    && tools.finish()
                {
                    REQUEST.with(|r| *r.borrow_mut() = Some((self.root.clone(), point.clone())));
                    self.page = None;
                    return true;
                }
            }
            _ => {}
        }
        if save {
            self.save(h);
        }
        self.draw(live, feed, center);
        true
    }
    pub unsafe fn save_follow(&mut self, h: HWND, value: bool) {
        self.prefs.follow = value;
        self.save(h);
    }
    unsafe fn save(&self, h: HWND) {
        if self.prefs.write(&self.root).is_err() {
            warn(h, "只在本次运行生效，设置文件暂时无法保存。");
        }
    }
    unsafe fn choose_base(&mut self, h: HWND) -> anyhow::Result<()> {
        use windows::Win32::UI::Shell::*;
        let dialog: IFileOpenDialog =
            CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER)?;
        dialog.SetOptions(
            FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM | FOS_PATHMUSTEXIST | FOS_NOCHANGEDIR,
        )?;
        dialog.SetTitle(w!(
            "选择本地备份位置，程序将在其中建立 Shanhe-Backups 子目录"
        ))?;
        if dialog.Show(h).is_err() {
            return Ok(());
        }
        let value = dialog.GetResult()?.GetDisplayName(SIGDN_FILESYSPATH)?;
        let folder = value.to_string();
        CoTaskMemFree(Some(value.0.cast()));
        let folder = PathBuf::from(folder?);
        anyhow::ensure!(
            folder.is_absolute() && !folder.to_string_lossy().starts_with(r"\\") && folder.is_dir(),
            "请选择本机文件夹"
        );
        let target = folder.join("Shanhe-Backups");
        crate::backup::drive::check_base(&self.root, &target)?;
        let text=format!("将备份保存到 {}\n备份含个人记录，未加密。请选择仅自己可访问的本机目录，勿选云盘或共享目录。旧目录中的备份会保留。",target.display());
        if crate::confirm::ask(
            h,
            &HSTRING::from(text),
            w!("更改备份位置"),
            MB_ICONWARNING | MB_OKCANCEL | MB_DEFBUTTON2,
        ) != IDOK
        {
            return Ok(());
        }
        fs::create_dir_all(&target)?;
        replace(&self.root, DEST, target.to_str().unwrap())?;
        self.base = target;
        self.points.clear();
        self.daily = 0;
        self.next = Instant::now();
        self.status = "已更改位置".into();
        self.run_job(None);
        Ok(())
    }
}
unsafe fn warn(h: HWND, s: &str) {
    crate::confirm::ask(
        h,
        &HSTRING::from(s),
        w!("狸狸通讯社 · 设置"),
        MB_ICONWARNING,
    );
}
// A restore is never queued on disk. No command-line path or later start can trigger it.
thread_local! {static REQUEST:std::cell::RefCell<Option<(PathBuf,PathBuf)>>=const{std::cell::RefCell::new(None)};}
pub fn requested() -> bool {
    REQUEST.with(|r| r.borrow().is_some())
}
pub unsafe fn run_once(run: impl FnOnce() -> Result<()>) -> Result<()> {
    let Some(guard) = startup::instance(&root()?)? else {
        // Sign-in and manual launch can overlap. Never open the same databases twice.
        return Ok(());
    };
    run()?;
    if let Some((root, point)) = REQUEST.with(|r| r.take()) {
        if let Err(e) = crate::backup::restore(&root, &point) {
            warn(
                HWND::default(),
                &format!("未能完成恢复。请保留原目录和备份，检查后再重试。\n{e:#}"),
            );
            return Ok(());
        }
        drop(guard);
        if std::env::current_exe()
            .and_then(|p| std::process::Command::new(p).spawn())
            .is_err()
        {
            warn(HWND::default(), "恢复已完成，请重新打开狸狸通讯社。");
        }
    }
    Ok(())
}

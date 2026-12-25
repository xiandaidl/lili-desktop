//! On-demand settings page. No worker, timers or samples until opened.
pub(crate) mod canvas;
mod sample;
use super::*;
use canvas::Canvas;
pub(crate) use sample::Helper;
use sample::{Stats, Worker};
use std::collections::VecDeque;

const CLASS: PCWSTR = w!("Shanhe.Settings.Diagnostics");
const UPDATE: usize = 501;
const CLOSE: u32 = WM_APP + 89;
const W: i32 = 736;
const H: i32 = 624;

unsafe extern "system" fn window(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    match m {
        WM_CLOSE => {
            let _ = PostMessageW(h, CLOSE, WPARAM(0), LPARAM(0));
            LRESULT(0)
        }
        WM_ERASEBKGND => LRESULT(1),
        WM_PAINT | WM_PRINTCLIENT => {
            let mut ps = PAINTSTRUCT::default();
            let dc = if m == WM_PAINT {
                BeginPaint(h, &mut ps)
            } else {
                HDC(w.0 as _)
            };
            let src = HDC(GetWindowLongPtrW(h, GWLP_USERDATA) as _);
            let mut r = RECT::default();
            if !src.is_invalid() && GetClientRect(h, &mut r).is_ok() {
                let _ = BitBlt(dc, 0, 0, r.right, r.bottom, src, 0, 0, SRCCOPY);
            }
            if m == WM_PAINT {
                let _ = EndPaint(h, &ps);
            }
            LRESULT(0)
        }
        _ => DefWindowProcW(h, m, w, l),
    }
}
pub fn register() -> Result<()> {
    unsafe {
        let cls = WNDCLASSW {
            hInstance: GetModuleHandleW(None)?.into(),
            lpszClassName: CLASS,
            lpfnWndProc: Some(window),
            hCursor: LoadCursorW(None, IDC_ARROW)?,
            ..Default::default()
        };
        if RegisterClassW(&cls) == 0 {
            return Err(Error::from_win32());
        }
    }
    Ok(())
}

#[derive(Clone, Copy, Default)]
pub struct Live {
    pub scene: Scene,
    pub cache: Option<usize>,
    pub island: bool,
    pub follow: bool,
    pub role: &'static str,
}
impl Live {
    fn mode(&self) -> String {
        let c = self.scene.conditions;
        let host = if self.cache.is_none() {
            "独立悬浮岛"
        } else if self.scene.desktop {
            "桌面"
        } else {
            "预览窗口"
        };
        let state = match c.schedule() {
            Schedule::Live(_) => "动态".to_owned(),
            Schedule::Hidden => format!("暂停 · {}", c.label()),
            Schedule::Still => format!("静态 · {}", c.label()),
        };
        format!("{host}   /   {state}")
    }
}
#[derive(Default)]
struct FrameRate {
    since: Option<Instant>,
    count: u32,
}
impl FrameRate {
    fn take(&mut self, time: Instant) -> Option<f64> {
        let n = std::mem::take(&mut self.count);
        let elapsed = time
            .saturating_duration_since(self.since.replace(time)?)
            .as_secs_f64();
        (elapsed > 0. && elapsed < 4.).then(|| n as f64 / elapsed)
    }
}
pub struct Page {
    pub h: HWND,
    canvas: Canvas,
    night_caption: Option<bool>,
    worker: Option<Worker>,
    frames: FrameRate,
    history: VecDeque<[Option<f64>; 4]>,
    warnings: VecDeque<String>,
    active_faults: Vec<String>,
}
impl Drop for Page {
    fn drop(&mut self) {
        self.worker.take();
        unsafe {
            let _ = KillTimer(self.h, UPDATE);
            SetWindowLongPtrW(self.h, GWLP_USERDATA, 0);
            let _ = DestroyWindow(self.h);
        }
    }
}
impl Page {
    pub unsafe fn new() -> Result<Self> {
        let mut work = RECT::default();
        SystemParametersInfoW(
            SPI_GETWORKAREA,
            0,
            Some((&mut work as *mut RECT).cast()),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )?;
        let dpi = GetDpiForSystem();
        let scale = (dpi as f32 / 96.)
            .min((work.right - work.left - 36) as f32 / W as f32)
            .min((work.bottom - work.top - 105) as f32 / H as f32);
        let mut rc = RECT {
            right: (W as f32 * scale).round() as i32,
            bottom: (H as f32 * scale).round() as i32,
            ..Default::default()
        };
        let style = WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX;
        let surface = Canvas::new(rc.right, rc.bottom, scale)?;
        AdjustWindowRectExForDpi(&mut rc, style, false, WINDOW_EX_STYLE::default(), dpi)?;
        let (width, height) = (rc.right - rc.left, rc.bottom - rc.top);
        let h = CreateWindowExW(
            WINDOW_EX_STYLE::default(),
            CLASS,
            w!("狸狸通讯社    /    设置中心    /    性能诊断"),
            style,
            work.right - width - 16,
            (work.top + work.bottom - height) / 2,
            width,
            height,
            None,
            None,
            GetModuleHandleW(None)?,
            None,
        )?;
        let p = Self {
            h,
            canvas: surface,
            night_caption: None,
            worker: None,
            frames: FrameRate::default(),
            history: VecDeque::new(),
            warnings: VecDeque::new(),
            active_faults: vec![],
        };
        SetWindowLongPtrW(h, GWLP_USERDATA, p.canvas.dc.0 as isize);
        if SetTimer(h, UPDATE, 1000, None) == 0 {
            return Err(Error::from_win32());
        }

        Ok(p)
    }
    pub fn frame(&mut self) {
        self.frames.count += 1;
    }
    pub fn suspend(&mut self) {
        self.worker = None;
        self.frames = FrameRate::default();
        self.history.clear();
    }
    pub unsafe fn refresh(&mut self, live: Live, feed: &bridge::Feed) {
        if live.scene.conditions.locked || IsIconic(self.h).as_bool() {
            self.suspend();
            return;
        }
        let night = crate::skin::night();
        if self.night_caption != Some(night) {
            crate::skin::caption(self.h);
            self.night_caption = Some(night);
        }
        if self.worker.is_none() {
            self.worker = Worker::new().ok();
        }
        let data = self.worker.as_ref().and_then(Worker::next);
        let stats = data.as_ref();
        let measured = self.frames.take(Instant::now());
        let fps = live.cache.and(measured);
        let sample = [
            stats.and_then(|s| s.cpu),
            stats.and_then(|s| s.gpu),
            stats.and_then(|s| s.private),
            fps,
        ];
        if self.history.len() >= 60 {
            self.history.pop_front();
        }
        self.history.push_back(sample);
        let (rows, mut faults) = modules(feed, live);
        if self.worker.is_none() {
            faults.push("采样线程不可用".into())
        }
        if let Some(s) = stats {
            if s.private.is_none() {
                faults.push("私有工作集不可用".into());
            }
            if self.history.len() >= 4
                && s.gpu.is_none()
                && self.history.iter().rev().take(3).all(|a| a[1].is_none())
            {
                faults.push("GPU 计数器暂不可用".into());
            }
        }
        for error in &faults {
            if !self.active_faults.contains(error) {
                let t = GetLocalTime();
                self.warnings.push_front(format!(
                    "{:02}:{:02}:{:02}    {error}",
                    t.wHour, t.wMinute, t.wSecond
                ));
                self.warnings.truncate(2);
            }
        }
        self.active_faults = faults;
        self.canvas
            .render(live, stats, &rows, &self.history, &self.warnings);
        let _ = InvalidateRect(self.h, None, false);
    }
}
fn modules(feed: &bridge::Feed, live: Live) -> (Vec<(&'static str, String)>, Vec<String>) {
    use bridge::Source;
    let mut issues = vec![];
    let local = feed.snapshot.as_deref();
    let native = local.filter(|l| l.native);
    let source = match feed.source() {
        Source::Demo => "示例",
        Source::Legacy => "旧桥接",
        Source::Native => "本机",
        Source::Workbench => "工作台直连",
    };
    let codex = if let Some(l) = native {
        if l.loading {
            "读取中".into()
        } else {
            l.age_minutes
                .map_or("无近期记录".into(), |n| format!("{n} 分钟前"))
        }
    } else {
        "未读取".into()
    };
    let gemini = native.map_or("未查询".into(), |l| {
        use agy::State::*;
        let a = &l.data.quota.agy;
        if !matches!(a.state, Idle | Loading | Ready) {
            issues.push(a.status());
        }
        if a.state == Ready {
            format!(
                "{} 分钟前 · {}",
                a.age,
                if a.automatic { "自动" } else { "手动" }
            )
        } else {
            a.status()
        }
    });
    let dingtalk = if let Some(l) = local {
        if let Some(status) = l.work.filter(|s| *s != workbench::Status::Ready) {
            if status != workbench::Status::Loading {
                issues.push(status.text().into());
            }
            status.text().into()
        } else if let Some(i) = &l.inbox {
            format!("最近同步 {}", i.last_sync)
        } else if l.loading {
            "读取中".into()
        } else if l.native {
            "未连接".into()
        } else {
            "暂无统计".into()
        }
    } else {
        "示例数据".into()
    };
    let net = match local {
        None => "示例数据",
        Some(l) if l.testing => "测速中",
        Some(l) if l.loading => "读取中",
        Some(l) if l.flclash_process == Some(true) => "运行中",
        Some(l) if l.flclash_process == Some(false) => "未检测到",
        Some(l) if l.data.network.running => "桥接运行中",
        _ => "未知",
    };
    let weather = feed.weather.badge;
    if let Some(error) = weather.problem() {
        issues.push(format!("天气 · {error}"));
    }
    let actor = if live.role.is_empty() {
        "读取中".into()
    } else {
        format!(
            "{} · {}",
            if live.follow {
                "跟随 Codex"
            } else {
                "手动"
            },
            live.role
        )
    };
    (
        vec![
            (
                "灵动岛",
                format!("{source} · {}", if live.island { "显示" } else { "隐藏" }),
            ),
            ("小狸", actor),
            ("Codex 额度", codex),
            ("Gemini", gemini),
            ("钉钉", dingtalk),
            ("FlClash", net.into()),
            ("天气", weather.summary(live.scene.rain)),
            (
                "日记 / 待办",
                if crate::PRODUCTION {
                    "日记只读 · 待办双向同步"
                } else {
                    "日记示例 · 待办本地预览"
                }
                .into(),
            ),
        ],
        issues,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn active_frames_and_idle() {
        let mut fps = FrameRate::default();
        let t = Instant::now();
        assert_eq!(fps.take(t), None);
        fps.count = 15;
        assert_eq!(fps.take(t + std::time::Duration::from_secs(1)), Some(15.));
        assert_eq!(fps.take(t + std::time::Duration::from_secs(2)), Some(0.));
        assert_eq!(fps.take(t + std::time::Duration::from_secs(20)), None);
    }
}
impl panels::Panels {
    pub unsafe fn show_diag(&mut self, live: Live, feed: &bridge::Feed) {
        if self.diag.is_none() {
            match Page::new() {
                Ok(p) => self.diag = Some(p),
                Err(e) => {
                    MessageBoxW(
                        None,
                        &HSTRING::from(e.to_string()),
                        w!("性能诊断"),
                        MB_ICONWARNING,
                    );
                    return;
                }
            }
        }
        if let Some(p) = self.diag.as_mut() {
            if IsIconic(p.h).as_bool() {
                let _ = ShowWindow(p.h, SW_RESTORE);
            }
            if p.worker.is_none() {
                p.refresh(live, feed);
            }
            let _ = ShowWindow(p.h, SW_SHOW);
            let _ = SetForegroundWindow(p.h);
        }
    }
    pub unsafe fn diagnostic_event(&mut self, m: &MSG, live: Live, feed: &bridge::Feed) -> bool {
        let Some(p) = self.diag.as_mut().filter(|p| p.h == m.hwnd) else {
            return false;
        };
        match m.message {
            CLOSE => self.diag = None,
            WM_KEYDOWN if m.wParam.0 == 27 => self.diag = None,
            WM_TIMER if m.wParam.0 == UPDATE => p.refresh(live, feed),
            _ => {
                let _ = TranslateMessage(m);
                DispatchMessageW(m);
            }
        }
        true
    }
}
pub fn role(state: mascot::State) -> &'static str {
    match state {
        mascot::State::Idle => "休息",
        mascot::State::Work => "工作",
        mascot::State::Wait => "等待",
    }
}

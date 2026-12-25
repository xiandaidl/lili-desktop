#![windows_subsystem = "windows"]
pub(crate) const SUMMARY_MODEL_LABEL: &str = "GPT-6.3-Astra";
const PRODUCTION: bool = cfg!(feature = "production");

#[cfg(test)]
#[test]
fn preview_cannot_submit_real_card_decisions() {
    let result = decision::submit(serde_json::Value::Null, decision::Action::Ignore);
    assert!(matches!(result, Err(msg) if msg.contains("预览模式")));
}

fn task_args(args: &[String]) -> bool {
    matches!(args, [arg] if arg == "--summary-tick")
}

fn release_args(args: &[String]) -> bool {
    args.is_empty() || matches!(args, [arg] if arg == "--follow")
}

#[test]
fn release_prevents_alternate_launch_paths() {
    assert!(release_args(&[]));
    assert!(task_args(&["--summary-tick".into()]));
    assert!(!task_args(&["--summary-tick".into(),"--follow".into()]));
    assert!(!release_args(&["--summary-tick".into()]));
    assert!(release_args(&["--follow".into()]));
    assert!(!release_args(&["--production-readonly".into()]));
    assert!(!release_args(&["--sync-once".into()]));
    for opt in ["--island", "--verify", "--legacy", "--tasks-isolated=x", "--archive-isolated=x", "--inspect", "--check-actor"] {
        assert!(!release_args(&[opt.into()]));
    }
    assert!(!release_args(&["--sync-once".into(), "--follow".into()]));
}

mod activity;
mod actor;
mod backup;
mod agy;
mod bridge;
mod codex_diary;
mod codex_quota;
mod desktop;
mod decision;
mod diary_export;
mod reports;
use reports::center as summary_engine;
mod date_picker;
mod ding_links;
mod summary_ui;
mod automatic;
mod report_runner;
mod diagnostics;
mod draw;
mod flclash;
mod floating;
mod http;
mod isolation;
mod journal_sync;
mod light;
mod mascot;
mod modules;
mod panels;
mod passive;
mod policy;
mod settings;
mod skin;
mod confirm;
mod probe;
mod task_sync;
mod weather;
mod wechat;
mod workbench;
use draw::PaintKit;
use policy::{Scene, Schedule};
use std::{
    path::{Path, PathBuf},
    time::Instant,
};
use windows::{
    core::*,
    Win32::{
        Foundation::*,
        Graphics::{
            Direct2D::{Common::*, *},
            Gdi::*,
            Imaging::*,
        },
        System::{
            Com::*, LibraryLoader::GetModuleHandleW, Power::*, RemoteDesktop::*,
            SystemInformation::GetLocalTime,
        },
        UI::{
            Controls::WM_MOUSELEAVE,
            HiDpi::*,
            Input::KeyboardAndMouse::{
                GetKeyState, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT, VK_CONTROL, VK_MENU,
            },
            WindowsAndMessaging::*,
        },
    },
};
const REDRAW: u32 = WM_APP + 1;
const HUB_ACTION: u32 = WM_APP + 221;
const OPEN_HUB: u32 = WM_APP + 222;
const SUMMARY_TICK: u32 = WM_APP + 220;
const OPEN_SUMMARY_SETTINGS: u32 = WM_APP + 219;
const OPEN_SUMMARY: u32 = WM_APP + 218;
const OPEN_SETTINGS: u32 = WM_APP + 211;
const SESSION: u32 = WM_APP + 2;
const TICK: usize = 11;
const CHECK: usize = 12;
const MINUTE: usize = 13;
const END_TRIAL: usize = 14;
const TITLE: PCWSTR = w!("狸狸通讯社  ·  小狸书斋   0.6       I  灵动岛    /    J  工作日记    /    N  个人随笔    /    T  待办");
const FOLD: usize = 15;
const BLUR: u32 = WM_APP + 18;
const ASSERT_STATE: u32 = WM_APP + 9;
const ASSERT_ISLAND: u32 = WM_APP + 19;
fn art_file() -> Result<PathBuf> {
    let exe = std::env::current_exe()?;
    for p in exe.ancestors().skip(1).take(3) {
        for folder in ["美术资源/界面参考", ""] {
            let f = p.join(folder).join("小狸的山居书斋-构图参考-v01.png");
            if f.is_file() {
                return Ok(f);
            }
        }
    }
    Err(Error::new(
        E_FAIL,
        "找不到本地构图稿。请把预览程序放在《狸狸通讯社》项目目录中。",
    ))
}
unsafe extern "system" fn proc(h: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    if PRODUCTION {
        static RECREATE: std::sync::OnceLock<u32> = std::sync::OnceLock::new();
        if msg == settings::TRAY {
            let _ = PostMessageW(h, settings::TRAY_MENU, WPARAM(l.0 as usize), LPARAM(0));
            return LRESULT(0);
        }
        if msg >= 0xc000 && msg == *RECREATE.get_or_init(||RegisterWindowMessageW(w!("TaskbarCreated"))) {
            let _ = PostMessageW(h,settings::TRAY_RELOAD,WPARAM(0),LPARAM(0));
            return LRESULT(0);
        }
    }
    match msg {
        WM_CLOSE => {
            let _ = PostMessageW(h, WM_CLOSE, WPARAM(0), LPARAM(0));
            LRESULT(0)
        }
        WM_DESTROY => {
            PostQuitMessage(0);
            LRESULT(0)
        }
        WM_KILLFOCUS => {
            let _ = PostMessageW(h, BLUR, WPARAM(0), LPARAM(0));
            DefWindowProcW(h, msg, w, l)
        }
        WM_ERASEBKGND => LRESULT(1),
        WM_SIZE | WM_DISPLAYCHANGE | WM_POWERBROADCAST | WM_TIMECHANGE | WM_SETTINGCHANGE => {
            let _ = PostMessageW(h, REDRAW, WPARAM(0), LPARAM(0));
            LRESULT(1)
        }
        WM_WTSSESSION_CHANGE => {
            let _ = PostMessageW(h, SESSION, w, LPARAM(0));
            LRESULT(0)
        }
        WM_PAINT => {
            let mut paint = PAINTSTRUCT::default();
            let _ = BeginPaint(h, &mut paint);
            let _ = EndPaint(h, &paint);
            let _ = PostMessageW(h, REDRAW, WPARAM(0), LPARAM(0));
            LRESULT(0)
        }
        _ => DefWindowProcW(h, msg, w, l),
    }
}
fn size(rc: RECT) -> D2D_SIZE_U {
    D2D_SIZE_U {
        width: rc.right.max(1) as u32,
        height: rc.bottom.max(1) as u32,
    }
}
unsafe fn power(scene: &mut Scene) {
    let mut p = SYSTEM_POWER_STATUS::default();
    if GetSystemPowerStatus(&mut p).is_ok() {
        scene.conditions.battery = p.ACLineStatus == 0;
        scene.conditions.saving = p.SystemStatusFlag & 1 != 0;
    }
}
unsafe fn make_target(
    h: HWND,
    d: &ID2D1Factory,
    w: &IWICImagingFactory,
    path: &Path,
) -> Result<(ID2D1HwndRenderTarget, PaintKit)> {
    let mut rc = RECT::default();
    GetClientRect(h, &mut rc)?;
    let rt = d.CreateHwndRenderTarget(
        &D2D1_RENDER_TARGET_PROPERTIES {
            dpiX: 96.,
            dpiY: 96.,
            ..Default::default()
        },
        &D2D1_HWND_RENDER_TARGET_PROPERTIES {
            hwnd: h,
            pixelSize: size(rc),
            presentOptions: D2D1_PRESENT_OPTIONS_RETAIN_CONTENTS,
        },
    )?;
    let kit = PaintKit::load(&rt, w, path)?;
    Ok((rt, kit))
}
unsafe fn obscured(h: HWND) -> bool {
    if IsIconic(h).as_bool() {
        return true;
    }
    let front = GetForegroundWindow();
    if front == h || front.0.is_null() {
        return false;
    }
    let (mut a, mut b) = (RECT::default(), RECT::default());
    if GetWindowRect(front, &mut a).is_err() || GetWindowRect(h, &mut b).is_err() {
        return false;
    }
    a.left <= b.left && a.top <= b.top && a.right >= b.right && a.bottom >= b.bottom
}
unsafe fn launch(
    d: &ID2D1Factory,
    wic: &IWICImagingFactory,
    path: &Path,
    test: bool,
) -> Result<()> {
    let module = GetModuleHandleW(None)?;
    let class = w!("Shanhe.LocalPreview");
    let wc = WNDCLASSW {
        hInstance: module.into(),
        lpszClassName: class,
        hCursor: LoadCursorW(None, IDC_ARROW)?,
        lpfnWndProc: Some(proc),
        ..Default::default()
    };
    if RegisterClassW(&wc) == 0 {
        return Err(Error::from_win32());
    }
    let width = (GetSystemMetrics(SM_CXSCREEN) * 3 / 4).min(1800);
    let height = (width * draw::HEIGHT as i32 / draw::WIDTH as i32 + 44)
        .min(GetSystemMetrics(SM_CYSCREEN) * 9 / 10);
    let h = CreateWindowExW(
        WINDOW_EX_STYLE::default(),
        class,
        TITLE,
        WS_OVERLAPPEDWINDOW,
        CW_USEDEFAULT,
        CW_USEDEFAULT,
        width,
        height,
        None,
        None,
        module,
        None,
    )?;
    desktop::register()?;
    panels::Panels::register()?;
    let mut tools = panels::Panels::default();
    let mut layer: Option<desktop::Layer> = None;
    let (mut rt, mut kit) = make_target(h, d, wic, path)?;
    let mut s = Scene::default();
    power(&mut s);
    if test {
        desktop::rehearsal(|surface| {
            let (dest, resources) = make_target(surface, d, wic, path)?;
            let mut sample = s;
            sample.desktop = true;
            resources.paint(&dest, sample, 0., 720., true)?;
            resources.paint(&dest, sample, 1., 720., false)
        })?;
        kit.paint(&rt, s, 0., 720., true)?;
        kit.paint(&rt, s, 1., 720., false)?;
        s.choose(5);
        s.choose(7);
        kit.paint(&rt, s, 1., 720., true)?;
        s = Scene::default();
        power(&mut s);
    }
    let notifications = [
        GUID::from_u128(0x5d3e9a59_e9d5_4b00_a6bd_ff34ff516548),
        GUID::from_u128(0xe00958c0_c213_4ace_ac77_fecced2eeea5),
    ]
    .iter()
    .filter_map(|g| RegisterPowerSettingNotification(h, g, DEVICE_NOTIFY_WINDOW_HANDLE).ok())
    .collect::<Vec<_>>();
    let session = WTSRegisterSessionNotification(h, NOTIFY_FOR_THIS_SESSION).is_ok();
    if test {
        // Send only to this hidden test window. No global keystrokes or session changes.
        let center = rt.GetPixelSize().width as isize / 2;
        PostMessageW(h, WM_MOUSEMOVE, WPARAM(0), LPARAM(center | (8 << 16)))?;
        PostMessageW(h, ASSERT_ISLAND, WPARAM(1), LPARAM(0))?;
        PostMessageW(h, WM_MOUSEMOVE, WPARAM(0), LPARAM(0))?;
        PostMessageW(h, WM_TIMER, WPARAM(FOLD), LPARAM(0))?;
        PostMessageW(h, ASSERT_ISLAND, WPARAM(0), LPARAM(0))?;
        for (msg, param) in [
            (REDRAW, 0),
            (WM_KEYDOWN, 73),
            (ASSERT_ISLAND, 1),
            (WM_KEYDOWN, 27),
            (ASSERT_ISLAND, 0),
            (WM_KEYDOWN, 52),
            (WM_KEYDOWN, 82),
            (WM_KEYDOWN, 66),
            (ASSERT_STATE, 0),
            (SESSION, WTS_SESSION_LOCK as usize),
            (ASSERT_STATE, 1),
            (SESSION, WTS_SESSION_UNLOCK as usize),
            (WM_KEYDOWN, 70),
            (ASSERT_STATE, 2),
            (WM_CLOSE, 0),
        ] {
            PostMessageW(h, msg, WPARAM(param), LPARAM(0))?;
        }
    } else {
        let _ = ShowWindow(h, SW_SHOWNORMAL);
    }
    // Low frequency health check also handles missed power events and uncovered windows.
    SetTimer(h, CHECK, 500, None);
    SetTimer(h, MINUTE, 60000, None);
    let mut angle = 0f64;
    let mut prev = Instant::now();
    let mut sched = Schedule::Hidden;
    let mut m = MSG::default();
    let mut minute = 0.;
    let mut folding = false;
    let mut opening_from_desk = false;
    loop {
        match GetMessageW(&mut m, None, 0, 0).0 {
            0 => break,
            -1 => return Err(Error::from_win32()),
            _ => {}
        }
        if m.hwnd != h {
            tools.dispatch(&m);
            continue;
        }
        let mut all = true;
        let mut request_trial = false;
        let mut end_trial = false;
        match m.message {
            ASSERT_ISLAND if test => {
                if s.island.expanded != (m.wParam.0 == 1) {
                    return Err(Error::new(E_FAIL, "岛面展开或收起检查失败"));
                }
                continue;
            }
            ASSERT_STATE if test => {
                let expected = if m.wParam.0 == 1 {
                    Schedule::Hidden
                } else {
                    Schedule::Still
                };
                if sched != expected
                    || !s.rain
                    || s.period != 4
                    || s.conditions.high_rate != (m.wParam.0 == 2)
                {
                    return Err(Error::new(E_FAIL, "窗口模式检查失败"));
                }
                continue;
            }
            WM_CLOSE => {
                if tools.finish() {
                    break;
                }
                continue;
            }
            WM_KEYDOWN => {
                if m.lParam.0 & (1 << 30) != 0
                    || (!test
                        && (GetKeyState(VK_CONTROL.0 as i32) < 0
                            || GetKeyState(VK_MENU.0 as i32) < 0))
                {
                    continue;
                }
                match m.wParam.0 {
                    68 => request_trial = true,
                    73 if layer.is_none() => {
                        opening_from_desk = !s.island.expanded;
                        let _ = KillTimer(h, FOLD);
                        folding = false;
                        if s.island.expanded {
                            s.island.close()
                        } else {
                            s.island.expanded = true
                        }
                    }
                    27 if s.island.expanded => s.island.close(),
                    27 => {
                        if tools.finish() {
                            break;
                        }
                        continue;
                    }
                    74 | 78 | 84 if !test && layer.is_none() => {
                        s.island.close();
                        tools.open(
                            h,
                            match m.wParam.0 {
                                74 => draw::JOURNAL,
                                78 => draw::NOTES,
                                _ => draw::TASKS,
                            },
                        );
                    }
                    48..=52 => s.choose(m.wParam.0 - 48),
                    82 => s.choose(5),
                    70 => s.choose(6),
                    66 => s.choose(7),
                    32 => s.choose(8),
                    _ => continue,
                }
            }
            BLUR | WM_MOUSELEAVE => {
                if !s.island.expanded {
                    continue;
                }
                s.island.close();
            }
            WM_MOUSEMOVE | WM_LBUTTONDOWN => {
                if layer.is_some() || s.conditions.locked {
                    continue;
                }
                let sz = rt.GetPixelSize();
                let x = m.lParam.0 as i16 as i32;
                let y = (m.lParam.0 >> 16) as i16 as i32;
                let click = m.message == WM_LBUTTONDOWN;
                let bypass = !test && GetKeyState(VK_MENU.0 as i32) < 0;
                let before = s.island;
                let hit = s.island.hit(sz.width, sz.height, x, y);
                if let Some(part) = hit.filter(|_| !bypass) {
                    opening_from_desk = false;
                    if folding {
                        let _ = KillTimer(h, FOLD);
                        folding = false;
                    }
                    if !s.island.expanded {
                        let _ = TrackMouseEvent(&mut TRACKMOUSEEVENT {
                            cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                            dwFlags: TME_LEAVE,
                            hwndTrack: h,
                            dwHoverTime: 0,
                        });
                        s.island.expanded = true;
                        if part < 3 {
                            s.island.tab = part
                        }
                    } else {
                        s.island.hot = Some(part);
                        if click && part == draw::island::SWITCH {
                            s.island.mode = s.island.mode.next();
                            s.island.draft = false;
                        }
                        if click
                            && !test
                            && part == draw::island::CARDS
                            && s.island.mode == modules::Sample::Normal
                        {
                            s.island.close();
                            tools.cards(h, bridge::Source::Demo);
                        }
                        if click && part == draw::island::DRAFT {
                            s.island.draft = !s.island.draft;
                        }
                        if click && part < 3 {
                            s.island.tab = part
                        }
                        if click && (3..=5).contains(&part) && !test {
                            s.island.close();
                            tools.open(h, draw::JOURNAL + part - 3);
                        }
                    }
                    if s.island == before {
                        continue;
                    }
                } else if !click {
                    if s.island.expanded && !folding && !opening_from_desk {
                        folding = SetTimer(h, FOLD, 200, None) != 0;
                        if !folding {
                            s.island.close()
                        } else {
                            continue;
                        }
                    } else {
                        continue;
                    }
                } else {
                    s.island.close();
                    opening_from_desk = false;
                    match draw::hit(sz.width, sz.height, x, y) {
                        Some(id @ (draw::LAPTOP | draw::MAILBOX)) => {
                            let _ = KillTimer(h, FOLD);
                            folding = false;
                            opening_from_desk = true;
                            s.island.expanded = true;
                            s.island.tab = usize::from(id == draw::MAILBOX);
                            let _ = TrackMouseEvent(&mut TRACKMOUSEEVENT {
                                cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                                dwFlags: TME_LEAVE,
                                hwndTrack: h,
                                dwHoverTime: 0,
                            });
                        }
                        Some(id @ (draw::JOURNAL | draw::NOTES | draw::TASKS)) => {
                            if !test {
                                tools.open(h, id)
                            }
                        }
                        Some(draw::TRIAL_BUTTON) => request_trial = true,
                        Some(id) => s.choose(id),
                        None if before == s.island => continue,
                        _ => {}
                    }
                }
            }
            SESSION => match m.wParam.0 as u32 {
                WTS_SESSION_LOCK => {
                    s.conditions.locked = true;
                    s.island.close();
                }
                WTS_SESSION_UNLOCK => s.conditions.locked = false,
                _ => continue,
            },
            REDRAW => {
                power(&mut s);
            }
            WM_TIMER => match m.wParam.0 {
                FOLD => {
                    let _ = KillTimer(h, FOLD);
                    if !folding {
                        continue;
                    }
                    folding = false;
                    if !s.island.expanded {
                        continue;
                    }
                    s.island.close();
                }
                END_TRIAL => {
                    end_trial = true;
                }
                TICK => {
                    if !matches!(sched, Schedule::Live(_)) {
                        continue;
                    }
                    all = false;
                }
                CHECK => {
                    let before = s.conditions;
                    power(&mut s);
                    if let Some(wall) = layer.as_ref() {
                        end_trial = wall.finished() || !IsIconic(h).as_bool();
                        s.conditions.covered = wall.covered();
                    } else {
                        s.conditions.covered =
                            obscured(h) || rt.CheckWindowState() == D2D1_WINDOW_STATE_OCCLUDED;
                    }
                    if s.conditions == before && !end_trial {
                        continue;
                    }
                }
                MINUTE => {
                    if s.period != 0 {
                        continue;
                    }
                }
                _ => continue,
            },
            _ => {
                let _ = TranslateMessage(&m);
                DispatchMessageW(&m);
                continue;
            }
        }
        if let Some(wall) = layer.as_ref() {
            // Returning to the controller or losing Explorer ends the trial.
            if end_trial || !IsWindow(wall.hwnd).as_bool() || !IsIconic(h).as_bool() {
                let _ = KillTimer(h, END_TRIAL);
                let _ = SetWindowTextW(h, TITLE);
                (rt, kit) = make_target(h, d, wic, path)?;
                layer.take();
                s.desktop = false;
                all = true;
                request_trial = false;
            }
        }
        if request_trial && !test && layer.is_none() && !s.conditions.locked {
            s.island.close();
            if !tools.finish() {
                continue;
            }
            let attempt = (|| -> Result<_> {
                let wall = desktop::Layer::prepare()?;
                let (dest, resources) = make_target(wall.hwnd, d, wic, path)?;
                let current = GetLocalTime();
                let mut desktop_scene = s;
                desktop_scene.desktop = true;
                resources.paint(
                    &dest,
                    desktop_scene,
                    angle as f32,
                    (current.wHour * 60 + current.wMinute) as f32,
                    true,
                )?;
                wall.reveal()?;
                if SetTimer(h, END_TRIAL, desktop::DEADLINE.as_millis() as u32, None) == 0 {
                    return Err(Error::from_win32());
                }
                Ok((wall, dest, resources))
            })();
            match attempt {
                Ok((wall, dest, resources)) => {
                    layer = Some(wall);
                    (rt, kit) = (dest, resources);
                    s.desktop = true;
                    let _ = SetWindowTextW(h, w!("狸狸通讯社 · 60 秒桌面试用中，点击返回预览"));
                    let _ = ShowWindow(h, SW_SHOWMINNOACTIVE);
                    all = true;
                }
                Err(e) => {
                    MessageBoxW(
                        h,
                        &HSTRING::from(format!("无法开始桌面试用。\n{e}")),
                        w!("狸狸通讯社"),
                        MB_ICONINFORMATION,
                    );
                    continue;
                }
            }
        }
        if !test && all && !(m.message == WM_TIMER && m.wParam.0 == CHECK && !end_trial) {
            s.conditions.covered = if let Some(wall) = layer.as_ref() {
                wall.covered()
            } else {
                obscured(h)
            }
        }
        let next = s.conditions.schedule();
        let now = Instant::now();
        if sched != next {
            let _ = KillTimer(h, TICK);
            if let Schedule::Live(rate) = next {
                if SetTimer(h, TICK, 1000u32.div_ceil(rate), None) == 0 {
                    return Err(Error::from_win32());
                }
            }
            sched = next;
            prev = now;
            all = true;
        }
        if sched == Schedule::Hidden {
            continue;
        }
        if matches!(sched, Schedule::Live(_)) {
            angle += now.duration_since(prev).as_secs_f64().min(0.15)
        }
        prev = now;
        let mut rc = RECT::default();
        let target = layer.as_ref().map(|l| l.hwnd).unwrap_or(h);
        GetClientRect(target, &mut rc)?;
        let sz = size(rc);
        if sz != rt.GetPixelSize() {
            rt.Resize(&sz)?;
            all = true
        }
        if all {
            let time = GetLocalTime();
            minute = (time.wHour * 60 + time.wMinute) as f32
        }
        if let Err(e) = kit.paint(&rt, s, angle as f32, minute, all) {
            if e.code() != D2DERR_RECREATE_TARGET {
                return Err(e);
            }
            drop(kit);
            drop(rt);
            (rt, kit) = make_target(target, d, wic, path)?;
            kit.paint(&rt, s, angle as f32, minute, true)?;
        }
    }
    drop(kit);
    drop(rt);
    drop(layer);
    for token in notifications {
        let _ = UnregisterPowerSettingNotification(token);
    }
    if session {
        let _ = WTSUnRegisterSessionNotification(h);
    }
    if IsWindow(h).as_bool() {
        let _ = DestroyWindow(h);
    }
    Ok(())
}
unsafe fn run(test: bool, check_window: bool) -> Result<()> {
    let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    let d: ID2D1Factory = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
    let wic: IWICImagingFactory =
        CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)?;
    if std::env::args().any(|arg| arg == "--island" || arg == "--check-island") {
        return floating::run(&d, std::env::args().any(|arg| arg == "--check-island"));
    }
    if std::env::args().any(|arg| arg == "--check-local-activity") {
        let mut watch = activity::Watch::open()?;
        let state = watch.poll()?;
        std::fs::write("activity-check.log", format!("{state:?}"))?;
        return Ok(());
    }
    if !test && !check_window && !std::env::args().any(|arg| arg == "--legacy") {
        if std::env::args().any(|arg| arg == "--check-perf") {
            return actor::benchmark(&d, &wic);
        }
        if std::env::args().any(|arg| arg == "--check-film") {
            return actor::film(&d, &wic);
        }
        return actor::run(&d, &wic, std::env::args().any(|arg| arg == "--check-actor"));
    }
    let path = art_file()?;
    if test {
        probe::verify(&d, &wic, &path)
    } else {
        launch(&d, &wic, &path, check_window)
    }
}
fn main() {
    unsafe {
        let args = std::env::args().skip(1).collect::<Vec<_>>();
        if PRODUCTION && task_args(&args) {
            std::process::exit(automatic::signal_desktop())
        }
        if PRODUCTION && !release_args(&args) {
            std::process::exit(2)
        }
        if std::env::args().any(|a| a == "--inspect") {
            let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
            if std::fs::write("shell-check.log", desktop::inspect()).is_err() {
                std::process::exit(1)
            }
            return;
        }
        let test = std::env::args().any(|v| v == "--verify");
        let window = std::env::args().any(|v| v == "--check-window");
        let res = CoInitializeEx(None, COINIT_APARTMENTTHREADED)
            .ok()
            .and_then(|_| {
                let r = if PRODUCTION {
                    settings::run_once(|| run(test, window))
                } else {
                    run(test, window)
                };
                CoUninitialize();
                r
            });
        if let Err(e) = res {
            if test || window || std::env::args().any(|a| a.starts_with("--check-")) {
                let _ = std::fs::write("preview-error.log", format!("{e:?}"));
            } else {
                MessageBoxW(
                    None,
                    &HSTRING::from(format!("狸狸通讯社无法启动\n{e}")),
                    w!("狸狸通讯社"),
                    MB_ICONERROR,
                );
            }
            std::process::exit(1)
        }
    }
}

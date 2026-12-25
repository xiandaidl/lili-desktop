use super::*;
#[test]
#[ignore = "isolated WIC rendering with bundled fixtures"]
fn render() {
    assert!(!crate::PRODUCTION);
    unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok().unwrap();
        run_proof().unwrap();
        CoUninitialize();
    }
}
unsafe fn run_proof() -> Result<()> {
    let d: ID2D1Factory = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
    let wic: IWICImagingFactory =
        CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)?;
    let dir = "out/island-proof-0260";
    std::fs::create_dir_all(dir)?;
    let scale = 2.1;
    let mut s = Island {
        weather: weather::Badge::sunny_fixture(),
        ..Default::default()
    };
    let mut sample = crate::bridge::empty(true, false);
    sample.data = crate::modules::dashboard(Sample::Normal).clone();
    sample.inbox = crate::modules::inbox().cloned();
    sample.flclash_process = Some(true);
    let net = &sample.data.network;
    sample.selection = Some(crate::flclash::Selection {
        id: 0,
        profile: net.profile.clone(),
        group: net.group.clone(),
        node: net.node.clone(),
        port: Some(7890), // Rendering fixture only. No network worker is created.
    });
    let ai = &mut sample.data.quota;
    ai.agy.automatic = true;
    ai.agy.weekly.left = Some(76.);
    ai.agy.weekly.prediction = Some(42.);
    ai.agy.weekly.reset = "2 天后重置 · 02:00".into();
    let mut m = Motion::default();
    let mut previous = None;
    let mut assets = None;
    for i in 0..=268 {
        match i {
            12 | 162 | 187 => m.hover = true,
            24 | 199 => {
                m.hover = false;
                s.expanded = true;
            }
            64 => s.tab = 1,
            84 => s.tab = 2,
            88 => s.tab = 1,
            130 | 207 => s.close(),
            167 => m.hover = false,
            265 => {
                s.expanded = true;
                s.tab = 2;
            }
            266 => s.hot = Some(draw::island::SPEED),
            267 => {
                s.tab = 0;
                s.hot = None;
                sample = crate::bridge::empty(true, false);
            }
            268 => s.close(),
            252 => s.weather = weather::Badge::default(),
            _ => {}
        }
        m.advance(s, (258..265).contains(&i), 1. / 60., i >= 264);
        let l = Layout::frame(m, scale, 1560, 3120);
        let (w, h) = (l.w as u32, l.h as u32);
        if previous != Some((w, h)) {
            let b = wic.CreateBitmap(w, h, &GUID_WICPixelFormat32bppPBGRA, WICBitmapCacheOnLoad)?;
            let rt = d.CreateWicBitmapRenderTarget(
                &b,
                &D2D1_RENDER_TARGET_PROPERTIES {
                    dpiX: 96.,
                    dpiY: 96.,
                    ..Default::default()
                },
            )?;
            let face = Face::new(&rt)?;
            assets = Some((b, rt, face));
            previous = Some((w, h));
        }
        let (b, rt, face) = assets.as_ref().unwrap();
        rt.BeginDraw();
        rt.Clear(Some(&draw::island::background()));
        paint::draw(rt, face, s, Some(&sample), Some(581), m, scale, None)?;
        rt.EndDraw(None, None)?;
        let mut raw = crate::probe::pixels(b)?;
        assert_eq!(
            &raw[..4],
            &[0, 0, 0, 255],
            "floating background at frame {i}"
        );
        if i == 0 || i == 61 {
            let contains = |rgb: u32| {
                raw.chunks_exact(4)
                    .any(|px| px == [rgb as u8, (rgb >> 8) as u8, (rgb >> 16) as u8, 255])
            };
            for rgb in [0x8e43ff, 0x00d5f2, 0x1c0d33, 0x002b30, 0xffffff] {
                assert!(contains(rgb), "missing {rgb:06x} at frame {i}");
            }
            if i == 0 {
                assert!(contains(0xffc448) && contains(0xff8a3d));
            }
        }
        if matches!(i, 265 | 266) {
            // Sample a point inside the button, away from its text and rounded corners.
            let x = w / 2 + ((421. - 279.) * PANEL * scale) as u32;
            let y = (90. * PANEL * scale) as u32;
            let offset = 4 * (y * w + x) as usize;
            let expected_bgra = if i == 265 {
                [43, 40, 40, 255]
            } else {
                [60, 56, 56, 255]
            };
            assert_eq!(&raw[offset..offset + 4], &expected_bgra);
        }
        let poly = l.outline(scale);
        let mask = CreatePolygonRgn(&poly, WINDING);
        assert!(!mask.0.is_null());
        for y in 0..h {
            for x in 0..w / 2 {
                if PtInRegion(mask, x as i32, y as i32).as_bool() {
                    break;
                }
                for j in [x, w - 1 - x] {
                    let k = ((y * w + j) * 4) as usize;
                    raw[k..k + 4].fill(0);
                }
            }
        }
        let _ = DeleteObject(mask);
        let frame =
            wic.CreateBitmapFromMemory(w, h, &GUID_WICPixelFormat32bppPBGRA, w * 4, &raw)?;
        if let Some(name) = match i {
            0 => Some("after"),
            61 => Some("open"),
            254 => Some("empty"),
            119 => Some("ding"),
            264 => Some("mini"),
            265 => Some("network"),
            266 => Some("hover"),
            267 => Some("unknown-open"),
            268 => Some("unknown"),
            _ => None,
        } {
            crate::probe::snapshot(&wic, &frame, &format!("{dir}/{name}.png"))?;
        }
        let mut canvas = vec![0u8; 1024 * 580 * 4];
        for px in canvas.chunks_exact_mut(4) {
            px.copy_from_slice(&[226, 214, 195, 255]);
        }
        for y in 0..h as usize {
            let start = (1024 * y + 512 - w as usize / 2) * 4;
            for (src, dst) in raw[y * w as usize * 4..(y + 1) * w as usize * 4]
                .chunks_exact(4)
                .zip(canvas[start..].chunks_exact_mut(4))
            {
                if src[3] > 0 {
                    dst.copy_from_slice(src);
                }
            }
        }
        let b =
            wic.CreateBitmapFromMemory(1024, 580, &GUID_WICPixelFormat32bppPBGRA, 4096, &canvas)?;
        crate::probe::snapshot(&wic, &b, &format!("{dir}/frame-{i:03}.png"))?;
    }
    Ok(())
}

#[test]
#[ignore = "offline WIC proof, run production test binary from out/island-proof-0310"]
fn ding_overview() {
    assert!(crate::PRODUCTION);
    unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok().unwrap();
        let render = || -> Result<()> {
            let d: ID2D1Factory = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
            let wic: IWICImagingFactory =
                CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)?;
            let dir = "out/island-proof-0320";
            std::fs::create_dir_all(dir)?;
            let sample = crate::bridge::empty(true, false);
            for (name, pending_cards, hot, enabled) in [
                ("pending", Some(12), None, Some(true)),
                ("hover", Some(12), Some(draw::island::CARDS), Some(true)),
                ("empty", Some(0), Some(0), Some(false)),
                ("unknown", None, None, None),
                ("loading", Some(12), None, None),
                ("expired", None, None, None),
            ] {
                let state = Island {
                    tab: 1,
                    expanded: true,
                    pending_cards,
                    hot,
                    weather: weather::Badge::sunny_fixture(),
                    ..Default::default()
                };
                let b = wic.CreateBitmap(
                    1116,
                    (state.height() * 2.) as u32,
                    &GUID_WICPixelFormat32bppPBGRA,
                    WICBitmapCacheOnLoad,
                )?;
                let rt = d.CreateWicBitmapRenderTarget(
                    &b,
                    &D2D1_RENDER_TARGET_PROPERTIES {
                        dpiX: 96.,
                        dpiY: 96.,
                        ..Default::default()
                    },
                )?;
                let mut face = Face::new(&rt)?;
                face.ding_alerts = enabled;
                use draw::island::DingView;
                face.ding = match name {
                    "unknown" => DingView::Unknown,
                    "loading" => DingView::Loading,
                    "expired" => DingView::Expired,
                    _ => DingView::Ready {
                        urgent: Some(if pending_cards == Some(0) { 0 } else { 2 }),
                        sender: "示例老师".into(),
                        summary: "请确认明天的教研活动地点".into(),
                    },
                };
                rt.BeginDraw();
                rt.Clear(None);
                rt.SetTransform(&Matrix3x2 {
                    M11: 2.,
                    M22: 2.,
                    ..Default::default()
                });
                face.notch_at(&rt, state, Some(&sample), false, Some(581));
                rt.EndDraw(None, None)?;
                crate::probe::snapshot(&wic, &b, &format!("{dir}/{name}.png"))?;
            }
            Ok(())
        };
        let result = render();
        CoUninitialize();
        result.unwrap();
    }
}

#[test]
#[ignore = "WIC only. Bundled synthetic fixtures, no windows or services"]
fn centered() {
    unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok().unwrap();
        let render = || -> Result<()> {
            let d: ID2D1Factory = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
            let wic: IWICImagingFactory =
                CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)?;
            let dir = "out/island-proof-0320/center";
            std::fs::create_dir_all(dir)?;
            let mut sample = crate::bridge::empty(true, false);
            sample.data = crate::modules::dashboard(Sample::Normal).clone();
            sample.age_minutes = Some(3);
            sample.data.quota.codex_online = true;
            sample.data.quota.codex_state = crate::codex_quota::State::Ready;
            sample.data.quota.codex_short.left = Some(87.);
            sample.data.quota.codex_short.reset = "3小时后重置 · 12:41".into();
            sample.flclash_process = Some(true);
            sample.measured = Some(Instant::now());
            sample.selection = Some(crate::flclash::Selection {
                id: 0,
                profile: "示例订阅".into(),
                group: "自动选择".into(),
                node: "东京 01".into(),
                port: Some(7890),
            });
            sample.data.quota.agy.automatic = true;
            sample.data.quota.agy.weekly.left = Some(76.);
            sample.data.quota.agy.weekly.prediction = Some(42.);
            sample.data.quota.agy.weekly.reset = "2 天后重置 · 02:00".into();
            let scale = 2.1;
            let mut m = Motion::default();
            let mut s = Island {
                pending_cards: Some(12),
                weather: weather::Badge::sunny_fixture(),
                ..Default::default()
            };
            for i in 0..=312 {
                match i {
                    1 => s.expanded = true,
                    52 => s.tab = 1,
                    83 => s.tab = 2,
                    114 | 254 => s.close(),
                    196 => m.hover = true,
                    220 => {
                        m.hover = false;
                        s.expanded = true;
                        s.tab = 0;
                    }
                    _ => {}
                }
                m.advance(s, (152..312).contains(&i), 1. / 60., false);
                let name = match i {
                    0 => "idle",
                    4 => "opening",
                    7 => "reveal",
                    35 => "ai-codex-failed",
                    36 => "ai-agy-timeout",
                    37 => "ai-week-only",
                    38 => "ai-short-only",
                    39 => "ai-loading",
                    40 => "ai-unavailable",
                    41 => "ai-idle",
                    42 => "ai-expired",
                    43 => "ai-missing",
                    44 => "ai-local-timeout",
                    45 => "ai-zero",
                    46 => "ai-unknown",
                    47 => "ai-local",
                    48 => "ai-widest",
                    49 => "ai",
                    56 => "switch",
                    81 => "ding",
                    111 => "network",
                    118 => "closing",
                    156 => "avoiding",
                    195 => "mini",
                    219 => "mini-hover",
                    253 => "mini-open",
                    308 => "mini-return",
                    312 => "restored",
                    _ => continue,
                };
                let l = Layout::frame(m, scale, 1560, 3120);
                let (w, h) = (l.w as u32, l.h as u32);
                let b =
                    wic.CreateBitmap(w, h, &GUID_WICPixelFormat32bppPBGRA, WICBitmapCacheOnLoad)?;
                let rt = d.CreateWicBitmapRenderTarget(
                    &b,
                    &D2D1_RENDER_TARGET_PROPERTIES {
                        dpiX: 96.,
                        dpiY: 96.,
                        ..Default::default()
                    },
                )?;
                let mut face = Face::new(&rt)?;
                face.ding_alerts = Some(true);
                rt.BeginDraw();
                rt.Clear(Some(&draw::island::background()));
                let mut view = sample.clone();
                use crate::{agy::State as A, codex_quota::State as C};
                let q = &mut view.data.quota;
                match i {
                    35 => q.codex_state = C::Failed,
                    36 => {
                        q.agy.state = A::Timeout;
                        q.agy.age = 7;
                    }
                    37 => {
                        q.agy.short = Default::default();
                        q.codex_short = Default::default();
                    }
                    38 => {
                        q.agy.weekly = Default::default();
                        q.codex = Default::default();
                    }
                    39 => {
                        q.agy.state = A::Loading;
                        q.codex_state = C::Loading;
                    }
                    40..=43 => {
                        *q = Default::default();
                        view.age_minutes = None;
                        (q.codex_state, q.agy.state) = match i {
                            40 => (C::Unavailable, A::Unavailable),
                            41 => (C::Idle, A::Idle),
                            42 => (C::Expired, A::Expired),
                            _ => (C::Missing, A::Old),
                        };
                    }
                    44 => {
                        q.codex_online = false;
                        q.codex_state = C::Timeout;
                        q.agy.state = A::Missing;
                        q.agy.weekly = Default::default();
                        q.agy.short = Default::default();
                    }
                    45 => {
                        q.codex.left = Some(0.);
                        q.agy.short.left = Some(0.);
                        q.codex.prediction = Some(142.);
                    }
                    46 => {
                        q.codex = Default::default();
                        q.codex_short = Default::default();
                        q.codex_state = C::Unavailable;
                        view.age_minutes = None;
                    }
                    47 => {
                        q.codex_short = Default::default();
                        q.codex_online = false;
                        q.codex_state = C::Idle;
                    }
                    48 => {
                        q.codex.left = Some(100.);
                        q.codex_short.left = Some(100.);
                        q.agy.short.left = Some(100.);
                        q.codex.prediction = None;
                    }
                    _ => {}
                }
                paint::draw(&rt, &face, s, Some(&view), Some(581), m, scale, None)?;
                rt.EndDraw(None, None)?;
                let mut raw = crate::probe::pixels(&b)?;
                if matches!(i, 195 | 219 | 308) {
                    assert!(l.strip && !m.show_face());
                    assert!(raw.chunks_exact(4).all(|px| px == [0, 0, 0, 255]));
                    if i != 219 {
                        assert_eq!((w, h), (92, 9));
                    }
                }
                let mask = CreatePolygonRgn(&l.outline(scale), WINDING);
                if l.strip {
                    assert!(PtInRegion(mask, l.w / 2, 0).as_bool());
                    assert!(!PtInRegion(mask, 0, 0).as_bool());
                    assert!(!PtInRegion(mask, l.w / 2, l.h).as_bool());
                }
                for y in 0..h {
                    for x in 0..w {
                        if !PtInRegion(mask, x as i32, y as i32).as_bool() {
                            let at = 4 * (y * w + x) as usize;
                            raw[at..at + 4].fill(0);
                        }
                    }
                }
                let _ = DeleteObject(mask);
                let out =
                    wic.CreateBitmapFromMemory(w, h, &GUID_WICPixelFormat32bppPBGRA, 4 * w, &raw)?;
                crate::probe::snapshot(&wic, &out, &format!("{dir}/{name}.png"))?;
            }
            Ok(())
        };
        let result = render();
        CoUninitialize();
        result.unwrap();
    }
}

#[test]
#[ignore = "WIC synthetic pointer path and simulated idle times only"]
fn eye_motion() {
    unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok().unwrap();
        let result = render_eyes();
        CoUninitialize();
        result.unwrap();
    }
}
unsafe fn render_eyes() -> Result<()> {
    use std::io::Write;
    let dir = "out/island-proof-0320";
    std::fs::create_dir_all(dir)?;
    let d: ID2D1Factory = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
    let wic: IWICImagingFactory =
        CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)?;
    let b = wic.CreateBitmap(
        729,
        63,
        &GUID_WICPixelFormat32bppPBGRA,
        WICBitmapCacheOnLoad,
    )?;
    let rt = d.CreateWicBitmapRenderTarget(
        &b,
        &D2D1_RENDER_TARGET_PROPERTIES {
            dpiX: 96.,
            dpiY: 96.,
            ..Default::default()
        },
    )?;
    eyes::Player::verify_sheets(&rt)?;
    let face = Face::new(&rt)?;
    let mut sample = crate::bridge::empty(true, false);
    sample.data = crate::modules::dashboard(Sample::Normal).clone();
    sample.flclash_process = Some(true);
    sample.selection = Some(crate::flclash::Selection {
        id: 0,
        profile: "示例".into(),
        group: "测试".into(),
        node: "东京 01".into(),
        port: None,
    });
    let state = Island {
        pending_cards: Some(12),
        weather: weather::Badge::sunny_fixture(),
        ..Default::default()
    };
    let mut m = Motion::default();
    m.advance(state, false, 0., true);
    let mut player = eyes::Player::default();
    let mut out = std::io::BufWriter::new(std::fs::File::create(format!("{dir}/eyes.bgra"))?);
    let mut pixels = std::collections::HashSet::new();
    for i in 0..440 {
        player.fixture_step(i);
        rt.BeginDraw();
        rt.Clear(Some(&draw::island::background()));
        paint::draw(
            &rt,
            &face,
            state,
            Some(&sample),
            Some(581),
            m,
            2.1,
            Some(&mut player),
        )?;
        rt.EndDraw(None, None)?;
        let raw = crate::probe::pixels(&b)?;
        let mut cx = 0u64;
        for y in 0..63 {
            for x in 322..407 {
                let at = 4 * (y * 729 + x);
                cx = cx.wrapping_mul(31).wrapping_add(raw[at] as u64);
            }
        }
        pixels.insert(cx);
        out.write_all(&raw)?;
    }
    out.flush()?;
    assert!(
        pixels.len() > 180,
        "only {} distinct eye frames",
        pixels.len()
    );
    Ok(())
}

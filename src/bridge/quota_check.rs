//! Manual check only. Never emit account values, raw output or rendered frames.
use super::{Feed, Source};
use crate::{agy::State, draw::island, probe};
use std::time::{Duration, Instant};
use windows::Win32::{
    Graphics::{Direct2D::*, Imaging::*},
    System::Com::*,
};

#[test]
#[ignore = "one real AGY usage query, requires login and island-v02 next to the test binary"]
fn live_panel() {
    unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok().unwrap();
        let result = check();
        CoUninitialize();
        result.unwrap();
    }
}

unsafe fn check() -> windows::core::Result<()> {
    let d: ID2D1Factory = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
    let wic: IWICImagingFactory =
        CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)?;
    let b = wic.CreateBitmap(
        558,
        302,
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
    let face = island::Face::new(&rt)?;
    let panel = island::Island {
        expanded: true,
        ..Default::default()
    };
    let pixels = |feed: &Feed| -> windows::core::Result<Vec<u8>> {
        rt.BeginDraw();
        rt.Clear(None);
        face.notch(&rt, panel, feed.snapshot.as_deref(), false);
        rt.EndDraw(None, None)?;
        probe::pixels(&b)
    };
    let mut feed = Feed::default();
    feed.select(Source::Native);
    // Suppress unrelated periodic Codex and network profile reads for this test.
    feed.updated = Some(Instant::now());
    feed.snapshot = Some(std::rc::Rc::new(super::empty(true, false)));
    let before = pixels(&feed)?;
    assert_eq!(panel.local_hit(328., 215.), Some(island::GEMINI));
    let started = Instant::now();
    assert!(feed.gemini(false));
    assert!(!feed.gemini(false));
    let state = || feed.snapshot.as_ref().unwrap().data.quota.agy.state;
    assert_eq!(state(), State::Loading);
    while !feed.tick(false) {
        assert!(started.elapsed() < Duration::from_secs(35));
        std::thread::sleep(Duration::from_millis(50));
    }
    let view = &feed.snapshot.as_ref().unwrap().data.quota.agy;
    assert_eq!(view.state, State::Ready);
    assert!(!view.automatic);
    for w in [&view.short, &view.weekly] {
        assert!(w.left.is_some_and(|v| (0.0..=100.).contains(&v)));
        assert!(w.reset.contains("后重置"));
    }
    let after = pixels(&feed)?;
    for (name, x1, x2, y1, y2) in [
        ("short", 315, 540, 74, 101),
        ("weekly", 18, 201, 149, 176),
        ("weekly reset", 332, 540, 149, 176),
        ("short reset", 16, 257, 202, 229),
    ] {
        assert!(
            (y1..y2).any(|y| {
                let region = (y * 558 + x1) * 4..(y * 558 + x2) * 4;
                before[region.clone()] != after[region]
            }),
            "unchanged {name}"
        );
    }
    assert!(feed.worker.is_none());
    feed.select(Source::Demo);
    assert!(feed.snapshot.is_none());
    Ok(())
}

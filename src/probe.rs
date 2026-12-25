use crate::{draw::*, policy::*};
use std::path::Path;
use windows::{
    core::*,
    Win32::{
        Foundation::*,
        Graphics::{Direct2D::*, Imaging::*},
    },
};

pub(crate) unsafe fn snapshot(wic: &IWICImagingFactory, b: &IWICBitmap, file: &str) -> Result<()> {
    let stream = wic.CreateStream()?;
    stream.InitializeFromFilename(&HSTRING::from(file), GENERIC_WRITE.0)?;
    let enc = wic.CreateEncoder(&GUID_ContainerFormatPng, std::ptr::null())?;
    enc.Initialize(&stream, WICBitmapEncoderNoCache)?;
    let mut f = None;
    enc.CreateNewFrame(&mut f, std::ptr::null_mut())?;
    let f = f.ok_or_else(|| Error::from(E_FAIL))?;
    f.Initialize(None)?;
    let (mut w, mut h) = (0, 0);
    b.GetSize(&mut w, &mut h)?;
    f.SetSize(w, h)?;
    let mut fmt = GUID_WICPixelFormat32bppBGRA;
    f.SetPixelFormat(&mut fmt)?;
    f.WriteSource(b, std::ptr::null())?;
    f.Commit()?;
    enc.Commit()
}
pub(crate) unsafe fn pixels(b: &IWICBitmap) -> Result<Vec<u8>> {
    let (mut w, mut h) = (0, 0);
    b.GetSize(&mut w, &mut h)?;
    let mut p = vec![0; (w * h * 4) as usize];
    b.CopyPixels(std::ptr::null(), w * 4, &mut p)?;
    Ok(p)
}
pub unsafe fn verify(d: &ID2D1Factory, wic: &IWICImagingFactory, path: &Path) -> Result<()> {
    let mut log = String::new();
    for (width, height) in [(WIDTH, HEIGHT), (1247, 783), (3120, 2080)] {
        let b = wic.CreateBitmap(
            width,
            height,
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
        let kit = PaintKit::load(&rt, wic, path)?;
        for desktop in [false, true] {
            let mut s = Scene {
                desktop,
                ..Default::default()
            };
            for (i, name) in ["dawn", "day", "dusk", "night"].iter().enumerate() {
                s.period = i + 1;
                for rain in [false, true] {
                    s.rain = rain;
                    kit.paint(&rt, s, 0., 720., true)?;
                    let initial = pixels(&b)?;
                    kit.paint(&rt, s, 2.25, 720., false)?;
                    let part = pixels(&b)?;
                    kit.paint(&rt, s, 2.25, 720., true)?;
                    let whole = pixels(&b)?;
                    let movement = part
                        .chunks_exact(4)
                        .zip(initial.chunks_exact(4))
                        .filter(|(a, b)| a != b)
                        .count();
                    let diff = part
                        .chunks_exact(4)
                        .zip(whole.chunks_exact(4))
                        .filter(|(a, b)| a != b)
                        .count();
                    log.push_str(&format!(
                    "{width}x{height} {name} desktop={desktop} rain={rain} changed={movement} mismatches={diff}\n"
                ));
                    std::fs::write("frames.log", &log)?;
                    let mut max = 0;
                    if diff > 0 {
                        let (mut x0, mut y0, mut x1, mut y1) = (width, height, 0, 0);
                        let mut count = [0; 256];
                        for (k, (x, y)) in part.iter().zip(&whole).enumerate() {
                            let delta = x.abs_diff(*y);
                            if delta == 0 {
                                continue;
                            }
                            max = max.max(delta);
                            let u = k as u32 / 4 % width;
                            let v = k as u32 / 4 / width;
                            x0 = x0.min(u);
                            x1 = x1.max(u);
                            y0 = y0.min(v);
                            y1 = y1.max(v);
                            count[delta as usize] += 1;
                        }
                        log.push_str(&format!(
                            "max={max} rect=({x0},{y0})..({x1},{y1}) channels={:?}\n",
                            &count[..8]
                        ));
                        std::fs::write("frames.log", &log)?;
                    }
                    if max > 0 || movement == 0 {
                        return Err(Error::new(E_FAIL, "局部刷新未通过一致性检查"));
                    }
                    if !desktop
                        && width == WIDTH
                        && ((!rain && i == 1) || (rain && i == 3) || (!rain && i == 2))
                    {
                        snapshot(wic, &b, &format!("preview-{name}.png"))?
                    }
                    if !desktop && width == WIDTH && !rain && i == 1 {
                        use crate::modules::Sample;
                        for (tab, mode, draft, suffix) in [
                            (0, Sample::Normal, false, ""),
                            (1, Sample::Normal, false, ""),
                            (2, Sample::Normal, false, ""),
                            (1, Sample::Normal, true, "-draft"),
                            (0, Sample::Warning, false, "-warn"),
                            (1, Sample::Warning, false, "-clear"),
                            (2, Sample::Warning, false, "-warn"),
                            (0, Sample::Offline, false, "-offline"),
                            (1, Sample::Offline, false, "-offline"),
                            (2, Sample::Offline, false, "-offline"),
                        ] {
                            s.island = crate::draw::island::Island {
                                pending_cards: None,
                                weather: Default::default(),
                                frame: 0,
                                expanded: true,
                                tab,
                                hot: None,
                                mode,
                                draft,
                            };
                            kit.paint(&rt, s, 2.25, 720., true)?;
                            kit.paint(&rt, s, 3.25, 720., false)?;
                            let partial = pixels(&b)?;
                            kit.paint(&rt, s, 3.25, 720., true)?;
                            if partial != pixels(&b)? {
                                return Err(Error::new(E_FAIL, "灵动岛局部绘制不一致"));
                            }
                            snapshot(wic, &b, &format!("island-{tab}{suffix}.png"))?;
                        }
                        s.island = Default::default();
                    }
                    if desktop && width == 3120 && i == 2 && !rain {
                        snapshot(wic, &b, "desktop-dusk.png")?;
                    }
                }
            }
        }
    }
    Ok(())
}

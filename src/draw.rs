use crate::policy::*;
pub mod island;
use std::path::Path;
use windows::{
    core::*,
    Foundation::Numerics::Matrix3x2,
    Win32::{
        Foundation::*,
        Graphics::{
            Direct2D::{Common::*, *},
            DirectWrite::*,
            Imaging::*,
        },
    },
};

const W: f32 = 1672.;
const H: f32 = 941.;
const BAR: f32 = 110.;
pub const TRIAL_BUTTON: usize = 9;
pub const JOURNAL: usize = 10;
pub const NOTES: usize = 11;
pub const TASKS: usize = 12;
pub const LAPTOP: usize = 13;
pub const MAILBOX: usize = 14;
const BUTTONS: [(f32, f32, &str); 10] = [
    (311., 100., "自动"),
    (411., 100., "清晨"),
    (511., 100., "白天"),
    (611., 100., "黄昏"),
    (711., 100., "夜晚"),
    (834., 104., "雨景"),
    (956., 160., "30 FPS"),
    (1130., 149., "模拟电池"),
    (1293., 118., "暂停"),
    (1434., 209., "桌面试用 60 秒"),
];
pub const HEIGHT: u32 = 1051;
pub const WIDTH: u32 = 1672;
fn point(x: f32, y: f32) -> D2D_POINT_2F {
    D2D_POINT_2F { x, y }
}
fn rect(left: f32, top: f32, right: f32, bottom: f32) -> D2D_RECT_F {
    D2D_RECT_F {
        left,
        top,
        right,
        bottom,
    }
}
fn col(rgb: u32, a: f32) -> D2D1_COLOR_F {
    D2D1_COLOR_F {
        r: (rgb >> 16) as f32 / 255.,
        g: ((rgb >> 8) & 255) as f32 / 255.,
        b: (rgb & 255) as f32 / 255.,
        a,
    }
}
fn layout(w: u32, h: u32) -> (f32, f32, f32) {
    fit(w, h, false)
}
fn fit(w: u32, h: u32, desktop: bool) -> (f32, f32, f32) {
    let height = if desktop { H } else { H + BAR };
    let scale = (w as f32 / W).min(h as f32 / height);
    (
        scale,
        (w as f32 - W * scale) * 0.5,
        (h as f32 - height * scale) * 0.5,
    )
}
pub fn hit(w: u32, h: u32, x: i32, y: i32) -> Option<usize> {
    let (s, dx, dy) = layout(w, h);
    let x = (x as f32 - dx) / s;
    let y = (y as f32 - dy) / s;
    if (1275.0..1624.).contains(&x) && (138.0..387.).contains(&y) {
        return Some(TASKS);
    }
    if (422.0..541.).contains(&y) && (1341.0..1538.).contains(&x) {
        return Some(MAILBOX);
    }
    if (581.0..790.).contains(&y) && x > 384. + (y - 580.) * 0.36 && x < 610. + (y - 580.) * 0.34 {
        return Some(LAPTOP);
    }
    // Hit areas follow the two visible covers on the temporary 1672 x 941 layout.
    if (757.0..861.0).contains(&y) {
        if x > 758. - (y - 757.) * 0.48 && x < 1082. + (y - 757.) * 0.58 {
            return Some(JOURNAL);
        }
        if x > 1145. + (y - 757.) * 0.42 && x < 1298. + (y - 757.) * 0.86 {
            return Some(NOTES);
        }
    }
    if !(H + 18.0..H + 92.0).contains(&y) {
        return None;
    }
    BUTTONS
        .iter()
        .position(|&(l, len, _)| x >= l && x < l + len)
}
pub struct PaintKit {
    island: island::Cache,
    face: island::Face,
    pic: ID2D1Bitmap,
    brush: ID2D1SolidColorBrush,
    text: IDWriteTextFormat,
    title: IDWriteTextFormat,
    halo: ID2D1RadialGradientBrush,
    mist: ID2D1RadialGradientBrush,
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn desktop_keeps_the_full_scene_and_omits_controls() {
        let (scale, x, y) = fit(3120, 2080, true);
        assert!(x.abs() < 0.01 && y > 0.);
        assert!((scale * W - 3120.).abs() < 0.01 && (scale * H + 2. * y - 2080.).abs() < 0.01);
        // Both layouts are width-limited at 3:2. Removing the bar recenters the image.
        let (preview_scale, _, preview_y) = fit(3120, 2080, false);
        assert_eq!(scale, preview_scale);
        assert!((y - preview_y - BAR * scale * 0.5).abs() < 0.01);
        assert!(fit(1920, 1080, true).0 > fit(1920, 1080, false).0);
    }
    #[test]
    fn hit_testing_follows_the_artboard() {
        for (w, h) in [(WIDTH, HEIGHT), (1247, 783), (3120, 2080), (880, 1290)] {
            let (s, x0, y0) = layout(w, h);
            assert_eq!(
                hit(w, h, (x0 + 1400. * s) as i32, (y0 + 245. * s) as i32),
                Some(TASKS)
            );
            for (x, y, which) in [
                (930., 801., JOURNAL),
                (1240., 801., NOTES),
                (515., 670., LAPTOP),
                (1425., 470., MAILBOX),
            ] {
                assert_eq!(
                    hit(w, h, (x0 + x * s) as i32, (y0 + y * s) as i32),
                    Some(which)
                );
            }
            for (i, (x, len, _)) in BUTTONS.iter().enumerate() {
                assert_eq!(
                    hit(
                        w,
                        h,
                        (x0 + (x + len / 2.) * s) as i32,
                        (y0 + (H + 55.) * s) as i32
                    ),
                    Some(i)
                );
            }
            assert_eq!(
                hit(w, h, (x0 + 940. * s) as i32, (y0 + 528. * s) as i32),
                None
            );
        }
    }
}
impl PaintKit {
    pub unsafe fn load(
        rt: &ID2D1RenderTarget,
        wic: &IWICImagingFactory,
        path: &Path,
    ) -> Result<Self> {
        let decoder = wic.CreateDecoderFromFilename(
            &HSTRING::from(path.as_os_str()),
            None,
            GENERIC_READ,
            WICDecodeMetadataCacheOnLoad,
        )?;
        let frame = decoder.GetFrame(0)?;
        let cv = wic.CreateFormatConverter()?;
        cv.Initialize(
            &frame,
            &GUID_WICPixelFormat32bppPBGRA,
            WICBitmapDitherTypeNone,
            None,
            0.,
            WICBitmapPaletteTypeCustom,
        )?;
        let pic = rt.CreateBitmapFromWicBitmap(&cv, None)?;
        let brush = rt.CreateSolidColorBrush(&col(0xffffff, 1.), None)?;
        let dw: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
        let font = |size, weight| -> Result<IDWriteTextFormat> {
            let f = dw.CreateTextFormat(
                w!("Microsoft YaHei UI"),
                None,
                weight,
                DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                size,
                w!("zh-CN"),
            )?;
            f.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER)?;
            f.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER)?;
            Ok(f)
        };
        let soft = |color, x, y, rx, ry| -> Result<ID2D1RadialGradientBrush> {
            let stops = rt.CreateGradientStopCollection(
                &[
                    D2D1_GRADIENT_STOP {
                        position: 0.,
                        color: col(color, 1.),
                    },
                    D2D1_GRADIENT_STOP {
                        position: 0.52,
                        color: col(color, 0.38),
                    },
                    D2D1_GRADIENT_STOP {
                        position: 1.,
                        color: col(color, 0.),
                    },
                ],
                D2D1_GAMMA_2_2,
                D2D1_EXTEND_MODE_CLAMP,
            )?;
            rt.CreateRadialGradientBrush(
                &D2D1_RADIAL_GRADIENT_BRUSH_PROPERTIES {
                    center: point(x, y),
                    gradientOriginOffset: point(0., 0.),
                    radiusX: rx,
                    radiusY: ry,
                },
                None,
                &stops,
            )
        };
        Ok(Self {
            island: Default::default(),
            face: island::Face::new(rt)?,
            pic,
            brush,
            text: font(23., DWRITE_FONT_WEIGHT_NORMAL)?,
            title: font(27., DWRITE_FONT_WEIGHT_SEMI_BOLD)?,
            halo: soft(0xffc060, 1549., 636., 239., 221.)?,
            mist: soft(0xfff9ee, 0., 0., 75., 12.)?,
        })
    }
    unsafe fn text(&self, rt: &ID2D1RenderTarget, s: &str, b: D2D_RECT_F, rgb: u32, bold: bool) {
        self.brush.SetColor(&col(rgb, 1.));
        let wide: Vec<u16> = s.encode_utf16().collect();
        rt.DrawText(
            &wide,
            if bold { &self.title } else { &self.text },
            &b,
            &self.brush,
            D2D1_DRAW_TEXT_OPTIONS_CLIP,
            DWRITE_MEASURING_MODE_NATURAL,
        )
    }
    unsafe fn bar(&self, rt: &ID2D1RenderTarget, state: Scene) {
        self.brush.SetColor(&col(0x111f2e, 1.));
        rt.FillRectangle(&rect(0., H, W, H + BAR), &self.brush);
        self.brush.SetColor(&col(0x314453, 1.));
        rt.FillRectangle(&rect(0., H, W, H + 2.), &self.brush);
        self.text(
            rt,
            "小狸书斋",
            rect(26., H + 9., 164., H + BAR - 9.),
            0xf7f1e1,
            true,
        );
        let live = matches!(state.conditions.schedule(), Schedule::Live(_));
        self.text(
            rt,
            state.conditions.label(),
            rect(163., H + 9., 305., H + BAR - 9.),
            if live { 0x92d6ca } else { 0xecc18f },
            false,
        );
        for (i, &(left, len, name)) in BUTTONS.iter().enumerate() {
            let active = match i {
                0..=4 => i == state.period,
                5 => state.rain,
                6 => state.conditions.high_rate,
                7 => state.conditions.simulate_battery,
                8 => state.conditions.paused,
                _ => false,
            };
            let b = rect(left + 3., H + 22., left + len - 3., H + 88.);
            self.brush.SetColor(&col(
                if i == TRIAL_BUTTON {
                    0xf4d39d
                } else if active {
                    0xa4d9dc
                } else if i >= 5 {
                    0x24394a
                } else {
                    0x192c3c
                },
                1.,
            ));
            rt.FillRoundedRectangle(
                &D2D1_ROUNDED_RECT {
                    rect: b,
                    radiusX: 13.,
                    radiusY: 13.,
                },
                &self.brush,
            );
            let label = match i {
                6 if active => "切至 15 FPS",
                6 => "切至 30 FPS",
                8 if active => "继续",
                _ => name,
            };
            self.text(
                rt,
                label,
                b,
                if active || i == TRIAL_BUTTON {
                    0x102938
                } else {
                    0xe9eff3
                },
                false,
            )
        }
    }
    unsafe fn sky(&self, rt: &ID2D1RenderTarget, rain: bool, t: f32, light: [f32; 5]) {
        // Work in the reference drawing's coordinate space. Conservative inner bounds
        // leave the window trim, plant, book and character untouched.
        let night = light[3];
        if rain {
            // Stable, irregularly spaced drops. Positions are functions of scene time.
            let mut seed = 0x40513u32;
            let mut random = || {
                seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                (seed >> 8) as f32 / 16777216.
            };
            for _ in 0..240 {
                let depth = random();
                let y = (random() * 508. + t * (152. + depth * 115.)).rem_euclid(508.);
                let x = 394. + random() * 565. - 0.155 * y;
                let r = ((x - 652.) / 272.).powi(2) + ((y - 251.) / 239.).powi(2);
                if r > 0.93 || (y > 219. && x < 521.) || (y > 231. && x > 722.) || y > 420. {
                    continue;
                }
                let edge = if x < 521. {
                    (219. - y).clamp(0., 30.) / 30.
                } else if x > 722. {
                    (231. - y).clamp(0., 30.) / 30.
                } else {
                    1.
                };
                let a = ((0.93 - r) * 7.).min(1.)
                    * ((420. - y) / 54.).min(1.)
                    * (0.16 + 0.29 * depth)
                    * edge;
                let length = 6. + depth * 9.;
                self.brush.SetColor(&col(0xe2f3ff, a));
                rt.DrawLine(
                    point(x, y),
                    point(x - 0.155 * length, y + length),
                    &self.brush,
                    0.85 + 0.58 * depth,
                    None,
                );
            }
        } else {
            for i in 0..5 {
                let p = (t * 0.023 + i as f32 * 0.2).fract();
                let center = point(
                    474. + 335. * p,
                    193. + (i % 3) as f32 * 23. + (p * 6.).sin() * 3.,
                );
                self.mist.SetCenter(center);
                self.mist
                    .SetOpacity((p * std::f32::consts::PI).sin() * 0.44 * (1. - night));
                rt.FillEllipse(
                    &D2D1_ELLIPSE {
                        point: center,
                        radiusX: 75.,
                        radiusY: 12.,
                    },
                    &self.mist,
                );
            }
            if night > 0.32 {
                for i in 0..37 {
                    let x = 508. + (i as f32 * 87.27) % 309.;
                    let y = 29. + (i as f32 * 51.61) % 91.;
                    if ((x - 652.) / 250.).powi(2) + ((y - 251.) / 228.).powi(2) > 0.95
                        || x < 573. && y < 88.
                    {
                        continue;
                    }
                    let z = if i % 5 == 0 { 1.85 } else { 1.12 };
                    self.brush.SetColor(&col(0xfff6d6, (night - 0.32) * 2.65));
                    rt.FillEllipse(
                        &D2D1_ELLIPSE {
                            point: point(x, y),
                            radiusX: z,
                            radiusY: z,
                        },
                        &self.brush,
                    )
                }
            }
        }
    }
    unsafe fn steam(&self, rt: &ID2D1RenderTarget, t: f32) {
        for i in 0..3 {
            for j in 0..23 {
                let f = ((t * 0.18 + i as f32 / 3.) + j as f32 * 0.010).fract();
                let p = point(
                    345. + (f * 10. + i as f32 * 2.7 + t * 0.52).sin() * (3. + f * 11.),
                    649. - f * 105.,
                );
                self.mist.SetCenter(p);
                self.mist.SetRadiusX(5. + 8. * f);
                self.mist.SetRadiusY(5. + 5. * f);
                self.mist
                    .SetOpacity((f * std::f32::consts::PI).sin() * 0.055);
                rt.FillEllipse(
                    &D2D1_ELLIPSE {
                        point: p,
                        radiusX: 5. + 8. * f,
                        radiusY: 5. + 5. * f,
                    },
                    &self.mist,
                )
            }
        }
        self.mist.SetRadiusX(75.);
        self.mist.SetRadiusY(12.);
    }
    pub unsafe fn paint(
        &self,
        rt: &ID2D1RenderTarget,
        state: Scene,
        t: f32,
        minutes: f32,
        all: bool,
    ) -> Result<()> {
        let sz = rt.GetPixelSize();
        let (s, x, y) = fit(sz.width, sz.height, state.desktop);
        let overlay = if state.desktop {
            None
        } else {
            Some(self.island.image(&self.face, rt, state.island)?)
        };
        rt.BeginDraw();
        rt.SetTransform(&Matrix3x2 {
            M11: s,
            M22: s,
            M31: x,
            M32: y,
            ..Default::default()
        });
        if all {
            rt.Clear(Some(&col(0x0e1925, 1.)))
        }
        let light = state.light(minutes);
        let clips = [
            rect(0., 0., W, H),
            rect(366., 6., 935., 452.),
            rect(306., 526., 387., 658.),
        ];
        for (index, clip) in clips.iter().enumerate() {
            // Rebuild the moving tiles with identical clip origins on both the
            // initial paint and later frames. This keeps scaled sampling stable.
            if !all && index == 0 {
                continue;
            }
            rt.PushAxisAlignedClip(clip, D2D1_ANTIALIAS_MODE_ALIASED);
            rt.DrawBitmap(
                &self.pic,
                Some(&clips[0]),
                1.,
                D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
                None,
            );
            self.brush.SetColor(&D2D1_COLOR_F {
                r: light[0],
                g: light[1],
                b: light[2],
                a: light[3],
            });
            rt.FillRectangle(&clips[0], &self.brush);
            if state.rain {
                self.brush.SetColor(&col(0x294e73, 0.22));
                rt.FillRectangle(&clips[0], &self.brush);
            }
            if index == 0 {
                self.halo.SetOpacity(light[4] * 0.72);
                rt.FillEllipse(
                    &D2D1_ELLIPSE {
                        point: point(1549., 636.),
                        radiusX: 239.,
                        radiusY: 221.,
                    },
                    &self.halo,
                );
            }
            if index == 1 {
                self.sky(rt, state.rain, t, light)
            }
            if index == 2 {
                self.steam(rt, t)
            }
            rt.PopAxisAlignedClip();
        }
        if all && !state.desktop {
            self.bar(rt, state)
        }
        if let Some((image, dst)) = overlay {
            if !all {
                rt.PushAxisAlignedClip(&clips[1], D2D1_ANTIALIAS_MODE_ALIASED);
            }
            rt.SetTransform(&Matrix3x2 {
                M11: 1.,
                M22: 1.,
                ..Default::default()
            });
            rt.DrawBitmap(
                &image,
                Some(&dst),
                1.,
                D2D1_BITMAP_INTERPOLATION_MODE_NEAREST_NEIGHBOR,
                None,
            );
            if !all {
                rt.PopAxisAlignedClip();
            }
        }
        rt.EndDraw(None, None)
    }
}

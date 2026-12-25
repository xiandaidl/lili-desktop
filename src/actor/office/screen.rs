//! Content only. The illustration owns the bezel and the screen surface.
use windows::{
    core::{w, Result},
    Foundation::Numerics::Matrix3x2,
    Win32::Graphics::{
        Direct2D::{Common::*, *},
        DirectWrite::*,
    },
};

const INK: u32 = 0x103549;
const CREAM: u32 = 0xfffbef;
const TEAL: u32 = 0x8ef3dc;
const ORANGE: u32 = 0xffa335;
// In the bezel's local coordinate system. Only the bezel leaves the canvas.
const ORIGIN: (f32, f32) = (1050., 103.);
const SIZE: (f32, f32) = (620., 580.);
const CONTENT: (f32, f32) = (48., 160.);
const SCALE: f32 = 0.95;

fn rotation() -> Matrix3x2 {
    let (sin, cos) = (-9_f32).to_radians().sin_cos();
    Matrix3x2 {
        M11: cos,
        M12: sin,
        M21: -sin,
        M22: cos,
        M31: ORIGIN.0,
        M32: ORIGIN.1,
    }
}
fn local(x: f32, y: f32) -> (f32, f32) {
    let r = rotation();
    let (dx, dy) = (x - r.M31, y - r.M32);
    (dx * r.M11 + dy * r.M12, dx * r.M21 + dy * r.M22)
}
pub(super) fn hit(x: f32, y: f32) -> bool {
    let (u, v) = local(x, y);
    (0. ..=SIZE.0).contains(&u) && (0. ..=SIZE.1).contains(&v)
}
fn content() -> Matrix3x2 {
    Matrix3x2 {
        M11: SCALE,
        M22: SCALE,
        M31: CONTENT.0,
        M32: CONTENT.1,
        ..Default::default()
    } * rotation()
}
#[inline]
pub(super) fn in_content(x: f32, y: f32) -> bool {
    let (u, v) = local(x, y);
    // Allow one artwork pixel for antialiasing at the boundary.
    (CONTENT.0 - 1. ..=CONTENT.0 + 340. * SCALE + 1.).contains(&u)
        && (CONTENT.1 - 1. ..=CONTENT.1 + 400. * SCALE + 1.).contains(&v)
}

fn color(rgb: u32) -> D2D1_COLOR_F {
    D2D1_COLOR_F {
        r: (rgb >> 16) as f32 / 255.,
        g: ((rgb >> 8) & 255) as f32 / 255.,
        b: (rgb & 255) as f32 / 255.,
        a: 1.,
    }
}

#[derive(PartialEq)]
struct Summary {
    count: String,
    titles: Vec<String>,
    message: Option<&'static str>,
}
impl Summary {
    fn from_data(data: Option<&(usize, Vec<String>)>) -> Self {
        let Some((n, items)) = data else {
            return Self {
                count: "—".into(),
                titles: vec![],
                message: Some("未完成数量未知"),
            };
        };
        let titles: Vec<_> = items
            .iter()
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
            .take((*n).min(3))
            .map(|s| s.split_whitespace().collect::<Vec<_>>().join(" "))
            .collect();
        let message = if *n == 0 {
            Some("全部完成啦！")
        } else if titles.is_empty() {
            Some("暂未获取任务标题")
        } else {
            None
        };
        Self {
            count: n.to_string(),
            titles,
            message,
        }
    }
}

pub(crate) struct Screen {
    brand: IDWriteTextFormat,
    label: IDWriteTextFormat,
    number: IDWriteTextFormat,
    compact: IDWriteTextFormat,
    title: IDWriteTextFormat,
    status: IDWriteTextFormat,
}

impl Screen {
    pub(crate) unsafe fn bind() -> Result<Self> {
        let dw: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
        let font = |size, alignment| -> Result<IDWriteTextFormat> {
            let f = dw.CreateTextFormat(
                w!("Microsoft YaHei UI"),
                None,
                DWRITE_FONT_WEIGHT_BOLD,
                DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                size,
                w!("zh-CN"),
            )?;
            f.SetTextAlignment(alignment)?;
            f.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER)?;
            f.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP)?;
            Ok(f)
        };
        let title = font(23., DWRITE_TEXT_ALIGNMENT_LEADING)?;
        let sign = dw.CreateEllipsisTrimmingSign(&title)?;
        title.SetTrimming(
            &DWRITE_TRIMMING {
                granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER,
                ..Default::default()
            },
            &sign,
        )?;
        Ok(Self {
            brand: font(21., DWRITE_TEXT_ALIGNMENT_LEADING)?,
            label: font(27., DWRITE_TEXT_ALIGNMENT_LEADING)?,
            number: font(39., DWRITE_TEXT_ALIGNMENT_CENTER)?,
            compact: font(23., DWRITE_TEXT_ALIGNMENT_CENTER)?,
            title,
            status: font(24., DWRITE_TEXT_ALIGNMENT_CENTER)?,
        })
    }

    pub(super) unsafe fn paint(
        &self,
        rt: &ID2D1RenderTarget,
        brush: &ID2D1SolidColorBrush,
        data: Option<&(usize, Vec<String>)>,
    ) {
        let summary = Summary::from_data(data);
        let unknown = data.is_none();
        let mut original = Matrix3x2::default();
        rt.GetTransform(&mut original);
        let saved = brush.GetColor();
        let aa = rt.GetTextAntialiasMode();
        rt.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
        let base = content() * original;
        let row = |y: f32| Matrix3x2::translation(0., y) * base;
        let at = |y| rt.SetTransform(&row(y));
        let fill = |left, top, right, bottom, r, rgb| {
            brush.SetColor(&color(rgb));
            rt.FillRoundedRectangle(
                &D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F {
                        left,
                        top,
                        right,
                        bottom,
                    },
                    radiusX: r,
                    radiusY: r,
                },
                brush,
            );
        };
        let write = |s: &str, font: &IDWriteTextFormat, left, top, right, bottom, rgb| {
            brush.SetColor(&color(rgb));
            rt.DrawText(
                &s.encode_utf16().collect::<Vec<_>>(),
                font,
                &D2D_RECT_F {
                    left,
                    top,
                    right,
                    bottom,
                },
                brush,
                D2D1_DRAW_TEXT_OPTIONS_CLIP | D2D1_DRAW_TEXT_OPTIONS_NO_SNAP,
                DWRITE_MEASURING_MODE_NATURAL,
            );
        };
        at(74.);
        fill(0., -55., 340., 55., 18., INK);
        write("Google Tasks", &self.brand, 36., -40., 201., -6., 0x8deddf);
        write("未完成", &self.label, 36., -6., 190., 36., CREAM);
        fill(
            198.,
            -31.,
            305.,
            31.,
            16.,
            if unknown { 0xb7d5db } else { ORANGE },
        );
        // Preserve every digit even when the total exceeds the badge's normal width.
        let digits = summary.count.chars().count();
        let stretch = (6.5 / digits as f32).min(1.);
        let centre = 251.5;
        rt.SetTransform(
            &(Matrix3x2 {
                M11: stretch,
                M22: stretch,
                M31: centre,
                ..Matrix3x2::identity()
            } * row(74.)),
        );
        let half = 50. / stretch;
        write(
            &summary.count,
            if digits <= 3 {
                &self.number
            } else {
                &self.compact
            },
            -half,
            -31.,
            half,
            31.,
            INK,
        );

        if let Some(message) = summary.message {
            at(243.);
            fill(0., -62., 340., 62., 18., 0x095661);
            if summary.count == "0" {
                brush.SetColor(&color(TEAL));
                let point = |x, y| D2D_POINT_2F { x, y };
                rt.DrawLine(point(150., -22.), point(165., -8.), brush, 8., None);
                rt.DrawLine(point(160., -8.), point(190., -38.), brush, 8., None);
            } else {
                for x in [147., 170., 193.] {
                    fill(x - 6., -30., x + 6., -18., 6., TEAL);
                }
            }
            write(message, &self.status, 33., 1., 307., 49., CREAM);
        } else {
            for (i, title) in summary.titles.iter().enumerate() {
                at(176. + i as f32 * 84.);
                if i > 0 {
                    fill(4., -43., 336., -41., 1., 0x55aca9);
                }
                brush.SetColor(&color(TEAL));
                rt.DrawEllipse(
                    &D2D1_ELLIPSE {
                        point: D2D_POINT_2F { x: 20., y: -1. },
                        radiusX: 10.,
                        radiusY: 10.,
                    },
                    brush,
                    3.,
                    None,
                );
                write(title, &self.title, 46., -28., 339., 26., CREAM);
            }
        }
        rt.SetTransform(&original);
        rt.SetTextAntialiasMode(aa);
        brush.SetColor(&saved);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn totals_do_not_come_from_the_preview() {
        assert_eq!(Summary::from_data(None).count, "—");
        let zero = Summary::from_data(Some(&(0, vec!["old".into()])));
        assert_eq!(zero.count, "0");
        assert!(zero.titles.is_empty());
        let partial = Summary::from_data(Some(&(37, vec![])));
        assert_eq!(partial.count, "37");
        assert!(partial.message.is_some());
        let rows = Summary::from_data(Some(&(
            9,
            vec![
                " ".into(),
                "甲\r\n乙".into(),
                "二".into(),
                "三".into(),
                "四".into(),
            ],
        )));
        assert_eq!(rows.titles, ["甲 乙", "二", "三"]);
        assert_eq!(rows.count, "9");
    }
    #[test]
    fn rectangular_screen_and_visible_content() {
        let r = rotation();
        let project = |m: Matrix3x2, x: f32, y: f32| {
            (x * m.M11 + y * m.M21 + m.M31, x * m.M12 + y * m.M22 + m.M32)
        };
        let (x, y) = project(r, 0., 580.);
        assert!((x - 1141.).abs() < 1. && (y - 676.).abs() < 1.);
        assert!(project(r, 620., 0.).0 > 1536.);
        let c = content();
        assert!((c.M11.hypot(c.M12) - SCALE).abs() < 1e-5);
        assert_eq!(c.M11, c.M22);
        assert_eq!(c.M12, -c.M21);
        for (u, v) in [(0., 0.), (340., 0.), (340., 400.), (0., 400.)] {
            let (x, y) = project(c, u, v);
            assert!(x < 1536. && y < 680. && hit(x, y) && in_content(x, y));
            let (a, b) = local(x, y);
            assert!((a - CONTENT.0 - u * SCALE).abs() < 0.001);
            assert!((b - CONTENT.1 - v * SCALE).abs() < 0.001);
        }
        assert!(!in_content(1190., 237.));
    }
}

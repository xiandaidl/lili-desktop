//! Foreground sticker for the tablet. The pending dot is painted by the caller.
use std::cell::OnceCell;
use windows::{
    core::{w, Result},
    Foundation::Numerics::Matrix3x2,
    Win32::{
        Foundation::BOOL,
        Graphics::{
            Direct2D::{Common::*, *},
            DirectWrite::*,
        },
    },
};

const INK: u32 = 0x09080b;
const PAPER: u32 = 0xfffdf9;

fn point(x: f32, y: f32) -> D2D_POINT_2F {
    D2D_POINT_2F { x, y }
}

fn color(rgb: u32) -> D2D1_COLOR_F {
    D2D1_COLOR_F {
        r: (rgb >> 16) as f32 / 255.,
        g: ((rgb >> 8) & 255) as f32 / 255.,
        b: (rgb & 255) as f32 / 255.,
        a: 1.,
    }
}

// Cache only device-independent typography. The screen and WIC proof targets
// have different resource domains and must not share brushes.
unsafe fn title() -> Result<IDWriteTextLayout> {
    thread_local! {
        static LABEL: OnceCell<IDWriteTextLayout> = const { OnceCell::new() };
    }
    if let Some(layout) = LABEL.with(|cell| cell.get().cloned()) {
        return Ok(layout);
    }
    let dw: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
    let mut collection = None;
    let mut found = BOOL(0);
    let mut index = 0;
    if dw.GetSystemFontCollection(&mut collection, false).is_ok() {
        if let Some(fonts) = collection {
            let _ = fonts.FindFamilyName(w!("Noto Sans SC"), &mut index, &mut found);
        }
    }
    let family = if found.as_bool() {
        w!("Noto Sans SC")
    } else {
        w!("Microsoft YaHei UI")
    };
    let format = dw.CreateTextFormat(
        family,
        None,
        DWRITE_FONT_WEIGHT_BLACK,
        DWRITE_FONT_STYLE_NORMAL,
        DWRITE_FONT_STRETCH_NORMAL,
        52.,
        w!("zh-CN"),
    )?;
    format.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER)?;
    format.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER)?;
    format.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP)?;
    let text: Vec<_> = "小狸工作台".encode_utf16().collect();
    let layout = dw.CreateTextLayout(&text, &format, 266., 78.)?;
    LABEL.with(|cell| {
        let _ = cell.set(layout.clone());
    });
    Ok(layout)
}

unsafe fn shape(factory: &ID2D1Factory, points: &[D2D_POINT_2F]) -> Result<ID2D1PathGeometry> {
    let path = factory.CreatePathGeometry()?;
    let sink = path.Open()?;
    sink.BeginFigure(points[0], D2D1_FIGURE_BEGIN_FILLED);
    sink.AddLines(&points[1..]);
    sink.EndFigure(D2D1_FIGURE_END_CLOSED);
    sink.Close()?;
    Ok(path)
}

// These two small paths overlap the typing patch. Retain them with the
// canvas so a strike needs no new brushes, paths or text layout.
pub(super) struct Tip {
    flare: ID2D1PathGeometry,
    paper: ID2D1PathGeometry,
}
impl Tip {
    pub(super) unsafe fn bind(rt: &ID2D1RenderTarget) -> Result<Self> {
        let factory = rt.GetFactory()?;
        let flare = shape(
            &factory,
            &[
                point(315., -25.),
                point(347., -60.),
                point(358., -65.),
                point(375., -52.),
                point(376., -43.),
                point(385., -40.),
                point(392., -25.),
                point(388., -12.),
                point(355., 2.),
            ],
        )?;
        let flare_paper = shape(
            &factory,
            &[
                point(319., -24.),
                point(349., -57.),
                point(358., -61.),
                point(371., -50.),
                point(370., -40.),
                point(382., -36.),
                point(388., -25.),
                point(385., -16.),
                point(350., -3.),
            ],
        )?;
        Ok(Self {
            flare,
            paper: flare_paper,
        })
    }
    pub(super) unsafe fn restore(&self, rt: &ID2D1RenderTarget, brush: &ID2D1SolidColorBrush) {
        let saved = brush.GetColor();
        let base = transform(rt);
        brush.SetColor(&color(INK));
        rt.FillGeometry(&self.flare, brush, None);
        brush.SetColor(&color(PAPER));
        rt.FillGeometry(&self.paper, brush, None);
        rt.SetTransform(&base);
        brush.SetColor(&saved);
    }
}

unsafe fn transform(rt: &ID2D1RenderTarget) -> Matrix3x2 {
    let mut base = Matrix3x2::default();
    rt.GetTransform(&mut base);
    let (s, c) = 4.8_f32.to_radians().sin_cos();
    rt.SetTransform(&Matrix3x2 {
        M11: c * base.M11 + s * base.M21,
        M12: c * base.M12 + s * base.M22,
        M21: c * base.M21 - s * base.M11,
        M22: c * base.M22 - s * base.M12,
        M31: 220. * base.M11 + 743. * base.M21 + base.M31,
        M32: 220. * base.M12 + 743. * base.M22 + base.M32,
    });
    base
}

pub(super) unsafe fn paint(rt: &ID2D1RenderTarget, tip: &Tip) -> Result<()> {
    // Resolve all fallible resources before changing the caller's transform.
    let layout = title()?;
    let brush = rt.CreateSolidColorBrush(&color(INK), None)?;
    let factory = rt.GetFactory()?;
    let tail = shape(
        &factory,
        &[point(-45., 54.), point(-17., 100.), point(24., 57.)],
    )?;
    let fold = shape(
        &factory,
        &[point(-38., 49.), point(-16., 87.), point(17., 52.)],
    )?;
    let upper = shape(
        &factory,
        &[
            point(332., -25.),
            point(355., -55.),
            point(365., -48.),
            point(338., -20.),
        ],
    )?;
    let lower = shape(
        &factory,
        &[
            point(346., -18.),
            point(377., -33.),
            point(381., -22.),
            point(349., -12.),
        ],
    )?;
    let stops = rt.CreateGradientStopCollection(
        &[
            D2D1_GRADIENT_STOP {
                position: 0.,
                color: color(0xffb331),
            },
            D2D1_GRADIENT_STOP {
                position: 0.52,
                color: color(0xff7909),
            },
            D2D1_GRADIENT_STOP {
                position: 1.,
                color: color(0xf45105),
            },
        ],
        D2D1_GAMMA_2_2,
        D2D1_EXTEND_MODE_CLAMP,
    )?;
    let orange = rt.CreateLinearGradientBrush(
        &D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES {
            startPoint: point(-29., -50.),
            endPoint: point(27., 51.),
        },
        None,
        &stops,
    )?;

    let base = transform(rt);
    let rounded = |left, top, right, bottom, r, rgb| {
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
            &brush,
        );
    };
    let disk = |y, r| D2D1_ELLIPSE {
        point: point(0., y),
        radiusX: r,
        radiusY: r,
    };
    let circle = |y, r, rgb| {
        brush.SetColor(&color(rgb));
        rt.FillEllipse(&disk(y, r), &brush);
    };
    let polygon = |path: &ID2D1PathGeometry, rgb| {
        brush.SetColor(&color(rgb));
        rt.FillGeometry(path, &brush, None);
    };

    // Overlap the original tablet cut-out, including its lower ink shadow.
    rounded(-17., -38., 370., 68., 49., INK);
    circle(2., 73.5, INK);
    polygon(&tail, INK);
    polygon(&tip.flare, INK);
    rounded(-12., -31., 365., 61., 44., 0xf45b04);
    rounded(-12., -32., 362., 56., 42., 0xff9820);
    rounded(-12., -34., 357., 48., 40., PAPER);
    polygon(&tip.paper, PAPER);
    polygon(&fold, PAPER);
    circle(0., 67., PAPER);
    circle(-1., 56., INK);
    rt.FillEllipse(&disk(-1., 50.), &orange);

    // Four white work panes echo the dashboard, without an approval symbol.
    for (l, t, r, b) in [
        (-28., -28., -3., 3.),
        (3., -28., 28., -9.),
        (-28., 9., -3., 26.),
        (3., -3., 28., 26.),
    ] {
        rounded(l, t, r, b, 4., 0xffffff);
    }
    for ray in [&upper, &lower] {
        brush.SetColor(&color(INK));
        rt.DrawGeometry(ray, &brush, 3., None);
        polygon(ray, 0xff7900);
    }
    // In badge coordinates the white rim of the existing dot starts at x=332.
    brush.SetColor(&color(INK));
    rt.DrawTextLayout(
        point(60., -32.),
        &layout,
        &brush,
        D2D1_DRAW_TEXT_OPTIONS_NONE,
    );
    rt.SetTransform(&base);
    Ok(())
}

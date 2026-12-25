//! Static journal ornaments on the tablet glass, below the orange header.
use windows::{
    core::Result,
    Win32::Graphics::Direct2D::{Common::*, *},
};

// Top seam (77,821)..(918,967). The two side rails recede at different
// slopes (-0.438 and -0.166 px/px); project every contour, including curves.
fn page(u: f32, v: f32) -> D2D_POINT_2F {
    let scale = 1. / (1. - 0.000313 * v);
    D2D_POINT_2F {
        x: 77. + (u - 0.438 * v) * scale,
        y: 821. + (146. / 841. * u + v) * scale,
    }
}

pub(super) unsafe fn paint(rt: &ID2D1RenderTarget, brush: &ID2D1SolidColorBrush) -> Result<()> {
    let factory = rt.GetFactory()?;
    let fill = |rgb: u32, points: &[(f32, f32)]| -> Result<()> {
        let path = factory.CreatePathGeometry()?;
        let sink = path.Open()?;
        sink.BeginFigure(page(points[0].0, points[0].1), D2D1_FIGURE_BEGIN_FILLED);
        for &(u, v) in &points[1..] {
            sink.AddLine(page(u, v));
        }
        sink.EndFigure(D2D1_FIGURE_END_CLOSED);
        sink.Close()?;
        brush.SetColor(&D2D1_COLOR_F {
            r: (rgb >> 16) as f32 / 255.,
            g: ((rgb >> 8) & 255) as f32 / 255.,
            b: (rgb & 255) as f32 / 255.,
            a: 1.,
        });
        rt.FillGeometry(&path, brush, None);
        Ok(())
    };
    let rounded = |rgb, x: f32, y: f32, w: f32, h: f32, r: f32| {
        let contour: [_; 36] = std::array::from_fn(|i| {
            let (dx, dy) = match i / 9 {
                0 => (w - r, h - r),
                1 => (r, h - r),
                2 => (r, r),
                _ => (w - r, r),
            };
            let (s, c) = ((i - i / 9) as f32 * std::f32::consts::TAU / 32.).sin_cos();
            (x + dx + r * c, y + dy + r * s)
        });
        fill(rgb, &contour)
    };
    let previous = brush.GetColor();
    rt.PushAxisAlignedClip(
        &D2D_RECT_F {
            left: 0.,
            top: 821.,
            right: 918.,
            bottom: 1024.,
        },
        D2D1_ANTIALIAS_MODE_ALIASED,
    );
    let result = (|| -> Result<()> {
        // A fabric bookmark with a cut tail and a little cream paw print.
        for (dy, ink) in [(4., 0xf1d9bf), (0., 0xff912d)] {
            fill(
                ink,
                &[
                    (28., 1.),
                    (83., 1.),
                    (83., 83. + dy),
                    (55., 68. + dy),
                    (28., 83. + dy),
                ],
            )?;
        }
        fill(0xf57818, &[(28., 1.), (83., 1.), (83., 9.), (28., 9.)])?;
        for (x, y) in [(39., 34.), (49., 26.), (61., 26.), (71., 34.)] {
            rounded(0xfff9e8, x - 4., y - 5., 8., 10., 4.)?;
        }
        for (x, y) in [(49., 47.), (61., 47.), (55., 41.)] {
            rounded(0xfff9e8, x - 8., y - 8., 16., 16., 8.)?;
        }

        // Abstract marks only. No labels, counts or task state.
        rounded(0xcde4dc, 115., 28., 51., 49., 12.)?;
        rounded(0x198785, 115., 24., 51., 49., 12.)?;
        fill(
            0xfffdf4,
            &[
                (123., 49.),
                (129., 43.),
                (138., 52.),
                (154., 34.),
                (161., 40.),
                (138., 64.),
            ],
        )?;
        rounded(0x76a9a7, 186., 29., 230., 13., 6.5)?;
        rounded(0xe0d6c6, 186., 54., 156., 10., 5.)?;
        rounded(0xf4c592, 352., 54., 39., 10., 5.)?;
        rounded(0xb5cfca, 115., 102., 51., 49., 12.)?;
        rounded(0xfff9ed, 120., 107., 41., 39., 8.)?;
        rounded(0xb5cfca, 186., 110., 174., 12., 6.)?;
        rounded(0xe0d6c6, 186., 134., 116., 9., 4.5)?;

        // A small sunrise vignette echoes the notebook cover on the desk.
        rounded(0xffbd66, 659., 13., 42., 42., 21.)?;
        fill(
            0xc4dfd8,
            &[
                (488., 75.),
                (551., 34.),
                (604., 58.),
                (648., 34.),
                (685., 49.),
                (721., 27.),
                (791., 75.),
            ],
        )?;
        fill(
            0x68aaa6,
            &[
                (480., 77.),
                (553., 52.),
                (573., 56.),
                (620., 17.),
                (687., 66.),
                (722., 49.),
                (790., 77.),
            ],
        )?;
        fill(
            0xfffcf0,
            &[
                (588., 46.),
                (620., 20.),
                (650., 42.),
                (624., 32.),
                (617., 40.),
                (612., 34.),
            ],
        )?;
        fill(
            0x338585,
            &[
                (509., 77.),
                (583., 63.),
                (628., 71.),
                (693., 53.),
                (762., 77.),
            ],
        )?;
        Ok(())
    })();
    rt.PopAxisAlignedClip();
    brush.SetColor(&previous);
    result
}

//! Native task display. The title and live UI are separate foreground layers.
use windows::{
    Foundation::Numerics::Matrix3x2,
    Win32::Graphics::Direct2D::{Common::*, *},
};

fn color(rgb: u32, a: f32) -> D2D1_COLOR_F {
    D2D1_COLOR_F {
        r: (rgb >> 16) as f32 / 255.,
        g: ((rgb >> 8) & 255) as f32 / 255.,
        b: (rgb & 255) as f32 / 255.,
        a,
    }
}

fn pt(x: f32, y: f32) -> D2D_POINT_2F {
    D2D_POINT_2F { x, y }
}

unsafe fn gradient(
    rt: &ID2D1RenderTarget,
    start: D2D_POINT_2F,
    end: D2D_POINT_2F,
    colors: [u32; 3],
) -> windows::core::Result<ID2D1LinearGradientBrush> {
    let stops = [0, 1, 2].map(|i| D2D1_GRADIENT_STOP {
        position: i as f32 * 0.5,
        color: color(colors[i], 1.),
    });
    let stops = rt.CreateGradientStopCollection(&stops, D2D1_GAMMA_2_2, D2D1_EXTEND_MODE_CLAMP)?;
    rt.CreateLinearGradientBrush(
        &D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES {
            startPoint: start,
            endPoint: end,
        },
        None,
        &stops,
    )
}

pub(super) unsafe fn paint(
    rt: &ID2D1RenderTarget,
    brush: &ID2D1SolidColorBrush,
    light_room: impl FnOnce(),
) {
    let mut canvas = Matrix3x2::default();
    rt.GetTransform(&mut canvas);
    let previous = brush.GetColor();
    let line = |x, y, u, v, width, rgb, a| {
        brush.SetColor(&color(rgb, a));
        rt.DrawLine(pt(x, y), pt(u, v), brush, width, None);
    };
    let polygon = |points: &[D2D_POINT_2F], rgb| -> windows::core::Result<()> {
        let path = rt.GetFactory()?.CreatePathGeometry()?;
        let sink = path.Open()?;
        sink.BeginFigure(points[0], D2D1_FIGURE_BEGIN_FILLED);
        sink.AddLines(&points[1..]);
        sink.EndFigure(D2D1_FIGURE_END_CLOSED);
        sink.Close()?;
        brush.SetColor(&color(rgb, 1.));
        rt.FillGeometry(&path, brush, None);
        Ok(())
    };

    // Work in the original illustration's coordinates behind the tilted panel.
    // Continue the ceiling mullion over the old orange tip at the top crop.
    rt.PushAxisAlignedClip(
        &D2D_RECT_F {
            left: 0.,
            top: 0.,
            right: 1536.,
            bottom: 1024.,
        },
        D2D1_ANTIALIAS_MODE_ALIASED,
    );
    let ceiling = D2D_RECT_F {
        left: 1380.,
        top: 0.,
        right: 1537.,
        bottom: 66.,
    };
    if let Ok(sky) = gradient(
        rt,
        pt(1380., 0.),
        pt(1536., 55.),
        [0x7185a1, 0x9fb2ca, 0x788ca8],
    ) {
        rt.FillRectangle(&ceiling, &sky);
    } else {
        brush.SetColor(&color(0x8298b4, 1.));
        rt.FillRectangle(&ceiling, brush);
    }
    line(1386., -4., 1380., 60., 17., 0x34455e, 0.95);
    line(1394., -4., 1388., 60., 3., 0xc2d4e5, 0.6);
    // The ceiling repair belongs to the room. The display stays self-lit.
    light_room();

    // Keep the foot above the notebook rather than tracing its lettering.
    // At x=1442 the old frame ends at y=720 and the white sticker starts
    // at y=725. Leave a gap for the filtered edge of the foreground art.
    let _ = polygon(
        &[
            pt(1160., 590.),
            pt(1538., 515.),
            pt(1538., 747.),
            pt(1442., 722.),
            pt(1320., 693.),
            pt(1290., 691.),
            pt(1236., 693.),
            pt(1218., 697.),
            pt(1203., 702.),
            pt(1150., 685.),
            pt(1146., 680.),
        ],
        0x131c2a,
    );
    let _ = polygon(
        &[
            pt(1166., 610.),
            pt(1538., 533.),
            pt(1538., 735.),
            pt(1442., 710.),
            pt(1320., 681.),
            pt(1290., 679.),
            pt(1200., 686.),
            pt(1153., 676.),
        ],
        0x39465b,
    );
    line(1160., 677., 1200., 685.5, 1.6, 0xaec5d4, 0.7);
    line(1320., 680., 1442., 709., 1.8, 0x657991, 0.8);
    line(1442., 709., 1538., 734., 1.8, 0x657991, 0.8);

    // Local to canvas, then canvas to target. No perspective or shear.
    let (s, c) = (-9_f32).to_radians().sin_cos();
    rt.SetTransform(&Matrix3x2 {
        M11: c * canvas.M11 + s * canvas.M21,
        M12: c * canvas.M12 + s * canvas.M22,
        M21: c * canvas.M21 - s * canvas.M11,
        M22: c * canvas.M22 - s * canvas.M12,
        M31: 1050. * canvas.M11 + 103. * canvas.M21 + canvas.M31,
        M32: 1050. * canvas.M12 + 103. * canvas.M22 + canvas.M32,
    });
    let panel = |inset: f32, dx: f32, dy: f32, radius| D2D1_ROUNDED_RECT {
        rect: D2D_RECT_F {
            left: dx + inset,
            top: dy + inset,
            right: dx + 620. - inset,
            bottom: dy + 580. - inset,
        },
        radiusX: radius,
        radiusY: radius,
    };
    let fill = |shape: D2D1_ROUNDED_RECT, rgb| {
        brush.SetColor(&color(rgb, 1.));
        rt.FillRoundedRectangle(&shape, brush);
    };
    let rim = |inset, radius, rgb, width, alpha| {
        brush.SetColor(&color(rgb, alpha));
        rt.DrawRoundedRectangle(&panel(inset, 0., 0., radius), brush, width, None);
    };
    // The slim rear casing also masks the old left edge near the corner.
    fill(panel(0., -8., 7., 21.), 0x10131b);
    fill(panel(2.5, -8., 7., 19.), 0x394155);
    fill(panel(0., 0., 0., 19.), 0x150e0a);
    let face = panel(3., 0., 0., 16.);
    if let Ok(enamel) = gradient(
        rt,
        pt(0., 0.),
        pt(92., 580.),
        [0xffa329, 0xff7005, 0xff8a0c],
    ) {
        rt.FillRoundedRectangle(&face, &enamel);
    } else {
        fill(face, 0xff8108);
    }
    rim(4., 15., 0xffdc83, 2., 0.95);
    line(19., 5., 596., 5., 2.5, 0xfffbed, 1.);
    line(5., 19., 5., 553., 1.6, 0xffedb0, 0.95);
    line(15., 575., 605., 575., 3., 0xb43b07, 0.85);
    for (y, sign) in [(0., 1.), (580., -1.)] {
        line(7., y + sign * 7., 30., y + sign * 30., 2., 0x913105, 0.85);
        line(10., y + sign * 7., 30., y + sign * 27., 1.6, 0xffefbe, 1.);
    }
    rim(24., 10., 0xffedb8, 3., 1.);
    fill(panel(24., 0., 0., 10.), 0x51260e);
    fill(panel(26., 0., 0., 9.), 0x092432);
    let glass = panel(29., 0., 0., 7.);
    if let Ok(teal) = gradient(
        rt,
        pt(25., 20.),
        pt(370., 575.),
        [0x086b75, 0x097f85, 0x036973],
    ) {
        rt.FillRoundedRectangle(&glass, &teal);
    } else {
        fill(glass, 0x077880);
    }
    rim(32., 5., 0xb7fff4, 1.7, 0.76);
    // Short highlights stay clear of the centre and the foreground title.
    for (x, y, length, width) in [(42., 153., 104., 8.), (319., 540., 123., 12.)] {
        line(x, y, x + length, y - length, width, 0xd2fffa, 0.14);
        line(
            x + 14.,
            y,
            x + length + 14.,
            y - length,
            2.5,
            0xd2fffa,
            0.11,
        );
    }
    rt.SetTransform(&canvas);
    rt.PopAxisAlignedClip();
    brush.SetColor(&previous);
}

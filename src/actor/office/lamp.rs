//! Articulated enamel task light. Room lighting belongs to the compositor.
use windows::{
    Foundation::Numerics::Matrix3x2,
    Win32::Graphics::Direct2D::{Common::*, *},
};

const INK: u32 = 0x211922;

// The original illustration has a smaller orange pendant behind the work
// light. Continue the defocused ceiling and wall across it once at load time.
pub(super) fn daylight(idle: &[u8]) -> super::Patch {
    let sample = |x: usize, y: f32, ch: usize| {
        let y = y.max(0.);
        let offset = (y as usize * super::W as usize + x) * 4 + ch;
        let a = idle[offset] as f32;
        a + (idle[offset + super::W as usize * 4] as f32 - a) * y.fract()
    };
    let fade = |v: f32| {
        let k = v.clamp(0., 1.);
        k * k * (3. - 2. * k)
    };
    let mix = |a: f32, b: f32, t: f32| a + (b - a) * t;
    let mut data = Vec::with_capacity(144 * 190 * 4);
    for row in 0..190 {
        let y = row as f32;
        for col in 404..548 {
            let x = col as f32;
            let cord = fade((13. - (x - 474.).abs()) / 5.);
            let shade =
                fade((1.18 - ((x - 475.) / 63.).powi(2) - ((y - 159.) / 32.).powi(2)) / 0.22);
            let socket = fade((21. - (x - 474.).abs()) / 7.) * fade((y - 101.) / 10.);
            let mask = cord.max(shade).max(socket) * fade((190. - y) / 7.);
            for ch in 0..3 {
                let source = sample(col, y, ch);
                // Follow the diagonal beam from the left until it meets the
                // horizontal rail behind the shade, then the pale wall below.
                let cord_bg = mix(sample(461, y, ch), sample(487, y, ch), (x - 461.) / 26.);
                let beam = sample(449, (y - (x - 449.) * 0.49).min(132.), ch);
                let ceiling = mix(cord_bg, beam, fade((y - 101.) / 10.));
                let rail = sample(546, y, ch);
                let junction = fade((x - 481.) / 27.) * fade((y - 121.) / 17.);
                let above = mix(ceiling, rail, junction);
                let t = ((x - 406.) / 140.).clamp(0., 1.);
                let edge = 146. + 30. * t;
                let trim = mix(
                    sample(406, y - edge + 146., ch),
                    sample(546, y - edge + 176., ch),
                    t,
                );
                let wall = sample(col.max(437), 187., ch);
                let below = mix(trim, wall, fade((y - edge - 5.) / 9.));
                let fill = mix(above, below, fade((y - edge + 7.) / 7.));
                data.push(mix(source, fill, mask).round() as u8);
            }
            data.push(255);
        }
    }
    super::Patch {
        rect: super::rect(404., 0., 548., 190.),
        data,
    }
}

fn p(x: f32, y: f32) -> D2D_POINT_2F {
    D2D_POINT_2F { x, y }
}

fn tint(day: u32, night: u32, power: f32) -> D2D1_COLOR_F {
    let channel = |shift: u32| {
        let a = ((day >> shift) & 255) as f32;
        let b = ((night >> shift) & 255) as f32;
        (a + (b - a) * power) / 255.
    };
    D2D1_COLOR_F {
        r: channel(16),
        g: channel(8),
        b: channel(0),
        a: 1.,
    }
}

unsafe fn ramp(
    rt: &ID2D1RenderTarget,
    power: f32,
    colors: &[(f32, u32, u32)],
) -> windows::core::Result<ID2D1GradientStopCollection> {
    let stops: Vec<_> = colors
        .iter()
        .map(|&(position, day, night)| D2D1_GRADIENT_STOP {
            position,
            color: tint(day, night, power),
        })
        .collect();
    rt.CreateGradientStopCollection(&stops, D2D1_GAMMA_2_2, D2D1_EXTEND_MODE_CLAMP)
}

unsafe fn curve(
    rt: &ID2D1RenderTarget,
    start: D2D_POINT_2F,
    segments: &[[D2D_POINT_2F; 3]],
    closed: bool,
) -> windows::core::Result<ID2D1PathGeometry> {
    let path = rt.GetFactory()?.CreatePathGeometry()?;
    let sink = path.Open()?;
    sink.BeginFigure(
        start,
        if closed {
            D2D1_FIGURE_BEGIN_FILLED
        } else {
            D2D1_FIGURE_BEGIN_HOLLOW
        },
    );
    for &[point1, point2, point3] in segments {
        sink.AddBezier(&D2D1_BEZIER_SEGMENT {
            point1,
            point2,
            point3,
        });
    }
    sink.EndFigure(if closed {
        D2D1_FIGURE_END_CLOSED
    } else {
        D2D1_FIGURE_END_OPEN
    });
    sink.Close()?;
    Ok(path)
}

pub(super) unsafe fn paint(rt: &ID2D1RenderTarget, brush: &ID2D1SolidColorBrush, power: f32) {
    let power = power.clamp(0., 1.);
    let mut canvas = Matrix3x2::default();
    rt.GetTransform(&mut canvas);
    let saved = brush.GetColor();
    let set = |day, night| brush.SetColor(&tint(day, night, power));
    let line = |x, y, u, v, width, day, night| {
        set(day, night);
        rt.DrawLine(p(x, y), p(u, v), brush, width, None);
    };
    let oval = |x, y, rx, ry| D2D1_ELLIPSE {
        point: p(x, y),
        radiusX: rx,
        radiusY: ry,
    };
    let fill = |x, y, rx, ry, day, night| {
        set(day, night);
        rt.FillEllipse(&oval(x, y, rx, ry), brush);
    };

    // Twin rails conceal the cord baked into the old office ceiling.
    line(464., 0., 464., 80., 13., INK, INK);
    line(464., 0., 464., 80., 9., 0x545365, 0x333444);
    line(462., 0., 462., 70., 2., 0xb6bbc4, 0x777084);
    line(473.8, 0., 473.8, 99., 6.5, INK, 0x181720);
    line(473., 0., 473., 98., 2., 0x746d6b, 0x48404a);
    for y in [12., 54.] {
        line(455., y, 479., y, 9., INK, INK);
        line(457., y, 477., y, 5., 0xc57435, 0x96532b);
        line(458., y - 1., 469., y - 1., 1.5, 0xffdfa4, 0xedaa62);
    }
    line(464., 76., 428., 78., 17., INK, INK);
    line(464., 76., 428., 78., 12., 0x555465, 0x373443);
    line(461., 72., 429., 74., 2., 0xb9bfcd, 0x7b7482);
    for (r, day, night) in [
        (14., INK, INK),
        (11.8, 0xff962a, 0xd96718),
        (8., 0x673520, 0x4e2b22),
        (5.8, 0xffdda3, 0xffbb61),
    ] {
        fill(464., 76., r, r, day, night);
    }
    line(461., 78., 467., 74., 1.8, INK, INK);

    // Local +Y is the optical axis. The aperture stays centred at (480,166).
    let (s, c) = (-30_f32).to_radians().sin_cos();
    rt.SetTransform(&Matrix3x2 {
        M11: c * canvas.M11 + s * canvas.M21,
        M12: c * canvas.M12 + s * canvas.M22,
        M21: c * canvas.M21 - s * canvas.M11,
        M22: c * canvas.M22 - s * canvas.M12,
        M31: 480. * canvas.M11 + 166. * canvas.M21 + canvas.M31,
        M32: 480. * canvas.M12 + 166. * canvas.M22 + canvas.M32,
    });
    // Knurled socket and its swivel pin.
    line(0., -102., 0., -68., 35., INK, INK);
    line(0., -102., 0., -68., 30., 0x454253, 0x2e2937);
    for x in [-11., -6., -1., 4., 9.] {
        line(x, -99., x, -80., 1.6, 0x8b8995, 0x605764);
    }
    fill(0., -102., 17.5, 13., INK, INK);
    fill(0., -102., 15., 10.5, 0x5b5967, 0x3b3746);
    fill(0., -102., 7., 7., 0xe79038, 0xcb6924);
    fill(0., -102., 3.5, 3.5, INK, INK);
    line(-22., -82., 22., -82., 11., INK, INK);
    line(-20., -82., 20., -82., 7., 0xffb44a, 0xff8822);

    let dome = curve(
        rt,
        p(-87., 0.),
        &[
            [p(-84., -39.), p(-58., -68.), p(-21., -80.)],
            [p(-10., -83.), p(10., -83.), p(21., -80.)],
            [p(58., -68.), p(84., -39.), p(87., 0.)],
        ],
        true,
    );
    if let Ok(path) = dome {
        let enamel = ramp(
            rt,
            power,
            &[
                (0., 0xb44712, 0x873213),
                (0.14, 0xff8e1b, 0xe86413),
                (0.32, 0xffbf5e, 0xff992c),
                (0.55, 0xff8a12, 0xf46b0d),
                (0.87, 0xd74a07, 0xa93a0c),
                (1., 0xff9b21, 0xff7b0e),
            ],
        )
        .and_then(|stops| {
            rt.CreateLinearGradientBrush(
                &D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES {
                    startPoint: p(-81., -24.),
                    endPoint: p(82., -50.),
                },
                None,
                &stops,
            )
        });
        if let Ok(paint) = enamel {
            rt.FillGeometry(&path, &paint, None);
        } else {
            set(0xff9024, 0xd96614);
            rt.FillGeometry(&path, brush, None);
        }
        set(INK, INK);
        rt.DrawGeometry(&path, brush, 2.7, None);
    }
    let glint = |a, b, d, e, width, day, night| {
        if let Ok(path) = curve(rt, a, &[[b, d, e]], false) {
            set(day, night);
            rt.DrawGeometry(&path, brush, width, None);
        }
    };
    glint(
        p(-79., -19.),
        p(-71., -51.),
        p(-40., -73.),
        p(-17., -77.),
        2.4,
        0xffedbb,
        0xffbd55,
    );
    glint(
        p(-53., -43.),
        p(-48., -55.),
        p(-38., -61.),
        p(-29., -64.),
        4.,
        0xfff8df,
        0xffcf78,
    );
    glint(
        p(39., -67.),
        p(59., -56.),
        p(72., -40.),
        p(78., -19.),
        1.8,
        0xffb128,
        0xe66a12,
    );
    for x in [-10., 0., 10.] {
        line(x, -72., x, -62., 3., 0x78391f, 0x58251a);
        line(x + 2., -72., x + 2., -62., 1., 0xffdd8c, 0xffad4e);
    }

    // Rolled metal rim, recessed reflector and opal diffuser. No exterior beam.
    fill(0., 0., 88., 46., INK, INK);
    fill(0., 0., 85.5, 43.5, 0xff9d20, 0xff8620);
    fill(0., 1.5, 83., 40.5, 0xffe0a0, 0xffce67);
    fill(0., 0., 80., 38., 0x633124, 0xbf571c);
    let reflector = oval(0., 1., 78., 36.);
    let light = ramp(
        rt,
        power,
        &[
            (0., 0xffebc6, 0xffffff),
            (0.52, 0xedd0a5, 0xfff9d9),
            (0.83, 0xbe895b, 0xffd579),
            (1., 0x834428, 0xff9e30),
        ],
    )
    .and_then(|stops| {
        rt.CreateRadialGradientBrush(
            &D2D1_RADIAL_GRADIENT_BRUSH_PROPERTIES {
                center: p(0., 1.),
                gradientOriginOffset: p(-4., -4.),
                radiusX: 78.,
                radiusY: 36.,
            },
            None,
            &stops,
        )
    });
    if let Ok(paint) = light {
        rt.FillEllipse(&reflector, &paint);
    } else {
        set(0xdab281, 0xffefb6);
        rt.FillEllipse(&reflector, brush);
    }
    fill(0., -3., 46., 20., 0xbf936a, 0xffedab);
    fill(0., -2., 44., 19., 0xffedcc, 0xfffffc);
    glint(
        p(-68., 26.),
        p(-48., 40.),
        p(-14., 44.),
        p(14., 42.),
        2.,
        0xfff5da,
        0xfff9dc,
    );
    rt.SetTransform(&canvas);
    brush.SetColor(&saved);
}

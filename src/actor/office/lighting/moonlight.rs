//! Static moonlit mountain study in the original 1536 × 1024 coordinates.
use super::{falloff, smooth, Ink};

// Smooth, deterministic pigment variation. No clock, random seed or frame input.
fn grain(x: f32, y: f32) -> f32 {
    let a = x.floor() as i32;
    let b = y.floor() as i32;
    let key = |i: i32, j: i32| {
        let mut h = (i as u32).wrapping_mul(0x9e3779b1) ^ (j as u32).wrapping_mul(0x85ebca77);
        h = (h ^ (h >> 16)).wrapping_mul(0x7feb352d);
        ((h ^ (h >> 15)) & 65535) as f32 / 65535. - 0.5
    };
    let u = smooth(x - a as f32);
    let row = |j| key(a, j) * (1. - u) + key(a + 1, j) * u;
    let v = smooth(y - b as f32);
    row(b) * (1. - v) + row(b + 1) * v
}

fn profile(x: f32, knots: &[(f32, f32)]) -> f32 {
    let i = knots
        .partition_point(|&(u, _)| u <= x)
        .clamp(1, knots.len() - 1);
    let (a, h) = knots[i - 1];
    let (b, k) = knots[i];
    let t = ((x - a) / (b - a)).clamp(0., 1.);
    h + (k - h) * (0.66 * t + 0.34 * smooth(t))
}

fn sky(view: &mut Ink, x: f32, y: f32, rain: bool) {
    view.over(0x0c1533, 1.);
    view.over(0x384e83, smooth((y - 169.) / 106.));
    view.over(
        0xb98eaa,
        0.46 * falloff((x - 365.) / 142., (y - 281.) / 45.),
    );
    let (u, v) = (x - 343., y - 234.);
    let r = u.hypot(v);
    let radiance = if rain { 0.52 } else { 1. };
    view.over(0x98b5ef, radiance * 0.31 * falloff(r / 56., 0.));
    view.over(0xffdb9a, radiance * 0.49 * falloff(r / 25., 0.));
    let disc = smooth((12.4 - r) / if rain { 4.5 } else { 1.35 });
    view.over(0xffedc0, disc * radiance);
    view.over(0xfffbe2, disc * radiance * smooth((7. - v) / 14.));
    let maria = grain(u / 3.4, v / 3.9) + 0.45 * grain(u, v);
    view.over(0xc99b78, disc * 0.14 * smooth(maria + 0.27));

    // A long cloud curls below the disc. The darker rain bank crosses it.
    let drift = grain(x / 19., y / 5.) + 0.39 * grain(x / 6., y / 2.4);
    let wisps = |cx, cy, w, h| falloff((x - cx) / w, (y - cy + (x - cx) * 0.064 + 3. * drift) / h);
    let clouds = wisps(322., 252., 57., 6.)
        .max(wisps(361., 248., 26., 2.8))
        .max(wisps(430., 248., 45., 8.))
        .max(wisps(415., 244., 21., 6.))
        .max(wisps(391., 227., 29., 2.7));
    view.over(0xc9d7fa, clouds * (0.31 + 0.14 * drift));
    if rain {
        let bank = wisps(343., 235., 114., 27.);
        view.over(
            0x283851,
            (0.32 + 0.51 * bank + 0.16 * drift).clamp(0., 0.94),
        );
    }
}

fn massif(view: &mut Ink, x: f32, y: f32, rain: bool) {
    let blur = if rain { 4.2 } else { 1.55 };
    let chips = grain(x / 5., 3.) * 3.1 + grain(x / 1.9, 1.) * 1.4;
    // The two daylight summits, with the prominent eastern shoulder in shade.
    let crest = profile(
        x,
        &[
            (260., 297.),
            (318., 289.),
            (337., 276.),
            (345., 278.),
            (358., 266.),
            (366., 269.),
            (380., 257.),
            (387., 263.),
            (394., 260.),
            (401., 256.),
            (406., 262.),
            (414., 268.),
            (422., 277.),
            (437., 284.),
            (445., 282.),
            (459., 289.),
            (490., 295.),
        ],
    ) + chips;
    let depth = y - crest;
    let body = smooth(0.5 + depth / blur);
    if body <= 0. {
        return;
    }

    // Vary the direction of the gullies on opposite sides of each arête.
    let offset = x + 0.32 * depth + 3. * grain(x / 9., y / 7.);
    let lit = profile(
        offset,
        &[
            (260., 0.3),
            (333., 0.9),
            (338., 0.15),
            (346., 0.24),
            (356., 0.95),
            (359., 0.09),
            (365., 0.18),
            (378., 1.),
            (381., 0.12),
            (387., 0.08),
            (399., 1.),
            (402., 0.04),
            (424., 0.1),
            (443., 0.78),
            (446., 0.12),
            (490., 0.1),
        ],
    );
    let cut = x + (1.28 * lit - 0.69) * (y - 256.);
    let folds = grain(cut / 6., y / 17.) + 0.52 * grain(cut / 2.1, y / 7.);
    let snowline = 282. + 5. * grain(x / 15., y / 11.) + 14. * folds;
    let snow = smooth((snowline - y - 0.53 * depth) / 5.);
    let mut rock = Ink::default();
    rock.over(0x203256, 1.);
    rock.over(0x5879a0, (0.28 + 0.37 * lit + 0.55 * folds).clamp(0., 1.));
    rock.over(0x152449, 0.46 * smooth((depth - 8.) / 19.));
    rock.over(0x90acd4, snow * (0.35 + 0.51 * lit));
    rock.over(0xffefd8, snow * lit * smooth(0.47 + folds) * 0.65);
    rock.over(0xdfedff, 0.54 * (1. - smooth(depth / 2.2)));
    // Broken snow tongues fan out below the summits.
    let runnel = smooth((folds - 0.12) * 3.5) * falloff((x - 388.) / 61., (y - 283.) / 22.);
    rock.over(0xb7cde5, runnel * 0.6);
    for (dst, src) in view.0.iter_mut().zip(rock.0) {
        *dst += (src - *dst) * body;
    }
}

fn foothills(view: &mut Ink, x: f32, y: f32, rain: bool) {
    // Backlit mist pools in the saddle rather than following the skyline.
    let wisp = grain(x / 16., y / 3.3);
    let mist = falloff((x - 388.) / 106., (y - 316. + wisp * 6.) / 26.);
    view.over(0x93b6d7, 0.55 * mist);
    view.over(
        0xc9dcf5,
        0.26 * falloff((x - 430.) / 59., (y - 301. + wisp * 5.) / 5.),
    );
    let saddle = profile(
        x,
        &[
            (240., 280.),
            (321., 301.),
            (352., 315.),
            (375., 319.),
            (409., 332.),
            (490., 351.),
        ],
    );
    view.over(
        0x334c6e,
        0.88 * smooth((y - saddle + 2.5 * grain(x / 7., 7.)) / 3.),
    );
    view.over(
        0x9ab7cc,
        0.33 * falloff((x - 367.) / 81., (y - 332. + wisp * 7.) / 10.),
    );
    for (front, step, height, shade, light) in [
        (false, 3.1, 6., 0x1d3553, 0x607e9b),
        (true, 5.4, 13., 0x0d1e35, 0x385674),
    ] {
        let base = if front {
            profile(
                x,
                &[
                    (240., 327.),
                    (337., 345.),
                    (369., 357.),
                    (403., 351.),
                    (438., 337.),
                    (459., 335.),
                    (490., 314.),
                ],
            )
        } else {
            profile(
                x,
                &[
                    (240., 344.),
                    (354., 342.),
                    (384., 333.),
                    (407., 329.),
                    (426., 319.),
                    (448., 316.),
                    (490., 294.),
                ],
            )
        };
        let grove = x / step + 0.7 * grain(x / 12., step);
        let cell = grove.floor();
        let seed = grain(cell, step);
        let dx = grove - cell - 0.5 - 0.24 * seed;
        let h = height * (0.76 + seed);
        let ground = base + 4. * grain(x / 8., step);
        let branch = (1. - dx.abs() * 2.1).max(0.);
        let tiers = (1. - dx.abs() * 4.2)
            .max(0.73 - dx.abs() * 2.4)
            .max(0.48 - dx.abs() * 1.25)
            .max(0.);
        let crown = if front { tiers } else { branch };
        let edge = ground - h * crown + 1.25 * grain(x, y);
        let cover = smooth(0.5 + (y - edge) / if rain { 3.5 } else { 1.5 });
        let canopy = 0.5 + grain(x / 4., y / 4.) - dx * 0.4;
        view.over(shade, cover);
        view.over(
            light,
            cover * canopy * 0.57 * (1. - smooth((y - ground) / 18.)),
        );
    }
}

pub(super) fn landscape(x: f32, y: f32, rain: bool) -> Ink {
    let mut view = Ink::default();
    sky(&mut view, x, y, rain);
    if y > 250. {
        massif(&mut view, x, y, rain);
    }
    if y > 283. {
        foothills(&mut view, x, y, rain);
    }
    if rain {
        let fog = falloff((x - 392.) / 116., (y - 287.) / 60.);
        view.over(0x384a63, 0.26 + fog * 0.44);
    }
    let bar = (x - 369.)
        .abs()
        .min((x - 410.).abs())
        .min((y - 211. - 0.17 * (x - 367.)).abs());
    view.over(0x080e1a, 0.74 * (1. - smooth((bar - 0.6) / 3.6)));
    view
}

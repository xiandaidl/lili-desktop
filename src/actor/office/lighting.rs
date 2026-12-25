//! A retained light pass in the office's 1536 × 1024 design space.
//! The background remains still. Light, wet glass and ceiling lamps only
//! change when the clock bucket, the pose or the observed rain flag changes.
use super::*;
use std::cell::RefCell;

const WIDTH: usize = 768;
const HEIGHT: usize = 512;

mod moonlight;

// The room is intentionally soft. Sample only the small night view at 2x
// design resolution (one sample per ~1.02 physical pixels on the 3120 display).
const LEFT: usize = 240;
const TOP: usize = 156;
const VIEW_W: usize = (490 - LEFT) * 2;
const VIEW_H: usize = (412 - TOP) * 2;

#[derive(Default)]
pub(super) struct Layer {
    room: RefCell<Option<(u8, bool, State, ID2D1Bitmap)>>,
    window: RefCell<Option<(bool, ID2D1Bitmap)>>,
}

unsafe fn upload(
    rt: &ID2D1RenderTarget,
    pixels: &[u8],
    width: usize,
    height: usize,
) -> Option<ID2D1Bitmap> {
    debug_assert_eq!(pixels.len(), width * height * 4);
    rt.CreateBitmap(
        D2D_SIZE_U {
            width: width as u32,
            height: height as u32,
        },
        Some(pixels.as_ptr().cast()),
        (width * 4) as u32,
        &D2D1_BITMAP_PROPERTIES {
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
            },
            dpiX: 96.,
            dpiY: 96.,
        },
    )
    .ok()
}

impl Layer {
    pub(super) unsafe fn paint(
        &self,
        rt: &ID2D1RenderTarget,
        period: u8,
        rainy: bool,
        pose: State,
    ) {
        let mut slot = self.room.borrow_mut();
        if period != 3 {
            *self.window.borrow_mut() = None;
        }
        // Sunny daytime is the artist's unmodified palette.
        if period == 1 && !rainy {
            *slot = None;
            return;
        }
        if !slot
            .as_ref()
            .is_some_and(|(p, r, s, _)| (*p, *r, *s) == (period, rainy, pose))
        {
            *slot = None;
            let pixels = render(period, rainy, pose);
            let Some(bitmap) = upload(rt, &pixels, WIDTH, HEIGHT) else {
                return;
            };
            *slot = Some((period, rainy, pose, bitmap));
        }
        if let Some((_, _, _, bitmap)) = slot.as_ref() {
            rt.DrawBitmap(
                bitmap,
                Some(&rect(0., 0., 2. * WIDTH as f32, 2. * HEIGHT as f32)),
                1.,
                D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
                None,
            );
        }
        if period == 3 {
            let mut view = self.window.borrow_mut();
            if !view.as_ref().is_some_and(|(wet, _)| *wet == rainy) {
                let pixels = render_window(rainy);
                let Some(image) = upload(rt, &pixels, VIEW_W, VIEW_H) else {
                    return;
                };
                *view = Some((rainy, image));
            }
            if let Some((_, image)) = view.as_ref() {
                rt.DrawBitmap(
                    image,
                    Some(&rect(LEFT as f32, TOP as f32, 490., 412.)),
                    1.,
                    D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
                    None,
                );
            }
        }
    }
}

fn smooth(v: f32) -> f32 {
    let t = v.clamp(0., 1.);
    t * t * (3. - 2. * t)
}
fn falloff(u: f32, v: f32) -> f32 {
    let s = (1. - u * u - v * v).max(0.);
    s * s
}

// A premultiplied BGRA swatch in [0, 1].
#[derive(Clone, Copy, Default)]
struct Ink([f32; 4]);
impl Ink {
    fn over(&mut self, rgb: u32, a: f32) {
        if a <= 0. {
            return;
        }
        let a = a.min(1.);
        for (i, c) in self.0[..3].iter_mut().enumerate() {
            *c = *c * (1. - a) + ((rgb >> (8 * i)) & 255) as f32 * (a / 255.);
        }
        self.0[3] += a * (1. - self.0[3]);
    }
    fn bytes(self, mask: f32) -> [u8; 4] {
        self.0.map(|v| (v * mask * 255. + 0.5) as u8)
    }
}

// Stay inside the glass, feathering the foliage on the left, wood rim,
// monitor silhouettes below and the two vertical muntins.
fn glass(x: f32, y: f32) -> f32 {
    if !(295.0..466.).contains(&x) || !(182.0..395.).contains(&y) {
        return 0.;
    }
    let dx = (x - 355.) / 110.;
    let dy = (y - 295.) / 113.;
    let rim = smooth((1. - dx * dx - dy * dy) * 16.);
    let edge = smooth((x - 296. - (250. - y).abs() * 0.22) / 16.);
    let lower = smooth((360. + (x - 402.).max(0.) * 0.55 - y) / 8.);
    let bars = smooth(((x - 369.).abs() - 1.) / 4.)
        * smooth(((x - 410.).abs() - 1.) / 4.)
        * smooth(((y - 211. - 0.17 * (x - 367.)).abs() - 1.) / 4.);
    rim * edge * lower * (0.15 + 0.85 * bars)
}

// Unlike the inset rain mask, the night backing must also cover the bright
// pixels behind the window bars and run into the soft edge of the wooden rim.
fn window_masks(x: f32, y: f32) -> (f32, f32) {
    if !(240.0..490.).contains(&x) || !(156.0..412.).contains(&y) {
        return (0., 0.);
    }
    let radius = ((x - 355.) / 116.).hypot((y - 295.) / 119.);
    // Right contour of the vine, then the plant and the two monitors.
    const FOLIAGE: [(f32, f32); 20] = [
        (156., 330.),
        (194., 325.),
        (203., 316.),
        (215., 316.),
        (229., 309.),
        (231., 298.),
        (234., 278.),
        (245., 292.),
        (260., 296.),
        (275., 293.),
        (281., 312.),
        (288., 305.),
        (295., 314.),
        (298., 293.),
        (306., 311.),
        (323., 312.),
        (329., 305.),
        (332., 324.),
        (365., 326.),
        (412., 326.),
    ];
    let i = FOLIAGE.partition_point(|&(row, _)| row <= y);
    let (y0, x0) = FOLIAGE[i - 1];
    let (y1, x1) = FOLIAGE[i];
    let left = x0 + (x1 - x0) * (y - y0) / (y1 - y0);
    let bottom = 362. + (x - 325.) * 0.087 + 27. * smooth((x - 396.) / 7.);
    let visible = smooth((x - left + 6.) / 9.) * smooth((bottom + 4. - y) / 7.);
    let pane = visible * smooth((1.045 - radius) / 0.065);
    (pane, visible * 0.55 * smooth((1.15 - radius) / 0.13))
}

fn rain_mark(c: &mut Ink, x: f32, y: f32, pane: f32, night: bool) {
    // Jitter each streak once, keeping glass reflections independent
    // of the frame counter and away from the hanging leaves.
    let u = x + 0.31 * y;
    let i = (u / 14.).floor();
    let v = y + (i * i * 17.) % 43.;
    let j = (v / 43.).floor();
    let seed = (i * i * 13. + j * 17. + i * j * 3.) % 31.;
    let dx = u - i * 14. - 2.5 - seed * 0.30;
    let dy = v - j * 43. - 14. - (seed * 7.) % 15.;
    let intensity = pane * (0.28 + (seed * 5.) % 13. * 0.04) * if night { 0.20 } else { 1. };
    c.over(
        0xd9f5ff,
        intensity * falloff(dx / 1.85, dy / (6. + seed * 0.26)),
    );
    c.over(0xe3f9ff, intensity * falloff(dx / 2.3, (dy - 6.) / 3.));
}

fn render_window(rainy: bool) -> Vec<u8> {
    let mut pixels = vec![0; VIEW_W * VIEW_H * 4];
    for (i, pixel) in pixels.chunks_exact_mut(4).enumerate() {
        let x = LEFT as f32 + (i % VIEW_W) as f32 * 0.5 + 0.25;
        let y = TOP as f32 + (i / VIEW_W) as f32 * 0.5 + 0.25;
        let (pane, _) = window_masks(x, y);
        if pane <= 0. {
            continue;
        }
        let mut view = moonlight::landscape(x, y, rainy);
        if rainy && x >= 325. {
            rain_mark(&mut view, x, y, glass(x, y), true);
        }
        // Match the exposure of the room underneath without shading it twice.
        view.over(0x000000, 0.06);
        pixel.copy_from_slice(&view.bytes(pane * 0.91));
    }
    pixels
}

pub(super) fn power(period: u8, rainy: bool) -> f32 {
    if period < 2 {
        return 0.;
    }
    ambient_power(period, rainy)
}

fn ambient_power(period: u8, rainy: bool) -> f32 {
    match (period, rainy) {
        (3, true) => 0.84,
        (3, false) => 0.62,
        (2, true) => 0.78,
        (2, false) => 0.52,
        (0, true) => 0.56,
        (0, false) => 0.23,
        (1, true) => 0.42,
        _ => 0.,
    }
}

// Artwork-space light field. The shade faces down and right; only foreground
// surfaces see direct light. The cool rear wall and the glass stay in shadow.
fn illuminate(c: &mut Ink, x: f32, y: f32, power: f32, shade: u32, density: f32, pose: State) {
    let halo = |cx: f32, cy: f32, w: f32, h: f32| falloff((x - cx) / w, (y - cy) / h);
    let oval = |cx: f32, cy: f32, w: f32, h: f32| {
        smooth((1. - ((x - cx) / w).powi(2) - ((y - cy) / h).powi(2)) * 4.)
    };
    let dx = x - 480.;
    let dy = y - 166.;
    let along = dx * 0.5 + dy * 0.866;
    let across = dx * 0.866 - dy * 0.5;
    let width = 95. + along.max(0.) * 0.87;
    let beam = smooth((along + 8.) / 90.) * smooth((1. - across.abs() / width) * 1.65);
    let direct = if power > 0. {
        beam * 1.42 / (1. + (dx * dx + dy * dy) / 310000.)
    } else {
        0.
    };
    // The normal turns away on the far cheek. Occlude the neckline under the chin.
    let bow = if pose == State::Work { 26. } else { 0. };
    let head = oval(745., 411. + bow, 201., 162.);
    let wave = if pose == State::Wait {
        oval(511., 462., 52., 63.).max(oval(544., 538., 61., 61.) * 0.84)
    } else {
        0.
    };
    let nx = (x - 745.) / 206.;
    let ny = (y - 411. - bow) / 169.;
    let nz = (1. - nx * nx - ny * ny).max(0.).sqrt();
    let incidence = (-0.61 * nx - 0.48 * ny + 0.59 * nz).clamp(0., 1.);
    let cheek = head * (0.26 + 0.74 * incidence);
    let sweater = oval(734., 658., 239., 170.) * smooth((y - 475.) / 95.);
    let shoulder = sweater
        * (0.46 + 0.48 * smooth((865. - x) / 240.))
        * (1. - 0.85 * halo(765., 550. + bow, 179., 70.));
    let desk = smooth((y - 659.) / 34.);
    let pool = halo(700., 714., 595., 240.);
    let shadow = (0.6 * halo(1014., 791., 260., 91.)
        + 0.42 * halo(478., 702., 124., 42.)
        + 0.55 * halo(903., 724., 95., 28.)
        + 0.4 * halo(631., 717., 81., 25.))
    .min(0.86);
    let hands = oval(602., 657., 96., 79.).max(oval(883., 661., 94., 81.) * 0.71);
    let desk_light = desk * (0.32 + 0.68 * pool) * (1. - shadow);
    let surface = cheek
        .max(shoulder)
        .max(0.97 * oval(612., 299. + bow, 61., 60.))
        .max(0.22 * oval(876., 299. + bow, 58., 60.))
        .max(wave)
        .max(hands)
        .max(desk_light);
    let incident = (direct * surface).min(1.);
    let soft = 0.21 * wave
        + 0.24 * head
        + 0.13 * sweater
        + 0.24 * desk
        + 0.13 * oval(950., 598., 127., 135.);
    let bounce = halo(880., 467., 184., 206.).max(halo(987., 661., 253., 174.));
    let desk_screen = halo(382., 817., 512., 302.);
    let lift = (soft + 0.82 * incident + 0.12 * bounce + 0.19 * desk_screen).min(0.92);
    c.over(shade, density * (1. - lift));
    c.over(0x69d5ed, power * 0.115 * bounce);
    c.over(0xff9852, power * 0.08 * desk_screen);
    c.over(0xffb448, power * 0.135 * incident);
    c.over(0xffda78, power * 0.18 * halo(612., 293. + bow, 61., 64.));
    c.over(0xffde8a, power * 0.14 * halo(642., 328. + bow, 47., 56.));
    c.over(
        0xff982b,
        power * 0.35 * falloff(across / 200., (along - 54.) / 137.),
    );
    c.over(0xffdb81, power * 0.44 * falloff(across / 114., along / 56.));
}

fn render(period: u8, rainy: bool, pose: State) -> Vec<u8> {
    // Keep the same warm fill, bounce and weather response as dusk. Only
    // the visible fixture brightens; the room loses a little exposure.
    let night = period == 3;
    let room = if night { 2 } else { period };
    let (shade, density) = match room {
        0 => (0x706791, 0.27),
        1 => (0x47729c, 0.),
        _ => (0x4c254e, 0.49),
    };
    let lamp = ambient_power(room, rainy);
    let task_light = power(room, rainy);
    let density = if rainy {
        density + (1. - density) * 0.38
    } else {
        density
    };
    let mut pix = vec![0; WIDTH * HEIGHT * 4];
    for row in 0..HEIGHT {
        let y = (2 * row + 1) as f32;
        for col in 0..WIDTH {
            let x = (2 * col + 1) as f32;
            let halo = |cx, cy, w, h| falloff((x - cx) / w, (y - cy) / h);
            // Follow the rounded speech sticker itself, not its bounding box.
            let edge = ((x - 745.).abs() - 131.)
                .max(0.)
                .hypot(((y - 178.).abs() - 1.).max(0.));
            let sign = smooth((47. - edge) / 10.)
                .max(halo(754., 220., 27., 52.))
                .max(halo(916., 130., 42., 40.));
            let notes =
                smooth((y - 641.) / 87.) * smooth((x - 1080.) / 100.) * smooth((851. - y) / 56.);
            let protect = 1. - (sign * 0.86).max(notes * 0.78);
            let mut c = Ink::default();
            illuminate(&mut c, x, y, task_light, shade, density, pose);
            let pane = glass(x, y);
            if rainy {
                c.over(0x728fa4, 0.16 * halo(360., 298., 320., 285.));
                if !night {
                    c.over(0x456986, pane * 0.52);
                }
            } else {
                match period {
                    0 | 2 => {
                        let dawn = period == 0;
                        let sun = if dawn { (391., 253.) } else { (340., 259.) };
                        c.over(
                            if dawn { 0xffd79a } else { 0xff8a39 },
                            halo(sun.0, sun.1, 405., 300.) * if dawn { 0.32 } else { 0.56 },
                        );
                        c.over(0xffc16a, pane * 0.39 * halo(sun.0, sun.1, 187., 142.));
                        c.over(0xfff1ba, pane * 0.85 * halo(sun.0, sun.1, 62., 65.));
                        c.over(
                            0xfffde1,
                            pane * smooth((15. - (x - sun.0).hypot(y - sun.1)) / 4.),
                        );
                    }
                    3 => {
                        // Retain indirect warmth, without a sunset halo on the sash.
                        let spill = halo(340., 259., 405., 300.);
                        c.over(0xff8a39, 0.56 * spill * (1. - 0.78 * spill));
                    }
                    _ => {}
                }
            }
            for (lx, ly, w) in [(549., 79., 28.), (998., 233., 33.)] {
                let lamp = lamp * 0.38;
                let dy = y - ly;
                c.over(0xffad51, lamp * 0.25 * halo(lx, ly + 60., w * 3.4, 182.));
                c.over(0xffb348, lamp * 0.40 * halo(lx, ly, w * 1.95, w * 1.16));
                c.over(0xffedbc, lamp * 0.81 * halo(lx, ly, w * 1.5, w * 0.53));
                c.over(
                    0xfffbe3,
                    lamp * smooth((1. - ((x - lx) / w).powi(2) - (dy / (w * 0.21)).powi(2)) * 4.),
                );
            }
            if night {
                let (_, bevel) = window_masks(x, y);
                c.over(0x291c29, bevel);
            } else if rainy && pane > 0. && x >= 325. {
                rain_mark(&mut c, x, y, pane, false);
            }
            // The near tablet is emissive. Its surface is angled along the
            // original rim, so it does not inherit the long desk shadows.
            let panel = smooth((y - 620. - x * 0.174) / 30.)
                * smooth((x + 0.46 * y - 424.) / 22.)
                * smooth((1115. - x - 0.148 * y) / 21.);
            if panel > 0. {
                let mut display = Ink::default();
                display.over(0x0a1427, lamp * (0.20 + 0.105 * smooth((y - 812.) / 184.)));
                for (d, lit) in c.0.iter_mut().zip(display.0) {
                    *d += (lit - *d) * panel;
                }
            }
            if night {
                c.over(0x000000, 0.06);
            }
            let k = 4 * (row * WIDTH + col);
            pix[k..k + 4].copy_from_slice(&c.bytes(protect));
        }
    }
    pix
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn retained_light_pass_is_static_and_premultiplied() {
        for p in 0..4 {
            for rain in [false, true] {
                let pix = render(p, rain, State::Idle);
                assert_eq!(pix, render(p, rain, State::Idle));
                assert!(pix
                    .chunks_exact(4)
                    .all(|px| px[..3].iter().all(|v| *v <= px[3])));
            }
        }
    }
    #[test]
    fn night_preserves_dusk_room_and_limits_window_brightness() {
        // Composite onto an arbitrary midtone, not just the overlay alpha.
        let sample = |pix: &[u8], x: usize, y: usize, base: f32| {
            let i = 4 * ((y / 2) * WIDTH + x / 2);
            [0, 1, 2].map(|ch| pix[i + ch] as f32 + base * (1. - pix[i + 3] as f32 / 255.))
        };
        for rain in [false, true] {
            let dusk = render(2, rain, State::Idle);
            let night = render(3, rain, State::Idle);
            for (x, y) in [(1001, 365), (747, 453), (751, 631), (915, 741)] {
                let before = sample(&dusk, x, y, 165.);
                let after = sample(&night, x, y, 165.);
                for (a, b) in before.into_iter().zip(after) {
                    assert!((b - 0.94 * a).abs() < 2., "room at {x},{y}");
                }
            }
            let pane = render_window(rain);
            assert_eq!(pane, render_window(rain));
            assert!(pane
                .chunks_exact(4)
                .all(|px| px[..3].iter().all(|v| *v <= px[3])));
            let alpha =
                |x: usize, y: usize| pane[4 * ((y - TOP) * 2 * VIEW_W + (x - LEFT) * 2) + 3];
            for (x, y) in [(275, 249), (361, 382), (481, 181), (241, 157), (489, 411)] {
                assert_eq!(alpha(x, y), 0);
            }
            for (x, y) in [(343, 234), (369, 265), (467, 295), (355, 357)] {
                assert!(alpha(x, y) > 220);
            }
        }
    }

    #[test]
    fn moon_is_clear_of_the_sash_and_veiled_in_rain() {
        let sample = |x, y, rain| moonlight::landscape(x, y, rain).bytes(1.);
        let [blue, green, red, _] = sample(343., 234., false);
        assert!(red > 235 && green > 215 && red > blue);
        assert!(sample(343., 234., true)[1] < 135);
        assert!(sample(369., 234., false)[1] < sample(359., 234., false)[1]);
        let contrast = |rain| {
            let snow = sample(398., 261., rain)[1] as i32;
            let forest = sample(398., 361., rain)[1] as i32;
            snow - forest
        };
        assert!(contrast(false) > 55 && contrast(true) < contrast(false));
    }

    #[test]
    fn work_light_follows_the_clock_even_in_rain() {
        for rainy in [false, true] {
            for minute in [300, 479, 480, 720, 1019] {
                assert_eq!(power(Sky::at(minute, rainy).period, rainy), 0.);
            }
            for minute in [1020, 1139, 1140, 0, 299] {
                assert!(power(Sky::at(minute, rainy).period, rainy) > 0.);
            }
        }
    }

    #[test]
    fn desk_lamp_has_direction_and_falloff() {
        assert_eq!(power(1, false), 0.);
        for rainy in [true, false] {
            let increase = power(3, rainy) - power(2, rainy);
            assert!(increase > 0. && increase <= 0.11);
            let pix = render(3, rainy, State::Idle);
            let alpha = |x: usize, y: usize| pix[4 * ((y / 2) * WIDTH + x / 2) + 3];
            assert!(alpha(620, 356) < alpha(870, 356));
            assert!(alpha(628, 694) < alpha(992, 694));
            assert!(alpha(734, 704) < alpha(960, 875));
            let raised = render(3, rainy, State::Wait);
            assert!(raised[4 * (231 * WIDTH + 255) + 3] < alpha(510, 462));
            let typing = render(3, rainy, State::Work);
            assert!(typing[4 * (127 * WIDTH + 306) + 3] > alpha(612, 254));
        }
    }
}

//! Shared window and compositor for the v11-03 study and opt-in v05 office.
mod controller;
mod hub;
mod office;
pub(crate) use office::prepare_lines;
use super::*;
use serde_json::Value;
use std::rc::Rc;
use std::time::Duration;
use windows::Foundation::Numerics::Matrix3x2;
const W: u32 = 1536;
const H: u32 = 1024;
const FRAMES: usize = 150;
const TITLE: PCWSTR = if crate::PRODUCTION {
    w!("狸狸通讯社  0.43.3   ·   J 工作日记    T Google Tasks    N 随笔    I 灵动岛    P 性能    F6 跟随 Codex    F8 来源    F9 天气    Ctrl+D 桌面")
} else {
    w!("狸狸通讯社  0.43.3   ·   P 诊断   ·   D 试用 60 秒    Ctrl+D 常驻    0–3 动作    F6 跟随 Codex    F7 本机    F8 来源    F9 天气    F1–F5 时段    R 晴雨    I 灵动岛    H 隐藏岛")
};
const FOLLOW: PCWSTR = if crate::PRODUCTION {
    w!("狸狸通讯社  0.43.3   ·   J 工作日记    T Google Tasks    N 随笔    I 灵动岛    P 性能    F6 停止跟随 Codex    F8 来源    F9 天气")
} else {
    w!("狸狸通讯社  0.43.3   ·   P 诊断   ·   正在跟随本机 Codex    F6 停止跟随    D 试用    Ctrl+D 常驻    F7 本机    F8 来源    F9 天气    F1–F5 时段    R 晴雨    I 灵动岛")
};
struct Session {
    input: Option<desktop::office_input::OfficeInput>,
    layer: desktop::Layer,
    timed: bool,
}
impl Session {
    unsafe fn end(&self, controller: HWND) -> bool {
        (!crate::PRODUCTION && !IsIconic(controller).as_bool()) || self.layer.should_stop(self.timed)
    }
}

#[derive(Clone, Copy, Debug)]
struct Key {
    pose: usize,
    breath: f32,
    tail: f32,
    near: f32,
    far: f32,
    dx: f32,
    dy: f32,
    angle: f32,
}
fn parse_keys(csv: &str) -> anyhow::Result<Vec<Key>> {
    let mut out = Vec::new();
    for line in csv.lines().skip(1) {
        let v = line
            .split(',')
            .map(str::parse::<f32>)
            .collect::<std::result::Result<Vec<_>, _>>()?;
        anyhow::ensure!(
            v.len() == 10
                && v[0] == out.len() as f32
                && v[1].fract() == 0.
                && (0.0..6.0).contains(&v[1])
                && (v[9] == 0. || v[9] == 1.)
                && v.iter().all(|x| x.is_finite() && x.abs() <= 150.)
        );
        let pose = if v[1] == 0. && v[9] == 1. {
            4
        } else {
            v[1] as usize
        };
        anyhow::ensure!(pose < 6);
        out.push(Key {
            pose,
            breath: v[2],
            tail: v[3],
            near: v[4],
            far: v[5],
            dx: v[6],
            dy: v[7],
            angle: v[8],
        });
    }
    anyhow::ensure!(out.len() == FRAMES);
    Ok(out)
}
#[derive(Default, Clone, Copy, PartialEq, Debug)]
enum Mode {
    #[default]
    Idle,
    Work,
    Wait,
    Reel,
}
#[derive(Default)]
struct Motion {
    frame: usize,
    wanted: Mode,
}
impl Motion {
    fn goal(&self) -> mascot::State {
        match self.wanted {
            Mode::Work => mascot::State::Work,
            Mode::Wait => mascot::State::Wait,
            Mode::Idle => mascot::State::Idle,
            Mode::Reel => match self.frame {
                33..=68 | 97..=126 => mascot::State::Work,
                69..=96 => mascot::State::Wait,
                _ => mascot::State::Idle,
            },
        }
    }
    fn sync(&mut self, goal: mascot::State, still: bool) -> bool {
        let (mode, frame) = match goal {
            mascot::State::Idle => (Mode::Idle, 0),
            mascot::State::Work => (Mode::Work, 36),
            mascot::State::Wait => (Mode::Wait, 76),
        };
        if mode == self.wanted {
            return false;
        }
        self.wanted = mode;
        if still {
            self.frame = frame;
        }
        true
    }
    fn tasks(running: usize, waiting: usize) -> Mode {
        if waiting > 0 {
            Mode::Wait
        } else if running > 0 {
            Mode::Work
        } else {
            Mode::Idle
        }
    }
    fn interval(&self) -> Duration {
        if (self.wanted == Mode::Idle && self.frame <= 29)
            || (self.wanted == Mode::Wait && (76..=96).contains(&self.frame))
        {
            Duration::from_millis(100)
        } else {
            Duration::from_secs_f64(1. / 15.)
        }
    }
    fn step(&mut self) {
        let n = self.frame;
        self.frame = if self.wanted == Mode::Reel {
            (n + 1) % FRAMES
        } else {
            match n {
                0..=32 | 130..=149 if self.wanted != Mode::Idle => 33,
                29..=32 => 0,
                149 => 0,
                36..=68 | 100..=126 if self.wanted == Mode::Idle => 127,
                36..=68 | 100..=126 if self.wanted == Mode::Wait => 69,
                68 | 126 => 36,
                72..=96 if self.wanted != Mode::Wait => 97,
                96 => 76,
                _ => n + 1,
            }
        }
    }
}
// Lossless for the composited image. Transparent RGB is always zero after
// premultiplication. Keep gradients verbatim, omit alpha for opaque runs.
fn pack_row(row: &[u8], out: &mut Vec<u8>) {
    let kind = |alpha| match alpha {
        0 => 0u16,
        255 => 1,
        _ => 2,
    };
    let mut pos = 0;
    while pos < row.len() {
        let class = kind(row[pos + 3]);
        let start = pos;
        while pos < row.len() && kind(row[pos + 3]) == class && pos - start < 16383 * 4 {
            pos += 4;
        }
        let pixels = ((pos - start) / 4) as u16;
        out.extend_from_slice(&((class << 14) | pixels).to_le_bytes());
        match class {
            1 => {
                for p in row[start..pos].chunks_exact(4) {
                    out.extend_from_slice(&p[..3]);
                }
            }
            2 => out.extend_from_slice(&row[start..pos]),
            _ => {}
        }
    }
}
fn unpack(mut source: &[u8], dst: &mut [u8]) {
    let mut cursor = 0;
    while !source.is_empty() {
        let header = u16::from_le_bytes([source[0], source[1]]);
        source = &source[2..];
        let count = (header & 0x3fff) as usize;
        let data = &mut dst[cursor..cursor + count * 4];
        match header >> 14 {
            0 => data.fill(0),
            1 => {
                for (p, bgr) in data
                    .chunks_exact_mut(4)
                    .zip(source[..count * 3].chunks_exact(3))
                {
                    p[..3].copy_from_slice(bgr);
                    p[3] = 255;
                }
                source = &source[count * 3..];
            }
            _ => {
                data.copy_from_slice(&source[..count * 4]);
                source = &source[count * 4..];
            }
        }
        cursor += count * 4;
    }
    debug_assert_eq!(cursor, dst.len());
}
struct Sprite {
    name: String,
    src: Vec<u8>,
    rect: D2D_RECT_F,
    pivot: [f32; 2],
    offset: [f32; 2],
}
enum Artwork {
    Study(light::Palette),
    Office(office::Art),
}
struct Assets {
    sprites: Vec<Sprite>,
    stacks: Vec<Vec<usize>>,
    keys: Vec<Key>,
    bytes: usize,
    art: Artwork,
}
struct Stage {
    office: Option<office::Canvas>,
    assets: Rc<Assets>,
    bitmaps: Vec<ID2D1Bitmap>,
    last: Option<light::Light>,
    cache: draw::island::Cache,
    face: draw::island::Face,
    brush: ID2D1SolidColorBrush,
}
fn root() -> Result<PathBuf> {
    let exe = std::env::current_exe()?;
    for dir in exe.ancestors().skip(1).take(3) {
        for folder in ["v11-03", "美术资源/书斋/分层-v11-03"] {
            let p = dir.join(folder);
            if p.join("layers.json").is_file() {
                return Ok(p);
            }
        }
    }
    Err(Error::new(E_FAIL, "缺少动作资源 v11-03"))
}
fn bounds(buf: &[u8]) -> Result<WICRect> {
    let (mut left, mut top, mut right, mut bottom) = (W, H, 0u32, 0u32);
    for (y, row) in buf.chunks_exact(W as usize * 4).enumerate() {
        let mut alpha = row.chunks_exact(4);
        if let Some(first) = alpha.position(|p| p[3] > 0) {
            let last = row.chunks_exact(4).rposition(|p| p[3] > 0).unwrap();
            left = left.min(first as u32);
            right = right.max(last as u32 + 1);
            top = top.min(y as u32);
            bottom = y as u32 + 1;
        }
    }
    if right == 0 {
        return Err(Error::new(E_FAIL, "空画层"));
    }
    // Include transparent guard pixels for linear sampling during pivot rotation.
    let x = left.saturating_sub(2);
    let y = top.saturating_sub(2);
    Ok(WICRect {
        X: x as i32,
        Y: y as i32,
        Width: ((right + 2).min(W) - x) as i32,
        Height: ((bottom + 2).min(H) - y) as i32,
    })
}
fn pair(v: &Value) -> [f32; 2] {
    [
        v[0].as_f64().unwrap_or(0.) as f32,
        v[1].as_f64().unwrap_or(0.) as f32,
    ]
}
fn transform(sprite: &Sprite, k: Key, scale: f32, x: f32, y: f32, wind: f32) -> Matrix3x2 {
    let [cx, cy] = sprite.pivot;
    let [mut dx, mut dy] = sprite.offset;
    let angle = match sprite.name.as_str() {
        "04-bonsai" => 1.45 * wind,
        "05-vine" => 0.62 * wind,
        "06-trail" => -1.16 * wind,
        "10-tail" => k.tail,
        "32-active-far-paw" => k.far,
        "34-active-near-paw" => k.near,
        "30-turn" => {
            dx += k.dx;
            dy += k.dy;
            k.angle
        }
        name if name.starts_with("40-") || name == "41-blink" => {
            dx += k.dx;
            dy += k.dy + k.breath;
            k.angle
        }
        _ => 0.,
    };
    let (sin, cos) = angle.to_radians().sin_cos();
    Matrix3x2 {
        M11: cos * scale,
        M12: sin * scale,
        M21: -sin * scale,
        M22: cos * scale,
        M31: x + (dx + cx * (1. - cos) + cy * sin) * scale,
        M32: y + (dy + cy * (1. - cos) - cx * sin) * scale,
    }
}
impl Assets {
    unsafe fn office(wic: &IWICImagingFactory) -> Result<Self> {
        let art = office::Art::read(wic)?;
        Ok(Self {
            sprites: vec![],
            stacks: vec![],
            keys: vec![],
            bytes: art.bytes(),
            art: Artwork::Office(art),
        })
    }
    unsafe fn read(wic: &IWICImagingFactory) -> Result<Self> {
        let base = root()?;
        let invalid = || Error::new(E_FAIL, "动作清单与 v11-03 不匹配");
        let m: Value = serde_json::from_slice(&std::fs::read(base.join("layers.json"))?)
            .map_err(|_| invalid())?;
        if m["version"] != "v11-03" || m["canvas"] != serde_json::json!([W, H]) || m["fps"] != 15 {
            return Err(invalid());
        }
        let keys = parse_keys(&std::fs::read_to_string(base.join("timing.csv"))?)
            .map_err(|_| invalid())?;
        let mut sprites = Vec::new();
        let mut scratch = vec![0u8; (W * H * 4) as usize];
        let mut bytes = 0;
        for name in m["layers"].as_object().ok_or_else(invalid)?.keys() {
            if !name.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-') {
                return Err(invalid());
            }
            let file = base.join("PNG-1536").join(format!("{name}.png"));
            light::decode(wic, &file, W, H, &mut scratch)?;
            let r = bounds(&scratch)?;
            let mut src = Vec::new();
            for row in r.Y..r.Y + r.Height {
                let start = (row as usize * W as usize + r.X as usize) * 4;
                pack_row(&scratch[start..start + r.Width as usize * 4], &mut src);
            }
            src.shrink_to_fit();

            let rect = D2D_RECT_F {
                left: r.X as f32,
                top: r.Y as f32,
                right: (r.X + r.Width) as f32,
                bottom: (r.Y + r.Height) as f32,
            };
            bytes += (r.Width * r.Height * 4) as usize;
            sprites.push(Sprite {
                name: name.clone(),
                src,
                rect,
                pivot: pair(&m["pivots"][name]),
                offset: pair(&m["offsets"][name]),
            });
        }
        let mut stacks = Vec::new();
        for pose in m["poses"].as_array().ok_or_else(invalid)? {
            if pose["id"] != stacks.len() {
                return Err(invalid());
            }
            let mut stack = Vec::new();
            for name in pose["stack"].as_array().ok_or_else(invalid)? {
                stack.push(
                    sprites
                        .iter()
                        .position(|s| *name == s.name)
                        .ok_or_else(invalid)?,
                );
            }
            stacks.push(stack);
        }
        if stacks.len() != 6 || sprites.len() != 44 {
            return Err(invalid());
        }
        Ok(Self {
            sprites,
            stacks,
            keys,
            bytes,
            art: Artwork::Study(light::Palette::load(wic, &base, &m)?),
        })
    }
}
impl std::ops::Deref for Stage {
    type Target = Assets;
    fn deref(&self) -> &Assets {
        &self.assets
    }
}
// In desktop mode the office has a separate Dock. Its only notification
// on the canvas is the pending-card dot supplied by Panels::sync_tick.
// Attaching island snapshots here would also invalidate the entire wallpaper
// on every network or quota refresh and keep an unnecessary Rc alive.
fn sync_scene_feed(
    cache: &mut draw::island::Cache,
    snapshot: &Option<Rc<modules::Local>>,
    detached_office: bool,
) -> bool {
    !detached_office && cache.set(snapshot)
}

impl Stage {
    unsafe fn load(rt: &ID2D1RenderTarget, wic: &IWICImagingFactory) -> Result<Self> {
        Self::bind(rt, Rc::new(Assets::read(wic)?))
    }
    unsafe fn bind(rt: &ID2D1RenderTarget, assets: Rc<Assets>) -> Result<Self> {
        let mut bitmaps = Vec::new();
        for s in &assets.sprites {
            bitmaps.push(rt.CreateBitmap(
                D2D_SIZE_U {
                    width: (s.rect.right - s.rect.left) as u32,
                    height: (s.rect.bottom - s.rect.top) as u32,
                },
                None,
                0,
                &D2D1_BITMAP_PROPERTIES {
                    pixelFormat: D2D1_PIXEL_FORMAT {
                        format: windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM,
                        alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                    },
                    dpiX: 96.,
                    dpiY: 96.,
                },
            )?);
        }
        Ok(Self {
            office: match &assets.art {
                Artwork::Office(art) => Some(office::Canvas::bind(rt, art)?),
                Artwork::Study(_) => None,
            },
            assets,
            bitmaps,
            last: None,
            cache: Default::default(),
            face: draw::island::Face::new(rt)?,
            brush: rt.CreateSolidColorBrush(
                &D2D1_COLOR_F {
                    r: 0.78,
                    g: 0.89,
                    b: 1.,
                    a: 0.35,
                },
                None,
            )?,
        })
    }
    unsafe fn grade(&mut self, light: light::Light) -> Result<()> {
        let Artwork::Study(palette) = &self.art else {
            return Err(Error::from(E_FAIL));
        };
        let lut = palette.table(light);
        let mut temp = vec![0u8; (W * H * 4) as usize];
        for (s, bitmap) in self.sprites.iter().zip(&self.bitmaps) {
            let size = bitmap.GetPixelSize();
            let pixels = &mut temp[..(size.width * size.height * 4) as usize];
            unpack(&s.src, pixels);
            palette.apply(
                &lut,
                &s.name,
                s.rect.left as usize,
                s.rect.top as usize,
                size.width as usize,
                pixels,
            );
            bitmap.CopyFromMemory(None, pixels.as_ptr().cast(), size.width * 4)?;
        }
        self.last = Some(light);
        Ok(())
    }
    unsafe fn paint(
        &mut self,
        rt: &ID2D1RenderTarget,
        n: usize,
        mut full: bool,
        view: View,
    ) -> Result<()> {
        if let Some(canvas) = &self.office {
            return canvas.paint(self, rt, view, false);
        }
        let Artwork::Study(palette) = &self.art else {
            return Err(Error::from(E_FAIL));
        };
        let light = palette.at(view.scene.period, view.minute, view.scene.rain);
        if self.last != Some(light) {
            self.grade(light)?;
            full = true;
        }
        let sz = rt.GetPixelSize();
        let scale = (sz.width as f32 / W as f32).min(sz.height as f32 / H as f32);
        let x = (sz.width as f32 - W as f32 * scale) * 0.5;
        let y = (sz.height as f32 - H as f32 * scale) * 0.5;
        let frame = self.keys[n];
        let overlay = if view.island {
            Some(self.cache.image(&self.face, rt, view.scene.island)?)
        } else {
            None
        };
        let base = Matrix3x2 {
            M11: scale,
            M22: scale,
            M31: x,
            M32: y,
            ..Default::default()
        };
        let t = view.seconds;
        let wind =
            (0.69 * (t * 0.47).sin() + 0.31 * (0.81 * t).sin()) * (0.5 + 0.5 * (t * 0.23).cos());
        let r = |left, top, right, bottom| D2D_RECT_F {
            left,
            top,
            right,
            bottom,
        };
        // Repaint the same disjoint regions on full and incremental passes for consistent sampling.
        let tiles = [
            r(0., 0., 1536., 1024.),
            r(266., 0., 1284., 613.),
            r(518., 613., 1188., 850.),
            r(230., 592., 345., 751.),
            r(44., 797., 518., 1006.),
        ];
        rt.BeginDraw();
        for (i, tile) in tiles.iter().enumerate() {
            if i == 0 && !full {
                continue;
            }
            rt.SetTransform(&base);
            if i != 0 {
                rt.PushAxisAlignedClip(tile, D2D1_ANTIALIAS_MODE_ALIASED);
            }
            rt.Clear(Some(&D2D1_COLOR_F {
                r: 0.04,
                g: 0.065,
                b: 0.09,
                a: 1.,
            }));
            for &index in &self.stacks[frame.pose] {
                let s = &self.sprites[index];
                if s.name == "00-room" && light.rain && i <= 1 {
                    rt.SetTransform(&base);
                    self.rain(rt, t, view.rain_opacity.unwrap_or(1.));
                }
                let box_ = s.rect;
                if box_.left > tile.right + 32.
                    || box_.right < tile.left - 32.
                    || box_.top > tile.bottom + 32.
                    || box_.bottom < tile.top - 32.
                {
                    continue;
                }
                let mut mat = transform(s, frame, scale, x, y, wind);
                let opacity = match s.name.as_str() {
                    "00e-moon" | "00f-stars" => light.sky,
                    "00b-cloud" => {
                        mat.M31 += scale * 7.6 * (t * 0.19).sin();
                        light.cloud
                    }
                    "00c-mist" => {
                        mat.M31 -= scale * 4.7 * (t * 0.29).sin();
                        light.mist
                    }
                    "20a-sun" => light.sun,
                    "20b-leaf" => {
                        mat.M31 += scale * 4. * wind;
                        light.sun
                    }
                    "60-pool" | "61-glow" => light.lamp,
                    "21-shadow" => light.shadow,
                    "02-envelope" if !self.cache.envelope(view.scene.island.mode) => 0.,
                    "03-note-1" if view.hidden_notes >= 3 => 0.,
                    "03-note-2" if view.hidden_notes >= 2 => 0.,
                    "03-note-3" if view.hidden_notes >= 1 => 0.,
                    "23-steam" => {
                        for j in [0., 0.5] {
                            let p = (t * 0.25 + j).fract();
                            let mut steam = mat;
                            steam.M31 += scale * 3. * (p * 5.).sin();
                            steam.M32 += scale * (6. - 24. * p);
                            rt.SetTransform(&steam);
                            rt.DrawBitmap(
                                &self.bitmaps[index],
                                Some(&box_),
                                0.72 * (p * std::f32::consts::PI).sin().powi(2),
                                D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
                                None,
                            );
                        }
                        continue;
                    }
                    _ => 1.,
                };
                if opacity > 0. {
                    rt.SetTransform(&mat);
                    rt.DrawBitmap(
                        &self.bitmaps[index],
                        Some(&box_),
                        opacity,
                        D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
                        None,
                    );
                }
            }
            if let Some((image, dst)) = &overlay {
                rt.SetTransform(&Matrix3x2 {
                    M11: 1.,
                    M22: 1.,
                    ..Default::default()
                });
                rt.DrawBitmap(
                    image,
                    Some(dst),
                    1.,
                    D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
                    None,
                );
            }
            if i != 0 {
                rt.PopAxisAlignedClip();
            }
        }
        rt.EndDraw(None, None)
    }
    // The mascot occupies a fully opaque part of the notch. Its 40 ms ticks
    // must not advance the room or cause extra full-screen scene draws.
    unsafe fn paint_badge(&self, rt: &ID2D1RenderTarget, st: draw::island::Island) -> Result<()> {
        let (image, dst) = self.cache.image(&self.face, rt, st)?;
        let size = rt.GetPixelSize();
        let (_, scale) = st.geometry(size.width, size.height);
        let clip = D2D_RECT_F {
            left: dst.left + 15. * scale,
            top: 2. * scale,
            right: dst.left + 65. * scale,
            bottom: 51. * scale,
        };
        rt.BeginDraw();
        rt.SetTransform(&Matrix3x2 {
            M11: 1.,
            M22: 1.,
            ..Default::default()
        });
        rt.PushAxisAlignedClip(&clip, D2D1_ANTIALIAS_MODE_ALIASED);
        rt.DrawBitmap(
            &image,
            Some(&dst),
            1.,
            D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
            None,
        );
        rt.PopAxisAlignedClip();
        rt.EndDraw(None, None)
    }
    unsafe fn rain(&self, rt: &ID2D1RenderTarget, t: f32, opacity: f32) {
        // All strokes are behind the opaque room and well inside the overscan of the sky plate.
        for i in 0..155 {
            let depth = (i * 41 % 107) as f32 / 107.;
            let y = 41. + ((i * 157 % 549) as f32 + t * (155. + 105. * depth)) % 549.;
            let seed = ((i as u32 + 1).wrapping_mul(0x9e3779b9)).rotate_left(7);
            let x = 309. + ((seed % 529) as f32 - 0.16 * (y - 41.)).rem_euclid(529.);
            let length = 8. + 10. * depth;
            // Feather both ends inside the geometric aperture. The painted rim
            // has translucent pixels beyond the nominal radius.
            let end = D2D_POINT_2F {
                x: x - 0.16 * length,
                y: y + length,
            };
            let radius = |x: f32, y: f32| (x - 573.).hypot(y - 325.);
            let edge = radius(x, y).max(radius(end.x, end.y));
            if edge >= 261. {
                continue;
            }
            self.brush
                .SetOpacity(opacity * ((261. - edge) / 14.).min(1.));
            rt.DrawLine(
                D2D_POINT_2F { x, y },
                end,
                &self.brush,
                0.75 + 0.52 * depth,
                None,
            );
        }
    }
}
#[derive(Clone, Copy, Default)]
struct View {
    pose: office::Pose,
    sky: office::Sky,
    rain_opacity: Option<f32>,
    hidden_notes: u8,
    scene: Scene,
    minute: u16,
    seconds: f32,
    island: bool,
}
unsafe fn minute() -> u16 {
    let t = GetLocalTime();
    t.wHour * 60 + t.wMinute
}

// Developer-only, raw BGRA to a local pipe. Use the same stage and compositor as the window.
pub unsafe fn film(d: &ID2D1Factory, wic: &IWICImagingFactory) -> Result<()> {
    use std::io::Write;
    let b = wic.CreateBitmap(
        1296,
        864,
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
    let mut stage = Stage::load(&rt, wic)?;
    let mut v = View::default();
    let mut out = std::io::stdout().lock();
    let mut avatar = mascot::Player::default();
    let zero = Instant::now();
    let mut motion = Motion::default();
    let mut next = 0;
    for i in 0..500 {
        let old = v;
        v.scene.period = 1 + i / 125;
        v.scene.rain = v.scene.period == 3;
        v.scene.island.expanded = (183..234).contains(&i);
        v.island = true;
        v.seconds = i as f32 / 25.;
        let now = (i * 40) as u64;
        let goal = match i {
            125..=249 | 330..=442 => mascot::State::Work,
            250..=329 => mascot::State::Wait,
            _ => mascot::State::Idle,
        };
        motion.sync(goal, false);
        if now >= next {
            motion.step();
            next += motion.interval().as_millis() as u64;
        }
        v.scene.island.frame = avatar
            .sample(zero + Duration::from_millis(now), goal, false)
            .0;
        let full = old.island != v.island || old.scene.island != v.scene.island;
        stage.paint(&rt, motion.frame, full, v)?;
        out.write_all(&probe::pixels(&b)?)?;
    }
    out.flush()?;
    Ok(())
}

unsafe fn verify(d: &ID2D1Factory, wic: &IWICImagingFactory) -> Result<()> {
    mascot::verify(d, wic)?;
    let mut log = String::new();
    for (width, height) in [(W, H), (1247, 783), (3120, 2080)] {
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
        let mut stage = Stage::load(&rt, wic)?;

        let mut v = View::default();
        v.scene.period = 2;
        let mut count = 0;
        let mut sample_ms = Vec::new();
        for n in 0..=FRAMES {
            let key = n % FRAMES;
            let sample = [0, 14, 34, 47, 70, 83, 99, 129, 149, 150].contains(&n);
            if width != W && !sample {
                continue;
            }
            v.seconds = n as f32 / 15.;
            let start = Instant::now();
            stage.paint(&rt, key, n == 0, v)?;
            if width == W && n > 0 {
                sample_ms.push(start.elapsed().as_micros());
            }
            if sample {
                compare(&mut stage, &rt, &b, key, v)?;
                if width == W && n < FRAMES {
                    probe::snapshot(wic, &b, &format!("actor-{n}.png"))?;
                }
                count += 1;
            }
        }
        if !sample_ms.is_empty() {
            sample_ms.sort_unstable();
            log += &format!(
                "WIC day incremental frames={} median_us={} p95_us={}\n",
                sample_ms.len(),
                sample_ms[75],
                sample_ms[142]
            );
        }
        for period in 1..=4 {
            for rain in [false, true] {
                v.scene.period = period;
                v.scene.rain = rain;
                v.seconds = 0.;
                v.island = false;
                stage.paint(&rt, 0, true, v)?;
                if width == W {
                    if rain {
                        let rain_frame = probe::pixels(&b)?;
                        stage.brush.SetColor(&D2D1_COLOR_F::default());
                        stage.paint(&rt, 0, true, v)?;
                        let dry = probe::pixels(&b)?;
                        let mut changed = 0;
                        for (p, (before, after)) in rain_frame
                            .chunks_exact(4)
                            .zip(dry.chunks_exact(4))
                            .enumerate()
                        {
                            if before == after {
                                continue;
                            }
                            let x = p as i32 % W as i32 - 573;
                            let y = p as i32 / W as i32 - 325;
                            if x * x + y * y > 263 * 263 {
                                return Err(Error::new(E_FAIL, format!("rain outside at {x} {y}")));
                            }
                            changed += 1;
                        }
                        if changed < 100 {
                            return Err(Error::new(E_FAIL, "雨丝不可见"));
                        }
                        log += &format!("period={period} rain_pixels={changed} outside=0\n");
                        stage.brush.SetColor(&D2D1_COLOR_F {
                            r: 0.78,
                            g: 0.89,
                            b: 1.,
                            a: 0.35,
                        });
                        stage.paint(&rt, 0, true, v)?;
                    }
                    probe::snapshot(
                        wic,
                        &b,
                        &format!("study-{period}-{}.png", if rain { "rain" } else { "clear" }),
                    )?;
                }
                v.island = true;
                v.scene.island.expanded = period == 3;
                v.scene.island.tab = usize::from(rain);
                v.scene.island.frame = 3;
                stage.paint(&rt, 47, true, v)?;
                v.seconds = 2.15;
                stage.paint(&rt, 49, false, v)?;
                compare(&mut stage, &rt, &b, 49, v)?;
                if !rain && (period == 2 || period == 3) {
                    v.scene.island.frame = 4;
                    stage.paint_badge(&rt, v.scene.island)?;
                    compare(&mut stage, &rt, &b, 49, v)?;
                    v.scene.island.frame = 3;
                    stage.paint_badge(&rt, v.scene.island)?;
                    compare(&mut stage, &rt, &b, 49, v)?;
                }
                if width == W && (!rain || period == 3) {
                    probe::snapshot(wic, &b, &format!("integrated-{period}-{rain}.png"))?;
                }
                if width == W && period == 3 && !rain {
                    // Same placement and frame. A source change alone must invalidate
                    // the cached badge, then a switch back must restore every pixel.
                    let original = probe::pixels(&b)?;
                    let mut sample = bridge::empty(true, false);
                    sample.age_minutes = Some(2);
                    sample.data.quota.codex = modules::dashboard(modules::Sample::Normal)
                        .quota
                        .codex
                        .clone();
                    let native = Some(Rc::new(sample));
                    if !stage.cache.set(&native) || stage.cache.set(&native) {
                        return Err(Error::new(E_FAIL, "本机来源缓存失效"));
                    }
                    stage.paint(&rt, 49, true, v)?;
                    if original == probe::pixels(&b)? {
                        return Err(Error::new(E_FAIL, "岛未切换来源"));
                    }
                    probe::snapshot(wic, &b, "status-fixture.png")?;
                    let mut dual = bridge::empty(true, false);
                    dual.age_minutes = Some(2);
                    dual.data.quota = modules::dashboard(modules::Sample::Normal).quota.clone();
                    dual.data.quota.agy.automatic = true;
                    stage.cache.set(&Some(Rc::new(dual)));
                    stage.paint(&rt, 49, true, v)?;
                    probe::snapshot(wic, &b, "gemini-fixture.png")?;
                    let mut network = bridge::empty(true, false);
                    network.selection = Some(crate::flclash::Selection {
                        id: 1,
                        profile: "山河示例".into(),
                        group: "节点选择".into(),
                        node: "香港 01".into(),
                        port: Some(7890),
                    });
                    network.flclash_process = Some(true);
                    network.data.network.sites = [Some(83), Some(133), Some(39)];
                    network.data.network.latency = Some(83);
                    network.measured = Some(Instant::now());
                    stage.cache.set(&Some(Rc::new(network)));
                    let mut demo = v;
                    demo.scene.island.tab = 2;
                    stage.paint(&rt, 49, true, demo)?;
                    probe::snapshot(wic, &b, "flclash-fixture.png")?;
                    let mut direct = bridge::empty(true, false);
                    direct.work = Some(workbench::Status::Ready);
                    direct.inbox = Some(modules::Inbox {
                        pending: 3,
                        total: 21,
                        last_sync: "15:36".into(),
                        ..Default::default()
                    });
                    stage.cache.set(&Some(Rc::new(direct)));
                    demo.scene.island.tab = 1;
                    stage.paint(&rt, 49, true, demo)?;
                    probe::snapshot(wic, &b, "workbench-fixture.png")?;
                    stage.cache.set(&None);
                    stage.paint(&rt, 49, true, v)?;
                    if original != probe::pixels(&b)? {
                        return Err(Error::new(E_FAIL, "切回示例后画面不同"));
                    }
                    log += "status fixture round trip OK\n";
                    let mut wet = v;
                    wet.scene.rain = true;
                    wet.scene.island.weather = weather::Badge::fixture();
                    stage.paint(&rt, 49, true, wet)?;
                    probe::snapshot(wic, &b, "weather-fixture.png")?;
                    wet.seconds += 0.1;
                    stage.paint(&rt, 49, false, wet)?;
                    compare(&mut stage, &rt, &b, 49, wet)?;
                    let mut previous = original;
                    for hidden in 1..=3 {
                        let board = View {
                            hidden_notes: hidden,
                            ..v
                        };
                        stage.paint(&rt, 49, true, board)?;
                        let pixels = probe::pixels(&b)?;
                        let mut delta = 0;
                        for (pos, (a, b)) in pixels
                            .chunks_exact(4)
                            .zip(previous.chunks_exact(4))
                            .enumerate()
                        {
                            if a == b {
                                continue;
                            }
                            let (x, y) = (pos % W as usize, pos / W as usize);
                            if !(1190..1510).contains(&x) || !(185..470).contains(&y) {
                                return Err(Error::new(E_FAIL, format!("便签越界 {x} {y}")));
                            }
                            delta += 1;
                        }
                        if delta < 100 {
                            return Err(Error::new(E_FAIL, "便签没有变化"));
                        }
                        log += &format!("board notes={} changed={delta} outside=0\n", 3 - hidden);
                        probe::snapshot(wic, &b, &format!("board-{}.png", 3 - hidden))?;
                        previous = pixels;
                    }
                    stage.paint(&rt, 49, true, v)?;
                }
                count += 1;
            }
        }
        log += &format!(
            "{width}x{height} matches={count} bytes={} layers={}\n",
            stage.bytes,
            stage.sprites.len()
        );
    }
    std::fs::write("actor-check.log", log)?;
    Ok(())
}
unsafe fn compare(
    stage: &mut Stage,
    rt: &ID2D1RenderTarget,
    b: &IWICBitmap,
    n: usize,
    v: View,
) -> Result<()> {
    let partial = probe::pixels(b)?;
    stage.paint(rt, n, true, v)?;
    let reference = probe::pixels(b)?;
    if partial != reference {
        let width = rt.GetPixelSize().width as usize;
        let j = partial
            .iter()
            .zip(&reference)
            .position(|(a, b)| a != b)
            .unwrap()
            / 4;
        return Err(Error::new(
            E_FAIL,
            format!(
                "actor {width} frame {n} period {} rain {} differs at {},{}",
                v.scene.period,
                v.scene.rain,
                j % width,
                j / width
            ),
        ));
    }
    Ok(())
}
fn scene_hit(office: bool, w: u32, h: u32, x: i32, y: i32) -> Option<usize> {
    let scale = (w as f32 / W as f32).min(h as f32 / H as f32);
    if scale <= 0. {
        return None;
    }
    let x = (x as f32 - w as f32 * 0.5) / scale + W as f32 * 0.5;
    let y = (y as f32 - h as f32 * 0.5) / scale + H as f32 * 0.5;
    if office {
        return office::hit(x, y);
    }
    let inside = |l: f32, t: f32, r: f32, b: f32| x >= l && x <= r && y >= t && y <= b;
    if inside(1216., 470., 1455., 601.) {
        Some(draw::MAILBOX)
    } else if inside(1180., 220., 1510., 440.) {
        Some(draw::TASKS)
    } else if inside(708., 847., 1086., 969.) {
        Some(draw::JOURNAL)
    } else if inside(1110., 847., 1351., 967.) {
        Some(draw::NOTES)
    } else if inside(350., 637., 820., 875.)
        && x >= 350. + (y - 637.) * 0.29
        && x <= 606. + (y - 637.) * 0.32
        || inside(640., 813., 820., 842.)
    {
        Some(draw::LAPTOP)
    } else {
        None
    }
}
// The desktop contains artwork only. A source-sized buffer avoids rendering
// the same 3:2 artwork at twice its native linear resolution. The HWND remains
// full screen. Windows stretches the presented buffer to the client rectangle.
fn render_size(rc: RECT, desktop: bool) -> D2D_SIZE_U {
    let sz = size(rc);
    if !desktop {
        return sz;
    }
    let factor = (sz.width as f64 / W as f64)
        .min(sz.height as f64 / H as f64)
        .max(1.);
    D2D_SIZE_U {
        width: (sz.width as f64 / factor).round() as u32,
        height: (sz.height as f64 / factor).round() as u32,
    }
}
unsafe fn target(
    h: HWND,
    d: &ID2D1Factory,
    assets: &Rc<Assets>,
    desktop: bool,
) -> Result<(ID2D1HwndRenderTarget, Stage)> {
    let mut rc = RECT::default();
    GetClientRect(h, &mut rc)?;
    let rt = d.CreateHwndRenderTarget(
        &D2D1_RENDER_TARGET_PROPERTIES {
            dpiX: 96.,
            dpiY: 96.,
            ..Default::default()
        },
        &D2D1_HWND_RENDER_TARGET_PROPERTIES {
            hwnd: h,
            pixelSize: render_size(rc, desktop && !matches!(assets.art, Artwork::Office(_))),
            presentOptions: D2D1_PRESENT_OPTIONS_RETAIN_CONTENTS,
        },
    )?;
    let stage = Stage::bind(&rt, assets.clone())?;
    Ok((rt, stage))
}
// Exercise the native child surface at physical desktop resolution. The parent
// is a private invisible window. No contacts with Explorer or the real desktop.
pub unsafe fn benchmark(d: &ID2D1Factory, wic: &IWICImagingFactory) -> Result<()> {
    use std::io::Write;
    desktop::register()?;
    let w = GetSystemMetrics(SM_CXSCREEN);
    let h = GetSystemMetrics(SM_CYSCREEN);
    desktop::rehearsal_at(w, h, |child| {
        if IsWindowVisible(child).as_bool() {
            return Err(Error::from(E_FAIL));
        }
        let assets = Rc::new(Assets::read(wic)?);
        let (rt, mut stage) = target(child, d, &assets, true)?;
        let mut v = View::default();
        v.scene.period = 2;
        let mut motion = Motion::default();
        let feed = bridge::Feed::default();
        let cache = assets.sprites.iter().map(|s| s.src.len()).sum::<usize>();
        let mut tools = panels::Panels::default();
        if std::env::args().any(|s| s == "--with-diagnostics") {
            diagnostics::register()?;
            tools.diag = Some(diagnostics::Page::new()?);
        }
        let mut log = std::fs::File::create("phase.log")?;
        writeln!(
            log,
            "cache bytes {} raw {}",
            assets.sprites.iter().map(|s| s.src.len()).sum::<usize>(),
            assets.bytes
        )?;
        let sz = rt.GetPixelSize();
        writeln!(
            log,
            "size {w} {h} buffer {} {} pid {}",
            sz.width,
            sz.height,
            std::process::id()
        )?;
        for (label, mode) in [
            ("warm", Mode::Idle),
            ("idle", Mode::Idle),
            ("work", Mode::Work),
            ("covered", Mode::Work),
            ("restore", Mode::Work),
            ("battery", Mode::Work),
            ("rain", Mode::Wait),
        ] {
            motion.wanted = mode;
            v.scene.conditions.covered = label == "covered";
            v.scene.conditions.simulate_battery = label == "battery";
            v.scene.rain = label == "rain";
            let sched = v.scene.conditions.schedule();
            let first = Instant::now();
            if sched != Schedule::Hidden {
                stage.paint(&rt, motion.frame, true, v)?;
            }
            let start = Instant::now();
            let duration = Duration::from_secs(if label == "warm" { 3 } else { 7 });
            let end = start + duration;
            writeln!(
                log,
                "start {label} initial_us {}",
                (start - first).as_micros()
            )?;
            let mut frames = 0;
            let mut due = start;
            let mut msg = MSG::default();
            while Instant::now() < end {
                while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                    let live = diagnostics::Live {
                        scene: Scene {
                            desktop: true,
                            ..v.scene
                        },
                        cache: Some(cache),
                        role: diagnostics::role(motion.goal()),
                        ..Default::default()
                    };
                    if tools.diagnostic_event(&msg, live, &feed) {
                        continue;
                    }
                    DispatchMessageW(&msg);
                }
                if !matches!(sched, Schedule::Live(_)) {
                    std::thread::sleep(Duration::from_millis(500));
                    continue;
                }
                let interval = motion.interval();
                due += interval;
                std::thread::sleep(due.min(end).saturating_duration_since(Instant::now()));
                if Instant::now() >= end {
                    break;
                }
                v.seconds += interval.as_secs_f32();
                motion.step();
                stage.paint(&rt, motion.frame, false, v)?;
                frames += 1;
                if let Some(p) = tools.diag.as_mut() {
                    p.frame();
                }
                if due + interval < Instant::now() {
                    due = Instant::now();
                }
            }
            writeln!(
                log,
                "end {label} frames {frames} ms {}",
                start.elapsed().as_millis()
            )?;
            if let Some(p) = tools.diag.as_ref() {
                panels::capture(p.h, Path::new(&format!("diagnostics-{label}.bmp")), true)
                    .map_err(|e| Error::new(E_FAIL, e.to_string()))?;
            }
            if (frames != 0) != matches!(sched, Schedule::Live(_)) {
                return Err(Error::from(E_FAIL));
            }
        }
        Ok(())
    })
}
// A failed dock can be recreated independently of the mounted artwork. A
// deliberate close must stay closed through subsequent shell recovery.
fn keep_dock(
    result: Result<bool>,
    enabled: &mut bool,
    retry: &mut controller::Recovery,
    now: Instant,
) -> bool {
    match result {
        Ok(true) => return true,
        Ok(false) => {
            *enabled = false;
            *retry = controller::Recovery::default();
        }
        Err(_) => retry.lost(now),
    }
    false
}

pub unsafe fn run(d: &ID2D1Factory, wic: &IWICImagingFactory, test: bool) -> Result<()> {
    const ENTER_DESKTOP: u32 = WM_APP + 201;
    let office = crate::PRODUCTION || std::env::args().any(|a| a == "--office");
    let demo_office = office && !crate::PRODUCTION;
    if demo_office {
        // The local panel stores use LOCALAPPDATA. Redirect this process only,
        // before any panel is opened, including keyboard shortcuts.
        let data = Path::new(env!("CARGO_MANIFEST_DIR")).join("out/office-v05/data");
        std::fs::create_dir_all(&data)?;
        std::env::set_var("LOCALAPPDATA", data);
    }
    if crate::PRODUCTION { desktop::register()?; }
    let title = if demo_office { office::TITLE } else { TITLE };
    let assets = Rc::new(if office {
        Assets::office(wic)?
    } else {
        desktop::register()?;
        Assets::read(wic)?
    });
    if test && office {
        office::verify(d, wic, assets.clone())?;
    } else if test {
        verify(d, wic)?;
        desktop::rehearsal(|child| {
            let (dest, mut resources) = target(child, d, &assets, true)?;
            let mut view = View::default();
            view.scene.period = 4;
            view.scene.desktop = true;
            resources.paint(&dest, 0, true, view)?;
            drop((resources, dest));
            let (dest, mut resources) = target(child, d, &assets, true)?;
            resources.paint(&dest, 47, true, view)?;
            resources.paint(&dest, 48, false, view)
        })?;
    }
    let module = GetModuleHandleW(None)?;
    let class = w!("Shanhe.ActorPreview");
    let wc = WNDCLASSW {
        hInstance: module.into(),
        lpszClassName: class,
        hCursor: LoadCursorW(None, IDC_ARROW)?,
        lpfnWndProc: Some(if office { controller::window_proc } else { proc }),
        ..Default::default()
    };
    if RegisterClassW(&wc) == 0 {
        return Err(Error::from_win32());
    }
    let (sw, sh) = (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN));
    let width = (sw * 3 / 4).min(sh * 6 / 5);
    let mut rc = RECT {
        right: width,
        bottom: width * 2 / 3,
        ..Default::default()
    };
    let ex_style = controller::style(crate::PRODUCTION);
    AdjustWindowRectExForDpi(
        &mut rc,
        WS_OVERLAPPEDWINDOW,
        false,
        ex_style,
        GetDpiForSystem(),
    )?;
    let (ww, hh) = (rc.right - rc.left, rc.bottom - rc.top);
    let h = CreateWindowExW(
        ex_style,
        class,
        title,
        WS_OVERLAPPEDWINDOW,
        (sw - ww) / 2,
        (sh - hh) / 2,
        ww,
        hh,
        None,
        None,
        module,
        None,
    )?;
    panels::Panels::register()?;
    let mut tools = panels::Panels::default();
    let cache = if office {
        assets.bytes
    } else {
        assets.sprites.iter().map(|s| s.src.len()).sum::<usize>()
    };
    let mut session: Option<Session> = None;
    let mut recovery = controller::Recovery::default();
    let mut shell_init = desktop::ShellInit::default();
    let mut dock_recovery = controller::Recovery::default();
    let mut surface_failed = false;
    let mut dock: Option<floating::Dock> = None;
    let mut center = if crate::PRODUCTION { Some(settings::Center::new(h)?) } else { None };
    let mut feed = bridge::Feed::default();
    let weather_enabled = crate::PRODUCTION || (office && std::env::args().any(|s| s == "--weather-auto"));
    if !test && weather_enabled {
        feed.weather.select(center.as_ref().map_or(weather::Mode::Auto, |v|v.prefs.weather));
    } else if !test && office {
        feed.weather.select(weather::Mode::Cache);
    }
    if !demo_office && !test && (crate::PRODUCTION || std::env::args().any(|a| a == "--local-status")) {
        feed.select(bridge::Source::Native);
    }
    let mut mini = mascot::Player::default();
    let mut follow = if center.as_ref().is_some_and(|v|v.prefs.follow) {
        activity::Watch::open().ok()
    } else if !office && !test && std::env::args().any(|a| a == "--follow") {
        Some(activity::Watch::open()?)
    } else {
        None
    };
    if follow.is_some() {
        SetWindowTextW(h, FOLLOW)?;
    }

    // A successful production launch never paints the hidden controller.
    // Allocate its target only if we actually enter window fallback.
    let mut graphics = if crate::PRODUCTION && !test {
        None
    } else {
        Some(target(h, d, &assets, false)?)
    };
    let mut s = Scene::default();
    let mut supply = controller::Power::default();
    let mut shower = (!office).then(weather::Shower::default);
    let mut show_island = !std::env::args().any(|arg| arg == "--actor");
    let (mut folding, mut opening_from_desk) = (false, false);
    if demo_office {
        // Use exactly the same isolated demo store as the T panel, including on first launch.
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("out/office-v05/data/LiliDesktop");
        std::fs::create_dir_all(&dir)?;
        shanhe_archive::tasks::Store::preview(&dir.join(panels::TASK_FILE))
            .map_err(|_| Error::new(E_FAIL, "无法初始化编辑部示例待办库"))?;
        tools.restore_board();
    } else if !test {
        tools.configure_sync()?;
    }
    let mut view = View {
        hidden_notes: 3 - tools.board(),
        minute: minute(),
        ..Default::default()
    };
    let mut prev = Instant::now();
    let mut motion = Motion::default();
    let mut dialogue = office::Dialogue::default();
    if crate::PRODUCTION && !test {
        if let Ok(root) = settings::root() {
            dialogue.watch(&root, Instant::now());
        }
    }
    let mut sched = Schedule::Hidden;
    let mut due = Instant::now() + motion.interval();
    let mut notified = WTSRegisterSessionNotification(h, NOTIFY_FOR_THIS_SESSION).is_ok();
    let mut retry_notifications = Instant::now() + Duration::from_secs(5);
    if test {
        let screen = graphics.as_ref().unwrap().0.GetPixelSize();
        if !office {
            dock = floating::Dock::create(d, true)?;
        }
        let clicks: &[(u32, u32, usize)] = if office {
            &[(360, 750, 1)]
        } else {
            &[(471, 746, 0), (1330, 552, 1)]
        };
        for &(x, y, tab) in clicks {
            let px = x * screen.width / W;
            let py = y * screen.height / H;
            PostMessageW(
                h,
                WM_LBUTTONDOWN,
                WPARAM(0),
                LPARAM((px | (py << 16)) as isize),
            )?;
            PostMessageW(h, ASSERT_ISLAND, WPARAM(tab), LPARAM(0))?;
            PostMessageW(h, WM_KEYDOWN, WPARAM(27), LPARAM(0))?;
        }
        for key in [50, 32, 51, 49, 32, 48, 115, 82, 116, 73, 27, 72, 72, 27] {
            PostMessageW(h, WM_KEYDOWN, WPARAM(key), LPARAM(0))?;
        }
    } else {
        if crate::PRODUCTION {
            // Arm before dispatching any WM_SIZE/WM_PAINT already queued
            // during creation; never flash the fallback at sign-in.
            recovery.start(Instant::now());
            PostMessageW(h, ENTER_DESKTOP, WPARAM(0), LPARAM(0))?;
        } else {
            let _ = ShowWindow(h, SW_SHOW);
        }
        if SetTimer(h, CHECK, 200, None) == 0 {
            return Err(Error::from_win32());
        }
        PostMessageW(h, REDRAW, WPARAM(0), LPARAM(0))?;
    }
    let mut m = MSG::default();
    let mut health_flags = 0usize;
    let mut probe_flags = 0usize;
    let mut exit_pending = false;
    loop {
        let got = GetMessageW(&mut m, None, 0, 0).0;
        if got < 0 {
            return Err(Error::from_win32());
        }
        if got == 0 {
            break;
        }
        // Keep pumping messages while a confirmed manual report is running.
        // The window's POLL joins its worker before the next CHECK may exit.
        if exit_pending && m.hwnd == h && m.message == WM_TIMER && m.wParam.0 == CHECK
            && !crate::summary_ui::busy()
        {
            exit_pending = false;
            m.message = settings::EXIT_APP;
            m.wParam = WPARAM(0);
            m.lParam = LPARAM(0);
        }
        if m.hwnd == h && m.message == WM_INPUT {
            let clicked = session.as_mut().and_then(|d|d.input.as_mut()).and_then(|input|{
                if s.conditions.locked || sched==Schedule::Hidden {input.cancel();return None;}
                let (w,height)=input.client_size();
                input.click(&m,|x,y|scene_hit(true,w,height,x,y))
            });
            DispatchMessageW(&m);
            match clicked {
                Some((draw::MAILBOX,_,_)) => { let _ = PostMessageW(h, OPEN_HUB, WPARAM(0), LPARAM(0)); },
                Some((id @ (draw::TASKS | draw::NOTES),_,_)) => tools.open(h,id),
                _=>{}
            }
            continue;
        }
        let live = diagnostics::Live {
            scene: s,
            cache: Some(cache),
            island: if session.is_some() {
                dock.as_ref().is_some_and(|i| i.visible())
            } else {
                show_island && sched != Schedule::Hidden
            },
            follow: follow.is_some(),
            role: diagnostics::role(motion.goal()),
        };
        if let Some(c)=center.as_mut(){
            if c.event(&m,h,live,&mut feed,&mut dock,&mut tools){
                if settings::requested(){break;}
                continue;
            }
            if m.hwnd==h{
                let position=dock.as_ref().map_or(c.prefs.center,|i|i.center);
                match m.message{
                    SUMMARY_TICK if crate::PRODUCTION=>{
                        c.check_reports(tools.screen_ready() && tools.pending_cards().is_some(),live,&feed,position);
                        let _=SetPropW(h,w!("Shanhe.Summary.Checked"),HANDLE(m.wParam.0 as *mut _));
                        continue;
                    }
                    OPEN_HUB=>{
                        if !s.conditions.locked {
                            if let Err(e) = hub::show(h, tools.pending_cards(), tools.task_screen().map(|v| v.0)) {
                                let msg = HSTRING::from(format!("无法打开小狸工作台。\n{e}"));
                                crate::confirm::ask(h, &msg, w!("小狸工作台"), MB_OK);
                            }
                        }
                        continue;
                    }
                    HUB_ACTION=>{
                        if s.conditions.locked { continue; }
                        match m.wParam.0 {
                            1 => tools.cards(h, feed.source()),
                            2 => tools.open(h, draw::TASKS),
                            3 => tools.open(h, draw::NOTES),
                            4 => tools.open(h, draw::JOURNAL),
                            5 => crate::wechat::open_window(h, &tools, false),
                            6 => { let _ = PostMessageW(h, OPEN_SUMMARY, WPARAM(0), LPARAM(0)); }
                            7 => { let _ = PostMessageW(h, OPEN_SETTINGS, WPARAM(0), LPARAM(0)); }
                            _ => {}
                        }
                        continue;
                    }
                    OPEN_SUMMARY=>{
                        if let Err(e) = crate::summary_ui::show(h) {
                            let msg = HSTRING::from(format!("无法打开工作总结。\n{e}"));
                            crate::confirm::ask(h, &msg, w!("工作总结"), MB_OK);
                        }
                        continue;
                    }
                    OPEN_SETTINGS=>{
                        if m.wParam.0==1{c.save_follow(h,live.follow);}
                        c.open(live,&feed,position);continue;
                    }
                    settings::OPEN_DIAG=>{tools.show_diag(live,&feed);continue;}
                    settings::TRAY_MENU|settings::TRAY_RELOAD=>{
                        let reload = m.message == settings::TRAY_RELOAD;
                        c.tray(h, reload, m.wParam.0);
                        if reload && session.is_none() {
                            recovery.retry_desktop(Instant::now());
                        }
                        continue;
                    }
                    WM_TIMER if m.wParam.0==CHECK=>{
                        c.tick(tools.screen_ready() && tools.pending_cards().is_some(),live,&feed,position);
                    }
                    _=>{}
                }
            }
        }
        if m.hwnd != h {
            if let Some(island) = dock.as_mut().filter(|i| i.h == m.hwnd) {
                let mut conditions = s.conditions;
                conditions.covered = false;
                let dispatched = island.dispatch(
                    d,
                    m,
                    &mut feed,
                    &mut tools,
                    h,
                    motion.goal(),
                    live,
                    !matches!(conditions.schedule(), Schedule::Live(_)),
                );
                let keep = if crate::PRODUCTION {
                    keep_dock(dispatched, &mut show_island, &mut dock_recovery, Instant::now())
                } else {
                    dispatched?
                };
                if !keep {
                    dock.take();
                }
                continue;
            }
            if tools.diagnostic_event(&m, live, &feed) {
                continue;
            }
            tools.dispatch(&m);
            let hidden = 3 - tools.board();
            // Hidden -> visible always repaints from the latest projection.
            // Do not clone task titles and queue REDRAW on each panel message
            // while the retained background intentionally remains stale.
            let screen_changed = office && sched != Schedule::Hidden && graphics.as_ref()
                .and_then(|(_, stage)| stage.office.as_ref())
                .is_some_and(|canvas| canvas.tasks != tools.task_screen());
            if (hidden != view.hidden_notes && !office) || screen_changed {
                view.hidden_notes = hidden;
                PostMessageW(h, REDRAW, WPARAM(0), LPARAM(0))?;
            }
            continue;
        }
        let mut full = true;
        let mut request = None;
        let mut check = m.message != WM_TIMER || m.wParam.0 == CHECK || m.wParam.0 == END_TRIAL;
        match m.message {
            ENTER_DESKTOP if crate::PRODUCTION && session.is_none() => {
                recovery.start(Instant::now());
            }
            ASSERT_ISLAND if test => {
                if !s.island.expanded || s.island.tab != m.wParam.0 {
                    return Err(Error::new(E_FAIL, "书斋物件未打开指定面板"));
                }
                continue;
            }
            WM_CLOSE | settings::EXIT_APP if crate::PRODUCTION || m.message == WM_CLOSE => {
                match controller::close(crate::PRODUCTION, m.message == settings::EXIT_APP) {
                    controller::Close::Return => {
                        let _ = ShowWindow(h, SW_HIDE);
                        if session.is_none() {
                            recovery.start(Instant::now());
                        }
                    }
                    controller::Close::Exit => {
                        let Some(_pause) = crate::summary_ui::pause_if_idle() else {
                            exit_pending = true;
                            continue;
                        };
                        exit_pending = false;
                        if tools.finish() {
                            break;
                        }
                        continue;
                    }
                }
            }
            WM_KEYDOWN => {
                if m.lParam.0 & (1 << 30) != 0 {
                    continue;
                }
                match m.wParam.0 {
                    68 if !demo_office
                        && !test
                        && session.is_none()
                        && !s.conditions.locked
                        && GetKeyState(VK_MENU.0 as i32) >= 0 =>
                    {
                        if crate::PRODUCTION {
                            recovery.retry_desktop(Instant::now());
                        } else {
                            request = Some(GetKeyState(VK_CONTROL.0 as i32) >= 0);
                        }
                    }
                    27 if s.island.expanded => {
                        s.island.close();
                    }
                    72 => {
                        s.island.close();
                        show_island = !show_island;
                    }
                    73 => {
                        show_island = true;
                        opening_from_desk = true;
                        if s.island.expanded {
                            s.island.close()
                        } else {
                            s.island.expanded = true;
                        }
                    }
                    80 if !test => {
                        tools.show_diag(live, &feed);
                        continue;
                    }
                    82 if !office => {
                        if feed.weather.badge.mode != weather::Mode::Auto {
                            feed.weather.select(weather::Mode::Manual);
                        }
                        s.rain = !s.rain;
                        view.rain_opacity = None;
                    }
                    120 if (!office || weather_enabled) && !test && session.is_none() => {
                        if !floating::choose_weather(h, &mut feed)? {
                            continue;
                        }
                        if feed.weather.badge.mode != weather::Mode::Manual {
                            show_island = true;
                            s.island.expanded = true;
                            opening_from_desk = true;
                        }
                    }
                    112..=115 => s.period = m.wParam.0 - 111,
                    116 => s.period = 0,
                    118 | 119 if !demo_office && !test && session.is_none() => {
                        if m.wParam.0 == 118 {
                            feed.select(
                                if !crate::PRODUCTION
                                    && matches!(
                                        feed.source(),
                                        bridge::Source::Native | bridge::Source::Workbench
                                    )
                                {
                                    bridge::Source::Demo
                                } else {
                                    bridge::Source::Native
                                },
                            );
                        } else if !floating::choose(h, &mut feed)? {
                            continue;
                        }
                        show_island = true;
                        opening_from_desk = true;
                        s.island.mode = modules::Sample::Normal;
                        s.island.expanded = true;
                        tools.close_desk();
                        s.island.tab = usize::from(feed.source() == bridge::Source::Workbench);
                        s.island.draft = false;
                    }
                    117 if !demo_office && !test => {
                        if follow.take().is_some() {
                            motion.sync(mascot::State::Idle, !matches!(sched, Schedule::Live(_)));
                            SetWindowTextW(h, TITLE)?;
                        } else {
                            match activity::Watch::open() {
                                Ok(w) => {
                                    follow = Some(w);
                                    SetWindowTextW(h, FOLLOW)?;
                                }
                                Err(_) => {
                                    MessageBoxW(
                                        h,
                                        w!("本机 Codex 事件目录不可用，保留手动模式。"),
                                        w!("小狸书斋"),
                                        MB_ICONINFORMATION,
                                    );
                                }
                            }
                        }
                    }
                    66 => s.conditions.simulate_battery = !s.conditions.simulate_battery,
                    27 if crate::PRODUCTION => {
                        PostMessageW(h, WM_CLOSE, WPARAM(0), LPARAM(0))?;
                        continue;
                    }
                    27 => {
                        if tools.finish() {
                            break;
                        }
                        continue;
                    }
                    32 => s.conditions.paused = !s.conditions.paused,
                    48..=51 => {
                        if follow.take().is_some() {
                            SetWindowTextW(h, TITLE)?;
                        }
                        motion.wanted = match m.wParam.0 {
                            48 => Mode::Reel,
                            49 => Motion::tasks(0, 0),
                            50 => Motion::tasks(1, 0),
                            _ => Motion::tasks(0, 1),
                        };
                        if motion.wanted == Mode::Reel || !matches!(sched, Schedule::Live(_)) {
                            motion.frame = [0, 0, 36, 76][m.wParam.0 - 48];
                        }
                    }
                    74 | 78 | 84 => {
                        tools.open(
                            h,
                            match m.wParam.0 {
                                74 => draw::JOURNAL,
                                78 => draw::NOTES,
                                _ => draw::TASKS,
                            },
                        );
                        continue;
                    }
                    _ => continue,
                }
            }
            BLUR | WM_MOUSELEAVE => {
                if !s.island.expanded {
                    continue;
                }
                s.island.close();
            }
            WM_MOUSEMOVE | WM_LBUTTONDOWN => {
                if s.conditions.locked || session.is_some() {
                    continue;
                }
                let Some((rt, _)) = graphics.as_ref() else {
                    continue;
                };
                let sz = rt.GetPixelSize();
                let x = m.lParam.0 as i16 as i32;
                let y = (m.lParam.0 >> 16) as i16 as i32;
                let click = m.message == WM_LBUTTONDOWN;
                let bypass = !test && GetKeyState(VK_MENU.0 as i32) < 0;
                let before = s.island;
                let part_hit = if show_island {
                    s.island.hit(sz.width, sz.height, x, y)
                } else {
                    None
                };
                if let Some(part) = part_hit.filter(|_| !bypass) {
                    opening_from_desk = false;
                    if folding {
                        let _ = KillTimer(h, FOLD);
                        folding = false;
                    }
                    if !s.island.expanded {
                        let _ = TrackMouseEvent(&mut TRACKMOUSEEVENT {
                            cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                            dwFlags: TME_LEAVE,
                            hwndTrack: h,
                            dwHoverTime: 0,
                        });
                        s.island.expanded = true;
                        if part < 3 {
                            s.island.tab = part
                        }
                    } else {
                        s.island.hot = Some(part);
                        if click
                            && !test
                            && part == draw::island::CARDS
                            && (crate::PRODUCTION || feed.source() == bridge::Source::Workbench
                                || (feed.source() == bridge::Source::Demo
                                    && s.island.mode == modules::Sample::Normal))
                        {
                            s.island.close();
                            tools.cards(h, feed.source());
                        }
                        if click
                            && !test
                            && matches!(part, draw::island::GEMINI | draw::island::AUTO_GEMINI)
                        {
                            feed.gemini(part == draw::island::AUTO_GEMINI);
                        }
                        if click && !test && part == draw::island::SPEED {
                            feed.measure();
                        }
                        if click && part == draw::island::SWITCH {
                            if feed.snapshot.is_some() {
                                feed.refresh();
                            } else {
                                s.island.mode = s.island.mode.next();
                            }
                            s.island.draft = false;
                        }
                        if click && part == draw::island::DRAFT && feed.snapshot.is_none() {
                            s.island.draft = !s.island.draft;
                        }
                        if click && part < 3 {
                            s.island.tab = part
                        }
                        if click && (3..=5).contains(&part) && !test {
                            s.island.close();
                            tools.open(h, draw::JOURNAL + part - 3);
                        }
                    }
                    if s.island == before
                        && !(click
                            && matches!(
                                part,
                                draw::island::SWITCH
                                    | draw::island::SPEED
                                    | draw::island::GEMINI
                                    | draw::island::AUTO_GEMINI
                            )
                            && feed.snapshot.is_some())
                    {
                        continue;
                    }
                } else if !click {
                    if s.island.expanded && !folding && !opening_from_desk {
                        folding = SetTimer(h, FOLD, 200, None) != 0;
                        if !folding {
                            s.island.close()
                        } else {
                            continue;
                        }
                    } else {
                        continue;
                    }
                } else {
                    s.island.close();
                    opening_from_desk = false;
                    match scene_hit(office, sz.width, sz.height, x, y) {
                        Some(draw::MAILBOX) if office && !test => { let _ = PostMessageW(h, OPEN_HUB, WPARAM(0), LPARAM(0)); },
                        Some(id @ (draw::LAPTOP | draw::MAILBOX)) => {
                            let _ = KillTimer(h, FOLD);
                            folding = false;
                            opening_from_desk = true;
                            show_island = true;
                            s.island.expanded = true;
                            s.island.tab = usize::from(id == draw::MAILBOX);
                            let _ = TrackMouseEvent(&mut TRACKMOUSEEVENT {
                                cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                                dwFlags: TME_LEAVE,
                                hwndTrack: h,
                                dwHoverTime: 0,
                            });
                        }
                        Some(id @ (draw::JOURNAL | draw::NOTES | draw::TASKS)) => {
                            if !test {
                                tools.open(h, id)
                            }
                        }

                        None if before == s.island => continue,
                        _ => {}
                    }
                }
            }
            WM_TIMER if m.wParam.0 == FOLD => {
                let _ = KillTimer(h, FOLD);
                if !folding {
                    continue;
                }
                folding = false;
                s.island.close();
            }
            SESSION => match m.wParam.0 as u32 {
                WTS_SESSION_LOCK => {
                    tools.close_desk();
                    s.conditions.locked = true;
                    s.island.close();
                }
                WTS_SESSION_UNLOCK => s.conditions.locked = false,
                _ => continue,
            },
            controller::POWER_EVENT => {
                supply.notice(m.wParam.0 as u32, Instant::now());
            }
            REDRAW => {}
            WM_TIMER if m.wParam.0 == mascot::PULSE => {
                if sched == Schedule::Hidden || session.is_some() || !show_island {
                    let _ = KillTimer(h, mascot::PULSE);
                    continue;
                }
                if !mini.update(
                    h,
                    &mut s.island.frame,
                    motion.goal(),
                    !matches!(sched, Schedule::Live(_)),
                ) {
                    continue;
                }
                full = false;
            }
            WM_TIMER if m.wParam.0 == CHECK => {
                if !notified && Instant::now() >= retry_notifications {
                    // On sign-in the session service may start after Explorer.
                    notified = WTSRegisterSessionNotification(h, NOTIFY_FOR_THIS_SESSION).is_ok();
                    retry_notifications = Instant::now() + Duration::from_secs(5);
                }
                let reminders = dock.as_ref().is_some_and(|i| i.ding_alerts_enabled());
                full = tools.sync_tick(s.conditions.locked, reminders);
                s.island.pending_cards = tools.pending_cards();
                if full {
                    view.hidden_notes = 3 - tools.board();
                    if crate::PRODUCTION && session.is_some() {
                        full = sched != Schedule::Hidden && graphics.as_ref()
                            .and_then(|(_, stage)| stage.office.as_ref())
                            .is_none_or(|canvas| office::changed(
                                view.scene.island.pending_cards,
                                s.island.pending_cards,
                                canvas.tasks.as_ref(),
                                tools.task_screen().as_ref(),
                            ));
                    }
                }
            }
            WM_TIMER if m.wParam.0 == TICK => {
                if !matches!(sched, Schedule::Live(_)) {
                    continue;
                }
                let now = Instant::now();
                // A queued animation tick can be the first message after a
                // long pause. Revalidate power and host before advancing.
                check = office && now.duration_since(prev) >= Duration::from_secs(1);
                let ready = !check && now >= due;
                if check {
                    prev = now;
                    due = now + motion.interval();
                }
                if ready {
                    view.seconds += (now - prev).as_secs_f32().min(0.2);
                    prev = now;
                    motion.step();
                    let frame_time = motion.interval();
                    due += frame_time;
                    if due <= now {
                        due = now + frame_time;
                    }
                }
                let delay = (due - now).as_micros().div_ceil(1000).clamp(10, 100) as u32;
                if SetTimer(h, TICK, delay, None) == 0 {
                    return Err(Error::from_win32());
                }
                if !ready && !check {
                    continue;
                }
                full = check;
            }
            _ => {
                let _ = TranslateMessage(&m);
                DispatchMessageW(&m);
                continue;
            }
        }
        let now = Instant::now();
        let blocked = supply.blocked(s.conditions.locked, now);
        if check && !blocked {
            supply.sample(&mut s);
        }
        if crate::PRODUCTION && session.is_none()
            && check && recovery.desktop_ready(now, blocked)
        {
            request = Some(false);
        }
        if let Some(timed) = request {
            // Automatic recovery must not discard edits or close existing panels.
            if !crate::PRODUCTION && !tools.finish() {
                continue;
            }
            let attempt = (|| -> Result<_> {
                let layer = if crate::PRODUCTION && !test && !timed {
                    desktop::Layer::prepare_office(&mut shell_init)?
                } else {
                    desktop::Layer::prepare()?
                };
                let (dest, mut resources) = target(layer.hwnd, d, &assets, true)?;
                view.hidden_notes = 3 - tools.board();
                let mut paper = view;
                paper.scene = s;
                paper.scene.desktop = true;
                paper.island = false;
                paper.minute = minute();
                if office {
                    // The first frame is presented before the normal CHECK pass.
                    paper.sky = office::Sky::at(paper.minute, feed.weather.badge.office_rain());
                    view.sky = paper.sky;
                    paper.pose = dialogue.update(motion.goal(), view.seconds);
                }
                if !matches!(supply.schedule(&paper.scene), Schedule::Live(_)) {
                    paper.pose.freeze();
                }
                sync_scene_feed(&mut resources.cache, &feed.snapshot, office);
                if let Some(canvas) = resources.office.as_mut() {
                    canvas.tasks = tools.task_screen();
                }
                resources.paint(&dest, motion.frame, true, paper)?;
                layer.reveal()?;
                let input=if office { Some(desktop::office_input::OfficeInput::enable(h,&layer)?) } else {None};
                if timed && SetTimer(h, END_TRIAL, desktop::DEADLINE.as_millis() as u32, None) == 0
                {
                    return Err(Error::from_win32());
                }
                if !crate::PRODUCTION && show_island && dock.is_none() {
                    dock = floating::Dock::create(d, false)?;
                }
                Ok((Session { input, layer, timed }, dest, resources))
            })();
            match attempt {
                Ok((desk, dest, resources)) => {
                    s.island.close();
                    let _ = KillTimer(h, FOLD);
                    folding = false;
                    let _ = KillTimer(h, mascot::PULSE);
                    if crate::PRODUCTION {
                        recovery.attached(Instant::now());
                        if show_island && dock.is_none() {
                            dock_recovery.start(now);
                        }
                    }
                    graphics = Some((dest, resources));
                    session = Some(desk);
                    s.desktop = true;
                    let _ = SetWindowTextW(
                        h,
                        if timed {
                            w!("狸狸通讯社 · 桌面试用 60 秒，点击返回")
                        } else if crate::PRODUCTION {
                            w!("狸狸通讯社 · 桌面运行中")
                        } else {
                            w!("狸狸通讯社 · 桌面运行中，点击返回")
                        },
                    );
                    let _ = ShowWindow(h, if crate::PRODUCTION { SW_HIDE } else { SW_SHOWMINNOACTIVE });
                    full = true;
                }
                Err(_) if crate::PRODUCTION => {
                    recovery.lost(Instant::now());
                    full = true;
                }
                Err(e) => {
                    let _ = ShowWindow(h, SW_RESTORE);
                    MessageBoxW(
                        h,
                        &HSTRING::from(format!("未进入桌面模式。\n{e}")),
                        w!("小狸书斋"),
                        MB_ICONINFORMATION,
                    );
                    continue;
                }
            }
        }
        if let Some(desk) = &session {
            if surface_failed || !IsWindow(desk.layer.hwnd).as_bool()
                || (check && (!blocked || desk.timed)
                    && (desk.end(h)
                        || (desk.timed && m.message == WM_TIMER && m.wParam.0 == END_TRIAL)))
            {
                let _ = KillTimer(h, END_TRIAL);
                graphics = None;
                session.take();
                s.desktop = false;
                surface_failed = false;
                if crate::PRODUCTION {
                    // Keep the independent island and its reminder state intact
                    // across short shell outages. Recheck even on a render tick.
                    recovery.lost(Instant::now());
                    check = true;
                } else {
                    dock.take();
                    let _ = SetWindowTextW(h, if follow.is_some() { FOLLOW } else { TITLE });
                }
                full = true;
            }
        }
        // Use the existing CHECK timer. A missing display, failed target or
        // unavailable session service cannot undo a successful desktop mount.
        if crate::PRODUCTION && session.is_some() && show_island && dock.is_none()
            && check && dock_recovery.ready(now, blocked)
        {
            match floating::Dock::create(d, false) {
                Ok(Some(mut island)) => {
                    if let Some(c) = center.as_ref() {
                        island.center = c.prefs.center;
                    }
                    dock = Some(island);
                    dock_recovery.attached(Instant::now());
                }
                Ok(None) | Err(_) => dock_recovery.lost(Instant::now()),
            }
        }
        if crate::PRODUCTION && session.is_none() {
            if recovery.pending() {
                if IsWindowVisible(h).as_bool() {
                    let _ = ShowWindow(h, SW_HIDE);
                }
            } else if !IsWindowVisible(h).as_bool() && !blocked {
                dock.take();
                dock_recovery = controller::Recovery::default();
                let _ = SetWindowTextW(h, w!("狸狸通讯社 · 桌面暂不可用    Ctrl+D 重试    从托盘菜单退出"));
                let _ = ShowWindow(h, SW_SHOWNOACTIVATE);
                full = true;
                check = true;
            }
        }
        let surface = session.as_ref().map_or(h, |desk| desk.layer.hwnd);
        if check {
            let current = minute();
            if current != view.minute {
                view.minute = current;
                full |= show_island && session.is_none();
                if let Artwork::Study(palette) = &assets.art {
                    full |= s.period == 0
                        && graphics.as_ref().is_some_and(|(_, stage)| {
                            Some(palette.at(0, current, s.rain)) != stage.last
                        });
                }
            }
            s.conditions.covered = blocked || (!test
                && session.as_ref().map_or_else(
                    || recovery.pending() || obscured(h),
                    |desk| desk.layer.covered(),
                ));
            let next = supply.schedule(&s);
            if office && next != Schedule::Hidden && m.message == WM_TIMER && m.wParam.0 == CHECK {
                full |= dialogue.refresh(Instant::now());
            }
            if !s.conditions.locked && next != Schedule::Hidden {
                let badge = feed.weather.tick();
                let prev_badge = s.island.weather;
                s.island.weather = badge;
                full |= prev_badge != badge && show_island && session.is_none();
                if let Some(shower) = shower.as_mut() {
                    let wet = shower.update(
                        badge.rain(),
                        s.rain,
                        Instant::now(),
                        matches!(next, Schedule::Live(_)) && matches!(sched, Schedule::Live(_)),
                    );
                    let raining = wet > 0.;
                    full |= s.rain != raining;
                    s.rain = raining;
                    view.rain_opacity = Some(wet);
                } else {
                    // Office light is static, including on battery. The first
                    // visible check after a pause samples both inputs together.
                    s.rain = badge.office_rain();
                    full |= view.sky.update(current, s.rain);
                }
            }
            if let Some(w) = follow.as_mut().filter(|_| !blocked) {
                match w.poll() {
                    Ok(state) => {
                        full |= motion.sync(state, !matches!(next, Schedule::Live(_)));
                    }
                    Err(_) => {
                        follow = None;
                        motion.sync(mascot::State::Idle, true);
                        let _ = SetWindowTextW(h, w!("狸狸通讯社 · 本机联动中断，F6 重试"));
                        full = true;
                    }
                }
            }

            if next != Schedule::Hidden && session.is_none() && show_island {
                full |= feed.tick(matches!(next, Schedule::Live(_)));
            }
            if let Some((_, stage)) = graphics.as_mut() {
                full |= sync_scene_feed(&mut stage.cache, &feed.snapshot, office && s.desktop);
            }
            // Volatile readiness bits only, for verifying a desktop launch without
            // taking a screenshot or exporting titles, credentials or locations.
            if crate::PRODUCTION && m.message == WM_TIMER && m.wParam.0 == CHECK {
                // The dock skips its own ticks while hidden by another app.
                if !s.conditions.locked && session.is_some() && dock.as_ref().is_some_and(|i| !i.visible()) {
                    feed.tick_local();
                }
                // No site names, addresses or timings exposed. 1 means active,
                // 2..5 mean completed with zero to three successful probes.
                let probes=feed.snapshot.as_deref().map_or(0,|v|{
                    if v.testing {1} else if v.measured.is_some() {
                        2 + v.data.network.sites.iter().flatten().count()
                    }else{0}
                });
                if probe_flags!=probes {
                    let _=SetPropW(h,w!("Shanhe.Office.Probes"),HANDLE(probes as *mut _));
                    probe_flags=probes;
                }
                let flags = 1 | (usize::from(session.is_some()) << 1)
                    | (usize::from(tools.screen_ready()) << 2)
                    | (usize::from(s.island.pending_cards.is_some()) << 3)
                    | (usize::from(feed.weather.badge.available()) << 4)
                    | (usize::from(follow.is_some()) << 5)
                    | (usize::from(dock.is_some()) << 6)
                    | (usize::from(feed.weather.badge.problem().is_some()) << 7);
                if health_flags != flags {
                    let _ = SetPropW(h, w!("Shanhe.Office.Ready"), HANDLE(flags as *mut _));
                    health_flags = flags;
                }
            }
            if next != sched {
                if next == Schedule::Hidden {
                    if let Some(input) = session.as_mut().and_then(|desk| desk.input.as_mut()) {
                        input.cancel();
                    }
                }
                let _ = KillTimer(h, TICK);
                due = Instant::now() + motion.interval();
                if matches!(next, Schedule::Live(_))
                    && SetTimer(
                        h,
                        TICK,
                        motion.interval().as_micros().div_ceil(1000) as u32,
                        None,
                    ) == 0
                {
                    return Err(Error::from_win32());
                }
                sched = next;
                prev = Instant::now();
                full = true;
            } else if !full {
                continue;
            }
        }
        if sched == Schedule::Hidden {
            let _ = KillTimer(h, mascot::PULSE);
            continue;
        }
        if graphics.is_none() {
            graphics = Some(target(surface, d, &assets, s.desktop)?);
            full = true;
        }
        let (rt, stage) = graphics.as_mut().unwrap();
        full |= sync_scene_feed(&mut stage.cache, &feed.snapshot, office && s.desktop);
        if let Err(e) = GetClientRect(surface, &mut rc) {
            if crate::PRODUCTION && s.desktop {
                surface_failed = true;
                continue;
            }
            return Err(e);
        }
        let sz = render_size(rc, s.desktop && !office);
        let mut paws_only = false;
        if office {
            let mut pose = dialogue.update(motion.goal(), view.seconds);
            if !matches!(sched, Schedule::Live(_)) {
                pose.freeze();
            }
            if !full
                && m.message == WM_TIMER
                && m.wParam.0 == TICK
                && sz == rt.GetPixelSize()
            {
                if pose == view.pose { continue; }
                // The window target retains the previous frame. A typing tick
                // needs only the two opaque arm patches; leave all UI untouched.
                paws_only = pose.only_paws_changed(view.pose);
            }
            view.pose = pose;
            if !paws_only {
                if let Some(canvas) = stage.office.as_mut() {
                    canvas.tasks = tools.task_screen();
                }
            }
        }
        view.scene = s;
        view.island = show_island && session.is_none();
        if view.island {
            mini.update(
                h,
                &mut s.island.frame,
                motion.goal(),
                !matches!(sched, Schedule::Live(_)),
            );
            view.scene.island.frame = s.island.frame;
        } else {
            let _ = KillTimer(h, mascot::PULSE);
        }
        let result = (|| -> Result<()> {
            if sz != rt.GetPixelSize() {
                rt.Resize(&sz)?;
                full = true;
            }
            if paws_only {
                stage.office.as_ref().unwrap().paint(stage, rt, view, true)
            } else if !full && m.message == WM_TIMER && m.wParam.0 == mascot::PULSE {
                stage.paint_badge(rt, view.scene.island)
            } else {
                stage.paint(rt, motion.frame, full, view)
            }
        })();
        if result.is_ok() && m.message == WM_TIMER && m.wParam.0 == TICK {
            if let Some(p) = tools.diag.as_mut() {
                p.frame();
            }
        }
        if let Err(e) = result {
            // Explorer can destroy the child between the position check and
            // EndDraw. Let the same bounded recovery own failed recreations.
            let rebuilt = (|| -> Result<_> {
                if e.code() != D2DERR_RECREATE_TARGET {
                    return Err(e);
                }
                graphics.take();
                let (rt, mut stage) = target(surface, d, &assets, s.desktop)?;
                sync_scene_feed(&mut stage.cache, &feed.snapshot, office && s.desktop);
                if let Some(canvas) = stage.office.as_mut() {
                    canvas.tasks = tools.task_screen();
                }
                stage.paint(&rt, motion.frame, true, view)?;
                Ok((rt, stage))
            })();
            match rebuilt {
                Ok(pair) => graphics = Some(pair),
                Err(_) if crate::PRODUCTION && s.desktop => surface_failed = true,
                Err(e) => return Err(e),
            }
        }
    }
    if notified {
        let _ = WTSUnRegisterSessionNotification(h);
    }
    drop(center);
    drop(graphics);
    drop(dock);
    drop(session);
    let _ = DestroyWindow(h);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn dock_device_loss_is_bounded_and_preserves_draft() -> anyhow::Result<()> {
        let mut retry = controller::Recovery::default();
        let mut enabled = true;
        let mut now = Instant::now();
        unsafe {
            panels::with_unsaved_note(|_| {
                retry.attached(now);
                for delay in [1, 2, 4, 8, 15, 30] {
                    let lost = Err(Error::from(D2DERR_RECREATE_TARGET));
                    assert!(!keep_dock(lost, &mut enabled, &mut retry, now));
                    assert!(enabled);
                    assert!(!retry.ready(now, false));
                    now += Duration::from_secs(delay);
                    assert!(!retry.ready(now, true));
                    assert!(retry.ready(now, false));
                    retry.attached(now);
                }
                assert!(!keep_dock(Err(Error::from(E_FAIL)), &mut enabled, &mut retry, now));
                assert!(!retry.pending());
                assert!(!retry.ready(now + Duration::from_secs(300), false));
            })?;
        }
        Ok(())
    }
    #[test]
    fn closing_embedded_island_keeps_unsaved_editor() -> anyhow::Result<()> {
        let mut retry = controller::Recovery::default();
        let mut enabled = true;
        let now = Instant::now();
        retry.attached(now);
        unsafe {
            panels::with_unsaved_note(|tools| {
                let dispatch = Ok(!floating::close_island(true, tools));
                assert!(!keep_dock(dispatch, &mut enabled, &mut retry, now));
                assert!(!enabled && !retry.pending());
            })?;
        }
        Ok(())
    }
    #[test]
    fn detached_office_ignores_island_only_refreshes() {
        let mut inline = draw::island::Cache::default();
        let mut desktop = draw::island::Cache::default();
        let mut invalidations = [0usize; 2];
        for i in 0..100 {
            let mut data = bridge::empty(true, false);
            data.age_minutes = Some(i);
            let snapshot = Some(Rc::new(data));
            invalidations[0] += usize::from(sync_scene_feed(&mut inline, &snapshot, false));
            invalidations[1] += usize::from(sync_scene_feed(&mut desktop, &snapshot, true));
            assert_eq!(Rc::strong_count(snapshot.as_ref().unwrap()), 2);
            assert!(!sync_scene_feed(&mut inline, &snapshot, false));
        }
        assert_eq!(invalidations, [100, 0]);
        // A reattached window needs the current snapshot immediately.
        let current = Some(Rc::new(bridge::empty(true, false)));
        assert!(sync_scene_feed(&mut desktop, &current, false));
    }

    #[test]
    fn cached_pixels_keep_opaque_and_translucent_colors() {
        let mut original = vec![0; 17000 * 4];
        original.extend([
            12, 34, 56, 255, 89, 21, 66, 255, 11, 22, 33, 1, 1, 2, 3, 254, 0, 0, 0, 0,
        ]);
        let mut packed = Vec::new();
        pack_row(&original, &mut packed);
        let mut result = vec![255; original.len()];
        unpack(&packed, &mut result);
        assert_eq!(original, result);
        assert!(packed.len() < 64);
    }
    #[test]
    fn native_desktop_buffer_and_crisp_window() {
        for (right, bottom) in [(3120, 2080), (1920, 1080), (1280, 720), (1080, 1920)] {
            let rect = RECT {
                right,
                bottom,
                ..Default::default()
            };
            let win = render_size(rect, false);
            let desk = render_size(rect, true);
            assert_eq!(win.width, right as u32);
            assert_eq!(win.height, bottom as u32);
            assert!(desk.width <= win.width && desk.height <= win.height);
            assert!(
                (desk.width as i64 * bottom as i64 - desk.height as i64 * right as i64).abs()
                    < right.max(bottom) as i64
            );
            if right == 3120 {
                assert_eq!((desk.width, desk.height), (W, H));
            }
        }
    }
    #[test]
    fn desktop_objects_track_canvas() {
        for (w, h) in [(1536, 1024), (1247, 783), (3120, 2080), (850, 1100)] {
            let scale = (w as f32 / W as f32).min(h as f32 / H as f32);
            for (x, y, expected) in [
                (460., 705., Some(draw::LAPTOP)),
                (1301., 543., Some(draw::MAILBOX)),
                (1200., 890., Some(draw::NOTES)),
                (875., 911., Some(draw::JOURNAL)),
                (1302., 315., Some(draw::TASKS)),
                (881., 422., None),
                (1032., 763., None),
                (100., 110., None),
            ] {
                assert_eq!(
                    scene_hit(
                        false,
                        w,
                        h,
                        ((x - 768.) * scale + w as f32 * 0.5) as i32,
                        ((y - 512.) * scale + h as f32 * 0.5) as i32
                    ),
                    expected
                );
            }
        }
    }
    #[test]
    fn waiting_has_priority_over_executing() {
        assert_eq!(Motion::tasks(2, 3), Mode::Wait);
        assert_eq!(Motion::tasks(2, 0), Mode::Work);
        assert_eq!(Motion::tasks(0, 3), Mode::Wait);
        assert_eq!(Motion::tasks(0, 0), Mode::Idle);
        assert_eq!(Motion::default().interval(), Duration::from_millis(100));
    }
    #[test]
    fn every_state_can_be_interrupted() {
        for wanted in [Mode::Idle, Mode::Work, Mode::Wait] {
            for frame in 0..FRAMES {
                let mut m = Motion { frame, wanted };
                for i in 0..200 {
                    m.step();
                    assert!(m.frame < FRAMES);
                    if i > 30 {
                        assert!(match wanted {
                            Mode::Idle => m.frame <= 30,
                            Mode::Wait => (72..=96).contains(&m.frame),
                            Mode::Work =>
                                (36..=68).contains(&m.frame) || (100..=126).contains(&m.frame),
                            _ => false,
                        });
                    }
                }
            }
        }
    }
    #[test]
    fn reel_is_exactly_ten_seconds() {
        let mut m = Motion {
            frame: 0,
            wanted: Mode::Reel,
        };
        for i in 0..FRAMES {
            assert_eq!(m.frame, i);
            m.step();
        }
        assert_eq!(m.frame, 0);
    }
}

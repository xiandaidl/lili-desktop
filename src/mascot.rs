//! State-triggered v02 clips. A frame index always addresses a full, aligned square.
use super::*;
use windows::Foundation::Numerics::Matrix3x2;
pub const PULSE: usize = 96;
const NAMES: [&str; 23] = [
    "idle",
    "blink",
    "waiting",
    "working",
    "working-blink",
    "visor-01",
    "visor-02",
    "visor-03",
    "visor-04",
    "visor-05",
    "visor-06",
    "visor-07",
    "visor-08",
    "ear-01",
    "ear-02",
    "ear-03",
    "ear-04",
    "ear-05",
    "ear-06",
    "ear-07",
    "ear-08",
    "ear-09",
    "ear-10",
];
const DOWN: &[usize] = &[5, 6, 7, 8, 9, 10, 11, 12, 3];
const UP: &[usize] = &[12, 11, 10, 9, 8, 7, 6, 5, 0];
const EARS: &[usize] = &[13, 14, 15, 16, 17, 18, 19, 20, 21, 22, 0];
const BLINK: &[usize] = &[1, 1, 1, 0];
const WORK_BLINK: &[usize] = &[4, 4, 4, 3];

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum State {
    #[default]
    Idle,
    Work,
    Wait,
}
impl State {
    fn still(self) -> usize {
        match self {
            Self::Idle => 0,
            Self::Work => 3,
            Self::Wait => 2,
        }
    }
    pub fn combine(running: usize, waiting: usize) -> Self {
        // One pending decision must stay visible while other projects run.
        if waiting > 0 {
            Self::Wait
        } else if running > 0 {
            Self::Work
        } else {
            Self::Idle
        }
    }
}
pub struct Player {
    base: State,
    start: Instant,
    clip: &'static [usize],
    count: u32,
}
impl Default for Player {
    fn default() -> Self {
        Self {
            base: State::Idle,
            start: Instant::now(),
            clip: &[],
            count: 0,
        }
    }
}
impl Player {
    pub fn sample(&mut self, now: Instant, wanted: State, still: bool) -> (usize, Option<u32>) {
        if still {
            self.base = wanted;
            self.start = now;
            self.clip = &[];
            return (wanted.still(), None);
        }
        let mut ms = now.saturating_duration_since(self.start).as_millis() as u32;
        if !self.clip.is_empty() && ms >= self.clip.len() as u32 * 40 {
            self.clip = &[];
            self.start = now;
            ms = 0;
        }
        // Finish any goggle movement before changing direction.
        if self.base != wanted
            && (self.clip.is_empty()
                || self.clip == EARS
                || self.clip == BLINK
                || self.clip == WORK_BLINK)
        {
            self.clip = if self.base == State::Work {
                UP
            } else if wanted == State::Work {
                DOWN
            } else {
                &[]
            };
            self.base = wanted;
            self.start = now;
            ms = 0;
            self.count = 0;
        }
        if self.clip.is_empty() {
            let delay = [4350, 6170, 5280, 7810][self.count as usize % 4];
            if self.base == State::Wait {
                return (2, None);
            }
            if ms < delay {
                return (self.base.still(), Some(delay - ms));
            }
            self.clip = if self.base == State::Work {
                WORK_BLINK
            } else if self.count % 3 == 1 {
                EARS
            } else {
                BLINK
            };
            self.count = self.count.wrapping_add(1);
            self.start = now;
            ms = 0;
        }
        (self.clip[ms as usize / 40], Some(40 - ms % 40))
    }
    pub unsafe fn update(
        &mut self,
        h: HWND,
        frame: &mut usize,
        wanted: State,
        still: bool,
    ) -> bool {
        let (next, ms) = self.sample(Instant::now(), wanted, still);
        if let Some(ms) = ms {
            SetTimer(h, PULSE, ms.max(10), None);
        } else {
            let _ = KillTimer(h, PULSE);
        }
        let change = *frame != next;
        *frame = next;
        change
    }
}
pub struct Atlas {
    images: Vec<ID2D1Bitmap>,
}
impl Atlas {
    pub unsafe fn load(rt: &ID2D1RenderTarget) -> Result<Self> {
        let exe = std::env::current_exe()?;
        let base = exe
            .ancestors()
            .skip(1)
            .take(3)
            .flat_map(|d| {
                [
                    d.join("island-v02"),
                    d.join("美术资源/小狸/灵动岛-v03-黑底/岛仔双眼"),
                ]
            })
            .find(|p| p.join("motion.json").is_file())
            .ok_or_else(|| Error::new(E_FAIL, "缺少灵动岛 v02 素材"))?;
        let invalid = || Error::new(E_FAIL, "灵动岛 v02 动作表与程序不匹配");
        let m: serde_json::Value =
            serde_json::from_slice(&std::fs::read(base.join("motion.json"))?)
                .map_err(|_| invalid())?;
        if m["version"] != "v02" || m["sample_ms"] != 40 || m["frames"] != serde_json::json!(NAMES)
        {
            return Err(invalid());
        }
        for (key, clip) in [
            ("lower", DOWN),
            ("raise", UP),
            ("ear_flick", EARS),
            ("blink", BLINK),
            ("working_blink", WORK_BLINK),
        ] {
            if m["clips"][key]
                != serde_json::json!(clip.iter().map(|i| NAMES[*i]).collect::<Vec<_>>())
            {
                return Err(invalid());
            }
        }
        let wic: IWICImagingFactory =
            CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)?;
        let mut images = Vec::new();
        for side in [32u32, 48] {
            let mut buf = vec![0; (side * side * 4) as usize];
            for name in NAMES {
                light::decode(
                    &wic,
                    &base.join(format!("PNG-{side}/{name}.png")),
                    side,
                    side,
                    &mut buf,
                )?;
                for p in buf.chunks_exact_mut(4) {
                    let alpha = p[3] as u32;
                    for c in &mut p[..3] {
                        *c = ((*c as u32 * alpha + 127) / 255) as u8;
                    }
                }
                images.push(rt.CreateBitmap(
                    D2D_SIZE_U {
                        width: side,
                        height: side,
                    },
                    Some(buf.as_ptr().cast()),
                    side * 4,
                    &D2D1_BITMAP_PROPERTIES {
                        pixelFormat: D2D1_PIXEL_FORMAT {
                            format:
                                windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM,
                            alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                        },
                        dpiX: 96.,
                        dpiY: 96.,
                    },
                )?);
            }
        }
        Ok(Self { images })
    }
    pub unsafe fn draw(&self, rt: &ID2D1RenderTarget, frame: usize) {
        let mut t = Matrix3x2::default();
        rt.GetTransform(&mut t);
        let scale = t.M11.max(0.01);
        let side = (48. * scale).round().max(1.);
        let left = (39. * scale - side * 0.5).round() / scale;
        let top = (28.5 * scale - side * 0.5).round() / scale;
        let rect = D2D_RECT_F {
            left,
            top,
            right: left + side / scale,
            bottom: top + side / scale,
        };
        let index = if side <= 38. { 0 } else { NAMES.len() } + frame;
        rt.DrawBitmap(
            &self.images[index],
            Some(&rect),
            1.,
            D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
            None,
        );
    }
}
pub unsafe fn verify(d: &ID2D1Factory, wic: &IWICImagingFactory) -> Result<()> {
    let b = wic.CreateBitmap(
        8 * 62,
        6 * 60,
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
    let atlas = Atlas::load(&rt)?;
    rt.BeginDraw();
    rt.Clear(Some(&D2D1_COLOR_F {
        r: 0.063,
        g: 0.141,
        b: 0.212,
        a: 1.,
    }));
    for (row, scale) in [1., 32. / 48.].into_iter().enumerate() {
        for (slot, index) in [
            0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20, 21, 22,
        ]
        .into_iter()
        .enumerate()
        {
            let x = (slot % 8 * 62) as f32;
            let y = (row * 180 + slot / 8 * 60) as f32;
            rt.SetTransform(&Matrix3x2 {
                M11: scale,
                M22: scale,
                M31: x + 31. - (39. * scale).round(),
                M32: y + 30. - (28.5 * scale).round(),
                ..Default::default()
            });
            atlas.draw(&rt, index);
        }
    }
    rt.EndDraw(None, None)?;
    let pixels = probe::pixels(&b)?;
    for row in 0..2 {
        let mut hashes = std::collections::HashSet::new();
        for slot in 0..23 {
            let x = slot % 8 * 62;
            let y = row * 180 + slot / 8 * 60;
            let mut tile = Vec::new();
            for i in y..y + 60 {
                let j = (i * 496 + x) * 4;
                tile.extend_from_slice(&pixels[j..j + 62 * 4]);
            }
            if tile.chunks_exact(4).filter(|p| *p != &pixels[..4]).count() < 180 {
                return Err(Error::new(E_FAIL, "头像为空"));
            }
            hashes.insert(tile);
        }
        if hashes.len() < 21 {
            return Err(Error::new(E_FAIL, "头像帧重复"));
        }
    }
    probe::snapshot(wic, &b, "island-frames.png")
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn pending_decisions_stay_visible_across_parallel_projects() {
        for running in [0, 1, 8] {
            for waiting in [1, 2, 7] {
                assert_eq!(State::combine(running, waiting), State::Wait);
            }
        }
        assert_eq!(State::combine(1, 0), State::Work);
        assert_eq!(State::combine(0, 0), State::Idle);
    }

    #[test]
    fn real_timing_and_static_override() {
        let now = Instant::now();
        let mut p = Player::default();
        let mut at =
            |ms, state, still| p.sample(now + std::time::Duration::from_millis(ms), state, still);
        for (i, expected) in DOWN.iter().enumerate() {
            assert_eq!(at(i as u64 * 40, State::Work, false).0, *expected)
        }
        for (i, expected) in UP.iter().enumerate() {
            assert_eq!(at(360 + i as u64 * 40, State::Wait, false).0, *expected)
        }
        assert_eq!(at(720, State::Wait, false), (2, None));
        assert_eq!(at(730, State::Work, true), (3, None));
        assert_eq!(at(740, State::Idle, true), (0, None));
    }
}

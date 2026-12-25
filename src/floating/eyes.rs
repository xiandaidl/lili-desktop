//! Resident eyes adapted from Daozai v0.6.79 pet.rs, pet_expressions.rs,
//! anim.rs, app.rs::update_pet and extras.rs::pet_state.
//! Copyright (c) 2026 小唐的Token and Daozai contributors. MIT, see DAOZAI-LICENSE.txt.
//! Sprite strips under eyes/ are the upstream 16-frame PNGs, embedded unchanged.
use super::*;
use motion::smooth as smoothstep;
use windows::Win32::{
    System::SystemInformation::GetTickCount,
    UI::{
        Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO},
        Shell::SHCreateMemStream,
    },
};

#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
enum PetState {
    #[default]
    Awake,
    Curious,
    Waking,
    Happy,
    Satisfied,
    Worried,
    Focused,
    Dozing,
    Sleeping,
}
fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}
pub fn approach(cur: f32, target: f32, rate: f32, dt: f32) -> f32 {
    cur + (target - cur) * (1.0 - (-rate * dt).exp())
}

/// 确定性的伪随机（0..1），给吉祥物眨眼/张望用，录屏可复现。
pub fn hash01(n: u64) -> f32 {
    let mut x = n.wrapping_mul(0x9E37_79B9_7F4A_7C15);
    x ^= x >> 31;
    x = x.wrapping_mul(0xBF58_476D_1CE4_E5B9);
    x ^= x >> 29;
    (x >> 40) as f32 / (1u64 << 24) as f32
}

pub(crate) fn pointer_gaze(dx: f32, dy: f32) -> [f32; 2] {
    let scale = (dx * dx + dy * dy + 76.0 * 76.0).sqrt();
    [4.5 * dx / scale, 2.5 * dy / scale]
}

#[derive(Clone, Copy)]
struct Eye {
    height: f32,
    spread: f32,
    curve: f32,
    y: f32,
    tilt: f32,
}

impl Eye {
    fn open(height: f32) -> Self {
        Self {
            height,
            spread: 0.0,
            curve: 0.0,
            y: 0.0,
            tilt: 0.0,
        }
    }
    fn arc(spread: f32, curve: f32) -> Self {
        Self {
            spread,
            curve,
            ..Self::open(0.0)
        }
    }
    fn follow(&mut self, goal: Self, dt: f32) {
        self.height = approach(self.height, goal.height, 17.0, dt);
        self.spread = approach(self.spread, goal.spread, 17.0, dt);
        self.curve = approach(self.curve, goal.curve, 17.0, dt);
        self.y = approach(self.y, goal.y, 12.0, dt);
        self.tilt = approach(self.tilt, goal.tilt, 12.0, dt);
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Expression {
    Wink,
    Smug,
    Blush,
    Delighted,
    SideGlance,
    Praised,
    Heart,
    Giggle,
    ShyPeek,
    Scan,
    Peek,
    Search,
}

impl Expression {
    fn times(self) -> [f32; 16] {
        if self as usize >= 9 {
            [
                0.35, 0.13, 0.15, 0.18, 0.35, 0.28, 0.16, 0.11, 0.11, 0.16, 0.35, 0.28, 0.16, 0.14,
                0.20, 0.35,
            ]
        } else {
            [
                0.35, 0.12, 0.12, 0.12, 0.13, 0.13, 0.14, 0.40, 0.18, 0.14, 0.12, 0.12, 0.12, 0.14,
                0.14, 0.45,
            ]
        }
    }
    pub fn duration(self) -> f32 {
        self.times().iter().sum()
    }
    /// 由 `assets/pet/expressions.png` 按列拆出，顺序与 `ALL` 一致。
    fn sheet(self) -> &'static [u8] {
        const SHEETS: [&[u8]; 12] = [
            include_bytes!("eyes/00-wink.png"),
            include_bytes!("eyes/01-smug.png"),
            include_bytes!("eyes/02-blush.png"),
            include_bytes!("eyes/03-delighted.png"),
            include_bytes!("eyes/04-side-glance.png"),
            include_bytes!("eyes/05-praised.png"),
            include_bytes!("eyes/06-heart.png"),
            include_bytes!("eyes/07-giggle.png"),
            include_bytes!("eyes/08-shy-peek.png"),
            include_bytes!("eyes/09-scan.png"),
            include_bytes!("eyes/10-peek.png"),
            include_bytes!("eyes/11-search.png"),
        ];
        SHEETS[self as usize]
    }
    fn frame(self, time: f32) -> usize {
        let mut end = 0.0;
        for (index, seconds) in self.times().into_iter().enumerate() {
            end += seconds;
            if time < end {
                return index;
            }
        }
        15
    }
}

struct Expressions {
    clip: Option<(Expression, f32)>,
    wait: f32,
    cooldown: f32,
    hovered: bool,
    next: [usize; 4],
}
impl Default for Expressions {
    fn default() -> Self {
        Self {
            clip: None,
            wait: 8.,
            cooldown: 0.,
            hovered: false,
            next: [0; 4],
        }
    }
}
impl Expressions {
    pub fn current(&self) -> Option<Expression> {
        self.clip.map(|clip| clip.0)
    }
    pub fn play(&mut self, expression: Expression) {
        self.clip = Some((expression, 0.0));
    }

    pub fn clear(&mut self) {
        self.clip = None;
        self.wait = 8.0;
        self.cooldown = 0.0;
        self.hovered = false;
    }
    fn choose(&mut self, bucket: usize, pool: &[Expression]) -> Expression {
        let expression = pool[self.next[bucket] % pool.len()];
        self.next[bucket] = self.next[bucket].wrapping_add(1);
        expression
    }
    pub fn react(&mut self, state: PetState) -> f32 {
        use Expression::*;
        let expression = match state {
            PetState::Happy => self.choose(2, &[Praised, Smug, Delighted, Giggle]),
            PetState::Satisfied => self.choose(3, &[Heart, Delighted]),
            _ => return 2.6,
        };
        self.play(expression);
        expression.duration()
    }
    pub fn step(&mut self, state: PetState, dt: f32, visible: bool) {
        use Expression::*;
        if !visible {
            return;
        }
        if !matches!(
            state,
            PetState::Awake | PetState::Curious | PetState::Happy | PetState::Satisfied
        ) {
            self.clear();
            return;
        }
        self.cooldown = (self.cooldown - dt).max(0.0);
        if let Some((expression, time)) = &mut self.clip {
            *time += dt;
            if *time >= expression.duration() {
                self.clip = None;
                self.wait = 22.0 + (self.next[0] % 4) as f32 * 3.0;
            }
        }
        let hovered = state == PetState::Curious;
        if hovered && !self.hovered && self.cooldown <= 0.0 && self.clip.is_none() {
            let expression = self.choose(1, &[Wink, Blush, SideGlance, ShyPeek]);
            self.play(expression);
            self.cooldown = 18.0;
        }
        self.hovered = hovered;
        if state == PetState::Awake && self.clip.is_none() {
            self.wait -= dt;
            if self.wait <= 0.0 {
                let expression = self.choose(
                    0,
                    &[
                        Scan, Delighted, Peek, Smug, Search, Giggle, Praised, ShyPeek,
                    ],
                );
                self.play(expression);
            }
        }
    }
}
struct Pet {
    state: PetState,
    age: f32,
    gaze: [f32; 2],
    eyes: [Eye; 2],
    y: f32,
    t: f64,
    idle: f32,
    waking_until: f64,
    expressions: Expressions,
    reaction: Option<(PetState, f32)>,
}
impl Default for Pet {
    fn default() -> Self {
        Self {
            state: PetState::Awake,
            age: 0.,
            gaze: [0.; 2],
            eyes: [Eye::open(4.4); 2],
            y: 0.,
            t: 0.,
            idle: 0.,
            waking_until: 0.,
            expressions: Default::default(),
            reaction: None,
        }
    }
}
impl Pet {
    pub fn react(&mut self, state: PetState) {
        self.reaction = Some((state, self.expressions.react(state)));
        self.age = 0.0;
    }
    /// 反馈只在实际可见时计时，避免用户还在面板里操作时就播完。
    pub fn advance(&mut self, dt: f32, visible: bool) {
        if visible {
            if let Some((_, remaining)) = &mut self.reaction {
                *remaining -= dt;
                if *remaining <= 0.0 {
                    self.reaction = None;
                }
            }
        }
    }

    fn step(&mut self, dt: f32, idle: f32, cursor: Option<[f32; 2]>, goal: mascot::State) {
        self.t += f64::from(dt);
        let t = self.t;
        let visible = true;
        if self.idle >= 45.
            && idle < 1.
            && matches!(self.state, PetState::Sleeping | PetState::Dozing)
        {
            self.waking_until = t + 2.2;
        }
        self.idle = idle;
        self.advance(dt, true);
        let gaze = cursor
            .map(|[x, y]| pointer_gaze(x, y))
            .unwrap_or([(t as f32 * 0.35).sin() * 0.8, 0.]);
        let hovered =
            cursor.is_some_and(|[x, y]| x.abs() <= 105.5 && (-15.0..70. - 15.).contains(&y));
        let state = if let Some((reaction, _)) = self.reaction {
            reaction
        } else if t < self.waking_until {
            PetState::Waking
        } else if hovered {
            PetState::Curious
        } else if idle >= 180. {
            PetState::Sleeping
        } else if idle >= 45. {
            PetState::Dozing
        } else {
            match goal {
                mascot::State::Work => PetState::Focused,
                mascot::State::Wait => PetState::Worried,
                mascot::State::Idle => PetState::Awake,
            }
        };
        self.expressions.step(state, dt, visible);
        if state != self.state {
            self.state = state;
            self.age = 0.0;
        }
        if visible {
            self.age += dt;
        }
        let age = self.age;
        let mut eyes = [Eye::open(4.4); 2];
        let mut y = (t as f32 * 1.7).sin() * 0.35;
        let mut look = gaze;
        match state {
            PetState::Awake => {}
            PetState::Curious => {
                eyes[0].height = 5.6;
                eyes[1].height = 6.3;
                eyes[0].y = 0.6;
                eyes[1].y = -0.6;
            }
            PetState::Waking => {
                eyes[0].height = lerp(0.0, 4.4, smoothstep(0.1, 0.65, age));
                eyes[1].height = lerp(0.0, 4.4, smoothstep(0.4, 1.1, age));
                y = 1.0 - smoothstep(0.0, 1.2, age);
                look = [0.0; 2];
            }
            PetState::Happy => {
                eyes = [Eye::arc(2.6, -1.8); 2];
                y = -(age * 7.5).sin().abs() * 2.0 * (-age * 0.65).exp();
            }
            PetState::Satisfied => {
                eyes = [Eye::arc(2.2, -1.2); 2];
                y = (age * 8.0).sin() * 1.2 * (-age * 0.8).exp();
            }
            PetState::Worried => {
                eyes[0] = Eye {
                    spread: -0.6,
                    tilt: -0.7,
                    y: 0.4,
                    ..Eye::open(2.8)
                };
                eyes[1] = Eye {
                    spread: 0.6,
                    tilt: 0.7,
                    y: 1.0,
                    ..Eye::open(1.8)
                };
            }
            PetState::Focused => {
                eyes = [Eye::open(1.8); 2];
                look = [gaze[0] * 0.2, 0.0];
                y = 0.0;
            }
            PetState::Dozing => {
                eyes = [Eye::open(0.6); 2];
                y = 1.0;
                look = [0.0; 2];
            }
            PetState::Sleeping => {
                eyes = [Eye::arc(2.4, 1.0); 2];
                y = 0.8 + (t as f32 * 1.2).sin() * 0.4;
                look = [0.0; 2];
            }
        }
        if self.expressions.current().is_some() {
            eyes = [Eye::open(4.4); 2];
            y = 0.0;
            if !matches!(state, PetState::Awake | PetState::Curious) {
                look = [0.0; 2];
            }
        }
        if self.expressions.current().is_none()
            && matches!(
                state,
                PetState::Awake | PetState::Curious | PetState::Focused | PetState::Worried
            )
        {
            let start = 2.0 + hash01((t / 5.6).floor() as u64) * 2.7;
            let blink = ((t % 5.6) as f32 - start) / 0.18;
            if (0.0..1.0).contains(&blink) {
                for eye in &mut eyes {
                    eye.height *= 1.0 - (blink * std::f32::consts::PI).sin();
                }
            }
        }
        let eye_dt = dt;
        for (eye, goal) in self.eyes.iter_mut().zip(eyes) {
            eye.follow(goal, eye_dt);
        }
        for (axis, goal) in self.gaze.iter_mut().zip(look) {
            *axis = approach(*axis, goal, 15.0, dt);
        }
        self.y = approach(self.y, y, 14.0, dt);
    }
}

#[derive(Default)]
pub(super) struct Player {
    pet: Pet,
    last: Option<Instant>,
    goal: mascot::State,
    period: u32,
    sheet: Option<(Expression, ID2D1Bitmap)>,
    brush: Option<ID2D1SolidColorBrush>,
    previous: Option<[i32; 16]>,
}
impl Player {
    // Skip a repaint when neither the frame nor the visible subpixel pose changed.
    fn signature(&self) -> [i32; 16] {
        let p = &self.pet;
        let mut key = [0; 16];
        let q = |x: f32| (x * 16.).round() as i32;
        key[0] = p.state as i32;
        key[1] = q(p.gaze[0]);
        if let Some((e, time)) = p.expressions.clip {
            key[2] = 1 + e as i32;
            key[3] = e.frame(time) as i32;
        } else {
            key[2] = q(p.gaze[1] + p.y);
            for (i, eye) in p.eyes.iter().enumerate() {
                let j = 4 + i * 5;
                key[j..j + 5].copy_from_slice(&[
                    q(eye.height),
                    q(eye.spread),
                    q(eye.curve),
                    q(eye.y),
                    q(eye.tilt),
                ]);
            }
            if matches!(p.state, PetState::Dozing | PetState::Sleeping) {
                key[14] = q((p.t as f32 * 1.4).sin());
            }
        }
        key
    }
    pub(super) fn lose_target(&mut self) {
        self.sheet = None;
        self.brush = None;
    }
    pub(super) unsafe fn pause(&mut self, h: HWND) {
        if self.period != 0 {
            let _ = KillTimer(h, mascot::PULSE);
            self.period = 0;
        }
        self.last = None;
    }
    pub(super) fn praise(&mut self) {
        self.pet.react(PetState::Happy);
    }
    pub(super) unsafe fn update(
        &mut self,
        h: HWND,
        place: Layout,
        scale: f32,
        goal: mascot::State,
        still: bool,
    ) -> bool {
        if still || cfg!(test) {
            self.pause(h);
            self.goal = goal;
            self.sheet = None;
            self.pet = Pet::default();
            return self.previous.take().is_some();
        }
        let now = Instant::now();
        let dt = self
            .last
            .map_or(0., |t| now.duration_since(t).as_secs_f32().min(0.1));
        if self.last.is_some() && dt < 0.012 && goal == self.goal {
            return false;
        }
        if self.last.is_some() && self.goal == mascot::State::Work && goal == mascot::State::Idle {
            self.pet.react(PetState::Satisfied);
        }
        self.goal = goal;
        self.last = Some(now);
        let mut input = LASTINPUTINFO {
            cbSize: size_of::<LASTINPUTINFO>() as u32,
            ..Default::default()
        };
        let idle = if GetLastInputInfo(&mut input).as_bool() {
            GetTickCount().wrapping_sub(input.dwTime) as f32 * 0.001
        } else {
            0.
        };
        let mut pt = POINT::default();
        let cursor = GetCursorPos(&mut pt).ok().map(|_| {
            [
                (pt.x as f32 - place.x as f32 - place.w as f32 * 0.5) / scale,
                pt.y as f32 / scale - 15.,
            ]
        });
        self.pet.step(dt, idle, cursor, goal);
        let period = if self.pet.state == PetState::Sleeping {
            100
        } else {
            33
        };
        if period != self.period && SetTimer(h, mascot::PULSE, period, None) != 0 {
            self.period = period;
        }
        let key = self.signature();
        self.previous.replace(key) != Some(key)
    }
    unsafe fn decode(rt: &ID2D1RenderTarget, e: Expression) -> Result<ID2D1Bitmap> {
        let wic: IWICImagingFactory =
            CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)?;
        let stream = SHCreateMemStream(Some(e.sheet())).ok_or_else(|| Error::from(E_FAIL))?;
        let decoder =
            wic.CreateDecoderFromStream(&stream, std::ptr::null(), WICDecodeMetadataCacheOnLoad)?;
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
        rt.CreateBitmapFromWicBitmap(&cv, None)
    }
    pub(super) unsafe fn draw(
        &mut self,
        rt: &ID2D1RenderTarget,
        cx: f32,
        cy: f32,
        scale: f32,
    ) -> Result<()> {
        let p = &self.pet;
        let white = D2D1_COLOR_F {
            r: 1.,
            g: 1.,
            b: 1.,
            a: 1.,
        };
        if let Some((e, _)) = p.expressions.clip {
            if self.sheet.as_ref().is_none_or(|(old, _)| *old != e) {
                self.sheet = Some((e, Self::decode(rt, e)?));
            }
        } else {
            self.sheet = None;
        }
        if self.brush.is_none() {
            self.brush = Some(rt.CreateSolidColorBrush(&white, None)?);
        }
        let b = self.brush.as_ref().unwrap();
        let mut previous = Matrix3x2::default();
        rt.GetTransform(&mut previous);
        rt.SetTransform(&Matrix3x2 {
            M11: scale,
            M22: scale,
            M31: cx,
            M32: cy - 15. * scale,
            ..Default::default()
        });
        if let (Some((e, time)), Some((_, sheet))) = (p.expressions.clip, &self.sheet) {
            let dx = if matches!(p.state, PetState::Awake | PetState::Curious) {
                p.gaze[0] * 0.55
            } else {
                0.
            };
            let frame = e.frame(time) as f32;
            let size = sheet.GetSize();
            let h = size.height / 16.;
            rt.DrawBitmap(
                sheet,
                Some(&D2D_RECT_F {
                    left: dx - 24.,
                    top: 0.,
                    right: dx + 24.,
                    bottom: 30.,
                }),
                1.,
                D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
                Some(&D2D_RECT_F {
                    left: 0.,
                    top: frame * h,
                    right: size.width,
                    bottom: (frame + 1.) * h,
                }),
            );
        } else {
            let point = |x, y| D2D_POINT_2F { x, y };
            b.SetColor(&white);
            for (i, eye) in p.eyes.iter().enumerate() {
                let x = if i == 0 { -5.6 } else { 5.6 } + p.gaze[0];
                let y = 14.5 + p.y + eye.y + p.gaze[1];
                let points: [_; 13] = std::array::from_fn(|n| {
                    let q = n as f32 / 6. - 1.;
                    point(
                        x + q * eye.spread,
                        y + q * (eye.height * 0.5 + eye.tilt) + (1. - q * q) * eye.curve,
                    )
                });
                if eye.curve.abs() < 0.01 {
                    rt.DrawLine(points[0], points[12], b, 3.6, None);
                } else {
                    for pair in points.windows(2) {
                        rt.DrawLine(pair[0], pair[1], b, 3.6, None);
                    }
                }
                for center in [points[0], points[12]] {
                    rt.FillEllipse(
                        &D2D1_ELLIPSE {
                            point: center,
                            radiusX: 1.8,
                            radiusY: 1.8,
                        },
                        b,
                    );
                }
            }
            if matches!(p.state, PetState::Dozing | PetState::Sleeping) {
                b.SetColor(&D2D1_COLOR_F {
                    r: 0.67,
                    g: 0.63,
                    b: 1.,
                    a: 1.,
                });
                let bob = ((p.t as f32 * 1.4).sin() + 1.) * 0.7;
                for (x, y, size) in [(14., 13. - bob, 3.4), (19., 9. - bob, 2.5)]
                    .into_iter()
                    .take(if p.state == PetState::Sleeping { 2 } else { 1 })
                {
                    let path = [
                        point(x, y - size),
                        point(x + size, y - size),
                        point(x, y),
                        point(x + size, y),
                    ];
                    for line in path.windows(2) {
                        rt.DrawLine(line[0], line[1], b, 1., None);
                    }
                }
            }
            if p.state == PetState::Worried {
                b.SetColor(&D2D1_COLOR_F {
                    r: 1.,
                    g: 0.77,
                    b: 0.28,
                    a: 1.,
                });
                rt.DrawLine(point(17.8, 8.), point(17.8, 12.2), b, 1.6, None);
                rt.FillEllipse(
                    &D2D1_ELLIPSE {
                        point: point(17.8, 14.5),
                        radiusX: 0.9,
                        radiusY: 0.9,
                    },
                    b,
                );
            }
        }
        rt.SetTransform(&previous);
        Ok(())
    }
}

#[cfg(test)]
impl Player {
    pub(super) fn fixture_step(&mut self, i: usize) {
        let t = i as f32 / 20.;
        let cursor = if (11.8..14.9).contains(&t) {
            [4., 5.]
        } else {
            [430. * (t * 1.9).sin(), 148. + 80. * (t * 1.1).cos()]
        };
        let idle = if (15.2..16.2).contains(&t) {
            50.
        } else if (16.2..18.2).contains(&t) {
            185.
        } else {
            0.
        };
        self.pet.step(0.05, idle, Some(cursor), mascot::State::Idle);
    }
    pub(super) unsafe fn verify_sheets(rt: &ID2D1RenderTarget) -> Result<()> {
        use Expression::*;
        for e in [
            Wink, Smug, Blush, Delighted, SideGlance, Praised, Heart, Giggle, ShyPeek, Scan, Peek,
            Search,
        ] {
            let bmp = Self::decode(rt, e)?;
            let px = bmp.GetPixelSize();
            assert_eq!((px.width, px.height), (144, 1440));
        }
        Ok(())
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn tracks_blinks_scans_and_wakes() {
        let mut player = Player::default();
        let mut heights = vec![];
        let mut gaze = vec![];
        for i in 0..440 {
            player.fixture_step(i);
            let p = &player.pet;
            if i < 60 {
                heights.push(p.eyes[0].height);
                gaze.push(p.gaze[0]);
            }
            match i {
                170 => assert_eq!(p.expressions.current(), Some(Expression::Scan)),
                252 => assert_eq!(p.expressions.current(), Some(Expression::Wink)),
                316 => assert_eq!(p.state, PetState::Dozing),
                334 => assert_eq!(p.state, PetState::Sleeping),
                372 => {
                    assert_eq!(p.state, PetState::Waking);
                    assert!(p.eyes[0].height > p.eyes[1].height);
                }
                423 => assert_eq!(p.state, PetState::Awake),
                _ => {}
            }
        }
        assert!(gaze.iter().any(|x| *x > 3.) && gaze.iter().any(|x| *x < -3.));
        assert!(heights.iter().any(|h| *h < 2.1));
    }
    #[test]
    fn hidden_clip_pauses_and_hover_obeys_cooldown() {
        let mut e = Expressions::default();
        e.step(PetState::Curious, 0.05, true);
        assert_eq!(e.current(), Some(Expression::Wink));
        let before = e.clip;
        e.step(PetState::Awake, 60., false);
        assert_eq!(before, e.clip);
        e.step(PetState::Awake, 4., true);
        e.step(PetState::Curious, 0.05, true);
        assert!(e.current().is_none());
        e.step(PetState::Awake, 15., true);
        e.step(PetState::Curious, 0.05, true);
        assert_eq!(e.current(), Some(Expression::Blush));
    }
    #[test]
    fn working_and_waiting_are_not_frozen() {
        for goal in [mascot::State::Work, mascot::State::Wait] {
            let mut p = Pet::default();
            for _ in 0..35 {
                p.step(0.05, 0., Some([-300., 100.]), goal);
            }
            let open = p.eyes[0].height;
            for _ in 0..7 {
                p.step(0.05, 0., Some([300., 100.]), goal);
            }
            assert!(p.gaze[0] > 0. && p.eyes[0].height < open);
        }
    }
}

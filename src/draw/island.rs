//! Shared floating notch. Both hit testing and the cached bitmap use client pixels.
mod quota;
use super::*;
use crate::modules::{self, signal, Sample};
use std::cell::RefCell;
const INK: u32 = 0x000000;
const WHITE: u32 = 0xffffff;
const SOFT: u32 = 0xb2b2ba;
const BUTTON: u32 = 0x28282b;
const HOVER: u32 = 0x38383c;
const CARD: u32 = 0x161618;
const DIVIDER: u32 = 0x242427;
const VIOLET: u32 = 0x8e43ff;
const CYAN: u32 = 0x00d5f2;
const SUN: u32 = 0xffc448;
const ORANGE: u32 = 0xff8a3d;

// Composite the approved 20% tracks onto pure black, rounding each channel.
fn track(rgb: u32) -> u32 {
    let c = |shift| (((rgb >> shift) & 255u32) + 2u32) / 5u32;
    (c(16) << 16) | (c(8) << 8) | c(0)
}
pub(crate) fn background() -> D2D1_COLOR_F {
    col(INK, 1.)
}
pub const INERT: usize = 6;
pub const SWITCH: usize = 7;
pub const DRAFT: usize = 8;
pub const SPEED: usize = 9;
pub const CARDS: usize = 10;
pub const GEMINI: usize = 11;
pub const AUTO_GEMINI: usize = 12;

const WIDTH_OPEN: f32 = 558.;
pub(crate) const MINI_WIDTH: f32 = 44.;
pub(crate) const MINI_HEIGHT: f32 = 4.5;
pub(crate) const WIDTH_IDLE: f32 = 337.;
const NETWORK_X: f32 = WIDTH_IDLE * 0.5 + 18.5;
const INBOX_X: f32 = 254.;
const QUOTA_X: f32 = 297.;
// dongliang.ai-quota/main.js buildPinned and buildDetailCanvas. The pinned
// canvas is 22×22 on a 30-point bar. The detail canvas uses 343/387 inside
// Daozai's 419-point panel, while our panel is drawn at 419/558.
#[derive(Clone, Copy)]
struct Ring {
    radius: f32,
    stroke: f32,
}
impl Ring {
    const fn new(radius: f32, stroke: f32, scale: f32) -> Self {
        Self {
            radius: radius * scale,
            stroke: stroke * scale,
        }
    }
    fn end(self, x: f32, y: f32, percent: f32) -> D2D_POINT_2F {
        let angle = std::f32::consts::TAU * (percent / 100.);
        point(x + self.radius * angle.sin(), y - self.radius * angle.cos())
    }
}
const BAR_RINGS: [Ring; 2] = [Ring::new(8.7, 2.6, 1.), Ring::new(5., 2.4, 1.)];
const DETAIL_SCALE: f32 = (343. / 387.) / (419. / WIDTH_OPEN);
const PANEL_RINGS: [Ring; 2] = [
    Ring::new(11., 2.4, DETAIL_SCALE),
    Ring::new(7.5, 2.2, DETAIL_SCALE),
];
fn clock_text(minute: u16) -> String {
    format!("{:02}:{:02}", minute / 60, minute % 60)
}
const FOOT: f32 = 239.;
const TABS: [f32; 3] = [22., 137., 312.];
const DESK_RECT: (f32, f32, f32, f32) = (24., 77., 510., 103.);
fn codex_suffix(ai: &modules::Quota, native: bool) -> String {
    let mut suffix = String::new();
    if let Some(short) = ai.codex_short.left {
        suffix.push_str(&format!(" · 5h {short:.0}%"));
    }
    if native && (ai.codex.left.is_some() || ai.codex_short.left.is_some()) {
        suffix.push_str(if ai.codex_online {
            " · 线上"
        } else {
            " · 本机"
        });
    }
    suffix
}
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub struct Island {
    pub pending_cards: Option<usize>,
    pub weather: crate::weather::Badge,
    pub frame: usize,
    pub expanded: bool,
    pub tab: usize,
    pub hot: Option<usize>,
    pub mode: Sample,
    pub draft: bool,
}
impl Island {
    pub(crate) fn clock(self, mini: bool) -> Option<u16> {
        (!mini && !self.expanded).then(|| {
            let t = unsafe { windows::Win32::System::SystemInformation::GetLocalTime() };
            t.wHour * 60 + t.wMinute
        })
    }
    pub fn close(&mut self) {
        self.expanded = false;
        self.hot = None;
        self.draft = false;
    }
    pub fn hit(self, w: u32, h: u32, x: i32, y: i32) -> Option<usize> {
        let (bounds, s) = self.geometry(w, h);
        let x = (x as f32 - bounds.left) / s;
        let y = y as f32 / s;
        self.local_hit(x, y)
    }
    pub fn local_hit(self, x: f32, y: f32) -> Option<usize> {
        self.hit_in_width(x, y, self.width())
    }
    pub(crate) fn hit_in_width(self, x: f32, y: f32, width: f32) -> Option<usize> {
        if y < 0. || y >= self.height() || x < 0. || x >= width {
            return None;
        }
        let edge = x.min(width - x);
        let r = if self.expanded { 26. } else { 12.5 };
        if y > self.height() - r
            && edge < r
            && (edge - r).powi(2) + (y - self.height() + r).powi(2) > r * r
        {
            return None;
        }
        if !self.expanded {
            return Some(if x >= QUOTA_X {
                0
            } else if x >= INBOX_X {
                1
            } else if x >= NETWORK_X {
                2
            } else {
                INERT
            });
        }
        if (415.0..539.).contains(&x) && (10.0..52.).contains(&y) {
            return Some(if crate::PRODUCTION && self.tab == 1 {
                INERT
            } else {
                SWITCH
            });
        }
        if self.tab == 0 && (200.0..231.).contains(&y) {
            if (261.0..396.).contains(&x) {
                return Some(GEMINI);
            }
            if (404.0..535.).contains(&x) {
                return Some(AUTO_GEMINI);
            }
        }
        if self.tab == 2 && (396.0..534.).contains(&x) && (78.0..120.).contains(&y) {
            return Some(SPEED);
        }
        let (left, top, w, h) = if crate::PRODUCTION {
            DESK_RECT
        } else {
            (26., 119., 153., 39.)
        };
        if self.tab == 1 && (left..left + w).contains(&x) && (top..top + h).contains(&y) {
            return Some(CARDS);
        }
        if crate::PRODUCTION
            && self.tab == 1
            && (306.0..534.).contains(&x)
            && (188.0..227.).contains(&y)
        {
            return Some(CARDS);
        }
        if !crate::PRODUCTION
            && self.tab == 1
            && self.mode == Sample::Normal
            && (392.0..534.).contains(&x)
            && (119.0..156.).contains(&y)
            && modules::inbox().is_some_and(|d| d.pending > 0)
        {
            return Some(DRAFT);
        }
        for i in 0..3 {
            let left = TABS[i];
            if (10.0..52.).contains(&y) && (left..left + 103.).contains(&x) {
                return Some(i);
            }
            let left = 22. + 174. * i as f32;
            if (FOOT..FOOT + 45.).contains(&y) && (left..left + 166.).contains(&x) {
                return Some(i + 3);
            }
        }
        Some(INERT)
    }
    pub fn width(self) -> f32 {
        if self.expanded {
            WIDTH_OPEN
        } else {
            WIDTH_IDLE
        }
    }
    pub fn height(self) -> f32 {
        if self.expanded {
            if self.weather.mode == crate::weather::Mode::Manual {
                302.
            } else {
                334.
            }
        } else {
            30.
        }
    }
    pub(crate) fn geometry(self, w: u32, h: u32) -> (D2D_RECT_F, f32) {
        let s = (w as f32 / W)
            .clamp(0.84, 1.85)
            .min(w as f32 / (WIDTH_OPEN + 28.))
            .min(h as f32 / (self.height() + 18.).max(320.));
        let width = (self.width() * s).ceil();
        let start = ((w as f32 - width) / 2.).floor();
        (
            rect(start, 0., start + width, (self.height() * s).ceil()),
            s,
        )
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn codex_source_and_short_are_independent_of_weekly() {
        let mut ai = modules::Quota::default();
        assert_eq!(codex_suffix(&ai, true), "");
        ai.codex.left = Some(0.);
        assert_eq!(codex_suffix(&ai, true), " · 本机");
        ai.codex_online = true;
        ai.codex_short.left = Some(100.);
        assert_eq!(codex_suffix(&ai, true), " · 5h 100% · 线上");
        ai.codex.left = None;
        assert_eq!(codex_suffix(&ai, true), " · 5h 100% · 线上");
        ai.codex_short.left = None;
        assert_eq!(codex_suffix(&ai, true), "");
    }
    #[test]
    fn original_plugin_ring_geometry_and_clockwise_progress() {
        for ([outer, inner], scale, diameter, gap) in [
            (BAR_RINGS, 1., 20., 1.2),
            (
                PANEL_RINGS,
                419. / WIDTH_OPEN,
                24.4 * 343. / 387.,
                1.2 * 343. / 387.,
            ),
        ] {
            let span = outer.radius * 2. + outer.stroke;
            let space = outer.radius - inner.radius - (outer.stroke + inner.stroke) / 2.;
            assert!((span * scale - diameter).abs() < 0.001);
            assert!((space * scale - gap).abs() < 0.001);
            assert!(outer.stroke > inner.stroke);
            for ring in [outer, inner] {
                for (pct, dx, dy) in [
                    (0., 0., -1.),
                    (25., 1., 0.),
                    (50., 0., 1.),
                    (75., -1., 0.),
                    (100., 0., -1.),
                ] {
                    let p = ring.end(11., 11., pct);
                    assert!((p.x - 11. - ring.radius * dx).abs() < 0.001);
                    assert!((p.y - 11. - ring.radius * dy).abs() < 0.001);
                }
            }
        }
    }
    #[test]
    fn smaller_rings_keep_the_original_click_area() {
        let s = Island::default();
        for x in [QUOTA_X, QUOTA_X + 14., QUOTA_X + 26.] {
            assert_eq!(s.local_hit(x, 15.), Some(0));
        }
        assert_eq!(s.local_hit(QUOTA_X - 1., 15.), Some(1));
    }
    #[test]
    fn avatar_slot_never_hits_a_tab_or_status() {
        for tab in 0..3 {
            let s = Island {
                expanded: true,
                tab,
                ..Default::default()
            };
            for x in [255., 279., 303.] {
                assert_eq!(s.local_hit(x, 31.), Some(INERT));
            }
        }
    }
    #[test]
    fn pending_unknown_zero_and_positive_are_distinct() {
        let v = DingView::Ready {
            urgent: Some(1),
            sender: "示例老师".into(),
            summary: "确认教室".into(),
        };
        assert_ne!(DingView::Unknown.status(), v.status());
        assert_ne!(DingView::Loading.status(), DingView::Expired.status());
        for (count, hot) in [(None, true), (Some(0), true), (Some(7), false)] {
            let (title, line) = v.preview(count, hot);
            assert!(!title.contains("示例老师") && !line.contains("确认教室"));
        }
        assert_eq!(v.preview(Some(7), true).1, "确认教室");
        if crate::PRODUCTION {
            let s = Island {
                expanded: true,
                tab: 1,
                ..Default::default()
            };
            for (x, y) in [(28., 125.), (512., 124.), (278., 155.)] {
                assert_eq!(s.local_hit(x, y), Some(CARDS));
            }
            assert_eq!(s.local_hit(273., 200.), Some(INERT));
            assert_eq!(s.local_hit(412., 208.), Some(CARDS));
        }
    }
    #[test]
    fn approved_dark_tracks() {
        assert_eq!(track(VIOLET), 0x1c0d33);
        assert_eq!(track(CYAN), 0x002b30);
        assert_eq!(INK, 0);
        assert_eq!(crate::weather::Badge::sunny_fixture().compact(), "晴 22°C");
    }
    #[test]
    fn cache_tracks_midnight_and_weather() {
        let key = CacheKey {
            island: Island::default(),
            minute: Some(1439),
            width: 3120,
            height: 2080,
        };
        assert_ne!(
            key,
            CacheKey {
                minute: Some(0),
                ..key
            }
        );
        let mut changed = key;
        changed.island.weather = crate::weather::Badge::fixture();
        assert_ne!(key, changed);
        assert_eq!(changed.island.weather.compact(), "小雨 16°C");
    }
    #[test]
    fn clock_and_collapsed_targets() {
        for (minute, expected) in [(0, "00:00"), (9, "00:09"), (605, "10:05"), (1439, "23:59")] {
            assert_eq!(clock_text(minute), expected);
        }
        let mut state = Island::default();
        assert_eq!(state.clock(true), None);
        for (x, part) in [
            (32., INERT),
            (82., INERT),
            (135., INERT),
            (168.5, INERT),
            (180., INERT),
            (194., 2),
            (239., 2),
            (264., 1),
            (285., 1),
            (307., 0),
        ] {
            for (w, h) in [(3120, 2080), (450, 490)] {
                let (rc, s) = state.geometry(w, h);
                assert_eq!(
                    state.hit(w, h, (rc.left + x * s) as i32, (15. * s) as i32),
                    Some(part)
                );
            }
        }
        assert_eq!(state.local_hit(WIDTH_IDLE - 1., 29.), None);
        assert_eq!(state.local_hit(WIDTH_IDLE, 0.), None);
        state.expanded = true;
        assert_eq!(state.clock(false), None);
    }
    #[test]
    fn tabs_and_tools_follow_resize() {
        for (w, h) in [(1672, 1051), (1247, 783), (3120, 2080), (450, 490)] {
            let mut state = Island::default();
            assert!(state.hit(w, h, w as i32 / 2, 10).is_some());
            state.expanded = true;
            let (rc, s) = state.geometry(w, h);
            for i in 0..3 {
                for (x, y, expected) in [
                    (TABS[i] + 51., 30., i),
                    (100. + 174. * i as f32, FOOT + 20., i + 3),
                ] {
                    assert_eq!(
                        state.hit(w, h, (rc.left + x * s) as i32, (y * s) as i32),
                        Some(expected)
                    );
                }
            }
            assert_eq!(state.hit(w, h, rc.left as i32, rc.bottom as i32 - 1), None);
            state.tab = 1;
            let at = |island: Island, x: f32, y: f32| {
                island.hit(w, h, (rc.left + x * s) as i32, (y * s) as i32)
            };
            assert_eq!(
                at(state, 445., 25.),
                Some(if crate::PRODUCTION { INERT } else { SWITCH })
            );
            let mut ai = state;
            ai.tab = 0;
            assert_eq!(at(ai, 309., 214.), Some(GEMINI));
            assert_eq!(at(ai, 452., 214.), Some(AUTO_GEMINI));
            assert_eq!(at(ai, 452., 197.), Some(INERT));
            assert_eq!(
                at(state, 452., 214.),
                Some(if crate::PRODUCTION { CARDS } else { INERT })
            );
            for (x, y) in [(300., 214.), (540., 214.), (452., 184.), (452., 233.)] {
                assert_eq!(at(state, x, y), Some(INERT));
            }
            assert_eq!(
                at(state, 445., 135.),
                Some(if crate::PRODUCTION { CARDS } else { DRAFT })
            );
            assert_eq!(at(state, 89., 135.), Some(CARDS));
            state.tab = 2;
            assert_eq!(at(state, 455., 98.), Some(SPEED));
            assert_eq!(at(state, 455., 125.), Some(INERT));
            state.tab = 1;
            state.mode = Sample::Offline;
            assert_eq!(
                at(state, 445., 135.),
                Some(if crate::PRODUCTION { CARDS } else { INERT })
            );
            state.close();
            assert_eq!(state.hit(w, h, w as i32 / 2, (s * 192.) as i32), None);
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct CacheKey {
    island: Island,
    minute: Option<u16>,
    width: u32,
    height: u32,
}
type Entry = (CacheKey, ID2D1Bitmap);
#[derive(Default)]
pub(crate) struct Cache(RefCell<Option<Entry>>, Option<std::rc::Rc<modules::Local>>);
impl Cache {
    pub(crate) fn set(&mut self, snapshot: &Option<std::rc::Rc<modules::Local>>) -> bool {
        if match (&self.1, snapshot) {
            (None, None) => true,
            (Some(a), Some(b)) => std::rc::Rc::ptr_eq(a, b),
            _ => false,
        } {
            return false;
        }
        self.1 = snapshot.clone();
        *self.0.get_mut() = None;
        true
    }
    pub(crate) fn envelope(&self, mode: Sample) -> bool {
        match self.1.as_deref() {
            Some(local) => local.inbox.as_ref().is_some_and(|i| i.pending > 0),
            None => !crate::PRODUCTION && mode != Sample::Warning,
        }
    }
    pub(crate) unsafe fn image(
        &self,
        kit: &Face,
        rt: &ID2D1RenderTarget,
        st: Island,
    ) -> Result<(ID2D1Bitmap, D2D_RECT_F)> {
        let minute = st.clock(false);
        let sz = rt.GetPixelSize();
        let (dst, s) = st.geometry(sz.width, sz.height);
        let mut cell = self.0.borrow_mut();
        let key = CacheKey {
            island: st,
            minute,
            width: sz.width,
            height: sz.height,
        };
        if let Some((old, b)) = &*cell {
            if *old == key {
                return Ok((b.clone(), dst));
            }
        }
        let pixels = D2D_SIZE_U {
            width: (dst.right - dst.left) as u32,
            height: dst.bottom as u32,
        };
        let layer = rt.CreateCompatibleRenderTarget(
            None,
            Some(&pixels),
            None,
            D2D1_COMPATIBLE_RENDER_TARGET_OPTIONS_NONE,
        )?;
        layer.BeginDraw();
        layer.Clear(Some(&col(0, 0.)));
        layer.SetTransform(&Matrix3x2 {
            M11: s,
            M22: s,
            ..Default::default()
        });
        kit.notch_at(&layer, st, self.1.as_deref(), false, minute);
        layer.EndDraw(None, None)?;
        let bitmap = layer.GetBitmap()?;
        *cell = Some((key, bitmap.clone()));
        Ok((bitmap, dst))
    }
}
#[derive(Default)]
pub(crate) enum DingView {
    #[default]
    Unknown,
    Loading,
    Expired,
    Ready {
        urgent: Option<usize>,
        sender: String,
        summary: String,
    },
}
impl DingView {
    fn preview(&self, known: Option<usize>, hot: bool) -> (String, String) {
        match self {
            DingView::Unknown => ("待处理数量未知".into(), "等待同步结果".into()),
            DingView::Loading => ("读取本机归档".into(), "正在核对待处理记录".into()),
            DingView::Expired => ("概览已过期".into(), "等待下一次同步".into()),
            DingView::Ready { .. } if known == Some(0) => {
                ("暂无待处理".into(), "可在审批台查看历史记录".into())
            }
            DingView::Ready {
                sender, summary, ..
            } if hot && known.is_some_and(|n| n > 0) => (
                if sender.is_empty() {
                    "最新待处理".into()
                } else {
                    format!("最新 · {sender}")
                },
                if summary.is_empty() {
                    "暂无摘要".to_string()
                } else {
                    summary.clone()
                },
            ),
            _ => ("最新待处理".into(), "悬停查看发送者和摘要".into()),
        }
    }

    fn status(&self) -> (&'static str, u32) {
        match self {
            Self::Unknown => ("同步未知", SOFT),
            Self::Loading => ("读取中", CYAN),
            Self::Expired => ("已过期", ORANGE),
            Self::Ready { .. } => ("已同步", CYAN),
        }
    }
}
pub struct Face {
    pub(crate) ding: DingView,
    pub(crate) ding_alerts: Option<bool>,
    count: IDWriteTextFormat,
    dual_quota: IDWriteTextFormat,
    dw: IDWriteFactory,
    accent: ID2D1SolidColorBrush,
    mascot: crate::mascot::Atlas,
    brush: ID2D1SolidColorBrush,
    time: IDWriteTextFormat,
    item: IDWriteTextFormat,
    caption: IDWriteTextFormat,
    compact: IDWriteTextFormat,
}
impl Face {
    pub unsafe fn new(rt: &ID2D1RenderTarget) -> Result<Self> {
        let dw: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
        let font = |size, weight| -> Result<IDWriteTextFormat> {
            let f = dw.CreateTextFormat(
                w!("Microsoft YaHei UI"),
                None,
                weight,
                DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                size,
                w!("zh-CN"),
            )?;
            f.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER)?;
            f.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER)?;
            Ok(f)
        };
        let compact = font(12., DWRITE_FONT_WEIGHT_NORMAL)?;
        compact.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP)?;
        let time = dw.CreateTextFormat(
            w!("Segoe UI"),
            None,
            DWRITE_FONT_WEIGHT_BOLD,
            DWRITE_FONT_STYLE_NORMAL,
            DWRITE_FONT_STRETCH_NORMAL,
            15.5,
            w!("zh-CN"),
        )?;
        time.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER)?;
        time.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER)?;
        time.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP)?;
        Ok(Self {
            ding_alerts: None,
            ding: DingView::Unknown,
            count: font(30., DWRITE_FONT_WEIGHT_BOLD)?,
            dual_quota: font(13., DWRITE_FONT_WEIGHT_NORMAL)?,
            time,
            compact,
            mascot: crate::mascot::Atlas::load(rt)?,
            dw: dw.clone(),
            accent: rt.CreateSolidColorBrush(&col(WHITE, 1.), None)?,
            brush: rt.CreateSolidColorBrush(&col(WHITE, 1.), None)?,
            item: font(16.5, DWRITE_FONT_WEIGHT_SEMI_BOLD)?,
            caption: font(14.5, DWRITE_FONT_WEIGHT_NORMAL)?,
        })
    }
    #[cfg(test)]
    pub unsafe fn notch(
        &self,
        rt: &ID2D1RenderTarget,
        st: Island,
        local: Option<&modules::Local>,
        mini: bool,
    ) {
        self.notch_at(rt, st, local, mini, st.clock(mini));
    }
    // Atlas::draw snaps the local edges to device pixels before applying
    // translation. Compensate that snap, including odd-sized window centres.
    pub(crate) fn avatar_transform(cx: f32, cy: f32, scale: f32) -> Matrix3x2 {
        let side = (48. * scale).round().max(1.);
        let offset = |anchor: f32| (anchor * scale - side * 0.5).round() + side * 0.5;
        Matrix3x2 {
            M11: scale,
            M22: scale,
            M31: cx - offset(39.),
            M32: cy - offset(28.5),
            ..Default::default()
        }
    }
    pub(crate) unsafe fn avatar(
        &self,
        rt: &ID2D1RenderTarget,
        frame: usize,
        cx: f32,
        cy: f32,
        scale: f32,
    ) {
        let mut t = Matrix3x2::default();
        rt.GetTransform(&mut t);
        rt.SetTransform(&Self::avatar_transform(cx, cy, scale));
        self.mascot.draw(rt, frame);
        rt.SetTransform(&t);
    }
    pub(crate) unsafe fn notch_at(
        &self,
        rt: &ID2D1RenderTarget,
        st: Island,
        local: Option<&modules::Local>,
        mini: bool,
        minute: Option<u16>,
    ) {
        self.content(rt, st, local, mini, minute);
        if mini && !st.expanded {
            return;
        }
        let mut t = Matrix3x2::default();
        rt.GetTransform(&mut t);
        let width = st.width();
        self.avatar(
            rt,
            st.frame,
            t.M31 + width * t.M11 * 0.5,
            t.M32 + (if st.expanded { 31. } else { 15. }) * t.M22,
            t.M11 * if st.expanded { 1. } else { 0.58 },
        );
    }
    pub(crate) unsafe fn content(
        &self,
        rt: &ID2D1RenderTarget,
        st: Island,
        local: Option<&modules::Local>,
        mini: bool,
        minute: Option<u16>,
    ) {
        let b = &self.brush;
        let block = |x, y, w: f32, h: f32, r, color| {
            b.SetColor(&col(color, 1.));
            rt.FillRoundedRectangle(
                &D2D1_ROUNDED_RECT {
                    rect: rect(x, y, x + w, y + h),
                    radiusX: r,
                    radiusY: r,
                },
                b,
            );
        };
        let dot = |x, y, rx, ry, color| {
            b.SetColor(&col(color, 1.));
            rt.FillEllipse(
                &D2D1_ELLIPSE {
                    point: point(x, y),
                    radiusX: rx,
                    radiusY: ry,
                },
                b,
            );
        };
        let line = |x, y, u, v, width, color| {
            b.SetColor(&col(color, 1.));
            rt.DrawLine(point(x, y), point(u, v), b, width, None);
        };
        let label = |name: &str, x, y, w: f32, h: f32, color, small: bool| {
            b.SetColor(&col(color, 1.));
            rt.DrawText(
                &name.encode_utf16().collect::<Vec<_>>(),
                if !small {
                    &self.item
                } else if st.expanded {
                    &self.caption
                } else {
                    &self.compact
                },
                &rect(x, y, x + w, y + h),
                b,
                D2D1_DRAW_TEXT_OPTIONS_CLIP,
                DWRITE_MEASURING_MODE_NATURAL,
            );
        };
        // Measure the actual glyph run so dots never cover long age labels or percentages.
        let metric = |prefix: &str,
                      value: &str,
                      suffix: &str,
                      x: f32,
                      y: f32,
                      w: f32,
                      h: f32,
                      format: &IDWriteTextFormat,
                      base: u32,
                      accent: u32,
                      marker: Option<u32>| {
            let text = format!("{prefix}{value}{suffix}");
            let paint = || -> Result<()> {
                let layout = self.dw.CreateTextLayout(
                    &text.encode_utf16().collect::<Vec<_>>(),
                    format,
                    w,
                    h,
                )?;
                let range = DWRITE_TEXT_RANGE {
                    startPosition: prefix.encode_utf16().count() as u32,
                    length: value.encode_utf16().count() as u32,
                };
                self.accent.SetColor(&col(accent, 1.));
                layout.SetDrawingEffect(&self.accent, range)?;
                if marker.is_some() || accent == ORANGE {
                    layout.SetFontWeight(DWRITE_FONT_WEIGHT_BOLD, range)?;
                }
                if let Some(color) = marker {
                    let mut metrics = DWRITE_TEXT_METRICS::default();
                    layout.GetMetrics(&mut metrics)?;
                    #[cfg(test)]
                    if format == &self.dual_quota {
                        assert_eq!(metrics.lineCount, 1, "dual quota must stay on one line");
                        assert!(metrics.width <= w + 0.01, "dual quota clipped");
                    }
                    dot(x + metrics.left - 11., y + h / 2., 4., 4., color);
                }
                b.SetColor(&col(base, 1.));
                rt.DrawTextLayout(point(x, y), &layout, b, D2D1_DRAW_TEXT_OPTIONS_CLIP);
                Ok(())
            };
            if paint().is_err() {
                label(&text, x, y, w, h, base, format != &self.item);
            }
        };
        // A production startup frame without a snapshot must never fall back to demo quotas.
        let missing;
        let local = if crate::PRODUCTION && local.is_none() {
            missing = crate::bridge::empty(true, true);
            Some(&missing)
        } else {
            local
        };
        let data = local
            .map(|live| &live.data)
            .unwrap_or_else(|| modules::dashboard(st.mode));
        let inbox = match local {
            Some(live) => live.inbox.as_ref(),
            None => modules::inbox().filter(|_| st.mode != Sample::Offline),
        };
        let native = local.filter(|l| l.native);
        let ai = &data.quota;
        let net = &data.network;
        let rings = |x: f32, y: f32, pair: [Ring; 2]| {
            for (ring, left, color) in [
                (pair[0], ai.codex.left, VIOLET),
                (pair[1], ai.agy.short.left, CYAN),
            ] {
                let Some(percent) = left.filter(|v| v.is_finite()) else {
                    continue;
                };
                let circle = D2D1_ELLIPSE {
                    point: point(x, y),
                    radiusX: ring.radius,
                    radiusY: ring.radius,
                };
                // Unknown omits its ring. Zero has a dark track, full has no seam.
                b.SetColor(&col(if percent >= 100. { color } else { track(color) }, 1.));
                rt.DrawEllipse(&circle, b, ring.stroke, None);
                if percent <= 0. || percent >= 100. {
                    continue;
                }
                let from = point(x, y - ring.radius);
                let to = ring.end(x, y, percent as f32);
                b.SetColor(&col(color, 1.));
                let arc = || -> Result<()> {
                    let path = rt.GetFactory()?.CreatePathGeometry()?;
                    let sink = path.Open()?;
                    sink.BeginFigure(from, D2D1_FIGURE_BEGIN_HOLLOW);
                    sink.AddArc(&D2D1_ARC_SEGMENT {
                        point: to,
                        size: D2D_SIZE_F {
                            width: ring.radius,
                            height: ring.radius,
                        },
                        rotationAngle: 0.,
                        sweepDirection: D2D1_SWEEP_DIRECTION_CLOCKWISE,
                        arcSize: if percent > 50. {
                            D2D1_ARC_SIZE_LARGE
                        } else {
                            D2D1_ARC_SIZE_SMALL
                        },
                    });
                    sink.EndFigure(D2D1_FIGURE_END_OPEN);
                    sink.Close()?;
                    rt.DrawGeometry(&path, b, ring.stroke, None);
                    Ok(())
                };
                if arc().is_err() {
                    // Same 56 steps per turn as the plugin on a failed path allocation.
                    let steps = (56. * percent / 100.).ceil().max(2.) as usize;
                    let mut prev = from;
                    for i in 1..=steps {
                        let p = ring.end(x, y, percent as f32 * i as f32 / steps as f32);
                        rt.DrawLine(prev, p, b, ring.stroke, None);
                        prev = p;
                    }
                }
                for p in [from, to] {
                    dot(p.x, p.y, ring.stroke * 0.5, ring.stroke * 0.5, color);
                }
            }
        };
        if !st.expanded {
            if mini {
                block(0., 0., MINI_WIDTH, MINI_HEIGHT, MINI_HEIGHT * 0.5, INK);
                return;
            }
            block(0., -14., WIDTH_IDLE, 44., 12.5, INK);
            let number = |text: &str, x: f32, w: f32, tint: u32| {
                b.SetColor(&col(tint, 1.));
                rt.DrawText(
                    &text.encode_utf16().collect::<Vec<_>>(),
                    &self.time,
                    &rect(x, 0., x + w, 30.),
                    b,
                    D2D1_DRAW_TEXT_OPTIONS_CLIP,
                    DWRITE_MEASURING_MODE_NATURAL,
                );
            };
            if let Some(minute) = minute {
                number(&clock_text(minute), 21., 53., WHITE);
            }
            let weather = st.weather.compact();
            let tint = if st.weather.problem().is_some() {
                ORANGE
            } else {
                WHITE
            };
            if let Some((sky, temp)) = weather.rsplit_once(' ') {
                let temp = temp.trim_end_matches('C');
                let x = 104.;
                let y = 15.;
                let sun = |x: f32, y: f32, r: f32| {
                    dot(x, y, r, r, SUN);
                    for i in 0..8 {
                        let a = i as f32 * std::f32::consts::FRAC_PI_4;
                        line(
                            x + (r + 1.3) * a.cos(),
                            y + (r + 1.3) * a.sin(),
                            x + (r + 2.8) * a.cos(),
                            y + (r + 2.8) * a.sin(),
                            1.1,
                            SUN,
                        );
                    }
                };
                let wet = sky.contains('雨') || sky.contains('雪');
                if sky == "晴" {
                    sun(x, y, 4.);
                } else if wet || sky.contains('云') || sky == "阴" {
                    if sky == "多云" {
                        sun(x + 3., y - 3., 2.7);
                    }
                    let cy = if wet { y - 1. } else { y + 1.5 };
                    dot(x - 4., cy, 3.4, 3.4, WHITE);
                    dot(x, cy - 1.7, 4.4, 4.4, WHITE);
                    dot(x + 4., cy, 3.5, 3.5, WHITE);
                    block(x - 4., cy - 1., 8., 4.4, 1., WHITE);
                    if wet {
                        for dx in [-4., 0., 4.] {
                            if sky.contains('雪') {
                                dot(x + dx, y + 5., 1., 1., WHITE);
                            } else {
                                line(x + dx + 0.6, y + 3.7, x + dx - 0.6, y + 6.8, 1.5, WHITE);
                            }
                        }
                    }
                } else {
                    label(
                        &sky.chars().take(1).collect::<String>(),
                        95.,
                        0.,
                        18.,
                        30.,
                        SOFT,
                        true,
                    );
                }
                if temp.chars().count() >= 4 {
                    label(temp, 112., 0., 36., 30., tint, true);
                } else {
                    number(temp, 111., 34., tint);
                }
            } else {
                label(
                    weather.strip_prefix("天气").unwrap_or(&weather),
                    86.,
                    0.,
                    64.,
                    30.,
                    if st.weather.problem().is_some() {
                        ORANGE
                    } else {
                        SOFT
                    },
                    true,
                );
            }
            for i in 0..3 {
                let f = i as f32;
                block(
                    NETWORK_X + 1. + 4. * f,
                    16. - 3. * f,
                    2.6,
                    4. + 3. * f,
                    1.25,
                    if i < signal(net.latency) {
                        WHITE
                    } else {
                        HOVER
                    },
                );
            }
            let node = if let Some(sel) = native
                .filter(|n| {
                    n.flclash_process == Some(true) || n.measured.is_some() && net.latency.is_some()
                })
                .and_then(|n| n.selection.as_ref())
            {
                &sel.node
            } else if let Some(n) = native {
                match n.flclash_process {
                    Some(true) => "已启动",
                    Some(false) => "未检测",
                    None => "未知",
                }
            } else if local.is_some() && !net.running {
                "未知"
            } else {
                &net.node
            };
            let node = if node
                .chars()
                .map(|c| if c.is_ascii() { 1 } else { 2 })
                .sum::<usize>()
                > 8
            {
                format!("{}…", node.chars().take(3).collect::<String>())
            } else {
                node.to_owned()
            };
            label(&node, NETWORK_X + 13., 0., 53., 30., WHITE, true);
            let pending = if crate::PRODUCTION {
                st.pending_cards
            } else if local.is_none() && st.mode == Sample::Warning {
                Some(0)
            } else {
                inbox.map(|i| i.pending)
            };
            match pending {
                None => label("钉 --", INBOX_X, 0., QUOTA_X - INBOX_X, 30., SOFT, true),
                Some(0) => label("钉钉", INBOX_X, 0., QUOTA_X - INBOX_X, 30., SOFT, true),
                Some(n) => {
                    let count = if n > 99 {
                        "99+".to_owned()
                    } else {
                        n.to_string()
                    };
                    metric(
                        "钉 ",
                        &count,
                        "",
                        INBOX_X,
                        0.,
                        QUOTA_X - INBOX_X,
                        30.,
                        &self.compact,
                        WHITE,
                        ORANGE,
                        None,
                    );
                }
            }
            if ai.codex.left.is_none() && ai.agy.short.left.is_none() {
                label("—", QUOTA_X, 0., 39., 30., SOFT, true);
            } else {
                rings(QUOTA_X + 14., 15., BAR_RINGS);
            }
            return;
        }
        block(0., -32., st.width(), st.height() + 32., 26., INK);

        for (i, name) in ["AI 额度", "钉钉", "FlClash"].iter().enumerate() {
            let x = TABS[i];
            let sel = st.tab == i;
            if sel || st.hot == Some(i) {
                block(
                    x + 7.,
                    14.,
                    89.,
                    34.,
                    17.,
                    if sel && st.hot == Some(i) {
                        HOVER
                    } else if sel {
                        BUTTON
                    } else {
                        CARD
                    },
                )
            }
            label(
                name,
                x,
                10.,
                103.,
                42.,
                if sel || st.hot == Some(i) {
                    WHITE
                } else {
                    SOFT
                },
                false,
            );
            if sel {
                block(x + 39.5, 44., 24., 2.2, 1.1, CYAN);
            }
        }
        block(
            415.,
            14.,
            124.,
            34.,
            17.,
            if st.hot == Some(SWITCH) { BUTTON } else { INK },
        );
        let info = native
            .filter(|_| st.tab == 0)
            .map(|n| quota::Info::new(ai, n.age_minutes));
        let badge = if crate::PRODUCTION && st.tab == 1 {
            let (text, tint) = self.ding.status();
            dot(431., 31., 3., 3., tint);
            text.to_owned()
        } else if let Some(status) = &info {
            if !status.busy && st.hot == Some(SWITCH) {
                "刷新额度".to_owned()
            } else {
                status.badge.to_owned()
            }
        } else if let Some(live) = local {
            let source = if live.work.is_some() {
                "直连"
            } else if live.native {
                "本机"
            } else {
                "桥接"
            };
            let action = if live.loading || live.work == Some(crate::workbench::Status::Loading) {
                "读取中"
            } else {
                "刷新"
            };
            format!("{source} · {action}")
        } else {
            format!(
                "示例 · {} ↻",
                if st.tab == 1 && st.mode == Sample::Warning {
                    "清零"
                } else {
                    st.mode.name()
                }
            )
        };
        label(
            &badge,
            415.,
            11.,
            124.,
            40.,
            if local.is_none() {
                ORANGE
            } else {
                info.as_ref().map_or(SOFT, |i| i.tint)
            },
            true,
        );
        line(24., 62., 534., 62., 1., DIVIDER);
        let pct = |p: Option<f64>| {
            p.map(|x| format!("{x:.0}%"))
                .unwrap_or_else(|| "未知".into())
        };
        let small = |v: &str, x, y, w, color| label(v, x, y, w, 27., color, true);
        match st.tab {
            0 => {
                rings(48., 88., PANEL_RINGS);
                let label_age = codex_suffix(ai, native.is_some());
                metric(
                    "Codex 周剩余 ",
                    &pct(ai.codex.left),
                    &label_age,
                    83.,
                    if info.is_some() { 64. } else { 74. },
                    235.,
                    27.,
                    if ai.codex_short.left.is_some() {
                        &self.dual_quota
                    } else {
                        &self.caption
                    },
                    WHITE,
                    WHITE,
                    Some(VIOLET),
                );
                metric(
                    if ai.agy.short.left.is_none() && ai.agy.weekly.left.is_some() {
                        "Gemini 周剩余 "
                    } else {
                        "Gemini 5 小时剩余 "
                    },
                    &pct(ai.agy.short.left.or(ai.agy.weekly.left)),
                    if ai.agy.short.left.is_none() && ai.agy.weekly.left.is_some() {
                        " · 无 5h"
                    } else {
                        ""
                    },
                    315.,
                    if info.is_some() { 64. } else { 74. },
                    225.,
                    27.,
                    if ai.agy.short.left.is_none() && ai.agy.weekly.left.is_some() {
                        &self.dual_quota
                    } else {
                        &self.caption
                    },
                    WHITE,
                    WHITE,
                    Some(CYAN),
                );
                if let Some(info) = &info {
                    for (x, w, row) in [(80., 235., &info.codex), (315., 225., &info.gemini)] {
                        b.SetColor(&col(row.1, 1.));
                        rt.DrawText(
                            &row.0.encode_utf16().collect::<Vec<_>>(),
                            &self.dual_quota,
                            &rect(x, 88., x + w, 109.),
                            b,
                            D2D1_DRAW_TEXT_OPTIONS_CLIP,
                            DWRITE_MEASURING_MODE_NATURAL,
                        );
                    }
                    small(&info.reset, 16., 202., 241., SOFT);
                    let busy = info.busy;
                    for (x, width, id, title) in [
                        (
                            261.,
                            135.,
                            GEMINI,
                            if busy { "查询中…" } else { "刷新额度" },
                        ),
                        (
                            404.,
                            131.,
                            AUTO_GEMINI,
                            if ai.agy.automatic {
                                "自动刷新 · 开"
                            } else {
                                "自动刷新 · 关"
                            },
                        ),
                    ] {
                        let active = id == AUTO_GEMINI && ai.agy.automatic;
                        block(
                            x,
                            200.,
                            width,
                            31.,
                            11.,
                            if st.hot == Some(id) {
                                HOVER
                            } else if active {
                                BUTTON
                            } else {
                                CARD
                            },
                        );
                        small(title, x, 202., width, WHITE);
                    }
                } else {
                    small(
                        if local.is_some() {
                            "请切换至本机模式查看额度"
                        } else {
                            "示例数据   ·   亮紫外环为 Codex，青蓝内环为 Gemini"
                        },
                        20.,
                        201.,
                        518.,
                        SOFT,
                    );
                }
                for (index, (name, window, color)) in [
                    ("Codex", &ai.codex, VIOLET),
                    ("Gemini", &ai.agy.weekly, CYAN),
                ]
                .into_iter()
                .enumerate()
                {
                    let y = if info.is_some() {
                        108. + index as f32 * 42.
                    } else {
                        102. + index as f32 * 47.
                    };
                    let used = window.left.map(|n| 100. - n);
                    small(
                        &format!("{name} 周用量  {}", pct(used)),
                        18.,
                        y,
                        183.,
                        WHITE,
                    );
                    let predicted = window.prediction.filter(|_| used.is_some());
                    if let Some(v) = predicted {
                        metric(
                            "预计用至 ",
                            &format!("{v:.0}%"),
                            "",
                            202.,
                            y,
                            130.,
                            27.,
                            &self.caption,
                            SOFT,
                            if v > 100. { ORANGE } else { WHITE },
                            None,
                        );
                    } else {
                        small("暂无预测", 202., y, 130., SOFT);
                    }
                    small(
                        if used.is_none() || window.reset.is_empty() {
                            "重置时间未知"
                        } else {
                            &window.reset
                        },
                        331.,
                        y,
                        209.,
                        SOFT,
                    );
                    block(
                        31.,
                        y + 33.,
                        496.,
                        6.,
                        3.,
                        if used.is_some() {
                            track(color)
                        } else {
                            DIVIDER
                        },
                    );
                    if let Some(v) = used.filter(|v| *v > 0.) {
                        block(31., y + 33., 4.96 * v as f32, 6., 3., color);
                    }
                    if let Some(v) = predicted {
                        let x = 31. + 4.96 * v.min(100.) as f32;
                        line(
                            x,
                            y + 29.,
                            x,
                            y + 43.,
                            2.,
                            if v > 100. { ORANGE } else { WHITE },
                        );
                    }
                }
            }
            1 => {
                let cards = |name: &str| {
                    block(
                        26.,
                        119.,
                        153.,
                        39.,
                        12.,
                        if st.hot == Some(CARDS) { HOVER } else { BUTTON },
                    );
                    small(name, 26., 125., 153., WHITE);
                };
                let direct = local.and_then(|l| l.work);
                if crate::PRODUCTION {
                    let hot = st.hot == Some(CARDS);
                    let (x, y, w, h) = DESK_RECT;
                    block(x, y, w, h, 16., if hot { BUTTON } else { CARD });
                    let known = st.pending_cards;
                    let count = known.map_or_else(|| "—".into(), |n| n.to_string());
                    let urgent = match &self.ding {
                        DingView::Ready { urgent, .. } => *urgent,
                        _ => None,
                    };
                    for (left, name, value, tint) in [
                        (
                            x + 4.,
                            "待处理",
                            count,
                            if known.is_some_and(|n| n > 0) {
                                WHITE
                            } else {
                                SOFT
                            },
                        ),
                        (
                            x + 101.,
                            "紧急",
                            urgent.map_or_else(|| "—".into(), |n| n.to_string()),
                            if urgent.is_some_and(|n| n > 0) {
                                ORANGE
                            } else {
                                SOFT
                            },
                        ),
                    ] {
                        metric(
                            "",
                            &value,
                            "",
                            left,
                            87.,
                            96.,
                            43.,
                            if value.len() > 4 {
                                &self.item
                            } else {
                                &self.count
                            },
                            WHITE,
                            tint,
                            None,
                        );
                        small(name, left, 132., 96., SOFT);
                    }
                    line(226., 95., 226., 162., 1., if hot { HOVER } else { BUTTON });
                    let (heading, detail) = self.ding.preview(known, hot);
                    label(&heading, 230., 91., 291., 37., WHITE, false);
                    small(&detail, 230., 130., 291., SOFT);
                    let shortcut = match self.ding_alerts {
                        Some(true) => "提醒已开   ·   Ctrl + Alt + D",
                        Some(false) => "提醒与热键已暂停",
                        None => "提醒与热键未开启",
                    };
                    small(shortcut, 24., 194., 232., SOFT);
                    block(306., 188., 228., 39., 13., if hot { HOVER } else { BUTTON });
                    small("打开钉钉审批台", 309., 194., 190., WHITE);
                    let arrow = if hot { CYAN } else { WHITE };
                    line(497., 202., 503., 208., 1.8, arrow);
                    line(503., 208., 497., 214., 1.8, arrow);
                } else if let Some(d) = inbox {
                    let count = if local.is_none() && st.mode == Sample::Warning {
                        0
                    } else {
                        d.pending
                    };
                    metric(
                        "待处理  ",
                        &count.to_string(),
                        "",
                        21.,
                        73.,
                        147.,
                        38.,
                        &self.item,
                        WHITE,
                        if count > 0 { ORANGE } else { SOFT },
                        None,
                    );
                    small(&format!("累计 {} 张卡片", d.total), 182., 79., 177., WHITE);
                    small(&format!("同步于 {}", d.last_sync), 361., 79., 173., SOFT);
                    block(24., 117., 510., 104., 15., CARD);
                    if direct.is_some() {
                        cards("打开卡片");
                        small("工作台直连  ·  只读", 203., 125., 297., WHITE);
                        label(
                            if count > 0 {
                                "点击后查看摘要、原文和草稿"
                            } else {
                                "当前没有待处理卡片"
                            },
                            34.,
                            162.,
                            490.,
                            48.,
                            WHITE,
                            true,
                        );
                    } else if local.is_some() && count > 0 {
                        label("待处理消息已隐藏", 32., 127., 494., 40., WHITE, false);
                        small("请在现用工作台处理，预览只显示统计", 34., 172., 490., SOFT);
                    } else if count > 0 {
                        cards("示例卡片");
                        small(&d.sender, 183., 125., 203., WHITE);
                        block(
                            392.,
                            121.,
                            136.,
                            34.,
                            12.,
                            if st.hot == Some(DRAFT) { HOVER } else { BUTTON },
                        );
                        small(
                            if st.draft {
                                "查看原文"
                            } else {
                                "查看草稿"
                            },
                            392.,
                            124.,
                            136.,
                            WHITE,
                        );
                        label(
                            &if st.draft {
                                format!("草稿 · 未发送    {}", d.draft)
                            } else {
                                d.message.clone()
                            },
                            34.,
                            158.,
                            490.,
                            54.,
                            WHITE,
                            true,
                        );
                    } else {
                        label("待处理卡片已清零", 32., 127., 494., 40., WHITE, false);
                        small(
                            if local.is_some() {
                                "历史沟通请查看工作日记"
                            } else {
                                "历史沟通仍可在工作日记中查阅"
                            },
                            34.,
                            172.,
                            490.,
                            SOFT,
                        );
                    }
                } else if let Some(state) = direct {
                    small(state.text(), 24., 82., 510., WHITE);
                    cards("打开卡片");
                    small("待处理数量未知", 195., 125., 297., SOFT);
                    small("工作台直连只读，不发送消息", 23., 180., 510., WHITE);
                } else {
                    label(
                        if native.is_some() {
                            "未连接实时卡片"
                        } else {
                            "工作台未连接"
                        },
                        20.,
                        99.,
                        518.,
                        42.,
                        WHITE,
                        false,
                    );
                    small(
                        if native.is_some() {
                            "沟通记录请点下方日记，实时卡片可在来源菜单启用"
                        } else if local.is_some() {
                            "待处理数量未知，仍可查阅日记"
                        } else {
                            "待处理数量未知，仍可查阅本地日记"
                        },
                        24.,
                        153.,
                        510.,
                        SOFT,
                    );
                }
            }
            _ => {
                if let Some((n, sel)) = native.and_then(|n| Some((n, n.selection.as_ref()?))) {
                    let ready = sel.port.is_some();
                    let title = if n.testing {
                        "测速中"
                    } else if !ready {
                        "端口未知"
                    } else if n.measured.is_some() {
                        "重新测速"
                    } else {
                        "联网测速"
                    };
                    let state = if n.testing {
                        "连接中"
                    } else if n.measured.is_some() && net.latency.is_some() {
                        "已测"
                    } else if n.flclash_process == Some(true) {
                        "已选"
                    } else {
                        "上次选择"
                    };
                    label(
                        &format!("{state}  {}", sel.node),
                        20.,
                        66.,
                        366.,
                        36.,
                        WHITE,
                        false,
                    );
                    small(
                        &format!("{}   ·   {}", sel.profile, sel.group),
                        20.,
                        102.,
                        366.,
                        SOFT,
                    );
                    block(
                        396.,
                        78.,
                        138.,
                        42.,
                        12.,
                        if !ready || n.testing {
                            CARD
                        } else if st.hot == Some(SPEED) {
                            HOVER
                        } else {
                            BUTTON
                        },
                    );
                    label(
                        title,
                        396.,
                        78.,
                        138.,
                        42.,
                        if ready { WHITE } else { SOFT },
                        true,
                    );
                    for (i, site) in ["Google", "YouTube", "哔哩哔哩"].iter().enumerate() {
                        let x = 23. + i as f32 * 174.;
                        let ms = net.sites[i];
                        let status = if n.testing {
                            "正在测试".to_owned()
                        } else if n.measured.is_none() {
                            "未测速".to_owned()
                        } else {
                            ms.map(|n| format!("{n} ms"))
                                .unwrap_or_else(|| "未成功".to_owned())
                        };
                        let color = match signal(ms) {
                            3 => WHITE,
                            2 => ORANGE,
                            0 if n.measured.is_none() => SOFT,
                            _ => 0xffac98,
                        };
                        block(x, 137., 164., 83., 15., CARD);
                        label(&status, x, 144., 164., 38., color, false);
                        small(site, x, 181., 164., SOFT);
                    }
                } else if let Some(n) = native {
                    label(
                        match n.flclash_process {
                            Some(true) => "FlClash 客户端已启动",
                            Some(false) => "未检测到 FlClash 客户端",
                            None => "FlClash 进程状态未知",
                        },
                        20.,
                        99.,
                        518.,
                        42.,
                        WHITE,
                        false,
                    );
                    small("本机订阅信息不可用，未发起测速", 24., 153., 510., SOFT);
                } else if net.running {
                    label(&net.node, 22., 77., 157., 39., WHITE, false);
                    small(&net.profile, 179., 83., 163., WHITE);
                    small(&net.group, 344., 83., 191., SOFT);
                    for (i, (site, ms)) in ["Google", "YouTube", "哔哩哔哩"]
                        .iter()
                        .zip(net.sites)
                        .enumerate()
                    {
                        let x = 23. + i as f32 * 174.;
                        block(x, 126., 164., 91., 15., CARD);
                        let color = match signal(ms) {
                            3 => WHITE,
                            2 => SUN,
                            _ => 0xffac98,
                        };
                        label(
                            &ms.map(|v| format!("{v} ms"))
                                .unwrap_or_else(|| "超时".into()),
                            x,
                            134.,
                            164.,
                            39.,
                            color,
                            false,
                        );
                        small(site, x, 174., 164., SOFT);
                    }
                } else {
                    label(
                        if local.is_some() {
                            "未取得可用的网络状态"
                        } else {
                            "FlClash 未运行"
                        },
                        20.,
                        99.,
                        518.,
                        42.,
                        WHITE,
                        false,
                    );
                    small("当前没有可用的节点与延迟数据", 24., 153., 510., SOFT);
                }
            }
        }
        if st.weather.mode != crate::weather::Mode::Manual {
            small(&st.weather.label(), 14., 293., 530., SOFT);
        }
        let links = if crate::PRODUCTION {
            ["工作日记", "个人随笔", "我的待办"]
        } else {
            ["日记示例", "个人随笔", "本地待办"]
        };
        for (i, name) in links.iter().enumerate() {
            let x = 22. + 174. * i as f32;
            let active = st.hot == Some(i + 3);
            block(
                x + 4.,
                FOOT + 4.,
                158.,
                37.,
                12.,
                if active { HOVER } else { CARD },
            );
            label(name, x, FOOT, 166., 45., WHITE, false);
        }
    }
}

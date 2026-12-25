//! Adapted from Daozai v0.6.79 anim.rs, app.rs, model.rs and shape.rs.
//! Copyright (c) 2026 小唐的Token and Daozai contributors. MIT, see DAOZAI-LICENSE.txt.
use super::*;
pub(super) const PANEL: f32 = 419. / 558.;
pub(super) const BAR: f32 = 30.;
pub(super) const TURN: f32 = 0.34;
pub(super) const LEAVE_MS: u32 = 120;
pub(super) fn dwell(mini: bool) -> u32 {
    if mini {
        400
    } else {
        200
    }
}
pub(super) fn smooth(a: f32, b: f32, t: f32) -> f32 {
    let p = ((t - a) / (b - a)).clamp(0., 1.);
    p * p * (3. - 2. * p)
}
#[derive(Default, Clone, Copy)]
struct Axis {
    x: f32,
    v: f32,
}
impl Axis {
    fn step(&mut self, goal: f32, k: f32, z: f32, dt: f32, snap: bool, closing: bool) -> bool {
        let before = self.x;
        let dt = dt.clamp(0., 0.1);
        let n = (dt * 480.).ceil().max(1.) as usize;
        let h = dt / n as f32;
        for _ in 0..n {
            self.v += (-k * (self.x - goal) - 2. * z * k.sqrt() * self.v) * h;
            self.x += self.v * h;
        }
        if snap
            || closing && before >= goal && self.x < goal
            || (self.x - goal).abs() < 0.04 && self.v.abs() < 0.5
        {
            self.x = goal;
            self.v = 0.;
            false
        } else {
            true
        }
    }
}
#[derive(Clone, Copy, Default)]
pub(super) struct Motion {
    w: Axis,
    h: Axis,
    pub hover: bool,
    pub mini: bool,
    pub p: f32,
    pub open: bool,
    pub tab: usize,
    pub previous: usize,
    pub elapsed: f32,
    offset: f32,
    from_offset: f32,
    opacity: f32,
}
impl Motion {
    pub fn slide(self) -> f32 {
        self.offset * (1. - smooth(0., TURN, self.elapsed))
    }
    pub fn old(self) -> (usize, f32, f32) {
        (
            self.previous,
            self.from_offset,
            self.opacity * (1. - smooth(0., 0.20, self.elapsed)),
        )
    }
    pub fn size(self) -> (f32, f32) {
        (self.w.x, self.h.x)
    }
    // Daozai app.rs: the minimal strip is a shoulderless pill until 2% reveal.
    pub fn strip(self) -> bool {
        self.mini && self.p < 0.02
    }
    pub fn show_face(self) -> bool {
        !self.mini || self.p >= 0.20
    }
    pub fn reveal(self) -> f32 {
        if self.open {
            smooth(0.50, 0.97, self.p)
        } else {
            smooth(0.55, 0.92, self.p)
        }
    }
    pub fn advance(&mut self, s: Island, mini: bool, dt: f32, still: bool) -> bool {
        // Shrink with the closing spring. On return, restore all interactive
        // columns together so they cannot be clicked while cropped.
        let snap = still || self.w.x == 0. || (self.mini && !mini);
        self.mini = mini;
        let swell = self.hover && !s.expanded && !still;
        let base_h = if mini { MINI_HEIGHT } else { BAR };
        let base = if mini {
            MINI_WIDTH
        } else {
            draw::island::WIDTH_IDLE
        };
        let full = Island {
            expanded: true,
            ..s
        }
        .height()
            * PANEL;
        let (w, h, kw, zw, kh, zh) = if s.expanded {
            (419., full, 330., 0.70, 290., 0.74)
        } else if swell {
            (base * 1.075, base_h * 1.13, 420., 0.8, 420., 0.8)
        } else {
            (base, base_h, 620., 1., 620., 1.)
        };
        let moving = self.w.step(w, kw, zw, dt, snap, !s.expanded)
            | self.h.step(h, kh, zh, dt, snap, !s.expanded);
        self.p = ((self.h.x - base_h) / (full - base_h)).clamp(0., 1.);
        if snap || !self.open || !s.expanded {
            self.elapsed = TURN;
            self.opacity = 0.;
            self.offset = 0.;
            self.tab = s.tab;
        } else if self.tab != s.tab {
            let (_, old_x, a) = self.old();
            let back = a > 0.5 && s.tab == self.previous;
            let next = if back {
                old_x
            } else if s.tab > self.tab {
                32.
            } else {
                -32.
            };
            if a > 0.5 && !back {
                self.opacity = a;
            } else {
                self.from_offset = self.slide();
                self.previous = self.tab;
                self.opacity = 1. - a;
            }
            self.tab = s.tab;
            self.offset = next;
            self.elapsed = 0.;
        } else {
            self.elapsed = (self.elapsed + dt).min(TURN);
        }
        self.open = s.expanded;
        moving || self.elapsed < TURN
    }
}
// Shoulder and lower corner use the same points for the HWND and the WIC proof.
pub(super) fn outline(w: i32, h: i32, scale: f32, p: f32, strip: bool) -> Vec<POINT> {
    if strip {
        let radius = h.min(w) as f32 * 0.5;
        let mut points = Vec::with_capacity(34);
        for i in 0..=16 {
            let a = i as f32 * std::f32::consts::PI / 16.;
            points.push(POINT {
                x: (radius * (1. - a.sin())).round() as i32,
                y: (radius * (1. - a.cos())).round() as i32,
            });
        }
        for i in (0..points.len()).rev() {
            let q = points[i];
            points.push(POINT { x: w - q.x, y: q.y });
        }
        return points;
    }
    let f = (5. + 12.6 * p) * scale;
    let fh = ((8. + 8. * p) * scale).min(h as f32 / 2.);
    let k = ((w as f32 - 2. * f) / (419. * scale)).clamp(0.3, 1.);
    let r = ((12.5 + (33. * k - 12.5) * p) * scale).min(h as f32 / 2.);
    let mut rows = Vec::with_capacity(72);
    let mut add = |x: f32, y: f32| {
        rows.push(POINT {
            x: x.round() as i32,
            y: y.round() as i32,
        })
    };
    for i in 0..=14 {
        let t = i as f32 / 14.;
        add(f * (1. - (1. - t).powf(2.4)), fh * t);
    }
    for i in 0..=20 {
        let a = i as f32 * std::f32::consts::FRAC_PI_2 / 20.;
        add(f + r * (1. - a.cos()), h as f32 - r * (1. - a.sin()));
    }
    for i in (0..rows.len()).rev() {
        let q = rows[i];
        rows.push(POINT { x: w - q.x, y: q.y });
    }
    rows
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn hover_reverse_and_power_saving() {
        assert_eq!((dwell(false), dwell(true), LEAVE_MS), (200, 400, 120));
        for hz in [30., 60., 120.] {
            let mut s = Island::default();
            let mut m = Motion::default();
            let dt = 1. / hz;
            assert!(!m.advance(s, false, dt, false));
            let base = m.size();
            m.hover = true;
            for _ in 0..(hz * 0.10) as usize {
                m.advance(s, false, dt, false);
            }
            assert!(m.size().0 > base.0 && m.size().1 > base.1);
            m.hover = false;
            for _ in 0..60 {
                m.advance(s, false, dt, false);
            }
            assert!(!m.advance(s, false, dt, false));
            assert_eq!(m.size(), base);
            s.expanded = true;
            for _ in 0..(hz * 0.1) as usize {
                m.advance(s, false, dt, false);
            }
            let entering = m.size();
            let speed = m.h.v;
            s.close();
            m.advance(s, false, 0., false);
            assert_eq!((m.size(), m.h.v), (entering, speed));
            for _ in 0..(hz * 0.10) as usize {
                m.advance(s, false, dt, false);
            }
            let departing = m.size();
            assert!(departing.1 < entering.1);
            s.expanded = true;
            m.advance(s, false, 0., false);
            assert_eq!(m.size(), departing);
            for _ in 0..(hz * 1.5) as usize {
                m.advance(s, false, dt, false);
            }
            assert!(!m.advance(s, false, dt, false));
            assert_eq!(m.size(), (419., s.height() * PANEL));
            s.close();
            assert!(!m.advance(s, false, dt, true));
            assert_eq!(m.size(), base);
            m.hover = true;
            assert!(!m.advance(s, false, dt, true));
            assert_eq!(m.size(), base);
        }
    }
    #[test]
    fn tab_reversal_preserves_visible_page() {
        let mut s = Island {
            expanded: true,
            ..Default::default()
        };
        let mut m = Motion::default();
        m.advance(s, false, 0., false);
        s.tab = 2;
        m.advance(s, false, 0., false);
        assert_eq!(m.slide(), 32.);
        m.advance(s, false, 0.06, false);
        let a = m.old().2;
        assert!(a > 0.5);
        let dx = m.slide();
        s.tab = 0;
        m.advance(s, false, 0., false);
        assert_eq!(m.old(), (2, dx, 1. - a));
        assert_eq!(m.slide(), 0.);
        assert!(!m.advance(s, false, TURN, false));
        assert_eq!(m.old().2, 0.);
    }
    #[test]
    fn strip_shrinks_swells_opens_and_reverses() {
        let mut s = Island::default();
        let mut m = Motion::default();
        m.advance(s, false, 0., false);
        let normal = m.size();
        assert!(m.advance(s, true, 1. / 60., false));
        assert!(m.size().0 < normal.0 && m.size().0 > MINI_WIDTH);
        for _ in 0..60 {
            m.advance(s, true, 1. / 60., false);
        }
        assert!(m.strip() && !m.show_face());
        assert_eq!(m.size(), (44., 4.5));
        m.hover = true;
        for _ in 0..24 {
            m.advance(s, true, 1. / 60., false);
        }
        assert!(m.strip() && !m.show_face() && m.size().1 > 4.5 && m.size().1 < 5.2);
        m.hover = false;
        s.expanded = true;
        for _ in 0..6 {
            m.advance(s, true, 1. / 60., false);
        }
        let partially_open = m.size();
        s.close();
        m.advance(s, true, 0., false);
        assert_eq!(partially_open, m.size());
        for _ in 0..60 {
            m.advance(s, true, 1. / 60., false);
        }
        assert!(m.strip() && !m.show_face());
        s.expanded = true;
        m.advance(s, true, 0., true);
        assert!(m.show_face() && !m.strip());
        s.close();
        m.advance(s, true, 0., true);
        assert_eq!(m.size(), (44., 4.5));
        m.advance(s, false, 0., false);
        assert_eq!(m.size(), normal);
    }
    #[test]
    fn silhouette_is_symmetric_at_each_size() {
        for (w, h, p) in [(729, 63, 0.), (113, 63, 0.), (954, 527, 1.)] {
            let pts = outline(w, h, 2.1, p, false);
            assert_eq!((pts[0].x, pts[0].y), (0, 0));
            for (l, r) in pts.iter().zip(pts.iter().rev()) {
                assert_eq!((l.x + r.x, l.y), (w, r.y));
                assert!((0..=h).contains(&l.y));
            }
            assert_eq!(pts[pts.len() / 2 - 1].y, h);
        }
    }
}

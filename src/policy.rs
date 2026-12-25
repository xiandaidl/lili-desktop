//! Pure policy. A zero interval means no continuous rendering.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Conditions {
    pub battery: bool,
    pub saving: bool,
    pub locked: bool,
    pub covered: bool,
    pub simulate_battery: bool,
    pub paused: bool,
    pub high_rate: bool,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Schedule {
    Hidden,
    Still,
    Live(u32),
}
impl Conditions {
    pub fn schedule(self) -> Schedule {
        if self.covered || self.locked {
            Schedule::Hidden
        } else if self.paused || self.saving || self.battery || self.simulate_battery {
            Schedule::Still
        } else {
            Schedule::Live(if self.high_rate { 30 } else { 15 })
        }
    }
    pub fn label(self) -> &'static str {
        if self.locked {
            "锁屏"
        } else if self.covered {
            "已遮挡"
        } else if self.saving {
            "系统节电"
        } else if self.battery {
            "电池供电"
        } else if self.simulate_battery {
            "模拟电池"
        } else if self.paused {
            "已暂停"
        } else if self.high_rate {
            "30 FPS"
        } else {
            "15 FPS"
        }
    }
}
#[derive(Clone, Copy, Default)]
pub struct Scene {
    pub island: crate::draw::island::Island,
    pub conditions: Conditions,
    pub period: usize,
    pub rain: bool,
    pub desktop: bool,
}
impl Scene {
    pub fn choose(&mut self, id: usize) {
        match id {
            0..=4 => self.period = id,
            5 => self.rain = !self.rain,
            6 => self.conditions.high_rate = !self.conditions.high_rate,
            7 => self.conditions.simulate_battery = !self.conditions.simulate_battery,
            8 => self.conditions.paused = !self.conditions.paused,
            _ => {}
        }
    }
    // Preview-only RGBA overlay plus lamp intensity, pending separate artwork layers.
    pub fn light(self, minutes: f32) -> [f32; 5] {
        const T: [[f32; 5]; 4] = [
            [1.0, 0.71, 0.47, 0.13, 0.34],
            [1.0, 1.0, 1.0, 0.0, 0.0],
            [0.73, 0.28, 0.11, 0.26, 0.77],
            [0.033, 0.085, 0.21, 0.62, 1.0],
        ];
        if self.period != 0 {
            return T[self.period - 1];
        }
        // Phase boundaries are test values, not astronomical sunrise times.
        let marks = [
            (0., 3),
            (300., 3),
            (390., 0),
            (510., 1),
            (990., 1),
            (1080., 2),
            (1200., 3),
            (1440., 3),
        ];
        let m = minutes.rem_euclid(1440.);
        let mut a = [0.; 5];
        for b in marks.windows(2) {
            let ((from, i), (to, j)) = (b[0], b[1]);
            if m < to {
                let f = (m - from) / (to - from);
                let u = f * f * (3. - 2. * f);
                for n in 0..5 {
                    a[n] = T[i][n] + (T[j][n] - T[i][n]) * u
                }
                break;
            }
        }
        a
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn all_runtime_modes() {
        for mask in 0..128 {
            let c = Conditions {
                battery: mask & 1 != 0,
                saving: mask & 2 != 0,
                locked: mask & 4 != 0,
                covered: mask & 8 != 0,
                simulate_battery: mask & 16 != 0,
                paused: mask & 32 != 0,
                high_rate: mask & 64 != 0,
            };
            assert_eq!(
                c.schedule(),
                if mask & 12 != 0 {
                    Schedule::Hidden
                } else if mask & 63 != 0 {
                    Schedule::Still
                } else if mask == 0 {
                    Schedule::Live(15)
                } else {
                    Schedule::Live(30)
                }
            );
        }
    }
    #[test]
    fn battery_and_saver_override_manual_controls() {
        let mut s = Scene::default();
        s.conditions.battery = true;
        for id in 0..9 {
            s.choose(id);
            assert_eq!(s.conditions.schedule(), Schedule::Still)
        }
        s.conditions.covered = true;
        assert_eq!(s.conditions.schedule(), Schedule::Hidden);
        s.conditions = Conditions {
            saving: true,
            ..Default::default()
        };
        assert_eq!(s.conditions.schedule(), Schedule::Still);
    }
    #[test]
    fn day_cycle_continuous() {
        let s = Scene::default();
        assert_eq!(s.light(0.), s.light(1440.));
        for m in 0..1440 {
            let a = s.light(m as f32);
            let b = s.light((m + 1) as f32);
            for k in 0..5 {
                assert!((a[k] - b[k]).abs() < 0.02)
            }
        }
    }
    #[test]
    fn explicit_light_never_tracks_clock() {
        let mut s = Scene::default();
        for id in 1..=4 {
            s.choose(id);
            assert_eq!(s.light(0.), s.light(720.));
        }
    }
}

//! Only these two values affect the office background. Neither the minute
//! within a period nor the age or source of a weather reading is a paint key.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(in crate::actor) struct Sky {
    pub(super) period: u8,
    pub(super) rainy: bool,
}

impl Default for Sky {
    fn default() -> Self {
        // Deterministic daylight for the existing offscreen fixtures.
        Self::at(12 * 60, false)
    }
}

impl Sky {
    pub(in crate::actor) fn at(minute: u16, rainy: bool) -> Self {
        let period = match minute {
            300..480 => 0,
            480..1020 => 1,
            1020..1140 => 2,
            _ => 3,
        };
        Self { period, rainy }
    }

    pub(in crate::actor) fn update(&mut self, minute: u16, rainy: bool) -> bool {
        let next = Self::at(minute, rainy);
        let changed = *self != next;
        *self = next;
        changed
    }
}

#[cfg(test)]
mod tests {
    use super::super::*;

    #[test]
    fn local_day_has_exactly_four_light_changes() {
        for rain in [false, true] {
            let mut sky = Sky::at(1439, rain);
            let mut changes = Vec::new();
            for minute in 0..1440 {
                if sky.update(minute, rain) {
                    changes.push((minute, sky.period));
                }
                assert_eq!(sky.rainy, rain);
                assert!(!sky.update(minute, rain));
            }
            assert_eq!(changes, [(300, 0), (480, 1), (1020, 2), (1140, 3)]);
            assert!(!sky.update(0, rain));
        }
    }

    #[test]
    fn rain_and_time_coalesce_on_visible_check_even_when_still() {
        use crate::policy::Conditions;
        let mut sky = Sky::at(479, false);
        let mut c = Conditions::default();
        let mut check = |minute, rainy, conditions: Conditions| {
            conditions.schedule() != Schedule::Hidden && sky.update(minute, rainy)
        };
        c.covered = true;
        assert!(!check(480, true, c));
        c.locked = true;
        c.covered = false;
        assert!(!check(1020, false, c));
        c.locked = false;
        c.battery = true;
        assert_eq!(c.schedule(), Schedule::Still);
        assert!(check(1140, true, c));
        assert!(!check(1141, true, c));
        assert!(check(1141, false, c));
        assert!(!check(1141, false, c));
        c.battery = false;
        c.saving = true;
        assert!(check(300, true, c));
        assert!(!check(301, true, c));
        c.saving = false;
        assert!(!check(302, true, c));
        assert!(check(299, true, c)); // backwards clock correction
        assert_eq!(sky, Sky::at(299, true));
    }

    // Uses the original local office art, a software bitmap, synthetic tasks
    // and fixed local minutes. No HWND, session, weather query or user data.
    #[cfg(not(feature = "production"))]
    #[test]
    fn office_sky_proof() -> Result<()> {
        use std::hash::{DefaultHasher, Hasher};
        unsafe {
            CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;
            let result = (|| -> Result<()> {
                let wic: IWICImagingFactory =
                    CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)?;
                let d: ID2D1Factory = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
                let bitmap = wic.CreateBitmap(
                    3120,
                    2080,
                    &GUID_WICPixelFormat32bppPBGRA,
                    WICBitmapCacheOnLoad,
                )?;
                let rt = d.CreateWicBitmapRenderTarget(
                    &bitmap,
                    &D2D1_RENDER_TARGET_PROPERTIES {
                        dpiX: 96.,
                        dpiY: 96.,
                        ..Default::default()
                    },
                )?;
                let mut canvas = Canvas::bind(&rt, &Art::read(&wic)?)?;
                canvas.tasks = Some((
                    3,
                    vec![
                        "核对教学计划".into(),
                        "确认教研活动安排".into(),
                        "整理实训资料".into(),
                    ],
                ));
                let brush = rt.CreateSolidColorBrush(&D2D1_COLOR_F::default(), None)?;
                let mut view = View::default();
                view.scene.desktop = true;
                view.pose.state = State::Idle;
                let export = std::env::var("SHANHE_SKY_PROOF").as_deref() == Ok("1");
                if export {
                    std::fs::create_dir_all("out/sky-037")?;
                }
                let mut fingerprints = std::collections::HashSet::new();
                for (hour, name) in [(6, "dawn"), (12, "day"), (18, "dusk"), (23, "night")] {
                    for rainy in [false, true] {
                        let weather = if rainy { "rain" } else { "clear" };
                        view.sky = Sky::at(hour * 60, rainy);
                        canvas.compose(&rt, &brush, &view, false, true, None)?;
                        let mut signature = DefaultHasher::new();
                        signature.write(&probe::pixels(&bitmap)?);
                        assert!(
                            fingerprints.insert(signature.finish()),
                            "duplicate {name}-{weather}"
                        );
                        if export {
                            probe::snapshot(
                                &wic,
                                &bitmap,
                                &format!("out/sky-037/{name}-{weather}.png"),
                            )?;
                        }
                    }
                }

                // A retained typing strike must match a fresh full composition
                // even with both night lighting and rain present.
                let mut dialogue = Dialogue::default();
                view.pose = dialogue.update(State::Work, 0.);
                canvas.compose(&rt, &brush, &view, false, true, None)?;
                view.pose = dialogue.update(State::Work, 2. / 15.);
                canvas.compose(&rt, &brush, &view, true, true, None)?;
                let partial = probe::pixels(&bitmap)?;
                canvas.compose(&rt, &brush, &view, false, true, None)?;
                let full = probe::pixels(&bitmap)?;
                if let Some(i) = partial.iter().zip(&full).position(|(a, b)| a != b) {
                    return Err(Error::new(
                        E_FAIL,
                        format!("夜雨打字局部与全绘不同 {},{}", i / 4 % 3120, i / 4 / 3120),
                    ));
                }
                if export {
                    // Keep the same key strike for the clear-night proof.
                    view.sky = Sky::at(23 * 60, false);
                    canvas.compose(&rt, &brush, &view, false, true, None)?;
                    probe::snapshot(&wic, &bitmap, "out/sky-037/night-work.png")?;
                    view.pose = Pose {
                        state: State::Wait,
                        ..Default::default()
                    };
                    canvas.compose(&rt, &brush, &view, false, true, None)?;
                    probe::snapshot(&wic, &bitmap, "out/sky-037/night-wave.png")?;
                }
                Ok(())
            })();
            CoUninitialize();
            result
        }
    }
}

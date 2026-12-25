use super::*;
use crate::modules::Local;
use motion::*;
fn transform(scale: f32, x: f32, y: f32) -> Matrix3x2 {
    Matrix3x2 {
        M11: scale,
        M22: scale,
        M31: x,
        M32: y,
        ..Default::default()
    }
}
// Anchor to the actual window on both axes while resting. On expansion
// follow the header centre independently of either wing or page movement.
pub(super) fn portrait_pose(
    height: f32,
    scale: f32,
    p: f32,
    header_y: f32,
    zoom: f32,
) -> (f32, f32) {
    let t = smooth(0.02, 0.55, p);
    let resting = (height * 0.5).min(17. * scale);
    (
        resting + (header_y + 31. * zoom - resting) * t,
        0.58 * scale + (zoom - 0.58 * scale) * t,
    )
}
pub(super) unsafe fn draw(
    rt: &ID2D1RenderTarget,
    face: &Face,
    s: Island,
    local: Option<&Local>,
    minute: Option<u16>,
    m: Motion,
    scale: f32,
    eyes: Option<&mut eyes::Player>,
) -> Result<()> {
    // The window region already clips the black clear to the exact strip.
    // Keep both animated eyes and the static atlas out of its closing tail.
    if !m.show_face() {
        return Ok(());
    }
    let sz = rt.GetPixelSize();
    let cx = sz.width as f32 / 2.;
    let (w, h) = m.size();
    let panel = Island {
        expanded: true,
        ..s
    };
    let resident = Island {
        expanded: false,
        ..s
    };
    let bw = if m.mini { MINI_WIDTH } else { resident.width() };
    let fit = (w / 419.).clamp(0.8, 1.);
    let zoom = PANEL * scale * fit;
    let x = (cx - 279. * zoom).round();
    let y = ((h - panel.height() * PANEL * fit) * 0.5 * scale)
        .max(0.)
        .round();
    let (cy, k) = portrait_pose(sz.height as f32, scale, m.p, y, zoom);
    let portrait = || {
        if let Some(player) = eyes {
            if player.draw(rt, cx, cy, k / 0.58).is_ok() {
                return;
            }
        }
        face.avatar(rt, s.frame, cx, cy, k);
    };
    let bar_x = (cx - bw * scale / 2.).round();
    let bar_y = ((h - BAR).min(12.) * scale * 0.5).round();
    let reveal = m.reveal();
    let (old, _, opacity) = m.old();
    if m.p == 0. || m.p < 0.035 && h <= 34. {
        rt.SetTransform(&transform(scale, bar_x, bar_y));
        face.content(rt, resident, local, m.mini, minute);
        portrait();
        return Ok(());
    }
    if reveal >= 1. && m.elapsed >= TURN {
        rt.SetTransform(&transform(zoom, x, y));
        face.content(rt, panel, local, false, None);
        portrait();
        return Ok(());
    }
    // Only allocate temporary surfaces during a transition. At rest draw directly.
    rt.SetTransform(&transform(1., 0., 0.));
    let render = |state: Island, scale: f32, mini: bool| -> Result<ID2D1Bitmap> {
        let px = D2D_SIZE_U {
            width: ((if mini { MINI_WIDTH } else { state.width() }) * scale).ceil() as u32,
            height: (state.height() * scale).ceil() as u32,
        };
        let layer = rt.CreateCompatibleRenderTarget(
            None,
            Some(&px),
            None,
            D2D1_COMPATIBLE_RENDER_TARGET_OPTIONS_NONE,
        )?;
        layer.BeginDraw();
        layer.Clear(Some(&draw::island::background()));
        layer.SetTransform(&transform(scale, 0., 0.));
        face.content(&layer, state, local, mini, minute);
        layer.EndDraw(None, None)?;
        layer.GetBitmap()
    };
    let blit = |img: &ID2D1Bitmap, left: f32, top: f32, a: f32| {
        let size = img.GetPixelSize();
        let r = D2D_RECT_F {
            left,
            top,
            right: left + size.width as f32,
            bottom: top + size.height as f32,
        };
        rt.DrawBitmap(
            img,
            Some(&r),
            a,
            D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
            None,
        );
    };
    let bar_alpha = 1. - smooth(0.08, 0.36, m.p);
    let header = smooth(0.20, 0.47, m.p);
    if bar_alpha > 0. && !m.mini {
        let bar = render(resident, scale, m.mini)?;
        blit(&bar, bar_x, bar_y, bar_alpha);
    }
    if header > 0. {
        let current = render(panel, zoom, false)?;
        let cut = y + 63. * zoom;
        let clip = |top, bottom| {
            rt.PushAxisAlignedClip(
                &D2D_RECT_F {
                    left: 0.,
                    top,
                    right: sz.width as f32,
                    bottom,
                },
                D2D1_ANTIALIAS_MODE_ALIASED,
            )
        };
        if m.elapsed < TURN && reveal >= 1. {
            let body = D2D_RECT_F {
                left: x + 10. * zoom,
                top: y + 63. * zoom,
                right: x + 548. * zoom,
                bottom: y + 236. * zoom,
            };
            clip(0., cut);
            blit(&current, x, y, 1.);
            rt.PopAxisAlignedClip();
            clip(body.bottom, sz.height as f32);
            blit(&current, x, y, 1.);
            rt.PopAxisAlignedClip();
            if opacity > 0. {
                let prior = render(
                    Island {
                        tab: old,
                        hot: None,
                        ..panel
                    },
                    zoom,
                    false,
                )?;
                rt.PushAxisAlignedClip(&body, D2D1_ANTIALIAS_MODE_ALIASED);
                blit(&prior, x + m.old().1 * scale, y, reveal);
                rt.PopAxisAlignedClip();
            }
            rt.PushAxisAlignedClip(&body, D2D1_ANTIALIAS_MODE_ALIASED);
            blit(&current, x + m.slide() * scale, y, (1. - opacity) * reveal);
            rt.PopAxisAlignedClip();
        } else {
            clip(0., cut);
            blit(&current, x, y, header);
            rt.PopAxisAlignedClip();
            if reveal > 0. {
                clip(cut, sz.height as f32);
                blit(&current, x, y, reveal);
                rt.PopAxisAlignedClip();
            }
        }
    }
    portrait();
    Ok(())
}

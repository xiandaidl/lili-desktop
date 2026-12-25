//! Office arm rig in the 1536 x 1024 artwork's coordinates.
//! Each sleeve pivots at the elbow. The two paws have independent contact
//! and rebound times. Cache only their small rectangles when loading the art.
use super::{rect, Patch, W};

const LEVELS: usize = 5;
const BOUNDS: [(usize, usize, usize, usize); 2] = [(534, 574, 690, 715), (813, 592, 969, 726)];

// Left starts raised and right starts down in typing.png. The beat is in
// 15 Hz ticks. Unequal runs with a short rest between phrases.
const PHRASE: [[u8; 2]; 36] = [
    [0, 0],
    [2, 3],
    [5, 5],
    [4, 4],
    [2, 1],
    [0, 0],
    [1, 3],
    [5, 5],
    [3, 3],
    [1, 0],
    [0, 1],
    [1, 3],
    [3, 5],
    [5, 4],
    [4, 2],
    [2, 0],
    [1, 2],
    [2, 4],
    [2, 4],
    [2, 4],
    [1, 3],
    [0, 0],
    [2, 2],
    [5, 5],
    [4, 4],
    [1, 1],
    [0, 0],
    [2, 3],
    [5, 5],
    [3, 4],
    [1, 1],
    [0, 0],
    [2, 2],
    [3, 4],
    [3, 4],
    [2, 3],
];

pub(super) fn beat(seconds: f32) -> [u8; 2] {
    PHRASE[(seconds * 15.).round() as usize % PHRASE.len()]
}

pub(super) fn layers(levels: [u8; 2]) -> [usize; 2] {
    let index = |hand: usize| 6 + hand * (LEVELS + 1) + levels[hand] as usize;
    [index(0), index(1)]
}

// Lower contour of each cuff and its four digits. Keep the keyboard plane
// stationary even where lifting a paw exposes previously occluded keycaps.
const LEFT: &[(usize, f32)] = &[
    (534, 655.),
    (540, 660.),
    (543, 671.),
    (547, 679.),
    (552, 684.),
    (558, 688.),
    (573, 694.),
    (585, 696.),
    (598, 695.),
    (608, 691.),
    (614, 693.),
    (623, 693.),
    (628, 691.),
    (632, 685.),
    (640, 686.),
    (650, 684.),
    (654, 681.),
    (656, 674.),
    (662, 676.),
    (669, 675.),
    (674, 672.),
    (677, 667.),
    (680, 662.),
    (690, 662.),
];
const RIGHT: &[(usize, f32)] = &[
    (813, 677.),
    (825, 684.),
    (827, 696.),
    (831, 706.),
    (836, 711.),
    (845, 713.),
    (851, 712.),
    (857, 716.),
    (864, 718.),
    (870, 718.),
    (876, 715.),
    (882, 718.),
    (892, 719.),
    (900, 717.),
    (904, 715.),
    (910, 717.),
    (919, 716.),
    (924, 713.),
    (929, 706.),
    (938, 705.),
    (948, 701.),
    (955, 695.),
    (959, 689.),
    (962, 681.),
    (969, 666.),
];
fn edge(hand: usize, x: usize) -> f32 {
    let points = if hand == 0 { LEFT } else { RIGHT };
    let n = points.partition_point(|p| p.0 <= x);
    let (a, u) = points[n - 1];
    let (b, v) = points[n];
    u + (v - u) * (x - a) as f32 / (b - a) as f32
}
fn smooth(a: f32, b: f32, x: f32) -> f32 {
    let u = ((x - a) / (b - a)).clamp(0., 1.);
    u * u * (3. - 2. * u)
}
fn sample(image: &[u8], x: usize, y: usize) -> [f32; 3] {
    let i = 4 * (y * W as usize + x);
    [image[i] as f32, image[i + 1] as f32, image[i + 2] as f32]
}
fn mix(a: [f32; 3], b: [f32; 3], k: f32) -> [f32; 3] {
    std::array::from_fn(|i| a[i] + (b[i] - a[i]) * k)
}

pub(super) fn bake(image: &[u8], idle: &[u8]) -> Vec<Patch> {
    let mut out = Vec::new();
    for (hand, (l, t, r, b)) in BOUNDS.into_iter().enumerate() {
        let mut poses: Vec<_> = (0..=LEVELS)
            .map(|_| Patch {
                rect: rect(l as f32, t as f32, r as f32, b as f32),
                data: vec![255; (r - l) * (b - t) * 4],
            })
            .collect();
        for x in l..r {
            let bottom = edge(hand, x);
            let fx = x as f32;
            let side =
                smooth(l as f32, l as f32 + 10., fx) * smooth(r as f32 - 1., r as f32 - 12., fx);
            // Arc of the wrist relative to the cuff. The leading digits
            // travel further than the outside of the forearm.
            let reach = if hand == 0 {
                smooth(540., 620., fx)
            } else {
                smooth(961., 879., fx)
            };
            let arc = if hand == 0 {
                4. + 12. * reach
            } else {
                -4. - 16. * reach
            };
            for y in t..b {
                let fy = y as f32;
                let original = sample(image, x, y);
                // Keep the breast pocket and the exposed edge of the keyboard
                // fixed as the far wrist swings up past them.
                let joint = if hand == 1 {
                    let sleeve = 677. - 45. * smooth(843., 876., fx);
                    smooth(sleeve - 36., sleeve, fy) * side * smooth(823., 828., fx)
                } else {
                    smooth(t as f32, t as f32 + 53., fy) * side
                };
                let key = if hand == 0 || fy > bottom + 9. {
                    original
                } else if y >= 705 {
                    sample(idle, x, y)
                } else if y >= 682 {
                    sample(image, x - 139, y)
                } else {
                    sample(image, 811, y)
                };
                for (level, patch) in poses.iter_mut().enumerate() {
                    let p = level as f32 / LEVELS as f32;
                    let dy = arc * p * joint;
                    let sy = fy - dy;
                    let clamped = sy.min(bottom + 1.);
                    let row = clamped.floor() as usize;
                    let arm = mix(
                        sample(image, x, row),
                        sample(image, x, row + 1),
                        clamped.fract(),
                    );
                    let gap = (x < 826 && sy >= 681.)
                        || (x == 826 && (681. ..689.).contains(&sy))
                        || (x == 827 && (681. ..687.).contains(&sy));
                    let coverage = if hand == 1 && gap {
                        0.
                    } else {
                        smooth(1., -0.6, sy - bottom)
                    };
                    let mut background = if hand == 1 && x < 826 {
                        if y < 682 && sy >= 681. {
                            sample(image, 817, y)
                        } else {
                            original
                        }
                    } else if hand == 1 {
                        mix(original, key, smooth(8., 2., fy - bottom) * side)
                    } else {
                        original
                    };
                    if y >= 684 {
                        let shadow = smooth(8., 0., sy - bottom)
                            * side
                            * reach
                            * if hand == 0 { 0.27 * p } else { 0.28 - 0.18 * p };
                        background = background.map(|v| v * (1. - shadow));
                    }
                    let rgb = if level == 0 {
                        original
                    } else {
                        mix(background, arm, coverage)
                    };
                    let i = ((y - t) * (r - l) + x - l) * 4;
                    patch.data[i..i + 3].copy_from_slice(&rgb.map(|v| v.round() as u8));
                }
            }
        }
        out.extend(poses);
    }
    out
}

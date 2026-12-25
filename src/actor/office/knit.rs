//! Wardrobe masks in the original 1536 × 1024 canvas. Apply at load time
//! so the retained scene and all twelve typing patches share one outfit.
use super::{State, W};

type Point = (i32, i32);

// Follow the lower cheek, then the outside of each sleeve and the top
// of each paw. The keyboard line belongs to the original artwork.
const REST: &[Point] = &[
    (656, 531),
    (689, 538),
    (717, 544),
    (746, 548),
    (777, 544),
    (815, 537),
    (836, 531),
    (864, 530),
    (884, 542),
    (910, 563),
    (954, 623),
    (964, 658),
    (958, 684),
    (940, 684),
    (938, 670),
    (933, 661),
    (924, 652),
    (914, 646),
    (904, 643),
    (894, 641),
    (880, 641),
    (869, 643),
    (861, 647),
    (853, 652),
    (844, 659),
    (838, 668),
    (835, 676),
    (835, 683),
    (670, 683),
    (668, 671),
    (664, 663),
    (658, 658),
    (649, 650),
    (640, 646),
    (629, 642),
    (618, 640),
    (607, 640),
    (598, 641),
    (588, 644),
    (580, 647),
    (572, 652),
    (565, 658),
    (559, 667),
    (557, 677),
    (557, 683),
    (540, 683),
    (535, 647),
    (552, 604),
    (591, 550),
];
const WORK: &[Point] = &[
    (617, 543),
    (646, 559),
    (674, 570),
    (705, 578),
    (736, 583),
    (762, 583),
    (793, 578),
    (828, 566),
    (873, 545),
    (899, 556),
    (941, 611),
    (965, 660),
    (959, 682),
    (955, 694),
    (944, 700),
    (935, 702),
    (933, 685),
    (930, 677),
    (924, 669),
    (914, 662),
    (906, 658),
    (895, 655),
    (883, 654),
    (874, 655),
    (865, 657),
    (854, 661),
    (846, 666),
    (836, 673),
    (828, 683),
    (652, 683),
    (656, 675),
    (670, 677),
    (677, 672),
    (679, 666),
    (676, 654),
    (674, 649),
    (672, 645),
    (668, 639),
    (660, 633),
    (652, 629),
    (644, 627),
    (636, 626),
    (627, 624),
    (618, 624),
    (609, 625),
    (601, 627),
    (592, 631),
    (584, 636),
    (577, 642),
    (570, 652),
    (567, 660),
    (567, 672),
    (574, 683),
    (585, 692),
    (562, 689),
    (543, 680),
    (536, 651),
    (552, 601),
    (591, 553),
];
const WAVE: &[Point] = &[
    (484, 516),
    (490, 508),
    (497, 525),
    (521, 523),
    (543, 512),
    (555, 497),
    (555, 481),
    (567, 481),
    (597, 523),
    (631, 524),
    (692, 539),
    (692, 683),
    (587, 683),
    (597, 645),
    (588, 633),
    (533, 608),
    (506, 580),
    (482, 539),
];

// Scan line intersections keep the per-frame draw path free of masking work.
pub(super) fn apply(state: State, original: &mut [u8], knit: &[u8]) {
    let outline = match state {
        State::Idle => REST,
        State::Work => WORK,
        State::Wait => WAVE,
    };
    let mut crossings = Vec::with_capacity(8);
    // Evaluate four horizontal spans per row, including fractional end
    // coverage. Preserve the original ink outline along each paw.
    for y in 480..704 {
        let mut alpha = [0f32; W as usize];
        for dy in [0.125, 0.375, 0.625, 0.875] {
            let py = y as f32 + dy;
            crossings.clear();
            let mut a = outline[outline.len() - 1];
            for &b in outline {
                if (a.1 as f32 > py) != (b.1 as f32 > py) {
                    let t = (py - a.1 as f32) / (b.1 - a.1) as f32;
                    crossings.push(a.0 as f32 + (b.0 - a.0) as f32 * t);
                }
                a = b;
            }
            crossings.sort_unstable_by(f32::total_cmp);
            for pair in crossings.chunks_exact(2) {
                for x in pair[0] as usize..pair[1].ceil() as usize {
                    let start = pair[0].max(x as f32);
                    let end = pair[1].min(x as f32 + 1.);
                    alpha[x] += (end - start) * 0.25;
                }
            }
        }
        for (x, weight) in alpha.into_iter().enumerate() {
            if weight == 0. {
                continue;
            }
            let dst = 4 * (y * W as usize + x);
            // The lifted v04 paw exposes fabric hidden under the lower v06
            // paw. Continue the neighbouring cable stitch under the fingertips.
            let sx = if state == State::Work && y >= 658 && (652..674).contains(&x) {
                674 + (674 - x)
            } else {
                x
            };
            let src = 4 * (y * W as usize + sx);
            for c in 0..3 {
                let base = original[dst + c] as f32;
                original[dst + c] = (base + (knit[src + c] as f32 - base) * weight).round() as u8;
            }
        }
    }
}

// Blend the shoulder into the fixed idle torso before premultiplication.
// Below the elbow the join must stay to the right of the resting paw.
pub(super) fn join_wave(plane: &mut [u8]) {
    for y in 539..683 {
        let start = if y < 640 { 646 } else { 672 };
        for x in start..692 {
            let t = (x - start) as f32 / (691 - start) as f32;
            plane[4 * (y * W as usize + x) + 3] =
                (255. * (1. - t * t * (3. - 2. * t))).round() as u8;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn wave_fades_into_torso_but_covers_the_resting_paw() {
        let mut plane = vec![255; (W * super::super::H * 4) as usize];
        join_wave(&mut plane);
        let opacity = |x: usize, y: usize| plane[4 * (y * W as usize + x) + 3];
        assert_eq!(opacity(691, 580), 0);
        assert_eq!(opacity(691, 681), 0);
        assert_eq!(opacity(666, 679), 255);
        assert_eq!(opacity(514, 465), 255);
    }
    #[test]
    fn clothes_leave_the_face_keys_and_paw_centres_untouched() {
        let n = (W * super::super::H * 4) as usize;
        let knit = vec![255; n];
        for (state, sleeve, paw) in [
            (State::Idle, (613, 595), (607, 668)),
            (State::Work, (617, 595), (624, 653)),
            (State::Wait, (557, 564), (511, 465)),
        ] {
            let mut base = vec![0; n];
            apply(state, &mut base, &knit);
            let at = |(x, y): (usize, usize)| base[4 * (y * W as usize + x)];
            assert_eq!(at(sleeve), 255);
            for pt in [
                paw,
                (887, 682),
                (748, 509),
                (712, 686),
                (610, 708),
                (898, 718),
                (1020, 605),
            ] {
                assert_eq!(at(pt), 0, "{state:?} {pt:?}");
            }
        }
    }
}

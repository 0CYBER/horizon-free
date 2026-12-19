//! Which of a mesh's solid quads each part's draws hold for a shader pack whose solid and cutout
//! terrain draw with programs of their own (`solid_parts`): each program must get every quad
//! it keeps, and the opaque one no cutout quad of a section.

use super::{Quads, Sides, metal_solid_bounds, solid_parts};

/// A sorted, split mesh of ten quads, not grouped (`slot`): bucket 0 holds opaque quads 0-2,
/// then cutout quads 3-4; the last bucket opaque quad 5, then cutout quads 6-9.
fn mesh() -> Sides {
    let mut ends = [5; 14];
    ends[0] = 3;
    ends[12] = 6;
    ends[13] = 10;
    Sides::from_parts(ends, false, true, [0.0; 7])
}

/// The quads each group's draws hold, by index.
fn groups(parts: &[(u8, Quads)]) -> [Vec<u32>; 2] {
    let sides = mesh();
    let mut groups = [Vec::new(), Vec::new()];
    for &(group, part) in parts {
        sides.every(part, |first, count| {
            groups[usize::from(group)].extend(first..first + count);
        });
    }
    for g in &mut groups {
        g.sort_unstable();
    }
    groups
}

#[test]
fn a_split_pack_gets_each_part_of_a_section_apart_and_every_quad_of_a_tile_in_both() {
    let opaque = vec![0, 1, 2, 5];
    let cutout = vec![3, 4, 6, 7, 8, 9];
    let all: Vec<u32> = (0..10).collect();
    for fading in [false, true] {
        // A section, fading or not: the pack's programs pick the part by the quad's layer.
        assert_eq!(
            groups(solid_parts(true, true, fading, false)),
            [opaque.clone(), cutout.clone()],
            "section, fading {fading}"
        );
        // A distant tile: its lava is solid by its sprite, which the mesh's parts don't know,
        // so both programs get all of it.
        assert_eq!(
            groups(solid_parts(true, true, fading, true)),
            [all.clone(), all.clone()],
            "tile, fading {fading}"
        );
    }
}

#[test]
fn metals_own_passes_draw_every_quad_of_a_pack_layout() {
    // A split pack's lists reach the game's own passes when its flat tables find no room.
    // terrain.wgsl's `opaque_quad`: the opaque pass keeps an opaque quad of a section that
    // isn't fading, the cutout pass every other quad.
    let opaque = [0, 1, 2, 5];
    for fading in [false, true] {
        let [first, second] = groups(solid_parts(true, true, fading, false));
        // The draws in list order: group 0's, then group 1's.
        let draws: Vec<u32> = first.iter().chain(&second).copied().collect();
        let (opaque_end, cutout_start) = (first.len(), first.len());
        let (end, start) = metal_solid_bounds(true, opaque_end, cutout_start, draws.len() as u32);
        let mut drawn: Vec<u32> = draws[..end as usize]
            .iter()
            .filter(|q| !fading && opaque.contains(q))
            .chain(
                draws[start as usize..]
                    .iter()
                    .filter(|q| fading || !opaque.contains(q)),
            )
            .copied()
            .collect();
        drawn.sort_unstable();
        assert_eq!(drawn, (0..10).collect::<Vec<_>>(), "fading {fading}");
    }
}

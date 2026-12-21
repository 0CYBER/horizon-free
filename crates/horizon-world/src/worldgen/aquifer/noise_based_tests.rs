use super::{
    tests::{STATES, registry, samplers},
    *,
};
use crate::worldgen::aquifer::GlobalFluidPicker;
use horizon_core::random::LegacyPositionalRandom;

#[test]
fn closest_tie_breaking_and_overflow_matches_vanilla_across_all_isas() {
    fn vanilla_closest(cells: &Cells, y: i32) -> ([i32; 4], [usize; 4]) {
        let mut distances = [i32::MAX; 4];
        let mut indices = [0usize; 4];
        for i in 0..12 {
            let ay = cells.y[i].wrapping_sub(y);
            let distance = cells.horizontal[i].wrapping_add(ay.wrapping_mul(ay));
            let index = cells.index[i] as usize;
            if distance <= distances[0] {
                distances = [distance, distances[0], distances[1], distances[2]];
                indices = [index, indices[0], indices[1], indices[2]];
            } else if distance <= distances[1] {
                distances[3] = distances[2];
                distances[2] = distances[1];
                distances[1] = distance;
                indices[3] = indices[2];
                indices[2] = indices[1];
                indices[1] = index;
            } else if distance <= distances[2] {
                distances[3] = distances[2];
                distances[2] = distance;
                indices[3] = indices[2];
                indices[2] = index;
            } else if distance <= distances[3] {
                distances[3] = distance;
                indices[3] = index;
            }
        }
        (distances, indices)
    }

    let registry = registry(&STATES);
    let air = registry.default_state("minecraft:air").unwrap();
    let water = registry.default_state("minecraft:water").unwrap();
    let lava = registry.default_state("minecraft:lava").unwrap();
    let mut context = SamplerContext::cached();
    let mut aquifer = NoiseBasedAquifer::new(
        samplers(),
        GlobalFluidPicker::new(63, water, lava, air),
        LegacyPositionalRandom::new(7),
        RegistryAquiferBlockStates::new(&registry).unwrap(),
        DensityVolume::new([16, 384, 16], [0, -64, 0], [1; 3]).unwrap(),
        &mut context,
    )
    .unwrap();

    // Assign 12 distinct non-monotonic grid indices so any tie-breaking order bug shows up.
    let mut index = [0u32; 16];
    for (i, id) in [42, 7, 99, 13, 5, 88, 21, 3, 77, 11, 64, 19]
        .into_iter()
        .enumerate()
    {
        index[i] = id;
    }
    let cases: [([i32; 12], [i32; 12], i32); 9] = [
        // All 12 cells equidistant: slots 11, 10, 9, 8 must win in that exact order.
        ([10; 12], [25; 12], 10),
        // All 12 cells at i32::MAX (must push out all 4 initial sentinels).
        ([0; 12], [i32::MAX; 12], 0),
        // All 12 cells at i32::MIN.
        ([0; 12], [i32::MIN; 12], 0),
        // Exact tie between slot 3 and slot 4 (4-lane boundary) and slot 7 and slot 8 (8-lane boundary).
        (
            [0; 12],
            [100, 100, 100, 16, 16, 100, 100, 16, 16, 100, 100, 100],
            0,
        ),
        // Tie at rank #1/#2/#3 while rank #0 is unique.
        ([0; 12], [50, 10, 50, 20, 20, 50, 20, 50, 20, 50, 20, 50], 0),
        // Vertical delta creates exact ties between distinct (y, horizontal) pairs.
        (
            [0, 3, 4, 5, 0, -3, -4, -5, 6, -6, 2, -2],
            [25, 16, 9, 0, 25, 16, 9, 0, 0, 0, 21, 21],
            0,
        ),
        // Exact fast-path max (0x07FF_FFFF) vs overflow threshold (0x0800_0000).
        (
            [0; 12],
            [
                0x07FF_FFFF,
                0x07FF_FFFE,
                0x07FF_FFFF,
                0x07FF_FFFD,
                0x07FF_FFFF,
                0x07FF_FFFE,
                0x07FF_FFFF,
                0x07FF_FFFD,
                0x07FF_FFFF,
                0x07FF_FFFE,
                0x07FF_FFFF,
                0x07FF_FFFD,
            ],
            0,
        ),
        (
            [0; 12],
            [10, 20, 30, 40, 50, 60, 70, 80, 90, 100, 110, 0x0800_0000],
            0,
        ),
        // Wrapping negative distance from large ay^2 overflow.
        (
            [0, 50_000, -50_000, 1, 2, 3, 4, 5, 6, 7, 8, 9],
            [100; 12],
            0,
        ),
    ];

    for isa in horizon_simd::Isa::supported_list() {
        aquifer.dispatch = horizon_simd::closest::ClosestDispatch::for_isa(isa);
        for (case_idx, &(ys, horizontal, y)) in cases.iter().enumerate() {
            aquifer.cells = Cells {
                index,
                x: [0; 12],
                y: ys,
                z: [0; 12],
                horizontal,
            };
            let want = vanilla_closest(&aquifer.cells, y);
            let got = aquifer.closest(y);
            assert_eq!(
                got, want,
                "ISA {isa:?} mismatch on tie/overflow case {case_idx}"
            );
        }
    }
}

//! Which chunks are still checked once a program has proven itself.

/// A number that looks random, but is the same for the same chunk in every world and on every computer.
fn mix(x: i32, z: i32) -> u64 {
    // SplitMix64.
    let packed = u64::from(x as u32) | u64::from(z as u32) << 32;
    let v = packed.wrapping_add(0x9e37_79b9_7f4a_7c15);
    let v = (v ^ v >> 30).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    let v = (v ^ v >> 27).wrapping_mul(0x94d0_49bb_1331_11eb);
    v ^ v >> 31
}
/// Whether chunk (`x`, `z`) is checked: one of every 16x16 square of chunks is, another one in each square.
/// The shaders work on squares, so the same place in all of them would leave a fault of the others unseen.
pub fn is_sampled(x: i32, z: i32) -> bool {
    let place = mix(x >> 4, z >> 4) % 256;
    place == ((x & 15) << 4 | z & 15) as u64
}
/// The one of the `count` chunks of a tile with its corner at (`x`, `z`) that is checked.
pub fn sampled_of(x: i32, z: i32, count: usize) -> usize {
    (mix(x, z) >> 32) as usize % count
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_chunk_of_every_square_is_checked_and_over_the_squares_every_place() {
        let mut places = [0; 256];
        for (sx, sz) in (-40..40).flat_map(|x| (-40..40).map(move |z| (x, z))) {
            let sampled: Vec<_> = (0..256)
                .filter(|i| is_sampled(sx * 16 + i / 16, sz * 16 + i % 16))
                .collect();
            assert_eq!(sampled.len(), 1, "square {sx} {sz}");
            places[sampled[0] as usize] += 1;
        }
        // 25 on average.
        assert!(places.iter().all(|n| (5..60).contains(n)), "{places:?}");
    }
    #[test]
    fn tiles_beside_each_other_are_checked_at_different_places() {
        let at: std::collections::HashSet<_> =
            (-8..8).map(|i| sampled_of(i * 16, -i * 16, 256)).collect();
        assert!(at.len() > 12, "{at:?}");
        assert!((-500..500).all(|i| sampled_of(i, 3 * i, 64) < 64));
    }
}

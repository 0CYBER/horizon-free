//! Skip samples only when their cells are already known to be present.
//! The exact walk still resolves every candidate near a cell face.
use super::{BOUND, DELTAS, Key, RAY_STEPS, UNIT, cell_index, cell_key};
use std::sync::{LazyLock, OnceLock};

const BINS: usize = 64;
const WIDTH: i64 = UNIT / BINS as i64;
const DECAY: f32 = 0.225_000_01;
const START: usize = 0x777;

// For samples 1..23 each low bit is a possible cell crossing. The high
// half also flags differences from the previous ray at the same distance.
// Even the weakest power-four ray reaches sample 12, so those first
// steps need no visit if the previous ray certainly saw the same cell.
// Combining three independent axes avoids a cubic lookup table.
fn crossings(axis: usize, offset: f64) -> &'static [u64] {
    static MASKS: [[OnceLock<Vec<u64>>; BINS]; 3] =
        [const { [const { OnceLock::new() }; BINS] }; 3];
    let bin = (((offset - 7.0) * BINS as f64) as usize).min(BINS - 1);
    MASKS[axis][bin].get_or_init(|| {
        let origin = 7 * UNIT + bin as i64 * WIDTH;
        let mut previous = [None; 24];
        RAY_STEPS
            .iter()
            .map(|step| {
                let delta = (step[axis] * UNIT as f64) as i64;
                let mut prior = Some(7);
                let mut mask = 0;
                for (n, other) in previous.iter_mut().enumerate().skip(1) {
                    let at = origin + delta * n as i64;
                    let low = (at - BOUND) / UNIT;
                    let high = (at + WIDTH + BOUND) / UNIT;
                    let cell = (low == high).then_some(low);
                    if cell.is_none() || cell != prior {
                        mask |= 1_u64 << n;
                    }
                    if n > 12 || cell.is_none() || cell != *other {
                        mask |= 1_u64 << (32 + n);
                    }
                    prior = cell;
                    *other = cell;
                }
                mask
            })
            .collect()
    })
}

// Minimum power still positive after n rounded subtractions. Both the
// input and the resulting sequence are monotone in positive f32 bits.
static THRESHOLDS: LazyLock<[f32; 25]> = LazyLock::new(|| {
    std::array::from_fn(|n| {
        let (mut lo, mut hi) = (0, 8.0f32.to_bits());
        while lo < hi {
            let mid = lo + (hi - lo) / 2;
            let mut p = f32::from_bits(mid);
            for _ in 0..n {
                p -= DECAY;
            }
            if p > 0.0 {
                hi = mid;
            } else {
                lo = mid + 1;
            }
        }
        f32::from_bits(lo)
    })
});

#[inline]
fn reach(power: f32, threshold: &[f32; 25]) -> usize {
    // The quotient only picks the nearest transition. At most 23 rounded
    // subtractions below 6 accumulate < 0.000006 power error, much less
    // than half the step (0.1125). The exact threshold decides either side.
    let n = (power * (1.0 / DECAY) + 0.5) as usize;
    debug_assert!((12..=23).contains(&n) && power >= threshold[n - 1] && power < threshold[n + 1]);
    n + usize::from(power >= threshold[n])
}

pub(super) fn collect<C>(
    ctx: &mut C,
    center: [f64; 3],
    lo: [i32; 3],
    draw: impl Fn(&mut C) -> f32,
    offset: [f64; 3],
    start: u64,
) -> Vec<Key> {
    let [x, y, z] = std::array::from_fn(|axis| crossings(axis, offset[axis]));
    let mut fresh = [1u8; 4096];
    // At most 4096 unique cells plus a scratch slot for a repeated visit.
    let mut order = [0u16; 4097];
    fresh[START] = 0;
    order[0] = START as u16;
    let mut count = 1;
    let threshold = &*THRESHOLDS;
    for (ray, ((&delta, &a), (&b, &c))) in DELTAS.iter().zip(x).zip(y.iter().zip(z)).enumerate() {
        let power = 4.0 * (0.7 + draw(ctx) * 0.6);
        let mask = a | b | c;
        let mut live =
            (mask as u32) & ((mask >> 32) as u32) & ((1u32 << reach(power, threshold)) - 1);
        while live != 0 {
            let n = live.trailing_zeros();
            live &= live - 1;
            let at = start.wrapping_add(delta.wrapping_mul(u64::from(n)));
            let i = cell_index(center, lo, ray, n, at);
            order[count] = i as u16;
            count += usize::from(fresh[i]);
            fresh[i] = 0;
        }
    }
    order[..count]
        .iter()
        .map(|&i| cell_key(lo, usize::from(i)))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn last_sample_follows_rounded_subtraction_at_every_boundary() {
        for change in 13..=23 {
            let edge = THRESHOLDS[change];
            for power in [edge.next_down(), edge, edge.next_up()] {
                let mut p = power;
                let mut count = 0;
                while p > 0.0 {
                    p -= DECAY;
                    count += 1;
                }
                assert_eq!(reach(power, &THRESHOLDS), count);
            }
        }
    }
}

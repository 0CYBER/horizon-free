//! Vanilla's two seeded random streams. No platform/default Rust RNG is used.
mod hash;
mod ordered;
mod owner;
mod positional;
mod worldgen;
pub use hash::{seed_from_hash, seed_from_hash_utf16};
pub use ordered::{LaneDone, OrderedDraws};
pub use owner::{EntityPositional, EntityRandom, LevelPositional, LevelRandom};
pub use positional::{
    LegacyPositionalRandom, PositionalRandom, XoroshiroPositionalRandom, java_string_hash,
    position_seed,
};
pub use worldgen::{WorldgenPositional, WorldgenRandom, WorldgenSource, slime_chunk_random};

/// Call sites of `LegacyRandom` draws, recorded while switched on (the
/// counterpart of the mob AI oracle's `TracingRandom`).
#[cfg(feature = "rng-trace")]
pub mod trace {
    use std::cell::{Cell, RefCell};
    thread_local! {
        static ON: Cell<bool> = const { Cell::new(false) };
        static LOG: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
    }
    pub fn set(on: bool) {
        ON.with(|c| c.set(on));
    }
    /// The draws recorded since the last call, as `bits=value: frames`.
    pub fn take() -> Vec<String> {
        LOG.with(|l| std::mem::take(&mut *l.borrow_mut()))
    }
    pub(super) fn record(bits: u32, value: i32) {
        if !ON.with(Cell::get) {
            return;
        }
        let text = std::backtrace::Backtrace::force_capture().to_string();
        let mut line = format!("{bits}={value:x}:");
        let mut name = "";
        let mut n = 0;
        for raw in text.lines() {
            let raw = raw.trim();
            match raw.strip_prefix("at ") {
                Some(at) if at.contains("horizon-client/src/") && n < 7 => {
                    let file = at.rsplit('/').next().unwrap_or(at);
                    let file = file.rsplit_once(':').map_or(file, |(f, _)| f);
                    let short = name.split('<').next().unwrap_or(name);
                    let short = short.rsplit("::").next().unwrap_or(short);
                    line.push_str(&format!(" {short}@{file}"));
                    n += 1;
                }
                Some(_) => {}
                None => name = raw.split_once(": ").map_or("", |(_, f)| f),
            }
        }
        LOG.with(|l| l.borrow_mut().push(line));
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InvalidBound;

impl std::fmt::Display for InvalidBound {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("bound must be positive")
    }
}

impl std::error::Error for InvalidBound {}

pub trait RandomSource: Sized {
    type Positional: PositionalRandom<Source = Self>;
    fn set_seed(&mut self, seed: i64);
    fn next_int(&mut self) -> i32;
    fn next_int_bound(&mut self, bound: i32) -> Result<i32, InvalidBound>;
    fn next_long(&mut self) -> i64;
    fn next_boolean(&mut self) -> bool;
    fn next_float(&mut self) -> f32;
    fn next_double(&mut self) -> f64;
    /// MarsagliaPolarGaussian over this source; the cached second value is
    /// part of the source state (reset by `set_seed` where vanilla resets it).
    fn next_gaussian(&mut self) -> f64;
    fn fork_positional(&mut self) -> Self::Positional;
    fn fork(&mut self) -> Self
    where
        Self: Sized;

    fn consume_count(&mut self, count: i32) {
        for _ in 0..count {
            self.next_int();
        }
    }
    fn next_int_between_inclusive(&mut self, min: i32, max: i32) -> Result<i32, InvalidBound> {
        self.next_int_bound(max.wrapping_sub(min).wrapping_add(1))
            .map(|v| v.wrapping_add(min))
    }
    fn next_int_between(&mut self, origin: i32, bound: i32) -> Result<i32, InvalidBound> {
        if origin >= bound {
            return Err(InvalidBound);
        }
        self.next_int_bound(bound.wrapping_sub(origin))
            .map(|v| v.wrapping_add(origin))
    }
    fn triangle(&mut self, mean: f64, deviation: f64) -> f64 {
        mean + deviation * (self.next_double() - self.next_double())
    }
    fn triangle_float(&mut self, mean: f32, deviation: f32) -> f32 {
        mean + deviation * (self.next_float() - self.next_float())
    }
}

#[derive(Debug)]
pub struct LegacyRandom {
    state: u64,
    gaussian: Option<f64>,
    /// A lane of an [`OrderedDraws`] stream: each item's first draw waits for its turn.
    gate: Option<Box<ordered::Gate>>,
}

/// A copy draws on its own, from the state it was copied at: it is never gated.
impl Clone for LegacyRandom {
    fn clone(&self) -> Self {
        Self {
            state: self.state,
            gaussian: self.gaussian,
            gate: None,
        }
    }
}

/// The whole generator: its 48-bit state and the cached second gaussian, so a copy draws on
/// exactly as the original would.
impl From<&LegacyRandom> for (u64, Option<f64>) {
    fn from(random: &LegacyRandom) -> Self {
        (random.state, random.gaussian)
    }
}
/// A generator from its state (masked to 48 bits) and cached gaussian.
impl From<(u64, Option<f64>)> for LegacyRandom {
    fn from((state, gaussian): (u64, Option<f64>)) -> Self {
        Self {
            state: state & Self::MASK,
            gaussian,
            gate: None,
        }
    }
}

impl LegacyRandom {
    const MULTIPLIER: u64 = 0x5_deec_e66d;
    const MASK: u64 = (1 << 48) - 1;

    pub fn new(seed: i64) -> Self {
        Self {
            state: (seed as u64 ^ Self::MULTIPLIER) & Self::MASK,
            gaussian: None,
            gate: None,
        }
    }

    /// Construct from an already-masked 48-bit state.
    pub const fn from_state(state: u64) -> Self {
        Self {
            state,
            gaussian: None,
            gate: None,
        }
    }

    /// The 48-bit generator state (differential tests compare it).
    pub fn state(&self) -> u64 {
        self.state
    }

    /// The cached second `nextGaussian` value, if one is pending.
    pub fn cached_gaussian(&self) -> Option<f64> {
        self.gaussian
    }

    /// Restore a dumped generator (state masked to 48 bits, plus the cached gaussian): the
    /// counterpart of [`state`](Self::state)/[`cached_gaussian`](Self::cached_gaussian), for
    /// replaying another engine's recorded stream (the RNG tape). A gated lane keeps its gate,
    /// whose first draw then takes the shared state over this one.
    pub fn restore(&mut self, state: u64, gaussian: Option<f64>) {
        self.state = state & Self::MASK;
        self.gaussian = gaussian;
    }

    /// A gated lane's first draw of an item waits for its turn and takes the shared state.
    #[inline]
    fn sync(&mut self) {
        if let Some(gate) = self.gate.as_deref_mut()
            && !gate.held()
        {
            (self.state, self.gaussian) = gate.take();
        }
    }

    /// Up to `max` calls of `next_int_bound(bound)`, ending after the first that returns 0:
    /// how many returned non-zero before it, or `None` when all `max` did. The same stream as
    /// those calls; only zero is told apart, so no quotient is formed. `bound` is not a power
    /// of two (those draw differently).
    // hidden: the random tick loop's shortcut, not part of the mod surface.
    #[doc(hidden)]
    #[inline]
    pub fn skip_nonzero_draws(&mut self, bound: u32, max: u64) -> Option<u64> {
        debug_assert!(!bound.is_power_of_two() && bound < 1 << 31);
        if max == 0 {
            return None;
        }
        self.sync();
        // Java redraws while `bits - value + bound - 1` overflows i32.
        let limit = (1u32 << 31) - bound;
        // Four steps at once from one state: none of them needs the one before. A draw
        // whose low bits are not those of a multiple of `bound`, too small to be redrawn,
        // is a miss with no remainder taken; `bits` is the state from bit 17 up.
        let low = u64::from((1u32 << bound.trailing_zeros()) - 1) << 17;
        let ceiling = (u64::from(limit) + 1) << 17;
        let mut draws = 0;
        while draws < max {
            #[cfg(not(feature = "rng-trace"))]
            if low != 0 && max - draws >= 4 {
                let next = self.four_states();
                if next
                    .iter()
                    .fold(true, |miss, &s| miss & (s & low != 0) & (s < ceiling))
                {
                    self.state = next[3];
                    draws += 4;
                    continue;
                }
            }
            let until = max.min(draws + 4);
            while draws < until {
                let bits = self.stepped(31) as u32;
                let value = bits % bound;
                if bits - value > limit {
                    continue;
                }
                if value == 0 {
                    return Some(draws);
                }
                draws += 1;
            }
        }
        None
    }

    /// The multiplier and addend of one to four steps of the generator taken at once.
    const JUMPS: [(u64, u64); 4] = {
        let mut jumps = [(Self::MULTIPLIER, 11u64); 4];
        let mut i = 1;
        while i < 4 {
            let (a, c) = jumps[i - 1];
            jumps[i] = (
                a.wrapping_mul(Self::MULTIPLIER),
                c.wrapping_mul(Self::MULTIPLIER).wrapping_add(11),
            );
            i += 1;
        }
        jumps
    };

    #[cfg(not(feature = "rng-trace"))]
    #[inline]
    fn four_states(&self) -> [u64; 4] {
        Self::JUMPS.map(|(a, c)| self.state.wrapping_mul(a).wrapping_add(c) & Self::MASK)
    }

    /// Consume the draws of `Util.shuffle` when nobody observes the permutation.
    /// A rejection must redraw at the same bound before it can decrease.
    #[doc(hidden)]
    pub fn skip_shuffle(&mut self, mut len: i32) {
        if len < 2 {
            return;
        }
        self.sync();
        while len > 1 {
            // A 31-bit draw up to 2^31 - len is accepted by all four
            // descending bounds. If any lies above it, do just one
            // ordinary draw, including its possible retries.
            #[cfg(not(feature = "rng-trace"))]
            if len >= 5 {
                let next = self.four_states();
                let limit = (1_u32 << 31) - len as u32;
                if next
                    .iter()
                    .fold(true, |ok, &s| ok & ((s >> 17) as u32 <= limit))
                {
                    self.state = next[3];
                    len -= 4;
                    continue;
                }
            }
            let _ = self.next_int_bound(len);
            len -= 1;
        }
    }

    fn bits(&mut self, count: u32) -> i32 {
        self.sync();
        self.stepped(count)
    }

    /// One LCG step on an already-synced generator: the top `count` bits of
    /// the new state. `next_int_bound` syncs once for the whole call, since a
    /// rejection redraw's sync would be a no-op (the gate is held, or absent).
    #[inline]
    fn stepped(&mut self, count: u32) -> i32 {
        self.state = self.state.wrapping_mul(Self::MULTIPLIER).wrapping_add(11) & Self::MASK;
        let value = (self.state >> (48 - count)) as i32;
        #[cfg(feature = "rng-trace")]
        trace::record(count, value);
        value
    }
}

impl RandomSource for LegacyRandom {
    type Positional = LegacyPositionalRandom;
    fn fork_positional(&mut self) -> Self::Positional {
        LegacyPositionalRandom::new(self.next_long())
    }
    fn set_seed(&mut self, seed: i64) {
        // LegacyRandomSource.setSeed resets the stream and its gaussian cache, not the lane.
        // Reseeding is an ordered mutation even when this item makes no draws afterwards.
        self.sync();
        self.state = (seed as u64 ^ Self::MULTIPLIER) & Self::MASK;
        self.gaussian = None;
    }

    fn next_int(&mut self) -> i32 {
        self.bits(32)
    }

    fn next_int_bound(&mut self, bound: i32) -> Result<i32, InvalidBound> {
        if bound <= 0 {
            return Err(InvalidBound);
        }
        self.sync();
        if bound & (bound - 1) == 0 {
            return Ok(((i64::from(bound) * i64::from(self.stepped(31))) >> 31) as i32);
        }
        // The quotient comes from a double reciprocal instead of a hardware
        // div, but the result must be Java's exactly: `bits % bound`, with
        // Java's rejection rule, so the stream (values and draws consumed)
        // is unchanged. Each rounding below is at most 2^-53 relative and
        // the exact quotient is below 2^31, so the truncated estimate is
        // within one of the true quotient; one exact integer correction
        // step restores it, hence the true remainder (see the unit test
        // that replays Java's algorithm over the same stream).
        let bound64 = i64::from(bound);
        let inv_bound = 1.0 / bound64 as f64;
        // Java accepts a draw while `bits - value + bound - 1` does not
        // overflow i32. That sum lies below 2^32, so as unsigned arithmetic
        // the accept test is `bits - value <= 2^31 - bound`.
        let limit = (1i64 << 31) - bound64;
        loop {
            let bits = i64::from(self.stepped(31));
            let quotient = (bits as f64 * inv_bound) as i64;
            let mut value = bits - quotient * bound64;
            if value >= bound64 {
                value -= bound64;
            } else if value < 0 {
                value += bound64;
            }
            if bits - value <= limit {
                return Ok(value as i32);
            }
        }
    }

    fn next_long(&mut self) -> i64 {
        let high = i64::from(self.bits(32)) << 32;
        // Java sign-extends the low int before addition; concatenation differs.
        high.wrapping_add(i64::from(self.bits(32)))
    }

    fn next_boolean(&mut self) -> bool {
        self.bits(1) != 0
    }
    fn next_float(&mut self) -> f32 {
        self.bits(24) as f32 * (1.0 / 16_777_216.0)
    }
    fn next_double(&mut self) -> f64 {
        let value = (i64::from(self.bits(26)) << 27) + i64::from(self.bits(27));
        value as f64 * (1.0 / 9_007_199_254_740_992.0)
    }
    fn next_gaussian(&mut self) -> f64 {
        self.sync();
        let mut cache = self.gaussian.take();
        let value = marsaglia_polar(&mut cache, || self.next_double());
        self.gaussian = cache;
        value
    }

    fn fork(&mut self) -> Self {
        Self::new(self.next_long())
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct XoroshiroRandom {
    lo: u64,
    hi: u64,
    gaussian: Option<f64>,
}

impl XoroshiroRandom {
    const GOLDEN_RATIO: u64 = 0x9e37_79b9_7f4a_7c15;
    const SILVER_RATIO: u64 = 0x6a09_e667_f3bc_c909;

    pub fn new(seed: i64) -> Self {
        let lo = seed as u64 ^ Self::SILVER_RATIO;
        Self::from_state(
            mix_stafford13(lo),
            mix_stafford13(lo.wrapping_add(Self::GOLDEN_RATIO)),
        )
    }

    /// The generator's two state words (`Xoroshiro128PlusPlus.CODEC`).
    pub fn state_words(&self) -> (u64, u64) {
        (self.lo, self.hi)
    }

    pub fn from_state(lo: u64, hi: u64) -> Self {
        if lo | hi == 0 {
            Self {
                lo: Self::GOLDEN_RATIO,
                hi: Self::SILVER_RATIO,
                gaussian: None,
            }
        } else {
            Self {
                lo,
                hi,
                gaussian: None,
            }
        }
    }
}

impl RandomSource for XoroshiroRandom {
    type Positional = XoroshiroPositionalRandom;
    fn fork_positional(&mut self) -> Self::Positional {
        let lo = self.next_long() as u64;
        let hi = self.next_long() as u64;
        XoroshiroPositionalRandom::new(lo, hi)
    }
    fn set_seed(&mut self, seed: i64) {
        *self = Self::new(seed);
    }
    fn next_int(&mut self) -> i32 {
        self.next_long() as i32
    }

    fn next_int_bound(&mut self, bound: i32) -> Result<i32, InvalidBound> {
        if bound <= 0 {
            return Err(InvalidBound);
        }
        let bound = bound as u32;
        let threshold = bound.wrapping_neg() % bound;
        loop {
            let product = u64::from(self.next_int() as u32) * u64::from(bound);
            if product as u32 >= threshold {
                return Ok((product >> 32) as i32);
            }
        }
    }

    fn next_long(&mut self) -> i64 {
        let lo = self.lo;
        let hi = self.hi ^ lo;
        let result = lo.wrapping_add(self.hi).rotate_left(17).wrapping_add(lo);
        self.lo = lo.rotate_left(49) ^ hi ^ (hi << 21);
        self.hi = hi.rotate_left(28);
        result as i64
    }

    fn next_boolean(&mut self) -> bool {
        self.next_long() & 1 != 0
    }
    fn next_float(&mut self) -> f32 {
        ((self.next_long() as u64) >> 40) as f32 * (1.0 / 16_777_216.0)
    }
    fn next_double(&mut self) -> f64 {
        ((self.next_long() as u64) >> 11) as f64 * (1.0 / 9_007_199_254_740_992.0)
    }
    fn next_gaussian(&mut self) -> f64 {
        let mut cache = self.gaussian.take();
        let value = marsaglia_polar(&mut cache, || self.next_double());
        self.gaussian = cache;
        value
    }
    fn fork(&mut self) -> Self {
        let lo = self.next_long() as u64;
        let hi = self.next_long() as u64;
        Self::from_state(lo, hi)
    }
}

/// MarsagliaPolarGaussian.nextGaussian with an external second-value cache.
pub fn marsaglia_polar(cache: &mut Option<f64>, mut next_double: impl FnMut() -> f64) -> f64 {
    if let Some(value) = cache.take() {
        return value;
    }
    loop {
        let x = 2.0 * next_double() - 1.0;
        let y = 2.0 * next_double() - 1.0;
        let radius = x * x + y * y;
        if radius >= 1.0 || radius == 0.0 {
            continue;
        }
        let multiplier = (-2.0 * crate::jmath::log(radius) / radius).sqrt();
        *cache = Some(y * multiplier);
        return x * multiplier;
    }
}

pub const fn mix_stafford13(mut value: u64) -> u64 {
    value = (value ^ (value >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    value = (value ^ (value >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    value ^ (value >> 31)
}

#[cfg(test)]
mod tests {
    #[test]
    fn skipped_draws_are_next_int_bound_draws() {
        use super::{LegacyRandom, RandomSource};
        // 3 * 2^28 redraws a quarter of the time.
        for bound in [3u32, 48, 3 << 28] {
            let mut skipping = LegacyRandom::new(i64::from(bound));
            let mut drawing = skipping.clone();
            for max in (0..200).chain([5000, 100_000]) {
                let skipped = skipping.skip_nonzero_draws(bound, max);
                let drawn = (0..max).find(|_| drawing.next_int_bound(bound as i32).unwrap() == 0);
                assert_eq!(skipped, drawn, "bound {bound}, max {max}");
                assert_eq!(skipping.state(), drawing.state());
            }
        }
    }

    use super::*;

    #[test]
    fn discarded_shuffle_preserves_draws_including_rejections() {
        // Seed 340 with 4096 entries rejects the first draw at bound 1310.
        for seed in [340, 0, -1, i64::MAX] {
            for len in (0..=17).chain([63, 64, 65, 1352, 4096]) {
                let mut drawing = LegacyRandom::new(seed);
                let mut skipping = drawing.clone();
                for bound in (2..=len).rev() {
                    drawing.next_int_bound(bound).unwrap();
                }
                skipping.skip_shuffle(len);
                assert_eq!(
                    skipping.state(),
                    drawing.state(),
                    "seed {seed}, length {len}"
                );
            }
        }
    }

    #[test]
    fn legacy_jdk_sequence_and_sign_extended_low_word() {
        let mut rng = LegacyRandom::new(0);
        assert_eq!(rng.next_int(), -1_155_484_576);
        assert_eq!(rng.next_int(), -723_955_400);
        assert_eq!(LegacyRandom::new(0).next_long(), -4_962_768_465_676_381_896);
    }

    fn invalid_bounds_do_not_consume_state<R: RandomSource + Clone>(mut rng: R) {
        let mut reference = rng.clone();
        for bound in [0, -1, i32::MIN] {
            assert_eq!(rng.next_int_bound(bound), Err(InvalidBound));
        }
        rng.consume_count(-1);
        assert_eq!(rng.next_long(), reference.next_long());
    }

    #[test]
    fn invalid_inputs_preserve_both_streams() {
        invalid_bounds_do_not_consume_state(LegacyRandom::new(0));
        invalid_bounds_do_not_consume_state(XoroshiroRandom::new(0));
    }

    #[test]
    fn legacy_next_int_bound_matches_java_rejection_stream() {
        // Oracle: Java's nextInt(bound) replayed over the same bits(31)
        // stream, drawn as `next_int() >>> 1` (one LCG step apiece, as in
        // Java), with Java's signed-overflow rejection rule verbatim.
        fn java_next_int_bound(rng: &mut LegacyRandom, bound: i32) -> i32 {
            let bits = (rng.next_int() as u32 >> 1) as i32;
            if bound & (bound - 1) == 0 {
                return ((i64::from(bound) * i64::from(bits)) >> 31) as i32;
            }
            let mut bits = bits;
            loop {
                let value = bits % bound;
                if bits.wrapping_sub(value).wrapping_add(bound - 1) >= 0 {
                    return value;
                }
                bits = (rng.next_int() as u32 >> 1) as i32;
            }
        }
        // (1 << 30) + 1 rejects about half its draws and 715_827_883 about a
        // third, so the rejection redraws (and the draws they consume) are
        // exercised, not just the common accept path.
        for seed in [0, 1, -1, 42, 0x5EED_2026, i64::MIN, i64::MAX] {
            for bound in [
                1,
                2,
                3,
                5,
                6,
                7,
                16,
                17,
                33,
                100,
                129,
                1000,
                1 << 30,
                (1 << 30) + 1,
                715_827_883,
                i32::MAX,
            ] {
                let mut actual = LegacyRandom::new(seed);
                let mut expected = LegacyRandom::new(seed);
                for draw in 0..64 {
                    assert_eq!(
                        actual.next_int_bound(bound).unwrap(),
                        java_next_int_bound(&mut expected, bound),
                        "seed {seed} bound {bound} draw {draw}",
                    );
                }
                assert_eq!(
                    actual.state(),
                    expected.state(),
                    "seed {seed} bound {bound}"
                );
                assert_eq!(actual.next_long(), expected.next_long());
            }
        }
    }

    #[test]
    fn legacy_reseed_resets_the_gaussian_cache_and_stream() {
        let mut rng = LegacyRandom::new(42);
        for seed in [i64::MIN, -1, 0, 42, i64::MAX] {
            // Leave a cached second gaussian before reseeding.
            rng.next_gaussian();
            rng.set_seed(seed);
            let mut fresh = LegacyRandom::new(seed);
            for _ in 0..3 {
                assert_eq!(
                    rng.next_gaussian().to_bits(),
                    fresh.next_gaussian().to_bits()
                );
                assert_eq!(rng.next_long(), fresh.next_long());
            }
        }
    }

    #[test]
    fn restore_replays_the_dumped_stream() {
        let mut source = LegacyRandom::new(4242);
        source.next_gaussian();
        source.next_long();
        let mut replayed = LegacyRandom::new(0);
        replayed.restore(source.state() | (7 << 48), source.cached_gaussian());
        assert_eq!(replayed.state(), source.state());
        for _ in 0..4 {
            assert_eq!(
                replayed.next_gaussian().to_bits(),
                source.next_gaussian().to_bits()
            );
            assert_eq!(replayed.next_long(), source.next_long());
        }
    }

    #[test]
    fn zero_state_fallback_and_reseed() {
        let mut a = XoroshiroRandom::from_state(0, 0);
        let mut b = XoroshiroRandom::from_state(
            XoroshiroRandom::GOLDEN_RATIO,
            XoroshiroRandom::SILVER_RATIO,
        );
        for _ in 0..100 {
            assert_eq!(a.next_long(), b.next_long());
        }
        a.set_seed(-1);
        assert_eq!(a.next_long(), XoroshiroRandom::new(-1).next_long());
    }

    #[test]
    fn next_gaussian_matches_vanilla_java_bits() {
        // Double.doubleToRawLongBits from vanilla 26.3 LegacyRandomSource and
        // XoroshiroRandomSource (first pair, second pair, and forked stream).
        let legacy_cases: &[(i64, [u64; 4], [u64; 3])] = &[
            (
                0,
                [
                    0x3fe9_ae59_d1d6_f861,
                    0xbfec_d977_2eb2_e0c8,
                    0x4000_a5b9_cca3_a4b8,
                    0x3fe8_70cf_6502_6a96,
                ],
                [
                    0x3fd8_69e6_3cbd_17c0,
                    0x3fef_f985_c795_ea37,
                    0xbff0_395c_c4af_c729,
                ],
            ),
            (
                42,
                [
                    0x3ff2_453e_8211_5d87,
                    0x3fed_6bca_3812_0848,
                    0xbfee_654e_b7a0_40c2,
                    0xbff1_b63b_7251_3280,
                ],
                [
                    0x3fb9_f1cf_5823_3c9e,
                    0xbffb_87df_a90f_6221,
                    0xbff8_0034_e6c0_adad,
                ],
            ),
            (
                -1,
                [
                    0x3ffc_90b7_b379_0a3a,
                    0xbfed_740e_27d7_f93c,
                    0x3fdf_2a03_38e4_5a13,
                    0x3fdd_3daa_8a17_80ed,
                ],
                [
                    0xbfea_fc2d_6c38_54f0,
                    0xbff7_843c_956d_8637,
                    0x3fe0_bccf_87ef_924a,
                ],
            ),
        ];
        for &(seed, expected, expected_fork) in legacy_cases {
            let mut rng = LegacyRandom::new(seed);
            let draws = [
                rng.next_gaussian().to_bits(),
                rng.next_gaussian().to_bits(),
                rng.next_gaussian().to_bits(),
                rng.next_gaussian().to_bits(),
            ];
            assert_eq!(draws, expected, "LegacyRandom({seed})");
            let mut forked = rng.fork();
            let fork_draws = [
                forked.next_gaussian().to_bits(),
                forked.next_gaussian().to_bits(),
                forked.next_gaussian().to_bits(),
            ];
            assert_eq!(fork_draws, expected_fork, "LegacyRandom({seed}).fork()");
        }

        let xoroshiro_cases: &[(i64, [u64; 4], [u64; 3])] = &[
            (
                0,
                [
                    0xbfdf_10e8_21b3_b757,
                    0x3fdb_c687_8972_70ba,
                    0xbfd5_034d_41ee_3932,
                    0xbfe0_2b01_6f6c_d997,
                ],
                [
                    0xbff0_bec1_7b36_ddb4,
                    0x3fd2_77e2_c2b9_8435,
                    0xbfd8_3133_8003_ed50,
                ],
            ),
            (
                42,
                [
                    0x3ff7_7d68_4b37_57f5,
                    0xbfe3_8681_9688_b030,
                    0x3fe3_2692_7277_ed25,
                    0xbff8_b209_1c41_d9ce,
                ],
                [
                    0x3ff3_ea1c_8d00_1a96,
                    0x3ff0_0497_eed6_d3c6,
                    0xc007_114a_38fe_6514,
                ],
            ),
            (
                -1,
                [
                    0x3fa4_ce48_9927_0884,
                    0x3fe3_ddca_bef9_4609,
                    0x3fd4_40a2_9f6f_5899,
                    0x3fe9_0e23_f3ce_43a6,
                ],
                [
                    0x4007_3879_a949_ae03,
                    0x3ff3_4618_a8e4_3866,
                    0xbfe7_970b_8ccd_8c43,
                ],
            ),
        ];
        for &(seed, expected, expected_fork) in xoroshiro_cases {
            let mut rng = XoroshiroRandom::new(seed);
            let draws = [
                rng.next_gaussian().to_bits(),
                rng.next_gaussian().to_bits(),
                rng.next_gaussian().to_bits(),
                rng.next_gaussian().to_bits(),
            ];
            assert_eq!(draws, expected, "XoroshiroRandom({seed})");
            let mut forked = rng.fork();
            let fork_draws = [
                forked.next_gaussian().to_bits(),
                forked.next_gaussian().to_bits(),
                forked.next_gaussian().to_bits(),
            ];
            assert_eq!(fork_draws, expected_fork, "XoroshiroRandom({seed}).fork()");
        }
    }
}

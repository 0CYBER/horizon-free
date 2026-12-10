//! The fixed random streams of the anticheat's fuzz tests (`lan::prediction::tests::fuzz`,
//! `lan::anticheat::tests::fuzz`, `lan::hub::blatant_moved_too_quickly_tests`): a failure names the
//! seed that reruns it.
//!
//! `cargo test` plays a short stream; `ANTICHEAT_FUZZ_STEPS=50000` plays the long one, and
//! `ANTICHEAT_FUZZ_SEEDS=1,2,3` plays other seeds than the built-in ones.

/// SplitMix64.
pub(crate) struct Rng(u64);

impl Rng {
    pub(crate) fn new(seed: u64) -> Self {
        Self(seed)
    }

    pub(crate) fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    pub(crate) fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }

    /// In `[0, 1)`.
    pub(crate) fn unit(&mut self) -> f64 {
        (self.next() >> 11) as f64 / (1u64 << 53) as f64
    }

    pub(crate) fn range(&mut self, lo: f64, hi: f64) -> f64 {
        lo + (hi - lo) * self.unit()
    }

    pub(crate) fn chance(&mut self, p: f64) -> bool {
        self.unit() < p
    }

    pub(crate) fn pick<T: Copy>(&mut self, items: &[T]) -> T {
        items[self.below(items.len() as u64) as usize]
    }
}

/// Whether the long stream was asked for.
pub(crate) fn extended() -> bool {
    std::env::var_os("ANTICHEAT_FUZZ_STEPS").is_some()
}

/// Steps a seed plays: `ANTICHEAT_FUZZ_STEPS`, else `default`, few enough to keep `cargo test`
/// fast.
pub(crate) fn steps(default: usize) -> usize {
    std::env::var("ANTICHEAT_FUZZ_STEPS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(default)
}

/// The seeds played: `ANTICHEAT_FUZZ_SEEDS` (comma-separated), else the first `default` built-in
/// ones.
pub(crate) fn seeds(default: usize) -> Vec<u64> {
    let given: Vec<u64> = std::env::var("ANTICHEAT_FUZZ_SEEDS")
        .ok()
        .map(|v| v.split(',').filter_map(|s| s.trim().parse().ok()).collect())
        .unwrap_or_default();
    if given.is_empty() {
        [1, 2, 3, 5, 8, 13, 0xC0_FFEE, 0x5EED_2026][..default.min(8)].to_vec()
    } else {
        given
    }
}

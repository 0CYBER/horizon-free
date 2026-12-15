use super::*;

/// The hook points. Each does nothing in Horizon.
impl Game<'_> {
    /// How many players must sleep to skip the night in level `dimension`
    /// (`SleepStatus.sleepersNeeded`). `needed` starts as vanilla's count.
    pub(in crate::game) fn native_sleepers_needed(
        &self,
        dimension: &str,
        percentage: i32,
        active: i64,
        needed: &mut i64,
    ) {
        self.fire_sleepers_needed(dimension, percentage, active, needed);
    }
}

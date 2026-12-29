use super::*;

impl Game<'_> {
    /// `Player.attack`'s critical decision, after any server-only listeners and
    /// before the sweep check. A predicting client discards the multiplier.
    pub(in crate::game) fn native_critical_hit_v2(
        &mut self,
        target_kind: &str,
        vanilla_critical: bool,
        critical: &mut bool,
        damage_multiplier: &mut f32,
    ) {
        self.fire_critical_hit_v2(target_kind, vanilla_critical, critical, damage_multiplier);
    }
}

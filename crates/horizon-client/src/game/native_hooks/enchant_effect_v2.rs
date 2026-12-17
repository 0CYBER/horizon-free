use super::*;

impl Game<'_> {
    /// A `minecraft:post_attack` effect of a mod's own kind on a landed melee
    /// hit: the enchantment's `slots` cover the main hand, the entry says
    /// `enchanted` attacker and `affected` victim, its `requirements` passed
    /// with the hit's damage type, and its `effect` names a `type` in a
    /// namespace outside `minecraft:`.
    ///
    /// Fires for every melee pairing: player hitting a mob (direct, spear stab,
    /// sweep), player hitting a player (direct, spear stab, sweep), armed mob
    /// hitting a mob, and armed mob hitting a player (melee and spear stab).
    /// Told the enchantment id, the kind, the `effect` payload as a borrowed
    /// `Tag`, the level, the `attacker` and `victim` (`EntityRef`, the victim
    /// may have just died) and the `weapon` stack the attacker hit with.
    ///
    /// Version 2 replaces `victim: u32` with `attacker: EntityRef`,
    /// `victim: EntityRef` and `weapon: &ItemStack`. Entries nested inside `minecraft:all_of` aren't told
    /// yet. An unclaimed kind does nothing.
    pub(in crate::game) fn native_enchant_effect_v2(
        &mut self,
        call: mod_api::__private::EnchantEffectV2Call<'_>,
    ) {
        self.fire_enchant_effect_v2(call);
    }
}

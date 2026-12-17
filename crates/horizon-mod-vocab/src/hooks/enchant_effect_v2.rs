//! The `enchant_effect_v2` hook: declarations the mod API generator reads (see `hooks/mod.rs`).

pub trait Hooks {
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
    #[hook(
        side = "server",
        contract = "listen",
        neoforge = "RegisterEvent",
        version = 2
    )]
    fn enchant_effect_v2(
        enchantment: &str,
        kind: &str,
        data: &Tag,
        level: u32,
        attacker: EntityRef,
        victim: EntityRef,
        weapon: &ItemStack,
    );
}

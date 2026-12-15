//! The `living_death_protection` hook: declarations the mod API generator reads (see `hooks/mod.rs`).

pub trait Hooks {
    /// A killing blow on entity `entity` of type `kind` from `source` (named as
    /// `native_living_incoming_damage` names it) is about to kill the entity after neither hand
    /// carried a `death_protection` item (`LivingEntity.checkTotemDeathProtection`).
    ///
    /// To save the entity with a protective item held outside the hands (such as a mod-managed
    /// accessory or worn slot), set `stack` to a copy of that item stack and leave `cancel`
    /// unset (`Flow::Continue`). The supplying hook owns consuming or updating its slot, because
    /// the engine does not own mod-managed slots. The entity survives at 1 health with the
    /// supplied stack's `death_protection` effects, and for a player the supplied stack is used
    /// as the protector copy for statistics, criteria, and the activation animation.
    ///
    /// Leave `stack` as `None` or set `cancel` (`Flow::Cancel`) to let the entity die (canceling
    /// also overrides a stack supplied by an earlier listener). A source that bypasses
    /// invulnerability never reaches this hook, and a hand-held `death_protection` item fires
    /// `living_use_totem` instead. `player_totem` still hears a server player's save after this.
    /// The level is the hit's: its blocks, random and own attachments.
    #[hook(
        side = "server",
        contract = "cancel",
        out = "cancel",
        host = "level",
        neoforge = "none (fallback beside LivingUseTotemEvent for non-hand death protection)",
        cancellable = true,
        target = "horizon_client::game::native_hooks::living_death_protection::HitLevel<'_>::native_living_death_protection"
    )]
    fn living_death_protection();
}

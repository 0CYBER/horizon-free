//! The `entity_tick_post` hook: declarations the mod API generator reads (see `hooks/mod.rs`).
// catalog-order: 0155

pub trait Hooks {
    /// The entity `entity` of type `kind` ticked in the server level `dimension` (NeoForge's
    /// `EntityTickEvent.Post`): for each entity `entity_tick_pre` let through, after it
    /// ticked, also one that died or was removed in its tick. Mobs, items, projectiles, players
    /// and unsimulated entities hear their Posts once the whole family has ticked unless a mod
    /// names their type with `entity_tick_each` / `entity_tick_each_entity`; minecarts, boats,
    /// primed TNT, falling blocks and general entities always hear theirs right after their own
    /// tick.
    /// To receive this hook, also implement `entity_tick_listened` and set `listened` to `true`.
    /// Server-side.
    #[hook(
        side = "server",
        contract = "listen",
        neoforge = "EntityTickEvent.Post",
        cancellable = false
    )]
    fn entity_tick_post();
}

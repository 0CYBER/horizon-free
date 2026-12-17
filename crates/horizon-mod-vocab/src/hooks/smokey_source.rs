//! The `smokey_source` hook: declarations the mod API generator reads (see `hooks/mod.rs`).

pub trait Hooks {
    /// `CampfireBlock.isLitCampfire(state)` inside `CampfireBlock.isSmokeyPos`: asked for each of
    /// the five blocks below a beehive or nest, before the collision-shape stop, while a player
    /// harvests the hive (honey bottle, shears) and for the loot place's smoke check. Set `smokey`
    /// to `Some(true)` to make `state` at `pos` smoke the hive above it like a lit campfire (a
    /// smoke-filled pipe, a mod's own campfire); `Some(false)` and `None` keep vanilla's answer,
    /// which a lit campfire already gives. Answer only for your own blocks. The readonly host
    /// reads the owning level. Server-side. Diverges from upstream: new hook (NeoForge has no
    /// counterpart; Java mods wrap `isLitCampfire` in a mixin).
    #[hook(
        side = "server",
        contract = "replace",
        out = "smokey",
        scope = "block",
        key = "state",
        host = "read",
        neoforge = "none (vanilla CampfireBlock.isSmokeyPos; Java mods mix into it)"
    )]
    fn smokey_source();
}

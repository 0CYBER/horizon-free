//! The `dragon_fight_tick` hook: declarations the mod API generator reads (see `hooks/mod.rs`).

pub trait Hooks {
    /// Before one tick of the End's dragon fight (`EnderDragonFight.tick`), which
    /// `ServerLevel.tick` runs before the level's entities. Set `canceled` to skip the fight
    /// tick: no player scan, no arena ticket, no state scan or respawn stage, no dragon found
    /// or made, and no crystal count. The dragon and crystals still tick as entities.
    /// Server-side.
    #[hook(
        side = "server",
        contract = "cancel",
        out = "canceled",
        neoforge = "none (NeoForge has no such event)",
        paper = "none (Paper has no such event)",
        cancellable = true
    )]
    fn dragon_fight_tick();
}

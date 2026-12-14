//! The `end_crystal_destroyed` hook: declarations the mod API generator reads (see `hooks/mod.rs`).

pub trait Hooks {
    /// An end crystal in the End was destroyed (`EnderDragonFight.onCrystalDestroyed`), fired
    /// after the fight reacted (recounting spike crystals, hurting a linked dragon, or aborting
    /// a respawn). `pos` is the crystal's world position and `respawn_crystal` is whether it
    /// was one of the portal crystals driving an active respawn. Crystals destroyed in other
    /// dimensions do not fire this hook. Server-side.
    #[hook(
        side = "server",
        contract = "listen",
        neoforge = "none (NeoForge has no such event)",
        paper = "none (Paper has no such event)"
    )]
    fn end_crystal_destroyed();
}

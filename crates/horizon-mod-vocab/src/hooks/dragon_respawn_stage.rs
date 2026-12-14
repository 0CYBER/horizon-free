//! The `dragon_respawn_stage` hook: declarations the mod API generator reads (see `hooks/mod.rs`).

pub trait Hooks {
    /// The End's dragon fight entered a respawn stage (`EnderDragonFight.setRespawnStage` and
    /// `respawnDragon`'s start). Heard once per stage of [`DragonRespawnStage`]: `Start` when
    /// the four portal crystals begin the respawn, and `End` once the new dragon flies. An
    /// aborted respawn reaches no stage. Server-side.
    #[hook(
        side = "server",
        contract = "listen",
        neoforge = "none (NeoForge has no such event)",
        paper = "none (Paper has no such event)"
    )]
    fn dragon_respawn_stage();
}

//! The `entity_footstep` hook: declarations the mod API generator reads (see `hooks/mod.rs`).

pub trait Hooks {
    /// Before the client plays a footstep sound for an entity (`Player.playStepSound` /
    /// `Entity.playStepSound`): set `cancelled` to drop the vanilla step, and play a replacement
    /// (or an extra layer, with `cancelled` left alone) with `ClientHost::play_local_sound`.
    ///
    /// `entity` and `kind` (`minecraft:player`) name the stepping entity; `pos` is the block
    /// it steps on (the block below, or the block above for an inside-sound block such as
    /// snow or a carpet) and `state` its state. `sound`, `volume` and `pitch` are what the
    /// game is about to play: the block sound type's step event, with its parts' answers
    /// (`sound_type`) and vanilla's step volume factor (0.15, or 0.05 muffled) already applied.
    /// `muffled` is true for the step taken in water (vanilla plays it quieter, under the
    /// swim sound), `sneaking` and `swimming` are the entity's pose. One call per sound the stride plays, at
    /// the stride vanilla takes it (`Entity.nextStep`), on the client that plays it. A stride that emits two sounds
    /// (such as the sound of the block above and the muffled floor sound) calls the hook once for each, and
    /// cancelling applies to that sound only. Today it
    /// covers the local player's own steps; other entities' steps are not asked yet.
    /// The amethyst chime and the swim and splash sounds are separate and not affected.
    /// Diverges from upstream: new hook (NeoForge has none; Java mods mix into
    /// `Entity.playStepSound`).
    #[hook(
        side = "client",
        contract = "cancel",
        out = "canceled",
        cancellable = true,
        neoforge = "none (vanilla Entity.playStepSound; PlayLevelSoundEvent.AtEntity sees the sound, not the stride or the block)"
    )]
    fn entity_footstep(
        entity: u32,
        kind: &str,
        pos: BlockPos,
        state: BlockStateId,
        sound: &str,
        volume: f32,
        pitch: f32,
        muffled: bool,
        sneaking: bool,
        swimming: bool,
        canceled: &mut bool,
    );
}

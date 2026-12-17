//! The `sound_type_v2` hook: declarations the mod API generator reads (see `hooks/mod.rs`).

pub trait Hooks {
    /// Choose a block's sound type using the read-only level of the side playing the sound
    /// (`IBlockExtension.getSoundType`). The position, state, optional entity and cause are
    /// the same as for `sound_type`. Edit `event.sound` after any loop-context listeners.
    /// For example, read the block beneath `event.pos` to choose a different step, fall,
    /// place, break or sniffer dig sound on stone. Implement just one method unless you
    /// want both callbacks. A non-finite or negative pitch or volume, or an invalid sound
    /// event id, discards the whole answer in favor of the state's own sound type.
    /// Named injections for `sound_type_v2` request `hook_version = 2`.
    #[hook(
        side = "both",
        contract = "listen",
        scope = "block",
        key = "state",
        host = "level",
        cancellable = false,
        version = 2,
        target = "horizon_client::game::native_hooks::sound_type::SoundView<'_>::native_sound_type_v2",
        neoforge = "IBlockExtension.getSoundType"
    )]
    fn sound_type_v2();
}

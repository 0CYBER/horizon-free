//! Client block break sound.
pub trait Hooks {
    /// Asked before a block's break sound, from level event 2001 and a client's predicted
    /// break (air is never asked, and the server thread never asks it). Return `Flow::Cancel`
    /// when the part handled the sound through `ClientHost` (or wants silence) and vanilla
    /// should stay silent. Otherwise vanilla plays the state's break sound at `(volume + 1) / 2`
    /// and `pitch * 0.8`. Destroy particles are unaffected.
    #[hook(
        side = "client",
        contract = "cancel",
        out = "cancel",
        scope = "block",
        key = "state",
        neoforge = "IClientBlockExtensions.playBreakSound"
    )]
    fn play_break_sound(state: BlockState, pos: BlockPos, cancel: &mut bool);
}

//! The `client_sign_submit` hook: declarations the mod API generator reads (see `hooks/mod.rs`).

pub trait Hooks {
    /// The sign editor is closing and its text is about to be submitted: sent to a remote
    /// server (`ServerboundSignUpdatePacket`), or kept on the sign of the window's own world.
    /// `pos` is the sign, `front` the side edited, `lines` its four lines as typed. Change
    /// `lines` to submit other text (formatting codes are stripped, a line is cut at 384
    /// UTF-16 units, missing lines are empty and extra ones dropped). Return `Flow::Cancel`
    /// to submit nothing: the sign shows the text it had when the editor opened. A remote server is then
    /// sent nothing, so it counts this player as the sign's editor until they move out of reach.
    /// The editor closes either way. Client-side.
    #[hook(
        side = "client",
        contract = "cancel",
        out = "cancel",
        neoforge = "none (vanilla AbstractSignEditScreen.removed; NeoForge has no sign-editing event)",
        cancellable = true
    )]
    fn client_sign_submit(pos: BlockPos, front: bool, lines: &mut Vec<String>, cancel: &mut bool);
}

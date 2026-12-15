//! The `resolve_player_skin` hook: declarations the mod API generator reads (see `hooks/mod.rs`).

pub trait Hooks {
    /// Choose the local player's drawn skin texture and model (`Wide` or `Slim`) for this frame
    /// (vanilla `PlayerInfo.getSkin`). Listeners share `selection`, which starts as
    /// `None` each frame; the final `Some(PlayerSkinOverride)` takes effect if `texture` names an
    /// existing 64x64 dynamic texture currently bound in the GUI atlas. A `None`, missing, freed,
    /// or wrongly sized texture leaves both the original skin texture and model intact. The
    /// chosen skin and model apply to the local player's third-person avatar and skin layers,
    /// first-person arms, and inventory and creative previews; the profile, cape, tab list,
    /// remote players, and server are unchanged. Asked once per world frame, only while a mod
    /// listens. Client-side.
    #[hook(
        side = "client",
        contract = "listen",
        cancellable = false,
        neoforge = "none (vanilla PlayerInfo.getSkin)"
    )]
    fn resolve_player_skin();
}

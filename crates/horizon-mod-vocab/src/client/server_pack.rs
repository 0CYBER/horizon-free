//! What a client mod does with a server's resource pack (`server_resource_pack_push`).

/// A client mod's choice for a resource pack a server pushes, instead of leaving it to the
/// game. It can only take less of a pack than the player would: it never accepts one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub enum ServerPackChoice {
    /// Don't take the pack: nothing is downloaded, and what is loaded stays. The server is
    /// told `declined`, as with the server list's "Server Resource Packs: Disabled". Left
    /// to the game for a pack the server requires, which that setting still asks the player
    /// about, and for a pack already taken (same id, URL and hash).
    Skip,
    /// Take the pack as the game would (the prompt, the download, the statuses), and load it
    /// without its shaders (`assets/*/shaders/` and `assets/*/post_effect/`).
    WithoutShaders,
}

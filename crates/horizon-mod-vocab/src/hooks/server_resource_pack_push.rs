//! The `server_resource_pack_push` hook: declarations the mod API generator reads (see `hooks/mod.rs`).

pub trait Hooks {
    /// A server pushes a resource pack to this client (`ClientboundResourcePackPushPacket`,
    /// in configuration or play; a world's integrated server too), before the game acts on it.
    /// `pack` is its id, `url` and `hash` what the server sent (`hash` may be empty),
    /// `required` whether the server requires it and `prompt` its message as plain text. A push
    /// whose URL the game refuses is not asked about. Return a
    /// [`ServerPackChoice`](crate::ServerPackChoice); `None` leaves the pack to the game and
    /// asks the next mod. No choice accepts a pack or answers the prompt. Client-side.
    #[hook(
        side = "client",
        contract = "replace",
        out = "choice",
        cancellable = false,
        neoforge = "none (vanilla handleResourcePackPush; NeoForge adds no event)"
    )]
    fn server_resource_pack_push();
}

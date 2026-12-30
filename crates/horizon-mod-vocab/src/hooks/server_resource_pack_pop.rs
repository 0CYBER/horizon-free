//! The `server_resource_pack_pop` hook: declarations the mod API generator reads (see `hooks/mod.rs`).

pub trait Hooks {
    /// A server asks this client to drop a resource pack (`ClientboundResourcePackPopPacket`):
    /// `pack`, or with `None` every pack it pushed. Return `Flow::Cancel` to keep it loaded. The game
    /// sends the server nothing for a pop, kept or not. A kept pack still goes when the
    /// client leaves the server, and a later push with its id replaces it. Client-side.
    #[hook(
        side = "client",
        contract = "cancel",
        out = "cancel",
        cancellable = true,
        neoforge = "none (vanilla handleResourcePackPop; NeoForge adds no event)"
    )]
    fn server_resource_pack_pop();
}

//! The `client_block_changed` hook: declarations the mod API generator reads (see `hooks/mod.rs`).

pub trait Hooks {
    /// A block at `pos` in a loaded column of the client's `dimension` changed
    /// from `old` to `new`. The read-only client host sees the applied write.
    /// If one block event writes a cell several times, each callback reads
    /// its own `new` at `pos` through `level.block_state`, in write order.
    /// `predicted` is true for a local prediction, false for a server update,
    /// a correction or a replayed block event. A held update is not heard until
    /// it changes the level. Equal states and whole chunk packets are not heard.
    #[notes = r##"## Client block changes

A client map can seed a column on `client_chunk_load`, update individual cells
on `client_block_changed` and discard the column on `client_chunk_unload`.
`ClientBlockChangedEvent` names the same `dimension` as the chunk hooks, a
block `pos` and the `old` and `new` block states. No block part is required.

The client reports local predictions immediately (`predicted: true`). A server
confirmation of the same state is silent; a correction reports the change from
the prediction when the client applies it (`predicted: false`). A section update
reports each changed block. Replacing a whole column is another chunk load,
not a series of block changes."##]
    #[hook(
        side = "client",
        contract = "listen",
        cancellable = false,
        neoforge = "none (NeoForge has no global client block state change event)"
    )]
    fn client_block_changed();
}

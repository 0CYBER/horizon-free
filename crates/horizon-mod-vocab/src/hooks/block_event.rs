//! A block handles a queued event on the server or its replay on a client.

pub trait Hooks {
    /// `BlockState.triggerEvent` at `pos` in `level`. On the server, the block
    /// still matches the one named by `LevelRef::block_event`, and its chunk is
    /// ticking. Return `Some(true)` to handle it and send it to nearby clients,
    /// or `Some(false)` to consume it without sending. The first answer wins.
    /// `None` passes to the next part, then to the block entity's
    /// `block_entity_event` and finally to the built-in behavior.
    ///
    /// The server sees both integers as queued. A client gets the low byte
    /// of each, from 0 through 255, and runs the event immediately on the
    /// block at that position. Either answer replaces local handling there
    /// and sends nothing back. Use the client side for animation or sound.
    #[hook(
        side = "both",
        contract = "replace",
        out = "handled",
        scope = "block",
        key = "state",
        neoforge = "none (vanilla BlockBehaviour.triggerEvent)"
    )]
    fn block_event(
        level: LevelRef,
        pos: [i32; 3],
        state: BlockState,
        a: i32,
        b: i32,
        handled: &mut Option<bool>,
    );
}

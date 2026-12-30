//! An event delegated to a block entity.

pub trait Hooks {
    /// `BlockEntity.triggerEvent` on a mod block entity. Attach the part to
    /// its type with `block_entity_part`. `entity` is the live handle at `pos`
    /// in `level`. The block gets first refusal through `BlockPart::block_event`.
    ///
    /// For example, a machine can handle a start event on the server with
    /// `Some(true)` and use `b` on each client to start an animation.
    /// `Some(false)` handles the event without broadcasting it. `None` leaves
    /// it to the next part, then the built-in behavior. The first answer
    /// wins. The client hears only the low byte of each parameter, as an
    /// unsigned number, and neither answer causes another broadcast.
    #[hook(
        side = "both",
        contract = "replace",
        out = "handled",
        scope = "block_entity",
        key = "id",
        neoforge = "none (vanilla BlockEntity.triggerEvent)"
    )]
    fn block_entity_event(
        id: BlockEntityTypeKey,
        entity: BlockEntityRef,
        level: LevelRef,
        pos: [i32; 3],
        state: BlockState,
        a: i32,
        b: i32,
        handled: &mut Option<bool>,
    );
}

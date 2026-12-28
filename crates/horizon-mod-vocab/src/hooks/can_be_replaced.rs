//! The `can_be_replaced` hook: declarations the mod API generator reads (see `hooks/mod.rs`).

pub trait Hooks {
    /// May what is being placed take the position this block stands in
    /// (`BlockBehaviour.canBeReplaced(BlockState, BlockPlaceContext)`)? `state` is the
    /// block's own state at `pos`, `block_entity` its block entity, if it has one, whose data
    /// `level.block_entity_data(entity)` reads, `context` the placement: while the clicked block is
    /// asked, `context.replace_clicked` is still provisionally true, and when it refused,
    /// the block beside it is asked with it false. `stack` is the stack being placed, with
    /// its components; `None` where nothing is held (a falling block that lands) or only a
    /// candidate state is asked for. `Some(true)` lets it be replaced, `Some(false)` refuses,
    /// and the block's own rule doesn't run; the first part returning `Some` wins, and `None`
    /// leaves the answer to that rule. For slabs that keep a material each, for example,
    /// `Some(false)` for a stack of another material puts the second slab beside the first
    /// instead of joining the two. A block that takes a second position (a bed, a door, a
    /// tall plant) asks for that one too. Asked on both sides, on authoritative servers and
    /// on remote clients during dry placement prediction, and more than once a click: answer
    /// from what the read-only level holds, without side effects.
    #[hook(
        side = "both",
        host = "read",
        contract = "replace",
        out = "replaceable",
        scope = "block",
        key = "state",
        target = "horizon_client::game::native_hooks::can_be_replaced::LevelView<'_>::native_can_be_replaced",
        neoforge = "none (vanilla BlockBehaviour.canBeReplaced; NeoForge adds no event or extension for it)"
    )]
    fn can_be_replaced(
        dimension: LevelDimension,
        pos: BlockPos,
        state: BlockState,
        block_entity: Option<BlockEntityRef>,
        context: &PlacementContext,
        stack: Option<&ItemStack>,
        replaceable: &mut Option<bool>,
    );
}

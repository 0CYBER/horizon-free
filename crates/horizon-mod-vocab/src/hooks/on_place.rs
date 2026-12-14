//! The `on_place` hook: declarations the mod API generator reads (see `hooks/mod.rs`).

pub trait Hooks {
    /// An authoritative server has just put the block `state` at `pos`, where `old` was
    /// (`BlockBehaviour.onPlace`, from `LevelChunk.setBlockState`): a block placed by a player,
    /// a command, a mod's `set_block` or a piston landing it (`moved`). A part does here what a
    /// Java block's `onPlace` override does: recompute from its neighbours, schedule its first
    /// tick, write blocks and update neighbours through the host. Set `handled` to skip the
    /// template's own `onPlace`, as an override that never calls `super`. A block the part
    /// changes without `handled` keeps its template's `onPlace` only while it is still the
    /// placed block. Not asked for a write with `UPDATE_SKIP_ON_PLACE`, nor on a client.
    #[hook(
        side = "server",
        contract = "cancel",
        out = "handled",
        scope = "block",
        key = "state",
        target = "horizon_client::game::native_hooks::on_place::GameLevel<'_>::native_on_place",
        neoforge = "none (vanilla BlockBehaviour.onPlace; NeoForge adds no event or extension for it)"
    )]
    fn on_place(
        dimension: LevelDimension,
        pos: BlockPos,
        state: BlockState,
        old: BlockState,
        moved: bool,
        handled: &mut bool,
    );
}

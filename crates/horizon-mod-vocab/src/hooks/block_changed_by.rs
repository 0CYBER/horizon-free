//! The `block_changed_by` hook: declarations the mod API generator reads (see `hooks/mod.rs`).

pub trait Hooks {
    /// A block changed on an authoritative server, with who or what changed it: what
    /// `block_changed` hears, plus a mod's `edit_blocks`, which `block_changed` doesn't.
    /// `old` was replaced by `new` at `pos`; `cause` names the player, entity, explosion, fire,
    /// fluid, piston, command or mod behind it (`Natural` for the world's own changes,
    /// `Unknown` when nothing could be told). `old_block_entity` is the saved data of the block
    /// entity the change removes or replaces (a chest's items, a sign's text), None when there was
    /// none or it stays. The world already holds `new`. A block log or a rollback mod's hook: the
    /// game works out the cause only while a mod listens, and a new listener is heard from the
    /// next server tick.
    #[hook(
        side = "server",
        contract = "listen",
        target = "horizon_client::game::native_hooks::block_changed_by::GameLevel<'_>::native_block_changed_by",
        neoforge = "none (NeoForge has BreakBlockEvent and EntityPlaceEvent for players and entities only)",
        paper = "none (Paper has one event per cause: BlockBreakEvent, BlockBurnEvent, BlockFromToEvent, BlockPistonExtendEvent, EntityChangeBlockEvent, EntityExplodeEvent...)"
    )]
    fn block_changed_by();
}

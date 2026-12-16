//! The `block_entity_tick_post` hook: declarations the mod API generator reads (see `hooks/mod.rs`).

pub trait Hooks {
    /// The server tick of an existing block entity has run
    /// (`Level.tickBlockEntities`), in vanilla's order among the others:
    /// `block` is the id of the block whose block entity ticked, `state` its
    /// block state and `entity` its handle, for reads and writes through the host
    /// (`block_entity_data`, `block_entity_replace_data`,
    /// `LevelRef::capability` for its `ITEMS`).
    /// It fires for every block entity the server's block entity loop ticks, the
    /// game's own types (a furnace, a hopper, a spawner) and mods' ticking block
    /// entities alike, once per tick and after that entity's own tick. A block
    /// entity that did not tick is not told: one asleep, outside a block-ticking
    /// chunk or outside the world border, removed before its turn, or skipped by
    /// a `[[native.loop]]` slot on `block_entities.tick`.
    /// For a block entity of a mod's own type, `block_entity_tick` runs on the
    /// payload during this same tick; this hook is the notice after it, with a
    /// handle. Attach a part to a block with `block_entity_part_on_block`
    /// (`minecraft:hopper`), or to a mod's block entity type, whose blocks are
    /// looked up.
    /// The handle names the block entity that ticked: one its tick removed or
    /// replaced reads as gone, and a write through it is refused as stale.
    /// Nothing is built when no part listens.
    #[hook(
        side = "server",
        contract = "listen",
        scope = "block_entity",
        key = "block",
        neoforge = "none (vanilla BlockEntityTicker; NeoForge adds no event or extension for it)"
    )]
    fn block_entity_tick_post();
}

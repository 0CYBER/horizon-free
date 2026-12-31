//! The `entity_size` hooks and helpers: declarations the mod API generator reads (see `hooks/mod.rs`).

pub trait Hooks {
    /// An entity's size was recalculated (NeoForge's `EntityEvent.Size`, vanilla's
    /// `Entity.refreshDimensions`): its pose changed to `pose`, it grew up, its
    /// `minecraft:scale` changed, or it is new. `size` (width, height and eye height, in
    /// blocks) starts as vanilla's new size and `old_size` is the size it had. Change `size`
    /// and the entity's box and eyes take it; later mods see earlier mods' edits. The answer
    /// holds while the entity keeps that pose and vanilla size; the next change asks again,
    /// starting from vanilla's. Changing the width or height leaves the eye height as it is:
    /// set it too. Zero-size answers are valid. An answer is ignored if any component is
    /// non-finite, negative or greater than 32 blocks. This bounds collision and pathfinding
    /// work while allowing sizes larger than naturally occurring vanilla entities. `host`
    /// reads the side that asks; the entity may be new, so read only what you need of it.
    ///
    /// Asked on the server for its mobs (before and after their ticks), for each LAN guest's
    /// player (once a tick), and before each tick for every other simulated entity family
    /// (dropped items, experience orbs, boats, minecarts, projectiles, armor stands, primed
    /// TNT, falling blocks, firework rockets, thrown tridents, paintings, item frames, and
    /// cushions), and on a client for its own player (after its tick) and for every tracked
    /// copy of another entity at vanilla's `Entity.refreshDimensions` moments (on construction
    /// before `entity_constructing`, on synced data updates that change pose or vanilla
    /// dimensions, and on client ticks when scale or lid/rearing animation changes
    /// dimensions). A client copy's box, aiming, hitbox outline, client collisions, and
    /// `entity_bounding_box` follow the answer. A mod that changes an entity's size another
    /// way calls `EntityRef::refresh_dimensions` to ask again at once, as vanilla's
    /// `Entity.refreshDimensions` does. Not cancellable.
    ///
    /// A mob is also asked during its own tick, before it is moved clear of blocks, when it grows
    /// up or a goat starts or ends a long jump. `host` is then the tick's view, as in
    /// `living_change_target`: it reads the mob directly, but reads that view does not carry
    /// (such as `entity_is_on_fire` and `entity_team`) answer `None`. After such a read,
    /// the answer is dropped and the mod is asked again after the tick.
    #[hook(
        side = "both",
        contract = "collect",
        out = "size",
        host = "read",
        neoforge = "EntityEvent.Size",
        cancellable = false,
        version = 3
    )]
    fn entity_size();
}

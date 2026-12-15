//! The `item_can_glide` hook: declarations the mod API generator reads (see `hooks/mod.rs`).

pub trait Hooks {
    /// `IItemExtension.canElytraFly`: may `stack`, worn by `entity` in the slot
    /// it is worn in, glide right now? `glide` arrives holding vanilla's answer
    /// (`LivingEntity.canGlideUsing`: the stack has `minecraft:glider`, the
    /// slot is the one its `equippable` names, and its next damage will not
    /// break it). Set `glide` either way: true lets a stack glide that vanilla
    /// refuses (an item that carries the wings itself and no `glider`
    /// component, or one whose wear the mod keeps elsewhere), false stops a
    /// stack vanilla allows. Only the `ItemPart`s attached to `stack`'s item
    /// hear it, so an item with none costs one table lookup and a game with no
    /// such part none at all. Asked where the game decides the glide holds:
    /// before each glide tick of a player, for every worn or held slot, and
    /// again for the glider `updateFallFlying` picks to wear on every 20th
    /// tick (a stack the parts refuse there is not a candidate, so the mod's
    /// own wear cadence is never the game's). `host` is read-only: read
    /// `entity` through it (its state, its saved data) to answer from the
    /// wearer's condition. Not asked for a mob's glide: the mob simulation
    /// ticks without the game's host, so a mob's gliders stay vanilla's. The
    /// client's own prediction of the player's glide stays vanilla too and is
    /// corrected by the server's answer.
    /// Diverges from upstream: new hook; NeoForge asks the worn item alone and
    /// hands it no vanilla answer.
    #[hook(
        side = "server",
        contract = "replace",
        out = "glide",
        scope = "item",
        key = "stack",
        host = "read",
        neoforge = "IItemExtension.canElytraFly"
    )]
    fn item_can_glide();
}

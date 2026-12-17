//! The `entity_tick_pre` hook: declarations the mod API generator reads (see `hooks/mod.rs`).
// catalog-order: 0154

pub trait Hooks {
    /// An entity of type `kind` (`minecraft:zombie`, `minecraft:item`, `minecraft:player`,
    /// `minecraft:arrow`, `minecraft:text_display`, `minecraft:tnt`,
    /// `minecraft:falling_block`, `minecraft:item_frame`, `minecraft:glow_item_frame`,
    /// `minecraft:painting`, `minecraft:trident`, `minecraft:armor_stand`) with ID `entity` is
    /// about to tick in the server level `dimension` (NeoForge's `EntityTickEvent.Pre`, posted
    /// around `Entity.commonTick` and `tick` in `ServerLevel.tickNonPassenger`). Set `canceled`
    /// and it
    /// does not tick this tick: a mob has no AI, physics or effects, an item no movement, ageing
    /// or merging, a minecart or boat no motion, an item frame or painting no survival check, a
    /// thrown trident no flight, pickup or despawn, an armor stand no gravity, physics or
    /// effects, a projectile no flight, a primed TNT or falling block does not tick, a player
    /// skips its `ServerPlayer.tick` parts (camera, menu
    /// `stillValid`, digging, advancements, attributes and warden spawn tracker;
    /// `player_tick_pre`/`player_tick_post` still run as `doTick`), and `entity_tick_post` is
    /// not told. Horizon ticks a family of entities together unless a mod names its type with
    /// `entity_tick_each` / `entity_tick_each_entity`, in which case Pre and Post fire right
    /// around each entity's own tick; minecarts, boats, item frames, glow item frames,
    /// paintings, thrown tridents, armor stands, primed TNT, falling blocks and general entities
    /// always hear theirs one by one. Told for the mobs, item entities, minecarts, boats, item
    /// frames, glow item frames, paintings, thrown tridents, armor stands, primed TNT, falling
    /// blocks, general entities, players, projectiles and unsimulated entities (displays,
    /// markers, interactions) that tick in an entity-ticking
    /// chunk, not a player's boat or cart (it ticks with the player). To receive this hook, also
    /// implement `entity_tick_listened` and set `listened` to `true`. Check `kind` and keep the
    /// callback cheap because it runs for each eligible entity. Server-side.
    #[hook(
        side = "server",
        contract = "cancel",
        out = "canceled",
        neoforge = "EntityTickEvent.Pre",
        cancellable = true
    )]
    fn entity_tick_pre();
}

//! Host method declarations; access defaults and game forwarders are generated.
use crate::*;
/// The host's methods both sides share of the `entities` area, implemented by the game and reached through [`Host`].
#[horizon_mod_api_macros::host_area]
pub trait EntitiesHost {
    /// Side: both.
    /// The entity `id` (the id events carry) as a handle for the `entity_*`
    /// methods: None with no world open, or for no such entity in the level
    /// in place or among the server's players. On a client (API
    /// @API:client_entity_refs@), any entity the server shows this window,
    /// this window's own player included. API 373.
    #[access(WorldOnly)]
    fn entity(&self, id: u32) -> Option<EntityRef>;
    /// Side: both.
    /// Where the entity `entity` names is now, as its Part state (`EntityPartState`) checks it:
    /// resident in the level this host is in, out of its lists for its own tick, resident in
    /// another level, or gone (removed or its removal pending, unloaded, moved under a new
    /// id, or a handle of another world open). On a client, in place for an entity the
    /// client has in the level it shows.
    #[access(WorldOnly)]
    fn entity_residency(&self, entity: EntityRef) -> EntityResidency;
    /// Side: both.
    /// The level `dimension` (`minecraft:the_nether`) as a handle: on a client,
    /// the level it shows, whatever the server calls it, and each level the
    /// server opened for viewing (`horizon:levels`) while that view is open. A
    /// viewed level's handle answers its block reads from its own world:
    /// `block_state`, `block`, `block_property`, `clip`, `collision_boxes`,
    /// `has_collisions`, and the fluid reads built on `block_state`
    /// (`fluid_shape`, `fluid_height`, `fluid_height_for_camera`,
    /// `fluid_can_be_replaced_with`). Its `no_collision` read with no source
    /// also checks that view's collidable entities. Its other reads, its entity
    /// reads and every write refuse it. It answers None while the server has the level
    /// closed; a close and a later open within the same client level make the
    /// old handle read again. A login, a reconfiguration or a respawn into
    /// another level replaces the client level: the old handle stays stale and
    /// the mod asks `host.level` again. None with no world open, or for a
    /// dimension the server hasn't loaded. API 373.
    #[access(WorldOnly)]
    fn level(&self, dimension: &str) -> Option<LevelRef>;
    /// Side: server.
    /// Whether the entity is still in the world and not removed (`Entity.isValid`): a mob queued for
    /// removal, a frame or painting broken, and a stale handle are not valid. Only the handle's
    /// entity is asked about; the answer changes nothing.
    #[access(WorldOnly)]
    fn entity_is_valid(&self, entity: EntityRef) -> bool;
    /// Side: both.
    /// Whether `id` names an entity type in the game's registry (`EntityType.byString` finds it),
    /// such as `minecraft:zombie` or a mod's type. The check is literal: `id` is compared as
    /// written, with its namespace (a bare `zombie` is not in the registry). A general
    /// type a mod declared answers true from the time the mods' declarations are installed. Any
    /// other answer comes from the loaded entity-type registry, which loads with the first world,
    /// so it is false while no world has loaded it. Use it to validate a configured id before a
    /// mod acts on it, for example whitelist or blacklist entries, which the game drops when
    /// unknown.
    #[access(Metadata)]
    fn entity_type_exists(&self, id: &str) -> bool;
    /// Side: both.
    /// Whether the entities of type `id` are `Enemy`s (`instanceof Enemy`), which a type's
    /// class decides, not its category: the monsters, the slimes and magma cubes, the ghast,
    /// phantom, shulker, hoglin and the ender dragon; not the zombie horse, camel husk or zombie
    /// nautilus, though they are in the monster category. Golems and conduits pick their targets
    /// by it, and spawn-control mods their hostile mobs. `id` is compared as written, as
    /// `entity_type_exists` does; false for every other type and an unknown id.
    #[access(WorldOnly)]
    fn entity_type_is_enemy(&self, id: &str) -> bool;
    /// Side: both.
    /// Whether the entities of type `id` are `Animal`s (`instanceof Animal`): the mobs whose
    /// class extends vanilla's `Animal`, the hoglin and the zombie horse included, the fish,
    /// squids, dolphins, villagers and golems not. Spawn-control mods count passive mobs by it
    /// (an `Animal` that is no `Enemy`). `id` is compared as written; false for every other type
    /// and an unknown id.
    #[access(WorldOnly)]
    fn entity_type_is_animal(&self, id: &str) -> bool;
}
/// The server host's methods of the `entities` area, implemented by the game and reached through [`ServerHost`].
#[horizon_mod_api_macros::host_area]
pub trait EntitiesServerHost {
    /// Side: server.
    /// Finds a loaded entity by UUID in the server level in place for this
    /// hook. Returns `None` for unloaded entities, entities in another level,
    /// and dragon parts. It also returns `None` for entities held out of
    /// lookup, taken from their resident storage, unavailable under a scoped
    /// item loan, queued for removal, or vehicles undergoing destruction.
    /// The lookup leaves entity and level state alone.
    #[access(WorldOnly)]
    fn entity_by_uuid(&self, uuid: EntityUuid) -> Option<EntityRef>;
    /// Side: server.
    /// Spawns an entity of `kind` (`minecraft:item_display`) at `pos` in the
    /// level in place, `dimension`, from `nbt` (its compound, as `/summon
    /// <kind> <pos> <nbt>` takes it; passengers included): its id. None on a
    /// client's copy of the world, for another dimension, a position outside
    /// `/summon`'s bounds, a chunk that isn't loaded, a kind Horizon can't
    /// load, or one a mod kept out (`entity_join_level`). Inside a transaction its join waits for
    /// the root commit, so a mod keeping it out is not known at the call: the id is returned and
    /// names nothing from the commit on.
    #[access(WorldOnly)]
    fn summon(&mut self, dimension: &str, kind: &str, pos: [f64; 3], nbt: Compound) -> Option<u32>;
    /// Side: server.
    /// Writes the experience orb `id`'s `value` (the points a pickup gives), `count`
    /// (orbs merged into it, each worth `value`) and `age` (ticks lived; an orb
    /// despawns at 6000); a `None` is left as it is. Signed values are preserved,
    /// including zero and negative values.
    /// False, and nothing written, for an orb not in the server level `dimension`,
    /// a `count` of 0 or above `i32::MAX`, a `value` outside -32768..=32767 (a save
    /// keeps `Value` as a short and `Count` as an int, so a write it accepts reloads
    /// unchanged), and on a client of a server. In `experience_orb_merge`, a write to
    /// `into` is the merged orb.
    #[access(WorldOnly)]
    fn set_experience_orb(
        &mut self,
        dimension: &str,
        id: u32,
        value: Option<i32>,
        count: Option<u32>,
        age: Option<u32>,
    ) -> bool;
    /// Side: server.
    /// The experience orbs of the server level `dimension` whose box meets
    /// the box `min`..`max`, in the level's order: what a mod reads before it
    /// cancels an orb in `entity_join_level`, to give its points with
    /// `PlayerRef::give_experience_points`. Empty for a level not in place, on a
    /// client of a server and for a bound that is not finite (NaN or infinite); a
    /// minimum above its maximum is the same box with the two swapped (`AABB`).
    #[access(WorldOnly)]
    fn experience_orbs(&self, dimension: &str, min: [f64; 3], max: [f64; 3]) -> Vec<ExperienceOrb>;
    /// Side: server.
    /// Throws a falling block of `state` from `pos` (its bottom centre) at
    /// `velocity` (blocks a tick) in the level in place, `dimension`: it
    /// falls, lands and places itself as sand does, or drops as an item
    /// where it can't. The block at `pos` is left as it is: take it away first
    /// with `native_set_block` to make a block fall out of the world. False,
    /// with nothing thrown, on a client's copy of the world, for another
    /// dimension, an air or unknown state, a chunk that isn't loaded, a value
    /// that isn't finite, or with 1024 falling blocks in the level already.
    /// Each axis of `velocity` is cut to 3.9.
    #[access(WorldOnly)]
    fn spawn_falling_block(
        &mut self,
        dimension: &str,
        state: BlockState,
        pos: [f64; 3],
        velocity: [f64; 3],
        falling: Falling,
    ) -> bool;
}
/// The handles' reads of the `entities` area, implemented by the game and reached through [`Backend`].
// hidden: a handle's backend, reached through `Backend`; mods call the handle, never this trait
#[doc(hidden)]
#[horizon_mod_api_macros::host_area]
pub trait EntitiesBackend {
    /// Side: server.
    /// The entity's tags (`Entity.getTags`), as `/tag <entity> list` shows
    /// them. API 386.
    #[access(WorldOnly)]
    fn entity_tags(&self, entity: EntityRef) -> Option<Vec<String>>;
    /// Side: both.
    /// The entity's name as plain text (`Entity.getName`): its custom name,
    /// a player's name, else its type's name. On a client (API
    /// @API:client_entity_refs@), from the custom name the server synced
    /// (`Entity.DATA_CUSTOM_NAME`) and a player's profile name. API
    /// 386.
    #[access(WorldOnly)]
    fn entity_name(&self, entity: EntityRef) -> Option<String>;
    /// Side: both.
    /// The entity's custom display name as stored (`Entity.getCustomName`),
    /// keeping style and click/hover events, or `None` when the entity has
    /// none (`Entity.hasCustomName` is `custom_name(..)?.is_some()`), is a
    /// player, or the handle is stale. Unlike `entity_name`, this never falls
    /// back to a player's or entity type's name. On a client, reads the
    /// server-synced `Entity.DATA_CUSTOM_NAME` for a mob, armor stand, or
    /// display (`text_display`, `item_display`, `block_display`). Refuses
    /// text deeper than 512 component nodes. Inside a mob goal's
    /// snapshot-only view, another mob seen only from the tick's snapshot
    /// reads `None` even when named, so `custom_name(..)?.is_some()` does
    /// not establish `hasCustomName` there; the ticking mob and live mobs
    /// read normally.
    #[access(WorldOnly)]
    fn entity_custom_name(&self, entity: EntityRef) -> Result<Option<Text>, TextFormError>;
    /// Side: server.
    /// Whether the entity's name shows over it at any distance
    /// (`Entity.isCustomNameVisible`); false for the kinds that keep no name.
    #[access(WorldOnly)]
    fn entity_custom_name_visible(&self, entity: EntityRef) -> Option<bool>;
    /// Side: server.
    /// The category of the entity's type (`EntityType.getCategory`): a mob's
    /// from its type, a mod's general entity's as its type declared it
    /// (`GeneralEntityCategory`), `Monster` for the dragon, `Misc` for every other kind.
    #[access(WorldOnly)]
    fn entity_classification(&self, entity: EntityRef) -> Option<MobCategory>;
    /// Side: both.
    /// The category of the entity type `kind` (`minecraft:zombie`) with no entity
    /// (`EntityType.getCategory` of the type): a mob type's from its data, `Monster`
    /// for `minecraft:ender_dragon`. None for a kind that is no mob type, such as
    /// `minecraft:item` (`entity_classification` answers those for an entity), and for
    /// a kind Horizon does not load. Purge and spawn-limit commands read it by type.
    #[access(PublishedResources)]
    fn entity_type_classification(&self, kind: &str) -> Option<MobCategory>;
    /// Side: server.
    /// Whether the entity is in its level: from when `entity_join_level` let
    /// it in (false while that hook runs for it and before) until it
    /// leaves or a mod removes it. Players, and the kinds that hook doesn't
    /// tell (evoker fangs, area effect clouds, ominous item spawners, and
    /// unsimulated kinds outside displays, markers and interactions), are in
    /// it while the handle names them.
    /// False for a stale handle or on a client.
    #[access(WorldOnly)]
    fn entity_added_to_level(&self, entity: EntityRef) -> bool;
    /// Side: server.
    /// The online players currently tracking this entity (in its level or via a viewed level),
    /// in the order the server keeps its players. Does not include the entity itself when it is
    /// a player. None on a client, for a stale handle, or for an invalid/removed entity.
    #[access(WorldOnly)]
    fn entity_trackers(&self, entity: EntityRef) -> Option<Vec<PlayerRef>>;
    /// Side: both.
    /// The entity's position (`Entity.position`): its feet, the middle of
    /// its box for a painting or an item frame. A client display reports the
    /// current interpolation tick's position.
    #[access(WorldOnly)]
    fn entity_position(&self, entity: EntityRef) -> Option<[f64; 3]>;
    /// Side: both.
    /// The entity's position at the start of the current tick (`Entity.xo`,
    /// `yo`, `zo`). For stationary kinds that never move on their own, equals
    /// the current position; on a client, tracked entities without a local
    /// body answer the same position as `position`.
    #[access(WorldOnly)]
    fn entity_previous_position(&self, entity: EntityRef) -> Option<[f64; 3]>;
    /// Side: server.
    /// The block the entity's position is in (`Entity.blockPosition`). API
    /// 373.
    #[access(WorldOnly)]
    fn entity_block_position(&self, entity: EntityRef) -> Option<[i32; 3]>;
    /// Side: both.
    /// The entity's yaw and pitch in degrees (`Entity.getYRot`, `getXRot`); 0
    /// for the kinds that don't turn. API 373.
    #[access(WorldOnly)]
    fn entity_rotation(&self, entity: EntityRef) -> Option<[f32; 2]>;
    /// Side: both.
    /// The entity's yaw and pitch in degrees at the start of the current tick
    /// (`Entity.yRotO`, `xRotO`, in `rotation`'s order). `None` for a stale
    /// handle or a kind that does not store a previous rotation.
    #[access(WorldOnly)]
    fn entity_previous_rotation(&self, entity: EntityRef) -> Option<[f32; 2]>;
    /// Side: both.
    /// Whether the entity is alive (`Entity.isAlive` / `LivingEntity.isAlive`):
    /// not removed, and for living entities with health above zero. `None` for
    /// a stale handle or an entity whose body the client does not keep.
    #[access(WorldOnly)]
    fn entity_is_alive(&self, entity: EntityRef) -> Option<bool>;
    /// Side: both.
    /// The entity's resolved type key (`Entity.getType`). Compare keys directly;
    /// request `key.id(host)` explicitly when its canonical name is needed.
    /// On the client, reads the local player or a tracked entity's type. API 373.
    #[access(WorldOnly)]
    fn entity_kind(&self, entity: EntityRef) -> Option<EntityTypeKey>;
    /// Side: both.
    /// The entity's UUID as far as it is known: a player's profile, the one a
    /// saved entity has, or the one a writable host gave it (`entity_uuid`
    /// gives one to an entity that has none). None for a mob that has none
    /// yet, and for a stale handle. Reads without a writable host, as a goal
    /// does. Inside a goal a mob answers from the game's UUID table by
    /// entity id, the ticking mob and the snapshot's mobs alike; players and
    /// non-mob entities still in the game read through the game host. API 410.
    #[access(WorldOnly)]
    fn entity_known_uuid(&self, entity: EntityRef) -> Option<u128>;
    /// Side: server.
    /// The level the entity is in (`Entity.level`): on a client, the
    /// client's level. API 373.
    #[access(WorldOnly)]
    fn entity_level(&self, entity: EntityRef) -> Option<LevelRef>;
    /// Side: server.
    /// `Entity.isPermanentlyInvulnerable`: the `Invulnerable` flag, which
    /// only damage that bypasses invulnerability (the void, `/kill`) or a
    /// creative player gets past. Mobs keep it on themselves (saved with
    /// them), players on their body (not saved: Horizon's player save
    /// keeps no such field), the other kinds in the saved `Invulnerable`
    /// tag of their entity data — the tag the item damage path
    /// already refuses by.
    #[access(WorldOnly)]
    fn entity_permanently_invulnerable(&self, entity: EntityRef) -> Option<bool>;
    /// Side: both.
    /// `Entity.invulnerableTime`: the entity-level invulnerability
    /// window, its own field on a mob and a player — never the living damage
    /// cooldown — and the saved `invulnerable_time` tag for the other kinds.
    /// Counted down by the base tick; `isTemporarilyInvulnerable` is it above
    /// zero. On a client, reads the local player or a tracked mob; None for a
    /// stale, untracked, or unsupported handle.
    #[access(WorldOnly)]
    fn entity_invulnerable_time(&self, entity: EntityRef) -> Option<i32>;
    /// Side: both.
    /// `LivingEntity.hurtTime`: ticks left of the red hurt flash (10 after
    /// a hit), counted down by the base tick. Mobs, players, the ender
    /// dragon and armor stands keep one; on a client, reads the local
    /// player or a tracked entity Horizon simulates. None for a stale,
    /// untracked, or unsupported handle.
    #[access(WorldOnly)]
    fn entity_hurt_time(&self, entity: EntityRef) -> Option<i32>;
    /// Side: both.
    /// `LivingEntity.damageCooldownTime`: 20 after a hit, counting down;
    /// while it is above 10 a hit does only what it deals beyond the last
    /// one. Mobs and players; on a client, reads the local player or a tracked
    /// mob, and returns None for a stale, untracked, or unsupported handle.
    #[access(WorldOnly)]
    fn entity_damage_cooldown_time(&self, entity: EntityRef) -> Option<i32>;
    /// Side: server.
    /// `Entity.isInvulnerableTo` for a source of `damage_type`: the entity's own
    /// decision, the guard every mob damage hook runs after — dead or
    /// removed, fire immunity, or the `Invulnerable` flag nothing but
    /// `#bypasses_invulnerability` gets past. None for a stale handle or a
    /// kind with no such decision (the player's paths answer their refusals
    /// at hurt time).
    #[access(WorldOnly)]
    fn entity_invulnerable_to_damage(&self, entity: EntityRef, damage_type: &str) -> Option<bool>;
    /// Side: server.
    /// Whether `source`'s damage may hit `entity` through their teams
    /// (`Player.canHarmPlayer`, `Team.allowFriendlyFire`,
    /// `DamageSource.doTeamsAllowDamage`): allies without friendly fire
    /// cannot. Entities without a team always can. None for a stale handle.
    ///
    #[access(WorldOnly)]
    fn entity_entities_team_damage_allowed(
        &self,
        entity: EntityRef,
        source: EntityRef,
    ) -> Option<bool>;
    /// Side: server.
    /// `Entity.isInvulnerableToPiercingWeapon` (`isInvulnerable`): the
    /// `Invulnerable` flag; the temporary window `Entity.invulnerableTime`
    /// opens is not represented, so no hit answers through it. None
    /// for a stale handle or a kind without the flag.
    #[access(WorldOnly)]
    fn entity_invulnerable_to_piercing_weapon(&self, entity: EntityRef) -> Option<bool>;

    /// Side: both.
    /// The entity's velocity in blocks a tick (`Entity.getDeltaMovement`). A
    /// player's is the move its client last reported (`getKnownMovement`); an
    /// entity Horizon doesn't simulate (a display, a painting) has none, so
    /// zero. On a client, another entity's is the motion the server last
    /// sent it (`Entity.lerpMotion`). API 379.
    #[access(WorldOnly)]
    fn entity_velocity(&self, entity: EntityRef) -> Option<[f64; 3]>;
    /// Side: server.
    /// Whether the entity stands on a block (`Entity.onGround`).
    /// Whether the entity stands on a block (`Entity.onGround`). API
    /// 379.
    #[access(WorldOnly)]
    fn entity_on_ground(&self, entity: EntityRef) -> Option<bool>;
    /// Side: both.
    /// How far the creeper `entity` has swollen toward its blast (`Creeper.getSwelling`),
    /// `partial` of the way from its last tick to this one: 0 while calm, 1 two ticks before
    /// the end of its fuse, and a little over 1 in those two ticks, as in vanilla. None for a
    /// stale handle or any other entity. API @API:creeper_swelling@.
    #[access(WorldOnly)]
    fn entity_creeper_swelling(&self, entity: EntityRef, partial: f32) -> Option<f32>;
    /// Side: server.
    /// Whether the living entity collided horizontally on its last move
    /// (`Entity.horizontalCollision`): a mob's last move, or a server player's
    /// last accepted movement report (`ServerboundMovePlayerPacket` flags) or
    /// server displacement. `None` on a client, for a stale handle, or for
    /// non-living entities and kinds without move collision tracking.
    #[access(WorldOnly)]
    fn entity_horizontal_collision(&self, entity: EntityRef) -> Option<bool>;
    /// Side: server.
    /// Whether the living entity collided vertically on its last move
    /// (`Entity.verticalCollision`): a mob's last move, or a server player's
    /// last accepted movement (updated when moving vertically or spectating,
    /// preserved across horizontal-only moves as in vanilla). `None` on a
    /// client, for a stale handle, or for non-living entities and kinds
    /// without move collision tracking.
    #[access(WorldOnly)]
    fn entity_vertical_collision(&self, entity: EntityRef) -> Option<bool>;
    /// Side: server.
    /// Whether the living entity collided vertically from above a surface on
    /// its last move (`Entity.verticalCollisionBelow`): true when vertical
    /// collision occurred while moving downward. A mob answers from its last
    /// move, and a server player from its last accepted movement (updated when
    /// moving vertically or spectating, preserved across horizontal-only
    /// moves as in vanilla). `None` on a client, for a stale handle, or for
    /// non-living entities and kinds without move collision tracking.
    #[access(WorldOnly)]
    fn entity_vertical_collision_below(&self, entity: EntityRef) -> Option<bool>;
    /// Side: server.
    /// How many blocks the living entity has fallen (`Entity.fallDistance`):
    /// pairs with `entity_set_fall_distance` and `entity_reset_fall_distance`
    /// for mobs and server players (including guests). `None` on a client, for
    /// a stale handle, or for other entity kinds.
    #[access(WorldOnly)]
    fn entity_fall_distance(&self, entity: EntityRef) -> Option<f64>;
    /// Side: both.
    /// The entity's box (`Entity.getBoundingBox`): its lowest and highest
    /// corner. A display has coincident corners at its position; its width and
    /// height are used for render culling. None for the kinds whose box Horizon
    /// doesn't keep (markers, End crystals, the dragon); a dragon part's is its
    /// own. On a client, reads its own copy of a tracked entity, or the local
    /// player's predicted box.
    #[access(WorldOnly)]
    fn entity_bounding_box(&self, entity: EntityRef) -> Option<[[f64; 3]; 2]>;
    /// Side: both.
    /// The height of the entity's eyes above its feet (`Entity.getEyeHeight`).
    /// On a client, the local player's predicted dimensions or a tracked entity's own copy.
    #[access(WorldOnly)]
    fn entity_eye_height(&self, entity: EntityRef) -> Option<f64>;
    /// Side: both.
    /// Where the entity's eyes are (`Entity.getEyePosition`). On a client, the local player's
    /// predicted position and dimensions or a tracked entity's own copy.
    #[access(WorldOnly)]
    fn entity_eye_position(&self, entity: EntityRef) -> Option<[f64; 3]>;
    /// Side: both.
    /// Where one of the entity's named points is (`Entity.getAttachments`), relative to its
    /// position and turned with its yaw: add
    /// [`position`](crate::EntityRef::position) for a place in the world. The points follow the
    /// type, pose, age and scale. `index` picks the seat of a type with several, a happy ghast's
    /// four; every other point is at 0. `None` past the last point, for a stale handle and for a
    /// player another region of the server ticks.
    ///
    /// These are the size's own points. What a type adds as it seats a rider, a rearing
    /// horse's slide or a camel's two places, isn't in them. On a client, reads its own copy of a
    /// tracked entity, or the local player's predicted body.
    #[access(WorldOnly)]
    fn entity_attachment_point(
        &self,
        entity: EntityRef,
        attachment: EntityAttachment,
        index: u32,
    ) -> Option<[f64; 3]>;
    /// Side: server.
    /// The unit vector the entity looks along (`Entity.getViewVector`, from
    /// its pitch and yaw). API 379.
    #[access(WorldOnly)]
    fn entity_view_vector(&self, entity: EntityRef) -> Option<[f64; 3]>;
    /// Side: both.
    /// The unit vector that points up out of the entity's head
    /// (`Entity.getUpVector`): its view vector turned a quarter of a turn
    /// toward the zenith, so a level look gives straight up and a look down
    /// leans it forward. From the entity's pitch and yaw.
    #[access(WorldOnly)]
    fn entity_up_vector(&self, entity: EntityRef) -> Option<[f64; 3]>;
    /// Side: server.
    /// The block the entity stands on (`Entity.getOnPos`): the supporting block
    /// of an entity on the ground (`Entity.mainSupportingBlockPos`, the solid
    /// block under its box nearest its position), else the block just under
    /// its feet. A dragon part, which never stands, has the block under its
    /// feet. None for a stale handle.
    #[access(WorldOnly)]
    fn entity_on_block(&self, entity: EntityRef) -> Option<[i32; 3]>;
    /// Side: server.
    /// Pick block outlines from the entity's eyes without clipping fluids.
    #[access(WorldOnly)]
    fn entity_pick(&self, entity: EntityRef, distance: f64) -> Option<ClipHit>;
    /// Side: server.
    /// A ray from the entity's eyes along its view vector, `distance` blocks
    /// long, against block outlines with the entity's collision context and
    /// optional fluids (`Entity.pick(distance, 1.0F, includeFluids)`): what it
    /// looks at. Living entities use head yaw (`LivingEntity.getViewYRot(1.0F)`);
    /// non-living entities use entity yaw. Negative finite distances cast along
    /// `-view_vector`. When `include_fluids` is true, clips with
    /// `ClipFluid::Any`, else `ClipFluid::None`. A miss is the hit with `miss`
    /// set. Entities are not clipped: that is `LevelRef::ray_trace_entities`.
    /// None for a stale handle, a non-finite `distance`, and where
    /// `LevelRef::clip` is None.
    #[access(WorldOnly)]
    fn entity_pick_with_fluids(
        &self,
        entity: EntityRef,
        distance: f64,
        include_fluids: bool,
    ) -> Option<ClipHit>;
    /// Side: both.
    /// Whether the entity is made of parts that are entities of their own
    /// (`Entity.isMultipartEntity`): the ender dragon. Its parts are not the
    /// mod API's behaviour Parts. A part is not itself multipart. None for a
    /// stale handle.
    #[access(WorldOnly)]
    fn entity_is_multipart(&self, entity: EntityRef) -> Option<bool>;
    /// Side: both.
    /// The entities a multipart entity is made of (`Entity.getParts`), in
    /// `getSubEntities` order: for the dragon its head, neck, body, three
    /// tail segments and two wings. Each is a handle of the part's own entity
    /// id, the eight after the dragon's, with the dragon's type, its own
    /// position, rotation, velocity and box, and no living state; the
    /// handle stops resolving with the dragon. Empty for an entity that is not
    /// multipart, None for a stale handle.
    #[access(WorldOnly)]
    fn entity_parts(&self, entity: EntityRef) -> Option<Vec<EntityRef>>;
    /// Side: both.
    /// The item stack middle-clicking the entity produces (`Entity.getPickResult`):
    /// a mob's spawn egg, a boat's, minecart's or cushion's item, an item frame's
    /// framed item (or the frame itself with its data when empty), a painting, an
    /// armor stand, an end crystal, a leash knot's lead, or an ender dragon part's
    /// parent dragon stack. None for players, kinds without a pick result
    /// (projectiles, dropped items, primed TNT, falling blocks, etc.), or a stale
    /// handle.
    #[access(WorldOnly)]
    fn entity_pick_result(&self, entity: EntityRef) -> Option<ItemStack>;
    /// Side: server.
    /// The square of the distance from the entity's feet to `pos`
    /// (`Entity.distanceToSqr`). API 379.
    #[access(WorldOnly)]
    fn entity_distance_to_sqr(&self, entity: EntityRef, pos: [f64; 3]) -> Option<f64>;
    /// Side: server.
    /// The yaw of the entity's head (`Entity.getYHeadRot`): a mob's or a
    /// player's own, zero for the kinds without a head.
    #[access(WorldOnly)]
    fn entity_head_yaw(&self, entity: EntityRef) -> Option<f32>;
    /// Side: server.
    /// The yaw of a living entity's stored body (`LivingEntity.yBodyRot`), which
    /// its model turns with and its head turns against; `entity_head_yaw` reads the
    /// head. Returns `Some` for mobs, server players, armor stands, and the ender
    /// dragon; `None` for non-living entities or a stale handle.
    #[access(WorldOnly)]
    fn entity_body_yaw(&self, entity: EntityRef) -> Option<f32>;
    /// Side: server.
    /// The horizontal direction the entity faces (`Entity.getDirection`):
    /// `north`, `south`, `east` or `west`.
    #[access(WorldOnly)]
    fn entity_direction(&self, entity: EntityRef) -> Option<&'static str>;
    /// Side: both.
    /// The entity's width and height (`Entity.getBbWidth`, `getBbHeight`):
    /// its box's, so a baby's or a scaled entity's own. They are a difference of
    /// the box's corners, so far from the origin even `as f32` can differ from
    /// the dimension the box was built from.
    #[access(WorldOnly)]
    fn entity_dimensions(&self, entity: EntityRef) -> Option<[f64; 2]>;
    /// Side: server.
    /// `Entity.noPhysics`: a player's is whether it spectates (`Player.tick`
    /// sets it from `isSpectator`); a mob's is false (a vex sets it only for
    /// the length of its own tick); an arrow's or a trident's is its
    /// `AbstractArrow.noPhysics`, set once a loyal trident turns back. The
    /// ender dragon, an area-effect cloud, an ominous item spawner and a
    /// shulker bullet set it in their constructors and never clear it.
    #[access(WorldOnly)]
    fn entity_no_physics(&self, entity: EntityRef) -> Option<bool>;
    /// Side: both.
    /// What the entity rides (`Entity.getVehicle`): `None` when it rides
    /// nothing, its actual vehicle is retained off-level and has no resident handle,
    /// or the supplied handle is stale. On a client, reads the applied
    /// `SetPassengers` relationships (or the local player's ride), returning `None`
    /// when the vehicle is not tracked in the current client level.
    #[access(WorldOnly)]
    fn entity_vehicle(&self, entity: EntityRef) -> Option<EntityRef>;
    /// Side: both.
    /// Whether the entity rides another (`Entity.isPassenger`), including a retained
    /// off-level vehicle on the server that cannot be returned by `vehicle`. On a
    /// client, reads the applied `SetPassengers` relationships for entities in the
    /// current client level. Stale or untracked handles return `None`.
    #[access(WorldOnly)]
    fn entity_is_passenger(&self, entity: EntityRef) -> Option<bool>;
    /// Side: both.
    /// The lowest vehicle under the entity (`Entity.getRootVehicle`): the
    /// entity itself when it rides nothing. On the server, traverses retained off-level
    /// intermediaries, returning `None` if the actual root has no resident handle. On
    /// a client, walks applied `SetPassengers` parent links in the current client level,
    /// ignoring stale links. Returns `None` for a stale or untracked handle, or when
    /// the relationship contains a cycle. Never substitutes a descendant.
    #[access(WorldOnly)]
    fn entity_root_vehicle(&self, entity: EntityRef) -> Option<EntityRef>;
    /// Side: both.
    /// The entities riding this one (`Entity.getPassengers`): on the server, in
    /// `addPassenger`'s order (each behind those aboard, except that a player goes
    /// first when the first is no player; retained off-level passengers are omitted
    /// and dying passengers stay aboard until removed). On a client, returns applied
    /// passenger handles in packet order for entities tracked in the current client
    /// level, ignoring stale links. `None` for a stale or untracked handle.
    #[access(WorldOnly)]
    fn entity_passengers(&self, entity: EntityRef) -> Option<Vec<EntityRef>>;
    /// Side: both.
    /// Whether anything rides the entity (`Entity.isVehicle`): on the server,
    /// includes retained off-level passengers omitted from `passengers` (dying is not
    /// removal). On a client, whether any tracked entity in the current client level
    /// currently rides it from applied `SetPassengers` packets. `None` for a stale or
    /// untracked handle.
    #[access(WorldOnly)]
    fn entity_is_vehicle(&self, entity: EntityRef) -> Option<bool>;
    /// Side: server.
    /// Every entity riding this one, at any depth (`Entity.getIndirectPassengers`): each
    /// passenger in boarding order, followed by those riding it. Traverses retained
    /// off-level intermediaries, omitting only their handles from the result; resident
    /// descendants below them are still returned.
    #[access(WorldOnly)]
    fn entity_indirect_passengers(&self, entity: EntityRef) -> Option<Vec<EntityRef>>;
    /// Side: server.
    /// The first passenger, when it steers the entity (`Entity.getControllingPassenger`): a
    /// player in a boat, a player on a mount that is ready for one, or a mob on a mob with AI
    /// unless `#non_controlling_rider` names it. `None` when nothing steers it, or for a stale
    /// handle. The actual first passenger is chosen before filtering by residency:
    /// an off-level first passenger returns `None`, never a later resident substitute.
    #[access(WorldOnly)]
    fn entity_controlling_passenger(&self, entity: EntityRef) -> Option<LivingRef>;
    /// Side: server.
    /// Whether both entities share a root vehicle (`Entity.isPassengerOfSameVehicle`): true for
    /// an entity and itself, false for two distinct entities riding nothing. Compares
    /// actual object roots even when they are retained off-level and have no handle.
    /// `None` for stale handles or a cycle with no root.
    #[access(WorldOnly)]
    fn entity_is_passenger_of_same_vehicle(
        &self,
        entity: EntityRef,
        other: EntityRef,
    ) -> Option<bool>;
    /// Side: server.
    /// Where getting off this vehicle puts `passenger` as it stands now, riding it or not. This
    /// is the game's own placement, from the code `stop_riding` runs, so it can differ from
    /// `Entity.getDismountLocationForPassenger`. A player leaves a boat ahead of them or on top
    /// of it, a cart beside or on top of it, a strider by vanilla's search, a happy ghast on
    /// top, and any other mob beside or on top of it. A mob leaves a boat as a player does, a
    /// cart by vanilla's search, a horse, camel or llama at its side or feet, and any other mob
    /// on top: vanilla's searches for `Animal` and the strider do not reach mobs, and those
    /// for horses, `Animal` and the cart don't reach players. Nothing rides anything else, so
    /// there it is the top of the box. Reads only: no `mob_ride` or dismount veto is asked and
    /// the passenger's pose stays. `None` for a stale handle, a passenger other than a player
    /// or a mob, a player with no motion state, or a vehicle whose box Horizon does not keep.
    #[access(WorldOnly)]
    fn entity_dismount_location(
        &self,
        vehicle: EntityRef,
        passenger: LivingRef,
    ) -> Option<[f64; 3]>;
    /// Side: server.
    /// The live holder of a mob's or boat's lead (`Leashable.getLeashHolder`), or `Unleashed`
    /// when no lead exists. `None` means an entity that takes no lead, or that the entity,
    /// holder or saved holder is unavailable, stale or in a parked level. Does not load a level.
    #[access(WorldOnly)]
    fn entity_leash_holder(&self, entity: EntityRef) -> Option<LeashHolder>;
    /// Side: server.
    /// `Entity.getSoundSource`: the group an entity's sounds play under.
    /// Players are `Players`; `Monster`s, the dragon, hoglins, ghasts,
    /// phantoms, shulkers, slimes and a killer bunny are `Hostile`; dropped
    /// items and experience orbs `Ambient`; every other entity `Neutral`.
    #[access(WorldOnly)]
    fn entity_sound_source(&self, entity: EntityRef) -> Option<SoundSource>;
    /// Side: server.
    /// `Entity.isSpectator`: true for a player in spectator mode, false for
    /// every other entity.
    #[access(WorldOnly)]
    fn entity_spectator(&self, entity: EntityRef) -> Option<bool>;
    /// Side: both.
    /// `isSecondaryUseActive`: the local client's live semantic sneak state (not the
    /// physical key binding or last tick's crouching pose); the server's shift-key flag.
    /// False for non-player entities, None for a stale or unreachable handle.
    #[access(WorldOnly)]
    fn entity_is_shift_key_down(&self, entity: EntityRef) -> Option<bool>;
    /// Side: both.
    /// Whether the entity crouches (`Entity.isCrouching`: the crouching
    /// pose). A fox answers from its own flag and keeps its pose.
    /// On a client, the local player's own (`LocalPlayer`'s); None for any other entity there.
    #[access(WorldOnly)]
    fn entity_is_crouching(&self, entity: EntityRef) -> Option<bool>;
    /// Side: both.
    /// Whether the entity sits, by its own vanilla test: `Panda.isSitting`
    /// (`DATA_ID_FLAGS`), `Camel.isCamelSitting` (camel and camel husk),
    /// `Fox.isSitting` (`DATA_FLAGS_ID`), and `TamableAnimal.isInSittingPose`
    /// (wolf, cat, parrot, nautilus, zombie nautilus). Mod entities answer by
    /// their template's test. On a client, answers from the flags the server
    /// synced. `None` for any other kind (players included) and for a stale
    /// handle.
    #[access(WorldOnly)]
    fn entity_is_sitting(&self, entity: EntityRef) -> Option<bool>;
    /// Side: both.
    /// Whether the entity sprints (`Entity.isSprinting`): a player, or a
    /// cat or ocelot dashing after its target (their shared sprinting flag);
    /// false for the other kinds.
    /// On a client, the local player's own (`LocalPlayer`'s); None for any other entity there.
    #[access(WorldOnly)]
    fn entity_is_sprinting(&self, entity: EntityRef) -> Option<bool>;
    /// Side: both.
    /// The fluids the entity touched at its last fluid update, each with how deep its box is in
    /// it (NeoForge's `IEntityExtension.getFluidTypeHeight`), highest first; empty in no fluid.
    /// The one read behind `isInFluidType` in all its forms (any fluid, one type, a predicate
    /// over this list) and `getMaxHeightFluidType` (the first entry). Fluids are named
    /// `minecraft:water` and `minecraft:lava`, the ones the entity update tracks. Players and
    /// mobs; None for other kinds and stale handles. On a client, reads its own copy: predicted
    /// for the local player, the last client fluid update for entities the server showed it.
    #[access(WorldOnly)]
    fn entity_fluid_heights(&self, entity: EntityRef) -> Option<Vec<(String, f64)>>;
    /// Side: both.
    /// The fluid at the entity's eyes from its last fluid update (NeoForge's
    /// `IEntityExtension.getFirstEyeInFluidType`; `isEyeInFluidType` compares it):
    /// `Some(None)` in air. Players and mobs; None for other kinds and stale handles. On a
    /// client, reads its own copy as `entity_fluid_heights` does.
    #[access(WorldOnly)]
    fn entity_eye_fluid(&self, entity: EntityRef) -> Option<Option<String>>;
    /// Side: both.
    /// Whether the entity touched water at its last fluid update
    /// (`Entity.isInWater`): players and mobs.
    /// On a client, the local player's own (`LocalPlayer`'s); None for any other entity there.
    #[access(WorldOnly)]
    fn entity_is_in_water(&self, entity: EntityRef) -> Option<bool>;
    /// Side: both.
    /// Whether the entity's eyes are submerged in water (`Entity.isUnderWater`:
    /// `isEyeInFluid(WATER) && isInWater()`): players and mobs. On a client, reads its own
    /// cached fluid update as `entity_eye_fluid` does. None for other kinds and stale handles.
    #[access(WorldOnly)]
    fn entity_is_under_water(&self, entity: EntityRef) -> Option<bool>;
    /// Side: both.
    /// Whether the entity is on fire (`Entity.isOnFire`): not fire-immune, not
    /// overridden false (`WitherSkull`, `ShulkerBullet`), and either burning
    /// (`fire_ticks > 0`) or carrying the client shared on-fire flag. A
    /// charged blaze is on fire too, though it is fire-immune. Every
    /// entity kind answers on a server; on a client, the local player's own
    /// fire state, and None for any other entity there. None for stale handles.
    #[access(WorldOnly)]
    fn entity_is_on_fire(&self, entity: EntityRef) -> Option<bool>;
    /// Side: both.
    /// Whether the entity is in lava (`Entity.isInLava`): players and mobs.
    /// On a client, the local player's own (`LocalPlayer`'s); None for any other entity there.
    #[access(WorldOnly)]
    fn entity_is_in_lava(&self, entity: EntityRef) -> Option<bool>;
    /// Side: server.
    /// Whether the entity's type never burns (`EntityType.fireImmune`):
    /// answers for every entity kind.
    #[access(WorldOnly)]
    fn entity_fire_immune(&self, entity: EntityRef) -> Option<bool>;
    /// Side: server.
    /// The ticks the entity burns for (`Entity.getRemainingFireTicks`):
    /// answers for every entity kind.
    #[access(WorldOnly)]
    fn entity_fire_ticks(&self, entity: EntityRef) -> Option<i32>;
    /// Side: server.
    /// `Entity.getPortalCooldown`: a player's own portal state, the falling
    /// block's, a pearl's End gateway state, or the level's for the other
    /// kinds its portal walk carries (zero when it keeps no state for one).
    #[access(WorldOnly)]
    fn entity_portal_cooldown(&self, entity: EntityRef) -> Option<i32>;
    /// Side: both.
    /// The entity's air (`Entity.getAirSupply`): players and mobs.
    /// On a client, the local player's synced air, or None for any other entity.
    #[access(WorldOnly)]
    fn entity_air_supply(&self, entity: EntityRef) -> Option<i32>;
    /// Side: both.
    /// The most air the entity holds (`Entity.getMaxAirSupply`): 300, a
    /// dolphin's 4800, an axolotl's 6000.
    /// On a client, the local player's maximum, or None for any other entity.
    #[access(WorldOnly)]
    fn entity_max_air_supply(&self, entity: EntityRef) -> Option<i32>;
    /// Side: server.
    /// Whether the entity makes no sounds (`Entity.isSilent`, its `Silent` tag).
    #[access(WorldOnly)]
    fn entity_is_silent(&self, entity: EntityRef) -> Option<bool>;
    /// Side: server.
    /// Whether other mobs' target selection may pick the mob (Horizon's own switch, set with
    /// `set_targetable`; a mob is targetable until a mod says otherwise). None for anything
    /// but a mob.
    #[access(WorldOnly)]
    fn entity_targetable(&self, entity: EntityRef) -> Option<bool>;
    /// Side: server.
    /// Whether a mod left a player's lead allowed on the mob (`set_leashable`; true until a mod
    /// says otherwise). It is the switch only: a species that takes no lead in vanilla stays
    /// refused whatever it reads. None for anything but a mob.
    #[access(WorldOnly)]
    fn entity_leashable(&self, entity: EntityRef) -> Option<bool>;
    /// Side: server.
    /// The tracking range, in blocks, a mod gave the mob with `set_tracking_range`. None for a
    /// mob that has the type's, and for anything but a mob.
    #[access(WorldOnly)]
    fn entity_tracking_range(&self, entity: EntityRef) -> Option<f64>;
    /// Side: server.
    /// The activation range, in blocks, a mod gave the mob with `set_activation_range`. None for
    /// a mob that has the setting's, and for anything but a mob.
    #[access(WorldOnly)]
    fn entity_activation_range(&self, entity: EntityRef) -> Option<f64>;
    /// Side: server.
    /// Returns the entity's persistent glowing tag (`Entity.hasGlowingTag`).
    #[access(WorldOnly)]
    fn entity_glowing(&self, entity: EntityRef) -> Option<bool>;
    /// Side: server.
    /// Returns the entity's no-gravity flag (`Entity.isNoGravity`).
    /// Dropped items (`ItemEntity.noGravity`) answer too, from the stored flag.
    /// None for a stale handle.
    #[access(WorldOnly)]
    fn entity_no_gravity(&self, entity: EntityRef) -> Option<bool>;
    /// Side: both.
    /// Returns the entity's frozen ticks (`Entity.getTicksFrozen`): players and mobs;
    /// `None` for other kinds or stale handles. On a client, reads the client's current
    /// value (the local player and tracked mobs, as synced and, for the local player,
    /// locally ticked between packets), so the answer can lag or differ from the
    /// server's authoritative count.
    #[access(WorldOnly)]
    fn entity_ticks_frozen(&self, entity: EntityRef) -> Option<i32>;
    /// Side: both.
    /// Ticks the entity has lived (`Entity.tickCount`): on a server, mobs,
    /// item entities, experience orbs, minecarts and general rows; on a
    /// client, every entity of the level it shows (tracked entities and the
    /// local player), from the client copy's own counter. Wraps as vanilla's
    /// `int` does.
    #[access(WorldOnly)]
    fn entity_tick_count(&self, entity: EntityRef) -> Option<i32>;
    /// Side: server.
    /// Whether the entity's model is hidden (`Entity.isInvisible`): the
    /// invisibility effect on a player or a mob, a mob's, armor stand's,
    /// item frame's or glow item frame's flag.
    #[access(WorldOnly)]
    fn entity_is_invisible(&self, entity: EntityRef) -> Option<bool>;
    /// Side: both.
    /// The entity's pose (`Entity.getPose`) as `Pose` names it: `standing`,
    /// `crouching`, `swimming`, `sleeping`, a warden's `roaring`... Kinds
    /// with no pose stand.
    /// On a client, the local player's own (`LocalPlayer`'s); None for any other entity there.
    #[access(WorldOnly)]
    fn entity_pose(&self, entity: EntityRef) -> Option<&'static str>;
    /// Side: both.
    /// The living entity's main arm (`LivingEntity.getMainArm`): a player's
    /// chosen main hand, a mob's left-handed flag (or a mannequin's own main
    /// hand), and the right arm for an armor stand or ender dragon.
    /// On a client, reads the local player's Main Hand option, and for every
    /// other tracked entity reads what the server last synced
    /// (`DATA_MOB_FLAGS_ID` / `DATA_PLAYER_MAIN_HAND`).
    /// None for non-living entities and stale handles.
    #[access(WorldOnly)]
    fn entity_main_arm(&self, entity: EntityRef) -> Option<MainHand>;
    /// Side: server.
    /// The way a painting, item frame or glow item frame faces (`HangingEntity.getDirection`),
    /// the value `entity_set_hanging_direction` sets. A painting answers only a horizontal
    /// direction, as it keeps one. None for another kind or a stale handle.
    #[access(WorldOnly)]
    fn entity_hanging_direction(&self, entity: EntityRef) -> Option<Direction>;
    /// Side: both.
    /// How pistons and shulker boxes treat the entity (`Entity.getPistonPushReaction`):
    /// `PushReaction::IgnoreEntity` for marker armor stands, area effect clouds,
    /// displays, interactions, markers and ominous item spawners; `PushReaction::PushPull`
    /// for other vanilla entities; and the registered reaction for general entity types.
    /// None for a stale or restricted handle.
    #[access(WorldOnly)]
    fn entity_piston_push_reaction(&self, entity: EntityRef) -> Option<PushReaction>;
    /// Side: both.
    /// Whether the entity belongs to the `HangingEntity` family: paintings, item frames
    /// and glow item frames (`true`); leash knots, cushions and all other entities (`false`).
    /// None for a stale or restricted handle.
    #[access(WorldOnly)]
    fn entity_is_hanging(&self, entity: EntityRef) -> Option<bool>;
    /// An armor stand's six limb rotations (`ArmorStand.getHeadPose` through
    /// `getRightLegPose`), in degrees. On a client, reads the rotations last synced by
    /// the server (`DATA_HEAD_POSE` through `DATA_RIGHT_LEG_POSE`). None for another
    /// entity kind or a stale handle.
    #[access(WorldOnly)]
    fn entity_armor_stand_pose(&self, entity: EntityRef) -> Option<ArmorStandPose>;
    /// Side: both.
    /// An armor stand's synced display flags (`ArmorStand.DATA_CLIENT_FLAGS`: `isSmall`,
    /// `showArms`, `showBasePlate`, `isMarker`). On a client, reads the flags last synced
    /// by the server. None for another entity kind or a stale handle.
    #[access(WorldOnly)]
    fn entity_armor_stand_flags(&self, entity: EntityRef) -> Option<ArmorStandFlags>;
}
/// The handles' writes of the `entities` area, implemented by the game and reached through [`BackendMut`].
// hidden: a handle's backend, reached through `Backend`; mods call the handle, never this trait
#[doc(hidden)]
#[horizon_mod_api_macros::host_area]
pub trait EntitiesBackendMut {
    /// Side: server.
    /// The entity's data as `/data get entity` shows it
    /// (`Entity.saveWithoutId`): its compound without `id`. An entity with no
    /// UUID yet gets the one it will be saved with. API 386.
    #[access(WorldOnly)]
    fn entity_nbt(&mut self, entity: EntityRef) -> Option<Compound>;
    /// Side: server.
    /// Merges `nbt` into the entity's data and loads the entity from it, as
    /// `/data merge entity` does (`EntityDataAccessor.setData`): true when it
    /// changed. False for a player (vanilla refuses them too), a kind Horizon
    /// cannot reload (natural leash knots, dragon parts and entities a mod adds),
    /// data nested too deep, or data that changes nothing. API
    /// 386.
    #[access(WorldOnly)]
    fn entity_merge_nbt(&mut self, entity: EntityRef, nbt: Compound) -> bool;
    /// Side: server.
    /// Keeps the entity out of the level's saves (`saved` false) or puts it
    /// back in (true, what every entity starts as): the autosave and the save
    /// of its chunk's unload write the level without it, so it is gone at the
    /// next start, and a chunk that unloads takes it away unwritten. For an
    /// entity a mod owns and removes itself (a display that follows another
    /// entity, a floating number): call it right after `summon`, so a crash
    /// or an unload before the mod's own cleanup leaves nothing behind.
    /// Whatever rides it is saved under it, so goes unsaved with it; an
    /// entity that rides another is saved with its vehicle, so keep the
    /// vehicle out. The entity gets the UUID the save will find it by. False
    /// for a player and a stale handle.
    #[access(WorldOnly)]
    fn entity_set_saved(&mut self, entity: EntityRef, saved: bool) -> bool;
    /// Side: server.
    /// Adds tag `tag` (`Entity.addTag`): false when it has it already, holds
    /// 1024, its kind cannot store tags, or the handle is stale. API 386.
    #[access(WorldOnly)]
    fn entity_add_tag(&mut self, entity: EntityRef, tag: &str) -> bool;
    /// Side: server.
    /// Removes tag `tag` (`Entity.removeTag`): false when it didn't have it.
    /// API 386.
    #[access(WorldOnly)]
    fn entity_remove_tag(&mut self, entity: EntityRef, tag: &str) -> bool;
    /// Side: server.
    /// Names the entity (`Entity.setCustomName`), or takes its name away
    /// with `None`: its name, its saved `CustomName` and, for a mob, an
    /// armor stand or a general entity, what the players tracking it are
    /// sent. False for a player, a kind whose name Horizon does not retain
    /// (projectiles, the dragon and crystals, primed TNT, falling blocks,
    /// experience orbs, ominous item spawners), a stale handle or on a
    /// client.
    #[access(WorldOnly)]
    /// Refuses text deeper than 512 component nodes before applying any changes.
    fn entity_set_custom_name(
        &mut self,
        entity: EntityRef,
        name: Option<Text>,
    ) -> Result<bool, TextFormError>;
    /// Side: server.
    /// Shows the entity's name at any distance, or only when looked at
    /// (`Entity.setCustomNameVisible`): saved, and sent to the players
    /// tracking a mob, an armor stand or a general entity. False where
    /// `set_custom_name` is.
    #[access(WorldOnly)]
    fn entity_set_custom_name_visible(&mut self, entity: EntityRef, visible: bool) -> bool;
    /// Side: server.
    /// Hides the entity from one viewer's client, or shows it again (Paper's `Player.hideEntity`
    /// and `showEntity`): the entity tracker never pairs a hidden entity with that client, so it
    /// is not sent, and a hidden one it already tracks is removed from that client on the next
    /// tracker pass. Everyone else, and the entity itself, are untouched. A hidden player stays
    /// in the viewer's Tab list (`player_hide` also lists them out); chat and commands are not
    /// filtered. Kept per viewer, by the entity's UUID, until shown again or the viewer leaves
    /// (a rejoin starts with nothing hidden). Returns whether it changed (`false`: it was
    /// already so). This API refuses with `EntityVisibilityRefusal`: `Client` on a client, `Stale`
    /// for a viewer handle that no longer identifies a player in the server's list,
    /// `NoConnection` for a fake viewer, and `StaleEntity` for an entity handle that names
    /// nothing or the viewer's own player.
    #[access(WorldOnly)]
    fn entity_set_visible_to(
        &mut self,
        entity: EntityRef,
        viewer: PlayerRef,
        visible: bool,
    ) -> Result<bool, EntityVisibilityRefusal>;
    /// Side: server.
    /// Whether `entity_set_visible_to` left the entity visible to that viewer (Paper's
    /// `Player.canSee(Entity)`): `false` only while a mod has it hidden from that viewer. Not
    /// the tracker's other rules (range, spectators, `player_hide`); `player_sees` answers those
    /// for players. Refuses like `entity_set_visible_to`.
    #[access(WorldOnly)]
    fn entity_visible_to(
        &mut self,
        entity: EntityRef,
        viewer: PlayerRef,
    ) -> Result<bool, EntityVisibilityRefusal>;
    /// Side: server.
    /// Shows every client the entity as `kind` (`None` shows it as itself again), as a
    /// disguise plugin does: the spawn packet names `kind` and the entity's data is cut to the
    /// entries every type shares (flags, air, custom name and its visibility, silent, no gravity,
    /// pose, frozen ticks); the type's own entries, the attributes and the equipment are not
    /// sent. The server's entity is untouched: its type, hitbox, AI, saved data and every
    /// `entity_*` read stay the real ones. A client that tracks the entity is sent it again on
    /// the next tracking pass (removed, then added as `kind`), so mods hear its tracking stop and start; a camera a
    /// mod pointed at the entity with `player_set_camera_entity` is pointed at it again once it is shown as `kind`
    /// (a spectator's own click on an entity is not remembered, so that view goes back to its player). A
    /// disguised entity is shown the same way to every client, including ones that start
    /// tracking it later, until a mod clears the disguise, so a mod that removes the entity
    /// clears it first. A `kind` that needs entries of its own (an item
    /// stack, a block state, a display's content) shows with their defaults. Refuses with
    /// `EntityDisguiseRefusal`: `Client`, `StaleEntity` and `Unsupported` (`minecraft:player`
    /// and a mod's type).
    #[access(WorldOnly)]
    fn entity_set_disguise(
        &mut self,
        entity: EntityRef,
        kind: Option<EntityTypeKey>,
    ) -> Result<(), EntityDisguiseRefusal>;
    /// Side: server.
    /// Shows one viewer an entity that exists on that client alone (what a Paper plugin does
    /// with ProtocolLib's spawn packets): `ClientboundAddEntityPacket` plus the spec's data
    /// entries, to that player only. The server's level never holds it, so nothing else sees it, it
    /// has no collision and no AI, and it is not saved. Returns its id on that client, taken from a
    /// range far above the ids the level hands out (`1 << 30` and up), so it cannot clash with a
    /// real entity. The client forgets it when the player changes level, respawns or leaves; a
    /// mod that keeps one spawns it again from its own bookkeeping. A viewer holds at most 4096.
    /// Refuses with `ClientEntityRefusal`: `Client`, `Stale` (the viewer handle), `NoConnection`
    /// (a fake viewer), `UnknownKind`, `InvalidData` (a data entry that does not decode, or a
    /// packet over one frame) and `TooMany`.
    #[access(WorldOnly)]
    fn player_spawn_client_entity(
        &mut self,
        viewer: PlayerRef,
        spec: ClientEntitySpec,
    ) -> Result<i32, ClientEntityRefusal>;
    /// Side: server.
    /// Moves a fake entity this viewer holds (`ClientboundTeleportEntityPacket`, to that player
    /// alone). Refuses like `player_spawn_client_entity`, and with `UnknownEntity` for an id the viewer
    /// does not hold.
    #[access(WorldOnly)]
    fn player_move_client_entity(
        &mut self,
        viewer: PlayerRef,
        id: i32,
        position: [f64; 3],
        yaw: f32,
        pitch: f32,
    ) -> Result<(), ClientEntityRefusal>;
    /// Side: server.
    /// Shows a fake entity's client equipment (`ClientboundSetEquipmentPacket`, to that player
    /// alone): `stacks[i]` goes in `slots[i]` (`None` empties it). A fake entity has no equipment of its
    /// own, so a mod that spawns one (a crowd NPC with no server entity) calls this after the spawn.
    /// Pose, name and other looks are data entries of the spawn spec. Refuses like
    /// `player_move_client_entity`, with `UnknownEntity` for an id the viewer does not hold and
    /// `InvalidData` for an empty list, lists of different lengths or a packet over one frame.
    #[access(WorldOnly)]
    fn player_set_client_entity_equipment(
        &mut self,
        viewer: PlayerRef,
        id: i32,
        slots: Vec<EquipmentSlot>,
        stacks: Vec<Option<ItemStack>>,
    ) -> Result<(), ClientEntityRefusal>;
    /// Side: server.
    /// Turns an entity for one viewer only (`ClientboundMoveEntityPacket.Rot` and
    /// `ClientboundRotateHeadPacket` to that player): `yaw` and `pitch` are the body's and
    /// `head_yaw` the head's, in degrees. Nothing is stored on the entity, so everyone else keeps
    /// seeing its real rotation and the viewer sees the real one again with the entity's next
    /// rotation update. For a per-player "look at me" NPC. False for a stale entity or viewer, a
    /// client call, a viewer with no connection, or a value that is not finite.
    #[access(WorldOnly)]
    fn entity_set_rotation_for(
        &mut self,
        entity: EntityRef,
        viewer: PlayerRef,
        yaw: f32,
        pitch: f32,
        head_yaw: f32,
    ) -> bool;
    /// Side: server.
    /// Casts a fishing bobber that `entity` owns (a living entity that is not a player, such as a
    /// mannequin NPC holding a rod), flying with `velocity` in blocks a tick from the entity's eye.
    /// The bobber is tracked to the players near it with the entity as its owner, so their clients
    /// draw the line to its hand. It flies, floats on water and rests on blocks as a player's does,
    /// catches nothing and is not saved. An entity holds one bobber: casting again replaces it.
    /// Returns the bobber's id on the clients (it is not an `EntityRef`: the level's entity lists do
    /// not hold it). None for a stale or non-living entity, a player (they cast with their own
    /// rod), or a non-finite velocity. It is taken away when the entity is gone.
    #[access(WorldOnly)]
    fn entity_launch_fishing_hook(&mut self, entity: EntityRef, velocity: [f64; 3]) -> Option<i32>;
    /// Side: server.
    /// Takes away the bobber `entity_launch_fishing_hook` cast for the entity. True when there
    /// was one.
    #[access(WorldOnly)]
    fn entity_reel_in_fishing_hook(&mut self, entity: EntityRef) -> bool;
    /// Side: server.
    /// Removes a fake entity from the viewer's client (`ClientboundRemoveEntitiesPacket`). Refuses
    /// like `player_move_client_entity`.
    #[access(WorldOnly)]
    fn player_remove_client_entity(
        &mut self,
        viewer: PlayerRef,
        id: i32,
    ) -> Result<(), ClientEntityRefusal>;
    /// `Entity.resetFallDistance`: how far the entity has fallen is forgotten, so its next
    /// landing hurts it as a step does (a fan's or a launcher's push, a mod's soft block).
    /// Players too, the acting one and guests. False for a stale handle or an entity not in
    /// the level in place; true for a kind that keeps no fall distance, which has none to forget.
    #[access(WorldOnly)]
    fn entity_reset_fall_distance(&mut self, entity: EntityRef) -> bool;
    /// Side: server.
    /// Recalculates the entity's size the way vanilla's `Entity.refreshDimensions` does,
    /// asking `entity_size` again even though the entity's pose and vanilla size did not
    /// change: for a form change that resizes it while the cached answer would still hold.
    /// The new answer's width, height and eye height take effect at once. A mob whose box
    /// grew is moved to the nearest free spot where it fits, as vanilla's
    /// `fudgePositionAfterSizeChange` does for a small mob past its first tick; a player is
    /// never fudged, so it keeps its feet, and its box is re-centred where it stands
    /// (`reapplyPosition`). For a mob and a player (the server's own player and each guest).
    /// The server's copy is resized, where collision and movement read it. A client is not
    /// sent an arbitrary answer: as with `entity_size`, each side computes its own, so a
    /// guest's own client takes the answer on its next pose or `minecraft:scale` change.
    /// False for another kind, a stale handle, or on a client.
    #[access(WorldOnly)]
    fn entity_refresh_dimensions(&mut self, entity: EntityRef) -> bool;
    /// Side: server.
    /// Sets whether a player is swimming (`Entity.setSwimming`), the flag the next water
    /// update reads: a swimming player keeps the swimming pose and its swim speed until the
    /// water says otherwise. Server players and guests; a mob's swim is its own AI's and
    /// refuses here. False for a mob, another kind or a stale handle.
    #[access(WorldOnly)]
    fn entity_set_swimming(&mut self, entity: EntityRef, swimming: bool) -> bool;
    /// Side: server.
    /// Sets whether the entity sprints (`Entity.setSprinting`), pairing with
    /// `entity_is_sprinting`. For a player, updates the flag and the
    /// `minecraft:sprinting` movement speed modifier, and writes a guest's own
    /// sprinting flag so it survives turn boundaries (whether parked or acting).
    /// For a mob, updates the shared sprinting flag (which mob movement speed
    /// reads as the same modifier) and marks it for sync; a cat or ocelot's own
    /// AI may overwrite the flag on its next step as in vanilla. False on a
    /// client, for a stale handle, for kinds with no sprinting flag, and for a
    /// guest with no body yet. This does not change a player's sprint key; the
    /// player's client updates its own flag from its input.
    #[access(WorldOnly)]
    fn entity_set_sprinting(&mut self, entity: EntityRef, sprinting: bool) -> bool;
    /// Sets the blocks the entity has fallen (`Entity.fallDistance`), as Paper's
    /// `Entity#setFallDistance` does: the next landing hurts by what it reads. Server players,
    /// guests and mobs. False for another kind, a client, a stale handle or a value that is
    /// not finite. `entity_reset_fall_distance` sets it to zero.
    #[access(WorldOnly)]
    fn entity_set_fall_distance(&mut self, entity: EntityRef, distance: f64) -> bool;
    /// Side: server.
    /// The entity's UUID (`Entity.getUUID`), the one it is saved with; an
    /// entity that has none yet gets it now, as a new vanilla entity does.
    /// On a client, the one the server added it with (a player's is its
    /// profile's). API 373.
    #[access(WorldOnly)]
    fn entity_uuid(&mut self, entity: EntityRef) -> Option<u128>;
    /// Side: server.
    /// `Entity.setInvulnerable`: sets a mob's `Invulnerable` flag, saved
    /// with it. False for the other kinds.
    #[access(WorldOnly)]
    fn entity_set_invulnerable(&mut self, entity: EntityRef, invulnerable: bool) -> bool;
    /// Side: server.
    /// Sets `LivingEntity.damageCooldownTime`, as mods do to let rapid hits
    /// through (0). Mobs and players.
    #[access(WorldOnly)]
    fn entity_set_damage_cooldown_time(&mut self, entity: EntityRef, ticks: i32) -> bool;
    /// Side: server.
    /// `Entity.setInvulnerableTime`: the write side of
    /// `entity_invulnerable_time`. False where the entity is gone or keeps
    /// no such field.
    #[access(WorldOnly)]
    fn entity_set_invulnerable_time(&mut self, entity: EntityRef, ticks: i32) -> bool;
    /// Side: server.
    /// Sets `LivingEntity.hurtTime`, the write side of `entity_hurt_time`:
    /// how long the red hurt flash and the hurt animation it drives run. It
    /// does not set a player's separate camera-tilt timer
    /// (`hurt_animation_time`). A negative count is 0, as vanilla's
    /// countdown only runs above 0. False where the entity is gone or keeps
    /// no such timer, and on a client.
    #[access(WorldOnly)]
    fn entity_set_hurt_time(&mut self, entity: EntityRef, ticks: i32) -> bool;
    /// `Entity.hurtServer(level, source, amount)` of `amount` from a source
    /// of `damage_type` (`minecraft:generic`'s shape), `direct` the entity
    /// that dealt it (a shot arrow) and `causing` the one responsible for it
    /// (its shooter): the engine's own hurt paths take it — the damage type,
    /// the attacker, armor, the damage cooldown and every existing hurt hook
    /// kept, the damage event the hit already broadcasts is the broadcast —
    /// by kind: the player's and mobs' for the living, the item, vehicle,
    /// dragon and crystal branches for the damageable rest. True when the
    /// damage was taken. None for a stale handle, false for a kind that
    /// cannot be hurt or an unregistered damage type. Stale direct/causing
    /// handles are treated as absent sources.
    #[access(WorldOnly)]
    fn entity_hurt(
        &mut self,
        entity: EntityRef,
        damage_type: &str,
        amount: f32,
        direct: Option<EntityRef>,
        causing: Option<EntityRef>,
    ) -> Option<bool>;
    /// Side: server.
    /// Sets the entity's velocity (`Entity.setDeltaMovement`); clients see it
    /// as they see the entity move. False for a player (its client moves
    /// it), an entity Horizon doesn't simulate, a value that isn't finite,
    /// or on a client. API 379.
    #[access(WorldOnly)]
    fn entity_set_velocity(&mut self, entity: EntityRef, velocity: [f64; 3]) -> bool;
    /// Side: server. Runs one collision-resolved `Entity.move(SELF)` by `delta`
    /// (blocks, not velocity), without changing rotation or dismounting.
    /// A blocked move is successful. False for a stale or unsupported body,
    /// an invalid displacement, or a move the `entity_move` hook cancels.
    /// Connected players must be loaded, unmounted, and on a Horizon client
    /// which negotiated player displacement; vanilla and older clients are
    /// not moved. Their own movement and view remain independent.
    #[access(WorldOnly)]
    fn entity_move_self(&mut self, entity: EntityRef, delta: [f64; 3]) -> bool;
    /// Side: server.
    /// Moves the entity to `pos` in its level (`Entity.teleportTo`), as
    /// `/tp` does: a player is placed there and told, a rider gets off. With
    /// `rotation` (yaw, pitch in degrees) it also turns. False for a position
    /// outside the world's bounds, for wall-mounted entities or dragon parts, or when the
    /// requested rotation cannot be stored.
    #[access(WorldOnly)]
    fn entity_teleport_to(
        &mut self,
        entity: EntityRef,
        pos: [f64; 3],
        rotation: Option<[f32; 2]>,
    ) -> bool;
    /// Side: server.
    /// Moves the entity `offset` whole blocks with what it is tied to: what rides it, the blocks it
    /// remembers (a mob's home, bed and meeting bell, a bee's hive and flower, ...) and the knot its
    /// leash is tied to, so nothing it holds breaks. Its motion is kept and its path given up.
    /// Beyond `entity_teleport_to`, which moves only the entity and its riders. A guest riding it
    /// still gets the vehicle's teleport packet, as `/tp` sends one: that client drives the
    /// vehicle itself, so without it its next move would undo this one. False for a player,
    /// a rider (move its vehicle), wall-mounted entities, dragon parts, a leash knot or a
    /// fishing hook, a destination outside the world's bounds, a stale handle, or on a client.
    #[access(WorldOnly)]
    fn entity_move_by(&mut self, entity: EntityRef, offset: [i32; 3]) -> bool;
    /// Side: server.
    /// Moves the entity by `delta` with collision (`Entity.move(cause, delta)`): runs the
    /// `entity_move` gate once with `cause` (a cancelled move returns `Some([0.0; 3])`).
    /// [`MoveCause::Piston`] moves only the first non-zero axis, up to 0.51 blocks
    /// per axis across all pushes that tick, even for a `noPhysics` body. Such bodies
    /// (markers, `NoGravity` armor stands, spectators or entities marked by a mod) pass
    /// through walls. Other bodies collide with blocks, the world border and solid entities
    /// (with step-up and ground flag update). Leaves velocity unchanged. For a connected player
    /// (not riding or sleeping), applies the collided displacement on the server and sends a
    /// relative teleport (`ClientboundPlayerPositionPacket` with all relative flags) so the
    /// client keeps its rotation, velocity and concurrent input. Distinct from
    /// `entity_move_by`, which relocates an entity by whole blocks with its passengers,
    /// remembered blocks and leash knots. Returns how far the entity moved, or `None` for a
    /// stale handle, on a client, for a passenger or ridden vehicle, a sleeping or fake player,
    /// an entity outside the simulated walk (displays, paintings, item frames, end crystals, dragon
    /// parts), for an unknown cause, for a destination outside the world's bounds, or for a
    /// delta that is not finite or exceeds 64 blocks on any axis.
    #[access(WorldOnly)]
    fn entity_displace(
        &mut self,
        entity: EntityRef,
        delta: [f64; 3],
        cause: MoveCause,
    ) -> Option<[f64; 3]>;
    /// Side: server.
    /// Sends the entity to `pos` in the level `dimension` (`minecraft:the_nether`,
    /// or a level a mod registered), as `Entity.teleport` does with a portal's
    /// transition: `pos` is in that level's own coordinates (nothing scales it
    /// by `coordinate_scale`), a level nobody has entered opens first, and the
    /// entity keeps its motion as it is, unturned (`Relative.DELTA`; a
    /// minecart's is clamped to 0.4 along x and z, its `getKnownMovement`). A
    /// mod that wants it stopped or turned sets its velocity first
    /// (`entity_set_velocity`). It takes a player, a mob, a boat, a minecart (a
    /// vehicle takes its passengers along), an item, a primed TNT, an experience
    /// orb, an arrow, a trident, a firework and the thrown items and fireballs a
    /// chunk saves. Into another level anything but a player is recreated there
    /// with its stack, owner, thrower and portal cooldown, under a new handle:
    /// the old one is stale. That move is a change of level, not a section
    /// crossing: the section-crossing report (`entity_entering_section`) does not
    /// tell it, the entity's later moves there are told as any entity's, and this
    /// call adds no report of its own. A player arrives after the current tick,
    /// still (its client holds its motion), and `player_teleported` and
    /// `player_changed_dimension` report the move. In the entity's own level it
    /// moves as `entity_teleport_to` does, keeping its motion. False for a stale
    /// handle, what `entity_teleport_to` refuses, a dimension that isn't
    /// registered, a primed TNT a mob rides, and the kinds it cannot move into
    /// another level (armor stands, falling blocks, ender pearls, wind charges,
    /// entities Horizon doesn't simulate). A fake player stays where it is, and
    /// so does an entity whose travel a mod cancels (`entity_travel_to_dimension`);
    /// the call is still true. Nothing builds ground at the destination.
    #[access(WorldOnly)]
    fn entity_teleport_to_level(
        &mut self,
        entity: EntityRef,
        dimension: &str,
        pos: [f64; 3],
        rotation: Option<[f32; 2]>,
    ) -> bool;
    /// Side: server.
    /// Runs the command `line` (a leading slash allowed) with the entity as
    /// its source, as vanilla runs a portal's or a sign's command:
    /// `ServerPlayer.createCommandSourceStack` (another entity:
    /// `Entity.createCommandSourceStackForNameResolution`), `.withPermission(level)`,
    /// then `Commands.performPrefixedCommand`. `level` is the mod's choice, taken
    /// as given whether it is above or below the entity's own: the line is parsed
    /// and checked at it. `@s` is the entity, and the command runs from its
    /// position and rotation in its level. A player is answered as for their own
    /// command: its feedback and failures reach their chat, and the other
    /// operators hear of it (`broadcastToAdmins`). Another entity's source is
    /// silent: nothing reaches anyone (`CommandSource.NULL`). A command a mod
    /// registered hears a player as `CommandSource::Player` and another entity as
    /// `CommandSource::Console`, both at `level`. A teleport to another level
    /// happens at the next tick's start, as `Commands::run_command`'s. Whether
    /// the command ran: false for a line that fails to parse or to run, and,
    /// with nothing run, for a stale or removed entity, an entity outside the
    /// level in place (a player in another level included: that level is
    /// parked while the hook runs), and on a client.
    /// During a guest's turn, live players (the acting one included) can run it
    /// and are reachable; displaced outer players are neither, as on
    /// `Commands::run_command`.
    #[access(WorldOnly)]
    fn entity_run_command(&mut self, entity: EntityRef, line: &str, level: PermissionLevel)
    -> bool;
    /// Side: server.
    /// Runs the command exactly as `EntityRef::run_command` does, at the supplied
    /// `level`, returning whether it ran and the success and failure lines its
    /// source received, in order, as plain text. The player's chat still receives
    /// those lines and operators are notified under the same rules. Another
    /// entity's silent source returns no lines. A stale, removed or unavailable
    /// entity returns unsuccessful with no lines. Cross-level teleports retain
    /// the same next-tick handling. Pass the player's permission level to run
    /// with their own authority; the supplied level is not capped to it.
    #[access(WorldOnly)]
    fn entity_run_command_with_output(
        &mut self,
        entity: EntityRef,
        line: &str,
        level: PermissionLevel,
    ) -> CommandResult;
    /// Side: server.
    /// Runs the command `line` (a leading slash allowed) as `EntityRef::run_command`
    /// does, at the supplied `level`, with its source silenced
    /// (`CommandSourceStack.withSuppressedOutput`). A player's command still runs
    /// from their position and rotation with `@s` selecting them and mod-registered
    /// commands still hear `CommandSource::Player` at `level`, but neither the player
    /// nor operators receive command feedback or failures. Explicit command effects
    /// (such as `/say` broadcasts) are not suppressed. Non-player entities already
    /// use a silent source. Returns whether the command ran; false for a line that
    /// fails to parse or to run, a stale, removed or unavailable entity, or on a client.
    #[access(WorldOnly)]
    fn entity_run_command_silent(
        &mut self,
        entity: EntityRef,
        line: &str,
        level: PermissionLevel,
    ) -> bool;
    /// Side: server.
    /// Turns the entity to `yaw` and `pitch` in degrees (`Entity.setYRot`,
    /// `setXRot`): the pitch wraps and is clamped to -90..90. False for kinds
    /// whose rotation Horizon does not fully store, or an unavailable player.
    /// Does not teleport or dismount.
    #[access(WorldOnly)]
    fn entity_set_rotation(&mut self, entity: EntityRef, yaw: f32, pitch: f32) -> bool;
    /// Side: server.
    /// Turns a mob's head to `yaw` (`Entity.setYHeadRot`); its body follows
    /// as its AI turns it. Players' heads can turn too; false for other kinds
    /// or an unavailable player.
    #[access(WorldOnly)]
    fn entity_set_head_yaw(&mut self, entity: EntityRef, yaw: f32) -> bool;
    /// Side: server.
    /// Sets a living entity's stored body yaw (`LivingEntity.setYBodyRot`).
    /// Writes raw `body_yaw` without wrapping, leaves `previous_body_yaw`
    /// untouched, and sets no extra sync on ordinary mobs; preserves the
    /// vanilla silverfish, endermite, and armor stand overrides. Returns
    /// `Ok(false)` for a stale handle, a non-living entity, or a non-finite
    /// `yaw`, and `Err(LevelWriteError::Unavailable)` outside a writable phase.
    #[access(WorldOnly)]
    fn entity_set_body_yaw(&mut self, entity: EntityRef, yaw: f32)
    -> Result<bool, LevelWriteError>;
    /// Side: server.
    /// Adds `delta` to the entity's velocity (`Entity.push`,
    /// `addDeltaMovement`). False for an unavailable player, an entity
    /// Horizon doesn't simulate, or a value that isn't finite.
    #[access(WorldOnly)]
    fn entity_push(&mut self, entity: EntityRef, delta: [f64; 3]) -> bool;
    /// Side: server.
    /// Sets the player's collision exclusions, boxes of its own level
    /// (`[min_x, min_y, min_z, max_x, max_y, max_z]`) in which that level's blocks don't stop it:
    /// the part of a block's collision shape inside a box doesn't collide, a block sharing volume
    /// with one is no wall to suffocate in and doesn't act on the player inside it (cobwebs, powder
    /// snow, damaging blocks), and the server's check of the player's moves reads
    /// the same boxes. Entity colliders and the world border still stop it. Each call replaces
    /// the last set; an empty slice clears it, and so do a change of level, a respawn and
    /// leaving. Nothing is saved, and nothing reaches the player's client: its own half sets the
    /// same boxes with `ClientHost::set_collision_exclusions`. Refused, keeping the set there
    /// was: more than 64 boxes, a value that isn't finite, a minimum above its maximum, an
    /// entity that isn't a player, a stale handle.
    #[access(WorldOnly)]
    fn entity_set_collision_exclusions(
        &mut self,
        entity: EntityRef,
        boxes: &[[f64; 6]],
    ) -> Result<(), CollisionExclusionsError>;
    /// Side: server.
    /// Removes the entity with no death and no loot (`Entity.discard`): a
    /// chest boat or a minecart with a chest still drops what it holds, and
    /// a boat its lead, as vanilla's `remove` does. False for a player, a dragon
    /// part (it leaves with its dragon), or a stale handle.
    /// The tick scope below is the port's own transactional requirement:
    /// NeoForge adds no event, deferral or drop capture around a block entity's
    /// tick, and new item spawning stays immediate. With no scope open the
    /// engine behaves exactly as vanilla for these item operations: removal
    /// is immediate, no overlay is created, and nothing is staged.
    /// Dropped-item removal during a mod block-entity tick is staged with its
    /// final snapshot, and immediately hidden from that scope's reads. It is
    /// discarded on writeback rejection. Non-item removal and spawning are
    /// deliberately immediate and are not undone by rejection.
    #[access(WorldOnly)]
    fn entity_discard(&mut self, entity: EntityRef) -> bool;
    /// Side: server.
    /// Removes the entity for `reason` (`Entity.remove`): `Discarded`, as
    /// `discard`, or `Killed`, which also runs a mob's effects that act on
    /// removal (Oozing's slimes, Weaving's cobwebs, Wind Charged's burst),
    /// still with no death and no loot. False for a player, a dragon part (it
    /// leaves with its dragon), or a stale handle.
    /// Dropped items share `entity_discard`'s block-entity tick staging;
    /// non-item removal is deliberately immediate.
    #[access(WorldOnly)]
    fn entity_remove(&mut self, entity: EntityRef, reason: RemovalReason) -> bool;
    /// Side: server.
    /// Drops `stack` at the entity's feet, `y_offset` above
    /// (`Entity.spawnAtLocation`), or 0.15 out along a frame or painting's
    /// horizontal facing (`HangingEntity.spawnAtLocation`), moving as a new item does, with the
    /// default pickup delay: the item entity. None for an empty stack or an
    /// unknown item, a stale handle, a player in another level, or an item a
    /// mod kept out.
    /// Inside a transaction its join waits for the root commit, so a mod keeping the item out is not
    /// known at the call: the handle is returned and reads stale from the commit on.
    #[access(WorldOnly)]
    fn entity_spawn_at_location(
        &mut self,
        entity: EntityRef,
        stack: ItemStack,
        y_offset: f32,
    ) -> Result<Option<EntityRef>, StackWriteError>;
    /// Side: server.
    /// Attempts to board a vehicle through the shared server mount path.
    ///
    /// Players and mobs can ride any entity but a player, a marker, an ominous
    /// item spawner and the kinds that are never saved. General entities
    /// can ride a mob, boat, minecart or another general entity, stacked at
    /// most 16 riders deep (what a save can hold). Returns false for
    /// unsupported entity pairs, stale or held-out handles, a full stored
    /// vehicle, a cycle, or a canceled mount or dismount. Mob vehicle capacity
    /// follows its species; minecarts store one passenger and boats store one
    /// mob and up to two passengers in total. Other vehicles admit one passenger unless forced.
    /// `force` bypasses normal admission checks and can exceed the seat limit.
    /// Player boarding cooldown and the strider's
    /// eye-in-lava admission check are not represented by the game.
    #[access(WorldOnly)]
    fn entity_start_riding(&mut self, entity: EntityRef, vehicle: EntityRef, force: bool) -> bool;
    /// Side: server.
    /// Gets the entity off its vehicle (`Entity.stopRiding`), where the
    /// vehicle lets it out, as `/ride ... dismount` does. False when it rode
    /// nothing, a mod's `mob_ride` hook kept it on, or for a stale handle.
    #[access(WorldOnly)]
    fn entity_stop_riding(&mut self, entity: EntityRef) -> bool;
    /// Side: server.
    /// Gets every passenger off the entity (`Entity.ejectPassengers`), last
    /// first as vanilla walks the list, so `mob_ride` hears them in its
    /// order. False when nothing rode it, or for a stale handle.
    #[access(WorldOnly)]
    fn entity_eject_passengers(&mut self, entity: EntityRef) -> bool;
    /// Side: server.
    /// Gives the holder the mob's or boat's lead (`Leashable.setLeashedTo`): the entity lets go
    /// of any other holder and gets off its vehicle, where a mod's `mob_ride` lets it. As
    /// there, neither `canBeLeashed` nor the distance is asked: a holder too far away snaps
    /// the lead on the next tick. False for a stale handle, the entity itself, a holder other
    /// than a player, mob or boat, or an entity that takes no lead.
    #[access(WorldOnly)]
    fn entity_leash_to(&mut self, entity: EntityRef, holder: EntityRef) -> bool;
    /// Side: server.
    /// Sets a mob's or boat's lead distances in blocks as `Some((elastic, snap))`, or restores
    /// its vanilla distances with `None`. The spring pulls beyond `elastic` between attachment
    /// points. Player attachment and the next lead tick check `snap` between box centres.
    /// Both must be finite, with `0 <= elastic <= snap`. Refusal leaves both unchanged.
    /// Applies to present and future leads on this entity until it unloads. Never saved.
    #[access(WorldOnly)]
    fn entity_set_leash_distance(
        &mut self,
        entity: EntityRef,
        distances: Option<(f64, f64)>,
    ) -> Result<(), LeashDistanceError>;
    /// Side: server.
    /// Ties the mob's or boat's lead to the fence at `pos`, as `entity_leash_to` does to
    /// an entity; the knot is there while a lead hangs on it. False for a stale handle, an
    /// entity that takes no lead, or no fence at `pos`.
    #[access(WorldOnly)]
    fn entity_leash_to_knot(&mut self, entity: EntityRef, pos: [i32; 3]) -> bool;
    /// Side: server.
    /// Takes the lead off a mob or boat: the lead falls as an item with `drop_lead`
    /// (`Leashable.dropLeash`), and is gone without it (`removeLeash`). A mob's removal is heard
    /// by `entity_unleash`. False when no holder has the lead, for a stale handle, or for an
    /// entity that takes no lead. A holder still unresolved from a save is left alone.
    #[access(WorldOnly)]
    fn entity_detach_leash(&mut self, entity: EntityRef, drop_lead: bool) -> bool;
    /// Side: server.
    /// `Entity.playSound(sound, volume, pitch)`: plays sound event `sound` at
    /// the entity under its sound source, for the players within range. A
    /// silent mob plays nothing, as vanilla's check is `isSilent`; a player
    /// (`Player.playSound`) doesn't hear it themself, their own client plays
    /// it. True means queued, not heard; false for an unknown `minecraft:`
    /// event or a volume or pitch that isn't a finite non-negative number.
    #[access(WorldOnly)]
    fn entity_play_sound(
        &mut self,
        entity: EntityRef,
        sound: &str,
        volume: f32,
        pitch: f32,
    ) -> bool;
    /// Side: server.
    /// `Entity.gameEvent(event)`: game event `event` (`minecraft:step`...)
    /// at the entity's position with the entity as its source, which sculk
    /// sensors, shriekers, wardens and allays in range hear. A player or mob
    /// is the event's source entity; other entities retain their own id.
    /// False for an event vanilla doesn't have, a dead guest and a guest while
    /// another one acts.
    #[access(WorldOnly)]
    fn entity_game_event(&mut self, entity: EntityRef, event: &str) -> bool;
    /// Side: server.
    /// `Level.broadcastEntityEvent(entity, id)`: sends entity event `id` (the
    /// byte `Entity.handleEntityEvent` reads: `2` is a hurt flash, `3` a
    /// death, `35` a totem...) to the players tracking the entity and to the
    /// entity itself. True means queued; false for an entity outside the
    /// level in place.
    #[access(WorldOnly)]
    fn entity_broadcast_event(&mut self, entity: EntityRef, id: u8) -> bool;
    /// Side: server.
    /// Sets the remaining fire ticks (`Entity.setRemainingFireTicks`).
    #[access(WorldOnly)]
    fn entity_set_remaining_fire_ticks(&mut self, entity: EntityRef, ticks: i32) -> bool;
    /// Side: server.
    /// Clears positive fire ticks while retaining fire immunity (`Entity.clearFire`).
    #[access(WorldOnly)]
    fn entity_clear_fire(&mut self, entity: EntityRef) -> bool;
    /// Side: server.
    /// `Entity.extinguishFire`: plays the ordinary extinguish sound when the
    /// entity is burning, then clears positive fire ticks. Fire-immune mobs
    /// and fire-resistant dropped stacks do not play a sound; negative
    /// fire-immunity countdowns are retained.
    /// Uses the engine's entity/cosmetic random and normal sound route.
    /// Supports players, guests, mobs, armor stands and dropped items. False
    /// for a stale or unsupported entity.
    /// Unlike this operation, `clear_fire` is always silent and draws no random.
    #[access(WorldOnly)]
    fn entity_extinguish_fire(&mut self, entity: EntityRef) -> bool;
    /// Side: server.
    /// `Entity.thunderHit` for one entity, as if a harmless visual-only bolt
    /// struck it alone: asks `entity_struck_by_lightning` first with `entity`
    /// and a synthetic bolt handle (no LightningBolt is added to the level and
    /// nothing flashes or sounds), then applies the target's lightning effect.
    /// Mobs follow their override (`Pig`, `Villager`, `MushroomCow`, `Creeper`,
    /// `Turtle`, `CopperGolem`), and the base hit adds 8 seconds of fire and 5
    /// lightning damage. With `burn` false the entity's fire ticks are put back
    /// as they were before the hit; true keeps the hit's fire ticks. Supports
    /// players, guests, living mobs, dropped items, boats, minecarts,
    /// experience orbs and cushions, and never hits another entity. `None` for
    /// a stale or unsupported handle; `Some(false)` when the hook cancelled the
    /// hit; `Some(true)` when the target's `thunderHit` ran.
    #[access(WorldOnly)]
    fn entity_thunder_hit(&mut self, entity: EntityRef, burn: bool) -> Option<bool>;
    /// Side: server.
    /// Sets the entity's air (`Entity.setAirSupply`).
    #[access(WorldOnly)]
    fn entity_set_air_supply(&mut self, entity: EntityRef, air: i32) -> bool;
    /// Side: server.
    /// Silences the mob or lets it make sounds again (`Entity.setSilent`).
    /// False for the other kinds.
    #[access(WorldOnly)]
    fn entity_set_silent(&mut self, entity: EntityRef, silent: bool) -> bool;
    /// Side: server.
    /// Takes the mob out of (`false`) or back into every other mob's target selection: the
    /// nearest-attackable and hurt-by target goals skip it, a target another mob holds on it
    /// is dropped at its next check, and `mob_set_target` on it is refused as for any invalid
    /// target. Horizon's own switch, not vanilla's; transient, never saved with the mob.
    /// Brain-backed species pick targets through their sensors, which this does not reach.
    /// False for anything but a mob.
    #[access(WorldOnly)]
    fn entity_set_targetable(&mut self, entity: EntityRef, targetable: bool) -> bool;
    /// Side: server.
    /// Refuses (`false`) or allows again a player's lead on the mob (`Mob.canBeLeashed`'s
    /// answer to a lead put on by a player). `entity_leash_to` skips `canBeLeashed`, as in
    /// vanilla, so a mod can still put a lead on a mob it refuses; a lead the mob already
    /// holds is kept. Allowing it again restores vanilla's rule for the species, it does not
    /// let a species lead that vanilla refuses. Transient, never saved. False for anything
    /// but a mob.
    #[access(WorldOnly)]
    fn entity_set_leashable(&mut self, entity: EntityRef, leashable: bool) -> bool;
    /// Side: server.
    /// Gives the mob its own tracking range in blocks (`None`: the type's again): the
    /// distance within which a client is sent the mob, still capped by the client's view
    /// distance and scaled by `entity-broadcast-range-percentage`. Transient, never saved.
    /// False for a range that is not finite or is negative, and for anything but a mob.
    #[access(WorldOnly)]
    fn entity_set_tracking_range(&mut self, entity: EntityRef, blocks: Option<f64>) -> bool;
    /// Side: server.
    /// Gives the mob its own activation range in blocks (`None`: the setting's again): the
    /// distance to the nearest player within which it runs its full AI every tick under
    /// dynamic activation of brain (`[entities] dab`; with it off every mob runs its AI at any
    /// distance and the range changes nothing). Transient, never saved. False for a range that
    /// is not finite or is negative, and for anything but a mob.
    #[access(WorldOnly)]
    fn entity_set_activation_range(&mut self, entity: EntityRef, blocks: Option<f64>) -> bool;
    /// Side: server.
    /// Sets the mob's persistent glowing tag (`Entity.setGlowingTag`). Returns false for players and guests.
    #[access(WorldOnly)]
    fn entity_set_glowing(&mut self, entity: EntityRef, glowing: bool) -> bool;
    /// Side: server.
    /// Explodes an entity now, as its own explosion would: a primed TNT explodes where it
    /// stands, with its power (`PrimedTnt.explode`), and a creeper is lit and explodes at once
    /// (`Creeper.explodeCreeper`; Paper's `Creeper#explode`). The entity is gone after its
    /// explosion. False for a stale handle, a kind that does not explode, or when the explosion
    /// itself fails.
    #[access(WorldOnly)]
    fn entity_detonate(&mut self, entity: EntityRef) -> bool;
    /// Sets the fuse of a primed TNT: the ticks left before it explodes (`PrimedTnt.setFuse`;
    /// Paper's `TNTPrimed#setFuseTicks`). A fuse at 0 or below explodes it on its next tick,
    /// as vanilla's does. False for a stale handle, an entity that is not primed TNT, or a
    /// negative count (this API refuses it and changes nothing).
    #[access(WorldOnly)]
    fn entity_set_fuse(&mut self, entity: EntityRef, ticks: i32) -> bool;
    /// Side: server.
    /// Turns a painting, item frame or glow item frame in place to face `direction`
    /// (`HangingEntity.setDirection`, `ItemFrame.setDirection`): its facing, the yaw and pitch
    /// that follow from it and its bounds, nothing else. Like vanilla it doesn't check that the
    /// entity can still hang there: the next survival check does. A painting takes only a
    /// horizontal direction (vanilla's `Painting.setDirection` refuses up and down). Clients are
    /// told through the entity's data. False for another kind, a vertical direction for a
    /// painting, or a stale handle.
    #[access(WorldOnly)]
    fn entity_set_hanging_direction(&mut self, entity: EntityRef, direction: Direction) -> bool;
    /// Side: server.
    /// Turns the item in an item frame or glow item frame (`ItemFrame.setRotation`): `rotation`
    /// in eighths of a turn, wrapped to 0..=7 as vanilla's `rotation % 8`; the comparators reading
    /// the frame take its new signal. False for another kind or a stale handle.
    #[access(WorldOnly)]
    fn entity_set_item_frame_rotation(&mut self, entity: EntityRef, rotation: u8) -> bool;
    /// Side: server.
    /// Sets a declared general entity's bounding box dimensions (`width` and `height`, in blocks)
    /// centered horizontally on its feet, overriding its declared type dimensions. Non-finite or
    /// negative values are refused. Overrides are session-only: they are not saved and revert to
    /// the declared dimensions on reload. False for any other entity kind, a stale handle, or on
    /// a client. Also false for a collidable type: clients build its box from the declared size.
    #[access(WorldOnly)]
    fn entity_set_dimensions(&mut self, entity: EntityRef, width: f64, height: f64) -> bool;
    /// Side: server.
    /// Sets a declared general entity's render culling box (`min` and `max` corners, in blocks
    /// relative to its position, as `block_entity_render_bounding_box` widens a block entity's
    /// render box). Non-finite corners (except infinite bounds for never-culled entities) or
    /// inverted axes (`min > max`) are refused. Pass `None` to return to the entity's bounding box.
    /// Overrides are session-only: they are not saved and revert to the bounding box on reload.
    /// False for any other entity kind, a stale handle, or on a client.
    #[access(WorldOnly)]
    fn entity_set_render_bounding_box(
        &mut self,
        entity: EntityRef,
        bounds: Option<[[f64; 3]; 2]>,
    ) -> bool;
    /// Side: server.
    /// Sets whether a declared general entity is pickable by the player crosshair
    /// (`Entity.isPickable`), overriding its declared type default. Overrides are session-only:
    /// they are not saved and revert to the declared type default on reload. False for any other
    /// entity kind, a stale handle, or on a client.
    #[access(WorldOnly)]
    fn entity_set_pickable(&mut self, entity: EntityRef, pickable: bool) -> bool;
    /// Side: server.
    /// Sets the entity's no-gravity flag (`Entity.setNoGravity`).
    /// Dropped items answer too, and mark themselves for syncing so clients
    /// receive both the set and the clear. False for a stale handle.
    #[access(WorldOnly)]
    fn entity_set_no_gravity(&mut self, entity: EntityRef, no_gravity: bool) -> bool;
    /// Side: server.
    /// Sets the entity's no-physics flag (`Entity.noPhysics`), the value
    /// `entity_no_physics` reads: its moves pass through blocks. Refused, and
    /// nothing written, for a player (`Player.tick` rewrites the flag from the
    /// spectator state every tick), an item entity and a vex (`ItemEntity.tick`
    /// and `Vex.tick` both rewrite it every tick). An arrow's or a trident's
    /// write also updates the synced flag clients read. An armor stand
    /// recomputes the flag on load (`ArmorStand.readAdditionalSaveData`:
    /// `noPhysics = !hasPhysics()`), so its write is not persisted: it lasts
    /// only until the stand is saved and loaded again. The ender dragon, an
    /// area-effect cloud, an ominous item spawner and a shulker bullet take it
    /// too, from the `true` their constructors set. An entity Horizon keeps
    /// unsimulated keeps the flag in its saved compound. False for those three
    /// kinds, a kind with no writable flag, a stale handle, or on a client.
    #[access(WorldOnly)]
    fn entity_set_no_physics(&mut self, entity: EntityRef, no_physics: bool) -> bool;
    /// Side: server.
    /// Sets the entity's frozen ticks (`Entity.setTicksFrozen`).
    #[access(WorldOnly)]
    fn entity_set_ticks_frozen(&mut self, entity: EntityRef, ticks: i32) -> bool;
    /// Side: server.
    /// Sets the entity's portal cooldown (`Entity.setPortalCooldown`), the
    /// value `entity_portal_cooldown` reads, where that read keeps it: the
    /// level's portal state for the kinds its portal walk carries (mobs,
    /// items, experience orbs, boats, minecarts, primed TNT, fireworks,
    /// tridents, arrows and the thrown items and fireballs a chunk saves).
    /// Server-only; a negative value or a client-side write is refused. Takes
    /// effect on the next tick: a positive value blocks portal entry (and is
    /// refilled while the entity stands in a portal), and 0 lets it enter at
    /// once. Not synced except in the spawn information at login, respawn and
    /// dimension change. Refused by name for a player, an acting guest, a
    /// falling block and an ender pearl, whose cooldown lives in a store of
    /// its own that this write does not own. False for a kind the read
    /// refuses, a stale handle, or on a client.
    #[access(WorldOnly)]
    fn entity_set_portal_cooldown(&mut self, entity: EntityRef, ticks: i32) -> bool;
    /// Side: server.
    /// Sets the entity's shared invisibility flag (`Entity.setInvisible`) for
    /// mobs, armor stands, item frames and glow item frames. Returns false for
    /// players, guests and other kinds.
    #[access(WorldOnly)]
    fn entity_set_invisible(&mut self, entity: EntityRef, invisible: bool) -> bool;
    /// Side: server.
    /// Sets the entity's pose (`Entity.setPose`), refreshing its bounding box and eye height
    /// (`Entity.getDimensions(Pose)`) at once.
    ///
    /// - **Mobs**: stored in the synced `DATA_POSE` field and marked for sync; `hold` has no
    ///   effect on a mob (it keeps the pose until something sets it again; a frog's, goat's or
    ///   cat's own AI may replace it). Refused for species whose pose or pose dimensions are
    ///   derived from their own state (warden, breeze, camel, camel husk, sniffer), a villager
    ///   asleep in a bed, and avatar-like mobs (mannequins).
    /// - **Players**: takes only the six avatar poses (`Standing`, `Crouching`, `Swimming`,
    ///   `FallFlying`, `SpinAttack`, `Sleeping`); other poses are refused. When `hold` is true,
    ///   `Player.updatePlayerPose` keeps the held pose (fitting or not) and other players see it.
    ///   Entering a bed changes the held pose to `Sleeping` and waking changes it to `Standing`.
    ///   Neither clears the hold, but a new player body after respawn starts without one.
    ///   When `hold` is false, any hold is cleared and the pose is set once; the next
    ///   `updatePlayerPose` resumes computing `getDesiredPose`. A remote player's own client
    ///   still predicts its own pose.
    /// - **Known difference from vanilla**: `Entity.refreshDimensions` also nudges the entity
    ///   out of overlapping blocks (`fudgePositionAfterSizeChange`); this setter does not move
    ///   the entity.
    ///
    /// Returns `false` (changing nothing) for unsupported entity kinds, refused mob states,
    /// non-avatar poses on a player, a player body that cannot compute its dimensions (missing
    /// `minecraft:scale`), a stale handle, or on a client.
    #[access(WorldOnly)]
    fn entity_set_pose(&mut self, entity: EntityRef, pose: Pose, hold: bool) -> bool;
    /// Side: server.
    /// `Level.playSound(null, entity, sound, source, volume, pitch)`: plays
    /// sound event `sound` bound to the entity, so that it follows it, for
    /// the players within range (16 blocks, times the volume above 1) of
    /// where it is now, the entity's own player too. True means queued, not
    /// heard; false for an entity outside the level in place.
    #[access(WorldOnly)]
    fn entity_play_bound_sound(
        &mut self,
        entity: EntityRef,
        sound: &str,
        source: SoundSource,
        volume: f32,
        pitch: f32,
    ) -> bool;
    /// Side: server.
    /// `ServerLevel.playSeededSound(except, entity, sound, source, volume, pitch, seed)`:
    /// plays sound event `sound` bound to the entity with an explicit `seed`,
    /// so that it follows the entity for the players within range (16 blocks,
    /// times the volume above 1) of where it is now, leaving out `except` if
    /// given. Unlike [`EntityRef::play_bound_sound`], this sends `seed`
    /// directly and does not advance the sound-seed stream. True means queued,
    /// not heard; false on a client, for a stale entity or `except` player
    /// handle, an entity outside the level in place, an unknown `minecraft:`
    /// event, or arguments the network cannot carry.
    #[access(WorldOnly)]
    fn entity_play_seeded_bound_sound(
        &mut self,
        entity: EntityRef,
        sound: &str,
        source: SoundSource,
        volume: f32,
        pitch: f32,
        except: Option<PlayerRef>,
        seed: i64,
    ) -> bool;
    /// Side: server.
    /// Rolls the entity's death loot table (or `table` when given) with the
    /// `LootContextParamSets.ENTITY` context (`LivingEntity.dropFromLootTable`),
    /// returning the generated stacks without hurting the entity, spawning drops
    /// or experience, or taking equipment.
    ///
    /// `damage_type` names the `DamageSource` type (`minecraft:player_attack`),
    /// `direct` the entity that dealt the blow, `causing` the one responsible
    /// for it, and `player` the credited `LAST_DAMAGE_PLAYER` (supplying
    /// `killed_by_player` and `Player.getLuck`).
    ///
    /// When `seed` is `Some(s)` with `s != 0`, the roll uses a `LegacyRandom`
    /// seeded with `s` for table draws. Listeners can still advance world randomness.
    /// Otherwise it uses the entity's saved `DeathLootTableSeed` when nonzero,
    /// then the table's random sequence, then the level random.
    ///
    /// Asks `enchanted_entity_loot` listeners when a table reads an attacker
    /// enchantment level. A listener that calls `roll_death_loot` from inside
    /// `enchanted_entity_loot` is responsible for stopping its own recursion.
    ///
    /// Refuses clients, stale target/source/player handles, non-living targets,
    /// unknown damage types, and unknown explicit tables before making any draw.
    #[access(WorldOnly)]
    fn entity_roll_death_loot(
        &mut self,
        entity: EntityRef,
        damage_type: &str,
        direct: Option<EntityRef>,
        causing: Option<EntityRef>,
        player: Option<PlayerRef>,
        table: Option<&str>,
        seed: Option<i64>,
    ) -> Result<Vec<ItemStack>, DeathLootRefusal>;
}
/// The handles' client writes of the `entities` area, implemented by the game and reached through [`ClientBackendMut`].
// hidden: a handle's backend, reached through `Backend`; mods call the handle, never this trait
#[doc(hidden)]
#[horizon_mod_api_macros::host_area]
pub trait EntitiesClientBackendMut {
    /// Side: client.
    /// Spawn sprint particles when called explicitly by a client mod. A
    /// valid entity returns true even if the block beneath it is invisible.
    /// Returns false for stale, untracked, server-side, or unsupported entities.
    #[access(WorldOnly)]
    fn entity_sprint_particles(&mut self, entity: EntityRef) -> bool;
}

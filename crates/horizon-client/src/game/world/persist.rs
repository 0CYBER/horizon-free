//! Saving and loading the game state that lives outside chunk blocks:
//! entities (`entities/*.mca`, per chunk like vanilla's `EntityStorage`) and
//! scheduled block/fluid ticks (chunk `block_ticks`/`fluid_ticks`).
#[path = "persist/display.rs"]
mod display;
#[path = "persist/entity_uuids.rs"]
mod entity_uuids;
pub(super) use entity_uuids::EntityUuids;
#[path = "persist/loaded_pass.rs"]
mod loaded_pass;
#[path = "persist/object_memory.rs"]
mod object_memory;
#[path = "persist/unload_sweep.rs"]
mod unload_sweep;

#[cfg(test)]
#[path = "persist/anger_tests.rs"]
mod anger_tests;
#[cfg(test)]
#[path = "persist/completion_tests.rs"]
mod completion_tests;
#[path = "persist/hurt_by_refs.rs"]
mod hurt_by_refs;
#[cfg(test)]
#[path = "persist/lookup_order_tests.rs"]
mod lookup_order_tests;
#[path = "persist/passenger_graph.rs"]
mod passenger_graph;
#[path = "persist/save_index.rs"]
mod save_index;
#[path = "persist/stored_tree.rs"]
mod stored_tree;

/// Returned when a terminal entity save skips one or more unheld limbo chunks because their
/// existing on-disk entity records could not be read for merging. Healthy chunks in the same
/// save pass are still persisted, and independent shutdown saves (parked levels, `level.dat`,
/// player files) must still complete before surfacing this error.
#[derive(Debug)]
pub(super) struct LimboEntityReadError(pub Vec<(i32, i32)>);

impl std::fmt::Display for LimboEntityReadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "failed to merge terminal limbo entities for {} chunk(s): {:?}",
            self.0.len(),
            self.0
        )
    }
}

impl std::error::Error for LimboEntityReadError {}

/// A level's chunk tickets that could not be saved. The rest of the level still is, and the save
/// then fails with this, so a close never drops the live tickets as saved.
#[derive(Debug)]
pub(super) struct TicketSaveError(pub String);

impl std::fmt::Display for TicketSaveError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "failed to save the chunk tickets: {}", self.0)
    }
}

impl std::error::Error for TicketSaveError {}

/// A failed attachment write leaves the level's other files safe to save.
#[derive(Debug)]
pub(super) struct AttachmentSaveError(pub String);

impl std::fmt::Display for AttachmentSaveError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "failed to save mod attachments: {}", self.0)
    }
}

impl std::error::Error for AttachmentSaveError {}

/// Whether a level's save failed only in part: what doesn't depend on it is still to be saved
/// before the error is surfaced.
pub(super) fn is_partial_save(error: &(dyn std::error::Error + 'static)) -> bool {
    error.is::<LimboEntityReadError>()
        || error.is::<TicketSaveError>()
        || error.is::<AttachmentSaveError>()
}

use super::{FallingBlock, Game};
use horizon_client::{
    Result,
    chunk::Chunk,
    entity_nbt,
    mobs::{Mob, Who},
    random_source,
    save::{ChunkExtras, random_uuid, text, uuid_text},
    scoreboard::Scoreboard,
};
use horizon_core::{
    geometry::{Direction, Vec3},
    position::{BlockPos, ChunkPos},
    random::RandomSource,
    ticks::ChunkTicks,
};
use horizon_mod_runtime::attachments::{ATTACHMENTS_KEY, attachment_compound};
use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
};
use {
    horizon_core::nbt::Tag,
    horizon_world::{level::MovingPiston, registry::BlockStateId},
};

/// One place in a vehicle's `Passengers` list: a live object ID (possibly
/// refused level residency), or a compound retained without a live object.
#[derive(Clone, Debug)]
pub(super) enum PassengerSlot {
    Live(u32),
    Saved(Tag),
}

/// Keep the first vehicle in slot iteration order for each live rider. A tick
/// can ask once per moving boat or cart. Any write (including a hook or a
/// region transfer) invalidates the index before handing out the mutable map.
#[derive(Default)]
pub(super) struct PassengerSlots {
    slots: HashMap<u32, Vec<PassengerSlot>>,
    vehicles: std::sync::OnceLock<HashMap<u32, u32>>,
}

impl PassengerSlots {
    fn vehicle(&self, rider: u32) -> Option<u32> {
        if self.slots.is_empty() {
            return None;
        }
        let vehicles = self.vehicles.get_or_init(|| {
            let mut vehicles = HashMap::new();
            for (&vehicle, seats) in &self.slots {
                for seat in seats {
                    if let PassengerSlot::Live(id) = seat {
                        vehicles.entry(*id).or_insert(vehicle);
                    }
                }
            }
            vehicles
        });
        vehicles.get(&rider).copied()
    }
}

impl std::ops::Deref for PassengerSlots {
    type Target = HashMap<u32, Vec<PassengerSlot>>;

    fn deref(&self) -> &Self::Target {
        &self.slots
    }
}

impl std::ops::DerefMut for PassengerSlots {
    fn deref_mut(&mut self) -> &mut Self::Target {
        self.vehicles.take();
        &mut self.slots
    }
}

/// An entity object retained by passenger links but refused level residency.
/// Queries and tracking never visit this store; internal topology and saving do.
/// Boats and minecarts can also be retained as refused transferred riders.
pub(super) enum OffLevel {
    Mob(Mob),
    Boat(super::boats::Boat),
    Cart(super::minecarts::Minecart),
}

/// Formerly resident vehicles kept solely by surviving passenger edges.
pub(super) enum RemovedVehicle {
    Boat(super::boats::Boat),
    Cart(super::minecarts::Minecart),
}

impl RemovedVehicle {
    pub(super) fn position(&self) -> Vec3 {
        match self {
            Self::Boat(boat) => boat.position,
            Self::Cart(cart) => cart.position,
        }
    }

    pub(super) fn retire_attachment_registration(&self) {
        match self {
            Self::Boat(boat) => {
                boat.attachment_lifetime.retire();
            }
            Self::Cart(cart) => {
                cart.attachment_lifetime.retire();
            }
        }
    }

    pub(super) fn kind(&self) -> String {
        match self {
            Self::Boat(boat) => boat.entity_type(),
            Self::Cart(cart) => cart.kind.id().into(),
        }
    }
}

impl OffLevel {
    pub(super) fn as_mob(&self) -> Option<&Mob> {
        match self {
            Self::Mob(mob) => Some(mob),
            Self::Boat(_) | Self::Cart(_) => None,
        }
    }

    fn as_mob_mut(&mut self) -> Option<&mut Mob> {
        match self {
            Self::Mob(mob) => Some(mob),
            Self::Boat(_) | Self::Cart(_) => None,
        }
    }

    fn as_boat(&self) -> Option<&super::boats::Boat> {
        match self {
            Self::Boat(boat) => Some(boat),
            Self::Mob(_) | Self::Cart(_) => None,
        }
    }

    fn as_cart(&self) -> Option<&super::minecarts::Minecart> {
        match self {
            Self::Cart(cart) => Some(cart),
            Self::Mob(_) | Self::Boat(_) => None,
        }
    }

    /// Only a retained mob can be removed while dependents keep it: a boat or
    /// cart is never selectable, so it leaves only with its passenger graph.
    pub(super) fn is_removed(&self) -> bool {
        match self {
            Self::Mob(mob) => mob.removed,
            Self::Boat(_) | Self::Cart(_) => false,
        }
    }
}

/// The UUID an entity loads with: the saved one, else the one its constructor made.
/// `Entity.<init>` always draws it from the entity's own random, so the draw is taken
/// whether or not the tag has a UUID (as `load_item_transferred` and `load_mob` do).
pub(super) fn with_constructor_uuid(saved: Option<[i32; 4]>) -> Option<[i32; 4]> {
    let made = horizon_client::save::insecure_uuid(&mut random_source::entity());
    Some(saved.unwrap_or(made))
}
/// `Entity.saveWithoutId`: materialize the mandatory fields of an entity
/// whose simulation state is still represented by its loaded compound.
pub(super) fn write_static_entity_fields(tag: &mut Tag) {
    use horizon_client::{nbt_path::int_value, save::float};

    let int = |key, default| tag.get(key).and_then(int_value).unwrap_or(default);
    let motion = entity_nbt::loaded_motion(tag);
    let double = |value: f64| Tag::Double(if value == 0.0 { 0 } else { value.to_bits() });
    let fall_distance = float(tag.get("fall_distance")).unwrap_or(0.0);
    let values = [
        (
            "Motion",
            Tag::List([motion.x, motion.y, motion.z].map(double).to_vec()),
        ),
        ("fall_distance", double(fall_distance)),
        ("Fire", Tag::Short(int("Fire", 0) as i16)),
        ("Air", Tag::Short(int("Air", 300) as i16)),
        (
            "OnGround",
            Tag::Byte(i8::from(entity_nbt::flag(tag, "OnGround"))),
        ),
        (
            "Invulnerable",
            Tag::Byte(i8::from(entity_nbt::flag(tag, "Invulnerable"))),
        ),
        ("PortalCooldown", Tag::Int(int("PortalCooldown", 0))),
    ];
    if let Tag::Compound(fields) = tag {
        for (key, value) in values {
            fields.insert(key.into(), value);
        }
    }
}

/// What Horizon remembers about loaded entities to save them faithfully.
#[derive(Default)]
pub struct EntityMemory {
    /// UUIDs of entities by Horizon entity ID: the one each was loaded with,
    /// or made up once something needed it (a save, a native mod's attachment).
    pub(super) uuids: EntityUuids,
    /// The compound each mob or item entity was loaded with.
    pub(super) raw: HashMap<u32, Tag>,
    /// The output of CustomData.CODEC, keyed like the actor's loaded compound.
    pub(super) custom: HashMap<u32, Arc<horizon_core::nbt::SavedTag>>,
    /// Full rejected passenger objects, not resident entities or frozen NBT copies.
    /// Kept with the level while any live object graph still refers to them.
    pub(super) off_level: HashMap<u32, OffLevel>,
    /// Passengers that ride a vehicle, in load order: live entity IDs or unspawned tags.
    /// (`passenger_graph.rs`; mob riders also keep `extra.mount`, which stays authoritative
    /// for the mob objects above.)
    pub(super) passenger_slots: PassengerSlots,
    /// The level's entities indexed for the save that runs now (`save_index.rs`).
    pub(super) save_index: Option<Box<save_index::SaveIndex>>,
    /// Removed boat/cart objects are never part of level residency.
    pub(super) removed_vehicles: HashMap<u32, RemovedVehicle>,
    /// Destruction callbacks already consumed for geometry retained after removal.
    pub(super) score_destroyed: HashSet<u32>,
    /// Mount notifications currently on the callback stack, keyed by object IDs.
    pub(super) mount_notifications: HashSet<(u32, u32, bool)>,
    /// Deferred native removals already notified their passenger edges.
    pub(super) notified_vehicle_removals: HashSet<u32>,
    /// Vehicle destruction is logically visible before its passenger callbacks.
    pub(super) destroying_vehicles: HashSet<super::commands::Target>,
    /// Synched entity-data entries dirtied by forced writes since the last sync.
    pub(super) forced_meta: HashMap<u32, [u64; 4]>,
    /// Per-tick movement for entities without a piston field; never saved.
    pub(super) piston_deltas: super::piston_push::PistonDeltas,
    /// Unsaved `Entity.noPhysics` overrides for kinds without their own field.
    pub(super) no_physics: HashMap<u32, bool>,
    /// The entities a mod kept out of the saves (`entity_set_saved`), by id;
    /// forgotten with the entity.
    pub(super) unsaved: HashSet<u32>,
    /// Which chunk's record has which entity with items (`save_together.rs`).
    pub(super) stored_items: Box<super::save_together::StoredItems>,
    /// Entities of types Horizon does not simulate, kept per chunk and
    /// written back unchanged.
    pub(super) unknown: HashMap<(i32, i32), Vec<Tag>>,
    /// The matching raw custom payloads, only in chunks that have such records.
    pub(super) unknown_custom: HashMap<ChunkKey, horizon_client::entity_nbt::EntityData>,
    /// The compound of orbs, arrows, falling blocks, tridents, crystals and the
    /// dragon as they were loaded, found again by type and position (one that
    /// has moved since loading is saved afresh); their UUIDs are in `uuids`.
    pub(super) anon: HashMap<(String, [u64; 3]), (Vec3, Tag)>,
    /// UUIDs of the vehicles `restore_saved_vehicle` brought in from the
    /// player's file: their chunk copies must not spawn a second one. Cleared
    /// with the rest when a world closes.
    pub(super) restored: HashSet<[i32; 4]>,
    /// Entities a native mod kept out of the level (`native_entity_join_level`),
    /// counted so `/summon` can fail as vanilla's refused add does.
    pub(super) joins_canceled: u32,
    /// The latest insertion considered for `native_entity_join_level`.
    pub(super) joined_seq: horizon_client::join_seq::JoinSeq,
    /// The entities mods were told of and that have not left since: id (in
    /// increasing order), type, and whether the last leave sweep saw it.
    /// Only filled while a mod is loaded.
    pub(super) live: Vec<(u32, String, bool)>,
    /// The game tick of the last full leave sweep (`leaves_now`): a blast's quick check of the removal log is
    /// trusted only after one full sweep this tick.
    pub(super) leaves_full_at: Option<i64>,
    /// Entities a native mod removed (`entity_discard`): gone for every
    /// lookup from the call on, taken out of their lists at the next sweep of
    /// departed entities. Mobs go at once and never wait here.
    pub(super) removals: Vec<super::commands::Target>,
    /// Why each announced entity left the level, for `entity_leave_level`,
    /// until it is told. A removal the game's own list sweep notices without
    /// an entry left some other way and is told `Discarded`.
    pub(super) leave_reasons: HashMap<u32, mod_api::LeaveReason>,
    /// The stack each item entity carried when it left, for
    /// `entity_leave_level`, until it is told.
    pub(super) leave_items: HashMap<u32, horizon_client::items::ItemStack>,
}

impl EntityMemory {
    /// Move object-owned save and dirty state, not either level's residency ledger.
    /// The source still emits its leave and the destination its join.
    pub(super) fn move_object_to(&mut self, id: u32, destination: &mut Self) {
        if let Some(uuid) = self.uuids.remove(&id) {
            destination.uuids.insert(id, uuid);
        }
        if let Some(raw) = self.raw.remove(&id) {
            destination.raw.insert(id, raw);
        }
        if let Some(data) = self.custom.remove(&id) {
            destination.custom.insert(id, data);
        }
        if let Some(forced) = self.forced_meta.remove(&id) {
            destination.forced_meta.insert(id, forced);
        }
        if let Some(slots) = self.passenger_slots.remove(&id) {
            destination.passenger_slots.insert(id, slots);
        }
        if self.score_destroyed.remove(&id) {
            destination.score_destroyed.insert(id);
        }
    }
}

/// How restoring a player's saved `RootVehicle` ended
/// (`ServerPlayer.loadAndSpawnParentVehicle`).
#[derive(Debug)]
pub(super) enum SavedVehicle {
    /// The `Attach` entity is in the world: the player rides it.
    Restored(u32),
    /// Not yet decided: no wrapper, an uncreatable tree, or an Attach that
    /// may still load with a tree that was already in the world. Kept for
    /// the next retry.
    Retry,
    /// The tree this restore spawned holds no `Attach`: the vehicle and
    /// its indirect passengers were discarded, as vanilla discards them.
    Discarded,
}

/// Runtime ownership paired with serialized nodes by one object walk. UUIDs
/// are admission identities, never keys for matching distinct object states.
#[derive(Debug)]
pub(super) struct TransferredVehicleTree {
    source_id: u32,
    kind: VehicleTreeKind,
    name: String,
    pub(super) state: super::entity_initialization::TransferredEntityState,
    /// How many of the riders in the tag's `Passengers`, the first ones, are data of a saved record and no passengers.
    kept: usize,
    /// The riders, in boarding order.
    passengers: Vec<TransferredPassenger>,
}

#[derive(Debug)]
struct TransferredPassenger {
    /// Whether it is in the vehicle's `MOB_PASSENGERS`, not its `Passengers`: at the index it has among its like here.
    mob: bool,
    /// `None` is an unspawned saved slot.
    tree: Option<TransferredVehicleTree>,
}

pub(super) struct RestoredVehicleTree {
    pub(super) root: u32,
    pub(super) by_source: HashMap<u32, u32>,
}

#[derive(Clone, Copy, Debug)]
enum VehicleTreeKind {
    Mob,
    Boat,
    Cart,
    Other,
}

/// The boundary has paired each modeled NBT node with exactly one captured
/// object state before any destination object or attachment map is installed.
struct PreparedVehicleTransfer {
    source_id: u32,
    tag: Tag,
    kind: VehicleTreeKind,
    name: String,
    state: super::entity_initialization::TransferredEntityState,
    passengers: Vec<PreparedVehiclePassenger>,
}

enum PreparedVehiclePassenger {
    Object(PreparedVehicleTransfer),
    Saved(Tag),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum MobObject {
    Resident(usize),
    OffLevel(u32),
}

impl EntityMemory {
    pub(super) fn force_meta(&mut self, id: u32, index: u8) {
        self.forced_meta.entry(id).or_default()[usize::from(index) / 64] |= 1 << (index % 64);
    }
}
impl EntityMemory {
    pub(super) fn crystal_tag(&mut self, crystal: &super::dragon::Crystal) -> Tag {
        let uuid = self.uuids.get_or_insert_with(crystal.id, random_uuid);
        let raw = self
            .anon
            .get(&anon_key("minecraft:end_crystal", crystal.position));
        let mut tag = with_raw(
            crystal.to_nbt(uuid, raw.map(|(_, tag)| tag)),
            self.raw.get(&crystal.id),
        );
        // The cached compound predates passenger loading. Both the chunk and
        // command writers rebuild the list from the current ordered slots.
        passenger_graph::take_passengers(&mut tag);
        tag
    }

    fn cushion_tag(&mut self, cushion: &horizon_client::entities::Cushion) -> Tag {
        let uuid = self.uuids.get_or_insert_with(cushion.id, random_uuid);
        entity_nbt::cushion_to_nbt(cushion, uuid, self.raw.get(&cushion.id))
    }

    fn painting_tag(&mut self, painting: &horizon_client::entities::Painting) -> Tag {
        let uuid = self.uuids.get_or_insert_with(painting.id, random_uuid);
        entity_nbt::painting_to_nbt(painting, uuid, self.raw.get(&painting.id))
    }

    pub(super) fn entity_snapshot(&self) -> horizon_client::save::EntitySnapshot {
        let mut snapshot = horizon_client::save::EntitySnapshot::new(self.custom_snapshot());
        for (&key, data) in &self.unknown_custom {
            snapshot.keep(key, data.clone());
        }
        snapshot
    }
    pub(super) fn custom_snapshot(&self) -> horizon_client::entity_nbt::EntityData {
        let mut data = horizon_client::entity_nbt::EntityData::default();
        for (id, value) in &self.custom {
            if let Some(uuid) = self.uuid_of(*id) {
                data.insert(Some(uuid), value.clone());
            }
        }
        data
    }
    /// The UUID entity `id` was loaded or saved with: what a save writes for a
    /// field naming that entity (`entity_nbt::mob_to_nbt`'s `uuid_of`). `None`
    /// for one that has none yet, so no reference is written rather than a
    /// made-up UUID nothing would answer for.
    pub(super) fn uuid_of(&self, id: u32) -> Option<[i32; 4]> {
        self.uuids.get(&id).copied()
    }
}

/// The key that marks a compound queued with the chunk loads as a fresh add
/// (`PersistentEntitySectionManager.addNewEntity`: `/summon`, a portal
/// arrival), not an entity loaded from disk. Taken off before the compound
/// is kept or saved.
const FRESH_ADD: &str = "horizon:fresh_add";

/// The kinds `load_unlisted` loads, before `load_listed` sees them.
const UNLISTED_KINDS: &[&str] = &[
    "minecraft:area_effect_cloud",
    "minecraft:evoker_fangs",
    "minecraft:ominous_item_spawner",
    "minecraft:ender_dragon",
    "minecraft:end_crystal",
    "minecraft:item_frame",
    "minecraft:glow_item_frame",
    "minecraft:cushion",
    "minecraft:painting",
];

/// Lets go of a resident chunk's saved ticks once the scheduler holds them.
/// The lists are replaced, not cleared: a chunk keeps its extras as long as it
/// is loaded, and a cleared list keeps its storage.
fn drop_saved_ticks(chunk: &mut horizon_client::chunk::Chunk) {
    if let Some(saved) = chunk.saved.as_mut() {
        let saved = Arc::make_mut(saved);
        saved.block_ticks = Vec::new();
        saved.fluid_ticks = Vec::new();
    }
}

/// Older builds saved cured villagers with pickup disabled. Only repair
/// saved trees, before the vehicle loaders split off their passengers.
pub(super) fn repair_legacy_villager_pickup(tag: &mut Tag) {
    entity_nbt::for_each_rider(tag, repair_legacy_villager_pickup);
    if matches!(tag.get("CanPickUpLoot"), Some(Tag::Byte(0)))
        && tag.get("horizon:pickup_off").is_none()
        && entity_nbt::kind(tag).as_deref() == Some("minecraft:villager")
        && entity_nbt::was_cured(tag)
        && let Some(flag) = tag.get_mut("CanPickUpLoot")
    {
        *flag = Tag::Byte(1);
    }
}

/// Queue `tag` with the chunk loads as a fresh add.
pub(super) fn mark_fresh(tag: &mut Tag) {
    if let Tag::Compound(c) = tag {
        c.insert(FRESH_ADD.into(), Tag::Byte(1));
    }
}

/// The key that marks a compound queued with the chunk loads as an entity
/// moving within its level (an End gateway: `Entity.teleport` takes
/// `teleportSameDimension`, which moves the entity without removing it), so
/// it doesn't join the level again. Taken off like [`FRESH_ADD`].
const SAME_LEVEL_MOVE: &str = "horizon:same_level_move";

/// `PrimedTnt.readAdditionalSaveData`: `getShortOr("fuse", 80)` accepts any
/// numeric tag; floating values floor and saturate into the short range
/// (26.4 `NumericTag.shortValue`), integral tags wrap.
pub(super) fn tnt_fuse(tag: &Tag) -> i32 {
    i32::from(
        tag.get("fuse")
            .and_then(horizon_client::nbt_path::short_value)
            .unwrap_or(80),
    )
}

/// Whether `tag` was queued as a move within its level; the mark comes off.
fn take_moved(tag: &mut Tag) -> bool {
    match tag {
        Tag::Compound(c) => c.remove(&SAME_LEVEL_MOVE.into()).is_some(),
        _ => false,
    }
}

type EntityCensus = Vec<(
    horizon_core::provenance::Place,
    Vec<horizon_core::provenance::Held>,
)>;

/// Whether `tag` was queued as a fresh add: no chunk's record has it.
fn is_fresh(tag: &Tag) -> bool {
    tag.get(FRESH_ADD).is_some()
}

/// Whether `tag` was queued as a fresh add; the mark comes off.
fn take_fresh(tag: &mut Tag) -> bool {
    match tag {
        Tag::Compound(c) => c.remove(&FRESH_ADD.into()).is_some(),
        _ => false,
    }
}

pub(super) fn anon_key(kind: &str, p: Vec3) -> (String, [u64; 3]) {
    (
        kind.to_owned(),
        [p.x.to_bits(), p.y.to_bits(), p.z.to_bits()],
    )
}
/// The loaded compound underneath the fields Horizon models: what the entity was
/// loaded with, with every key of `modelled` replacing its loaded value.
pub(super) fn with_raw(mut modelled: Tag, raw: Option<&Tag>) -> Tag {
    if let (Some(Tag::Compound(raw)), Tag::Compound(fields)) = (raw, &modelled) {
        let mut out = raw.clone();
        // `ExperienceOrb` burns down live, so its `Fire` is no default.
        let models_fire =
            entity_nbt::kind(&modelled).is_some_and(|id| id == "minecraft:experience_orb");
        for (key, value) in fields {
            // Defaults Horizon invents for fields it does not simulate give way to the save.
            let invented = match key.to_string_lossy().as_str() {
                "Fire" => !models_fire,
                "Air" | "Invulnerable" | "PortalCooldown" | "HasBeenShot" => true,
                _ => false,
            };
            if !(invented && out.contains_key(key)) {
                out.insert(key.clone(), value.clone());
            }
        }
        modelled = Tag::Compound(out);
    }
    // The overlay may restore raw bytes for fields whose false value the
    // live writer omitted. Entity.saveWithoutId always writes booleans.
    let on_ground = entity_nbt::flag(&modelled, "OnGround");
    let no_gravity = entity_nbt::flag(&modelled, "NoGravity");
    entity_nbt::write_saved_flags(&mut modelled, on_ground, no_gravity);
    // The overlay above restores the loaded compound's legacy keys; a 26.3
    // save carries only the current fields (see `strip_legacy_entity_keys`).
    entity_nbt::strip_legacy_entity_keys(&mut modelled);
    entity_nbt::strip_raw_mob_flags(&mut modelled);
    modelled
}

fn read_attachments(
    tag: &Tag,
    id: u32,
    maps: &mut HashMap<
        u32,
        horizon_mod_runtime::attachments::Attachments,
        impl std::hash::BuildHasher,
    >,
    live: bool,
) {
    if let Ok(Some(data)) = attachment_compound(tag.get(ATTACHMENTS_KEY)) {
        match maps.get_mut(&id) {
            // Made by `entity_constructing` listeners just now: saved values win.
            Some(map) if !live => map.read_saved_over(data.clone()),
            Some(_) => {}
            None => {
                maps.insert(
                    id,
                    horizon_mod_runtime::attachments::Attachments::from_nbt(data.clone()),
                );
            }
        }
    }
}

/// Overlay one modeled object's contents. Raw passengers retain their own payload.
pub(super) fn write_attachments(
    tag: &mut Tag,
    id: u32,
    maps: &HashMap<u32, horizon_mod_runtime::attachments::Attachments, impl std::hash::BuildHasher>,
) {
    if let Tag::Compound(root) = tag
        && let Some(map) = maps.get(&id)
        && attachment_compound(root.get(&ATTACHMENTS_KEY.into())).is_ok()
    {
        let data = map.to_nbt();
        if data.is_empty() {
            root.remove(&ATTACHMENTS_KEY.into());
        } else {
            root.insert(ATTACHMENTS_KEY.into(), Tag::Compound(data));
        }
    }
}

fn painting_center(p: &horizon_client::entities::Painting) -> Vec3 {
    let (lo, hi) = p.bounds();
    Vec3::new(
        (lo[0] + hi[0]) / 2.0,
        (lo[1] + hi[1]) / 2.0,
        (lo[2] + hi[2]) / 2.0,
    )
}
pub(super) fn collect_tag_uuids(
    tag: &Tag,
    out: &mut horizon_client::fast_hash::FxHashSet<[i32; 4]>,
) {
    if let Some(u) = entity_nbt::uuid(tag) {
        out.insert(u);
    }
    for rider in entity_nbt::riders(tag) {
        collect_tag_uuids(rider, out);
    }
}
pub(in crate::game) fn block_entity_pos(tag: &Tag) -> [i32; 3] {
    [tag.get("x"), tag.get("y"), tag.get("z")]
        .map(|v| horizon_client::save::number(v).unwrap_or(0) as i32)
}
/// `EntitySectionStorage.getExistingSectionsInChunk`: a chunk's sections in
/// packed `SectionPos` order, whose low 20 bits are the section Y: section 0
/// upward, then the negative sections. A record without a position goes last.
fn section_order(tag: &Tag) -> u32 {
    entity_nbt::position(tag).map_or(u32::MAX, |at| {
        ((at.y.floor() as i32 >> 4) as u32) & 0xF_FFFF
    })
}

fn chunk_of(p: Vec3) -> (i32, i32) {
    ((p.x.floor() as i32) >> 4, (p.z.floor() as i32) >> 4)
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct ItemDisplayTransformation {
    translation: [f32; 3],
    left_rotation: [f32; 4],
    scale: [f32; 3],
    right_rotation: [f32; 4],
}

impl From<mod_api::Transformation> for ItemDisplayTransformation {
    fn from(value: mod_api::Transformation) -> Self {
        Self {
            translation: value.translation,
            left_rotation: value.left_rotation,
            scale: value.scale,
            right_rotation: value.right_rotation,
        }
    }
}

impl ItemDisplayTransformation {
    pub(super) fn from_tag(tag: Option<&Tag>) -> Option<Self> {
        let (translation, left_rotation, scale, right_rotation) = tag
            .and_then(horizon_client::text_display::transformation)
            .unwrap_or((
                [0.0; 3],
                [0.0, 0.0, 0.0, 1.0],
                [1.0; 3],
                [0.0, 0.0, 0.0, 1.0],
            ));
        Some(Self {
            translation,
            left_rotation,
            scale,
            right_rotation,
        })
    }

    pub(super) fn to_tag(self) -> Tag {
        transformation_tag(
            self.translation,
            self.left_rotation,
            self.scale,
            self.right_rotation,
        )
    }
}

/// The transformation-only portion of Display.addAdditionalSaveData and the native writer.
fn transformation_tag(
    translation: [f32; 3],
    left_rotation: [f32; 4],
    scale: [f32; 3],
    right_rotation: [f32; 4],
) -> Tag {
    let floats = |v: &[f32]| {
        Tag::List(
            v.iter()
                .map(|x| Tag::Float(if *x == 0.0 { 0 } else { x.to_bits() }))
                .collect(),
        )
    };
    let mut t = horizon_core::nbt::Compound::new();
    t.insert("translation".into(), floats(&translation));
    t.insert("left_rotation".into(), floats(&left_rotation));
    t.insert("scale".into(), floats(&scale));
    t.insert("right_rotation".into(), floats(&right_rotation));
    Tag::Compound(t)
}

pub(super) fn write_inhabited_time(
    inhabited: &horizon_client::fast_hash::FxHashMap<(i32, i32), i64>,
    key: (i32, i32),
    extras: &mut ChunkExtras,
) {
    if let Some(&t) = inhabited.get(&key) {
        extras
            .root
            .insert("InhabitedTime".into(), horizon_core::nbt::Tag::Long(t));
    }
}

pub(super) fn read_inhabited_time(
    inhabited: &mut horizon_client::fast_hash::FxHashMap<(i32, i32), i64>,
    key: (i32, i32),
    saved: Option<&ChunkExtras>,
) {
    if let Some(Tag::Long(t)) = saved.and_then(|s| s.root.get(&"InhabitedTime".into())) {
        inhabited.insert(key, *t);
    }
}

/// Machine entries for one chunk in a save batch, grouped from the level's
/// global maps in one pass. Each list keeps the order of its global map.
#[derive(Default)]
struct ChunkSaveMachineData {
    attachments: Vec<(
        (i32, i32, i32),
        horizon_mod_runtime::attachments::Attachments,
    )>,
    comparators: Vec<(BlockPos, i32)>,
    hoppers: Vec<((i32, i32, i32), super::machines::HopperState)>,
    moving_pistons: Vec<(BlockPos, MovingPiston)>,
}

impl Game<'_> {
    /// Saved ticks and the save time for a chunk about to be written.
    pub(super) fn attach_save_data(&self, chunk: &mut Chunk) {
        let key = (chunk.x, chunk.z);
        let attachments = self
            .world
            .block_entities
            .chunk_attachments(chunk.x, chunk.z);
        self.attach_save_data_with(
            chunk,
            attachments,
            self.block_ticks
                .comparator_outputs
                .iter()
                .filter(move |(p, _)| (p.x >> 4, p.z >> 4) == key)
                .map(|(p, output)| (*p, *output)),
            self.hoppers
                .iter()
                .filter(move |(p, _)| (p.0 >> 4, p.2 >> 4) == key)
                .map(|(p, state)| (*p, *state)),
            self.block_ticks
                .moving_pistons
                .iter()
                .filter(move |(p, _)| (p.x >> 4, p.z >> 4) == key)
                .map(|(p, piston)| (*p, *piston)),
        );
    }
    /// [`Self::attach_save_data`] for a save batch: scans the comparator,
    /// hopper, moving-piston and block-entity-attachment maps once for all
    /// chunks instead of once per chunk. A single chunk and a batch naming a
    /// chunk twice keep the single-chunk path.
    pub(super) fn attach_save_data_batch(&self, chunks: &mut [Chunk]) {
        if chunks.len() <= 1 {
            for chunk in chunks {
                self.attach_save_data(chunk);
            }
            return;
        }
        let mut keys = horizon_client::fast_hash::FxHashSet::default();
        keys.reserve(chunks.len());
        if !chunks.iter().all(|chunk| keys.insert((chunk.x, chunk.z))) {
            for chunk in chunks {
                self.attach_save_data(chunk);
            }
            return;
        }
        let mut batch = self.collect_save_batch(&keys);
        for chunk in chunks {
            let data = batch.remove(&(chunk.x, chunk.z)).unwrap_or_default();
            self.attach_save_data_with(
                chunk,
                data.attachments,
                data.comparators.into_iter(),
                data.hoppers.into_iter(),
                data.moving_pistons.into_iter(),
            );
        }
    }
    fn collect_save_batch(
        &self,
        keys: &horizon_client::fast_hash::FxHashSet<(i32, i32)>,
    ) -> horizon_client::fast_hash::FxHashMap<(i32, i32), ChunkSaveMachineData> {
        let mut batch: horizon_client::fast_hash::FxHashMap<(i32, i32), ChunkSaveMachineData> =
            horizon_client::fast_hash::FxHashMap::default();
        batch.reserve(keys.len());
        for (key, attachments) in self.world.block_entities.chunk_attachments_by_chunk(keys) {
            batch.entry(key).or_default().attachments = attachments;
        }
        for (p, output) in &self.block_ticks.comparator_outputs {
            let key = (p.x >> 4, p.z >> 4);
            if keys.contains(&key) {
                batch
                    .entry(key)
                    .or_default()
                    .comparators
                    .push((*p, *output));
            }
        }
        for (p, state) in &self.hoppers {
            let key = (p.0 >> 4, p.2 >> 4);
            if keys.contains(&key) {
                batch.entry(key).or_default().hoppers.push((*p, *state));
            }
        }
        for (p, piston) in &self.block_ticks.moving_pistons {
            let key = (p.x >> 4, p.z >> 4);
            if keys.contains(&key) {
                batch
                    .entry(key)
                    .or_default()
                    .moving_pistons
                    .push((*p, *piston));
            }
        }
        batch
    }
    fn attach_save_data_with(
        &self,
        chunk: &mut Chunk,
        attachments: Vec<(
            (i32, i32, i32),
            horizon_mod_runtime::attachments::Attachments,
        )>,
        comparators: impl Iterator<Item = (BlockPos, i32)>,
        hoppers: impl Iterator<Item = ((i32, i32, i32), super::machines::HopperState)>,
        moving_pistons: impl Iterator<Item = (BlockPos, MovingPiston)>,
    ) {
        let pos = ChunkPos::new(chunk.x, chunk.z);
        let time = self.world.game_time;
        let mut extras: ChunkExtras = chunk.saved.as_deref().cloned().unwrap_or_default();
        extras.block_entity_attachments = attachments;
        // ComparatorBlockEntity.saveAdditional: the output belongs to the
        // circuit, not the inventory map. Overlay only that field on the raw
        // compound so components and other saved data survive.
        for (p, output) in comparators {
            if self
                .res
                .facts()
                .get(chunk.block(p.x & 15, p.y, p.z & 15))
                .name
                .as_ref()
                != "minecraft:comparator"
            {
                continue;
            }
            let at = [p.x, p.y, p.z];
            let index = extras
                .block_entities
                .iter()
                .position(|t| block_entity_pos(t) == at);
            let tag = match index {
                Some(i) => &mut extras.block_entities[i],
                None => {
                    extras.block_entities.push(Tag::compound([
                        ("id", Tag::String("minecraft:comparator".into())),
                        ("x", Tag::Int(p.x)),
                        ("y", Tag::Int(p.y)),
                        ("z", Tag::Int(p.z)),
                    ]));
                    extras.block_entities.last_mut().unwrap()
                }
            };
            if text(tag.get("id")).as_deref() != Some("minecraft:comparator") {
                *tag = Tag::compound([
                    ("id", Tag::String("minecraft:comparator".into())),
                    ("x", Tag::Int(p.x)),
                    ("y", Tag::Int(p.y)),
                    ("z", Tag::Int(p.z)),
                ]);
            }
            if let Tag::Compound(c) = tag {
                c.insert("OutputSignal".into(), Tag::Int(output));
            }
        }
        // HopperBlockEntity.saveAdditional: its inventory is modelled, but its
        // transfer phase lives in Game. The snapshot's source overlay preserves
        // the remaining NBT without changing the live source compound.
        for (p, state) in hoppers {
            if self
                .res
                .facts()
                .get(chunk.block(p.0 & 15, p.1, p.2 & 15))
                .name
                .as_ref()
                != "minecraft:hopper"
            {
                continue;
            }
            let index = extras
                .block_entity_sources
                .iter()
                .position(|(q, _)| *q == p);
            let tag = match index {
                Some(i) => &mut extras.block_entity_sources[i].1,
                None => {
                    extras.block_entity_sources.push((
                        p,
                        Tag::compound([
                            ("id", Tag::String("minecraft:hopper".into())),
                            ("x", Tag::Int(p.0)),
                            ("y", Tag::Int(p.1)),
                            ("z", Tag::Int(p.2)),
                        ]),
                    ));
                    &mut extras.block_entity_sources.last_mut().unwrap().1
                }
            };
            if text(tag.get("id")).as_deref() != Some("minecraft:hopper") {
                *tag = Tag::compound([
                    ("id", Tag::String("minecraft:hopper".into())),
                    ("x", Tag::Int(p.0)),
                    ("y", Tag::Int(p.1)),
                    ("z", Tag::Int(p.2)),
                ]);
            }
            if let Tag::Compound(c) = tag {
                c.insert("TransferCooldown".into(), Tag::Int(state.cooldown));
            }
        }
        // A chunk the scheduler hasn't registered yet (one loaded and
        // unloaded again before the next tick) still holds its saved ticks:
        // `register_chunk_ticks` empties that list once it takes them.
        if let Some(t) = self.block_ticks.blocks.chunk(pos) {
            extras.block_ticks = t.pack(time);
        }
        if let Some(t) = self.block_ticks.fluids.chunk(pos) {
            extras.fluid_ticks = t.pack(time);
        }
        extras.last_update = time;
        // PistonMovingBlockEntity.saveAdditional: a block caught mid-move is
        // saved with its chunk (arismoko/horizon#3310).
        for (p, piston) in moving_pistons {
            extras
                .block_entities
                .retain(|tag| block_entity_pos(tag) != [p.x, p.y, p.z]);
            extras
                .block_entities
                .push(self.saved_moving_piston(p, &piston));
        }
        // TheEndGatewayBlockEntity saves its Age (the server copy's).
        for tag in &mut extras.block_entities {
            let pos = [tag.get("x"), tag.get("y"), tag.get("z")]
                .map(|v| horizon_client::save::number(v).unwrap_or(0) as i32);
            if let Some(g) = self.be_anims.gateway_servers.get(&pos)
                && let Some(age) = tag.get_mut("Age")
            {
                *age = horizon_core::nbt::Tag::Long(g.age);
            }
        }
        write_inhabited_time(&self.world.inhabited, (chunk.x, chunk.z), &mut extras);
        chunk.saved = Some(Arc::new(extras));
    }
    /// Register a newly resident chunk with the tick scheduler, with the
    /// block and fluid ticks it was saved with (`LevelChunk.registerTickContainerInLevel`
    /// at FULL). They are unpacked when the chunk starts ticking
    /// (`start_ticking_chunks`).
    pub(super) fn register_chunk_ticks(&mut self, key: (i32, i32)) {
        let pos = ChunkPos::new(key.0, key.1);
        let saved = self.world.chunks.get(&key).and_then(|c| c.saved.clone());
        // Load before the first block-entity tick, including while ticks are
        // frozen. The scheduler's maps are authoritative from this point on.
        if let Some(saved) = saved.as_deref() {
            for tag in &saved.block_entities {
                let p = block_entity_pos(tag);
                if text(tag.get("id")).as_deref() == Some("minecraft:comparator")
                    && self.data_block_name(p) == "minecraft:comparator"
                    && let Some(tag) = horizon_client::block_entity_nbt::canonical(tag)
                    && let Some(Tag::Int(output)) = tag.get("OutputSignal")
                {
                    self.block_ticks
                        .comparator_outputs
                        .insert(BlockPos::new(p[0], p[1], p[2]), *output);
                }
            }
            for (p, tag) in &saved.block_entity_sources {
                if text(tag.get("id")).as_deref() == Some("minecraft:hopper")
                    && self.data_block_name([p.0, p.1, p.2]) == "minecraft:hopper"
                {
                    self.hoppers.insert(
                        self.world.block_entities.stored(*p),
                        super::machines::HopperState::load(tag),
                    );
                }
            }
        }
        // ChunkAccess.inhabitedTime as saved.
        read_inhabited_time(&mut self.world.inhabited, key, saved.as_deref());
        let (blocks, fluids) = saved.as_deref().map_or((Vec::new(), Vec::new()), |s| {
            (s.block_ticks.clone(), s.fluid_ticks.clone())
        });
        let loaded = !blocks.is_empty() || !fluids.is_empty();
        let added = self
            .block_ticks
            .add_chunk(
                pos,
                ChunkTicks::from_saved(blocks),
                ChunkTicks::from_saved(fluids),
            )
            .is_ok();
        if (added && loaded) || self.block_ticks.has_pending(pos) {
            self.tick_chunks.wait(key);
        }
        // The saved list is consumed: later saves take the scheduler's ticks.
        if loaded {
            self.world
                .chunks
                .mutate_chunk(key, |c| drop_saved_ticks(Arc::make_mut(c)));
        }
        // PistonMovingBlockEntity.loadAdditional: blocks saved mid-move carry
        // on moving; later saves take them from the level (arismoko/horizon#3310).
        let pistons: Vec<_> = saved.as_deref().map_or_else(Vec::new, |s| {
            s.block_entities
                .iter()
                .filter_map(|tag| self.moving_piston_from_nbt(tag))
                .collect()
        });
        if pistons.is_empty() {
            return;
        }
        for &(pos, piston) in &pistons {
            self.restore_moving_piston(pos, piston, saved.as_deref());
        }
        self.world.chunks.mutate_chunk(key, |c| {
            let c = Arc::make_mut(c);
            if let Some(s) = c.saved.as_mut() {
                Arc::make_mut(s).block_entities.retain(|tag| {
                    let at = block_entity_pos(tag);
                    !pistons.iter().any(|(p, _)| [p.x, p.y, p.z] == at)
                });
            }
        });
    }
    /// Register a chunk returned from a live region transfer (`ChunkMap::take_back` / `lend`)
    /// with the tick scheduler without overwriting live `inhabited`, `hoppers`,
    /// `comparator_outputs`, or `moving_pistons` state from stale saved NBT.
    pub(super) fn register_returned_chunk_ticks(&mut self, key: (i32, i32)) {
        let pos = ChunkPos::new(key.0, key.1);
        if self.block_ticks.blocks.chunk(pos).is_none()
            && self.block_ticks.fluids.chunk(pos).is_none()
        {
            let (blocks, fluids) = self
                .world
                .chunks
                .get(&key)
                .and_then(|c| c.saved.as_deref())
                .map_or((Vec::new(), Vec::new()), |s| {
                    (s.block_ticks.clone(), s.fluid_ticks.clone())
                });
            let loaded = !blocks.is_empty() || !fluids.is_empty();
            let _ = self.block_ticks.add_chunk(
                pos,
                ChunkTicks::from_saved(blocks),
                ChunkTicks::from_saved(fluids),
            );
            if loaded {
                self.world
                    .chunks
                    .mutate_chunk(key, |c| drop_saved_ticks(Arc::make_mut(c)));
            }
        }
        if self.block_ticks.has_pending(pos) {
            self.tick_chunks.wait(key);
        }
    }
    /// `PistonMovingBlockEntity.loadAdditional`, for a `minecraft:piston`
    /// entity whose block is still a moving piston.
    fn moving_piston_from_nbt(&self, tag: &Tag) -> Option<(BlockPos, MovingPiston)> {
        use horizon_client::save::{float, number};
        if text(tag.get("id")).as_deref() != Some("minecraft:piston") {
            return None;
        }
        let [x, y, z] = block_entity_pos(tag);
        let here = self.world.block(x, y, z);
        if &*self.res.facts().get(here).name != "minecraft:moving_piston" {
            return None;
        }
        let moved_state = tag
            .get("blockState")
            .and_then(|t| self.state_from_nbt(t))
            .or_else(|| self.pack.assets.registry.default_state("minecraft:air"))?;
        let direction = usize::try_from(number(tag.get("facing")).unwrap_or(0))
            .ok()
            .and_then(|i| Direction::ALL.get(i).copied())
            .unwrap_or(Direction::Down);
        let progress = float(tag.get("progress")).unwrap_or(0.0) as f32;
        let flag = |k: &str| number(tag.get(k)).unwrap_or(0) != 0;
        Some((
            BlockPos::new(x, y, z),
            MovingPiston {
                moved_state,
                direction,
                extending: flag("extending"),
                source: flag("source"),
                progress,
                progress_o: progress,
                last_ticked: 0,
                death_ticks: 0,
                id: 0,
            },
        ))
    }
    /// The kinds `entity_lists!` does not hold: `Err` hands the compound back
    /// when `kind` is not one of them.
    pub(super) fn load_unlisted(
        &mut self,
        key: ChunkKey,
        kind: &str,
        uuid: Option<[i32; 4]>,
        tag: Tag,
    ) -> std::result::Result<(), Tag> {
        self.load_unlisted_transferred(key, kind, uuid, tag, &mut None)
    }
    pub(super) fn load_unlisted_transferred(
        &mut self,
        key: ChunkKey,
        kind: &str,
        uuid: Option<[i32; 4]>,
        tag: Tag,
        transferred: &mut Option<super::entity_initialization::TransferredEntityState>,
    ) -> std::result::Result<(), Tag> {
        if !UNLISTED_KINDS.contains(&kind) {
            return Err(tag);
        }
        match kind {
            "minecraft:area_effect_cloud" => {
                let id = if let Some(state) = transferred.take() {
                    self.load_potion_cloud_transferred(&tag, Some(state))
                } else {
                    self.load_potion_cloud(&tag)
                };
                if let Some(id) = id {
                    let uuid = with_constructor_uuid(uuid);
                    self.remember(id, uuid, tag);
                }
            }
            "minecraft:evoker_fangs" => {
                if let Some(at) = entity_nbt::position(&tag) {
                    self.next_entity += 1;
                    let id = self.next_entity;
                    let delay = horizon_client::save::number(tag.get("Warmup")).unwrap_or(0) as i32;
                    // `EntityReference.read`: the owner UUID is kept and
                    // resolved at bite time, not against the mobs loaded
                    // so far.
                    let owner_uuid = Self::fangs_owner_uuid(&tag);
                    if let Some(state) = transferred.take() {
                        self.adopt_transferred_entity_state(id, state);
                    }
                    self.insert_loaded_fangs(
                        id,
                        [at.x, at.y, at.z],
                        entity_nbt::rotation(&tag)[0],
                        delay,
                        owner_uuid,
                    );
                    let uuid = with_constructor_uuid(uuid);
                    self.remember(id, uuid, tag);
                }
            }
            "minecraft:ominous_item_spawner" => {
                if let Some(state) = transferred.take() {
                    self.load_ominous_item_spawner_transferred(tag, Some(state));
                } else {
                    self.load_ominous_item_spawner(tag);
                }
            }
            "minecraft:ender_dragon" => {
                if let Some(state) = transferred.take() {
                    self.load_dragon_transferred(tag, uuid, Some(state));
                } else {
                    self.load_dragon(tag, uuid);
                }
            }
            "minecraft:end_crystal" => {
                if let Some(state) = transferred.take() {
                    self.load_crystal_transferred(tag, uuid, Some(state));
                } else {
                    self.load_crystal(tag, uuid);
                }
            }
            "minecraft:item_frame" | "minecraft:glow_item_frame" => {
                if let Some(state) = transferred.take() {
                    self.load_item_frame_transferred(tag, uuid, Some(state));
                } else {
                    self.load_item_frame(tag, uuid);
                }
            }
            "minecraft:cushion" => {
                if let Some(state) = transferred.take() {
                    self.load_cushion_transferred(tag, uuid, Some(state));
                } else {
                    self.load_cushion(tag, uuid);
                }
            }
            "minecraft:painting" => {
                if let Some(state) = transferred.take() {
                    self.load_painting_transferred(tag, uuid, key, Some(state));
                } else {
                    self.load_painting(tag, uuid, key);
                }
            }
            _ => return Err(tag),
        }
        Ok(())
    }
    /// A saved dropped item.
    pub(super) fn load_item(&mut self, tag: Tag, uuid: Option<[i32; 4]>) {
        self.load_item_transferred(tag, uuid, None);
    }

    /// A saved experience orb (or the orbs it stands for).
    pub(super) fn load_orb(&mut self, tag: Tag, uuid: Option<[i32; 4]>) {
        self.load_orb_transferred(tag, uuid, None);
    }

    /// A saved arrow or spectral arrow.
    pub(super) fn load_arrow(
        &mut self,
        tag: Tag,
        uuid: Option<[i32; 4]>,
        player_uuid: Option<[i32; 4]>,
    ) {
        self.load_arrow_transferred(tag, uuid, player_uuid, None);
    }

    /// A saved llama spit or shulker bullet.
    pub(super) fn load_spit_or_bullet(
        &mut self,
        tag: Tag,
        uuid: Option<[i32; 4]>,
        player_uuid: Option<[i32; 4]>,
    ) {
        self.load_spit_or_bullet_transferred(tag, uuid, player_uuid, None);
    }

    /// `ShulkerBullet.readAdditionalSaveData`'s `Target`, resolved over the UUID
    /// bridge: the `Who` of the loaded player or mob that UUID names, or `None`
    /// for one that is not here. The bullet keeps the UUID itself
    /// (`Projectile.target_uuid`, read in `spit_or_bullet_from_nbt`) until it
    /// ticks: `tick_projectiles_now` resolves it at the top of a ticking
    /// bullet's tick like vanilla's `EntityReference`, and a lookup that
    /// answers nothing drops the UUID for good (the bullet falls, its save
    /// writes no `Target`). A bullet saved before its first tick keeps it.
    fn bullet_target(&self, tag: &Tag) -> Option<Who> {
        self.who_by_uuid(entity_nbt::bullet_target(tag)?)
    }

    /// `EntityReference.getEntity` for a bullet's retained `Target` UUID: the
    /// host player or a loaded mob over the UUID bridge, or a guest placed in
    /// this level — no mob, so `who_by_uuid` cannot name it; guests are
    /// matched by UUID directly (`claim_owner`'s guest branch: an admitted
    /// guest's real UUID comes from the residency table and is never inserted
    /// into `persist.uuids`). A guest in another dimension is not in this
    /// level, so the lookup answers nothing and the reference latches away,
    /// as vanilla's does when `getEntity` finds nobody here.
    /// `None` names nobody in the level.
    pub(super) fn bullet_target_who(&self, uuid: [i32; 4]) -> Option<Who> {
        if let Some(who) = self.who_by_uuid(uuid) {
            return Some(who);
        }
        let ints = horizon_client::lan::playerdata::uuid_ints;
        let hub = &self.lan.as_ref()?.hub;
        hub.guests.iter().find_map(|g| {
            (ints(g.uuid) == uuid && hub.here(g))
                .then(|| u32::try_from(g.entity_id).ok())
                .flatten()
                .map(Who::Mob)
        })
    }

    /// A saved fireball or wind charge.
    pub(super) fn load_fireball(
        &mut self,
        tag: Tag,
        uuid: Option<[i32; 4]>,
        player_uuid: Option<[i32; 4]>,
    ) {
        self.load_fireball_transferred(tag, uuid, player_uuid, None);
    }

    /// A saved thrown item.
    pub(super) fn load_throwable(
        &mut self,
        tag: Tag,
        uuid: Option<[i32; 4]>,
        player_uuid: Option<[i32; 4]>,
    ) {
        self.load_throwable_transferred(tag, uuid, player_uuid, None);
    }

    /// A saved falling block.
    pub(super) fn load_falling(&mut self, tag: Tag, uuid: Option<[i32; 4]>) {
        self.load_falling_transferred(tag, uuid, None);
    }

    /// A saved thrown trident.
    pub(super) fn load_trident(&mut self, tag: Tag, uuid: Option<[i32; 4]>) {
        self.load_trident_transferred(tag, uuid, None);
    }

    /// A saved firework rocket.
    pub(super) fn load_rocket(
        &mut self,
        tag: Tag,
        uuid: Option<[i32; 4]>,
        player_uuid: Option<[i32; 4]>,
    ) {
        self.load_rocket_transferred(tag, uuid, player_uuid, None);
    }

    /// `PrimedTnt.readAdditionalSaveData`: its numeric short fuse (80 when absent) and motion.
    // Its Passengers ride it (EntityType.loadEntityRecursive forces them on).
    pub(super) fn load_tnt(&mut self, tag: Tag, uuid: Option<[i32; 4]>) {
        self.load_tnt_transferred(tag, uuid, None);
    }

    /// A saved boat.
    pub(super) fn load_boat(&mut self, tag: Tag, uuid: Option<[i32; 4]>, k: &str) {
        self.load_boat_transferred(tag, uuid, k, None);
    }

    /// A saved minecart.
    pub(super) fn load_cart(&mut self, tag: Tag, uuid: Option<[i32; 4]>, k: &str) {
        self.load_cart_transferred(tag, uuid, k, None);
    }

    /// A saved armor stand.
    pub(super) fn load_armor_stand(&mut self, tag: Tag, uuid: Option<[i32; 4]>) {
        self.load_armor_stand_transferred(tag, uuid, None)
    }
    pub(super) fn load_armor_stand_transferred(
        &mut self,
        tag: Tag,
        uuid: Option<[i32; 4]>,
        transferred: Option<super::entity_initialization::TransferredEntityState>,
    ) {
        self.next_entity += 1;
        if let Some(mut a) = loaded_pass::decode_disk_entity(|| {
            entity_nbt::armor_stand_from_nbt(&tag, self.next_entity)
        }) {
            let uuid = with_constructor_uuid(uuid);
            a.equipment
                .iter_mut()
                .flatten()
                .for_each(|stack| self.clean_stack(stack));
            a.live
                .retain_supplier(&self.motion.attributes, "minecraft:armor_stand");
            if let Some(state) = transferred {
                self.adopt_transferred_entity_state(a.id, state);
            }
            self.remember(a.id, uuid, tag);
            self.bind_saved_entity_attachments(a.id, &mut a.attachment_lifetime);
            self.armor_stands.push(a);
        }
    }

    /// The saved ender dragon.
    pub(super) fn load_dragon(&mut self, tag: Tag, uuid: Option<[i32; 4]>) {
        self.load_dragon_transferred(tag, uuid, None)
    }
    pub(super) fn load_dragon_transferred(
        &mut self,
        tag: Tag,
        uuid: Option<[i32; 4]>,
        transferred: Option<super::entity_initialization::TransferredEntityState>,
    ) {
        // The loaded dragon's own random (`Entity.random`): loading draws
        // nothing from the level's.
        let seed = random_source::unique_seed();
        if let Some(mut d) = super::dragon::Dragon::from_nbt(&tag, seed) {
            // EnderDragon's constructor takes its id and its parts' from the
            // entity counter.
            d.live
                .retain_supplier(&self.motion.attributes, "minecraft:ender_dragon");
            // `setHealth` on load clamps to the live max health.
            d.health = d.health.min(d.max_health(&self.motion.attributes));
            d.id = self.next_entity + 1;
            self.next_entity += 9;
            if let Some(state) = transferred {
                self.adopt_transferred_entity_state(d.id, state);
            }
            self.remember_tags(d.id, &tag);
            self.remember_uuid(d.id, uuid, &tag);
            d.join = horizon_client::join_seq::JoinSeq::next();
            self.dragon.push(d);
        }
    }

    /// A saved end crystal.
    pub(super) fn load_crystal(&mut self, tag: Tag, uuid: Option<[i32; 4]>) {
        self.load_crystal_transferred(tag, uuid, None)
    }
    pub(super) fn load_crystal_transferred(
        &mut self,
        tag: Tag,
        uuid: Option<[i32; 4]>,
        transferred: Option<super::entity_initialization::TransferredEntityState>,
    ) {
        if let Some(mut c) = super::dragon::Crystal::from_nbt(&tag, 0) {
            c.time = super::dragon::Crystal::initial_time(c.position, self.clock.still());
            // EndCrystal's constructor takes an id from the
            // entity counter.
            self.next_entity += 1;
            c.id = self.next_entity;
            if let Some(state) = transferred {
                self.adopt_transferred_entity_state(c.id, state);
            }
            self.restore_portal_cooldown(c.id, &tag);
            self.remember_tags(c.id, &tag);
            self.remember_uuid(c.id, uuid, &tag);
            self.crystals.push(c);
        }
    }

    /// A saved item frame.
    pub(super) fn load_item_frame(&mut self, tag: Tag, uuid: Option<[i32; 4]>) {
        self.load_item_frame_transferred(tag, uuid, None)
    }
    pub(super) fn load_item_frame_transferred(
        &mut self,
        tag: Tag,
        uuid: Option<[i32; 4]>,
        transferred: Option<super::entity_initialization::TransferredEntityState>,
    ) {
        self.next_entity += 1;
        if let Some(mut f) = loaded_pass::decode_disk_entity(|| {
            entity_nbt::item_frame_from_nbt(&tag, self.next_entity)
        }) {
            let mut item = f.item.take();
            if let Some(stack) = item.as_mut() {
                self.clean_stack(stack);
            }
            f.set_item(item);
            self.play_loaded_frame_add_item(&f);
            if let Some(state) = transferred {
                self.adopt_transferred_entity_state(f.id, state);
            }
            self.remember(f.id, uuid, tag);
            self.bind_saved_entity_attachments(f.id, &mut f.attachment_lifetime);
            self.item_frames.push(f);
        }
    }

    /// A saved cushion.
    pub(super) fn load_cushion(&mut self, tag: Tag, uuid: Option<[i32; 4]>) {
        self.load_cushion_transferred(tag, uuid, None)
    }
    pub(super) fn load_cushion_transferred(
        &mut self,
        tag: Tag,
        uuid: Option<[i32; 4]>,
        transferred: Option<super::entity_initialization::TransferredEntityState>,
    ) {
        self.next_entity += 1;
        if let Some(c) = entity_nbt::cushion_from_nbt(&tag, self.next_entity) {
            if let Some(state) = transferred {
                self.adopt_transferred_entity_state(c.id, state);
            }
            self.remember(c.id, uuid, tag);
            self.cushions.push(c);
        }
    }

    /// A saved painting, or its compound when its block position is unreadable.
    pub(super) fn load_painting(&mut self, tag: Tag, uuid: Option<[i32; 4]>, key: ChunkKey) {
        self.load_painting_transferred(tag, uuid, key, None)
    }
    pub(super) fn load_painting_transferred(
        &mut self,
        tag: Tag,
        uuid: Option<[i32; 4]>,
        key: ChunkKey,
        transferred: Option<super::entity_initialization::TransferredEntityState>,
    ) {
        // Painting.readAdditionalSaveData: a `variant` that does not resolve
        // leaves Painting.defineSynchedData's VariantUtils.getAny in place.
        if let Some((pos, facing, variant)) = entity_nbt::painting_from_nbt(&tag)
            && let Some(v) = self
                .painting_variants()
                .saved_or_default(variant.as_deref())
        {
            self.next_entity += 1;
            let id = self.next_entity;
            if let Some(state) = transferred {
                self.adopt_transferred_entity_state(id, state);
            }
            self.remember(id, uuid, tag);
            let mut painting = horizon_client::entities::Painting {
                attachment_lifetime: Default::default(),
                join: Default::default(),
                id,
                pos,
                facing,
                variant: v.id,
                width: v.width,
                height: v.height,
                check_interval: 0,
                size_answer: None,
            };
            self.bind_saved_entity_attachments(id, &mut painting.attachment_lifetime);
            self.paintings.push(painting);
        } else {
            self.persist.unknown.entry(key).or_default().push(tag);
        }
    }
    /// `Entity.load`: adopt the bounded TAG_LIST_CODEC input as a set
    /// (`this.tags.clear(); input.read("Tags", TAG_LIST_CODEC).ifPresent(this.tags::addAll)`,
    /// Entity.java:2230-2231, into the `Set<String> tags` of :286).
    /// Keep that adopted state in the retained compound for commands and saves.
    pub(in crate::game) fn normalize_loaded_mob_tags(tag: &mut Tag) {
        Self::normalize_loaded_tags(tag);
    }

    /// [`Self::normalize_loaded_mob_tags`] for every kind that keeps `Tags`, not
    /// only a mob: the same `Entity.load` set for a retained raw compound.
    pub(in crate::game) fn normalize_loaded_tags(tag: &mut Tag) {
        let Tag::Compound(raw) = tag else {
            return;
        };
        let Some(Tag::List(mut tags)) = raw.remove(&"Tags".into()) else {
            return;
        };
        tags.retain(|tag| matches!(tag, Tag::String(_)));
        tags.truncate(1024);
        // `entityTags` is a HashSet: deduplicated, and saved in its order.
        tags = horizon_client::fastutil_order::hash_set_order(tags, Tag::string_hash);
        if !tags.is_empty() {
            raw.insert("Tags".into(), Tag::List(tags));
        }
    }

    /// A saved mob and, under `Passengers`, the mobs riding it.
    pub(in crate::game) fn load_mob(&mut self, tag: Tag, mount: Option<u32>) -> Option<u32> {
        self.load_mob_transferred(tag, mount, None)
    }

    /// The UUIDs `spawn_entity_from_nbt` would add for `tag`, in
    /// `Entity.getSelfAndPassengers` order: the root's, then those of the
    /// riders its loader takes, read as the loaders read them (a malformed
    /// UUID is none). Passengers the loaders keep unloaded have none here.
    pub(in crate::game) fn summon_tree_uuids(&mut self, tag: &Tag) -> Vec<[i32; 4]> {
        self.load_entity_types();
        let mut uuids: Vec<[i32; 4]> = entity_nbt::uuid(tag).into_iter().collect();
        self.rider_uuids(tag, &mut uuids);
        uuids
    }
    fn rider_uuids(&self, tag: &Tag, uuids: &mut Vec<[i32; 4]>) {
        if !self.saved_vehicle_accepts(tag) {
            return;
        }
        for p in entity_nbt::riders(tag).filter(|p| self.passenger_creatable(p)) {
            uuids.extend(entity_nbt::uuid(p));
            self.rider_uuids(p, uuids);
        }
    }

    /// `Entity.saveWithoutId`: a passenger stores its vehicle's X/Z and its own Y.
    pub(in crate::game) fn put_saved_passenger_position(
        &self,
        tag: &mut Tag,
        target: super::commands::Target,
    ) {
        if let Some([x, z]) = self.saved_passenger_horizontal_position(target)
            && let Tag::Compound(compound) = tag
            && let Some(Tag::List(position)) = compound.get_mut(&"Pos".into())
            && let [pos_x, _, pos_z] = position.as_mut_slice()
        {
            *pos_x = Tag::Double(x.to_bits());
            *pos_z = Tag::Double(z.to_bits());
        }
    }

    fn saved_passenger_horizontal_position(
        &self,
        target: super::commands::Target,
    ) -> Option<[f64; 2]> {
        // Live queries skip a killed rider that is still on its mount, but the mount saves it.
        let vehicle = self.passenger_vehicle_target(target).or_else(|| {
            let rider = super::native_entities::target_id(target)?;
            let parent = self.passenger_object_vehicle(rider)?;
            self.level_entity(parent as i32)
        })?;
        let [x, _, z] = self.target_position(vehicle)?;
        Some([x, z])
    }

    /// `Entity.shouldBeSaved`: serialize the ordered object graph once per rider.
    /// Slots retain mixed-kind load order; mob mounts also retain off-level objects.
    pub(in crate::game) fn put_mob_passengers(&mut self, tag: &mut Tag, id: u32) {
        let slots = self.ordered_passenger_slots(id);
        self.put_passenger_slots(tag, slots);
    }

    /// The riders of `slots`, in that order, under `Passengers`.
    pub(in crate::game) fn put_passenger_slots(
        &mut self,
        tag: &mut Tag,
        slots: Vec<PassengerSlot>,
    ) {
        let mut riders = Vec::new();
        for slot in slots {
            match slot {
                PassengerSlot::Live(rider_id) => {
                    if let Some(object) = self.mob_object_slot(rider_id) {
                        riders.push(self.mob_object_tree_nbt(object));
                    } else if let Some(body) = self.saved_passenger_body(rider_id) {
                        riders.push(body);
                    }
                }
                PassengerSlot::Saved(saved_tag) => {
                    if entity_nbt::kind(&saved_tag)
                        .is_none_or(|kind| super::spawner::entity_type_saves(&kind))
                    {
                        riders.push(saved_tag);
                    }
                }
            }
        }
        add_passengers(tag, riders);
    }

    /// Read an unsimulated entity without assigning it a new identity. An eye of ender's
    /// item is set in `tag`, the compound the entity is kept with.
    pub(super) fn other_from_nbt(
        tag: &mut Tag,
        id: u32,
        kind: &str,
    ) -> Option<super::commands::OtherEntity> {
        let mut position = entity_nbt::position(tag)?;
        // `Entity.load` clamps Motion on every type, the ones kept as tags too.
        if let Tag::Compound(c) = tag
            && c.contains_key(&"Motion".into())
        {
            let m = entity_nbt::loaded_motion(&Tag::Compound(c.clone()));
            c.insert(
                "Motion".into(),
                Tag::List([m.x, m.y, m.z].map(|v| Tag::Double(v.to_bits())).to_vec()),
            );
        }
        let item_transformation = (kind == "minecraft:item_display")
            .then(|| ItemDisplayTransformation::from_tag(tag.get("transformation")))
            .flatten();
        let knot_check = (kind == "minecraft:leash_knot").then_some(0);
        if knot_check.is_some() {
            // BlockAttachedEntity.setPos -> LeashFenceKnotEntity.recalculateBoundingBox.
            let block = BlockPos::containing(position);
            position =
                horizon_client::mobs::leash::knot_state([block.x, block.y, block.z]).position;
        }
        let interaction = super::interactions::is_interaction(kind)
            .then(|| super::interactions::InteractionState::from_tag(tag));
        let rotation = entity_nbt::loaded_rotation(tag);
        Some(super::commands::OtherEntity {
            attachment_lifetime: Default::default(),
            join: Default::default(),
            id,
            kind: kind.to_owned(),
            position,
            yaw: rotation[0],
            pitch: rotation[1],
            item_transformation,
            interaction,
            knot_check,
            eye: (kind == "minecraft:eye_of_ender").then(|| super::end::SummonedEye::load(tag)),
        })
    }

    /// An entity of a type Horizon does not simulate, kept as its compound.
    fn load_other(&mut self, tag: Tag, kind: &str) -> Option<u32> {
        self.load_other_transferred(tag, kind, None)
    }
    pub(super) fn load_other_transferred(
        &mut self,
        mut tag: Tag,
        kind: &str,
        transferred: Option<super::entity_initialization::TransferredEntityState>,
    ) -> Option<u32> {
        // A missing mod's record is opaque, not a vanilla fallback entity to normalize.
        let quarantined = super::general::quarantined_kind(kind).then(|| tag.clone());
        strip_finalize(&mut tag);
        let id = self.next_entity + 1;
        let other = Self::other_from_nbt(&mut tag, id, kind)?;
        if other.eye.is_some() {
            // `EyeOfEnder.readAdditionalSaveData` reads `Item` through `ItemStack.CODEC`.
            self.clean_saved_stack(&mut tag, "Item");
        }
        self.next_entity = id;
        let uuid = with_constructor_uuid(entity_nbt::uuid(&tag));
        if let Some(state) = transferred {
            self.adopt_transferred_entity_state(id, state);
        }
        self.remember(id, uuid, tag);
        if let Some(original) = quarantined {
            self.persist.raw.insert(id, original);
        }
        self.others.push(other);
        // `TextDisplay.readAdditionalSaveData`: a loaded text display's
        // saved text resolves once, against the display itself.
        self.resolve_loaded_text_display(id, kind);
        Some(id)
    }
    /// The compound of an entity Horizon does not simulate, with its current
    /// position, rotation and UUID.
    pub(super) fn other_to_nbt(&self, o: &super::commands::OtherEntity, uuid: [i32; 4]) -> Tag {
        let mut tag = self
            .persist
            .raw
            .get(&o.id)
            .cloned()
            .unwrap_or_else(|| Tag::Compound(Default::default()));
        if let Tag::Compound(c) = &mut tag {
            // Display.addAdditionalSaveData omits the transient start delay.
            if matches!(
                o.kind.as_str(),
                "minecraft:block_display" | "minecraft:item_display" | "minecraft:text_display"
            ) {
                c.remove(&"start_interpolation".into());
            }
            c.insert("id".into(), Tag::String(o.kind.as_str().into()));
            c.insert(
                "Pos".into(),
                Tag::List(
                    [o.position.x, o.position.y, o.position.z]
                        .map(|v| Tag::Double(v.to_bits()))
                        .to_vec(),
                ),
            );
            c.insert(
                "Rotation".into(),
                Tag::List(vec![
                    Tag::Float(o.yaw.to_bits()),
                    Tag::Float(o.pitch.to_bits()),
                ]),
            );
            c.insert("UUID".into(), Tag::IntArray(uuid.to_vec()));
        }
        let display = matches!(
            o.kind.as_str(),
            "minecraft:text_display" | "minecraft:block_display" | "minecraft:item_display"
        );
        if display || super::interactions::is_interaction(&o.kind) {
            write_static_entity_fields(&mut tag);
        }
        if display {
            self.write_display_nbt(o, &mut tag);
        }
        if let Some(state) = &o.interaction
            && let Tag::Compound(fields) = &mut tag
        {
            state.write(fields);
        }
        if let Some(eye) = o.eye
            && let Tag::Compound(c) = &mut tag
        {
            // Entity.saveWithoutId: the live motion and the fire ticks.
            let m = eye.motion;
            c.insert(
                "Motion".into(),
                Tag::List([m.x, m.y, m.z].map(|v| Tag::Double(v.to_bits())).to_vec()),
            );
            c.entry("Fire".into()).or_insert(Tag::Short(0));
        }
        // Marker, LeashFenceKnotEntity and EyeOfEnder still use
        // Entity.saveWithoutId's common fields, which their own saves leave out.
        if o.eye.is_some()
            || matches!(
                o.kind.as_str(),
                "minecraft:marker" | "marker" | "minecraft:leash_knot"
            )
        {
            entity_nbt::fill_common_defaults(&mut tag);
        }
        with_raw(tag, None) // Entity.saveWithoutId's flags, as booleans.
    }
    /// `Entity.getVehicle` of entity `id`: the mob, boat or minecart a mob
    /// rides (only a mob rides another entity here).
    fn vehicle_of(&self, id: u32) -> Option<u32> {
        // A mob rider: its mount, when the vehicle is still an object of the level (the
        // object memory also holds riders refused residency).
        if let Some(mob) = self.mob_object(id) {
            let v = mob.extra.mount?;
            let there = self.mob_object(v).is_some()
                || self.boat_object(v).is_some()
                || self.cart_object(v).is_some()
                || self.passenger_present(v);
            return there.then_some(v);
        }
        // A rider of any other kind: the vehicle whose slots name it.
        self.passenger_vehicle(id)
    }
    pub(super) fn no_save_general(&self, id: u32) -> bool {
        if let Some(index) = self.save_index() {
            return index.is_no_save_general(id);
        }
        self.resident_entities
            .general
            .rows
            .iter()
            .find(|r| r.id == id)
            .is_some_and(|row| {
                crate::game::general::general_type_catalog().save_policy(row.type_slot)
                    == mod_api::GeneralSavePolicy::NoSave
            })
    }

    /// The save-time mount of `id`: matches `save_mob`'s root-vehicle rule so a mob riding a
    /// `GeneralSavePolicy::NoSave` general row is still accounted for as its own chunk root.
    pub(super) fn save_vehicle_of(&self, id: u32) -> Option<u32> {
        let vehicle = self.passenger_object_vehicle(id)?;
        (!self.no_save_general(vehicle)).then_some(vehicle)
    }
    /// The actual root, using the existing per-kind data writers.
    pub(super) fn vehicle_tree_nbt(&mut self, root: u32) -> Option<Tag> {
        if let Some(object) = self.mob_object_slot(root) {
            return Some(self.mob_object_tree_nbt(object));
        }
        if self.boat_object(root).is_some() {
            if !self.persist.off_level.contains_key(&root)
                && !self.resident_source_target_visible(
                    self.dim.key(),
                    super::commands::Target::Boat(root),
                )
            {
                return None;
            }
            let mut tag = self.boat_object_nbt(root)?;
            self.put_mob_passengers(&mut tag, root);
            write_attachments(&mut tag, root, &self.entity_attachments);
            return Some(tag);
        }
        if self.cart_object(root).is_some() {
            if !self.persist.off_level.contains_key(&root)
                && !self.resident_source_target_visible(
                    self.dim.key(),
                    super::commands::Target::Cart(root),
                )
            {
                return None;
            }
            let uuid = self.uuid_for(root);
            let c = self.cart_object(root)?;
            let mut tag = c.to_nbt(uuid, self.persist.raw.get(&root));
            self.put_mob_passengers(&mut tag, root);
            write_attachments(&mut tag, root, &self.entity_attachments);
            return Some(tag);
        }
        // Any other kind of root vehicle, with its passengers.
        self.saved_passenger_body(root)
    }
    /// `ServerPlayer.saveParentVehicle`: a player riding `vehicle` saves
    /// RootVehicle {Attach: that mount's UUID, Entity: the root vehicle with
    /// its passengers}, only while it is the root's one player passenger
    /// (`Entity.hasExactlyOnePlayerPassenger`); `others` are the vehicles the
    /// other players in the level ride. With the root and the mount's UUID.
    pub(super) fn parent_vehicle_tag(
        &mut self,
        vehicle: Option<u32>,
        others: &[u32],
    ) -> Option<(Tag, u32, [i32; 4])> {
        let vehicle = vehicle?;
        let root = parent_vehicle_root(vehicle, others, |id| self.vehicle_of(id))?;
        // A root vehicle a mod kept out of the saves (`entity_set_saved`) is not in the
        // rider's file either, or it would come back with the player.
        if self.persist.unsaved.contains(&root) {
            return None;
        }
        let entity = self.vehicle_tree_nbt(root)?;
        let attach = self.uuid_for(vehicle);
        Some((root_vehicle_tag(attach, entity), root, attach))
    }
    /// Every entity of the vehicle tree at `root`: the mobs `put_mob_passengers`
    /// saves under each vehicle, and the riders of other kinds the slots name.
    fn vehicle_tree_ids(&self, root: u32) -> Vec<u32> {
        let mounts: Vec<(u32, Option<u32>)> = self
            .mob_objects()
            .filter(|m| !m.removed)
            .map(|m| (m.id, m.extra.mount))
            .collect();
        let mut gone = vehicle_tree(root, &mounts);
        for id in self.passenger_tree(root) {
            if !gone.contains(&id) {
                gone.push(id);
            }
        }
        gone
    }
    /// `PlayerList.remove`: the root vehicle and its passengers leave the
    /// world with the player (`setRemoved(UNLOADED_WITH_PLAYER)`).
    pub(super) fn remove_vehicle_tree(&mut self, root: u32) {
        self.remove_vehicle_tree_for(root, mod_api::LeaveReason::UnloadedWithPlayer);
    }
    /// The vehicle tree at `root` leaves the level for `reason`.
    pub(super) fn remove_vehicle_tree_for(&mut self, root: u32, reason: mod_api::LeaveReason) {
        let gone = self.vehicle_tree_ids(root);
        for &id in &gone {
            self.note_leave(id, reason, None);
        }
        self.mobs.retain(|m| !gone.contains(&m.id));
        self.persist.off_level.retain(|id, _| !gone.contains(id));
        for &id in &gone {
            self.release_vehicle_container(id);
        }
        self.boats.retain(|b| !gone.contains(&b.id));
        self.carts.retain(|c| !gone.contains(&c.id));
        // Entities of the other kinds, the slots and the links of the whole tree.
        self.discard_passenger_entities(&gone);
        for g in gone {
            self.forget_entity(g);
        }
    }
    /// The vehicle with this UUID, among the ones in the world.
    pub(super) fn vehicle_by_uuid(&self, uuid: [i32; 4]) -> Option<u32> {
        if let Some(index) = self.save_index()
            && let Some(id) = index.only_with_uuid(self, uuid)
        {
            let vehicle = index.has_unremoved_mob(id)
                || (index.has_boat(id)
                    && self.resident_source_target_visible(
                        self.dim.key(),
                        super::commands::Target::Boat(id),
                    ))
                || (index.has_cart(id)
                    && self.resident_source_target_visible(
                        self.dim.key(),
                        super::commands::Target::Cart(id),
                    ))
                || (!(index.mob_first(id).is_some() || index.has_boat(id) || index.has_cart(id))
                    && self.passenger_present(id));
            return vehicle.then_some(id);
        }
        self.persist.uuids.iter().find_map(|(&id, &found)| {
            (found == uuid
                && (self.mobs.iter().any(|mob| mob.id == id && !mob.removed)
                    || (self.boats.iter().any(|boat| boat.id == id)
                        && self.resident_source_target_visible(
                            self.dim.key(),
                            super::commands::Target::Boat(id),
                        ))
                    || (self.carts.iter().any(|cart| cart.id == id)
                        && self.resident_source_target_visible(
                            self.dim.key(),
                            super::commands::Target::Cart(id),
                        ))
                    // A vehicle of another kind (an armor stand, a display...).
                    || (!(self.mobs.iter().any(|mob| mob.id == id)
                        || self.boats.iter().any(|boat| boat.id == id)
                        || self.carts.iter().any(|cart| cart.id == id))
                        && self.passenger_present(id))))
            .then_some(id)
        })
    }
    /// A vehicle already in the world that was restored from the player's file
    /// during this load (not any entity whose UUID is remembered).
    fn restored_vehicle(&self, uuid: [i32; 4]) -> Option<u32> {
        if !self.persist.restored.contains(&uuid) {
            return None;
        }
        self.vehicle_by_uuid(uuid)
    }
    /// Vanilla stores the root entity in the player's file, outside chunk entities.
    /// Keep the raw wrapper until attachment succeeds, including unsupported trees.
    pub(super) fn restore_saved_vehicle(
        &mut self,
        uuid: [i32; 4],
        raw: Option<&Tag>,
    ) -> SavedVehicle {
        self.restore_saved_vehicle_from(uuid, raw, None)
    }

    pub(super) fn restore_saved_vehicle_from(
        &mut self,
        uuid: [i32; 4],
        raw: Option<&Tag>,
        player: Option<u128>,
    ) -> SavedVehicle {
        if let Some(id) = self.vehicle_by_uuid(uuid) {
            return SavedVehicle::Restored(id);
        }
        let Some(mut tag) = raw
            .and_then(|raw| raw.get("RootVehicle"))
            .and_then(|vehicle| vehicle.get("Entity"))
            .cloned()
        else {
            return SavedVehicle::Retry;
        };
        let Some(root_uuid) = entity_nbt::uuid(&tag) else {
            return SavedVehicle::Retry;
        };
        self.load_entity_types();
        if !self.passenger_creatable(&tag) {
            return SavedVehicle::Retry;
        }
        let mut spawned = false;
        if self.vehicle_by_uuid(root_uuid).is_none() {
            let Some(at) = entity_nbt::position(&tag) else {
                return SavedVehicle::Retry;
            };
            let key = (
                (at.x.floor() as i32).div_euclid(16),
                (at.z.floor() as i32).div_euclid(16),
            );
            let imported = player.and_then(|player| {
                let observer = self.lan.as_ref()?.hub.provenance_host()?;
                let max = |stack: &horizon_client::items::ItemStack| {
                    stack.max_stack_size(world_items!(self))
                };
                let mut view = observer.snapshot(&max);
                view.saved_vehicle_tree(&mut tag);
                Some((player, view.finish()))
            });
            self.persist.restored.insert(root_uuid);
            let batch = self.world.loaded_entities.len();
            self.world.queue_entity_nbt(key, vec![tag]);
            self.spawn_loaded_entities_with_restore(imported.as_ref().map(|(player, held)| {
                loaded_pass::VehicleRestore {
                    batch,
                    player: *player,
                    imported: held,
                }
            }));
            spawned = true;
        }
        self.persist.restored.insert(uuid);
        match self.vehicle_by_uuid(uuid) {
            Some(id) => SavedVehicle::Restored(id),
            // `ServerPlayer.loadAndSpawnParentVehicle`: the Attach UUID is in
            // neither the root vehicle nor its indirect passengers (its type
            // failed to spawn), so the tree this restore spawned is discarded
            // and the player does not ride. A tree that was already in the
            // world is not this restore's to discard: it may yet gain its
            // Attach when its passengers load, so it is retried instead.
            None if spawned => match self.vehicle_by_uuid(root_uuid) {
                Some(root_id) => {
                    // Vanilla's `discard()` destroys the tree: its scores and
                    // teams leave with it. Notify before `remove_vehicle_tree`
                    // forgets the UUIDs, or the destruction sweep (which only
                    // sees retained UUIDs) can no longer clear them. Logout
                    // unloading keeps the unload semantics and retains them.
                    for id in self.vehicle_tree_ids(root_id) {
                        self.score_destroyed_vehicle_once(id);
                    }
                    self.remove_vehicle_tree_for(root_id, mod_api::LeaveReason::Discarded);
                    SavedVehicle::Discarded
                }
                None => SavedVehicle::Retry,
            },
            None => SavedVehicle::Retry,
        }
    }
    /// `ServerPlayer.loadAndSpawnParentVehicle`: the ride the player's file
    /// names, once the vehicle is in the world.
    pub(super) fn restore_root_vehicle(&mut self) {
        if self.serving.is_some()
            || self.options.dedicated.is_some()
            || self.riding.is_some()
            || self.player.is_none()
        {
            return;
        }
        let Some(uuid) = self.pending_vehicle else {
            return;
        };
        let raw = self.level.player_extra.clone();
        let id = match self.restore_saved_vehicle(uuid, raw.as_ref()) {
            SavedVehicle::Restored(id) => Some(id),
            // The spawned tree was discarded for want of its Attach: the
            // file's ride is gone, not pending a retry that respawns it.
            SavedVehicle::Discarded => None,
            SavedVehicle::Retry => return,
        };
        if let Some(Tag::Compound(p)) = &mut self.level.player_extra {
            p.remove(&"RootVehicle".into());
        }
        self.pending_vehicle = None;
        self.riding = id;
    }
    /// A mob's entity tag with the mobs riding it under `Passengers`.
    pub(in crate::game) fn mob_tree_nbt(&mut self, i: usize) -> Tag {
        self.mob_object_tree_nbt(MobObject::Resident(i))
    }
    /// Forget an entity that left the world (its UUID and loaded compound).
    pub(super) fn forget_entity(&mut self, id: u32) {
        self.persist.uuids.remove(&id);
        self.persist.score_destroyed.remove(&id);
        self.forget_entity_initialization(mod_api::Holder::Entity(id));
        self.entity_attachments.remove(&id);
        self.persist.raw.remove(&id);
        self.persist.custom.remove(&id);
        self.persist.no_physics.remove(&id);
        self.persist.unsaved.remove(&id);
        self.last_hurt_by_player.remove(&id);
    }
    /// Detach a travelling entity without discarding its in-memory attachments.
    pub(super) fn detach_entity(&mut self, id: u32) {
        self.persist.score_destroyed.remove(&id);
        self.preserve_hurt_by_uuid_on_departure(id);
        self.persist.raw.remove(&id);
        self.last_hurt_by_player.remove(&id);
    }
    /// The compound a crystal or the dragon was loaded with, found again by type
    /// and position.
    pub(super) fn persist_anon(&self, kind: &str, p: Vec3) -> Option<&Tag> {
        self.persist
            .anon
            .get(&anon_key(kind, p))
            .map(|(_, raw)| raw)
    }
    /// The compound an entity was loaded with (and commands have edited).
    pub(super) fn persist_raw(&self, id: u32) -> Option<&Tag> {
        self.persist.raw.get(&id)
    }
    /// An entity Horizon keeps no compound for (orbs, projectiles, the
    /// crystals and the dragon) still keeps its `Tags`, by entity id, so
    /// `@e[tag=]`, `/tag` and `/data get` see them, and the `Item` a
    /// fireball or a thrown item projectile was loaded with.
    pub(super) fn remember_tags(&mut self, id: u32, tag: &Tag) {
        let mut map = horizon_core::nbt::Compound::new();
        if let Some(tags @ Tag::List(_)) = tag.get("Tags") {
            map.insert("Tags".into(), tags.clone());
        }
        if let Some(item @ Tag::Compound(_)) = tag.get("Item") {
            map.insert("Item".into(), item.clone());
        }
        if let Some(data @ Tag::Compound(fields)) = tag.get("data")
            && !fields.is_empty()
        {
            map.insert("data".into(), data.clone());
        }
        // Entity.saveWithoutId's optional fields Horizon models nowhere for
        // these entities, kept as loaded (written only when set).
        for key in [
            "Silent",
            "Glowing",
            "HasVisualFire",
            "Invulnerable",
            "CustomName",
            "CustomNameVisible",
        ] {
            if let Some(v) = tag.get(key) {
                map.insert(key.into(), v.clone());
            }
        }
        // `Entity.saveWithoutId` writes `TicksFrozen` only while it is positive,
        // and only a `LivingEntity` thaws, so these entities keep it unchanged.
        // Read as an int (`NumericTag.intValue`) and written back as one, whatever tag type was loaded.
        if let Some(ticks) = horizon_client::save::number(tag.get("TicksFrozen"))
            && ticks as i32 > 0
        {
            map.insert("TicksFrozen".into(), Tag::Int(ticks as i32));
        }
        if !map.is_empty() {
            let mut kept = Tag::Compound(map);
            Self::normalize_loaded_tags(&mut kept);
            self.persist.raw.insert(id, kept);
        }
    }
    /// `Entity.isSilent`: mobs model it directly; other entities retain it
    /// in their saved fields, including command changes to `Silent`.
    pub(super) fn entity_silent(&self, id: u32) -> bool {
        self.mobs.iter().find(|m| m.id == id).map_or_else(
            || {
                self.persist
                    .raw
                    .get(&id)
                    .is_some_and(|tag| horizon_client::entity_nbt::flag(tag, "Silent"))
            },
            |m| m.silent,
        )
    }
    /// The `Tags` of the projectile `add_projectile` just pushed.
    fn remember_last_projectile_tags(&mut self, tag: &Tag) {
        if let Some(id) = self.creatures.projectiles.last().map(|p| p.id) {
            self.remember_tags(id, tag);
        }
    }
    fn remember(&mut self, id: u32, uuid: Option<[i32; 4]>, mut tag: Tag) {
        self.restore_portal_cooldown(id, &tag);
        self.remember_uuid(id, uuid, &tag);
        // `Team` is read, never written: the team keeps its members itself.
        if let Tag::Compound(c) = &mut tag {
            c.remove(&"Team".into());
        }
        Self::normalize_loaded_tags(&mut tag);
        if self.save.provenance_on() {
            horizon_client::save::strip_provenance(&mut tag);
        }
        self.persist.raw.insert(id, tag);
    }
    /// The UUID entity `id` was loaded with, and the attachments `tag` saved under it.
    pub(super) fn remember_uuid(&mut self, id: u32, uuid: Option<[i32; 4]>, tag: &Tag) {
        if let Some(u) = uuid {
            self.persist.uuids.insert(id, u);
        }
        // `EntityType.create` then `Entity.load`: the constructing listeners set their
        // values first and the saved attachments are read over them. An entity whose map
        // is already live (told before) keeps it, as before.
        let live = self.entity_attachments.contains_key(&id);
        if let Some(kind) = text(tag.get("id")) {
            self.initialize_entity(mod_api::Holder::Entity(id), &kind);
        }
        read_attachments(tag, id, &mut self.entity_attachments, live);
        self.join_saved_team(id, tag);
    }
    fn join_saved_team(&mut self, id: u32, tag: &Tag) {
        if tag.get("Team").is_some() {
            let name = uuid_text(self.uuid_for(id));
            join_saved_team(&mut self.score.board, &name, tag);
        }
    }
    /// The entity a UUID read back from a save names, while it is in the level:
    /// the player, or a mob loaded or saved with that UUID. `None` for nothing
    /// loaded (an entity that is not here, or one `Who` cannot carry) - never
    /// some other entity as a stand-in.
    pub(super) fn who_by_uuid(&self, uuid: [i32; 4]) -> Option<Who> {
        let player = if self.player.is_some() {
            self.level.player_uuid
        } else {
            None
        };
        entity_nbt::who_by_uuid(&self.persist.uuids, &self.mobs, player, uuid)
    }
    /// The mob that was loaded or saved with a UUID.
    pub(super) fn mob_by_uuid(&self, uuid: [i32; 4]) -> Option<u32> {
        match self.who_by_uuid(uuid) {
            Some(Who::Mob(id)) => Some(id),
            _ => None,
        }
    }
    /// A mob's UUID, made up for new ones.
    pub(super) fn mob_uuid(&mut self, id: u32) -> [i32; 4] {
        self.uuid_for(id)
    }
    pub(super) fn uuid_for(&mut self, id: u32) -> [i32; 4] {
        if let Some(uuid) = self.known_resident_entity_uuid_at(self.dim.key(), id) {
            return uuid;
        }
        self.persist.uuids.get_or_insert_with(id, random_uuid)
    }
    /// `BlockState.CODEC`: a block name or `{id, properties}` (or legacy `{Name, Properties}`).
    pub(super) fn state_from_nbt(&self, tag: &Tag) -> Option<BlockStateId> {
        entity_nbt::state_from_nbt(&self.pack.assets.registry, tag)
    }
    pub(in crate::game) fn state_to_nbt(&self, state: BlockStateId) -> Tag {
        entity_nbt::state_to_nbt(&self.pack.assets.registry, state)
    }
    pub(super) fn collect_entity_provenance(
        &mut self,
        keys: &HashSet<ChunkKey>,
    ) -> Option<EntityCensus> {
        use horizon_client::{items::ItemStack, lan::provenance::dimension_id};
        use horizon_core::provenance::{Location, Place};

        if !self.lan.as_ref()?.hub.provenance_on() {
            return None;
        }
        let dim = dimension_id(self.dim.id());
        let mut owners = HashMap::new();
        let chunks = &self.world.chunks;
        let mut add = |id, at| {
            // Saved under its stored chunk, as the entity itself is.
            let key = chunks.canonical(chunk_of(at));
            if keys.contains(&key) {
                owners.insert(id, key);
            }
        };
        for item in &self.dropped {
            if item.pickup_delay != 32767 || item.age != 5999 {
                add(item.id, item.position);
            }
        }
        for frame in &self.item_frames {
            let (lo, hi) = frame.bounds();
            add(
                frame.id,
                Vec3::new(
                    (lo[0] + hi[0]) * 0.5,
                    (lo[1] + hi[1]) * 0.5,
                    (lo[2] + hi[2]) * 0.5,
                ),
            );
        }
        for stand in &self.armor_stands {
            add(stand.id, stand.position);
        }
        for boat in &self.boats {
            add(boat.id, boat.position);
        }
        for cart in &self.carts {
            add(cart.id, cart.position);
        }
        for mob in &self.mobs {
            if !mob.removed {
                add(mob.id, mob.position);
            }
        }
        let locations: HashMap<_, _> = owners
            .into_iter()
            .map(|(id, key)| (id, (key, self.provenance_entity_uuid(id))))
            .collect();
        let mut holders: HashMap<_, Vec<(Location, &mut ItemStack)>> = HashMap::new();
        let mut add = |id, slot, stack| {
            if let Some(&(key, uuid)) = locations.get(&id) {
                holders
                    .entry(key)
                    .or_default()
                    .push((Location::Entity { uuid, slot }, stack));
            }
        };
        for item in self.dropped.iter_mut() {
            add(item.id, 0, &mut item.stack);
        }
        for frame in self.item_frames.iter_mut() {
            if let Some(item) = frame.item.as_mut() {
                add(frame.id, 0, item);
            }
        }
        for stand in self.armor_stands.iter_mut() {
            for (slot, item) in stand.equipment.stacks_mut() {
                add(stand.id, slot as u16, item);
            }
        }
        let mut boats: HashMap<_, Vec<_>> = HashMap::new();
        for (index, boat) in self.boats.iter().enumerate() {
            if let Some(&(key, uuid)) = locations.get(&boat.id) {
                boats.entry(key).or_default().push((index, uuid));
            }
        }
        let mut carts: HashMap<_, Vec<_>> = HashMap::new();
        for (index, cart) in self.carts.iter().enumerate() {
            if let Some(&(key, uuid)) = locations.get(&cart.id) {
                carts.entry(key).or_default().push((index, uuid));
            }
        }
        for mob in self.mobs.iter_mut() {
            let id = mob.id;
            let species = mob.species();
            let extra = &mut mob.extra;
            for (slot, item) in extra.equipment.stacks_mut() {
                add(id, slot as u16, item);
            }
            for (slot, item) in extra.items.iter_mut().enumerate() {
                if let Some(item) = item {
                    add(id, 256 + slot as u16, item);
                }
            }
            let held = |(_, item): &(usize, &mut ItemStack)| item.count > 0;
            for (slot, item) in extra.inventory.iter_mut().enumerate().filter(held) {
                add(id, 512 + slot as u16, item);
            }
            if species == crate::mobs::Species::Villager
                && let Some(ext) = extra.villager.as_mut()
            {
                for (slot, item) in ext.inventory.iter_mut().enumerate().filter(held) {
                    add(id, 512 + slot as u16, item);
                }
            }
            if species == crate::mobs::Species::Allay
                && let Some(item) = extra
                    .allay
                    .as_mut()
                    .and_then(|state| state.inventory.as_mut())
            {
                add(id, 512, item);
            }
        }
        let max =
            |stack: &horizon_client::items::ItemStack| stack.max_stack_size(world_items!(self));
        let mut host = self.lan.as_mut()?.hub.provenance_host_mut()?;
        Some(
            keys.iter()
                .map(|&(cx, cz)| {
                    let mut view = host.census_view(&max);
                    for (at, stack) in holders.remove(&(cx, cz)).into_iter().flatten() {
                        view.stack(at, stack);
                    }
                    let mut container = |uuid, items: &mut [Option<ItemStack>]| {
                        for (slot, stack) in items.iter_mut().enumerate() {
                            view.slot(
                                Location::Entity {
                                    uuid,
                                    slot: slot as u16,
                                },
                                stack,
                            );
                        }
                    };
                    for (index, uuid) in boats.remove(&(cx, cz)).into_iter().flatten() {
                        self.boats
                            .update(index, |boat| container(uuid, &mut boat.items));
                    }
                    for (index, uuid) in carts.remove(&(cx, cz)).into_iter().flatten() {
                        self.carts
                            .update(index, |cart| container(uuid, &mut cart.items));
                    }
                    (Place::EntityChunk { dim, cx, cz }, view.finish())
                })
                .collect(),
        )
    }

    /// Provenance for unheld chunks written on a terminal save: their final merged entity
    /// records include both live entities and existing on-disk entities the merge kept.
    fn collect_limbo_entity_provenance(
        &mut self,
        chunks: &mut [((i32, i32), Vec<Tag>)],
        extra_unheld: &HashSet<(i32, i32)>,
    ) -> Option<HashMap<(i32, i32), Vec<horizon_core::provenance::Held>>> {
        let max =
            |stack: &horizon_client::items::ItemStack| stack.max_stack_size(world_items!(self));
        let mut host = self.lan.as_mut()?.hub.provenance_host_mut()?;
        let mut out = HashMap::new();
        for (key, tags) in chunks.iter_mut() {
            if !extra_unheld.contains(key) {
                continue;
            }
            let mut view = host.census_view(&max);
            for tag in tags.iter_mut() {
                view.saved_entity_tree(tag);
            }
            out.insert(*key, view.finish());
        }
        Some(out)
    }

    /// The entity NBT of every simulated entity in `keys`, plus the unknown
    /// entities kept for them. With `remove`, the entities leave the world
    /// (their chunks unload).
    pub(super) fn entity_chunks(
        &mut self,
        keys: &HashSet<(i32, i32)>,
        remove: bool,
    ) -> Vec<((i32, i32), Vec<Tag>)> {
        self.entity_chunks_inner(keys, remove, remove, None).0
    }

    /// The entities of this game that stand in the chunks `keys`, whoever has those, as they are written.
    pub(super) fn entity_trees_standing_in(
        &mut self,
        keys: &HashSet<ChunkKey>,
    ) -> Vec<(ChunkKey, Vec<Tag>)> {
        let active = self.save.provenance_on()
            || (self.lan.as_ref()).is_some_and(|host| host.hub.provenance_on());
        let (trees, _) = horizon_client::lan::provenance::maybe_disk_codec(active, || {
            self.with_save_index(|game| game.encode_entity_chunks(keys, false, false))
        });
        trees.into_iter().collect()
    }

    /// Like [`Game::entity_chunks`], also returning each entity id serialized into the returned
    /// chunk records (including passengers inside their root vehicles) mapped to its serialized
    /// root chunk.
    pub(super) fn entity_chunks_with_ids(
        &mut self,
        keys: &HashSet<(i32, i32)>,
        remove: bool,
    ) -> (
        Vec<((i32, i32), Vec<Tag>)>,
        horizon_client::fast_hash::FxHashMap<u32, (i32, i32)>,
    ) {
        self.entity_chunks_inner(keys, remove, true, None)
    }

    fn entity_chunks_inner(
        &mut self,
        keys: &HashSet<(i32, i32)>,
        remove: bool,
        collect_written_ids: bool,
        snapshot: Option<&mut horizon_client::save::EntitySnapshot>,
    ) -> (
        Vec<((i32, i32), Vec<Tag>)>,
        horizon_client::fast_hash::FxHashMap<u32, (i32, i32)>,
    ) {
        // Gate by live-region ownership (not `world.chunks` presence): a chunk owned by another
        // resident region has its entities there, so writing or removing from here would clobber them.
        let kept: HashSet<(i32, i32)>;
        let keys = if keys.iter().any(|&k| self.chunk_owned_by_other_region(k)) {
            kept = keys
                .iter()
                .copied()
                .filter(|&k| !self.chunk_owned_by_other_region(k))
                .collect();
            &kept
        } else {
            keys
        };
        let (out, written_ids, unload) = self.with_save_index(|game| {
            game.entity_chunks_inner_indexed(keys, remove, collect_written_ids)
        });
        if let Some((tree_ids, riders)) = unload {
            // Encoding may assign UUIDs. Capture those owners before the
            // unload sweep forgets both their UUID and their custom data.
            if let Some(snapshot) = snapshot {
                *snapshot = self.persist.entity_snapshot();
            }
            self.persist
                .unknown_custom
                .retain(|key, _| !keys.contains(key));
            self.unload_removed_entities(keys, &riders);
            self.discard_passenger_entities(&tree_ids);
        }
        (out, written_ids)
    }

    fn entity_chunks_inner_indexed(
        &mut self,
        keys: &HashSet<(i32, i32)>,
        remove: bool,
        collect_written_ids: bool,
    ) -> (
        Vec<((i32, i32), Vec<Tag>)>,
        horizon_client::fast_hash::FxHashMap<u32, (i32, i32)>,
        Option<(Vec<u32>, HashMap<u32, bool>)>,
    ) {
        // The save's own switch too: a panic in the network tick saves with the hub out.
        let active = self.save.provenance_on()
            || self
                .lan
                .as_ref()
                .is_some_and(|host| host.hub.provenance_on());
        let (out, written_ids) = horizon_client::lan::provenance::maybe_disk_codec(active, || {
            self.encode_entity_chunks(keys, remove, collect_written_ids)
        });
        if remove {
            // Remove the live trees after their disk snapshots are complete.
            let roots = out
                .values()
                .flatten()
                .filter_map(entity_nbt::uuid)
                .filter_map(|u| self.vehicle_by_uuid(u))
                .filter(|id| Some(*id) != self.riding);
            let mut tree_ids = Vec::new();
            for root in roots {
                for member in self.passenger_tree(root) {
                    if self.save_root(member) == root {
                        tree_ids.push(member);
                    }
                }
            }
            let riders = self.unloading_riders(keys, &written_ids);
            (
                out.into_iter().collect(),
                written_ids,
                Some((tree_ids, riders)),
            )
        } else {
            (out.into_iter().collect(), written_ids, None)
        }
    }

    fn encode_entity_chunks(
        &mut self,
        keys: &HashSet<ChunkKey>,
        remove: bool,
        collect_written_ids: bool,
    ) -> (
        HashMap<ChunkKey, Vec<Tag>>,
        horizon_client::fast_hash::FxHashMap<u32, ChunkKey>,
    ) {
        use horizon_client::join_seq::{JoinSeq, Joined};
        // Nothing leaves the level until the trees of the vehicles leaving are found: what rides what, and who has
        // which UUID, is read from one index meanwhile.
        // Each root with its id and join number, ordered once all are in.
        let mut roots: HashMap<(i32, i32), Vec<(u32, JoinSeq, Tag)>> = HashMap::new();
        // Every kind in `entity_lists!` saves itself (`Entity::save_nbt`).
        self.save_every_entity(keys, &mut roots);
        for d in self.dragon.iter() {
            let chunk = self.world.chunks.canonical(chunk_of(d.position));
            if !keys.contains(&chunk) {
                continue;
            }
            let uuid = saved_uuid(&self.persist, d.id);
            // The place alone may name another dragon's record.
            let raw = anon_raw(&self.persist, "minecraft:ender_dragon", d.position)
                .filter(|raw| entity_nbt::uuid(raw).is_none_or(|u| u == uuid));
            // The fields kept with it (`remember_tags`: Silent, Tags, a
            // name...) once it has flown from where it was loaded.
            let mut tag = with_raw(d.to_nbt(uuid, raw.as_ref()), self.persist.raw.get(&d.id));
            write_attachments(&mut tag, d.id, &self.entity_attachments);
            roots
                .entry(chunk)
                .or_default()
                .push((d.id, d.join_seq(), tag));
        }
        for c in &self.crystals {
            if keys.contains(&self.world.chunks.canonical(chunk_of(c.position))) {
                let mut tag = self.persist.crystal_tag(c);
                self.save_portal_cooldown(c.id, &mut tag);
                write_attachments(&mut tag, c.id, &self.entity_attachments);
                roots
                    .entry(self.world.chunks.canonical(chunk_of(c.position)))
                    .or_default()
                    .push((c.id, c.join_seq(), tag));
            }
        }
        for s in &self.ominous_spawners {
            let at = Vec3::new(s.position[0], s.position[1], s.position[2]);
            if keys.contains(&self.world.chunks.canonical(chunk_of(at))) {
                let mut tag = entity_nbt::ominous_item_spawner_to_nbt(
                    &s.item,
                    at,
                    s.spawn_item_after,
                    self.persist.uuids.get(&s.id).copied().unwrap_or(s.uuid),
                    s.raw.as_deref(),
                );
                write_attachments(&mut tag, s.id, &self.entity_attachments);
                roots
                    .entry(self.world.chunks.canonical(chunk_of(at)))
                    .or_default()
                    .push((s.id, s.join_seq(), tag));
            }
        }
        for f in &self.item_frames {
            let (lo, hi) = f.bounds();
            let at = Vec3::new(
                (lo[0] + hi[0]) / 2.0,
                (lo[1] + hi[1]) / 2.0,
                (lo[2] + hi[2]) / 2.0,
            );
            if keys.contains(&self.world.chunks.canonical(chunk_of(at))) {
                let uuid = self.saved_uuid_or_random(f.id);
                let mut tag = entity_nbt::item_frame_to_nbt(f, uuid, self.persist.raw.get(&f.id));
                write_attachments(&mut tag, f.id, &self.entity_attachments);
                roots
                    .entry(self.world.chunks.canonical(chunk_of(at)))
                    .or_default()
                    .push((f.id, f.join_seq(), tag));
            }
        }
        for c in &self.cushions {
            if keys.contains(&self.world.chunks.canonical(chunk_of(c.position))) {
                let mut tag = self.persist.cushion_tag(c);
                write_attachments(&mut tag, c.id, &self.entity_attachments);
                roots
                    .entry(self.world.chunks.canonical(chunk_of(c.position)))
                    .or_default()
                    .push((c.id, c.join_seq(), tag));
            }
        }
        for p in &self.paintings {
            let at = painting_center(p);
            if keys.contains(&self.world.chunks.canonical(chunk_of(at))) {
                let mut tag = self.persist.painting_tag(p);
                write_attachments(&mut tag, p.id, &self.entity_attachments);
                roots
                    .entry(self.world.chunks.canonical(chunk_of(at)))
                    .or_default()
                    .push((p.id, p.join_seq(), tag));
            }
        }
        for f in &self.fangs.list {
            let at = Vec3::new(f.pos[0], f.pos[1], f.pos[2]);
            if keys.contains(&self.world.chunks.canonical(chunk_of(at))) {
                let uuid = self.saved_uuid_or_random(f.id);
                let mut tag = self.fangs_to_nbt(f, uuid);
                write_attachments(&mut tag, f.id, &self.entity_attachments);
                roots
                    .entry(self.world.chunks.canonical(chunk_of(at)))
                    .or_default()
                    .push((f.id, f.join_seq(), tag));
            }
        }
        // `AreaEffectCloud.addAdditionalSaveData`: a lingering potion's cloud is
        // an entity of its chunk. A dragon's own breath carries no potion and
        // is not written.
        for c in &self.breath_clouds {
            let at = Vec3::new(c.at[0], c.at[1], c.at[2]);
            if c.potion.is_none() || !keys.contains(&self.world.chunks.canonical(chunk_of(at))) {
                continue;
            }
            let uuid = self.saved_uuid_or_random(c.id);
            let mut tag = super::potions::potion_cloud_to_nbt(c, uuid, self.persist.raw.get(&c.id));
            write_attachments(&mut tag, c.id, &self.entity_attachments);
            roots
                .entry(self.world.chunks.canonical(chunk_of(at)))
                .or_default()
                .push((c.id, c.join_seq(), tag));
        }
        for o in &self.others {
            // EntityType.noSave: Entity.getEncodeId is null, so the chunk never stores it.
            if keys.contains(&self.world.chunks.canonical(chunk_of(o.position)))
                && o.kind.as_str() != "minecraft:leash_knot"
            {
                let uuid = self.saved_uuid_or_random(o.id);
                let tag = if super::general::quarantined_kind(&o.kind)
                    && let Some(raw) = self.persist.raw.get(&o.id)
                {
                    raw.clone()
                } else {
                    let mut tag = self.other_to_nbt(o, uuid);
                    write_attachments(&mut tag, o.id, &self.entity_attachments);
                    tag
                };
                roots
                    .entry(self.world.chunks.canonical(chunk_of(o.position)))
                    .or_default()
                    .push((o.id, o.join_seq(), tag));
            }
        }
        // `PersistentEntitySectionManager.storeChunkSections`: section by
        // section, each in the order its entities joined it. An entity not
        // yet given an id is not a lookup member: its join stands in.
        let mut out: HashMap<(i32, i32), Vec<Tag>> =
            keys.iter().map(|k| (*k, Vec::new())).collect();
        let orb_entries: HashMap<_, _> = self
            .orbs
            .iter()
            .filter(|orb| keys.contains(&self.world.chunks.canonical(chunk_of(orb.position))))
            .map(|orb| (orb.join, orb.section_order))
            .collect();
        let item_entries: HashMap<_, _> = self
            .dropped
            .iter()
            .filter(|item| keys.contains(&self.world.chunks.canonical(chunk_of(item.position))))
            .map(|item| (item.join, item.section_order))
            .collect();
        {
            let admission = self.resident_entities.table.get_mut().admission_order();
            for tags in roots.values_mut() {
                tags.sort_by_cached_key(|(id, join, tag)| {
                    (section_order(tag), admission(*id).unwrap_or(*join))
                });
            }
        }
        let mut written_roots: Vec<(ChunkKey, u32)> = Vec::new();
        for (key, mut tags) in roots {
            if collect_written_ids {
                for (id, _, tag) in &tags {
                    if self.saved_entity_is_root(tag) {
                        written_roots.push((key, *id));
                    }
                }
            }
            // Reorder only the root-orb slots, then the root-item slots, so pickups
            // preserve section entry order across reload. Passengers are written with
            // their vehicles.
            for entries in [&orb_entries, &item_entries] {
                if entries.is_empty() {
                    continue;
                }
                let mut slots = Vec::new();
                let mut moved = Vec::new();
                for (_, join, tag) in &mut tags {
                    if let Some(&entry) = entries.get(join)
                        && self.saved_entity_is_root(tag)
                    {
                        let order = (section_order(tag), entry);
                        moved.push((order, std::mem::replace(tag, Tag::End)));
                        slots.push(tag);
                    }
                }
                moved.sort_by_key(|(order, _)| *order);
                for (slot, (_, tag)) in slots.into_iter().zip(moved) {
                    *slot = tag;
                }
            }
            out.entry(key)
                .or_default()
                .extend(tags.into_iter().map(|(_, _, tag)| tag));
        }
        for key in keys {
            let unknown = if remove {
                self.persist.unknown.remove(key)
            } else {
                self.persist.unknown.get(key).cloned()
            };
            if let Some(list) = unknown {
                out.entry(*key).or_default().extend(list);
            }
        }
        for tags in out.values_mut() {
            // A rider is saved inside its vehicle, not as a root of the chunk.
            tags.retain(|tag| self.saved_entity_is_root(tag));
            for tag in tags {
                // The kinds whose own writers already save their riders stay as written.
                if let Some(id) = entity_nbt::uuid(tag).and_then(|u| self.vehicle_by_uuid(u))
                    && !matches!(
                        self.level_entity(id as i32),
                        Some(
                            super::commands::Target::Mob(_)
                                | super::commands::Target::Boat(_)
                                | super::commands::Target::Cart(_)
                                | super::commands::Target::Tnt(_)
                                | super::commands::Target::General(_)
                        )
                    )
                {
                    self.put_mob_passengers(tag, id);
                }
            }
        }
        let mut written_ids: horizon_client::fast_hash::FxHashMap<u32, ChunkKey> =
            horizon_client::fast_hash::FxHashMap::default();
        if collect_written_ids {
            for (root_chunk, root_id) in written_roots {
                written_ids.insert(root_id, root_chunk);
                for passenger_id in self.passenger_tree(root_id) {
                    if self.save_root(passenger_id) == root_id {
                        written_ids.insert(passenger_id, root_chunk);
                    }
                }
            }
        }
        (out, written_ids)
    }
    /// Write the entities of every resident chunk (an autosave or quit).
    /// Without `wait` (the autosave) they are written on the region writer
    /// meanwhile: `PersistentEntitySectionManager.autoSave` stores them
    /// without `saveAll`'s flush.
    pub(super) fn save_entities(&mut self, wait: bool) -> Result<()> {
        self.save_entities_with(wait, false)
    }

    /// Like [`Game::save_entities`], with `terminal` enabling terminal limbo-entity inclusion
    /// (entities whose chunk is not currently in `world.chunks` and not owned by another live
    /// region are written under `chunk_of(position)`, merged with any existing on-disk entities
    /// in that chunk so unloaded entities are never clobbered).
    ///
    /// `terminal` must only be `true` on real shutdown / level close / `stop_region`, never on
    /// live `save-all` or autosave passes. Live saves with no active regions
    /// (`!self.regions_active()`) skip region save reconciliation and inventory scans completely
    /// for zero overhead.
    pub(super) fn save_entities_with(&mut self, wait: bool, terminal: bool) -> Result<()> {
        if !self.region_write_allowed() {
            return Err(super::region_saves::RegionAbandoned.into());
        }
        self.spawn_loaded_entities();
        self.sweep_removals_before_save();
        self.unique_entity_uuids();
        let held_keys: HashSet<(i32, i32)> = self.world.chunks.keys().copied().collect();
        let regions_active = self.regions_active();
        if !regions_active {
            self.regions.entities_before_save = None;
        }
        // Build the save index once so both the entity inventory (`save_vehicle_of`) and
        // `entity_chunks_with_ids` share the same O(1) lookup tables in a single O(N) pass.
        let (inventory, mut keys, merge_keys, mut census, (mut chunks, mut written_ids)) =
            if regions_active || terminal {
                self.with_save_index(|game| {
                    let inventory = game.collect_save_entity_inventory();
                    let mut keys = held_keys.clone();
                    keys.retain(|key| {
                        game.world.chunks[key].entity_read
                            != horizon_client::chunk::EntityRead::Unreadable
                    });
                    let mut merge_keys: HashSet<(i32, i32)> = HashSet::new();
                    if terminal {
                        for e in &inventory {
                            let stored = game.world.chunks.canonical(e.chunk);
                            if e.saveable
                                && !keys.contains(&stored)
                                && !game.chunk_owned_by_other_region(stored)
                            {
                                keys.insert(stored);
                                merge_keys.insert(stored);
                            }
                        }
                    }
                    game.name_item_holders(&keys);
                    let census = game.collect_entity_provenance(&keys);
                    let entities = game.entity_chunks_with_ids(&keys, false);
                    (inventory, keys, merge_keys, census, entities)
                })
            } else {
                let mut keys = held_keys.clone();
                keys.retain(|key| {
                    self.world.chunks[key].entity_read
                        != horizon_client::chunk::EntityRead::Unreadable
                });
                self.name_item_holders(&keys);
                let census = self.collect_entity_provenance(&keys);
                let entities = (self.entity_chunks(&keys, false), Default::default());
                (Vec::new(), keys, HashSet::new(), census, entities)
            };
        let mut snapshot = self.persist.entity_snapshot();
        let mut limbo_read_failures: Vec<(i32, i32)> = Vec::new();
        let mut originals = HashMap::new();
        if !merge_keys.is_empty() {
            // A held column unreadable at admission also has no loaded trees.
            // Merge its stored NBT at stop without spawning or assigning live ids.
            chunks.retain(|(key, tags)| !merge_keys.contains(key) || !tags.is_empty());
            // A chunk whose record does not read keeps it
            // and is dropped from this batch; healthy chunks still save below before returning an
            // error for the unpersisted limbo chunks.
            limbo_read_failures = stored_tree::merge(
                &mut chunks,
                &merge_keys,
                &held_keys,
                |(x, z)| self.save.try_load_entity_data(x, z, &mut snapshot),
                |_| false,
                &mut originals,
            );
            written_ids.retain(|id, root_chunk| {
                let failed = limbo_read_failures.contains(root_chunk);
                if failed && held_keys.contains(root_chunk) {
                    log::error!("regions: entity {id} cannot be saved in unreadable chunk {root_chunk:?} of {}", self.dim.id());
                }
                !failed
            });
            // Held read failures already protect their record. Only failed
            // unloaded merges are fatal to the terminal save.
            limbo_read_failures.retain(|key| !held_keys.contains(key));
        }
        if !merge_keys.is_empty()
            && let Some(census) = census.as_mut()
            && let Some(mut merged) = self.collect_limbo_entity_provenance(&mut chunks, &merge_keys)
        {
            for (place, held) in census.iter_mut() {
                if let horizon_core::provenance::Place::EntityChunk { cx, cz, .. } = *place
                    && let Some(merged) = merged.remove(&(cx, cz))
                {
                    *held = merged;
                }
            }
        }
        if regions_active {
            let audit = self.reconcile_entity_save(&inventory, &held_keys, &written_ids, terminal);
            let before = self.regions.entities_before_save.take();
            let dropped_since_before =
                before.is_some_and(|b| b > audit.expected && b > audit.written);
            if audit.has_loss(terminal) || dropped_since_before {
                log::warn!(
                    "regions: save lost entities in {}: expected={} written={} missing={} before={:?} \
                     worker={} terminal={} chunks={} held_parcels={} waiting_parcels={} \
                     unheld_chunk={} lent_chunk={} non_saveable={} sample={:?}",
                    self.dim.id(),
                    audit.expected,
                    audit.written,
                    audit.missing,
                    before,
                    self.regions.worker,
                    terminal,
                    held_keys.len(),
                    audit.held_parcels,
                    audit.waiting_parcels,
                    audit.unheld_chunk,
                    audit.lent_chunk,
                    audit.non_saveable,
                    audit.sample
                );
            }
        }
        if !self.region_write_allowed() {
            return Err(super::region_saves::RegionAbandoned.into());
        }
        self.prune_entity_memory();
        Self::leave_out_unread(&mut census, &mut keys, &chunks);
        let fence = self.regions.abandoned.as_deref();
        let columns = (!wait && census.is_some()).then_some(&keys);
        self.save
            .save_entity_snapshot(chunks, originals, wait, columns, fence, &snapshot)?;
        self.note_entities_stored(&keys);
        if let Some(census) = census {
            self.publish_provenance_census(horizon_core::provenance::Pass::Save, &census);
        }
        if !limbo_read_failures.is_empty() {
            return Err(LimboEntityReadError(limbo_read_failures).into());
        }
        Ok(())
    }
    /// The ledger does not hear of a save of chunks whose entity record did not read: that one stays as it is.
    fn leave_out_unread(
        census: &mut Option<EntityCensus>,
        keys: &mut HashSet<ChunkKey>,
        chunks: &[(ChunkKey, Vec<Tag>)],
    ) {
        // The batch is a subset of the selected keys, including empty columns.
        if keys.len() != chunks.len() {
            keys.clear();
            keys.extend(chunks.iter().map(|(key, _)| *key));
        }
        if let Some(census) = census {
            census.retain(|(place, _)| match place {
                horizon_core::provenance::Place::EntityChunk { cx, cz, .. } => {
                    keys.contains(&(*cx, *cz))
                }
                _ => true,
            });
        }
    }
    /// Complete a removed vehicle's scoreboard callback at logical removal,
    /// even when physical removal waits for the native-removal sweep.
    pub(super) fn score_destroyed_vehicle_once(&mut self, id: u32) {
        if self.persist.score_destroyed.insert(id)
            && let Some(uuid) = self.persist.uuids.get(&id)
        {
            self.score.board.entity_removed(&uuid_text(*uuid));
        }
    }

    /// `ServerLevel.EntityCallbacks.onDestroyed` → `Scoreboard.entityRemoved`
    /// for every kind of entity: a mob's body once it is removed, an item
    /// picked up or killed, an expired cloud, a discarded projectile leaves
    /// the board and its team. Unloaded and
    /// travelling entities leave `persist.uuids` first (`forget_entity`,
    /// `detach_entity`), so they keep their scores, as vanilla's do. Once a
    /// tick, so a command in the same tick still sees them; nothing to do
    /// while no entity holds a score or a team.
    pub(super) fn score_destroyed_entities(&mut self) {
        if !self.persist.off_level.is_empty() {
            for (&id, object) in &self.persist.off_level {
                if object.is_removed()
                    && self.persist.score_destroyed.insert(id)
                    && let Some(uuid) = self.persist.uuids.get(&id)
                {
                    self.score.board.entity_removed(&uuid_text(*uuid));
                }
            }
        }
        for &id in self.persist.removed_vehicles.keys() {
            if self.persist.score_destroyed.insert(id)
                && let Some(uuid) = self.persist.uuids.get(&id)
            {
                self.score.board.entity_removed(&uuid_text(*uuid));
            }
        }
        if self.persist.uuids.is_empty() {
            return;
        }
        let candidates: Vec<(u32, [i32; 4])> = {
            let held = self.score.entity_holder_uuids();
            if held.is_empty() {
                return;
            }
            self.persist
                .uuids
                .iter()
                .filter(|(id, uuid)| {
                    !self.persist.score_destroyed.contains(*id) && held.contains(*uuid)
                })
                .map(|(&id, &uuid)| (id, uuid))
                .collect()
        };
        if candidates.is_empty() {
            return;
        }
        let mut alive = self.live_entity_ids();
        if !self.persist.off_level.is_empty() {
            // Query residency is not destruction. Rejected objects still own
            // their UUID state until removed, just like registered objects.
            alive.extend(
                self.persist
                    .off_level
                    .iter()
                    .filter_map(|(&id, object)| (!object.is_removed()).then_some(id)),
            );
        }
        for (id, uuid) in candidates {
            if !alive.contains(&id) {
                self.score.board.entity_removed(&uuid_text(uuid));
            }
        }
    }
    /// A saved world never holds two entities under one UUID (vanilla drops the second on load): when two
    /// remembered ids carry the same UUID, the higher id, the later entity, gets a fresh one.
    pub(super) fn unique_entity_uuids(&mut self) {
        let mut ids: Vec<u32> = self.persist.uuids.keys().copied().collect();
        ids.sort_unstable();
        let mut seen: HashSet<[i32; 4]> = HashSet::with_capacity(ids.len());
        for id in ids {
            let uuid = self.persist.uuids[&id];
            if !seen.insert(uuid) {
                let mut fresh = random_uuid();
                while !seen.insert(fresh) {
                    fresh = random_uuid();
                }
                log::warn!("entity {id} shared a UUID with an earlier entity: it gets a new one");
                self.persist.uuids.insert(id, fresh);
            }
        }
    }
    pub(super) fn prune_entity_memory(&mut self) {
        if !self.persist.removed_vehicles.is_empty()
            || self.persist.off_level.values().any(OffLevel::is_removed)
        {
            // Complete the former resident's destruction before graph GC can
            // forget the UUID retained solely for dismount geometry.
            self.score_destroyed_entities();
        }
        // Forget entities that no longer exist.
        let mut alive = self.live_entity_ids();
        if !self.persist.off_level.is_empty() || !self.persist.removed_vehicles.is_empty() {
            self.retain_off_level_objects(&mut alive);
        }
        for id in self.persist.uuids.keys() {
            if !alive.contains(id) {
                self.entity_attachments.remove(id);
            }
        }
        self.prune_entity_initializations(&alive);
        self.persist.uuids.retain(|id, _| alive.contains(id));
        self.persist.raw.retain(|id, _| alive.contains(id));
        self.persist.custom.retain(|id, _| alive.contains(id));
        self.persist
            .passenger_slots
            .retain(|id, _| alive.contains(id));
        self.persist.score_destroyed.retain(|id| alive.contains(id));
        if self.levels.parked.is_empty() {
            self.died.retain(|id| alive.contains(id));
            self.love_cause.retain(|id, _| alive.contains(id));
            self.last_hurt_by_player.retain(|id, _| alive.contains(id));
            self.stand_states.retain(|id, _| alive.contains(id));
        } else {
            let parked_alive = self.parked_live_entity_ids();
            let keep = |id: &u32| alive.contains(id) || parked_alive.contains(id);
            self.died.retain(keep);
            self.love_cause.retain(|id, _| keep(id));
            self.last_hurt_by_player.retain(|id, _| keep(id));
            self.stand_states.retain(|id, _| keep(id));
        }
        self.lead_killers
            .retain(|id, (_, dim)| *dim != self.dim || alive.contains(id));
        self.portals
            .level
            .entities
            .retain(|id, _| alive.contains(id));
    }

    /// A loaded projectile's `Owner`: living hit credit and vehicle collision identity.
    pub(in crate::game) fn claim_owner(&self, p: &mut horizon_client::projectiles::Projectile) {
        let Some(uuid) = p.owner_uuid else {
            return;
        };
        let guest = self.lan.as_ref().and_then(|host| {
            let ints = horizon_client::lan::playerdata::uuid_ints;
            host.hub
                .guests
                .iter()
                .find(|g| ints(g.uuid) == uuid)
                .map(|g| g.conn)
        });
        if guest.is_some() {
            (p.owner, p.guest) = (Some(Who::Player), guest);
        } else if p.owner.is_none() {
            p.owner = self.mob_by_uuid(uuid).map(Who::Mob);
        }
        use super::commands::Target;
        p.owner_vehicle =
            match self.target_by_uuid(horizon_client::lan::playerdata::ints_uuid(uuid)) {
                Some(Target::Boat(id) | Target::Cart(id)) => Some(id),
                _ => None,
            };
    }
    fn select_unload(
        unloaded: &[Arc<Chunk>],
        keys: &mut HashSet<ChunkKey>,
        chunks: &mut Vec<(ChunkKey, Vec<Tag>)>,
        written: &mut Option<EntityCensus>,
    ) {
        for chunk in unloaded {
            if chunk.entity_read == horizon_client::chunk::EntityRead::Unreadable {
                keys.remove(&(chunk.x, chunk.z));
            }
        }
        chunks.retain(|(key, _)| keys.contains(key));
        Self::leave_out_unread(written, keys, chunks);
    }

    /// Save and remove the entities of chunks that unloaded.
    pub(super) fn unload_entities(&mut self, unloaded: &[Arc<Chunk>]) {
        if unloaded.is_empty() {
            return;
        }
        self.spawn_loaded_entities();
        self.sweep_removals_before_save();
        let mut keys: HashSet<(i32, i32)> = unloaded.iter().map(|c| (c.x, c.z)).collect();
        self.name_item_holders(&keys);
        let census = self.collect_entity_provenance(&keys);
        let mut written = census.clone();
        let mut snapshot = horizon_client::save::EntitySnapshot::default();
        let (mut chunks, _) = self.entity_chunks_inner(&keys, true, true, Some(&mut snapshot));
        let counts: Vec<_> = chunks
            .iter()
            .map(|(key, entities)| (*key, entities.len()))
            .collect();
        // Retire every holder removed from memory, even if its record is
        // protected or a neighbour fails. Unloading is not a deletion.
        self.note_entities_stored(&keys);
        Self::select_unload(unloaded, &mut keys, &mut chunks, &mut written);
        let fence = self.regions.abandoned.as_deref();
        let saved = self.save.save_entity_snapshot(
            chunks,
            HashMap::new(),
            false,
            census.as_ref().map(|_| &keys),
            fence,
            &snapshot,
        );
        if let Err(e) = &saved
            && !e.is::<horizon_client::save::StorageFailed>()
        {
            log::warn!("Horizon: failed to save entities: {e}");
        }
        if let Some(census) = census {
            use horizon_core::provenance::Pass;
            if let Some(written) = written.filter(|_| saved.is_ok()) {
                self.publish_provenance_census(Pass::Save, &written);
            }
            self.publish_provenance_census(Pass::Unload, &census);
        }
        for (chunk, count) in counts {
            self.native_entities_unload(self.dim.id(), [chunk.0, chunk.1], count);
        }
    }
}
impl Game<'_> {
    /// `Entity::save_nbt` for a mob: a rider is saved inside its root vehicle,
    /// in the root's chunk; a boat's or cart's passengers inside the vehicle.
    pub(super) fn save_mob(
        &mut self,
        i: usize,
        keys: &HashSet<ChunkKey>,
    ) -> Option<(ChunkKey, Tag)> {
        let m = &self.mobs[i];
        // `Entity.shouldBeSaved`: a passenger saves only under its root, even
        // when that root is a boat or cart retained off-level and never saved.
        let saves = self.save_vehicle_of(m.id).is_none()
            && keys.contains(&self.world.chunks.canonical(chunk_of(m.position)))
            && !m.removed;
        saves.then(|| {
            (
                self.world.chunks.canonical(chunk_of(self.mobs[i].position)),
                self.mob_tree_nbt(i),
            )
        })
    }
    pub(super) fn save_item(
        &mut self,
        i: usize,
        keys: &HashSet<ChunkKey>,
    ) -> Option<(ChunkKey, Tag)> {
        let at = self.dropped[i].position;
        keys.contains(&self.world.chunks.canonical(chunk_of(at)))
            .then(|| {
                let id = self.dropped[i].id;
                let uuid = self.uuid_for(id);
                let mut tag = entity_nbt::item_entity_to_nbt_with_items(
                    &self.dropped[i],
                    uuid,
                    self.persist.raw.get(&id),
                    self.items(),
                );
                self.save_portal_cooldown(id, &mut tag);
                (self.world.chunks.canonical(chunk_of(at)), tag)
            })
    }
    pub(super) fn save_orb(
        &mut self,
        i: usize,
        keys: &HashSet<ChunkKey>,
    ) -> Option<(ChunkKey, Tag)> {
        let (id, at) = (self.orbs[i].id, self.orbs[i].position);
        keys.contains(&self.world.chunks.canonical(chunk_of(at)))
            .then(|| {
                let uuid = self.uuid_for(id);
                let raw = anon_raw(&self.persist, "minecraft:experience_orb", at);
                let mut tag = with_raw(
                    with_raw(entity_nbt::orb_to_nbt(&self.orbs[i], uuid), raw.as_ref()),
                    self.persist.raw.get(&id),
                );
                self.save_portal_cooldown(id, &mut tag);
                (self.world.chunks.canonical(chunk_of(at)), tag)
            })
    }
    /// `Projectile.addAdditionalSaveData`'s `Owner`: the reference the projectile was loaded
    /// with, else the UUID of the mob that shot it (a shulker's bullet), which the mob keeps
    /// for its own save. A player's is left to the callers that write it.
    pub(in crate::game) fn projectile_owner_uuid(&mut self, i: usize) -> Option<[i32; 4]> {
        let p = &self.creatures.projectiles[i];
        let (owner_uuid, owner) = (p.owner_uuid, p.owner);
        self.projectile_owner_uuid_of(owner_uuid, owner)
    }
    /// [`Self::projectile_owner_uuid`] of a projectile out of the list (one
    /// landing its hit).
    pub(in crate::game) fn projectile_owner_uuid_of(
        &mut self,
        owner_uuid: Option<[i32; 4]>,
        owner: Option<Who>,
    ) -> Option<[i32; 4]> {
        match (owner_uuid, owner) {
            (Some(uuid), _) => Some(uuid),
            (None, Some(Who::Mob(id))) => Some(self.uuid_for(id)),
            _ => None,
        }
    }
    pub(super) fn save_projectile(
        &mut self,
        i: usize,
        keys: &HashSet<ChunkKey>,
    ) -> Option<(ChunkKey, Tag)> {
        let p = &self.creatures.projectiles[i];
        if !keys.contains(&self.world.chunks.canonical(chunk_of(p.position)))
            || !entity_nbt::saved_with_chunk(p)
        {
            return None;
        }
        let owner = self.projectile_owner_uuid(i);
        let p = &self.creatures.projectiles[i];
        // `ShulkerBullet`'s target, over the UUID bridge: a mob the level has
        // no UUID for writes no `Target` rather than a made-up one.
        let target = match &p.kind {
            horizon_client::projectiles::ProjectileKind::ShulkerBullet {
                target: Some(who),
                ..
            } => self.save_who_uuid(*who),
            _ => None,
        };
        let raw = anon_raw(&self.persist, p.kind.id(), p.position);
        let uuid = saved_uuid(&self.persist, p.id);
        let in_block = p
            .arrow
            .as_ref()
            .and_then(|a| a.last_state)
            .map(|s| self.state_to_nbt(s));
        let tag = entity_nbt::arrow_to_nbt(p, uuid, owner, in_block, raw.as_ref())
            .or_else(|| entity_nbt::fireball_to_nbt(p, uuid, owner, raw.as_ref()))
            .or_else(|| entity_nbt::throwable_to_nbt(p, uuid, owner, raw.as_ref()))
            .or_else(|| entity_nbt::spit_or_bullet_to_nbt(p, uuid, owner, target, raw.as_ref()))?;
        // HasBeenShot is modeled for these projectiles. The generic raw
        // overlay also serves entity types whose shot flag is still opaque.
        let shot = tag.get("HasBeenShot").cloned();
        let mut tag = with_raw(tag, self.persist.raw.get(&p.id));
        if let (Some(shot), Tag::Compound(map)) = (shot, &mut tag) {
            map.insert("HasBeenShot".into(), shot);
        }
        // `can_break` is modeled too: a predicate the live projectile no
        // longer carries (rejected on load) must not come back from the raw
        // overlay, as vanilla writes it only when non-null.
        if p.can_break.is_none()
            && let Tag::Compound(map) = &mut tag
        {
            map.remove(&"can_break".into());
        }
        // `remember_tags` keeps the live `TicksFrozen` by id: one the projectile
        // has thawed must not come back from the compound it was loaded with.
        if self
            .persist
            .raw
            .get(&p.id)
            .is_none_or(|kept| kept.get("TicksFrozen").is_none())
            && let Tag::Compound(map) = &mut tag
        {
            map.remove(&"TicksFrozen".into());
        }
        self.save_projectile_portal_cooldown(p, &mut tag);
        Some((self.world.chunks.canonical(chunk_of(p.position)), tag))
    }
    /// The UUID a save writes for a reference to `who`, as `mob_to_nbt`'s
    /// `angry_at` does: the bridge's `who_uuid` over `EntityMemory::uuid_of`,
    /// which answers the UUID the entity was loaded or saved with. A mob the
    /// level has none for writes nothing.
    pub(in crate::game) fn save_who_uuid(&self, who: Who) -> Option<[i32; 4]> {
        entity_nbt::who_uuid(who, &mut |id| self.persist.uuid_of(id))
    }
    pub(super) fn save_falling(
        &mut self,
        i: usize,
        keys: &HashSet<ChunkKey>,
    ) -> Option<(ChunkKey, Tag)> {
        let f = &self.falling[i];
        if !keys.contains(&self.world.chunks.canonical(chunk_of(f.position))) {
            return None;
        }
        let raw = match &f.saved {
            Some(saved) => Some(saved.1.clone()),
            None => anon_raw(&self.persist, "minecraft:falling_block", f.position),
        };
        let uuid = saved_uuid(&self.persist, f.id);
        let tag = entity_nbt::falling_block_to_nbt(
            self.state_to_nbt(f.state),
            f.position,
            f.velocity,
            f.age,
            f.drop_item,
            f.damage,
            f.fall_distance,
            f.on_ground,
            f.rotation,
            uuid,
        );
        let mut tag = with_raw(tag, raw.as_ref());
        if let Tag::Compound(fields) = &mut tag {
            fields.insert("PortalCooldown".into(), Tag::Int(f.portal.cooldown));
        }
        Some((self.world.chunks.canonical(chunk_of(f.position)), tag))
    }
    pub(super) fn save_rocket(
        &mut self,
        i: usize,
        keys: &HashSet<ChunkKey>,
    ) -> Option<(ChunkKey, Tag)> {
        let (id, at) = (self.rockets[i].id, self.rockets[i].position);
        keys.contains(&self.world.chunks.canonical(chunk_of(at)))
            .then(|| {
                let uuid = self.uuid_for(id);
                let mut tag =
                    self.rockets[i].to_nbt(uuid, self.level.player_uuid, self.persist.raw.get(&id));
                self.save_portal_cooldown(id, &mut tag);
                (self.world.chunks.canonical(chunk_of(at)), tag)
            })
    }
    pub(super) fn save_trident(
        &mut self,
        i: usize,
        keys: &HashSet<ChunkKey>,
    ) -> Option<(ChunkKey, Tag)> {
        let (id, at) = (self.tridents[i].id, self.tridents[i].position);
        keys.contains(&self.world.chunks.canonical(chunk_of(at)))
            .then(|| {
                let (uuid, reg) = (self.uuid_for(id), &self.pack.assets.registry);
                let mut tag = self.tridents[i].to_nbt(uuid, reg, self.persist.raw.get(&id));
                self.save_portal_cooldown(id, &mut tag);
                (self.world.chunks.canonical(chunk_of(at)), tag)
            })
    }
    pub(super) fn save_tnt(
        &mut self,
        i: usize,
        keys: &HashSet<ChunkKey>,
    ) -> Option<(ChunkKey, Tag)> {
        let at = self.tnts[i].position;
        keys.contains(&self.world.chunks.canonical(chunk_of(at)))
            .then(|| (self.world.chunks.canonical(chunk_of(at)), self.tnt_nbt(i)))
    }
    pub(super) fn save_boat(
        &mut self,
        i: usize,
        keys: &HashSet<ChunkKey>,
    ) -> Option<(ChunkKey, Tag)> {
        let b = &self.boats[i];
        let (id, at) = (b.id, b.position);
        if !keys.contains(&self.world.chunks.canonical(chunk_of(at))) {
            return None;
        }
        let uuid = self.saved_uuid_or_random(id);
        let mut tag = b.to_nbt(uuid, self.persist.raw.get(&id));
        self.put_mob_passengers(&mut tag, id);
        // AbstractBoat.addAdditionalSaveData: the lead's holder.
        self.write_boat_leash(&mut tag, i);
        self.save_portal_cooldown(id, &mut tag);
        Some((self.world.chunks.canonical(chunk_of(at)), tag))
    }
    pub(super) fn save_cart(
        &mut self,
        i: usize,
        keys: &HashSet<ChunkKey>,
    ) -> Option<(ChunkKey, Tag)> {
        let (id, at) = (self.carts[i].id, self.carts[i].position);
        if !keys.contains(&self.world.chunks.canonical(chunk_of(at))) {
            return None;
        }
        let uuid = self.saved_uuid_or_random(id);
        let mut tag = self.carts[i].to_nbt(uuid, self.persist.raw.get(&id));
        self.put_mob_passengers(&mut tag, id);
        self.save_portal_cooldown(id, &mut tag);
        Some((self.world.chunks.canonical(chunk_of(at)), tag))
    }
    pub(super) fn save_armor_stand(
        &mut self,
        i: usize,
        keys: &HashSet<ChunkKey>,
    ) -> Option<(ChunkKey, Tag)> {
        let a = &self.armor_stands[i];
        keys.contains(&self.world.chunks.canonical(chunk_of(a.position)))
            .then(|| {
                let uuid = self.saved_uuid_or_random(a.id);
                let mut tag = entity_nbt::armor_stand_to_nbt(a, uuid, self.persist.raw.get(&a.id));
                self.save_portal_cooldown(a.id, &mut tag);
                (self.world.chunks.canonical(chunk_of(a.position)), tag)
            })
    }
    /// The UUID kept for `id`, or a new one that is not remembered (what a
    /// saved vehicle or stand gets when it never had one).
    fn saved_uuid_or_random(&self, id: u32) -> [i32; 4] {
        self.persist
            .uuids
            .get(&id)
            .copied()
            .unwrap_or_else(random_uuid)
    }
}

/// The mob layer's [`horizon_client::mobs::WhoLookup`]: a warden's anger keeps
/// the suspects that left by UUID, and resolves the ones that are back through
/// the same map a save writes them from (`mob_to_nbt`'s `uuid_of`).
impl horizon_client::mobs::WhoLookup for Game<'_> {
    fn who_by_uuid(&self, uuid: [i32; 4]) -> Option<Who> {
        Game::who_by_uuid(self, uuid)
    }
}

/// A chunk's key, as `chunk_of` gives it.
pub(super) type ChunkKey = (i32, i32);

/// The raw compound kept for an entity loaded at `at`, found by kind and position.
fn anon_raw(persist: &EntityMemory, kind: &str, at: Vec3) -> Option<Tag> {
    persist
        .anon
        .get(&anon_key(kind, at))
        .map(|(_, raw)| raw.clone())
}
/// The UUID entity `id` was loaded with or given, else a new one for this save.
fn saved_uuid(persist: &EntityMemory, id: u32) -> [i32; 4] {
    persist.uuids.get(&id).copied().unwrap_or_else(random_uuid)
}

/// Only a mob is finalized; another entity drops the request.
fn strip_finalize(tag: &mut Tag) {
    if let Tag::Compound(c) = tag {
        c.remove(&"horizon:finalize".into());
    }
}
/// `riders` under `tag`'s `Passengers`, after the passengers it kept from
/// loading (`Entity.saveWithoutId`).
pub(super) fn add_passengers(tag: &mut Tag, riders: Vec<Tag>) {
    add_riders(tag, "Passengers", riders);
}
/// The same under `key`, one of the [`entity_nbt::rider_keys`].
fn add_riders(tag: &mut Tag, key: &str, riders: Vec<Tag>) {
    if let Tag::Compound(c) = tag {
        let mut list = match c.get(&key.into()) {
            Some(Tag::List(l)) => l.clone(),
            _ => Vec::new(),
        };
        list.extend(riders);
        if list.is_empty() {
            c.remove(&key.into());
        } else {
            c.insert(key.into(), Tag::List(list));
        }
    }
}
/// `Entity.getRootVehicle`, with a malformed cycle resolved to one stable id.
#[derive(Default)]
pub(super) struct VehicleRoots {
    roots: horizon_core::fast_hash::FxHashMap<u32, u32>,
}

impl VehicleRoots {
    pub(super) fn root(&mut self, id: u32, parent_of: impl Fn(u32) -> Option<u32>) -> u32 {
        if let Some(&root) = self.roots.get(&id) {
            return root;
        }
        let mut path = Vec::new();
        let mut current = id;
        let root = loop {
            if let Some(&root) = self.roots.get(&current) {
                break root;
            }
            if let Some(at) = path.iter().position(|&seen| seen == current) {
                break *path[at..].iter().min().unwrap();
            }
            path.push(current);
            match parent_of(current) {
                Some(parent) if parent != current => current = parent,
                _ => break current,
            }
        };
        for id in path {
            self.roots.insert(id, root);
        }
        root
    }
}

pub(super) fn root_vehicle(id: u32, vehicle_of: impl Fn(u32) -> Option<u32>) -> u32 {
    VehicleRoots::default().root(id, vehicle_of)
}
/// `ServerPlayer.saveParentVehicle`'s root: that of `vehicle`, while no
/// other player rides its tree (`Entity.hasExactlyOnePlayerPassenger`);
/// `others` are the vehicles the other players ride.
fn parent_vehicle_root(
    vehicle: u32,
    others: &[u32],
    vehicle_of: impl Fn(u32) -> Option<u32>,
) -> Option<u32> {
    let root = root_vehicle(vehicle, &vehicle_of);
    let shared = others.iter().any(|&o| root_vehicle(o, &vehicle_of) == root);
    (!shared).then_some(root)
}
/// RootVehicle {Attach: the mount's UUID, Entity: the root's tree}.
fn root_vehicle_tag(attach: [i32; 4], entity: Tag) -> Tag {
    Tag::compound([
        ("Attach", Tag::IntArray(attach.to_vec())),
        ("Entity", entity),
    ])
}
/// `Entity.getPassengersAndSelf` of `root`, from each rider's mount.
pub(super) fn vehicle_tree(root: u32, mounts: &[(u32, Option<u32>)]) -> Vec<u32> {
    let mut tree = vec![root];
    let mut k = 0;
    while k < tree.len() {
        let v = tree[k];
        let riders: Vec<u32> = mounts
            .iter()
            .filter(|(id, m)| *m == Some(v) && !tree.contains(id))
            .map(|(id, _)| *id)
            .collect();
        tree.extend(riders);
        k += 1;
    }
    tree
}

/// Only a Mob or an AbstractBoat is Leashable: any other kind never reads
/// `leash`, so a summoned or loaded tag must not be kept and saved.
fn drop_unleashable_leash(tag: &mut Tag, kind: &str, is_mob: bool) {
    if !is_mob
        && super::boats::any_boat_wood(kind).is_none()
        && let Tag::Compound(c) = tag
    {
        c.remove(&"leash".into());
    }
}
/// `Entity.load`: a string `Team` adds the entity (`name`, its UUID) to that
/// team when the scoreboard has it; else vanilla only logs a warning.
fn join_saved_team(board: &mut Scoreboard, name: &str, tag: &Tag) -> bool {
    let Some(team) = text(tag.get("Team")) else {
        return false;
    };
    if board.team(&team).is_none() {
        log::warn!("Unable to add mob to team \"{team}\" (that team probably doesn't exist)");
        return false;
    }
    board.add_to_team(name, &team);
    true
}

#[cfg(test)]
fn prepare_save_chunk(game: &mut Game<'_>) {
    game.build_registries();
    game.set_allow_commands(true);
    game.world
        .chunks
        .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
    game.block_ticks
        .add_empty_chunk(ChunkPos::new(0, 0))
        .unwrap();
}

#[cfg(test)]
fn prepare_save_square(game: &mut Game<'_>) {
    use horizon_client::motion::PlayerMotion;
    prepare_save_chunk(game);
    assert!(game.run_command("difficulty normal"));
    assert!(game.run_command("forceload add 0 0"));
    for (x, z) in [(0, 1), (1, 0), (1, 1)] {
        game.world
            .chunks
            .insert((x, z), Arc::new(Chunk::empty(x, z)));
        game.block_ticks
            .add_empty_chunk(ChunkPos::new(x, z))
            .unwrap();
    }
    game.player = Some(PlayerMotion::new(game.motion, Vec3::new(2.5, 200.0, 2.5)).unwrap());
    game.creative = true;
    assert!(game.run_command("fill 0 199 0 31 199 31 stone"));
}

#[cfg(test)]
fn prepare_save_floor(game: &mut Game<'_>) {
    game.build_registries();
    game.set_allow_commands(true);
    let mut chunk = Chunk::empty(0, 0);
    let stone = game
        .pack
        .assets
        .registry
        .default_state("minecraft:stone")
        .unwrap();
    for x in 0..16 {
        for z in 0..16 {
            chunk.set(x, 199, z, stone.0);
        }
    }
    game.world.chunks.insert((0, 0), Arc::new(chunk));
    game.block_ticks
        .add_empty_chunk(ChunkPos::new(0, 0))
        .unwrap();
}

#[cfg(test)]
fn with_mob_save(suite: &str, command: Option<&str>, test: impl FnOnce(&mut Game<'_>)) {
    use horizon_client::motion::PlayerMotion;
    crate::game::native_entity_refs::tests::with_game(|game| {
        game.options.game_dir = Some(
            std::path::PathBuf::from(std::env::var_os("HORIZON_HOME").unwrap())
                .join(format!("{suite}-{:?}", std::thread::current().id())),
        );
        prepare_save_chunk(game);
        assert!(game.run_command("forceload add 0 0"));
        if let Some(command) = command {
            assert!(game.run_command(command));
        }
        game.player = Some(PlayerMotion::new(game.motion, Vec3::new(2.5, 200.0, 2.5)).unwrap());
        game.load_ticking_neighbourhood(0, 0);
        game.creative = true;
        test(game);
    });
}

#[cfg(test)]
fn with_unticked_save(test: impl FnOnce(&mut Game<'_>)) {
    with_mob_save("h161", None, |game| {
        let time = game.world.game_time;
        test(game);
        assert_eq!(game.world.game_time, time);
    });
}

#[cfg(test)]
#[path = "persist/tests.rs"]
mod tests;

#[cfg(test)]
#[path = "persist/tests/interaction_saved_defaults_tests.rs"]
mod interaction_saved_defaults_tests;

#[cfg(test)]
#[path = "persist/tests/loaded_tag_tests.rs"]
mod loaded_tag_tests;

#[cfg(test)]
#[path = "persist/tests/item_display_saved_transform_tests.rs"]
mod item_display_saved_transform_tests;

#[cfg(test)]
#[path = "persist/tests/baby_modifier_mutation_tests.rs"]
mod baby_modifier_mutation_tests;

#[cfg(test)]
#[path = "persist/tests/attribute_instance_save_tests.rs"]
mod attribute_instance_save_tests;

#[cfg(test)]
#[path = "persist/tests/mob_inventory_merge_tests.rs"]
mod mob_inventory_merge_tests;

#[cfg(test)]
#[path = "persist/tests/invalid_passenger_tests.rs"]
mod invalid_passenger_tests;

#[cfg(test)]
#[path = "persist/summon_uuid_conflict_tests.rs"]
mod summon_uuid_conflict_tests;

#[cfg(test)]
#[path = "persist/tests/h262_enderman_absolute_anger_tests.rs"]
mod h262_enderman_absolute_anger_tests;

#[cfg(test)]
#[path = "persist/tests/sulfur_body_attribute_tests.rs"]
mod sulfur_body_attribute_tests;

#[cfg(test)]
#[path = "persist/tests/summoned_knot_tests.rs"]
mod summoned_knot_tests;

#[cfg(test)]
#[path = "persist/tests/camel_pose_saved_tests.rs"]
mod camel_pose_saved_tests;

#[cfg(test)]
#[path = "persist/tests/restored_vehicle_transfer_tests.rs"]
mod restored_vehicle_transfer_tests;

/// TraderLlama.maybeDespawn discards the llama in the tick its delay runs out
/// (H182): it leaves the level's entity list in that tick.
#[cfg(test)]
#[path = "persist/tests/trader_llama_discard_tests.rs"]
mod trader_llama_discard_tests;

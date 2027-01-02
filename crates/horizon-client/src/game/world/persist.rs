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

use super::{Dim, FallingBlock, Game};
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
        // The place alone may name another crystal's record.
        let raw = self
            .anon
            .get(&anon_key("minecraft:end_crystal", crystal.position))
            .filter(|(_, raw)| entity_nbt::uuid(raw).is_none_or(|u| u == uuid));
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

include!("persist/chunk_data.rs");
include!("persist/entity_encoders.rs");
include!("persist/entity_load.rs");
include!("persist/entity_save.rs");
include!("persist/vehicles_and_lookup.rs");

/// The mob layer's [`horizon_client::mobs::WhoLookup`]: a warden's anger keeps
/// the suspects that left by UUID, and resolves the ones that are back through
/// the same map a save writes them from (`mob_to_nbt`'s `uuid_of`).
impl horizon_client::mobs::WhoLookup for Game<'_> {
    fn who_by_uuid(&self, uuid: [i32; 4]) -> Option<Who> {
        Game::who_by_uuid(self, uuid)
    }
    fn player_in_level(&self, uuid: [i32; 4]) -> bool {
        let Some(host) = &self.lan else {
            return false;
        };
        let hub = &host.hub;
        let uuid = horizon_client::lan::playerdata::ints_uuid(uuid);
        hub.guests
            .find_by_uuid(uuid, |g| {
                hub.here(g) && !g.dead && !g.won_game && !g.is_fake()
            })
            .is_some()
            || hub.far_player(uuid).is_some_and(|far| {
                // No place yet: between two hubs, so still taken as here.
                far.place.is_none_or(|at| {
                    Dim::from_id(&at.dimension) == self.dim && at.health > 0.0 && !at.won_game
                })
            })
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

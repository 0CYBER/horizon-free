//! Loot tables: `LootTable.fill` for chest-style loot tables (pools,
//! weighted entries, nested tables, item modifiers and conditions, the
//! stack splitter and the slot shuffle) and `LootTable.getRandomItems` for
//! entity loot (the victim, its killer, the damage source and the last
//! player to hurt it), with vanilla's random draw order.
//!
//! Items keep their id, count, damage, enchantments and potion. Exploration
//! maps are kept as found (structure search is not run); conditions that
//! need an entity, tool or damage source fail when the context has none, as
//! they do for containers.
mod environment;
mod fill;
pub use environment::LootEnvironment;
pub mod query;
#[path = "loot_query.rs"]
mod query_context;
pub use fill::ContainerLootContext;
#[path = "loot/modifiers.rs"]
pub mod modifiers;
pub use modifiers::{GlobalLootModifiers, load as load_global_loot_modifiers};
#[path = "loot/level_checks.rs"]
pub mod level_checks;
#[path = "loot/tags.rs"]
mod loot_tags;
use horizon_core::identifier::full;
use horizon_core::random::{InvalidBound, LegacyRandom, RandomSource};
pub use loot_tags::{BoundTag, LootTags};
use serde_json::Value;
use std::{
    cell::RefCell,
    collections::{BTreeMap, HashMap, HashSet},
    fs, io,
    path::Path,
    sync::{Arc, Mutex, Weak},
};
use {
    crate::{lazy_json::LazyJson, native_load_context::LoadContext},
    horizon_core::{identifier::parse_or_keep, nbt::Tag},
};

/// Raw files a world's data packs add over the game's own data, by
/// `<kind>/<ns>:<path>` (a `recipe/minecraft:stick` key names the file
/// `data/minecraft/recipe/stick.json`), each id's files in pack order.
/// `datapack::DataStore.files` is the source; the content tables merge these
/// over what they read from the resource root, the way
/// `SimpleJsonResourceReloadListener` and `TagLoader` layer a pack stack.
#[derive(Clone, Copy)]
pub struct PackOverlay<'a> {
    /// Immutable enabled package IDs for this owning server data load.
    pub conditions: &'a crate::conditions::LoadConditions,
    pub files: &'a [(String, Vec<Vec<u8>>)],
    /// The `pack.mcmeta` filters of the packs, all above the resource root:
    /// each hides the root's files it matches ([`PackOverlay::hides`]).
    /// `files` already lacks what a higher pack's filter hides of a lower one.
    pub hidden: &'a [crate::pack_filter::PackFilter],
}
impl PackOverlay<'static> {
    /// No packs: the tables are the resource root's alone.
    pub const NONE: Self = Self {
        files: &[],
        conditions: &crate::conditions::LoadConditions::vanilla(),
        hidden: &[],
    };
}
impl Default for PackOverlay<'_> {
    fn default() -> Self {
        PackOverlay::NONE
    }
}
impl<'a> PackOverlay<'a> {
    /// A pack view with the built-in package only. Engine-owned server loads
    /// supply their captured `conditions` explicitly instead.
    pub const fn new(files: &'a [(String, Vec<Vec<u8>>)]) -> Self {
        Self {
            files,
            conditions: PackOverlay::NONE.conditions,
            hidden: &[],
        }
    }
    /// Whether the packs leave the resource root as it is: no files over it
    /// and no filter hiding any of its own.
    pub fn is_empty(&self) -> bool {
        self.files.is_empty() && self.hidden.is_empty()
    }
    /// `FallbackResourceManager`'s filter: whether a pack's `filter` hides the
    /// resource root's file `data/<namespace>/<path>` (`path` with its folder
    /// and extension, `recipe/stick.json`). A table reading the root skips it.
    pub fn hides(&self, namespace: &str, path: &str) -> bool {
        crate::pack_filter::any_hides(self.hidden, namespace, path)
    }
    /// [`Self::hides`] for the root's JSON file of `kind` an id names: `ns:path`
    /// is `data/<ns>/<kind>/<path>.json`, a bare `path` is `minecraft`'s.
    pub fn hides_id(&self, kind: &str, id: &str) -> bool {
        if self.hidden.is_empty() {
            return false;
        }
        let (namespace, path) = id.split_once(':').unwrap_or(("minecraft", id));
        self.hides(namespace, &format!("{kind}/{path}.json"))
    }
    /// The overlay's files under `<kind>/`, with the prefix stripped.
    pub fn kind(&self, kind: &str) -> impl Iterator<Item = (&str, &Vec<Vec<u8>>)> {
        let prefix = format!("{kind}/");
        self.files
            .iter()
            .filter_map(move |(key, files)| Some((key.strip_prefix(&prefix)?, files)))
    }
    /// The overlay's tag files of one registry, over every namespace: the
    /// keys are `tags/<ns>:<registry>/<path>`, and the yielded id is the
    /// tag id `<ns>:<path>` the game's own tags are keyed by
    /// (`TagLoader`'s ids).
    pub fn tag_kind(&self, registry: &str) -> impl Iterator<Item = (String, &Vec<Vec<u8>>)> {
        let prefix = format!("{registry}/");
        self.files.iter().filter_map(move |(key, files)| {
            let rest = key.strip_prefix("tags/")?;
            let (ns, path) = rest.split_once(':')?;
            let path = path.strip_prefix(&prefix)?;
            Some((format!("{ns}:{path}"), files))
        })
    }
    /// The last pack's file for an id, which is the one
    /// `ResourceManager.listMatchingResources` hands out.
    pub fn top(files: &[Vec<u8>]) -> &[u8] {
        files.last().map(Vec::as_slice).unwrap_or_default()
    }
}

/// A loot function of a mod's own kind: the entry named a `type` in a
/// namespace outside `minecraft:`, and the roll kept it for this call.
/// The kind, the JSON, the context and the stack to change are here.
#[inline(never)]
pub fn native_invoke_loot_function(
    kind: &str,
    data: &Value,
    ctx: &LootContext<'_>,
    stack: &mut LootStack,
    tags: &dyn LootTags,
) {
    crate::native_load_hooks::loot_function(kind, data, ctx, stack, tags);
}

/// A loot condition of a mod's own kind: the entry named a `type` in a
/// namespace outside `minecraft:`. The kind, the JSON, the context and
/// whether it holds are here (`holds` starts `false`; a mod that claims
/// the kind sets it).
#[inline(never)]
pub fn native_invoke_loot_condition(
    kind: &str,
    data: &Value,
    ctx: &LootContext<'_>,
    holds: &mut bool,
    tags: &dyn LootTags,
) {
    crate::native_load_hooks::loot_condition(kind, data, ctx, holds, tags);
}

/// The tool a loot context names: its item id and enchantments.
#[derive(Clone)]
pub struct LootTool {
    pub item: String,
    pub enchantments: Vec<(String, i32)>,
}

/// What a mod's own loot kinds see of the roll: the entity, the damage,
/// the player who killed it, the tool, the block, the luck, the biome,
/// where the roll happens, and a seed from the roll's random. The tool and
/// block are filled by the items engine (block drops, entity drops,
/// loot_table, interact_loot); the entity, damage and player by the main
/// loot engine; each is None in the other. A table without a mod's kinds
/// draws nothing and stays bit-for-bit the same.
pub struct LootContext<'a> {
    /// First id wins; written after the root and all nested rolls, before the global modifier pass.
    /// Unset reads as `UNKNOWN_LOOT_TABLE`; nested rolls never write it.
    pub queried_table_id: Option<String>,
    /// Stack whose data is queried; unchanged through nested rolls, absent in existing callers.
    pub queried_stack: Option<LootStack>,
    /// The entity the table names (`this`), if any.
    pub entity: Option<&'a LootEntity>,
    /// The damage that killed it, if any.
    pub damage: Option<&'a LootDamage>,
    /// The player whose kill dropped the table (`LootEntity`), if any.
    pub player: Option<&'a LootEntity>,
    /// The tool used, if any. The items engine fills it (all of its
    /// tables: block drops, entity drops, loot_table, interact_loot);
    /// the main loot engine has no tool in its context.
    pub tool: Option<LootTool>,
    /// The block a block-drop table breaks, if any. The items engine
    /// fills it; the main loot engine has no block in its context.
    pub block: Option<&'a str>,
    /// `LootContext.getLuck`.
    pub luck: f32,
    /// The biome the roll is in, if any.
    pub biome: Option<&'a str>,
    /// A seed from the roll's random, for a mod's own draws. Drawn only
    /// when a mod's kind is in the table.
    pub seed: i64,
    /// Where the roll happens: the origin, the block entity and the level,
    /// when the game rolled the table at a place (a broken block's drops,
    /// a mob's death loot); None for the other rolls. Either engine fills it.
    pub place: Option<Arc<LootPlace>>,
}

/// Where a loot roll happens, as a mod's own loot kinds see it:
/// `LootContextParams.ORIGIN`, `LootContextParams.BLOCK_ENTITY`, and what
/// vanilla's own conditions read of `LootContext.getLevel` (`TimeCheck`:
/// the time; `WeatherCheck`: the rain and the thunder). The game sets it
/// around a roll with [`with_native_loot_place`].
#[derive(Clone, Debug, Default, PartialEq)]
pub struct LootPlace {
    /// `ORIGIN`: a broken block's centre, a dead mob's position.
    pub origin: Option<[f64; 3]>,
    /// `BLOCK_ENTITY`: the broken block's entity as it was before the
    /// break, saved with its id and position (`saveWithFullMetadata`); a
    /// mod's block entity carries its own data and its `Items`.
    pub block_entity: Option<Tag>,
    /// `BlockEntity.collectComponents`: the components a block predicate's
    /// `components` map tests, explicit ones plus the type's implicit ones
    /// (`container`, `custom_name`, `lock`, banner patterns, ...). None when
    /// the roll has no block entity.
    pub block_entity_components: Option<Tag>,
    /// The level the roll is in.
    pub level: Option<LootLevel>,
    /// `Level.getBiome` at [`Self::origin`]: the biome id
    /// (`minecraft:jungle`). None when the place had no loaded level to ask,
    /// so a `biomes` predicate fails there.
    pub biome: Option<String>,
    /// The block at [`Self::origin`] when the game had a level to read it
    /// from: what `LocationPredicate.block` compares. It is the block the
    /// roll started on (the broken block for a block's own drops), not the
    /// block at a `location_check` offset.
    pub block: Option<LootBlockState>,
    /// `Level.getMaxLocalRawBrightness` at [`Self::origin`]: the brighter of
    /// the block light and the sky light less `Level.getSkyDarken`.
    pub light: Option<i32>,
    /// `Level.canSeeSky` at [`Self::origin`]: sky light 15 there.
    pub can_see_sky: Option<bool>,
    /// `Level.getFluidState` at [`Self::origin`]: `minecraft:water`,
    /// `minecraft:lava`, or `minecraft:empty` when the level was read and
    /// holds no fluid there. None when no level was read (unless
    /// [`Self::fluid_captured`] records a read that found no fluid), so a
    /// `fluid` predicate fails there (`FluidPredicate` fails unloaded),
    /// as the other captured facts do.
    pub fluid: Option<String>,
    /// Whether the fluid at the origin was read at all: a place captured
    /// from a level sets it (and records the empty fluid under `fluid`),
    /// while an origin-only place leaves it unset, so a fluid predicate
    /// fails there instead of matching the empty fluid. A recorded
    /// `fluid` also counts as captured, and with the flag set a missing
    /// `fluid` is the captured empty fluid.
    pub fluid_captured: bool,
    /// `StructureManager.getStructureAt` / `getStructureWithPieceAt` at
    /// [`Self::origin`]: the structures whose start box reaches the position,
    /// each with whether a piece of it covers the position too. None when the
    /// place had no level to ask, so a `structures` predicate fails there.
    pub structures: Option<Vec<LootStructure>>,
    /// `CampfireBlock.isSmokeyPos` at [`Self::origin`]'s block: a lit
    /// campfire up to five blocks below, unless a block whose collision
    /// crosses the smoke's post comes first. None when the place had no
    /// loaded level to ask, so a `smokey` predicate fails there.
    pub smokey: Option<bool>,
}

/// One structure whose start box reaches a loot roll's origin, as
/// `StructureManager.getStructureAt` finds it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LootStructure {
    /// The structure's registry id (`minecraft:village_plains`).
    pub name: String,
    /// A piece of the start covers the position (`getStructureWithPieceAt`);
    /// a start whose box reaches it but whose pieces do not is false.
    pub piece: bool,
}

/// The block a loot roll happens on, as `LocationPredicate.block` sees it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct LootBlockState {
    /// The block's registry id (`minecraft:oak_log`).
    pub name: String,
    /// The state's property values, in name order.
    pub properties: crate::chunk::BlockProperties,
}

/// The level a loot roll is in, as a mod's own loot kinds see it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct LootLevel {
    /// The dimension's id (`minecraft:overworld`).
    pub dimension: String,
    /// `Level.getGameTime`.
    pub game_time: i64,
    /// `Level.getDayTime`: it counts on from day to day, so the time of
    /// day is `day_time % 24000` (night from 13000 to 23000).
    pub day_time: i64,
    /// `Level.isRaining`.
    pub raining: bool,
    /// `Level.isThundering`.
    pub thundering: bool,
    /// `ClockManager.getTotalTicks` of the clocks the world has met, by id
    /// (`TimeCheck` names one).
    pub clocks: Vec<(String, i64)>,
    /// `Registries.CONTEXT_INT_PROVIDER` and `CONTEXT_FLOAT_PROVIDER`.
    pub int_providers: Arc<HashMap<String, Value>>,
    pub float_providers: Arc<HashMap<String, Value>>,
    /// The level's layers and the origin's biome, sampled on demand.
    pub environment: Option<LootEnvironment>,
}

thread_local! {
    static NATIVE_LOOT_PLACE: RefCell<Option<Arc<LootPlace>>> = const { RefCell::new(None) };
}

/// Runs `roll` with `place` as where its loot rolls happen: every
/// [`LootContext`] made inside it, by either engine, carries it. The
/// place before is back when `roll` returns, so these nest.
pub fn with_native_loot_place<T>(place: LootPlace, roll: impl FnOnce() -> T) -> T {
    struct Restore(Option<Arc<LootPlace>>);
    impl Drop for Restore {
        fn drop(&mut self) {
            let before = self.0.take();
            NATIVE_LOOT_PLACE.with(|p| *p.borrow_mut() = before);
        }
    }
    let _restore = Restore(NATIVE_LOOT_PLACE.with(|p| p.replace(Some(Arc::new(place)))));
    roll()
}

/// The place [`with_native_loot_place`] set for the rolls now running, if any.
pub fn current_native_loot_place() -> Option<Arc<LootPlace>> {
    NATIVE_LOOT_PLACE.with(|p| p.borrow().clone())
}

/// One generated item stack.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LootStack {
    pub item: String,
    pub count: i32,
    pub damage: i32,
    pub enchantments: Vec<(String, i32)>,
    pub potion: Option<String>,
    /// Set by exploration_map (the map_id component of a found map).
    pub map: bool,
    /// The search an exploration_map function asked for, left to the game
    /// (it needs the level's structures and maps).
    pub exploration: Option<Box<ExplorationMap>>,
    /// Set by set_ominous_bottle_amplifier.
    pub ominous_amplifier: Option<i32>,
    /// Added by set_stew_effect (the `suspicious_stew_effects` component):
    /// (effect id, duration in ticks).
    pub stew_effects: Vec<(String, i32)>,
    /// Set by set_name: (`custom_name` or `item_name`, the text component).
    pub names: Vec<(String, Value)>,
    /// Ordered component patches. None removes a component; repeated IDs apply in order.
    pub components: Vec<(String, Option<Tag>)>,
}
/// `ExplorationMapFunction`'s settings.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExplorationMap {
    /// A structure tag, without `#`.
    pub destination: String,
    pub decoration: String,
    pub zoom: u8,
    pub search_radius: i32,
    pub skip_existing_chunks: bool,
    /// A later `filtered` discards the stack when the search finds nothing.
    pub required: bool,
}
impl ExplorationMap {
    /// The function's fields with their codec defaults (`DEFAULT_DESTINATION`
    /// on_treasure_maps, `DEFAULT_DECORATION` mansion, zoom 2, radius 50,
    /// skipping known structures).
    pub fn from_json(f: &Value) -> Self {
        Self {
            destination: loot_id(
                f["destination"]
                    .as_str()
                    .unwrap_or("#minecraft:on_treasure_maps")
                    .trim_start_matches('#'),
            ),
            decoration: loot_id(f["decoration"].as_str().unwrap_or("minecraft:mansion")),
            zoom: f["zoom"].as_u64().unwrap_or(2) as u8,
            search_radius: f["search_radius"].as_i64().unwrap_or(50) as i32,
            skip_existing_chunks: f["skip_existing_chunks"].as_bool().unwrap_or(true),
            required: false,
        }
    }
}
impl LootStack {
    fn new(item: &str) -> Self {
        Self {
            item: item.to_owned(),
            count: 1,
            damage: 0,
            enchantments: Vec::new(),
            potion: None,
            map: false,
            exploration: None,
            ominous_amplifier: None,
            stew_effects: Vec::new(),
            names: Vec::new(),
            components: Vec::new(),
        }
    }
    pub fn is_empty(&self) -> bool {
        self.count <= 0 || self.item == "minecraft:air"
    }
    /// `ItemStack.getCount`: 0 for an empty stack.
    pub fn get_count(&self) -> i32 {
        if self.is_empty() { 0 } else { self.count }
    }
}

#[derive(Clone, Copy, Debug, Default)]
struct ItemFacts {
    max_stack: i32,
    max_damage: i32,
    /// The item's default components carry `minecraft:max_damage` /
    /// `minecraft:damage` / `minecraft:unbreakable` (`ItemStack.isDamageableItem`).
    has_max_damage: bool,
    has_damage: bool,
    has_unbreakable: bool,
    enchantable: Option<i32>,
}

#[derive(Debug)]
struct Enchantment {
    name: String,
    supported: Value,
    primary: Option<Value>,
    exclusive: Value,
    max_level: i32,
    weight: i32,
    min_cost: (i32, i32),
    max_cost: (i32, i32),
    /// `slots`: the equipment slot groups the enchantment works in.
    slots: Vec<String>,
    /// `effects` (equipment_drops and others).
    effects: Value,
}
impl Enchantment {
    fn min_cost(&self, level: i32) -> i32 {
        self.min_cost.0 + self.min_cost.1 * (level - 1)
    }
    fn max_cost(&self, level: i32) -> i32 {
        self.max_cost.0 + self.max_cost.1 * (level - 1)
    }
}

#[path = "loot/context_validation.rs"]
mod context_validation;
#[path = "loot/holder_sets.rs"]
mod holder_sets;

/// Loot tables, items, enchantments and the tags they reference.
pub struct LootData {
    holder_sets: holder_sets::Binding,
    tables: Arc<LootTables>,
    modifiers: HashMap<String, Value>,
    predicates: HashMap<String, Value>,
    items: HashMap<String, ItemFacts>,
    /// Each item type's default components.
    defaults: Arc<crate::item_defaults::Defaults>,
    /// Enchantments in registry (identifier) order.
    enchantments: Vec<Enchantment>,
    support_answers: crate::enchantment_answers::EnchantmentAnswerTable,
    primary_answers: crate::enchantment_answers::EnchantmentAnswerTable,
    /// Bound members in insertion order, by registry and tag id.
    tags: loot_tags::Bound,
    /// The registries whose export bound their tags' members.
    frozen_tag_registries: HashSet<&'static str>,
    /// Frozen registry and resolved tag membership for this load.
    damage_types: Option<crate::damage_source::Catalog>,
    /// Smelting recipes in recipe id order: (ingredient, result, result count).
    smelting: Vec<(Value, String, i32)>,
    /// NeoForge global loot modifiers, in the order they apply.
    global_loot_modifiers: GlobalLootModifiers,
    /// [`Self::reads_entity_nbt`], found on first use.
    reads_entity_nbt: std::sync::OnceLock<bool>,
}

/// An entity a loot context names (`this`, `attacker`, `direct_attacker`,
/// `attacking_player`): the facts entity predicates read.
#[derive(Clone, Debug, Default)]
pub struct LootEntity {
    /// Entity type id (`minecraft:zombie`).
    pub kind: String,
    /// A `LivingEntity` (has equipment and enchantment levels).
    pub living: bool,
    /// `Entity.isOnFire` (fire-immune entities never are).
    pub on_fire: bool,
    pub baby: bool,
    /// The entity it rides (`getVehicle`).
    pub vehicle: Option<Box<LootEntity>>,
    /// `AbstractCubeMob.getSize`.
    pub cube_size: Option<i32>,
    /// A sheep's colour name and whether it is sheared.
    pub sheep: Option<(String, bool)>,
    /// A raider: whether it is a captain (wears the ominous banner).
    pub captain: Option<bool>,
    /// A raider: `Raider.hasRaid`, it belongs to a raid or an active raid is
    /// within 96 blocks of its block (`ServerLevel.getRaidAt`).
    pub has_raid: bool,
    /// A frog's variant id (`minecraft:warm`).
    pub frog_variant: Option<String>,
    /// A chicken's variant id (`minecraft:warm`).
    pub chicken_variant: Option<String>,
    /// `Entity.get(CUSTOM_DATA)`: the entity's `data` compound. `None` is an
    /// unprojected capture (the predicate fails closed there); an empty
    /// compound is real absence.
    pub custom_data: Option<Tag>,
    /// `Entity.get(VILLAGER_VARIANT)` for a villager or zombie villager, as
    /// the registry id a `minecraft:villager/variant` predicate tests.
    pub villager_variant: Option<String>,
    /// A charged creeper (`Creeper.isPowered`).
    pub powered: bool,
    /// `Entity.position()` (`Entity.getX/getY/getZ`): the origin
    /// `Enchantment.entityContext` and `damageContext` carry for this
    /// entity, and what a `location` or `distance` sub-predicate reads,
    /// when the roll's caller knows where it stands. None when the
    /// capture site held no position, so those checks fail closed there.
    pub position: Option<[f64; 3]>,
    /// Worn and held items by `EquipmentSlot` name (mainhand, offhand,
    /// feet, legs, chest, head, body, saddle).
    pub equipment: Vec<(String, LootStack)>,
    /// `Nameable.getCustomName` as the `custom_name` component's tag
    /// (`CopyNameFunction`'s source). None without a custom name.
    pub custom_name: Option<Tag>,
    /// The entity saved without its id (`NbtPredicate.getEntityTagToCompare`,
    /// what a `nbt` predicate and `CopyCustomDataFunction`'s context NBT
    /// provider read), when the capture site held one
    /// ([`LootData::reads_entity_nbt`]). None where it did not: the predicate
    /// then fails and the source yields nothing, as vanilla's absent
    /// parameter does.
    pub nbt: Option<Tag>,
    /// A player's `ResolvableProfile` in its saved form (`name`, `id`,
    /// `properties`), for `FillPlayerHeadFunction`. Only a player carries one.
    pub profile: Option<Tag>,
    /// The entity's score in each objective that has one
    /// (`Scoreboard.getPlayerScoreInfo`), for `EntityHasScoreCondition`.
    pub scores: BTreeMap<String, i32>,
    /// `LivingEntity.getActiveEffectsMap`, for `MobEffectsPredicate`.
    pub effects: Vec<LootEffect>,
}
/// An active `MobEffectInstance`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LootEffect {
    /// Effect id (`minecraft:oozing`).
    pub id: String,
    pub amplifier: i32,
    /// -1 when infinite.
    pub duration: i32,
    pub ambient: bool,
    pub visible: bool,
}
impl LootEntity {
    pub fn new(kind: &str) -> Self {
        Self {
            kind: kind.to_owned(),
            living: true,
            ..Self::default()
        }
    }
    /// The components `Entity.get` answers, as far as the capture holds them:
    /// what `copy_components` can take from the entity. An entity always has
    /// custom data, empty by default (`CustomData.EMPTY`), and a drop gets even that.
    pub fn components(&self) -> Vec<(String, Tag)> {
        let text = |value: Option<&String>| value.map(|v| Tag::String(v.as_str().into()));
        [
            ("custom_name", self.custom_name.clone()),
            ("profile", self.profile.clone()),
            (
                "custom_data",
                self.custom_data
                    .clone()
                    .or_else(|| Some(Tag::Compound(Default::default()))),
            ),
            (
                "sheep/color",
                text(self.sheep.as_ref().map(|(color, _)| color)),
            ),
            ("frog/variant", text(self.frog_variant.as_ref())),
            ("chicken/variant", text(self.chicken_variant.as_ref())),
            ("villager/variant", text(self.villager_variant.as_ref())),
        ]
        .into_iter()
        .filter_map(|(id, tag)| Some((format!("minecraft:{id}"), tag?)))
        .collect()
    }
    pub fn item(&self, slot: &str) -> Option<&LootStack> {
        self.equipment
            .iter()
            .find(|(s, i)| s == slot && !i.is_empty())
            .map(|(_, i)| i)
    }
}
/// A `DamageSource`: its damage type and the entities behind it.
#[derive(Clone, Debug, Default)]
pub struct LootDamage {
    /// Damage type id (`minecraft:player_attack`).
    pub kind: String,
    /// `getEntity`: the attacker (the shooter of a projectile).
    pub source: Option<LootEntity>,
    /// `getDirectEntity`: the projectile, or the attacker itself.
    pub direct: Option<LootEntity>,
    /// `DamageSource.isDirect` (`causingEntity == directEntity`): when `Some`,
    /// checked by entity identity rather than entity type. `None` falls back to
    /// comparing `source` and `direct` kinds (with two absent entities counting
    /// as direct).
    pub is_direct: Option<bool>,
}
/// The parameters of `LivingEntity.dropFromLootTable`.
#[derive(Clone, Debug, Default)]
pub struct EntityLootParams {
    pub this: LootEntity,
    pub damage: Option<LootDamage>,
    /// `LAST_DAMAGE_PLAYER`: set when a player killed the entity.
    pub player: Option<LootEntity>,
    /// The killing player's luck.
    pub luck: f32,
    /// `LootContextParams.ORIGIN` of the roll: for an entity's death, the
    /// dead entity's position (`LivingEntity.dropFromLootTable` sets it);
    /// `Enchantment.damageContext` sets it to the victim's position for the
    /// equipment-drop effects. None where the caller did not name one.
    pub origin: Option<[f64; 3]>,
}
mod item_helpers;
pub use item_helpers::{
    AttributeAddition, DYE_TEXTURE_DIFFUSE, EQUIPMENT_SLOTS, EnchantedLevel, ExplosionParts,
    MAX_LOOT_LEVEL, VANILLA_POTIONS, apply_dyes, apply_value_effect, attribute_modifiers_tag,
    attribute_rows_from_tag, explosion_from_json, explosion_parts, explosion_tag, level_value,
    limited_count, list_operation, list_operation_capped, recipe_result_id, value_in_range,
};
use item_helpers::{canonical_ingredient, int_bounds, slot_in_group, slot_range_equipment};
mod nbt_path;
pub use nbt_path::{apply_copy_ops, custom_data_matches, nbt_predicate_tag};
use nbt_path::{json_tag, tag_merge_into};

impl LootStack {
    /// The stack's component patch as saved: the modelled fields, then the patch over them.
    pub fn patch(&self) -> horizon_core::nbt::Compound {
        let mut components = horizon_core::nbt::Compound::new();
        let put = |components: &mut horizon_core::nbt::Compound, id: &str, tag: Tag| {
            components.insert(id.into(), tag);
        };
        if self.damage != 0 {
            put(&mut components, "minecraft:damage", Tag::Int(self.damage));
        }
        if !self.enchantments.is_empty() {
            let levels = Tag::compound([("levels", levels_tag(&self.enchantments))]);
            put(&mut components, self.enchantments_id(), levels);
        }
        if let Some(potion) = &self.potion {
            put(
                &mut components,
                "minecraft:potion_contents",
                Tag::compound([("potion", Tag::String(potion.as_str().into()))]),
            );
        }
        if let Some(amplifier) = self.ominous_amplifier.filter(|a| *a > 0) {
            put(
                &mut components,
                "minecraft:ominous_bottle_amplifier",
                Tag::Int(amplifier),
            );
        }
        if !self.stew_effects.is_empty() {
            let effects = self
                .stew_effects
                .iter()
                .map(|(id, duration)| {
                    let mut fields = vec![("id", Tag::String(id.as_str().into()))];
                    if *duration != 160 {
                        fields.push(("duration", Tag::Int(*duration)));
                    }
                    Tag::compound(fields)
                })
                .collect();
            put(
                &mut components,
                "minecraft:suspicious_stew_effects",
                Tag::List(effects),
            );
        }
        for (id, text) in &self.names {
            put(
                &mut components,
                id,
                horizon_core::json_nbt::json_to_tag(text).unwrap_or(Tag::End),
            );
        }
        for (id, value) in &self.components {
            match value {
                Some(tag) => {
                    let removed: horizon_core::nbt::JavaString = format!("!{id}").as_str().into();
                    components.remove(&removed);
                    put(&mut components, id, tag.clone());
                }
                None => {
                    // A removal is a `!`-prefixed empty-compound patch entry,
                    // as the item layer reads them, so a template keeps the
                    // removal instead of merely dropping the modelled entry:
                    // a plain absence would read back as the item's default.
                    let key: horizon_core::nbt::JavaString = id.as_str().into();
                    components.remove(&key);
                    let removed: horizon_core::nbt::JavaString = format!("!{id}").as_str().into();
                    components.insert(removed, Tag::Compound(Default::default()));
                }
            }
        }
        components
    }
}

impl LootData {
    /// A stack from its saved template, as `PatchedDataComponentMap.fromPatch` reads it:
    /// what the item's defaults make redundant is dropped.
    pub fn stack_from_template(&self, tag: &Tag) -> Option<LootStack> {
        let Some(Tag::String(item)) = tag.get("id") else {
            return None;
        };
        let mut stack = LootStack::new(&loot_id(&item.to_string_lossy()));
        let int = |t: &Tag| crate::item_predicate::int_of(t).map(|v| v as i32);
        stack.count = tag.get("count").and_then(int).unwrap_or(1);
        let Some(Tag::Compound(components)) = tag.get("components") else {
            return Some(stack);
        };
        for (id, value) in components {
            let id = id.to_string_lossy();
            if let Some(removed) = id.strip_prefix('!') {
                self.remove_component(&mut stack, &loot_id(removed));
                continue;
            }
            let id = loot_id(&id);
            match id.as_str() {
                id if id == stack.enchantments_id()
                    && !stack_components::levels(value).is_empty() =>
                {
                    stack.enchantments = stack_components::levels(value);
                }
                "minecraft:damage" | "minecraft:ominous_bottle_amplifier" => {
                    self.set_number(&mut stack, &id, int(value).unwrap_or(0));
                }
                _ => self.set_component(&mut stack, &id, value.clone()),
            }
        }
        Some(stack)
    }
}

/// An id as written in a table, with the `minecraft` namespace its codecs
/// default a bare or empty-namespace name to.
fn loot_id(id: &str) -> String {
    crate::datafix::dynamic::namespaced(id)
}

/// `data/<ns>/<kind>/` of every namespace, as `ns:path`: vanilla's, and in
/// a content mods' root theirs (docs/modpacks.md), whose chests name their
/// own loot tables.
#[path = "loot_conditions.rs"]
mod loot_conditions;
use loot_conditions::{overlay_map, overlay_recipes};
mod predicates;
pub use predicates::load_predicates;

/// Loot tables by id. Each is kept as its JSON text and read into a [`Value`]
/// the first time it is rolled: of vanilla's ~1,450 tables a game rolls a
/// few, and as `Value`s they took ~7 MB for 0.6 MB of JSON. Every table was
/// read whole when it loaded, so reading it again cannot fail.
#[derive(Debug, Default)]
pub struct LootTables(HashMap<String, LazyJson>);
impl LootTables {
    /// The table `id`.
    pub fn get(&self, id: &str) -> Option<&Value> {
        self.0.get(id).map(LazyJson::get)
    }
    pub fn contains_key(&self, id: &str) -> bool {
        self.0.contains_key(id)
    }
    /// The tables' ids, in no order.
    pub fn ids(&self) -> impl Iterator<Item = &str> {
        self.0.keys().map(String::as_str)
    }
    pub fn len(&self) -> usize {
        self.0.len()
    }
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}
/// Each table kept as its JSON, the last of an id winning as in a map.
impl FromIterator<(String, Value)> for LootTables {
    fn from_iter<I: IntoIterator<Item = (String, Value)>>(tables: I) -> Self {
        Self(
            tables
                .into_iter()
                .map(|(id, table)| (id, LazyJson::new(&table)))
                .collect(),
        )
    }
}
impl std::ops::Index<&str> for LootTables {
    type Output = Value;
    /// As a map indexes: panics on a missing table.
    fn index(&self, id: &str) -> &Value {
        self.get(id).unwrap_or_else(|| panic!("no loot table {id}"))
    }
}

/// The loot tables of every namespace in `root`'s `data/`, with `overlay`'s
/// over them. Shared while one is alive: `Items` and [`LootData`] of the
/// same root and packs hold one map, not a copy each (7 MB). The key holds
/// the packs' bytes and each root file's size and modification time, so a
/// table changed on disk is read again rather than taken from a held map.
pub fn shared_tables(root: &Path, overlay: &PackOverlay) -> io::Result<Arc<LootTables>> {
    static LOADED: Mutex<Vec<(u64, Weak<LootTables>)>> = Mutex::new(Vec::new());
    let key = {
        use std::hash::{DefaultHasher, Hash, Hasher};
        let mut hasher = DefaultHasher::new();
        root.hash(&mut hasher);
        overlay.conditions.hash(&mut hasher);
        let data = root.join("data");
        let mut namespaces: Vec<_> = fs::read_dir(&data)
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path())
            .collect();
        namespaces.sort();
        for namespace in namespaces {
            hash_files(&namespace.join("loot_table"), &mut hasher);
        }
        overlay
            .kind("loot_table")
            .for_each(|file| file.hash(&mut hasher));
        overlay.hidden.hash(&mut hasher);
        hasher.finish()
    };
    let held = |loaded: &mut Vec<(u64, Weak<LootTables>)>| {
        loaded.retain(|(_, tables)| tables.strong_count() > 0);
        loaded
            .iter()
            .find(|(k, _)| *k == key)
            .and_then(|(_, tables)| tables.upgrade())
    };
    if let Some(tables) = held(&mut LOADED.lock().unwrap_or_else(|e| e.into_inner())) {
        return Ok(tables);
    }
    let mut tables: HashMap<String, LazyJson> = HashMap::new();
    let data_dir = root.join("data");
    for ns in crate::json_folder::namespaces(&data_dir) {
        let dir = data_dir.join(&ns).join("loot_table");
        let Ok(folder) = crate::json_folder::read(&dir) else {
            continue;
        };
        for file in folder
            .files
            .iter()
            .filter(|file| !overlay.hides(&ns, &format!("loot_table/{}.json", file.name)))
        {
            let bytes = file.bytes()?;
            let text = std::str::from_utf8(bytes)
                .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
            let id = format!("{ns}:{}", file.name);
            tables.insert(id, LazyJson::from_json_str(text)?);
        }
    }
    for (id, files) in overlay.kind("loot_table") {
        let Ok(value) = serde_json::from_slice::<Value>(PackOverlay::top(files)) else {
            continue;
        };
        tables.insert(id.to_owned(), LazyJson::new(&value));
    }
    // Evaluate conditions only on the effective winning table, matching `overlay_map`.
    tables.retain(|id, lazy| {
        // Escaped keys can spell a condition without the literal substring.
        (!lazy.json().contains("conditions") && !lazy.json().contains('\\'))
            || overlay.conditions.allows_id(&lazy.read(), "loot_table", id)
    });
    let tables = LootTables(tables);
    let mut loaded = LOADED.lock().unwrap_or_else(|e| e.into_inner());
    // Another thread may have loaded the same tables meanwhile: keep one.
    if let Some(tables) = held(&mut loaded) {
        return Ok(tables);
    }
    let tables = Arc::new(tables);
    loaded.push((key, Arc::downgrade(&tables)));
    Ok(tables)
}

/// A native mod's hook point (docs/modding/src/how-to/native-mods.md), declared in `hooks/` with the game's:
/// the loot table `id` (`minecraft:chests/simple_dungeon`, `minecraft:blocks/stone`,
/// `minecraft:entities/zombie`) as it loads, its JSON after the data packs', before anything
/// rolls it (NeoForge's `LootTableLoadEvent`, Fabric's `LootTableEvents.MODIFY`). Add pools to
/// `table["pools"]` or entries to a pool's `entries`, change or replace it (no pools: it drops
/// nothing; keep its `random_sequence` when replacing it, as a mob's table without one drops
/// nothing). Called once per table in id order when the server loads or reloads its data, with the
/// `DataLoadContext` of that owning load (`origin()` is always `ServerDataLoad`: the client never loads
/// loot tables, so the hook never fires there).
#[inline(never)]
pub fn native_loot_table_load(context: &LoadContext, id: &str, table: &mut Value) {
    crate::native_load_hooks::loot_table_load(context, id, table);
}

#[path = "loot/enchantment_answers.rs"]
mod enchantment_answers;
#[path = "loot/load_resources.rs"]
mod load_resources;
#[path = "loot/stack_components.rs"]
mod stack_components;
use crate::item_predicate::{ItemLookup, int_of, matches_stack, tag_str, unsigned_byte_of};
pub use stack_components::{same_component, same_text};
pub mod nesting;
pub mod number_math;
#[cfg(test)]
mod roll_depth_tests;
use load_resources::{hash_files, load_kind};
use stack_components::levels_tag;

fn cost(v: &Value) -> (i32, i32) {
    (
        v["base"].as_i64().unwrap_or(0) as i32,
        v["per_level_above_first"].as_i64().unwrap_or(0) as i32,
    )
}

impl LootData {
    /// Load tables, modifiers, predicates, tags and recipes from `data/`,
    /// and item metadata from the owning load's default-component snapshot.
    /// `overlay` adds a world's data packs over the resource root.
    pub fn load(
        root: &Path,
        overlay: &PackOverlay,
        defaults: &crate::item_defaults::ItemDefaults,
    ) -> io::Result<Self> {
        let damage = root
            .join("damage-catalog.json")
            .try_exists()?
            .then(|| crate::damage_source::Catalog::load(root, overlay))
            .transpose()?;
        Self::load_with_damage(root, overlay, defaults, damage)
    }

    /// Use the owning world's frozen registry with its current, already reloaded tags.
    pub fn load_with_damage(
        root: &Path,
        overlay: &PackOverlay,
        defaults: &crate::item_defaults::ItemDefaults,
        damage_types: Option<crate::damage_source::Catalog>,
    ) -> io::Result<Self> {
        Self::load_with_registries(root, overlay, defaults, damage_types, None)
    }

    /// `MinecraftServer.reloadResources` replaces loot tables and tags while
    /// enchantments keep the definitions selected when the world opened.
    pub fn load_with_registries(
        root: &Path,
        overlay: &PackOverlay,
        defaults: &crate::item_defaults::ItemDefaults,
        damage_types: Option<crate::damage_source::Catalog>,
        enchantment_entries: Option<&BTreeMap<String, Value>>,
    ) -> io::Result<Self> {
        let all = root.join("data");
        let tables = shared_tables(root, overlay)?;
        let global_loot_modifiers = modifiers::load(root, overlay, &tables);
        let mut modifiers = HashMap::new();
        load_kind(&all, "item_modifier", &mut modifiers, overlay)?;
        overlay_map(overlay, "item_modifier", &mut modifiers);
        let predicates = load_predicates(root, overlay)?;
        let items = defaults
            .entries()
            .iter()
            .map(|(name, c)| {
                (
                    name.clone(),
                    ItemFacts {
                        max_stack: c["minecraft:max_stack_size"].as_i64().unwrap_or(64) as i32,
                        max_damage: c["minecraft:max_damage"].as_i64().unwrap_or(0) as i32,
                        has_max_damage: c.get("minecraft:max_damage").is_some(),
                        has_damage: c.get("minecraft:damage").is_some(),
                        has_unbreakable: c.get("minecraft:unbreakable").is_some(),
                        enchantable: c["minecraft:enchantable"]["value"]
                            .as_i64()
                            .map(|v| v as i32),
                    },
                )
            })
            .collect();
        // Standalone loads have no owning world. Read all namespaces in
        // the same identifier order as the world's enchantment registry.
        let loaded;
        let entries = if let Some(entries) = enchantment_entries {
            entries
        } else {
            let mut raw = HashMap::new();
            load_kind(&all, "enchantment", &mut raw, overlay)?;
            overlay_map(overlay, "enchantment", &mut raw);
            loaded = raw.into_iter().collect::<BTreeMap<_, _>>();
            &loaded
        };
        let enchantments: Vec<Enchantment> = entries
            .iter()
            .map(|(name, e)| Enchantment {
                name: name.clone(),
                supported: e["supported_items"].clone(),
                primary: e.get("primary_items").cloned(),
                exclusive: e.get("exclusive_set").cloned().unwrap_or(Value::Null),
                max_level: e["max_level"].as_i64().unwrap_or(1) as i32,
                weight: e["weight"].as_i64().unwrap_or(1) as i32,
                min_cost: cost(&e["min_cost"]),
                max_cost: cost(&e["max_cost"]),
                slots: e["slots"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect(),
                effects: crate::enchantment_ids::effects(&e["effects"]),
            })
            .collect();
        let mut binding = holder_sets::Binding::load(root, overlay, &items, &enchantments)?;
        for (registry, entries) in [("predicate", &predicates), ("item_modifier", &modifiers)] {
            let mut ids: Vec<_> = entries.keys().cloned().collect();
            ids.sort_unstable();
            binding.universes.insert(registry, ids);
        }
        let (tags, frozen_tag_registries) = loot_tags::bind(root, overlay, &binding)?;
        let mut recipes = HashMap::new();
        load_kind(&all, "recipe", &mut recipes, overlay)?;
        overlay_recipes(overlay, &items, &tags, &mut recipes);
        let mut ids: Vec<&String> = recipes.keys().collect();
        ids.sort();
        let smelting = ids
            .into_iter()
            .map(|id| &recipes[id])
            .filter(|r| r["type"] == "minecraft:smelting")
            .filter_map(|r| {
                let result = recipe_result_id(&r["result"])?;
                let count = r["result"]["count"].as_i64().unwrap_or(1) as i32;
                Some((canonical_ingredient(&r["ingredient"]), result, count))
            })
            .collect();
        let mut loaded = Self {
            holder_sets: Default::default(),
            tables,
            modifiers,
            predicates,
            items,
            defaults: defaults.entries_shared(),
            enchantments,
            support_answers: Default::default(),
            primary_answers: Default::default(),
            tags,
            frozen_tag_registries,
            damage_types,
            smelting,
            global_loot_modifiers,
            reads_entity_nbt: Default::default(),
        };
        binding.snapshot(&mut loaded)?;
        loaded.qualify_enchantments();
        loaded.holder_sets = binding;
        Ok(loaded)
    }
    /// The table snapshot used by this loot data.
    pub fn tables(&self) -> &Arc<LootTables> {
        &self.tables
    }
    /// The loaded global loot modifiers of this snapshot.
    pub fn global_loot_modifiers(&self) -> &GlobalLootModifiers {
        &self.global_loot_modifiers
    }

    /// Apply native load hooks to a private server snapshot, leaving shared raw tables unchanged.
    /// `context` is the owning server data load's. Invalid holder-set objects refuse
    /// the replacement snapshot with a table and field-qualified error.
    pub fn apply_native_table_loads(&mut self, context: &LoadContext) -> io::Result<()> {
        let mut ids: Vec<_> = self.tables.0.keys().collect();
        ids.sort();
        self.tables = Arc::new(
            ids.into_iter()
                .map(|id| {
                    let mut table = self.tables[id.as_str()].clone();
                    native_loot_table_load(context, id, &mut table);
                    self.holder_sets.walk(
                        &format!("native loot_table {id}"),
                        &mut table,
                        &self.tags,
                    )?;
                    Ok((id.clone(), table))
                })
                .collect::<io::Result<LootTables>>()?,
        );
        self.reads_entity_nbt = Default::default();
        Ok(())
    }
    /// Whether any loaded table, modifier, predicate or enchantment may read an
    /// entity's saved data, as no vanilla one does: only then is
    /// [`LootEntity::nbt`] worth making. The text is searched, nothing is read.
    pub fn reads_entity_nbt(&self) -> bool {
        *self.reads_entity_nbt.get_or_init(|| {
            let reads = |json: &str| {
                [
                    "minecraft:nbt\"",
                    "\":nbt\"",
                    "\"nbt\"",
                    "copy_custom_data\"",
                ]
                .iter()
                .any(|name| json.contains(name))
            };
            let any = |mut values: Box<dyn Iterator<Item = &Value> + '_>| {
                values.any(|value| reads(&value.to_string()))
            };
            self.tables.0.values().any(|table| reads(table.json()))
                || any(Box::new(self.modifiers.values()))
                || any(Box::new(self.predicates.values()))
                || any(Box::new(self.enchantments.iter().map(|e| &e.effects)))
                || any(Box::new(
                    (self.global_loot_modifiers.entries().iter())
                        .filter_map(|modifier| modifier.condition.as_ref()),
                ))
        })
    }

    pub fn has_table(&self, table: &str) -> bool {
        self.tables.contains_key(table)
    }
    /// The table's `random_sequence` (where `getRandomItems` draws from).
    pub fn random_sequence(&self, table: &str) -> Option<&str> {
        self.tables.get(table)?["random_sequence"].as_str()
    }
    pub fn max_stack(&self, item: &str) -> i32 {
        self.facts(item).max_stack
    }
    pub fn max_damage(&self, item: &str) -> i32 {
        self.facts(item).max_damage
    }
    /// Whether the item carries `minecraft:max_damage` by default.
    pub fn has_max_damage_component(&self, item: &str) -> bool {
        self.facts(item).has_max_damage
    }
    /// Whether the item carries `minecraft:damage` by default.
    pub fn has_damage_component(&self, item: &str) -> bool {
        self.facts(item).has_damage
    }
    /// Whether the item carries `minecraft:unbreakable` by default.
    pub fn has_unbreakable_component(&self, item: &str) -> bool {
        self.facts(item).has_unbreakable
    }
    /// Whether a registry tag (`entity_type`, `damage_type`, `item`...) holds `id`.
    pub fn in_tag(&self, registry: &str, tag: &str, id: &str) -> bool {
        loot_tags::members(&self.tags, registry, tag).any(|m| m == id)
    }
    /// Whether `damage_type` is in the damage type tag `tag`. `None` for an unknown damage type
    /// or when no damage types were loaded.
    pub(super) fn damage_type_in_tag(&self, damage_type: &str, tag: &str) -> Option<bool> {
        let catalog = self.damage_types.as_ref()?;
        Some(catalog.in_tag(catalog.id(damage_type)?, tag))
    }
    /// `EnchantmentHelper.getEnchantmentLevel(enchantment, entity)`: the best
    /// level on the items in the enchantment's slots.
    pub fn enchantment_level(&self, enchantment: &str, entity: &LootEntity) -> i32 {
        let Some(e) = self.enchantments.iter().find(|e| e.name == enchantment) else {
            return 0;
        };
        if !entity.living {
            return 0;
        }
        EQUIPMENT_SLOTS
            .iter()
            .filter(|slot| e.slots.iter().any(|g| slot_in_group(slot, g)))
            .filter_map(|slot| entity.item(slot))
            .map(|stack| item_level(stack, enchantment))
            .max()
            .unwrap_or(0)
    }
    /// Whether an item carries an enchantment with `prevent_equipment_drop`.
    pub fn prevents_equipment_drop(&self, stack: &LootStack) -> bool {
        stack.enchantments.iter().any(|(name, _)| {
            self.enchantments.iter().any(|e| {
                &e.name == name && !e.effects["minecraft:prevent_equipment_drop"].is_null()
            })
        })
    }
    /// `EnchantmentHelper.processEquipmentDropChance`: the `equipment_drops` effects
    /// (Looting) for a victim on `params.this`, then those for an attacker on the
    /// damage's attacker, applied to `chance`. For a dying mob's equipment
    /// `Mob.dropCustomDeathLoot` passes the attacker as the entity: `params.this`.
    /// `random` is the dying mob's; vanilla rolls the effects with the entity's and their
    /// requirements with the level's, which no caller has at hand here.
    pub fn equipment_drop_chance(
        &self,
        params: &EntityLootParams,
        chance: f32,
        random: &mut impl RandomSource,
    ) -> f32 {
        // Enchantment.damageContext: the entity's position as ORIGIN, no
        // luck and no killing player. Each effect's own level is carried
        // as ENCHANTMENT_LEVEL while its requirements are evaluated (in
        // `equipment_drops`).
        let origin = params.origin.or(params.this.position);
        let damage_params = EntityLootParams {
            this: params.this.clone(),
            damage: params.damage.clone(),
            player: None,
            luck: 0.0,
            origin,
        };
        let mut c = Context {
            query: query::current_query(),
            data: self,
            random,
            biome: None,
            visited: Vec::new(),
            luck: 0.0,
            open_water: None,
            entity: Some(&damage_params),
            enchanted_level: None,
            origin,
            enchant_level: 0,
            thrown: false,
        };
        let mut chance = chance;
        c.equipment_drops(&params.this, "victim", &mut chance);
        if let Some(attacker) = params
            .damage
            .as_ref()
            .and_then(|d| d.source.as_ref())
            .filter(|a| a.living)
        {
            c.equipment_drops(attacker, "attacker", &mut chance);
        }
        chance
    }
    /// Tag members in tag order (nested tags expanded in place, duplicates
    /// dropped).
    fn tag(&self, registry: &str, name: &str) -> Vec<String> {
        loot_tags::members(&self.tags, registry, name)
            .cloned()
            .collect()
    }
    /// The successfully bound tag names of `registry`, sorted.
    fn tag_names_of(&self, registry: &str) -> Vec<String> {
        let Some(tags) = self.tags.get(registry) else {
            return Vec::new();
        };
        let mut names: Vec<String> = tags.keys().cloned().collect();
        names.sort_unstable();
        names
    }
    /// A published HolderSet: "#tag", "id" or resolved IDs. Objects bind at load.
    fn holder_set(&self, registry: &str, v: &Value) -> Vec<String> {
        match v {
            Value::String(s) => match s.strip_prefix('#') {
                Some(tag) => self.tag(registry, &crate::datafix::dynamic::namespaced(tag)),
                None => vec![loot_id(s)],
            },
            Value::Array(a) => a.iter().filter_map(Value::as_str).map(loot_id).collect(),
            _ => Vec::new(),
        }
    }
    fn item_in(&self, item: &str, set: &Value) -> bool {
        match set {
            Value::Array(entries) => entries.iter().any(|entry| self.item_in(item, entry)),
            Value::String(s) if !s.starts_with('#') => {
                s == item || crate::datafix::dynamic::namespaced_eq(s, item)
            }
            _ => self.holder_set("item", set).iter().any(|i| i == item),
        }
    }
    fn facts(&self, item: &str) -> ItemFacts {
        self.items.get(item).copied().unwrap_or(ItemFacts {
            max_stack: 64,
            ..ItemFacts::default()
        })
    }

    /// LootTable.getRandomItems for an entity context: the generated stacks
    /// after the stack splitter, in order. `random` is the table's random
    /// sequence (or the level random) and is advanced.
    pub fn roll_entity<R: RandomSource + Clone>(
        &self,
        table: &str,
        random: &mut R,
        params: &EntityLootParams,
    ) -> Vec<LootStack> {
        self.roll_entity_with(table, random, params, None)
    }
    /// [`Self::roll_entity`] for a death, with `level` asked each time
    /// `enchanted_count_increase` or `random_chance_with_enchanted_bonus`
    /// reads the attacker's level.
    pub fn roll_death_entity<R: RandomSource + Clone>(
        &self,
        table: &str,
        random: &mut R,
        params: &EntityLootParams,
        level: &mut EnchantedLevel<'_, R>,
    ) -> Vec<LootStack> {
        self.roll_entity_with(table, random, params, Some(level))
    }
    fn roll_entity_with<'a, R: RandomSource + Clone>(
        &'a self,
        table: &str,
        random: &mut R,
        params: &'a EntityLootParams,
        enchanted_level: Option<&'a mut EnchantedLevel<'a, R>>,
    ) -> Vec<LootStack> {
        let Some(json) = self.tables.get(table) else {
            return Vec::new();
        };
        let mut c = Context {
            query: query::current_query(),
            data: self,
            random,
            biome: None,
            visited: Vec::new(),
            luck: params.luck,
            open_water: None,
            entity: Some(params),
            enchanted_level,
            origin: params.origin,
            enchant_level: 0,
            thrown: false,
        };
        let mut items = Vec::new();
        c.table_raw(table, json, &mut |c, stack| c.data.split(stack, &mut items));
        c.finish_root(Some(table), &mut items);
        items
    }
    /// LootTable.getRandomItems with an empty context (a trial spawner's
    /// reward): the stacks after the stack splitter. `random` is the table's
    /// random sequence (or the level random) and is advanced.
    pub fn roll_split<R: RandomSource + Clone>(
        &self,
        table: &str,
        random: &mut R,
    ) -> Vec<LootStack> {
        self.roll_container_with(table, random, ContainerLootContext::default())
            .unwrap_or_default()
    }
    /// The function `f` on one stack, its `condition` already tested: for the items engine,
    /// which runs its own conditions and its own `sequence`, `filtered` and `discard`.
    pub fn run_function<R: RandomSource>(
        &self,
        f: &Value,
        stack: LootStack,
        random: &mut R,
    ) -> LootStack {
        let mut c = Context {
            query: query::current_query(),
            data: self,
            random,
            biome: None,
            visited: Vec::new(),
            luck: 0.0,
            open_water: None,
            entity: None,
            enchanted_level: None,
            origin: None,
            enchant_level: 0,
            thrown: false,
        };
        c.run(f, stack)
    }
    /// The item modifiers a `modifier` string names (`HolderSet`): an id, or a tag's in order.
    /// The caller guards each id with [`nesting::follow`].
    pub fn named_modifiers(&self, name: &Value) -> Vec<(String, &Value)> {
        let ids = self.holder_set("item_modifier", name).into_iter();
        ids.filter_map(|id| self.modifiers.get(&id).map(|f| (id, f)))
            .collect()
    }
    /// `FilteredFunction.run`: the function `stack` goes on to. A map still to be searched
    /// counts as found, and is `required` when not finding it would discard the stack.
    pub fn filtered_branch<'f>(&self, f: &'f Value, stack: &mut LootStack) -> &'f Value {
        let branch = |pass| if pass { &f["on_pass"] } else { &f["on_fail"] };
        let pass = self.item_matches(&f["item_filter"], stack);
        if let Some(search) = stack.exploration.take() {
            stack.map = false;
            let unfound = self.item_matches(&f["item_filter"], stack);
            let required = search.required
                || unfound != pass && self.discards(branch(unfound), &mut HashMap::new());
            stack.map = true;
            stack.exploration = Some(Box::new(ExplorationMap {
                required,
                ..*search
            }));
        }
        branch(pass)
    }
    /// Whether the `modifier` `m` discards every stack. `known` holds the answers for the named
    /// ones, which can name each other over and over.
    fn discards(&self, m: &Value, known: &mut HashMap<String, bool>) -> bool {
        let Some(_level) = nesting::enter() else {
            return false;
        };
        match m {
            Value::String(_) => self.named_modifiers(m).into_iter().any(|(id, f)| {
                if let Some(answer) = known.get(&id) {
                    return *answer;
                }
                let answer =
                    nesting::follow("modifier", &id).is_some_and(|_active| self.discards(f, known));
                known.insert(id, answer);
                answer
            }),
            Value::Array(list) => list.iter().any(|f| self.discards(f, known)),
            _ if !m["condition"].is_null() => false,
            _ => match m["type"].as_str().map(full).as_deref() {
                Some("minecraft:discard") => true,
                Some("minecraft:sequence") => self.discards(&m["functions"], known),
                Some("minecraft:filtered") => {
                    self.discards(&m["on_pass"], known) && self.discards(&m["on_fail"], known)
                }
                _ => false,
            },
        }
    }
    /// `ItemStack.getMaxStackSize` of a rolled stack: its last `max_stack_size`
    /// patch, 1 when that patch removes it (`getOrDefault(MAX_STACK_SIZE, 1)`;
    /// the patch's `"!minecraft:max_stack_size"` key, or a null value), else its
    /// item's.
    fn stack_max(&self, stack: &LootStack) -> i32 {
        const KEY: &str = "minecraft:max_stack_size";
        let patch = stack
            .components
            .iter()
            .rev()
            .find(|(id, _)| id.strip_prefix('!').unwrap_or(id) == KEY);
        match patch {
            Some((id, _)) if id.starts_with('!') => 1,
            Some((_, Some(Tag::Byte(n)))) => i32::from(*n),
            Some((_, Some(Tag::Short(n)))) => i32::from(*n),
            Some((_, Some(Tag::Int(n)))) => *n,
            Some((_, None)) => 1,
            _ => self.facts(&stack.item).max_stack,
        }
        .max(1)
    }
    /// LootTable.createStackSplitter (every item is enabled).
    fn split(&self, stack: LootStack, items: &mut Vec<LootStack>) {
        let max = self.stack_max(&stack);
        if stack.count < max {
            items.push(stack);
        } else {
            let mut count = stack.count;
            while count > 0 {
                let mut copy = stack.clone();
                copy.count = max.min(count);
                count -= copy.count;
                items.push(copy);
            }
        }
    }
}

mod eval;
use eval::{Context, next_int, shuffle, shuffle_and_split};
mod functions;
use functions::{int_value, item_level};
#[cfg(test)]
use functions::{set_enchantments, weighted_enchantment};
mod location;
pub use location::{block_predicate_matches, evaluate_location_check};

#[cfg(test)]
fn write_test_pack(root: &Path, files: &[(&str, &str)]) {
    for &(name, text) in files {
        let path = root.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }
}

#[cfg(test)]
fn load_test_loot(root: &Path) -> LootData {
    let defaults = crate::item_defaults::read(root).unwrap();
    LootData::load(root, &PackOverlay::NONE, &defaults).unwrap()
}

#[cfg(test)]
#[path = "loot/tests/namespace_tests.rs"]
mod namespace_tests;
#[cfg(test)]
#[path = "loot/tests/native_kinds_tests.rs"]
mod native_kinds_tests;
#[cfg(test)]
#[path = "recipe_result_tests.rs"]
mod recipe_result_tests;

#[cfg(test)]
#[path = "loot/tests/custom_data_predicate_tests.rs"]
mod custom_data_predicate_tests;
#[cfg(test)]
#[path = "loot/tests/damage_context_tests.rs"]
mod damage_context_tests;
#[cfg(test)]
#[path = "loot/tests/enchanted_level_tests.rs"]
mod enchanted_level_tests;
#[cfg(test)]
#[path = "loot_fill_tests.rs"]
mod fill_tests;
#[cfg(test)]
#[path = "loot/tests/location_check_biome_tests.rs"]
mod location_check_biome_tests;
#[cfg(test)]
#[path = "loot/tests/location_check_fields_tests.rs"]
mod location_check_fields_tests;

#[cfg(test)]
#[path = "loot/modifiers_tests.rs"]
mod modifiers_tests;

#[cfg(test)]
#[path = "loot/entity_scores_tests.rs"]
mod entity_scores_tests;

#[cfg(test)]
#[path = "loot/tests/entity_place_tests.rs"]
mod entity_place_tests;
#[cfg(test)]
#[path = "loot/tests/entity_state_tests.rs"]
mod entity_state_tests;
#[cfg(test)]
#[path = "loot/tests/slots_predicate_tests.rs"]
mod slots_predicate_tests;

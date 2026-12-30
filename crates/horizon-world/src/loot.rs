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
    /// The entity saved without its id (`Entity.saveWithoutId`, the entity
    /// source of `CopyCustomDataFunction`'s context NBT provider), when the
    /// capture site held one. None where it did not: that source then
    /// yields nothing, as vanilla's absent parameter does.
    pub nbt: Option<Tag>,
    /// A player's `ResolvableProfile` in its saved form (`name`, `id`,
    /// `properties`), for `FillPlayerHeadFunction`. Only a player carries one.
    pub profile: Option<Tag>,
    /// The entity's score in each objective that has one
    /// (`Scoreboard.getPlayerScoreInfo`), for `EntityHasScoreCondition`.
    pub scores: BTreeMap<String, i32>,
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
/// The most a table's read of an enchantment level counts as. A mod can answer
/// any level, and what it answers drives loops: a stack of that size splits one
/// stack at a time, and a binomial bonus draws once a level. `ItemEnchantments`
/// keeps vanilla's levels to 255, so vanilla's rolls never reach this.
pub const MAX_LOOT_LEVEL: i32 = 1024;
/// What a roll asks when it reads an attacker's enchantment level (NeoForge's
/// `EnchantedEntityLootEvent`): given the roll's random, the enchantment's id
/// and the level, the level to use. The random is the roll's own: whoever
/// answers can put it back in its home first, so draws made meanwhile keep
/// their order.
pub type EnchantedLevel<'a, R> = dyn FnMut(&mut R, &str, i32) -> i32 + 'a;
/// `EquipmentSlot.VALUES` order.
pub const EQUIPMENT_SLOTS: [&str; 8] = [
    "mainhand", "offhand", "feet", "legs", "chest", "head", "body", "saddle",
];
/// `EquipmentSlotGroup.test`.
fn slot_in_group(slot: &str, group: &str) -> bool {
    match group {
        "any" => true,
        "hand" => slot == "mainhand" || slot == "offhand",
        "armor" => matches!(slot, "feet" | "legs" | "chest" | "head" | "body"),
        _ => slot == group,
    }
}
/// `SlotRanges`' equipment ranges, as the `LootEntity.equipment` names they
/// cover. The container, ender chest, mob and horse inventories and a
/// player's cursor and crafting grid are slots a loot context's entity does
/// not expose, so a range naming those matches nothing.
fn slot_range_equipment(range: &str) -> &'static [&'static str] {
    match range {
        "weapon" | "weapon.mainhand" => &["mainhand"],
        "weapon.offhand" => &["offhand"],
        "weapon.*" => &["mainhand", "offhand"],
        "armor.head" => &["head"],
        "armor.chest" => &["chest"],
        "armor.legs" => &["legs"],
        "armor.feet" => &["feet"],
        "armor.body" => &["body"],
        "armor.*" => &["head", "chest", "legs", "feet", "body"],
        "saddle" => &["saddle"],
        _ => &[],
    }
}
/// The item a recipe's `result` names. `ItemStackTemplate.CODEC` and `TransmuteResult.CODEC`
/// read a stack's fields (`id`, `count`, `components`) or, as their alternative, a bare item id
/// (`Item.CODEC`): `"result": {"id": "mod:item"}` and `"result": "mod:item"` are the same item.
/// `Item.CODEC` reads the id through `Identifier.CODEC`, which is `Identifier.parse`: an id
/// written without a namespace (`"stick"`, `":stick"`) names `minecraft:stick`. The id is
/// canonical here, where the parse boundary is, so everything downstream that compares or sends
/// it already holds the name the item table knows. An id `Identifier.parse` refuses is returned
/// as written: whether such a recipe loads is the load's question, not this read's.
/// None for a stack without an `id` and for anything else, such as the `item` key of older
/// versions.
pub fn recipe_result_id(result: &Value) -> Option<String> {
    let id = match result {
        Value::String(id) => id,
        Value::Object(fields) => fields.get("id")?.as_str()?,
        _ => return None,
    };
    Some(parse_or_keep(id))
}
/// `Ingredient.CODEC` (`HolderSetCodec`): each id or `#tag` a smelting recipe's
/// ingredient names is read through `Identifier.parse` (`TagKey.hashedCodec` for
/// tags, `Item.CODEC` for items), so a bare one names `minecraft`'s. Canonical
/// here, at the load boundary, so `furnace_smelt`'s `item_in` matches the
/// canonical stack id and the tag table's canonical keys. An id `Identifier.parse`
/// refuses is kept as written, as `recipe_result_id` does.
fn canonical_ingredient(v: &Value) -> Value {
    let canonical = |s: &str| match s.strip_prefix('#') {
        Some(tag) => format!("#{}", parse_or_keep(tag)),
        None => parse_or_keep(s),
    };
    match v {
        Value::String(s) => Value::String(canonical(s)),
        Value::Array(a) => Value::Array(
            a.iter()
                .map(|e| match e {
                    Value::String(s) => Value::String(canonical(s)),
                    other => other.clone(),
                })
                .collect(),
        ),
        other => other.clone(),
    }
}
/// `LevelBasedValue.calculate`.
pub fn level_value(v: &Value, level: i32) -> f32 {
    match v {
        Value::Number(n) => n.as_f64().unwrap_or(0.) as f32,
        Value::Object(_) => match &*full(v["type"].as_str().unwrap_or("")) {
            "minecraft:linear" => {
                level_value(&v["base"], level)
                    + level_value(&v["per_level_above_first"], level) * (level - 1) as f32
            }
            "minecraft:constant" => level_value(&v["value"], level),
            "minecraft:clamped" => {
                let value = level_value(&v["value"], level);
                let min = v["min"].as_f64().unwrap_or(0.) as f32;
                let max = v["max"].as_f64().unwrap_or(0.) as f32;
                // Math.clamp: a NaN stays NaN. Unlike `f32::clamp`, min > max does not panic.
                if value < min {
                    min
                } else if value > max {
                    max
                } else {
                    value
                }
            }
            "minecraft:fraction" => {
                let denominator = level_value(&v["denominator"], level);
                if denominator == 0. {
                    0.
                } else {
                    level_value(&v["numerator"], level) / denominator
                }
            }
            "minecraft:exponent" => {
                let base = f64::from(level_value(&v["base"], level));
                horizon_core::jmath::pow(base, f64::from(level_value(&v["power"], level))) as f32
            }
            "minecraft:levels_squared" => {
                (level * level) as f32 + v["added"].as_f64().unwrap_or(0.) as f32
            }
            "minecraft:lookup" => {
                let values = v["values"].as_array().map_or(&[][..], Vec::as_slice);
                match values.get((level - 1).max(0) as usize) {
                    Some(x) if level >= 1 => x.as_f64().unwrap_or(0.) as f32,
                    _ => level_value(&v["fallback"], level),
                }
            }
            _ => 0.,
        },
        _ => 0.,
    }
}
/// `EnchantmentValueEffect.process`.
pub fn apply_value_effect(
    effect: &Value,
    level: i32,
    random: &mut impl RandomSource,
    value: f32,
) -> f32 {
    use horizon_core::jmath;
    let read = |field: &str| level_value(&effect[field], level);
    match effect["type"].as_str().unwrap_or("") {
        "minecraft:add" => value + read("value"),
        "minecraft:multiply" => value * read("factor"),
        "minecraft:set" => read("value"),
        "minecraft:exponential" => {
            let factor = jmath::pow(read("base").into(), read("exponent").into());
            (f64::from(value) * factor) as f32
        }
        "minecraft:remove_binomial" => {
            let p = read("chance");
            // Normal approximation for large counts (written as vanilla's negated tests).
            let large = value > 128.0 && value * p >= 20.0 && value * (1.0 - p) >= 20.0;
            let removed = if large {
                let miu = f64::from(value * p).floor();
                let sigma = f64::from(value * p * (1.0 - p)).sqrt();
                (jmath::round(miu + random.next_gaussian() * sigma) as i32).clamp(0, value as i32)
            } else {
                // One draw for each `i < value`: a fraction counts as a whole one.
                (0..value.ceil() as i32)
                    .filter(|_| random.next_float() < p)
                    .count() as i32
            };
            value - removed as f32
        }
        "minecraft:all_of" => effect["effects"]
            .as_array()
            .into_iter()
            .flatten()
            .fold(value, |v, e| apply_value_effect(e, level, random, v)),
        _ => value,
    }
}
/// `MinMaxBounds.Ints.matches` (a number or `{min, max}`).
/// `CustomDataPredicate` (`NbtPredicate.matches`): `pattern` is a typed
/// subset of the stack's custom data (`CustomData.matchedBy`,
/// `NbtUtils.compareNbt(pattern, data, true)`), and a stack without custom
/// data has `{}`. The pattern is SNBT, as data packs write it, or a JSON
/// object (`TagParser.LENIENT_CODEC`); one that is not a compound matches
/// nothing, where vanilla refuses to load the table.
pub fn custom_data_matches(pattern: &Value, data: Option<&horizon_core::nbt::Compound>) -> bool {
    let Some(Tag::Compound(pattern)) = nbt_predicate_tag(pattern) else {
        return false;
    };
    let empty = horizon_core::nbt::Compound::new();
    let data = data.unwrap_or(&empty);
    pattern
        .iter()
        .all(|(k, v)| horizon_core::nbt::compare_nbt(v, data.get(k)))
}
/// A tag written in a data pack's JSON: SNBT text read whole, or JSON as
/// DataFixerUpper's `JsonOps.convertTo(NbtOps)` turns it into NBT (whole
/// numbers in the smallest of byte, short, int and long; others a float
/// when exact, else a double; booleans as bytes).
pub fn nbt_predicate_tag(value: &Value) -> Option<Tag> {
    match value {
        Value::String(text) => {
            let (tag, used) = horizon_core::nbt::parse_snbt(text).ok()?;
            text[used..].trim().is_empty().then_some(tag)
        }
        _ => json_tag(value),
    }
}
fn json_tag(value: &Value) -> Option<Tag> {
    Some(match value {
        Value::Null => return None,
        Value::Bool(b) => Tag::Byte(i8::from(*b)),
        Value::String(s) => Tag::String(s.as_str().into()),
        Value::Number(n) => {
            let whole = n.as_i64().or_else(|| {
                let d = n.as_f64()?;
                (d.fract() == 0.0 && d >= i64::MIN as f64 && d < i64::MAX as f64)
                    .then_some(d as i64)
            });
            match whole {
                Some(l) if i8::try_from(l).is_ok() => Tag::Byte(l as i8),
                Some(l) if i16::try_from(l).is_ok() => Tag::Short(l as i16),
                Some(l) if i32::try_from(l).is_ok() => Tag::Int(l as i32),
                Some(l) => Tag::Long(l),
                None => {
                    let d = n.as_f64()?;
                    if f64::from(d as f32) == d {
                        Tag::Float((d as f32).to_bits())
                    } else {
                        Tag::Double(d.to_bits())
                    }
                }
            }
        }
        Value::Array(items) => Tag::List(items.iter().map(json_tag).collect::<Option<_>>()?),
        Value::Object(map) => Tag::Compound(
            map.iter()
                .map(|(k, v)| Some((k.as_str().into(), json_tag(v)?)))
                .collect::<Option<_>>()?,
        ),
    })
}
fn int_bounds(v: &Value, value: i32) -> bool {
    match v {
        Value::Null => true,
        Value::Number(n) => n.as_i64() == Some(i64::from(value)),
        Value::Object(o) => {
            o.get("min")
                .and_then(Value::as_i64)
                .is_none_or(|m| i64::from(value) >= m)
                && o.get("max")
                    .and_then(Value::as_i64)
                    .is_none_or(|m| i64::from(value) <= m)
        }
        _ => false,
    }
}

/// `ListOperation`: the list a `set_*` function's `values` and `mode` ask
/// for over the list the component already had - `replace_all`,
/// `replace_section` (`offset` and an optional `size`, default the new
/// values'), `insert` at `offset`, or `append`. An offset past the end is
/// logged and changes nothing in vanilla; it does the same here.
/// `ListOperation.apply` (public for the items engine's loot functions,
/// which apply the same operations to typed component lists).
pub fn list_operation<T: Clone>(
    spec: &Value,
    existing: Vec<T>,
    draw: impl FnMut(&Value) -> T,
) -> Vec<T> {
    list_operation_capped(spec, existing, usize::MAX, draw)
}

/// The same with the codec max size (`ListOperation.codec`): the values are
/// limited to it, and an append, insert or section replacement that would
/// grow the list past it is logged and ignored in vanilla, so the original
/// list is returned here.
pub fn list_operation_capped<T: Clone>(
    spec: &Value,
    existing: Vec<T>,
    max_size: usize,
    mut draw: impl FnMut(&Value) -> T,
) -> Vec<T> {
    let values: Vec<T> = (spec["values"].as_array().into_iter().flatten())
        .take(max_size)
        .map(&mut draw)
        .collect();
    let offset = spec["offset"].as_i64().unwrap_or(0).max(0) as usize;
    // A section replacement or an insertion past the end is logged and ignored.
    let fits = offset <= existing.len();
    match spec["mode"].as_str().unwrap_or("replace_all") {
        "append" if existing.len().saturating_add(values.len()) <= max_size => {
            existing.into_iter().chain(values).collect()
        }
        "append" => existing,
        "insert" if fits && existing.len().saturating_add(values.len()) <= max_size => {
            let mut out = existing;
            let tail = out.split_off(offset);
            out.extend(values);
            out.extend(tail);
            out
        }
        "replace_section" if fits => {
            let size = (spec["size"].as_i64()).map_or(values.len(), |s| s.max(0) as usize);
            let tail_at = (offset + size).min(existing.len());
            if offset
                .saturating_add(values.len())
                .saturating_add(existing.len() - tail_at)
                > max_size
            {
                existing
            } else {
                let mut out = existing;
                let tail = out.split_off(tail_at);
                out.truncate(offset);
                out.extend(values);
                out.extend(tail);
                out
            }
        }
        "insert" | "replace_section" => existing,
        // `replace_all`, and a mode the codec refuses
        _ => values,
    }
}

/// `LimitCount.run`: `count` kept in `limit`, which is one number (both
/// bounds) or a `min` and a `max`, each a number provider `int` draws.
/// Shared with the items engine.
pub fn limited_count(limit: &Value, count: i32, mut int: impl FnMut(&Value) -> i32) -> i32 {
    if limit.is_number() || limit.get("type").is_some() {
        return int(limit);
    }
    let mut bound = |key: &str| (!limit[key].is_null()).then(|| int(&limit[key]));
    let min = bound("min").unwrap_or(i32::MIN);
    // `IntLimit.clamp`: bounds that cross meet at the minimum.
    let max = bound("max").unwrap_or(i32::MAX).max(min);
    count.clamp(min, max)
}

/// `DyeColor.getTextureDiffuseColor` in `DyeColor.VALUES` order (white to
/// black): what `DyedItemColor.applyDyes` mixes.
pub const DYE_TEXTURE_DIFFUSE: [i32; 16] = [
    16383998, 16351261, 13061821, 3847130, 16701501, 8439583, 15961002, 4673362, 10329495, 1481884,
    8991416, 3949738, 8606770, 6192150, 11546150, 1908001,
];

/// `DyedItemColor.applyDyes`: the current colour (when the stack has one)
/// and each picked dye, averaged per channel and scaled so the brightest
/// channel keeps the average brightness, as the crafting mixing does.
pub fn apply_dyes(current: Option<i32>, dyes: &[usize]) -> i32 {
    let (mut r, mut g, mut b, mut intensity, mut n) = (0i32, 0i32, 0i32, 0i32, 0i32);
    let mut add = |rgb: i32| {
        let (red, green, blue) = (rgb >> 16 & 255, rgb >> 8 & 255, rgb & 255);
        intensity += red.max(green.max(blue));
        r += red;
        g += green;
        b += blue;
        n += 1;
    };
    if let Some(c) = current {
        add(c);
    }
    for d in dyes {
        add(DYE_TEXTURE_DIFFUSE[*d]);
    }
    let (red, green, blue) = (r / n, g / n, b / n);
    let average = intensity as f32 / n as f32;
    let brightest = red.max(green.max(blue)) as f32;
    let scale = |c: i32| (c as f32 * average / brightest) as i32;
    scale(red) << 16 | scale(green) << 8 | scale(blue)
}

/// The potion registry's own entries in registration order
/// (`Potions.bootstrap`): what `set_random_potion` without `options`
/// picks from. A data pack's own potions are not registered here, so they
/// can only be picked through an explicit `options` set.
pub const VANILLA_POTIONS: &[&str] = &[
    "minecraft:water",
    "minecraft:mundane",
    "minecraft:thick",
    "minecraft:awkward",
    "minecraft:night_vision",
    "minecraft:long_night_vision",
    "minecraft:invisibility",
    "minecraft:long_invisibility",
    "minecraft:leaping",
    "minecraft:long_leaping",
    "minecraft:strong_leaping",
    "minecraft:fire_resistance",
    "minecraft:long_fire_resistance",
    "minecraft:swiftness",
    "minecraft:long_swiftness",
    "minecraft:strong_swiftness",
    "minecraft:slowness",
    "minecraft:long_slowness",
    "minecraft:strong_slowness",
    "minecraft:turtle_master",
    "minecraft:long_turtle_master",
    "minecraft:strong_turtle_master",
    "minecraft:water_breathing",
    "minecraft:long_water_breathing",
    "minecraft:healing",
    "minecraft:strong_healing",
    "minecraft:harming",
    "minecraft:strong_harming",
    "minecraft:poison",
    "minecraft:long_poison",
    "minecraft:strong_poison",
    "minecraft:regeneration",
    "minecraft:long_regeneration",
    "minecraft:strong_regeneration",
    "minecraft:strength",
    "minecraft:long_strength",
    "minecraft:strong_strength",
    "minecraft:weakness",
    "minecraft:long_weakness",
    "minecraft:luck",
    "minecraft:slow_falling",
    "minecraft:long_slow_falling",
    "minecraft:wind_charged",
    "minecraft:weaving",
    "minecraft:oozing",
    "minecraft:infested",
    "minecraft:freezing",
    "minecraft:long_freezing",
];

/// One `set_attributes` modifier row `(modifier id, attribute id,
/// operation, amount, slot group)`; amounts are drawn providers' floats
/// widened, seeded rows keep their saved doubles.
pub type AttributeAddition = (String, String, String, f64, String);

/// The rows of an `attribute_modifiers` component tag, an entry missing a
/// field skipped, as `ItemAttributeModifiers.CODEC` reads them.
pub fn attribute_rows_from_tag(tag: &Tag) -> Vec<AttributeAddition> {
    let Tag::List(entries) = tag else {
        return Vec::new();
    };
    let mut rows = Vec::new();
    for e in entries {
        let text = |k: &str| match e.get(k) {
            Some(Tag::String(s)) => Some(s.to_string_lossy()),
            _ => None,
        };
        let amount = match e.get("amount") {
            Some(Tag::Double(bits)) => f64::from_bits(*bits),
            Some(Tag::Float(bits)) => f64::from(f32::from_bits(*bits)),
            Some(Tag::Int(v)) => f64::from(*v),
            Some(Tag::Long(v)) => *v as f64,
            Some(Tag::Short(v)) => f64::from(*v),
            Some(Tag::Byte(v)) => f64::from(*v),
            _ => continue,
        };
        if let (Some(attribute), Some(id), Some(operation)) =
            (text("type"), text("id"), text("operation"))
        {
            rows.push((
                id,
                attribute,
                operation,
                amount,
                text("slot").unwrap_or_else(|| "any".to_owned()),
            ));
        }
    }
    rows
}

/// `SetAttributesFunction.updateModifiers` over the stack's effective
/// modifiers `seed` (its own component, else its item type's defaults):
/// `replace` starts from none instead, and each addition drops the
/// entries with its attribute and id (`withModifierAdded`), then appends.
pub fn attribute_modifiers_tag(
    seed: &[AttributeAddition],
    replace: bool,
    additions: &[AttributeAddition],
) -> Tag {
    let mut rows: Vec<AttributeAddition> = if replace { Vec::new() } else { seed.to_vec() };
    for addition in additions {
        rows.retain(|(id, attribute, ..)| !(id == &addition.0 && attribute == &addition.1));
        rows.push(addition.clone());
    }
    Tag::List(
        rows.iter()
            .map(|(id, attribute, operation, amount, slot)| {
                Tag::compound([
                    ("type", Tag::String(attribute.as_str().into())),
                    ("slot", Tag::String(slot.as_str().into())),
                    ("id", Tag::String(id.as_str().into())),
                    ("amount", Tag::Double(amount.to_bits())),
                    ("operation", Tag::String(operation.as_str().into())),
                ])
            })
            .collect(),
    )
}

/// One `FireworkExplosion` read from its saved component tag.
pub struct ExplosionParts {
    pub shape: String,
    pub colors: Vec<i32>,
    pub fade_colors: Vec<i32>,
    pub trail: bool,
    pub twinkle: bool,
}
impl Default for ExplosionParts {
    fn default() -> Self {
        Self {
            shape: "small_ball".to_owned(),
            colors: Vec::new(),
            fade_colors: Vec::new(),
            trail: false,
            twinkle: false,
        }
    }
}
/// `FireworkExplosion`'s saved form (`explosion_tag` in the items engine):
/// the shape always, the colour lists and flags only when they differ
/// from the empty/false defaults.
pub fn explosion_tag(parts: &ExplosionParts) -> Tag {
    let colors = |c: &[i32]| Tag::List(c.iter().map(|c| Tag::Int(*c)).collect());
    let mut fields = vec![("shape", Tag::String(parts.shape.as_str().into()))];
    if !parts.colors.is_empty() {
        fields.push(("colors", colors(&parts.colors)));
    }
    if !parts.fade_colors.is_empty() {
        fields.push(("fade_colors", colors(&parts.fade_colors)));
    }
    if parts.trail {
        fields.push(("has_trail", Tag::Byte(1)));
    }
    if parts.twinkle {
        fields.push(("has_twinkle", Tag::Byte(1)));
    }
    Tag::compound(fields)
}
/// A `FireworkExplosion` JSON object (the `set_firework_explosion` fields:
/// every one optional, defaulting as the value's codec does).
pub fn explosion_from_json(v: &Value) -> ExplosionParts {
    let ints = |key: &str| match v[key].as_array() {
        Some(list) => list
            .iter()
            .filter_map(Value::as_i64)
            .map(|n| n as i32)
            .collect(),
        None => Vec::new(),
    };
    ExplosionParts {
        shape: v["shape"].as_str().unwrap_or("small_ball").to_owned(),
        colors: ints("colors"),
        fade_colors: ints("fade_colors"),
        trail: v["has_trail"].as_bool().unwrap_or(false),
        twinkle: v["has_twinkle"].as_bool().unwrap_or(false),
    }
}
/// The parts of a saved `firework_explosion` tag (or of one entry of a
/// `fireworks` component's `explosions` list).
pub fn explosion_parts(tag: &Tag) -> ExplosionParts {
    let ints = |key: &str| match tag.get(key) {
        Some(Tag::List(list)) => list
            .iter()
            .filter_map(|t| match t {
                Tag::Int(v) => Some(*v),
                Tag::Byte(v) => Some(i32::from(*v)),
                Tag::Short(v) => Some(i32::from(*v)),
                _ => None,
            })
            .collect(),
        Some(Tag::IntArray(values)) => values.clone(),
        _ => Vec::new(),
    };
    let flag = |key: &str| matches!(tag.get(key), Some(Tag::Byte(1)));
    ExplosionParts {
        shape: match tag.get("shape") {
            Some(Tag::String(s)) => s.to_string_lossy(),
            _ => "small_ball".to_owned(),
        },
        colors: ints("colors"),
        fade_colors: ints("fade_colors"),
        trail: flag("has_trail"),
        twinkle: flag("has_twinkle"),
    }
}

/// One element of an `NbtPathArgument.NbtPath`: a compound key, a list
/// index (negative counts from the end), the all-elements selector (`[]`),
/// or a compound filter over list elements (an element matches when it
/// matches any of the patterns).
enum PathSeg {
    Key(String),
    Index(i32),
    AllElements,
    Filter(Vec<Tag>),
}
/// `NbtPathArgument`'s path syntax, as far as copy operations read and
/// write it: dotted keys (`"quoted"` keys included), `[index]`, `[]` and
/// `[{compound}]` filters. An unparseable path reads as the root itself.
fn parse_nbt_path(path: &str) -> Vec<PathSeg> {
    let chars: Vec<char> = path.chars().collect();
    let mut segs = Vec::new();
    let mut i = 0;
    let mut key = String::new();
    let flush = |key: &mut String, segs: &mut Vec<PathSeg>| {
        if !key.is_empty() {
            segs.push(PathSeg::Key(std::mem::take(key)));
        }
    };
    while i < chars.len() {
        match chars[i] {
            '.' => {
                flush(&mut key, &mut segs);
                i += 1;
            }
            '[' => {
                flush(&mut key, &mut segs);
                // Find the matching ']', minding nested brackets and quotes.
                let mut depth = 0;
                let mut j = i;
                let mut quoted = false;
                while j < chars.len() {
                    match chars[j] {
                        '"' | '\'' => quoted = !quoted,
                        _ if !quoted && chars[j] == '[' => depth += 1,
                        _ if !quoted && chars[j] == ']' => {
                            depth -= 1;
                            if depth == 0 {
                                break;
                            }
                        }
                        _ => {}
                    }
                    j += 1;
                }
                let inner: String = chars[i + 1..j.min(chars.len())].iter().collect();
                let inner = inner.trim();
                if inner.is_empty() {
                    segs.push(PathSeg::AllElements);
                } else if let Ok(index) = inner.parse::<i32>() {
                    segs.push(PathSeg::Index(index));
                } else if inner.starts_with('{') {
                    // One or more `{...}` patterns, comma separated at depth 0.
                    let mut patterns = Vec::new();
                    let mut depth = 0;
                    let mut start = 0;
                    let bytes: Vec<char> = inner.chars().collect();
                    let mut k = 0;
                    let mut quoted = false;
                    while k <= bytes.len() {
                        if k == bytes.len() || (bytes[k] == ',' && depth == 0 && !quoted) {
                            let part: String = bytes[start..k].iter().collect();
                            if let Ok((tag, _)) = horizon_core::nbt::parse_snbt(part.trim()) {
                                patterns.push(tag);
                            }
                            start = k + 1;
                        } else {
                            match bytes[k] {
                                '"' | '\'' => quoted = !quoted,
                                '{' | '[' if !quoted => depth += 1,
                                '}' | ']' if !quoted => depth -= 1,
                                _ => {}
                            }
                        }
                        k += 1;
                    }
                    if !patterns.is_empty() {
                        segs.push(PathSeg::Filter(patterns));
                    }
                }
                i = j + 1;
            }
            '"' | '\'' => {
                let quote = chars[i];
                i += 1;
                while i < chars.len() && chars[i] != quote {
                    if chars[i] == '\\' && i + 1 < chars.len() {
                        i += 1;
                    }
                    key.push(chars[i]);
                    i += 1;
                }
                i += 1;
            }
            c => {
                key.push(c);
                i += 1;
            }
        }
    }
    flush(&mut key, &mut segs);
    segs
}
/// `NbtPath.get`: every tag the path selects under `root`.
fn nbt_path_get(root: &Tag, segs: &[PathSeg]) -> Vec<Tag> {
    match segs.first() {
        None => vec![root.clone()],
        Some(PathSeg::Key(key)) => match root.get(key) {
            Some(child) => nbt_path_get(child, &segs[1..]),
            None => Vec::new(),
        },
        Some(PathSeg::Index(index)) => match root {
            Tag::List(values) => {
                let at = if *index < 0 {
                    values.len() as i32 + index
                } else {
                    *index
                };
                match values.get(at.max(0) as usize).filter(|_| at >= 0) {
                    Some(child) => nbt_path_get(child, &segs[1..]),
                    None => Vec::new(),
                }
            }
            _ => Vec::new(),
        },
        Some(PathSeg::AllElements) => match root {
            Tag::List(values) => values
                .iter()
                .flat_map(|e| nbt_path_get(e, &segs[1..]))
                .collect(),
            _ => Vec::new(),
        },
        Some(PathSeg::Filter(patterns)) => match root {
            Tag::List(values) => values
                .iter()
                .filter(|e| {
                    patterns
                        .iter()
                        .any(|p| horizon_core::nbt::compare_nbt(p, Some(e)))
                })
                .flat_map(|e| nbt_path_get(e, &segs[1..]))
                .collect(),
            _ => Vec::new(),
        },
    }
}
/// `NbtPath.getOrCreate`/`set` walking: intermediate compounds and lists
/// are created as the segments demand, a filter with no match gains an
/// empty compound element, and `leaf` runs at every selected location.
/// Returns whether the leaf applied or APPEND created a list parent. An existing
/// value of the wrong type is never coerced here (a freshly created
/// `End` placeholder may become the compound or list the next segment
/// needs); a segment that cannot be reached makes the walk fail without
/// having committed the leaf, and the caller restores its snapshot.
fn nbt_path_edit(
    node: &mut Tag,
    segs: &[PathSeg],
    append: bool,
    leaf: &mut dyn FnMut(&mut Tag) -> bool,
) -> bool {
    match segs.first() {
        None => leaf(node),
        Some(PathSeg::Key(key)) => {
            if matches!(node, Tag::End) {
                *node = Tag::Compound(Default::default());
            }
            let Tag::Compound(map) = node else {
                return false;
            };
            let child = map.entry(key.as_str().into()).or_insert(Tag::End);
            nbt_path_edit(child, &segs[1..], append, leaf)
        }
        Some(PathSeg::Index(index)) => {
            if matches!(node, Tag::End) {
                *node = Tag::List(Vec::new());
                // APPEND calls NbtPath.getOrCreate. The parent list is
                // created even though IndexedElementNode finds no element.
                if append {
                    return true;
                }
            }
            let Tag::List(values) = node else {
                return false;
            };
            let at = if *index < 0 {
                values.len() as i32 + index
            } else {
                *index
            };
            if at < 0 {
                return false;
            }
            let at = at as usize;
            if !append && at == values.len() {
                values.push(Tag::End);
            }
            values
                .get_mut(at)
                .is_some_and(|child| nbt_path_edit(child, &segs[1..], append, leaf))
        }
        Some(PathSeg::AllElements) => {
            if append && matches!(node, Tag::End) {
                *node = Tag::List(Vec::new());
            }
            let Tag::List(values) = node else {
                return false;
            };
            // AllElementsNode.getOrCreateTag supplies one child for an
            // empty list. The next node (or APPEND itself) chooses its type.
            if append && values.is_empty() {
                values.push(Tag::End);
            }
            let mut applied = false;
            for value in values.iter_mut() {
                applied |= nbt_path_edit(value, &segs[1..], append, leaf);
            }
            applied
        }
        Some(PathSeg::Filter(patterns)) => {
            if matches!(node, Tag::End) {
                *node = Tag::List(Vec::new());
            }
            let Tag::List(values) = node else {
                return false;
            };
            let mut matched: Vec<usize> = values
                .iter()
                .enumerate()
                .filter(|(_, e)| {
                    patterns
                        .iter()
                        .any(|p| horizon_core::nbt::compare_nbt(p, Some(e)))
                })
                .map(|(i, _)| i)
                .collect();
            if matched.is_empty() {
                values.push(Tag::compound(Vec::<(&str, Tag)>::new()));
                matched.push(values.len() - 1);
            }
            let mut applied = false;
            for at in matched {
                applied |= nbt_path_edit(&mut values[at], &segs[1..], append, leaf);
            }
            applied
        }
    }
}

/// Whether the provider `value` is in `range`: one number provider it must
/// equal, or a `min` and a `max`, each a provider `draw` reads. With neither
/// bound the value is not drawn. Shared with the items engine.
pub fn value_in_range<T: PartialOrd>(
    range: &Value,
    value: &Value,
    mut draw: impl FnMut(&Value) -> T,
) -> bool {
    if range.is_number() || range.is_string() || range.get("type").is_some() {
        return draw(value) == draw(range);
    }
    if range["min"].is_null() && range["max"].is_null() {
        return true;
    }
    let value = draw(value);
    (range["min"].is_null() || value >= draw(&range["min"]))
        && (range["max"].is_null() || value <= draw(&range["max"]))
}

/// `CompoundTag.merge` on tags: a nested compound on both sides merges key
/// by key, any other value replaces the one the target had.
fn tag_merge_into(target: &mut horizon_core::nbt::Compound, source: &horizon_core::nbt::Compound) {
    for (key, value) in source {
        match (target.get_mut(key), value) {
            (Some(Tag::Compound(dst)), Tag::Compound(src)) => tag_merge_into(dst, src),
            _ => {
                target.insert(key.clone(), value.clone());
            }
        }
    }
}

/// `CopyCustomDataFunction`'s operations over a target compound:
/// `source`/`target` NBT paths with `replace` (the last source tag wins),
/// `append` (each match becomes one element of the target list,
/// including a list matched as a whole) or `merge` (each source compound merges
/// into the target compound). Returns whether any operation found a
/// source tag, which is when vanilla writes the component at all.
pub fn apply_copy_ops(target: &mut horizon_core::nbt::Compound, source: &Tag, ops: &Value) -> bool {
    let mut root = Tag::Compound(target.clone());
    let mut touched = false;
    for op in ops.as_array().into_iter().flatten() {
        let found = nbt_path_get(source, &parse_nbt_path(op["source"].as_str().unwrap_or("")));
        if found.is_empty() {
            continue;
        }
        let segs = parse_nbt_path(op["target"].as_str().unwrap_or(""));
        // Roll back a refused edit. APPEND can create a list parent even
        // when an index selects no element in it.
        let before = root.clone();
        let applied = match op["op"].as_str().unwrap_or("") {
            "replace" => {
                let value = found.last().cloned().unwrap_or(Tag::End);
                nbt_path_edit(&mut root, &segs, false, &mut |node| {
                    *node = value.clone();
                    true
                })
            }
            "append" => nbt_path_edit(&mut root, &segs, true, &mut |node| {
                if matches!(node, Tag::End) {
                    *node = Tag::List(Vec::new());
                }
                let Tag::List(values) = node else {
                    return false;
                };
                values.extend_from_slice(&found);
                true
            }),
            "merge" => nbt_path_edit(&mut root, &segs, false, &mut |node| {
                if matches!(node, Tag::End) {
                    *node = Tag::Compound(Default::default());
                }
                let Tag::Compound(dst) = node else {
                    return false;
                };
                for tag in &found {
                    if let Tag::Compound(src) = tag {
                        tag_merge_into(dst, src);
                    }
                }
                true
            }),
            _ => false,
        };
        if applied {
            touched = true;
        } else {
            root = before;
        }
    }
    if touched && let Tag::Compound(map) = root {
        *target = map;
    }
    touched
}

/// A generated stack as an `ItemStackTemplate` tag, for the container
/// components `set_contents`/`modify_contents` carry: the modelled fields
/// in their saved component forms, then the stack's component patch in
/// order over them ([`LootStack::patch`]).
fn loot_stack_template(stack: &LootStack) -> Tag {
    let components = stack.patch();
    let mut fields = vec![("id", Tag::String(stack.item.as_str().into()))];
    if stack.count != 1 {
        fields.push(("count", Tag::Int(stack.count)));
    }
    if !components.is_empty() {
        fields.push(("components", Tag::Compound(components)));
    }
    Tag::compound(fields)
}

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

/// The container component tag for `contents` under `component`: slot
/// entries for `container`, bare templates for the bundle and charged
/// projectiles.
fn container_contents_tag(
    component: &str,
    contents: &[LootStack],
    template: impl Fn(&LootStack) -> Tag,
) -> Tag {
    if component == "minecraft:container" {
        Tag::List(
            contents
                .iter()
                .enumerate()
                .map(|(i, s)| Tag::compound([("slot", Tag::Int(i as i32)), ("item", template(s))]))
                .collect(),
        )
    } else {
        Tag::List(contents.iter().map(template).collect())
    }
}

/// A JSON number read by an int codec (`Number.intValue`): `3.0`, which
/// 1.21.1 mods write for rolls and counts, is 3.
fn int_value(v: &Value) -> Option<i64> {
    v.as_i64().or_else(|| v.as_f64().map(|f| f as i64))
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
    let mut tables = HashMap::new();
    load_kind(&root.join("data"), "loot_table", &mut tables, overlay)?;
    overlay_map(overlay, "loot_table", &mut tables);
    let tables: LootTables = tables.into_iter().collect();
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
        Ok(())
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

/// `MobEffect.isInstantaneous`.
fn is_instantaneous(effect: &str) -> bool {
    matches!(
        effect,
        "minecraft:saturation" | "minecraft:instant_health" | "minecraft:instant_damage"
    )
}
/// The level of one enchantment on a stack (its `enchantments` component).
fn item_level(stack: &LootStack, enchantment: &str) -> i32 {
    stack
        .enchantments
        .iter()
        .find(|(n, _)| n == enchantment)
        .map_or(0, |(_, l)| *l)
}
/// Util.shuffle.
fn shuffle<T>(list: &mut [T], random: &mut impl RandomSource) {
    for i in (2..=list.len()).rev() {
        let j = random.next_int_bound(i as i32).unwrap_or(0) as usize;
        list.swap(i - 1, j);
    }
}
/// EnchantmentHelper's weighted selection over the eligible registry
/// entries (`WeightedRandom.getRandomItem`): the long total is checked
/// before any draw -- over `i32::MAX` `getTotalWeight` throws, and a
/// negative total throws in `getRandomItem`. Horizon has no exception to
/// propagate, so those cases return `Err(InvalidBound)` with zero draws
/// consumed and the caller aborts the roll (see `Context::thrown`).
fn weighted_enchantment(
    data: &LootData,
    random: &mut impl RandomSource,
    list: &[(usize, i32)],
) -> Result<Option<(usize, i32)>, InvalidBound> {
    let total: i64 = list
        .iter()
        .map(|&(i, _)| i64::from(data.enchantments[i].weight))
        .sum();
    if total < 0 || total > i64::from(i32::MAX) {
        return Err(InvalidBound);
    }
    if total == 0 {
        return Ok(None);
    }
    let mut selection = i64::from(random.next_int_bound(total as i32)?);
    for &entry in list {
        selection -= i64::from(data.enchantments[entry.0].weight);
        if selection < 0 {
            return Ok(Some(entry));
        }
    }
    Ok(None)
}

/// Whether a codec's id names `full`: identical strings match, and a bare path
/// or an empty namespace is `minecraft:`'s.
fn same_id(id: &str, full: &str) -> bool {
    id == full || crate::datafix::dynamic::namespaced_eq(id, full)
}

/// `MinMaxBounds.Doubles.matches`: a bare number is an exact bound.
fn bounds_f(v: &Value, x: f64) -> bool {
    match v {
        Value::Null => true,
        Value::Number(n) => n.as_f64() == Some(x),
        Value::Object(o) => {
            o.get("min")
                .and_then(Value::as_f64)
                .is_none_or(|min| x >= min)
                && o.get("max")
                    .and_then(Value::as_f64)
                    .is_none_or(|max| x <= max)
        }
        _ => false,
    }
}

/// `StatePropertiesPredicate.RangedMatcher`, whose bounds are strings; an
/// integer property compares numerically, any other by its string value.
fn property_bounds(bounds: &serde_json::Map<String, Value>, have: &str) -> bool {
    let bound = |key: &str| {
        bounds.get(key).and_then(|v| {
            v.as_str()
                .map(str::to_owned)
                .or_else(|| v.as_i64().map(|n| n.to_string()))
        })
    };
    let min_ok =
        bound("min").is_none_or(|min| compare_property(have, &min) != std::cmp::Ordering::Less);
    let max_ok =
        bound("max").is_none_or(|max| compare_property(have, &max) != std::cmp::Ordering::Greater);
    min_ok && max_ok
}

fn compare_property(have: &str, bound: &str) -> std::cmp::Ordering {
    match (have.parse::<i64>(), bound.parse::<i64>()) {
        (Ok(a), Ok(b)) => a.cmp(&b),
        _ => have.cmp(bound),
    }
}

/// Mth.nextInt.
fn next_int(random: &mut impl RandomSource, min: i32, max: i32) -> i32 {
    if min >= max {
        min
    } else {
        random.next_int_bound(max - min + 1).unwrap_or(0) + min
    }
}
/// LootTable.shuffleAndSplitItems.
fn shuffle_and_split(result: &mut Vec<LootStack>, slots: usize, random: &mut impl RandomSource) {
    let mut splittable = Vec::new();
    result.retain(|s| {
        if s.is_empty() {
            false
        } else if s.count > 1 {
            splittable.push(s.clone());
            false
        } else {
            true
        }
    });
    while slots as i64 - result.len() as i64 - splittable.len() as i64 > 0 && !splittable.is_empty()
    {
        let index = next_int(random, 0, splittable.len() as i32 - 1) as usize;
        let mut stack = splittable.remove(index);
        let remove = next_int(random, 1, stack.count / 2).min(stack.count);
        let mut copy = stack.clone();
        copy.count = remove;
        stack.count -= remove;
        if stack.count > 1 && random.next_boolean() {
            splittable.push(stack);
        } else {
            result.push(stack);
        }
        if copy.count > 1 && random.next_boolean() {
            splittable.push(copy);
        } else {
            result.push(copy);
        }
    }
    result.append(&mut splittable);
    shuffle(result, random);
}

struct Context<'a, 'r, R> {
    query: std::rc::Rc<query::LootQuery>,
    data: &'a LootData,
    random: &'r mut R,
    biome: Option<&'a str>,
    visited: Vec<String>,
    /// LootContext.getLuck.
    luck: f32,
    /// A fishing hook's `is_open_water` for `entity_properties` (None: no entity).
    open_water: Option<bool>,
    /// The entity, damage source and killer parameters.
    entity: Option<&'a EntityLootParams>,
    /// Asked for a death's enchantment levels; None for every other roll.
    enchanted_level: Option<&'a mut EnchantedLevel<'a, R>>,
    /// `LootContextParams.ORIGIN` of the roll when the parameters named
    /// one: the fallback `location_check` tests when no place was captured
    /// around the roll.
    origin: Option<[f64; 3]>,
    /// `LootContextParams.ENCHANTMENT_LEVEL`: the level of the enchantment
    /// whose effect this roll is evaluating (0 outside one), read by the
    /// `enchantment_level` number provider.
    enchant_level: i32,
    /// A vanilla throw out of the roll (`RandomSource.nextInt` on a
    /// non-positive wrapped weight total, `WeightedRandom` on an
    /// out-of-range enchantment total). Vanilla propagates the exception
    /// out of `getRandomItemsRaw`, so no further draws happen and stacks
    /// already handed to the consumer stay handed over. Horizon returns
    /// those partial stacks instead of unwinding: once set, every loop
    /// below stops, no further stack is emitted, and the random is left
    /// exactly where the throw point left it (zero draws consumed by the
    /// throwing draw itself).
    thrown: bool,
}
type Sink<'s, R> = dyn FnMut(&mut Context<'_, '_, R>, LootStack) + 's;

/// `LocationCheck.test` / `LocationPredicate.matches` against a captured
/// [`LootPlace`]: the predicate at `ORIGIN + offset`. A field whose data the
/// roll did not capture fails; it is never taken as unconstrained.
/// `holder_set` resolves a published HolderSet (`#tag`, an id or a list of
/// ids) for the registries a location check names. A roll with neither an
/// origin nor a biome has nothing to test: no match.
pub fn evaluate_location_check(
    c: &Value,
    place: Option<&LootPlace>,
    biome: Option<&str>,
    holder_set: &dyn Fn(&str, &Value) -> Vec<String>,
) -> bool {
    let origin = place.and_then(|p| p.origin);
    // An explicit biome (the fishing roll names one without a place) wins
    // over the place's, which is captured at the origin.
    let biome = biome.or_else(|| place.and_then(|p| p.biome.as_deref()));
    // `LocationCheck.test`: no ORIGIN, no match. The main engine's
    // fishing roll names its biome without a place, so a biome-only
    // predicate keeps matching there.
    if origin.is_none() && biome.is_none() {
        return false;
    }
    let predicate = &c["predicate"];
    if predicate.is_null() {
        return true;
    }
    let Some(predicate) = predicate.as_object() else {
        return false;
    };
    let offset = [
        c["offsetX"].as_i64().unwrap_or(0),
        c["offsetY"].as_i64().unwrap_or(0),
        c["offsetZ"].as_i64().unwrap_or(0),
    ];
    let at = origin.map(|p| {
        [
            p[0] + offset[0] as f64,
            p[1] + offset[1] as f64,
            p[2] + offset[2] as f64,
        ]
    });
    if let Some(position) = predicate.get("position").filter(|p| !p.is_null()) {
        let Some(at) = at else { return false };
        // `LocationPredicate.PositionPredicate.matches`.
        if !bounds_f(&position["x"], at[0])
            || !bounds_f(&position["y"], at[1])
            || !bounds_f(&position["z"], at[2])
        {
            return false;
        }
    }
    if let Some(dimension) = predicate.get("dimension").filter(|d| !d.is_null()) {
        let Some(level) = place.and_then(|p| p.level.as_ref()) else {
            return false;
        };
        let Some(dimension) = dimension.as_str() else {
            return false;
        };
        if !same_id(dimension, &level.dimension) {
            return false;
        }
    }
    if let Some(biomes) = predicate.get("biomes").filter(|b| !b.is_null()) {
        // `LocationPredicate.biomes` reads `Level.getBiome` at the checked
        // position; the roll captured the biome at the origin only, so a
        // nonzero offset has no biome to compare and fails instead of
        // reusing the origin's.
        if offset != [0, 0, 0] {
            return false;
        }
        let Some(biome) = biome else {
            return false;
        };
        // `LocationPredicate.biomes`: a HolderSet, so a `#tag` (the loot
        // data's biome tags, packs included), an id or a list of ids.
        if !holder_set("worldgen/biome", biomes)
            .iter()
            .any(|b| b == biome)
        {
            return false;
        }
    }
    // Every remaining field is a fact of the block at the origin; the
    // place carries no world to read at an offset from it.
    let origin_only = place.filter(|_| offset == [0, 0, 0]);
    if let Some(block) = predicate.get("block").filter(|b| !b.is_null()) {
        let Some(place) = origin_only else {
            return false;
        };
        if !block_predicate_matches(block, place, holder_set) {
            return false;
        }
    }
    if let Some(light) = predicate.get("light").filter(|l| !l.is_null()) {
        let Some(place) = origin_only else {
            return false;
        };
        let Some(light_at) = place.light else {
            return false;
        };
        if !int_bounds(&light["light"], light_at) {
            return false;
        }
    }
    if let Some(fluid) = predicate.get("fluid").filter(|f| !f.is_null()) {
        let Some(place) = origin_only else {
            return false;
        };
        // No fluid was captured at the origin: the predicate cannot be
        // answered, and must not match as the empty fluid. A read is
        // recorded by `fluid_captured`, by a recorded fluid, or both.
        if !place.fluid_captured && place.fluid.is_none() {
            return false;
        }
        // A FluidState's properties are not captured, so a `state`
        // matcher cannot be answered.
        if !fluid["state"].is_null() {
            return false;
        }
        // `FluidPredicate.matches` fails where the level is not loaded:
        // an uncaptured fluid is not the empty fluid, and only a captured
        // empty (`minecraft:empty` read at this block, recorded as such
        // or as no fluid with `fluid_captured`) matches an empty fluids
        // set.
        let have = place.fluid.as_deref().unwrap_or("minecraft:empty");
        let fluids = &fluid["fluids"];
        if !fluids.is_null() && !holder_set("fluid", fluids).iter().any(|f| f == have) {
            return false;
        }
    }
    if let Some(want) = predicate.get("can_see_sky").filter(|s| !s.is_null()) {
        let Some(place) = origin_only else {
            return false;
        };
        let Some(want) = want.as_bool() else {
            return false;
        };
        if place.can_see_sky != Some(want) {
            return false;
        }
    }
    // `CampfireBlock.isSmokeyPos`: the place captured the answer at the
    // origin's block (a lit campfire up to five blocks below, unless a
    // block whose collision crosses the smoke's post comes first).
    if let Some(want) = predicate.get("smokey").filter(|s| !s.is_null()) {
        let Some(place) = origin_only else {
            return false;
        };
        let Some(want) = want.as_bool() else {
            return false;
        };
        if place.smokey != Some(want) {
            return false;
        }
    }
    if let Some(structures) = predicate.get("structures").filter(|s| !s.is_null()) {
        // `LocationPredicate.structures`: `getStructureWithPieceAt` finds
        // a start of a named structure with a piece at the position.
        let Some(place) = origin_only else {
            return false;
        };
        let Some(here) = place.structures.as_ref() else {
            return false;
        };
        let wanted = holder_set("worldgen/structure", structures);
        if !here
            .iter()
            .any(|s| s.piece && wanted.iter().any(|w| same_id(w, &s.name)))
        {
            return false;
        }
    }
    true
}

/// `BlockPredicate.matchesState` and `matchesBlockEntity` for the block
/// [`LootPlace::block`] captured. `holder_set` resolves the `blocks`
/// HolderSet.
pub fn block_predicate_matches(
    predicate: &Value,
    place: &LootPlace,
    holder_set: &dyn Fn(&str, &Value) -> Vec<String>,
) -> bool {
    let Some(state) = place.block.as_ref() else {
        return false;
    };
    let blocks = &predicate["blocks"];
    if !blocks.is_null() && !holder_set("block", blocks).iter().any(|b| b == &state.name) {
        return false;
    }
    for key in ["state", "properties"] {
        let Some(properties) = predicate.get(key).and_then(Value::as_object) else {
            continue;
        };
        for (name, want) in properties {
            let Some(have) = state.properties.get(name) else {
                return false;
            };
            let holds = match want {
                Value::String(value) => have == value,
                Value::Bool(value) => have == &value.to_string(),
                Value::Number(value) => have == &value.to_string(),
                Value::Object(bounds) => property_bounds(bounds, have),
                _ => false,
            };
            if !holds {
                return false;
            }
        }
    }
    if let Some(nbt) = predicate.get("nbt").and_then(Value::as_str) {
        let Ok((pattern, _)) = horizon_core::nbt::parse_snbt(nbt) else {
            return false;
        };
        if !horizon_core::nbt::compare_nbt(&pattern, place.block_entity.as_ref()) {
            return false;
        }
    }
    // `DataComponentMatchers.components`: each listed component must
    // equal the block entity's collected value exactly, as the item
    // side compares it. A place captured without one fails.
    if let Some(matchers) = predicate
        .get("components")
        .and_then(Value::as_object)
        .filter(|m| !m.is_empty())
    {
        let Some(have) = place.block_entity_components.as_ref() else {
            return false;
        };
        for (id, want) in matchers {
            let want = match want {
                // `CustomData.CODEC` reads a compound; a data pack may
                // write it as JSON or as SNBT, as `NbtPredicate` does.
                Value::String(_) if id == "minecraft:custom_data" => nbt_predicate_tag(want),
                _ => json_tag(want),
            };
            // A conversion that fails matches nothing, not an absent component.
            let Some(want) = want else {
                return false;
            };
            let Some(have) = have.get(id.as_str()) else {
                return false;
            };
            if have != &want {
                return false;
            }
        }
    }
    // A custom predicate needs the predicate registry, which the place
    // does not carry; only an empty map holds.
    !predicate
        .get("predicates")
        .and_then(Value::as_object)
        .is_some_and(|p| !p.is_empty())
}

impl<'a, R: RandomSource> Context<'a, '_, R> {
    /// A `LootContext.EntityTarget` parameter.
    fn target(&self, name: &str) -> Option<&'a LootEntity> {
        let p = self.entity?;
        match name {
            "this" => Some(&p.this),
            "attacker" => p.damage.as_ref()?.source.as_ref(),
            "direct_attacker" => p.damage.as_ref()?.direct.as_ref(),
            "attacking_player" => p.player.as_ref(),
            _ => None,
        }
    }
    /// The `ATTACKING_ENTITY` parameter when it is a living entity.
    fn living_attacker(&self) -> Option<&LootEntity> {
        self.target("attacker").filter(|a| a.living)
    }
    /// The level `EnchantedCountIncreaseFunction` and
    /// `LootItemRandomChanceWithEnchantedBonusCondition` use: the living
    /// attacker's (0 without one), then what the death's `enchanted_level`
    /// makes of it, up to what a table reads.
    fn attacker_level(&mut self, enchantment: &str) -> i32 {
        let enchantment = &*full(enchantment);
        let data = self.data;
        let level = self
            .living_attacker()
            .map_or(0, |a| data.enchantment_level(enchantment, a));
        let level = match &mut self.enchanted_level {
            Some(ask) => ask(self.random, enchantment, level),
            None => level,
        };
        level.min(MAX_LOOT_LEVEL)
    }
    /// The `equipment_drops` effects on one entity's equipment
    /// (`runIterationOnEquipment`), for the given `enchanted` target.
    fn equipment_drops(&mut self, holder: &LootEntity, enchanted: &str, chance: &mut f32) {
        let data = self.data;
        for slot in EQUIPMENT_SLOTS {
            let Some(stack) = holder.item(slot) else {
                continue;
            };
            for (name, level) in &stack.enchantments {
                let Some(e) = data.enchantments.iter().find(|e| &e.name == name) else {
                    continue;
                };
                if !e.slots.iter().any(|g| slot_in_group(slot, g)) {
                    continue;
                }
                for effect in e.effects["minecraft:equipment_drops"]
                    .as_array()
                    .into_iter()
                    .flatten()
                {
                    if effect["enchanted"].as_str() != Some(enchanted)
                        || effect["affected"].as_str().unwrap_or("victim") != "victim"
                    {
                        continue;
                    }
                    // The effect's own level is ENCHANTMENT_LEVEL here.
                    self.enchant_level = *level;
                    if !effect["requirements"].is_null() && !self.condition(&effect["requirements"])
                    {
                        continue;
                    }
                    *chance = apply_value_effect(&effect["effect"], *level, self.random, *chance);
                }
            }
        }
    }
    /// EntityPredicate.matches (false without an entity): vanilla's
    /// `LootItemEntityPropertyCondition.test` passes the roll's level and
    /// ORIGIN, which the captured place carries.
    fn entity_matches(&self, p: &Value, e: Option<&LootEntity>) -> bool {
        let place = current_native_loot_place();
        self.data.entity_matches_at(p, e, place.as_deref())
    }

    /// `LocationCheck.test` / `LocationPredicate.matches`: the predicate at
    /// `ORIGIN + offset`. A field whose data the roll did not capture fails;
    /// it is never taken as unconstrained.
    fn location_matches(&self, c: &Value) -> bool {
        // The captured place, else the parameters' ORIGIN alone: a death's
        // `damageContext` carries the victim's position even where no place
        // was captured around the roll, so a position predicate still tests
        // there (fields only a place can answer fail).
        let place = current_native_loot_place().or_else(|| {
            self.origin.map(|origin| {
                Arc::new(LootPlace {
                    origin: Some(origin),
                    ..Default::default()
                })
            })
        });
        evaluate_location_check(c, place.as_deref(), self.biome, &|registry, value| {
            self.data.holder_set(registry, value)
        })
    }
    /// A number provider. An unknown type gives 0, as in items.rs `number`
    /// (a data pack's typo yields nothing rather than a full roll).
    fn int(&mut self, v: &Value) -> i32 {
        match v {
            Value::String(id) => number_math::named(id, true, |v| self.int(v)).unwrap_or(0),
            Value::Number(_) => int_value(v).unwrap_or(0) as i32,
            Value::Object(_) => match &*full(v["type"].as_str().unwrap_or("")) {
                "minecraft:conditional"
                | "minecraft:number_dispatcher"
                | "minecraft:weighted_list" => {
                    self.chosen_number(v).map_or(0, |(_level, v)| self.int(v))
                }
                "minecraft:constant" => self.int(&v["value"]),
                "minecraft:uniform" => {
                    let min = self.int(&v["min"]);
                    let max = self.int(&v["max"]);
                    next_int(self.random, min, max)
                }
                "minecraft:binomial" => {
                    let n = self.int(&v["n"]);
                    let p = self.float(&v["p"]);
                    (0..n).filter(|_| self.random.next_float() < p).count() as i32
                }
                // `EnchantmentLevelProvider`, rounded as `Math.round` does.
                "minecraft:enchantment_level" => {
                    horizon_core::jmath::round_f32(level_value(&v["amount"], self.enchant_level))
                }
                "minecraft:from_float" => number_math::from_float(self.float(&v["input"])),
                _ => number_math::int(v, |x| self.int(x)).unwrap_or(0),
            },
            _ => 0,
        }
    }
    /// The provider a `conditional`, a `number_dispatcher` or a
    /// `weighted_list` picks; none reads as 0. The level is held while the
    /// chosen provider is read, which may choose again.
    fn chosen_number<'v>(&mut self, v: &'v Value) -> Option<(nesting::Level, &'v Value)> {
        let level = nesting::enter()?;
        let chosen = match &*full(v["type"].as_str()?) {
            "minecraft:conditional" if self.condition(&v["condition"]) => v.get("on_true"),
            "minecraft:conditional" => v.get("on_false"),
            "minecraft:number_dispatcher" => v["cases"]
                .as_array()
                .into_iter()
                .flatten()
                .find(|case| self.condition(&case["condition"]))
                .map_or(v.get("default"), |case| case.get("value")),
            _ => {
                let entries = v["distribution"].as_array()?;
                // Codec.INT cuts a decimal weight, so 0.5 is 0.
                let weight = |e: &Value| match &e["weight"] {
                    Value::Null => 1,
                    weight => int_value(weight).unwrap_or(0).max(0),
                };
                // `WeightedRandom.getTotalWeight` refuses a total past an int.
                let total =
                    i32::try_from(entries.iter().map(weight).fold(0, i64::saturating_add)).ok()?;
                if total == 0 {
                    return None;
                }
                let mut pick = i64::from(self.random.next_int_bound(total).unwrap_or(0));
                let chosen = entries.iter().find(|e| {
                    pick -= weight(e);
                    pick < 0
                })?;
                chosen.get("data")
            }
        }?;
        Some((level, chosen))
    }
    fn float(&mut self, v: &Value) -> f32 {
        match v {
            Value::String(id) => number_math::named(id, false, |v| self.float(v)).unwrap_or(0.0),
            Value::Number(n) => n.as_f64().unwrap_or(0.) as f32,
            Value::Object(_) => match &*full(v["type"].as_str().unwrap_or("")) {
                "minecraft:conditional"
                | "minecraft:number_dispatcher"
                | "minecraft:weighted_list" => self
                    .chosen_number(v)
                    .map_or(0., |(_level, v)| self.float(v)),
                "minecraft:constant" => self.float(&v["value"]),
                "minecraft:uniform" => {
                    let min = self.float(&v["min"]);
                    let max = self.float(&v["max"]);
                    if min >= max {
                        min
                    } else {
                        self.random.next_float() * (max - min) + min
                    }
                }
                // `EnchantmentLevelProvider`: its amount at the level the
                // evaluated enchantment carries as ENCHANTMENT_LEVEL.
                "minecraft:enchantment_level" => level_value(&v["amount"], self.enchant_level),
                "minecraft:from_int" => self.int(&v["input"]) as f32,
                _ => number_math::float(v, |x| self.float(x)).unwrap_or(0.),
            },
            _ => 0.,
        }
    }
    fn condition(&mut self, c: &Value) -> bool {
        let Some(_level) = nesting::enter() else {
            return false;
        };
        if let Some(holds) =
            query::condition(c, &self.query, self.query.tool.as_ref(), |item, ability| {
                crate::native_load_hooks::item_ability_default(item, ability, self.data)
            })
        {
            return holds;
        }
        let data = self.data;
        match c {
            Value::Null => true,
            Value::Array(list) => list.iter().all(|c| self.condition(c)),
            Value::String(id) => {
                let id = &*full(id);
                data.predicates.get(id).is_some_and(|p| {
                    nesting::follow("predicate", id).is_some_and(|_active| self.condition(p))
                })
            }
            Value::Object(_) => match &*full(c["type"].as_str().unwrap_or("")) {
                "minecraft:inverted" => !self.condition(&c["term"]),
                "minecraft:all_of" => c["terms"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .all(|t| self.condition(t)),
                "minecraft:any_of" => c["terms"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .any(|t| self.condition(t)),
                "minecraft:entity_properties" if self.entity.is_some() => {
                    let target = self.target(c["entity"].as_str().unwrap_or("this"));
                    c["predicate"].is_null() || self.entity_matches(&c["predicate"], target)
                }
                // FishingHookPredicate: the only entity property a hook has.
                "minecraft:entity_properties" => {
                    let predicate = &c["predicate"];
                    let fishing = &predicate["minecraft:type_specific/fishing_hook"];
                    let only_hook = predicate.as_object().is_some_and(|o| o.len() == 1);
                    match self.open_water {
                        Some(open) if only_hook && fishing.is_object() => fishing["in_open_water"]
                            .as_bool()
                            .is_none_or(|want| want == open),
                        _ => false,
                    }
                }
                "minecraft:killed_by_player" => self.entity.is_some_and(|p| p.player.is_some()),
                "minecraft:random_chance_with_enchanted_bonus" => {
                    let level = self.attacker_level(c["enchantment"].as_str().unwrap_or(""));
                    let chance = if level > 0 {
                        level_value(&c["enchanted_chance"], level)
                    } else {
                        c["unenchanted_chance"].as_f64().unwrap_or(0.) as f32
                    };
                    self.random.next_float() < chance
                }
                // DamageSourcePredicate (false without a damage source).
                "minecraft:damage_source_properties" => {
                    let Some(damage) = self.entity.and_then(|p| p.damage.as_ref()) else {
                        return false;
                    };
                    let p = &c["predicate"];
                    let tags_ok = p["tags"].as_array().into_iter().flatten().all(|t| {
                        let has = data
                            .holder_set("damage_type", &t["id"])
                            .iter()
                            .any(|id| loot_id(id) == damage.kind);
                        has == t["expected"].as_bool().unwrap_or(false)
                    });
                    tags_ok
                        && (p["direct_entity"].is_null()
                            || self.entity_matches(&p["direct_entity"], damage.direct.as_ref()))
                        && (p["source_entity"].is_null()
                            || self.entity_matches(&p["source_entity"], damage.source.as_ref()))
                        && p["is_direct"].as_bool().is_none_or(|want| {
                            let direct = damage.is_direct.unwrap_or_else(|| {
                                match (&damage.source, &damage.direct) {
                                    (Some(a), Some(b)) => a.kind == b.kind,
                                    (None, None) => true,
                                    _ => false,
                                }
                            });
                            direct == want
                        })
                }
                // EntityHasScoreCondition: the entity has a score in range in
                // each objective, tested in turn. No score fails, and so does a
                // bound this engine cannot read.
                "minecraft:entity_scores" => {
                    let target = self.target(c["entity"].as_str().unwrap_or(""));
                    let Some(entity) = target else {
                        return false;
                    };
                    let mut wanted = c["scores"].as_object().into_iter().flatten();
                    wanted.all(|(objective, range)| {
                        entity.scores.get(objective).is_some_and(|&score| {
                            number_math::readable_range(range)
                                && value_in_range(range, &score.into(), |v| self.int(v))
                        })
                    })
                }
                // IntValueCheck and FloatValueCheck: the value drawn first,
                // then the bounds it is tested against.
                "minecraft:int_value_check" => {
                    value_in_range(&c["test"], &c["value"], |v| self.int(v))
                }
                "minecraft:float_value_check" => {
                    value_in_range(&c["test"], &c["value"], |v| self.float(v))
                }
                "minecraft:random_chance" => {
                    let chance = self.float(&c["chance"]);
                    self.random.next_float() < chance
                }
                // ExplosionCondition: no roll of this engine carries an
                // EXPLOSION_RADIUS, and without one it always holds.
                "minecraft:survives_explosion" => true,
                "minecraft:location_check" => self.location_matches(c),
                "minecraft:time_check" | "minecraft:weather_check" => {
                    let place = current_native_loot_place();
                    level_checks::evaluate_level_check(c, place.as_deref(), &mut |v| {
                        Some(self.int(v))
                    })
                }
                // BonusLevelTableCondition: `chances[min(level, len - 1)]`, at level 0
                // when the roll has no tool.
                "minecraft:table_bonus" => {
                    let enchantment = loot_id(c["enchantment"].as_str().unwrap_or(""));
                    let tool = self.query.tool.as_ref();
                    let level = tool.map_or(0, |tool| item_level(tool, &enchantment));
                    let chances = c["chances"].as_array().map_or(&[][..], Vec::as_slice);
                    let at = (level.max(0) as usize).min(chances.len().saturating_sub(1));
                    let chance = chances.get(at).and_then(Value::as_f64).unwrap_or(0.) as f32;
                    self.random.next_float() < chance
                }
                // `EnchantmentActiveCheck.test`: the ENCHANTMENT_ACTIVE
                // parameter, absent from every loot context vanilla builds
                // (only `Enchantment.locationContext` sets it), and absent
                // is false whatever `active` asks.
                "minecraft:enchantment_active_check" => false,
                // A mod's own kind: the hook answers; a bare type name is
                // minecraft's own and an unknown one fails.
                k if k.contains(':') && !k.starts_with("minecraft:") => {
                    let mut holds = false;
                    let tags = self.data;
                    native_invoke_loot_condition(k, c, &self.native_ctx(), &mut holds, tags);
                    holds
                }
                // An unknown type fails, as in items.rs `condition`.
                _ => false,
            },
            _ => false,
        }
    }
    /// An item modifier (typed object, inline list or registry reference).
    /// Once the roll has thrown (`Context::thrown`), no further modifier
    /// in the chain draws: vanilla's exception unwinds straight out, so
    /// the random stays exactly where the throw left it.
    fn modify(&mut self, m: &Value, stack: LootStack) -> LootStack {
        // A skipped modifier leaves the stack as it came.
        let Some(_level) = nesting::enter() else {
            return stack;
        };
        if self.thrown {
            return stack;
        }
        let data = self.data;
        match m {
            Value::Null => stack,
            Value::Array(list) => list.iter().fold(stack, |s, f| self.modify(f, s)),
            // `HolderSet`: a tag, one function or a list.
            Value::String(_) => {
                let mut stack = stack;
                for (id, f) in data.named_modifiers(m) {
                    if let Some(_active) = nesting::follow("modifier", &id) {
                        stack = self.modify(f, stack);
                    }
                }
                stack
            }
            Value::Object(_) => {
                if !m["condition"].is_null() && !self.condition(&m["condition"]) {
                    return stack;
                }
                self.run(m, stack)
            }
            _ => stack,
        }
    }
    fn run(&mut self, f: &Value, mut stack: LootStack) -> LootStack {
        let data = self.data;
        match &*full(f["type"].as_str().unwrap_or("")) {
            "minecraft:sequence" => stack = self.modify(&f["functions"], stack),
            "minecraft:set_count" => {
                let base = if f["add"].as_bool() == Some(true) {
                    stack.get_count()
                } else {
                    0
                };
                stack.count = base + self.int(&f["count"]);
            }
            "minecraft:limit_count" => {
                stack.count = limited_count(&f["limit"], stack.get_count(), |v| self.int(v));
            }
            "minecraft:set_damage" => {
                let read = |id| data.component(&stack, id);
                let number = |id| read(id).as_ref().and_then(int_of).map(|n| n as i32);
                // `ItemStack.isDamageableItem`
                if let (Some(max), Some(damage), None) = (
                    number("minecraft:max_damage").filter(|max| *max > 0),
                    number("minecraft:damage"),
                    read("minecraft:unbreakable"),
                ) {
                    let base = if f["add"].as_bool() == Some(true) {
                        1. - damage.clamp(0, max) as f32 / max as f32
                    } else {
                        0.
                    };
                    let pct = 1. - (self.float(&f["damage"]) + base).clamp(0., 1.);
                    let damage = (pct * max as f32).floor() as i32;
                    data.set_number(&mut stack, "minecraft:damage", damage);
                }
            }
            "minecraft:enchant_randomly" => {
                let book = stack.is("minecraft:book");
                let check = !book && f["only_compatible"].as_bool().unwrap_or(true);
                let options: Vec<usize> = match f.get("options") {
                    Some(o) => data
                        .holder_set("enchantment", o)
                        .iter()
                        .filter_map(|n| data.enchantments.iter().position(|e| &e.name == n))
                        .collect(),
                    None => (0..data.enchantments.len()).collect(),
                };
                let options: Vec<usize> = options
                    .into_iter()
                    .filter(|&i| {
                        !check || data.supports_enchantment(stack.item(), &data.enchantments[i])
                    })
                    .collect();
                if !options.is_empty() {
                    let pick = self
                        .random
                        .next_int_bound(options.len() as i32)
                        .unwrap_or(0) as usize;
                    let e = &data.enchantments[options[pick]];
                    let level = next_int(self.random, 1, e.max_level);
                    // A new book: the count and components don't carry over.
                    if book {
                        stack = LootStack::new("minecraft:enchanted_book");
                    }
                    if stack.own_enchantments() {
                        upgrade(&mut stack, &e.name, level);
                    }
                }
            }
            "minecraft:enchant_with_levels" => {
                let cost = self.int(&f["levels"]);
                let source: Vec<usize> = match f.get("options") {
                    Some(o) => data
                        .holder_set("enchantment", o)
                        .iter()
                        .filter_map(|n| data.enchantments.iter().position(|e| &e.name == n))
                        .collect(),
                    None => (0..data.enchantments.len()).collect(),
                };
                let chosen = self.select_enchantments(stack.item(), cost, &source);
                if stack.is("minecraft:book") {
                    stack = LootStack::new("minecraft:enchanted_book");
                }
                if stack.own_enchantments() {
                    for (i, level) in chosen {
                        upgrade(&mut stack, &data.enchantments[i].name, level);
                    }
                }
            }
            "minecraft:set_enchantments" => {
                // Without the field the codec's map is empty, but a book still turns.
                if stack.is("minecraft:book") {
                    data.transmute(&mut stack, "minecraft:enchanted_book");
                }
                let none = serde_json::Map::new();
                set_enchantments(
                    &mut stack,
                    f["enchantments"].as_object().unwrap_or(&none),
                    f["add"].as_bool().unwrap_or(false),
                    |value| self.int(value),
                );
            }
            "minecraft:set_potion" => {
                if let Some(id) = f["id"].as_str() {
                    stack.set_potion(loot_id(id));
                }
            }
            "minecraft:set_stew_effect" => {
                let effects = f["effects"].as_array().cloned().unwrap_or_default();
                if stack.is("minecraft:suspicious_stew") && !effects.is_empty() {
                    let pick = self
                        .random
                        .next_int_bound(effects.len() as i32)
                        .unwrap_or(0) as usize;
                    let effect = &loot_id(effects[pick]["type"].as_str().unwrap_or(""));
                    let mut duration = self.int(&effects[pick]["duration"]);
                    // Seconds, unless the effect is instantaneous.
                    if !is_instantaneous(effect) {
                        duration *= 20;
                    }
                    // SuspiciousStewEffects.withEffectAdded
                    stack.own_stew_effects();
                    stack.stew_effects.push((effect.to_owned(), duration));
                }
            }
            "minecraft:set_ominous_bottle_amplifier" => {
                let amplifier = self.int(&f["amplifier"]).clamp(0, 4);
                data.set_number(&mut stack, "minecraft:ominous_bottle_amplifier", amplifier);
            }
            // SetInstrumentFunction: `options.getRandomElement(random)` becomes the item's
            // `instrument` component (a goat horn's tune).
            "minecraft:set_instrument" => {
                let options = data.holder_set("instrument", &f["options"]);
                if !options.is_empty() {
                    let pick = self
                        .random
                        .next_int_bound(options.len() as i32)
                        .unwrap_or(0) as usize;
                    let instrument = Tag::String(options[pick].as_str().into());
                    data.set_component(&mut stack, "minecraft:instrument", instrument);
                }
            }
            // ToggleTooltips: each named component keeps or loses its tooltip
            // line; the `minecraft:tooltip_display` component carries the
            // hidden ids (and a `hide_tooltip` an earlier function set). The
            // item layer reads the component for its tooltip
            // (`item_tooltip::TooltipDisplay`), so the ids are kept as given.
            "minecraft:toggle_tooltips" => {
                let id = "minecraft:tooltip_display";
                let mut display = data.compound(&stack, id);
                let mut hidden = match display.remove(&"hidden_components".into()) {
                    Some(Tag::List(values)) => values,
                    _ => Vec::new(),
                };
                for (component, shown) in f["toggles"].as_object().into_iter().flatten() {
                    let component = loot_id(component);
                    hidden.retain(|h| !tag_str(h).is_some_and(|h| loot_id(&h) == component));
                    if shown.as_bool() == Some(false) {
                        hidden.push(Tag::String(component.as_str().into()));
                    }
                }
                if !hidden.is_empty() {
                    display.insert("hidden_components".into(), Tag::List(hidden));
                }
                data.set_component(&mut stack, id, Tag::Compound(display));
            }
            "minecraft:set_item" => {
                if let Some(item) = f["item"].as_str() {
                    data.transmute(&mut stack, &loot_id(item));
                }
            }
            // ExplorationMapFunction needs an origin; with one, the map is
            // taken as found here and the game runs the structure search
            // (it drops the map when nothing is found, as the filtered
            // map_id check after it would).
            "minecraft:exploration_map" => {
                stack.map = self.biome.is_some() && !stack.is_empty();
                if stack.map {
                    stack.exploration = Some(Box::new(ExplorationMap::from_json(f)));
                }
            }
            "minecraft:filtered" => {
                let branch = data.filtered_branch(f, &mut stack);
                stack = self.modify(branch, stack);
            }
            "minecraft:discard" => stack = LootStack::empty(),
            // SetCustomDataFunction: the function's compound merges into the
            // `minecraft:custom_data` component the stack already has, a
            // nested compound key by key and any other value replaced. The
            // item layer keeps the component in `other`, where the spawn egg,
            // bucket and block entity code read it.
            "minecraft:set_custom_data" => {
                let id = "minecraft:custom_data";
                // `TagParser.LENIENT_CODEC`: a compound or its SNBT text ("tag": "{a:1b}").
                let Some(Tag::Compound(tag)) = nbt_predicate_tag(&f["tag"]) else {
                    return stack;
                };
                let mut merged = data.compound(&stack, id);
                tag_merge_into(&mut merged, &tag);
                // `CustomData.update` removes a component it leaves empty.
                if merged.is_empty() {
                    data.remove_component(&mut stack, id);
                } else {
                    data.set_component(&mut stack, id, Tag::Compound(merged));
                }
            }
            "minecraft:enchanted_count_increase" => {
                let level = self.attacker_level(f["enchantment"].as_str().unwrap_or(""));
                if level != 0 {
                    let addition = level as f32 * self.float(&f["count"]);
                    // ItemStack.grow(Math.round(addition)): an int sum, so a mod's
                    // huge level wraps as in Java, and the stack is empty.
                    stack.count = stack
                        .get_count()
                        .wrapping_add((addition + 0.5).floor() as i32);
                    let limit = int_value(&f["limit"]).unwrap_or(0) as i32;
                    if limit > 0 && !stack.is_empty() && stack.count > limit {
                        stack.count = limit;
                    }
                }
            }
            "minecraft:furnace_smelt" => {
                if !stack.is_empty()
                    && let Some((_, result, count)) = data
                        .smelting
                        .iter()
                        .find(|(ingredient, _, _)| data.item_in(&stack.item, ingredient))
                {
                    let input = if f["use_input_count"].as_bool().unwrap_or(true) {
                        stack.count
                    } else {
                        1
                    };
                    let mut smelted = LootStack::new(result);
                    smelted.count = (input * count).min(data.facts(result).max_stack);
                    stack = smelted;
                }
            }
            // SetLoreFunction: the lines, each a text component, go through
            // the function's `ListOperation` over the `minecraft:lore`
            // component the stack already has. The item layer reads that
            // component back for the tooltip (`item_tooltip::lore_texts`), so
            // the lines are kept as written; the `resolutionContext` selectors
            // are not modelled.
            "minecraft:set_lore" => {
                let id = "minecraft:lore";
                let old = data.list(&stack, id);
                let mut spec = f.clone();
                spec["values"] = f["lore"].clone();
                // `ItemLore.MAX_LINES`
                let lines = list_operation_capped(&spec, old, 256, |v| {
                    horizon_core::json_nbt::json_to_tag(v).unwrap_or(Tag::String("".into()))
                });
                data.set_component(&mut stack, id, Tag::List(lines));
            }
            // SetNameFunction: the component the target names (custom_name by
            // default). The entity-resolved selectors and scores are not
            // modelled; no table uses `entity`.
            "minecraft:set_name" if !f["name"].is_null() => {
                let target = f["target"].as_str().unwrap_or("custom_name");
                let id = format!("minecraft:{target}");
                stack.unpatch(&id);
                let name = json_tag(&f["name"]);
                if !name.is_some_and(|name| data.is_default(&stack.item, &id, &name)) {
                    stack.names.push((id, f["name"].clone()));
                }
            }
            // SetCustomModelDataFunction: the model data's four lists, each
            // by a `ListOperation` over the component the stack already has.
            // Floats and colours come from number providers (drawn with the
            // loot random), flags and strings as they are written.
            "minecraft:set_custom_model_data" => {
                let id = "minecraft:custom_model_data";
                let mut content = data.compound(&stack, id);
                for key in ["floats", "flags", "strings", "colors"] {
                    if !f[key].is_object() {
                        continue;
                    }
                    // NbtOps.getStream also reads numeric arrays from saved components.
                    let old = crate::datafix::dynamic::stream(content.get(&key.into()))
                        .into_iter()
                        .map(
                            |value| match (key, crate::datafix::dynamic::as_number(&value)) {
                                ("floats", Some(v)) => Tag::Float(v.float_value().to_bits()),
                                ("flags", Some(v)) => Tag::Byte(i8::from(v.byte_value() != 0)),
                                ("colors", Some(v)) => Tag::Int(v.int_value()),
                                _ => value,
                            },
                        )
                        .collect();
                    let list = list_operation(&f[key], old, |v| match key {
                        "floats" => Tag::Float(self.float(v).to_bits()),
                        "flags" => Tag::Byte(i8::from(v.as_bool().unwrap_or(false))),
                        "strings" => Tag::String(v.as_str().unwrap_or_default().into()),
                        // COLOR_PROVIDER_CODEC accepts an RGB triple as well as an int provider.
                        _ if v.is_array() => Tag::Int(
                            json_tag(v)
                                .and_then(|v| horizon_core::color::rgb_color_from_tag(&v))
                                .unwrap_or(0),
                        ),
                        _ => Tag::Int(self.int(v)),
                    });
                    content.insert(key.into(), Tag::List(list));
                }
                data.set_component(&mut stack, id, Tag::Compound(content));
            }
            // SetBannerPatternFunction: the layers a banner or shield gets,
            // replacing the component's own list or added to its end
            // (`BannerPatternLayers.Builder.addAll` twice). A layer is a
            // pattern id and a dye name, so the list is kept as it came.
            "minecraft:set_banner_pattern" => {
                let id = "minecraft:banner_patterns";
                let Ok(Tag::List(layers)) = horizon_core::json_nbt::json_to_tag(&f["patterns"])
                else {
                    return stack;
                };
                let layers = if f["append"].as_bool() == Some(true) {
                    data.list(&stack, id).into_iter().chain(layers).collect()
                } else {
                    layers
                };
                data.set_component(&mut stack, id, Tag::List(layers));
            }
            // SetBookCoverFunction: the written book's title, author and
            // generation, kept over the component the stack already carries (an
            // earlier function's) with its pages and resolved flag. The title is
            // a `Filterable` (raw text, filtered when a server filtered it), so
            // it is kept as it came; a non-book item takes the component too, as
            // any component may sit on any stack. A stack without the component
            // starts from `WrittenBookContent.EMPTY`: a blank title and author,
            // already resolved.
            "minecraft:set_book_cover" => {
                let id = "minecraft:written_book_content";
                let mut content = data.compound(&stack, id);
                if data.component(&stack, id).is_none() {
                    let blank = Tag::String("".into());
                    content.insert("title".into(), Tag::compound([("raw", blank.clone())]));
                    content.insert("author".into(), blank);
                    content.insert("resolved".into(), Tag::Byte(1));
                }
                {
                    let map = &mut content;
                    for field in ["title", "author"] {
                        if let Some(value) = f.get(field)
                            && let Ok(tag) = horizon_core::json_nbt::json_to_tag(value)
                        {
                            map.insert(field.into(), tag);
                        }
                    }
                    // `WrittenBookContent`'s generation is 0 to 3; the codec
                    // refuses the rest, so a table that asks for more is clamped
                    // as the item's own parse does.
                    if let Some(generation) = f["generation"].as_i64() {
                        map.insert("generation".into(), Tag::Int(generation.clamp(0, 3) as i32));
                    }
                }
                data.set_component(&mut stack, id, Tag::Compound(content));
            }
            // SetWrittenBookPagesFunction: the pages go through the function's
            // `ListOperation` over the written book content the stack already
            // has, keeping its title, author and generation. The item layer
            // reads the content into the book's fields
            // (`item_data::written_book_from_tag`).
            "minecraft:set_written_book_pages" => {
                let id = "minecraft:written_book_content";
                let mut content = data.compound(&stack, id);
                let old = match content.remove(&"pages".into()) {
                    Some(Tag::List(values)) => values,
                    _ => Vec::new(),
                };
                let mut spec = f.clone();
                spec["values"] = f["pages"].clone();
                let pages = list_operation(&spec, old, |v| {
                    horizon_core::json_nbt::json_to_tag(v).unwrap_or(Tag::String("".into()))
                });
                // WrittenBookContent.withReplacedPages resolves the new pages on first read.
                content.remove(&"resolved".into());
                content.insert("pages".into(), Tag::List(pages));
                data.set_component(&mut stack, id, Tag::Compound(content));
            }
            // SetWritableBookPagesFunction: the pages go through the
            // function's `ListOperation` over the writable book content the
            // stack already has (`WritableBookContent.EMPTY` when it has
            // none), keeping the stack's other components. The item layer
            // reads the content into the book's editable pages
            // (`item_data::decode_components` -> `writable_pages`).
            "minecraft:set_writable_book_pages" => {
                let id = "minecraft:writable_book_content";
                let mut content = data.compound(&stack, id);
                let old = match content.remove(&"pages".into()) {
                    Some(Tag::List(values)) => values,
                    _ => Vec::new(),
                };
                let mut spec = f.clone();
                spec["values"] = f["pages"].clone();
                // `WritableBookContent.MAX_PAGES`: the page codec limits the
                // replacement list, and append or insert past 100 is ignored.
                let pages = list_operation_capped(&spec, old, 100, |v| {
                    horizon_core::json_nbt::json_to_tag(v).unwrap_or(Tag::String("".into()))
                });
                content.insert("pages".into(), Tag::List(pages));
                data.set_component(&mut stack, id, Tag::Compound(content));
            }
            // SetAttributesFunction: each modifier's slot is picked from
            // its groups, then its amount drawn, in order
            // (`updateModifiers`); `replace` (default true) starts from
            // no modifiers, otherwise from the stack's effective ones
            // (its own component, else its item type's defaults).
            "minecraft:set_attributes" => {
                let mut additions: Vec<AttributeAddition> = Vec::new();
                for m in f["modifiers"].as_array().into_iter().flatten() {
                    let slots: Vec<String> = match &m["slot"] {
                        Value::String(s) => vec![s.clone()],
                        Value::Array(list) => list
                            .iter()
                            .filter_map(Value::as_str)
                            .map(str::to_owned)
                            .collect(),
                        _ => vec!["any".to_owned()],
                    };
                    if slots.is_empty() {
                        continue;
                    }
                    let slot = slots
                        [self.random.next_int_bound(slots.len() as i32).unwrap_or(0) as usize]
                        .clone();
                    let amount = self.float(&m["amount"]);
                    additions.push((
                        loot_id(m["id"].as_str().unwrap_or("")),
                        loot_id(m["attribute"].as_str().unwrap_or("")),
                        m["operation"].as_str().unwrap_or("add_value").to_owned(),
                        f64::from(amount),
                        slot,
                    ));
                }
                let id = "minecraft:attribute_modifiers";
                let seed = data.component(&stack, id);
                let tag = attribute_modifiers_tag(
                    &seed.as_ref().map_or_else(Vec::new, attribute_rows_from_tag),
                    f["replace"].as_bool().unwrap_or(true),
                    &additions,
                );
                data.set_component(&mut stack, id, tag);
            }
            // CopyNameFunction: the source Nameable's custom name becomes
            // the stack's `custom_name` (an unnamed source clears it, as
            // `ItemStack.set(type, null)` does); a source the context does
            // not carry leaves the stack alone.
            "minecraft:copy_name" => {
                let source = f["source"].as_str().unwrap_or("");
                let name: Option<Option<Tag>> = if source == "block_entity" {
                    current_native_loot_place().and_then(|place| {
                        let named =
                            place.block_entity.is_some() || place.block_entity_components.is_some();
                        named.then(|| {
                            place
                                .block_entity_components
                                .as_ref()
                                .and_then(|c| c.get("minecraft:custom_name").cloned())
                                .or_else(|| {
                                    place
                                        .block_entity
                                        .as_ref()
                                        .and_then(|be| be.get("CustomName").cloned())
                                })
                        })
                    })
                } else {
                    self.target(source).map(|e| e.custom_name.clone())
                };
                if let Some(name) = name {
                    match name {
                        Some(name) => data.set_component(&mut stack, "minecraft:custom_name", name),
                        None => data.remove_component(&mut stack, "minecraft:custom_name"),
                    }
                }
            }
            // CopyCustomDataFunction: the provider's tag (the block
            // entity's saved tag, or the entity's carried save) copied
            // into `custom_data` by the operations. Command storage is
            // not carried into loot contexts, so that provider reads as
            // absent here.
            "minecraft:copy_custom_data" => {
                let provider = &f["source"];
                let target = provider["target"].as_str().unwrap_or("");
                let source_tag: Option<Tag> = match provider["type"].as_str().unwrap_or("") {
                    "minecraft:context" | "context" => {
                        if target == "block_entity" {
                            current_native_loot_place().and_then(|p| p.block_entity.clone())
                        } else {
                            self.target(target).and_then(|e| e.nbt.clone())
                        }
                    }
                    _ => None,
                };
                if let Some(source_tag) = source_tag {
                    let id = "minecraft:custom_data";
                    let mut copied = data.compound(&stack, id);
                    if apply_copy_ops(&mut copied, &source_tag, &f["ops"]) {
                        data.set_component(&mut stack, id, Tag::Compound(copied));
                    }
                }
            }
            // SetContainerContents: the entries roll into the named
            // container component of the output stack, replacing what it
            // held (`ContainerComponentManipulator.setContents`).
            "minecraft:set_contents" => {
                let component = loot_id(f["component"].as_str().unwrap_or(""));
                if !stack.is_empty()
                    && matches!(
                        component.as_str(),
                        "minecraft:container"
                            | "minecraft:bundle_contents"
                            | "minecraft:charged_projectiles"
                    )
                {
                    let mut contents: Vec<LootStack> = Vec::new();
                    for entry in f["entries"].as_array().into_iter().flatten() {
                        self.contents_entry(entry, &mut contents);
                        if self.thrown {
                            break;
                        }
                    }
                    contents.retain(|s| !s.is_empty());
                    let tag = container_contents_tag(&component, &contents, loot_stack_template);
                    data.set_component(&mut stack, &component, tag);
                }
            }
            // ModifyContainerContents: the modifier runs over each stack
            // the named container component already holds
            // (`ContainerComponentManipulator.modifyItems`): no component,
            // no work; empty contents skip the modifier, each result is
            // limited to its max stack size, and container slots keep
            // their indices (`ItemContainerContents.fromItems`: empties
            // are holes, only the trailing end is trimmed).
            "minecraft:modify_contents" => {
                let component = loot_id(f["component"].as_str().unwrap_or(""));
                if !stack.is_empty()
                    && matches!(
                        component.as_str(),
                        "minecraft:container"
                            | "minecraft:bundle_contents"
                            | "minecraft:charged_projectiles"
                    )
                {
                    let existing = data.component(&stack, &component);
                    if let Some(Tag::List(entries)) = &existing {
                        let mut slots: Vec<(Option<i32>, LootStack)> = Vec::new();
                        for entry in entries {
                            let (slot, template) = if component == "minecraft:container" {
                                (
                                    match entry.get("slot") {
                                        Some(Tag::Int(slot)) => Some(*slot),
                                        Some(Tag::Short(slot)) => Some(i32::from(*slot)),
                                        Some(Tag::Byte(slot)) => Some(i32::from(*slot)),
                                        Some(Tag::Long(slot)) => Some(*slot as i32),
                                        _ => None,
                                    },
                                    entry.get("item"),
                                )
                            } else {
                                (None, Some(entry))
                            };
                            if let Some(inner) = template.and_then(|t| data.stack_from_template(t))
                            {
                                slots.push((slot, inner));
                            }
                        }
                        if component == "minecraft:container" {
                            slots.sort_by_key(|(slot, _)| slot.unwrap_or(i32::MAX));
                        }
                        let mut contents: Vec<LootStack> = Vec::new();
                        let mut tagged: Vec<Tag> = Vec::new();
                        for (slot, mut inner) in slots {
                            if inner.is_empty() {
                                continue;
                            }
                            inner = self.modify(&f["modifier"], inner);
                            if inner.is_empty() {
                                continue;
                            }
                            let max = data.stack_max(&inner);
                            if inner.count > max {
                                inner.count = max;
                            }
                            if component == "minecraft:container" {
                                tagged.push(Tag::compound([
                                    ("slot", Tag::Int(slot.unwrap_or(tagged.len() as i32))),
                                    ("item", loot_stack_template(&inner)),
                                ]));
                            }
                            contents.push(inner);
                        }
                        let tag = if component == "minecraft:container" {
                            Tag::List(tagged)
                        } else {
                            container_contents_tag(&component, &contents, loot_stack_template)
                        };
                        data.set_component(&mut stack, &component, tag);
                    }
                }
            }
            // SetContainerLootTable: the `container_loot` component (the
            // table id and its seed, omitted at zero as its codec omits it).
            "minecraft:set_loot_table" => {
                if !stack.is_empty() {
                    let mut fields = vec![(
                        "loot_table",
                        Tag::String(
                            loot_id(f["loot_table_id"].as_str().unwrap_or(""))
                                .as_str()
                                .into(),
                        ),
                    )];
                    if let Some(seed) = f["seed"].as_i64().filter(|s| *s != 0) {
                        fields.push(("seed", Tag::Long(seed)));
                    }
                    let id = "minecraft:container_loot";
                    data.set_component(&mut stack, id, Tag::compound(fields));
                }
            }
            // FillPlayerHead: a player head takes the target player's
            // profile (`ResolvableProfile.createResolved`).
            "minecraft:fill_player_head" => {
                if stack.is("minecraft:player_head") {
                    let name = f["entity"].as_str().unwrap_or("this");
                    if let Some(profile) = self.target(name).and_then(|e| e.profile.clone()) {
                        data.set_component(&mut stack, "minecraft:profile", profile);
                    }
                }
            }
            // SetFireworksFunction: the flight duration and the explosions
            // list operation over the `fireworks` component the stack
            // already has (the empty default when it has none).
            "minecraft:set_fireworks" => {
                let id = "minecraft:fireworks";
                let existing = data.component(&stack, id);
                let mut flight = 0i32;
                let mut explosions: Vec<Tag> = Vec::new();
                if let Some(tag) = &existing {
                    // `flight_duration` is an unsigned byte in vanilla's
                    // codec: a saved byte reads back through & 0xFF.
                    let duration = tag.get("flight_duration").and_then(unsigned_byte_of);
                    flight = duration.map_or(0, i32::from);
                    if let Some(Tag::List(list)) = tag.get("explosions") {
                        explosions = list.clone();
                    }
                }
                if let Some(duration) = f["flight_duration"].as_i64() {
                    flight = (duration & 0xFF) as i32;
                }
                if !f["explosions"].is_null() {
                    let spec = match &f["explosions"] {
                        Value::Array(_) => {
                            let mut map = serde_json::Map::new();
                            map.insert("values".to_owned(), f["explosions"].clone());
                            Value::Object(map)
                        }
                        other => other.clone(),
                    };
                    explosions = list_operation_capped(&spec, explosions, 256, |v| {
                        explosion_tag(&explosion_from_json(v))
                    });
                }
                let mut fields = Vec::new();
                if flight != 0 {
                    fields.push(("flight_duration", Tag::Byte(flight as i8)));
                }
                if !explosions.is_empty() {
                    fields.push(("explosions", Tag::List(explosions)));
                }
                data.set_component(&mut stack, id, Tag::compound(fields));
            }
            // SetFireworkExplosionFunction: the fields it names over the
            // `firework_explosion` component the stack already has (the
            // small-ball default when it has none).
            "minecraft:set_firework_explosion" => {
                let id = "minecraft:firework_explosion";
                let old = data.component(&stack, id);
                let mut parts = old.as_ref().map(explosion_parts).unwrap_or_default();
                if let Some(shape) = f["shape"].as_str() {
                    parts.shape = shape.to_owned();
                }
                let ints = |key: &str| {
                    f[key].as_array().map(|list| {
                        list.iter()
                            .filter_map(Value::as_i64)
                            .map(|n| n as i32)
                            .collect::<Vec<i32>>()
                    })
                };
                if let Some(colors) = ints("colors") {
                    parts.colors = colors;
                }
                if let Some(fade) = ints("fade_colors") {
                    parts.fade_colors = fade;
                }
                if let Some(trail) = f["trail"].as_bool() {
                    parts.trail = trail;
                }
                if let Some(twinkle) = f["twinkle"].as_bool() {
                    parts.twinkle = twinkle;
                }
                data.set_component(&mut stack, id, explosion_tag(&parts));
            }
            // CopyComponentsFunction: the source getter's components,
            // filtered by `include`/`exclude`, applied over the stack's
            // own. The block entity's collected components are carried;
            // an entity contributes the ones `LootEntity::components` names.
            "minecraft:copy_components" => {
                let source = f["source"].as_str().unwrap_or("");
                let map: Vec<(String, Tag)> = if source == "block_entity" {
                    current_native_loot_place()
                        .and_then(|p| p.block_entity_components.clone())
                        .map(|c| match c {
                            Tag::Compound(map) => map
                                .into_iter()
                                .map(|(k, v)| (k.to_string_lossy(), v))
                                .collect(),
                            _ => Vec::new(),
                        })
                        .unwrap_or_default()
                } else {
                    self.target(source)
                        .map(LootEntity::components)
                        .unwrap_or_default()
                };
                let listed = |key: &str| -> Option<Vec<String>> {
                    f[key]
                        .as_array()
                        .map(|list| list.iter().filter_map(Value::as_str).map(loot_id).collect())
                };
                let include = listed("include");
                let exclude = listed("exclude");
                for (id, tag) in map {
                    let included = include.as_ref().is_none_or(|l| l.contains(&id));
                    let excluded = exclude.as_ref().is_some_and(|l| l.contains(&id));
                    if included && !excluded {
                        data.set_component(&mut stack, &id, tag);
                    }
                }
            }
            // SetRandomDyesFunction: that many dye colours picked at
            // random and mixed in (`DyedItemColor.applyDyes` also takes
            // the stack down to one).
            "minecraft:set_random_dyes" => {
                let rolls = self.int(&f["number_of_dyes"]);
                if rolls > 0 {
                    let dyes: Vec<usize> = (0..rolls)
                        .map(|_| self.random.next_int_bound(16).unwrap_or(0) as usize)
                        .collect();
                    // `copyWithCount` of an empty stack is the empty stack.
                    if stack.is_empty() {
                        return LootStack::empty();
                    }
                    let id = "minecraft:dyed_color";
                    let current = data.component(&stack, id).as_ref().and_then(int_of);
                    let color = apply_dyes(current.map(|rgb| rgb as i32), &dyes);
                    stack.count = 1;
                    data.set_component(&mut stack, id, Tag::Int(color));
                }
            }
            // SetRandomPotionFunction: one potion from `options` (or the
            // whole registry when it names none) becomes the stack's
            // `potion_contents` potion.
            "minecraft:set_random_potion" => {
                let pick: Option<String> = if f["options"].is_null() {
                    let pick = self
                        .random
                        .next_int_bound(VANILLA_POTIONS.len() as i32)
                        .unwrap_or(0) as usize;
                    Some(VANILLA_POTIONS[pick].to_owned())
                } else {
                    let options = data.holder_set("potion", &f["options"]);
                    if options.is_empty() {
                        None
                    } else {
                        let pick = self
                            .random
                            .next_int_bound(options.len() as i32)
                            .unwrap_or(0) as usize;
                        Some(loot_id(&options[pick]))
                    }
                };
                if let Some(id) = pick {
                    stack.set_potion(id);
                }
            }
            // SetComponentsFunction: the patch's components, applied when the
            // stack becomes an item (trim on worn armour, see `mobs::finalize`).
            "minecraft:set_components" => {
                for (id, value) in f["components"].as_object().into_iter().flatten() {
                    if let Some(removed) = id.strip_prefix('!') {
                        data.remove_component(&mut stack, &loot_id(removed));
                        continue;
                    }
                    let id = loot_id(id);
                    let tag = if value.is_null() {
                        None
                    } else {
                        // CustomData uses TagParser's lenient codec: an SNBT
                        // string is a compound, not a literal string tag.
                        let decoded = if id == "minecraft:custom_data" && value.is_string() {
                            nbt_predicate_tag(value)
                        } else {
                            horizon_core::json_nbt::json_to_tag(value).ok()
                        };
                        let Some(tag) = decoded else {
                            continue;
                        };
                        Some(tag)
                    };
                    match tag {
                        Some(tag) if data.is_default(&stack.item, &id, &tag) => stack.unpatch(&id),
                        tag => {
                            stack.forget(&id);
                            stack.components.push((id, tag));
                        }
                    }
                }
            }
            // A mod's own kind: the hook changes the stack.
            k if k.contains(':') && !k.starts_with("minecraft:") => {
                let tags = self.data;
                native_invoke_loot_function(k, f, &self.native_ctx(), &mut stack, tags);
            }
            // Lore and other data without random draws.
            _ => {}
        }
        stack
    }
    /// EnchantmentHelper.selectEnchantment.
    fn select_enchantments(
        &mut self,
        item: &str,
        mut cost: i32,
        source: &[usize],
    ) -> Vec<(usize, i32)> {
        let data = self.data;
        let mut results = Vec::new();
        let Some(value) = data.facts(item).enchantable else {
            return results;
        };
        cost += 1
            + self.random.next_int_bound(value / 4 + 1).unwrap_or(0)
            + self.random.next_int_bound(value / 4 + 1).unwrap_or(0);
        let span = (self.random.next_float() + self.random.next_float() - 1.) * 0.15;
        cost = ((cost as f32 + cost as f32 * span + 0.5).floor() as i32).max(1);
        let book = item == "minecraft:book";
        let mut available: Vec<(usize, i32)> = Vec::new();
        for &i in source {
            let e = &data.enchantments[i];
            if !data.is_primary_enchantment(item, e, book) {
                continue;
            }
            for level in (1..=e.max_level).rev() {
                if cost >= e.min_cost(level) && cost <= e.max_cost(level) {
                    available.push((i, level));
                    break;
                }
            }
        }
        if available.is_empty() {
            return results;
        }
        let pick = |random: &mut R, list: &[(usize, i32)]| weighted_enchantment(data, random, list);
        // A `WeightedRandom` throw discards the picks made so far and
        // propagates out of the roll (see `Context::thrown`).
        match pick(self.random, &available) {
            Ok(one) => results.extend(one),
            Err(_) => {
                self.thrown = true;
                return Vec::new();
            }
        }
        while self.random.next_int_bound(50).unwrap_or(0) <= cost {
            if let Some(&(last, _)) = results.last() {
                available.retain(|&(i, _)| data.compatible_enchantments(last, i));
            }
            if available.is_empty() {
                break;
            }
            match pick(self.random, &available) {
                Ok(one) => results.extend(one),
                Err(_) => {
                    self.thrown = true;
                    return Vec::new();
                }
            }
            cost /= 2;
        }
        results
    }
    /// LootTable.getRandomItemsRaw.
    fn table_raw(&mut self, name: &str, table: &Value, sink: &mut Sink<'_, R>) {
        let Some(_level) = nesting::enter() else {
            return;
        };
        // Only a named table can form a loop: an inline one is its own node of the JSON that
        // holds it, so nothing tracks it.
        let named = name != "<inline>";
        if self.thrown || named && self.visited.iter().any(|v| v == name) {
            return;
        }
        if named {
            self.visited.push(name.to_owned());
        }
        let table_modifier = &table["modifier"];
        for pool in table["pools"].as_array().into_iter().flatten() {
            if self.thrown {
                break;
            }
            if !pool["condition"].is_null() && !self.condition(&pool["condition"]) {
                continue;
            }
            // LootPool.addRandomItems: `rolls.getInt` draws before
            // `bonusRolls.getFloat`.
            let base = self.int(&pool["rolls"]);
            let bonus = if pool["bonus_rolls"].is_null() {
                0.0
            } else {
                self.float(&pool["bonus_rolls"])
            };
            let rolls = base + (bonus * self.luck).floor() as i32;
            for _ in 0..rolls {
                if self.thrown {
                    break;
                }
                self.add_random_item(pool, &mut |c, stack| {
                    let stack = c.modify(&pool["modifier"], stack);
                    if c.thrown {
                        return;
                    }
                    let stack = c.modify(table_modifier, stack);
                    if c.thrown {
                        return;
                    }
                    sink(c, stack);
                });
            }
        }
        if named {
            self.visited.pop();
        }
    }
    /// LootPool.addRandomItem.
    fn add_random_item(&mut self, pool: &Value, sink: &mut Sink<'_, R>) {
        let mut valid: Vec<Choice<'_>> = Vec::new();
        for entry in pool["entries"].as_array().into_iter().flatten() {
            self.expand(entry, &mut valid);
        }
        // The pool consumer keeps an entry iff its effective weight is
        // positive (see `expand`) and totals those weights in a Java
        // `int` (`MutableInt`), so the sum wraps.
        let luck = self.luck;
        let weight = |c: &Choice<'_>| Self::effective_weight(c.entry, luck);
        let total = valid
            .iter()
            .fold(0i32, |total, e| total.wrapping_add(weight(e)));
        if total == 0 || valid.is_empty() {
            return;
        }
        let chosen = if valid.len() == 1 {
            valid.swap_remove(0)
        } else if total < 0 {
            // `random.nextInt(total)` throws "Bound must be positive"
            // before drawing; abort the roll with no draw consumed.
            self.thrown = true;
            return;
        } else {
            let mut index = self.random.next_int_bound(total).unwrap_or(0);
            let Some(at) = valid.iter().position(|e| {
                index -= weight(e);
                index < 0
            }) else {
                return;
            };
            valid.swap_remove(at)
        };
        self.create(&chosen, sink);
    }
    /// `EntryBase.getWeight`: `max(floor(weight + quality * luck), 0)`, the
    /// float-to-int conversion saturating as Java's does.
    fn effective_weight(entry: &Value, luck: f32) -> i32 {
        let w = int_value(&entry["weight"]).unwrap_or(1) as f32
            + int_value(&entry["quality"]).unwrap_or(0) as f32 * luck;
        w.floor().max(0.0) as i32
    }
    /// LootPoolEntryContainer.expand: the singleton entries that can run.
    /// One `set_contents` entry expanded the way
    /// `LootPoolEntryContainer.expand` expands it for that function: each
    /// entry produces its stacks (weighted pools are not picked from),
    /// `alternatives` stops at the first producing child and `empty`
    /// produces nothing. Returns whether the entry produced, for
    /// `alternatives`. `dynamic` and `slots` entries are not expanded.
    fn contents_entry(&mut self, entry: &Value, out: &mut Vec<LootStack>) -> bool {
        let Some(_level) = nesting::enter() else {
            return false;
        };
        if self.thrown {
            return false;
        }
        if !entry["condition"].is_null() && !self.condition(&entry["condition"]) {
            return false;
        }
        let data = self.data;
        let emit = |this: &mut Self, stack: LootStack, out: &mut Vec<LootStack>| {
            let stack = this.modify(&entry["modifier"], stack);
            data.split(stack, out);
        };
        match &*full(entry["type"].as_str().unwrap_or("")) {
            "minecraft:item" => {
                let name = full(entry["name"].as_str().unwrap_or("minecraft:air"));
                emit(self, LootStack::new(&name), out);
                true
            }
            "minecraft:tag" => {
                let items = data.holder_set("item", &entry["items"]);
                // Expanded, `expand` yields one singleton per item and the
                // contents function runs each; unexpanded, the one singleton
                // emits every item. Either way every item is emitted and no
                // draw is taken (pinned by loot_empty_positions), except an
                // expanded empty tag, which expands to nothing.
                if entry["expand"].as_bool().unwrap_or(false) && items.is_empty() {
                    return false;
                }
                for item in &items {
                    emit(self, LootStack::new(item), out);
                }
                true
            }
            "minecraft:loot_table" => {
                let mut rolled: Vec<LootStack> = Vec::new();
                match &entry["value"] {
                    Value::String(name) => {
                        let name = &*full(name);
                        if let Some(table) = data.tables.get(name) {
                            self.table_raw(name, table, &mut |_, stack| rolled.push(stack));
                        }
                    }
                    inline @ Value::Object(_) => {
                        self.table_raw("<inline>", inline, &mut |_, stack| rolled.push(stack))
                    }
                    _ => {}
                }
                for stack in rolled {
                    emit(self, stack, out);
                }
                true
            }
            "minecraft:alternatives" => entry["children"]
                .as_array()
                .into_iter()
                .flatten()
                .any(|c| self.contents_entry(c, out)),
            "minecraft:group" => {
                for c in entry["children"].as_array().into_iter().flatten() {
                    self.contents_entry(c, out);
                }
                true
            }
            "minecraft:sequence" => {
                for c in entry["children"].as_array().into_iter().flatten() {
                    if !self.contents_entry(c, out) {
                        return false;
                    }
                }
                true
            }
            // An empty entry expands successfully and emits nothing, as
            // it does for a pool: expansion success is not stack count,
            // so `alternatives` stops here rather than falling through.
            "minecraft:empty" => true,
            _ => false,
        }
    }
    fn expand<'v>(&mut self, entry: &'v Value, out: &mut Vec<Choice<'v>>) -> bool {
        let Some(_level) = nesting::enter() else {
            return false;
        };
        if !entry["condition"].is_null() && !self.condition(&entry["condition"]) {
            return false;
        }
        let children = || entry["children"].as_array().into_iter().flatten();
        match &*full(entry["type"].as_str().unwrap_or("")) {
            "minecraft:alternatives" => children().any(|c| self.expand(c, out)),
            "minecraft:group" => {
                for c in children() {
                    self.expand(c, out);
                }
                true
            }
            "minecraft:sequence" => {
                for c in children() {
                    if !self.expand(c, out) {
                        return false;
                    }
                }
                true
            }
            // The pool consumer keeps a singleton iff its effective weight
            // (`EntryBase.getWeight`, with luck) is positive, so the raw
            // weight must not pre-filter here: a raw-positive entry can be
            // lucked to zero, and a raw-zero entry can be lucked positive.
            "minecraft:item" | "minecraft:empty" | "minecraft:loot_table" => {
                if Self::effective_weight(entry, self.luck) > 0 {
                    out.push(Choice { entry, item: None });
                }
                true
            }
            // TagEntry: one choice per item when expanded, else one for all.
            "minecraft:tag" => {
                if entry["expand"].as_bool().unwrap_or(false) {
                    let items = self.data.holder_set("item", &entry["items"]);
                    if Self::effective_weight(entry, self.luck) > 0 {
                        for item in items {
                            out.push(Choice {
                                entry,
                                item: Some(item),
                            });
                        }
                    }
                    true
                } else {
                    if Self::effective_weight(entry, self.luck) > 0 {
                        out.push(Choice { entry, item: None });
                    }
                    true
                }
            }
            _ => false,
        }
    }
    /// LootPoolEntry.createItemStack with the entry's modifier.
    fn create(&mut self, choice: &Choice<'_>, sink: &mut Sink<'_, R>) {
        let entry = choice.entry;
        let modifier = &entry["modifier"];
        let mut out = |c: &mut Context<'_, '_, R>, stack: LootStack| {
            if c.thrown {
                return;
            }
            let stack = c.modify(modifier, stack);
            if !c.thrown {
                sink(c, stack);
            }
        };
        match &*full(entry["type"].as_str().unwrap_or("")) {
            "minecraft:item" => {
                let name = full(entry["name"].as_str().unwrap_or("minecraft:air"));
                out(self, LootStack::new(&name));
            }
            "minecraft:tag" => match &choice.item {
                Some(item) => out(self, LootStack::new(item)),
                None => {
                    for item in self.data.holder_set("item", &entry["items"]) {
                        out(self, LootStack::new(&item));
                    }
                }
            },
            "minecraft:loot_table" => match &entry["value"] {
                Value::String(name) => {
                    let name = &*full(name);
                    if let Some(table) = self.data.tables.get(name) {
                        self.table_raw(name, table, &mut out);
                    }
                }
                inline @ Value::Object(_) => self.table_raw("<inline>", inline, &mut out),
                _ => {}
            },
            _ => {}
        }
    }
}
/// A pool entry that can be chosen (an expanded tag entry names its item).
struct Choice<'v> {
    entry: &'v Value,
    item: Option<String>,
}
/// `SetEnchantmentsFunction.run`: set each enchantment in `map` to its level
/// clamped to 0..=255 (`add` adds it to the level already there first) and
/// keep the others.
fn set_enchantments(
    stack: &mut LootStack,
    map: &serde_json::Map<String, serde_json::Value>,
    add: bool,
    mut level: impl FnMut(&serde_json::Value) -> i32,
) {
    // `updateEnchantments` returns before it asks for a level.
    if !stack.own_enchantments() {
        return;
    }
    for (name, value) in map {
        let name = &loot_id(name);
        let provided = level(value);
        let target = if add {
            let existing = stack
                .enchantments
                .iter()
                .find(|(n, _)| n == name)
                .map_or(0, |(_, l)| *l);
            // Java adds two ints before Math.clamp.
            existing.wrapping_add(provided).clamp(0, 255)
        } else {
            provided.clamp(0, 255)
        };
        enchant(stack, name, target);
    }
}

/// `ItemStack.enchant` (`ItemEnchantments.Mutable.upgrade`): the higher of the
/// new level and the one already there.
fn upgrade(stack: &mut LootStack, name: &str, level: i32) {
    if item_level(stack, name) < level {
        enchant(stack, name, level);
    }
}

/// `ItemEnchantments.Mutable.set`: a level of 0 or below takes the entry
/// away, any other is capped at 255 — the only clamp `set_enchantments`
/// ever sees, whatever the enchantment's own maximum.
fn enchant(stack: &mut LootStack, name: &str, level: i32) {
    match stack.enchantments.iter().position(|(n, _)| n == name) {
        Some(slot) if level <= 0 => {
            stack.enchantments.remove(slot);
        }
        Some(slot) => stack.enchantments[slot].1 = level.min(255),
        None if level > 0 => stack.enchantments.push((name.to_owned(), level.min(255))),
        None => {}
    }
}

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
mod namespace_tests {
    use super::*;

    /// A pack's `filter` hides the root's own loot tables.
    #[test]
    fn a_pack_filter_hides_the_roots_loot_tables() {
        let root = std::env::temp_dir().join(format!("horizon-loot-filter-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("data/minecraft/loot_table/blocks")).unwrap();
        for name in ["blocks/stone", "blocks/dirt"] {
            fs::write(
                root.join(format!("data/minecraft/loot_table/{name}.json")),
                r#"{"pools":[]}"#,
            )
            .unwrap();
        }
        let filter = crate::pack_filter::PackFilter::from_meta(
            "file/test",
            &serde_json::json!({"filter":{"block":[{"path":"^loot_table/blocks/stone"}]}}),
        )
        .unwrap();
        let hidden = [filter];
        let overlay = PackOverlay {
            hidden: &hidden,
            ..PackOverlay::NONE
        };
        let tables = shared_tables(&root, &overlay).unwrap();
        assert!(!tables.contains_key("minecraft:blocks/stone"));
        assert!(tables.contains_key("minecraft:blocks/dirt"));
        // The unfiltered tables are another load, not the filtered one's.
        assert!(
            shared_tables(&root, &PackOverlay::NONE)
                .unwrap()
                .contains_key("minecraft:blocks/stone")
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn conditional_loot_selection_and_cache_follow_the_owning_inventory() {
        let root =
            std::env::temp_dir().join(format!("horizon-loot-conditions-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("data/demo/loot_table")).unwrap();
        fs::write(
            root.join("data/demo/loot_table/replaced.json"),
            r#"{"pools":[]}"#,
        )
        .unwrap();
        let conditional = br#"{"neoforge:conditions":[{"type":"neoforge:mod_loaded","modid":"package_id"}],"pools":[]}"#.to_vec();
        fs::write(root.join("data/demo/loot_table/base.json"), &conditional).unwrap();
        let files = vec![
            ("loot_table/demo:replaced".into(), vec![br#"{"pools":[]}"#.to_vec(), conditional]),
            ("loot_table/demo:unknown".into(), vec![br#"{"neoforge:conditions":[{"type":"unsupported"}],"pools":[]}"#.to_vec()]),
            ("tags/demo:item/food".into(), vec![
                br#"{"values":["minecraft:bread"]}"#.to_vec(),
                br#"{"neoforge:conditions":[{"type":"unsupported"}],"replace":true,"values":["minecraft:stone"]}"#.to_vec(),
            ]),
            ("tags/demo:item/absent".into(), vec![br#"{"neoforge:conditions":[{"type":"unsupported"}],"values":[]}"#.to_vec()]),
        ];
        let enabled = crate::conditions::LoadConditions::new(["package_id"]);
        let off = PackOverlay {
            files: &files,
            ..PackOverlay::NONE
        };
        let on = PackOverlay {
            files: &files,
            conditions: &enabled,
            hidden: &[],
        };
        let absent = shared_tables(&root, &off).unwrap();
        assert!(!absent.contains_key("demo:base"));
        assert!(!absent.contains_key("demo:replaced")); // No lower-pack fallback.
        let present = shared_tables(&root, &on).unwrap();
        assert!(!Arc::ptr_eq(&absent, &present));
        assert!(present.contains_key("demo:base"));
        assert!(present.contains_key("demo:replaced"));
        assert!(!present.contains_key("demo:unknown"));
        assert!(Arc::ptr_eq(&absent, &shared_tables(&root, &off).unwrap()));
        fs::write(
            root.join("items.json"),
            r#"{"minecraft:bread":{},"minecraft:stone":{}}"#,
        )
        .unwrap();
        let defaults = crate::item_defaults::read(&root).unwrap();
        let loot = LootData::load(&root, &off, &defaults).unwrap();
        assert_eq!(loot.tag("item", "demo:food"), ["minecraft:stone"]);
        assert!(
            loot.tag_names_of("item")
                .iter()
                .any(|name| name == "demo:absent")
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn set_enchantments_replaces_the_levels() {
        let mut stack = LootStack::new("minecraft:enchanted_book");
        let stored = Tag::compound([
            ("minecraft:sharpness", Tag::Int(1)),
            ("minecraft:thorns", Tag::Int(1)),
        ]);
        stack
            .components
            .push(("minecraft:stored_enchantments".into(), Some(stored)));
        let map = serde_json::json!({"minecraft:sharpness": 2, "minecraft:unbreaking": 3});
        set_enchantments(&mut stack, map.as_object().unwrap(), false, |value| {
            value.as_i64().unwrap_or(0) as i32
        });
        assert_eq!(
            stack.enchantments,
            [
                ("minecraft:sharpness".to_owned(), 2),
                ("minecraft:thorns".to_owned(), 1),
                ("minecraft:unbreaking".to_owned(), 3),
            ]
        );
    }

    /// `SetEnchantmentsFunction` with `add`: the provider's level is added
    /// to the one already on the stack, the sum (or the provider's alone,
    /// without `add`) clamped to 0..=255, and a clamped 0 takes the entry
    /// away (`ItemEnchantments.Mutable.set`) — no reference to any
    /// enchantment's own maximum anywhere.
    #[test]
    fn set_enchantments_adds_clamps_and_removes_at_zero() {
        let mut stack = LootStack::new("minecraft:diamond_sword");
        stack.enchantments.push(("minecraft:sharpness".into(), 250));
        stack.enchantments.push(("minecraft:mending".into(), 1));
        stack.enchantments.push(("minecraft:looting".into(), 1));
        let map = serde_json::json!({
            "minecraft:sharpness": 10,
            "minecraft:mending": -1,
            // 1 + MAX_VALUE wraps negative, removing the enchantment.
            "minecraft:looting": i32::MAX,
            "minecraft:unbreaking": 300,
        });
        set_enchantments(&mut stack, map.as_object().unwrap(), true, |value| {
            value.as_i64().unwrap_or(0) as i32
        });
        assert_eq!(
            stack.enchantments,
            [
                ("minecraft:sharpness".to_owned(), 255),
                ("minecraft:unbreaking".to_owned(), 255),
            ]
        );
        // Without `add` the same map replaces: 10, gone at a negative
        // provider clamped to 0, and 255 for the over-maximum provider.
        let map = serde_json::json!({
            "minecraft:sharpness": 10,
            "minecraft:unbreaking": -3,
        });
        set_enchantments(&mut stack, map.as_object().unwrap(), false, |value| {
            value.as_i64().unwrap_or(0) as i32
        });
        assert_eq!(stack.enchantments, [("minecraft:sharpness".to_owned(), 10)]);
    }

    /// The same root and packs share one map while it is held; other packs
    /// get their own.
    #[test]
    fn loot_tables_are_shared_per_root_and_packs() {
        let root = std::env::temp_dir().join(format!("horizon-loot-share-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("data/minecraft/loot_table/chests")).unwrap();
        fs::write(
            root.join("data/minecraft/loot_table/chests/a.json"),
            r#"{"pools": []}"#,
        )
        .unwrap();
        let first = shared_tables(&root, &PackOverlay::NONE).unwrap();
        let again = shared_tables(&root, &PackOverlay::NONE).unwrap();
        assert!(Arc::ptr_eq(&first, &again));
        assert!(first.contains_key("minecraft:chests/a"));
        let files = [(
            "loot_table/minecraft:chests/b".to_owned(),
            vec![br#"{"pools": []}"#.to_vec()],
        )];
        let packs = shared_tables(&root, &PackOverlay::new(&files)).unwrap();
        assert!(!Arc::ptr_eq(&first, &packs));
        assert!(packs.contains_key("minecraft:chests/b"));
        // A table changed at the same path while `first` is still held: the
        // new file is read, not the held map.
        fs::write(
            root.join("data/minecraft/loot_table/chests/a.json"),
            r#"{"pools": [], "random_sequence": "minecraft:chests/a"}"#,
        )
        .unwrap();
        let changed = shared_tables(&root, &PackOverlay::NONE).unwrap();
        assert!(!Arc::ptr_eq(&first, &changed));
        assert!(
            changed["minecraft:chests/a"]
                .get("random_sequence")
                .is_some()
        );
        assert!(first["minecraft:chests/a"].get("random_sequence").is_none());
        let _ = fs::remove_dir_all(&root);
    }

    /// A table kept as its text reads back as the file's JSON (floats, big
    /// integers, nesting, key order); a file that is not JSON still fails
    /// the load.
    #[test]
    fn loot_tables_read_back_as_loaded() {
        let root = std::env::temp_dir().join(format!("horizon-loot-text-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let dir = root.join("data/minecraft/loot_table/blocks");
        fs::create_dir_all(&dir).unwrap();
        let table = r#"{"type": "minecraft:block", "pools": [{"rolls": 1.5,
            "bonus_rolls": 0.1, "entries": [{"type": "minecraft:item", "name": "minecraft:stone",
            "weight": 9007199254740993, "functions": [{"function": "minecraft:set_count",
            "count": {"type": "minecraft:uniform", "min": -2.25e-7, "max": 1e300}}]}]}],
            "z": null, "a": [true, false, "\u00e9\n"]}"#;
        fs::write(dir.join("stone.json"), table).unwrap();
        let tables = shared_tables(&root, &PackOverlay::NONE).unwrap();
        let expected: Value = serde_json::from_str(table).unwrap();
        assert_eq!(tables.get("minecraft:blocks/stone"), Some(&expected));
        assert_eq!(tables.len(), 1);
        assert!(tables.get("minecraft:blocks/dirt").is_none());
        drop(tables);
        fs::write(dir.join("dirt.json"), r#"{"pools": [}"#).unwrap();
        assert!(shared_tables(&root, &PackOverlay::NONE).is_err());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn empty_registries_reject_required_members_but_keep_optional_tags_empty() {
        let root = std::env::temp_dir().join(format!("loot-empty-tags-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let data = root.join("data/minecraft");
        fs::create_dir_all(data.join("enchantment")).unwrap();
        fs::write(root.join("items.json"), "{}").unwrap();
        fs::write(data.join("enchantment/sharpness.json"), "{}").unwrap();
        for (kind, member) in [("enchantment", "sharpness"), ("item", "stone")] {
            let tags = data.join("tags").join(kind);
            fs::create_dir_all(&tags).unwrap();
            fs::write(
                tags.join("required.json"),
                serde_json::json!({"values": [member]}).to_string(),
            )
            .unwrap();
            fs::write(
                tags.join("optional.json"),
                serde_json::json!({"values": [{"id": member, "required": false}]}).to_string(),
            )
            .unwrap();
        }
        let defaults = crate::item_defaults::read(&root).unwrap();
        let base = LootData::load(&root, &PackOverlay::NONE, &defaults).unwrap();
        assert!(base.in_tag("enchantment", "minecraft:required", "minecraft:sharpness"));
        let filter = crate::pack_filter::PackFilter::from_meta(
            "file/no_enchantments",
            &serde_json::json!({"filter":{"block":[{"path":"^enchantment/"}]}}),
        )
        .unwrap();
        let overlay = PackOverlay {
            hidden: &[filter],
            ..PackOverlay::NONE
        };
        let filtered = LootData::load(&root, &overlay, &defaults).unwrap();
        for kind in ["item", "enchantment"] {
            assert_eq!(filtered.tag_names_of(kind), ["minecraft:optional"]);
            assert!(filtered.members(kind, "minecraft:optional").is_empty());
        }
        fs::remove_dir_all(root).unwrap();
    }

    /// A content mod's enchantments (`data/<ns>/enchantment/`) load beside
    /// vanilla's, and a world's pack replaces one.
    #[test]
    fn loads_every_namespace_enchantments() {
        let root =
            std::env::temp_dir().join(format!("horizon-loot-enchant-ns-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let files = [
            ("items.json", r#"{"minecraft:diamond_hoe": {}}"#),
            ("data/harvestmod/enchantment/tools/broken.json", "{"),
            (
                "data/minecraft/enchantment/mending.json",
                r#"{"supported_items": "minecraft:diamond_hoe", "max_level": 1}"#,
            ),
            (
                "data/harvestmod/enchantment/scythe.json",
                r#"{"supported_items": "minecraft:diamond_hoe", "max_level": 3}"#,
            ),
            (
                "data/harvestmod/enchantment/tools/sweep.json",
                r#"{"supported_items": "minecraft:diamond_hoe", "max_level": 1}"#,
            ),
        ];
        write_test_pack(&root, &files);
        // A valid folder or namespace named enchantment must not change another kind's error policy.
        let unrelated = root.join("data/enchantment/recipe/enchantment/broken.json");
        fs::create_dir_all(unrelated.parent().unwrap()).unwrap();
        fs::write(&unrelated, b"{").unwrap();
        assert!(
            load_kind(
                &root.join("data"),
                "recipe",
                &mut HashMap::new(),
                &PackOverlay::NONE
            )
            .is_err()
        );
        fs::remove_file(unrelated).unwrap();
        let defaults = crate::item_defaults::read(&root).unwrap();
        let data = LootData::load(&root, &PackOverlay::NONE, &defaults).unwrap();
        let level = |data: &LootData, name: &str| {
            data.enchantments
                .iter()
                .find(|e| e.name == name)
                .map(|e| e.max_level)
        };
        assert_eq!(level(&data, "minecraft:mending"), Some(1));
        assert_eq!(level(&data, "harvestmod:scythe"), Some(3));
        assert_eq!(level(&data, "harvestmod:tools/broken"), None);
        assert_eq!(level(&data, "harvestmod:tools/sweep"), Some(1));
        let pack = vec![(
            "enchantment/harvestmod:scythe".to_owned(),
            vec![br#"{"supported_items": "minecraft:diamond_hoe", "max_level": 5}"#.to_vec()],
        )];
        let data = LootData::load(&root, &PackOverlay::new(&pack), &defaults).unwrap();
        assert_eq!(level(&data, "harvestmod:scythe"), Some(5));
        let _ = fs::remove_dir_all(&root);
    }

    /// A content mods' root: the mods' loot tables and tags load beside
    /// vanilla's, under their own namespaces.
    #[test]
    fn loads_every_namespace() {
        let root = std::env::temp_dir().join(format!("horizon-loot-ns-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let files = [
            ("items.json", r#"{"minecraft:bread": {}}"#),
            (
                "data/minecraft/loot_table/chests/village.json",
                r#"{"pools": []}"#,
            ),
            (
                "data/kaisyn/loot_table/village/forest/house.json",
                r#"{"pools": []}"#,
            ),
            (
                "data/kaisyn/tags/item/food.json",
                r#"{"values": ["minecraft:bread"]}"#,
            ),
        ];
        write_test_pack(&root, &files);
        let defaults = crate::item_defaults::read(&root).unwrap();
        let data = LootData::load(&root, &PackOverlay::NONE, &defaults).unwrap();
        assert!(data.has_table("minecraft:chests/village"));
        assert!(data.has_table("kaisyn:village/forest/house"));
        assert!(!data.has_table("minecraft:village/forest/house"));
        assert!(data.in_tag("item", "kaisyn:food", "minecraft:bread"));
        // Rolls and weights written as floats (Towns and Towers' tables).
        let table = r#"{"pools": [{"rolls": {"type": "minecraft:uniform", "min": 3.0, "max": 3.0},
            "entries": [{"type": "minecraft:item", "name": "minecraft:bread", "weight": 2.0}]}]}"#;
        fs::write(
            root.join("data/kaisyn/loot_table/village/forest/house.json"),
            table,
        )
        .unwrap();
        let data = LootData::load(&root, &PackOverlay::NONE, &defaults).unwrap();
        let filled = data.fill("kaisyn:village/forest/house", 1, 27, None);
        let count: i32 = filled.iter().flatten().map(|s| s.count).sum();
        assert_eq!(count, 3);
        let _ = fs::remove_dir_all(&root);
    }

    /// Furnace drops read the recipes too: a mod's recipe that asks for an item or a tag is
    /// answered from the load's own items, and leaves no error that would refuse the world.
    #[test]
    fn furnace_drops_answer_recipe_conditions_about_items() {
        let root =
            std::env::temp_dir().join(format!("horizon-loot-smelting-{}", std::process::id()));
        let files = [
            (
                "items.json",
                r#"{"minecraft:raw_iron": {}, "gem:ore": {}, "gem:ingot": {}}"#,
            ),
            (
                "data/gem/tags/item/ores.json",
                r#"{"values": ["gem:ore", {"id": "gem:absent", "required": false}]}"#,
            ),
            (
                "data/gem/tags/item/none.json",
                r#"{"values": [{"id": "gem:absent", "required": false}]}"#,
            ),
        ];
        write_test_pack(&root, &files);
        let recipe = |name: &str, condition: Value| {
            let file = serde_json::json!({"type": "minecraft:smelting", "neoforge:conditions": [condition],
                "ingredient": format!("gem:from_{name}"), "result": {"id": "gem:ingot"}});
            (format!("recipe/gem:{name}"), vec![file.to_string().into()])
        };
        let files = [
            recipe(
                "present",
                serde_json::json!({"type": "neoforge:item_exists", "item": "gem:ore"}),
            ),
            recipe(
                "absent",
                serde_json::json!({"type": "neoforge:item_exists", "item": "gem:absent"}),
            ),
            recipe(
                "empty",
                serde_json::json!({"type": "neoforge:tag_empty", "tag": "gem:none"}),
            ),
            recipe(
                "filled",
                serde_json::json!({"type": "neoforge:tag_empty", "tag": "gem:ores"}),
            ),
        ];
        let conditions = crate::conditions::LoadConditions::new(["gem"]).with_diagnostics();
        let overlay = PackOverlay {
            conditions: &conditions,
            ..PackOverlay::new(&files)
        };
        let defaults = crate::item_defaults::read(&root).unwrap();
        let data = LootData::load(&root, &overlay, &defaults).unwrap();
        let smelted: Vec<_> = data.smelting.iter().map(|(from, ..)| from).collect();
        assert_eq!(
            smelted,
            [
                &serde_json::json!("gem:from_empty"),
                &serde_json::json!("gem:from_present")
            ]
        );
        assert_eq!(conditions.check_resource_errors("recipe"), Ok(()));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn component_functions_decode_json_to_ordered_nbt_patches() {
        let root =
            std::env::temp_dir().join(format!("horizon-loot-patches-{}", std::process::id()));
        let table = r#"{"pools":[{"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:stone","modifier":[
            {"type":"minecraft:set_components","components":{"test:value":7}},
            {"type":"minecraft:set_components","components":{"test:value":null}},
            {"type":"minecraft:set_components","components":{"test:value":[7]}}
        ]}]}]}"#;
        let files = [
            ("items.json", r#"{"minecraft:stone":{}}"#),
            ("data/minecraft/loot_table/patches.json", table),
        ];
        write_test_pack(&root, &files);
        let data = load_test_loot(&root);
        let filled = data.fill("minecraft:patches", 7, 27, None);
        let stack = filled.iter().flatten().next().unwrap();
        assert_eq!(
            stack.components,
            vec![
                ("test:value".into(), Some(Tag::Byte(7))),
                ("test:value".into(), None),
                ("test:value".into(), Some(Tag::List(vec![Tag::Byte(7)]))),
            ]
        );
        fs::remove_dir_all(root).unwrap();
    }

    /// `SetInstrumentFunction`: a goat horn from a loot table gets one of the options as its instrument.
    /// `SetCustomModelDataFunction`: each of the model data's four lists goes
    /// through its `ListOperation` over the component the stack already has -
    /// floats appended, flags and strings replaced, a colour inserted first -
    /// and the lists no operation names are left as the earlier function wrote
    /// them.
    #[test]
    fn set_custom_model_data_applies_each_list_operation() {
        let root = std::env::temp_dir().join(format!("horizon-loot-cmd-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let table = r#"{"pools": [{"rolls": 1, "entries": [{"type": "minecraft:item", "name": "minecraft:stick",
            "modifier": [
                {"type": "minecraft:set_components", "components": {"minecraft:custom_model_data": {"floats": [1.0], "strings": ["old"]}}},
                {"type": "minecraft:set_components", "components": {"minecraft:custom_model_data": {"floats": [3.0], "strings": ["old"]}}},
                {"type": "minecraft:set_custom_model_data",
                 "floats": {"mode": "append", "values": [{"type": "minecraft:constant", "value": 2.0}]},
                 "flags": {"mode": "replace_all", "values": [true]},
                 "strings": {"mode": "replace_all", "values": ["new"]},
                 "colors": {"mode": "insert", "offset": 0, "values": [{"type": "minecraft:constant", "value": 16711680}]}}
            ]}]}]}"#;
        let files = [
            ("items.json", r#"{"minecraft:stick": {}}"#),
            ("data/minecraft/loot_table/chests/model.json", table),
        ];
        write_test_pack(&root, &files);
        let data = load_test_loot(&root);
        let filled = data.fill("minecraft:chests/model", 3, 27, None);
        let stack = filled.iter().flatten().next().expect("a stick");
        let component: Vec<_> = stack
            .components
            .iter()
            .filter(|(k, _)| k == "minecraft:custom_model_data")
            .collect();
        assert_eq!(component.len(), 1, "{:?}", stack.components);
        let component =
            horizon_core::json_nbt::tag_to_json(component[0].1.as_ref().unwrap()).unwrap();
        assert_eq!(component["floats"], serde_json::json!([3.0, 2.0]));
        let Some(Tag::Compound(fields)) = &stack
            .components
            .iter()
            .find(|(id, _)| id == "minecraft:custom_model_data")
            .unwrap()
            .1
        else {
            panic!("model data must be a compound")
        };
        assert_eq!(
            fields.get(&"flags".into()),
            Some(&Tag::List(vec![Tag::Byte(1)]))
        );
        assert_eq!(component["strings"], serde_json::json!(["new"]));
        assert_eq!(component["colors"], serde_json::json!([16711680]));
        let mut saved = LootStack::new("minecraft:stick");
        let id = "minecraft:custom_model_data";
        let old = Tag::compound([
            ("colors", Tag::IntArray(vec![255])),
            ("flags", Tag::ByteArray(vec![1])),
            ("floats", Tag::LongArray(vec![2])),
        ]);
        saved.components.push((id.into(), Some(old)));
        let append = serde_json::json!({"type":"minecraft:set_custom_model_data",
            "colors":{"mode":"append","values":[[1,0,0],[0,1,0],[0.2,0.4,0.6],[0.5,0,1],65280]},
            "flags":{"mode":"append","values":[false]},
            "floats":{"mode":"append","values":[1.5]}});
        let after = data.run_function(&append, saved, &mut LegacyRandom::new(1));
        let content = Tag::Compound(data.compound(&after, id));
        assert_eq!(
            content.get("flags"),
            Some(&Tag::List(vec![Tag::Byte(1), Tag::Byte(0)]))
        );
        let content = horizon_core::json_nbt::tag_to_json(&content).unwrap();
        assert_eq!(content["floats"], serde_json::json!([2.0, 1.5]));
        assert_eq!(
            content["colors"],
            serde_json::json!([255, -65536, -16711936, -13408615, -8453889, 65280])
        );
        let _ = fs::remove_dir_all(&root);
    }

    /// The edges `ListOperation` names but a table rarely reaches: a section
    /// replacement of a known size, and an offset past the end, which vanilla
    /// logs and ignores instead of failing the roll.
    #[test]
    fn list_operations_replace_a_section_and_ignore_a_far_offset() {
        let int = |v: &Value| v.as_i64().unwrap() as i32;
        let section = serde_json::json!({
            "mode": "replace_section", "offset": 1, "size": 1, "values": [9],
        });
        assert_eq!(list_operation(&section, vec![1, 2, 3], int), [1, 9, 3]);
        // No size: the new values' own length.
        let section = serde_json::json!({"mode": "replace_section", "offset": 0, "values": [7, 8]});
        assert_eq!(list_operation(&section, vec![1, 2, 3], int), [7, 8, 3]);
        // Past the end: nothing changes.
        let past = serde_json::json!({"mode": "insert", "offset": 9, "values": [4]});
        assert_eq!(list_operation(&past, vec![1, 2], int), [1, 2]);
        // A mode the codec would refuse reads as a replacement.
        let unknown = serde_json::json!({"mode": "sideways", "values": [5]});
        assert_eq!(list_operation(&unknown, vec![1, 2], int), [5]);
    }

    /// `SetLoreFunction`: a loot table's lines join the `minecraft:lore`
    /// component an earlier function wrote when the mode appends, and are the
    /// whole list when it does not; the item layer reads the component back
    /// for the tooltip.
    #[test]
    fn set_lore_appends_and_replaces_the_lore_lines() {
        let root = std::env::temp_dir().join(format!("horizon-loot-lore-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let table = r#"{"pools": [{"rolls": 1, "entries": [{"type": "minecraft:item", "name": "minecraft:stick",
            "modifier": [
                {"type": "minecraft:set_components", "components": {"minecraft:lore": [{"text": "old"}]}},
                {"type": "minecraft:set_lore", "mode": "append", "lore": [{"text": "new"}]}
            ]}]}]}"#;
        let files = [
            ("items.json", r#"{"minecraft:stick": {}}"#),
            ("data/minecraft/loot_table/chests/lore.json", table),
        ];
        write_test_pack(&root, &files);
        let data = load_test_loot(&root);
        let filled = data.fill("minecraft:chests/lore", 3, 27, None);
        let stack = filled.iter().flatten().next().expect("a stick");
        let component: Vec<_> = stack
            .components
            .iter()
            .filter(|(k, _)| k == "minecraft:lore")
            .collect();
        assert_eq!(component.len(), 1, "{:?}", stack.components);
        assert_eq!(
            horizon_core::json_nbt::tag_to_json(component[0].1.as_ref().unwrap()).unwrap(),
            serde_json::json!([{"text": "old"}, {"text": "new"}])
        );
        // `replace_all`: the function's lines are the whole list.
        fs::write(
            root.join("data/minecraft/loot_table/chests/lore.json"),
            table.replace(r#""mode": "append""#, r#""mode": "replace_all""#),
        )
        .unwrap();
        let data = load_test_loot(&root);
        let filled = data.fill("minecraft:chests/lore", 3, 27, None);
        let stack = filled.iter().flatten().next().expect("a stick");
        let component: Vec<_> = stack
            .components
            .iter()
            .filter(|(k, _)| k == "minecraft:lore")
            .collect();
        assert_eq!(
            horizon_core::json_nbt::tag_to_json(component[0].1.as_ref().unwrap()).unwrap(),
            serde_json::json!([{"text": "new"}])
        );
        let _ = fs::remove_dir_all(&root);
    }

    /// `SetBannerPatternFunction`: a banner from a loot table gets the layers
    /// the table names - over the ones an earlier function wrote when the
    /// function appends, and alone when it does not.
    #[test]
    fn set_banner_pattern_writes_the_layers() {
        let root = std::env::temp_dir().join(format!("horizon-loot-banner-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let table = r#"{"pools": [{"rolls": 1, "entries": [{"type": "minecraft:item", "name": "minecraft:white_banner",
            "modifier": [
                {"type": "minecraft:set_components", "components": {"minecraft:banner_patterns": [{"pattern": "minecraft:stripe_bottom", "color": "red"}]}},
                {"type": "minecraft:set_banner_pattern", "append": true,
                 "patterns": [{"pattern": "minecraft:border", "color": "blue"}]}
            ]}]}]}"#;
        let files = [
            ("items.json", r#"{"minecraft:white_banner": {}}"#),
            ("data/minecraft/loot_table/chests/banner.json", table),
        ];
        write_test_pack(&root, &files);
        let data = load_test_loot(&root);
        let filled = data.fill("minecraft:chests/banner", 5, 27, None);
        let banner = filled.iter().flatten().next().expect("a banner");
        let component: Vec<_> = banner
            .components
            .iter()
            .filter(|(k, _)| k == "minecraft:banner_patterns")
            .collect();
        assert_eq!(component.len(), 1, "{:?}", banner.components);
        assert_eq!(
            horizon_core::json_nbt::tag_to_json(component[0].1.as_ref().unwrap()).unwrap(),
            serde_json::json!([
                {"pattern": "minecraft:stripe_bottom", "color": "red"},
                {"pattern": "minecraft:border", "color": "blue"},
            ])
        );
        // Without `append` the function's layers are the whole list.
        let table = table.replace(r#""append": true,"#, r#""append": false,"#);
        fs::write(
            root.join("data/minecraft/loot_table/chests/banner.json"),
            table,
        )
        .unwrap();
        let data = load_test_loot(&root);
        let filled = data.fill("minecraft:chests/banner", 5, 27, None);
        let banner = filled.iter().flatten().next().expect("a banner");
        let component: Vec<_> = banner
            .components
            .iter()
            .filter(|(k, _)| k == "minecraft:banner_patterns")
            .collect();
        assert_eq!(
            horizon_core::json_nbt::tag_to_json(component[0].1.as_ref().unwrap()).unwrap(),
            serde_json::json!([{"pattern": "minecraft:border", "color": "blue"}])
        );
        let _ = fs::remove_dir_all(&root);
    }

    /// `SetBookCoverFunction`: a written book from a loot table carries the
    /// title (raw text) and author the table names, over a component that is
    /// already there, keeping its pages.
    #[test]
    fn set_book_cover_titles_the_written_book() {
        let root = std::env::temp_dir().join(format!("horizon-loot-book-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let table = r#"{"pools": [{"rolls": 1, "entries": [{"type": "minecraft:item", "name": "minecraft:written_book",
            "modifier": [
                {"type": "minecraft:set_components", "components": {"minecraft:written_book_content": {"title": {"raw": "Old"}, "author": "Nobody", "pages": [{"raw": "page one"}]}}},
                {"type": "minecraft:set_book_cover", "title": {"raw": "A Guide"}, "author": "Cartographer", "generation": 2}
            ]}]}]}"#;
        let files = [
            ("items.json", r#"{"minecraft:written_book": {}}"#),
            ("data/minecraft/loot_table/chests/book.json", table),
        ];
        write_test_pack(&root, &files);
        let data = load_test_loot(&root);
        let filled = data.fill("minecraft:chests/book", 7, 27, None);
        let book = filled.iter().flatten().next().expect("a book");
        let content: Vec<_> = book
            .components
            .iter()
            .filter(|(k, _)| k == "minecraft:written_book_content")
            .collect();
        assert_eq!(content.len(), 1, "{:?}", book.components);
        let content = horizon_core::json_nbt::tag_to_json(content[0].1.as_ref().unwrap()).unwrap();
        assert_eq!(content["title"]["raw"], "A Guide");
        assert_eq!(content["author"], "Cartographer");
        assert_eq!(content["generation"], 2);
        // The pages an earlier function wrote are still the book's.
        assert_eq!(content["pages"][0]["raw"], "page one");
        let _ = fs::remove_dir_all(&root);
    }

    /// `SetBookCoverFunction` starts from `WrittenBookContent.EMPTY` when the
    /// stack has no content: blank title and author, and resolved. Content that
    /// is there and unresolved stays so.
    #[test]
    fn set_book_cover_starts_from_resolved_empty_content() {
        let root = std::env::temp_dir().join(format!("horizon-loot-cover-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let table = r#"{"pools": [
            {"rolls": 1, "entries": [{"type": "minecraft:item", "name": "minecraft:written_book",
                "modifier": [{"type": "minecraft:set_book_cover", "author": "Ada"}]}]},
            {"rolls": 1, "entries": [{"type": "minecraft:item", "name": "minecraft:paper",
                "modifier": [
                    {"type": "minecraft:set_written_book_pages", "mode": "append", "pages": [{"raw": "page one"}]},
                    {"type": "minecraft:set_book_cover", "title": {"raw": "Notes"}}
                ]}]}
        ]}"#;
        let files = [
            (
                "items.json",
                r#"{"minecraft:written_book": {}, "minecraft:paper": {}}"#,
            ),
            ("data/minecraft/loot_table/chests/cover.json", table),
        ];
        write_test_pack(&root, &files);
        let data = load_test_loot(&root);
        let filled = data.fill("minecraft:chests/cover", 7, 27, None);
        let content = |item: &str| {
            let stack = filled.iter().flatten().find(|s| s.item() == item);
            let tag = stack
                .expect("the item")
                .components
                .iter()
                .find(|(k, _)| k == "minecraft:written_book_content")
                .and_then(|(_, v)| v.clone())
                .expect("written book content");
            horizon_core::json_nbt::tag_to_json(&tag).unwrap()
        };
        let fresh = content("minecraft:written_book");
        assert_eq!(fresh["resolved"], 1, "{fresh}");
        assert_eq!(fresh["title"]["raw"], "", "{fresh}");
        assert_eq!(fresh["author"], "Ada", "{fresh}");
        let paged = content("minecraft:paper");
        assert!(paged.get("resolved").is_none(), "{paged}");
        assert_eq!(paged["title"]["raw"], "Notes", "{paged}");
        let _ = fs::remove_dir_all(&root);
    }

    /// `SetWrittenBookPagesFunction`: the function's pages go through its
    /// `ListOperation` over the written book content an earlier function
    /// wrote, keeping the title and author; the item layer reads the content
    /// into the book's fields.
    #[test]
    fn set_written_book_pages_applies_the_page_operation() {
        let root = std::env::temp_dir().join(format!("horizon-loot-pages-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let table = r#"{"pools": [{"rolls": 1, "entries": [{"type": "minecraft:item", "name": "minecraft:written_book",
            "modifier": [
                {"type": "minecraft:set_components", "components": {"minecraft:written_book_content": {"title": {"raw": "A Guide"}, "author": "Cartographer", "pages": [{"raw": "page one"}]}}},
                {"type": "minecraft:set_written_book_pages", "mode": "append", "pages": [{"raw": "page two"}]}
            ]}]}]}"#;
        let files = [
            ("items.json", r#"{"minecraft:written_book": {}}"#),
            ("data/minecraft/loot_table/chests/pages.json", table),
        ];
        write_test_pack(&root, &files);
        let data = load_test_loot(&root);
        let filled = data.fill("minecraft:chests/pages", 11, 27, None);
        let book = filled.iter().flatten().next().expect("a book");
        let content: Vec<_> = book
            .components
            .iter()
            .filter(|(k, _)| k == "minecraft:written_book_content")
            .collect();
        assert_eq!(content.len(), 1, "{:?}", book.components);
        assert_eq!(
            horizon_core::json_nbt::tag_to_json(content[0].1.as_ref().unwrap()).unwrap(),
            serde_json::json!({
                "title": {"raw": "A Guide"},
                "author": "Cartographer",
                "pages": [{"raw": "page one"}, {"raw": "page two"}],
            })
        );
        // `replace_all`: the function's pages are the whole list.
        fs::write(
            root.join("data/minecraft/loot_table/chests/pages.json"),
            table.replace(r#""mode": "append""#, r#""mode": "replace_all""#),
        )
        .unwrap();
        let data = load_test_loot(&root);
        let filled = data.fill("minecraft:chests/pages", 11, 27, None);
        let book = filled.iter().flatten().next().expect("a book");
        let content: Vec<_> = book
            .components
            .iter()
            .filter(|(k, _)| k == "minecraft:written_book_content")
            .collect();
        assert_eq!(
            horizon_core::json_nbt::tag_to_json(content[0].1.as_ref().unwrap()).unwrap(),
            serde_json::json!({
                "title": {"raw": "A Guide"},
                "author": "Cartographer",
                "pages": [{"raw": "page two"}],
            })
        );
        let _ = fs::remove_dir_all(&root);
    }

    /// `SetWritableBookPagesFunction`: the function's pages go through its
    /// `ListOperation` over the writable book content an earlier function
    /// wrote, keeping it when the mode appends and replacing it otherwise;
    /// an insert past the end leaves the pages as they were. The item layer
    /// reads the content into the book's editable pages.
    #[test]
    fn set_writable_book_pages_applies_the_page_operation() {
        let root = std::env::temp_dir().join(format!(
            "horizon-loot-writable-pages-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("data/minecraft/loot_table/chests")).unwrap();
        fs::write(
            root.join("items.json"),
            r#"{"minecraft:writable_book": {}}"#,
        )
        .unwrap();
        let pages = |function: &str| {
            let table = format!(
                r#"{{"pools": [{{"rolls": 1, "entries": [{{"type": "minecraft:item", "name": "minecraft:writable_book",
                    "modifier": [
                        {{"type": "minecraft:set_components", "components": {{"minecraft:writable_book_content": {{"pages": [{{"raw": "page one"}}]}}}}}},
                        {function}
                    ]}}]}}]}}"#
            );
            fs::write(
                root.join("data/minecraft/loot_table/chests/writable.json"),
                table,
            )
            .unwrap();
            let data = load_test_loot(&root);
            let filled = data.fill("minecraft:chests/writable", 5, 27, None);
            let book = filled.iter().flatten().next().expect("a book");
            let content: Vec<_> = book
                .components
                .iter()
                .filter(|(k, _)| k == "minecraft:writable_book_content")
                .collect();
            assert_eq!(content.len(), 1, "{:?}", book.components);
            match &content[0].1 {
                Some(horizon_core::nbt::Tag::Compound(map)) => map
                    .get(&"pages".into())
                    .map_or(serde_json::Value::Null, crate::worldgen::tag_json),
                _ => serde_json::Value::Null,
            }
        };
        assert_eq!(
            pages(
                r#"{"type": "minecraft:set_writable_book_pages", "mode": "append", "pages": [{"raw": "page two"}]}"#
            ),
            serde_json::json!([{"raw": "page one"}, {"raw": "page two"}])
        );
        assert_eq!(
            pages(
                r#"{"type": "minecraft:set_writable_book_pages", "mode": "replace_all", "pages": [{"raw": "page three"}]}"#
            ),
            serde_json::json!([{"raw": "page three"}])
        );
        // An insert past the end is logged and ignored in vanilla, so the
        // earlier content is still the book's content.
        assert_eq!(
            pages(
                r#"{"type": "minecraft:set_writable_book_pages", "mode": "insert", "offset": 9, "pages": [{"raw": "page four"}]}"#
            ),
            serde_json::json!([{"raw": "page one"}])
        );
        let _ = fs::remove_dir_all(&root);
    }

    /// `SetInstrumentFunction`: a goat horn from a loot table gets one of the options as its instrument.
    #[test]
    fn set_instrument_picks_one_of_its_options() {
        let root = std::env::temp_dir().join(format!("horizon-loot-horn-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let table = r##"{"pools": [{"rolls": 1, "entries": [{"type": "minecraft:item", "name": "minecraft:goat_horn",
            "modifier": [{"type": "minecraft:set_instrument", "options": ["minecraft:ponder_goat_horn", "minecraft:sing_goat_horn"]}]}]}]}"##;
        let files = [
            ("items.json", r#"{"minecraft:goat_horn": {}}"#),
            ("data/minecraft/loot_table/chests/horn.json", table),
        ];
        write_test_pack(&root, &files);
        let data = load_test_loot(&root);
        let mut seen = std::collections::BTreeSet::new();
        for seed in (0..40).map(|n| n * 7_919) {
            let filled = data.fill("minecraft:chests/horn", seed, 27, None);
            let horn = filled.iter().flatten().next().expect("a horn");
            let instrument: Vec<_> = horn
                .components
                .iter()
                .filter(|(k, _)| k == "minecraft:instrument")
                .collect();
            assert_eq!(instrument.len(), 1, "{:?}", horn.components);
            seen.insert(match &instrument[0].1 {
                Some(Tag::String(id)) => id.to_string_lossy(),
                _ => panic!("instrument"),
            });
        }
        assert_eq!(
            seen.into_iter().collect::<Vec<_>>(),
            ["minecraft:ponder_goat_horn", "minecraft:sing_goat_horn"]
        );
        let _ = fs::remove_dir_all(&root);
    }

    // `content_id`'s tag key shape (`tags/<ns>:<registry>/<path>`) through
    // `tag_kind`: the id loses the registry segment, keeps the namespace.
    #[test]
    fn tag_kind_yields_tag_loader_ids_for_content_id_keys() {
        let overlay = PackOverlay {
            conditions: &crate::conditions::LoadConditions::vanilla(),
            files: &[
                (
                    "tags/minecraft:item/food".to_owned(),
                    vec![br#"{"values": ["minecraft:bread"]}"#.to_vec()],
                ),
                (
                    "tags/minecraft:enchantment/trades/desert_common".to_owned(),
                    vec![br#"{"values": ["minecraft:infinity"]}"#.to_vec()],
                ),
            ],
            hidden: &[],
        };
        let item: Vec<_> = overlay.tag_kind("item").map(|(id, _)| id).collect();
        assert_eq!(item, ["minecraft:food"]);
        let enchantment: Vec<_> = overlay.tag_kind("enchantment").map(|(id, _)| id).collect();
        assert_eq!(enchantment, ["minecraft:trades/desert_common"]);
        // Another registry's files stay out.
        assert_eq!(overlay.tag_kind("instrument").count(), 0);
    }

    /// A pack's tag file joins the game's own in `TagLoader` order, and its
    /// `replace` drops what the lower sources put in.
    #[test]
    fn pack_tags_join_and_replace_the_game_own() {
        let root = std::env::temp_dir().join(format!("horizon-loot-tag-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("data/minecraft/tags/item")).unwrap();
        fs::write(
            root.join("items.json"),
            r#"{"minecraft:bread":{},"minecraft:cookie":{},"minecraft:kelp":{},"minecraft:apple":{}}"#,
        )
        .unwrap();
        fs::write(
            root.join("data/minecraft/tags/item/food.json"),
            r#"{"values": ["minecraft:bread", "minecraft:cookie"]}"#,
        )
        .unwrap();
        let overlay = PackOverlay {
            conditions: &crate::conditions::LoadConditions::vanilla(),
            files: &[(
                "tags/minecraft:item/food".to_owned(),
                vec![
                    br#"{"values": ["minecraft:kelp"]}"#.to_vec(),
                    br#"{"replace": true, "values": ["minecraft:apple"]}"#.to_vec(),
                ],
            )],
            hidden: &[],
        };
        let defaults = crate::item_defaults::read(&root).unwrap();
        let data = LootData::load(&root, &overlay, &defaults).unwrap();
        assert!(data.in_tag("item", "minecraft:food", "minecraft:apple"));
        assert!(!data.in_tag("item", "minecraft:food", "minecraft:bread"));
        assert!(!data.in_tag("item", "minecraft:food", "minecraft:kelp"));
        let _ = fs::remove_dir_all(&root);
    }
    /// `ToggleTooltips`: a loot table's toggles show the components an earlier
    /// display hid and hide the ones it shows; the item layer reads the
    /// `minecraft:tooltip_display` component back for its tooltip.
    #[test]
    fn toggle_tooltips_rewrites_the_hidden_components() {
        let root =
            std::env::temp_dir().join(format!("horizon-loot-tooltip-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let table = r#"{"pools": [{"rolls": 1, "entries": [{"type": "minecraft:item", "name": "minecraft:stick",
            "modifier": [
                {"type": "minecraft:set_components", "components": {"minecraft:tooltip_display": {"hidden_components": ["minecraft:enchantments"]}}},
                {"type": "minecraft:toggle_tooltips", "toggles": {"minecraft:enchantments": true, "minecraft:lore": false}}
            ]}]}]}"#;
        let files = [
            ("items.json", r#"{"minecraft:stick": {}}"#),
            ("data/minecraft/loot_table/chests/tooltip.json", table),
        ];
        write_test_pack(&root, &files);
        let data = load_test_loot(&root);
        let filled = data.fill("minecraft:chests/tooltip", 13, 27, None);
        let stack = filled.iter().flatten().next().expect("a stick");
        let display: Vec<_> = stack
            .components
            .iter()
            .filter(|(k, _)| k == "minecraft:tooltip_display")
            .collect();
        assert_eq!(display.len(), 1, "{:?}", stack.components);
        assert_eq!(
            horizon_core::json_nbt::tag_to_json(display[0].1.as_ref().unwrap()).unwrap(),
            serde_json::json!({"hidden_components": ["minecraft:lore"]})
        );
        let _ = fs::remove_dir_all(&root);
    }

    /// `SetCustomDataFunction`: a loot table's compound merges into the
    /// `minecraft:custom_data` component an earlier function wrote, a nested
    /// compound key by key and a plain value replaced, the tag given as an
    /// object or as SNBT text; the item layer reads the component from `other`.
    #[test]
    fn set_custom_data_merges_into_the_component() {
        let root = std::env::temp_dir().join(format!("horizon-loot-data-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let table = r#"{"pools": [{"rolls": 1, "entries": [{"type": "minecraft:item", "name": "minecraft:stick",
            "modifier": [
                {"type": "minecraft:set_components", "components": {"minecraft:custom_data": {"a": {"b": 1}, "c": 1}}},
                {"type": "minecraft:set_custom_data", "tag": {"a": {"d": 2}, "c": 2}},
                {"type": "minecraft:set_custom_data", "tag": "{a:{e:3b},f:\"x\"}"}
            ]}]}]}"#;
        let files = [
            ("items.json", r#"{"minecraft:stick": {}}"#),
            ("data/minecraft/loot_table/chests/data.json", table),
        ];
        write_test_pack(&root, &files);
        let data = load_test_loot(&root);
        let filled = data.fill("minecraft:chests/data", 17, 27, None);
        let stack = filled.iter().flatten().next().expect("a stick");
        let component: Vec<_> = stack
            .components
            .iter()
            .filter(|(k, _)| k == "minecraft:custom_data")
            .collect();
        assert_eq!(component.len(), 1, "{:?}", stack.components);
        assert_eq!(
            horizon_core::json_nbt::tag_to_json(component[0].1.as_ref().unwrap()).unwrap(),
            serde_json::json!({"a": {"b": 1, "d": 2, "e": 3}, "c": 2, "f": "x"})
        );
        let _ = fs::remove_dir_all(&root);
    }
}

#[cfg(test)]
mod native_kinds_tests {
    use super::*;
    use horizon_core::nbt::Tag;

    #[test]
    fn weight_totals_pool_and_enchantments() {
        for weights in [
            [0, 0, 0],
            [1, 2, 3],
            [7, 0, 11],
            // Exactly i32::MAX, with weights representable by loot's f32 calculation.
            [1_073_741_760, 1_073_741_760, 127],
            // Pool: effective weights saturate at i32::MAX and the MutableInt
            // total wraps to 2_147_483_645 (still positive: one bound draw,
            // always the first entry). Enchantments: `WeightedRandom`
            // rejects a long total over i32::MAX before drawing.
            [i32::MAX; 3],
        ] {
            let entries: Vec<_> = weights.iter().enumerate().map(|(i,w)| serde_json::json!({"type":"minecraft:item", "name":format!("minecraft:item{i}"), "weight":w})).collect();
            let mut data = table(
                "weight_totals",
                &serde_json::json!({"pools":[{"rolls":1,"entries":entries}]}).to_string(),
            );
            data.enchantments = weights
                .iter()
                .enumerate()
                .map(|(i, &weight)| Enchantment {
                    name: format!("test:{i}"),
                    supported: Value::Null,
                    primary: None,
                    exclusive: Value::Null,
                    max_level: 1,
                    weight,
                    min_cost: (0, 0),
                    max_cost: (100, 0),
                    slots: vec![],
                    effects: Value::Null,
                })
                .collect();
            // Pool oracle (`LootPool.addRandomItem` at luck 0, quality 0):
            // keep effective-positive entries, wrap the total in an i32,
            // no draw for a zero total or a single survivor, else one
            // `nextInt(total)` and subtract in order. (A negative wrapped
            // total is the throwing case, pinned separately below.)
            let valid: Vec<(usize, i32)> = weights
                .iter()
                .enumerate()
                .map(|(i, &w)| (i, (w as f32).floor().max(0.0) as i32))
                .filter(|&(_, w)| w > 0)
                .collect();
            let wrapped_total = valid
                .iter()
                .fold(0i32, |total, &(_, w)| total.wrapping_add(w));
            // Enchantment oracle (`WeightedRandom.getRandomItem`): a long
            // total over i32::MAX throws before drawing; zero is empty.
            let total: i64 = weights.iter().map(|&w| i64::from(w)).sum();
            for seed in 0..64 {
                let mut expected = LegacyRandom::new(seed);
                let ench_expected = if total < 0 || total > i64::from(i32::MAX) {
                    Err(InvalidBound)
                } else if total == 0 {
                    Ok(None)
                } else {
                    let mut at = i64::from(expected.next_int_bound(total as i32).unwrap());
                    Ok(weights.iter().position(|&w| {
                        at -= i64::from(w);
                        at < 0
                    }))
                };
                let mut random = LegacyRandom::new(seed);
                assert_eq!(
                    weighted_enchantment(&data, &mut random, &[(0, 1), (1, 1), (2, 1)])
                        .map(|pick| pick.map(|e| e.0)),
                    ench_expected,
                    "enchantments {weights:?} seed {seed}"
                );
                assert_eq!(
                    random.next_long(),
                    expected.next_long(),
                    "enchantments {weights:?} seed {seed}"
                );
                let mut expected = LegacyRandom::new(seed);
                let pool_expected = if wrapped_total == 0 || valid.is_empty() {
                    None
                } else if valid.len() == 1 {
                    Some(valid[0].0)
                } else {
                    let mut at = expected.next_int_bound(wrapped_total).unwrap();
                    valid
                        .iter()
                        .find(|&&(_, w)| {
                            at -= w;
                            at < 0
                        })
                        .map(|&(i, _)| i)
                };
                let mut random = LegacyRandom::new(seed);
                let drops = data.roll("minecraft:test", &mut random, 0.0, None, None);
                assert_eq!(
                    drops.first().map(|s| s.item.clone()),
                    pool_expected.map(|i| format!("minecraft:item{i}")),
                    "pool {weights:?} seed {seed}"
                );
                assert_eq!(
                    random.next_long(),
                    expected.next_long(),
                    "pool {weights:?} seed {seed}"
                );
            }
            assert_eq!(
                weighted_enchantment(&data, &mut LegacyRandom::new(1), &[]),
                Ok(None)
            );
        }
    }

    /// `LootPool.addRandomItems`: `rolls.getInt` draws before
    /// `bonusRolls.getFloat`. Seed 1 (re-derived from the `LegacyRandom`
    /// stream): rolls-first draws bound(3)=0 then float~0.100, totalling
    /// 1 + floor(0.201 * 1) = 1 roll; bonus-first would total 3.
    #[test]
    fn pool_draws_rolls_before_bonus_rolls() {
        let data = table(
            "rolls_before_bonus",
            r#"{"pools":[{"rolls":{"type":"minecraft:uniform","min":1,"max":3},"bonus_rolls":{"type":"minecraft:uniform","min":0.0,"max":2.0},"entries":[{"type":"minecraft:item","name":"minecraft:stone"}]}]}"#,
        );
        let mut saw_order_difference = false;
        for seed in 0..20_i64 {
            let mut expected = LegacyRandom::new(seed);
            let rolls = 1 + expected.next_int_bound(3).unwrap();
            let bonus = expected.next_float() * 2.0;
            let want = rolls + (bonus * 1.0).floor() as i32;
            let mut reversed = LegacyRandom::new(seed);
            let rev_bonus = reversed.next_float() * 2.0;
            let rev_rolls = 1 + reversed.next_int_bound(3).unwrap();
            if want != rev_rolls + (rev_bonus * 1.0).floor() as i32 {
                saw_order_difference = true;
            }
            let mut random = LegacyRandom::new(seed);
            let drops = data.roll("minecraft:test", &mut random, 1.0, None, None);
            assert_eq!(drops.len(), want.max(0) as usize, "seed {seed}");
            assert_eq!(random.next_long(), expected.next_long(), "seed {seed}");
        }
        assert!(saw_order_difference, "seeds must distinguish the orders");
        let mut random = LegacyRandom::new(1);
        assert_eq!(
            data.roll("minecraft:test", &mut random, 1.0, None, None)
                .len(),
            1
        );
    }

    /// The pool consumer keeps entries by effective weight
    /// (`floor(weight + quality * luck)` clamped at 0), not raw weight:
    /// a lucked-to-zero entry must not defeat the single-survivor
    /// no-draw shortcut, and a raw-zero entry lucked positive must drop.
    #[test]
    fn pool_filters_by_effective_weight() {
        // (weight, quality) entries; names a, b, c.
        let names = ["minecraft:a", "minecraft:b", "minecraft:c"];
        // Distinct roots per table: `shared_tables` keys its cache on the
        // root's file sizes and mtimes, which same-length rewrites share.
        let mk = |label: &str, entries: &[(i32, i32)], rolls: i32| {
            let entries: Vec<_> = entries
                .iter()
                .enumerate()
                .map(|(i, &(weight, quality))| {
                    serde_json::json!({"type": "minecraft:item", "name": names[i], "weight": weight, "quality": quality})
                })
                .collect();
            table(
                label,
                &serde_json::json!({"pools": [{"rolls": rolls, "entries": entries}]}).to_string(),
            )
        };
        let items = |drops: &[LootStack]| drops.iter().map(|s| s.item.clone()).collect::<Vec<_>>();
        // A(1,-1) is lucked to 0 at luck 1: B is the sole survivor, so
        // every roll is B with no weight draw at all.
        let data = mk("effective_weight_survivor", &[(1, -1), (1, 0)], 3);
        for seed in 0..8 {
            let mut random = LegacyRandom::new(seed);
            let drops = data.roll("minecraft:test", &mut random, 1.0, None, None);
            assert_eq!(items(&drops), ["minecraft:b", "minecraft:b", "minecraft:b"]);
            assert_eq!(
                random.next_long(),
                LegacyRandom::new(seed).next_long(),
                "seed {seed}: the sole survivor draws nothing"
            );
        }
        // Sole A(0,2) at luck 1 has effective weight 2: it drops, no draw.
        let data = mk("effective_weight_sole_positive", &[(0, 2)], 1);
        let mut random = LegacyRandom::new(5);
        assert_eq!(
            items(&data.roll("minecraft:test", &mut random, 1.0, None, None)),
            ["minecraft:a"]
        );
        assert_eq!(random.next_long(), LegacyRandom::new(5).next_long());
        // Sole A(0,0) has effective weight 0: nothing drops, no draw.
        let data = mk("effective_weight_sole_zero", &[(0, 0)], 1);
        let mut random = LegacyRandom::new(5);
        assert!(
            data.roll("minecraft:test", &mut random, 1.0, None, None)
                .is_empty()
        );
        assert_eq!(random.next_long(), LegacyRandom::new(5).next_long());
        // A(0,2)=2 against B(1,0)=1 at luck 1: one bound(3) draw per roll,
        // A below 2, B otherwise.
        let data = mk("effective_weight_pick", &[(0, 2), (1, 0)], 1);
        for seed in 0..32 {
            let mut expected = LegacyRandom::new(seed);
            let want = if expected.next_int_bound(3).unwrap() < 2 {
                "minecraft:a"
            } else {
                "minecraft:b"
            };
            let mut random = LegacyRandom::new(seed);
            assert_eq!(
                items(&data.roll("minecraft:test", &mut random, 1.0, None, None)),
                [want],
                "seed {seed}"
            );
            assert_eq!(random.next_long(), expected.next_long(), "seed {seed}");
        }
    }

    /// Two i32::MAX entries wrap the pool total to -2: vanilla's
    /// `nextInt(-2)` throws before drawing and the exception propagates
    /// out of the roll. Horizon returns the stacks emitted before the
    /// throw, draws nothing for the throwing pick, and rolls no later
    /// pool (see `Context::thrown`).
    #[test]
    fn negative_wrapped_total_aborts_roll_without_draw() {
        let entry = |name: &str| serde_json::json!({"type": "minecraft:item", "name": name});
        let big = |name: &str| serde_json::json!({"type": "minecraft:item", "name": name, "weight": i32::MAX});
        let data = table(
            "negative_total",
            &serde_json::json!({"pools": [
                {"rolls": 1, "entries": [entry("minecraft:stone")]},
                {"rolls": 1, "entries": [big("minecraft:a"), big("minecraft:b")]},
                {"rolls": 1, "entries": [entry("minecraft:diamond")]},
            ]})
            .to_string(),
        );
        let mut random = LegacyRandom::new(3);
        let drops = data.roll("minecraft:test", &mut random, 0.0, None, None);
        assert_eq!(
            drops.iter().map(|s| s.item.clone()).collect::<Vec<_>>(),
            ["minecraft:stone"]
        );
        // Every rolls provider here is constant and no pick drew: the
        // stream is exactly where the throw left it, at the seed.
        assert_eq!(random.next_long(), LegacyRandom::new(3).next_long());
    }

    /// Once a modifier throws (here `enchant_with_levels` over
    /// i32::MAX-weight enchantments), the rest of the modifier chain --
    /// the rest of the sequence, the next pool-modifier function, and
    /// the table modifier -- draws nothing, and the stack is not
    /// emitted. The stream ends where the throw left it: two bound(3)
    /// cost draws and two span floats from `select_enchantments`.
    #[test]
    fn thrown_modifier_stops_the_chain_without_drawing() {
        let drawing = serde_json::json!({
            "type": "minecraft:set_count",
            "count": {"type": "minecraft:uniform", "min": 1, "max": 100}
        });
        let mut data = table(
            "thrown_modifier_chain",
            &serde_json::json!({"pools": [{
                "rolls": 1,
                "entries": [{"type": "minecraft:item", "name": "minecraft:stone"}],
                "modifier": [
                    {"type": "minecraft:sequence", "functions": [
                        {"type": "minecraft:enchant_with_levels", "levels": 30},
                        drawing.clone(),
                    ]},
                    drawing.clone(),
                ],
            }], "modifier": [drawing]})
            .to_string(),
        );
        data.enchantments = (0..3)
            .map(|i| Enchantment {
                name: format!("test:{i}"),
                supported: serde_json::json!(["minecraft:stone"]),
                primary: None,
                exclusive: Value::Null,
                max_level: 1,
                weight: i32::MAX,
                min_cost: (0, 0),
                max_cost: (100, 0),
                slots: vec![],
                effects: Value::Null,
            })
            .collect();
        data.items.insert(
            "minecraft:stone".into(),
            ItemFacts {
                max_stack: 64,
                max_damage: 0,
                has_max_damage: false,
                has_damage: false,
                has_unbreakable: false,
                enchantable: Some(8),
            },
        );
        for seed in 0..8 {
            let mut expected = LegacyRandom::new(seed);
            expected.next_int_bound(3).unwrap();
            expected.next_int_bound(3).unwrap();
            expected.next_float();
            expected.next_float();
            let mut random = LegacyRandom::new(seed);
            let drops = data.roll("minecraft:test", &mut random, 0.0, None, None);
            assert!(
                drops.is_empty(),
                "seed {seed}: the throwing stack is not emitted"
            );
            assert_eq!(random.next_long(), expected.next_long(), "seed {seed}");
        }
    }

    /// A throw inside one `set_contents` entry stops the entries loop:
    /// the following entry's `random_chance` condition draws nothing, so
    /// the stream ends where the throw left it.
    #[test]
    fn thrown_set_contents_entry_stops_later_entries() {
        let mut data = table(
            "thrown_set_contents",
            &serde_json::json!({"pools": [{
                "rolls": 1,
                "entries": [{"type": "minecraft:item", "name": "minecraft:stone"}],
                "modifier": [{
                    "type": "minecraft:set_contents",
                    "component": "minecraft:container",
                    "entries": [
                        {"type": "minecraft:item", "name": "minecraft:stone",
                         "modifier": [{"type": "minecraft:enchant_with_levels", "levels": 30}]},
                        {"type": "minecraft:item", "name": "minecraft:stone",
                         "condition": {"condition": "minecraft:random_chance", "chance": 0.5}},
                    ],
                }],
            }]})
            .to_string(),
        );
        data.enchantments = (0..3)
            .map(|i| Enchantment {
                name: format!("test:{i}"),
                supported: serde_json::json!(["minecraft:stone"]),
                primary: None,
                exclusive: Value::Null,
                max_level: 1,
                weight: i32::MAX,
                min_cost: (0, 0),
                max_cost: (100, 0),
                slots: vec![],
                effects: Value::Null,
            })
            .collect();
        data.items.insert(
            "minecraft:stone".into(),
            ItemFacts {
                max_stack: 64,
                max_damage: 0,
                has_max_damage: false,
                has_damage: false,
                has_unbreakable: false,
                enchantable: Some(8),
            },
        );
        for seed in 0..8 {
            let mut expected = LegacyRandom::new(seed);
            expected.next_int_bound(3).unwrap();
            expected.next_int_bound(3).unwrap();
            expected.next_float();
            expected.next_float();
            let mut random = LegacyRandom::new(seed);
            data.roll("minecraft:test", &mut random, 0.0, None, None);
            assert_eq!(random.next_long(), expected.next_long(), "seed {seed}");
        }
    }

    fn table(name: &str, json: &str) -> LootData {
        let root = std::env::temp_dir().join(format!("loot-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let dir = root.join("data/minecraft/loot_table");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("test.json"), json).unwrap();
        std::fs::write(root.join("items.json"), "{}").unwrap();
        let data = load_test_loot(&root);
        let _ = std::fs::remove_dir_all(&root);
        data
    }

    #[test]
    fn fishing_roll_can_advance_a_persistent_xoroshiro_sequence() {
        let data = table(
            "fishing_sequence",
            r#"{"pools":[{"rolls":{"type":"minecraft:uniform","min":1,"max":5},"entries":[{"type":"minecraft:item","name":"minecraft:cod"}]}]}"#,
        );
        let mut sequence = horizon_core::random::XoroshiroRandom::from_state(123, 456);
        let mut expected = sequence.clone();
        for _ in 0..2 {
            let count = 1 + expected.next_int_bound(5).unwrap();
            assert_eq!(
                data.roll("minecraft:test", &mut sequence, 0.0, None, Some(true))
                    .len(),
                count as usize
            );
        }
        assert_eq!(sequence.next_long(), expected.next_long());
    }

    #[test]
    fn fishing_roll_splits_oversized_stacks() {
        let data = table(
            "fishing_split",
            r#"{"pools":[{"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:cod","modifier":[{"type":"minecraft:set_count","count":130}]}]}]}"#,
        );
        let mut random = LegacyRandom::new(1);
        let counts: Vec<_> = data
            .roll("minecraft:test", &mut random, 0.0, None, Some(true))
            .iter()
            .map(|stack| stack.count)
            .collect();
        assert_eq!(counts, [64, 64, 2]);
    }

    /// A count picked by a condition, by the first case that holds, or by
    /// weight.
    #[test]
    fn a_count_reads_a_choosing_provider() {
        let chance = |n: i32| format!(r#"{{"type":"minecraft:random_chance","chance":{n}}}"#);
        let (never, always) = (chance(0), chance(1));
        for (provider, expected) in [
            (
                format!(
                    r#"{{"type":"minecraft:conditional","condition":{always},"on_true":5,"on_false":2}}"#
                ),
                5,
            ),
            (
                format!(
                    r#"{{"type":"minecraft:conditional","condition":{never},"on_true":5,"on_false":2}}"#
                ),
                2,
            ),
            (
                format!(
                    r#"{{"type":"minecraft:number_dispatcher","default":9,"cases":[
                    {{"condition":{never},"value":3}},{{"condition":{always},"value":4}}]}}"#
                ),
                4,
            ),
            (
                format!(
                    r#"{{"type":"minecraft:number_dispatcher","default":9,"cases":[
                    {{"condition":{never},"value":3}}]}}"#
                ),
                9,
            ),
            (
                r#"{"type":"minecraft:weighted_list","distribution":[
                    {"data":3,"weight":0},{"data":7,"weight":2}]}"#
                    .to_owned(),
                7,
            ),
            // A decimal weight is cut to an int, so 0.5 is never picked.
            (
                r#"{"type":"minecraft:weighted_list","distribution":[
                    {"data":3,"weight":0.5},{"data":7,"weight":1}]}"#
                    .to_owned(),
                7,
            ),
        ] {
            let data = table(
                "choice_numbers",
                &format!(
                    r#"{{"pools":[{{"rolls":1,"entries":[{{"type":"minecraft:item","name":"minecraft:stick",
                        "modifier":{{"type":"minecraft:set_count","count":{provider}}}}}]}}]}}"#
                ),
            );
            let mut random = LegacyRandom::new(1);
            let items = data.roll("minecraft:test", &mut random, 0.0, None, None);
            assert_eq!(items[0].count, expected, "{provider}");
        }
    }

    /// Choosing providers nested past the depth limit read as 0, and a weight
    /// past an int picks nothing.
    #[test]
    fn choosing_providers_stop_at_their_limits() {
        let data = table("choice_limits", "{}");
        let count = |links: u32, weight: i64| {
            let mut count = serde_json::json!(5);
            for _ in 0..links {
                count = serde_json::json!({"type":"minecraft:weighted_list",
                    "distribution":[{"data":count,"weight":weight}]});
            }
            let table = serde_json::json!({"pools":[{"rolls":count,
                "entries":[{"type":"minecraft:item","name":"minecraft:stick"}]}]});
            let mut random = LegacyRandom::new(1);
            data.roll_inline(&table, &mut random).len()
        };
        assert_eq!(count(10, 1), 5);
        assert_eq!(count(1, i64::from(i32::MAX) + 1), 0);
        // The server thread's stack is larger than a test's.
        std::thread::scope(|scope| {
            let thread = std::thread::Builder::new().stack_size(8 << 20);
            let deep = thread.spawn_scoped(scope, || count(nesting::MAX_DEPTH + 1, 1));
            assert_eq!(deep.unwrap().join().unwrap(), 0);
        });
    }

    /// `SetAttributesFunction`: a modifier replaces the entry with its
    /// attribute and id, other entries stay, and `replace` starts empty.
    #[test]
    fn set_attributes_replaces_matching_and_honours_replace() {
        let table_with = |replace: bool| {
            serde_json::json!({"pools": [{"rolls": 1, "entries": [{"type": "minecraft:item", "name": "minecraft:stick",
                "modifier": [
                    {"type": "minecraft:set_components", "components": {"minecraft:attribute_modifiers": [
                        {"type": "minecraft:generic.step_height", "slot": "feet", "id": "minecraft:generic.step_height", "amount": 1.0, "operation": "add_value"},
                        {"type": "minecraft:generic.attack_damage", "slot": "mainhand", "id": "minecraft:generic.attack_damage", "amount": 3.0, "operation": "add_value"}]}},
                    {"type": "minecraft:set_attributes", "replace": replace, "modifiers": [
                        {"id": ":generic.step_height", "attribute": ":generic.step_height", "operation": "add_multiplied_total", "amount": 2.5, "slot": "mainhand"}]}
                ]}]}]})
            .to_string()
        };
        let rows = |stack: &LootStack| {
            let tag = stack
                .components
                .iter()
                .rev()
                .find(|(k, _)| k == "minecraft:attribute_modifiers")
                .and_then(|(_, v)| v.clone())
                .expect("attribute_modifiers");
            let Tag::List(list) = tag else {
                panic!("a list")
            };
            list.iter()
                .map(|e| {
                    (
                        match e.get("type") {
                            Some(Tag::String(s)) => s.to_string_lossy(),
                            _ => String::new(),
                        },
                        match e.get("amount") {
                            Some(Tag::Double(bits)) => f64::from_bits(*bits),
                            Some(Tag::Float(bits)) => f64::from(f32::from_bits(*bits)),
                            Some(Tag::Int(v)) => f64::from(*v),
                            Some(Tag::Long(v)) => *v as f64,
                            Some(Tag::Short(v)) => f64::from(*v),
                            Some(Tag::Byte(v)) => f64::from(*v),
                            _ => 0.0,
                        },
                    )
                })
                .collect::<Vec<_>>()
        };
        let data = table("attrs_keep", &table_with(false));
        let mut random = LegacyRandom::new(3);
        let items = data.roll("minecraft:test", &mut random, 0.0, None, None);
        assert_eq!(
            rows(&items[0]),
            [
                ("minecraft:generic.attack_damage".to_string(), 3.0),
                ("minecraft:generic.step_height".to_string(), 2.5),
            ]
        );
        let data = table("attrs_replace", &table_with(true));
        let mut random = LegacyRandom::new(3);
        let items = data.roll("minecraft:test", &mut random, 0.0, None, None);
        assert_eq!(
            rows(&items[0]),
            [("minecraft:generic.step_height".to_string(), 2.5)]
        );
    }

    /// `SetAttributesFunction` seeding (`replace` defaults to true): with
    /// it omitted or true only the additions land; with false the item
    /// type's default modifiers seed, and a matching attribute+id is
    /// replaced by the addition.
    #[test]
    fn set_attributes_seeds_from_the_item_defaults() {
        let root = std::env::temp_dir().join(format!("horizon-loot-attrs-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let dir = root.join("data/minecraft/loot_table");
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            root.join("items.json"),
            r#"{"minecraft:stick": {"minecraft:attribute_modifiers": [
                {"type": "minecraft:generic.step_height", "id": "minecraft:default_step", "amount": 1.0, "operation": "add_value", "slot": "feet"},
                {"type": "minecraft:generic.attack_damage", "id": "minecraft:default_damage", "amount": 3.0, "operation": "add_value", "slot": "mainhand"}]}}"#,
        )
        .unwrap();
        let roll = |replace: Option<bool>| {
            let replace = match replace {
                Some(replace) => format!(r#""replace":{replace},"#),
                None => String::new(),
            };
            let table = format!(
                r#"{{"pools":[{{"rolls":1,"entries":[{{"type":"minecraft:item","name":"minecraft:stick",
                    "modifier":{{"type":"minecraft:set_attributes",{replace}"modifiers":[
                        {{"id":"minecraft:default_step","attribute":"minecraft:generic.step_height","operation":"add_multiplied_total","amount":2.5,"slot":"mainhand"}}]}}}}]}}]}}"#
            );
            fs::write(dir.join("test.json"), table).unwrap();
            let data = load_test_loot(&root);
            let mut random = LegacyRandom::new(3);
            let items = data.roll("minecraft:test", &mut random, 0.0, None, None);
            let tag = items[0]
                .components
                .iter()
                .rev()
                .find(|(k, _)| k == "minecraft:attribute_modifiers")
                .and_then(|(_, v)| v.clone())
                .expect("attribute_modifiers");
            attribute_rows_from_tag(&tag)
                .iter()
                .map(|(id, attribute, _, amount, _)| (id.clone(), attribute.clone(), *amount))
                .collect::<Vec<_>>()
        };
        // Omitted `replace` defaults to true: only the addition.
        assert_eq!(
            roll(None),
            [(
                "minecraft:default_step".to_string(),
                "minecraft:generic.step_height".to_string(),
                2.5
            )]
        );
        // `replace: false` seeds from the type defaults: the other
        // default stays, the matching id is replaced by the addition.
        assert_eq!(
            roll(Some(false)),
            [
                (
                    "minecraft:default_damage".to_string(),
                    "minecraft:generic.attack_damage".to_string(),
                    3.0
                ),
                (
                    "minecraft:default_step".to_string(),
                    "minecraft:generic.step_height".to_string(),
                    2.5
                ),
            ]
        );
        let _ = fs::remove_dir_all(&root);
    }

    /// `LimitCount`: one number is both bounds, and a bound may be a provider.
    #[test]
    fn limit_count_reads_exact_and_provider_bounds() {
        for (limit, expected) in [
            ("3", 3),
            (r#"{"max":{"type":"minecraft:constant","value":4}}"#, 4),
        ] {
            let data = table(
                "limit_count",
                &format!(
                    r#"{{"pools":[{{"rolls":1,"entries":[{{"type":"minecraft:item","name":"minecraft:stick","modifier":[
                        {{"type":"minecraft:set_count","count":10}},
                        {{"type":"minecraft:limit_count","limit":{limit}}}]}}]}}]}}"#
                ),
            );
            let mut random = LegacyRandom::new(1);
            let items = data.roll("minecraft:test", &mut random, 0.0, None, None);
            assert_eq!(items[0].count, expected, "{limit}");
        }
        // Bounds that cross once drawn meet at the minimum: vanilla 26.4.1 gives 13
        // for each of these seeds.
        let limit: Value = serde_json::from_str(
            r#"{"min":{"type":"minecraft:uniform","min":11,"max":14},
                "max":{"type":"minecraft:uniform","min":2,"max":4}}"#,
        )
        .unwrap();
        for seed in [1, 17, 1234] {
            let mut random = LegacyRandom::new(seed);
            let count = limited_count(&limit, 10, |v| match v["type"].as_str() {
                Some(_) => next_int(
                    &mut random,
                    v["min"].as_i64().unwrap() as i32,
                    v["max"].as_i64().unwrap() as i32,
                ),
                None => 0,
            });
            assert_eq!(count, 13, "seed {seed}");
        }
    }

    #[test]
    fn append_to_an_empty_wildcard_creates_one_destination_list() {
        let source = Tag::compound([("n", Tag::Int(2))]);
        let ops = serde_json::json!([{"op":"append", "source":"n", "target":"a[]"}]);
        for start in ["{}", "{a:[]}"] {
            let Tag::Compound(mut target) = horizon_core::nbt::parse_snbt(start).unwrap().0 else {
                unreachable!()
            };
            apply_copy_ops(&mut target, &source, &ops);
            assert!(matches!(
                target.get(&"a".into()),
                Some(Tag::List(entries)) if matches!(entries.as_slice(), [Tag::List(_)])
            ));
        }
    }

    /// `CopyNameFunction` from the entity and from the block entity; an
    /// unnamed entity clears the name a previous function set.
    #[test]
    fn copy_name_from_entity_and_block_entity() {
        let data = table(
            "copy_name",
            r#"{"pools":[{"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:stick",
                "modifier":[
                    {"type":"minecraft:set_name","name":"Old"},
                    {"type":"minecraft:copy_name","source":"this"}
                ]}]}]}"#,
        );
        let named = |name: Option<&str>| {
            let mut this = LootEntity::new("minecraft:zombie");
            this.custom_name = name.map(|n| Tag::String(n.into()));
            EntityLootParams {
                this,
                ..Default::default()
            }
        };
        let mut random = LegacyRandom::new(1);
        let items = data.roll_entity("minecraft:test", &mut random, &named(Some("Bob")));
        assert!(
            items[0]
                .components
                .iter()
                .any(|(k, v)| k == "minecraft:custom_name"
                    && matches!(v, Some(Tag::String(s)) if s.to_string_lossy() == "Bob")),
            "{:?}",
            items[0].components
        );
        let mut random = LegacyRandom::new(1);
        let items = data.roll_entity("minecraft:test", &mut random, &named(None));
        assert!(
            !items[0]
                .components
                .iter()
                .any(|(k, v)| k == "minecraft:custom_name" && v.is_some())
                && items[0].names.is_empty(),
            "{:?} {:?}",
            items[0].components,
            items[0].names
        );
        // The block entity's collected custom_name.
        let data = table(
            "copy_name_be",
            r#"{"pools":[{"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:stick",
                "modifier":[{"type":"minecraft:copy_name","source":"block_entity"}]}]}]}"#,
        );
        let place = LootPlace {
            block_entity_components: Some(Tag::compound([(
                "minecraft:custom_name",
                Tag::String("Loot".into()),
            )])),
            ..LootPlace::default()
        };
        let mut random = LegacyRandom::new(1);
        let items = with_native_loot_place(place, || {
            data.roll_entity("minecraft:test", &mut random, &EntityLootParams::default())
        });
        assert!(
            items[0]
                .components
                .iter()
                .any(|(k, v)| k == "minecraft:custom_name"
                    && matches!(v, Some(Tag::String(s)) if s.to_string_lossy() == "Loot")),
            "{:?}",
            items[0].components
        );
    }

    /// `CopyCustomDataFunction`: replace, append and merge over the
    /// entity's carried save, into the `custom_data` the stack has.
    /// `MergeStrategy.APPEND` adds a list as one tag. Only a source path
    /// ending in `[]` selects its elements individually.
    #[test]
    fn copy_custom_data_copies_by_operations() {
        let data = table(
            "copy_data",
            r#"{"pools":[{"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:stick",
                "modifier":[
                    {"type":"minecraft:set_custom_data","tag":{"existing":9,"keep":[8]}},
                    {"type":"minecraft:copy_custom_data",
                     "source":{"type":"minecraft:context","target":"this"},
                     "ops":[
                        {"source":"extra","target":"list","op":"replace"},
                        {"source":"birth","target":"nested","op":"merge"},
                        {"source":"birth.x","target":"xs","op":"append"},
                        {"source":"extra","target":"list2","op":"append"},
                        {"source":"extra[]","target":"keep","op":"append"},
                        {"source":"missing","target":"never","op":"replace"}
                     ]}
                ]}]}]}"#,
        );
        let (nbt, _) = horizon_core::nbt::parse_snbt("{birth:{x:1},extra:[1,2]}").unwrap();
        let mut this = LootEntity::new("minecraft:zombie");
        this.nbt = Some(nbt);
        let params = EntityLootParams {
            this,
            ..Default::default()
        };
        let mut random = LegacyRandom::new(1);
        let items = data.roll_entity("minecraft:test", &mut random, &params);
        let tag = items[0]
            .components
            .iter()
            .rev()
            .find(|(k, _)| k == "minecraft:custom_data")
            .and_then(|(_, v)| v.clone())
            .expect("custom_data");
        assert_eq!(
            horizon_core::json_nbt::tag_to_json(&tag).unwrap(),
            serde_json::json!({
                "existing": 9, "list": [1, 2], "nested": {"x": 1},
                "xs": [1], "list2": [[1, 2]], "keep": [8, 1, 2]
            })
        );
    }

    /// `SetContainerContentsFunction` fills the named container component
    /// of the output stack; `ModifyContainerContentsFunction` runs its
    /// modifier over what the stack already holds.
    #[test]
    fn set_and_modify_contents_rewrite_the_container_component() {
        let data = table(
            "set_contents",
            r#"{"pools":[{"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:shulker_box",
                "modifier":{"type":"minecraft:set_contents","component":"minecraft:container","entries":[
                    {"type":"minecraft:item","name":"minecraft:stick","modifier":{"type":"minecraft:set_count","count":3}},
                    {"type":"minecraft:item","name":"minecraft:apple"}
                ]}}]}]}"#,
        );
        let mut random = LegacyRandom::new(1);
        let items = data.roll("minecraft:test", &mut random, 0.0, None, None);
        let tag = items[0]
            .components
            .iter()
            .rev()
            .find(|(k, _)| k == "minecraft:container")
            .and_then(|(_, v)| v.clone())
            .expect("container");
        let Tag::List(slots) = tag else {
            panic!("slots")
        };
        assert_eq!(slots.len(), 2);
        let first = slots[0].get("item").expect("item");
        assert_eq!(
            first.get("id"),
            Some(&Tag::String("minecraft:stick".into()))
        );
        assert_eq!(first.get("count"), Some(&Tag::Int(3)));
        assert_eq!(slots[1].get("slot"), Some(&Tag::Int(1)));

        let data = table(
            "modify_contents",
            r#"{"pools":[{"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:bundle",
                "modifier":[
                    {"type":"minecraft:set_contents","component":"minecraft:bundle_contents","entries":[
                        {"type":"minecraft:item","name":"minecraft:stick","modifier":{"type":"minecraft:set_count","count":2}}
                    ]},
                    {"type":"minecraft:modify_contents","component":"minecraft:bundle_contents",
                     "modifier":{"type":"minecraft:set_count","count":5}}
                ]}]}]}"#,
        );
        let mut random = LegacyRandom::new(1);
        let items = data.roll("minecraft:test", &mut random, 0.0, None, None);
        let tag = items[0]
            .components
            .iter()
            .rev()
            .find(|(k, _)| k == "minecraft:bundle_contents")
            .and_then(|(_, v)| v.clone())
            .expect("bundle_contents");
        let Tag::List(contents) = tag else {
            panic!("contents")
        };
        assert_eq!(contents[0].get("count"), Some(&Tag::Int(5)));
    }

    /// `ModifyContainerContentsFunction` parity: no contents, no work;
    /// container slots keep their indices (`fromItems`: empties are
    /// holes, trailing trim only) and each result is limited to its max
    /// stack size.
    #[test]
    fn modify_contents_without_contents_preserves_slots_and_limits() {
        let data = table(
            "modify_absent",
            r#"{"pools":[{"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:bundle",
                "modifier":{"type":"minecraft:modify_contents","component":"minecraft:bundle_contents",
                 "modifier":{"type":"minecraft:set_count","count":5}}}]}]}"#,
        );
        let mut random = LegacyRandom::new(1);
        let items = data.roll("minecraft:test", &mut random, 0.0, None, None);
        assert!(
            !items[0]
                .components
                .iter()
                .any(|(k, _)| k == "minecraft:bundle_contents"),
            "{:?}",
            items[0].components
        );

        let roll_slots = |name: &str, stick_count: i32| {
            let data = table(
                name,
                &format!(
                    r#"{{"pools":[{{"rolls":1,"entries":[{{"type":"minecraft:item","name":"minecraft:shulker_box",
                "modifier":[
                    {{"type":"minecraft:set_components","components":{{"minecraft:container":[
                        {{"slot":5,"item":{{"id":"minecraft:stick","count":{stick_count}}}}},
                        {{"slot":2,"item":{{"id":"minecraft:apple","count":1}}}}]}}}},
                    {{"type":"minecraft:modify_contents","component":"minecraft:container",
                     "modifier":{{"type":"minecraft:set_count","count":200}}}}
                ]}}]}}]}}"#
                ),
            );
            let mut random = LegacyRandom::new(1);
            let items = data.roll("minecraft:test", &mut random, 0.0, None, None);
            let tag = items[0]
                .components
                .iter()
                .rev()
                .find(|(k, _)| k == "minecraft:container")
                .and_then(|(_, v)| v.clone())
                .expect("container");
            let Tag::List(slots) = tag else {
                panic!("slots")
            };
            slots
        };
        let slots = roll_slots("modify_slots", 2);
        assert_eq!(slots.len(), 2);
        // Slot order kept and indices preserved (apple was slot 2, stick
        // slot 5), counts limited to the 64 max stack vanilla's
        // `limitSize` applies.
        assert_eq!(slots[0].get("slot"), Some(&Tag::Int(2)));
        assert_eq!(
            slots[0].get("item").and_then(|item| item.get("id")),
            Some(&Tag::String("minecraft:apple".into()))
        );
        assert_eq!(
            slots[0].get("item").and_then(|item| item.get("count")),
            Some(&Tag::Int(64))
        );
        assert_eq!(slots[1].get("slot"), Some(&Tag::Int(5)));
        assert_eq!(
            slots[1].get("item").and_then(|item| item.get("count")),
            Some(&Tag::Int(64))
        );
        // An empty stack at slot 5 becomes a hole: only slot 2 remains
        // (trailing trim), at its original index.
        let slots = roll_slots("modify_hole", 0);
        assert_eq!(slots.len(), 1);
        assert_eq!(slots[0].get("slot"), Some(&Tag::Int(2)));
    }

    /// `SetContainerLootTableFunction` and `FillPlayerHeadFunction`.
    #[test]
    fn set_loot_table_and_fill_player_head() {
        let data = table(
            "loot_table_component",
            r#"{"pools":[{"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:chest",
                "modifier":[
                    {"type":"minecraft:set_loot_table","loot_table_id":"minecraft:chests/simple_dungeon","seed":42},
                    {"type":"minecraft:fill_player_head","entity":"this"}
                ]}]}]}"#,
        );
        let mut this = LootEntity::new("minecraft:player");
        this.profile = Some(Tag::compound([
            ("name", Tag::String("Steve".into())),
            ("id", Tag::IntArray(vec![1, 2, 3, 4])),
        ]));
        let params = EntityLootParams {
            this,
            ..Default::default()
        };
        let mut random = LegacyRandom::new(1);
        let items = data.roll_entity("minecraft:test", &mut random, &params);
        let loot = items[0]
            .components
            .iter()
            .rev()
            .find(|(k, _)| k == "minecraft:container_loot")
            .and_then(|(_, v)| v.clone())
            .expect("container_loot");
        assert_eq!(
            loot.get("loot_table"),
            Some(&Tag::String("minecraft:chests/simple_dungeon".into()))
        );
        assert_eq!(loot.get("seed"), Some(&Tag::Long(42)));
        // A chest is no player head: no profile lands on it.
        assert!(
            !items[0]
                .components
                .iter()
                .any(|(k, _)| k == "minecraft:profile")
        );

        let data = table(
            "fill_head",
            r#"{"pools":[{"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:player_head",
                "modifier":{"type":"minecraft:fill_player_head","entity":"this"}}]}]}"#,
        );
        let mut this = LootEntity::new("minecraft:player");
        this.profile = Some(Tag::compound([("name", Tag::String("Steve".into()))]));
        let params = EntityLootParams {
            this,
            ..Default::default()
        };
        let mut random = LegacyRandom::new(1);
        let items = data.roll_entity("minecraft:test", &mut random, &params);
        assert!(
            items[0].components.iter().any(|(k, v)| {
                k == "minecraft:profile"
                    && matches!(v, Some(Tag::Compound(c)) if c.get(&"name".into()) == Some(&Tag::String("Steve".into())))
            }),
            "{:?}",
            items[0].components
        );
    }

    /// `SetFireworksFunction` and `SetFireworkExplosionFunction` over the
    /// components the stack already has.
    #[test]
    fn set_fireworks_and_explosion_rewrite_the_components() {
        let data = table(
            "fireworks",
            r#"{"pools":[{"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:firework_rocket",
                "modifier":[
                    {"type":"minecraft:set_components","components":{"minecraft:fireworks":{"flight_duration":1,"explosions":[{"shape":"star","colors":[16711680]}]}}},
                    {"type":"minecraft:set_fireworks","flight_duration":2,
                     "explosions":{"mode":"append","values":[{"shape":"burst","colors":[255],"has_trail":true}]}}
                ]}]}]}"#,
        );
        let mut random = LegacyRandom::new(1);
        let items = data.roll("minecraft:test", &mut random, 0.0, None, None);
        let tag = items[0]
            .components
            .iter()
            .rev()
            .find(|(k, _)| k == "minecraft:fireworks")
            .and_then(|(_, v)| v.clone())
            .expect("fireworks");
        assert_eq!(tag.get("flight_duration"), Some(&Tag::Byte(2)));
        let parts: Vec<ExplosionParts> = match tag.get("explosions") {
            Some(Tag::List(list)) => list.iter().map(explosion_parts).collect(),
            other => panic!("explosions: {other:?}"),
        };
        assert_eq!(parts.len(), 2);
        assert_eq!(parts[0].shape, "star");
        assert_eq!(parts[0].colors, [16711680]);
        assert_eq!(parts[1].shape, "burst");
        assert!(parts[1].trail);

        let data = table(
            "explosion",
            r#"{"pools":[{"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:firework_star",
                "modifier":{"type":"minecraft:set_firework_explosion","shape":"creeper","colors":[1,2],"twinkle":true}}]}]}"#,
        );
        let mut random = LegacyRandom::new(1);
        let items = data.roll("minecraft:test", &mut random, 0.0, None, None);
        let tag = items[0]
            .components
            .iter()
            .rev()
            .find(|(k, _)| k == "minecraft:firework_explosion")
            .and_then(|(_, v)| v.clone())
            .expect("firework_explosion");
        let parts = explosion_parts(&tag);
        assert_eq!(parts.shape, "creeper");
        assert_eq!(parts.colors, [1, 2]);
        assert!(parts.twinkle);
    }

    /// `CopyComponentsFunction` from an entity: a mob's variant and custom data go onto
    /// the drop, as far as `include` lets them.
    #[test]
    fn copy_components_takes_a_mobs_variant_and_custom_data() {
        let data = table(
            "copy_entity_components",
            r#"{"pools":[{"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:egg","modifier":{"type":"minecraft:copy_components","source":"this","include":["minecraft:chicken/variant","minecraft:custom_data"]}}]}]}"#,
        );
        let mut chicken = LootEntity::new("minecraft:chicken");
        chicken.chicken_variant = Some("minecraft:cold".into());
        chicken.custom_name = Some(Tag::String("Bob".into()));
        chicken.custom_data = Some(Tag::compound([("boss", Tag::Int(1))]));
        let held = |this: LootEntity| {
            let params = EntityLootParams {
                this,
                ..Default::default()
            };
            let drops = data.roll_entity("minecraft:test", &mut LegacyRandom::new(1), &params);
            let mut held = drops[0].components.clone();
            held.sort_by(|a, b| a.0.cmp(&b.0));
            held
        };
        assert_eq!(
            held(chicken),
            [
                (
                    "minecraft:chicken/variant".to_owned(),
                    Some(Tag::String("minecraft:cold".into()))
                ),
                (
                    "minecraft:custom_data".to_owned(),
                    Some(Tag::compound([("boss", Tag::Int(1))]))
                ),
            ]
        );
        assert_eq!(
            held(LootEntity::new("minecraft:cow")),
            [(
                "minecraft:custom_data".to_owned(),
                Some(Tag::Compound(Default::default()))
            )]
        );
    }

    /// `CopyComponentsFunction` applies the source's filtered components.
    #[test]
    fn copy_components_filters_include_and_exclude() {
        let data = table(
            "copy_components",
            r#"{"pools":[{"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:chest",
                "modifier":{"type":"minecraft:copy_components","source":"block_entity","include":["minecraft:custom_data"]}}]}]}"#,
        );
        let place = LootPlace {
            block_entity_components: Some(Tag::compound([
                ("minecraft:custom_name", Tag::String("Loot".into())),
                ("minecraft:custom_data", Tag::compound([("a", Tag::Int(1))])),
            ])),
            ..LootPlace::default()
        };
        let mut random = LegacyRandom::new(1);
        let items = with_native_loot_place(place, || {
            data.roll_entity("minecraft:test", &mut random, &EntityLootParams::default())
        });
        assert!(
            items[0]
                .components
                .iter()
                .any(|(k, _)| k == "minecraft:custom_data"),
            "{:?}",
            items[0].components
        );
        assert!(
            !items[0]
                .components
                .iter()
                .any(|(k, _)| k == "minecraft:custom_name"),
            "{:?}",
            items[0].components
        );
    }

    /// A block entity's empty container equals the shulker box's default, so its
    /// drop carries no `minecraft:container`; an item without that default keeps
    /// the copied empty list, as `ItemStack.set` adds it to the patch.
    #[test]
    fn copy_components_drops_an_empty_container_only_where_it_is_the_default() {
        let root = std::env::temp_dir().join(format!("loot-copy-empty-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let dir = root.join("data/minecraft/loot_table");
        std::fs::create_dir_all(&dir).unwrap();
        for item in ["red_shulker_box", "stick", "blue_shulker_box"] {
            std::fs::write(
                dir.join(format!("{item}.json")),
                format!(
                    r#"{{"pools":[{{"rolls":1,"entries":[{{"type":"minecraft:item","name":"minecraft:{item}",
                    "modifier":{{"type":"minecraft:copy_components","source":"block_entity","include":["minecraft:container"]}}}}]}}]}}"#
                ),
            )
            .unwrap();
        }
        std::fs::write(
            root.join("items.json"),
            r#"{"minecraft:red_shulker_box":{"minecraft:container":[]},"minecraft:stick":{},"minecraft:blue_shulker_box":{"minecraft:container":[{"slot":0,"item":{"id":"minecraft:stone","count":1}}]}}"#,
        )
        .unwrap();
        let data = load_test_loot(&root);
        let _ = std::fs::remove_dir_all(&root);
        let roll = |table: &str| {
            let place = LootPlace {
                block_entity_components: Some(Tag::compound([(
                    "minecraft:container",
                    Tag::List(Vec::new()),
                )])),
                ..LootPlace::default()
            };
            let mut random = LegacyRandom::new(1);
            with_native_loot_place(place, || {
                data.roll_entity(table, &mut random, &EntityLootParams::default())
            })
            .remove(0)
            .components
        };
        assert_eq!(roll("minecraft:red_shulker_box"), []);
        assert_eq!(roll("minecraft:blue_shulker_box"), roll("minecraft:stick"));
        assert_eq!(
            roll("minecraft:stick"),
            [(
                "minecraft:container".to_owned(),
                Some(Tag::List(Vec::new()))
            )]
        );
    }

    /// `SetRandomDyesFunction` mixes one picked dye in and takes the
    /// stack to one; `SetRandomPotionFunction` picks from its options,
    /// or the potion registry when it names none.
    #[test]
    fn set_random_dyes_and_potion() {
        assert_eq!(apply_dyes(None, &[14]), 0xB0_2E26);
        let data = table(
            "random_dyes",
            r#"{"pools":[{"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:leather_chestplate",
                "modifier":[
                    {"type":"minecraft:set_count","count":5},
                    {"type":"minecraft:set_random_dyes","number_of_dyes":1}
                ]}]}]}"#,
        );
        let mut random = LegacyRandom::new(1);
        let items = data.roll("minecraft:test", &mut random, 0.0, None, None);
        assert_eq!(items[0].count, 1);
        assert!(
            items[0]
                .components
                .iter()
                .rev()
                .find(|(k, _)| k == "minecraft:dyed_color")
                .is_some_and(|(_, v)| matches!(v, Some(Tag::Int(_)))),
            "{:?}",
            items[0].components
        );

        let data = table(
            "random_potion",
            r#"{"pools":[{"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:potion",
                "modifier":{"type":"minecraft:set_random_potion","options":["minecraft:fire_resistance"]}}]}]}"#,
        );
        let mut random = LegacyRandom::new(1);
        let items = data.roll("minecraft:test", &mut random, 0.0, None, None);
        assert_eq!(
            items[0].potion.as_deref(),
            Some("minecraft:fire_resistance")
        );

        let data = table(
            "random_potion_any",
            r#"{"pools":[{"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:potion",
                "modifier":{"type":"minecraft:set_random_potion"}}]}]}"#,
        );
        let mut random = LegacyRandom::new(1);
        let items = data.roll("minecraft:test", &mut random, 0.0, None, None);
        assert!(
            items[0]
                .potion
                .as_deref()
                .is_some_and(|p| VANILLA_POTIONS.contains(&p)),
            "{:?}",
            items[0].potion
        );
    }

    /// `ExplosionCondition` holds where no explosion decays the loot.
    #[test]
    fn survives_explosion_holds_without_an_explosion() {
        let data = table(
            "survives",
            r#"{"pools":[{"rolls":1,"condition":{"type":"minecraft:survives_explosion"},
                "entries":[{"type":"minecraft:item","name":"minecraft:stone"}]}]}"#,
        );
        let mut random = LegacyRandom::new(1);
        assert_eq!(
            data.roll("minecraft:test", &mut random, 0.0, None, None)
                .len(),
            1
        );
    }

    /// `EnchantmentActiveCheck`: with no ENCHANTMENT_ACTIVE parameter in
    /// a loot context the check fails either way round.
    #[test]
    fn enchantment_active_check_never_holds_in_loot() {
        for active in [true, false] {
            let data = table(
                "active_check",
                &format!(
                    r#"{{"pools":[{{"rolls":1,"condition":{{"type":"minecraft:enchantment_active_check","active":{active}}},"entries":[{{"type":"minecraft:item","name":"minecraft:stone"}}]}}]}}"#
                ),
            );
            let mut random = LegacyRandom::new(1);
            assert!(
                data.roll("minecraft:test", &mut random, 0.0, None, None)
                    .is_empty(),
                "active={active}"
            );
        }
    }

    /// A count may be computed from other providers.
    #[test]
    fn a_count_reads_an_arithmetic_provider() {
        let data = table(
            "number_math",
            r#"{"pools":[{"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:stick",
                "modifier":{"type":"minecraft:set_count","count":
                    {"type":"minecraft:add","inputs":[2,{"type":"minecraft:from_float","input":
                        {"type":"minecraft:mul","inputs":[1.5,3.0]}}]}}}]}]}"#,
        );
        let mut random = LegacyRandom::new(1);
        let items = data.roll("minecraft:test", &mut random, 0.0, None, None);
        assert_eq!(items[0].count, 6);
    }

    /// An unclaimed condition fails (the pool drops nothing) and an
    /// unclaimed function leaves the stack's count as it was.
    #[test]
    fn unclaimed_kinds_fail_the_condition_and_leave_the_stack() {
        let data = table(
            "cond",
            r#"{"pools":[{"rolls":1,"condition":{"type":"mymod:always_true"},
                "entries":[{"type":"minecraft:item","name":"minecraft:stone"}]}]}"#,
        );
        let mut random = horizon_core::random::LegacyRandom::new(42);
        let items = data.roll("minecraft:test", &mut random, 0.0, None, None);
        assert!(items.is_empty());

        let data = table(
            "func",
            r#"{"pools":[{"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:stone"}],
                "modifier":[{"type":"mymod:duplicate","factor":2}]}]}"#,
        );
        let mut random = horizon_core::random::LegacyRandom::new(42);
        let items = data.roll("minecraft:test", &mut random, 0.0, None, None);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].count, 1);
    }

    /// `IntValueCheck` and `FloatValueCheck` test a number against a range.
    #[test]
    fn value_checks_test_their_range() {
        for (condition, count) in [
            (
                r#"{"type":"minecraft:int_value_check","value":3,"test":{"min":1,"max":3}}"#,
                1,
            ),
            (
                r#"{"type":"minecraft:int_value_check","value":3,"test":2}"#,
                0,
            ),
            (
                r#"{"type":"minecraft:float_value_check","value":0.5,"test":{"min":0.25}}"#,
                1,
            ),
            (
                r#"{"type":"minecraft:float_value_check","value":0.5,"test":{"min":0.75}}"#,
                0,
            ),
        ] {
            let data = table(
                "value_checks",
                &format!(
                    r#"{{"pools":[{{"rolls":1,"condition":{condition},
                        "entries":[{{"type":"minecraft:item","name":"minecraft:stone"}}]}}]}}"#
                ),
            );
            let mut random = LegacyRandom::new(1);
            let items = data.roll("minecraft:test", &mut random, 0.0, None, None);
            assert_eq!(items.len(), count, "{condition}");
        }
    }

    /// A table without a mod's kind doesn't shift the random; one with a
    /// kind draws exactly one `next_long`; the same seed gives the same
    /// result.
    #[test]
    fn a_mod_kind_draws_exactly_one_long_and_a_vanilla_table_none() {
        // A vanilla table: the random is untouched.
        let vanilla = table(
            "seed_vanilla",
            r#"{"pools":[{"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:stone"}]}]}"#,
        );
        let mut r1 = horizon_core::random::LegacyRandom::new(100);
        let mut r2 = horizon_core::random::LegacyRandom::new(100);
        let _ = vanilla.roll("minecraft:test", &mut r1, 0.0, None, None);
        let expected: Vec<_> = (0..5).map(|_| r2.next_long()).collect();
        let got: Vec<_> = (0..5).map(|_| r1.next_long()).collect();
        assert_eq!(got, expected, "vanilla table shifted the random");

        // A mod kind: exactly one next_long is drawn.
        let modded = table(
            "seed_mod",
            r#"{"pools":[{"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:stone"}],
                "modifier":[{"type":"lootmod:x"}]}]}"#,
        );
        let mut r3 = horizon_core::random::LegacyRandom::new(100);
        let mut r4 = horizon_core::random::LegacyRandom::new(100);
        let _ = modded.roll("minecraft:test", &mut r3, 0.0, None, None);
        let _ = r4.next_long(); // the one draw
        let after_mod: Vec<_> = (0..5).map(|_| r4.next_long()).collect();
        let after_run: Vec<_> = (0..5).map(|_| r3.next_long()).collect();
        assert_eq!(after_run, after_mod, "mod table drew != 1 next_long");

        // Same seed, same result.
        let mut r5 = horizon_core::random::LegacyRandom::new(42);
        let a = modded.roll("minecraft:test", &mut r5, 0.0, None, None);
        let mut r6 = horizon_core::random::LegacyRandom::new(42);
        let b = modded.roll("minecraft:test", &mut r6, 0.0, None, None);
        assert_eq!(a, b, "same seed, different result");
    }

    fn place(x: f64) -> LootPlace {
        LootPlace {
            origin: Some([x, 64.0, 0.5]),
            ..LootPlace::default()
        }
    }

    /// `BonusLevelTableCondition`: the tool's level picks the chance, its last entry for
    /// a higher level and its first without a tool.
    #[test]
    fn table_bonus_picks_its_chance_by_the_tools_level() {
        let condition = |chances: &str| {
            format!(
                r#"{{"pools":[{{"rolls":1,"condition":{{"type":"minecraft:table_bonus","enchantment":"minecraft:fortune","chances":{chances}}},"entries":[{{"type":"minecraft:item","name":"minecraft:stick"}}]}}]}}"#
            )
        };
        let drops = |chances: &str, level: Option<i32>| {
            let tool = level.map(|level| {
                let mut tool = LootStack::new("minecraft:shears");
                tool.enchantments = vec![("minecraft:fortune".to_owned(), level)];
                tool
            });
            let query = std::rc::Rc::new(query::LootQuery::new(None, tool));
            let data = table("table_bonus", &condition(chances));
            query::with_query(query, || {
                data.roll("minecraft:test", &mut LegacyRandom::new(1), 0.0, None, None)
                    .len()
            })
        };
        assert_eq!(drops("[1.0, 0.0]", None), 1);
        assert_eq!(drops("[1.0, 0.0]", Some(1)), 0);
        assert_eq!(drops("[0.0, 0.0, 1.0]", Some(5)), 1);
    }

    /// A roll sees the innermost place set around it; the outer one is back
    /// after the inner returns, and nothing after the outer, even when the
    /// roll panicked.
    #[test]
    fn a_place_holds_for_its_roll_only() {
        assert_eq!(current_native_loot_place(), None);
        with_native_loot_place(place(1.5), || {
            with_native_loot_place(place(2.5), || {
                assert_eq!(
                    current_native_loot_place().unwrap().origin,
                    Some([2.5, 64.0, 0.5])
                );
            });
            assert_eq!(
                current_native_loot_place().unwrap().origin,
                Some([1.5, 64.0, 0.5])
            );
        });
        assert_eq!(current_native_loot_place(), None);

        let panicked = std::panic::catch_unwind(|| {
            with_native_loot_place(place(3.5), || panic!("a roll failed"));
        });
        assert!(panicked.is_err());
        assert_eq!(current_native_loot_place(), None);
    }

    /// A place changes nothing a table rolls: the same items, and the random
    /// left where it was, with a mod's kind in the table or not.
    #[test]
    fn a_place_leaves_the_roll_as_it_was() {
        for (name, json) in [
            (
                "place_vanilla",
                r#"{"pools":[{"rolls":{"type":"minecraft:uniform","min":1,"max":4},
                    "entries":[{"type":"minecraft:item","name":"minecraft:stone"},
                               {"type":"minecraft:item","name":"minecraft:dirt"}]}]}"#,
            ),
            (
                "place_mod",
                r#"{"pools":[{"rolls":2,"entries":[{"type":"minecraft:item","name":"minecraft:stone"}],
                    "modifier":[{"type":"lootmod:x"}]}]}"#,
            ),
        ] {
            let data = table(name, json);
            let mut plain = horizon_core::random::LegacyRandom::new(7);
            let mut placed = horizon_core::random::LegacyRandom::new(7);
            let without = data.roll("minecraft:test", &mut plain, 0.0, None, None);
            let with = with_native_loot_place(place(0.5), || {
                data.roll("minecraft:test", &mut placed, 0.0, None, None)
            });
            assert_eq!(with, without, "{name}");
            assert_eq!(placed.next_long(), plain.next_long(), "{name}");
        }
    }

    /// The types of entries, functions, conditions and number providers are read by
    /// `Registry.byNameCodec`, so one written without a namespace is `minecraft`'s.
    #[test]
    fn a_type_without_a_namespace_is_minecrafts() {
        let stone = r#"{"type":"minecraft:item","name":"minecraft:stone"}"#;
        for (name, long, count) in [
            (
                "short_entries",
                format!(
                    r#"{{"pools":[{{"rolls":1,"entries":[{{"type":"minecraft:alternatives","children":[
                        {{"type":"minecraft:sequence","children":[{{"type":"minecraft:group","children":[
                            {{"type":"minecraft:loot_table","value":{{"pools":[{{"rolls":1,"entries":[{stone}]}}]}}}}]}}]}}]}}]}}]}}"#
                ),
                Some(1),
            ),
            (
                "short_functions",
                format!(
                    r#"{{"pools":[{{"rolls":{{"type":"minecraft:constant","value":1}},"entries":[{stone}],
                        "modifier":{{"type":"minecraft:sequence","functions":[{{"type":"minecraft:set_count",
                            "count":{{"type":"minecraft:binomial","n":7,
                                "p":{{"type":"minecraft:constant","value":1.0}}}}}}]}}}}]}}"#
                ),
                Some(7),
            ),
            (
                "short_choice",
                format!(
                    r#"{{"pools":[{{"rolls":1,"entries":[{stone}],
                        "modifier":{{"type":"minecraft:set_count","count":{{"type":"minecraft:conditional",
                            "condition":{{"type":"minecraft:random_chance","chance":1}},"on_true":5,"on_false":2}}}}}}]}}"#
                ),
                Some(5),
            ),
            (
                "short_conditions",
                format!(
                    r#"{{"pools":[{{"rolls":1,"entries":[{stone}],"condition":{{"type":"minecraft:inverted",
                        "term":{{"type":"minecraft:any_of","terms":[]}}}}}}]}}"#
                ),
                Some(1),
            ),
            (
                "short_contents",
                format!(
                    r#"{{"pools":[{{"rolls":1,"entries":[{{"type":"minecraft:item","name":"minecraft:chest",
                        "modifier":{{"type":"minecraft:set_contents","component":"minecraft:container",
                            "entries":[{stone}]}}}}]}}]}}"#
                ),
                Some(1),
            ),
            (
                "short_draws",
                format!(
                    r#"{{"pools":[{{"rolls":{{"type":"minecraft:uniform","min":1,"max":4}},"entries":[{stone}],
                        "condition":{{"type":"minecraft:random_chance",
                            "chance":{{"type":"minecraft:uniform","min":1.0,"max":2.0}}}},
                        "modifier":{{"type":"minecraft:set_count",
                            "count":{{"type":"minecraft:uniform","min":1,"max":64}}}}}}]}}"#
                ),
                None,
            ),
        ] {
            let short = long.replace(r#""type":"minecraft:"#, r#""type":""#);
            let mut randoms = [LegacyRandom::new(7), LegacyRandom::new(7)];
            let [long, short] = [(0, long), (1, short)].map(|(i, json)| {
                let data = table(name, &json);
                data.roll("minecraft:test", &mut randoms[i], 0.0, None, None)
            });
            assert!(!long.is_empty(), "{name}");
            assert_eq!(short, long, "{name}");
            if let Some(count) = count {
                assert_eq!(short.iter().map(|s| s.count).sum::<i32>(), count, "{name}");
            }
            let [mut long, mut short] = randoms;
            assert_eq!(short.next_long(), long.next_long(), "{name}");
        }
        let linear =
            serde_json::json!({"type": "linear", "base": 2.0, "per_level_above_first": 3.0});
        assert_eq!(level_value(&linear, 3), 8.0);
    }

    /// `Identifier.CODEC` reads the ids in loot data, so one written without a namespace, or with
    /// an empty one, is `minecraft`'s.
    #[test]
    fn an_id_without_a_namespace_is_minecrafts() {
        use serde_json::json;
        let one = |entry: Value| json!({"pools":[{"rolls":1,"entries":[entry]}]});
        let mut data = table("bare_ids", "{}");
        data.predicates.insert(
            "minecraft:always".to_owned(),
            json!({"type":"minecraft:all_of","terms":[]}),
        );
        for empty in ["", ":"] {
            let id = |path: &str| format!("{empty}{path}");
            let nested = json!({"type":"minecraft:loot_table","value":id("nested")});
            let set_contents = json!({"type":"minecraft:set_contents",
                "component":"minecraft:bundle_contents","entries":[
                    {"type":"minecraft:item","name":id("dirt")},nested]});
            let looting = json!({"type":"minecraft:enchanted_count_increase",
                "enchantment":id("looting"),"count":2.0});
            data.tables = Arc::new(
                [
                    (
                        "minecraft:nested".to_owned(),
                        one(json!({"type":"minecraft:item","name":id("clay")})),
                    ),
                    ("test:nested".to_owned(), one(nested)),
                    (
                        "test:item".to_owned(),
                        one(json!({"type":"minecraft:item","name":id("bundle"),
                            "condition":id("always"),"modifier":[set_contents,looting]})),
                    ),
                ]
                .into_iter()
                .collect(),
            );
            let mut heard = Vec::new();
            let mut roll = |table: &str| {
                data.roll_death_entity(
                    table,
                    &mut LegacyRandom::new(1),
                    &EntityLootParams::default(),
                    &mut |_, enchantment: &str, level| {
                        heard.push(enchantment.to_owned());
                        level
                    },
                )
            };
            assert_eq!(roll("test:nested")[0].item, "minecraft:clay");
            let bundle = roll("test:item").remove(0);
            assert_eq!(bundle.item, "minecraft:bundle");
            let stack = |item: &str| Tag::compound([("id", Tag::String(item.into()))]);
            assert_eq!(
                data.list(&bundle, "minecraft:bundle_contents"),
                [stack("minecraft:dirt"), stack("minecraft:clay")]
            );
            assert_eq!(heard, ["minecraft:looting"]);

            let map = json!({"destination":format!("#{}", id("village")),"decoration":id("red_x")});
            let map = ExplorationMap::from_json(&map);
            assert_eq!(map.destination, "minecraft:village");
            assert_eq!(map.decoration, "minecraft:red_x");

            let pig = LootEntity::new("minecraft:pig");
            for (types, holds) in [
                (json!(id("pig")), true),
                (json!([id("cow"), id("pig")]), true),
                (json!(id("cow")), false),
            ] {
                let predicate = json!({"minecraft:entity_type":types});
                let matches = data.entity_matches(&predicate, Some(&pig));
                assert_eq!(matches, holds, "{predicate}");
            }
        }
    }

    #[test]
    fn an_unknown_minecraft_function_is_skipped() {
        let data = table(
            "vanilla",
            r#"{"pools":[{"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:stone"}],
                "modifier":[{"type":"minecraft:future_function"},{"type":"minecraft:set_count","count":5}]}]}"#,
        );
        let mut random = horizon_core::random::LegacyRandom::new(42);
        let items = data.roll("minecraft:test", &mut random, 0.0, None, None);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].count, 5);
    }
}

#[cfg(test)]
#[path = "recipe_result_tests.rs"]
mod recipe_result_tests;

#[cfg(test)]
mod location_check_biome_tests {
    use super::*;

    /// A table that drops one stone where the `location_check` `condition`
    /// (the fields after the type) holds, read with a jungle biome tag of the
    /// game's own and `packs` over it.
    fn table_with(name: &str, condition: &str, packs: &[(String, Vec<Vec<u8>>)]) -> LootData {
        let root = std::env::temp_dir().join(format!("loot-biomes-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let dir = root.join("data/minecraft/loot_table");
        fs::create_dir_all(&dir).unwrap();
        let json = [
            r#"{"pools":[{"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:stone","condition":"#,
            condition,
            "}]}]}",
        ]
        .concat();
        fs::write(dir.join("test.json"), json).unwrap();
        let tags = root.join("data/minecraft/tags/worldgen/biome");
        fs::create_dir_all(&tags).unwrap();
        fs::write(
            tags.join("is_jungle.json"),
            r#"{"values": ["minecraft:jungle", "minecraft:bamboo_jungle"]}"#,
        )
        .unwrap();
        fs::write(root.join("items.json"), "{}").unwrap();
        let defaults = crate::item_defaults::read(&root).unwrap();
        let data = LootData::load(&root, &PackOverlay::new(packs), &defaults).unwrap();
        let _ = fs::remove_dir_all(&root);
        data
    }

    fn table(name: &str, biomes: &str, packs: &[(String, Vec<Vec<u8>>)]) -> LootData {
        let condition = [
            r#"{"type":"minecraft:location_check","predicate":{"biomes":"#,
            biomes,
            "}}",
        ]
        .concat();
        table_with(name, &condition, packs)
    }

    fn drops(data: &LootData, biome: Option<&str>) -> bool {
        !data
            .roll(
                "minecraft:test",
                &mut LegacyRandom::new(1),
                0.0,
                biome,
                None,
            )
            .is_empty()
    }

    /// `LocationPredicate.biomes` is a HolderSet: a `#tag` names the biomes
    /// of the tag, which used to fail everywhere.
    #[test]
    fn a_biome_tag_matches_its_biomes() {
        let data = table("tag", r##""#minecraft:is_jungle""##, &[]);
        assert!(drops(&data, Some("minecraft:jungle")));
        assert!(drops(&data, Some("minecraft:bamboo_jungle")));
        assert!(!drops(&data, Some("minecraft:desert")));
        // `LocationCheck.test`: no origin, no match.
        assert!(!drops(&data, None));
        // An unknown tag is empty.
        let data = table("unknown", r##""#minecraft:is_nothing""##, &[]);
        assert!(!drops(&data, Some("minecraft:jungle")));
    }

    /// A single id and a list of ids keep matching as before.
    #[test]
    fn an_id_and_a_list_of_ids_still_match() {
        let data = table("id", r#""minecraft:desert""#, &[]);
        assert!(drops(&data, Some("minecraft:desert")));
        assert!(!drops(&data, Some("minecraft:jungle")));
        let data = table(
            "list",
            r#"["minecraft:jungle", "minecraft:sparse_jungle"]"#,
            &[],
        );
        assert!(drops(&data, Some("minecraft:sparse_jungle")));
        assert!(!drops(&data, Some("minecraft:bamboo_jungle")));
    }

    /// The world's packs' biome tags join the game's own, as
    /// `TagLoader.loadTagsForExistingRegistries` binds them.
    #[test]
    fn a_pack_biome_tag_counts() {
        let packs = vec![
            (
                "tags/minecraft:worldgen/biome/is_jungle".to_owned(),
                vec![br#"{"values":["minecraft:plains"]}"#.to_vec()],
            ),
            (
                "tags/mypack:worldgen/biome/warm".to_owned(),
                vec![br##"{"values":["#minecraft:is_jungle","minecraft:desert"]}"##.to_vec()],
            ),
        ];
        let data = table("pack", r##""#minecraft:is_jungle""##, &packs);
        assert!(drops(&data, Some("minecraft:plains")));
        assert!(drops(&data, Some("minecraft:jungle")));
        let data = table("packown", r##""#mypack:warm""##, &packs);
        assert!(drops(&data, Some("minecraft:bamboo_jungle")));
        assert!(drops(&data, Some("minecraft:desert")));
        assert!(!drops(&data, Some("minecraft:savanna")));
    }

    /// `LocationCheck.test` with an offset reads the biome at the checked
    /// position, not the origin's. The roll captured the origin biome only,
    /// so a nonzero offset fails instead of reusing it; zero still matches.
    #[test]
    fn a_nonzero_offset_biome_check_fails() {
        let offset = table_with(
            "offset",
            r#"{"type":"minecraft:location_check","offsetX":100,"predicate":{"biomes":"minecraft:jungle"}}"#,
            &[],
        );
        assert!(!drops(&offset, Some("minecraft:jungle")));
        let at_origin = table_with(
            "offset_zero",
            r#"{"type":"minecraft:location_check","offsetX":0,"predicate":{"biomes":"minecraft:jungle"}}"#,
            &[],
        );
        assert!(drops(&at_origin, Some("minecraft:jungle")));
    }

    /// An entity roll has no explicit biome (`roll_entity_with` leaves it
    /// None), so a biome-only predicate reads the roll site's: it matches at
    /// a known biome and fails when the place captured none, never matching
    /// unconstrained.
    #[test]
    fn entity_loot_reads_the_places_biome() {
        let data = table("entity", r#""minecraft:jungle""#, &[]);
        let place = |biome: Option<&str>| LootPlace {
            origin: Some([0.5, 64.0, 0.5]),
            level: Some(LootLevel {
                dimension: "minecraft:overworld".to_owned(),
                ..LootLevel::default()
            }),
            biome: biome.map(str::to_owned),
            ..LootPlace::default()
        };
        let drops = |place: Option<LootPlace>| {
            let roll = || {
                !data
                    .roll_entity(
                        "minecraft:test",
                        &mut LegacyRandom::new(1),
                        &EntityLootParams::default(),
                    )
                    .is_empty()
            };
            match place {
                Some(place) => with_native_loot_place(place, roll),
                None => roll(),
            }
        };
        assert!(drops(Some(place(Some("minecraft:jungle")))));
        assert!(!drops(Some(place(Some("minecraft:desert")))));
        assert!(!drops(Some(place(None))), "no captured biome fails");
        assert!(!drops(None), "no place fails");
    }

    /// A biome the roll names itself (the fishing roll) wins over the
    /// place's, which is captured at the origin only.
    #[test]
    fn an_explicit_biome_wins_over_the_places() {
        let data = table("explicit", r#""minecraft:jungle""#, &[]);
        let place = |biome: &str| LootPlace {
            origin: Some([0.5, 64.0, 0.5]),
            biome: Some(biome.to_owned()),
            ..LootPlace::default()
        };
        let with_place = |place: LootPlace, biome: Option<&str>| {
            with_native_loot_place(place, || drops(&data, biome))
        };
        assert!(with_place(
            place("minecraft:desert"),
            Some("minecraft:jungle")
        ));
        assert!(!with_place(
            place("minecraft:jungle"),
            Some("minecraft:desert")
        ));
    }
}

#[cfg(test)]
mod location_check_fields_tests {
    use super::*;

    /// One stone drop whose `location_check` is `condition` (the fields after
    /// the type).
    fn table(name: &str, condition: &str) -> LootData {
        let root =
            std::env::temp_dir().join(format!("loot-location-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let dir = root.join("data/minecraft/loot_table");
        fs::create_dir_all(&dir).unwrap();
        let json =
            r#"{"pools":[{"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:stone",
            "condition":{"type":"minecraft:location_check",CONDITION}}]}]}"#
                .replace("CONDITION", condition);
        fs::write(dir.join("test.json"), json).unwrap();
        let tags = root.join("data/minecraft/tags/block");
        fs::create_dir_all(&tags).unwrap();
        fs::write(
            tags.join("logs.json"),
            r#"{"values":["minecraft:oak_log"]}"#,
        )
        .unwrap();
        let structures = root.join("data/minecraft/tags/worldgen/structure");
        fs::create_dir_all(&structures).unwrap();
        fs::write(
            structures.join("village.json"),
            r#"{"values":["minecraft:village_plains","minecraft:village_taiga"]}"#,
        )
        .unwrap();
        fs::write(root.join("items.json"), "{}").unwrap();
        let data = load_test_loot(&root);
        let _ = fs::remove_dir_all(&root);
        data
    }

    fn drops(data: &LootData, place: LootPlace) -> bool {
        with_native_loot_place(place, || {
            !data
                .roll("minecraft:test", &mut LegacyRandom::new(1), 0.0, None, None)
                .is_empty()
        })
    }

    fn place() -> LootPlace {
        LootPlace {
            origin: Some([0.5, 64.0, 0.5]),
            level: Some(LootLevel {
                dimension: "minecraft:overworld".to_owned(),
                ..LootLevel::default()
            }),
            ..LootPlace::default()
        }
    }

    fn block_place(name: &str, properties: &[(&str, &str)]) -> LootPlace {
        LootPlace {
            block: Some(LootBlockState {
                name: name.to_owned(),
                properties: properties
                    .iter()
                    .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
                    .collect(),
            }),
            ..place()
        }
    }

    fn with_dimension(dimension: &str) -> LootPlace {
        LootPlace {
            level: Some(LootLevel {
                dimension: dimension.to_owned(),
                ..LootLevel::default()
            }),
            ..place()
        }
    }

    /// `LocationPredicate.dimension` is a `ResourceKey<Level>`; a bare path
    /// or an empty namespace names the `minecraft:` dimension.
    #[test]
    fn dimension_matches_the_place_level() {
        let data = table(
            "dimension",
            r#""predicate":{"dimension":"minecraft:the_nether"}"#,
        );
        assert!(drops(&data, with_dimension("minecraft:the_nether")));
        assert!(!drops(&data, with_dimension("minecraft:overworld")));

        let bare = table(
            "dimension_bare",
            r#""predicate":{"dimension":"the_nether"}"#,
        );
        assert!(drops(&bare, with_dimension("minecraft:the_nether")));

        let empty = table(
            "dimension_empty",
            r#""predicate":{"dimension":":the_nether"}"#,
        );
        assert!(drops(&empty, with_dimension("minecraft:the_nether")));

        let both_bare = table(
            "dimension_both_bare",
            r#""predicate":{"dimension":"the_nether"}"#,
        );
        assert!(drops(&both_bare, with_dimension("the_nether")));

        // Without a level in the place there is nothing to compare.
        let missing = table(
            "dimension_missing",
            r#""predicate":{"dimension":"minecraft:overworld"}"#,
        );
        assert!(!drops(
            &missing,
            LootPlace {
                level: None,
                ..place()
            }
        ));
    }

    /// `LocationPredicate.position` reads the x, y and z `MinMaxBounds` at
    /// `ORIGIN + offset`; the offset is `LocationCheck`'s.
    #[test]
    fn position_reads_the_origin_and_offset() {
        let data = table(
            "position",
            r#""predicate":{"position":{"x":{"min":1.0,"max":2.0},"y":64.0,"z":{"max":0.5}}}"#,
        );
        let mut at = place();
        at.origin = Some([1.5, 64.0, 0.5]);
        assert!(drops(&data, at.clone()));
        at.origin = Some([1.5, 64.001, 0.5]);
        assert!(!drops(&data, at.clone()));
        at.origin = Some([0.5, 64.0, 0.5]);
        assert!(!drops(&data, at.clone()));

        let offset = table(
            "position_offset",
            r#""predicate":{"position":{"x":{"min":2.0,"max":3.0}}},"offsetX":2"#,
        );
        at.origin = Some([0.5, 64.0, 0.5]);
        assert!(drops(&offset, at.clone()));
        at.origin = Some([1.5, 64.0, 0.5]);
        assert!(!drops(&offset, at.clone()));

        let offset_y = table(
            "position_offset_y",
            r#""predicate":{"position":{"y":65.0}},"offsetY":1"#,
        );
        at.origin = Some([0.5, 64.0, 0.5]);
        assert!(drops(&offset_y, at));
    }

    /// `BlockPredicate.blocks` is a HolderSet (`#tag`, an id or a list) and
    /// `state` is a `StatePropertiesPredicate` (exact or ranged).
    #[test]
    fn block_matches_its_holder_set_state_and_properties() {
        let data = table(
            "block",
            r##""predicate":{"block":{"blocks":"#minecraft:logs","state":{"axis":"x"}}}"##,
        );
        assert!(drops(
            &data,
            block_place("minecraft:oak_log", &[("axis", "x")])
        ));
        assert!(!drops(
            &data,
            block_place("minecraft:oak_log", &[("axis", "y")])
        ));
        assert!(!drops(
            &data,
            block_place("minecraft:stone", &[("axis", "x")])
        ));

        let list = table(
            "block_list",
            r#""predicate":{"block":{"blocks":["minecraft:oak_log","minecraft:birch_log"]}}"#,
        );
        assert!(drops(&list, block_place("minecraft:birch_log", &[])));

        let ranged = table(
            "block_range",
            r#""predicate":{"block":{"blocks":"minecraft:wheat","state":{"age":{"min":"2","max":"4"}}}}"#,
        );
        assert!(drops(
            &ranged,
            block_place("minecraft:wheat", &[("age", "3")])
        ));
        assert!(!drops(
            &ranged,
            block_place("minecraft:wheat", &[("age", "5")])
        ));
        assert!(!drops(&ranged, block_place("minecraft:wheat", &[])));
    }

    /// `BlockPredicate.nbt` compares the block entity's full metadata.
    #[test]
    fn block_nbt_matches_the_block_entity() {
        let data = table(
            "block_nbt",
            r#""predicate":{"block":{"nbt":"{id:\"minecraft:chest\",Lock:\"key\"}"}}"#,
        );
        let mut p = block_place("minecraft:chest", &[]);
        p.block_entity = Some(Tag::compound([
            ("id", Tag::String("minecraft:chest".into())),
            ("Lock", Tag::String("key".into())),
        ]));
        assert!(drops(&data, p.clone()));
        p.block_entity = Some(Tag::compound([
            ("id", Tag::String("minecraft:chest".into())),
            ("Lock", Tag::String("other".into())),
        ]));
        assert!(!drops(&data, p));
    }

    /// `BlockPredicate.components` reads the components the roll collected
    /// for the block entity; a different value or none does not match.
    #[test]
    fn block_components_read_the_collected_map() {
        let data = table(
            "block_components",
            r#""predicate":{"block":{"blocks":"minecraft:chest","components":{"minecraft:custom_name":"Loot"}}}"#,
        );
        let mut p = block_place("minecraft:chest", &[]);
        p.block_entity_components = Some(Tag::compound([(
            "minecraft:custom_name",
            Tag::String("Loot".into()),
        )]));
        assert!(drops(&data, p.clone()));
        p.block_entity_components = Some(Tag::compound([(
            "minecraft:custom_name",
            Tag::String("Other".into()),
        )]));
        assert!(!drops(&data, p.clone()));
        p.block_entity_components = None;
        assert!(!drops(&data, p));
    }

    /// `LightPredicate.composite` reads the captured
    /// `getMaxLocalRawBrightness`.
    #[test]
    fn light_reads_the_captured_brightness() {
        let data = table(
            "light",
            r#""predicate":{"light":{"light":{"min":10,"max":15}}}"#,
        );
        let mut p = place();
        p.light = Some(12);
        assert!(drops(&data, p.clone()));
        p.light = Some(5);
        assert!(!drops(&data, p.clone()));
        p.light = None;
        assert!(!drops(&data, p.clone()));

        let exact = table("light_exact", r#""predicate":{"light":{"light":7}}"#);
        p.light = Some(7);
        assert!(drops(&exact, p));
    }

    /// `FluidPredicate.fluids` is a HolderSet of the captured fluid. A
    /// captured empty fluid is loaded and matches an empty fluids set (or
    /// a fluids-free predicate), however it is recorded (`minecraft:empty`,
    /// or no fluid with `fluid_captured`); an uncaptured fluid fails
    /// either, as `FluidPredicate.matches` fails where the level is not
    /// loaded.
    #[test]
    fn fluid_reads_the_captured_fluid() {
        let data = table(
            "fluid",
            r#""predicate":{"fluid":{"fluids":"minecraft:water"}}"#,
        );
        let mut p = place();
        assert!(!drops(&data, p.clone()), "uncaptured fluid must not match");
        p.fluid_captured = true;
        p.fluid = Some("minecraft:water".to_owned());
        assert!(drops(&data, p.clone()));
        p.fluid = Some("minecraft:lava".to_owned());
        assert!(!drops(&data, p.clone()));

        let any = table("fluid_any", r#""predicate":{"fluid":{}}"#);
        let mut uncaptured = place();
        uncaptured.fluid = None;
        assert!(
            !drops(&any, uncaptured),
            "uncaptured fluid must not match empty"
        );
        // A captured empty fluid matches a fluids-free predicate, recorded
        // as `minecraft:empty` or as no fluid with `fluid_captured` (p's
        // state since it captured water above).
        p.fluid = Some("minecraft:empty".to_owned());
        assert!(drops(&any, p.clone()));
        p.fluid = None;
        assert!(drops(&any, p.clone()), "captured empty fluid matches");

        let empty = table(
            "fluid_empty",
            r#""predicate":{"fluid":{"fluids":"minecraft:empty"}}"#,
        );
        p.fluid = Some("minecraft:empty".to_owned());
        assert!(drops(&empty, p.clone()));
        p.fluid = None;
        assert!(drops(&empty, p.clone()));
        p.fluid = Some("minecraft:water".to_owned());
        assert!(!drops(&empty, p.clone()));
        // Uncaptured again: neither the flag nor a recorded fluid, so the
        // empty fluid no longer matches.
        p.fluid = None;
        p.fluid_captured = false;
        assert!(!drops(&empty, p.clone()));

        let state = table(
            "fluid_state",
            r#""predicate":{"fluid":{"state":{"level":"0"}}}"#,
        );
        p.fluid = Some("minecraft:water".to_owned());
        assert!(!drops(&state, p));
    }

    /// `LocationPredicate.canSeeSky` reads the captured `Level.canSeeSky`.
    #[test]
    fn can_see_sky_reads_the_captured_flag() {
        let data = table("sky", r#""predicate":{"can_see_sky":true}"#);
        let mut p = place();
        p.can_see_sky = Some(true);
        assert!(drops(&data, p.clone()));
        p.can_see_sky = Some(false);
        assert!(!drops(&data, p.clone()));
        let dark = table("sky_dark", r#""predicate":{"can_see_sky":false}"#);
        p.can_see_sky = Some(false);
        assert!(drops(&dark, p));
    }

    /// `LocationPredicate.smokey` reads `CampfireBlock.isSmokeyPos`: the
    /// captured answer at the origin compares against the wanted flag both
    /// ways, and an uncaptured place fails either way.
    #[test]
    fn smokey_reads_the_captured_flag() {
        let smokey = table("smokey_true", r#""predicate":{"smokey":true}"#);
        let mut p = place();
        p.smokey = Some(true);
        assert!(drops(&smokey, p.clone()));
        p.smokey = Some(false);
        assert!(!drops(&smokey, p.clone()));
        let clear = table("smokey_false", r#""predicate":{"smokey":false}"#);
        assert!(drops(&clear, p.clone()));
        p.smokey = None;
        assert!(!drops(&clear, p));
    }

    /// `LocationPredicate.structures` reads `getStructureWithPieceAt`: the
    /// structures whose start box reaches the position and whose pieces cover
    /// it too.
    #[test]
    fn structures_read_the_structures_with_a_piece_at_the_place() {
        let data = table(
            "structures",
            r##""predicate":{"structures":"#minecraft:village"}"##,
        );
        let mut p = place();
        // A village start with a piece at the origin matches the tag.
        p.structures = Some(vec![LootStructure {
            name: "minecraft:village_plains".to_owned(),
            piece: true,
        }]);
        assert!(drops(&data, p.clone()));
        // A start whose box reaches the origin but no piece covers it is
        // `getStructureAt` without `getStructureWithPieceAt`: no match.
        p.structures = Some(vec![LootStructure {
            name: "minecraft:village_plains".to_owned(),
            piece: false,
        }]);
        assert!(!drops(&data, p.clone()));
        // Outside: a structure with a piece there, but not a village.
        p.structures = Some(vec![LootStructure {
            name: "minecraft:shipwreck".to_owned(),
            piece: true,
        }]);
        assert!(!drops(&data, p.clone()));
        // The place had no level to ask: the predicate fails instead of
        // passing unconstrained.
        p.structures = None;
        assert!(!drops(&data, p.clone()));
        // A single id and a bare path match too.
        let id = table(
            "structures_id",
            r#""predicate":{"structures":"minecraft:village_plains"}"#,
        );
        p.structures = Some(vec![LootStructure {
            name: "minecraft:village_plains".to_owned(),
            piece: true,
        }]);
        assert!(drops(&id, p.clone()));
        let bare = table(
            "structures_bare",
            r#""predicate":{"structures":"village_plains"}"#,
        );
        assert!(drops(&bare, p.clone()));
        // A tag name defaults its namespace like an id does.
        let bare_tag = table(
            "structures_tag_bare",
            r##""predicate":{"structures":"#village"}"##,
        );
        assert!(drops(&bare_tag, p.clone()));
        let empty_tag = table(
            "structures_tag_empty",
            r##""predicate":{"structures":"#:village"}"##,
        );
        assert!(drops(&empty_tag, p.clone()));
        // The place captured only the origin, so an offset cannot be
        // answered.
        let offset = table(
            "structures_offset",
            r##""predicate":{"structures":"#minecraft:village"},"offsetY":1"##,
        );
        assert!(!drops(&offset, p));
    }

    /// Fields whose data the place does not capture fail instead of passing
    /// unconstrained: `smokey`, uncollected components, fluid state
    /// properties, a snapshot field at a non-zero offset, and no origin.
    #[test]
    fn fields_without_captured_data_fail() {
        for (name, condition) in [
            ("smokey", r#""predicate":{"smokey":false}"#),
            (
                "components",
                r#""predicate":{"block":{"blocks":"minecraft:oak_log","components":{"minecraft:custom_name":"x"}}}"#,
            ),
            (
                "offset_block",
                r#""predicate":{"block":{"blocks":"minecraft:oak_log"}},"offsetY":1"#,
            ),
        ] {
            let data = table(name, condition);
            assert!(
                !drops(&data, block_place("minecraft:oak_log", &[])),
                "{name}"
            );
        }

        let no_origin = table("no_origin", r#""predicate":{"position":{"y":64.0}}"#);
        assert!(!drops(
            &no_origin,
            LootPlace {
                origin: None,
                ..place()
            }
        ));
    }
}

#[cfg(test)]
mod enchanted_level_tests {
    use super::*;
    use horizon_core::random::LegacyRandom;

    fn table(name: &str, modifier: &str, condition: &str) -> LootData {
        let json = format!(
            r#"{{"pools":[{{"rolls":1,"entries":[{{"type":"minecraft:item","name":"minecraft:stone",
                "condition":{condition},"modifier":{modifier}}}]}}]}}"#
        );
        let root = std::env::temp_dir().join(format!("loot-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let dir = root.join("data/minecraft/loot_table");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("test.json"), json).unwrap();
        std::fs::write(root.join("items.json"), "{}").unwrap();
        let data = load_test_loot(&root);
        let _ = std::fs::remove_dir_all(&root);
        data
    }

    const INCREASE: &str = r#"[{"type":"minecraft:enchanted_count_increase",
        "enchantment":"minecraft:looting","count":2.0}]"#;
    const BONUS: &str = r#"{"type":"minecraft:random_chance_with_enchanted_bonus",
        "enchantment":"minecraft:looting","unenchanted_chance":0.0,"enchanted_chance":1.0}"#;

    fn count(data: &LootData, level: i32) -> i32 {
        let mut heard = Vec::new();
        let items = data.roll_death_entity(
            "minecraft:test",
            &mut LegacyRandom::new(1),
            &EntityLootParams::default(),
            &mut |_, enchantment: &str, was| {
                heard.push((enchantment.to_owned(), was));
                level
            },
        );
        assert_eq!(heard, [("minecraft:looting".to_owned(), 0)]);
        items.iter().map(LootStack::get_count).sum()
    }

    /// `EnchantedEntityLootEvent`: both readers use the level the game
    /// answers, and one raised from 0 counts with no attacker at all.
    #[test]
    fn the_answered_level_drives_the_count_and_the_chance() {
        let increase = table("enchanted-increase", INCREASE, "null");
        assert_eq!(count(&increase, 0), 1);
        assert_eq!(count(&increase, 3), 7);
        let bonus = table("enchanted-bonus", "null", BONUS);
        assert_eq!(count(&bonus, 0), 0);
        assert_eq!(count(&bonus, 1), 1);
    }

    /// `LevelBasedValue`: an exponent, a fraction over 0 and a clamp whose
    /// bounds are the wrong way round (which used to stop the game).
    #[test]
    fn level_values_cover_exponents_and_bad_bounds() {
        let value = |json: &str| level_value(&serde_json::from_str(json).unwrap(), 3);
        assert_eq!(
            value(
                r#"{"type":"minecraft:exponent","base":2.0,
                "power":{"type":"minecraft:linear","base":1.0,"per_level_above_first":1.0}}"#
            ),
            8.0
        );
        assert_eq!(
            value(r#"{"type":"minecraft:fraction","numerator":1.0,"denominator":0.0}"#),
            0.0
        );
        assert_eq!(
            value(r#"{"type":"minecraft:clamped","value":3.0,"min":5.0,"max":1.0}"#),
            5.0
        );
        let root = r#"{"type":"minecraft:exponent","base":-1.0,"power":0.5}"#;
        let clamped =
            format!(r#"{{"type":"minecraft:clamped","value":{root},"min":0.0,"max":1.0}}"#);
        assert!(value(&clamped).is_nan(), "a NaN is not clamped");
    }

    /// A mod may answer any level, and it counts as [`MAX_LOOT_LEVEL`]: the
    /// stack, which splits one stack at a time, stays small, and the square
    /// doesn't overflow. Below that, the level counts in full.
    #[test]
    fn a_huge_level_counts_as_the_most_a_table_reads() {
        let increase = table("enchanted-huge-increase", INCREASE, "null");
        assert_eq!(count(&increase, 1000), 2001);
        assert_eq!(count(&increase, i32::MAX), 1 + 2 * MAX_LOOT_LEVEL);
        let limited = r#"[{"type":"minecraft:enchanted_count_increase",
            "enchantment":"minecraft:looting","count":2.0,"limit":5}]"#;
        let limited = table("enchanted-huge-limited", limited, "null");
        assert_eq!(count(&limited, i32::MAX), 5);
        let squared = r#"{"type":"minecraft:random_chance_with_enchanted_bonus",
            "enchantment":"minecraft:looting","unenchanted_chance":0.0,
            "enchanted_chance":{"type":"minecraft:levels_squared","added":0.0}}"#;
        assert_eq!(
            count(&table("enchanted-huge-bonus", "null", squared), i32::MAX),
            1
        );
    }

    /// An answer of the level asked changes nothing about the roll, the
    /// random's state included.
    #[test]
    fn asking_leaves_the_roll_as_it_was() {
        let modifier = r#"[{"type":"minecraft:enchanted_count_increase",
            "enchantment":"minecraft:looting",
            "count":{"type":"minecraft:uniform","min":0.0,"max":1.0}},
            {"type":"minecraft:set_count","count":{"type":"minecraft:uniform","min":1.0,"max":9.0}}]"#;
        let condition = r#"{"type":"minecraft:random_chance_with_enchanted_bonus",
            "enchantment":"minecraft:looting","unenchanted_chance":1.0,"enchanted_chance":1.0}"#;
        let data = table("enchanted-same", modifier, condition);
        let params = EntityLootParams::default();
        let mut plain = LegacyRandom::new(5);
        let mut asked = LegacyRandom::new(5);
        let expected = data.roll_entity("minecraft:test", &mut plain, &params);
        let items =
            data.roll_death_entity("minecraft:test", &mut asked, &params, &mut |_, _, level| {
                level
            });
        assert_eq!(
            items.iter().map(|s| s.count).collect::<Vec<_>>(),
            expected.iter().map(|s| s.count).collect::<Vec<_>>()
        );
        assert_eq!(asked.next_long(), plain.next_long());
    }
}

/// `Enchantment.damageContext` for `equipment_drop_chance`: the entity's
/// position is ORIGIN and each effect's own level is ENCHANTMENT_LEVEL, so
/// a `location_check` requirement tests the entity's position and an
/// `enchantment_level` chance provider is nonzero at the effect's level.
#[cfg(test)]
mod damage_context_tests {
    use super::*;

    fn data() -> LootData {
        let root = std::env::temp_dir().join(format!("loot-damage-context-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let files = [
            (
                "items.json",
                r#"{"minecraft:diamond_sword": {}, "minecraft:shield": {}}"#,
            ),
            (
                "data/minecraft/loot_table/test.json",
                r#"{"pools":[{"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:stone"}]}]}"#,
            ),
            (
                "data/minecraft/enchantment/test_drop.json",
                r#"{"supported_items":"minecraft:diamond_sword","max_level":3,
                    "slots":["mainhand"],
                    "effects":{"minecraft:equipment_drops":[
                      {"effect":{"type":"minecraft:add","value":0.5},"enchanted":"attacker",
                       "requirements":{"type":"minecraft:location_check",
                         "predicate":{"position":{"y":{"min":60.0}}}}},
                      {"effect":{"type":"minecraft:add","value":0.25},"enchanted":"attacker",
                       "requirements":{"type":"minecraft:random_chance",
                         "chance":{"type":"minecraft:enchantment_level",
                           "amount":{"type":"minecraft:linear","base":0.0,"per_level_above_first":0.5}}}}
                    ]}}"#,
            ),
            (
                "data/minecraft/enchantment/test_drop_offhand.json",
                r#"{"supported_items":"minecraft:shield","max_level":3,
                    "slots":["offhand"],
                    "effects":{"minecraft:equipment_drops":[
                      {"effect":{"type":"minecraft:add","value":0.125},"enchanted":"attacker",
                       "requirements":{"type":"minecraft:random_chance",
                         "chance":{"type":"minecraft:enchantment_level",
                           "amount":{"type":"minecraft:linear","base":0.0,"per_level_above_first":0.5}}}}
                    ]}}"#,
            ),
            (
                "data/minecraft/enchantment/test_scale.json",
                r#"{"supported_items":"minecraft:diamond_sword","max_level":3,
                    "slots":["mainhand"],
                    "effects":{"minecraft:equipment_drops":[
                      {"effect":{"type":"minecraft:all_of","effects":[
                         {"type":"minecraft:multiply","factor":0.5},
                         {"type":"minecraft:exponential","base":0.5,
                          "exponent":{"type":"minecraft:linear","base":1.0,"per_level_above_first":1.0}}]},
                       "enchanted":"victim"},
                      {"effect":{"type":"minecraft:remove_binomial",
                         "chance":{"type":"minecraft:lookup","values":[0.0,0.0],"fallback":1.0}},
                       "enchanted":"victim"}
                    ]}}"#,
            ),
        ];
        write_test_pack(&root, &files);
        let data = load_test_loot(&root);
        let _ = std::fs::remove_dir_all(&root);
        data
    }

    fn chance(data: &LootData, origin: Option<[f64; 3]>) -> f32 {
        // The sword's enchantment is level 3 (its linear amount is
        // 0 + 0.5 * 2 = 1.0, always passing); the offhand's is level 1
        // (amount 0, never passing). A level read of 0 would fail the
        // sword's effect too, so the totals pin the per-effect level.
        let mut sword = LootStack::new("minecraft:diamond_sword");
        sword.enchantments = vec![("minecraft:test_drop".to_owned(), 3)];
        let mut shield = LootStack::new("minecraft:shield");
        shield.enchantments = vec![("minecraft:test_drop_offhand".to_owned(), 1)];
        let mut attacker = LootEntity::new("minecraft:player");
        attacker.equipment = vec![
            ("mainhand".to_owned(), sword),
            ("offhand".to_owned(), shield),
        ];
        let params = EntityLootParams {
            this: LootEntity::new("minecraft:zombie"),
            damage: Some(LootDamage {
                kind: "minecraft:player_attack".to_owned(),
                source: Some(attacker),
                direct: None,
                is_direct: Some(false),
            }),
            origin,
            ..Default::default()
        };
        data.equipment_drop_chance(&params, 0.0, &mut LegacyRandom::new(0))
    }

    /// At a high origin the location-gated add lands and the
    /// `enchantment_level` chance (amount 1.0 at any level) always passes;
    /// low or absent, only the chance add lands.
    #[test]
    fn equipment_drops_read_origin_and_the_effects_level() {
        let data = data();
        assert_eq!(chance(&data, Some([0.5, 64.0, 0.5])), 0.75);
        assert_eq!(chance(&data, Some([0.5, 0.0, 0.5])), 0.25);
        assert_eq!(chance(&data, None), 0.25);
        // Halved by `multiply`, then times 0.5 to the power of the level. At level 3 the
        // binomial removes a whole one for the fraction that is left.
        let scaled = |level| {
            let mut sword = LootStack::new("minecraft:diamond_sword");
            sword.enchantments = vec![("minecraft:test_scale".to_owned(), level)];
            let mut zombie = LootEntity::new("minecraft:zombie");
            zombie.equipment = vec![("mainhand".to_owned(), sword)];
            let params = EntityLootParams {
                this: zombie,
                ..Default::default()
            };
            data.equipment_drop_chance(&params, 1.0, &mut LegacyRandom::new(0))
        };
        assert_eq!(scaled(2), 0.125);
        assert_eq!(scaled(3), 0.0625 - 1.0);
    }

    /// `Identifier.parse` reads an id without a namespace as Minecraft's, in the effects that
    /// decide a mob's drops too.
    #[test]
    fn drop_effects_with_short_names_count() {
        let root = std::env::temp_dir().join(format!("loot-short-names-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let files = [
            ("items.json", r#"{"minecraft:diamond_sword": {}}"#),
            (
                "data/minecraft/loot_table/test.json",
                r#"{"pools":[{"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:stone"}]}]}"#,
            ),
            (
                "data/minecraft/enchantment/test_drop.json",
                r#"{"supported_items":"minecraft:diamond_sword","max_level":3,
                    "slots":["mainhand"],
                    "effects":{"prevent_equipment_drop":{},"equipment_drops":[
                      {"effect":{"type":"add","value":0.5},"enchanted":"attacker",
                       "requirements":{"type":"entity_properties","entity":"this",
                         "predicate":{"entity_type":"zombie"}}}
                    ]}}"#,
            ),
        ];
        for (name, text) in files {
            let path = root.join(name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, text).unwrap();
        }
        let defaults = crate::item_defaults::read(&root).unwrap();
        let data = LootData::load(&root, &PackOverlay::NONE, &defaults).unwrap();
        let _ = std::fs::remove_dir_all(&root);
        assert_eq!(chance(&data, None), 0.5);
        let mut sword = LootStack::new("minecraft:diamond_sword");
        sword.enchantments = vec![("minecraft:test_drop".to_owned(), 1)];
        assert!(data.prevents_equipment_drop(&sword));
    }

    /// A `time_check` bound of `enchantment_level` in an equipment-drop
    /// requirement reads the effect's level: 5 at level 3, not 0.
    #[test]
    fn a_time_bound_reads_the_enchantment_level() {
        let root = std::env::temp_dir().join(format!("loot-time-level-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let files = [
            ("items.json", r#"{"minecraft:diamond_sword": {}}"#),
            (
                "data/minecraft/loot_table/test.json",
                r#"{"pools":[{"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:stone"}]}]}"#,
            ),
            (
                "data/minecraft/enchantment/test_drop.json",
                r#"{"supported_items":"minecraft:diamond_sword","max_level":3,
                    "slots":["mainhand"],
                    "effects":{"minecraft:equipment_drops":[
                      {"effect":{"type":"minecraft:add","value":0.5},"enchanted":"attacker",
                       "requirements":{"type":"minecraft:time_check","clock":"minecraft:overworld",
                         "value":{"min":{"type":"minecraft:enchantment_level",
                           "amount":{"type":"minecraft:linear","base":1.0,"per_level_above_first":2.0}}}}}
                    ]}}"#,
            ),
        ];
        write_test_pack(&root, &files);
        let data = load_test_loot(&root);
        let _ = std::fs::remove_dir_all(&root);
        let at = |time: i64| {
            let place = LootPlace {
                level: Some(LootLevel {
                    clocks: vec![("minecraft:overworld".to_owned(), time)],
                    ..LootLevel::default()
                }),
                ..LootPlace::default()
            };
            with_native_loot_place(place, || chance(&data, None))
        };
        assert_eq!(at(3), 0.0, "before the bound");
        assert_eq!(at(5), 0.5, "at the bound");
    }

    #[test]
    fn damage_source_properties_match_damage_type_holder_sets() {
        let root =
            std::env::temp_dir().join(format!("loot-damage-holder-sets-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("items.json"), r#"{"minecraft:apple": {}}"#).unwrap();
        let tag_dir = root.join("data/minecraft/tags/damage_type");
        std::fs::create_dir_all(&tag_dir).unwrap();
        std::fs::write(
            tag_dir.join("is_projectile.json"),
            r#"{"values":["minecraft:arrow"]}"#,
        )
        .unwrap();
        let tables = root.join("data/test/loot_table");
        std::fs::create_dir_all(&tables).unwrap();
        let cases = [
            (
                serde_json::json!(["minecraft:arrow", "minecraft:in_fire"]),
                true,
                true,
            ),
            (
                serde_json::json!(["minecraft:arrow", "minecraft:in_fire"]),
                false,
                false,
            ),
            (
                serde_json::json!(["minecraft:fall", "minecraft:in_fire"]),
                false,
                true,
            ),
            (serde_json::json!("arrow"), true, true),
            (serde_json::json!("minecraft:arrow"), true, true),
            (serde_json::json!("minecraft:fall"), false, true),
            (serde_json::json!("#minecraft:is_projectile"), true, true),
            (serde_json::json!("#is_projectile"), true, true),
            (serde_json::json!("#minecraft:is_projectile"), false, false),
        ];
        for (i, (id, expected, _)) in cases.iter().enumerate() {
            let table = serde_json::json!({
                "pools": [{"rolls": 1, "condition": [{
                    "type": "minecraft:damage_source_properties",
                    "predicate": {"tags": [{"id": id, "expected": expected}]}
                }], "entries": [{"type": "minecraft:item", "name": "minecraft:apple"}]}]
            });
            std::fs::write(tables.join(format!("damage_{i}.json")), table.to_string()).unwrap();
        }
        let data = load_test_loot(&root);
        let _ = std::fs::remove_dir_all(&root);
        let params = EntityLootParams {
            this: LootEntity::new("minecraft:pig"),
            damage: Some(LootDamage {
                kind: "minecraft:arrow".into(),
                source: None,
                direct: None,
                is_direct: Some(true),
            }),
            ..Default::default()
        };
        for (i, (id, expected, want)) in cases.iter().enumerate() {
            let mut rng = LegacyRandom::new(7);
            let dropped = data.roll_entity(&format!("test:damage_{i}"), &mut rng, &params);
            assert_eq!(
                dropped.len(),
                usize::from(*want),
                "{id}, expected {expected}"
            );
        }
    }

    #[test]
    fn damage_source_is_direct_checks_entity_identity() {
        let root =
            std::env::temp_dir().join(format!("loot-damage-is-direct-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let files = [
            ("items.json", r#"{"minecraft:apple": {}}"#),
            (
                "data/test/loot_table/direct_check.json",
                r#"{"pools":[{"rolls":1,"condition":[{"type":"minecraft:damage_source_properties","predicate":{"is_direct":true}}],"entries":[{"type":"minecraft:item","name":"minecraft:apple"}]}]}"#,
            ),
        ];
        write_test_pack(&root, &files);
        let data = load_test_loot(&root);
        let _ = std::fs::remove_dir_all(&root);
        let roll = |damage: LootDamage| {
            let params = EntityLootParams {
                this: LootEntity::new("minecraft:pig"),
                damage: Some(damage),
                ..Default::default()
            };
            let mut rng = horizon_core::random::LegacyRandom::new(7);
            data.roll_entity("test:direct_check", &mut rng, &params)
        };
        // Two distinct entities of the same type are NOT direct.
        assert!(
            roll(LootDamage {
                kind: "minecraft:mob_attack".into(),
                source: Some(LootEntity::new("minecraft:zombie")),
                direct: Some(LootEntity::new("minecraft:zombie")),
                is_direct: Some(false),
            })
            .is_empty()
        );
        // Same entity IS direct.
        assert_eq!(
            roll(LootDamage {
                kind: "minecraft:mob_attack".into(),
                source: Some(LootEntity::new("minecraft:zombie")),
                direct: Some(LootEntity::new("minecraft:zombie")),
                is_direct: Some(true),
            })
            .len(),
            1
        );
        // Two absent entities count as direct.
        assert_eq!(
            roll(LootDamage {
                kind: "minecraft:generic".into(),
                source: None,
                direct: None,
                is_direct: Some(true),
            })
            .len(),
            1
        );
    }
}

impl LootData {
    /// `EntityPredicate.matches`: the existing pure matcher shared by loot contexts.
    pub fn entity_matches(&self, p: &Value, e: Option<&LootEntity>) -> bool {
        let place = current_native_loot_place();
        self.entity_matches_at(p, e, place.as_deref())
    }

    /// `EntityPredicate.matches(level, position, entity)` as
    /// `LootItemEntityPropertyCondition.test` calls it: `place` is the
    /// roll's captured place (its level and ORIGIN). A sub-predicate whose
    /// facts the place or the entity capture does not hold fails, as
    /// vanilla's fail without a level or an origin; it is never taken as
    /// unconstrained.
    pub fn entity_matches_at(
        &self,
        p: &Value,
        e: Option<&LootEntity>,
        place: Option<&LootPlace>,
    ) -> bool {
        let Some(e) = e else { return false };
        let Some(parts) = p.as_object() else {
            return true;
        };
        let data = self;
        parts.iter().all(|(key, v)| match key.as_str() {
            "minecraft:entity_type" => data.holder_set("entity_type", v).contains(&e.kind),
            "minecraft:flags" => v.as_object().into_iter().flatten().all(|(flag, want)| {
                let want = want.as_bool().unwrap_or(false);
                match flag.as_str() {
                    "is_on_fire" => e.on_fire == want,
                    // EntityFlagsPredicate: only living entities have an age.
                    "is_baby" => !e.living || e.baby == want,
                    "is_fall_flying" => !e.living || !want,
                    _ => !want,
                }
            }),
            "minecraft:equipment" => {
                e.living
                    && v.as_object().into_iter().flatten().all(|(slot, item)| {
                        e.item(slot)
                            .is_some_and(|stack| self.item_matches(item, stack))
                    })
            }
            // SlotsPredicate (EntitySlotsPredicate): every range must have an
            // item matching its predicate.
            "minecraft:slots" => v.as_object().into_iter().flatten().all(|(range, item)| {
                slot_range_equipment(range).iter().any(|slot| {
                    e.item(slot)
                        .is_some_and(|stack| self.item_matches(item, stack))
                })
            }),
            "minecraft:components" => v.as_object().into_iter().flatten().all(|(c, want)| match c
                .as_str()
            {
                "minecraft:sheep/color" => e
                    .sheep
                    .as_ref()
                    .is_some_and(|(color, _)| want.as_str() == Some(color)),
                "minecraft:frog/variant" => {
                    e.frog_variant.is_some() && want.as_str() == e.frog_variant.as_deref()
                }
                "minecraft:chicken/variant" => {
                    e.chicken_variant.is_some() && want.as_str() == e.chicken_variant.as_deref()
                }
                _ => false,
            }),
            "minecraft:type_specific/sheep" => e
                .sheep
                .as_ref()
                .is_some_and(|(_, sheared)| v["sheared"].as_bool().is_none_or(|w| w == *sheared)),
            "minecraft:type_specific/cube_mob" => {
                e.cube_size.is_some_and(|size| int_bounds(&v["size"], size))
            }
            // RaiderPredicate.matches: both fields default to false.
            "minecraft:type_specific/raider" => e.captain.is_some_and(|captain| {
                e.has_raid == v["has_raid"].as_bool().unwrap_or(false)
                    && captain == v["is_captain"].as_bool().unwrap_or(false)
            }),
            // DistanceToPlayerPredicate.matches: ORIGIN against the entity,
            // false without an origin (`position == null` in vanilla).
            "minecraft:distance" => match (place.and_then(|p| p.origin), e.position) {
                (Some(from), Some(at)) => {
                    let d = [from[0] - at[0], from[1] - at[1], from[2] - at[2]];
                    bounds_f(&v["x"], d[0].abs())
                        && bounds_f(&v["y"], d[1].abs())
                        && bounds_f(&v["z"], d[2].abs())
                        && bounds_f(&v["horizontal"], (d[0] * d[0] + d[2] * d[2]).sqrt())
                        && bounds_f(
                            &v["absolute"],
                            (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt(),
                        )
                }
                _ => false,
            },
            // EntityLocationPredicate.matches: the location predicate at
            // the entity, on the roll's level. The place captured its
            // block facts at ORIGIN, so they stand for the entity's block
            // only in the entity's own block; elsewhere they are dropped
            // and a predicate naming them fails instead of reading the
            // origin's. Position and dimension read the entity and the
            // level either way.
            "minecraft:location" => match e.position {
                Some(at) => {
                    let mut here = place.cloned().unwrap_or_default();
                    let same_block = here
                        .origin
                        .is_some_and(|o| o.map(|c| c.floor()) == at.map(|c| c.floor()));
                    here.origin = Some(at);
                    if !same_block {
                        here.biome = None;
                        here.block = None;
                        here.light = None;
                        here.can_see_sky = None;
                        here.fluid = None;
                        here.fluid_captured = false;
                        here.smokey = None;
                        here.structures = None;
                    }
                    let condition = serde_json::json!({"predicate": v});
                    evaluate_location_check(&condition, Some(&here), None, &|registry, value| {
                        data.holder_set(registry, value)
                    })
                }
                None => false,
            },
            // PlayerPredicate.matches: a ServerPlayer first. The loot
            // capture holds none of its level, food, gamemode, stats,
            // recipes, advancements, looking-at or input facts, so a
            // predicate naming any of those fails closed, as the whole
            // arm did before; an empty one is the is-a-player test.
            "minecraft:type_specific/player" => {
                e.kind == "minecraft:player" && v.as_object().is_some_and(|o| o.is_empty())
            }
            // `EntityPartialComponentsPredicate.matches`: every listed
            // component predicate must hold against what `Entity.get`
            // supplies — `CUSTOM_NAME`, `CUSTOM_DATA`, and
            // `VILLAGER_VARIANT` on villagers. The rest name item
            // components, which `Entity.get` answers null for, so they
            // fail; an unprojected capture fails closed the same way.
            "minecraft:predicates" => v.as_object().into_iter().flatten().all(|(c, want)| {
                match c.as_str() {
                    // No registered predicate type: `Type.CODEC` resolves
                    // `custom_name` through its data-component-type arm to
                    // an `AnyValueType` on `CUSTOM_NAME`, whose codec is
                    // `MapCodec.unitCodec` — any map parses (contents
                    // dropped), a non-map is a parse error — and
                    // `AnyValue.matches` is presence only. So any map
                    // matches a named entity; a non-map never does.
                    "minecraft:custom_name" => {
                        want.as_object().is_some() && e.custom_name.is_some()
                    }
                    "minecraft:custom_data" => {
                        let data = match &e.custom_data {
                            Some(Tag::Compound(c)) => Some(c),
                            _ => None,
                        };
                        e.custom_data.is_some() && custom_data_matches(want, data)
                    }
                    "minecraft:villager/variant" => {
                        e.villager_variant.as_ref().is_some_and(|variant| {
                            // A bare id names the `minecraft` namespace.
                            data.holder_set("villager_type", want).iter().any(|id| {
                                if id.contains(':') {
                                    id == variant
                                } else {
                                    format!("minecraft:{id}") == *variant
                                }
                            })
                        })
                    }
                    _ => false,
                }
            }),
            "minecraft:vehicle" => self.entity_matches_at(v, e.vehicle.as_deref(), place),
            _ => false,
        })
    }
    /// `ItemPredicate.test`.
    pub fn item_matches(&self, p: &Value, stack: &LootStack) -> bool {
        p.is_null()
            || (p["items"].is_null() || self.item_in(stack.item(), &p["items"]))
                && json_tag(p).is_some_and(|p| matches_stack(self, &p, stack, 0))
    }
}

#[cfg(test)]
mod custom_data_predicate_tests {
    use super::*;

    const PATTERNS: [(&str, &str); 10] = [
        ("white", r#""{h:1b}""#),
        ("orange", r#""{h:1}""#),
        ("magenta", r#""{nested:{k:7}}""#),
        ("light_blue", r#""{entries:[{k:2b}]}""#),
        ("yellow", r#""{entries:[{k:2b},{k:1b}]}""#),
        ("lime", r#""{entries:[]}""#),
        ("pink", r#""{wide:9007199254740993L}""#),
        ("gray", r#""{wide:9007199254740992L}""#),
        ("light_gray", r#""{}""#),
        ("cyan", r#"{"h":1}"#),
    ];

    /// One pool per pattern: its wool, given `data` by `set_components`,
    /// doubled by `filtered` when the pattern matches. The wools doubled.
    fn doubled(data: Option<&str>) -> Vec<&'static str> {
        doubled_component(data.map(|s| Value::String(s.to_owned())))
    }

    fn doubled_component(data: Option<Value>) -> Vec<&'static str> {
        let set = data.as_ref().map_or(String::new(), |d| {
            let d = serde_json::to_string(d).unwrap();
            format!(r#"{{"type":"minecraft:set_components","components":{{"minecraft:custom_data":{d}}}}},"#)
        });
        let pools: Vec<String> = PATTERNS
            .iter()
            .map(|(wool, pattern)| {
                format!(
                    r#"{{"rolls":1,"entries":[{{"type":"minecraft:item","name":"minecraft:{wool}_wool","modifier":[{set}{{"type":"minecraft:filtered","item_filter":{{"items":"minecraft:{wool}_wool","predicates":{{"minecraft:custom_data":{pattern}}}}},"on_pass":{{"type":"minecraft:set_count","count":2}}}}]}}]}}"#
                )
            })
            .collect();
        // One directory per call: tests run in parallel, and two payloads of the same length shared one.
        static CALLS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let root = std::env::temp_dir().join(format!(
            "loot-custom-data-{}-{}",
            std::process::id(),
            CALLS.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&root);
        let dir = root.join("data/minecraft/loot_table");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("test.json"),
            format!(r#"{{"pools":[{}]}}"#, pools.join(",")),
        )
        .unwrap();
        std::fs::write(root.join("items.json"), "{}").unwrap();
        let loot = load_test_loot(&root);
        let _ = std::fs::remove_dir_all(&root);
        let drops = loot.roll("minecraft:test", &mut LegacyRandom::new(1), 0.0, None, None);
        assert_eq!(drops.len(), PATTERNS.len());
        PATTERNS
            .iter()
            .zip(&drops)
            .filter(|(_, stack)| stack.count == 2)
            .map(|((wool, _), _)| *wool)
            .collect()
    }

    /// What vanilla 26.3 doubles for the same tables (an entity table rolled
    /// by `loot give @s kill`, VanillaCommandExecOracle, #12196): a typed NBT
    /// subset (`NbtUtils.compareNbt`), lists matched element by element, no
    /// custom data read as `{}`, and a JSON pattern's whole numbers as bytes.
    #[test]
    fn object_custom_data_keeps_json_ops_numeric_typing() {
        // JsonOps→NbtOps narrows 1 to Byte, unchanged from json_to_tag.
        // The int-only orange predicate must not match this object.
        assert_eq!(
            doubled_component(Some(serde_json::json!({"h": 1}))),
            ["white", "light_gray", "cyan"]
        );
    }

    #[test]
    fn data_file_custom_data_snbt_matches_a_nonempty_predicate() {
        // doubled writes and loads a real loot-table data file, including
        // set_components followed by filtered, rather than calling the matcher.
        assert_eq!(doubled(Some("{nested:{k:7}}")), ["magenta", "light_gray"]);
    }

    #[test]
    fn filtered_matches_custom_data_as_vanilla() {
        let rich = r#"{h:1b,nested:{k:7,extra:9},entries:[{k:1b,extra:2b},{k:2b}],wide:9007199254740993L,spare:"keep"}"#;
        assert_eq!(
            doubled(Some(rich)),
            [
                "white",
                "magenta",
                "light_blue",
                "yellow",
                "pink",
                "light_gray",
                "cyan"
            ]
        );
        assert_eq!(doubled(Some("{h:2b}")), ["light_gray"]);
        assert_eq!(doubled(Some("{h:1}")), ["orange", "light_gray"]);
        assert_eq!(doubled(Some("{entries:[]}")), ["lime", "light_gray"]);
        assert_eq!(doubled(None), ["light_gray"]);
    }
}

#[cfg(test)]
#[path = "loot_fill_tests.rs"]
mod fill_tests;

#[cfg(test)]
#[path = "loot/modifiers_tests.rs"]
mod modifiers_tests;

#[cfg(test)]
#[path = "loot/entity_scores_tests.rs"]
mod entity_scores_tests;

#[cfg(test)]
mod slots_predicate_tests {
    use super::*;

    /// A one-pool table whose stone entry asks for `predicate` on `this`.
    fn table(name: &str, predicate: &str) -> LootData {
        let root = std::env::temp_dir().join(format!("loot-slots-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let dir = root.join("data/minecraft/loot_table");
        fs::create_dir_all(&dir).unwrap();
        let json = format!(
            r#"{{"pools":[{{"rolls":1,"entries":[{{"type":"minecraft:item","name":"minecraft:stone",
                "condition":{{"type":"minecraft:entity_properties","entity":"this","predicate":{predicate}}}}}]}}]}}"#
        );
        fs::write(dir.join("test.json"), json).unwrap();
        fs::write(root.join("items.json"), "{}").unwrap();
        let data = load_test_loot(&root);
        let _ = fs::remove_dir_all(&root);
        data
    }

    fn drops(data: &LootData, this: LootEntity) -> bool {
        let params = EntityLootParams {
            this,
            ..Default::default()
        };
        !data
            .roll_entity("minecraft:test", &mut LegacyRandom::new(1), &params)
            .is_empty()
    }

    /// `SlotsPredicate` (the `minecraft:slots` entity predicate): every
    /// range must hold an item matching its predicate, so a worn diamond
    /// sword satisfies `weapon.mainhand` and an empty head fails
    /// `armor.head`.
    #[test]
    fn a_slot_range_matches_its_equipment() {
        let mut this = LootEntity::new("minecraft:zombie");
        this.equipment = vec![(
            "mainhand".to_owned(),
            LootStack::new("minecraft:diamond_sword"),
        )];
        let sword = table(
            "sword",
            r#"{"minecraft:slots":{"weapon.mainhand":{"items":"minecraft:diamond_sword"}}}"#,
        );
        assert!(drops(&sword, this.clone()));
        let axe = table(
            "axe",
            r#"{"minecraft:slots":{"weapon.mainhand":{"items":"minecraft:diamond_axe"}}}"#,
        );
        assert!(!drops(&axe, this.clone()));
        let helmet = table(
            "helmet",
            r#"{"minecraft:slots":{"armor.head":{"items":"minecraft:diamond_helmet"}}}"#,
        );
        assert!(!drops(&helmet, this));
    }
}

#[cfg(test)]
mod entity_place_tests {
    use super::*;

    fn data(tag: &str) -> LootData {
        let root =
            std::env::temp_dir().join(format!("loot-entity-place-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("data/minecraft/loot_table")).unwrap();
        fs::write(root.join("items.json"), "{}").unwrap();
        let data = load_test_loot(&root);
        let _ = fs::remove_dir_all(&root);
        data
    }

    fn placed_entity(kind: &str) -> LootEntity {
        let mut e = LootEntity::new(kind);
        e.position = Some([0.5, 64.0, 0.5]);
        e
    }

    fn place(origin: [f64; 3], dimension: &str) -> LootPlace {
        LootPlace {
            origin: Some(origin),
            level: Some(LootLevel {
                dimension: dimension.to_owned(),
                ..LootLevel::default()
            }),
            ..LootPlace::default()
        }
    }

    /// `EntityPredicate.matches(level, ORIGIN, entity)` as a loot roll
    /// calls it: `distance` reads ORIGIN against the entity, `location`
    /// reads the entity on the roll's level, and an empty `player`
    /// sub-predicate is the is-a-player test. Without the place facts
    /// they fail, as vanilla's do without a level or an origin.
    #[test]
    fn distance_location_and_player_read_the_place() {
        let data = data("place");
        let player = placed_entity("minecraft:player");
        let near = place([0.5, 64.0, 0.5], "minecraft:overworld");
        let far = place([10.5, 64.0, 0.5], "minecraft:overworld");
        let matches = |p: &Value, e: &LootEntity, place: Option<&LootPlace>| {
            data.entity_matches_at(p, Some(e), place)
        };
        let dist = serde_json::json!({"minecraft:distance": {"absolute": {"max": 1.0}}});
        assert!(matches(&dist, &player, Some(&near)));
        assert!(!matches(&dist, &player, Some(&far)));
        assert!(!matches(&dist, &player, None));
        // The bound itself is inclusive, on either side of it.
        let edge = place([1.5, 64.0, 0.5], "minecraft:overworld");
        let exact = serde_json::json!({"minecraft:distance": {
            "absolute": {"min": 1.0, "max": 1.0}}});
        assert!(matches(&exact, &player, Some(&edge)));
        let inside = serde_json::json!({"minecraft:distance": {
            "absolute": {"max": 0.5}}});
        assert!(!matches(&inside, &player, Some(&edge)));

        let loc = serde_json::json!({"minecraft:location": {
            "dimension": "minecraft:overworld", "position": {"y": 64.0}}});
        assert!(matches(&loc, &player, Some(&near)));
        let nether = place([0.5, 64.0, 0.5], "minecraft:the_nether");
        assert!(!matches(&loc, &player, Some(&nether)));
        let pos_only = serde_json::json!({"minecraft:location": {
            "position": {"y": {"min": 63.0, "max": 65.0}}}});
        assert!(matches(&pos_only, &player, None));
        let mut no_pos = placed_entity("minecraft:player");
        no_pos.position = None;
        assert!(!matches(&pos_only, &no_pos, None));

        let is_player = serde_json::json!({"minecraft:type_specific/player": {}});
        assert!(matches(&is_player, &player, Some(&near)));
        assert!(!matches(
            &is_player,
            &placed_entity("minecraft:zombie"),
            Some(&near)
        ));

        // Block facts captured at ORIGIN stand for the entity's block only
        // in that same block: a block predicate passes there and fails
        // across blocks, instead of reading the origin's block.
        let mut stone = place([0.5, 64.0, 0.5], "minecraft:overworld");
        stone.block = Some(LootBlockState {
            name: "minecraft:stone".to_owned(),
            properties: crate::chunk::BlockProperties::new(),
        });
        let at_stone = serde_json::json!({"minecraft:location": {
            "block": {"blocks": "minecraft:stone"}}});
        assert!(matches(&at_stone, &player, Some(&stone)));
        let mut far_stone = place([10.5, 64.0, 0.5], "minecraft:overworld");
        far_stone.block = stone.block.clone();
        assert!(!matches(&at_stone, &player, Some(&far_stone)));

        // `flags` reads the captured fire state both ways.
        let mut burning = placed_entity("minecraft:player");
        burning.on_fire = true;
        let on_fire = serde_json::json!({"minecraft:flags": {"is_on_fire": true}});
        let not_on_fire = serde_json::json!({"minecraft:flags": {"is_on_fire": false}});
        assert!(matches(&on_fire, &burning, Some(&near)));
        assert!(!matches(&not_on_fire, &burning, Some(&near)));
        assert!(matches(&not_on_fire, &player, Some(&near)));
        assert!(!matches(&on_fire, &player, Some(&near)));
    }

    /// `EntityLocationPredicate`'s fluid is `FluidPredicate` at the
    /// entity. The place captured its fluid at ORIGIN, so it stands only
    /// in the entity's own block: there a captured empty fluid passes an
    /// empty fluids set and captured water does not. In another block,
    /// or with no place, the fluid is uncaptured and fails closed even
    /// against `minecraft:empty` — uncaptured is not the empty fluid.
    #[test]
    fn location_fluid_fails_closed_without_a_capture_at_the_entity() {
        let data = data("fluid");
        let player = placed_entity("minecraft:player");
        let wants_empty = serde_json::json!({"minecraft:location": {
            "fluid": {"fluids": "minecraft:empty"}}});
        let mut same = place([0.5, 64.0, 0.5], "minecraft:overworld");
        same.fluid = Some("minecraft:empty".to_owned());
        assert!(data.entity_matches_at(&wants_empty, Some(&player), Some(&same)));
        same.fluid = Some("minecraft:water".to_owned());
        assert!(!data.entity_matches_at(&wants_empty, Some(&player), Some(&same)));

        let mut far = place([10.5, 64.0, 0.5], "minecraft:overworld");
        far.fluid = Some("minecraft:empty".to_owned());
        assert!(!data.entity_matches_at(&wants_empty, Some(&player), Some(&far)));
        assert!(!data.entity_matches_at(&wants_empty, Some(&player), None));
    }

    /// `EntityPartialComponentsPredicate.matches` in a loot entity
    /// condition: `custom_name` is an `AnyValue` — the unit codec takes
    /// any map (contents dropped) and rejects a non-map, and matching is
    /// presence only; `custom_data` the typed subset, and
    /// `villager/variant` the holder set; an unnamed entity, a non-map
    /// name value, a mismatch, and an item component all fail.
    #[test]
    fn predicates_read_custom_name_custom_data_and_villager_variant() {
        let data = data("partials");
        let ask = |p: &Value, e: &LootEntity| data.entity_matches_at(p, Some(e), None);
        let named = |inner: Value| serde_json::json!({"minecraft:predicates": inner});
        let mut zombie = placed_entity("minecraft:zombie");
        assert!(!ask(
            &named(serde_json::json!({"minecraft:custom_name": {}})),
            &zombie
        ));
        zombie.custom_name = Some(Tag::String("Bob".into()));
        assert!(ask(
            &named(serde_json::json!({"minecraft:custom_name": {}})),
            &zombie
        ));
        assert!(ask(
            &named(serde_json::json!({"minecraft:custom_name": {"text": "Alice"}})),
            &zombie
        ));
        assert!(!ask(
            &named(serde_json::json!({"minecraft:custom_name": "Bob"})),
            &zombie
        ));
        assert!(!ask(
            &named(serde_json::json!({"minecraft:custom_name": ["Bob"]})),
            &zombie
        ));
        zombie.custom_data = Some(horizon_core::nbt::parse_snbt("{h:1b}").unwrap().0);
        assert!(ask(
            &named(serde_json::json!({"minecraft:custom_data": "{h:1b}"})),
            &zombie
        ));
        assert!(!ask(
            &named(serde_json::json!({"minecraft:custom_data": "{h:2b}"})),
            &zombie
        ));
        assert!(!ask(
            &named(serde_json::json!({"minecraft:damage": {"damage": {"min": 0}}})),
            &zombie
        ));
        let mut villager = placed_entity("minecraft:villager");
        villager.villager_variant = Some("minecraft:taiga".to_owned());
        assert!(ask(
            &named(serde_json::json!({"minecraft:villager/variant": "minecraft:taiga"})),
            &villager
        ));
        // A bare variant id names the `minecraft` namespace.
        assert!(ask(
            &named(serde_json::json!({"minecraft:villager/variant": "taiga"})),
            &villager
        ));
        assert!(!ask(
            &named(serde_json::json!({"minecraft:villager/variant": "minecraft:desert"})),
            &villager
        ));
    }
}

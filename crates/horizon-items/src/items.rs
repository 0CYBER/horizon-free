//! Items from vanilla's default-component reports, block<->item mapping,
//! tool mining rules and block loot tables (`LootTable`/`LootPool` semantics
//! for the condition, entry and modifier types used by block drops).
#[path = "ingredient_defaults.rs"]
mod ingredient_defaults;
#[path = "loot_functions.rs"]
mod loot_functions;
#[path = "loot_query.rs"]
mod loot_query;
use crate::{Result, blocks::BlockFacts};
use horizon_core::identifier::full;
use horizon_core::random::{LegacyRandom, RandomSource};
use horizon_world::registry::{BlockRegistry, BlockStateId};
use horizon_world::{
    item_defaults::ItemDefaults,
    loot::{MAX_LOOT_LEVEL, PackOverlay},
};
pub use loot_functions::{
    has_pending_map, holds_pending_map, put_pending_map, take_pending_map, take_shared_map,
};
use serde_json::Value;
use std::{
    collections::{HashMap, HashSet},
    fs,
    path::Path,
    sync::Arc,
};

mod loot_conditions;

mod consumable;
mod loader;
mod loot;
mod loot_eval;
mod loot_modifiers;
mod tags;
mod tool;

#[cfg(test)]
use consumable::{consume_effect_spec, json_flag};
pub use consumable::{parse_consumable, parse_consume_effect, parse_death_effects};
#[cfg(test)]
use loader::{load_instruments, load_songs};
use loot::{custom_data_tags, split_stack};
pub(crate) use loot_eval::effect_chance;
use loot_eval::{BLOCK_STATE, LootContext, NESTED_ROLLS};
pub use loot_eval::{int_provider, int_provider_with};
#[cfg(test)]
use loot_modifiers::mod_function;
use loot_modifiers::{apply_loot, loot_namespaced, loot_of, without_nulls};
pub use tags::{
    fluid_tag_list, load_tag_definitions, load_tag_definitions_with, load_tag_lists, load_tags,
};
pub(crate) use tags::{load_tag_lists_matching, tag_sets};

#[derive(Clone, Debug, PartialEq)]
pub struct ConsumeEffectSpec {
    pub id: String,
    pub duration: i32,
    pub amplifier: i32,
    /// `MobEffectInstance`'s `ambient` (default false) and `show_particles` (default true).
    pub ambient: bool,
    pub show_particles: bool,
    /// `show_icon`, which defaults to `show_particles`.
    pub show_icon: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub enum ConsumeEffect {
    ApplyEffects {
        effects: Vec<ConsumeEffectSpec>,
        probability: f32,
    },
    ClearAllEffects,
    RemoveEffects(Vec<String>),
    /// `TeleportRandomlyConsumeEffect`.
    TeleportRandomly(horizon_world::teleport_consume::TeleportConsume),
    PlaySound(String),
    /// A mod's own kind, kept as the file wrote it (the loader used to drop
    /// it silently): the game hands it to `native_consume_effect`.
    Native {
        kind: String,
        data: Arc<horizon_core::nbt::Tag>,
    },
}

/// Typed consumable shared by item prototypes and stack component patches.
pub type ItemConsumable = horizon_world::consumable::Consumable<String, ConsumeEffect>;

/// The registries whose tags a mod can list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TagRegistry {
    Block,
    Item,
    Fluid,
}

/// What a roll asks when its table reads an enchantment level: given the
/// roll's random, the enchantment and the level, the level to use. The random
/// is the roll's own, so whoever answers can keep draws made meanwhile in order.
pub type LootLevels<'a, R> = dyn Fn(&mut R, &str, u32) -> u32 + 'a;
/// The game's say on an enchantment level a block's table reads: the
/// enchantment and the tool's level in, the level to use out. A block's
/// listeners make no draws, so the roll's random isn't theirs.
pub type BlockLootLevels<'a> = dyn Fn(&str, u32) -> u32 + 'a;
/// What a block's table rolls with, beside the block (`LootParams` as
/// `BlockState.getDrops` is given them).
#[derive(Clone, Copy, Default)]
pub struct BlockLootRoll<'a> {
    /// Answers a `location_check` from the level, None for one it does not
    /// cover. The game's rolls bind it; a roll without a level has none.
    pub location: Option<&'a dyn Fn(&Value) -> Option<bool>>,
    /// Retain emitted empty slots for command replacement output.
    pub keep_empty: bool,
    /// `LootContextParams.TOOL`; none is the empty stack.
    pub held: Option<&'a ItemStack>,
    /// What the `minecraft:dynamic` entries become
    /// (`LootParams.withDynamicDrop`: a decorated pot's sherds).
    pub dynamic: &'a [ItemStack],
    /// `LootContextParams.EXPLOSION_RADIUS`: the radius of an explosion that
    /// decays drops (`DESTROY_WITH_DECAY`).
    pub explosion: Option<f32>,
    /// `LootContextParams.THIS_ENTITY` is set (a player broke the block).
    pub breaker: bool,
    /// Asked at each level `ApplyBonusCount` and `BonusLevelTableCondition`
    /// read, in the roll's order; none keeps the tool's.
    pub levels: Option<&'a BlockLootLevels<'a>>,
}
type EntityTarget<'a> = (
    &'a horizon_world::loot::LootEntity,
    &'a dyn Fn(&Value, &horizon_world::loot::LootEntity) -> bool,
);
/// Parameters of a named item table. A missing block stays absent even when
/// the level at the origin has been captured for `location_check`.
#[derive(Clone, Copy, Default)]
pub struct LootTableRoll<'a> {
    /// TOOL, including the tool's component patch.
    pub held: Option<&'a ItemStack>,
    /// BLOCK_STATE, independent of the block at ORIGIN.
    pub block: Option<&'a horizon_world::chunk::BlockState>,
    /// LootParams.getLuck for bonus rolls and entry quality.
    pub luck: f32,
    /// EXPLOSION_RADIUS for explosion survival and decay.
    pub explosion_radius: Option<f32>,
    /// A caller with only the presence of THIS_ENTITY and no predicate facts.
    pub this_entity: bool,
    /// THIS_ENTITY and the matcher that tests its predicates.
    pub this: Option<EntityTarget<'a>>,
    /// TARGET_ENTITY of an interaction.
    pub target: Option<EntityTarget<'a>>,
    /// INTERACTING_ENTITY of an interaction.
    pub interacting: Option<EntityTarget<'a>>,
    /// Whether a player is credited for a kill.
    pub killed_by_player: bool,
    /// An optional level reader, including an explicit refusal when there is no ORIGIN.
    pub location: Option<&'a dyn Fn(&Value) -> Option<bool>>,
    /// Retain emitted empty slots for command replacement output.
    pub keep_empty: bool,
}

/// A fire starter's use sound: `SoundEvents.FIRECHARGE_USE` or
/// `FLINTANDSTEEL_USE`.
pub fn fire_starter_sound(fire_charge: bool) -> &'static str {
    if fire_charge {
        "minecraft:item.firecharge.use"
    } else {
        "minecraft:item.flintandsteel.use"
    }
}

/// The pitch of a fire starter's use sound, from the level's random:
/// `FlintAndSteelItem.useOn`'s `nextFloat() * 0.4 + 0.8`, or
/// `FireChargeItem.playSound`'s `(nextFloat() - nextFloat()) * 0.2 + 1.0`.
pub fn fire_starter_pitch(fire_charge: bool, random: &mut impl RandomSource) -> f32 {
    if fire_charge {
        (random.next_float() - random.next_float()) * 0.2 + 1.0
    } else {
        random.next_float() * 0.4 + 0.8
    }
}

#[derive(Clone, Debug)]
pub struct ToolRule {
    pub blocks: Vec<String>,
    pub speed: Option<f32>,
    pub correct: Option<bool>,
}

#[derive(Clone, Debug, Default)]
pub struct ItemInfo {
    pub id: Arc<str>,
    pub max_stack: u32,
    pub max_damage: u32,
    /// Prototype damage, cached when default components are loaded.
    pub damage: i32,
    pub block: Option<BlockStateId>,
    /// `Block.byItem(item) instanceof ShulkerBoxBlock`: such an item never goes
    /// inside a container item, whatever its id.
    pub places_shulker_box: bool,
    pub tool: Vec<ToolRule>,
    pub tool_default_speed: f32,
    /// The `tool` component's `damage_per_block`, when the item has the
    /// component (a mace or trident has one without rules).
    pub tool_damage_per_block: Option<u32>,
    /// `tool.can_destroy_blocks_in_creative` (defaults to true).
    pub can_destroy_blocks_in_creative: bool,
    pub food: Option<(u32, f32)>,
    pub can_always_eat: bool,
    /// `consumable`: its timing, sound, particles and `on_consume_effects`.
    pub consumable: Option<horizon_world::consumable::Consumable<String, ConsumeEffect>>,
    /// Death protection effects decoded at definition load.
    pub death_protection: Option<Vec<ConsumeEffect>>,
    /// Kinetic pose timing decoded once from the shared item prototype.
    pub kinetic_timing: Option<crate::kinetic_weapon::UseTiming>,
    /// `use_remainder`: what a finished use leaves (`UseRemainder`).
    pub use_remainder: Option<String>,
    /// `use_cooldown`: the cooldown a use starts (`UseCooldown`).
    pub use_cooldown: Option<crate::cooldowns::UseCooldown>,
    pub model: String,
    /// `tooltip_style`: the default tooltip background and frame style identifier.
    pub tooltip_style: Option<String>,
    /// `tooltip_display`: which tooltip lines the item hides by default.
    pub tooltip_display: Option<horizon_core::nbt::Tag>,
    /// Main-hand `attack_damage` / `attack_speed` modifier amounts.
    pub attack_damage: f32,
    pub attack_speed: f32,
    /// `cooking_fuel`: burn-time and speed-multiplier provider references.
    pub fuel: Option<(Value, Value)>,
    /// `brewing_fuel`: uses and speed-multiplier provider references.
    pub brewing_fuel: Option<(Value, Value)>,
    /// `compostable.layers`: the layers provider (`ComposterBlock.addLayer`).
    pub compostable: Option<Value>,
    /// Item left behind after crafting/fuel use (e.g. bucket).
    pub remainder: Option<String>,
    /// `equippable.slot` (head, chest, legs, feet, ...).
    pub equip_slot: Option<String>,
    /// `equippable.asset_id`: the equipment asset drawn when worn.
    pub equip_asset: Option<String>,
    /// Texture overlaid when worn in first person.
    pub equip_camera_overlay: Option<String>,
    /// All `attribute_modifiers`.
    pub modifiers: Vec<crate::item_data::ModifierRow>,
    /// `blocks_attacks` (shields).
    pub blocks_attacks: Option<BlocksAttacks>,
    /// The arm pose a mod item declares for a humanoid holding it (`arm_pose`).
    pub arm_pose: Option<horizon_core::arm_pose::ArmPose>,
    /// Shrink by one on the logical server after this many uninterrupted use ticks.
    pub shrink_after_ticks: Option<std::num::NonZeroU16>,
    /// `weapon.disable_blocking_for_seconds` (axes).
    pub disable_blocking_seconds: f32,
    /// `weapon.item_damage_per_attack`, when the item is a weapon.
    pub weapon_damage: Option<u32>,
    /// `villager_food.nutrition`: what a villager gets from eating it.
    pub villager_food: Option<i32>,
    /// `use_effects.speed_multiplier` (UseEffects.DEFAULT: 0.2).
    pub use_speed: f32,
    /// `use_effects.can_sprint` (default false): sprinting may start while the
    /// item is in use.
    pub can_sprint: bool,
    /// `use_effects.interact_vibrations` (default true).
    pub interact_vibrations: bool,
    /// `glider` (elytra).
    pub glider: bool,
    /// `equippable.swappable` and `equip_sound`.
    pub swappable: bool,
    /// `equippable.dispensable` (dispensers may put it on an entity).
    pub equip_dispensable: bool,
    /// `equippable.damage_on_hurt`: the item wears when its wearer is hurt
    /// (false for the elytra).
    pub equip_damage_on_hurt: bool,
    /// `equippable.allowed_entities` resolved to entity type ids; None allows all.
    pub equip_allowed: Option<HashSet<String>>,
    pub equip_sound: Option<String>,
    pub equip_on_interact: bool,
    /// `jukebox_playable`: the jukebox song it plays.
    pub jukebox_song: Option<String>,
    /// `crafting_remainder`: what stays in the grid when the item is used in a recipe.
    pub crafting_remainder: Option<String>,
    /// `dye`: the dye colour name (dyes, and anything else with the component).
    pub dye: Option<String>,
    /// `cushion/color`: the DyeColor name of a cushion item.
    pub cushion_color: Option<String>,
    /// `block_transformer`: the registry entry an axe, hoe or shovel uses on blocks.
    pub block_transformer: Option<String>,
    /// Has a default `bundle_contents` (the bundles, `BundleItem`).
    pub bundle: bool,
    pub components: Vec<String>,
    /// Default `minecraft:entity_data` from the item prototype (`items.json`).
    pub entity_data: Option<horizon_core::nbt::Tag>,
    /// Opaque native component defaults, keyed by their registered name.
    pub custom_components: std::collections::BTreeMap<String, horizon_core::nbt::Tag>,
    /// A content mod's item: the vanilla `template` it copies (`ItemInfo::is`).
    pub template: Option<Arc<str>>,
    /// `Item.requiredFeatures` (`ItemStack.isItemEnabled`); empty is vanilla default.
    pub required_features: Vec<String>,
}
impl ItemInfo {
    /// Whether this item is the vanilla item `vanilla`, or a content mod's item
    /// copied from it: what vanilla's `instanceof` on the item's class asks
    /// (a content item copies its template's class, as a NeoForge mod's
    /// `new FishingRodItem(...)` would).
    pub fn is(&self, vanilla: &str) -> bool {
        &*self.id == vanilla || self.template.as_deref() == Some(vanilla)
    }
}
/// `Item.Properties.craftRemainder` (not a data component, so not in the
/// default-component report): what an item leaves in the grid when crafted with.
pub const CRAFT_REMAINDERS: [(&str, &str); 5] = [
    ("minecraft:water_bucket", "minecraft:bucket"),
    ("minecraft:lava_bucket", "minecraft:bucket"),
    ("minecraft:milk_bucket", "minecraft:bucket"),
    ("minecraft:dragon_breath", "minecraft:glass_bottle"),
    ("minecraft:honey_bottle", "minecraft:glass_bottle"),
];
/// In a root built by `mod_content::build`: the content mods' items' crafting
/// remainders, by item. Other roots have none.
pub const MOD_CRAFT_REMAINDERS: &str = "horizon-mod-craft-remainders.json";
/// In a root built by `mod_content::build`: the content mods' items' vanilla
/// templates, by item (`ItemInfo::template`). Other roots have none.
pub const MOD_ITEM_TEMPLATES: &str = "horizon-mod-item-templates.json";
/// The mod items' declared arm poses (`arm_pose`): item id to the pose's name.
pub const MOD_ITEM_ARM_POSES: &str = "horizon-mod-item-arm-poses.json";
/// Mod item id to the duration of its server-side shrink action.
pub const MOD_ITEM_TIMED_SHRINK: &str = "horizon-mod-item-timed-shrink.json";
/// Explicit item-to-block mappings from content mods (not block drops).
pub const MOD_ITEM_BLOCKS: &str = "horizon-mod-item-blocks.json";
/// A reduction of `blocks_attacks.damage_reductions`.
#[derive(Clone, Debug)]
pub struct BlockReduction {
    pub horizontal_angle: f32,
    /// Damage type ids or `#tags`; None blocks every type.
    pub types: Option<Vec<String>>,
    pub base: f32,
    pub factor: f32,
}
/// The `blocks_attacks` component.
#[derive(Clone, Debug)]
pub struct BlocksAttacks {
    pub delay_seconds: f32,
    pub disable_scale: f32,
    pub reductions: Vec<BlockReduction>,
    /// item_damage: (threshold, base, factor)
    pub item_damage: (f32, f32, f32),
    /// `bypassed_by`: damage type ids and `#tags`, as `RegistryCodecs.holderSet` takes them.
    pub bypassed_by: Option<Vec<String>>,
    pub block_sound: Option<String>,
    pub disabled_sound: Option<String>,
}
/// A holder set's JSON forms: one id (or `#tag`), or a list of them
/// (`ExtraCodecs.compactListCodec`).
fn holder_set(v: &Value) -> Option<Vec<String>> {
    match v {
        Value::String(s) => Some(vec![s.clone()]),
        Value::Array(a) => Some(
            a.iter()
                .filter_map(|t| t.as_str().map(str::to_owned))
                .collect(),
        ),
        _ => None,
    }
}
/// `SoundEvent.CODEC`: an id, or the inline `{sound_id, range}`.
fn sound_event(v: &Value) -> Option<String> {
    match v {
        Value::String(s) => Some(s.clone()),
        Value::Object(o) => o.get("sound_id")?.as_str().map(str::to_owned),
        _ => None,
    }
}
impl BlocksAttacks {
    /// The `blocks_attacks` `stack` has (`ItemStack.get(DataComponents.BLOCKS_ATTACKS)`):
    /// its own component when it carries one (`/give @s diamond_sword[blocks_attacks={}]`,
    /// or a server's item), else its item's (`item`, a shield's). A
    /// `!minecraft:blocks_attacks` removal patch leaves the lookup empty, so
    /// the item's component does not come back.
    pub fn of_stack<'a>(
        stack: &ItemStack,
        item: Option<&'a ItemInfo>,
    ) -> Option<std::borrow::Cow<'a, Self>> {
        if !stack.carries_component(item, "minecraft:blocks_attacks") {
            return None;
        }
        if let Some(own) = stack
            .data()
            .and_then(|d| d.other("minecraft:blocks_attacks"))
        {
            let json = horizon_client_core::scoreboard::tag_to_json(own);
            return Self::parse(&json).map(std::borrow::Cow::Owned);
        }
        item?
            .blocks_attacks
            .as_ref()
            .map(std::borrow::Cow::Borrowed)
    }
    /// `blocks_attacks={}`: the codec's defaults, what a stack that only a mod's item
    /// ability makes block attacks (`shield_block`) blocks with.
    pub fn bare() -> &'static Self {
        static DEFAULT: std::sync::LazyLock<BlocksAttacks> = std::sync::LazyLock::new(|| {
            BlocksAttacks::parse(&Value::Object(Default::default())).expect("an object parses")
        });
        &DEFAULT
    }
    fn parse(v: &Value) -> Option<Self> {
        if !v.is_object() {
            return None;
        }
        let f = |v: &Value, d: f64| v.as_f64().unwrap_or(d) as f32;
        let reductions = match v["damage_reductions"].as_array() {
            Some(list) => list
                .iter()
                .map(|r| BlockReduction {
                    horizontal_angle: f(&r["horizontal_blocking_angle"], 90.0),
                    types: holder_set(&r["type"]),
                    base: f(&r["base"], 0.0),
                    factor: f(&r["factor"], 0.0),
                })
                .collect(),
            // BlocksAttacks.CODEC default: block everything within 90 degrees.
            None => vec![BlockReduction {
                horizontal_angle: 90.0,
                types: None,
                base: 0.0,
                factor: 1.0,
            }],
        };
        let d = &v["item_damage"];
        Some(Self {
            delay_seconds: f(&v["block_delay_seconds"], 0.0),
            disable_scale: f(&v["disable_cooldown_scale"], 1.0),
            reductions,
            item_damage: if d.is_object() {
                (
                    f(&d["threshold"], 1.0),
                    f(&d["base"], 0.0),
                    f(&d["factor"], 1.0),
                )
            } else {
                (1.0, 0.0, 1.0)
            },
            bypassed_by: holder_set(&v["bypassed_by"]),
            block_sound: sound_event(&v["block_sound"]),
            disabled_sound: sound_event(&v["disabled_sound"]),
        })
    }
}
#[derive(Clone)]
pub struct ItemStack {
    pub item: Arc<str>,
    pub count: u32,
    pub damage: u32,
    /// Components beyond count and damage (see `item_data`); None when default. Shared between a stack and its
    /// clones until one of them is written (`data_mut`, `Arc::make_mut`): a clone costs a count, and a stack
    /// compares equal to its clone by the pointer ([`ItemStack::same_extra`]).
    pub extra: Option<Arc<crate::item_data::StackData>>,
    /// Internal provenance metadata, independent of stack equality and components.
    pub stack_id: horizon_core::provenance::StackId,
}
impl std::fmt::Debug for ItemStack {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let mut stack = f.debug_struct("ItemStack");
        stack
            .field("item", &self.item)
            .field("count", &self.count)
            .field("damage", &self.damage)
            .field("extra", &self.extra);
        if self.stack_id.is_tracked() {
            stack.field("stack_id", &self.stack_id);
        }
        stack.finish()
    }
}
/// Field by field, with the components compared by pointer first. The provenance id is metadata and never
/// takes part.
impl PartialEq for ItemStack {
    fn eq(&self, other: &Self) -> bool {
        self.item == other.item
            && self.count == other.count
            && self.damage == other.damage
            && self.same_extra(other)
    }
}
impl ItemStack {
    /// Whether the two stacks' components are equal (both none, or equal `StackData`). Components that are the
    /// same allocation (a clone not written since) are equal without a look at them.
    pub fn same_extra(&self, other: &Self) -> bool {
        match (&self.extra, &other.extra) {
            (None, None) => true,
            (Some(a), Some(b)) => Arc::ptr_eq(a, b) || **a == **b,
            _ => false,
        }
    }
}
impl std::hash::Hash for ItemStack {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        std::hash::Hash::hash(&self.count, state);
        self.hash_item_and_components(state);
    }
}

#[derive(Clone)]
pub struct Items {
    /// Immutable item definitions shared by local and server tag views.
    pub items: Arc<HashMap<Arc<str>, ItemInfo>>,
    /// Shared Block.getItem snapshot, including blocks sharing another block's item.
    pub block_items: Arc<HashMap<String, String>>,
    /// Resolved `SuspiciousEffectHolder` lookup (vanilla flowers + mod blocks).
    pub stew_holders: Arc<crate::flowers::SuspiciousStewHolders>,
    /// Registry snapshot used to validate ingredient component payloads.
    pub component_registry: Arc<horizon_client_core::registries::Registries>,
    /// Loaded component prototypes for concrete ingredient predicates.
    pub component_defaults: Arc<HashMap<String, horizon_core::nbt::Compound>>,
    /// Default `minecraft:mob_visibility` by item id.
    mob_visibility: HashMap<Arc<str>, Arc<MobVisibility>>,
    pub order: Vec<Arc<str>>,
    /// The same items in item registry (network id) order, as vanilla lists
    /// them; sorted by name when the registry export is missing.
    pub registry_order: Vec<Arc<str>>,
    /// Block tag name (without '#') -> member block names.
    pub block_tags: HashMap<String, HashSet<String>>,
    pub item_tags: HashMap<String, HashSet<String>>,
    /// Fluid tag name -> member fluid names (`minecraft:water` holds `minecraft:water` and
    /// `minecraft:flowing_water`).
    pub fluid_tags: HashMap<String, HashSet<String>>,
    /// Registries published through `set_tags`, including those with no names.
    /// A client may receive the three registries in different updates.
    tag_registries: [bool; 3],
    /// Item tags in vanilla's order (`TagLoader`: file order, nested tags in
    /// place, first occurrence kept), the order `TagSlotDisplay` resolves.
    pub item_tag_order: HashMap<String, Vec<String>>,
    /// Block tags in the same order.
    pub block_tag_order: HashMap<String, Vec<String>>,
    /// Fluid tags in the same order.
    pub fluid_tag_order: HashMap<String, Vec<String>>,
    /// Potion tags in the same order: what `set_random_potion`'s
    /// `options` names.
    pub potion_tag_order: HashMap<String, Vec<String>>,
    /// Biome tags in the same order: what a `location_check`'s `biomes`
    /// `#tag` reads (`LocationPredicate.biomes`).
    pub biome_tag_order: HashMap<String, Vec<String>>,
    /// Structure tags in the same order: what a `location_check`'s
    /// `structures` `#tag` reads.
    pub structure_tag_order: HashMap<String, Vec<String>>,
    /// Entity type tag name -> member type ids, a world's data packs' over the game's own
    /// (`TagLoader.loadTagsForExistingRegistries`): what `Entity.is(TagKey)` reads.
    pub entity_type_tags: Arc<HashMap<String, HashSet<String>>>,
    /// Block entity type tag name -> member type ids, a world's data packs' over the game's
    /// own: what a mod listing a block entity type's tags reads.
    pub block_entity_type_tags: Arc<HashMap<String, HashSet<String>>>,
    /// Entity type tags in `TagLoader` order (nested tags expanded in place, first occurrence
    /// kept): the order `LootTags::members` reports.
    pub entity_type_tag_order: HashMap<String, Vec<String>>,
    /// Block entity type tags in the same order.
    pub block_entity_type_tag_order: HashMap<String, Vec<String>>,
    /// Whether the entity type tag table is authoritative. A remote client clears this when
    /// its server's tags did not name the registry.
    pub entity_type_tags_available: bool,
    /// Whether the block entity type tag table is authoritative.
    pub block_entity_type_tags_available: bool,
    loot: Arc<horizon_world::loot::LootTables>,
    shared_loot: loot_functions::SharedLoot,
    /// NeoForge global loot modifiers, in the order they apply.
    global_loot_modifiers: horizon_world::loot::GlobalLootModifiers,
    /// `Registries.PREDICATE`: what a table's string condition names, which a
    /// pack replaces or adds to (`LootItemCondition.CODEC`).
    predicates: Arc<HashMap<String, Value>>,
    /// The `jukebox_song` registry.
    pub songs: HashMap<String, Song>,
    /// The `instrument` registry (goat horns).
    pub instruments: HashMap<String, Instrument>,
    /// Instrument tags in `TagLoader` order (`regular_goat_horns` and friends):
    /// what `Goat.createHorn` picks a dropped horn's instrument from.
    pub instrument_tag_order: HashMap<String, Vec<String>>,
    /// The enchantment registry: loot functions enchant the items they roll
    /// (`EnchantWithLevelsFunction`, `EnchantRandomlyFunction`), and the
    /// station menus share this copy.
    pub enchantments: Arc<crate::enchant::Enchantments>,
}
impl Items {
    /// This table with a server's block, item, entity type and block entity type tags in
    /// place of its own (`ClientboundUpdateTagsPacket`): each tag's members in the order
    /// sent, which is `TagLoader`'s. `None` keeps this table's tags of that kind.
    pub fn with_tags(
        &self,
        block_tags: Option<HashMap<String, Vec<String>>>,
        item_tags: Option<HashMap<String, Vec<String>>>,
        entity_type_tags: Option<HashMap<String, Vec<String>>>,
        block_entity_type_tags: Option<HashMap<String, Vec<String>>>,
    ) -> Self {
        let mut items = self.clone();
        if let Some(tags) = block_tags {
            items.set_tags(TagRegistry::Block, tags);
        }
        if let Some(tags) = item_tags {
            items.set_tags(TagRegistry::Item, tags);
        }
        if let Some(tags) = entity_type_tags {
            items.entity_type_tags = Arc::new(
                tags.iter()
                    .map(|(name, members)| (name.clone(), members.iter().cloned().collect()))
                    .collect(),
            );
            items.entity_type_tag_order = tags;
            items.entity_type_tags_available = true;
        }
        if let Some(tags) = block_entity_type_tags {
            items.block_entity_type_tags = Arc::new(
                tags.iter()
                    .map(|(name, members)| (name.clone(), members.iter().cloned().collect()))
                    .collect(),
            );
            items.block_entity_type_tag_order = tags;
            items.block_entity_type_tags_available = true;
        }
        items
    }
}
/// A `JukeboxSong`.
#[derive(Clone, Debug)]
pub struct Song {
    pub sound: String,
    pub length_ticks: i64,
    pub comparator: i32,
    pub description: Value,
}
impl Song {
    /// `hasFinished`: the length plus one second.
    pub fn finished(&self, ticks: i64) -> bool {
        ticks >= self.length_ticks + 20
    }
}
/// An `Instrument`: what a goat horn plays.
#[derive(Clone, Debug)]
pub struct Instrument {
    pub sound: String,
    /// Seconds the horn stays up, and its cooldown.
    pub use_duration: f32,
    /// How far it carries, in blocks (`range / 16` is its volume).
    pub range: f32,
    /// Durability the horn loses each time it plays (`Instrument.durabilityDamage`).
    pub durability_damage: i32,
    /// `Instrument.description`: text component shown in the horn's tooltip.
    pub description: Option<Value>,
}
impl Instrument {
    /// `InstrumentItem.getUseDuration`: `Mth.floor(useDuration * 20)`.
    pub fn use_ticks(&self) -> i32 {
        instrument_use_ticks(self.use_duration)
    }
}
/// `InstrumentItem.getUseDuration`: floor after the float multiplication.
pub fn instrument_use_ticks(seconds: f32) -> i32 {
    (seconds * 20.0).floor() as i32
}
/// The id of a goat horn's instrument (`InstrumentItem.getInstrument`): the
/// stack's own `instrument` component, else the item's `ponder_goat_horn`.
/// None for an inline instrument (see `inline_instrument`).
pub fn instrument_id(stack: &ItemStack) -> Option<String> {
    if &*stack.item != "minecraft:goat_horn" {
        return None;
    }
    if stack
        .data()
        .is_some_and(|d| d.other("!minecraft:instrument").is_some())
    {
        return None;
    }
    match stack.data().and_then(|d| d.other("minecraft:instrument")) {
        Some(horizon_core::nbt::Tag::String(id)) => Some(id.to_string_lossy()),
        Some(horizon_core::nbt::Tag::Compound(_)) => None,
        _ => Some("minecraft:ponder_goat_horn".to_owned()),
    }
}
/// A goat horn's inline `instrument` component (`Instrument.CODEC` also
/// takes the instrument itself instead of a registry id).
pub fn inline_instrument(stack: &ItemStack) -> Option<&horizon_core::nbt::Tag> {
    if &*stack.item != "minecraft:goat_horn" {
        return None;
    }
    match stack.data().and_then(|d| d.other("minecraft:instrument")) {
        Some(tag @ horizon_core::nbt::Tag::Compound(_)) => Some(tag),
        _ => None,
    }
}
/// `Instrument.DIRECT_CODEC`: a `sound_event` that is an id or `{sound_id}`,
/// `use_duration`, `range` and `durability_damage`, clamped to 0 when negative
/// and 0 when the instrument leaves it out, as the built-in goat horn
/// instruments do.
pub fn parse_instrument(v: &Value) -> Instrument {
    let sound = match &v["sound_event"] {
        Value::String(s) => s.clone(),
        other => other["sound_id"].as_str().unwrap_or("").to_owned(),
    };
    Instrument {
        sound,
        use_duration: v["use_duration"].as_f64().unwrap_or(0.0) as f32,
        range: v["range"].as_f64().unwrap_or(0.0) as f32,
        durability_damage: v["durability_damage"]
            .as_i64()
            .unwrap_or(0)
            .clamp(0, i32::MAX as i64) as i32,
        description: v.get("description").cloned(),
    }
}
#[path = "condition_files.rs"]
mod condition_files;
pub(crate) use condition_files::data_files;

/// `MobVisibility`: entity types a worn item hides its wearer from, and the
/// factor `LivingEntity.getVisibilityPercent` multiplies by.
#[derive(Clone, Debug)]
pub struct MobVisibility {
    pub targeting: HashSet<String>,
    pub visibility: f32,
}

impl Items {
    /// Use the server's loaded loot-table snapshot for item and block drops.
    pub fn set_loot_tables(&mut self, tables: Arc<horizon_world::loot::LootTables>) {
        self.loot = tables;
    }
    /// Use the server's loaded global loot modifiers for item and block drops.
    pub fn set_global_loot_modifiers(
        &mut self,
        modifiers: horizon_world::loot::GlobalLootModifiers,
    ) {
        self.global_loot_modifiers = modifiers;
    }

    pub fn get(&self, id: &str) -> Option<&ItemInfo> {
        self.items.get(id)
    }
    /// `SuspiciousEffectHolder.tryGet(item)`: the suspicious stew effects
    /// supplied by `item`'s bound block (vanilla flowers and mod blocks).
    pub fn stew_effects(&self, item: &str) -> Option<&[(Arc<str>, i32)]> {
        self.stew_holders.get(item)
    }
    /// `item`'s `villager_food` nutrition (`DataComponents.VILLAGER_FOOD`) in
    /// this registry: 0 for an item without the component, `None` for an item
    /// the registry lacks.
    pub fn villager_food(&self, item: &str) -> Option<i32> {
        self.get(item).map(|i| i.villager_food.unwrap_or(0))
    }
    /// `stack.get(DataComponents.MOB_VISIBILITY)`: the stack's own component,
    /// else its item's unless the stack removes it.
    pub fn mob_visibility(&self, stack: &ItemStack) -> Option<Arc<MobVisibility>> {
        const ID: &str = "minecraft:mob_visibility";
        if let Some(data) = stack.data() {
            if let Some(own) = data.other(ID) {
                return crate::item_data::ingredient_components::mob_visibility(
                    own,
                    &self.entity_type_tags,
                )
                .map(Arc::new);
            }
            if crate::item_data::ingredient_components::removed(stack, ID) {
                return None;
            }
        }
        self.mob_visibility.get(&stack.item).cloned()
    }
    /// The instrument a goat horn plays: its `instrument` component's
    /// registry entry or inline instrument.
    pub fn instrument(&self, stack: &ItemStack) -> Option<Instrument> {
        if let Some(tag) = inline_instrument(stack) {
            return Some(parse_instrument(
                &horizon_client_core::scoreboard::tag_to_json(tag),
            ));
        }
        self.instruments.get(&instrument_id(stack)?).cloned()
    }
    /// A table with nothing in it: the tags a client was sent go in with `set_tags`.
    pub fn empty() -> Self {
        Self {
            items: Default::default(),
            block_items: Default::default(),
            stew_holders: Arc::new(crate::flowers::SuspiciousStewHolders::vanilla()),
            component_registry: Default::default(),
            component_defaults: Default::default(),
            mob_visibility: HashMap::new(),
            order: Vec::new(),
            registry_order: Vec::new(),
            block_tags: HashMap::new(),
            item_tags: HashMap::new(),
            fluid_tags: HashMap::new(),
            tag_registries: [false; 3],
            item_tag_order: HashMap::new(),
            block_tag_order: HashMap::new(),
            fluid_tag_order: HashMap::new(),
            biome_tag_order: HashMap::new(),
            structure_tag_order: HashMap::new(),
            potion_tag_order: HashMap::new(),
            shared_loot: Default::default(),
            entity_type_tags: Default::default(),
            entity_type_tag_order: HashMap::new(),
            entity_type_tags_available: true,
            block_entity_type_tags: Default::default(),
            block_entity_type_tag_order: HashMap::new(),
            block_entity_type_tags_available: true,
            loot: Default::default(),
            global_loot_modifiers: Default::default(),
            predicates: Default::default(),
            songs: HashMap::new(),
            instruments: HashMap::new(),
            instrument_tag_order: HashMap::new(),
            enchantments: Arc::new(crate::enchant::Enchantments::default()),
        }
    }
    /// An item table with only tags, for unit tests of item rules.
    #[cfg(any(test, feature = "test-support"))]
    pub fn for_tests(item_tags: HashMap<String, HashSet<String>>) -> Self {
        Self {
            tag_registries: [true; 3],
            item_tag_order: item_tags
                .iter()
                .map(|(k, v)| (k.clone(), v.iter().cloned().collect()))
                .collect(),
            item_tags,
            ..Self::empty()
        }
    }
    /// Whether the registry has supplied its tags, even if it supplied an empty set.
    pub fn has_tag_registry(&self, registry: TagRegistry) -> bool {
        self.tag_registries[registry as usize]
    }
    /// Replace one registry's tags with `tags`, each tag's members in order.
    pub fn set_tags(&mut self, registry: TagRegistry, tags: HashMap<String, Vec<String>>) {
        self.tag_registries[registry as usize] = true;
        let (sets, order) = match registry {
            TagRegistry::Block => (&mut self.block_tags, &mut self.block_tag_order),
            TagRegistry::Item => (&mut self.item_tags, &mut self.item_tag_order),
            TagRegistry::Fluid => (&mut self.fluid_tags, &mut self.fluid_tag_order),
        };
        *sets = tags
            .iter()
            .map(|(tag, members)| (tag.clone(), members.iter().cloned().collect()))
            .collect();
        *order = tags;
    }
    /// Whether `block` is in the block tag `tag` (`minecraft:fire`, no `#`).
    pub fn block_in_tag(&self, tag: &str, block: &str) -> bool {
        self.block_tags.get(tag).is_some_and(|s| s.contains(block))
    }
    /// Whether the entity type `entity` is in the entity type tag `tag` (`minecraft:undead`, no
    /// `#`): `EntityType.is(TagKey)`, with a world's data packs' tags.
    pub fn entity_type_in_tag(&self, tag: &str, entity: &str) -> bool {
        self.entity_type_tags
            .get(tag)
            .is_some_and(|s| s.contains(entity))
    }
    /// Whether `fluid` is in the fluid tag `tag` (`minecraft:water`, no `#`): `FluidState.is(TagKey)`.
    pub fn fluid_in_tag(&self, tag: &str, fluid: &str) -> bool {
        self.fluid_tags.get(tag).is_some_and(|s| s.contains(fluid))
    }
    /// A loaded tag's members in `TagLoader` order, or `None` for a tag that isn't loaded.
    pub fn tag_members(&self, registry: TagRegistry, tag: &str) -> Option<&[String]> {
        let order = match registry {
            TagRegistry::Block => &self.block_tag_order,
            TagRegistry::Item => &self.item_tag_order,
            TagRegistry::Fluid => &self.fluid_tag_order,
        };
        order.get(tag).map(Vec::as_slice)
    }
    /// Whether an item belongs to a loaded item tag.
    pub fn item_in_tag(&self, tag: &str, item: &str) -> bool {
        let normalized;
        let tag = if !tag.contains(':') || tag.starts_with(':') {
            normalized = format!("minecraft:{}", tag.strip_prefix(':').unwrap_or(tag));
            normalized.as_str()
        } else {
            tag
        };
        self.item_tags.get(tag).is_some_and(|s| s.contains(item))
    }
    fn block_matches(&self, spec: &str, block: &str) -> bool {
        match spec.strip_prefix('#') {
            Some(tag) => self.block_in_tag(&full(tag), block),
            None => full(spec) == block,
        }
    }
    /// A published HolderSet (`#tag`, an id or a list of ids) resolved from
    /// the tags this engine holds: blocks, items, fluids, and the biomes and
    /// structures a `location_check` names. Any other registry resolves to
    /// nothing, so a location check that asks for one fails.
    fn holder_set(&self, registry: &str, v: &Value) -> Vec<String> {
        match v {
            Value::String(s) => match s.strip_prefix('#') {
                Some(tag) => {
                    let tag = &*full(tag);
                    let members = match registry {
                        "block" => self.tag_members(TagRegistry::Block, tag),
                        "item" => self.tag_members(TagRegistry::Item, tag),
                        "fluid" => self.tag_members(TagRegistry::Fluid, tag),
                        "worldgen/biome" => self.biome_tag_order.get(tag).map(Vec::as_slice),
                        "worldgen/structure" => {
                            self.structure_tag_order.get(tag).map(Vec::as_slice)
                        }
                        _ => None,
                    };
                    members.map(<[String]>::to_vec).unwrap_or_default()
                }
                None => vec![loot_namespaced(s)],
            },
            Value::Array(a) => a
                .iter()
                .filter_map(Value::as_str)
                .map(loot_namespaced)
                .collect(),
            _ => Vec::new(),
        }
    }
}

/// `DispensibleContainerItem`: shared contents for hand use and dispensers.
pub fn bucket_contents(
    item: &str,
) -> Option<(horizon_world::level::BucketContent, &str, Option<&str>)> {
    use horizon_world::{fluid::FluidKind, level::BucketContent as C};
    // A bucket of a fluid empties with that fluid's sound.
    let fluid = |kind| {
        Some((
            C::Fluid(kind),
            horizon_world::level::fluid_empty_sound(kind)?,
            None,
        ))
    };
    Some(match item {
        _ if !item.starts_with("minecraft:") => fluid(FluidKind::Mod(
            horizon_world::fluid::mod_fluid_of_bucket(item)?,
        ))?,
        "minecraft:water_bucket" => fluid(FluidKind::Water)?,
        "minecraft:lava_bucket" => fluid(FluidKind::Lava)?,
        "minecraft:powder_snow_bucket" => {
            (C::Powder, "minecraft:item.bucket.empty_powder_snow", None)
        }
        "minecraft:cod_bucket" => (C::MobWater, "minecraft:item.bucket.empty_fish", Some("cod")),
        "minecraft:salmon_bucket" => (
            C::MobWater,
            "minecraft:item.bucket.empty_fish",
            Some("salmon"),
        ),
        "minecraft:pufferfish_bucket" => (
            C::MobWater,
            "minecraft:item.bucket.empty_fish",
            Some("pufferfish"),
        ),
        "minecraft:tropical_fish_bucket" => (
            C::MobWater,
            "minecraft:item.bucket.empty_fish",
            Some("tropical_fish"),
        ),
        "minecraft:axolotl_bucket" => (
            C::MobWater,
            "minecraft:item.bucket.empty_axolotl",
            Some("axolotl"),
        ),
        "minecraft:tadpole_bucket" => (
            C::MobWater,
            "minecraft:item.bucket.empty_tadpole",
            Some("tadpole"),
        ),
        "minecraft:sulfur_cube_bucket" => (
            C::Nothing,
            "minecraft:item.bucket.empty_sulfur_cube",
            Some("sulfur_cube"),
        ),
        _ => return None,
    })
}

/// The items of the prepared resources, when they are on this machine, for
/// tests: the block registry and facts as the client's `Assets::load` reads them.
#[cfg(test)]
pub(crate) fn prepared_items() -> Option<Items> {
    let root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../.local/horizon-client/26.4.1");
    if !root.join("items.json").exists() {
        return None;
    }
    let (registry, _) =
        BlockRegistry::from_facts_json_with_flags(fs::File::open(root.join("facts.json")).ok()?)
            .ok()?;
    let facts = BlockFacts::load(&root, &registry).ok()?;
    let defaults = horizon_world::item_defaults::read(&root).ok()?;
    Items::load(&root, &registry, &facts, &PackOverlay::NONE, &defaults).ok()
}

/// Minecraft.handleKeybinds: spectators cannot drop from the selected slot.
pub fn take_held_drop(
    slot: &mut Option<ItemStack>,
    all: bool,
    spectator: bool,
) -> Option<ItemStack> {
    if spectator {
        return None;
    }
    let stack = slot.as_mut()?;
    if stack.count == 0 {
        return None;
    }
    let count = if all { stack.count } else { 1 };
    let thrown = ItemStack {
        count,
        ..stack.clone()
    };
    stack.count -= count;
    if stack.count == 0 {
        *slot = None;
    }
    Some(thrown)
}
#[cfg(test)]
#[path = "blocks_attacks_tests.rs"]
mod blocks_attacks_tests;

#[cfg(test)]
#[path = "items/tests/bucket_use_tests.rs"]
mod bucket_use_tests;
#[cfg(test)]
#[path = "items/tests/consume_effect_tests.rs"]
mod consume_effect_tests;
#[cfg(test)]
#[path = "items/tests/death_effects_tests.rs"]
mod death_effects_tests;
#[cfg(test)]
#[path = "items/tests/held_drop_tests.rs"]
mod held_drop_tests;
#[cfg(test)]
#[path = "items/tests/shared_extra_tests.rs"]
mod shared_extra_tests;
#[cfg(test)]
mod tests;
#[cfg(test)]
#[path = "items/tests/villager_food_tests.rs"]
mod villager_food_tests;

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
    worldgen::tags::TagDefinitions,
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

fn tool_number(value: &horizon_core::nbt::Tag) -> Option<f32> {
    horizon_world::datafix::dynamic::as_number(value).map(|n| n.float_value())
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

/// Decode `Consumable.CODEC` defaults and ordered effects at the load boundary.
/// Opaque mod payloads are converted once to retained NBT; invalid payloads refuse admission.
pub fn parse_consumable(
    cons: &Value,
) -> std::result::Result<ItemConsumable, horizon_core::json_nbt::JsonNbtError> {
    Ok(ItemConsumable {
        seconds: cons["consume_seconds"].as_f64().map_or(1.6, |s| s as f32),
        animation: crate::use_animation::consumable_animation(cons),
        // 26.4 `optionalFieldOf("sound")` has no default: absent is silent.
        sound: cons["sound"]
            .as_str()
            .or_else(|| cons["sound"]["sound_id"].as_str())
            .map(str::to_owned),
        particles: json_flag(&cons["has_consume_particles"]).unwrap_or(true),
        effects: cons["on_consume_effects"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|effect| {
                if let Some(kind) = effect["type"].as_str().filter(|k| {
                    k.contains(':') && !k.starts_with("minecraft:") && !k.starts_with(':')
                }) {
                    return horizon_core::json_nbt::json_to_tag(effect).map(|data| {
                        Some(ConsumeEffect::Native {
                            kind: kind.to_owned(),
                            data: Arc::new(data),
                        })
                    });
                }
                Ok(parse_consume_effect(effect))
            })
            .collect::<std::result::Result<Vec<_>, _>>()?
            .into_iter()
            .flatten()
            .collect(),
    })
}

/// One `on_consume_effects` entry. A bare type name is minecraft's own, as
/// a bare item id is: `apply_effects` and `:apply_effects` are
/// `minecraft:apply_effects`. A
/// namespaced kind outside `minecraft:` is the mod's own, kept whole for
/// the hook. An unknown `minecraft:` kind and a missing type are dropped.
pub fn parse_consume_effect(effect: &serde_json::Value) -> Option<ConsumeEffect> {
    let kind = effect.get("type")?.as_str()?;
    // `Identifier.bySeparator`: no namespace, or an empty one (`:clear_all_effects`), is minecraft's.
    let kind = match kind.split_once(':') {
        Some(("", path)) => format!("minecraft:{path}"),
        Some(_) => kind.to_owned(),
        None => format!("minecraft:{kind}"),
    };
    match kind.as_str() {
        "minecraft:apply_effects" => {
            let probability = effect
                .get("probability")
                .and_then(|p| p.as_f64())
                .map_or(1.0, |p| p as f32);
            let specs = effect
                .get("effects")?
                .as_array()?
                .iter()
                .map(consume_effect_spec)
                .collect::<Option<Vec<_>>>()?;
            Some(ConsumeEffect::ApplyEffects {
                effects: specs,
                probability,
            })
        }
        "minecraft:clear_all_effects" => Some(ConsumeEffect::ClearAllEffects),
        "minecraft:remove_effects" => {
            let mut targets = Vec::new();
            if let Some(eff) = effect.get("effects") {
                if let Some(s) = eff.as_str() {
                    targets.push(s.to_string());
                } else if let Some(arr) = eff.as_array() {
                    for item in arr {
                        if let Some(s) = item.as_str() {
                            targets.push(s.to_string());
                        }
                    }
                }
            }
            Some(ConsumeEffect::RemoveEffects(targets))
        }
        "minecraft:teleport_randomly" => Some(ConsumeEffect::TeleportRandomly(
            horizon_world::teleport_consume::TeleportConsume {
                diameter: effect
                    .get("diameter")
                    .and_then(serde_json::Value::as_f64)
                    .map_or(16.0, |d| d as f32),
                directional_particles: effect
                    .get("directional_particles")
                    .and_then(json_flag)
                    .unwrap_or(true),
            },
        )),
        "minecraft:play_sound" => effect
            .get("sound")
            .and_then(|s| s.as_str())
            .map(|s| ConsumeEffect::PlaySound(s.to_string())),
        k if !k.starts_with("minecraft:") => Some(ConsumeEffect::Native {
            kind: k.to_owned(),
            data: Arc::new(horizon_core::json_nbt::json_to_tag(effect).ok()?),
        }),
        _ => None,
    }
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
/// `order`'s items in the registry's order (`command-registries.json`'s
/// `items`, exported from the game); `order` itself when that is missing.
fn registry_order(root: &Path, order: &[Arc<str>]) -> Vec<Arc<str>> {
    let listed: Vec<String> = fs::read(root.join("command-registries.json"))
        .ok()
        .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
        .and_then(|v| serde_json::from_value(v["items"].clone()).ok())
        .unwrap_or_default();
    if listed.is_empty() {
        return order.to_vec();
    }
    let known: HashSet<&str> = order.iter().map(|i| &**i).collect();
    listed
        .iter()
        .filter(|i| known.contains(i.as_str()))
        .map(|i| Arc::from(i.as_str()))
        .collect()
}
/// The item id standing for a chosen `minecraft:dynamic` entry, which emits
/// the block entity's stacks (`DynamicLoot`).
const DYNAMIC: &str = "#dynamic";
/// The item id standing for a chosen `minecraft:loot_table` entry, whose
/// table then rolls in full (`NestedLootTable`).
const NESTED: &str = "#loot_table";
/// The item id standing for an unexpanded `minecraft:tag` entry, which emits
/// a stack of every item in the tag when chosen (`TagEntry`).
const TAG: &str = "#tag";
thread_local! {
    /// The nested tables rolling now, outermost first: a table never rolls
    /// inside itself (`LootContext.pushVisitedElement`).
    static NESTED_ROLLS: std::cell::RefCell<Vec<String>> = const { std::cell::RefCell::new(Vec::new()) };
}
/// The tags a `minecraft:custom_data` component matcher may decode to. A
/// data pack may write the component as SNBT text (`CustomData.CODEC` reads
/// NBT) or as JSON; vanilla's JSON-to-NBT decode turns a whole number into the
/// smallest NBT integer, so `{"k":1}` matches saved `1b` as `"{k:1b}"` does.
/// This engine has always decoded a whole JSON number to `Int`, so that tag
/// stays a candidate too: a JSON `{"k":5}` keeps matching saved `Int(5)`.
/// Either tag matches exactly; the SNBT path is parsed as written.
fn custom_data_tags(value: &Value) -> Option<Vec<horizon_core::nbt::Tag>> {
    if value.is_string() {
        return horizon_world::loot::nbt_predicate_tag(value).map(|tag| vec![tag]);
    }
    let minimal = horizon_world::loot::nbt_predicate_tag(value)?;
    let int = horizon_client_core::scoreboard::json_to_tag(value);
    Some(if minimal == int {
        vec![minimal]
    } else {
        vec![minimal, int]
    })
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
fn load_instruments(root: &Path, overlay: &PackOverlay) -> HashMap<String, Instrument> {
    data_files(root, "instrument", overlay)
        .into_iter()
        .map(|(id, v)| (id, parse_instrument(&v)))
        .collect()
}
fn load_songs(root: &Path, overlay: &PackOverlay) -> HashMap<String, Song> {
    data_files(root, "jukebox_song", overlay)
        .into_iter()
        .map(|(id, v)| {
            let sound = match &v["sound_event"] {
                Value::String(s) => s.clone(),
                other => other["sound_id"].as_str().unwrap_or("").to_owned(),
            };
            (
                id,
                Song {
                    sound,
                    length_ticks: (v["length_in_seconds"].as_f64().unwrap_or(0.0) as f32 * 20.0)
                        .ceil() as i64,
                    comparator: v["comparator_output"].as_i64().unwrap_or(0) as i32,
                    description: v["description"].clone(),
                },
            )
        })
        .collect()
}
pub fn load_tags(
    root: &Path,
    kind: &str,
    overlay: &PackOverlay,
) -> Result<HashMap<String, HashSet<String>>> {
    Ok(tag_sets(&load_tag_lists(root, kind, overlay)?))
}
/// The same tags as sets, for membership reads over an ordered tag map.
pub(crate) fn tag_sets(lists: &HashMap<String, Vec<String>>) -> HashMap<String, HashSet<String>> {
    lists
        .iter()
        .map(|(name, members)| (name.clone(), members.iter().cloned().collect()))
        .collect()
}
/// The fluid tags of `root` and `overlay` (`data/<ns>/tags/fluid`): each tag
/// id to the fluids it names, in the sources' order. What a recipe load puts
/// into its context, for the fluid ingredients' `#tags`.
pub fn fluid_tag_list(root: &Path, overlay: &PackOverlay) -> Result<HashMap<String, Vec<String>>> {
    load_tag_lists(root, "fluid", overlay)
}
/// The registries whose tags a mod can list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TagRegistry {
    Block,
    Item,
    Fluid,
}
/// Every tag's contents in `TagLoader.tryBuildTag` order (a `LinkedHashSet`).
/// `overlay` adds a world's data packs over the game's own tag files.
pub fn load_tag_lists(
    root: &Path,
    kind: &str,
    overlay: &PackOverlay,
) -> Result<HashMap<String, Vec<String>>> {
    let known = match kind {
        // The instrument registry is data-driven, so its members are the
        // instruments the packs define (`load_instruments`), not a frozen
        // export's: a tag element naming no loaded instrument is missing like
        // any other registry's (`ElementLookup.fromFrozenRegistry` over the
        // registry being built). A root carrying no instrument files at all
        // keeps every element, as a root without the export does above.
        "instrument" => {
            let ids: HashSet<String> = load_instruments(root, overlay).into_keys().collect();
            (!ids.is_empty()).then_some(ids)
        }
        "block" | "item" | "fluid" | "entity_type" | "block_entity_type" | "potion"
        | "game_event" => {
            horizon_world::tag_layers::frozen_registry_ids(root, &[kind]).remove(kind)
        }
        _ => None,
    };
    Ok(load_tag_lists_matching(root, kind, overlay, |id| {
        known.as_ref().is_none_or(|ids| ids.contains(id))
    }))
}

/// `TagLoader.ElementLookup.fromFrozenRegistry`: validate each reference
/// while building the tag, so required and optional entries behave differently.
pub(crate) fn load_tag_lists_matching(
    root: &Path,
    kind: &str,
    overlay: &PackOverlay,
    known: impl Fn(&str) -> bool,
) -> HashMap<String, Vec<String>> {
    let namespaces = if kind == "enchantment" {
        // Enchantment registries also load loose definitions in unmarked roots.
        horizon_world::json_folder::namespaces(&root.join("data"))
    } else {
        crate::content_namespaces::tag_namespaces(root)
    };
    let definitions = load_tag_definitions(root, &namespaces, kind, overlay);
    definitions
        .build_resources(|id| known(id).then(|| id.to_owned()))
        .into_iter()
        .collect()
}

/// The same resource stack for gameplay and network binding. Resolve only
/// after all layers have been visited: a higher file can change a nested tag.
pub fn load_tag_definitions(
    root: &Path,
    namespaces: &[String],
    kind: &str,
    overlay: &PackOverlay,
) -> TagDefinitions {
    load_tag_definitions_with(root, namespaces, kind, overlay, true)
}

/// [`load_tag_definitions`], with the built-in convention layer (`c:` names no
/// vanilla data file defines) left out when `conventions` is false.
pub fn load_tag_definitions_with(
    root: &Path,
    namespaces: &[String],
    kind: &str,
    overlay: &PackOverlay,
    conventions: bool,
) -> TagDefinitions {
    let mut definitions = TagDefinitions::default();
    let folder = format!("tags/{kind}");
    for (id, entries) in horizon_core::convention_tags::defaults(kind).filter(|_| conventions) {
        if !overlay.hides_id(&folder, id)
            && let Err(e) = definitions.add_convention(id, entries)
        {
            log::warn!("Horizon: convention tag {id} skipped: {e}");
        }
    }
    let mut apply = |id: &str, bytes: &[u8], source: &str| {
        let result = std::str::from_utf8(bytes)
            .map_err(|e| e.to_string())
            .and_then(|json| {
                definitions
                    .apply_json(id, source, json)
                    .map_err(|e| e.to_string())
            });
        if let Err(e) = result {
            log::warn!("Horizon: tag {id} from {source} skipped: {e}");
        }
    };
    // Vanilla 26.4's `#jukebox_containers`: the pinned 26.3 data has no such
    // tag, so seed the blocks a jukebox plays a playlist from before any file
    // loads: data and packs extend, replace or remove it like any vanilla tag.
    if kind == "block" && !overlay.hides("minecraft", "tags/block/jukebox_containers.json") {
        let values = [
            "minecraft:chest",
            "minecraft:trapped_chest",
            "minecraft:copper_chest",
            "minecraft:exposed_copper_chest",
            "minecraft:weathered_copper_chest",
            "minecraft:oxidized_copper_chest",
            "minecraft:waxed_copper_chest",
            "minecraft:waxed_exposed_copper_chest",
            "minecraft:waxed_weathered_copper_chest",
            "minecraft:waxed_oxidized_copper_chest",
        ];
        apply(
            "minecraft:jukebox_containers",
            serde_json::json!({ "values": values })
                .to_string()
                .as_bytes(),
            "minecraft",
        );
    }
    for namespace in namespaces {
        let dir = root.join("data").join(namespace).join(&folder);
        let files = match horizon_world::json_folder::read(&dir) {
            Ok(files) => files,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => {
                log::warn!("Horizon: tag directory {} skipped: {e}", dir.display());
                continue;
            }
        };
        for file in &files.files {
            if !overlay.hidden.is_empty()
                && overlay.hides(namespace, &format!("{folder}/{}.json", file.name))
            {
                continue;
            }
            // One malformed prepared file is skipped with a warning naming
            // its tag, as in vanilla's `TagLoader.load`; the remaining
            // files still load.
            let tag = format!("{namespace}:{}", file.name);
            let bytes = match file.bytes() {
                Ok(bytes) => bytes,
                Err(e) => {
                    log::warn!(
                        "Horizon: tag {tag} from {} skipped: {e}",
                        file.path.display()
                    );
                    continue;
                }
            };
            apply(&tag, bytes, namespace);
        }
    }
    // The packs' entries join the game's own, in pack order; a `replace`
    // file drops what the lower sources put in and `remove` takes entries
    // out (`TagLoader.load` walks the resource stack the same way).
    // `tag_kind` reads the packs' keys
    // (`tags/<ns>:<registry>/<path>`) and yields the `ns:path` ids the raw
    // map is keyed by.
    for (id, files) in overlay.tag_kind(kind) {
        for bytes in files {
            apply(&id, bytes, "data pack");
        }
    }
    definitions
}
/// An entity type id or `#tag` as the set of entity type ids it names.
fn entity_spec(tags: &HashMap<String, HashSet<String>>, spec: &str) -> HashSet<String> {
    match spec.strip_prefix('#') {
        Some(tag) => tags.get(tag).cloned().unwrap_or_default(),
        None => HashSet::from([spec.to_owned()]),
    }
}
/// `MobVisibility`: entity types a worn item hides its wearer from, and the
/// factor `LivingEntity.getVisibilityPercent` multiplies by.
#[derive(Clone, Debug)]
pub struct MobVisibility {
    pub targeting: HashSet<String>,
    pub visibility: f32,
}
/// `minecraft:mob_visibility` (`targeting_entity_types` is one id, a `#tag`,
/// or a list) when the object is present and names at least one type.
fn parse_mob_visibility(
    v: &Value,
    tags: &HashMap<String, HashSet<String>>,
) -> Option<MobVisibility> {
    if !v.is_object() {
        return None;
    }
    let visibility = v.get("visibility")?.as_f64()? as f32;
    let targeting = match v.get("targeting_entity_types")? {
        Value::String(spec) => entity_spec(tags, spec),
        Value::Array(list) => list
            .iter()
            .filter_map(Value::as_str)
            .flat_map(|spec| entity_spec(tags, spec))
            .collect(),
        _ => return None,
    };
    if targeting.is_empty() {
        return None;
    }
    Some(MobVisibility {
        targeting,
        visibility,
    })
}
impl Items {
    /// Load item data; bind the world's damage catalog before preparing recipes.
    pub fn load(
        root: &Path,
        registry: &BlockRegistry,
        facts: &BlockFacts,
        overlay: &PackOverlay,
        defaults: &ItemDefaults,
    ) -> Result<Self> {
        Self::load_with_enchantments(root, registry, facts, overlay, defaults, None)
    }

    /// `MinecraftServer.reloadResources` rebinds tags on the world's existing
    /// enchantments. The component and recipe codecs must see the same entries.
    pub fn load_with_enchantments(
        root: &Path,
        registry: &BlockRegistry,
        facts: &BlockFacts,
        overlay: &PackOverlay,
        defaults: &ItemDefaults,
        kept: Option<&crate::enchant::Enchantments>,
    ) -> Result<Self> {
        let mut block_for_item: HashMap<&str, BlockStateId> = HashMap::new();
        for (i, s) in facts.states.iter().enumerate() {
            let default = registry.default_state(&s.name);
            if default == Some(BlockStateId(i as u32)) && &*s.item != "minecraft:air" {
                block_for_item
                    .entry(&s.item)
                    .or_insert(BlockStateId(i as u32));
            }
        }
        // Block.asItem is not an inverse of BlockItem.getBlock: several items
        // may place the same block. Read their normal compiled bindings too.
        #[derive(Default, serde::Deserialize)]
        struct Bindings {
            #[serde(default)]
            items: HashMap<String, Binding>,
        }
        #[derive(serde::Deserialize)]
        struct Binding {
            #[serde(default)]
            class: Vec<String>,
            #[serde(default)]
            fields: Fields,
        }
        #[derive(Default, serde::Deserialize)]
        struct Fields {
            block: Option<String>,
        }
        let bindings = match fs::read(root.join("block-behaviours.json")) {
            Ok(bytes) => serde_json::from_slice::<Bindings>(&bytes)?,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Bindings::default(),
            Err(error) => return Err(error.into()),
        };
        for (item, binding) in &bindings.items {
            if binding.class.iter().any(|name| name == "BlockItem")
                && let Some(state) = binding
                    .fields
                    .block
                    .as_deref()
                    .and_then(|block| registry.default_state(block))
            {
                block_for_item.entry(item).or_insert(state);
            }
        }
        let mut items = Self::load_with(root, &block_for_item, overlay, defaults, kept)?;
        items.block_items = Arc::new(
            facts
                .states
                .iter()
                .map(|state| (state.name.to_string(), state.item.to_string()))
                .collect(),
        );
        let path = root.join(MOD_ITEM_BLOCKS);
        match fs::read(&path) {
            Ok(bytes) => {
                let mappings: HashMap<String, String> = serde_json::from_slice(&bytes)
                    .map_err(|e| format!("{}: {e}", path.display()))?;
                for (item, block) in mappings {
                    let state = registry
                        .default_state(&block)
                        .ok_or_else(|| format!("{item}: block {block:?} is not a block"))?;
                    let info = Arc::make_mut(&mut items.items)
                        .get_mut(item.as_str())
                        .ok_or_else(|| format!("{item}: not an item"))?;
                    info.block = Some(state);
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(format!("{}: {e}", path.display()).into()),
        }
        for info in Arc::make_mut(&mut items.items).values_mut() {
            if let Some(block) = info.block {
                info.places_shulker_box = facts.get(block).has_class("ShulkerBoxBlock");
            }
        }
        Ok(items)
    }
    /// Every item's defaults, tags and block-to-item identities, without
    /// placement state ids (for headless tools that never place blocks).
    pub fn catalog(root: &Path, overlay: &PackOverlay, defaults: &ItemDefaults) -> Result<Self> {
        let mut items = Self::load_with(root, &HashMap::new(), overlay, defaults, None)?;
        items.block_items = Arc::new(ingredient_defaults::block_items(root)?);
        ingredient_defaults::load_component_damage_registry(root, overlay, &mut items)?;
        Ok(items)
    }
    /// Build a standalone catalog against the owning world's already loaded
    /// damage registry. Reloading recipes must not decode new damage definitions.
    pub fn catalog_with_damage_registry(
        root: &Path,
        overlay: &PackOverlay,
        defaults: &ItemDefaults,
        damage: horizon_client_core::registries::RegistryIds,
    ) -> Result<Self> {
        let mut items = Self::load_with(root, &HashMap::new(), overlay, defaults, None)?;
        items.block_items = Arc::new(ingredient_defaults::block_items(root)?);
        Arc::make_mut(&mut items.component_registry)
            .by_registry
            .insert("minecraft:damage_type".into(), damage);
        Ok(items)
    }
    fn load_with(
        root: &Path,
        block_for_item: &HashMap<&str, BlockStateId>,
        overlay: &PackOverlay,
        defaults: &ItemDefaults,
        kept: Option<&crate::enchant::Enchantments>,
    ) -> Result<Self> {
        let entity_tag_order = load_tag_lists(root, "entity_type", overlay)?;
        let entity_tags = tag_sets(&entity_tag_order);
        let block_entity_tag_order = load_tag_lists(root, "block_entity_type", overlay)?;
        let block_entity_tags = tag_sets(&block_entity_tag_order);
        let by_item = |name: &str| -> Result<HashMap<String, String>> {
            let path = root.join(name);
            match fs::read(&path) {
                Ok(bytes) => Ok(serde_json::from_slice(&bytes)
                    .map_err(|e| format!("{}: {e}", path.display()))?),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(HashMap::new()),
                Err(e) => Err(format!("{}: {e}", path.display()).into()),
            }
        };
        let mod_remainders = by_item(MOD_CRAFT_REMAINDERS)?;
        let mod_templates = by_item(MOD_ITEM_TEMPLATES)?;
        let path = root.join(MOD_ITEM_ARM_POSES);
        let mod_arm_poses: HashMap<String, horizon_core::arm_pose::ArmPose> =
            match fs::read(&path) {
                Ok(bytes) => serde_json::from_slice(&bytes)
                    .map_err(|e| format!("{}: {e}", path.display()))?,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => HashMap::new(),
                Err(e) => return Err(format!("{}: {e}", path.display()).into()),
            };
        let path = root.join(MOD_ITEM_TIMED_SHRINK);
        let timed_items: HashMap<String, std::num::NonZeroU16> = match fs::read(&path) {
            Ok(bytes) => {
                serde_json::from_slice(&bytes).map_err(|e| format!("{}: {e}", path.display()))?
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => HashMap::new(),
            Err(e) => return Err(format!("{}: {e}", path.display()).into()),
        };
        let mut items = HashMap::new();
        let mut order = Vec::new();
        let mut mob_visibility = HashMap::new();
        for (name, c) in defaults.entries() {
            let id: Arc<str> = Arc::from(name.as_str());
            let tool = c["minecraft:tool"]["rules"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|r| ToolRule {
                    blocks: match &r["blocks"] {
                        Value::String(s) => vec![s.clone()],
                        Value::Array(a) => a
                            .iter()
                            .filter_map(|v| v.as_str().map(str::to_owned))
                            .collect(),
                        _ => vec![],
                    },
                    speed: r["speed"].as_f64().map(|v| v as f32),
                    correct: r["correct_for_drops"].as_bool(),
                })
                .collect();
            let modifier = |kind: &str| -> f32 {
                c["minecraft:attribute_modifiers"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter(|m| {
                        m["type"].as_str() == Some(kind)
                            && m["operation"].as_str() == Some("add_value")
                    })
                    .filter_map(|m| m["amount"].as_f64())
                    .sum::<f64>() as f32
            };
            let food = c.get("minecraft:food").map(|f| {
                (
                    f["nutrition"].as_u64().unwrap_or(0) as u32,
                    f["saturation"].as_f64().unwrap_or(0.0) as f32,
                )
            });
            let can_always_eat = c
                .get("minecraft:food")
                .and_then(|f| f.get("can_always_eat"))
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            items.insert(
                id.clone(),
                ItemInfo {
                    id: id.clone(),
                    max_stack: c["minecraft:max_stack_size"].as_u64().unwrap_or(64) as u32,
                    max_damage: c["minecraft:max_damage"].as_u64().unwrap_or(0) as u32,
                    damage: c["minecraft:damage"].as_i64().unwrap_or(0).max(0) as i32,
                    block: block_for_item.get(name.as_str()).copied(),
                    // A catalog places no block: vanilla's shulker boxes are
                    // known by id, and `load` asks every placed block instead.
                    places_shulker_box: name
                        .strip_prefix("minecraft:")
                        .is_some_and(|path| path.ends_with("shulker_box")),
                    tool,
                    tool_default_speed: c["minecraft:tool"]["default_mining_speed"]
                        .as_f64()
                        .unwrap_or(1.0) as f32,
                    tool_damage_per_block: c
                        .get("minecraft:tool")
                        .map(|t| t["damage_per_block"].as_u64().unwrap_or(1) as u32),
                    can_destroy_blocks_in_creative:
                        c["minecraft:tool"]["can_destroy_blocks_in_creative"]
                            .as_bool()
                            .unwrap_or(true),
                    food,
                    can_always_eat,
                    kinetic_timing: c
                        .get("minecraft:kinetic_weapon")
                        .and_then(crate::kinetic_weapon::UseTiming::from_json),
                    // Consumable.CODEC's defaults.
                    death_protection: c
                        .get("minecraft:death_protection")
                        .map(parse_death_effects)
                        .transpose()
                        .map_err(|e| format!("{name}: {e}"))?,
                    consumable: c
                        .get("minecraft:consumable")
                        .map(parse_consumable)
                        .transpose()
                        .map_err(|e| format!("{name}: {e}"))?,
                    use_remainder: c["minecraft:use_remainder"]["id"]
                        .as_str()
                        .map(str::to_owned),
                    use_cooldown: c
                        .get("minecraft:use_cooldown")
                        .and_then(crate::cooldowns::UseCooldown::from_json),
                    model: c["minecraft:item_model"]
                        .as_str()
                        .unwrap_or(name)
                        .to_owned(),
                    tooltip_style: c["minecraft:tooltip_style"].as_str().map(str::to_owned),
                    glider: c["minecraft:glider"].is_object(),
                    swappable: c["minecraft:equippable"]["swappable"]
                        .as_bool()
                        .unwrap_or(true),
                    equip_dispensable: c["minecraft:equippable"]["dispensable"]
                        .as_bool()
                        .unwrap_or(true),
                    equip_damage_on_hurt: c["minecraft:equippable"]["damage_on_hurt"]
                        .as_bool()
                        .unwrap_or(true),
                    equip_allowed: match &c["minecraft:equippable"]["allowed_entities"] {
                        Value::String(spec) => Some(entity_spec(&entity_tags, spec)),
                        Value::Array(list) => Some(
                            list.iter()
                                .filter_map(Value::as_str)
                                .flat_map(|spec| entity_spec(&entity_tags, spec))
                                .collect(),
                        ),
                        _ => None,
                    },
                    equip_sound: c["minecraft:equippable"]["equip_sound"]
                        .as_str()
                        .map(str::to_owned),
                    equip_on_interact: c["minecraft:equippable"]["equip_on_interact"]
                        .as_bool()
                        .unwrap_or(false),
                    jukebox_song: c["minecraft:jukebox_playable"].as_str().map(str::to_owned),
                    dye: c["minecraft:dye"].as_str().map(str::to_owned),
                    cushion_color: c["minecraft:cushion/color"].as_str().map(str::to_owned),
                    block_transformer: c["minecraft:block_transformer"].as_str().map(str::to_owned),
                    bundle: c.get("minecraft:bundle_contents").is_some(),
                    components: c
                        .as_object()
                        .map(|c| c.keys().cloned().collect())
                        .unwrap_or_default(),
                    entity_data: c
                        .get("minecraft:entity_data")
                        .filter(|v| v.is_object())
                        .map(horizon_client_core::scoreboard::json_to_tag),
                    custom_components: c
                        .as_object()
                        .into_iter()
                        .flatten()
                        .filter(|(name, _)| !name.starts_with("minecraft:"))
                        .map(|(name, value)| {
                            (
                                name.clone(),
                                horizon_client_core::scoreboard::json_to_tag(value),
                            )
                        })
                        .collect(),
                    crafting_remainder: CRAFT_REMAINDERS
                        .iter()
                        .find(|(item, _)| *item == name)
                        .map(|(_, rest)| (*rest).to_owned())
                        .or_else(|| mod_remainders.get(name).cloned()),
                    template: mod_templates.get(name).map(|t| Arc::from(t.as_str())),
                    // Resource tables record no required features (vanilla default when empty).
                    required_features: Vec::new(),
                    villager_food: c["minecraft:villager_food"]["nutrition"]
                        .as_i64()
                        .map(|n| n as i32),
                    use_speed: c["minecraft:use_effects"]["speed_multiplier"]
                        .as_f64()
                        .unwrap_or(0.2) as f32,
                    can_sprint: c["minecraft:use_effects"]["can_sprint"]
                        .as_bool()
                        .unwrap_or(false),
                    interact_vibrations: c["minecraft:use_effects"]["interact_vibrations"]
                        .as_bool()
                        .unwrap_or(true),
                    blocks_attacks: BlocksAttacks::parse(&c["minecraft:blocks_attacks"]),
                    arm_pose: mod_arm_poses.get(name).copied(),
                    shrink_after_ticks: timed_items.get(name).copied(),
                    disable_blocking_seconds: c["minecraft:weapon"]["disable_blocking_for_seconds"]
                        .as_f64()
                        .unwrap_or(0.0) as f32,
                    weapon_damage: c["minecraft:weapon"].is_object().then(|| {
                        c["minecraft:weapon"]["item_damage_per_attack"]
                            .as_u64()
                            .unwrap_or(1) as u32
                    }),
                    equip_asset: c["minecraft:equippable"]["asset_id"]
                        .as_str()
                        .map(str::to_owned),
                    equip_camera_overlay: c["minecraft:equippable"]["camera_overlay"]
                        .as_str()
                        .map(str::to_owned),
                    equip_slot: c["minecraft:equippable"]["slot"]
                        .as_str()
                        .map(str::to_owned),
                    modifiers: c["minecraft:attribute_modifiers"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(|m| {
                            Some(crate::item_data::ModifierRow::new(
                                m["type"].as_str()?,
                                m["id"].as_str()?,
                                m["amount"].as_f64()?,
                                m["operation"].as_str().unwrap_or("add_value"),
                                m["slot"].as_str().unwrap_or("any"),
                            ))
                        })
                        .collect(),
                    fuel: c
                        .get("minecraft:cooking_fuel")
                        .map(|f| (f["burn_time"].clone(), f["speed_multiplier"].clone())),
                    brewing_fuel: c
                        .get("minecraft:brewing_fuel")
                        .map(|f| (f["uses"].clone(), f["speed_multiplier"].clone())),
                    compostable: c.get("minecraft:compostable").map(|f| f["layers"].clone()),
                    remainder: c["minecraft:use_remainder"]["id"]
                        .as_str()
                        .or(c["minecraft:crafting_remainder"]["id"].as_str())
                        .or(c["minecraft:crafting_remainder"].as_str())
                        .map(str::to_owned),
                    attack_damage: modifier("minecraft:attack_damage"),
                    attack_speed: modifier("minecraft:attack_speed"),
                },
            );
            if let Some(parsed) = c
                .get("minecraft:mob_visibility")
                .and_then(|v| parse_mob_visibility(v, &entity_tags))
            {
                mob_visibility.insert(id.clone(), Arc::new(parsed));
            }
            order.push(id);
        }
        // Every loot table, keyed by its id (blocks/stone, entities/sheep/white,
        // gameplay/chicken_lay, shearing/sheep/red...), of every namespace
        // (content mods' tables, docs/modpacks.md), with the packs' over the
        // game's own: one map with the loot data of the same root and packs.
        let loot = horizon_world::loot::shared_tables(root, overlay)?;
        let global_loot_modifiers =
            horizon_world::loot::load_global_loot_modifiers(root, overlay, &loot);
        let predicates = horizon_world::loot::load_predicates(root, overlay)?;
        let registry_order = registry_order(root, &order);
        let enchantments = Arc::new(crate::enchant::Enchantments::load_with_kept(
            root, overlay, defaults, kept,
        )?);
        let stew_holders = Arc::new(crate::flowers::SuspiciousStewHolders::load(root)?);
        let mut table = Self {
            items: Arc::new(items),
            block_items: Default::default(),
            stew_holders,
            component_registry: ingredient_defaults::component_registry(
                root,
                &enchantments,
                &entity_tags,
            )?,
            component_defaults: ingredient_defaults::component_defaults(defaults)?,
            mob_visibility,
            order,
            registry_order,
            block_tags: Default::default(),
            item_tags: Default::default(),
            fluid_tags: Default::default(),
            tag_registries: [false; 3],
            item_tag_order: Default::default(),
            block_tag_order: Default::default(),
            fluid_tag_order: Default::default(),
            biome_tag_order: load_tag_lists(root, "worldgen/biome", overlay)?,
            structure_tag_order: load_tag_lists(root, "worldgen/structure", overlay)?,
            potion_tag_order: load_tag_lists(root, "potion", overlay)?,
            shared_loot: Default::default(),
            entity_type_tags: Arc::new(entity_tags),
            entity_type_tag_order: entity_tag_order,
            entity_type_tags_available: true,
            block_entity_type_tags: Arc::new(block_entity_tags),
            block_entity_type_tag_order: block_entity_tag_order,
            block_entity_type_tags_available: true,
            loot,
            global_loot_modifiers,
            predicates: Arc::new(predicates),
            songs: load_songs(root, overlay),
            instruments: load_instruments(root, overlay),
            instrument_tag_order: load_tag_lists(root, "instrument", overlay)?,
            enchantments,
        };
        table.load_registry_tags(root, overlay)?;
        Ok(table)
    }

    /// Build membership and ordered queries from one binding per registry.
    fn load_registry_tags(&mut self, root: &Path, overlay: &PackOverlay) -> Result<()> {
        for (registry, kind) in [
            (TagRegistry::Block, "block"),
            (TagRegistry::Item, "item"),
            (TagRegistry::Fluid, "fluid"),
        ] {
            self.set_tags(registry, load_tag_lists(root, kind, overlay)?);
        }
        Ok(())
    }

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
    /// `Item.canDestroyBlock`: a tool may forbid block destruction with instabuild.
    pub fn can_destroy_block(&self, held: Option<&ItemStack>, creative: bool) -> bool {
        if !creative {
            return true;
        }
        let Some(held) = held.filter(|s| s.count > 0 && &*s.item != "minecraft:air") else {
            return true;
        };
        if held
            .data()
            .is_some_and(|d| d.other("!minecraft:tool").is_some())
        {
            return true;
        }
        if let Some(tool) = held.data().and_then(|d| d.other("minecraft:tool")) {
            return tool
                .get("can_destroy_blocks_in_creative")
                .and_then(|v| match v {
                    horizon_core::nbt::Tag::Byte(v) => Some(*v),
                    _ => None,
                })
                .is_none_or(|v| v != 0);
        }
        self.get(&held.item)
            .is_none_or(|info| info.can_destroy_blocks_in_creative)
    }
    /// `Tool.getMiningSpeed` for the held item (1.0 without a tool component).
    pub fn mining_speed(&self, held: Option<&ItemStack>, block: &str) -> f32 {
        let held = held.filter(|s| s.count > 0 && &*s.item != "minecraft:air");
        if let Some(stack) = held {
            if stack
                .data()
                .is_some_and(|d| d.other("!minecraft:tool").is_some())
            {
                return 1.0;
            }
            if let Some(tool) = stack.data().and_then(|d| d.other("minecraft:tool")) {
                return self
                    .stack_tool_rule(tool, block, "speed")
                    .and_then(tool_number)
                    .or_else(|| tool.get("default_mining_speed").and_then(tool_number))
                    .unwrap_or(1.0);
            }
        }
        let Some(info) = held.and_then(|s| self.get(&s.item)) else {
            return 1.0;
        };
        for rule in &info.tool {
            if let Some(speed) = rule.speed
                && rule.blocks.iter().any(|b| self.block_matches(b, block))
            {
                return speed;
            }
        }
        if info.tool.is_empty() {
            1.0
        } else {
            info.tool_default_speed
        }
    }
    /// `Tool.isCorrectForDrops`.
    pub fn correct_for_drops(&self, held: Option<&ItemStack>, block: &str) -> bool {
        let held = held.filter(|s| s.count > 0 && &*s.item != "minecraft:air");
        if let Some(stack) = held {
            if stack
                .data()
                .is_some_and(|d| d.other("!minecraft:tool").is_some())
            {
                return false;
            }
            if let Some(tool) = stack.data().and_then(|d| d.other("minecraft:tool")) {
                return horizon_world::datafix::dynamic::as_bool(
                    self.stack_tool_rule(tool, block, "correct_for_drops"),
                    false,
                );
            }
        }
        let Some(info) = held.and_then(|s| self.get(&s.item)) else {
            return false;
        };
        for rule in &info.tool {
            if let Some(correct) = rule.correct
                && rule.blocks.iter().any(|b| self.block_matches(b, block))
            {
                return correct;
            }
        }
        false
    }
    fn stack_tool_rule<'a>(
        &self,
        tool: &'a horizon_core::nbt::Tag,
        block: &str,
        field: &str,
    ) -> Option<&'a horizon_core::nbt::Tag> {
        use horizon_core::nbt::Tag;
        let Tag::List(rules) = tool.get("rules")? else {
            return None;
        };
        rules.iter().find_map(|rule| {
            let value = rule.get(field)?;
            let matches = |value: &Tag| match value {
                Tag::String(spec) => spec.to_string().is_ok_and(|s| {
                    let tag = s.starts_with('#');
                    let id = s.strip_prefix('#').unwrap_or(&s);
                    horizon_world::datafix::identifier(id).is_some_and(|(namespace, path)| {
                        let id = format!("{namespace}:{path}");
                        if tag {
                            self.block_in_tag(&id, block)
                        } else {
                            id == block
                        }
                    })
                }),
                _ => false,
            };
            match rule.get("blocks")? {
                Tag::List(blocks) if blocks.iter().any(matches) => Some(value),
                spec if matches(spec) => Some(value),
                _ => None,
            }
        })
    }
    /// The stack's TOOL component, including its default mining wear.
    pub fn mining_damage(&self, stack: &ItemStack) -> Option<u32> {
        if stack.count == 0 || &*stack.item == "minecraft:air" {
            return None;
        }
        if stack
            .data()
            .is_some_and(|d| d.other("!minecraft:tool").is_some())
        {
            return None;
        }
        if let Some(tool) = stack.data().and_then(|d| d.other("minecraft:tool")) {
            return Some(
                horizon_world::datafix::dynamic::as_int(tool.get("damage_per_block"), 1).max(0)
                    as u32,
            );
        }
        self.get(&stack.item)?.tool_damage_per_block
    }
    /// `Weapon.disableBlockingForSeconds`: the stack's `weapon` component,
    /// else the item's prototype; zero without one.
    pub fn weapon_disable_blocking(&self, stack: &ItemStack) -> f32 {
        if stack.count == 0 || &*stack.item == "minecraft:air" {
            return 0.0;
        }
        if stack
            .data()
            .is_some_and(|d| d.other("!minecraft:weapon").is_some())
        {
            return 0.0;
        }
        if let Some(weapon) = stack.data().and_then(|d| d.other("minecraft:weapon")) {
            return horizon_world::datafix::dynamic::as_float(
                weapon.get("disable_blocking_for_seconds"),
                0.0,
            );
        }
        self.get(&stack.item)
            .map_or(0.0, |i| i.disable_blocking_seconds)
    }

    /// `Weapon.itemDamagePerAttack`: the stack's `weapon` component, else the
    /// item's prototype. A removed component leaves no weapon.
    pub fn weapon_damage(&self, stack: &ItemStack) -> Option<u32> {
        if stack.count == 0 || &*stack.item == "minecraft:air" {
            return None;
        }
        if stack
            .data()
            .is_some_and(|d| d.other("!minecraft:weapon").is_some())
        {
            return None;
        }
        if let Some(weapon) = stack.data().and_then(|d| d.other("minecraft:weapon")) {
            return Some(
                horizon_world::datafix::dynamic::as_int(weapon.get("item_damage_per_attack"), 1)
                    .max(0) as u32,
            );
        }
        self.get(&stack.item)?.weapon_damage
    }
    /// The stack's damage capacity (`crate::durability::stack_max_damage`).
    pub fn stack_max_damage(&self, stack: &ItemStack) -> u32 {
        crate::durability::stack_max_damage(self, stack)
    }
    /// The damage capacity mining wear uses (`stack_max_damage`).
    pub fn mining_damage_capacity(&self, stack: &ItemStack) -> u32 {
        self.stack_max_damage(stack)
    }
    /// Whether a loot table (`minecraft:blocks/stone`, ...) exists.
    pub fn has_loot_table(&self, id: &str) -> bool {
        self.loot.contains_key(id)
    }
    /// Whether a command roll might need the target's saved NBT. A named
    /// modifier, a nested table or a global modifier can introduce a copy.
    pub fn loot_may_copy_data(&self, id: &str) -> bool {
        fn may_copy(value: &Value) -> bool {
            match value {
                Value::String(_) => true,
                Value::Array(values) => values.iter().any(may_copy),
                Value::Object(fields) => fields.iter().any(|(key, value)| match key.as_str() {
                    "type" | "function" => value.as_str().is_some_and(|kind| {
                        matches!(
                            &*full(kind),
                            "minecraft:copy_custom_data" | "minecraft:loot_table"
                        )
                    }),
                    "pools" | "entries" | "children" | "modifier" | "functions" | "on_pass"
                    | "on_fail" => may_copy(value),
                    _ => false,
                }),
                _ => false,
            }
        }
        !self.global_loot_modifiers.entries().is_empty() || self.loot.get(id).is_some_and(may_copy)
    }
    /// Every loot table's id: the root's (vanilla's and the content mods')
    /// and the packs' over them, in no order.
    pub fn loot_table_ids(&self) -> impl Iterator<Item = &str> {
        self.loot.ids()
    }
    /// `LootTable.getRandomItems` of an inline table.
    pub fn inline_loot_table<R: RandomSource>(
        &self,
        table: &Value,
        random: &mut R,
    ) -> Vec<ItemStack> {
        self.inline_loot_table_with_tool(table, None, random)
    }
    /// `LootCommand.dropFishingLoot`: evaluate an inline table with its TOOL.
    pub fn inline_loot_table_with_tool<R: RandomSource>(
        &self,
        table: &Value,
        held: Option<&ItemStack>,
        random: &mut R,
    ) -> Vec<ItemStack> {
        self.inline_loot_table_for_command(table, held, random, false)
    }
    /// `LootCommand.dropFishingLoot`: output-list adapter; replacement keeps emitted empties.
    pub fn inline_loot_table_for_command<R: RandomSource>(
        &self,
        table: &Value,
        held: Option<&ItemStack>,
        random: &mut R,
        keep_empty: bool,
    ) -> Vec<ItemStack> {
        let empty = horizon_world::chunk::BlockProperties::new();
        let ctx = LootContext {
            held,
            keep_empty,
            ..LootContext::new(self, "", &empty)
        };
        ctx.evaluate_root(table, random)
    }
    /// The id of the block's loot table (`minecraft:blocks/stone`), when it
    /// has one. `Blocks.wallVariant`: wall signs, banners, heads, fans and
    /// torches use the standing block's table.
    pub fn block_loot_table(
        &self,
        registry: &BlockRegistry,
        state: BlockStateId,
    ) -> Option<String> {
        let block = registry.state(state)?;
        let (namespace, name) = block
            .name
            .split_once(':')
            .unwrap_or(("minecraft", &block.name));
        let own = format!("{namespace}:blocks/{name}");
        if self.loot.contains_key(&own) {
            return Some(own);
        }
        let standing = name.replacen("_wall_", "_", 1);
        let standing = standing.strip_prefix("wall_").unwrap_or(&standing);
        let standing = standing.replacen("wall_", "", 1);
        let standing = format!("{namespace}:blocks/{standing}");
        self.loot.contains_key(&standing).then_some(standing)
    }
    /// Test a location against the level at ORIGIN, which can differ from
    /// a roll's explicitly provided BLOCK_STATE and BLOCK_ENTITY.
    pub fn matches_loot_location(
        &self,
        condition: &Value,
        place: &horizon_world::loot::LootPlace,
    ) -> bool {
        horizon_world::loot::evaluate_location_check(
            condition,
            Some(place),
            None,
            &|registry, value| self.holder_set(registry, value),
        )
    }

    /// `BlockPredicate` state matching shared with block loot conditions.
    pub fn matches_block_state(
        &self,
        c: &Value,
        block: &str,
        properties: &horizon_world::chunk::BlockProperties,
    ) -> bool {
        // MatchBlock.test requires BLOCK_STATE even for an empty predicate.
        if block.is_empty() {
            return false;
        }
        if let Some(nbt) = c.get("nbt") {
            let Some(pattern) = horizon_world::loot::nbt_predicate_tag(nbt) else {
                return false;
            };
            let place = horizon_world::loot::current_native_loot_place();
            let saved = place.as_ref().and_then(|p| p.block_entity.as_ref());
            if !horizon_core::nbt::compare_nbt(&pattern, saved) {
                return false;
            }
        }
        let blocks_ok = match &c["blocks"].as_str().or(c["block"].as_str()) {
            Some(spec) => self.block_matches(spec, block),
            // BlockPredicate.matchesState: an absent set accepts any block,
            // an empty direct set accepts none.
            None => c["blocks"].as_array().is_none_or(|ids| {
                ids.iter()
                    .filter_map(Value::as_str)
                    .any(|id| full(id) == block)
            }),
        };
        // `BlockPredicate.components`: each listed component must equal the
        // block entity's collected value exactly (not a subset pattern), as
        // the item side compares a stack's saved components.
        let components_ok = c["components"].as_object().is_none_or(|components| {
            // `BlockPredicate.matchesBlockEntity` skips an empty matcher.
            if components.is_empty() {
                return true;
            }
            let Some(place) = horizon_world::loot::current_native_loot_place() else {
                return false;
            };
            let Some(horizon_core::nbt::Tag::Compound(have)) =
                place.block_entity_components.as_ref()
            else {
                return false;
            };
            components.iter().all(|(id, expected)| {
                let expected = if id == "minecraft:custom_data" {
                    custom_data_tags(expected)
                } else {
                    Some(crate::item_data::component_readings(id, expected))
                };
                // A matcher that does not decode matches nothing, not an
                // absent component.
                let Some(expected) = expected else {
                    return false;
                };
                let Some(actual) = have.get(&horizon_core::nbt::JavaString::from(id.as_str()))
                else {
                    return false;
                };
                expected.iter().any(|tag| tag == actual)
            })
        });
        blocks_ok
            && components_ok
            && c["state"]
                .as_object()
                .into_iter()
                .flatten()
                .chain(c["properties"].as_object().into_iter().flatten())
                .all(|(k, v)| {
                    let have = properties.get(k).map(String::as_str);
                    match v {
                        Value::String(s) => have == Some(s.as_str()),
                        Value::Object(r) => {
                            let have: i64 = have.and_then(|h| h.parse().ok()).unwrap_or(0);
                            r.get("min")
                                .and_then(Value::as_i64)
                                .is_none_or(|m| have >= m)
                                && r.get("max")
                                    .and_then(Value::as_i64)
                                    .is_none_or(|m| have <= m)
                        }
                        _ => true,
                    }
                })
    }
    /// `Block.getDrops`: the block's loot table rolled with `roll`, drawing
    /// from the table's random sequence when it has one (`sequences`: the
    /// world's sequences and seed), else from `random`. The results come
    /// before `LootTable.createStackSplitter`, one per result, so a caller can
    /// copy the block entity's components onto each first; then it splits
    /// them with [`Self::split_stacks`].
    pub fn block_drops(
        &self,
        registry: &BlockRegistry,
        state: BlockStateId,
        roll: BlockLootRoll<'_>,
        random: &mut impl RandomSource,
        sequences: Option<(&mut crate::random_sequences::RandomSequences, i64)>,
    ) -> Vec<ItemStack> {
        self.block_drops_raw(registry, state, roll, random, sequences)
    }
    /// `LootTable.createStackSplitter` over [`Self::block_drops`]' results, in order.
    pub fn split_stacks(&self, stacks: Vec<ItemStack>) -> Vec<ItemStack> {
        let mut out = Vec::with_capacity(stacks.len());
        for stack in stacks {
            split_stack(self, stack, &mut out);
        }
        out
    }

    #[cfg(test)]
    fn roll_block_table<R: RandomSource>(
        &self,
        table: &Value,
        block: &str,
        properties: &horizon_world::chunk::BlockProperties,
        roll: BlockLootRoll<'_>,
        random: &mut R,
    ) -> Vec<ItemStack> {
        self.roll_block_root(None, table, block, properties, roll, random)
    }
    fn roll_block_root<R: RandomSource>(
        &self,
        id: Option<&str>,
        table: &Value,
        block: &str,
        properties: &horizon_world::chunk::BlockProperties,
        roll: BlockLootRoll<'_>,
        random: &mut R,
    ) -> Vec<ItemStack> {
        let ask = |_: &mut R, id: &str, level: u32| roll.levels.map_or(level, |ask| ask(id, level));
        let ctx = LootContext {
            held: roll.held,
            explosion_radius: roll.explosion,
            this_entity: roll.breaker,
            block_levels: roll.levels.map(|_| &ask as &LootLevels<'_, R>),
            location: roll.location,
            keep_empty: roll.keep_empty,
            dynamic: roll.dynamic,
            ..LootContext::new(self, block, properties)
        };
        let mut out = Vec::new();
        let aborted = ctx.evaluate_into(table, random, &mut out);
        ctx.finish_root(id, aborted, random, &mut out);
        out
    }
    /// Evaluate an entity's loot table (`minecraft:entities/<name>`).
    /// Evaluate any loot table by id (e.g. `minecraft:gameplay/chicken_lay`).
    pub fn loot_table<R: RandomSource>(
        &self,
        id: &str,
        killed_by_player: bool,
        held: Option<&ItemStack>,
        random: &mut R,
    ) -> Vec<ItemStack> {
        self.loot_table_for_command(id, killed_by_player, held, random, false)
    }
    /// `LootCommand.dropChestLoot`: output-list adapter; replacement keeps emitted empties.
    pub fn loot_table_for_command<R: RandomSource>(
        &self,
        id: &str,
        killed_by_player: bool,
        held: Option<&ItemStack>,
        random: &mut R,
        keep_empty: bool,
    ) -> Vec<ItemStack> {
        self.roll_loot_table_with(
            id,
            LootTableRoll {
                killed_by_player,
                held,
                keep_empty,
                ..Default::default()
            },
            random,
        )
        .unwrap_or_default()
    }
    /// `LootTable.getRandomItems` of table `id` with `target` as THIS_ENTITY
    /// (an advancement reward's player, `LootParams` with ORIGIN and
    /// THIS_ENTITY): `entity_properties` on `this` asks `matcher`, as
    /// [`Self::entity_drops_with_target`] does for a death's table. The
    /// stacks come after the stack splitter. Empty when there is no table.
    pub fn loot_table_with_target<R: RandomSource>(
        &self,
        id: &str,
        killed_by_player: bool,
        held: Option<&ItemStack>,
        target: &horizon_world::loot::LootEntity,
        matcher: &dyn Fn(&Value, &horizon_world::loot::LootEntity) -> bool,
        random: &mut R,
    ) -> Vec<ItemStack> {
        self.roll_loot_table_with(
            id,
            LootTableRoll {
                killed_by_player,
                held,
                this: Some((target, matcher)),
                ..Default::default()
            },
            random,
        )
        .unwrap_or_default()
    }
    /// `LootTable.getRandomItems` of table `id` under
    /// `LootContextParamSets.ENTITY_INTERACT`
    /// (`LivingEntity.dropFromEntityInteractLootTable`): `target` as
    /// TARGET_ENTITY, `interacting` as INTERACTING_ENTITY (none for a
    /// dispenser), `held` as TOOL; no THIS_ENTITY and no ORIGIN, so
    /// `entity_properties` on `this` fails, on
    /// `target_entity`/`interacting_entity` asks `matcher`, and every
    /// `location_check` fails. The stacks
    /// come after the stack splitter. Empty when there is no table.
    pub fn loot_table_entity_interact<R: RandomSource>(
        &self,
        id: &str,
        held: Option<&ItemStack>,
        target: Option<&horizon_world::loot::LootEntity>,
        interacting: Option<&horizon_world::loot::LootEntity>,
        matcher: &dyn Fn(&Value, &horizon_world::loot::LootEntity) -> bool,
        random: &mut R,
    ) -> Vec<ItemStack> {
        self.roll_loot_table_with(
            id,
            LootTableRoll {
                held,
                target: target.map(|entity| (entity, matcher)),
                interacting: interacting.map(|entity| (entity, matcher)),
                // No ORIGIN in ENTITY_INTERACT: `LocationCheck` fails.
                location: Some(&|_| Some(false)),
                ..Default::default()
            },
            random,
        )
        .unwrap_or_default()
    }
    /// `LootTable.getRandomItems(LootParams)` of table `id` with an ORIGIN,
    /// `held` as the TOOL and, when `this_entity`, a THIS_ENTITY: the context
    /// `/loot … fish` gives (`LootContextParamSets.FISHING`). The stacks come
    /// after the stack splitter, each at most its item's stack size, empties
    /// left out. None when there is no such table.
    pub fn roll_loot_table<R: RandomSource>(
        &self,
        id: &str,
        held: Option<&ItemStack>,
        this_entity: bool,
        random: &mut R,
    ) -> Option<Vec<ItemStack>> {
        self.roll_loot_table_with(
            id,
            LootTableRoll {
                held,
                this_entity,
                ..Default::default()
            },
            random,
        )
    }
    /// `LootTable.getRandomItems` of any named table with explicit parameters.
    /// The caller supplies the place and block entity with `with_native_loot_place`.
    pub fn roll_loot_table_with<R: RandomSource>(
        &self,
        id: &str,
        roll: LootTableRoll<'_>,
        random: &mut R,
    ) -> Option<Vec<ItemStack>> {
        let table = self.loot.get(id)?;
        let empty = horizon_world::chunk::BlockProperties::new();
        let (block, properties) = roll.block.map_or(("", &empty), |state| {
            (state.name.as_str(), &state.properties)
        });
        let ctx = LootContext {
            held: roll.held,
            killed_by_player: roll.killed_by_player,
            this_entity: roll.this_entity || roll.this.is_some(),
            target: roll.this,
            interact_target: roll.target,
            interact_actor: roll.interacting,
            location: roll.location,
            keep_empty: roll.keep_empty,
            luck: roll.luck,
            explosion_radius: roll.explosion_radius,
            ..LootContext::new(self, block, properties)
        };
        // LootTable.getRandomItemsRaw visits the table itself first.
        NESTED_ROLLS.with(|v| v.borrow_mut().push(id.to_owned()));
        let mut out = Vec::new();
        let aborted = ctx.roll_into(table, random, &mut out);
        NESTED_ROLLS.with(|v| v.borrow_mut().pop());
        ctx.finish_root(Some(id), aborted, random, &mut out);
        Some(out)
    }
    /// The server random sequence a loot table draws from (`random_sequence`):
    /// vanilla's `LootContext.Builder.create` uses it instead of the level random.
    pub fn loot_sequence(&self, id: &str) -> Option<String> {
        self.loot.get(id)?["random_sequence"]
            .as_str()
            .map(str::to_owned)
    }
    fn interact_roll<R: RandomSource>(
        &self,
        id: &str,
        table: &Value,
        block: &str,
        properties: &horizon_world::chunk::BlockProperties,
        random: &mut R,
    ) -> Vec<ItemStack> {
        LootContext::new(self, block, properties).evaluate_named_root(table, random, id)
    }
    /// `loot_table` drawing from any random (a random sequence).
    pub fn loot_table_from(
        &self,
        id: &str,
        killed_by_player: bool,
        held: Option<&ItemStack>,
        random: &mut impl RandomSource,
    ) -> Vec<ItemStack> {
        let empty = horizon_world::chunk::BlockProperties::new();
        self.loot_table_from_block(id, killed_by_player, held, "", &empty, random)
    }
    /// `loot_table_from` with the clicked block bound, as
    /// `Block.dropFromBlockInteractLootTable` binds it: a
    /// `block_state_property` or `match_block` condition in the table sees
    /// `block` and its `properties`.
    pub fn loot_table_from_block(
        &self,
        id: &str,
        killed_by_player: bool,
        held: Option<&ItemStack>,
        block: &str,
        properties: &horizon_world::chunk::BlockProperties,
        random: &mut impl RandomSource,
    ) -> Vec<ItemStack> {
        let Some(table) = self.loot.get(id) else {
            return vec![];
        };
        let ctx = LootContext {
            held,
            killed_by_player,
            ..LootContext::new(self, block, properties)
        };
        ctx.evaluate_named_root(table, random, id)
    }
    /// `LootTable.getRandomItems` of an entity's table `id`.
    pub fn entity_drops<R: RandomSource>(
        &self,
        id: &str,
        killed_by_player: bool,
        held: Option<&ItemStack>,
        random: &mut R,
    ) -> Vec<ItemStack> {
        self.entity_drops_with(id, killed_by_player, held, random, None, None, None, false)
    }
    /// Command output retains emitted empty positions when replacing slots.
    pub fn entity_drops_for_command<R: RandomSource>(
        &self,
        id: &str,
        killed_by_player: bool,
        held: Option<&ItemStack>,
        random: &mut R,
        keep_empty: bool,
    ) -> Vec<ItemStack> {
        self.entity_drops_with(
            id,
            killed_by_player,
            held,
            random,
            None,
            None,
            None,
            keep_empty,
        )
    }
    /// [`Self::entity_drops`] with `level` asked each time
    /// `enchanted_count_increase` or `random_chance_with_enchanted_bonus`
    /// reads the attacker's level.
    pub fn entity_drops_asked<R: RandomSource>(
        &self,
        id: &str,
        killed_by_player: bool,
        held: Option<&ItemStack>,
        random: &mut R,
        level: &mut horizon_world::loot::EnchantedLevel<'_, R>,
        keep_empty: bool,
    ) -> Vec<ItemStack> {
        let level = std::cell::RefCell::new(level);
        let levels = |random: &mut R, id: &str, read: u32| {
            let read = read.min(i32::MAX as u32) as i32;
            (level.borrow_mut())(random, id, read).max(0) as u32
        };
        self.entity_drops_with(
            id,
            killed_by_player,
            held,
            random,
            Some(&levels),
            None,
            None,
            keep_empty,
        )
    }
    /// Command drops with a live entity predicate context.
    pub fn entity_drops_with_target<R: RandomSource>(
        &self,
        id: &str,
        killed_by_player: bool,
        held: Option<&ItemStack>,
        target: &horizon_world::loot::LootEntity,
        matcher: &dyn Fn(&Value, &horizon_world::loot::LootEntity) -> bool,
        random: &mut R,
        keep_empty: bool,
    ) -> Vec<ItemStack> {
        self.entity_drops_with(
            id,
            killed_by_player,
            held,
            random,
            None,
            Some((target, matcher)),
            None,
            keep_empty,
        )
    }
    /// A listener can change the target at an enchanted-level read. Ask
    /// for the target's saved data when each copy actually runs.
    pub fn entity_drops_asked_with_target<R: RandomSource>(
        &self,
        id: &str,
        killed_by_player: bool,
        held: Option<&ItemStack>,
        target: &horizon_world::loot::LootEntity,
        matcher: &dyn Fn(&Value, &horizon_world::loot::LootEntity) -> bool,
        random: &mut R,
        level: &mut horizon_world::loot::EnchantedLevel<'_, R>,
        target_nbt: &dyn Fn() -> Option<horizon_core::nbt::Tag>,
        keep_empty: bool,
    ) -> Vec<ItemStack> {
        let level = std::cell::RefCell::new(level);
        let levels = |random: &mut R, id: &str, read: u32| {
            let read = read.min(i32::MAX as u32) as i32;
            (level.borrow_mut())(random, id, read).max(0) as u32
        };
        self.entity_drops_with(
            id,
            killed_by_player,
            held,
            random,
            Some(&levels),
            Some((target, matcher)),
            Some(target_nbt),
            keep_empty,
        )
    }
    fn entity_drops_with<R: RandomSource>(
        &self,
        id: &str,
        killed_by_player: bool,
        held: Option<&ItemStack>,
        random: &mut R,
        levels: Option<&LootLevels<'_, R>>,
        target: Option<EntityTarget<'_>>,
        target_nbt: Option<&dyn Fn() -> Option<horizon_core::nbt::Tag>>,
        keep_empty: bool,
    ) -> Vec<ItemStack> {
        let Some(table) = self.loot.get(id) else {
            return vec![];
        };
        let empty = horizon_world::chunk::BlockProperties::new();
        let ctx = LootContext {
            held,
            killed_by_player,
            entity_levels: levels,
            target,
            target_nbt,
            keep_empty,
            ..LootContext::new(self, "", &empty)
        };
        ctx.evaluate_named_root(table, random, id)
    }
}
/// `DataComponents.BLOCK_STATE`.
const BLOCK_STATE: &str = "minecraft:block_state";
impl<R: RandomSource> LootContext<'_, R> {
    /// `LootTable.getRandomItems`: the table's stacks through
    /// `LootTable.createStackSplitter`, so none is larger than its stack size.
    /// The splitter draws nothing from `random`. A nested table entry rolls
    /// `getRandomItemsRaw` ([`Self::evaluate_into`]), unsplit. Appends to `out`; true when the
    /// roll aborted ([`Self::evaluate_inner`]).
    fn roll_into(&self, table: &Value, random: &mut R, out: &mut Vec<ItemStack>) -> bool {
        let mut raw = Vec::new();
        let aborted = self.evaluate_into(table, random, &mut raw);
        for stack in raw {
            split_stack(self.items, stack, out);
        }
        aborted
    }
    #[cfg(test)]
    fn evaluate(&self, table: &Value, random: &mut R) -> Vec<ItemStack> {
        let mut out = Vec::new();
        self.evaluate_into(table, random, &mut out);
        out
    }
    /// `LootTable.getRandomItemsRaw`, appended to `out`; true when the roll aborted.
    fn evaluate_into(&self, table: &Value, random: &mut R, out: &mut Vec<ItemStack>) -> bool {
        let mut sink = |_random: &mut R, stack: ItemStack, _emitted: bool| -> bool {
            out.push(stack);
            false
        };
        self.evaluate_inner(table, random, &mut sink)
    }
    /// `LootTable.getRandomItemsRaw` into `sink`: each stack goes to the
    /// sink as soon as this table's pool and table modifiers have run on
    /// it (and the next stack is created only after), so modifiers down
    /// the chain draw in vanilla's order. Returns true when vanilla would
    /// have thrown out of the roll (see `choose`): stacks already sunk
    /// stay sunk (including a nested table's pre-throw stacks, with their
    /// modifiers applied), the throwing stack is discarded, and no later
    /// pool or roll draws -- the partial result stands in for the
    /// exception, which `evaluate_into`'s callers cannot receive.
    fn evaluate_inner(&self, table: &Value, random: &mut R, sink: &mut LootSink<'_, R>) -> bool {
        let ctx = self;
        for pool in table["pools"].as_array().into_iter().flatten() {
            if !ctx.conditions(pool, random) {
                continue;
            }
            // LootPool.addRandomItems: base rolls before bonus_rolls.
            let base = Self::int_number(&pool["rolls"], random);
            let bonus = if pool["bonus_rolls"].is_null() {
                0.0
            } else {
                Self::number(&pool["bonus_rolls"], random)
            };
            let rolls = base.wrapping_add((bonus * ctx.luck).floor() as i32).max(0) as u32;
            for _ in 0..rolls {
                // A throw in this pool's or the table's functions unwinds
                // before the stack is accepted: discard it, roll no more.
                let mut pool_sink = |random: &mut R, mut stack: ItemStack, emitted: bool| -> bool {
                    if ctx.modify(&pool["modifier"], &mut stack, random)
                        || ctx.modify(&table["modifier"], &mut stack, random)
                    {
                        return true;
                    }
                    if &*stack.item == "minecraft:air" {
                        stack.count = 0;
                    }
                    if stack.count > 0 || (ctx.keep_empty && emitted) {
                        return sink(random, stack, emitted);
                    }
                    false
                };
                if ctx.choose(
                    pool["entries"].as_array().map_or(&[][..], Vec::as_slice),
                    random,
                    &mut pool_sink,
                ) {
                    return true;
                }
            }
        }
        false
    }
}
/// `LootTable.createStackSplitter` (every item is enabled): a stack below its
/// stack size as it is, else copies of at most the stack size, in order. The
/// size is the stack's own `max_stack_size` (1 when it removes it), else its
/// item's (64 when the item has no facts, `Item.Properties`' default, as
/// `Items::load` and the world's loot facts give it).
fn split_stack(items: &Items, stack: ItemStack, out: &mut Vec<ItemStack>) {
    let info = items.get(&stack.item);
    let removed = stack
        .data()
        .is_some_and(|data| data.other("!minecraft:max_stack_size").is_some());
    let max = if removed || stack.carries_component(None, "minecraft:max_stack_size") {
        crate::bundle::max_stack(items, &stack)
    } else {
        info.map_or(64, |info| info.max_stack.max(1))
    };
    if stack.count < max {
        out.push(stack);
        return;
    }
    let mut count = stack.count;
    while count > 0 {
        let mut copy = stack.clone();
        copy.count = max.min(count);
        if count < stack.count {
            loot_functions::share_pending_map(&mut copy);
        }
        count -= copy.count;
        out.push(copy);
    }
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
struct LootContext<'a, R> {
    query: std::rc::Rc<horizon_world::loot::query::LootQuery>,
    items: &'a Items,
    block: &'a str,
    properties: &'a horizon_world::chunk::BlockProperties,
    held: Option<&'a ItemStack>,
    killed_by_player: bool,
    luck: f32,
    /// `LootContextParams.EXPLOSION_RADIUS`: an explosion that decays drops.
    explosion_radius: Option<f32>,
    /// `LootContextParams.THIS_ENTITY` is set (a player broke the block).
    this_entity: bool,
    /// Asked only at entity enchantment readers; None keeps vanilla's level.
    entity_levels: Option<&'a LootLevels<'a, R>>,
    /// Asked only at block enchantment readers; None keeps vanilla's level.
    block_levels: Option<&'a LootLevels<'a, R>>,
    target: Option<EntityTarget<'a>>,
    /// `ContextNbtProvider.EntitySource` for a target that can change mid-roll.
    target_nbt: Option<&'a dyn Fn() -> Option<horizon_core::nbt::Tag>>,
    /// `LootContextParams.TARGET_ENTITY` (`"target_entity"`), under
    /// `LootContextParamSets.ENTITY_INTERACT`.
    interact_target: Option<EntityTarget<'a>>,
    /// `LootContextParams.INTERACTING_ENTITY` (`"interacting_entity"`):
    /// who used on `interact_target`; none for a dispenser.
    interact_actor: Option<EntityTarget<'a>>,
    /// [`BlockLootRoll::location`], or `ENTITY_INTERACT`'s missing ORIGIN.
    location: Option<&'a dyn Fn(&Value) -> Option<bool>>,
    /// Command replacement consumes the emitted list positions, including empty stacks.
    keep_empty: bool,
    /// [`BlockLootRoll::dynamic`]; other rolls have none.
    dynamic: &'a [ItemStack],
    /// A command's test of a condition (`LootContextParamSets.COMMAND`): it answers every one.
    command: Option<&'a dyn Fn(&Value) -> bool>,
}
/// `ContextIntProvider.getInt` outside a roll, for `/item modify`.
pub fn int_provider(v: &Value, random: &mut impl RandomSource) -> i32 {
    LootContext::int_number(v, random)
}

/// Evaluate an integer provider used by `/item modify`, including providers
/// that choose their value from command predicates.
pub fn int_provider_with(
    v: &Value,
    random: &mut impl RandomSource,
    mut condition: impl FnMut(&Value) -> bool,
) -> Option<i32> {
    let selected = resolve_number(
        v,
        true,
        random,
        &mut |predicate, _| condition(predicate),
        None,
    )?;
    Some(LootContext::int_number(&selected, random))
}

/// A named or composite chance in an enchantment requirement uses the
/// effect's place and draws from the same stream as the final chance test.
pub(crate) fn effect_chance(
    v: &Value,
    place: &horizon_world::loot::LootPlace,
    level: u32,
    random: &mut LegacyRandom,
    mut condition: impl FnMut(&Value, &mut LegacyRandom) -> bool,
) -> Option<f32> {
    horizon_world::loot::with_native_loot_place(place.clone(), || {
        let selected = resolve_number(v, false, random, &mut condition, Some(level))?;
        Some(LootContext::number(&selected, random))
    })
}

// Resolve only typed number fields. Identifiers elsewhere (e.g. the
// attribute name or a predicate's target) are not provider references.
fn resolve_number<R: RandomSource>(
    value: &Value,
    int: bool,
    random: &mut R,
    condition: &mut impl FnMut(&Value, &mut R) -> bool,
    level: Option<u32>,
) -> Option<Value> {
    use horizon_world::loot::number_math;
    if value.is_number() {
        return Some(value.clone());
    }
    if let Some(name) = value.as_str() {
        return number_math::named(name, int, |v| {
            resolve_number(v, int, random, condition, level)
        })?;
    }
    let object = value.as_object()?;
    let kind = full(object.get("type")?.as_str()?);
    if kind == "minecraft:conditional" {
        let key = if condition(object.get("condition")?, random) {
            "on_true"
        } else {
            "on_false"
        };
        return match object.get(key) {
            Some(v) => resolve_number(v, int, random, condition, level),
            None if key == "on_false" => Some(Value::from(0)),
            None => None,
        };
    }
    if kind == "minecraft:number_dispatcher" {
        let selected = object
            .get("cases")
            .and_then(Value::as_array)
            .and_then(|cases| {
                cases
                    .iter()
                    .find(|case| case.get("condition").is_some_and(|c| condition(c, random)))
            })
            .and_then(|case| case.get("value"))
            .or_else(|| object.get("default"));
        return match selected {
            Some(v) => resolve_number(v, int, random, condition, level),
            None => Some(Value::from(0)),
        };
    }
    if kind == "minecraft:weighted_list" {
        let entries = object.get("distribution")?.as_array()?;
        let weight = |entry: &Value| {
            entry
                .get("weight")
                .and_then(Value::as_f64)
                .unwrap_or(1.0)
                .trunc()
                .max(0.0) as u64
        };
        let total = entries
            .iter()
            .map(weight)
            .try_fold(0u64, u64::checked_add)?;
        if total == 0 {
            return None;
        }
        let total = i32::try_from(total).ok()?;
        let mut pick = u64::try_from(random.next_int_bound(total).ok()?).ok()?;
        let chosen = entries.iter().find(|entry| {
            let weight = weight(entry);
            if pick < weight {
                true
            } else {
                pick -= weight;
                false
            }
        })?;
        return resolve_number(chosen.get("data")?, int, random, condition, level);
    }
    let fields: &[(&str, bool)] = match kind.as_ref() {
        "minecraft:enchantment_level" => {
            return Some(Value::from(crate::enchant::level_value(
                &value["amount"],
                level?,
            )));
        }
        "minecraft:environment_attribute" => {
            number_math::number_attribute(value["attribute"].as_str()?, int).ok()?;
            return Some(value.clone());
        }
        "minecraft:constant" => return value["value"].is_number().then(|| value.clone()),
        "minecraft:uniform" => &[("min", int), ("max", int)],
        "minecraft:from_float" if int => &[("input", false)],
        "minecraft:from_int" if !int => &[("input", true)],
        "minecraft:binomial" if int => &[("n", true), ("p", false)],
        "minecraft:add" | "minecraft:mul" | "minecraft:avg" | "minecraft:min" | "minecraft:max"
        | "minecraft:length"
            if !int || kind != "minecraft:length" =>
        {
            let mut copy = object.clone();
            let inputs = copy.get_mut("inputs")?;
            let values = match inputs {
                Value::Array(list) => list.as_mut_slice(),
                one => std::slice::from_mut(one),
            };
            for input in values {
                *input = resolve_number(input, int, random, condition, level)?;
            }
            return Some(Value::Object(copy));
        }
        // Float Modulus reads the divisor first and short-circuits on zero.
        "minecraft:mod" if !int => &[("right", false), ("left", false)],
        "minecraft:sub" | "minecraft:div" | "minecraft:mod" => &[("left", int), ("right", int)],
        "minecraft:floor_div" | "minecraft:floor_mod" if int => &[("left", true), ("right", true)],
        "minecraft:pow" => &[("base", int), ("exponent", int)],
        "minecraft:abs" | "minecraft:negate" => &[("input", int)],
        "minecraft:floor" | "minecraft:ceil" | "minecraft:round" | "minecraft:truncate"
        | "minecraft:sqrt" | "minecraft:sin" | "minecraft:cos"
            if !int =>
        {
            &[("input", false)]
        }
        _ => return None,
    };
    let mut copy = object.clone();
    for &(key, integer) in fields {
        let child = copy.get_mut(key)?;
        *child = resolve_number(child, integer, random, condition, level)?;
        if !int && kind == "minecraft:mod" && key == "right" {
            let divisor = LootContext::number(child, random);
            if divisor == 0.0 {
                return Some(Value::from(0));
            }
            *child = Value::from(divisor);
        }
    }
    // Finish each random draw before selecting a later sibling. Leaving
    // a uniform or binomial node for the arithmetic pass reverses their order.
    let resolved = Value::Object(copy);
    match kind.as_ref() {
        "minecraft:uniform" if !int => Some(Value::from(LootContext::number(&resolved, random))),
        "minecraft:uniform" | "minecraft:binomial" => {
            Some(Value::from(LootContext::int_number(&resolved, random)))
        }
        _ => Some(resolved),
    }
}

impl<'a, R> LootContext<'a, R> {
    fn new(
        items: &'a Items,
        block: &'a str,
        properties: &'a horizon_world::chunk::BlockProperties,
    ) -> Self {
        Self {
            query: horizon_world::loot::query::current_query(),
            items,
            block,
            properties,
            held: None,
            killed_by_player: false,
            luck: 0.0,
            explosion_radius: None,
            this_entity: false,
            entity_levels: None,
            block_levels: None,
            target: None,
            target_nbt: None,
            interact_target: None,
            interact_actor: None,
            location: None,
            keep_empty: false,
            dynamic: &[],
            command: None,
        }
    }
}
/// Where a finished stack goes, with the roll's random for the modifiers
/// still to run on it. Returns true when a downstream modifier threw, so
/// the stack was discarded and the roll must abort without drawing more.
type LootSink<'s, R> = dyn FnMut(&mut R, ItemStack, bool) -> bool + 's;
impl<R: RandomSource> LootContext<'_, R> {
    /// Level of an enchantment on the tool / killer's weapon.
    fn enchantment_level(&self, id: &str) -> u32 {
        self.held.map_or(0, |h| h.enchantment_level(id))
    }
    /// The level `EnchantedCountIncreaseFunction` and
    /// `LootItemRandomChanceWithEnchantedBonusCondition` use: the attacker's
    /// (a player's, 0 without one), as `levels` leaves it, up to what a table
    /// reads.
    fn attacker_level(&self, id: &str, random: &mut R) -> u32 {
        let id = &*full(id);
        let level = if self.killed_by_player && self.block.is_empty() {
            self.enchantment_level(id)
        } else {
            0
        };
        let level = self
            .entity_levels
            .map_or(level, |levels| levels(random, id, level));
        level.min(MAX_LOOT_LEVEL as u32)
    }
    /// The level `ApplyBonusCount.run` and `BonusLevelTableCondition.test`
    /// use: the tool's, as the game leaves it, up to what a table reads.
    fn bonus_level(&self, id: &str, random: &mut R) -> i32 {
        let id = &*full(id);
        let level = self.enchantment_level(id);
        let level = self
            .block_levels
            .map_or(level, |levels| levels(random, id, level));
        level.min(MAX_LOOT_LEVEL as u32) as i32
    }
    fn number(v: &Value, random: &mut R) -> f32 {
        match v {
            Value::String(id) => {
                horizon_world::loot::number_math::named(id, false, |v| Self::number(v, random))
                    .unwrap_or(0.0)
            }
            Value::Number(n) => n.as_f64().unwrap_or(0.0) as f32,
            Value::Object(o) => match &*full(
                o.get("type")
                    .and_then(Value::as_str)
                    .unwrap_or("minecraft:uniform"),
            ) {
                "minecraft:constant" => {
                    o.get("value").and_then(Value::as_f64).unwrap_or(0.0) as f32
                }
                "minecraft:uniform" => {
                    let min = Self::number(o.get("min").unwrap_or(&Value::Null), random);
                    let max = Self::number(o.get("max").unwrap_or(&Value::Null), random);
                    // UniformGenerator.getFloatUnsafe / getIntUnsafe (Mth.nextInt) differ; use int for counts.
                    if max <= min {
                        min
                    } else {
                        min + random.next_float() * (max - min)
                    }
                }
                "minecraft:from_int" => {
                    Self::int_number(o.get("input").unwrap_or(&Value::Null), random) as f32
                }
                // An unknown type gives 0, as in loot.rs `int` and `float`.
                _ => horizon_world::loot::number_math::float(v, |x| Self::number(x, random))
                    .unwrap_or(0.0),
            },
            _ => 0.0,
        }
    }
    fn int_number(v: &Value, random: &mut R) -> i32 {
        if let Some(id) = v.as_str() {
            return horizon_world::loot::number_math::named(id, true, |v| {
                Self::int_number(v, random)
            })
            .unwrap_or(0);
        }
        let kind = v["type"].as_str().map(full);
        if let Value::Object(o) = v
            && kind.as_deref().is_none_or(|k| k == "minecraft:uniform")
        {
            let min = Self::int_number(o.get("min").unwrap_or(&Value::Null), random);
            let max = Self::int_number(o.get("max").unwrap_or(&Value::Null), random);
            return if max <= min {
                min
            } else {
                min + random.next_int_bound(max - min + 1).unwrap_or(0)
            };
        }
        if kind.as_deref() == Some("minecraft:from_float") {
            return horizon_world::loot::number_math::from_float(Self::number(&v["input"], random));
        }
        if let Some(n) = horizon_world::loot::number_math::int(v, |x| Self::int_number(x, random)) {
            return n;
        }
        // An int provider only, whose `n` is one too.
        if kind.as_deref() == Some("minecraft:binomial") {
            let n = Self::int_number(&v["n"], random);
            let p = Self::number(&v["p"], random);
            return (0..n).filter(|_| random.next_float() < p).count() as i32;
        }
        // An int provider's constant goes through Codec.INT, which takes
        // `Number.intValue`: 2.5 is 2 and -2.5 is -2, not rounded.
        let constant = if kind.as_deref() == Some("minecraft:constant") {
            &v["value"]
        } else {
            v
        };
        if let Value::Number(n) = constant {
            // `intValue` keeps the low 32 bits of the integer (a decimal is
            // cut toward zero first); f64 holds that integer exactly up to 2^53.
            return match (n.as_i64(), n.as_u64()) {
                (Some(i), _) => i as i32,
                (_, Some(u)) => u as i32,
                _ => (n.as_f64().unwrap_or(0.0).trunc() as i128) as i32,
            };
        }
        Self::number(v, random).round() as i32
    }
    fn condition(&self, c: &Value, random: &mut R) -> bool {
        let Some(_level) = horizon_world::loot::nesting::enter() else {
            return false;
        };
        if let Some(holds) = self.command {
            return holds(c);
        }
        if let Some(holds) = self.stock_condition(c) {
            return holds;
        }
        let (kind, c) = match c {
            Value::Null => return true,
            Value::Array(list) => return list.iter().all(|c| self.condition(c, random)),
            // A string names a `Registries.PREDICATE` id (`LootItemCondition.CODEC`).
            Value::String(id) => return self.named_condition(id, random),
            Value::Object(o) => (o.get("type").and_then(Value::as_str).unwrap_or(""), c),
            _ => return false,
        };
        match &*full(kind) {
            // ExplosionCondition: 1 / radius under a decaying explosion.
            "minecraft:survives_explosion" => self
                .explosion_radius
                .is_none_or(|r| random.next_float() <= 1.0 / r),
            "minecraft:inverted" => !self.condition(&c["term"], random),
            "minecraft:any_of" => c["terms"]
                .as_array()
                .into_iter()
                .flatten()
                .any(|t| self.condition(t, random)),
            "minecraft:all_of" => c["terms"]
                .as_array()
                .into_iter()
                .flatten()
                .all(|t| self.condition(t, random)),
            "minecraft:int_value_check" => {
                horizon_world::loot::value_in_range(&c["test"], &c["value"], |v| {
                    Self::int_number(v, random)
                })
            }
            "minecraft:float_value_check" => {
                horizon_world::loot::value_in_range(&c["test"], &c["value"], |v| {
                    Self::number(v, random)
                })
            }
            "minecraft:random_chance" => {
                // The chance is drawn before the roll it is compared with.
                let chance = Self::number(&c["chance"], random);
                random.next_float() < chance
            }
            "minecraft:table_bonus" => {
                // BonusLevelTableCondition: chances[min(level, len - 1)].
                let level =
                    self.bonus_level(c["enchantment"].as_str().unwrap_or(""), random) as usize;
                let chances = c["chances"].as_array().map_or(&[][..], Vec::as_slice);
                let chance = chances
                    .get(level.min(chances.len().saturating_sub(1)))
                    .and_then(Value::as_f64)
                    .unwrap_or(0.0) as f32;
                random.next_float() < chance
            }
            "minecraft:match_block" | "minecraft:block_state_property" => self
                .items
                .matches_block_state(c, self.block, self.properties),
            "minecraft:match_tool" => self
                .held
                .is_some_and(|held| self.items.item_matches(&c["predicate"], held)),
            // `EnchantmentActiveCheck.test`: the ENCHANTMENT_ACTIVE
            // parameter, absent from every loot context vanilla builds
            // (only `Enchantment.locationContext` sets it), and absent
            // is false whatever `active` asks.
            "minecraft:enchantment_active_check" => false,
            "minecraft:killed_by_player" => self.killed_by_player,
            "minecraft:random_chance_with_enchanted_bonus" => {
                let level = self.attacker_level(c["enchantment"].as_str().unwrap_or(""), random);
                let chance = if level > 0 {
                    crate::enchant::level_value(&c["enchanted_chance"], level)
                } else {
                    c["unenchanted_chance"].as_f64().unwrap_or(0.0) as f32
                };
                random.next_float() < chance
            }
            "minecraft:entity_properties"
                if c["entity"].as_str() == Some("this") && self.target.is_some() =>
            {
                let (target, matcher) = self.target.unwrap();
                matcher(&c["predicate"], target)
            }
            // `ENTITY_INTERACT`: `target_entity` is who was used on and
            // `interacting_entity` who used; a dispenser names no
            // interactor, so that slot fails, as a missing parameter does.
            // (`this` has no slot here and falls through to false.)
            "minecraft:entity_properties"
                if matches!(
                    c["entity"].as_str(),
                    Some("target_entity" | "interacting_entity")
                ) =>
            {
                let slot = if c["entity"].as_str() == Some("target_entity") {
                    self.interact_target
                } else {
                    self.interact_actor
                };
                slot.is_some_and(|(entity, matcher)| matcher(&c["predicate"], entity))
            }
            // `this` with no checks (snow, chorus flower) holds when an entity
            // broke the block (LootItemEntityPropertyCondition needs the entity).
            "minecraft:entity_properties"
                if self.this_entity
                    && c["entity"].as_str() == Some("this")
                    && c["predicate"].as_object().is_none_or(|p| p.is_empty()) =>
            {
                true
            }
            // Entity flags, equipment and damage-source predicates: none hold
            // for an unenchanted player kill without fire or lightning.
            "minecraft:entity_properties" | "minecraft:damage_source_properties" => false,
            "minecraft:time_check" | "minecraft:weather_check" => {
                let place = horizon_world::loot::current_native_loot_place();
                horizon_world::loot::level_checks::evaluate_level_check(
                    c,
                    place.as_deref(),
                    &mut |v| Some(Self::int_number(v, random)),
                )
            }
            // The roll's reader answers from the level: `tall_grass` and
            // `large_fern` ask for the other half at an offset
            // (`BlockLootSubProvider.createDoublePlantWithSeedDrops`). What it
            // leaves open at the origin reads the place the game captured
            // around the roll, whose missing facts fail, as `loot.rs`
            // requires. The rest (a roll without a level, or an offset
            // predicate the reader does not cover) keeps this engine's
            // historical answer of true.
            "minecraft:location_check" => self
                .location
                .and_then(|location| location(c))
                .unwrap_or_else(|| {
                    ["offsetX", "offsetY", "offsetZ"]
                        .iter()
                        .any(|axis| c[*axis].as_i64().is_some_and(|n| n != 0))
                        || horizon_world::loot::current_native_loot_place()
                            .as_deref()
                            .is_none_or(|place| self.items.matches_loot_location(c, place))
                }),
            // A mod's own kind: the condition hook answers.
            k if !c.is_null() && k.contains(':') && !k.starts_with("minecraft:") => {
                let ctx = self.native_loot_context(random);
                let mut holds = false;
                horizon_world::loot::native_invoke_loot_condition(
                    k, c, &ctx, &mut holds, self.items,
                );
                holds
            }
            _ => false,
        }
    }
    /// `EntryBase.getWeight`: `max(floor(weight + quality * luck), 0)`. The
    /// pool consumer keeps a candidate iff this is positive, so expansion
    /// filters on it (never on the raw weight alone) and `choose` totals
    /// these effective weights.
    fn effective_weight(e: &Value, luck: f32) -> i32 {
        let w = e["weight"].as_i64().unwrap_or(1) as i32 as f32
            + e["quality"].as_i64().unwrap_or(0) as i32 as f32 * luck;
        w.floor().max(0.0) as i32
    }
    /// The entity a copy or fill source names, in this engine's slots:
    /// `this`, and the `ENTITY_INTERACT` pair. Damage-source roles and
    /// the block entity are not carried here (the block entity answers
    /// from the captured place instead).
    fn source_entity(&self, name: &str) -> Option<&horizon_world::loot::LootEntity> {
        match name {
            "this" => self.target.map(|(e, _)| e),
            "target_entity" => self.interact_target.map(|(e, _)| e),
            "interacting_entity" => self.interact_actor.map(|(e, _)| e),
            _ => None,
        }
    }
    /// One `set_contents` entry expanded the way
    /// `LootPoolEntryContainer.expand` expands it for that function: each
    /// entry produces its stacks (weighted pools are not picked from),
    /// `alternatives` stops at the first producing child, a tag emits
    /// every item it expands to, a failed sequence child
    /// fails the sequence, an empty entry expands successfully and emits
    /// nothing, and produced stacks split at their max size
    /// (`LootTable.createStackSplitter`). Returns whether the entry
    /// expanded, or an error when a modifier or nested roll aborts.
    /// `dynamic` and `slots` entries produce nothing here.
    /// This walks entries itself rather than reusing the pool `expand`
    /// above, whose expanded tag instead contributes one weighted
    /// candidate per member for a pool pick.
    fn contents_entry(
        &self,
        e: &Value,
        random: &mut R,
        out: &mut Vec<ItemStack>,
    ) -> std::result::Result<bool, ()> {
        let Some(_level) = horizon_world::loot::nesting::enter() else {
            return Ok(false);
        };
        if !self.conditions(e, random) {
            return Ok(false);
        }
        match &*full(e["type"].as_str().unwrap_or("")) {
            "minecraft:item" => {
                let Some(name) = e["name"].as_str().filter(|s| !s.is_empty()) else {
                    return Ok(false);
                };
                let mut stack = ItemStack::new(&full(name), 1);
                if self.modify(&e["modifier"], &mut stack, random) {
                    return Err(());
                }
                split_stack(self.items, stack, out);
                Ok(true)
            }
            "minecraft:tag" => {
                let items = self.tag_items(&e["items"]);
                // Expanded, `expand` yields one singleton per item and the
                // contents function runs each; unexpanded, the one singleton
                // emits every item. Either way every item is emitted and no
                // draw is taken (pinned by loot_empty_positions), except an
                // expanded empty tag, which expands to nothing.
                if e["expand"].as_bool() == Some(true) && items.is_empty() {
                    return Ok(false);
                }
                for item in &items {
                    let mut stack = ItemStack::new(item, 1);
                    if self.modify(&e["modifier"], &mut stack, random) {
                        return Err(());
                    }
                    split_stack(self.items, stack, out);
                }
                Ok(true)
            }
            "minecraft:loot_table" => {
                let mut sink = |_random: &mut R, stack: ItemStack, _emitted: bool| {
                    split_stack(self.items, stack, out);
                    false
                };
                if self.nested(e, random, &mut sink) {
                    return Err(());
                }
                Ok(true)
            }
            "minecraft:alternatives" => {
                for c in e["children"].as_array().into_iter().flatten() {
                    if self.contents_entry(c, random, out)? {
                        return Ok(true);
                    }
                }
                Ok(false)
            }
            "minecraft:group" => {
                for c in e["children"].as_array().into_iter().flatten() {
                    self.contents_entry(c, random, out)?;
                }
                Ok(true)
            }
            "minecraft:sequence" => {
                for c in e["children"].as_array().into_iter().flatten() {
                    if !self.contents_entry(c, random, out)? {
                        return Ok(false);
                    }
                }
                Ok(true)
            }
            "minecraft:empty" => Ok(true),
            _ => Ok(false),
        }
    }
    /// Expand entries; returns whether an entry succeeded (for alternatives).
    /// The last candidate field distinguishes emitted items from empty/deferred
    /// placeholders, without changing existing selection/modifier draws.
    fn expand(
        &self,
        e: &Value,
        random: &mut R,
        out: &mut Vec<(i32, ItemStack, Value, bool)>,
    ) -> bool {
        let Some(_level) = horizon_world::loot::nesting::enter() else {
            return false;
        };
        if !self.conditions(e, random) {
            return false;
        }
        let weight = Self::effective_weight(e, self.luck);
        match &*full(e["type"].as_str().unwrap_or("")) {
            "minecraft:item" => {
                let Some(name) = e["name"].as_str().filter(|s| !s.is_empty()) else {
                    return false;
                };
                if weight > 0 {
                    let stack = ItemStack::new(&full(name), 1);
                    out.push((weight, stack, e["modifier"].clone(), true));
                }
                true
            }
            "minecraft:alternatives" => {
                for child in e["children"].as_array().into_iter().flatten() {
                    if self.expand(child, random, out) {
                        return true;
                    }
                }
                false
            }
            "minecraft:group" => {
                for child in e["children"].as_array().into_iter().flatten() {
                    self.expand(child, random, out);
                }
                true
            }
            "minecraft:sequence" => {
                for child in e["children"].as_array().into_iter().flatten() {
                    if !self.expand(child, random, out) {
                        return false;
                    }
                }
                true
            }
            // DynamicLoot: what the block entity adds (a cracked decorated
            // pot's sherds), which `choose` emits.
            "minecraft:dynamic" => {
                if weight > 0 {
                    out.push((
                        weight,
                        ItemStack::new(DYNAMIC, 1),
                        e["modifier"].clone(),
                        true,
                    ));
                }
                true
            }
            // NestedLootTable: chosen by its weight like an item; `choose`
            // then rolls its table (an id or inline) and applies its functions.
            "minecraft:loot_table" => {
                if weight > 0 {
                    out.push((weight, ItemStack::new(NESTED, 1), e.clone(), true));
                }
                true
            }
            "minecraft:empty" => {
                if weight > 0 {
                    out.push((
                        weight,
                        ItemStack::new("minecraft:air", 0),
                        Value::Null,
                        false,
                    ));
                }
                true
            }
            // TagEntry: expanded, one candidate per item in the tag; not
            // expanded, one candidate that emits every item when chosen.
            "minecraft:tag" => {
                if e["expand"].as_bool().unwrap_or(false) {
                    if weight > 0 {
                        for item in self.tag_items(&e["items"]) {
                            out.push((
                                weight,
                                ItemStack::new_arc(Arc::from(item), 1),
                                e["modifier"].clone(),
                                true,
                            ));
                        }
                    }
                } else if weight > 0 {
                    out.push((weight, ItemStack::new(TAG, 1), e.clone(), true));
                }
                true
            }
            _ => false,
        }
    }
    /// A tag entry's `items` (`HolderSet`): a tag's members in `TagLoader`
    /// order, one item id, or a list of ids.
    fn tag_items(&self, v: &Value) -> Vec<String> {
        self.items.holder_set("item", v)
    }
    /// One `LootPool.addRandomItem`. Returns true when vanilla would have
    /// thrown out of the roll: the effective weights total in a wrapping
    /// Java `int`, and `nextInt` on a negative wrapped total throws
    /// "Bound must be positive" before drawing. The caller then aborts
    /// the roll, keeping the stacks emitted before the throw and drawing
    /// nothing for the throwing pick (see `evaluate_inner`).
    fn choose(&self, entries: &[Value], random: &mut R, sink: &mut LootSink<'_, R>) -> bool {
        let mut candidates = Vec::new();
        for e in entries {
            self.expand(e, random, &mut candidates);
        }
        if candidates.is_empty() {
            return false;
        }
        let total = candidates
            .iter()
            .fold(0i32, |total, c| total.wrapping_add(c.0));
        if total == 0 {
            return false;
        }
        let pick = if candidates.len() == 1 {
            0
        } else if total < 0 {
            return true;
        } else {
            let mut r = random.next_int_bound(total).unwrap_or(0);
            let mut chosen = 0;
            for (i, c) in candidates.iter().enumerate() {
                r -= c.0;
                if r < 0 {
                    chosen = i;
                    break;
                }
            }
            chosen
        };
        let (_, mut stack, modifiers, emitted) = candidates.swap_remove(pick);
        if &*stack.item == NESTED {
            return self.nested(&modifiers, random, sink);
        }
        if &*stack.item == DYNAMIC {
            // Each stack takes the entry's, the pool's and the table's functions.
            for stack in self.dynamic {
                let mut stack = stack.clone();
                if self.modify(&modifiers, &mut stack, random) || sink(random, stack, true) {
                    return true;
                }
            }
            return false;
        }
        if &*stack.item == TAG {
            for item in self.tag_items(&modifiers["items"]) {
                let mut stack = ItemStack::new_arc(Arc::from(item), 1);
                if self.modify(&modifiers["modifier"], &mut stack, random) {
                    return true;
                }
                if sink(random, stack, true) {
                    return true;
                }
            }
            return false;
        }
        if self.modify(&modifiers, &mut stack, random) {
            return true;
        }
        sink(random, stack, emitted)
    }
    /// `NestedLootTable.createItemStack`: the entry's table rolls into
    /// `sink` wrapped with the entry's functions, so each stack takes the
    /// entry's functions (and everything downstream of them) before the
    /// next stack is created, as vanilla's stream does. A table already
    /// rolling further out adds nothing.
    fn nested(&self, entry: &Value, random: &mut R, sink: &mut LootSink<'_, R>) -> bool {
        let Some(_level) = horizon_world::loot::nesting::enter() else {
            return false;
        };
        let (name, table) = match &entry["value"] {
            Value::String(name) => {
                let name = full(name);
                let table = self.items.loot.get(&name);
                (Some(name), table)
            }
            // An inline table is its own node of the JSON that holds it: it cannot loop.
            inline @ Value::Object(_) => (None, Some(inline)),
            _ => return false,
        };
        let Some(table) = table else {
            return false;
        };
        let entered = name.as_deref().is_none_or(|name| {
            NESTED_ROLLS.with(|v| {
                let mut v = v.borrow_mut();
                let fresh = !v.iter().any(|n| n == name);
                if fresh {
                    v.push(name.to_owned());
                }
                fresh
            })
        });
        if !entered {
            return false;
        }
        // Stacks the nested roll emitted before throwing stay emitted
        // (each already took the entry's and downstream modifiers as it
        // was created, as in vanilla and the world engine); a throw from
        // any of them unwinds the inner roll and aborts the outer one.
        let mut entry_sink = |random: &mut R, mut stack: ItemStack, _emitted: bool| -> bool {
            if self.modify(&entry["modifier"], &mut stack, random) {
                return true;
            }
            sink(random, stack, true)
        };
        let aborted = self.evaluate_inner(table, random, &mut entry_sink);
        if name.is_some() {
            NESTED_ROLLS.with(|v| v.borrow_mut().pop());
        }
        aborted
    }
    /// An enchantment function's `options` (`HolderSet`): a tag, a list or
    /// one id; every enchantment when absent (`registryAccess().listElements`).
    fn enchant_pool(e: &crate::enchant::Enchantments, options: &Value) -> Vec<Arc<str>> {
        match options {
            Value::String(s) => match s.strip_prefix('#') {
                Some(tag) => e.tag(&loot_namespaced(tag)).to_vec(),
                None => vec![Arc::from(loot_namespaced(s))],
            },
            Value::Array(a) => a
                .iter()
                .filter_map(|x| Some(Arc::from(loot_namespaced(x.as_str()?))))
                .collect(),
            _ => e.list.iter().map(|x| Arc::clone(&x.id)).collect(),
        }
    }
    /// Apply a modifier chain to `stack`. Returns true when vanilla would
    /// have thrown out of the roll mid-chain (an enchantment selection's
    /// `WeightedRandom` throw): the chain stops immediately with no
    /// further draws, the throwing stack is discarded by the caller (it
    /// was never accepted), and the roll aborts. A legitimately empty
    /// selection (`Ok(None)` from `weighted`) does not abort.
    /// `map` is the exploration map the stack waits for ([`Self::modify`]).
    fn modifiers(
        &self,
        m: &Value,
        stack: &mut ItemStack,
        map: &mut Option<horizon_world::loot::ExplorationMap>,
        random: &mut R,
    ) -> bool {
        let Some(_level) = horizon_world::loot::nesting::enter() else {
            return false;
        };
        let list: Vec<&Value> = match m {
            Value::Array(a) => a.iter().collect(),
            Value::Object(_) | Value::String(_) => vec![m],
            _ => return false,
        };
        for f in list {
            if f.is_string() {
                if self.run_named(f, stack, map, random) {
                    return true;
                }
                continue;
            }
            if !self.conditions(f, random) {
                continue;
            }
            match &*full(f["type"].as_str().or(f["function"].as_str()).unwrap_or("")) {
                // These read the tool, the block or the attacker, which a command
                // doesn't have: vanilla refuses them.
                "minecraft:apply_bonus"
                | "minecraft:copy_state"
                | "minecraft:enchanted_count_increase"
                    if self.command.is_some() => {}
                "minecraft:set_count" => {
                    let n = Self::int_number(&f["count"], random);
                    let base = if f["add"].as_bool() == Some(true) {
                        stack.count as i32
                    } else {
                        0
                    };
                    let total = base.saturating_add(n).max(0);
                    // `ItemStack.getCount` of a discarded stack stays 0.
                    if &*stack.item != "minecraft:air" {
                        stack.count = total as u32;
                    }
                }
                // SetItemDamageFunction.run: check damageability before the
                // float provider, so ineligible stacks do not draw randomness.
                "minecraft:set_damage" => {
                    let component = |id| stack.data().and_then(|data| data.other(id));
                    if stack.count == 0
                        || component("minecraft:unbreakable").is_some()
                        || component("!minecraft:max_damage").is_some()
                        || component("!minecraft:damage").is_some()
                    {
                        continue;
                    }
                    let max = match component("minecraft:max_damage") {
                        Some(horizon_core::nbt::Tag::Int(value)) => {
                            u32::try_from(*value).unwrap_or(0)
                        }
                        _ => self
                            .items
                            .get(&stack.item)
                            .map_or(0, |info| info.max_damage),
                    };
                    if max == 0 {
                        continue;
                    }
                    let base = if f["add"].as_bool() == Some(true) {
                        1.0 - stack.damage as f32 / max as f32
                    } else {
                        0.0
                    };
                    let remaining = (Self::number(&f["damage"], random) + base).clamp(0.0, 1.0);
                    stack.damage = ((1.0 - remaining) * max as f32).floor() as u32;
                }
                "minecraft:apply_bonus" => {
                    let level = self.bonus_level(f["enchantment"].as_str().unwrap_or(""), random);
                    let count = stack.count as i32;
                    let params = &f["parameters"];
                    stack.count = match &*full(f["formula"].as_str().unwrap_or("")) {
                        "minecraft:ore_drops" if level > 0 => {
                            let bound = level.saturating_add(2);
                            let bonus = (random.next_int_bound(bound).unwrap_or(0) - 1).max(0);
                            count.saturating_mul(bonus + 1)
                        }
                        "minecraft:uniform_bonus_count" => {
                            let multiplier = params["bonusMultiplier"].as_i64().unwrap_or(1) as i32;
                            let bound = multiplier.saturating_mul(level).saturating_add(1).max(1);
                            count.saturating_add(random.next_int_bound(bound).unwrap_or(0))
                        }
                        "minecraft:binomial_with_bonus_count" => {
                            let (extra, p) = (
                                params["extra"].as_i64().unwrap_or(0) as i32,
                                params["probability"].as_f64().unwrap_or(0.0) as f32,
                            );
                            let mut n = count;
                            for _ in 0..level.saturating_add(extra) {
                                if random.next_float() < p {
                                    n = n.saturating_add(1);
                                }
                            }
                            n
                        }
                        _ => count,
                    }
                    .max(0) as u32;
                }
                "minecraft:enchanted_count_increase" => {
                    // Attacker's level x count, rounded (looting).
                    let level =
                        self.attacker_level(f["enchantment"].as_str().unwrap_or(""), random);
                    if level > 0 {
                        let add = level as f32 * Self::number(&f["count"], random);
                        // ItemStack.grow: an int sum, which wraps as in Java.
                        // Math.round(float): ties go up, so -1.5 adds -1.
                        let add = horizon_core::jmath::round_f32(add);
                        let count = (stack.count as i32).wrapping_add(add);
                        stack.count = count.max(0) as u32;
                        if let Some(limit) = f["limit"].as_i64().filter(|l| *l > 0) {
                            stack.count = stack.count.min(limit as u32);
                        }
                    }
                }
                // CopyBlockState: the listed properties of the broken block
                // become the item's `block_state` component.
                "minecraft:copy_state" => {
                    use horizon_core::nbt::Tag;
                    let mut copied = match stack.data().and_then(|d| d.other(BLOCK_STATE)) {
                        Some(Tag::Compound(c)) => c.clone(),
                        _ => Default::default(),
                    };
                    for name in f["properties"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(Value::as_str)
                    {
                        if let Some(value) = self.properties.get(name) {
                            copied.insert(name.into(), Tag::String(value.as_str().into()));
                        }
                    }
                    if !copied.is_empty() {
                        stack
                            .data_mut()
                            .set_other(BLOCK_STATE, Some(Tag::Compound(copied)));
                    }
                }
                // ApplyExplosionDecay: each item survives with 1 / radius.
                "minecraft:explosion_decay" => {
                    if let Some(radius) = self.explosion_radius {
                        let probability = 1.0 / radius;
                        stack.count = (0..stack.count)
                            .filter(|_| random.next_float() <= probability)
                            .count() as u32;
                    }
                }
                // SetPotionFunction (the barter's fire resistance potions).
                "minecraft:set_potion" => {
                    if let Some(id) = f["id"].as_str() {
                        *stack = std::mem::replace(stack, ItemStack::new("minecraft:air", 0))
                            .with_potion(&full(id));
                    }
                }
                // EnchantWithLevelsFunction: EnchantmentHelper.enchantItem on
                // the context's random (the End cities' gear).
                "minecraft:enchant_with_levels" => {
                    let cost = Self::int_number(&f["levels"], random);
                    let e = &self.items.enchantments;
                    let pool = Self::enchant_pool(e, &f["options"]);
                    let chosen = match e.select_aborting(self.items, random, stack, cost, &pool) {
                        Ok(chosen) => chosen,
                        Err(_) => return true,
                    };
                    // EnchantmentHelper.enchantItem: a book becomes one
                    // enchanted book (the fresh stack's count).
                    if &*stack.item == "minecraft:book" {
                        *stack = ItemStack::new("minecraft:enchanted_book", 1);
                    }
                    for (id, level) in chosen {
                        stack.enchant(&id, level);
                    }
                }
                // EnchantRandomlyFunction: one enchantment the item accepts,
                // at a level between its min and max.
                "minecraft:enchant_randomly" => {
                    let e = &self.items.enchantments;
                    let book = &*stack.item == "minecraft:book";
                    let only_compatible = f["only_compatible"].as_bool().unwrap_or(true);
                    let options: Vec<_> = Self::enchant_pool(e, &f["options"])
                        .into_iter()
                        .filter_map(|id| e.get(&id))
                        .filter(|entry| {
                            book || !only_compatible
                                || e.can_enchant(self.items, &entry.id, &stack.item)
                        })
                        .collect();
                    if options.is_empty() {
                        continue;
                    }
                    let entry =
                        options[random.next_int_bound(options.len() as i32).unwrap_or(0) as usize];
                    let max = entry.max_level.max(1);
                    // `Mth.nextInt(random, 1, max)`: a single-level
                    // enchantment (Mending) returns 1 without drawing, so the
                    // rolls after this one keep vanilla's sequence.
                    let level = if max <= 1 {
                        1
                    } else {
                        1 + random.next_int_bound(max as i32).unwrap_or(0) as u32
                    };
                    if book {
                        *stack = ItemStack::new("minecraft:enchanted_book", 1);
                    }
                    stack.enchant(&entry.id, level);
                }
                "minecraft:limit_count" => {
                    let count =
                        horizon_world::loot::limited_count(&f["limit"], stack.count as i32, |v| {
                            Self::int_number(v, random)
                        });
                    stack.count = count.max(0) as u32;
                }
                // SetNameFunction.run: the component the target names
                // (custom_name by default), set as a chest's roll sets it. As in
                // the main loot engine, an `entity` resolver is not modelled.
                "minecraft:set_name" if !f["name"].is_null() => {
                    let target = f["target"].as_str().unwrap_or("custom_name");
                    let id = format!("minecraft:{target}");
                    stack.data_mut().set_loot_name(&id, &f["name"]);
                    stack.tidy();
                }
                // SetAttributesFunction: each modifier's slot is picked
                // from its groups, then its amount drawn, in order
                // (`updateModifiers`); `replace` (default true) starts
                // from no modifiers, otherwise from the stack's effective
                // ones (its own component, else its item type's defaults).
                "minecraft:set_attributes" => {
                    let mut additions: Vec<horizon_world::loot::AttributeAddition> = Vec::new();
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
                            [random.next_int_bound(slots.len() as i32).unwrap_or(0) as usize]
                            .clone();
                        let amount = Self::number(&m["amount"], random);
                        additions.push((
                            loot_namespaced(m["id"].as_str().unwrap_or("")),
                            loot_namespaced(m["attribute"].as_str().unwrap_or("")),
                            m["operation"].as_str().unwrap_or("add_value").to_owned(),
                            f64::from(amount),
                            slot,
                        ));
                    }
                    let seed: Vec<horizon_world::loot::AttributeAddition> = stack
                        .default_attribute_modifiers(self.items)
                        .iter()
                        .map(|r| {
                            (
                                r.id.clone(),
                                r.attribute.clone(),
                                r.operation.clone(),
                                r.amount,
                                r.slot.clone(),
                            )
                        })
                        .collect();
                    let tag = horizon_world::loot::attribute_modifiers_tag(
                        &seed,
                        f["replace"].as_bool().unwrap_or(true),
                        &additions,
                    );
                    stack
                        .data_mut()
                        .set_other("minecraft:attribute_modifiers", Some(tag));
                }
                // CopyNameFunction: the source Nameable's custom name
                // becomes the stack's `custom_name` (an unnamed source
                // clears it); a source the context does not carry leaves
                // the stack alone.
                "minecraft:copy_name" => {
                    use horizon_core::nbt::Tag;
                    let source = f["source"].as_str().unwrap_or("");
                    let name: Option<Option<Tag>> = if source == "block_entity" {
                        horizon_world::loot::current_native_loot_place().and_then(|place| {
                            let named = place.block_entity.is_some()
                                || place.block_entity_components.is_some();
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
                        self.source_entity(source).map(|e| e.custom_name.clone())
                    };
                    if let Some(name) = name {
                        stack.data_mut().set_other("minecraft:custom_name", name);
                    }
                }
                // CopyCustomDataFunction: the provider's tag (the block
                // entity's saved tag, or the entity's carried save) copied
                // into `custom_data` by the operations. Command storage
                // is not carried into loot contexts, so that provider
                // reads as absent here.
                "minecraft:copy_custom_data" => {
                    use horizon_core::nbt::Tag;
                    let provider = &f["source"];
                    // NbtProviders.CODEC accepts the context target inline, too.
                    let target = match provider["type"].as_str() {
                        Some(kind) if full(kind) == "minecraft:context" => {
                            provider["target"].as_str()
                        }
                        _ => provider.as_str(),
                    };
                    let place;
                    let live;
                    let source_tag = match (target, self.target_nbt) {
                        (Some("this"), Some(read)) => {
                            live = read();
                            live.as_ref()
                        }
                        (Some("block_entity"), _) => {
                            place = horizon_world::loot::current_native_loot_place();
                            place.as_ref().and_then(|p| p.block_entity.as_ref())
                        }
                        (Some(target), _) => {
                            self.source_entity(target).and_then(|e| e.nbt.as_ref())
                        }
                        (None, _) => None,
                    };
                    if let Some(source_tag) = source_tag {
                        let mut data =
                            match stack.data().and_then(|d| d.other("minecraft:custom_data")) {
                                Some(Tag::Compound(map)) => map.clone(),
                                _ => horizon_core::nbt::Compound::new(),
                            };
                        if horizon_world::loot::apply_copy_ops(&mut data, source_tag, &f["ops"]) {
                            stack
                                .data_mut()
                                .set_other("minecraft:custom_data", Some(Tag::Compound(data)));
                        }
                    }
                }
                // SetContainerContents: the entries roll into the named
                // container component of the output stack, replacing what
                // it held (`ContainerComponentManipulator.setContents`).
                "minecraft:set_contents" => {
                    let component = loot_namespaced(f["component"].as_str().unwrap_or(""));
                    if stack.count > 0
                        && &*stack.item != "minecraft:air"
                        && matches!(
                            component.as_str(),
                            "minecraft:container"
                                | "minecraft:bundle_contents"
                                | "minecraft:charged_projectiles"
                        )
                    {
                        let mut contents: Vec<ItemStack> = Vec::new();
                        for entry in f["entries"].as_array().into_iter().flatten() {
                            if self.contents_entry(entry, random, &mut contents).is_err() {
                                return true;
                            }
                        }
                        contents.retain(|s| s.count > 0 && &*s.item != "minecraft:air");
                        match component.as_str() {
                            "minecraft:container" => {
                                stack.data_mut().container = contents
                                    .into_iter()
                                    .enumerate()
                                    .filter_map(|(i, s)| u8::try_from(i).ok().map(|slot| (slot, s)))
                                    .collect();
                            }
                            "minecraft:bundle_contents" => {
                                let data = stack.data_mut();
                                data.bundle_contents = contents;
                                data.bundle_selected = Default::default();
                            }
                            _ => stack.data_mut().charged = contents,
                        }
                    }
                }
                // ModifyContainerContents: the modifier runs over each
                // stack the named container component already holds
                // (`ContainerComponentManipulator.modifyItems`): no
                // component, no work; empty contents skip the modifier,
                // each result is limited to its max stack size, and
                // container slots keep their indices
                // (`ItemContainerContents.fromItems`: empties are holes,
                // only the trailing end is trimmed).
                "minecraft:modify_contents" => {
                    let component = loot_namespaced(f["component"].as_str().unwrap_or(""));
                    if stack.count > 0
                        && &*stack.item != "minecraft:air"
                        && matches!(
                            component.as_str(),
                            "minecraft:container"
                                | "minecraft:bundle_contents"
                                | "minecraft:charged_projectiles"
                        )
                        && stack.data().is_some_and(|d| d.sets_component(&component))
                    {
                        let held: Vec<(Option<u8>, ItemStack)> = match component.as_str() {
                            "minecraft:container" => {
                                let mut held = stack
                                    .data()
                                    .map(|d| d.container.clone())
                                    .unwrap_or_default();
                                held.sort_by_key(|(slot, _)| *slot);
                                held.into_iter()
                                    .map(|(s, stack)| (Some(s), stack))
                                    .collect()
                            }
                            "minecraft:bundle_contents" => stack
                                .data()
                                .map(|d| d.bundle_contents.clone())
                                .unwrap_or_default()
                                .into_iter()
                                .map(|s| (None, s))
                                .collect(),
                            _ => stack
                                .data()
                                .map(|d| d.charged.clone())
                                .unwrap_or_default()
                                .into_iter()
                                .map(|s| (None, s))
                                .collect(),
                        };
                        let mut modified: Vec<(Option<u8>, ItemStack)> = Vec::new();
                        for (slot, mut inner) in held {
                            if inner.count == 0 || &*inner.item == "minecraft:air" {
                                continue;
                            }
                            if self.modify(&f["modifier"], &mut inner, random) {
                                return true;
                            }
                            if inner.count == 0 || &*inner.item == "minecraft:air" {
                                continue;
                            }
                            let max = inner.max_stack_size(self.items);
                            inner.count = inner.count.min(max);
                            modified.push((slot, inner));
                        }
                        match component.as_str() {
                            "minecraft:container" => {
                                stack.data_mut().container = modified
                                    .into_iter()
                                    .filter_map(|(slot, s)| slot.map(|slot| (slot, s)))
                                    .collect();
                            }
                            "minecraft:bundle_contents" => {
                                let data = stack.data_mut();
                                data.bundle_contents =
                                    modified.into_iter().map(|(_, s)| s).collect();
                                data.bundle_selected = Default::default();
                            }
                            _ => {
                                stack.data_mut().charged =
                                    modified.into_iter().map(|(_, s)| s).collect();
                            }
                        }
                    }
                }
                // SetContainerLootTable: the `container_loot` component.
                "minecraft:set_loot_table" => {
                    use horizon_core::nbt::Tag;
                    if stack.count > 0 && &*stack.item != "minecraft:air" {
                        let mut fields = vec![(
                            "loot_table",
                            Tag::String(
                                loot_namespaced(f["loot_table_id"].as_str().unwrap_or(""))
                                    .as_str()
                                    .into(),
                            ),
                        )];
                        if let Some(seed) = f["seed"].as_i64().filter(|s| *s != 0) {
                            fields.push(("seed", Tag::Long(seed)));
                        }
                        stack
                            .data_mut()
                            .set_other("minecraft:container_loot", Some(Tag::compound(fields)));
                    }
                }
                // FillPlayerHeadFunction: a player head takes the target
                // player's profile.
                "minecraft:fill_player_head" => {
                    if &*stack.item == "minecraft:player_head" {
                        let name = f["entity"].as_str().unwrap_or("this");
                        if let Some(profile) =
                            self.source_entity(name).and_then(|e| e.profile.clone())
                        {
                            stack
                                .data_mut()
                                .set_other("minecraft:profile", Some(profile));
                        }
                    }
                }
                // SetFireworksFunction: the flight duration and the
                // explosions list operation over the `fireworks` component
                // the stack already has.
                "minecraft:set_fireworks" => {
                    let (mut flight, mut explosions) = stack
                        .data()
                        .and_then(|d| d.fireworks.clone())
                        .unwrap_or((0, Vec::new()));
                    if let Some(duration) = f["flight_duration"].as_i64() {
                        flight = (duration & 0xFF) as u8;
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
                        explosions = horizon_world::loot::list_operation_capped(
                            &spec,
                            explosions,
                            256,
                            |v| {
                                let p = horizon_world::loot::explosion_from_json(v);
                                crate::firework::FireworkExplosion {
                                    shape: crate::firework::FireworkShape::from_name(&p.shape),
                                    colors: p.colors.iter().map(|c| *c as u32).collect(),
                                    fade: p.fade_colors.iter().map(|c| *c as u32).collect(),
                                    trail: p.trail,
                                    twinkle: p.twinkle,
                                }
                            },
                        );
                    }
                    stack.data_mut().fireworks = Some((flight, explosions));
                }
                // SetFireworkExplosionFunction: the fields it names over
                // the `firework_explosion` component the stack already has.
                "minecraft:set_firework_explosion" => {
                    let ints = |key: &str| {
                        f[key].as_array().map(|list| {
                            list.iter()
                                .filter_map(Value::as_i64)
                                .map(|n| n as u32)
                                .collect::<Vec<u32>>()
                        })
                    };
                    let data = stack.data_mut();
                    let explosion = data.firework_explosion.get_or_insert_default();
                    if let Some(shape) = f["shape"].as_str() {
                        explosion.shape = crate::firework::FireworkShape::from_name(shape);
                    }
                    if let Some(colors) = ints("colors") {
                        explosion.colors = colors;
                    }
                    if let Some(fade) = ints("fade_colors") {
                        explosion.fade = fade;
                    }
                    if let Some(trail) = f["has_trail"].as_bool() {
                        explosion.trail = trail;
                    }
                    if let Some(twinkle) = f["has_twinkle"].as_bool() {
                        explosion.twinkle = twinkle;
                    }
                }
                // CopyComponentsFunction: the source getter's components,
                // filtered by `include`/`exclude`, applied over the
                // stack's own. The block entity's collected components
                // are carried; an entity contributes the ones
                // `LootEntity::components` names.
                "minecraft:copy_components" => {
                    use horizon_core::nbt::Tag;
                    let source = f["source"].as_str().unwrap_or("");
                    let map: Vec<(String, Tag)> = if source == "block_entity" {
                        horizon_world::loot::current_native_loot_place()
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
                        self.source_entity(source)
                            .map(horizon_world::loot::LootEntity::components)
                            .unwrap_or_default()
                    };
                    let listed = |key: &str| -> Option<Vec<String>> {
                        f[key].as_array().map(|list| {
                            list.iter()
                                .filter_map(Value::as_str)
                                .map(loot_namespaced)
                                .collect()
                        })
                    };
                    let include = listed("include");
                    let exclude = listed("exclude");
                    for (id, tag) in map {
                        let included = include.as_ref().is_none_or(|l| l.contains(&id));
                        let excluded = exclude.as_ref().is_some_and(|l| l.contains(&id));
                        if included && !excluded {
                            // `ItemStack.set` drops a value equal to the item's own
                            // default: an empty container copied from the block
                            // entity leaves no component, and clears one an earlier
                            // function set.
                            if matches!(
                                id.as_str(),
                                "minecraft:container"
                                    | "minecraft:bees"
                                    | "minecraft:banner_patterns"
                            ) && matches!(&tag, Tag::List(l) if l.is_empty())
                            {
                                if stack.data().is_some() {
                                    stack.data_mut().set_loot_component(&id, &None);
                                }
                                continue;
                            }
                            stack.data_mut().set_loot_component(&id, &Some(tag));
                        }
                    }
                    // A temperate chicken's variant is an egg's own.
                    crate::item_data::clean_stack(stack, &self.items.component_defaults);
                }
                // SetRandomDyesFunction: that many dye colours picked at
                // random and mixed in (`DyedItemColor.applyDyes` also
                // takes the stack down to one).
                "minecraft:set_random_dyes" => {
                    let rolls = Self::int_number(&f["number_of_dyes"], random);
                    if rolls > 0 {
                        let dyes: Vec<usize> = (0..rolls)
                            .map(|_| random.next_int_bound(16).unwrap_or(0) as usize)
                            .collect();
                        let current = stack.data().and_then(|d| d.dyed_color);
                        stack.count = 1;
                        stack.data_mut().dyed_color =
                            Some(horizon_world::loot::apply_dyes(current, &dyes));
                    }
                }
                // SetRandomPotionFunction: one potion from `options`
                // (or the whole registry when it names none) becomes the
                // stack's `potion_contents` potion, its custom fields kept.
                "minecraft:set_random_potion" => {
                    let pick: Option<String> = if f["options"].is_null() {
                        let pick = random
                            .next_int_bound(horizon_world::loot::VANILLA_POTIONS.len() as i32)
                            .unwrap_or(0) as usize;
                        Some(horizon_world::loot::VANILLA_POTIONS[pick].to_owned())
                    } else {
                        let options: Vec<String> = match &f["options"] {
                            Value::String(s) if s.starts_with('#') => {
                                let tag = horizon_world::datafix::dynamic::namespaced(
                                    s.trim_start_matches('#'),
                                );
                                self.items
                                    .potion_tag_order
                                    .get(&tag)
                                    .cloned()
                                    .unwrap_or_default()
                            }
                            Value::String(s) => vec![s.clone()],
                            Value::Array(a) => a
                                .iter()
                                .filter_map(Value::as_str)
                                .map(str::to_owned)
                                .collect(),
                            _ => Vec::new(),
                        };
                        if options.is_empty() {
                            None
                        } else {
                            let pick =
                                random.next_int_bound(options.len() as i32).unwrap_or(0) as usize;
                            Some(loot_namespaced(&options[pick]))
                        }
                    };
                    if let Some(id) = pick {
                        *stack = std::mem::replace(stack, ItemStack::new("minecraft:air", 0))
                            .with_potion(&id);
                    }
                }
                "minecraft:set_components" => {
                    let applied = apply_components(stack, &f["components"], self.items);
                    // The patch replaces or removes the `map_id` the search would set.
                    if applied
                        && f["components"]
                            .as_object()
                            .into_iter()
                            .flatten()
                            .any(|(key, _)| {
                                loot_namespaced(key.trim_start_matches('!')) == "minecraft:map_id"
                            })
                    {
                        *map = None;
                    }
                }
                "minecraft:sequence" => {
                    if self.modifiers(&f["functions"], stack, map, random) {
                        return true;
                    }
                }
                "minecraft:filtered" => {
                    if self.filtered(f, stack, map, random) {
                        return true;
                    }
                }
                "minecraft:discard" => {
                    *stack = ItemStack::new("minecraft:air", 0);
                    *map = None;
                }
                "minecraft:exploration_map" => {
                    if !stack.is_empty() {
                        *map = Some(horizon_world::loot::ExplorationMap::from_json(f));
                    }
                }
                // A mod's own kind: the function hook changes the stack, as it
                // does in the main loot engine.
                k if k.contains(':') && !k.starts_with("minecraft:") => {
                    let ctx = self.native_loot_context(random);
                    mod_function(k, f, &ctx, stack, |kind, data, ctx, stack| {
                        horizon_world::loot::native_invoke_loot_function(
                            kind, data, ctx, stack, self.items,
                        );
                    });
                }
                // Every other vanilla function is the world's loot engine's.
                _ => self.shared_function(f, stack, map, random),
            }
        }
        false
    }
}

/// An id as written in a table, with the `minecraft` namespace its codecs
/// default a bare or empty-namespace name to.
fn loot_namespaced(id: &str) -> String {
    horizon_world::datafix::dynamic::namespaced(id)
}

/// `value` as `OptionalFieldCodec` reads it: a field written as `null` is absent.
fn without_nulls(value: &Value) -> Value {
    match value {
        Value::Object(fields) => fields
            .iter()
            .filter(|(_, v)| !v.is_null())
            .map(|(k, v)| (k.clone(), without_nulls(v)))
            .collect(),
        Value::Array(values) => values.iter().map(without_nulls).collect(),
        _ => value.clone(),
    }
}

/// `SetComponentsFunction.run`: `ItemStack.applyComponentsAndValidate` with
/// the patch (`!id` removes a component), so a patch whose result fails
/// `validateStrict` — count over a lowered max stack size, max damage beside
/// stackability, an over-size or overweight contained stack — reverts to the
/// pre-patch stack whole, as vanilla's `restorePatch` does. The validating
/// port is the one `/item modify` uses; modelled components (a potion's
/// contents, a book's pages) land in their fields through it too.
fn apply_components(stack: &mut ItemStack, patch: &Value, items: &Items) -> bool {
    use horizon_core::nbt::Tag;
    let mut compound = horizon_core::nbt::Compound::new();
    for (key, value) in patch.as_object().into_iter().flatten() {
        let (removed, id) = key
            .strip_prefix('!')
            .map_or((false, &**key), |id| (true, id));
        let id = if id.contains(':') {
            id.to_owned()
        } else {
            format!("minecraft:{id}")
        };
        let value = if removed {
            Tag::compound(Vec::<(&str, Tag)>::new())
        } else {
            crate::item_data::component_json_to_tag(&id, value)
        };
        let key = if removed { format!("!{id}") } else { id };
        compound.insert(key.as_str().into(), value);
    }
    crate::item_data::apply_components_and_validate(stack, &compound, items)
}

/// The items engine's stack as the loot engine's (`LootStack`), for a mod's
/// function hook: the parts of it the hook can change and the engine takes
/// back. Saved components retain their exact NBT types.
fn loot_of(stack: &ItemStack) -> horizon_world::loot::LootStack {
    let mut components: Vec<(String, Option<horizon_core::nbt::Tag>)> = Vec::new();
    if let Some(data) = stack.data() {
        for (id, value) in &data.other {
            components.push((id.clone(), Some(value.clone())));
        }
        if let Some(name) = &data.custom_name {
            components.push(("minecraft:custom_name".to_owned(), Some(name.clone())));
        }
        if let Some(trim) = &data.trim {
            components.push((
                "minecraft:trim".to_owned(),
                Some(crate::item_data::trim::to_nbt(trim)),
            ));
        }
    }
    horizon_world::loot::LootStack {
        item: stack.item.to_string(),
        count: stack.count as i32,
        damage: stack.damage as i32,
        enchantments: stack
            .crafting_enchantments()
            .iter()
            .map(|(id, level)| (id.to_string(), *level as i32))
            .collect(),
        potion: stack.potion().map(str::to_owned),
        map: false,
        exploration: None,
        ominous_amplifier: stack
            .data()
            .and_then(|d| d.ominous_amplifier)
            .map(i32::from),
        stew_effects: stack
            .data()
            .map(|d| {
                d.stew_effects
                    .iter()
                    .map(|(effect, ticks)| (effect.to_string(), *ticks))
                    .collect()
            })
            .unwrap_or_default(),
        names: Vec::new(),
        components,
    }
}

/// What a mod's loot function left in its stack, applied to the engine's.
/// Only what changed is written, so a field the hook did not touch keeps the
/// engine's own form of it.
fn apply_loot(
    before: &horizon_world::loot::LootStack,
    after: &horizon_world::loot::LootStack,
    stack: &mut ItemStack,
) {
    if after.item != before.item {
        stack.item = Arc::from(after.item.as_str());
    }
    if after.count != before.count {
        stack.count = after.count.max(0) as u32;
    }
    if after.damage != before.damage {
        stack.damage = after.damage.max(0) as u32;
    }
    if after.enchantments != before.enchantments {
        let levels = after
            .enchantments
            .iter()
            .filter(|(_, level)| *level > 0)
            .map(|(id, level)| (Arc::from(id.as_str()), *level as u32))
            .collect();
        stack.set_crafting_enchantments(levels);
    }
    if after.potion != before.potion {
        stack.data_mut().potion = after.potion.as_deref().map(Arc::from);
    }
    if after.ominous_amplifier != before.ominous_amplifier {
        stack.data_mut().ominous_amplifier = after.ominous_amplifier.map(|a| a.clamp(0, 255) as u8);
    }
    if after.stew_effects != before.stew_effects {
        stack.data_mut().stew_effects = after
            .stew_effects
            .iter()
            .map(|(effect, ticks)| (Arc::from(effect.as_str()), *ticks))
            .collect();
    }
    // `SetNameFunction`'s components: the names the hook set.
    for (id, text) in &after.names {
        if !before.names.iter().any(|(i, t)| i == id && t == text) {
            stack.data_mut().set_loot_name(id, text);
        }
    }
    // `SetComponentsFunction`'s patch: the components the hook changed or
    // added are set, and the ones it dropped (gone from the stack) removed.
    for (id, value) in &after.components {
        // Replay changed per-ID sequences in order, not unchanged captured values:
        // an unrelated patch must not undo a separately edited loot name.
        let unchanged = before
            .components
            .iter()
            .filter(|(key, _)| key == id)
            .map(|(_, value)| value)
            .eq(after
                .components
                .iter()
                .filter(|(key, _)| key == id)
                .map(|(_, value)| value));
        if !unchanged {
            stack.data_mut().set_loot_component(id, value);
        }
    }
    for (id, _) in &before.components {
        if !after.components.iter().any(|(i, _)| i == id) {
            stack.data_mut().set_loot_component(id, &None);
        }
    }
    stack.tidy();
}

/// `native_invoke_loot_function` with the items engine's stack: the stack as the
/// loot engine's, the hook, and back what it changed. `hook` is the hook
/// point (`horizon_world::loot::native_invoke_loot_function`); a test passes its own.
fn mod_function(
    kind: &str,
    data: &Value,
    ctx: &horizon_world::loot::LootContext<'_>,
    stack: &mut ItemStack,
    hook: impl FnOnce(
        &str,
        &Value,
        &horizon_world::loot::LootContext<'_>,
        &mut horizon_world::loot::LootStack,
    ),
) {
    let before = loot_of(stack);
    let mut after = before.clone();
    hook(kind, data, ctx, &mut after);
    apply_loot(&before, &after, stack);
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

/// One `MobEffectInstance` of an `apply_effects` consume effect (its codec's defaults).
/// `DeathProtection.CODEC`: the `death_effects` of a `minecraft:death_protection`
/// component, in order (`applyEffects` runs each one). A missing or empty
/// list, as in `death_protection={}`, has none.
pub fn parse_death_effects(
    component: &Value,
) -> std::result::Result<Vec<ConsumeEffect>, horizon_core::json_nbt::JsonNbtError> {
    parse_consumable(&serde_json::json!({"on_consume_effects": component.get("death_effects").cloned().unwrap_or_else(|| serde_json::json!([]))})).map(|value| value.effects)
}

#[cfg(test)]
mod death_effects_tests {
    use super::*;
    #[test]
    fn the_totems_component_reads_clear_then_three_effects() {
        let totem = serde_json::json!({"death_effects": [
            {"type": "minecraft:clear_all_effects"},
            {"type": "minecraft:apply_effects", "effects": [
                {"amplifier": 1, "duration": 900, "id": "minecraft:regeneration", "show_icon": true},
                {"amplifier": 1, "duration": 100, "id": "minecraft:absorption", "show_icon": true},
                {"duration": 800, "id": "minecraft:fire_resistance", "show_icon": true}
            ]}
        ]});
        let effects = parse_death_effects(&totem).unwrap();
        assert_eq!(effects.len(), 2);
        assert_eq!(effects[0], ConsumeEffect::ClearAllEffects);
        let ConsumeEffect::ApplyEffects {
            effects,
            probability,
        } = &effects[1]
        else {
            panic!("second effect is apply_effects");
        };
        assert_eq!(*probability, 1.0);
        let ids: Vec<_> = effects
            .iter()
            .map(|e| (e.id.as_str(), e.duration, e.amplifier))
            .collect();
        assert_eq!(
            ids,
            [
                ("minecraft:regeneration", 900, 1),
                ("minecraft:absorption", 100, 1),
                ("minecraft:fire_resistance", 800, 0)
            ]
        );
    }
    #[test]
    fn an_empty_component_has_no_effects() {
        assert!(
            parse_death_effects(&serde_json::json!({}))
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn effect_flags_read_as_bytes_too() {
        let spec = consume_effect_spec(&serde_json::json!({
            "id": "minecraft:nausea",
            "duration": 40,
            "show_particles": 0,
            "show_icon": 0
        }))
        .unwrap();
        assert!(!spec.show_particles && !spec.show_icon);
        let spec = consume_effect_spec(
            &serde_json::json!({"id": "minecraft:nausea", "show_particles": 1}),
        )
        .unwrap();
        assert!(spec.show_particles && spec.show_icon);
        assert_eq!(json_flag(&serde_json::json!(true)), Some(true));
        assert_eq!(json_flag(&serde_json::json!("x")), None);
    }
}

/// A flag as `Codec.BOOL` reads it: a boolean, or a number (a component's
/// `0b`/`1b` arrives as a number through NBT), non-zero being true.
fn json_flag(v: &Value) -> Option<bool> {
    v.as_bool().or_else(|| v.as_f64().map(|n| n != 0.0))
}

fn consume_effect_spec(e: &Value) -> Option<ConsumeEffectSpec> {
    let flag = |key: &str, default: bool| e.get(key).and_then(json_flag).unwrap_or(default);
    Some(ConsumeEffectSpec {
        id: e.get("id")?.as_str()?.to_string(),
        duration: e.get("duration").and_then(|d| d.as_i64()).unwrap_or(0) as i32,
        amplifier: e.get("amplifier").and_then(|a| a.as_i64()).unwrap_or(0) as i32,
        ambient: flag("ambient", false),
        show_particles: flag("show_particles", true),
        show_icon: flag("show_icon", flag("show_particles", true)),
    })
}

#[cfg(test)]
mod bucket_use_tests {
    use super::*;
    #[test]
    fn every_filled_bucket_has_the_native_content_and_sound() {
        use horizon_world::level::BucketContent as C;
        assert_eq!(
            bucket_contents("minecraft:powder_snow_bucket"),
            Some((C::Powder, "minecraft:item.bucket.empty_powder_snow", None))
        );
        assert_eq!(
            bucket_contents("minecraft:tadpole_bucket"),
            Some((
                C::MobWater,
                "minecraft:item.bucket.empty_tadpole",
                Some("tadpole")
            ))
        );
        assert_eq!(
            bucket_contents("minecraft:sulfur_cube_bucket"),
            Some((
                C::Nothing,
                "minecraft:item.bucket.empty_sulfur_cube",
                Some("sulfur_cube")
            ))
        );
        for id in ["cod", "salmon", "pufferfish", "tropical_fish", "axolotl"] {
            assert!(bucket_contents(&format!("minecraft:{id}_bucket")).is_some());
        }
        assert!(bucket_contents("minecraft:bucket").is_none());
        assert!(bucket_contents("minecraft:milk_bucket").is_none());
    }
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

#[cfg(test)]
mod consume_effect_tests {
    use super::*;

    #[test]
    fn teleport_effect_keeps_numeric_particle_flags() {
        let mut effect = serde_json::json!({"type": "minecraft:teleport_randomly"});
        let particles = |effect: &Value| {
            let Some(ConsumeEffect::TeleportRandomly(teleport)) = parse_consume_effect(effect)
            else {
                panic!("expected a teleport consume effect");
            };
            teleport.directional_particles
        };

        assert!(particles(&effect));
        effect["directional_particles"] = serde_json::json!(0);
        assert!(!particles(&effect));
        effect["directional_particles"] = serde_json::json!(1);
        assert!(particles(&effect));
        effect["directional_particles"] = serde_json::json!(false);
        assert!(!particles(&effect));
    }

    #[test]
    fn effects_keep_their_ambient_and_particle_flags() {
        let quiet =
            serde_json::json!({"id": "minecraft:haste", "duration": 3600, "show_particles": false});
        let s = consume_effect_spec(&quiet).unwrap();
        assert_eq!(
            (s.id.as_str(), s.duration, s.amplifier),
            ("minecraft:haste", 3600, 0)
        );
        assert!(!s.ambient && !s.show_particles);
        let plain =
            consume_effect_spec(&serde_json::json!({"id": "minecraft:regeneration"})).unwrap();
        assert!(!plain.ambient && plain.show_particles);
    }

    #[test]
    fn invalid_native_consume_payload_refuses_component() {
        let bad =
            serde_json::json!({"on_consume_effects": [{"type": "mymod:charge", "data": null}]});
        assert!(parse_consumable(&bad).is_err());
        let good =
            serde_json::json!({"on_consume_effects": [{"type": "mymod:charge", "amount": 42}]});
        let value = parse_consumable(&good).unwrap();
        let copy = value.clone();
        let (ConsumeEffect::Native { data: a, .. }, ConsumeEffect::Native { data: b, .. }) =
            (&value.effects[0], &copy.effects[0])
        else {
            panic!("native payload")
        };
        assert!(Arc::ptr_eq(a, b));
    }

    #[test]
    fn a_mods_own_consume_effect_kind_is_kept() {
        let v = |s: &str| serde_json::from_str::<serde_json::Value>(s).unwrap();
        // A mod's own kind: Native with its JSON.
        let native =
            parse_consume_effect(&v(r#"{"type":"mymod:energy_boost","amount":42}"#)).unwrap();
        assert!(matches!(&native, ConsumeEffect::Native { kind, data }
            if kind == "mymod:energy_boost" && data.get("amount") == Some(&horizon_core::nbt::Tag::Byte(42))));
        // A bare vanilla name and its namespaced form are the same kind.
        let bare = parse_consume_effect(&v(
            r#"{"type":"apply_effects","effects":[{"id":"minecraft:speed","duration":100}]}"#,
        ))
        .unwrap();
        assert!(matches!(bare, ConsumeEffect::ApplyEffects { .. }));
        let named = parse_consume_effect(
            &v(r#"{"type":"minecraft:apply_effects","effects":[{"id":"minecraft:speed","duration":100}]}"#),
        ).unwrap();
        assert!(matches!(named, ConsumeEffect::ApplyEffects { .. }));
        // An empty namespace is minecraft's too (`Identifier.bySeparator`).
        let empty = parse_consume_effect(&v(r#"{"type":":clear_all_effects"}"#)).unwrap();
        assert!(matches!(empty, ConsumeEffect::ClearAllEffects));
        // An unknown minecraft: kind and a missing type are dropped.
        assert!(parse_consume_effect(&v(r#"{"type":"minecraft:future"}"#)).is_none());
        assert!(parse_consume_effect(&v(r#"{"amount":42}"#)).is_none());
    }
}

#[cfg(test)]
mod tests {
    use horizon_core::nbt::Tag;
    use horizon_world::loot::{LootPlace, with_native_loot_place};

    mod enchant_select_tests {
        include!("enchant_select_tests.rs");
    }
    use super::*;
    use horizon_core::random::LegacyRandom;
    use serde_json::json;

    fn empty_loot_inputs() -> (Items, horizon_world::chunk::BlockProperties) {
        (
            Items::for_tests(HashMap::new()),
            horizon_world::chunk::BlockProperties::new(),
        )
    }

    /// `BinomialDistributionGenerator.getIntUnsafe` reads `n` as an int: a uniform 0 to 1 is `Mth.nextInt`'s,
    /// which gives both. A chance of 1 makes every trial count, so the result is `n`.
    #[test]
    fn a_binomial_count_draws_its_trials_as_an_integer() {
        let count = json!({"type":"minecraft:binomial","n":{"type":"minecraft:uniform","min":0,"max":1},"p":1.0});
        let mut random = LegacyRandom::new(7);
        let mut vanilla = LegacyRandom::new(7);
        let mut seen = [0; 2];
        for roll in 0..32 {
            let trials = vanilla.next_int_bound(2).unwrap();
            for _ in 0..trials {
                vanilla.next_float();
            }
            assert_eq!(int_provider(&count, &mut random), trials, "roll {roll}");
            seen[trials as usize] += 1;
        }
        assert!(seen[0] > 0 && seen[1] > 0, "{seen:?}");
    }

    /// A provider that picks its value by a condition is also evaluated among another's `inputs`.
    #[test]
    fn an_integer_provider_picks_conditional_inputs() {
        let picked = json!({"type":"conditional","condition":{},"on_true":5,"on_false":3});
        let sum = json!({"type":"add","inputs":[picked, 1]});
        for (holds, expected) in [(true, 6), (false, 4)] {
            let count = int_provider_with(&sum, &mut LegacyRandom::new(7), |_| holds);
            assert_eq!(count, Some(expected), "{holds}");
        }
    }

    #[test]
    fn named_number_providers_follow_their_registry_and_stop_at_cycles() {
        use horizon_world::loot::LootLevel;
        let place = LootPlace {
            level: Some(LootLevel {
                int_providers: HashMap::from([
                    ("p:n".to_owned(), json!({"type":"from_float","input":"p:n"})),
                    ("p:loop".to_owned(), json!("p:loop")),
                ])
                .into(),
                float_providers: HashMap::from([("p:n".to_owned(), json!(3.75))]).into(),
                ..Default::default()
            }),
            ..Default::default()
        };
        let mut random = LegacyRandom::new(1);
        with_native_loot_place(place, || {
            assert_eq!(int_provider(&json!("p:n"), &mut random), 3);
            assert_eq!(int_provider(&json!("p:loop"), &mut random), 0);
        });
        assert_eq!(int_provider(&json!("p:n"), &mut random), 0);
    }

    #[test]
    fn named_modifier_selectors_draw_once_and_preserve_numeric_types() {
        use horizon_world::loot::LootLevel;
        let place = LootPlace {
            level: Some(LootLevel {
                int_providers: HashMap::from([
                    (
                        "p:n".to_owned(),
                        json!({"type":"conditional","condition":{},
                        "on_true":{"type":"from_float","input":"p:n"}, "on_false":"p:loop"}),
                    ),
                    ("p:loop".to_owned(), json!("p:loop")),
                ])
                .into(),
                float_providers: HashMap::from([(
                    "p:n".to_owned(),
                    json!({
                        "type":"weighted_list", "distribution":[{"weight":1,"data":6.75}]
                    }),
                )])
                .into(),
                ..Default::default()
            }),
            ..Default::default()
        };
        with_native_loot_place(place, || {
            let mut random = LegacyRandom::new(1);
            let mut decisions = [true, false].into_iter();
            let count = json!({"type":"add","inputs":[
                {"type":"uniform","min":1,"max":8}, "p:n"
            ]});
            let value = int_provider_with(&count, &mut random, |_| decisions.next().unwrap());
            // Java Random(1) draws 6 in [1,8], then consumes nextInt(1)
            // for the weighted list. Selecting first would give 1 + 6.
            assert_eq!(value, Some(12));
            assert_eq!(random.next_int(), 1_761_283_695);
            assert_eq!(
                int_provider_with(&count, &mut random, |_| decisions.next().unwrap()),
                None
            );
        });
    }

    #[test]
    fn a_zero_float_modulus_skips_the_dividends_selector() {
        let count = json!({"type":"from_float", "input":{
            "type":"mod", "right":0.0,
            "left":{"type":"weighted_list","distribution":[{"weight":1,"data":7.0}]}
        }});
        let mut random = LegacyRandom::new(1);
        assert_eq!(int_provider_with(&count, &mut random, |_| false), Some(0));
        // Java Random(1), with no draws before nextInt().
        assert_eq!(random.next_int(), -1_155_869_325);
    }

    /// `Instrument.DIRECT_CODEC` reads `durability_damage` as a non-negative
    /// int that defaults to 0: the built-in instruments leave it out, and a
    /// datapack's or an inline instrument sets how much a horn wears per use.
    #[test]
    fn an_instrument_durability_damage_is_a_non_negative_int() {
        let instrument = |durability_damage: Option<i32>| {
            let mut value = json!({
                "sound_event": "minecraft:item.goat_horn.sound.0",
                "use_duration": 1.0,
                "range": 64.0,
            });
            if let Some(damage) = durability_damage {
                value["durability_damage"] = json!(damage);
            }
            parse_instrument(&value).durability_damage
        };
        assert_eq!(instrument(None), 0);
        assert_eq!(instrument(Some(3)), 3);
        // NON_NEGATIVE_INT: a negative value never wears a horn.
        assert_eq!(instrument(Some(-3)), 0);
    }

    /// The ids `/loot ... loot <id>` takes: a content mod's table in the
    /// root and a world pack's table over it.
    #[test]
    fn weapon_damage_comes_from_the_stack() {
        let items = Items::for_tests(HashMap::new());
        let mut sword = ItemStack::new("minecraft:diamond_sword", 1);
        sword.data_mut().set_other(
            "minecraft:weapon",
            Some(Tag::compound([("item_damage_per_attack", Tag::Int(3))])),
        );
        assert_eq!(items.weapon_damage(&sword), Some(3));
        sword.data_mut().set_other(
            "!minecraft:weapon",
            Some(Tag::compound(Vec::<(&str, Tag)>::new())),
        );
        assert_eq!(items.weapon_damage(&sword), None);
    }

    #[test]
    fn weapon_disable_blocking_comes_from_the_stack() {
        let root = std::env::temp_dir().join(format!(
            "horizon-weapon-disable-blocking-{}",
            std::process::id()
        ));
        fs::create_dir_all(&root).unwrap();
        fs::write(
            root.join("items.json"),
            r#"{"minecraft:stick":{},"minecraft:diamond_axe":{"minecraft:weapon":{"disable_blocking_for_seconds":5.0}}}"#,
        )
        .unwrap();
        let defaults = horizon_world::item_defaults::read(&root).unwrap();
        let items = Items::catalog(&root, &PackOverlay::NONE, &defaults).unwrap();
        let mut axe = ItemStack::new("minecraft:diamond_axe", 1);
        assert_eq!(items.weapon_disable_blocking(&axe), 5.0);
        for item in ["minecraft:stick", "test:unknown", "minecraft:air"] {
            assert_eq!(items.weapon_disable_blocking(&ItemStack::new(item, 1)), 0.0);
        }

        // A replacement component uses the codec's zero default, not the axe's.
        let empty = crate::item_data::command_components("[weapon={}]").unwrap();
        (axe.damage, axe.extra) = crate::item_data::decode_components(Some(&empty));
        assert_eq!(items.weapon_disable_blocking(&axe), 0.0);

        let custom =
            crate::item_data::command_components("[weapon={disable_blocking_for_seconds:1.5f}]")
                .unwrap();
        (axe.damage, axe.extra) = crate::item_data::decode_components(Some(&custom));
        assert_eq!(items.weapon_disable_blocking(&axe), 1.5);
        let mut stick = ItemStack::new("minecraft:stick", 1);
        (stick.damage, stick.extra) = crate::item_data::decode_components(Some(&custom));
        assert_eq!(items.weapon_disable_blocking(&stick), 1.5);
        stick.count = 0;
        assert_eq!(items.weapon_disable_blocking(&stick), 0.0);
        stick.count = 1;
        stick.item = "minecraft:air".into();
        assert_eq!(items.weapon_disable_blocking(&stick), 0.0);

        axe.data_mut().set_other(
            "!minecraft:weapon",
            Some(Tag::compound(Vec::<(&str, Tag)>::new())),
        );
        assert_eq!(items.weapon_disable_blocking(&axe), 0.0);
        let removal = crate::item_data::command_components("[!weapon]").unwrap();
        (axe.damage, axe.extra) = crate::item_data::decode_components(Some(&removal));
        let restored = crate::item_nbt::item_from_nbt(&crate::item_nbt::item_to_nbt(&axe)).unwrap();
        assert_eq!(items.weapon_disable_blocking(&restored), 0.0);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn loot_table_ids_list_the_roots_and_the_packs_tables() {
        let root = std::env::temp_dir().join(format!("horizon-loot-ids-{}", std::process::id()));
        fs::create_dir_all(root.join("data/mymod/loot_table/rooms")).unwrap();
        fs::write(root.join("items.json"), "{}").unwrap();
        fs::write(
            root.join("data/mymod/loot_table/rooms/a.json"),
            r#"{"pools":[]}"#,
        )
        .unwrap();
        let pack = [(
            "loot_table/mypack:b".to_owned(),
            vec![br#"{"pools":[]}"#.to_vec()],
        )];
        let items = Items::catalog(
            &root,
            &PackOverlay::new(&pack),
            &horizon_world::item_defaults::read(&root).unwrap(),
        )
        .unwrap();
        let mut ids: Vec<&str> = items.loot_table_ids().collect();
        ids.sort();
        assert_eq!(ids, ["mymod:rooms/a", "mypack:b"]);
        fs::remove_dir_all(root).unwrap();
    }

    /// Songs load under their own namespace beside vanilla's through the resource overlay.
    #[test]
    fn content_mod_songs_load_under_their_namespace() {
        let root = std::env::temp_dir().join(format!("horizon-songs-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        for ns in ["minecraft", "mymod"] {
            fs::create_dir_all(root.join(format!("data/{ns}/jukebox_song"))).unwrap();
        }
        fs::write(root.join("items.json"), "{}").unwrap();
        let song = json!({"sound_event": "mymod:music_disc.tune", "length_in_seconds": 5.0, "comparator_output": 3, "description": "tune"});
        fs::write(
            root.join("data/mymod/jukebox_song/tune.json"),
            song.to_string(),
        )
        .unwrap();
        fs::write(
            root.join("data/minecraft/jukebox_song/cat.json"),
            json!({"sound_event": "minecraft:music_disc.cat", "length_in_seconds": 185.0, "comparator_output": 2, "description": "cat"}).to_string(),
        )
        .unwrap();

        let songs = load_songs(&root, &PackOverlay::NONE);
        assert!(songs.contains_key("mymod:tune"));
        let tune = &songs["mymod:tune"];
        assert_eq!(tune.sound, "mymod:music_disc.tune");
        assert_eq!((tune.length_ticks, tune.comparator), (100, 3));
        assert!(songs.contains_key("minecraft:cat"));
        assert!(!songs.contains_key("minecraft:tune"));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn server_json_conditions_filter_selected_songs_instruments_and_enchantments() {
        let root = std::env::temp_dir().join(format!("horizon-server-json-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let mut files = Vec::new();
        for kind in ["jukebox_song", "instrument", "enchantment"] {
            let dir = root.join("data/demo").join(kind);
            fs::create_dir_all(&dir).unwrap();
            fs::write(dir.join("entry.json"), "{}").unwrap();
            files.push((format!("{kind}/demo:entry"), vec![
                b"{}".to_vec(),
                json!({"neoforge:conditions":[{"type":"neoforge:mod_loaded","modid":"provider"}],"description":"winning","max_level":7}).to_string().into_bytes(),
            ]));
            files.push((
                format!("{kind}/demo:unknown"),
                vec![
                    json!({"neoforge:conditions":[{"type":"unsupported"}]})
                        .to_string()
                        .into_bytes(),
                ],
            ));
        }
        let off = PackOverlay {
            files: &files,
            ..PackOverlay::NONE
        };
        let enabled = horizon_world::conditions::LoadConditions::new(["provider"]);
        let on = PackOverlay {
            files: &files,
            conditions: &enabled,
            hidden: &[],
        };
        for kind in ["jukebox_song", "instrument", "enchantment"] {
            assert!(data_files(&root, kind, &off).is_empty());
            let selected = data_files(&root, kind, &on);
            assert_eq!(selected.len(), 1);
            assert_eq!(selected["demo:entry"]["description"], "winning");
        }
        assert!(load_songs(&root, &off).is_empty());
        assert_eq!(
            load_songs(&root, &on)["demo:entry"].description,
            json!("winning")
        );
        assert!(load_instruments(&root, &off).is_empty());
        assert!(load_instruments(&root, &on).contains_key("demo:entry"));
        fs::write(root.join("items.json"), "{}").unwrap();
        let defaults = horizon_world::item_defaults::read(&root).unwrap();
        assert!(
            crate::enchant::Enchantments::load_with(&root, &off, &defaults)
                .unwrap()
                .list
                .is_empty()
        );
        let enchantments = crate::enchant::Enchantments::load_with(&root, &on, &defaults).unwrap();
        assert_eq!(enchantments.list.len(), 1);
        assert_eq!(enchantments.list[0].max_level, 7);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn tag_conditions_use_enabled_server_ids_before_each_replace_and_reload() {
        use horizon_mod_package::enabled::EnabledMods;
        use mod_vocab::Side;
        let root = std::env::temp_dir().join(format!(
            "horizon-conditional-tags-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let dir = root.join("data/visuals/tags/block");
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            root.join(crate::content_namespaces::MARKER),
            r#"["visuals"]"#,
        )
        .unwrap();
        let condition = json!([{"type":"neoforge:mod_loaded","modid":"code_only"}]);
        fs::write(
            dir.join("base.json"),
            serde_json::to_vec(&json!({
                "neoforge:conditions": condition,
                "values": ["minecraft:stone"]
            }))
            .unwrap(),
        )
        .unwrap();
        fs::write(
            dir.join("namespace.json"),
            serde_json::to_vec(&json!({
                "neoforge:conditions": [{"type":"neoforge:mod_loaded","modid":"visuals"}],
                "values": ["minecraft:stone"]
            }))
            .unwrap(),
        )
        .unwrap();
        let bytes = |value: Value| serde_json::to_vec(&value).unwrap();
        let files = vec![
            (
                "tags/visuals:block/layers".to_owned(),
                vec![
                    bytes(json!({"values":["minecraft:stone"]})),
                    bytes(json!({"neoforge:conditions": condition, "replace":true,
                    "values":["minecraft:dirt"]})),
                    bytes(json!({"neoforge:conditions":[{"type":"unknown:condition"}],
                    "replace":true,"values":["minecraft:iron_block"]})),
                    bytes(json!({"values":["minecraft:gold_block"]})),
                ],
            ),
            (
                "tags/visuals:block/absent".to_owned(),
                vec![bytes(json!({
                    "neoforge:conditions":[{"type":"neoforge:not","value":{"type":"neoforge:true"}}],
                    "replace":true,"values":["minecraft:iron_block"]
                }))],
            ),
        ];
        let overlay = PackOverlay::new(&files);
        for side in [None, Some(Side::Client), Some(Side::Both), None] {
            let inventory = EnabledMods::new(side.map(|side| ("code_only".into(), side)));
            fs::write(
                root.join(horizon_mod_package::enabled::MARKER),
                serde_json::to_vec(&inventory).unwrap(),
            )
            .unwrap();
            let loaded = load_tag_lists(&root, "block", &overlay).unwrap();
            assert_eq!(
                loaded["visuals:layers"],
                ["minecraft:iron_block", "minecraft:gold_block"]
            );
            assert_eq!(loaded["visuals:base"], ["minecraft:stone"]);
            assert!(
                loaded.contains_key("visuals:namespace"),
                "tag conditions are not evaluated"
            );
            assert!(
                loaded.contains_key("visuals:absent"),
                "tag conditions do not skip layers"
            );
        }
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn jukebox_container_defaults_respect_filters_and_higher_packs() {
        let root = std::env::temp_dir().join(format!("horizon-jukebox-tag-{}", std::process::id()));
        let tag = "minecraft:jukebox_containers";
        let defaults = load_tag_lists(&root, "block", &PackOverlay::NONE).unwrap();
        assert!(defaults[tag].iter().any(|id| id == "minecraft:chest"));
        let hidden = [horizon_world::pack_filter::PackFilter::from_meta(
            "file/test",
            &json!({"filter":{"block":[{"namespace":"minecraft","path":"^tags/block/jukebox_containers[.]json$"}]}}),
        ).unwrap()];
        let filtered = PackOverlay {
            hidden: &hidden,
            ..PackOverlay::NONE
        };
        assert!(
            !load_tag_lists(&root, "block", &filtered)
                .unwrap()
                .contains_key(tag)
        );
        let files = [(
            "tags/minecraft:block/jukebox_containers".to_owned(),
            vec![
                json!({"values":["minecraft:barrel"]})
                    .to_string()
                    .into_bytes(),
            ],
        )];
        let higher = PackOverlay {
            files: &files,
            ..filtered
        };
        assert_eq!(
            load_tag_lists(&root, "block", &higher).unwrap()[tag],
            ["minecraft:barrel"]
        );
        let files = [(
            "tags/minecraft:block/jukebox_containers".to_owned(),
            vec![json!({"replace":true,"values":[]}).to_string().into_bytes()],
        )];
        let removed = PackOverlay {
            files: &files,
            ..PackOverlay::NONE
        };
        assert!(
            load_tag_lists(&root, "block", &removed)
                .unwrap()
                .get(tag)
                .is_none_or(|values| values.is_empty())
        );
    }

    /// A pack's `filter` hides the root's own tag file: only the pack's
    /// entries are left, as if the pack had `"replace": true`.
    #[test]
    fn a_pack_filter_hides_the_roots_tag_file() {
        let root = std::env::temp_dir().join(format!("horizon-tag-filter-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("data/minecraft/tags/item")).unwrap();
        fs::write(
            root.join("data/minecraft/tags/item/logs.json"),
            json!({"values": ["minecraft:oak_log"]}).to_string(),
        )
        .unwrap();
        let filter = horizon_world::pack_filter::PackFilter::from_meta(
            "file/test",
            &json!({"filter": {"block": [{"namespace": "minecraft", "path": "^tags/item/"}]}}),
        )
        .unwrap();
        let files = [(
            "tags/minecraft:item/logs".to_owned(),
            vec![
                json!({"values": ["minecraft:stone"]})
                    .to_string()
                    .into_bytes(),
            ],
        )];
        let hidden = [filter];
        let overlay = PackOverlay {
            files: &files,
            hidden: &hidden,
            ..PackOverlay::NONE
        };
        let loaded = load_tag_lists(&root, "item", &overlay).unwrap();
        assert_eq!(loaded["minecraft:logs"], ["minecraft:stone"]);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_higher_packs_remove_takes_entries_out_of_a_tag() {
        let root = std::env::temp_dir().join(format!("horizon-tag-remove-{}", std::process::id()));
        fs::create_dir_all(&root).unwrap();
        let bytes = |value: Value| serde_json::to_vec(&value).unwrap();
        let files = vec![
            (
                "tags/test:item/things".to_owned(),
                vec![
                    bytes(json!({"values": ["minecraft:stone", "minecraft:dirt", "#test:other"]})),
                    bytes(json!({"values": [], "remove": ["minecraft:dirt", "#test:other"]})),
                    bytes(json!({"neoforge:conditions": [{"type": "neoforge:not",
                    "value": {"type": "neoforge:true"}}], "values": [], "remove": ["minecraft:stone"]})),
                ],
            ),
            (
                "tags/test:item/other".to_owned(),
                vec![bytes(json!({"values": ["minecraft:sand"]}))],
            ),
        ];
        let loaded = load_tag_lists(&root, "item", &PackOverlay::new(&files)).unwrap();
        assert!(loaded["test:things"].is_empty());
        assert_eq!(loaded["test:other"], ["minecraft:sand"]);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn potion_tags_resolve_both_freezing_potions() {
        let root = std::env::temp_dir().join(format!("horizon-potion-tags-{}", std::process::id()));
        let dir = root.join("data/minecraft/tags/potion");
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            dir.join("tradeable.json"),
            json!({"values": ["minecraft:swiftness", "minecraft:freezing", "minecraft:long_freezing"]}).to_string(),
        )
        .unwrap();
        let tags = load_tag_lists(&root, "potion", &PackOverlay::NONE).unwrap();
        fs::remove_dir_all(root).unwrap();
        assert_eq!(
            tags.get("minecraft:tradeable").map(Vec::as_slice),
            Some(
                [
                    "minecraft:swiftness".to_owned(),
                    "minecraft:freezing".to_owned(),
                    "minecraft:long_freezing".to_owned()
                ]
                .as_slice()
            )
        );
    }

    #[test]
    fn malformed_tag_files_are_skipped_and_valid_ones_still_load() {
        let root = std::env::temp_dir().join(format!(
            "horizon-tag-malformed-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let dir = root.join("data/minecraft/tags/worldgen/biome");
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            dir.join("valid.json"),
            json!({"values": ["minecraft:plains"]}).to_string(),
        )
        .unwrap();
        fs::write(dir.join("broken.json"), "{").unwrap();
        let files = vec![
            (
                "tags/minecraft:worldgen/biome/valid".to_owned(),
                vec![
                    json!({"values": ["minecraft:desert"]})
                        .to_string()
                        .into_bytes(),
                ],
            ),
            (
                "tags/minecraft:worldgen/biome/packbroken".to_owned(),
                vec![
                    b"{".to_vec(),
                    json!({"values": ["minecraft:taiga"]})
                        .to_string()
                        .into_bytes(),
                ],
            ),
        ];
        let loaded = load_tag_lists(&root, "worldgen/biome", &PackOverlay::new(&files)).unwrap();
        assert_eq!(
            loaded["minecraft:valid"],
            ["minecraft:plains", "minecraft:desert"]
        );
        assert!(!loaded.contains_key("minecraft:broken"), "{loaded:?}");
        assert_eq!(loaded["minecraft:packbroken"], ["minecraft:taiga"]);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn attribute_modifiers_come_from_the_stack() {
        let items = Items::for_tests(HashMap::new());
        let mut sword = ItemStack::new("minecraft:diamond_sword", 1);
        let attack = Tag::compound([
            ("type", Tag::String("minecraft:attack_damage".into())),
            ("id", Tag::String("minecraft:test".into())),
            ("amount", Tag::Double(0.1f64.to_bits())),
            ("operation", Tag::String("add_value".into())),
            ("slot", Tag::String("mainhand".into())),
        ]);
        sword.data_mut().set_other(
            "minecraft:attribute_modifiers",
            Some(Tag::List(vec![attack])),
        );
        let modifiers = sword.default_attribute_modifiers(&items);
        assert_eq!(modifiers.len(), 1);
        assert_eq!(modifiers[0].attribute, "minecraft:attack_damage");
        // A double, as `AttributeModifier.amount`: not rounded through a float.
        assert_eq!(modifiers[0].amount, 0.1);
        drop(modifiers);
        sword.data_mut().set_other(
            "!minecraft:attribute_modifiers",
            Some(Tag::compound(Vec::<(&str, Tag)>::new())),
        );
        assert!(sword.default_attribute_modifiers(&items).is_empty());
    }

    #[test]
    fn admitted_tool_rules_override_defaults_and_removals_survive_saving() {
        let root =
            std::env::temp_dir().join(format!("horizon-tool-components-{}", std::process::id()));
        fs::create_dir_all(root.join("data/minecraft/loot_table")).unwrap();
        fs::write(root.join("items.json"), r#"{"minecraft:stick":{},"minecraft:diamond_pickaxe":{"minecraft:max_damage":1561,"minecraft:tool":{"rules":[{"blocks":"minecraft:stone","speed":8.0,"correct_for_drops":true}],"damage_per_block":1}}}"#).unwrap();
        let defaults = horizon_world::item_defaults::read(&root).unwrap();
        let items = Items::catalog(&root, &PackOverlay::NONE, &defaults).unwrap();
        let mut pick = ItemStack::new("minecraft:diamond_pickaxe", 1);
        assert_eq!(items.mining_speed(Some(&pick), "minecraft:stone"), 8.0);
        assert!(items.correct_for_drops(Some(&pick), "minecraft:stone"));
        let removal = crate::item_data::command_components("[!tool]").unwrap();
        (pick.damage, pick.extra) = crate::item_data::decode_components(Some(&removal));
        let restored =
            crate::item_nbt::item_from_nbt(&crate::item_nbt::item_to_nbt(&pick)).unwrap();
        assert_eq!(items.mining_speed(Some(&restored), "minecraft:stone"), 1.0);
        assert!(!items.correct_for_drops(Some(&restored), "minecraft:stone"));
        assert_eq!(items.mining_damage(&restored), None);
        let mut stick = ItemStack::new("minecraft:stick", 1);
        let tool = crate::item_data::command_components(r#"[tool={rules:[{blocks:"stone",correct_for_drops:false},{blocks:["stone","dirt"],speed:7.0f,correct_for_drops:true},{blocks:"stone",speed:90.0f}],default_mining_speed:2.0f,damage_per_block:3}]"#).unwrap();
        (stick.damage, stick.extra) = crate::item_data::decode_components(Some(&tool));
        assert_eq!(items.mining_speed(Some(&stick), "minecraft:stone"), 7.0);
        assert!(!items.correct_for_drops(Some(&stick), "minecraft:stone"));
        assert_eq!(items.mining_speed(Some(&stick), "minecraft:cobweb"), 2.0);
        assert_eq!(items.mining_damage(&stick), Some(3));
        assert_eq!(items.mining_damage_capacity(&stick), 0);
        stick
            .data_mut()
            .set_other("minecraft:max_damage", Some(Tag::Int(20)));
        assert_eq!(
            items.mining_damage_capacity(&stick),
            0,
            "MAX_DAMAGE alone does not supply DAMAGE"
        );
        stick.count = 0;
        assert_eq!(items.mining_speed(Some(&stick), "minecraft:stone"), 1.0);
        assert!(!items.correct_for_drops(Some(&stick), "minecraft:stone"));
        assert_eq!(items.mining_damage(&stick), None);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn command_loot_keeps_zero_positions_without_changing_filtered_rolls() {
        let mut items = Items::for_tests(HashMap::new());
        let zero = json!({"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:iron_ingot",
            "modifier":{"type":"minecraft:set_count","count":0}}]});
        let positive =
            json!({"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:iron_ingot"}]});
        let flat = json!({"pools":[zero, positive]});
        let empty = json!({"pools":[{"rolls":1,"entries":[{"type":"minecraft:empty"}]}]});
        let nested =
            json!({"pools":[{"rolls":1,"entries":[{"type":"minecraft:loot_table","value":flat}]}]});
        let random = json!({"pools":[zero, {"rolls":{"type":"minecraft:uniform","min":1,"max":3},
            "entries":[{"type":"minecraft:item","name":"minecraft:iron_ingot"},
                       {"type":"minecraft:item","name":"minecraft:gold_ingot"}]}]});
        let summary = |stacks: Vec<ItemStack>| {
            stacks
                .into_iter()
                .map(|s| (s.item.to_string(), s.count))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            summary(items.inline_loot_table_for_command(
                &flat,
                None,
                &mut LegacyRandom::new(39),
                true
            )),
            vec![
                ("minecraft:iron_ingot".into(), 0),
                ("minecraft:iron_ingot".into(), 1)
            ]
        );
        assert!(
            items
                .inline_loot_table_for_command(&empty, None, &mut LegacyRandom::new(39), true)
                .is_empty(),
            "EmptyLootItem emits nothing, rather than an empty item position"
        );
        let deferred = json!({"pools":[{"rolls":1,"entries":[{"type":"minecraft:dynamic","name":"minecraft:contents"}],
            "modifier":{"type":"minecraft:set_count","count":0}}]});
        assert!(
            items
                .inline_loot_table_for_command(&deferred, None, &mut LegacyRandom::new(39), true)
                .is_empty(),
            "deferred dynamic placeholders are not emitted items"
        );
        for table in [flat, empty, nested, random, deferred] {
            items.loot = Arc::new(
                [
                    ("test:table".into(), table.clone()),
                    ("minecraft:entities/pig".into(), table.clone()),
                ]
                .into_iter()
                .collect(),
            );
            for seed in 0..32 {
                let mut natural_rng = LegacyRandom::new(seed);
                let natural =
                    summary(items.inline_loot_table_with_tool(&table, None, &mut natural_rng));
                let continuation = natural_rng.next_long();
                let mut command_rng = LegacyRandom::new(seed);
                let command =
                    items.inline_loot_table_for_command(&table, None, &mut command_rng, true);
                assert_eq!(
                    summary(command.into_iter().filter(|s| s.count > 0).collect()),
                    natural
                );
                assert_eq!(
                    command_rng.next_long(),
                    continuation,
                    "output policy consumes no randomness"
                );
                let mut named_rng = LegacyRandom::new(seed);
                let named =
                    items.loot_table_for_command("test:table", false, None, &mut named_rng, true);
                assert_eq!(
                    summary(named.into_iter().filter(|s| s.count > 0).collect()),
                    natural
                );
                assert_eq!(named_rng.next_long(), continuation);
                let mut entity_rng = LegacyRandom::new(seed);
                let entity = items.entity_drops_for_command(
                    "minecraft:entities/pig",
                    false,
                    None,
                    &mut entity_rng,
                    true,
                );
                assert_eq!(
                    summary(entity.into_iter().filter(|s| s.count > 0).collect()),
                    natural
                );
                assert_eq!(entity_rng.next_long(), continuation);
            }
        }
    }

    /// `LootCommand.dropFishingLoot` carries TOOL even for an inline holder.
    #[test]
    fn inline_fishing_keeps_the_actual_tool_context() {
        let mut items = Items::for_tests(HashMap::new());
        let table = |tool| {
            json!({"type":"minecraft:fishing","pools":[{"rolls":1,"entries":[{
                "type":"minecraft:item","name":"minecraft:diamond",
                "condition":{"type":"minecraft:match_tool","predicate":{"items":tool}}
            }]}]})
        };
        let rod_table = table("minecraft:fishing_rod");
        let stick_table = table("minecraft:stick");
        let unconditioned = json!({"pools":[{"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:diamond"}]}]});
        items.loot = Arc::new(
            [
                ("test:rod".to_owned(), rod_table.clone()),
                ("test:stick".to_owned(), stick_table.clone()),
                ("test:plain".to_owned(), unconditioned.clone()),
            ]
            .into_iter()
            .collect(),
        );
        let rod = ItemStack::new("minecraft:fishing_rod", 1);
        let stick = ItemStack::new("minecraft:stick", 1);
        let summary = |drops: Vec<ItemStack>| {
            drops
                .into_iter()
                .map(|s| (s.item.to_string(), s.count))
                .collect::<Vec<_>>()
        };
        for (id, table, matches) in [
            ("test:rod", &rod_table, [false, true, false]),
            ("test:stick", &stick_table, [false, false, true]),
            ("test:plain", &unconditioned, [true, true, true]),
        ] {
            for (held, matches) in [None, Some(&rod), Some(&stick)].into_iter().zip(matches) {
                let expected = if matches {
                    vec![("minecraft:diamond".to_owned(), 1)]
                } else {
                    vec![]
                };
                let mut named_rng = LegacyRandom::new(41);
                assert_eq!(
                    summary(items.loot_table(id, false, held, &mut named_rng)),
                    expected
                );
                let mut inline_rng = LegacyRandom::new(41);
                assert_eq!(
                    summary(items.inline_loot_table_with_tool(table, held, &mut inline_rng)),
                    expected
                );
                let mut command_rng = LegacyRandom::new(41);
                assert_eq!(
                    summary(items.inline_loot_table_for_command(
                        table,
                        held,
                        &mut command_rng,
                        true
                    )),
                    expected
                );
                let continuation = named_rng.next_long();
                assert_eq!(
                    inline_rng.next_long(),
                    continuation,
                    "same evaluator draw order"
                );
                assert_eq!(
                    command_rng.next_long(),
                    continuation,
                    "command output keeps TOOL and draw order"
                );
            }
            let mut random = LegacyRandom::new(41);
            let legacy = summary(items.inline_loot_table(table, &mut random));
            assert_eq!(
                legacy,
                if matches[0] {
                    vec![("minecraft:diamond".to_owned(), 1)]
                } else {
                    vec![]
                }
            );
        }
    }

    #[test]
    fn loaded_block_and_item_tags_answer_membership() {
        let mut items = super::Items::for_tests(std::collections::HashMap::from([(
            "test:items".into(),
            ["test:apple".into()].into_iter().collect(),
        )]));
        items.block_tags.insert(
            "test:blocks".into(),
            ["test:stone".into()].into_iter().collect(),
        );
        assert!(items.block_in_tag("test:blocks", "test:stone"));
        assert!(!items.block_in_tag("test:blocks", "test:dirt"));
        assert!(!items.block_in_tag("test:missing", "test:stone"));
        assert!(items.item_in_tag("test:items", "test:apple"));
        assert!(!items.item_in_tag("test:items", "test:stone"));
        assert!(!items.item_in_tag("test:missing", "test:apple"));
    }

    /// `LootTable.createStackSplitter`: a block's or a mob's drop above its
    /// item's stack size comes out as stacks of at most that size, in order,
    /// an unstackable item one by one; splitting draws nothing from the random.
    #[test]
    fn oversized_drops_split_into_full_stacks() {
        let mut items = Items::for_tests(HashMap::new());
        for (id, max) in [
            ("minecraft:ender_pearl", 16),
            ("minecraft:diamond_sword", 1),
        ] {
            Arc::make_mut(&mut items.items).insert(
                Arc::from(id),
                ItemInfo {
                    id: Arc::from(id),
                    max_stack: max,
                    components: vec!["minecraft:max_stack_size".into()],
                    ..ItemInfo::default()
                },
            );
        }
        let table = json!({"pools":[
            {"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:ender_pearl",
                "modifier":[{"type":"minecraft:set_count","count":40}]}]},
            {"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:diamond_sword",
                "modifier":[{"type":"minecraft:set_count","count":3}]}]},
            {"rolls":1,"condition":{"type":"minecraft:random_chance","chance":0.0},"entries":[
                {"type":"minecraft:item","name":"minecraft:stick"}]}]});
        items.loot = Arc::new(
            [("minecraft:entities/test".to_owned(), table.clone())]
                .into_iter()
                .collect(),
        );
        let summary = |drops: Vec<ItemStack>| {
            drops
                .into_iter()
                .map(|s| format!("{} {}", s.item, s.count))
                .collect::<Vec<_>>()
        };
        let expected = [
            "minecraft:ender_pearl 16",
            "minecraft:ender_pearl 16",
            "minecraft:ender_pearl 8",
            "minecraft:diamond_sword 1",
            "minecraft:diamond_sword 1",
            "minecraft:diamond_sword 1",
        ];
        let props = horizon_world::chunk::BlockProperties::new();
        let mut random = LegacyRandom::new(5);
        let block = items.roll_block_table(
            &table,
            "minecraft:stone",
            &props,
            BlockLootRoll::default(),
            &mut random,
        );
        assert_eq!(summary(items.split_stacks(block)), expected);
        let mut unsplit = LegacyRandom::new(5);
        let _ = ctx(&items, None, &props, "minecraft:stone").evaluate(&table, &mut unsplit);
        // The last pool's chance draws: the random has moved on, as far as unsplit.
        assert_ne!(random.clone().next_long(), LegacyRandom::new(5).next_long());
        assert_eq!(random.next_long(), unsplit.next_long());
        let mob = items.entity_drops(
            "minecraft:entities/test",
            false,
            None,
            &mut LegacyRandom::new(5),
        );
        assert_eq!(summary(mob), expected);
    }

    /// `NestedLootTable`: a `loot_table` entry, by id or inline, rolls that
    /// table in full and applies its own functions to each stack; a table
    /// never rolls inside itself.
    #[test]
    fn loot_table_entries_roll_their_table() {
        let mut items = Items::for_tests(HashMap::new());
        let diamond = json!({"pools":[{"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:diamond"}]}]});
        items.loot = Arc::new(
            [
                ("test:inner", diamond.clone()),
                ("test:outer", json!({"pools":[{"rolls":1,"entries":[{"type":"minecraft:loot_table",
                    "value":"test:inner","modifier":[{"type":"minecraft:set_count","count":3}]}]}]})),
                ("test:inline", json!({"pools":[{"rolls":1,"entries":[{"type":"minecraft:loot_table",
                    "value":diamond}]}]})),
                ("test:loop", json!({"pools":[{"rolls":1,"entries":[{"type":"minecraft:loot_table",
                    "value":"test:loop"}]},{"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:stick"}]}]})),
            ]
            .map(|(id, t)| (id.to_owned(), t))
            .into_iter()
            .collect(),
        );
        let roll = |id: &str| {
            items
                .loot_table(id, false, None, &mut LegacyRandom::new(1))
                .into_iter()
                .map(|s| format!("{} {}", s.item, s.count))
                .collect::<Vec<_>>()
        };
        assert_eq!(roll("test:outer"), ["minecraft:diamond 3"]);
        assert_eq!(roll("test:inline"), ["minecraft:diamond 1"]);
        // `test:loop` is already rolling: its own entry adds nothing.
        assert_eq!(roll("test:loop"), ["minecraft:stick 1"]);
    }

    /// `TagEntry`: with `expand` the tag entry is one choice per item in the
    /// tag; without it, choosing the entry emits a stack of every item.
    #[test]
    fn loot_tag_entries_expand_per_item_or_emit_the_whole_tag() {
        let mut items = Items::for_tests(HashMap::new());
        items.set_tags(
            TagRegistry::Item,
            HashMap::from([(
                "minecraft:wool".to_owned(),
                vec![
                    "minecraft:white_wool".to_owned(),
                    "minecraft:orange_wool".to_owned(),
                    "minecraft:red_wool".to_owned(),
                ],
            )]),
        );
        let table = |expand: bool| {
            json!({"pools":[{"rolls":1,"entries":[{"type":"minecraft:tag",
                "items":"#minecraft:wool","expand":expand}]}]})
        };
        let summary = |stacks: Vec<ItemStack>| {
            stacks
                .into_iter()
                .map(|s| s.item.to_string())
                .collect::<Vec<_>>()
        };
        // Expanded, a roll takes exactly one of the tag's items, and every
        // item is a candidate of its own.
        let mut seen = HashSet::new();
        for seed in 0..32 {
            let rolled =
                summary(items.inline_loot_table(&table(true), &mut LegacyRandom::new(seed)));
            assert_eq!(
                rolled.len(),
                1,
                "one expanded candidate and one roll is one stack: {rolled:?}"
            );
            seen.extend(rolled);
        }
        assert_eq!(
            seen,
            HashSet::from([
                "minecraft:white_wool".to_owned(),
                "minecraft:orange_wool".to_owned(),
                "minecraft:red_wool".to_owned(),
            ])
        );
        // Unexpanded, the chosen entry emits the whole tag, in tag order.
        assert_eq!(
            summary(items.inline_loot_table(&table(false), &mut LegacyRandom::new(1))),
            [
                "minecraft:white_wool",
                "minecraft:orange_wool",
                "minecraft:red_wool"
            ]
        );
    }

    /// An unqualified tag name (`#wool`) resolves in the `minecraft`
    /// namespace, exactly like `#minecraft:wool` (`ResourceLocation`).
    #[test]
    fn loot_tag_entry_without_namespace_uses_the_minecraft_default() {
        let mut items = Items::for_tests(HashMap::new());
        items.set_tags(
            TagRegistry::Item,
            HashMap::from([(
                "minecraft:wool".to_owned(),
                vec![
                    "minecraft:white_wool".to_owned(),
                    "minecraft:orange_wool".to_owned(),
                    "minecraft:red_wool".to_owned(),
                ],
            )]),
        );
        let table = |expand: bool| {
            json!({"pools":[{"rolls":1,"entries":[{"type":"minecraft:tag",
                "items":"#wool","expand":expand}]}]})
        };
        // Unexpanded, `#wool` emits every member of `minecraft:wool`.
        let rolled = items.inline_loot_table(&table(false), &mut LegacyRandom::new(1));
        assert_eq!(
            rolled
                .iter()
                .map(|s| s.item.to_string())
                .collect::<Vec<_>>(),
            [
                "minecraft:white_wool",
                "minecraft:orange_wool",
                "minecraft:red_wool"
            ]
        );
        // Expanded, it yields one candidate per member, so one roll is one stack.
        let expanded = items.inline_loot_table(&table(true), &mut LegacyRandom::new(1));
        assert_eq!(expanded.len(), 1, "one expanded candidate: {expanded:?}");
    }

    /// `Blocks.wallVariant`: a wall block without a table of its own drops
    /// from its standing block's (vanilla's tables: `blocks/torch` for
    /// `wall_torch`, `blocks/oak_sign` for `oak_wall_sign`...).
    #[test]
    fn wall_blocks_use_the_standing_blocks_table() {
        let facts = br#"{"defaults":{"minecraft:air":0,"minecraft:wall_torch":1,
            "minecraft:oak_wall_sign":2,"minecraft:skeleton_wall_skull":3,
            "minecraft:dead_brain_coral_wall_fan":4,"test:wall_lamp":5,"minecraft:cobblestone_wall":6},
            "states":[
            ["air",true,false,"","minecraft:air"],
            ["a",false,false,"","minecraft:wall_torch"],
            ["b",false,false,"","minecraft:oak_wall_sign"],
            ["c",false,false,"","minecraft:skeleton_wall_skull"],
            ["d",false,false,"","minecraft:dead_brain_coral_wall_fan"],
            ["e",false,false,"","test:wall_lamp"],
            ["f",false,false,"","minecraft:cobblestone_wall"]
        ]}"#;
        let registry = BlockRegistry::from_facts_json(&facts[..]).unwrap();
        let mut items = Items::for_tests(HashMap::new());
        items.loot = Arc::new(
            [
                "minecraft:blocks/torch",
                "minecraft:blocks/oak_sign",
                "minecraft:blocks/skeleton_skull",
                "minecraft:blocks/dead_brain_coral_fan",
                "test:blocks/wall_lamp",
                "test:blocks/lamp",
                "minecraft:blocks/cobblestone_wall",
            ]
            .map(|id| (id.to_owned(), json!({"pools": []})))
            .into_iter()
            .collect(),
        );
        let table = |state| items.block_loot_table(&registry, BlockStateId(state));
        assert_eq!(table(1).as_deref(), Some("minecraft:blocks/torch"));
        assert_eq!(table(2).as_deref(), Some("minecraft:blocks/oak_sign"));
        assert_eq!(table(3).as_deref(), Some("minecraft:blocks/skeleton_skull"));
        assert_eq!(
            table(4).as_deref(),
            Some("minecraft:blocks/dead_brain_coral_fan")
        );
        // A table of its own wins over the standing block's.
        assert_eq!(table(5).as_deref(), Some("test:blocks/wall_lamp"));
        assert_eq!(
            table(6).as_deref(),
            Some("minecraft:blocks/cobblestone_wall")
        );
        assert_eq!(table(0), None);
    }

    #[test]
    fn content_mod_blocks_keep_their_namespace_in_loot_table_ids() {
        let facts = br#"{"defaults":{"minecraft:air":0,"loot_repro:glowing_amethyst":1},
            "states":[
            ["air",true,false,"","minecraft:air"],
            ["amethyst",false,false,"","loot_repro:glowing_amethyst"]
        ]}"#;
        let registry = BlockRegistry::from_facts_json(&facts[..]).unwrap();
        let mut items = Items::for_tests(HashMap::new());
        items.loot = Arc::new(
            [(
                "loot_repro:blocks/glowing_amethyst".to_owned(),
                json!({"pools": []}),
            )]
            .into_iter()
            .collect(),
        );

        assert_eq!(
            items
                .block_loot_table(&registry, BlockStateId(1))
                .as_deref(),
            Some("loot_repro:blocks/glowing_amethyst")
        );
    }

    #[test]
    fn entity_target_context_leaves_unaffected_rolls_and_rng_continuation_unchanged() {
        let mut items = Items::for_tests(HashMap::new());
        items.loot = Arc::new([("minecraft:entities/test".into(), json!({"pools":[{
            "rolls":{"type":"minecraft:uniform","min":1,"max":3},
            "condition":{"type":"minecraft:all_of","terms":[
                {"type":"minecraft:killed_by_player"},
                {"type":"minecraft:match_tool","predicate":{"items":"minecraft:stick"}}]},
            "entries":[{"type":"minecraft:item","name":"minecraft:diamond","weight":1},
                       {"type":"minecraft:item","name":"minecraft:iron_ingot","weight":3}],
            "modifier":[{"type":"minecraft:set_count","count":{"type":"minecraft:uniform","min":1,"max":4}}]
        }]}))].into_iter().collect());
        let target = horizon_world::loot::LootEntity::new("minecraft:sheep");
        let held = ItemStack::new("minecraft:stick", 1);
        let unused = |_: &Value, _: &horizon_world::loot::LootEntity| -> bool {
            panic!("no entity predicate on this unaffected path")
        };
        for seed in [0, 1, 99, i64::MAX] {
            for by_player in [false, true] {
                let mut old = LegacyRandom::new(seed);
                let mut bound = old.clone();
                let expected =
                    items.entity_drops("minecraft:entities/test", by_player, Some(&held), &mut old);
                let actual = items.entity_drops_with_target(
                    "minecraft:entities/test",
                    by_player,
                    Some(&held),
                    &target,
                    &unused,
                    &mut bound,
                    false,
                );
                assert_eq!(actual, expected);
                assert_eq!(bound.next_long(), old.next_long());
                assert_eq!(bound.next_int_bound(137), old.next_int_bound(137));
            }
        }
    }

    #[test]
    fn entity_target_context_reuses_the_loaded_matcher_only_for_this() {
        use horizon_world::loot::{LootData, LootEntity};
        let root = std::env::temp_dir().join(format!("h036-items-matcher-{}", std::process::id()));
        std::fs::create_dir_all(root.join("data/minecraft/loot_table")).unwrap();
        std::fs::write(root.join("items.json"), "{}").unwrap();
        let defaults = horizon_world::item_defaults::read(&root).unwrap();
        let data = LootData::load(&root, &PackOverlay::NONE, &defaults).unwrap();
        std::fs::remove_dir_all(&root).unwrap();
        let matcher = |p: &Value, e: &LootEntity| data.entity_matches(p, Some(e));
        let mut items = Items::for_tests(HashMap::new());
        for who in ["this", "attacker"] {
            items.loot = Arc::new(
                [(
                    "minecraft:entities/sheep".into(),
                    json!({"pools":[{"rolls":1,"entries":[{
                        "type":"minecraft:item","name":"minecraft:white_wool",
                        "condition":{"type":"minecraft:entity_properties","entity":who,"predicate":{
                            "minecraft:components":{"minecraft:sheep/color":"white"},
                            "minecraft:type_specific/sheep":{"sheared":false}}}
                    }]}]}),
                )]
                .into_iter()
                .collect(),
            );
            for (color, sheared) in [("white", false), ("white", true), ("red", false)] {
                let mut target = LootEntity::new("minecraft:sheep");
                target.sheep = Some((color.into(), sheared));
                let mut random = LegacyRandom::new(36);
                let actual = items.entity_drops_with_target(
                    "minecraft:entities/sheep",
                    true,
                    None,
                    &target,
                    &matcher,
                    &mut random,
                    false,
                );
                assert_eq!(
                    !actual.is_empty(),
                    who == "this" && color == "white" && !sheared
                );
                assert!(
                    items
                        .entity_drops(
                            "minecraft:entities/sheep",
                            true,
                            None,
                            &mut LegacyRandom::new(36)
                        )
                        .is_empty()
                );
            }
        }
    }

    /// `ENTITY_INTERACT` (`dropFromEntityInteractLootTable`): the roll
    /// binds `target_entity` and `interacting_entity` and no `this`, so a
    /// condition on `this` fails even when both slots are bound, and a
    /// missing interactor (a dispenser) fails its slot alone. With no
    /// ORIGIN in the param set, a `location_check` fails too.
    #[test]
    fn entity_interact_context_binds_target_and_interacting_only() {
        let mut items = Items::for_tests(HashMap::new());
        let gated = |entity: &str, item: &str| {
            json!({"rolls":1,"entries":[{
                "type":"minecraft:item","name":item,
                "condition":{"type":"minecraft:entity_properties","entity":entity,"predicate":{
                    "minecraft:entity_type": if entity == "interacting_entity" {
                        "minecraft:player"
                    } else {
                        "minecraft:armadillo"
                    }}}
            }]})
        };
        items.loot = Arc::new(
            [(
                "minecraft:test/interact".into(),
                json!({"pools":[
                    gated("target_entity", "minecraft:emerald"),
                    gated("interacting_entity", "minecraft:diamond"),
                    gated("this", "minecraft:stick"),
                    {"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:iron_ingot",
                        "condition":{"type":"minecraft:location_check","predicate":{
                            "dimension":"minecraft:overworld"}}}]},
                    {"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:armadillo_scute"}]}
                ]}),
            )]
            .into_iter()
            .collect(),
        );
        let target = horizon_world::loot::LootEntity::new("minecraft:armadillo");
        let player = horizon_world::loot::LootEntity::new("minecraft:player");
        let matcher = |predicate: &Value, entity: &horizon_world::loot::LootEntity| {
            predicate["minecraft:entity_type"].as_str() == Some(entity.kind.as_str())
        };
        let roll = |interacting: Option<&horizon_world::loot::LootEntity>| {
            items
                .loot_table_entity_interact(
                    "minecraft:test/interact",
                    None,
                    Some(&target),
                    interacting,
                    &matcher,
                    &mut LegacyRandom::new(36),
                )
                .iter()
                .map(|s| s.item.to_string())
                .collect::<Vec<_>>()
        };
        assert_eq!(
            roll(Some(&player)),
            [
                "minecraft:emerald",
                "minecraft:diamond",
                "minecraft:armadillo_scute"
            ],
            "both slots bind; `this` stays unbound"
        );
        assert_eq!(
            roll(None),
            ["minecraft:emerald", "minecraft:armadillo_scute"],
            "a missing interactor fails only its own slot"
        );
    }

    /// An advancement reward's roll (`AdvancementRewards.grant`):
    /// THIS_ENTITY is the player and ORIGIN their position, so an
    /// `entity_properties` distance gate on `this` and a `location_check`
    /// dimension gate both read the captured place. Without a place the
    /// entity gate fails closed (vanilla has no entity to test) while the
    /// location gate keeps this engine's no-place answer.
    #[test]
    fn advancement_target_and_place_gate_entity_and_location_conditions() {
        use horizon_world::loot::{LootData, LootLevel};
        let root =
            std::env::temp_dir().join(format!("items-advancement-target-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("data/minecraft/loot_table")).unwrap();
        std::fs::write(root.join("items.json"), "{}").unwrap();
        let defaults = horizon_world::item_defaults::read(&root).unwrap();
        let data = LootData::load(&root, &PackOverlay::NONE, &defaults).unwrap();
        let _ = std::fs::remove_dir_all(&root);
        let matcher =
            |p: &Value, e: &horizon_world::loot::LootEntity| data.entity_matches(p, Some(e));
        let mut items = Items::for_tests(HashMap::new());
        items.loot = Arc::new(
            [(
                "minecraft:test/advancement".into(),
                json!({"pools":[
                    {"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:diamond",
                        "condition":{"type":"minecraft:entity_properties","entity":"this","predicate":{
                            "minecraft:distance":{"absolute":{"max":1.0}}}}}]},
                    {"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:iron_ingot",
                        "condition":{"type":"minecraft:location_check","predicate":{
                            "dimension":"minecraft:overworld"}}}]}
                ]}),
            )]
            .into_iter()
            .collect(),
        );
        let mut player = horizon_world::loot::LootEntity::new("minecraft:player");
        player.position = Some([0.5, 64.0, 0.5]);
        let place = |origin: [f64; 3]| LootPlace {
            origin: Some(origin),
            level: Some(LootLevel {
                dimension: "minecraft:overworld".to_owned(),
                ..LootLevel::default()
            }),
            ..LootPlace::default()
        };
        let roll = |place: Option<LootPlace>| {
            let mut random = LegacyRandom::new(35);
            match place {
                Some(place) => with_native_loot_place(place, || {
                    items.loot_table_with_target(
                        "minecraft:test/advancement",
                        false,
                        None,
                        &player,
                        &matcher,
                        &mut random,
                    )
                }),
                None => items.loot_table_with_target(
                    "minecraft:test/advancement",
                    false,
                    None,
                    &player,
                    &matcher,
                    &mut random,
                ),
            }
            .iter()
            .map(|s| s.item.to_string())
            .collect::<Vec<_>>()
        };
        assert_eq!(
            roll(Some(place([0.5, 64.0, 0.5]))),
            ["minecraft:diamond", "minecraft:iron_ingot"]
        );
        assert_eq!(
            roll(Some(place([10.5, 64.0, 0.5]))),
            ["minecraft:iron_ingot"]
        );
        assert_eq!(roll(None), ["minecraft:iron_ingot"]);
    }

    /// An advancement reward roll now carries the player's place, so its
    /// `location_check` biomes and structures `#tag`s must resolve against
    /// that place (`LocationPredicate.biomes` / `.structures`): a tag the
    /// player is a member of passes, a literal id still passes, and both
    /// fail outside the tag. Before the place was captured these passed
    /// vacuously through the no-place answer.
    #[test]
    fn advancement_reward_biome_and_structure_tags_match_the_place() {
        use horizon_world::loot::{LootLevel, LootStructure};
        let mut items = Items::for_tests(HashMap::new());
        items.biome_tag_order = [(
            "minecraft:is_jungle".to_owned(),
            vec!["minecraft:jungle".to_owned()],
        )]
        .into_iter()
        .collect();
        items.structure_tag_order = [(
            "minecraft:villages".to_owned(),
            vec!["minecraft:village_plains".to_owned()],
        )]
        .into_iter()
        .collect();
        let entry = |name: &str, predicate: Value| {
            json!({"type": "minecraft:item", "name": name,
                "condition": {"type": "minecraft:location_check", "predicate": predicate}})
        };
        items.loot = Arc::new(
            [(
                "minecraft:test/advancement-biome".into(),
                json!({"pools":[
                    {"rolls":1,"entries":[entry("minecraft:diamond",
                        json!({"biomes": "#minecraft:is_jungle"}))]},
                    {"rolls":1,"entries":[entry("minecraft:emerald",
                        json!({"biomes": "minecraft:jungle"}))]},
                    {"rolls":1,"entries":[entry("minecraft:iron_ingot",
                        json!({"structures": "#minecraft:villages"}))]}
                ]}),
            )]
            .into_iter()
            .collect(),
        );
        let player = horizon_world::loot::LootEntity::new("minecraft:player");
        let matcher = |_p: &Value, _e: &horizon_world::loot::LootEntity| true;
        let place = |biome: &str, structures: Vec<LootStructure>| LootPlace {
            origin: Some([0.5, 64.0, 0.5]),
            level: Some(LootLevel {
                dimension: "minecraft:overworld".to_owned(),
                ..LootLevel::default()
            }),
            biome: Some(biome.to_owned()),
            structures: Some(structures),
            ..LootPlace::default()
        };
        let roll = |place: LootPlace| {
            let mut random = LegacyRandom::new(35);
            with_native_loot_place(place, || {
                items.loot_table_with_target(
                    "minecraft:test/advancement-biome",
                    false,
                    None,
                    &player,
                    &matcher,
                    &mut random,
                )
            })
            .iter()
            .map(|s| s.item.to_string())
            .collect::<Vec<_>>()
        };
        assert_eq!(
            roll(place(
                "minecraft:jungle",
                vec![LootStructure {
                    name: "minecraft:village_plains".to_owned(),
                    piece: true,
                }],
            )),
            [
                "minecraft:diamond",
                "minecraft:emerald",
                "minecraft:iron_ingot"
            ]
        );
        assert_eq!(
            roll(place("minecraft:desert", vec![])),
            Vec::<String>::new()
        );
    }

    /// `IntValueCheck` and `FloatValueCheck` test a number against a range.
    #[test]
    fn value_checks_test_their_range() {
        let (items, props) = empty_loot_inputs();
        for (condition, holds) in [
            (
                json!({"type":"minecraft:int_value_check","value":3,"test":3}),
                true,
            ),
            (
                json!({"type":"minecraft:int_value_check","value":3,"test":{"min":4}}),
                false,
            ),
            (
                json!({"type":"minecraft:float_value_check","value":0.5,"test":{"max":0.75}}),
                true,
            ),
            (
                json!({"type":"minecraft:float_value_check","value":0.5,"test":{"max":0.25}}),
                false,
            ),
        ] {
            let table = json!({"pools":[{"rolls":1,"condition":condition,
                "entries":[{"type":"minecraft:item","name":"minecraft:stick"}]}]});
            let drops = ctx(&items, None, &props, "").evaluate(&table, &mut LegacyRandom::new(1));
            assert_eq!(!drops.is_empty(), holds, "{condition}");
        }
        // With no bounds the value is not drawn: the counts vanilla 26.4.1 draws next.
        let any = json!({"type":"minecraft:uniform","min":1,"max":64});
        let table = json!({"pools":[{"rolls":1,
            "condition":{"type":"minecraft:int_value_check","value":any,"test":{}},
            "entries":[{"type":"minecraft:item","name":"minecraft:stick",
                "modifier":{"type":"minecraft:set_count","count":any}}]}]});
        for (seed, count) in [(1, 47), (17, 47), (1234, 42)] {
            let drops =
                ctx(&items, None, &props, "").evaluate(&table, &mut LegacyRandom::new(seed));
            assert_eq!(drops[0].count, count, "seed {seed}");
        }
        // A binomial's `n` is an int provider, whose uniform reaches both ends.
        let trials = json!({"type":"minecraft:binomial","p":1.0,
            "n":{"type":"minecraft:uniform","min":1,"max":2}});
        let mut random = LegacyRandom::new(1);
        let drawn: std::collections::BTreeSet<i32> = (0..50)
            .map(|_| LootContext::int_number(&trials, &mut random))
            .collect();
        assert_eq!(drawn.into_iter().collect::<Vec<_>>(), [1, 2]);
    }

    #[test]
    fn location_context_preserves_unaffected_rolls_and_rng_continuation() {
        let registry = BlockRegistry::from_facts_json(&br#"{"defaults":{"minecraft:stone":0},"states":[["stone",false,false,"","minecraft:stone"]]}"#[..]).unwrap();
        let mut items = Items::for_tests(HashMap::new());
        items.loot = Arc::new([("minecraft:blocks/stone".into(), json!({"pools":[{
            "rolls":{"type":"minecraft:uniform","min":1,"max":3},
            "condition":{"type":"minecraft:match_tool","predicate":{"items":"minecraft:stick"}},
            "entries":[{"type":"minecraft:item","name":"minecraft:diamond","weight":1},
                       {"type":"minecraft:item","name":"minecraft:emerald","weight":3}],
            "modifier":[{"type":"minecraft:set_count","count":{"type":"minecraft:uniform","min":1,"max":4}}]
        }]}))].into_iter().collect());
        let unused = |_: &Value| -> Option<bool> {
            panic!("unaffected conditions must not invoke location reader")
        };
        for seed in [0, 1, 79, i64::MAX] {
            for held in [None, Some(ItemStack::new("minecraft:stick", 1))] {
                let mut old = LegacyRandom::new(seed);
                let mut contextual = old.clone();
                assert_eq!(
                    items.block_drops(
                        &registry,
                        BlockStateId(0),
                        BlockLootRoll {
                            held: held.as_ref(),
                            ..Default::default()
                        },
                        &mut old,
                        None
                    ),
                    items.block_drops(
                        &registry,
                        BlockStateId(0),
                        BlockLootRoll {
                            held: held.as_ref(),
                            location: Some(&unused),
                            ..Default::default()
                        },
                        &mut contextual,
                        None,
                    )
                );
                assert_eq!(old.next_long(), contextual.next_long());
                assert_eq!(old.next_int_bound(137), contextual.next_int_bound(137));
            }
        }
    }

    #[test]
    fn location_context_keeps_unbound_and_unsupported_legacy_behavior() {
        let (items, properties) = empty_loot_inputs();
        let condition = json!({"type":"minecraft:location_check","predicate":{"block":{"blocks":"minecraft:stone"}}});
        let table = json!({"pools":[{"rolls":1,"condition":condition,"entries":[{"type":"minecraft:item","name":"minecraft:diamond"}]}]});
        let unbound = ctx(&items, None, &properties, "minecraft:stone");
        assert_eq!(
            unbound.evaluate(&table, &mut LegacyRandom::new(79)).len(),
            1
        );
        for value in [Some(false), Some(true), None] {
            let reader = |_: &Value| value;
            let bound = LootContext {
                location: Some(&reader),
                ..ctx(&items, None, &properties, "minecraft:stone")
            };
            assert_eq!(
                bound.evaluate(&table, &mut LegacyRandom::new(79)).len(),
                usize::from(value.unwrap_or(true))
            );
        }
    }

    /// `BlockPredicate.matchesBlockEntity`: an empty component matcher never
    /// requires a block entity, but a nonempty matcher does.
    #[test]
    fn match_block_empty_components_need_no_block_entity() {
        let (items, props) = empty_loot_inputs();
        assert!(items.matches_block_state(
            &json!({"blocks":"minecraft:stone","components":{}}),
            "minecraft:stone",
            &props,
        ));
        assert!(!items.matches_block_state(
            &json!({"blocks":"minecraft:chest","components":{}}),
            "minecraft:stone",
            &props,
        ));
        assert!(!items.matches_block_state(
            &json!({"blocks":"minecraft:stone","components":{"minecraft:custom_name":"Loot"}}),
            "minecraft:stone",
            &props,
        ));
    }

    /// A loot filter and a block predicate find a component's data by its JSON, in vanilla's
    /// number types and in the plain ints and doubles older items hold.
    #[test]
    fn exact_components_find_both_number_readings() {
        let (items, props) = empty_loot_inputs();
        let data = json!({"id": "minecraft:pig", "a": 1, "b": 0.5});
        for id in [
            "minecraft:custom_data",
            "minecraft:entity_data",
            "minecraft:block_entity_data",
            "minecraft:bucket_entity_data",
        ] {
            for have in [
                horizon_core::json_nbt::json_to_tag(&data).unwrap(),
                horizon_client_core::scoreboard::json_to_tag(&data),
            ] {
                let mut stack = ItemStack::new("minecraft:stick", 1);
                stack.data_mut().set_loot_component(id, &Some(have.clone()));
                assert!(
                    items.item_matches(&json!({"components": {id: data}}), &stack),
                    "{id}: {have:?}"
                );
                let place = LootPlace {
                    block_entity_components: Some(horizon_core::nbt::Tag::compound([(id, have)])),
                    ..LootPlace::default()
                };
                assert!(with_native_loot_place(place, || {
                    items.matches_block_state(
                        &json!({"components": {id: data}}),
                        "minecraft:chest",
                        &props,
                    )
                }));
            }
        }
    }

    /// `BlockPredicate.components`: every listed component must equal the
    /// block entity's collected value exactly; a different value, or one the
    /// entity does not carry, does not match.
    #[test]
    fn match_block_reads_the_block_entity_components() {
        let (items, props) = empty_loot_inputs();
        let collected = || {
            horizon_core::nbt::parse_snbt(
                r#"{"minecraft:container":[{slot:4,item:{id:"minecraft:stone",count:5}}],"minecraft:custom_name":"Loot"}"#,
            )
            .unwrap()
            .0
        };
        let matched = |predicate: Value| {
            let place = LootPlace {
                block_entity_components: Some(collected()),
                ..LootPlace::default()
            };
            with_native_loot_place(place, || {
                items.matches_block_state(&predicate, "minecraft:chest", &props)
            })
        };
        assert!(
            matched(json!({"blocks":"minecraft:chest","components":{
                "minecraft:container":[{"slot":4,"item":{"id":"minecraft:stone","count":5}}],
                "minecraft:custom_name":"Loot"}})),
            "the collected component values match"
        );
        assert!(
            !matched(json!({"blocks":"minecraft:chest","components":{
                "minecraft:container":[{"slot":4,"item":{"id":"minecraft:stone","count":6}}]}})),
            "a different component value does not"
        );
        assert!(
            !matched(json!({"blocks":"minecraft:chest","components":{
                "minecraft:custom_data":{"k":1}}})),
            "a component the entity does not carry does not"
        );
        assert!(
            !matched(json!({"blocks":"minecraft:chest","components":{
                "minecraft:custom_data":"{} trailing"}})),
            "invalid SNBT does not match a missing component"
        );
    }

    /// `BlockPredicate.components`: a JSON `custom_data` value and the same
    /// value as SNBT decode compatibly, so a whole JSON number matches saved
    /// `1b`; the JSON whole number also keeps its old `Int` match. Every
    /// other value stays exact.
    #[test]
    fn match_block_custom_data_json_and_snbt_decode_alike() {
        let (items, props) = empty_loot_inputs();
        let matched = |collected: &str, custom_data: Value| {
            let place = LootPlace {
                block_entity_components: Some(horizon_core::nbt::parse_snbt(collected).unwrap().0),
                ..LootPlace::default()
            };
            with_native_loot_place(place, || {
                items.matches_block_state(
                    &json!({"blocks":"minecraft:chest","components":{
                        "minecraft:custom_data":custom_data}}),
                    "minecraft:chest",
                    &props,
                )
            })
        };
        let byte = r#"{"minecraft:custom_data":{k:1b}}"#;
        let int = r#"{"minecraft:custom_data":{k:5}}"#;
        assert!(
            matched(byte, json!({"k":1})),
            "JSON 1 matches saved Byte(1)"
        );
        assert!(matched(byte, json!("{k:1b}")), "SNBT 1b still matches");
        assert!(
            matched(int, json!({"k":5})),
            "JSON 5 keeps matching saved Int(5)"
        );
        assert!(matched(int, json!("{k:5}")), "SNBT 5 matches saved Int(5)");
        assert!(
            !matched(byte, json!({"k":2})),
            "a different JSON value does not"
        );
        assert!(
            !matched(byte, json!("{k:2b}")),
            "a different SNBT value does not"
        );
    }

    /// A block's drops read the `LootPlace` the game captured around the roll
    /// (`block_loot_at`'s `with_native_loot_place`): a `location_check` the
    /// place answers holds, one it cannot answer fails, and a roll with no
    /// captured place keeps the engine's historical answer of true.
    #[test]
    fn block_drops_read_the_captured_place_for_location_check() {
        use horizon_world::loot::LootBlockState;
        let registry = BlockRegistry::from_facts_json(
            &br#"{"defaults":{"minecraft:stone":0,"minecraft:dirt":1},"states":[["stone",false,false,"","minecraft:stone"],["dirt",false,false,"","minecraft:dirt"]]}"#[..],
        )
        .unwrap();
        let mut items = Items::for_tests(HashMap::new());
        items.loot = Arc::new(
            [(
                "minecraft:blocks/stone".into(),
                json!({"pools":[{"rolls":1,
                    "condition":{"type":"minecraft:location_check","predicate":{"block":{"blocks":"minecraft:stone"}}},
                    "entries":[{"type":"minecraft:item","name":"minecraft:diamond"}]}]}),
            )]
            .into_iter()
            .collect(),
        );
        let place = |name: &str| LootPlace {
            origin: Some([0.5, 64.0, 0.5]),
            block: Some(LootBlockState {
                name: name.to_owned(),
                properties: horizon_world::chunk::BlockProperties::new(),
            }),
            ..LootPlace::default()
        };
        let drops = |place: Option<LootPlace>| {
            let mut random = LegacyRandom::new(1);
            match place {
                Some(place) => with_native_loot_place(place, || {
                    items.block_drops(
                        &registry,
                        BlockStateId(0),
                        BlockLootRoll::default(),
                        &mut random,
                        None,
                    )
                }),
                None => items.block_drops(
                    &registry,
                    BlockStateId(0),
                    BlockLootRoll::default(),
                    &mut random,
                    None,
                ),
            }
        };
        assert_eq!(drops(Some(place("minecraft:stone"))).len(), 1);
        assert!(
            drops(Some(place("minecraft:dirt"))).is_empty(),
            "a mismatched block fails"
        );
        assert_eq!(
            drops(None).len(),
            1,
            "an unbound roll keeps the legacy answer"
        );
    }

    /// `BlockLootSubProvider.createDoublePlantWithSeedDrops`: each pool of
    /// `tall_grass` is gated by a `location_check` for the other half, one
    /// block up or down. The captured place holds the broken half's origin
    /// only, so those checks keep the engine's answer of true: the plant
    /// still drops when it is broken, with the origin's facts captured.
    #[test]
    fn a_double_plants_offset_location_checks_still_hold_with_a_captured_place() {
        use horizon_world::loot::LootBlockState;
        let registry = BlockRegistry::from_facts_json(
            &br#"{"defaults":{"minecraft:tall_grass":0},"states":[["tall_grass",false,false,"","minecraft:tall_grass"]]}"#[..],
        )
        .unwrap();
        let other_half = |half: &str, offset_y: i64| {
            json!({"type":"minecraft:location_check","offsetY":offset_y,
                "predicate":{"block":{"blocks":"minecraft:tall_grass","state":{"half":half}}}})
        };
        let mut items = Items::for_tests(HashMap::new());
        items.loot = Arc::new(
            [(
                "minecraft:blocks/tall_grass".into(),
                json!({"pools":[
                    {"rolls":1,"conditions":[other_half("upper", 1)],
                     "entries":[{"type":"minecraft:item","name":"minecraft:wheat_seeds"}]},
                    {"rolls":1,"conditions":[other_half("lower", -1)],
                     "entries":[{"type":"minecraft:item","name":"minecraft:wheat_seeds"}]},
                ]}),
            )]
            .into_iter()
            .collect(),
        );
        let mut properties = horizon_world::chunk::BlockProperties::new();
        properties.insert("half".to_owned(), "lower".to_owned());
        let place = LootPlace {
            origin: Some([0.5, 64.0, 0.5]),
            block: Some(LootBlockState {
                name: "minecraft:tall_grass".to_owned(),
                properties,
            }),
            ..LootPlace::default()
        };
        let mut random = LegacyRandom::new(1);
        let drops = with_native_loot_place(place, || {
            items.block_drops(
                &registry,
                BlockStateId(0),
                BlockLootRoll::default(),
                &mut random,
                None,
            )
        });
        assert_eq!(drops.len(), 2, "both pools hold, one per half");
    }

    fn ctx<'a>(
        items: &'a Items,
        held: Option<&'a ItemStack>,
        props: &'a horizon_world::chunk::BlockProperties,
        block: &'a str,
    ) -> LootContext<'a, LegacyRandom> {
        LootContext {
            query: horizon_world::loot::query::current_query(),
            items,
            block,
            properties: props,
            held,
            killed_by_player: block.is_empty(),
            luck: 0.0,
            explosion_radius: None,
            this_entity: false,
            entity_levels: None,
            block_levels: None,
            target: None,
            target_nbt: None,
            interact_target: None,
            interact_actor: None,
            location: None,
            keep_empty: false,
            dynamic: &[],
            command: None,
        }
    }

    /// A mod's kind nobody claims fails; a reference by name isn't a kind,
    /// and fails too.
    #[test]
    fn an_unclaimed_condition_of_a_mods_kind_fails() {
        let (items, props) = empty_loot_inputs();
        let table = |condition: Value| {
            json!({"pools":[{"rolls":1,"entries":[
                {"type":"minecraft:item","name":"minecraft:stone","condition":condition}]}]})
        };
        let mut random = LegacyRandom::new(7);
        let mut drops = |condition: Value, block: &str| {
            ctx(&items, None, &props, block)
                .evaluate(&table(condition), &mut random)
                .len()
        };
        assert_eq!(drops(json!({"type":"mymod:always"}), "minecraft:stone"), 0);
        assert_eq!(drops(json!({"type":"mymod:always"}), ""), 0);
        assert_eq!(drops(json!("mymod:always"), "minecraft:stone"), 0);
        assert_eq!(drops(Value::Null, "minecraft:stone"), 1);
    }

    /// A mod's function kind changes the stack the items engine drops: what
    /// the hook leaves in the stack comes back (item, count, a component),
    /// through the conversion the block-drop path uses.
    #[test]
    fn a_mod_function_changes_the_stack_the_items_engine_drops() {
        let (items, props) = empty_loot_inputs();
        let mut random = LegacyRandom::new(7);
        let block = ctx(&items, None, &props, "minecraft:stone");
        let native = block.native_loot_context(&mut random);
        let mut stack = ItemStack::new("minecraft:stone", 1);
        mod_function(
            "mymod:seven",
            &json!({"type": "mymod:seven"}),
            &native,
            &mut stack,
            |_, _, _, loot| {
                loot.item = "minecraft:diamond".to_owned();
                loot.count = 7;
                loot.components.push((
                    "minecraft:custom_data".to_owned(),
                    Some(
                        horizon_core::json_nbt::json_to_tag(&json!({"machine": "furnace"}))
                            .unwrap(),
                    ),
                ));
            },
        );
        assert_eq!(&*stack.item, "minecraft:diamond");
        assert_eq!(stack.count, 7);
        assert_eq!(
            stack.data().and_then(|d| d.other("minecraft:custom_data")),
            Some(&horizon_client_core::scoreboard::json_to_tag(
                &json!({"machine": "furnace"})
            ))
        );
    }

    #[test]
    fn loot_patches_keep_nbt_types_removals_and_order() {
        let mut stack = ItemStack::new("minecraft:stone", 1);
        stack
            .data_mut()
            .set_other("test:array", Some(Tag::ByteArray(vec![7])));
        stack.data_mut().set_other("test:byte", Some(Tag::Byte(7)));
        let before = loot_of(&stack);
        assert!(
            before
                .components
                .contains(&("test:array".into(), Some(Tag::ByteArray(vec![7]))))
        );
        assert!(
            before
                .components
                .contains(&("test:byte".into(), Some(Tag::Byte(7))))
        );
        let mut after = before.clone();
        after.components.extend([
            ("test:array".into(), Some(Tag::List(vec![Tag::Int(7)]))),
            ("test:array".into(), None),
            ("test:array".into(), Some(Tag::ByteArray(vec![7]))),
            ("test:byte".into(), None),
        ]);
        apply_loot(&before, &after, &mut stack);
        assert_eq!(
            stack.data().unwrap().other("test:array"),
            Some(&Tag::ByteArray(vec![7]))
        );
        assert_eq!(stack.data().unwrap().other("test:byte"), None);
    }

    #[test]
    fn loot_trim_patch_decodes_materializes_captures_and_removes() {
        let mut stack = ItemStack::new("minecraft:iron_chestplate", 1);
        let before = loot_of(&stack);
        let mut after = before.clone();
        let trim = horizon_core::json_nbt::json_to_tag(
            &json!({"material": "minecraft:gold", "pattern": "minecraft:sentry"}),
        )
        .unwrap();
        after.components.push(("minecraft:trim".into(), Some(trim)));
        apply_loot(&before, &after, &mut stack);
        assert_eq!(
            stack.data().unwrap().trim.as_ref().cloned(),
            Some((
                crate::item_data::trim::Holder::Named("minecraft:gold".into()),
                crate::item_data::trim::Holder::Named("minecraft:sentry".into())
            ))
        );
        let captured = loot_of(&stack);
        assert_eq!(
            captured.components,
            vec![(
                "minecraft:trim".into(),
                Some(Tag::Compound(
                    [
                        ("material".into(), Tag::String("minecraft:gold".into())),
                        ("pattern".into(), Tag::String("minecraft:sentry".into())),
                    ]
                    .into()
                ))
            )]
        );
        let mut removed = captured.clone();
        removed.components.push(("minecraft:trim".into(), None));
        apply_loot(&captured, &removed, &mut stack);
        assert!(stack.data().is_none_or(|data| data.trim.is_none()));
    }

    #[test]
    fn an_unrelated_loot_patch_does_not_restore_a_captured_name() {
        let mut stack = ItemStack::new("minecraft:stick", 1);
        stack
            .data_mut()
            .set_loot_name("minecraft:custom_name", &json!("Old"));
        let before = loot_of(&stack);
        let mut after = before.clone();
        after
            .names
            .push(("minecraft:custom_name".into(), json!("New")));
        after
            .components
            .push(("test:byte".into(), Some(Tag::Byte(7))));
        apply_loot(&before, &after, &mut stack);
        assert_eq!(
            stack.data().unwrap().custom_name,
            Some(horizon_core::nbt::Tag::String("New".into()))
        );
    }

    /// A function that leaves the stack alone keeps its own form: the round
    /// trip through the loot engine's stack changes nothing.
    #[test]
    fn a_mod_function_that_changes_nothing_keeps_the_stacks_form() {
        let (items, props) = empty_loot_inputs();
        let mut random = LegacyRandom::new(7);
        let block = ctx(&items, None, &props, "minecraft:stone");
        let native = block.native_loot_context(&mut random);
        let mut stack = ItemStack::new("minecraft:diamond_sword", 1);
        stack.enchant("minecraft:sharpness", 3);
        stack
            .data_mut()
            .set_loot_name("minecraft:custom_name", &json!("Excalibur"));
        let before = stack.clone();
        mod_function(
            "mymod:nothing",
            &json!({"type": "mymod:nothing"}),
            &native,
            &mut stack,
            |_, _, _, _| {},
        );
        assert_eq!(stack, before);
    }

    /// The items engine reaches the function hook: a pool whose function kind
    /// is a mod's draws the hook's one `next_long` where a vanilla pool draws
    /// none. The hook is unclaimed here, so the drop keeps its count.
    #[test]
    fn a_mod_function_kind_reaches_the_items_engines_roll() {
        let (items, props) = empty_loot_inputs();
        let vanilla = json!({"pools":[{"rolls":1,"entries":[
            {"type":"minecraft:item","name":"minecraft:stone"}]}]});
        let modded = json!({"pools":[{"rolls":1,"entries":[
            {"type":"minecraft:item","name":"minecraft:stone"}],
            "modifier":[{"type":"mymod:duplicate","factor":2}]}]});
        let mut a = LegacyRandom::new(100);
        let mut b = LegacyRandom::new(100);
        let _ = ctx(&items, None, &props, "minecraft:stone").evaluate(&vanilla, &mut a);
        let expected: Vec<i64> = (0..5).map(|_| b.next_long()).collect();
        let got: Vec<i64> = (0..5).map(|_| a.next_long()).collect();
        assert_eq!(got, expected, "a vanilla table shifted the random");

        let mut c = LegacyRandom::new(100);
        let mut d = LegacyRandom::new(100);
        let drops = ctx(&items, None, &props, "minecraft:stone").evaluate(&modded, &mut c);
        let _ = d.next_long(); // the hook's seed
        let expected: Vec<i64> = (0..5).map(|_| d.next_long()).collect();
        let got: Vec<i64> = (0..5).map(|_| c.next_long()).collect();
        assert_eq!(got, expected, "the mod function did not draw its seed");
        assert_eq!(drops.len(), 1);
        assert_eq!(drops[0].count, 1);
    }

    /// A pool's functions run on each stack a `dynamic` entry emits.
    #[test]
    fn functions_run_on_each_dynamic_drop() {
        let (items, props) = empty_loot_inputs();
        let table = json!({"pools":[{"rolls":1,
            "modifier":{"type":"minecraft:set_count","count":1,"add":true},
            "entries":[{"type":"minecraft:dynamic","name":"minecraft:sherds"}]}]});
        let mut named = ItemStack::new("minecraft:brick", 2);
        named
            .data_mut()
            .set_loot_name("minecraft:custom_name", &json!("Kept"));
        let dynamic = [ItemStack::new("minecraft:angler_pottery_sherd", 1), named];
        let roll = BlockLootRoll {
            dynamic: &dynamic,
            ..Default::default()
        };
        let mut random = LegacyRandom::new(1);
        let drops =
            items.roll_block_table(&table, "minecraft:decorated_pot", &props, roll, &mut random);
        let seen: Vec<_> = drops.iter().map(|d| (&*d.item, d.count)).collect();
        assert_eq!(
            seen,
            [
                ("minecraft:angler_pottery_sherd", 2),
                ("minecraft:brick", 3)
            ]
        );
        let name = drops[1].data().and_then(|d| d.custom_name_plain());
        assert_eq!(name.as_deref(), Some("Kept"));
    }

    #[test]
    fn fortune_silk_touch_and_looting() {
        let (items, props) = empty_loot_inputs();
        let mut pick = ItemStack::new("minecraft:diamond_pickaxe", 1);
        pick.enchant("minecraft:fortune", 3);
        let ore = json!({"pools":[{"rolls":1,"entries":[{"type":"minecraft:alternatives","children":[
            {"type":"minecraft:item","condition":"minecraft:tool/can_silk_touch","name":"minecraft:diamond_ore"},
            {"type":"minecraft:item","name":"minecraft:diamond","modifier":[{"type":"minecraft:apply_bonus","enchantment":"minecraft:fortune","formula":"minecraft:ore_drops"}]}]}]}]});
        let mut random = LegacyRandom::new(7);
        let n = 20000;
        let total: u32 = (0..n)
            .map(|_| {
                ctx(&items, Some(&pick), &props, "minecraft:diamond_ore")
                    .evaluate(&ore, &mut random)
                    .iter()
                    .map(|s| s.count)
                    .sum::<u32>()
            })
            .sum();
        // Fortune III ore drops average (1 + 1 + 2 + 3 + 4) / 5 = 2.2 diamonds.
        let mean = f64::from(total) / f64::from(n);
        assert!((mean - 2.2).abs() < 0.05, "{mean}");
        let mut silk = ItemStack::new("minecraft:diamond_pickaxe", 1);
        silk.enchant("minecraft:silk_touch", 1);
        let drops =
            ctx(&items, Some(&silk), &props, "minecraft:diamond_ore").evaluate(&ore, &mut random);
        assert_eq!(&*drops[0].item, "minecraft:diamond_ore");
        let plain = ItemStack::new("minecraft:diamond_pickaxe", 1);
        let drops =
            ctx(&items, Some(&plain), &props, "minecraft:diamond_ore").evaluate(&ore, &mut random);
        assert_eq!((&*drops[0].item, drops[0].count), ("minecraft:diamond", 1));
        // Looting III adds level x uniform(0, 1) on player kills.
        let flesh = json!({"pools":[{"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:rotten_flesh","modifier":[
            {"type":"minecraft:set_count","count":{"type":"minecraft:uniform","min":0.0,"max":2.0}},
            {"type":"minecraft:enchanted_count_increase","count":{"type":"minecraft:uniform","min":0.0,"max":1.0},"enchantment":"minecraft:looting"}]}]}]});
        let mut sword = ItemStack::new("minecraft:iron_sword", 1);
        sword.enchant("minecraft:looting", 3);
        let looted: u32 = (0..n)
            .map(|_| {
                ctx(&items, Some(&sword), &props, "")
                    .evaluate(&flesh, &mut random)
                    .iter()
                    .map(|s| s.count)
                    .sum::<u32>()
            })
            .sum();
        let base: u32 = (0..n)
            .map(|_| {
                ctx(&items, None, &props, "")
                    .evaluate(&flesh, &mut random)
                    .iter()
                    .map(|s| s.count)
                    .sum::<u32>()
            })
            .sum();
        assert!(f64::from(looted) / f64::from(n) > f64::from(base) / f64::from(n) + 1.0);
        // Table bonus uses the chance for the tool's level.
        let leaves = json!({"pools":[{"rolls":1,"conditions":[{"type":"minecraft:table_bonus","enchantment":"minecraft:fortune","chances":[0.0,0.0,0.0,1.0]}],"entries":[{"type":"minecraft:item","name":"minecraft:apple"}]}]});
        assert_eq!(
            ctx(&items, Some(&pick), &props, "minecraft:oak_leaves")
                .evaluate(&leaves, &mut random)
                .len(),
            1
        );
        assert!(
            ctx(&items, Some(&plain), &props, "minecraft:oak_leaves")
                .evaluate(&leaves, &mut random)
                .is_empty()
        );
    }

    #[test]
    fn set_potion_gives_the_potion_its_contents() {
        let (items, props) = empty_loot_inputs();
        let table = json!({"pools":[{"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:splash_potion",
            "modifier":{"type":"minecraft:set_potion","id":"minecraft:fire_resistance"}}]}]});
        let drops = ctx(&items, None, &props, "").evaluate(&table, &mut LegacyRandom::new(1));
        assert_eq!(drops.len(), 1);
        assert_eq!(&*drops[0].item, "minecraft:splash_potion");
        assert_eq!(drops[0].potion(), Some("minecraft:fire_resistance"));
    }

    /// `SetRandomPotionFunction`'s tag options use the same default namespace
    /// as the potion registry.
    #[test]
    fn set_random_potion_reads_tag_options_with_a_default_namespace() {
        let mut items = Items::for_tests(HashMap::new());
        items.potion_tag_order.insert(
            "minecraft:test".to_owned(),
            vec!["minecraft:fire_resistance".to_owned()],
        );
        let props = horizon_world::chunk::BlockProperties::new();
        for options in [json!("#test"), json!("#:test")] {
            let table = json!({"pools":[{"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:potion",
                "modifier":{"type":"minecraft:set_random_potion","options":options}}]}]});
            let drops = ctx(&items, None, &props, "").evaluate(&table, &mut LegacyRandom::new(1));
            assert_eq!(drops[0].potion(), Some("minecraft:fire_resistance"));
        }
    }

    /// What `levels` answers is what `/loot ... kill`'s two readers use, with
    /// no player at all; a level left alone rolls as if nobody were asked.
    #[test]
    fn the_answered_level_drives_a_kills_count_and_chance() {
        let (items, props) = empty_loot_inputs();
        let reads = std::cell::RefCell::new(Vec::new());
        let levels = |_: &mut LegacyRandom, id: &str, level: u32| {
            reads.borrow_mut().push((id.to_owned(), level));
            3
        };
        let answered = LootContext {
            killed_by_player: false,
            entity_levels: Some(&levels),
            ..ctx(&items, None, &props, "")
        };
        let count = json!({"pools":[{"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:bone","modifier":[{"type":"minecraft:enchanted_count_increase","count":2.0,"enchantment":"minecraft:looting"}]}]}]});
        let got = answered.evaluate(&count, &mut LegacyRandom::new(7));
        assert_eq!(got[0].count, 7);
        let chance = json!({"pools":[{"rolls":1,"conditions":[{"type":"minecraft:random_chance_with_enchanted_bonus","enchantment":"minecraft:looting","unenchanted_chance":0.0,"enchanted_chance":1.0}],"entries":[{"type":"minecraft:item","name":"minecraft:bone"}]}]});
        assert_eq!(
            answered.evaluate(&chance, &mut LegacyRandom::new(7)).len(),
            1
        );
        let looting = ("minecraft:looting".to_owned(), 0);
        assert_eq!(*reads.borrow(), [looting.clone(), looting]);

        let mut sword = ItemStack::new("minecraft:iron_sword", 1);
        sword.enchant("minecraft:looting", 2);
        let same = |_: &mut LegacyRandom, _: &str, level: u32| level;
        let table = json!({"pools":[{"rolls":1,"conditions":[{"type":"minecraft:random_chance_with_enchanted_bonus","enchantment":"minecraft:looting","unenchanted_chance":0.5,"enchanted_chance":0.5}],"entries":[{"type":"minecraft:item","name":"minecraft:bone","modifier":[{"type":"minecraft:enchanted_count_increase","count":{"type":"minecraft:uniform","min":0.0,"max":3.0},"enchantment":"minecraft:looting"}]}]}]});
        for seed in 0..16 {
            let (mut plain, mut asked) = (LegacyRandom::new(seed), LegacyRandom::new(seed));
            let expected = ctx(&items, Some(&sword), &props, "").evaluate(&table, &mut plain);
            let got = LootContext {
                entity_levels: Some(&same),
                ..ctx(&items, Some(&sword), &props, "")
            }
            .evaluate(&table, &mut asked);
            assert_eq!(
                got.iter().map(|s| s.count).collect::<Vec<_>>(),
                expected.iter().map(|s| s.count).collect::<Vec<_>>()
            );
            assert_eq!(asked.next_long(), plain.next_long());
        }
    }

    /// A draw the answer makes on the roll's random is a draw of the roll.
    #[test]
    fn a_kills_answer_draws_on_the_rolls_own_random() {
        let (items, props) = empty_loot_inputs();
        let drawing = |random: &mut LegacyRandom, _: &str, level: u32| {
            random.next_int();
            level
        };
        let context = LootContext {
            entity_levels: Some(&drawing),
            ..ctx(&items, None, &props, "")
        };
        let table = json!({"pools":[{"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:bone","modifier":[{"type":"minecraft:enchanted_count_increase","count":1.0,"enchantment":"minecraft:looting"}]}]}]});
        let mut random = LegacyRandom::new(7);
        context.evaluate(&table, &mut random);
        let mut expected = LegacyRandom::new(7);
        expected.next_int();
        assert_eq!(random.next_long(), expected.next_long());
    }

    /// A mod may answer any level, and it counts as `MAX_LOOT_LEVEL`.
    #[test]
    fn a_kills_largest_level_counts_as_the_most_a_table_reads() {
        let (items, props) = empty_loot_inputs();
        let huge = |_: &mut LegacyRandom, _: &str, _: u32| u32::MAX;
        let context = LootContext {
            entity_levels: Some(&huge),
            ..ctx(&items, None, &props, "")
        };
        let count = json!({"pools":[{"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:bone","modifier":[{"type":"minecraft:enchanted_count_increase","count":2.0,"enchantment":"minecraft:looting"}]}]}]});
        let got = context.evaluate(&count, &mut LegacyRandom::new(7));
        assert_eq!(got[0].count, 1 + 2 * MAX_LOOT_LEVEL as u32);
        let squared = json!({"pools":[{"rolls":1,"conditions":[{"type":"minecraft:random_chance_with_enchanted_bonus","enchantment":"minecraft:looting","unenchanted_chance":0.0,"enchanted_chance":{"type":"minecraft:levels_squared","added":0.0}}],"entries":[{"type":"minecraft:item","name":"minecraft:bone"}]}]});
        assert_eq!(
            context.evaluate(&squared, &mut LegacyRandom::new(7)).len(),
            1
        );
    }

    #[test]
    fn unrelated_entity_reader_does_not_ask_the_block_listener() {
        let (items, props) = empty_loot_inputs();
        let reads = std::cell::Cell::new(0);
        let levels = |_: &str, _: u32| {
            reads.set(reads.get() + 1);
            3
        };
        let table = json!({"pools":[{"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:bone","modifier":[{"type":"minecraft:enchanted_count_increase","enchantment":"minecraft:looting","count":2.0}]}]}]});
        let drops = items.roll_block_table(
            &table,
            "minecraft:stone",
            &props,
            BlockLootRoll {
                levels: Some(&levels),
                ..Default::default()
            },
            &mut LegacyRandom::new(7),
        );
        assert_eq!(drops.len(), 1);
        assert_eq!(drops[0].count, 1);
        assert_eq!(reads.get(), 0);
    }

    #[test]
    fn unrelated_block_reader_does_not_ask_the_entity_listener() {
        let (items, props) = empty_loot_inputs();
        let reads = std::cell::Cell::new(0);
        let levels = |_: &mut LegacyRandom, _: &str, _: u32| {
            reads.set(reads.get() + 1);
            3
        };
        let context = LootContext {
            entity_levels: Some(&levels),
            ..ctx(&items, None, &props, "")
        };
        let table = json!({"pools":[{"rolls":1,"conditions":[{"type":"minecraft:table_bonus","enchantment":"minecraft:fortune","chances":[0.0,0.0,0.0,1.0]}],"entries":[{"type":"minecraft:item","name":"minecraft:bone"}]}]});
        let mut random = LegacyRandom::new(7);
        assert!(context.evaluate(&table, &mut random).is_empty());
        assert_eq!(reads.get(), 0);
        let mut expected = LegacyRandom::new(7);
        expected.next_float();
        assert_eq!(random.next_long(), expected.next_long());
    }

    /// The game's answer is the level a block table's count and condition
    /// use; the tool keeps its own, and the table's draws stay the formula's.
    #[test]
    fn a_game_level_replaces_the_tools_in_a_block_table() {
        let (items, props) = empty_loot_inputs();
        let mut pick = ItemStack::new("minecraft:iron_pickaxe", 1);
        pick.enchant("minecraft:fortune", 1);
        let reads = std::cell::RefCell::new(Vec::new());
        let levels = |_: &mut LegacyRandom, id: &str, level: u32| {
            reads.borrow_mut().push((id.to_owned(), level));
            3
        };
        let answered = |pick| LootContext {
            block_levels: Some(&levels),
            target: None,
            interact_target: None,
            interact_actor: None,
            ..ctx(&items, pick, &props, "minecraft:stone")
        };
        let count = json!({"pools":[{"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:diamond","modifier":[{"type":"minecraft:apply_bonus","enchantment":"minecraft:fortune","formula":"minecraft:uniform_bonus_count","parameters":{"bonusMultiplier":2}}]}]}]});
        let mut random = LegacyRandom::new(7);
        let got = answered(Some(&pick)).evaluate(&count, &mut random);
        let mut expected = LegacyRandom::new(7);
        let bonus = expected.next_int_bound(7).unwrap() as u32;
        assert_eq!(got[0].count, 1 + bonus);
        assert_eq!(random.next_int(), expected.next_int());
        assert_eq!(*reads.borrow(), [("minecraft:fortune".to_owned(), 1)]);
        assert_eq!(pick.enchantment_level("minecraft:fortune"), 1);

        let chance = json!({"pools":[{"rolls":1,"conditions":[{"type":"minecraft:table_bonus","enchantment":"minecraft:fortune","chances":[0.0,0.0,0.0,1.0]}],"entries":[{"type":"minecraft:item","name":"minecraft:apple"}]}]});
        assert!(
            ctx(&items, None, &props, "minecraft:stone")
                .evaluate(&chance, &mut LegacyRandom::new(7))
                .is_empty()
        );
        let got = answered(None).evaluate(&chance, &mut LegacyRandom::new(7));
        assert_eq!(&*got[0].item, "minecraft:apple");
        assert_eq!(reads.borrow()[1], ("minecraft:fortune".to_owned(), 0));
    }

    /// A mod can answer any level, and it counts as `MAX_LOOT_LEVEL`: no
    /// formula overflows, and `binomial_with_bonus_count` draws once a level
    /// up to there, so its loop stays short.
    #[test]
    fn the_largest_level_counts_as_the_most_a_table_reads() {
        let (items, props) = empty_loot_inputs();
        let levels = |_: &mut LegacyRandom, _: &str, _: u32| u32::MAX;
        let context = LootContext {
            block_levels: Some(&levels),
            target: None,
            interact_target: None,
            interact_actor: None,
            ..ctx(&items, None, &props, "minecraft:stone")
        };
        for bonus in [
            json!({"type":"minecraft:apply_bonus","enchantment":"minecraft:fortune","formula":"minecraft:ore_drops"}),
            json!({"type":"minecraft:apply_bonus","enchantment":"minecraft:fortune","formula":"minecraft:uniform_bonus_count","parameters":{"bonusMultiplier":2}}),
        ] {
            let table = json!({"pools":[{"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:diamond","modifier":[bonus, bonus, bonus]}]}]});
            for seed in 0..32 {
                let drops = context.evaluate(&table, &mut LegacyRandom::new(seed));
                assert!(drops.iter().all(|stack| stack.count <= i32::MAX as u32));
            }
        }
        let binomial = json!({"pools":[{"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:wheat_seeds","modifier":[{"type":"minecraft:apply_bonus","enchantment":"minecraft:fortune","formula":"minecraft:binomial_with_bonus_count","parameters":{"extra":3,"probability":1.0}}]}]}]});
        let mut random = LegacyRandom::new(7);
        let drops = context.evaluate(&binomial, &mut random);
        assert_eq!(drops[0].count, 1 + MAX_LOOT_LEVEL as u32 + 3);
        let mut expected = LegacyRandom::new(7);
        for _ in 0..MAX_LOOT_LEVEL + 3 {
            expected.next_float();
        }
        assert_eq!(random.next_long(), expected.next_long());
    }

    /// Vanilla's levels stop at 255, below the bound: such a level reads and
    /// draws in full.
    #[test]
    fn the_largest_vanilla_level_is_read_in_full() {
        let (items, props) = empty_loot_inputs();
        let mut pick = ItemStack::new("minecraft:iron_pickaxe", 1);
        pick.enchant("minecraft:fortune", 255);
        let binomial = json!({"pools":[{"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:wheat_seeds","modifier":[{"type":"minecraft:apply_bonus","enchantment":"minecraft:fortune","formula":"minecraft:binomial_with_bonus_count","parameters":{"extra":3,"probability":1.0}}]}]}]});
        let context = ctx(&items, Some(&pick), &props, "minecraft:stone");
        let drops = context.evaluate(&binomial, &mut LegacyRandom::new(7));
        assert_eq!(drops[0].count, 1 + 255 + 3);
    }
    /// `/loot give` and every other table this engine rolls: set_name and
    /// set_components reach the stack, as they do in a chest's roll.
    #[test]
    fn set_name_and_set_components_reach_the_rolled_item() {
        let mut items = Items::for_tests(HashMap::new());
        // The apple's prototype carries `food`, as the prepared game's does:
        // a removal marker survives only for a component the prototype has.
        let (food, _) = horizon_core::nbt::parse_snbt(r#"{"minecraft:food":{}}"#).unwrap();
        let Tag::Compound(food) = food else {
            panic!("a prototype compound");
        };
        items.component_defaults = Arc::new(HashMap::from([("minecraft:apple".to_owned(), food)]));
        let props = horizon_world::chunk::BlockProperties::new();
        let effects = json!({"custom_effects":[{"id":"minecraft:absorption","duration":2400}]});
        let table = json!({"pools":[{"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:potion",
            "modifier":[
                {"type":"minecraft:set_components","components":{"minecraft:potion_contents":effects,"custom_data":{"a":1,"b":0.5}}},
                {"type":"minecraft:set_name","target":"item_name","name":{"text":"Potion of 1-Up","italic":false}},
                {"type":"minecraft:set_name","name":"Lucky"},
                {"type":"minecraft:set_name"}]}]}]});
        let drops = ctx(&items, None, &props, "").evaluate(&table, &mut LegacyRandom::new(1));
        let saved = crate::item_data::encode_components(&drops[0]).expect("components");
        // Custom data has vanilla's number types, as a recipe's or a trade's has.
        assert_eq!(
            saved.get("minecraft:custom_data"),
            Some(&Tag::compound([
                ("a", Tag::Byte(1)),
                ("b", Tag::Float(0.5f32.to_bits()))
            ]))
        );
        let saved = horizon_client_core::scoreboard::tag_to_json(&saved);
        assert_eq!(saved["minecraft:custom_name"], "Lucky");
        assert_eq!(saved["minecraft:item_name"]["text"], "Potion of 1-Up");
        let effect = &saved["minecraft:potion_contents"]["custom_effects"][0];
        assert_eq!(effect["id"], "minecraft:absorption");
        assert_eq!(effect["duration"], 2400);
        // The potion's effect is where drinking reads it, not only saved.
        assert_eq!(
            drops[0].custom_potion_effects(),
            [("minecraft:absorption".to_owned(), 2400, 0)]
        );
        // `!id` takes away a component the item has by default.
        let apple = json!({"pools":[{"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:apple",
            "modifier":{"type":"minecraft:set_components","components":{"!food":{}}}}]}]});
        let drops = ctx(&items, None, &props, "").evaluate(&apple, &mut LegacyRandom::new(1));
        let saved = crate::item_data::encode_components(&drops[0]).expect("components");
        assert!(saved.get("!minecraft:food").is_some());
    }

    /// `LimitCount`: one number is both bounds, and a bound may be a provider.
    #[test]
    fn limit_count_reads_exact_and_provider_bounds() {
        let (items, props) = empty_loot_inputs();
        let constant = |n: i32| json!({"type":"minecraft:constant","value":n});
        for (limit, expected) in [
            (json!(3), 3),
            (json!(12), 12),
            (json!({"max": constant(4)}), 4),
            (json!({"min": constant(11)}), 11),
            (json!({"min": 1, "max": 20}), 10),
            (json!({"max": -1}), 0),
        ] {
            let table = json!({"pools":[{"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:stick",
            "modifier":[
                {"type":"minecraft:set_count","count":10},
                {"type":"minecraft:limit_count","limit":limit}]}]}]});
            let drops = ctx(&items, None, &props, "").evaluate(&table, &mut LegacyRandom::new(1));
            let count: u32 = drops.iter().map(|s| s.count).sum();
            assert_eq!(count, expected, "{limit}");
        }
    }

    /// `SetAttributesFunction`: a modifier replaces the entry with its
    /// attribute and id; `replace` starts from no modifiers.
    #[test]
    fn set_attributes_replaces_matching_entry() {
        let (items, props) = empty_loot_inputs();
        let roll = |replace: Option<bool>| {
            let mut table = json!({"pools":[{"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:diamond_sword",
            "modifier":[
                {"type":"minecraft:set_components","components":{"minecraft:attribute_modifiers":[
                    {"type":"minecraft:generic.attack_damage","slot":"mainhand","id":"minecraft:generic.attack_damage","amount":7.0,"operation":"add_value"},
                    {"type":"minecraft:generic.movement_speed","slot":"mainhand","id":"minecraft:generic.movement_speed","amount":0.1,"operation":"add_value"}]}},
                {"type":"minecraft:set_attributes","modifiers":[
                    {"id":":generic.attack_damage","attribute":":generic.attack_damage","operation":"add_value","amount":2.5,"slot":"mainhand"},
                    {"id":"minecraft:generic.attack_speed","attribute":"minecraft:generic.attack_speed","operation":"add_value","amount":-2.4,"slot":"mainhand"}]}
            ]}]}]});
            if let Some(replace) = replace {
                table["pools"][0]["entries"][0]["modifier"][1]["replace"] = json!(replace);
            }
            ctx(&items, None, &props, "").evaluate(&table, &mut LegacyRandom::new(1))
        };
        let rows = |stack: &ItemStack| {
            let tag = stack
                .data()
                .and_then(|d| d.other("minecraft:attribute_modifiers"))
                .cloned()
                .expect("attribute_modifiers");
            let Tag::List(list) = tag else {
                panic!("a list")
            };
            list.iter()
                .map(|e| {
                    let amount = match e.get("amount") {
                        Some(Tag::Double(bits)) => f64::from_bits(*bits),
                        Some(Tag::Float(bits)) => f64::from(f32::from_bits(*bits)),
                        Some(Tag::Int(v)) => f64::from(*v),
                        Some(Tag::Long(v)) => *v as f64,
                        Some(Tag::Short(v)) => f64::from(*v),
                        Some(Tag::Byte(v)) => f64::from(*v),
                        other => panic!("amount {other:?}"),
                    };
                    let ty = match e.get("type") {
                        Some(Tag::String(t)) => t.to_string_lossy(),
                        other => panic!("type {other:?}"),
                    };
                    (ty, amount)
                })
                .collect::<Vec<_>>()
        };
        // The seeded patch amount keeps its saved double; provider-drawn
        // amounts ride f32, so -2.4 lands as its f32 value.
        assert_eq!(
            rows(&roll(Some(false))[0]),
            [
                ("minecraft:generic.movement_speed".to_string(), 0.1),
                ("minecraft:generic.attack_damage".to_string(), 2.5),
                (
                    "minecraft:generic.attack_speed".to_string(),
                    f64::from(-2.4f32)
                ),
            ]
        );
        assert_eq!(
            rows(&roll(Some(true))[0]),
            [
                ("minecraft:generic.attack_damage".to_string(), 2.5),
                (
                    "minecraft:generic.attack_speed".to_string(),
                    f64::from(-2.4f32)
                ),
            ]
        );
        // Omitted `replace` defaults to true, as vanilla's codec does.
        assert_eq!(rows(&roll(None)[0]), rows(&roll(Some(true))[0]));
    }

    /// `SetAttributesFunction` seeding: with `replace: false` the stack's
    /// effective modifiers are its item type's defaults (no patch here),
    /// and an addition matching a default's attribute+id replaces it.
    #[test]
    fn set_attributes_seeds_from_the_item_defaults() {
        let mut items = Items::for_tests(HashMap::new());
        Arc::make_mut(&mut items.items).insert(
            Arc::from("minecraft:stick"),
            ItemInfo {
                id: Arc::from("minecraft:stick"),
                max_stack: 64,
                modifiers: vec![
                    crate::item_data::ModifierRow::new(
                        "minecraft:generic.step_height",
                        "minecraft:default_step",
                        1.0,
                        "add_value",
                        "feet",
                    ),
                    crate::item_data::ModifierRow::new(
                        "minecraft:generic.attack_damage",
                        "minecraft:default_damage",
                        3.0,
                        "add_value",
                        "mainhand",
                    ),
                ],
                ..ItemInfo::default()
            },
        );
        let props = horizon_world::chunk::BlockProperties::new();
        let roll = |replace: Option<bool>| {
            let mut table = json!({"pools": [{"rolls": 1, "entries": [{"type": "minecraft:item", "name": "minecraft:stick", "modifier": {"type": "minecraft:set_attributes", "modifiers": [{"id": "minecraft:default_step", "attribute": "minecraft:generic.step_height", "operation": "add_multiplied_total", "amount": 2.5, "slot": "mainhand"}]}}]}]});
            if let Some(replace) = replace {
                table["pools"][0]["entries"][0]["modifier"]["replace"] = json!(replace);
            }
            ctx(&items, None, &props, "").evaluate(&table, &mut LegacyRandom::new(1))
        };
        let rows = |stack: &ItemStack| {
            let tag = stack
                .data()
                .and_then(|d| d.other("minecraft:attribute_modifiers"))
                .cloned()
                .expect("attribute_modifiers");
            horizon_world::loot::attribute_rows_from_tag(&tag)
                .iter()
                .map(|(id, attribute, _, amount, _)| (id.clone(), attribute.clone(), *amount))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            rows(&roll(None)[0]),
            [(
                "minecraft:default_step".to_string(),
                "minecraft:generic.step_height".to_string(),
                2.5
            )]
        );
        assert_eq!(
            rows(&roll(Some(false))[0]),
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
    }

    /// `CopyNameFunction` from the target entity, `FillPlayerHeadFunction`
    /// from its profile, and `CopyCustomDataFunction` from its carried
    /// save — with the conditions those sources need (`attacker` is not a
    /// slot this engine carries, so its name copy leaves the stack).
    #[test]
    fn copy_sources_reach_the_rolled_item() {
        let mut items = Items::for_tests(HashMap::new());
        let table = json!({"pools":[{"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:player_head",
        "modifier":[
            {"type":"minecraft:copy_name","source":"this"},
            {"type":"minecraft:copy_custom_data",
             "source":{"type":"minecraft:context","target":"this"},
             "ops":[{"source":"extra","target":"list","op":"replace"}]},
            {"type":"minecraft:fill_player_head","entity":"this"},
            {"type":"minecraft:copy_name","source":"attacker"}
        ]}]}]});
        items.loot = Arc::new(
            [("minecraft:entities/pig".to_string(), table)]
                .into_iter()
                .collect(),
        );
        let (nbt, _) = horizon_core::nbt::parse_snbt("{extra:[1,2]}").unwrap();
        let mut target = horizon_world::loot::LootEntity::new("minecraft:player");
        target.custom_name = Some(Tag::String("Bob".into()));
        target.nbt = Some(nbt);
        target.profile = Some(Tag::compound([("name", Tag::String("Bob".into()))]));
        let drops = items.entity_drops_with_target(
            "minecraft:entities/pig",
            false,
            None,
            &target,
            &|_, _| true,
            &mut LegacyRandom::new(1),
            false,
        );
        assert_eq!(drops.len(), 1, "{drops:?}");
        let data = drops[0].data().expect("components");
        assert_eq!(data.custom_name_plain().as_deref(), Some("Bob"), "{data:?}");
        assert_eq!(drops[0].profile_name().as_deref(), Some("Bob"));
        let custom = data
            .other("minecraft:custom_data")
            .cloned()
            .expect("custom_data");
        assert_eq!(
            horizon_client_core::scoreboard::tag_to_json(&custom),
            json!({"list": [1, 2]})
        );
    }

    /// `CopyNameFunction` and `CopyComponentsFunction` from the block
    /// entity the place captured, the include filter applied.
    #[test]
    fn copy_from_the_block_entity_place() {
        let (items, props) = empty_loot_inputs();
        let table = json!({"pools":[{"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:chest",
        "modifier":[
            {"type":"minecraft:copy_name","source":"block_entity"},
            {"type":"minecraft:copy_components","source":"block_entity","include":["minecraft:custom_data"],"exclude":["minecraft:custom_name"]}
        ]}]}]});
        let place = LootPlace {
            block_entity_components: Some(Tag::compound([
                ("minecraft:custom_name", Tag::String("Loot".into())),
                ("minecraft:custom_data", Tag::compound([("a", Tag::Int(1))])),
            ])),
            ..LootPlace::default()
        };
        let drops = horizon_world::loot::with_native_loot_place(place, || {
            ctx(&items, None, &props, "").evaluate(&table, &mut LegacyRandom::new(1))
        });
        let data = drops[0].data().expect("components");
        assert_eq!(data.custom_name_plain().as_deref(), Some("Loot"));
        assert!(data.other("minecraft:custom_data").is_some(), "{data:?}");
    }

    /// `SetContainerContentsFunction` fills the named container component
    /// of the output stack; `ModifyContainerContentsFunction` runs its
    /// modifier over what the stack already holds.
    #[test]
    fn set_and_modify_contents_rewrite_the_container_components() {
        let (items, props) = empty_loot_inputs();
        let table = json!({"pools":[{"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:shulker_box",
        "modifier":[
            {"type":"minecraft:set_contents","component":"minecraft:container","entries":[
                {"type":"minecraft:item","name":"minecraft:stick","modifier":{"type":"minecraft:set_count","count":3}},
                {"type":"minecraft:item","name":"minecraft:apple"}
            ]},
            {"type":"minecraft:modify_contents","component":"minecraft:container",
             "modifier":{"type":"minecraft:set_count","count":9}}
        ]}]}]});
        let drops = ctx(&items, None, &props, "").evaluate(&table, &mut LegacyRandom::new(1));
        let container = &drops[0].data().expect("components").container;
        assert_eq!(container.len(), 2, "{container:?}");
        assert_eq!(container[0].0, 0);
        assert_eq!(&*container[0].1.item, "minecraft:stick");
        assert_eq!(container[0].1.count, 9);
        assert_eq!(container[1].0, 1);
        assert_eq!(&*container[1].1.item, "minecraft:apple");
    }

    #[test]
    fn nested_set_contents_emits_in_order_and_propagates_a_roll_abort() {
        let (items, props) = empty_loot_inputs();
        let nested_roll = json!({"rolls":1,"entries":[
            {"type":"minecraft:item","name":"minecraft:diamond"}
        ]});
        let overflowing_roll = json!({"rolls":1,"entries":[
            {"type":"minecraft:item","name":"minecraft:apple","weight":2147483647},
            {"type":"minecraft:item","name":"minecraft:stick","weight":2147483647}
        ]});
        let table = |nested_pools: Vec<Value>| {
            json!({"pools":[
                {"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:bone"}]},
                {"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:shulker_box",
                    "modifier":{"type":"minecraft:set_contents","component":"minecraft:container",
                        "entries":[{"type":"minecraft:sequence","children":[
                            {"type":"minecraft:loot_table","value":{"pools":nested_pools},
                                "modifier":{"type":"minecraft:set_count","count":3}},
                            {"type":"minecraft:item","name":"minecraft:apple",
                                "modifier":{"type":"minecraft:set_count","count":{"type":"minecraft:uniform","min":1,"max":4}}}
                        ]}]}
                }]}
            ]})
        };
        let context = ctx(&items, None, &props, "");
        let drops = context.evaluate(&table(vec![nested_roll.clone()]), &mut LegacyRandom::new(1));
        let contents = &drops[1].data().expect("nested contents").container;
        assert_eq!(contents.len(), 2);
        assert_eq!(
            (contents[0].0, &*contents[0].1.item, contents[0].1.count),
            (0, "minecraft:diamond", 3)
        );
        assert_eq!(
            (contents[1].0, &*contents[1].1.item),
            (1, "minecraft:apple")
        );

        let mut random = LegacyRandom::new(1);
        let drops = context.evaluate(&table(vec![nested_roll, overflowing_roll]), &mut random);
        assert_eq!(drops.len(), 1, "the throwing container must not be emitted");
        assert_eq!(&*drops[0].item, "minecraft:bone");
        assert_eq!(
            random.next_long(),
            LegacyRandom::new(1).next_long(),
            "no later draws"
        );
    }

    /// `ModifyContainerContentsFunction` parity: no contents, no work;
    /// container slots keep their indices (`fromItems`: empties are
    /// holes, trailing trim only) and each result is limited to its max
    /// stack size.
    #[test]
    fn modify_contents_without_contents_preserves_slots_and_limits() {
        let (items, props) = empty_loot_inputs();
        let table = json!({"pools":[{"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:bundle",
            "modifier":{"type":"minecraft:modify_contents","component":"minecraft:bundle_contents",
             "modifier":{"type":"minecraft:set_count","count":5}}}]}]});
        let drops = ctx(&items, None, &props, "").evaluate(&table, &mut LegacyRandom::new(1));
        assert!(
            drops[0]
                .data()
                .is_none_or(|d| !d.sets_component("minecraft:bundle_contents")),
            "{:?}",
            drops[0].data()
        );

        let roll_container = |stick_count: u32, apple_count: u32, count_delta: i32| {
            let table = json!({"pools":[{"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:shulker_box",
            "modifier":[
                {"type":"minecraft:set_components","components":{"minecraft:container":[
                    {"slot":5,"item":{"id":"minecraft:stick","count":stick_count}},
                    {"slot":2,"item":{"id":"minecraft:apple","count":apple_count}}]}},
                {"type":"minecraft:modify_contents","component":"minecraft:container",
                 "modifier":{"type":"minecraft:set_count","count":count_delta,"add":true}}
            ]}]}]});
            let drops = ctx(&items, None, &props, "").evaluate(&table, &mut LegacyRandom::new(1));
            drops[0].data().expect("components").container.clone()
        };
        let container = roll_container(2, 1, 200);
        assert_eq!(container.len(), 2, "{container:?}");
        assert_eq!(container[0].0, 2);
        assert_eq!(&*container[0].1.item, "minecraft:apple");
        assert_eq!(container[0].1.count, 64);
        assert_eq!(container[1].0, 5);
        assert_eq!(&*container[1].1.item, "minecraft:stick");
        assert_eq!(container[1].1.count, 64);
        // Start with valid positive counts. The modifier empties slot 5,
        // leaving only slot 2 at its original index.
        let container = roll_container(2, 3, -2);
        assert_eq!(container.len(), 1, "{container:?}");
        assert_eq!(container[0].0, 2);
        assert_eq!(&*container[0].1.item, "minecraft:apple");
        assert_eq!(container[0].1.count, 1);
    }

    /// `ItemPredicate` in `match_tool`: a list of items, a count, components and
    /// any enchantment in a level range.
    #[test]
    fn item_predicates_read_lists_counts_and_any_enchantment() {
        let (items, props) = empty_loot_inputs();
        let mut tool = ItemStack::new("minecraft:iron_axe", 1);
        tool.enchant("minecraft:sharpness", 3);
        tool.data_mut()
            .set_loot_name("minecraft:custom_name", &json!("Keep"));
        let any =
            |levels: Value| json!({"predicates":{"minecraft:enchantments":[{"levels":levels}]}});
        for (predicate, holds) in [
            (
                json!({"items":["minecraft:shears","minecraft:iron_axe"]}),
                true,
            ),
            (json!({"items":["minecraft:shears"]}), false),
            (json!({"count":1}), true),
            (json!({"count":{"min":2}}), false),
            (
                json!({"predicates":{"minecraft:enchantments":[{"enchantments":["sharpness"]}]}}),
                true,
            ),
            (json!({"components":{"custom_name":"Keep"}}), true),
            (json!({"components":{"custom_name":"Other"}}), false),
            (json!({"components":{"minecraft:lore":["x"]}}), false),
            (any(json!({"min":3})), true),
            (any(json!(2)), false),
        ] {
            let table = json!({"pools":[{"rolls":1,
                "condition":{"type":"minecraft:match_tool","predicate":predicate},
                "entries":[{"type":"minecraft:item","name":"minecraft:stick"}]}]});
            let drops =
                ctx(&items, Some(&tool), &props, "").evaluate(&table, &mut LegacyRandom::new(1));
            assert_eq!(!drops.is_empty(), holds, "{predicate}");
        }
    }

    /// `SetContainerLootTableFunction`, `SetFireworksFunction` and
    /// `SetFireworkExplosionFunction` rewrite their components, and
    /// `SetRandomDyesFunction`/`SetRandomPotionFunction` pick as vanilla's.
    #[test]
    fn container_loot_fireworks_dyes_and_potion() {
        let (items, props) = empty_loot_inputs();
        let table = json!({"pools":[{"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:firework_rocket",
        "modifier":[
            {"type":"minecraft:set_loot_table","loot_table_id":"minecraft:chests/simple_dungeon","seed":42},
            {"type":"minecraft:set_fireworks","flight_duration":2,
             "explosions":{"mode":"append","values":[{"shape":"burst","colors":[255],"has_trail":true}]}},
            {"type":"minecraft:set_firework_explosion","shape":"creeper","colors":[1,2],"has_twinkle":true}
        ]}]}]});
        let drops = ctx(&items, None, &props, "").evaluate(&table, &mut LegacyRandom::new(1));
        let data = drops[0].data().expect("components");
        let loot = data
            .other("minecraft:container_loot")
            .expect("container_loot");
        assert_eq!(
            loot.get("loot_table"),
            Some(&Tag::String("minecraft:chests/simple_dungeon".into()))
        );
        assert_eq!(loot.get("seed"), Some(&Tag::Long(42)));
        let (flight, explosions) = data.fireworks.clone().expect("fireworks");
        assert_eq!(flight, 2);
        assert_eq!(explosions.len(), 1);
        assert_eq!(explosions[0].shape, crate::firework::FireworkShape::Burst);
        assert_eq!(explosions[0].colors, [255]);
        assert!(explosions[0].trail);
        let explosion = data.firework_explosion.clone().expect("firework_explosion");
        assert_eq!(explosion.shape, crate::firework::FireworkShape::Creeper);
        assert_eq!(explosion.colors, [1, 2]);
        assert!(explosion.twinkle);

        let table = json!({"pools":[{"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:leather_chestplate",
        "modifier":[
            {"type":"minecraft:set_count","count":5},
            {"type":"minecraft:set_random_dyes","number_of_dyes":0},
            {"type":"minecraft:set_random_dyes","number_of_dyes":1}
        ]}]}]});
        let drops = ctx(&items, None, &props, "").evaluate(&table, &mut LegacyRandom::new(1));
        assert_eq!(drops[0].count, 1);
        assert!(drops[0].data().is_some_and(|d| d.dyed_color.is_some()));

        let table = json!({"pools":[{"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:potion",
            "modifier":{"type":"minecraft:set_random_potion","options":["minecraft:fire_resistance"]}}]}]});
        let drops = ctx(&items, None, &props, "").evaluate(&table, &mut LegacyRandom::new(1));
        assert_eq!(drops[0].potion(), Some("minecraft:fire_resistance"));
    }

    /// `EnchantmentActiveCheck`: with no ENCHANTMENT_ACTIVE parameter in
    /// a loot context the check fails either way round.
    #[test]
    fn enchantment_active_check_never_holds_in_loot() {
        let (items, props) = empty_loot_inputs();
        for active in [true, false] {
            let table = json!({"pools":[{"rolls":1,
                "condition":{"type":"minecraft:enchantment_active_check","active":active},
                "entries":[{"type":"minecraft:item","name":"minecraft:stone"}]}]});
            let drops = ctx(&items, None, &props, "").evaluate(&table, &mut LegacyRandom::new(1));
            assert!(drops.is_empty(), "active={active}");
        }
    }

    /// A count may be computed from other providers.
    #[test]
    fn a_count_reads_an_arithmetic_provider() {
        let (items, props) = empty_loot_inputs();
        let table = json!({"pools":[{"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:stick",
            "modifier":{"type":"minecraft:set_count","count":
                {"type":"minecraft:add","inputs":[2, {"type":"minecraft:from_float","input":
                    {"type":"minecraft:mul","inputs":[1.5, 3.0]}}]}}}]}]});
        let drops = ctx(&items, None, &props, "").evaluate(&table, &mut LegacyRandom::new(1));
        assert_eq!(drops[0].count, 6);
    }

    /// `SetComponentsFunction`/`applyComponentsAndValidate`: a patch that
    /// leaves the stack strict-invalid (here a count of 64 over a lowered
    /// max stack size of 16) reverts whole — the harmless companion entry
    /// in the same patch goes with it — while a patch that stays valid
    /// lands.
    #[test]
    fn a_strict_invalid_set_components_patch_reverts_whole() {
        let (items, props) = empty_loot_inputs();
        let roll = |patch: serde_json::Value| {
            let table = json!({"pools":[{"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:ender_pearl",
                "modifier":[
                    {"type":"minecraft:set_count","count":64,"add":false},
                    {"type":"minecraft:set_components","components":patch}]}]}]});
            ctx(&items, None, &props, "")
                .evaluate(&table, &mut LegacyRandom::new(1))
                .into_iter()
                .next()
                .expect("one drop")
        };
        let reverted = roll(json!({
            "minecraft:max_stack_size": 16,
            "minecraft:custom_data": {"kept": 1},
        }));
        assert_eq!(
            (&*reverted.item, reverted.count),
            ("minecraft:ender_pearl", 64)
        );
        let saved = crate::item_data::encode_components(&reverted);
        assert!(saved.is_none(), "the whole patch reverted: {saved:?}");
        let kept = roll(json!({
            "minecraft:max_stack_size": 99,
            "minecraft:custom_data": {"kept": 1},
        }));
        let saved = crate::item_data::encode_components(&kept).expect("components");
        assert_eq!(
            saved
                .get("minecraft:custom_data")
                .and_then(|t| t.get("kept")),
            Some(&horizon_core::nbt::Tag::Byte(1))
        );
    }

    /// `/loot give` and every other table this dispatcher rolls: the two
    /// enchantment functions (`EnchantWithLevelsFunction`,
    /// `EnchantRandomlyFunction`) put their enchantments on the stack.
    #[test]
    fn loot_enchant_functions_enchant_the_rolled_item() {
        let Some(items) = super::prepared_items() else {
            return;
        };
        let props = horizon_world::chunk::BlockProperties::new();
        let mut random = LegacyRandom::new(11);
        // A sword at levels 20..39 comes out enchanted, as in an End city.
        let levels = json!({"pools":[{"rolls":1,"entries":[{"type":"minecraft:item",
            "name":"minecraft:diamond_sword","modifier":[
            {"type":"minecraft:enchant_with_levels","levels":{"type":"minecraft:uniform","min":20.0,"max":39.0}}]}]}]});
        let mut enchanted = 0;
        for _ in 0..40 {
            let drops = ctx(&items, None, &props, "").evaluate(&levels, &mut random);
            if drops[0].enchantments().is_empty() {
                continue;
            }
            enchanted += 1;
            assert_eq!(&*drops[0].item, "minecraft:diamond_sword");
            // Levels stay within the enchantment's range.
            for (id, level) in drops[0].enchantments() {
                let max = items
                    .enchantments
                    .get(id)
                    .expect("a known enchantment")
                    .max_level;
                assert!((1..=max).contains(level), "{id} at {level}");
            }
        }
        assert!(
            enchanted > 30,
            "only {enchanted} of 40 rolls were enchanted"
        );
        // `enchant_randomly` on a book makes one enchanted book, its levels
        // stored; the pool is the enchantment tag it names.
        let book = json!({"pools":[{"rolls":1,"entries":[{"type":"minecraft:item",
            "name":"minecraft:book","modifier":[
            {"type":"minecraft:enchant_randomly","options":"#minecraft:on_random_loot"}]}]}]});
        let drops = ctx(&items, None, &props, "").evaluate(&book, &mut random);
        assert_eq!(&*drops[0].item, "minecraft:enchanted_book");
        assert_eq!(drops[0].count, 1);
        assert!(drops[0].enchantments().is_empty());
        let stored = drops[0].stored_enchantments();
        assert_eq!(stored.len(), 1, "{stored:?}");
        assert!(
            items
                .enchantments
                .in_tag("minecraft:on_random_loot", &stored[0].0)
        );
        // An item no enchantment accepts keeps none of them.
        let dirt = json!({"pools":[{"rolls":1,"entries":[{"type":"minecraft:item",
            "name":"minecraft:dirt","modifier":[
            {"type":"minecraft:enchant_with_levels","levels":{"type":"minecraft:constant","value":30.0}}]}]}]});
        let drops = ctx(&items, None, &props, "").evaluate(&dirt, &mut random);
        assert!(drops[0].enchantments().is_empty());
    }

    fn reload_enchantments(
        name: &str,
        opening: &[(&str, Value)],
        reloading: &[(&str, Value)],
    ) -> Items {
        let root = std::env::temp_dir().join(format!("horizon-{name}-{}", std::process::id()));
        fs::create_dir_all(&root).unwrap();
        fs::write(
            root.join("items.json"),
            r#"{"minecraft:book":{},"minecraft:enchanted_book":{},"minecraft:diamond_sword":{},"minecraft:stick":{}}"#,
        ).unwrap();
        let defaults = horizon_world::item_defaults::read(&root).unwrap();
        let load = |files: &[(&str, Value)], kept: Option<&crate::enchant::Enchantments>| {
            let files: Vec<_> = files
                .iter()
                .map(|(key, value)| ((*key).to_owned(), vec![serde_json::to_vec(value).unwrap()]))
                .collect();
            Items::load_with(
                &root,
                &HashMap::new(),
                &PackOverlay::new(&files),
                &defaults,
                kept,
            )
            .unwrap()
        };
        let open = load(opening, None);
        let items = load(reloading, Some(&open.enchantments));
        fs::remove_dir_all(root).unwrap();
        items
    }

    #[test]
    fn reloading_rebinds_original_enchantment_holder_set_expressions() {
        let definition = json!({
            "supported_items": {"type": "neoforge:or", "values": ["#test:eligible"]},
            "primary_items": {"type": "neoforge:or", "values": ["#test:eligible"]},
            "exclusive_set": {"type": "neoforge:or", "values": ["#test:conflicts"]}
        });
        let eligible = "tags/test:item/eligible";
        let conflicts = "tags/test:enchantment/conflicts";
        let items = reload_enchantments(
            "holder-reload",
            &[
                ("enchantment/test:bound", definition),
                ("enchantment/test:other", json!({})),
                (eligible, json!({"values":["minecraft:diamond_sword"]})),
                (conflicts, json!({"values":["test:other"]})),
            ],
            &[
                (eligible, json!({"values":["minecraft:stick"]})),
                (conflicts, json!({"values":[]})),
            ],
        );
        let e = &items.enchantments;
        assert!(e.is_primary(&items, e.get("test:bound").unwrap(), "minecraft:stick"));
        assert!(!e.can_enchant(&items, "test:bound", "minecraft:diamond_sword"));
        assert!(e.compatible("test:bound", "test:other"));
    }

    #[test]
    fn book_loot_only_draws_from_the_open_enchantment_registry() {
        let items = reload_enchantments(
            "book-reload",
            &[
                ("enchantment/test:old", json!({"max_level":1})),
                (
                    "enchantment/test:rejected",
                    json!({"effects":{"minecraft:damage":[
                        {"effect":{"type":"missing:damage"}}
                    ]}}),
                ),
            ],
            &[
                ("enchantment/test:new", json!({"max_level":1})),
                (
                    "tags/test:enchantment/required",
                    json!({"values":["test:old","test:new"]}),
                ),
                (
                    "tags/test:enchantment/optional",
                    json!({"values":["test:old",{"id":"test:new","required":false},
                        {"id":"test:rejected","required":false}]}),
                ),
            ],
        );
        // `TagLoader.tryBuildTag` rejects a whole tag for a missing required
        // entry, but only skips that entry when optional.
        assert!(items.enchantments.tag_members("test:required").is_none());
        assert_eq!(
            items.enchantments.tag("test:optional"),
            &[Arc::<str>::from("test:old")]
        );
        let props = horizon_world::chunk::BlockProperties::new();
        let roll = |options| {
            let table = json!({"pools":[{"rolls":1,"entries":[{"type":"minecraft:item",
                "name":"minecraft:book","modifier":[
                {"type":"minecraft:enchant_randomly","options":options}]}]}]});
            ctx(&items, None, &props, "")
                .evaluate(&table, &mut LegacyRandom::new(0))
                .remove(0)
        };
        assert_eq!(&*roll("#test:required").item, "minecraft:book");
        assert_eq!(&*roll("test:new").item, "minecraft:book");
        assert_eq!(
            roll("#test:optional").stored_enchantments(),
            [(Arc::<str>::from("test:old"), 1)]
        );
    }

    /// `Mth.nextInt(random, 1, max)` returns `1` without drawing when the
    /// enchantment has one level (`EnchantRandomlyFunction.enchantItem`), so
    /// the rolls after it must not shift. Vanilla with `LegacyRandom(11)`: a
    /// Mending book, then `set_count` uniform 1..64, is 46.
    #[test]
    fn a_single_level_enchantment_draws_no_level() {
        let Some(items) = super::prepared_items() else {
            return;
        };
        let props = horizon_world::chunk::BlockProperties::new();
        let table = json!({"pools":[{"rolls":1,"entries":[{"type":"minecraft:item",
            "name":"minecraft:book","modifier":[
            {"type":"minecraft:enchant_randomly","options":"minecraft:mending"},
            {"type":"minecraft:set_count","count":{"type":"minecraft:uniform","min":1.0,"max":64.0}}]}]}]});
        let drops = ctx(&items, None, &props, "").evaluate(&table, &mut LegacyRandom::new(11));
        assert_eq!(drops.len(), 1);
        assert_eq!(&*drops[0].item, "minecraft:enchanted_book");
        assert_eq!(
            drops[0].stored_enchantments(),
            [("minecraft:mending".to_owned().into(), 1)],
            "the book keeps its single-level enchantment"
        );
        // 46 is vanilla's count for this seed; an extra level draw gives 28.
        assert_eq!(drops[0].count, 46);
    }

    #[test]
    fn loot_evaluation_never_emits_positive_air_stacks() {
        let items = Items::for_tests(HashMap::new());
        let empty_with_pool_count = json!({
            "pools": [{
                "rolls": 1,
                "modifier": {"type": "minecraft:set_count", "count": 1},
                "entries": [{
                    "type": "minecraft:empty"
                }]
            }]
        });
        let air_item = json!({
            "pools": [{
                "rolls": 1,
                "entries": [{
                    "type": "minecraft:item",
                    "name": "minecraft:air"
                }]
            }]
        });
        let missing_name = json!({
            "pools": [{
                "rolls": 1,
                "entries": [{
                    "type": "minecraft:item"
                }]
            }]
        });
        let empty_name = json!({
            "pools": [{
                "rolls": 1,
                "entries": [{
                    "type": "minecraft:item",
                    "name": ""
                }]
            }]
        });
        for table in [
            &empty_with_pool_count,
            &air_item,
            &missing_name,
            &empty_name,
        ] {
            let drops =
                items.inline_loot_table_for_command(table, None, &mut LegacyRandom::new(1), false);
            assert!(drops.is_empty(), "expected no air drops, got {drops:?}");
        }
        for table in [&empty_with_pool_count, &missing_name, &empty_name] {
            let drops =
                items.inline_loot_table_for_command(table, None, &mut LegacyRandom::new(1), true);
            assert!(
                drops.is_empty(),
                "expected no emitted entries with keep_empty, got {drops:?}"
            );
        }
        // Explicit air entry with keep_empty=true normalises to count 0 so slots stay empty.
        let air_kept =
            items.inline_loot_table_for_command(&air_item, None, &mut LegacyRandom::new(1), true);
        assert_eq!(air_kept.len(), 1);
        assert_eq!(&*air_kept[0].item, "minecraft:air");
        assert_eq!(air_kept[0].count, 0);

        // Real item reduced to zero preserves its empty position before a later real item.
        let zero_then_diamond = json!({
            "pools": [
                {
                    "rolls": 1,
                    "entries": [{
                        "type": "minecraft:item",
                        "name": "minecraft:iron_ingot",
                        "modifier": {"type": "minecraft:set_count", "count": 0}
                    }]
                },
                {
                    "rolls": 1,
                    "entries": [{
                        "type": "minecraft:item",
                        "name": "minecraft:diamond"
                    }]
                }
            ]
        });
        let kept = items.inline_loot_table_for_command(
            &zero_then_diamond,
            None,
            &mut LegacyRandom::new(1),
            true,
        );
        assert_eq!(kept.len(), 2);
        assert_eq!((&*kept[0].item, kept[0].count), ("minecraft:iron_ingot", 0));
        assert_eq!((&*kept[1].item, kept[1].count), ("minecraft:diamond", 1));
    }

    /// A content root's remainders reach the mods' items; vanilla's stay its own.
    #[test]
    fn mod_items_take_their_crafting_remainders() {
        let root =
            std::env::temp_dir().join(format!("horizon-craft-remainders-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("data/minecraft/loot_table")).unwrap();
        let items = r#"{"minecraft:bowl": {}, "minecraft:milk_bucket": {}, "ruby:stew": {}}"#;
        fs::write(root.join("items.json"), items).unwrap();
        let defaults = horizon_world::item_defaults::read(&root).unwrap();
        let catalog = |root: &Path| Items::catalog(root, &PackOverlay::NONE, &defaults).unwrap();
        let remainder = |items: &Items, id: &str| items.items[id].crafting_remainder.clone();
        let vanilla = catalog(&root);
        assert_eq!(remainder(&vanilla, "ruby:stew"), None);
        fs::write(
            root.join(MOD_CRAFT_REMAINDERS),
            r#"{"ruby:stew": "minecraft:bowl"}"#,
        )
        .unwrap();
        let modded = catalog(&root);
        assert_eq!(
            remainder(&modded, "ruby:stew").as_deref(),
            Some("minecraft:bowl")
        );
        assert_eq!(
            remainder(&modded, "minecraft:milk_bucket").as_deref(),
            Some("minecraft:bucket")
        );
        assert_eq!(remainder(&modded, "minecraft:bowl"), None);
        fs::remove_dir_all(&root).unwrap();
    }

    /// A content root's templates make the mods' items what they copy (`ItemInfo::is`).
    #[test]
    fn mod_items_are_their_templates() {
        let root =
            std::env::temp_dir().join(format!("horizon-item-templates-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("data/minecraft/loot_table")).unwrap();
        let items = r#"{"minecraft:fishing_rod": {}, "minecraft:stick": {}, "ruby:rod": {}}"#;
        fs::write(root.join("items.json"), items).unwrap();
        let defaults = horizon_world::item_defaults::read(&root).unwrap();
        let catalog = |root: &Path| Items::catalog(root, &PackOverlay::NONE, &defaults).unwrap();
        let vanilla = catalog(&root);
        assert!(!vanilla.items["ruby:rod"].is("minecraft:fishing_rod"));
        fs::write(
            root.join(MOD_ITEM_TEMPLATES),
            r#"{"ruby:rod": "minecraft:fishing_rod"}"#,
        )
        .unwrap();
        let modded = catalog(&root);
        let rod = &modded.items["ruby:rod"];
        assert_eq!(rod.template.as_deref(), Some("minecraft:fishing_rod"));
        assert!(rod.is("minecraft:fishing_rod"));
        assert!(rod.is("ruby:rod"));
        assert!(!rod.is("minecraft:stick"));
        assert!(modded.items["minecraft:fishing_rod"].is("minecraft:fishing_rod"));
        assert!(!modded.items["minecraft:stick"].is("minecraft:fishing_rod"));
        assert_eq!(modded.items["minecraft:fishing_rod"].template, None);
        fs::remove_dir_all(&root).unwrap();
    }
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
mod held_drop_tests {
    use super::*;
    #[test]
    fn one_all_and_empty_drop() {
        let mut slot = Some(ItemStack::new("minecraft:stone", 4));
        assert_eq!(take_held_drop(&mut slot, false, false).unwrap().count, 1);
        assert_eq!(slot.as_ref().unwrap().count, 3);
        assert_eq!(take_held_drop(&mut slot, true, false).unwrap().count, 3);
        assert!(slot.is_none());
        assert!(take_held_drop(&mut slot, false, false).is_none());
    }
    #[test]
    fn spectator_keeps_selected_stack_for_single_and_whole_stack_drops() {
        for all in [false, true] {
            let mut slot = Some(ItemStack::new("minecraft:stone", 4));
            assert!(take_held_drop(&mut slot, all, true).is_none());
            assert_eq!(slot.as_ref().unwrap().count, 4);
            // Leaving spectator allows dropping the same selected stack again.
            assert_eq!(
                take_held_drop(&mut slot, all, false).unwrap().count,
                if all { 4 } else { 1 }
            );
        }
    }
}

#[cfg(test)]
mod villager_food_tests {
    use super::*;

    /// A villager's food is the item's `villager_food` component, read from the registry:
    /// vanilla's four (bread 4, the rest 1) and nothing else.
    #[test]
    fn the_registry_tells_a_villagers_food() {
        let Some(items) = prepared_items() else {
            return;
        };
        let food: Vec<(&str, Option<i32>)> = [
            "minecraft:bread",
            "minecraft:carrot",
            "minecraft:potato",
            "minecraft:beetroot",
            "minecraft:apple",
        ]
        .map(|i| (i, items.get(i).and_then(|i| i.villager_food)))
        .into();
        assert_eq!(
            food,
            [
                ("minecraft:bread", Some(4)),
                ("minecraft:carrot", Some(1)),
                ("minecraft:potato", Some(1)),
                ("minecraft:beetroot", Some(1)),
                ("minecraft:apple", None),
            ]
        );
        // The registry hands its villagers the same table.
        assert_eq!(items.villager_food("minecraft:bread"), Some(4));
        assert_eq!(items.villager_food("minecraft:apple"), Some(0));
    }

    /// A catalog over a content root of its own (`name`) whose bread feeds a villager `bread`
    /// points and whose apple feeds none.
    fn bread_catalog(name: &str, bread: i32) -> Items {
        let root = std::env::temp_dir().join(format!(
            "horizon-villager-food-{name}-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("data/minecraft/loot_table")).unwrap();
        let items = format!(
            r#"{{"minecraft:bread": {{"minecraft:villager_food": {{"nutrition": {bread}}}}}, "minecraft:apple": {{}}}}"#
        );
        fs::write(root.join("items.json"), items).unwrap();
        let defaults = horizon_world::item_defaults::read(&root).unwrap();
        let catalog = Items::catalog(&root, &PackOverlay::NONE, &defaults).unwrap();
        fs::remove_dir_all(&root).unwrap();
        catalog
    }

    /// Each registry answers from its own table: catalogs built after it, or while it is read
    /// on another thread, never change its answers (the last catalog built used to replace the
    /// table every villager read).
    #[test]
    fn other_catalogs_never_change_a_registrys_villager_food() {
        let vanilla = bread_catalog("vanilla", 4);
        let starved = bread_catalog("starved", 0);
        let answers = |items: &Items| {
            [
                items.villager_food("minecraft:bread"),
                items.villager_food("minecraft:apple"),
                items.villager_food("minecraft:carrot"),
            ]
        };
        assert_eq!(answers(&vanilla), [Some(4), Some(0), None]);
        assert_eq!(answers(&starved), [Some(0), Some(0), None]);
        std::thread::scope(|s| {
            for i in 0..4 {
                s.spawn(move || bread_catalog(&format!("fixture-{i}"), 9 + i));
            }
            for _ in 0..200 {
                assert_eq!(answers(&vanilla), [Some(4), Some(0), None]);
                assert_eq!(answers(&starved), [Some(0), Some(0), None]);
            }
        });
        assert_eq!(answers(&vanilla), [Some(4), Some(0), None]);
        assert_eq!(answers(&starved), [Some(0), Some(0), None]);
    }
}

/// A stack's components are shared with its clones until one is written, and stacks compare as they did before they
/// were shared.
#[cfg(test)]
mod shared_extra_tests {
    use super::*;
    use horizon_core::nbt::Tag;

    fn enchanted(item: &str, level: u32) -> ItemStack {
        let mut stack = ItemStack::new(item, 1);
        stack
            .data_mut()
            .enchantments
            .push((Arc::from("minecraft:protection"), level));
        stack.data_mut().set_other(
            "minecraft:death_protection",
            Some(Tag::Compound(Default::default())),
        );
        stack
    }

    /// The answer of the field-by-field comparison the stacks had before their components were shared.
    fn by_fields(a: &ItemStack, b: &ItemStack) -> bool {
        a.item == b.item && a.count == b.count && a.damage == b.damage && a.data() == b.data()
    }

    #[test]
    fn a_clone_shares_its_components_until_one_of_them_is_written() {
        let stack = enchanted("minecraft:diamond_chestplate", 4);
        let mut clone = stack.clone();
        assert!(Arc::ptr_eq(
            stack.extra.as_ref().unwrap(),
            clone.extra.as_ref().unwrap()
        ));
        assert_eq!(stack, clone);
        // Wear and count are outside the components: still shared, still the same components.
        clone.damage = 12;
        clone.count = 2;
        assert!(Arc::ptr_eq(
            stack.extra.as_ref().unwrap(),
            clone.extra.as_ref().unwrap()
        ));
        assert!(stack.same_extra(&clone));
        assert!(stack.matches_ignoring_damage(&{
            let mut worn = stack.clone();
            worn.damage = 9;
            worn
        }));
        // A write to the clone copies: the stack keeps what it had.
        clone.data_mut().enchantments[0].1 = 3;
        assert!(!Arc::ptr_eq(
            stack.extra.as_ref().unwrap(),
            clone.extra.as_ref().unwrap()
        ));
        assert_eq!(stack.data().unwrap().enchantments[0].1, 4);
        assert_eq!(clone.data().unwrap().enchantments[0].1, 3);
        assert_ne!(stack, clone);
    }

    #[test]
    fn stacks_compare_as_field_by_field() {
        let base = enchanted("minecraft:diamond_chestplate", 4);
        let mut worn = base.clone();
        worn.damage = 30;
        let mut bigger = base.clone();
        bigger.count = 2;
        let mut rewritten = base.clone();
        rewritten.data_mut().enchantments[0].1 = 5;
        // Equal components that are not the same allocation.
        let twin = enchanted("minecraft:diamond_chestplate", 4);
        let plain = ItemStack::new("minecraft:diamond_chestplate", 1);
        let other_item = enchanted("minecraft:iron_chestplate", 4);
        let stacks = [
            &base,
            &worn,
            &bigger,
            &rewritten,
            &twin,
            &plain,
            &other_item,
        ];
        for a in stacks {
            for b in stacks {
                assert_eq!(a == b, by_fields(a, b));
                assert_eq!(
                    a.matches_ignoring_damage(b),
                    a.count == b.count && a.item == b.item && a.data() == b.data()
                );
            }
        }
        assert!(!Arc::ptr_eq(
            base.extra.as_ref().unwrap(),
            twin.extra.as_ref().unwrap()
        ));
        assert_eq!(base, twin);
    }
}

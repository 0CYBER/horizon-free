//! Data-driven enchantments (`data/minecraft/enchantment/*.json`): the
//! registry, ordered enchantment tags, `EnchantmentHelper` selection and cost
//! rules used by the enchanting table, display names, and evaluation of the
//! value/attribute effect components (`LevelBasedValue`, `EnchantmentValueEffect`
//! and the loot-condition subset that enchantment requirements use).
mod effects;
mod holder_sets;
mod loader;
mod selection;

use crate::items::{ItemStack, Items};
pub use effects::chance_uses_place;
pub use holder_sets::HolderSetBinding;
use horizon_client_core::text::Text;
use horizon_core::random::LegacyRandom;
pub use horizon_world::loot::apply_value_effect;
use serde_json::Value;
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

impl Items {
    /// Vanilla's enchantment-provider tag gives 1.0; non-members give 0.0.
    /// Parts may override this answer; tag membership is not a separate particle-provider test.
    pub fn default_enchant_power(&self, block: &str) -> f32 {
        if self.block_in_tag("minecraft:enchantment_power_provider", block) {
            1.0
        } else {
            0.0
        }
    }
}

/// Load-owned custom damage effect slots. Installed before resources load.
static DAMAGE_EFFECT_IDS: std::sync::OnceLock<Vec<String>> = std::sync::OnceLock::new();

/// Publish registered identifiers before enchantment content is read.
pub fn register_damage_effects(ids: Vec<String>) {
    assert!(
        DAMAGE_EFFECT_IDS.set(ids).is_ok(),
        "damage effects already registered"
    );
}

/// A value node compiled at content load. Slots never enter content JSON or network data.
#[derive(Clone)]
enum DamageValueEffect {
    Builtin(Value),
    AllOf(Vec<Self>),
    Custom {
        slot: usize,
        config: horizon_core::nbt::Tag,
    },
}
impl DamageValueEffect {
    fn resolve(effect: &Value, ids: &[String]) -> Result<Self, String> {
        match effect["type"].as_str().unwrap_or("") {
            "minecraft:all_of" => effect["effects"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|effect| Self::resolve(effect, ids))
                .collect::<Result<Vec<_>, _>>()
                .map(Self::AllOf),
            kind if kind.is_empty() || !kind.contains(':') || kind.starts_with("minecraft:") => {
                Ok(Self::Builtin(effect.clone()))
            }
            kind => ids
                .iter()
                .position(|id| id == kind)
                .ok_or_else(|| format!("unknown enchantment damage value effect {kind}"))
                .and_then(|slot| {
                    horizon_core::json_nbt::json_to_tag(effect)
                        .map(|config| Self::Custom { slot, config })
                        .map_err(|error| error.to_string())
                }),
        }
    }
    fn is_custom(&self) -> bool {
        match self {
            Self::Custom { .. } => true,
            Self::AllOf(nodes) => nodes.iter().any(Self::is_custom),
            Self::Builtin(_) => false,
        }
    }
    fn apply(
        &self,
        level: u32,
        random: &mut LegacyRandom,
        value: f32,
        custom: &mut impl FnMut(usize, &horizon_core::nbt::Tag, u32, f32) -> f32,
    ) -> f32 {
        match self {
            Self::Builtin(effect) => apply_value_effect(effect, level as i32, random, value),
            Self::AllOf(nodes) => nodes.iter().fold(value, |value, node| {
                node.apply(level, random, value, custom)
            }),
            Self::Custom { slot, config } => {
                let result = custom(*slot, config, level, value);
                // Bound mod output before a subsequent per-unit built-in effect.
                if result.is_nan() {
                    value
                } else {
                    result.clamp(0.0, 1024.0)
                }
            }
        }
    }
}

fn resolve_damage_effects(
    effects: &Value,
    ids: &[String],
) -> Result<Option<Vec<DamageValueEffect>>, String> {
    let nodes = effects["minecraft:damage"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|entry| DamageValueEffect::resolve(&entry["effect"], ids))
        .collect::<Result<Vec<_>, _>>()?;
    Ok(nodes
        .iter()
        .any(DamageValueEffect::is_custom)
        .then_some(nodes))
}

/// Levels as numbers in enchantment names ("Sharpness 5"): Horizon's PvP & HUD option, off by
/// default (vanilla's numerals).
static NUMERIC_LEVELS: AtomicBool = AtomicBool::new(false);
pub fn set_numeric_levels(on: bool) {
    NUMERIC_LEVELS.store(on, Ordering::Relaxed);
}

/// `Enchantment.Cost`: base + per_level_above_first * (level - 1).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cost {
    pub base: i32,
    pub per_level: i32,
}
impl Cost {
    fn parse(v: &Value) -> Self {
        Self {
            base: v["base"].as_i64().unwrap_or(1) as i32,
            per_level: v["per_level_above_first"].as_i64().unwrap_or(0) as i32,
        }
    }
    pub fn calculate(self, level: u32) -> i32 {
        self.base + self.per_level * (level as i32 - 1)
    }
}
#[derive(Clone, Debug)]
pub struct Enchantment {
    pub id: Arc<str>,
    /// The name the pinned English map gave at load: the fallback for a
    /// language that has no entry for the key below.
    pub description: String,
    /// `description`'s translation key (`enchantment.minecraft.<name>`).
    pub description_key: String,
    /// The parsed `description` component (`Enchantment.description`) as the definition wrote it.
    pub description_text: Text,
    pub max_level: u32,
    /// `EnchantmentDefinition.min_level` (1 when the file leaves it out).
    pub min_level: u32,
    pub weight: u32,
    pub anvil_cost: u32,
    pub min_cost: Cost,
    pub max_cost: Cost,
    /// `supported_items` / `primary_items`: item ids or `#tags`.
    pub supported: Vec<String>,
    pub primary: Option<Vec<String>>,
    pub exclusive: HashSet<Arc<str>>,
    pub slots: Vec<String>,
    pub effects: Value,
    /// Mod-owned post-attack payloads, converted once when the definition loads.
    pub native_post_attack: HashMap<usize, Arc<horizon_core::nbt::Tag>>,
}
/// Item components the enchanting, anvil and smithing rules read.
#[derive(Clone, Debug, Default)]
pub struct ItemProps {
    /// `minecraft:enchantable.value`.
    pub enchantable: u32,
    /// `minecraft:repairable.items` (ids or a `#tag`).
    pub repairable: Vec<String>,
    /// The prototype override; absence differs from an explicit false.
    pub glint: Option<bool>,
    pub rarity: String,
    /// `minecraft:provides_trim_material`.
    pub trim_material: Option<String>,
    /// `minecraft:brewing_fuel` present.
    pub brewing_fuel: bool,
}
/// An enchantment provider (`EnchantmentProvider`,
/// `data/<namespace>/enchantment_provider/**`), its holder set resolved to
/// enchantment ids in HolderSet order at load.
#[derive(Clone, Debug)]
pub enum EnchantmentProvider {
    /// `minecraft:single`: one enchantment at a sampled level.
    Single {
        enchantment: Arc<str>,
        level: horizon_world::worldgen::value_provider::IntProvider,
    },
    /// `minecraft:by_cost`: `selectEnchantment` at a sampled cost.
    ByCost {
        pool: Vec<Arc<str>>,
        cost: horizon_world::worldgen::value_provider::IntProvider,
    },
    /// `minecraft:by_cost_with_difficulty`: `selectEnchantment` at a cost
    /// from `min_cost` spanning `max_cost_span` by the difficulty multiplier.
    ByCostWithDifficulty {
        pool: Vec<Arc<str>>,
        min_cost: i32,
        max_cost_span: i32,
    },
}

/// `RegistryDataLoader.WORLD_REGISTRIES`: the entries selected at world open.
/// Keep their named holder sets so a reload can bind exclusive sets and
/// provider pools to new tags without reading replacement definitions.
#[derive(Default)]
struct Definitions {
    entries: BTreeMap<String, Value>,
    providers: HashMap<String, Value>,
}

#[derive(Clone)]
pub struct Enchantments {
    definitions: Arc<Definitions>,
    pub list: Vec<Enchantment>,
    index: HashMap<Arc<str>, usize>,
    custom_damage: HashMap<Arc<str>, Vec<DamageValueEffect>>,
    /// Enchantment tags in vanilla `HolderSet` order (nested tags expanded in place).
    pub tags: HashMap<String, Vec<Arc<str>>>,
    pub entity_tags: HashMap<String, HashSet<String>>,
    pub damage_tags: HashMap<String, HashSet<String>>,
    pub props: HashMap<Arc<str>, ItemProps>,
    lang: HashMap<String, String>,
    /// The mods' `supportsEnchantment` and `isPrimaryItemFor` answers resolved for this snapshot.
    pub(crate) support_answers: crate::primary_items::EnchantmentAnswerTable,
    pub(crate) primary_answers: crate::primary_items::PrimaryAnswerTable,
    /// `EnchantmentProvider`s by id: vanilla's code registrations, replaced
    /// file by file by the loaded `enchantment_provider` data.
    pub providers: HashMap<String, EnchantmentProvider>,
}
impl Default for Enchantments {
    fn default() -> Self {
        Self {
            definitions: Default::default(),
            list: Vec::new(),
            index: HashMap::new(),
            custom_damage: HashMap::new(),
            tags: HashMap::new(),
            entity_tags: HashMap::new(),
            damage_tags: HashMap::new(),
            props: HashMap::new(),
            lang: HashMap::new(),
            support_answers: Default::default(),
            primary_answers: Default::default(),
            providers: loader::vanilla_providers(),
        }
    }
}

/// Roman numerals as in `enchantment.level.N` (falls back to the number).
pub fn level_name(level: u32) -> String {
    const NAMES: [&str; 10] = ["I", "II", "III", "IV", "V", "VI", "VII", "VIII", "IX", "X"];
    NAMES
        .get(level.wrapping_sub(1) as usize)
        .map_or_else(|| level.to_string(), |s| (*s).to_owned())
}

/// What enchantment requirement predicates can see.
#[derive(Clone, Copy, Default)]
pub struct EffectContext<'a> {
    pub items: Option<&'a Items>,
    /// The tool for `match_tool`, which also needs `items`: the enchanted
    /// item, or the ammo for `ammo_use` and `projectile_piercing`.
    pub tool: Option<&'a ItemStack>,
    /// Damage type id (e.g. `minecraft:fall`).
    pub damage_type: Option<&'a str>,
    pub is_direct: bool,
    /// Entity type ids: the victim/user ("this"), attacker and direct attacker.
    pub this: Option<&'a str>,
    pub attacker: Option<&'a str>,
    pub direct_attacker: Option<&'a str>,
    /// The victim/user's fall distance and whether it flies (elytra or
    /// abilities), for `movement` and `flags` predicates on `this`.
    pub this_motion: Option<(f64, bool)>,
    /// The attacker's fall distance and whether it flies (elytra or
    /// abilities), for `movement` and `flags` predicates on `attacker`.
    pub attacker_motion: Option<(f64, bool)>,
    /// The direct attacker's fall distance and whether it flies (elytra or
    /// abilities), for `movement` and `flags` predicates.
    pub direct_motion: Option<(f64, bool)>,
    /// `LootContextParams.ORIGIN`: the entity's position, which
    /// `Enchantment.entityContext` and `Enchantment.damageContext` set to
    /// `entity.position()` (and `blockHitContext` to the hit block's centre).
    pub origin: Option<[f64; 3]>,
    /// The facts captured at [`Self::origin`] for a `location_check`
    /// (dimension, biome, block, light, fluid, sky, structures), when the
    /// caller could read them from its level. Without one, a `condition`'s
    /// `location_check` tests the position alone, and a field it cannot
    /// answer fails, as a loot roll without a captured place does.
    pub place: Option<&'a horizon_world::loot::LootPlace>,
    /// `LootContextParams.ENCHANTMENT_LEVEL`: the level of the enchantment
    /// whose effect is being evaluated, as the value-effect loops set it
    /// per effect. 0 outside one, where the level a caller passes to
    /// [`Enchantments::condition`] stands.
    pub enchantment_level: u32,
}

/// `LevelBasedValue.calculate`.
pub fn level_value(v: &Value, level: u32) -> f32 {
    horizon_world::loot::level_value(v, level as i32)
}

#[cfg(any(test, feature = "test-support"))]
pub mod tests;

#[cfg(test)]
mod ignite_tests;

#[cfg(test)]
#[path = "enchant_lang_tests.rs"]
mod lang_tests;

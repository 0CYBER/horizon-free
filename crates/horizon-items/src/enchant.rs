//! Data-driven enchantments (`data/minecraft/enchantment/*.json`): the
//! registry, ordered enchantment tags, `EnchantmentHelper` selection and cost
//! rules used by the enchanting table, display names, and evaluation of the
//! value/attribute effect components (`LevelBasedValue`, `EnchantmentValueEffect`
//! and the loot-condition subset that enchantment requirements use).
mod holder_sets;
use crate::item_data::Levels;
use crate::items::{ItemStack, Items};
pub use holder_sets::HolderSetBinding;
use horizon_client_core::{lang, text::Text};
use horizon_core::nbt::Tag;
use horizon_core::random::{InvalidBound, LegacyRandom, RandomSource};
use horizon_world::enchantment_ids;
pub use horizon_world::loot::apply_value_effect;
use horizon_world::tag_layers::TagLayers;
use serde_json::Value;
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    path::Path,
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

/// The providers vanilla registers in code (`VanillaEnchantmentProviders`),
/// before any data pack file replaces one. Their pool is the
/// `#on_mob_spawn_equipment` tag's timeless members, which the loaded tags
/// replace wholesale when the registry loads; an empty snapshot (tests)
/// keeps the rest.
fn vanilla_providers() -> HashMap<String, EnchantmentProvider> {
    use horizon_world::worldgen::value_provider::IntProvider;
    let single = |enchantment: &str, level: i32| EnchantmentProvider::Single {
        enchantment: Arc::from(enchantment),
        level: IntProvider::Constant(level),
    };
    HashMap::from([
        (
            "minecraft:pillager_spawn_crossbow".to_owned(),
            single("minecraft:piercing", 1),
        ),
        (
            "minecraft:raid/pillager_post_wave_3".to_owned(),
            single("minecraft:quick_charge", 1),
        ),
        (
            "minecraft:raid/pillager_post_wave_5".to_owned(),
            single("minecraft:quick_charge", 2),
        ),
        (
            "minecraft:raid/vindicator".to_owned(),
            single("minecraft:sharpness", 1),
        ),
        (
            "minecraft:raid/vindicator_post_wave_5".to_owned(),
            single("minecraft:sharpness", 2),
        ),
        (
            "minecraft:enderman_loot_drop".to_owned(),
            single("minecraft:silk_touch", 1),
        ),
    ])
}
/// `RegistryDataLoader.WORLD_REGISTRIES`: the entries selected at world open.
/// Keep their named holder sets so a reload can bind exclusive sets and
/// provider pools to new tags without reading replacement definitions.
#[derive(Default)]
struct Definitions {
    entries: BTreeMap<String, Value>,
    providers: HashMap<String, Value>,
}

impl Definitions {
    fn load(
        root: &Path,
        overlay: &horizon_world::loot::PackOverlay,
        custom_damage: &mut HashMap<Arc<str>, Vec<DamageValueEffect>>,
    ) -> Self {
        let mut entries: BTreeMap<_, _> = crate::items::data_files(root, "enchantment", overlay)
            .into_iter()
            .collect();
        // An entry rejected during registration must not become a valid
        // tag member or a loot option just because its file was present.
        entries.retain(|id, v| {
            match resolve_damage_effects(
                &enchantment_ids::effects(&v["effects"]),
                DAMAGE_EFFECT_IDS.get().map_or(&[], Vec::as_slice),
            ) {
                Ok(Some(nodes)) => {
                    custom_damage.insert(Arc::from(id.as_str()), nodes);
                }
                Ok(None) => {}
                Err(error) => {
                    eprintln!("enchantment {id}: {error}");
                    return false;
                }
            }
            true
        });
        Self {
            entries,
            providers: crate::items::data_files(root, "enchantment_provider", overlay),
        }
    }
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
            providers: vanilla_providers(),
        }
    }
}

fn string_list(v: &Value) -> Vec<String> {
    match v {
        Value::String(s) => vec![s.clone()],
        Value::Array(a) => a
            .iter()
            .filter_map(|e| e.as_str().map(str::to_owned))
            .collect(),
        _ => vec![],
    }
}
/// `minecraft`'s tags of `registry` under `data` (`data/minecraft`).
fn read_tag_dir(
    data: &Path,
    registry: &str,
    overlay: &horizon_world::loot::PackOverlay,
) -> HashMap<String, TagLayers> {
    read_tag_dir_in(data, "minecraft", registry, overlay)
}
/// The resource root's `data/` namespaces other than `minecraft`, in name
/// order: content mods' files land there (`horizon_client::mod_content`'s
/// overlay), as a data pack's namespaces do in `RegistryDataLoader`.
fn other_namespaces(root: &Path) -> Vec<String> {
    let mut out = horizon_world::json_folder::namespaces(&root.join("data"));
    out.retain(|ns| ns != "minecraft");
    out
}
/// The tag files of `data/<namespace>/tags/<registry>/` (`data` is
/// `data/<namespace>`), less those a pack's filter hides.
fn read_tag_dir_in(
    data: &Path,
    namespace: &str,
    registry: &str,
    overlay: &horizon_world::loot::PackOverlay,
) -> HashMap<String, TagLayers> {
    let Ok(folder) = horizon_world::json_folder::read(&data.join("tags").join(registry)) else {
        return HashMap::new();
    };
    folder
        .files
        .iter()
        .filter(|file| !overlay.hides(namespace, &format!("tags/{registry}/{}.json", file.name)))
        .filter_map(|file| {
            let v = serde_json::from_slice::<Value>(file.bytes().ok()?).ok()?;
            Some((
                format!("{namespace}:{}", file.name),
                TagLayers::from_file(&v),
            ))
        })
        .collect()
}
/// Roman numerals as in `enchantment.level.N` (falls back to the number).
pub fn level_name(level: u32) -> String {
    const NAMES: [&str; 10] = ["I", "II", "III", "IV", "V", "VI", "VII", "VIII", "IX", "X"];
    NAMES
        .get(level.wrapping_sub(1) as usize)
        .map_or_else(|| level.to_string(), |s| (*s).to_owned())
}

/// A holder set (`#tag`, one id, or a list of both) resolved against the
/// loaded enchantment tags, in HolderSet order.
fn provider_pool(v: &Value, tags: &HashMap<String, Vec<Arc<str>>>) -> Vec<Arc<str>> {
    let one = |entry: &str, out: &mut Vec<Arc<str>>| {
        if let Some(tag) = entry.strip_prefix('#') {
            if let Some(members) = tags.get(tag) {
                out.extend(members.iter().cloned());
            }
        } else {
            out.push(Arc::from(entry));
        }
    };
    let mut out = Vec::new();
    match v {
        Value::String(id) => one(id, &mut out),
        Value::Array(list) => {
            for entry in list.iter().filter_map(Value::as_str) {
                one(entry, &mut out);
            }
        }
        _ => {}
    }
    out
}
/// One `enchantment_provider` file (`EnchantmentProviderTypes`' codecs);
/// `None` for a file no vanilla type reads, which keeps the registration
/// already there.
fn parse_provider(v: &Value, tags: &HashMap<String, Vec<Arc<str>>>) -> Option<EnchantmentProvider> {
    use horizon_world::worldgen::value_provider::IntProvider;
    let int_provider =
        |field: &str| -> Option<IntProvider> { IntProvider::from_json(&v[field].to_string()).ok() };
    match v["type"].as_str().unwrap_or("") {
        "minecraft:single" => Some(EnchantmentProvider::Single {
            enchantment: Arc::from(v["enchantment"].as_str()?),
            level: int_provider("level")?,
        }),
        "minecraft:by_cost" => Some(EnchantmentProvider::ByCost {
            pool: provider_pool(&v["enchantments"], tags),
            cost: int_provider("cost")?,
        }),
        "minecraft:by_cost_with_difficulty" => Some(EnchantmentProvider::ByCostWithDifficulty {
            pool: provider_pool(&v["enchantments"], tags),
            min_cost: v["min_cost"].as_i64()? as i32,
            max_cost_span: v["max_cost_span"].as_i64()? as i32,
        }),
        _ => None,
    }
}

fn description_component(id: &str, description: &Value) -> Text {
    if description.is_null() {
        Text::literal(id.trim_start_matches("minecraft:").replace('_', " "))
    } else {
        horizon_client_core::scoreboard::comp_text(description)
    }
}

/// One registry entry from its definition (`Enchantment.DIRECT_CODEC`).
fn parse_entry(
    id: &str,
    v: &Value,
    tags: &HashMap<String, Vec<Arc<str>>>,
    lang: &HashMap<String, String>,
) -> crate::Result<Enchantment> {
    if let Some(field) = ["supported_items", "primary_items", "exclusive_set"]
        .into_iter()
        .find(|field| v[*field].is_object())
    {
        return Err(format!(
            "enchantment {id} {field}: holder-set object has no owning registry binding"
        )
        .into());
    }
    let effects = enchantment_ids::effects(&v["effects"]);
    let native_post_attack = effects["minecraft:post_attack"]
        .as_array()
        .into_iter()
        .flatten()
        .enumerate()
        .filter(|(_, e)| {
            e["effect"]["type"].as_str().is_some_and(|k| {
                k.contains(':') && !k.starts_with("minecraft:") && !k.starts_with(':')
            })
        })
        .map(|(i, e)| {
            horizon_core::json_nbt::json_to_tag(&e["effect"]).map(|tag| (i, Arc::new(tag)))
        })
        .collect::<Result<HashMap<_, _>, _>>()
        .map_err(|error| format!("{id}: {error}"))?;
    let exclusive = match &v["exclusive_set"] {
        Value::String(s) if s.starts_with('#') => tags.get(&s[1..]).cloned().unwrap_or_default(),
        other => string_list(other)
            .into_iter()
            .map(|s| Arc::from(s.as_str()))
            .collect(),
    };
    let key = v["description"]["translate"].as_str().unwrap_or("");
    let description_text = description_component(id, &v["description"]);
    let description = lang.get(key).cloned().unwrap_or_else(|| {
        // A data pack's entry may name itself with a literal component
        // rather than a translation key.
        if key.is_empty() && !v["description"].is_null() {
            description_text.plain()
        } else {
            id.trim_start_matches("minecraft:").replace('_', " ")
        }
    });
    Ok(Enchantment {
        native_post_attack,
        id: Arc::from(id),
        description,
        description_key: key.to_owned(),
        description_text,
        max_level: v["max_level"].as_u64().unwrap_or(1) as u32,
        min_level: v["min_level"].as_u64().unwrap_or(1) as u32,
        weight: v["weight"].as_u64().unwrap_or(1) as u32,
        anvil_cost: v["anvil_cost"].as_u64().unwrap_or(0) as u32,
        min_cost: Cost::parse(&v["min_cost"]),
        max_cost: Cost::parse(&v["max_cost"]),
        supported: crate::primary_items::holder_spec_list(&v["supported_items"]),
        primary: v
            .get("primary_items")
            .map(crate::primary_items::holder_spec_list),
        exclusive: exclusive.into_iter().collect(),
        slots: string_list(&v["slots"]),
        effects,
    })
}

impl Enchantments {
    /// Use the same frozen registry and resolved tags as player damage.
    pub fn bind_damage_catalog(&mut self, catalog: &horizon_world::damage_source::Catalog) {
        self.damage_tags = catalog
            .tags()
            .map(|tag| {
                (
                    tag.to_owned(),
                    catalog.tag_members(tag).map(str::to_owned).collect(),
                )
            })
            .collect();
    }
    /// Refuse the load if a mod effect payload cannot be represented as NBT.
    /// Errors identify the enchantment; arbitrary JSON payloads had no prior refusal message.
    pub fn load(
        root: &Path,
        defaults: &horizon_world::item_defaults::ItemDefaults,
    ) -> crate::Result<Self> {
        Self::load_with(root, &horizon_world::loot::PackOverlay::NONE, defaults)
    }
    /// `RegistryDataLoader.load`: load from a resource root; `overlay` (world-pack content
    /// files) overrides definitions and joins enchantment tags in pack order, a
    /// `replace` file dropping the lower sources' (`TagLoader.load`).
    pub fn load_with(
        root: &Path,
        overlay: &horizon_world::loot::PackOverlay,
        defaults: &horizon_world::item_defaults::ItemDefaults,
    ) -> crate::Result<Self> {
        Self::load_with_kept(root, overlay, defaults, None)
    }

    pub(crate) fn load_with_kept(
        root: &Path,
        overlay: &horizon_world::loot::PackOverlay,
        defaults: &horizon_world::item_defaults::ItemDefaults,
        kept: Option<&Self>,
    ) -> crate::Result<Self> {
        let data = root.join("data/minecraft");
        let namespaces = other_namespaces(root);
        let (definitions, custom_damage) = if let Some(open) = kept {
            (open.definitions.clone(), open.custom_damage.clone())
        } else {
            let mut custom_damage = HashMap::new();
            let definitions = Definitions::load(root, overlay, &mut custom_damage);
            (Arc::new(definitions), custom_damage)
        };
        let entries = &definitions.entries;
        let tags = crate::items::load_tag_lists_matching(root, "enchantment", overlay, |id| {
            entries.contains_key(id)
        });
        let binding = entries
            .values()
            .any(HolderSetBinding::needed)
            .then(|| {
                HolderSetBinding::with_tags(
                    root,
                    overlay,
                    defaults,
                    entries.keys().cloned().collect(),
                    tags.clone(),
                )
            })
            .transpose()?;
        let tags: HashMap<String, Vec<Arc<str>>> = tags
            .into_iter()
            .map(|(id, members)| (id, members.into_iter().map(Arc::from).collect()))
            .collect();
        let unordered = |raw| {
            TagLayers::resolve_all(raw, |_| true)
                .into_iter()
                .map(|(id, members)| (id, members.into_iter().collect()))
                .collect::<HashMap<String, HashSet<String>>>()
        };
        // The game's own files less what a pack's filter hides, with the packs' layers over them.
        let entity_tags = crate::items::load_tags(root, "entity_type", overlay)?;
        let damage_tags = match horizon_world::damage_source::Catalog::load(root, overlay) {
            Ok(catalog) => catalog
                .tags()
                .map(|tag| {
                    (
                        tag.to_owned(),
                        catalog.tag_members(tag).map(str::to_owned).collect(),
                    )
                })
                .collect(),
            // Small tools/fixtures may not carry the prepared catalog.
            Err(_) => unordered(read_tag_dir(&data, "damage_type", overlay)),
        };
        let read_lang = |path: &Path| {
            let mut map = HashMap::new();
            if let Ok(b) = horizon_core::prepared_files::read(path) {
                horizon_client_core::lang::read_lang_file(&b, &mut map);
            }
            map
        };
        let mut lang: HashMap<String, String> =
            read_lang(&root.join("assets/minecraft/lang/en_us.json"))
                .into_iter()
                .filter(|(k, _)| {
                    k.starts_with("enchantment.")
                        || k.starts_with("attribute.")
                        || k.starts_with("item.modifiers.")
                        || k.starts_with("effect.")
                        || k.starts_with("item.minecraft.potion")
                        || k.starts_with("item.minecraft.splash_potion")
                        || k.starts_with("item.minecraft.lingering_potion")
                        || k.starts_with("item.minecraft.tipped_arrow")
                        || k.starts_with("item.minecraft.firework_rocket.")
                        || k.starts_with("item.minecraft.firework_star.")
                        || k.starts_with("trim_")
                        || k.starts_with("potion.")
                        || k.starts_with("container.")
                        || k.starts_with("merchant.")
                        || k.starts_with("entity.minecraft.")
                        || k.starts_with("gui.recipebook.")
                        || k.starts_with("gui.togglable_slot")
                        || k.starts_with("block.minecraft.banner.")
                        || k.starts_with("recipe.toast.")
                })
                .collect();
        for ns in &namespaces {
            for (k, v) in read_lang(&root.join("assets").join(ns).join("lang/en_us.json")) {
                if k.starts_with("enchantment.") {
                    lang.entry(k).or_insert(v);
                }
            }
        }
        let mut list = Vec::with_capacity(entries.len());
        for (id, value) in entries {
            // Keep the original holder-set expressions for the next tag reload.
            let mut v = std::borrow::Cow::Borrowed(value);
            if let Some(binding) = &binding
                && HolderSetBinding::needed(value)
            {
                binding.bind(id, v.to_mut())?;
            }
            list.push(parse_entry(id, &v, &tags, &lang)?);
        }
        let index = list
            .iter()
            .enumerate()
            .map(|(i, e)| (e.id.clone(), i))
            .collect();
        let mut props = HashMap::new();
        for (id, c) in defaults.entries() {
            props.insert(
                Arc::from(id.as_str()),
                ItemProps {
                    enchantable: c["minecraft:enchantable"]["value"].as_u64().unwrap_or(0) as u32,
                    repairable: string_list(&c["minecraft:repairable"]["items"]),
                    glint: c["minecraft:enchantment_glint_override"].as_bool(),
                    rarity: c["minecraft:rarity"]
                        .as_str()
                        .unwrap_or("common")
                        .to_owned(),
                    trim_material: c["minecraft:provides_trim_material"]
                        .as_str()
                        .map(str::to_owned),
                    brewing_fuel: c.get("minecraft:brewing_fuel").is_some(),
                },
            );
        }
        // `enchantment_provider` files over vanilla's code registrations,
        // their holder sets resolved against the tags loaded above.
        let mut providers = vanilla_providers();
        for (id, v) in &definitions.providers {
            if let Some(provider) = parse_provider(v, &tags) {
                providers.insert(id.clone(), provider);
            }
        }
        Ok(Self {
            definitions,
            list,
            index,
            custom_damage,
            tags,
            entity_tags,
            damage_tags,
            props,
            lang,
            support_answers: Default::default(),
            primary_answers: Default::default(),
            providers,
        })
    }
    /// The world's original entries, before resolving any holder sets.
    /// Loot binds these same definitions to the current tag snapshot.
    pub fn definitions(&self) -> &BTreeMap<String, Value> {
        &self.definitions.entries
    }

    pub fn get(&self, id: &str) -> Option<&Enchantment> {
        self.index.get(id).map(|&i| &self.list[i])
    }
    /// Apply the definitions sent by registry sync, including data pack
    /// overrides of known ids. Entries sent by name alone are omitted by
    /// the caller and keep their local definitions. With no data, return
    /// `None` so the client can keep using the local table.
    pub fn with_entries<'a>(
        &self,
        entries: impl IntoIterator<Item = (&'a str, &'a Value)>,
    ) -> crate::Result<Option<Self>> {
        self.with_entries_and_tags(entries, None)
    }
    /// Apply synced definitions against the server's enchantment tags from the
    /// same snapshot (`None` keeps this table's tags). Overrides of known ids
    /// that cannot be parsed keep their local definitions instead of aborting
    /// the registry sync; unknown invalid ids still return an error.
    pub fn with_entries_and_tags<'a>(
        &self,
        entries: impl IntoIterator<Item = (&'a str, &'a Value)>,
        tags: Option<HashMap<String, Vec<Arc<str>>>>,
    ) -> crate::Result<Option<Self>> {
        let mut table = tags
            .filter(|server_tags| server_tags != &self.tags)
            .map(|server_tags| {
                let mut t = self.clone();
                t.tags = server_tags;
                t
            });
        for (id, v) in entries {
            let known = self.index.contains_key(id);
            let active_tags = table.as_ref().map_or(&self.tags, |t| &t.tags);
            let e = match parse_entry(id, v, active_tags, &self.lang) {
                Ok(e) => e,
                Err(error) if known => {
                    eprintln!("synced enchantment {id}: {error}; keeping local definition");
                    continue;
                }
                Err(error) => return Err(error),
            };
            let nodes = match resolve_damage_effects(
                &e.effects,
                DAMAGE_EFFECT_IDS.get().map_or(&[], Vec::as_slice),
            ) {
                Ok(nodes) => nodes,
                Err(error) => {
                    eprintln!("synced enchantment {id}: {error}; retaining display definition");
                    None
                }
            };
            let t = table.get_or_insert_with(|| self.clone());
            if let Some(nodes) = nodes {
                t.custom_damage.insert(e.id.clone(), nodes);
            } else {
                t.custom_damage.remove(id);
            }
            if let Some(&index) = t.index.get(id) {
                t.list[index] = e;
            } else {
                t.index.insert(e.id.clone(), t.list.len());
                t.list.push(e);
            }
        }
        Ok(table)
    }
    /// The longest `minecraft:ignite` the attacker's `minecraft:post_attack`
    /// effects (Fire Aspect) set on the victim, in seconds: the effects whose
    /// requirements hold for `ctx` (0 when none).
    pub fn ignite_seconds(
        &self,
        enchants: &[(Arc<str>, u32)],
        ctx: &EffectContext<'_>,
        random: &mut LegacyRandom,
    ) -> f32 {
        let mut seconds = 0.0f32;
        for (id, level) in enchants {
            let Some(def) = self.get(id) else { continue };
            for effect in def.effects["minecraft:post_attack"]
                .as_array()
                .into_iter()
                .flatten()
            {
                let e = &effect["effect"];
                let is_ignite = matches!(e["type"].as_str(), Some("minecraft:ignite" | "ignite"));
                let mut scoped = *ctx;
                scoped.enchantment_level = *level;
                if !is_ignite
                    || effect["enchanted"] != "attacker"
                    || effect["affected"] != "victim"
                    || !effect
                        .get("requirements")
                        .is_none_or(|r| self.condition(r, *level, &scoped, random))
                {
                    continue;
                }
                seconds = seconds.max(level_value(&e["duration"], *level));
            }
        }
        seconds
    }
    pub fn tag(&self, name: &str) -> &[Arc<str>] {
        self.tag_members(name).unwrap_or(&[])
    }
    pub fn tag_members(&self, name: &str) -> Option<&[Arc<str>]> {
        self.tags
            .get(name.trim_start_matches('#'))
            .map(Vec::as_slice)
    }
    pub fn in_tag(&self, name: &str, id: &str) -> bool {
        self.tag(name).iter().any(|e| &**e == id)
    }
    /// `EnchantmentHelper.hasTag`: whether any enchantment on the stack is
    /// in the (data-driven) tag.
    pub fn has_tag(&self, stack: &ItemStack, name: &str) -> bool {
        stack
            .all_enchantments()
            .iter()
            .any(|(e, _)| self.in_tag(name, e))
    }
    pub fn is_curse(&self, id: &str) -> bool {
        self.in_tag("minecraft:curse", id)
    }
    pub fn translate(&self, key: &str) -> Option<&str> {
        self.lang.get(key).map(String::as_str)
    }
    pub fn props(&self, item: &str) -> Option<&ItemProps> {
        self.props.get(item)
    }
    pub fn enchantable(&self, item: &str) -> u32 {
        self.props(item).map_or(0, |p| p.enchantable)
    }
    /// `ItemStack.get(DataComponents.ENCHANTABLE)`: the stack's component,
    /// else the item's default; a removed component leaves none.
    pub fn enchantable_of(&self, stack: &ItemStack) -> u32 {
        let data = stack.data();
        if data.is_some_and(|d| d.other("!minecraft:enchantable").is_some()) {
            return 0;
        }
        if let Some(tag) = data.and_then(|d| d.other("minecraft:enchantable")) {
            return match tag.get("value") {
                Some(Tag::Byte(v)) => u32::try_from(i32::from(*v)),
                Some(Tag::Short(v)) => u32::try_from(i32::from(*v)),
                Some(Tag::Int(v)) => u32::try_from(*v),
                _ => Ok(0),
            }
            .unwrap_or(0);
        }
        self.enchantable(&stack.item)
    }
    /// Whether `item` matches an id / `#tag` list.
    pub fn item_in(items: &Items, specs: &[String], item: &str) -> bool {
        specs.iter().any(|spec| {
            crate::properties::item_matches(spec, item, |tag| items.item_in_tag(tag, item))
        })
    }
    /// `Enchantment.areCompatible`.
    pub fn compatible(&self, a: &str, b: &str) -> bool {
        if a == b {
            return false;
        }
        let excl = |x: &str, y: &str| self.get(x).is_some_and(|e| e.exclusive.contains(y));
        !excl(a, b) && !excl(b, a)
    }
    /// `Enchantment.getFullname` as plain text and whether it is a curse (red).
    pub fn full_name(&self, id: &str, level: u32) -> (String, bool) {
        let language = horizon_client_core::lang::current();
        self.full_name_in(language.as_deref(), id, level)
    }
    /// `Enchantment.getFullname` against `language`; `None` (no language loaded: a
    /// dedicated server, the probes) keeps the English names loaded above.
    pub fn full_name_in(
        &self,
        language: Option<&horizon_client_core::lang::Language>,
        id: &str,
        level: u32,
    ) -> (String, bool) {
        let numeric = NUMERIC_LEVELS.load(Ordering::Relaxed);
        self.full_name_with(language, id, level, numeric)
    }
    /// [`Enchantments::full_name_in`] with the level as a number when `numeric`.
    fn full_name_with(
        &self,
        language: Option<&horizon_client_core::lang::Language>,
        id: &str,
        level: u32,
        numeric: bool,
    ) -> (String, bool) {
        let Some(e) = self.get(id) else {
            return (format!("{id} {}", level_name(level)), false);
        };
        let mut name = language
            .and_then(|language| language.get(&e.description_key))
            .unwrap_or(&e.description)
            .to_owned();
        if let Some(suffix) = self.level_suffix(e, language, level, numeric) {
            name.push(' ');
            name.push_str(&suffix);
        }
        (name, self.is_curse(id))
    }

    fn level_suffix(
        &self,
        enchantment: &Enchantment,
        language: Option<&lang::Language>,
        level: u32,
        numeric: bool,
    ) -> Option<String> {
        if level == 1 && enchantment.max_level == 1 {
            return None;
        }
        if numeric {
            return Some(level.to_string());
        }
        let key = format!("enchantment.level.{level}");
        if let Some(name) = language
            .and_then(|language| language.get(&key))
            .or_else(|| self.translate(&key))
        {
            Some(name.to_owned())
        } else if (1..=10).contains(&level) {
            Some(level_name(level))
        } else {
            Some(key)
        }
    }
    /// Tooltip lines for a level list, in `#tooltip_order` then remaining order.
    pub fn tooltip(&self, levels: &[(Arc<str>, u32)]) -> Vec<(String, bool)> {
        let language = lang::current();
        let numeric = NUMERIC_LEVELS.load(Ordering::Relaxed);
        self.ordered_tooltip(levels, |id, level| {
            self.full_name_with(language.as_deref(), id, level, numeric)
        })
    }

    /// The visible enchantment tooltip, with the description's translation key
    /// still on the root component so a mod can identify the line after localization.
    pub fn tooltip_text(&self, levels: &[(Arc<str>, u32)]) -> Vec<(Text, bool)> {
        let language = lang::current();
        let numeric = NUMERIC_LEVELS.load(Ordering::Relaxed);
        self.ordered_tooltip(levels, |id, level| {
            let Some(e) = self.get(id) else {
                return (Text::literal(format!("{id} {}", level_name(level))), false);
            };
            let mut name = if e.description_key.is_empty() {
                Text::literal(&e.description)
            } else {
                Text::translate_with_fallback(&e.description_key, &e.description, &[])
            };
            if let Some(suffix) = self.level_suffix(e, language.as_deref(), level, numeric) {
                name.push(format!(" {suffix}"));
            }
            (name, self.is_curse(id))
        })
    }

    fn ordered_tooltip<T>(
        &self,
        levels: &[(Arc<str>, u32)],
        mut line: impl FnMut(&str, u32) -> T,
    ) -> Vec<T> {
        let order = self.tag("minecraft:tooltip_order");
        let mut out = Vec::new();
        for id in order {
            if let Some((_, l)) = levels.iter().find(|(e, _)| e == id) {
                out.push(line(id, *l));
            }
        }
        for (id, l) in levels {
            if !order.contains(id) {
                out.push(line(id, *l));
            }
        }
        out
    }

    // ---- Enchanting table (EnchantmentHelper) ----

    /// `EnchantmentHelper.getEnchantmentCost`.
    pub fn enchantment_cost<R: RandomSource>(
        &self,
        random: &mut R,
        slot: usize,
        bookcases: i32,
        item: &str,
    ) -> i32 {
        self.enchantment_cost_with(random, slot, bookcases, self.enchantable(item))
    }
    /// `EnchantmentHelper.getEnchantmentCost` for a stack's own `ENCHANTABLE`.
    pub fn enchantment_cost_of<R: RandomSource>(
        &self,
        random: &mut R,
        slot: usize,
        bookcases: i32,
        stack: &ItemStack,
    ) -> i32 {
        self.enchantment_cost_with(random, slot, bookcases, self.enchantable_of(stack))
    }
    fn enchantment_cost_with<R: RandomSource>(
        &self,
        random: &mut R,
        slot: usize,
        bookcases: i32,
        enchantable: u32,
    ) -> i32 {
        if enchantable == 0 {
            return 0;
        }
        let bookcases = bookcases.min(15);
        let selected = next_int(random, 8) + 1 + (bookcases >> 1) + next_int(random, bookcases + 1);
        match slot {
            0 => (selected / 3).max(1),
            1 => selected * 2 / 3 + 1,
            _ => selected.max(bookcases * 2),
        }
    }
    /// `EnchantmentHelper.getAvailableEnchantmentResults`. A plain book defaults to eligible
    /// and a non-book defaults to `is_primary` (support checked before `primary_items`), both
    /// overridden by any `ItemPart::is_primary_item_for` answer stored on this snapshot
    /// ([`Self::primary_answers`]).
    pub fn available_results(
        &self,
        items: &Items,
        value: i32,
        item: &str,
        pool: &[Arc<str>],
    ) -> Vec<(Arc<str>, u32)> {
        let book = item == "minecraft:book";
        let mut out = Vec::new();
        for id in pool {
            let Some(e) = self.get(id) else { continue };
            if !self
                .primary_answers
                .answer(item, &e.id)
                .unwrap_or_else(|| book || self.is_primary(items, e, item))
            {
                continue;
            }
            for level in (1..=e.max_level).rev() {
                if value >= e.min_cost.calculate(level) && value <= e.max_cost.calculate(level) {
                    out.push((e.id.clone(), level));
                    break;
                }
            }
        }
        out
    }
    /// `WeightedRandom.getRandomItem`: the long total is checked before any
    /// draw -- over `i32::MAX` `getTotalWeight` throws, and a negative total
    /// throws in `getRandomItem`. Horizon has no exception to propagate on
    /// this surface, so those cases return `Err(InvalidBound)` with zero
    /// draws consumed and the caller aborts the selection.
    fn weighted<R: RandomSource>(
        &self,
        random: &mut R,
        list: &[(Arc<str>, u32)],
    ) -> Result<Option<(Arc<str>, u32)>, InvalidBound> {
        let total: i64 = list
            .iter()
            .map(|(id, _)| self.get(id).map_or(0, |e| i64::from(e.weight)))
            .sum();
        if total < 0 || total > i64::from(i32::MAX) {
            return Err(InvalidBound);
        }
        if total == 0 {
            return Ok(None);
        }
        let mut index = i64::from(random.next_int_bound(total as i32)?);
        for (id, l) in list {
            index -= self.get(id).map_or(0, |e| i64::from(e.weight));
            if index < 0 {
                return Ok(Some((id.clone(), *l)));
            }
        }
        Ok(None)
    }
    /// `EnchantmentHelper.enchantItemFromProvider`: the provider named `id`
    /// enchants `stack`, as the picks its `upgrade`s leave. A missing
    /// provider leaves the stack unenchanted (vanilla's `lookupOrThrow`
    /// would fail the load, which the file parse already applied).
    /// `special` is the difficulty instance's special multiplier.
    pub fn enchant_from_provider<R: RandomSource>(
        &self,
        items: &Items,
        id: &str,
        random: &mut R,
        stack: &ItemStack,
        special: f32,
    ) -> Levels {
        let Some(provider) = self.providers.get(id) else {
            return Vec::new();
        };
        match provider {
            EnchantmentProvider::Single { enchantment, level } => {
                let Some(definition) = self.get(enchantment) else {
                    return Vec::new();
                };
                let sampled = level.sample(random).unwrap_or(1);
                // `Mth.clamp(sample, min, max)` on the signed sample: a
                // negative sample takes the minimum, never wraps to the
                // maximum through an unsigned cast.
                let lo = definition.min_level as i32;
                let hi = definition.max_level as i32;
                let level = if sampled < lo {
                    lo
                } else if sampled > hi {
                    hi
                } else {
                    sampled
                } as u32;
                vec![(enchantment.clone(), level)]
            }
            EnchantmentProvider::ByCost { pool, cost } => {
                let cost = cost.sample(random).unwrap_or(0);
                self.select(items, random, stack, cost, pool)
            }
            EnchantmentProvider::ByCostWithDifficulty {
                pool,
                min_cost,
                max_cost_span,
            } => {
                let top = min_cost + (special * *max_cost_span as f32) as i32;
                let cost = random
                    .next_int_between_inclusive(*min_cost, top)
                    .unwrap_or(*min_cost);
                self.select(items, random, stack, cost, pool)
            }
        }
    }
    /// Select enchantments using the stack's enchantable component.
    pub fn select<R: RandomSource>(
        &self,
        items: &Items,
        random: &mut R,
        stack: &ItemStack,
        cost: i32,
        pool: &[Arc<str>],
    ) -> Levels {
        self.select_with_value(
            items,
            random,
            &stack.item,
            cost,
            pool,
            self.enchantable_of(stack),
        )
    }
    /// [`Self::select`] keeping the vanilla `WeightedRandom` throw: `Err`
    /// with zero draws consumed by the throwing pick, for loot modifier
    /// chains that abort the roll on it (see items `modifiers`).
    pub fn select_aborting<R: RandomSource>(
        &self,
        items: &Items,
        random: &mut R,
        stack: &ItemStack,
        cost: i32,
        pool: &[Arc<str>],
    ) -> Result<Levels, InvalidBound> {
        self.select_with_value_aborting(
            items,
            random,
            &stack.item,
            cost,
            pool,
            self.enchantable_of(stack),
        )
    }
    /// Select with the enchantability of the stack after its component patch.
    pub fn select_with_value<R: RandomSource>(
        &self,
        items: &Items,
        random: &mut R,
        item: &str,
        cost: i32,
        pool: &[Arc<str>],
        value: u32,
    ) -> Levels {
        self.select_with_value_aborting(items, random, item, cost, pool, value)
            .unwrap_or_default()
    }
    /// [`Self::select_with_value`] keeping the `WeightedRandom` throw.
    pub fn select_with_value_aborting<R: RandomSource>(
        &self,
        items: &Items,
        random: &mut R,
        item: &str,
        cost: i32,
        pool: &[Arc<str>],
        value: u32,
    ) -> Result<Levels, InvalidBound> {
        let mut results = Vec::new();
        let Ok(value) = i32::try_from(value) else {
            return Ok(results);
        };
        if value == 0 {
            return Ok(results);
        }
        let bound = value / 4 + 1;
        let mut cost = cost
            .wrapping_add(1)
            .wrapping_add(next_int(random, bound))
            .wrapping_add(next_int(random, bound));
        let span = (random.next_float() + random.next_float() - 1.0) * 0.15;
        cost = ((cost as f32 + cost as f32 * span).round() as i32).max(1);
        let mut available = self.available_results(items, cost, item, pool);
        if !available.is_empty() {
            // A `WeightedRandom` throw propagates: the picks made so far
            // are discarded and no further draws happen.
            if let Some(first) = self.weighted(random, &available)? {
                results.push(first);
            }
            while next_int(random, 50) <= cost {
                if let Some((last, _)) = results.last() {
                    let last = last.clone();
                    available.retain(|(e, _)| self.compatible(&last, e));
                }
                if available.is_empty() {
                    break;
                }
                if let Some(next) = self.weighted(random, &available)? {
                    results.push(next);
                }
                cost /= 2;
            }
        }
        Ok(results)
    }

    // ---- Effect components ----

    /// Run `component` value effects of every enchantment on `stack` over `value`.
    pub fn modify_value(
        &self,
        stack: Option<&ItemStack>,
        component: &str,
        ctx: &EffectContext<'_>,
        random: &mut LegacyRandom,
        value: f32,
    ) -> f32 {
        let Some(stack) = stack else { return value };
        let mut value = value;
        for (id, level) in stack.all_enchantments().iter() {
            value = self.modify_value_with(id, *level, component, ctx, random, value);
        }
        value
    }
    pub fn modify_value_with(
        &self,
        id: &str,
        level: u32,
        component: &str,
        ctx: &EffectContext<'_>,
        random: &mut LegacyRandom,
        value: f32,
    ) -> f32 {
        let Some(e) = self.get(id) else { return value };
        self.apply_filtered_value(&e.effects[component], level, ctx, (random, None), value)
    }

    /// [`Self::modify_value`] with nobody to ask about: an effect whose requirements read a
    /// victim, an attacker, a damage source or a place is left out, also under an `inverted`,
    /// which would pass for the missing one.
    pub fn modify_value_without_target(
        &self,
        stack: &ItemStack,
        component: &str,
        random: &mut LegacyRandom,
        mut value: f32,
    ) -> f32 {
        for (id, level) in stack.all_enchantments().iter() {
            let Some(effects) = self.get(id).and_then(|e| e.effects[component].as_array()) else {
                continue;
            };
            let alone = effects.iter().filter(|e| !asks_context(&e["requirements"]));
            let alone = Value::Array(alone.cloned().collect());
            let ctx = EffectContext::default();
            value = self.apply_filtered_value(&alone, *level, &ctx, (random, None), value);
        }
        value
    }

    /// `Enchantment.modifyEntityFilteredValue`: requirements use the loot
    /// context's level random and the value effect uses the entity's random.
    pub fn modify_entity_value(
        &self,
        stack: &ItemStack,
        component: &str,
        ctx: &EffectContext<'_>,
        level_random: &mut horizon_core::random::LevelRandom,
        entity_random: &mut horizon_core::random::EntityRandom,
        mut value: f32,
    ) -> f32 {
        for (id, level) in stack.all_enchantments().iter() {
            value = self.modify_entity_value_with(
                id,
                *level,
                component,
                ctx,
                level_random,
                entity_random,
                value,
            );
        }
        value
    }
    /// [`Self::modify_entity_value`] of one enchantment at `level`.
    pub fn modify_entity_value_with(
        &self,
        id: &str,
        level: u32,
        component: &str,
        ctx: &EffectContext<'_>,
        level_random: &mut horizon_core::random::LevelRandom,
        entity_random: &mut horizon_core::random::EntityRandom,
        value: f32,
    ) -> f32 {
        let Some(e) = self.get(id) else { return value };
        self.apply_filtered_value(
            &e.effects[component],
            level,
            ctx,
            (entity_random, Some(level_random)),
            value,
        )
    }

    fn apply_filtered_value(
        &self,
        effects: &Value,
        level: u32,
        ctx: &EffectContext<'_>,
        (random, mut requirement_random): (&mut LegacyRandom, Option<&mut LegacyRandom>),
        mut value: f32,
    ) -> f32 {
        for effect in effects.as_array().into_iter().flatten() {
            // Each effect is evaluated with its own enchantment's level as
            // `ENCHANTMENT_LEVEL`, as vanilla builds the loot context.
            let mut scoped = *ctx;
            scoped.enchantment_level = level;
            if let Some(req) = effect.get("requirements")
                && !self.condition(
                    req,
                    level,
                    &scoped,
                    requirement_random.as_deref_mut().unwrap_or(&mut *random),
                )
            {
                continue;
            }
            value = apply_value_effect(&effect["effect"], level as i32, random, value);
        }
        value
    }
    /// `Enchantment.modifyUnfilteredValue`: the component itself is a value
    /// effect, with no requirements or loot context.
    pub fn modify_unfiltered_value(
        &self,
        stack: &ItemStack,
        component: &str,
        random: &mut horizon_core::random::EntityRandom,
        mut value: f32,
    ) -> f32 {
        for (id, level) in stack.all_enchantments().iter() {
            if let Some(effect) = self.get(id).and_then(|e| e.effects.get(component)) {
                value = apply_value_effect(effect, *level as i32, random, value);
            }
        }
        value
    }

    /// Bounds of [`Self::modify_unfiltered_value`] over every random draw of the
    /// component's effects: equal for deterministic effects, and widened where a
    /// `remove_binomial` can change the value. Reads no random stream.
    pub fn modify_unfiltered_value_bounds(
        &self,
        stack: &ItemStack,
        component: &str,
        value: f32,
    ) -> (f32, f32) {
        let (mut lo, mut hi) = (value, value);
        for (id, level) in stack.all_enchantments().iter() {
            if let Some(effect) = self.get(id).and_then(|e| e.effects.get(component)) {
                (lo, hi) = value_effect_bounds(effect, *level, (lo, hi));
            }
        }
        (lo, hi)
    }

    /// `EnchantmentHelper.pickHighestLevel`: choose the highest-level
    /// enchantment providing the component, then clamp the level to its list.
    /// The lookup reads the stack's own enchantment component.
    pub fn pick_highest_level(&self, stack: &ItemStack, component: &str) -> Option<&Value> {
        let mut highest = None;
        for (id, level) in stack.enchantments() {
            if highest.is_none_or(|(_, best)| *level > best)
                && let Some(list) = self
                    .get(id)
                    .and_then(|e| e.effects[component].as_array())
                    .filter(|list| !list.is_empty())
            {
                highest = Some((list, *level));
            }
        }
        let (list, level) = highest?;
        list.get((level as usize).min(list.len()).checked_sub(1)?)
    }

    /// `EnchantmentHelper.processAmmoUse`: run the weapon's `ammo_use`
    /// effects over `amount` (the ammo item handed to their requirements as
    /// the tool, as `Enchantment.modifyAmmoCount` does) and read the result
    /// back as an `int` — `MutableFloat.intValue()`, truncating toward zero.
    /// Infinity's `set 0.0` with its plain-arrow requirement is the vanilla
    /// case; a data pack's fraction below 1 uses no arrow, one above the
    /// stack's count draws none.
    pub fn process_ammo_use(
        &self,
        weapon: &ItemStack,
        ammo: &ItemStack,
        items: &Items,
        random: &mut LegacyRandom,
        amount: i32,
    ) -> i32 {
        if !self.has_component(weapon, "minecraft:ammo_use") {
            return amount;
        }
        self.process_ammo_use_at(weapon, ammo, items, random, amount, None)
    }

    /// `Enchantment.itemContext` has the level even without an ORIGIN.
    pub fn process_ammo_use_at(
        &self,
        weapon: &ItemStack,
        ammo: &ItemStack,
        items: &Items,
        random: &mut LegacyRandom,
        amount: i32,
        place: Option<&horizon_world::loot::LootPlace>,
    ) -> i32 {
        let ctx = EffectContext {
            tool: Some(ammo),
            items: Some(items),
            place,
            ..Default::default()
        };
        self.modify_value(
            Some(weapon),
            "minecraft:ammo_use",
            &ctx,
            random,
            amount as f32,
        ) as i32
    }

    /// Evaluate damage with a gameplay-owned callback for resolved custom nodes.
    pub fn modify_damage(
        &self,
        levels: &[(Arc<str>, u32)],
        ctx: &EffectContext<'_>,
        random: &mut LegacyRandom,
        mut value: f32,
        custom: &mut impl FnMut(usize, &horizon_core::nbt::Tag, u32, f32) -> f32,
    ) -> f32 {
        for (id, level) in levels.iter() {
            let Some(nodes) = self.custom_damage.get(id.as_ref()) else {
                value = self.modify_value_with(id, *level, "minecraft:damage", ctx, random, value);
                continue;
            };
            let enchantment = self.get(id).expect("compiled enchantment exists");
            for (entry, node) in enchantment.effects["minecraft:damage"]
                .as_array()
                .into_iter()
                .flatten()
                .zip(nodes)
            {
                let mut scoped = *ctx;
                scoped.enchantment_level = *level;
                if entry
                    .get("requirements")
                    .is_none_or(|req| self.condition(req, *level, &scoped, random))
                {
                    value = node.apply(*level, random, value, custom);
                }
            }
        }
        value
    }
    /// Whether this stack needs the gameplay callback evaluator. Keys were resolved at load.
    pub fn has_custom_damage(&self, levels: &[(Arc<str>, u32)]) -> bool {
        if self.custom_damage.is_empty() {
            return false;
        }
        levels
            .iter()
            .any(|(id, _)| self.custom_damage.contains_key(id.as_ref()))
    }
    /// Whether loaded content contains any custom damage nodes.
    pub fn has_custom_damage_effects(&self) -> bool {
        !self.custom_damage.is_empty()
    }
    /// Whether any loaded enchantment declares a mod-owned `minecraft:post_attack`
    /// effect payload (for `Hooks::enchant_effect`).
    pub fn has_native_post_attack(&self) -> bool {
        self.list.iter().any(|e| !e.native_post_attack.is_empty())
    }
    /// `EnchantmentHelper.has`: whether `stack` has any enchantment providing
    /// `component`. It reads the stack's own component.
    pub fn has_component(&self, stack: &ItemStack, component: &str) -> bool {
        stack.enchantments().iter().any(|(id, _)| {
            self.get(id)
                .is_some_and(|e| e.effects.get(component).is_some())
        })
    }
    /// `EnchantmentHelper.has(stack, PREVENT_ARMOR_CHANGE)`: whether an enchantment on `stack`
    /// keeps it on as worn armour (Curse of Binding, or a data pack's own).
    pub fn prevents_armor_change(&self, stack: &ItemStack) -> bool {
        self.has_component(stack, "minecraft:prevent_armor_change")
    }
    /// `minecraft:attributes` contributions of `stack`: (attribute, id, amount, operation).
    pub fn attributes(&self, stack: &ItemStack) -> Vec<(String, String, f64, String)> {
        let mut out = Vec::new();
        for (id, level) in stack.all_enchantments().iter() {
            let Some(e) = self.get(id) else { continue };
            for a in e.effects["minecraft:attributes"]
                .as_array()
                .into_iter()
                .flatten()
            {
                out.push((
                    a["attribute"].as_str().unwrap_or("").to_owned(),
                    a["id"].as_str().unwrap_or("").to_owned(),
                    f64::from(level_value(&a["amount"], *level)),
                    a["operation"].as_str().unwrap_or("add_value").to_owned(),
                ));
            }
        }
        out
    }
    /// `EnchantmentHelper.forEachModifier` as an item's tooltip lists them: the
    /// `minecraft:attributes` effects of `stack`'s enchantments, one row per
    /// slot group the enchantment lists.
    pub fn modifier_rows(&self, stack: &ItemStack) -> Vec<crate::item_data::ModifierRow> {
        let mut rows = Vec::new();
        for (id, level) in stack.all_enchantments().iter() {
            let Some(e) = self.get(id) else { continue };
            for a in e.effects["minecraft:attributes"]
                .as_array()
                .into_iter()
                .flatten()
            {
                for slot in &e.slots {
                    rows.push(crate::item_data::ModifierRow::new(
                        a["attribute"].as_str().unwrap_or(""),
                        a["id"].as_str().unwrap_or(""),
                        f64::from(level_value(&a["amount"], *level)),
                        a["operation"].as_str().unwrap_or("add_value"),
                        slot,
                    ));
                }
            }
        }
        rows
    }
    /// `EnchantmentHelper.forEachModifier(ItemStack, EquipmentSlot, ...)`: the
    /// `minecraft:attributes` effects of `stack`'s enchantments that apply in a slot, each
    /// once (`Enchantment.matchingSlot`). `covers` answers whether a slot group holds the
    /// slot; a row takes the first group of its enchantment that does.
    pub fn modifier_rows_in_slot(
        &self,
        stack: &ItemStack,
        covers: impl Fn(&str) -> bool,
    ) -> Vec<crate::item_data::ModifierRow> {
        let mut rows = Vec::new();
        for (id, level) in stack.all_enchantments().iter() {
            let Some(e) = self.get(id) else { continue };
            let Some(slot) = e.slots.iter().find(|slot| covers(slot)) else {
                continue;
            };
            for a in e.effects["minecraft:attributes"]
                .as_array()
                .into_iter()
                .flatten()
            {
                rows.push(crate::item_data::ModifierRow::new(
                    a["attribute"].as_str().unwrap_or(""),
                    a["id"].as_str().unwrap_or(""),
                    f64::from(level_value(&a["amount"], *level)),
                    a["operation"].as_str().unwrap_or("add_value"),
                    slot,
                ));
            }
        }
        rows
    }
    /// Sum of `add_value` amounts of one attribute from enchantments on `stack`.
    pub fn attribute_add(&self, stack: Option<&ItemStack>, attribute: &str) -> f64 {
        stack.map_or(0.0, |s| {
            self.attributes(s)
                .iter()
                .filter(|a| a.0 == attribute && a.3 == "add_value")
                .map(|a| a.2)
                .sum()
        })
    }
    fn entity_matches(&self, spec: &Value, entity: Option<&str>) -> bool {
        let Some(entity) = entity else { return false };
        match spec.as_str() {
            Some(s) => match s.strip_prefix('#') {
                Some(tag) => self
                    .entity_tags
                    .get(tag)
                    .is_some_and(|t| t.contains(entity)),
                None => s == entity,
            },
            None => string_list(spec).iter().any(|s| s == entity),
        }
    }
    /// The loot-condition subset enchantment `requirements` use.
    pub fn condition(
        &self,
        c: &Value,
        level: u32,
        ctx: &EffectContext<'_>,
        random: &mut LegacyRandom,
    ) -> bool {
        // The level the evaluated effect belongs to: the context's when a
        // value-effect loop scoped one in, else the caller's.
        let level = if ctx.enchantment_level != 0 {
            ctx.enchantment_level
        } else {
            level
        };
        match c["type"].as_str().or(c["condition"].as_str()).unwrap_or("") {
            "minecraft:inverted" => !self.condition(&c["term"], level, ctx, random),
            "minecraft:all_of" => c["terms"]
                .as_array()
                .into_iter()
                .flatten()
                .all(|t| self.condition(t, level, ctx, random)),
            "minecraft:any_of" => c["terms"]
                .as_array()
                .into_iter()
                .flatten()
                .any(|t| self.condition(t, level, ctx, random)),
            "minecraft:match_tool" => ctx
                .tool
                .zip(ctx.items)
                .is_some_and(|(tool, items)| items.item_matches(&c["predicate"], tool)),
            "minecraft:damage_source_properties" => {
                let p = &c["predicate"];
                if let Some(direct) = p["is_direct"].as_bool()
                    && direct != ctx.is_direct
                {
                    return false;
                }
                if let Some(direct_pred) = p.get("direct_entity").filter(|v| !v.is_null())
                    && !self.entity_predicate_matches(
                        direct_pred,
                        ctx.direct_attacker,
                        ctx.direct_motion,
                    )
                {
                    return false;
                }
                if let Some(source_pred) = p.get("source_entity").filter(|v| !v.is_null())
                    && !self.entity_predicate_matches(
                        source_pred,
                        ctx.attacker,
                        ctx.attacker_motion,
                    )
                {
                    return false;
                }
                p["tags"].as_array().into_iter().flatten().all(|t| {
                    let tag = t["id"].as_str().unwrap_or("").trim_start_matches('#');
                    let has = ctx
                        .damage_type
                        .is_some_and(|d| self.damage_tags.get(tag).is_some_and(|s| s.contains(d)));
                    has == t["expected"].as_bool().unwrap_or(true)
                })
            }
            "minecraft:entity_properties" => {
                let (entity, motion) = match c["entity"].as_str().unwrap_or("this") {
                    "this" => (ctx.this, ctx.this_motion),
                    "attacker" => (ctx.attacker, ctx.attacker_motion),
                    "direct_attacker" => (ctx.direct_attacker, ctx.direct_motion),
                    _ => (None, None),
                };
                self.entity_predicate_matches(&c["predicate"], entity, motion)
            }
            "minecraft:random_chance" | "random_chance" => {
                let chance = match &c["chance"] {
                    v if matches!(
                        v["type"].as_str(),
                        Some("minecraft:environment_attribute" | "environment_attribute")
                    ) =>
                    {
                        horizon_world::loot::number_math::environment_float(v, ctx.place)
                            .unwrap_or(0.0)
                    }
                    Value::Object(o)
                        if o.get("type").and_then(Value::as_str)
                            == Some("minecraft:enchantment_level") =>
                    {
                        level_value(&c["chance"]["amount"], level)
                    }
                    v if chance_uses_place(v) => ctx
                        .place
                        .and_then(|place| {
                            crate::items::effect_chance(v, place, level, random, |p, rng| {
                                self.condition(p, level, ctx, rng)
                            })
                        })
                        .unwrap_or(0.0),
                    v => v
                        .as_f64()
                        .map_or_else(|| level_value(v, level), |f| f as f32),
                };
                random.next_float() < chance
            }
            // `LocationCheck.test`: the predicate at ORIGIN (the entity's
            // position, or the captured place's origin). Without either the
            // check fails, as a loot roll's does.
            "minecraft:location_check" => {
                let mut owned = horizon_world::loot::LootPlace::default();
                let place = match ctx.place {
                    Some(p) => Some(p),
                    None => ctx.origin.map(|origin| {
                        owned = horizon_world::loot::LootPlace {
                            origin: Some(origin),
                            ..Default::default()
                        };
                        &owned
                    }),
                };
                let items = ctx.items;
                horizon_world::loot::evaluate_location_check(c, place, None, &|registry, value| {
                    location_holder_set(items, registry, value)
                })
            }
            // `EnchantmentActiveCheck.test`: absent (every context but
            // `Enchantment.locationContext`, whose per-effect flag this
            // evaluator does not carry) is false whatever `active` asks.
            "minecraft:enchantment_active_check" => false,
            _ => false,
        }
    }
}

/// An attribute can be nested in arithmetic or in a named provider.
/// A cached or targetless effect cannot assume a named chance is constant.
pub fn chance_uses_place(chance: &Value) -> bool {
    match chance {
        Value::String(_) => true,
        Value::Array(list) => list.iter().any(chance_uses_place),
        Value::Object(fields) => {
            matches!(
                chance["type"].as_str(),
                Some("minecraft:environment_attribute" | "environment_attribute")
            ) || fields
                .iter()
                .any(|(key, v)| key != "type" && chance_uses_place(v))
        }
        _ => false,
    }
}

/// Whether an effect's `requirements` need more than the enchantment's level and a random draw.
fn asks_context(c: &Value) -> bool {
    match c["type"].as_str().or(c["condition"].as_str()) {
        Some("minecraft:random_chance" | "random_chance") => chance_uses_place(&c["chance"]),
        Some("minecraft:inverted") => asks_context(&c["term"]),
        Some("minecraft:all_of" | "minecraft:any_of") => c["terms"]
            .as_array()
            .into_iter()
            .flatten()
            .any(asks_context),
        _ => !c.is_null(),
    }
}

/// A `location_check`'s HolderSet (the block, fluid, biome and structure
/// sets a `LocationPredicate` names) against the item tables the context
/// carries: block and fluid tags resolve there. A biome or structure tag
/// has no table here and resolves to nothing, so the check fails on it, as
/// an unknown tag does; a bare id or list still names its entries.
fn location_holder_set(items: Option<&Items>, registry: &str, value: &Value) -> Vec<String> {
    let members = |tag: &str| -> Vec<String> {
        let tags = match registry {
            "block" => items.map(|i| &i.block_tag_order),
            "fluid" => items.map(|i| &i.fluid_tag_order),
            _ => None,
        };
        tags.and_then(|t| t.get(tag.trim_start_matches('#')))
            .cloned()
            .unwrap_or_default()
    };
    match value {
        Value::String(s) if s.starts_with('#') => members(s),
        Value::String(s) => vec![s.clone()],
        Value::Array(a) => a
            .iter()
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect(),
        _ => Vec::new(),
    }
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
impl Enchantments {
    /// `EntityPredicate` match for `entity_properties` and `damage_source_properties`
    /// (`direct_entity`, `source_entity`): entity type (when specified) and movement/flying.
    fn entity_predicate_matches(
        &self,
        predicate: &Value,
        entity: Option<&str>,
        motion: Option<(f64, bool)>,
    ) -> bool {
        let spec = &predicate["minecraft:entity_type"];
        let spec = if spec.is_null() {
            &predicate["type"]
        } else {
            spec
        };
        (spec.is_null() && entity.is_some() || self.entity_matches(spec, entity))
            && movement_matches(predicate, motion)
    }
}
/// `EntityPredicate`'s `minecraft:movement` fall distance and
/// `minecraft:flags` is_flying (the parts enchantment requirements use); an
/// entity whose state is unknown matches neither.
fn movement_matches(predicate: &Value, state: Option<(f64, bool)>) -> bool {
    let fall = &predicate["minecraft:movement"]["fall_distance"];
    let flying = predicate["minecraft:flags"]["is_flying"].as_bool();
    if fall.is_null() && flying.is_none() {
        return true;
    }
    let Some((distance, is_flying)) = state else {
        return false;
    };
    // MinMaxBounds.Doubles: a number is an exact bound.
    let bound = |key: &str| {
        fall.as_f64()
            .or_else(|| fall.get(key).and_then(Value::as_f64))
    };
    // MinMaxBounds.Doubles.matches
    bound("min").is_none_or(|min| min <= distance)
        && bound("max").is_none_or(|max| distance <= max)
        && flying.is_none_or(|f| f == is_flying)
}
fn next_int<R: RandomSource>(random: &mut R, bound: i32) -> i32 {
    random.next_int_bound(bound.max(1)).unwrap_or(0)
}
/// `LevelBasedValue.calculate`.
pub fn level_value(v: &Value, level: u32) -> f32 {
    horizon_world::loot::level_value(v, level as i32)
}
/// Bounds of a value effect's result over every random outcome, for an input
/// known only to be in `value`: contains every value [`apply_value_effect`] can
/// return for any random state.
fn value_effect_bounds(effect: &Value, level: u32, value: (f32, f32)) -> (f32, f32) {
    let (lo, hi) = value;
    let span = |c: f32| {
        let (a, b) = (lo * c, hi * c);
        if a <= b { (a, b) } else { (b, a) }
    };
    match effect["type"].as_str().unwrap_or("") {
        "minecraft:add" => {
            let c = level_value(&effect["value"], level);
            (lo + c, hi + c)
        }
        "minecraft:multiply" => span(level_value(&effect["factor"], level)),
        "minecraft:exponential" => {
            let factor = exponential_factor(effect, level);
            let (a, b) = (
                (f64::from(lo) * factor) as f32,
                (f64::from(hi) * factor) as f32,
            );
            if a <= b { (a, b) } else { (b, a) }
        }
        "minecraft:set" => {
            let c = level_value(&effect["value"], level);
            (c, c)
        }
        "minecraft:remove_binomial" => {
            // `remove_binomial` keeps `n - removed`: a negative `n` is unchanged,
            // and a fraction of a non-negative one can lose a whole one.
            let p = level_value(&effect["chance"], level);
            if p <= 0.0 || hi < 0.0 {
                (lo, hi)
            } else {
                (lo.min(-1.0), hi)
            }
        }
        "minecraft:all_of" => effect["effects"]
            .as_array()
            .into_iter()
            .flatten()
            .fold(value, |v, e| value_effect_bounds(e, level, v)),
        _ => value,
    }
}

/// What `ScaleExponentially.process` multiplies a value by: `base` to the power
/// `exponent`, both read at the enchantment's level.
fn exponential_factor(effect: &Value, level: u32) -> f64 {
    horizon_core::jmath::pow(
        f64::from(level_value(&effect["base"], level)),
        f64::from(level_value(&effect["exponent"], level)),
    )
}

#[cfg(any(test, feature = "test-support"))]
pub mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn unfiltered_value_bounds_are_tight_for_deterministic_effects_and_widen_random_ones() {
        let component = "minecraft:trident_spin_attack_strength";
        let fixed = json!({"effects":{"minecraft:trident_spin_attack_strength":{
            "type":"minecraft:all_of","effects":[
                {"type":"minecraft:set","value":{"type":"minecraft:linear","base":1.5,"per_level_above_first":0.75}},
                {"type":"minecraft:add","value":0.5}
            ]
        }}});
        let random_effect = json!({"effects":{"minecraft:trident_spin_attack_strength":{
            "type":"minecraft:all_of","effects":[
                {"type":"minecraft:set","value":4.0},
                {"type":"minecraft:remove_binomial","chance":0.5}
            ]
        }}});
        let data = Enchantments::default()
            .with_entries([("test:fixed", &fixed), ("test:random", &random_effect)])
            .unwrap()
            .unwrap();
        let mut stack = ItemStack::new("minecraft:trident", 1);
        stack
            .data_mut()
            .enchantments
            .extend([("test:fixed".into(), 3)]);
        assert_eq!(
            data.modify_unfiltered_value_bounds(&stack, component, 0.0),
            (3.5, 3.5)
        );
        let mut stack = ItemStack::new("minecraft:trident", 1);
        stack
            .data_mut()
            .enchantments
            .extend([("test:random".into(), 1)]);
        let (lo, hi) = data.modify_unfiltered_value_bounds(&stack, component, 0.0);
        assert!(lo <= 0.0 && hi >= 4.0, "{lo}..={hi}");
    }

    #[test]
    fn level_value_clamping_uses_the_lower_bound_first() {
        let value =
            |min, max| json!({"type":"minecraft:clamped", "value":3.0, "min":min, "max":max});
        assert_eq!(level_value(&value(4.0, 5.0), 1), 4.0);
        assert_eq!(level_value(&value(1.0, 2.0), 1), 2.0);
        // Vanilla's codec rejects inverted bounds. If one arrives anyway, the
        // evaluator follows the comparison order without panicking.
        assert_eq!(level_value(&value(4.0, 2.0), 1), 4.0);
    }

    #[test]
    fn entity_filtered_values_draw_requirements_and_effects_from_their_owners() {
        use horizon_core::random::{EntityRandom, LevelRandom};

        let component = "minecraft:projectile_count";
        // Seed 42 draws about 0.728 and 0.055. Both requirements pass in this
        // order, but the removal requirement would fail if checked first.
        let add = json!({"effects":{component:[{
            "requirements":{"condition":"minecraft:random_chance","chance":0.8},
            "effect":{"type":"minecraft:add","value":2}
        }]}});
        let remove = json!({"effects":{component:[{
            "requirements":{"condition":"minecraft:random_chance","chance":0.1},
            "effect":{"type":"minecraft:remove_binomial","chance":1.0}
        }]}});
        let enchantments = Enchantments::default()
            .with_entries([("test:add", &add), ("test:remove", &remove)])
            .unwrap()
            .unwrap();
        let mut stack = ItemStack::new("minecraft:crossbow", 1);
        stack.data_mut().enchantments.extend([
            ("test:add".into(), 1),
            ("test:unresolved".into(), 1),
            ("test:remove".into(), 1),
        ]);
        let mut level = LevelRandom::for_level(LegacyRandom::new(42));
        let mut entity = EntityRandom::own(LegacyRandom::new(17));
        assert_eq!(
            enchantments.modify_entity_value(
                &stack,
                component,
                &EffectContext::default(),
                &mut level,
                &mut entity,
                3.0,
            ),
            0.0
        );
        let mut expected_level = LegacyRandom::new(42);
        for _ in 0..2 {
            expected_level.next_float();
        }
        let mut expected_entity = LegacyRandom::new(17);
        for _ in 0..5 {
            expected_entity.next_float();
        }
        assert_eq!(level.state(), expected_level.state());
        assert_eq!(entity.state(), expected_entity.state());
    }

    /// `EnchantmentHelper.processAmmoUse`: the weapon's `ammo_use` effects
    /// run over the amount with the ammo as the tool, read back as an int:
    /// Infinity's set-0 for plain arrows only, a fraction under 1 truncates
    /// to using none, a set 2 uses two, and a negative set stays negative
    /// (a negative half truncates toward zero to using none).
    #[test]
    fn ammo_use_is_evaluated_as_an_int_amount() {
        let infinity_like = json!({"effects":{"minecraft:ammo_use":[{
            "effect": {"type": "minecraft:set", "value": 0.0},
            "requirements": {
                "type": "minecraft:match_tool",
                "predicate": {"items": "minecraft:arrow"}
            }
        }]}});
        let half = json!({"effects":{"minecraft:ammo_use":[{
            "effect": {"type": "minecraft:set", "value": 0.5}
        }]}});
        let two = json!({"effects":{"minecraft:ammo_use":[{
            "effect": {"type": "minecraft:set", "value": 2.0}
        }]}});
        let negative = json!({"effects":{"minecraft:ammo_use":[{
            "effect": {"type": "minecraft:set", "value": -2.0}
        }]}});
        let negative_half = json!({"effects":{"minecraft:ammo_use":[{
            "effect": {"type": "minecraft:set", "value": -0.5}
        }]}});
        let enchantments = Enchantments::default()
            .with_entries([
                ("test:free_plain", &infinity_like),
                ("test:half", &half),
                ("test:two", &two),
                ("test:negative", &negative),
                ("test:negative_half", &negative_half),
            ])
            .unwrap()
            .unwrap();
        let items = Items::empty();
        let arrow = ItemStack::new("minecraft:arrow", 1);
        let spectral = ItemStack::new("minecraft:spectral_arrow", 1);
        let mut random = LegacyRandom::new(42);
        let mut bow = ItemStack::new("minecraft:bow", 1);
        assert_eq!(
            enchantments.process_ammo_use(&bow, &arrow, &items, &mut random, 1),
            1,
            "no ammo_use enchantment uses the amount"
        );
        bow.data_mut()
            .enchantments
            .push(("test:free_plain".into(), 1));
        assert_eq!(
            enchantments.process_ammo_use(&bow, &arrow, &items, &mut random, 1),
            0,
            "Infinity frees the plain arrow it names"
        );
        assert_eq!(
            enchantments.process_ammo_use(&bow, &spectral, &items, &mut random, 1),
            1,
            "another arrow kind still uses one"
        );
        bow.data_mut().enchantments.clear();
        bow.data_mut().enchantments.push(("test:half".into(), 1));
        assert_eq!(
            enchantments.process_ammo_use(&bow, &arrow, &items, &mut random, 1),
            0,
            "0.5 truncates to using none"
        );
        bow.data_mut().enchantments.clear();
        bow.data_mut().enchantments.push(("test:two".into(), 1));
        assert_eq!(
            enchantments.process_ammo_use(&bow, &arrow, &items, &mut random, 1),
            2
        );
        bow.data_mut().enchantments.clear();
        bow.data_mut()
            .enchantments
            .push(("test:negative".into(), 1));
        assert_eq!(
            enchantments.process_ammo_use(&bow, &arrow, &items, &mut random, 1),
            -2,
            "a negative amount stays negative, for split to grow the stack"
        );
        bow.data_mut().enchantments.clear();
        bow.data_mut()
            .enchantments
            .push(("test:negative_half".into(), 1));
        assert_eq!(
            enchantments.process_ammo_use(&bow, &arrow, &items, &mut random, 1),
            0,
            "-0.5 truncates toward zero, like intValue"
        );
    }

    #[test]
    fn unfiltered_value_effects_use_the_level_on_the_stack() {
        let component = "minecraft:trident_spin_attack_strength";
        let definition = json!({"effects":{component:{
            "type":"minecraft:add","value":{"type":"minecraft:linear","base":1.5,"per_level_above_first":0.75}
        }}});
        let id = "test:spin";
        let enchantments = Enchantments::default()
            .with_entries([(id, &definition)])
            .unwrap()
            .unwrap();
        let mut stack = ItemStack::new("minecraft:trident", 1);
        stack.data_mut().enchantments.push((id.into(), 4));
        let mut random = horizon_core::random::EntityRandom::own(LegacyRandom::new(17));
        assert_eq!(
            enchantments.modify_unfiltered_value(&stack, component, &mut random, 0.0),
            3.75
        );
    }

    #[test]
    fn level_indexed_components_use_the_highest_provider_and_clamp_to_its_last_entry() {
        let component = "minecraft:trident_sound";
        let lower = json!({"effects":{component:["minecraft:item.trident.throw"]}});
        let higher = json!({"effects":{component:["minecraft:item.trident.riptide_1","minecraft:item.trident.riptide_2"]}});
        let enchantments = Enchantments::default()
            .with_entries([("test:lower", &lower), ("test:higher", &higher)])
            .unwrap()
            .unwrap();
        let mut stack = ItemStack::new("minecraft:trident", 1);
        stack.data_mut().enchantments.extend([
            ("minecraft:unrelated".into(), 255),
            ("test:lower".into(), 2),
            ("test:higher".into(), 3),
        ]);
        assert_eq!(
            enchantments
                .pick_highest_level(&stack, component)
                .and_then(Value::as_str),
            Some("minecraft:item.trident.riptide_2")
        );
    }

    #[test]
    fn custom_damage_output_is_bounded_before_builtin_nodes() {
        let node = DamageValueEffect::resolve(
            &json!({"type":"minecraft:all_of", "effects":[
                {"type":"test:damage"}, {"type":"minecraft:remove_binomial","chance":0},
                {"type":"minecraft:add","value":2}
            ]}),
            &["test:damage".into()],
        )
        .unwrap();
        for (output, expected) in [
            (f32::NAN, 9.0),
            (f32::INFINITY, 1026.0),
            (f32::NEG_INFINITY, 2.0),
            (-1.0, 2.0),
            (f32::MAX, 1026.0),
        ] {
            assert_eq!(
                node.apply(1, &mut LegacyRandom::new(0), 7.0, &mut |_, _, _, _| output),
                expected
            );
        }
    }

    #[test]
    fn synced_unknown_damage_retains_enchantment_definition() {
        let definition = json!({"description":"Remote", "effects":{"minecraft:damage":[
            {"effect":{"type":"remote:damage"}}
        ]}});
        let table = sample()
            .with_entries([("remote:enchantment", &definition)])
            .unwrap()
            .unwrap();
        assert!(table.get("remote:enchantment").is_some());
    }

    #[test]
    fn parse_entry_retains_description_component() {
        let literal_def = json!({
            "description": {"text": "Drill", "color": "gold"},
            "max_level": 3,
            "supported_items": "minecraft:diamond_pickaxe",
            "weight": 1,
            "min_cost": {"base": 1, "per_level_above_first": 0},
            "max_cost": {"base": 1, "per_level_above_first": 0},
            "anvil_cost": 1,
            "slots": ["mainhand"],
            "effects": {}
        });
        let translated_def = json!({
            "description": {"translate": "enchantment.example.frost"},
            "max_level": 2,
            "supported_items": "minecraft:diamond_sword",
            "weight": 1,
            "min_cost": {"base": 1, "per_level_above_first": 0},
            "max_cost": {"base": 1, "per_level_above_first": 0},
            "anvil_cost": 1,
            "slots": ["mainhand"],
            "effects": {}
        });
        let table = sample()
            .with_entries([
                ("fixture:drill", &literal_def),
                ("fixture:frost", &translated_def),
            ])
            .unwrap()
            .unwrap();
        let drill = table.get("fixture:drill").unwrap();
        assert_eq!(drill.description, "Drill");
        assert_eq!(drill.description_text.plain(), "Drill");
        assert_eq!(drill.description_text.component()["color"], json!("gold"));
        let frost = table.get("fixture:frost").unwrap();
        assert_eq!(frost.description_key, "enchantment.example.frost");
        assert_eq!(
            frost.description_text.component()["translate"],
            json!("enchantment.example.frost")
        );
    }

    #[test]
    fn legacy_value_types_remain_noops() {
        for kind in ["minecraft:unknown", "add", ""] {
            let node = DamageValueEffect::resolve(&json!({"type":kind}), &[]).unwrap();
            assert_eq!(
                node.apply(1, &mut LegacyRandom::new(0), 7.0, &mut |_, _, _, _| panic!(
                    "not custom"
                )),
                7.0
            );
        }
    }

    #[test]
    fn custom_damage_nodes_compose_with_vanilla_in_order() {
        let mut enchantments = sample();
        let node = json!({"type":"minecraft:all_of", "effects":[
            {"type":"minecraft:add", "value":2},
            {"type":"test:scale", "factor":3},
            {"type":"minecraft:all_of", "effects":[
                {"type":"test:offset", "value":4},
                {"type":"minecraft:multiply", "factor":2}
            ]}
        ]});
        let compiled =
            DamageValueEffect::resolve(&node, &["test:scale".into(), "test:offset".into()])
                .unwrap();
        enchantments
            .custom_damage
            .insert("minecraft:sharpness".into(), vec![compiled]);
        let index = enchantments.index["minecraft:sharpness"];
        enchantments.list[index].effects = json!({"minecraft:damage":[{"effect":node}]});
        let mut stack = ItemStack::new("minecraft:diamond_sword", 1);
        stack.data_mut().enchantments = vec![("minecraft:sharpness".into(), 2)];
        let mut calls = Vec::new();
        let result = enchantments.modify_damage(
            &stack.all_enchantments(),
            &EffectContext::default(),
            &mut LegacyRandom::new(0),
            5.0,
            &mut |slot, config, level, value| {
                calls.push((slot, level, value));
                let config = horizon_core::json_nbt::tag_to_json(config).unwrap();
                match slot {
                    0 => value * config["factor"].as_f64().unwrap() as f32,
                    1 => value + config["value"].as_f64().unwrap() as f32,
                    _ => panic!("unresolved slot"),
                }
            },
        );
        // ((5 + 2) * 3 + 4) * 2, including both nested custom nodes.
        assert_eq!(result, 50.0);
        assert_eq!(calls, [(0, 2, 7.0), (1, 2, 21.0)]);
    }

    #[test]
    fn custom_damage_requirements_skip_callbacks_and_keep_random_order() {
        let mut enchantments = sample();
        let effect = json!({"type":"test:damage"});
        enchantments.custom_damage.insert(
            "minecraft:sharpness".into(),
            vec![DamageValueEffect::resolve(&effect, &["test:damage".into()]).unwrap()],
        );
        let index = enchantments.index["minecraft:sharpness"];
        enchantments.list[index].effects = json!({"minecraft:damage":[{
            "effect":effect, "requirements":{"condition":"minecraft:random_chance", "chance":0.0}
        }]});
        let mut stack = ItemStack::new("minecraft:diamond_sword", 1);
        stack.data_mut().enchantments = vec![("minecraft:sharpness".into(), 1)];
        let mut random = LegacyRandom::new(42);
        let value = enchantments.modify_damage(
            &stack.all_enchantments(),
            &EffectContext::default(),
            &mut random,
            7.0,
            &mut |_, _, _, _| panic!("a refused node must not run"),
        );
        assert_eq!(value, 7.0);
        // java.util.Random(42): nextFloat for the condition, then nextInt.
        assert_eq!(random.next_int(), 234_785_527);
    }

    #[test]
    fn unknown_custom_damage_is_refused_with_its_identifier() {
        let node = json!({"type":"minecraft:all_of", "effects":[{"type":"missing:damage"}]});
        assert_eq!(
            DamageValueEffect::resolve(&node, &[]).err().unwrap(),
            "unknown enchantment damage value effect missing:damage"
        );
    }

    #[test]
    fn damage_without_custom_nodes_preserves_vanilla_values_and_random() {
        let enchantments = sample();
        let mut stack = ItemStack::new("minecraft:diamond_sword", 1);
        let mut calls = 0;
        for (levels, expected) in [
            (vec![], 7.0),
            (vec![("minecraft:sharpness".into(), 3)], 9.0),
            (vec![("minecraft:smite".into(), 2)], 12.0),
        ] {
            stack.data_mut().enchantments = levels;
            let context = EffectContext {
                this: Some("minecraft:zombie"),
                ..Default::default()
            };
            let mut random = LegacyRandom::new(42);
            assert_eq!(
                enchantments.modify_damage(
                    &stack.all_enchantments(),
                    &context,
                    &mut random,
                    7.0,
                    &mut |_, _, _, value| {
                        calls += 1;
                        value
                    }
                ),
                expected
            );
            assert_eq!(random.next_int(), -1_170_105_035);
        }
        assert_eq!(calls, 0);
    }

    #[test]
    fn world_pack_definitions_join_catalog_in_overlay_priority() {
        let root = std::env::temp_dir().join(format!(
            "horizon-enchantment-overlay-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let write = |path: &str, value: &Value| {
            let path = root.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, serde_json::to_vec(value).unwrap()).unwrap();
            std::fs::read(path).unwrap()
        };
        let definition = |description: &str, max_level| {
            json!({
                "description": description, "supported_items": "minecraft:diamond_sword",
                "weight": 1, "max_level": max_level,
                "min_cost": {"base": 1, "per_level_above_first": 0},
                "max_cost": {"base": 1, "per_level_above_first": 0},
                "anvil_cost": 1, "slots": ["mainhand"],
                "effects": {"minecraft:damage": [{"effect": {"type": "minecraft:add", "value": 2.0}}]}
            })
        };
        write(
            "data/minecraft/enchantment/mending.json",
            &definition("Vanilla retained", 1),
        );
        write(
            "data/minecraft/enchantment/sharpness.json",
            &definition("Vanilla base", 5),
        );
        write(
            "data/minecraft/tags/enchantment/fixture.json",
            &json!({"values": ["minecraft:mending"]}),
        );
        write(
            "data/minecraft/tags/damage_type/fixture.json",
            &json!({"values": ["minecraft:generic"]}),
        );
        write(
            "data/minecraft/tags/entity_type/fixture.json",
            &json!({"values": ["minecraft:pig"]}),
        );
        let custom = write(
            "packs/custom/data/wpenchant/enchantment/loaded.json",
            &definition("Custom loaded", 1),
        );
        let low = write(
            "packs/low/data/minecraft/enchantment/sharpness.json",
            &definition("Lower override", 2),
        );
        let high = write(
            "packs/high/data/minecraft/enchantment/sharpness.json",
            &definition("Higher override", 3),
        );
        let tag = write(
            "packs/custom/data/wpenchant/tags/enchantment/fixture.json",
            &json!({"values": ["wpenchant:loaded"]}),
        );
        let files = vec![
            ("enchantment/wpenchant:loaded".to_owned(), vec![custom]),
            (
                "enchantment/minecraft:sharpness".to_owned(),
                vec![low, high],
            ),
            ("tags/wpenchant:enchantment/fixture".to_owned(), vec![tag]),
        ];
        write("items.json", &json!({}));
        let defaults = horizon_world::item_defaults::read(&root).unwrap();
        let base = Enchantments::load(&root, &defaults).unwrap();
        let loaded = Enchantments::load_with(
            &root,
            &horizon_world::loot::PackOverlay {
                files: &files,
                ..horizon_world::loot::PackOverlay::NONE
            },
            &defaults,
        )
        .unwrap();
        assert_eq!(
            loaded.get("minecraft:mending").unwrap().description,
            "Vanilla retained"
        );
        assert_eq!(loaded.damage_tags, base.damage_tags);
        assert_eq!(loaded.entity_tags, base.entity_tags);
        assert_eq!(
            loaded.tag("minecraft:fixture"),
            base.tag("minecraft:fixture")
        );
        assert!(loaded.in_tag("wpenchant:fixture", "wpenchant:loaded"));
        assert!(loaded.get("wpenchant:missing").is_none());
        let custom = loaded
            .get("wpenchant:loaded")
            .expect("actual overlay definition must enter the catalog");
        assert_eq!(custom.description, "Custom loaded");
        assert_eq!(custom.max_level, 1);
        assert_eq!(
            loaded.get("minecraft:sharpness").unwrap().description,
            "Higher override"
        );
        assert_eq!(loaded.get("minecraft:sharpness").unwrap().max_level, 3);
        assert_eq!(
            loaded.modify_value_with(
                "wpenchant:loaded",
                1,
                "minecraft:damage",
                &EffectContext::default(),
                &mut LegacyRandom::new(0),
                1.0
            ),
            3.0
        );
        assert!(
            Enchantments::load(&root, &defaults)
                .unwrap()
                .get("wpenchant:loaded")
                .is_none()
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    /// A content mod's enchantments (`data/<ns>/enchantment/`, copied into the
    /// resource root beside vanilla's) join the catalog with their own tags and
    /// English names, nested files keep their path, and a world's pack still
    /// replaces one.
    #[test]
    fn mod_namespace_definitions_join_catalog() {
        let root = std::env::temp_dir().join(format!(
            "horizon-enchantment-mods-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let write = |path: &str, value: &Value| {
            let path = root.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, serde_json::to_vec(value).unwrap()).unwrap();
            std::fs::read(path).unwrap()
        };
        std::fs::create_dir_all(root.join("data/harvestmod/enchantment/tools")).unwrap();
        std::fs::write(
            root.join("data/harvestmod/enchantment/tools/broken.json"),
            b"{",
        )
        .unwrap();
        let definition = |description: Value, max_level| {
            json!({
                "description": description, "supported_items": "minecraft:diamond_hoe",
                "weight": 1, "max_level": max_level,
                "min_cost": {"base": 1, "per_level_above_first": 0},
                "max_cost": {"base": 1, "per_level_above_first": 0},
                "anvil_cost": 1, "slots": ["mainhand"],
                "exclusive_set": "#harvestmod:exclusive/area"
            })
        };
        write(
            "data/minecraft/enchantment/mending.json",
            &json!({"description": "Mending", "supported_items": "minecraft:diamond_hoe",
                "max_level": 1, "weight": 2, "anvil_cost": 4, "slots": ["any"],
                "min_cost": {"base": 1, "per_level_above_first": 0},
                "max_cost": {"base": 1, "per_level_above_first": 0}}),
        );
        write(
            "data/harvestmod/enchantment/scythe.json",
            &definition(json!({"translate": "enchantment.harvestmod.scythe"}), 3),
        );
        write(
            "data/harvestmod/enchantment/tools/sweep.json",
            &definition(json!("Sweep"), 1),
        );
        write(
            "data/harvestmod/tags/enchantment/exclusive/area.json",
            &json!({"values": ["harvestmod:scythe", "harvestmod:tools/sweep"]}),
        );
        write(
            "data/minecraft/tags/enchantment/in_enchanting_table.json",
            &json!({"values": ["minecraft:mending", "harvestmod:scythe"]}),
        );
        write(
            "assets/harvestmod/lang/en_us.json",
            &json!({"enchantment.harvestmod.scythe": "Scythe", "item.harvestmod.x": "X"}),
        );
        write("items.json", &json!({}));
        let defaults = horizon_world::item_defaults::read(&root).unwrap();
        let loaded = Enchantments::load(&root, &defaults).unwrap();
        let scythe = loaded
            .get("harvestmod:scythe")
            .expect("a mod's own enchantment must enter the catalog");
        assert_eq!(scythe.description, "Scythe");
        assert_eq!(scythe.max_level, 3);
        assert!(scythe.exclusive.contains("harvestmod:tools/sweep"));
        assert_eq!(
            loaded.get("harvestmod:tools/sweep").unwrap().description,
            "Sweep"
        );
        assert!(loaded.in_tag("harvestmod:exclusive/area", "harvestmod:scythe"));
        assert!(loaded.in_tag("minecraft:in_enchanting_table", "harvestmod:scythe"));
        assert!(loaded.get("minecraft:mending").is_some());
        assert!(loaded.get("minecraft:scythe").is_none());
        assert!(loaded.get("harvestmod:tools/broken").is_none());

        // A world's pack replaces the mod's definition for its id.
        let pack = write(
            "packs/p/data/harvestmod/enchantment/scythe.json",
            &definition(json!("Pack scythe"), 5),
        );
        let files = vec![("enchantment/harvestmod:scythe".to_owned(), vec![pack])];
        let packed = Enchantments::load_with(
            &root,
            &horizon_world::loot::PackOverlay::new(&files),
            &defaults,
        )
        .unwrap();
        let scythe = packed.get("harvestmod:scythe").unwrap();
        assert_eq!(scythe.description, "Pack scythe");
        assert_eq!(scythe.max_level, 5);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn native_payloads_are_retained_and_invalid_definitions_refused() {
        let tags = HashMap::new();
        let lang = HashMap::new();
        let definition = json!({"effects":{"minecraft:post_attack":[
            {"effect":{"type":"minecraft:ignite","duration":4}},
            {"effect":{"type":"example:charge","amount":42}}
        ]}});
        let entry = parse_entry("example:charge", &definition, &tags, &lang).unwrap();
        assert!(!entry.native_post_attack.contains_key(&0));
        let payload = &entry.native_post_attack[&1];
        assert_eq!(
            payload.get("amount"),
            Some(&horizon_core::nbt::Tag::Byte(42))
        );
        assert!(Arc::ptr_eq(payload, &entry.clone().native_post_attack[&1]));
        let bad = json!({"effects":{"minecraft:post_attack":[{"effect":{"type":"example:charge","bad":null}}]}});
        assert!(parse_entry("example:charge", &bad, &tags, &lang).is_err());
        let base = sample();
        let before = base.list.len();
        let error = base
            .with_entries([("example:valid", &definition), ("example:invalid", &bad)])
            .err()
            .unwrap();
        assert!(error.to_string().contains("example:invalid"));
        assert_eq!(base.list.len(), before);
        assert!(base.get("example:valid").is_none());

        let root = std::env::temp_dir().join(format!(
            "horizon-enchant-refusal-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(root.join("data/example/enchantment")).unwrap();
        std::fs::write(root.join("items.json"), "{}").unwrap();
        std::fs::write(
            root.join("data/example/enchantment/invalid.json"),
            bad.to_string(),
        )
        .unwrap();
        let defaults = horizon_world::item_defaults::read(&root).unwrap();
        let error = Enchantments::load(&root, &defaults).err().unwrap();
        assert!(error.to_string().contains("example:invalid"));
        std::fs::remove_file(root.join("data/example/enchantment/invalid.json")).unwrap();
        let files = vec![(
            "enchantment/example:charge".to_owned(),
            vec![serde_json::to_vec(&definition).unwrap()],
        )];
        let overlay = horizon_world::loot::PackOverlay {
            files: &files,
            ..horizon_world::loot::PackOverlay::NONE
        };
        let loaded = Enchantments::load_with(&root, &overlay, &defaults).unwrap();
        assert_eq!(
            loaded.get("example:charge").unwrap().native_post_attack[&1].get("amount"),
            Some(&horizon_core::nbt::Tag::Byte(42))
        );
        let files = vec![(
            "enchantment/example:invalid".to_owned(),
            vec![serde_json::to_vec(&bad).unwrap()],
        )];
        let overlay = horizon_world::loot::PackOverlay {
            files: &files,
            ..horizon_world::loot::PackOverlay::NONE
        };
        assert!(
            Enchantments::load_with(&root, &overlay, &defaults)
                .err()
                .unwrap()
                .to_string()
                .contains("example:invalid")
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    /// Vanilla 26.4.1 takes the damage of a fall off in the harness group
    /// `enchantment short names`.
    #[test]
    fn an_enchantment_with_short_names_has_its_effect() {
        let cost = json!({"base": 1, "per_level_above_first": 0});
        let guard = json!({"description": "Guard", "supported_items": "minecraft:iron_boots",
            "weight": 1, "max_level": 1, "min_cost": cost, "max_cost": cost, "anvil_cost": 1,
            "slots": ["armor"], "effects": {"damage_protection": [{
                "effect": {"type": "add", "value": 5},
                "requirements": {"type": "damage_source_properties",
                    "predicate": {"tags": [{"id": "#is_fall", "expected": true}]}}}]}});
        let table = sample().with_entries([("test:guard", &guard)]);
        let table = table.unwrap().unwrap();
        let protection = |damage_type| {
            let ctx = EffectContext {
                damage_type: Some(damage_type),
                ..Default::default()
            };
            let mut random = LegacyRandom::new(0);
            let part = "minecraft:damage_protection";
            table.modify_value_with("test:guard", 1, part, &ctx, &mut random, 0.0)
        };
        assert_eq!(protection("minecraft:fall"), 5.0);
        assert_eq!(protection("minecraft:lava"), 0.0);
    }

    /// A small registry built from literal JSON matching the vanilla files.
    pub fn sample() -> Enchantments {
        let defs = [
            (
                "minecraft:sharpness",
                json!({"anvil_cost":1,"description":{"translate":"enchantment.minecraft.sharpness"},"exclusive_set":"#minecraft:exclusive_set/damage","max_cost":{"base":21,"per_level_above_first":11},"max_level":5,"min_cost":{"base":1,"per_level_above_first":11},"primary_items":"#minecraft:enchantable/melee_weapon","supported_items":"#minecraft:enchantable/sharp_weapon","weight":10,"slots":["mainhand"],"effects":{"minecraft:damage":[{"effect":{"type":"minecraft:add","value":{"type":"minecraft:linear","base":1.0,"per_level_above_first":0.5}}}]}}),
            ),
            (
                "minecraft:smite",
                json!({"anvil_cost":2,"exclusive_set":"#minecraft:exclusive_set/damage","max_cost":{"base":25,"per_level_above_first":8},"max_level":5,"min_cost":{"base":5,"per_level_above_first":8},"primary_items":"#minecraft:enchantable/melee_weapon","supported_items":"#minecraft:enchantable/weapon","weight":5,"effects":{"minecraft:damage":[{"effect":{"type":"minecraft:add","value":{"type":"minecraft:linear","base":2.5,"per_level_above_first":2.5}},"requirements":{"type":"minecraft:entity_properties","entity":"this","predicate":{"minecraft:entity_type":"#minecraft:sensitive_to_smite"}}}]}}),
            ),
            (
                "minecraft:unbreaking",
                json!({"anvil_cost":2,"max_cost":{"base":55,"per_level_above_first":8},"max_level":3,"min_cost":{"base":5,"per_level_above_first":8},"supported_items":"#minecraft:enchantable/durability","weight":5,"effects":{"minecraft:item_damage":[{"effect":{"type":"minecraft:remove_binomial","chance":{"type":"minecraft:fraction","denominator":{"type":"minecraft:linear","base":2.0,"per_level_above_first":1.0},"numerator":{"type":"minecraft:linear","base":1.0,"per_level_above_first":1.0}}}}]}}),
            ),
            (
                "minecraft:mending",
                json!({"anvil_cost":4,"max_cost":{"base":75,"per_level_above_first":25},"max_level":1,"min_cost":{"base":25,"per_level_above_first":25},"supported_items":"#minecraft:enchantable/durability","weight":2}),
            ),
            (
                "minecraft:feather_falling",
                json!({"anvil_cost":2,"max_cost":{"base":11,"per_level_above_first":6},"max_level":4,"min_cost":{"base":5,"per_level_above_first":6},"supported_items":"#minecraft:enchantable/foot_armor","weight":5,"effects":{"minecraft:damage_protection":[{"effect":{"type":"minecraft:add","value":{"type":"minecraft:linear","base":3.0,"per_level_above_first":3.0}},"requirements":{"type":"minecraft:damage_source_properties","predicate":{"tags":[{"expected":true,"id":"#minecraft:is_fall"},{"expected":false,"id":"#minecraft:bypasses_invulnerability"}]}}}]}}),
            ),
            (
                "minecraft:binding_curse",
                json!({"anvil_cost":8,"description":{"translate":"enchantment.minecraft.binding_curse"},"effects":{"minecraft:prevent_armor_change":{}},"max_cost":{"base":50,"per_level_above_first":0},"max_level":1,"min_cost":{"base":25,"per_level_above_first":0},"slots":["armor"],"supported_items":"#minecraft:enchantable/equippable","weight":1}),
            ),
            // A data pack's own enchantment with Curse of Binding's effect under another id.
            (
                "test:clinging",
                json!({"anvil_cost":8,"description":"Clinging","effects":{"minecraft:prevent_armor_change":{}},"max_cost":{"base":50,"per_level_above_first":0},"max_level":1,"min_cost":{"base":25,"per_level_above_first":0},"slots":["armor"],"supported_items":"#minecraft:enchantable/equippable","weight":1}),
            ),
        ];
        let list: Vec<Enchantment> = defs
            .iter()
            .map(|(id, v)| Enchantment {
                id: Arc::from(*id),
                description: id.trim_start_matches("minecraft:").into(),
                description_key: v["description"]["translate"].as_str().unwrap_or("").into(),
                description_text: description_component(id, &v["description"]),
                max_level: v["max_level"].as_u64().unwrap() as u32,
                min_level: v["min_level"].as_u64().unwrap_or(1) as u32,
                weight: v["weight"].as_u64().unwrap() as u32,
                anvil_cost: v["anvil_cost"].as_u64().unwrap() as u32,
                min_cost: Cost::parse(&v["min_cost"]),
                max_cost: Cost::parse(&v["max_cost"]),
                supported: string_list(&v["supported_items"]),
                primary: v.get("primary_items").map(string_list),
                exclusive: if v["exclusive_set"].is_null() {
                    HashSet::new()
                } else {
                    [
                        Arc::from("minecraft:sharpness"),
                        Arc::from("minecraft:smite"),
                    ]
                    .into_iter()
                    .collect()
                },
                slots: vec![],
                effects: v["effects"].clone(),
                native_post_attack: HashMap::new(),
            })
            .collect();
        let index = list
            .iter()
            .enumerate()
            .map(|(i, e)| (e.id.clone(), i))
            .collect();
        let pool: Vec<Arc<str>> = [
            "minecraft:feather_falling",
            "minecraft:sharpness",
            "minecraft:smite",
            "minecraft:unbreaking",
            "minecraft:mending",
        ]
        .iter()
        .map(|s| Arc::from(*s))
        .collect();
        let mut tags = HashMap::new();
        tags.insert(
            "minecraft:in_enchanting_table".to_owned(),
            pool[..4].to_vec(),
        );
        tags.insert(
            "minecraft:tooltip_order".to_owned(),
            vec![
                Arc::from("minecraft:sharpness"),
                Arc::from("minecraft:unbreaking"),
            ],
        );
        let mut entity_tags = HashMap::new();
        entity_tags.insert(
            "minecraft:sensitive_to_smite".to_owned(),
            ["minecraft:zombie".to_owned()].into_iter().collect(),
        );
        let mut damage_tags = HashMap::new();
        damage_tags.insert(
            "minecraft:is_fall".to_owned(),
            ["minecraft:fall".to_owned()].into_iter().collect(),
        );
        let mut props = HashMap::new();
        for (item, value) in [
            ("minecraft:diamond_sword", 10),
            ("minecraft:iron_sword", 14),
            ("minecraft:book", 1),
            ("minecraft:iron_boots", 9),
        ] {
            props.insert(
                Arc::from(item),
                ItemProps {
                    enchantable: value,
                    ..Default::default()
                },
            );
        }
        Enchantments {
            definitions: Default::default(),
            list,
            index,
            custom_damage: HashMap::new(),
            tags,
            entity_tags,
            damage_tags,
            props,
            lang: HashMap::new(),
            support_answers: Default::default(),
            primary_answers: Default::default(),
            providers: vanilla_providers(),
        }
    }
    pub fn sample_items() -> Items {
        let mut item_tags: HashMap<String, HashSet<String>> = HashMap::new();
        let swords = ["minecraft:diamond_sword", "minecraft:iron_sword"];
        for tag in [
            "enchantable/melee_weapon",
            "enchantable/sharp_weapon",
            "enchantable/weapon",
            "enchantable/durability",
        ] {
            item_tags.insert(
                format!("minecraft:{tag}"),
                swords.iter().map(|s| (*s).to_owned()).collect(),
            );
        }
        item_tags
            .get_mut("minecraft:enchantable/durability")
            .unwrap()
            .insert("minecraft:iron_boots".into());
        item_tags.insert(
            "minecraft:enchantable/foot_armor".into(),
            ["minecraft:iron_boots".to_owned()].into_iter().collect(),
        );
        Items::for_tests(item_tags)
    }

    #[test]
    fn level_based_values() {
        assert_eq!(
            level_value(
                &json!({"type":"minecraft:linear","base":1.0,"per_level_above_first":0.5}),
                5
            ),
            3.0
        );
        assert_eq!(
            level_value(&json!({"type":"minecraft:levels_squared","added":1.0}), 3),
            10.0
        );
        // `Registry.byNameCodec`: a type without a namespace is `minecraft`'s.
        assert_eq!(
            level_value(&json!({"type":"levels_squared","added":1.0}), 3),
            10.0
        );
        assert_eq!(
            level_value(
                &json!({"type":"minecraft:fraction","numerator":{"type":"minecraft:linear","base":1.0,"per_level_above_first":1.0},"denominator":{"type":"minecraft:linear","base":2.0,"per_level_above_first":1.0}}),
                3
            ),
            0.75
        );
        assert_eq!(level_name(4), "IV");
        assert_eq!(
            Cost {
                base: 1,
                per_level: 11
            }
            .calculate(5),
            45
        );
    }

    #[test]
    fn enchanting_cost_matches_vanilla_formula() {
        let e = sample();
        // Replays EnchantmentHelper.getEnchantmentCost draws by hand.
        for seed in [0i64, 1, 42, -7, 123456] {
            for bookcases in [0, 5, 15, 20] {
                let mut a = LegacyRandom::new(seed);
                let mut b = LegacyRandom::new(seed);
                let costs: Vec<i32> = (0..3)
                    .map(|slot| {
                        e.enchantment_cost(&mut a, slot, bookcases, "minecraft:diamond_sword")
                    })
                    .collect();
                let bc = bookcases.min(15);
                let expect: Vec<i32> = (0..3)
                    .map(|slot| {
                        let s = b.next_int_bound(8).unwrap()
                            + 1
                            + (bc >> 1)
                            + b.next_int_bound(bc + 1).unwrap();
                        match slot {
                            0 => (s / 3).max(1),
                            1 => s * 2 / 3 + 1,
                            _ => s.max(bc * 2),
                        }
                    })
                    .collect();
                assert_eq!(costs, expect);
                assert!(costs[2] <= 30);
            }
        }
        assert_eq!(
            e.enchantment_cost(&mut LegacyRandom::new(0), 0, 15, "minecraft:stick"),
            0
        );
    }

    #[test]
    fn selection_respects_costs_and_exclusivity() {
        let e = sample();
        let items = sample_items();
        let pool = e.tag("minecraft:in_enchanting_table").to_vec();
        for seed in 0..200 {
            let mut r = LegacyRandom::new(seed);
            let picked = e.select(
                &items,
                &mut r,
                &ItemStack::new("minecraft:diamond_sword", 1),
                30,
                &pool,
            );
            assert!(!picked.is_empty());
            let has = |id: &str| picked.iter().any(|(p, _)| &**p == id);
            assert!(
                !(has("minecraft:sharpness") && has("minecraft:smite")),
                "{picked:?}"
            );
            assert!(!has("minecraft:feather_falling"));
            for (id, l) in &picked {
                assert!(*l >= 1 && *l <= e.get(id).unwrap().max_level);
            }
        }
        // Books accept every enchantment in the pool.
        let mut r = LegacyRandom::new(3);
        let available = e.available_results(&items, 20, "minecraft:book", &pool);
        assert!(
            available
                .iter()
                .any(|(id, _)| &**id == "minecraft:feather_falling")
        );
        assert!(
            e.select(
                &items,
                &mut r,
                &ItemStack::new("minecraft:stick", 1),
                30,
                &pool
            )
            .is_empty()
        );
    }

    #[test]
    fn a_value_without_a_target_leaves_out_every_effect_that_asks_for_one() {
        let zombie = json!({"type":"minecraft:entity_properties","entity":"this",
            "predicate":{"minecraft:entity_type":"minecraft:zombie"}});
        let not_fire = json!({"type":"minecraft:damage_source_properties",
            "predicate":{"tags":[{"id":"#minecraft:is_fire","expected":false}]}});
        let always = json!({"type":"minecraft:random_chance","chance":1.0});
        let add = |value: f32, requirements: Value| json!({"effect":{"type":"minecraft:add","value":value},"requirements":requirements});
        let definition = json!({"effects":{"minecraft:damage":[
            {"effect":{"type":"minecraft:add","value":1.0}},
            add(2.0, always.clone()),
            add(4.0, json!({"type":"minecraft:inverted","term":zombie})),
            add(8.0, not_fire.clone()),
            add(16.0, json!({"type":"minecraft:all_of","terms":[always, not_fire]})),
            {"effect":{"type":"minecraft:multiply","factor":2.0}},
        ]}});
        let enchantments = Enchantments::default()
            .with_entries([("test:mixed", &definition)])
            .unwrap()
            .unwrap();
        let mut sword = ItemStack::new("minecraft:diamond_sword", 1);
        sword.enchant("test:mixed", 1);
        let mut random = LegacyRandom::new(1);
        assert_eq!(
            enchantments.modify_value_without_target(&sword, "minecraft:damage", &mut random, 7.0),
            20.0,
            "(7 + 1 + 2) * 2"
        );
    }

    #[test]
    fn value_effects_and_requirements() {
        let e = sample();
        let items = sample_items();
        let mut sword = ItemStack::new("minecraft:diamond_sword", 1);
        sword.enchant("minecraft:sharpness", 5);
        let mut r = LegacyRandom::new(1);
        let ctx = EffectContext {
            items: Some(&items),
            this: Some("minecraft:zombie"),
            ..Default::default()
        };
        assert_eq!(
            e.modify_value(Some(&sword), "minecraft:damage", &ctx, &mut r, 0.0),
            3.0
        );
        let mut smite = ItemStack::new("minecraft:diamond_sword", 1);
        smite.enchant("minecraft:smite", 2);
        assert_eq!(
            e.modify_value(Some(&smite), "minecraft:damage", &ctx, &mut r, 0.0),
            5.0
        );
        let pig = EffectContext {
            this: Some("minecraft:pig"),
            ..ctx
        };
        assert_eq!(
            e.modify_value(Some(&smite), "minecraft:damage", &pig, &mut r, 0.0),
            0.0
        );
        let mut boots = ItemStack::new("minecraft:iron_boots", 1);
        boots.enchant("minecraft:feather_falling", 4);
        let fall = EffectContext {
            damage_type: Some("minecraft:fall"),
            ..Default::default()
        };
        assert_eq!(
            e.modify_value(
                Some(&boots),
                "minecraft:damage_protection",
                &fall,
                &mut r,
                0.0
            ),
            12.0
        );
        let lava = EffectContext {
            damage_type: Some("minecraft:lava"),
            ..Default::default()
        };
        assert_eq!(
            e.modify_value(
                Some(&boots),
                "minecraft:damage_protection",
                &lava,
                &mut r,
                0.0
            ),
            0.0
        );
        // Unbreaking III keeps about 1/4 of durability hits.
        let mut tool = ItemStack::new("minecraft:diamond_sword", 1);
        tool.enchant("minecraft:unbreaking", 3);
        let kept: f32 = (0..4000)
            .map(|_| e.modify_value(Some(&tool), "minecraft:item_damage", &ctx, &mut r, 1.0))
            .sum();
        assert!((800.0..1200.0).contains(&kept), "{kept}");
    }

    /// `LocationCheck.test` in enchantment requirements tests the predicate
    /// at ORIGIN (the entity's position): a position bound holds inside it
    /// and fails outside, an offset shifts the tested point, and no origin
    /// fails. A field the place did not capture (here: dimension) fails.
    #[test]
    fn location_check_tests_against_the_context_origin() {
        let e = sample();
        let mut r = LegacyRandom::new(1);
        let check = |offset_x: i64| {
            json!({"type":"minecraft:location_check","offsetX":offset_x,
                   "predicate":{"position":{"x":{"min":10.0,"max":20.0}}}})
        };
        let at = |origin: Option<[f64; 3]>| EffectContext {
            origin,
            ..Default::default()
        };
        assert!(e.condition(&check(0), 1, &at(Some([15.0, 64.0, 0.0])), &mut r));
        assert!(!e.condition(&check(0), 1, &at(Some([25.0, 64.0, 0.0])), &mut r));
        // The offset moves the tested point off the origin.
        assert!(e.condition(&check(15), 1, &at(Some([5.0, 64.0, 0.0])), &mut r));
        assert!(!e.condition(&check(0), 1, &at(None), &mut r));
        let dimension = json!({"type":"minecraft:location_check",
            "predicate":{"dimension":"minecraft:overworld"}});
        assert!(!e.condition(&dimension, 1, &at(Some([15.0, 64.0, 0.0])), &mut r));
        // An origin-only context captured no fluid: a fluid predicate
        // naming the empty fluid fails there (uncaptured is not empty),
        // while a place that captured the empty fluid matches it.
        let empty_fluid = json!({"type":"minecraft:location_check",
            "predicate":{"fluid":{"fluids":"minecraft:empty"}}});
        assert!(
            !e.condition(&empty_fluid, 1, &at(Some([15.0, 64.0, 0.0])), &mut r),
            "origin-only context must not match the empty fluid"
        );
        let captured_empty = horizon_world::loot::LootPlace {
            origin: Some([15.0, 64.0, 0.0]),
            fluid: Some("minecraft:empty".to_owned()),
            fluid_captured: true,
            ..Default::default()
        };
        let in_place = EffectContext {
            origin: Some([15.0, 64.0, 0.0]),
            place: Some(&captured_empty),
            ..Default::default()
        };
        assert!(e.condition(&empty_fluid, 1, &in_place, &mut r));
    }

    #[test]
    fn environment_chance_reads_the_effects_place() {
        use horizon_world::{
            environment_attributes::AttributeMap,
            environment_system::Builder,
            loot::{LootEnvironment, LootLevel, LootPlace},
        };
        let condition = json!({"type":"minecraft:random_chance", "chance":{
            "type":"minecraft:environment_attribute", "attribute":"visual/star_brightness"
        }});
        let enchantments = sample();
        for (brightness, passes) in [(0.0, false), (1.0, true)] {
            let biome = AttributeMap::parse(&json!({"visual/star_brightness":brightness})).unwrap();
            let mut system = Builder::default();
            system.biome_layer([&biome]);
            let place = LootPlace {
                origin: Some([8.5, 70.0, -1.0]),
                level: Some(LootLevel {
                    float_providers: std::collections::HashMap::from([(
                        "p:chance".to_owned(),
                        json!({
                            "type":"mul", "inputs":[1.0,condition["chance"]]
                        }),
                    )])
                    .into(),
                    environment: Some(LootEnvironment {
                        system: system.build().into(),
                        biome: Some(biome),
                        weather: (0.0, 0.0),
                        held_time: None,
                    }),
                    ..Default::default()
                }),
                ..Default::default()
            };
            let context = EffectContext {
                place: Some(&place),
                ..Default::default()
            };
            assert_eq!(
                enchantments.condition(&condition, 1, &context, &mut LegacyRandom::new(1)),
                passes
            );
            let named = json!({"type":"random_chance","chance":"p:chance"});
            assert_eq!(
                enchantments.condition(&named, 1, &context, &mut LegacyRandom::new(1)),
                passes
            );
        }
    }

    /// A `damage_protection` effect gated on `location_check` fires only
    /// where the wearer's ORIGIN satisfies it: the entity-filtered value
    /// path carries the origin through to the requirement.
    #[test]
    fn entity_filtered_effects_fire_at_their_origin() {
        let def = json!({
            "description":{"translate":"enchantment.minecraft.protection"},
            "effects":{"minecraft:damage_protection":[{
                "effect":{"type":"minecraft:add","value":3},
                "requirements":{"type":"minecraft:location_check",
                    "predicate":{"position":{"y":{"min":60.0}}}}
            }]},
            "slots":["armor"],"supported_items":"#minecraft:enchantable/armor"
        });
        let e = Enchantments::default()
            .with_entries([("minecraft:protection", &def)])
            .unwrap()
            .unwrap();
        let mut boots = ItemStack::new("minecraft:iron_boots", 1);
        boots.enchant("minecraft:protection", 1);
        let mut r = LegacyRandom::new(1);
        let high = EffectContext {
            origin: Some([0.0, 64.0, 0.0]),
            ..Default::default()
        };
        let low = EffectContext {
            origin: Some([0.0, 0.0, 0.0]),
            ..Default::default()
        };
        assert_eq!(
            e.modify_value(
                Some(&boots),
                "minecraft:damage_protection",
                &high,
                &mut r,
                0.0
            ),
            3.0
        );
        assert_eq!(
            e.modify_value(
                Some(&boots),
                "minecraft:damage_protection",
                &low,
                &mut r,
                0.0
            ),
            0.0
        );
        assert_eq!(
            e.modify_value(
                Some(&boots),
                "minecraft:damage_protection",
                &EffectContext::default(),
                &mut r,
                0.0
            ),
            0.0
        );
    }

    #[test]
    fn names_and_tooltip_order() {
        let e = sample();
        assert_eq!(e.full_name("minecraft:mending", 1).0, "mending");
        assert_eq!(e.full_name("minecraft:sharpness", 1).0, "sharpness I");
        // PvP & HUD's numbers: any level, past vanilla's numerals too; a one-level
        // enchantment still has none.
        let number = |id, level| e.full_name_with(None, id, level, true).0;
        assert_eq!(number("minecraft:sharpness", 5), "sharpness 5");
        assert_eq!(number("minecraft:sharpness", 255), "sharpness 255");
        assert_eq!(number("minecraft:mending", 1), "mending");
        let levels = vec![
            (Arc::from("minecraft:unbreaking"), 3),
            (Arc::from("minecraft:mending"), 1),
            (Arc::from("minecraft:sharpness"), 2),
        ];
        let lines: Vec<String> = e.tooltip(&levels).into_iter().map(|l| l.0).collect();
        assert_eq!(lines, ["sharpness II", "unbreaking III", "mending"]);
        assert!(!e.compatible("minecraft:sharpness", "minecraft:smite"));
        assert!(e.compatible("minecraft:sharpness", "minecraft:unbreaking"));
    }

    #[test]
    fn high_enchantment_names_keep_the_untranslated_key() {
        let mut e = sample();
        assert_eq!(
            e.full_name_in(None, "minecraft:sharpness", 255).0,
            "sharpness enchantment.level.255"
        );
        // A pack may supply names beyond vanilla's I through X, including
        // the English fallback used when no client language is loaded.
        e.lang.insert("enchantment.level.11".into(), "XI".into());
        assert_eq!(
            e.full_name_in(None, "minecraft:sharpness", 11).0,
            "sharpness XI"
        );
    }

    /// A server's data-pack enchantment the game lacks is named by the
    /// `description` it sent (`Enchantment.getFullname`), with the level
    /// numeral unless both the level and the maximum are 1.
    #[test]
    fn synced_entries_name_themselves() {
        let e = sample();
        assert_eq!(e.full_name("enchex:drill", 2).0, "enchex:drill II");
        let drill = json!({"description":{"text":"Drill"},"max_level":3,"supported_items":"#minecraft:enchantable/mining"});
        let hex = json!({"description":"Hex","max_level":1});
        let synced = e
            .with_entries([("enchex:drill", &drill), ("enchex:hex", &hex)])
            .unwrap()
            .unwrap();
        assert_eq!(synced.full_name("enchex:drill", 2).0, "Drill II");
        assert_eq!(synced.full_name("enchex:drill", 1).0, "Drill I");
        assert_eq!(synced.full_name("enchex:hex", 1).0, "Hex");
        assert_eq!(synced.full_name("minecraft:sharpness", 1).0, "sharpness I");
        assert_eq!(synced.list.len(), e.list.len() + 2);
        assert!(e.with_entries([]).unwrap().is_none());
    }

    #[test]
    fn synced_definitions_replace_local_enchantments_only_for_that_server() {
        let local = sample();
        let id = "minecraft:sharpness";
        let other = json!({"description":"Keen", "max_level":10, "anvil_cost":2});
        let synced = local.with_entries([(id, &other)]).unwrap().unwrap();
        assert_eq!(synced.get(id).unwrap().max_level, 10);
        assert_eq!(synced.get(id).unwrap().anvil_cost, 2);
        assert_eq!(synced.full_name(id, 1).0, "Keen I");
        assert_eq!(synced.list.len(), local.list.len());
        assert_eq!(local.get(id).unwrap().max_level, 5);
        assert_eq!(local.full_name(id, 1).0, "sharpness I");
    }

    #[test]
    fn synced_overrides_bind_exclusive_sets_to_server_tags() {
        let local = sample();
        let server_tag = "horizon:enchantment/minecraft/sharpness/exclusive_set";
        let sharpness = json!({
            "description": "Sharpness",
            "max_level": 10,
            "exclusive_set": format!("#{server_tag}"),
        });
        let smite = json!({"description": "Smite", "max_level": 5});
        let server_tags =
            HashMap::from([(server_tag.to_owned(), vec![Arc::from("minecraft:smite")])]);
        let synced = local
            .with_entries_and_tags(
                [
                    ("minecraft:sharpness", &sharpness),
                    ("minecraft:smite", &smite),
                ],
                Some(server_tags),
            )
            .unwrap()
            .unwrap();
        assert!(!synced.compatible("minecraft:sharpness", "minecraft:smite"));
        assert!(synced.compatible("minecraft:sharpness", "minecraft:unbreaking"));
        assert!(!synced.in_tag("minecraft:curse", "minecraft:sharpness"));

        // Without the server tag entry, the same override leaves the pair compatible.
        let cleared = local
            .with_entries_and_tags(
                [
                    ("minecraft:sharpness", &sharpness),
                    ("minecraft:smite", &smite),
                ],
                Some(HashMap::new()),
            )
            .unwrap()
            .unwrap();
        assert!(cleared.compatible("minecraft:sharpness", "minecraft:smite"));
    }

    #[test]
    fn invalid_override_for_known_id_keeps_local_definition() {
        let mut local = sample();
        local
            .custom_damage
            .insert(Arc::from("minecraft:sharpness"), vec![]);
        let invalid = json!({"exclusive_set": {"type": "neoforge:any"}});
        let valid = json!({"description": "Smite II", "max_level": 7});
        assert!(
            local
                .with_entries([("minecraft:sharpness", &invalid)])
                .unwrap()
                .is_none()
        );

        let synced = local
            .with_entries([
                ("minecraft:sharpness", &invalid),
                ("minecraft:smite", &valid),
            ])
            .unwrap()
            .unwrap();
        assert_eq!(synced.get("minecraft:sharpness").unwrap().max_level, 5);
        assert!(synced.custom_damage.contains_key("minecraft:sharpness"));
        assert_eq!(synced.get("minecraft:smite").unwrap().max_level, 7);

        let unknown = local.with_entries([("example:invalid", &invalid)]);
        assert!(unknown.is_err());
    }

    /// The enchantment's name and its level come from the selected language,
    /// with the English name loaded above as the fallback.
    #[test]
    fn names_follow_the_language() {
        struct Mem(HashMap<String, Vec<u8>>);
        impl horizon_client_core::lang::ResourceSource for Mem {
            fn read(&self, path: &str) -> Option<Vec<u8>> {
                self.0.get(path).cloned()
            }
        }
        let ru = Mem(HashMap::from([(
            "assets/minecraft/lang/ru_ru.json".to_owned(),
            r#"{"enchantment.minecraft.sharpness":"Острота","enchantment.level.5":"V"}"#
                .as_bytes()
                .to_vec(),
        )]));
        let ru = horizon_client_core::lang::Language::load(&[&ru], "ru_ru");
        let e = sample();
        assert_eq!(
            e.full_name_in(Some(&ru), "minecraft:sharpness", 5).0,
            "Острота V"
        );
        // mending carries no key in the fixture: the English name stays.
        assert_eq!(
            e.full_name_in(Some(&ru), "minecraft:mending", 1).0,
            "mending"
        );
    }
}

#[cfg(test)]
mod ignite_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn false_conditions_do_not_suppress_enchantment_tag_operations() {
        let root = std::env::temp_dir().join(format!(
            "horizon-enchantment-tag-conditions-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(root.join("data/minecraft/tags/enchantment")).unwrap();
        let registry = root.join("data/minecraft/enchantment");
        std::fs::create_dir_all(&registry).unwrap();
        for name in ["sharpness", "smite"] {
            std::fs::write(registry.join(format!("{name}.json")), "{}").unwrap();
        }
        std::fs::write(root.join("items.json"), "{}").unwrap();
        std::fs::write(root.join("data/minecraft/tags/enchantment/conditional.json"), json!({"neoforge:conditions":[{"type":"neoforge:false"}],"values":["minecraft:sharpness"]}).to_string()).unwrap();
        let files = vec![("tags/minecraft:enchantment/conditional".into(), vec![json!({"neoforge:conditions":[{"type":"neoforge:false"}],"values":["minecraft:smite"],"remove":["minecraft:sharpness"]}).to_string().into_bytes()])];
        let defaults = horizon_world::item_defaults::read(&root).unwrap();
        let base = Enchantments::load(&root, &defaults).unwrap();
        assert_eq!(
            base.tag("minecraft:conditional")
                .iter()
                .map(|id| id.as_ref())
                .collect::<Vec<_>>(),
            ["minecraft:sharpness"]
        );
        let loaded = Enchantments::load_with(
            &root,
            &horizon_world::loot::PackOverlay::new(&files),
            &defaults,
        )
        .unwrap();
        assert_eq!(
            loaded
                .tag("minecraft:conditional")
                .iter()
                .map(|id| id.as_ref())
                .collect::<Vec<_>>(),
            ["minecraft:smite"]
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    /// Fire Aspect as the data pack has it: 4 seconds per level.
    fn registry() -> Enchantments {
        let fire_aspect = Enchantment {
            native_post_attack: HashMap::new(),
            id: Arc::from("minecraft:fire_aspect"),
            description: "fire_aspect".into(),
            description_key: String::new(),
            description_text: Text::literal("fire_aspect"),
            max_level: 2,
            min_level: 1,
            weight: 2,
            anvil_cost: 4,
            min_cost: Cost::parse(&json!({"base":10,"per_level_above_first":20})),
            max_cost: Cost::parse(&json!({"base":60,"per_level_above_first":20})),
            supported: vec![],
            primary: None,
            exclusive: HashSet::new(),
            slots: vec![],
            effects: json!({"minecraft:post_attack":[{"effect":{"type":"minecraft:ignite","duration":{"type":"minecraft:linear","base":4.0,"per_level_above_first":4.0}},"enchanted":"attacker","affected":"victim"}]}),
        };
        let index = [(fire_aspect.id.clone(), 0)].into_iter().collect();
        Enchantments {
            list: vec![fire_aspect],
            index,
            ..Default::default()
        }
    }

    /// `ScaleExponentially`: the value times base to the power exponent, each by level.
    #[test]
    fn an_exponential_effect_scales_by_a_power() {
        let effect = json!({"type": "minecraft:exponential", "base": 0.5, "exponent":
            {"type": "minecraft:linear", "base": 1.0, "per_level_above_first": 1.0}});
        let mut random = LegacyRandom::new(0);
        assert_eq!(apply_value_effect(&effect, 1, &mut random, 12.0), 6.0);
        assert_eq!(apply_value_effect(&effect, 3, &mut random, 12.0), 1.5);
        assert_eq!(value_effect_bounds(&effect, 2, (4.0, 8.0)), (1.0, 2.0));
    }

    /// `EnchantmentHelper.enchantItemFromProvider`: a `single` provider
    /// upgrades its enchantment clamped to the definition's level range
    /// without drawing random, and vanilla's code-registered providers
    /// read their shipped levels.
    #[test]
    fn providers_enchant_and_clamp_like_vanilla() {
        use horizon_world::worldgen::value_provider::IntProvider;
        let definition = |id: &str, min_level, max_level| Enchantment {
            id: Arc::from(id),
            description: id.into(),
            description_key: String::new(),
            description_text: Text::literal(id),
            max_level,
            min_level,
            weight: 1,
            anvil_cost: 1,
            min_cost: Cost::parse(&json!({"base":1,"per_level_above_first":0})),
            max_cost: Cost::parse(&json!({"base":50,"per_level_above_first":0})),
            supported: vec![],
            primary: None,
            exclusive: HashSet::new(),
            slots: vec![],
            effects: json!({}),
            native_post_attack: HashMap::new(),
        };
        let mut registry_hold = Enchantments {
            list: vec![
                definition("minecraft:piercing", 1, 4),
                definition("minecraft:sharpness", 2, 5),
            ],
            ..Default::default()
        };
        registry_hold.index = registry_hold
            .list
            .iter()
            .enumerate()
            .map(|(i, e)| (e.id.clone(), i))
            .collect();
        let items = Items::for_tests(Default::default());
        let crossbow = ItemStack::new("minecraft:crossbow", 1);
        let mut random = LegacyRandom::new(42);
        let picked = registry_hold.enchant_from_provider(
            &items,
            "minecraft:pillager_spawn_crossbow",
            &mut random,
            &crossbow,
            1.0,
        );
        assert_eq!(picked, vec![(Arc::from("minecraft:piercing"), 1)]);
        assert_eq!(
            format!("{random:?}"),
            format!("{:?}", LegacyRandom::new(42)),
            "a constant level draws nothing"
        );

        // A data pack's `single` at level 9 over a max-5 definition, and at
        // level 1 under a min-2 definition, both clamp to the range.
        registry_hold.providers.insert(
            "test:over".into(),
            EnchantmentProvider::Single {
                enchantment: Arc::from("minecraft:sharpness"),
                level: IntProvider::Constant(9),
            },
        );
        registry_hold.providers.insert(
            "test:under".into(),
            EnchantmentProvider::Single {
                enchantment: Arc::from("minecraft:sharpness"),
                level: IntProvider::Constant(1),
            },
        );
        let axe = ItemStack::new("minecraft:iron_axe", 1);
        assert_eq!(
            registry_hold.enchant_from_provider(&items, "test:over", &mut random, &axe, 1.0),
            vec![(Arc::from("minecraft:sharpness"), 5)]
        );
        assert_eq!(
            registry_hold.enchant_from_provider(&items, "test:under", &mut random, &axe, 1.0),
            vec![(Arc::from("minecraft:sharpness"), 2)]
        );
        // A negative sample takes the minimum too (`Mth.clamp` on the signed
        // value), never the maximum through an unsigned wrap.
        registry_hold.providers.insert(
            "test:negative".into(),
            EnchantmentProvider::Single {
                enchantment: Arc::from("minecraft:sharpness"),
                level: IntProvider::Constant(-3),
            },
        );
        assert_eq!(
            registry_hold.enchant_from_provider(&items, "test:negative", &mut random, &axe, 1.0),
            vec![(Arc::from("minecraft:sharpness"), 2)]
        );
        assert!(
            registry_hold
                .enchant_from_provider(&items, "test:missing", &mut random, &axe, 1.0)
                .is_empty()
        );
    }

    #[test]
    fn weight_totals_enchantments() {
        for weights in [
            [0, 0, 0],
            [1, 2, 3],
            [7, 0, 11],
            [i32::MAX as u32; 3],
            [u32::MAX; 3],
        ] {
            let mut reg = registry();
            let template = reg.list[0].clone();
            reg.list.clear();
            reg.index.clear();
            let mut list = vec![];
            for (i, weight) in weights.into_iter().enumerate() {
                let mut e = template.clone();
                e.id = Arc::from(format!("test:{i}"));
                e.weight = weight;
                list.push((e.id.clone(), 1));
                reg.index.insert(e.id.clone(), i);
                reg.list.push(e);
            }
            let total: i64 = weights.iter().map(|&w| i64::from(w)).sum();
            for seed in 0..64 {
                // `WeightedRandom`: a long total over i32::MAX (or a
                // negative one) throws before drawing -- zero draws.
                let mut expected = LegacyRandom::new(seed);
                let pick = if total < 0 || total > i64::from(i32::MAX) {
                    Err(InvalidBound)
                } else if total == 0 {
                    Ok(None)
                } else {
                    let mut at = i64::from(expected.next_int_bound(total as i32).unwrap());
                    Ok(weights
                        .iter()
                        .position(|&w| {
                            at -= i64::from(w);
                            at < 0
                        })
                        .map(|i| list[i].clone()))
                };
                let mut random = LegacyRandom::new(seed);
                assert_eq!(
                    reg.weighted(&mut random, &list),
                    pick,
                    "{weights:?} seed {seed}"
                );
                assert_eq!(
                    random.next_long(),
                    expected.next_long(),
                    "{weights:?} seed {seed}"
                );
            }
            assert_eq!(reg.weighted(&mut LegacyRandom::new(0), &[]), Ok(None));
        }
    }

    #[test]
    fn fire_aspect_ignites_for_four_seconds_a_level() {
        let reg = registry();
        let mut random = LegacyRandom::new(0);
        let ctx = EffectContext {
            this: Some("minecraft:player"),
            ..Default::default()
        };
        let mut fire = |level| {
            let held = [(Arc::from("minecraft:fire_aspect"), level)];
            reg.ignite_seconds(&held, &ctx, &mut random)
        };
        assert_eq!(fire(1) * 20.0, 80.0);
        assert_eq!(fire(2) * 20.0, 160.0);
        assert_eq!(reg.ignite_seconds(&[], &ctx, &mut random), 0.0);
    }
}

#[cfg(test)]
#[path = "enchant_lang_tests.rs"]
mod lang_tests;

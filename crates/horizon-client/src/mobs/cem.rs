//! OptiFine custom entity models over Horizon's mob model layers: `optifine/cem/<name>.jem` (or
//! `cem/<name>/<name>.jem`, and Entity Model Features' `emf/cem/`, which wins) maps to one layer
//! (`zombie.jem` to `zombie#main`, `sheep_wool.jem` to `sheep#wool`), its parts to the layer's
//! vanilla parts, and its boxes join or replace theirs. Since 26.1 babies have their own
//! meshes, so EMF only shares files through explicit layer fallbacks (see [`FALLBACKS`]).
//!
//! An armour model (`zombie_outer_armor`, `zombie_inner_armor`) reshapes the layers 26.3 draws a
//! humanoid's equipment on: the outer one its helmet, chestplate and boots, the inner one its
//! leggings.
//!
//! Random models: a `.properties` beside the `.jem` (`creeper.properties`) holds OptiFine's
//! `models.<n>` rules, which pick one of the numbered files beside it for each mob (1 is
//! `creeper.jem`, 2 `creeper2.jem`), as random textures pick a texture: when the mob is first
//! seen, from its UUID and surroundings ([`super::random_textures::choose`]). Each variant is a
//! layer of its own; [`CemModels::layer_of`] draws the one the mob picked.
//!
//! Built when the packs load; a mob's draw only swaps the layer's part tree. Without CEM files
//! or old mob textures ([`LEGACY`]) every model stays vanilla's, and a file no layer uses isn't parsed.
//!
//! The seam with random entity textures (ETF): a `.jem`'s own `texture` replaces the layer's
//! vanilla texture name, and the random texture lookup then gets that name. Variants without
//! rules (`green2.png` beside `green.png`) follow it; a `.properties` with rules for it is not
//! matched yet, because the random-texture picks are made for the vanilla names. That half
//! belongs with random textures. The `.jem` texture paints the layer the file is for, not the overlays drawn on that layer's model (a wolf's
//! collar, a spider's eyes, the cracks on a wolf's armour): those keep their textures over the
//! new geometry.

use super::{Mob, MobType, Part, Polygon, Species};
use horizon_assets::resource_source::ResourceSource;
use horizon_optifine::cem::{
    files::{atlas_name, jem_files, load_jem},
    model::{Bone, EntityModel, MAX_BYTES},
};
use horizon_optifine::properties::Properties;
use horizon_optifine::random::{MAX_INDEX, Rules};
use std::{
    collections::{BTreeMap, HashMap},
    sync::Arc,
};

/// The CEM models of the enabled packs, by model layer (`zombie#main`).
#[derive(Default)]
pub struct CemModels {
    layers: HashMap<String, CemLayer>,
}

/// A model layer as a `.jem` reshapes it, or as a pack's pre-1.21.5 mob texture needs it.
pub struct CemLayer {
    pub model: Arc<Part>,
    /// The `.jem`'s animations, run after the vanilla animation.
    pub animation: Option<super::cem_anim::Animation>,
    /// The atlas name of the `.jem`'s texture (`entity/zombie/zombie_green`), drawn instead of
    /// the layer's vanilla texture.
    pub texture: Option<String>,
    /// The `attachments` the pack's bones declare, by the bone's `cem#<n>` name: the item
    /// anchors a renderer looks up (`right_handheld_item`, `left_handheld_item`, `fox_item`).
    pub anchors: Vec<(String, String, [f32; 3])>,
    /// The bones that name a `texture` of their own, by their `cem#<n>` name, with the
    /// atlas name of that texture: each draws it, and so do the bones below it up to one
    /// naming another (EMF's `textureOverride`).
    pub part_textures: Vec<(String, String)>,
    /// Whether this is another layer's `.jem` taken for its geometry only (the cat's collar
    /// from `cat`): an overlay on that model, which keeps the layer's own texture and leaves
    /// the bones with a texture of their own out.
    pub borrowed: bool,
    /// The packs' pre-1.21.5 textures this layer paints with, by the vanilla texture they
    /// stand for without its climate ([`legacy_stem`]): `entity/cow/mooshroom_red`
    /// is drawn as `entity/cow/red_mooshroom`.
    legacy: Vec<(&'static str, &'static str)>,
    /// The `models.<n>` rules beside the `.jem` and the variants they pick (`creeper2.jem` as
    /// 2), lowest first; none without such rules.
    pub variants: Variants,
}

/// A layer's random models: the rules, and each variant file that loaded.
#[derive(Default)]
pub struct Variants {
    pub rules: Option<Arc<Rules>>,
    pub layers: Vec<(u32, CemLayer)>,
}

impl CemLayer {
    /// What this layer draws in place of the vanilla `texture`: the `.jem`'s own, or the old
    /// name of a texture 1.21.5 renamed when the packs paint this layer with it.
    pub fn texture_for(&self, texture: &str) -> Option<&str> {
        self.texture.as_deref().or_else(|| {
            let stem = legacy_stem(texture);
            self.legacy
                .iter()
                .find(|(new, _)| *new == stem)
                .map(|(_, old)| *old)
        })
    }
}

impl CemModels {
    /// The `.jem` files under `root` applied to the layers of `types`, and the layers the
    /// packs' pre-1.21.5 mob textures paint ([`LEGACY`]).
    pub fn load(root: &ResourceSource, types: &HashMap<String, Arc<MobType>>) -> Self {
        let files = jem_files(root);
        let (models, standing) = Self::from_files(root, &files, &vanilla_layers(types));
        set_rule_species(standing);
        models
    }

    /// `files` ([`jem_files`]) applied to the `vanilla` layers; also the species ids whose
    /// rules read the standing block, for the per-tick gate.
    fn from_files(
        root: &ResourceSource,
        files: &BTreeMap<String, Vec<String>>,
        vanilla: &HashMap<&str, (&Arc<Part>, &str)>,
    ) -> (Self, Vec<String>) {
        // The files each layer may take, best first: the first that parses wins. Every name of
        // the layer's own file in name order, then their fallbacks. Two names of one layer
        // (`llama_decor` and `trader_llama_decor` are both
        // `llama#decor`, `skeleton_horse_armor` and `zombie_horse_armor` both
        // `undead_horse_armor#main`) give it the first's, and the second's if the first is
        // broken; within one name, EMF's file before OptiFine's.
        let mut plan: HashMap<String, Vec<(usize, &str)>> = HashMap::new();
        for name in files.keys() {
            for key in layer_keys(name) {
                if vanilla.contains_key(mesh_key(&key)) {
                    // EMF slot files precede legacy outer/inner armour.
                    let priority =
                        if name.ends_with("_outer_armor") || name.ends_with("_inner_armor") {
                            2
                        } else {
                            0
                        };
                    plan.entry(key).or_default().push((priority, name));
                }
            }
        }
        for &key in vanilla.keys() {
            let slot = layer_suffix(key);
            if matches!(slot, "helmet" | "chestplate" | "leggings" | "boots")
                && files.contains_key(slot)
            {
                plan.entry(key.to_owned()).or_default().push((1, slot));
            }
        }
        for &(name, fallback) in FALLBACKS {
            let key = layer_key(name);
            if vanilla.contains_key(key.as_str()) && files.contains_key(fallback) {
                plan.entry(key).or_default().push((1, fallback));
            }
        }
        // Each file parsed once, when a layer first tries it.
        let mut parsed: HashMap<&str, Option<EntityModel>> = HashMap::new();
        let mut layers = HashMap::new();
        // The layers that took their own file (`pig.jem` for `pig#main`), for [`LEGACY`].
        let mut own = HashMap::new();
        // The species whose rules read the standing block, for the per-tick gate.
        let mut standing_species = Vec::new();
        for (key, mut candidates) in plan {
            candidates.sort_by_key(|&(depth, _)| depth);
            let found = candidates
                .iter()
                .flat_map(move |&(_, name)| {
                    files[name].iter().map(move |path| (name, path.as_str()))
                })
                .find(|&(_, path)| {
                    parsed
                        .entry(path)
                        .or_insert_with(|| load_jem(root, path))
                        .is_some()
                });
            let Some((name, path)) = found else {
                continue;
            };
            let Some(Some(jem)) = parsed.get(path) else {
                continue;
            };
            let (part, kind) = vanilla[mesh_key(&key)];
            // The random-model rules beside the `.jem` (same folder, same name) feed
            // `rule_index`: a grazing cow's `optifine/cem/cow.properties`.
            let rules = load_rules(root, path);
            if rules.iter().any(|r| !r.blocks.is_empty()) {
                standing_species.push(kind.to_owned());
            }
            let mut layer = CemLayer::build(part, jem, name, &rules);
            layer.variants =
                load_variants(root, path, |jem| CemLayer::build(part, jem, name, &rules));
            // A fallback onto another layer (the cat's collar from `cat`) takes the geometry
            // only: the layer keeps its own texture.
            let own_layers = layer_keys(name);
            if name != layer_suffix(&key)
                && !own_layers
                    .iter()
                    .any(|k| layer_suffix(k) == layer_suffix(&key))
            {
                layer.texture = None;
                layer.borrowed = true;
                for (_, variant) in &mut layer.variants.layers {
                    variant.texture = None;
                    variant.borrowed = true;
                }
            } else if key == layer_key(name) {
                own.insert(key.clone(), (name, path));
            }
            layers.insert(key, layer);
        }
        let own: HashMap<String, (&str, &str, &EntityModel)> = own
            .into_iter()
            .filter_map(|(key, (name, path))| {
                Some((key, (name, path, parsed.get(path)?.as_ref()?)))
            })
            .collect();
        for family in LEGACY {
            family.layers(root, vanilla, &own, &mut layers);
        }
        (Self { layers }, standing_species)
    }

    pub fn is_empty(&self) -> bool {
        self.layers.is_empty()
    }

    pub fn layer(&self, key: &str) -> Option<&CemLayer> {
        if self.layers.is_empty() {
            return None;
        }
        self.layers.get(key)
    }

    /// The layer `key` as `m` draws it: the random model variant it picked, or the file's own.
    pub fn layer_of(&self, key: &str, m: &Mob) -> Option<&CemLayer> {
        let key = self.climate_key(key, m);
        self.layer_picked(key, m.random_textures.model(key))
    }

    /// The chicken and pig renderers share one baby mesh across climates.
    /// EMF selects a separate file by registered variant when present.
    pub(super) fn climate_key<'a>(&self, key: &'a str, m: &Mob) -> &'a str {
        let specific = match (key, m.extra.variant) {
            ("chicken_baby#main", 1) => "warm_chicken_baby#main",
            ("chicken_baby#main", 2) => "cold_chicken_baby#main",
            ("pig_baby#main", 1) => "warm_pig_baby#main",
            ("pig_baby#main", 2) => "cold_pig_baby#main",
            ("chicken_baby#main", _) => "temperate_chicken_baby#main",
            ("pig_baby#main", _) => "temperate_pig_baby#main",
            ("cow_baby#main", _) => "temperate_cow_baby#main",
            _ => return key,
        };
        if self.layers.contains_key(specific) {
            specific
        } else {
            key
        }
    }

    /// The layer `key`'s random model variant `pick`; the file's own for 1 or a missing one.
    pub fn layer_picked(&self, key: &str, pick: u32) -> Option<&CemLayer> {
        let layer = self.layers.get(key)?;
        Some(
            layer
                .variants
                .layers
                .iter()
                .find(|(n, _)| *n == pick)
                .map_or(layer, |(_, v)| v),
        )
    }

    /// The `models.<n>` rules of the layer `key`, when its file has variants to pick from.
    pub fn model_rules(&self, key: &str) -> Option<&Rules> {
        let layer = self.layers.get(key)?;
        (!layer.variants.layers.is_empty())
            .then_some(layer.variants.rules.as_deref())
            .flatten()
    }

    /// Whether any layer has random model variants.
    pub fn has_variants(&self) -> bool {
        self.layers.values().any(|l| !l.variants.layers.is_empty())
    }
}

/// Every model layer of `types` by its key, with its owner's id (`minecraft:cow` owns
/// `cow#main` and `cold_cow#main` alike).
fn vanilla_layers(types: &HashMap<String, Arc<MobType>>) -> HashMap<&str, (&Arc<Part>, &str)> {
    types
        .values()
        .flat_map(|t| {
            t.layers
                .iter()
                .map(|(k, v)| (k.as_str(), (v, t.id.as_str())))
        })
        .collect()
}

/// Replaces the species whose models carry `blocks.<n>` rules, as the packs change.
fn set_rule_species(species: Vec<String>) {
    *RULE_SPECIES
        .write()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(species.into_iter().collect());
}

/// One `optifine/cem/<name>.properties` random-model rule: `models.<n>` selects the model
/// variant (the base file, for Fresh Animations), `blocks.<n>` and `nbt.<n>.<key>` the
/// conditions, all of which must hold for the rule's number to become the animations'
/// `rule_index` — the highest matching one wins, 0 the unconditional base, as OptiFine
/// numbers its rules. Fresh Animations' entries only carry conditions: a grazing cow, a
/// bee on flowers, a sleeping villager, a snow golem sheared of its pumpkin.
#[derive(Clone, Debug, PartialEq)]
pub struct Rule {
    index: u8,
    /// `blocks.<n>`: the blocks (short ids) the mob may stand on.
    blocks: Vec<String>,
    /// `nbt.<n>.<key>=<value>` against the mob's facts.
    nbt: Vec<(String, String)>,
}

/// The species whose model rules read the standing block (`blocks.<n>`): only their mobs
/// pay the per-tick lookup, and none does without a pack of rules. Keyed like
/// `MobType::id` (`minecraft:cow`), from the rule-carrying layers' owners.
static RULE_SPECIES: std::sync::RwLock<Option<std::collections::HashSet<String>>> =
    std::sync::RwLock::new(None);

/// Whether the species' models carry `blocks.<n>` rules, which read the block under the
/// mob's feet each tick (the window's remote tick keeps `standing_on` fresh; the server, which
/// draws nothing, never looks).
pub fn tracks_standing(id: &str) -> bool {
    RULE_SPECIES
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .as_ref()
        .is_some_and(|s| s.contains(id))
}

/// The random-model rules beside the `.jem` at `path` (`cow.properties` beside `cow.jem`),
/// which the layer that file shapes reads for its `rule_index`.
fn load_rules(root: &ResourceSource, path: &str) -> Vec<Rule> {
    path.strip_suffix(".jem")
        .and_then(|properties| {
            root.read_limited(&format!("{properties}.properties"), MAX_BYTES as u64)
                .ok()
                .and_then(|bytes| String::from_utf8(bytes).ok())
        })
        .map(|text| parse_rules(&text))
        .unwrap_or_default()
}

/// The random models beside the `.jem` at `path`: its `.properties`' `models.<n>` rules, and
/// each numbered file they name that loads (`creeper2.jem` beside `creeper.jem`), built by
/// `build`. 1 is the file itself, so it is never loaded again.
fn load_variants(
    root: &ResourceSource,
    path: &str,
    build: impl Fn(&EntityModel) -> CemLayer,
) -> Variants {
    let Some(stem) = path.strip_suffix(".jem") else {
        return Variants::default();
    };
    let Some(text) = root
        .read_limited(&format!("{stem}.properties"), MAX_BYTES as u64)
        .ok()
        .and_then(|bytes| String::from_utf8(bytes).ok())
    else {
        return Variants::default();
    };
    let rules = Rules::parse_models(&Properties::parse(&text));
    let layers = rules
        .indices()
        .into_iter()
        .filter(|&n| (2..=MAX_INDEX).contains(&n))
        .filter_map(|n| {
            let file = format!("{stem}{n}.jem");
            root.contains(&file)
                .then(|| load_jem(root, &file))
                .flatten()
                .map(|jem| (n, build(&jem)))
        })
        .collect();
    Variants {
        rules: Some(Arc::new(rules)),
        layers,
    }
}

/// Parses one random-model `.properties` into its rules, lowest number first. `models.<n>`
/// only marks the rule's presence (the base file serves every variant); `textures.<n>` and
/// the like are the random-texture side's business and leave the rules alone.
pub(super) fn parse_rules(text: &str) -> Vec<Rule> {
    fn entry(line: &str) -> Option<(&str, u8, &str, &str)> {
        let (k, v) = line.split_once('=')?;
        let mut parts = k.trim().split('.');
        let kind = parts.next()?;
        let index = parts.next()?.parse().ok()?;
        Some((kind, index, parts.next().unwrap_or(""), v.trim()))
    }
    let mut rules: Vec<Rule> = Vec::new();
    for line in text.lines() {
        let Some((kind, index, rest, value)) = entry(line) else {
            continue;
        };
        let rule = match rules.iter_mut().find(|r| r.index == index) {
            Some(r) => r,
            None => {
                rules.push(Rule {
                    index,
                    blocks: Vec::new(),
                    nbt: Vec::new(),
                });
                rules.last_mut().expect("just pushed")
            }
        };
        match kind {
            "blocks" => rule.blocks = value.split_whitespace().map(str::to_owned).collect(),
            "nbt" => rule.nbt.push((rest.to_owned(), value.to_owned())),
            _ => {}
        }
    }
    rules.sort_by_key(|r| r.index);
    rules
}

/// One `nbt.<n>.<key>=<value>` condition against the mob's facts: only the keys Horizon
/// tracks answer (a villager's `sleeping_pos`, a bee's `HasNectar`, a snow golem's
/// `Pumpkin`); the rest never matches, as in EMF a rule only matches on data it can read.
fn nbt_matches(key: &str, value: &str, sleeping: bool, nectar: bool, pumpkin: bool) -> bool {
    match key {
        "sleeping_pos" => sleeping && value == "exists:true",
        "HasNectar" => nectar == (value != "0"),
        // Vanilla saves the snow golem's pumpkin-removed flag under the tag `Pumpkin`
        // (`Pumpkin: 1b` is a golem sheared of it), whose string form the pack's `raw:`
        // compares (ETF's NBTProperty `raw:` instruction).
        "Pumpkin" => match value {
            "raw:1b" => pumpkin,
            "raw:0b" => !pumpkin,
            _ => false,
        },
        _ => false,
    }
}

/// The rules' `rule_index` for one mob's facts: the highest rule whose conditions match —
/// the standing block one of `blocks`' entries, every `nbt` condition holding — 0 when
/// none does. A rule without conditions never matches: a plain model variant, not a state.
fn matching_rule_index(
    rules: &[Rule],
    standing: Option<&str>,
    sleeping: bool,
    nectar: bool,
    pumpkin: bool,
) -> f32 {
    rules
        .iter()
        .filter(|r| !r.blocks.is_empty() || !r.nbt.is_empty())
        .filter(|r| {
            (r.blocks.is_empty()
                || standing.is_some_and(|s| {
                    let s = s.strip_prefix("minecraft:").unwrap_or(s);
                    r.blocks.iter().any(|b| b == s)
                }))
                && r.nbt
                    .iter()
                    .all(|(k, v)| nbt_matches(k, v, sleeping, nectar, pumpkin))
        })
        .map(|r| r.index)
        .max()
        .unwrap_or(0) as f32
}

/// The random-model rules' number for `m`: the block under its feet, whether a villager
/// sleeps, a bee carries nectar, a snow golem was sheared of its pumpkin — a grazing
/// Fresh Animations cow reads 2.
pub fn rule_index(rules: &[Rule], m: &Mob) -> f32 {
    matching_rule_index(
        rules,
        m.standing_on.as_deref(),
        super::villager::sleeping(m),
        super::bee::has_nectar(m),
        m.species() == Species::SnowGolem && m.extra.sheared,
    )
}

/// The CEM model names with a layer key of their own; any other name `n` is `n#main`.
const LAYERS: &[(&str, &str)] = &[
    ("sheep_wool", "sheep#wool"),
    ("player_cape", "player#cape"),
    ("elytra", "elytra#main"),
    ("elytra_baby", "elytra_baby#main"),
    ("creeper_charge", "creeper#armor"),
    ("slime_outer", "slime#outer"),
    ("drowned_outer", "drowned#outer"),
    ("frostbite_outer", "frostbite#outer"),
    ("stray_outer", "stray#outer"),
    ("bogged_outer", "bogged#outer"),
    ("wither_armor", "wither#armor"),
    ("breeze_wind", "breeze#wind"),
    // Horizon draws both llamas' decor on one layer, and both undead horses' armour.
    ("llama_decor", "llama#decor"),
    ("trader_llama_decor", "llama#decor"),
    ("cat_collar", "cat#collar"),
    ("pig_saddle", "pig#saddle"),
    ("strider_saddle", "strider#saddle"),
    ("nautilus_saddle", "nautilus#saddle"),
    ("tropical_fish_a", "tropical_fish_small#main"),
    ("tropical_fish_b", "tropical_fish_large#main"),
    ("tropical_fish_pattern_a", "tropical_fish_small#pattern"),
    ("tropical_fish_pattern_b", "tropical_fish_large#pattern"),
    ("puffer_fish_big", "pufferfish_big#main"),
    ("puffer_fish_medium", "pufferfish_medium#main"),
    ("puffer_fish_small", "pufferfish_small#main"),
    ("skeleton_horse_armor", "undead_horse_armor#main"),
    ("zombie_horse_armor", "undead_horse_armor#main"),
    // 26.3's other non-`main` layers (`ModelLayers`), which Entity Model Features names
    // `<model>_<layer>`.
    ("sheep_wool_undercoat", "sheep#wool_undercoat"),
    ("breeze_eyes", "breeze#eyes"),
    ("creaking_eyes", "creaking#eyes"),
    ("warden_bioluminescent", "warden#bioluminescent"),
    ("warden_pulsating_spots", "warden#pulsating_spots"),
    ("warden_tendrils", "warden#tendrils"),
    ("warden_heart", "warden#heart"),
    ("sulfur_cube_inner", "sulfur_cube#inner"),
    ("sulfur_cube_small_inner", "sulfur_cube_small#inner"),
    // The saddles 26.3 draws on a layer of the horse's model (`ModelLayers.HORSE_SADDLE`).
    ("horse_saddle", "horse#saddle"),
    ("donkey_saddle", "donkey#saddle"),
    ("mule_saddle", "mule#saddle"),
    ("skeleton_horse_saddle", "skeleton_horse#saddle"),
    ("zombie_horse_saddle", "zombie_horse#saddle"),
    ("camel_saddle", "camel#saddle"),
];

/// The layers a CEM model name reshapes: one, or an armour model's several.
///
/// CEM's armour models name the two boxes vanilla used to draw a humanoid's armour on: the outer
/// one, and the inner one that is the thinner leggings. 26.3 draws the helmet, chestplate and
/// boots on a layer each and the leggings on a fourth, so the outer model reshapes three layers
/// and the inner one the leggings of the same mob's model. A mob with no such layers, or a name
/// that is not one of the two, keeps its single layer.
fn layer_keys(name: &str) -> Vec<String> {
    let (base, layers): (&str, &[&str]) = if let Some(base) = name.strip_suffix("_outer_armor") {
        (base, &["helmet", "chestplate", "boots"])
    } else if let Some(base) = name.strip_suffix("_inner_armor") {
        (base, &["leggings"])
    } else {
        return vec![layer_key(name)];
    };
    layers
        .iter()
        .map(|layer| format!("{base}#{layer}"))
        .collect()
}

/// The model layer a CEM model name reshapes.
fn layer_key(name: &str) -> String {
    if let Some((base, slot @ ("helmet" | "chestplate" | "leggings" | "boots"))) =
        name.rsplit_once('_')
    {
        return format!("{base}#{slot}");
    }
    // `<model>_baby[_<layer>]`: the adult's layer on the baby model.
    if let Some((base, rest)) = name.split_once("_baby") {
        let adult = layer_key(&format!("{base}{rest}"));
        let (model, layer) = adult.split_once('#').unwrap_or((&adult, "main"));
        return format!("{model}_baby#{layer}");
    }
    match LAYERS.iter().find(|(n, _)| *n == name) {
        Some((_, key)) => (*key).to_owned(),
        None => format!("{name}#main"),
    }
}

/// The layer of a model layer key: `wool` of `sheep#wool`.
fn layer_suffix(key: &str) -> &str {
    key.split_once('#').map_or(key, |(_, layer)| layer)
}

/// Models without a file of their own that take another's (OptiFine's and Entity Model
/// Features' tables): (model, the model it takes).
const FALLBACKS: &[(&str, &str)] = &[
    ("warm_cow_baby", "cow_baby"),
    ("cold_cow_baby", "cow_baby"),
    ("cat_collar", "cat"),
    ("cat_baby_collar", "cat_baby"),
    ("player_slim", "player"),
    ("salmon_large", "salmon"),
    ("salmon_small", "salmon"),
];

/// The vanilla mesh behind an EMF-only climate layer.
fn mesh_key(key: &str) -> &str {
    match key {
        "warm_chicken_baby#main" | "cold_chicken_baby#main" | "temperate_chicken_baby#main" => {
            "chicken_baby#main"
        }
        "warm_pig_baby#main" | "cold_pig_baby#main" | "temperate_pig_baby#main" => "pig_baby#main",
        "temperate_cow_baby#main" => "cow_baby#main",
        _ => key,
    }
}

/// The models built on the horse's mesh, whose `neck` and `mouth` are 26.3's `head_parts` and
/// `upper_mouth`: the horses, their armour and their saddles (EMF's `EMFModelMappings` maps them
/// alike).
const HORSE_MODELS: &[&str] = &[
    "horse",
    "donkey",
    "mule",
    "skeleton_horse",
    "zombie_horse",
    "horse_armor",
    "skeleton_horse_armor",
    "zombie_horse_armor",
    "horse_saddle",
    "donkey_saddle",
    "mule_saddle",
    "skeleton_horse_saddle",
    "zombie_horse_saddle",
];

/// The models whose legs OptiFine calls `leg1` to `leg4`.
fn is_quadruped(model: &str) -> bool {
    matches!(
        model,
        "cow"
            | "cold_cow"
            | "warm_cow"
            | "mooshroom"
            | "pig"
            | "cold_pig"
            | "warm_pig"
            | "pig_saddle"
            | "sheep"
            | "sheep_wool"
            | "sheep_wool_undercoat"
            | "polar_bear"
            | "panda"
            | "turtle"
            | "llama"
            | "llama_decor"
            | "trader_llama"
            | "trader_llama_decor"
            | "goat"
            | "fox"
            | "wolf"
            | "wolf_armor"
            | "wolf_collar"
            | "ravager"
            | "creeper"
            | "creeper_charge"
            | "axolotl"
    )
}

/// The vanilla part an OptiFine part name of model `model` means. Names OptiFine kept from
/// the game's own code map to themselves.
fn vanilla_part(model: &str, part: &str) -> String {
    // OptiFine numbers from 1, the game from 0.
    let n = |prefix: &str| -> Option<usize> {
        part.strip_prefix(prefix)?.parse().ok().filter(|i| *i >= 1)
    };
    let quadruped = is_quadruped(model);
    const LEGS: [&str; 4] = [
        "right_hind_leg",
        "left_hind_leg",
        "right_front_leg",
        "left_front_leg",
    ];
    const SPIDER_LEGS: [&str; 8] = [
        "right_hind_leg",
        "left_hind_leg",
        "right_middle_hind_leg",
        "left_middle_hind_leg",
        "right_middle_front_leg",
        "left_middle_front_leg",
        "right_front_leg",
        "left_front_leg",
    ];
    let spider = matches!(model, "spider" | "cave_spider");
    let renamed: Option<String> = match (model, part) {
        (_, "headwear") => Some("hat".into()),
        (_, "back_left_leg") => Some("left_hind_leg".into()),
        (_, "back_right_leg") => Some("right_hind_leg".into()),
        (_, "front_left_leg") => Some("left_front_leg".into()),
        (_, "front_right_leg") => Some("right_front_leg".into()),
        (_, _) if quadruped && n("leg").is_some_and(|i| (1..=4).contains(&i)) => {
            n("leg").map(|i| LEGS[i - 1].into())
        }
        (_, _) if spider && n("leg").is_some_and(|i| (1..=8).contains(&i)) => {
            n("leg").map(|i| SPIDER_LEGS[i - 1].into())
        }
        (_, "neck") if spider => Some("body0".into()),
        (_, "body") if spider => Some("body1".into()),
        ("villager" | "wandering_trader" | "witch", "headwear2") => Some("hat_rim".into()),
        ("villager" | "wandering_trader" | "witch", "bodywear") => Some("jacket".into()),
        ("chicken" | "cold_chicken" | "warm_chicken", "bill") => Some("beak".into()),
        ("chicken" | "cold_chicken" | "warm_chicken", "chin") => Some("red_thing".into()),
        ("llama" | "llama_decor" | "trader_llama" | "trader_llama_decor", "chest_right") => {
            Some("right_chest".into())
        }
        ("llama" | "llama_decor" | "trader_llama" | "trader_llama_decor", "chest_left") => {
            Some("left_chest".into())
        }
        ("turtle", "body2") => Some("egg_belly".into()),
        ("ravager", "jaw") => Some("mouth".into()),
        (
            "bee"
            | "warden"
            | "warden_bioluminescent"
            | "warden_pulsating_spots"
            | "warden_tendrils"
            | "warden_heart",
            "body",
        ) => Some("bone".into()),
        (
            "bee"
            | "warden"
            | "warden_bioluminescent"
            | "warden_pulsating_spots"
            | "warden_tendrils"
            | "warden_heart",
            "torso",
        ) => Some("body".into()),
        ("snow_golem", "body") => Some("upper_body".into()),
        ("snow_golem", "body_bottom") => Some("lower_body".into()),
        ("snow_golem", "right_hand") => Some("right_arm".into()),
        ("snow_golem", "left_hand") => Some("left_arm".into()),
        ("slime" | "slime_outer", "body") => Some("cube".into()),
        ("magma_cube", "core") => Some("inside_cube".into()),
        ("magma_cube", _) => n("segment").map(|i| format!("cube{}", i - 1)),
        ("blaze", _) => n("stick").map(|i| format!("part{}", i - 1)),
        ("ghast" | "happy_ghast" | "happy_ghast_ropes" | "squid" | "glow_squid", _) => {
            n("tentacle").map(|i| format!("tentacle{}", i - 1))
        }
        ("silverfish", _) => n("body")
            .map(|i| format!("segment{}", i - 1))
            .or_else(|| n("wing").map(|i| format!("layer{}", i - 1))),
        ("endermite", _) => n("body").map(|i| format!("segment{}", i - 1)),
        // The guardian's whole body hangs off its `head`.
        ("guardian" | "elder_guardian", "body") => Some("head".into()),
        ("guardian" | "elder_guardian", _) => n("spine")
            .map(|i| format!("spike{}", i - 1))
            .or_else(|| n("tail").map(|i| format!("tail{}", i - 1))),
        ("wither" | "wither_armor", _) => n("body")
            .and_then(|i| ["shoulders", "ribcage", "tail"].get(i - 1).copied())
            .or_else(|| {
                n("head").and_then(|i| {
                    ["center_head", "right_head", "left_head"]
                        .get(i - 1)
                        .copied()
                })
            })
            .map(str::to_owned),
        ("wolf" | "wolf_armor" | "wolf_collar", "mane") => Some("upper_body".into()),
        ("salmon" | "salmon_large" | "salmon_small", "fin_back_1") => Some("top_front_fin".into()),
        ("salmon" | "salmon_large" | "salmon_small", "fin_back_2") => Some("top_back_fin".into()),
        ("salmon" | "salmon_large" | "salmon_small" | "puffer_fish_small", "tail") => {
            Some("back_fin".into())
        }
        ("puffer_fish_small", "eye_left") => Some("left_eye".into()),
        ("puffer_fish_small", "eye_right") => Some("right_eye".into()),
        ("breeze" | "breeze_eyes" | "breeze_wind", "wind_middle") => Some("wind_mid".into()),
        ("happy_ghast_harness", "body") => Some("harness".into()),
        ("phantom", "left_wing") => Some("left_wing_base".into()),
        ("phantom", "right_wing") => Some("right_wing_base".into()),
        ("phantom", "tail") => Some("tail_base".into()),
        ("phantom", "tail2") => Some("tail_tip".into()),
        ("cat" | "ocelot" | "cat_collar", "tail") => Some("tail1".into()),
        ("bat", "outer_right_wing") => Some("right_wing_tip".into()),
        ("bat", "outer_left_wing") => Some("left_wing_tip".into()),
        (
            "cod"
            | "tropical_fish_a"
            | "tropical_fish_b"
            | "tropical_fish_pattern_a"
            | "tropical_fish_pattern_b",
            "fin_back" | "fin_top",
        ) => Some("top_fin".into()),
        // The big and medium pufferfish have blue fins; the small one has plain `right_fin`s
        // (the fin animation in aquatic.rs).
        ("puffer_fish_big" | "puffer_fish_medium", "fin_right") => Some("right_blue_fin".into()),
        ("puffer_fish_big" | "puffer_fish_medium", "fin_left") => Some("left_blue_fin".into()),
        // 26.3's rabbit: the haunch is the box a CEM file's foot replaces, on a hind leg that
        // holds the thigh (rabbit.rs).
        ("rabbit", "left_arm") => Some("left_front_leg".into()),
        ("rabbit", "right_arm") => Some("right_front_leg".into()),
        ("rabbit", "left_foot") => Some("left_haunch".into()),
        ("rabbit", "right_foot") => Some("right_haunch".into()),
        ("rabbit", "left_thigh") => Some("left_hind_leg".into()),
        ("rabbit", "right_thigh") => Some("right_hind_leg".into()),
        (_, "fin_right") => Some("right_fin".into()),
        (_, "fin_left") => Some("left_fin".into()),
        (_, "fin_bottom") => Some("bottom_fin".into()),
        ("cod", "tail") => Some("tail_fin".into()),
        ("sniffer", _) => part
            .strip_prefix("middle_")
            .and_then(|side| side.strip_suffix("_leg"))
            .map(|side| format!("{side}_mid_leg")),
        // `spikes_<front>_<top>` and `hair_<right>_<bottom>`.
        (_, _) if part.starts_with("spikes_") => part["spikes_".len()..]
            .split_once('_')
            .map(|(along, side)| format!("{side}_{along}_fin")),
        ("strider" | "strider_saddle", _) => part
            .strip_prefix("hair_")
            .map(|rest| format!("{rest}_bristle")),
        (model, "neck") if HORSE_MODELS.contains(&model) => Some("head_parts".into()),
        (model, "mouth") if HORSE_MODELS.contains(&model) => Some("upper_mouth".into()),
        _ => None,
    };
    renamed.unwrap_or_else(|| part.to_owned())
}

impl CemLayer {
    /// `vanilla` reshaped by `jem`, the model `name`'s file, whose random-model `rules`
    /// feed the animations' `rule_index`.
    fn build(vanilla: &Part, jem: &EntityModel, name: &str, rules: &[Rule]) -> Self {
        let model = name
            .strip_prefix("temperate_")
            .unwrap_or(name)
            .replace("_baby", "");
        let resolve = |part: &str| match (name, part) {
            ("villager_baby", "bodywear") => "bb_main".to_owned(),
            (_, "body")
                if (model == "leggings" || model.ends_with("_leggings"))
                    && vanilla.children.iter().any(|c| c.name == "waist") =>
            {
                "waist".to_owned()
            }
            _ => vanilla_part(&model, part),
        };
        let mut out = vanilla.clone();
        let mut count = 0;
        let mut ids = HashMap::new();
        let mut anchors = Vec::new();
        let mut part_textures = Vec::new();
        // The vanilla nodes this file names, resolved before any is replaced: what a
        // replaced node's own children are measured against (an entry can name a part below
        // one an earlier entry replaced). The same resolution an entry's own target takes,
        // fallback to the raw name included.
        let named: std::collections::HashSet<String> = jem
            .parts
            .iter()
            .map(|p| {
                let target = resolve(&p.part);
                if super::render::find_part(&out, &target).is_some() {
                    target
                } else {
                    p.part.clone()
                }
            })
            .filter(|target| super::render::find_part(&out, target).is_some())
            .collect();
        // Each entry's `this` and `part`, and its animations.
        let mut entries = Vec::new();
        let mut groups = HashMap::new();
        for p in &jem.parts {
            let target = resolve(&p.part);
            let target = if super::render::find_part(&out, &target).is_some() {
                target
            } else {
                p.part.clone()
            };
            let bone = part(
                &p.bone,
                &mut count,
                &mut ids,
                &mut anchors,
                &mut part_textures,
            );
            // EMF collects animation lines independently of geometry. A missing
            // attachment can still set variables and pose parts elsewhere.
            // `this` is the entry's own bone, replacing or attached ("current custom model",
            // `cem_animation.txt`); `part` the vanilla part it hangs on. Conquest's pig writes
            // `this.tx` = its `translate`: on the vanilla head that flung the head 7 px off.
            if !p.animations.is_empty() {
                let next = groups.len();
                groups.entry(target.clone()).or_insert(next);
                entries.push((bone.name.clone(), target.clone(), p.animations.as_slice()));
            }
            let Some(node) = find_mut(&mut out, &target) else {
                log::warn!("Horizon: custom entity model {name}: no part {}", p.part);
                continue;
            };
            if !p.attach {
                node.polygons.clear();
                // A replaced node's own children that no entry names are the vanilla
                // geometry the replacement stands in for: EMF hides them
                // (`EMFModelPartRoot.addAndSetVariantOfJem`), or a villager's nose draws
                // beside the pack's own.
                hide_unnamed(node, &named);
            }
            node.children.push(bone);
        }
        // EMFJemData groups animated entries by attachment in first-seen
        // order. A stable sort preserves each group's order and each bone's `this`.
        entries.sort_by_key(|(_, target, _)| groups[target]);
        let names = super::cem_anim::Names {
            model: &out,
            // A quadruped's legs are `leg1` to `leg4`, so a pack's own bone named like
            // another model's leg is what an animation means by that name, as in Fresh
            // Animations' ravager and axolotl. As an entry's target it still names the leg.
            vanilla: &|p| {
                let own_leg =
                    is_quadruped(&model) && p.ends_with("_leg") && ids.values().any(|id| id == p);
                if own_leg { p.to_owned() } else { resolve(p) }
            },
            ids: &ids,
        };
        let animation = super::cem_anim::compile_animation(name, &names, &entries, rules);
        Self {
            model: Arc::new(out),
            animation,
            texture: jem.texture.as_deref().and_then(atlas_name),
            anchors,
            part_textures,
            borrowed: false,
            legacy: Vec::new(),
            variants: Variants::default(),
        }
    }
}

/// A mob 1.21.5 split by climate or renamed the texture of: a pack made before paints the
/// adult and its climate variants with its one old texture (`entity/pig/pig`, 64x32), whose
/// UVs the adult's model measures.
struct Legacy {
    /// The adult's model; its climate variants', which the pack knew as the adult.
    model: &'static str,
    variants: &'static [&'static str],
    /// The vanilla textures without climate ([`legacy_stem`]), and their old names.
    textures: &'static [(&'static str, &'static str)],
    /// How many times taller the new texture is than the old: the texels the old model read
    /// kept their places.
    taller: f32,
}

const LEGACY: &[Legacy] = &[
    Legacy {
        model: "pig",
        variants: &["cold_pig"],
        textures: &[("entity/pig/pig", "entity/pig/pig")],
        taller: 2.0,
    },
    Legacy {
        model: "cow",
        variants: &["cold_cow", "warm_cow"],
        textures: &[("entity/cow/cow", "entity/cow/cow")],
        taller: 2.0,
    },
    Legacy {
        model: "mooshroom",
        variants: &[],
        textures: &[
            ("entity/cow/mooshroom_red", "entity/cow/red_mooshroom"),
            ("entity/cow/mooshroom_brown", "entity/cow/brown_mooshroom"),
        ],
        taller: 2.0,
    },
    Legacy {
        model: "chicken",
        variants: &["cold_chicken"],
        textures: &[("entity/chicken/chicken", "entity/chicken")],
        taller: 1.0,
    },
];

/// A vanilla mob texture without its climate: `entity/pig/pig_cold` is `entity/pig/pig`.
fn legacy_stem(texture: &str) -> &str {
    ["_temperate", "_warm", "_cold"]
        .iter()
        .find_map(|climate| texture.strip_suffix(climate))
        .unwrap_or(texture)
}

impl Legacy {
    /// The family's layers (adult and climate variants) when the packs have an old texture of
    /// it: the adult's vanilla model, reshaped by its own `.jem` when there is one without a
    /// texture of its own, read in the old layout. Without this a pig drew the 64x64 texture
    /// through a `.jem`'s 64x32 UVs, and cold pigs and mooshrooms vanilla's textures.
    fn layers(
        &self,
        root: &ResourceSource,
        vanilla: &HashMap<&str, (&Arc<Part>, &str)>,
        own: &HashMap<String, (&str, &str, &EntityModel)>,
        layers: &mut HashMap<String, CemLayer>,
    ) {
        // `root` holds vanilla's files too, which never had the old names.
        let legacy: Vec<_> = self
            .textures
            .iter()
            .copied()
            .filter(|(_, old)| root.contains(&format!("assets/minecraft/textures/{old}.png")))
            .collect();
        let adult = format!("{}#main", self.model);
        let Some(&(part, _)) = vanilla.get(adult.as_str()) else {
            return;
        };
        let jem = own.get(&adult);
        if legacy.is_empty() || jem.is_some_and(|(_, _, jem)| jem.texture.is_some()) {
            return;
        }
        let rules = jem.map(|&(_, path, _)| load_rules(root, path));
        for model in std::iter::once(self.model).chain(self.variants.iter().copied()) {
            let key = format!("{model}#main");
            // A variant with a file of its own was made after 1.21.5.
            if !vanilla.contains_key(key.as_str()) || key != adult && own.contains_key(&key) {
                continue;
            }
            let tree = (**part).clone();
            let mut layer = match (jem, &rules) {
                (Some(&(name, path, jem)), Some(rules)) => {
                    // Its numbered files were made for the same old texture.
                    let variants = load_variants(root, path, |jem| {
                        let mut variant = CemLayer::build(&tree, jem, name, rules);
                        old_layout(Arc::make_mut(&mut variant.model), self.taller);
                        variant.legacy = legacy.clone();
                        variant
                    });
                    let mut layer = CemLayer::build(&tree, jem, name, rules);
                    layer.variants = variants;
                    layer
                }
                _ => CemLayer {
                    model: Arc::new(tree),
                    animation: None,
                    texture: None,
                    anchors: Vec::new(),
                    part_textures: Vec::new(),
                    borrowed: false,
                    legacy: Vec::new(),
                    variants: Variants::default(),
                },
            };
            old_layout(Arc::make_mut(&mut layer.model), self.taller);
            layer.legacy = legacy.clone();
            layers.insert(key, layer);
        }
    }
}

/// The vanilla parts of `part` (not a `.jem`'s `cem#` bones) reading a texture `taller` times
/// shorter. Faces past its bottom belong to parts newer than it (the 1.21.5 cow's muzzle):
/// the model it was painted for had none.
fn old_layout(part: &mut Part, taller: f32) {
    if part.name.starts_with("cem#") {
        return;
    }
    for polygon in &mut part.polygons {
        for vertex in &mut polygon.vertices {
            vertex[4] *= taller;
        }
    }
    part.polygons
        .retain(|p| p.vertices.iter().all(|v| v[4] <= 1.0));
    for child in &mut part.children {
        old_layout(child, taller);
    }
}

/// The first part named `name`, depth first (`ModelPart.getChild` through the tree).
fn find_mut<'a>(part: &'a mut Part, name: &str) -> Option<&'a mut Part> {
    if part.name == name {
        return Some(part);
    }
    part.children.iter_mut().find_map(|c| find_mut(c, name))
}

/// The vanilla children of a replaced node that no entry names and no model family addresses
/// lose their polygons (the nodes stay, so a pack can still pose them): they are what the
/// replacement stands in for. The parts every family can address keep theirs, and so does
/// everything the file itself went on to name.
fn hide_unnamed(node: &mut Part, named: &std::collections::HashSet<String>) {
    const KEEP: &[&str] = &[
        "head",
        "hat",
        "body",
        "arms",
        "right_arm",
        "left_arm",
        "right_leg",
        "left_leg",
        "right_hind_leg",
        "left_hind_leg",
        "right_front_leg",
        "left_front_leg",
    ];
    for child in &mut node.children {
        if named.contains(&child.name)
            || KEEP.contains(&child.name.as_str())
            || child.name.starts_with("cem#")
        {
            continue;
        }
        child.polygons.clear();
        hide_unnamed(child, named);
    }
}

/// A baked bone as a model part, its pose the bone's own translate, rotation and scale —
/// what a pack's animation write replaces. Its name, `cem#<n>`, is unique in the model, so
/// its pose is its own whatever the files call their ids.
/// `ids` gets the bone's id, if it has one, under that name; `anchors` its `attachments`.
fn part(
    bone: &Bone,
    count: &mut usize,
    ids: &mut HashMap<String, String>,
    anchors: &mut Vec<(String, String, [f32; 3])>,
    textures: &mut Vec<(String, String)>,
) -> Part {
    let name = format!("cem#{count}");
    *count += 1;
    if let Some(id) = &bone.id {
        ids.insert(name.clone(), id.clone());
    }
    if let Some(texture) = bone.texture.as_deref().and_then(atlas_name) {
        textures.push((name.clone(), texture));
    }
    for (kind, at) in &bone.attachments {
        anchors.push((name.clone(), kind.clone(), *at));
    }
    let [x, y, z] = bone.pivot;
    let [rx, ry, rz] = bone.rotation;
    let [sx, sy, sz] = bone.scale;
    Part {
        name,
        pose: [x, y, z, rx, ry, rz, sx, sy, sz],
        polygons: bone
            .quads
            .iter()
            .map(|q| Polygon {
                normal: q.normal,
                vertices: q.vertices,
                cull_back: false,
            })
            .collect(),
        children: bone
            .children
            .iter()
            .map(|c| part(c, count, ids, anchors, textures))
            .collect(),
    }
}

#[cfg(test)]
mod tests;

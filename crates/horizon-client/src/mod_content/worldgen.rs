//! Table masks, worldgen/terrain bundle routing, `horizon:add_to` additions,
//! and biome modifiers over data packs.

use super::{
    ContentMod, J, NewItem, Overlay, TagMerge, biomes, carver_registry, load_conditions, merge_tag,
    out_path, read_json, tag_list,
};
use crate::Result;
use horizon_world::worldgen::overrides::{
    DIMENSION_TYPES, DIMENSIONS, MULTI_NOISE_PARAMETER_LISTS,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::Path,
};

/// The JSON and NBT tables rewritten for new blocks and items.
pub(super) const JSON_TABLES: [&str; 18] = [
    "facts.json",
    "entity-types.json",
    "attributes.json",
    "creative-inventory.json",
    "registries.json",
    "gameplay-facts.json",
    "block-behaviours.json",
    "model-states.json",
    "render-definitions.json",
    "landing-definitions.json",
    "items.json",
    "command-registries.json",
    "mob-data.json",
    "worldgen/block_flags.json",
    "worldgen/blocks/structure-blocks.json",
    "worldgen/blocks/survival-rules.json",
    "worldgen/blocks/survival-extra-definitions.json",
    "worldgen/blocks/placement-definitions.json",
];
pub(super) const NBT_TABLES: [&str; 6] = [
    "occlusion.nbt",
    "cached-collision.nbt",
    "movement-properties.nbt",
    "worldgen/blocks/block-properties.nbt",
    "worldgen/blocks/cached-support.nbt",
    "worldgen/blocks/cached-collision.nbt",
];

/// Which of [`JSON_TABLES`] and [`NBT_TABLES`] a plan changes.
///
/// Tables outside the mask keep the base root's link/copy and are never read
/// or serialized.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct TableMask(u32);
impl TableMask {
    pub(super) fn insert(&mut self, name: &str) {
        let index = JSON_TABLES
            .iter()
            .chain(&NBT_TABLES)
            .position(|table| *table == name)
            .unwrap_or_else(|| panic!("unknown generated table {name}"));
        self.0 |= 1 << index;
    }
    pub(super) fn contains(&self, name: &str) -> bool {
        JSON_TABLES
            .iter()
            .chain(&NBT_TABLES)
            .position(|table| *table == name)
            .is_some_and(|index| self.0 & (1 << index) != 0)
    }
}

/// Whether an item-only plan can change `block-behaviours.json`: an item that
/// places a block writes its own row, and an item copying a block item's
/// template renames that template's row.
pub(super) fn items_touch_behaviours(base: &Path, items: &[NewItem]) -> bool {
    if items
        .iter()
        .any(|item| item.block.is_some() || item.wall_pair.is_some())
    {
        return true;
    }
    let templates: BTreeSet<&str> = items
        .iter()
        .filter(|item| item.generated_block.is_none())
        .map(|item| item.rename.from.as_str())
        .collect();
    if templates.is_empty() {
        return false;
    }
    let Ok(bytes) = fs::read(base.join("block-behaviours.json")) else {
        return false;
    };
    use serde::de::IgnoredAny;
    use serde_json::value::RawValue;
    // Only the keys of the `items` object matter; skip building the rest of the table.
    let Ok(table) = serde_json::from_slice::<BTreeMap<String, Box<RawValue>>>(&bytes) else {
        return false;
    };
    let Some(raw) = table.get("items") else {
        return false;
    };
    let Ok(bindings) = serde_json::from_str::<BTreeMap<String, IgnoredAny>>(raw.get()) else {
        return false;
    };
    templates
        .iter()
        .any(|template| bindings.contains_key(*template))
}

/// Block states a world can hold. Chunk sections widen their global palette
/// past vanilla's 16 bits to fit the registry (crate::chunk::set_block_states);
/// this caps it at 20 bits, about 29 times vanilla's 35,723 states. Mods past
/// it are refused, not wrapped onto other blocks.
pub const MAX_STATES: u32 = 1 << 20;

/// Bundles of block tag files (tag id → the tag file's text).
pub(super) const TAG_BUNDLES: [&str; 2] = ["block-tags.json", "worldgen/block_tags.json"];
/// The worldgen loader's bundle of biome tags.
pub(super) const BIOME_TAGS: &str = "worldgen/biome_tags.json";
/// Worldgen registries a content mod may add to, and the bundle the
/// worldgen loader reads each from (id → the file's text): what structure
/// mods hold, a mod's own biomes and the carvers they name, and its own
/// terrain (`TERRAIN_KINDS`). A mod's files sit over vanilla's and below a
/// world's data packs. Vanilla's biomes and terrain are never read from mods
/// (`worldgen_entry`): they would change ordinary worlds.
pub(super) const WORLDGEN_BUNDLES: [(&str, &str); 12] = [
    ("biome", BIOMES),
    ("carver", CARVERS),
    ("structure", "worldgen/structures.json"),
    ("structure_set", "worldgen/structure_sets.json"),
    ("template_pool", "worldgen/template_pools.json"),
    ("processor_list", "worldgen/processor_lists.json"),
    ("feature", "worldgen/features.json"),
    ("placed_feature", "worldgen/placed_features.json"),
    ("noise", NOISES),
    ("density_function", DENSITIES),
    ("noise_settings", "worldgen/settings.json"),
    ("world_preset", "worldgen/world_presets.json"),
];
/// The kinds that shape terrain: read from a mod's own namespaces only.
pub(super) const TERRAIN_KINDS: [&str; 4] = [
    "noise",
    "density_function",
    "noise_settings",
    "world_preset",
];
pub(super) const NOISES: &str = "worldgen/noises.json";
pub(super) const DENSITIES: &str = "worldgen/densities.json";

/// The registry of `command-registries.json` that each bundle's ids join,
/// for the commands that suggest them (`/locate`, `/place`).
pub(super) const COMMAND_REGISTRIES: [(&str, &str); 7] = [
    (BIOMES, "minecraft:worldgen/biome"),
    ("worldgen/structures.json", "minecraft:worldgen/structure"),
    (
        "worldgen/structure_sets.json",
        "minecraft:worldgen/structure_set",
    ),
    (
        "worldgen/template_pools.json",
        "minecraft:worldgen/template_pool",
    ),
    (
        "worldgen/processor_lists.json",
        "minecraft:worldgen/processor_list",
    ),
    ("worldgen/features.json", "minecraft:worldgen/feature"),
    (
        "worldgen/placed_features.json",
        "minecraft:worldgen/placed_feature",
    ),
];

/// A mod file that adds to a worldgen bundle: (bundle, id).
pub(super) fn worldgen_entry(file: &str) -> Option<(&'static str, String)> {
    // `data/<ns>/worldgen/...` only: NeoForge's data maps sit deeper
    // (`data/<ns>/data_maps/worldgen/biome/`) and are no worldgen of their own.
    let (ns, rest) = file.strip_prefix("data/")?.split_once('/')?;
    let rest = rest.strip_prefix("worldgen/")?;
    let (kind, path) = rest.split_once('/')?;
    if ns == "minecraft" && (kind == "biome" || TERRAIN_KINDS.contains(&kind)) {
        return None;
    }
    let (_, bundle) = WORLDGEN_BUNDLES.iter().find(|(k, _)| *k == kind)?;
    Some((bundle, format!("{ns}:{}", path.strip_suffix(".json")?)))
}

/// A mod's own level stem, dimension type or multi-noise parameter list:
/// (registry, id). No prepared bundle holds these, so the content root keeps
/// them in `mod_layer_file`, which `worldgen_overrides_in` reads.
pub(super) fn mod_layer_entry(file: &str) -> Option<(&'static str, String)> {
    let (ns, rest) = file.strip_prefix("data/")?.split_once('/')?;
    if ns == "minecraft" {
        return None;
    }
    let (bundle, path) = [
        ("dimension/", DIMENSIONS),
        ("dimension_type/", DIMENSION_TYPES),
        (
            "worldgen/multi_noise_biome_source_parameter_list/",
            MULTI_NOISE_PARAMETER_LISTS,
        ),
    ]
    .into_iter()
    .find_map(|(folder, bundle)| Some((bundle, rest.strip_prefix(folder)?)))?;
    let id = format!("{ns}:{}", path.strip_suffix(".json")?);
    // A level's id is a folder of the world.
    horizon_core::level_id::valid_level_id(&id).then_some((bundle, id))
}

/// Why a mod's worldgen file that neither `worldgen_entry` nor
/// `mod_layer_entry` takes is not read; None for any other file.
pub(super) fn ignored_worldgen(file: &str) -> Option<&'static str> {
    let (ns, rest) = file.strip_prefix("data/")?.split_once('/')?;
    let worldgen = ["worldgen/", "dimension/", "dimension_type/"];
    if !rest.ends_with(".json") || !worldgen.iter().any(|folder| rest.starts_with(folder)) {
        return None;
    }
    Some(if ns == "minecraft" {
        "a mod may not change vanilla's terrain; a world's data pack may"
    } else {
        "the world generator does not read this file from mods"
    })
}

/// The text of a mod's terrain file, or why it can't be used. The world reads
/// these registries whole, so one bad file would stop every world.
pub(super) fn readable_terrain(
    bundle: &str,
    bytes: Vec<u8>,
) -> std::result::Result<String, String> {
    let text = String::from_utf8(bytes).map_err(|e| e.to_string())?;
    let value: serde_json::Value = serde_json::from_str(&text).map_err(|e| e.to_string())?;
    let preset = value["preset"].as_str().unwrap_or_default();
    let preset = horizon_core::identifier::parse_or_keep(preset);
    let known = ["minecraft:overworld", "minecraft:nether"].contains(&preset.as_str());
    if bundle == MULTI_NOISE_PARAMETER_LISTS && !known {
        return Err(format!("unknown preset {preset:?}"));
    }
    Ok(text)
}

/// A mod's noises and density functions: (bundle, id, text).
pub(super) type Terrain = Vec<(&'static str, String, String)>;

/// The other mod that owns the namespace of `m`'s terrain `file`. A package's own files are held
/// to its namespaces, but a jar it carries may hold any.
pub(super) fn terrain_owner<'a>(
    mods: &'a [ContentMod],
    m: &ContentMod,
    file: &str,
) -> Option<&'a str> {
    let namespace = file.split('/').nth(1)?;
    let owns = |m: &ContentMod| m.content.namespaces.iter().any(|n| n == namespace);
    if owns(m) {
        return None;
    }
    mods.iter().find(|other| owns(other)).map(|m| m.id.as_str())
}

/// The noises and density functions of each mod (`mods`, lowest first) that
/// decode over vanilla's. The world decodes all of them when it starts, so a
/// mod with one it can't read is left out of both. One mod may name another's.
/// Of a mod's entries with the same id, the last is its own (`load_layers`).
pub(super) fn decodable_densities(
    base: &Path,
    mods: Vec<(String, Terrain)>,
    warnings: &mut Vec<String>,
) -> Result<Terrain> {
    if !base.join(NOISES).exists() || !base.join(DENSITIES).exists() {
        return Ok(Vec::new());
    }
    let bundle = |name: &str| -> Result<BTreeMap<String, String>> {
        Ok(serde_json::from_slice(&fs::read(base.join(name))?)?)
    };
    let vanilla = (bundle(NOISES)?, bundle(DENSITIES)?);
    let mods: Vec<(String, Terrain)> = mods
        .into_iter()
        .map(|(id, entries)| {
            let last: BTreeMap<_, _> = entries.into_iter().map(|(b, i, t)| ((b, i), t)).collect();
            (id, last.into_iter().map(|((b, i), t)| (b, i, t)).collect())
        })
        .collect();
    // What vanilla's and the mods `taken` marks fail to decode with.
    let refusal = |taken: &[bool]| {
        let (mut noises, mut densities) = vanilla.clone();
        for ((_, entries), _) in mods.iter().zip(taken).filter(|(_, taken)| **taken) {
            for (bundle, id, text) in entries {
                // Another mod's entry of the same id must not hide it.
                if text.is_empty() {
                    return Some(format!("{id} can't be read"));
                }
                let into = if *bundle == NOISES {
                    &mut noises
                } else {
                    &mut densities
                };
                into.insert(id.clone(), text.clone());
            }
        }
        horizon_world::worldgen::density::DensityRegistry::from_json(&noises, &densities)
            .err()
            .map(|e| e.to_string())
    };
    let mut taken = vec![true; mods.len()];
    if refusal(&taken).is_some() {
        taken.fill(false);
        // `taken` with mod `i` and the mods whose files the decoder asks for by name, and what
        // that still fails to decode with. Only the decoder knows which strings are references.
        let joined = |taken: &[bool], i: usize| {
            let mut with = taken.to_vec();
            with[i] = true;
            loop {
                let Some(error) = refusal(&with) else {
                    return (with, None);
                };
                let mut grew = false;
                if let Some((kind, missing)) = error.rsplit_once(" reference: ") {
                    // A noise and a density function may share an id.
                    let wanted = if kind.ends_with("noise") {
                        NOISES
                    } else {
                        DENSITIES
                    };
                    for (with, (_, entries)) in with.iter_mut().zip(&mods) {
                        let has =
                            |(b, id, _): &(&str, String, String)| *b == wanted && id == missing;
                        if !*with && entries.iter().any(has) {
                            (*with, grew) = (true, true);
                        }
                    }
                }
                if !grew {
                    return (with, Some(error));
                }
            }
        };
        loop {
            let before = taken.clone();
            for i in 0..mods.len() {
                if let (with, None) = joined(&taken, i) {
                    taken = with;
                }
            }
            if taken == before {
                break;
            }
        }
        for i in 0..mods.len() {
            if !taken[i] {
                warnings.push(format!(
                    "mod {}: its noises and density functions are left out: {}",
                    mods[i].0,
                    joined(&taken, i).1.unwrap_or_default()
                ));
            }
        }
    }
    Ok(mods
        .into_iter()
        .zip(taken)
        .filter(|(_, taken)| *taken)
        .flat_map(|((_, entries), _)| entries)
        .collect())
}

/// The key of a mod's structure set, template pool or processor list file
/// that adds its entries to other sets, pools or lists (vanilla's, another
/// mod's) instead of being one of its own. Vanilla data never has it.
pub(super) const ADD_TO: &str = "horizon:add_to";
/// An addition's place among the others (lower first; 1000 by default), as
/// Lithostitched's modifiers' `priority`.
pub(super) const PRIORITY: &str = "horizon:priority";
/// The bundles a mod may add to, and the list each entry goes into.
pub(super) const ADDABLE: [(&str, &str); 3] = [
    ("worldgen/structure_sets.json", "structures"),
    ("worldgen/template_pools.json", "elements"),
    ("worldgen/processor_lists.json", "processors"),
];

/// A mod file's additions (`horizon:add_to`): its entries appended to the
/// list of each set, pool or processor list it names, as Lithostitched's
/// `add_structure_set_entries`, `add_template_pool_elements` and
/// `add_processor_list_processors` do for NeoForge and Fabric packs.
pub(super) struct Addition {
    targets: Vec<String>,
    list: &'static str,
    entries: Vec<J>,
    pub(super) priority: i64,
}
impl Addition {
    /// What a mod file of `bundle` adds, if it is an addition file.
    pub(super) fn read(bundle: &str, text: &str) -> Result<Option<Self>> {
        let Some((_, list)) = ADDABLE.iter().find(|(b, _)| *b == bundle) else {
            return Ok(None);
        };
        if !text.contains(ADD_TO) {
            return Ok(None);
        }
        let doc: J = serde_json::from_str(text)?;
        let Some(targets) = doc.get(ADD_TO) else {
            return Ok(None);
        };
        let targets = match targets {
            J::Str(s) => vec![s.clone()],
            J::Arr(a) => a
                .iter()
                .map(|v| match v {
                    J::Str(s) => Some(s.clone()),
                    _ => None,
                })
                .collect::<Option<_>>()
                .ok_or(format!("{ADD_TO}: not a list of ids"))?,
            _ => return Err(format!("{ADD_TO}: not an id or a list of ids").into()),
        };
        let Some(J::Arr(entries)) = doc.get(list) else {
            return Err(format!("{ADD_TO} without a {list} list").into());
        };
        let priority = match doc.get(PRIORITY) {
            None => 1000,
            Some(J::Num(n)) => n.as_i64().ok_or(format!("{PRIORITY}: not an integer"))?,
            Some(_) => return Err(format!("{PRIORITY}: not an integer").into()),
        };
        Ok(Some(Self {
            targets,
            list,
            entries: entries.clone(),
            priority,
        }))
    }
    /// Appends the entries to each target in the bundle `doc` (id → the
    /// file's text). A target nobody defines is skipped, as a tag entry
    /// naming an unknown id is.
    pub(super) fn apply(&self, doc: &mut J) -> Result<()> {
        for target in &self.targets {
            let Some(J::Str(text)) = doc.get(target) else {
                continue;
            };
            let mut v: J = serde_json::from_str(text).map_err(|e| format!("{target}: {e}"))?;
            let Some(J::Arr(list)) = v.get_mut(self.list) else {
                continue;
            };
            list.extend(self.entries.iter().cloned());
            doc.set(target, J::Str(serde_json::to_string(&v)?));
        }
        Ok(())
    }
}

/// Applies `additions` to the bundle `doc` by priority (lower first); equal priorities keep the
/// order given, which is mod order, then file order.
pub(super) fn apply_additions(doc: &mut J, additions: &mut [Addition]) -> Result<()> {
    additions.sort_by_key(|a| a.priority);
    additions.iter().try_for_each(|a| a.apply(doc))
}

/// The worldgen loader's bundles of biomes and of placed feature tags.
pub(super) const BIOMES: &str = "worldgen/biomes.json";
pub(super) const FEATURE_TAGS: &str = "worldgen/feature_tags.json";
pub(super) const PLACED_FEATURES: &str = "worldgen/placed_features.json";
pub(super) const CARVERS: &str = "worldgen/carvers.json";

/// Rewrites the biome bundle with the mods' biome modifiers. `biome_doc`,
/// `biome_tags` and `placed` are the bundles as the mods left them (`None`: the base's).
pub(super) fn place_in_biomes(
    base: &Path,
    overlay: &Overlay<'_>,
    modifiers: &[biomes::Modifier],
    enabled_mods: Vec<String>,
    biome_doc: Option<J>,
    biome_tags: Option<J>,
    placed: Option<J>,
    tags: &BTreeMap<String, TagMerge>,
    warnings: &mut Vec<String>,
) -> Result<()> {
    let bundle = |doc: Option<J>, name: &str| -> Result<BTreeMap<String, String>> {
        let doc = match doc {
            Some(doc) => doc,
            None if base.join(name).exists() => read_json(&base.join(name))?,
            None => return Ok(BTreeMap::new()),
        };
        let J::Obj(entries) = doc else {
            return Err(format!("{name}: not an object").into());
        };
        Ok(entries
            .into_iter()
            .filter_map(|(k, v)| match v {
                J::Str(text) => Some((k, text)),
                _ => None,
            })
            .collect())
    };
    if !base.join(BIOMES).exists() {
        return Err(format!("biome modifiers need {BIOMES}").into());
    }
    let mut doc = match biome_doc {
        Some(doc) => doc,
        None => read_json(&base.join(BIOMES))?,
    };
    let biome_tags = bundle(biome_tags, BIOME_TAGS)?;
    let placed: BTreeSet<String> = bundle(placed, PLACED_FEATURES)?.into_keys().collect();
    let feature_tags = bundle(None, FEATURE_TAGS)?;
    let (entity_categories, entity_tags) = modifier_entities(base, overlay, tags)?;
    // The carvers bundle with the mods' own carvers, written before this
    // (`WORLDGEN_BUNDLES`), so a modifier may add one of them.
    let mut carvers = out_path(overlay, CARVERS);
    if !carvers.exists() {
        carvers = base.join(CARVERS);
    }
    let carver_ids = biomes::carver_ids(&carvers)?;
    let mut saved = SavedModifiers {
        carver_ids,
        carver_tags: modifier_tags(base, overlay, tags, "worldgen/carver")?,
        enabled_mods,
        modifiers: modifiers.iter().map(|m| m.source.clone()).collect(),
        unmodified: BTreeMap::new(),
        feature_tags,
        entity_categories,
        entity_tags,
    };
    let before = doc.clone();
    for (id, text) in saved.apply(&mut doc, modifiers, &biome_tags, &placed, warnings)? {
        if let Some(J::Str(old)) = before.get(&id) {
            saved.unmodified.insert(id.clone(), old.clone());
        }
        if let Some((ns, path)) = id.split_once(':') {
            let file = format!("data/{ns}/worldgen/biome/{path}.json");
            overlay.write(&file, text.as_bytes())?;
        }
    }
    biomes::write_state(overlay, &saved, &doc, modifiers)
}

pub(super) fn modifier_entities(
    base: &Path,
    overlay: &Overlay<'_>,
    tags: &BTreeMap<String, TagMerge>,
) -> Result<(BTreeMap<String, String>, BTreeMap<String, String>)> {
    let entities_path = out_path(overlay, "entity-types.json");
    let entity_categories: BTreeMap<String, String> = match entities_path.exists() {
        true => match read_json(&entities_path)? {
            J::Obj(entries) => entries
                .into_iter()
                .map(|(k, v)| {
                    let cat = v
                        .get("category")
                        .and_then(J::as_str)
                        .unwrap_or("misc")
                        .to_owned();
                    (k, cat)
                })
                .collect(),
            _ => return Err("entity-types.json: not an object".into()),
        },
        false => BTreeMap::new(),
    };
    let entity_tags = modifier_tags(base, overlay, tags, "entity_type")?;
    Ok((entity_categories, entity_tags))
}

pub(super) fn modifier_tags(
    base: &Path,
    overlay: &Overlay<'_>,
    tags: &BTreeMap<String, TagMerge>,
    registry: &str,
) -> Result<BTreeMap<String, String>> {
    let mut result = BTreeMap::new();
    for ns in fs::read_dir(base.join("data"))
        .into_iter()
        .flatten()
        .flatten()
    {
        let dir = ns.path().join("tags").join(registry);
        if !dir.is_dir() {
            continue;
        }
        for file in &crate::json_folder::read(&dir)?.files {
            result.insert(
                format!("{}:{}", ns.file_name().to_string_lossy(), file.name),
                std::str::from_utf8(file.bytes()?)?.to_owned(),
            );
        }
    }
    let prefix = format!("/tags/{registry}/");
    for file in tags.keys() {
        if let Some((ns, path)) = file
            .strip_prefix("data/")
            .and_then(|s| s.split_once(&prefix))
            .and_then(|(ns, p)| Some((ns, p.strip_suffix(".json")?)))
        {
            result.insert(
                format!("{ns}:{path}"),
                fs::read_to_string(out_path(overlay, file))?,
            );
        }
    }
    Ok(result)
}

/// In a content root with biome modifiers: what applying them again over a
/// world's data packs takes (`biome_modifiers_over_packs`).
pub(super) const MODIFIERS: &str = "biome-modifiers.json";

#[derive(Serialize, Deserialize)]
pub(super) struct SavedModifiers {
    pub(super) enabled_mods: Vec<String>,
    /// Each modifier's mod, file and text, in the order they apply.
    pub(super) modifiers: Vec<[String; 3]>,
    /// The biomes the modifiers changed, as they were before.
    pub(super) unmodified: BTreeMap<String, String>,
    pub(super) feature_tags: BTreeMap<String, String>,
    pub(super) entity_categories: BTreeMap<String, String>,
    pub(super) entity_tags: BTreeMap<String, String>,
    #[serde(default)]
    pub(super) carver_ids: BTreeSet<String>,
    #[serde(default)]
    pub(super) carver_tags: BTreeMap<String, String>,
}

impl SavedModifiers {
    pub(super) fn apply(
        &self,
        doc: &mut J,
        modifiers: &[biomes::Modifier],
        biome_tags: &BTreeMap<String, String>,
        placed: &BTreeSet<String>,
        warnings: &mut Vec<String>,
    ) -> Result<Vec<(String, String)>> {
        let biome_ids: BTreeSet<String> = match &*doc {
            J::Obj(o) => o.iter().map(|(k, _)| k.clone()).collect(),
            _ => return Err(format!("{BIOMES}: not an object").into()),
        };
        let entity_ids: BTreeSet<String> = self.entity_categories.keys().cloned().collect();
        let registries = biomes::Registries::of(
            &biome_ids,
            biome_tags,
            placed,
            &self.feature_tags,
            (&entity_ids, &self.entity_tags),
            (&self.carver_ids, &self.carver_tags),
        );
        biomes::apply(
            doc,
            modifiers,
            &registries,
            &self.entity_categories,
            warnings,
        )
    }
}

/// A world's data packs (`packs`) with the content root `root`'s biome
/// modifiers applied over them. Modifiers apply once every data
/// pack is in, to the final biomes and tags: a pack's file for a biome
/// (Terralith's `minecraft:plains`) keeps the mods' features and spawns, and
/// a pack's biome its tags put under a modifier's selector gets them too.
/// `None` when the root's biomes stand: no modifiers, or nothing declared and packs that bring
/// no biome and no tag. `declared` are mods' code modifiers (mod, file, text), applied last.
pub fn biome_modifiers_over_packs(
    root: &Path,
    packs: &horizon_world::worldgen::overrides::WorldgenOverrides,
    declared: &[[String; 3]],
) -> Result<Option<horizon_world::worldgen::overrides::WorldgenOverrides>> {
    let Some(bytes) = biomes::saved_bytes(root, packs, declared) else {
        return Ok(None);
    };
    let mut saved: SavedModifiers =
        serde_json::from_slice(&bytes).map_err(|e| format!("{MODIFIERS}: {e}"))?;
    let read = |name: &str| -> Result<BTreeMap<String, String>> {
        match fs::read(root.join(name)) {
            Ok(b) => Ok(serde_json::from_slice(&b).map_err(|e| format!("{name}: {e}"))?),
            Err(_) => Ok(BTreeMap::new()),
        }
    };
    let mut warnings = Vec::new();
    let mut modifiers = Vec::new();
    for [m, file, text] in &saved.modifiers {
        modifiers.extend(biomes::Modifier::read(m, file, text, &mut warnings)?);
    }
    for [m, file, text] in declared {
        modifiers.extend(biomes::Modifier::read_declared(
            m,
            file,
            text,
            &mut warnings,
        )?);
    }
    // What the generator reads without the modifiers over the packs.
    let packed = packs.apply("biomes", read(BIOMES)?);
    let mut start = packed.clone();
    for (id, text) in &saved.unmodified {
        if packs.entries("biomes").all(|(p, _)| p != id) {
            start.insert(id.clone(), text.clone());
        }
    }
    let mut doc = J::Obj(start.into_iter().map(|(id, t)| (id, J::Str(t))).collect());
    // Pack tag files after the root's, as the worldgen loader merges them.
    let mut biome_tags = read(BIOME_TAGS)?;
    for (id, pack, json) in packs.tags("biome_tags") {
        let tag: J = match serde_json::from_str(json) {
            Ok(tag) => tag,
            Err(e) => {
                warnings.push(format!("{pack}: tag {id}: {e}"));
                continue;
            }
        };
        let (values, remove) = (tag_list(&tag, "values"), tag_list(&tag, "remove"));
        let replaced = matches!(tag.get("replace"), Some(J::Bool(true)));
        let old = if replaced {
            None
        } else {
            biome_tags.get(id).map(String::as_str)
        };
        let layers = [load_conditions::TagLayers { values, remove }];
        let merged = merge_tag(
            old,
            &layers,
            replaced,
            id,
            &horizon_world::conditions::LoadConditions::new(
                saved.enabled_mods.iter().map(String::as_str),
            ),
        )?;
        biome_tags.insert(id.to_owned(), merged);
    }
    let placed = packs
        .apply("placed_features", read(PLACED_FEATURES)?)
        .into_keys()
        .collect();
    carver_registry::refresh(&mut saved, packs)?;
    saved.apply(&mut doc, &modifiers, &biome_tags, &placed, &mut warnings)?;
    for warning in warnings {
        log::warn!("Horizon: biome modifiers over data packs: {warning}");
    }
    let mut out = packs.clone();
    if let J::Obj(entries) = doc {
        for (id, text) in entries {
            if let J::Str(text) = text
                && packed.get(&id) != Some(&text)
            {
                out.set("biomes", &id, text);
            }
        }
    }
    Ok(Some(out))
}

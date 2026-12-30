//! The mods a world was saved with: the code mods in `level.dat`'s `fml.LoadingModList`, the
//! list NeoForge keeps, and how it compares with the mods loaded now (`ModMismatchEvent`); and
//! Horizon's own records beside it, with the check before a world opens (arismoko/horizon#3856).
//!
//! `level.dat`'s root `horizon` compound, beside `fml`, records the content mods the world was
//! saved with (`ContentModList`, the same `{ModId, ModVersion}` compounds as
//! `fml.LoadingModList`), the namespaces of the mod block states registered when it was saved
//! (`BlockNamespaces`), the namespaces with entries in persistent registries (`RegistryNamespaces`)
//! along with the saved mod ids those namespaces cover (`RegistryMods`), and the game commit that
//! last saved it (`LastSavedCommit`). Before a world opens, [`problems`] names each saved mod that
//! is no longer loaded or is loaded at another version, each saved block namespace that nothing
//! registers now, and each saved persistent-registry namespace that nothing registers now: opening
//! the world with a mod missing turns those blocks into air, or drops the items and entities they
//! name, with what they hold, for good.
//!
//! A mod's `without_mod` fields name the vanilla block or item read in place of one of its own
//! when it is not loaded. They are recorded as `WithoutMod` while the mod is loaded, kept after
//! it is gone (a chunk not loaded since still names its blocks), and installed when the world
//! opens ([`install_replacements`]).
use super::{Level, Tag, compound_or_empty, put, string, text};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    sync::{Mutex, RwLock},
};

/// A code mod as the list names it: one `{ModId, ModVersion}` compound.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModRecord {
    pub id: String,
    /// The mod's `horizon-mod.toml` version; `""` when it wasn't known.
    pub version: String,
}

/// The code mods this process loaded, once the game's start said which.
static LOADED: RwLock<Option<Vec<ModRecord>>> = RwLock::new(None);

/// Loaded code mod ids that `level.dat`'s `fml.LoadingModList` leaves out: built-in client
/// mods, which ship with a client executable and are not world content.
static UNRECORDED: RwLock<Option<Vec<String>>> = RwLock::new(None);

/// The code mods loaded now, in load order, each with its version (`""` when unknown). Every
/// `level.dat` written from here on records them except the ids [`set_unrecorded`] names. The
/// game's start says it once. Returns the list it replaced: the list is the whole process's, so
/// a test that sets one puts that back.
pub fn set_loaded(mods: Option<Vec<ModRecord>>) -> Option<Vec<ModRecord>> {
    std::mem::replace(
        &mut *LOADED.write().unwrap_or_else(|e| e.into_inner()),
        mods,
    )
}

/// The loaded code mod ids to leave out of `fml.LoadingModList` when a world is saved. They
/// stay in [`loaded`], so a world already saved with one still finds it loaded. Returns the list
/// it replaced.
pub fn set_unrecorded(ids: Option<Vec<String>>) -> Option<Vec<String>> {
    std::mem::replace(
        &mut *UNRECORDED.write().unwrap_or_else(|e| e.into_inner()),
        ids,
    )
}

/// The loaded mods `set_loaded` gave; `None` before it (a tool or a test that didn't say).
pub fn loaded() -> Option<Vec<ModRecord>> {
    LOADED.read().unwrap_or_else(|e| e.into_inner()).clone()
}

/// The code mods a level.dat's root lists; `None` without the list (vanilla, or saved before
/// Horizon wrote it).
fn saved_code(data: &Tag) -> Option<Vec<ModRecord>> {
    let Some(Tag::List(mods)) = data.get("fml").and_then(|fml| fml.get("LoadingModList")) else {
        return None;
    };
    Some(records(mods))
}

/// The code mods, then the content mods, a level.dat's root lists; `None` without either list.
pub(super) fn saved(data: &Tag) -> Option<Vec<ModRecord>> {
    let content = horizon_records(data).content_mods;
    match (saved_code(data), content) {
        (None, None) => None,
        (code, content) => Some(code.into_iter().chain(content).flatten().collect()),
    }
}

/// The mods a `{ModId, ModVersion}` list names; a missing or malformed field reads as `""`.
pub(super) fn records(list: &[Tag]) -> Vec<ModRecord> {
    list.iter()
        .map(|entry| ModRecord {
            id: text(entry.get("ModId")).unwrap_or_default(),
            version: text(entry.get("ModVersion")).unwrap_or_default(),
        })
        .collect()
}

/// `mods` as a `{ModId, ModVersion}` list.
pub(super) fn list(mods: &[ModRecord]) -> Tag {
    Tag::List(
        mods.iter()
            .map(|m| Tag::compound([("ModId", string(&m.id)), ("ModVersion", string(&m.version))]))
            .collect(),
    )
}

/// Puts the loaded mods' list into `data`'s `fml`, in place of the one there, keeping the rest
/// of `fml` (left as it is while the loaded mods aren't known), and Horizon's records into its
/// `horizon` compound.
pub(super) fn write(data: &mut Tag) {
    let had_saved_list = saved(data).is_some();
    if let Some(mods) = loaded() {
        let unrecorded = UNRECORDED
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
            .unwrap_or_default();
        write_list(data, &recorded_code_mods(&mods, &unrecorded));
    }
    write_horizon(data, had_saved_list);
}

/// `mods` without the `unrecorded` ids, keeping order.
fn recorded_code_mods(mods: &[ModRecord], unrecorded: &[String]) -> Vec<ModRecord> {
    mods.iter()
        .filter(|m| !unrecorded.contains(&m.id))
        .cloned()
        .collect()
}

/// `write` with the list given. An empty list is omitted so unmodded saves do not
/// add an empty `fml.LoadingModList` tag that vanilla never writes.
fn write_list(data: &mut Tag, mods: &[ModRecord]) {
    if mods.is_empty() {
        if let Tag::Compound(root) = data
            && let Some(Tag::Compound(fml)) = root.get_mut(&"fml".into())
        {
            fml.remove(&"LoadingModList".into());
            if fml.is_empty() {
                root.remove(&"fml".into());
            }
        }
        return;
    }
    let mut fml = compound_or_empty(data.get("fml").cloned());
    put(&mut fml, "LoadingModList", list(mods));
    put(data, "fml", fml);
}

/// Whether `saved` and `current` name different versions: parsed when both parse, else
/// compared as written.
fn version_differs(saved: &str, current: &str) -> bool {
    match (
        horizon_mod_package::dependencies::parse_version(saved),
        horizon_mod_package::dependencies::parse_version(current),
    ) {
        (Ok(saved), Ok(current)) => saved != current,
        _ => saved != current,
    }
}

/// The saved mods that differ from `loaded`, NeoForge's `ModMismatchEvent`: one saved with another
/// version (including an unknown saved version) or no longer loaded. A mod loaded now that the
/// world wasn't saved with is no mismatch.
pub(super) fn mismatches<'a>(
    saved: impl IntoIterator<Item = &'a ModRecord>,
    loaded: &[ModRecord],
) -> Vec<mod_api::ModMismatch> {
    saved
        .into_iter()
        .filter_map(|saved| {
            if saved.id == "minecraft" {
                return None;
            }
            let current = loaded.iter().find(|m| m.id == saved.id);
            let differs =
                current.is_none_or(|current| version_differs(&saved.version, &current.version));
            differs.then(|| mod_api::ModMismatch {
                mod_id: saved.id.clone(),
                saved_version: saved.version.clone(),
                current_version: current.map(|m| m.version.clone()),
            })
        })
        .collect()
}

impl Level {
    /// The saved code and content mods that differ from `loaded` (the code and content mods
    /// loaded now): [`mismatches`]. A world without either list has none.
    pub fn mod_mismatches(&self, loaded: &[ModRecord]) -> Vec<mod_api::ModMismatch> {
        mismatches(self.saved_mods.iter().flatten(), loaded)
    }
}

/// The root compound Horizon keeps its own world records in.
pub const COMPOUND: &str = "horizon";
const CONTENT_MODS: &str = "ContentModList";
const BLOCK_NAMESPACES: &str = "BlockNamespaces";
const REGISTRY_NAMESPACES: &str = "RegistryNamespaces";
/// The saved mod ids `RegistryNamespaces` was read from. An older build that kept a stale
/// `RegistryNamespaces` while updating the saved mod lists could otherwise hide a newly added
/// persistent registry-only mod; a saved mod absent from this list is counted as a loss.
const REGISTRY_MODS: &str = "RegistryMods";
/// The namespaces of mod entries in the persistent registries and data-driven world registry
/// files this process registers, once startup said which.
static REGISTRY_NAMESPACE_LIST: RwLock<Option<Vec<String>>> = RwLock::new(None);
const BUILD_COMMIT: &str = "LastSavedCommit";
const WITHOUT_MOD: &str = "WithoutMod";

/// The vanilla blocks and items that stand in for mod ones whose mod is not loaded.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Replacements {
    /// Mod block id to vanilla block id.
    pub blocks: BTreeMap<String, String>,
    /// Mod item id to vanilla item id.
    pub items: BTreeMap<String, String>,
    /// Namespaces named above that also have content with nothing to stand in for it, or a block
    /// whose stand-in cannot use what it holds ([`unreadable_block_entity`]).
    pub partial: BTreeSet<String>,
}

/// How much of a missing mod's content has a vanilla stand-in ([`Replacements`]).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Plain {
    #[default]
    None,
    Some,
    All,
}

fn namespace_of(id: &str) -> &str {
    id.split_once(':')
        .map_or("minecraft", |(namespace, _)| namespace)
}

impl Replacements {
    /// The namespaces with a replaced block or item.
    fn namespaces(&self) -> BTreeSet<&str> {
        self.blocks
            .keys()
            .chain(self.items.keys())
            .map(|id| namespace_of(id))
            .collect()
    }

    /// How much of `namespace` these cover.
    pub fn coverage(&self, namespace: &str) -> Plain {
        if !self.namespaces().contains(namespace) {
            Plain::None
        } else if self.partial.contains(namespace) {
            Plain::Some
        } else {
            Plain::All
        }
    }

    /// The declared replacements this start can use: those whose vanilla id exists, with
    /// [`Replacements::partial`] worked out from everything registered. `blocks` and `items` are
    /// every registered name of each; `others` the namespaces with any other saved content.
    pub fn resolve<'a>(
        &self,
        blocks: impl IntoIterator<Item = &'a str>,
        items: impl IntoIterator<Item = &'a str>,
        others: impl IntoIterator<Item = &'a str>,
    ) -> Self {
        let blocks: BTreeSet<&str> = blocks.into_iter().collect();
        let items: BTreeSet<&str> = items.into_iter().collect();
        let usable = |declared: &BTreeMap<String, String>, kind: &str, known: &BTreeSet<&str>| {
            declared
                .iter()
                .filter(|(id, to)| {
                    let known = known.contains(to.as_str());
                    if !known {
                        log::warn!("Horizon: {id}: without_mod: there is no {kind} {to}");
                    }
                    known
                })
                .map(|(id, to)| (id.clone(), to.clone()))
                .collect::<BTreeMap<_, _>>()
        };
        let mut resolved = Self {
            blocks: usable(&self.blocks, "block", &blocks),
            items: usable(&self.items, "item", &items),
            partial: BTreeSet::new(),
        };
        let lost = (blocks.iter())
            .filter(|name| !resolved.blocks.contains_key(**name))
            .chain((items.iter()).filter(|name| !resolved.items.contains_key(**name)))
            .map(|name| namespace_of(name))
            .chain(others);
        let replaced = resolved.namespaces();
        let mut partial: BTreeSet<String> = lost
            .filter(|namespace| replaced.contains(namespace))
            .map(str::to_owned)
            .collect();
        partial.extend(
            (resolved.blocks.iter())
                .filter(|(id, to)| unreadable_block_entity(id, to).is_some())
                .map(|(id, _)| namespace_of(id).to_owned()),
        );
        resolved.partial = partial;
        resolved
    }

    /// Without the ids of `loaded` namespaces.
    fn without(mut self, loaded: &BTreeSet<&str>) -> Self {
        self.blocks
            .retain(|id, _| !loaded.contains(namespace_of(id)));
        self.items
            .retain(|id, _| !loaded.contains(namespace_of(id)));
        self.partial
            .retain(|namespace| !loaded.contains(namespace.as_str()));
        self
    }
}

/// The block entity type of the block `id` when the one read in its place, `to`, has not that
/// one, so it cannot use what `id` saved. A mod block has its template's.
pub fn unreadable_block_entity(id: &str, to: &str) -> Option<String> {
    let kind = |block: &str| {
        let declared = crate::block_entity_types::type_for(block).map(str::to_owned);
        declared.or_else(|| {
            let held = crate::containers::BlockEntity::for_block(block)?;
            Some(super::block_entity_id(&held, block).to_owned())
        })
    };
    kind(id).filter(|held| kind(to).as_ref() != Some(held))
}

/// What the loaded mods' `without_mod` fields name, once startup said it.
static REPLACEMENTS: RwLock<Option<Replacements>> = RwLock::new(None);

/// The loaded mods' replacements, which every `level.dat` written from here on records.
/// Returns the ones it replaced, for a test to put back.
pub fn set_replacements(replacements: Option<Replacements>) -> Option<Replacements> {
    std::mem::replace(
        &mut *REPLACEMENTS.write().unwrap_or_else(|e| e.into_inner()),
        replacements,
    )
}

/// The replacements `set_replacements` gave; `None` before it.
pub fn replacements() -> Option<Replacements> {
    REPLACEMENTS
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
}

/// The replacements a `level.dat`'s root records.
pub fn replacements_in(root: &Tag) -> Replacements {
    let Some(record) = root.get(COMPOUND).and_then(|c| c.get(WITHOUT_MOD)) else {
        return Replacements::default();
    };
    let map = |key: &str| match record.get(key) {
        Some(Tag::Compound(map)) => map
            .iter()
            .filter_map(|(id, to)| Some((id.to_string_lossy(), text(Some(to))?)))
            .collect(),
        _ => BTreeMap::new(),
    };
    let partial = match record.get("Partial") {
        Some(Tag::List(namespaces)) => namespaces
            .iter()
            .filter_map(|namespace| text(Some(namespace)))
            .collect(),
        _ => BTreeSet::new(),
    };
    Replacements {
        blocks: map("Blocks"),
        items: map("Items"),
        partial,
    }
}

/// Records `current` in `root`, keeping what it says of namespaces not in `loaded`: those of
/// mods since removed.
fn write_replacements(root: &mut Tag, current: &Replacements, loaded: &[String]) {
    let mut loaded: BTreeSet<&str> = loaded.iter().map(String::as_str).collect();
    loaded.extend(current.namespaces());
    let mut record = replacements_in(root).without(&loaded);
    record.blocks.extend(current.blocks.clone());
    record.items.extend(current.items.clone());
    record.partial.extend(current.partial.clone());
    let mut compound = compound_or_empty(root.get(COMPOUND).cloned());
    if record.blocks.is_empty() && record.items.is_empty() {
        if let Tag::Compound(map) = &mut compound {
            map.remove(&WITHOUT_MOD.into());
        }
    } else {
        let map = |ids: &BTreeMap<String, String>| {
            Tag::Compound(
                ids.iter()
                    .map(|(id, to)| (id.as_str().into(), string(to)))
                    .collect(),
            )
        };
        let partial = record.partial.iter().map(|namespace| string(namespace));
        put(
            &mut compound,
            WITHOUT_MOD,
            Tag::compound([
                ("Blocks", map(&record.blocks)),
                ("Items", map(&record.items)),
                ("Partial", Tag::List(partial.collect())),
            ]),
        );
    }
    if matches!(&compound, Tag::Compound(map) if map.is_empty()) {
        if let Tag::Compound(map) = root {
            map.remove(&COMPOUND.into());
        }
    } else {
        put(root, COMPOUND, compound);
    }
}

/// Makes every block and item read from here on stand in the ones the world in `dir` records
/// for mods that are not loaded, in place of the last world's (`replaced_ids`). A world's open
/// does this before it reads anything saved.
pub fn install_replacements(dir: &Path, loaded: &Loaded) {
    let namespaces: BTreeSet<&str> = loaded
        .namespaces
        .iter()
        .chain(&loaded.registry_namespaces)
        .map(String::as_str)
        .collect();
    let record = super::read_level_dat(dir)
        .map_or_else(Replacements::default, |root| replacements_in(&root))
        .without(&namespaces);
    horizon_world::replaced_ids::set(record.blocks, record.items);
}

/// The content-only mods this process loaded, once startup said which.
static CONTENT: RwLock<Option<Vec<ModRecord>>> = RwLock::new(None);
/// The namespaces of the mod block states this process registers, once startup said which.
static NAMESPACES: RwLock<Option<Vec<String>>> = RwLock::new(None);

/// The content-only mods loaded now, each with its version (`""` when unknown): what every
/// `level.dat` written from here on records. Returns the list it replaced, for a test to put back.
pub fn set_content_mods(mods: Option<Vec<ModRecord>>) -> Option<Vec<ModRecord>> {
    std::mem::replace(
        &mut *CONTENT.write().unwrap_or_else(|e| e.into_inner()),
        mods,
    )
}

/// The content-only mods `set_content_mods` gave; `None` before it.
pub fn content_mods() -> Option<Vec<ModRecord>> {
    CONTENT.read().unwrap_or_else(|e| e.into_inner()).clone()
}

/// The mods this process left out though they are switched on.
static LEFT_OUT: RwLock<Vec<String>> = RwLock::new(Vec::new());

/// Adds mods the game's start left out though they are switched on: they or a mod they need didn't load.
/// A world whose saved mods aren't known may hold their blocks ([`missing`]).
pub fn leave_out(ids: impl IntoIterator<Item = String>) {
    let mut left_out = LEFT_OUT.write().unwrap_or_else(|e| e.into_inner());
    left_out.extend(ids);
    left_out.sort();
    left_out.dedup();
}

/// The block namespaces registered now, from the block names of the live registry; `minecraft`
/// is left out. Returns the list it replaced, for a test to put back.
pub fn set_block_namespaces(namespaces: Option<Vec<String>>) -> Option<Vec<String>> {
    std::mem::replace(
        &mut *NAMESPACES.write().unwrap_or_else(|e| e.into_inner()),
        namespaces,
    )
}

/// The block namespaces `set_block_namespaces` gave; `None` before it.
pub fn block_namespaces() -> Option<Vec<String>> {
    NAMESPACES.read().unwrap_or_else(|e| e.into_inner()).clone()
}

/// The sorted, distinct namespaces of `names` other than `minecraft`; a name without one is
/// vanilla's.
pub fn mod_namespaces<'a>(names: impl IntoIterator<Item = &'a str>) -> Vec<String> {
    let mut namespaces: Vec<String> = names
        .into_iter()
        .filter_map(|name| name.split_once(':').map(|(namespace, _)| namespace))
        .filter(|namespace| *namespace != "minecraft")
        .map(str::to_owned)
        .collect();
    namespaces.sort();
    namespaces.dedup();
    namespaces
}

/// `RegistryDataLoader.WORLD_REGISTRIES`' element folders (`Registries.elementsDirPath`),
/// sorted for `ResourceSource::list_under` and `list_kinds`. `dimension`
/// (`DIMENSION_REGISTRIES`) is not here: `onCreate` replaces it with the baked dimensions,
/// judged by `checkStability`. The entries of these registries are saved by id (mob variants,
/// biomes, trims, ...), so a content mod supplying any of them can lose saved content.
pub const WORLD_REGISTRY_DIRS: [&str; 52] = [
    "banner_pattern",
    "block_transformer",
    "cat_sound_variant",
    "cat_variant",
    "chat_type",
    "chicken_sound_variant",
    "chicken_variant",
    "cow_sound_variant",
    "cow_variant",
    "damage_type",
    "decorated_pot_pattern",
    "dialog",
    "dimension_type",
    "dispense_behavior",
    "enchantment",
    "enchantment_provider",
    "frog_variant",
    "instrument",
    "jukebox_song",
    "painting_variant",
    "pig_sound_variant",
    "pig_variant",
    "sulfur_cube_archetype",
    "test_environment",
    "test_instance",
    "timeline",
    "trade_set",
    "trial_spawner",
    "trim_material",
    "trim_pattern",
    "villager_trade",
    "wolf_sound_variant",
    "wolf_variant",
    "world_clock",
    "worldgen/biome",
    "worldgen/block_state_provider",
    "worldgen/carver",
    "worldgen/density_function",
    "worldgen/feature",
    "worldgen/flat_level_generator_preset",
    "worldgen/material_condition",
    "worldgen/material_rule",
    "worldgen/multi_noise_biome_source_parameter_list",
    "worldgen/noise",
    "worldgen/noise_settings",
    "worldgen/placed_feature",
    "worldgen/processor_list",
    "worldgen/structure",
    "worldgen/structure_set",
    "worldgen/template_pool",
    "worldgen/world_preset",
    "zombie_nautilus_variant",
];

/// The namespaces of the `data/` files in `changes` under [`WORLD_REGISTRY_DIRS`], other than
/// `minecraft`: the data-driven registry content a content mod supplies, recorded beside the
/// persistent registries because saved data names those entries by id.
pub fn registry_entry_namespaces(
    changes: &horizon_assets::resource_source::ResourceSource,
) -> Vec<String> {
    let mut namespaces: Vec<String> = changes
        .list_under("data", &WORLD_REGISTRY_DIRS)
        .into_iter()
        .filter_map(|name| {
            name.strip_prefix("data/")?
                .split_once('/')
                .map(|(namespace, _)| namespace.to_owned())
        })
        .filter(|namespace| namespace != "minecraft")
        .collect();
    namespaces.sort();
    namespaces.dedup();
    namespaces
}

/// The persistent-registry namespaces registered now; `minecraft` is left out. Returns the
/// list it replaced, for a test to put back.
pub fn set_registry_namespaces(namespaces: Option<Vec<String>>) -> Option<Vec<String>> {
    std::mem::replace(
        &mut *REGISTRY_NAMESPACE_LIST
            .write()
            .unwrap_or_else(|e| e.into_inner()),
        namespaces,
    )
}

/// The persistent-registry namespaces `set_registry_namespaces` gave; `None` before it.
pub fn registry_namespaces() -> Option<Vec<String>> {
    REGISTRY_NAMESPACE_LIST
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
}

/// The commit this build was made from, when the build knows it.
pub fn build_commit() -> Option<&'static str> {
    option_env!("HORIZON_COMMIT").filter(|commit| !commit.is_empty())
}

/// What a `level.dat`'s `horizon` compound says; each `None` when the world has none (vanilla,
/// or saved before Horizon wrote it).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HorizonRecords {
    pub content_mods: Option<Vec<ModRecord>>,
    pub block_namespaces: Option<Vec<String>>,
    pub registry_namespaces: Option<Vec<String>>,
    /// The saved mod ids whose content `registry_namespaces` covers. `None` for saves written
    /// before the coverage record existed.
    pub registry_mods: Option<Vec<String>>,
    /// The game commit that last saved the world. A malformed marker reads as none, with a log
    /// line.
    pub build_commit: Option<String>,
}

/// The records in `root`, a `level.dat`'s root.
pub fn horizon_records(root: &Tag) -> HorizonRecords {
    let Some(compound) = root.get(COMPOUND) else {
        return HorizonRecords::default();
    };
    let content_mods = match compound.get(CONTENT_MODS) {
        Some(Tag::List(mods)) => Some(records(mods)),
        _ => None,
    };
    let block_namespaces = match compound.get(BLOCK_NAMESPACES) {
        Some(Tag::List(namespaces)) => Some(
            namespaces
                .iter()
                .filter_map(|namespace| text(Some(namespace)))
                .collect(),
        ),
        _ => None,
    };
    let registry_namespaces = match compound.get(REGISTRY_NAMESPACES) {
        Some(Tag::List(namespaces)) => Some(
            namespaces
                .iter()
                .filter_map(|namespace| text(Some(namespace)))
                .collect(),
        ),
        _ => None,
    };
    let registry_mods = match compound.get(REGISTRY_MODS) {
        Some(Tag::List(mods)) => Some(mods.iter().filter_map(|id| text(Some(id))).collect()),
        _ => None,
    };
    let build_commit = match compound.get(BUILD_COMMIT) {
        None => None,
        Some(tag) => match text(Some(tag)) {
            Some(commit) if !commit.is_empty() => Some(commit),
            _ => {
                log::warn!("Horizon: level.dat's {COMPOUND}.{BUILD_COMMIT} is malformed; ignored");
                None
            }
        },
    };
    HorizonRecords {
        content_mods,
        block_namespaces,
        registry_namespaces,
        registry_mods,
        build_commit,
    }
}

/// The loaded code and content mod ids whose persistent-registry namespaces the current process
/// covers, sorted and distinct; `None` before startup recorded the namespaces.
fn covered_registry_mods() -> Option<Vec<String>> {
    registry_namespaces().map(|_| {
        let mut ids: Vec<String> = loaded()
            .unwrap_or_default()
            .into_iter()
            .chain(content_mods().unwrap_or_default())
            .map(|m| m.id)
            .collect();
        ids.sort();
        ids.dedup();
        ids
    })
}

/// Puts what this process loaded into `root`'s `horizon` compound, keeping its other keys: the
/// content mods, block namespaces and persistent-registry namespaces once startup said them
/// (left as they are before), and this build's commit (removed when the build does not know it,
/// so the marker never names an earlier build than the last one to save).
fn write_horizon(root: &mut Tag, had_saved_list: bool) {
    let namespaces = block_namespaces();
    let registries = registry_namespaces();
    let registry_mods = covered_registry_mods();
    let content = content_mods();
    write_with_preserved(
        root,
        content.as_deref(),
        namespaces.as_deref(),
        registries.as_deref(),
        registry_mods.as_deref(),
        build_commit(),
        had_saved_list,
    );
    if let Some(current) = replacements() {
        let loaded: Vec<String> = namespaces.into_iter().chain(registries).flatten().collect();
        write_replacements(root, &current, &loaded);
    }
}

/// `write` with what it records given. Empty lists and absent commits are omitted,
/// and the `horizon` root compound itself is omitted when nothing remains in it.
#[cfg(test)]
fn write_with(
    root: &mut Tag,
    content: Option<&[ModRecord]>,
    namespaces: Option<&[String]>,
    registries: Option<&[String]>,
    registry_mods: Option<&[String]>,
    commit: Option<&str>,
) {
    let had_saved_list = saved(root).is_some();
    write_with_preserved(
        root,
        content,
        namespaces,
        registries,
        registry_mods,
        commit,
        had_saved_list,
    );
}

/// `write_with` carrying whether `root` already had a saved mod list before `write_list` ran.
/// When a world already had a saved list and both lists are now empty, an empty
/// `horizon.ContentModList` is kept so `saved()` still returns `Some(vec![])` on reopen and
/// `check_mod_mismatch` preserves its one-call guarantee.
fn write_with_preserved(
    root: &mut Tag,
    content: Option<&[ModRecord]>,
    namespaces: Option<&[String]>,
    registries: Option<&[String]>,
    registry_mods: Option<&[String]>,
    commit: Option<&str>,
    had_saved_list: bool,
) {
    let mut compound = compound_or_empty(root.get(COMPOUND).cloned());
    if let Some(content) = content {
        if content.is_empty() {
            if let Tag::Compound(map) = &mut compound {
                map.remove(&CONTENT_MODS.into());
            }
        } else {
            put(&mut compound, CONTENT_MODS, list(content));
        }
    }
    if had_saved_list
        && saved_code(root).is_none()
        && !matches!(compound.get(CONTENT_MODS), Some(Tag::List(_)))
    {
        put(&mut compound, CONTENT_MODS, list(&[]));
    }
    if let Some(namespaces) = namespaces {
        if namespaces.is_empty() {
            if let Tag::Compound(map) = &mut compound {
                map.remove(&BLOCK_NAMESPACES.into());
            }
        } else {
            let list = namespaces.iter().map(|namespace| string(namespace));
            put(&mut compound, BLOCK_NAMESPACES, Tag::List(list.collect()));
        }
    }
    if let Some(registries) = registries {
        // Keep an empty list when the world has any saved mod record: its presence tells a
        // world checked by this version from one saved before RegistryNamespaces existed.
        // `RegistryMods` is written beside the namespaces it covers, so an older build's tag
        // with namespaces but no coverage never hides a missing mod.
        let recorded_mods = had_saved_list
            || saved_code(root).is_some()
            || matches!(compound.get(CONTENT_MODS), Some(Tag::List(_)));
        if registries.is_empty() && !recorded_mods {
            if let Tag::Compound(map) = &mut compound {
                map.remove(&REGISTRY_NAMESPACES.into());
                map.remove(&REGISTRY_MODS.into());
            }
        } else {
            let list = registries.iter().map(|namespace| string(namespace));
            put(
                &mut compound,
                REGISTRY_NAMESPACES,
                Tag::List(list.collect()),
            );
            match registry_mods {
                Some(mods) => {
                    let ids = mods.iter().map(|id| string(id));
                    put(&mut compound, REGISTRY_MODS, Tag::List(ids.collect()));
                }
                None => {
                    if let Tag::Compound(map) = &mut compound {
                        map.remove(&REGISTRY_MODS.into());
                    }
                }
            }
        }
    }
    match commit {
        Some(commit) => put(&mut compound, BUILD_COMMIT, string(commit)),
        None => {
            if let Tag::Compound(map) = &mut compound {
                map.remove(&BUILD_COMMIT.into());
            }
        }
    }
    if matches!(&compound, Tag::Compound(map) if map.is_empty()) {
        if let Tag::Compound(map) = root {
            map.remove(&COMPOUND.into());
        }
    } else {
        put(root, COMPOUND, compound);
    }
}

/// What is loaded now, to check a world against.
#[derive(Clone, Debug, Default)]
pub struct Loaded {
    pub code: Vec<ModRecord>,
    pub content: Vec<ModRecord>,
    pub namespaces: Vec<String>,
    pub registry_namespaces: Vec<String>,
    /// The mods the start left out ([`leave_out`]).
    pub left_out: Vec<String>,
}

impl Loaded {
    /// What this process loaded, as startup said it; empty where it said nothing.
    pub fn now() -> Self {
        Self {
            code: loaded().unwrap_or_default(),
            content: content_mods().unwrap_or_default(),
            namespaces: block_namespaces().unwrap_or_default(),
            registry_namespaces: registry_namespaces().unwrap_or_default(),
            left_out: LEFT_OUT.read().unwrap_or_else(|e| e.into_inner()).clone(),
        }
    }

    /// The code and content mods together, code first.
    pub fn mods(&self) -> Vec<ModRecord> {
        self.code.iter().chain(&self.content).cloned().collect()
    }

    fn has_mod(&self, id: &str) -> bool {
        self.code.iter().chain(&self.content).any(|m| m.id == id)
    }
}

/// A mod the world was saved with whose content opening the world now would lose, or whose
/// version changed since.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MissingMod {
    /// The mod's id, or the block or registry namespace when no saved mod has that id.
    pub id: String,
    /// Its version when the world was saved; `""` when it wasn't known.
    pub saved_version: String,
    /// Its version loaded now, when it is still loaded at another one; `None` when it is missing.
    pub current_version: Option<String>,
    /// Saved as a code mod (`fml.LoadingModList`) and not loaded now.
    pub code: bool,
    /// Saved as a content mod and not loaded now.
    pub content: bool,
    /// Its namespace had block states when the world was saved, and nothing registers one now.
    pub blocks: bool,
    /// Its namespace had entries in persistent registries when the world was saved, and nothing
    /// registers them now.
    pub registry: bool,
    /// How much of what it loses has a vanilla stand-in.
    pub plain: Plain,
}

impl MissingMod {
    /// Whether opening the world loses this mod's content: it is no longer loaded, or its saved
    /// block or persistent-registry namespace has no registered content now.
    pub fn loses_content(&self) -> bool {
        self.current_version.is_none() || self.blocks || self.registry
    }

    /// Whether the world doesn't say if it was saved with this mod: it keeps no records, and the start
    /// left the mod out.
    pub fn unknown(&self) -> bool {
        self.current_version.is_none()
            && self.saved_version.is_empty()
            && !(self.code || self.content || self.blocks || self.registry)
    }
}

/// Every saved mod that is no longer loaded and whose content opening the world would lose,
/// plus every saved block or persistent-registry namespace nothing registers now, by id. A mod
/// whose version changed is no loss here (`mod_mismatch` still hears it). A save with
/// `RegistryNamespaces` counts a gone mod as a loss when `RegistryMods` is absent, lacks its id
/// (an older build kept a stale namespace list), or its id names a saved block or
/// persistent-registry namespace; a world saved before `RegistryNamespaces` existed keeps the
/// check on every saved mod. A world without any of these records (from vanilla, or saved before they
/// existed) may have been saved with every mod this start left out, so each of those counts
/// ([`MissingMod::unknown`]). Since the records exist, a save without mods still has its `LastSavedCommit`.
pub fn missing(root: &Tag, loaded: &Loaded) -> Vec<MissingMod> {
    let saved_code = saved_code(root).unwrap_or_default();
    let saved = horizon_records(root);
    let unrecorded = saved == HorizonRecords::default();
    let saved_content = saved.content_mods.unwrap_or_default();
    let saved_blocks = saved.block_namespaces.unwrap_or_default();
    let saved_registry = saved.registry_namespaces;
    let recorded_registry = saved_registry.is_some();
    let saved_registry = saved_registry.unwrap_or_default();
    let coverage = saved.registry_mods;
    let mut missing: Vec<MissingMod> = Vec::new();
    // The entry for `id`, added with `version` when there is none yet.
    fn entry<'m>(missing: &'m mut Vec<MissingMod>, id: &str, version: &str) -> &'m mut MissingMod {
        let index = match missing.iter().position(|m| m.id == id) {
            Some(index) => index,
            None => {
                missing.push(MissingMod {
                    id: id.to_owned(),
                    saved_version: version.to_owned(),
                    current_version: None,
                    code: false,
                    content: false,
                    blocks: false,
                    registry: false,
                    plain: Plain::None,
                });
                missing.len() - 1
            }
        };
        &mut missing[index]
    }
    // Worlds saved with `RegistryNamespaces` count a gone mod as a loss when its id is absent
    // from the coverage record (including an older save with no coverage record at all), or
    // when its id is a namespace that had block states or persistent-registry entries; older
    // saves without `RegistryNamespaces` keep the check on every saved mod.
    let is_loss = |id: &str| {
        !recorded_registry
            || !coverage
                .as_ref()
                .is_some_and(|mods| mods.iter().any(|mod_id| mod_id == id))
            || saved_registry.iter().any(|namespace| namespace == id)
            || saved_blocks.iter().any(|namespace| namespace == id)
    };
    for record in &saved_code {
        if record.id != "minecraft" && !loaded.has_mod(&record.id) && is_loss(&record.id) {
            entry(&mut missing, &record.id, &record.version).code = true;
        }
    }
    for record in &saved_content {
        if record.id != "minecraft" && !loaded.has_mod(&record.id) && is_loss(&record.id) {
            entry(&mut missing, &record.id, &record.version).content = true;
        }
    }
    for namespace in &saved_blocks {
        if namespace == "minecraft" || loaded.namespaces.contains(namespace) {
            continue;
        }
        let version = saved_code
            .iter()
            .chain(&saved_content)
            .find(|m| &m.id == namespace)
            .map_or("", |m| m.version.as_str());
        entry(&mut missing, namespace, version).blocks = true;
    }
    for namespace in &saved_registry {
        if namespace == "minecraft" || loaded.registry_namespaces.contains(namespace) {
            continue;
        }
        let version = saved_code
            .iter()
            .chain(&saved_content)
            .find(|m| &m.id == namespace)
            .map_or("", |m| m.version.as_str());
        entry(&mut missing, namespace, version).registry = true;
    }
    if unrecorded {
        for id in &loaded.left_out {
            entry(&mut missing, id, "");
        }
    }
    let replacements = replacements_in(root);
    for m in &mut missing {
        m.plain = replacements.coverage(&m.id);
    }
    missing.sort_by(|a, b| a.id.cmp(&b.id));
    missing
}

/// [`missing`] for the world in `dir`, from its `level.dat` (or `level.dat_old` when that does
/// not read). Reads only: nothing in `dir` changes.
pub fn missing_in(dir: &Path, loaded: &Loaded) -> Vec<MissingMod> {
    super::read_level_dat(dir).map_or_else(Vec::new, |root| missing(&root, loaded))
}

/// Every saved mod still loaded, but at another version, by id: a `MissingMod` whose
/// `current_version` is the one loaded now. A mod no longer loaded is [`missing`]'s, not this
/// list's, and a world saved before these records has none.
pub fn changed(root: &Tag, loaded: &Loaded) -> Vec<MissingMod> {
    let saved_code = saved_code(root).unwrap_or_default();
    let saved_content = horizon_records(root).content_mods.unwrap_or_default();
    let mut changed: Vec<MissingMod> = Vec::new();
    for (record, code) in saved_code
        .iter()
        .map(|record| (record, true))
        .chain(saved_content.iter().map(|record| (record, false)))
    {
        if record.id == "minecraft" {
            continue;
        }
        let Some(current) = loaded
            .code
            .iter()
            .chain(&loaded.content)
            .find(|m| m.id == record.id)
        else {
            continue;
        };
        if !version_differs(&record.version, &current.version) {
            continue;
        }
        match changed.iter_mut().find(|m| m.id == record.id) {
            Some(entry) => {
                entry.code |= code;
                entry.content |= !code;
            }
            None => changed.push(MissingMod {
                id: record.id.clone(),
                saved_version: record.version.clone(),
                current_version: Some(current.version.clone()),
                code,
                content: !code,
                blocks: false,
                registry: false,
                plain: Plain::None,
            }),
        }
    }
    changed.sort_by(|a, b| a.id.cmp(&b.id));
    changed
}

/// Every saved mod worth a word before the world opens: the missing ones ([missing]) and the
/// ones loaded at another version ([changed]), by id.
pub fn problems(root: &Tag, loaded: &Loaded) -> Vec<MissingMod> {
    let mut problems = missing(root, loaded);
    for changed in changed(root, loaded) {
        // A mod can be both loaded at another version and missing a block namespace: one entry
        // keeps both facts, so the prompt counts it once.
        match problems.iter_mut().find(|m| m.id == changed.id) {
            Some(entry) => {
                entry.current_version = changed.current_version;
                if entry.saved_version.is_empty() {
                    entry.saved_version = changed.saved_version;
                }
            }
            None => problems.push(changed),
        }
    }
    problems.sort_by(|a, b| a.id.cmp(&b.id));
    problems
}

/// [`problems`] for the world in `dir`. Reads only: nothing in `dir` changes.
pub fn problems_in(dir: &Path, loaded: &Loaded) -> Vec<MissingMod> {
    super::read_level_dat(dir).map_or_else(Vec::new, |root| problems(&root, loaded))
}

/// `mod_mismatch`'s differences for the world in `dir`: its saved code and content mods against
/// the loaded ones (`Level::mod_mismatches`); `None` without a saved list.
pub fn mismatches_in(dir: &Path, loaded: &Loaded) -> Option<Vec<mod_api::ModMismatch>> {
    let saved = saved(&super::read_level_dat(dir)?)?;
    Some(mismatches(&saved, &loaded.mods()))
}

/// The answer `mod_mismatch` gave before a world opened, kept for the open so the hook fires
/// once, and whether the player chose to open that world anyway.
struct Answer {
    folder: PathBuf,
    mismatches: Vec<mod_api::ModMismatch>,
    resolved: Vec<mod_api::ModMismatchResolution>,
    confirmed: bool,
}
static ANSWERED: Mutex<Option<Answer>> = Mutex::new(None);
/// Held by tests that use the kept answer, which is the whole process's.
#[cfg(test)]
pub(crate) static TEST_ANSWER: Mutex<()> = Mutex::new(());

fn answered() -> std::sync::MutexGuard<'static, Option<Answer>> {
    ANSWERED.lock().unwrap_or_else(|e| e.into_inner())
}

/// Keeps `mod_mismatch`'s answer for the world in `dir`, heard before it opened, in place of
/// any other.
pub fn remember_answer(
    dir: &Path,
    mismatches: Vec<mod_api::ModMismatch>,
    resolved: Vec<mod_api::ModMismatchResolution>,
) {
    *answered() = Some(Answer {
        folder: same_path(dir),
        mismatches,
        resolved,
        confirmed: false,
    });
}

/// The player chose to open the world in `dir` with its missing mods: its next open goes ahead
/// without asking again.
pub fn confirm(dir: &Path) {
    if let Some(answer) = answered().as_mut().filter(|a| a.folder == same_path(dir)) {
        answer.confirmed = true;
    }
}

/// Whether the player chose to open the world in `dir` with its missing mods.
pub fn is_confirmed(dir: &Path) -> bool {
    answered()
        .as_ref()
        .is_some_and(|a| a.confirmed && a.folder == same_path(dir))
}

/// The answer kept for the world in `dir`, taken: `None` when the hook was not asked before this
/// open (an answer kept for another world is dropped).
pub fn take_answer(
    dir: &Path,
) -> Option<(
    Vec<mod_api::ModMismatch>,
    Vec<mod_api::ModMismatchResolution>,
)> {
    let answer = answered().take()?;
    (answer.folder == same_path(dir)).then_some((answer.mismatches, answer.resolved))
}

/// Drops the answer kept for a world that did not open after all.
pub fn forget_answer() {
    answered().take();
}

fn same_path(dir: &Path) -> PathBuf {
    std::fs::canonicalize(dir).unwrap_or_else(|_| dir.to_owned())
}

/// The missing mods no `mod_mismatch` listener resolved.
pub fn unresolved(
    missing: Vec<MissingMod>,
    resolved: &[mod_api::ModMismatchResolution],
) -> Vec<MissingMod> {
    missing
        .into_iter()
        .filter(|m| !resolved.iter().any(|r| r.mod_id == m.id))
        .collect()
}

/// One line for `m`: its id, its saved version and what opening the world loses, or the version
/// it has now when it changed.
pub fn describe(m: &MissingMod) -> String {
    let version = if m.saved_version.is_empty() {
        crate::lang::get("horizon.missing_mods.unknown_version")
    } else {
        m.saved_version.clone()
    };
    if let Some(current) = &m.current_version {
        let current = if current.is_empty() {
            crate::lang::get("horizon.missing_mods.unknown_version")
        } else {
            current.clone()
        };
        let label = crate::lang::tr(
            "horizon.missing_mods.changed_entry",
            &[&m.id, &version, &current],
        );
        if !m.blocks {
            return label;
        }
        return crate::lang::tr(
            "horizon.missing_mods.entry_kinds",
            &[&label, &affected_kinds(m)],
        );
    }
    if m.unknown() {
        return crate::lang::tr("horizon.missing_mods.left_out", &[&m.id]);
    }
    let kinds = affected_kinds(m);
    let line = crate::lang::tr("horizon.missing_mods.mod", &[&m.id, &version, &kinds]);
    with_plain(line, m.plain)
}

/// `line` with what a missing mod's vanilla stand-ins keep of it.
pub fn with_plain(line: String, plain: Plain) -> String {
    match plain {
        Plain::None => line,
        Plain::Some => crate::lang::tr("horizon.missing_mods.plain_some", &[&line]),
        Plain::All => crate::lang::tr("horizon.missing_mods.plain_all", &[&line]),
    }
}

/// The translated kinds of saved mod state affected by opening without this mod.
pub fn affected_kinds(m: &MissingMod) -> String {
    let kinds: Vec<String> = [
        (m.code, "horizon.missing_mods.kind.code"),
        (m.content, "horizon.missing_mods.kind.content"),
        (m.blocks, "horizon.missing_mods.kind.blocks"),
        (m.registry, "horizon.missing_mods.kind.registry"),
    ]
    .into_iter()
    .filter(|(on, _)| *on)
    .map(|(_, key)| crate::lang::get(key))
    .collect();
    kinds.join(", ")
}

/// The command-line flag that lets a dedicated server open a world with missing mods.
pub const ALLOW_FLAG: &str = "allowMissingMods";

/// A dedicated server's lines for `missing`: one per mod, then the one naming the switch.
pub fn refusal_lines(missing: &[MissingMod]) -> Vec<String> {
    let mut lines: Vec<String> = missing.iter().map(describe).collect();
    let refused = if missing.iter().all(MissingMod::unknown) {
        "horizon.missing_mods.server.refused_unknown"
    } else if missing.iter().all(|m| m.plain == Plain::All) {
        "horizon.missing_mods.server.refused_plain"
    } else {
        "horizon.missing_mods.server.refused"
    };
    lines.push(crate::lang::tr(refused, &[&ALLOW_FLAG]));
    lines
}

#[cfg(test)]
#[path = "level_mods_records_tests.rs"]
mod records_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::save::{read_dat, write_dat};
    use std::fs;

    fn record(id: &str, version: &str) -> ModRecord {
        ModRecord {
            id: id.into(),
            version: version.into(),
        }
    }

    #[test]
    fn malformed_id_is_reported_as_missing() {
        let root = Tag::compound([(
            "fml",
            Tag::compound([(
                "LoadingModList",
                Tag::List(vec![
                    Tag::compound([("ModId", Tag::Int(7))]),
                    Tag::Compound(Default::default()),
                ]),
            )]),
        )]);
        let level = Level {
            saved_mods: saved(&root),
            ..Level::default()
        };
        let differences = level.mod_mismatches(&[]);
        assert_eq!(differences.len(), 2);
        assert!(
            differences
                .iter()
                .all(|m| m.mod_id.is_empty() && m.current_version.is_none())
        );
    }

    /// The loaded mods replace the list the file had and the other `fml` keys stay; a write
    /// before the loaded mods are known leaves the list alone, and a world without one has none.
    /// The loaded list is given to `write_list`, not set: the process-wide one would reach
    /// the level.dat other tests write meanwhile.
    #[test]
    fn recorded_code_mods_skips_only_unrecorded_ids() {
        let mods = [
            record("horizon_inventory", "0.1.0"),
            record("user_mod", "1.2.0"),
            record("minecraft", "26.3"),
        ];
        let unrecorded = ["horizon_inventory".to_owned()];
        assert_eq!(
            super::recorded_code_mods(&mods, &unrecorded),
            [record("user_mod", "1.2.0"), record("minecraft", "26.3")]
        );
    }

    #[test]
    fn the_level_data_records_the_loaded_mods() {
        let dir = std::env::temp_dir().join(format!("horizon-mod-list-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let entry = |id: &str, version: &str| {
            Tag::compound([
                ("ModId", Tag::String(id.into())),
                ("ModVersion", Tag::String(version.into())),
            ])
        };
        write_dat(
            &dir.join("level.dat"),
            Tag::compound([
                (
                    "Data",
                    Tag::compound([("LevelName", Tag::String("Test".into()))]),
                ),
                (
                    "fml",
                    Tag::compound([
                        ("Other", Tag::Int(7)),
                        ("LoadingModList", Tag::List(vec![entry("old", "0.1.0")])),
                    ]),
                ),
            ]),
        )
        .unwrap();
        let mut level = Level::read(&dir).unwrap();
        assert_eq!(level.saved_mods, Some(vec![record("old", "0.1.0")]));
        level.write(&dir).unwrap();
        assert_eq!(
            Level::read(&dir).unwrap().saved_mods,
            Some(vec![record("old", "0.1.0")])
        );
        let mut data = read_dat(&dir.join("level.dat")).unwrap();
        write_list(&mut data, &[record("first", "1.2.0"), record("second", "")]);
        assert_eq!(
            saved(&data),
            Some(vec![record("first", "1.2.0"), record("second", "")])
        );
        let fml = data.get("fml").unwrap();
        assert_eq!(fml.get("Other"), Some(&Tag::Int(7)));
        assert_eq!(
            fml.get("LoadingModList"),
            Some(&Tag::List(vec![
                entry("first", "1.2.0"),
                entry("second", "")
            ]))
        );
        assert_eq!(
            saved(&Tag::compound([(
                "LevelName",
                Tag::String("Vanilla".into())
            )])),
            None
        );
        let _ = fs::remove_dir_all(&dir);
    }

    /// `ModMismatchEvent`: a saved mod with another version, or no longer loaded, and nothing
    /// else: not a mod loaded since, including versions unknown on either side, not a world without
    /// the list.
    #[test]
    fn mod_mismatches_name_changed_and_missing_mods_only() {
        let mismatch = |mod_id: &str, saved: &str, current: Option<&str>| mod_api::ModMismatch {
            mod_id: mod_id.into(),
            saved_version: saved.into(),
            current_version: current.map(str::to_owned),
        };
        let loaded = [
            record("same", "1.0.0"),
            record("changed", "2.0.0"),
            record("unknown_now", ""),
            record("known_now", "3.0.0"),
            record("added", "1.0.0"),
            record("overflow", "99999999999999999999999999999999999999999999"),
            record("minecraft", "99"),
            record("downgrade", "3.0.0"),
        ];
        assert!(Level::default().mod_mismatches(&loaded).is_empty());
        let level = Level {
            saved_mods: Some(vec![
                record("same", "1"),
                record("minecraft", "0"),
                record("downgrade", "4.0.0"),
                record("changed", "1.0.0"),
                record("unknown_now", "1.0.0"),
                record("known_now", ""),
                record("gone", "0.5.0"),
                record("overflow", "1"),
            ]),
            ..Level::default()
        };
        assert_eq!(
            level.mod_mismatches(&loaded),
            vec![
                mismatch("downgrade", "4.0.0", Some("3.0.0")),
                mismatch("changed", "1.0.0", Some("2.0.0")),
                mismatch("unknown_now", "1.0.0", Some("")),
                mismatch("known_now", "", Some("3.0.0")),
                mismatch("gone", "0.5.0", None),
                mismatch(
                    "overflow",
                    "1",
                    Some("99999999999999999999999999999999999999999999")
                ),
            ]
        );
        let unchanged = Level {
            saved_mods: Some(loaded.to_vec()),
            ..Level::default()
        };
        assert!(unchanged.mod_mismatches(&loaded).is_empty());
    }

    #[test]
    fn unmodded_saves_omit_empty_fml_and_horizon_tags() {
        let mut root = Tag::compound([(
            "Data",
            Tag::compound([("LevelName", Tag::String("Vanilla".into()))]),
        )]);
        write_list(&mut root, &[]);
        write_with(&mut root, Some(&[]), Some(&[]), Some(&[]), Some(&[]), None);
        assert!(root.get("fml").is_none(), "unexpected fml tag: {root:?}");
        assert!(
            root.get(COMPOUND).is_none(),
            "unexpected horizon tag: {root:?}"
        );
        assert_eq!(saved(&root), None);

        // Existing populated lists clear out stale entries and drop `fml`/`BlockNamespaces` while
        // preserving unrelated keys and the saved-empty-list distinction (`saved() == Some([])`).
        let mut with_populated = Tag::compound([
            (
                "fml",
                Tag::compound([
                    ("LoadingModList", list(&[record("old_code", "1.0.0")])),
                    ("Other", Tag::Int(1)),
                ]),
            ),
            (
                COMPOUND,
                Tag::compound([
                    (CONTENT_MODS, list(&[record("old_content", "2.0.0")])),
                    (BLOCK_NAMESPACES, Tag::List(vec![string("old_code")])),
                    ("Other", Tag::Int(2)),
                ]),
            ),
        ]);
        let had_list = saved(&with_populated).is_some();
        assert!(had_list);
        write_list(&mut with_populated, &[]);
        write_with_preserved(
            &mut with_populated,
            Some(&[]),
            Some(&[]),
            Some(&[]),
            Some(&[]),
            None,
            had_list,
        );
        assert!(
            with_populated
                .get("fml")
                .and_then(|c| c.get("LoadingModList"))
                .is_none()
        );
        assert_eq!(
            with_populated.get("fml").and_then(|c| c.get("Other")),
            Some(&Tag::Int(1))
        );
        assert!(
            with_populated
                .get(COMPOUND)
                .and_then(|c| c.get(BLOCK_NAMESPACES))
                .is_none()
        );
        assert_eq!(
            with_populated.get(COMPOUND).and_then(|c| c.get("Other")),
            Some(&Tag::Int(2))
        );
        assert_eq!(saved(&with_populated), Some(vec![]));

        // A world that only had an empty `fml.LoadingModList` keeps `saved() == Some([])` across
        // save and reopen while omitting the empty `fml` compound.
        let mut explicit_empty = Tag::compound([
            (
                "Data",
                Tag::compound([("LevelName", Tag::String("EmptyList".into()))]),
            ),
            ("fml", Tag::compound([("LoadingModList", list(&[]))])),
        ]);
        let had_list = saved(&explicit_empty).is_some();
        write_list(&mut explicit_empty, &[]);
        write_with_preserved(
            &mut explicit_empty,
            Some(&[]),
            Some(&[]),
            Some(&[]),
            Some(&[]),
            None,
            had_list,
        );
        assert!(explicit_empty.get("fml").is_none());
        assert_eq!(saved(&explicit_empty), Some(vec![]));
    }
}

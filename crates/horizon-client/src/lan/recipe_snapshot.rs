//! A disposable snapshot of the network copy of the recipes
//! (`recipes::network_recipes`): every accepted recipe as its compact JSON and
//! the recipe book's group numbers. Building it reads the item catalog and the
//! recipe tables again, 0.4 to 0.6 s at every start; the snapshot in the game
//! folder's `.horizon-cache` holds the same output.
//!
//! The sources stay authoritative: a missing, stale or corrupt snapshot, a
//! failed write, or inputs that can't be fingerprinted all use the normal
//! build. The key covers everything the build reads:
//! - the build itself (the executable's path, length and modification time);
//! - the installed mods with their versions. A mod's recipe serializer or
//!   load condition is its own code run during the load, which a version string
//!   doesn't pin, so with one registered the snapshot is never read or
//!   written. A code mod's ingredient answers are in the recipe sources below;
//! - the load's conditions (enabled packages, feature flags) and the world's
//!   data packs' files (`PackOverlay`);
//! - the resource root: the contents of its top-level files up to 256 KB and of
//!   every tag file under `data/*/tags/`, the length and modification time of
//!   its bigger top-level files. A content-mod root's stamp and marker files
//!   are among the top-level ones;
//! - the item defaults, the damage registry's ids and tags, and the resolved
//!   recipe sources: each file as written and with the mods' `ingredient`
//!   answers in place.
//!
//! The mods' `recipe_property_sets` answers are not part of the copy: the
//! packet's sets are written from each load's own sources.
use horizon_client::crafting::ResolvedSources;
use horizon_world::{item_defaults::ItemDefaults, loot::PackOverlay};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, HashMap},
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
    sync::OnceLock,
};

const MAGIC: &[u8; 8] = b"HZNETRC\0";
const VERSION: u32 = 1;
const FILE_NAME: &str = "network-recipes-v1.bin";
const HEADER: usize = 8 + 4 + 32 + 32;
/// A top-level file up to this size is keyed by its contents, a bigger one
/// (the block facts and behaviours, the models, the packed data) by its
/// length and modification time: hashing them too made the key take twice
/// as long (55 ms against 30) on a later start.
const HASHED_FILE: u64 = 256 << 10;
const MAX_FILE_BYTES: u64 = 256 << 20;

static DIR: OnceLock<PathBuf> = OnceLock::new();

/// What `network_recipes` returns: each recipe's compact JSON by id, and the
/// group numbers.
pub(super) type NetworkRecipes = (BTreeMap<String, Box<str>>, HashMap<String, i32>);

/// Keep the snapshot in `dir` (`<game folder>/.horizon-cache`). Without it
/// (tests, tools) the copy is always built.
pub fn set_cache_dir(dir: PathBuf) {
    let _ = DIR.set(dir);
}

#[cfg(test)]
thread_local! {
    static TEST_MEMO: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static TEST_DIR: std::cell::RefCell<Option<PathBuf>> = const { std::cell::RefCell::new(None) };
    static TEST_HITS: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

fn dir() -> Option<PathBuf> {
    #[cfg(test)]
    if let Some(dir) = TEST_DIR.with_borrow(Clone::clone) {
        return Some(dir);
    }
    DIR.get().cloned()
}

/// `recipes::network_recipes`, from the snapshot when one was made for the
/// same inputs. A miss builds the copy and writes the snapshot on a thread of
/// its own. With no snapshot at all (a first start) the key is computed beside
/// the build, so that start takes no longer than without the cache.
pub(super) fn network_recipes(
    resources: &Path,
    overlay: &PackOverlay,
    defaults: &ItemDefaults,
    sources: &ResolvedSources,
    damage: horizon_client_core::registries::RegistryIds,
) -> crate::Result<NetworkRecipes> {
    use crate::spans::startup;
    // The same inputs as the last build of this process (a server's data read beside the world's
    // preparation, then again for a world whose packs add nothing the copy reads): its output.
    let memo_key = memo_enabled()
        .then(|| {
            startup::time("sync.network_recipes.memo_key", || {
                key_with(resources, overlay, defaults, sources, &damage, true)
            })
        })
        .flatten();
    if let Some(key) = &memo_key
        && let Some(found) = MEMO
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .filter(|(memo, _)| memo == key)
            .map(|(_, built)| built.clone())
    {
        log::info!("Horizon: the network recipes of this process are reused");
        #[cfg(test)]
        TEST_HITS.set(TEST_HITS.get() + 100);
        return Ok(found);
    }
    log::info!(
        "Horizon: the network recipes are built ({} pack files, inert packs: {})",
        overlay.files.len(),
        overlay_is_inert(overlay)
    );
    let built = network_recipes_built(
        resources,
        overlay,
        defaults,
        sources,
        damage,
        memo_key
            .filter(|_| mod_api::__private::parts_installation::recipe_serializers().is_empty()),
    )?;
    if let Some(key) = memo_key {
        *MEMO.lock().unwrap_or_else(|e| e.into_inner()) = Some((key, built.clone()));
    }
    Ok(built)
}

/// The last copy this process built and the key of its inputs (memory only).
static MEMO: std::sync::Mutex<Option<([u8; 32], NetworkRecipes)>> = std::sync::Mutex::new(None);

fn memo_enabled() -> bool {
    #[cfg(test)]
    return TEST_MEMO.with(std::cell::Cell::get);
    #[cfg(not(test))]
    true
}

/// Whether the packs add nothing the network copy reads: only kinds of file it never opens
/// (functions, predicates, item modifiers, slot sources, dialogs, dimension types, data maps,
/// villager trades) and no filter hiding the root's files. Such packs give the copy of no packs.
pub fn overlay_is_inert(overlay: &PackOverlay) -> bool {
    const INERT: [&str; 9] = [
        "function",
        "predicate",
        "item_modifier",
        "slot_source",
        "dialog",
        "dimension_type",
        "data_maps",
        "villager_trade",
        "trade_set",
    ];
    // Tags of registries the copy never reads through a pack (`tags/<ns>:<registry>/<path>`):
    // fluid tags only reach spawn rules and raids, the rest are worldgen and events. Block tags
    // are read: `neoforge:block_tag` ingredients list their members.
    const INERT_TAGS: [&str; 5] = [
        "fluid/",
        "worldgen/",
        "game_event/",
        "point_of_interest_type/",
        "function/",
    ];
    overlay.hidden.is_empty()
        && overlay.files.iter().all(|(name, _)| {
            let Some((kind, id)) = name.split_once('/') else {
                return false;
            };
            if kind == "tags" {
                return id
                    .split_once(':')
                    .is_some_and(|(_, path)| INERT_TAGS.iter().any(|reg| path.starts_with(reg)));
            }
            INERT.contains(&kind)
        })
}

fn network_recipes_built(
    resources: &Path,
    overlay: &PackOverlay,
    defaults: &ItemDefaults,
    sources: &ResolvedSources,
    damage: horizon_client_core::registries::RegistryIds,
    precomputed_key: Option<[u8; 32]>,
) -> crate::Result<NetworkRecipes> {
    use crate::spans::startup;
    let build =
        |damage| super::recipes::network_recipes(resources, overlay, defaults, sources, damage);
    let Some(dir) = dir() else {
        return build(damage);
    };
    let key_of = |damage: &horizon_client_core::registries::RegistryIds| {
        if let Some(key) = precomputed_key {
            return Some(key);
        }
        startup::time("sync.network_recipes.key", || {
            key(resources, overlay, defaults, sources, damage)
        })
    };
    let (built, key) = if dir.join(FILE_NAME).is_file() {
        let key = key_of(&damage);
        if let Some(key) = &key
            && let Some(found) = startup::time("sync.network_recipes.snapshot", || load(&dir, key))
        {
            #[cfg(test)]
            TEST_HITS.set(TEST_HITS.get() + 1);
            return Ok(found);
        }
        (build(damage)?, key)
    } else {
        let keyed = damage.clone();
        std::thread::scope(|scope| {
            let key = std::thread::Builder::new()
                .name("Recipe snapshot key".into())
                .spawn_scoped(scope, move || key_of(&keyed));
            let built = build(damage);
            let key = key.ok().and_then(|key| key.join().ok()).flatten();
            built.map(|built| (built, key))
        })?
    };
    if let Some(key) = key {
        let body = encode(&built);
        let write = move || {
            if let Err(error) = write(&dir, &key, &body) {
                log::debug!("network recipe snapshot not written: {error}");
            }
        };
        if cfg!(test) {
            write();
        } else {
            let pending = horizon_core::background_writes::begin();
            let _ = std::thread::Builder::new()
                .name("Recipe snapshot".into())
                .spawn(move || {
                    let _pending = pending;
                    write()
                });
        }
    }
    Ok(built)
}

/// The snapshot's key, or `None` when the inputs can't be fingerprinted (a
/// mod's recipe serializer is installed, a file can't be read): the copy is
/// then built and nothing is stored.
fn key(
    resources: &Path,
    overlay: &PackOverlay,
    defaults: &ItemDefaults,
    sources: &ResolvedSources,
    damage: &horizon_client_core::registries::RegistryIds,
) -> Option<[u8; 32]> {
    key_with(resources, overlay, defaults, sources, damage, false)
}

/// [`key`]; with `in_memory` the key also exists with recipe serializers installed, for a copy
/// that never leaves this process (their code stays the same).
fn key_with(
    resources: &Path,
    overlay: &PackOverlay,
    defaults: &ItemDefaults,
    sources: &ResolvedSources,
    damage: &horizon_client_core::registries::RegistryIds,
    in_memory: bool,
) -> Option<[u8; 32]> {
    if !sources.errors.is_empty() || overlay.conditions.has_registered() {
        return None;
    }
    // A mod's recipe serializer decodes recipes during the build, and nothing in the key pins
    // what it answers. Without one the build runs no mod code: the mods' ingredient answers are
    // already in `sources`.
    if !in_memory && !mod_api::__private::parts_installation::recipe_serializers().is_empty() {
        return None;
    }
    let mods = mod_api::__private::loaded_mods();
    let mut h = Hashing(Sha256::new());
    let mut marks = String::new();
    let mut mark = |h: &Hashing, part: &str| {
        if in_memory {
            let d: [u8; 32] = h.0.clone().finalize().into();
            marks += &format!(" {part}={:02x}{:02x}{:02x}", d[0], d[1], d[2]);
        }
    };
    h.str("horizon network recipes 1");
    h.str(env!("CARGO_PKG_VERSION"));
    let exe = std::env::current_exe().ok()?;
    h.str(&exe.to_string_lossy());
    h.stamp(&fs::metadata(&exe).ok()?);
    for package in mods.iter() {
        h.str(package.id());
        h.str(package.version());
        h.0.update([overlay.conditions.mod_loaded(package.id()) as u8]);
    }
    mark(&h, "mods");
    h.str("features");
    for flag in overlay
        .conditions
        .feature_flags()
        .into_iter()
        .flat_map(|f| f.iter())
    {
        h.str(flag);
    }
    mark(&h, "features");
    // Both caches must key the same effective inputs before sharing a digest.
    h.str("packs-v2");
    {
        // Filters hide the resource root's files from the copy while `files` may be equal.
        let mut hidden = std::collections::hash_map::DefaultHasher::new();
        std::hash::Hash::hash(overlay.hidden, &mut hidden);
        h.0.update(std::hash::Hasher::finish(&hidden).to_le_bytes());
    }
    if overlay_is_inert(overlay) {
        h.str("inert");
    } else {
        h.len(overlay.files.len());
        for (name, versions) in overlay.files {
            h.str(name);
            h.len(versions.len());
            for bytes in versions {
                h.bytes(bytes);
            }
        }
    }
    mark(&h, "packs");
    if let Err(error) = resources_digest(&mut h, resources) {
        log::debug!("network recipe snapshot skipped: {error}");
        return None;
    }
    mark(&h, "resources");
    h.str("defaults");
    serde_json::to_writer(&mut h, defaults.entries()).ok()?;
    mark(&h, "defaults");
    h.str("damage");
    h.len(damage.ids.len());
    for id in &damage.ids {
        h.str(id);
    }
    h.len(damage.tags.len());
    for tag in &damage.tags {
        h.str(tag);
    }
    h.str("recipes");
    h.len(sources.recipes.len());
    for recipe in &sources.recipes {
        h.str(&recipe.name);
        serde_json::to_writer(&mut h, &*recipe.file).ok()?;
        if !std::sync::Arc::ptr_eq(&recipe.file, &recipe.resolved) {
            h.str("resolved");
            serde_json::to_writer(&mut h, &*recipe.resolved).ok()?;
        }
        h.str("");
    }
    mark(&h, "recipes");
    if in_memory {
        log::info!("Horizon: network recipes key:{marks}");
    }
    Some(h.0.finalize().into())
}

/// The resource root's top-level files and its tag files.
fn resources_digest(h: &mut Hashing, root: &Path) -> io::Result<()> {
    let mut top = Vec::new();
    for entry in fs::read_dir(root)? {
        let entry = entry?;
        let meta = fs::metadata(entry.path())?;
        if meta.is_file() {
            top.push((entry.file_name(), meta));
        }
    }
    top.sort_by(|a, b| a.0.cmp(&b.0));
    h.str("top");
    h.len(top.len());
    for (name, meta) in &top {
        h.str(&name.to_string_lossy());
        if meta.len() <= HASHED_FILE {
            h.bytes(&fs::read(root.join(name))?);
        } else {
            h.stamp(meta);
        }
    }
    h.str("tags");
    let mut tags = Vec::new();
    match fs::read_dir(root.join("data")) {
        Ok(namespaces) => {
            for namespace in namespaces {
                let tags_dir = namespace?.path().join("tags");
                if tags_dir.is_dir() {
                    walk(&tags_dir, &mut tags)?;
                }
            }
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    tags.sort();
    h.len(tags.len());
    for path in &tags {
        let relative = path.strip_prefix(root).unwrap_or(path);
        h.str(&relative.to_string_lossy());
        h.bytes(&fs::read(path)?);
    }
    Ok(())
}

fn walk(dir: &Path, out: &mut Vec<PathBuf>) -> io::Result<()> {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    };
    for entry in entries {
        let path = entry?.path();
        if fs::metadata(&path)?.is_dir() {
            walk(&path, out)?;
        } else {
            out.push(path);
        }
    }
    Ok(())
}

/// A SHA-256 with length-prefixed fields; `Write` takes serialized JSON.
struct Hashing(Sha256);

impl Hashing {
    fn len(&mut self, n: usize) {
        self.0.update((n as u64).to_le_bytes());
    }
    fn bytes(&mut self, bytes: &[u8]) {
        self.len(bytes.len());
        self.0.update(bytes);
    }
    fn str(&mut self, text: &str) {
        self.bytes(text.as_bytes());
    }
    fn stamp(&mut self, meta: &fs::Metadata) {
        self.0.update(meta.len().to_le_bytes());
        let modified = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map_or(0, |d| d.as_nanos());
        self.0.update(modified.to_le_bytes());
    }
}

impl Write for Hashing {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0.update(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn encode((recipes, groups): &NetworkRecipes) -> Vec<u8> {
    let mut body = Vec::new();
    let mut put = |text: &str| {
        body.extend_from_slice(&(text.len() as u32).to_le_bytes());
        body.extend_from_slice(text.as_bytes());
    };
    put(&recipes.len().to_string());
    for (id, text) in recipes {
        put(id);
        put(text);
    }
    put(&groups.len().to_string());
    for (group, number) in groups {
        put(group);
        put(&number.to_string());
    }
    body
}

fn decode(body: &[u8]) -> Option<NetworkRecipes> {
    let mut rest = body;
    let mut take = || -> Option<&str> {
        let len = u32::from_le_bytes(rest.get(..4)?.try_into().ok()?) as usize;
        let text = std::str::from_utf8(rest.get(4..4 + len)?).ok()?;
        rest = &rest[4 + len..];
        Some(text)
    };
    let mut recipes = BTreeMap::new();
    for _ in 0..take()?.parse::<usize>().ok()? {
        let id = take()?.to_owned();
        recipes.insert(id, take()?.into());
    }
    let mut groups = HashMap::new();
    for _ in 0..take()?.parse::<usize>().ok()? {
        let group = take()?.to_owned();
        groups.insert(group, take()?.parse().ok()?);
    }
    rest.is_empty().then_some((recipes, groups))
}

fn load(dir: &Path, key: &[u8; 32]) -> Option<NetworkRecipes> {
    let path = dir.join(FILE_NAME);
    if fs::metadata(&path).ok()?.len() > MAX_FILE_BYTES {
        return None;
    }
    let bytes = fs::read(path).ok()?;
    if bytes.len() < HEADER
        || &bytes[..8] != MAGIC
        || bytes[8..12] != VERSION.to_le_bytes()
        || bytes[12..44] != key[..]
    {
        return None;
    }
    let body = &bytes[HEADER..];
    if Sha256::digest(body).as_slice() != &bytes[44..76] {
        return None;
    }
    decode(body)
}

/// Replace the snapshot atomically: a temporary file renamed over it.
fn write(dir: &Path, key: &[u8; 32], body: &[u8]) -> io::Result<()> {
    fs::create_dir_all(dir)?;
    let tmp = dir.join(format!(
        "{FILE_NAME}.tmp-{}-{:?}",
        std::process::id(),
        std::thread::current().id()
    ));
    let result = (|| {
        let mut file = fs::File::create(&tmp)?;
        file.write_all(MAGIC)?;
        file.write_all(&VERSION.to_le_bytes())?;
        file.write_all(key)?;
        file.write_all(&Sha256::digest(body))?;
        file.write_all(body)?;
        file.sync_all()?;
        fs::rename(&tmp, dir.join(FILE_NAME))
    })();
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lan::data::SyncData;

    /// The packets a server sends from the snapshot (the recipe property sets
    /// and stonecutter list, and the recipe book holding every recipe) are
    /// byte for byte those of a fresh build. Needs the prepared resources
    /// (`HORIZON_TEST_RESOURCES`, or the checkout's `.local`); passes without
    /// them.
    #[test]
    fn packets_from_the_snapshot_match_a_fresh_build() {
        let root = std::env::var_os("HORIZON_TEST_RESOURCES")
            .map(PathBuf::from)
            .unwrap_or_else(|| {
                Path::new(env!("CARGO_MANIFEST_DIR"))
                    .join("../../.local/horizon-client")
                    .join(horizon_core::VANILLA_VERSION)
            });
        if !root.join("registries.json").exists() {
            return;
        }
        let none = &PackOverlay::NONE;
        let defaults = horizon_world::item_defaults::read(&root).unwrap();
        let sources = crate::test_resources::server_sources(&root, none);
        let cache =
            std::env::temp_dir().join(format!("horizon-network-recipes-{}", std::process::id()));
        let _ = fs::remove_dir_all(&cache);
        TEST_DIR.with_borrow_mut(|dir| *dir = Some(cache.clone()));
        let load = || SyncData::load(&root, none, &defaults, &sources).unwrap();
        let fresh = load();
        assert!(
            cache.join(FILE_NAME).exists(),
            "the fresh build stored a snapshot"
        );
        assert_eq!(TEST_HITS.get(), 0);
        let from_snapshot = load();
        assert_eq!(TEST_HITS.get(), 1, "the second load read the snapshot");
        TEST_DIR.with_borrow_mut(|dir| *dir = None);
        let _ = fs::remove_dir_all(&cache);
        let ids: Vec<String> = sources
            .recipes
            .iter()
            .map(|recipe| horizon_client::crafting::qualified(&recipe.name))
            .collect();
        assert!(!fresh.recipes.is_empty());
        assert_eq!(fresh.recipes, from_snapshot.recipes);
        let added = fresh.advancements.recipes_added(&ids, &fresh);
        assert!(added.is_some());
        assert_eq!(
            added,
            from_snapshot
                .advancements
                .recipes_added(&ids, &from_snapshot)
        );
    }

    /// A code mod doesn't stop the snapshot; one that decodes recipes itself does.
    #[test]
    fn only_a_recipe_serializer_keeps_code_mods_from_the_snapshot() {
        struct Quiet;
        #[mod_api::__subscriptions]
        impl mod_api::Hooks for Quiet {}
        let root = std::env::temp_dir().join(format!("horizon-recipe-key-{}", std::process::id()));
        fs::create_dir_all(&root).unwrap();
        fs::write(root.join("items.json"), "{}").unwrap();
        let defaults = horizon_world::item_defaults::read(&root).unwrap();
        let sources = ResolvedSources::default();
        let keyed = || {
            key(
                &root,
                &PackOverlay::NONE,
                &defaults,
                &sources,
                &Default::default(),
            )
            .is_some()
        };
        let quiet = vec![mod_api::ModEntry::new("quiet", Box::new(Quiet))];
        mod_platform::testing::with_mods(quiet.into(), || assert!(keyed()));
        mod_platform::testing::with_recipe_types(&["test:kind"], || assert!(!keyed()));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn changing_only_the_pack_filter_invalidates_the_disk_snapshot() {
        let root = std::env::temp_dir().join(format!("horizon-filter-key-{}", std::process::id()));
        fs::create_dir_all(&root).unwrap();
        fs::write(root.join("items.json"), "{}").unwrap();
        let defaults = horizon_world::item_defaults::read(&root).unwrap();
        let sources = ResolvedSources::default();
        let digest = |path: &str| {
            let meta = serde_json::json!({"filter": {"block": [{"path": path}]}});
            let filters =
                [horizon_world::pack_filter::PackFilter::from_meta("demo", &meta).unwrap()];
            let overlay = PackOverlay {
                hidden: &filters,
                ..PackOverlay::NONE
            };
            key(&root, &overlay, &defaults, &sources, &Default::default()).unwrap()
        };
        assert_ne!(digest("recipe/stick"), digest("recipe/torch"));
        let _ = fs::remove_dir_all(&root);
    }

    /// The sets a mod adds to are not in the snapshot: a load that reads it still sends what
    /// the mod answers this time.
    #[test]
    fn a_snapshot_hit_sends_this_loads_recipe_property_sets() {
        struct Adds(std::sync::Arc<std::sync::Mutex<&'static str>>);
        #[mod_api::__subscriptions]
        impl mod_api::Hooks for Adds {
            fn recipe_property_sets(
                &self,
                _: &dyn mod_api::DataLoadContext,
                event: &mut mod_api::RecipePropertySetsEvent<'_>,
            ) {
                event.additions.push(mod_api::RecipePropertyAddition::new(
                    "minecraft:furnace_input",
                    vec![(*self.0.lock().unwrap()).into()],
                ));
            }
        }
        let root = std::env::var_os("HORIZON_TEST_RESOURCES")
            .map(PathBuf::from)
            .unwrap_or_else(|| {
                Path::new(env!("CARGO_MANIFEST_DIR"))
                    .join("../../.local/horizon-client")
                    .join(horizon_core::VANILLA_VERSION)
            });
        if !root.join("registries.json").exists() {
            return;
        }
        let none = &PackOverlay::NONE;
        let defaults = horizon_world::item_defaults::read(&root).unwrap();
        let cache =
            std::env::temp_dir().join(format!("horizon-property-sets-{}", std::process::id()));
        let _ = fs::remove_dir_all(&cache);
        TEST_DIR.with_borrow_mut(|dir| *dir = Some(cache.clone()));
        let added = std::sync::Arc::new(std::sync::Mutex::new("minecraft:stick"));
        let mods = vec![mod_api::ModEntry::new(
            "adds",
            Box::new(Adds(added.clone())),
        )];
        mod_platform::testing::with_mods(mods.into(), || {
            let load = || {
                let sources = crate::test_resources::server_sources(&root, none);
                SyncData::load(&root, none, &defaults, &sources).unwrap()
            };
            // The first build keys beside the build, on a thread without this test's mods.
            load();
            let stick = load();
            let hits = TEST_HITS.get();
            assert_eq!(load().recipes, stick.recipes);
            *added.lock().unwrap() = "minecraft:bone";
            let bone = load();
            assert_eq!(TEST_HITS.get(), hits + 2, "both loads read the snapshot");
            assert_ne!(bone.recipes, stick.recipes);
        });
        TEST_DIR.with_borrow_mut(|dir| *dir = None);
        let _ = fs::remove_dir_all(&cache);
    }

    /// A server's data read for no packs serves a world whose packs add nothing the network copy
    /// reads (functions, predicates, ...): the copy is the one built before, not built again.
    #[test]
    fn packs_of_inert_files_reuse_the_copy_built_for_no_packs() {
        let files = vec![("function/test:f".to_owned(), vec![b"say hi".to_vec()])];
        assert!(overlay_is_inert(&PackOverlay::new(&files)));
        let loot = vec![("loot_table/test:f".to_owned(), vec![b"{}".to_vec()])];
        assert!(!overlay_is_inert(&PackOverlay::new(&loot)));
        let block_tag = vec![("tags/t:block/surface".to_owned(), vec![b"{}".to_vec()])];
        assert!(!overlay_is_inert(&PackOverlay::new(&block_tag)));
        let item_tag = vec![("tags/t:item/gems".to_owned(), vec![b"{}".to_vec()])];
        assert!(!overlay_is_inert(&PackOverlay::new(&item_tag)));
        assert!(overlay_is_inert(&PackOverlay::NONE));
        let root = std::env::var_os("HORIZON_TEST_RESOURCES")
            .map(PathBuf::from)
            .unwrap_or_else(|| {
                Path::new(env!("CARGO_MANIFEST_DIR"))
                    .join("../../.local/horizon-client")
                    .join(horizon_core::VANILLA_VERSION)
            });
        if !root.join("registries.json").exists() {
            return;
        }
        let defaults = horizon_world::item_defaults::read(&root).unwrap();
        TEST_MEMO.set(true);
        *MEMO.lock().unwrap() = None;
        let none = &PackOverlay::NONE;
        let sources = crate::test_resources::server_sources(&root, none);
        let fresh = SyncData::load(&root, none, &defaults, &sources).unwrap();
        assert_eq!(TEST_HITS.get(), 0);
        let inert = PackOverlay::new(&files);
        let sources = crate::test_resources::server_sources(&root, &inert);
        let again = SyncData::load(&root, &inert, &defaults, &sources).unwrap();
        assert_eq!(
            TEST_HITS.get(),
            100,
            "the second load reused the first copy"
        );
        assert_eq!(fresh.recipes, again.recipes);
        TEST_MEMO.set(false);
        *MEMO.lock().unwrap() = None;
    }
}

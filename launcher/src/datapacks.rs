//! A world's data packs: `<world>/datapacks/`, each a `.zip` or a folder with a `pack.mcmeta`, as
//! the game discovers them (`datapack::discover`). The game turns on every pack it finds there
//! that the world's saved selection doesn't list as disabled (level.dat's `DataPacks`, with an
//! older world's `datapacks.json` standing for it while that file is there), when the world
//! opens or on `/reload`, so adding one is copying it in.
use crate::packs::{entry, plain};
use crate::worlds::{self, WorldLock};
use horizon_platform::world::nbt::{self, Limits, Tag};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

const SETTINGS: &str = "datapacks.json";

#[derive(Clone, Debug, PartialEq)]
pub struct DataPack {
    /// Its file or folder name in `datapacks/`; the game's id is `file/<name>`.
    pub file: String,
    pub path: PathBuf,
    /// `pack.mcmeta`'s description as plain text.
    pub description: String,
    /// Off when the world's saved selection lists it as disabled (the game's `/datapack disable`).
    pub enabled: bool,
}

fn settings(world: &Path) -> serde_json::Value {
    fs::read(world.join(SETTINGS))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_else(|| serde_json::json!({}))
}

fn json_disabled(world: &Path) -> Option<Vec<String>> {
    let saved: serde_json::Value =
        serde_json::from_slice(&fs::read(world.join(SETTINGS)).ok()?).ok()?;
    Some(
        saved["disabled"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|v| v.as_str().map(str::to_string))
            .collect(),
    )
}

/// The root tag of the level file the world list reads (`worlds::level_file`), and that file.
fn level_dat(world: &Path) -> Option<(PathBuf, Tag)> {
    let (file, _) = worlds::level_file(world)?;
    let bytes = crate::instances::read_capped(&file, crate::instances::MAX_LEVEL_DAT).ok()?;
    let mut raw = Vec::new();
    let raw = match flate2::read::GzDecoder::new(&bytes[..])
        .take(64 << 20)
        .read_to_end(&mut raw)
    {
        Ok(_) => raw,
        Err(_) => bytes,
    };
    Some((file, nbt::read_named(&raw, Limits::default()).ok()?.0.tag))
}

fn pack_ids(tag: Option<&Tag>) -> Vec<String> {
    match tag {
        Some(Tag::List(ids)) => ids
            .iter()
            .filter_map(|id| match id {
                Tag::String(id) => Some(id.to_string_lossy()),
                _ => None,
            })
            .collect(),
        _ => Vec::new(),
    }
}

/// The packs the world's saved selection lists as disabled: the legacy
/// `datapacks.json` while the game hasn't migrated the world past it (the
/// game's own precedence), else level.dat's `DataPacks.Disabled`.
fn off_list(world: &Path) -> Vec<String> {
    json_disabled(world).unwrap_or_else(|| {
        let root = level_dat(world);
        pack_ids(
            root.as_ref()
                .and_then(|(_, r)| r.get("Data"))
                .and_then(|d| d.get("DataPacks"))
                .and_then(|p| p.get("Disabled")),
        )
    })
}

/// The data packs of the world folder `world`, by name.
pub fn list(world: &Path) -> Vec<DataPack> {
    let off = off_list(world);
    let mut packs: Vec<DataPack> = fs::read_dir(world.join("datapacks"))
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let path = e.path();
            let file = e.file_name().to_str()?.to_string();
            let zip = path.is_file() && file.to_ascii_lowercase().ends_with(".zip");
            if !(zip || path.is_dir()) {
                return None;
            }
            let meta: serde_json::Value =
                serde_json::from_slice(&entry(&path, "pack.mcmeta")?).ok()?;
            Some(DataPack {
                enabled: !off.contains(&format!("file/{file}")),
                description: plain(&meta["pack"]["description"]),
                file,
                path,
            })
        })
        .collect();
    packs.sort_by_key(|p| p.file.to_lowercase());
    packs
}

/// Whether a zip is a data pack: a `pack.mcmeta` and a `data/` folder.
fn check(file: &Path) -> Result<(), String> {
    let name = file
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let archive = fs::File::open(file).map_err(|e| format!("{}: {e}", file.display()))?;
    let zip = horizon_port_pack::zip_intake::open(archive)
        .map_err(|e| format!("{}: {e}", file.display()))?;
    if zip.index_for_name("pack.mcmeta").is_none() {
        return Err(format!("{name} is not a pack: it has no pack.mcmeta."));
    }
    let names: Vec<_> = zip
        .file_names()
        .collect::<Result<_, _>>()
        .map_err(|e| format!("{name} has an entry whose name can't be read: {e}"))?;
    if !names.iter().any(|n| n.starts_with("data/")) {
        return Err(format!(
            "{name} has no data folder: it is a resource pack, not a data pack."
        ));
    }
    Ok(())
}

/// Copies a data pack zip into the world's `datapacks/` under a free name. The game turns it on
/// the next time the world opens (or on `/reload`).
pub fn add(world: &Path, file: &Path) -> Result<DataPack, String> {
    check(file)?;
    let dir = world.join("datapacks");
    fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let name = file.file_name().ok_or("A pack file has a name")?;
    let stem = Path::new(name)
        .file_stem()
        .unwrap_or(name)
        .to_string_lossy();
    // The game only discovers archives ending in lowercase .zip. Normalize
    // just the new copy's suffix, keeping the source and its stem unchanged.
    let first = match name.to_str() {
        Some(name) if name.to_ascii_lowercase().ends_with(".zip") => {
            dir.join(format!("{}.zip", &name[..name.len() - 4]))
        }
        _ => dir.join(name),
    };
    let lock = worlds::try_lock_world(world)?;
    // A pack of the same name removed while it was disabled would stay off. `forget` can't change
    // that while the game has the world open, so such a name isn't free then.
    let off = match lock {
        Some(_) => Vec::new(),
        None => off_list(world),
    };
    let id = |pack: &Path| format!("file/{}", pack.file_name().unwrap().to_string_lossy());
    let copy_error = |e| format!("Could not copy {}: {e}", file.display());
    let mut source = fs::File::open(file).map_err(copy_error)?;
    let permissions = source.metadata().map_err(copy_error)?.permissions();
    let (target, mut copy) = (1..)
        .map(|n| match n {
            1 => first.clone(),
            n => dir.join(format!("{stem} ({n}).zip")),
        })
        .find_map(|p| {
            // Reserve a free name exclusively. While a world is open, two
            // imports can reach the same normalized name at the same time.
            // Directories, dangling links and disabled IDs still occupy names.
            if p.exists() || p.is_symlink() || off.contains(&id(&p)) {
                return None;
            }
            match fs::OpenOptions::new().write(true).create_new(true).open(&p) {
                Ok(copy) => Some(Ok((p, copy))),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => None,
                Err(e) => Some(Err(e)),
            }
        })
        .unwrap()
        .map_err(copy_error)?;
    let file_name = target.file_name().unwrap().to_string_lossy().into_owned();
    // Once reserved, a failure must take our copy back out: left in
    // `datapacks/`, the game would turn it on at the next open even though
    // the add reported failure (and the two selection lists may diverge).
    let added = (|| {
        std::io::copy(&mut source, &mut copy).map_err(copy_error)?;
        // As with fs::copy, validation can reopen the copied file even
        // under a restrictive Unix umask. Unix can unlink a read-only file.
        #[cfg(unix)]
        copy.set_permissions(permissions).map_err(copy_error)?;
        drop(copy);
        forget(world, &file_name, lock)?;
        let pack = list(world)
            .into_iter()
            .find(|p| p.file == file_name)
            .ok_or_else(|| format!("{} is not a data pack the game reads", target.display()))?;
        // Keep the new file writable until validation succeeds on Windows,
        // so a failed copy of a read-only source can still be removed.
        #[cfg(not(unix))]
        fs::set_permissions(&target, permissions).map_err(copy_error)?;
        Ok(pack)
    })();
    if let Err(e) = added {
        let _ = fs::remove_file(&target);
        return Err(e);
    }
    added
}

/// Drops `file/<name>` from the saved selection — both lists of the legacy
/// `datapacks.json` and of level.dat's `DataPacks` — when it is there, so a
/// pack taken out (or put back under the same name) does not stay listed.
/// Without a `lock` the game has the world open and the lists are its own: it
/// writes them, and everything else in level.dat, each time it saves.
fn forget(world: &Path, file: &str, lock: Option<WorldLock>) -> Result<(), String> {
    let Some(_lock) = lock else {
        return Ok(());
    };
    let id = format!("file/{file}");
    let mut s = settings(world);
    let mut changed = false;
    for key in ["enabled", "disabled"] {
        if let Some(list) = s[key].as_array_mut() {
            let before = list.len();
            list.retain(|v| v.as_str() != Some(id.as_str()));
            changed |= list.len() != before;
        }
    }
    if changed {
        let text = serde_json::to_string_pretty(&s).unwrap();
        worlds::replace_file(&world.join(SETTINGS), text.as_bytes())
            .map_err(|e| format!("{SETTINGS}: {e}"))?;
    }
    forget_in_level_dat(world, &id)
}

/// Drops `id` from level.dat's `DataPacks` lists; a level.dat that can't be
/// read (or has no such lists) is left as it is, as `worlds::rename_level` does.
fn forget_in_level_dat(world: &Path, id: &str) -> Result<(), String> {
    let Some((file, mut root)) = level_dat(world) else {
        return Ok(());
    };
    let Some(packs) = root.get_mut("Data").and_then(|d| d.get_mut("DataPacks")) else {
        return Ok(());
    };
    let mut changed = false;
    for key in ["Enabled", "Disabled"] {
        if let Some(Tag::List(list)) = packs.get_mut(key) {
            let before = list.len();
            list.retain(|v| !matches!(v, Tag::String(s) if s.to_string_lossy() == id));
            changed |= list.len() != before;
        }
    }
    if !changed {
        return Ok(());
    }
    worlds::write_level_dat(&file, root).map_err(|e| format!("{}: {e}", file.display()))
}

/// The data pack a command names: its file name, with or without `.zip`.
pub fn find(world: &Path, query: &str) -> Result<DataPack, String> {
    list(world)
        .into_iter()
        .find(|p| p.file == query || p.file.strip_suffix(".zip") == Some(query))
        .ok_or_else(|| {
            format!(
                "No data pack {query} in {}",
                world.join("datapacks").display()
            )
        })
}

/// Moves the data pack to the system's trash and forgets it in the saved selection.
pub fn remove(world: &Path, pack: &DataPack) -> Result<(), String> {
    // First, so that a world that can't be locked keeps its pack.
    let lock = worlds::try_lock_world(world)?;
    crate::desktop_seams::to_trash(&pack.path)
        .map_err(|e| format!("Could not move {} to the trash: {e}", pack.file))?;
    forget(world, &pack.file, lock)
}

/// What of a data pack the game reads today (`DataStore::load`, `worldgen_overrides`):
/// `data/<namespace>/<kind>/`. A tag is `<registry> tag`; worldgen is `worldgen` for the folders
/// in `WORLDGEN_READ` and `worldgen <folder>` for the rest.
pub const READ: [&str; 25] = [
    "function",
    "function tag",
    "predicate",
    "item_modifier",
    "recipe",
    "recipe_filter",
    "loot_table",
    "advancement",
    "villager_trade",
    "trade_set",
    "damage_type",
    "dimension",
    "dimension_type",
    "structure",
    "worldgen",
    "item tag",
    "block tag",
    "fluid tag",
    "enchantment tag",
    "instrument tag",
    "entity_type tag",
    "damage_type tag",
    "dialog tag",
    "biome tag",
    "dialog",
];

/// The `worldgen/` folders the chunk generator reads (`overrides::KINDS`).
const WORLDGEN_READ: [&str; 14] = [
    "biome",
    "block_state_provider",
    "carver",
    "feature",
    "density_function",
    "material_condition",
    "material_rule",
    "noise",
    "noise_settings",
    "placed_feature",
    "processor_list",
    "structure",
    "structure_set",
    "template_pool",
];

/// A data pack's files by kind (`function`, `worldgen`, `item tag`...), with how many each.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Coverage {
    /// What Horizon runs.
    pub read: Vec<(String, usize)>,
    /// What it doesn't read yet.
    pub unread: Vec<(String, usize)>,
}

impl Coverage {
    /// "Runs its 12 functions, 1 predicate. Not read yet: 40 worldgen, 3 recipes."
    pub fn summary(&self) -> String {
        let runs = match self.read.is_empty() {
            true => "Nothing in it runs in Horizon yet.".to_string(),
            false => format!("Runs its {}.", counts(&self.read)),
        };
        match self.unread.is_empty() {
            true => runs,
            false => format!("{runs} Not read yet: {}.", self.not_read()),
        }
    }

    /// "1077 worldgen, 653 loot tables, 16 recipes": what Horizon doesn't read yet, the six
    /// biggest kinds and how many other kinds.
    pub fn not_read(&self) -> String {
        let mut biggest = self.unread.clone();
        biggest.sort_by_key(|(_, n)| std::cmp::Reverse(*n));
        let others = biggest.len().saturating_sub(6);
        biggest.truncate(6);
        match others {
            0 => counts(&biggest),
            1 => format!("{} and 1 other kind", counts(&biggest)),
            n => format!("{} and {n} other kinds", counts(&biggest)),
        }
    }
}

/// The folders of a data pack, `tags/` included, that had a plural name before 1.21.
const PLURAL: [&str; 12] = [
    "advancements",
    "blocks",
    "entity_types",
    "fluids",
    "functions",
    "game_events",
    "item_modifiers",
    "items",
    "loot_tables",
    "predicates",
    "recipes",
    "structures",
];

fn counts(list: &[(String, usize)]) -> String {
    list.iter()
        .map(|(k, n)| {
            // Packs for 1.20 and older name these folders in the plural.
            let (folder, tag) = match k.strip_suffix(" tag") {
                Some(folder) => (folder, " tag"),
                None => (k.as_str(), ""),
            };
            let folder = match PLURAL.contains(&folder) {
                true => &folder[..folder.len() - 1],
                false => folder,
            };
            let one = format!("{folder}{tag}").replace('_', " ");
            match *n == 1 || one == "worldgen" {
                true => format!("{n} {one}"),
                false => format!("{n} {one}s"),
            }
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// Counts a data pack zip's files by kind, and splits them into what the game reads and what
/// it doesn't yet.
pub fn coverage(file: &Path) -> Result<Coverage, String> {
    let archive = fs::File::open(file).map_err(|e| format!("{}: {e}", file.display()))?;
    let zip = horizon_port_pack::zip_intake::open(archive)
        .map_err(|e| format!("{}: {e}", file.display()))?;
    let mut kinds = std::collections::BTreeMap::<String, usize>::new();
    let names: Vec<_> = zip
        .file_names()
        .collect::<Result<_, _>>()
        .map_err(|e| format!("{}: {e}", file.display()))?;
    for name in names.iter().filter(|n| !n.ends_with('/')) {
        let parts: Vec<&str> = name.split('/').collect();
        let kind = match parts.as_slice() {
            ["data", _, "tags", "worldgen", registry, _, ..] => format!("{registry} tag"),
            ["data", _, "tags", tag, _, ..] => format!("{tag} tag"),
            ["data", _, "worldgen", folder, _, ..] if WORLDGEN_READ.contains(folder) => {
                "worldgen".to_string()
            }
            ["data", _, "worldgen", folder, _, ..] => format!("worldgen {folder}"),
            ["data", _, kind, _, ..] => kind.to_string(),
            _ => continue,
        };
        *kinds.entry(kind).or_default() += 1;
    }
    let (read, unread) = kinds
        .into_iter()
        .partition(|(k, _)| READ.contains(&k.as_str()));
    Ok(Coverage { read, unread })
}

#[cfg(test)]
#[path = "datapacks/tests.rs"]
mod tests;

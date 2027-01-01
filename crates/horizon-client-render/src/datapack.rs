//! Data packs (`<world>/datapacks`: folders and zips with `pack.mcmeta`) and
//! the parts of them commands use: `.mcfunction` functions (with macros and
//! line continuation), function tags and predicates.
use crate::resource_source::ResourceSource;
mod slot_sources;
use crate::zip::Zip;
use std::{
    collections::{BTreeMap, HashSet},
    path::{Path, PathBuf},
    sync::Arc,
};
use {
    horizon_core::nbt::Tag,
    horizon_world::pack_filter::PackFilter,
    horizon_world::worldgen::{
        overrides,
        overrides::{PackFile, WorldgenOverrides},
    },
};

/// A pack on disk.
#[derive(Clone, Debug, PartialEq)]
pub struct DataPack {
    /// `file/<name>` in `/datapack` and level.dat.
    pub id: String,
    source: ResourceSource,
    /// Presentation and selection supplied by an additional repository source.
    pub selection: Option<crate::pack_screen::PackInfo>,
}
impl DataPack {
    /// Whether this repository entry comes from the feature-pack source.
    pub fn is_feature(&self) -> bool {
        self.selection
            .as_ref()
            .is_some_and(|info| info.source == crate::pack_screen::Source::Feature)
    }
    /// A named resource layer, retaining its open source for lazy reads.
    pub fn from_source(id: String, source: ResourceSource) -> Self {
        Self {
            id,
            source,
            selection: None,
        }
    }
    pub fn source(&self) -> &ResourceSource {
        &self.source
    }
    /// The mod that registered this pack (`add_pack_finders`, id `mod/<mod>:<path>`). A folder's
    /// or zip's id is `file/<name>`, so a player's pack can't pass for one.
    pub fn registering_mod(&self) -> Option<&str> {
        let location = self.id.strip_prefix("mod/")?;
        location.split(':').next()
    }
    /// Every file path under `prefix` (relative to the pack root).
    pub fn list(&self, prefix: &str) -> Vec<String> {
        self.source.list(prefix)
    }
    /// The files of `<top>/<namespace>/<kind>/` for each kind, in the order
    /// `list("<top>/")` gives them. A folder pack walks only those folders:
    /// the built-in pack holds about 10,000 other data files.
    pub fn list_under(&self, top: &str, kinds: &[&str]) -> Vec<String> {
        self.source.list_under(top, kinds)
    }
    /// The files of `data/<namespace>/<kind>/` for each kind.
    pub fn list_kinds(&self, kinds: &[&str]) -> Vec<String> {
        self.list_under("data", kinds)
    }

    /// The files of `data/<namespace>/<folder>/` in every namespace, as
    /// `list` names them; a folder pack walks only those folders.
    pub fn list_folder(&self, folder: &str) -> Vec<String> {
        self.list_kinds(&[folder])
    }
    /// The ids of the pack's `data/<namespace>/<kind>/<path>.json` files, unread.
    pub fn ids(&self, kind: &str) -> Vec<String> {
        self.list_folder(kind)
            .iter()
            .filter_map(|file| resource_id(file, kind, ".json"))
            .collect()
    }
    pub fn read(&self, path: &str) -> Option<Vec<u8>> {
        self.source.read(path).ok()
    }

    /// The `description` of `pack.mcmeta`, as text.
    pub fn description(&self) -> String {
        let Some(bytes) = self.read("pack.mcmeta") else {
            return String::new();
        };
        let v: serde_json::Value = serde_json::from_slice(&bytes).unwrap_or_default();
        match &v["pack"]["description"] {
            serde_json::Value::String(s) => s.clone(),
            other => other["text"].as_str().unwrap_or_default().to_owned(),
        }
    }
    /// The `features.enabled` flag ids of `pack.mcmeta`
    /// (`FeatureFlagsMetadataSection`): the flags the pack asks to turn on.
    pub fn features(&self) -> Vec<String> {
        self.mcmeta()["features"]["enabled"]
            .as_array()
            .map(|a| {
                a.iter()
                    .filter_map(|f| f.as_str().map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default()
    }
    /// The `filter` section of `pack.mcmeta` (`ResourceFilterSection`): what
    /// the pack hides of every pack below it, the built-in one included.
    pub fn filter(&self) -> Option<PackFilter> {
        PackFilter::from_meta(&self.id, &self.mcmeta())
    }
    /// The `pack.mcmeta` as JSON, empty when it is missing or unreadable.
    fn mcmeta(&self) -> serde_json::Value {
        self.read("pack.mcmeta")
            .and_then(|b| crate::packs::parse_meta(&b))
            .unwrap_or_default()
    }
}
impl DataPack {
    /// A mod's passive data layer, without reading the archive's pack metadata.
    pub fn mod_layer(id: String, source: &crate::packs::Source) -> std::io::Result<Self> {
        Ok(Self {
            id,
            source: source.open()?,
            selection: None,
        })
    }
    /// The built-in `vanilla` pack: the game's own data directory.
    pub fn builtin(root: &Path) -> Self {
        DataPack {
            id: "vanilla".into(),
            source: ResourceSource::directory(root.to_path_buf()),
            selection: None,
        }
    }
}
/// The packs in `<world>/datapacks`, sorted by name.
pub fn discover(world: &Path) -> Vec<DataPack> {
    discover_folder(&world.join("datapacks"))
}
/// `FolderRepositorySource.loadPacks`: packs in Create World's temporary
/// folder or a world's data-pack directory, with required folder metadata.
pub fn discover_folder(dir: &Path) -> Vec<DataPack> {
    discover_folder_with(dir, &crate::packs::DirectoryValidator::game())
}
/// [`discover_folder`] under an explicit `allowed_symlinks.txt` validator.
pub(crate) fn discover_folder_with(
    dir: &Path,
    validator: &crate::packs::DirectoryValidator,
) -> Vec<DataPack> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut packs = Vec::new();
    for e in entries.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        // `PackDetector.detectPackResources`: a link, or a pack holding one, is
        // not a pack unless the validator allows the target; the id stays the
        // entry's name while the contents come from the target.
        let path = match crate::packs::detected_pack_path(&e.path(), validator) {
            Ok(Some(path)) => path,
            Ok(None) => continue,
            Err(err) => {
                log::warn!(
                    "Failed to read properties of '{}', ignoring: {err}",
                    e.path().display()
                );
                continue;
            }
        };
        let id = format!("file/{name}");
        // The metadata is read once here: the gate's parsed value is handed
        // to `with_overlays`, so a zip's `pack.mcmeta` is not charged to the
        // archive's shared unpack budget a second time.
        let (source, meta) = if path.is_dir() {
            let Some(meta) = folder_metadata(&path) else {
                continue;
            };
            (ResourceSource::directory(path), meta)
        } else if path
            .file_name()
            .is_some_and(|n| n.to_string_lossy().ends_with(".zip"))
        {
            let Ok(z) = Zip::open(&path) else {
                continue;
            };
            let Some(meta) = zip_metadata(&z, &id) else {
                continue;
            };
            (ResourceSource::opened_archive(z), meta)
        } else {
            continue;
        };
        if let Some(source) = with_overlays(&id, source, Some(&meta)) {
            packs.push(DataPack {
                id,
                source,
                selection: None,
            });
        }
    }
    packs.sort_by(|a, b| a.id.cmp(&b.id));
    packs
}
/// `Pack.readPackMetadata` and `Pack.open`: the pack's resources with the
/// `overlays` entries that apply to the data pack format laid over its base
/// (`OverlayedPackResources`), so every reader of the pack sees them. None
/// when the overlay section does not parse: vanilla then drops the pack.
fn with_overlays(
    id: &str,
    base: ResourceSource,
    parsed: Option<&serde_json::Value>,
) -> Option<ResourceSource> {
    let fallback;
    let meta = match parsed {
        Some(meta) => meta,
        None => {
            fallback = base
                .read("pack.mcmeta")
                .ok()
                .and_then(|bytes| crate::packs::parse_meta(&bytes))
                .unwrap_or_default();
            &fallback
        }
    };
    let overlays = match crate::packs::overlays_for(meta, horizon_core::version::DATA_PACK_FORMAT) {
        Ok(overlays) => overlays,
        Err(error) => {
            log::warn!("Failed to read pack {id} metadata: {error}");
            return None;
        }
    };
    ResourceSource::overlaid(base, &overlays)
        .inspect_err(|error| log::warn!("Failed to open pack {id}: {error}"))
        .ok()
}
/// `Pack.readPackMetadata`: even its fallback codec requires a pack section
/// whose description decodes with the Component codec. Keep this folder gate
/// separate from format compatibility. The parsed metadata rides along to
/// `with_overlays`, which does not read it again.
fn folder_metadata(path: &Path) -> Option<serde_json::Value> {
    let meta = std::fs::read(path.join("pack.mcmeta"))
        .ok()
        .and_then(|bytes| crate::packs::parse_meta(&bytes))?;
    metadata_admissible(&meta).then_some(meta)
}
/// The zip branch's [`folder_metadata`]: `Pack.readPackMetadata` reads a zip
/// pack's metadata the same way, so a `pack.mcmeta` that does not parse (or
/// has no description) drops the pack instead of loading it with the
/// metadata defaulted away — with the failure logged, as the overlay gate
/// below logs its own, so a dropped pack is not a silent one.
fn zip_metadata(zip: &Zip, id: &str) -> Option<serde_json::Value> {
    let bytes = match zip.read("pack.mcmeta") {
        Ok(bytes) => bytes,
        Err(error) => {
            log::warn!("Failed to read pack {id} metadata: {error}");
            return None;
        }
    };
    let Some(meta) = crate::packs::parse_meta(&bytes) else {
        log::warn!("Failed to read pack {id} metadata: pack.mcmeta does not parse");
        return None;
    };
    if metadata_admissible(&meta) {
        Some(meta)
    } else {
        log::warn!(
            "Failed to read pack {id} metadata: pack.mcmeta has no admissible pack description"
        );
        None
    }
}
/// The pre-codec gate, kept for resource packs: a pack section with a
/// non-null description. The Component codec gate is data-pack scope.
pub(crate) fn metadata_present(meta: &serde_json::Value) -> bool {
    meta.as_object()
        .and_then(|root| root.get("pack"))
        .and_then(serde_json::Value::as_object)
        .and_then(|pack| pack.get("description"))
        .is_some_and(|description| !description.is_null())
}
pub(crate) fn metadata_admissible(meta: &serde_json::Value) -> bool {
    meta.as_object()
        .and_then(|root| root.get("pack"))
        .and_then(serde_json::Value::as_object)
        .and_then(|pack| pack.get("description"))
        .is_some_and(|description| {
            !description.is_null() && horizon_command::component::decode_json(description).is_ok()
        })
}
/// The resources root's built-in feature packs (`ServerPacksSource`
/// scanning the game's `data/minecraft/datapacks`): every folder with a
/// `pack.mcmeta`, a feature pack (`PackSource.FEATURE`). Off until a world
/// selects them.
pub fn feature_packs(resources: &Path) -> Vec<DataPack> {
    let Ok(entries) = std::fs::read_dir(resources.join("data").join("minecraft").join("datapacks"))
    else {
        return Vec::new();
    };
    let mut packs = Vec::new();
    for e in entries.flatten() {
        let path = e.path();
        let Some(meta) = std::fs::read(path.join("pack.mcmeta"))
            .ok()
            .and_then(|bytes| crate::packs::parse_meta(&bytes))
        else {
            continue;
        };
        if !metadata_admissible(&meta) {
            continue;
        }
        {
            let id = e.file_name().to_string_lossy().into_owned();
            let Some(source) = with_overlays(&id, ResourceSource::directory(path), Some(&meta))
            else {
                continue;
            };
            let mut pack = DataPack {
                id,
                source,
                selection: None,
            };
            let (description, description_style) =
                crate::packs::component_root(&meta["pack"]["description"]);
            let name = format!("dataPack.{}.name", pack.id);
            pack.selection = Some(crate::pack_screen::PackInfo {
                id: pack.id.clone(),
                title: if crate::lang::has(&name) {
                    crate::text::Text::translate(&name, &[])
                } else {
                    crate::text::Text::literal(pack.id.clone())
                },
                description,
                description_style,
                source: crate::pack_screen::Source::Feature,
                compat: crate::packs::compatibility_for(
                    &meta,
                    horizon_core::version::DATA_PACK_FORMAT,
                ),
                icon: None,
                required: false,
                // `ServerPacksSource.FEATURE_SELECTION_CONFIG`: not required,
                // inserted at the top, free to move.
                position: crate::packs::Position::Top,
                fixed: false,
                hidden: false,
            });
            packs.push(pack);
        }
    }
    packs.sort_by(|a, b| a.id.cmp(&b.id));
    packs
}
/// The packs of `<world>/datapacks` plus the resources root's feature packs:
/// the world's whole repository, as `PackRepository.reload` sees it.
pub fn discover_with_features(world_root: &Path, resources: &Path) -> Vec<DataPack> {
    let mut packs = discover(world_root);
    packs.extend(feature_packs(resources));
    packs
}

/// Built-in and contributed feature packs offered as world experiments.
pub fn feature_repository(
    resources: &Path,
    additional: &[std::sync::Arc<DataPack>],
) -> Vec<DataPack> {
    let mut packs = feature_packs(resources);
    packs.extend(
        additional
            .iter()
            .filter(|pack| {
                pack.selection
                    .as_ref()
                    .is_some_and(|info| info.source == crate::pack_screen::Source::Feature)
            })
            .map(|pack| (**pack).clone()),
    );
    packs
}

// ---- Create World ------------------------------------------------------------

/// Create World's Data Packs screen (`PackSelectionScreen` on vanilla's
/// `mcworld-` folder): the folder's packs (`PackSource.WORLD`), the
/// built-in one (`resources` holds its `pack.png`), and the feature packs
/// of `resources` (`PackSource.FEATURE`), available at the bottom and off
/// until picked — the Experiments.
pub fn screen_packs(dir: &Path, resources: &Path) -> Vec<crate::pack_screen::PackInfo> {
    use crate::{
        pack_screen::{Compat, PackInfo, Source, load_icon},
        packs::Position,
        text::{Style, Text},
    };
    let format = horizon_core::version::DATA_PACK_FORMAT;
    let mut infos: Vec<PackInfo> = crate::packs::folder(dir, format)
        .into_iter()
        .map(|p| PackInfo {
            icon: p.icon_png().as_deref().and_then(load_icon),
            id: p.id,
            title: p.title,
            description: p.raw_description,
            description_style: p.description_style,
            source: Source::World,
            compat: p.compatibility,
            required: false,
            position: Position::Top,
            fixed: false,
            hidden: false,
        })
        .collect();
    infos.push(PackInfo {
        id: "vanilla".into(),
        title: Text::translate("dataPack.vanilla.name", &[]),
        description: Text::translate("dataPack.vanilla.description", &[]),
        description_style: Style::default(),
        source: Source::BuiltIn,
        compat: Compat::Compatible,
        icon: std::fs::read(resources.join("pack.png"))
            .ok()
            .as_deref()
            .and_then(load_icon),
        required: false,
        position: Position::Bottom,
        fixed: false,
        hidden: false,
    });
    for p in feature_packs(resources) {
        infos.extend(p.selection);
    }
    infos
}
/// The folder of a game folder whose packs every new world there starts with: a modpack's profile
/// keeps the packs of its data-only jars here (`horizon-port-pack`). Each world gets its own copy,
/// as Create World's packs do, so a world keeps working when the folder changes. Vanilla has no
/// such folder, and without one nothing here happens.
pub const NEW_WORLD_PACKS: &str = "new-world-datapacks";

/// Create World's temporary pack folder holding `game_dir`'s [`NEW_WORLD_PACKS`], and their ids,
/// to show them selected in the Data Packs screen. `None` when there are none.
pub fn seed_create_world(game_dir: &Path) -> Option<(PathBuf, Vec<String>)> {
    seed_create_world_with(game_dir, &crate::packs::DirectoryValidator::game())
}
fn seed_create_world_with(
    game_dir: &Path,
    validator: &crate::packs::DirectoryValidator,
) -> Option<(PathBuf, Vec<String>)> {
    let from = game_dir.join(NEW_WORLD_PACKS);
    if from.is_symlink() {
        return None;
    }
    let packs = discover_folder_with(&from, validator);
    let ids: Vec<String> = packs.into_iter().map(|p| p.id).collect();
    if ids.is_empty() {
        return None;
    }
    let seeded = temp_folder().map_err(|e| e.to_string()).and_then(|dir| {
        let copied = copy_packs_with(&from, &dir, validator);
        if copied.is_err() {
            let _ = std::fs::remove_dir_all(&dir);
        }
        copied.map(|()| dir)
    });
    match seeded {
        Ok(dir) => Some((dir, ids)),
        Err(e) => {
            log::warn!("Horizon: data packs for new worlds: {e}");
            None
        }
    }
}

/// A world about to be created without Create World (`--world`, the control socket) gets
/// `game_dir`'s [`NEW_WORLD_PACKS`]. The game turns on every pack it finds in a world.
pub fn install_new_world_packs(game_dir: &Path, world: &Path) -> Result<(), String> {
    let from = game_dir.join(NEW_WORLD_PACKS);
    let exists = |name: &str| world.join(name).exists();
    if !from.is_dir() || exists("level.dat") || exists("level.dat_old") {
        return Ok(());
    }
    copy_packs(&from, &world.join("datapacks"))
}

/// A new empty folder for Create World's packs
/// (`Files.createTempDirectory("mcworld-")`).
pub fn temp_folder() -> std::io::Result<PathBuf> {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("mcworld-{}-{nanos}", std::process::id()));
    std::fs::create_dir_all(&dir)?;
    Ok(dir)
}
/// What's in a folder of packs, to notice packs added or removed while the
/// screen shows it (`PackSelectionScreen.Watcher`).
pub fn folder_stamp(dir: &Path) -> Vec<(String, Option<std::time::SystemTime>)> {
    let mut stamp: Vec<_> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| {
            let modified = e.metadata().and_then(|m| m.modified()).ok();
            (e.file_name().to_string_lossy().into_owned(), modified)
        })
        .collect();
    stamp.sort();
    stamp
}
/// Create World's packs into the new world before it opens
/// (`CreateWorldScreen.createNewWorldDirectory`): everything in `dir` goes to
/// `<world>/datapacks`. Which of them are on is the world's level.dat
/// `DataPacks` (`WorldDataConfiguration.dataPacks`), written with the level.
pub fn install(dir: &Path, world: &Path) -> Result<(), String> {
    copy_packs(dir, &world.join("datapacks"))
}
/// A world's data pack selection, `DataPackConfig`: the enabled pack ids,
/// lowest priority first, and the disabled ones.
pub type Selection = (Vec<String>, Vec<String>);
/// The file older Horizon builds kept a world's selection in, instead of
/// level.dat's `DataPacks`.
pub const LEGACY_SELECTION_FILE: &str = "datapacks.json";
/// The selection an older Horizon build saved in `<world>/datapacks.json`
/// (`{"enabled": [...], "disabled": [...]}`), `None` without one. It stands
/// for level.dat's `DataPacks` until the world is saved again, which writes
/// the selection to level.dat and removes the file.
pub fn legacy_selection(world: &Path) -> Option<Selection> {
    let saved: serde_json::Value =
        serde_json::from_slice(&std::fs::read(world.join(LEGACY_SELECTION_FILE)).ok()?).ok()?;
    let list = |key: &str| -> Vec<String> {
        saved[key]
            .as_array()
            .map(|a| {
                a.iter()
                    .filter_map(|s| s.as_str().map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default()
    };
    Some((list("enabled"), list("disabled")))
}
/// Whether `MinecraftServer.configurePackRepository` selects the built-in
/// `vanilla` pack for the `saved` selection, when `enabled` are the other
/// packs it selects: the selection lists it as enabled, or does not list it
/// as disabled (a built-in pack is added automatically), or nothing else is
/// selected ("No datapacks selected, forcing vanilla"). Vanilla's
/// empty-selection check runs before `enableForcedFeaturePacks`, so a
/// feature pack the selection did not list does not stop the forcing.
pub fn vanilla_selected(saved: Option<&Selection>, enabled: &[String], packs: &[DataPack]) -> bool {
    let listed: &[String] = saved.map_or(&[], |(on, _)| on);
    let only_forced = enabled.iter().all(|id| {
        !listed.contains(id)
            && packs
                .iter()
                .find(|p| &p.id == id)
                .is_some_and(|p| p.is_feature() && !p.features().is_empty())
    });
    saved.is_none_or(|(on, off)| {
        on.iter().any(|id| id == "vanilla") || !off.iter().any(|id| id == "vanilla")
    }) || only_forced
}

/// Save the world's selected pack order and exclusions before it opens.
pub fn write_selection(
    world: &Path,
    enabled: &[String],
    disabled: &[String],
) -> Result<(), String> {
    let json = serde_json::json!({ "enabled": enabled, "disabled": disabled });
    let file = world.join("datapacks.json");
    std::fs::write(&file, json.to_string()).map_err(|e| format!("{}: {e}", file.display()))
}
/// Re-Create World's packs from a saved world: a new folder holding a copy of
/// its `datapacks` (`CreateWorldScreen.createTempDataPackDirFromExistingWorld`; `None` when the
/// world has none), and the selection its `saved` one (level.dat's `DataPacks`) makes, lowest
/// priority first (`WorldOpenFlows.recreateWorldData` keeps the world's `DataConfiguration`).
/// The built-in pack is selected unless the world turned it off.
pub fn for_recreate(world: &Path, saved: Option<&Selection>) -> (Option<PathBuf>, Vec<String>) {
    for_recreate_with(world, saved, &crate::packs::DirectoryValidator::game())
}
fn for_recreate_with(
    world: &Path,
    saved: Option<&Selection>,
    validator: &crate::packs::DirectoryValidator,
) -> (Option<PathBuf>, Vec<String>) {
    let from = world.join("datapacks");
    // Vanilla doesn't open a world with a link in it to recreate it either.
    let packs = if from.is_symlink() {
        Vec::new()
    } else {
        discover_folder_with(&from, validator)
    };
    // No flags here: the recreated world keeps the original's
    // `enabled_features`, and the flag-aware load re-adds the feature packs
    // it asks for (`for_recreate`'s selection only seeds the new world's
    // `DataPacks`).
    let (mut selected, below) = enabled_ids_with_below(saved, &packs, &[]);
    if vanilla_selected(saved, &selected, &packs) {
        selected.insert(below.min(selected.len()), "vanilla".into());
    }
    if packs.is_empty() {
        return (None, selected);
    }
    let dir = temp_folder().ok().and_then(|dir| {
        if copy_packs_with(&from, &dir, validator).is_ok() {
            Some(dir)
        } else {
            let _ = std::fs::remove_dir_all(&dir);
            None
        }
    });
    (dir, selected)
}
/// What is in a folder of packs, into another. A link in it, or in one of its packs, that
/// `allowed_symlinks.txt` doesn't allow leaves that pack out, as [`discover_folder`] does: it could
/// bring any file of this computer into a world, which Realms then uploads. A pack that can't be
/// read is an error, so that no world is made without it.
fn copy_packs(from: &Path, to: &Path) -> Result<(), String> {
    copy_packs_with(from, to, &crate::packs::DirectoryValidator::game())
}
fn copy_packs_with(
    from: &Path,
    to: &Path,
    validator: &crate::packs::DirectoryValidator,
) -> Result<(), String> {
    let err = |e: std::io::Error| format!("{} -> {}: {e}", from.display(), to.display());
    not_a_link(from)?;
    let root = std::fs::canonicalize(from).map_err(err)?;
    not_a_link(to)?;
    std::fs::create_dir_all(to).map_err(err)?;
    for e in std::fs::read_dir(from).map_err(err)? {
        let e = e.map_err(err)?;
        let pack = crate::packs::copied_pack_path(&e.path(), validator)
            .map_err(|err| format!("{}: {err}", e.path().display()))?;
        if let Some(pack) = pack {
            // Each pack starts anew: two of them may link to the same folder, and both need it.
            let mut seen = HashSet::from([root.clone()]);
            copy(&pack, &to.join(e.file_name()), &mut seen)?;
        }
    }
    Ok(())
}
/// Reject links at the source root and at each destination path.
fn not_a_link(path: &Path) -> Result<(), String> {
    match std::fs::symlink_metadata(path) {
        Ok(meta) if meta.is_symlink() => {
            Err(format!("{} is a link to another place", path.display()))
        }
        Ok(_) => Ok(()),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(format!("{}: {err}", path.display())),
    }
}
/// Follow allowed links while copying each canonical folder at most once for each pack.
fn copy(from: &Path, to: &Path, seen: &mut HashSet<PathBuf>) -> Result<(), String> {
    let fail = |e: &dyn std::fmt::Display| format!("{} -> {}: {e}", from.display(), to.display());
    let err = |e: std::io::Error| fail(&e);
    not_a_link(to)?;
    let kind = std::fs::metadata(from).map_err(err)?;
    if kind.is_file() {
        return std::fs::copy(from, to).map(drop).map_err(err);
    }
    if !kind.is_dir() {
        return Err(fail(&"neither a file nor a folder"));
    }
    let folder = std::fs::canonicalize(from).map_err(err)?;
    if !seen.insert(folder.clone()) {
        return Err(fail(&"a link to a folder it is in or one already visited"));
    }
    std::fs::create_dir_all(to).map_err(err)?;
    let copy_of = std::fs::canonicalize(to).map_err(err)?;
    if copy_of.starts_with(&folder) {
        return Err(fail(&"a link to a folder it is in"));
    }
    for e in std::fs::read_dir(from).map_err(err)? {
        let e = e.map_err(err)?;
        copy(&e.path(), &to.join(e.file_name()), seen)?;
    }
    Ok(())
}

include!("datapack/functions.rs");
include!("datapack/store.rs");
include!("datapack/selection.rs");

#[cfg(test)]
mod store_tests;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod worldgen_tests;

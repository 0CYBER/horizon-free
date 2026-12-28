//! Data packs (`<world>/datapacks`: folders and zips with `pack.mcmeta`) and
//! the parts of them commands use: `.mcfunction` functions (with macros and
//! line continuation), function tags and predicates.
use crate::resource_source::ResourceSource;
mod slot_sources;
#[cfg(test)]
mod worldgen_tests;
use crate::zip::Zip;
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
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
    let from = game_dir.join(NEW_WORLD_PACKS);
    let ids: Vec<String> = discover_folder(&from).into_iter().map(|p| p.id).collect();
    if ids.is_empty() {
        return None;
    }
    let seeded = temp_folder()
        .map_err(|e| e.to_string())
        .and_then(|dir| copy(&from, &dir).map(|()| dir));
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
    copy(&from, &world.join("datapacks"))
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
/// (`copyTempDataPackDirToNewWorld`): every pack of `dir` goes to
/// `<world>/datapacks`. Which of them are on is the world's level.dat
/// `DataPacks` (`WorldDataConfiguration.dataPacks`), written with the level.
pub fn install(dir: &Path, world: &Path) -> Result<(), String> {
    let err = |p: &Path, e: std::io::Error| format!("{}: {e}", p.display());
    let target = world.join("datapacks");
    std::fs::create_dir_all(&target).map_err(|e| err(&target, e))?;
    for pack in crate::packs::folder(dir, horizon_core::version::DATA_PACK_FORMAT) {
        let from = match &pack.source {
            crate::packs::Source::Dir(from) | crate::packs::Source::Zip(from) => from,
            crate::packs::Source::Opened(_) => {
                return Err(format!(
                    "{}: an open resource layer cannot be installed as a file pack",
                    pack.id
                ));
            }
        };
        copy(from, &target.join(pack.id.trim_start_matches("file/")))?;
    }
    Ok(())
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
    let packs = discover(world);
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
        if copy(&world.join("datapacks"), &dir).is_ok() {
            Some(dir)
        } else {
            let _ = std::fs::remove_dir_all(&dir);
            None
        }
    });
    (dir, selected)
}
/// A file, or a folder and everything in it.
fn copy(from: &Path, to: &Path) -> Result<(), String> {
    let err = |e: std::io::Error| format!("{} -> {}: {e}", from.display(), to.display());
    if !from.is_dir() {
        return std::fs::copy(from, to).map(drop).map_err(err);
    }
    std::fs::create_dir_all(to).map_err(err)?;
    for e in std::fs::read_dir(from).map_err(err)?.flatten() {
        copy(&e.path(), &to.join(e.file_name()))?;
    }
    Ok(())
}

// ---- functions ---------------------------------------------------------------

/// A `.mcfunction`: plain command lines and macro lines.
#[derive(Clone, Debug, PartialEq)]
pub struct Function {
    pub id: String,
    pub lines: Vec<FunctionLine>,
    /// Macro parameter names in order of first use.
    pub parameters: Vec<String>,
}
#[derive(Clone, Debug, PartialEq)]
pub enum FunctionLine {
    Command(String),
    /// A `$` line: text with `$(name)` placeholders.
    Macro(String),
}
impl Function {
    pub fn is_macro(&self) -> bool {
        !self.parameters.is_empty()
    }
    /// `MacroFunction.instantiate`: the command lines with the arguments
    /// substituted. The error is the translation key and its arguments.
    pub fn instantiate(
        &self,
        arguments: Option<&Tag>,
    ) -> Result<Vec<String>, (String, Vec<String>)> {
        let mut values: BTreeMap<&str, String> = BTreeMap::new();
        if self.is_macro() {
            let Some(args) = arguments else {
                return Err((
                    "commands.function.error.missing_arguments".into(),
                    vec![self.id.clone()],
                ));
            };
            for p in &self.parameters {
                let Some(v) = args.get(p) else {
                    return Err((
                        "commands.function.error.missing_argument".into(),
                        vec![self.id.clone(), p.clone()],
                    ));
                };
                values.insert(p, stringify(v));
            }
        }
        Ok(self
            .lines
            .iter()
            .map(|l| match l {
                FunctionLine::Command(c) => c.clone(),
                FunctionLine::Macro(t) => substitute(t, &values),
            })
            .collect())
    }
}
/// `MacroFunction.stringify`.
fn stringify(tag: &Tag) -> String {
    match tag {
        Tag::Float(v) => decimal(f64::from(f32::from_bits(*v))),
        Tag::Double(v) => decimal(f64::from_bits(*v)),
        Tag::Byte(v) => v.to_string(),
        Tag::Short(v) => v.to_string(),
        Tag::Long(v) => v.to_string(),
        Tag::String(s) => s.to_string_lossy(),
        other => crate::snbt::to_snbt(other),
    }
}
/// `DecimalFormat("#")` with up to 15 fraction digits.
fn decimal(v: f64) -> String {
    if v.is_nan() {
        return "NaN".into();
    }
    let s = format!("{v:.15}");
    let s = s.trim_end_matches('0').trim_end_matches('.');
    if s == "-0" || s.is_empty() {
        "0".into()
    } else {
        s.to_owned()
    }
}
fn substitute(template: &str, values: &BTreeMap<&str, String>) -> String {
    let mut out = String::new();
    let mut rest = template;
    while let Some(i) = rest.find("$(") {
        out.push_str(&rest[..i]);
        let after = &rest[i + 2..];
        match after.find(')') {
            Some(j) => {
                if let Some(v) = values.get(&after[..j]) {
                    out.push_str(v);
                }
                rest = &after[j + 1..];
            }
            None => {
                out.push_str(&rest[i..]);
                rest = "";
            }
        }
    }
    out.push_str(rest);
    out
}
fn macro_parameters(line: &str) -> Result<Vec<String>, String> {
    let mut out = Vec::new();
    let mut rest = line;
    while let Some(i) = rest.find("$(") {
        let after = &rest[i + 2..];
        let Some(j) = after.find(')') else {
            return Err(format!("Unterminated macro variable in '{line}'"));
        };
        let name = &after[..j];
        if name.is_empty() || !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
            return Err(format!("Invalid macro variable name '{name}' in '{line}'"));
        }
        out.push(name.to_owned());
        rest = &after[j + 1..];
    }
    Ok(out)
}
/// `CommandFunction.checkCommandLineLength`: the longest line (in UTF-16
/// units, as Java's `String.length` counts) a function may carry.
const MAX_FUNCTION_LINE_LENGTH: usize = 2_000_000;
/// `CommandFunction.fromLines`: comments, blank lines, `\` continuation and
/// `$` macro lines. Command syntax is checked by the caller.
pub fn parse_function(id: &str, text: &str) -> Result<Function, String> {
    let raw: Vec<&str> = text.lines().collect();
    let mut lines = Vec::new();
    let mut parameters: Vec<String> = Vec::new();
    let mut i = 0;
    while i < raw.len() {
        let number = i + 1;
        let mut line = raw[i].trim().to_owned();
        if line.ends_with('\\') {
            loop {
                i += 1;
                if i == raw.len() {
                    return Err("Line continuation at end of file".into());
                }
                line.pop();
                line.push_str(raw[i].trim());
                if !line.ends_with('\\') {
                    break;
                }
            }
        }
        i += 1;
        if line.is_empty() {
            continue;
        }
        // `checkCommandLineLength`, on the trimmed, continuation-joined
        // line before the comment skip: an over-long line fails the whole
        // function (the caller keeps none of it), not just that line. The
        // byte length bounds the UTF-16 count, so short lines never count.
        if line.len() > MAX_FUNCTION_LINE_LENGTH
            && line.encode_utf16().count() > MAX_FUNCTION_LINE_LENGTH
        {
            return Err(format!(
                "Command line too long on line {number} (>{MAX_FUNCTION_LINE_LENGTH} characters)"
            ));
        }
        if line.starts_with('#') {
            continue;
        }
        if let Some(rest) = line.strip_prefix('/') {
            let name: String = rest
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.' | '+'))
                .collect();
            return Err(if rest.starts_with('/') {
                format!(
                    "Unknown or invalid command '{line}' on line {number} (if you intended to make a comment, use '#' not '//')"
                )
            } else {
                format!(
                    "Unknown or invalid command '{line}' on line {number} (did you mean '{name}'? Do not use a preceding forwards slash.)"
                )
            });
        }
        if let Some(m) = line.strip_prefix('$') {
            let names = macro_parameters(m)?;
            // `StringTemplate.fromString`: a `$` line with no `$(…)` is not a
            // macro, and fails the whole file rather than running unchanged.
            if names.is_empty() {
                return Err(format!(
                    "Can't parse function line {number}: '{m}': No variables in macro"
                ));
            }
            for p in names {
                if !parameters.contains(&p) {
                    parameters.push(p);
                }
            }
            lines.push(FunctionLine::Macro(m.to_owned()));
        } else {
            lines.push(FunctionLine::Command(line));
        }
    }
    Ok(Function {
        id: id.to_owned(),
        lines,
        parameters,
    })
}

/// The data of every enabled pack: functions, function tags, predicates.
#[derive(Default)]
pub struct DataStore {
    pub functions: BTreeMap<String, Function>,
    /// Function tag id -> entries (`ns:f`, `#ns:tag`), with `required` flags.
    pub function_tags: BTreeMap<String, Vec<TagEntryOf>>,
    pub predicates: BTreeMap<String, serde_json::Value>,
    /// `item_modifier` files, for `/item modify`.
    pub item_modifiers: BTreeMap<String, serde_json::Value>,
    /// `slot_source` definitions, evaluated against a command's live accessor.
    pub slot_sources: BTreeMap<String, serde_json::Value>,
    /// Slot-source tags belong to the same loaded snapshot as their definitions.
    pub slot_source_tags: BTreeMap<String, Vec<TagEntryOf>>,
    /// Registry-definition parse errors reject the candidate, retaining the loaded snapshot.
    pub slot_source_errors: Vec<(String, String)>,
    /// The content tables' raw files from the packs after the built-in one:
    /// Server JSON resources (recipes, loot, enchantments, songs, instruments,
    /// predicates, modifiers, advancements, registries, data maps and tags), by
    /// `<kind-dir>/<ns>:<path>`, each id's files in pack order. The tables
    /// merge them over what they read from the resource root.
    pub files: BTreeMap<String, Vec<Vec<u8>>>,
    /// Which of the loaded packs (its place in the list) supplied each version in `files`.
    pub suppliers: BTreeMap<String, Vec<usize>>,
    /// Functions that failed to parse (id, message), for logging.
    pub errors: Vec<(String, String)>,
    /// The loaded packs' `pack.mcmeta` filters, lowest pack first. Each has
    /// already hidden what it matches of the packs below it here; the tables
    /// apply them to the resource root, below every pack.
    pub filters: Vec<PackFilter>,
}
/// The mob variant registries a world's packs add entries to
/// (`RegistryDataLoader.WORLDGEN_REGISTRIES`), which `SpawnRegistries` reads.
pub const MOB_VARIANT_KINDS: [&str; 12] = [
    "pig_variant",
    "cow_variant",
    "chicken_variant",
    "cat_variant",
    "wolf_variant",
    "frog_variant",
    "zombie_nautilus_variant",
    "pig_sound_variant",
    "cow_sound_variant",
    "chicken_sound_variant",
    "cat_sound_variant",
    "wolf_sound_variant",
];
const CONTENT_KINDS: &[&str] = &[
    "advancement",
    "banner_pattern",
    "block_transformer",
    "chat_type",
    "context_float_provider",
    "context_int_provider",
    "damage_type",
    "data_maps",
    "decorated_pot_pattern",
    "dialog",
    "dimension_type",
    "enchantment",
    "enchantment_provider",
    "instrument",
    "item_modifier",
    "jukebox_song",
    "loot_modifiers",
    "loot_table",
    "painting_variant",
    "predicate",
    "recipe",
    "recipe_filter",
    "sulfur_cube_archetype",
    "test_environment",
    "test_instance",
    "timeline",
    "trade_set",
    "trial_spawner",
    "trim_material",
    "trim_pattern",
    "villager_trade",
    "world_clock",
];

/// `<kind-dir>/<ns>:<path>` for a pack file the content tables read (entries in
/// [`CONTENT_KINDS`], [`MOB_VARIANT_KINDS`], and `tags/<sub>/`, where the id
/// keeps the sub path so a nested tag kind stays addressable).
fn content_id(file: &str) -> Option<String> {
    let rest = file.strip_prefix("data/")?;
    let (ns, rest) = rest.split_once('/')?;
    let (kind, rest) = rest.split_once('/')?;
    if kind == "worldgen" {
        let path = rest
            .strip_prefix("block_state_provider/")?
            .strip_suffix(".json")?;
        return Some(format!("worldgen/block_state_provider/{ns}:{path}"));
    }
    // A tag id is `{ns}:{path-under-tags}` (`tags/worldgen/biome/
    // test:sub/mytag`), the whole path after the namespace, so nested
    // registries keep their directory (`TagLoader`'s id shape).
    if kind == "tags" {
        return Some(format!("tags/{ns}:{}", rest.strip_suffix(".json")?));
    }
    let path = rest.strip_suffix(".json")?;
    (CONTENT_KINDS.contains(&kind) || MOB_VARIANT_KINDS.contains(&kind))
        .then(|| format!("{kind}/{ns}:{path}"))
}
/// Whether `filter` hides the file a [`DataStore::files`] key names:
/// `<kind>/<ns>:<path>` is `data/<ns>/<kind>/<path>.json`, tags included
/// (`tags/<ns>:<registry>/<path>`).
pub fn hides_content(filter: &PackFilter, key: &str) -> bool {
    if let Some(id) = key.strip_prefix("worldgen/block_state_provider/") {
        return filter.hides_resource("worldgen/block_state_provider", id, ".json");
    }
    key.split_once('/')
        .is_some_and(|(kind, id)| filter.hides_resource(kind, id, ".json"))
}
/// `ns:path` for a file `data/<ns>/<kind>/<path>.<ext>`.
fn resource_id(file: &str, kind: &str, ext: &str) -> Option<String> {
    let rest = file.strip_prefix("data/")?;
    let (ns, rest) = rest.split_once('/')?;
    let path = rest
        .strip_prefix(kind)?
        .strip_prefix('/')?
        .strip_suffix(ext)?;
    Some(format!("{ns}:{path}"))
}
/// The entry files of mods' datapack registries in `packs`, lowest pack first: each file
/// `data/<entry namespace>/<registry namespace>/<registry path>/<entry>.json` of a registry
/// in `registries` (`(namespace, path)` of its key), by that path, each path's versions in
/// pack order, each with its pack's id. Only the highest accepted version is read into
/// the returned map. `fallback` permits trying lower versions after a condition refusal;
/// registered conditions disable fallback so losing callbacks never run. The folders
/// are the mods' own, so the fixed kinds `DataStore` lists never cover them.
pub fn registry_files(
    packs: &[&DataPack],
    registries: &[(&str, &str)],
    fallback: bool,
    mut accepts: impl FnMut(&str, &str, &[u8]) -> bool,
) -> Result<BTreeMap<String, Vec<(String, Vec<u8>)>>, Box<mod_api::DatapackLoadError>> {
    let mut kinds: Vec<&str> = registries.iter().map(|(namespace, _)| *namespace).collect();
    kinds.sort_unstable();
    kinds.dedup();
    let mut sources: BTreeMap<String, Vec<&DataPack>> = BTreeMap::new();
    for pack in packs {
        for file in pack.list_kinds(&kinds) {
            let in_registry = file
                .strip_prefix("data/")
                .and_then(|rest| rest.split_once('/'))
                .is_some_and(|(_, rest)| {
                    file.ends_with(".json")
                        && registries.iter().any(|(namespace, path)| {
                            rest.strip_prefix(namespace)
                                .and_then(|rest| rest.strip_prefix('/'))
                                .and_then(|rest| rest.strip_prefix(path))
                                .is_some_and(|rest| rest.starts_with('/'))
                        })
                });
            if in_registry {
                sources.entry(file).or_default().push(pack);
            }
        }
    }
    let mut files = BTreeMap::new();
    let mut total = 0;
    for (file, packs) in sources {
        for pack in packs.into_iter().rev() {
            // Read at most the custom-registry limit plus a refusal byte, including
            // decompressed output. No losing payload remains resident.
            let bytes = pack
                .source
                .read_head(&file, mod_api::MAX_DATAPACK_ENTRY_BYTES as u64 + 1)
                .unwrap_or_default();
            let oversized = bytes.len() > mod_api::MAX_DATAPACK_ENTRY_BYTES;
            if oversized || accepts(&file, &pack.id, &bytes) {
                total += bytes.len();
                if !oversized && total > mod_api::MAX_SNAPSHOT_BYTES {
                    let (namespace, path) = registries
                        .iter()
                        .find(|(namespace, path)| {
                            file.splitn(3, '/').nth(2).is_some_and(|rest| {
                                rest.starts_with(&format!("{namespace}/{path}/"))
                            })
                        })
                        .expect("listed custom registry file");
                    let rest = file.strip_prefix("data/").unwrap();
                    let (entry_namespace, rest) = rest.split_once('/').unwrap();
                    let entry = rest
                        .strip_prefix(&format!("{namespace}/{path}/"))
                        .unwrap()
                        .strip_suffix(".json")
                        .unwrap();
                    return Err(Box::new(mod_api::DatapackLoadError {
                        registry: format!("{namespace}:{path}"),
                        entry: format!("{entry_namespace}:{entry}"),
                        file,
                        pack: pack.id.clone(),
                        reason: mod_api::DatapackLoadReason::CandidateTooLarge,
                    }));
                }
                files.insert(file.clone(), vec![(pack.id.clone(), bytes)]);
                break;
            }
            if !fallback {
                break;
            }
        }
    }
    Ok(files)
}

impl DataStore {
    pub fn load(packs: &[&DataPack]) -> Self {
        Self::load_impl(packs, None)
    }
    /// Command resources and function tags share the owning server load's
    /// conditions; raw JSON stacks remain intact for world-table readers.
    pub fn load_with_conditions(
        packs: &[&DataPack],
        conditions: &horizon_world::conditions::LoadConditions,
    ) -> Self {
        Self::load_impl(packs, Some(conditions))
    }
    fn load_impl(
        packs: &[&DataPack],
        conditions: Option<&horizon_world::conditions::LoadConditions>,
    ) -> Self {
        let mut s = Self::default();
        // Ids with an entry in `s.errors`, so an override scans the errors only
        // when a lower pack's copy of that function failed.
        let mut failed_functions = std::collections::BTreeSet::<String>::new();
        for (place, pack) in packs.iter().enumerate() {
            // `MultiPackResourceManager`: a pack's filter hides the matching
            // files of every pack pushed before it.
            if let Some(filter) = pack.filter() {
                s.hide_lower(&filter);
                s.filters.push(filter);
            }
            // `tags` walks the whole tags tree, so a `tags/function` file is
            // listed by both kinds: handle every file once.
            let mut seen = std::collections::BTreeSet::new();
            let builtin = pack.id == "vanilla";
            // `list_kinds` walks them in name order.
            let mut load_kinds: Vec<&str> = CONTENT_KINDS
                .iter()
                .copied()
                .chain(MOB_VARIANT_KINDS)
                .chain([
                    "function",
                    "slot_source",
                    "tags",
                    "worldgen/block_state_provider",
                ])
                .collect();
            load_kinds.sort_unstable();
            for f in pack.list_kinds(&load_kinds) {
                if !seen.insert(f.clone()) {
                    continue;
                }
                // Preserve JSON stacks independently of the command views
                // below. World-table readers evaluate the winning resource's
                // conditions using their captured server inventory.
                // The tables read the built-in pack from the resource root,
                // under every pack. A pack selected below it still loses to
                // it, so its file for a path the built-in pack has is
                // followed by the built-in one (`MultiPackResourceManager`
                // opens the selected packs lowest first).
                if let Some(id) = content_id(&f)
                    && (!builtin || s.files.contains_key(&id))
                    && let Some(bytes) = pack.read(&f)
                {
                    s.suppliers.entry(id.clone()).or_default().push(place);
                    s.files.entry(id).or_default().push(bytes);
                }
                if let Some(id) = resource_id(&f, "function", ".mcfunction") {
                    // `ServerFunctionLibrary.reload` compiles only the top
                    // pack's file (`listMatchingResources`): when it cannot be
                    // read or fails `CommandFunction.fromLines`, the function
                    // is gone, and a lower pack's copy or error never counts.
                    s.functions.remove(&id);
                    if failed_functions.remove(&id) {
                        s.errors.retain(|(old, _)| old != &id);
                    }
                    match pack
                        .source
                        .read(&f)
                        .map_err(|error| error.to_string())
                        .and_then(|bytes| parse_function(&id, &String::from_utf8_lossy(&bytes)))
                    {
                        Ok(func) => {
                            s.functions.insert(id, func);
                        }
                        Err(e) => {
                            failed_functions.insert(id.clone());
                            s.errors.push((id, e));
                        }
                    }
                } else if let Some(id) = resource_id(&f, "tags/function", ".json")
                    && let Some(bytes) = pack.read(&f)
                    && let Ok(v) = serde_json::from_slice::<serde_json::Value>(&bytes)
                {
                    merge_tag(s.function_tags.entry(id).or_default(), &v);
                } else if let Some(id) = resource_id(&f, "predicate", ".json")
                    && let Some(bytes) = pack.read(&f)
                    && let Ok(v) = serde_json::from_slice(&bytes)
                {
                    s.predicates.insert(id, v);
                } else if let Some(id) = resource_id(&f, "item_modifier", ".json")
                    && let Some(bytes) = pack.read(&f)
                    && let Ok(v) = serde_json::from_slice(&bytes)
                {
                    s.item_modifiers.insert(id, v);
                } else if let Some(id) = resource_id(&f, "tags/slot_source", ".json")
                    && let Some(bytes) = pack.read(&f)
                    && let Ok(v) = serde_json::from_slice::<serde_json::Value>(&bytes)
                {
                    merge_tag(s.slot_source_tags.entry(id).or_default(), &v);
                } else if let Some(id) = resource_id(&f, "slot_source", ".json") {
                    // ResourceManagerRegistryLoadTask.load decodes only the
                    // winning resource, not shadowed definitions or errors:
                    // one it cannot read fails the load (PendingRegistration.loadFromResource).
                    s.slot_sources.remove(&id);
                    s.slot_source_errors.retain(|(old, _)| old != &id);
                    match pack
                        .source
                        .read(&f)
                        .map_err(|error| error.to_string())
                        .and_then(|bytes| {
                            serde_json::from_slice(&bytes).map_err(|error| error.to_string())
                        }) {
                        Ok(value) => {
                            s.slot_sources.insert(id, value);
                        }
                        Err(error) => s.slot_source_errors.push((id, error)),
                    }
                }
            }
        }
        if let Some(conditions) = conditions {
            s.predicates
                .retain(|id, value| conditions.allows_id(value, "predicate", id));
            s.item_modifiers
                .retain(|id, value| conditions.allows_id(value, "item_modifier", id));
        }
        s
    }
    /// Drops what the packs loaded so far hold of the files `filter` hides
    /// (`FallbackResourceManager`'s `PackEntry.filterAll`): a filtering
    /// pack and the packs above it start those ids afresh.
    fn hide_lower(&mut self, filter: &PackFilter) {
        self.files.retain(|key, _| !hides_content(filter, key));
        self.suppliers.retain(|key, _| !hides_content(filter, key));
        self.functions
            .retain(|id, _| !filter.hides_resource("function", id, ".mcfunction"));
        self.errors
            .retain(|(id, _)| !filter.hides_resource("function", id, ".mcfunction"));
        self.function_tags
            .retain(|id, _| !filter.hides_resource("tags/function", id, ".json"));
        self.predicates
            .retain(|id, _| !filter.hides_resource("predicate", id, ".json"));
        self.item_modifiers
            .retain(|id, _| !filter.hides_resource("item_modifier", id, ".json"));
        self.slot_sources
            .retain(|id, _| !filter.hides_resource("slot_source", id, ".json"));
        self.slot_source_errors
            .retain(|(id, _)| !filter.hides_resource("slot_source", id, ".json"));
        self.slot_source_tags
            .retain(|id, _| !filter.hides_resource("tags/slot_source", id, ".json"));
    }
    /// `ServerFunctionLibrary.getTag`: only valid function tags expand
    /// (nested tags included, each function once, each tag resolved once).
    pub fn tag_functions(&self, id: &str) -> Vec<String> {
        let invalid = self.invalid_function_tags(id);
        self.expand(id, &invalid)
            .into_iter()
            .map(str::to_owned)
            .collect()
    }
    /// Whether `TagLoader.tryBuildTag` refused this function tag: a required
    /// member (or a required child tag, transitively) is missing or invalid.
    /// `FunctionArgument`'s runtime lookup reports such a tag, and an unknown
    /// one, as `arguments.function.tag.unknown`.
    pub fn function_tag_invalid(&self, id: &str) -> bool {
        self.invalid_function_tags(id).contains(id)
    }
    /// `TagLoader.tryBuildTag`: missing required members invalidate their tag and
    /// required parents. Optional invalid children contribute nothing.
    /// Resolve against the current accepted function map, without caching a
    /// candidate store or changing the existing expansion's cycle handling.
    fn invalid_function_tags<'a>(&'a self, id: &'a str) -> std::collections::HashSet<&'a str> {
        let mut invalid = std::collections::HashSet::new();
        let mut parents: std::collections::HashMap<&str, Vec<&str>> =
            std::collections::HashMap::new();
        let mut seen = std::collections::HashSet::new();
        let mut pending = vec![id];
        while let Some(tag) = pending.pop() {
            if !seen.insert(tag) {
                continue;
            }
            let Some(entries) = self.function_tags.get(tag) else {
                invalid.insert(tag);
                continue;
            };
            for (entry, required, remove) in entries {
                if *remove {
                    continue;
                }
                if let Some(child) = entry.strip_prefix('#') {
                    pending.push(child);
                    if *required {
                        parents.entry(child).or_default().push(tag);
                    }
                } else if *required && !self.functions.contains_key(entry) {
                    invalid.insert(tag);
                }
            }
        }
        pending.extend(invalid.iter().copied());
        while let Some(child) = pending.pop() {
            for &parent in parents.get(child).into_iter().flatten() {
                if invalid.insert(parent) {
                    pending.push(parent);
                }
            }
        }
        invalid
    }
    /// Expands a tag keeping first-seen order, as if every reference were expanded afresh
    /// with the tags being expanded at that moment (the stack of open tags) disabled: a tag
    /// that is open again contributes nothing, which ends reference cycles.
    ///
    /// The walk uses an explicit stack, so a long chain cannot overflow the call stack, and a
    /// finished tag is remembered so that a shared tag is not walked again, with two limits:
    /// - Only a tag that is on no cycle is remembered: its walk reaches no tag that can be
    ///   open when it is asked for again (such a tag would reach it back), so its list is the
    ///   same whenever it is built. A tag on a cycle (its list can be cut short by the tags
    ///   open above it) is handed to the entry that asked for it and walked again by the
    ///   next one.
    /// - A remembered list is freed once its last reference has been applied (references are
    ///   counted in a first pass), and what stays is charged by the storage it holds, capped
    ///   at `cache_cap` list slots: a list that would pass the cap is not remembered, and
    ///   its tag is walked again, so the result is the same, only slower.
    ///
    /// A walk of more than [`MAX_EXPAND_STEPS`] entries (only a crafted pack with cycles
    /// gets there) is refused with a warning: the tag resolves to no functions.
    fn expand<'a>(
        &'a self,
        root: &'a str,
        invalid: &std::collections::HashSet<&'a str>,
    ) -> Vec<&'a str> {
        self.expand_with(root, invalid, MAX_RETAINED_TAG_MEMBERS)
    }
    fn expand_with<'a>(
        &'a self,
        root: &'a str,
        invalid: &std::collections::HashSet<&'a str>,
        cache_cap: usize,
    ) -> Vec<&'a str> {
        use std::collections::{HashMap, HashSet};
        struct Frame<'a> {
            id: &'a str,
            entries: &'a [TagEntryOf],
            next: usize,
            out: Vec<&'a str>,
            seen: HashSet<&'a str>,
        }
        struct Finished<'a> {
            id: &'a str,
            list: Vec<&'a str>,
        }
        // How many entries still have to read each tag's finished members, and which tags
        // are on a cycle (Tarjan's strongly connected components, without recursion).
        let mut refs: HashMap<&'a str, usize> = HashMap::new();
        let mut cyclic: HashSet<&'a str> = HashSet::new();
        if !invalid.contains(root)
            && let Some(entries) = self.function_tags.get(root)
        {
            let mut index: HashMap<&'a str, usize> = HashMap::from([(root, 0)]);
            let mut low: HashMap<&'a str, usize> = HashMap::from([(root, 0)]);
            let mut members: Vec<&'a str> = vec![root];
            let mut on_members: HashSet<&'a str> = HashSet::from([root]);
            let mut calls: Vec<(&'a str, &'a [TagEntryOf], usize)> = vec![(root, entries, 0)];
            while let Some(top) = calls.last_mut() {
                let (tag, entries, at) = (top.0, top.1, top.2);
                top.2 += 1;
                let Some((e, _, _)) = entries.get(at) else {
                    calls.pop();
                    if low[tag] == index[tag] {
                        let mut component = Vec::new();
                        while let Some(n) = members.pop() {
                            on_members.remove(n);
                            component.push(n);
                            if n == tag {
                                break;
                            }
                        }
                        if component.len() > 1 {
                            cyclic.extend(component);
                        }
                    }
                    if let Some(&(parent, _, _)) = calls.last() {
                        let lowest = low[parent].min(low[tag]);
                        low.insert(parent, lowest);
                    }
                    continue;
                };
                let Some(inner) = e.strip_prefix('#').filter(|inner| !invalid.contains(inner))
                else {
                    continue;
                };
                let Some(inner_entries) = self.function_tags.get(inner) else {
                    continue;
                };
                *refs.entry(inner).or_default() += 1;
                if inner == tag {
                    cyclic.insert(tag);
                } else if let Some(&seen_at) = index.get(inner) {
                    if on_members.contains(inner) {
                        let lowest = low[tag].min(seen_at);
                        low.insert(tag, lowest);
                    }
                } else {
                    let n = index.len();
                    index.insert(inner, n);
                    low.insert(inner, n);
                    members.push(inner);
                    on_members.insert(inner);
                    calls.push((inner, inner_entries, 0));
                }
            }
        }
        let mut done: HashMap<&'a str, Vec<&'a str>> = HashMap::new();
        let mut retained = 0usize;
        // Open tags and where they are on the stack.
        let mut open: HashMap<&'a str, usize> = HashMap::new();
        let mut stack: Vec<Frame<'a>> = Vec::new();
        let start =
            |id: &'a str, stack: &mut Vec<Frame<'a>>, open: &mut HashMap<&'a str, usize>| {
                if let Some(entries) = self.function_tags.get(id) {
                    open.insert(id, stack.len());
                    stack.push(Frame {
                        id,
                        entries,
                        next: 0,
                        out: Vec::new(),
                        seen: HashSet::new(),
                    });
                }
            };
        if !invalid.contains(root) {
            start(root, &mut stack, &mut open);
        }
        let mut finished: Option<Finished<'a>> = None;
        let mut steps = 0usize;
        let mut result = Vec::new();
        while let Some(frame) = stack.last_mut() {
            let Some((e, _required, remove)) = frame.entries.get(frame.next) else {
                let frame = stack.pop().expect("frame was just borrowed");
                open.remove(frame.id);
                if stack.is_empty() {
                    result = frame.out;
                } else {
                    finished = Some(Finished {
                        id: frame.id,
                        list: frame.out,
                    });
                }
                continue;
            };
            steps += 1;
            if steps > MAX_EXPAND_STEPS {
                log::warn!(
                    "Horizon: function tag {root} takes more than {MAX_EXPAND_STEPS} steps to \
                     expand; it resolves to no functions"
                );
                return Vec::new();
            }
            let inner = e.strip_prefix('#').filter(|inner| !invalid.contains(inner));
            let mut taken: Option<Finished<'a>> = None;
            if let Some(inner) = inner {
                if finished.as_ref().is_some_and(|f| f.id == inner) {
                    taken = finished.take();
                } else if open.contains_key(inner) {
                    // Open again: contributes nothing.
                } else if !done.contains_key(inner) && self.function_tags.contains_key(inner) {
                    // Expand the child first; this entry is revisited afterwards.
                    start(inner, &mut stack, &mut open);
                    continue;
                }
            }
            let members: &[&'a str] = match (&taken, inner) {
                (Some(f), _) => &f.list,
                (None, Some(inner)) => done.get(inner).map_or(&[], Vec::as_slice),
                (None, None) => &[],
            };
            // A removal (a `remove` list's entry, after the file's values)
            // takes an id or a tag's members out of the set built so far; it
            // is optional: an unknown id removes nothing and never
            // invalidates the tag.
            if *remove {
                if e.starts_with('#') {
                    let gone: HashSet<&str> = members.iter().copied().collect();
                    frame.out.retain(|f| !gone.contains(f));
                    frame.seen.retain(|f| !gone.contains(f));
                } else if frame.seen.remove(e.as_str()) {
                    frame.out.retain(|f| *f != e.as_str());
                }
            } else if e.starts_with('#') {
                for &member in members {
                    if frame.seen.insert(member) {
                        frame.out.push(member);
                    }
                }
            } else if let Some((key, _)) = self.functions.get_key_value(e)
                && frame.seen.insert(key)
            {
                frame.out.push(key);
            }
            frame.next += 1;
            // The last entry that reads a tag's members frees them; until then they are kept
            // when they fit the cache.
            let Some(inner) = inner else { continue };
            let left = refs.get_mut(inner).map(|n| {
                *n = n.saturating_sub(1);
                *n
            });
            match taken {
                Some(Finished { mut list, .. })
                    if !cyclic.contains(inner) && left.is_some_and(|n| n > 0) =>
                {
                    // `retain` leaves the allocation; the cache is charged what it holds.
                    list.shrink_to_fit();
                    if retained + list.capacity() <= cache_cap {
                        retained += list.capacity();
                        done.insert(inner, list);
                    }
                }
                Some(_) => {}
                None => {
                    if left == Some(0)
                        && let Some(list) = done.remove(inner)
                    {
                        retained -= list.capacity();
                    }
                }
            }
        }
        result
    }
}
/// Most list slots the expansion of one function tag keeps for tags still to be read (4 Mi,
/// 64 MiB): real tags keep a few; only a crafted pack gets near it. Past it a list is not kept
/// and its tag is walked again.
const MAX_RETAINED_TAG_MEMBERS: usize = 1 << 22;
/// Most tag entries one expansion walks (8 Mi). Real packs walk thousands; only cycles that
/// make shared tags depend on the open tags need more than a few times the entries.
const MAX_EXPAND_STEPS: usize = 1 << 23;
fn normalize(id: &str) -> String {
    if id.contains(':') {
        id.to_owned()
    } else {
        format!("minecraft:{id}")
    }
}
/// An entry of a tag file's `values` or `remove`: its id, whether it is
/// required, and whether it removes (`TagLoader.EntryWithSource.remove`).
type TagEntryOf = (String, bool, bool);

fn merge_tag(slot: &mut Vec<TagEntryOf>, tag: &serde_json::Value) {
    if tag["replace"].as_bool() == Some(true) {
        slot.clear();
    }
    for (key, remove) in [("values", false), ("remove", true)] {
        let Some(entries) = tag[key].as_array() else {
            continue;
        };
        slot.extend(entries.iter().filter_map(|e| {
            match e {
                serde_json::Value::String(s) => Some((hash_normalize(s), true, remove)),
                serde_json::Value::Object(o) => Some((
                    hash_normalize(o.get("id")?.as_str()?),
                    o.get("required")
                        .and_then(serde_json::Value::as_bool)
                        .unwrap_or(true),
                    remove || o.get("remove").and_then(serde_json::Value::as_bool) == Some(true),
                )),
                _ => None,
            }
        }));
    }
}
fn hash_normalize(s: &str) -> String {
    match s.strip_prefix('#') {
        Some(rest) => format!("#{}", normalize(rest)),
        None => normalize(s),
    }
}

/// Whether every flag `pack` asks for (`Pack.getRequestedFeatures`) is among
/// the world's `enabled_features`.
fn features_enabled(pack: &DataPack, enabled_features: &[String]) -> bool {
    pack.features().iter().all(|f| {
        enabled_features.contains(f) || (enabled_features.is_empty() && f == "minecraft:vanilla")
    })
}

/// `MinecraftServer.configurePackRepository`: the ids of `packs` (a world's,
/// from `discover`) that are enabled, lowest priority first: those the
/// world's `saved` selection (level.dat's `DataPacks`, or an older Horizon's
/// `datapacks.json`) lists as enabled, in its order ("Missing data pack" for
/// the rest), then every world pack it lists neither way, in name order
/// ("Found new data pack {}, loading it automatically"). The built-in
/// `vanilla` pack is not among `packs`: a `vanilla` the saved selection lists
/// keeps its place in the rebuild ([`enabled_ids_with_below`]), and whether
/// it is on at all is [`vanilla_selected`]'s call for the caller.
///
/// `enabled_features` are the world's feature flags
/// (`WorldDataConfiguration.enabledFeatures`): a selected pack asking for
/// missing features comes off (`MinecraftServer.configurePackRepository`),
/// and a feature pack is forced on if it supplies a world flag no selected
/// pack supplies (`MinecraftServer.enableForcedFeaturePacks`).
pub fn enabled_ids(
    saved: Option<&Selection>,
    packs: &[DataPack],
    enabled_features: &[String],
) -> Vec<String> {
    enabled_ids_with_below(saved, packs, enabled_features).0
}

/// [`enabled_ids`] with how many of the enabled packs sit below the built-in
/// pack, from the one rebuild that places both: a required pack inserted at
/// the bottom goes under `vanilla` too, never ejecting the packs the saved
/// selection already had below it.
pub fn enabled_ids_with_below(
    saved: Option<&Selection>,
    packs: &[DataPack],
    enabled_features: &[String],
) -> (Vec<String>, usize) {
    let (listed, disabled) = saved.map_or((&[][..], &[][..]), |(on, off)| (&on[..], &off[..]));
    select_packs(packs, listed, disabled, Some(enabled_features))
}

/// A new dedicated world's pack order, exclusions and requested feature flags.
pub struct InitialPackSelection {
    pub enabled: Vec<String>,
    pub disabled: Vec<String>,
    pub features: Vec<String>,
}

/// `MinecraftServer.configurePackRepository` in init mode: new worlds admit
/// the flags their selected packs ask for. An explicit world selection takes
/// precedence over the server's defaults.
pub fn initial_pack_selection(
    saved: Option<&Selection>,
    packs: &[DataPack],
    enabled: &[String],
    disabled: &[String],
) -> InitialPackSelection {
    let (requested, excluded) = saved.as_ref().map_or((enabled, disabled), |(on, off)| {
        (on.as_slice(), off.as_slice())
    });
    let (mut enabled, below) = select_packs(packs, requested, excluded, None);
    let vanilla = |id: &String| id == "vanilla";
    let mut features = Vec::new();
    if requested.iter().any(vanilla) || !excluded.iter().any(vanilla) || enabled.is_empty() {
        enabled.insert(below, "vanilla".to_owned());
        features.push("minecraft:vanilla".to_owned());
    }
    features.extend(
        enabled
            .iter()
            .filter_map(|id| packs.iter().find(|p| &p.id == id))
            .flat_map(DataPack::features),
    );
    features.sort();
    features.dedup();
    // `MinecraftServer.getSelectedPacks`: every available pack left out, in
    // the repository's id order. An excluded id no pack has (the empty entry
    // of a blank `initial-disabled-packs`) is not saved.
    let mut disabled: Vec<String> = std::iter::once("vanilla")
        .chain(packs.iter().map(|p| p.id.as_str()))
        .filter(|id| !enabled.iter().any(|e| e == id))
        .map(str::to_owned)
        .collect();
    disabled.sort();
    disabled.dedup();
    InitialPackSelection {
        enabled,
        disabled,
        features,
    }
}

fn select_packs(
    packs: &[DataPack],
    selected: &[String],
    disabled: &[String],
    enabled_features: Option<&[String]>,
) -> (Vec<String>, usize) {
    let admits = |p: &DataPack| enabled_features.is_none_or(|flags| features_enabled(p, flags));
    let mut enabled: Vec<String> = Vec::new();
    for id in selected {
        // The built-in pack has no entry in `packs`: it stays in the list at
        // the place the saved selection gave it, and `selected_split` takes
        // it out again, reporting how many enabled packs sit below it.
        if id == "vanilla" {
            if !enabled.contains(id) {
                enabled.push(id.clone());
            }
            continue;
        }
        let Some(pack) = packs.iter().find(|p| &p.id == id) else {
            continue;
        };
        if admits(pack) && !enabled.contains(id) {
            enabled.push(id.clone());
        }
    }
    for p in packs {
        // A pack nobody mentions comes on (`PackRepository.reload` selects
        // every new pack), but a feature pack stays off until the world
        // enabled its flag (`PackSource.FEATURE` starts unselected).
        if !enabled.contains(&p.id)
            && !disabled.contains(&p.id)
            && p.id.starts_with("file/")
            && admits(p)
        {
            enabled.push(p.id.clone());
        }
    }
    if let Some(flags) = enabled_features
        && flags.iter().any(|flag| flag != "minecraft:vanilla")
    {
        let mut missing: Vec<_> = flags
            .iter()
            .filter(|flag| *flag != "minecraft:vanilla")
            .collect();
        for pack in enabled
            .iter()
            .filter_map(|id| packs.iter().find(|p| &p.id == id))
        {
            for flag in pack.features() {
                missing.retain(|id| *id != &flag);
            }
        }
        for pack in packs.iter().filter(|p| p.is_feature()) {
            if missing.is_empty() {
                break;
            }
            let requested = pack.features();
            if requested.iter().any(|flag| missing.contains(&flag))
                && requested.iter().all(|flag| flags.contains(flag))
            {
                enabled.push(pack.id.clone());
                missing.retain(|flag| !requested.contains(flag));
            }
        }
    }
    selected_split(packs.iter(), &enabled)
}

/// `MinecraftServer.configurePackRepository`'s safe mode (a dedicated server's `--safeMode`):
/// this load selects `vanilla` alone, then the feature packs the world's saved flags force
/// (`enableForcedFeaturePacks`) and the packs a source requires. Writes the `datapacks.json`
/// that makes `enabled_ids` give exactly that (every pack of `packs` disabled, the world's
/// own selection ignored). First save and sync the original, so a failed load can undo
/// the change with only a rename, even when the disk has filled up.
pub fn select_safe_mode(world: &Path, packs: &[DataPack]) -> std::io::Result<Option<PathBuf>> {
    select_safe_mode_with_mods(world, packs, None)
}

/// Singleplayer keeps the player's optional native packs in their saved order
/// around vanilla. Only file packs come back automatically on the next open.
pub fn select_safe_mode_with_mods(
    world: &Path,
    packs: &[DataPack],
    saved: Option<&Selection>,
) -> std::io::Result<Option<PathBuf>> {
    let enabled: Vec<_> = saved
        .into_iter()
        .flat_map(|(on, _)| on)
        .filter(|id| id.as_str() == "vanilla" || id.starts_with("mod/"))
        .collect();
    let file = world.join("datapacks.json");
    let before = match std::fs::read(&file) {
        Ok(bytes) => Some(save_original_selection(world, &bytes)?),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return Err(e),
    };
    let disabled: Vec<&str> = packs.iter().map(|p| p.id.as_str()).collect();
    std::fs::create_dir_all(world)?;
    replace_file(
        &file,
        serde_json::json!({"enabled": enabled, "disabled": disabled})
            .to_string()
            .as_bytes(),
    )
    .inspect_err(|_| {
        if let Some(saved) = &before {
            let _ = std::fs::remove_file(saved);
        }
    })?;
    Ok(before)
}

fn save_original_selection(world: &Path, bytes: &[u8]) -> std::io::Result<PathBuf> {
    use std::io::{ErrorKind, Write};
    // A later safe-mode start reuses datapacks.json.tmp. Never let it overwrite
    // the only remaining copy of a selection we couldn't put back.
    for n in 1..=128 {
        let saved = world.join(format!("datapacks.json.restore-{n}"));
        let mut out = match std::fs::File::create_new(&saved) {
            Ok(out) => out,
            Err(e) if e.kind() == ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        };
        let written = out.write_all(bytes).and_then(|()| out.sync_all());
        drop(out);
        written.inspect_err(|_| {
            let _ = std::fs::remove_file(&saved);
        })?;
        horizon_world::fs_sync::sync_dir(world)?;
        return Ok(saved);
    }
    Err(ErrorKind::AlreadyExists.into())
}

/// Restore the selection after a failed safe-mode load, still under the world lock.
pub fn restore_safe_mode_selection(world: &Path, before: Option<&Path>) -> std::io::Result<()> {
    let file = world.join("datapacks.json");
    match before {
        None => std::fs::remove_file(file),
        Some(saved) => std::fs::rename(saved, file).map_err(|e| {
            std::io::Error::new(
                e.kind(),
                format!("{e}. Original selection saved at {}", saved.display()),
            )
        }),
    }
}

/// Write `file` through a sibling and rename it over, so a failed write leaves the old
/// file whole.
fn replace_file(file: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let tmp = file.with_extension("json.tmp");
    std::fs::write(&tmp, bytes)
        .and_then(|()| std::fs::rename(&tmp, file))
        .inspect_err(|_| {
            let _ = std::fs::remove_file(&tmp);
        })
}

/// `Main.main`'s `access.saveDataTag` after a safe-mode load: the selection that loaded
/// (`enabled`, as `enabled_ids` gave it) with no pack disabled, because safe mode's
/// `getSelectedPacks` runs with `disableInactive = false`. The next normal start therefore finds
/// the world's own packs as new ones and loads them again (`configurePackRepository`'s
/// "Found new data pack"), while a feature pack only the old selection had stays off.
pub fn save_safe_mode_selection(world: &Path, enabled: &[String]) -> std::io::Result<()> {
    let empty: [&str; 0] = [];
    replace_file(
        &world.join("datapacks.json"),
        serde_json::json!({"enabled": enabled, "disabled": empty})
            .to_string()
            .as_bytes(),
    )
}

/// Rebuild a data-pack selection, preserving its order and inserting required packs.
pub fn selected_ids<'a>(
    packs: impl Iterator<Item = &'a DataPack>,
    selected: &[String],
) -> Vec<String> {
    selected_split(packs, selected).0
}

/// [`selected_ids`] for a selection that may name the built-in pack: the
/// rebuild runs with `vanilla` among the available packs
/// (`ServerPacksSource.VANILLA_SELECTION_CONFIG`: not required, at the
/// bottom, free to move), so a required pack at the bottom lands under it
/// and the packs the selection already had below it stay there. Returns the
/// enabled ids without `vanilla` and how many of them sit below it (0 when
/// the selection does not select it).
pub fn selected_split<'a>(
    packs: impl Iterator<Item = &'a DataPack>,
    selected: &[String],
) -> (Vec<String>, usize) {
    // Existing selections keep their order; mandatory additions use the same
    // insertion rules as the pack screen.
    let mut available: Vec<crate::packs::Selectable> = packs
        .map(|pack| {
            pack.selection.as_ref().map_or_else(
                || crate::packs::Selectable::optional(&pack.id, true),
                crate::pack_screen::PackInfo::selectable,
            )
        })
        .collect();
    available.push(crate::packs::Selectable {
        id: "vanilla".into(),
        required: false,
        position: crate::packs::Position::Bottom,
        fixed: false,
        compatible: true,
    });
    let rebuilt: Vec<String> = crate::packs::SelectionModel::new(available, selected)
        .selected
        .into_iter()
        .rev()
        .map(|pack| pack.id)
        .collect();
    match rebuilt.iter().position(|id| id == "vanilla") {
        Some(at) => {
            let below = at;
            (
                rebuilt.into_iter().filter(|id| id != "vanilla").collect(),
                below,
            )
        }
        None => (rebuilt, 0),
    }
}

/// The files of `packs` under `kinds`, lowest priority first, with each pack's
/// `filter` section hiding matching files from every pack below it (and never
/// its own), matching [`DataStore::load`].
pub fn layered_pack_files<'a>(
    packs: &[&'a DataPack],
    kinds: &[&str],
) -> (Vec<(&'a DataPack, String)>, Vec<PackFilter>) {
    let mut files: Vec<(&'a DataPack, String)> = Vec::new();
    let mut filters: Vec<PackFilter> = Vec::new();
    for &pack in packs {
        if let Some(filter) = pack.filter() {
            files.retain(|(_, file)| !filter.hides_file(file));
            filters.push(filter);
        }
        for file in pack.list_kinds(kinds) {
            files.push((pack, file));
        }
    }
    (files, filters)
}

/// The level stems of `packs` (`data/<namespace>/dimension/<path>.json`, lowest priority first,
/// as `enabled_ids` orders them): the id `namespace:path` and the parsed JSON, a later pack's
/// file for an id replacing an earlier one's. This is `context.datapackDimensions()` of
/// `WorldOpenFlows.loadWorldStem`.
pub fn dimension_stems(packs: &[&DataPack]) -> BTreeMap<String, serde_json::Value> {
    let mut out = BTreeMap::new();
    let (files, _) = layered_pack_files(packs, &["dimension"]);
    for (pack, file) in files {
        let Some(rest) = file.strip_prefix("data/") else {
            continue;
        };
        let Some((namespace, rest)) = rest.split_once('/') else {
            continue;
        };
        let Some(path) = rest
            .strip_prefix("dimension/")
            .and_then(|p| p.strip_suffix(".json"))
        else {
            continue;
        };
        // An id that is no safe folder name (`..`, an empty segment) would open a level
        // outside the world's `dimensions` folder.
        let id = format!("{namespace}:{path}");
        if !horizon_core::level_id::valid_level_id(&id) {
            continue;
        }
        if let Some(json) = pack
            .read(&file)
            .and_then(|b| serde_json::from_slice(&b).ok())
        {
            out.insert(id, json);
        }
    }
    out
}

// ---- worldgen ----------------------------------------------------------------

/// The worldgen entries of `packs` (lowest priority first, the built-in pack
/// left out: the prepared bundles are it) for the chunk generator, and what
/// it leaves out, for the log. `biomes` says which biomes the game has: a
/// pack's new biome is left out (the game has no colours, sounds or id for it).
pub fn worldgen_overrides(
    packs: &[&DataPack],
    biomes: impl Fn(&str) -> bool,
) -> (WorldgenOverrides, Vec<String>) {
    worldgen_overrides_over(overrides::mod_dimensions(), packs, biomes)
}

/// [`worldgen_overrides`] over the levels `mods` registered, which sit below
/// every pack.
pub fn worldgen_overrides_over(
    mods: &[overrides::ModDimension],
    packs: &[&DataPack],
    biomes: impl Fn(&str) -> bool,
) -> (WorldgenOverrides, Vec<String>) {
    layered_worldgen(mods, &[], packs, biomes)
}

/// [`worldgen_overrides`] with what the content mods of the content root
/// `resources` give that no prepared bundle holds (`mod_layer_file`): below the
/// levels mods registered in code and every pack. Their other worldgen files are
/// already in the root's bundles.
pub fn worldgen_overrides_in(
    resources: &Path,
    packs: &[&DataPack],
    biomes: impl Fn(&str) -> bool,
) -> (WorldgenOverrides, Vec<String>) {
    let mut content = Vec::new();
    let mut unread = Vec::new();
    for bundle in [
        overrides::DIMENSIONS,
        overrides::DIMENSION_TYPES,
        overrides::MULTI_NOISE_PARAMETER_LISTS,
    ] {
        let path = resources.join(overrides::mod_layer_file(bundle));
        let entries = match std::fs::read(&path) {
            Ok(bytes) => serde_json::from_slice::<BTreeMap<String, String>>(&bytes)
                .map_err(|e| e.to_string()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => Err(e.to_string()),
        };
        match entries {
            Ok(entries) => content.extend(entries.into_iter().map(|(id, json)| (bundle, id, json))),
            Err(e) => unread.push(format!("{}: {e}", path.display())),
        }
    }
    let (mut out, mut warnings) =
        layered_worldgen(overrides::mod_dimensions(), &content, packs, biomes);
    let filters: Vec<PackFilter> = packs.iter().filter_map(|pack| pack.filter()).collect();
    if !filters.is_empty() {
        for bundle in overrides::MOD_TERRAIN
            .into_iter()
            .chain([overrides::FEATURE_TAGS])
        {
            // The generator reports a bundle it can't read.
            let entries: BTreeMap<String, String> =
                std::fs::read(resources.join(format!("worldgen/{bundle}.json")))
                    .ok()
                    .and_then(|bytes| serde_json::from_slice(&bytes).ok())
                    .unwrap_or_default();
            for filter in &filters {
                out.hide_mod_terrain(filter, bundle, entries.keys());
            }
        }
    }
    warnings.extend(unread);
    (out, warnings)
}

fn layered_worldgen(
    mods: &[overrides::ModDimension],
    content: &[(&str, String, String)],
    packs: &[&DataPack],
    biomes: impl Fn(&str) -> bool,
) -> (WorldgenOverrides, Vec<String>) {
    let mut out = WorldgenOverrides::default();
    for (bundle, id, json) in content {
        if *bundle == overrides::DIMENSIONS {
            out.set_content_level(id, json.clone());
        } else {
            out.set(bundle, id, json.clone());
        }
    }
    // A level that a mod registers in code keeps its generator when the mod also carries a file
    // for it: the file was never read before, and worlds were saved with the code's terrain.
    for dimension in mods {
        out.add_mod_dimension(dimension);
    }
    let (files, filters) = layered_pack_files(packs, &overrides::PACK_KINDS);
    // The mods' entries sit below every pack, so any pack's filter can hide them.
    for filter in &filters {
        out.hide_lower(filter);
    }
    let mut not_read: BTreeMap<String, usize> = BTreeMap::new();
    let mut warnings = Vec::new();
    for (pack, file) in files {
        if let Some(id) = overrides::template_id(&file) {
            out.set_template(
                id,
                horizon_assets::resource_source::Resource::file(pack.source.clone(), file),
            );
            continue;
        }
        let read = || String::from_utf8(pack.read(&file)?).ok();
        match out.add_file(&pack.id, &file, read) {
            PackFile::Read | PackFile::Other => {}
            PackFile::NotRead(kind) => {
                *not_read.entry(format!("{}: {kind}", pack.id)).or_default() += 1
            }
            PackFile::Unreadable => warnings.push(format!("{}: {file}: unreadable", pack.id)),
        }
    }
    warnings.extend(out.finish(biomes));
    for (kind, files) in not_read {
        warnings.push(format!("{kind}: {files} files the generator does not read"));
    }
    (out, warnings)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A pack selected below the built-in one loses its shared paths to it:
    /// the built-in file follows the pack's, while a path only the pack has
    /// and the built-in files no pack shares stay out of the overlay (the
    /// tables read those from the resource root).
    #[test]
    fn the_builtin_pack_follows_a_pack_below_it_on_shared_paths() {
        let root = tempfile::tempdir().unwrap();
        let file = |pack: &str, path: &str, body: &str| {
            let path = root.path().join(pack).join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, body).unwrap();
        };
        file("below", "data/minecraft/recipe/stick.json", "below");
        file("below", "data/test/recipe/own.json", "own");
        file("vanilla", "data/minecraft/recipe/stick.json", "vanilla");
        file("vanilla", "data/minecraft/recipe/torch.json", "torch");
        let below = DataPack::from_source(
            "file/below".into(),
            ResourceSource::directory(root.path().join("below")),
        );
        let builtin = DataPack::from_source(
            "vanilla".into(),
            ResourceSource::directory(root.path().join("vanilla")),
        );
        let files = DataStore::load(&[&below, &builtin]).files;
        assert_eq!(
            files["recipe/minecraft:stick"],
            [b"below".to_vec(), b"vanilla".to_vec()]
        );
        assert_eq!(files["recipe/test:own"], [b"own".to_vec()]);
        assert!(!files.contains_key("recipe/minecraft:torch"));
    }

    /// A required pack inserted at the bottom goes under the built-in pack
    /// too, and the packs the selection had below it stay below it
    /// (`PackRepository.rebuildSelected` with `vanilla` in the selection).
    #[test]
    fn a_required_bottom_pack_lands_below_vanilla_with_the_packs_already_there() {
        use crate::pack_screen::{Compat, PackInfo, Source};
        use crate::packs::Position;
        use crate::text::{Style, Text};
        let root = tempfile::tempdir().unwrap();
        let pack = |id: &str, required: bool, position: Position| {
            let mut pack = DataPack::from_source(
                id.into(),
                ResourceSource::directory(root.path().join(id.replace('/', "_"))),
            );
            pack.selection = Some(PackInfo {
                icon: None,
                id: id.into(),
                title: Text::literal(id),
                description: Text::literal(id),
                description_style: Style::default(),
                source: Source::World,
                compat: Compat::Compatible,
                required,
                position,
                fixed: false,
                hidden: false,
            });
            pack
        };
        let required = pack("mod/req", true, Position::Bottom);
        let below = pack("file/a", false, Position::Top);
        let above = pack("file/b", false, Position::Top);
        let packs = [&required, &below, &above];
        let selected = ["file/a".to_owned(), "vanilla".into(), "file/b".into()];
        let (enabled, below_count) = selected_split(packs.iter().copied(), &selected);
        assert_eq!(enabled, ["mod/req", "file/a", "file/b"]);
        assert_eq!(below_count, 2);
    }

    /// `MultiPackResourceManager`: a pack's `filter` hides the matching files
    /// of the packs below it, never its own.
    #[test]
    fn a_higher_packs_filter_hides_the_lower_packs_files() {
        let root = std::env::temp_dir().join(format!("hz-pack-filter-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let write = |path: &str, text: &str| {
            let file = root.join(path);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, text).unwrap();
        };
        write("a_lower/pack.mcmeta", r#"{"pack":{"description":"lower"}}"#);
        write("a_lower/data/test/function/lower.mcfunction", "say lower");
        write("a_lower/data/test/recipe/lower.json", "{}");
        write(
            "a_lower/data/test/tags/function/load.json",
            r#"{"values":["test:lower"]}"#,
        );
        // With a byte order mark, which the metadata reader skips as discovery's does.
        write(
            "b_higher/pack.mcmeta",
            concat!(
                "\u{FEFF}",
                r#"{"pack":{"description":"higher"},
                "filter":{"block":[{"namespace":"test","path":"^function/|^recipe/"}]}}"#
            ),
        );
        write(
            "b_higher/data/test/function/higher.mcfunction",
            "say higher",
        );
        let packs = discover_folder(&root);
        let store = DataStore::load(&packs.iter().collect::<Vec<_>>());
        assert_eq!(store.functions.keys().collect::<Vec<_>>(), ["test:higher"]);
        assert!(!store.files.contains_key("recipe/test:lower"));
        // `tags/function/` doesn't match `^function/`: the tag stays.
        assert!(store.function_tags.contains_key("test:load"));
        assert_eq!(store.filters.len(), 1);
        std::fs::remove_dir_all(root).unwrap();
    }

    /// A winning definition that cannot be read fails the load: the lower pack's is no fallback.
    #[cfg(unix)]
    #[test]
    fn an_unreadable_winning_slot_source_is_a_load_error() {
        use std::os::unix::fs::PermissionsExt;
        let root =
            std::env::temp_dir().join(format!("hz-slot-source-unreadable-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        for name in ["lower", "higher"] {
            let dir = root.join(name).join("data/test/slot_source");
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(
                root.join(name).join("pack.mcmeta"),
                r#"{"pack":{"description":"slot-source read test"}}"#,
            )
            .unwrap();
            std::fs::write(
                dir.join("one.json"),
                r#"{"type":"minecraft:slot_range","slots":"container.0"}"#,
            )
            .unwrap();
        }
        let packs = discover_folder(&root);
        let higher = root.join("higher/data/test/slot_source/one.json");
        std::fs::set_permissions(&higher, std::fs::Permissions::from_mode(0o000)).unwrap();
        // Root reads any file, so the case cannot be built there.
        if std::fs::read(&higher).is_err() {
            let lower_pack = packs.iter().find(|p| p.id == "file/lower").unwrap();
            let higher_pack = packs.iter().find(|p| p.id == "file/higher").unwrap();
            let store = DataStore::load(&[lower_pack, higher_pack]);
            assert!(!store.slot_sources.contains_key("test:one"));
            assert_eq!(store.slot_source_errors.len(), 1);
            assert_eq!(store.slot_source_errors[0].0, "test:one");
        }
        std::fs::set_permissions(&higher, std::fs::Permissions::from_mode(0o644)).unwrap();
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn slot_source_parse_errors_follow_the_winning_pack() {
        let root =
            std::env::temp_dir().join(format!("hz-slot-source-priority-{}", std::process::id()));
        std::fs::create_dir(&root).unwrap();
        for name in ["lower", "higher"] {
            let pack = root.join(name);
            std::fs::create_dir_all(pack.join("data/test/slot_source")).unwrap();
            std::fs::write(
                pack.join("pack.mcmeta"),
                r#"{"pack":{"description":"slot-source priority test"}}"#,
            )
            .unwrap();
        }
        let lower = root.join("lower/data/test/slot_source/one.json");
        let higher = root.join("higher/data/test/slot_source/one.json");
        let valid = r#"{"type":"minecraft:slot_range","slots":"container.0"}"#;
        let packs = discover_folder(&root);
        let lower_pack = packs.iter().find(|p| p.id == "file/lower").unwrap();
        let higher_pack = packs.iter().find(|p| p.id == "file/higher").unwrap();
        for (low, high, accepted) in [("{", valid, true), (valid, "{", false), ("{", "[", false)] {
            std::fs::write(&lower, low).unwrap();
            std::fs::write(&higher, high).unwrap();
            let store = DataStore::load(&[lower_pack, higher_pack]);
            if accepted {
                assert!(store.slot_source_errors.is_empty());
                assert_eq!(
                    store.slot_sources["test:one"],
                    serde_json::from_str::<serde_json::Value>(valid).unwrap()
                );
            } else {
                assert!(!store.slot_sources.contains_key("test:one"));
                assert_eq!(store.slot_source_errors.len(), 1);
                assert_eq!(store.slot_source_errors[0].0, "test:one");
                let error = serde_json::from_str::<serde_json::Value>(high).unwrap_err();
                assert_eq!(store.slot_source_errors[0].1, error.to_string());
            }
        }
        // Overriding one resource must not erase another resource's error.
        std::fs::write(lower.with_file_name("other.json"), "{").unwrap();
        std::fs::write(&higher, valid).unwrap();
        let store = DataStore::load(&[lower_pack, higher_pack]);
        assert!(store.slot_sources.contains_key("test:one"));
        assert_eq!(store.slot_source_errors.len(), 1);
        assert_eq!(store.slot_source_errors[0].0, "test:other");
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn singleplayer_safe_mode_keeps_optional_mod_packs_across_reopen() {
        let dir = tempfile::tempdir().unwrap();
        let packs = ["mod/below", "mod/above", "mod/off", "file/broken"].map(|id| {
            DataPack::from_source(id.into(), ResourceSource::directory(dir.path().join(id)))
        });
        let saved = (
            vec![
                "mod/below".into(),
                "vanilla".into(),
                "file/broken".into(),
                "mod/above".into(),
            ],
            vec!["mod/off".into()],
        );
        select_safe_mode_with_mods(dir.path(), &packs[3..], Some(&saved)).unwrap();
        let (loaded, below) =
            enabled_ids_with_below(legacy_selection(dir.path()).as_ref(), &packs, &[]);
        assert_eq!(loaded, ["mod/below", "mod/above"]);
        assert_eq!(below, 1);
        save_safe_mode_selection(dir.path(), &loaded).unwrap();
        assert_eq!(
            enabled_ids(legacy_selection(dir.path()).as_ref(), &packs, &[]),
            ["mod/below", "mod/above", "file/broken"]
        );
    }

    /// `--safeMode` loads `vanilla` alone whatever the world selected, then saves that selection
    /// with nothing disabled, so a normal start loads the world's packs again (vanilla's
    /// `configurePackRepository` with `disableInactive = false` in safe mode).
    #[test]
    fn safe_mode_loads_no_world_pack_and_saves_nothing_disabled() {
        let dir = std::env::temp_dir().join(format!("horizon-safe-mode-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        for name in ["broken", "fine"] {
            let pack = dir.join("datapacks").join(name);
            std::fs::create_dir_all(&pack).unwrap();
            std::fs::write(
                pack.join("pack.mcmeta"),
                r#"{"pack":{"description":"","pack_format":15}}"#,
            )
            .unwrap();
        }
        let saved = r#"{"enabled":["file/fine","file/broken"],"disabled":[]}"#;
        std::fs::write(dir.join("datapacks.json"), saved).unwrap();
        let packs = discover(&dir);
        assert_eq!(
            enabled_ids(legacy_selection(&dir).as_ref(), &packs, &[]),
            ["file/fine", "file/broken"]
        );

        let before = select_safe_mode(&dir, &packs).unwrap();
        assert_eq!(std::fs::read(before.unwrap()).unwrap(), saved.as_bytes());
        let loaded = enabled_ids(legacy_selection(&dir).as_ref(), &packs, &[]);
        assert!(loaded.is_empty(), "{loaded:?}");

        save_safe_mode_selection(&dir, &loaded).unwrap();
        let file: serde_json::Value =
            serde_json::from_slice(&std::fs::read(dir.join("datapacks.json")).unwrap()).unwrap();
        assert_eq!(file, serde_json::json!({"enabled": [], "disabled": []}));
        // The next normal start finds both packs as new ones, in name order.
        assert_eq!(
            enabled_ids(legacy_selection(&dir).as_ref(), &packs, &[]),
            ["file/broken", "file/fine"]
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn safe_mode_rollback_needs_no_space_for_another_copy() {
        let dir = tempfile::tempdir().unwrap();
        let world = dir.path();
        let file = world.join("datapacks.json");
        let before = br#"{"enabled":["file/fine"]}"#;
        std::fs::write(&file, before).unwrap();
        let saved = select_safe_mode(world, &[]).unwrap().unwrap();
        assert_eq!(std::fs::read(&saved).unwrap(), before);
        // Block another staged write, as when saving the final selection runs out of space.
        std::fs::create_dir(world.join("datapacks.json.tmp")).unwrap();
        save_safe_mode_selection(world, &[]).unwrap_err();
        restore_safe_mode_selection(world, Some(&saved)).unwrap();
        assert_eq!(std::fs::read(&file).unwrap(), before);
        assert!(!saved.exists());
    }

    #[test]
    fn a_pack_level_outside_the_worlds_folder_is_not_a_level() {
        let dir = std::env::temp_dir().join(format!("horizon-pack-ids-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let pack = dir.join("datapacks/p");
        for path in [
            "data/test/dimension/pocket.json",
            "data/test/dimension/a/b.json",
            "data/test/dimension/my pocket.json",
            "data/test/dimension/Pocket.json",
            "data/Test/dimension/pocket.json",
        ] {
            let file = pack.join(path);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(&file, "{}").unwrap();
        }
        std::fs::write(
            pack.join("pack.mcmeta"),
            r#"{"pack":{"description":"","pack_format":15}}"#,
        )
        .unwrap();
        let packs = discover(&dir);
        let refs: Vec<&DataPack> = packs.iter().collect();
        let ids: Vec<String> = dimension_stems(&refs).into_keys().collect();
        assert_eq!(ids, ["test:a/b", "test:pocket"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_pack_replaces_a_mods_level() {
        let root = std::env::temp_dir().join(format!("horizon-mod-level-{}", std::process::id()));
        let world = root.join("world");
        let pack = world.join("datapacks/over");
        let types = pack.join("data/test/dimension_type");
        std::fs::create_dir_all(&types).unwrap();
        std::fs::write(
            pack.join("pack.mcmeta"),
            r#"{"pack":{"description":"","pack_format":15}}"#,
        )
        .unwrap();
        std::fs::write(
            types.join("pocket.json"),
            r#"{"min_y":0,"height":64,"logical_height":64}"#,
        )
        .unwrap();
        let packs = discover(&world);
        let mods = [overrides::ModDimension {
            id: "test:pocket".into(),
            stem: r#"{"type":"test:pocket"}"#.into(),
            dimension_type: r#"{"min_y":-128,"height":448,"logical_height":448}"#.into(),
            sea_level: None,
        }];
        let height = |packs: &[&DataPack]| {
            let (o, _) = worldgen_overrides_over(&mods, packs, |_| true);
            o.level_height("test:pocket").unwrap().height
        };
        assert_eq!(height(&[]), 448);
        assert_eq!(height(&[&packs[0]]), 64);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn structure_templates_read_archive_generations_without_extraction() {
        use std::io::Write;
        use {
            horizon_core::nbt::{Limits, NamedTag},
            horizon_world::{
                registry::BlockRegistry,
                worldgen::structure::{StateTransforms, StructureResources},
            },
        };
        let root =
            std::env::temp_dir().join(format!("horizon-template-source-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        struct Scratch(PathBuf);
        impl Drop for Scratch {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let scratch = Scratch(root);
        let archive = scratch.0.join("templates.jar");
        let write_archive = |width| {
            let tag = Tag::compound([
                (
                    "size",
                    Tag::List(vec![Tag::Int(width), Tag::Int(3), Tag::Int(4)]),
                ),
                (
                    "palette",
                    Tag::List(vec![Tag::compound([(
                        "Name",
                        Tag::String("minecraft:stone".into()),
                    )])]),
                ),
                (
                    "blocks",
                    Tag::List(vec![Tag::compound([
                        (
                            "pos",
                            Tag::List(vec![Tag::Int(1), Tag::Int(0), Tag::Int(1)]),
                        ),
                        ("state", Tag::Int(0)),
                    ])]),
                ),
                ("entities", Tag::List(Vec::new())),
            ]);
            let bytes = horizon_core::nbt::write_named(
                &NamedTag {
                    name: "".into(),
                    tag,
                },
                Limits::templates(),
            )
            .unwrap();
            let mut gzip =
                flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
            gzip.write_all(&bytes).unwrap();
            let temporary = scratch.0.join("replacement.jar");
            let mut zip = zip::ZipWriter::new(std::fs::File::create(&temporary).unwrap());
            zip.start_file(
                "data/example/structure/nested/piece.nbt",
                zip::write::SimpleFileOptions::default(),
            )
            .unwrap();
            zip.write_all(&gzip.finish().unwrap()).unwrap();
            zip.finish().unwrap();
            std::fs::rename(temporary, &archive).unwrap();
        };
        write_archive(2);
        let old =
            DataPack::from_source("passive".into(), ResourceSource::archive(&archive).unwrap());
        let (before, warnings) = worldgen_overrides(&[&old], |_| true);
        assert!(warnings.is_empty(), "{warnings:?}");
        write_archive(5);
        let new =
            DataPack::from_source("passive".into(), ResourceSource::archive(&archive).unwrap());
        let (after, warnings) = worldgen_overrides(&[&new], |_| true);
        assert!(warnings.is_empty(), "{warnings:?}");
        assert_ne!(
            before, after,
            "a reopened archive invalidates the generator cache"
        );
        let registry = Box::leak(Box::new(
            BlockRegistry::from_nbt(&Tag::compound([
                ("DataVersion", Tag::Int(horizon_world::DATA_VERSION)),
                (
                    "states",
                    Tag::List(vec![
                        Tag::compound([("id", Tag::String("minecraft:air".into()))]),
                        Tag::compound([("id", Tag::String("minecraft:stone".into()))]),
                    ]),
                ),
                (
                    "defaults",
                    Tag::compound([
                        ("minecraft:air", Tag::Int(0)),
                        ("minecraft:stone", Tag::Int(1)),
                    ]),
                ),
            ]))
            .unwrap(),
        ));
        let manager = |overrides: &WorldgenOverrides| {
            let transforms = StateTransforms::from_json(
                r#"{"rotate":[[0,0,0],[1,1,1]],"mirror":[[0,0],[1,1]],"full_block":[false,true]}"#,
                2,
            )
            .unwrap();
            StructureResources::new(
                registry,
                transforms,
                &scratch.0.join("unpacked-templates"),
                BTreeMap::new(),
                &BTreeMap::new(),
            )
            .with_templates(overrides.templates().clone())
        };
        // Neither generation has read its NBT yet; the old one must still
        // read from the reader retained before the archive was replaced.
        let first = manager(&before).template("example:nested/piece").unwrap();
        let second = manager(&after).template("example:nested/piece").unwrap();
        assert_eq!(first.size, [2, 3, 4]);
        assert_eq!(second.size, [5, 3, 4]);
        let blocks: Vec<_> = second.palettes()[0].blocks().collect();
        assert_eq!(blocks.len(), 1);
        assert_eq!(blocks[0].pos, [1, 0, 1]);
        assert_eq!(blocks[0].state.0, 1);
        assert!(!scratch.0.join("data").exists());
        assert!(!scratch.0.join("unpacked-templates").exists());
    }

    #[test]
    fn folder_metadata_is_required_before_contents_are_discovered() {
        let root =
            std::env::temp_dir().join(format!("horizon-folder-metadata-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        for (name, metadata) in [
            ("broken", Some("{")),
            ("root_empty", Some("{}")),
            ("root_array", Some("[]")),
            ("pack_empty", Some(r#"{"pack":{}}"#)),
            ("pack_string", Some(r#"{"pack":"bad"}"#)),
            ("missing", None),
            (
                "full",
                Some(
                    r#"{"pack":{"description":"full","pack_format":129,"min_format":[129,0],"max_format":[129,0]}}"#,
                ),
            ),
            (
                "description",
                Some(r#"{"pack":{"description":"description only"}}"#),
            ),
            ("numeric", Some(r#"{"pack":{"description":42}}"#)),
            ("null", Some(r#"{"pack":{"description":null}}"#)),
            ("bom", Some("\u{feff}{\"pack\":{\"description\":\"BOM\"}}")),
            (
                "comment",
                Some("{\"pack\":{\"description\":\"comment\"}}\n// trailing"),
            ),
        ] {
            let dir = root.join(name);
            std::fs::create_dir_all(dir.join("data/h146/function")).unwrap();
            std::fs::write(
                dir.join(format!("data/h146/function/{name}.mcfunction")),
                "scoreboard players set admitted h146 1\n",
            )
            .unwrap();
            if let Some(metadata) = metadata {
                std::fs::write(dir.join("pack.mcmeta"), metadata).unwrap();
            }
        }
        let packs = discover_folder(&root);
        assert_eq!(
            packs.iter().map(|p| p.id.as_str()).collect::<Vec<_>>(),
            ["file/bom", "file/comment", "file/description", "file/full"]
        );
        let store = DataStore::load(&packs.iter().collect::<Vec<_>>());
        assert_eq!(
            store
                .functions
                .keys()
                .map(String::as_str)
                .collect::<Vec<_>>(),
            ["h146:bom", "h146:comment", "h146:description", "h146:full"]
        );
        // Builtin and feature construction still have their independent paths.
        let resources = root.join("resources");
        let feature = resources.join("data/minecraft/datapacks/feature");
        std::fs::create_dir_all(&feature).unwrap();
        std::fs::write(
            feature.join("pack.mcmeta"),
            r#"{"pack":{"description":"feature"}}"#,
        )
        .unwrap();
        assert_eq!(
            feature_packs(&resources)
                .iter()
                .map(|p| p.id.as_str())
                .collect::<Vec<_>>(),
            ["feature"]
        );
        assert_eq!(DataPack::builtin(&resources).id, "vanilla");
        std::fs::remove_dir_all(root).unwrap();
    }

    /// A description the Component codec rejects drops the pack before its
    /// functions load, in a folder, a zip, and the feature-pack source;
    /// valid rich descriptions still load.
    #[test]
    fn a_pack_whose_description_fails_the_component_codec_is_dropped() {
        let root =
            std::env::temp_dir().join(format!("horizon-rich-description-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let cases: &[(&str, &str, bool)] = &[
            ("empty_object", "{}", false),
            ("empty_list", "[]", false),
            ("number", "42", false),
            ("bool", "true", false),
            ("bad_text", r#"{"text":42}"#, false),
            ("numeric_flag", r#"{"text":"x","bold":1}"#, false),
            ("bad_color", r#"{"text":"x","color":"notacolor"}"#, false),
            ("nested_bad", r#"["ok",{}]"#, false),
            ("bad_arg", r#"{"translate":"k","with":[{}]}"#, false),
            ("plain", r#""plain""#, true),
            ("styled", r#"{"text":"x","bold":true}"#, true),
            ("list", r#"["a",{"text":"b"}]"#, true),
            ("args", r#"{"translate":"k","with":[1,true,"s"]}"#, true),
            ("extra", r#"{"text":"x","extra":[{"text":"y"}]}"#, true),
        ];
        for (name, description, _) in cases {
            let dir = root.join(name);
            std::fs::create_dir_all(dir.join("data/rich/function")).unwrap();
            std::fs::write(
                dir.join(format!("data/rich/function/{name}.mcfunction")),
                "say hi\n",
            )
            .unwrap();
            std::fs::write(
                dir.join("pack.mcmeta"),
                format!(r#"{{"pack":{{"description":{description}}}}}"#),
            )
            .unwrap();
        }
        let packs = discover_folder(&root);
        let mut admitted: Vec<&str> = cases
            .iter()
            .filter(|(_, _, ok)| *ok)
            .map(|(name, _, _)| *name)
            .collect();
        admitted.sort_unstable();
        assert_eq!(
            packs.iter().map(|p| p.id.as_str()).collect::<Vec<_>>(),
            admitted
                .iter()
                .map(|name| format!("file/{name}"))
                .collect::<Vec<_>>()
        );
        let store = DataStore::load(&packs.iter().collect::<Vec<_>>());
        assert_eq!(
            store
                .functions
                .keys()
                .map(String::as_str)
                .collect::<Vec<_>>(),
            admitted
                .iter()
                .map(|name| format!("rich:{name}"))
                .collect::<Vec<_>>()
        );
        // The feature-pack source applies the same gate.
        let resources = root.join("resources");
        for (name, description) in [("good", r#""feature""#), ("bad", "{}")] {
            let feature = resources.join(format!("data/minecraft/datapacks/{name}"));
            std::fs::create_dir_all(&feature).unwrap();
            std::fs::write(
                feature.join("pack.mcmeta"),
                format!(r#"{{"pack":{{"description":{description}}}}}"#),
            )
            .unwrap();
        }
        assert_eq!(
            feature_packs(&resources)
                .iter()
                .map(|p| p.id.as_str())
                .collect::<Vec<_>>(),
            ["good"]
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn data_map_files_are_content_files_keyed_by_map_namespace_and_registry() {
        assert_eq!(
            content_id("data/mymod/data_maps/item/fuel.json").as_deref(),
            Some("data_maps/mymod:item/fuel")
        );
        assert_eq!(content_id("data/mymod/data_maps/item/fuel.txt"), None);
    }

    #[test]
    fn a_pack_that_cannot_be_copied_is_reported() {
        let root = std::env::temp_dir().join(format!("hz-datapack-copy-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let pack = root.join("pack");
        std::fs::create_dir_all(pack.join("data")).unwrap();
        std::fs::write(pack.join("pack.mcmeta"), "{}").unwrap();
        std::fs::write(pack.join("data/functions.mcfunction"), "").unwrap();
        // A file where the pack's folder goes: every copy under it fails.
        let blocked = root.join("blocked");
        std::fs::write(&blocked, "").unwrap();
        let validator = crate::packs::DirectoryValidator::default();
        let failed =
            crate::packs::import_dropped(std::slice::from_ref(&pack), &blocked, &validator);
        assert!(failed.copied && failed.copy_failed);
        let dir = root.join("packs");
        let copied = crate::packs::import_dropped(&[pack], &dir, &validator);
        assert!(copied.copied && !copied.copy_failed && copied.rejected.is_empty());
        assert!(dir.join("pack/pack.mcmeta").is_file());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_game_folder_s_new_world_packs_go_into_new_worlds_only() {
        let root = std::env::temp_dir().join(format!("hz-new-world-packs-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let (game, world, old) = (root.join("game"), root.join("new"), root.join("old"));
        assert!(seed_create_world(&game).is_none());
        assert_eq!(install_new_world_packs(&game, &world), Ok(()));
        assert!(!world.join("datapacks").exists());
        for pack in ["void", "islands"] {
            let dir = game.join(NEW_WORLD_PACKS).join(pack);
            std::fs::create_dir_all(dir.join("data/v/function")).unwrap();
            std::fs::write(dir.join("pack.mcmeta"), r#"{"pack":{"description":""}}"#).unwrap();
            std::fs::write(dir.join("data/v/function/a.mcfunction"), "say a").unwrap();
        }
        let (temp, ids) = seed_create_world(&game).unwrap();
        assert_eq!(ids, ["file/islands", "file/void"]);
        assert!(temp.join("void/data/v/function/a.mcfunction").is_file());
        let _ = std::fs::remove_dir_all(&temp);
        install_new_world_packs(&game, &world).unwrap();
        let ids: Vec<String> = discover(&world).into_iter().map(|p| p.id).collect();
        assert_eq!(ids, ["file/islands", "file/void"]);
        // A world that exists already keeps the packs it has.
        std::fs::create_dir_all(&old).unwrap();
        std::fs::write(old.join("level.dat"), "").unwrap();
        install_new_world_packs(&game, &old).unwrap();
        assert!(discover(&old).is_empty());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn initial_selection_saves_only_available_packs_as_disabled() {
        let dir = std::env::temp_dir().join(format!("hz-datapack-initial-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        for pack in ["z", "a"] {
            let path = dir.join("datapacks").join(pack);
            std::fs::create_dir_all(&path).unwrap();
            std::fs::write(
                path.join("pack.mcmeta"),
                r#"{"pack":{"description":"fixture"}}"#,
            )
            .unwrap();
        }
        let packs = discover(&dir);
        let ids = |list: &[&str]| list.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        // server.properties' blank initial-disabled-packs splits into one empty id.
        let selection =
            initial_pack_selection(None, &packs, &ids(&["vanilla"]), &ids(&["", "file/z"]));
        assert_eq!(selection.enabled, ["vanilla", "file/a"]);
        assert_eq!(selection.disabled, ["file/z"]);
        let selection = initial_pack_selection(
            None,
            &packs,
            &ids(&["file/z"]),
            &ids(&["vanilla", "missing"]),
        );
        assert_eq!(selection.enabled, ["file/z", "file/a"]);
        assert_eq!(selection.disabled, ["vanilla"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The selection in a vanilla-saved level.dat's `DataPacks` (parsed by
    /// `save::data_pack_selection`): `enabled_ids` follows it, and the legacy
    /// `datapacks.json`, once written, stands for it instead.
    #[test]
    fn a_saved_level_dat_selection_selects_its_packs() {
        let dir =
            std::env::temp_dir().join(format!("hz-datapack-level-dat-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        for pack in ["new", "off", "on"] {
            let path = dir.join("datapacks").join(pack);
            std::fs::create_dir_all(&path).unwrap();
            std::fs::write(
                path.join("pack.mcmeta"),
                r#"{"pack":{"description":"fixture"}}"#,
            )
            .unwrap();
        }
        let packs = discover(&dir);
        // The selection a vanilla-saved level.dat holds (`save::data_pack_selection`
        // parses it): the enabled pack, then the one neither list names; the
        // disabled one stays off, the missing one is skipped.
        let saved: Selection = (
            ["vanilla", "file/on", "file/gone"]
                .iter()
                .map(|s| s.to_string())
                .collect(),
            ["file/off", "trade_rebalance"]
                .iter()
                .map(|s| s.to_string())
                .collect(),
        );
        assert_eq!(
            enabled_ids(Some(&saved), &packs, &[]),
            ["file/on", "file/new"]
        );
        // Horizon's own selection file, once written, is the selection.
        std::fs::write(
            dir.join("datapacks.json"),
            r#"{"enabled":["file/off"],"disabled":["file/on","file/new"]}"#,
        )
        .unwrap();
        assert_eq!(
            enabled_ids(legacy_selection(&dir).as_ref(), &packs, &[]),
            ["file/off"]
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
    use horizon_core::nbt::parse_snbt;

    #[test]
    fn parses_comments_continuations_and_macros() {
        let f = parse_function(
            "a:b",
            "# a comment\n\nsay hi\n  say \\\n  there  \n$say $(who) is $(n)\n$tell $(who) $(who)\n",
        )
        .unwrap();
        assert_eq!(
            f.lines,
            vec![
                FunctionLine::Command("say hi".into()),
                FunctionLine::Command("say there".into()),
                FunctionLine::Macro("say $(who) is $(n)".into()),
                FunctionLine::Macro("tell $(who) $(who)".into()),
            ]
        );
        assert_eq!(f.parameters, ["who", "n"]);
        assert!(
            parse_function("a:b", "/say hi")
                .unwrap_err()
                .contains("did you mean 'say'")
        );
        assert!(
            parse_function("a:b", "//x")
                .unwrap_err()
                .contains("use '#'")
        );
        assert!(parse_function("a:b", "say \\").is_err());
        assert!(parse_function("a:b", "$say $(bad name)").is_err());
    }

    /// `CommandFunction.checkCommandLineLength`: a line over 2,000,000
    /// (UTF-16 units) refuses the whole function, however good the lines
    /// around it are; at the limit it still loads.
    #[test]
    fn a_line_over_the_limit_fails_the_whole_function() {
        let at_limit = "a".repeat(2_000_000);
        assert!(parse_function("a:b", &at_limit).is_ok());
        let over = "a".repeat(2_000_001);
        assert!(parse_function("a:b", &format!("say ok\n{over}")).is_err());
        // A continuation joins into one line before the check.
        let joined = format!("{} \\\n{}", "a".repeat(1_500_000), "a".repeat(600_000));
        assert!(parse_function("a:b", &joined).is_err());
        // An astral character counts as the two UTF-16 units Java counts.
        assert!(parse_function("a:b", &"😀".repeat(1_000_001)).is_err());
        // The check precedes the comment skip.
        assert!(parse_function("a:b", &format!("#{}", "a".repeat(2_000_000))).is_err());
    }

    #[test]
    fn macros_substitute_vanilla_text() {
        let f = parse_function("a:b", "$say $(s) $(i) $(d) $(l) $(b) $(c)\nsay plain").unwrap();
        let args = parse_snbt("{s:\"hi\",i:5,d:1.5d,l:7L,b:1b,c:{x:1}}")
            .unwrap()
            .0;
        let out = f.instantiate(Some(&args)).unwrap();
        assert_eq!(out, ["say hi 5 1.5 7 1 {x:1}", "say plain"]);
        let args = parse_snbt("{s:\"x\",i:1,d:3.0d,l:1L,b:0b,c:{}}").unwrap().0;
        assert_eq!(f.instantiate(Some(&args)).unwrap()[0], "say x 1 3 1 0 {}");
        assert_eq!(
            f.instantiate(None).unwrap_err().0,
            "commands.function.error.missing_arguments"
        );
        let partial = parse_snbt("{s:\"x\"}").unwrap().0;
        assert_eq!(
            f.instantiate(Some(&partial)).unwrap_err().0,
            "commands.function.error.missing_argument"
        );
        // A plain function needs no arguments.
        let plain = parse_function("a:p", "say 1").unwrap();
        assert_eq!(plain.instantiate(None).unwrap(), ["say 1"]);
    }

    /// `StringTemplate.fromString` throws "No variables in macro" for a `$`
    /// line with no `$(…)`, so `FunctionBuilder.addMacro` fails and
    /// `ServerFunctionLibrary.reload` leaves the whole file out: `/function`
    /// reports it unknown instead of running the line unchanged.
    #[test]
    fn a_macro_line_without_a_variable_drops_the_whole_file() {
        let dir = std::env::temp_dir().join(format!("hz-datapack-macro-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let pack = dir.join("datapacks/macros");
        let write = |p: &str, t: &str| {
            let path = pack.join(p);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, t).unwrap();
        };
        write(
            "pack.mcmeta",
            "{\"pack\":{\"description\":\"Macros\",\"pack_format\":1}}",
        );
        // A plain line before and after does not save the file.
        write(
            "data/t/function/novar.mcfunction",
            "say before\n$say hello\nsay after\n",
        );
        write("data/t/function/lone.mcfunction", "$\n");
        // A `$` not followed by `(` is text, not a variable.
        write(
            "data/t/function/dollar.mcfunction",
            "$say $(who) costs $5\n",
        );
        write("data/t/function/plain.mcfunction", "say plain\n");
        let packs = discover(&dir);
        let store = DataStore::load(&[&packs[0]]);
        for id in ["t:novar", "t:lone"] {
            assert!(!store.functions.contains_key(id), "{id} was registered");
            assert!(
                store
                    .errors
                    .iter()
                    .any(|(e, m)| e == id && m.contains("No variables in macro")),
                "{id} has no load error: {:?}",
                store.errors
            );
        }
        let dollar = &store.functions["t:dollar"];
        assert_eq!(dollar.parameters, ["who"]);
        assert!(store.functions.contains_key("t:plain"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn overlays_that_match_the_data_format_lie_over_the_pack() {
        // `Pack.readPackMetadata` keeps the `overlays` entries for the data pack
        // format, and `OverlayedPackResources` reads the last of them first.
        let dir = tempfile::tempdir().unwrap();
        let write = |p: &str, t: &str| {
            let path = dir.path().join("datapacks").join(p);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, t).unwrap();
        };
        write(
            "ov/pack.mcmeta",
            r#"{"pack":{"description":"base","min_format":[94,0],"max_format":[200,0]},
                "overlays":{"entries":[
                    {"min_format":[94,0],"max_format":[200,0],"directory":"new"},
                    {"min_format":[95,0],"max_format":[100,0],"directory":"old"},
                    {"min_format":129,"max_format":129,"directory":"newer"}]}}"#,
        );
        write("ov/data/ov/function/hello.mcfunction", "say base");
        write("ov/data/ov/function/kept.mcfunction", "say kept");
        write(
            "ov/new/pack.mcmeta",
            r#"{"pack":{"description":"overlay"}}"#,
        );
        write("ov/new/data/ov/function/hello.mcfunction", "say overlay");
        write("ov/new/data/ov/function/only.mcfunction", "say only");
        write("ov/new/data/ov/function/both.mcfunction", "say new");
        write("ov/newer/data/ov/function/both.mcfunction", "say newer");
        write("ov/old/data/ov/function/kept.mcfunction", "say old");
        // An overlay section the codec refuses drops the pack.
        write(
            "broken/pack.mcmeta",
            r#"{"pack":{"description":"broken","min_format":94,"max_format":200},
                "overlays":{"entries":[{"min_format":94,"max_format":200,"directory":"a/b"}]}}"#,
        );
        write("broken/data/broken/function/f.mcfunction", "say broken");

        let packs = discover(dir.path());
        assert_eq!(
            packs.iter().map(|p| p.id.as_str()).collect::<Vec<_>>(),
            ["file/ov"]
        );
        assert_eq!(packs[0].description(), "base");
        let store = DataStore::load(&[&packs[0]]);
        let said = |id: &str| store.functions.get(id).map(|f| f.lines.clone());
        let say = |text: &str| Some(vec![FunctionLine::Command(format!("say {text}"))]);
        assert_eq!(said("ov:hello"), say("overlay"));
        assert_eq!(said("ov:only"), say("only"));
        assert_eq!(said("ov:both"), say("newer"));
        assert_eq!(said("ov:kept"), say("kept"));
        assert_eq!(store.functions.len(), 4);
    }

    #[test]
    fn an_overlay_cannot_leave_its_pack() {
        // `DIR_VALIDATOR` accepts `..`: the overlay must not read the folder
        // that holds the pack.
        let dir = tempfile::tempdir().unwrap();
        let write = |p: &str, t: &str| {
            let path = dir.path().join("datapacks").join(p);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, t).unwrap();
        };
        write(
            "up/pack.mcmeta",
            r#"{"pack":{"description":"up","min_format":[94,0],"max_format":[200,0]},
                "overlays":{"entries":[{"min_format":[94,0],"max_format":[200,0],"directory":".."}]}}"#,
        );
        write("up/data/up/function/own.mcfunction", "say own");
        write("data/up/function/outside.mcfunction", "say outside");

        let packs = discover(dir.path());
        assert_eq!(
            packs.iter().map(|p| p.id.as_str()).collect::<Vec<_>>(),
            ["file/up"]
        );
        let store = DataStore::load(&[&packs[0]]);
        assert!(store.functions.contains_key("up:own"));
        assert!(!store.functions.contains_key("up:outside"));
    }

    #[test]
    fn only_the_top_packs_function_file_counts() {
        let dir = std::env::temp_dir().join(format!("hz-datapack-top-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let write = |pack: &str, p: &str, t: &str| {
            let path = dir.join("datapacks").join(pack).join(p);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, t).unwrap();
        };
        for pack in ["lib", "patch"] {
            write(
                pack,
                "pack.mcmeta",
                "{\"pack\":{\"description\":\"\",\"pack_format\":1}}",
            );
        }
        write("lib", "data/lib/function/tick.mcfunction", "say lib\n");
        write("lib", "data/lib/function/greet.mcfunction", "say lib\n");
        write(
            "lib",
            "data/lib/function/fixed.mcfunction",
            "say broken \\\n",
        );
        write(
            "patch",
            "data/lib/function/tick.mcfunction",
            "say patch \\\n",
        );
        write("patch", "data/lib/function/greet.mcfunction", "$say hi\n");
        write("patch", "data/lib/function/fixed.mcfunction", "say fixed\n");
        let packs = discover(&dir);
        let pack = |id: &str| packs.iter().find(|p| p.id == id).unwrap();
        let store = DataStore::load(&[pack("file/lib"), pack("file/patch")]);
        // The higher pack's broken override removes the function.
        for (id, error) in [
            ("lib:tick", "Line continuation at end of file"),
            ("lib:greet", "No variables in macro"),
        ] {
            assert!(
                !store.functions.contains_key(id),
                "{id} kept the lower copy"
            );
            assert!(
                store
                    .errors
                    .iter()
                    .any(|(e, m)| e == id && m.contains(error)),
                "{id} has no load error: {:?}",
                store.errors
            );
        }
        // A lower pack's broken copy, overridden, is never compiled.
        assert_eq!(
            store.functions["lib:fixed"].lines,
            [FunctionLine::Command("say fixed".into())]
        );
        assert!(
            !store.errors.iter().any(|(e, _)| e == "lib:fixed"),
            "{:?}",
            store.errors
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn packs_provide_functions_and_tags() {
        let dir = std::env::temp_dir().join(format!("hz-datapack-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let pack = dir.join("datapacks/mypack");
        let write = |p: &str, t: &str| {
            let path = pack.join(p);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, t).unwrap();
        };
        write(
            "pack.mcmeta",
            "{\"pack\":{\"description\":\"Hello\",\"pack_format\":1}}",
        );
        write(
            "data/mine/function/a.mcfunction",
            "say a\nfunction mine:sub/b\n",
        );
        write("data/mine/function/sub/b.mcfunction", "say b");
        write(
            "data/minecraft/tags/function/tick.json",
            "{\"values\":[\"mine:a\",\"#mine:more\",{\"id\":\"mine:gone\",\"required\":false}]}",
        );
        write(
            "data/mine/tags/function/more.json",
            "{\"values\":[\"mine:sub/b\",\"mine:a\"]}",
        );
        write(
            "data/mine/predicate/p.json",
            "{\"condition\":\"minecraft:random_chance\",\"chance\":1}",
        );
        write(
            "data/mine/dialog/config/points.json",
            "{\"type\":\"minecraft:notice\",\"title\":\"Points\"}",
        );
        write("data/mine/dimension_type/pocket.json", "{\"min_y\":-128}");
        let packs = discover(&dir);
        assert_eq!(packs.len(), 1);
        assert_eq!(packs[0].id, "file/mypack");
        assert_eq!(packs[0].description(), "Hello");
        let store = DataStore::load(&[&packs[0]]);
        assert_eq!(store.functions.len(), 2);
        assert!(store.functions.contains_key("mine:sub/b"));
        assert_eq!(
            store.tag_functions("minecraft:tick"),
            ["mine:a", "mine:sub/b"]
        );
        assert!(store.predicates.contains_key("mine:p"));
        // Dialogs reach the synchronized registry through the content files.
        assert_eq!(
            store.files["dialog/mine:config/points"],
            [b"{\"type\":\"minecraft:notice\",\"title\":\"Points\"}".to_vec()]
        );
        // So do dimension types: a client takes a level's build height from them.
        assert_eq!(
            store.files["dimension_type/mine:pocket"],
            [b"{\"min_y\":-128}".to_vec()]
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn function_removals_use_finished_members_and_ignore_missing_ids() {
        let mut store = DataStore::default();
        store.functions.insert(
            "t:f".into(),
            Function {
                id: "t:f".into(),
                lines: Vec::new(),
                parameters: Vec::new(),
            },
        );
        store.function_tags.insert(
            "t:child".into(),
            vec![("t:f".into(), true, false), ("t:f".into(), true, true)],
        );
        store.function_tags.insert(
            "t:parent".into(),
            vec![
                ("t:f".into(), true, false),
                ("#t:child".into(), true, true),
                ("t:missing".into(), true, true),
                ("#t:missing".into(), true, true),
            ],
        );
        assert_eq!(store.tag_functions("t:parent"), ["t:f"]);
        store
            .function_tags
            .insert("t:child".into(), vec![("t:f".into(), true, false)]);
        assert!(store.tag_functions("t:parent").is_empty());
    }

    #[test]
    fn tag_resolution_dedupes_fast_ends_cycles_and_nests_deeply() {
        let mut store = DataStore::default();
        // Every referenced function exists; missing required ones invalidate a tag.
        for id in (0..25_000)
            .map(|i| format!("t:f{i}"))
            .chain(["t:x", "t:y", "t:deep"].map(str::to_owned))
        {
            store.functions.insert(
                id.clone(),
                Function {
                    id,
                    lines: Vec::new(),
                    parameters: Vec::new(),
                },
            );
        }
        let big: Vec<TagEntryOf> = (0..50_000)
            .map(|i| (format!("t:f{}", i % 25_000), true, false))
            .collect();
        store.function_tags.insert("t:big".into(), big);
        let start = std::time::Instant::now();
        let got = store.tag_functions("t:big");
        assert_eq!(got.len(), 25_000);
        assert_eq!(got[0], "t:f0");
        assert!(start.elapsed() < std::time::Duration::from_secs(5));
        // A cycle terminates and keeps first-seen order.
        store.function_tags.insert(
            "t:a".into(),
            vec![("#t:b".into(), true, false), ("t:x".into(), true, false)],
        );
        store.function_tags.insert(
            "t:b".into(),
            vec![("#t:a".into(), true, false), ("t:y".into(), true, false)],
        );
        assert_eq!(store.tag_functions("t:a"), ["t:y", "t:x"]);
        // Nesting deeper than the old cap of 16 still resolves.
        for i in 0..40 {
            store.function_tags.insert(
                format!("d:{i}"),
                vec![(format!("#d:{}", i + 1), true, false)],
            );
        }
        store
            .function_tags
            .insert("d:40".into(), vec![("t:deep".into(), true, false)]);
        assert_eq!(store.tag_functions("d:0"), ["t:deep"]);
    }

    #[test]
    fn tag_resolution_expands_shared_tags_once_and_survives_long_chains() {
        let mut store = DataStore::default();
        for id in ["t:a", "t:b", "t:leaf"] {
            store.functions.insert(
                id.into(),
                Function {
                    id: id.into(),
                    lines: Vec::new(),
                    parameters: Vec::new(),
                },
            );
        }
        // Each level includes the next one twice: 2^24 visits without memoising.
        for i in 0..24 {
            let next = (format!("#d:{}", i + 1), true, false);
            store
                .function_tags
                .insert(format!("d:{i}"), vec![next.clone(), next]);
        }
        store.function_tags.insert(
            "d:24".into(),
            vec![("t:leaf".into(), true, false), ("t:a".into(), true, false)],
        );
        let start = std::time::Instant::now();
        assert_eq!(store.tag_functions("d:0"), ["t:leaf", "t:a"]);
        assert!(start.elapsed() < std::time::Duration::from_secs(2));
        // A shared tag keeps working for a later removal of its members.
        store.function_tags.insert(
            "s:shared".into(),
            vec![("t:a".into(), true, false), ("t:b".into(), true, false)],
        );
        store.function_tags.insert(
            "s:top".into(),
            vec![
                ("#s:shared".into(), true, false),
                ("#s:shared".into(), true, true),
                ("t:b".into(), true, false),
            ],
        );
        assert_eq!(store.tag_functions("s:top"), ["t:b"]);
        // A chain far deeper than any thread stack could recurse through.
        for i in 0..200_000 {
            store.function_tags.insert(
                format!("c:{i:06}"),
                vec![(format!("#c:{:06}", i + 1), true, false)],
            );
        }
        store
            .function_tags
            .insert("c:200000".into(), vec![("t:leaf".into(), true, false)]);
        assert_eq!(store.tag_functions("c:000000"), ["t:leaf"]);
    }

    /// Every tag adds a function and includes the next: finished lists must not pile up.
    #[test]
    fn a_chain_of_tags_that_each_add_a_function_resolves_in_order() {
        const N: usize = 3_000;
        let mut store = DataStore::default();
        for i in 0..N {
            let id = format!("f:{i}");
            store.functions.insert(
                id.clone(),
                Function {
                    id,
                    lines: Vec::new(),
                    parameters: Vec::new(),
                },
            );
            let mut entries = vec![(format!("f:{i}"), true, false)];
            if i + 1 < N {
                entries.push((format!("#c:{}", i + 1), true, false));
            }
            store.function_tags.insert(format!("c:{i}"), entries);
        }
        let got = store.tag_functions("c:0");
        let want: Vec<String> = (0..N).map(|i| format!("f:{i}")).collect();
        assert_eq!(got, want);
        // A root that reads the last 200 levels one after the other (each is a suffix of the
        // first) resolves to the same functions in first-seen order.
        let all: Vec<TagEntryOf> = (0..200)
            .map(|i| (format!("#c:{}", N - 200 + i), true, false))
            .collect();
        store.function_tags.insert("all".into(), all);
        let got = store.tag_functions("all");
        let want: Vec<String> = (N - 200..N).map(|i| format!("f:{i}")).collect();
        assert_eq!(got, want);
    }

    /// Every reference expanded afresh with the open tags disabled: what a cached list must equal.
    fn expanded_afresh(
        store: &DataStore,
        tag: &str,
        open: &mut Vec<String>,
        invalid: &std::collections::HashSet<&str>,
    ) -> Vec<String> {
        let Some(entries) = store.function_tags.get(tag) else {
            return Vec::new();
        };
        if invalid.contains(tag) || open.iter().any(|o| o == tag) {
            return Vec::new();
        }
        open.push(tag.to_owned());
        let mut out: Vec<String> = Vec::new();
        for (entry, _, remove) in entries {
            if let Some(inner) = entry.strip_prefix('#') {
                let members = if invalid.contains(inner) {
                    Vec::new()
                } else {
                    expanded_afresh(store, inner, open, invalid)
                };
                if *remove {
                    out.retain(|f| !members.contains(f));
                } else {
                    for member in members {
                        if !out.contains(&member) {
                            out.push(member);
                        }
                    }
                }
            } else if *remove {
                out.retain(|f| f != entry);
            } else if store.functions.contains_key(entry) && !out.contains(entry) {
                out.push(entry.clone());
            }
        }
        open.pop();
        out
    }

    /// Tags that reach each other, shared tags read by several parents and removals of tags: the
    /// cached expansion gives what expanding every reference afresh gives, whatever the cache
    /// holds (nothing, a few lists, all of them).
    #[test]
    fn cached_tag_expansion_matches_expanding_every_reference_afresh() {
        let mut state = 0x2545_f491_4f6c_dd1du64;
        let mut next = move |n: u64| {
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            (state >> 33) % n
        };
        for _ in 0..600 {
            let mut store = DataStore::default();
            for i in 0..4 {
                let id = format!("f:{i}");
                store.functions.insert(
                    id.clone(),
                    Function {
                        id,
                        lines: Vec::new(),
                        parameters: Vec::new(),
                    },
                );
            }
            for t in 0..6 {
                let entries: Vec<TagEntryOf> = (0..next(6))
                    .map(|_| {
                        // `f:4` and `t:6` are never defined.
                        let id = if next(5) < 2 {
                            format!("f:{}", next(5))
                        } else {
                            format!("#t:{}", next(7))
                        };
                        (id, next(6) != 0, next(4) == 0)
                    })
                    .collect();
                store.function_tags.insert(format!("t:{t}"), entries);
            }
            for root in 0..6 {
                let root = format!("t:{root}");
                let invalid = store.invalid_function_tags(&root);
                let want = expanded_afresh(&store, &root, &mut Vec::new(), &invalid);
                for cap in [0, 1, 2, 3, 5, 8, usize::MAX] {
                    assert_eq!(
                        store.expand_with(&root, &invalid, cap),
                        want,
                        "{root} with room for {cap}: {:?}",
                        store.function_tags
                    );
                }
            }
        }
    }

    /// A list reused later, in a removal, while a cycle cut it short on its first walk.
    #[test]
    fn a_tag_cut_by_an_open_ancestor_is_not_reused_as_whole() {
        let mut store = DataStore::default();
        for id in ["f:1", "f:2", "f:3"] {
            store.functions.insert(
                id.into(),
                Function {
                    id: id.into(),
                    lines: Vec::new(),
                    parameters: Vec::new(),
                },
            );
        }
        let entry = |id: &str, remove: bool| (id.to_owned(), true, remove);
        // `x` reaches `y`, which reaches `x` again: under `y` it is cut and gives [f:1].
        store.function_tags.insert(
            "t:y".into(),
            vec![entry("#t:x", false), entry("f:2", false)],
        );
        store.function_tags.insert(
            "t:x".into(),
            vec![
                entry("f:1", false),
                entry("#t:y", false),
                entry("f:3", false),
            ],
        );
        store.function_tags.insert(
            "t:root".into(),
            vec![
                entry("#t:y", false),
                entry("#t:x", true),
                entry("f:1", false),
            ],
        );
        let invalid = store.invalid_function_tags("t:root");
        let want = expanded_afresh(&store, "t:root", &mut Vec::new(), &invalid);
        assert_eq!(store.tag_functions("t:root"), want);
        // Reusing `x`'s first, cut list [f:1, f:3] would leave f:2 in front.
        assert_eq!(want, ["f:1"]);
    }

    #[test]
    fn server_json_resources_keep_ordered_stacks_for_conditional_readers() {
        let root =
            std::env::temp_dir().join(format!("horizon-server-json-stacks-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let kinds = [
            "enchantment",
            "enchantment_provider",
            "jukebox_song",
            "instrument",
            "predicate",
            "item_modifier",
        ];
        let mut packs = Vec::new();
        for name in ["low", "high"] {
            let folder = root.join(name);
            for kind in kinds {
                let file = folder.join(format!("data/demo/{kind}/nested/entry.json"));
                std::fs::create_dir_all(file.parent().unwrap()).unwrap();
                std::fs::write(file, serde_json::json!({"layer":name,"neoforge:conditions":[{"type":"unsupported"}]}).to_string()).unwrap();
            }
            packs.push(DataPack::from_source(
                name.into(),
                ResourceSource::directory(folder),
            ));
        }
        let store = DataStore::load(&packs.iter().collect::<Vec<_>>());
        for kind in kinds {
            let versions = &store.files[&format!("{kind}/demo:nested/entry")];
            assert_eq!(versions.len(), 2);
            assert_eq!(
                serde_json::from_slice::<serde_json::Value>(&versions[0]).unwrap()["layer"],
                "low"
            );
            assert_eq!(
                serde_json::from_slice::<serde_json::Value>(&versions[1]).unwrap()["layer"],
                "high"
            );
        }
        assert!(store.predicates.contains_key("demo:nested/entry"));
        assert!(store.item_modifiers.contains_key("demo:nested/entry"));
        let filtered = DataStore::load_with_conditions(
            &packs.iter().collect::<Vec<_>>(),
            &horizon_world::conditions::LoadConditions::vanilla(),
        );
        assert!(filtered.predicates.is_empty());
        assert!(filtered.item_modifiers.is_empty());
        assert_eq!(filtered.files, store.files);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn command_json_selects_before_conditions_and_function_tags_gate_each_layer() {
        let root =
            std::env::temp_dir().join(format!("horizon-command-conditions-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let mut packs = Vec::new();
        for name in ["low", "high"] {
            let folder = root.join(name);
            let conditions = if name == "high" {
                serde_json::json!([{"type":"neoforge:mod_loaded","modid":"provider"}])
            } else {
                serde_json::json!([])
            };
            for kind in ["predicate", "item_modifier"] {
                let file = folder.join(format!("data/demo/{kind}/entry.json"));
                std::fs::create_dir_all(file.parent().unwrap()).unwrap();
                std::fs::write(
                    file,
                    serde_json::json!({"layer":name,"neoforge:conditions":conditions}).to_string(),
                )
                .unwrap();
            }
            let dir = folder.join("data/demo/tags/function");
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join("load.json"), serde_json::json!({"replace":true,"values":[format!("demo:{name}")],"neoforge:conditions":conditions}).to_string()).unwrap();
            std::fs::write(
                dir.join("unknown.json"),
                r#"{"neoforge:conditions":[{"type":"unsupported"}],"replace":true}"#,
            )
            .unwrap();
            packs.push(DataPack::from_source(
                name.into(),
                ResourceSource::directory(folder),
            ));
        }
        let refs = packs.iter().collect::<Vec<_>>();
        let off = DataStore::load_with_conditions(
            &refs,
            &horizon_world::conditions::LoadConditions::vanilla(),
        );
        assert!(off.predicates.is_empty());
        assert!(off.item_modifiers.is_empty());
        assert_eq!(
            off.function_tags["demo:load"],
            [("demo:high".into(), true, false)]
        );
        assert!(off.function_tags["demo:unknown"].is_empty());
        let enabled = horizon_world::conditions::LoadConditions::new(["provider"]);
        let on = DataStore::load_with_conditions(&refs, &enabled);
        assert_eq!(on.predicates["demo:entry"]["layer"], "high");
        assert_eq!(on.item_modifiers["demo:entry"]["layer"], "high");
        assert_eq!(
            on.function_tags["demo:load"],
            [("demo:high".into(), true, false)]
        );
        assert_eq!(on.files, off.files);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn folder_packs_list_the_needed_kinds_in_walk_order() {
        let dir = std::env::temp_dir().join(format!("hz-datapack-kinds-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let pack = dir.join("datapacks/p");
        let files = [
            "data/b/function/z.mcfunction",
            "data/b/function/a/y.mcfunction",
            "data/b/loot_table/l.json",
            "data/b/tags/block/t.json",
            "data/b/tags/function/load.json",
            "data/b/predicate/p.json",
            "data/a/item_modifier/m.json",
            "data/a/function/f.mcfunction",
            "data/a/functions/old.mcfunction",
            "data/a/recipe/r.json",
            "data/a/tags/function/tick.json",
            "data/c/worldgen/noise/n.json",
        ];
        for f in files {
            let path = pack.join(f);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, "{}").unwrap();
        }
        std::fs::write(pack.join("pack.mcmeta"), "{}").unwrap();
        let p = DataPack::builtin(&pack);
        let kinds = ["function", "item_modifier", "predicate", "tags/function"];
        let wanted: Vec<String> = p
            .list("data/")
            .into_iter()
            .filter(|f| {
                let rest = f.splitn(3, '/').nth(2).unwrap_or_default();
                kinds.iter().any(|k| rest.starts_with(&format!("{k}/")))
            })
            .collect();
        assert_eq!(wanted.len(), 7);
        assert_eq!(p.list_kinds(&kinds), wanted);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn create_world_installs_its_packs() {
        let root = std::env::temp_dir().join(format!("hz-datapack-install-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let (dir, world) = (root.join("mcworld"), root.join("world"));
        let write = |pack: &str, p: &str, t: &str| {
            let path = dir.join(pack).join(p);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, t).unwrap();
        };
        write(
            "fns",
            "pack.mcmeta",
            r#"{"pack":{"description":"fixture","min_format":129,"max_format":129}}"#,
        );
        write("fns", "data/x/function/f.mcfunction", "say hi");
        write(
            "off",
            "pack.mcmeta",
            r#"{"pack":{"description":"fixture","min_format":129,"max_format":129}}"#,
        );
        std::fs::create_dir_all(&dir).unwrap();
        let mut zip = zip::ZipWriter::new(std::fs::File::create(dir.join("old.zip")).unwrap());
        zip.start_file("pack.mcmeta", zip::write::SimpleFileOptions::default())
            .unwrap();
        std::io::Write::write_all(
            &mut zip,
            br#"{"pack":{"description":"fixture","pack_format":48}}"#,
        )
        .unwrap();
        zip.finish().unwrap();
        let infos = screen_packs(&dir, &root);
        let ids: Vec<&str> = infos.iter().map(|p| p.id.as_str()).collect();
        assert_eq!(ids, ["file/fns", "file/off", "file/old.zip", "vanilla"]);
        let compat: Vec<_> = infos.iter().map(|p| p.compat).collect();
        use crate::pack_screen::Compat;
        assert_eq!(
            compat,
            [
                Compat::Compatible,
                Compat::Compatible,
                Compat::TooOld,
                Compat::Compatible
            ]
        );
        install(&dir, &world).unwrap();
        let packs = discover(&world);
        let ids: Vec<&str> = packs.iter().map(|p| p.id.as_str()).collect();
        assert_eq!(ids, ["file/fns", "file/off", "file/old.zip"]);
        let _ = std::fs::remove_dir_all(&root);
    }

    /// `Pack.readMetaAndCreate` reads a zip pack's metadata as a folder
    /// pack's: a zip whose `pack.mcmeta` does not parse, or parses without
    /// a description, is dropped rather than loaded with the metadata
    /// defaulted away, while a sound zip loads beside a sound folder. The
    /// same gate keeps a dropped pack out of the data-pack screen and out
    /// of what `install` copies into a new world.
    #[test]
    fn a_zip_pack_with_unreadable_metadata_is_dropped() {
        let root =
            std::env::temp_dir().join(format!("hz-datapack-zip-metadata-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let zip_pack = |name: &str, meta: &[u8]| {
            let mut zip = zip::ZipWriter::new(std::fs::File::create(root.join(name)).unwrap());
            zip.start_file("pack.mcmeta", zip::write::SimpleFileOptions::default())
                .unwrap();
            std::io::Write::write_all(&mut zip, meta).unwrap();
            zip.finish().unwrap();
        };
        zip_pack("corrupt.zip", b"{");
        zip_pack("nodescription.zip", br#"{"pack":{"pack_format":48}}"#);
        zip_pack(
            "baddescription.zip",
            br#"{"pack":{"description":{},"pack_format":48}}"#,
        );
        zip_pack(
            "sound.zip",
            br#"{"pack":{"description":"fixture","pack_format":48}}"#,
        );
        let folder = root.join("folderpack");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(
            folder.join("pack.mcmeta"),
            r#"{"pack":{"description":"fixture"}}"#,
        )
        .unwrap();
        let bare = root.join("barefolder");
        std::fs::create_dir_all(&bare).unwrap();
        std::fs::write(bare.join("pack.mcmeta"), r#"{"pack":{"pack_format":48}}"#).unwrap();
        let packs = discover_folder(&root);
        let ids: Vec<&str> = packs.iter().map(|p| p.id.as_str()).collect();
        assert_eq!(ids, ["file/folderpack", "file/sound.zip"]);
        let screened: Vec<String> = screen_packs(&root, &root)
            .into_iter()
            .map(|p| p.id)
            .collect();
        assert_eq!(screened, ["file/folderpack", "file/sound.zip", "vanilla"]);
        let world = std::env::temp_dir().join(format!(
            "hz-datapack-zip-metadata-world-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&world);
        install(&root, &world).unwrap();
        assert!(
            !world.join("datapacks").join("baddescription.zip").exists(),
            "install must not copy a pack whose description the codec rejects"
        );
        let installed: Vec<String> = discover(&world).into_iter().map(|p| p.id).collect();
        assert_eq!(installed, ["file/folderpack", "file/sound.zip"]);
        let _ = std::fs::remove_dir_all(&world);
        let _ = std::fs::remove_dir_all(&root);
    }

    /// A mod's registry folders are listed per pack, lowest pack first, and only the declared
    /// registries' `.json` files, in any entry namespace.
    #[test]
    fn registry_files_list_the_declared_folders_in_pack_order() {
        let root =
            std::env::temp_dir().join(format!("horizon-registry-files-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let mut packs = Vec::new();
        for name in ["low", "high"] {
            let folder = root.join(name);
            for file in [
                "data/example/example/spell/fire.json",
                "data/addon/example/spell/nested/ice.json",
                "data/addon/example/other/skip.json",
                "data/addon/example/spell/note.txt",
                "data/addon/example/spellbook/skip.json",
            ] {
                let path = folder.join(file);
                std::fs::create_dir_all(path.parent().unwrap()).unwrap();
                std::fs::write(path, name).unwrap();
            }
            packs.push(DataPack::from_source(
                name.into(),
                ResourceSource::directory(folder),
            ));
        }
        let refs = packs.iter().collect::<Vec<_>>();
        let files = registry_files(&refs, &[("example", "spell")], true, |_, _, _| true).unwrap();
        assert_eq!(
            files.keys().map(String::as_str).collect::<Vec<_>>(),
            [
                "data/addon/example/spell/nested/ice.json",
                "data/example/example/spell/fire.json"
            ]
        );
        assert_eq!(
            files["data/example/example/spell/fire.json"],
            vec![("high".to_owned(), b"high".to_vec())]
        );
        assert!(
            registry_files(&refs, &[], true, |_, _, _| true)
                .unwrap()
                .is_empty()
        );
        // Oversized losing files are never read; an oversized winner is retained
        // only as the bounded refusal prefix, not as its full payload.
        let path = "data/example/example/spell/fire.json";
        std::fs::write(root.join("low").join(path), vec![b' '; 1_048_577]).unwrap();
        let files = registry_files(&refs, &[("example", "spell")], true, |_, _, _| true).unwrap();
        assert_eq!(files[path], vec![("high".to_owned(), b"high".to_vec())]);
        std::fs::write(root.join("high").join(path), vec![b' '; 1_048_578]).unwrap();
        let files = registry_files(&refs, &[("example", "spell")], true, |_, _, _| true).unwrap();
        assert_eq!(files[path].len(), 1);
        assert_eq!(files[path][0].1.len(), 1_048_577);
        let _ = std::fs::remove_dir_all(&root);
    }
}

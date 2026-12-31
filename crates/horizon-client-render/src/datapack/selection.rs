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

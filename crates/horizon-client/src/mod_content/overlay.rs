//! Content-mod overlay filesystem, table rewriting pipeline, layer loading,
//! resource root caching, and manifest jar/stamp checks.

use super::{
    BIOME_TAGS, ContentMod, J, JSON_TABLES, MARKER, NBT_TABLES, Plan, TAG_BUNDLES, TableMask,
    TagMerge, build_with_conditions, data_repair, old_names, read_json,
    resource_root_with_conditions, root_lifetime,
};
use crate::Result;
use horizon_core::nbt::{self, Limits};
use horizon_mod_package::{
    content::Content,
    manifest::{JarInputsError, JarRef, collect_jar_requirements, missing_jars},
};
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
};

/// The overlay being written: `out` mirrors `base` through links, and a
/// directory becomes real only when something inside it is written.
pub(super) struct Overlay<'a> {
    pub(super) written: std::sync::Mutex<std::collections::BTreeSet<String>>,
    pub(super) base: &'a Path,
    pub(super) out: &'a Path,
}
impl Overlay<'_> {
    pub(super) fn new<'a>(base: &'a Path, out: &'a Path) -> Result<Overlay<'a>> {
        if fs::symlink_metadata(out).is_ok() {
            fs::remove_dir_all(out)?;
        }
        fs::create_dir_all(out)?;
        let overlay = Overlay {
            base,
            out,
            written: Default::default(),
        };
        overlay.link_children(Path::new(""))?;
        Ok(overlay)
    }
    pub(super) fn link_children(&self, rel: &Path) -> Result<()> {
        let dir = self.base.join(rel);
        let read = match fs::read_dir(&dir) {
            Ok(read) => read,
            #[cfg(windows)]
            Err(e) if e.raw_os_error() == Some(448) => {
                return Err(format!("{}: {e}", dir.display()).into());
            }
            Err(_) => return Ok(()),
        };
        for entry in read.flatten() {
            let rel = rel.join(entry.file_name());
            // The base's files in one file: it describes the base, not this root (and
            // would be copied where links are not made).
            if rel == Path::new(horizon_core::prepared_files::FILE_NAME) {
                continue;
            }
            let target = self.base.join(&rel);
            link(target.as_path(), self.out.join(rel).as_path())?;
        }
        Ok(())
    }
    /// Makes `rel`'s directories real, each holding links to the base's.
    pub(super) fn dir(&self, rel: &Path) -> Result<()> {
        let mut at = PathBuf::new();
        for part in rel.iter() {
            at.push(part);
            let path = self.out.join(&at);
            let meta = fs::symlink_metadata(&path);
            if meta
                .as_ref()
                .is_ok_and(|m| m.is_dir() && !m.file_type().is_symlink())
            {
                continue;
            }
            if meta.is_ok() {
                // A junction (Windows) is removed as a directory, its target untouched.
                #[cfg(windows)]
                horizon_mod_package::junction::remove_link(&path)?;
                #[cfg(not(windows))]
                fs::remove_file(&path)?;
            }
            fs::create_dir(&path)?;
            self.link_children(&at)?;
        }
        Ok(())
    }
    pub(super) fn write(&self, rel: &str, bytes: &[u8]) -> Result<()> {
        let name = rel;
        let rel = Path::new(rel);
        if let Some(parent) = rel.parent() {
            self.dir(parent)?;
        }
        let path = self.out.join(rel);
        if fs::symlink_metadata(&path).is_ok() {
            fs::remove_file(&path)?;
        }
        // Synced once the whole root is built (`root_check::publish`).
        fs::write(path, bytes)?;
        self.written
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(name.to_owned());
        Ok(())
    }
}

pub(super) fn out_path(overlay: &Overlay<'_>, rel: &str) -> PathBuf {
    overlay.out.join(rel)
}
#[cfg(unix)]
pub(super) use std::os::unix::fs::symlink as link;
#[cfg(not(unix))]
pub(super) fn link(target: &Path, at: &Path) -> std::io::Result<()> {
    let context = |e: std::io::Error| {
        std::io::Error::new(
            e.kind(),
            format!("{} → {}: {e}", target.display(), at.display()),
        )
    };
    if fs::metadata(target).map_err(context)?.is_dir() {
        #[cfg(windows)]
        if horizon_mod_package::junction::try_overlay_link(target, at)? {
            return Ok(());
        }
        fs::create_dir_all(at).map_err(context)?;
        for entry in fs::read_dir(target).map_err(context)? {
            let entry = entry.map_err(context)?;
            link(&entry.path(), &at.join(entry.file_name()))?;
        }
        Ok(())
    } else {
        link_file(target, at, |target, at| fs::hard_link(target, at)).map_err(context)
    }
}
/// A file of the overlay where symlinks need a privilege: a hard link to the base's file, which costs a name where
/// a copy costs the file's bytes (the base is ~28,000 files, 0.6 GiB), or a copy when no link can be made (another
/// volume, a filesystem without links, the NTFS limit on links to one file). A link shares the base file's data,
/// which is safe because the overlay is only ever replaced name by name (`Overlay::write` removes the name before it
/// writes), never written in place. A symlink is copied through, as before: linked, it would stay a symlink.
#[cfg(any(not(unix), test))]
pub(super) fn link_file(
    target: &Path,
    at: &Path,
    hard_link: impl FnOnce(&Path, &Path) -> std::io::Result<()>,
) -> std::io::Result<()> {
    let symlink = fs::symlink_metadata(target).is_ok_and(|m| m.file_type().is_symlink());
    if !symlink && hard_link(target, at).is_ok() {
        return Ok(());
    }
    // The root's own bytes, not the base's: they too reach the disk before the root counts.
    // Flushed through the writing handle, before a read-only file's permissions are copied.
    let mut from = fs::File::open(target)?;
    // Never through an existing name, which may be a link to the base's own file.
    let mut copy = fs::File::create_new(at)?;
    std::io::copy(&mut from, &mut copy)?;
    copy.sync_all()?;
    copy.set_permissions(from.metadata()?.permissions())
}

/// The block and item ids and tags a content root has, for tag entries.
pub(super) struct Known {
    pub(super) blocks: std::collections::BTreeSet<String>,
    pub(super) items: std::collections::BTreeSet<String>,
    /// The worldgen loader's biomes and biome tags.
    pub(super) biomes: std::collections::BTreeSet<String>,
    pub(super) biome_tags: std::collections::BTreeSet<String>,
    /// The mods' tag paths and the virtual files in the convention layer.
    tag_files: std::collections::BTreeSet<String>,
    /// Vanilla's block and item tags, by kind (their paths in the base's
    /// `data/minecraft/tags/<kind>/`); a kind whose folder the base lacks is
    /// absent.
    vanilla_tags: BTreeMap<&'static str, std::collections::BTreeSet<String>>,
}
impl Known {
    pub(super) fn new(base: &Path, plan: &Plan, tags: &BTreeMap<String, TagMerge>) -> Result<Self> {
        let has = |kind: &str| tags.keys().any(|file| file.contains(kind));
        let (has_block, has_item, has_biome) = (
            has("/tags/block/"),
            has("/tags/item/"),
            has("/tags/worldgen/biome/"),
        );
        let mut blocks: std::collections::BTreeSet<String> =
            plan.defaults.keys().cloned().collect();
        blocks.extend(plan.blocks.iter().map(|b| b.decl.id.clone()));
        if has_block && blocks.is_empty() {
            // The plan skipped the facts table for a mod without blocks; the
            // base block registry still names the vanilla blocks a tag may keep.
            let registry = base.join("registries.json");
            if registry.exists()
                && let Some(J::Obj(entries)) = read_json(&registry)?
                    .get("minecraft:block")
                    .and_then(|r| r.get("entries"))
            {
                blocks.extend(entries.iter().map(|(id, _)| id.clone()));
            }
            if blocks.is_empty() {
                let facts = base.join("facts.json");
                if facts.exists()
                    && let Some(J::Obj(defaults)) = read_json(&facts)?.get("defaults")
                {
                    blocks.extend(defaults.iter().map(|(id, _)| id.clone()));
                }
            }
        }
        let mut items = std::collections::BTreeSet::new();
        if has_item {
            if let J::Obj(o) = read_json(&base.join("items.json"))? {
                items.extend(o.into_iter().map(|(k, _)| k));
            }
            items.extend(plan.items.iter().map(|i| i.rename.to.clone()));
        }
        let keys = |name: &str| -> Result<std::collections::BTreeSet<String>> {
            Ok(match base.join(name).exists() {
                true => match read_json(&base.join(name))? {
                    J::Obj(o) => o.into_iter().map(|(k, _)| k).collect(),
                    _ => Default::default(),
                },
                false => Default::default(),
            })
        };
        let mut vanilla_tags = BTreeMap::new();
        let mut tag_files: std::collections::BTreeSet<_> = tags.keys().cloned().collect();
        for (kind, present) in [("block", has_block), ("item", has_item)] {
            if !present {
                continue;
            }
            for (id, _) in horizon_core::convention_tags::defaults(kind) {
                let (ns, path) = id.split_once(':').unwrap();
                tag_files.insert(format!("data/{ns}/tags/{kind}/{path}.json"));
            }
            let dir = base.join("data/minecraft/tags").join(kind);
            if dir.is_dir() {
                let mut paths = std::collections::BTreeSet::new();
                tag_paths(&dir, "", &mut paths)?;
                vanilla_tags.insert(kind, paths);
            }
        }
        Ok(Known {
            blocks,
            items,
            biomes: if has_biome {
                keys("worldgen/biomes.json")?
            } else {
                Default::default()
            },
            biome_tags: if has_biome {
                keys(BIOME_TAGS)?
            } else {
                Default::default()
            },
            tag_files,
            vanilla_tags,
        })
    }
    /// Whether tag `file` keeps entry `v`: a known id or an existing tag,
    /// for block, item and biome tags (other registries are kept as they
    /// are). The worldgen loader refuses a biome tag naming what it lacks
    /// (another mod's biomes, a loader's tags), so those entries go.
    pub(super) fn keeps(&self, file: &str, v: &J) -> bool {
        let id = match v {
            J::Str(s) => s.as_str(),
            J::Obj(_) => match v.get("id") {
                Some(J::Str(s)) => s.as_str(),
                _ => return true,
            },
            _ => return true,
        };
        let Some(rest) = file
            .strip_prefix("data/")
            .and_then(|r| r.split_once("/tags/"))
            .map(|(_, rest)| rest)
        else {
            return true;
        };
        let kind = match rest.strip_prefix("worldgen/biome/") {
            Some(_) => "worldgen/biome",
            None => rest.split_once('/').map_or("", |(k, _)| k),
        };
        let ids = match kind {
            "block" => &self.blocks,
            "item" => &self.items,
            "worldgen/biome" => &self.biomes,
            _ => return true,
        };
        match id.strip_prefix('#') {
            Some(tag) => {
                let (tns, path) = tag.split_once(':').unwrap_or(("minecraft", tag));
                let rel = format!("data/{tns}/tags/{kind}/{path}.json");
                self.tag_files.contains(&rel)
                    || match kind {
                        "worldgen/biome" => self.biome_tags.contains(&format!("{tns}:{path}")),
                        // 1.21.1's tags 26.3 dropped or renamed (`concrete_powder`)
                        // are unknown too: one would leave the block tags unresolved.
                        _ => {
                            tns == "minecraft"
                                && self.vanilla_tags.get(kind).is_none_or(|t| t.contains(path))
                        }
                    }
            }
            None => ids.contains(id),
        }
    }
}

/// The tag paths under `dir` (`mineable/pickaxe` for `mineable/pickaxe.json`).
pub(super) fn tag_paths(
    dir: &Path,
    prefix: &str,
    out: &mut std::collections::BTreeSet<String>,
) -> Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if entry.file_type()?.is_dir() {
            tag_paths(&entry.path(), &format!("{prefix}{name}/"), out)?;
        } else if let Some(stem) = name.strip_suffix(".json") {
            out.insert(format!("{prefix}{stem}"));
        }
    }
    Ok(())
}

/// Threads rewriting the tables at once. Each holds a whole table as a tree
/// (gameplay-facts.json's is over a gigabyte with ATM10's mods), so more
/// would mostly add memory.
#[cfg(target_os = "ios")]
pub(super) const TABLE_THREADS: usize = 1;
#[cfg(not(target_os = "ios"))]
pub(super) const TABLE_THREADS: usize = 3;

/// The base's per-state tables, the largest first, with their directories
/// made real in the overlay: [`tables`]' threads then only write files.
pub(super) fn table_jobs(
    base: &Path,
    overlay: &Overlay<'_>,
    mask: TableMask,
) -> Result<Vec<(&'static str, u64)>> {
    let mut jobs: Vec<(&str, u64)> = JSON_TABLES
        .iter()
        .chain(&NBT_TABLES)
        .filter(|name| mask.contains(name))
        .filter_map(|name| Some((*name, fs::metadata(base.join(name)).ok()?.len())))
        .collect();
    jobs.sort_by_key(|(_, size)| std::cmp::Reverse(*size));
    for (name, _) in &jobs {
        if let Some(parent) = Path::new(name).parent() {
            overlay.dir(parent)?;
        }
    }
    Ok(jobs)
}

/// Rewrites the base's per-state tables (`jobs`, from [`table_jobs`]) for
/// the mods' states into the overlay. They are independent:
/// [`TABLE_THREADS`] threads take them, the largest first.
pub(super) fn tables(
    base: &Path,
    plan: &Plan,
    overlay: &Overlay<'_>,
    jobs: &[(&str, u64)],
) -> Result<()> {
    if jobs.is_empty() {
        return Ok(());
    }
    let table = |name: &str| -> Result<()> {
        let path = base.join(name);
        let bytes = if name == "entity-types.json" {
            plan.entity_types_json(&fs::read(&path)?)
                .map_err(|e| format!("{name}: {e}"))?
        } else if JSON_TABLES.contains(&name) {
            let mut doc = read_json(&path)?;
            plan.json(name, &mut doc)
                .map_err(|e| format!("{name}: {e}"))?;
            serde_json::to_vec(&doc)?
        } else {
            let (mut named, _) = nbt::read_named(&fs::read(&path)?, Limits::tables())
                .map_err(|e| format!("{name}: {e}"))?;
            plan.nbt(&mut named.tag);
            if matches!(
                name,
                "cached-collision.nbt"
                    | "worldgen/blocks/cached-collision.nbt"
                    | "worldgen/blocks/cached-support.nbt"
            ) {
                plan.declared_shapes(&mut named.tag, true)?;
            } else if name == "occlusion.nbt" {
                plan.declared_shapes(&mut named.tag, false)?;
            } else if name == "worldgen/blocks/block-properties.nbt" {
                let occlusion = named
                    .tag
                    .get_mut("occlusion")
                    .ok_or("block properties have no occlusion")?;
                plan.declared_shapes(occlusion, false)?;
            }
            nbt::write_named(&named, Limits::tables()).map_err(|e| format!("{name}: {e}"))?
        };
        overlay.write(name, &bytes)
    };
    let next = std::sync::atomic::AtomicUsize::new(0);
    let threads = horizon_threads::worker_count();
    std::thread::scope(|scope| {
        let workers: Vec<_> = (0..threads.min(TABLE_THREADS))
            .map(|_| {
                scope.spawn(|| -> std::result::Result<(), String> {
                    loop {
                        let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        let Some((name, _)) = jobs.get(i) else {
                            return Ok(());
                        };
                        table(name).map_err(|e| e.to_string())?;
                    }
                })
            })
            .collect();
        workers.into_iter().try_for_each(|w| {
            w.join()
                .unwrap_or_else(|_| Err("a table thread panicked".into()))
        })
    })?;
    Ok(())
}

pub(super) struct ModLayer<'a> {
    pub(super) assets: crate::packs::Pack,
    pub(super) data: crate::datapack::DataPack,
    pub(super) jar: Option<&'a JarRef>,
}

impl<'a> ModLayer<'a> {
    pub(super) fn new(
        id: String,
        source: crate::packs::Source,
        jar: Option<&'a JarRef>,
    ) -> Result<Self> {
        let mut source = source.open()?;
        if let Some(jar) = jar.filter(|jar| jar.take().is_some()) {
            source = taken(&id, source, jar);
        }
        let data = crate::datapack::DataPack::from_source(id.clone(), source.clone());
        Ok(Self {
            assets: crate::packs::Pack::mod_layer(id, crate::packs::Source::Opened(source)),
            data,
            jar,
        })
    }
}

/// A jar's view holding only the files its `take` keeps, so its asset pack and its data
/// pack never see the rest. An entry that keeps nothing is logged, not refused: the
/// jar's hash pins its files, and `cargo horizon-mod use-jar --take` already checked them.
pub(super) fn taken(
    layer: &str,
    source: horizon_assets::resource_source::ResourceSource,
    jar: &JarRef,
) -> horizon_assets::resource_source::ResourceSource {
    use horizon_assets::resource_source::{Resource, ResourceSource};
    let names = source.list("");
    for entry in jar.take().unwrap_or_default() {
        let within = |name: &String| {
            name.strip_prefix(entry.as_str())
                .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
        };
        if !names.iter().any(within) {
            log::warn!("Horizon: mod layer {layer}: take entry {entry} matches no file in the jar");
        }
    }
    ResourceSource::indexed(
        names
            .into_iter()
            .filter(|name| jar.takes(name))
            .map(|name| (name.clone(), Resource::file(source.clone(), name)))
            .collect(),
    )
}

pub(super) struct ModLayers<'a> {
    pub(super) source: &'a ContentMod,
    pub(super) layers: Vec<ModLayer<'a>>,
}

/// Open every input before writing any decoded output.
pub(super) fn load_layers<'a>(
    jar_store: &Path,
    mods: &'a [ContentMod],
) -> Result<Vec<ModLayers<'a>>> {
    let requirements =
        collect_jar_requirements(mods.iter().map(|m| (m.id.as_str(), m.jars.as_slice())))?;
    if let Some(missing) = missing_jars(jar_store, &requirements)?.into_iter().next() {
        return Err(missing.into());
    }
    let mut loaded = Vec::new();
    for m in mods {
        let mut layers = Vec::new();
        for jar in &m.jars {
            layers.push(ModLayer::new(
                format!("{}/{}", m.id, jar.id()),
                crate::packs::Source::Zip(jar.cache_path(jar_store)),
                Some(jar),
            )?);
        }
        if !m.content.files.is_empty() {
            let source = m.content.source().to_owned();
            layers.push(ModLayer::new(
                m.id.clone(),
                if source.is_dir() {
                    crate::packs::Source::Dir(source)
                } else {
                    // Exactly the entries the package's checks read.
                    crate::packs::Source::Opened(
                        horizon_assets::resource_source::ResourceSource::opened_archive(
                            horizon_assets::zip::Zip::open_exact(&source)?,
                        ),
                    )
                },
                None,
            )?);
        }
        loaded.push(ModLayers { source: m, layers });
    }
    Ok(loaded)
}

/// Builds generated content tables for `mods` over `base` in `out`.
/// Asset layers remain in their sources and are resolved by `resolved_resources`.
/// Each jar's file is `<sha512>.jar` in `jar_store` (staged there by
/// `cargo horizon-mod use-jar` / `run`). A missing file refuses the load before decoded output is written.
/// Returns warnings for shared tag replacements and duplicate asset paths.
pub fn build(
    base: &Path,
    jar_store: &Path,
    mods: &[ContentMod],
    out: &Path,
    inventory: &horizon_mod_package::enabled::EnabledMods,
) -> Result<Vec<String>> {
    build_with_conditions(
        base,
        jar_store,
        mods,
        out,
        inventory,
        &horizon_world::conditions::LoadConditions::new(inventory.server_ids()),
    )
}

pub(super) const GENERATED_FILES: &str = "horizon-generated-content-files.json";

/// Open the passive layers for one load. Assets and data retain the same jar
/// readers; only files the table builder generated override the raw data.
pub fn resolved_resources(
    base: &Path,
    prepared: PathBuf,
    jar_store: &Path,
    mods: &[ContentMod],
    cache: PathBuf,
) -> Result<horizon_assets::resource_source::ResourceRoot> {
    use horizon_assets::resource_source::{Resource, ResourceRoot, ResourceSource};
    let base_source = ResourceSource::directory(base.to_path_buf());
    let loaded = load_layers(jar_store, mods)?;
    let mut data = base_source
        .list("data/")
        .into_iter()
        .map(|name| {
            let resource = Resource::file(base_source.clone(), name.clone());
            (name, resource)
        })
        .collect::<BTreeMap<_, _>>();
    let mut changes = BTreeMap::new();
    for group in &loaded {
        let declarations = format!("data/{}/horizon/", group.source.id);
        let owner: std::sync::Arc<str> = group.source.id.as_str().into();
        for layer in &group.layers {
            for name in layer.data.list("data/") {
                if !name.starts_with(&declarations) {
                    // The mods' files of a tag become one.
                    let owner = match changes.get(&name).and_then(Resource::owner) {
                        Some(others) if name.contains("/tags/") && others != &*owner => {
                            format!("{others}, {owner}").into()
                        }
                        _ => owner.clone(),
                    };
                    changes.insert(
                        name.clone(),
                        Resource::file(layer.data.source().clone(), name).owned_by(owner),
                    );
                }
            }
        }
    }
    horizon_mod_package::skipped_data::clear();
    data_repair::drop_invalid(&mut changes);
    old_names::update(&mut changes);
    data_repair::drop_refused(&mut changes);
    let mut assets_base = base_source.clone();
    if prepared != base {
        // Held before the first read: a prune in another game can't retire it meanwhile.
        let generated_source = root_lifetime::retained_source(&prepared);
        let generated: Vec<String> =
            serde_json::from_slice(&fs::read(prepared.join(GENERATED_FILES))?)?;
        let mut generated_assets = BTreeMap::new();
        for name in generated {
            if !horizon_assets::resource_source::stays_inside(&name) {
                return Err(format!("invalid generated resource name: {name}").into());
            }
            let resource = Resource::file(generated_source.clone(), name.clone());
            if name.starts_with("data/") {
                let resource = match changes.get(&name).and_then(Resource::owner) {
                    Some(owner) => resource.owned_by(owner.into()),
                    None => resource,
                };
                changes.insert(name, resource);
            } else if name.starts_with("assets/") {
                generated_assets.insert(name, resource);
            }
        }
        if !generated_assets.is_empty() {
            let mut files = base_source
                .list("")
                .into_iter()
                .map(|name| {
                    let resource = Resource::file(base_source.clone(), name.clone());
                    (name, resource)
                })
                .collect::<BTreeMap<_, _>>();
            files.extend(generated_assets);
            assets_base = ResourceSource::indexed(files);
        }
    }
    let layers = loaded
        .into_iter()
        .flat_map(|group| group.layers.into_iter().map(|layer| layer.assets))
        .collect::<Vec<_>>();
    // Client resource readers also consume passive registry data (for
    // example trim materials and dimension effects). Selected asset packs
    // remain above the asset names without changing the server data source.
    if !changes.is_empty() {
        let mut files = assets_base
            .list("")
            .into_iter()
            .map(|name| {
                let resource = Resource::file(assets_base.clone(), name.clone());
                (name, resource)
            })
            .collect::<BTreeMap<_, _>>();
        files.extend(changes.clone());
        assets_base = ResourceSource::indexed(files);
    }
    let assets = crate::packs::resources(assets_base, &layers)?;
    data.extend(changes.clone());
    Ok(ResourceRoot::new(prepared, cache, assets).with_data(
        ResourceSource::indexed(data),
        ResourceSource::indexed(changes),
    ))
}

/// The root to load: `base` itself with no content, else the mods' overlay
/// over it, built in `cache/mod-content/<stamp>`: one folder per mod set, so
/// a running game keeps reading the root it was given while a switch builds
/// another (docs/design/mod-hotload.md). Roots of other sets unused for a day
/// are removed.
///
/// The root is built once and kept: later starts with the same build, base
/// and mod files reuse it. With ATM10's carried mods a build takes about
/// 25 s and peaks above 3 GB, more than everything the game keeps.
pub fn resource_root(
    base: &Path,
    jar_store: &Path,
    mods: &[ContentMod],
    cache: &Path,
    inventory: &horizon_mod_package::enabled::EnabledMods,
) -> Result<PathBuf> {
    resource_root_with_conditions(
        base,
        jar_store,
        mods,
        cache,
        inventory,
        &horizon_world::conditions::LoadConditions::new(inventory.server_ids()),
    )
}

/// Declared native factory assignments, sorted by block id. Validity is extended
/// after content resolution in the canonical `block_entity_types` table.
pub const BLOCK_ENTITY_TYPES: &str = "horizon-block-entity-types.json";

/// The length of a root's folder name: the start of its stamp.
pub(super) const ROOT_NAME: usize = 16;
/// How long a root no start or switch used is kept.
pub(super) const KEEP_ROOTS: std::time::Duration = std::time::Duration::from_secs(24 * 3600);
/// The file beside `root` whose time is its last reuse (`<root>.used`).
pub(super) fn used_path(root: &Path) -> PathBuf {
    root.with_extension("used")
}

/// Whether turning a content mod on or off can apply in a running game
/// (docs/design/mod-hotload.md): its assets and data can, through the
/// resource reload and the server's data reload. What a world numbers or
/// generates from cannot yet: then the translation key of why.
pub fn live_switch(content: &Content) -> std::result::Result<(), &'static str> {
    if !content.blocks.is_empty()
        || !content.items.is_empty()
        || !content.effects.is_empty()
        || !content.potions.is_empty()
        || !content.fluids.is_empty()
        || !content.fluid_interactions.is_empty()
        || !content.entity_types.is_empty()
        || !content.menu_types.is_empty()
        || !content.creative_tabs.is_empty()
        || !content.block_entity_types.is_empty()
        || !content.vanilla_shapes.is_empty()
    {
        return Err("horizon.mods.switch.registries");
    }
    let worldgen = |file: &&String| {
        let mut parts = file.split('/');
        parts.next() == Some("data")
            && parts.nth(1).is_some_and(|folder| {
                matches!(folder, "worldgen" | "dimension" | "dimension_type")
                    || folder == "tags" && file.contains("/tags/worldgen/")
                    || matches!(folder, "neoforge" | "forge")
                        && (file.contains("/biome_modifier/")
                            || file.contains("/structure_modifier/"))
            })
    };
    if content.files.iter().any(|f| worldgen(&f)) {
        return Err("horizon.mods.switch.worldgen");
    }
    Ok(())
}

/// In a root built by [`build`]: its warnings, one per line.
pub(super) const WARNINGS: &str = "horizon-mod-content-warnings.txt";

/// In a root built by [`resource_root`]: what it was built from.
pub(super) const STAMP: &str = "horizon-mod-content.stamp";
pub(super) const JAR_INPUTS: &str = "horizon-mod-jar-inputs.json";

/// Check the accepted inputs of a composed resource root before server reload.
/// This reads no candidate packages and never reopens or rehashes an archive.
/// A run of `side` checks only the jars it needs: a server's never names a client-only jar.
pub fn check_jars(
    root: &Path,
    jar_store: &Path,
    side: horizon_mod_package::manifest::Side,
) -> std::result::Result<(), JarInputsError> {
    let marker = root.join(MARKER);
    if !marker.try_exists().map_err(|source| JarInputsError::Io {
        path: marker,
        source,
    })? {
        return Ok(());
    }
    let path = root.join(JAR_INPUTS);
    let bytes = fs::read(&path).map_err(|source| JarInputsError::Io {
        path: path.clone(),
        source,
    })?;
    let mut requirements: Vec<horizon_mod_package::manifest::JarRequirement> =
        serde_json::from_slice(&bytes)
            .map_err(|source| JarInputsError::Invalid { path, source })?;
    requirements.retain(|requirement| requirement.needed_on(side));
    let missing = missing_jars(jar_store, &requirements).map_err(|source| JarInputsError::Io {
        path: jar_store.to_owned(),
        source,
    })?;
    if let Some(missing) = missing.into_iter().next() {
        return Err(JarInputsError::Missing(Box::new(missing)));
    }
    Ok(())
}

/// What a content root is built from: this build of the game, the base's
/// manifest and the tables [`build`] rewrites, and every file of every mod
/// in order. Files count by size and modification time, as build tools do.
pub(super) fn stamp(
    base: &Path,
    jar_store: &Path,
    mods: &[ContentMod],
    inventory: &horizon_mod_package::enabled::EnabledMods,
) -> Result<String> {
    use sha2::{Digest, Sha256};
    let meta = |path: &Path| -> Result<String> {
        let m = fs::metadata(path).map_err(|e| format!("{}: {e}", path.display()))?;
        let modified = m
            .modified()?
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default();
        Ok(format!(
            "{} {} {}",
            path.display(),
            m.len(),
            modified.as_nanos()
        ))
    };
    let mut parts = vec![
        "horizon mod content 10".to_owned(),
        serde_json::to_string(inventory)?,
    ];
    // Separate roots use the usual locks and pruning. A policy change isn't cache damage:
    // another game can still be reading the root whose junctions this process can't open.
    #[cfg(windows)]
    if horizon_mod_package::junction::redirection_guard() {
        parts.push("RedirectionGuard".into());
    }
    // The path is not part of the build: the same game binary moved to another
    // path keeps the roots it built.
    let exe = std::env::current_exe()?;
    let exe_meta = fs::metadata(&exe).map_err(|e| format!("{}: {e}", exe.display()))?;
    let exe_modified = exe_meta
        .modified()?
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    parts.push(format!(
        "exe {} {}",
        exe_meta.len(),
        exe_modified.as_nanos()
    ));
    // Which mods' density functions decode depends on the registered types.
    let types = mod_api::__private::density_function_type_declarations();
    parts.extend(
        types
            .into_iter()
            .map(|(id, ..)| format!("density type {id}")),
    );
    // As which creative tab stacks are shown does on the mods' component types.
    parts.extend(
        horizon_protocol::item::custom::entries().map(|(_, name)| format!("component {name}")),
    );
    let base = std::path::absolute(base)?;
    let manifest = base.join("horizon-resources.json");
    let bytes = fs::read(&manifest);
    #[cfg(windows)]
    let bytes = bytes.map_err(|e| format!("{}: {e}", manifest.display()));
    let bytes = bytes?;
    parts.push(String::from_utf8_lossy(&bytes).into_owned());
    for name in JSON_TABLES.iter().chain(&NBT_TABLES).chain(&TAG_BUNDLES) {
        if base.join(name).exists() {
            parts.push(meta(&base.join(name))?);
        }
    }
    for m in mods {
        parts.push(m.id.clone());
        parts.push(format!("jars {}", serde_json::to_string(&m.jars)?));
        for jar in &m.jars {
            parts.push(meta(&jar.cache_path(jar_store)).unwrap_or_else(|_| "not cached".into()));
        }
        // What it declares, so blocks and items from code count too.
        parts.push(format!(
            "{:?} {:?} {:?} {:?}",
            m.content.blocks,
            m.content.items,
            m.content.block_entity_types,
            m.content.vanilla_shapes
        ));
        let source = m.content.source();
        if m.content.files.is_empty() {
            // Declared in code only: nothing to read.
        } else if source.is_dir() {
            for file in &m.content.files {
                parts.push(meta(&source.join(file))?);
            }
        } else {
            parts.push(meta(source)?);
        }
    }
    let mut hasher = Sha256::new();
    for part in &parts {
        hasher.update((part.len() as u64).to_le_bytes());
        hasher.update(part.as_bytes());
    }
    Ok(format!("{:x}", hasher.finalize()))
}

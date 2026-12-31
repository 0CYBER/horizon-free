/// A file a pack provides: its path (folder packs) and its name inside the pack.
type Provided = (
    Option<PathBuf>,
    crate::resource_source::ResourceSource,
    String,
);
/// Files a pack provides under `assets/`, keyed by their resource name; active
/// overlay directories are applied after the base, in order, later wins.
fn pack_files(
    pack: &Pack,
    source: &crate::resource_source::ResourceSource,
) -> io::Result<BTreeMap<String, Provided>> {
    let mut out = BTreeMap::new();
    for root in std::iter::once(String::new()).chain(
        pack.overlays
            .iter()
            .map(|directory| format!("{directory}/")),
    ) {
        let source = source.subdirectory(root.trim_end_matches('/'))?;
        for inner in source.list("assets/") {
            let path = match &pack.source {
                Source::Dir(directory) => Some(directory.join(&root).join(&inner)),
                Source::Zip(_) | Source::Opened(_) => None,
            };
            out.insert(inner.clone(), (path, source.clone(), inner));
        }
    }
    Ok(out)
}

#[cfg(unix)]
fn link(target: &Path, at: &Path) -> io::Result<()> {
    // Relative sources are relative to the process, not the overlay directory.
    std::os::unix::fs::symlink(std::path::absolute(target)?, at)
}
#[cfg(not(unix))]
fn link(target: &Path, at: &Path) -> io::Result<()> {
    if target.is_dir() {
        Ok(())
    } else {
        // The mirror only reads these files, and unix links them: a hardlink gives
        // the same view without writing the 639 MB prepared root again, which was
        // 33 s of a cold Windows launch with a pack on. Another volume (or a
        // filesystem without hardlinks) still copies.
        fs::hard_link(target, at).or_else(|_| fs::copy(target, at).map(|_| ()))
    }
}
#[cfg(not(windows))]
fn junction(_: &Path, _: &Path) -> io::Result<()> {
    Err(io::ErrorKind::Unsupported.into())
}
/// Build `out` as `vanilla` with the packs' files layered on top (packs in
/// load order, last wins). Untouched directories are links into vanilla.
pub fn build_overlay(vanilla: &Path, packs: &[Pack], out: &Path) -> io::Result<()> {
    cache::build(vanilla, packs, out)
}

struct ResolvedPacks {
    files: BTreeMap<String, (usize, Provided)>,
    shadowed: BTreeMap<String, Vec<crate::resource_source::Resource>>,
    stacks: BTreeMap<String, Vec<(usize, Provided)>>,
    hidden: BTreeSet<String>,
}

fn open_layers(packs: &[Pack]) -> io::Result<Vec<crate::resource_source::ResourceSource>> {
    packs.iter().map(|pack| pack.source.open()).collect()
}

fn resolve(packs: &[Pack]) -> io::Result<ResolvedPacks> {
    let sources = open_layers(packs)?;
    Ok(resolve_opened(packs, &sources, false)?.0)
}

/// [`resolve`] over pack layers already opened. With `leaf_overrides`, the
/// same listing also answers whether a pack prevents leaf culling
/// ([`packs_override_leaves`]), so a caller asking both opens and lists each
/// pack once instead of twice.
fn resolve_opened(
    packs: &[Pack],
    sources: &[crate::resource_source::ResourceSource],
    leaf_overrides: bool,
) -> io::Result<(ResolvedPacks, LeafCullingSupport)> {
    // Final owner of every overridden file.
    let mut files: BTreeMap<String, (usize, Provided)> = BTreeMap::new();
    // Lower-pack copies shadowed by a later pack in `packs`, lowest first.
    let mut shadowed: BTreeMap<String, Vec<crate::resource_source::Resource>> = BTreeMap::new();
    // Every pack's copy of the files vanilla reads as a resource stack.
    let mut stacks: BTreeMap<String, Vec<(usize, Provided)>> = BTreeMap::new();
    let mut support = LeafCullingSupport::Compatible;
    for (i, (p, source)) in packs.iter().zip(sources).enumerate() {
        // A pack's filter hides what the packs below it provide.
        files.retain(|name, _| !p.filter.iter().any(|f| f.blocks(name)));
        shadowed.retain(|name, _| !p.filter.iter().any(|f| f.blocks(name)));
        stacks.retain(|name, _| !p.filter.iter().any(|f| f.blocks(name)));
        let listed = pack_files(p, source)?;
        if leaf_overrides
            && support == LeafCullingSupport::Compatible
            && let Some(reason) = leaf_overrides::header_override(p).or_else(|| {
                leaf_overrides::listed_override(
                    listed
                        .iter()
                        .map(|(name, (_, source, inner))| (name.as_str(), source, inner.as_str())),
                )
            })
        {
            support = LeafCullingSupport::Blocked {
                pack: p.id.as_str().into(),
                reason,
            };
        }
        for (name, provided) in listed {
            if merge_kind(&name).is_some() {
                stacks
                    .entry(name.clone())
                    .or_default()
                    .push((i, provided.clone()));
            }
            if let Some((_, (_, prev_source, prev_inner))) =
                files.insert(name.clone(), (i, provided))
            {
                shadowed
                    .entry(name)
                    .or_default()
                    .push(crate::resource_source::Resource::file(
                        prev_source,
                        prev_inner,
                    ));
            }
        }
    }
    // FallbackResourceManager: a file's `.mcmeta` counts only from the pack that
    // supplies the file or one above it; vanilla's own sits below every pack.
    let mut hidden: BTreeSet<String> = files
        .iter()
        .filter(|(name, _)| !name.ends_with(".mcmeta"))
        .filter_map(|(name, (owner, _))| {
            let meta = format!("{name}.mcmeta");
            match files.get(&meta) {
                Some((meta_owner, _)) if meta_owner >= owner => None,
                _ => Some(meta),
            }
        })
        .collect();
    // A companion from below the winning colour would describe another surface.
    // A map-only pack above it is intentional and remains valid.
    for (name, (owner, _)) in &files {
        let Some(stem) = name.strip_suffix(".png") else {
            continue;
        };
        if stem.ends_with("_n") || stem.ends_with("_s") {
            continue;
        }
        for suffix in ["_n.png", "_s.png"] {
            let map = format!("{stem}{suffix}");
            if files
                .get(&map)
                .is_none_or(|(map_owner, _)| map_owner < owner)
            {
                hidden.insert(map);
            }
        }
    }
    for name in &hidden {
        files.remove(name);
        shadowed.remove(name);
    }
    Ok((
        ResolvedPacks {
            files,
            shadowed,
            stacks,
            hidden,
        },
        support,
    ))
}

/// Resolve a pack selection without creating an overlay directory. Files keep
/// their open source; only vanilla's resource-stack merges are held as bytes.
/// Diverges from upstream: jars and zip packs remain in place during loading.
pub fn resources(
    base: crate::resource_source::ResourceSource,
    packs: &[Pack],
) -> io::Result<crate::resource_source::ResourceSource> {
    if packs.is_empty() {
        return Ok(base);
    }
    let sources = open_layers(packs)?;
    Ok(resolved_source(
        base,
        packs,
        resolve_opened(packs, &sources, false)?.0,
    ))
}

/// [`resources`] and whether any active pack prevents leaf culling
/// ([`packs_override_leaves`]): both from one open and listing of each pack
/// layer, where a caller asking for the two separately did it twice.
pub fn resources_with_leaf_overrides(
    base: crate::resource_source::ResourceSource,
    packs: &[Pack],
) -> io::Result<(crate::resource_source::ResourceSource, LeafCullingSupport)> {
    if packs.is_empty() {
        return Ok((base, LeafCullingSupport::Compatible));
    }
    let sources = open_layers(packs)?;
    let (resolved, support) = resolve_opened(packs, &sources, true)?;
    let source = resolved_source(base, packs, resolved);
    Ok((source, support))
}

/// The layered source of an already resolved selection.
fn resolved_source(
    base: crate::resource_source::ResourceSource,
    packs: &[Pack],
    resolved: ResolvedPacks,
) -> crate::resource_source::ResourceSource {
    use crate::resource_source::{Resource, ResourceSource};
    let ResolvedPacks {
        mut files,
        shadowed,
        stacks,
        mut hidden,
    } = resolved;
    let filters: Vec<_> = packs.iter().flat_map(|pack| &pack.filter).collect();
    let mut merged = merged_resources(&base, packs, &stacks);
    let languages = merged_languages(&base, packs, &stacks);
    let cut = add_atlas_sprites(
        &base,
        &merged,
        &filters,
        &mut files,
        &mut hidden,
        &mut |_, _| {},
    );
    merged.extend(cut);
    let mut index: BTreeMap<_, _> = base
        .list("")
        .into_iter()
        .filter(|name| {
            !hidden.contains(name)
                && !filters.iter().any(|filter| filter.blocks(name))
                && name != horizon_core::prepared_files::FILE_NAME
        })
        .map(|name| (name.clone(), Resource::file(base.clone(), name)))
        .collect();
    let mut unmerged = BTreeMap::new();
    for (name, (_, (_, source, inner))) in files {
        let resource = Resource::file(source, inner);
        if merged.contains_key(&name) || languages.contains_key(&name) {
            unmerged.insert(name, resource);
        } else {
            index.insert(name, resource);
        }
    }
    for (name, bytes) in merged {
        index.insert(name, Resource::bytes(bytes));
    }
    index.extend(languages);
    // A pack's root `pack.mcmeta` is not an `assets/` file, so nothing above
    // indexes it — but language discovery reads its declarations from the
    // merged source's `pack.mcmeta`. Union them in (see `merged_pack_mcmeta`).
    if let Some(bytes) = merged_pack_mcmeta(&base, packs) {
        index.insert("pack.mcmeta".into(), Resource::bytes(bytes));
    }
    let blocks_underlay: BTreeSet<String> = index
        .keys()
        .filter(|name| filters.iter().any(|filter| filter.blocks(name)))
        .cloned()
        .collect();
    // The overlay remembers the layer it resolved over: what a file a pack
    // replaces shadows (the atlas falls back to it when a pack texture cannot
    // be decoded, #15523).
    ResourceSource::layered_with_raw_top(index, shadowed, unmerged, blocks_underlay, base)
}

/// The merged source's `pack.mcmeta`: the topmost readable pack document
/// (the game's own base first, then the packs in load order, overlays after
/// their pack's root) with every pack's `language` declarations unioned in,
/// first declaration winning per code (matching vanilla's
/// `LanguageManager.extractLanguages`, which uses `putIfAbsent` over
/// `listPacks()`). Vanilla's LanguageManager collects the languages per pack;
/// discovery here reads one document, and `pack_files` never indexes a pack's
/// root `pack.mcmeta`, so without this a pack-only language is loadable but
/// never offered. `None` when nothing declares a language (the base document
/// already in the index then stands).
fn merged_pack_mcmeta(
    base: &crate::resource_source::ResourceSource,
    packs: &[Pack],
) -> Option<Vec<u8>> {
    let mut languages = serde_json::Map::new();
    let mut topmost: Option<serde_json::Map<String, serde_json::Value>> = None;
    let mut visit = |bytes: &[u8]| {
        let Some(serde_json::Value::Object(obj)) = parse_meta(bytes) else {
            return;
        };
        if let Some(map) = obj.get("language").and_then(|l| l.as_object()) {
            for (code, info) in map {
                languages
                    .entry(code.clone())
                    .or_insert_with(|| info.clone());
            }
        }
        topmost = Some(obj);
    };
    if let Ok(bytes) = base.read("pack.mcmeta") {
        visit(&bytes);
    }
    for pack in packs {
        let Ok(source) = pack.source.open() else {
            continue;
        };
        for root in
            std::iter::once(String::new()).chain(pack.overlays.iter().map(|o| format!("{o}/")))
        {
            if let Ok(bytes) = source.read(&format!("{root}pack.mcmeta")) {
                visit(&bytes);
            }
        }
    }
    if languages.is_empty() {
        return None;
    }
    let mut top = topmost?;
    top.insert("language".into(), serde_json::Value::Object(languages));
    serde_json::to_vec(&serde_json::Value::Object(top)).ok()
}

/// The language files, each merged when it is first read: a pack may add every language, and the
/// game reads English and the selected one.
fn merged_languages(
    base: &crate::resource_source::ResourceSource,
    packs: &[Pack],
    stacks: &BTreeMap<String, Vec<(usize, Provided)>>,
) -> BTreeMap<String, crate::resource_source::Resource> {
    use crate::resource_source::Resource;
    let filters: Vec<_> = packs.iter().flat_map(|pack| &pack.filter).collect();
    let mut languages = BTreeMap::new();
    for (name, stack) in stacks {
        if merge_kind(name) != Some(Merge::Lang) {
            continue;
        }
        let mut layers = Vec::new();
        if !filters.iter().any(|filter| filter.blocks(name)) && base.contains(name) {
            layers.push(Resource::file(base.clone(), name.clone()));
        }
        layers.extend(
            stack
                .iter()
                .map(|(_, (_, source, inner))| Resource::file(source.clone(), inner.clone())),
        );
        languages.insert(
            name.clone(),
            Resource::merged(layers, |layers| merge(Merge::Lang, layers)),
        );
    }
    languages
}

/// Every other merged file ([`merged_languages`] has the languages).
fn merged_resources(
    base: &crate::resource_source::ResourceSource,
    packs: &[Pack],
    stacks: &BTreeMap<String, Vec<(usize, Provided)>>,
) -> BTreeMap<String, Vec<u8>> {
    let filters: Vec<_> = packs.iter().flat_map(|pack| &pack.filter).collect();
    let mut merged = BTreeMap::new();
    for (name, stack) in stacks {
        let Some(kind) = merge_kind(name).filter(|kind| *kind != Merge::Lang) else {
            continue;
        };
        let mut layers = Vec::new();
        if !filters.iter().any(|filter| filter.blocks(name)) {
            layers.extend(base.read(name).ok());
        }
        for (owner, (_, source, inner)) in stack {
            let bytes = source.read(inner).ok();
            let bytes = match (bytes, kind) {
                (Some(bytes), Merge::Sounds) => Some(
                    packs
                        .get(*owner)
                        .and_then(|pack| {
                            horizon_polytone::pack::sounds_without_unmet(
                                &bytes,
                                &pack.polytone_configs,
                            )
                        })
                        .unwrap_or(bytes),
                ),
                (bytes, _) => bytes,
            };
            layers.extend(bytes);
        }
        if let Some(bytes) = merge(kind, &layers) {
            merged.insert(name.clone(), bytes);
        }
    }
    merged
}

fn build_overlay_uncached(
    vanilla: &Path,
    packs: &[Pack],
    out: &Path,
    dependencies: &mut cache::Dependencies,
) -> io::Result<()> {
    if out.exists() {
        fs::remove_dir_all(out)?;
    }
    fs::create_dir_all(out)?;
    let ResolvedPacks {
        mut files,
        shadowed: _,
        stacks,
        mut hidden,
    } = resolve(packs)?;
    // Vanilla sits below every pack, so filters hide its files too.
    let filters: Vec<&Filter> = packs.iter().flat_map(|p| &p.filter).collect();
    for name in stacks.keys() {
        dependencies.file(&vanilla.join(name));
    }
    let base = crate::resource_source::ResourceSource::directory(vanilla.to_owned());
    let mut merged = merged_resources(&base, packs, &stacks);
    for (name, language) in merged_languages(&base, packs, &stacks) {
        merged.insert(name, language.read()?);
    }
    let cut = add_atlas_sprites(
        &base,
        &merged,
        &filters,
        &mut files,
        &mut hidden,
        // A sheet edited in place shows through its link; the sprites cut from it don't.
        &mut |file, name| match file {
            Some((Some(path), _, _)) => dependencies.sheet(path),
            // In a zip, whose bytes the cache checks already.
            Some(_) => {}
            None => dependencies.sheet(&vanilla.join(name)),
        },
    );
    merged.extend(cut);
    let touched_dirs: BTreeSet<String> = files
        .keys()
        .chain(merged.keys())
        .flat_map(|f| {
            let parts: Vec<&str> = f.split('/').collect();
            (1..parts.len()).map(move |n| parts[..n].join("/"))
        })
        .collect();
    /// A zip entry to write: its pack, its name in the zip and where it goes.
    type Extract<'a> = (&'a crate::resource_source::ResourceSource, &'a str, PathBuf);
    fn mirror<'a>(
        rel: &str,
        vanilla: &Path,
        out: &Path,
        touched: &BTreeSet<String>,
        hidden: &BTreeSet<String>,
        files: &'a BTreeMap<String, (usize, Provided)>,
        merged: &BTreeMap<String, Vec<u8>>,
        filters: &[&Filter],
        dependencies: &mut cache::Dependencies,
        extract: &mut Vec<Extract<'a>>,
    ) -> io::Result<()> {
        let src = if rel.is_empty() {
            vanilla.to_path_buf()
        } else {
            vanilla.join(rel)
        };
        let dst = if rel.is_empty() {
            out.to_path_buf()
        } else {
            out.join(rel)
        };
        fs::create_dir_all(&dst)?;
        dependencies.directory(&src);
        let mut names: BTreeSet<String> = BTreeSet::new();
        if let Ok(entries) = fs::read_dir(&src) {
            names.extend(
                entries
                    .flatten()
                    .map(|e| e.file_name().to_string_lossy().into_owned()),
            );
        }
        let prefix = if rel.is_empty() {
            String::new()
        } else {
            format!("{rel}/")
        };
        // The files under this directory are one run of the sorted map: walking only that run
        // keeps a pack of tens of thousands of files in thousands of folders from being
        // scanned once per folder.
        for f in files
            .range(prefix.clone()..)
            .map_while(|(f, _)| f.strip_prefix(&prefix))
        {
            names.insert(f.split('/').next().unwrap_or("").to_owned());
        }
        // Sprites cut from a sheet are in `merged` only.
        for f in merged
            .range(prefix.clone()..)
            .map_while(|(f, _)| f.strip_prefix(&prefix))
        {
            names.insert(f.split('/').next().unwrap_or("").to_owned());
        }
        for name in names {
            let child = format!("{prefix}{name}");
            // Vanilla's files in one file: it describes vanilla's root, not this mirror.
            if hidden.contains(&child) || child == horizon_core::prepared_files::FILE_NAME {
                continue;
            }
            if let Some(bytes) = merged.get(&child) {
                let target = out.join(&child);
                // Where case doesn't matter this can be another name of a file linked just
                // before: writing through that link would change the pack's or vanilla's own.
                match fs::remove_file(&target) {
                    Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
                    _ => {}
                }
                fs::write(target, bytes)?;
            } else if let Some((_, (path, source, inner))) = files.get(&child) {
                let target = out.join(&child);
                match path {
                    Some(p) => link(p, &target)?,
                    // Inflated and written after the walk, on every thread.
                    None => extract.push((source, inner.as_str(), target)),
                }
            } else if filters.is_empty()
                && !touched.contains(&child)
                && vanilla.join(&child).is_dir()
                && junction(&vanilla.join(&child), &out.join(&child)).is_ok()
            {
                // Linked whole, like the unix symlink: no file in it is visited or copied.
            } else if touched.contains(&child)
                // Without a junction Windows cannot link a directory the way unix does (`link`
                // above), so an untouched one has to be mirrored: skipping it hid textures/font
                // and the title panorama from the overlay, and a font json that names those
                // sheets then failed to load (#1688).
                || (vanilla.join(&child).is_dir() && (cfg!(not(unix)) || !filters.is_empty()))
            {
                mirror(
                    &child,
                    vanilla,
                    out,
                    touched,
                    hidden,
                    files,
                    merged,
                    filters,
                    dependencies,
                    extract,
                )?;
            } else if filters.iter().any(|f| f.blocks(&child)) {
                // Hidden by a pack's filter.
            } else {
                #[cfg(not(unix))]
                if vanilla.join(&child).is_file() {
                    dependencies.file(&vanilla.join(&child));
                }
                link(&vanilla.join(&child), &out.join(&child))?;
            }
        }
        Ok(())
    }
    let mut extract = Vec::new();
    mirror(
        "",
        vanilla,
        out,
        &touched_dirs,
        &hidden,
        &files,
        &merged,
        &filters,
        dependencies,
        &mut extract,
    )?;
    // What the zips may unpack to, all threads together: a server's pack is a download the
    // player only accepts, and a gigabyte of zeros deflates to a megabyte, so without it a pack
    // at the download limit wrote hundreds of gigabytes here. Vanilla never unpacks a pack.
    let budget = std::sync::atomic::AtomicU64::new(unpack_budget(packs));
    // Inflating and writing a big pack's files one by one was most of a cold build; its
    // folders all exist by now.
    let extracted: io::Result<()> = crate::par::par_map(&extract, |(source, inner, target)| {
        let copied = fs::File::create(target).and_then(|file| {
            let mut file = io::BufWriter::new(file);
            source.copy_to(inner, &mut file, &budget)?;
            io::Write::flush(&mut file)
        });
        match copied {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == io::ErrorKind::FileTooLarge => Err(e),
            Err(e) => {
                log::warn!("Horizon: skipping unreadable pack entry {inner}: {e}");
                let _ = fs::remove_file(target);
                Ok(())
            }
        }
    })
    .into_iter()
    .collect();
    if extracted.is_err() {
        // What was unpacked before the budget ran out goes too, not only the marker.
        let _ = fs::remove_dir_all(out);
    }
    extracted
}
/// `SingleFile` with a `sprite`: the atlas holds the resource's pixels, and the resource's
/// `.mcmeta`, under the sprite's id. Every other sprite of the blocks and items atlases is its
/// texture's own id, and the loaders read a model's sprite from `textures/<sprite>.png`, so the
/// overlay gives a renamed sprite that file. ItemsAdder and Nexo packs name their models'
/// textures only through these renames (#14485).
///
/// A sprite gets its resource's file only when the whole source list, in order, ends on the
/// rename (`SpriteSourceList.list`: a later source of the same id replaces it), when the other
/// atlas, which reads the same file, lists it from that resource too or not at all, and when it
/// has no texture of its own. A texture that is there may be read as itself (another source's
/// resource, an unstitched or paletted sprite's input), so no alias ever replaces one; such a
/// sprite draws its own texture, as before aliases.
///
/// An `unstitch` region follows the same rules, but no file holds its pixels: they are cut from
/// its sheet and returned as PNGs by resource name, without a `.mcmeta`, as vanilla's
/// `Unstitcher.RegionInstance` gives its sprite no metadata (#29896). Block models also need
/// the generated PNG of each palette permutation. Track all inputs, including missing files,
/// so the disk overlay is rebuilt when a base texture or either palette changes.
fn add_atlas_sprites(
    vanilla: &crate::resource_source::ResourceSource,
    merged: &BTreeMap<String, Vec<u8>>,
    filters: &[&Filter],
    files: &mut BTreeMap<String, (usize, Provided)>,
    hidden: &mut BTreeSet<String>,
    sheet: &mut dyn FnMut(Option<&Provided>, &str),
) -> BTreeMap<String, Vec<u8>> {
    use crate::atlas_sources::{
        SharedTextures, SpriteOrigin, SpriteSource, decode, generate_within, list, list_textures,
        texture_path, texture_resource,
    };
    let png = |id: &str| {
        texture_path(Path::new(""), id, "textures")
            .to_string_lossy()
            .replace('\\', "/")
    };
    let [blocks, items] = ["blocks", "items"].map(|atlas| {
        merged
            .get(&format!("assets/minecraft/atlases/{atlas}.json"))
            .and_then(|bytes| decode(std::str::from_utf8(bytes).ok()?).ok())
            .unwrap_or_default()
    });
    let mut inputs = BTreeSet::new();
    let mut has_renames = false;
    for source in blocks.iter().chain(&items) {
        match source {
            SpriteSource::Single {
                resource,
                sprite: Some(sprite),
            } => has_renames |= sprite != resource,
            SpriteSource::Unstitch {
                resource, regions, ..
            } if !regions.is_empty() => {
                inputs.insert(texture_resource(resource, "textures"));
            }
            _ => {}
        }
    }
    // The item renderer already generates its own palette permutations.
    for source in &blocks {
        if let SpriteSource::PalettedPermutations {
            textures,
            palette_key,
            permutations,
            ..
        } = source
            && !textures.is_empty()
            && !permutations.is_empty()
        {
            inputs.extend(textures.iter().map(|id| texture_resource(id, "textures")));
            inputs.insert(texture_resource(palette_key, "textures/palettes"));
            inputs.extend(
                permutations
                    .values()
                    .map(|id| texture_resource(id, "textures/palettes")),
            );
        }
    }
    if !has_renames && inputs.is_empty() {
        return BTreeMap::new();
    }
    for name in inputs.iter().filter(|name| stays_inside(name)) {
        sheet(files.get(name).map(|(_, file)| file), name);
    }
    // The textures a source can list: the packs' and vanilla's the packs leave visible.
    let mut textures: Vec<String> = list_textures(vanilla)
        .into_iter()
        .filter(|id| {
            let name = png(id);
            !hidden.contains(&name) && !filters.iter().any(|f| f.blocks(&name))
        })
        .chain(files.keys().filter_map(|name| {
            let (namespace, rest) = name.strip_prefix("assets/")?.split_once('/')?;
            let path = rest.strip_prefix("textures/")?.strip_suffix(".png")?;
            Some(format!("{namespace}:{path}"))
        }))
        .collect();
    textures.sort();
    textures.dedup();
    // Keep only unambiguous origins when both atlases list the same sprite.
    let mut added: BTreeMap<String, Option<SpriteOrigin>> = BTreeMap::new();
    for (is_block, sources) in [(true, &blocks), (false, &items)] {
        for (sprite, origin) in list(sources, &textures, &mut crate::atlas_sources::unasked) {
            let from = match origin {
                SpriteOrigin::File(ref resource) if *resource != sprite => Some(origin),
                SpriteOrigin::Region { .. } => Some(origin),
                SpriteOrigin::Paletted { .. } if is_block || added.contains_key(&sprite) => {
                    Some(origin)
                }
                _ => None,
            };
            added
                .entry(sprite)
                .and_modify(|seen| {
                    if *seen != from {
                        *seen = None;
                    }
                })
                .or_insert(from);
        }
    }
    let mut renames = Vec::new();
    let mut generated = Vec::new();
    for (sprite, origin) in added {
        if textures.binary_search(&sprite).is_ok() {
            continue;
        }
        match origin {
            Some(SpriteOrigin::File(resource)) => renames.push((png(&resource), png(&sprite))),
            Some(origin) => generated.push((origin, png(&sprite))),
            None => {}
        }
    }
    let mut cut = BTreeMap::new();
    {
        let sheets = SharedTextures::new(|name: &str| {
            let bytes = match files.get(name) {
                Some((_, (_, source, inner))) => source.read(inner),
                None if filters.iter().any(|f| f.blocks(name)) => return None,
                None => vanilla.read(name),
            };
            crate::hud::decode_bytes(&bytes.ok()?).ok()
        });
        let load = |id: &str, directory: &str| sheets.get(&texture_resource(id, directory));
        let mut left = MAX_CUT_BYTES;
        for (origin, to) in generated {
            if !stays_inside(&to) {
                continue;
            }
            let Some(image) = generate_within(&origin, &load, left) else {
                continue;
            };
            left -= image.2.len();
            if let Some(bytes) = encode_png(&image) {
                cut.insert(to, bytes);
            }
        }
    }
    // Each resource is the file the packs give, never another rename's sprite.
    let mut found = Vec::new();
    for (from, to) in renames {
        // `texture_path` names an id that would leave the root as a file that is never there.
        if !stays_inside(&from) || !stays_inside(&to) {
            continue;
        }
        let from_meta = format!("{from}.mcmeta");
        // A pack's texture with its own `.mcmeta`, or vanilla's below every pack.
        let (file, meta) = match files.get(&from) {
            Some(file) => (file.clone(), files.get(&from_meta).cloned()),
            None => {
                if !vanilla.contains(&from) || filters.iter().any(|f| f.blocks(&from)) {
                    continue;
                }
                let meta = files.get(&from_meta).cloned().or_else(|| {
                    (vanilla.contains(&from_meta) && !filters.iter().any(|f| f.blocks(&from_meta)))
                        .then(|| (0, (None, vanilla.clone(), from_meta.clone())))
                });
                ((0, (None, vanilla.clone(), from.clone())), meta)
            }
        };
        found.push((to, file, meta));
    }
    for (to, file, meta) in found {
        let to_meta = format!("{to}.mcmeta");
        // A name ending in `_n` or `_s` was hidden as a map its colour texture's pack lacks.
        hidden.remove(&to);
        files.insert(to, file);
        match meta {
            Some(meta) => {
                hidden.remove(&to_meta);
                files.insert(to_meta, meta);
            }
            None => {
                files.remove(&to_meta);
                hidden.insert(to_meta);
            }
        }
    }
    for to in cut.keys() {
        let to_meta = format!("{to}.mcmeta");
        hidden.remove(to);
        files.remove(&to_meta);
        hidden.insert(to_meta);
    }
    cut
}
/// Limit the combined pixels of generated regions and palette permutations.
const MAX_CUT_BYTES: usize = 512 << 20;

fn encode_png((width, height, pixels): &crate::atlas_sources::Image) -> Option<Vec<u8>> {
    let mut bytes = Vec::new();
    let mut encoder = png::Encoder::new(&mut bytes, *width, *height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    encoder.write_header().ok()?.write_image_data(pixels).ok()?;
    Some(bytes)
}
/// The most the zip packs in `packs` may unpack to in one overlay: 16 times their size on disk
/// (real packs are mostly PNGs and JSON, a few times smaller zipped at most), at least 64 MiB
/// for a small pack of text, and never past 8 GiB.
fn unpack_budget(packs: &[Pack]) -> u64 {
    packs
        .iter()
        .filter_map(|p| match &p.source {
            Source::Zip(z) => fs::metadata(z).ok().map(|m| m.len()),
            // Open resource layers need not have a filesystem archive. They
            // share the absolute ceiling, not a guessed compressed size.
            Source::Opened(_) => Some(8 << 30),
            Source::Dir(_) => None,
        })
        .sum::<u64>()
        .saturating_mul(16)
        .clamp(64 << 20, 8 << 30)
}

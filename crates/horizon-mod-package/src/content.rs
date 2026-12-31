//! A content mod's `assets/` and `data/` (API 0.2, docs/modpacks.md): the
//! files it adds to the game's resource tree, and the blocks, items, mob
//! effects, entity types, menu types and processing machines it declares in
//! `data/<id>/horizon/{block,item,mob_effect,entity_type,menu,machine}/`.
//!
//! Content is data, not code: nothing here executes. What a mod
//! may add is fenced instead. Its own namespaces (its id and the ones its
//! manifest lists), plus additions to vanilla tags, to the convention
//! tags (`c`, which NeoForge and Fabric mods share), to the villagers'
//! work-block tags (`horizon:villager_secondary_poi/<job>`) and to the
//! golem-head tag (`horizon:golem_heads`). Paths are plain, files
//! and totals are capped, vanilla ids cannot be redefined, and no two mods
//! share a namespace ([`clash`]).
use crate::manifest::Manifest;
pub use horizon_core::arm_pose::ArmPose;
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    io::Read,
    path::{Path, PathBuf},
};

/// Content files per mod, bytes per file and bytes per mod. A big decoration mod carries
/// more than 65,536 files (about 87,000 in about 200 MiB), so the file count is
/// 2^18 and the bytes stay what bounds a mod. `MAX_FILE`/`MAX_TOTAL` remain the
/// primary byte-size guards; `HORIZON_MAX_CONTENT_FILES` overrides [`MAX_FILES`]
/// when set to a positive integer.
pub const MAX_FILES: usize = 1 << 18;
/// Environment override for the content-file cap. Parsed as a positive integer.
/// Invalid or zero values fall back to [`MAX_FILES`].
pub const MAX_FILES_ENV: &str = "HORIZON_MAX_CONTENT_FILES";
pub const MAX_FILE: u64 = 16 << 20;
pub const MAX_TOTAL: u64 = 512 << 20;

/// Returns the active content-file cap.
///
/// Default is [`MAX_FILES`]. `HORIZON_MAX_CONTENT_FILES` overrides it when set to a
/// positive integer; invalid values fall back to the default.
pub fn max_files() -> usize {
    parse_max_files(std::env::var(MAX_FILES_ENV).ok().as_deref())
}

fn parse_max_files(value: Option<&str>) -> usize {
    value
        .and_then(|v| v.parse::<usize>().ok())
        .filter(|v| *v > 0)
        .unwrap_or(MAX_FILES)
}

/// Why the game would refuse a content file for what it is, not where it lies
/// ([`check_path`]): an executable, by its extension or its first bytes (a `#!`
/// script, an ELF, Mach-O, PE or wasm binary). A tool that writes content,
/// such as a port of a Java mod, leaves such a file out; the game refuses the
/// whole mod for one.
pub fn check_bytes(name: &str, bytes: &[u8]) -> Result<(), String> {
    crate::manifest::check_file(name, 0o100_644, || Ok(bytes)).map_err(|e| e.to_string())
}

/// Checks a content path: `assets/` or `data/`, then `/`-separated parts of
/// `[a-z0-9_.-]`, none of them `.` or `..` and none ending in `.` (vanilla's
/// resource-location characters, so the path means the same on every OS: Windows
/// drops a trailing dot). No part is a Windows device name or over 255 bytes either.
pub fn check_path(name: &str) -> Result<(), String> {
    let bad = || format!("{name:?} is not a plain assets/ or data/ path");
    let mut parts = name.split('/');
    if !matches!(parts.next(), Some("assets" | "data")) {
        return Err(bad());
    }
    let mut count = 0;
    for part in parts {
        count += 1;
        let chars_ok = part
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"_.-".contains(&b));
        if part.is_empty() || part.ends_with('.') || !chars_ok {
            return Err(bad());
        }
        if let Some(why) = crate::manifest::part_problem(part) {
            return Err(format!("{name:?}: {why}; rename it"));
        }
    }
    // assets/<namespace>/<file> at least.
    if count < 2 {
        return Err(bad());
    }
    Ok(())
}

/// The shared resource namespace fence for folders and native archives.
pub(crate) fn check_namespace(name: &str, manifest: &Manifest) -> Result<(), String> {
    let mut parts = name.splitn(3, '/');
    let (top, namespace, rest) = (
        parts.next().unwrap_or(""),
        parts.next().unwrap_or(""),
        parts.next().unwrap_or(""),
    );
    let id = manifest.id.as_str();
    let own = namespace == id;
    let owned = own || manifest.namespaces.iter().any(|n| n == namespace);
    // Vanilla's own files stay vanilla's; a mod may only add to its
    // tags and atlases, and to the convention tags mods share.
    let shared = matches!(namespace, "minecraft" | "c");
    let atlas = top == "assets" && namespace == "minecraft" && rest.starts_with("atlases/");
    // A vanilla item's model definition (`assets/minecraft/items/<item>.json`, one flat file per item): the
    // way to change how a vanilla item is drawn (use and eating animations, per-state models). The models
    // and textures it names may be the mod's own or vanilla's; the check does not restrict them.
    let item_definition = top == "assets"
        && namespace == "minecraft"
        && rest
            .strip_prefix("items/")
            .and_then(|file| file.strip_suffix(".json"))
            .is_some_and(|item| {
                !item.is_empty()
                    && item
                        .bytes()
                        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
            });
    // The blocks each job's villagers also work at, which the villager brain reads: one
    // `<job>.json` per job, nothing deeper; the rest of the `horizon` namespace stays the game's.
    let villager_poi = top == "data"
        && namespace == "horizon"
        && rest
            .strip_prefix("tags/block/villager_secondary_poi/")
            .and_then(|file| file.strip_suffix(".json"))
            .is_some_and(|job| {
                !job.is_empty()
                    && job
                        .bytes()
                        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
            });
    let golem_heads =
        top == "data" && namespace == "horizon" && rest == "tags/block/golem_heads.json";
    let allowed = owned
        || (top == "data" && shared && rest.starts_with("tags/"))
        || atlas
        || item_definition
        || villager_poi
        || golem_heads;
    if !allowed {
        return Err(format!(
            "{name}: a mod adds files in its own namespaces ({top}/{id}/ and those listed in namespaces), to vanilla and convention (c) tags, to the villagers' work-block tags (data/horizon/tags/block/villager_secondary_poi/<job>.json, <job> of [a-z0-9_]), to the golem-head tag (data/horizon/tags/block/golem_heads.json), to vanilla's atlases, or to a vanilla item's model definition (assets/minecraft/items/<item>.json)"
        ));
    }

    Ok(())
}

/// A vanilla identifier, `minecraft:path`.
/// `Identifier.isValidNamespace` and `isValidPath` on an id with both parts
/// given: `[a-z0-9_.-]`, and `/` in the path too.
pub fn namespaced_id(id: &str) -> bool {
    let ok = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit() || b"_.-".contains(&b);
    id.split_once(':').is_some_and(|(namespace, path)| {
        !namespace.is_empty()
            && !path.is_empty()
            && namespace.bytes().all(ok)
            && path.bytes().all(|b| ok(b) || b == b'/')
    })
}

fn vanilla_id(id: &str) -> bool {
    id.strip_prefix("minecraft:").is_some_and(|path| {
        !path.is_empty()
            && path
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"_./-".contains(&b))
    })
}

pub mod entity_sounds;
mod entity_type;
mod fluid_interactions;
pub mod references;
pub use entity_type::EntityType;
pub use fluid_interactions::{FluidContact, FluidInteraction};

include!("content/blocks.rs");
include!("content/types.rs");
include!("content/validate.rs");

#[derive(Debug, Clone)]
enum Source {
    Dir(PathBuf),
    #[cfg(not(target_arch = "wasm32"))]
    Zip(PathBuf),
    /// No files: content a native mod declares in code.
    Code,
}

/// A mod's content: its files and declarations.
#[derive(Debug)]
pub struct Content {
    source: Source,
    /// Every content file (`assets/...`, `data/...`), sorted.
    pub files: Vec<String>,
    pub blocks: Vec<Block>,
    /// Package-relative declaration file path (`data/<ns>/horizon/block/<path>.json`)
    /// for each file-declared block, keyed by block id. Code-declared blocks have none.
    pub block_files: BTreeMap<String, String>,
    pub items: Vec<Item>,
    /// The vanilla block each block file's `without_mod` names, by the mod block's id: what a
    /// world reads it as when the mod is not loaded.
    pub blocks_without_mod: BTreeMap<String, String>,
    /// [`Content::blocks_without_mod`] for item files, by the mod item's id.
    pub items_without_mod: BTreeMap<String, String>,
    pub effects: Vec<MobEffect>,
    /// Its potions, by id.
    pub potions: Vec<Potion>,
    /// Its creative inventory tabs, by id.
    pub creative_tabs: Vec<CreativeTab>,
    /// How its fluids look, by id.
    pub fluids: Vec<FluidLook>,
    /// What fluids make of what they touch, in file order.
    pub fluid_interactions: Vec<FluidInteraction>,
    pub entity_types: Vec<EntityType>,
    /// Block entity types declared by native code, not content files.
    pub block_entity_types: Vec<BlockEntityType>,
    pub menu_types: Vec<MenuType>,
    /// Processing machines its recipes run, by id.
    pub machines: Vec<Machine>,
    /// Entity-context shapes it gives vanilla blocks, from its files and its code.
    pub vanilla_shapes: Vec<VanillaBlockShapes>,
    /// The namespaces it owns: the mod id, then the manifest's `namespaces`.
    pub namespaces: Vec<String>,
}

/// Reads a mod's content files ([`Content::reader`]).
pub enum FileReader<'a> {
    Dir(&'a Path),
    #[cfg(not(target_arch = "wasm32"))]
    Zip(Box<zip::ZipArchive<std::fs::File>>),
}
impl FileReader<'_> {
    /// One content file's bytes.
    pub fn read(&mut self, name: &str) -> Result<Vec<u8>, String> {
        check_path(name)?;
        let reader: Box<dyn Read + '_> = match self {
            Self::Dir(root) => {
                Box::new(std::fs::File::open(root.join(name)).map_err(|e| format!("{name}: {e}"))?)
            }
            #[cfg(not(target_arch = "wasm32"))]
            Self::Zip(zip) => Box::new(zip.by_name(name).map_err(|e| format!("{name}: {e}"))?),
        };
        let mut out = Vec::new();
        reader
            .take(MAX_FILE + 1)
            .read_to_end(&mut out)
            .map_err(|e| format!("{name}: {e}"))?;
        if out.len() as u64 > MAX_FILE {
            return Err(format!("{name} is over {} MiB", MAX_FILE >> 20));
        }
        Ok(out)
    }
    /// A content file's path on disk, checked as [`read`](Self::read) checks it (the name,
    /// the size), for a caller that copies it without reading it; `None` in an archive.
    pub fn path(&self, name: &str) -> Result<Option<std::path::PathBuf>, String> {
        check_path(name)?;
        let root = match self {
            Self::Dir(root) => root,
            #[cfg(not(target_arch = "wasm32"))]
            Self::Zip(_) => return Ok(None),
        };
        let path = root.join(name);
        let len = std::fs::metadata(&path)
            .map_err(|e| format!("{name}: {e}"))?
            .len();
        if len > MAX_FILE {
            return Err(format!("{name} is over {} MiB", MAX_FILE >> 20));
        }
        Ok(Some(path))
    }
}

/// Why two content mods cannot be on together: a namespace both own (one's
/// id or listed namespace is the other's), which would mix their files.
/// `a` and `b` are (mod id, owned namespaces).
pub fn clash(a: (&str, &[String]), b: (&str, &[String])) -> Option<String> {
    let shared = a.1.iter().find(|ns| b.1.contains(ns))?;
    Some(format!(
        "mods {} and {} both use the namespace {shared}; turn one of them off",
        a.0, b.0
    ))
}

impl Content {
    /// The content of the mod at `path` (a `.hmod` or a mod folder).
    pub fn read(path: &Path, manifest: &Manifest) -> Result<Content, String> {
        Self::read_declaring(path, manifest, &[])
    }
    /// [`Content::read`] for a mod whose native code also declares items (`native_items`):
    /// a file's `crafting_remainder` may name one of those `declared` ids, which are not in the
    /// files.
    pub fn read_declaring(
        path: &Path,
        manifest: &Manifest,
        declared: &[String],
    ) -> Result<Content, String> {
        let (source, sized) = if path.is_dir() {
            (Source::Dir(path.to_owned()), folder_files(path)?)
        } else {
            #[cfg(target_arch = "wasm32")]
            return Err("archive I/O is unavailable on wasm32".into());
            #[cfg(not(target_arch = "wasm32"))]
            {
                let mut zip = open_zip(path)?;
                let mut out = Vec::new();
                for i in 0..zip.len() {
                    let entry = zip.by_index_raw(i).map_err(|e| e.to_string())?;
                    let name = entry.name().map_err(|e| e.to_string())?.into_owned();
                    // As `Package::read_zip`: the loader reads `\` as `/`, so no entry may
                    // name a path these checks would read differently.
                    let bare = name.strip_suffix('/').unwrap_or(&name);
                    if let Some(why) = crate::manifest::path_problem(bare) {
                        return Err(format!("invalid package path: {name:?}: {why}; rename it"));
                    }
                    if (name.starts_with("assets/") || name.starts_with("data/")) && !entry.is_dir()
                    {
                        out.push((name.to_owned(), entry.size()));
                    }
                }
                (Source::Zip(path.to_owned()), out)
            }
        };
        let mut files = Vec::with_capacity(sized.len());
        let mut total = 0u64;
        for (name, size) in sized {
            check_path(&name)?;
            if size > MAX_FILE {
                return Err(format!("{name} is over {} MiB", MAX_FILE >> 20));
            }
            total += size;
            files.push(name);
        }
        let max_files = max_files();
        if files.len() > max_files {
            return Err(format!("more than {max_files} content files"));
        }
        if total > MAX_TOTAL {
            return Err(format!("content is over {} MiB", MAX_TOTAL >> 20));
        }
        files.sort();
        files.dedup();
        let mut content = Content {
            source,
            files,
            blocks: Vec::new(),
            block_files: BTreeMap::new(),
            items: Vec::new(),
            blocks_without_mod: BTreeMap::new(),
            items_without_mod: BTreeMap::new(),
            effects: Vec::new(),
            potions: Vec::new(),
            creative_tabs: Vec::new(),
            fluids: Vec::new(),
            fluid_interactions: Vec::new(),
            entity_types: Vec::new(),
            block_entity_types: Vec::new(),
            menu_types: Vec::new(),
            machines: Vec::new(),
            vanilla_shapes: Vec::new(),
            namespaces: manifest.owned_namespaces().map(str::to_owned).collect(),
        };
        content.check(manifest, declared)?;
        Ok(content)
    }

    /// Content with no files, for native declarations in `namespace`
    /// ([`Content::declare`]).
    pub fn declared(namespace: &str) -> Content {
        Content {
            source: Source::Code,
            files: Vec::new(),
            blocks: Vec::new(),
            block_files: BTreeMap::new(),
            items: Vec::new(),
            blocks_without_mod: BTreeMap::new(),
            items_without_mod: BTreeMap::new(),
            effects: Vec::new(),
            potions: Vec::new(),
            creative_tabs: Vec::new(),
            fluids: Vec::new(),
            fluid_interactions: Vec::new(),
            entity_types: Vec::new(),
            block_entity_types: Vec::new(),
            menu_types: Vec::new(),
            machines: Vec::new(),
            vanilla_shapes: Vec::new(),
            namespaces: vec![namespace.to_owned()],
        }
    }

    /// Adds the vanilla block shapes a mod's code declares (`vanilla_block_shapes`), checked
    /// as declaration files are. All or nothing: on an error nothing is added.
    pub fn declare_vanilla_shapes(&mut self, shapes: &[VanillaBlockShapes]) -> Result<(), String> {
        for shape in shapes {
            shape.check()?;
        }
        self.vanilla_shapes.extend_from_slice(shapes);
        Ok(())
    }

    /// Adds blocks and items a native mod declares in code (`native_blocks`,
    /// `native_items`), checked as declaration files are: ids in any of this
    /// mod's owned namespaces (its id and manifest `namespaces`) and declared once
    /// with what it already has, a vanilla template, a crafting remainder
    /// that is vanilla or this mod's. All or nothing: on an error nothing is
    /// added.
    pub fn declare(&mut self, blocks: &[Block], items: &[Item]) -> Result<(), String> {
        let mut ids: BTreeSet<&str> = self
            .blocks
            .iter()
            .map(|b| b.id.as_str())
            .chain(self.items.iter().map(|i| i.id.as_str()))
            .collect();
        let mut item_ids: BTreeSet<&str> = self
            .blocks
            .iter()
            .filter(|b| b.item)
            .map(|b| b.id.as_str())
            .chain(self.items.iter().map(|i| i.id.as_str()))
            .collect();
        let in_own = |id: &str| {
            namespaced_id(id)
                && id
                    .split_once(':')
                    .is_some_and(|(ns, _)| self.namespaces.iter().any(|owned| owned == ns))
        };
        for block in blocks {
            let id = block.id.as_str();
            if !in_own(id) {
                return Err(format!(
                    "block {id:?} is not an id in owned namespaces {:?}",
                    self.namespaces
                ));
            }
            check_block(block).map_err(|e| format!("block {id}: {e}"))?;
            if !ids.insert(id) {
                return Err(format!("block {id} is declared twice"));
            }
            if block.item {
                item_ids.insert(id);
            }
        }
        let all: Vec<&Block> = self.blocks.iter().chain(blocks).collect();
        check_growing_plant_pairs(&all, &self.namespaces)?;
        check_wall_pairs(&all)?;
        for item in items {
            let id = item.id.as_str();
            if !in_own(id) {
                return Err(format!(
                    "item {id:?} is not an id in owned namespaces {:?}",
                    self.namespaces
                ));
            }
            check_item(item).map_err(|e| format!("item {id}: {e}"))?;
            if !item_ids.insert(id) {
                return Err(format!(
                    "item {id} is declared twice, or is also a block's item"
                ));
            }
        }
        for item in items {
            if let Some(rest) = &item.crafting_remainder
                && (rest == "minecraft:air"
                    || !vanilla_id(rest) && !item_ids.contains(rest.as_str()))
            {
                return Err(format!(
                    "item {}: crafting_remainder {rest:?} is not a vanilla item (minecraft:...) or one of this mod's",
                    item.id
                ));
            }
        }
        self.blocks.extend_from_slice(blocks);
        self.items.extend_from_slice(items);
        Ok(())
    }

    /// Where the files are read from: the mod's folder or its `.hmod`.
    pub fn source(&self) -> &Path {
        match &self.source {
            Source::Dir(path) => path,
            #[cfg(not(target_arch = "wasm32"))]
            Source::Zip(path) => path,
            Source::Code => Path::new(""),
        }
    }

    /// No files: a mod with code only.
    pub fn is_empty(&self) -> bool {
        self.files.is_empty()
    }

    /// The refusal of a `side = "server"` or `side = "both_optional"` package whose files declare
    /// registry content (`data/<owned namespace>/horizon/`), naming the mod and the first such
    /// file: every client must have that content. Assets and data vanilla syncs itself (recipes,
    /// loot, tags) are allowed. None for a package of any other side.
    pub fn server_only_refusal(&self, manifest: &Manifest) -> Option<String> {
        let label = match manifest.side {
            crate::manifest::Side::Server => "server",
            crate::manifest::Side::BothOptional => "both_optional",
            _ => return None,
        };
        let name = self.files.iter().find(|name| {
            let mut parts = name.splitn(3, '/');
            let (top, namespace, rest) = (parts.next(), parts.next(), parts.next());
            top == Some("data")
                && rest.is_some_and(|rest| rest.starts_with("horizon/"))
                && manifest
                    .owned_namespaces()
                    .any(|owned| Some(owned) == namespace)
        })?;
        Some(format!(
            "{}: a side = \"{label}\" mod carries {name}, which every client must have; \
             declare side = \"both\"",
            manifest.id
        ))
    }

    /// Package-relative declaration file path for a file-declared block, if any.
    pub fn block_file(&self, id: &str) -> Option<&str> {
        self.block_files.get(id).map(String::as_str)
    }

    /// One content file's bytes.
    pub fn file(&self, name: &str) -> Result<Vec<u8>, String> {
        self.reader()?.read(name)
    }

    /// A reader of its content files. A packaged mod's archive is opened
    /// once for all of them (opening it reads its whole index).
    pub fn reader(&self) -> Result<FileReader<'_>, String> {
        reader_of(&self.source)
    }
}

fn reader_of(source: &Source) -> Result<FileReader<'_>, String> {
    Ok(match source {
        Source::Dir(root) => FileReader::Dir(root),
        #[cfg(not(target_arch = "wasm32"))]
        Source::Zip(path) => FileReader::Zip(Box::new(open_zip(path)?)),
        Source::Code => FileReader::Dir(Path::new("")),
    })
}

#[cfg(not(target_arch = "wasm32"))]
fn open_zip(path: &Path) -> Result<zip::ZipArchive<std::fs::File>, String> {
    let file = std::fs::File::open(path).map_err(|e| e.to_string())?;
    zip::ZipArchive::new(file).map_err(|e| e.to_string())
}

/// Files under `dir`, relative to `root` with `/` separators. Symbolic links
/// are not followed: a mod folder holds its own files.
pub(crate) fn folder_files(root: &Path) -> Result<Vec<(String, u64)>, String> {
    let mut out = Vec::new();
    let max_files = max_files();
    for top in ["assets", "data"] {
        walk(root, &root.join(top), &mut out, max_files)?;
    }
    Ok(out)
}

fn walk(
    root: &Path,
    dir: &Path,
    out: &mut Vec<(String, u64)>,
    max_files: usize,
) -> Result<(), String> {
    match std::fs::symlink_metadata(dir) {
        Ok(m) if !m.is_dir() => {
            return Err(format!(
                "{}: unsupported file type in a content mod",
                dir.display()
            ));
        }
        Ok(_) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(format!("{}: {e}", dir.display())),
    }
    let read = std::fs::read_dir(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    for entry in read {
        let path = entry.map_err(|e| e.to_string())?.path();
        let meta = std::fs::symlink_metadata(&path).map_err(|e| e.to_string())?;
        if meta.is_dir() {
            walk(root, &path, out, max_files)?;
        } else if meta.is_file() {
            let rel = path.strip_prefix(root).map_err(|e| e.to_string())?;
            let parts: Option<Vec<&str>> = rel.iter().map(|p| p.to_str()).collect();
            let name = parts.ok_or_else(|| format!("{} is not UTF-8", rel.display()))?;
            out.push((name.join("/"), meta.len()));
        } else {
            return Err(format!(
                "{}: unsupported file type in a content mod",
                path.display()
            ));
        }
        if out.len() > max_files {
            return Err(format!("more than {max_files} content files"));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod large_content_tests;

#[cfg(test)]
mod waterlogged_tests;

#[cfg(test)]
mod context_shape_tests;

#[cfg(test)]
#[path = "fluid_wire_tests.rs"]
mod fluid_wire_tests;

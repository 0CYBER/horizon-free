//! Open resource layers, shared by asset packs and passive mod data.
//! Archive layers retain one reader and never materialize their entries.
//! Diverges from upstream: asset and passive jar-data layers share this source.
#[cfg(not(target_arch = "wasm32"))]
use crate::zip::Zip;
mod directory;
use std::{
    borrow::Cow,
    collections::{BTreeMap, BTreeSet, HashMap},
    fs,
    hash::{DefaultHasher, Hash, Hasher},
    io,
    path::{Path, PathBuf},
    sync::{Arc, OnceLock},
};

/// File identity/change stamps for resource-cache keys, following symlinks.
pub(crate) fn metadata_fingerprint(metadata: &fs::Metadata) -> io::Result<u64> {
    let mut hash = DefaultHasher::new();
    metadata.len().hash(&mut hash);
    metadata.modified()?.hash(&mut hash);
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        (
            metadata.dev(),
            metadata.ino(),
            metadata.ctime(),
            metadata.ctime_nsec(),
        )
            .hash(&mut hash);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        metadata.creation_time().hash(&mut hash);
    }
    Ok(hash.finish())
}

fn head(bytes: &[u8], max: u64) -> Vec<u8> {
    bytes[..bytes.len().min(usize::try_from(max).unwrap_or(usize::MAX))].to_vec()
}

fn copy_resource_bytes(
    bytes: &[u8],
    out: &mut impl io::Write,
    budget: &std::sync::atomic::AtomicU64,
) -> io::Result<()> {
    use std::sync::atomic::Ordering;
    let mut left = budget.load(Ordering::Relaxed);
    loop {
        let next = left.checked_sub(bytes.len() as u64).ok_or_else(|| {
            io::Error::new(io::ErrorKind::FileTooLarge, "pack exceeds unpack budget")
        })?;
        match budget.compare_exchange_weak(left, next, Ordering::Relaxed, Ordering::Relaxed) {
            Ok(_) => break,
            Err(current) => left = current,
        }
    }
    out.write_all(bytes)
}

/// Whatever a source must keep alive for as long as any reader holds it (a lock).
/// Shared, so a subdirectory of a guarded folder keeps the same guard.
type Guard = Option<Arc<dyn std::any::Any + Send + Sync>>;

enum Storage {
    /// A folder, and what its owner keeps alive while it is read.
    Directory(PathBuf, Guard),
    #[cfg(not(target_arch = "wasm32"))]
    Archive(Zip),
    Prefix {
        source: ResourceSource,
        prefix: String,
    },
    /// Resolved files, optional shadowed lower-pack copies for files overridden
    /// across multiple packs in this index (lowest priority first), optional
    /// unmerged top-pack raw copies when `files` holds synthesized merged bytes,
    /// names whose underlay copy is blocked by a pack filter, and the layer
    /// they were resolved over: what a file the index replaces shadows.
    Index {
        files: BTreeMap<String, Resource>,
        shadowed: BTreeMap<String, Vec<Resource>>,
        unmerged: BTreeMap<String, Resource>,
        blocks_underlay: BTreeSet<String>,
        underlay: Option<ResourceSource>,
    },
    /// `OverlayedPackResources`: a pack's base with its active overlay
    /// folders, searched from the last overlay down to the base.
    Overlaid(Vec<ResourceSource>),
}

/// A winning resource keeps its source alive; merged resources keep only their
/// derived bytes, or their layers until the first read ([`Resource::merged`]).
/// Reading an archive entry remains lazy after pack resolution.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Resource(ResourceStorage, Option<Arc<str>>);
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum ResourceStorage {
    File {
        source: ResourceSource,
        name: String,
    },
    Bytes(Arc<[u8]>),
    Merged(Arc<Merged>),
}

/// Layers merged when the file is first read, and once for every clone.
struct Merged {
    layers: Vec<Resource>,
    merge: fn(&[Vec<u8>]) -> Option<Vec<u8>>,
    bytes: OnceLock<Option<Vec<u8>>>,
}
impl Merged {
    fn bytes(&self) -> io::Result<&[u8]> {
        self.bytes
            .get_or_init(|| {
                let layers: Vec<_> = self.layers.iter().filter_map(|l| l.read().ok()).collect();
                (self.merge)(&layers)
            })
            .as_deref()
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "unmergeable layers"))
    }
}
impl std::fmt::Debug for Merged {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("Merged").field(&self.layers).finish()
    }
}
/// The same merge of one pack resolution, as a source's equality is its generation.
impl PartialEq for Merged {
    fn eq(&self, other: &Self) -> bool {
        std::ptr::eq(self, other)
    }
}
impl Eq for Merged {}
impl Hash for Merged {
    fn hash<H: Hasher>(&self, state: &mut H) {
        std::ptr::hash(self, state);
    }
}

impl Resource {
    fn fingerprint(&self, archives: &mut HashMap<usize, u64>) -> Option<u64> {
        match &self.0 {
            ResourceStorage::File { source, name } => source.file_fingerprint(name, archives),
            ResourceStorage::Bytes(bytes) => {
                let mut hash = DefaultHasher::new();
                bytes.hash(&mut hash);
                Some(hash.finish())
            }
            // What the bytes derive from, so that a fingerprint merges nothing.
            ResourceStorage::Merged(merged) => {
                let mut hash = DefaultHasher::new();
                for layer in &merged.layers {
                    layer.fingerprint(archives)?.hash(&mut hash);
                }
                Some(hash.finish())
            }
        }
    }

    pub fn file(source: ResourceSource, name: String) -> Self {
        Self(ResourceStorage::File { source, name }, None)
    }
    /// Names the mod this file belongs to ([`ResourceSource::owner_of`]).
    pub fn owned_by(mut self, id: Arc<str>) -> Self {
        self.1 = Some(id);
        self
    }
    pub fn bytes(bytes: Vec<u8>) -> Self {
        Self(ResourceStorage::Bytes(bytes.into()), None)
    }
    /// `merge` of `layers` (bottom first, unreadable ones left out), done when the file is first
    /// read. For files that are many and mostly unread, such as languages.
    pub fn merged(layers: Vec<Self>, merge: fn(&[Vec<u8>]) -> Option<Vec<u8>>) -> Self {
        let merged = Merged {
            layers,
            merge,
            bytes: OnceLock::new(),
        };
        Self(ResourceStorage::Merged(Arc::new(merged)), None)
    }
    pub fn owner(&self) -> Option<&str> {
        self.1.as_deref()
    }
    /// The same file, of the same mod, with other contents.
    pub fn with_bytes(&self, bytes: Vec<u8>) -> Self {
        Self(ResourceStorage::Bytes(bytes.into()), self.1.clone())
    }
    pub fn read(&self) -> io::Result<Vec<u8>> {
        match &self.0 {
            ResourceStorage::File { source, name } => source.read(name),
            ResourceStorage::Bytes(bytes) => Ok(bytes.to_vec()),
            ResourceStorage::Merged(merged) => merged.bytes().map(<[u8]>::to_vec),
        }
    }
    /// Read only when the complete resource fits `max` bytes.
    pub fn read_limited(&self, max: u64) -> io::Result<Vec<u8>> {
        self.read_limited_cow(max).map(Cow::into_owned)
    }
    fn read_limited_cow(&self, max: u64) -> io::Result<Cow<'_, [u8]>> {
        let bytes: &[u8] = match &self.0 {
            ResourceStorage::File { source, name } => return source.read_limited_cow(name, max),
            ResourceStorage::Bytes(bytes) => bytes,
            ResourceStorage::Merged(merged) => merged.bytes()?,
        };
        if bytes.len() as u64 > max {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "resource exceeds the size limit",
            ));
        }
        Ok(Cow::Borrowed(bytes))
    }
}

/// A folder or an open zip/jar, with the same relative-name lookup and listing.
/// Clones share the open archive; construct a new source for a resource reload.
/// Equality and hashing identify that generation, rather than comparing file contents.
#[derive(Clone)]
pub struct ResourceSource(Arc<Storage>);
impl PartialEq for ResourceSource {
    fn eq(&self, other: &Self) -> bool {
        self.same_generation(other)
    }
}
impl Eq for ResourceSource {}
impl Hash for ResourceSource {
    fn hash<H: Hasher>(&self, state: &mut H) {
        Arc::as_ptr(&self.0).hash(state);
    }
}
impl std::fmt::Debug for ResourceSource {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let kind = match self.0.as_ref() {
            Storage::Directory(..) => "Directory",
            #[cfg(not(target_arch = "wasm32"))]
            Storage::Archive(_) => "Archive",
            Storage::Prefix { .. } => "Prefix",
            Storage::Index { .. } => "Index",
            Storage::Overlaid(_) => "Overlaid",
        };
        f.debug_tuple("ResourceSource").field(&kind).finish()
    }
}

/// The first pack that prevents leaf culling, in resource stack order.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum LeafCullingSupport {
    Compatible,
    Blocked {
        pack: Arc<str>,
        reason: LeafOverride,
    },
}

impl LeafCullingSupport {
    pub fn blocked(&self) -> bool {
        matches!(self, Self::Blocked { .. })
    }
}

/// What the pack changes, or why inspection failed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum LeafOverride {
    Model,
    Texture,
    Filter,
    ConnectedTextures,
    Unreadable,
}

/// Prepared registry tables, resource reads and disposable loader caches have
/// separate locations. Archive resources never acquire a filesystem pathname.
#[derive(Clone, Debug)]
pub struct ResourceRoot(Arc<Root>);
#[derive(Clone, Debug)]
struct Root {
    prepared: PathBuf,
    cache: PathBuf,
    source: ResourceSource,
    data: ResourceSource,
    data_changes: ResourceSource,
    block_source: Option<ResourceSource>,
    runtime_block_sprites: Vec<String>,
    leaf_culling: LeafCullingSupport,
}
impl ResourceRoot {
    pub fn directory(path: PathBuf) -> Self {
        Self::new(path.clone(), path.clone(), ResourceSource::directory(path))
    }
    pub fn new(prepared: PathBuf, cache: PathBuf, source: ResourceSource) -> Self {
        let data = ResourceSource::directory(prepared.clone());
        Self(Arc::new(Root {
            prepared,
            cache,
            source,
            data,
            data_changes: ResourceSource::default(),
            block_source: None,
            runtime_block_sprites: Vec::new(),
            leaf_culling: LeafCullingSupport::Compatible,
        }))
    }
    /// Passive server data is independent of the client's selected asset packs.
    pub fn with_data(self, data: ResourceSource, data_changes: ResourceSource) -> Self {
        Self(Arc::new(Root {
            prepared: self.0.prepared.clone(),
            cache: self.0.cache.clone(),
            source: self.0.source.clone(),
            data,
            data_changes,
            block_source: self.0.block_source.clone(),
            runtime_block_sprites: self.0.runtime_block_sprites.clone(),
            leaf_culling: self.0.leaf_culling.clone(),
        }))
    }
    /// Record whether any active resource pack in this root prevents leaf culling.
    pub fn with_leaf_culling(mut self, support: LeafCullingSupport) -> Self {
        Arc::make_mut(&mut self.0).leaf_culling = support;
        self
    }
    pub fn leaf_culling(&self) -> &LeafCullingSupport {
        &self.0.leaf_culling
    }
    /// Add generated client textures as the highest asset layer, keeping the
    /// prepared tables and passive server data on their original sources.
    pub fn with_runtime_textures(
        self,
        textures: BTreeMap<String, Resource>,
        block_sprites: Vec<String>,
    ) -> Self {
        self.with_runtime_texture_changes(textures, &BTreeSet::new(), block_sprites)
    }
    /// Apply generated client texture additions and removals as the highest asset layer, keeping
    /// the prepared tables and passive server data on their original sources.
    pub fn with_runtime_texture_changes(
        mut self,
        textures: BTreeMap<String, Resource>,
        removed: &BTreeSet<String>,
        block_sprites: Vec<String>,
    ) -> Self {
        if textures.is_empty()
            && removed.is_empty()
            && block_sprites == self.0.runtime_block_sprites
        {
            return self;
        }
        let root = Arc::make_mut(&mut self.0);
        let source = &root.source;
        let mut files: BTreeMap<_, _> = source
            .list("")
            .into_iter()
            .filter(|name| !removed.contains(name))
            .map(|name| (name.clone(), Resource::file(source.clone(), name)))
            .collect();
        // The generated layer sits over the same resolved files, whose own
        // underlay stays what a file they replace shadows.
        let underlay = source.underlay().unwrap_or(source).clone();
        let mut shadowed = source.shadowed_without(removed);
        let mut unmerged = source.unmerged_without(removed);
        let blocks_underlay = source.blocks_underlay_without(removed);
        for (name, resource) in textures {
            if removed.contains(&name) {
                continue;
            }
            if source.contains(&name)
                && (!source.forwards_to(&name, &underlay) || source.has_unmerged(&name))
            {
                shadowed
                    .entry(name.clone())
                    .or_default()
                    .push(source.raw_top(&name));
            }
            unmerged.remove(&name);
            files.insert(name, resource);
        }
        root.source = ResourceSource::layered_with_raw_top(
            files,
            shadowed,
            unmerged,
            blocks_underlay,
            underlay,
        );
        root.runtime_block_sprites = block_sprites;
        self
    }
    /// The block atlas may omit a texture that items still use, or vice versa.
    pub fn with_block_source(mut self, source: ResourceSource) -> Self {
        Arc::make_mut(&mut self.0).block_source = Some(source);
        self
    }
    /// Resource view for block-model textures, including atlas-specific removals.
    pub fn block_source(&self) -> &ResourceSource {
        self.0
            .block_source
            .as_ref()
            .unwrap_or_else(|| self.source())
    }
    /// Runtime block sprites to stitch even when no baked model names them.
    pub fn runtime_block_sprites(&self) -> &[String] {
        &self.0.runtime_block_sprites
    }
    pub fn data_changes(&self) -> &ResourceSource {
        &self.0.data_changes
    }
    pub fn data(&self) -> &ResourceSource {
        &self.0.data
    }
    pub fn prepared(&self) -> &Path {
        &self.0.prepared
    }
    pub fn cache(&self) -> &Path {
        &self.0.cache
    }
    pub fn source(&self) -> &ResourceSource {
        &self.0.source
    }
}
impl Default for ResourceSource {
    fn default() -> Self {
        Self::indexed(BTreeMap::new())
    }
}

/// `name` from the highest-priority source that supplies it, read when the
/// whole resource fits `max` bytes. Sources are ordered lowest priority first,
/// as vanilla's `MultiPackResourceManager` lists a pack stack: a later source
/// overrides an earlier one. None when no source has the file, the winning
/// source cannot read it, or it is larger than `max` (a lower source's copy is
/// not substituted for an oversized winner).
pub fn read_winning_resource(sources: &[&ResourceSource], name: &str, max: u64) -> Option<Vec<u8>> {
    let winner = sources.iter().rev().find(|source| source.contains(name))?;
    winner.read_limited(name, max).ok()
}

/// Every copy of `name` across `sources`, lowest priority first, leaving out
/// copies that cannot be read or exceed `max` bytes. Mirrors
/// `FallbackResourceManager.getResourceStack`.
pub fn read_resource_stack(sources: &[&ResourceSource], name: &str, max: u64) -> Vec<Vec<u8>> {
    if !stays_inside(name) {
        return Vec::new();
    }
    let mut out = Vec::new();
    for source in sources {
        source.read_stack_into(name, max, &mut out);
    }
    out
}

/// A resource name cannot escape its layer. ZIP names already have separators
/// normalized by `Zip`; reject drive/stream names and NULs on every platform.
/// Whether a relative resource name cannot escape its source root.
pub fn stays_inside(name: &str) -> bool {
    !name.contains([':', '\0', '\\'])
        && name
            .split('/')
            .all(|part| !part.is_empty() && part != "." && part != "..")
}

fn prefix_inside(prefix: &str) -> bool {
    prefix.is_empty() || stays_inside(prefix.trim_end_matches('/'))
}

fn matches_kind(name: &str, top: &str, kinds: &[&str]) -> bool {
    name.strip_prefix(top)
        .and_then(|rest| rest.strip_prefix('/'))
        .and_then(|rest| rest.split_once('/'))
        .is_some_and(|(_, rest)| {
            kinds.iter().any(|kind| {
                rest.strip_prefix(kind)
                    .is_some_and(|tail| tail.starts_with('/'))
            })
        })
}

fn valid_scope(top: &str, kinds: &[&str]) -> bool {
    debug_assert!(kinds.is_sorted(), "kinds in walk order");
    stays_inside(top) && kinds.iter().all(|kind| stays_inside(kind))
}

impl ResourceSource {
    /// Observe whether any reader still owns this resource generation, without retaining it.
    pub fn liveness(&self) -> impl Fn() -> bool + Send + Sync + use<> {
        let weak = Arc::downgrade(&self.0);
        move || weak.strong_count() != 0
    }

    /// Whether both readers belong to the same opened resource generation.
    pub fn same_generation(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }

    /// Namespace folders beneath a resource top level, in name order.
    pub fn namespaces(&self, top: &str) -> Vec<String> {
        if !stays_inside(top) {
            return Vec::new();
        }
        if let Storage::Directory(root, _) = self.0.as_ref() {
            let mut names: Vec<_> = fs::read_dir(root.join(top))
                .into_iter()
                .flatten()
                .flatten()
                .filter(|entry| entry.path().is_dir())
                .map(|entry| entry.file_name().to_string_lossy().into_owned())
                .collect();
            names.sort();
            return names;
        }
        fn collect<'a>(names: impl Iterator<Item = &'a str>, top: &str) -> Vec<String> {
            names
                .filter_map(|name| {
                    name.strip_prefix(top)?
                        .strip_prefix('/')?
                        .split_once('/')
                        .map(|(namespace, _)| namespace)
                })
                .collect::<BTreeSet<_>>()
                .into_iter()
                .map(str::to_owned)
                .collect()
        }
        match self.0.as_ref() {
            #[cfg(not(target_arch = "wasm32"))]
            Storage::Archive(archive) => {
                collect(archive.names().filter(|name| stays_inside(name)), top)
            }
            Storage::Index { files, .. } => collect(files.keys().map(String::as_str), top),
            _ => collect(
                self.list(&format!("{top}/")).iter().map(String::as_str),
                top,
            ),
        }
    }
    pub fn indexed(files: BTreeMap<String, Resource>) -> Self {
        Self(Arc::new(Storage::Index {
            files,
            shadowed: BTreeMap::new(),
            unmerged: BTreeMap::new(),
            blocks_underlay: BTreeSet::new(),
            underlay: None,
        }))
    }
    /// An index of the files `base` was resolved into layers above (`packs::
    /// resources`): `underlay` names the layer a file the index replaces
    /// shadows, for a reader that cannot decode the winning one.
    pub fn layered(files: BTreeMap<String, Resource>, base: ResourceSource) -> Self {
        Self::layered_stack(files, BTreeMap::new(), base)
    }
    /// Like [`Self::layered`], also retaining lower-pack copies for files
    /// overridden across multiple packs in the resolved layer (lowest priority
    /// first, excluding the winning entry in `files`).
    pub fn layered_stack(
        files: BTreeMap<String, Resource>,
        shadowed: BTreeMap<String, Vec<Resource>>,
        base: ResourceSource,
    ) -> Self {
        Self::layered_with_raw_top(files, shadowed, BTreeMap::new(), BTreeSet::new(), base)
    }
    /// Like [`Self::layered_stack`], also retaining the raw top-pack copy for
    /// entries whose `files` value holds synthesized merged bytes (such as
    /// atlases, lang, sounds, font, and blockstates) and recording names whose
    /// underlay copy is hidden by a pack filter.
    pub fn layered_with_raw_top(
        files: BTreeMap<String, Resource>,
        shadowed: BTreeMap<String, Vec<Resource>>,
        unmerged: BTreeMap<String, Resource>,
        blocks_underlay: BTreeSet<String>,
        base: ResourceSource,
    ) -> Self {
        Self(Arc::new(Storage::Index {
            files,
            shadowed,
            unmerged,
            blocks_underlay,
            underlay: Some(base),
        }))
    }
    /// The layer this index was resolved over, when a caller said: the source
    /// of every file the index replaces. None for an index of one layer.
    pub fn underlay(&self) -> Option<&Self> {
        match self.0.as_ref() {
            Storage::Index { underlay, .. } => underlay.as_ref(),
            _ => None,
        }
    }
    pub fn directory(root: PathBuf) -> Self {
        Self(Arc::new(Storage::Directory(root, None)))
    }
    /// A folder that keeps `guard` until its last reader is dropped.
    pub fn directory_holding(root: PathBuf, guard: Box<dyn std::any::Any + Send + Sync>) -> Self {
        Self(Arc::new(Storage::Directory(root, Some(Arc::from(guard)))))
    }
    #[cfg(not(target_arch = "wasm32"))]
    pub fn archive(path: &Path) -> io::Result<Self> {
        Ok(Self::opened_archive(Zip::open(path)?))
    }
    /// Share an archive that was already opened while discovering its metadata.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn opened_archive(archive: Zip) -> Self {
        Self(Arc::new(Storage::Archive(archive)))
    }
    /// `OverlayedPackResources`: `base` with the `overlays` folders of the pack
    /// laid over it, a later overlay over an earlier one. Root files
    /// (`pack.mcmeta`, `pack.png`) come from the base alone, as
    /// `getRootResource` does; every other name from the topmost layer that has
    /// it, and listings merge every layer.
    pub fn overlaid(base: ResourceSource, overlays: &[String]) -> io::Result<Self> {
        if overlays.is_empty() {
            return Ok(base);
        }
        if let Some(outside) = overlays.iter().find(|o| !stays_inside(o.as_str())) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("overlay {outside} leaves the pack"),
            ));
        }
        let mut stack = overlays
            .iter()
            .rev()
            .map(|overlay| base.subdirectory(overlay))
            .collect::<io::Result<Vec<_>>>()?;
        stack.push(base);
        Ok(Self(Arc::new(Storage::Overlaid(stack))))
    }
    /// The layer of an overlaid pack that supplies `name`: the base for a root
    /// file, else the topmost layer holding it. Itself for any other source.
    fn layer_of(&self, name: &str) -> Option<&Self> {
        match self.0.as_ref() {
            Storage::Overlaid(stack) if !name.contains('/') => stack.last(),
            Storage::Overlaid(stack) => stack.iter().find(|layer| layer.contains(name)),
            _ => Some(self),
        }
    }
    /// Select an overlay root. Folder paths are trusted repository inputs;
    /// archive prefixes must remain inside that archive.
    pub fn subdirectory(&self, directory: &str) -> io::Result<Self> {
        if directory.is_empty() {
            return Ok(self.clone());
        }
        if let Storage::Directory(root, guard) = self.0.as_ref() {
            return Ok(Self(Arc::new(Storage::Directory(
                root.join(directory),
                guard.clone(),
            ))));
        }
        if !stays_inside(directory) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "unsafe archive prefix",
            ));
        }
        Ok(Self(Arc::new(Storage::Prefix {
            source: self.clone(),
            prefix: format!("{directory}/"),
        })))
    }
    pub fn read(&self, name: &str) -> io::Result<Vec<u8>> {
        if !stays_inside(name) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "unsafe resource name",
            ));
        }
        match self.0.as_ref() {
            Storage::Directory(root, _) => horizon_core::prepared_files::read(&root.join(name)),
            #[cfg(not(target_arch = "wasm32"))]
            Storage::Archive(archive) => archive.read(name),
            Storage::Prefix { source, prefix } => source.read(&format!("{prefix}{name}")),
            Storage::Index { files, .. } => files
                .get(name)
                .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, name.to_owned()))?
                .read(),
            Storage::Overlaid(_) => self
                .layer_of(name)
                .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, name.to_owned()))?
                .read(name),
        }
    }
    /// The folder that supplies `name`, following an index to the layer its
    /// winning file comes from. None for an archive, merged bytes, or no file.
    pub fn folder_of(&self, name: &str) -> Option<PathBuf> {
        if !stays_inside(name) {
            return None;
        }
        match self.0.as_ref() {
            Storage::Directory(root, _) => root.join(name).is_file().then(|| root.clone()),
            #[cfg(not(target_arch = "wasm32"))]
            Storage::Archive(_) => None,
            Storage::Prefix { source, prefix } => source.folder_of(&format!("{prefix}{name}")),
            Storage::Index { files, .. } => match &files.get(name)?.0 {
                ResourceStorage::File { source, name } => source.folder_of(name),
                ResourceStorage::Bytes(_) | ResourceStorage::Merged(_) => None,
            },
            Storage::Overlaid(_) => self.layer_of(name)?.folder_of(name),
        }
    }
    /// Copy a resource under a shared output budget, streaming archive entries.
    pub fn copy_to(
        &self,
        name: &str,
        out: &mut impl io::Write,
        budget: &std::sync::atomic::AtomicU64,
    ) -> io::Result<()> {
        if !stays_inside(name) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "unsafe resource name",
            ));
        }
        match self.0.as_ref() {
            #[cfg(not(target_arch = "wasm32"))]
            Storage::Archive(archive) => archive.copy_to(name, out, budget).map(|_| ()),
            Storage::Prefix { source, prefix } => {
                source.copy_to(&format!("{prefix}{name}"), out, budget)
            }
            Storage::Index { files, .. } => match &files
                .get(name)
                .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, name.to_owned()))?
                .0
            {
                ResourceStorage::File { source, name } => source.copy_to(name, out, budget),
                ResourceStorage::Bytes(bytes) => copy_resource_bytes(bytes, out, budget),
                ResourceStorage::Merged(merged) => {
                    copy_resource_bytes(merged.bytes()?, out, budget)
                }
            },
            Storage::Overlaid(_) => self
                .layer_of(name)
                .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, name.to_owned()))?
                .copy_to(name, out, budget),
            Storage::Directory(root, _) => copy_resource_bytes(
                &horizon_core::prepared_files::read(&root.join(name))?,
                out,
                budget,
            ),
        }
    }
    pub fn read_to_string(&self, name: &str) -> io::Result<String> {
        String::from_utf8(self.read(name)?)
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))
    }
    /// At most the first `max` bytes, for image headers and other bounded probes.
    pub fn read_head(&self, name: &str, max: u64) -> io::Result<Vec<u8>> {
        if !stays_inside(name) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "unsafe resource name",
            ));
        }
        match self.0.as_ref() {
            Storage::Directory(root, _) => {
                horizon_core::prepared_files::read_head(&root.join(name), max)
            }
            #[cfg(not(target_arch = "wasm32"))]
            Storage::Archive(archive) => archive.read_head(name, max),
            Storage::Prefix { source, prefix } => source.read_head(&format!("{prefix}{name}"), max),
            Storage::Index { files, .. } => match &files
                .get(name)
                .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, name.to_owned()))?
                .0
            {
                ResourceStorage::File { source, name } => source.read_head(name, max),
                ResourceStorage::Bytes(bytes) => Ok(head(bytes, max)),
                ResourceStorage::Merged(merged) => Ok(head(merged.bytes()?, max)),
            },
            Storage::Overlaid(_) => self
                .layer_of(name)
                .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, name.to_owned()))?
                .read_head(name, max),
        }
    }
    /// Whether a resource exists, without inflating an archive entry.
    pub fn contains(&self, name: &str) -> bool {
        if !stays_inside(name) {
            return false;
        }
        match self.0.as_ref() {
            Storage::Directory(root, _) => {
                let path = root.join(name);
                if horizon_core::prepared_files::find(&path).is_some() {
                    horizon_core::prepared_files::read_head(&path, 0).is_ok()
                } else {
                    path.is_file()
                }
            }
            #[cfg(not(target_arch = "wasm32"))]
            Storage::Archive(archive) => archive.contains(name),
            Storage::Prefix { source, prefix } => source.contains(&format!("{prefix}{name}")),
            Storage::Index { files, .. } => files.contains_key(name),
            Storage::Overlaid(stack) if !name.contains('/') => {
                stack.last().is_some_and(|base| base.contains(name))
            }
            Storage::Overlaid(stack) => stack.iter().any(|layer| layer.contains(name)),
        }
    }
    /// The mod an index's file belongs to, when its builder said ([`Resource::owned_by`]).
    pub fn owner_of(&self, name: &str) -> Option<&str> {
        match self.0.as_ref() {
            Storage::Index { files, .. } => files.get(name)?.1.as_deref(),
            _ => None,
        }
    }
    /// Read only when the complete resource fits the limit. Bounds actual bytes
    /// read, including deflate output and folder files changed during the read.
    pub fn read_limited(&self, name: &str, max: u64) -> io::Result<Vec<u8>> {
        self.read_limited_cow(name, max).map(Cow::into_owned)
    }
    /// Like [`Self::read_limited`], borrowing immutable bytes from the winning
    /// resource when available. Files and archive entries still need a bounded read.
    pub fn read_limited_cow(&self, name: &str, max: u64) -> io::Result<Cow<'_, [u8]>> {
        if !stays_inside(name) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "unsafe resource name",
            ));
        }
        let bytes = match self.0.as_ref() {
            Storage::Directory(root, _) => {
                horizon_core::prepared_files::read_head(&root.join(name), max.saturating_add(1))?
            }
            #[cfg(not(target_arch = "wasm32"))]
            Storage::Archive(archive) => return archive.read_limited(name, max).map(Cow::Owned),
            Storage::Prefix { source, prefix } => {
                return source.read_limited_cow(&format!("{prefix}{name}"), max);
            }
            Storage::Index { files, .. } => {
                return files
                    .get(name)
                    .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, name.to_owned()))?
                    .read_limited_cow(max);
            }
            Storage::Overlaid(_) => {
                return self
                    .layer_of(name)
                    .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, name.to_owned()))?
                    .read_limited_cow(name, max);
            }
        };
        if bytes.len() as u64 > max {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "resource exceeds the size limit",
            ));
        }
        Ok(Cow::Owned(bytes))
    }
    fn shadowed_without(&self, removed: &BTreeSet<String>) -> BTreeMap<String, Vec<Resource>> {
        match self.0.as_ref() {
            Storage::Index { shadowed, .. } => shadowed
                .iter()
                .filter(|(name, _)| !removed.contains(name.as_str()))
                .map(|(name, entries)| (name.clone(), entries.clone()))
                .collect(),
            _ => BTreeMap::new(),
        }
    }
    fn unmerged_without(&self, removed: &BTreeSet<String>) -> BTreeMap<String, Resource> {
        match self.0.as_ref() {
            Storage::Index { unmerged, .. } => unmerged
                .iter()
                .filter(|(name, _)| !removed.contains(name.as_str()))
                .map(|(name, resource)| (name.clone(), resource.clone()))
                .collect(),
            _ => BTreeMap::new(),
        }
    }
    fn blocks_underlay_without(&self, removed: &BTreeSet<String>) -> BTreeSet<String> {
        match self.0.as_ref() {
            Storage::Index {
                blocks_underlay, ..
            } => blocks_underlay
                .iter()
                .filter(|name| !removed.contains(name.as_str()))
                .cloned()
                .collect(),
            _ => BTreeSet::new(),
        }
    }
    fn has_unmerged(&self, name: &str) -> bool {
        matches!(
            self.0.as_ref(),
            Storage::Index { unmerged, .. } if unmerged.contains_key(name)
        )
    }
    fn raw_top(&self, name: &str) -> Resource {
        if let Storage::Index { unmerged, .. } = self.0.as_ref()
            && let Some(raw) = unmerged.get(name)
        {
            return raw.clone();
        }
        Resource::file(self.clone(), name.to_owned())
    }
    fn forwards_to(&self, name: &str, base: &ResourceSource) -> bool {
        self.same_generation(base)
            || matches!(self.0.as_ref(), Storage::Index { files, .. }
                if matches!(files.get(name), Some(Resource(ResourceStorage::File { source, name: inner }, _))
                    if inner == name && source.forwards_to(name, base)))
    }
    fn read_stack_into(&self, name: &str, max: u64, out: &mut Vec<Vec<u8>>) {
        match self.0.as_ref() {
            Storage::Prefix { source, prefix } => {
                source.read_stack_into(&format!("{prefix}{name}"), max, out);
            }
            Storage::Index {
                files,
                shadowed,
                unmerged,
                blocks_underlay,
                underlay,
            } => {
                let Some(winner) = files.get(name) else {
                    return;
                };
                let include_underlay = !blocks_underlay.contains(name);
                let is_underlay_passthrough = underlay.as_ref().is_some_and(|base| {
                    matches!(
                        &winner.0,
                        ResourceStorage::File { source, name: inner }
                            if inner == name && source.forwards_to(name, base)
                    )
                });
                if is_underlay_passthrough
                    && !shadowed.contains_key(name)
                    && !unmerged.contains_key(name)
                {
                    if include_underlay && let Some(base) = underlay {
                        base.read_stack_into(name, max, out);
                    }
                    return;
                }
                if include_underlay && let Some(base) = underlay {
                    base.read_stack_into(name, max, out);
                }
                if let Some(lower) = shadowed.get(name) {
                    for resource in lower {
                        if let Ok(bytes) = resource.read_limited(max) {
                            out.push(bytes);
                        }
                    }
                }
                let top = unmerged.get(name).unwrap_or(winner);
                if let Ok(bytes) = top.read_limited(max) {
                    out.push(bytes);
                }
            }
            _ => {
                if self.contains(name)
                    && let Ok(bytes) = self.read_limited(name, max)
                {
                    out.push(bytes);
                }
            }
        }
    }
    /// File names from the layer root, in name order. A directory prefix ends
    /// with `/`; partial file-name prefixes are supported for archives too.
    pub fn list(&self, prefix: &str) -> Vec<String> {
        self.list_matching(prefix, &|_| true)
    }

    /// Like [`Self::list`], but only collects names accepted by the predicate.
    /// The predicate sees names relative to this source root.
    pub fn list_matching(&self, prefix: &str, matches: &dyn Fn(&str) -> bool) -> Vec<String> {
        if !prefix_inside(prefix) {
            return Vec::new();
        }
        match self.0.as_ref() {
            Storage::Directory(root, _) => directory::list(root, prefix, matches),
            #[cfg(not(target_arch = "wasm32"))]
            Storage::Archive(archive) => archive
                .names()
                .filter(|name| name.starts_with(prefix) && stays_inside(name) && matches(name))
                .map(str::to_owned)
                .collect(),
            Storage::Prefix {
                source,
                prefix: base,
            } => source
                .list_matching(&format!("{base}{prefix}"), &|name| {
                    name.strip_prefix(base).is_some_and(matches)
                })
                .into_iter()
                .filter_map(|name| name.strip_prefix(base).map(str::to_owned))
                .collect(),
            Storage::Index { files, .. } => files
                .range(prefix.to_owned()..)
                .map(|(name, _)| name)
                .take_while(|name| name.starts_with(prefix))
                .filter(|name| matches(name))
                .cloned()
                .collect(),
            Storage::Overlaid(stack) => merged(stack, |layer| layer.list_matching(prefix, matches)),
        }
    }
    /// Namespace/kind listing. Folder layers visit only the requested kinds;
    /// archive layers filter their already indexed names without inflating files.
    pub fn list_under(&self, top: &str, kinds: &[&str]) -> Vec<String> {
        if !valid_scope(top, kinds) {
            return Vec::new();
        }
        match self.0.as_ref() {
            Storage::Directory(root, _) => directory::list_under(root, top, kinds),
            Storage::Overlaid(stack) => merged(stack, |layer| layer.list_under(top, kinds)),
            _ => self
                .list(&format!("{top}/"))
                .into_iter()
                .filter(|name| matches_kind(name, top, kinds))
                .collect(),
        }
    }

    /// Fingerprint selected resource kinds for a derived cache. Memoization is
    /// local to one operation: a later reload observes folder edits even when
    /// a source is shared, while archive identities follow their open readers.
    pub fn fingerprint_under(&self, top: &str, kinds: &[&str]) -> Option<u64> {
        if let Storage::Directory(root, _) = self.0.as_ref() {
            if !valid_scope(top, kinds) || !root.join(top).is_dir() {
                return None;
            }
            #[cfg(windows)]
            return directory::fingerprint(root, &directory::list_under(root, top, kinds));
        }
        let mut hash = DefaultHasher::new();
        let mut archives = HashMap::new();
        // Resolved packs already hold the winning resources in name order.
        // Borrow them in place, but verify their backing files on every load.
        if let Storage::Index { files, .. } = self.0.as_ref()
            && valid_scope(top, kinds)
        {
            let prefix = format!("{top}/");
            for (name, resource) in files.range(prefix.clone()..) {
                if !name.starts_with(&prefix) {
                    break;
                }
                if matches_kind(name, top, kinds) {
                    name.hash(&mut hash);
                    resource.fingerprint(&mut archives)?.hash(&mut hash);
                }
            }
            return Some(hash.finish());
        }
        for name in self.list_under(top, kinds) {
            name.hash(&mut hash);
            self.file_fingerprint(&name, &mut archives)?.hash(&mut hash);
        }
        Some(hash.finish())
    }
    fn file_fingerprint(&self, name: &str, archives: &mut HashMap<usize, u64>) -> Option<u64> {
        match self.0.as_ref() {
            Storage::Directory(root, _) => {
                metadata_fingerprint(&fs::metadata(root.join(name)).ok()?).ok()
            }
            #[cfg(not(target_arch = "wasm32"))]
            Storage::Archive(archive) => {
                let key = Arc::as_ptr(&self.0) as usize;
                let fingerprint = match archives.get(&key) {
                    Some(fingerprint) => *fingerprint,
                    None => {
                        let fingerprint = archive.fingerprint().ok()?;
                        archives.insert(key, fingerprint);
                        fingerprint
                    }
                };
                let mut hash = DefaultHasher::new();
                fingerprint.hash(&mut hash);
                name.hash(&mut hash);
                Some(hash.finish())
            }
            Storage::Prefix { source, prefix } => {
                source.file_fingerprint(&format!("{prefix}{name}"), archives)
            }
            Storage::Index { files, .. } => files.get(name)?.fingerprint(archives),
            Storage::Overlaid(_) => self.layer_of(name)?.file_fingerprint(name, archives),
        }
    }
}

/// The names every layer of an overlaid pack lists, once each, in name order
/// (`OverlayedPackResources.listResources`: the topmost layer's file wins, and
/// reads find it the same way).
fn merged(stack: &[ResourceSource], list: impl Fn(&ResourceSource) -> Vec<String>) -> Vec<String> {
    stack
        .iter()
        .flat_map(list)
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        io::Write,
        sync::atomic::{AtomicU64, Ordering},
    };

    struct Fixture(PathBuf);

    #[test]
    fn runtime_textures_join_the_asset_generation_without_changing_data() {
        let source = ResourceSource::indexed(BTreeMap::from([(
            "assets/demo/textures/block/original.png".into(),
            Resource::bytes(vec![1]),
        )]));
        let data = ResourceSource::default();
        let root = ResourceRoot::new("prepared".into(), "cache".into(), source.clone())
            .with_data(data.clone(), ResourceSource::default());
        let name = "assets/demo/textures/block/generated.png";
        let texture = |byte| BTreeMap::from([(name.into(), Resource::bytes(vec![byte]))]);
        let first = root
            .clone()
            .with_runtime_textures(texture(2), vec!["demo:block/generated".into()]);
        let second = root.with_runtime_textures(texture(3), vec!["demo:block/generated".into()]);
        assert_eq!(first.source().list("assets/").len(), 2);
        assert_eq!(first.source().read(name).unwrap(), [2]);
        assert!(!source.contains(name));
        assert!(first.data().same_generation(&data));
        assert_eq!(first.runtime_block_sprites(), ["demo:block/generated"]);
        assert_ne!(
            first.source().fingerprint_under("assets", &["textures"]),
            second.source().fingerprint_under("assets", &["textures"]),
        );
    }
    impl Fixture {
        fn new() -> Self {
            static NEXT: AtomicU64 = AtomicU64::new(0);
            let path = std::env::temp_dir().join(format!(
                "horizon-resource-source-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir_all(&path).unwrap();
            Self(path)
        }
        fn archive(&self, name: &str, files: &[(&str, &[u8])]) -> PathBuf {
            let path = self.0.join(name);
            let mut writer = zip::ZipWriter::new(fs::File::create(&path).unwrap());
            for (name, bytes) in files {
                writer
                    .start_file(*name, zip::write::SimpleFileOptions::default())
                    .unwrap();
                writer.write_all(bytes).unwrap();
            }
            writer.finish().unwrap();
            path
        }
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    #[cfg(unix)]
    #[test]
    fn generation_identity_is_shared_only_by_clones() {
        let first = ResourceSource::directory(PathBuf::from("same-prepared-root"));
        assert!(first.same_generation(&first.clone()));
        let reload = ResourceSource::directory(PathBuf::from("same-prepared-root"));
        assert!(!first.same_generation(&reload));
    }

    #[test]
    fn a_subdirectory_keeps_its_parents_guard() {
        let guard = Arc::new(());
        let alive = Arc::downgrade(&guard);
        let parent = ResourceSource::directory_holding(PathBuf::from("root"), Box::new(guard));
        let child = parent.subdirectory("assets").unwrap();
        drop(parent);
        assert!(alive.upgrade().is_some());
        drop(child);
        assert!(alive.upgrade().is_none());
    }

    #[cfg(unix)]
    #[test]
    fn directory_aliases_are_listed_but_cycles_are_not_followed() {
        let fixture = Fixture::new();
        fs::create_dir_all(fixture.0.join("assets/demo/textures")).unwrap();
        fs::write(fixture.0.join("assets/demo/textures/one.png"), b"one").unwrap();
        std::os::unix::fs::symlink(
            fixture.0.join("assets"),
            fixture.0.join("assets/demo/textures/loop"),
        )
        .unwrap();
        std::os::unix::fs::symlink(
            fixture.0.join("assets/demo"),
            fixture.0.join("assets/alias"),
        )
        .unwrap();
        let source = ResourceSource::directory(fixture.0.clone());
        assert_eq!(
            source.list("assets/"),
            [
                "assets/alias/textures/one.png",
                "assets/demo/textures/one.png"
            ]
        );
        assert_eq!(
            source.list_under("assets", &["textures"]),
            [
                "assets/alias/textures/one.png",
                "assets/demo/textures/one.png"
            ]
        );
        let first = source.fingerprint_under("assets", &["textures"]).unwrap();
        fs::write(fixture.0.join("assets/demo/textures/one.png"), b"changed").unwrap();
        assert_ne!(
            source.fingerprint_under("assets", &["textures"]),
            Some(first)
        );
    }

    #[test]
    fn indexed_texture_fingerprint_uses_visible_names_and_live_backing_files() {
        let fixture = Fixture::new();
        let path = fixture.0.join("sheet.png");
        let file = Resource::file(
            ResourceSource::directory(fixture.0.clone()),
            "sheet.png".into(),
        );
        let png = "assets/a/textures/block/tile.png";
        let meta = "assets/z/textures/tile.png.mcmeta";
        let source = ResourceSource::indexed(BTreeMap::from([
            (meta.into(), Resource::bytes(vec![1, 2, 3])),
            (
                "assets/a/textures_extra/tile.png".into(),
                Resource::bytes(vec![4]),
            ),
            (png.into(), file),
            ("data/a/textures/other.png".into(), Resource::bytes(vec![5])),
        ]));
        let fingerprint = || source.fingerprint_under("assets", &["textures"]);
        for contents in ["old", "new contents"] {
            fs::write(&path, contents).unwrap();
            let mut expected = DefaultHasher::new();
            png.hash(&mut expected);
            metadata_fingerprint(&fs::metadata(&path).unwrap())
                .unwrap()
                .hash(&mut expected);
            meta.hash(&mut expected);
            let mut bytes = DefaultHasher::new();
            [1u8, 2, 3].as_slice().hash(&mut bytes);
            bytes.finish().hash(&mut expected);
            assert_eq!(fingerprint(), Some(expected.finish()));
        }
        fs::remove_file(path).unwrap();
        assert_eq!(fingerprint(), None);
    }

    #[test]
    fn texture_fingerprint_matches_sorted_file_stamps_across_reloads() {
        let fixture = Fixture::new();
        let source = ResourceSource::directory(fixture.0.clone());
        let names = [
            "assets/a/textures/block.png",
            "assets/a/textures/block/stone.png",
            "assets/z/textures/item/stick.png",
        ];
        let write = |name: &str, data: &[u8]| {
            let path = fixture.0.join(name);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, data).unwrap();
        };
        for name in names.iter().rev() {
            write(name, b"old");
        }
        write("assets/a/sounds/test.ogg", b"unrelated");
        let check = || {
            let mut expected = DefaultHasher::new();
            for name in names {
                name.hash(&mut expected);
                metadata_fingerprint(&fs::metadata(fixture.0.join(name)).unwrap())
                    .unwrap()
                    .hash(&mut expected);
            }
            let actual = source.fingerprint_under("assets", &["textures"]);
            assert_eq!(actual, Some(expected.finish()));
            actual
        };
        let old = check();
        let alias = fixture.0.join("other-link.png");
        fs::hard_link(fixture.0.join(names[1]), &alias).unwrap();
        fs::write(alias, b"changed").unwrap();
        assert_ne!(check(), old);
    }

    #[test]
    fn folder_and_archive_have_identical_lookup_and_listing() {
        let fixture = Fixture::new();
        let files: &[(&str, &[u8])] = &[
            ("assets/demo/a/file.json", b"nested"),
            ("assets/demo/a.json", b"flat"),
            (
                "assets/demo/polytone/config_entries/nested/test.json",
                b"config",
            ),
            (
                "assets/other/Polytone/config_entries/test.json",
                b"wrong case",
            ),
            ("data/demo/tags/item/test.json", b"tag"),
            ("data/demo/recipe/test.json", b"recipe"),
        ];
        let directory = fixture.0.join("folder");
        for (name, bytes) in files {
            let path = directory.join(name);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, bytes).unwrap();
        }
        let folder = ResourceSource::directory(directory);
        let archive = ResourceSource::archive(&fixture.archive("pack.jar", files)).unwrap();
        for (name, bytes) in files {
            assert_eq!(folder.read(name).unwrap(), *bytes);
            assert_eq!(archive.read(name).unwrap(), *bytes);
            for source in [&folder, &archive] {
                assert!(source.contains(name));
                assert_eq!(
                    source.read_limited(name, bytes.len() as u64).unwrap(),
                    *bytes
                );
                assert_eq!(
                    source
                        .read_limited(name, bytes.len() as u64 - 1)
                        .unwrap_err()
                        .kind(),
                    io::ErrorKind::InvalidData
                );
            }
        }
        for source in [&folder, &archive] {
            assert_eq!(source.namespaces("assets"), ["demo", "other"]);
            assert_eq!(
                source.list_under("assets", &["polytone/config_entries"]),
                ["assets/demo/polytone/config_entries/nested/test.json"]
            );
            assert!(!source.contains("missing"));
            assert!(!source.contains("../escape"));
            assert!(source.namespaces("../assets").is_empty());
        }
        for prefix in ["", "assets/", "assets/demo/a", "missing/"] {
            assert_eq!(folder.list(prefix), archive.list(prefix));
        }
        assert_eq!(
            folder.list_under("data", &["tags"]),
            archive.list_under("data", &["tags"])
        );
        assert_eq!(
            archive.list_under("data", &["tags"]),
            ["data/demo/tags/item/test.json"]
        );
        assert_eq!(
            archive.read("missing").unwrap_err().kind(),
            io::ErrorKind::NotFound
        );
    }

    #[test]
    fn archive_safety_is_enforced_without_extracting_files() {
        let fixture = Fixture::new();
        let path = fixture.archive(
            "pack.zip",
            &[
                ("assets/demo/good.txt", b"good"),
                ("assets\\demo\\normalized.txt", b"normalized"),
                ("../escape", b"bad"),
                ("assets/demo/../escape", b"bad"),
                ("assets//bad", b"bad"),
                ("C:/escape", b"bad"),
            ],
        );
        let source = ResourceSource::archive(&path).unwrap();
        assert_eq!(
            source.list(""),
            ["assets/demo/good.txt", "assets/demo/normalized.txt"]
        );
        assert_eq!(source.read("assets/demo/good.txt").unwrap(), b"good");
        assert_eq!(
            source.read("assets/demo/normalized.txt").unwrap(),
            b"normalized"
        );
        for name in [
            "../escape",
            "assets/demo/../escape",
            "/escape",
            "C:/escape",
            "assets//bad",
        ] {
            assert_eq!(
                source.read(name).unwrap_err().kind(),
                io::ErrorKind::InvalidInput
            );
        }
        assert!(!fixture.0.join("assets").exists());
        assert_eq!(fs::read_dir(&fixture.0).unwrap().count(), 1);
    }

    #[test]
    fn bounded_indexed_and_scoped_reads_keep_source_limits() {
        let fixture = Fixture::new();
        let archive =
            ResourceSource::archive(&fixture.archive("pack.jar", &[("layer/file", b"abcd")]))
                .unwrap();
        let scoped = archive.subdirectory("layer").unwrap();
        let indexed = ResourceSource::indexed(BTreeMap::from([
            ("file".into(), Resource::file(scoped.clone(), "file".into())),
            ("derived".into(), Resource::bytes(b"abcd".to_vec())),
        ]));
        assert!(matches!(
            indexed.read_limited_cow("derived", 4).unwrap(),
            Cow::Borrowed(b"abcd")
        ));
        for (source, name) in [(&scoped, "file"), (&indexed, "file"), (&indexed, "derived")] {
            assert!(source.contains(name));
            assert_eq!(source.read_head(name, 2).unwrap(), b"ab");
            assert_eq!(source.read_head(name, 0).unwrap(), b"");
            assert_eq!(source.read_head(name, 8).unwrap(), b"abcd");
            assert_eq!(source.read_limited(name, 4).unwrap(), b"abcd");
            assert_eq!(
                source.read_limited(name, 3).unwrap_err().kind(),
                io::ErrorKind::InvalidData
            );
            assert_eq!(
                source.read_limited("missing", 4).unwrap_err().kind(),
                io::ErrorKind::NotFound
            );
        }
    }

    #[test]
    fn prepared_resource_presence_uses_the_same_bytes_as_reads_and_keeps_disk_sounds() {
        let fixture = Fixture::new();
        fs::write(fixture.0.join("horizon-resources.json"), b"{}").unwrap();
        let image = "assets/demo/textures/image.png";
        let sound = "assets/demo/sounds/sound.ogg";
        for (name, bytes) in [(image, b"image".as_slice()), (sound, b"sound")] {
            let path = fixture.0.join(name);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, bytes).unwrap();
        }
        horizon_core::prepared_files::write(&fixture.0).unwrap();
        fs::write(
            fixture.0.join("assets/demo/textures/added.png"),
            b"not prepared",
        )
        .unwrap();
        let source = ResourceSource::directory(fixture.0.clone());
        assert!(source.contains(image));
        assert!(source.contains(sound));
        assert_eq!(source.read_limited(image, 5).unwrap(), b"image");
        assert_eq!(source.read_limited(sound, 5).unwrap(), b"sound");
        assert!(!source.contains("assets/demo/textures/added.png"));
        assert!(!source.contains("assets/demo/textures"));
        assert!(
            source
                .list("assets/demo/sounds/")
                .contains(&sound.to_owned())
        );
    }

    #[test]
    fn winning_resource_takes_the_last_layer_with_a_bounded_read() {
        let base = ResourceSource::indexed(BTreeMap::from([
            (
                "data/demo/config.json".to_owned(),
                Resource::bytes(b"base".to_vec()),
            ),
            (
                "data/demo/only-base.json".to_owned(),
                Resource::bytes(b"base-only".to_vec()),
            ),
        ]));
        let pack = ResourceSource::indexed(BTreeMap::from([(
            "data/demo/config.json".to_owned(),
            Resource::bytes(b"pack".to_vec()),
        )]));
        let empty = ResourceSource::default();
        let sources = [&base, &empty, &pack];
        assert_eq!(
            read_winning_resource(&sources, "data/demo/config.json", 64),
            Some(b"pack".to_vec())
        );
        assert_eq!(
            read_winning_resource(&sources, "data/demo/only-base.json", 64),
            Some(b"base-only".to_vec())
        );
        assert_eq!(
            read_winning_resource(&sources, "data/demo/missing.json", 64),
            None
        );
        // The winning layer is too large: the lower layer's smaller copy is not used.
        assert_eq!(
            read_winning_resource(&sources, "data/demo/config.json", 3),
            None
        );
        assert_eq!(
            read_winning_resource(&sources, "../data/demo/config.json", 64),
            None
        );
    }

    #[test]
    fn a_merged_resource_merges_on_its_first_read_and_only_once() {
        static MERGES: AtomicU64 = AtomicU64::new(0);
        let layers = |top: &[u8]| {
            vec![
                Resource::bytes(b"low".to_vec()),
                Resource::file(ResourceSource::default(), "missing".into()),
                Resource::bytes(top.to_vec()),
            ]
        };
        let merge = |layers: &[Vec<u8>]| {
            MERGES.fetch_add(1, Ordering::Relaxed);
            Some(layers.join(&b'+'))
        };
        let source = |top: &[u8]| {
            ResourceSource::indexed(BTreeMap::from([
                ("lang/a.json".into(), Resource::merged(layers(top), merge)),
                ("lang/b.json".into(), Resource::merged(layers(top), merge)),
            ]))
        };
        let first = source(b"high");
        let clone = first.clone();
        assert_eq!(first.list("lang/").len(), 2);
        assert!(first.contains("lang/a.json"));
        assert_eq!(first.folder_of("lang/a.json"), None);
        assert_eq!(MERGES.load(Ordering::Relaxed), 0);

        assert_eq!(first.read("lang/a.json").unwrap(), b"low+high");
        assert_eq!(clone.read_head("lang/a.json", 3).unwrap(), b"low");
        assert_eq!(clone.read_limited("lang/a.json", 8).unwrap(), b"low+high");
        assert!(clone.read_limited("lang/a.json", 7).is_err());
        let mut copied = Vec::new();
        clone
            .copy_to("lang/a.json", &mut copied, &AtomicU64::new(8))
            .unwrap();
        assert_eq!(copied, b"low+high");
        assert_eq!(MERGES.load(Ordering::Relaxed), 1);

        let unmergeable = Resource::merged(layers(b"high"), |_| None);
        assert_eq!(
            unmergeable.read().unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
    }

    #[test]
    fn a_merged_resource_is_fingerprinted_by_its_layers() {
        let source = |top: &[u8]| {
            let layers = vec![
                Resource::bytes(b"low".to_vec()),
                Resource::bytes(top.to_vec()),
            ];
            let merged = Resource::merged(layers, |_| panic!("a fingerprint must not merge"));
            ResourceSource::indexed(BTreeMap::from([("assets/demo/lang/a.json".into(), merged)]))
                .fingerprint_under("assets", &["lang"])
                .unwrap()
        };
        assert_eq!(source(b"high"), source(b"high"));
        assert_ne!(source(b"high"), source(b"other"));
    }

    #[test]
    fn resource_stack_reads_every_copy_in_order_and_skips_oversized_entries() {
        let base = ResourceSource::indexed(BTreeMap::from([
            (
                "data/demo/config.json".to_owned(),
                Resource::bytes(b"base".to_vec()),
            ),
            (
                "data/demo/only-base.json".to_owned(),
                Resource::bytes(b"base-only".to_vec()),
            ),
        ]));
        let low = ResourceSource::indexed(BTreeMap::from([(
            "data/demo/config.json".to_owned(),
            Resource::bytes(b"low".to_vec()),
        )]));
        let high = ResourceSource::indexed(BTreeMap::from([(
            "data/demo/config.json".to_owned(),
            Resource::bytes(b"high-too-big".to_vec()),
        )]));
        let empty = ResourceSource::default();
        let sources = [&base, &empty, &low, &high];
        assert_eq!(
            read_resource_stack(&sources, "data/demo/config.json", 64),
            vec![b"base".to_vec(), b"low".to_vec(), b"high-too-big".to_vec()]
        );
        // Oversized top copy is left out of the stack rather than failing the whole read.
        assert_eq!(
            read_resource_stack(&sources, "data/demo/config.json", 4),
            vec![b"base".to_vec(), b"low".to_vec()]
        );
        assert_eq!(
            read_resource_stack(&sources, "data/demo/only-base.json", 64),
            vec![b"base-only".to_vec()]
        );
        assert!(read_resource_stack(&sources, "data/demo/missing.json", 64).is_empty());
        assert!(read_resource_stack(&sources, "../data/demo/config.json", 64).is_empty());

        // Layered client source retains underlay + shadowed packs without duplicating passthroughs.
        let layered = ResourceSource::layered_stack(
            BTreeMap::from([
                (
                    "data/demo/config.json".to_owned(),
                    Resource::file(high.clone(), "data/demo/config.json".to_owned()),
                ),
                (
                    "data/demo/only-base.json".to_owned(),
                    Resource::file(base.clone(), "data/demo/only-base.json".to_owned()),
                ),
            ]),
            BTreeMap::from([(
                "data/demo/config.json".to_owned(),
                vec![Resource::file(
                    low.clone(),
                    "data/demo/config.json".to_owned(),
                )],
            )]),
            base.clone(),
        );
        assert_eq!(
            read_resource_stack(&[&layered], "data/demo/config.json", 64),
            vec![b"base".to_vec(), b"low".to_vec(), b"high-too-big".to_vec()]
        );
        assert_eq!(
            read_resource_stack(&[&layered], "data/demo/only-base.json", 64),
            vec![b"base-only".to_vec()]
        );
    }

    #[test]
    fn reload_opens_new_bytes_and_existing_readers_keep_their_snapshot() {
        let fixture = Fixture::new();
        let path = fixture.archive("pack.jar", &[("assets/demo/value.txt", b"before")]);
        let before = ResourceSource::archive(&path).unwrap();
        let shared = before.clone();
        let replacement = fixture.archive(
            "new.jar",
            &[
                ("assets/demo/value.txt", b"after"),
                ("data/demo/new.json", b"new"),
            ],
        );
        fs::rename(&path, fixture.0.join("old.jar")).unwrap();
        fs::rename(replacement, &path).unwrap();
        let after = ResourceSource::archive(&path).unwrap();
        assert_eq!(before.read("assets/demo/value.txt").unwrap(), b"before");
        assert_eq!(shared.read("assets/demo/value.txt").unwrap(), b"before");
        assert_eq!(after.read("assets/demo/value.txt").unwrap(), b"after");
        assert!(before.list("data/").is_empty());
        assert_eq!(after.list("data/"), ["data/demo/new.json"]);
        assert!(!fixture.0.join("assets").exists());
    }

    #[test]
    fn read_stack_handles_prefix_nested_passthrough_and_multi_pack_layers() {
        let base = ResourceSource::indexed(BTreeMap::from([(
            "p/x.txt".to_owned(),
            Resource::bytes(b"base".to_vec()),
        )]));
        // Pass-through through two nested runtime wrappers does not duplicate base bytes.
        let wrap1 = ResourceSource::layered(
            BTreeMap::from([(
                "p/x.txt".to_owned(),
                Resource::file(base.clone(), "p/x.txt".to_owned()),
            )]),
            base.clone(),
        );
        let wrap2 = ResourceSource::layered(
            BTreeMap::from([
                (
                    "p/x.txt".to_owned(),
                    Resource::file(wrap1.clone(), "p/x.txt".to_owned()),
                ),
                ("p/other.txt".to_owned(), Resource::bytes(b"other".to_vec())),
            ]),
            base.clone(),
        );
        assert_eq!(
            read_resource_stack(&[&wrap2], "p/x.txt", 64),
            vec![b"base".to_vec()]
        );

        // Multi-pack stack preserves every intermediate pack copy in priority order, including
        // through `subdirectory("p")`.
        let multi = ResourceSource::layered_stack(
            BTreeMap::from([("p/x.txt".to_owned(), Resource::bytes(b"pack2".to_vec()))]),
            BTreeMap::from([(
                "p/x.txt".to_owned(),
                vec![Resource::bytes(b"pack1".to_vec())],
            )]),
            base,
        );
        let expected = vec![b"base".to_vec(), b"pack1".to_vec(), b"pack2".to_vec()];
        assert_eq!(read_resource_stack(&[&multi], "p/x.txt", 64), expected);
        assert_eq!(
            read_resource_stack(&[&multi.subdirectory("p").unwrap()], "x.txt", 64),
            expected
        );

        // Runtime texture overlays preserve intermediate pack copies for unrelated files and
        // append the runtime override on top when replacing a layered file.
        let root = ResourceRoot::new(PathBuf::from("prepared"), PathBuf::from("cache"), multi)
            .with_runtime_textures(
                BTreeMap::from([("p/runtime.txt".to_owned(), Resource::bytes(b"rt".to_vec()))]),
                Vec::new(),
            );
        assert_eq!(
            read_resource_stack(&[root.source()], "p/x.txt", 64),
            expected
        );
        let replaced = root.with_runtime_textures(
            BTreeMap::from([("p/x.txt".to_owned(), Resource::bytes(b"rt_x".to_vec()))]),
            Vec::new(),
        );
        assert_eq!(
            read_resource_stack(&[replaced.source()], "p/x.txt", 64),
            vec![
                b"base".to_vec(),
                b"pack1".to_vec(),
                b"pack2".to_vec(),
                b"rt_x".to_vec(),
            ]
        );
    }
}

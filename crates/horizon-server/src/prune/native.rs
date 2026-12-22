//! Native chunk storage (`chunks.horizon/` `SectorStore`) pruning.
//!
//! Unlike Anvil, each 32x32 native region stores terrain (`KIND_CHUNK`), cumulative deltas
//! (`KIND_PART`), entities (`KIND_ENTITIES`), and POI (`KIND_POI`) inside a single `r.X.Z.sr`
//! file. Deletions for one region commit atomically via `SectorStore::write` + `sync`
//! (`commit_each_flush = true`, `recover_whole_regions = true`), so no `.horizon-prune`
//! staging journal is created; on interruption, `SectorStore` recovery settles each region
//! whole as either pre- or post-deletion.

use super::{Bits, Chunk, Outcome, Tally, listed, parallel, report, slot, spawn_chunk};
use horizon_chunk_store::{
    KIND_CHUNK, KIND_ENTITIES, KIND_PART, KIND_POI, Key, RecordStore, Write,
    sector::{SectorOptions, SectorStore, format::HEADER_BYTES},
    vfs::{RealVfs, SyncMode, VFile, Vfs},
};
use horizon_platform::world::{
    nbt::Tag,
    world_storage::{
        NATIVE_LEVEL, NATIVE_STORE, StoreDir, require_no_dimension_conversion,
        require_no_prune_transaction, store_dir_kind,
    },
};
use horizon_server_launch::prune::Settings;
use std::{
    collections::{BTreeMap, HashSet},
    fs, io,
    path::{Path, PathBuf},
    sync::Arc,
};

const NATIVE_KINDS: [u8; 4] = [KIND_CHUNK, KIND_PART, KIND_ENTITIES, KIND_POI];
const ANVIL_DIRS: [&str; 3] = ["region", "entities", "poi"];

/// A read-only `Vfs` wrapper for dry runs that opens existing files without requesting write
/// access (and without following symlinks) and refuses every mutating operation.
struct ReadOnlyVfs(RealVfs);

impl Vfs for ReadOnlyVfs {
    fn open(&self, path: &Path, create: bool) -> io::Result<Arc<dyn VFile>> {
        if create {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "read-only dry-run VFS refuses file creation",
            ));
        }
        self.0.open_read_only(path)
    }

    fn open_read_only(&self, path: &Path) -> io::Result<Arc<dyn VFile>> {
        self.0.open_read_only(path)
    }

    fn exists(&self, path: &Path) -> bool {
        self.0.exists(path)
    }

    fn remove(&self, _: &Path) -> io::Result<()> {
        Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "read-only dry-run VFS",
        ))
    }

    fn rename(&self, _: &Path, _: &Path) -> io::Result<()> {
        Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "read-only dry-run VFS",
        ))
    }

    fn list(&self, dir: &Path) -> io::Result<Vec<PathBuf>> {
        self.0.list(dir)
    }

    fn create_dir_all(&self, _: &Path) -> io::Result<Vec<PathBuf>> {
        Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "read-only dry-run VFS",
        ))
    }

    fn sync_dir(&self, _: &Path) -> io::Result<()> {
        Ok(())
    }
}

enum NativeScan {
    Read {
        present: Bits,
        busy: Bits,
        unreadable: u32,
        file_len: u64,
    },
    Failed(String),
}

fn native_inhabited(base: &[u8], delta: Option<&[u8]>, x: i32, z: i32) -> Option<i64> {
    let tag = horizon_chunk_codec::read_tag_for_position(base, delta, x, z).ok()?;
    match tag.tag.get("InhabitedTime") {
        Some(Tag::Long(t)) => Some(*t),
        _ => None,
    }
}

fn scan_native_region(
    store: &SectorStore,
    store_dir: &Path,
    rx: i32,
    rz: i32,
    min_ticks: i64,
) -> NativeScan {
    let result = (|| -> io::Result<NativeScan> {
        let file_len = fs::metadata(store_dir.join(format!("r.{rx}.{rz}.sr")))?.len();
        let keys = store.keys_in_region(KIND_CHUNK, rx, rz)?;
        let (mut present, mut busy, mut unreadable) = (Bits::default(), Bits::default(), 0);
        for key in keys {
            let i = slot((key.x, key.z));
            present.set(i);
            let time = (|| -> Option<i64> {
                let base = store.read(key).ok()??;
                let delta = if horizon_chunk_codec::is_native_record(&base) {
                    store.read(Key::new(KIND_PART, key.x, key.z)).ok()?
                } else {
                    None
                };
                native_inhabited(&base, delta.as_deref(), key.x, key.z)
            })();
            match time {
                Some(t) if t < min_ticks => {}
                Some(_) => busy.set(i),
                None => {
                    busy.set(i);
                    unreadable += 1;
                }
            }
        }
        Ok(NativeScan::Read {
            present,
            busy,
            unreadable,
            file_len,
        })
    })();
    result.unwrap_or_else(|e| NativeScan::Failed(e.to_string()))
}

fn center_for(id: &str, spawn: Chunk) -> Chunk {
    if id == "minecraft:overworld" {
        spawn
    } else {
        (0, 0)
    }
}

/// Verify `store_dir` is a real directory containing only regular, non-symlink files before
/// opening `SectorStore` (preventing symlinked `commit.sec` or region files from being followed).
fn require_flat_native_store(store_dir: &Path) -> Result<(), String> {
    let meta =
        fs::symlink_metadata(store_dir).map_err(|e| format!("{}: {e}", store_dir.display()))?;
    if meta.file_type().is_symlink() || !meta.is_dir() {
        return Err(format!(
            "{} is not a native store directory",
            store_dir.display()
        ));
    }
    for entry in fs::read_dir(store_dir).map_err(|e| format!("{}: {e}", store_dir.display()))? {
        let entry = entry.map_err(|e| format!("{}: {e}", store_dir.display()))?;
        let path = entry.path();
        let file_type = entry
            .file_type()
            .map_err(|e| format!("{}: {e}", path.display()))?;
        if file_type.is_symlink() {
            return Err(format!("symlink inside native store: {}", path.display()));
        }
        if !file_type.is_file() {
            return Err(format!(
                "non-file entry inside native store: {}",
                path.display()
            ));
        }
    }
    Ok(())
}

/// Whether a directory named `region`, `entities`, or `poi` is Anvil chunk storage rather than
/// a dimension folder (such as `my_mod:region` or `my_mod:outer/poi`) holding nested storage.
fn is_anvil_storage_dir(path: &Path) -> Result<bool, String> {
    let meta = fs::symlink_metadata(path).map_err(|e| format!("{}: {e}", path.display()))?;
    if meta.file_type().is_symlink() {
        return Err(format!("symlink below the world root: {}", path.display()));
    }
    if !meta.is_dir() {
        return Ok(true);
    }
    let mut has_subdir = false;
    for entry in fs::read_dir(path).map_err(|e| format!("{}: {e}", path.display()))? {
        let entry = entry.map_err(|e| format!("{}: {e}", path.display()))?;
        let entry_path = entry.path();
        let file_type = entry
            .file_type()
            .map_err(|e| format!("{}: {e}", entry_path.display()))?;
        if file_type.is_symlink() {
            return Err(format!(
                "symlink below the world root: {}",
                entry_path.display()
            ));
        }
        if file_type.is_dir() {
            has_subdir = true;
            continue;
        }
        if entry_path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("mca") || ext.eq_ignore_ascii_case("mcc"))
        {
            return Ok(true);
        }
    }
    Ok(!has_subdir)
}

fn has_anvil_dirs(folder: &Path) -> Result<bool, String> {
    for name in ANVIL_DIRS {
        let path = folder.join(name);
        match fs::symlink_metadata(&path) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(format!("{}: {e}", path.display())),
            Ok(_) => {
                if is_anvil_storage_dir(&path)? {
                    return Ok(true);
                }
            }
        }
    }
    Ok(false)
}

fn native_dimensions(world: &Path, spawn: Chunk) -> Result<Vec<(String, PathBuf, Chunk)>, String> {
    let mut out = Vec::new();
    for (id, folder, check_link) in [
        ("minecraft:overworld", world.to_owned(), false),
        ("minecraft:the_nether", world.join("DIM-1"), true),
        ("minecraft:the_end", world.join("DIM1"), true),
    ] {
        match fs::symlink_metadata(&folder) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            Err(e) => return Err(format!("{}: {e}", folder.display())),
            Ok(meta) if check_link && (meta.file_type().is_symlink() || !meta.is_dir()) => {
                return Err(format!(
                    "{} is not a real dimension directory",
                    folder.display()
                ));
            }
            Ok(_) => {}
        }
        require_no_dimension_conversion(&folder).map_err(|e| e.to_string())?;
        require_no_prune_transaction(&folder).map_err(|e| e.to_string())?;
        let store = folder.join(NATIVE_STORE);
        let has_store = match fs::symlink_metadata(&store) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => false,
            Err(e) => return Err(format!("{}: {e}", store.display())),
            Ok(meta) if meta.file_type().is_symlink() || !meta.is_dir() => {
                return Err(format!(
                    "{} is not a native store directory",
                    store.display()
                ));
            }
            Ok(_) => matches!(
                store_dir_kind(&store).map_err(|e| format!("{}: {e}", store.display()))?,
                StoreDir::Native | StoreDir::Empty
            ),
        };
        if has_anvil_dirs(&folder)? {
            return Err(format!(
                "{}: mixed Anvil and native chunk storage",
                folder.display()
            ));
        }
        if has_store {
            require_flat_native_store(&store)?;
            out.push((id.to_owned(), folder, center_for(id, spawn)));
        }
    }

    let dimensions_root = world.join("dimensions");
    match fs::symlink_metadata(&dimensions_root) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(out),
        Err(e) => return Err(format!("{}: {e}", dimensions_root.display())),
        Ok(meta) if meta.file_type().is_symlink() || !meta.is_dir() => {
            return Err(format!(
                "{} is not a real dimensions directory",
                dimensions_root.display()
            ));
        }
        Ok(_) => {}
    }
    walk_native_dimensions(&dimensions_root, &dimensions_root, 0, spawn, &mut out)?;
    Ok(out)
}

fn walk_native_dimensions(
    dimensions_root: &Path,
    current: &Path,
    depth: usize,
    spawn: Chunk,
    out: &mut Vec<(String, PathBuf, Chunk)>,
) -> Result<(), String> {
    if depth >= 2 {
        require_no_dimension_conversion(current).map_err(|e| e.to_string())?;
        require_no_prune_transaction(current).map_err(|e| e.to_string())?;
    }
    let mut entries: Vec<_> = fs::read_dir(current)
        .map_err(|e| format!("{}: {e}", current.display()))?
        .collect::<io::Result<_>>()
        .map_err(|e| format!("{}: {e}", current.display()))?;
    entries.sort_by_key(|e| e.file_name());

    let mut subdirs = Vec::new();
    let mut has_native_store = false;
    let mut has_anvil_dir = false;

    for entry in entries {
        let path = entry.path();
        let file_type = entry
            .file_type()
            .map_err(|e| format!("{}: {e}", path.display()))?;
        if file_type.is_symlink() {
            return Err(format!("symlink below the world root: {}", path.display()));
        }
        let name = entry.file_name();
        let name_str = name.to_str();
        if depth < 2 {
            if depth == 1 && file_type.is_dir() {
                if name_str == Some(NATIVE_STORE)
                    && store_dir_kind(&path).map_err(|e| format!("{}: {e}", path.display()))?
                        == StoreDir::Dimension
                {
                    subdirs.push(path);
                    continue;
                }
                if name_str.is_some_and(|n| ANVIL_DIRS.contains(&n))
                    && !is_anvil_storage_dir(&path)?
                {
                    subdirs.push(path);
                    continue;
                }
            }
            if matches!(
                name_str,
                Some(
                    "region"
                        | "entities"
                        | "poi"
                        | NATIVE_STORE
                        | ".chunk-convert-to-native"
                        | ".chunk-convert-to-anvil"
                        | ".horizon-prune"
                        | ".horizon-prune-complete"
                )
            ) {
                return Err(format!(
                    "misplaced chunk storage under dimensions/: {}",
                    path.display()
                ));
            }
            if file_type.is_dir() {
                subdirs.push(path);
            }
            continue;
        }
        match name_str {
            Some(NATIVE_STORE) => {
                if !file_type.is_dir() {
                    return Err(format!(
                        "{} is not a native store directory",
                        path.display()
                    ));
                }
                match store_dir_kind(&path).map_err(|e| format!("{}: {e}", path.display()))? {
                    StoreDir::Native | StoreDir::Empty => {
                        require_flat_native_store(&path)?;
                        has_native_store = true;
                    }
                    StoreDir::Dimension => subdirs.push(path),
                }
            }
            Some(folder) if ANVIL_DIRS.contains(&folder) => {
                if is_anvil_storage_dir(&path)? {
                    has_anvil_dir = true;
                } else {
                    subdirs.push(path);
                }
            }
            Some(
                ".horizon-prune"
                | ".horizon-prune-complete"
                | ".chunk-convert-to-native"
                | ".chunk-convert-to-anvil"
                | "chunks.anvil.backup"
                | "chunks.horizon.backup",
            ) => {}
            _ if file_type.is_dir() => subdirs.push(path),
            _ => {}
        }
    }

    if depth >= 2 {
        if has_anvil_dir {
            return Err(format!(
                "{}: mixed Anvil and native chunk storage",
                current.display()
            ));
        }
        if has_native_store {
            let relative = current
                .strip_prefix(dimensions_root)
                .map_err(|e| format!("{}: {e}", current.display()))?;
            let namespace = relative
                .iter()
                .next()
                .and_then(|part| part.to_str())
                .ok_or_else(|| format!("invalid dimension namespace: {}", current.display()))?;
            let rel_path = relative
                .strip_prefix(namespace)
                .map_err(|e| format!("{}: {e}", current.display()))?
                .to_str()
                .ok_or_else(|| format!("invalid dimension path: {}", current.display()))?;
            let id = format!(
                "{namespace}:{}",
                rel_path.replace(std::path::MAIN_SEPARATOR, "/")
            );
            out.push((id.clone(), current.to_path_buf(), center_for(&id, spawn)));
        }
    }

    for subdir in subdirs {
        walk_native_dimensions(dimensions_root, &subdir, depth + 1, spawn, out)?;
    }
    Ok(())
}

fn region_bytes(store_dir: &Path, rks: &[(i32, i32)]) -> u64 {
    rks.iter()
        .filter_map(|&(rx, rz)| fs::metadata(store_dir.join(format!("r.{rx}.{rz}.sr"))).ok())
        .map(|m| m.len())
        .sum()
}

pub(super) fn run_native(
    world: &Path,
    settings: &Settings,
    delete: bool,
    threads: usize,
) -> Result<Outcome, String> {
    let level_path = world.join(NATIVE_LEVEL);
    match fs::symlink_metadata(&level_path) {
        Ok(meta) if !meta.file_type().is_symlink() && meta.is_file() => {}
        Ok(_) => {
            return Err(format!(
                "{} is not a regular native level metadata file",
                level_path.display()
            ));
        }
        Err(e) => return Err(format!("{}: {e}", level_path.display())),
    }

    let started = std::time::Instant::now();
    let mut notes = Vec::new();
    let keep = listed(world, &settings.keep_files, &mut notes)?;
    let spawn = spawn_chunk(world, true);
    let dims = native_dimensions(world, spawn)?;

    // A radius past i32 keeps everything rather than wrapping negative and keeping nothing.
    let r = i64::from(i32::try_from(settings.spawn_radius).unwrap_or(i32::MAX));
    let ring = settings.ring as i32;
    let mut tallies = Vec::new();
    let mut errors = Vec::new();
    let mut committed_chunks = 0_u64;

    for (dim_id, folder, center) in dims {
        let store_dir = folder.join(NATIVE_STORE);
        require_flat_native_store(&store_dir)?;
        let vfs: Arc<dyn Vfs> = if delete {
            Arc::new(RealVfs::new(SyncMode::Full))
        } else {
            Arc::new(ReadOnlyVfs(RealVfs::new(SyncMode::None)))
        };
        let store = SectorStore::open(
            vfs,
            &store_dir,
            SectorOptions {
                commit_each_flush: true,
                recover_whole_regions: true,
                read_only: !delete,
                ..SectorOptions::default()
            },
        )
        .map_err(|e| format!("{dim_id} {}: {e}", store_dir.display()))?;

        let mut rks = store
            .region_keys()
            .map_err(|e| format!("{dim_id} {}: {e}", store_dir.display()))?;
        rks.sort();

        let scans = parallel(&rks, threads, |&(rx, rz)| {
            scan_native_region(&store, &store_dir, rx, rz, settings.min_inhabited_ticks)
        });
        let regions: BTreeMap<Chunk, NativeScan> = rks.iter().copied().zip(scans).collect();

        let near_spawn = |c: Chunk| {
            (i64::from(c.0) - i64::from(center.0)).abs() <= r
                && (i64::from(c.1) - i64::from(center.1)).abs() <= r
        };
        let mine: HashSet<Chunk> = keep
            .iter()
            .filter(|(d, _, _)| *d == dim_id)
            .map(|&(_, x, z)| (x, z))
            .collect();
        let is_listed = |c: Chunk| mine.contains(&c);
        let kept = |c: Chunk| {
            near_spawn(c)
                || is_listed(c)
                || match regions.get(&(c.0 >> 5, c.1 >> 5)) {
                    Some(NativeScan::Read { busy, .. }) => busy.has(slot(c)),
                    Some(NativeScan::Failed(_)) => true,
                    None => false,
                }
        };

        let mut t = Tally::default();
        t.before[0] = region_bytes(&store_dir, &rks);
        let mut work: Vec<(Chunk, Bits)> = Vec::new();
        let mut readable_regions: Vec<(i32, i32)> = Vec::new();

        for (&(rx, rz), scan) in &regions {
            t.files += 1;
            let (present, busy, unreadable, file_len) = match scan {
                NativeScan::Read {
                    present,
                    busy,
                    unreadable,
                    file_len,
                } => {
                    readable_regions.push((rx, rz));
                    (present, busy, *unreadable, *file_len)
                }
                NativeScan::Failed(e) => {
                    errors.push(format!("{dim_id} r.{rx}.{rz}.sr: {e} (left as it is)"));
                    t.skipped += 1;
                    continue;
                }
            };
            t.unreadable += u64::from(unreadable);
            let mut gone = Bits::default();
            for i in (0..1024).filter(|&i| present.has(i)) {
                let c = (rx * 32 + (i % 32) as i32, rz * 32 + (i / 32) as i32);
                t.chunks += 1;
                if is_listed(c) {
                    t.listed += 1;
                } else if near_spawn(c) {
                    t.spawn += 1;
                } else if busy.has(i) {
                    t.busy += 1;
                } else if (-ring..=ring).any(|dx| {
                    (-ring..=ring).any(|dz| {
                        c.0.checked_add(dx)
                            .zip(c.1.checked_add(dz))
                            .is_some_and(kept)
                    })
                }) {
                    t.ring += 1;
                } else {
                    gone.set(i);
                }
            }
            if gone.count() == 0 {
                continue;
            }
            t.pruned += u64::from(gone.count());
            let has_retained = NATIVE_KINDS.iter().any(|&kind| {
                store
                    .keys_in_region(kind, rx, rz)
                    .map(|keys| keys.into_iter().any(|k| !gone.has(slot((k.x, k.z)))))
                    .unwrap_or(true)
            });
            t.emptied += u64::from(!has_retained);
            if !delete {
                let mut est = 0_u64;
                for i in (0..1024).filter(|&i| gone.has(i)) {
                    let cx = rx * 32 + (i % 32) as i32;
                    let cz = rz * 32 + (i / 32) as i32;
                    for kind in NATIVE_KINDS {
                        if let Ok(Some(bytes)) = store.record_disk_bytes(Key::new(kind, cx, cz)) {
                            est = est.saturating_add(bytes);
                        }
                    }
                }
                t.freed[0] += est.min(file_len.saturating_sub(HEADER_BYTES));
            }
            work.push(((rx, rz), gone));
        }

        if delete {
            for &((rx, rz), ref gone) in &work {
                let mut batch: Vec<Write<'_>> = Vec::with_capacity(gone.count() as usize * 4);
                for i in (0..1024).filter(|&i| gone.has(i)) {
                    let cx = rx * 32 + (i % 32) as i32;
                    let cz = rz * 32 + (i / 32) as i32;
                    for kind in NATIVE_KINDS {
                        batch.push((Key::new(kind, cx, cz), None));
                    }
                }
                let commit_result = store.write(&batch).and_then(|()| store.sync());
                if let Err(e) = commit_result {
                    return Err(format!(
                        "Chunk prune failed in {dim_id} r.{rx}.{rz}.sr: {e}. {committed_chunks} chunks committed before this region; this region may or may not have committed or rolled back. No successful deletion report was produced."
                    ));
                }
                committed_chunks += u64::from(gone.count());
            }
            if !readable_regions.is_empty() {
                store.maintain_regions(&readable_regions).map_err(|e| {
                    format!(
                        "Chunk prune compaction failed in {dim_id}: {e}. {committed_chunks} chunks committed before compaction failed."
                    )
                })?;
            }
            store
                .close()
                .map_err(|e| format!("Chunk prune close failed in {dim_id}: {e}"))?;
            drop(store);
            let after_bytes = region_bytes(&store_dir, &rks);
            t.freed[0] = t.before[0].saturating_sub(after_bytes);
        }

        tallies.push((dim_id, t));
    }

    let seconds = started.elapsed().as_secs();
    Ok(report(
        settings, delete, spawn, &tallies, &notes, &errors, seconds,
    ))
}

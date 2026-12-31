use super::*;

/// `RegionFileStorage.MAX_CACHE_SIZE`: the region files of a folder kept
/// open. Each holds a file descriptor: kept for every region ever visited,
/// a server whose players travel runs out of them (`Too many open files`).
pub(super) const MAX_OPEN_REGIONS: usize = 256;

impl RegionFiles {
    #[cfg(test)]
    pub(super) fn is_empty(&self) -> bool {
        self.regions.is_empty()
    }
    /// The open region files.
    #[cfg(test)]
    pub(super) fn open(&self) -> usize {
        self.regions.values().filter(|(r, ..)| r.is_some()).count()
    }
    /// The region as cached, `None` when its file must be opened first: it was
    /// not asked for yet, or is missing and `create` makes it.
    pub(super) fn find(
        &mut self,
        key: (i32, i32),
        create: bool,
    ) -> Option<Option<Arc<Mutex<RegionFile>>>> {
        self.clock += 1;
        let (cached, used, _) = self.regions.get_mut(&key)?;
        if cached.is_none() && create {
            return None;
        }
        *used = self.clock;
        Some(cached.clone())
    }
    /// Whether the region is in the cache and has no place for `chunk`: known
    /// without its file, which the writer keeps locked while it syncs a batch.
    /// A record being written is in `SaveDir::pending` until the region holds
    /// it. A file a panic left locked is not trusted, so its error is reported.
    pub(super) fn lacks(&mut self, chunk: ChunkPos) -> bool {
        let region = chunk.region();
        self.clock += 1;
        let Some((file, used, held)) = self.regions.get_mut(&(region.x, region.z)) else {
            return false;
        };
        *used = self.clock;
        file.as_ref()
            .is_none_or(|file| !file.is_poisoned() && !held.holds(chunk))
    }
    /// Whether a region can leave the cache. One a reader or the writer still
    /// holds stays: closing it under them would let a second handle read a
    /// header older than its sectors. So does one with changes a failed sync
    /// left staged: opened again, it would take the header in the file, maybe
    /// not the one on the disk, and reuse sectors that header on the disk
    /// still names.
    pub(super) fn closable((region, ..): &CachedRegion) -> bool {
        region.as_ref().is_none_or(|r| {
            Arc::strong_count(r) == 1 && r.try_lock().is_ok_and(|r| !r.has_staged_changes())
        })
    }
    /// Whether a failed sync left the region something to finish, which only
    /// its own handle knows.
    pub(super) fn unfinished((region, ..): &CachedRegion) -> bool {
        region
            .as_ref()
            .is_some_and(|r| r.try_lock().is_ok_and(|r| r.needs_sync()))
    }
    /// Only `/pregen` keeps recently used files for the next strip.
    /// A file with a sync to finish stays open so its next write can retry.
    pub(super) fn close_unused(&mut self, past: Option<&dyn Fn(i32, i32) -> bool>) {
        let before = std::mem::replace(&mut self.closed_at, self.clock);
        self.regions.retain(|&(x, z), region| {
            if let Some(past) = past {
                let (x0, last_row) = (x << 5, (z << 5) + 31);
                if region.1 > before || !(x0..x0 + 32).any(|x| past(x, last_row)) {
                    return true;
                }
            }
            !Self::closable(region) || Self::unfinished(region)
        });
    }
    /// Close the least recently used regions until there is room for one
    /// more, as `RegionFileStorage.getRegionFile` does, and those with a sync
    /// to finish last.
    pub(super) fn make_room(&mut self) {
        while self.regions.len() >= MAX_OPEN_REGIONS {
            let oldest = self
                .regions
                .iter()
                .filter(|(_, region)| Self::closable(region))
                .min_by_key(|(_, region)| (Self::unfinished(region), region.1))
                .map(|(key, _)| *key);
            let Some(key) = oldest else {
                return;
            };
            self.regions.remove(&key);
        }
    }
}

/// The region file at `path` through the cache, which readers and the writer
/// share, so a read never sees a header older than the sectors it points to.
/// `create` makes a missing file (for a write); otherwise a missing file is
/// `None`, until a write creates it.
pub(super) fn cached_region(
    cache: &RegionCache,
    key: (i32, i32),
    path: &Path,
    create: bool,
) -> Result<Option<Arc<Mutex<RegionFile>>>> {
    let lock = || cache.lock().map_err(|_| "region cache poisoned");
    let opening = {
        let mut cache = lock()?;
        if let Some(cached) = cache.find(key, create) {
            return Ok(cached);
        }
        Arc::clone(&cache.opening)
    };
    // The disk is not waited for under the cache's lock: other regions, and
    // this one while it is still known to be missing, are answered meanwhile.
    let _opening = opening.lock().map_err(|_| "region cache poisoned")?;
    {
        let mut cache = lock()?;
        if let Some(cached) = cache.find(key, create) {
            return Ok(cached);
        }
        cache.make_room();
    }
    // `open_writable` makes the missing folders, and the region's first
    // sync makes their names durable with the file's.
    // A file this process can't write (a read-only world) is still read.
    let region = match RegionFile::open_writable(path, create) {
        Err(e) if !create && e.kind() == std::io::ErrorKind::PermissionDenied => {
            RegionFile::open(path)
        }
        other => other,
    };
    let (region, held) = match region {
        Ok(r) => {
            let held = r.held_chunks();
            (Some(Arc::new(Mutex::new(r))), held)
        }
        Err(e) if !create && e.kind() == std::io::ErrorKind::NotFound => (None, Arc::default()),
        Err(e) => return Err(e.into()),
    };
    let mut cache = lock()?;
    cache.clock += 1;
    let now = cache.clock;
    cache.regions.insert(key, (region.clone(), now, held));
    Ok(region)
}
/// Write `records` into the region files of `folder` in place, as vanilla's
/// `RegionFile.write` does: each chunk takes free sectors and the header
/// then points to it; the region's other chunks are not touched. `None`
/// clears a chunk. The chunks are encoded and compressed before their region
/// is locked for the writes (`compress_records`), and each region is flushed
/// to the disk once.
#[cfg(test)]
pub(super) fn write_region_records(
    root: &Path,
    cache: &RegionCache,
    folder: &str,
    backend: Option<&dyn Backend>,
    records: &[((i32, i32), &Record)],
) -> Result<()> {
    let mut failures = WriteFailures::default();
    write_region_batch(root, cache, folder, backend, records, &mut failures);
    match failures
        .batch
        .or_else(|| failures.records.into_values().next())
    {
        Some(error) => Err(error.into()),
        None => Ok(()),
    }
}

/// Successful records need no bookkeeping. Rejecting a single encoding
/// preserves its snapshot; only an I/O failure poisons the writer barrier.
#[derive(Default)]
pub(super) struct WriteFailures {
    pub(super) records: HashMap<(i32, i32), String>,
    /// Written successfully with a fallback. Only the intended snapshot is still owed.
    pub(super) deferred: HashSet<(i32, i32)>,
    pub(super) batch: Option<String>,
    /// The records of one region file are written all or none: one may only lose what another gets.
    pub(super) whole_files: bool,
}

impl WriteFailures {
    pub(super) fn reject(
        &mut self,
        folder: &str,
        (x, z): (i32, i32),
        error: impl std::fmt::Display,
    ) {
        self.records
            .insert((x, z), format!("{folder} record {x},{z}: {error}"));
    }

    pub(super) fn fail(&mut self, keys: impl Iterator<Item = (i32, i32)>, error: String) {
        for key in keys {
            self.records.entry(key).or_insert_with(|| error.clone());
        }
        self.batch.get_or_insert(error);
    }
}

pub(super) fn write_region_batch(
    root: &Path,
    cache: &RegionCache,
    folder: &str,
    backend: Option<&dyn Backend>,
    records: &[((i32, i32), &Record)],
    failures: &mut WriteFailures,
) {
    if records.is_empty() {
        return;
    }
    if let Some(backend) = backend {
        let tags: Vec<_> = records
            .iter()
            .map(|(_, record)| {
                record.ensure_saveable()?;
                Ok(match record {
                    Record::Chunk(..) | Record::Delete => None,
                    _ => std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| record.tag()))
                        .map_err(|_| std::io::Error::other("record encoder panicked"))?,
                })
            })
            .collect::<Vec<std::io::Result<_>>>();
        let mut backend_records = Vec::with_capacity(records.len());
        let mut provenance = false;
        for ((key, record), tag) in records.iter().zip(&tags) {
            let tag = match tag {
                Ok(tag) => tag,
                Err(error) => {
                    failures.reject(folder, *key, error);
                    continue;
                }
            };
            let record = match record {
                Record::Chunk(chunk, encoding, blending) => {
                    provenance |= encoding.provenance;
                    BackendRecord::Chunk(
                        chunk,
                        BackendContext {
                            registry: &encoding.registry,
                            biomes: &encoding.biomes,
                            tables: encoding.tables.as_deref(),
                            shape: encoding.shape,
                        },
                        blending.as_deref(),
                    )
                }
                Record::Delete => BackendRecord::Delete,
                Record::Tag(_)
                | Record::Entities(..)
                | Record::Limbo(..)
                | Record::Proto(..)
                | Record::Poi(..) => match tag {
                    Some(tag) => BackendRecord::Tag(tag),
                    None => BackendRecord::Delete,
                },
            };
            backend_records.push((*key, record));
        }
        if !backend_records.is_empty()
            && let Err(error) = crate::lan::provenance::maybe_disk_codec(provenance, || {
                let mut reject = |key, error: &std::io::Error| failures.reject(folder, key, error);
                if folder == "entities" {
                    let data = records
                        .iter()
                        .filter_map(|(key, record)| {
                            let data = record.entity_data();
                            (!data.is_empty()).then_some((*key, data))
                        })
                        .collect();
                    backend.write_entity_batch(&backend_records, &data, &mut reject)
                } else {
                    backend.write_batch(folder, &backend_records, &mut reject)
                }
            })
        {
            failures.fail(
                backend_records.iter().map(|(key, _)| *key),
                error.to_string(),
            );
        }
        return;
    }
    let timestamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as u32);
    #[cfg(test)]
    let timestamp = (cache.lock().ok())
        .and_then(|cache| cache.second)
        .unwrap_or(timestamp);
    let compressed = if folder == "entities" {
        compression_pool::compress_entity_records(records, timestamp)
    } else {
        compress_records(records, timestamp)
    };
    let mut by_region: BTreeMap<(i32, i32), Vec<(ChunkPos, Option<ChunkRecord>)>> = BTreeMap::new();
    // Files one of whose records does not encode.
    let mut spoiled = HashSet::new();
    for (&((x, z), _), record) in records.iter().zip(compressed) {
        let record = match record {
            Ok(record) => record,
            Err(e) => {
                failures.reject(folder, (x, z), e);
                spoiled.insert((x >> 5, z >> 5));
                continue;
            }
        };
        by_region
            .entry((x >> 5, z >> 5))
            .or_default()
            .push((ChunkPos::new(x, z), record));
    }
    for ((rx, rz), mut list) in by_region {
        // An oversized record replaces its `.mcc` as it is written, which a discard cannot take back: those go last,
        // and nothing is written after a record that failed.
        if failures.whole_files {
            list.sort_by_key(|(_, record)| record.as_ref().map_or(0, |r| r.compressed.len()));
        }
        #[cfg(any(test, feature = "test-failing-writes"))]
        if together::faults::refused(root, folder, (rx, rz)) {
            for (pos, _) in &list {
                failures.reject(folder, (pos.x, pos.z), "refused by a test");
            }
            continue;
        }
        if failures.whole_files && spoiled.contains(&(rx, rz)) {
            let keys = list.iter().map(|(pos, _)| (pos.x, pos.z));
            failures.fail(
                keys,
                format!("{folder} region {rx},{rz}: a record of it does not encode"),
            );
            continue;
        }
        let path = region_path(root, folder, rx, rz);
        // Clearing chunks of a region that doesn't exist changes nothing.
        let create = list.iter().any(|(_, r)| r.is_some());
        let keys = || list.iter().map(|(pos, _)| (pos.x, pos.z));
        let region = match cached_region(cache, (rx, rz), &path, create) {
            Ok(Some(region)) => region,
            Ok(None) => continue,
            Err(e) => {
                failures.fail(keys(), format!("{folder} region {rx},{rz}: {e}"));
                continue;
            }
        };
        let Ok(mut locked) = region.lock() else {
            failures.fail(
                keys(),
                format!("{folder} region {rx},{rz}: region file poisoned"),
            );
            continue;
        };
        let _writing = far_regions::writing(cache, (rx, rz));
        let (mut changed, mut refused) = (false, false);
        for (pos, record) in &list {
            let result = match record {
                Some(record) => locked.write(*pos, record).map(|()| true),
                None => locked.clear(*pos, timestamp),
            };
            #[cfg(any(test, feature = "test-failing-writes"))]
            let result =
                match together::faults::refused(root, together::faults::RECORD, (pos.x, pos.z)) {
                    true => Err(std::io::Error::other("refused by a test")),
                    false => result,
                };
            match result {
                Ok(written) => changed |= written,
                Err(e) => {
                    refused = true;
                    failures.fail(
                        std::iter::once((pos.x, pos.z)),
                        format!("{folder} record {},{}: {e}", pos.x, pos.z),
                    );
                    if failures.whole_files {
                        break;
                    }
                }
            }
        }
        if refused && failures.whole_files {
            locked.discard();
            let keys = list.iter().map(|(pos, _)| (pos.x, pos.z));
            failures.fail(
                keys,
                format!("{folder} region {rx},{rz}: not all of it could be written"),
            );
            continue;
        }
        // A clear retried after a failed sync changes nothing: the header in
        // memory has the chunk gone already, but only a sync puts it on the
        // disk.
        let staged = changed || locked.has_staged_changes();
        // Chunks of this region load and generate while the disk works.
        drop(locked);
        let durable = horizon_world::region::sync_chunk_writes();
        if staged && let Err(e) = RegionFile::sync_shared(&region, durable) {
            failures.fail(keys(), format!("{folder} region {rx},{rz}: {e}"));
        }
        if staged && !durable {
            let mut cache = cache
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            cache.behind.insert((rx, rz));
        }
    }
}

/// Put on the disk what `folder`'s region files were given without waiting for it, as
/// `RegionFileStorage.flush` does with `syncChunkWrites` off. A file that fails stays for the next
/// call.
pub(super) fn sync_behind(root: &Path, cache: &RegionCache, folder: &str) -> Result<()> {
    let lock = || {
        cache
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    };
    let behind = std::mem::take(&mut lock().behind);
    let (mut result, mut written) = (Ok(()), Vec::new());
    for (rx, rz) in behind {
        let path = region_path(root, folder, rx, rz);
        let synced = std::fs::OpenOptions::new()
            .write(true)
            .open(&path)
            .and_then(|file| file.sync_data());
        match synced {
            Ok(()) => written.push(((rx, rz), path)),
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                lock().behind.insert((rx, rz));
                result = Err(format!("{folder} region {rx},{rz}: {e}").into());
            }
            Err(_) => {}
        }
    }
    let (keys, paths): (Vec<_>, Vec<_>) = written.into_iter().unzip();
    if !paths.is_empty()
        && let Err(e) = horizon_world::region::sync_names(&root.join(folder), &paths)
    {
        lock().behind.extend(keys);
        result = Err(format!("the {folder} folder: {e}").into());
    }
    result
}

/// `job(i)` for every `i` below `count`, in order, shared between this thread
/// and up to `helpers - 1` scoped threads, each taking the next index as it
/// finishes one. A helper the system refuses to start (`start` false, or a
/// container at its limit of threads: EAGAIN) leaves its share to the
/// others: this thread does all of it at worst, and never panics for it, as
/// `thread::scope`'s own `spawn` would, which stopped the region writer.
#[cfg(test)]
pub(super) fn share_out<R: Send>(
    count: usize,
    helpers: usize,
    job: impl Fn(usize) -> R + Sync,
    mut start: impl FnMut() -> bool,
) -> Vec<R> {
    let next = std::sync::atomic::AtomicUsize::new(0);
    let work = || {
        let mut out = Vec::new();
        loop {
            let i = next.fetch_add(1, Ordering::Relaxed);
            if i >= count {
                return out;
            }
            out.push((i, job(i)));
        }
    };
    let mut done: Vec<(usize, R)> = std::thread::scope(|scope| {
        let threads: Vec<_> = (1..helpers)
            .filter(|_| start())
            .filter_map(|_| std::thread::Builder::new().spawn_scoped(scope, work).ok())
            .collect();
        let mut done = work();
        for t in threads {
            done.extend(t.join().unwrap_or_else(|e| std::panic::resume_unwind(e)));
        }
        done
    });
    done.sort_unstable_by_key(|(i, _)| *i);
    done.into_iter().map(|(_, r)| r).collect()
}

pub(super) fn region_path(root: &Path, folder: &str, rx: i32, rz: i32) -> PathBuf {
    root.join(format!("{folder}/r.{rx}.{rz}.mca"))
}

/// A queued POI record as it is written: claims kept from the saved one, and
/// a chunk that lost its last POI gets an empty one, as vanilla trusts a
/// saved section. None when the chunk never had any.
pub(super) fn resolve_poi(
    root: &Path,
    cache: &RegionCache,
    backend: Option<&dyn Backend>,
    (x, z): (i32, i32),
    record: &Record,
) -> Result<Option<Record>> {
    let Record::Poi(chunk, tables, professions, taken) = record else {
        return Ok(Some(record.clone()));
    };
    // A failed read is not an absent record: overwriting it would discard claims.
    let old = read_region_record(root, cache, backend, "poi", x, z)
        .and_then(|old| {
            old.map(|mut old| {
                upgrade_record(Folder::Poi, &mut old, || None)?;
                if backend.is_some() {
                    validate_saved_poi_sections(&old)?;
                }
                Ok(old)
            })
            .transpose()
        })
        .inspect_err(|e| {
            if let Some(backend) = backend
                && backend.storage_failure().is_none()
            {
                backend.fail_read("poi", x, z, e);
            }
        })?;
    let tag = match (
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            encode_poi(chunk, tables, professions.as_deref(), taken.as_deref())
        }))
        .map_err(|_| "POI encoder panicked")?,
        old,
    ) {
        // With no claim snapshot installed the rewrite keeps the saved file's
        // counts; with one, the encoded counts are the live ones already.
        (Some(mut tag), Some(old)) if taken.is_none() => {
            keep_claims(&mut tag, &old);
            tag
        }
        (Some(tag), _) => tag,
        (None, Some(_)) => poi_root(Compound::new()),
        (None, None) => return Ok(None),
    };
    Ok(Some(Record::Tag(Arc::new(tag))))
}
/// A saved record that did not read, already reported.
#[derive(Debug)]
pub(super) struct Unread {
    /// The record may well be whole: the system did not give it, it is past Horizon's limits,
    /// or its upgrade failed.
    pub(super) whole: bool,
}
/// Whether a record did not read because its bytes are bad. Vanilla makes such a chunk
/// again (`ChunkMap.handleChunkLoadFailure`) and saves over it.
pub(super) fn is_damaged(error: &(dyn std::error::Error + 'static)) -> bool {
    use std::io::ErrorKind::{InvalidData, InvalidInput, UnexpectedEof};
    error.downcast_ref::<std::io::Error>().is_some_and(|e| {
        matches!(e.kind(), InvalidData | InvalidInput | UnexpectedEof)
            && !e.to_string().ends_with("limit exceeded")
    })
}
/// `SerializableChunkData.read`: a chunk saved in another chunk's slot (a copied region file, or a
/// header left stale by a power cut) belongs to the slot it was read from. Under its own position
/// the streamer would wait for the slot's chunk for ever.
///
/// Its scheduled ticks go: `parse` has kept only those in the chunk it names, and none of them is
/// in this one.
pub(super) fn relocate_chunk(record: &mut NamedTag, x: i32, z: i32) {
    let (Some(&Tag::Int(saved_x)), Some(&Tag::Int(saved_z))) =
        (record.tag.get("xPos"), record.tag.get("zPos"))
    else {
        return;
    };
    if (saved_x, saved_z) == (x, z) {
        return;
    }
    log::error!(
        "Chunk file at [{x}, {z}] is in the wrong location; relocating. (Expected [{x}, {z}], got [{saved_x}, {saved_z}])"
    );
    if let Tag::Compound(fields) = &mut record.tag {
        fields.insert("xPos".into(), Tag::Int(x));
        fields.insert("zPos".into(), Tag::Int(z));
        for ticks in ["block_ticks", "fluid_ticks"] {
            fields.remove(&ticks.into());
        }
    }
}
pub(super) fn read_entity_record(
    root: &Path,
    cache: &RegionCache,
    backend: Option<&dyn Backend>,
    x: i32,
    z: i32,
    data: &mut EntityData,
) -> Result<Option<NamedTag>> {
    if let Some(backend) = backend {
        return backend.read_entities(x, z, data);
    }
    read_region_file(root, cache, "entities", x, z, |record| {
        let (root, order) =
            record.nbt_with_field_order(Limits::chunks(), crate::entity_nbt::CUSTOM_DATA_NAME)?;
        *data = EntityData::capture(&root.tag, &order);
        Ok(root)
    })
}

pub(super) fn read_region_record(
    root: &Path,
    cache: &RegionCache,
    backend: Option<&dyn Backend>,
    folder: &str,
    x: i32,
    z: i32,
) -> Result<Option<NamedTag>> {
    if let Some(backend) = backend {
        return backend.read_tag(folder, x, z);
    }
    read_region_file(root, cache, folder, x, z, |record| {
        record.nbt(Limits::chunks())
    })
}

/// [`read_region_record`] from the region file, read by `decode`.
pub(super) fn read_region_file(
    root: &Path,
    cache: &RegionCache,
    folder: &str,
    x: i32,
    z: i32,
    decode: impl FnOnce(ChunkRecord) -> std::io::Result<NamedTag>,
) -> Result<Option<NamedTag>> {
    let chunk = ChunkPos::new(x, z);
    if cache
        .lock()
        .map_err(|_| "region cache poisoned")?
        .lacks(chunk)
    {
        return Ok(None);
    }
    let key = (x >> 5, z >> 5);
    let path = region_path(root, folder, key.0, key.1);
    let Some(region) = cached_region(cache, key, &path, false)? else {
        return Ok(None);
    };
    read_anvil_record(&region, chunk, decode)
}

pub(super) fn read_anvil_record(
    region: &Mutex<RegionFile>,
    position: ChunkPos,
    decode: impl FnOnce(ChunkRecord) -> std::io::Result<NamedTag>,
) -> Result<Option<NamedTag>> {
    let record = region
        .lock()
        .map_err(|_| "region file poisoned")?
        .read(position)?;
    Ok(record.map(decode).transpose()?)
}

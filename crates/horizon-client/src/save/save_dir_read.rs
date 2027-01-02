use super::*;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Probe {
    Lookup,
    Prefetch,
    Startup,
}

impl SaveDir {
    /// Every chunk coordinate already persisted on disk for this dimension.
    /// Reads only the 4 KiB Anvil location header per region file,
    /// or queries the native chunk store index when a backend is active.
    pub fn saved_chunk_positions(&self) -> Result<Vec<ChunkPos>> {
        if let Some(backend) = &self.backend {
            return Ok(backend
                .saved_chunk_positions()?
                .into_iter()
                .map(|(x, z)| ChunkPos::new(x, z))
                .collect());
        }
        let region_dir = self.root.join("region");
        let entries = match fs::read_dir(&region_dir) {
            Ok(entries) => entries,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(e.into()),
        };
        let mut out = Vec::new();
        let mut header = [0u8; 4096];
        for entry in entries {
            let entry = entry?;
            let name = entry.file_name();
            let Some(name) = name.to_str() else {
                continue;
            };
            let Some(rest) = name.strip_prefix("r.").and_then(|s| s.strip_suffix(".mca")) else {
                continue;
            };
            let Some((rx_s, rz_s)) = rest.split_once('.') else {
                continue;
            };
            let (Ok(rx), Ok(rz)) = (rx_s.parse::<i32>(), rz_s.parse::<i32>()) else {
                continue;
            };
            let mut file = fs::File::open(entry.path())?;
            std::io::Read::read_exact(&mut file, &mut header)?;
            for (slot, &chunk_bytes) in header.as_chunks::<4>().0.iter().enumerate() {
                if u32::from_be_bytes(chunk_bytes) != 0 {
                    let lx = (slot & 31) as i32;
                    let lz = (slot >> 5) as i32;
                    let x = rx.checked_mul(32).ok_or("region x out of range")?;
                    let z = rz.checked_mul(32).ok_or("region z out of range")?;
                    out.push(ChunkPos::new(x + lx, z + lz));
                }
            }
        }
        Ok(out)
    }
    /// Share a blender scan with point lookups. Register it before reading:
    /// pending writes can already be ahead of the header, and later writes
    /// mark the bit stale even if the scan has yet to publish its result.
    pub(crate) fn share_old_scan(&self, rx: i32, rz: i32, bits: Arc<OnceLock<[u64; 16]>>) {
        let Ok(pending) = self.pending.lock() else {
            return;
        };
        let mut scan = OldScan {
            bits,
            stale: [0; 16],
        };
        if !pending.is_empty() {
            for z in 0..32 {
                for x in 0..32 {
                    let (x, z) = ((rx << 5) + x, (rz << 5) + z);
                    if pending.contains_key(&(Folder::Region, x, z)) {
                        scan.forget(x, z);
                    }
                }
            }
        }
        let mut cache = self.old_chunks.lock().unwrap();
        if cache.scans.len() >= 1024 {
            cache.scans.clear();
        }
        cache.scans.insert((rx, rz), scan);
    }
    /// The chunks of a region file that an older version generated, as
    /// `IOWorker.createOldDataForRegion` finds them (bit `x + z * 32`): saved
    /// before DataVersion 5122, or with `blending_data`.
    pub fn old_chunk_bits(&self, rx: i32, rz: i32) -> [u64; 16] {
        let mut bits = [0u64; 16];
        let present: Vec<ChunkPos> = match &self.backend {
            Some(backend) => backend
                .region_chunks(rx, rz)
                .unwrap_or_default()
                .into_iter()
                .map(|(x, z)| ChunkPos::new(x, z))
                .collect(),
            None => {
                let Ok(region) = RegionFile::open(self.region_path("region", rx, rz)) else {
                    return bits;
                };
                region.chunks().map(|(pos, _)| pos).collect()
            }
        };
        for pos in present {
            // `IOWorker` reads the record as saved, before any upgrade.
            let Some(root) = self.read_record_raw("region", pos.x, pos.z) else {
                continue;
            };
            if record_is_old(&root) {
                let index = ((pos.x & 31) + (pos.z & 31) * 32) as usize;
                bits[index / 64] |= 1 << (index % 64);
            }
        }
        bits
    }
    /// Whether the saved chunk at `x, z` is old ([`Self::old_chunk_bits`]'s test), from its
    /// record alone: false for a chunk not saved.
    pub fn is_old_chunk(&self, x: i32, z: i32) -> bool {
        self.old_chunk_probe(x, z, Probe::Lookup).unwrap_or(false)
    }

    pub(crate) fn warm_map_chunk(&self, chunk: ChunkPos) {
        self.old_chunk_probe(chunk.x, chunk.z, Probe::Startup);
    }

    /// Keep a distant search out of the gameplay file cache. A speculative read
    /// must neither report failures nor read a native backend out of order.
    /// On a race or error the search itself takes the usual locked path.
    fn old_chunk_probe(&self, x: i32, z: i32, mode: Probe) -> Option<bool> {
        let prefetch = mode != Probe::Lookup;
        let key = (x, z);
        let sequence = {
            let cache = self.old_chunks.lock().ok()?;
            if let Some(old) = cache.get(x, z)
                // A dense blending scan knows the age but not the starts.
                && (!prefetch || !old || cache.single.contains_key(&key))
            {
                return Some(old);
            }
            self.sequence.load(Ordering::Relaxed)
        };
        if self
            .pending
            .lock()
            .ok()?
            .contains_key(&(Folder::Region, x, z))
        {
            if prefetch {
                return None;
            }
            return self
                .try_read_record_raw("region", x, z)
                .ok()
                .map(|root| root.is_some_and(|root| record_is_old(&root)));
        }
        let probe = match self.anvil_old_chunk(x, z, mode) {
            Some(probe) => probe,
            None if prefetch => return None,
            None => OldProbe {
                old: self
                    .try_read_record_raw("region", x, z)
                    .ok()?
                    .is_some_and(|root| record_is_old(&root)),
                starts: None,
            },
        };
        let old = probe.old;
        // A newly registered write also invalidates a read still in flight.
        let mut cache = self.old_chunks.lock().ok()?;
        if self.sequence.load(Ordering::Relaxed) == sequence {
            // Enough for three full radius-50 searches. Each answer holds
            // at most eight names and 256 bytes of key text.
            if cache.single.len() >= 32768 {
                if mode == Probe::Startup {
                    return Some(old);
                }
                cache.single.clear();
            }
            cache.single.insert(key, probe);
        }
        Some(old)
    }

    pub(crate) fn may_have_saved_start(&self, x: i32, z: i32, names: &[String]) -> bool {
        let Ok(cache) = self.old_chunks.lock() else {
            return true;
        };
        cache
            .single
            .get(&(x, z))
            .and_then(|probe| probe.starts.as_ref())
            .is_none_or(|starts| starts.iter().any(|key| names.contains(key)))
    }

    fn anvil_old_chunk(&self, x: i32, z: i32, mode: Probe) -> Option<OldProbe> {
        if self.backend.is_some() {
            return None;
        }
        let region = (x >> 5, z >> 5);
        // As in far_region_record, a write can move a record and reuse its
        // sectors. Check its stamp on both sides of the independent read.
        let stamp = |files: &RegionFiles| files.written.get(&region).copied().unwrap_or(0);
        let (before, cached) = {
            let files = self.regions.lock().ok()?;
            (
                stamp(&files),
                files.regions.get(&region).map(|r| r.0.clone()),
            )
        };
        let pos = ChunkPos::new(x, z);
        let record = match cached {
            // The idle worker must never hold a gameplay file across I/O.
            Some(_) if mode == Probe::Startup => return None,
            Some(None) => None,
            Some(Some(file)) => file.try_lock().ok()?.read(pos).ok()?,
            None => {
                if before & 1 != 0 {
                    return None;
                }
                let path = self.region_path("region", region.0, region.1);
                let record = match RegionFile::open(path) {
                    Ok(mut file) => file.read(pos).ok()?,
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
                    Err(_) => return None,
                };
                if stamp(&*self.regions.lock().ok()?) != before {
                    return None;
                }
                record
            }
        };
        let Some(record) = record else {
            // Do not fill the cache with guesses about unexplored terrain.
            return (mode != Probe::Startup).then(OldProbe::default);
        };
        let (root, mut starts) = record.structure_probe(Limits::chunks()).ok()?;
        let old = record_is_old(&root);
        // From 26.3 through 26.4.1 no chunk fix renames start keys. Older
        // layouts must pass through the normal upgrade before comparison.
        if !old
            || !matches!(
                root.tag.get("DataVersion"),
                Some(Tag::Int(5023..=WORLD_DATA_VERSION))
            )
        {
            starts = None;
        }
        Some(OldProbe { old, starts })
    }

    pub(crate) fn prefetch_old_chunks(&self, chunks: &mut [ChunkPos]) {
        if self.backend.is_none() && chunks.len() >= 8 {
            crate::parallel::par_chunks_mut_on(
                chunks,
                1,
                crate::parallel::helper_lanes().min(8),
                |part| {
                    let c = part[0];
                    self.old_chunk_probe(c.x, c.z, Probe::Prefetch);
                },
            );
        }
    }
    /// A saved chunk brought to the current version, for the readers of its
    /// fields that `load` does not decode (`blending_data`).
    pub fn raw_chunk(&self, x: i32, z: i32) -> Option<NamedTag> {
        self.read_record("region", x, z)
    }
    /// The structure starts of a saved chunk (`structures.starts`), as [`raw_chunk`](Self::raw_chunk)
    /// has them. Resuming the chunks at the edge of a view asks this of every chunk within 8, so
    /// the blocks, light and entities of a current record are read past, not decoded.
    pub fn saved_starts(&self, x: i32, z: i32) -> Option<Compound> {
        let written = self
            .pending
            .lock()
            .is_ok_and(|pending| !pending.contains_key(&(Folder::Region, x, z)));
        let mut root = None;
        if written && self.backend.is_none() {
            let read = read_region_file(&self.root, &self.regions, "region", x, z, |record| {
                record.nbt_entries(Limits::chunks(), &["DataVersion", "structures"])
            });
            root = match read {
                // Not saved: nothing for `raw_chunk` to look up again.
                Ok(None) => return None,
                // An older record's fixes read the whole of it.
                Ok(root) => root.filter(|root| {
                    number(root.tag.get("DataVersion"))
                        .is_some_and(|version| version >= i64::from(WORLD_DATA_VERSION))
                }),
                // `raw_chunk` reads it again and reports the failure.
                Err(_) => None,
            };
        }
        let mut root = root.or_else(|| self.raw_chunk(x, z))?;
        match root.tag.get_mut("structures")?.get_mut("starts")? {
            Tag::Compound(starts) => Some(std::mem::take(starts)),
            _ => None,
        }
    }
    /// The references a saved chunk keeps for its structure start `name`
    /// (`StructureStart.getReferences`, saved as `references`): 0 for a chunk
    /// not saved yet, a start it does not have or one without the field.
    pub fn start_references(&self, x: i32, z: i32, name: &str) -> i32 {
        let Some(root) = self.read_record("region", x, z) else {
            return 0;
        };
        match root
            .tag
            .get("structures")
            .and_then(|s| s.get("starts"))
            .and_then(|s| s.get(name))
            .and_then(|s| s.get("references"))
        {
            Some(Tag::Int(n)) => *n,
            _ => 0,
        }
    }
    /// A record as saved: the pending write first, then the region file.
    pub(super) fn read_record_raw(&self, folder: &str, x: i32, z: i32) -> Option<NamedTag> {
        self.try_read_record_raw(folder, x, z).ok().flatten()
    }
    /// `read_record_raw`, telling a record that isn't there (`Ok(None)`) from a read that failed
    /// (`Err`, already reported): the second may succeed on a later Anvil read.
    pub(super) fn try_read_record_raw(
        &self,
        folder: &str,
        x: i32,
        z: i32,
    ) -> std::result::Result<Option<NamedTag>, Unread> {
        let pending = self
            .pending
            .lock()
            .map_err(|_| Unread { whole: true })?
            .get(&(Folder::of(folder), x, z))
            .map(|(_, r)| r.clone());
        if let Some(record) = pending {
            return Ok(record.tag().map(|t| (*t).clone()));
        }
        let cache = match Folder::of(folder) {
            Folder::Region => &self.regions,
            Folder::Entities => &self.entity_regions,
            Folder::Poi => &self.poi_regions,
        };
        read_region_record(&self.root, cache, self.backend.as_deref(), folder, x, z)
            .inspect(|record| {
                if let Some(root) = record {
                    self.intern_record_fluids(folder, root);
                }
            })
            .map_err(|e| {
                self.report_read_failure(folder, x, z, &e);
                Unread {
                    whole: !is_damaged(e.as_ref()),
                }
            })
    }
    pub(super) fn intern_record_fluids(&self, folder: &str, root: &NamedTag) {
        if self.trusted_fluid_load && folder == "region" {
            intern_saved_fluids(root);
        }
    }
    /// A record brought to the current version (`upgrade_record`); `Err` when that failed.
    pub(super) fn try_read_record(
        &self,
        folder: &str,
        x: i32,
        z: i32,
    ) -> std::result::Result<Option<NamedTag>, Unread> {
        let Some(mut record) = self.try_read_record_raw(folder, x, z)? else {
            return Ok(None);
        };
        match self.upgrade_record(Folder::of(folder), &mut record) {
            Ok(()) => {
                // A native backend refuses such a record instead (`try_load`).
                if self.backend.is_none() && folder == "region" {
                    relocate_chunk(&mut record, x, z);
                }
                Ok(Some(record))
            }
            Err(e) => {
                self.report_read_failure(folder, x, z, &e);
                Err(Unread { whole: true })
            }
        }
    }
    /// A record brought to the current version (`upgrade_record`).
    pub fn read_record(&self, folder: &str, x: i32, z: i32) -> Option<NamedTag> {
        self.try_read_record(folder, x, z).ok().flatten()
    }
    pub(super) fn upgrade_record(&self, folder: Folder, record: &mut NamedTag) -> Result<()> {
        upgrade_record(folder, record, || {
            self.datafix_context
                .get_or_init(|| DatafixContext::of(&self.root))
                .as_ref()
        })?;
        if self.backend.is_some() && folder == Folder::Region {
            validate_saved_chunk_header(record)?;
        }
        Ok(())
    }
    pub fn set_provenance(&self, active: bool) {
        self.provenance
            .store(active, std::sync::atomic::Ordering::Relaxed);
    }

    pub fn provenance_on(&self) -> bool {
        self.provenance.load(std::sync::atomic::Ordering::Relaxed)
    }

    pub fn load(&self, x: i32, z: i32, registry: &BlockRegistry, biomes: &Biomes) -> Option<Chunk> {
        self.try_load(x, z, registry, biomes).ok().flatten()
    }
    /// Decode an already-read Anvil record without opening its region again.
    pub fn decode_anvil_record(
        &self,
        record: &ChunkRecord,
        registry: &BlockRegistry,
        biomes: &Biomes,
    ) -> Result<Option<Chunk>> {
        let mut root = record.nbt(Limits::chunks())?;
        self.intern_record_fluids("region", &root);
        self.upgrade_record(Folder::Region, &mut root)?;
        Ok(self.decode_full_chunk(&root, registry, biomes))
    }
    /// `load`, telling a chunk that isn't saved as a full chunk (`Ok(None)`) from a read that
    /// failed (`Err`): a later Anvil read may succeed.
    pub(super) fn try_load(
        &self,
        x: i32,
        z: i32,
        registry: &BlockRegistry,
        biomes: &Biomes,
    ) -> std::result::Result<Option<Chunk>, Unread> {
        let root = if let Some(backend) = &self.backend {
            match self
                .backend_chunk(backend.as_ref(), x, z, registry, biomes, false)
                .map_err(|e| {
                    self.report_read_failure("region", x, z, &e);
                    Unread { whole: false }
                })? {
                Some(BackendChunk::Chunk(chunk)) => return Ok(Some(*chunk)),
                Some(BackendChunk::Tag(root)) => root,
                None => return Ok(None),
            }
        } else {
            let Some(root) = self.try_read_record("region", x, z)? else {
                return Ok(None);
            };
            root
        };
        let Some(chunk) = self.decode_full_chunk(&root, registry, biomes) else {
            if self.backend.is_some()
                && root
                    .tag
                    .get("status")
                    .or_else(|| root.tag.get("Status"))
                    .and_then(|tag| ChunkStatus::from_nbt(tag).ok())
                    == Some(ChunkStatus::Full)
            {
                self.report_read_failure("region", x, z, &"invalid native full chunk record");
                return Err(Unread { whole: false });
            }
            return Ok(None);
        };
        if self.backend.is_some() && (chunk.x, chunk.z) != (x, z) {
            self.report_read_failure("region", x, z, &"invalid native chunk coordinates");
            return Err(Unread { whole: false });
        }
        Ok(Some(chunk))
    }
    /// Complete datafix 5116 without regenerating player-edited terrain. Read only
    /// the neighbours' palettes, never recursively load or generate a chunk.
    pub(super) fn bake_upgraded_biomes(&self, tag: &Tag, chunk: &mut Chunk, biomes: &Biomes) {
        if !only_biomes_to_bake(tag) {
            return;
        }
        let seed = self
            .datafix_context
            .get_or_init(|| DatafixContext::of(&self.root))
            .as_ref()
            .map_or_else(|| horizon_core::biome::obfuscate_seed(0), |c| c.biome_seed);
        let pos = ChunkPos::new(chunk.x, chunk.z);
        let layout = chunk.layout();
        // The level's lowest and highest block; the column may have more.
        let (floor, top) = (self.shape.min_y, self.shape.min_y + self.shape.height - 1);
        let mut neighbours = HashMap::new();
        for dx in -1..=1 {
            for dz in -1..=1 {
                if dx == 0 && dz == 0 {
                    continue;
                }
                let (Some(nx), Some(nz)) = (pos.x.checked_add(dx), pos.z.checked_add(dz)) else {
                    continue;
                };
                let key = (nx, nz);
                let Some(root) = self.far_record(key.0, key.1) else {
                    continue;
                };
                let Some(Tag::List(sections)) = root.tag.get("sections") else {
                    continue;
                };
                for (y, palette) in sampled_biomes(&root.tag, sections, biomes) {
                    neighbours.insert((key, y), palette);
                }
            }
        }
        let Ok(baked) = horizon_world::worldgen::biome_chunk::bake_block_biomes(
            pos,
            layout.min_y(),
            layout.height(),
            seed,
            |[x, y, z]| {
                // `ChunkAccess.getBiome`: a cell above the level reads its highest block.
                let y = (y * 4).clamp(floor, top);
                if let Some(palette) = neighbours.get(&((x >> 2, z >> 2), y >> 4)) {
                    let found = biome_at(palette, [x * 4, y, z * 4]);
                    // A chunk that a Horizon build of December 2026 upgraded can have the table's
                    // first biome in its outermost cells, where the column goes on past the level.
                    // It never got to the last height here, so a biome 0 there is the chunk's own.
                    let further_in = if y < floor + 4 && layout.min_y() < floor {
                        [floor + 2; 2]
                    } else if y > top - 4 && layout.max_y() > top + 1 {
                        [top - 3, top - 6]
                    } else {
                        return found;
                    };
                    if found != 0 || palette.strategy().entries() == 64 {
                        return found;
                    }
                    let ids = further_in.map(|y| biome_at(palette, [x * 4, y, z * 4]));
                    return ids.into_iter().find(|&id| id != 0).unwrap_or(0);
                }
                // At the edge of saved terrain extend the last available cell.
                let x = x.wrapping_sub(pos.x.wrapping_mul(4)).clamp(0, 3);
                let z = z.wrapping_sub(pos.z.wrapping_mul(4)).clamp(0, 3);
                u32::from(chunk.biome(x * 4 + 2, y, z * 4 + 2))
            },
        ) else {
            return;
        };
        for (index, section) in chunk.sections.iter_mut().enumerate() {
            if let Some(id) = baked.uniform_section(index) {
                Arc::make_mut(section).biomes = PalettedContainer::new(BLOCK_BIOME_STRATEGY, *id);
            } else if let Some(baked_section) = baked.section(index) {
                let mut values = [0u32; 4096];
                for (value, id) in values.iter_mut().zip(baked_section) {
                    *value = *id;
                }
                Arc::make_mut(section).biomes =
                    PalettedContainer::from_values(BLOCK_BIOME_STRATEGY, &values);
            }
        }
    }

    pub(super) fn decode_full_chunk(
        &self,
        root: &NamedTag,
        registry: &BlockRegistry,
        biomes: &Biomes,
    ) -> Option<Chunk> {
        let mut chunk = crate::lan::provenance::maybe_disk_codec(self.provenance_on(), || {
            decode_saved_full(
                root,
                &BackendContext {
                    registry,
                    biomes,
                    tables: self.tables.get().map(|tables| &**tables),
                    shape: self.shape,
                },
            )
        })?;
        self.bake_upgraded_biomes(&root.tag, &mut chunk, biomes);
        Some(chunk)
    }
    /// Read a pending snapshot instead of consulting the backend if a write is queued.
    pub(super) fn backend_chunk(
        &self,
        backend: &dyn Backend,
        x: i32,
        z: i32,
        registry: &BlockRegistry,
        biomes: &Biomes,
        far: bool,
    ) -> Result<Option<BackendChunk>> {
        let pending = self
            .pending
            .lock()
            .map_err(|_| "pending writes poisoned")?
            .get(&(Folder::Region, x, z))
            .map(|(_, record)| record.clone());
        if let Some(record) = pending {
            return Ok(record.tag().map(|tag| BackendChunk::Tag((*tag).clone())));
        }
        let context = BackendContext {
            registry,
            biomes,
            tables: self.tables.get().map(|tables| &**tables),
            shape: self.shape,
        };
        let mut chunk =
            crate::lan::provenance::maybe_disk_codec(!far && self.provenance_on(), || {
                backend.load_chunk(x, z, &context)
            })?;
        if !far
            && self.trusted_fluid_load
            && let Some(BackendChunk::Chunk(chunk)) = &chunk
        {
            intern_chunk_fluids(chunk);
        }
        if let Some(BackendChunk::Tag(root)) = &mut chunk {
            if !far {
                self.intern_record_fluids("region", root);
            }
            self.upgrade_record(Folder::Region, root)?;
        }
        Ok(chunk)
    }

    pub(super) fn far_chunk(
        &self,
        x: i32,
        z: i32,
        registry: &BlockRegistry,
        biomes: &Biomes,
    ) -> Option<BackendChunk> {
        match &self.backend {
            Some(backend) => self
                .backend_chunk(backend.as_ref(), x, z, registry, biomes, true)
                .inspect_err(|e| self.report_read_failure("region", x, z, e))
                .ok()?,
            None => self.far_record(x, z).map(BackendChunk::Tag),
        }
    }
    /// A saved full chunk read for a player's far ring (`lan::far`), as `load` but past the gameplay
    /// region cache (`far_record`). Its sections, light and block entities are all a far reader needs:
    /// the chunk may come without its ticks, structures and other root entries (`far_decode`).
    pub fn load_far(
        &self,
        x: i32,
        z: i32,
        registry: &BlockRegistry,
        biomes: &Biomes,
    ) -> Option<Chunk> {
        match self.read_far(x, z, registry, biomes) {
            FarRead::Full(chunk) => Some(*chunk),
            FarRead::Unfinished | FarRead::Unread => None,
        }
    }
    /// [`Self::load_far`], telling a chunk saved before it was finished from one that could not be read.
    pub fn read_far(&self, x: i32, z: i32, registry: &BlockRegistry, biomes: &Biomes) -> FarRead {
        let lit = |chunk: Box<Chunk>| match chunk.light_loaded {
            true => FarRead::Full(chunk),
            false => FarRead::Unfinished,
        };
        let tables = self.tables.get().map(|t| &**t);
        let decoder = far_decode::FarDecoder {
            registry,
            biomes,
            tables,
            shape: self.shape,
            limits: Limits::default(),
        };
        if let Some(chunk) = self.far_decoded(x, z, &decoder) {
            return FarRead::Full(Box::new(chunk));
        }
        let root = match self.far_chunk(x, z, registry, biomes) {
            Some(BackendChunk::Chunk(chunk)) => return lit(chunk),
            Some(BackendChunk::Tag(root)) => root,
            None => return FarRead::Unread,
        };
        let Some(mut chunk) = decode_with(&root, registry, biomes, tables, self.shape.column())
        else {
            // As `decode_with` turns it away.
            return match chunk_status(&root.tag) {
                Some(s) if s != "minecraft:full" && s != "full" => FarRead::Unfinished,
                _ => FarRead::Unread,
            };
        };
        self.bake_upgraded_biomes(&root.tag, &mut chunk, biomes);
        load_light(&root.tag, &mut chunk, self.shape.sky_light);
        // Without its saved light (`isLightOn`) it would need the light engine: not one for the far ring.
        lit(Box::new(chunk))
    }
    /// Chunks queued for the writer thread and not yet in their region files.
    pub fn pending_writes(&self) -> usize {
        self.pending.lock().map_or(0, |p| p.len())
    }
    /// The storage backend replacing region files for this dimension, if any.
    pub(crate) fn backend(&self) -> Option<&dyn Backend> {
        self.backend.as_deref()
    }
    /// Whether fluid tank names from loaded block entities should be interned.
    pub(crate) fn trusted_fluid_load(&self) -> bool {
        self.trusted_fluid_load
    }
    /// The noise biomes a chunk's record still carries (`ProtoChunk.getNoiseBiomeChunk`).
    pub(crate) fn saved_noise_biomes(
        &self,
        x: i32,
        z: i32,
        registry: &BlockRegistry,
        biomes: &Biomes,
    ) -> Option<SavedNoiseBiomes> {
        let root = self.read_record("region", x, z)?;
        let status = ChunkStatus::parse(&record_status(&root.tag)?).ok()?;
        Some(SavedNoiseBiomes {
            shape: self.shape,
            sections: noise_biomes(&root.tag, biomes, self.shape)?,
            status,
            // `decode_proto` upgrades saved blocks even when it cannot read the retrogen.
            upgrading: (root.tag.get("retrogen")).is_some_and(|data| {
                BelowZeroRetrogen::from_nbt(data).is_ok()
                    || holds_saved_blocks(&root.tag, registry, self.shape.column())
            }),
        })
    }
    /// A proto chunk saved before it became final (`decode_proto`).
    pub fn load_proto(
        &self,
        x: i32,
        z: i32,
        registry: &BlockRegistry,
        biomes: &Biomes,
    ) -> Option<SavedProto> {
        self.try_load_proto(x, z, registry, biomes).ok().flatten()
    }
    /// `load_proto`, telling a chunk not saved as a proto chunk from a read that failed. A full
    /// chunk is the second: a proto chunk is only asked for when loading it failed before.
    pub(super) fn try_load_proto(
        &self,
        x: i32,
        z: i32,
        registry: &BlockRegistry,
        biomes: &Biomes,
    ) -> std::result::Result<Option<SavedProto>, Unread> {
        let Some(root) = self.try_read_record("region", x, z)? else {
            return Ok(None);
        };
        let tables = self.tables.get().map(|t| &**t);
        let Some(mut proto) = decode_proto(&root, registry, biomes, tables, self.shape) else {
            if self.backend.is_none() && self.decode_full_chunk(&root, registry, biomes).is_some() {
                return Err(Unread { whole: true });
            }
            if self.backend.is_some()
                && root
                    .tag
                    .get("status")
                    .or_else(|| root.tag.get("Status"))
                    .and_then(|tag| ChunkStatus::from_nbt(tag).ok())
                    .is_some_and(|status| {
                        (ChunkStatus::Terrain..ChunkStatus::Full).contains(&status)
                    })
            {
                self.report_read_failure("region", x, z, &"invalid native proto chunk record");
            }
            return Ok(None);
        };
        if self.backend.is_some() && (proto.column.x, proto.column.z) != (x, z) {
            self.report_read_failure("region", x, z, &"invalid native proto coordinates");
            return Ok(None);
        }
        self.bake_upgraded_biomes(&root.tag, &mut proto.column, biomes);
        Ok(Some(proto))
    }
    /// Queue proto chunks for the writer thread; loads see them meanwhile.
    pub fn save_protos(
        &self,
        protos: Vec<SavedProto>,
        registry: &BlockRegistry,
        biomes: &Arc<Biomes>,
    ) -> Result<()> {
        biomes.ensure_saveable()?;
        let encoding = Arc::new(Encoding {
            registry: registry.clone(),
            biomes: biomes.clone(),
            tables: self.tables.get().cloned(),
            shape: self.shape,
            section_palettes: None,
            block_entities: None,
            provenance: false,
        });
        let records = protos
            .into_iter()
            .map(|p| {
                (
                    (p.column.x, p.column.z),
                    Record::Proto(Arc::new(p), encoding.clone()),
                )
            })
            .collect();
        self.queue(Folder::Region, records, false)
    }
    /// Stored entity trees, empty on failure. A holder uses the fallible read below.
    pub fn load_entities(&self, x: i32, z: i32) -> Vec<Tag> {
        self.try_load_entities(x, z).unwrap_or_default()
    }
    /// An immediate consumer (including the terminal merge) accepts this read.
    pub fn try_load_entities(&self, x: i32, z: i32) -> Result<Vec<Tag>> {
        self.try_load_entity_data(x, z, &mut EntitySnapshot::default())
    }

    pub fn try_load_entity_data(
        &self,
        x: i32,
        z: i32,
        snapshot: &mut EntitySnapshot,
    ) -> Result<Vec<Tag>> {
        let (trees, data) =
            self.load_entities_from(x, z, None, |data| self.read_entity_data(x, z, data))?;
        snapshot.keep((x, z), data);
        Ok(trees)
    }

    pub(super) fn read_entity_data(
        &self,
        x: i32,
        z: i32,
        data: &mut EntityData,
    ) -> std::result::Result<Option<NamedTag>, ()> {
        let pending = self
            .pending
            .lock()
            .map_err(|_| ())?
            .get(&(Folder::Entities, x, z))
            .map(|(_, record)| record.clone());
        let mut root = if let Some(record) = pending {
            // IOWorker.loadAsync reads PendingStore.copyData. The copy
            // reinserts the keys once, as reading the file would.
            *data = record.entity_data().copy_payloads();
            record.tag().map(|tag| (*tag).clone())
        } else {
            read_entity_record(
                &self.root,
                &self.entity_regions,
                self.backend.as_deref(),
                x,
                z,
                data,
            )
            .map_err(|e| self.report_read_failure("entities", x, z, &e))?
        };
        if let Some(root) = &mut root {
            self.upgrade_record(Folder::Entities, root)
                .map_err(|e| self.report_read_failure("entities", x, z, &e))?;
        }
        Ok(root)
    }

    /// The same column may be read by several streamers. Only the result
    /// the holder keeps can decide whether it may replace the record.
    pub fn read_chunk_entities(&self, chunk: &mut Chunk) {
        let (x, z) = (chunk.x, chunk.z);
        chunk.entity_read = crate::chunk::EntityRead::Ready;
        chunk.set_entity_data(EntityData::default());
        match self.load_entities_from(x, z, Some(&mut chunk.entity_read), |data| {
            self.read_entity_data(x, z, data)
        }) {
            Ok((trees, data)) if chunk.entity_read == crate::chunk::EntityRead::Ready => {
                chunk.set_entity_data(data);
                chunk.entities.extend(trees)
            }
            // Edits over a damaged record come from the admission read.
            Ok(_) => (),
            Err(_) => chunk.entity_read = crate::chunk::EntityRead::Unreadable,
        }
    }

    pub(super) fn load_entities_from(
        &self,
        x: i32,
        z: i32,
        status: Option<&mut crate::chunk::EntityRead>,
        mut read_record: impl FnMut(&mut EntityData) -> std::result::Result<Option<NamedTag>, ()>,
    ) -> Result<(Vec<Tag>, EntityData)> {
        let key = (x, z);
        // A pending record answers directly. Each retry needs another change
        // to this very chunk (registration or settlement, even before disk I/O).
        loop {
            let pending = self.pending.lock().unwrap_or_else(|e| e.into_inner());
            let mut state = self.entity_edits.lock().unwrap_or_else(|e| e.into_inner());
            // A queued deletion and the edits after it are the entire answer.
            // Never inspect the previous record for damage in this case.
            if pending
                .get(&(Folder::Entities, x, z))
                .is_some_and(|(_, record)| record.deletes())
            {
                let edits = state.visible(key);
                drop(state);
                drop(pending);
                return Ok(together::with_edits(
                    Vec::new(),
                    EntityData::default(),
                    edits,
                ));
            }
            let (generation, edits) = state.begin_read(key);
            drop(state);
            drop(pending);
            let mut data = EntityData::default();
            let read = read_record(&mut data);
            let stored = read
                .as_ref()
                .ok()
                .and_then(|root| record_entities(&root.as_ref()?.tag));
            let (list, damage, error) = if let Some(list) = stored {
                (Some(list), None, None)
            } else {
                match self.entity_record_damage(x, z) {
                    Ok(None) if !matches!(read, Ok(None)) => {
                        (None, None, Some("invalid saved entity list".into()))
                    }
                    Ok(why) => (None, why, None),
                    Err(error) => (None, None, Some(error)),
                }
            };
            #[cfg(test)]
            if damage.is_some() {
                together::faults::refused(&self.root, "before damage publication", key);
            }
            // Only a current read can publish damage or record presence.
            let pending = self.pending.lock().unwrap_or_else(|e| e.into_inner());
            let mut state = self.entity_edits.lock().unwrap_or_else(|e| e.into_inner());
            if !state.finish_read(key, generation) {
                continue;
            }
            if let Some(error) = error {
                drop(state);
                drop(pending);
                if read.is_ok() {
                    self.report_read_failure("entities", x, z, &error);
                }
                return Err(format!("failed to read saved entities for chunk ({x}, {z})").into());
            }
            if let Some(why) = damage {
                if let Some(status) = status {
                    *status = crate::chunk::EntityRead::Damaged;
                } else {
                    self.damaged_entities
                        .lock()
                        .map_err(|_| "poisoned")?
                        .insert(key, why);
                }
            }
            let mut records = self
                .entity_records
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if list.as_ref().is_some_and(|list| !list.is_empty()) {
                records.insert(key);
            } else if edits.is_empty() && !pending.contains_key(&(Folder::Entities, x, z)) {
                // A damaged record reads as empty and should stay untouched.
                // A visible edit may already have written over an empty record.
                records.remove(&key);
            }
            drop(records);
            drop(state);
            drop(pending);
            return Ok(together::with_edits(list.unwrap_or_default(), data, edits));
        }
    }
}

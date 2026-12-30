use super::*;

impl SaveDir {
    /// Write `chunks` into their region files and wait until they are on disk. Returns how many
    /// were: a stand-in ([`Chunk::stand_in`]) is not.
    pub fn save(
        &self,
        chunks: &[Arc<Chunk>],
        registry: &BlockRegistry,
        biomes: &Biomes,
    ) -> Result<usize> {
        biomes.ensure_saveable()?;
        // Encoded below, a stand-in no longer tells what it is.
        let (held, saved): (Vec<_>, Vec<_>) = chunks.iter().cloned().partition(|c| c.stand_in);
        for c in held {
            self.report_held_back(c.x, c.z);
        }
        let tables = self.tables.get().map(|t| &**t);
        let records = saved
            .iter()
            .map(|c| {
                let blending = self.calculated_blending(c.x, c.z);
                (
                    (c.x, c.z),
                    Record::Tag(Arc::new(encode_saved(
                        c,
                        registry,
                        biomes,
                        tables,
                        self.shape,
                        blending.as_deref(),
                        SaveCaches {
                            lists: Lists::All,
                            palettes: Some(&self.section_palettes),
                            block_entities: Some(&self.block_entities),
                            provenance: self.provenance_on(),
                        },
                    ))),
                )
            })
            .collect();
        self.queue_with_poi(Folder::Region, records, self.poi_snapshots(&saved), true)?;
        Ok(saved.len())
    }
    /// The writer registers each POI snapshot with the same sequence as its
    /// terrain. Only the terrain actually persisted may publish these claims.
    pub(super) fn poi_snapshots(&self, chunks: &[Arc<Chunk>]) -> Vec<Record> {
        self.poi_snapshots_with_claims(chunks, None)
    }

    pub(super) fn poi_snapshots_with_claims(
        &self,
        chunks: &[Arc<Chunk>],
        poi_taken: Option<Arc<HashMap<[i32; 3], i32>>>,
    ) -> Vec<Record> {
        let Some(tables) = self.tables.get() else {
            return Vec::new();
        };
        let professions = self
            .professions
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        let taken = poi_taken.or_else(|| {
            self.poi_taken
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone()
        });
        chunks
            .iter()
            .map(|c| {
                Record::Poi(
                    c.clone(),
                    tables.clone(),
                    professions.clone(),
                    taken.clone(),
                )
            })
            .collect()
    }
    /// `save` on the writer thread: returns before the files are written;
    /// loads see the chunks meanwhile. Counts the chunks queued, so no stand-in.
    pub fn save_later(
        &self,
        chunks: &[Arc<Chunk>],
        registry: &BlockRegistry,
        biomes: &Arc<Biomes>,
    ) -> Result<usize> {
        self.save_later_with_poi_claims(chunks, registry, biomes, None, None)
    }
    /// `save_later` gated by an optional region-abandonment fence checked atomically right before
    /// registering pending records.
    pub fn save_later_fenced(
        &self,
        chunks: &[Arc<Chunk>],
        registry: &BlockRegistry,
        biomes: &Arc<Biomes>,
        fence: Option<&std::sync::atomic::AtomicBool>,
    ) -> Result<usize> {
        self.save_later_with_poi_claims(chunks, registry, biomes, fence, None)
    }
    /// `save_later_fenced` carrying an explicit per-batch POI claim snapshot so concurrent
    /// region saves never overwrite each other's villager ticket counts in a shared slot.
    pub fn save_later_with_poi_claims(
        &self,
        chunks: &[Arc<Chunk>],
        registry: &BlockRegistry,
        biomes: &Arc<Biomes>,
        fence: Option<&std::sync::atomic::AtomicBool>,
        poi_taken: Option<Arc<HashMap<[i32; 3], i32>>>,
    ) -> Result<usize> {
        self.save_later_with_poi_claims_on_persisted(
            chunks, registry, biomes, fence, poi_taken, None,
        )
    }
    /// `save_later_with_poi_claims`, invoking `on_persisted` on the writer thread only after
    /// all region records in this call are durably written to disk. Never invoked if any
    /// record fails, is fenced, or is superseded before reaching disk.
    pub fn save_later_with_poi_claims_on_persisted(
        &self,
        chunks: &[Arc<Chunk>],
        registry: &BlockRegistry,
        biomes: &Arc<Biomes>,
        fence: Option<&std::sync::atomic::AtomicBool>,
        poi_taken: Option<Arc<HashMap<[i32; 3], i32>>>,
        on_persisted: Option<Box<dyn FnOnce() + Send>>,
    ) -> Result<usize> {
        let encoding = self.encoding_for_save_later(chunks, registry, biomes)?;
        let mut on_persisted = on_persisted;
        let records = if chunks.len() <= 1 {
            chunks
                .iter()
                .map(|c| {
                    let blending = self.calculated_blending(c.x, c.z);
                    (
                        (c.x, c.z),
                        Record::Chunk(c.clone(), encoding.clone(), blending),
                        on_persisted.take(),
                    )
                })
                .collect()
        } else {
            let gate = on_persisted.map(|cb| Arc::new(Mutex::new((chunks.len(), Some(cb)))));
            chunks
                .iter()
                .map(|c| {
                    let blending = self.calculated_blending(c.x, c.z);
                    let cb = gate.as_ref().map(|gate| {
                        let gate = Arc::clone(gate);
                        Box::new(move || {
                            let callback = {
                                let mut state = gate.lock().unwrap_or_else(|e| e.into_inner());
                                state.0 = state.0.saturating_sub(1);
                                if state.0 == 0 { state.1.take() } else { None }
                            };
                            if let Some(callback) = callback {
                                callback();
                            }
                        }) as PersistCallback
                    });
                    (
                        (c.x, c.z),
                        Record::Chunk(c.clone(), encoding.clone(), blending),
                        cb,
                    )
                })
                .collect()
        };
        self.queue_fenced_with_poi_and_callbacks(
            Folder::Region,
            records,
            self.poi_snapshots_with_claims(chunks, poi_taken),
            false,
            fence,
        )?;
        Ok(chunks.iter().filter(|c| !c.stand_in).count())
    }
    /// Write the entity chunks (`EntityStorage`): an empty list deletes it.
    pub fn save_entities(&self, chunks: Vec<((i32, i32), Vec<Tag>)>) -> Result<()> {
        self.write_entities(
            chunks,
            true,
            None,
            HashMap::new(),
            &EntitySnapshot::default(),
        )
    }
    /// Erase the saved chunks `chunks` from the region, entity and point-of-interest files, on the
    /// writer thread: returns before the files change, and loads see the chunks gone meanwhile (the
    /// pending write answers them). The caller keeps loaded chunks out of the list.
    pub fn delete_chunks(&self, chunks: &[(i32, i32)]) -> Result<()> {
        for folder in ["region", "entities", "poi"] {
            let records = chunks.iter().map(|&key| (key, None)).collect();
            self.write_records(folder, records, false)?;
        }
        Ok(())
    }
    /// When the saved chunk `x, z` was last written to its region file, in seconds since the Unix
    /// epoch. Native storage uses the containing region's time. A pending write reads as now.
    /// A pending erase or a chunk the file does not hold reads as `None`.
    pub fn saved_chunk_modified(&self, x: i32, z: i32) -> Option<i64> {
        let pending = self
            .pending
            .lock()
            .ok()?
            .get(&(Folder::Region, x, z))
            .map(|(_, record)| !matches!(record, Record::Delete));
        match pending {
            Some(true) => {
                let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
                return now.ok().map(|d| d.as_secs() as i64);
            }
            Some(false) => return None,
            None => {}
        }
        if let Some(backend) = &self.backend {
            return backend.saved_chunk_modified(x, z);
        }
        let key = (x >> 5, z >> 5);
        let path = self.region_path("region", key.0, key.1);
        let region = cached_region(&self.regions, key, &path, false).ok()??;
        let region = region.lock().ok()?;
        region.timestamp(ChunkPos::new(x, z)).map(i64::from)
    }
    /// Whether the save holds the chunk `x, z` as a finished chunk (`Status` full), not one still
    /// being built. Reads the one record, so it is not free: for a single chunk on a request.
    pub fn saved_chunk_is_full(&self, x: i32, z: i32) -> bool {
        let pending = self
            .pending
            .lock()
            .ok()
            .and_then(|p| p.get(&(Folder::Region, x, z)).map(|(_, r)| r.clone()));
        match pending {
            Some(Record::Chunk(..)) => return true,
            Some(Record::Delete | Record::Proto(..) | Record::Poi(..)) => return false,
            Some(Record::Tag(_) | Record::Entities(..) | Record::Limbo(..)) | None => {}
        }
        match self.try_read_record_raw("region", x, z) {
            Ok(Some(root)) => {
                !chunk_status(&root.tag).is_some_and(|s| s != "minecraft:full" && s != "full")
            }
            _ => false,
        }
    }
    /// Copy the region, entity and point-of-interest files that hold any of `chunks`, and the
    /// `.mcc` files of those chunks, into `backups/delete_chunks/<stamp>/<folder>/` of this
    /// dimension folder, after the writer has put everything queued on disk. The copy is
    /// refused whole when `chunks` span more than `max_regions` regions, and for a level on
    /// native storage, which has no region files to copy. Returns how many files were copied.
    pub fn back_up_chunks(
        &self,
        chunks: &[(i32, i32)],
        stamp: u64,
        max_regions: usize,
    ) -> Result<usize> {
        let regions: std::collections::BTreeSet<(i32, i32)> =
            chunks.iter().map(|&(x, z)| (x >> 5, z >> 5)).collect();
        if regions.len() > max_regions {
            return Err(format!(
                "{} regions, more than {max_regions} for one backup",
                regions.len()
            )
            .into());
        }
        if self.backend.is_some() {
            // Region files are an Anvil layout: a backend's records are not in them, so copying
            // them would back up nothing and let the erase go ahead.
            return Err(
                "chunk backups need Anvil region files; this level uses native chunk storage"
                    .into(),
            );
        }
        self.flush_durable()?;
        let base = self.root.join("backups").join("delete_chunks");
        let mut target = base.join(stamp.to_string());
        let mut n = 0;
        while target.exists() {
            n += 1;
            target = base.join(format!("{stamp}-{n}"));
        }
        let mut copied = 0;
        for folder in ["region", "entities", "poi"] {
            let mut files: Vec<PathBuf> = regions
                .iter()
                .map(|&(rx, rz)| self.region_path(folder, rx, rz))
                .collect();
            files.extend(chunks.iter().map(|&(x, z)| {
                self.region_path(folder, 0, 0)
                    .with_file_name(format!("c.{x}.{z}.mcc"))
            }));
            for file in files {
                match fs::metadata(&file) {
                    Ok(meta) if !meta.is_file() => continue,
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
                    Err(error) => return Err(error.into()),
                    Ok(_) => {}
                }
                let dir = target.join(folder);
                fs::create_dir_all(&dir)?;
                let name = file.file_name().ok_or("a region file without a name")?;
                fs::copy(&file, dir.join(name))?;
                copied += 1;
            }
        }
        Ok(copied)
    }
    /// `save_entities` on the writer thread.
    pub fn save_entities_later(&self, chunks: Vec<((i32, i32), Vec<Tag>)>) -> Result<()> {
        self.write_entities(
            chunks,
            false,
            None,
            HashMap::new(),
            &EntitySnapshot::default(),
        )
    }
    /// `save_entities` / `save_entities_later` gated by an optional region-abandonment fence.
    pub fn save_entities_fenced(
        &self,
        chunks: Vec<((i32, i32), Vec<Tag>)>,
        wait: bool,
        fence: Option<&std::sync::atomic::AtomicBool>,
    ) -> Result<()> {
        self.write_entities(
            chunks,
            wait,
            fence,
            HashMap::new(),
            &EntitySnapshot::default(),
        )
    }
    /// Wait for the census columns even when every empty record was elided.
    pub fn save_entities_for_census(
        &self,
        chunks: Vec<((i32, i32), Vec<Tag>)>,
        keys: &HashSet<(i32, i32)>,
        fence: Option<&std::sync::atomic::AtomicBool>,
    ) -> Result<()> {
        let columns: Vec<_> = keys.iter().copied().collect();
        self.write_entities(
            chunks,
            writes::Wait::Columns(&columns),
            fence,
            HashMap::new(),
            &EntitySnapshot::default(),
        )
    }
    /// Keep the previous unloaded records with the queued save until transfers settle.
    pub fn save_merged_entities(
        &self,
        chunks: Vec<((i32, i32), Vec<Tag>)>,
        originals: HashMap<(i32, i32), Vec<Tag>>,
        wait: bool,
        columns: Option<&HashSet<(i32, i32)>>,
        fence: Option<&std::sync::atomic::AtomicBool>,
    ) -> Result<()> {
        self.save_entity_snapshot(
            chunks,
            originals,
            wait,
            columns,
            fence,
            &EntitySnapshot::default(),
        )
    }

    pub fn save_entity_snapshot(
        &self,
        chunks: Vec<((i32, i32), Vec<Tag>)>,
        originals: HashMap<(i32, i32), Vec<Tag>>,
        wait: bool,
        columns: Option<&HashSet<(i32, i32)>>,
        fence: Option<&std::sync::atomic::AtomicBool>,
        snapshot: &EntitySnapshot,
    ) -> Result<()> {
        let columns = columns.map(|keys| keys.iter().copied().collect::<Vec<_>>());
        let wait = columns
            .as_deref()
            .map_or_else(|| wait.into(), writes::Wait::Columns);
        self.write_entities(chunks, wait, fence, originals, snapshot)
    }

    pub(super) fn write_entities<'a>(
        &self,
        chunks: Vec<((i32, i32), Vec<Tag>)>,
        wait: impl Into<writes::Wait<'a>>,
        fence: Option<&std::sync::atomic::AtomicBool>,
        mut originals: HashMap<(i32, i32), Vec<Tag>>,
        snapshot: &EntitySnapshot,
    ) -> Result<()> {
        // A chunk with no entities and no record writes nothing:
        // most resident chunks carry no entities, and a delete of a record
        // that was never written changes nothing. One an edit on its way can
        // still give a record to is erased after that.
        let records = {
            enum Queued {
                Write((i32, i32), Vec<Tag>),
                Erase((i32, i32)),
            }
            let mut queued = Vec::with_capacity(chunks.len());
            {
                let edits = self
                    .entity_edits
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                let present = self
                    .entity_records
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                for ((x, z), entities) in chunks {
                    if !entities.is_empty() {
                        queued.push(Queued::Write((x, z), entities));
                        continue;
                    }
                    if present.contains(&(x, z)) || edits.on_their_way(&(x, z)) {
                        queued.push(Queued::Erase((x, z)));
                    }
                }
            }
            // The locks are released above: building the tags must not hold up a chunk loader
            // reading another chunk's entities.
            queued
                .into_iter()
                .map(|queued| {
                    let (key, mut record) = match queued {
                        Queued::Write(key, entities) => (key, snapshot.record(key, entities)),
                        Queued::Erase(key) => (key, Record::Delete),
                    };
                    if let Some(old) = originals.remove(&key) {
                        let data = snapshot
                            .stored
                            .get(&key)
                            .map(|data| data.subset(&old))
                            .unwrap_or_default();
                        record = Record::Limbo(
                            record.tag(),
                            Arc::new(Originals { trees: old, data }),
                            record.entity_data(),
                        );
                    }
                    (key, record)
                })
                .collect()
        };
        // The locks are released: `queue_fenced` waits for the disk when
        // `wait`, and chunk loaders reading entities must not stall behind it.
        self.queue_fenced(Folder::Entities, records, wait, fence)
    }
}

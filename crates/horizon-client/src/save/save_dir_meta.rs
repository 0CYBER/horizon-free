use super::*;

pub(crate) fn intern_saved_fluids(root: &NamedTag) {
    if let Some(Tag::List(entities)) = root.tag.get("block_entities") {
        for entity in entities {
            if let Tag::Compound(nbt) = entity {
                intern_fluid_tanks(nbt);
            }
        }
    }
}

/// Interns the fluid names a block entity's saved tanks hold, so an unregistered mod
/// fluid keeps its identity instead of reading as an empty tank and being lost on the
/// next save.
pub(super) fn intern_fluid_tanks(nbt: &Compound) {
    if let Some(Tag::List(tanks)) = nbt.get(&JavaString::from("fluids")) {
        for tank in tanks {
            if let Some(Tag::String(id)) = tank.get("Fluid") {
                mod_api::__private::intern_unresolved_fluid(&id.to_string_lossy());
            }
        }
    }
}

/// [`intern_saved_fluids`] for a chunk the native backend decoded itself: its block
/// entities never pass through the saved NBT, so their tank names are interned here.
pub(crate) fn intern_chunk_fluids(chunk: &Chunk) {
    for (_, entity) in &chunk.block_entities {
        if let crate::containers::BlockEntity::Mod(entity) = entity {
            intern_fluid_tanks(&entity.nbt);
        }
    }
    let Some(saved) = chunk.saved.as_deref() else {
        return;
    };
    for entity in &saved.block_entities {
        if let Tag::Compound(nbt) = entity {
            intern_fluid_tanks(nbt);
        }
    }
    for (_, entity) in &saved.block_entity_sources {
        if let Tag::Compound(nbt) = entity {
            intern_fluid_tanks(nbt);
        }
    }
}

pub(super) fn mod_ticket_to_nbt(ticket: &ModTicket, controller: &str) -> Tag {
    let owner = match ticket.owner {
        TicketOwner::Block(pos) => ("block", Tag::IntArray(pos.to_vec())),
        TicketOwner::Entity(uuid) => (
            "entity",
            Tag::IntArray((0..4).map(|i| (uuid >> (96 - 32 * i)) as i32).collect()),
        ),
    };
    Tag::compound([
        ("controller", Tag::String(controller.into())),
        ("owner", Tag::compound([owner])),
        (
            "chunk_pos",
            Tag::IntArray(vec![ticket.chunk.0, ticket.chunk.1]),
        ),
        (
            "natural_spawning",
            Tag::Byte(i8::from(ticket.natural_spawning)),
        ),
    ])
}
/// A saved ticket: the id of the controller that held it, and the ticket without its slot.
pub(super) fn mod_ticket_from_nbt(tag: &Tag) -> Option<(String, ModTicket)> {
    let Some(Tag::String(controller)) = tag.get("controller") else {
        return None;
    };
    let owner = tag.get("owner")?;
    let owner = match (owner.get("block"), owner.get("entity")) {
        (Some(Tag::IntArray(p)), _) if p.len() == 3 => TicketOwner::Block([p[0], p[1], p[2]]),
        (_, Some(Tag::IntArray(u))) if u.len() == 4 => TicketOwner::Entity(
            u.iter()
                .fold(0u128, |acc, &n| acc << 32 | u128::from(n as u32)),
        ),
        _ => return None,
    };
    let Some(Tag::IntArray(pos)) = tag.get("chunk_pos") else {
        return None;
    };
    let controller = controller.to_string().ok()?;
    (pos.len() == 2).then(|| {
        let ticket = ModTicket {
            controller: 0,
            owner,
            chunk: (pos[0], pos[1]),
            // Tickets saved without the flag don't force natural spawning.
            natural_spawning: matches!(tag.get("natural_spawning"), Some(Tag::Byte(b)) if *b != 0),
        };
        (controller, ticket)
    })
}
pub(super) fn is_forced_ticket(ticket: &Tag) -> bool {
    matches!(ticket.get("type"), Some(Tag::String(t)) if *t == JavaString::from("minecraft:forced"))
}
pub(super) fn is_portal_ticket(ticket: &Tag) -> bool {
    matches!(ticket.get("type"), Some(Tag::String(t)) if *t == JavaString::from("minecraft:portal"))
}

impl SaveDir {
    /// Close region files unused since the previous sweep that `/pregen`
    /// is past. A region is past when `which` names a chunk in its last row.
    pub fn close_unused_regions(&self, which: &dyn Fn(i32, i32) -> bool) {
        self.sweep_regions(Some(which));
    }
    /// The empty server's final pass closes even recently used region files,
    /// leaving open any still held or with a sync to finish.
    pub fn close_idle_regions(&self) {
        self.sweep_regions(None);
    }
    pub(super) fn sweep_regions(&self, past: Option<&dyn Fn(i32, i32) -> bool>) {
        for cache in [&self.regions, &self.entity_regions, &self.poi_regions] {
            if let Ok(mut cache) = cache.lock() {
                cache.close_unused(past);
            }
        }
    }
    /// This dimension's server-owned mod attachments: `data/horizon/attachments.dat`, Horizon's
    /// own namespace. A broken file is moved aside under an unused `.dat.corrupt` name before
    /// the level starts over without its attachments. If that fails, protect the original.
    pub fn load_attachments(&self) -> horizon_mod_runtime::attachments::Attachments {
        let mut blocked = self.attachments_blocked.lock().unwrap();
        let path = self.attachments_path();
        *blocked = false;
        let why = match try_read_dat(&path) {
            Err(DatIssue::Missing) => return Default::default(),
            Ok(Tag::Compound(mut root)) => match root.remove(&JavaString::from("data")) {
                Some(Tag::Compound(data)) => {
                    return horizon_mod_runtime::attachments::Attachments::from_nbt(data);
                }
                _ => "no data compound".to_owned(),
            },
            Ok(_) => "no data compound".to_owned(),
            Err(DatIssue::Unreadable(why)) => why,
        };
        if let Err(error) = set_aside_unreadable(&path, &why) {
            *blocked = true;
            log::error!(
                "{}: cannot set aside mod attachments: {error}",
                path.display()
            );
        }
        Default::default()
    }

    /// Save this dimension's server-owned mod attachments; nothing while it has none and never had.
    pub fn save_attachments(
        &self,
        attachments: &horizon_mod_runtime::attachments::Attachments,
    ) -> Result<()> {
        // Encode before taking the file lock: a mod's codec may run here.
        let data = attachments.to_nbt();
        let blocked = self.attachments_blocked.lock().unwrap();
        let path = self.attachments_path();
        if *blocked {
            return Err(format!(
                "{}: unreadable mod attachments not set aside",
                path.display()
            )
            .into());
        }
        if data.is_empty() && !path.try_exists()? {
            return Ok(());
        }
        write_dat(
            &path,
            Tag::compound([
                ("data", Tag::Compound(data)),
                ("DataVersion", Tag::Int(WORLD_DATA_VERSION)),
            ]),
        )
    }

    pub(super) fn attachments_path(&self) -> PathBuf {
        self.root
            .join("data")
            .join("horizon")
            .join("attachments.dat")
    }

    /// An Anvil-only folder, for remote caches and tools, not a local world's level.
    pub fn new(root: PathBuf, shape: LevelShape) -> Self {
        Self::with_optional_backend(root, shape, None)
    }

    /// Open a local dimension using its world's storage policy, before any terrain generates.
    pub fn for_world(world: &Path, dimension: &str, shape: LevelShape) -> Result<Self> {
        Self::for_world_with_factory(world, dimension, shape, BACKEND_FACTORY.get())
    }

    pub(super) fn for_world_with_factory(
        world: &Path,
        dimension: &str,
        shape: LevelShape,
        factory: Option<&BackendFactory>,
    ) -> Result<Self> {
        require_no_conversion_journal(world)?;
        let root = dimension_dir(world, dimension);
        let backend = match factory {
            Some(factory) => factory(world, &root, shape)?,
            None if is_native_world(world) || root.join(NATIVE_STORE).exists() => {
                return Err("This Horizon executable has no native chunk backend".into());
            }
            None => {
                horizon_world::world_storage::require_no_dimension_conversion(&root)?;
                None
            }
        };
        if backend.is_some() && root.join(NATIVE_STORE).is_dir() && is_native_world(world) {
            finish_native_creation(world)?;
        }
        if backend.is_none() {
            saved_range::check(&root, dimension, shape)?;
        }
        Ok(Self::with_optional_backend(root, shape, backend))
    }

    /// Construct a save folder with a specific backend, mainly for isolated tests.
    /// Production registration should use [`set_backend_factory`].
    pub fn with_backend(root: PathBuf, shape: LevelShape, backend: Arc<dyn Backend>) -> Self {
        Self::with_optional_backend(root, shape, Some(backend))
    }

    pub fn storage_failure(&self) -> Option<&str> {
        self.backend.as_deref().and_then(Backend::storage_failure)
    }

    pub fn check_storage(&self) -> Result<()> {
        self.storage_failure()
            .map_or(Ok(()), |error| Err(StorageFailed(error.to_owned()).into()))
    }

    pub(super) fn report_read_failure(
        &self,
        folder: &str,
        x: i32,
        z: i32,
        error: &dyn std::fmt::Display,
    ) {
        if let Some(backend) = &self.backend
            && backend.storage_failure().is_none()
        {
            backend.fail_read(folder, x, z, error);
        }
        if self.storage_failure().is_none() {
            crate::chunk_io::report_load_failure(&self.root, x, z, error);
        }
    }

    pub(super) fn with_optional_backend(
        root: PathBuf,
        shape: LevelShape,
        backend: Option<Arc<dyn Backend>>,
    ) -> Self {
        Self {
            backend,
            root,
            regions: Default::default(),
            entity_regions: Default::default(),
            poi_regions: Default::default(),
            pending: Default::default(),
            old_chunks: Default::default(),
            finished_columns: Default::default(),
            sequence: AtomicU64::new(0),
            writer: Mutex::new(None),
            outstanding: Default::default(),
            tables: OnceLock::new(),
            inactive_mod_tickets: Mutex::new(None),
            attachments_blocked: Mutex::new(false),
            professions: Default::default(),
            poi_taken: Default::default(),
            trusted_fluid_load: false,
            provenance: std::sync::atomic::AtomicBool::new(false),
            shape,
            far_regions: Default::default(),
            lod_decoded: Default::default(),
            datafix_context: OnceLock::new(),
            blending_lookup: OnceLock::new(),
            section_palettes: section_nbt::new_budget(),
            block_entities: Arc::default(),
            damaged_entities: Default::default(),
            entity_records: Default::default(),
            entity_edits: Default::default(),
            together: Default::default(),
            open: Default::default(),
        }
    }
    /// Counts no owner any more only once this folder is closed: its queued writes done and its files let go.
    /// A `Weak` of the `SaveDir` itself counts none from before the writer is waited for.
    pub fn closed(&self) -> std::sync::Weak<()> {
        Arc::downgrade(&self.open)
    }
    /// Mark this as a server-owned world save, not a remote cache.
    pub fn enable_trusted_fluid_load(&mut self) {
        self.trusted_fluid_load = true;
    }
    /// Cache section palettes under `other`'s budget, so the levels of one
    /// world share one cap instead of one each. Set before this folder saves.
    pub fn share_section_palettes(&mut self, other: &SaveDir) {
        self.section_palettes = Arc::clone(&other.section_palettes);
    }
    /// Lets saves of this folder take an old chunk's calculated blending data
    /// (`lookup` must not calculate). Set once, before the folder saves.
    pub fn set_blending_lookup(&self, lookup: BlendingLookup) {
        let _ = self.blending_lookup.set(lookup);
    }
    /// The calculated blending data of the old chunk at `x, z`, if this folder
    /// has a lookup and its cache holds one.
    pub fn calculated_blending(&self, x: i32, z: i32) -> Option<Arc<BlendingData>> {
        self.blending_lookup.get().and_then(|lookup| lookup(x, z))
    }
    /// 26.3's TicketStorage: persistent tickets live in each dimension's
    /// data/minecraft/chunk_tickets.dat, with ChunkPos.CODEC's [x, z] int array.
    pub fn load_forced_chunks(&self) -> HashSet<(i32, i32)> {
        let Some(data) = read_saved_data(&self.root, "chunk_tickets") else {
            return HashSet::new();
        };
        let Some(Tag::List(tickets)) = data.get("tickets") else {
            return HashSet::new();
        };
        tickets
            .iter()
            .filter(|t| is_forced_ticket(t))
            .filter_map(|t| match t.get("chunk_pos")? {
                Tag::IntArray(pos) if pos.len() == 2 => Some((pos[0], pos[1])),
                _ => None,
            })
            .collect()
    }
    /// The saved `PORTAL` tickets, for `TicketStorage.activateAllDeactivatedTickets`
    /// (`Ticket.CODEC`: a non-negative level, `ticks_left` 0 when missing).
    pub fn load_portal_tickets(&self) -> Vec<crate::ticket_levels::PortalTicket> {
        let Some(Tag::List(tickets)) =
            read_saved_data(&self.root, "chunk_tickets").and_then(|d| d.get("tickets").cloned())
        else {
            return Vec::new();
        };
        tickets
            .iter()
            .filter(|t| is_portal_ticket(t))
            .filter_map(|t| {
                let chunk = match t.get("chunk_pos")? {
                    Tag::IntArray(pos) if pos.len() == 2 => (pos[0], pos[1]),
                    _ => return None,
                };
                let level = match t.get("level")? {
                    &Tag::Int(level) if level >= 0 => level,
                    _ => return None,
                };
                let ticks_left = match t.get("ticks_left") {
                    None => 0,
                    Some(&Tag::Long(n)) => n,
                    Some(&Tag::Int(n)) => n.into(),
                    Some(&Tag::Short(n)) => n.into(),
                    Some(&Tag::Byte(n)) => n.into(),
                    Some(_) => return None,
                };
                Some(crate::ticket_levels::PortalTicket {
                    chunk,
                    level,
                    ticks_left,
                })
            })
            .collect()
    }
    /// `TicketStorage.packTickets`: the forced chunks and the `PORTAL` tickets
    /// the level holds now, in place of the ones saved before.
    pub fn save_chunk_tickets(
        &self,
        forced: &HashSet<(i32, i32)>,
        portal: &[crate::ticket_levels::PortalTicket],
    ) -> Result<()> {
        if forced.is_empty()
            && portal.is_empty()
            && !saved_data_path(&self.root, "chunk_tickets").exists()
        {
            return Ok(());
        }
        let mut data = compound_or_empty(read_saved_data(&self.root, "chunk_tickets"));
        // Preserve persistent tickets Horizon does not simulate.
        let mut tickets = match data.get("tickets") {
            Some(Tag::List(tickets)) => tickets
                .iter()
                .filter(|t| !is_forced_ticket(t) && !is_portal_ticket(t))
                .cloned()
                .collect::<Vec<_>>(),
            _ => Vec::new(),
        };
        let mut chunks: Vec<_> = forced.iter().copied().collect();
        chunks.sort_unstable();
        tickets.extend(chunks.into_iter().map(|(x, z)| {
            Tag::compound([
                ("type", Tag::String("minecraft:forced".into())),
                ("level", Tag::Int(31)), // ChunkMap.FORCED_TICKET_LEVEL: ENTITY_TICKING.
                ("chunk_pos", Tag::IntArray(vec![x, z])),
            ])
        }));
        tickets.extend(portal.iter().map(|t| {
            let mut ticket = Tag::compound([
                ("type", Tag::String("minecraft:portal".into())),
                ("level", Tag::Int(t.level)),
                ("chunk_pos", Tag::IntArray(vec![t.chunk.0, t.chunk.1])),
            ]);
            // `optionalFieldOf("ticks_left", 0L)` leaves out its default.
            if t.ticks_left != 0 {
                put(&mut ticket, "ticks_left", Tag::Long(t.ticks_left));
            }
            ticket
        }));
        put(&mut data, "tickets", Tag::List(tickets));
        write_saved_data_checked(&self.root, "chunk_tickets", data)
    }
    /// The saved records of the mods' chunk tickets (`data/horizon/mod_chunk_tickets.dat`), kept
    /// out of vanilla's `chunk_tickets.dat` because vanilla decodes its ticket
    /// types through a registry. None were saved when there is no file; one that is there
    /// but doesn't read is an error, with its path, and never an empty list.
    pub(super) fn read_mod_tickets(&self) -> std::result::Result<Vec<Tag>, (PathBuf, String)> {
        let path = self.mod_tickets_path();
        // A crash between the renames of `put_in_place` leaves the `_old` file alone.
        for path in [path.clone(), path.with_extension("dat_old")] {
            match try_read_dat(&path) {
                Err(DatIssue::Missing) => {}
                Err(DatIssue::Unreadable(why)) => return Err((path, why)),
                Ok(root) => {
                    return match root.get("data").and_then(|data| data.get("tickets")) {
                        Some(Tag::List(tickets)) => Ok(tickets.clone()),
                        _ => Err((path, "no ticket list".to_owned())),
                    };
                }
            }
        }
        Ok(Vec::new())
    }
    /// The saved chunk tickets of mods, as [`Self::adopt_mod_tickets`] takes them from the file.
    /// A file that doesn't read gives none, with an error in the log; the next save keeps it.
    pub fn load_mod_tickets(&self, slot_of: impl Fn(&str) -> Option<u32>) -> Vec<ModTicket> {
        match self.read_mod_tickets() {
            Ok(records) => self.adopt_mod_tickets(&records, slot_of),
            Err((path, why)) => {
                log::error!(
                    "{}: {why}; the saved mod chunk tickets of this level are not active",
                    path.display()
                );
                Vec::new()
            }
        }
    }
    /// Whether saves carry records of tickets the level doesn't hold; None while the saved mod
    /// tickets have not been read, by a load or by a save since.
    pub fn carries_mod_tickets(&self) -> Option<bool> {
        (self.inactive_mod_tickets.lock())
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .map(|carried| !carried.is_empty())
    }
    /// The tickets of the saved `records`. Each is saved under its controller's id;
    /// `slot_of` gives the slot of an id a loaded mod registered. A ticket of
    /// any other id (a mod that is gone) is excluded from the runtime with a warning and
    /// kept in the file, and one that doesn't read is skipped.
    pub fn adopt_mod_tickets(
        &self,
        records: &[Tag],
        slot_of: impl Fn(&str) -> Option<u32>,
    ) -> Vec<ModTicket> {
        let mut absent = std::collections::BTreeSet::new();
        let mut inactive = Vec::new();
        let loaded = records
            .iter()
            .filter_map(|tag| {
                let Some((controller, ticket)) = mod_ticket_from_nbt(tag) else {
                    log::warn!("Dropping a saved mod chunk ticket that has no readable controller");
                    return None;
                };
                let Some(slot) = slot_of(&controller) else {
                    absent.insert(controller);
                    inactive.push(tag.clone());
                    return None;
                };
                Some(ModTicket {
                    controller: slot,
                    ..ticket
                })
            })
            .collect();
        (self.inactive_mod_tickets.lock())
            .unwrap_or_else(|e| e.into_inner())
            .get_or_insert(inactive);
        for controller in absent {
            log::warn!(
                "Skipping the saved chunk tickets of ticket controller {controller}: no loaded mod registers it"
            );
        }
        loaded
    }
    /// Whether a registered controller requests this level, and the records read, for the
    /// opening level to adopt. No records when the file didn't read: the opening reads it again.
    pub fn startup_mod_tickets(
        &self,
        has_controller: impl Fn(&str) -> bool,
    ) -> (bool, Option<Vec<Tag>>) {
        match self.read_mod_tickets() {
            Ok(records) => {
                let active = records
                    .iter()
                    .filter_map(mod_ticket_from_nbt)
                    .any(|(controller, _)| has_controller(&controller));
                (active, Some(records))
            }
            Err((path, why)) => {
                log::error!(
                    "{}: {why}; its mod chunk tickets can't open their level",
                    path.display()
                );
                (false, None)
            }
        }
    }
    /// Save the tickets of mods under their controllers' ids (`id_of` gives the id of a slot);
    /// nothing while there are none and never were. A failed save leaves the saved file as it was.
    pub fn save_mod_tickets(
        &self,
        tickets: &ModTickets,
        id_of: impl Fn(u32) -> Option<&'static str>,
    ) -> Result<()> {
        let path = self.mod_tickets_path();
        let mut list: Vec<Tag> = tickets
            .to_save()
            .filter_map(|t| Some(mod_ticket_to_nbt(t, id_of(t.controller)?)))
            .collect();
        // Records this level never loaded (its read failed) are carried through once the file
        // reads; a file that still doesn't is set aside below, whenever it stopped reading.
        let read = self.read_mod_tickets();
        let mut inactive = (self.inactive_mod_tickets.lock()).unwrap_or_else(|e| e.into_inner());
        let unreadable = match read {
            Ok(records) => {
                inactive.get_or_insert(records);
                None
            }
            Err(issue) => Some(issue),
        };
        if let Some(inactive) = inactive.as_mut() {
            // A mod that asked for a carried ticket again owns it: releasing it drops it.
            if !inactive.is_empty() {
                let owned: HashSet<(String, ModTicket)> = tickets
                    .to_save()
                    .chain(tickets.released())
                    .filter_map(|t| {
                        let ticket = ModTicket {
                            controller: 0,
                            ..t.clone()
                        };
                        Some((id_of(t.controller)?.to_owned(), ticket))
                    })
                    .collect();
                inactive.retain(|record| {
                    mod_ticket_from_nbt(record).is_none_or(|ticket| !owned.contains(&ticket))
                });
            }
            list.extend_from_slice(inactive);
        }
        // An empty list replaces a lone `_old` file too, or its tickets would come back.
        if list.is_empty() && !path.exists() && !path.with_extension("dat_old").exists() {
            return Ok(());
        }
        // Staged first: tickets that can't be written leave the saved file in place.
        let temporary = stage_dat(
            &path,
            Tag::compound([
                ("data", Tag::compound([("tickets", Tag::List(list))])),
                ("DataVersion", Tag::Int(WORLD_DATA_VERSION)),
            ]),
            false,
        )?;
        let placed = match &unreadable {
            Some((bad, why)) => replace_unreadable(bad, why, &path, &temporary),
            None => put_in_place(&path, &temporary, || true).map(|_| ()),
        };
        if placed.is_err() {
            let _ = fs::remove_file(&temporary);
        } else {
            inactive.get_or_insert_default();
        }
        placed
    }
    pub(super) fn mod_tickets_path(&self) -> PathBuf {
        self.root
            .join("data")
            .join("horizon")
            .join("mod_chunk_tickets.dat")
    }
    pub(super) fn region_path(&self, folder: &str, rx: i32, rz: i32) -> PathBuf {
        region_path(&self.root, folder, rx, rz)
    }
    /// Resolve the platform selector before generation starts.
    pub fn structure_seed_selector(
        &self,
        world: &Path,
        dimension: &str,
        salt: i64,
    ) -> Result<Arc<dyn horizon_world::worldgen::structure::start::SpreadSeed>> {
        let factory = SPREAD_SEED_FACTORY
            .get()
            .ok_or("no structure seed selector installed")?;
        factory(self, world, dimension, salt)
    }
}

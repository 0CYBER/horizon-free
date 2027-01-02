impl Game<'_> {
    pub(super) fn collect_entity_provenance(
        &mut self,
        keys: &HashSet<ChunkKey>,
    ) -> Option<EntityCensus> {
        use horizon_client::{items::ItemStack, lan::provenance::dimension_id};
        use horizon_core::provenance::{Location, Place};

        if !self.lan.as_ref()?.hub.provenance_on() {
            return None;
        }
        let dim = dimension_id(self.dim.id());
        let mut owners = HashMap::new();
        let chunks = &self.world.chunks;
        let mut add = |id, at| {
            // Saved under its stored chunk, as the entity itself is.
            let key = chunks.canonical(chunk_of(at));
            if keys.contains(&key) {
                owners.insert(id, key);
            }
        };
        for item in &self.dropped {
            if item.pickup_delay != 32767 || item.age != 5999 {
                add(item.id, item.position);
            }
        }
        for frame in &self.item_frames {
            let (lo, hi) = frame.bounds();
            add(
                frame.id,
                Vec3::new(
                    (lo[0] + hi[0]) * 0.5,
                    (lo[1] + hi[1]) * 0.5,
                    (lo[2] + hi[2]) * 0.5,
                ),
            );
        }
        for stand in &self.armor_stands {
            add(stand.id, stand.position);
        }
        for boat in &self.boats {
            add(boat.id, boat.position);
        }
        for cart in &self.carts {
            add(cart.id, cart.position);
        }
        for mob in &self.mobs {
            if !mob.removed {
                add(mob.id, mob.position);
            }
        }
        let locations: HashMap<_, _> = owners
            .into_iter()
            .map(|(id, key)| (id, (key, self.provenance_entity_uuid(id))))
            .collect();
        let mut holders: HashMap<_, Vec<(Location, &mut ItemStack)>> = HashMap::new();
        let mut add = |id, slot, stack| {
            if let Some(&(key, uuid)) = locations.get(&id) {
                holders
                    .entry(key)
                    .or_default()
                    .push((Location::Entity { uuid, slot }, stack));
            }
        };
        for item in self.dropped.iter_mut() {
            add(item.id, 0, &mut item.stack);
        }
        for frame in self.item_frames.iter_mut() {
            if let Some(item) = frame.item.as_mut() {
                add(frame.id, 0, item);
            }
        }
        for stand in self.armor_stands.iter_mut() {
            for (slot, item) in stand.equipment.stacks_mut() {
                add(stand.id, slot as u16, item);
            }
        }
        let mut boats: HashMap<_, Vec<_>> = HashMap::new();
        for (index, boat) in self.boats.iter().enumerate() {
            if let Some(&(key, uuid)) = locations.get(&boat.id) {
                boats.entry(key).or_default().push((index, uuid));
            }
        }
        let mut carts: HashMap<_, Vec<_>> = HashMap::new();
        for (index, cart) in self.carts.iter().enumerate() {
            if let Some(&(key, uuid)) = locations.get(&cart.id) {
                carts.entry(key).or_default().push((index, uuid));
            }
        }
        for mob in self.mobs.iter_mut() {
            let id = mob.id;
            let species = mob.species();
            let extra = &mut mob.extra;
            for (slot, item) in extra.equipment.stacks_mut() {
                add(id, slot as u16, item);
            }
            for (slot, item) in extra.items.iter_mut().enumerate() {
                if let Some(item) = item {
                    add(id, 256 + slot as u16, item);
                }
            }
            let held = |(_, item): &(usize, &mut ItemStack)| item.count > 0;
            for (slot, item) in extra.inventory.iter_mut().enumerate().filter(held) {
                add(id, 512 + slot as u16, item);
            }
            if species == crate::mobs::Species::Villager
                && let Some(ext) = extra.villager.as_mut()
            {
                for (slot, item) in ext.inventory.iter_mut().enumerate().filter(held) {
                    add(id, 512 + slot as u16, item);
                }
            }
            if species == crate::mobs::Species::Allay
                && let Some(item) = extra
                    .allay
                    .as_mut()
                    .and_then(|state| state.inventory.as_mut())
            {
                add(id, 512, item);
            }
        }
        let max =
            |stack: &horizon_client::items::ItemStack| stack.max_stack_size(world_items!(self));
        let mut host = self.lan.as_mut()?.hub.provenance_host_mut()?;
        Some(
            keys.iter()
                .map(|&(cx, cz)| {
                    let mut view = host.census_view(&max);
                    for (at, stack) in holders.remove(&(cx, cz)).into_iter().flatten() {
                        view.stack(at, stack);
                    }
                    let mut container = |uuid, items: &mut [Option<ItemStack>]| {
                        for (slot, stack) in items.iter_mut().enumerate() {
                            view.slot(
                                Location::Entity {
                                    uuid,
                                    slot: slot as u16,
                                },
                                stack,
                            );
                        }
                    };
                    for (index, uuid) in boats.remove(&(cx, cz)).into_iter().flatten() {
                        self.boats
                            .update(index, |boat| container(uuid, &mut boat.items));
                    }
                    for (index, uuid) in carts.remove(&(cx, cz)).into_iter().flatten() {
                        self.carts
                            .update(index, |cart| container(uuid, &mut cart.items));
                    }
                    (Place::EntityChunk { dim, cx, cz }, view.finish())
                })
                .collect(),
        )
    }

    /// Provenance for unheld chunks written on a terminal save: their final merged entity
    /// records include both live entities and existing on-disk entities the merge kept.
    fn collect_limbo_entity_provenance(
        &mut self,
        chunks: &mut [((i32, i32), Vec<Tag>)],
        extra_unheld: &HashSet<(i32, i32)>,
    ) -> Option<HashMap<(i32, i32), Vec<horizon_core::provenance::Held>>> {
        let max =
            |stack: &horizon_client::items::ItemStack| stack.max_stack_size(world_items!(self));
        let mut host = self.lan.as_mut()?.hub.provenance_host_mut()?;
        let mut out = HashMap::new();
        for (key, tags) in chunks.iter_mut() {
            if !extra_unheld.contains(key) {
                continue;
            }
            let mut view = host.census_view(&max);
            for tag in tags.iter_mut() {
                view.saved_entity_tree(tag);
            }
            out.insert(*key, view.finish());
        }
        Some(out)
    }

    /// The entity NBT of every simulated entity in `keys`, plus the unknown
    /// entities kept for them. With `remove`, the entities leave the world
    /// (their chunks unload).
    pub(super) fn entity_chunks(
        &mut self,
        keys: &HashSet<(i32, i32)>,
        remove: bool,
    ) -> Vec<((i32, i32), Vec<Tag>)> {
        self.entity_chunks_inner(keys, remove, remove, None).0
    }

    /// The entities of this game that stand in the chunks `keys`, whoever has those, as they are written.
    pub(super) fn entity_trees_standing_in(
        &mut self,
        keys: &HashSet<ChunkKey>,
    ) -> Vec<(ChunkKey, Vec<Tag>)> {
        let active = self.save.provenance_on()
            || (self.lan.as_ref()).is_some_and(|host| host.hub.provenance_on());
        let (trees, _) = horizon_client::lan::provenance::maybe_disk_codec(active, || {
            self.with_save_index(|game| game.encode_entity_chunks(keys, false, false))
        });
        trees.into_iter().collect()
    }

    /// Like [`Game::entity_chunks`], also returning each entity id serialized into the returned
    /// chunk records (including passengers inside their root vehicles) mapped to its serialized
    /// root chunk.
    pub(super) fn entity_chunks_with_ids(
        &mut self,
        keys: &HashSet<(i32, i32)>,
        remove: bool,
    ) -> (
        Vec<((i32, i32), Vec<Tag>)>,
        horizon_client::fast_hash::FxHashMap<u32, (i32, i32)>,
    ) {
        self.entity_chunks_inner(keys, remove, true, None)
    }

    fn entity_chunks_inner(
        &mut self,
        keys: &HashSet<(i32, i32)>,
        remove: bool,
        collect_written_ids: bool,
        snapshot: Option<&mut horizon_client::save::EntitySnapshot>,
    ) -> (
        Vec<((i32, i32), Vec<Tag>)>,
        horizon_client::fast_hash::FxHashMap<u32, (i32, i32)>,
    ) {
        // Gate by live-region ownership (not `world.chunks` presence): a chunk owned by another
        // resident region has its entities there, so writing or removing from here would clobber them.
        let kept: HashSet<(i32, i32)>;
        let keys = if keys.iter().any(|&k| self.chunk_owned_by_other_region(k)) {
            kept = keys
                .iter()
                .copied()
                .filter(|&k| !self.chunk_owned_by_other_region(k))
                .collect();
            &kept
        } else {
            keys
        };
        let (out, written_ids, unload) = self.with_save_index(|game| {
            game.entity_chunks_inner_indexed(keys, remove, collect_written_ids)
        });
        if let Some((tree_ids, riders)) = unload {
            // Encoding may assign UUIDs. Capture those owners before the
            // unload sweep forgets both their UUID and their custom data.
            if let Some(snapshot) = snapshot {
                *snapshot = self.persist.entity_snapshot();
            }
            self.persist
                .unknown_custom
                .retain(|key, _| !keys.contains(key));
            self.unload_removed_entities(keys, &riders);
            self.discard_passenger_entities(&tree_ids);
        }
        (out, written_ids)
    }

    fn entity_chunks_inner_indexed(
        &mut self,
        keys: &HashSet<(i32, i32)>,
        remove: bool,
        collect_written_ids: bool,
    ) -> (
        Vec<((i32, i32), Vec<Tag>)>,
        horizon_client::fast_hash::FxHashMap<u32, (i32, i32)>,
        Option<(Vec<u32>, HashMap<u32, bool>)>,
    ) {
        // The save's own switch too: a panic in the network tick saves with the hub out.
        let active = self.save.provenance_on()
            || self
                .lan
                .as_ref()
                .is_some_and(|host| host.hub.provenance_on());
        let (out, written_ids) = horizon_client::lan::provenance::maybe_disk_codec(active, || {
            self.encode_entity_chunks(keys, remove, collect_written_ids)
        });
        if remove {
            // Remove the live trees after their disk snapshots are complete.
            let roots = out
                .values()
                .flatten()
                .filter_map(entity_nbt::uuid)
                .filter_map(|u| self.vehicle_by_uuid(u))
                .filter(|id| Some(*id) != self.riding);
            let mut tree_ids = Vec::new();
            for root in roots {
                for member in self.passenger_tree(root) {
                    if self.save_root(member) == root {
                        tree_ids.push(member);
                    }
                }
            }
            let riders = self.unloading_riders(keys, &written_ids);
            (
                out.into_iter().collect(),
                written_ids,
                Some((tree_ids, riders)),
            )
        } else {
            (out.into_iter().collect(), written_ids, None)
        }
    }

    fn encode_entity_chunks(
        &mut self,
        keys: &HashSet<ChunkKey>,
        remove: bool,
        collect_written_ids: bool,
    ) -> (
        HashMap<ChunkKey, Vec<Tag>>,
        horizon_client::fast_hash::FxHashMap<u32, ChunkKey>,
    ) {
        use horizon_client::join_seq::{JoinSeq, Joined};
        // Nothing leaves the level until the trees of the vehicles leaving are found: what rides what, and who has
        // which UUID, is read from one index meanwhile.
        // Each root with its id and join number, ordered once all are in.
        let mut roots: HashMap<(i32, i32), Vec<(u32, JoinSeq, Tag)>> = HashMap::new();
        // Every kind in `entity_lists!` saves itself (`Entity::save_nbt`).
        self.save_every_entity(keys, &mut roots);
        for d in self.dragon.iter() {
            let chunk = self.world.chunks.canonical(chunk_of(d.position));
            if !keys.contains(&chunk) {
                continue;
            }
            let uuid = saved_uuid(&self.persist, d.id);
            // The place alone may name another dragon's record.
            let raw = anon_raw(&self.persist, "minecraft:ender_dragon", d.position)
                .filter(|raw| entity_nbt::uuid(raw).is_none_or(|u| u == uuid));
            // The fields kept with it (`remember_tags`: Silent, Tags, a
            // name...) once it has flown from where it was loaded.
            let mut tag = with_raw(d.to_nbt(uuid, raw.as_ref()), self.persist.raw.get(&d.id));
            write_attachments(&mut tag, d.id, &self.entity_attachments);
            roots
                .entry(chunk)
                .or_default()
                .push((d.id, d.join_seq(), tag));
        }
        for c in &self.crystals {
            if keys.contains(&self.world.chunks.canonical(chunk_of(c.position))) {
                let mut tag = self.persist.crystal_tag(c);
                self.save_portal_cooldown(c.id, &mut tag);
                write_attachments(&mut tag, c.id, &self.entity_attachments);
                roots
                    .entry(self.world.chunks.canonical(chunk_of(c.position)))
                    .or_default()
                    .push((c.id, c.join_seq(), tag));
            }
        }
        for s in &self.ominous_spawners {
            let at = Vec3::new(s.position[0], s.position[1], s.position[2]);
            if keys.contains(&self.world.chunks.canonical(chunk_of(at))) {
                let mut tag = entity_nbt::ominous_item_spawner_to_nbt(
                    &s.item,
                    at,
                    s.spawn_item_after,
                    self.persist.uuids.get(&s.id).copied().unwrap_or(s.uuid),
                    s.raw.as_deref(),
                );
                write_attachments(&mut tag, s.id, &self.entity_attachments);
                roots
                    .entry(self.world.chunks.canonical(chunk_of(at)))
                    .or_default()
                    .push((s.id, s.join_seq(), tag));
            }
        }
        for f in &self.item_frames {
            let (lo, hi) = f.bounds();
            let at = Vec3::new(
                (lo[0] + hi[0]) / 2.0,
                (lo[1] + hi[1]) / 2.0,
                (lo[2] + hi[2]) / 2.0,
            );
            if keys.contains(&self.world.chunks.canonical(chunk_of(at))) {
                let uuid = self.saved_uuid_or_random(f.id);
                let mut tag = entity_nbt::item_frame_to_nbt(f, uuid, self.persist.raw.get(&f.id));
                write_attachments(&mut tag, f.id, &self.entity_attachments);
                roots
                    .entry(self.world.chunks.canonical(chunk_of(at)))
                    .or_default()
                    .push((f.id, f.join_seq(), tag));
            }
        }
        for c in &self.cushions {
            if keys.contains(&self.world.chunks.canonical(chunk_of(c.position))) {
                let mut tag = self.persist.cushion_tag(c);
                write_attachments(&mut tag, c.id, &self.entity_attachments);
                roots
                    .entry(self.world.chunks.canonical(chunk_of(c.position)))
                    .or_default()
                    .push((c.id, c.join_seq(), tag));
            }
        }
        for p in &self.paintings {
            let at = painting_center(p);
            if keys.contains(&self.world.chunks.canonical(chunk_of(at))) {
                let mut tag = self.persist.painting_tag(p);
                write_attachments(&mut tag, p.id, &self.entity_attachments);
                roots
                    .entry(self.world.chunks.canonical(chunk_of(at)))
                    .or_default()
                    .push((p.id, p.join_seq(), tag));
            }
        }
        for f in &self.fangs.list {
            let at = Vec3::new(f.pos[0], f.pos[1], f.pos[2]);
            if keys.contains(&self.world.chunks.canonical(chunk_of(at))) {
                let uuid = self.saved_uuid_or_random(f.id);
                let mut tag = self.fangs_to_nbt(f, uuid);
                write_attachments(&mut tag, f.id, &self.entity_attachments);
                roots
                    .entry(self.world.chunks.canonical(chunk_of(at)))
                    .or_default()
                    .push((f.id, f.join_seq(), tag));
            }
        }
        // `AreaEffectCloud.addAdditionalSaveData`: a lingering potion's cloud is
        // an entity of its chunk. A dragon's own breath carries no potion and
        // is not written.
        for c in &self.breath_clouds {
            let at = Vec3::new(c.at[0], c.at[1], c.at[2]);
            if c.potion.is_none() || !keys.contains(&self.world.chunks.canonical(chunk_of(at))) {
                continue;
            }
            let uuid = self.saved_uuid_or_random(c.id);
            let mut tag = super::potions::potion_cloud_to_nbt(c, uuid, self.persist.raw.get(&c.id));
            write_attachments(&mut tag, c.id, &self.entity_attachments);
            roots
                .entry(self.world.chunks.canonical(chunk_of(at)))
                .or_default()
                .push((c.id, c.join_seq(), tag));
        }
        for o in &self.others {
            // EntityType.noSave: Entity.getEncodeId is null, so the chunk never stores it.
            if keys.contains(&self.world.chunks.canonical(chunk_of(o.position)))
                && o.kind.as_str() != "minecraft:leash_knot"
            {
                let uuid = self.saved_uuid_or_random(o.id);
                let tag = if super::general::quarantined_kind(&o.kind)
                    && let Some(raw) = self.persist.raw.get(&o.id)
                {
                    raw.clone()
                } else {
                    let mut tag = self.other_to_nbt(o, uuid);
                    write_attachments(&mut tag, o.id, &self.entity_attachments);
                    tag
                };
                roots
                    .entry(self.world.chunks.canonical(chunk_of(o.position)))
                    .or_default()
                    .push((o.id, o.join_seq(), tag));
            }
        }
        // `PersistentEntitySectionManager.storeChunkSections`: section by
        // section, each in the order its entities joined it. An entity not
        // yet given an id is not a lookup member: its join stands in.
        let mut out: HashMap<(i32, i32), Vec<Tag>> =
            keys.iter().map(|k| (*k, Vec::new())).collect();
        let orb_entries: HashMap<_, _> = self
            .orbs
            .iter()
            .filter(|orb| keys.contains(&self.world.chunks.canonical(chunk_of(orb.position))))
            .map(|orb| (orb.join, orb.section_order))
            .collect();
        let item_entries: HashMap<_, _> = self
            .dropped
            .iter()
            .filter(|item| keys.contains(&self.world.chunks.canonical(chunk_of(item.position))))
            .map(|item| (item.join, item.section_order))
            .collect();
        {
            let admission = self.resident_entities.table.get_mut().admission_order();
            for tags in roots.values_mut() {
                tags.sort_by_cached_key(|(id, join, tag)| {
                    (section_order(tag), admission(*id).unwrap_or(*join))
                });
            }
        }
        let mut written_roots: Vec<(ChunkKey, u32)> = Vec::new();
        for (key, mut tags) in roots {
            if collect_written_ids {
                for (id, _, tag) in &tags {
                    if self.saved_entity_is_root(tag) {
                        written_roots.push((key, *id));
                    }
                }
            }
            // Reorder only the root-orb slots, then the root-item slots, so pickups
            // preserve section entry order across reload. Passengers are written with
            // their vehicles.
            for entries in [&orb_entries, &item_entries] {
                if entries.is_empty() {
                    continue;
                }
                let mut slots = Vec::new();
                let mut moved = Vec::new();
                for (_, join, tag) in &mut tags {
                    if let Some(&entry) = entries.get(join)
                        && self.saved_entity_is_root(tag)
                    {
                        let order = (section_order(tag), entry);
                        moved.push((order, std::mem::replace(tag, Tag::End)));
                        slots.push(tag);
                    }
                }
                moved.sort_by_key(|(order, _)| *order);
                for (slot, (_, tag)) in slots.into_iter().zip(moved) {
                    *slot = tag;
                }
            }
            out.entry(key)
                .or_default()
                .extend(tags.into_iter().map(|(_, _, tag)| tag));
        }
        for key in keys {
            let unknown = if remove {
                self.persist.unknown.remove(key)
            } else {
                self.persist.unknown.get(key).cloned()
            };
            if let Some(list) = unknown {
                out.entry(*key).or_default().extend(list);
            }
        }
        for tags in out.values_mut() {
            // A rider is saved inside its vehicle, not as a root of the chunk.
            tags.retain(|tag| self.saved_entity_is_root(tag));
            for tag in tags {
                // The kinds whose own writers already save their riders stay as written.
                if let Some(id) = entity_nbt::uuid(tag).and_then(|u| self.vehicle_by_uuid(u))
                    && !matches!(
                        self.level_entity(id as i32),
                        Some(
                            super::commands::Target::Mob(_)
                                | super::commands::Target::Boat(_)
                                | super::commands::Target::Cart(_)
                                | super::commands::Target::Tnt(_)
                                | super::commands::Target::General(_)
                        )
                    )
                {
                    self.put_mob_passengers(tag, id);
                }
            }
        }
        let mut written_ids: horizon_client::fast_hash::FxHashMap<u32, ChunkKey> =
            horizon_client::fast_hash::FxHashMap::default();
        if collect_written_ids {
            for (root_chunk, root_id) in written_roots {
                written_ids.insert(root_id, root_chunk);
                for passenger_id in self.passenger_tree(root_id) {
                    if self.save_root(passenger_id) == root_id {
                        written_ids.insert(passenger_id, root_chunk);
                    }
                }
            }
        }
        (out, written_ids)
    }
    /// Write the entities of every resident chunk (an autosave or quit).
    /// Without `wait` (the autosave) they are written on the region writer
    /// meanwhile: `PersistentEntitySectionManager.autoSave` stores them
    /// without `saveAll`'s flush.
    pub(super) fn save_entities(&mut self, wait: bool) -> Result<()> {
        self.save_entities_with(wait, false)
    }

    /// Like [`Game::save_entities`], with `terminal` enabling terminal limbo-entity inclusion
    /// (entities whose chunk is not currently in `world.chunks` and not owned by another live
    /// region are written under `chunk_of(position)`, merged with any existing on-disk entities
    /// in that chunk so unloaded entities are never clobbered).
    ///
    /// `terminal` must only be `true` on real shutdown / level close / `stop_region`, never on
    /// live `save-all` or autosave passes. Live saves with no active regions
    /// (`!self.regions_active()`) skip region save reconciliation and inventory scans completely
    /// for zero overhead.
    pub(super) fn save_entities_with(&mut self, wait: bool, terminal: bool) -> Result<()> {
        if !self.region_write_allowed() {
            return Err(super::region_saves::RegionAbandoned.into());
        }
        self.spawn_loaded_entities();
        self.sweep_removals_before_save();
        self.unique_entity_uuids();
        let held_keys: HashSet<(i32, i32)> = self.world.chunks.keys().copied().collect();
        let regions_active = self.regions_active();
        if !regions_active {
            self.regions.entities_before_save = None;
        }
        // Build the save index once so both the entity inventory (`save_vehicle_of`) and
        // `entity_chunks_with_ids` share the same O(1) lookup tables in a single O(N) pass.
        let (inventory, mut keys, merge_keys, mut census, (mut chunks, mut written_ids)) =
            if regions_active || terminal {
                self.with_save_index(|game| {
                    let inventory = game.collect_save_entity_inventory();
                    let mut keys = held_keys.clone();
                    keys.retain(|key| {
                        game.world.chunks[key].entity_read
                            != horizon_client::chunk::EntityRead::Unreadable
                    });
                    let mut merge_keys: HashSet<(i32, i32)> = HashSet::new();
                    if terminal {
                        for e in &inventory {
                            let stored = game.world.chunks.canonical(e.chunk);
                            if e.saveable
                                && !keys.contains(&stored)
                                && !game.chunk_owned_by_other_region(stored)
                            {
                                keys.insert(stored);
                                merge_keys.insert(stored);
                            }
                        }
                    }
                    game.name_item_holders(&keys);
                    let census = game.collect_entity_provenance(&keys);
                    let entities = game.entity_chunks_with_ids(&keys, false);
                    (inventory, keys, merge_keys, census, entities)
                })
            } else {
                let mut keys = held_keys.clone();
                keys.retain(|key| {
                    self.world.chunks[key].entity_read
                        != horizon_client::chunk::EntityRead::Unreadable
                });
                self.name_item_holders(&keys);
                let census = self.collect_entity_provenance(&keys);
                let entities = (self.entity_chunks(&keys, false), Default::default());
                (Vec::new(), keys, HashSet::new(), census, entities)
            };
        let mut snapshot = self.persist.entity_snapshot();
        let mut limbo_read_failures: Vec<(i32, i32)> = Vec::new();
        let mut originals = HashMap::new();
        if !merge_keys.is_empty() {
            // A held column unreadable at admission also has no loaded trees.
            // Merge its stored NBT at stop without spawning or assigning live ids.
            chunks.retain(|(key, tags)| !merge_keys.contains(key) || !tags.is_empty());
            // A chunk whose record does not read keeps it
            // and is dropped from this batch; healthy chunks still save below before returning an
            // error for the unpersisted limbo chunks.
            limbo_read_failures = stored_tree::merge(
                &mut chunks,
                &merge_keys,
                &held_keys,
                |(x, z)| self.save.try_load_entity_data(x, z, &mut snapshot),
                |_| false,
                &mut originals,
            );
            written_ids.retain(|id, root_chunk| {
                let failed = limbo_read_failures.contains(root_chunk);
                if failed && held_keys.contains(root_chunk) {
                    log::error!("regions: entity {id} cannot be saved in unreadable chunk {root_chunk:?} of {}", self.dim.id());
                }
                !failed
            });
            // Held read failures already protect their record. Only failed
            // unloaded merges are fatal to the terminal save.
            limbo_read_failures.retain(|key| !held_keys.contains(key));
        }
        if !merge_keys.is_empty()
            && let Some(census) = census.as_mut()
            && let Some(mut merged) = self.collect_limbo_entity_provenance(&mut chunks, &merge_keys)
        {
            for (place, held) in census.iter_mut() {
                if let horizon_core::provenance::Place::EntityChunk { cx, cz, .. } = *place
                    && let Some(merged) = merged.remove(&(cx, cz))
                {
                    *held = merged;
                }
            }
        }
        if regions_active {
            let audit = self.reconcile_entity_save(&inventory, &held_keys, &written_ids, terminal);
            let before = self.regions.entities_before_save.take();
            let dropped_since_before =
                before.is_some_and(|b| b > audit.expected && b > audit.written);
            if audit.has_loss(terminal) || dropped_since_before {
                log::warn!(
                    "regions: save lost entities in {}: expected={} written={} missing={} before={:?} \
                     worker={} terminal={} chunks={} held_parcels={} waiting_parcels={} \
                     unheld_chunk={} lent_chunk={} non_saveable={} sample={:?}",
                    self.dim.id(),
                    audit.expected,
                    audit.written,
                    audit.missing,
                    before,
                    self.regions.worker,
                    terminal,
                    held_keys.len(),
                    audit.held_parcels,
                    audit.waiting_parcels,
                    audit.unheld_chunk,
                    audit.lent_chunk,
                    audit.non_saveable,
                    audit.sample
                );
            }
        }
        if !self.region_write_allowed() {
            return Err(super::region_saves::RegionAbandoned.into());
        }
        self.prune_entity_memory();
        Self::leave_out_unread(&mut census, &mut keys, &chunks);
        let fence = self.regions.abandoned.as_deref();
        let columns = (!wait && census.is_some()).then_some(&keys);
        self.save
            .save_entity_snapshot(chunks, originals, wait, columns, fence, &snapshot)?;
        self.note_entities_stored(&keys);
        if let Some(census) = census {
            self.publish_provenance_census(horizon_core::provenance::Pass::Save, &census);
        }
        if !limbo_read_failures.is_empty() {
            return Err(LimboEntityReadError(limbo_read_failures).into());
        }
        Ok(())
    }
    /// The ledger does not hear of a save of chunks whose entity record did not read: that one stays as it is.
    fn leave_out_unread(
        census: &mut Option<EntityCensus>,
        keys: &mut HashSet<ChunkKey>,
        chunks: &[(ChunkKey, Vec<Tag>)],
    ) {
        // The batch is a subset of the selected keys, including empty columns.
        if keys.len() != chunks.len() {
            keys.clear();
            keys.extend(chunks.iter().map(|(key, _)| *key));
        }
        if let Some(census) = census {
            census.retain(|(place, _)| match place {
                horizon_core::provenance::Place::EntityChunk { cx, cz, .. } => {
                    keys.contains(&(*cx, *cz))
                }
                _ => true,
            });
        }
    }
    /// Complete a destroyed entity's scoreboard callback at logical removal,
    /// even when a vehicle's physical removal waits for the native-removal sweep.
    pub(super) fn score_destroyed_vehicle_once(&mut self, id: u32) {
        if self.persist.score_destroyed.insert(id)
            && let Some(uuid) = self.persist.uuids.get(&id)
        {
            self.score.board.entity_removed(&uuid_text(*uuid));
        }
    }

    /// `ServerLevel.EntityCallbacks.onDestroyed` → `Scoreboard.entityRemoved`
    /// for every kind of entity: a mob's body once it is removed, an item
    /// picked up or killed, an expired cloud, a discarded projectile leaves
    /// the board and its team. Unloaded and
    /// travelling entities leave `persist.uuids` first (`forget_entity`,
    /// `detach_entity`), so they keep their scores, as vanilla's do. Once a
    /// tick, for what did not go through `score_destroyed_vehicle_once`; nothing to
    /// do while no entity holds a score or a team.
    pub(super) fn score_destroyed_entities(&mut self) {
        if !self.persist.off_level.is_empty() {
            for (&id, object) in &self.persist.off_level {
                if object.is_removed()
                    && self.persist.score_destroyed.insert(id)
                    && let Some(uuid) = self.persist.uuids.get(&id)
                {
                    self.score.board.entity_removed(&uuid_text(*uuid));
                }
            }
        }
        for &id in self.persist.removed_vehicles.keys() {
            if self.persist.score_destroyed.insert(id)
                && let Some(uuid) = self.persist.uuids.get(&id)
            {
                self.score.board.entity_removed(&uuid_text(*uuid));
            }
        }
        if self.persist.uuids.is_empty() {
            return;
        }
        let candidates: Vec<(u32, [i32; 4])> = {
            let held = self.score.entity_holder_uuids();
            if held.is_empty() {
                return;
            }
            self.persist
                .uuids
                .iter()
                .filter(|(id, uuid)| {
                    !self.persist.score_destroyed.contains(*id) && held.contains(*uuid)
                })
                .map(|(&id, &uuid)| (id, uuid))
                .collect()
        };
        if candidates.is_empty() {
            return;
        }
        let mut alive = self.live_entity_ids();
        alive.extend(self.waiting_pearl_ids());
        if !self.persist.off_level.is_empty() {
            // Query residency is not destruction. Rejected objects still own
            // their UUID state until removed, just like registered objects.
            alive.extend(
                self.persist
                    .off_level
                    .iter()
                    .filter_map(|(&id, object)| (!object.is_removed()).then_some(id)),
            );
        }
        for (id, uuid) in candidates {
            if !alive.contains(&id) {
                self.score.board.entity_removed(&uuid_text(uuid));
            }
        }
    }
    /// A saved world never holds two entities under one UUID (vanilla drops the second on load): when two
    /// remembered ids carry the same UUID, the higher id, the later entity, gets a fresh one.
    pub(super) fn unique_entity_uuids(&mut self) {
        let mut ids: Vec<u32> = self.persist.uuids.keys().copied().collect();
        ids.sort_unstable();
        let mut seen: HashSet<[i32; 4]> = HashSet::with_capacity(ids.len());
        for id in ids {
            let uuid = self.persist.uuids[&id];
            if !seen.insert(uuid) {
                let mut fresh = random_uuid();
                while !seen.insert(fresh) {
                    fresh = random_uuid();
                }
                log::warn!("entity {id} shared a UUID with an earlier entity: it gets a new one");
                self.persist.uuids.insert(id, fresh);
            }
        }
    }
    pub(super) fn prune_entity_memory(&mut self) {
        if !self.persist.removed_vehicles.is_empty()
            || self.persist.off_level.values().any(OffLevel::is_removed)
        {
            // Complete the former resident's destruction before graph GC can
            // forget the UUID retained solely for dismount geometry.
            self.score_destroyed_entities();
        }
        // Forget entities that no longer exist.
        let mut alive = self.live_entity_ids();
        alive.extend(self.waiting_pearl_ids());
        if !self.persist.off_level.is_empty() || !self.persist.removed_vehicles.is_empty() {
            self.retain_off_level_objects(&mut alive);
        }
        for id in self.persist.uuids.keys() {
            if !alive.contains(id) {
                self.entity_attachments.remove(id);
            }
        }
        self.prune_entity_initializations(&alive);
        self.persist.uuids.retain(|id, _| alive.contains(id));
        self.persist.raw.retain(|id, _| alive.contains(id));
        self.persist.custom.retain(|id, _| alive.contains(id));
        self.persist
            .passenger_slots
            .retain(|id, _| alive.contains(id));
        self.persist.score_destroyed.retain(|id| alive.contains(id));
        if self.levels.parked.is_empty() {
            self.died.retain(|id| alive.contains(id));
            self.love_cause.retain(|id, _| alive.contains(id));
            self.last_hurt_by_player.retain(|id, _| alive.contains(id));
            self.stand_states.retain(|id, _| alive.contains(id));
        } else {
            let parked_alive = self.parked_live_entity_ids();
            let keep = |id: &u32| alive.contains(id) || parked_alive.contains(id);
            self.died.retain(keep);
            self.love_cause.retain(|id, _| keep(id));
            self.last_hurt_by_player.retain(|id, _| keep(id));
            self.stand_states.retain(|id, _| keep(id));
        }
        self.lead_killers
            .retain(|id, (_, dim)| *dim != self.dim || alive.contains(id));
        self.portals
            .level
            .entities
            .retain(|id, _| alive.contains(id));
    }

    /// A loaded projectile's `Owner`: living hit credit and vehicle collision identity.
    pub(in crate::game) fn claim_owner(&self, p: &mut horizon_client::projectiles::Projectile) {
        let Some(uuid) = p.owner_uuid else {
            return;
        };
        let guest = self.lan.as_ref().and_then(|host| {
            let ints = horizon_client::lan::playerdata::uuid_ints;
            host.hub
                .guests
                .iter()
                .find(|g| ints(g.uuid) == uuid)
                .map(|g| g.conn)
        });
        if guest.is_some() {
            (p.owner, p.guest) = (Some(Who::Player), guest);
        } else if p.owner.is_none() {
            p.owner = self.mob_by_uuid(uuid).map(Who::Mob);
        }
        use super::commands::Target;
        p.owner_vehicle =
            match self.target_by_uuid(horizon_client::lan::playerdata::ints_uuid(uuid)) {
                Some(Target::Boat(id) | Target::Cart(id)) => Some(id),
                _ => None,
            };
    }
    fn select_unload(
        unloaded: &[Arc<Chunk>],
        keys: &mut HashSet<ChunkKey>,
        chunks: &mut Vec<(ChunkKey, Vec<Tag>)>,
        written: &mut Option<EntityCensus>,
    ) {
        for chunk in unloaded {
            if chunk.entity_read == horizon_client::chunk::EntityRead::Unreadable {
                keys.remove(&(chunk.x, chunk.z));
            }
        }
        chunks.retain(|(key, _)| keys.contains(key));
        Self::leave_out_unread(written, keys, chunks);
    }

    /// Save and remove the entities of chunks that unloaded.
    pub(super) fn unload_entities(&mut self, unloaded: &[Arc<Chunk>]) {
        if unloaded.is_empty() {
            return;
        }
        self.spawn_loaded_entities();
        self.sweep_removals_before_save();
        let mut keys: HashSet<(i32, i32)> = unloaded.iter().map(|c| (c.x, c.z)).collect();
        self.name_item_holders(&keys);
        let census = self.collect_entity_provenance(&keys);
        let mut written = census.clone();
        let mut snapshot = horizon_client::save::EntitySnapshot::default();
        let (mut chunks, _) = self.entity_chunks_inner(&keys, true, true, Some(&mut snapshot));
        let counts: Vec<_> = chunks
            .iter()
            .map(|(key, entities)| (*key, entities.len()))
            .collect();
        // Retire every holder removed from memory, even if its record is
        // protected or a neighbour fails. Unloading is not a deletion.
        self.note_entities_stored(&keys);
        Self::select_unload(unloaded, &mut keys, &mut chunks, &mut written);
        let fence = self.regions.abandoned.as_deref();
        let saved = self.save.save_entity_snapshot(
            chunks,
            HashMap::new(),
            false,
            census.as_ref().map(|_| &keys),
            fence,
            &snapshot,
        );
        if let Err(e) = &saved
            && !e.is::<horizon_client::save::StorageFailed>()
        {
            log::warn!("Horizon: failed to save entities: {e}");
        }
        if let Some(census) = census {
            use horizon_core::provenance::Pass;
            if let Some(written) = written.filter(|_| saved.is_ok()) {
                self.publish_provenance_census(Pass::Save, &written);
            }
            self.publish_provenance_census(Pass::Unload, &census);
        }
        for (chunk, count) in counts {
            self.native_entities_unload(self.dim.id(), [chunk.0, chunk.1], count);
        }
    }
}

impl Game<'_> {
    /// Saved ticks and the save time for a chunk about to be written.
    pub(super) fn attach_save_data(&self, chunk: &mut Chunk) {
        let key = (chunk.x, chunk.z);
        let attachments = self
            .world
            .block_entities
            .chunk_attachments(chunk.x, chunk.z);
        self.attach_save_data_with(
            chunk,
            attachments,
            self.block_ticks
                .comparator_outputs
                .iter()
                .filter(move |(p, _)| (p.x >> 4, p.z >> 4) == key)
                .map(|(p, output)| (*p, *output)),
            self.block_activity
                .hoppers
                .iter()
                .filter(move |(p, _)| (p.0 >> 4, p.2 >> 4) == key)
                .map(|(p, state)| (*p, *state)),
            self.block_ticks
                .moving_pistons
                .iter()
                .filter(move |(p, _)| (p.x >> 4, p.z >> 4) == key)
                .map(|(p, piston)| (*p, *piston)),
        );
    }
    /// [`Self::attach_save_data`] for a save batch: scans the comparator,
    /// hopper, moving-piston and block-entity-attachment maps once for all
    /// chunks instead of once per chunk. A single chunk and a batch naming a
    /// chunk twice keep the single-chunk path.
    pub(super) fn attach_save_data_batch(&self, chunks: &mut [Chunk]) {
        if chunks.len() <= 1 {
            for chunk in chunks {
                self.attach_save_data(chunk);
            }
            return;
        }
        let mut keys = horizon_client::fast_hash::FxHashSet::default();
        keys.reserve(chunks.len());
        if !chunks.iter().all(|chunk| keys.insert((chunk.x, chunk.z))) {
            for chunk in chunks {
                self.attach_save_data(chunk);
            }
            return;
        }
        let mut batch = self.collect_save_batch(&keys);
        for chunk in chunks {
            let data = batch.remove(&(chunk.x, chunk.z)).unwrap_or_default();
            self.attach_save_data_with(
                chunk,
                data.attachments,
                data.comparators.into_iter(),
                data.hoppers.into_iter(),
                data.moving_pistons.into_iter(),
            );
        }
    }
    fn collect_save_batch(
        &self,
        keys: &horizon_client::fast_hash::FxHashSet<(i32, i32)>,
    ) -> horizon_client::fast_hash::FxHashMap<(i32, i32), ChunkSaveMachineData> {
        let mut batch: horizon_client::fast_hash::FxHashMap<(i32, i32), ChunkSaveMachineData> =
            horizon_client::fast_hash::FxHashMap::default();
        batch.reserve(keys.len());
        for (key, attachments) in self.world.block_entities.chunk_attachments_by_chunk(keys) {
            batch.entry(key).or_default().attachments = attachments;
        }
        for (p, output) in &self.block_ticks.comparator_outputs {
            let key = (p.x >> 4, p.z >> 4);
            if keys.contains(&key) {
                batch
                    .entry(key)
                    .or_default()
                    .comparators
                    .push((*p, *output));
            }
        }
        for (p, state) in &self.block_activity.hoppers {
            let key = (p.0 >> 4, p.2 >> 4);
            if keys.contains(&key) {
                batch.entry(key).or_default().hoppers.push((*p, *state));
            }
        }
        for (p, piston) in &self.block_ticks.moving_pistons {
            let key = (p.x >> 4, p.z >> 4);
            if keys.contains(&key) {
                batch
                    .entry(key)
                    .or_default()
                    .moving_pistons
                    .push((*p, *piston));
            }
        }
        batch
    }
    fn attach_save_data_with(
        &self,
        chunk: &mut Chunk,
        attachments: Vec<(
            (i32, i32, i32),
            horizon_mod_runtime::attachments::Attachments,
        )>,
        comparators: impl Iterator<Item = (BlockPos, i32)>,
        hoppers: impl Iterator<Item = ((i32, i32, i32), super::machines::HopperState)>,
        moving_pistons: impl Iterator<Item = (BlockPos, MovingPiston)>,
    ) {
        let pos = ChunkPos::new(chunk.x, chunk.z);
        let time = self.world.game_time;
        let mut extras: ChunkExtras = chunk.saved.as_deref().cloned().unwrap_or_default();
        extras.block_entity_attachments = attachments;
        // ComparatorBlockEntity.saveAdditional: the output belongs to the
        // circuit, not the inventory map. Overlay only that field on the raw
        // compound so components and other saved data survive.
        for (p, output) in comparators {
            if self
                .res
                .facts()
                .get(chunk.block(p.x & 15, p.y, p.z & 15))
                .name
                .as_ref()
                != "minecraft:comparator"
            {
                continue;
            }
            let at = [p.x, p.y, p.z];
            let index = extras
                .block_entities
                .iter()
                .position(|t| block_entity_pos(t) == at);
            let tag = match index {
                Some(i) => &mut extras.block_entities[i],
                None => {
                    extras.block_entities.push(Tag::compound([
                        ("id", Tag::String("minecraft:comparator".into())),
                        ("x", Tag::Int(p.x)),
                        ("y", Tag::Int(p.y)),
                        ("z", Tag::Int(p.z)),
                    ]));
                    extras.block_entities.last_mut().unwrap()
                }
            };
            if text(tag.get("id")).as_deref() != Some("minecraft:comparator") {
                *tag = Tag::compound([
                    ("id", Tag::String("minecraft:comparator".into())),
                    ("x", Tag::Int(p.x)),
                    ("y", Tag::Int(p.y)),
                    ("z", Tag::Int(p.z)),
                ]);
            }
            if let Tag::Compound(c) = tag {
                c.insert("OutputSignal".into(), Tag::Int(output));
            }
        }
        // HopperBlockEntity.saveAdditional: its inventory is modelled, but its
        // transfer phase lives in Game. The snapshot's source overlay preserves
        // the remaining NBT without changing the live source compound.
        for (p, state) in hoppers {
            if self
                .res
                .facts()
                .get(chunk.block(p.0 & 15, p.1, p.2 & 15))
                .name
                .as_ref()
                != "minecraft:hopper"
            {
                continue;
            }
            let index = extras
                .block_entity_sources
                .iter()
                .position(|(q, _)| *q == p);
            let tag = match index {
                Some(i) => &mut extras.block_entity_sources[i].1,
                None => {
                    extras.block_entity_sources.push((
                        p,
                        Tag::compound([
                            ("id", Tag::String("minecraft:hopper".into())),
                            ("x", Tag::Int(p.0)),
                            ("y", Tag::Int(p.1)),
                            ("z", Tag::Int(p.2)),
                        ]),
                    ));
                    &mut extras.block_entity_sources.last_mut().unwrap().1
                }
            };
            if text(tag.get("id")).as_deref() != Some("minecraft:hopper") {
                *tag = Tag::compound([
                    ("id", Tag::String("minecraft:hopper".into())),
                    ("x", Tag::Int(p.0)),
                    ("y", Tag::Int(p.1)),
                    ("z", Tag::Int(p.2)),
                ]);
            }
            if let Tag::Compound(c) = tag {
                c.insert("TransferCooldown".into(), Tag::Int(state.cooldown));
            }
        }
        // A chunk the scheduler hasn't registered yet (one loaded and
        // unloaded again before the next tick) still holds its saved ticks:
        // `register_chunk_ticks` empties that list once it takes them.
        if let Some(t) = self.block_ticks.blocks.chunk(pos) {
            extras.block_ticks = t.pack(time);
        }
        if let Some(t) = self.block_ticks.fluids.chunk(pos) {
            extras.fluid_ticks = t.pack(time);
        }
        extras.last_update = time;
        // PistonMovingBlockEntity.saveAdditional: a block caught mid-move is
        // saved with its chunk (arismoko/horizon#3310).
        for (p, piston) in moving_pistons {
            extras
                .block_entities
                .retain(|tag| block_entity_pos(tag) != [p.x, p.y, p.z]);
            extras
                .block_entities
                .push(self.saved_moving_piston(p, &piston));
        }
        // TheEndGatewayBlockEntity saves its Age (the server copy's).
        for tag in &mut extras.block_entities {
            let pos = [tag.get("x"), tag.get("y"), tag.get("z")]
                .map(|v| horizon_client::save::number(v).unwrap_or(0) as i32);
            if let Some(g) = self.be_anims.gateway_servers.get(&pos)
                && let Some(age) = tag.get_mut("Age")
            {
                *age = horizon_core::nbt::Tag::Long(g.age);
            }
        }
        write_inhabited_time(&self.world.inhabited, (chunk.x, chunk.z), &mut extras);
        chunk.saved = Some(Arc::new(extras));
    }
    /// Register a newly resident chunk with the tick scheduler, with the
    /// block and fluid ticks it was saved with (`LevelChunk.registerTickContainerInLevel`
    /// at FULL). They are unpacked when the chunk starts ticking
    /// (`start_ticking_chunks`).
    pub(super) fn register_chunk_ticks(&mut self, key: (i32, i32)) {
        let pos = ChunkPos::new(key.0, key.1);
        let saved = self.world.chunks.get(&key).and_then(|c| c.saved.clone());
        // Load before the first block-entity tick, including while ticks are
        // frozen. The scheduler's maps are authoritative from this point on.
        if let Some(saved) = saved.as_deref() {
            for tag in &saved.block_entities {
                let p = block_entity_pos(tag);
                if text(tag.get("id")).as_deref() == Some("minecraft:comparator")
                    && self.data_block_name(p) == "minecraft:comparator"
                    && let Some(tag) = horizon_client::block_entity_nbt::canonical(tag)
                    && let Some(Tag::Int(output)) = tag.get("OutputSignal")
                {
                    self.block_ticks
                        .comparator_outputs
                        .insert(BlockPos::new(p[0], p[1], p[2]), *output);
                }
            }
            for (p, tag) in &saved.block_entity_sources {
                if text(tag.get("id")).as_deref() == Some("minecraft:hopper")
                    && self.data_block_name([p.0, p.1, p.2]) == "minecraft:hopper"
                {
                    self.block_activity.hoppers.insert(
                        self.world.block_entities.stored(*p),
                        super::machines::HopperState::load(tag),
                    );
                }
            }
        }
        // ChunkAccess.inhabitedTime as saved.
        read_inhabited_time(&mut self.world.inhabited, key, saved.as_deref());
        let (blocks, fluids) = saved.as_deref().map_or((Vec::new(), Vec::new()), |s| {
            (s.block_ticks.clone(), s.fluid_ticks.clone())
        });
        let loaded = !blocks.is_empty() || !fluids.is_empty();
        let added = self
            .block_ticks
            .add_chunk(
                pos,
                ChunkTicks::from_saved(blocks),
                ChunkTicks::from_saved(fluids),
            )
            .is_ok();
        if (added && loaded) || self.block_ticks.has_pending(pos) {
            self.tick_chunks.wait(key);
        }
        // The saved list is consumed: later saves take the scheduler's ticks.
        if loaded {
            self.world
                .chunks
                .mutate_chunk(key, |c| drop_saved_ticks(Arc::make_mut(c)));
        }
        // PistonMovingBlockEntity.loadAdditional: blocks saved mid-move carry
        // on moving; later saves take them from the level (arismoko/horizon#3310).
        let pistons: Vec<_> = saved.as_deref().map_or_else(Vec::new, |s| {
            s.block_entities
                .iter()
                .filter_map(|tag| self.moving_piston_from_nbt(tag))
                .collect()
        });
        if pistons.is_empty() {
            return;
        }
        for &(pos, piston) in &pistons {
            self.restore_moving_piston(pos, piston, saved.as_deref());
        }
        self.world.chunks.mutate_chunk(key, |c| {
            let c = Arc::make_mut(c);
            if let Some(s) = c.saved.as_mut() {
                Arc::make_mut(s).block_entities.retain(|tag| {
                    let at = block_entity_pos(tag);
                    !pistons.iter().any(|(p, _)| [p.x, p.y, p.z] == at)
                });
            }
        });
    }
    /// Register a chunk returned from a live region transfer (`ChunkMap::take_back` / `lend`)
    /// with the tick scheduler without overwriting live `inhabited`, `hoppers`,
    /// `comparator_outputs`, or `moving_pistons` state from stale saved NBT.
    pub(super) fn register_returned_chunk_ticks(&mut self, key: (i32, i32)) {
        let pos = ChunkPos::new(key.0, key.1);
        if self.block_ticks.blocks.chunk(pos).is_none()
            && self.block_ticks.fluids.chunk(pos).is_none()
        {
            let (blocks, fluids) = self
                .world
                .chunks
                .get(&key)
                .and_then(|c| c.saved.as_deref())
                .map_or((Vec::new(), Vec::new()), |s| {
                    (s.block_ticks.clone(), s.fluid_ticks.clone())
                });
            let loaded = !blocks.is_empty() || !fluids.is_empty();
            let _ = self.block_ticks.add_chunk(
                pos,
                ChunkTicks::from_saved(blocks),
                ChunkTicks::from_saved(fluids),
            );
            if loaded {
                self.world
                    .chunks
                    .mutate_chunk(key, |c| drop_saved_ticks(Arc::make_mut(c)));
            }
        }
        if self.block_ticks.has_pending(pos) {
            self.tick_chunks.wait(key);
        }
    }
    /// `PistonMovingBlockEntity.loadAdditional`, for a `minecraft:piston`
    /// entity whose block is still a moving piston.
    fn moving_piston_from_nbt(&self, tag: &Tag) -> Option<(BlockPos, MovingPiston)> {
        use horizon_client::save::{float, number};
        if text(tag.get("id")).as_deref() != Some("minecraft:piston") {
            return None;
        }
        let [x, y, z] = block_entity_pos(tag);
        let here = self.world.block(x, y, z);
        if &*self.res.facts().get(here).name != "minecraft:moving_piston" {
            return None;
        }
        let moved_state = tag
            .get("blockState")
            .and_then(|t| self.state_from_nbt(t))
            .or_else(|| self.pack.assets.registry.default_state("minecraft:air"))?;
        let direction = usize::try_from(number(tag.get("facing")).unwrap_or(0))
            .ok()
            .and_then(|i| Direction::ALL.get(i).copied())
            .unwrap_or(Direction::Down);
        let progress = float(tag.get("progress")).unwrap_or(0.0) as f32;
        let flag = |k: &str| number(tag.get(k)).unwrap_or(0) != 0;
        Some((
            BlockPos::new(x, y, z),
            MovingPiston {
                moved_state,
                direction,
                extending: flag("extending"),
                source: flag("source"),
                progress,
                progress_o: progress,
                last_ticked: 0,
                death_ticks: 0,
                id: 0,
            },
        ))
    }
}

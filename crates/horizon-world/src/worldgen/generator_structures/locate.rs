impl StructureState {
    /// ChunkGenerator.findNearestMapStructure: the nearest start of one of
    /// `names` from block `from` (rings: every ring chunk; random spreads:
    /// sectors in growing squares up to `radius`). Returns the structure and
    /// its locate position (the start chunk's corner at y 0). `skip` says a
    /// start (structure name, its chunk) can't be referenced again
    /// (`StructureStart.canBeReferenced`): the search goes on past it.
    pub(super) fn locate<C: super::structure::start::StartContext>(
        &self,
        context: &mut C,
        names: &[String],
        from: [i32; 3],
        radius: i32,
        skip: &dyn Fn(&str, ChunkPos) -> bool,
    ) -> Option<(String, [i32; 3])> {
        let alias = context.alias();
        if !alias.is_some() {
            return self.locate_in(context, names, from, radius, skip);
        }
        // With a chunk alias only stored chunks own starts: the search runs from the stored
        // position of `from` and from its aliases beside the stored chunks (for what lies across
        // an aliased edge), and each find is told moved back to `from`'s side.
        let (cx, cz) = (from[0] >> 4, from[2] >> 4);
        let (sx, sz) = alias.chunk(cx, cz);
        let mut images = vec![(sx, sz)];
        // `radius` counts placement sectors: the chunks they span, at the widest spacing.
        let spacing = self
            .possible_sets
            .iter()
            .filter_map(|&si| self.registry.sets[si].spacing())
            .max()
            .unwrap_or(1)
            .max(1);
        let reach = radius
            .max(1)
            .saturating_mul(spacing)
            .saturating_add(spacing + 8);
        alias.aliases_near(sx, sz, reach, |image| images.push(image));
        let mut best: Option<(i64, String, [i32; 3])> = None;
        for (ix, iz) in images {
            let shift = [(ix - cx) * 16, (iz - cz) * 16];
            let image = [from[0] + shift[0], from[1], from[2] + shift[1]];
            let Some((name, mut at)) = self.locate_in(context, names, image, radius, skip) else {
                continue;
            };
            at[0] -= shift[0];
            at[2] -= shift[1];
            let (dx, dz) = (i64::from(at[0] - from[0]), i64::from(at[2] - from[2]));
            let d = dx * dx + dz * dz;
            if best.as_ref().is_none_or(|(b, ..)| d < *b) {
                best = Some((d, name, at));
            }
        }
        best.map(|(_, name, at)| (name, at))
    }
    /// [`Self::locate`] from `from` as it is, taking starts only from stored chunks when the level
    /// has a chunk alias.
    fn locate_in<C: super::structure::start::StartContext>(
        &self,
        context: &mut C,
        names: &[String],
        from: [i32; 3],
        radius: i32,
        skip: &dyn Fn(&str, ChunkPos) -> bool,
    ) -> Option<(String, [i32; 3])> {
        let alias = context.alias();
        let seed = context.seed();
        self.list_mod_placements(context);
        // Preserve lookup order for providers and give recursive exclusion
        // checks every candidate. Other random-spread sets cannot read rings.
        static NONE: Rings = Rings::new();
        let spread_rings = if self.full_ring_margin().is_some() {
            self.rings(context, &|| true)?
        } else {
            &NONE
        };
        let wanted = |s: usize| names.iter().any(|n| *n == self.registry.structures[s].name);
        let dist = |p: [i32; 3]| {
            let (dx, dz) = (f64::from(p[0] - from[0]), f64::from(p[2] - from[2]));
            dx * dx + dz * dz
        };
        let mut best: Option<(f64, String, [i32; 3])> = None;
        let wanted_structures: Vec<usize> = (0..self.registry.structures.len())
            .filter(|&s| wanted(s))
            .collect();
        let found_at =
            |this: &Self, context: &mut C, chunk: ChunkPos, eff_seed: i64| -> Option<String> {
                // With a chunk alias only stored chunks own starts.
                if alias.chunk(chunk.x, chunk.z) != (chunk.x, chunk.z) {
                    return None;
                }
                // StructureCheck.checkStart: a chunk with no starts built or saved yet is first
                // asked whether a wanted structure could start there (canCreateStructure, a
                // jigsaw's start piece and its biome), and only then are all its starts built,
                // layouts included. A map's search for a camp of a rarer biome built thousands of
                // chunks' starts on the server thread, seconds of it (#8669).
                if this.starts.get((chunk.x, chunk.z)).is_none() {
                    if context.is_old_chunk(chunk) {
                        // Only rule out misses. A possible hit still needs the
                        // saved pieces and the normal reference checks below.
                        if !context.may_have_saved_start(chunk, names) {
                            return None;
                        }
                    } else if !wanted_structures.iter().any(|&s| {
                        may_start(
                            &this.registry,
                            &this.resources,
                            &this.bindings,
                            context,
                            s,
                            chunk,
                            eff_seed,
                        )
                    }) {
                        return None;
                    }
                }
                this.starts_at(context, chunk)
                    .iter()
                    .find(|s| wanted(s.structure) && !skip(&s.name, chunk))
                    .map(|s| s.name.clone())
            };
        let mut spaced_sets = Vec::new();
        for &si in &self.possible_sets {
            let set = &self.registry.sets[si];
            if !set.structures.iter().any(|(s, _)| wanted(*s)) {
                continue;
            }
            match set.spacing() {
                None => {
                    // Rings: nearest by the chunk's (8, 32, 8) block.
                    // A mod's placement that lists its chunks is searched the same way; one that
                    // doesn't is not found, as `findNearestMapStructure` skips other types.
                    let accept = |context: &mut C, c: ChunkPos, rings: &Rings| {
                        (self.registry.is_structure_chunk(set, seed, c.x, c.z, rings))
                            .then(|| found_at(self, context, c, seed))
                            .flatten()
                    };
                    let nearest = if set.is_mod_placed() {
                        let mut nearest: Option<(i128, ChunkPos, String)> = None;
                        let listed = StructureRegistry::listed_chunks(set, spread_rings);
                        for &c in listed.unwrap_or_default() {
                            let d = ring_distance(c, from[0], from[2]);
                            if nearest.as_ref().is_none_or(|(n, ..)| d < *n)
                                && let Some(name) = accept(context, c, spread_rings)
                            {
                                nearest = Some((d, c, name));
                            }
                        }
                        nearest.map(|(_, c, name)| (c, name))
                    } else {
                        self.nearest_ring(context, si, [from[0], from[2]], &accept)
                    };
                    if let Some((c, name)) = nearest {
                        let p = set.locate_pos(c);
                        let d = dist(p);
                        if best.as_ref().is_none_or(|(b, ..)| d < *b) {
                            best = Some((d, name, p));
                        }
                    }
                }
                Some(spacing) => {
                    spaced_sets.push((si, spacing));
                }
            }
        }
        if !spaced_sets.is_empty() {
            let (cx, cz) = (from[0] >> 4, from[2] >> 4);
            // ChunkGenerator.findNearestMapStructure: expands outward ring by ring across all
            // candidate sets, stops at the first ring with any hit, and takes the first hit in
            // each ring for each set.
            for r in 0..=radius {
                let mut found_in_ring = false;
                for &(si, spacing) in &spaced_sets {
                    let set = &self.registry.sets[si];
                    let mut candidates = (-r..=r)
                        .flat_map(|dx| {
                            (-r..=r)
                                .filter(move |&dz| dx.abs() == r || dz.abs() == r)
                                .flat_map(move |dz| {
                                    self.registry.spread_candidates(
                                        set,
                                        seed,
                                        cx + spacing * dx,
                                        cz + spacing * dz,
                                    )
                                })
                        })
                        .filter(|(c, _)| {
                            self.registry.candidate_allows_start(
                                set,
                                seed,
                                c.x,
                                c.z,
                                spread_rings,
                                true,
                            )
                        });
                    // Only the independent storage reads run ahead, within
                    // this ring. Starts, skip checks and ties stay in order.
                    let batch = if !alias.is_some() && self.registry.can_batch_spread(set) {
                        64
                    } else {
                        1
                    };
                    let mut next = Vec::with_capacity(batch);
                    let mut cold = Vec::with_capacity(batch);
                    'ring: loop {
                        next.extend(candidates.by_ref().take(batch));
                        if next.is_empty() {
                            break;
                        }
                        if next.len() > 1 {
                            cold.clear();
                            cold.extend(next.iter().filter_map(|&(c, _)| {
                                (!self.starts.contains((c.x, c.z))).then_some(c)
                            }));
                            context.prefetch_old_chunks(&mut cold);
                        }
                        for (c, eff_seed) in next.drain(..) {
                            if let Some(name) = found_at(self, context, c, eff_seed) {
                                let p = set.locate_pos(c);
                                let d = dist(p);
                                if best.as_ref().is_none_or(|(b, ..)| d < *b) {
                                    best = Some((d, name, p));
                                }
                                found_in_ring = true;
                                break 'ring;
                            }
                        }
                    }
                }
                if found_in_ring {
                    break;
                }
            }
        }
        best.map(|(_, n, p)| (n, p))
    }
    /// While another worker builds `at`, a chunk this window needs, build
    /// starts for halo chunks (rings 9..=24 around `chunk`, nearest first)
    /// instead of idling on the `at` lock: neighbouring chunks ask for those
    /// next, and the cache keeps the first build whoever does it, so the work
    /// is spent once rather than waited out by every worker queueing on the
    /// same chunk (a large jigsaw start takes milliseconds to build). No
    /// locks are held while helping, so there is no new lock ordering.
    ///
    /// Helping pays only under real contention, so it stays off until this
    /// generator has seen HALO_HELP_GATE contended builds, and one wait
    /// builds at most HALO_HELP_CAP halo chunks; the cursor only moves
    /// forward within a `references` call, and with the halo exhausted the
    /// caller takes the old blocking wait. Returns how many halo chunks
    /// were built. Halo builds are ordinary `build_starts` calls for
    /// deterministic per-chunk starts, arbitrated by the same work locks and
    /// first-wins cache as window builds, so who builds a chunk first cannot
    /// change the kept starts.
    fn help_halo(
        &self,
        context: &mut impl super::structure::start::StartContext,
        chunk: ChunkPos,
        at: ChunkPos,
        halo: &mut HaloCursor,
    ) -> usize {
        let mut helped = 0usize;
        while helped < HALO_HELP_CAP
            && self.contention.load(Ordering::Relaxed) >= HALO_HELP_GATE
            && self.starts.get((at.x, at.z)).is_none()
        {
            let mut built = false;
            while let Some(cand) = halo.next_position(chunk) {
                if self.starts.get((cand.x, cand.z)).is_none()
                    && self.build_starts(context, cand, false).is_some()
                {
                    built = true;
                    break;
                }
            }
            if !built {
                break;
            }
            helped += 1;
        }
        helped
    }
    /// ChunkGenerator.createReferences: starts within 8 chunks whose box
    /// intersects this chunk's column.
    pub(super) fn references(
        &self,
        context: &mut impl super::structure::start::StartContext,
        chunk: ChunkPos,
    ) -> Vec<Arc<StructureStart>> {
        let (bx, bz) = (chunk.x * 16, chunk.z * 16);
        let mut out = Vec::new();
        let push_intersecting = |out: &mut Vec<Arc<StructureStart>>,
                                 starts: &[Arc<StructureStart>]| {
            for start in starts {
                let b = start.bounding_box;
                if b.max[0] >= bx && b.min[0] <= bx + 15 && b.max[2] >= bz && b.min[2] <= bz + 15 {
                    out.push(start.clone());
                }
            }
        };
        // Workers generating neighbouring chunks ask for the same starts in the
        // same order: build those no other worker is building first, and wait
        // for the others only then, rather than all queueing behind each one.
        let mut busy = [ChunkPos::new(0, 0); 289];
        let mut busy_count = 0usize;
        let mut deferred: [Option<Starts>; 289] = [const { None }; 289];
        let mut idx = 0usize;
        // With a chunk alias only stored chunks own starts (`StartContext::alias`).
        let alias = context.alias();
        let empty = self.starts.empty_in_new::<289>(&std::array::from_fn(|i| {
            (chunk.x - 8 + (i / 17) as i32, chunk.z - 8 + (i % 17) as i32)
        }));
        for sx in chunk.x - 8..=chunk.x + 8 {
            for sz in chunk.z - 8..=chunk.z + 8 {
                let at = ChunkPos::new(sx, sz);
                if empty[idx] || alias.chunk(sx, sz) != (sx, sz) {
                    idx += 1;
                    continue;
                }
                match self.build_starts(context, at, false) {
                    Some(starts) if !starts.is_empty() => {
                        if busy_count == 0 {
                            push_intersecting(&mut out, starts.as_slice());
                        } else {
                            deferred[idx] = Some(starts);
                        }
                    }
                    Some(_) => {}
                    None => {
                        busy[busy_count] = at;
                        busy_count += 1;
                    }
                }
                idx += 1;
            }
        }
        if busy_count > 0 {
            // Help on halo chunks while waiting out each busy chunk (see
            // `help_halo`); the cursor moves only forward within this call.
            let mut halo = HaloCursor::new();
            let mut bi = 0usize;
            let mut slot_idx = 0usize;
            for sx in chunk.x - 8..=chunk.x + 8 {
                for sz in chunk.z - 8..=chunk.z + 8 {
                    let at = ChunkPos::new(sx, sz);
                    if bi < busy_count && busy[bi] == at {
                        bi += 1;
                        self.help_halo(context, chunk, at, &mut halo);
                        let starts = self.starts_at(context, at);
                        push_intersecting(&mut out, starts.as_slice());
                    } else if let Some(starts) = deferred[slot_idx].take() {
                        push_intersecting(&mut out, starts.as_slice());
                    }
                    slot_idx += 1;
                }
            }
        }
        if out.len() <= 1 {
            return out;
        }
        // Vanilla keeps each structure's references in a LongOpenHashSet and
        // places the starts in its iteration order; reorder each structure's
        // starts within the slots they already occupy.
        let mut slots: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
        for (i, start) in out.iter().enumerate() {
            slots.entry(start.structure).or_default().push(i);
        }
        let original = out.clone();
        for slots in slots.values().filter(|s| s.len() > 1) {
            let keys: Vec<i64> = slots
                .iter()
                .map(|&i| {
                    let c = original[i].chunk;
                    i64::from(c.x as u32) | (i64::from(c.z as u32) << 32)
                })
                .collect();
            for (&slot, &from) in slots.iter().zip(&super::long_set::iteration_order(&keys)) {
                out[slot] = original[slots[from]].clone();
            }
        }
        out
    }
    /// `across`: the starts reaching aliases of this chunk, with each alias's offset in blocks.
    pub(super) fn beardifier(
        &self,
        references: &[Arc<StructureStart>],
        across: &[(Vec<Arc<StructureStart>>, [i32; 2])],
        chunk: ChunkPos,
    ) -> Option<Beardifier> {
        beardifier_across(&self.registry, references, across, chunk)
    }
}

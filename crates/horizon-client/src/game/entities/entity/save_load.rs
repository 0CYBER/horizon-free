/// The type ids the minecart kind loads.
fn loads_as_cart(kind: &str) -> bool {
    super::minecarts::CartKind::from_id(kind).is_some()
}
/// The type id the primed TNT kind loads.
fn loads_as_tnt(kind: &str) -> bool {
    kind == "minecraft:tnt"
}

/// One live entity snapshot used for save conservation and terminal unheld-chunk inclusion.
pub(super) struct SaveEntityEntry {
    pub id: u32,
    pub kind: Cow<'static, str>,
    pub pos: [f64; 3],
    pub chunk: (i32, i32),
    pub saveable: bool,
}

/// Exact reconciliation of live entities in this game against the entity ids written by a save.
#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct EntitySaveAudit {
    /// Saveable entities this game was responsible for writing in this save.
    pub expected: usize,
    /// How many of `expected` were actually encoded into the save batch.
    pub written: usize,
    /// Saveable entities this game was responsible for that were NOT written (total or partial).
    pub missing: usize,
    /// Entities still in `crossing.held` for this dimension.
    pub held_parcels: usize,
    /// Entities still in `crossing.waiting` for this dimension.
    pub waiting_parcels: usize,
    /// Saveable entities whose chunk is not held in `world.chunks` (and not lent).
    pub unheld_chunk: usize,
    /// Saveable entities standing in chunks owned by another resident region.
    pub lent_chunk: usize,
    /// Live entities whose kind or flags are intentionally not saved to chunk files.
    pub non_saveable: usize,
    /// Bounded diagnostic sample (up to 8 entries) with reason, kind, id, position, and chunk.
    pub sample: Vec<String>,
}

impl EntitySaveAudit {
    pub(super) fn has_loss(&self, terminal: bool) -> bool {
        self.missing > 0 || (terminal && (self.held_parcels > 0 || self.waiting_parcels > 0))
    }
}

impl Game<'_> {
    /// The type ids the mob kind loads.
    fn loads_as_mob(&self, kind: &str) -> bool {
        self.res.mob_types().contains_key(kind)
    }
    /// The type ids the boat kind loads.
    fn loads_as_boat(&self, kind: &str) -> bool {
        super::boats::any_boat_wood(kind)
            .is_some_and(|(wood, chest)| self.boat_models.has(wood, chest))
    }
    /// Loads a saved entity as the first kind in `entity_lists!` that claims
    /// its type id: `Err` hands the compound back when none does.
    pub(super) fn load_listed(
        &mut self,
        kind: &str,
        uuid: Option<[i32; 4]>,
        player_uuid: Option<[i32; 4]>,
        tag: Tag,
    ) -> Result<(), Tag> {
        load_entity_of_any_kind!(self, kind, uuid, player_uuid, tag, &mut None)
    }
    /// Restore a live portal object with its explicitly captured runtime ownership.
    /// This dispatch covers only reconstructible portal kinds; ordinary disk loads
    /// continue through the canonical kind walk without transfer state.
    pub(super) fn load_listed_transferred(
        &mut self,
        kind: &str,
        uuid: Option<[i32; 4]>,
        player_uuid: Option<[i32; 4]>,
        tag: Tag,
        state: super::entity_initialization::TransferredEntityState,
    ) -> Result<(), Tag> {
        let mut state = Some(state);
        load_entity_of_any_kind!(self, kind, uuid, player_uuid, tag, &mut state)
            .or_else(|tag| {
                self.load_unlisted_transferred(
                    Self::chunk_of(horizon_client::entity_nbt::position(&tag).unwrap_or_default()),
                    kind,
                    uuid,
                    tag,
                    &mut state,
                )
            })
            .or_else(|tag| {
                let saved = tag.clone();
                self.load_other_transferred(tag, kind, state.take())
                    .map(|_| ())
                    .ok_or(saved)
            })
    }

    /// The ids of the entities that are not on the walk of `entity_lists!`.
    pub(super) fn entity_ids_off_walk(&self) -> impl Iterator<Item = u32> + '_ {
        self.cushions
            .iter()
            .map(|e| e.id)
            .chain(self.item_frames.iter().map(|e| e.id))
            .chain(self.paintings.iter().map(|e| e.id))
            .chain(self.others.iter().map(|e| e.id))
            .chain(self.breath_clouds.iter().map(|e| e.id))
            .chain(self.fangs.list.iter().map(|e| e.id))
            .chain(self.crystals.iter().map(|e| e.id))
            .chain(self.dragon.iter().map(|e| e.id))
            .chain(
                self.dragon
                    .iter()
                    .filter(|dragon| dragon.id != 0)
                    .flat_map(|dragon| {
                        (0..dragon.parts.len())
                            .filter_map(move |offset| dragon.id.checked_add(offset as u32 + 1))
                    }),
            )
            .chain(self.ominous_spawners.iter().map(|e| e.id))
            .chain(self.resident_entities.knots.iter().map(|e| e.id))
            // Cast hooks live with their players, not in the saveable lists.
            // Keep both their identities and attachment holders until they leave.
            .chain(self.fishing_hooks_here().map(|(hook, _)| hook.id()))
            .chain(self.natural_knot_id_iter())
    }
    /// The ids of every entity in the level that is not removed: one walk.
    pub(super) fn live_entity_ids(&self) -> HashSet<u32> {
        let mut alive: HashSet<u32> = self.entity_ids_off_walk().collect();
        for_each_entity!(entity_lists_of!(self), entity => {
            if !entity.is_removed() {
                alive.insert(entity.id());
            }
        });
        alive
    }
    /// Bounded diagnostics for a region with live entities but no entity records.
    #[allow(dead_code)]
    pub(super) fn empty_entity_save_details(&self) -> Vec<String> {
        let mut details = Vec::new();
        for_each_entity!(entity_lists_of!(self), entity => {
            if !entity.is_removed() && details.len() < 8 {
                let pos = entity.position();
                let key = ((pos.x.floor() as i32) >> 4, (pos.z.floor() as i32) >> 4);
                let kind = std::any::type_name_of_val(entity).rsplit("::").next().unwrap_or("?");
                let held = self.world.chunks.contains_key(&key);
                let lent = self.streaming.lent.as_ref().is_some_and(|set| set.contains(&key));
                details.push(format!("{kind} #{} held={held} lent={lent}", entity.id()));
            }
        });
        details
    }

    /// Live entity entry for save conservation and terminal limbo-chunk inclusion (B2/B3).
    pub(super) fn collect_save_entity_inventory(&self) -> Vec<SaveEntityEntry> {
        let mut out = Vec::new();
        let chunk_of_pos = |x: f64, z: f64| ((x.floor() as i32) >> 4, (z.floor() as i32) >> 4);
        let is_unsaved = |id: u32| self.persist.unsaved.contains(&id);

        for_each_entity!(entity_lists_of!(self), entity => {
            let id = entity.id();
            let pos = entity.position();
            let kind = entity.native_type();
            let saveable = entity.saves_in_chunk()
                && !is_unsaved(id)
                && crate::game::spawner::entity_type_saves(&kind);
            out.push(SaveEntityEntry {
                id,
                kind,
                pos: [pos.x, pos.y, pos.z],
                chunk: chunk_of_pos(pos.x, pos.z),
                saveable,
            });
        });

        // Off-walk entity lists (all lists encoded outside `entity_lists!` plus non-saveable kinds).
        for d in self.dragon.iter() {
            out.push(SaveEntityEntry {
                id: d.id,
                kind: Cow::Borrowed("minecraft:ender_dragon"),
                pos: [d.position.x, d.position.y, d.position.z],
                chunk: chunk_of_pos(d.position.x, d.position.z),
                saveable: !is_unsaved(d.id),
            });
        }
        for c in &self.crystals {
            out.push(SaveEntityEntry {
                id: c.id,
                kind: Cow::Borrowed("minecraft:end_crystal"),
                pos: [c.position.x, c.position.y, c.position.z],
                chunk: chunk_of_pos(c.position.x, c.position.z),
                saveable: !is_unsaved(c.id),
            });
        }
        for s in &self.ominous_spawners {
            out.push(SaveEntityEntry {
                id: s.id,
                kind: Cow::Borrowed("minecraft:ominous_item_spawner"),
                pos: s.position,
                chunk: chunk_of_pos(s.position[0], s.position[2]),
                saveable: !is_unsaved(s.id),
            });
        }
        for f in &self.item_frames {
            let (lo, hi) = f.bounds();
            let pos = [
                (lo[0] + hi[0]) / 2.0,
                (lo[1] + hi[1]) / 2.0,
                (lo[2] + hi[2]) / 2.0,
            ];
            out.push(SaveEntityEntry {
                id: f.id,
                kind: Cow::Borrowed(if f.glow {
                    "minecraft:glow_item_frame"
                } else {
                    "minecraft:item_frame"
                }),
                pos,
                chunk: chunk_of_pos(pos[0], pos[2]),
                saveable: !is_unsaved(f.id),
            });
        }
        for c in &self.cushions {
            out.push(SaveEntityEntry {
                id: c.id,
                kind: Cow::Borrowed("cushion"),
                pos: [c.position.x, c.position.y, c.position.z],
                chunk: chunk_of_pos(c.position.x, c.position.z),
                saveable: !is_unsaved(c.id),
            });
        }
        for p in &self.paintings {
            let (lo, hi) = p.bounds();
            let pos = [
                (lo[0] + hi[0]) / 2.0,
                (lo[1] + hi[1]) / 2.0,
                (lo[2] + hi[2]) / 2.0,
            ];
            out.push(SaveEntityEntry {
                id: p.id,
                kind: Cow::Borrowed("minecraft:painting"),
                pos,
                chunk: chunk_of_pos(pos[0], pos[2]),
                saveable: !is_unsaved(p.id),
            });
        }
        for f in &self.fangs.list {
            out.push(SaveEntityEntry {
                id: f.id,
                kind: Cow::Borrowed("minecraft:evoker_fangs"),
                pos: f.pos,
                chunk: chunk_of_pos(f.pos[0], f.pos[2]),
                saveable: !is_unsaved(f.id),
            });
        }
        for c in &self.breath_clouds {
            out.push(SaveEntityEntry {
                id: c.id,
                kind: Cow::Borrowed("minecraft:area_effect_cloud"),
                pos: c.at,
                chunk: chunk_of_pos(c.at[0], c.at[2]),
                saveable: c.potion.is_some() && !is_unsaved(c.id),
            });
        }
        for o in &self.others {
            let saveable = o.kind.as_str() != "minecraft:leash_knot"
                && crate::game::spawner::entity_type_saves(&o.kind)
                && !is_unsaved(o.id);
            out.push(SaveEntityEntry {
                id: o.id,
                kind: Cow::Owned(o.kind.clone()),
                pos: [o.position.x, o.position.y, o.position.z],
                chunk: chunk_of_pos(o.position.x, o.position.z),
                saveable,
            });
        }
        for k in &self.resident_entities.knots {
            let pos = [
                f64::from(k.fence[0]) + 0.5,
                f64::from(k.fence[1]) + 0.5,
                f64::from(k.fence[2]) + 0.5,
            ];
            out.push(SaveEntityEntry {
                id: k.id,
                kind: Cow::Borrowed("minecraft:leash_knot"),
                pos,
                chunk: chunk_of_pos(pos[0], pos[2]),
                saveable: false,
            });
        }
        for (hook, _) in self.fishing_hooks_here() {
            out.push(SaveEntityEntry {
                id: hook.id,
                kind: Cow::Borrowed("minecraft:fishing_bobber"),
                pos: [hook.position.x, hook.position.y, hook.position.z],
                chunk: chunk_of_pos(hook.position.x, hook.position.z),
                saveable: false,
            });
        }

        // Riders save inside their root vehicle's chunk (or not at all if the root is retained
        // off-level or marked unsaved).
        let pos_by_id: horizon_client::fast_hash::FxHashMap<u32, [f64; 3]> =
            out.iter().map(|e| (e.id, e.pos)).collect();
        for entry in &mut out {
            if !entry.saveable {
                continue;
            }
            let root = self.save_root(entry.id);
            if root != entry.id {
                if self.persist.unsaved.contains(&root)
                    || self.persist.off_level.contains_key(&root)
                {
                    entry.saveable = false;
                } else if let Some(&rp) = pos_by_id.get(&root) {
                    entry.chunk = chunk_of_pos(rp[0], rp[2]);
                }
            }
        }
        out
    }

    /// How many live entities this game alone is responsible for writing in a save (`terminal`:
    /// includes owned-but-unheld limbo chunks). Never counts lent chunks or resident regions.
    #[cfg(test)]
    pub(super) fn expected_saveable_entity_count(&self, terminal: bool) -> usize {
        self.collect_save_entity_inventory()
            .into_iter()
            .filter(|e| {
                e.saveable
                    && !self.chunk_owned_by_other_region(e.chunk)
                    && (terminal || self.world.chunks.contains_key(&e.chunk))
            })
            .count()
    }

    /// Reconciles the live entity inventory against the exact set of entity ids written to disk,
    /// detecting both total and partial losses and labelling every unexplained or notable gap.
    pub(super) fn reconcile_entity_save(
        &self,
        inventory: &[SaveEntityEntry],
        held_keys: &HashSet<(i32, i32)>,
        written_ids: &horizon_client::fast_hash::FxHashMap<u32, (i32, i32)>,
        terminal: bool,
    ) -> EntitySaveAudit {
        const SAMPLE_LIMIT: usize = 8;
        let mut audit = EntitySaveAudit {
            held_parcels: self.regions.crossing.held_entities_in_dim(self.dim),
            waiting_parcels: self.regions.crossing.waiting_entities_in_dim(self.dim),
            ..EntitySaveAudit::default()
        };
        let mut push_sample = |label: &str, e: &SaveEntityEntry| {
            if audit.sample.len() < SAMPLE_LIMIT {
                audit.sample.push(format!(
                    "{label}:{} #{} at ({:.1},{:.1},{:.1}) chunk=({},{})",
                    e.kind, e.id, e.pos[0], e.pos[1], e.pos[2], e.chunk.0, e.chunk.1
                ));
            }
        };
        for e in inventory {
            if !e.saveable {
                audit.non_saveable += 1;
                continue;
            }
            if self.chunk_owned_by_other_region(e.chunk) {
                audit.lent_chunk += 1;
                continue;
            }
            let held = held_keys.contains(&e.chunk);
            if !held {
                audit.unheld_chunk += 1;
                if !terminal {
                    continue;
                }
            }
            audit.expected += 1;
            if written_ids.contains_key(&e.id) {
                audit.written += 1;
            } else {
                audit.missing += 1;
                let reason = if held {
                    "missing-from-held-chunk"
                } else {
                    "unheld-chunk"
                };
                push_sample(reason, e);
            }
        }
        if terminal && (audit.held_parcels > 0 || audit.waiting_parcels > 0) {
            self.regions
                .crossing
                .parcel_samples_in_dim(self.dim, &mut audit.sample, SAMPLE_LIMIT);
        }
        audit
    }

    /// Saves every entity of every kind that lies in `keys` into `out`, by chunk.
    pub(super) fn save_every_entity(
        &mut self,
        keys: &HashSet<ChunkKey>,
        out: &mut HashMap<ChunkKey, Vec<(u32, JoinSeq, Tag)>>,
    ) {
        save_entities_of_every_kind!(self, keys, out);
    }
}

//! The chunk-unload sweep of `entity_chunks` (`remove`): every family's
//! rows of the unloaded chunks leave — each was saved above — and their
//! ids are forgotten with them.
use super::*;

impl Game<'_> {
    /// Resolve riders before removing any vehicles. Between seat updates even an
    /// intermediate vehicle can be in a different chunk from the root that saves it.
    pub(super) fn unloading_riders(
        &self,
        keys: &HashSet<ChunkKey>,
        written_ids: &horizon_client::fast_hash::FxHashMap<u32, ChunkKey>,
    ) -> HashMap<u32, bool> {
        let position = |id| {
            if let Some(mob) = self.mob_object(id) {
                Some(mob.position)
            } else if let Some(boat) = self.boat_object(id) {
                Some(boat.position)
            } else if let Some(cart) = self.cart_object(id) {
                Some(cart.position)
            } else if id == u32::try_from(self.own_entity_id()).ok()? {
                self.player.as_ref().map(|player| player.position)
            } else {
                let [x, y, z] = self.target_position(self.level_entity(id as i32)?)?;
                Some(Vec3::new(x, y, z))
            }
        };
        let chunk = |position: Vec3| self.world.chunks.canonical(chunk_of(position));
        let mut decisions = HashMap::new();
        let mut by_root = HashMap::new();
        for id in self.rider_ids() {
            let root = self.save_root(id);
            if root == id {
                continue;
            }
            let unload = by_root.entry(root).or_insert_with(|| {
                if Some(root) == self.riding
                    && (self.boat_object(root).is_some() || self.cart_object(root).is_some())
                {
                    return false;
                }
                if let Some(key) = written_ids.get(&root) {
                    return keys.contains(key);
                }
                // Most unwritten roots still leave by position. Only these families
                // stay in the sweep regardless of their own chunk.
                let retained =
                    self.persist.off_level.get(&root).is_some_and(|object| {
                        object.as_boat().is_some() || object.as_cart().is_some()
                    }) || self
                        .breath_clouds
                        .iter()
                        .any(|c| c.id == root && c.potion.is_none())
                        || self.creatures.projectiles.iter().any(|p| {
                            p.id == root && !entity_nbt::saved_with_chunk(p) && p.arrow.is_none()
                        });
                if !retained {
                    return position(root).is_some_and(|at| keys.contains(&chunk(at)));
                }
                let mut touched = false;
                for member in self.passenger_tree(root) {
                    if self.save_root(member) != root {
                        continue;
                    }
                    let Some(key) = position(member).map(chunk) else {
                        return false;
                    };
                    if keys.contains(&key) {
                        touched = true;
                    } else if self.world.chunks.contains_key(&key) {
                        return false;
                    }
                }
                touched
            });
            decisions.insert(id, *unload);
        }
        decisions
    }

    /// Remove the entities of chunks that unloaded: their records were
    /// written into `out` above, so the rows themselves now go, and what
    /// each family keeps (a ridden boat, an unsaved projectile) stays.
    /// `keys` are the chunks leaving.
    pub(super) fn unload_removed_entities(
        &mut self,
        keys: &HashSet<ChunkKey>,
        riders: &HashMap<u32, bool>,
    ) {
        // An aliased level's entities are kept by their stored chunk, whichever alias they are in.
        let alias = self.world.chunks.alias().clone();
        let stored = move |(x, z): (i32, i32)| alias.chunk(x, z);
        let gone = |p: Vec3| keys.contains(&stored(chunk_of(p)));
        let mut removed: Vec<u32> = Vec::new();
        let riding = self.riding;
        let leaves = |id, position| riders.get(&id).copied().unwrap_or_else(|| gone(position));
        self.boats.retain(|b| {
            let keep = !leaves(b.id, b.position) || Some(b.id) == riding;
            if !keep {
                removed.push(b.id);
            }
            keep
        });
        self.crystals.retain(|c| {
            let keep = !leaves(c.id, c.position);
            if !keep {
                removed.push(c.id);
            }
            keep
        });
        self.ominous_spawners.retain(|s| {
            let keep = !leaves(s.id, Vec3::new(s.position[0], s.position[1], s.position[2]));
            if !keep {
                removed.push(s.id);
            }
            keep
        });
        let dragon_ids: Vec<_> = self
            .dragon
            .iter()
            .filter(|dragon| leaves(dragon.id, dragon.position))
            .map(|dragon| dragon.id)
            .collect();
        for id in dragon_ids {
            self.remove_resident_dragon(id);
            removed.push(id);
        }
        self.carts.retain(|c| {
            let keep = !leaves(c.id, c.position) || Some(c.id) == riding;
            if !keep {
                removed.push(c.id);
            }
            keep
        });
        self.fangs.list.retain(|f| {
            let keep = !leaves(f.id, Vec3::new(f.pos[0], f.pos[1], f.pos[2]));
            if !keep {
                removed.push(f.id);
            }
            keep
        });
        self.others.retain(|o| {
            let keep = !leaves(o.id, o.position);
            if !keep {
                removed.push(o.id);
            }
            keep
        });
        self.armor_stands.retain(|a| {
            let keep = !leaves(a.id, a.position);
            if !keep {
                removed.push(a.id);
            }
            keep
        });
        self.item_frames.retain(|f| {
            let (lo, hi) = f.bounds();
            let keep = !leaves(
                f.id,
                Vec3::new(
                    (lo[0] + hi[0]) / 2.0,
                    (lo[1] + hi[1]) / 2.0,
                    (lo[2] + hi[2]) / 2.0,
                ),
            );
            if !keep {
                removed.push(f.id);
            }
            keep
        });
        self.paintings.retain(|p| {
            let keep = !leaves(p.id, painting_center(p));
            if !keep {
                removed.push(p.id);
            }
            keep
        });
        self.cushions.retain(|c| {
            let keep = !leaves(c.id, c.position);
            if !keep {
                removed.push(c.id);
            }
            keep
        });
        // The potion clouds written above leave with their chunk; a
        // dragon's breath (no potion) was not written and stays.
        self.breath_clouds.retain(|c| {
            let keep = c.potion.is_none() || !leaves(c.id, Vec3::new(c.at[0], c.at[1], c.at[2]));
            if !keep {
                removed.push(c.id);
            }
            keep
        });
        self.mobs.retain(|m| {
            let keep = !leaves(m.id, m.position);
            if !keep {
                removed.push(m.id);
            }
            keep
        });
        self.replace_unloaded_knots(&removed);
        self.persist.off_level.retain(|id, object| {
            let keep = object.as_mob().is_none_or(|m| !leaves(*id, m.position));
            if !keep {
                removed.push(*id);
            }
            keep
        });
        if !self.persist.off_level.is_empty() {
            // A retained boat or cart root is in no section and never saved:
            // it lives only while a passenger or player still rides it.
            let ridden: HashSet<u32> = self
                .mob_objects()
                .filter_map(|m| m.extra.mount)
                .chain(
                    self.resident_entities
                        .general
                        .rows
                        .iter()
                        .filter_map(|row| row.mount),
                )
                .chain(
                    self.persist
                        .passenger_slots
                        .iter()
                        .filter_map(|(&vehicle, slots)| {
                            slots.iter().find_map(|slot| {
                                let PassengerSlot::Live(rider) = slot else {
                                    return None;
                                };
                                (self.passenger_object_vehicle(*rider) == Some(vehicle)
                                    && !riders.get(rider).copied().unwrap_or(true))
                                .then_some(vehicle)
                            })
                        }),
                )
                .chain(riding)
                .collect();
            self.persist.off_level.retain(|id, object| {
                let keep = object.as_mob().is_some() || ridden.contains(id);
                if !keep {
                    removed.push(*id);
                }
                keep
            });
        }
        let live = &self.persist.live;
        let leave_items = &mut self.persist.leave_items;
        self.dropped.retain(|e| {
            let keep = !leaves(e.id, e.position);
            if !keep {
                removed.push(e.id);
                if !e.stack.is_empty() && live.binary_search_by_key(&e.id, |l| l.0).is_ok() {
                    leave_items.insert(e.id, e.stack.clone());
                }
            }
            keep
        });
        self.orbs.retain(|o| {
            let keep = !leaves(o.id, o.position);
            if !keep {
                removed.push(o.id);
            }
            keep
        });
        // Unloaded with their chunk: PersistentEntitySectionManager.stopTracking,
        // with `RemovalReason.UNLOADED_TO_CHUNK` for every entity that leaves here.
        for id in &removed {
            self.note_leave(*id, mod_api::LeaveReason::UnloadedToChunk, None);
        }
        self.native_leaves_flush();
        // the ones saved with the chunk go with it (a trident too, unsaved).
        self.creatures.projectiles.retain(|p| {
            let keep = !riders.get(&p.id).copied().unwrap_or_else(|| {
                (entity_nbt::saved_with_chunk(p) || p.arrow.is_some()) && gone(p.position)
            });
            if !keep {
                removed.push(p.id);
            }
            keep
        });
        self.falling.retain(|f| {
            let keep = !leaves(f.id, f.position);
            if !keep {
                removed.push(f.id);
            }
            keep
        });
        self.rockets.retain(|r| {
            let keep = !leaves(r.id, r.position);
            if !keep {
                removed.push(r.id);
            }
            keep
        });
        self.tridents.retain(|t| {
            let keep = !leaves(t.id, t.position);
            if !keep {
                removed.push(t.id);
            }
            keep
        });
        self.tnts.retain(|t| {
            let keep = !leaves(t.id, t.position);
            if !keep {
                removed.push(t.id);
            }
            keep
        });
        // A general row leaves with its chunk, its riders with it: a rider's
        // record saved inside its root's, a rider goes when its root's chunk
        // goes and stays while the root stays, whatever its own position.
        self.resident_entities.general.rows.retain(|row| {
            let keep = !leaves(row.id, row.position);
            if !keep {
                removed.push(row.id);
            }
            keep
        });
        self.persist
            .anon
            .retain(|_, (at, _)| !keys.contains(&stored(chunk_of(*at))));
        // The kinds the flush above did not reach leave at the next sweep, also
        // through their chunk's unload.
        for id in &removed {
            self.note_leave(*id, mod_api::LeaveReason::UnloadedToChunk, None);
        }
        if !self.persist.passenger_slots.is_empty() {
            let removed_ids: HashSet<_> = removed.iter().copied().collect();
            self.persist.passenger_slots.retain(|vehicle, slots| {
                if removed_ids.contains(vehicle) {
                    return false;
                }
                slots.retain(|slot| {
                    !matches!(slot, PassengerSlot::Live(rider) if removed_ids.contains(rider))
                });
                !slots.is_empty()
            });
        }
        for id in removed {
            self.forget_entity(id);
        }
    }
}

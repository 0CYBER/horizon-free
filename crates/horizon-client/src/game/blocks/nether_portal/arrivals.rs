// Departure queueing, arrival resolution, spawning, persistence, and region arrival handoff.

impl Game<'_> {
    pub(super) fn send_through_portal(&mut self, id: u32, entry: BlockPos) {
        let arrivals = self.portals.arrivals.len();
        // The entities that leave with it, whose spectators follow them
        // (`Entity.teleportSpectators` for each passenger and the vehicle):
        // taken once the tree may travel, so a passenger a hook kept back stays
        // with its spectators.
        let mut travellers = Vec::new();
        // `Entity.handlePortal`: setPortalCooldown before the teleport, which
        // restoreFrom copies to the arriving entity.
        let cooldown = self.dimension_changing_delay(id);
        if let Some((at, width, height)) = self.lone_traveller_box(id) {
            let plan = if let Some((_, settled)) = self.portals.met.remove(&id) {
                settled
            } else {
                let living = self.armor_stands.iter().any(|stand| stand.id == id);
                let plan = self.entity_plan(entry, at, width, height, living);
                (self.pearl_may_leave_the_end(id, &plan) && self.may_travel_through(id, &plan))
                    .then_some(plan)
            };
            let Some(plan) = plan else {
                return;
            };
            travellers = self.portal_travellers(id);
            if !self.queue_lone_arrival(id, plan, cooldown) {
                return;
            }
        } else if let Some(i) = self.mobs.iter().position(|m| m.id == id) {
            let m = &self.mobs[i];
            let plan = self.entity_plan(entry, m.position, m.width(), m.height(), true);
            if !self.may_travel_through(id, &plan) {
                return;
            }
            travellers = self.portal_travellers(id);
            self.queue_vehicle_arrival(id, plan, cooldown);
        } else if let Some(i) = self.boats.iter().position(|b| b.id == id) {
            let b = &self.boats[i];
            let (width, height) = (super::boats::WIDTH as f32, super::boats::HEIGHT as f32);
            let plan = self.entity_plan(entry, b.position, width, height, true);
            if !self.may_travel_through(id, &plan) {
                return;
            }
            travellers = self.portal_travellers(id);
            self.queue_vehicle_arrival(id, plan, cooldown);
        } else if let Some(i) = self.carts.iter().position(|c| c.id == id) {
            let c = &self.carts[i];
            let (width, height) = (
                super::minecarts::WIDTH as f32,
                super::minecarts::HEIGHT as f32,
            );
            let plan = self.entity_plan(entry, c.position, width, height, true);
            if !self.may_travel_through(id, &plan) {
                return;
            }
            travellers = self.portal_travellers(id);
            self.queue_vehicle_arrival(id, plan, cooldown);
        }
        self.finish_portal_departure(arrivals, id, entry, &travellers);
    }

    /// The same for an entity that [`Self::take_lone_traveller`] takes, or its whole tree when it carries
    /// something other than players.
    fn queue_lone_arrival(&mut self, id: u32, plan: Plan, cooldown: i32) -> bool {
        if !self.ordered_passenger_slots(id).is_empty() {
            return self.queue_vehicle_arrival(id, plan, cooldown);
        }
        let tnt_used_portal = self.tnts.iter().any(|t| t.id == id);
        let Some((tag, state)) = self.take_lone_traveller(id) else {
            return false;
        };
        let state = TransferredArrivalState::Entity(state);
        self.queue_arrival(plan, tag, Some(state), Some(cooldown), tnt_used_portal);
        true
    }

    /// A vehicle with its passengers, taken out of the level as one more waiting
    /// arrival that lands through `plan`'s portal, with the portal cooldown `cooldown`. False when it could not be
    /// taken.
    fn queue_vehicle_arrival(&mut self, id: u32, plan: Plan, cooldown: i32) -> bool {
        let is_mob = self.mobs.iter().any(|m| m.id == id);
        let is_cart = self.carts.iter().any(|c| c.id == id);
        if !is_mob {
            self.release_vehicle_container(id);
        }
        let Some((mut tag, state)) = self.take_vehicle_tree_transfer(id) else {
            return false;
        };
        if is_mob {
            // Entity.removeAfterChangingDimensions drops the leash.
            if let Tag::Compound(c) = &mut tag {
                horizon_client::mobs::leash::remove_saved(c);
            }
        } else if is_cart {
            // `PositionMoveRotation.of(this)` takes the cart's `getKnownMovement`.
            let m = super::vehicle_teleport::cart_known_movement(
                horizon_client::entity_nbt::motion(&tag),
            );
            if let Tag::Compound(c) = &mut tag {
                c.insert("Motion".into(), doubles([m.x, m.y, m.z]));
            }
        }
        self.remove_portal_vehicle_tree(id);
        let state = TransferredArrivalState::VehicleTree(state);
        self.queue_arrival(plan, tag, Some(state), Some(cooldown), false);
        true
    }

    /// The entity `tag`, taken out of the level in place, waits to land through `plan`'s portal. It is in the
    /// server's list of arrivals from here on, as the file keeps it, so its `tag` is complete: `cooldown` is the
    /// portal cooldown the arriving entity restores, where `tag` does not have it.
    fn queue_arrival(
        &mut self,
        plan: Plan,
        mut tag: Tag,
        transferred: Option<TransferredArrivalState>,
        cooldown: Option<i32>,
        tnt_used_portal: bool,
    ) {
        if let (Some(cooldown), Tag::Compound(c)) = (cooldown, &mut tag) {
            c.insert("PortalCooldown".into(), Tag::Int(cooldown));
        }
        let mut arrival = Arrival {
            tnt_used_portal,
            retry_ticks: 0,
            plan,
            tag,
            transferred,
            ticket: Default::default(),
        };
        let saved = (!arrival_unsaved(&arrival)).then(|| departure_tag(&arrival, self.dim));
        arrival.ticket = self.regions.tasks.arrivals.leave(
            self.queue_id(),
            saved,
            self.regions.abandoned.as_deref(),
        );
        self.portals.arrivals.push(arrival);
    }

    /// Claims the arrival with this ticket, to land it here. False when another game has it now.
    fn claim_arrival(&self, ticket: super::region_arrivals::Ticket) -> bool {
        let abandoned = self.regions.abandoned.as_deref();
        self.regions.tasks.arrivals.claim(ticket, abandoned)
    }

    /// The claimed arrival with this ticket is in the level.
    pub(super) fn arrival_landed(&self, ticket: super::region_arrivals::Ticket) {
        let abandoned = self.regions.abandoned.as_deref();
        self.regions.tasks.arrivals.landed(ticket, abandoned);
    }

    fn discard_arrival(&self, ticket: super::region_arrivals::Ticket) {
        let abandoned = self.regions.abandoned.as_deref();
        self.regions.tasks.arrivals.discard(ticket, abandoned);
    }

    /// The arrivals among the loaded entities, taken with them: they have landed once those are in the level.
    pub(super) fn take_joining_arrivals(&mut self) -> Vec<super::region_arrivals::Ticket> {
        std::mem::take(&mut self.portals.joining)
    }

    /// The end of `Entity.handlePortal`'s teleport for an entity that left as an arrival (`arrivals` is how many
    /// waited before): its spectators follow it, and the mods' portal event.
    fn finish_portal_departure(
        &mut self,
        arrivals: usize,
        id: u32,
        entry: BlockPos,
        travellers: &[u32],
    ) {
        if self.portals.arrivals.len() > arrivals {
            if let Some(a) = self.portals.arrivals.last() {
                let (plan, uuid) = (a.plan, horizon_client::entity_nbt::uuid(&a.tag));
                self.queue_portal_spectators(travellers, plan, uuid);
            }
            self.native_entity_portal(self.dim.id(), id, [entry.x, entry.y, entry.z]);
        }
    }

    /// A vehicle server players ride, in a region's game, going through the portal at `entry` along `plan`: the
    /// vehicle with its passengers leaves as an arrival for the game that owns its exit (`route_portal_arrivals`),
    /// and the players are handed off by their own trips ([`Game::carry_riders_through_portals`]), which ride it
    /// again once both are there. False when the vehicle could not be taken.
    pub(super) fn send_ridden_vehicle_through_portal(
        &mut self,
        id: u32,
        entry: BlockPos,
        plan: Plan,
    ) -> bool {
        let arrivals = self.portals.arrivals.len();
        let cooldown = self.dimension_changing_delay(id);
        if self.lone_traveller_box(id).is_some() {
            self.queue_lone_arrival(id, plan, cooldown);
        } else {
            self.queue_vehicle_arrival(id, plan, cooldown);
        }
        self.finish_portal_departure(arrivals, id, entry, &[]);
        self.portals.carried_cooldown.remove(&id);
        self.portals.carried_motion.remove(&id);
        self.portals.carried_at.remove(&id);
        self.portals.arrivals.len() > arrivals
    }

    /// The network ids of the tree `id` heads, when a guest watches through
    /// one of them (`Entity.teleportSpectators` runs for each).
    fn portal_travellers(&self, id: u32) -> Vec<u32> {
        if self.cmds.guest_cameras.is_empty() {
            Vec::new()
        } else {
            self.passenger_tree(id)
        }
    }
    /// Whether the entity with this UUID still waits in `portals.arrivals`
    /// for its exit.
    pub(super) fn arrival_pending(&self, uuid: [i32; 4]) -> bool {
        self.portals
            .arrivals
            .iter()
            .any(|a| horizon_client::entity_nbt::uuid(&a.tag) == Some(uuid))
    }
    /// Whether such an entity is still to land in the level in place, and its chunk didn't fail.
    pub(super) fn arrival_can_land(&self, uuid: [i32; 4]) -> bool {
        let failed = |a: &Arrival| {
            let (x, z) = (a.plan.approximate.x >> 4, a.plan.approximate.z >> 4);
            horizon_client::entity_nbt::uuid(&a.tag) == Some(uuid)
                && self.streaming.never_ready(&self.world, x, z)
        };
        self.arrival_pending(uuid) && !self.portals.arrivals.iter().any(failed)
    }
    /// The chunks of the arrivals still waiting to land in `dim`, for the
    /// streaming `extra` areas that light them: vanilla's portal ticket
    /// (`Entity.teleport` adds `TicketType.PORTAL` at the destination) keeps
    /// the area loaded without a player.
    pub(super) fn arrival_chunks(&self, dim: Dim) -> Vec<(i32, i32)> {
        self.portals
            .arrivals
            .iter()
            .filter(|a| a.plan.dim == dim)
            .map(|a| (a.plan.approximate.x >> 4, a.plan.approximate.z >> 4))
            .collect()
    }
    /// Advance the retry wait only at the start of the active level/region's
    /// arrival pass, never on a late arrival pass or a direct resolve.
    pub(super) fn tick_portal_arrivals(&mut self) {
        if self.remote.is_some() {
            return;
        }
        for arrival in &mut self.portals.arrivals {
            if arrival.plan.dim == self.dim {
                arrival.retry_ticks = arrival.retry_ticks.saturating_sub(1);
            }
        }
        self.land_portal_arrivals();
    }

    /// `ServerLevel.addDuringTeleport`: the entities that arrive in the level in
    /// place join it now, before its entities tick, so a vehicle that crossed
    /// from an earlier level this server tick moves in its new level the same
    /// tick, and one that crossed from a later level stands there until the
    /// next. Only the portal arrivals join; the chunks' entities wait.
    pub(super) fn land_portal_arrivals(&mut self) {
        if self.remote.is_some() || self.portals.arrivals.is_empty() {
            return;
        }
        let _save_lease = horizon_client::join_seq::visibility::PassLease::enter();
        let waiting = std::mem::take(&mut self.world.loaded_entities);
        horizon_client::spans::time("resolve_arrivals", || self.resolve_arrivals());
        horizon_client::spans::time("spawn_arrivals", || self.spawn_loaded_entities());
        self.world.loaded_entities.extend(waiting);
    }
    /// Entities waiting for the loaded dimension whose exit area is loaded:
    /// their exit portal (found or built) or End destination, position,
    /// turned yaw and motion, and portal cooldown; they join the world with the chunk entities.
    pub(super) fn resolve_arrivals(&mut self) {
        if self.remote.is_some() {
            return;
        }
        let mut i = 0;
        while i < self.portals.arrivals.len() {
            if self.portals.arrivals[i].retry_ticks != 0 {
                i += 1;
                continue;
            }
            let plan = self.portals.arrivals[i].plan;
            let (cx, cz) = (plan.approximate.x >> 4, plan.approximate.z >> 4);
            // A region's game lands what arrives in its own ground: a chunk of the 3x3 another region holds
            // is lit there, not here.
            let ready = plan.dim == self.dim
                && (-1..=1).all(|dz| {
                    (-1..=1).all(|dx| {
                        self.streaming.is_lit(cx + dx, cz + dz)
                            || (dx, dz) != (0, 0)
                                && (self.region_lacks_chunk((cx + dx, cz + dz))
                                    || (self.streaming).never_ready(&self.world, cx + dx, cz + dz))
                    })
                });
            if !ready {
                i += 1;
                continue;
            }
            let Arrival {
                plan,
                mut tag,
                transferred,
                tnt_used_portal,
                retry_ticks,
                ticket,
            } = self.portals.arrivals.remove(i);
            let motion = horizon_client::entity_nbt::motion(&tag);
            let [yaw, pitch] = horizon_client::entity_nbt::rotation(&tag);
            let was_yaw = yaw;
            // A golem can shoot indefinitely from a ticking chunk. Snowballs
            // normally break on impact, but a frozen exit would bank every shot.
            let snowball = self.exploits.disable_vanilla_chunk_loaders
                && horizon_client::entity_nbt::kind(&tag).as_deref() == Some("minecraft:snowball");
            let (at, motion, [yaw, pitch], pitch_turn) = if plan.end {
                // The End exit column is known before rebuilding the platform.
                if snowball && !self.tickets.levels().entity_ticking(cx, cz) {
                    self.discard_arrival(ticket);
                    continue;
                }
                // Relative.DELTA: the motion is kept.
                let at = self.end_portal_exit(&plan);
                // EndPortalBlock.getPortalDestination: PLACE_PORTAL_TICKET.
                self.place_portal_ticket(Self::chunk_of(at));
                let turn =
                    end_portal_rotation(plan.end_entry, [yaw, pitch], self.level.world_spawn_angle);
                // The riders turn by the spawn's pitch itself (`ROTATION`
                // relatives), each clamped on its own result, not by what
                // the vehicle's clamped pitch change was.
                let pitch_turn = if plan.end_entry {
                    0.0
                } else {
                    self.level.world_spawn_angle[1]
                };
                (at, motion, turn, pitch_turn)
            } else {
                let exit =
                    horizon_client::spans::time("exit_portal", || self.resolve_exit_portal(&plan));
                match exit {
                    Exit::Found(exit) => {
                        let (at, rotation) = self.arrival(&plan, exit);
                        (
                            at,
                            rotate_y(motion, -rotation),
                            [yaw + rotation, pitch],
                            0.0,
                        )
                    }
                    // A region's arrival whose exit has waited past `ARRIVAL_STUCK_TICKS` for ground the region
                    // does not hold lands at the portal closest to its approximate exit (or there) in the region's
                    // own ground, with its motion and rotation as they were: the region does not come home for it,
                    // as it once did to let the server's game search the whole level.
                    Exit::Waiting if self.region_arrivals_stuck() => {
                        (self.arrival_centre(&plan), motion, [yaw, pitch], 0.0)
                    }
                    Exit::Waiting => {
                        // The exit's rectangle reaches a chunk that is not
                        // loaded or lit: its tickets are placed; land once
                        // they are ready.
                        self.portals.arrivals.insert(
                            i,
                            Arrival {
                                tnt_used_portal,
                                retry_ticks,
                                plan,
                                tag,
                                transferred,
                                ticket,
                            },
                        );
                        i += 1;
                        continue;
                    }
                    Exit::Missing => {
                        log::error!("Unable to create a portal, likely target out of worldborder");
                        let retry_ticks = match tag.get("PortalCooldown") {
                            Some(Tag::Int(delay)) if *delay > 0 => *delay,
                            _ => ENTITY_DELAY,
                        } as u32;
                        // No exit can be built now (e.g. the destination's
                        // logical height leaves no placeable height, or the
                        // target is outside the world border): the traveller
                        // has already left its source level, so keep its
                        // arrival queued for a later attempt instead of
                        // discarding it.
                        self.portals.arrivals.insert(
                            i,
                            Arrival {
                                tnt_used_portal,
                                retry_ticks,
                                plan,
                                tag,
                                transferred,
                                ticket,
                            },
                        );
                        i += 1;
                        continue;
                    }
                }
            };
            if !self.claim_arrival(ticket) {
                continue;
            }
            if snowball && !plan.end {
                // Portal search may have chosen a different chunk from the estimate.
                let (x, z) = Self::chunk_of(at);
                if !self.tickets.levels().entity_ticking(x, z) {
                    self.discard_arrival(ticket);
                    continue;
                }
            }
            set_arrival_pose(
                &mut tag,
                at,
                motion,
                [yaw, pitch],
                [yaw - was_yaw, pitch_turn],
            );
            preserve_arrival_cooldown(&mut tag);
            if let Some(uuid) = horizon_client::entity_nbt::uuid(&tag) {
                self.spectators_landed(uuid, at, yaw);
            }
            // `ThrownEnderpearl.teleport`: placePortalTicket where it came out.
            if horizon_client::entity_nbt::kind(&tag).as_deref() == Some("minecraft:ender_pearl") {
                self.place_portal_ticket(Self::chunk_of(at));
            }
            // ServerLevel.addDuringTeleport: a fresh add, not loaded from disk.
            if let Some(TransferredArrivalState::VehicleTree(state)) = transferred {
                let key = Self::chunk_of(at);
                if self.restore_vehicle_tree_state(tag, state).is_some() {
                    self.native_joins_flush(false, 0);
                    self.native_entities_load(self.dim.id(), [key.0, key.1], 1);
                }
                self.arrival_landed(ticket);
                continue;
            }
            super::persist::mark_fresh(&mut tag);
            let immediate = matches!(
                horizon_client::entity_nbt::kind(&tag).as_deref(),
                Some("minecraft:item" | "minecraft:tnt")
            );
            let tag = if tnt_used_portal {
                PendingEntity::after_tnt_portal(tag)
            } else {
                tag.into()
            };
            let key = ((at.x.floor() as i32) >> 4, (at.z.floor() as i32) >> 4);
            if let Some(TransferredArrivalState::Entity(state)) = transferred {
                self.spawn_teleported_entity(key, tag, Some(state));
                self.native_entities_load(self.dim.id(), [key.0, key.1], 1);
                self.arrival_landed(ticket);
                continue;
            }
            if immediate {
                self.spawn_teleported_entity(key, tag, None);
                self.native_entities_load(self.dim.id(), [key.0, key.1], 1);
                self.arrival_landed(ticket);
                continue;
            }
            self.portals.joining.push(ticket);
            match self
                .world
                .loaded_entities
                .iter_mut()
                .find(|(k, _)| *k == key)
            {
                Some((_, tags)) => tags.push(tag),
                None => self.world.loaded_entities.push((key, vec![tag])),
            }
        }
    }

    /// `ItemEntity.teleport` / `PrimedTnt.teleport`: after the recreated server
    /// entity joins, merge its stack now or select the portal-safe blast calculator.
    pub(super) fn spawn_teleported_entity(
        &mut self,
        key: (i32, i32),
        pending: PendingEntity,
        transferred: Option<super::entity_initialization::TransferredEntityState>,
    ) {
        // The portal's runtime reason must reach admission before join callbacks;
        // saved NBT alone cannot request TNT's transient blast immunity.
        let (tag, reason) = pending.into_parts();
        let uuid = horizon_client::entity_nbt::uuid(&tag);
        let is_item = matches!(tag.get("id"), Some(Tag::String(kind))
            if kind.0.iter().copied().eq("minecraft:item".encode_utf16()));
        let is_tnt = matches!(tag.get("id"), Some(Tag::String(kind))
            if kind.0.iter().copied().eq("minecraft:tnt".encode_utf16()));
        self.spawn_loaded_entity_reason(key, tag, transferred, reason);
        if !is_item && !is_tnt {
            return;
        }
        // Construction and join callbacks can insert, cancel, or remove rows.
        // Resolve the surviving arrival by the resident UUID index after them.
        let Some(entity) = uuid.and_then(|uuid| {
            self.entity_by_uuid(mod_api::EntityUuid(
                horizon_client::lan::playerdata::ints_uuid(uuid),
            ))
        }) else {
            return;
        };
        let id = entity.id();
        if is_tnt {
            let location = self
                .resident_entities
                .table
                .borrow_mut()
                .server_admitted_identity(id, |at| self.locate_resident_owner(at))
                .map(|(at, _, _)| at);
            if let Some(i) = location.and_then(|at| self.tnts.locate(at.join)) {
                self.tnts[i].used_portal = true;
            }
        } else {
            self.merge_teleported_item(id);
        }
    }

    /// `ItemEntity.teleport`: the item `id`, made again in another level, merges with its neighbours at once.
    pub(in crate::game) fn merge_teleported_item(&mut self, id: u32) {
        let mut items = self.dropped.lift();
        let mut arrival = None;
        let mut removed: Vec<_> = items
            .iter()
            .enumerate()
            .map(|(i, item)| {
                if item.id == id {
                    arrival = Some(i);
                }
                self.persist
                    .removals
                    .contains(&super::commands::Target::Item(item.id))
            })
            .collect();
        if let Some(item) = arrival {
            let mut cells = horizon_client::entities::ItemCells::new(&items);
            self.merge_dropped(&mut items, &mut removed, &mut cells, item, false);
        }
        let mut removed = removed.into_iter();
        // A logically removed row belongs to the native removal sweep, not
        // this merge's structural retirement.
        items.retain(|item| {
            !removed.next().unwrap()
                || self
                    .persist
                    .removals
                    .contains(&super::commands::Target::Item(item.id))
        });
        self.put_back_dropped(items);
    }

    /// `FallingBlockEntity.tick`: block effects mark its portal, then
    /// `Entity.handlePortal` transfers it before the landing branch runs.
    pub(in crate::game) fn falling_through_portal(
        &mut self,
        f: &mut super::FallingBlock,
    ) -> Option<Dim> {
        if self.remote.is_some() {
            return None;
        }
        let mut sections = std::mem::take(&mut self.portals.level.sections);
        let half = f64::from(0.98_f32) / 2.0;
        let bounds = Aabb::new(
            Vec3::new(f.position.x - half, f.position.y, f.position.z - half),
            Vec3::new(
                f.position.x + half,
                f.position.y + f64::from(0.98_f32),
                f.position.z + half,
            ),
        );
        let entry = self.swept_portal_box(f.previous, f.position, bounds, &mut sections);
        self.portals.level.sections = sections;
        let delay = self.dimension_changing_delay(f.id);
        if let Some(entry) = entry {
            f.portal.set_inside(entry, delay);
        }
        let entry = f.portal.handle(true, 0, delay)?;
        let plan = self.entity_plan(entry, f.position, 0.98, 0.98, false);
        // An untracked block (id 0) has no handle to ask about.
        let allowed = if f.id == 0 {
            self.may_enter(plan.dim)
        } else {
            self.with_entity_held_out(f.id, |game| game.may_travel_through(f.id, &plan))
        };
        if !allowed {
            return None;
        }
        let uuid = f.saved.as_ref().map_or_else(
            || {
                if f.id == 0 {
                    horizon_client::save::random_uuid()
                } else {
                    self.uuid_for(f.id)
                }
            },
            |saved| saved.0,
        );
        let modelled = horizon_client::entity_nbt::falling_block_to_nbt(
            self.state_to_nbt(f.state),
            f.position,
            f.velocity,
            f.age,
            f.drop_item,
            f.damage,
            f.fall_distance,
            f.on_ground,
            f.rotation,
            uuid,
        );
        let mut tag = super::persist::with_raw(modelled, f.saved.as_ref().map(|s| &s.1));
        if let Tag::Compound(fields) = &mut tag {
            fields.insert("PortalCooldown".into(), Tag::Int(f.portal.cooldown));
            if f.no_gravity {
                fields.insert("NoGravity".into(), Tag::Byte(1));
            } else {
                fields.remove(&"NoGravity".into());
            }
        }
        let transferred = if f.id != 0 {
            super::persist::write_attachments(&mut tag, f.id, &self.entity_attachments);
            let state = self.take_transferred_entity_state(f.id);
            self.forget_entity(f.id);
            Some(TransferredArrivalState::Entity(state))
        } else {
            None
        };
        self.queue_arrival(plan, tag, transferred, None, false);
        // Entity.teleportSpectators: the guests watching the block go with it.
        if f.id != 0 {
            self.queue_portal_spectators(&[f.id], plan, Some(uuid));
        }
        Some(plan.dim)
    }

    // ---- persistence ----

    fn arrivals_path(&self) -> std::path::PathBuf {
        self.world_root
            .join("data")
            .join("horizon_portal_arrivals.dat")
    }
    /// The waiting entities of the open world (read once).
    pub(super) fn load_portal_arrivals(&mut self) {
        // A region's game: the server's game holds the saved ones.
        if self.portals.loaded || self.remote.is_some() || self.regions.link.is_some() {
            return;
        }
        self.portals.loaded = true;
        let path = self.arrivals_path();
        let list = match horizon_client::save::try_read_dat(&path) {
            Ok(root) => match root.get("arrivals") {
                Some(Tag::List(list)) => list.clone(),
                _ => return self.keep_unreadable_arrivals("it has no list of arrivals".into()),
            },
            Err(horizon_client::save::DatIssue::Missing) => return,
            Err(horizon_client::save::DatIssue::Unreadable(why)) => {
                return self.keep_unreadable_arrivals(why);
            }
        };
        let unknown = self.place_saved_arrivals(list);
        if unknown > 0 {
            log::warn!(
                "{}: {unknown} entities on their way through a portal did not read, or their level is not there; they \
                 stay in the file",
                path.display()
            );
        }
    }

    /// Puts the saved arrivals of `list` on the server's list, and here to land. How many this world cannot place:
    /// those only stay on the list.
    fn place_saved_arrivals(&mut self, list: Vec<Tag>) -> usize {
        let (mut known, mut arrivals, mut unknown) = (Vec::new(), Vec::new(), Vec::new());
        for mut saved in list {
            if let Some(tag) = saved.get_mut("entity") {
                super::persist::repair_legacy_villager_pickup(tag);
            }
            match arrival_from_tag(&saved) {
                Some(arrival) => {
                    known.push(saved);
                    arrivals.push(arrival);
                }
                None => unknown.push(saved),
            }
        }
        let left = unknown.len();
        let tickets = (self.regions.tasks.arrivals).load(self.queue_id(), known, unknown);
        for (arrival, ticket) in arrivals.iter_mut().zip(tickets) {
            arrival.ticket = ticket;
        }
        self.portals.arrivals.extend(arrivals);
        left
    }

    /// A mod opened a level in the running world: the saved arrivals that waited for it can land.
    pub(super) fn place_arrivals_of_new_level(&mut self) {
        let unknown = self.regions.tasks.arrivals.take_unknown();
        if !unknown.is_empty() {
            self.place_saved_arrivals(unknown);
        }
    }
    /// The world starts over in place: nobody is on their way any more, and the file's entities belonged to the old
    /// one.
    pub(super) fn forget_portal_trips(&mut self) {
        self.load_portal_arrivals();
        self.regions.tasks.arrivals.clear();
        self.portals = Portals {
            // The active level is the mod's own: its entities' portal processes and cooldowns stay.
            level: LevelPortals {
                entities: std::mem::take(&mut self.portals.level.entities),
                ..Default::default()
            },
            loaded: true,
            unreadable: self.portals.unreadable.take(),
            ..Default::default()
        };
    }
    fn keep_unreadable_arrivals(&mut self, why: String) {
        log::error!(
            "{}: {why}; the entities in it that were on their way through a portal are missing. The file is kept",
            self.arrivals_path().display()
        );
        self.portals.unreadable = Some(why);
    }
    /// Write the entities on their way through a portal, whichever game or queue has them, when they changed. The
    /// metadata writer syncs the file and puts it in place; `wait` waits for that. Whether it worked is
    /// [`Self::check_portal_arrivals_saved`]'s to say.
    ///
    /// The file and the chunks are not written at one moment (#25473): an entity that left or landed around a save can
    /// be in both.
    pub(super) fn save_portal_arrivals(&mut self, wait: bool) {
        // The server's game writes the file for all of them.
        if self.remote.is_some() || self.regions.link.is_some() {
            return;
        }
        // Never written before it was read.
        self.load_portal_arrivals();
        let shared = &self.regions.tasks.arrivals;
        let Some(list) = shared.to_save() else {
            return;
        };
        let (path, failed) = (self.arrivals_path(), shared.failed());
        if let Some(why) = &self.portals.unreadable {
            if let Err(e) = horizon_client::save::set_aside_unreadable(&path, why) {
                log::error!("the entities on their way through a portal are not saved: {e}");
                failed.store(true, std::sync::atomic::Ordering::Release);
                return;
            }
            self.portals.unreadable = None;
        }
        let root = Tag::compound([("arrivals", Tag::List(list))]);
        let dat = horizon_client::save::LevelDat::durable(path, root).set_on_failure(failed);
        let mut saved = self.world_writes.write(dat);
        if wait && saved.is_ok() {
            saved = self.world_writes.flush();
        }
        if let Err(e) = saved {
            log::error!("the entities on their way through a portal may not be saved: {e}");
        }
    }

    /// A failed quarantine never reached the metadata writer. It too makes the save incomplete.
    pub(super) fn check_portal_arrivals_saved(&self) -> horizon_client::Result<()> {
        if self.regions.tasks.arrivals.write_failed() {
            let path = self.arrivals_path();
            return Err(format!("{} was not written", path.display()).into());
        }
        Ok(())
    }

    /// The server's game has written the entities of all its levels for the save `save`
    /// ([`ArrivalList::begin_save`](super::region_arrivals::ArrivalList::begin_save)), and asked the regions for
    /// theirs with `round`.
    pub(super) fn arrivals_saved_here(&mut self, save: u64, round: u64) {
        self.portals.saving = Some((save, round));
        self.finish_arrivals_save();
    }

    /// A region that wrote its part of the save rounds up to `saved` comes home. When the open save still waits for
    /// it, that save is never complete: what landed waits for the next one.
    pub(super) fn arrivals_region_home(&mut self, saved: u64) {
        if (self.portals.saving).is_some_and(|(_, round)| saved < round) {
            self.portals.saving = None;
            self.pending_autosave_notification = false;
        }
    }

    /// The region round may still queue a replacement of the arrivals file.
    pub(super) fn portal_arrivals_save_pending(&self) -> bool {
        self.portals.saving.is_some()
    }

    /// Takes what a save has in its new level off the list, once every region has written its part and the writers
    /// have it all on the disk. Whether that was now: the file is to be written again then.
    pub(super) fn finish_arrivals_save(&mut self) -> bool {
        let Some((save, round)) = self.portals.saving else {
            return false;
        };
        if !self.regions_have_saved(round) || !self.level_saves().all(|save| save.settled()) {
            return false;
        }
        self.portals.saving = None;
        self.regions.tasks.arrivals.saved(save);
        true
    }
}

/// Portal arrivals on their way from one game of a server to another (a region's, the server thread's).
pub(super) struct ArrivalParcel(Vec<Arrival>);

impl ArrivalParcel {
    pub(super) fn len(&self) -> usize {
        self.0.len()
    }

    /// An arrival with this ticket.
    #[cfg(test)]
    pub(super) fn of(ticket: super::region_arrivals::Ticket) -> Self {
        Self(vec![Arrival {
            tnt_used_portal: false,
            retry_ticks: 0,
            plan: Plan::end_portal(Dim::End, Dim::Overworld, BlockPos::new(0, 64, 0), 0.9, 1.4),
            tag: Tag::Int(0),
            transferred: None,
            ticket,
        }])
    }

    /// Only the arrivals whose ticket `keep` says yes to.
    pub(super) fn retain(&mut self, mut keep: impl FnMut(super::region_arrivals::Ticket) -> bool) {
        self.0.retain(|a| keep(a.ticket));
    }
}

impl Game<'_> {
    /// The arrivals `route` sends elsewhere (by their level and approximate chunk), taken out, one parcel for
    /// each place in the order first met; the others stay.
    pub(super) fn take_arrivals_by<K: PartialEq + Copy>(
        &mut self,
        route: impl Fn(Dim, (i32, i32)) -> Option<K>,
    ) -> Vec<(K, ArrivalParcel)> {
        let mut out: Vec<(K, ArrivalParcel)> = Vec::new();
        if self.portals.arrivals.is_empty() {
            return out;
        }
        let mut kept = Vec::new();
        for a in std::mem::take(&mut self.portals.arrivals) {
            let chunk = (a.plan.approximate.x >> 4, a.plan.approximate.z >> 4);
            match route(a.plan.dim, chunk) {
                None => kept.push(a),
                Some(k) => match out.iter_mut().find(|(o, _)| *o == k) {
                    Some((_, p)) => p.0.push(a),
                    None => out.push((k, ArrivalParcel(vec![a]))),
                },
            }
        }
        self.portals.arrivals = kept;
        out
    }

    /// Arrivals another game handed to this one, with both at rest: they land here once their exit is ready. A
    /// region's game has its link by then, which says whose they are.
    pub(super) fn give_arrivals(&mut self, mut parcel: ArrivalParcel) {
        let shared = &self.regions.tasks.arrivals;
        shared.hold(self.queue_id(), &mut parcel);
        self.add_arrivals(parcel);
    }

    /// Arrivals that are this game's on the server's list already.
    pub(super) fn add_arrivals(&mut self, parcel: ArrivalParcel) {
        self.portals.arrivals.extend(parcel.0);
    }

    /// The arrivals the region `gone` still held when the watchdog let it go, for this game: made again from the
    /// server's list, as after a restart. Its own copies, if it ever wakes, land nowhere.
    pub(super) fn take_over_arrivals(&mut self, gone: super::region_map::RegionId) {
        let shared = &self.regions.tasks.arrivals;
        for (ticket, saved) in shared.take_over(gone, self.queue_id()) {
            if let Some(arrival) = arrival_from_tag(&saved) {
                self.portals.arrivals.push(Arrival { ticket, ..arrival });
            }
        }
    }

    /// Whether any entity portal arrivals are still waiting to land in this game.
    pub(super) fn has_portal_arrivals(&self) -> bool {
        !self.portals.arrivals.is_empty()
    }

    /// How many arrivals wait for the level in place.
    pub(super) fn arrivals_waiting_here(&self) -> usize {
        self.portals
            .arrivals
            .iter()
            .filter(|a| a.plan.dim == self.dim)
            .count()
    }

    /// Whether this is a region's game whose arrivals have waited for their exit longer than
    /// `ARRIVAL_STUCK_TICKS`.
    fn region_arrivals_stuck(&self) -> bool {
        self.regions.link.is_some()
            && self.regions.crossing.arrivals_stuck > super::region_entities::ARRIVAL_STUCK_TICKS
    }

    /// Whether chunk `chunk` belongs to another game of this level (not this region's ground, or
    /// owned by a resident region when this is the server's game): this game's streamer will never
    /// load or light it.
    pub(super) fn region_lacks_chunk(&self, chunk: (i32, i32)) -> bool {
        if let Some(l) = self.regions.link.as_ref() {
            return l
                .shared
                .map
                .owner_of_chunk(chunk)
                .is_none_or(|o| o.id != l.id);
        }
        self.regions
            .resident
            .get(&self.dim)
            .is_some_and(|set| !set.shared.server_owns(chunk))
    }

    /// Mob `id` on its way through a Nether portal into the level in place, its exit near `approximate`
    /// (`send_through_portal`, without the portal it went through).
    #[cfg(test)]
    pub(super) fn send_mob_to_exit(&mut self, id: u32, approximate: BlockPos) {
        let m = self.mobs.iter().find(|m| m.id == id).expect("the mob");
        let plan = Plan {
            dim: self.dim,
            approximate,
            entry_x_axis: true,
            offset: Vec3::new(0.5, 0.0, 0.5),
            width: m.width(),
            height: m.height(),
            end: false,
            end_entry: false,
        };
        let (tag, state) = self.take_vehicle_tree_transfer(id).expect("its tree");
        self.remove_portal_vehicle_tree(id);
        let state = TransferredArrivalState::VehicleTree(state);
        self.queue_arrival(plan, tag, Some(state), None, false);
    }
}

fn arrival_unsaved(a: &Arrival) -> bool {
    matches!(&a.transferred, Some(TransferredArrivalState::Entity(s)) if s.is_unsaved())
        || matches!(&a.transferred, Some(TransferredArrivalState::VehicleTree(t)) if t.state.is_unsaved())
}

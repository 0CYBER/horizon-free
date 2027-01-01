// Entity/vehicle portal handling, cooldowns, portal spawning, contact detection, and lone travellers.

impl Game<'_> {
    // ---- other entities ----

    /// Positions before the entities move this tick, and `Entity.handlePortal`
    /// at the start of their tick: a mob that stayed in a portal
    /// goes through (transition time 0) and waits for its dimension.
    pub(super) fn handle_entity_portals(&mut self) {
        self.handle_portals(PortalPass::BeforeMove);
    }
    /// `Entity.handlePortal` of the boats, minecarts and ordered entities
    /// that can move before the mobs: it runs before all of them, from
    /// the position they ended the last tick at, as the start of their own
    /// tick does.
    pub(super) fn handle_vehicle_portals(&mut self) {
        self.handle_portals(PortalPass::Opening);
    }
    fn handle_portals(&mut self, pass: PortalPass) {
        let opening = pass == PortalPass::Opening;
        if self.remote.is_some() {
            return;
        }
        self.load_portal_arrivals();
        // Idle fast path (#14221): with no entity carrying portal state and
        // no nether/End portal or End gateway state in any loaded chunk's
        // palette, the walk below can neither tick a cooldown/process
        // down nor leave, `find_portals` already answers "no portal" from
        // the same palette cache, and no start-of-tick snapshot (`before`)
        // is owed to anyone. Gateways count here: `find_end_gateway_portals`
        // traces items, mobs and vehicles from `before`, so a gateway
        // loaded with no nether/End portal (an outer End island) must
        // still snapshot or a fast entity tunnels through in one tick.
        // A tracked entity (inside a portal, or cooling down from one)
        // keeps the full pass; a portal or gateway placed or loaded later
        // changes a chunk, the palette answer flips on the very next
        // call, and entities standing in it are found (from their end
        // position when no snapshot was taken). The snapshot semantics
        // are kept: the opening pass clears last tick's, the others leave
        // `before` as it is.
        if self.portals.level.entities.is_empty() {
            let mut sections = std::mem::take(&mut self.portals.level.sections);
            let may_hold = self.level_may_hold_portal(&mut sections);
            self.portals.level.sections = sections;
            if !may_hold && !self.level_may_hold_travel_portal() {
                if opening {
                    self.portals.before.clear();
                }
                return;
            }
        }
        let mut leaving: Vec<(u32, BlockPos)> = Vec::new();
        // Positions before the entities move, and (only for an entity in a
        // portal, or cooling down from one, which has a state here) whether it
        // can use one: asking every entity on every tick is not worth it. Each
        // pass takes only its own kinds.
        let mut before = std::mem::take(&mut self.portals.before);
        if opening {
            before.clear();
        }
        let mut ids: Vec<(u32, bool, i32)> = Vec::new();
        // Portal handling runs only in entity-ticking chunks; retain frozen
        // states while their entities are outside the simulation distance.
        let entity_ticking = self.entity_ticking_area();
        let frozen = self.mobs_below_off_level();
        let tracked = &self.portals.level.entities;
        // The crystals handle theirs in their own tick (`tick_crystals`).
        let mut present: std::collections::HashSet<u32> =
            self.crystals.iter().map(|crystal| crystal.id).collect();
        let waiting = self.vehicles_of_guests_on_trips();
        for_each_entity!(entity_lists_of!(self), entity => {
            let can_sweep = entity.sweeps_portals();
            let state = tracked.get(&entity.id());
            let has_portal_state = state.is_some();
            if has_portal_state {
                present.insert(entity.id());
            }
            let own_pass = if entity.portal_after_move() {
                PortalPass::AfterMove
            } else if entity.portal_opens_tick() {
                PortalPass::Opening
            } else {
                PortalPass::BeforeMove
            };
            let again = pass == PortalPass::AfterMove
                && entity.portal_again_after_move()
                && state.is_some_and(|state| state.process.is_some_and(|process| process.inside));
            // Entity.processPortalCooldown still runs for entities this
            // portal pass cannot send, such as an ender pearl.
            if (own_pass == pass || again) && (can_sweep || has_portal_state) {
                // It ticks by where that tick began, however far it moved since.
                let moved_from = entity.portal_from().filter(|_| pass == PortalPass::AfterMove);
                let at = moved_from.unwrap_or(entity.position());
                if frozen.contains(&entity.id()) || !entity_ticking(at.x.floor() as i32, at.z.floor() as i32) {
                    continue;
                }
                if can_sweep && entity.portal_from().is_none() {
                    before.insert(entity.id(), entity.position());
                }
                if has_portal_state {
                    ids.push((
                        entity.id(),
                        can_sweep
                            && entity.can_use_portal(self)
                            && !waiting.contains(&entity.id()),
                        self.dimension_changing_delay(entity.id()),
                    ));
                }
            }
        });
        self.portals.before = before;
        self.portals
            .level
            .entities
            .retain(|id, _| present.contains(id));
        // SulfurCube.tickFuse runs before Entity.handlePortal. A cube removed
        // there must neither decrement its cooldown nor travel before its blast.
        // Only consulted per leaving id below: with nothing tracked due,
        // walking every mob for sulfur cubes that blast first would cost
        // the pass this gate exists to avoid.
        let removed_before_portal: std::collections::HashSet<u32> = if ids.is_empty() || opening {
            Default::default()
        } else {
            self.mobs
                .iter()
                .filter(|m| horizon_client::mobs::sulfur_cube::removes_before_portal_tick(m))
                .map(|m| m.id)
                .collect()
        };
        for (id, allowed, delay) in ids {
            if removed_before_portal.contains(&id) {
                continue;
            }
            let Some(state) = self.portals.level.entities.get_mut(&id) else {
                continue;
            };
            if let Some(entry) = state.handle(allowed, 0, delay) {
                leaving.push((id, entry));
            }
            if state.cooldown == 0 && state.process.is_none() {
                self.portals.level.entities.remove(&id);
            }
        }
        for (id, entry) in leaving {
            self.leave_through_portal(id, entry);
        }
    }
    /// Entity `id` goes through the portal at `entry`, at once or, with server players on it, with their trip.
    pub(super) fn leave_through_portal(&mut self, id: u32, entry: BlockPos) {
        // `Entity.teleportCrossDimension` carries the passengers: a
        // vehicle server players ride takes them along.
        if self.lan.as_ref().is_some_and(|host| {
            host.hub.guests.iter().any(|guest| {
                guest
                    .vehicle
                    .is_some_and(|mount| self.vehicle_tree_contains_mount(id, mount))
            })
        }) {
            // A mod refused a projectile's travel in its flight (`may_leave_by`).
            match self.portals.met.remove(&id) {
                Some((_, None)) => return,
                Some((_, Some(_))) => {
                    self.portals.carried_allowed.insert(id);
                }
                None => {}
            }
            let cooldown = self
                .portals
                .level
                .entities
                .get(&id)
                .map_or(0, |s| s.cooldown);
            self.portals.carried_cooldown.insert(id, cooldown);
            if let Some(c) = self.carts.iter().find(|c| c.id == id) {
                self.portals.carried_motion.insert(id, c.velocity);
                self.portals.carried_at.insert(id, c.position);
            } else if let Some(b) = self.boats.iter().find(|b| b.id == id) {
                self.portals.carried_at.insert(id, b.position);
            } else if let Some(m) = self.mobs.iter().find(|m| m.id == id) {
                self.portals.carried_at.insert(id, m.position);
            } else if let Some((position, ..)) = self.lone_traveller_box(id) {
                self.portals.carried_at.insert(id, position);
            }
            self.portals.carrying.push((self.dim, id, entry));
        } else {
            self.send_through_portal(id, entry);
        }
    }
    /// `Entity.load`: the saved `PortalCooldown` (an entity that just came
    /// through stands in its exit portal until its own cooldown expires).
    /// It sets the counter and leaves a portal process the entity already
    /// has, and a zero counter is a counter like any other.
    pub(super) fn restore_portal_cooldown(&mut self, id: u32, tag: &Tag) {
        let cooldown = tag
            .get("PortalCooldown")
            .and_then(horizon_client::nbt_path::int_value)
            .unwrap_or(0);
        if let Some(traveller) = self.end.travel.travellers.get_mut(&id) {
            traveller.set_cooldown(cooldown);
        }
        if cooldown != 0 || self.portals.level.entities.contains_key(&id) {
            let state = self.portals.level.entities.entry(id).or_default();
            state.cooldown = cooldown;
            if cooldown == 0 && state.process.is_none() {
                self.portals.level.entities.remove(&id);
            }
        }
    }
    /// `Entity.load` on a live entity (`/data merge`): `getIntOr("PortalCooldown", 0)`
    /// takes any numeric tag and leaves the portal process as it is.
    pub(super) fn reload_portal_cooldown(&mut self, id: u32, tag: &Tag) {
        if let Some(portal) = self.portals.level.entities.get_mut(&id) {
            portal.cooldown = tag
                .get("PortalCooldown")
                .and_then(horizon_client::nbt_path::int_value)
                .unwrap_or(0);
        } else {
            self.restore_portal_cooldown(id, tag);
        }
    }
    /// `Entity.saveWithoutId` writes the live `PortalCooldown`: the countdown
    /// `Entity.processPortalCooldown` ticks down, not the value the entity was
    /// loaded with. Every entity that can stand in a portal takes it from the
    /// portal state, as the projectile writer does. An entity the portal
    /// state does not know is not on a cooldown, and writes 0.
    pub(super) fn save_portal_cooldown(&self, id: u32, tag: &mut Tag) {
        // An entity inside an End gateway counts down on the gateway's state.
        let cooldown = self.end.travel.travellers.get(&id).map_or_else(
            || horizon_client::nether_portal::portal_cooldown(&self.portals.level.entities, id),
            |traveller| traveller.cooldown(),
        );
        horizon_client::nether_portal::put_portal_cooldown(tag, cooldown);
    }
    /// `Entity.saveWithoutId`: the modeled projectile codecs share the live cooldown
    /// between command reads and chunk writes. Kept under its name and signature for
    /// the mod points; the body is `save_portal_cooldown`, which arrows use too.
    pub(super) fn save_projectile_portal_cooldown(
        &self,
        projectile: &horizon_client::projectiles::Projectile,
        tag: &mut Tag,
    ) {
        self.save_portal_cooldown(projectile.id, tag);
    }
    /// `Entity.getDimensionChangingDelay`, by class: boats and minecarts
    /// (`VehicleEntity`) always 10, projectiles (`Projectile`) 2; any other
    /// entity takes its first passenger's delay when that is a server player
    /// (`Player.getDimensionChangingDelay`), else 300.
    pub(super) fn dimension_changing_delay(&self, id: u32) -> i32 {
        if self.boats.iter().any(|b| b.id == id)
            || self.carts.iter().any(|c| c.id == id)
            || self.lan_acting_entity == Some(id)
            || self
                .lan
                .iter()
                .flat_map(|h| &h.hub.guests)
                .any(|g| g.entity_id as u32 == id)
        {
            VEHICLE_DELAY
        } else if self.creatures.projectiles.iter().any(|p| p.id == id)
            || self.tridents.iter().any(|t| t.id == id)
            || self.rockets.iter().any(|r| r.id == id)
        {
            PROJECTILE_DELAY
        } else if self
            .seated_passengers(id)
            .first()
            .is_some_and(|&(_, _, player)| player)
        {
            PLAYER_DELAY
        } else {
            ENTITY_DELAY
        }
    }
    /// `Entity.setAsInsidePortal` on an entity that is still on its portal
    /// cooldown, whatever the portal: the cooldown restarts and it stays.
    pub(super) fn restart_portal_cooldown(&mut self, id: u32) -> bool {
        if self
            .portals
            .level
            .entities
            .get(&id)
            .is_some_and(|state| state.cooldown > 0)
        {
            self.set_portal_cooldown(id);
            true
        } else {
            false
        }
    }
    /// `Entity.setPortalCooldown`: assign the passenger-dependent delay,
    /// leaving the existing portal process intact.
    pub(super) fn set_portal_cooldown(&mut self, id: u32) {
        let delay = self.dimension_changing_delay(id);
        self.portals.level.entities.entry(id).or_default().cooldown = delay;
    }
    /// `LivingEntity.canUsePortal` over a player's body and its transport
    /// (arismoko/horizon#943): `Entity.canUsePortal(false)` (alive, nobody's passenger) and
    /// not asleep (`isSleeping`). The one rule the client's portal entry,
    /// the player in place and the guest arm of the `LivingRef` read answer
    /// — a parity fix: the client's own entry used to skip the sleep half
    /// (vanilla `LivingEntity.canUsePortal` checks it).
    pub(super) fn can_use_portal_of(
        &self,
        p: &horizon_client::motion::PlayerMotion,
        riding: bool,
        sleeping: bool,
    ) -> bool {
        !p.health.dead_or_dying() && !riding && !sleeping
    }
    /// [`can_use_portal_of`](Self::can_use_portal_of) for the player of
    /// this game.
    pub(super) fn player_can_use_portal(&self) -> bool {
        self.player
            .as_ref()
            .is_some_and(|p| self.can_use_portal_of(p, self.riding.is_some(), p.sleeping))
    }
    /// The rest of `NetherPortalBlock.randomTick` after a won roll: with a
    /// player close enough for spawning, a zombified piglin spawns on the block
    /// under the portal column when it is a valid spawn, plays its ambient
    /// sound (`EntityType.spawn`) and waits out a portal cooldown, with the
    /// vehicle it spawned riding, if any.
    pub(super) fn portal_spawn(&mut self, pos: [i32; 3]) {
        // ChunkMap.anyPlayerCloseEnoughForSpawning: a non-spectator within 128
        // blocks of the chunk centre.
        let centre = [
            f64::from((pos[0] >> 4) * 16 + 8),
            f64::from((pos[2] >> 4) * 16 + 8),
        ];
        let close = self.level_players().iter().any(|p| {
            let (dx, dz) = (p.position.x - centre[0], p.position.z - centre[1]);
            !p.spectator && dx * dx + dz * dz < 16384.0
        });
        if !close {
            return;
        }
        let facts = self.res.facts();
        let mut y = pos[1];
        while &*facts.get(self.world.block(pos[0], y, pos[2])).name == "minecraft:nether_portal" {
            y -= 1;
        }
        // `BlockState.isValidSpawn(level, pos, ZOMBIFIED_PIGLIN)`: the same
        // per-state table the natural spawns read, so glowstone's 15 light and
        // bedrock's `isValidSpawn(never)` both refuse it.
        let w = self.mob_world_base(&[]);
        if !spawn_rules::is_valid_spawn(Species::ZombifiedPiglin, &w, pos[0], y, pos[2]) {
            return;
        }
        let at = [
            f64::from(pos[0]) + 0.5,
            f64::from(y + 1),
            f64::from(pos[2]) + 0.5,
        ];
        if let Some(id) = self.spawn_mob(
            "minecraft:zombified_piglin",
            at,
            false,
            super::creatures::SpawnSite::Finalizing(
                horizon_client::mobs::spawn_rules::Reason::Structure,
            ),
        ) {
            // `EntityType.spawn` calls `Mob.playAmbientSound` once the mob is in
            // the level, before the cooldown below.
            let _ = self.mob_ambient(id);
            // setPortalCooldown: the new piglin does not travel at once.
            self.set_portal_cooldown(id);
            // ...nor does the vehicle `Zombie.finalizeSpawn` seated a baby on
            // (a chicken jockey): `entity.getVehicle().setPortalCooldown()`.
            if let Some(vehicle) = self
                .mobs
                .iter()
                .find(|m| m.id == id)
                .and_then(|m| m.extra.mount)
            {
                self.set_portal_cooldown(vehicle);
            }
        }
    }
    /// `canUsePortal(false)` of a mob: what the mob itself decides
    /// (`mobs::mob_can_use_portal`), riding nothing, not asleep, and not
    /// carrying the players this side does.
    pub(super) fn mob_portal_eligible(&self, m: &horizon_client::mobs::Mob) -> bool {
        horizon_client::mobs::mob_can_use_portal(m)
            && m.extra.mount.is_none()
            && self.riding != Some(m.id)
            && (!self.guest_rides(m.id) || self.carries_riders())
    }
    /// `Entity.canUsePortal(false)` for a primed TNT: its riders cross with it.
    pub(super) fn tnt_can_use_portal(&self, id: u32) -> bool {
        // Id 0: not tracked yet, nothing to key its portal state by.
        id != 0
    }
    /// `canUsePortal(false)` of a boat or minecart: it is nobody's passenger;
    /// the mobs riding it, and on a server the players, cross with it.
    pub(super) fn vehicle_can_use_portal(&self, id: u32) -> bool {
        // The window's player is moved by its own trip, not by the vehicle's.
        if self.riding == Some(id) {
            return false;
        }
        // Mob riders always go along; server players only on a server.
        !self.ridden_by_guest(id) || self.carries_riders()
    }
    /// Whether a vehicle can take the server players riding it through a
    /// portal: only a server moves players between its levels. Elsewhere a
    /// ridden vehicle stays, rather than leave its rider behind.
    fn carries_riders(&self) -> bool {
        // A region's game holds one level: its ridden vehicle leaves as an arrival and its riders by their
        // hand-off (`carry_riders_through_portals`).
        self.options.dedicated.is_some()
    }
    /// The vehicles that went through a portal in `dim` with server players
    /// on them.
    pub(super) fn take_carrying(&mut self, dim: Dim) -> Vec<(u32, BlockPos)> {
        let (here, other) = std::mem::take(&mut self.portals.carrying)
            .into_iter()
            .partition(|(d, ..)| *d == dim);
        self.portals.carrying = other;
        here.into_iter().map(|(_, id, entry)| (id, entry)).collect()
    }
    /// The plan of vehicle `id` through the portal at `entry`: from its own
    /// position and size (`getPortalDestination(level, vehicle)`). A boat or
    /// minecart, like a mob, lands in the middle of the exit portal's depth
    /// (`AbstractBoat` and `AbstractMinecart.getRelativePortalPosition`).
    pub(super) fn vehicle_plan(&self, id: u32, entry: BlockPos) -> Option<Plan> {
        let at = |own: Vec3| self.portals.carried_at.get(&id).copied().unwrap_or(own);
        if let Some(m) = self.mobs.iter().find(|m| m.id == id) {
            return Some(self.entity_plan(entry, at(m.position), m.width(), m.height(), true));
        }
        if let Some(b) = self.boats.iter().find(|b| b.id == id) {
            let (width, height) = (super::boats::WIDTH as f32, super::boats::HEIGHT as f32);
            return Some(self.entity_plan(entry, at(b.position), width, height, true));
        }
        if let Some(c) = self.carts.iter().find(|c| c.id == id) {
            let (width, height) = (
                super::minecarts::WIDTH as f32,
                super::minecarts::HEIGHT as f32,
            );
            return Some(self.entity_plan(entry, at(c.position), width, height, true));
        }
        let (position, width, height) = self.lone_traveller_box(id)?;
        let living = self.armor_stands.iter().any(|stand| stand.id == id);
        Some(self.entity_plan(entry, at(position), width, height, living))
    }
    /// `NetherPortalBlock.entityInside` and `EndPortalBlock.entityInside`
    /// for the items, mobs, empty boats and minecarts, and arrows that moved
    /// this tick: the portal blocks their box swept through (an End portal's
    /// transition time is 0 too).
    pub(super) fn find_entity_portals(&mut self) {
        self.find_portals(None);
        // AbstractArrow, ThrowableProjectile and AbstractHurtingProjectile apply
        // block effects before calling Entity.tick, so their refreshed cooldown
        // is decremented (or their new portal handled) in this same tick.
        self.handle_portals(PortalPass::AfterMove);
        self.portals.met.clear();
    }
    /// The portal through which `Entity.handlePortal`, right after projectile
    /// `entity` flew from `from` to `to`, takes it out of the level, and the way
    /// there: what it hit comes to nothing, unless a mod keeps it here
    /// (`may_leave_by`). `pearl_owner` is an ender pearl's.
    pub(super) fn portal_in_flight(
        &self,
        entity: &impl super::entity::Entity,
        from: Vec3,
        to: Vec3,
        pearl_owner: Option<[i32; 4]>,
        sections: &mut horizon_client::portal_sections::PortalSections,
    ) -> Option<(BlockPos, Plan)> {
        use horizon_client::nether_portal::portal_cooldown;
        let (width, height) = entity.portal_size().filter(|_| entity.portal_sweeps())?;
        if portal_cooldown(&self.portals.level.entities, entity.id()) > 0 {
            return None;
        }
        let entry = self.swept_portal_box(from, to, entity.portal_bounds(to)?, sections)?;
        let plan = self.entity_plan(entry, to, width, height, false);
        (self.may_enter(plan.dim) && self.pearl_owner_may_leave_the_end(pearl_owner, &plan))
            .then_some((entry, plan))
    }
    /// Whether the mods let projectile `id` go through the portal it met in its
    /// flight ([`Self::portal_in_flight`]). They are asked here only.
    pub(super) fn may_leave_by(&mut self, id: u32, (entry, plan): (BlockPos, Plan)) -> bool {
        let may = self.may_travel_through(id, &plan);
        self.portals.met.insert(id, (entry, may.then_some(plan)));
        may
    }
    /// `EndCrystal.tick`'s `handlePortal`, after the blocks' effects: the
    /// portal block that crystal `i` goes through now.
    pub(super) fn crystal_portal(&mut self, i: usize) -> Option<BlockPos> {
        if self.remote.is_some() {
            return None;
        }
        let (id, at) = (self.crystals[i].id, self.crystals[i].position);
        let bounds = self.crystals[i].bounds();
        let mut sections = std::mem::take(&mut self.portals.level.sections);
        let entry = self.swept_portal_box(at, at, bounds, &mut sections);
        self.portals.level.sections = sections;
        if entry.is_none() && !self.portals.level.entities.contains_key(&id) {
            return None;
        }
        let delay = self.dimension_changing_delay(id);
        let state = self.portals.level.entities.entry(id).or_default();
        if let Some(entry) = entry {
            state.set_inside(entry, delay);
        }
        let through = state.handle(true, 0, delay);
        if state.cooldown == 0 && state.process.is_none() {
            self.portals.level.entities.remove(&id);
        }
        through
    }
    /// The same for the vehicles server players ride, once `tick_guests` has
    /// moved them: a ridden vehicle moves with its rider, after the other
    /// entities were swept, so without this pass its portal is found a tick
    /// late, from where it has already moved on to.
    pub(super) fn find_ridden_vehicle_portals(&mut self, ridden: &[u32]) {
        if !ridden.is_empty() {
            self.find_portals(Some(ridden));
        }
    }
    /// `Entity.checkInsideBlocks` for a boat driven by `handleMoveVehicle`:
    /// the server resolves its move and then snaps an accepted packet to its
    /// target. Both segments can cross the thin portal between tick snapshots.
    pub(super) fn record_boat_end_portal_contact(
        &mut self,
        id: u32,
        from: Vec3,
        reached: Vec3,
        to: Vec3,
        bounds: Aabb,
    ) {
        if (from == reached && reached == to) || self.portals.boat_end_contacts.contains_key(&id) {
            return;
        }
        let mut sections = std::mem::take(&mut self.portals.level.sections);
        let entry = self
            .swept_portal_box(
                from,
                reached,
                bounds.move_by(reached.subtract(to)),
                &mut sections,
            )
            .or_else(|| {
                if reached != to {
                    self.swept_portal_box(reached, to, bounds, &mut sections)
                } else {
                    None
                }
            });
        self.portals.level.sections = sections;
        if let Some(pos) = entry
            && self.is_end_portal(self.world.block(pos.x, pos.y, pos.z))
        {
            self.portals.boat_end_contacts.insert(id, (self.dim, pos));
        }
    }

    fn find_portals(&mut self, only: Option<&[u32]>) {
        if self.remote.is_some() {
            return;
        }
        let ridden = if only.is_none() {
            self.guest_vehicles()
        } else {
            Vec::new()
        };
        // A trident or rocket in flight gets its id here, before the walk.
        if only.is_none() {
            for index in 0..self.tridents.len() {
                let t = &self.tridents[index];
                if !t.in_ground || t.previous != t.position {
                    super::entity_residency::assign_resident_id!(
                        self.tridents,
                        index,
                        t,
                        &mut self.next_entity,
                        None
                    );
                }
            }
            for index in 0..self.rockets.len() {
                let r = &self.rockets[index];
                if r.attached_to.is_none() && !r.attached {
                    super::entity_residency::assign_resident_id!(
                        self.rockets,
                        index,
                        r,
                        &mut self.next_entity,
                        None
                    );
                }
            }
        }
        let mut inside: Vec<(u32, BlockPos, i32)> = Vec::new();
        let mut portal_sections = std::mem::take(&mut self.portals.level.sections);
        let dim = self.dim;
        let keep_other_contacts = |id: &u32, contact: &mut (Dim, BlockPos)| {
            contact.0 != dim || (only.is_none() && ridden.contains(id))
        };
        // No loaded section has a portal state in its palette (nearly always): no
        // sweep below can meet a portal block, so the walk would find nothing.
        if self.portals.met.is_empty() && !self.level_may_hold_portal(&mut portal_sections) {
            self.portals.boat_end_contacts.retain(keep_other_contacts);
            self.portals.level.sections = portal_sections;
            return;
        }
        // Only the entities that ticked (which began in entity-ticking chunks)
        // moved, so only they can have swept into a portal.
        let entity_ticking = self.entity_ticking_area();
        let frozen = self.mobs_below_off_level();
        // The first portal block each entity's box swept through since the
        // start of its tick (a stuck arrow that did not move enters none).
        for_each_entity!(entity_lists_of!(self), entity => {
            if !entity.sweeps_portals() {
                continue;
            }
            let (id, to) = (entity.id(), entity.position());
            if let Some(&(entry, _)) = self.portals.met.get(&id) {
                inside.push((id, entry, self.dimension_changing_delay(id)));
                continue;
            }
            let began = entity
                .portal_from()
                .unwrap_or_else(|| self.portals.before.get(&id).copied().unwrap_or(to));
            if frozen.contains(&id)
                || !entity_ticking(began.x.floor() as i32, began.z.floor() as i32)
            {
                continue;
            }
            if !entity.portal_sweeps() || !entity.can_use_portal(self) {
                continue;
            }
            let swept_later = match only {
                Some(ids) => !ids.contains(&id),
                None => ridden.contains(&id),
            };
            if swept_later {
                continue;
            }
            let from = if entity.portal_on_the_way(self) {
                began
            } else {
                to
            };
            let Some(bounds) = entity.portal_bounds(to) else {
                continue;
            };
            let entry = self
                .swept_portal_box(from, to, bounds, &mut portal_sections)
                .or_else(|| {
                    let &(contact_dim, pos) = self.portals.boat_end_contacts.get(&id)?;
                    (contact_dim == dim && self.is_end_portal(self.world.block(pos.x, pos.y, pos.z)))
                        .then_some(pos)
                });
            if let Some(pos) = entry {
                inside.push((id, pos, self.dimension_changing_delay(id)));
            }
        });
        self.portals.level.sections = portal_sections;
        self.portals.boat_end_contacts.retain(keep_other_contacts);
        for (id, pos, delay) in inside {
            self.portals
                .level
                .entities
                .entry(id)
                .or_default()
                .set_inside(pos, delay);
        }
    }
    /// Original mod-facing signature: a width-by-height box. The game's
    /// AABB path calls `swept_portal_box`; this wrapper keeps mods working.
    #[allow(dead_code)] // mod-facing signature; the game path uses _box
    fn swept_portal(
        &self,
        from: Vec3,
        to: Vec3,
        width: f32,
        height: f32,
        portal_sections: &mut horizon_client::portal_sections::PortalSections,
    ) -> Option<BlockPos> {
        let half = f64::from(width) / 2.0;
        let bounds = Aabb::new(
            Vec3::new(to.x - half, to.y, to.z - half),
            Vec3::new(to.x + half, to.y + f64::from(height), to.z + half),
        );
        self.swept_portal_box(from, to, bounds, portal_sections)
    }

    /// The first nether or End portal block an entity box swept through
    /// (`Entity.checkInsideBlocks`, whose first portal sets the entry).
    fn swept_portal_box(
        &self,
        from: Vec3,
        to: Vec3,
        bounds: Aabb,
        portal_sections: &mut horizon_client::portal_sections::PortalSections,
    ) -> Option<BlockPos> {
        let bounds = bounds.deflate(Vec3::new(
            f64::from(1.0e-5_f32),
            f64::from(1.0e-5_f32),
            f64::from(1.0e-5_f32),
        ));
        // Every block the sweep visits lies in the box covering both ends.
        let start = bounds.move_by(from.subtract(to));
        let reach = bounds.union_bounds(start).inflate(Vec3::new(1.0, 1.0, 1.0));
        if !self.may_hold_portal(reach, portal_sections) {
            return None;
        }
        let mut found = None;
        let _ = horizon_core::geometry::sweep_intersected_blocks(
            from,
            to,
            bounds,
            1_000_000,
            |p, _| {
                let state = self.world.block(p.x, p.y, p.z);
                if self.res.behaviours().portal_axis(state).is_some()
                    || (self.is_end_portal(state) && touches_end_portal_box(from, to, start, p))
                {
                    found = Some(p);
                    return false;
                }
                true
            },
        );
        found
    }
    /// Whether a section `reach` touches has a nether or End portal state in
    /// its palette: without one, no block there is a portal. Palette answers are
    /// kept per chunk across ticks (`portal_sections`); a box over many
    /// sections is not checked.
    fn may_hold_portal(
        &self,
        reach: horizon_core::geometry::Aabb,
        sections: &mut horizon_client::portal_sections::PortalSections,
    ) -> bool {
        use horizon_client::section_mask::SectionMask;
        let (min, max) = (reach.min_position(), reach.max_position());
        if !min.is_finite() || !max.is_finite() {
            return true;
        }
        let (min, max) = (BlockPos::containing(min), BlockPos::containing(max));
        let top = self.world.layout().sections() as i32 - 1;
        let (x0, x1) = (min.x >> 4, max.x >> 4);
        let (z0, z1) = (min.z >> 4, max.z >> 4);
        let (y0, y1) = (
            ((min.y - self.world.bottom_y()) >> 4).clamp(0, top),
            ((max.y - self.world.bottom_y()) >> 4).clamp(0, top),
        );
        let count = (i64::from(x1) - i64::from(x0) + 1)
            * (i64::from(y1) - i64::from(y0) + 1)
            * (i64::from(z1) - i64::from(z0) + 1);
        if count > 64 {
            return true;
        }
        let y_mask = SectionMask::below(y1 as usize + 1).from(y0 as usize);
        let chunks = &self.world.chunks;
        (x0..=x1).any(|cx| {
            (z0..=z1).any(|cz| {
                chunks.get(&(cx, cz)).is_some_and(|chunk| {
                    let portals = sections.get((cx, cz), chunk, |v| self.is_portal_state(v));
                    !(portals & y_mask).is_empty()
                })
            })
        })
    }
    /// [`Self::may_hold_portal`] for the whole level: whether any loaded section has
    /// a nether or End portal state in its palette.
    pub(super) fn level_may_hold_portal(
        &self,
        sections: &mut horizon_client::portal_sections::PortalSections,
    ) -> bool {
        sections.any(&self.world.chunks, |v| self.is_portal_state(v))
    }
    /// A nether or End portal state, by its id in a palette.
    fn is_portal_state(&self, v: u32) -> bool {
        let state = horizon_world::registry::BlockStateId(v);
        self.res.behaviours().portal_axis(state).is_some() || self.is_end_portal(state)
    }
    /// `Entity.teleportCrossDimension` away from the loaded dimension: the
    /// entity is saved and removed, and waits for its dimension to load.
    fn remove_portal_vehicle_tree(&mut self, root: u32) {
        let tree = self.passenger_tree(root);
        // The tree leaves this level as `Entity.changeDimension` does, its
        // riders with it.
        for id in &tree {
            self.note_leave(*id, mod_api::LeaveReason::ChangedDimension, None);
        }
        let knots = self.lead_fences_of(&tree);
        self.mobs.retain(|m| !tree.contains(&m.id));
        self.persist.off_level.retain(|id, _| !tree.contains(id));
        self.boats.retain(|b| !tree.contains(&b.id));
        self.carts.retain(|c| !tree.contains(&c.id));
        self.take_passenger_entities(&tree, true);
        // `Entity.removeAfterChangingDimensions` takes their leads off.
        for knot in knots {
            self.notify_knot_leashee_removed(Some(knot), 0);
        }
    }
    /// Where an entity that changes level alone stands, and the width and
    /// height of its box: an item, a primed TNT, a trident, a firework, an
    /// experience orb, an End crystal, or an arrow or other projectile a chunk
    /// saves (`is_portal_projectile`). None for every other entity: a mob, a
    /// boat or a minecart crosses as a vehicle tree with its riders.
    pub(super) fn lone_traveller_box(&self, id: u32) -> Option<(Vec3, f32, f32)> {
        if let Some(e) = self.dropped.iter().find(|e| e.id == id) {
            let [width, height, _] = e.dims();
            return Some((e.position, width, height));
        }
        if let Some(t) = self.tnts.iter().find(|t| t.id == id) {
            let [width, height, _] = t.dims();
            return Some((t.position, width, height));
        }
        if let Some(t) = self.tridents.iter().find(|t| t.id == id) {
            let [width, height, _] = t.dims();
            return Some((t.position, width, height));
        }
        if let Some(r) = self.rockets.iter().find(|r| r.id == id) {
            let [width, height, _] = r.dims();
            return Some((r.position, width, height));
        }
        if let Some(o) = self.orbs.iter().find(|o| o.id == id) {
            let [width, height, _] = o.dims();
            return Some((o.position, width, height));
        }
        if let Some(c) = self.crystals.iter().find(|c| c.id == id) {
            let size = c.bounds().size();
            return Some((c.position, size.x as f32, size.y as f32));
        }
        let entity = self.entity(id)?;
        let target = self.native_entity_target(entity)?;
        if matches!(
            target,
            super::commands::Target::Stand(_)
                | super::commands::Target::Frame(_)
                | super::commands::Target::Painting(_)
                | super::commands::Target::Falling(_)
                | super::commands::Target::Cushion(_)
                | super::commands::Target::Other(_)
                | super::commands::Target::Fangs(_)
                | super::commands::Target::Dragon(_)
                | super::commands::Target::Spawner(_)
                | super::commands::Target::Cloud(_)
        ) {
            let at = self.target_position(target)?;
            let (width, height) = match self.entity_dimensions(entity) {
                Some([width, height]) => (width as f32, height as f32),
                // A cushion is in none of the lists that a box is read from. A marker has no box.
                None => {
                    let [width, height] = self
                        .registered_entity_dimensions(&self.target_type(target))
                        .unwrap_or([0.0; 2]);
                    (width, height)
                }
            };
            return Some((Vec3::new(at[0], at[1], at[2]), width, height));
        }
        let p = self
            .creatures
            .projectiles
            .iter()
            .find(|p| p.id == id && (is_arrow(p) || is_portal_projectile(p)))?;
        let (width, height) = projectile_box(p);
        Some((p.position, width, height))
    }
    /// `Entity.teleportCrossDimension` for an entity that changes level alone
    /// (`lone_traveller_box`): its saved compound, with its attachments, and
    /// the live state its copy takes over (`restoreFrom`), as it leaves the
    /// level in place (`removeAfterChangingDimensions`). None, with the entity
    /// left where it is, for any other entity or a projectile with no saved
    /// form.
    pub(super) fn take_lone_traveller(
        &mut self,
        id: u32,
    ) -> Option<(Tag, super::entity_initialization::TransferredEntityState)> {
        use super::commands::Target;
        let entity = self.entity(id)?;
        let target = self.native_entity_target(entity)?;
        if matches!(
            target,
            Target::Stand(_)
                | Target::Frame(_)
                | Target::Painting(_)
                | Target::Falling(_)
                | Target::Cushion(_)
                | Target::Other(_)
                | Target::Fangs(_)
                | Target::Crystal(_)
                | Target::Dragon(_)
                | Target::Spawner(_)
                | Target::Cloud(_)
        ) {
            let mut tag = self.command_target_nbt(target)?;
            super::persist::write_attachments(&mut tag, id, &self.entity_attachments);
            let state = self.take_transferred_entity_state(id);
            // Remove only the resident body: no death, drops, or discard effects.
            // It leaves the level as `Entity.changeDimension` does.
            self.note_leave(id, mod_api::LeaveReason::ChangedDimension, None);
            match target {
                Target::Stand(_) => self.armor_stands.retain(|e| e.id != id),
                Target::Frame(_) => self.item_frames.retain(|e| e.id != id),
                Target::Painting(_) => self.paintings.retain(|e| e.id != id),
                Target::Falling(_) => self.falling.retain(|e| e.id != id),
                Target::Cushion(_) => self.cushions.retain(|e| e.id != id),
                Target::Other(_) => self.others.retain(|e| e.id != id),
                Target::Fangs(_) => self.fangs.list.retain(|e| e.id != id),
                Target::Crystal(_) => self.crystals.retain(|e| e.id != id),
                Target::Dragon(id) => {
                    self.remove_resident_dragon(id);
                }
                Target::Spawner(_) => self.ominous_spawners.retain(|e| e.id != id),
                Target::Cloud(_) => self.breath_clouds.retain(|e| e.id != id),
                _ => unreachable!("lone traveller kind selected above"),
            }
            self.forget_entity(id);
            return Some((tag, state));
        }
        enum List {
            Item,
            Tnt,
            Trident,
            Rocket,
            Orb,
            Projectile,
        }
        let (mut tag, list, i) = if let Some(i) = self.dropped.iter().position(|e| e.id == id) {
            let uuid = self.uuid_for(id);
            let tag = horizon_client::entity_nbt::item_entity_to_nbt_with_items(
                &self.dropped[i],
                uuid,
                self.persist_raw(id),
                self.items(),
            );
            (tag, List::Item, i)
        } else if let Some(i) = self.tnts.iter().position(|t| t.id == id) {
            (self.tnt_nbt(i), List::Tnt, i)
        } else if let Some(i) = self.tridents.iter().position(|t| t.id == id) {
            let uuid = self.uuid_for(id);
            let tag =
                self.tridents[i].to_nbt(uuid, &self.pack.assets.registry, self.persist_raw(id));
            (tag, List::Trident, i)
        } else if let Some(i) = self.rockets.iter().position(|r| r.id == id) {
            let uuid = self.uuid_for(id);
            let tag = self.rockets[i].to_nbt(uuid, self.level.player_uuid, self.persist_raw(id));
            (tag, List::Rocket, i)
        } else if let Some(i) = self.orbs.iter().position(|o| o.id == id) {
            let uuid = self.uuid_for(id);
            let tag = horizon_client::entity_nbt::orb_to_nbt(&self.orbs[i], uuid);
            let tag = super::persist::with_raw(tag, self.persist_raw(id));
            (tag, List::Orb, i)
        } else {
            let i = self
                .creatures
                .projectiles
                .iter()
                .position(|p| p.id == id && (is_arrow(p) || is_portal_projectile(p)))?;
            let (uuid, owner) = (self.uuid_for(id), self.projectile_owner_uuid(i));
            let p = &self.creatures.projectiles[i];
            let target = match p.kind {
                horizon_client::projectiles::ProjectileKind::ShulkerBullet { target, .. } => target,
                _ => None,
            };
            let target = target.and_then(|who| self.save_who_uuid(who));
            let in_block = p
                .arrow
                .as_ref()
                .and_then(|a| a.last_state)
                .map(|s| self.state_to_nbt(s));
            let raw = self.persist_raw(id);
            use horizon_client::entity_nbt::{
                arrow_to_nbt, fireball_to_nbt, spit_or_bullet_to_nbt, throwable_to_nbt,
            };
            let tag = arrow_to_nbt(p, uuid, owner, in_block, raw)
                .or_else(|| fireball_to_nbt(p, uuid, owner, raw))
                .or_else(|| throwable_to_nbt(p, uuid, owner, raw))
                .or_else(|| spit_or_bullet_to_nbt(p, uuid, owner, target, raw))?;
            (tag, List::Projectile, i)
        };
        super::persist::write_attachments(&mut tag, id, &self.entity_attachments);
        let state = self.take_transferred_entity_state(id);
        self.note_leave(id, mod_api::LeaveReason::ChangedDimension, None);
        match list {
            List::Item => {
                self.remove_dropped_for(i, mod_api::LeaveReason::ChangedDimension);
                self.detach_entity(id);
            }
            List::Tnt => {
                self.tnts.remove(i);
                self.forget_entity(id);
            }
            List::Trident => {
                self.tridents.remove(i);
                self.forget_entity(id);
            }
            List::Rocket => {
                self.rockets.remove(i);
                self.forget_entity(id);
            }
            List::Orb => {
                self.orbs.remove(i);
                self.forget_entity(id);
            }
            List::Projectile => {
                self.creatures.projectiles.remove(i);
                self.forget_entity(id);
            }
        }
        Some((tag, state))
    }
}

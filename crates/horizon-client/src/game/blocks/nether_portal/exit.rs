// Portal planning, exit search/creation, arrival pose, client effect, and frame lighting.

/// The lowest and highest section `PoiManager.getInChunk` reads: the level's own.
fn poi_sections(shape: horizon_client::chunk::LevelShape) -> (i32, i32) {
    let min = shape.min_section();
    (min, min + shape.section_count() as i32 - 1)
}

impl Game<'_> {
    /// Open level `dim` (in place or parked), without opening or reading from save.
    pub(super) fn portal_side(&self, dim: Dim) -> Option<PortalSide<'_>> {
        let world = if dim == self.dim {
            &self.world
        } else {
            self.levels.parked_world(dim)?
        };
        Some(PortalSide {
            dim,
            world,
            border: self.border_bounds_of(dim),
        })
    }
    /// The world border's extent.
    pub(super) fn border_bounds(&self) -> BorderBounds {
        self.border_bounds_of(self.dim)
    }
    /// The extent of `dim`'s own border (`ServerLevel.getWorldBorder`), the level in place or a
    /// parked one.
    fn border_bounds_of(&self, dim: Dim) -> BorderBounds {
        let [min_x, min_z, max_x, max_z] = self.border_of(dim).bounds();
        BorderBounds {
            min_x,
            min_z,
            max_x,
            max_z,
        }
    }
    /// `ServerLevel.isAllowedToEnterPortal`.
    pub(super) fn may_enter(&self, target: Dim) -> bool {
        target != Dim::Nether
            || self
                .ui
                .rules
                .bool_at(horizon_client::gamerules::vanilla::ALLOW_ENTERING_NETHER_USING_PORTALS)
    }
    /// The plan of an entity of `width` by `height` at `at` going through the
    /// portal at `entry` (`getDimensionTransitionFromExit` and the scaled,
    /// clamped exit of `getPortalDestination`).
    pub(super) fn portal_plan(
        &self,
        entry: BlockPos,
        at: Vec3,
        width: f32,
        height: f32,
        reset_forward: bool,
    ) -> Plan {
        let side = self.portal_side(self.dim).expect("active level is open");
        self.portal_plan_in(&side, entry, at, width, height, reset_forward, false)
            .expect("travel portal_plan ignores unloaded chunks")
    }
    /// [`Self::portal_plan`] reading `side` (in place or parked). When `loaded_only`
    /// is true, any unloaded chunk probed by the entry rectangle (or coordinates
    /// at the ends of `i32`) returns [`mod_api::PortalError::ChunksNotLoaded`].
    pub(super) fn portal_plan_in(
        &self,
        side: &PortalSide<'_>,
        entry: BlockPos,
        at: Vec3,
        width: f32,
        height: f32,
        reset_forward: bool,
        loaded_only: bool,
    ) -> std::result::Result<Plan, mod_api::PortalError> {
        let target = if side.dim == Dim::Nether {
            Dim::Overworld
        } else {
            Dim::Nether
        };
        let state = side.world.block(entry.x, entry.y, entry.z);
        let b = self.res.behaviours();
        let (entry_x_axis, offset) = match b.portal_axis(state) {
            Some(x_axis) => {
                if loaded_only && !portal_rect_fits_i32(entry) {
                    return Err(mod_api::PortalError::ChunksNotLoaded);
                }
                let mut missing_chunk = false;
                let area = largest_rectangle_around(
                    entry,
                    if x_axis { Axis::X } else { Axis::Z },
                    21,
                    Axis::Y,
                    21,
                    |p| {
                        if loaded_only && !side.world.chunks.contains_key(&(p.x >> 4, p.z >> 4)) {
                            missing_chunk = true;
                            return false;
                        }
                        side.world.block(p.x, p.y, p.z) == state
                    },
                );
                if missing_chunk {
                    return Err(mod_api::PortalError::ChunksNotLoaded);
                }
                let mut offset = relative_position(area, x_axis, at, width, height);
                if reset_forward {
                    offset.z = 0.0;
                }
                (x_axis, offset)
            }
            None => (true, Vec3::new(0.5, 0.0, 0.0)),
        };
        // DimensionType.getTeleportationScale: the coordinate scales of the two levels.
        let scale = horizon_world::dimension_type::DimensionFacts::teleportation_scale(
            self.dimension_type_of(side.dim),
            self.dimension_type_of(target),
        );
        Ok(Plan {
            dim: target,
            // getPortalDestination clamps to the border of the level it leads to.
            approximate: self
                .border_bounds_of(target)
                .clamp(at.x * scale, at.y, at.z * scale),
            entry_x_axis,
            offset,
            width,
            height,
            end: false,
            end_entry: false,
        })
    }
    /// Whether entity `id` may take `plan`'s portal: the rule on entering its
    /// dimension, then the mods (`entity_travel_to_dimension`).
    fn may_travel_through(&mut self, id: u32, plan: &Plan) -> bool {
        self.may_enter(plan.dim)
            && self.entity_may_travel(
                id,
                plan.dim,
                super::server_travel::TravelCause::of_plan(plan),
            )
    }
    /// `ThrownEnderpearl.canTeleport`: out of the End into the Overworld a
    /// pearl goes only once its owner, a player on the server, saw the credits.
    pub(super) fn pearl_may_leave_the_end(&self, id: u32, plan: &Plan) -> bool {
        let pearl = self.creatures.projectiles.iter().find(|p| p.id == id);
        self.pearl_owner_may_leave_the_end(pearl.and_then(pearl_owner), plan)
    }
    fn pearl_owner_may_leave_the_end(&self, owner: Option<[i32; 4]>, plan: &Plan) -> bool {
        if self.dim != Dim::End || plan.dim != Dim::Overworld {
            return true;
        }
        let Some((owner, host)) = owner.zip(self.lan.as_ref()) else {
            return true;
        };
        let owner = horizon_client::lan::playerdata::ints_uuid(owner);
        host.hub
            .guests
            .iter()
            .find(|g| g.uuid == owner)
            .map(|g| g.seen_credits)
            .or_else(|| {
                host.hub
                    .roster_other_place(None, Some(owner))
                    .map(|(_, _, place)| place.seen_credits)
            })
            .unwrap_or(true)
    }
    /// The plan of an item or mob going through the portal block at `entry`:
    /// an End portal's fixed destination, else the Nether portal's.
    fn entity_plan(
        &self,
        entry: BlockPos,
        at: Vec3,
        width: f32,
        height: f32,
        reset_forward: bool,
    ) -> Plan {
        if !self.is_end_portal(self.world.block(entry.x, entry.y, entry.z)) {
            return self.portal_plan(entry, at, width, height, reset_forward);
        }
        let spawn = self.level.world_spawn.unwrap_or_else(|| {
            self.spawn.map_or([0, 64, 0], |s| {
                [s.x.floor() as i32, s.y.floor() as i32, s.z.floor() as i32]
            })
        });
        Plan::end_portal(
            self.dim,
            Dim::from_id(self.level.spawn_dimension()),
            BlockPos::new(spawn[0], spawn[1], spawn[2]),
            width,
            height,
        )
    }
    fn is_end_portal(&self, state: horizon_world::registry::BlockStateId) -> bool {
        &*self.res.facts().get(state).name == "minecraft:end_portal"
    }
    /// Where an item or mob through an End portal lands once `plan`'s level
    /// has loaded around it: into the End, the bottom centre of its spawn
    /// point, above the platform built below it
    /// (`EndPlatformFeature.createEndPlatform`); out of the End, the top of
    /// the shared spawn's column (`Entity.adjustSpawnLocation`). A shared
    /// spawn in the End itself is still a departure: no platform is built
    /// there, so the column top is the landing, as vanilla's is.
    fn end_portal_exit(&mut self, plan: &Plan) -> Vec3 {
        let p = plan.approximate;
        let centre = Vec3::new(f64::from(p.x) + 0.5, f64::from(p.y), f64::from(p.z) + 0.5);
        if plan.dim == Dim::End && plan.end_entry {
            // In the End the arrival only builds the platform: no spawn search.
            if let Err(e) = self.end_arrival(centre, &mut None, false) {
                log::error!("End platform: {e}");
            }
            return centre;
        }
        let y = self.motion_top(p.x, p.z);
        Vec3::new(centre.x, f64::from(y), centre.z)
    }
    /// The nether portal blocks of the chunks within `radius` of `center`
    /// (the points of interest `PortalForcer` searches): loaded chunks as
    /// they are, the others as saved (each read once until it is saved again);
    /// chunks never generated have none.
    fn portal_blocks(&self, center: BlockPos, radius: i32) -> Vec<BlockPos> {
        let side = self.portal_side(self.dim).expect("active level is open");
        self.portal_blocks_in(&side, center, radius, true)
            .unwrap_or_default()
    }
    /// [`Self::portal_blocks`] over `side` (in place or parked). When
    /// `include_saved` is false, any unloaded chunk in the search square (or
    /// coordinates at the ends of `i32`) returns [`mod_api::PortalError::ChunksNotLoaded`].
    pub(super) fn portal_blocks_in(
        &self,
        side: &PortalSide<'_>,
        center: BlockPos,
        radius: i32,
        include_saved: bool,
    ) -> std::result::Result<Vec<BlockPos>, mod_api::PortalError> {
        let b = self.res.behaviours();
        let is_portal = |state| b.portal_axis(state).is_some();
        let chunk_radius = radius.div_euclid(16) + 1;
        let (cx, cz) = (center.x >> 4, center.z >> 4);
        let (Some(x0), Some(x1), Some(z0), Some(z1)) = (
            cx.checked_sub(chunk_radius),
            cx.checked_add(chunk_radius),
            cz.checked_sub(chunk_radius),
            cz.checked_add(chunk_radius),
        ) else {
            return Err(mod_api::PortalError::ChunksNotLoaded);
        };
        let mut out = Vec::new();
        for z in z0..=z1 {
            for x in x0..=x1 {
                // With a chunk alias the chunk is kept, and saved, at its stored position and names
                // its blocks there: they move to the alias searched, or a portal at an alias was
                // somewhere else and the way back built another.
                let (sx, sz) = side.world.chunks.canonical((x, z));
                let found = match side.world.chunks.get(&(sx, sz)) {
                    Some(c) => c.blocks_where(is_portal),
                    None if include_saved => self
                        .save
                        .saved_portal_blocks(
                            sx,
                            sz,
                            &self.pack.assets.registry,
                            world_biomes!(self),
                            is_portal,
                        )
                        .to_vec(),
                    None => return Err(mod_api::PortalError::ChunksNotLoaded),
                };
                let (dx, dz) = ((x - sx) * 16, (z - sz) * 16);
                out.extend(
                    found
                        .into_iter()
                        .map(|p| BlockPos::new(p.x + dx, p.y, p.z + dz)),
                );
            }
        }
        Ok(out)
    }
    /// `PortalForcer.findClosestPortalPosition` and the rectangle around it,
    /// for `plan` in the loaded dimension; builds nothing. A `Game` method
    /// keeps its name and signature (a mod point): this is
    /// [`Self::search_exit_portal`] for a caller that only needs the portal
    /// and its rectangle, and sees `None` while a chunk is still unloaded.
    #[allow(dead_code)]
    pub(in crate::game) fn find_exit_portal(
        &mut self,
        plan: &Plan,
    ) -> Option<(BlockPos, FoundRectangle)> {
        match self.search_exit_portal(plan) {
            ExitSearch::Found(found, rectangle) => Some((found, rectangle)),
            ExitSearch::Unloaded(..) | ExitSearch::NoPortal => None,
        }
    }
    /// `find_exit_portal` with what the search found, including a portal
    /// whose rectangle reaches a chunk the level has not loaded.
    pub(in crate::game) fn search_exit_portal(&mut self, plan: &Plan) -> ExitSearch {
        let side = self.portal_side(self.dim).expect("active level is open");
        self.search_exit_portal_in(&side, plan, true)
            .unwrap_or(ExitSearch::NoPortal)
    }
    /// [`Self::search_exit_portal`] over `side` (in place or parked). When
    /// `include_saved` is false, reads loaded chunks only and returns
    /// [`mod_api::PortalError::ChunksNotLoaded`] if any chunk in the search
    /// radius or around the found portal's rectangle is unloaded.
    pub(super) fn search_exit_portal_in(
        &self,
        side: &PortalSide<'_>,
        plan: &Plan,
        include_saved: bool,
    ) -> std::result::Result<ExitSearch, mod_api::PortalError> {
        let to_nether = plan.dim == Dim::Nether;
        let radius = if to_nether { 16 } else { 128 };
        let portals = self.portal_blocks_in(side, plan.approximate, radius, include_saved)?;
        let (min_section, max_section) = poi_sections(side.world.shape);
        let never = |&(x, z): &(i32, i32)| self.streaming.never_ready(&self.world, x, z);
        let never_loaded = |&(x, z): &(i32, i32)| self.streaming.never_loaded(&self.world, x, z);
        let unloaded = |chunk: &(i32, i32)| !side.world.chunks.contains_key(chunk);
        let mut left = std::borrow::Cow::Borrowed(&portals);
        loop {
            let Some(found) = closest_portal(
                &left,
                plan.approximate,
                to_nether,
                &side.border,
                min_section,
                max_section,
            ) else {
                return Ok(ExitSearch::NoPortal);
            };
            if include_saved {
                // `PoiManager.ensureLoadedAndValid` loads every chunk the search reads,
                // so `getBlockState(pos)` is the portal's block. Here the search also
                // reads saved chunks; until every chunk the rectangle can touch is in
                // the level the world answers air for the others, and the rectangle
                // would be clipped to the loaded part (`getLargestRectangleAround`).
                // Wait for all of them instead.
                let chunks = exit_rectangle_chunks(&portals, found);
                // Nobody can be sent a portal in such a chunk, and one that reaches into a chunk
                // that cannot be loaded cannot be measured: the next portal is theirs.
                if never(&(found.x >> 4, found.z >> 4)) || chunks.iter().any(never_loaded) {
                    left.to_mut().retain(|p| *p != found);
                    continue;
                }
                if chunks.iter().any(unloaded) {
                    return Ok(ExitSearch::Unloaded(found, chunks));
                }
            } else if !portal_rect_fits_i32(found) {
                return Err(mod_api::PortalError::ChunksNotLoaded);
            }
            let state = side.world.block(found.x, found.y, found.z);
            let x_axis = self.res.behaviours().portal_axis(state).unwrap_or(true);
            let mut missing_chunk = false;
            let rectangle = largest_rectangle_around(
                found,
                if x_axis { Axis::X } else { Axis::Z },
                21,
                Axis::Y,
                21,
                |p| {
                    if !include_saved && unloaded(&(p.x >> 4, p.z >> 4)) {
                        missing_chunk = true;
                        return false;
                    }
                    side.world.block(p.x, p.y, p.z) == state
                },
            );
            if missing_chunk {
                return Err(mod_api::PortalError::ChunksNotLoaded);
            }
            // Only the portal itself counts here: its frame may stand in such a chunk.
            if include_saved && rectangle_chunks(rectangle, x_axis).iter().any(never) {
                left.to_mut().retain(|p| *p != found);
                continue;
            }
            return Ok(ExitSearch::Found(found, rectangle));
        }
    }
    /// Build a nether exit portal in `plan.dim` (which must already be open,
    /// in place or parked) via `PortalForcer.createPortal`, and fire
    /// `portal_create`. Places no portal ticket.
    pub(super) fn create_exit_portal(&mut self, plan: &Plan) -> Option<FoundRectangle> {
        let target = plan.dim;
        // `PortalForcer.createPortal` caps the search at the destination
        // level's `getLogicalHeight` (its dimension type's `logical_height`),
        // which a data pack can give a different value than vanilla's.
        let logical = self.level_shapes.get(target.id()).logical_height;
        let border = self.border_bounds_of(target);
        let (approximate, x_axis) = (plan.approximate, plan.entry_x_axis);
        let switched = target != self.dim;
        let previous = self.dim;
        if switched {
            self.levels.parked_world(target)?;
            self.enter_level(target).ok()?;
        }
        let created = self.with_level(|b, level, ticks| {
            if level.debug && !level.client_side {
                return None;
            }
            b.create_portal(level, ticks, approximate, x_axis, &border, logical)
        });
        let _ = self.process_level_events();
        if switched {
            let _ = self.enter_level(previous);
        }
        let exit = created?;
        let corner = exit.min_corner;
        self.native_portal_create(target.id(), [corner.x, corner.y, corner.z]);
        Some(exit)
    }
    /// The exit portal of `plan` in the loaded dimension: the closest one
    /// within reach, else one built by `PortalForcer.createPortal`. A `Game`
    /// method keeps its name and signature (a mod point): this is
    /// [`Self::resolve_exit_portal`] for a caller that only needs the
    /// rectangle, and sees `None` while the exit is still loading.
    #[allow(dead_code)]
    pub(super) fn nether_exit_portal(&mut self, plan: &Plan) -> Option<FoundRectangle> {
        match self.resolve_exit_portal(plan) {
            Exit::Found(rectangle) => Some(rectangle),
            Exit::Waiting | Exit::Missing => None,
        }
    }
    /// `nether_exit_portal` with the answer: found, still loading, or
    /// impossible to build.
    pub(super) fn resolve_exit_portal(&mut self, plan: &Plan) -> Exit {
        match self.search_exit_portal(plan) {
            ExitSearch::Found(found, rectangle) => {
                // NetherPortalBlock.getExitPortal: the tickets go on the
                // chunks of the portal found. The exit can be far from
                // `plan.approximate`, so the arrival waits for the light of
                // the rectangle's own chunks, not only the approximate area.
                let state = self.world.block(found.x, found.y, found.z);
                let x_axis = self.res.behaviours().portal_axis(state).unwrap_or(true);
                let chunks = rectangle_chunks(rectangle, x_axis);
                for &chunk in &chunks {
                    self.place_portal_ticket(chunk);
                }
                if !chunks.iter().all(|&(x, z)| self.streaming.is_lit(x, z)) {
                    return Exit::Waiting;
                }
                return Exit::Found(rectangle);
            }
            ExitSearch::Unloaded(_, chunks) => {
                // `ensureLoadedAndValid`: these chunks are part of the search.
                // Their tickets keep the area loaded until the rectangle can
                // be read; the arrival waits for them.
                for chunk in chunks {
                    self.place_portal_ticket(chunk);
                }
                return Exit::Waiting;
            }
            ExitSearch::NoPortal => {}
        }
        let Some(exit) = self.create_exit_portal(plan) else {
            return Exit::Missing;
        };
        // A portal built for the entity: the ticket goes on the chunk it
        // arrives in (`TeleportTransition.PLACE_PORTAL_TICKET`).
        let (at, _) = self.arrival(plan, exit);
        self.place_portal_ticket(Self::chunk_of(at));
        Exit::Found(exit)
    }
    /// `ChunkPos.containing`: the chunk a position is in.
    pub(super) fn chunk_of(at: Vec3) -> (i32, i32) {
        ((at.x.floor() as i32) >> 4, (at.z.floor() as i32) >> 4)
    }
    /// `Entity.placePortalTicket`: a `TicketType.PORTAL` ticket of radius 3
    /// on `chunk` in the level in place, which keeps the area running for 300
    /// ticks with no player in it (the entity that just came through ticks
    /// there, and goes back through the portal when its cooldown ends).
    /// Only a server holds levels with tickets of their own.
    pub(super) fn place_portal_ticket(&mut self, chunk: (i32, i32)) {
        if !self.options.execution_role.is_client() {
            self.tickets.add_portal(chunk);
        }
    }

    /// `NetherPortalBlock.createDimensionTransition`: the arrival position
    /// and the yaw turned by.
    pub(super) fn arrival(&self, plan: &Plan, exit: FoundRectangle) -> (Vec3, f32) {
        let side = self.portal_side(self.dim).expect("active level is open");
        let (at, rotation, _) = self
            .arrival_in(&side, plan, exit, false)
            .expect("travel arrival ignores unloaded chunks");
        (at, rotation)
    }
    /// [`Self::arrival`] over `side` (in place or parked), returning the arrival
    /// position, yaw turn, and exit portal axis. When `loaded_only` is true, any
    /// unloaded chunk probed by `collision_free_position` returns
    /// [`mod_api::PortalError::ChunksNotLoaded`].
    pub(super) fn arrival_in(
        &self,
        side: &PortalSide<'_>,
        plan: &Plan,
        exit: FoundRectangle,
        loaded_only: bool,
    ) -> std::result::Result<(Vec3, f32, bool), mod_api::PortalError> {
        let b = self.res.behaviours();
        let corner = exit.min_corner;
        let exit_x_axis = b
            .portal_axis(side.world.block(corner.x, corner.y, corner.z))
            .unwrap_or(true);
        let (bottom, rotation) = exit_position(
            exit,
            exit_x_axis,
            plan.entry_x_axis,
            plan.offset,
            plan.width,
            plan.height,
        );
        let mut missing_chunk = false;
        let at = collision_free_position(bottom, plan.width, plan.height, &side.border, |p| {
            if loaded_only && !side.world.chunks.contains_key(&(p.x >> 4, p.z >> 4)) {
                missing_chunk = true;
                return None;
            }
            b.collision_shape(side.world.block(p.x, p.y, p.z))
                .map(|s| s.moved(Vec3::new(f64::from(p.x), f64::from(p.y), f64::from(p.z))))
        });
        if missing_chunk {
            return Err(mod_api::PortalError::ChunksNotLoaded);
        }
        Ok((at, rotation, exit_x_axis))
    }

    // ---- the player ----

    /// Whether the inventory key opens nothing: vanilla opens the screen,
    /// then `LocalPlayer.handlePortalTransitionEffect` closes it in the same
    /// tick while the player stands in a nether portal, so it is never drawn.
    /// The fading effect after leaving the portal closes nothing.
    pub(super) fn in_portal_transition(&self) -> bool {
        self.portals.client_was_inside
    }

    /// The same on a server's client: `Entity.canUsePortal` (alive, not a
    /// passenger), then only the client's `setAsInsidePortal`, which drives
    /// the confusion effect (`client_portal_effect`). On a server's client
    /// `portals.player` holds only the LocalPlayer's `portalCooldown`.
    pub(super) fn client_inside_nether_portal(&mut self) {
        if !self.player_can_use_portal() {
            return;
        }
        if self.portals.player.cooldown > 0 {
            self.portals.player.cooldown = PLAYER_DELAY;
        } else {
            self.portals.client_inside = true;
        }
    }
    /// Where to wait for the destination of `plan` to load, once its level
    /// is open: the portal its points of interest lead to, or the
    /// approximate exit.
    pub(super) fn arrival_centre(&self, plan: &Plan) -> Vec3 {
        let to_nether = plan.dim == Dim::Nether;
        let portals = self.portal_blocks(plan.approximate, if to_nether { 16 } else { 128 });
        let (min_section, max_section) = poi_sections(self.world.shape);
        let border = self.border_bounds();
        let found = closest_portal(
            &portals,
            plan.approximate,
            to_nether,
            &border,
            min_section,
            max_section,
        );
        let centre = found.unwrap_or(plan.approximate);
        Vec3::new(
            f64::from(centre.x) + 0.5,
            f64::from(centre.y),
            f64::from(centre.z) + 0.5,
        )
    }
    /// `LocalPlayer.handlePortalTransitionEffect`: whether the confusion
    /// effect grows this tick. Entering a portal closes the screen only when
    /// it does not allow it (`Screen.isAllowedInPortal`), and plays
    /// `block.portal.trigger` when the effect starts from nothing.
    pub(super) fn client_portal_effect(&mut self) -> bool {
        let inside = std::mem::take(&mut self.portals.client_inside);
        self.portals.client_was_inside = inside;
        if !inside {
            return false;
        }
        // No screen at all (`screen() == null`) is nothing to close.
        if self.screen != Screen::Playing && !self.screen.allowed_in_portal() {
            if matches!(self.screen, Screen::Creative | Screen::Inventory) {
                self.close_container();
                self.carried = None;
            }
            self.set_screen(Screen::Playing);
            self.capture(true);
        }
        if self.screen_fx.portal == 0.0 {
            let pitch = self.world.random.next_float() * 0.4 + 0.8;
            self.audio
                .play("minecraft:block.portal.trigger", None, 0.25, pitch);
        }
        true
    }

    /// PortalShape: an obsidian frame around 2..=21 by 3..=21 empty blocks.
    pub(super) fn portal_shape(
        &self,
        start: [i32; 3],
        x_axis: bool,
    ) -> Option<([i32; 3], i32, i32)> {
        let name = |p: [i32; 3]| {
            self.res
                .facts()
                .get(self.world.block(p[0], p[1], p[2]))
                .name
                .clone()
        };
        let empty = |p: [i32; 3]| {
            let n = name(p);
            matches!(
                &*n,
                "minecraft:air"
                    | "minecraft:cave_air"
                    | "minecraft:fire"
                    | "minecraft:soul_fire"
                    | "minecraft:nether_portal"
            )
        };
        let frame = |p: [i32; 3]| &*name(p) == "minecraft:obsidian";
        // findEmptyPortalShape requires numPortalBlocks == 0: a partly
        // filled frame is not a candidate for fire lighting.
        let is_portal = |p: [i32; 3]| &*name(p) == "minecraft:nether_portal";
        let d = if x_axis { [1, 0, 0] } else { [0, 0, 1] };
        let mut bottom = start;
        let mut n = 0;
        while empty([bottom[0], bottom[1] - 1, bottom[2]]) && n < 21 {
            bottom[1] -= 1;
            n += 1;
        }
        if !frame([bottom[0], bottom[1] - 1, bottom[2]]) {
            return None;
        }
        let mut left = bottom;
        n = 0;
        while empty([left[0] - d[0], left[1], left[2] - d[2]]) && n < 21 {
            left = [left[0] - d[0], left[1], left[2] - d[2]];
            n += 1;
        }
        if !frame([left[0] - d[0], left[1], left[2] - d[2]]) {
            return None;
        }
        let mut width = 0;
        while width <= 21 {
            let p = [left[0] + d[0] * width, left[1], left[2] + d[2] * width];
            if !empty(p) || !frame([p[0], p[1] - 1, p[2]]) {
                break;
            }
            width += 1;
        }
        if !(2..=21).contains(&width)
            || !frame([left[0] + d[0] * width, left[1], left[2] + d[2] * width])
        {
            return None;
        }
        let mut height = 0;
        let mut portal_blocks = 0;
        'rows: while height <= 21 {
            let y = left[1] + height;
            if !frame([left[0] - d[0], y, left[2] - d[2]])
                || !frame([left[0] + d[0] * width, y, left[2] + d[2] * width])
            {
                break;
            }
            for i in 0..width {
                let q = [left[0] + d[0] * i, y, left[2] + d[2] * i];
                if !empty(q) {
                    break 'rows;
                }
                if is_portal(q) {
                    portal_blocks += 1;
                }
            }
            height += 1;
        }
        let top_ok =
            (0..width).all(|i| frame([left[0] + d[0] * i, left[1] + height, left[2] + d[2] * i]));
        ((3..=21).contains(&height) && top_ok && portal_blocks == 0)
            .then_some((left, width, height))
    }
    /// BaseFireBlock.onPlace: lighting fire inside a frame creates a portal,
    /// only in the Overworld and the Nether (`inPortalDimension`).
    pub(super) fn try_light_portal(&mut self, at: [i32; 3]) -> Result<bool> {
        if !matches!(self.dim, Dim::Overworld | Dim::Nether) {
            return Ok(false);
        }
        for x_axis in [true, false] {
            if let Some((origin, width, height)) = self.portal_shape(at, x_axis) {
                let d = if x_axis { [1, 0, 0] } else { [0, 0, 1] };
                let registry = &self.pack.assets.registry;
                let Some(default) = registry.default_state("minecraft:nether_portal") else {
                    return Ok(false);
                };
                let mut portal = registry.state(default).cloned().ok_or("portal state")?;
                portal
                    .properties
                    .insert("axis".into(), if x_axis { "x" } else { "z" }.into());
                let id = registry.resolve(&portal).unwrap_or(default);
                // PortalShape.createPortalBlocks uses BlockPos.betweenClosed:
                // X varies fastest, then Y, then Z.
                let first = BlockPos::new(origin[0], origin[1], origin[2]);
                let last = BlockPos::new(
                    origin[0] + d[0] * (width - 1),
                    origin[1] + height - 1,
                    origin[2] + d[2] * (width - 1),
                );
                for pos in BlockPos::between_closed(first, last).expect("portal size is bounded") {
                    self.level_set_with_flags(
                        [pos.x, pos.y, pos.z],
                        id,
                        level_flags::UPDATE_CLIENTS | level_flags::UPDATE_KNOWN_SHAPE,
                    )?;
                }
                return Ok(true);
            }
        }
        Ok(false)
    }
}

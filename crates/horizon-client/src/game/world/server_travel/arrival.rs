// Server trip arrival, vehicle transfer arrival, and queued cross-level teleports.
impl Game<'_> {
    /// The trips into the level in place whose destination has loaded
    /// around their target: the exit (the Nether portal found or built, the
    /// End platform, the Overworld's spawn column) and the teleport there.
    fn arrive_server_trips(&mut self) {
        self.adopt_gateway_trips();
        self.follow_command_arrivals();
        let mut k = 0;
        while k < self.server_trips.len() {
            let trip = &self.server_trips[k];
            let Some(host) = self.lan.as_ref() else {
                return;
            };
            let Some(i) = host.hub.guests.iter().position(|g| g.conn == trip.conn) else {
                // They left on the way.
                self.server_trips.remove(k);
                continue;
            };
            // The world spawn is the border-adjusted one of the level in place
            // (`Level.getWorldBorderAdjustedRespawnData`).
            let target = if trip.world_spawn {
                let [x, y, z] = self.world_spawn_position();
                Vec3::new(x, y, z)
            } else {
                trip.target
            };
            let (cx, cz) = (
                (target.x.floor() as i32) >> 4,
                (target.z.floor() as i32) >> 4,
            );
            if trip.holds_movement() {
                self.lan.as_mut().unwrap().hub.guests.update(i, |g| {
                    g.landing = true;
                    g.tp_held = true;
                });
            }
            let ground = self.ground_ready((cx, cz), 2);
            if trip.dim != self.dim
                || matches!(ground, Ok(false))
                || trip
                    .gateway
                    .and_then(GatewayJob::source_chunk)
                    .is_some_and(|c| {
                        self.foreign_chunk_owner(self.dim, c).is_none()
                            && !self.world.chunks.contains_key(&c)
                    })
                || self.spectator_waits(trip)
            {
                k += 1;
                continue;
            }
            let mut trip = self.server_trips.remove(k);
            // A respawn or the way out of the End still chooses its place, and a spectator
            // taken along is where the traveller landed.
            let chooses = trip.world_spawn
                || trip.respawn.is_some()
                || trip.with.is_some() && !trip.placed
                || trip.end && trip.dim != Dim::End;
            if let Err(SpawnChunkFailed(chunk)) = ground
                && !chooses
            {
                // Once: a failure is forgotten when nobody asks for the chunk any more, and two
                // such exits would take turns.
                let exit = trip.plan.filter(|_| !trip.placed && !trip.past_failure);
                let builds = !self.lan.as_ref().unwrap().hub.guests[i].spectator();
                if let Some(at) = exit.and_then(|plan| self.exit_past(&plan, chunk, builds)) {
                    // Their own view loads the place.
                    let host = self.lan.as_mut().unwrap();
                    (host.hub.guests).update(i, |g| g.position = [at.x, at.y, at.z]);
                    (trip.target, trip.past_failure) = (at, true);
                    self.server_trips.insert(k, trip);
                    k += 1;
                } else {
                    self.end_trip_without_ground(&trip, chunk);
                }
                continue;
            }
            if trip.placed {
                self.tell_mods_changed_dimension(trip.conn, trip.left, trip.dim);
                continue;
            }
            // A portal's trip (`start_server_trip`): its client waits to land.
            let portal = trip.end || trip.plan.is_some();
            self.resolve_arrivals();
            let Some(host) = self.lan.as_ref() else {
                return;
            };
            let yaw = host.hub.guests[i].yaw;
            let (position, yaw) = if let Some(with) = trip.with {
                let (at, yaw, pitch) = self.spectator_landing(with, trip.target, yaw);
                if let Some(pitch) = pitch
                    && let Some(host) = self.lan.as_mut()
                {
                    host.hub.guests.update(i, |guest| guest.pitch = pitch);
                }
                (at, yaw)
            } else if let Some(config) = trip.respawn {
                let (conn, consume) = (trip.conn, trip.consume);
                // A point whose chunk cannot be generated is gone, like its block.
                let found = (!self.respawn_point_fails(config))
                    .then(|| self.as_guest(conn, |g| g.resolve_server_respawn(config, consume)))
                    .flatten();
                match found {
                    Some(Some((at, yaw, pitch))) => {
                        if let Some(host) = self.lan.as_mut() {
                            host.hub.guests.update(i, |guest| guest.pitch = pitch);
                        }
                        (at, yaw)
                    }
                    _ => {
                        // TeleportTransition.missingRespawnBlock: the respawn
                        // data's angles, which ServerPlayer.teleport sets whole;
                        // the world-spawn trip below keeps them.
                        let [spawn_yaw, spawn_pitch] = self.level.world_spawn_angle;
                        if let Some(host) = self.lan.as_mut() {
                            host.hub.missing_respawn_block(trip.conn);
                            host.hub
                                .guests
                                .update(i, |g| (g.yaw, g.pitch) = (spawn_yaw, spawn_pitch));
                        }
                        if self
                            .lan
                            .as_ref()
                            .is_some_and(|h| h.hub.guests[i].credits_pending)
                        {
                            // No provisional level change: a missing point still
                            // gets one credits respawn at the world spawn.
                            self.start_server_trip(trip.conn, Dim::Overworld, None, true);
                        } else {
                            self.respawn_at_world_spawn(trip.conn, Some(config));
                        }
                        // The move to the world spawn ends the player's move
                        // from the level they left.
                        if let Some(left) = trip.left
                            && let Some(t) = self.server_trips.iter_mut().find(|t| t.is(trip.conn))
                        {
                            t.left = Some(left);
                        }
                        continue;
                    }
                }
            } else if trip.world_spawn {
                // PlayerSpawnFinder.findSpawn around the world spawn, whose
                // respawn data's angle is where the player faces.
                let suggestion = [target.x, target.y, target.z].map(|v| v.floor() as i32);
                let spawn_angle = self.level.world_spawn_angle;
                if let Some(host) = self.lan.as_mut() {
                    host.hub.guests.update(i, |g| g.pitch = spawn_angle[1]);
                }
                match self.search_spawn(suggestion, &mut trip.finder) {
                    // The respawn already put the player on this column:
                    // vanilla teleports once, so no second move.
                    Ok(at)
                        if self.lan.as_ref().is_some_and(|host| {
                            host.hub.guests[i].position == [at.x, at.y, at.z]
                        }) =>
                    {
                        self.tell_mods_changed_dimension(trip.conn, trip.left, trip.dim);
                        // PlayerRespawnPositionEvent: the column is the point.
                        let pitch = self.lan.as_ref().map_or(0.0, |h| h.hub.guests[i].pitch);
                        let found = Respawn {
                            dim: trip.dim,
                            at,
                            yaw,
                            pitch,
                        };
                        let moved = (!trip.past_failure)
                            .then(|| self.respawn_position(trip.conn, found, trip.missing));
                        if let Some(d) = moved.flatten() {
                            self.apply_respawn_copy(trip.conn, &d, trip.missing);
                            if d.moved && d.to.dim != trip.dim {
                                self.respawn_into_other_level(trip.conn, d.to);
                            } else if d.moved
                                && let Some(host) = self.lan.as_mut()
                            {
                                host.hub.guests.update(i, |g| {
                                    (g.yaw, g.pitch) = (d.to.yaw, d.to.pitch);
                                    g.new_body(true);
                                });
                                host.hub
                                    .teleport(i, Some([d.to.at.x, d.to.at.y, d.to.at.z]));
                            }
                        }
                        continue;
                    }
                    Ok(at) => (at, spawn_angle[0]),
                    Err(SpawnWait::Failed(chunk)) => {
                        self.refuse_without_ground(trip.conn, chunk);
                        continue;
                    }
                    Err(SpawnWait::Loading(chunk)) => {
                        self.spawn_wait.push((trip.dim, chunk));
                        self.server_trips.insert(k, trip);
                        k += 1;
                        continue;
                    }
                }
            } else if let Some(job) = trip.gateway {
                match self.resolve_gateway(job, trip.target) {
                    Ok(Some(at)) => (at, yaw),
                    // The exit search waits for a candidate chunk to load.
                    Ok(None) => {
                        self.server_trips.insert(k, trip);
                        k += 1;
                        continue;
                    }
                    Err(e) => {
                        // Keep waiting held rather than landing the player at
                        // the trip's target: for a jump still searching that is
                        // the tentative spot, which may be empty void.
                        if !trip.gateway_warned {
                            trip.gateway_warned = true;
                            log::warn!("End gateway exit: {e}");
                        }
                        self.server_trips.insert(k, trip);
                        k += 1;
                        continue;
                    }
                }
            } else if trip.end {
                let own_point = !self.rides_out_of_the_end(trip.conn, trip.vehicle);
                let guest_arrival = self.as_guest(trip.conn, |g| {
                    end_arrival_transition(g, trip.target, &mut trip.finder, own_point)
                });
                let arrival = match guest_arrival {
                    Some(arrival) => arrival,
                    None => end_arrival_transition(self, trip.target, &mut trip.finder, own_point),
                };
                match arrival {
                    Ok(Some(arrival)) => {
                        if arrival.missing_respawn_block
                            && let Some(host) = self.lan.as_mut()
                        {
                            // TeleportTransition.missingRespawnBlock, sent by
                            // ServerPlayer.teleport before the move: the
                            // client says "You have no home bed or charged
                            // anchor".
                            host.hub.missing_respawn_block(trip.conn);
                        }
                        // ServerPlayer.teleport sets the transition's whole
                        // rotation: a bed's or anchor's level pitch.
                        if let Some(pitch) = arrival.pitch
                            && let Some(host) = self.lan.as_mut()
                        {
                            host.hub.guests.update(i, |g| g.pitch = pitch);
                        }
                        // EndPortalBlock.getPortalDestination: PLACE_PORTAL_TICKET.
                        self.place_portal_ticket(Self::chunk_of(arrival.at));
                        (arrival.at, arrival.yaw.unwrap_or(yaw))
                    }
                    Ok(None) => {
                        self.server_trips.insert(k, trip);
                        k += 1;
                        continue;
                    }
                    Err(e) => {
                        if let Some(&SpawnChunkFailed(chunk)) = e.downcast_ref() {
                            self.refuse_without_ground(trip.conn, chunk);
                            continue;
                        }
                        log::error!("End arrival: {e}");
                        (trip.target, yaw)
                    }
                }
            } else {
                let plan = trip.plan;
                match plan.map(|plan| (plan, self.resolve_exit_portal(&plan))) {
                    Some((plan, Exit::Found(exit))) => {
                        let (at, rotation) = self.arrival(&plan, exit);
                        (at, yaw + rotation)
                    }
                    Some((_, Exit::Waiting)) => {
                        // The exit portal's chunk is still loading: its ticket
                        // is placed; land once it is there.
                        self.server_trips.insert(k, trip);
                        k += 1;
                        continue;
                    }
                    _ => (trip.target, yaw),
                }
            };
            if let Err(SpawnChunkFailed(chunk)) = self.ground_ready(Self::chunk_of(position), 0) {
                self.end_trip_without_ground(&trip, chunk);
                continue;
            }
            // PlayerRespawnPositionEvent: a deferred respawn's point is found.
            let mut pitch = None;
            // A trip sent here past a failure is no respawn, and a mod that moves it to such a
            // place again would do so for good.
            let respawns = (trip.respawn.is_some() || trip.world_spawn) && !trip.past_failure;
            let (position, yaw) = if respawns {
                let pitch_now = self.lan.as_ref().map_or(0.0, |h| h.hub.guests[i].pitch);
                let found = Respawn {
                    dim: trip.dim,
                    at: position,
                    yaw,
                    pitch: pitch_now,
                };
                match self.respawn_position(trip.conn, found, trip.missing) {
                    Some(d) => {
                        self.apply_respawn_copy(trip.conn, &d, trip.missing);
                        if d.to.dim != trip.dim {
                            self.tell_mods_changed_dimension(trip.conn, trip.left, trip.dim);
                            self.respawn_into_other_level(trip.conn, d.to);
                            continue;
                        }
                        pitch = Some(d.to.pitch);
                        (d.to.at, d.to.yaw)
                    }
                    None => (position, yaw),
                }
            } else {
                (position, yaw)
            };
            // The vehicle the player rode comes with it, and waits for it
            // where it arrives (`Entity.teleportCrossDimension` carries the
            // passengers).
            if let Some(vehicle) = trip.vehicle {
                self.arrive_vehicle(trip.source, vehicle, position, yaw);
            }
            // Player.getDimensionChangingDelay.
            let Some(host) = self.lan.as_mut() else {
                return;
            };
            // A spectator taken along used no portal itself.
            if !trip.hold && trip.with.is_none() {
                host.play.entry(trip.conn).or_default().portal.cooldown = 10;
            }
            let (uuid, name) = {
                let g = &host.hub.guests[i];
                (g.uuid, g.name.clone())
            };
            let origin = trip.origin;
            host.hub.guests.update(i, |g| {
                g.yaw = yaw;
                if let Some(pitch) = pitch {
                    g.pitch = pitch;
                }
                // A new body at the exit: no fall distance or motion carried over,
                // but the player's attributes (ServerPlayer.teleport keeps the entity).
                if !trip.hold {
                    g.new_body(true);
                }
            });
            let at = [position.x, position.y, position.z];
            if host.hub.guests[i].credits_pending {
                // PlayerList.respawn: the first position is absolute, directly
                // after Respawn. No TeleportTransition.PLAY_PORTAL_SOUND.
                let rotation = [yaw, host.hub.guests[i].pitch];
                let defer = self.defers_command_tree();
                let ctx = server_ctx!(self);
                if let Some(host) = self.lan.as_mut() {
                    host.hub.respawn_with(i, at, Some(rotation), &ctx, !defer);
                }
                if defer {
                    self.send_tree_with_fresh_nodes(trip.conn);
                }
            } else if portal {
                host.hub.land(i, at);
            } else {
                host.hub.teleport(i, Some(at));
            }
            // PlayerTeleportEvent's cause for a portal or a gateway; a respawn, a command
            // teleport and the credits are not these.
            if let Some(cause) = trip.cause {
                self.native_player_teleport_cause(mod_api::__private::PlayerTeleportCauseCall {
                    player: uuid,
                    name: &name,
                    from: origin,
                    to: at,
                    dimension: trip.dim.id(),
                    cause,
                });
            }
            self.tell_mods_changed_dimension(trip.conn, trip.left, trip.dim);
        }
        self.release_held_arrivals();
    }

    /// A rider who logs out during the trip: vanilla's teleport has ended by then, so the vehicle goes to where
    /// they are saved and leaves with them, not back to waiting in the portal. Another rider's trip still takes it.
    pub(in crate::game) fn finish_vehicle_trip(
        &mut self,
        guest: &horizon_client::lan::guest::Guest,
        vehicle: u32,
    ) {
        let Some(&Trip { source, dim, .. }) =
            (self.server_trips.iter()).find(|t| t.conn == guest.conn && t.vehicle == Some(vehicle))
        else {
            return;
        };
        let back = self.dim;
        if let Err(e) = self.enter_level(dim) {
            log::error!("could not open {}: {e}", dim.id());
            return;
        }
        let root = self.parked_vehicle_root(source, vehicle);
        let shared = self
            .lan
            .iter()
            .flat_map(|host| host.hub.guests.iter())
            .any(|g| {
                g.vehicle
                    .is_some_and(|mount| self.parked_vehicle_root(source, mount) == root)
            });
        if !shared {
            let [x, y, z] = guest.position;
            self.arrive_vehicle(source, vehicle, Vec3::new(x, y, z), guest.yaw);
        }
        if let Err(e) = self.enter_level(back) {
            log::error!("could not reopen {}: {e}", back.id());
        }
    }

    /// Where a Nether portal's trip goes on whose exit is in the failed `chunk`: the next portal in
    /// reach, else where a new one is built. None when that cannot be loaded either, or for a
    /// spectator, who `builds` none.
    fn exit_past(&mut self, plan: &Plan, chunk: (i32, i32), builds: bool) -> Option<Vec3> {
        let at = match self.search_exit_portal(plan) {
            ExitSearch::Found(at, _) | ExitSearch::Unloaded(at, _) => at,
            ExitSearch::NoPortal if builds => plan.approximate,
            ExitSearch::NoPortal => return None,
        };
        let at = Vec3::new(
            f64::from(at.x) + 0.5,
            f64::from(at.y),
            f64::from(at.z) + 0.5,
        );
        let next = Self::chunk_of(at);
        (next != chunk && !self.streaming.never_ready(&self.world, next.0, next.1)).then_some(at)
    }

    /// A trip to a place in a chunk that cannot be generated ends at the world spawn, and the player
    /// is told why. They would be saved at that place and could not join again. From the world spawn
    /// itself there is no other way than to send them away.
    fn end_trip_without_ground(&mut self, trip: &Trip, chunk: (i32, i32)) {
        let host = self.lan.as_ref();
        let credits = host.and_then(|host| host.hub.guest(trip.conn));
        // A level reset looks for its spawn before there is one to send them to.
        let nowhere = trip.world_spawn || self.border_adjusted_world_spawn().is_none();
        if nowhere || credits.is_none_or(|g| g.credits_pending) {
            self.refuse_without_ground(trip.conn, chunk);
            return;
        }
        let reason = super::initial_spawn::failed_spawn_chunk(chunk);
        log::error!("{}", reason.plain());
        if let Some(host) = self.lan.as_ref() {
            let content = horizon_client::lan::data::component_nbt(&reason.component());
            let overlay = false;
            let line = C::SystemChat(play::SystemChat { content, overlay });
            host.hub.send_to(trip.conn, &line);
        }
        self.respawn_at_world_spawn(trip.conn, None);
        if let Some(t) = self.server_trips.iter_mut().find(|t| t.is(trip.conn)) {
            t.left = trip.left.or(t.left);
            t.past_failure = true;
        }
    }

    /// The vehicle the player rode arrives with it, at the point the player
    /// arrives: it keeps its entity id, so the ride is never broken
    /// (`Entity.teleportCrossDimension` recreates the vehicle in the other
    /// dimension, and its passengers ride it again).
    pub(in crate::game) fn arrive_vehicle(&mut self, source: Dim, id: u32, at: Vec3, yaw: f32) {
        let Some(id) = self.parked_vehicle_root(source, id) else {
            return;
        };
        let motion = self
            .portals
            .carried_motion
            .remove(&id)
            .unwrap_or(Vec3::ZERO);
        let carried = self.portals.carried_cooldown.remove(&id);
        let Some(parked) = self.levels.parked_mut(source) else {
            return;
        };
        let before = parked
            .boats
            .iter()
            .find(|body| body.id == id)
            .map(|body| (body.position, [body.yaw, 0.0]))
            .or_else(|| {
                parked
                    .carts
                    .iter()
                    .find(|body| body.id == id)
                    .map(|body| (body.position, [body.yaw, 0.0]))
            })
            .or_else(|| {
                parked
                    .mobs
                    .iter()
                    .find(|body| body.id == id)
                    .map(|body| (body.position, [body.yaw, body.head_pitch]))
            });
        let Some((from, rotation)) = before else {
            return;
        };
        // Keep the root out of both levels until its passengers have been
        // admitted: teleportCrossDimension copies passengers before the root.
        let vehicle = if let Some(body) = take_vehicle(&mut parked.boats, id, at, yaw, motion) {
            OffLevel::Boat(body)
        } else if let Some(body) = take_vehicle(&mut parked.carts, id, at, yaw, motion) {
            OffLevel::Cart(body)
        } else if let Some(body) = take_vehicle(&mut parked.mobs, id, at, yaw, motion) {
            OffLevel::Mob(body)
        } else {
            return;
        };
        let left = parked
            .portals
            .entities
            .remove(&id)
            .map_or(0, |state| state.cooldown);
        // All object-owned metadata moves, including rejected intermediate bodies;
        // ordinary destination queries still expose only admitted objects.
        for mut mob in self.move_entity_memory(source, id) {
            mob.position = super::vehicle_teleport::passenger_destination(from, at, mob.position);
            mob.previous = mob.position;
            let [turned_yaw, pitch] = super::vehicle_teleport::passenger_rotation(
                rotation,
                [yaw, rotation[1]],
                [mob.yaw, mob.head_pitch],
            );
            mob.yaw = turned_yaw;
            mob.previous_yaw = turned_yaw;
            mob.body_yaw = turned_yaw;
            mob.head_yaw = turned_yaw;
            mob.head_pitch = pitch;
            mob.previous_head_pitch = pitch;
            self.admit_transferred_object(OffLevel::Mob(mob));
        }
        self.admit_transferred_object(vehicle);
        // The source may have ticked while the player's destination was loading.
        self.portals.level.entities.entry(id).or_default().cooldown = carried.unwrap_or(left);
    }

    /// Tells the mods of the teleports a command made inside a level, with
    /// each player's state swapped in: where the move has reached the hub.
    pub(super) fn flush_teleport_notes(&mut self) {
        for note in std::mem::take(&mut self.teleport_notes) {
            let TeleportNote {
                conn,
                uuid,
                name,
                from,
                to,
                dimension,
            } = note;
            // In place when it is their turn already (as_guest finds them swapped in).
            if self.lan_acting == Some(conn) {
                self.teleported_because(uuid, &name, from, to, &dimension, "command");
            } else {
                self.as_guest(conn, |g| {
                    g.teleported_because(uuid, &name, from, to, &dimension, "command");
                });
            }
        }
    }

    /// The players the command just run sends to another level
    /// (`ServerPlayer.teleport` from TeleportCommand): a Respawn packet
    /// keeping all data and the teleport, with no portal sound. The server
    /// leaves the body alone until the level has loaded around it.
    pub(super) fn run_level_teleports(&mut self) {
        if self.lan.is_none() {
            return;
        }
        for t in std::mem::take(&mut self.level_teleports) {
            let Some(host) = self.lan.as_mut() else {
                return;
            };
            let Some(i) = host.hub.guests.iter().position(|g| g.conn == t.conn) else {
                // A player a region holds (a native mod's teleport of them, run here): their region moves them,
                // as it does for a command's teleport (`teleport_player_task`), with no region brought home.
                let away = host
                    .hub
                    .lan
                    .shared
                    .roster_others(|c| host.hub.guest(c).is_some())
                    .into_iter()
                    .find(|e| e.conn == t.conn);
                if let Some(e) = away {
                    let (uuid, arrival) = (
                        e.uuid,
                        super::region_tasks::Arrival {
                            dim: t.dim,
                            position: t.at,
                            rotation: t.rotation,
                            keep_motion: false,
                        },
                    );
                    self.regions.tasks.entity(
                        uuid,
                        move |owner| owner.teleport_player_task(uuid, arrival),
                        None,
                        self.regions.abandoned.as_deref(),
                    );
                    continue;
                }
                log::warn!(
                    "dropped a teleport to {} for connection {}: no player in the server hub",
                    t.dim.id(),
                    t.conn
                );
                continue;
            };
            // Hidden virtual operators stay pinned to the server hub and never enter server_trips or
            // region handoffs; update their position/dimension locally instead.
            if host.hub.guests[i].is_virtual_operator() {
                let old_dim = Dim::from_name(host.hub.guests[i].dimension);
                let dim_changed = old_dim != t.dim;
                host.hub.guests.update(i, |g| {
                    g.position = t.at;
                    g.last_reported.0 = t.at;
                    if let Some([yaw, pitch]) = t.rotation {
                        g.yaw = yaw;
                        g.pitch = pitch;
                    }
                    if let Some(motion) = g.motion.as_deref_mut() {
                        motion.position = Vec3::new(t.at[0], t.at[1], t.at[2]);
                    }
                    g.dimension = t.dim.id().into();
                });
                if dim_changed {
                    host.hub.close_container(t.conn);
                    let prev = self.dim;
                    if prev != t.dim
                        && let Err(e) = self.enter_level(t.dim)
                    {
                        log::error!("could not open {}: {e}", t.dim.id());
                        continue;
                    }
                    self.tell_mods_changed_dimension(t.conn, Some(old_dim), t.dim);
                    if prev != t.dim {
                        let _ = self.enter_level(prev);
                    }
                }
                continue;
            }
            // A region's game holds one level: its player goes where the teleport puts them by the same hand-off
            // as a command's teleport (`teleport_player_task`), to the region that owns the place or the server
            // thread, with no region brought home.
            if self.regions.link.is_some() {
                let uuid = host.hub.guests[i].uuid;
                self.teleport_player_task(
                    uuid,
                    super::region_tasks::Arrival {
                        dim: t.dim,
                        position: t.at,
                        rotation: t.rotation,
                        keep_motion: false,
                    },
                );
                continue;
            }
            // The level in place comes back once the move is made; `source` is
            // the level the player leaves, their own for a pearl's owner.
            let place = self.dim;
            let source = t.from.unwrap_or(place);
            // ServerPlayer.teleportTo wakes a sleeper before the move, in the
            // level they leave (`stopSleepInBed(true, true)`): their own sleep
            // counter stays 0 and their client fades from the animate packet
            // `Hub::wake` sends, so a command into another level wakes them too.
            if host.hub.guests[i].bed.is_some() {
                self.wake_guest(i, true, true);
            }
            if let Err(e) = self.enter_level(t.dim) {
                log::error!("could not open {}: {e}", t.dim.id());
                continue;
            }
            let Some(host) = self.lan.as_mut() else {
                return;
            };
            // The wake and the level opening run mod listeners, and one may
            // have removed a guest (`player.remove_fake`): this connection's
            // index is found again, and a connection that left has nothing
            // left to move.
            let Some(i) = host.hub.guests.iter().position(|g| g.conn == t.conn) else {
                if let Err(e) = self.enter_level(source) {
                    log::error!("could not reopen {}: {e}", source.id());
                }
                continue;
            };
            let (uuid, name) = (host.hub.guests[i].uuid, host.hub.guests[i].name.clone());
            let (yaw, pitch, origin, passenger_body) = host.hub.guests.update(i, |g| {
                let [yaw, pitch] = t.rotation.unwrap_or([g.yaw, g.pitch]);
                let origin = g.position;
                // A new body there: no fall distance or motion carried over, but
                // the player's attributes (ServerPlayer.teleport keeps the entity).
                let passenger_body = if t.vehicle.is_some() {
                    g.motion.take()
                } else {
                    g.new_body(true);
                    None
                };
                (yaw, pitch, origin, passenger_body)
            });
            let cooldown = host.play.get(&t.conn).map_or(0, |p| p.portal.cooldown);
            let defer = self.defers_command_tree();
            let ctx = server_ctx!(self);
            if let Some(host) = self.lan.as_mut() {
                host.hub.change_level_with(
                    i,
                    t.at,
                    yaw,
                    Some(pitch),
                    false,
                    cooldown,
                    &ctx,
                    !defer,
                );
                host.hub.guests.update(i, |g| {
                    g.vehicle = t.vehicle;
                    if let Some(mut body) = passenger_body {
                        body.position = Vec3::new(t.at[0], t.at[1], t.at[2]);
                        g.motion = Some(body);
                    }
                });
            }
            // A deferred tree: the permission nodes are asked with the player in the new level,
            // then its tree is sent.
            if defer {
                self.send_tree_with_fresh_nodes(t.conn);
            }
            self.bind_player_attachments(t.conn, false);
            self.as_guest(t.conn, |g| {
                g.trigger_dimension(source, t.dim, origin);
                // ServerPlayer.teleport: stopUsingItem after the dimension change
                // triggers (the portal path does the same).
                g.stop_active_item_use();
                // The mods hear the teleport into another level, with the
                // player's state swapped in.
                // Only a pearl's owner leaves a level that is not the one in place.
                let cause = if t.from.is_some() {
                    "ender_pearl"
                } else {
                    "command"
                };
                g.teleported_because(uuid, &name, origin, t.at, t.dim.id(), cause);
                // A pearl hurts its owner after the move, in the level arrived
                // in (`ThrownEnderpearl.onHit` hurts the returned player).
                if let Some((damage_type, amount)) = t.hurt {
                    g.hurt_player_by(damage_type, amount);
                }
            });
            self.server_trips.retain(|trip| !trip.is(t.conn));
            self.server_trips.push(Trip {
                conn: t.conn,
                dim: t.dim,
                source,
                target: Vec3::new(t.at[0], t.at[1], t.at[2]),
                end: false,
                plan: None,
                // A command teleports the player alone: it is not a
                // passenger any more (`ServerPlayer.teleport`).
                vehicle: None,
                gateway: None,
                respawn: None,
                consume: false,
                world_spawn: false,
                missing: None,
                finder: None,
                placed: true,
                // The body does not tick until arrival. Letting it leave the destination before
                // its chunks load can strand this trip and freeze its damage cooldown indefinitely.
                hold: true,
                left: Some(source),
                origin,
                cause: None,
                with: None,
                gateway_warned: false,
                past_failure: false,
            });
            if let Err(e) = self.enter_level(place) {
                log::error!("could not reopen {}: {e}", place.id());
                continue;
            }
            // ServerPlayer.teleport: the spectators watching through the player come along, to
            // the same point with the rotation the command sets.
            let own = self
                .lan
                .as_ref()
                .and_then(|host| host.hub.guests.iter().find(|g| g.conn == t.conn))
                .map(|g| g.entity_id);
            if let Some(own) = own {
                let along = Along {
                    to: t.dim,
                    at: Some(t.at),
                    rotation: t.rotation,
                    portal: None,
                };
                self.teleport_spectators(own, &along);
            }
        }
    }

    /// `native_player_changed_dimension` for a guest who has ended a move
    /// from the level `left` to the one in place, `to`, with their state
    /// swapped in so that the helpers reach them. Nothing is heard when they
    /// did not leave a level, or ended where they started.
    pub(super) fn tell_mods_changed_dimension(&mut self, conn: u32, left: Option<Dim>, to: Dim) {
        let Some(from) = left.filter(|from| *from != to) else {
            return;
        };
        let Some((uuid, name)) = self
            .lan
            .as_ref()
            .and_then(|host| host.hub.guest(conn))
            .map(|g| (g.uuid, g.name.clone()))
        else {
            return;
        };
        self.as_guest(conn, |g| {
            g.native_player_changed_dimension(uuid, &name, from.id(), to.id());
        });
    }
}

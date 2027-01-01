// Starting dimension trips, respawn trips, world-spawn trips, and End gateway trips.
impl Game<'_> {
    /// The player moves to `target`'s level (opened if nobody was there)
    /// and is told it is there, at the approximate exit, while it loads. The
    /// level whose tick is running is put back in place afterwards.
    pub(super) fn start_server_trip(
        &mut self,
        conn: u32,
        target: Dim,
        plan: Option<Plan>,
        credits_respawn: bool,
    ) {
        // A region's game holds one level: the trip is the server thread's, which takes the player over for it
        // (region_handoff.rs), with no landing.
        if target != self.dim && self.hand_portal_trip(conn, target, plan, credits_respawn) {
            return;
        }
        let Some(host) = self.lan.as_mut() else {
            return;
        };
        let Some(i) = host.hub.guests.iter().position(|g| g.conn == conn) else {
            return;
        };
        let g = &host.hub.guests[i];
        let from = Vec3::new(g.position[0], g.position[1], g.position[2]);
        let yaw = g.yaw;
        let entity_id = g.entity_id;
        // The vehicle the player rides travels with it: the player is its
        // passenger, and the vehicle is recreated in the other dimension,
        // where they ride it again (`Entity.teleportCrossDimension`). It
        // keeps its entity id, so the ride is never broken.
        let direct_vehicle = g.vehicle;
        let vehicle = direct_vehicle.filter(|id| {
            self.mob_object(*id).is_some_and(|mob| !mob.removed)
                || self.boats.iter().any(|b| b.id == *id)
                || self.carts.iter().any(|c| c.id == *id)
        });
        let source = self.dim;
        let end = plan.is_none();
        // Coordinates scale by the levels' coordinate scales (8 between the Overworld
        // and the Nether); an End portal has fixed destinations.
        let scale = if end {
            1.0
        } else {
            horizon_world::dimension_type::DimensionFacts::teleportation_scale(
                self.dimension_type_of(source),
                self.dimension_type_of(target),
            )
        };
        self.end_portal_travel = end;
        // Leaving the End: the player's own respawn point, unless they ride a vehicle.
        let own = if end && !self.rides_out_of_the_end(conn, vehicle) {
            self.as_guest(conn, |g| g.end_destination(target)).flatten()
        } else {
            None
        };
        let scaled = own
            .or_else(|| self.end_destination(target))
            .unwrap_or(Vec3::new(from.x * scale, from.y, from.z * scale));
        self.end_portal_travel = false;
        if let Err(e) = self.enter_level(target) {
            log::error!("could not open {}: {e}", target.id());
            return;
        }
        let destination = match plan {
            Some(plan) => self.arrival_centre(&plan),
            None => scaled,
        };
        let at = [destination.x, destination.y, destination.z];
        if credits_respawn {
            if let Some(host) = self.lan.as_mut() {
                host.hub.begin_credits_respawn(i, at);
                host.hub.guests.update(i, |g| {
                    g.body_yaw = 0.0;
                    g.carried_ticks = None;
                    g.carried_hurt_time = 0;
                    if let Some(m) = g.motion.as_mut() {
                        m.health.tick_count = 0;
                        m.health.hurt.hurt_time = 0;
                    }
                });
            }
        } else {
            let defer = self.defers_command_tree();
            let ctx = server_ctx!(self);
            // A portal sends the Respawn now and holds only the position.
            if let Some(host) = self.lan.as_mut() {
                host.hub
                    .change_level_with(i, at, yaw, None, true, PLAYER_DELAY, &ctx, !defer);
            }
            if defer {
                self.send_tree_with_fresh_nodes(conn);
            }
            if self.lan.as_ref().and_then(|h| h.hub.guest(conn)).is_none() {
                return;
            }
        }
        self.bind_player_attachments(conn, false);
        self.as_guest(conn, |g| {
            if credits_respawn {
                // ServerGamePacketListenerImpl.handleClientCommand:
                // CHANGED_DIMENSION with END → OVERWORLD, whatever level the
                // point is in (`PlayerList.respawn` is no teleport, so the
                // entered Nether position stays as it was). The End credits
                // make a new player, so nothing stops its item use here.
                g.trigger_changed_dimension(Dim::End, Dim::Overworld);
            } else {
                g.trigger_dimension(source, target, [from.x, from.y, from.z]);
                // ServerPlayer.teleport: stopUsingItem after the dimension change triggers.
                if source != target {
                    g.stop_active_item_use();
                }
            }
        });
        self.server_trips.retain(|t| !t.is(conn));
        self.server_trips.push(Trip {
            conn,
            dim: target,
            source,
            target: destination,
            end,
            plan,
            vehicle,
            gateway: None,
            respawn: None,
            consume: false,
            world_spawn: false,
            missing: None,
            finder: None,
            placed: false,
            hold: false,
            left: Some(source),
            origin: [from.x, from.y, from.z],
            // The credits respawn is no teleport; the rest go through a portal.
            cause: if credits_respawn {
                None
            } else if end {
                Some("end_portal")
            } else {
                Some("nether_portal")
            },
            with: None,
            gateway_warned: false,
            past_failure: false,
        });
        if let Err(e) = self.enter_level(source) {
            log::error!("could not reopen {}: {e}", source.id());
            return;
        }
        // ServerPlayer.teleport: the spectators watching through the player, or through the
        // vehicle it carries along or that vehicle's passengers, go through the same portal
        // and land where it lands. The credits are no teleport (`PlayerList.respawn` makes a
        // new player).
        if !credits_respawn {
            let along = Along {
                to: target,
                at: Some(at),
                rotation: None,
                portal: Some(spectators::Portal {
                    leader: spectators::With::Player(conn),
                    end,
                    plan,
                }),
            };
            self.teleport_spectators(entity_id, &along);
            // The vehicle and every passenger it carries along (`arrive_vehicle` moves the
            // whole tree), each with its own spectators.
            if let Some(vehicle) = vehicle {
                let tree = self.passenger_tree(vehicle);
                self.teleport_spectators_of(&tree, &along);
            }
        }
    }

    /// A respawned player waits at its point outside the Overworld for the
    /// level to load around it.
    pub(super) fn respawn_trip(&mut self, conn: u32, config: RespawnConfig) {
        let [x, y, z] = config.pos;
        self.server_trips.push(Trip {
            conn,
            dim: config.dim,
            source: self.dim,
            target: Vec3::new(f64::from(x) + 0.5, f64::from(y), f64::from(z) + 0.5),
            end: false,
            plan: None,
            vehicle: None,
            gateway: None,
            respawn: Some(config),
            consume: true,
            world_spawn: false,
            missing: None,
            finder: None,
            placed: false,
            hold: false,
            left: None,
            origin: self.guest_position_or(conn, [x as f64 + 0.5, y as f64, z as f64 + 0.5]),
            cause: None,
            with: None,
            gateway_warned: false,
            past_failure: false,
        });
    }

    /// `findRespawnAndUseSpawnBlock` for the player in place, at its point
    /// in the level in place: where it stands up, facing the anchor (with
    /// the deplete sound, `PlayerList.respawn`'s, when the block is used up)
    /// or the bed; else the point is forgotten, and the caller tells the
    /// player (`Hub::missing_respawn_block`).
    pub(super) fn resolve_server_respawn(
        &mut self,
        config: RespawnConfig,
        consume: bool,
    ) -> Option<(Vec3, f32, f32)> {
        let [x, y, z] = config.pos;
        let anchor = self.is_anchor(self.world.block(x, y, z));
        match self.find_respawn_and_use(config, consume) {
            Ok(Some((at, yaw, pitch))) => {
                if consume && anchor {
                    // PlayerList.respawn: the deplete sound has no `forced`
                    // test, so a point `/spawnpoint` kept plays it too; a
                    // return from the End credits keeps all data and skips it.
                    let [x, y, z] = config.pos.map(f64::from);
                    self.audio.play(
                        "minecraft:block.respawn_anchor.deplete",
                        Some([x, y, z]),
                        1.0,
                        1.0,
                    );
                }
                // PlayerList.respawn: the block was found, so the new player
                // copies the respawn point (`copyRespawnPosition`). A cancel
                // leaves it with none.
                if self.spawn_point_change(config.dim, Some(config.pos), config.forced) {
                    self.respawn_config = None;
                }
                Some((at, yaw, pitch))
            }
            Ok(None) | Err(_) => {
                // The block is gone: `PlayerList.respawn` skips
                // `copyRespawnPosition`, so the new player has no point and
                // no `setRespawnPosition` call is made.
                self.respawn_config = None;
                None
            }
        }
    }

    /// TeleportTransition.createDefault and missingRespawnBlock: the player
    /// waits at the world spawn for its chunks, then PlayerSpawnFinder puts
    /// it on a free column within the respawn radius. The spawn's level is
    /// `findRespawnDimension`'s, and its point the border-adjusted one.
    pub(super) fn world_spawn_trip(&mut self, conn: u32, missing: Option<RespawnConfig>) {
        let Some([x, y, z]) = self.border_adjusted_world_spawn() else {
            return;
        };
        self.server_trips.retain(|t| !t.is(conn));
        self.server_trips.push(Trip {
            conn,
            dim: self.world_spawn_dimension(),
            source: self.dim,
            target: Vec3::new(f64::from(x) + 0.5, f64::from(y), f64::from(z) + 0.5),
            end: false,
            plan: None,
            vehicle: None,
            gateway: None,
            respawn: None,
            consume: false,
            world_spawn: true,
            missing,
            finder: None,
            placed: false,
            hold: false,
            left: None,
            origin: self.guest_position_or(conn, [x as f64 + 0.5, y as f64, z as f64 + 0.5]),
            cause: None,
            with: None,
            gateway_warned: false,
            past_failure: false,
        });
    }

    /// TeleportTransition.missingRespawnBlock: the world spawn, in its own
    /// level.
    fn respawn_at_world_spawn(&mut self, conn: u32, missing: Option<RespawnConfig>) {
        // The world spawn, moved inside the border when it lies outside; with none set, the
        // shared spawn with the End exit's one fallback (`fallback_spawn`): it lands at the same
        // origin column a vehicle out of the End lands at, never a second default of its own.
        let at = match self.border_adjusted_world_spawn() {
            Some([x, y, z]) => [f64::from(x) + 0.5, f64::from(y), f64::from(z) + 0.5],
            None => {
                let s = super::end::fallback_spawn(self.spawn, None);
                [s.x, s.y, s.z]
            }
        };
        // A resident region handing the player off to another level (or another region of the
        // Overworld) loses the guest in `run_level_teleports` below; carry the world-spawn
        // search on the guest (`AfterArrival::WorldSpawnTrip`) so the game that ends up holding
        // them runs it instead of stranding a trip here.
        let in_region = self.regions.link.is_some();
        if in_region
            && let Some(host) = self.lan.as_mut()
            && let Some(i) = host.hub.guests.iter().position(|g| g.conn == conn)
        {
            host.hub.guests.update(i, |g| {
                g.after_arrival = Some(horizon_client::lan::guest::AfterArrival::WorldSpawnTrip);
            });
        }
        self.level_teleports.push(LevelTeleport {
            conn,
            dim: self.world_spawn_dimension(),
            from: None,
            at,
            rotation: Some(self.level.world_spawn_angle),
            vehicle: None,
            hurt: None,
        });
        self.run_level_teleports();
        if !in_region
            || self
                .lan
                .as_ref()
                .is_some_and(|h| h.hub.guest(conn).is_some())
        {
            if in_region
                && let Some(host) = self.lan.as_mut()
                && let Some(i) = host.hub.guests.iter().position(|g| g.conn == conn)
            {
                host.hub.guests.update(i, |g| g.after_arrival = None);
            }
            self.world_spawn_trip(conn, missing);
        }
    }

    /// `TheEndGatewayBlockEntity.getPortalPosition` and the teleport within
    /// the End (keeping the player's motion and look): straight to an exact
    /// exit, else once the destination has loaded around the player, who
    /// waits there held (its exit is found among those blocks, or built):
    /// the destination is the tentative spot of a new exit, which may be
    /// empty void, and vanilla never leaves the entity there unheld while
    /// the exit search loads its candidate chunks.
    pub(super) fn start_gateway_trip(&mut self, conn: u32, gateway: [i32; 3]) {
        let Some(i) = self
            .lan
            .as_ref()
            .and_then(|host| host.hub.guests.iter().position(|g| g.conn == conn))
        else {
            return;
        };
        let (job, destination) = self.gateway_job(gateway);
        if job == GatewayJob::NoDestination {
            return;
        }
        let at = [destination.x, destination.y, destination.z];
        let origin = self.guest_position_or(conn, at);
        // A region's game holds its own ground alone: a jump to an exit outside it is the player's hand-off to
        // the place it lands, with no landing; the game that holds them there makes the trip.
        if let Some(link) = self.regions.link.clone() {
            let chunk = (
                (destination.x.floor() as i32) >> 4,
                (destination.z.floor() as i32) >> 4,
            );
            let mine = self.world.chunks.contains_key(&chunk)
                && link
                    .shared
                    .map
                    .owner_of_chunk(chunk)
                    .is_some_and(|o| o.id == link.id);
            if !mine {
                let uuid = self.lan.as_ref().map(|h| h.hub.guests[i].uuid);
                let Some(uuid) = uuid else {
                    return;
                };
                if !matches!(job, GatewayJob::Known { exact: true, .. }) {
                    // The destination (or, while no region owns the tentative
                    // spot yet, the server game holding the player as a stray)
                    // places the player there before the adopted trip can hold
                    // them; carry the hold in their kit so no move of theirs is
                    // heard there (the spot may be empty void) until that trip
                    // lands them. `tp_held` makes it releasable: it ends when the
                    // adopted trip holds them instead, or the note expires.
                    if let Some(host) = self.lan.as_mut() {
                        host.hub.guests.update(i, |g| {
                            g.landing = true;
                            g.tp_held = true;
                        });
                    }
                    self.regions.tasks.note_gateway(
                        super::region_tasks::GatewayHandoff {
                            conn,
                            dim: self.dim,
                            job,
                            destination: at,
                            origin,
                            since: self.regions.tasks.now(),
                        },
                        self.regions.abandoned.as_deref(),
                    );
                }
                self.teleport_player_task(
                    uuid,
                    super::region_tasks::Arrival {
                        dim: self.dim,
                        position: at,
                        rotation: None,
                        keep_motion: true,
                    },
                );
                return;
            }
        }
        // Relative.union(DELTA, ROTATION).
        if let Some(host) = self.lan.as_mut() {
            host.hub.teleport_keeping_motion(i, at);
        }
        if let GatewayJob::Known { exact: true, .. } = job {
            return;
        }
        // Hold the player from this moment, not from the trip's first arrival
        // pass: between the teleport above and that pass their client can
        // already fall from the tentative spot, and a move heard in between
        // would leave their position short of the trip's target.
        if let Some(host) = self.lan.as_mut() {
            host.hub.guests.update(i, |g| {
                g.landing = true;
                g.tp_held = true;
            });
        }
        self.server_trips.push(Trip {
            conn,
            dim: self.dim,
            source: self.dim,
            target: destination,
            end: false,
            plan: None,
            vehicle: None,
            gateway: Some(job),
            respawn: None,
            consume: false,
            world_spawn: false,
            missing: None,
            finder: None,
            placed: false,
            // Held until the exit is found or built, like the trip a region
            // game adopts for the same jump: at the tentative destination
            // there may be no ground yet, and the player's falling moves
            // must not be heard while the search waits for its chunks.
            hold: true,
            left: None,
            origin,
            cause: Some("end_gateway"),
            with: None,
            gateway_warned: false,
            past_failure: false,
        });
    }

    /// The gateway jumps a region handed off with their players ([`Game::start_gateway_trip`]), for the players
    /// this game holds at the exit: a region game, or the server's game in a level with no resident regions (in
    /// one with regions, the player is placed in the region that owns the exit first). Each becomes the trip that
    /// finds or builds the exit once its chunks have loaded, and holds the player until then.
    pub(super) fn adopt_gateway_trips(&mut self) {
        let dim = self.dim;
        if self.regions.link.is_none() && self.regions.resident.contains_key(&dim) {
            return;
        }
        let Some(host) = self.lan.as_ref() else {
            return;
        };
        let held: Vec<u32> = host
            .hub
            .guests
            .iter()
            .filter(|g| host.hub.here(g))
            .map(|g| g.conn)
            .collect();
        for note in self.regions.tasks.take_gateways(
            |n| n.dim == dim && held.contains(&n.conn),
            self.regions.abandoned.as_deref(),
        ) {
            if let Some(c) = note.job.source_chunk()
                && self.foreign_chunk_owner(dim, c).is_none()
                && !self.end.travel.areas.contains(&c)
            {
                self.end.travel.areas.push(c);
                self.streaming.extra.push((c, 1));
            }
            // The arrival's own hold for the chunks gives way to this trip.
            self.server_trips.retain(|t| !t.is(note.conn));
            self.server_trips.push(Trip {
                conn: note.conn,
                dim,
                source: dim,
                target: Vec3::new(
                    note.destination[0],
                    note.destination[1],
                    note.destination[2],
                ),
                end: false,
                plan: None,
                vehicle: None,
                gateway: Some(note.job),
                respawn: None,
                consume: false,
                world_spawn: false,
                missing: None,
                finder: None,
                placed: false,
                hold: true,
                left: None,
                origin: note.origin,
                cause: Some("end_gateway"),
                with: None,
                gateway_warned: false,
                past_failure: false,
            });
        }
    }
}

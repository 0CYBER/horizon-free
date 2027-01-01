// Portal detection, travel permissions, spectator portal entry, and carrier handoff.
impl Game<'_> {
    /// `ServerPlayerGameMode.useItemOn` for a spectator: a `Portal` block
    /// (Nether portal, End portal, End gateway) takes the player to its
    /// destination (`getPortalDestination`, `Entity.teleportToPortalDestination`)
    /// after the camera goes back to the player, or says `spectator.cannot_teleport`
    /// when it has none. Returns whether the block was a portal (`CONSUME`).
    pub(super) fn spectator_use_portal(&mut self, conn: u32, gi: usize, pos: [i32; 3]) -> bool {
        let name = self.block_name(pos);
        let name = name.trim_start_matches("minecraft:");
        if !matches!(name, "nether_portal" | "end_portal" | "end_gateway") {
            return false;
        }
        if self.on_server_trip(conn) {
            return true;
        }
        let Some(g) = self.lan.as_ref().map(|host| &host.hub.guests[gi]) else {
            return false;
        };
        let at = Vec3::new(g.position[0], g.position[1], g.position[2]);
        // `NetherPortalBlock.getPortalDestination` plans with
        // `Entity.getDimensions(Entity.getPose())`: the spectator's box in
        // its current pose (crouching, swimming, ...), not standing's.
        let dims = g.dimensions();
        let seen_credits = g.seen_credits;
        // EndGatewayBlock.getPortalDestination: none without its block entity,
        // and outside the End only the exit the block entity saved (its
        // getPortalPosition creates one in the End alone).
        let gateway_ok = name != "end_gateway"
            || self
                .world
                .block_entities
                .get(&(pos[0], pos[1], pos[2]))
                .is_some_and(|e| {
                    matches!(e, horizon_client::containers::BlockEntity::EndGateway(g)
                        if self.dim == Dim::End || g.exit_portal.is_some())
                });
        if !gateway_ok {
            self.as_guest(conn, |g| {
                g.send_overlay_message(
                    horizon_client::text::Text::translate("spectator.cannot_teleport", &[])
                        .with_color(horizon_client::text::RED),
                );
            });
            return true;
        }
        if self.cmds.guest_cameras.contains_key(&conn) {
            self.guest_set_camera(gi, None);
        }
        match name {
            "nether_portal" => {
                let plan = self.portal_plan(
                    BlockPos::new(pos[0], pos[1], pos[2]),
                    at,
                    dims.width,
                    dims.height,
                    true,
                );
                // Entity.teleportToPortalDestination: isAllowedToEnterPortal.
                if self.may_enter(plan.dim) {
                    // NetherPortalBlock.getExitPortal: a spectator never
                    // builds an exit portal, it gets no transition without one.
                    if !self.spectator_exit_exists(&plan) {
                        self.as_guest(conn, |g| {
                            g.send_overlay_message(
                                horizon_client::text::Text::translate(
                                    "spectator.cannot_teleport",
                                    &[],
                                )
                                .with_color(horizon_client::text::RED),
                            );
                        });
                        return true;
                    }
                    if self.server_player_travel_allowed(conn, plan.dim, TravelCause::NetherPortal)
                    {
                        self.start_server_trip(conn, plan.dim, Some(plan), false);
                    }
                }
            }
            "end_portal" => {
                let from_end = self.dim == Dim::End;
                // Entity.canTeleport: out of the End only after the credits.
                if !from_end || seen_credits {
                    // EndPortalBlock.getPortalDestination: into the End from
                    // anywhere else, out of it to the player's own point, in
                    // the level the config names
                    // (`findRespawnPositionAndUseSpawnBlock`, not used up).
                    let (target, respawn) = if from_end {
                        self.end_departure(conn)
                    } else {
                        (Dim::End, None)
                    };
                    if self.server_player_travel_allowed(conn, target, TravelCause::EndPortal) {
                        self.start_server_trip(conn, target, None, false);
                        self.trip_respawn(conn, respawn);
                    }
                }
            }
            _ => {
                if self.server_player_travel_allowed(conn, self.dim, TravelCause::EndGateway) {
                    self.start_gateway_trip(conn, pos);
                }
            }
        }
        true
    }

    /// The level a player leaving the End goes to, and the respawn point it
    /// resolves there: the point's own level
    /// (`ServerPlayer.RespawnConfig.getDimensionOrDefault`), else the
    /// Overworld's.
    fn end_departure(&mut self, conn: u32) -> (Dim, Option<RespawnConfig>) {
        let config = self.as_guest(conn, |g| g.respawn_config).flatten();
        (config.map_or(Dim::Overworld, |c| c.dim), config)
    }

    /// Whether the player `conn` goes through an End portal on a vehicle (`vehicle`, or the note a region's
    /// hand-off left of the mount they sat on). `Entity.teleportCrossDimension` takes a vehicle's passengers
    /// along: only the vehicle asks `EndPortalBlock.getPortalDestination`, which gives a vehicle (not a
    /// player) the world spawn, and its riders are put down relative to it and ride it again
    /// (`TeleportTransition.asPassenger` skips `ServerPlayer.teleport`'s `removeVehicle`). Their own respawn
    /// point is never asked, so a rider and their vehicle land together, whichever game holds that point.
    fn rides_out_of_the_end(&self, conn: u32, vehicle: Option<u32>) -> bool {
        vehicle.is_some()
            || self
                .lan
                .as_ref()
                .and_then(|h| h.hub.guest(conn))
                .is_some_and(|g| g.saved_vehicle.is_some())
    }

    /// The respawn point of the trip a player has just started: its block is
    /// resolved once the level it names has loaded (`arrive_server_trips`).
    pub(super) fn trip_respawn(&mut self, conn: u32, respawn: Option<RespawnConfig>) {
        // A region's trip waits for the end of its tick, to be the server thread's (region_entities.rs).
        if let Some(trip) = self
            .regions
            .crossing
            .trips
            .iter_mut()
            .find(|(c, _)| *c == conn)
        {
            trip.1.respawn = respawn;
            return;
        }
        if let Some(config) = respawn
            && let Some(trip) = self.server_trips.iter_mut().find(|t| t.is(conn))
        {
            trip.respawn = Some(config);
        }
    }

    /// Whether an exit portal already stands in the plan's dimension
    /// (`PortalForcer.findClosestPortalPosition`), searched without building.
    fn spectator_exit_exists(&mut self, plan: &Plan) -> bool {
        // A region's game holds its level alone: the server's game looks for the exit as the trip begins.
        if self.regions.link.is_some() {
            return true;
        }
        let source = self.dim;
        if self.enter_level(plan.dim).is_err() {
            return false;
        }
        let exists = !matches!(self.search_exit_portal(plan), ExitSearch::NoPortal);
        if let Err(e) = self.enter_level(source) {
            log::error!("could not reopen {}: {e}", source.id());
        }
        exists
    }

    /// Whether this guest's dimension change may start
    /// (`entity_may_travel`).
    pub(super) fn server_player_travel_allowed(
        &mut self,
        conn: u32,
        target: Dim,
        cause: TravelCause,
    ) -> bool {
        let Some(g) = self.lan.as_ref().and_then(|host| host.hub.guest(conn)) else {
            return false;
        };
        let entity = g.entity_id;
        self.entity_may_travel(entity as u32, target, cause)
    }

    /// `EntityTravelToDimensionEvent`: whether the entity `id` (the network
    /// id its handle names) may travel to the level `to`, asked before
    /// anything of it moves. Only a server asks, and only when a mod listens.
    pub(super) fn entity_may_travel(&mut self, id: u32, to: Dim, cause: TravelCause) -> bool {
        self.entity_tree_may_travel(id, to, cause, &mut Vec::new())
    }

    /// Whether a mod hears of an entity about to change level.
    pub(super) fn native_hears_travel(&self) -> bool {
        self.native_authoritative()
            && mod_api::__private::listened(mod_api::HookId::EntityTravelToDimension)
    }

    fn entity_tree_may_travel(
        &mut self,
        id: u32,
        to: Dim,
        cause: TravelCause,
        visited: &mut Vec<u32>,
    ) -> bool {
        if !self.native_hears_travel() {
            return true;
        }
        let Some(epoch) = self.native_lifecycle.epoch() else {
            return true;
        };
        if visited.contains(&id)
            || (!self.held_out.contains(&id)
                && self
                    .native_entity_target(mod_api::EntityRef::new(epoch, id))
                    .is_none())
        {
            return false;
        }
        let entity = mod_api::EntityRef::new(epoch, id);
        // A callback can reparent a participant into a later subtree.
        // Keep the whole transition's visited set, not only its active path.
        visited.push(id);
        let riders = self.entity_passengers(entity).unwrap_or_default();
        let mut cancel = false;
        self.native_entity_travel_to_dimension(
            mod_api::EntityRef::new(epoch, id),
            to.id(),
            cause.id(),
            &mut cancel,
        );
        // A discard hides the handle immediately, even when physical removal
        // waits for the entity sweep. Never serialize that deferred copy.
        // Falling blocks tick held out of the level and cannot be addressed
        // through a handle during this callback.
        if cancel {
            return false;
        }
        if self.held_out.contains(&id) {
            return true;
        }
        if self
            .native_entity_target(mod_api::EntityRef::new(epoch, id))
            .is_none()
        {
            return false;
        }
        // One snapshot in the shared player/mob boarding order. Ejection can
        // itself call mods; refuse changed edges instead of overriding them.
        for &rider in riders.iter().rev() {
            if self.entity_vehicle(rider) != Some(entity) {
                continue;
            }
            if !self.entity_stop_riding(rider) && self.entity_vehicle(rider) == Some(entity) {
                return false;
            }
        }
        let accepted: Vec<_> = riders
            .into_iter()
            .filter(|rider| {
                self.entity_is_passenger(*rider) == Some(false)
                    && self.entity_tree_may_travel(rider.id(), to, cause, visited)
            })
            .collect();
        for rider in accepted {
            if self.entity_is_passenger(rider) == Some(false)
                && !self.mobs.iter().any(|m| m.id == rider.id() && !m.alive())
            {
                // Reject callback topology changes: the shared mount path
                // checks live handles, dimension, cycles and vehicle capacity.
                self.entity_start_riding(rider, entity, true);
            }
        }
        self.native_entity_target(mod_api::EntityRef::new(epoch, id))
            .is_some()
    }

    /// `Entity.handlePortal` for one player, whose portal state is in place.
    pub(super) fn handle_server_portal(&mut self, conn: u32) {
        let Some(host) = self.lan.as_ref() else {
            return;
        };
        let Some(g) = host.hub.guest(conn) else {
            return;
        };
        // `Entity.getDimensions(Entity.getPose())`: the box the portal
        // blocks are checked against and the plan is made with, in the
        // pose the player is in now (1.5 high crouching, 0.6 swimming).
        let dims = g.dimensions();
        let (at, previous, first_good, invulnerable, sleeping, riding) = (
            Vec3::new(g.position[0], g.position[1], g.position[2]),
            g.previous_position,
            g.first_good,
            g.creative(),
            g.sleeping,
            g.vehicle.is_some(),
        );
        // Entity.checkInsideBlocks: the Nether portal blocks the box is in.
        // `LivingEntity.canUsePortal` (arismoko/horizon#943): not a passenger — its vehicle
        // goes through and carries it (`carry_riders_through_portals`) — and
        // not asleep.
        // The block lookup comes first: it is the cheaper of the two (no health read) and both are pure.
        if let Some(pos) =
            self.nether_portal_inside(at, f64::from(dims.width), f64::from(dims.height))
            && g.motion
                .as_deref()
                .is_some_and(|p| self.can_use_portal_of(p, riding, sleeping))
        {
            self.portals.player.set_inside(pos, PLAYER_DELAY);
        }
        // `ServerPlayer.showEndCredits`: the player stays out of the world while the
        // poem rolls, then PERFORM_RESPAWN takes it to its respawn point.
        let Some(host) = self.lan.as_ref() else {
            return;
        };
        if host.hub.guest(conn).is_some_and(|g| g.won_game) {
            if host
                .play
                .get(&conn)
                .is_some_and(|play| play.respawn_requested)
            {
                // PlayerList.respawn(keepAllPlayerData = true) and
                // EndPortalBlock.getPortalDestination for a player out of the
                // End: its own point, in the level the config names
                // (`findRespawnPositionAndUseSpawnBlock`), not used up.
                let (target, respawn) = self.end_departure(conn);
                if !self.server_player_travel_allowed(conn, target, TravelCause::EndPortal) {
                    return;
                }
                // The first exit from the End keeps only `PlayerPersisted` of a mod's saved
                // compound, as a death respawn does; later exits keep all of it.
                self.keep_only_player_persisted(conn);
                let Some(host) = self.lan.as_mut() else {
                    return;
                };
                let _ = (host.hub.guests).update_connection(conn, |g| g.won_game = false);
                // The new `ServerPlayer` keeps no item cooldown, no fishing hook and no item use
                // (`restoreFrom` copies none of them).
                if let Some(play) = host.play.get_mut(&conn) {
                    play.respawn_requested = false;
                    play.forget_item_cooldowns();
                    play.using = None;
                    play.hook.discard();
                }
                // PlayerList.respawn(keepAllPlayerData = true), CHANGED_DIMENSION:
                // PlayerEvent.Clone with `wasDeath` false.
                if let Some(g) = host.hub.guest(conn) {
                    let (uuid, name) = (g.uuid, g.name.clone());
                    if let Some(original) = self.capture_original_player(conn) {
                        self.with_original_player(original, |game, original| {
                            game.native_player_clone(uuid, &name, false, original);
                        });
                    }
                }
                self.start_server_trip(conn, target, None, true);
                self.trip_respawn(conn, respawn);
                self.portals.player.cooldown = 10;
            }
            return;
        }
        // Entity.checkInsideBlocks sweeps from where this tick's moves began
        // (`Entity.oldPosition`, the connection's firstGood position), not one
        // box at the end; a teleport resets it to where it landed
        // (ServerPlayer.teleport's resetPosition).
        let from = if previous == [at.x, at.y, at.z] {
            at
        } else {
            Vec3::new(first_good[0], first_good[1], first_good[2])
        };
        let (end_portal, gateway) = horizon_client::end_gateway::end_portals_inside(
            from,
            at,
            f64::from(dims.width),
            f64::from(dims.height),
            |p| self.block_name_ref([p.x, p.y, p.z]),
        );
        let gateway = gateway.map(|p| [p.x, p.y, p.z]);
        if end_portal && !riding {
            // EndPortalBlock.entityInside: the first exit from the End shows the credits.
            let Some(host) = self.lan.as_mut() else {
                return;
            };
            if self.dim == Dim::End && !host.hub.guest(conn).is_some_and(|g| g.seen_credits) {
                let _ = host
                    .hub
                    .guests
                    .update_connection(conn, |g| (g.seen_credits, g.won_game) = (true, true));
                // ClientboundGameEventPacket.WIN_GAME.
                host.hub.send_to(
                    conn,
                    &C::GameEvent(play::GameEvent {
                        event: 4,
                        param: 0.0,
                    }),
                );
                return;
            }
            if self.portals.player.cooldown == 0 {
                // EndPortalBlock.getPortalDestination: into the End from
                // anywhere else, out of it to the player's own point, in the
                // level the config names (`findRespawnPositionAndUseSpawnBlock`,
                // not used up).
                let (target, respawn) = if self.dim == Dim::End {
                    self.end_departure(conn)
                } else {
                    (Dim::End, None)
                };
                if !self.server_player_travel_allowed(conn, target, TravelCause::EndPortal) {
                    return;
                }
                self.start_server_trip(conn, target, None, false);
                self.trip_respawn(conn, respawn);
            }
            // Entity.setAsInsidePortal while cooling down restarts the cooldown.
            self.portals.player.cooldown = 10;
            return;
        }
        // EndGatewayBlock.entityInside: a gateway that is not cooling down
        // takes the player at once (no transition time) and cools down
        // (triggerCooldown), even for a player still on its own cooldown.
        if !riding
            && let Some(g) = gateway
            && self.gateway_available(g)
        {
            if self.portals.player.cooldown == 0 {
                let Some(player) = self.lan.as_ref().and_then(|host| host.hub.guest(conn)) else {
                    return;
                };
                let (id, name) = (player.uuid, player.name.clone());
                let mut cancel = false;
                self.native_player_teleport_end_gateway(id, &name, g, &mut cancel);
                if cancel {
                    return;
                }
                if !self.server_player_travel_allowed(conn, self.dim, TravelCause::EndGateway) {
                    return;
                }
            }
            if self.gateway_enter(g) {
                if self.portals.player.cooldown == 0 {
                    self.start_gateway_trip(conn, g);
                }
                // setPortalCooldown: after the trip, or again while cooling down.
                self.portals.player.cooldown = 10;
                return;
            }
        }
        let rule = if invulnerable {
            horizon_client::gamerules::vanilla::PLAYERS_NETHER_PORTAL_CREATIVE_DELAY
        } else {
            horizon_client::gamerules::vanilla::PLAYERS_NETHER_PORTAL_DEFAULT_DELAY
        };
        let transition = self.ui.rules.int_at(rule).max(0);
        let Some(entry) = self
            .portals
            .player
            .handle(!sleeping, transition, PLAYER_DELAY)
        else {
            return;
        };
        let plan = self.portal_plan(entry, at, dims.width, dims.height, true);
        if !self.may_enter(plan.dim) {
            return;
        }
        if !self.server_player_travel_allowed(conn, plan.dim, TravelCause::NetherPortal) {
            // The processor already reached its threshold. Forget this attempt
            // so a canceled trip must complete a fresh portal wait before retrying.
            self.portals.player.process = None;
            return;
        }
        self.start_server_trip(conn, plan.dim, Some(plan), false);
    }

    /// `Entity.handlePortal` of a vehicle server players ride, once through
    /// a portal (a vehicle's transition time is 0): the riders travel with
    /// it and ride it again on arrival (`Entity.teleportCrossDimension`), so
    /// a rider never waits for its own portal delay.
    pub(in crate::game) fn carry_riders_through_portals(&mut self) {
        for (vehicle, entry) in self.take_carrying(self.dim) {
            let allowed = self.portals.carried_allowed.remove(&vehicle);
            let Some(plan) = self.vehicle_plan(vehicle, entry) else {
                continue;
            };
            if !self.may_enter(plan.dim) || !self.pearl_may_leave_the_end(vehicle, &plan) {
                continue;
            }
            let Some(host) = self.lan.as_ref() else {
                return;
            };
            let riders: Vec<u32> = host
                .hub
                .guests
                .iter()
                .filter(|g| {
                    g.vehicle
                        .is_some_and(|mount| self.vehicle_tree_contains_mount(vehicle, mount))
                        && !self.on_server_trip(g.conn)
                })
                .map(|g| g.conn)
                .collect();
            // Entity.canTeleport: out of the End into the Overworld, a
            // direct ServerPlayer passenger who has not seen the credits
            // blocks the whole vehicle (`getPassengers`, not the indirect
            // riders who travel with it anyway).
            if self.dim == Dim::End
                && plan.dim == Dim::Overworld
                && host
                    .hub
                    .guests
                    .iter()
                    .filter(|g| g.vehicle == Some(vehicle))
                    .any(|g| !g.seen_credits)
            {
                continue;
            }
            // Refused passengers are detached and stay in the source level.
            let cause = TravelCause::of_plan(&plan);
            if !allowed && !self.entity_may_travel(vehicle, plan.dim, cause) {
                continue;
            }
            // An End portal's exit is found as a player's (its own respawn
            // point out of the End).
            let (target, rider_plan) = (plan.dim, (!plan.end).then_some(plan));
            // A region's game holds one level: the vehicle goes as an arrival to the game that owns its exit,
            // and its players by their own hand-off, with no landing. The same for the server's game when the
            // level it goes to has resident regions: the rider is taken over by the region that owns where they
            // land, and a vehicle left to arrive with their trip would be lost (`arrive_server_trips` drops a trip
            // whose player a region has).
            let regions_take = self.regions.link.is_some()
                || self
                    .regions
                    .resident
                    .get(&target)
                    .is_some_and(|set| !set.games.is_empty());
            // An item, a projectile and the like are made again over there, under a new id, so their riders find
            // them by UUID as well.
            let remade = self.lone_traveller_box(vehicle).is_some();
            if (regions_take || remade) && target != self.dim {
                self.hand_off_ridden_vehicle(vehicle, entry, plan, &riders);
                continue;
            }
            let plan = rider_plan;
            for conn in riders {
                if !self
                    .lan
                    .as_ref()
                    .and_then(|h| h.hub.guest(conn))
                    .is_some_and(|g| {
                        g.vehicle
                            .is_some_and(|mount| self.vehicle_tree_contains_mount(vehicle, mount))
                    })
                {
                    continue;
                }
                self.start_server_trip(conn, target, plan, false);
            }
        }
    }

    /// The vehicle `vehicle` that server players `riders` ride, in a region's game or made again on arrival, through the portal at `entry`
    /// along `plan`: it leaves as an arrival (the whole tree, with its saved data, UUIDs and portal state), and
    /// each rider begins their trip as any player's, handed off with the UUID of the mount they sat on in
    /// `Guest::saved_vehicle`. Wherever each lands, a game that holds both the rider and the mount puts them
    /// together again (`restore_guest_vehicles`), whichever arrived first.
    fn hand_off_ridden_vehicle(
        &mut self,
        vehicle: u32,
        entry: BlockPos,
        plan: Plan,
        riders: &[u32],
    ) {
        let mut mounts: Vec<(u32, [i32; 4])> = Vec::new();
        for &conn in riders {
            let mount = self
                .lan
                .as_ref()
                .and_then(|h| h.hub.guest(conn))
                .and_then(|g| g.vehicle)
                .filter(|&m| self.vehicle_tree_contains_mount(vehicle, m));
            if let Some(mount) = mount {
                mounts.push((conn, self.uuid_for(mount)));
            }
        }
        // With every rider refused by a mod, the vehicle goes without them.
        let still_ridden = self.lan.as_ref().is_some_and(|host| {
            (host.hub.guests.iter().filter_map(|g| g.vehicle))
                .any(|mount| self.vehicle_tree_contains_mount(vehicle, mount))
        });
        if (mounts.is_empty() && still_ridden)
            || !self.send_ridden_vehicle_through_portal(vehicle, entry, plan)
        {
            return;
        }
        let (target, rider_plan) = (plan.dim, (!plan.end).then_some(plan));
        for (conn, mount) in mounts {
            if let Some(host) = self.lan.as_mut()
                && let Some(i) = host.hub.guests.iter().position(|g| g.conn == conn)
            {
                host.hub.guests.update(i, |g| {
                    g.vehicle = None;
                    (g.vehicle_good, g.vehicle_first_good) = (None, None);
                    g.saved_vehicle = Some(mount);
                    g.saved_vehicle_waited = 0;
                });
            }
            self.start_server_trip(conn, target, rider_plan, false);
        }
    }

    /// Whether a loaded section of this level has a Nether portal, End portal or End gateway state in its palette
    /// (`portal_sections`, read again only for the chunks written since the last ask): without one,
    /// `portal_blocks_near` finds nothing for any guest.
    pub(in crate::game) fn level_may_hold_travel_portal(&mut self) -> bool {
        let mut sections = std::mem::take(&mut self.portals.level.travel_sections);
        let facts = self.res.facts();
        let may = sections.any(&self.world.chunks, |v| {
            matches!(
                &*facts.get(horizon_world::registry::BlockStateId(v)).name,
                "minecraft:nether_portal" | "minecraft:end_portal" | "minecraft:end_gateway"
            )
        });
        self.portals.level.travel_sections = sections;
        may
    }

    /// What a debug build checks for each guest passed by without a look: no portal, End portal or End gateway block
    /// in the box it stands in, nor in the box it started the tick in.
    fn travel_skip_is_exact(&self, conn: u32) -> bool {
        let Some(g) = self.lan.as_ref().and_then(|host| host.hub.guest(conn)) else {
            return true;
        };
        let at = Vec3::new(g.position[0], g.position[1], g.position[2]);
        let from = Vec3::new(g.first_good[0], g.first_good[1], g.first_good[2]);
        let dims = g.dimensions();
        let (width, height) = (f64::from(dims.width), f64::from(dims.height));
        !self.portal_blocks_near(at, width, height) && !self.portal_blocks_near(from, width, height)
    }

    /// The cells `portal_blocks_near` reads for a `width` by `height` box at `at`, as block coordinates.
    fn portal_box(at: Vec3, width: f64, height: f64) -> ([i32; 3], [i32; 3]) {
        let w = width / 2.0;
        (
            [
                (at.x - w).floor() as i32,
                at.y.floor() as i32,
                (at.z - w).floor() as i32,
            ],
            [
                (at.x + w).floor() as i32,
                (at.y + height).floor() as i32,
                (at.z + w).floor() as i32,
            ],
        )
    }

    /// The block table's identity for a [`horizon_client::lan::box_memo::BoxMemo`]: where it is and how many
    /// states it has.
    fn portal_facts(&self) -> (usize, usize) {
        let facts = self.res.facts();
        (std::ptr::from_ref(facts) as usize, facts.states.len())
    }

    /// Whether the answer kept for the guest `conn` (no portal block in its `width` by `height` box at `at`) still
    /// holds: the same place, box and block table, and no block of the box written since.
    fn portal_quiet_holds(&mut self, conn: u32, at: Vec3, width: f64, height: f64) -> bool {
        let facts = self.portal_facts();
        let key = [at.x, at.y, at.z].map(f64::to_bits);
        let dims = [width.to_bits(), height.to_bits()];
        let Some(host) = self.lan.as_mut() else {
            return false;
        };
        match host
            .play
            .get_mut(&conn)
            .and_then(|play| play.portal_quiet.as_mut())
        {
            Some((kept_dims, memo)) => *kept_dims == dims && memo.holds(&self.world, key, facts),
            None => false,
        }
    }

    /// Keeps that no portal block was in the `width` by `height` box of the guest `conn` at `at`.
    fn keep_portal_quiet(&mut self, conn: u32, at: Vec3, width: f64, height: f64) {
        let facts = self.portal_facts();
        let key = [at.x, at.y, at.z].map(f64::to_bits);
        let (lo, hi) = Self::portal_box(at, width, height);
        let memo = horizon_client::lan::box_memo::BoxMemo::keep(&self.world, key, facts, lo, hi);
        if let Some(play) = self.lan.as_mut().and_then(|host| host.play.get_mut(&conn)) {
            play.portal_quiet = memo.map(|memo| ([width.to_bits(), height.to_bits()], memo));
        }
    }

    /// A Nether portal block the `width` by `height` box at `at` is in.
    fn nether_portal_inside(&self, at: Vec3, width: f64, height: f64) -> Option<BlockPos> {
        let w = width / 2.0 - 1.0e-5;
        let lo = [at.x - w, at.y + 1.0e-5, at.z - w];
        let hi = [at.x + w, at.y + height - 1.0e-5, at.z + w];
        for x in lo[0].floor() as i32..=hi[0].floor() as i32 {
            for y in lo[1].floor() as i32..=hi[1].floor() as i32 {
                for z in lo[2].floor() as i32..=hi[2].floor() as i32 {
                    if self.block_name_ref([x, y, z]) == "minecraft:nether_portal" {
                        return Some(BlockPos::new(x, y, z));
                    }
                }
            }
        }
        None
    }

    /// Whether a Nether portal, End portal or End gateway block is among the blocks the `width` by `height` box
    /// of a player at `at` reaches. The range is the one `end_portals_inside` scans, and it holds the ones
    /// `nether_portal_inside` scans (a narrower box) and, for a box that did not move, the blocks `swept_gateway`
    /// visits (the deflated box): with none of the three there, those three find nothing.
    fn portal_blocks_near(&self, at: Vec3, width: f64, height: f64) -> bool {
        let w = width / 2.0;
        let lo = [at.x - w, at.y, at.z - w];
        let hi = [at.x + w, at.y + height, at.z + w];
        for x in lo[0].floor() as i32..=hi[0].floor() as i32 {
            for y in lo[1].floor() as i32..=hi[1].floor() as i32 {
                for z in lo[2].floor() as i32..=hi[2].floor() as i32 {
                    let state = self.world.block(x, y, z);
                    // Air is no portal: most of a player's box.
                    if self.world.is_air(state) {
                        continue;
                    }
                    if matches!(
                        &*self.res.facts().get(state).name,
                        "minecraft:nether_portal"
                            | "minecraft:end_portal"
                            | "minecraft:end_gateway"
                    ) {
                        return true;
                    }
                }
            }
        }
        false
    }
}

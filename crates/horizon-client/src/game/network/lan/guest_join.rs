// Joining guest placement helpers, deferred spawns, and spawn-location hooks.

impl Game<'_> {
    /// A new player's feet and facing at the world spawn: false when the
    /// guest is already gone.
    fn place_new_guest_at(&mut self, conn: u32, feet: [f64; 3]) -> bool {
        let Some(host) = self.lan.as_mut() else {
            return false;
        };
        host.hub
            .update_guest(conn, |g| {
                g.position = feet;
                g.previous_position = feet;
                // The spawn facing is the world spawn's yaw and pitch.
                [g.yaw, g.pitch] = self.level.world_spawn_angle;
                g.head_yaw = g.yaw;
                g.health = 20.0;
                g.food = 20;
                g.dimension = super::Dim::Overworld.id().into();
            })
            .is_some()
    }

    /// Joins whose spawn search is waiting on a chunk
    /// (`ServerPlayer.adjustSpawnLocation`'s `managedBlock`): each tick the
    /// search runs again, and a finished one places its player. A guest who
    /// left while waiting is dropped with the search.
    pub(in crate::game) fn resume_pending_spawns(&mut self) {
        if self.pending_spawns.is_empty() {
            return;
        }
        let pending = std::mem::take(&mut self.pending_spawns);
        for (conn, state, entities, spawn, renamed, chosen, returning) in pending {
            let waiting = self
                .lan
                .as_ref()
                .and_then(|host| host.hub.guest(conn))
                .is_some_and(|g| !g.disconnect_pending && !g.placed);
            if !waiting {
                continue;
            }
            let mut placement = super::initial_spawn::JoinSpawn::resume(state, chosen, returning);
            let feet = match placement.ready(self, spawn) {
                Ok(Some(feet)) => feet,
                Ok(None) => {
                    placement.defer(self, conn, entities, spawn, renamed);
                    continue;
                }
                Err(chunk) => {
                    self.refuse_without_ground(conn, chunk);
                    continue;
                }
            };
            if returning || self.place_new_guest_at(conn, feet) {
                self.finish_guest_joined(conn, &entities);
                // The join announcements the Joined arm held back
                // while this spawn waited, now the player is in.
                self.announce_guest_joined(conn, renamed);
                // With regions out, the player goes on to the region
                // that owns where they stand, as in the Joined arm.
                self.hand_joined_to_region(conn);
            }
        }
    }

    /// Sends a player away whose place is in a chunk that cannot be generated, telling them so,
    /// instead of holding them at their loading screen.
    pub(in crate::game) fn refuse_without_ground(&mut self, conn: u32, chunk: (i32, i32)) {
        let reason = super::initial_spawn::failed_spawn_chunk(chunk);
        log::error!("{}", reason.plain());
        if let Some(host) = self.lan.as_mut() {
            (host.hub).kick(
                conn,
                horizon_client::lan::data::component_nbt(&reason.component()),
            );
        }
    }

    /// The rest of `lan_guest_joined` once a new player's spawn is settled:
    /// mods may still move them, then they are placed in their level.
    fn finish_guest_joined(&mut self, conn: u32, entities: &[EntityState]) {
        let in_place = match self.lan.as_ref() {
            Some(host) => host.hub.config.dimension.clone(),
            None => return,
        };
        self.mods_place_joining_player(conn);
        // A server places each player in their own level (`PlayerList.placeNewPlayer`).
        let Some(host) = self.lan.as_mut() else {
            return;
        };
        let back = self.dim;
        let Some((level, mut elsewhere)) = host.hub.update_guest(conn, |g| {
            let level = super::Dim::from_name(g.dimension);
            let elsewhere = level != back;
            if !elsewhere {
                g.dimension = in_place.into();
            }
            (level, elsewhere)
        }) else {
            return;
        };
        self.load_guest_records(conn);
        // Collect the recipient's recipe types and filter their command tree.
        self.prepare_recipe_join(conn);
        // A level that will not open, its generator gone with a mod, is one the
        // world no longer has: left in it, the player would fail the next tick.
        if elsewhere && let Err(e) = self.enter_level(level) {
            log::error!("could not open {}: {e}", level.id());
            let overworld = super::Dim::Overworld;
            let moved = self.lan.as_mut().and_then(|host| {
                host.hub
                    .update_guest(conn, |g| g.dimension = overworld.id().into())
            });
            elsewhere = back != overworld;
            if moved.is_none() || (elsewhere && self.enter_level(overworld).is_err()) {
                return;
            }
        }
        let mut theirs = States::default();
        let entities = if elsewhere {
            // A dedicated server has no host player.
            self.lan_entities(&mut theirs, false, 0, None);
            self.lan_hook_states(&mut theirs);
            self.lan_entity_uuids(&mut theirs);
            theirs.as_slice()
        } else {
            entities
        };
        let clock_rate = self.network_clock_rate();
        let defer = self.defers_command_tree();
        // `PlayerList.sendLevelInfo`: the spawn info is `level.getRespawnData()`,
        // the border-adjusted world spawn.
        let spawn = self.world_spawn_position();
        let mut ctx = TickCtx {
            sea_level: self.end.locator().map_or(63, |terrain| terrain.sea_level()),
            world: &mut self.world,
            entities,
            next_entity: &mut self.next_entity,
            spawn,
            spawn_angle: self.level.world_spawn_angle,
            spawn_dimension: self.level.spawn_dimension(),
            difficulty: i32::from(self.ui.difficulty),
            difficulty_locked: self.level.difficulty_locked,
            clock_rate,
            tick_rate: self.clock.rate(),
            tick_frozen: self.clock.frozen(),
            tick_steps: self.clock.step_state(),
            collision: Some(self.collision),
            border: &self.border,
            streaming: Some(&self.streaming),
        };
        let Some(host) = self.lan.as_mut() else {
            return;
        };
        host.hub.place_new_player_with(conn, &mut ctx, !defer);
        self.keep_player_spawn_loaded(conn);
        self.send_or_hold_initial_tree(conn, defer);
        self.bind_player_attachments(conn, false);
        if elsewhere && let Err(e) = self.enter_level(back) {
            log::error!("could not reopen {}: {e}", back.id());
        }
        // PrepareSpawnTask.Ready.spawn: the ender pearls their file holds, after placeNewPlayer.
        self.load_and_spawn_ender_pearls(conn);
    }

    /// `AsyncPlayerSpawnLocationEvent`: the mods may move a joining player, whose saved place is
    /// read, before they are placed.
    fn mods_place_joining_player(&mut self, conn: u32) {
        if !mod_api::__private::listened(mod_api::HookId::PlayerSpawnLocation) {
            return;
        }
        let Some(host) = self.lan.as_mut() else {
            return;
        };
        let Some(guest) = host.hub.guest(conn) else {
            return;
        };
        let (uuid, name) = (guest.uuid, guest.name.clone());
        let mut level = super::Dim::from_name(guest.dimension).level();
        let (mut position, mut yaw, mut pitch) = (guest.position, guest.yaw, guest.pitch);
        let previous = host.placing.replace(conn);
        self.native_player_spawn_location(mod_api::__private::PlayerSpawnLocationCall {
            player: uuid,
            name: &name,
            level: &mut level,
            position: &mut position,
            yaw: &mut yaw,
            pitch: &mut pitch,
        });
        if let Some(host) = self.lan.as_mut() {
            host.placing = previous;
        }
        let Some(to) = super::Dim::from_level(level) else {
            log::warn!("Horizon: a mod placed a joining player in a level the world does not have");
            return;
        };
        if !position.iter().all(|v| v.is_finite()) || !yaw.is_finite() || !pitch.is_finite() {
            return;
        }
        if let Some(host) = self.lan.as_mut() {
            let _ = host.hub.update_guest(conn, |g| {
                g.position = position;
                g.previous_position = position;
                (g.yaw, g.pitch) = (yaw, pitch);
                g.head_yaw = yaw;
                g.dimension = to.id().into();
            });
        }
    }
}

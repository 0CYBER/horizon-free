// Included in lan/hub.rs to preserve its existing module scope.
// Guest admission, initial placement, effects, commands, teleports, time sync, and advancement/resource reloads.

pub(super) fn initial_recipe_book_packets(
    sync: &SyncData,
    book: &crate::recipe_book::Settings,
) -> [C; 2] {
    let settings = (0..4)
        .flat_map(|b| [u8::from(book.open[b]), u8::from(book.filtering[b])])
        .collect();
    [
        raw(ids::RECIPE_BOOK_SETTINGS, settings),
        raw(
            ids::RECIPE_BOOK_ADD,
            sync.advancements.initial_recipe_book(book, sync),
        ),
    ]
}

impl Hub {
    /// Lets go of what a proxy that stopped answering left behind: the players
    /// it said would come and did not, the held players whose hand-over never
    /// finished, and the freezes no hand-over ended. None may last for ever, and
    /// a held player goes without a word to anyone, since no one was told of it.
    pub(super) fn expire_arrivals(&mut self, events: &mut Vec<HostEvent>) {
        // Off: nothing to do (and no player can be frozen).
        let Some(transfers) = &self.transfers else {
            return;
        };
        for uuid in transfers.table().expire(std::time::Instant::now()) {
            events.push(HostEvent::Warn(format!(
                "player {} was expected from another server and never came",
                horizon_protocol::crypto::uuid_string(uuid)
            )));
        }
        let (max, max_hold) = (
            transfers.settings.max_freeze_ticks,
            transfers.settings.max_hold_ticks,
        );
        // Not one already kicked or dropped: its connection may take a while to close,
        // and it must not be kicked (and reported) again on every tick.
        let stale: Vec<u32> = self
            .guests
            .iter()
            .filter(|g| {
                g.held
                    && !g.placed
                    && g.left_reason.is_empty()
                    && super::arrivals::held_too_long(g.held_since, self.ticks, max_hold)
            })
            .map(|g| g.conn)
            .collect();
        for conn in stale {
            if let Some(g) = self.guest(conn) {
                events.push(HostEvent::Warn(format!(
                    "{} was held for {max_hold} ticks and the hand-over never finished: dropped",
                    g.name,
                )));
            }
            self.kick(conn, translatable("disconnect.timeout", &[]));
        }
        self.guests.update_all(|g| {
            let Some(h) = &g.handover else {
                return;
            };
            // A frozen player takes no damage, but the void and `/kill` still kill: its
            // record is then not what is left of it, and `player-release moved` must fail.
            if g.dead {
                g.handover = None;
                events.push(HostEvent::Warn(format!(
                    "{} died while frozen for a hand-over: the hand-over is over",
                    g.name,
                )));
            } else if super::arrivals::frozen_too_long(h.since, self.ticks, max) {
                g.handover = None;
                events.push(HostEvent::Warn(format!(
                    "{} was frozen for a hand-over for {max} ticks and nothing finished it: let go",
                    g.name,
                )));
            }
        });
    }
    // ---- joining -------------------------------------------------------

    pub(super) fn admit(&mut self, j: super::Joined, ctx: &mut TickCtx) -> u32 {
        // The game's ids are taken by incrementing first: the current value
        // is the last id in use (the host's own, right after opening to LAN).
        *ctx.next_entity += 1;
        let entity_id = *ctx.next_entity as i32;
        let conn = j.conn;
        let mut guest = Guest::new(j, entity_id, ctx.spawn, self.config.view_distance);
        guest.restart_grace = self
            .lan
            .shared
            .restart
            .lock()
            .unwrap()
            .grant(guest.uuid, std::time::Instant::now());
        self.bind_raw_player(&guest, entity_id);
        guest.last_action_tick = self.ticks;
        guest.game_mode = self.config.default_game_mode;
        guest.abilities.update_for_mode(guest.game_mode);
        guest.permission = self.default_permission(guest.uuid);
        guest.joined_tick = self.ticks;
        guest.position = ctx.spawn;
        guest.previous_position = ctx.spawn;
        guest.dimension = self.config.dimension.as_str().into();
        if let Some(ac) = self.anticheat.as_deref_mut() {
            ac.admitted(&mut guest, self.ticks);
        }
        self.guests.push(guest);
        conn
    }
    /// The permission level a player gets: an integrated server gives every
    /// guest the game masters' level when commands are allowed
    /// (IntegratedServer.setGuestCommandAccess); a dedicated server its
    /// operators' level (`ops`).
    pub(super) fn default_permission(&self, uuid: u128) -> u8 {
        if self.config.integrated {
            // IntegratedServer.getProfilePermissions / getCustomPermissionLevel.
            let guests = if self.config.guest_commands { 2 } else { 0 };
            self.ops.get(&uuid).copied().unwrap_or(guests)
        } else {
            self.ops.get(&uuid).copied().unwrap_or(0)
        }
    }
    /// PlayerList.placeNewPlayer for a guest whose saved state is loaded.
    pub fn place_new_player(&mut self, conn: u32, ctx: &mut TickCtx) {
        self.place_new_player_with(conn, ctx, true);
    }
    /// [`Self::place_new_player`], with the command tree left out when `send_tree` is false: the
    /// game then asks the permission nodes with the player placed and sends the tree itself
    /// (`send_commands`).
    pub fn place_new_player_with(&mut self, conn: u32, ctx: &mut TickCtx, send_tree: bool) {
        let Some(i) = self.guests.connection_index(conn) else {
            return;
        };
        if !self.guests[i].participates_online() {
            return;
        }
        let (name, uuid, entity_id) = {
            let g = &self.guests[i];
            (g.name.clone(), g.uuid, g.entity_id)
        };
        // A player whose login used up a proxy's expectation (`arrivals`, as the
        // login started) is held: it gets the whole join sequence, so it can build
        // its picture of the world, but no one else is told about it.
        if self.guests[i].expected {
            self.guests.update(i, |g| {
                g.held = true;
                g.held_since = self.ticks;
            });
        }
        let levels = self.level_keys();
        let distances = self.distances();
        self.guests.update(i, |g| {
            g.viewed.logged_in_with(levels.clone());
            g.distances_told = Some(distances);
        });
        let held = self.guests[i].held;
        let g = &self.guests[i];
        g.send(&C::Login(play::Login {
            player_id: entity_id,
            hardcore: self.config.hardcore,
            levels,
            max_players: i32::try_from(self.lan.shared.max_players()).unwrap_or(i32::MAX),
            chunk_radius: self.chunk_radius(),
            simulation_distance: self.config.simulation_distance,
            reduced_debug_info: self.reduced_debug_info,
            show_death_screen: !self.immediate_respawn,
            limited_crafting: self.limited_crafting,
            spawn: self.spawn_info(i, 0, ctx.sea_level),
            // MinecraftServer.usesAuthentication, enforceSecureProfile.
            online_mode: self.lan.shared.config.online.is_some(),
            enforces_secure_chat: self.enforces_secure_chat(),
        }));
        g.send(&C::ChangeDifficulty(play::ChangeDifficulty {
            difficulty: ctx.difficulty,
            locked: ctx.difficulty_locked,
        }));
        g.send(&g.abilities_packet());
        g.send(&C::SetHeldSlot(play::SetHeldSlot {
            slot: g.selected as i32,
        }));
        crate::data_maps_net::reload_connection(&g.sender, g.brand == "horizon");
        // PlayerList.placeNewPlayer: ClientboundUpdateRecipesPacket.
        g.send(&raw(ids::UPDATE_RECIPES, self.sync.recipes.clone()));
        // OnDatapackSyncEvent.sendRecipes: the recipes the native mods asked
        // for, to a Horizon client only.
        if g.brand == "horizon" {
            super::recipes::send_content(g);
            super::recipes::advertise_viewer_channels(g);
        }
        // PlayerList.sendPlayerPermissionLevel, then the recipe book. A deferred tree follows once
        // the player is placed: the game asks the permission nodes with the player there and
        // sends it, so the first tree never rests on a lookup that missed.
        if send_tree {
            self.send_permission_level(i);
        } else {
            self.send_level_event(i);
        }
        self.send_initial_recipe_book(i);
        // PlayerList.placeNewPlayer broadcasts the join line before
        // players.add: the others read it, the newcomer doesn't (nor those
        // a native mod hides it from). A held player is not announced, and
        // not placed.
        if !held {
            let line = self.joined_line(uuid, &name);
            self.tell_who_sees(uuid, SystemLine::Join, line);
            self.guests.update(i, |guest| guest.placed = true);
        }
        self.resend_teleport(i, None);
        let g = &self.guests[i];
        g.send(&C::ServerData(play::ServerData {
            motd: literal(&self.lan.shared.motd()),
            icon: self.lan.shared.config.favicon.clone(),
        }));
        // The player list: those here to the newcomer, and the newcomer to them; the players of the
        // other hubs at their next tick. A held player gets its list (it is shown the entities around
        // it, and a client adds a player only with its list entry) and is in no one else's.
        if !held {
            self.publish_guest(&self.guests[i]);
            self.release_login(i);
        }
        self.sync_tab_lists();
        self.send_level_info(i, ctx, true);
        // ServerLevel.addNewPlayer: the chunk tracking starts at the player (or a mod's view
        // centre, kept through a placement in the same level).
        self.guests.update(i, |g| {
            let (cx, cz) = g.view_chunk();
            g.send(&C::SetChunkCacheCenter(play::SetChunkCacheCenter {
                x: cx,
                z: cz,
            }));
            g.center_sent = Some((cx, cz));
            g.placed_at = self.ticks;
            g.level_entered = self.ticks;
            g.loading_exempt_until = self.ticks + super::guest::LOADING_GRACE;
            g.last_reported = (g.position, [g.yaw, g.pitch]);
        });
        self.send_active_effects(i);
        // ServerPlayer.sendPostEffects and initInventoryMenu.
        self.send_post_effects(i);
        self.send_inventory(i);
    }
    /// What an import changed, told to the held player's client the way a join tells it: game
    /// mode, abilities, held slot, a position to confirm, effects, inventory, and the player
    /// list as it is now (who came while it was held is in it).
    ///
    /// When the import moved the player to another chunk than the one its view was built around,
    /// the view is moved at once (the chunk centre is sent and the chunks out of reach are
    /// forgotten, as the next tick would do), and this returns true: the chunks around the new
    /// place are still to come, one batch at a time, and whoever reads them must wait for them.
    pub fn send_arrival_state(&mut self, i: usize) -> bool {
        let mode = self.guests[i].game_mode;
        // The effects the login sent from this server's own file and the import took away:
        // `send_active_effects` only adds, and the client would go on predicting with them.
        let gone: Vec<&'static str> = {
            let g = &self.guests[i];
            g.sent_effects
                .iter()
                .filter(|s| !g.effects.list.iter().any(|e| e.id == s.id))
                .map(|s| s.id)
                .collect()
        };
        for id in gone {
            if let Some(effect) = self
                .sync
                .id("minecraft:mob_effect", crate::brewing::namespaced(id))
            {
                let g = &self.guests[i];
                g.send(&C::RemoveMobEffect(play::RemoveMobEffect {
                    id: g.entity_id,
                    effect,
                }));
            }
        }
        let recentered = self.guests[i]
            .center
            .is_some_and(|c| c != self.guests[i].view_chunk());
        if recentered {
            self.update_view(i, self.chunk_watches.recording());
        }
        let g = &self.guests[i];
        g.send(&C::GameEvent(play::GameEvent {
            event: game_event::CHANGE_GAME_MODE,
            param: mode as f32,
        }));
        g.send(&g.abilities_packet());
        g.send(&C::SetHeldSlot(play::SetHeldSlot {
            slot: g.selected as i32,
        }));
        self.resend_teleport(i, None);
        self.send_active_effects(i);
        self.send_inventory(i);
        // The login sent the book of this server's file; the import may have brought another
        // (`ServerRecipeBook.sendInitialRecipeBook` replaces what the client has).
        self.send_initial_recipe_book(i);
        self.sync_tab_list(i);
        recentered
    }
    /// Places the held player at `i`: it is simulated, shown to the others and takes part from
    /// the next tick, when its first tick does what a new player's does (health, experience,
    /// advancements). Everyone gets its player-list entry, since everyone will be sent its entity
    /// (a client adds a player's entity only with its list entry); `announce` is the join line.
    pub fn place_arrival(&mut self, i: usize, announce: bool) {
        if !self.guests[i].held || self.guests[i].placed {
            return;
        }
        let guest = &self.guests[i];
        crate::data_maps_net::reload_connection(&guest.sender, guest.brand == "horizon");
        let (name, uuid, mode) = {
            let g = &self.guests[i];
            (g.name.clone(), g.uuid, g.game_mode)
        };
        if announce {
            let line = self.joined_line(uuid, &name);
            self.tell_who_sees(uuid, SystemLine::Join, line);
        }
        self.guests.update(i, |g| {
            g.held = false;
            g.imported = false;
            g.placed = true;
            g.placed_at = self.ticks;
            g.level_entered = self.ticks;
            g.loading_exempt_until = self.ticks + super::guest::LOADING_GRACE;
            g.last_reported = (g.position, [g.yaw, g.pitch]);
        });
        self.publish_guest(&self.guests[i]);
        self.release_login(i);
        self.sync_tab_lists();
        // Its own entry is the login's: what the import changed of it.
        self.guests[i].send(&C::PlayerInfoUpdate(play::PlayerInfoUpdate {
            actions: Self::INFO_ACTIONS & !1,
            entries: vec![self.player_info(uuid, &name, mode, 0)],
        }));
    }
    /// The guest index of the player `uuid` placed from the hand-over `id` (its import or
    /// confirmation committed): a retry of either, whose reply was lost, is answered the same.
    pub fn placed_arrival(&self, uuid: u128, id: u128) -> Option<usize> {
        self.guests
            .find_index_by_uuid(uuid, |g| g.placed && g.arrival_handover == Some(id))
    }
    /// The guest index of the held player `uuid` whose record of the hand-over `id` was
    /// imported, and that has not been dropped or kicked meanwhile.
    pub fn imported_arrival(&self, uuid: u128, id: u128) -> Result<usize, &'static str> {
        let Some(i) = self
            .guests
            .find_index_by_uuid(uuid, |g| g.held && !g.placed)
        else {
            return Err("no player with that unique id is held");
        };
        let g = &self.guests[i];
        if !g.left_reason.is_empty() {
            Err("that player is leaving")
        } else if !g.imported {
            Err("that player is held but its record has not been imported")
        } else if g.arrival_handover != Some(id) {
            Err("that player's record is of another hand-over")
        } else {
            Ok(i)
        }
    }
    /// Places the held player `uuid` whose record was imported without placing it
    /// (`player-confirm`). Returns whether the others were told it came, as the import asked.
    /// Refuses placement once the server has begun to stop, leaving the arrival held.
    ///
    /// What the client did since the import was not acted on, so it is put back where the
    /// server has it: the position to confirm again and the inventory.
    pub fn confirm_arrival(&mut self, uuid: u128, id: u128) -> Result<bool, &'static str> {
        if self.transfers.as_ref().is_some_and(|t| t.stopping) {
            return Err(super::arrivals::STOPPING);
        }
        let i = self.imported_arrival(uuid, id)?;
        let announce = self.guests[i].arrival_announce;
        self.resend_teleport(i, None);
        self.send_inventory(i);
        self.place_arrival(i, announce);
        Ok(announce)
    }
    /// `ServerPlayer.sendPostEffects`: the player's `/posteffect` chains.
    pub fn send_post_effects(&mut self, i: usize) {
        self.guests.update(i, |g| {
            g.post_effects_dirty = false;
            let effects = g.post_effects.clone();
            g.send(&C::PostEffects(play::PostEffects { effects }));
        })
    }
    /// ClientboundUpdateMobEffectPacket for one of the guest's effects.
    pub(super) fn send_effect(
        &mut self,
        i: usize,
        e: &EffectInstance,
        blend: bool,
    ) -> Option<SentEffect> {
        let effect = self
            .sync
            .id("minecraft:mob_effect", crate::brewing::namespaced(e.id))?;
        let flags = PlayerEffects::flags(e);
        let g = &self.guests[i];
        g.send(&C::UpdateMobEffect(play::UpdateMobEffect {
            id: g.entity_id,
            effect,
            amplifier: e.amplifier,
            duration: e.duration,
            flags: flags | if blend { 8 } else { 0 },
        }));
        Some(SentEffect {
            id: e.id,
            amplifier: e.amplifier,
            flags,
            duration: e.duration,
            tick_count: g.effects.tick_count,
        })
    }
    /// PlayerList.sendActivePlayerEffects: every effect, unblended, when the
    /// player is placed (or respawns).
    pub fn send_active_effects(&mut self, i: usize) {
        let effects = self.guests[i].effects.list.clone();
        let sent = effects
            .iter()
            .filter_map(|e| self.send_effect(i, e, false))
            .collect();
        {
            let value = sent;
            self.guests.update(i, |guest| guest.sent_effects = value);
        }
    }
    /// ServerPlayer.onEffectAdded (blended), onEffectUpdated and
    /// onEffectsRemoved, from what changed since the client was told: an
    /// effect that only counted down is not sent again, except at every
    /// 600 ticks left (`LivingEntity.tickEffects`).
    /// `sync_effects` for every player at once: what a command changed
    /// leaves with its feedback (ServerPlayer.onEffectAdded sends at once),
    /// not after the tick's countdown.
    pub fn sync_all_effects(&mut self) {
        for i in 0..self.guests.len() {
            if self.guests[i].placed {
                self.sync_effects(i);
            }
        }
    }
    pub(super) fn sync_effects(&mut self, i: usize) {
        let g = &self.guests[i];
        let now = g.effects.tick_count;
        let needs_update = |e: &EffectInstance, s: &SentEffect| {
            let ticked = now.wrapping_sub(s.tick_count);
            let expected = if s.duration == -1 {
                -1
            } else {
                s.duration - ticked
            };
            let refresh = ticked > 0 && e.duration > 0 && e.duration % 600 == 0;
            s.amplifier != e.amplifier
                || s.flags != PlayerEffects::flags(e)
                || e.duration != expected
                || refresh
        };
        // Keep the original send ticks. Order matters too: a later clear removes
        // effects in sent order, and the diff below appends updates last.
        if g.effects.list.len() == g.sent_effects.len()
            && g.effects
                .list
                .iter()
                .zip(&g.sent_effects)
                .all(|(e, s)| e.id == s.id && !needs_update(e, s))
        {
            return;
        }
        let mut sent = Vec::with_capacity(g.effects.list.len());
        let mut changes = Vec::new();
        for e in &g.effects.list {
            match g.sent_effects.iter().find(|s| s.id == e.id) {
                None => changes.push((e.clone(), true)),
                Some(s) if needs_update(e, s) => changes.push((e.clone(), false)),
                Some(s) => sent.push(s.clone()),
            }
        }
        let removed: Vec<&'static str> = g
            .sent_effects
            .iter()
            .filter(|s| g.effects.get(s.id).is_none())
            .map(|s| s.id)
            .collect();
        for id in removed {
            let Some(effect) = self
                .sync
                .id("minecraft:mob_effect", crate::brewing::namespaced(id))
            else {
                continue;
            };
            let g = &self.guests[i];
            g.send(&C::RemoveMobEffect(play::RemoveMobEffect {
                id: g.entity_id,
                effect,
            }));
        }
        for (e, added) in changes {
            sent.extend(self.send_effect(i, &e, added));
        }
        {
            let value = sent;
            self.guests.update(i, |guest| guest.sent_effects = value);
        }
    }
    /// PlayerList.sendPlayerPermissionLevel: the op level as an entity event
    /// (24 + level), then the commands that level may use.
    pub(super) fn send_permission_level(&self, i: usize) {
        self.send_level_event(i);
        self.send_commands(i);
    }
    /// The operator level entity event alone (`EntityEvent` 24 to 28), without the command tree.
    pub(super) fn send_level_event(&self, i: usize) {
        let g = &self.guests[i];
        g.send(&C::EntityEvent(play::EntityEvent {
            id: g.entity_id,
            event: 24 + g.permission.min(4) as i8,
        }));
    }
    /// The permissions changed: tell everyone their level and commands again.
    pub fn resend_commands(&mut self) {
        self.refresh_permissions();
        // Players of one level with the same commands left out share one built tree.
        let mut shared = selector_sync::SharedTrees::default();
        for i in 0..self.guests.len() {
            if self.guests[i].placed {
                self.send_level_event(i);
                self.send_commands_shared(i, &mut shared);
            }
        }
    }
    /// Every guest's level from the operator list and the settings, the first
    /// half of [`Hub::resend_commands`].
    pub fn refresh_permissions(&mut self) {
        for i in 0..self.guests.len() {
            let value = self.default_permission(self.guests[i].uuid);
            let changed = self.guests.update(i, |guest| {
                let changed = guest.permission != value;
                guest.permission = value;
                changed
            });
            if changed && self.guests[i].placed && self.guests[i].participates_online() {
                self.publish_guest(&self.guests[i]);
            }
        }
    }
    /// The names of the root commands the tree `conn`'s player would get
    /// holds (before the mods take any out), in the tree's order.
    pub fn command_names(&self, conn: u32) -> Vec<String> {
        let Some(g) = self.guest(conn) else {
            return Vec::new();
        };
        let packet = self.commands_packet(g.permission);
        packet
            .nodes
            .get(packet.root as usize)
            .map(|root| {
                root.children
                    .iter()
                    .filter_map(|&c| packet.nodes.get(c as usize))
                    .map(|n| n.name.clone())
                    .collect()
            })
            .unwrap_or_default()
    }
    /// Whether vanilla's command tree has a command of this name.
    pub fn vanilla_command(&self, name: &str) -> bool {
        self.sync.commands.as_ref().is_some_and(|t| t.has(name))
            || (name == "antidupe" && self.provenance_on())
    }
    /// The key [`Hub::set_mod_commands`] last had: the game compares it
    /// with its server mods' each tick.
    pub fn mod_commands_key(&self) -> Option<u64> {
        self.mod_commands.1
    }
    /// [`Hub::set_mod_commands`] without sending: true when the tree changed.
    /// The caller sends the trees itself (`native_refresh_commands` first asks
    /// the mods which root commands each player keeps).
    pub fn store_mod_commands(&mut self, key: u64, commands: serde_json::Value) -> bool {
        let changed = self.mod_commands.0 != commands;
        self.mod_commands = (commands, Some(key));
        changed
    }
    /// The command tree a player of this permission level gets.
    pub(super) fn commands_packet(&self, permission: u8) -> play::Commands {
        match &self.sync.commands {
            Some(tree) => {
                let dedicated = !self.config.integrated;
                let mut extra = super::commands::with_session_tools(&self.mod_commands.0);
                if let Some(sink) = self.provenance() {
                    super::commands::with_provenance_tools(
                        &mut extra,
                        sink.alert_level().max(1),
                        self.quarantine_enabled(),
                    );
                }
                if let Some(level) = self.anticheat_command_level() {
                    super::commands::with_anticheat_tools(&mut extra, level);
                }
                tree.packet_with_features(
                    permission,
                    dedicated,
                    &self.sync.builtin,
                    &extra,
                    &self.sync.features,
                    &self.rule_registry,
                )
            }
            None => play::Commands {
                nodes: vec![play::CommandNode {
                    kind: 0,
                    executable: false,
                    restricted: false,
                    children: Vec::new(),
                    redirect: None,
                    name: String::new(),
                    parser: None,
                    suggestions: None,
                }],
                root: 0,
            },
        }
    }
    /// ServerGamePacketListenerImpl.teleport: move the client and wait for its confirmation.
    pub fn teleport(&mut self, i: usize, position: Option<[f64; 3]>) {
        self.reset_flying_ticks(i);
        self.anticheat_grace(i, horizon_anticheat::GraceReason::Teleport);
        self.teleport_relative(i, position, 0);
    }
    /// `ServerPlayer.teleportTo`'s `resetFlyingTicks`. The floating of the move before the teleport
    /// ends with it too: the moves until the client confirms are dropped, so nothing would end it,
    /// and a teleport far away (`/rtp`) whose confirmation came late was kicked for flying.
    pub(super) fn reset_flying_ticks(&mut self, i: usize) {
        let ticks = self.ticks;
        self.guests.update(i, |g| {
            g.above_ground_ticks = 0;
            g.client_is_floating = false;
            g.hover_excused = false;
            g.unsent_exempt_until = ticks + super::guest::ARRIVAL_GRACE;
        });
    }
    /// `ServerGamePacketListenerImpl.teleport` alone (a refused or too fast
    /// move, a teleport sent again): the flying ticks go on.
    pub(in crate::lan) fn resend_teleport(&mut self, i: usize, position: Option<[f64; 3]>) {
        self.teleport_relative(i, position, 0);
    }
    /// A teleport to `position` that keeps the player's motion and look
    /// (`Relative.DELTA` and `Relative.ROTATION`: an End gateway's).
    pub fn teleport_keeping_motion(&mut self, i: usize, position: [f64; 3]) {
        self.reset_flying_ticks(i);
        self.anticheat_grace(i, horizon_anticheat::GraceReason::Teleport);
        use play::relative::{DELTA_X, DELTA_Y, DELTA_Z, ROTATE_DELTA, X_ROT, Y_ROT};
        let relatives = Y_ROT | X_ROT | DELTA_X | DELTA_Y | DELTA_Z | ROTATE_DELTA;
        self.teleport_relative(i, Some(position), relatives);
    }
    /// A command's teleport to `position` (`ServerGamePacketListenerImpl.teleport`
    /// with `TeleportCommand.performTeleport`'s relatives): the motion of a
    /// relative axis is kept (`Relative.DELTA_*`, from `Relative.direction`),
    /// an absolute axis is a zero change.
    pub fn teleport_command(&mut self, i: usize, position: [f64; 3], delta: [bool; 3]) {
        use play::relative::{DELTA_X, DELTA_Y, DELTA_Z};
        let mut relatives = 0;
        if delta[0] {
            relatives |= DELTA_X;
        }
        if delta[1] {
            relatives |= DELTA_Y;
        }
        if delta[2] {
            relatives |= DELTA_Z;
        }
        self.reset_flying_ticks(i);
        self.anticheat_grace(i, horizon_anticheat::GraceReason::Teleport);
        self.teleport_relative(i, Some(position), relatives);
    }
    /// A rider's own teleport when its vehicle is teleported
    /// (`Entity.teleportSameDimension`'s passenger transition): the position,
    /// the rotation the vehicle turned it by (absolute, as
    /// `ServerPlayer.teleport` sends it), and its motion kept
    /// (`Relative.DELTA`).
    pub fn teleport_rider(&mut self, i: usize, position: [f64; 3]) {
        self.reset_flying_ticks(i);
        self.anticheat_grace(i, horizon_anticheat::GraceReason::Teleport);
        use play::relative::{DELTA_X, DELTA_Y, DELTA_Z};
        self.teleport_relative(i, Some(position), DELTA_X | DELTA_Y | DELTA_Z);
    }
    /// Relative axes stay put on a teleport without an explicit offset.
    pub(super) fn teleport_relative(
        &mut self,
        i: usize,
        position: Option<[f64; 3]>,
        relatives: i32,
    ) {
        self.teleport_offset(i, position, relatives, [0.0; 3]);
    }
    /// ClientboundSetDefaultSpawnPositionPacket for the level's respawn data:
    /// the world spawn with the dimension it was set in, wherever the player is.
    pub fn default_spawn(&self, dimension: &str, spawn: [f64; 3], angle: [f32; 2]) -> C {
        C::SetDefaultSpawnPosition(play::SetDefaultSpawnPosition {
            pos: play::GlobalPos {
                dimension: dimension.into(),
                pos: [
                    spawn[0].floor() as i32,
                    spawn[1].floor() as i32,
                    spawn[2].floor() as i32,
                ],
            },
            yaw: angle[0],
            pitch: angle[1],
        })
    }
    /// `Level.isRaining` for the level in place (`dimension`): the level
    /// can have weather (sky light, no ceiling, not the End) and its rain
    /// level at partial tick 1.0 is above 0.2. The raining flag alone
    /// differs during the ~20-80 tick transitions (the level moves
    /// 0.01/tick toward the flag's target), so a joiner is told the rain
    /// by the level, as `PlayerList.sendLevelInfo` tells it.
    pub(super) fn level_is_raining(&self, world: &World) -> bool {
        level_is_raining(&self.config.dimension, world)
    }
    /// PlayerList.sendLevelInfo; `load_start` false holds back
    /// LEVEL_CHUNKS_LOAD_START for a player who has no position yet
    /// ([`Self::land`] sends it).
    pub(super) fn send_level_info(&mut self, i: usize, ctx: &TickCtx, load_start: bool) {
        let spawn = ctx.spawn;
        let g = &self.guests[i];
        if self.sync_attachments {
            queue_snapshots(
                &mut self.attachment_snapshots,
                g.uuid,
                [Holder::Level, Holder::Player(g.uuid)],
            );
        }
        g.send(&C::InitializeBorder(super::border::initialize(ctx.border)));
        // A mod's time and weather for the player (`Player#setPlayerTime`, `setPlayerWeather`)
        // are theirs here too, as the level's updates leave them out.
        g.send(&self.time_packet_for(ctx.world, ctx.clock_rate, g.time_override));
        g.send(&self.default_spawn(ctx.spawn_dimension, spawn, ctx.spawn_angle));
        let w = &ctx.world.weather;
        let weather = match g.weather_override {
            Some((rain, thunder)) => Some((rain > 0.0, rain, thunder)),
            None => self.level_is_raining(ctx.world).then_some((
                true,
                w.rain_level.1,
                w.thunder_level.1,
            )),
        };
        if let Some((raining, rain, thunder)) = weather {
            g.send(&C::GameEvent(play::GameEvent {
                event: if raining {
                    game_event::START_RAINING
                } else {
                    game_event::STOP_RAINING
                },
                param: 0.0,
            }));
            g.send(&C::GameEvent(play::GameEvent {
                event: game_event::RAIN_LEVEL,
                param: rain,
            }));
            g.send(&C::GameEvent(play::GameEvent {
                event: game_event::THUNDER_LEVEL,
                param: thunder,
            }));
        }
        if load_start {
            g.send(&C::GameEvent(play::GameEvent {
                event: game_event::LEVEL_CHUNKS_LOAD_START,
                param: 0.0,
            }));
        }
        // TickRateManager.updateJoiningPlayer.
        g.send(&ticking_state(ctx.tick_rate, ctx.tick_frozen));
        g.send(&C::TickingStep(play::TickingStep {
            steps: ctx.tick_steps.remaining,
        }));
    }
    /// ServerClockManager.createFullSyncPacket: every clock. Horizon keeps the
    /// overworld clock (the day time); the End's clock runs with the game
    /// time. Clocks do not advance without the advance_time rule.
    pub(in crate::lan) fn time_packet(&self, world: &World, rate: f32) -> C {
        self.time_packet_for(world, rate, None)
    }
    /// [`Self::time_packet`] for a player a mod gave a time of their own (`Guest::time_override`):
    /// the clock their level follows reads `ticks` more than the level's (`relative`) or stands
    /// at `ticks` with no rate.
    pub(in crate::lan) fn time_packet_for(
        &self,
        world: &World,
        rate: f32,
        time: Option<(i64, bool)>,
    ) -> C {
        let overworld = self
            .sync
            .id("minecraft:world_clock", "minecraft:overworld")
            .unwrap_or(0);
        let level_clock = self.level_clock.as_ref().and_then(|(name, rate, partial)| {
            Some((
                self.sync.id("minecraft:world_clock", name)?,
                *rate,
                *partial,
            ))
        });
        let mut clocks: Vec<_> = self
            .clock_ids
            .iter()
            .map(|&id| {
                if let Some(&(total_ticks, partial_tick, clock_rate)) = self
                    .sync
                    .dynamic
                    .name("minecraft:world_clock", id)
                    .and_then(|name| self.clocks.get(name))
                {
                    play::ClockState {
                        clock: id,
                        total_ticks,
                        partial_tick,
                        rate: clock_rate,
                    }
                } else if id == overworld {
                    play::ClockState {
                        clock: id,
                        total_ticks: self.overworld_day.unwrap_or(world.day_time),
                        partial_tick: self.overworld_partial,
                        rate,
                    }
                } else if let Some((_, level_rate, level_partial)) =
                    level_clock.filter(|(clock, _, _)| *clock == id)
                {
                    play::ClockState {
                        clock: id,
                        total_ticks: world.day_time,
                        partial_tick: level_partial,
                        rate: level_rate,
                    }
                } else {
                    play::ClockState {
                        clock: id,
                        total_ticks: world.end_clock,
                        partial_tick: self.end_partial,
                        rate: if rate > 0.0 { 1.0 } else { 0.0 },
                    }
                }
            })
            .collect();
        // `Player#setPlayerTime`: the clock this player's level follows is the mod's.
        if let Some((ticks, relative)) = time {
            let visible = level_clock.map_or(overworld, |(clock, _, _)| clock);
            if let Some(clock) = clocks.iter_mut().find(|c| c.clock == visible) {
                if relative {
                    clock.total_ticks = clock.total_ticks.wrapping_add(ticks);
                } else {
                    clock.total_ticks = ticks;
                    clock.rate = 0.0;
                }
            }
        }
        C::SetTime(play::SetTime {
            game_time: world.game_time,
            clocks,
        })
    }
    /// ServerPlayer.initInventoryMenu / sendAllDataToRemote for the inventory menu.
    /// ClientboundPlaceGhostRecipePacket: the recipe `id` faded into the
    /// guest's menu `container`, whose items were missing.
    pub fn send_ghost_recipe(&mut self, conn: u32, container: i32, id: &str) {
        let Some(display) = self.sync.advancements.ghost_display(id, &self.sync) else {
            return;
        };
        self.send_to(
            conn,
            &C::PlaceGhostRecipe(horizon_protocol::packets::recipes::PlaceGhostRecipe {
                container,
                display,
            }),
        );
    }
    pub fn send_inventory(&mut self, i: usize) {
        let items: Vec<Option<ItemStack>> = (0..46).map(|s| self.guests[i].menu_slot(s)).collect();
        let net: Vec<_> = items.iter().map(|s| self.stack(s)).collect();
        let carried = self.guests[i].carried.clone();
        let carried_net = self.stack(&carried);
        self.guests.update(i, |g| {
            g.menu_state = (g.menu_state + 1) & 0x7FFF;
            g.send(&C::ContainerSetContent(play::ContainerSetContent {
                container: 0,
                state: g.menu_state,
                items: net,
                carried: carried_net,
            }));
            g.menu_sent = items;
            // `broadcastFullState` also tells the carried stack.
            g.sent_carried = Some(carried);
            g.sent_selected = g.selected;
        })
    }
    /// `ServerRecipeBook.sendInitialRecipeBook`: each book's open and
    /// filtering flags, then every known recipe.
    pub(super) fn send_initial_recipe_book(&self, i: usize) {
        let g = &self.guests[i];
        for packet in initial_recipe_book_packets(&self.sync, &g.recipe_book) {
            g.send(&packet);
        }
    }
    /// `PlayerList.reloadResources` (`/reload`): every player's advancements
    /// reload against the new data, then everyone gets the tags, and each
    /// player the recipes and their recipe book again.
    pub fn reload_resources(&mut self, sync: Arc<SyncData>, owners: &mut AdvancementOwners<'_>) {
        self.lan.shared.set_sync(sync.clone());
        self.sync = sync.clone();
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_millis() as i64);
        for i in 0..self.guests.len() {
            // Converted under the old registries, even if advancements are not loaded.
            self.guests
                .update(i, |g| g.equipment_cache = Default::default());
            // PlayerAdvancements.reload: isFirstPacket again, the progress
            // read against the new tree; a player whose advancements were
            // never loaded does that on their first tick.
            if !self.guests[i].advancements_loaded {
                continue;
            }
            self.guests.update(i, |g| {
                g.advancements_visible.clear();
                g.quiet_advancements.clear();
            });
            let Some(state) = owners.state(&mut self.guests, i) else {
                continue;
            };
            state.changed.clear();
            if self.mods_loaded {
                sync.advancements.prune_progress(state.progress);
                let grants = sync.advancements.tick_candidates(state.progress);
                let g = &self.guests[i];
                self.native_advancement_grants.push(TickGrants {
                    conn: g.conn,
                    player: g.uuid,
                    entity_id: g.entity_id,
                    name: g.name.clone(),
                    now_millis: now,
                    first_tick: false,
                    grants,
                    sync: sync.clone(),
                });
            } else {
                let mut granted = Vec::new();
                if let Some(add) =
                    sync.advancements
                        .reload(&sync, now, state.progress, state.book, &mut granted)
                {
                    self.guests[i].send(&raw(ids::RECIPE_BOOK_ADD, add));
                }
            }
        }
        if self.mods_loaded {
            self.native_reload_pending = true;
            return;
        }
        self.finish_reload_resources(owners);
    }
    /// Finish a reload only after its tick grants and their hooks have run.
    pub fn finish_reload_resources(&mut self, owners: &mut AdvancementOwners<'_>) {
        self.native_reload_pending = false;
        let sync = self.sync.clone();
        // broadcastAll(ClientboundUpdateTagsPacket).
        self.broadcast(&C::UpdateTags(sync.tags.clone()));
        // For each player: ClientboundUpdateRecipesPacket, then sendInitialRecipeBook.
        for i in 0..self.guests.len() {
            if !self.guests[i].placed {
                continue;
            }
            self.guests[i].send(&raw(ids::UPDATE_RECIPES, sync.recipes.clone()));
            if self.guests[i].brand == "horizon" {
                super::recipes::send_content(&self.guests[i]);
            }
            if let Some(state) = owners.state(&mut self.guests, i) {
                let packets = initial_recipe_book_packets(&sync, state.book);
                for packet in packets {
                    self.guests[i].send(&packet);
                }
            }
        }
    }
    pub(super) fn advancement_task_guest(&self, task: &TickGrants) -> Option<usize> {
        if !Arc::ptr_eq(&self.sync, &task.sync) {
            return None;
        }
        self.guests.find_index_by_conn(task.conn, |g| {
            g.uuid == task.player && g.entity_id == task.entity_id
        })
    }
    /// The task's player's progress, from the same owner used for its mutation.
    pub fn advancement_task_progress<R>(
        &mut self,
        task: &TickGrants,
        owners: &mut AdvancementOwners<'_>,
        read: impl FnOnce(&crate::advancements::Progress) -> R,
    ) -> Option<R> {
        let i = self.advancement_task_guest(task)?;
        let state = owners.state(&mut self.guests, i)?;
        Some(read(state.progress))
    }
    /// Grant one queued criterion. The caller fires its hook before `reward_native_tick`.
    pub fn grant_native_tick(
        &mut self,
        task: &TickGrants,
        grant: &super::advancements::CriterionGrant,
        owners: &mut AdvancementOwners<'_>,
    ) -> Option<bool> {
        let i = self.advancement_task_guest(task)?;
        let state = owners.state(&mut self.guests, i)?;
        task.sync
            .advancements
            .grant_tick(state.progress, grant, task.now_millis)
    }
    /// Apply rewards for the grant that completed the advancement, after its hook returns.
    pub fn reward_native_tick(
        &mut self,
        task: &TickGrants,
        grant: &super::advancements::CriterionGrant,
        owners: &mut AdvancementOwners<'_>,
    ) {
        let Some(i) = self.advancement_task_guest(task) else {
            return;
        };
        let Some(state) = owners.state(&mut self.guests, i) else {
            return;
        };
        // The caller admits only the completing grant that survived its listeners.
        if let Some(add) =
            task.sync
                .advancements
                .reward_tick(&task.sync, state.progress, state.book, grant)
        {
            self.guests[i].send(&raw(ids::RECIPE_BOOK_ADD, add));
        }
    }
    /// Send the first advancement snapshot after all its grants and hooks.
    pub fn finish_native_first_tick(
        &mut self,
        task: &TickGrants,
        fresh: &[super::advancements::CriterionGrant],
        owners: &mut AdvancementOwners<'_>,
    ) {
        if !task.first_tick {
            return;
        }
        let Some(i) = self.advancement_task_guest(task) else {
            return;
        };
        let Some(state) = owners.state(&mut self.guests, i) else {
            return;
        };
        let mut unlocked = std::mem::take(state.unlocked);
        unlocked.retain(|id| state.book.knows(id));
        let add = task.sync.advancements.recipes_added(&unlocked, &task.sync);
        let (update, visible) = task.sync.advancements.first_snapshot(
            &task.sync,
            state.progress,
            fresh,
            task.now_millis,
        );
        state.changed.clear();
        self.guests.update(i, |guest| {
            if let Some(add) = add {
                guest.send(&raw(ids::RECIPE_BOOK_ADD, add));
            }
            guest.send(&raw(ids::UPDATE_ADVANCEMENTS, update));
            guest.advancements_visible = visible;
            guest.quiet_advancements.clear();
        });
    }
    /// `PlayerAdvancements.flushDirty` and the recipes the player unlocked
    /// since (`ServerRecipeBook.addRecipes`), once the player's first tick
    /// has sent their advancements.
    pub fn flush_progress(&mut self, conn: u32) {
        if let Some(i) = self.guests.connection_index(conn)
            && self.guests[i].sent_health.is_some()
        {
            self.flush_advancements(i, true);
            // ServerPlayer.doTick: sendPostEffects when postEffectsDirty.
            if self.guests[i].post_effects_dirty {
                self.send_post_effects(i);
            }
        }
    }
    pub(super) fn flush_advancements(&mut self, i: usize, show: bool) {
        let sync = self.sync.clone();
        self.guests.update(i, |g| {
            let mut unlocked = std::mem::take(&mut g.recipes_unlocked);
            // A recipe given and taken before this flush must not reappear.
            unlocked.retain(|id| g.recipe_book.knows(id));
            if let Some(add) = sync.advancements.recipes_added(&unlocked, &sync) {
                g.send(&raw(ids::RECIPE_BOOK_ADD, add));
            }
            let mut changed = std::mem::take(&mut g.advancements_changed);
            // ClientAdvancements.update has one show flag per packet. Keep
            // other completions in the same tick eligible for their toasts.
            // The initial snapshot already suppresses every toast.
            if !g.quiet_advancements.is_empty() {
                let mut quiet = std::mem::take(&mut g.quiet_advancements);
                if show && !g.advancements_visible.is_empty() {
                    quiet.retain(|index| changed.remove(index));
                    if let Some(update) = sync.advancements.update(
                        &sync,
                        &g.advancements,
                        &mut g.advancements_visible,
                        &quiet,
                        false,
                    ) {
                        g.send(&raw(ids::UPDATE_ADVANCEMENTS, update));
                    }
                }
            }
            if let Some(update) = sync.advancements.update(
                &sync,
                &g.advancements,
                &mut g.advancements_visible,
                &changed,
                show,
            ) {
                g.send(&raw(ids::UPDATE_ADVANCEMENTS, update));
            }
        })
    }
    /// ClientboundAwardStatsPacket (`ServerStatsCounter.sendStats`): each
    /// statistic as its type and value by network id (`Stat.STREAM_CODEC`),
    /// then its count. Statistics the registries don't know are left out.
    pub fn send_stats(&self, conn: u32, stats: &[(String, String, i32)]) {
        let known: Vec<(i32, i32, i32)> = stats
            .iter()
            .filter_map(|(ty, key, count)| {
                let values = match ty.as_str() {
                    "minecraft:mined" => "minecraft:block",
                    "minecraft:killed" | "minecraft:killed_by" => "minecraft:entity_type",
                    "minecraft:custom" => "minecraft:custom_stat",
                    _ => "minecraft:item",
                };
                Some((
                    self.sync.id("minecraft:stat_type", ty)?,
                    self.sync.id(values, key)?,
                    *count,
                ))
            })
            .collect();
        let mut w = horizon_protocol::buf::Writer::new();
        w.varint(known.len() as i32);
        for (ty, value, count) in known {
            w.varint(ty);
            w.varint(value);
            w.varint(count);
        }
        self.send_to(conn, &raw(ids::AWARD_STATS, w.data));
    }
}

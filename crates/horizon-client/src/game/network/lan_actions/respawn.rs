use super::*;
use crate::game::api_values::TryIntoApi;
use horizon_client::lan::guest::AfterArrival;

impl Game<'_> {
    pub(in crate::game) fn guest_respawn(&mut self, conn: u32) {
        let Some(host) = self.lan.as_ref() else {
            return;
        };
        let Some(i) = host.hub.guests.iter().position(|g| g.conn == conn) else {
            return;
        };
        // The guest's own bed, else the world spawn: never the host's bed.
        let world = self.world_spawn_position();
        let spawn = host.hub.guests[i].spawn.unwrap_or(world);
        if !host.hub.guests[i].dead {
            return;
        }
        // A player of a resident region respawns in it, when the respawn point is in the region's level: the
        // chunks round the world spawn are theirs to load (the split, merge or hand-off that follows takes the
        // player to the region that has them). A respawn point in another level is a trip between levels: the
        // dead player is handed to the server thread's game, which respawns them there at the start of this
        // level's next pass (`Game::deliver_respawn_handoffs`); no region comes home for it.
        let respawn_dim = host.hub.guests[i]
            .respawn_elsewhere
            .as_ref()
            .map_or(crate::game::Dim::Overworld, |saved| {
                RespawnConfig::from_saved(saved).dim
            });
        if (self.regions.worker || self.regions.link.is_some())
            && (respawn_dim != self.dim || host.hub.guests[i].dimension != self.dim.id())
        {
            let dim = self.dim;
            let position = host.hub.guests[i].position;
            self.guest_close_menus_and_tell(conn);
            let Some(kit) = self.take_player_kit(conn, dim) else {
                return;
            };
            self.bind_lan_residents();
            self.regions.conns_dirty = true;
            let sent = self.regions.tasks.hand_off(
                crate::game::region_tasks::HandOff {
                    kit,
                    from: dim,
                    arrival: crate::game::region_tasks::Arrival {
                        dim,
                        position,
                        rotation: None,
                        keep_motion: false,
                    },
                    trip: None,
                    respawn: true,
                },
                self.regions.abandoned.as_deref(),
            );
            self.handed_over(conn, sent);
            return;
        }
        let (uuid, entity_id) = (host.hub.guests[i].uuid, host.hub.guests[i].entity_id);
        let original = self.capture_original_player(conn);
        // PlayerList.respawn replaces the player, retaining only opted-in data.
        if let Some(attachments) = self
            .lan
            .as_mut()
            .and_then(|host| host.hub.guests.attachments_mut(conn))
            && let Ok(copy) = attachments.copy_on_death()
        {
            attachments.replace_contents(copy);
        }
        // NeoForge's clone keeps only the `PlayerPersisted` part of a mod's saved compound.
        self.keep_only_player_persisted(conn);
        self.reinitialize_server_player(uuid, conn);
        // The new `ServerPlayer` is filed where it is placed, untold.
        self.entity_section_forget(entity_id as u32);
        // PlayerList.respawn removes the dead player (Player.remove).
        // `LivingEntity.remove` rechecks the combat tracker, so a fight
        // death ended leaves combat here, before the Respawn packet.
        let combat_duration = self
            .guest_combat
            .get_mut(&conn)
            .and_then(|tracker| tracker.take_death_leave());
        if let Some(duration) = combat_duration
            && let Some(host) = self.lan.as_ref()
        {
            host.hub.send_to(
                conn,
                &C::PlayerCombatEnd(play::PlayerCombatEnd { duration }),
            );
        }
        self.guest_body_removed(i);
        // AbstractContainerScreen.tick / ServerPlayer.closeContainer: the dead
        // player's open container goes with it, so a chest's lid (its opener
        // count) falls instead of staying up for a player who is gone.
        self.guest_close_menus_and_tell(conn);
        // `findRespawnDimension`'s level: the world spawn's, unless the guest
        // has a point of its own.
        let world_spawn_dimension = self.world_spawn_dimension();
        let Some(host) = self.lan.as_mut() else {
            return;
        };
        // PlayerList.respawn builds a new `ServerPlayer`, whose `lastEquipmentItems` starts
        // empty: the mods hear each worn item again from empty (`native_players_equipment`).
        // Its item cooldowns (an ender pearl's, a disabled shield's) start empty too.
        if let Some(play) = host.play.get_mut(&conn) {
            play.equipment_heard = None;
            play.inventory_heard = None;
            play.level_up_sound = Default::default();
            play.forget_item_cooldowns();
        }
        // PlayerList.respawn: a server's player comes back in its respawn
        // point's level: the Overworld, where the world spawn and beds are,
        // or another one's anchor or forced point, which its block resolves
        // once the level has loaded around it.
        let elsewhere = host.hub.guests[i]
            .respawn_elsewhere
            .as_ref()
            .map(RespawnConfig::from_saved);
        // A stored point without a block is the Overworld's (the save keeps
        // `spawnpoint`'s point there), so the world spawn's level is only for
        // a player with no point at all.
        let level = elsewhere.map_or_else(
            || {
                if host.hub.guests[i].spawn.is_some() {
                    crate::game::Dim::Overworld
                } else {
                    world_spawn_dimension
                }
            },
            |c| c.dim,
        );
        let spawn = elsewhere.map_or(spawn, |c| {
            [
                f64::from(c.pos[0]) + 0.5,
                f64::from(c.pos[1]),
                f64::from(c.pos[2]) + 0.5,
            ]
        });
        // PlayerRespawnPositionEvent: an Overworld forced point needs no
        // block, so it is final now, before the Respawn packet goes out, and
        // a mod's other level or point costs no extra one. A bed or anchor,
        // or the world spawn's column, is final only once its trip arrives
        // (`arrive_server_trips`).
        let forced_spawn = host.hub.guests[i].spawn;
        let point_level = level;
        // The fresh player faces the respawn data's angle when it has no
        // point of its own (`TeleportTransition.createDefault`); a bed or
        // anchor turns it once the block is found.
        let angle = if elsewhere.is_none() {
            self.level.world_spawn_angle
        } else {
            [0.0; 2]
        };
        let found = crate::game::respawn_position::Respawn {
            dim: level,
            at: horizon_core::geometry::Vec3::new(spawn[0], spawn[1], spawn[2]),
            yaw: angle[0],
            pitch: angle[1],
        };
        let decision = (elsewhere.is_none() && forced_spawn.is_some())
            .then(|| self.respawn_position(conn, found, None))
            .flatten();
        let keep_point = decision.is_none_or(|d| d.copy);
        let (level, mut spawn) = match decision {
            Some(d) => (d.to.dim, [d.to.at.x, d.to.at.y, d.to.at.z]),
            None => (level, spawn),
        };
        // A `PlayerRespawnPosition` listener may have removed a fake guest
        // ahead of this one, shifting its row: find it again by connection
        // before indexing the guest list with the stale row.
        let Some(i) = self
            .lan
            .as_ref()
            .and_then(|host| host.hub.guests.iter().position(|g| g.conn == conn))
        else {
            return;
        };
        let Some(host) = self.lan.as_mut() else {
            return;
        };
        let rotation = Some(decision.map_or(angle, |d| [d.to.yaw, d.to.pitch]));
        let back = self.dim;
        let left = crate::game::Dim::from_name(host.hub.guests[i].dimension);
        let away = level != back || host.hub.guests[i].dimension != level.id();
        self.server_trips.retain(|t| !t.is(conn));
        if away && let Err(e) = self.enter_level(level) {
            log::error!("could not open {}: {e}", level.id());
            return;
        }
        // The world spawn of the level in place, whose border may differ from
        // the one the respawn was decided in.
        let world = self.world_spawn_position();
        let Some(host) = self.lan.as_mut() else {
            return;
        };
        if elsewhere.is_none() && host.hub.guests[i].spawn.is_none() {
            spawn = world;
        }
        let (cloned, name) = host.hub.guests.update(i, |g| {
            // restartClientLoadTimerAfterRespawn.
            g.dead = false;
            g.load_timeout = horizon_client::lan::guest::CLIENT_LOADED_TIMEOUT;
            g.loading = true;
            g.death_time = 0;
            g.food = 20;
            g.saturation = 5.0;
            g.sent_health = None;
            g.reset_sent_exhaustion();
            // ServerPlayer.restoreFrom(old, false): the base values come back,
            // and the new player has the max health they give.
            if let Some(m) = g.new_body(false) {
                let m = *m;
                g.logs_kept = Some((m.hurt_log, m.attack_log));
            }
            g.health = g.respawn_health(self.motion);
            let mut xp = Experience {
                level: g.xp_level,
                progress: g.xp_progress,
                total: g.xp_total,
                score: g.score,
            };
            let keep_inventory = self
                .ui
                .rules
                .bool_at(horizon_client::gamerules::vanilla::KEEP_INVENTORY)
                || g.game_mode == SPECTATOR;
            xp.respawn(keep_inventory);
            g.effects = Default::default();
            (g.xp_level, g.xp_progress, g.xp_total, g.score) =
                (xp.level, xp.progress, xp.total, xp.score);
            // PlayerEvent.Clone, at the end of `restoreFrom`: the data is copied,
            // the new player not yet placed.
            (g.uuid, g.name.clone())
        });
        if let Some(original) = original {
            self.with_original_player(original, |game, original| {
                game.native_player_clone(cloned, &name, true, original);
            });
        }
        // sendLevelInfo reads the level's respawn data when it sends, after the
        // Clone hook, which may have moved it.
        let world_spawn = self.world_spawn_position();
        let clock_rate = self.network_clock_rate();
        let defer = self.defers_command_tree();
        let ctx = TickCtx {
            world: &mut self.world,
            entities: &[],
            next_entity: &mut self.next_entity,
            // PlayerList.respawn / sendLevelInfo send level respawn data,
            // independently of the personal destination passed to Hub::respawn.
            spawn: world_spawn,
            spawn_angle: self.level.world_spawn_angle,
            spawn_dimension: self.level.spawn_dimension(),
            sea_level: self.end.locator().map_or(63, |terrain| terrain.sea_level()),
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
        if let Some(host) = self.lan.as_mut() {
            host.hub.respawn_with(i, spawn, rotation, &ctx, !defer);
        }
        let Some(i) = self
            .lan
            .as_ref()
            .and_then(|host| host.hub.guests.iter().position(|g| g.conn == conn))
        else {
            return;
        };
        self.bind_player_attachments(conn, false);
        // ServerGamePacketListenerImpl.handleClientCommand: a hardcore world's
        // respawned player only watches.
        if self.level.hardcore {
            let (uuid, name, from) = {
                let Some(host) = self.lan.as_ref() else {
                    return;
                };
                let g = &host.hub.guests[i];
                (
                    g.uuid,
                    g.name.clone(),
                    crate::game::game_mode::mode_from_id(g.game_mode),
                )
            };
            let (mut cancel, mut to) = (false, GameMode::Spectator);
            if from != GameMode::Spectator {
                self.native_player_game_mode_changed(uuid, &name, from, &mut to, &mut cancel);
                // A redirect to the mode the player has is no change: nothing is sent.
                cancel |= to == from;
            }
            if !cancel && let Some(host) = self.lan.as_mut() {
                host.hub
                    .set_game_mode(conn, to.id(), &self.world, Some(self.collision));
            }
            // A spectator respawning stays one: no change, so no cause.
            if !cancel && from != to {
                self.native_player_game_mode_cause(mod_api::__private::PlayerGameModeCauseCall {
                    player: uuid,
                    name: &name,
                    from,
                    to,
                    cause: "hardcore_death",
                });
            }
        }
        // A deferred tree: the permission nodes are asked with the player in the respawn level and
        // in its game mode (a hardcore spectator), then its tree is sent; a handler or a game mode
        // listener may change the guest list, so the index is found again.
        if defer {
            self.send_tree_with_fresh_nodes(conn);
        }
        let Some(i) = self
            .lan
            .as_ref()
            .and_then(|host| host.hub.guests.iter().position(|g| g.conn == conn))
        else {
            return;
        };
        // PlayerList.respawn: `copyRespawnPosition` hands the new player the
        // old point through `setRespawnPosition`: none, or an Overworld forced
        // point (`spawn`). A point with a block is copied once the block is
        // found. A cancel leaves the new player with none; it still comes
        // back here this time, as vanilla placed it before the copy.
        let Some(host) = self.lan.as_mut() else {
            return;
        };
        if !keep_point {
            // copyOriginalSpawnPosition false: the fresh player has none.
            {
                let value = None;
                host.hub.guests.update(i, |guest| guest.spawn = value);
            }
        } else if let Some(point) = copied_respawn_point(elsewhere.is_some(), forced_spawn) {
            let g = &host.hub.guests[i];
            let (uuid, id, name) = (g.uuid, g.entity_id, g.name.clone());
            let mut cancel = false;
            self.native_player_set_spawn(mod_api::__private::PlayerSetSpawnCall {
                player: uuid,
                player_entity_id: id,
                name: &name,
                dimension: point_level.id(),
                pos: point,
                forced: point.is_some(),
                cancel: &mut cancel,
            });
            if cancel && let Some(host) = self.lan.as_mut() {
                {
                    let value = None;
                    host.hub.guests.update(i, |guest| guest.spawn = value);
                }
            }
        }
        if let Some(config) = elsewhere {
            self.respawn_trip(conn, config);
        } else if forced_spawn.is_none() {
            // TeleportTransition.createDefault: no point of its own, so the
            // world spawn's free column once its chunks have loaded. A resident region's player gets it where
            // they end up holding them, which may be another region (`Game::run_after_arrivals`).
            if self.regions.worker || self.regions.link.is_some() {
                host_after_arrival(self, i, AfterArrival::WorldSpawnTrip);
            } else {
                self.world_spawn_trip(conn, None);
            }
        }
        // PlayerRespawnEvent, at the end of PlayerList.respawn: the player is
        // placed, in their respawn level, with their state swapped in so the
        // helpers reach them (as for native_run_mod_command).
        let Some(host) = self.lan.as_ref() else {
            return;
        };
        let (respawned, name) = (host.hub.guests[i].uuid, host.hub.guests[i].name.clone());
        self.as_guest(conn, |g| g.native_player_respawned(respawned, &name));
        // The player left another level for the respawn point's: placed for
        // good they tell the mods now, else the trip that is still carrying
        // them (a bed or anchor in another level, the world spawn's free
        // column) does when it arrives (`arrive_server_trips`).
        if away {
            if let Some(trip) = self.server_trips.iter_mut().find(|t| t.is(conn)) {
                trip.left = Some(left);
            } else {
                self.tell_mods_changed_dimension(conn, Some(left), level);
            }
        }
        if away && let Err(e) = self.enter_level(back) {
            log::error!("could not reopen {}: {e}", back.id());
        }
    }

    /// `ServerPlayer.die` for a guest whose health has run out: the death
    /// message, the loot and experience, the death screen.
    pub(in crate::game) fn guest_die(&mut self, gi: usize, conn: u32) {
        let Some(host) = self.lan.as_ref() else {
            return;
        };
        let dying = host.hub.guests[gi].health <= 0.0 && !host.hub.guests[gi].dead;
        // The killing blow, read before the death takes `/kill`'s cause.
        let fatal = dying.then(|| self.guest_damage_source(conn));
        // The same, for the death hooks.
        let blow = fatal
            .clone()
            .filter(|_| !mod_api::__private::mods().is_empty());
        // The hit `living_death` hears with it, for the drops too.
        let hit = fatal
            .as_ref()
            .and_then(|(damage_type, _)| self.guest_death_hit(gi, damage_type));
        if dying && self.guest_death_canceled(gi, conn) {
            return;
        }
        let Some(host) = self.lan.as_ref() else {
            return;
        };
        if host.hub.guests[gi].health <= 0.0 && !host.hub.guests[gi].dead {
            self.guest_forget_digging(conn);
            // FishingHook.shouldStopFishing: its owner is dead.
            if let Some(play) = self.lan.as_mut().and_then(|host| host.play.get_mut(&conn)) {
                play.hook.discard();
                play.swings = 0;
                play.swing.current = None;
            }
            // ServerPlayer.die: shoulder parrots are dropped at the death
            // spot before the loot and the death message. `host`'s borrow
            // ends with the condition, so as_guest may take `&mut self`.
            self.as_guest(conn, |game| game.remove_entities_on_shoulder());
        }
        let Some(host) = self.lan.as_mut() else {
            return;
        };
        let here = host.hub.here(&host.hub.guests[gi]);
        let g = &host.hub.guests[gi];
        if g.health <= 0.0 && !g.dead {
            // Once dead, client_loaded() is always false until respawn.
            let loaded_before_death = g.client_loaded();
            host.hub.guests.update(gi, |g| {
                g.dead = true;
                g.last_death = Some((
                    g.dimension.to_string(),
                    g.position.map(|v| v.floor() as i32),
                ));
            });
            let g = &host.hub.guests[gi];
            let is_vop = g.is_virtual_operator();
            let (id, at) = (g.entity_id, g.position);
            // `LivingEntity.remove` rechecks the combat tracker on any
            // death, whatever route the death message takes below (an
            // explicit cause, below the world, messages off): a fight this
            // death ends leaves combat at removal, in `guest_respawn`.
            if let Some(tracker) = self.guest_combat.get_mut(&conn) {
                tracker.note_death_in_combat(self.world.game_time);
            }
            let reward = Experience {
                level: g.xp_level,
                progress: g.xp_progress,
                total: g.xp_total,
                score: g.score,
            }
            .death_reward(
                self.ui
                    .rules
                    .bool_at(horizon_client::gamerules::vanilla::KEEP_INVENTORY)
                    || g.game_mode == SPECTATOR
                    || is_vop,
            );
            let (name, uuid) = (g.name.clone(), g.uuid);
            // ServerPlayer.die: dropAllDeathLoot unless a spectator (or hidden virtual operator),
            // from the eyes less 0.3.
            let drops = (!is_vop && g.game_mode != SPECTATOR)
                .then(|| [at[0], at[1] + g.eye_height() - f64::from(0.3f32), at[2]]);
            let cause = host.play.get_mut(&conn).and_then(|p| p.death_cause.take());
            // Where in its life the guest died (horizon-rust/horizon#16273): the deaths around a join, a
            // hand-off or a chunk still loading are told from the rest by this line and the death message that
            // follows it.
            if horizon_client::lan::guest::trace_movement() {
                let ticks = host.hub.ticks;
                let g = &host.hub.guests[gi];
                let chunk = ((at[0].floor() as i32) >> 4, (at[2].floor() as i32) >> 4);
                log::info!(
                    "[death] {name} ({}): {} ticks after joining, {} after being placed, {} after entering the level, \
                     {} after the last teleport; at ({:.2}, {:.2}, {:.2}) in {}; client loaded {}; chunk held by the \
                     level {}, sent to the client {}",
                    cause.as_deref().unwrap_or("combat"),
                    ticks.saturating_sub(g.joined_tick),
                    ticks.saturating_sub(g.placed_at),
                    ticks.saturating_sub(g.level_entered),
                    ticks.saturating_sub(g.teleport_tick),
                    at[0],
                    at[1],
                    at[2],
                    g.dimension,
                    loaded_before_death,
                    self.world.chunks.contains_key(&chunk),
                    g.sent_chunks.contains(&chunk),
                );
            }
            // ServerPlayer.die opens with `gameEvent(ENTITY_DIE)` at the player:
            // sculk sensors and wardens hear the death.
            if here {
                self.as_guest(conn, |game| {
                    let ctx = game.player_context(None);
                    game.post_game_event("minecraft:entity_die", at, ctx);
                });
            }
            // `getKillCredit`, as the death finds it.
            let killer = self.guest_kill_credit_type(conn);
            self.native_player_died(uuid, cause.as_deref());
            // ServerPlayer.die: the neutral mobs near a guest in this level
            // forget their anger at them.
            if here {
                self.tell_neutral_mobs_player_died(at, Some(conn));
            }
            // The death's last blow, read before the death message empties the
            // combat record: ServerPlayer.die's triggers read it from a record
            // that CombatTracker.recheckStatus clears only at the end of die.
            let killing = self.guest_combat.get(&conn).and_then(|c| c.killing_blow());
            // PvP / crystal combat evidence: persist victim + involved players' windows
            // when a player caused the death or recent PvP/crystal combat occurred.
            if self.lan.as_ref().is_some_and(|h| h.hub.recorder_active()) {
                let (damage_type, killer_id) = match &killing {
                    // `/kill` leaves the last hit in the combat record.
                    _ if cause.as_deref() == Some("death.attack.genericKill") => {
                        ("minecraft:generic_kill".to_owned(), None)
                    }
                    Some((dt, kid)) => (dt.clone(), kid.map(|k| k as i32)),
                    None => (cause.clone().unwrap_or_default(), None),
                };
                let is_pvp = killer.as_deref() == Some("minecraft:player")
                    || self
                        .lan
                        .as_ref()
                        .is_some_and(|h| h.hub.has_recent_pvp(conn));
                if is_pvp {
                    let killer_uuid = killer_id.and_then(|kid| {
                        self.lan
                            .as_ref()?
                            .hub
                            .guests
                            .iter()
                            .find(|g| g.entity_id == kid)
                            .map(|g| g.uuid)
                    });
                    if let Some(host) = self.lan.as_mut() {
                        host.hub
                            .record_pvp_death(conn, at, killer_uuid, killer_id, &damage_type);
                    }
                }
            }
            // ServerPlayer.die: with showDeathMessages, the message goes to
            // the dying player's death screen and to everyone the team lets
            // see it; without it, the death screen gets an empty one.
            // The dying player's own kill packet, when it cannot be
            // encoded for the wire: `ServerPlayer.die`'s exceptionallySend
            // fallback (death.attack.even_more_magic over a
            // death.attack.message_too_long hover), built at the send. The
            // broadcast keeps the full message, as vanilla's does.
            let mut kill_message: Option<horizon_core::nbt::Tag> = None;
            // Hidden virtual operators never broadcast death messages or record player death logs.
            let shown = !is_vop
                && self
                    .ui
                    .rules
                    .bool_at(horizon_client::gamerules::vanilla::SHOW_DEATH_MESSAGES);
            // The name is asked once: each ask runs the name format hooks.
            let named = shown.then(|| self.player_text(&name, uuid));
            let mut text = named.clone().map(|me| match cause {
                Some(key) => horizon_client::text::Text::translate(&key, &[me]),
                None if at[1] < self.world.below_world_y() => {
                    horizon_client::text::Text::translate("death.attack.outOfWorld", &[me])
                }
                None => self.guest_death_message(conn, me),
            });
            if text.is_some()
                && mod_api::__private::listened(mod_api::HookId::PlayerDeathMessage)
                && let Some((damage_type, causing)) = &blow
                && let Some(player) = self.player_handle_of(uuid, id as u32)
            {
                let source =
                    super::death_state::death_source(hit.as_deref(), damage_type, *causing);
                let weapon = hit
                    .as_ref()
                    .and_then(|hit| hit.weapon.as_ref())
                    .and_then(|stack| stack.try_into_api().ok());
                let original = text.clone();
                self.native_player_death_message(player, &source, weapon.as_ref(), &mut text);
                // Everyone the broadcast reaches would disconnect on a text past the network's
                // NBT limits, so a mod's goes to neither send.
                if text.as_ref().is_some_and(|text| !deliverable(text)) && text != original {
                    static WARNED: std::sync::Once = std::sync::Once::new();
                    WARNED.call_once(|| {
                        log::warn!(
                            "Horizon: a mod's death message is past the network's limits; ignored"
                        );
                    });
                    text = original;
                }
            }
            // A listener may have removed a fake player, which moves the rows.
            let Some(gi) = self
                .lan
                .as_ref()
                .and_then(|host| host.hub.guests.iter().position(|g| g.conn == conn))
            else {
                return;
            };
            let message = if let Some((text, display_name)) = text.zip(named) {
                let message = horizon_client::lan::data::component_nbt(&text.component());
                kill_message = Some(horizon_client::lan::data::component_nbt(
                    &death_kill_message(&text, &display_name).component(),
                ));
                let board = &self.score.board;
                let Some(host) = self.lan.as_ref() else {
                    return;
                };
                let hidden = host.hub.hidden.contains_key(&uuid);
                host.hub.system_line_about(
                    uuid,
                    Some(horizon_client::lan::SystemLine::Death),
                    message.clone(),
                    |other| horizon_client::scoreboard::death_message_reaches(board, &name, other),
                );
                if self.is_dedicated_server() {
                    crate::game::dedicated::events::record(
                        "death",
                        &name,
                        uuid,
                        serde_json::json!({ "message": text.plain() }),
                    );
                    // Only a message for everyone is logged (`broadcastSystemMessage`).
                    if !hidden
                        && board.players_team(&name).is_none_or(|t| {
                            t.death_message_visibility
                                == horizon_client::scoreboard::Visibility::Always
                        })
                    {
                        crate::game::dedicated::log(
                            "INFO",
                            &format!("System chat: {}", text.plain()),
                        );
                    }
                } else if self.player.is_some()
                    && (!hidden
                        || self
                            .level
                            .player_uuid
                            .map(horizon_client::lan::playerdata::ints_uuid)
                            == Some(uuid)
                        || host.hub.sees(self.ui.registries.permission, uuid))
                    && horizon_client::scoreboard::death_message_reaches(
                        board,
                        &name,
                        crate::game::chat::PLAYER_NAME,
                    )
                {
                    // A guest's `/kill` runs this death inside its command
                    // capture: the broadcast above already told the guests,
                    // so the host-window copy must bypass the capture or
                    // the feedback would echo it to the issuing guest a
                    // second time (#20506).
                    if self.chat_capture.is_some() {
                        self.system_message_local(text);
                    } else {
                        self.system_message(text);
                    }
                }
                message
            } else {
                literal("")
            };
            let Some(host) = self.lan.as_ref() else {
                return;
            };
            host.hub.send_to(
                conn,
                &C::PlayerCombatKill(play::PlayerCombatKill {
                    id,
                    message: kill_message.unwrap_or(message),
                }),
            );
            // LivingEntity.die: the death animation, the dying player included.
            if !is_vop {
                host.hub.entity_event(id, 3);
            }
            let recently_hit = killing.is_some()
                && self
                    .guest_combat
                    .get(&conn)
                    .is_some_and(|c| c.recently_hit_by_player(self.world.game_time));
            let mut dropping = crate::game::creatures::DyingDrops {
                entity: id as u32,
                kind: "minecraft:player",
                player: Some(uuid),
                // `dropAllDeathLoot(level, source)`: every death has a source, so
                // with mods loaded the drops hear the blow `living_death` heard,
                // `/kill`'s generic_kill and an unrecorded death's generic
                // included. Without mods `blow` is `None` and the combat record's
                // blow stays, so `drop_death_items` keeps today's draw order.
                source: blow
                    .as_ref()
                    .map(|(damage_type, causing)| {
                        super::death_state::death_source(hit.as_deref(), damage_type, *causing)
                    })
                    .or_else(|| {
                        killing.as_ref().map(|(damage_type, attacker)| {
                            crate::game::creatures::death_hurt_source(
                                damage_type,
                                attacker.unwrap_or(0),
                            )
                        })
                    }),
                recently_hit,
                mint: None,
            };
            // LivingEntity.die: the death is heard, and a sculk catalyst
            // nearby takes the experience (before the loot is dropped), as it
            // does for a mob.
            let mut catalyst_xp = 0;
            let consumed = !is_vop
                && self.catalyst_takes_experience(at, |_| {
                    catalyst_xp = reward;
                    catalyst_xp
                });
            // CatalystListener: with experience to take, the player who last
            // hurt them gets KILL_MOB_NEAR_SCULK_CATALYST.
            if consumed && catalyst_xp > 0 {
                self.guest_catalyst_trigger(gi, conn, at);
            }
            // `dropAllDeathLoot` rolls the loot table first, with the inventory still on.
            let mut loot = Vec::new();
            if drops.is_some()
                && let Some((damage_type, causing)) = &fatal
            {
                let credit = self
                    .guest_combat
                    .get(&conn)
                    .and_then(|c| c.player_credit(self.world.game_time));
                let hurt = super::death_state::death_source(hit.as_deref(), damage_type, *causing);
                let killer = credit.and_then(|credit| self.resolve_player_credit(credit));
                let projectile = hit.as_ref().and_then(|hit| {
                    let nbt = hit.projectile_nbt.as_deref();
                    // A potion cloud is named by its compound alone.
                    let kind = (hit.projectile.map(str::to_owned))
                        .or_else(|| nbt.and_then(horizon_client::entity_nbt::kind))?;
                    Some(horizon_world::loot::LootEntity {
                        kind,
                        nbt: nbt.cloned().map(crate::game::commands::without_id),
                        ..Default::default()
                    })
                });
                loot = self.guest_death_loot(conn, id, &hurt, projectile, killer);
                if !loot.is_empty() && self.provenance_on() {
                    let killer = self.provenance_player_actor(credit.map(|credit| credit.0));
                    dropping.mint = Some(crate::game::creatures::MobMint::new(killer));
                }
            }
            // ServerPlayer.die: a spectator never reaches dropAllDeathLoot. The
            // experience hook runs before item drops so `living_experience_drop`
            // precedes `living_drops`; orbs still spawn after the items drop,
            // and experience the catalyst took does not drop
            // (`Player.skipDropExperience`).
            let experience_drop = drops.is_some().then(|| {
                // LivingEntity.dropExperience: Player.isAlwaysExperienceDropper.
                let now = self.world.game_time;
                let attacker = if mod_api::__private::mods().is_empty() {
                    None
                } else {
                    self.guest_combat
                        .get_mut(&conn)
                        .and_then(|c| c.take_hurt_by_player(now))
                        .and_then(|c| self.resolve_player_credit(c).map(|_| c.0))
                };
                self.living_experience_drop(id as u32, "minecraft:player", attacker, reward as i32)
            });
            // ServerPlayer.die: the drops, the deathCount objectives, the
            // experience (`dropAllDeathLoot`), then a kill credit's `killed_by`,
            // awardKillScore and wither rose, then `deaths` and the two timers.
            let provenance = drops
                .is_some()
                .then(|| self.provenance_player_before(conn, None))
                .flatten();
            self.as_guest(conn, |game| {
                if let Some(eyes) = drops {
                    // `Entity.spawnAtLocation`: at the feet.
                    let loot = loot.into_iter().map(|stack| (stack, at, 0)).collect();
                    game.drop_inventory(eyes, loot, &dropping);
                }
                game.score_player_died();
                if let Some(kind) = &killer {
                    game.award_stat("killed_by", kind, 1);
                }
            });
            if let Some(provenance) = provenance {
                self.provenance_player_after(
                    provenance,
                    horizon_core::provenance::Cause::Drop,
                    None,
                );
            }
            if let Some(reward) = experience_drop
                && !consumed
            {
                self.spawn_orbs(at, reward as u32);
            }
            self.guest_killed_player_trigger(conn, at, killing);
            self.guest_award_kill_score(conn, at);
            self.as_guest(conn, |game| {
                game.award_custom_stat("deaths", 1);
                game.stats.reset_death_timers();
            });
            // ServerPlayer.die, after the stats: `clearFire()`,
            // `setTicksFrozen(0)` and `setSharedFlagOnFire(false)`. The corpse
            // goes out and thaws, so the next sync sends shared flag 0 and
            // `DATA_TICKS_FROZEN` cleared to the player and their trackers.
            if let Some(host) = self.lan.as_mut() {
                host.hub.guests.update(gi, |g| {
                    if let Some(m) = g.motion.as_mut() {
                        put_out_and_thaw(m);
                    }
                });
            }
            // `ServerPlayer.die`'s `broadcastEntityEvent`, after the message,
            // the loot and the experience: Fabric's AFTER_DEATH. The blow is
            // the one `living_death` heard, so a death it cancelled returns
            // above and is never told here.
            if let Some((damage_type, attacker)) = &blow
                && mod_api::__private::listened(mod_api::HookId::LivingDeathPost)
            {
                self.native_living_death_post(id as u32, damage_type, *attacker);
            }
        }
    }

    /// `SculkCatalystBlockEntity.CatalystListener.tryAwardItSpreadsAdvancement`
    /// on a player's death: for the dying guest's `getLastHurtByMob` when that
    /// is a player, with the death's `killing_blow`. A tame wolf's last bite
    /// names the wolf there, so its owner, who holds the player credit
    /// (`lastHurtByPlayer`), gets nothing.
    pub(super) fn guest_catalyst_trigger(&mut self, gi: usize, conn: u32, at: [f64; 3]) {
        let Some(host) = self.lan.as_ref() else {
            return;
        };
        let now = self.world.game_time;
        let combat = self.guest_combat.get(&conn);
        let who = combat.and_then(|c| c.kill_credit(now)).and_then(|id| {
            if self.lan_acting.is_none()
                && self
                    .player
                    .as_ref()
                    .is_some_and(|p| p.entity_id as u32 == id)
            {
                Some(None)
            } else {
                host.hub
                    .guests
                    .iter()
                    .find(|g| g.entity_id as u32 == id)
                    .map(|g| Some(g.conn))
            }
        });
        let Some(who) = who else { return };
        let (damage, attacker) = combat
            .and_then(|c| c.killing_blow())
            .unwrap_or_else(|| ("minecraft:player_attack".into(), None));
        let g = &host.hub.guests[gi];
        let view = horizon_client::advancements::EntityView {
            kind: "minecraft:player".into(),
            position: at,
            sneaking: g.sneaking,
            input: horizon_client::advancements::InputView::from_flags(g.input),
            gamemode: Some(
                match g.game_mode {
                    1 => "creative",
                    2 => "adventure",
                    3 => "spectator",
                    _ => "survival",
                }
                .into(),
            ),
            ..Default::default()
        };
        // The damage's causing entity: the player in place, another guest, or
        // a mob (`DamageSource.getEntity`).
        let source = attacker.and_then(|id| {
            if self.lan_acting.is_none()
                && self
                    .player
                    .as_ref()
                    .is_some_and(|p| p.entity_id as u32 == id)
            {
                Some(self.player_entity_for_any(&["minecraft:kill_mob_near_sculk_catalyst"]))
            } else {
                host.hub
                    .guests
                    .iter()
                    .find(|g| g.entity_id as u32 == id)
                    .map(|g| horizon_client::advancements::EntityView {
                        kind: "minecraft:player".into(),
                        position: g.position,
                        sneaking: g.sneaking,
                        input: horizon_client::advancements::InputView::from_flags(g.input),
                        ..Default::default()
                    })
                    .or_else(|| {
                        self.mobs
                            .iter()
                            .find(|m| m.id == id)
                            .map(|m| self.mob_entity(m))
                    })
            }
        });
        let projectile = match damage.as_str() {
            "minecraft:arrow" => Some("minecraft:arrow"),
            "minecraft:fireball" | "minecraft:small_fireball" => Some("minecraft:fireball"),
            "minecraft:wither_skull" => Some("minecraft:wither_skull"),
            "minecraft:fireworks" => Some("minecraft:firework_rocket"),
            _ => None,
        };
        let blow = horizon_client::advancements::DamageView {
            kind: damage,
            // DamageSource.isDirect: the causing entity is the direct one.
            is_direct: projectile.is_none(),
            direct: match projectile {
                Some(kind) => Some(horizon_client::advancements::EntityView {
                    kind: kind.into(),
                    position: at,
                    ..Default::default()
                }),
                None => source.clone(),
            },
            source,
            ..Default::default()
        };
        // CatalystListener: trigger(player, killedEntity, damageSource).
        match who {
            None => {
                self.trigger_killed_as("minecraft:kill_mob_near_sculk_catalyst", &view, Some(&blow))
            }
            Some(kconn) => {
                self.as_guest(kconn, |g| {
                    g.trigger_killed_as(
                        "minecraft:kill_mob_near_sculk_catalyst",
                        &view,
                        Some(&blow),
                    );
                });
            }
        }
    }

    /// `ServerPlayer.die` → `Entity.awardKillScore` on the entity the dying
    /// guest's combat record credits (`LivingEntity.getKillCredit`): the
    /// guest's `entity_killed_player`, with that entity and the death's
    /// `killing_blow`. Nothing credited, nothing fires.
    pub(super) fn guest_killed_player_trigger(
        &mut self,
        conn: u32,
        at: [f64; 3],
        blow: Option<(String, Option<u32>)>,
    ) {
        const TRIGGER: &str = "minecraft:entity_killed_player";
        // The integrated owner already fired it in its serving turn
        // (`record_combat`'s local drain); a LAN guest's fires only here.
        if self
            .guest_combat
            .get(&conn)
            .is_some_and(|c| c.killed_player_already_fired())
        {
            return;
        }
        let now = self.world.game_time;
        let Some(id) = self
            .guest_combat
            .get(&conn)
            .and_then(|c| c.kill_credit(now))
        else {
            return;
        };
        let Some(killer) = self.guest_entity_view(id, TRIGGER) else {
            return;
        };
        let blow = self.guest_killing_blow(blow, at, TRIGGER);
        self.as_guest(conn, |g| {
            g.trigger_killed_as(TRIGGER, &killer, blow.as_ref());
        });
    }

    /// The type of the entity a dying guest's combat record credits with the
    /// kill (`LivingEntity.getKillCredit`): a player (the one in place or a
    /// guest), a mob (one gone already credits nobody, as vanilla's reference
    /// no longer resolves), a mob whose own blast this tick killed the guest,
    /// or the ender dragon.
    fn guest_kill_credit_type(&self, conn: u32) -> Option<String> {
        let id = self
            .guest_combat
            .get(&conn)?
            .kill_credit(self.world.game_time)?;
        let in_place = self.lan_acting.is_none()
            && self
                .player
                .as_ref()
                .is_some_and(|p| p.entity_id as u32 == id);
        if in_place
            || self
                .lan
                .as_ref()
                .is_some_and(|host| host.hub.guests.iter().any(|g| g.entity_id as u32 == id))
        {
            return Some("minecraft:player".into());
        }
        if let Some(m) = self.mobs.iter().find(|m| m.id == id) {
            return Some(m.kind.id.clone());
        }
        // A mob that blew up this tick has left the list, but vanilla's player
        // dies inside that blast, before the source is discarded.
        if let Some((_, kind)) = self.combat.exploded_kinds.iter().rfind(|(m, _)| *m == id) {
            return Some(kind.clone());
        }
        self.dragon.get(id).map(|_| "minecraft:ender_dragon".into())
    }

    /// The dying guest's last blow (`LivingEntity.getLastDamageSource`), its
    /// damage type and causing entity as the combat record held them, as a
    /// damage source: the projectile as the direct entity.
    pub(in crate::game) fn guest_killing_blow(
        &self,
        blow: Option<(String, Option<u32>)>,
        at: [f64; 3],
        trigger: &str,
    ) -> Option<horizon_client::advancements::DamageView> {
        let (damage, attacker) = blow?;
        // The damage's causing entity: the player in place, another guest, or
        // a mob (`DamageSource.getEntity`).
        let source = attacker.and_then(|id| self.guest_entity_view(id, trigger));
        Some(horizon_client::advancements::recorded_blow(
            damage, source, at,
        ))
    }

    /// The entity behind a combat record's id, as `trigger`'s predicates see
    /// it: the player in place, a guest, or a mob.
    pub(in crate::game) fn guest_entity_view(
        &self,
        id: u32,
        trigger: &str,
    ) -> Option<horizon_client::advancements::EntityView> {
        if self.lan_acting.is_none()
            && self
                .player
                .as_ref()
                .is_some_and(|p| p.entity_id as u32 == id)
        {
            // `player_entity_for` takes `&mut self` (the compound for `nbt`);
            // this view of the killer has the player's records without it.
            return Some(self.player_entity_for_any(&[trigger]));
        }
        self.lan
            .as_ref()?
            .hub
            .guests
            .iter()
            .find(|g| g.entity_id as u32 == id)
            .map(|g| horizon_client::advancements::EntityView {
                kind: "minecraft:player".into(),
                position: g.position,
                sneaking: g.sneaking,
                input: horizon_client::advancements::InputView::from_flags(g.input),
                ..Default::default()
            })
            .or_else(|| {
                self.mobs
                    .iter()
                    .find(|m| m.id == id)
                    .map(|m| self.mob_entity(m))
            })
    }

    /// The scalar death-tail/death-message source. `living_death` uses the
    /// full accepted hit retained on the body instead.
    pub(super) fn guest_damage_source(&self, conn: u32) -> (String, u32) {
        let (damage_type, attacker) = match self
            .lan
            .as_ref()
            .and_then(|host| host.play.get(&conn))
            .and_then(|p| p.death_cause.as_deref())
        {
            Some("death.attack.genericKill") => ("minecraft:generic_kill", 0),
            _ => self
                .guest_combat
                .get(&conn)
                .and_then(|tracker| tracker.last_blow())
                .unwrap_or(("minecraft:generic", 0)),
        };
        (damage_type.to_owned(), attacker)
    }

    /// `ServerPlayer.die`'s message from a guest's own `CombatTracker`, which
    /// sits in `guest_combat` between turns.
    pub(super) fn guest_death_message(
        &mut self,
        conn: u32,
        me: horizon_client::text::Text,
    ) -> horizon_client::text::Text {
        let mut tracker = self.guest_combat.remove(&conn).unwrap_or_default();
        std::mem::swap(&mut self.combat, &mut tracker);
        let text = self.combat_death_message_for(me);
        std::mem::swap(&mut self.combat, &mut tracker);
        self.guest_combat.insert(conn, tracker);
        text
    }
}

/// Sets what the game that ends up holding guest `i` does for them at the start of its next tick.
fn host_after_arrival(game: &mut Game<'_>, i: usize, what: AfterArrival) {
    if let Some(host) = game.lan.as_mut() {
        host.hub.guests.update(i, |g| g.after_arrival = Some(what));
    }
}

impl Game<'_> {
    /// What a player's game owes them at the start of its tick: a respawn at the world spawn finds its free
    /// column ([`AfterArrival`]). A stray the server's thread holds for a level with resident regions waits: its
    /// region does it.
    pub(in crate::game) fn run_after_arrivals(&mut self) {
        let on_server = self.regions.link.is_none();
        let waits = on_server && self.level_has_residents(self.dim);
        let Some(host) = self.lan.as_ref() else {
            return;
        };
        let mut trips = Vec::new();
        for g in host.hub.guests.iter() {
            if !waits && g.placed && g.after_arrival == Some(AfterArrival::WorldSpawnTrip) {
                trips.push(g.conn);
            }
        }
        for conn in trips {
            if let Some(host) = self.lan.as_mut()
                && let Some(i) = host.hub.guests.iter().position(|g| g.conn == conn)
            {
                host.hub.guests.update(i, |g| g.after_arrival = None);
            }
            self.world_spawn_trip(conn, None);
        }
    }
}

fn deliverable(text: &horizon_client::text::Text) -> bool {
    let tag = horizon_client::lan::data::component_nbt(&text.component());
    horizon_protocol::buf::check_network_nbt(&tag).is_ok()
}

/// The message in a dying player's own `ClientboundPlayerCombatKillPacket`:
/// `ServerPlayer.die`'s `PacketSendListener.exceptionallySend` fallback
/// (ServerPlayer.java:901-911). Vanilla builds the substitute only when
/// the send fails (`PacketSendListener.java:22-36`): the dying player then
/// gets `death.attack.even_more_magic` under the display name, hovered by
/// `death.attack.message_too_long` holding the message stripped to 256
/// (UTF-16 units, as `Component.getString(256)` counts) in yellow, while
/// every other recipient still gets the full message, as vanilla's
/// broadcast does.
///
/// Horizon's send surface is `Guest::send`'s `try_encode`, which drops a
/// refused packet — but for a component it never refuses: the NBT codec
/// has no `validate`, and `Writer::nbt` silently degrades an unencodable
/// tag to `End`. So the failure is detected the way vanilla's write
/// fails: components travel as network NBT (`ByteBufCodecs`' tag codec),
/// and `check_network_nbt` attempts that exact write (within the network
/// quota, strings within modified-UTF-8 limits) and reads it back. Only
/// when that fails does the substitute stand in.
fn death_kill_message(
    text: &horizon_client::text::Text,
    display_name: &horizon_client::text::Text,
) -> horizon_client::text::Text {
    use horizon_client::text::{Style, Text, YELLOW};
    if deliverable(text) {
        return text.clone();
    }
    let plain = text.plain();
    let truncated = crate::game::remote_chat::truncate_utf16(&plain, 256);
    let explanation = Text::translate(
        "death.attack.message_too_long",
        &[Text::colored(truncated, YELLOW)],
    );
    let name = display_name.clone();
    Text::translate("death.attack.even_more_magic", &[name]).with_style(&Style {
        hover: Some(std::sync::Arc::new(explanation)),
        ..Style::default()
    })
}

/// `ServerPlayer.die`'s `clearFire()` and `setTicksFrozen(0)` on a dying
/// player's body. `Entity.clearFire` keeps a negative count
/// (`Math.min(0, remainingFireTicks)`); the on-fire flag follows `fire_ticks`.
fn put_out_and_thaw(m: &mut horizon_client::motion::PlayerMotion) {
    m.fire_ticks = m.fire_ticks.min(0);
    m.ticks_frozen = 0;
}

#[cfg(test)]
#[path = "tests/combat_death_leave_tests.rs"]
mod combat_death_leave_tests;
#[cfg(test)]
#[path = "tests/death_fire_frost_tests.rs"]
mod death_fire_frost_tests;
#[cfg(test)]
#[path = "tests/death_message_fallback_tests.rs"]
mod death_message_fallback_tests;
#[cfg(test)]
mod quarantine_tests {
    use super::*;
    use crate::game::native_guest_turn_tests::with_guests;
    use horizon_core::provenance::{Actor, Loaded, Location, MintSource, Minted, Query, StackId};

    #[test]
    #[ignore = "daily"]
    fn provenance_quarantine_death_keeps_held_stacks_with_the_player() {
        with_guests(|game| {
            game.build_registries();
            game.set_allow_commands(true);
            game.world.chunks.insert(
                (0, 0),
                std::sync::Arc::new(horizon_client::chunk::Chunk::empty(0, 0)),
            );
            let dir = tempfile::tempdir().unwrap();
            let Loaded::Active(sink) = horizon_antidupe::load_from_server_toml(
                "[antidupe]\nenabled=true\nmode='quarantine'\nlog=''",
                dir.path(),
            ) else {
                panic!("expected quarantine ledger")
            };
            let hub = &mut game.lan.as_mut().unwrap().hub;
            hub.set_provenance(Some(sink.clone()));
            let minted = |item: &str, hold: bool| {
                let mut stack = ItemStack::new(item, 1);
                stack.stack_id = StackId::from_raw(sink.reserve(1).start);
                sink.minted(&Minted {
                    tick: 0,
                    id: stack.stack_id,
                    item: stack.item.clone(),
                    count: stack.count,
                    actor: Actor::Server,
                    source: MintSource::Command,
                    at: Location::PlayerSlot {
                        player: 12,
                        slot: 0,
                    },
                });
                if hold {
                    let query = Query::Quarantine(stack.stack_id);
                    let report = sink.query_as(0, &query, 1, Actor::Server);
                    assert!(report.lines[0].ends_with("held."), "{:?}", report.lines);
                }
                stack
            };
            let id = |stack: &Option<ItemStack>| stack.as_ref().map(|stack| stack.stack_id.raw());
            let ground = |game: &Game<'_>| -> Vec<u64> {
                let ground = game.dropped.iter();
                ground.map(|item| item.stack.stack_id.raw()).collect()
            };
            // The death, its animation, which ends with the cursor's stack leaving the dead
            // player, and the respawn: `check` runs after each.
            let dies = |game: &mut Game<'_>, conn: u32, check: &dyn Fn(&Game<'_>, &str)| {
                let hub = &mut game.lan.as_mut().unwrap().hub;
                hub.drain_provenance_alerts();
                hub.update_guest(conn, |guest| guest.health = 0.0).unwrap();
                let index = game.guest_index(conn).unwrap();
                game.guest_die(index, conn);
                assert!(game.lan.as_ref().unwrap().hub.guest(conn).unwrap().dead);
                check(game, "after the death");
                for _ in 0..20 {
                    game.guest_tick_death(index);
                }
                check(game, "after the death animation");
                game.lan_guest_packet(
                    conn,
                    play::Serverbound::ClientCommand(play::ClientCommand { action: 0 }),
                );
                assert!(!game.lan.as_ref().unwrap().hub.guest(conn).unwrap().dead);
                check(game, "after the respawn");
            };

            // Held stacks in the inventory, the armor, the off hand, the crafting grid and
            // on the cursor, and one stack that is not held.
            let sword = minted("minecraft:netherite_sword", true);
            let loose = minted("minecraft:diamond_sword", false);
            let helmet = minted("minecraft:netherite_helmet", true);
            let pickaxe = minted("minecraft:diamond_pickaxe", true);
            let shovel = minted("minecraft:netherite_shovel", true);
            let axe = minted("minecraft:netherite_axe", true);
            let hub = &mut game.lan.as_mut().unwrap().hub;
            hub.update_guest(12, |guest| {
                guest.inventory[3] = Some(sword.clone());
                guest.inventory[4] = Some(loose.clone());
                guest.armor[0] = Some(helmet.clone());
                guest.offhand = Some(pickaxe.clone());
                guest.craft_grid[1] = Some(shovel.clone());
                guest.carried = Some(axe.clone());
            })
            .unwrap();
            dies(game, 12, &|game, when| {
                let guest = game.lan.as_ref().unwrap().hub.guest(12).unwrap();
                assert_eq!(id(&guest.inventory[3]), id(&Some(sword.clone())), "{when}");
                assert_eq!(id(&guest.armor[0]), id(&Some(helmet.clone())), "{when}");
                assert_eq!(id(&guest.offhand), id(&Some(pickaxe.clone())), "{when}");
                assert_eq!(
                    id(&guest.craft_grid[1]),
                    id(&Some(shovel.clone())),
                    "{when}"
                );
                // The cursor's stack is in a free slot, or still on the cursor.
                let cursor = (guest.inventory.iter().chain([&guest.carried]))
                    .filter(|slot| id(slot) == Some(axe.stack_id.raw()));
                assert_eq!(cursor.count(), 1, "{when}");
                // Only the stack that is not held is on the ground.
                assert_eq!(ground(game), [loose.stack_id.raw()], "{when}");
            });

            // With no free slot, a held stack stays on the cursor of the player who died.
            assert!(game.run_command("gamerule keep_inventory true"));
            let trident = minted("minecraft:trident", true);
            let hub = &mut game.lan.as_mut().unwrap().hub;
            hub.update_guest(13, |guest| {
                guest
                    .inventory
                    .fill(Some(ItemStack::new("minecraft:dirt", 64)));
                guest.carried = Some(trident.clone());
            })
            .unwrap();
            dies(game, 13, &|game, when| {
                let guest = game.lan.as_ref().unwrap().hub.guest(13).unwrap();
                assert_eq!(id(&guest.carried), Some(trident.stack_id.raw()), "{when}");
                assert_eq!(ground(game), [loose.stack_id.raw()], "{when}");
            });
            for conn in [12, 13] {
                let index = game.guest_index(conn).unwrap();
                game.observe_finished_guest(index);
            }
            let mut alerts = Vec::new();
            sink.alerts(&mut alerts);
            assert!(alerts.is_empty(), "{alerts:#?}");
        });
    }
}

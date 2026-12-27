use super::*;

impl Game<'_> {
    /// Per tick, for every guest: dig, use items, pick up drops, die.
    pub(in crate::game) fn tick_guests(&mut self) {
        building_cache(self.lan.as_ref());
        self.tick_guests_inner();
        building_cache(None);
        self.pickup_columns = None;
    }

    /// Whether guest `conn` had its `ServerPlayer.tick` canceled by `entity_tick_pre` this tick.
    pub(in crate::game) fn player_tick_canceled(&self, conn: u32) -> bool {
        let canceled = &self.native_lifecycle.canceled_player_ticks;
        self.native_lifecycle
            .ticking_player
            .is_some_and(|c| c != conn)
            || canceled.contains(&conn)
    }

    /// Load and tick the warden spawn tracker unless its owning player's tick was canceled.
    pub(in crate::game) fn tick_warden_tracker(&mut self) {
        self.load_warden_tracker();
        if !self.warden_tracker_player_canceled() {
            self.sculk.tracker.tick();
        }
    }

    /// Whether the player owning `self.sculk.tracker` had its `ServerPlayer.tick` canceled this tick.
    pub(in crate::game) fn warden_tracker_player_canceled(&self) -> bool {
        let canceled = &self.native_lifecycle.canceled_player_ticks;
        if canceled.is_empty() {
            return false;
        }
        let Some(host) = self.lan.as_ref() else {
            return false;
        };
        if let Some(owner) = host.owner.as_ref() {
            host.hub
                .guests
                .iter()
                .find(|g| g.uuid == owner.uuid && host.hub.here(g))
                .is_some_and(|g| canceled.contains(&g.conn))
        } else {
            let mut here = host.hub.guests.iter().filter(|g| host.hub.here(g));
            here.next().is_some()
                && host
                    .hub
                    .guests
                    .iter()
                    .filter(|g| host.hub.here(g))
                    .all(|g| canceled.contains(&g.conn))
        }
    }

    fn tick_player_services(&mut self, only: Option<u32>) {
        self.native_lifecycle.ticking_player = only;
        self.tick_guest_cameras();
        self.lan_merchant_tick();
        self.lan_stations_tick();
        self.lan_tables_tick();
        self.lan_mod_crafting_tick();
        self.lan_menu_links_tick();
        self.lan_containers_tick();
        self.tick_lan_mount_menus();
        // Entity.commonTick belongs to each player, including spectators and
        // players whose client has not loaded yet, not to the server clock.
        if let Some(host) = self.lan.as_mut() {
            for i in 0..host.hub.guests.len() {
                let g = &host.hub.guests[i];
                if only.is_none_or(|conn| conn == g.conn)
                    && g.participates_in_player_simulation()
                    && host.hub.here(g)
                    && !self
                        .native_lifecycle
                        .canceled_player_ticks
                        .contains(&g.conn)
                    && !self.server_trips.iter().any(|t| t.is(g.conn))
                {
                    host.play.entry(g.conn).or_default().level_up_sound.tick();
                    // ServerPlayer.tick: each player's own warden spawn tracker.
                    if let Some(tracker) = host.hub.guests.warden_mut(i) {
                        tracker.tick();
                    }
                }
            }
        }
        self.native_lifecycle.ticking_player = None;
    }

    fn tick_guests_inner(&mut self) {
        // `EntityEvent.Size` for the poses the guests' moves set since the last tick.
        self.native_guest_sizes();
        self.native_lifecycle.canceled_player_ticks.clear();
        let mut round = self.native_tick_round();
        let each = round.each("minecraft:player");
        if !each
            && round.is_listening()
            && let Some(host) = self.lan.as_ref()
        {
            let players: Vec<(u32, u32)> = host
                .hub
                .guests
                .iter()
                .filter(|g| host.hub.here(g))
                .map(|g| (g.conn, g.entity_id as u32))
                .collect();
            for (conn, entity_id) in players {
                let ticks = self.native_tick_pre_batch(
                    &mut round,
                    entity_id,
                    crate::game::native_ticks::TickKind::Fixed("minecraft:player"),
                );
                if !ticks {
                    self.native_lifecycle.canceled_player_ticks.push(conn);
                }
            }
        }
        if !each {
            self.tick_player_services(None);
        }
        self.native_players_equipment();
        self.announce_guest_advancements();
        let Some(host) = self.lan.as_ref() else {
            if !each {
                self.native_tick_post_batch(round);
            }
            return;
        };
        let conns: Vec<u32> = host
            .hub
            .guests
            .iter()
            // hasClientLoaded gates incoming actions, not ServerPlayer.doTick.
            .filter(|g| host.hub.here(g))
            .map(|g| g.conn)
            .collect();
        // The players' pickups ask which columns items reach before
        // scanning every item: most players stand on none.
        self.pickup_columns = Some(Default::default());
        // The players the guests' hooks can catch.
        if host.play.values().any(|p| p.hook.is_some()) {
            self.refresh_hook_targets();
        }
        for conn in conns {
            let Some(host) = self.lan.as_mut() else {
                return;
            };
            let Some(gi) = host.hub.guests.iter().position(|g| g.conn == conn) else {
                continue;
            };
            let entity_id = host.hub.guests[gi].entity_id as u32;
            if each {
                if self.native_tick_pre_one(&mut round, entity_id, "minecraft:player") {
                    self.tick_player_services(Some(conn));
                } else {
                    self.native_lifecycle.canceled_player_ticks.push(conn);
                }
            }
            let Some(host) = self.lan.as_mut() else {
                return;
            };
            let entity_canceled = self.native_lifecycle.canceled_player_ticks.contains(&conn);
            // ServerGamePacketListenerImpl.tick: the chat and command throttlers
            // decay one a tick, dead or alive.
            let play = host.play.entry(conn).or_default();
            play.chat_spam = play.chat_spam.saturating_sub(1);
            play.command_spam = play.command_spam.saturating_sub(1);
            play.recipe_checks = play.recipe_checks.saturating_sub(1);
            // commandSuggestionsProvider.tick: one answer a tick, to the latest request.
            play.suggestion_budget = true;
            self.guest_try_suggestions(conn);
            self.guest_player_tick(gi, conn, mod_api::HookId::PlayerTickPre, |game, player| {
                game.native_player_tick_pre(mod_api::__private::PlayerTickPreCall { player })
            });
            self.guest_sleep_tick(gi);
            self.tick_player_hurt_target(Some(conn));
            let Some(host) = self.lan.as_mut() else {
                return;
            };
            if host.hub.guests[gi].dead
                || (host.hub.guests[gi].health <= 0.0 && host.hub.guests[gi].death_canceled)
            {
                self.guest_tick_death(gi);
                if let Some(host) = self.lan.as_mut() {
                    host.hub.guests.update(gi, |g| g.tick_head_turn(false));
                }
                // ServerPlayer.doTick awards PLAY_TIME/TOTAL_WORLD_TIME (and
                // TIME_SINCE_REST out of bed) and updates the score criteria
                // dead or alive; TIME_SINCE_DEATH counts only while alive.
                // `count_tick_stats` already carries that split.
                let Some(host) = self.lan.as_mut() else {
                    return;
                };
                let sleeping = host.hub.guests[gi].sleeping;
                let mut recorded =
                    std::mem::take(&mut host.play.entry(conn).or_default().score_recorded);
                self.as_guest(conn, |g| {
                    g.count_tick_stats(sleeping);
                    g.record_player_scores(&mut recorded);
                });
                if let Some(host) = self.lan.as_mut() {
                    host.play.entry(conn).or_default().score_recorded = recorded;
                }
                if let Some(host) = self.lan.as_ref() {
                    refresh_building_player(host, conn);
                }
                self.guest_player_tick(
                    gi,
                    conn,
                    mod_api::HookId::PlayerTickPost,
                    |game, player| {
                        game.native_player_tick_post(mod_api::__private::PlayerTickPostCall {
                            player,
                        })
                    },
                );
                if each && !entity_canceled {
                    self.native_tick_post_one(&round, entity_id, "minecraft:player");
                }
                continue;
            }
            if self.on_server_trip(conn) {
                // LivingEntity.hurt kills at once (die), whether the level
                // has loaded around the player or not: its respawn request
                // is taken as soon as it comes.
                self.guest_die(gi, conn);
                if let Some(host) = self.lan.as_ref() {
                    refresh_building_player(host, conn);
                }
                self.guest_player_tick(
                    gi,
                    conn,
                    mod_api::HookId::PlayerTickPost,
                    |game, player| {
                        game.native_player_tick_post(mod_api::__private::PlayerTickPostCall {
                            player,
                        })
                    },
                );
                if each && !entity_canceled {
                    self.native_tick_post_one(&round, entity_id, "minecraft:player");
                }
                continue;
            }
            self.guest_return_retained_inputs(gi);
            // ServerPlayerGameMode.tick: `gameTicks` counts on, then a delayed destroy, while one
            // stands, runs in place of the dig's branch for the whole tick (its `else if`): the
            // dig sends no level event 2019 or 2020 and no crack stage.
            let Some(host) = self.lan.as_mut() else {
                return;
            };
            let delaying = if !entity_canceled {
                let play = host.play.entry(conn).or_default();
                play.game_ticks += 1;
                let delaying = play.delayed.is_some();
                if delaying {
                    self.guest_delayed_destroy(conn);
                }
                // It stops an active destroy when its block is air.
                let Some(host) = self.lan.as_mut() else {
                    return;
                };
                if let Some((pos, _)) = host.play.get(&conn).and_then(|play| play.digging)
                    && self
                        .res
                        .facts()
                        .is_air(self.world.block(pos[0], pos[1], pos[2]))
                    && let Some(play) = host.play.get_mut(&conn)
                {
                    play.digging = None;
                    play.mining = None;
                }
                delaying
            } else {
                false
            };
            let Some(host) = self.lan.as_mut() else {
                return;
            };
            let play = host.play.entry(conn).or_default();
            // ServerGamePacketListenerImpl.tick's dropSpamThrottler.
            play.creative_drops = play.creative_drops.saturating_sub(1);
            let digging = if entity_canceled { None } else { play.digging };
            let using = play.using.is_some();
            // Only a spear's use tick (`KineticWeapon.damageEntities`) reads the
            // players it could stab: the list is not built for any other use.
            let stabbing = play.using.is_some_and(|(slot, _)| {
                let g = &host.hub.guests[gi];
                crate::game::spear_players::uses_spear(&g.inventory, g.offhand.as_ref(), slot)
            });
            play.attack_ticks = play.attack_ticks.wrapping_add(1);
            let delayed = play.destroy_delay > 0 || play.use_delay > 0;
            if digging.is_some() || using || delayed {
                let before = digging.map(|([x, y, z], _)| self.world.block(x, y, z));
                let players = if stabbing {
                    self.stab_players_for(conn)
                } else {
                    Vec::new()
                };
                self.as_guest(conn, |g| {
                    let outer = std::mem::replace(&mut g.stab_players, players);

                    if let Some((pos, face)) = digging {
                        g.forced_hit = Some(Hit {
                            pos,
                            face,
                            point: [
                                f64::from(pos[0]) + 0.5,
                                f64::from(pos[1]) + 0.5,
                                f64::from(pos[2]) + 0.5,
                            ],
                            inside: false,
                        });
                    }
                    g.lan_dig_events_held = delaying;
                    if !entity_canceled {
                        let _ = g.tick_mining();
                    }
                    g.lan_dig_events_held = false;
                    g.forced_hit = None;
                    g.right = g.using.is_some();
                    g.tick_using();
                    g.stab_players = outer;
                    if g.use_delay > 0 {
                        g.use_delay -= 1;
                    }
                });
                self.land_player_stabs();
                // ServerPlayerGameMode.handleBlockBreakAction: an instant survival
                // START finishes without a STOP from the client. tick_mining clears
                // mining on completion; forget the START too, so a flower or crop
                // planted here later is not broken again. A guest who switched to
                // creative mid-dig keeps the started dig until STOP, ABORT, or air.
                if digging.is_some()
                    && let Some(host) = self.lan.as_mut()
                    && let Some(play) = host.play.get_mut(&conn)
                    && play.mining.is_none()
                {
                    play.digging = None;
                    if let (Some((pos, _)), Some(before)) = (digging, before) {
                        self.guest_dug_out(conn, pos, before, true);
                    }
                }
            }
            // Player.tick's ItemCooldowns.tick, once a tick for each player
            // (the shield an axe disabled, a thrown pearl), after
            // LivingEntity.tick's use: an entry a finished use starts has 20
            // ticks left when the next tick's packets are handled, as the
            // guest's own client counts.
            let Some(host) = self.lan.as_mut() else {
                return;
            };
            let play = host.play.entry(conn).or_default();
            play.shield_cooldown = play.shield_cooldown.saturating_sub(1);
            // ServerItemCooldowns.onCooldownEnded: a finished entry is told to
            // the guest (a duration of 0 removes it).
            for group in play.cooldowns.tick() {
                host.hub.send_to(
                    conn,
                    &C::Cooldown(play::Cooldown {
                        group: group.to_string(),
                        duration: 0,
                    }),
                );
            }
            // Player.tick: a different main-hand item resets the attack
            // strength, and detectEquipmentUpdates gives the guest its modifiers.
            let g = &host.hub.guests[gi];
            let held = crate::game::held_items::held_attack_item(&g.inventory, g.selected);
            // The last-tick stack's broken-ness, snapshotted with it: a swap
            // since this tick must not gate the last-tick item's speed (see
            // `guest_attack_speed`).
            let held_broken = g
                .inventory
                .get(g.selected)
                .and_then(Option::as_ref)
                .is_some_and(|stack| {
                    let fallback = self
                        .res
                        .items()
                        .get(&stack.item)
                        .map_or(0, |i| i.max_damage);
                    crate::game::enchant_effects::stack_is_broken(stack, fallback)
                });
            let play = host.play.entry(conn).or_default();
            if play.attack_item.as_ref() != held {
                play.attack_ticks = 0;
                play.attack_item = held.cloned();
            }
            play.attack_item_broken = held_broken;
            // ServerPlayer.doTick's updateScoreForCriteria record, taken before the guest's turns:
            // the tail of the tick below may run in the first of them.
            let Some(host) = self.lan.as_mut() else {
                return;
            };
            let recorded = std::mem::take(&mut host.play.entry(conn).or_default().score_recorded);
            super::guest_body::MERGED_TAIL.set(Some(super::guest_body::MergedTail {
                recorded,
                ran: false,
            }));
            self.guest_server_tick(conn);
            let super::guest_body::MergedTail { mut recorded, ran } =
                super::guest_body::MERGED_TAIL.take().unwrap_or_default();
            if !ran {
                let Some(host) = self.lan.as_mut() else {
                    return;
                };
                let sleeping = host.hub.guests[gi].sleeping;
                self.as_guest(conn, |g| g.guest_tick_tail(conn, sleeping, &mut recorded));
            }
            if let Some(host) = self.lan.as_mut() {
                host.play.entry(conn).or_default().score_recorded = recorded;
            }
            self.lan_map_updates(conn);
            if let Some(host) = self.lan.as_mut() {
                host.hub.flush_progress(conn);
            }
            if !delaying && !entity_canceled {
                self.guest_dig_feedback(conn);
            }
            // A hand-over freezes this player's inventory until its record is released.
            if self
                .lan
                .as_ref()
                .is_some_and(|host| host.hub.guests[gi].handover.is_none())
            {
                self.guest_pickups(gi);
                self.guest_arrows(gi);
                self.guest_orbs(gi);
            }
            self.guest_die(gi, conn);
            if let Some(host) = self.lan.as_ref() {
                refresh_building_player(host, conn);
            }
            self.guest_player_tick(gi, conn, mod_api::HookId::PlayerTickPost, |game, player| {
                game.native_player_tick_post(mod_api::__private::PlayerTickPostCall { player })
            });
            if each && !entity_canceled {
                self.native_tick_post_one(&round, entity_id, "minecraft:player");
            }
        }
        if !each {
            self.native_tick_post_batch(round);
        }
    }

    /// Player.tick's statistics and ServerPlayer.tick's triggers, then
    /// PlayerAdvancements.flushDirty, with the guest's state swapped in.
    pub(super) fn guest_tick_tail(
        &mut self,
        conn: u32,
        sleeping: bool,
        recorded: &mut crate::game::scoreboard::Recorded,
    ) {
        let canceled = self.player_tick_canceled(conn);
        self.tick_fishing();
        self.tick_maps();
        self.tick_lodestone_compasses();
        self.native_inventory_ticks();
        self.count_tick_stats(sleeping);
        if !canceled {
            self.tick_advancements();
            self.update_player_attributes();
        }
        self.record_player_scores(recorded);
    }

    /// Only listeners pay for a guest swap; reuse the loop's resolved index.
    pub(super) fn guest_player_tick(
        &mut self,
        gi: usize,
        conn: u32,
        hook: mod_api::HookId,
        fire: fn(&mut Self, mod_api::PlayerRef),
    ) {
        if !mod_api::__private::listened(hook) {
            return;
        }
        let (Some(epoch), Some(host)) = (self.native_lifecycle.epoch(), self.lan.as_ref()) else {
            return;
        };
        let guest = &host.hub.guests[gi];
        let player = mod_api::__private::game::player_ref(
            mod_api::EntityRef::new(epoch, guest.entity_id as u32),
            guest.uuid,
        );
        let _ = self.as_guest_at(gi, conn, |game| fire(game, player));
    }

    /// `LivingEntity.checkAutoSpinAttack` for a server's copy of a Riptide
    /// spinner (it runs before `aiStep`'s countdown clears the damage): the
    /// first mob touching the player's box takes `Player.attack` with the
    /// spin's damage and the spin ends. A `ServerPlayer` is client
    /// authoritative, so its `aiStep` does not travel and both boxes vanilla
    /// passes are the current one: no sweep over the tick's moves.
    pub(in crate::game) fn server_spin_attack(&mut self) {
        let Some(p) = self.player.as_ref() else {
            return;
        };
        // A vanished player hits no one; the spin itself runs out as usual.
        if p.auto_spin_attack_ticks <= 0 || self.current_staff_vanished() {
            return;
        }
        let swept = p.bounds();
        let riding = self.riding;
        let Some(index) = first_spin_target(
            swept,
            riding,
            self.mobs.iter().map(|m| (m.id, m.removed, m.bounds())),
        ) else {
            return;
        };
        self.attack_mob(index);
        if let Some(p) = self.player.as_mut() {
            p.auto_spin_attack_ticks = 0;
            p.auto_spin_attack_dmg = 0.0;
            p.velocity = p.velocity.scale(-0.2);
        }
    }

    /// `handlePlayerPositionChange` jumps from the pre-move position and yaw.
    /// A later attack packet reads the resulting velocity even before travel.
    pub(in crate::game) fn guest_jump(&mut self, conn: u32, from: [f64; 3], yaw: f32) {
        let identity = if !mod_api::__private::listened(mod_api::HookId::PlayerJump) {
            None
        } else {
            self.lan
                .as_ref()
                .and_then(|host| host.hub.guest(conn))
                .map(|g| (g.uuid, g.name.clone()))
        };
        self.as_guest(conn, |game| {
            let Some(player) = game.player.as_mut() else {
                return;
            };
            let (position, yaw_after, ground) =
                (player.position, player.yaw, player.ground.on_ground);
            player.position = Vec3::new(from[0], from[1], from[2]);
            player.yaw = yaw;
            player.ground.on_ground = true;
            let mut w = MotionWorld {
                entities: &[],
                player,
                scene: &mut game.world,
                assets: &game.pack.assets,
                collision_binding: game.collision,
                resources: game.motion,
                health: &game.health_resources,
                tag_items: Some(world_items!(game)),
                loop_context: &game.loop_context,
                damage_hooks: &game.damage_hooks,
                block_registries: Some(&game.pack.block_registries),
            };
            let _ = w.jump_from_ground();
            (w.player.position, w.player.yaw, w.player.ground.on_ground) =
                (position, yaw_after, ground);
            if let Some((uuid, name)) = identity {
                game.native_player_jump(uuid, &name);
            }
        });
    }
}

#[cfg(test)]
#[path = "tests/building_cache.rs"]
mod building_cache_tests;
#[cfg(test)]
#[path = "tests/dead_guest_stats_tests.rs"]
mod dead_guest_stats_tests;
#[cfg(test)]
#[path = "tests/guest_turn_merge.rs"]
mod guest_turn_merge_tests;

#[cfg(test)]
#[path = "tests/fall_sound_tests.rs"]
mod fall_sound_tests;
#[cfg(test)]
#[path = "tests/guest_knockback_motion_tests.rs"]
mod guest_knockback_motion_tests;
#[cfg(test)]
#[path = "tests/inside_effect_tests.rs"]
mod inside_effect_tests;
#[cfg(test)]
#[path = "tests/player_cramming_tests.rs"]
mod player_cramming_tests;

#[cfg(test)]
#[path = "tests/riptide_decided_tests.rs"]
mod riptide_decided_tests;

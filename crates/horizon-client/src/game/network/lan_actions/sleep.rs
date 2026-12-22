use super::*;

impl Game<'_> {
    /// `LivingEntity.stopSleeping` and `ServerPlayer.stopSleepInBed` for a
    /// guest who woke up from `head`: stand beside the bed facing it, and
    /// teleport the client there.
    pub(super) fn wake_guest_from(&mut self, gi: usize, head: [i32; 3]) {
        let Some(host) = self.lan.as_ref() else {
            return;
        };
        let yaw = host.hub.guests[gi].yaw;
        let Some((stand, yaw)) = self.bed_wake_pose(head, yaw) else {
            return;
        };
        let at = [stand.x, stand.y, stand.z];
        let Some(host) = self.lan.as_mut() else {
            return;
        };
        let alive = host.hub.guests.update(gi, |g| {
            g.position = at;
            g.previous_position = at;
            g.yaw = yaw;
            g.pitch = 0.0;
            g.moves.clear();
            if let Some(m) = g.motion.as_mut() {
                m.position = stand;
                m.velocity = Vec3::ZERO;
                m.yaw = yaw;
                m.pitch = 0.0;
                let _ = m.set_sleeping(false);
            }
            !g.dead
        });
        if alive {
            host.hub.teleport(gi, Some(at));
        }
    }

    pub(in crate::game) fn wake_woken_guests(&mut self) {
        let Some(host) = self.lan.as_ref() else {
            return;
        };
        let count = host.hub.guests.len();
        for gi in 0..count {
            let Some(host) = self.lan.as_mut() else {
                return;
            };
            if host.hub.here(&host.hub.guests[gi])
                && let Some(head) = host.hub.guests.update(gi, |g| g.woke_from.take())
            {
                self.wake_guest_from(gi, head);
            }
        }
    }

    /// `ServerPlayer.stopSleepInBed` for guest `gi`, with the caller's flags.
    /// The mods hear it first, while the guest still lies in the bed.
    pub(in crate::game) fn wake_guest(
        &mut self,
        gi: usize,
        wake_immediately: bool,
        update_level: bool,
    ) {
        let Some(host) = self.lan.as_ref() else {
            return;
        };
        let g = &host.hub.guests[gi];
        let (player, conn) = (g.uuid, g.conn);
        if let Some(head) = g.bed
            && mod_api::__private::listened(mod_api::HookId::PlayerBedLeave)
        {
            let name = g.name.clone();
            self.native_player_bed_leave(player, &name, head, wake_immediately, update_level);
        }
        // A listener may have woken the guest already, or changed the list:
        // find the guest again by connection (a fake player's UUID may also
        // name a record in another level); `wake` does nothing to one already awake.
        let Some(host) = self.lan.as_mut() else {
            return;
        };
        let Some(gi) = host.hub.guests.iter().position(|g| g.conn == conn) else {
            return;
        };
        host.hub.wake(gi, wake_immediately);
        if host.hub.here(&host.hub.guests[gi])
            && let Some(head) = host.hub.guests.update(gi, |g| g.woke_from.take())
        {
            self.wake_guest_from(gi, head);
        }
    }

    /// `Player.tick`'s sleep counter, and `LivingEntity.tick`'s wake-up of a
    /// sleeper who died or whose bed is gone.
    pub(crate) fn guest_sleep_tick(&mut self, gi: usize) {
        let Some(host) = self.lan.as_mut() else {
            return;
        };
        let (identity, bed, gone, uuid) = host.hub.guests.update(gi, |g| {
            let was_deep = g.sleep_timer >= 100;
            g.sleep_timer = crate::game::tick_sleep_timer(g.sleep_timer, g.bed.is_some());
            let deep_sleep = !was_deep && g.sleep_timer >= 100 && g.bed.is_some();
            let identity = deep_sleep.then(|| (g.uuid, g.name.clone()));
            (identity, g.bed, g.dead || g.health <= 0.0, g.uuid)
        });
        if let Some(head) = bed {
            // A sleeper restored from its save (`playerdata::apply`) never
            // passed through `lie_in_bed`, so register its bed here, before
            // any wake below: `free_left_beds` then frees it (and breaks a
            // straw bed) however the restored sleeper gets up. A sleeper
            // who lay down in play is already registered, and `occupy_bed`
            // leaves an already-occupied bed alone.
            self.occupy_bed(head);
            let block = self.world.block(head[0], head[1], head[2]);
            let bed_exists = self.res.facts().get(block).name.ends_with("_bed");
            let modded = !mod_api::__private::mods().is_empty();
            let name = if modded && !gone {
                self.lan
                    .as_ref()
                    .map(|host| host.hub.guests[gi].name.clone())
            } else {
                None
            };
            let mut keep_sleeping = !gone;
            let mut wake_immediately = gone;
            // Player.tick's bed-rule check precedes living-entity continuation.
            if keep_sleeping && bed_exists {
                let problem = self.sleep_problem(head, true);
                let mut may_continue = None;
                if let Some(name) = name.as_deref() {
                    self.native_can_continue_sleeping(
                        uuid,
                        name,
                        "minecraft:player",
                        head,
                        problem,
                        &mut may_continue,
                    );
                }
                keep_sleeping = may_continue.unwrap_or(problem.is_none());
            }
            if keep_sleeping {
                let problem = self.sleep_problem(head, false);
                let mut may_continue = None;
                if let Some(name) = name.as_deref() {
                    self.native_can_continue_sleeping(
                        uuid,
                        name,
                        "minecraft:player",
                        head,
                        problem,
                        &mut may_continue,
                    );
                }
                keep_sleeping = may_continue.unwrap_or(problem.is_none());
                wake_immediately = !keep_sleeping;
            }
            if !keep_sleeping {
                self.wake_guest(gi, wake_immediately, true);
            } else if let Some(host) = self.lan.as_mut() {
                // LivingEntity.tick: a sleeper's xRot is 0.
                host.hub.guests.update(gi, |g| {
                    g.pitch = 0.0;
                    if let Some(m) = g.motion.as_mut() {
                        m.pitch = 0.0;
                    }
                });
            }
        }
        if let Some((player, name)) = identity {
            self.native_player_deep_sleep(player, &name);
        }
    }

    /// `SleepStatus.update`'s counts over the level in place's players (the
    /// host's player and the guests placed in it, `ServerLevel.players`): the
    /// players not in spectator mode, how many are in bed, and how many of
    /// those have slept 100 ticks. A player in another level counts there only.
    pub(in crate::game) fn sleep_counts(&self) -> (i64, i64, i64) {
        let (mut active, mut sleeping, mut deep) = (0i64, 0i64, 0i64);
        let mut count = |in_bed: bool, timer: u32| {
            active += 1;
            if in_bed {
                sleeping += 1;
                if timer >= 100 {
                    deep += 1;
                }
            }
        };
        if self.player.is_some()
            && !self.lan_acting_fake
            && !self.lan_acting_virtual_operator
            && !self.spectator()
        {
            count(self.sleeping.is_some(), self.sleep_timer);
        }
        if let Some(host) = self.lan.as_ref() {
            // A native mod's ignored players count only once in bed.
            for g in host
                .hub
                .guests
                .iter()
                .filter(|g| host.hub.here(g) && self.guest_counts_for_sleep(g))
            {
                count(g.bed.is_some(), g.sleep_timer);
            }
        }
        if let Some(host) = &self.lan {
            let away = host.hub.away_sleep_for(self.dim.id());
            active += away.0;
            sleeping += away.1;
            deep += away.2;
        }
        (active, sleeping, deep)
    }

    /// Whether `SleepStatus.update` counts the guest in their own level: placed
    /// and playing, not a spectator, and, when a native mod ignored them, only
    /// once in bed. `sleep_counts` asks it of the level in place's guests only.
    pub(in crate::game) fn guest_counts_for_sleep(
        &self,
        g: &horizon_client::lan::guest::Guest,
    ) -> bool {
        g.placed
            && g.participates_in_player_simulation()
            && !g.spectator()
            && (g.bed.is_some()
                || !self
                    .lan
                    .as_ref()
                    .is_some_and(|host| host.sleep_ignored.contains(&g.uuid)))
    }

    /// `SleepStatus.sleepersNeeded`.
    pub(super) fn sleepers_needed(&self, active: i64) -> i64 {
        let raw_percent = self
            .ui
            .rules
            .int_at(horizon_client::gamerules::vanilla::PLAYERS_SLEEPING_PERCENTAGE);
        let percent = i64::from(raw_percent.max(0));
        let mut needed = ((active * percent + 99) / 100).max(1);
        if raw_percent <= 100 && mod_api::__private::listened(mod_api::HookId::SleepersNeeded) {
            self.native_sleepers_needed(self.dim.id(), raw_percent, active, &mut needed);
            needed = needed.clamp(1, active.max(1));
        }
        needed
    }

    /// `SleepStatus.areEnoughSleeping` and `areEnoughDeepSleeping` over the
    /// host's player and the guests: of the players not in spectator mode,
    /// players_sleeping_percentage of them (at least one) are in bed, and as
    /// many have slept 100 ticks.
    pub(in crate::game) fn enough_slept(&self) -> bool {
        let (active, sleeping, deep) = self.sleep_counts();
        let needed = self.sleepers_needed(active);
        sleeping >= needed && deep >= needed
    }

    /// `ServerLevel.updateSleepingPlayerList` and `announceSleepStatus`: when
    /// the level's players or sleepers change, a dedicated world, or a single player world
    /// once it is open to the LAN, shows that level's players "n/m players sleeping", or
    /// "Sleeping through this night" once enough are in bed, on the action bar.
    pub(in crate::game) fn announce_sleep_status(&mut self) {
        // `!this.players.isEmpty()`: a level without players keeps its counts.
        let host_here =
            self.player.is_some() && !self.lan_acting_fake && !self.lan_acting_virtual_operator;
        let guests_here = self
            .lan
            .as_ref()
            .is_some_and(|host| host.hub.guests.simulation_iter().any(|g| host.hub.here(g)));
        let away_here = self
            .lan
            .as_ref()
            .is_some_and(|host| host.hub.away_sleep_for(self.dim.id()).0 > 0);
        if !host_here && !guests_here && !away_here {
            return;
        }
        let (active, sleeping, _) = self.sleep_counts();
        let (old_active, old_sleeping) = self.sleep_seen;
        self.sleep_seen = (active, sleeping);
        let changed = (old_sleeping > 0 || sleeping > 0)
            && (old_active != active || old_sleeping != sleeping);
        // `!server.isSingleplayer() || server.isPublished()`: single player's
        // server thread always runs a hub for the window's memory connection,
        // so it counts only once it is open to the LAN.
        let published = self.options.dedicated.is_some()
            || (self.lan.is_some() && (!self.serving() || self.published_port().is_some()));
        if !changed || !published {
            return;
        }
        // ServerLevel.canSleepThroughNights.
        let percentage = self
            .ui
            .rules
            .int_at(horizon_client::gamerules::vanilla::PLAYERS_SLEEPING_PERCENTAGE);
        if percentage > 100 {
            return;
        }
        let needed = self.sleepers_needed(active);
        let skipping = sleeping >= needed;
        let mut text = if skipping {
            horizon_client::text::Text::translate("sleep.skipping_night", &[])
        } else {
            horizon_client::text::Text::translate(
                "sleep.players_sleeping",
                &[
                    horizon_client::text::Text::literal(sleeping.to_string()),
                    horizon_client::text::Text::literal(needed.to_string()),
                ],
            )
        };
        if mod_api::__private::listened(mod_api::HookId::SleepStatusAnnounce)
            && let Ok(mut line) = horizon_client_lib::api_text::to_api(&text)
        {
            let mut canceled = false;
            let dimension = self.dim.id();
            self.native_sleep_status_announce(mod_api::__private::SleepStatusAnnounceCall {
                dimension,
                sleeping,
                active,
                percentage,
                needed,
                skipping,
                line: &mut line,
                canceled: &mut canceled,
            });
            if canceled {
                return;
            }
            if let Ok(replaced) = horizon_client_lib::api_text::to_engine(&line) {
                text = replaced;
            }
        }
        if let Some(host) = self.lan.as_ref() {
            host.hub
                .overlay_message_here(horizon_client::lan::data::component_nbt(&text.component()));
        }
        if self.options.dedicated.is_none() {
            self.titles.set_overlay(text, false);
        }
    }

    /// `ServerLevel.wakeUpAllPlayers` for the guests of the level in place:
    /// a sleeper in another level stays in bed.
    pub(in crate::game) fn wake_guests(&mut self) {
        let Some(host) = self.lan.as_ref() else {
            return;
        };
        // A bed-leave listener may change the list: wake whom the level held
        // when the wake began, found again by connection (a fake player's UUID
        // may also name a record in another level).
        let here: Vec<u32> = host
            .hub
            .guests
            .iter()
            .filter(|g| host.hub.here(g))
            .map(|g| g.conn)
            .collect();
        for conn in here {
            let Some(i) = self
                .lan
                .as_ref()
                .and_then(|host| host.hub.guests.iter().position(|g| g.conn == conn))
            else {
                continue;
            };
            self.wake_guest(i, false, false);
        }
    }

    /// `PlayerList.broadcastSystemMessage` of the advancements guests made
    /// (their own actions, commands and ticks). Hidden/vanished players'
    /// announcements are scoped to the player themselves and viewers who can see them.
    pub(in crate::game) fn announce_guest_advancements(&mut self) {
        if self.lan.is_none() {
            return;
        }
        for (player, text) in std::mem::take(&mut self.adv.announced) {
            let hidden = player.filter(|uuid| {
                self.lan
                    .as_ref()
                    .is_some_and(|host| host.hub.hidden.contains_key(uuid))
            });
            let content = horizon_client::lan::data::component_nbt(&text.component());
            if let Some(host) = self.lan.as_mut() {
                if let Some(uuid) = player {
                    host.hub.system_line_about(
                        uuid,
                        Some(horizon_client::lan::SystemLine::Advancement),
                        content,
                        |_| true,
                    );
                } else {
                    host.hub.system_message(content);
                }
            }
            if self.options.dedicated.is_none() {
                let host_uuid = self
                    .level
                    .player_uuid
                    .map(horizon_client::lan::playerdata::ints_uuid);
                let host_sees = hidden.is_none_or(|uuid| {
                    host_uuid == Some(uuid)
                        || self
                            .lan
                            .as_ref()
                            .is_some_and(|host| host.hub.sees(self.ui.registries.permission, uuid))
                });
                if host_sees {
                    self.system_message(text);
                }
            } else if hidden.is_none() {
                // `PlayerList.broadcastSystemMessage`'s other half:
                // `MinecraftServer.sendSystemMessage` logs the line only when broadcast to everyone.
                crate::game::dedicated::log("INFO", &format!("System chat: {}", text.plain()));
            }
        }
    }
}

#[cfg(test)]
#[path = "tests/sleep_hooks_tests.rs"]
mod sleep_hooks_tests;
#[cfg(test)]
#[path = "tests/sleep_level_tests.rs"]
mod sleep_level_tests;
#[cfg(test)]
mod sleep_status_tests {
    use crate::game::Game;

    fn in_bed(game: &mut Game<'_>, conn: u32) {
        game.lan
            .as_mut()
            .unwrap()
            .hub
            .update_guest(conn, |g| {
                g.bed = Some([5, 64, 5]);
                g.sleeping = true;
            })
            .unwrap();
    }

    /// `ServerLevel.announceSleepStatus` stays quiet on single player's server
    /// thread until the world is opened to the LAN (#20804).
    #[test]
    #[ignore = "daily"]
    fn single_player_announces_sleep_only_once_published() {
        crate::game::native_guest_turn_tests::with_guests(|game| {
            let _closed = crate::game::integrated::tests::install_serving(game, false);
            in_bed(game, 12);
            game.titles.overlay = None;
            game.announce_sleep_status();
            assert_eq!(game.titles.overlay, None);

            let _open = crate::game::integrated::tests::install_serving(game, true);
            game.sleep_seen = (0, 0);
            game.announce_sleep_status();
            assert!(game.titles.overlay.is_some());
        });
    }

    /// `PlayerList.broadcastSystemMessage` logs through
    /// `MinecraftServer.sendSystemMessage` on a dedicated server: a
    /// guest's advancement announcement reaches `latest.log` as a
    /// `System chat:` line, not only the guests' chat.
    #[test]
    #[ignore = "daily"]
    fn a_guests_advancement_announcement_is_logged_on_a_dedicated_server() {
        use horizon_client::text::Text;

        crate::game::native_guest_turn_tests::with_guests(|game| {
            game.options.dedicated = Some(Vec::new());
            game.adv.announced.push((
                Some(12),
                Text::literal("guest12 has made the advancement [Stone Age]"),
            ));
            let console =
                crate::game::dedicated::capture_log(|| game.announce_guest_advancements());
            assert_eq!(
                console,
                ["System chat: guest12 has made the advancement [Stone Age]"]
            );
            assert!(game.adv.announced.is_empty());
        });
    }

    /// A hidden guest's advancement announcement does not reach public chat or the dedicated
    /// server's public `System chat:` log; only the hidden player and viewers who can see them
    /// receive it.
    #[test]
    #[ignore = "daily"]
    fn a_hidden_guests_advancement_is_scoped_and_stays_off_public_console() {
        use horizon_client::text::Text;

        crate::game::native_guest_turn_tests::with_guests(|game| {
            game.options.dedicated = Some(Vec::new());
            game.lan.as_mut().unwrap().hub.hidden.insert(12, 3);
            game.adv.announced.push((
                Some(12),
                Text::literal("guest12 has made the advancement [Stone Age]"),
            ));
            let console =
                crate::game::dedicated::capture_log(|| game.announce_guest_advancements());
            assert!(console.is_empty(), "unexpected console log: {console:?}");
            assert!(game.adv.announced.is_empty());
        });
    }
}

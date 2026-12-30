// Packet ticking, chat logging, and slow-tick event details.

impl Game<'_> {
    /// Handle this level's player packets before scheduled block ticks
    /// (`ServerGamePacketListenerImpl` ahead of `ServerLevel`'s block phase).
    /// A sand place in the same tick as another sand's fall schedule still
    /// sees the support (arismoko/horizon#4510). `tick_lan` then syncs the level; a paused
    /// tick that never calls this still drains inside `tick_lan`.
    pub(in crate::game) fn tick_lan_packets(&mut self) {
        self.answer_status_pings();
        if self.level_pass.packets_drained {
            return;
        }
        self.run_after_arrivals();
        // The mods hear the handshakes the connection threads wait on before the tick's joins.
        self.answer_handshakes();
        self.answer_ban_screens();
        let Some(mut host) = self.lan.take() else {
            return;
        };
        let holding = lan::Holding::start();
        // Last tick's tracked entities: enough for place collision and joins
        // before this tick moves anyone.
        let entities = std::mem::take(&mut host.states);
        // What the guests' moves collide with, as last tick left it.
        self.guest_entity_collisions(
            &mut host.hub.entity_colliders,
            &mut host.hub.solids.ids,
            &mut host.hub.solids.mod_roots,
        );
        let spawn = self.world_spawn_position();
        // The hub is out of the game while it reads the connections: a panic puts it back.
        let events = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            crate::game::dedicated::crash_fixture("hub", || {
                host.hub.guests.iter().any(|g| g.placed)
            });
            let clock_rate = self.network_clock_rate();
            let mut ctx = TickCtx {
                sea_level: self.end.locator().map_or(63, |terrain| terrain.sea_level()),
                world: &mut self.world,
                entities: entities.as_slice(),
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
            host.hub.movement_checks = (
                self.ui
                    .rules
                    .bool_at(horizon_client::gamerules::vanilla::PLAYER_MOVEMENT_CHECK),
                self.ui
                    .rules
                    .bool_at(horizon_client::gamerules::vanilla::ELYTRA_MOVEMENT_CHECK),
            );
            // Before `poll`: a player placed while the packets drain gets the
            // rule as it is now in Login (`PlayerList.placeNewPlayer`).
            host.hub.set_reduced_debug_info(
                self.ui
                    .rules
                    .bool_at(horizon_client::gamerules::vanilla::REDUCED_DEBUG_INFO),
            );
            Self::sync_hub_mod_flags(&mut host.hub);
            let pass = self.level_pass;
            let mut events = if pass.first {
                horizon_client::spans::time("lan_poll", || host.hub.poll(&mut ctx))
            } else if self.regions.worker {
                // A resident region's own network: its players' packets and leaves, given to it at its start.
                horizon_client::spans::time("lan_poll", || host.hub.poll_region(&mut ctx))
            } else {
                Vec::new()
            };
            events.extend(horizon_client::spans::time("lan_drain", || {
                host.hub.drain_packets(&mut ctx)
            }));
            events
        }));
        let events = match events {
            Ok(events) => events,
            Err(payload) => {
                host.states = entities;
                self.lan = Some(host);
                std::panic::resume_unwind(payload);
            }
        };
        // `PrepareSpawnTask.start`: a joining player's place is searched from
        // the stored world spawn (`overworldData().getRespawnData()`), not the
        // border-adjusted one the packets carry.
        let stored_spawn = self.raw_world_spawn_position();
        let Some(back) = self.drain_raw_turns(host, events, entities.as_slice(), stored_spawn)
        else {
            return;
        };
        host = back;
        // A command left queued (a region's from its last tick) runs now, before the quiet lines;
        // a held command gets its next try on this tick too, even when nothing else is queued.
        if !host.commands.is_empty() || !host.deferred_commands.is_empty() {
            self.lan = Some(host);
            horizon_client::spans::time("lan_guest_commands", || self.run_guest_commands());
            host = self
                .lan
                .take()
                .expect("the hub is back after the queued commands");
        }
        if !host.quiet.is_empty() {
            self.lan = Some(host);
            horizon_client::spans::time("lan_quiet_commands", || self.run_quiet_commands());
            host = self
                .lan
                .take()
                .expect("the hub is back after the quiet commands");
        }
        if !host.hub.native_advancement_grants.is_empty() {
            self.lan = Some(host);
            horizon_client::spans::time("lan_advancement_grants", || {
                self.run_native_advancement_grants()
            });
            host = self
                .lan
                .take()
                .expect("the hub is back after the advancement grants");
        }
        if !host.hub.native_menu_events.is_empty() {
            self.lan = Some(host);
            horizon_client::spans::time("lan_menu_events", || self.run_native_menu_events());
            host = self
                .lan
                .take()
                .expect("the hub is back after the menu events");
        }
        host.states = entities;
        self.level_pass.packets_drained = true;
        drop(holding);
        self.lan = Some(host);
    }
}

impl Game<'_> {
    /// After a player's chat was broadcast: the dedicated server's event
    /// log, and `detectRateSpam`.
    fn lan_player_chatted(&mut self, sender: u128, text: &str) {
        let Some(host) = self.lan.as_ref() else {
            return;
        };
        let Some(g) = host.hub.online_players().find(|g| g.uuid == sender) else {
            return;
        };
        if self.is_dedicated_server() {
            super::dedicated::events::record(
                "chat",
                &g.name,
                sender,
                serde_json::json!({ "message": text }),
            );
        }
        let conn = g.conn;
        self.detect_rate_spam(conn, false);
    }
    /// A hub's chat and log lines: a dedicated server logs them
    /// (MinecraftServer.logChatMessage, `[Not Secure]` for unsigned or
    /// expired messages); a LAN host shows the chat.
    pub(super) fn lan_log_event(&mut self, event: HostEvent) {
        let dedicated = self.is_dedicated_server();
        match event {
            HostEvent::Chat { line, secure } if dedicated => {
                let tag = if secure { "" } else { "[Not Secure] " };
                super::dedicated::log("INFO", &format!("{tag}{line}"));
            }
            // Player chat (and `/say`'s or `/me`'s, which are chat messages
            // too): the host's Chat option decides, as `ChatListener` does
            // for the guests' packets. Command feedback is a system message
            // and takes the system-message permission instead.
            HostEvent::Chat { line, .. } => self.player_message(Text::untrusted(line)),
            HostEvent::Warn(line) if dedicated => super::dedicated::log("WARN", &line),
            HostEvent::Warn(line) => log::warn!("{line}"),
            HostEvent::Error(line) if dedicated => super::dedicated::log("ERROR", &line),
            HostEvent::Error(line) => log::error!("{line}"),
            _ => {}
        }
    }
}

impl Game<'_> {
    /// For a slow tick's note (#8669): the item a `UseItemOn` or `UseItem` uses and the block
    /// it aims at. None for other events.
    fn event_detail(&self, host: &LanHost, event: &HostEvent) -> Option<UseDetail> {
        let HostEvent::Packet(conn, packet) = event else {
            return None;
        };
        let (hand, block) = match &**packet {
            play::Serverbound::UseItemOn(p) => (p.hand, Some((p.pos, p.face))),
            play::Serverbound::UseItem(p) => (p.hand, None),
            _ => return None,
        };
        let guest = host.hub.guest(*conn)?;
        let held = if hand == 1 {
            guest.offhand.as_ref()
        } else {
            guest.inventory.get(guest.selected).and_then(Option::as_ref)
        };
        Some(UseDetail {
            item: held.map(|s| Arc::clone(&s.item)),
            block: block.map(|(pos, face)| (self.block_name(pos), pos, face)),
        })
    }
}

/// Who a dropped chat line is put down to in the log, from the mods that listen to
/// `server_chat`: they answer as one event, so the one at fault is known only when it is the only
/// one; else each of them is named.
fn chat_listener_blame(mods: &[&str]) -> String {
    match mods {
        [one] => format!("{one}'s chat listener"),
        [] => "a chat listener".to_owned(),
        many => format!("one of the chat listeners ({})", many.join(", ")),
    }
}

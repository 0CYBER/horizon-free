use super::*;

struct CommandGuestGone;

impl Game<'_> {
    /// Commands.performCommand for a guest, with the message arguments it
    /// signed (none after an unsigned command packet). The packet's command has no chat slash, and
    /// vanilla parses it as sent: a leading `/` is part of the command (a mod's `//set` is `/set`).
    pub(in crate::game) fn guest_command(
        &mut self,
        conn: u32,
        command: &str,
        signed: Option<Vec<(String, horizon_client::lan::hub::chat::ChatMessage)>>,
    ) -> bool {
        // The mods hear every command first, and may stop it.
        let mut canceled = false;
        let mut replies = Vec::new();
        if let Some((uuid, name)) = self
            .lan
            .as_ref()
            .and_then(|host| host.hub.guest(conn))
            .map(|g| (g.uuid, g.name.clone()))
        {
            self.native_player_command(uuid, &name, command, &mut canceled, &mut replies);
        }
        let Some(host) = self.lan.as_ref() else {
            return false;
        };
        for line in replies {
            host.hub.send_to(
                conn,
                &C::SystemChat(play::SystemChat {
                    content: horizon_client::lan::data::component_nbt(&line.component()),
                    overlay: false,
                }),
            );
        }
        if canceled {
            return false;
        }
        if self.guest_message_command(conn, command, signed.as_ref()) {
            return true;
        }
        // ListPlayersCommand needs no permission and lists every player. A mod that took `list`
        // over (`replace_vanilla_commands`) answers it instead, as every other path asks.
        // Vanilla registers `list` with no `requires`, so it runs at permission 0; Horizon's
        // guest-commands flag promises more on a published world: with guest command access
        // off, a non-operator guest gets the unknown-command answer instead of every name
        // and UUID. Operators (the integrated owner included) keep it, as they keep the
        // native commands below.
        // `split_whitespace`, not `split(' ')`: the gate must also recognise
        // `list  uuids` and `list<TAB>uuids`, so those spellings cannot slip
        // past it to the queued dispatcher when guest access is off. (With
        // access on, this shortcut answers them, where the queued dispatcher
        // would syntax-error on the extra separator.)
        let words: Vec<&str> = command.split_whitespace().collect();
        if words.first() == Some(&"list")
            && (words.len() == 1 || words[1..] == ["uuids"])
            && self.native_commands.taken("list").is_none()
        {
            self.sync_shared_player_visibility();
            let Some(host) = self.lan.as_ref() else {
                return false;
            };
            let allowed = self.options.dedicated.is_some() || self.allow_commands();
            // Operators keep `list` even at permission level zero (an ops.json
            // entry, `admin_feedback::is_op`), and so do local splitscreen
            // seats: neither is the remote LAN guest this gate targets.
            let guest_commands = host.hub.guest(conn).is_some_and(|g| {
                g.permission > 0
                    || host.hub.split_players.contains(&g.uuid)
                    || admin_feedback::is_op(&host.hub, g.uuid)
            }) || if host.hub.config.integrated {
                host.hub.config.guest_commands
            } else {
                host.settings.guest_commands && allowed
            };
            if !guest_commands {
                host.hub.send_to(
                    conn,
                    &C::SystemChat(play::SystemChat {
                        content: horizon_protocol::text::translatable(
                            "command.unknown.command",
                            &[],
                        ),
                        overlay: false,
                    }),
                );
                return true;
            }
            let Some(viewer) = host.hub.guest(conn) else {
                return false;
            };
            let content = host.hub.list_reply_for(Some(viewer), words.len() == 2);
            host.hub.send_to(
                conn,
                &C::SystemChat(play::SystemChat {
                    content,
                    overlay: false,
                }),
            );
            return true;
        }
        if self.lan.is_none() {
            return false;
        }
        // A native mod's command, for every player its level allows,
        // whether the world allows commands or not (game/modding/native_server.rs).
        let allowed = self.is_logical_server() || self.allow_commands();
        let Some(host) = self.lan.as_mut() else {
            return false;
        };
        let integrated = host.hub.config.integrated;
        if let Some(level) = self.native_commands.level(command)
            && let Some(permission) = host.hub.guest(conn).map(|g| g.permission)
        {
            if permission >= level {
                host.commands.push(GuestCommand {
                    conn,
                    command: command.to_owned(),
                    permission,
                    integrated,
                    quiet: false,
                });
                return true;
            }
            // `Command::denied_message`: a player below the root's level gets the mod's text, not
            // vanilla's unknown-command answer.
            if let Some(text) = self.native_commands.denied_for(command, permission) {
                host.hub.send_to(
                    conn,
                    &C::SystemChat(play::SystemChat {
                        content: horizon_protocol::text::literal(text),
                        overlay: false,
                    }),
                );
                return true;
            }
        }
        // An integrated server runs every player's commands at their own
        // permission level (`CommandSourceStack.permissions`); a LAN world
        // follows its Allow Commands, and a dedicated server leaves it to
        // the ops list (the guest's permission level).
        if !integrated && (!host.settings.guest_commands || !allowed) {
            host.hub.send_to(
                conn,
                &C::SystemChat(play::SystemChat {
                    content: horizon_protocol::text::translatable("command.unknown.command", &[]),
                    overlay: false,
                }),
            );
            return true;
        }
        // The guest's own level (Commands.performCommand with the player's
        // source): an operator's on a dedicated server, never the host's.
        let Some(permission) = host.hub.guest(conn).map(|g| g.permission) else {
            return false;
        };
        host.commands.push(GuestCommand {
            conn,
            command: command.to_owned(),
            permission,
            integrated,
            quiet: false,
        });
        true
    }

    /// The guests' queued commands and message commands, run with the hub in `self.lan`.
    pub(in crate::game) fn run_guest_commands(&mut self) {
        self.retry_deferred_commands();
        loop {
            self.send_guest_chats();
            let Some(host) = self.lan.as_mut() else {
                return;
            };
            if host.commands.is_empty() {
                return;
            }
            let c = host.commands.remove(0);
            self.run_guest_command(c);
        }
    }

    /// One guest's command as that guest, its feedback sent to them; false
    /// when it failed (or the guest is gone).
    pub(in crate::game) fn run_guest_command(&mut self, c: GuestCommand) -> bool {
        self.run_guest_command_told(c).is_some_and(|(ok, _)| ok)
    }

    /// `run_guest_command`, with the lines it sent the guest; None when the
    /// guest is gone.
    pub(in crate::game) fn run_guest_command_told(
        &mut self,
        c: GuestCommand,
    ) -> Option<(bool, Vec<horizon_client::text::Text>)> {
        // Let go by the watchdog: its players are gone, and what they typed with them.
        if self.region_abandoned() {
            return None;
        }
        // The raw packet drain keeps the level it began in, even after an
        // earlier command moved this player. Open the player's present level
        // before borrowing their body (only the dedicated, non-region path).
        if !c.integrated && self.regions.link.is_none() {
            let dimension = self.lan.as_ref()?.hub.guest(c.conn)?.dimension;
            return self.in_guest_level(dimension, |game, outer| {
                game.run_guest_command_in_level(c, outer)
            });
        }
        self.run_guest_command_in_level(c, self.dim)
    }

    fn run_guest_command_in_level(
        &mut self,
        c: GuestCommand,
        outer: Dim,
    ) -> Option<(bool, Vec<horizon_client::text::Text>)> {
        let swap = if outer == self.dim {
            self.enter_guest(c.conn)?
        } else {
            self.enter_guest_in_dimension(c.conn, outer)?
        };
        let resumable = self.is_dedicated_server()
            && !c.integrated
            && self.regions.link.is_none()
            && !self.regions.worker
            && self.lan_guest_swaps.len() == 1
            && self.command_guest_turn.is_none();
        let (mut ok, mut lines, scattered, routed) =
            self.in_command_guest_turn(swap, outer, c.conn, resumable, |game| {
                game.chat_capture = Some(Vec::new());
                game.regions.routed_away = false;
                let level = std::mem::replace(&mut game.ui.registries.permission, c.permission);
                game.regions.deferrable =
                    !c.quiet && crate::game::region_tasks::is_teleport_command(&c.command);
                let ok = if game.perform_native_command(c.conn, c.permission, &c.command) {
                    true
                } else if c.quiet {
                    game.run_command_quietly(&c.command)
                } else {
                    game.run_command(&c.command)
                };
                game.ui.registries.permission = level;
                game.regions.deferrable = false;
                let lines = game.chat_capture.take().unwrap_or_default();
                // What the command sent to other regions (region_scatter.rs): their answers come in a tick or two.
                let scattered = game.take_scattered();
                let routed = std::mem::take(&mut game.regions.routed_away);
                (ok, lines, scattered, routed)
            })?;
        // The command asked another region something: it is held, and run again from the start once the answer
        // is in. What its failed run said is not told.
        if std::mem::take(&mut self.regions.command_deferred) {
            self.hold_command(c);
            return Some((true, Vec::new()));
        }
        if !self.save_after_guest_turn.is_empty() {
            let deferred = std::mem::take(&mut self.save_after_guest_turn);
            ok = self.finish_deferred_save_all(deferred, &mut lines) && ok;
        }
        if let Some(host) = self.lan.as_mut() {
            host.hub.sync_all_effects();
        }
        if !c.integrated {
            // A teleport into another level happens before its feedback is sent.
            self.run_level_teleports();
        }
        // What the command earned is announced before its feedback. Hidden virtual operator
        // advancements are suppressed centrally in `Game::award_definition`.
        self.announce_guest_advancements();
        // A guest that killed itself with this command dies before its
        // feedback, as vanilla's `die` inside `kill` (#20506 remainder):
        // applied here, from the host side, before the captured lines are
        // sent below. `leave_guest` has put the command's death cause on
        // the guest's play record (and restored the host's `ui`); the
        // tick's own check stays as the backstop (a mod-cancelled death
        // keeps its cause there for the retry).
        if let Some(gi) = self.guest_index(c.conn) {
            let dying = self.lan.as_ref().is_some_and(|host| {
                let g = &host.hub.guests[gi];
                g.health <= 0.0 && !g.dead
            });
            let caused = self
                .lan
                .as_ref()
                .and_then(|host| host.play.get(&c.conn))
                .is_some_and(|p| p.death_cause.is_some());
            if dying && caused {
                self.guest_die(gi, c.conn);
            }
        }
        if !scattered.is_empty() {
            // A command given whole to another game did nothing here: what that game says is what is told.
            let local = crate::game::region_tasks::Outcome {
                ok: ok && !routed,
                lines: lines.clone(),
                ..Default::default()
            };
            self.hold_for_regions(c.conn, scattered, local);
            self.send_admin_feedback(Some(c.conn));
            return Some((ok, lines));
        }
        for line in &lines {
            let Some(host) = self.lan.as_ref() else {
                return Some((ok, lines));
            };
            host.hub.send_to(
                c.conn,
                &C::SystemChat(play::SystemChat {
                    content: horizon_client::lan::data::component_nbt(&line.component()),
                    overlay: false,
                }),
            );
        }
        // The other operators hear of it; never the player whose command it was.
        self.send_admin_feedback(Some(c.conn));
        Some((ok, lines))
    }

    /// Keep a dedicated command's top-level loan accessible to a function line that
    /// transfers its player. All other player turns retain their ordinary boundary.
    fn in_command_guest_turn<R>(
        &mut self,
        swap: GuestSwap,
        outer: Dim,
        conn: u32,
        resumable: bool,
        f: impl FnOnce(&mut Self) -> R,
    ) -> Option<R> {
        if !resumable {
            return Some(self.in_entered_turn(swap, f));
        }
        self.command_guest_turn = Some(Box::new(CommandGuestTurn {
            swap,
            outer,
            conn,
            renewed: false,
        }));
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| f(self)));
        if let Some(turn) = self.command_guest_turn.take() {
            if turn.renewed {
                // Commit the body in its own new level. The surrounding
                // in_guest_level guard restores the original outer level
                // after the command's remaining feedback and death handling.
                let level = self
                    .lan
                    .as_ref()
                    .and_then(|host| host.hub.guest(conn))
                    .map(|guest| Dim::from_name(guest.dimension));
                if let Some(level) = level
                    && level != self.dim
                    && let Err(error) = self.enter_level(level)
                {
                    log::error!("could not restore command guest level: {error}");
                }
            }
            self.leave_guest(turn.swap);
        }
        match result {
            Ok(value) => Some(value),
            Err(payload) => {
                if payload.is::<CommandGuestGone>() {
                    // The player's record may have been removed by a travel hook.
                    // A suspended command may not leave its capture or routing active.
                    self.chat_capture = None;
                    self.regions.deferrable = false;
                    self.regions.routed_away = false;
                    None
                } else {
                    std::panic::resume_unwind(payload)
                }
            }
        }
    }

    /// Finish new ordinary command transfers between function lines. The
    /// command Source stays where it was created; only the authoritative
    /// player records change. Region handoffs and other kinds of transfer
    /// retain their existing boundary.
    pub(in crate::game) fn finish_function_guest_travel(&mut self, before: usize) {
        if !self.is_dedicated_server()
            || self.regions.link.is_some()
            || self.regions.worker
            || before != 0
            || self.level_teleports.is_empty()
            || self
                .level_teleports
                .iter()
                .any(|t| t.from.is_some() || t.vehicle.is_some() || t.hurt.is_some())
        {
            return;
        }
        let Some(turn) = self.command_guest_turn.as_ref() else {
            // Console, scheduled and command-block functions have no borrowed
            // player. Do not disturb a different kind of active player turn.
            if self.lan_guest_swaps.is_empty() {
                self.with_function_travel_frame(|game| game.drain_function_transfers());
            }
            return;
        };
        let conn = turn.conn;
        if self.lan_acting != Some(conn) || self.lan_guest_swaps.len() != 1 {
            return;
        }
        let Some(source) = self
            .lan
            .as_ref()
            .and_then(|host| host.hub.guest(conn))
            .map(|guest| Dim::from_name(guest.dimension))
        else {
            return;
        };
        let place = self.dim;
        if let Err(error) = self.enter_level(source) {
            log::error!(
                "could not open command guest {conn}'s source level {}: {error}",
                source.id()
            );
            return;
        }
        let turn = self
            .command_guest_turn
            .take()
            .expect("the command loan is active");
        let permission = self.ui.registries.permission;
        let outer = turn.outer;
        let swap = self.with_function_travel_frame(|game| {
            game.leave_guest(turn.swap);
            game.drain_function_transfers();
            let destination = game
                .lan
                .as_ref()
                .and_then(|host| host.hub.guest(conn))
                .map(|guest| Dim::from_name(guest.dimension))?;
            if let Err(error) = game.enter_level(destination) {
                log::error!(
                    "could not reopen command guest {conn}'s level {}: {error}",
                    destination.id()
                );
                return None;
            }
            let index = game.guest_index(conn)?;
            match game.enter_guest_at(index, conn, outer) {
                Ok(swap) => Some(swap),
                Err(reason) => {
                    log::error!("could not renew command guest {conn}'s turn: {reason:?}");
                    None
                }
            }
        });
        if let Some(swap) = swap {
            self.command_guest_turn = Some(Box::new(CommandGuestTurn {
                swap,
                outer,
                conn,
                renewed: true,
            }));
            self.ui.registries.permission = permission;
            match self.enter_level(place) {
                Ok(()) => return,
                Err(error) => log::error!(
                    "could not restore command guest {conn}'s function level {}: {error}",
                    place.id()
                ),
            }
        }
        // Do not continue another player's function in the unborrowed server.
        std::panic::resume_unwind(Box::new(CommandGuestGone));
    }

    /// Travel hooks have their own command context, not the suspended function's.
    fn with_function_travel_frame<R>(&mut self, f: impl FnOnce(&mut Self) -> R) -> R {
        let command = self.command_source.take();
        let eyes = self.command_source_eyes.take();
        let capture = self.chat_capture.take();
        let result =
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| self.with_command_frame(f)));
        self.command_source = command;
        self.command_source_eyes = eyes;
        self.chat_capture = capture;
        result.unwrap_or_else(|payload| std::panic::resume_unwind(payload))
    }

    /// The ordinary travel path expects the leaving player's level in place.
    /// A function can target several players in different levels. Preserve
    /// their queued order and keep any follow-up travel for the usual drain.
    fn drain_function_transfers(&mut self) {
        let pending = std::mem::take(&mut self.level_teleports);
        let place = self.dim;
        let mut deferred = Vec::new();
        for travel in pending {
            let dimension = self
                .lan
                .as_ref()
                .and_then(|host| host.hub.guest(travel.conn))
                .map(|guest| guest.dimension);
            let Some(dimension) = dimension else {
                deferred.push(travel);
                continue;
            };
            let source = Dim::from_name(dimension);
            if source.id() != dimension.as_str() || self.enter_level(source).is_err() {
                deferred.push(travel);
                continue;
            }
            self.level_teleports.push(travel);
            self.run_level_teleports();
            deferred.append(&mut self.level_teleports);
        }
        self.level_teleports = deferred;
        if let Err(error) = self.enter_level(place) {
            log::error!("could not reopen function level: {error}");
        }
    }

    /// Holds the lines of a command that also ran in other regions until they answer, then tells the player what
    /// the regions where it did something said (or, where it did nothing anywhere, its own region's failure).
    fn hold_for_regions(
        &mut self,
        conn: u32,
        scattered: Vec<(
            std::sync::mpsc::Receiver<crate::game::region_tasks::Outcome>,
            usize,
        )>,
        local: crate::game::region_tasks::Outcome,
    ) {
        let Some(sender) = self
            .lan
            .as_ref()
            .and_then(|h| h.hub.guest(conn))
            .map(|g| g.sender.clone())
        else {
            return;
        };
        self.regions.tasks.gather(
            scattered,
            local,
            Box::new(move |_, local, got| {
                for line in crate::game::region_tasks::merged_lines(local, got) {
                    sender.send(
                        C::SystemChat(play::SystemChat {
                            content: horizon_client::lan::data::component_nbt(&line.component()),
                            overlay: false,
                        })
                        .encode(),
                    );
                }
            }),
            self.regions.abandoned.as_deref(),
        );
    }

    /// The `broadcastToAdmins` lines a command queued (`source`: the guest
    /// whose it was; none for the host's or the console's): every other
    /// operator (`admin_feedback::is_op`) gets them, and the console logs
    /// them as the server's own system messages (MinecraftServer.sendSystemMessage).
    pub(in crate::game) fn send_admin_feedback(&mut self, source: Option<u32>) {
        let Some(host) = self.lan.as_ref() else {
            return;
        };
        // server.toml's `admin_feedback_to_ops` off: the console's log only.
        let to_ops = host.hub.admin_feedback_to_ops;
        for (line, ops, console) in std::mem::take(&mut self.admin_feedback) {
            if ops && to_ops {
                send_admin_feedback_to_hub(&host.hub, source, &line);
            }
            if console {
                crate::game::dedicated::log("INFO", &format!("System chat: {}", line.plain()));
            }
        }
    }

    /// ServerGamePacketListenerImpl.handleCustomCommandSuggestions: the
    /// completions of the command typed so far (after an optional slash), for
    /// the nodes the tree marks `ask_server`.
    /// ServerCommandSuggestionsProvider.tryProcessRequest: answer the latest request if this
    /// tick's answer is free. One client asking a hundred times a tick costs one parse.
    pub(super) fn guest_try_suggestions(&mut self, conn: u32) {
        let Some(host) = self.lan.as_mut() else {
            return;
        };
        let play = host.play.entry(conn).or_default();
        if !play.suggestion_budget {
            return;
        }
        let Some(payload) = play.suggestion.take() else {
            return;
        };
        play.suggestion_budget = false;
        self.guest_suggestions(conn, &payload);
    }

    pub(in crate::game) fn guest_suggestions(&mut self, conn: u32, payload: &[u8]) {
        self.sync_shared_player_visibility();
        let Some(host) = self.lan.as_ref() else {
            return;
        };
        let mut r = horizon_protocol::buf::Reader::new(payload);
        let (Ok(id), Ok(text)) = (r.varint(), r.string(32500)) else {
            return;
        };
        let Some(permission) = host.hub.guest(conn).map(|g| g.permission) else {
            return;
        };
        let Some((player_uuid, player_name)) =
            host.hub.guest(conn).map(|g| (g.uuid, g.name.clone()))
        else {
            return;
        };
        // The paths a permission node refuses this player, which their sent tree leaves out.
        let hidden_paths = host
            .hub
            .guest(conn)
            .map(|g| g.hidden_command_paths.clone())
            .unwrap_or_default();
        let skip = usize::from(text.starts_with('/'));
        let command = &text[skip..];
        // The shared dispatcher has a gated usage at level zero, so completing from it would offer
        // a denied path: complete from the player's own tree, the one their client was sent.
        let d = if hidden_paths.is_empty() {
            self.ui.dispatcher.0.clone()
        } else {
            std::sync::Arc::new(self.ui.dispatcher.0.without_paths(&hidden_paths))
        };
        // Server players and lists, not the host's registries: a logical server has no local player.
        let triggers =
            super::super::scoreboard::trigger_objectives_for(&self.score.board, &player_name);
        let mut players = if self.is_logical_server() {
            Vec::new()
        } else {
            self.ui.registries.players.clone()
        };
        // The players this viewer may see (local and in the server's other regions).
        if let Some(viewer) = host.hub.guest(conn) {
            let seen = host.hub.visible_online_players(Some(viewer));
            players.extend(seen.into_iter().map(|(_, name)| name));
        }
        let (ops, banned_players, banned_ips, whitelisted) = match &self.server_lists {
            Some(lists) => {
                let l = lists.lock().unwrap();
                (
                    l.ops
                        .entries()
                        .iter()
                        .map(|e| e.user.name.clone())
                        .collect(),
                    l.bans
                        .entries()
                        .iter()
                        .map(|e| e.user.name.clone())
                        .collect(),
                    l.ip_bans.entries().iter().map(|e| e.user.clone()).collect(),
                    l.white
                        .entries()
                        .iter()
                        .map(|e| e.user.name.clone())
                        .collect(),
                )
            }
            None => Default::default(),
        };
        let reg = self.suggestion_registries();
        let level = std::mem::replace(&mut reg.permission, permission);
        let own_sender = reg
            .sender
            .replace(horizon_client_core::registries::CommandSender {
                uuid: player_uuid,
                name: player_name.clone(),
            });
        let own_players = std::mem::replace(&mut reg.players, players);
        let own_ops = std::mem::replace(&mut reg.ops, ops);
        let own_banned = std::mem::replace(&mut reg.banned_players, banned_players);
        let own_banned_ips = std::mem::replace(&mut reg.banned_ips, banned_ips);
        let own_whitelisted = std::mem::replace(&mut reg.whitelisted, whitelisted);
        let own_triggers = std::mem::replace(&mut reg.trigger_objectives, triggers);
        // Commands.sendCommands prunes the tree a player's client completes from; the answer the
        // server sends follows the same test, so a child literal of a path the sender may not run
        // is not offered either (Bukkit hides it; brigadier alone lists every child).
        let (range, mut suggestions) = self.guest_command_suggestions(conn, &d, command);
        // An empty Brigadier result has no replacement range. Mods adding the first
        // completion still need the range of the token being typed.
        let (start, end) = if suggestions.is_empty() {
            let parse = d.parse(command, &self.ui.registries);
            let (_, start, _) = parse.context.suggestion_context(command.len());
            (start.min(command.len()), command.len())
        } else {
            range
        };
        self.native_tab_complete(
            player_uuid,
            &player_name,
            command,
            [start, end],
            &mut suggestions,
        );
        // The packet carries one range: a mod's suggestion for a narrower range (the last word of a
        // greedy argument) is widened to it as brigadier's Suggestions.create does, or the client
        // replaced the words in front of it.
        let (start, end) = merge_suggestion_ranges(command, (start, end), &mut suggestions);
        let reg = self.suggestion_registries();
        reg.permission = level;
        reg.sender = own_sender;
        reg.players = own_players;
        reg.ops = own_ops;
        reg.banned_players = own_banned;
        reg.banned_ips = own_banned_ips;
        reg.whitelisted = own_whitelisted;
        reg.trigger_objectives = own_triggers;
        // ServerCommandSuggestionsProvider.limitSuggestionCount.
        suggestions.truncate(1000);
        let utf16 = |byte: usize| command[..byte.min(command.len())].encode_utf16().count() as i32;
        let mut w = horizon_protocol::buf::Writer::new();
        w.varint(id);
        let (start, length) = if suggestions.is_empty() {
            (0, 0)
        } else {
            (utf16(start) + skip as i32, utf16(end) - utf16(start))
        };
        w.varint(start);
        w.varint(length);
        w.varint(suggestions.len() as i32);
        for s in &suggestions {
            w.string(&s.text);
            w.bool(s.tooltip.is_some());
            if let Some(tip) = &s.tooltip {
                w.nbt(&literal(tip));
            }
        }
        let Some(host) = self.lan.as_ref() else {
            return;
        };
        host.hub.send_to(
            conn,
            &C::Unknown(
                horizon_protocol::ids::play::clientbound::COMMAND_SUGGESTIONS,
                w.data,
            ),
        );
    }
}

/// Brigadier's `Suggestions.create`: one range for all suggestions (the smallest start, the largest
/// end); each suggestion's text is widened with the typed text between that range and its own.
fn merge_suggestion_ranges(
    command: &str,
    range: (usize, usize),
    suggestions: &mut [horizon_client_core::suggestion::Suggestion],
) -> (usize, usize) {
    let clamp = |i: usize| i.min(command.len());
    let start = suggestions
        .iter()
        .map(|s| clamp(s.range.0))
        .min()
        .unwrap_or(range.0);
    let end = suggestions
        .iter()
        .map(|s| clamp(s.range.1))
        .max()
        .unwrap_or(range.1);
    for s in suggestions.iter_mut() {
        let (s0, s1) = (clamp(s.range.0), clamp(s.range.1));
        if (s0, s1) != (start, end) && command.is_char_boundary(s0) && command.is_char_boundary(s1)
        {
            s.text = format!("{}{}{}", &command[start..s0], s.text, &command[s1..end]);
            s.range = (start, end);
        }
    }
    (start, end)
}

/// Sends an operator feedback line to every other local op and every remote-region op in the
/// shared roster (skipping `source`).
pub(super) fn send_admin_feedback_to_hub(
    hub: &horizon_client::lan::hub::Hub,
    source: Option<u32>,
    line: &horizon_client::text::Text,
) {
    let content = horizon_client::lan::data::component_nbt(&line.component());
    let packet = C::SystemChat(play::SystemChat {
        content,
        overlay: false,
    });
    for g in &hub.guests {
        if g.participates_online() && Some(g.conn) != source && admin_feedback::is_op(hub, g.uuid) {
            g.send(&packet);
        }
    }
    let others = hub.roster_others_list();
    if !others.is_empty() {
        let encoded = packet.encode();
        for e in others {
            if Some(e.conn) != source && admin_feedback::is_op(hub, e.uuid) {
                e.sender.send(encoded.clone());
            }
        }
    }
}

#[cfg(test)]
mod merge_tests {
    use super::merge_suggestion_ranges;
    use horizon_client_core::suggestion::Suggestion;

    fn sug(range: (usize, usize), text: &str) -> Suggestion {
        Suggestion {
            range,
            text: text.into(),
            tooltip: None,
            int_value: None,
        }
    }

    #[test]
    fn a_last_word_suggestion_keeps_the_words_in_front_of_it() {
        // `mod kit give ` with the greedy argument starting at 8 ("give"); the mod answers for the last word only.
        let command = "mod kit give ";
        let mut list = vec![sug((13, 13), "ranger")];
        let range = merge_suggestion_ranges(command, (8, 13), &mut list);
        assert_eq!(range, (13, 13));
        assert_eq!(list[0].apply(command), "mod kit give ranger");
    }

    #[test]
    fn mixed_ranges_widen_to_one() {
        let command = "mod kit give ra";
        let mut list = vec![sug((8, 15), "give"), sug((13, 15), "ranger")];
        let range = merge_suggestion_ranges(command, (8, 15), &mut list);
        assert_eq!(range, (8, 15));
        assert_eq!(list[1].text, "give ranger");
        assert_eq!(list[1].apply(command), "mod kit give ranger");
    }

    #[test]
    fn admin_feedback_reaches_remote_region_operators_only() {
        use super::send_admin_feedback_to_hub;
        use horizon_client::lan::{
            Joined, Lan, NetConfig, Out, PlayerSender,
            chunks::ChunkEncoder,
            data::SyncData,
            guest::Guest,
            hub::{Hub, HubConfig},
        };
        use horizon_client::text::Text;
        use horizon_protocol::packets::configuration::ClientInformation;
        use horizon_protocol::packets::play::Clientbound as C;
        use horizon_world::native_load_context::{
            DataLoadOrigin, LoadContext, LoadInputs, LoopSide,
        };
        use std::sync::{Arc, atomic::AtomicI32, mpsc};

        let config = NetConfig {
            announce: false,
            listen: false,
            ..NetConfig::loopback(0, "AdminFeedbackTest".into(), 4)
        };
        let sync = Arc::new(SyncData::empty());
        let lan = Lan::start_with(sync.clone(), config).unwrap();
        let encoder = ChunkEncoder::new(
            [] as [(Arc<str>, bool); 0],
            &horizon_protocol::registry::Builtin::default(),
            &[],
            &[],
        );
        let hub_config = HubConfig {
            default_game_mode: 0,
            guest_commands: false,
            force_game_mode: false,
            hardcore: false,
            view_distance: 10,
            simulation_distance: 10,
            dimension: "minecraft:overworld".into(),
            allow_flight: false,
            seed: 0,
            max_players: 20,
            integrated: false,
            levels: Default::default(),
            level_seeds: Default::default(),
        };
        let loop_ctx = Arc::new(
            LoadContext::new(
                DataLoadOrigin::ServerDataLoad,
                Arc::new(LoadInputs::new(
                    Default::default(),
                    std::path::PathBuf::new(),
                )),
                [],
            )
            .loop_context(LoopSide::Server, []),
        );
        let mut region_a = Hub::new(lan, sync, encoder, hub_config, loop_ctx);
        let mk_guest = |conn: u32, uuid: u128, name: &str| {
            let (tx, rx) = mpsc::channel();
            let mut g = Guest::new(
                Joined {
                    conn,
                    uuid,
                    name: name.into(),
                    properties: Vec::new(),
                    info: ClientInformation::new(8),
                    brand: "vanilla".into(),
                    sender: PlayerSender::new(tx, Arc::default()),
                    latency: Arc::new(AtomicI32::new(0)),
                    address: "127.0.0.1:25565".parse().unwrap(),
                    expected: false,
                },
                conn as i32,
                [0.5, 64.0, 0.5],
                8,
            );
            g.placed = true;
            g.loaded = true;
            (g, rx)
        };

        let (issuer, issuer_rx) = mk_guest(1, 101, "IssuerOp");
        let (remote_op, remote_op_rx) = mk_guest(2, 102, "RemoteOp");
        let (remote_plain, remote_plain_rx) = mk_guest(3, 103, "RemotePlain");
        let vop_sink = Arc::new(horizon_client::lan::virtual_op::CaptureSink::new(16, None));
        let vop = Guest::virtual_operator(
            9050,
            0xDEAD_BEEF_CAFE_0050u128,
            "VirtualOp".into(),
            9051,
            ("minecraft:overworld".into(), [0.5, 64.0, 0.5]),
            None,
            Arc::clone(&vop_sink),
        );

        region_a.ops.insert(101, 4);
        region_a.ops.insert(102, 4);
        region_a.ops.insert(vop.uuid, 4);
        region_a.guests.push(issuer);
        region_a.guests.push(vop);
        region_a.publish_roster();

        let mut region_b = region_a.region_shell();
        region_b.copy_region_settings(&region_a);
        region_b.guests.push(remote_op);
        region_b.guests.push(remote_plain);
        region_b.publish_roster();

        send_admin_feedback_to_hub(&region_a, Some(1), &Text::literal("[IssuerOp: Set time]"));

        let drain_sys = |rx: &mpsc::Receiver<Out>| -> Vec<String> {
            let mut out = Vec::new();
            for item in rx.try_iter() {
                let bodies = match item {
                    Out::Packet(b) => vec![b],
                    Out::Packets(bs) => bs,
                    Out::Disconnect(_) => continue,
                };
                for body in bodies {
                    let mut reader = horizon_protocol::buf::Reader::new(&body);
                    let id = reader.varint().unwrap();
                    if let C::SystemChat(p) = C::decode(id, reader.rest()).unwrap() {
                        out.push(horizon_protocol::text::plain(
                            &p.content,
                            &Default::default(),
                        ));
                    }
                }
            }
            out
        };

        assert!(
            drain_sys(&issuer_rx).is_empty(),
            "source op does not receive duplicate admin feedback"
        );
        assert_eq!(
            drain_sys(&remote_op_rx),
            vec!["[IssuerOp: Set time]"],
            "remote op in another region receives admin feedback"
        );
        assert!(
            drain_sys(&remote_plain_rx).is_empty(),
            "remote non-op does not receive admin feedback"
        );
        assert!(
            vop_sink.since(0).is_empty(),
            "virtual operator must not receive admin feedback broadcasts"
        );
    }
}

#[cfg(test)]
#[path = "tests/kill_order_tests.rs"]
mod kill_order_tests;

#[cfg(test)]
mod travel_frame_tests {
    use super::*;
    use crate::game::{commands::Target, native_entity_refs::tests::with_game};

    #[test]
    #[ignore = "daily"]
    fn a_nested_travel_command_keeps_the_suspended_mob_source() {
        with_game(|game| {
            game.options.dedicated = Some(Vec::new());
            game.build_registries();
            assert!(game.as_console(|g| g.run_command(
                "summon pig 2.5 122 2.5 {UUID:[I;31445,0,0,1],NoAI:1b,NoGravity:1b}"
            )));
            let id = *game
                .persist
                .uuids
                .iter()
                .find(|(_, words)| **words == [31445, 0, 0, 1])
                .unwrap()
                .0;
            let target = Target::Mob(id);
            let held = game.hold_sources();
            // A travel hook runs its own command, moving the entity that the
            // suspended function's source refers to. The old body is retained
            // even after that independent execute chain releases its sources.
            game.with_function_travel_frame(|g| {
                assert!(g.as_console(|g| g.run_command(
                    "execute as @e[type=pig,limit=1] run execute in minecraft:the_nether run tp @s 11.5 122 11.5"
                )));
            });
            assert_eq!(game.target_level(target), Dim::Overworld);
            assert_eq!(game.target_position(target), Some([2.5, 122.0, 2.5]));
            assert!(game.left_entity(target).is_some());
            game.release_sources(held);
            assert!(game.left_entity(target).is_none());
        });
    }
}

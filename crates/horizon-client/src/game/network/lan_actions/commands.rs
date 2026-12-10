use super::*;

impl Game<'_> {
    /// Commands.performCommand for a guest, with the message arguments it
    /// signed (none after an unsigned command packet). The packet's command has no chat slash, and
    /// vanilla parses it as sent: a leading `/` is part of the command (a mod's `//set` is `/set`).
    pub(in crate::game) fn guest_command(
        &mut self,
        conn: u32,
        command: &str,
        signed: Option<Vec<(String, horizon_client::lan::hub::chat::ChatMessage)>>,
    ) {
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
            return;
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
            return;
        }
        if self.guest_message_command(conn, command, signed.as_ref()) {
            return;
        }
        // ListPlayersCommand needs no permission and lists every player. A mod that took `list`
        // over (`replace_vanilla_commands`) answers it instead, as every other path asks.
        let words: Vec<&str> = command.split(' ').collect();
        let Some(host) = self.lan.as_ref() else {
            return;
        };
        if words[0] == "list"
            && (words.len() == 1 || words[1..] == ["uuids"])
            && self.native_commands.taken("list").is_none()
        {
            let content = host.hub.list_reply(words.len() == 2);
            host.hub.send_to(
                conn,
                &C::SystemChat(play::SystemChat {
                    content,
                    overlay: false,
                }),
            );
            return;
        }
        // Horizon's mute commands (game/administration/mutes.rs), on dedicated servers.
        // A mod that registers the root has it instead (`builtin_yields`).
        if crate::game::mutes::MUTE_COMMANDS.contains(&words[0])
            && host.hub.mutes.is_some()
            && !self.native_commands.builtin_yields(words[0])
        {
            self.with_lan_lifted(|game, host| game.guest_mute_command(host, conn, &words));
            return;
        }
        // Horizon's `/tempban` (game/administration/tempban.rs), on dedicated servers.
        if crate::game::tempban::TEMPBAN_COMMANDS.contains(&words[0])
            && self.server_lists.is_some()
            && !self.native_commands.builtin_yields(words[0])
        {
            self.with_lan_lifted(|game, host| game.guest_tempban_command(host, conn, &words));
            return;
        }
        // A native mod's command, for every player its level allows,
        // whether the world allows commands or not (game/modding/native_server.rs).
        let allowed = self.options.dedicated.is_some() || self.allow_commands();
        let Some(host) = self.lan.as_mut() else {
            return;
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
                return;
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
                return;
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
            return;
        }
        // The guest's own level (Commands.performCommand with the player's
        // source): an operator's on a dedicated server, never the host's.
        let Some(permission) = host.hub.guest(conn).map(|g| g.permission) else {
            return;
        };
        host.commands.push(GuestCommand {
            conn,
            command: command.to_owned(),
            permission,
            integrated,
            quiet: false,
        });
    }

    /// The guests' queued commands, run with the hub in `self.lan` so that
    /// they reach the other players too (`/give Bob`, `/tp Bob`, `/kick`).
    pub(in crate::game) fn run_guest_commands(&mut self) {
        loop {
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
        let swap = self.enter_guest(c.conn)?;
        let (mut ok, mut lines) = self.in_entered_turn(swap, |game| {
            game.chat_capture = Some(Vec::new());
            let level = std::mem::replace(&mut game.ui.registries.permission, c.permission);
            let ok = if game.perform_native_command(c.conn, c.permission, &c.command) {
                true
            } else if c.quiet {
                game.run_command_quietly(&c.command)
            } else {
                game.run_command(&c.command)
            };
            game.ui.registries.permission = level;
            (ok, game.chat_capture.take().unwrap_or_default())
        });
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
        // What the command earned is announced before its feedback.
        self.announce_guest_advancements();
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
                let content = horizon_client::lan::data::component_nbt(&line.component());
                for g in &host.hub.guests {
                    if Some(g.conn) != source && admin_feedback::is_op(&host.hub, g.uuid) {
                        g.send(&C::SystemChat(play::SystemChat {
                            content: content.clone(),
                            overlay: false,
                        }));
                    }
                }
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
        // Server players and lists, not the host's registries: a dedicated server has no local player.
        let triggers =
            super::super::scoreboard::trigger_objectives_for(&self.score.board, &player_name);
        let mut players = if self.options.dedicated.is_some() {
            Vec::new()
        } else {
            self.ui.registries.players.clone()
        };
        players.extend(host.hub.online_players().map(|g| g.name.clone()));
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
}

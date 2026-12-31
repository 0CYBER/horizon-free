// Included in commands/mod.rs to preserve its existing module scope.

impl Game<'_> {
    /// ListPlayersCommand: every online player in join order (a single-player
    /// owner is one of them), including players held by worker regions, with the
    /// count and the max. Non-privileged player callers do not see vanished
    /// players they lack permission to see.
    pub(in crate::game) fn cmd_list(&mut self, ctx: &Context) -> R<i32> {
        self.sync_shared_player_visibility();
        let source_is_player = self
            .command_source
            .map_or(self.lan_acting.is_some() || self.player.is_some(), |s| {
                s.origin_player
            });
        let players: Vec<(u128, String)> = if source_is_player && let Some(acting) = self.lan_acting
        {
            self.lan
                .as_ref()
                .and_then(|h| {
                    h.hub
                        .guest(acting)
                        .map(|viewer| h.hub.visible_online_players(Some(viewer)))
                })
                .unwrap_or_default()
        } else if let Some((remote_conn, permission)) = self
            .regions
            .remote_source
            .as_ref()
            .and_then(|s| s.conn.map(|conn| (conn, s.permission)))
        {
            let candidates = self
                .lan
                .as_ref()
                .map(|h| h.hub.visible_online_players(None))
                .unwrap_or_default();
            let viewer_uuid = self.lan.as_ref().and_then(|h| {
                h.hub.guest(remote_conn).map(|g| g.uuid).or_else(|| {
                    h.hub
                        .far_players()
                        .into_iter()
                        .find(|f| f.conn == remote_conn)
                        .map(|f| f.uuid)
                })
            });
            let mut visible = Vec::with_capacity(candidates.len());
            for (uuid, name) in candidates {
                let can_see = if viewer_uuid == Some(uuid)
                    || self
                        .lan
                        .as_ref()
                        .is_some_and(|h| h.hub.sees(permission, uuid))
                {
                    true
                } else if let Some(viewer) = viewer_uuid
                    && let Some(node) = self
                        .lan
                        .as_ref()
                        .and_then(|h| h.hub.node_hidden.get(&uuid).cloned())
                {
                    self.kept_node_answer(&node, viewer)
                        && !self.lan.as_ref().is_some_and(|h| h.hub.is_refreshing(uuid))
                } else {
                    false
                };
                if can_see {
                    visible.push((uuid, name));
                }
            }
            visible
        } else {
            self.lan
                .as_ref()
                .map(|h| h.hub.visible_online_players(None))
                .unwrap_or_default()
        };
        let max = self
            .lan
            .as_ref()
            .map_or(horizon_client::lan::MAX_PLAYERS, |h| {
                h.hub.lan.shared.max_players()
            });
        let uuids = ctx.has("uuids");
        let mut names = Text::empty();
        for (k, (uuid, name)) in players.iter().enumerate() {
            if k > 0 {
                // ComponentUtils.formatList: gray commas.
                names.push(Text::colored(", ", text::GRAY));
            }
            if uuids {
                names.push(Text::translate(
                    "commands.list.nameAndId",
                    &[
                        Text::literal(name.as_str()),
                        Text::literal(horizon_protocol::crypto::uuid_string(*uuid)),
                    ],
                ));
            } else {
                names.push(self.player_text(name, *uuid));
            }
        }
        let count = players.len();
        self.feedback_unbroadcast(Text::translate(
            "commands.list.players",
            &[
                Text::literal(count.to_string()),
                Text::literal(max.to_string()),
                names,
            ],
        ));
        Ok(count as i32)
    }
    /// The player UUID for `chat_recipient` on a command source's broadcast:
    /// the executing player's UUID when the source is a player (guest or host),
    /// or `0` (nil) when the source is not a player (console, command block, function).
    fn source_chat_sender(&mut self) -> u128 {
        match self.command_source {
            Some(source) => match source.entity {
                Some(Target::Guest(conn)) => self.command_guest(conn).map_or(0, |guest| guest.uuid),
                Some(Target::Player) => self.acting_chat_sender(),
                _ => 0,
            },
            None => self.acting_chat_sender(),
        }
    }

    fn acting_chat_sender(&mut self) -> u128 {
        if let Some(uuid) = self.lan_acting_uuid {
            uuid
        } else if self.player.is_some() {
            horizon_client::lan::playerdata::ints_uuid(self.level.ensure_player_uuid())
        } else {
            0
        }
    }

    /// `SayCommand.register`: resolve the source name and broadcast unsigned announcements.
    /// `/me` and `/msg` go through it too; `say.rs` has the lines they send.
    fn cmd_say(&mut self, id: &str, ctx: &Context) -> R<i32> {
        if id == "say" || id == "me" {
            self.say_emote_lines(id, ctx)
        } else {
            self.whisper_lines(ctx)
        }
    }
    /// `MsgCommand.sendMessage` from a source that is no player (the console, a command block): the
    /// source is told the outgoing line of each target, and each player of the server gets the incoming
    /// one. The count of targets is the command's result.
    fn whisper_from_source(
        &mut self,
        targets: &[Target],
        name: &Text,
        message: &Text,
        hidden: &[u128],
    ) -> i32 {
        for &t in targets {
            let outgoing = Text::translate(
                "commands.message.display.outgoing",
                &[self.target_name(t), message.clone()],
            )
            .with_color(text::GRAY)
            .italic();
            self.feedback_unbroadcast(outgoing);
        }
        // `hidden` is who `whisper_recipient` kept a forwarded player
        // whisper from; the outgoing lines above are told either way.
        let guests: Vec<usize> = targets
            .iter()
            .filter_map(|&t| self.target_guest(t))
            .filter(|&index| {
                hidden.is_empty()
                    || self
                        .lan
                        .as_ref()
                        .and_then(|host| host.hub.guests.get(index))
                        .is_none_or(|guest| !hidden.contains(&guest.uuid))
            })
            .collect();
        if let Some(host) = &self.lan {
            host.hub.whisper_from_source(
                &guests,
                horizon_client::lan::data::component_nbt(&name.component()),
                &message.plain(),
            );
        }
        targets.len() as i32
    }
    /// The guest a player target is: another player by connection, or the player in place while a
    /// guest's command runs as them. None for the host's own player and anything else.
    fn target_guest(&self, target: Target) -> Option<usize> {
        match target {
            Target::Guest(conn) => self.guest_index(conn),
            Target::Player => self.guest_index(self.lan_acting?),
            _ => None,
        }
    }
    /// MessageArgument: `@p`-style selectors in a message become names.
    pub(in crate::game) fn expand_selectors(&mut self, raw: &str) -> Text {
        message::expand_selectors(self, raw).0
    }
}

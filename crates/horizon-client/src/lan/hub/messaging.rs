// Included in lan/hub.rs to preserve its existing module scope.
// Level weather/clock broadcasts, system/overlay/chat messages, player listing, and kicks/transfers.

impl Hub {
    /// `PlayerList.broadcastAll(packet, dimension)`: the players in the level in place.
    pub fn broadcast_level(&self, packet: &C) {
        let mut body = None;
        for g in self.guests.simulation_iter().filter(|g| self.watches(g)) {
            let body = body.get_or_insert_with(|| super::Body::shared(packet.encode()));
            g.sender.send_many([body.clone()]);
        }
    }
    /// [`Self::broadcast_level`] of a weather change, except to the players a mod gave a weather
    /// of their own (`Guest::weather_override`), whose client keeps it.
    pub(super) fn broadcast_weather(&self, packet: &C) {
        let mut body = None;
        for g in self
            .guests
            .simulation_iter()
            .filter(|g| self.watches(g) && g.weather_override.is_none())
        {
            let body = body.get_or_insert_with(|| super::Body::shared(packet.encode()));
            g.sender.send_many([body.clone()]);
        }
    }
    /// [`Self::broadcast_level`] of a clock change (`packet`, a jump or a new `rate` of the level's
    /// clock). A player a mod gave a time of their own (`Guest::time_override`) is sent their own
    /// clock again when it is an offset to the level's, and nothing when it is a fixed time.
    pub(super) fn broadcast_clock(&self, world: &World, rate: f32, packet: &C) {
        let mut body = None;
        for g in self.guests.simulation_iter().filter(|g| self.watches(g)) {
            match g.time_override {
                None => {
                    let body = body.get_or_insert_with(|| super::Body::shared(packet.encode()));
                    g.sender.send_many([body.clone()]);
                }
                Some((_, true)) => g
                    .sender
                    .send(self.time_packet_for(world, rate, g.time_override).encode()),
                Some((_, false)) => {}
            }
        }
    }
    /// `Player#setPlayerWeather` / `resetPlayerWeather`: gives the guest at `i` the rain and
    /// thunder levels `weather` (rain above 0 is raining), or with None the level's own
    /// (`level`: raining, rain level, thunder level) again, and sends them at once. The level's
    /// weather changes no longer reach the guest while it has one.
    pub fn set_guest_weather(
        &mut self,
        i: usize,
        weather: Option<(f32, f32)>,
        level: (bool, f32, f32),
    ) {
        self.guests.update(i, |g| g.weather_override = weather);
        let (raining, rain, thunder) = match weather {
            Some((rain, thunder)) => (rain > 0.0, rain, thunder),
            None => level,
        };
        let g = &self.guests[i];
        for (event, param) in [
            (
                if raining {
                    game_event::START_RAINING
                } else {
                    game_event::STOP_RAINING
                },
                0.0,
            ),
            (game_event::RAIN_LEVEL, rain),
            (game_event::THUNDER_LEVEL, thunder),
        ] {
            g.send(&C::GameEvent(play::GameEvent { event, param }));
        }
    }
    /// `Player#setPlayerTime` / `resetPlayerTime`: gives the guest at `i` the day time `time`
    /// (ticks and whether they are an offset to the level's clock), or with None the level's own,
    /// and sends its clocks at once.
    pub fn set_guest_time(
        &mut self,
        i: usize,
        time: Option<(i64, bool)>,
        world: &World,
        rate: f32,
    ) {
        self.guests.update(i, |g| g.time_override = time);
        self.guests[i].send(&self.time_packet_for(world, rate, time));
    }
    /// `DedicatedServer.sendLowDiskSpaceWarning`: the players with
    /// `PermissionLevel.ADMINS` (3) or more get `ClientboundLowDiskSpaceWarningPacket`.
    pub fn send_low_disk_space_warning(&self) {
        self.send_to_players(
            &C::LowDiskSpaceWarning(horizon_protocol::packets::Empty),
            |_, _, permission| permission >= 3,
        );
    }
    /// Sends `packet` to the placed players of the whole server that `hears` picks by connection, UUID and
    /// permission level: this hub's own and those of the other hubs (a region holds them), as
    /// `PlayerList.getPlayers()` is every player.
    pub(in crate::lan) fn send_to_players(
        &self,
        packet: &C,
        hears: impl Fn(u32, u128, u8) -> bool,
    ) {
        let mut body = None;
        let mut send = |sender: &super::PlayerSender| {
            let body = body.get_or_insert_with(|| super::Body::shared(packet.encode()));
            sender.send_many([body.clone()]);
        };
        self.guests
            .iter()
            .filter(|g| g.placed && g.participates_online())
            .filter(|g| hears(g.conn, g.uuid, g.permission))
            .for_each(|g| send(&g.sender));
        self.roster_others_list()
            .iter()
            .filter(|e| hears(e.conn, e.uuid, e.permission))
            .for_each(|e| send(&e.sender));
    }
    pub fn broadcast_except(&self, conn: u32, packet: &C) {
        let mut body = None;
        for g in self
            .guests
            .simulation_iter()
            .filter(|g| g.placed && g.conn != conn && g.participates_online())
        {
            let body = body.get_or_insert_with(|| super::Body::shared(packet.encode()));
            g.sender.send_many([body.clone()]);
        }
    }
    /// PlayerList.broadcastSystemMessage.
    pub fn system_message(&self, content: Tag) {
        self.system_message_to(content, |_| true);
    }
    /// A system message for the guests `hears` picks by name
    /// (`PlayerList.broadcastSystemToTeam` and its kin).
    pub fn system_message_to(&self, content: Tag, hears: impl Fn(&str) -> bool) {
        self.send_system(
            content,
            |g| g.participates_online() && hears(&g.name),
            |e| e.info.name.as_deref().is_some_and(&hears),
        );
    }
    /// A system message for the placed guests `to` picks and remote-region players `remote` picks.
    pub fn system_message_to_guests(
        &self,
        content: Tag,
        to: impl FnMut(&Guest) -> bool,
        remote: impl FnMut(&super::RosterEntry) -> bool,
    ) {
        self.send_system(content, to, remote);
    }
    /// A system message about `actor` (advancements, deaths): when `actor` is hidden via
    /// `player_hide` / `player_hide_node`, delivery is scoped to `actor` and viewers who can see
    /// `actor` (`sees_from` locally, `sees` across regions) in addition to `hears`. When `actor`
    /// is not hidden, identical to [`Self::system_message_to`].
    pub fn system_message_about(&self, actor: u128, content: Tag, hears: impl Fn(&str) -> bool) {
        self.system_line_about(actor, None, content, hears);
    }
    /// [`Self::system_message_about`] for a `line` (a death or an advancement): a player who asked not to be sent
    /// that line (`player_hide_messages`) is not sent it.
    pub fn system_line_about(
        &self,
        actor: u128,
        line: Option<SystemLine>,
        content: Tag,
        hears: impl Fn(&str) -> bool,
    ) {
        let kept =
            |uuid: u128| uuid == actor || line.is_none_or(|l| !self.lan.shared.hides_line(uuid, l));
        if self.hidden.contains_key(&actor) {
            self.system_message_to_guests(
                content,
                |g| {
                    g.participates_online()
                        && (g.uuid == actor || self.sees_from(g, actor))
                        && hears(&g.name)
                        && kept(g.uuid)
                },
                |e| {
                    (e.uuid == actor || self.sees(e.permission, actor))
                        && e.info.name.as_deref().is_some_and(&hears)
                        && kept(e.uuid)
                },
            );
        } else {
            self.system_message_to_guests(
                content,
                |g| g.participates_online() && hears(&g.name) && kept(g.uuid),
                |e| e.info.name.as_deref().is_some_and(&hears) && kept(e.uuid),
            );
        }
    }
    /// `ServerPlayer.sendSystemMessage` to the guest with `uuid`, in any dimension.
    pub fn system_message_to_player(&self, uuid: u128, content: Tag) {
        self.send_system(
            content,
            |g| g.receives_packets() && g.uuid == uuid,
            |e| e.uuid == uuid,
        );
    }
    /// `ServerPlayer.sendSystemMessage(Component, false)` to the placed guests `to` picks: not to one whose
    /// chat is hidden (`acceptsSystemMessages`: HIDDEN, 2, takes only an overlay). The players of the other hubs
    /// (other regions, the server's thread) are sent it too when `remote` picks them from the shared roster: a
    /// death or a message to everyone reaches every region's players.
    pub(super) fn send_system(
        &self,
        content: Tag,
        mut to: impl FnMut(&Guest) -> bool,
        mut remote: impl FnMut(&super::RosterEntry) -> bool,
    ) {
        let body = super::Body::shared(
            C::SystemChat(play::SystemChat {
                content,
                overlay: false,
            })
            .encode(),
        );
        for g in self
            .guests
            .iter()
            .filter(|g| g.placed && g.info.chat_visibility != 2 && to(g))
        {
            g.sender.send_many([body.clone()]);
        }
        for e in self.remote_roster() {
            if remote(&e) {
                e.sender.send(body.to_vec());
            }
        }
    }
    /// `ServerPlayer.sendOverlayMessage` to every guest (the action bar).
    pub fn overlay_message(&self, content: Tag) {
        self.broadcast(&C::SystemChat(play::SystemChat {
            content,
            overlay: true,
        }));
    }
    /// Reported sleep counts from resident regions in `dim`.
    pub fn away_sleep_for(&self, dim: &str) -> (i64, i64, i64) {
        self.away_sleep.get(dim).copied().unwrap_or((0, 0, 0))
    }
    /// Sets reported sleep counts from resident regions in `dim`.
    pub fn set_away_sleep(&mut self, dim: &str, counts: (i64, i64, i64)) {
        if counts == (0, 0, 0) {
            self.away_sleep.remove(dim);
        } else {
            self.away_sleep.insert(dim.to_owned(), counts);
        }
    }
    /// Subtracts a region's reported sleep counts from `dim`'s total when that region ends or lands.
    pub fn take_away_sleep(&mut self, dim: &str, delta: (i64, i64, i64)) {
        let current = self.away_sleep_for(dim);
        let next = (
            (current.0 - delta.0).max(0),
            (current.1 - delta.1).max(0),
            (current.2 - delta.2).max(0),
        );
        self.set_away_sleep(dim, next);
    }
    /// Records a night-skip wake request for `dim`.
    pub fn request_wake(&mut self, dim: &str) {
        self.wake_request.insert(dim.to_owned());
    }
    /// Whether `dim` has a pending night-skip wake request.
    pub fn has_wake_request(&self, dim: &str) -> bool {
        self.wake_request.contains(dim)
    }
    /// Consumes a pending night-skip wake request for `dim`.
    pub fn take_wake_request(&mut self, dim: &str) -> bool {
        self.wake_request.remove(dim)
    }
    /// [`Self::overlay_message`] to the players of the level in place only
    /// (`ServerLevel.announceSleepStatus`'s `this.players`), including players
    /// in resident regions of the same dimension.
    pub fn overlay_message_here(&self, content: Tag) {
        let packet = C::SystemChat(play::SystemChat {
            content,
            overlay: true,
        });
        self.broadcast_to(
            &packet,
            self.guests.simulation_iter().filter(|g| self.here(g)),
        );
        let body = packet.encode();
        for e in self.remote_roster() {
            if e.place
                .as_ref()
                .is_some_and(|p| p.dimension == self.config.dimension.as_str())
            {
                e.sender.send(body.clone());
            }
        }
    }
    /// A chat message from the host (a disguised chat: the host has no connection to sign with).
    pub fn chat(&self, sender: &str, text: &str) {
        self.broadcast(&C::DisguisedChat(play::DisguisedChat {
            message: literal(text),
            chat_type: play::ChatTypeBound {
                chat_type: play::ChatTypeHolder::Registry(self.chat_type),
                name: literal(sender),
                target: None,
            },
        }));
    }
    /// Every online player visible to `viewer` (this hub's placed players and the other hubs'
    /// players from the shared roster). When `viewer` is `None` (a privileged source such as the
    /// server console), every online player is returned.
    pub fn visible_online_players(&self, viewer: Option<&Guest>) -> Vec<(u128, String)> {
        let Some(viewer) = viewer else {
            let all = self.lan.shared.roster_far_all(|_| false);
            return all.into_iter().map(|p| (p.uuid, p.name)).collect();
        };
        let mut players = Vec::new();
        self.lan.shared.roster_seen(&self.sight(viewer), |e, seen| {
            if seen {
                players.push((e.uuid, e.name.clone()));
            }
        });
        players
    }
    /// ListPlayersCommand's reply: the players in join order (the host of a
    /// LAN world first), as display names (Player.getDisplayName, with the
    /// team's colour and affixes) or names with ids, joined by
    /// gray commas (ComponentUtils.formatList).
    pub fn list_reply(&self, uuids: bool) -> Tag {
        self.list_reply_for(None, uuids)
    }
    /// [`Self::list_reply`] scoped to `viewer` when given (hiding vanished players the viewer
    /// cannot see), and including players held by other hubs when regions are enabled.
    pub fn list_reply_for(&self, viewer: Option<&Guest>, uuids: bool) -> Tag {
        let players = self.visible_online_players(viewer);
        let format = |(uuid, name): &(u128, String)| {
            if uuids {
                Tag::compound([
                    ("translate", string("commands.list.nameAndId")),
                    (
                        "with",
                        Tag::List(vec![
                            string(name),
                            string(&horizon_protocol::crypto::uuid_string(*uuid)),
                        ]),
                    ),
                ])
            } else {
                self.player_display_name(*uuid, name)
            }
        };
        let names = match players.len() {
            0 => string(""),
            1 => format(&players[0]),
            _ => {
                let mut extra = Vec::new();
                for (k, p) in players.iter().enumerate() {
                    if k > 0 {
                        extra.push(Tag::compound([
                            ("text", string(", ")),
                            ("color", string("gray")),
                        ]));
                    }
                    extra.push(format(p));
                }
                Tag::compound([("text", string("")), ("extra", Tag::List(extra))])
            }
        };
        Tag::compound([
            ("translate", string("commands.list.players")),
            (
                "with",
                Tag::List(vec![
                    Tag::Int(players.len() as i32),
                    Tag::Int(self.lan.shared.max_players() as i32),
                    names,
                ]),
            ),
        ])
    }
    /// SayCommand from a source without a player: a disguised chat of type
    /// say_command named after the source, reaching both local guests and
    /// players held by other regions via the shared roster.
    pub fn say(&self, source: &str, text: &str) {
        let bound = self.bind_chat_type("say_command", literal(source), None);
        self.broadcast_source_chat(&bound, literal(text), None, &[]);
    }
    /// Disconnect a guest with a reason (ServerGamePacketListenerImpl.disconnect), once
    /// ([`Guest::begin_disconnect`]): a guest already on the way out keeps its first reason.
    pub fn kick(&mut self, conn: u32, reason: Tag) {
        let text = self.english(&reason);
        let started = self.update_guest(conn, |g| {
            g.begin_disconnect(text.clone(), reason)
                .then(|| (g.uuid, g.name.clone()))
        });
        if let Some((player, name)) = started.flatten() {
            self.pending_kicks.push(HostEvent::Kicked {
                conn,
                player,
                name,
                reason: text,
            });
        }
    }
    /// `TransferCommand.transfer`: the guest's client is handed to another
    /// server (`ClientboundTransferPacket`, the play state's `Transfer`); the
    /// client closes the connection and logs in there. Nothing disconnects the
    /// player here: as in vanilla, the close comes from the client.
    pub fn transfer(&self, conn: u32, host: &str, port: i32) {
        self.send_to(
            conn,
            &C::Transfer(horizon_protocol::packets::configuration::Transfer {
                host: host.to_owned(),
                port,
                properties: Vec::new(),
            }),
        );
    }
    /// Disconnects the held player `uuid` and nothing else: no save (it was
    /// never placed), no word to anyone (no one was told of it). Returns whether
    /// there was one.
    pub fn drop_held(&mut self, uuid: u128) -> bool {
        let Some(index) = self
            .guests
            .find_index_by_uuid(uuid, |g| g.held && !g.placed)
        else {
            return false;
        };
        self.guests.update(index, |g| {
            // Neither a confirm nor an import may take it while its connection closes.
            g.imported = false;
            if g.left_reason.is_empty() {
                g.left_reason = "dropped before its hand-over".to_owned();
            }
            g.sender
                .disconnect(translatable("multiplayer.disconnect.generic", &[]));
            true
        })
    }
}

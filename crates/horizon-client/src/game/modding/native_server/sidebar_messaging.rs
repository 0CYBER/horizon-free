// Player chat/title/action-bar packets, native sidebars, broadcasts, and feedback.

/// A sidebar a server mod shows one player (`native_sidebar`): its title and
/// up to 15 lines, top first, each a text on the left and, where the score's
/// number would be, an optional text on the right.
#[allow(dead_code)]
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct NativeSidebar {
    pub(crate) title: Text,
    pub(crate) lines: Vec<(Text, Option<Text>)>,
}

/// One sidebar a mod sent: the connection it is for (None: a player with no record), and its
/// number among the server's, higher for a later one.
#[derive(Clone, Copy, Debug)]
pub(crate) struct SidebarSend {
    pub(crate) conn: Option<u32>,
    pub(crate) number: u64,
}

/// What becomes of a [`SidebarSend`] in this game.
enum SidebarWay {
    Here,
    /// Another game of the server holds the player: it goes there.
    Follow,
    /// A later one was shown, or the player has come back on another connection.
    Stale,
}

/// The objective a mod's sidebar is sent as: the player's client only; the
/// server's scoreboard never holds it. The space keeps it apart from every
/// objective of the world: commands take only `[A-Za-z0-9_.+-]` in a name.
pub(super) const SIDEBAR_OBJECTIVE: &str = "horizon native sidebar";
/// The objective of a one-shot sidebar (`player_send_sidebar`), apart from the
/// personal one so the two calls never remove or recreate each other's.
pub(super) const SENT_SIDEBAR_OBJECTIVE: &str = "horizon native sent sidebar";

impl Game<'_> {
    /// A system line in that player's chat, also inside a player's hook for
    /// the acting player; false when they aren't on.
    pub(super) fn player_tell(&mut self, player: PlayerRef, line: Text) -> bool {
        let Some(uuid) = self.message_player_uuid(player) else {
            return false;
        };
        self.native_send(uuid, system_chat(&line))
    }
    /// A line over that player's hotbar (the action bar), also inside a
    /// player's hook for the acting player; false when they aren't on.
    pub(super) fn player_action_bar(&mut self, player: PlayerRef, line: Text) -> bool {
        let Some(uuid) = self.message_player_uuid(player) else {
            return false;
        };
        let packet = C::SystemChat(play::SystemChat {
            content: component_nbt(&line.component()),
            overlay: true,
        });
        self.native_send(uuid, packet)
    }
    /// The big title in the middle of that player's screen, as `/title <player> title` sends
    /// it; false when they aren't on.
    pub(super) fn player_title(&mut self, player: PlayerRef, title: Text) -> bool {
        let Some(uuid) = self.message_player_uuid(player) else {
            return false;
        };
        let packet = C::SetTitleText(play::Text {
            text: component_nbt(&title.component()),
        });
        self.native_send(uuid, packet)
    }
    /// The line shown under that player's next title, as `/title <player> subtitle` sends it;
    /// false when they aren't on.
    pub(super) fn player_subtitle(&mut self, player: PlayerRef, subtitle: Text) -> bool {
        let Some(uuid) = self.message_player_uuid(player) else {
            return false;
        };
        let packet = C::SetSubtitleText(play::Text {
            text: component_nbt(&subtitle.component()),
        });
        self.native_send(uuid, packet)
    }
    /// That player's title fade-in, stay and fade-out ticks, as `/title <player> times` sends
    /// them (a negative one keeps that timing on the client); false when they aren't on.
    pub(super) fn player_title_times(
        &mut self,
        player: PlayerRef,
        fade_in: i32,
        stay: i32,
        fade_out: i32,
    ) -> bool {
        let Some(uuid) = self.message_player_uuid(player) else {
            return false;
        };
        let packet = C::SetTitlesAnimation(play::TitlesAnimation {
            fade_in,
            stay,
            fade_out,
        });
        self.native_send(uuid, packet)
    }
    /// Clears that player's title and subtitle, as `/title <player> clear` does, and with
    /// `reset` also their timings, as `/title <player> reset`; false when they aren't on.
    pub(super) fn player_clear_title(&mut self, player: PlayerRef, reset: bool) -> bool {
        let Some(uuid) = self.message_player_uuid(player) else {
            return false;
        };
        self.native_send(uuid, C::ClearTitles(play::Bool1 { value: reset }))
    }
    /// Sends `packet` to that player, also when they are the acting player
    /// (their packets then go after the hook); false when they aren't on.
    pub(super) fn native_send(&mut self, uuid: u128, packet: C) -> bool {
        self.native_send_all(uuid, vec![packet])
    }
    pub(super) fn native_send_all(&mut self, uuid: u128, packets: Vec<C>) -> bool {
        if self.lan_acting_uuid == Some(uuid) && !self.lan_acting_fake {
            self.guest_packets.extend(packets);
            return true;
        }
        let Some(host) = &self.lan else {
            return false;
        };
        let Some(g) = host.hub.packet_recipient(uuid) else {
            if self.away_server_players().any(|p| p.uuid == uuid) {
                for packet in packets {
                    self.queue_for_away(uuid, packet, false);
                }
                return true;
            }
            // A player another region holds: their region sends it at its next tick, after its own packets.
            return self.forward_to_far_player(uuid, move |game| {
                game.native_send_all(uuid, packets);
            });
        };
        // One ordered list, not packet by packet: a protected removal in it
        // holds the whole list for the sound batch, so later packets in the
        // list cannot overtake it on the wire.
        host.hub.send_list_to(g.conn, packets);
        true
    }
    /// Where a mod's sidebar goes that was sent as `send`; `shown` is the number of the last one
    /// of its kind on a record. A player who left this game, also in the tick it was sent in, is
    /// followed with the whole sidebar, not its packets: what their client shows is noted on their
    /// record, and a vanilla client told twice of a new objective ends its connection.
    fn sidebar_way(&self, uuid: u128, send: SidebarSend, shown: fn(&Guest) -> u64) -> SidebarWay {
        let held = self
            .lan
            .as_ref()
            .and_then(|host| host.hub.guests.iter().find(|g| g.uuid == uuid));
        let theirs = |conn: u32| send.conn.is_none_or(|c| c == conn);
        match held {
            Some(g) if theirs(g.conn) && shown(g) < send.number => SidebarWay::Here,
            Some(_) => SidebarWay::Stale,
            None => match self.far_player(uuid) {
                Some(far) if theirs(far.conn) => SidebarWay::Follow,
                Some(_) => SidebarWay::Stale,
                None => SidebarWay::Here,
            },
        }
    }

    /// The next number of the server's sidebars, for the connection that player has now.
    pub(super) fn sidebar_send(&self, uuid: u128) -> SidebarSend {
        let conn = self
            .lan
            .as_ref()
            .and_then(|host| host.hub.guests.iter().find(|g| g.uuid == uuid))
            .map(|g| g.conn)
            .or_else(|| self.far_player(uuid).map(|far| far.conn));
        SidebarSend {
            conn,
            number: self.regions.tasks.next_sidebar(),
        }
    }

    /// Shows `sidebar` on that player's screen, in place of the one shown
    /// before, or takes it away (None). Only their client holds it: the
    /// server's scoreboard, its `/scoreboard` and the other players don't
    /// see it, and it is gone when they leave (a mod sends it again when
    /// they come back). It takes the place of the sidebar the client shows:
    /// slot 1 and, when the player is on a coloured team, that team's slot,
    /// which the client prefers over slot 1. Clearing it gives every slot it
    /// may have emptied (slot 1 and all the team colours', whichever team the
    /// player is on now) back to the objectives the world shows there, and
    /// sends nothing when no personal sidebar is on. False when they aren't on.
    pub(super) fn native_sidebar(&mut self, uuid: u128, sidebar: Option<&NativeSidebar>) -> bool {
        let send = self.sidebar_send(uuid);
        self.native_sidebar_as(uuid, sidebar, send)
    }

    /// [`Self::native_sidebar`], sent as `send`. False also when a later one or another connection
    /// has taken its place.
    pub(super) fn native_sidebar_as(
        &mut self,
        uuid: u128,
        sidebar: Option<&NativeSidebar>,
        send: SidebarSend,
    ) -> bool {
        match self.sidebar_way(uuid, send, |g| g.personal_sidebar_number) {
            SidebarWay::Here => {}
            SidebarWay::Stale => return false,
            SidebarWay::Follow => {
                let sidebar = sidebar.cloned();
                return self.forward_to_far_player(uuid, move |game| {
                    game.native_sidebar_as(uuid, sidebar.as_ref(), send);
                });
            }
        }
        self.load_scoreboard();
        // The slot of the player's team colour (DisplaySlot ids: list 0, sidebar 1, below name 2, then
        // the team colours in the order of the chat colours).
        let found = self
            .lan
            .as_ref()
            .and_then(|host| host.hub.guests.iter().find(|g| g.uuid == uuid))
            .map(|g| {
                (
                    g.conn,
                    g.name.clone(),
                    g.personal_sidebar,
                    g.sent_sidebar_claims_slot,
                )
            });
        let board = &self.score.board;
        let team_slot = found
            .as_ref()
            .and_then(|(_, name, ..)| board.players_team(name))
            .and_then(|team| team.color.as_deref())
            .and_then(|color| {
                let index = horizon_client::text::COLORS
                    .iter()
                    .position(|c| c.1 == color)?;
                Some(3 + index as i32)
            });
        // A player whose record isn't here: a vanilla client ignores the removal of what it hasn't.
        let was_set = found.as_ref().is_none_or(|(_, _, set, _)| *set);
        let one_shot_claims_slot = found.as_ref().is_some_and(|(.., claims_slot)| *claims_slot);
        let slots: Vec<i32> = std::iter::once(1).chain(team_slot).collect();
        let mut packets = Self::sidebar_packets(SIDEBAR_OBJECTIVE, sidebar, was_set, &slots);
        if sidebar.is_none() && was_set {
            // Removing the objective empties every slot that showed it, also the slots of a team the
            // player has left since; the world's own objectives come back in all of them.
            let slots = std::iter::once((1, horizon_client::scoreboard::SLOT_SIDEBAR.to_owned()))
                .chain(
                    horizon_client::text::COLORS
                        .iter()
                        .enumerate()
                        .map(|(index, color)| {
                            (3 + index as i32, format!("sidebar.team.{}", color.1))
                        }),
                );
            for (slot, name) in slots {
                if let Some(world) = board.display_objective(&name) {
                    packets.push(C::SetDisplayObjective(play::SetDisplayObjective {
                        slot,
                        objective: world.name.clone(),
                    }));
                }
            }
            if one_shot_claims_slot {
                packets.push(C::SetDisplayObjective(play::SetDisplayObjective {
                    slot: 1,
                    objective: SENT_SIDEBAR_OBJECTIVE.to_owned(),
                }));
            }
        }
        let sent = self.native_send_all(uuid, packets);
        if sent && let Some((conn, ..)) = found {
            let set = sidebar.is_some();
            if let Some(host) = self.lan.as_mut() {
                host.hub.update_guest(conn, |g| {
                    g.personal_sidebar = set;
                    g.personal_sidebar_number = send.number;
                });
            }
        }
        sent
    }
    /// A one-shot sidebar in that player's slot 1, on an objective of its own
    /// (`SENT_SIDEBAR_OBJECTIVE`): the world's scoreboard may take the slot back
    /// later, and a team's sidebar slot still wins on the client. An installed
    /// personal sidebar (`native_sidebar`) defers the one-shot display write
    /// until cleared, even if the world has already taken slot 1. A world
    /// update to slot 1 after the one-shot send cancels the deferred write.
    /// None removes this objective and restores the world's sidebar if the
    /// one-shot sidebar still owns slot 1. False when they aren't on.
    pub(super) fn native_send_sidebar(
        &mut self,
        uuid: u128,
        sidebar: Option<&NativeSidebar>,
    ) -> bool {
        let send = self.sidebar_send(uuid);
        self.native_send_sidebar_as(uuid, sidebar, send)
    }

    /// [`Self::native_send_sidebar`], sent as `send`, as [`Self::native_sidebar_as`] does.
    pub(super) fn native_send_sidebar_as(
        &mut self,
        uuid: u128,
        sidebar: Option<&NativeSidebar>,
        send: SidebarSend,
    ) -> bool {
        match self.sidebar_way(uuid, send, |g| g.sent_sidebar_number) {
            SidebarWay::Here => {}
            SidebarWay::Stale => return false,
            SidebarWay::Follow => {
                let sidebar = sidebar.cloned();
                return self.forward_to_far_player(uuid, move |game| {
                    game.native_send_sidebar_as(uuid, sidebar.as_ref(), send);
                });
            }
        }
        self.load_scoreboard();
        let found = self
            .lan
            .as_ref()
            .and_then(|host| host.hub.guests.iter().find(|g| g.uuid == uuid))
            .map(|g| {
                (
                    g.conn,
                    g.personal_sidebar,
                    g.sent_sidebar_exists,
                    g.sent_sidebar_claims_slot,
                )
            });
        // As above: with no record here, removed first.
        let (_, managed, existed, claims_slot) = found.unwrap_or((0, false, true, false));
        let slots: &[i32] = if managed { &[] } else { &[1] };
        let mut packets = Self::sidebar_packets(SENT_SIDEBAR_OBJECTIVE, sidebar, existed, slots);
        if sidebar.is_none()
            && claims_slot
            && !managed
            && let Some(world) = self
                .score
                .board
                .display_objective(horizon_client::scoreboard::SLOT_SIDEBAR)
        {
            packets.push(C::SetDisplayObjective(play::SetDisplayObjective {
                slot: 1,
                objective: world.name.clone(),
            }));
        }
        let sent = self.native_send_all(uuid, packets);
        if sent && let Some((conn, ..)) = found {
            let set = sidebar.is_some();
            if let Some(host) = self.lan.as_mut() {
                host.hub.update_guest(conn, |g| {
                    g.sent_sidebar_exists = set;
                    g.sent_sidebar_number = send.number;
                    g.sent_sidebar_claims_slot = set;
                });
            }
        }
        sent
    }

    /// The packets that put `sidebar` on `objective` and show it in `slots`, after
    /// removing the objective when `remove_current` (one is on); None only removes.
    fn sidebar_packets(
        objective: &str,
        sidebar: Option<&NativeSidebar>,
        remove_current: bool,
        slots: &[i32],
    ) -> Vec<C> {
        let objective = objective.to_owned();
        let mut packets = Vec::new();
        // Removed first, so the new one's lines replace all the old ones; only when one is on.
        if remove_current {
            packets.push(C::SetObjective(play::SetObjective {
                name: objective.clone(),
                method: 1,
                display: None,
            }));
        }
        if let Some(sidebar) = sidebar {
            let title = component_nbt(&sidebar.title.component());
            packets.push(C::SetObjective(play::SetObjective {
                name: objective.clone(),
                method: 0,
                display: Some((title, 0, Some(play::NumberFormat::Blank))),
            }));
            // DisplaySlot.SIDEBAR, then the team colour's slot when there is one.
            for &slot in slots {
                packets.push(C::SetDisplayObjective(play::SetDisplayObjective {
                    slot,
                    objective: objective.clone(),
                }));
            }
            let lines = &sidebar.lines[..sidebar.lines.len().min(15)];
            for (i, (left, right)) in lines.iter().enumerate() {
                packets.push(C::SetScore(play::SetScore {
                    // Highest first. The display name shows, not the owner;
                    // an owner starting with '#' is hidden from the sidebar
                    // (ScoreHolder's isHidden), and ':' is in no player's name.
                    owner: format!("horizon:line{i:02}"),
                    objective: objective.clone(),
                    score: (lines.len() - i) as i32,
                    display: Some(component_nbt(&left.component())),
                    number_format: Some(match right {
                        Some(t) => play::NumberFormat::Fixed(component_nbt(&t.component())),
                        None => play::NumberFormat::Blank,
                    }),
                }));
            }
        }
        packets
    }

    /// Whether the server's word list (`server.toml` `[chat_filter]`) lets `text` through: true
    /// without one, None inside a player's hook. Only this call asks it: chat is the chat-guard
    /// mod's to filter.
    pub(super) fn native_text_allowed(&self, text: &str) -> Option<bool> {
        let host = self.lan.as_ref()?;
        Some(!host.hub.chat_filter_matches(text))
    }
    /// A system line in every player's chat and the server's log.
    pub(super) fn native_broadcast(&self, mut line: Text) {
        let mut cancel = false;
        self.native_broadcast_message(&mut line, &mut cancel);
        if cancel {
            return;
        }
        let plain = line.plain();
        if self.is_dedicated_server() {
            super::dedicated::log("INFO", &plain);
        } else {
            log::info!("{plain}");
        }
        let Some(host) = &self.lan else {
            return;
        };
        let packet = system_chat(&line);
        host.hub.broadcast_system_all(&packet);
    }
    /// Posts a line to the dedicated server's event stream (`GET /api/v1/events`)
    /// as an `announce` event, which horizon-server's Discord bridge relays when
    /// `[discord] events` lists `announce`: `name` and `uuid` say who it is
    /// about (empty and 0 for no one), `message` is the line (`§` codes colour it).
    /// Only on a dedicated server; false elsewhere and for an empty message.
    #[cfg_attr(not(test), allow(dead_code))]
    pub(super) fn native_server_event(&self, name: &str, uuid: u128, message: &str) -> bool {
        if !self.is_dedicated_server() || message.trim().is_empty() {
            return false;
        }
        super::dedicated::events::record("announce", name, uuid, json!({ "message": message }));
        true
    }
    /// A command's success feedback, routed to its originating source using
    /// vanilla's silence, send-command-feedback and block/cart track-output rules.
    pub(super) fn native_feedback(&mut self, line: Text) {
        self.send_success(line, false);
    }
    /// A command's success feedback, routed to its originating source and broadcast
    /// to other operators and the server log (`CommandSourceStack.sendSuccess(..., true)`).
    pub(super) fn native_feedback_broadcast(&mut self, line: Text) {
        self.send_success(line, true);
    }
    /// A command's failure line (`CommandSourceStack.sendFailure`), routed to its
    /// originating source using vanilla's silence and block/cart track-output rules,
    /// independent of `send_command_feedback`.
    pub(super) fn native_failure(&mut self, line: Text) {
        let source = self.command_source.unwrap_or_else(|| self.player_source());
        if source.silent {
            return;
        }
        self.with_source(
            super::commands::execute::Source {
                dimension: source.origin_dimension,
                ..source
            },
            |game| game.command_failure(line),
        );
    }
}

pub(super) fn system_chat(line: &Text) -> C {
    C::SystemChat(play::SystemChat {
        content: component_nbt(&line.component()),
        overlay: false,
    })
}

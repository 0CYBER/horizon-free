//! Chat from the server: signed and system lines, trust, deletion.

use super::*;

impl Game<'_> {
    /// A line in the connection's chat, with its styles, click and hover
    /// events (ChatComponent.addMessage). The lines the Chat option hides
    /// are dropped there (its `visibleMessageFilter`).
    pub(super) fn add_chat_line_body(
        &mut self,
        content: horizon_client::text::Text,
        source: horizon_client::chat::ChatSource,
    ) -> bool {
        self.signed_chat_line(content, source, None, ChatTrust::Secure)
    }
    /// `chat_line` of a player message, keeping its signature for a
    /// deletion (`GuiMessage.signature`).
    pub(super) fn signed_chat_line_body(
        &mut self,
        content: horizon_client::text::Text,
        source: horizon_client::chat::ChatSource,
        signature: Option<Signature>,
        trust: ChatTrust,
    ) -> bool {
        if !self.ui.chat.shows(source) {
            return false;
        }
        let text = content.plain();
        let focused = self.screen == Screen::Chat;
        if source == horizon_client::chat::ChatSource::Player {
            self.ui.chat.add_signed(
                &self.gui.atlas,
                content,
                signature,
                trust.tag(),
                self.visual_ticks(),
                focused,
            );
        } else {
            // addServerSystemMessage and addClientSystemMessage both carry
            // GuiMessageTag.systemSinglePlayer: the grey bar at the line's left.
            let indicator = Some(horizon_client::chat::SYSTEM_INDICATOR);
            self.ui.chat.add(
                &self.gui.atlas,
                content,
                indicator,
                source,
                self.visual_ticks(),
                focused,
            );
        }
        self.record_received_chat(text);
        true
    }

    pub(in crate::game) fn record_received_chat(&mut self, text: String) {
        if let Some(r) = self.remote.as_mut() {
            r.chat.push((text, Instant::now()));
            r.chat_received += 1;
            if r.chat.len() > 100 {
                r.chat.remove(0);
            }
        }
    }

    /// `ChatListener.handleMessage` for player and disguised chat: held in the
    /// queue while Chat Delay is set, shown at once otherwise. `narration` is
    /// the chat type's narration of it (`decorateNarration`).
    pub(super) fn handle_player_chat_body(&mut self, chat: QueuedChat) {
        if self.chat_delay_ms() > 0 {
            if let Some(r) = self.remote.as_mut() {
                r.chat_queue.push_back(chat);
            }
        } else {
            self.accept_chat(chat);
        }
    }

    /// `ChatListener.handleChatMessageError`: a message that fails validation shows as the red,
    /// italic `chat.validation_error` in its chat type (queued under Chat Delay as any
    /// message). Its signature counts as processed but not shown, for the acknowledgement the
    /// client sends the server. `player_chat_line_body` then skips a blocked
    /// sender and one restricted to friends, as vanilla does here, and
    /// narrates the line.
    pub(super) fn handle_chat_message_error_body(
        &mut self,
        chat_type: &play::ChatTypeBound,
        signature: Option<&Signature>,
        sender: u128,
    ) {
        if let Some(signature) = signature {
            self.mark_message_processed(signature, false);
        }
        let error = serde_json::json!({
            "translate": "chat.validation_error",
            "color": "red",
            "italic": true,
        });
        let line = self.decorate_chat(chat_type, &error, Decoration::Chat);
        // saySystemChatQueued(boundChatType.decorateNarration(CHAT_VALIDATION_ERROR)).
        let narration = self
            .decorate_chat(chat_type, &error, Decoration::Narration)
            .plain();
        self.handle_player_chat(QueuedChat {
            line,
            signature: None,
            trust: ChatTrust::Error,
            narration,
            sender,
            chat_type: chat_type.chat_type.registry_id(),
            player: None,
        });
    }

    /// `ChatTrustLevel.evaluate` of a player message, with
    /// `ChatListener.evaluateTrustLevel`: the player's own message on their
    /// own server is secure. `decorated` is the line shown, `unsigned` the
    /// server's replacement for the signed content.
    pub(super) fn chat_trust_body(
        &self,
        sender: u128,
        signed: bool,
        timestamp: i64,
        content: &str,
        unsigned: Option<&Tag>,
        decorated: &horizon_client::text::Text,
    ) -> ChatTrust {
        use horizon_client::scoreboard::{comp_text, tag_to_json};
        if self.integrated.is_some() && self.remote.as_ref().is_some_and(|r| r.profile == sender) {
            return ChatTrust::Secure;
        }
        // PlayerChatMessage.hasExpiredClient: MESSAGE_EXPIRES_AFTER_CLIENT is
        // the server's five minutes and two more.
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_millis() as i64);
        let expired = now
            > timestamp.saturating_add(
                horizon_protocol::secure_chat::EXPIRES_AFTER_SERVER + 2 * 60 * 1000,
            );
        if !signed || expired {
            return ChatTrust::NotSecure;
        }
        // ChatTrustLevel.isModified: the signed content is not in the line, or
        // the replacement uses a font other than the default.
        let font_changed = unsigned.is_some_and(|tag| {
            comp_text(&tag_to_json(tag)).spans.iter().any(|span| {
                span.style
                    .font
                    .as_deref()
                    .is_some_and(|font| font != "minecraft:default")
            })
        });
        if !decorated.plain().contains(content) || font_changed {
            ChatTrust::Modified(content.to_owned())
        } else {
            ChatTrust::Secure
        }
    }

    /// `ClientPacketListener.handleDeleteChat`: the packed signature names a
    /// message; one still held back by Chat Delay never shows
    /// (`ChatListener.removeFromDelayedMessageQueue`), a shown one is
    /// replaced (`ChatComponent.deleteMessage`). A signature the cache
    /// doesn't hold is an invalid packet.
    pub(super) fn handle_delete_chat_body(
        &mut self,
        packed: &(i32, Option<Vec<u8>>),
    ) -> Result<()> {
        let Some(r) = self.remote.as_mut() else {
            return Ok(());
        };
        let Some(signature) = r.signatures.unpack(packed) else {
            let reason = Text::translate("multiplayer.disconnect.invalid_packet", &[]);
            return self.leave_server(Some(reason));
        };
        r.secure_chat.ignore_pending(&signature);
        let queued = r.chat_queue.len();
        r.chat_queue
            .retain(|chat| chat.signature.as_ref() != Some(&signature));
        if r.chat_queue.len() == queued {
            let ticks = self.visual_ticks();
            self.ui
                .chat
                .delete_message(&self.gui.atlas, &signature, ticks);
        }
        Ok(())
    }

    /// A message's `accept`: shown, it is narrated (`narrateChatMessage`) and
    /// starts the Chat Delay wait again.
    pub(super) fn accept_chat_body(&mut self, chat: QueuedChat) -> bool {
        let signature = chat.signature;
        let shown = self.player_chat_line(chat);
        if let Some(signature) = &signature {
            self.mark_message_processed(signature, shown);
        }
        if shown && let Some(r) = self.remote.as_mut() {
            r.chat_previous = Some(Instant::now());
        }
        shown
    }

    /// `showMessageToPlayer`: the line joins the chat if Only Show Secure
    /// Chat, mods and the Chat option let it through, and the narrator says
    /// it (`sayChatQueued`).
    pub(super) fn player_chat_line_body(&mut self, chat: QueuedChat) -> bool {
        let QueuedChat {
            mut line,
            signature,
            trust,
            narration,
            sender,
            chat_type,
            player,
        } = chat;
        // ChatListener.showMessageToPlayer: Only Show Secure Chat drops what is not secure.
        if matches!(trust, ChatTrust::NotSecure) && self.settings.file.bool("onlyShowSecureChat") {
            return false;
        }
        // handleChatMessageError says its line as system chat, and mods are not told of it.
        let error = matches!(trust, ChatTrust::Error);
        // `showMessageToPlayer` and `handleChatMessageError` drop a blocked
        // sender (`Minecraft.isBlocked`) and one chat is restricted to
        // friends from (`isFriendOnlyRestricted`), evaluated here, when the
        // message shows — never at receipt, so a sender blocked during Chat
        // Delay is dropped and one unblocked during it shows. Disguised
        // chat (`sender` 0, never an error line) has neither check in
        // vanilla; an error line keeps them even for a nil sender.
        if (sender != 0 || error)
            && (self.social_hides(sender) || self.friend_only_restricted(sender))
        {
            return false;
        }
        let (system, kind, player) = (false, Some(chat_type), player.as_ref());
        if !error && !self.chat_received(system, false, sender, kind, player, &mut line) {
            return false;
        }
        let source = horizon_client::chat::ChatSource::Player;
        let shown = self.signed_chat_line(line, source, signature, trust);
        if shown && error {
            self.say_system_chat_queued(&horizon_client::text::Text::untrusted(&narration));
        } else if shown {
            self.say_chat_queued(&narration);
        }
        shown
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::game::native_entity_refs::tests::with_client_game;

    /// `chat_friends_only` is process-global (and a landed account fetch
    /// applies to it in `poll_remote`): tests that set or assert it must not
    /// run concurrently, or one test's restore races another's assertion.
    static CHAT_FRIENDS_ONLY_TEST: std::sync::Mutex<()> = std::sync::Mutex::new(());

    fn queued(sender: u128) -> QueuedChat {
        QueuedChat {
            line: horizon_client::text::Text::literal("hello"),
            signature: None,
            trust: ChatTrust::Secure,
            narration: "hello".to_owned(),
            sender,
            chat_type: 0,
            player: None,
        }
    }

    /// `ChatListener.showMessageToPlayer`'s sender checks at show time: a
    /// hidden (blocked) sender never shows, and with chat limited to
    /// friends a stranger does not either -- but the local player does, and
    /// disguised chat (sender 0), which vanilla never subjects to either
    /// check, still shows.
    #[test]
    #[ignore = "daily"]
    fn blocked_and_friend_restricted_senders_do_not_show() {
        let _friends_only_test = CHAT_FRIENDS_ONLY_TEST
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        with_client_game(|game| {
            // The fixture's own profile is unset; give the local player a
            // known id on the level (no connection, so `social_players`
            // reads it from there).
            game.remote = None;
            game.level.player_uuid = Some([1, 2, 3, 4]);
            let me = [1i32, 2, 3, 4]
                .iter()
                .fold(0u128, |a, &w| (a << 32) | u128::from(w as u32));
            let stranger = 0x57_52_41_4e_47_45_52;
            assert!(
                game.player_chat_line(queued(stranger)),
                "an ordinary sender shows"
            );

            game.social.hidden.insert(stranger);
            assert!(
                !game.player_chat_line(queued(stranger)),
                "a hidden sender is dropped at show time"
            );
            game.social.hidden.remove(&stranger);

            // Blocked when the packet arrives but unblocked before the
            // delayed message shows: vanilla shows it, because the checks
            // run only at show time, never at receipt.
            game.social.hidden.insert(stranger);
            let packet = play::PlayerChat {
                global_index: 0,
                sender: stranger,
                index: 0,
                signature: None,
                content: "hello".into(),
                timestamp: 1_700_000_000_000,
                salt: 0,
                last_seen: Vec::new(),
                unsigned_content: None,
                filter: (0, Vec::new()),
                chat_type: play::ChatTypeBound {
                    chat_type: play::ChatTypeHolder::Registry(0),
                    name: Tag::String("Steve".into()),
                    target: None,
                },
            };
            assert!(
                game.shown_player_chat(
                    &packet,
                    horizon_client::text::Text::literal("hello"),
                    "hello".to_owned(),
                )
                .is_some(),
                "receipt does not drop a blocked sender"
            );
            game.social.hidden.remove(&stranger);
            assert!(
                game.player_chat_line(queued(stranger)),
                "unblocked before it shows, the message shows"
            );

            let was_only = horizon_client::social::chat_friends_only();
            let was_enabled = horizon_client::social::is_friend_list_enabled();
            horizon_client::social::set_friend_list_enabled(false);
            horizon_client::social::set_chat_friends_only(true);
            assert!(
                !game.player_chat_line(queued(stranger)),
                "a friend-restricted sender"
            );
            assert!(
                game.player_chat_line(queued(me)),
                "the local player is exempt"
            );
            assert!(
                game.player_chat_line(queued(0)),
                "disguised chat has no such check"
            );
            let mut nil_error = queued(0);
            nil_error.trust = ChatTrust::Error;
            assert!(
                !game.player_chat_line(nil_error),
                "a nil-sender validation error keeps the friend check"
            );
            horizon_client::social::set_chat_friends_only(was_only);
            horizon_client::social::set_friend_list_enabled(was_enabled);
        });
    }

    /// Regression: `hud_layers_into` returns from the Options screen before
    /// `settle_title_toasts`, so a fetch landing while Options is open must
    /// still restrict a stranger's chat before it shows. `poll_remote`
    /// applies the fetched properties ahead of packet handling, whatever
    /// the active screen.
    #[test]
    #[ignore = "daily"]
    fn account_fetch_landing_while_options_open_restricts_queued_stranger_chat() {
        let _friends_only_test = CHAT_FRIENDS_ONLY_TEST
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        with_client_game(|game| {
            let (client, _server) = horizon_protocol::connection::Pipe::pair();
            game.connect_local(client, "OptionsFetch").unwrap();
            let stranger = 0x57_52_41_4e_47_45_52u128;
            game.handle_packet(C::PlayerInfoUpdate(play::PlayerInfoUpdate {
                actions: 1,
                entries: vec![play::PlayerInfo {
                    uuid: stranger,
                    name: Some("Steve".into()),
                    ..Default::default()
                }],
            }))
            .unwrap();
            game.screen = Screen::Options;
            game.settings.chat_delay = 0.0;
            game.settings.file.set(
                "onlyShowSecureChat",
                horizon_client::options_file::V::Bool(false),
            );
            let was_only = horizon_client::social::chat_friends_only();
            horizon_client::social::set_chat_friends_only(false);
            let now_ms = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_millis() as i64);
            let player_chat = |global_index: i32, content: &str| {
                C::PlayerChat(play::PlayerChat {
                    global_index,
                    sender: stranger,
                    index: global_index,
                    signature: None,
                    content: content.into(),
                    timestamp: now_ms,
                    salt: 0,
                    last_seen: Vec::new(),
                    unsigned_content: None,
                    filter: (0, Vec::new()),
                    chat_type: play::ChatTypeBound {
                        chat_type: play::ChatTypeHolder::Registry(0),
                        name: Tag::String("Steve".into()),
                        target: None,
                    },
                })
            };
            let queue = |game: &mut Game<'_>, packet: C| {
                game.remote.as_mut().unwrap().backlog.push_back((
                    Received::Event(Event::Packet(Box::new(packet)), None),
                    Instant::now(),
                ));
            };
            let lines = |game: &Game<'_>| -> Vec<String> {
                game.remote
                    .as_ref()
                    .unwrap()
                    .chat
                    .iter()
                    .map(|(line, _)| line.clone())
                    .collect()
            };

            // Control: with no landed status the stranger's line shows, even
            // with Options open.
            queue(game, player_chat(0, "first"));
            game.poll_remote().unwrap();
            let shown = lines(game);
            assert!(
                shown.iter().any(|line| line.contains("first")),
                "control line shows: {shown:?}"
            );

            // The fetch lands now: the next poll applies it before the
            // queued packet shows, so this line is friend-restricted away.
            crate::title::set_account_status_for_test(horizon_client::ban_notice::AccountStatus {
                properties: horizon_client::ban_notice::UserProperties {
                    chat_friends_only: true,
                    ..Default::default()
                },
                ..Default::default()
            });
            queue(game, player_chat(1, "second"));
            let polled = game.poll_remote();
            crate::title::clear_account_status_for_test();
            polled.unwrap();
            assert!(
                horizon_client::social::chat_friends_only(),
                "the poll applied the fetched flag"
            );
            let shown = lines(game);
            assert!(
                shown.iter().any(|line| line.contains("first")),
                "control line still there: {shown:?}"
            );
            assert!(
                !shown.iter().any(|line| line.contains("second")),
                "stranger chat fetched-restricted while Options open: {shown:?}"
            );
            horizon_client::social::set_chat_friends_only(was_only);
        });
    }

    /// A proxy holds the client through its server's restart with
    /// StartConfiguration; the restarted server counts its chat packets from
    /// global index 0 again. Vanilla's next ClientPacketListener starts its
    /// nextChatIndex at 0, so that chat shows instead of "Detected a missed or
    /// reordered chat message from the server".
    #[test]
    #[ignore = "daily"]
    fn chat_after_a_reconfiguration_counts_from_zero_again() {
        let _friends_only_test = CHAT_FRIENDS_ONLY_TEST
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        with_client_game(|game| {
            let (client, _server) = horizon_protocol::connection::Pipe::pair();
            game.connect_local(client, "ReconfigChat").unwrap();
            game.settings.chat_delay = 0.0;
            game.settings.file.set(
                "onlyShowSecureChat",
                horizon_client::options_file::V::Bool(false),
            );
            let sender = 0x52_45_43_4f_4e_46u128;
            // A server lists the player before its chat; the next server lists it again.
            let list = |game: &mut Game<'_>| {
                game.handle_packet(C::PlayerInfoUpdate(play::PlayerInfoUpdate {
                    actions: 1,
                    entries: vec![play::PlayerInfo {
                        uuid: sender,
                        name: Some("Alex".into()),
                        ..Default::default()
                    }],
                }))
                .unwrap();
            };
            list(game);
            let was_only = horizon_client::social::chat_friends_only();
            horizon_client::social::set_chat_friends_only(false);
            let now_ms = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_millis() as i64);
            let player_chat = |global_index: i32, content: &str| {
                C::PlayerChat(play::PlayerChat {
                    global_index,
                    sender,
                    index: global_index,
                    signature: None,
                    content: content.into(),
                    timestamp: now_ms,
                    salt: 0,
                    last_seen: Vec::new(),
                    unsigned_content: None,
                    filter: (0, Vec::new()),
                    chat_type: play::ChatTypeBound {
                        chat_type: play::ChatTypeHolder::Registry(0),
                        name: Tag::String("Alex".into()),
                        target: None,
                    },
                })
            };
            let queue = |game: &mut Game<'_>, event: Event| {
                game.remote
                    .as_mut()
                    .unwrap()
                    .backlog
                    .push_back((Received::Event(event, None), Instant::now()));
            };
            let shows = |game: &Game<'_>, words: &str| {
                game.remote
                    .as_ref()
                    .is_some_and(|r| r.chat.iter().any(|(line, _)| line.contains(words)))
            };

            queue(game, Event::Packet(Box::new(player_chat(0, "before one"))));
            queue(game, Event::Packet(Box::new(player_chat(1, "before two"))));
            game.poll_remote().unwrap();
            assert!(shows(game, "before two"), "the first server's chat shows");

            // The restarted server's configuration, then its first chat.
            let registries = game.remote.as_ref().unwrap().registries.clone();
            queue(game, Event::Reconfigured(1, registries));
            game.poll_remote().unwrap();
            list(game);
            queue(game, Event::Packet(Box::new(player_chat(0, "after restart"))));
            game.poll_remote().unwrap();
            horizon_client::social::set_chat_friends_only(was_only);
            assert!(game.remote.is_some(), "still connected");
            assert!(
                shows(game, "after restart"),
                "the restarted server's chat from index 0 shows"
            );
        });
    }

    /// A Bungee-style backend switch logs in again in the play phase, with
    /// no reconfiguration: vanilla's new ClientPacketListener still starts
    /// its nextChatIndex at 0, so the new backend's first chat (index 0)
    /// shows instead of disconnecting as missed or out of order (#23626).
    #[test]
    #[ignore = "daily"]
    fn chat_after_a_bare_login_counts_from_zero_again() {
        let _friends_only_test = CHAT_FRIENDS_ONLY_TEST
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        with_client_game(|game| {
            let (client, _server) = horizon_protocol::connection::Pipe::pair();
            game.connect_local(client, "LoginChat").unwrap();
            game.settings.chat_delay = 0.0;
            game.settings.file.set(
                "onlyShowSecureChat",
                horizon_client::options_file::V::Bool(false),
            );
            let sender = 0x52_45_43_4f_4e_46u128;
            let list = |game: &mut Game<'_>| {
                game.handle_packet(C::PlayerInfoUpdate(play::PlayerInfoUpdate {
                    actions: 1,
                    entries: vec![play::PlayerInfo {
                        uuid: sender,
                        name: Some("Alex".into()),
                        ..Default::default()
                    }],
                }))
                .unwrap();
            };
            list(game);
            let was_only = horizon_client::social::chat_friends_only();
            horizon_client::social::set_chat_friends_only(false);
            let now_ms = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_millis() as i64);
            let player_chat = |global_index: i32, content: &str| {
                C::PlayerChat(play::PlayerChat {
                    global_index,
                    sender,
                    index: global_index,
                    signature: None,
                    content: content.into(),
                    timestamp: now_ms,
                    salt: 0,
                    last_seen: Vec::new(),
                    unsigned_content: None,
                    filter: (0, Vec::new()),
                    chat_type: play::ChatTypeBound {
                        chat_type: play::ChatTypeHolder::Registry(0),
                        name: Tag::String("Alex".into()),
                        target: None,
                    },
                })
            };
            let queue = |game: &mut Game<'_>, event: Event| {
                game.remote
                    .as_mut()
                    .unwrap()
                    .backlog
                    .push_back((Received::Event(event, None), Instant::now()));
            };
            let shows = |game: &Game<'_>, words: &str| {
                game.remote
                    .as_ref()
                    .is_some_and(|r| r.chat.iter().any(|(line, _)| line.contains(words)))
            };

            queue(game, Event::Packet(Box::new(player_chat(0, "before one"))));
            queue(game, Event::Packet(Box::new(player_chat(1, "before two"))));
            game.poll_remote().unwrap();
            assert!(shows(game, "before two"), "the first server's chat shows");

            // The next backend logs in again in the play phase, no
            // reconfiguration, and counts its chat from 0.
            game.handle_packet(C::Login(play::Login {
                player_id: 7,
                hardcore: false,
                levels: vec!["minecraft:overworld".into()],
                max_players: 20,
                chunk_radius: 8,
                simulation_distance: 8,
                reduced_debug_info: false,
                show_death_screen: true,
                limited_crafting: false,
                spawn: play::SpawnInfo {
                    dimension_type: 0,
                    dimension: "minecraft:overworld".into(),
                    seed: 1,
                    game_type: 0,
                    previous_game_type: None,
                    debug: false,
                    flat: false,
                    last_death: None,
                    portal_cooldown: 0,
                    sea_level: 63,
                },
                online_mode: false,
                enforces_secure_chat: false,
            }))
            .unwrap();
            list(game);
            queue(game, Event::Packet(Box::new(player_chat(0, "after login"))));
            game.poll_remote().unwrap();
            horizon_client::social::set_chat_friends_only(was_only);
            assert!(game.remote.is_some(), "still connected");
            assert!(
                shows(game, "after login"),
                "the next backend's chat from index 0 shows"
            );
        });
    }
}

use super::*;

impl Game<'_> {
    pub(super) fn apply_system_chat_packet(&mut self, p: play::SystemChat) {
        // The component as sent, translated in the client's own
        // language; mods may change or cancel it. ChatListener.handleOverlay
        // for the action bar.
        let mut text = remote_text(&p.content);
        // ChatListener.handleSystemMessage drops a `<Name> …` line from a
        // player the Social Interactions screen hides before any hook sees it.
        if !p.overlay && self.hides_matched_name(&text) {
            return;
        }
        // As for a player's message, the narrator says the line the server sent, whatever
        // a mod shows instead.
        let narration = text.clone();
        if !self.chat_received(true, p.overlay, 0, None, None, &mut text) {
            return;
        }
        if p.overlay {
            self.say_system_queued(&narration);
            self.titles.set_overlay(text, false);
        } else if self.add_chat_line(text, horizon_client::chat::ChatSource::Server) {
            // handleSystemMessage: said once the chat takes it.
            self.say_system_chat_queued(&narration);
        }
    }

    pub(super) fn apply_player_chat_packet(&mut self, p: play::PlayerChat) -> Result<()> {
        use horizon_client::scoreboard::tag_to_json;
        // SignedMessageBody.Packed.unpack: the last seen it names must
        // be in the cache; then the message joins it
        // (MessageSignatureCache.push).
        let Some(r) = self.remote.as_mut() else {
            return Ok(());
        };
        // handlePlayerChat: the global index counts every chat packet; one out of
        // order disconnects.
        let expected = r.next_chat_index;
        r.next_chat_index = r.next_chat_index.wrapping_add(1);
        if p.global_index != expected {
            log::error!(
                "Missing or out-of-order chat message from server, expected index {expected} but got {}",
                p.global_index
            );
            let reason = Text::translate("multiplayer.disconnect.bad_chat_index", &[]);
            return self.leave_server(Some(reason));
        }
        let last_seen: Option<Vec<Signature>> =
            p.last_seen.iter().map(|s| r.signatures.unpack(s)).collect();
        let Some(last_seen) = last_seen else {
            log::error!(
                "Message from player with ID {:032x} referenced unrecognized signature id",
                p.sender
            );
            let reason = Text::translate("multiplayer.disconnect.invalid_packet", &[]);
            return self.leave_server(Some(reason));
        };
        let signature = p
            .signature
            .as_deref()
            .and_then(horizon_protocol::secure_chat::signature);
        r.signatures.push(&last_seen, signature.as_ref());
        // The sender's PlayerInfo: none is an error line; else their
        // `SignedMessageValidator` decides (`updateAndValidate`), and a message it
        // takes without a signature of its own shows as unsigned.
        if !r.tab_players.contains_key(&p.sender) {
            log::error!(
                "Received player chat packet for unknown player with ID: {:032x}",
                p.sender
            );
            self.handle_chat_message_error(&p.chat_type, signature.as_ref(), p.sender);
            return Ok(());
        }
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_millis() as i64);
        let incoming = secure_chat::Incoming {
            sender: p.sender,
            index: p.index,
            signature: signature.as_ref(),
            body: secure_chat::Body {
                content: &p.content,
                timestamp: p.timestamp,
                salt: p.salt,
                last_seen: &last_seen,
            },
            unsigned_content: p.unsigned_content.as_ref(),
            filter: &p.filter,
        };
        let Some(validated) = r.validate_chat(&incoming, now) else {
            self.handle_chat_message_error(&p.chat_type, signature.as_ref(), p.sender);
            return Ok(());
        };
        let signature = signature.filter(|_| validated == secure_chat::Validated::Signed);
        // ChatListener.handlePlayerChatMessage: Only Show Secure Chat
        // shows the signed content, never the server's replacement.
        // The narrator says the message's own decorated content
        // (`narrateChatMessage(boundChatType, message.decoratedContent())`).
        let decorated = p
            .unsigned_content
            .as_ref()
            .map_or_else(|| serde_json::Value::from(p.content.as_str()), tag_to_json);
        let content = if self.settings.file.bool("onlyShowSecureChat") {
            serde_json::Value::from(p.content.as_str())
        } else {
            decorated.clone()
        };
        let narration = self
            .decorate_chat(&p.chat_type, &decorated, Decoration::Narration)
            .plain();
        let line = self.decorate_chat(&p.chat_type, &content, Decoration::Chat);
        let trust = self.chat_trust(
            p.sender,
            signature.is_some(),
            p.timestamp,
            &p.content,
            p.unsigned_content.as_ref(),
            &line,
        );
        // A fully filtered message counts as processed, not shown.
        // (Blocked and friend-restricted senders are dropped when
        // the message shows, in `player_chat_line_body`.)
        let Some((line, narration)) = self.shown_player_chat(&p, line, narration) else {
            if let Some(signature) = &signature {
                self.mark_message_processed(signature, false);
            }
            return Ok(());
        };
        let listened = mod_api::__private::listened(mod_api::HookId::ClientChatReceived);
        let player = listened.then(|| chat_received::player_chat_info(&p, signature.is_some()));
        self.handle_player_chat(QueuedChat {
            line,
            signature,
            trust,
            narration,
            sender: p.sender,
            chat_type: p.chat_type.chat_type.registry_id(),
            player,
        });
        Ok(())
    }

    pub(super) fn apply_disguised_chat_packet(&mut self, p: play::DisguisedChat) {
        let content = horizon_client::scoreboard::tag_to_json(&p.message);
        let narration = self
            .decorate_chat(&p.chat_type, &content, Decoration::Narration)
            .plain();
        let line = self.decorate_chat(&p.chat_type, &content, Decoration::Chat);
        self.handle_player_chat(QueuedChat {
            line,
            signature: None,
            trust: ChatTrust::System,
            narration,
            sender: 0,
            chat_type: p.chat_type.chat_type.registry_id(),
            player: None,
        });
    }

    pub(super) fn apply_player_info_update_packet(&mut self, mut p: play::PlayerInfoUpdate) {
        drop_long_properties(&mut p.entries);
        let mut added_players = Vec::new();
        if let Some(r) = self.remote.as_mut() {
            // handlePlayerInfoUpdate: new entries first, then every
            // action on every known entry.
            // INITIALIZE_CHAT: the session (or none) each entry carries; the
            // player's validator is made again when their chat is next read.
            if p.actions & 2 != 0 {
                for e in &p.entries {
                    // Its own limit: sessions must not take the player list's room.
                    if r.chat_sessions.len() >= MOST_PLAYERS
                        && !r.chat_sessions.contains_key(&e.uuid)
                    {
                        continue;
                    }
                    r.chat_sessions.insert(e.uuid, e.chat_session.clone());
                    r.chat_validators.remove(&e.uuid);
                }
            }
            if p.actions & 1 != 0 {
                for e in &p.entries {
                    if let Some(name) = &e.name {
                        if !r.tab_players.contains_key(&e.uuid) {
                            if r.tab_players.len() >= MOST_PLAYERS {
                                continue;
                            }
                            added_players.push((e.uuid, name.clone()));
                        }
                        r.tab_players.entry(e.uuid).or_insert_with(|| {
                            horizon_client::tab_list::TabPlayer::new(e.uuid, name.clone())
                        });
                        if let Some(t) = e.properties.iter().find(|p| p.name == "textures") {
                            // The raw property travels with the
                            // unpacked textures: `signed` is settled
                            // against the services' profile-property
                            // keys (`Remote::settle_skin_signatures`),
                            // never from the signature's presence.
                            use horizon_client::skins::{self, Signature};
                            let textures =
                                skins::unpack(&t.value, Signature::Unsigned, skins::texture_uris());
                            r.skin_textures
                                .entry(e.uuid)
                                .or_insert(super::super::StoredTextures {
                                    textures,
                                    property: Some((t.value.clone(), t.signature.clone())),
                                    verified: false,
                                });
                        }
                    }
                }
            }
        }
        // `PlayerSocialManager.addPlayer` for each new player-list entry.
        for (id, name) in added_players {
            self.social_add_player(id, &name);
        }
        for e in p.entries {
            if mod_api::__private::listened(mod_api::HookId::ClientPlayerChangeGameType)
                && self.player.is_some()
                && let Some(mode) = e.game_mode
                && let Some(r) = self.remote.as_ref()
                && r.profile == e.uuid
                && let Some(info) = r.tab_players.get(&e.uuid)
                && info.game_mode != mode
            {
                let current = info.game_mode;
                self.native_client_player_change_game_type(
                    self.own_entity_id(),
                    e.uuid,
                    current,
                    mode,
                );
            }
            if let Some(r) = self.remote.as_mut() {
                if let Some(t) = r.tab_players.get_mut(&e.uuid) {
                    if let Some(mode) = e.game_mode {
                        t.game_mode = mode;
                    }
                    if let Some(latency) = e.latency {
                        t.latency = latency;
                    }
                    if let Some(name) = &e.display_name {
                        t.display_name = name
                            .as_ref()
                            .map(horizon_client::scoreboard::tag_to_json)
                            .map(Arc::new);
                    }
                    if let Some(order) = e.list_order {
                        t.list_order = order;
                    }
                    if let Some(hat) = e.show_hat {
                        t.show_hat = hat;
                    }
                    match e.listed {
                        Some(true) => {
                            r.listed.insert(e.uuid);
                        }
                        Some(false) => {
                            r.listed.remove(&e.uuid);
                        }
                        None => {}
                    }
                }
                if let Some(name) = e.name
                    && r.tab_players.contains_key(&e.uuid)
                {
                    r.players.insert(e.uuid, name);
                }
            }
        }
    }

    pub(super) fn apply_player_info_remove_packet(&mut self, p: play::PlayerInfoRemove) {
        if let Some(r) = self.remote.as_mut() {
            for u in p.uuids {
                // The seen player's `PlayerInfo` keeps the skin it had.
                if let Some(seen) = r.seen_players.get_mut(&u)
                    && let Some(skin) = r.skins.get(&u)
                {
                    seen.skin = skin.clone();
                }
                r.players.remove(&u);
                r.tab_players.remove(&u);
                r.chat_sessions.remove(&u);
                r.chat_validators.remove(&u);
                r.skin_textures.remove(&u);
                r.listed.remove(&u);
                r.attachments.remove(&Holder::Player(u));
            }
        }
    }
}

//! Chat on the server side, as ServerGamePacketListenerImpl and PlayerList
//! handle it: chat sessions validated against the services' keys, signed
//! messages checked link by link, the acknowledged window, and messages
//! relayed with each connection's numbering and signature cache.
use super::{HostEvent, Hub, string};
use crate::lan::{NetEvent, guest::InboxItem};
use crate::net::ingress::ReceiveLease;
use crate::text::Text;
use horizon_core::nbt::{JavaString, Tag};
use horizon_protocol::{
    packets::play::{self, Clientbound as C, Serverbound as S},
    secure_chat::{self, Body, Chain, ChatSession, DecodeError, ProfileKey, Signature, Unpacked},
    text::{literal, translatable},
};
/// A message command's chat (`SayCommand`, `EmoteCommands`, `MsgCommand`),
/// waiting for the hub to be back in the game's `self.lan`: its selectors
/// resolve as the sender, who reaches every player only then
/// (`MessageArgument.resolveComponent`).
#[derive(Clone)]
pub struct PendingChat {
    /// `say_command` or `emote_command`; None for a whisper.
    pub chat_type: Option<&'static str>,
    pub text: String,
    /// A whisper's targets, as the guests' indices in join order.
    pub targets: Vec<usize>,
    /// A whisper's targets that another hub holds (a region).
    pub remote: Vec<super::super::RosterEntry>,
    pub message: Option<ChatMessage>,
}

/// A chat line a region's players said, for the players in other regions and on the server's thread: what
/// `send_chat` needs, kept to be sent later ([`Hub::deliver_chat`]).
#[derive(Clone, Debug)]
pub struct RegionChat {
    pub message: ChatMessage,
    pub bound: play::ChatTypeBound,
    /// The receivers a mod kept it from (`chat_recipient`), wherever they are.
    pub hidden: Vec<u128>,
}

/// A message command's text as a chat component: the resolved parts
/// (`MessageArgument.resolveComponent`), or the plain literal when the
/// message had no selector to resolve.
fn shown(text: &Text, parts: bool) -> Tag {
    if parts {
        crate::lan::data::component_nbt(&text.component())
    } else {
        literal(&text.plain())
    }
}

/// Now, in epoch milliseconds (Instant.now()).
pub fn now_millis() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64)
}

/// StringUtil.isAllowedChatCharacter.
fn allowed(c: char) -> bool {
    c != '\u{a7}' && c >= ' ' && c != '\u{7f}'
}

/// A translatable message in red.
fn red(key: &str) -> Tag {
    let mut t = translatable(key, &[]);
    if let Tag::Compound(map) = &mut t {
        map.insert(
            JavaString::from("color"),
            Tag::String(JavaString::from("red")),
        );
    }
    t
}

/// PlayerChatMessage as the server relays it.
#[derive(Clone, Debug, PartialEq)]
pub struct ChatMessage {
    pub sender: u128,
    /// The link's index in the sender's chain (0 when unsigned).
    pub index: i32,
    pub signature: Option<Signature>,
    pub content: String,
    /// Epoch milliseconds.
    pub timestamp: i64,
    pub salt: i64,
    pub last_seen: Vec<Signature>,
    /// What clients show instead of the signed text (withUnsignedContent).
    pub unsigned_content: Option<Tag>,
}

impl ChatMessage {
    /// The message a chain let through: a signed one keeps its body;
    /// PlayerChatMessage.unsigned takes the time now, no salt, nothing seen.
    pub fn new(sender: u128, unpacked: Unpacked, body: &Body, now: i64) -> Self {
        let (index, signature, timestamp, salt, last_seen) = match unpacked {
            Unpacked::Unsigned => (0, None, now, 0, Vec::new()),
            Unpacked::Signed { index, signature } => (
                index,
                Some(signature),
                body.timestamp,
                body.salt,
                body.last_seen.to_vec(),
            ),
        };
        Self {
            sender,
            index,
            signature,
            content: body.content.to_owned(),
            timestamp,
            salt,
            last_seen,
            unsigned_content: None,
        }
    }
    /// withUnsignedContent: what a mod's `native_chat_decorate` made of the
    /// message is what clients show, as unsigned content beside the signed
    /// body, which stays as the sender signed it (its content, signature,
    /// time, salt and last seen), so the signature still verifies. None
    /// leaves the message shown as signed.
    pub fn decorate(&mut self, decorated: Option<Text>) {
        self.unsigned_content =
            decorated.map(|line| crate::lan::data::component_nbt(&line.component()));
    }
    /// hasExpiredServer.
    pub fn expired(&self, now: i64) -> bool {
        now > self.timestamp + secure_chat::EXPIRES_AFTER_SERVER
    }
    /// PlayerList.verifyChatTrusted: signed and not expired.
    pub fn trusted(&self, now: i64) -> bool {
        self.signature.is_some() && !self.expired(now)
    }
}

impl Hub {
    /// A guest's message command is waiting for the hub to be back in the
    /// game's `self.lan` (`PendingChat`).
    pub fn has_pending_chats(&self) -> bool {
        self.guests.iter().any(|g| g.chat.is_some())
    }

    /// MinecraftServer.enforceSecureProfile.
    pub fn enforces_secure_chat(&self) -> bool {
        self.lan.shared.config.enforces_secure_chat()
    }

    /// Component.getString in the server's language, for the log.
    pub(crate) fn english(&self, tag: &Tag) -> String {
        match &self.lan.shared.config.log {
            Some(log) => horizon_protocol::text::plain(tag, &log.lang),
            None => horizon_protocol::text::plain(tag, &Default::default()),
        }
    }

    /// tryHandleChat: an illegal character disconnects; with chat hidden a
    /// message (not a command) is refused. Whether to go on.
    pub fn try_handle_chat(&mut self, i: usize, message: &str, command: bool) -> bool {
        let conn = self.guests[i].conn;
        if !message.chars().all(allowed) {
            self.kick(
                conn,
                translatable("multiplayer.disconnect.illegal_characters", &[]),
            );
            return false;
        }
        // ChatVisiblity.HIDDEN.
        if !command && self.guests[i].info.chat_visibility == 2 {
            self.guests[i].send(&C::SystemChat(play::SystemChat {
                content: red("chat.disabled.options"),
                overlay: false,
            }));
            return false;
        }
        true
    }

    /// unpackAndApplyLastSeen: the acknowledged messages, or a disconnect.
    pub fn apply_last_seen(
        &mut self,
        i: usize,
        update: &play::LastSeenUpdate,
        events: &mut Vec<HostEvent>,
    ) -> Option<Vec<Signature>> {
        let result = self.guests.update(i, |g| {
            g.last_seen
                .apply_update(update.offset, update.acknowledged, update.checksum)
        });
        match result {
            Ok(seen) => Some(seen),
            // Vanilla logs the ValidationException's stack trace after the line.
            Err(_) => {
                let g = &self.guests[i];
                events.push(HostEvent::Error(format!(
                    "Failed to validate message acknowledgements from {}",
                    g.name
                )));
                let conn = g.conn;
                self.kick(
                    conn,
                    translatable("multiplayer.disconnect.chat_validation_failed", &[]),
                );
                None
            }
        }
    }

    /// handleChatAck.
    pub(super) fn chat_ack(&mut self, i: usize, offset: i32, events: &mut Vec<HostEvent>) {
        if self
            .guests
            .update(i, |g| g.last_seen.apply_offset(offset))
            .is_err()
        {
            let g = &self.guests[i];
            events.push(HostEvent::Error(format!(
                "Failed to validate message acknowledgement offset from {}",
                g.name
            )));
            let conn = g.conn;
            self.kick(
                conn,
                translatable("multiplayer.disconnect.chat_validation_failed", &[]),
            );
        }
    }

    /// handleMessageDecodeFailure: logged, and the reason in red for the player.
    pub fn decode_failure(&mut self, i: usize, e: DecodeError, events: &mut Vec<HostEvent>) {
        let reason = red(e.key());
        events.push(HostEvent::Warn(format!(
            "Failed to update secure chat state for {}: '{}'",
            self.guests[i].name,
            self.english(&reason)
        )));
        self.guests[i].send(&C::SystemChat(play::SystemChat {
            content: reason,
            overlay: false,
        }));
    }

    /// `ServerGamePacketListenerImpl.handleChat`: the acknowledgements, then the message through the
    /// sender's chain, then to everyone.
    pub(super) fn handle_chat(&mut self, i: usize, c: play::Chat, events: &mut Vec<HostEvent>) {
        let Some(last_seen) = self.apply_last_seen(i, &c.last_seen, events) else {
            return;
        };
        if !self.try_handle_chat(i, &c.message, false) {
            return;
        }
        let (enforce, now) = (self.enforces_secure_chat(), now_millis());
        let body = Body {
            content: &c.message,
            timestamp: c.timestamp,
            salt: c.salt,
            last_seen: &last_seen,
        };
        let signature = c.signature.as_deref().and_then(secure_chat::signature);
        let (uuid, name, unpacked) = self.guests.update(i, |g| {
            let uuid = g.uuid;
            (
                uuid,
                g.name.clone(),
                g.chain
                    .unpack(uuid, signature.as_ref(), &body, enforce, now),
            )
        });
        let message = match unpacked {
            Ok(unpacked) => ChatMessage::new(uuid, unpacked, &body, now),
            Err(e) => return self.decode_failure(i, e, events),
        };
        if message.signature.is_some() && message.expired(now) {
            events.push(HostEvent::Warn(format!(
                "Received expired chat: '{}'. Is the client/server system time unsynchronized?",
                message.content
            )));
        }
        let bound = play::ChatTypeBound {
            chat_type: play::ChatTypeHolder::Registry(self.chat_type),
            name: self.player_display_name(uuid, &name),
            target: None,
        };
        // The `ServerChatEvent` counterpart runs here:
        // the game tells the mods, then broadcasts what they left.
        if crate::native_client_hooks::has_mods() {
            events.push(HostEvent::ChatSubmitted {
                message: Box::new(message),
                bound: Box::new(bound),
                name,
            });
            return;
        }
        let line = self
            .sync
            .pack_chat(&bound, || message.content.as_str().into())
            .map_or_else(
                || format!("<{name}> {}", message.content),
                |line| line.plain(),
            );
        // No mods here (`has_mods` above), so no `chat_recipient` listener hides anyone.
        self.broadcast_chat(&message, &bound, line, &[], events);
        events.push(HostEvent::PlayerChat {
            sender: uuid,
            text: message.content,
        });
    }

    /// Announces a new chat session to everyone. Vanilla runs this on the same
    /// `chatMessageChain` as chat, so a message that came first is relayed
    /// first. A message the game still has to hand to the mods
    /// (`HostEvent::ChatSubmitted`) is relayed when the game reaches it, so
    /// the announcement then waits behind it: clients would check that
    /// message against the new session and mark the sender's chain broken.
    pub(super) fn announce_chat_session(
        &mut self,
        update: play::PlayerInfoUpdate,
        events: &mut Vec<HostEvent>,
    ) {
        if events
            .iter()
            .any(|e| matches!(e, HostEvent::ChatSubmitted { .. }))
        {
            events.push(HostEvent::ChatSessionStarted(Box::new(update)));
        } else {
            // The list of every hub: the players of other regions read the key too.
            self.broadcast_tab(&C::PlayerInfoUpdate(update));
        }
    }

    /// Whether the services' keys are still being fetched.
    fn chat_keys_pending(&self) -> bool {
        let secure = self.lan.shared.config.secure_chat.as_deref();
        secure.is_some_and(|secure| !secure.ready())
    }

    /// Keeps back a chat session that nothing can check yet, so that the server ticks on while the
    /// services answer, and what is handled on the player's `chatMessageChain` after it. The same
    /// goes for what follows a signed command: the game takes its arguments through the chain once
    /// it runs `events`, so later chat waits for the next tick. An unsigned command takes no part in
    /// the chain, but waits behind them for its turn. The packet is returned when it need not wait.
    /// Its credit waits with it.
    pub(super) fn hold_chat(
        &mut self,
        i: usize,
        packet: S,
        credit: Option<ReceiveLease<NetEvent>>,
        events: &[HostEvent],
    ) -> Option<(S, Option<ReceiveLease<NetEvent>>)> {
        let guest = &self.guests[i];
        let command_ahead = || {
            events.iter().any(|event| {
                matches!(event, HostEvent::Packet(conn, packet)
                    if *conn == guest.conn && matches!(**packet, S::ChatCommandSigned(_)))
            })
        };
        let waits = match &packet {
            S::ChatSessionUpdate(_) => {
                !guest.chat_waits.is_empty() || self.chat_keys_pending() || command_ahead()
            }
            S::Chat(_) | S::ChatAck(_) => !guest.chat_waits.is_empty() || command_ahead(),
            S::ChatCommand(_) | S::ChatCommandSigned(_) => !guest.chat_waits.is_empty(),
            _ => false,
        };
        if !waits {
            return Some((packet, credit));
        }
        self.guests.update(i, |g| {
            g.chat_waits.push_back(InboxItem::Kept(packet, credit));
        });
        None
    }

    /// Puts what [`Self::hold_chat`] kept back ahead of the player's other packets, at the start
    /// of their turn, once the keys are here (or the services could not be reached).
    pub(super) fn release_chat(&mut self, i: usize) {
        if self.guests[i].chat_waits.is_empty() || self.chat_keys_pending() {
            return;
        }
        self.guests.update(i, |g| {
            let mut inbox = std::mem::take(&mut g.chat_waits);
            inbox.append(&mut g.inbox);
            g.inbox = inbox;
        });
    }

    /// handleChatSessionUpdate: a new profile key, validated against the
    /// services' keys, starts a new chain and is announced to everyone.
    pub(super) fn chat_session_update(
        &mut self,
        i: usize,
        p: play::ChatSessionUpdate,
        events: &mut Vec<HostEvent>,
    ) {
        let key = ProfileKey {
            expires_at: p.expires_at,
            key: p.key,
            signature: p.key_signature,
        };
        let g = &self.guests[i];
        let (conn, uuid) = (g.conn, g.uuid);
        let old = g.chain.session().map(|s| s.profile_key.expires_at);
        if g.chain.session().is_some_and(|s| s.profile_key == key) {
            return;
        }
        if old.is_some_and(|old| key.expires_at < old) {
            self.kick(
                conn,
                translatable("multiplayer.disconnect.expired_public_key", &[]),
            );
            return;
        }
        let secure = self.lan.shared.config.secure_chat.clone();
        let keys = secure.as_deref().map_or(&[][..], |s| s.keys());
        if keys.is_empty() {
            events.push(HostEvent::Warn(format!(
                "Ignoring chat session from {} due to missing Services public key",
                g.name
            )));
            return;
        }
        match ChatSession::validate(p.session, key, keys, uuid) {
            Ok(session) => {
                let data = session.data();
                self.guests.update(i, |g| g.chain = Chain::keyed(session));
                self.publish_guest(&self.guests[i]);
                // resetPlayerChatState: INITIALIZE_CHAT to every player.
                self.announce_chat_session(
                    play::PlayerInfoUpdate {
                        actions: 2,
                        entries: vec![play::PlayerInfo {
                            uuid,
                            chat_session: Some(data),
                            ..Default::default()
                        }],
                    },
                    events,
                );
            }
            Err(reason) => {
                events.push(HostEvent::Error(
                    "Failed to validate profile key".to_owned(),
                ));
                self.kick(conn, translatable(reason, &[]));
            }
        }
    }

    /// PlayerList.broadcastChatMessage: logged (`[Not Secure]` unless signed
    /// and fresh), then sent to every player but the ones in `hidden` (the
    /// receivers a mod kept it from, `chat_recipient`).
    pub fn broadcast_chat(
        &mut self,
        message: &ChatMessage,
        bound: &play::ChatTypeBound,
        line: String,
        hidden: &[u128],
        events: &mut Vec<HostEvent>,
    ) {
        let secure = message.trusted(now_millis());
        events.push(HostEvent::Chat { line, secure });
        for k in 0..self.guests.len() {
            if self.guests[k].placed
                && self.guests[k].participates_online()
                && !hidden.contains(&self.guests[k].uuid)
            {
                self.send_chat(k, message, bound);
            }
        }
        // With players away in resident regions (or as a region's hub) the line has players elsewhere to reach,
        // whichever way it was said: plain chat, after the mods, or a `/say` or `/me`.
        if self.region_shell || !self.away.is_empty() || self.has_roster_others() {
            self.region_chat_out.push(RegionChat {
                message: message.clone(),
                bound: bound.clone(),
                hidden: hidden.to_vec(),
            });
        }
    }

    /// A line said elsewhere (in another region, or on the server's thread) to the players of this hub.
    pub fn deliver_chat(&mut self, line: &RegionChat) {
        for k in 0..self.guests.len() {
            if self.guests[k].placed
                && self.guests[k].participates_online()
                && !line.hidden.contains(&self.guests[k].uuid)
            {
                self.send_chat(k, &line.message, &line.bound);
            }
        }
    }

    /// ServerPlayer.sendChatMessage (players who show chat) and
    /// sendPlayerChatMessage: numbered for the connection, the last seen
    /// packed against its cache; a signed message joins the cache and the
    /// messages the player must acknowledge.
    pub fn send_chat(&mut self, k: usize, message: &ChatMessage, bound: &play::ChatTypeBound) {
        let overflow = self.guests.update(k, |g| {
            if !g.participates_online() || g.info.chat_visibility != 0 {
                return false;
            }
            let last_seen = message
                .last_seen
                .iter()
                .map(|s| g.signatures.pack(s))
                .collect();
            g.send(&C::PlayerChat(play::PlayerChat {
                global_index: g.chat_index,
                sender: message.sender,
                index: message.index,
                signature: message.signature.map(|s| s.to_vec()),
                content: message.content.clone(),
                timestamp: message.timestamp,
                salt: message.salt,
                last_seen,
                unsigned_content: message.unsigned_content.clone(),
                filter: (0, Vec::new()),
                chat_type: bound.clone(),
            }));
            g.chat_index += 1;
            if let Some(signature) = &message.signature {
                g.signatures.push(&message.last_seen, Some(signature));
                g.last_seen.add_pending(signature);
                if g.last_seen.tracked_count() > 4096 {
                    return true;
                }
            }
            false
        });
        if overflow {
            self.kick(
                self.guests[k].conn,
                translatable("multiplayer.disconnect.too_many_pending_chats", &[]),
            );
        }
    }

    /// sendChatMessage of a system message: a disguised chat, to players
    /// who show chat.
    fn send_disguised(&self, k: usize, message: Tag, chat_type: play::ChatTypeBound) {
        let g = &self.guests[k];
        if g.info.chat_visibility == 0 {
            g.send(&C::DisguisedChat(play::DisguisedChat {
                message,
                chat_type,
            }));
        }
    }

    /// `OutgoingChatMessage.create`: a command's message argument stays
    /// player chat when it has signing context, otherwise it is disguised.
    pub fn send_command_chat(
        &mut self,
        k: usize,
        signed: Option<&ChatMessage>,
        bound: &play::ChatTypeBound,
        disguised: impl FnOnce() -> Tag,
    ) {
        match signed {
            Some(chat) => self.send_chat(k, chat, bound),
            None => self.send_disguised(k, disguised(), bound.clone()),
        }
    }

    /// Disguised chat to the players another hub holds (resident regions),
    /// skipping `except`, `hidden` (`chat_recipient`), and players who hide chat.
    fn send_disguised_roster_except(
        &self,
        message: Tag,
        chat_type: play::ChatTypeBound,
        except: Option<u32>,
        hidden: &[u128],
    ) {
        let others = self.roster_others_list();
        if others.is_empty() {
            return;
        }
        let encoded = C::DisguisedChat(play::DisguisedChat { message, chat_type }).encode();
        for e in others {
            if Some(e.conn) != except && !hidden.contains(&e.uuid) && e.chat_visibility == 0 {
                e.sender.send(encoded.clone());
            }
        }
    }

    /// `PlayerList.broadcastSystemMessage` to every placed local guest and every
    /// remote player in the shared roster (resident regions).
    pub fn broadcast_system_all(&self, packet: &C) {
        for g in self
            .guests
            .iter()
            .filter(|g| g.placed && g.participates_online())
        {
            self.send_to(g.conn, packet);
        }
        let others = self.roster_others_list();
        if !others.is_empty() {
            let encoded = packet.encode();
            for e in others {
                e.sender.send(encoded.clone());
            }
        }
    }

    /// `PlayerList.broadcastSystemMessage` to everyone but `except`, whose
    /// copy travels with its command's captured output (as `/say`'s).
    pub fn system_message_except(&self, content: Tag, except: u32) {
        self.broadcast_except(
            except,
            &C::SystemChat(play::SystemChat {
                content,
                overlay: false,
            }),
        );
    }

    /// A chat line as a player who is on, disguised: no signature, named as the player is shown,
    /// to the players who show chat (a mod's character or a bot's line). `message` is the
    /// component. False when the player isn't on.
    pub fn chat_as(&self, uuid: u128, message: Tag) -> bool {
        let Some(name) = self
            .guests
            .iter()
            .find(|g| g.placed && g.uuid == uuid)
            .map(|g| g.name.clone())
            .or_else(|| self.far_player(uuid).map(|p| p.name))
        else {
            return false;
        };
        let bound = play::ChatTypeBound {
            chat_type: play::ChatTypeHolder::Registry(self.chat_type),
            name: self.player_display_name(uuid, &name),
            target: None,
        };
        for k in 0..self.guests.len() {
            if self.guests[k].placed && self.guests[k].participates_online() {
                self.send_disguised(k, message.clone(), bound.clone());
            }
        }
        self.send_disguised_roster_except(message, bound, None, &[]);
        true
    }

    /// collectSignedArguments, or collectUnsignedArguments when the client
    /// signed none: each of the command's message arguments (`parsed`, by
    /// name) through the sender's chain.
    pub fn signed_arguments(
        &mut self,
        i: usize,
        p: &play::ChatCommandSigned,
        parsed: &[(String, String)],
        last_seen: &[Signature],
        events: &mut Vec<HostEvent>,
    ) -> Result<Vec<(String, ChatMessage)>, DecodeError> {
        let (enforce, now) = (self.enforces_secure_chat(), now_millis());
        self.guests.update(i, |g| {
        let uuid = g.uuid;
        let mut out = Vec::new();
        if p.arguments.is_empty() {
            for (name, value) in parsed {
                // SignedMessageBody.unsigned.
                let body = Body {
                    content: value,
                    timestamp: now,
                    salt: 0,
                    last_seen: &[],
                };
                let unpacked = g.chain.unpack(uuid, None, &body, enforce, now)?;
                out.push((name.clone(), ChatMessage::new(uuid, unpacked, &body, now)));
            }
            return Ok(out);
        }
        let mismatch = |events: &mut Vec<HostEvent>| {
            let names = |l: &mut dyn Iterator<Item = &String>| {
                l.map(String::as_str).collect::<Vec<_>>().join(", ")
            };
            events.push(HostEvent::Error(format!(
                "Signed command mismatch between server and client ('{}'): got [{}] from client, but expected [{}]",
                p.command,
                names(&mut p.arguments.iter().map(|a| &a.0)),
                names(&mut parsed.iter().map(|a| &a.0)),
            )));
            DecodeError::InvalidCommandSignature
        };
        for (name, signature) in &p.arguments {
            let Some((_, value)) = parsed.iter().find(|(n, _)| n == name) else {
                g.chain.set_broken();
                return Err(mismatch(events));
            };
            let body = Body {
                content: value,
                timestamp: p.timestamp,
                salt: p.salt,
                last_seen,
            };
            let signature = secure_chat::signature(signature);
            let unpacked = g
                .chain
                .unpack(uuid, signature.as_ref(), &body, enforce, now)?;
            out.push((name.clone(), ChatMessage::new(uuid, unpacked, &body, now)));
        }
        if parsed.iter().any(|(n, _)| !out.iter().any(|(o, _)| o == n)) {
            return Err(mismatch(events));
        }
        Ok(out)
        })
    }

    /// `PlayerList.broadcastChatMessage` for a non-player command source:
    /// an unsigned message with the source's display name, visible as player chat.
    /// `except` is a connection that gets the line another way (with its
    /// command's captured output); players in `hidden` are not sent the line.
    pub fn broadcast_source_chat(
        &self,
        bound: &play::ChatTypeBound,
        message: Tag,
        except: Option<u32>,
        hidden: &[u128],
    ) {
        for (k, guest) in self.guests.iter().enumerate() {
            if guest.placed
                && guest.participates_online()
                && Some(guest.conn) != except
                && !hidden.contains(&guest.uuid)
            {
                self.send_disguised(k, message.clone(), bound.clone());
            }
        }
        self.send_disguised_roster_except(message, bound.clone(), except, hidden);
    }

    /// One player's line from a command source: a disguised chat bound to
    /// `chat_type`, the source's display name and the chat type's target name
    /// (a team message's team).
    pub fn send_source_chat(
        &self,
        k: usize,
        chat_type: &str,
        name: Tag,
        target: Option<Tag>,
        message: Tag,
    ) {
        self.send_disguised(k, message, self.bind_chat_type(chat_type, name, target));
    }

    /// `ChatType.bind`: resolve the name against the registry sent to this
    /// world's clients, not the ordinal in the vanilla bootstrap.
    pub fn bind_chat_type(
        &self,
        chat_type: &str,
        name: Tag,
        target: Option<Tag>,
    ) -> play::ChatTypeBound {
        play::ChatTypeBound {
            chat_type: play::ChatTypeHolder::Registry(self.chat_type_id(chat_type)),
            name,
            target,
        }
    }

    /// A message command's chat (SayCommand, EmoteCommands): to everyone but
    /// the players in `hidden`, bound to `chat_type` and the sender's name.
    /// `text` is what `MessageArgument.resolveComponent` made of the message,
    /// which is a plain literal (and leaves nothing unsigned) when `parts` is
    /// false.
    pub fn broadcast_command_chat(
        &mut self,
        i: usize,
        chat_type: &str,
        message: Option<ChatMessage>,
        text: &Text,
        parts: bool,
        hidden: &[u128],
        events: &mut Vec<HostEvent>,
    ) {
        let (uuid, name) = (self.guests[i].uuid, self.guests[i].name.clone());
        let bound = self.bind_chat_type(chat_type, self.player_display_name(uuid, &name), None);
        let plain = text.plain();
        let line = self.sync.pack_chat(&bound, || text.into()).map_or_else(
            || match chat_type {
                "say_command" => format!("[{name}] {plain}"),
                _ => format!("* {name} {plain}"),
            },
            |line| line.plain(),
        );
        match message {
            // PlayerChatMessage.withUnsignedContent: the resolved text is what
            // clients show, beside the body the sender signed.
            Some(mut message) => {
                if parts {
                    message.decorate(Some(text.clone()));
                }
                self.broadcast_chat(&message, &bound, line, hidden, events)
            }
            // An unsigned command packet (no signing context):
            // PlayerChatMessage.system, a disguised chat.
            None => {
                events.push(HostEvent::Chat {
                    line,
                    secure: false,
                });
                let msg = shown(text, parts);
                for k in 0..self.guests.len() {
                    if self.guests[k].placed
                        && self.guests[k].participates_online()
                        && !hidden.contains(&self.guests[k].uuid)
                    {
                        self.send_disguised(k, msg.clone(), bound.clone());
                    }
                }
                self.send_disguised_roster_except(msg, bound, None, hidden);
            }
        }
    }

    /// MsgCommand.sendMessage to each target: the outgoing line for the
    /// sender, the incoming one for the target. Nothing is logged.
    pub fn whisper(
        &mut self,
        i: usize,
        targets: &[usize],
        message: Option<ChatMessage>,
        text: &Text,
        parts: bool,
        hidden: &[u128],
    ) {
        self.whisper_inner(i, targets, message, text, parts, None, hidden);
    }

    /// A guest's command whisper whose own lines are captured with its command
    /// output: skip the packets to `captured_conn`, which the caller records.
    pub fn whisper_captured(
        &mut self,
        i: usize,
        targets: &[usize],
        message: Option<ChatMessage>,
        text: &Text,
        parts: bool,
        captured_conn: u32,
        hidden: &[u128],
    ) {
        self.whisper_inner(
            i,
            targets,
            message,
            text,
            parts,
            Some(captured_conn),
            hidden,
        );
    }

    fn whisper_inner(
        &mut self,
        i: usize,
        targets: &[usize],
        message: Option<ChatMessage>,
        text: &Text,
        parts: bool,
        captured_conn: Option<u32>,
        hidden: &[u128],
    ) {
        if targets.is_empty() {
            return;
        }
        let capture_sender =
            captured_conn == Some(self.guests[i].conn) && self.guests[i].info.chat_visibility == 0;
        let msg = shown(text, parts);
        let message = message.map(|mut m| {
            if parts {
                m.decorate(Some(text.clone()));
            }
            m
        });
        let sender = self.player_display_name(self.guests[i].uuid, &self.guests[i].name);
        // Neither endpoint can validate signed chat without the sender's roster entry.
        let message = message.filter(|_| self.tracker_hidden(self.guests[i].uuid).is_none());
        let mut outgoing = self.bind_chat_type("msg_command_outgoing", sender.clone(), None);
        let incoming = self.bind_chat_type("msg_command_incoming", sender, None);
        for &t in targets {
            outgoing.target =
                Some(self.player_display_name(self.guests[t].uuid, &self.guests[t].name));
            if !capture_sender {
                self.send_command_chat(i, message.as_ref(), &outgoing, || msg.clone());
            }
            // A player who asked not to be sent private messages (`player_hide_messages`), or
            // whom `whisper_recipient` kept this sender's line from, is not sent the incoming
            // line; the sender's own line stays.
            if !self
                .lan
                .shared
                .hides_line(self.guests[t].uuid, crate::lan::SystemLine::Whisper)
                && !hidden.contains(&self.guests[t].uuid)
                && !(capture_sender && t == i)
            {
                self.send_command_chat(t, message.as_ref(), &incoming, || msg.clone());
            }
        }
    }

    /// Whether guest `k` hides private messages (`player_hide_messages`).
    pub fn hides_whisper(&self, k: usize) -> bool {
        self.guests.get(k).is_some_and(|guest| {
            self.lan
                .shared
                .hides_line(guest.uuid, crate::lan::SystemLine::Whisper)
        })
    }

    /// MsgCommand.sendMessage to players another hub holds (a region): the outgoing line for the sender and the
    /// incoming one for each, as unsigned disguised chat: the signed chain of a message is kept by the hub of its
    /// recipient.
    pub fn whisper_roster(
        &self,
        i: usize,
        targets: &[super::super::RosterEntry],
        text: &Text,
        parts: bool,
        hidden: &[u128],
    ) {
        let (uuid, name) = (self.guests[i].uuid, self.guests[i].name.clone());
        let msg = shown(text, parts);
        let (outgoing, incoming) = (
            self.chat_type_id("msg_command_outgoing"),
            self.chat_type_id("msg_command_incoming"),
        );
        for e in targets {
            let called = e.info.name.clone().unwrap_or_default();
            let out = play::ChatTypeBound {
                chat_type: play::ChatTypeHolder::Registry(outgoing),
                name: self.player_display_name(uuid, &name),
                target: Some(self.player_display_name(e.uuid, &called)),
            };
            let inc = play::ChatTypeBound {
                chat_type: play::ChatTypeHolder::Registry(incoming),
                name: self.player_display_name(uuid, &name),
                target: None,
            };
            self.send_disguised(i, msg.clone(), out);
            if self
                .lan
                .shared
                .hides_line(e.uuid, crate::lan::SystemLine::Whisper)
                || hidden.contains(&e.uuid)
            {
                continue;
            }
            e.sender.send(
                C::DisguisedChat(play::DisguisedChat {
                    message: msg.clone(),
                    chat_type: inc,
                })
                .encode(),
            );
        }
    }

    /// MsgCommand.sendMessage from a source that is no player (the console, a command block): the
    /// incoming line for each target, an unsigned disguised chat bound to the source's name.
    pub fn whisper_from_source(&self, targets: &[usize], name: Tag, text: &str) {
        let bound = self.bind_chat_type("msg_command_incoming", name, None);
        for &t in targets {
            self.send_disguised(t, literal(text), bound.clone());
        }
    }

    /// A chat type's registry id.
    fn chat_type_id(&self, name: &str) -> i32 {
        let qualified;
        let id = if name.contains(':') {
            name
        } else {
            qualified = format!("minecraft:{name}");
            &qualified
        };
        self.sync
            .id("minecraft:chat_type", id)
            .unwrap_or(self.chat_type)
    }
}

/// A yellow translation of player names (`multiplayer.player.joined`).
pub(super) fn yellow_names(key: &str, names: Vec<Tag>) -> Tag {
    Tag::compound([
        ("translate", string(key)),
        ("with", Tag::List(names)),
        ("color", string("yellow")),
    ])
}

#[cfg(test)]
mod decorate_tests {
    use super::*;

    /// A decorated message keeps the body its sender signed and only adds the
    /// line clients show; an undecorated one is shown as signed.
    #[test]
    fn decorating_keeps_the_signed_body() {
        let seen = [[7u8; secure_chat::SIGNATURE_BYTES]];
        let body = Body {
            content: "hello",
            timestamp: 1_000,
            salt: 42,
            last_seen: &seen,
        };
        let signed = Unpacked::Signed {
            index: 3,
            signature: [9u8; secure_chat::SIGNATURE_BYTES],
        };
        let mut message = ChatMessage::new(1, signed, &body, 2_000);
        let before = message.clone();
        message.decorate(None);
        assert_eq!(message, before);
        let line = Text::literal("[VIP] hello");
        message.decorate(Some(line.clone()));
        assert_eq!(
            message.unsigned_content,
            Some(crate::lan::data::component_nbt(&line.component()))
        );
        assert_eq!(
            ChatMessage {
                unsigned_content: None,
                ..message
            },
            before
        );
    }
}

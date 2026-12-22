//! A guest's commands that carry chat: the unsigned and signed command
//! packets (ServerGamePacketListenerImpl.handleChatCommand and
//! handleSignedChatCommand), and the message commands whose text they sign
//! (SayCommand, EmoteCommands, MsgCommand, TeamMsgCommand), relayed by the hub as chat.
use super::{Game, commands::Target};
use horizon_client::{
    command::{Arg, ParseResults},
    lan::{
        data::component_nbt,
        hub::{
            HostEvent,
            chat::{ChatMessage, PendingChat},
        },
    },
    text::{self, Text},
};
use horizon_protocol::packets::play::{self, Clientbound as C};

/// The signing context of a command: each message argument as the chain
/// let it through, by argument name (CommandSigningContext.SignedArguments).
type Signed = Vec<(String, ChatMessage)>;

impl Game<'_> {
    /// CommandDispatcher.parse with the guest's permission level.
    fn parse_as(&mut self, permission: u8, command: &str) -> ParseResults {
        let level = std::mem::replace(&mut self.ui.registries.permission, permission);
        let parse = self
            .ui
            .dispatcher
            .0
            .clone()
            .parse(command, &self.ui.registries);
        self.ui.registries.permission = level;
        parse
    }

    /// SignableCommand.of: the command's message arguments, by name, with
    /// their text, not past a redirect to the root (`execute ... run`).
    pub(super) fn signable_arguments(
        &mut self,
        permission: u8,
        command: &str,
    ) -> Vec<(String, String)> {
        self.parse_as(permission, command)
            .signable_arguments(&self.ui.dispatcher.0)
    }

    /// ServerGamePacketListenerImpl.detectRateSpam: a chat message or command adds 20 to the
    /// guest's throttler; over the threshold, a guest who is not an operator is kicked.
    pub(super) fn detect_rate_spam(&mut self, conn: u32, command: bool) {
        let Some(host) = self.lan.as_mut() else {
            return;
        };
        let Some(i) = host.hub.guests.iter().position(|g| g.conn == conn) else {
            return;
        };
        let threshold = if command {
            host.hub.command_spam_threshold
        } else {
            host.hub.chat_spam_threshold
        };
        let uuid = host.hub.guests[i].uuid;
        let play = host.play.entry(conn).or_default();
        let count = if command {
            &mut play.command_spam
        } else {
            &mut play.chat_spam
        };
        *count = count.saturating_add(20);
        // TickThrottler.isUnderThreshold: a threshold of 0 or less never kicks.
        let under = threshold <= 0 || i64::from(*count) < i64::from(threshold);
        if !under && !host.hub.ops.contains_key(&uuid) {
            host.hub.kick(
                conn,
                horizon_protocol::text::translatable("disconnect.spam", &[]),
            );
        }
    }

    /// handleChatCommand (performUnsignedChatCommand): refused when the
    /// server enforces secure chat and the command has a message to sign.
    pub(super) fn guest_chat_command(&mut self, conn: u32, command: &str) {
        let Some(host) = self.lan.as_mut() else {
            return;
        };
        let Some(i) = host.hub.guests.iter().position(|g| g.conn == conn) else {
            return;
        };
        if !host.hub.try_handle_chat(i, command, true) {
            return;
        }
        let permission = host.hub.guests[i].permission;
        let secure = host.hub.enforces_secure_chat();
        if secure && !self.signable_arguments(permission, command).is_empty() {
            let Some(host) = self.lan.as_ref() else {
                return;
            };
            let name = host.hub.guests[i].name.clone();
            self.lan_log_event(HostEvent::Error(format!(
                "Received unsigned command packet from {name}, but the command requires signable arguments: {command}"
            )));
            let failure = Text::translate("chat.disabled.invalid_command_signature", &[])
                .with_color(text::RED);
            if let Some(host) = self.lan.as_ref() {
                host.hub.guests[i].send(&C::SystemChat(play::SystemChat {
                    content: component_nbt(&failure.component()),
                    overlay: false,
                }));
            }
            self.detect_rate_spam(conn, true);
            return;
        }
        self.guest_command(conn, command, None);
        self.detect_rate_spam(conn, true);
    }

    /// handleSignedChatCommand: the acknowledgements, then each message
    /// argument through the sender's chain, then the command with them.
    pub(super) fn guest_signed_command(&mut self, conn: u32, p: play::ChatCommandSigned) {
        let Some(host) = self.lan.as_mut() else {
            return;
        };
        let Some(i) = host.hub.guests.iter().position(|g| g.conn == conn) else {
            return;
        };
        let mut events = Vec::new();
        let mut signed = None;
        let mut ran = false;
        if let Some(last_seen) = host.hub.apply_last_seen(i, &p.last_seen, &mut events)
            && host.hub.try_handle_chat(i, &p.command, true)
        {
            ran = true;
            let permission = host.hub.guests[i].permission;
            let parsed = self.signable_arguments(permission, &p.command);
            let Some(host) = self.lan.as_mut() else {
                return;
            };
            match host
                .hub
                .signed_arguments(i, &p, &parsed, &last_seen, &mut events)
            {
                Ok(arguments) => signed = Some(arguments),
                Err(e) => host.hub.decode_failure(i, e, &mut events),
            }
        }
        for event in events {
            self.lan_log_event(event);
        }
        if let Some(signed) = signed {
            self.guest_command(conn, &p.command, Some(signed));
        }
        // The lambda counts the command even when its arguments failed to decode.
        if ran {
            self.detect_rate_spam(conn, true);
        }
    }

    /// A player's chat line, once `server_chat` has left it: `chat_recipient` is asked of each
    /// receiver (`shown` is what players read), the line goes to everyone it keeps nobody from,
    /// and the log keeps it. None when there is no hub.
    pub(super) fn lan_broadcast_chat(
        &mut self,
        message: &ChatMessage,
        bound: &play::ChatTypeBound,
        line: String,
        name: &str,
        shown: &str,
    ) -> Option<()> {
        let hidden = self.chat_hidden_from(message.sender, name, shown);
        let mut chat = Vec::new();
        let host = self.lan.as_mut()?;
        host.hub
            .broadcast_chat(message, bound, line, &hidden, &mut chat);
        for event in chat {
            self.lan_log_event(event);
        }
        Some(())
    }

    /// SayCommand, EmoteCommands, MsgCommand and TeamMsgCommand for a guest: the
    /// chat to send, signed when the guest signed it (a disguised chat after an
    /// unsigned command packet). A say, me or msg is left on the guest for
    /// `send_guest_chats` once the hub is back in `self.lan`. False when the
    /// command is another one, or one this can't run (selectors other than `@s`
    /// and `@a`), for the game's dispatcher to handle. Only the command itself: one `execute`
    /// runs (`execute if ... run say`) is the dispatcher's, with the source
    /// and the conditions `execute` set up.
    pub(super) fn guest_message_command(
        &mut self,
        conn: u32,
        command: &str,
        signed: Option<&Signed>,
    ) -> bool {
        // `tell` and `w` are MsgCommand's redirects; `tm` is TeamMsgCommand's.
        if !matches!(
            command.split(' ').next(),
            Some("say" | "me" | "msg" | "tell" | "w" | "teammsg" | "tm")
        ) {
            return false;
        }
        let Some(host) = self.lan.as_ref() else {
            return false;
        };
        let Some(i) = host.hub.guests.iter().position(|g| g.conn == conn) else {
            return false;
        };
        let permission = host.hub.guests[i].permission;
        let parse = self.parse_as(permission, command);
        let Ok((context, id)) = parse.executable() else {
            return false;
        };
        let argument = if id == "me" { "action" } else { "message" };
        let (Some(Arg::Str(text)), true) = (
            context.get(argument),
            matches!(id, "say" | "me" | "msg" | "teammsg"),
        ) else {
            return false;
        };
        let message = signed.and_then(|s| {
            s.iter()
                .find(|(n, _)| n == argument)
                .map(|(_, m)| m.clone())
        });
        if id == "teammsg" {
            // Only a direct command carries a signed message argument. Leave
            // redirects through `execute` (source changes, stored result) and
            // command errors to the dispatcher.
            let Some(message) = message else {
                return false;
            };
            return self
                .as_guest(conn, |game| {
                    let level = std::mem::replace(&mut game.ui.registries.permission, permission);
                    let result = game.send_team_message(Target::Player, context, Some(message));
                    game.ui.registries.permission = level;
                    result.is_ok()
                })
                .unwrap_or(false);
        }
        let Some(host) = self.lan.as_mut() else {
            return false;
        };
        if id == "msg" {
            let Some(Arg::Entity(selector)) = context.get("targets") else {
                return false;
            };
            let raw = context
                .args
                .iter()
                .rev()
                .find(|a| a.name == "targets")
                .and_then(|a| command.get(a.range.0..a.range.1));
            let guests = &host.hub.guests;
            let placed = |k: &usize| guests[*k].placed && guests[*k].participates_online();
            let targets: Vec<usize> = match (raw, &selector.player_name, selector.uuid) {
                (Some("@s"), ..) => vec![i],
                (Some("@a"), ..) => (0..guests.len()).filter(placed).collect(),
                (_, Some(name), _) => {
                    let named: Vec<usize> = (0..guests.len())
                        .filter(|&k| placed(&k) && guests[k].name.eq_ignore_ascii_case(name))
                        .collect();
                    if named.is_empty() {
                        // No player has that name: the one going by it as a nickname (`~` optional).
                        let bare = |s: &str| s.strip_prefix('~').unwrap_or(s).to_ascii_lowercase();
                        let wanted = bare(name);
                        let nicknamed = |k: &usize| {
                            host.hub
                                .nicknames
                                .get(&guests[*k].uuid)
                                .is_some_and(|nick| bare(nick) == wanted)
                        };
                        (0..guests.len())
                            .filter(|k| placed(k) && nicknamed(k))
                            .collect()
                    } else {
                        named
                    }
                }
                (_, None, Some(uuid)) => (0..guests.len())
                    .filter(|&k| placed(&k) && guests[k].uuid == uuid)
                    .collect(),
                _ => return false,
            };
            // Players another hub holds (a region): a name, a UUID or `@a` reaches them too.
            let remote: Vec<_> = match (raw, &selector.player_name, selector.uuid) {
                (Some("@a"), ..) => host.hub.roster_others_list(),
                (_, Some(name), _) if targets.is_empty() => host
                    .hub
                    .roster_others_list()
                    .into_iter()
                    .filter(|e| {
                        e.info
                            .name
                            .as_deref()
                            .is_some_and(|n| n.eq_ignore_ascii_case(name))
                    })
                    .collect(),
                (_, None, Some(uuid)) if targets.is_empty() => host
                    .hub
                    .roster_others_list()
                    .into_iter()
                    .filter(|e| e.uuid == uuid)
                    .collect(),
                _ => Vec::new(),
            };
            if targets.is_empty() && remote.is_empty() {
                let failure = Text::empty()
                    .append(Text::translate("argument.entity.notfound.player", &[]))
                    .with_color(text::RED);
                host.hub.guests[i].send(&C::SystemChat(play::SystemChat {
                    content: component_nbt(&failure.component()),
                    overlay: false,
                }));
                return true;
            }
            host.hub.guests.update(i, |g| {
                g.chat = Some(PendingChat {
                    chat_type: None,
                    text: text.clone(),
                    targets,
                    remote,
                    message,
                });
            });
        } else {
            let chat_type = if id == "say" {
                "say_command"
            } else {
                "emote_command"
            };
            host.hub.guests.update(i, |g| {
                g.chat = Some(PendingChat {
                    chat_type: Some(chat_type),
                    text: text.clone(),
                    targets: Vec::new(),
                    remote: Vec::new(),
                    message,
                });
            });
        }
        true
    }

    /// The message commands a guest's packet left on it (`PendingChat`): their
    /// text resolved as the sender, which needs the hub back in `self.lan` for
    /// the selectors to reach every player (MessageArgument.resolveComponent),
    /// then the hub sends them.
    pub(super) fn send_guest_chats(&mut self) {
        while let Some((conn, chat)) = self.pending_chat() {
            let PendingChat {
                chat_type,
                text,
                targets,
                remote,
                message,
            } = chat;
            let events = self.for_player(Target::Guest(conn), |g| {
                let (resolved, parts) = super::commands::message::expand_selectors(g, &text);
                let mut events = Vec::new();
                let Some(host) = g.lan.as_ref() else {
                    return events;
                };
                let Some(i) = host.hub.guests.iter().position(|g| g.conn == conn) else {
                    return events;
                };
                let hidden = if chat_type.is_some() {
                    let (sender, name) = (host.hub.guests[i].uuid, host.hub.guests[i].name.clone());
                    let shown = resolved.plain();
                    g.chat_hidden_from(sender, &name, &shown)
                } else {
                    Vec::new()
                };
                let Some(host) = g.lan.as_mut() else {
                    return events;
                };
                match chat_type {
                    Some(chat_type) => host.hub.broadcast_command_chat(
                        i,
                        chat_type,
                        message,
                        &resolved,
                        parts,
                        &hidden,
                        &mut events,
                    ),
                    None => {
                        host.hub.whisper(i, &targets, message, &resolved, parts);
                        host.hub.whisper_roster(i, &remote, &resolved, parts);
                    }
                }
                events
            });
            for event in events.unwrap_or_default() {
                self.lan_log_event(event);
            }
        }
    }

    /// The next guest waiting to say its message command.
    fn pending_chat(&mut self) -> Option<(u32, PendingChat)> {
        let host = self.lan.as_mut()?;
        let (i, conn) = host
            .hub
            .guests
            .iter()
            .enumerate()
            .find(|(_, g)| g.chat.is_some())
            .map(|(i, g)| (i, g.conn))?;
        let chat = host.hub.guests.update(i, |g| g.chat.take())?;
        Some((conn, chat))
    }
}

#[cfg(test)]
#[path = "lan_chat/lan_chat_tests.rs"]
mod chat_command_tests;

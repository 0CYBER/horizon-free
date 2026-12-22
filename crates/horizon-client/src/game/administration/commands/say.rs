//! The lines `/say`, `/me` (SayCommand, EmoteCommands) and `/msg` (MsgCommand)
//! send beyond the command source's own feedback (`Game::cmd_say`).
use super::{Arg, Context, Game, R, Target};
use horizon_client::text::{self, Text};

impl Game<'_> {
    /// `SayCommand.register` and `EmoteCommands`: an unsigned announcement or
    /// emote from the source's display name, to every player and logged.
    pub(super) fn say_emote_lines(&mut self, id: &str, ctx: &Context) -> R<i32> {
        let raw = match ctx.get(if id == "me" { "action" } else { "message" }) {
            Some(Arg::Str(s)) => s.clone(),
            _ => String::new(),
        };
        let message = self.expand_selectors(&raw);
        let name = self.source_display_name();
        // A player's command whose output is captured (a function, `execute …
        // run say`, the command harness) gets the announcement with that
        // output, in order; everyone else gets the broadcast.
        let captured_for = self.chat_capture.as_ref().and(self.lan_acting);
        // SayCommand and EmoteCommands broadcast independently of the command
        // source's feedback: to every player, and logged.
        let (chat_type, key) = if id == "say" {
            ("say_command", "chat.type.announcement")
        } else {
            ("emote_command", "chat.type.emote")
        };
        let hidden = if self.lan.is_some() {
            let sender = self.source_chat_sender();
            self.chat_hidden_from(sender, &name.plain(), &message.plain())
        } else {
            Vec::new()
        };
        let line = self
            .lan
            .as_ref()
            .and_then(|host| {
                use horizon_client::lan::data::component_nbt;
                let bound =
                    host.hub
                        .bind_chat_type(chat_type, component_nbt(&name.component_view()), None);
                host.hub.broadcast_source_chat(
                    &bound,
                    component_nbt(&message.component_view()),
                    captured_for,
                    &hidden,
                );
                host.hub
                    .sync_data()
                    .pack_chat(&bound, || message.component())
            })
            .unwrap_or_else(|| Text::translate(key, &[name, message]));
        if self.lan.is_some() && self.is_dedicated_server() {
            self.lan_log_event(horizon_client::lan::hub::HostEvent::Chat {
                line: line.plain(),
                secure: false,
            });
        }
        if self.lan.is_some() && self.chat_capture.is_some() {
            // The broadcast skipped the acting player: their copy goes with
            // the captured output, unless `chat_recipient` hid the line from
            // them. Without one (the console), the broadcast reached everyone
            // and the console logged it above.
            let acting_hidden = self
                .lan_acting_uuid
                .is_some_and(|uuid| hidden.contains(&uuid))
                || captured_for.is_some_and(|conn| {
                    self.lan.as_ref().is_some_and(|host| {
                        host.hub
                            .guests
                            .iter()
                            .any(|g| g.conn == conn && hidden.contains(&g.uuid))
                    })
                });
            if captured_for.is_some()
                && !acting_hidden
                && let Some(capture) = self.chat_capture.as_mut()
            {
                capture.push(line);
            }
            return Ok(1);
        }
        self.player_message(line);
        Ok(1)
    }

    /// `MsgCommand.sendMessage`: the outgoing line to the source and the
    /// incoming line to each target player.
    pub(super) fn whisper_lines(&mut self, ctx: &Context) -> R<i32> {
        let raw = match ctx.get("message") {
            Some(Arg::Str(s)) => s.clone(),
            _ => String::new(),
        };
        let message = self.expand_selectors(&raw);
        let name = self.source_display_name();
        let targets = self.entities(ctx, "targets", true)?;
        // MsgCommand.sendMessage: a player source (the guest acting, or the one `execute as`
        // names) whispers as itself; any other source (the console, a command block, a mob
        // under `execute as`) is told the outgoing lines and its targets get the incoming one.
        if let Some(sender) = self.source_entity().and_then(|t| self.target_guest(t)) {
            let guests: Vec<usize> = targets
                .iter()
                .filter_map(|&t| self.target_guest(t))
                .collect();
            if let Some(host) = self.lan.as_mut() {
                host.hub
                    .whisper(sender, &guests, None, &Text::literal(message.plain()), false);
            }
            return Ok(targets.len() as i32);
        }
        if !self.source_entity().is_some_and(Target::is_player) {
            return Ok(self.whisper_from_source(&targets, &name, &message));
        }
        for t in &targets {
            let target = self.target_name(*t);
            self.system_message(
                Text::translate(
                    "commands.message.display.outgoing",
                    &[target, message.clone()],
                )
                .with_color(text::GRAY)
                .italic(),
            );
            let incoming = Text::translate(
                "commands.message.display.incoming",
                &[name.clone(), message.clone()],
            )
            .with_color(text::GRAY)
            .italic();
            // A guest target hears it on its own connection; the player in
            // place (`Target::Player`, the guest whose turn it is included)
            // gets it with its command's output, as `MsgCommand` sends it to
            // the source and to the target.
            let conn = match *t {
                Target::Guest(conn) => Some(conn),
                _ => None,
            };
            let Some(conn) = conn else {
                self.player_message(incoming);
                continue;
            };
            if let Some(host) = &self.lan {
                use horizon_client::lan::data::component_nbt;
                if let Some(k) = host.hub.guests.iter().position(|g| g.conn == conn) {
                    // A guest who hid whispers (`player_hide_messages`) is not sent the host player's either.
                    if host.hub.lan.shared.hides_line(
                        host.hub.guests[k].uuid,
                        horizon_client::lan::SystemLine::Whisper,
                    ) {
                        continue;
                    }
                    host.hub.send_source_chat(
                        k,
                        "msg_command_incoming",
                        component_nbt(&name.component()),
                        None,
                        component_nbt(&message.component()),
                    );
                }
            }
        }
        Ok(targets.len() as i32)
    }
}

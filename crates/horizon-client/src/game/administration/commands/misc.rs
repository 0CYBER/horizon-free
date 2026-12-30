//! `/random` (RandomCommand) and `/teammsg` (TeamMsgCommand).
use super::{Arg, Context, Game, R, Target, err};
use horizon_client::{
    clock::SprintReport,
    text::{self, Text},
};
use horizon_core::java_number::format_fixed;
use horizon_core::random::RandomSource;

pub(super) fn millis(nanos: u64) -> String {
    format_fixed(f64::from(nanos as f32 / 1_000_000.0), 1)
}

impl Game<'_> {
    /// `/stopwatch` (StopwatchCommand).
    pub(super) fn cmd_stopwatch(&mut self, id: &str, ctx: &Context) -> R<i32> {
        horizon_gameplay::commands::misc::stopwatch(self, id, ctx)
    }
    /// `/tick` (TickCommand) over the game clock.
    pub(super) fn cmd_tick(&mut self, id: &str, ctx: &Context) -> R<i32> {
        if id == "tick.query"
            && let Some(scope) = crate::game::health::tick_query_scope()
        {
            self.feedback_unbroadcast(scope);
        }
        horizon_gameplay::commands::misc::tick(self, id, ctx)
    }
    /// The report `/tick sprint` prints when a sprint ends. Each caller then
    /// runs `on_tick_rate_changed`, as `ServerTickRateManager.finishTickSprint` does.
    pub(in crate::game) fn sprint_report(&mut self, report: &SprintReport) {
        self.feedback(Text::translate(
            "commands.tick.sprint.report",
            &[
                Text::literal(report.ticks_per_second.to_string()),
                Text::literal(report.milliseconds_per_tick.clone()),
            ],
        ));
    }
    pub(super) fn cmd_random(&mut self, id: &str, ctx: &Context) -> R<i32> {
        let seed = self.level.seed;
        if id == "random.reset" {
            let sequence = match ctx.get("sequence") {
                Some(Arg::Resource(s)) => Some(s.clone()),
                _ => None,
            };
            let int = |name: &str| match ctx.get(name) {
                Some(Arg::Int(v)) => Some(*v),
                _ => None,
            };
            let flag = |name: &str| !matches!(ctx.get(name), Some(Arg::Bool(false)));
            let name_text = |s: &str| Text::literal(s.to_owned());
            return match (sequence, int("seed")) {
                (None, None) => {
                    let n = self.rand_sequences.clear();
                    self.feedback(Text::translate(
                        "commands.random.reset.all.success",
                        &[Text::literal(n.to_string())],
                    ));
                    Ok(n as i32)
                }
                (None, Some(salt)) => {
                    let n = self.rand_sequences.reset_all(
                        salt,
                        flag("includeWorldSeed"),
                        flag("includeSequenceId"),
                    );
                    self.feedback(Text::translate(
                        "commands.random.reset.all.success",
                        &[Text::literal(n.to_string())],
                    ));
                    Ok(n as i32)
                }
                (Some(s), None) => {
                    self.rand_sequences.reset(&s, seed);
                    self.feedback(Text::translate(
                        "commands.random.reset.success",
                        &[name_text(&s)],
                    ));
                    Ok(1)
                }
                (Some(s), Some(salt)) => {
                    self.rand_sequences.reset_with(
                        &s,
                        seed,
                        salt,
                        flag("includeWorldSeed"),
                        flag("includeSequenceId"),
                    );
                    self.feedback(Text::translate(
                        "commands.random.reset.success",
                        &[name_text(&s)],
                    ));
                    Ok(1)
                }
            };
        }
        let Some(Arg::IntRange((lo, hi))) = ctx.get("range").cloned() else {
            return Ok(0);
        };
        let (min, max) = (lo.unwrap_or(i32::MIN), hi.unwrap_or(i32::MAX));
        let span = i64::from(max) - i64::from(min);
        if span == 0 {
            return Err(err("commands.random.error.range_too_small", &[]));
        }
        if span >= i64::from(i32::MAX) {
            return Err(err("commands.random.error.range_too_large", &[]));
        }
        let value = match ctx.get("sequence") {
            Some(Arg::Resource(s)) => {
                let s = s.clone();
                self.rand_sequences
                    .get(&s, seed)
                    .next_int_between_inclusive(min, max)
            }
            _ => self.world.random.next_int_between_inclusive(min, max),
        }
        .unwrap_or(min);
        if id == "random.roll" {
            let line = Text::translate(
                "commands.random.roll",
                &[
                    self.source_display_name(),
                    Text::literal(value.to_string()),
                    Text::literal(min.to_string()),
                    Text::literal(max.to_string()),
                ],
            );
            // PlayerList.broadcastSystemMessage: every player hears the roll,
            // the source's own copy with the captured output it has (`/say`'s).
            let captured = self.chat_capture.as_ref().and(self.lan_acting);
            if let Some(host) = &self.lan {
                let content = horizon_client::lan::data::component_nbt(&line.component());
                match captured {
                    Some(conn) => host.hub.system_message_except(content, conn),
                    None => host.hub.system_message(content),
                }
            }
            // MinecraftServer.sendSystemMessage: the server's log, unless the
            // console's captured reply below is what logs it (`console_reply`).
            if self.options.dedicated.is_some()
                && (self.lan_acting.is_some() || self.chat_capture.is_none())
            {
                super::super::dedicated::log("INFO", &format!("System chat: {}", line.plain()));
            }
            self.system_message(line);
        } else {
            self.feedback(Text::translate(
                "commands.random.sample.success",
                &[Text::literal(value.to_string())],
            ));
        }
        Ok(value)
    }
    /// `/teammsg`: the sender and every player on its team hear the message.
    pub(super) fn cmd_teammsg(&mut self, ctx: &Context) -> R<i32> {
        // TeamMsgCommand.register: unlike a direct signed player command, the
        // dispatcher can have an entity source from `execute as`, or none at all.
        let entity = match self.command_source {
            Some(s) => s.entity,
            None => Some(Target::Player),
        };
        let Some(entity) = entity else {
            return Err(err("permissions.requires.entity", &[]));
        };
        self.send_team_message(entity, ctx, None)
    }

    /// `TeamMsgCommand.sendMessage`: the sender and every player on its
    /// team hear the same message with different bound types.
    pub(in crate::game) fn send_team_message(
        &mut self,
        entity: Target,
        ctx: &Context,
        mut signed: Option<horizon_client::lan::hub::chat::ChatMessage>,
    ) -> R<i32> {
        use horizon_client::lan::data::component_nbt;
        let Some(holder) = self.holder_name(entity) else {
            return Err(err("permissions.requires.entity", &[]));
        };
        let Some(team) = self.score.board.players_team(&holder) else {
            return Err(err("commands.teammsg.failed.noteam", &[]));
        };
        let team_id = team.name.clone();
        let display = team.formatted_display_name();
        let Some(Arg::Str(raw)) = ctx.get("message") else {
            unreachable!("teammsg requires a message");
        };
        let message = if self.ui.registries.permission >= 2 && raw.contains('@') {
            self.expand_selectors(raw)
        } else {
            Text::untrusted(raw.as_str())
        };
        if let Some(chat) = &mut signed
            && !message.eq_plain(&chat.content)
        {
            chat.unsigned_content = Some(component_nbt(&message.component_view()));
        }
        let hover = text::Style {
            hover: Some(std::sync::Arc::new(Text::translate(
                "chat.type.team.hover",
                &[],
            ))),
            click: Some(text::ClickEvent::SuggestCommand("/teammsg ".into())),
            ..text::Style::default()
        };
        let team_name = display.with_style(&hover);
        let sender = self.source_display_name();
        let same_team = |name: &str| {
            self.score
                .board
                .players_team(name)
                .is_some_and(|t| t.name == team_id)
        };
        // A server swaps the acting guest into Target::Player. It is still
        // a connection, not a local copy to send back as system feedback.
        let local = self.lan_acting.is_none()
            && self.player.is_some()
            && (entity == Target::Player || same_team(self.acting_player_name()));
        let capture = self.cmds.record_own_chat
            && self.chat_capture.is_some()
            && match entity {
                Target::Player => self.lan_acting.is_some(),
                Target::Guest(conn) => self.lan_acting == Some(conn),
                _ => false,
            };
        let capture_conn = if capture {
            self.lan_acting.filter(|&conn| {
                self.lan.as_ref().is_some_and(|host| {
                    host.hub
                        .guests
                        .iter()
                        .any(|g| g.conn == conn && g.info.chat_visibility == 0)
                })
            })
        } else {
            None
        };
        let mut receivers = i32::from(local);
        let mut local_line = None;
        let mut captured_line = None;
        if let Some(host) = &mut self.lan {
            let team = component_nbt(&team_name.component_view());
            let name = component_nbt(&sender.component_view());
            let outgoing = host.hub.bind_chat_type(
                "team_msg_command_outgoing",
                name.clone(),
                Some(team.clone()),
            );
            let incoming = host
                .hub
                .bind_chat_type("team_msg_command_incoming", name, Some(team));
            if local {
                let bound = if entity == Target::Player {
                    &outgoing
                } else {
                    &incoming
                };
                local_line = host
                    .hub
                    .sync_data()
                    .pack_chat(bound, || message.component());
            }
            if capture_conn.is_some() {
                captured_line = Some(
                    host.hub
                        .sync_data()
                        .pack_chat(&outgoing, || message.component())
                        .unwrap_or_else(|| {
                            Text::translate(
                                "chat.type.team.sent",
                                &[team_name.clone(), sender.clone(), message.clone()],
                            )
                        }),
                );
            }
            let text = || component_nbt(&message.component_view());
            for k in 0..host.hub.guests.len() {
                let guest = &host.hub.guests[k];
                let sent = entity == Target::Guest(guest.conn)
                    || (entity == Target::Player && self.lan_acting == Some(guest.conn));
                if !guest.placed
                    || !guest.participates_online()
                    || (!sent && !same_team(&guest.name))
                {
                    continue;
                }
                receivers += 1;
                // The harness records the acting guest's own line instead.
                if sent && Some(guest.conn) == capture_conn {
                    continue;
                }
                let bound = if sent { &outgoing } else { &incoming };
                host.hub.send_command_chat(k, signed.as_ref(), bound, text);
            }
            // Other hubs own their players' signature chains. As for a
            // cross-region whisper, forward the decorated content as disguised chat.
            for other in host.hub.roster_others_list() {
                if other.info.name.as_deref().is_some_and(same_team) {
                    use horizon_protocol::packets::play::{Clientbound, DisguisedChat};
                    receivers += 1;
                    other.sender.send(
                        Clientbound::DisguisedChat(DisguisedChat {
                            message: text(),
                            chat_type: incoming.clone(),
                        })
                        .encode(),
                    );
                }
            }
        }
        if let Some(line) = captured_line {
            if let Some(capture) = self.chat_capture.as_mut() {
                capture.push(line);
            }
        } else if local {
            self.player_message(local_line.unwrap_or_else(|| {
                let key = if entity == Target::Player {
                    "chat.type.team.sent"
                } else {
                    "chat.type.team.text"
                };
                Text::translate(key, &[team_name, sender, message])
            }));
        }
        Ok(receivers)
    }
}

#[cfg(test)]
#[path = "tick_status_broadcast_tests.rs"]
mod tick_status_broadcast_tests;

#[cfg(test)]
mod difficulty_hardcore_tests;

#[cfg(test)]
mod random_command_tests;

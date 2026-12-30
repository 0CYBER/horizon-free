//! Custom clicks, difficulty, game rules and game mode.
use super::*;

impl Game<'_> {
    // ServerCommonPacketListenerImpl.handleCustomClickAction: the server only logs
    // the click, so a mod's cancel leaves nothing else to skip.
    pub(super) fn handle_guest_custom_click(
        &mut self,
        gi: usize,
        p: &horizon_protocol::packets::configuration::CustomClickAction,
    ) {
        let Some(host) = self.lan.as_ref() else {
            return;
        };
        let g = &host.hub.guests[gi];
        let (uuid, entity_id, name) = (g.uuid, g.entity_id, g.name.clone());
        let mut cancel = false;
        self.native_custom_click_action(
            uuid,
            entity_id,
            &name,
            &p.id,
            p.payload.as_ref(),
            &mut cancel,
        );
        if !cancel {
            log::debug!(
                "Received custom click action {} with payload {:?}",
                p.id,
                p.payload
            );
        }
    }

    pub(super) fn handle_guest_difficulty(&mut self, p: play::ChangeDifficultyRequest) {
        if !self.level.difficulty_locked && (0..=3).contains(&p.difficulty) {
            self.ui.difficulty = if self.level.hardcore {
                3
            } else {
                p.difficulty as u8
            };
            // The level data holds the world's difficulty: it
            // survives the reopen, so it follows the change.
            self.level.set_difficulty(self.ui.difficulty);
            self.sync_rules();
            // In a region: the global tick takes it, and every other region tells its players.
            self.global_change(crate::game::global_tick::Change::Difficulty {
                difficulty: self.ui.difficulty,
            });
            // As for /difficulty, Mob.checkDespawn applies each type's Peaceful rule.
            if self.ui.difficulty == 0 {
                self.mobs.retain(|m| {
                    let keep = m.kind.allowed_in_peaceful();
                    if !keep {
                        self.last_hurt_by_player.remove(&m.id);
                    }
                    keep
                });
            }
            self.broadcast_guest_difficulty();
        }
    }

    pub(super) fn handle_guest_difficulty_lock(&mut self, locked: bool) {
        self.level.difficulty_locked = locked;
        self.global_change(crate::game::global_tick::Change::DifficultyLocked { locked });
        self.broadcast_guest_difficulty();
    }

    fn broadcast_guest_difficulty(&mut self) {
        let Some(host) = self.lan.as_mut() else {
            return;
        };
        host.hub
            .broadcast(&C::ChangeDifficulty(play::ChangeDifficulty {
                difficulty: i32::from(self.ui.difficulty),
                locked: self.level.difficulty_locked,
            }));
    }

    pub(super) fn send_guest_game_rules(&mut self, conn: u32) {
        let Some(host) = self.lan.as_mut() else {
            return;
        };
        host.hub.send_to(
            conn,
            &C::GameRuleValues(play::GameRuleValues {
                entries: self
                    .ui
                    .rules
                    .available_rules()
                    .map(|r| play::GameRuleEntry {
                        name: r.name.clone(),
                        value: self.ui.rules.get(&r.name).unwrap_or(r.default).to_string(),
                    })
                    .collect(),
            }),
        );
    }

    pub(super) fn handle_guest_game_rules(&mut self, gi: usize, p: play::SetGameRule) {
        for entry in p.entries {
            if self.ui.rules.set_string(&entry.name, &entry.value) {
                if let Some(rule) = self.ui.rules.rule(&entry.name).cloned()
                    && let Some(value) = self.ui.rules.get(&rule.name)
                {
                    let Some(host) = self.lan.as_ref() else {
                        return;
                    };
                    let guest = &host.hub.guests[gi];
                    let (uuid, entity_id, name) = (guest.uuid, guest.entity_id, guest.name.clone());
                    let actor = mod_api::GameRuleActor {
                        uuid,
                        entity_id,
                        name: &name,
                    };
                    self.game_rule_changed(&rule.name, value, Some(&actor));
                }
                let message = horizon_client::text::Text::tr(
                    "commands.gamerule.set",
                    &[&entry.name, &entry.value],
                );
                let content = horizon_client::lan::data::component_nbt(&message.component());
                let Some(host) = self.lan.as_ref() else {
                    return;
                };
                for g in &host.hub.guests {
                    if g.permission >= 2 {
                        g.send(&C::SystemChat(play::SystemChat {
                            content: content.clone(),
                            overlay: false,
                        }));
                    }
                }
                if !self.is_logical_server() && self.allow_commands() {
                    self.system_message(message);
                }
            }
        }
        self.sync_rules();
    }

    pub(super) fn handle_guest_game_mode(
        &mut self,
        conn: u32,
        gi: usize,
        p: play::ChangeGameMode,
        permitted: bool,
    ) {
        if let Some(mode) = usize::try_from(p.mode)
            .ok()
            .and_then(|index| horizon_client::command::args::GameMode::ALL.get(index))
        {
            if !permitted {
                let name = horizon_client::text::Text::translate(
                    &format!("gameMode.{}", mode.name()),
                    &[],
                );
                let Some(host) = self.lan.as_ref() else {
                    return;
                };
                eprintln!(
                    "Player {} tried to change game mode to {} without required permissions",
                    host.hub.guests[gi].name,
                    name.plain()
                );
                return;
            }
            let lines = self.as_guest(conn, |g| {
                g.chat_capture = Some(Vec::new());
                g.change_game_mode(*mode);
                g.chat_capture
                    .take()
                    .unwrap_or_default()
                    .iter()
                    .map(|t| horizon_client::lan::data::component_nbt(&t.component()))
                    .collect::<Vec<_>>()
            });
            for content in lines.unwrap_or_default() {
                let Some(host) = self.lan.as_mut() else {
                    return;
                };
                host.hub.send_to(
                    conn,
                    &C::SystemChat(play::SystemChat {
                        content,
                        overlay: false,
                    }),
                );
            }
            self.send_admin_feedback(Some(conn));
        }
    }
}

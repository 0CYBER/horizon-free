//! Entity command execution shared by the bool and feedback-returning mod API methods.
use super::{Game, commands::execute, native_server::system_chat, native_text_json::Read};
use horizon_client::text::Text;

impl Game<'_> {
    /// Runs the command `line` (a leading slash allowed) with the entity as
    /// its source, as vanilla runs a portal's or a sign's command:
    /// `ServerPlayer.createCommandSourceStack` (another entity:
    /// `Entity.createCommandSourceStackForNameResolution`), `.withPermission(level)`,
    /// then `Commands.performPrefixedCommand`. `level` is taken as given, above
    /// or below the entity's own. `@s` is the entity, and the command runs from
    /// its position and rotation in its level. A player is answered as for their
    /// own command (feedback and failures), and the other operators hear of it
    /// (`broadcastToAdmins`); another entity's source is silent
    /// (`CommandSource.NULL`). Whether the command ran: false for a line that
    /// fails to parse or to run, and, with nothing run, for a stale or removed
    /// entity, an entity outside the level in place (a player in another level
    /// included: that level is parked while the hook runs), and on a client.
    /// During a guest's turn, displaced outer players are excluded, as in
    /// `native_run_command`.
    pub(super) fn entity_run_command(
        &mut self,
        entity: mod_api::EntityRef,
        line: &str,
        level: mod_api::PermissionLevel,
    ) -> bool {
        self.run_entity_command(entity, line, level, false).0
    }

    /// The entity command's outcome and source feedback, also delivered to the player.
    pub(super) fn entity_run_command_with_output(
        &mut self,
        entity: mod_api::EntityRef,
        line: &str,
        level: mod_api::PermissionLevel,
    ) -> mod_api::CommandResult {
        let (success, lines) = self.run_entity_command(entity, line, level, false);
        mod_api::CommandResult::new(success, lines.iter().map(Text::plain).collect())
    }

    /// Runs the command as the entity at `level` with a silent source
    /// (`CommandSourceStack.withSuppressedOutput`): no player feedback or operator
    /// broadcast is sent.
    pub(super) fn entity_run_command_silent(
        &mut self,
        entity: mod_api::EntityRef,
        line: &str,
        level: mod_api::PermissionLevel,
    ) -> bool {
        self.run_entity_command(entity, line, level, true).0
    }

    fn run_entity_command(
        &mut self,
        entity: mod_api::EntityRef,
        line: &str,
        level: mod_api::PermissionLevel,
        silent: bool,
    ) -> (bool, Vec<Text>) {
        use super::commands::Target;
        if self.lan.is_none() {
            return (false, Vec::new());
        }
        let Some(target) = self.native_entity_target(entity) else {
            return (false, Vec::new());
        };
        let line = line.strip_prefix('/').unwrap_or(line);
        let permission = level.level();
        match target {
            // The acting player, in place for this turn.
            Target::Player => match self.lan_acting_uuid {
                Some(uuid) => self.run_command_as_player(uuid, line, permission, silent),
                None => (false, Vec::new()),
            },
            Target::Guest(conn) => {
                let Some(host) = &self.lan else {
                    return (false, Vec::new());
                };
                let Some(uuid) = host
                    .hub
                    .guest(conn)
                    .filter(|g| host.hub.here(g))
                    .map(|g| g.uuid)
                else {
                    return (false, Vec::new());
                };
                self.as_guest(conn, |game| {
                    game.run_command_as_player(uuid, line, permission, silent)
                })
                .unwrap_or_default()
            }
            target => {
                let Some(pos) = self.target_position(target) else {
                    return (false, Vec::new());
                };
                // `CommandSource.NULL`: no feedback, no failure, no operator told.
                let source = execute::Source {
                    entity: Some(target),
                    pos,
                    rot: self.target_rotation(target),
                    eyes: false,
                    silent: true,
                    store: None,
                    dimension: self.dim,
                    origin_dimension: self.dim,
                    origin_player: false,
                    level: None,
                    block: None,
                    cart: None,
                    block_name: None,
                };
                self.run_command_from(source, line, permission)
            }
        }
    }
    /// `ComponentUtils.resolve` for a mod: see `TextServerHost::resolve_text`.
    pub(super) fn resolve_text(&mut self, entity: mod_api::EntityRef, text: &Text) -> Read {
        Read(Ok(self.resolved_for(entity, text)))
    }

    fn resolved_for(&mut self, entity: mod_api::EntityRef, text: &Text) -> Option<Text> {
        let target = self.native_entity_target(entity)?;
        // As `entity_run_command`: a player in another level is not read from this one.
        if let super::commands::Target::Guest(conn) = target {
            let host = self.lan.as_ref()?;
            host.hub.guest(conn).filter(|g| host.hub.here(g))?;
        }
        let source = execute::Source {
            entity: Some(target),
            pos: self.target_position(target)?,
            rot: self.target_rotation(target),
            eyes: false,
            silent: true,
            store: None,
            dimension: self.dim,
            origin_dimension: self.dim,
            origin_player: false,
            level: None,
            block: None,
            cart: None,
            block_name: None,
        };
        // `LevelBasedPermissionSet.GAMEMASTER`, as a sign's text is filled in.
        let level = std::mem::replace(&mut self.ui.registries.permission, 2);
        let resolved = self.with_source(source, |g| g.resolve_stored_component(text.component()));
        self.ui.registries.permission = level;
        resolved.ok().map(Text::from)
    }
    /// `entity_run_command` for the player `uuid` in place: their own source,
    /// its lines sent to them and its `broadcastToAdmins` to the other operators
    /// unless `silent` suppresses output.
    fn run_command_as_player(
        &mut self,
        uuid: u128,
        line: &str,
        permission: u8,
        silent: bool,
    ) -> (bool, Vec<Text>) {
        use super::commands::Target;
        // `ServerPlayer.createCommandSourceStack`: the player's own position and
        // rotation, never an outer command's (`player_source` reads those).
        let Some(pos) = self.target_position(Target::Player) else {
            return (false, Vec::new());
        };
        let source = execute::Source {
            pos,
            rot: self.target_rotation(Target::Player),
            silent,
            ..self.player_source()
        };
        let outer_admins = std::mem::take(&mut self.admin_feedback);
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let (ok, lines) = self.run_command_from(source, line, permission);
            if !silent {
                for line in &lines {
                    self.native_send(uuid, system_chat(line));
                }
                self.send_admin_feedback(self.lan_acting);
            }
            (ok, lines)
        }));
        self.admin_feedback = outer_admins;
        result.unwrap_or_else(|panic| std::panic::resume_unwind(panic))
    }
    /// `line` run from `source` at `permission`, with what it tells its source:
    /// the outer command's source, state and output are kept apart and put back.
    fn run_command_from(
        &mut self,
        source: execute::Source,
        line: &str,
        permission: u8,
    ) -> (bool, Vec<Text>) {
        let silent = source.silent;
        let outer = self.command_source.replace(source);
        let filter = std::mem::replace(&mut self.native_command_filter, true);
        let console = self.console_broadcast.take();
        // A silent nonplayer source has no recipient for captured output. In
        // particular, say broadcasts independently of feedback: leaving capture
        // enabled would exclude the acting guest without ever delivering its copy.
        let capture = std::mem::replace(
            &mut self.chat_capture,
            if silent { None } else { Some(Vec::new()) },
        );
        let level = std::mem::replace(&mut self.ui.registries.permission, permission);
        let result =
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| self.run_command(line)));
        self.ui.registries.permission = level;
        let lines = std::mem::replace(&mut self.chat_capture, capture).unwrap_or_default();
        self.console_broadcast = console;
        self.native_command_filter = filter;
        self.command_source = outer;
        (
            result.unwrap_or_else(|panic| std::panic::resume_unwind(panic)),
            lines,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::game::native_guest_turn_tests::with_guests;
    use horizon_protocol::packets::play::Clientbound as C;
    use mod_api::{GameMode, PermissionLevel};

    #[test]
    #[ignore = "daily"]
    fn resolve_text_fills_in_selectors_and_scores_for_the_entity() {
        with_guests(|game| {
            game.build_registries();
            game.options.dedicated = Some(Vec::new());
            let kind = game
                .res
                .mob_types()
                .get("minecraft:zombie")
                .unwrap()
                .clone();
            game.mobs.push(horizon_client::mobs::Mob::new(
                41,
                kind,
                horizon_core::geometry::Vec3::ZERO,
                0.0,
            ));
            let zombie = game.entity(41).unwrap();
            for line in [
                "scoreboard objectives add kills dummy",
                "scoreboard players set @s kills 7",
            ] {
                assert!(game.entity_run_command(zombie, line, PermissionLevel::Gamemasters));
            }
            let text = Text::from(serde_json::json!({
                "text": "",
                "color": "gold",
                "extra": [
                    {"selector": "@s"},
                    ": ",
                    {"score": {"name": "*", "objective": "kills"}},
                ],
            }));
            let resolved = game.resolve_text(zombie, &text).0.unwrap().unwrap();
            assert_eq!(resolved.plain(), "Zombie: 7");
            assert_eq!(resolved.component()["color"], "gold");
            let refused = Text::from(serde_json::json!({"selector": "@nope"}));
            assert!(game.resolve_text(zombie, &refused).0.unwrap().is_none());
            game.mobs.clear();
            assert!(game.resolve_text(zombie, &text).0.unwrap().is_none());
        });
    }

    #[test]
    #[ignore = "daily"]
    fn resolve_text_refuses_a_player_in_another_level() {
        with_guests(|game| {
            game.build_registries();
            game.options.dedicated = Some(Vec::new());
            let guest = game.entity(12).unwrap();
            let text = Text::from(serde_json::json!({"text": "hi"}));
            let place = |game: &mut super::Game<'_>, dimension: &str| {
                let hub = &mut game.lan.as_mut().unwrap().hub;
                hub.update_guest(12, |g| g.dimension = dimension.into())
                    .unwrap();
            };
            place(game, "minecraft:overworld");
            let resolved = game.resolve_text(guest, &text).0.unwrap().unwrap();
            assert_eq!(resolved.plain(), "hi");
            place(game, "minecraft:the_nether");
            assert!(game.resolve_text(guest, &text).0.unwrap().is_none());
        });
    }

    #[test]
    #[ignore = "daily"]
    fn silent_entity_say_reaches_every_guest_without_feedback_or_outer_capture() {
        with_guests(|game| {
            game.build_registries();
            game.options.dedicated = Some(Vec::new());
            game.world.chunks.insert(
                (0, 0),
                std::sync::Arc::new(horizon_client::chunk::Chunk::empty(0, 0)),
            );
            let id = game
                .summon(
                    game.dim.id(),
                    "minecraft:armor_stand",
                    [1.5, 70.0, 1.5],
                    Default::default(),
                )
                .unwrap();
            let stand = game.entity(id).unwrap();
            let receivers: Vec<_> = [12, 13]
                .into_iter()
                .map(|conn| {
                    let (tx, rx) = std::sync::mpsc::channel();
                    game.lan.as_mut().unwrap().hub.update_guest(conn, |guest| {
                        guest.sender =
                            horizon_client::lan::PlayerSender::new(tx, std::sync::Arc::default());
                    });
                    rx
                })
                .collect();
            game.as_guest(12, |game| {
                game.chat_capture = Some(vec![Text::literal("outer command")]);
                let denied = stand.run_command_with_output(
                    game,
                    "/say forbidden",
                    PermissionLevel::from_level(0),
                );
                assert!(!denied.success);
                assert!(denied.feedback.is_empty());
                for rx in &receivers {
                    assert!(rx.try_recv().is_err(), "denied say must not broadcast");
                }
                let result = stand.run_command_with_output(
                    game,
                    "/say silent source announcement",
                    PermissionLevel::from_level(2),
                );
                assert!(result.success);
                assert!(result.feedback.is_empty());
                assert_eq!(
                    game.chat_capture
                        .as_ref()
                        .unwrap()
                        .iter()
                        .map(Text::plain)
                        .collect::<Vec<_>>(),
                    ["outer command"]
                );
                for rx in &receivers {
                    let mut announcements = 0;
                    while let Ok(horizon_client::lan::Out::Packet(body)) = rx.try_recv() {
                        let mut reader = horizon_protocol::buf::Reader::new(&body);
                        let id = reader.varint().unwrap();
                        if let C::DisguisedChat(chat) = C::decode(id, reader.rest()).unwrap() {
                            assert_eq!(
                                horizon_client::component::name_text(&chat.message).plain(),
                                "silent source announcement"
                            );
                            announcements += 1;
                        }
                    }
                    assert_eq!(announcements, 1, "acting guest and peer each hear say once");
                }
            })
            .unwrap();
        });
    }

    #[test]
    #[ignore = "daily"]
    fn player_command_returns_permission_failures_and_success_without_swallowing_chat() {
        with_guests(|game| {
            game.build_registries();
            let player = game.player(12).unwrap();
            assert_eq!(player.game_mode(game), Some(GameMode::Survival));
            for permission in [0, 2] {
                game.lan
                    .as_mut()
                    .unwrap()
                    .hub
                    .update_guest(12, |guest| guest.permission = permission)
                    .unwrap();
                game.as_guest(12, |game| {
                    let level = PermissionLevel::from_level(i32::from(
                        player.permission_level(game).unwrap(),
                    ));
                    let before = game.guest_packets.len();
                    // A surrounding command's output must stay separate from this run.
                    game.chat_capture = Some(vec![Text::literal("outer command")]);
                    let result =
                        player
                            .entity()
                            .run_command_with_output(game, "/gamemode creative", level);
                    assert_eq!(result.success, permission == 2);
                    if permission == 0 {
                        assert_eq!(
                            result.feedback,
                            [
                                "Unknown or incomplete command. See below for error",
                                "gamemode creative<--[HERE]",
                            ]
                        );
                        assert_eq!(player.game_mode(game), Some(GameMode::Survival));
                    } else {
                        assert_eq!(result.feedback, ["Set own game mode to Creative Mode"]);
                        assert_eq!(player.game_mode(game), Some(GameMode::Creative));
                    }
                    let chat: Vec<_> = game.guest_packets[before..]
                        .iter()
                        .filter_map(|packet| match packet {
                            C::SystemChat(chat) if !chat.overlay => {
                                Some(horizon_client::component::name_text(&chat.content).plain())
                            }
                            _ => None,
                        })
                        .collect();
                    assert_eq!(chat, result.feedback);
                    let outer = game.chat_capture.take().unwrap();
                    assert_eq!(outer.len(), 1);
                    assert_eq!(outer[0].plain(), "outer command");
                })
                .unwrap();
            }
            assert_eq!(player.game_mode(game), Some(GameMode::Creative));
        });
    }

    #[test]
    #[ignore = "daily"]
    fn silent_player_command_changes_game_mode_without_telling_player_or_ops() {
        with_guests(|game| {
            game.build_registries();
            game.options.dedicated = Some(Vec::new());
            // Guest 12 is a non-operator; guest 13 is a peer operator who would
            // receive admin broadcasts from a non-silent `/gamemode` command.
            let mut receivers = Vec::new();
            for (conn, permission) in [(12, 0), (13, 2)] {
                let (tx, rx) = std::sync::mpsc::channel();
                game.lan
                    .as_mut()
                    .unwrap()
                    .hub
                    .update_guest(conn, |guest| {
                        guest.permission = permission;
                        guest.sender =
                            horizon_client::lan::PlayerSender::new(tx, std::sync::Arc::default());
                    })
                    .unwrap();
                receivers.push(rx);
            }
            // `send_admin_feedback` chooses operators through `hub.ops`
            // (`admin_feedback::is_op`), not `guest.permission`, so register
            // guest 13 (uuid 13) there or the peer would hear nothing either way.
            game.lan.as_mut().unwrap().hub.ops.insert(13, 2);
            let player = game.player(12).unwrap();
            assert_eq!(player.game_mode(game), Some(GameMode::Survival));

            // (overlay, translate key, plain text) of every SystemChat queued
            // on a guest's sender, draining the channel.
            fn system_chats(
                rx: &std::sync::mpsc::Receiver<horizon_client::lan::Out>,
            ) -> Vec<(bool, String, String)> {
                let mut chats = Vec::new();
                while let Ok(out) = rx.try_recv() {
                    let bodies = match out {
                        horizon_client::lan::Out::Packet(body) => vec![body],
                        horizon_client::lan::Out::Packets(bodies) => bodies,
                        horizon_client::lan::Out::Disconnect(_) => continue,
                    };
                    for body in bodies {
                        let mut reader = horizon_protocol::buf::Reader::new(&body);
                        let Ok(id) = reader.varint() else { continue };
                        let Ok(C::SystemChat(chat)) = C::decode(id, reader.rest()) else {
                            continue;
                        };
                        let translate = match chat.content.get("translate") {
                            Some(horizon_core::nbt::Tag::String(value)) => value.to_string_lossy(),
                            _ => String::new(),
                        };
                        chats.push((
                            chat.overlay,
                            translate,
                            horizon_client::component::name_text(&chat.content).plain(),
                        ));
                    }
                }
                chats
            }

            game.as_guest(12, |game| {
                let mut before = game.guest_packets.len();
                game.chat_capture = Some(vec![Text::literal("outer command")]);

                // Positive control: a non-silent run at permission 2 tells the
                // acting player and broadcasts `chat.type.admin` to the peer
                // operator, proving both channels would carry these lines.
                let control = player.entity().run_command(
                    game,
                    "/gamemode creative",
                    PermissionLevel::from_level(2),
                );
                assert!(control);
                assert_eq!(player.game_mode(game), Some(GameMode::Creative));
                let control_chat: Vec<_> = game.guest_packets[before..]
                    .iter()
                    .filter_map(|packet| match packet {
                        C::SystemChat(chat) if !chat.overlay => {
                            Some(horizon_client::component::name_text(&chat.content).plain())
                        }
                        _ => None,
                    })
                    .collect();
                assert_eq!(control_chat, ["Set own game mode to Creative Mode"]);
                let peer_control = system_chats(&receivers[1]);
                assert!(
                    peer_control
                        .iter()
                        .any(|(overlay, key, _)| !overlay && key == "chat.type.admin"),
                    "non-silent control must broadcast chat.type.admin to the peer operator: {peer_control:?}"
                );
                let _ = system_chats(&receivers[0]);

                // Back to Survival (also non-silent, drained away) so the
                // silent runs below start from the asserted state.
                assert!(player.entity().run_command(
                    game,
                    "/gamemode survival",
                    PermissionLevel::from_level(2),
                ));
                assert_eq!(player.game_mode(game), Some(GameMode::Survival));
                for rx in &receivers {
                    let _ = system_chats(rx);
                }
                before = game.guest_packets.len();

                // Refused at permission 0: fails silently without telling the player or ops.
                let denied = player.entity().run_command_silent(
                    game,
                    "/gamemode creative",
                    PermissionLevel::from_level(0),
                );
                assert!(!denied);
                assert_eq!(player.game_mode(game), Some(GameMode::Survival));

                // Executed at permission 2: changes game mode without telling the player or ops.
                let ok = player.entity().run_command_silent(
                    game,
                    "/gamemode creative",
                    PermissionLevel::from_level(2),
                );
                assert!(ok);
                assert_eq!(player.game_mode(game), Some(GameMode::Creative));

                // Neither the player's guest_packets nor either guest's sender received SystemChat.
                let acting_chat: Vec<_> = game.guest_packets[before..]
                    .iter()
                    .filter(|packet| matches!(packet, C::SystemChat(chat) if !chat.overlay))
                    .collect();
                assert!(
                    acting_chat.is_empty(),
                    "silent player command must not send SystemChat to acting player"
                );
                for rx in &receivers {
                    let chats = system_chats(rx);
                    assert!(
                        chats.iter().all(|(overlay, _, _)| *overlay),
                        "silent player command must not broadcast feedback: {chats:?}"
                    );
                }
                let outer = game.chat_capture.take().unwrap();
                assert_eq!(outer.len(), 1);
                assert_eq!(outer[0].plain(), "outer command");
            })
            .unwrap();
            assert_eq!(player.game_mode(game), Some(GameMode::Creative));
        });
    }
}

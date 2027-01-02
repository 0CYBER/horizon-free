//! Control commands leave the client as a player's own input does: in the tick's order, with a
//! yaw that never wraps, and chat only once the server has heard the keys come up.
use super::*;
use crate::game::{Mapping, Screen, event_loop::NoEventLoop};
use std::sync::mpsc::{Receiver, channel};

/// Every packet sent, with its body.
type Log = Arc<Mutex<Vec<(String, Vec<u8>)>>>;

struct Recorder(Log);
#[mod_api::__subscriptions]
impl Hooks for Recorder {
    fn client_packet_send_body(
        &self,
        _: &dyn mod_api::ClientHost,
        e: &mut mod_api::ClientPacketSendBodyEvent<'_>,
    ) {
        let sent = (e.packet.id.to_string(), e.body.clone());
        self.0.lock().unwrap().push(sent);
    }
}

fn with_playing_game(test: impl FnOnce(&mut Game<'_>, &Log)) {
    with_playing_game_and(Vec::new(), test);
}

fn with_playing_game_and(mut mods: Vec<mod_api::ModEntry>, test: impl FnOnce(&mut Game<'_>, &Log)) {
    let log = Log::default();
    mods.push(mod_api::ModEntry::new(
        "recorder",
        Box::new(Recorder(log.clone())),
    ));
    mod_platform::testing::with_mods(mods.into(), || {
        with_interaction_game(true, |game| {
            let _phase = mod_api::__private::PhaseOwner::scope(mod_api::__private::ModPhase::World);
            game.set_mode_id(0);
            game.title = None;
            game.screen = Screen::Playing;
            game.remote.as_mut().unwrap().loaded_sent = true;
            tick(game);
            log.lock().unwrap().clear();
            test(game, &log);
        })
    });
}

fn command(game: &mut Game<'_>, line: &str) -> Receiver<String> {
    let (reply, answer) = channel();
    if let Some(value) = game.control_command(line, &reply, &NoEventLoop).unwrap() {
        reply.send(value.to_string()).unwrap();
    }
    answer
}

/// One frame of the event loop: the client tick, then the agent's work.
fn tick(game: &mut Game<'_>) {
    game.tick_remote().unwrap();
    game.advance_agent();
}

fn position_of(sent: &[(String, Vec<u8>)], wanted: impl Fn(&str) -> bool) -> usize {
    sent.iter()
        .position(|(id, _)| wanted(id))
        .unwrap_or_else(|| panic!("not sent: {sent:?}"))
}

/// `Minecraft.tick`: `handleKeybinds` drops before `LocalPlayer.sendChanges` moves, so no
/// `PlayerAction` follows a tick's movement.
#[test]
#[ignore = "daily"]
fn control_drop_is_sent_by_the_tick_before_its_movement() {
    with_playing_game(|game, log| {
        game.inventory[game.selected] = Some(ItemStack::new("minecraft:stone", 5));
        let answer = command(game, "drop all");
        let early = log.lock().unwrap().clone();
        assert!(
            early.iter().all(|(id, _)| id != "minecraft:player_action"),
            "sent between ticks: {early:?}"
        );
        assert!(answer.try_recv().is_err(), "answered before the drop");
        tick(game);
        let sent = log.lock().unwrap().clone();
        let drop = position_of(&sent, |id| id == "minecraft:player_action");
        let moved = position_of(&sent, |id| id.starts_with("minecraft:move_player_"));
        assert!(drop < moved, "{sent:?}");
        // DROP_ALL_ITEMS, the fifth of `ServerboundPlayerActionPacket.Action`.
        assert_eq!(sent[drop].1[0], 4);
        let reply: serde_json::Value = serde_json::from_str(&answer.try_recv().unwrap()).unwrap();
        assert_eq!(reply["dropped_from"]["count"], 5);
        assert!(reply["held"].is_null(), "{reply}");
    });
}

/// `Entity.turn` only ever adds to `yRot`: facing a direction turns the shortest way from where
/// the player looks, however many turns it has made.
#[test]
#[ignore = "daily"]
fn control_looks_keep_the_yaw_continuous_across_turns() {
    with_playing_game(|game, _| {
        command(game, "look 0 0");
        let mut expected = 0.0_f32;
        for asked in [90, 180, -90, 0, 90, 180, -90, 0] {
            command(game, &format!("look {asked} 0"));
            expected += 90.0;
            assert!((game.yaw - expected).abs() < 1e-3, "{asked}: {}", game.yaw);
        }
        // +X is yaw -90, a quarter turn back from two full turns.
        let [x, y, z] = game.eye_position().unwrap();
        command(game, &format!("look-at {} {y} {z}", x + 5.0));
        assert!((game.yaw - 630.0).abs() < 1e-3, "{}", game.yaw);
        let (reply, _answer) = channel();
        assert!(
            game.control_command("look NaN 0", &reply, &NoEventLoop)
                .is_err()
        );
        assert!((game.yaw - 630.0).abs() < 1e-3, "{}", game.yaw);
    });
}

/// A player opens the chat to send: `KeyMapping.releaseAll`, a tick tells the server the keys are
/// up, then the line goes, and closing the chat holds the keys still down again. A walk waits
/// for the chat and goes on.
#[test]
#[ignore = "daily"]
fn control_chat_waits_for_the_server_to_hear_the_keys_released() {
    with_playing_game(|game, log| {
        let stone = game.pack.assets.registry.default_state("minecraft:stone");
        for x in 0..16 {
            for z in 0..16 {
                game.world.set(x, 63, z, stone.unwrap()).unwrap();
            }
        }
        command(game, "key w down");
        tick(game);
        let first = command(game, "command help");
        let second = command(game, "chat hello");
        let mut replies = 0;
        for _ in 0..10 {
            tick(game);
            replies += usize::from(first.try_recv().is_ok());
            replies += usize::from(second.try_recv().is_ok());
        }
        assert_eq!(replies, 2);
        let sent = log.lock().unwrap().clone();
        // `ServerboundPlayerInputPacket`'s flags at each chat packet, and at the end.
        let mut input = 0;
        let mut lines = Vec::new();
        for (id, body) in &sent {
            match id.as_str() {
                "minecraft:player_input" => input = body[0],
                "minecraft:chat_command" | "minecraft:chat_command_signed" => {
                    lines.push(("command", input));
                }
                "minecraft:chat" => lines.push(("chat", input)),
                _ => {}
            }
        }
        assert_eq!(lines, [("command", 0), ("chat", 0)], "{sent:?}");
        // `InputQuirks.RESTORE_KEY_STATE_AFTER_MOUSE_GRAB`: not on macOS.
        let restored = u8::from(!cfg!(target_os = "macos"));
        assert_eq!(input, restored, "forward is held again: {sent:?}");
        assert!(game.screen == Screen::Playing);

        command(game, "key w up");
        tick(game);
        log.lock().unwrap().clear();
        let walk = command(game, "goto 0.5 64 14.5");
        tick(game);
        tick(game);
        let said = command(game, "chat on my way");
        let mut arrived = None;
        for _ in 0..200 {
            tick(game);
            arrived = arrived.or_else(|| walk.try_recv().ok());
        }
        assert!(said.try_recv().is_ok());
        let arrived: serde_json::Value = serde_json::from_str(&arrived.unwrap()).unwrap();
        assert_eq!(arrived["arrived"], true, "{arrived}");
        let sent = log.lock().unwrap().clone();
        let chat = position_of(&sent, |id| id == "minecraft:chat");
        let input = sent[..chat]
            .iter()
            .rfind(|(id, _)| id == "minecraft:player_input");
        // Forward (the walk), then nothing, then the chat.
        assert_eq!(input.map(|(_, body)| body[0]), Some(0), "{sent:?}");
        assert!(
            sent[..chat]
                .iter()
                .any(|(id, body)| id == "minecraft:player_input" && body[0] == 1),
            "{sent:?}"
        );
    });
}

/// `key_mapping_pre` is asked for agent control's keys and buttons as for the window's, with or
/// without an agent's own session, and a press it cancels is not held. A release is asked about
/// while the mapping is still down.
#[test]
#[ignore = "daily"]
fn control_keys_and_buttons_ask_the_mods_first() {
    struct NoSneaking(Arc<Mutex<Vec<String>>>);
    #[mod_api::__subscriptions]
    impl Hooks for NoSneaking {
        fn key_mapping_pre(
            &self,
            host: &mut dyn mod_api::ClientHost,
            event: &mut mod_api::KeyMappingPreEvent,
        ) -> Flow {
            let down = host.mapping(event.mapping).unwrap().is_some_and(|m| m.down);
            let heard = match (event.pressed, down) {
                (true, _) => "pressed",
                (false, true) => "released",
                (false, false) => "released, was not down",
            };
            let heard = format!("{} {heard}", event.mapping);
            self.0.lock().unwrap().push(heard);
            if event.mapping == "key.sneak" {
                return Flow::Cancel;
            }
            Flow::Continue
        }
    }

    let heard = Arc::new(Mutex::new(Vec::new()));
    let mods = vec![mod_api::ModEntry::new(
        "sneak",
        Box::new(NoSneaking(heard.clone())),
    )];
    with_playing_game_and(mods, |game, _| {
        for session in [None, Some(crate::game::launch_options::AgentMode::Rendered)] {
            game.options.agent_session = session;
            // `MouseHandler.onButton`: the press that grabs the mouse is no click.
            game.capture(true);
            heard.lock().unwrap().clear();
            for line in ["key space tap", "key shift down", "key w down"] {
                command(game, line);
            }
            assert!(!game.keys.held(Mapping::Sneak), "cancelled");
            assert!(game.keys.held(Mapping::Forward));
            for line in ["key w up", "key shift up", "mouse right click"] {
                command(game, line);
            }
            game.settings.keys.set("key.use", "key.keyboard.k");
            command(game, "key k tap");
            game.settings.keys.set("key.use", "key.mouse.right");
            assert_eq!(
                *heard.lock().unwrap(),
                [
                    "key.jump pressed",
                    "key.jump released",
                    "key.sneak pressed",
                    "key.forward pressed",
                    "key.forward released",
                    "key.sneak released, was not down",
                    "key.use pressed",
                    "key.use released",
                    "key.use pressed",
                    "key.use released",
                ],
                "{session:?}"
            );
        }
    });
}

/// Lost isolated requests cannot send chat or discard items on a later client tick.
#[test]
#[ignore = "daily"]
fn isolated_control_disconnect_abandons_queued_input() {
    use std::sync::atomic::{AtomicBool, Ordering};

    with_playing_game(|game, log| {
        game.options.agent_session = Some(crate::game::launch_options::AgentMode::Rendered);
        game.inventory[game.selected] = Some(ItemStack::new("minecraft:stone", 5));
        let cancelled = Arc::new(AtomicBool::new(false));
        for line in ["drop all", "chat unsent"] {
            let (reply, _) = channel();
            assert!(
                game.control_command_with_cancel(line, &reply, &cancelled, &NoEventLoop)
                    .unwrap()
                    .is_none()
            );
        }
        assert!(game.screen == Screen::Chat);
        cancelled.store(true, Ordering::Relaxed);
        for _ in 0..3 {
            tick(game);
        }
        assert!(game.screen == Screen::Playing);
        assert!(
            log.lock()
                .unwrap()
                .iter()
                .all(|(id, _)| id != "minecraft:player_action" && id != "minecraft:chat")
        );
        assert_eq!(game.inventory[game.selected].as_ref().unwrap().count, 5);

        // A new connection can still act. The reply identifies its original input,
        // even if another input arrives before the tick that performs the drop.
        game.settings.extras.repro_keys = true;
        game.note_socket_line("drop all");
        let dropped = command(game, "drop all");
        let seq = game.input_trace.events();
        game.note_socket_line("key w down");
        command(game, "key w down");
        assert!(game.input_trace.events() > seq);
        tick(game);
        let reply: serde_json::Value = serde_json::from_str(&dropped.try_recv().unwrap()).unwrap();
        assert_eq!(reply["action"]["input_seq"], seq);
        assert_eq!(reply["dropped_from"]["count"], 5);
        assert!(reply["held"].is_null());
    });
}

/// `stop` before the tick leaves nothing to happen later.
#[test]
#[ignore = "daily"]
fn control_stop_takes_back_a_waiting_drop_and_chat() {
    with_playing_game(|game, log| {
        game.inventory[game.selected] = Some(ItemStack::new("minecraft:stone", 5));
        let dropped = command(game, "drop all");
        let said = command(game, "chat hello");
        assert!(game.screen == Screen::Chat);
        command(game, "stop");
        assert!(game.screen == Screen::Playing);
        for answer in [dropped, said] {
            assert!(answer.try_recv().unwrap().contains("cancelled by stop"));
        }
        for _ in 0..3 {
            tick(game);
        }
        let sent = log.lock().unwrap().clone();
        assert!(
            sent.iter()
                .all(|(id, _)| id != "minecraft:player_action" && id != "minecraft:chat"),
            "{sent:?}"
        );
        assert_eq!(game.inventory[game.selected].as_ref().unwrap().count, 5);
    });
}

/// A line queued behind a screen that closes before the next tick still waits for the keys to
/// be released.
#[test]
#[ignore = "daily"]
fn control_chat_opens_after_the_screen_it_waited_behind_closes() {
    with_playing_game(|game, log| {
        command(game, "key w down");
        tick(game);
        game.set_screen(Screen::Inventory);
        let said = command(game, "chat hello");
        game.set_screen(Screen::Playing);
        game.capture(true);
        for _ in 0..5 {
            tick(game);
        }
        assert!(said.try_recv().is_ok());
        let sent = log.lock().unwrap().clone();
        let chat = position_of(&sent, |id| id == "minecraft:chat");
        let input = sent[..chat]
            .iter()
            .rfind(|(id, _)| id == "minecraft:player_input");
        assert_eq!(input.map(|(_, body)| body[0]), Some(0), "{sent:?}");
    });
}

/// A server's menu is also clicked by slot id on a headless client: the click is predicted
/// and sent as a `ContainerClick` even though no renderer can measure the slot's pixels.
#[test]
#[ignore = "daily"]
fn control_click_slot_on_a_server_needs_no_renderer() {
    with_playing_game(|game, log| {
        assert!(game.renderer.is_none());
        game.screen = Screen::Inventory;
        game.inventory[30] = Some(ItemStack::new("minecraft:stone", 5));
        let answer = command(game, "click-slot 30");
        let reply: serde_json::Value = serde_json::from_str(&answer.try_recv().unwrap()).unwrap();
        assert_eq!(reply["ok"], true);
        let sent = log.lock().unwrap().clone();
        assert!(
            sent.iter().any(|(id, _)| id == "minecraft:container_click"),
            "no ContainerClick sent: {sent:?}"
        );
        assert_eq!(
            game.carried.as_ref().map(|s| (&*s.item, s.count)),
            Some(("minecraft:stone", 5))
        );
        assert!(game.inventory[30].is_none());
    });
}

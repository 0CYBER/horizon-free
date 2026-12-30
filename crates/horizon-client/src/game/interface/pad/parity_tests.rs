//! A controller action does what its keyboard key does, on a real `Game` without a window.
//! What needs a renderer (inventory slots, screenshots) is covered by tools/pad_parity_e2e.py.

use super::super::{Audio, Game, Options, Progress, Screen, Settings, load_resources};
use horizon_client::actions::Action;
use horizon_client::command::args::GameMode;
use horizon_client::gamepad::{Button, PadState};
use horizon_client::held::Source;
use horizon_client::motion::PlayerMotion;
use horizon_core::geometry::Vec3;
use winit::event::MouseButton;
use winit::keyboard::KeyCode;

/// A game at play with no world: input reaches the mappings, as in `Screen::Playing`.
use crate::game::execution_role::ExecutionRole;

pub(super) fn playing(test: impl FnOnce(&mut Game)) {
    let root = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
    let settings = Settings::default();
    let loaded = load_resources(
        horizon_assets::resource_source::ResourceRoot::directory(root.clone()),
        Vec::new(),
        None,
        &root,
        &settings,
        std::time::Instant::now(),
        false,
        ExecutionRole::IntegratedServer,
        &Progress::new(),
        &mut |_, _| unreachable!("no menu handoff"),
    )
    .unwrap();
    let mut options = Options::parse(std::iter::empty()).unwrap().unwrap();
    options.resources = root.clone();
    options.execution_role = crate::game::execution_role::ExecutionRole::IntegratedServer;
    let mut game = Game::new(
        &loaded.resources,
        loaded.pack,
        loaded.gui.unwrap(),
        options,
        settings,
        Audio::silent(&horizon_assets::resource_source::ResourceSource::directory(
            root.to_path_buf(),
        )),
        None,
    )
    .unwrap();
    game.title = None;
    game.screen = Screen::Playing;
    test(&mut game);
}

/// No window loop runs in these gameplay input tests.
struct NoEventLoop;

impl crate::game::event_loop::EventLoopCtl for NoEventLoop {
    fn exit(&self) {
        unreachable!("a gameplay pad press does not exit the event loop");
    }

    fn set_control_flow(&self, _: winit::event_loop::ControlFlow) {
        unreachable!("a gameplay pad press does not change the event loop");
    }
}

/// Hold `button` through the real press dispatcher, including its action ownership.
pub(super) fn pad_press(game: &mut Game, button: Button, action: &str) {
    assert!(
        game.settings
            .controller
            .actions_of(button)
            .contains(&action)
    );
    game.pad.virtual_input = true;
    let mut state = PadState::default();
    // A trigger is held by how far it's pulled, not by a button bit.
    match button {
        Button::LeftTrigger => state.triggers[0] = 1.0,
        Button::RightTrigger => state.triggers[1] = 1.0,
        _ => state.set(button, true),
    }
    game.pad.edges.update(&state, 0.4);
    game.pad_button(&NoEventLoop, button, true).unwrap();
}

/// Release the sole held test button through the same dispatcher as its press.
fn pad_release(game: &mut Game, button: Button) {
    game.pad.edges.update(&PadState::default(), 0.4);
    game.pad_button(&NoEventLoop, button, false).unwrap();
}

#[test]
#[ignore = "daily"]
fn a_keyboard_release_keeps_the_sneak_the_pad_went_on_to_hold() {
    playing(|game| {
        // Hold mode: toggling, the pad's press would flip it.
        game.settings.controller.toggle_sneak = false;
        let shift = KeyCode::ShiftLeft;
        game.mapped_key(shift, true, false, shift, Source::Keyboard)
            .unwrap();
        pad_press(game, Button::RightStick, "key.sneak");
        game.mapped_key(shift, false, false, shift, Source::Keyboard)
            .unwrap();
        assert!(game.keys.held(Action::Sneak), "R3 is still down");
    });
}

#[test]
#[ignore = "daily"]
fn a_touch_jump_reaches_one_movement_tick_even_if_the_finger_lifted() {
    playing(|game| {
        let jump = |game: &mut Game, down| {
            game.pad_action_from("key.jump", down, Source::Touch)
                .unwrap();
        };
        jump(game, true);
        jump(game, false);
        assert!(game.jump_for_tick(true));
        assert!(!game.jump_for_tick(true));

        jump(game, true);
        assert!(game.jump_for_tick(true));
        assert!(game.jump_for_tick(true));
        jump(game, false);
        assert!(!game.jump_for_tick(true));

        jump(game, true);
        jump(game, false);
        assert!(!game.jump_for_tick(false));
        assert!(!game.jump_for_tick(true));

        jump(game, true);
        jump(game, false);
        game.set_screen(Screen::Paused);
        game.set_screen(Screen::Playing);
        assert!(!game.jump_for_tick(true));

        jump(game, true);
        jump(game, false);
        game.touch_yield();
        assert!(!game.jump_for_tick(true));
    });
}

#[test]
#[ignore = "daily"]
fn a_touch_sneak_tap_lets_go_with_the_pads_toggle_sneak_on() {
    playing(|game| {
        // Toggle Sneak is the controller's setting: a touch tap holds
        // sneak while the finger is down and lets go with it.
        game.settings.controller.toggle_sneak = true;
        game.settings.toggle_crouch = false;
        for _ in 0..2 {
            game.pad_action_from("key.sneak", true, Source::Touch)
                .unwrap();
            assert!(game.keys.held(Action::Sneak), "the finger is down");
            game.pad_action_from("key.sneak", false, Source::Touch)
                .unwrap();
            assert!(
                !game.keys.held(Action::Sneak),
                "Shift is free once the finger lifts"
            );
        }
    });
}

#[test]
#[ignore = "daily"]
fn mixed_input_keeps_the_stick_and_jump_while_aiming_only_in_play() {
    playing(|game| {
        game.focused = true;
        let mut held = PadState {
            left: [0.0, 1.0],
            ..PadState::default()
        };
        held.set(Button::South, true);
        game.pad.feed = Some(held);
        game.poll_pads(&NoEventLoop);
        assert!(game.pad_move().is_some() && game.keys.held(Action::Jump));
        // The mouse discards the first move after capture.
        game.play_mouse_motion(&NoEventLoop, 0.0, 0.0);
        game.play_mouse_motion(&NoEventLoop, 3.0, 0.0);
        game.poll_pads(&NoEventLoop);
        assert!(game.pad_move().is_none());
        assert!(!game.keys.held(Action::Jump));

        game.pad.feed = Some(PadState::default());
        game.poll_pads(&NoEventLoop);
        game.settings.controller.mixed_input = true;
        game.pad.feed = Some(held);
        game.poll_pads(&NoEventLoop);
        let motion = |x| winit::event::WindowEvent::CursorMoved {
            device_id: winit::event::DeviceId::dummy(),
            position: winit::dpi::PhysicalPosition::new(x, 15.0),
        };
        // A window can report both the new cursor position and raw mouse deltas.
        game.key_focus_mouse(&NoEventLoop, &motion(2.0));
        game.play_mouse_motion(&NoEventLoop, 8.0, -4.0);
        game.poll_pads(&NoEventLoop);
        assert_eq!(game.mouse.accumulated(), (11.0, -4.0));
        assert!(game.mapping("key.forward").unwrap().unwrap().down);
        assert!(game.keys.held(Action::Jump));

        game.screen = Screen::Paused;
        game.key_focus_mouse(&NoEventLoop, &motion(4.0));
        assert!(!game.keys.held(Action::Jump));
    });
}

#[test]
#[ignore = "daily"]
fn keyboard_handoff_keeps_what_the_pad_holds() {
    playing(|game| {
        game.mapped_key(KeyCode::KeyW, true, false, KeyCode::KeyW, Source::Keyboard)
            .unwrap();
        pad_press(game, Button::South, "key.jump");
        assert!(game.keys.held(Action::Jump) && game.keys.held(Action::Forward));
        // Splitscreen: keyboard and mouse move to another player.
        game.release_keyboard_mouse();
        assert!(!game.keys.held(Action::Forward), "the keyboard's walk ends");
        assert!(
            game.keys.held(Action::Jump),
            "the pad still holds jump; only the keyboard and mouse left"
        );
    });
}

/// Start is the menu key only while nothing is bound to it: a player who maps Start to an
/// action gets that action in play, not the menu screen.
#[test]
#[ignore = "daily"]
fn a_remapped_start_runs_its_action_in_play() {
    playing(|game| {
        game.settings
            .controller
            .bind("key.jump", Some(Button::Start));
        pad_press(game, Button::Start, "key.jump");
        assert!(
            game.keys.held(Action::Jump),
            "Start runs the action bound to it"
        );
        assert_eq!(game.screen, Screen::Playing, "the menu did not open");
        pad_release(game, Button::Start);
        assert!(!game.keys.held(Action::Jump), "the release ends the action");
    });
}

#[test]
#[ignore = "daily"]
fn pad_smooth_camera_binding_toggles_the_cinematic_camera() {
    playing(|game| {
        game.settings
            .controller
            .bind("key.smoothCamera", Some(Button::Select));
        assert!(!game.smooth_camera);
        game.pad_action("key.smoothCamera", true).unwrap();
        assert!(game.smooth_camera, "as its key does in play");
    });
}

/// A player at the origin: the wheel's gates ask for one.
fn with_player(game: &mut Game) {
    game.player = Some(PlayerMotion::new(game.motion, Vec3::ZERO).unwrap());
}

#[test]
#[ignore = "daily"]
fn bumpers_step_the_hotbar_where_the_wheel_does() {
    playing(|game| {
        game.selected = 8;
        game.pad_action("pad.hotbarNext", true).unwrap();
        assert_eq!(game.selected, 8, "no player, no hotbar");
        with_player(game);
        game.pad_action("pad.hotbarNext", true).unwrap();
        assert_eq!(game.selected, 0, "wraps past the last slot");
        game.pad_action("pad.hotbarPrevious", true).unwrap();
        assert_eq!(game.selected, 8, "and back");
        game.pad_action("pad.hotbarNext", false).unwrap();
        assert_eq!(game.selected, 8, "a release does nothing");
        game.screen = Screen::Paused;
        game.pad_action("pad.hotbarNext", true).unwrap();
        assert_eq!(game.selected, 8, "a screen keeps the wheel from the hotbar");
    });
}

#[test]
#[ignore = "daily"]
fn a_spectators_bumpers_set_the_flying_speed_as_the_wheel_does() {
    playing(|game| {
        with_player(game);
        game.mode = GameMode::Spectator;
        game.selected = 3;
        let speed = game.player.as_ref().unwrap().flying_speed;
        game.pad_action("pad.hotbarPrevious", true).unwrap();
        // One wheel notch up: `MouseHandler.onScroll` adds 0.005.
        let after = game.player.as_ref().unwrap().flying_speed;
        assert!((after - speed - 0.005).abs() < 1e-6, "{speed} -> {after}");
        assert_eq!(game.selected, 3, "a spectator's hotbar doesn't step");
    });
}

#[test]
#[ignore = "daily"]
fn readers_of_the_movement_keys_see_the_stick() {
    playing(|game| {
        game.focused = true;
        assert!(!game.mapping("key.forward").unwrap().unwrap().down);
        // Up and to the left, on a diagonal: two keys, as a keyboard would hold.
        game.pad.state.left = [-0.7, 0.7];
        assert!(game.mapping("key.forward").unwrap().unwrap().down);
        assert!(game.mapping("key.left").unwrap().unwrap().down);
        assert!(!game.mapping("key.back").unwrap().unwrap().down);
        assert!(!game.mapping("key.right").unwrap().unwrap().down);
        assert!(
            !game.mapping("key.jump").unwrap().unwrap().down,
            "the stick holds only the movement keys"
        );
        // A screen takes the stick away.
        game.screen = Screen::Paused;
        assert!(!game.mapping("key.forward").unwrap().unwrap().down);
    });
}

#[test]
#[ignore = "daily"]
fn pad_number_actions_select_the_hotbar_as_their_keys_do() {
    playing(|game| {
        with_player(game);
        game.settings
            .controller
            .bind("key.hotbar.3", Some(Button::DPadUp));
        // This tests the one-shot number action, not all actions sharing D-pad up
        // (the default chat binding would open a screen before the number action).
        game.pad_action("key.hotbar.3", true).unwrap();
        game.select_queued_hotbar();
        assert_eq!(game.selected, 2);
        game.release_tick_targets();

        // Physical hotbar presses drain in ascending slot order (0..9), at most once per slot per
        // tick even when `select_queued_hotbar` is called multiple times (before drop/swap/pick).
        game.key_pressed(KeyCode::Digit7, KeyCode::Digit7).unwrap();
        game.key_pressed(KeyCode::Digit2, KeyCode::Digit2).unwrap();
        game.key_pressed(KeyCode::Digit2, KeyCode::Digit2).unwrap();
        game.key_pressed(KeyCode::Digit5, KeyCode::Digit5).unwrap();
        game.select_queued_hotbar();
        assert_eq!(game.selected, 6);
        // Second drain in the same tick must not consume the repeated Digit2 press.
        game.select_queued_hotbar();
        assert_eq!(game.selected, 6);
        assert_eq!(game.hand_input.hotbar.physical.count(1), 1);
        game.release_tick_targets();
        // Next tick consumes the retained repeat of Digit2.
        game.select_queued_hotbar();
        assert_eq!(game.selected, 1);
        assert!(game.hand_input.hotbar.physical.is_empty());
        game.release_tick_targets();

        // Arrival order across sources: a mod click queued first does not override a physical
        // press queued after it (the slot a queued drop in the same tick then uses), and a
        // physical press queued first does not override a later mod click.
        use mod_api::prelude::ClientInputClientHost;
        assert_eq!(
            ClientInputClientHost::click_mapping(game, "key.hotbar.3"),
            Ok(())
        );
        game.key_pressed(KeyCode::Digit8, KeyCode::Digit8).unwrap();
        game.key_pressed(KeyCode::KeyQ, KeyCode::KeyQ).unwrap();
        assert_eq!(game.selected, 7);
        game.key_pressed(KeyCode::Digit4, KeyCode::Digit4).unwrap();
        game.select_queued_hotbar();
        assert_eq!(game.selected, 7);
        game.release_tick_targets();
        game.select_queued_hotbar();
        assert_eq!(game.selected, 3);
        game.release_tick_targets();
        game.key_pressed(KeyCode::Digit2, KeyCode::Digit2).unwrap();
        assert_eq!(
            ClientInputClientHost::click_mapping(game, "key.hotbar.8"),
            Ok(())
        );
        game.select_queued_hotbar();
        assert_eq!(game.selected, 7);
        game.release_tick_targets();
    });
}

#[test]
#[ignore = "daily"]
fn a_held_pad_toolbar_action_counts_as_the_toolbar_key() {
    playing(|game| {
        game.settings
            .controller
            .bind("key.saveToolbarActivator", Some(Button::DPadUp));
        assert!(!game.mapped_key_down("key.saveToolbarActivator"));
        pad_press(game, Button::DPadUp, "key.saveToolbarActivator");
        assert!(game.mapped_key_down("key.saveToolbarActivator"));
        assert!(!game.mapped_key_down("key.loadToolbarActivator"));
    });
}

#[test]
#[ignore = "daily"]
fn the_pads_attack_and_use_reach_what_the_mouse_tells_mods() {
    playing(|game| {
        assert_eq!(game.native_clicks(), (0, 0));
        pad_press(game, Button::RightTrigger, "key.attack");
        assert!(game.mapping("key.attack").unwrap().unwrap().down);
        assert_eq!(game.native_clicks(), (1, 0));
        pad_release(game, Button::RightTrigger);
        assert!(!game.mapping("key.attack").unwrap().unwrap().down);
        pad_press(game, Button::LeftTrigger, "key.use");
        assert!(game.mapping("key.use").unwrap().unwrap().down);
        assert_eq!(game.native_clicks(), (1, 1));
    });
}

#[test]
#[ignore = "daily"]
fn the_mouse_letting_go_leaves_what_the_pad_holds_and_back() {
    playing(|game| {
        game.mouse_mapping(MouseButton::Left, true, Source::Keyboard)
            .unwrap();
        pad_press(game, Button::RightTrigger, "key.attack");
        game.mouse_mapping(MouseButton::Left, false, Source::Keyboard)
            .unwrap();
        assert!(game.left, "the pad still holds the attack");
        // The pad let go, so its edges are no longer held either.
        pad_release(game, Button::RightTrigger);
        assert!(!game.left);

        // The other way round: the mouse button is physically down.
        game.physical_buttons.insert(MouseButton::Right);
        game.mouse_mapping(MouseButton::Right, true, Source::Keyboard)
            .unwrap();
        pad_press(game, Button::LeftTrigger, "key.use");
        pad_release(game, Button::LeftTrigger);
        assert!(game.right, "the mouse still holds the use");
        game.physical_buttons.remove(&MouseButton::Right);
        game.mouse_mapping(MouseButton::Right, false, Source::Keyboard)
            .unwrap();
        assert!(!game.right);
    });
}

#[test]
#[ignore = "daily"]
fn a_release_from_a_screen_can_not_strand_the_pads_attack() {
    playing(|game| {
        // The mouse went down in play, and came up where the mappings didn't hear it.
        game.mouse_mapping(MouseButton::Left, true, Source::Keyboard)
            .unwrap();
        game.left = false;
        pad_press(game, Button::RightTrigger, "key.attack");
        assert!(game.left);
        pad_release(game, Button::RightTrigger);
        assert!(!game.left, "nothing is physically held");
    });
}

#[test]
#[ignore = "daily"]
fn keyboard_handoff_keeps_the_attack_the_pad_holds() {
    playing(|game| {
        pad_press(game, Button::RightTrigger, "key.attack");
        game.release_keyboard_mouse();
        assert!(game.left);
    });
}

#[test]
#[ignore = "daily"]
fn the_next_pad_does_not_go_on_with_what_the_last_one_held() {
    playing(|game| {
        let mut held = PadState::default();
        held.set(Button::South, true);
        pad_press(game, Button::South, "key.jump");
        assert!(game.keys.held(Action::Jump));
        // Another pad takes over with its own A down (`Pads::feed_from`).
        game.pad.menu.drop_held();
        game.pad_source_lost(&NoEventLoop);
        assert!(
            !game.keys.held(Action::Jump),
            "the pad that held jump is gone"
        );
        assert!(
            game.pad.edges.update(&held, 0.4).is_empty(),
            "the new pad's A is no press until it comes up"
        );
        game.pad.edges.update(&PadState::default(), 0.4);
        assert_eq!(game.pad.edges.update(&held, 0.4), [(Button::South, true)]);
    });
}

/// Splitscreen, turned on, leaves P1 the pad only if it plays with it.
#[test]
#[ignore = "daily"]
fn the_last_press_while_playing_says_whether_the_pad_plays() {
    use super::Played;
    const PAD: Played<super::PadId> = Played::Pad(None);
    const KEYS: Played<super::PadId> = Played::KeyboardMouse;
    playing(|game| {
        let tap = |game: &mut Game| {
            game.pad.inject_button(Button::South, true);
            game.poll_pads(&NoEventLoop);
            game.pad.inject_button(Button::South, false);
            game.poll_pads(&NoEventLoop);
        };
        let w = KeyCode::KeyW;
        let click = |game: &mut Game| {
            for down in [true, false] {
                game.mouse_mapping(MouseButton::Left, down, Source::Keyboard)
                    .unwrap();
            }
        };
        assert_eq!(game.pad.played, KEYS, "untouched");
        tap(game);
        assert_eq!(game.pad.played, PAD);

        // Held since before the pad's press, W only repeats.
        game.mapped_key_event(w, true, false).unwrap();
        assert_eq!(game.pad.played, KEYS);
        tap(game);
        game.mapped_key_event(w, true, true).unwrap();
        assert_eq!(game.pad.played, PAD);
        click(game);
        assert_eq!(game.pad.played, KEYS, "the mouse too");
        // The pad's held drop repeats its key.
        let q = KeyCode::KeyQ;
        game.mapped_key(q, true, true, q, Source::Pad).unwrap();
        assert_eq!(game.pad.played, KEYS);

        // In a menu neither says anything.
        game.screen = Screen::Paused;
        tap(game);
        assert_eq!(game.pad.played, KEYS);
        game.pad.played = PAD;
        game.mapped_key_event(w, true, false).unwrap();
        assert_eq!(game.pad.played, PAD);
    });
}

#[test]
fn the_pad_that_plays_is_not_the_last_one_touched() {
    use super::Played;
    let mut played = Played::Pad(Some(1));
    played.gone(2);
    assert_eq!(played.pad(), Some(1), "another one going says nothing");
    played.gone(1);
    assert_eq!(played.pad(), None, "its id may be another's now");
    assert_eq!(Played::<usize>::KeyboardMouse.pad(), None);
}

#[test]
#[ignore = "daily"]
fn mouse_clicks_leave_both_gameplay_sticks_live() {
    use winit::event::{DeviceId, ElementState, WindowEvent};

    playing(|game| {
        game.player = Some(PlayerMotion::new(game.motion, Vec3::ZERO).unwrap());
        game.focused = true;
        game.settings.controller.mixed_input = true;
        game.captured = true;
        game.pad.feed = Some(PadState {
            left: [0.0, 1.0],
            right: [1.0, 0.0],
            ..Default::default()
        });
        game.poll_pads(&NoEventLoop);
        for button in [MouseButton::Left, MouseButton::Right] {
            for state in [ElementState::Pressed, ElementState::Released] {
                game.handle_window_event_inner(
                    &NoEventLoop,
                    WindowEvent::MouseInput {
                        device_id: DeviceId::dummy(),
                        button,
                        state,
                    },
                );
                game.poll_pads(&NoEventLoop);
                let yaw = game.yaw;
                game.input_look(0.02);
                assert_ne!(game.yaw, yaw, "{button:?} {state:?} stopped looking");
                assert_eq!(
                    game.input_move(),
                    Some([0.0, 1.0]),
                    "{button:?} {state:?} stopped walking"
                );
                assert_eq!(
                    if button == MouseButton::Left {
                        game.left
                    } else {
                        game.right
                    },
                    state.is_pressed()
                );
            }
        }
    });
}

#[test]
#[ignore = "daily"]
fn inventory_pointer_handoff_keeps_the_sticks_independent() {
    use winit::event::{DeviceId, WindowEvent};

    playing(|game| {
        game.focused = true;
        game.settings.controller.mixed_input = true;
        let tilt = |game: &mut Game<'_>, left, right| {
            game.pad.feed = Some(PadState {
                left,
                right,
                ..Default::default()
            });
            game.poll_pads(&NoEventLoop);
        };
        let up = [0.0, 1.0];
        let right = [1.0, 0.0];
        let rest = [0.0; 2];
        tilt(game, up, up);
        game.screen = Screen::Inventory;
        tilt(game, up, up);
        game.handle_window_event_inner(
            &NoEventLoop,
            WindowEvent::CursorMoved {
                device_id: DeviceId::dummy(),
                position: winit::dpi::PhysicalPosition::new(12.0, 16.0),
            },
        );
        tilt(game, right, up);
        assert_eq!(
            game.pad.state.left, right,
            "the mouse stranded the inventory pointer"
        );
        assert_eq!(game.pad.state.right, rest, "a held look scrolled");
        game.screen = Screen::Playing;
        tilt(game, right, right);
        assert_eq!(game.input_move(), None, "the old pointer tilt walked");
        assert_eq!(game.pad.state.right, right, "the new look was lost");
        tilt(game, up, right);
        assert_eq!(game.input_move(), Some(up));
    });
}

#[test]
#[ignore = "daily"]
fn overlapping_trigger_and_mouse_attack_once_until_both_release() {
    use crate::game::input_trace::InputOrigin;
    use winit::event::{DeviceId, ElementState, WindowEvent};
    use winit::window::WindowId;

    playing(|game| {
        game.options.headless = true;
        game.focused = true;
        game.settings.controller.mixed_input = true;
        game.captured = true;
        let mut clicks = [0, 0];
        for (slot, button) in [MouseButton::Left, MouseButton::Right]
            .into_iter()
            .enumerate()
        {
            let held = |game: &Game<'_>| [game.left, game.right][slot];
            let mouse = |game: &mut Game<'_>, state| {
                game.handle_window_event(
                    &NoEventLoop,
                    WindowId::dummy(),
                    WindowEvent::MouseInput {
                        device_id: DeviceId::dummy(),
                        state,
                        button,
                    },
                    InputOrigin::User,
                );
            };
            let trigger = |game: &mut Game<'_>, value| {
                let mut triggers = [0.0; 2];
                // RT attacks and LT uses.
                triggers[1 - slot] = value;
                game.pad.feed = Some(PadState {
                    triggers,
                    ..Default::default()
                });
                game.poll_pads(&NoEventLoop);
            };
            for toggle in [false, true] {
                game.settings.toggle_attack = toggle;
                game.settings.toggle_use = toggle;
                for press_mouse_first in [false, true] {
                    for release_mouse_first in [false, true] {
                        let expected = !toggle || !held(game);
                        if press_mouse_first {
                            mouse(game, ElementState::Pressed);
                            trigger(game, 1.0);
                        } else {
                            trigger(game, 1.0);
                            mouse(game, ElementState::Pressed);
                        }
                        assert_eq!(game.hand_input.attack.take_tick(), u32::from(slot == 0));
                        assert_eq!(game.hand_input.use_item.take_tick(), u32::from(slot == 1));
                        clicks[slot] += 1;
                        assert_eq!(game.native_clicks(), (clicks[0], clicks[1]));
                        assert_eq!(held(game), expected);

                        game.ticks += 1;
                        if release_mouse_first {
                            mouse(game, ElementState::Released);
                            assert!(!game.physical_buttons.contains(&button));
                            assert_eq!(held(game), expected);
                            trigger(game, 0.0);
                        } else {
                            trigger(game, 0.0);
                            assert!(game.physical_buttons.contains(&button));
                            assert_eq!(held(game), expected);
                            mouse(game, ElementState::Released);
                        }
                        assert_eq!(held(game), toggle && expected);
                    }
                }
            }
        }
    });
}

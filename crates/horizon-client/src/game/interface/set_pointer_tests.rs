//! `ClientHost::set_pointer`, vanilla's `GLFW.glfwSetCursorPos` from a screen (Create's
//! `ValueSettingsScreen.setCursor`), through the window's own event path.
use super::{Game, Screen};
use crate::game::native_client_screens::client_screen_tests::{logged_in, menu_type};
use crate::game::{
    event_loop::EventLoopCtl, input_trace::InputOrigin, native_entity_refs::tests::with_client_game,
};
use horizon_protocol::packets::play::{self, Clientbound as C};
use mod_api::{
    ClientHost, Flow, Hooks, ModEntry, ScreenInitPostEvent, ScreenMouseButtonPressedPreEvent,
    ScreenMouseScrolledPreEvent, ScreenPointerMotionEvent, ScreenRenderPostEvent,
};
use std::sync::{Arc, Mutex};
use winit::{
    dpi::{PhysicalPosition, PhysicalSize},
    event::{DeviceId, ElementState, MouseButton, MouseScrollDelta, TouchPhase, WindowEvent},
    event_loop::{ControlFlow, EventLoop},
    window::Window,
};

/// A window whose GUI scale vanilla's `Window.calculateScale` takes up to 4: 1280 / 5 is under
/// 320 wide.
const SIZE: [u32; 2] = [1280, 960];

pub(super) fn hidden_window(size: [u32; 2]) -> (EventLoop<()>, Arc<Window>) {
    let mut builder = EventLoop::builder();
    #[cfg(target_os = "linux")]
    {
        use winit::platform::x11::EventLoopBuilderExtX11;
        builder.with_x11().with_any_thread(true);
    }
    #[cfg(windows)]
    {
        use winit::platform::windows::EventLoopBuilderExtWindows;
        builder.with_any_thread(true);
    }
    let event_loop = builder.build().unwrap();
    #[allow(deprecated)]
    let window = Arc::new(
        event_loop
            .create_window(
                Window::default_attributes()
                    .with_visible(false)
                    .with_inner_size(PhysicalSize::new(size[0], size[1])),
            )
            .unwrap(),
    );
    (event_loop, window)
}

#[derive(Default)]
struct Trace {
    /// Where the wheel's hook moves the pointer, if anywhere.
    target: Option<[f32; 2]>,
    /// What `set_pointer` answered, and what `cursor` read just after.
    moved: Vec<(bool, [f32; 2])>,
    /// `screen.mouse` of each press.
    pressed: Vec<[f32; 2]>,
}

struct Probe(Arc<Mutex<Trace>>);

#[mod_api::__subscriptions]
impl Hooks for Probe {
    fn screen_mouse_scrolled_pre(
        &self,
        host: &dyn ClientHost,
        _: &mut ScreenMouseScrolledPreEvent<'_>,
    ) -> Flow {
        let mut trace = self.0.lock().unwrap();
        if let Some(at) = trace.target {
            let moved = host.set_pointer(at);
            trace.moved.push((moved, host.cursor()));
        }
        Flow::Cancel
    }

    fn screen_mouse_button_pressed_pre(
        &self,
        _: &dyn ClientHost,
        event: &mut ScreenMouseButtonPressedPreEvent<'_>,
    ) -> Flow {
        self.0.lock().unwrap().pressed.push(event.screen.mouse);
        Flow::Cancel
    }
}

struct TestLoop;
impl EventLoopCtl for TestLoop {
    fn exit(&self) {
        panic!("moving the pointer must not close the window");
    }

    fn set_control_flow(&self, _: ControlFlow) {}
}

fn send(game: &mut Game<'_>, event: WindowEvent) {
    let id = game.window.as_ref().unwrap().id();
    game.handle_window_event(&TestLoop, id, event, InputOrigin::Agent);
    assert!(game.error.is_none());
}

/// The pointer's moves the game made itself, in window pixels, from `input-log --origin game`.
fn game_moves(game: &Game<'_>) -> Vec<[f64; 2]> {
    let log = game
        .input_trace
        .command(&["input-log", "--origin", "game"])
        .unwrap()
        .unwrap();
    log["events"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|event| event["kind"] == "cursor")
        .map(|event| [event["x"].as_f64().unwrap(), event["y"].as_f64().unwrap()])
        .collect()
}

/// A screen's `set_pointer` moves the pointer as `glfwSetCursorPos` does: to the GUI position
/// times the GUI scale in window pixels, at each scale (vanilla's `Window.calculateScale` for a
/// 1280 by 960 window: GUI Scale 1 is 1, 3 is 3, Auto and 6 are 4), and the next press over the
/// screen is there, as `MouseHandler.onPress` reads the position its cursor callback set. It is
/// refused with no screen, with the pointer grabbed and for a position that is not finite. Until
/// the move is made the screens still hear the pointer where it was, as `MouseHandler.xpos` until
/// its callback; a screen that replaced the screen gets it, and going back to the world before it
/// cancels it, even with a screen open again by then.
#[test]
#[ignore = "daily"]
fn a_screen_moves_the_pointer_at_every_gui_scale() {
    let trace = Arc::new(Mutex::new(Trace::default()));
    let mods = vec![ModEntry::new(
        "pointer-probe",
        Box::new(Probe(trace.clone())),
    )]
    .into();
    mod_platform::testing::with_mods(mods, || {
        with_client_game(|game| {
            let (_event_loop, window) = hidden_window(SIZE);
            game.options.offscreen = true;
            game.renderer = Some(game.new_renderer(window.clone()).unwrap());
            game.window = Some(window);
            // The input log is kept for repro bundles: what `horizon-ctl input-log` reads.
            game.settings.extras.repro_keys = true;
            game.title = None;
            game.screen = Screen::Options;

            let target = [101.0, 57.5];
            for (requested, scale) in [(1, 1.0), (3, 3.0), (0, 4.0), (6, 4.0)] {
                game.settings.gui_scale = requested;
                assert_eq!(game.gui_batch().unwrap().scale, scale);
                send(
                    game,
                    WindowEvent::CursorMoved {
                        device_id: DeviceId::dummy(),
                        position: PhysicalPosition::new(8.0, 8.0),
                    },
                );
                trace.lock().unwrap().target = Some(target);
                send(
                    game,
                    WindowEvent::MouseWheel {
                        device_id: DeviceId::dummy(),
                        delta: MouseScrollDelta::LineDelta(0.0, 1.0),
                        phase: TouchPhase::Moved,
                    },
                );
                let moved = std::mem::take(&mut trace.lock().unwrap().moved);
                assert_eq!(moved, [(true, target)], "scale {scale}");
                send(
                    game,
                    WindowEvent::MouseInput {
                        device_id: DeviceId::dummy(),
                        state: ElementState::Pressed,
                        button: MouseButton::Left,
                    },
                );
                send(
                    game,
                    WindowEvent::MouseInput {
                        device_id: DeviceId::dummy(),
                        state: ElementState::Released,
                        button: MouseButton::Left,
                    },
                );
                let pressed = std::mem::take(&mut trace.lock().unwrap().pressed);
                // `MouseHandler.getScaledXPos`: over the GUI's size, which a window the scale
                // does not divide rounds up.
                let heard: [f32; 2] = std::array::from_fn(|i| {
                    let size = SIZE[i] as f32;
                    target[i] * scale * (size / scale).ceil() / size
                });
                let [[x, y]] = pressed[..] else {
                    panic!("scale {scale}: one press, not {pressed:?}")
                };
                assert!(
                    (x - heard[0]).abs() < 1.0e-3 && (y - heard[1]).abs() < 1.0e-3,
                    "scale {scale}: {pressed:?}, not {heard:?}"
                );
                assert_eq!(
                    game_moves(game).last(),
                    Some(&[101.0 * f64::from(scale), 57.5 * f64::from(scale)]),
                    "scale {scale}"
                );
            }

            let host = |game: &Game<'_>, at: [f32; 2]| (game as &dyn ClientHost).set_pointer(at);
            assert!(!host(game, [f32::NAN, 1.0]));
            // `capture` refuses to grab for a screen that keeps the pointer free, as this one does.
            game.captured = true;
            assert!(!host(game, [10.0, 10.0]), "the pointer is grabbed");
            game.captured = false;
            let moves = game_moves(game).len();
            let was = game.screen_mouse();
            assert!(host(game, [10.0, 10.0]));
            assert_eq!(game.cursor(), [10.0, 10.0]);
            assert_eq!(
                game.screen_mouse(),
                was,
                "the screens hear the move when it is made"
            );
            // The next event of the window, whatever it is, hears of the move first.
            let next_event = |game: &mut Game<'_>| {
                send(
                    game,
                    WindowEvent::ModifiersChanged(winit::event::Modifiers::from(
                        winit::keyboard::ModifiersState::empty(),
                    )),
                )
            };
            // Another screen replaced the screen: it gets the move, as vanilla's free pointer
            // stays where `glfwSetCursorPos` put it from screen to screen.
            game.apply_screen_with_mod_book(Screen::Paused, None);
            next_event(game);
            assert_eq!(game_moves(game).len(), moves + 1, "the next screen gets it");
            assert_eq!(game.screen_mouse(), [10.0, 10.0]);
            // Back to the world before the move: it is gone, even with a screen open again by
            // the time it would be made (the world grabbed the pointer in between).
            let moves = game_moves(game).len();
            assert!(host(game, [30.0, 20.0]));
            game.apply_screen_with_mod_book(Screen::Playing, None);
            game.apply_screen_with_mod_book(Screen::Paused, None);
            next_event(game);
            assert_eq!(game_moves(game).len(), moves, "back to the world first");
            assert_eq!(game.screen_mouse(), [10.0, 10.0]);
            assert!(host(game, [10.0, 10.0]));
            game.screen = Screen::Playing;
            next_event(game);
            assert_eq!(game_moves(game).len(), moves, "the screen closed first");
            assert!(!host(game, [10.0, 10.0]), "no screen is open");
        });
    });
}

/// A mod keeping the pointer from menu to menu: it moves it from `screen_init_post`.
struct Keeper(Arc<Mutex<Vec<String>>>);

#[mod_api::__subscriptions]
impl Hooks for Keeper {
    fn screen_init_post(&self, host: &dyn ClientHost, event: &mut ScreenInitPostEvent<'_>) {
        if event.screen.menu.is_some() {
            let moved = host.set_pointer([70.0, 45.0]);
            self.0.lock().unwrap().push(format!("init {moved}"));
        }
    }

    fn screen_render_post(&self, _: &dyn ClientHost, event: &mut ScreenRenderPostEvent<'_>) {
        if event.screen.menu.is_some() {
            let [x, y] = event.screen.mouse;
            self.0.lock().unwrap().push(format!("drawn {x} {y}"));
        }
    }

    fn screen_pointer_motion(&self, _: &dyn ClientHost, event: &mut ScreenPointerMotionEvent<'_>) {
        if event.screen.menu.is_some() {
            let [x, y] = event.screen.mouse;
            self.0.lock().unwrap().push(format!("moved {x} {y}"));
        }
    }
}

/// Every menu the server opens is a new screen with its own `screen_init_post`, also one of the
/// type already open, replaced or closed and opened before a frame; and a move asked for there
/// shows in that menu's first frame, the move itself still made afterwards with its events.
#[test]
#[ignore = "daily"]
fn a_reopened_menu_is_first_drawn_with_the_pointer_where_a_mod_put_it() {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let mods = vec![ModEntry::new("keeper", Box::new(Keeper(seen.clone())))].into();
    mod_platform::testing::with_mods(mods, || {
        with_client_game(|game| {
            let _reader = logged_in(game);
            game.remote.as_mut().unwrap().level_load.finish();
            let (_event_loop, window) = hidden_window(SIZE);
            game.options.offscreen = true;
            game.renderer = Some(game.new_renderer(window.clone()).unwrap());
            game.window = Some(window);
            game.title = None;
            let menu = menu_type("minecraft:generic_9x3");
            let open = |game: &mut Game<'_>, container: i32| {
                game.handle_packet(C::OpenScreen(play::OpenScreen {
                    container,
                    menu,
                    title: horizon_core::nbt::Tag::String("Chest".into()),
                }))
                .unwrap();
            };
            let frame = |game: &mut Game<'_>| {
                game.render_with(|_, _| Ok(true)).unwrap();
                std::mem::take(&mut *seen.lock().unwrap())
            };
            let centre_away = |game: &mut Game<'_>| {
                send(
                    game,
                    WindowEvent::CursorMoved {
                        device_id: DeviceId::dummy(),
                        position: PhysicalPosition::new(8.0, 8.0),
                    },
                );
            };
            let first = ["init true", "drawn 70 45"];
            open(game, 1);
            assert_eq!(frame(game), first);
            // Replaced by a menu of the same type.
            centre_away(game);
            seen.lock().unwrap().clear();
            open(game, 2);
            assert_eq!(frame(game), first);
            // Closed and opened again before a frame.
            game.handle_packet(C::ContainerClose(play::ContainerClose { container: 2 }))
                .unwrap();
            open(game, 3);
            assert_eq!(frame(game), first);
            // A workstation's menu takes another path through the packet's handler.
            let anvil = menu_type("minecraft:anvil");
            for container in [4, 5] {
                centre_away(game);
                seen.lock().unwrap().clear();
                game.handle_packet(C::OpenScreen(play::OpenScreen {
                    container,
                    menu: anvil,
                    title: horizon_core::nbt::Tag::String("Anvil".into()),
                }))
                .unwrap();
                assert_eq!(frame(game), first);
            }
            // The frame's end put the pointer back: the move is made by the next event.
            assert_eq!(game.screen_mouse()[0].round(), 2.0);
            seen.lock().unwrap().clear();
            send(
                game,
                WindowEvent::ModifiersChanged(winit::event::Modifiers::from(
                    winit::keyboard::ModifiersState::empty(),
                )),
            );
            assert_eq!(game.screen_mouse(), [70.0, 45.0]);
            assert_eq!(*seen.lock().unwrap(), ["moved 70 45"]);
        });
    });
}

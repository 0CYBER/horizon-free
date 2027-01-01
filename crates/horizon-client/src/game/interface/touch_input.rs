//! ios: touch controls, from Raymon82777's iOS port (https://github.com/Raymon82777/horizon, `ios-main`).
//! Fingers on the screen
//! drive the game through the same paths a controller does: the left stick (`pad_move_axes`),
//! the view turn (`input_look`) and the bound actions (`pad_action`), so every mapping and
//! rule the pad follows holds for touch too. Out of play (title, menus, inventories) a finger is
//! the mouse: it moves the pointer and holds the left button.
//!
//! In play, with the upstream touch layout (`horizon_client_ui::touch::layout`, crosshair scheme):
//! a finger on the joystick's side (the left, or the right for left-handed players) is a joystick
//! from where it lands; anywhere else it drags the view, a quick tap there uses (places, opens)
//! and a still hold attacks (mines). The layout's buttons jump, sneak (a toggle), sprint, attack, use, open the inventory, chat, pause
//! and switch the camera; a tap on the hotbar selects that slot.
//!
//! Over the inventory (survival's, a container's, creative's) two buttons sit in the top right
//! corner: one closes it, as Escape does, and one brings up the keyboard, whose keys then act as a
//! hardware keyboard's (a search box, JEI's R and U, the hotbar's numbers). The keyboard goes
//! away with the inventory.
//!
//! State lives in a thread-local (the game runs on the main thread) so the upstream `Game`
//! struct stays untouched.
#![cfg(target_os = "ios")]

use super::*;
use horizon_client_ui::touch::{self, aim, holds::Holds, layout};
use layout::Control;
use std::cell::RefCell;
use winit::dpi::PhysicalPosition;
use winit::event::{Touch, TouchPhase};

/// How far from the edge on the joystick's side a finger may land to start it (fraction of the
/// width).
const JOYSTICK_AREA: f32 = 0.4;
/// A tap on the world: shorter than this, and moving less than [`STILL`].
const TAP: Duration = Duration::from_millis(250);
/// A finger held this long on the world without moving starts attacking.
const HOLD: Duration = Duration::from_millis(350);
/// How far a finger may drift (fraction of the height) and still count as still.
const STILL: f32 = 0.025;

/// Actions the game reads once a tick, not by their presses: a tap shorter than a tick holds
/// them until the next one.
const READ_EACH_TICK: [&str; 2] = ["key.jump", "key.sprint"];

/// One finger and what it does.
#[derive(Clone, Copy)]
enum Role {
    /// Out of play: the mouse pointer. The left button goes down once the finger moves (a
    /// drag) or lifts (a tap), so a second finger landing first can make it a scroll instead.
    Pointer { start: [f32; 2], pressed: bool },
    /// Out of play: two fingers dragging scroll what's under them, as a mouse wheel.
    Scroll,
    /// The joystick, from where the finger landed (pixels).
    Joystick { origin: [f32; 2] },
    /// Turning the view; a tap uses, a still hold attacks.
    Look {
        start: Instant,
        last: [f32; 2],
        drift: f32,
        attacking: bool,
    },
    /// A held layout button.
    Button(Control),
    /// A finger on one of the inventory's buttons; it acts when lifted over it.
    MenuButton(MenuButton),
    /// Swallowed (a hotbar tap, a second pointer finger).
    Ignored,
}

#[derive(Default)]
struct State {
    /// Set once a finger touches the screen: until then nothing draws or acts.
    seen: bool,
    fingers: Vec<(u64, Role, [f32; 2])>,
    settings: Option<layout::Settings>,
    sneaking: bool,
    /// Bound actions the touch controls hold (`input_holds`).
    held: Holds,
    /// The tick each of [`READ_EACH_TICK`] was last pressed in: a release in the same one waits
    /// for the next (`Holds::release_later`).
    pressed_at: [Option<u64>; READ_EACH_TICK.len()],
    /// The scrolling fingers' midpoint last time (pixels).
    scroll_from: Option<[f32; 2]>,
    /// The keyboard button brought the keyboard up, with no text box asking for it: it goes when
    /// the inventory does.
    keyboard_shown: bool,
    /// A pointer tap the next frame has yet to place, and whether the last one landed on a text
    /// box (`touch_cursor`).
    tapped: bool,
    tapped_text: bool,
}

/// The buttons over the inventory, right to left from the top right corner.
#[derive(Clone, Copy, PartialEq, Eq)]
enum MenuButton {
    Close,
    Keyboard,
}

impl MenuButton {
    const ALL: [MenuButton; 2] = [MenuButton::Close, MenuButton::Keyboard];

    /// Its centre and radius on a `size` screen (pixels): a row along the top edge, below the
    /// Dynamic Island in portrait.
    fn place(self, size: [f32; 2]) -> ([f32; 2], f32) {
        let radius = size[0].min(size[1]) * 0.055;
        let gap = radius * 0.5;
        let top = if size[1] > size[0] {
            size[1] * 0.085
        } else {
            gap
        };
        let index = MenuButton::ALL.iter().position(|b| *b == self).unwrap_or(0) as f32;
        let x = size[0] - gap - radius - index * (2.0 * radius + gap);
        ([x, top + radius], radius)
    }

    fn at(at: [f32; 2], size: [f32; 2]) -> Option<MenuButton> {
        MenuButton::ALL.into_iter().find(|b| {
            let (c, r) = b.place(size);
            (at[0] - c[0]).hypot(at[1] - c[1]) <= r * 1.15
        })
    }
}

/// The touch layout the launcher's editor writes (`horizon_client_ui::touch::layout::Settings`
/// as JSON): one for every instance, in the app's Documents. The game runs in the instance's
/// folder (`--game-dir`), so the path isn't relative to it.
fn layout_file() -> std::path::PathBuf {
    match std::env::var_os("HOME") {
        Some(home) => std::path::Path::new(&home).join("Documents/touch-controls.json"),
        None => "touch-controls.json".into(),
    }
}

thread_local! {
    static STATE: RefCell<State> = RefCell::new(State::default());
}

fn with<T>(f: impl FnOnce(&mut State) -> T) -> T {
    STATE.with(|s| {
        let mut s = s.borrow_mut();
        if s.settings.is_none() {
            s.settings = Some(layout::Settings::load(&layout_file()));
        }
        f(&mut s)
    })
}

/// Where `control` sits on a `size` screen. The layout is made for landscape (sizes are
/// fractions of the height); in portrait the sizes go by the short side so buttons stay the same
/// size, and the top row moves below the Dynamic Island.
fn placed(settings: &layout::Settings, control: Control, size: [f32; 2]) -> layout::Placement {
    let mut p = settings.placement(control);
    if size[1] > size[0] {
        p.size *= size[0] / size[1];
        p.center[1] = p.center[1].max(0.085);
    }
    p
}

/// What a layout button is bound to.
fn binding(control: Control) -> Option<&'static str> {
    Some(match control {
        Control::Jump => "key.jump",
        Control::Sneak => "key.sneak",
        Control::Sprint => "key.sprint",
        Control::Attack => "key.attack",
        Control::Use => "key.use",
        Control::Inventory => "key.inventory",
        Control::Chat => "key.chat",
        Control::Pause => "pause",
        Control::Perspective => "key.togglePerspective",
        Control::Shield => "key.use",
        Control::Offhand => "key.swapOffhand",
        Control::Move | Control::Settings | Control::Debug => return None,
    })
}

/// Whether `control` is on the screen in the player's layout.
pub(super) fn control_visible(control: Control) -> bool {
    with(|s| s.settings.as_ref().is_some_and(|s| s.visible(control)))
}

/// Keeps the title screens' corner texts off the screen's round corners: at the edge of what iOS
/// calls safe.
pub(super) fn inset_title(window: &winit::window::Window) {
    use winit::platform::ios::WindowExtIOS;
    let whole = window.outer_size().width.max(1);
    // Sideways, iOS keeps both sides equally clear.
    let side = whole.saturating_sub(window.safe_area_size().width) as f32 / 2.0;
    horizon_client::title::set_side_inset(side / whole as f32);
}

impl Game<'_> {
    fn touch_surface(&self) -> Option<[f32; 2]> {
        let r = self.renderer.as_ref()?;
        Some([r.config.width as f32, r.config.height as f32])
    }

    fn touch_playing(&self) -> bool {
        self.title.is_none()
            && self.screen == Screen::Playing
            && !self.screen_over_playing()
            && self.player.is_some()
    }

    /// A press flips sneaking and its release does nothing, by the controller's option or
    /// vanilla's. Otherwise sneaking is held, and the Sneak button holds it from tap to tap.
    fn touch_sneak_toggles(&self) -> bool {
        self.settings.controller.toggle_sneak || self.settings.toggle_crouch
    }

    /// The inventory is open (survival's, a container's or creative's), with nothing over it:
    /// its Close and Keyboard buttons show.
    fn touch_menu_buttons(&self) -> bool {
        self.title.is_none()
            && self.player.is_some()
            && matches!(self.screen, Screen::Inventory | Screen::Creative)
            && !self.prompt_open()
            && !self.pad.in_use
    }

    /// The mouse cursor a frame's widgets asked for: after a tap, the I-beam says the finger was
    /// on a text box.
    pub(super) fn touch_cursor(&self, wanted: horizon_client::widgets::Cursor) {
        with(|s| {
            if std::mem::take(&mut s.tapped) {
                s.tapped_text = wanted == horizon_client::widgets::Cursor::Ibeam;
            }
        });
    }

    /// Whether the system keyboard may come up for the text box that has the focus. Title
    /// screens focus one as they open (Create New World's name), and the keyboard would cover
    /// their buttons, so there it waits for a tap on a box, and a tap elsewhere puts it away.
    pub(super) fn touch_wants_keyboard(&self) -> bool {
        self.title.is_none() || with(|s| s.tapped_text)
    }

    fn touch_menu_button(&mut self, button: MenuButton) {
        match button {
            MenuButton::Close => {
                if let Err(e) = self.pad_back() {
                    log::warn!("Horizon: touch close: {e}");
                }
            }
            MenuButton::Keyboard => {
                if let Some(window) = &self.window {
                    window.set_ime_allowed(true);
                    with(|s| s.keyboard_shown = true);
                }
            }
        }
    }

    fn touch_act(&mut self, action: &'static str, down: bool) {
        if let Some(i) = READ_EACH_TICK.iter().position(|a| *a == action) {
            let tick = self.ticks;
            if down {
                self.touch_settle(action);
                with(|s| s.pressed_at[i] = Some(tick));
            } else if self.touch_playing() && with(|s| s.pressed_at[i] == Some(tick)) {
                with(|s| s.held.release_later(action));
                return;
            }
        }
        self.touch_hold(action, down);
    }

    /// The releases that waited for a tick, once it has run or play has stopped.
    fn touch_late_releases(&mut self) {
        for (i, action) in READ_EACH_TICK.into_iter().enumerate() {
            let over = !self.touch_playing() || with(|s| s.pressed_at[i] != Some(self.ticks));
            if over {
                self.touch_settle(action);
            }
        }
    }

    fn touch_settle(&mut self, action: &'static str) {
        if with(|s| s.held.settle(action)) {
            self.touch_apply(action, false);
        }
    }

    /// Lets go of everything the fingers do, as a scripted run starts.
    fn touch_let_go(&mut self) {
        let held = with(|s| {
            s.fingers.clear();
            s.scroll_from = None;
            s.sneaking = false;
            s.held.clear()
        });
        for action in held {
            self.touch_apply(action, false);
        }
    }

    fn touch_hold(&mut self, action: &'static str, down: bool) {
        let changes = with(|s| {
            if down {
                s.held.press(action)
            } else {
                s.held.release(action)
            }
        });
        if changes {
            self.touch_apply(action, down);
        }
    }

    fn touch_apply(&mut self, action: &'static str, down: bool) {
        // A finger doesn't let go of what a controller's button still holds.
        if !down && self.pad.holds_action(action) {
            return;
        }
        let result = if action == "pause" {
            if down { self.pad_back() } else { Ok(()) }
        } else {
            self.pad_action(action, down)
        };
        if let Err(e) = result {
            log::warn!("Horizon: touch {action}: {e}");
        }
    }

    /// The pointer at `at` (surface pixels), as the window's mouse would move it.
    fn touch_pointer(&mut self, event_loop: &dyn EventLoopCtl, at: [f32; 2], press: Option<bool>) {
        let Some(id) = self.window.as_ref().map(|w| w.id()) else {
            return;
        };
        let device_id = winit::event::DeviceId::dummy();
        let position = PhysicalPosition::new(f64::from(at[0]), f64::from(at[1]));
        let origin = input_trace::InputOrigin::User;
        self.handle_window_event(
            event_loop,
            id,
            WindowEvent::CursorMoved {
                device_id,
                position,
            },
            origin,
        );
        if let Some(down) = press {
            let state = if down {
                ElementState::Pressed
            } else {
                ElementState::Released
            };
            self.handle_window_event(
                event_loop,
                id,
                WindowEvent::MouseInput {
                    device_id,
                    state,
                    button: MouseButton::Left,
                },
                origin,
            );
        }
    }

    /// A mouse wheel turn of `dy` pixels (positive: up), the pointer at `at`.
    fn touch_wheel(&mut self, event_loop: &dyn EventLoopCtl, at: [f32; 2], dy: f32) {
        let Some(id) = self.window.as_ref().map(|w| w.id()) else {
            return;
        };
        self.touch_pointer(event_loop, at, None);
        self.handle_window_event(
            event_loop,
            id,
            WindowEvent::MouseWheel {
                device_id: winit::event::DeviceId::dummy(),
                delta: winit::event::MouseScrollDelta::PixelDelta(PhysicalPosition::new(
                    0.0,
                    f64::from(dy),
                )),
                phase: TouchPhase::Moved,
            },
            input_trace::InputOrigin::User,
        );
    }

    /// The scrolling fingers' midpoint.
    fn touch_scroll_mid() -> Option<[f32; 2]> {
        with(|s| {
            let points: Vec<[f32; 2]> = s
                .fingers
                .iter()
                .filter(|f| matches!(f.1, Role::Scroll))
                .map(|f| f.2)
                .collect();
            (!points.is_empty()).then(|| {
                let n = points.len() as f32;
                [
                    points.iter().map(|p| p[0]).sum::<f32>() / n,
                    points.iter().map(|p| p[1]).sum::<f32>() / n,
                ]
            })
        })
    }

    /// The layout button under `at` (surface pixels), if one shows there.
    fn touch_button_at(&self, at: [f32; 2], size: [f32; 2]) -> Option<Control> {
        let point = [at[0] / size[0], at[1] / size[1]];
        let aspect = size[0] / size[1];
        with(|s| {
            let settings = s.settings.as_ref()?;
            Control::ALL.into_iter().find(|c| {
                binding(*c).is_some()
                    && settings.visible(*c)
                    && layout::contains(placed(settings, *c, size).rect(aspect), point)
            })
        })
    }

    /// Whether a finger landing at `at` in play is on the joystick's side.
    fn touch_starts_joystick(&self, at: [f32; 2], size: [f32; 2]) -> bool {
        with(|s| {
            s.settings.as_ref().is_some_and(|settings| {
                layout::starts_joystick(
                    placed(settings, Control::Move, size),
                    size[0] / size[1],
                    JOYSTICK_AREA,
                    [at[0] / size[0], at[1] / size[1]],
                )
            })
        })
    }

    /// winit's `WindowEvent::Touch`.
    pub(super) fn touch_event(&mut self, event_loop: &dyn EventLoopCtl, touch: Touch) {
        let Some(size) = self.touch_surface() else {
            return;
        };
        let at = [touch.location.x as f32, touch.location.y as f32];
        self.last_input = Instant::now();
        match touch.phase {
            TouchPhase::Started => {
                // A finger takes over from a controller, as the mouse does.
                self.pad_yield_input(event_loop);
                self.touch_started(event_loop, touch.id, at, size)
            }
            TouchPhase::Moved => self.touch_moved(event_loop, touch.id, at, size),
            TouchPhase::Ended | TouchPhase::Cancelled => {
                self.touch_ended(event_loop, touch.id, at, touch.phase == TouchPhase::Ended)
            }
        }
    }

    fn touch_started(
        &mut self,
        event_loop: &dyn EventLoopCtl,
        id: u64,
        at: [f32; 2],
        size: [f32; 2],
    ) {
        let roles: Vec<Role> = with(|s| {
            s.seen = true;
            s.fingers.iter().map(|f| f.1).collect()
        });
        // The keyboard's Hide put it away while a text box still has focus: a tap brings it back.
        if self.ime_allowed
            && let Some(window) = &self.window
        {
            window.set_ime_allowed(true);
        }
        let role = if !self.touch_playing() {
            if self.touch_menu_buttons()
                && let Some(button) = MenuButton::at(at, size)
            {
                Role::MenuButton(button)
            } else if roles
                .iter()
                .any(|r| matches!(r, Role::Pointer { pressed: false, .. }))
            {
                // A second finger before the first did anything: the two scroll.
                with(|s| {
                    for f in &mut s.fingers {
                        if matches!(f.1, Role::Pointer { .. }) {
                            f.1 = Role::Scroll;
                        }
                    }
                });
                Role::Scroll
            } else if roles
                .iter()
                .any(|r| matches!(r, Role::Pointer { .. } | Role::Scroll))
            {
                Role::Ignored
            } else {
                self.touch_pointer(event_loop, at, None);
                Role::Pointer {
                    start: at,
                    pressed: false,
                }
            }
        } else {
            if !self.captured && self.focused {
                // Like a click into the window: play takes the pointer.
                self.capture(true);
            }
            let gui = HudBatch::new(
                [size[0] as u32, size[1] as u32],
                self.settings.gui_scale_inputs(),
            );
            let gui_point = [at[0] / gui.scale, at[1] / gui.scale];
            if let Some(control) = self.touch_button_at(at, size) {
                let action = binding(control).unwrap_or("");
                if control == Control::Sneak && self.touch_sneak_toggles() {
                    self.touch_act(action, true);
                    self.touch_act(action, false);
                } else if control == Control::Sneak {
                    let on = with(|s| {
                        s.sneaking = !s.sneaking;
                        s.sneaking
                    });
                    self.touch_act(action, on);
                } else {
                    self.touch_act(action, true);
                }
                Role::Button(control)
            } else if let Some(slot) = aim::hotbar_slot(gui.width, gui.height, gui_point) {
                let action = HOTBAR_ACTIONS[slot.min(8)];
                self.touch_act(action, true);
                self.touch_act(action, false);
                Role::Ignored
            } else if self.touch_starts_joystick(at, size)
                && !roles.iter().any(|r| matches!(r, Role::Joystick { .. }))
            {
                Role::Joystick { origin: at }
            } else if !roles.iter().any(|r| matches!(r, Role::Look { .. })) {
                Role::Look {
                    start: Instant::now(),
                    last: at,
                    drift: 0.0,
                    attacking: false,
                }
            } else {
                Role::Ignored
            }
        };
        with(|s| s.fingers.push((id, role, at)));
        if matches!(role, Role::Scroll) {
            let mid = Self::touch_scroll_mid();
            with(|s| s.scroll_from = mid);
        }
    }

    fn touch_moved(
        &mut self,
        event_loop: &dyn EventLoopCtl,
        id: u64,
        at: [f32; 2],
        size: [f32; 2],
    ) {
        let Some(role) = with(|s| {
            let finger = s.fingers.iter_mut().find(|f| f.0 == id)?;
            finger.2 = at;
            Some(finger.1)
        }) else {
            return;
        };
        match role {
            Role::Pointer {
                start,
                pressed: false,
            } => {
                if (at[0] - start[0]).hypot(at[1] - start[1]) / size[1] > STILL {
                    // A drag: the button goes down where the finger landed.
                    self.touch_pointer(event_loop, start, Some(true));
                    self.touch_pointer(event_loop, at, None);
                    with(|s| {
                        if let Some(f) = s.fingers.iter_mut().find(|f| f.0 == id) {
                            f.1 = Role::Pointer {
                                start,
                                pressed: true,
                            };
                        }
                    });
                }
            }
            Role::Pointer { pressed: true, .. } => self.touch_pointer(event_loop, at, None),
            Role::Scroll => {
                let (Some(mid), Some(from)) = (Self::touch_scroll_mid(), with(|s| s.scroll_from))
                else {
                    return;
                };
                with(|s| s.scroll_from = Some(mid));
                // Natural scrolling: the list follows the fingers.
                self.touch_wheel(event_loop, mid, mid[1] - from[1]);
            }
            Role::Look {
                start,
                last,
                drift,
                attacking,
            } => {
                let delta = [(at[0] - last[0]) / size[0], (at[1] - last[1]) / size[1]];
                let drift = drift + (at[0] - last[0]).hypot(at[1] - last[1]) / size[1];
                with(|s| {
                    if let Some(f) = s.fingers.iter_mut().find(|f| f.0 == id) {
                        f.1 = Role::Look {
                            start,
                            last: at,
                            drift,
                            attacking,
                        };
                    }
                });
                if self.touch_playing() {
                    let turn = with(|s| {
                        let settings = s.settings.as_ref().expect("touch settings");
                        aim::camera_delta(delta, size[0] as u32, size[1] as u32, settings)
                    });
                    self.look_turn(f64::from(turn[0] / 0.15), f64::from(turn[1] / 0.15));
                }
            }
            Role::Joystick { .. } | Role::Button(_) | Role::MenuButton(_) | Role::Ignored => {}
        }
    }

    fn touch_ended(&mut self, event_loop: &dyn EventLoopCtl, id: u64, at: [f32; 2], ended: bool) {
        let Some(role) = with(|s| {
            let i = s.fingers.iter().position(|f| f.0 == id)?;
            Some(s.fingers.remove(i).1)
        }) else {
            return;
        };
        match role {
            Role::Pointer {
                start,
                pressed: false,
            } => {
                // A tap: a click where the finger landed.
                if ended {
                    self.touch_pointer(event_loop, start, Some(true));
                    self.touch_pointer(event_loop, start, Some(false));
                    with(|s| s.tapped = true);
                }
            }
            Role::Pointer { pressed: true, .. } => self.touch_pointer(event_loop, at, Some(false)),
            Role::Scroll => {
                let mid = Self::touch_scroll_mid();
                with(|s| s.scroll_from = mid);
            }
            Role::Look {
                start,
                drift,
                attacking,
                ..
            } => {
                if attacking {
                    self.touch_act("key.attack", false);
                } else if ended && start.elapsed() < TAP && drift < STILL && self.touch_playing() {
                    self.touch_act("key.use", true);
                    self.touch_act("key.use", false);
                }
            }
            Role::MenuButton(button) => {
                if ended
                    && let Some(size) = self.touch_surface()
                    && MenuButton::at(at, size) == Some(button)
                {
                    self.touch_menu_button(button);
                }
            }
            Role::Button(Control::Sneak) => {}
            Role::Button(control) => {
                if let Some(action) = binding(control) {
                    self.touch_act(action, false);
                }
            }
            Role::Joystick { .. } | Role::Ignored => {}
        }
    }

    /// The joystick as a controller's left stick (right and up positive), while a finger holds it
    /// in play. The controller's dead zone and movement rules apply to it (`pad_move_for_tick`).
    pub(super) fn touch_axes(&self) -> Option<[f32; 2]> {
        if !self.touch_playing() {
            return None;
        }
        let size = self.touch_surface()?;
        with(|s| {
            let radius = placed(s.settings.as_ref()?, Control::Move, size).size / 2.0 * size[1];
            s.fingers.iter().find_map(|(_, role, at)| match role {
                Role::Joystick { origin } => {
                    let v = [(at[0] - origin[0]) / radius, (at[1] - origin[1]) / radius];
                    let k = 1.0 / v[0].hypot(v[1]).max(1.0);
                    Some([v[0] * k, -v[1] * k])
                }
                _ => None,
            })
        })
    }

    /// Whether the touch controls hold the bound action `mapping`.
    pub(super) fn touch_holds(&self, mapping: &str) -> bool {
        STATE.with(|s| s.borrow().held.contains(mapping))
    }

    /// Each frame: a finger held still on the world starts attacking.
    pub(super) fn touch_frame(&mut self) {
        // A scripted run takes no input from a person.
        if self.scripted_run() {
            self.touch_let_go();
            return;
        }
        self.touch_late_releases();
        if !self.touch_playing() {
            return;
        }
        let start_attack = with(|s| {
            let mut start = false;
            for f in &mut s.fingers {
                if let Role::Look {
                    start: began,
                    drift,
                    attacking,
                    ..
                } = &mut f.1
                    && !*attacking
                    && *drift < STILL
                    && began.elapsed() >= HOLD
                {
                    *attacking = true;
                    start = true;
                }
            }
            start
        });
        if start_attack {
            self.touch_act("key.attack", true);
        }
    }

    /// The touch controls over the HUD, in play, once a finger has touched the screen; over the
    /// inventory, its Close and Keyboard buttons.
    pub(super) fn draw_touch_over_hud(&self, batch: &mut HudBatch) {
        // The keyboard the button brought up goes with the inventory, unless a text box wants it.
        if !self.touch_menu_buttons()
            && !self.ime_allowed
            && with(|s| std::mem::take(&mut s.keyboard_shown))
            && let Some(window) = &self.window
        {
            window.set_ime_allowed(false);
        }
        if self.touch_menu_buttons() && with(|s| s.seen) {
            self.draw_touch_menu_buttons(batch);
            return;
        }
        // A controller playing hides them until a finger is back on the screen.
        if !self.touch_playing() || !with(|s| s.seen) || self.pad.in_use {
            return;
        }
        let Some(size) = self.touch_surface() else {
            return;
        };
        let atlas = &self.gui.atlas;
        let (w, h) = (batch.width, batch.height);
        let aspect = size[0] / size[1];
        let to_gui = |p: [f32; 2]| [p[0] / size[0] * w, p[1] / size[1] * h];
        let toggled = self
            .touch_sneak_toggles()
            .then(|| self.keys.held(horizon_client::actions::Action::Sneak));
        with(|s| {
            let Some(settings) = s.settings.as_ref() else {
                return;
            };
            let sneaking = toggled.unwrap_or(s.sneaking);
            let held: Vec<Control> = s
                .fingers
                .iter()
                .filter_map(|f| match f.1 {
                    Role::Button(c) => Some(c),
                    _ => None,
                })
                .collect();
            for control in Control::ALL {
                if binding(control).is_none() || !settings.visible(control) {
                    continue;
                }
                let p = placed(settings, control, size);
                let [x, y, bw, bh] = p.rect(aspect);
                let centre = [(x + bw / 2.0) * w, (y + bh / 2.0) * h];
                let radius = bh * h / 2.0;
                let lit = held.contains(&control) || (control == Control::Sneak && sneaking);
                let alpha = (p.opacity * if lit { 255.0 } else { 150.0 }) as u32;
                let fill = (alpha << 24) | if lit { 0x00_60_60_60 } else { 0x00_20_20_20 };
                batch.fill_disc(atlas, centre, radius, fill);
                // A label wider than its button shrinks to fit it.
                let label = touch::label(control, false, false);
                let tw = HudBatch::text_width(atlas, &label);
                let scale = (radius * 1.7 / tw).min(1.0);
                batch.text_styled_scaled(
                    atlas,
                    &horizon_client::text::Text::literal(label),
                    centre[0] - tw * scale / 2.0,
                    centre[1] - 4.0 * scale,
                    0xE0_FF_FF_FF,
                    true,
                    scale,
                );
            }
            // The joystick: where the finger landed, else its resting place.
            let move_p = placed(settings, Control::Move, size);
            let radius = move_p.size / 2.0 * h;
            let (base, knob) = s
                .fingers
                .iter()
                .find_map(|(_, role, at)| match role {
                    Role::Joystick { origin } => {
                        let (b, k) = (to_gui(*origin), to_gui(*at));
                        let d = [k[0] - b[0], k[1] - b[1]];
                        let l = d[0].hypot(d[1]).max(radius) / radius;
                        Some((b, [b[0] + d[0] / l, b[1] + d[1] / l]))
                    }
                    _ => None,
                })
                .unwrap_or_else(|| {
                    let c = [move_p.center[0] * w, move_p.center[1] * h];
                    (c, c)
                });
            batch.fill_disc(atlas, base, radius, 0x50_20_20_20);
            batch.fill_disc(atlas, knob, radius * 0.42, 0xA0_C0_C0_C0);
        });
    }
}

impl Game<'_> {
    /// The inventory's Close (an X) and Keyboard (a little keyboard) buttons.
    fn draw_touch_menu_buttons(&self, batch: &mut HudBatch) {
        let Some(size) = self.touch_surface() else {
            return;
        };
        let atlas = &self.gui.atlas;
        let k = batch.width / size[0];
        let held: Vec<MenuButton> = with(|s| {
            s.fingers
                .iter()
                .filter_map(|f| match f.1 {
                    Role::MenuButton(b) => Some(b),
                    _ => None,
                })
                .collect()
        });
        for button in MenuButton::ALL {
            let (centre, radius) = button.place(size);
            let (c, r) = ([centre[0] * k, centre[1] * k], radius * k);
            let fill = if held.contains(&button) {
                0xE0_60_60_60
            } else {
                0xB0_20_20_20
            };
            batch.fill_disc(atlas, c, r, fill);
            let ink = 0xF0_FF_FF_FF;
            match button {
                MenuButton::Close => {
                    // An X of small squares along both diagonals.
                    let half = r * 0.4;
                    let dot = (r * 0.16).max(1.0);
                    let steps = 7;
                    for i in 0..=steps {
                        let t = -half + 2.0 * half * i as f32 / steps as f32;
                        for (x, y) in [(c[0] + t, c[1] + t), (c[0] + t, c[1] - t)] {
                            batch.fill(atlas, x - dot / 2.0, y - dot / 2.0, dot, dot, ink);
                        }
                    }
                }
                MenuButton::Keyboard => {
                    // Three rows of keys, the last a space bar.
                    let (w, h) = (r * 1.1, r * 0.7);
                    let (x0, y0) = (c[0] - w / 2.0, c[1] - h / 2.0);
                    let key = w / 9.0;
                    for row in 0..2 {
                        for col in 0..4 {
                            let x = x0 + key * 0.5 + col as f32 * key * 2.2;
                            let y = y0 + row as f32 * h * 0.36;
                            batch.fill(atlas, x, y, key * 1.2, key, ink);
                        }
                    }
                    batch.fill(atlas, x0 + w * 0.22, y0 + h * 0.74, w * 0.56, key, ink);
                }
            }
        }
    }
}

const HOTBAR_ACTIONS: [&str; 9] = [
    "key.hotbar.1",
    "key.hotbar.2",
    "key.hotbar.3",
    "key.hotbar.4",
    "key.hotbar.5",
    "key.hotbar.6",
    "key.hotbar.7",
    "key.hotbar.8",
    "key.hotbar.9",
];

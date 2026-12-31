//! Controllers through gilrs (Horizon's own; docs/controllers.md): the
//! active pad's state each loop iteration, its button edges dispatched as
//! the vanilla key mappings they are bound to, the left stick as an analog
//! move vector and the right stick turning the view. `horizon-ctl pad`
//! injects a virtual pad on top of the real one.
use super::event_loop::EventLoopCtl;
use super::{Game, Screen};
use horizon_client::actions::Action;
use horizon_client::held::Source;
use horizon_client::{
    Result,
    controller_notice::{Notice, NoticeId, Priority},
    controller_ui::Device,
    flickstick::FlickStick,
    gamepad::{self, Button, Edges, GlyphOf, GlyphStyle, MenuJob, PadState, Route, Rumble},
    keymapping::SNEAK,
    pad_glyph::{Glyph, Glyphs},
};
use horizon_client_input::radial;
use serde_json::{Value, json};
use std::time::{Duration, Instant};
use winit::event::MouseButton;
use winit::keyboard::KeyCode;

/// Only answers from mods are validated here. Widen before measuring so even very large finite
/// axes keep their ratio instead of overflowing to infinity.
fn bounded_move_override(direction: [f32; 2]) -> Option<[f32; 2]> {
    let [left, forward] = direction.map(f64::from);
    if !left.is_finite() || !forward.is_finite() {
        return None;
    }
    let length_squared = left * left + forward * forward;
    if length_squared <= 1.0 {
        return Some(direction);
    }
    let length = length_squared.sqrt();
    Some([(left / length) as f32, (forward / length) as f32])
}

pub(super) const HELP: &[&str] = &[
    "pad BUTTON down|up|tap         a virtual controller button (south east west north lb rb lt rt select start ls rs up down left right)",
    "pad stick left|right X Y       tilt a virtual stick (-1..1, up positive); 0 0 centres it",
    "pad trigger left|right VALUE   pull a virtual trigger (0..1)",
    "pad release                    centre and release the virtual controller (as an unplug: the radial menu cancels)",
    "pad focus true|false           the window gains or loses the focus, as a window focus event does",
    "pad status                     connected controllers, the active one and its state",
    "pad connection connected [FAMILY]|disconnected   as if a controller (PlayStation unless FAMILY) came or went at this game's own reader",
    "pad family xbox|playstation|nintendo|auto   the pad playing is that family's (its glyphs; a Nintendo one's letters)",
];

/// A pad family `pad` names; `auto` is a pad of no known maker.
fn style_named(name: &str) -> Result<GlyphStyle> {
    GlyphStyle::ALL
        .into_iter()
        .find(|style| style.name() == name)
        .ok_or_else(|| {
            format!("family must be xbox, playstation, nintendo or auto, not {name}").into()
        })
}

/// The controllers and the state the game last acted on.
#[derive(Default)]
pub(super) struct Pads {
    /// Splitscreen: this player's pad, read by `PadRouter` for every game, instead of the pads.
    pub(super) feed: Option<PadState>,
    /// The pad behind `feed`.
    feed_source: Option<PadId>,
    /// The real controllers and the DualSense's output.
    #[cfg(feature = "controllers")]
    devices: hardware::Devices,
    /// The virtual pad of `horizon-ctl pad`.
    injected: PadState,
    /// The virtual pad was in use at the last poll.
    virtual_input: bool,
    /// Buttons a `pad ... tap` releases at the next poll.
    taps: Vec<Button>,
    pub(super) edges: Edges,
    activity: gamepad::Activity,
    context: Option<Context>,
    blocked_sticks: [StickBlock; 2],
    /// Releases use the action that received the press, even after a rebind.
    actions: [Vec<&'static str>; Button::ALL.len()],
    /// The game tick each button went down in, and releases held back until
    /// a tick has passed: vanilla samples keys once per tick, so a click
    /// shorter than that (a quick stick click for sprint) would be lost.
    pressed_at: [Option<u64>; Button::ALL.len()],
    late_releases: Vec<Button>,
    /// The merged state of the last poll.
    pub(super) state: PadState,
    /// The hardware's buttons at the last poll, for `input-log`'s `pad`
    /// events: the merged state hides which source moved.
    last_hardware: PadState,
    /// The pad drove the game last (the mouse and keyboard hand control back).
    pub(super) in_use: bool,
    /// A key or mouse button was pressed in play since the pad was last touched: the keyboard and
    /// mouse have it, though only moving the mouse takes the pad out of use.
    pub(super) keyboard_took_over: bool,
    /// What the last press while playing came from: the pad splitscreen, turned on, leaves to P1.
    pub(super) played: Played<PadId>,
    pub(super) style: GlyphStyle,
    /// The controller driving this player, or else the first one its own reader sees.
    pub(super) device: Option<Device>,
    /// `device` is the platform's controller (`gamepad::platform`), not the game's own reader's.
    platform_device: bool,
    /// Controllers that came and went at this game's own reader since the last poll.
    connections: Vec<Connection>,
    /// The right stick's turn still easing out under the cinematic camera.
    look: gamepad::SmoothLook,
    /// Flick stick's last stick angle, while the option is on.
    flick: FlickStick,
    /// The cursor the pad drives in menus.
    pub(super) menu: super::pad_menu::MenuCursor,
    /// The radial menu while its opener is held, and the page it stays on.
    pub(super) radial: radial::RadialMenu,
    /// What the radial menu ran, for `pad status`.
    radial_runs: RadialRuns,
    /// The moments the radial menu's overlay moves from (`radial_overlay::Look`).
    pub(super) radial_look: horizon_client_ui::radial_overlay::Look,
    /// The player's skin for the overlay's Emote face, read as it opens.
    radial_face: Option<String>,
    /// The D-pad's quiet after the menu closed on a D-pad opener.
    radial_settle: radial::DpadSettle,
    /// The narrator said the page shown, and the slot selected.
    radial_page_said: bool,
    radial_said: radial::Settle<(usize, usize)>,
    /// A page turn's second tick, when the pages went round an end.
    radial_rumble_due: Option<(Instant, Rumble)>,
    /// The furthest each stick leant (left, right) between the last two polls, from the pad's
    /// own events: a flick out and back between two frames still reaches the radial menu.
    peaks: [[f32; 2]; 2],
    /// What the pad's events passed through since the last poll, from its own reader or
    /// splitscreen's router, and the tap kept from it.
    seen: gamepad::Seen,
    taps_kept: gamepad::Taps,
    /// With Either selecting: the stick that last leant past its select tilt (0 left, 1 right),
    /// and whether each was past it at the last poll.
    radial_either: Option<usize>,
    radial_over: [bool; 2],
    /// While the radial menu is open with Either: each stick has been at rest since the open, so
    /// it may take over. A thumb still on the walking stick can't commit for the other.
    radial_rested: [bool; 2],
    /// The last vibration asked for, for `pad status`.
    last_rumble: Option<(&'static str, gamepad::Pulse)>,
    /// The drop button, while it is held in play.
    held_drop: Option<gamepad::HeldDrop>,
    /// The drop about to happen is the pad's stack form: it has no Control for `drop_whole_stack`.
    /// On a server the drop waits for the tick.
    pub(super) drop_stack: bool,
    /// The gameplay guide's facts and the tick they were read in.
    guide_facts: Option<(u64, horizon_client::gameplay_guide::Facts)>,
    /// The guide's rows as last drawn.
    pub(super) guide_shown: Vec<guide::Shown>,
    /// What the last gameplay tick took from the stick; `None` since a context or a player
    /// change, when the stick starts from rest.
    stick_sample: std::cell::Cell<Option<StickSample>>,
}

/// The movement keys a gameplay tick took from the stick.
#[derive(Clone, Copy)]
struct StickSample {
    keys: [bool; 4],
    /// The stock stick's own, which the next tick keeps within a margin so a stick resting on an
    /// edge doesn't flicker them (`gamepad::eight_direction_keys_held`); a mod's
    /// `ControllerMove` answer has none to keep.
    stock: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Context {
    screen: u64,
    inventory: bool,
    resume_path: bool,
    focus_navigation: bool,
    focused: bool,
    osk: bool,
    dialog: bool,
    enabled: bool,
}

mod capture;
mod guide;
#[cfg(feature = "controllers")]
mod hardware;
#[cfg(test)]
mod parity_tests;
mod radial_play;
#[cfg(test)]
mod source_tests;
mod stick_block;
pub(super) use hardware::{PadId, PadRouter};
use stick_block::StickBlock;

/// How many of the radial menu's last actions `pad status` lists.
const RADIAL_RUNS_KEPT: usize = 16;

/// What the radial menu ran: how many actions in all, and the last few, last one last.
#[derive(Default)]
struct RadialRuns {
    count: u64,
    last: std::collections::VecDeque<&'static str>,
}
impl RadialRuns {
    fn push(&mut self, action: &'static str) {
        self.count += 1;
        if self.last.len() == RADIAL_RUNS_KEPT {
            self.last.pop_front();
        }
        self.last.push_back(action);
    }
}

/// The volume of a UI button's click (`AbstractButton.playDownSound`).
const UI_CLICK_VOLUME: f32 = 0.25;

/// How long the death screen's confirm ignores cancelling (`ConfirmScreen`).
const DEATH_CONFIRM_WAIT: Duration = Duration::from_secs(1);

/// A controller coming or going, for this player's notice (`pad_connection_notice`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Connection {
    /// A controller of this glyph family connected.
    Connected(GlyphStyle),
    /// One disconnected; `active`: it was driving this player.
    Disconnected { active: bool },
}

/// What a controller did since the last frame.
#[cfg_attr(not(feature = "controllers"), allow(dead_code))]
pub(in crate::game) enum PadEvent {
    Press(PadId, Button),
    /// Disconnected (out of battery, unplugged, out of range).
    Gone(PadId),
    /// Connected again under the same id (Windows keeps it; macOS gives a new one). On Linux
    /// gilrs gives a new device the slot of a disconnected one of the same model, so there this
    /// can be another controller of that model.
    Back(PadId),
}

/// What the last press while playing (no screen open) came from. Menu clicks and keys, held keys
/// repeating, sticks and presses the game doesn't get (another window's) don't count.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) enum Played<Id> {
    #[default]
    KeyboardMouse,
    /// Which pad; none for the virtual one.
    Pad(Option<Id>),
}

impl<Id: Copy + Eq> Played<Id> {
    /// The pad that plays, whichever was touched since.
    pub(super) fn pad(self) -> Option<Id> {
        match self {
            Played::KeyboardMouse => None,
            Played::Pad(id) => id,
        }
    }

    /// `id` disconnected: back under that id, it may be another.
    pub(super) fn gone(&mut self, id: Id) {
        if self.pad() == Some(id) {
            *self = Played::Pad(None);
        }
    }
}

/// A build without the `controllers` feature (the server build, which must not need libudev): no
/// hardware pads, only `horizon-ctl pad`'s virtual one.
#[cfg(not(feature = "controllers"))]
mod hardware {
    use super::{super::Game, Pads};
    use horizon_client::gamepad::{PadState, Pulse, Rumble};
    use serde_json::{Value, json};

    impl Pads {
        pub(super) fn read(&mut self) -> PadState {
            PadState::default()
        }
        pub(in crate::game) fn release_hardware(&mut self) {}
        pub(super) fn active(&self) -> Option<PadId> {
            None
        }
    }

    pub(in crate::game) type PadId = usize;
    #[derive(Default)]
    pub(in crate::game) struct PadRouter {}
    impl PadRouter {
        pub(in crate::game) fn adopt(&mut self, _: &mut Pads) -> Option<PadId> {
            None
        }
        pub(in crate::game) fn hand_back(&mut self, _: &mut Pads, _: Option<PadId>) {}
        pub(in crate::game) fn events(&mut self) -> Vec<super::PadEvent> {
            Vec::new()
        }
        pub(in crate::game) fn device(
            &self,
            _: PadId,
        ) -> Option<horizon_client::controller_ui::Device> {
            None
        }
        pub(in crate::game) fn lend_output(&mut self, _: &mut Pads, _: PadId) {}
        pub(in crate::game) fn reclaim_output(&mut self, _: &mut Pads) {}
        pub(in crate::game) fn play_rumbles(&mut self, _: &mut Pads, _: Option<PadId>, _: bool) {}
        pub(in crate::game) fn play_light(&mut self, _: &mut Pads, _: Option<PadId>) {}
        pub(in crate::game) fn report_status(&self, _: &mut Pads, _: Option<PadId>) {}
        pub(in crate::game) fn uuid(&self, _: PadId) -> [u8; 16] {
            [0; 16]
        }
        pub(in crate::game) fn state(&self, _: PadId) -> PadState {
            PadState::default()
        }
        pub(in crate::game) fn peaks(&self, _: PadId) -> [[f32; 2]; 2] {
            [[0.0; 2]; 2]
        }
        pub(in crate::game) fn seen(&self, _: PadId) -> horizon_client::gamepad::Seen {
            Default::default()
        }
        pub(in crate::game) fn close_output(&mut self) {}
        pub(in crate::game) fn name(&self, _: PadId) -> String {
            String::new()
        }
        pub(in crate::game) fn style(&self, _: PadId) -> horizon_client::gamepad::GlyphStyle {
            horizon_client::gamepad::GlyphStyle::Auto
        }
    }

    impl Game<'_> {
        pub(super) fn pad_output_off(&mut self) {}
        pub(super) fn pad_output_frame(&mut self) {}
        pub(in crate::game) fn pad_close_output(&mut self) {}
        pub(super) fn pad_vibrate(&mut self, _: Rumble, _: Pulse) {}
        pub(super) fn pad_devices_status(&self) -> Value {
            json!({ "backend": false, "controllers": [] })
        }
    }
}

impl Pads {
    /// The game's own reader, with the platform's controller on top: on iOS, the pad Apple's
    /// GameController framework reads (`gamepad::platform`), which gilrs can't reach there.
    fn read_with_platform(&mut self) -> PadState {
        let own = self.read();
        for change in gamepad::platform::take_changes() {
            self.connections.push(match change {
                gamepad::platform::Change::Connected { style, .. } => Connection::Connected(style),
                gamepad::platform::Change::Disconnected => {
                    // What it held ends without acting, and its name goes.
                    self.menu.drop_held();
                    self.radial.cancel();
                    self.seen = gamepad::Seen::broken();
                    if std::mem::take(&mut self.platform_device) {
                        self.device = None;
                    }
                    Connection::Disconnected { active: true }
                }
            });
        }
        let Some((pad, seen)) = gamepad::platform::poll() else {
            return own;
        };
        // No pad of the game's own reader playing: the platform's shows its glyphs.
        if self.device.is_none() || own == PadState::default() {
            self.style = pad.style;
            self.seen = seen;
            self.platform_device = true;
            self.device = Some(Device {
                name: pad.name,
                vendor: None,
                product: None,
            });
        } else {
            self.platform_device = false;
        }
        own.merge(&pad.state)
    }

    /// The digital buttons the person's pad changed since the last poll.
    pub(super) fn hardware_edges(&mut self, hardware: PadState) -> Vec<(Button, bool)> {
        let edges = Button::ALL
            .into_iter()
            .filter_map(|button| {
                let was = self.last_hardware.held(button);
                let now = hardware.held(button);
                (was != now).then_some((button, now))
            })
            .collect();
        self.last_hardware = hardware;
        edges
    }

    /// A replay's pad button, in place of `pad`'s line.
    pub(super) fn inject_button(&mut self, button: Button, down: bool) {
        self.injected.set(button, down);
    }
    /// Splitscreen: this player's pad state, from `source`. Another pad, or
    /// none: the old one's A going away isn't a release.
    /// `peaks`: the furthest its sticks leant since the last feed (`Pads::peaks`); `seen`: what
    /// its events passed through since then (`Pads::seen`).
    pub(super) fn feed_from(
        &mut self,
        source: Option<PadId>,
        state: PadState,
        peaks: [[f32; 2]; 2],
        seen: gamepad::Seen,
    ) {
        self.peaks = peaks;
        self.seen = seen;
        if self.feed_source != source {
            self.feed_source = source;
            self.seen = gamepad::Seen::broken();
            self.menu.drop_held();
            self.radial.cancel();
        }
        self.feed = Some(state);
    }
    /// The pad the last poll's state came from: splitscreen's for this player, else its own.
    fn source(&self) -> Option<PadId> {
        match self.feed {
            Some(_) => self.feed_source,
            None => self.active(),
        }
    }
    /// The device the controller settings name: a real one, else `horizon-ctl`'s virtual pad.
    pub(super) fn device_or_virtual(&self) -> Option<Device> {
        self.device.clone().or_else(|| {
            self.in_use.then(|| Device {
                name: horizon_client::lang::get_or(
                    "horizon.pad.virtual_controller",
                    "Virtual controller",
                ),
                vendor: None,
                product: None,
            })
        })
    }
    /// A replay ended: let go of everything it held.
    pub(super) fn clear_injected(&mut self) {
        self.menu.drop_held();
        self.radial.cancel();
        self.injected = PadState::default();
    }

    /// Whether a held button's press went to `action`, including releases delayed until the next
    /// simulation tick. What the press reached, not what the button is bound to now: a press the
    /// radial menu swallowed holds nothing, while a sneak held since before the menu opened is
    /// still held through it.
    pub(super) fn holds_action(&self, action: &str) -> bool {
        Button::ALL.into_iter().any(|button| {
            self.actions[button as usize].contains(&action)
                && (self.edges.is_held(button) || self.late_releases.contains(&button))
        })
    }

    /// The active pad is a Nintendo one going by its letters.
    fn by_letter(&self, settings: &gamepad::PadSettings) -> bool {
        settings.by_letter(self.style)
    }
}

impl Game<'_> {
    /// The glyph for what a button does, in this player's glyphs (`ui.options.pad_glyphs`, a
    /// Nintendo pad's letters included): the way gameplay asks for one. None while an action is
    /// unbound.
    pub(super) fn glyph(&self, of: impl Into<GlyphOf>) -> Option<Glyph> {
        Glyph::of(
            of.into(),
            &self.settings.controller,
            self.ui.options.pad_glyphs,
        )
    }

    /// A menu job's glyph in this player's glyphs.
    pub(super) fn menu_glyph(&self, job: MenuJob) -> Glyph {
        Glyph::menu(job, self.ui.options.pad_glyphs)
    }

    fn pad_context(&self) -> Context {
        let screen = self.key_screen();
        Context {
            screen,
            inventory: matches!(self.screen, Screen::Inventory | Screen::Creative),
            resume_path: matches!(
                self.screen,
                Screen::Playing | Screen::Paused | Screen::Options | Screen::Dead
            ) && self.title.is_none()
                && !self.screen_over_playing(),
            focus_navigation: self.pad_navigation_mode(),
            focused: self.focused,
            // A server close can leave the old screen's keyboard up until pad_menu_frame.
            // Its cleanup must not cancel the inventory handoff again on the next poll.
            osk: self.pad_keyboard_captures() && self.pad.menu.osk_screen == screen,
            dialog: self.dialog_open() || self.code_of_conduct.is_some(),
            enabled: self.settings.controller.enabled,
        }
    }

    /// Once per loop iteration: read the pads and act on button changes.
    pub(super) fn poll_pads(&mut self, event_loop: &dyn EventLoopCtl) {
        // A nested macOS run loop can deliver another idle callback in the
        // middle of a poll. Only the outer poll may consume this frame's taps.
        #[cfg(target_os = "macos")]
        {
            thread_local! {
                static POLLING: std::cell::RefCell<()> = const { std::cell::RefCell::new(()) };
            }
            POLLING.with(|polling| {
                if let Ok(_guard) = polling.try_borrow_mut() {
                    self.poll_pads_once(event_loop);
                }
            });
        }
        #[cfg(not(target_os = "macos"))]
        self.poll_pads_once(event_loop);
    }

    fn poll_pads_once(&mut self, event_loop: &dyn EventLoopCtl) {
        self.pad.virtual_input = self.pad.injected != PadState::default();
        // Before anything below lets go of the old pad's buttons as its own releases.
        self.pad_source_lost(event_loop);
        let context = self.pad_context();
        if let Some(old) = self.pad.context.filter(|old| *old != context) {
            self.pad_change_context(event_loop, old, context);
        }
        self.pad.context = Some(context);
        // A registered input source drives in the pad modules' place: they read no pad and act on
        // nothing, as when controllers are off, so a pad's events can't disagree with what the
        // source answers.
        // Touch is not a controller: play touch (part 11a) keeps this path
        // alive while it is the active input, even with controllers off.
        if self.input_source.is_some()
            || (!self.settings.controller.enabled && !self.touch_play_active())
        {
            let _ = self.touch_poll_state();
            self.pad_output_off();
            self.pad_cancel_inputs(event_loop);
            // The radial menu closed with the pad: its overlay fades out, as for a cancel.
            self.pad
                .radial_look
                .observe(None, std::time::Instant::now());
            self.pad.state = PadState::default();
            self.pad.taps_kept.reset();
            self.pad.in_use = false;
            // The keyboard's menu focus follows its widget all the same.
            if !self.loading_overlay_preview_blocks_input() {
                self.pad_menu_frame(event_loop);
            }
            return;
        }
        let hardware = match self.pad.feed {
            // A scripted run leaves the person's pad at rest and unread, as the window drops
            // their keys and mouse: a read makes a newly touched pad the active one, which lets
            // go of the run's A held in a menu. A held button lets go as the run starts and is
            // held again after it.
            // An isolated session never opens a reader. Its injected pad still runs
            // through the normal deadzones, bindings, menu navigation and hooks.
            _ if self.options.agent_session.is_some() || self.scripted_run() => None,
            // Controllers off and touch in charge: no pad is read.
            _ if !self.settings.controller.enabled => None,
            Some(state) => Some(state),
            None => Some(self.pad.read_with_platform()),
        };
        // With a tap that began and ended since the last poll. One from a time the pad wasn't
        // read is none.
        let threshold = self.settings.controller.trigger_threshold;
        let seen = std::mem::take(&mut self.pad.seen);
        let hardware = match hardware {
            Some(live) => self.pad.taps_kept.read(&seen, &live, threshold),
            None => {
                self.pad.taps_kept.reset();
                PadState::default()
            }
        };
        // The read found another pad, or none.
        self.pad_source_lost(event_loop);
        // A Nintendo pad going by its letters is read that way: its own, or the one
        // splitscreen's router feeds this player.
        let hardware = if self.pad.by_letter(&self.settings.controller) {
            hardware.by_letter()
        } else {
            hardware
        };
        // A person's pad, for `input-log` and the repro recording; the virtual
        // pad is an agent's `pad` line and is recorded as that.
        let hardware_edges = self.pad.hardware_edges(hardware);
        let physical_press = hardware_edges.iter().any(|(_, down)| *down);
        for (button, down) in hardware_edges {
            self.note_input(
                super::input_trace::InputOrigin::User,
                super::input_trace::TraceKind::Pad {
                    button: button.name().to_owned(),
                    action: if down { "down" } else { "up" }.to_owned(),
                },
            );
        }
        for change in std::mem::take(&mut self.pad.connections) {
            self.pad_connection_notice(change);
        }
        self.ui.options.pad_glyphs = Glyphs::of(&self.settings.controller, self.pad.style);
        self.ui.options.pad_driving = self.pad.in_use && self.pad_focus_mode();
        // Last device wins: a pad press or stick move puts touch away.
        if physical_press
            || gamepad::radial(hardware.left, self.settings.controller.move_deadzone) != [0.0; 2]
            || gamepad::radial(hardware.right, self.settings.controller.look_deadzone) != [0.0; 2]
        {
            self.touch_yield();
        }
        let touch_state = self.touch_poll_state();
        let mut state = hardware.merge(&self.pad.injected).merge(&touch_state);
        for button in std::mem::take(&mut self.pad.taps) {
            self.pad.injected.set(button, false);
        }
        if self.loading_overlay_preview_blocks_input() {
            self.pad.state = state;
            self.pad_cancel_inputs(event_loop);
            let edges = self.pad.edges.update(&state, threshold);
            // A press that began here must not act when the underlying screen returns.
            self.pad.edges.cancel();
            if self.pad_focused()
                && edges
                    .into_iter()
                    .any(|(button, down)| down && matches!(button, Button::East | Button::Start))
            {
                self.dismiss_loading_overlay_preview();
            }
            return;
        }
        let mut activity = self.pad.activity.observe(&state, &self.settings.controller);
        for (i, (stick, deadzone)) in [
            (&mut state.left, self.settings.controller.move_deadzone),
            (&mut state.right, self.settings.controller.look_deadzone),
        ]
        .into_iter()
        .enumerate()
        {
            let held = self.pad_stick_held(i, *stick, deadzone);
            let was_blocked = matches!(self.pad.blocked_sticks[i], StickBlock::Screen(_));
            if self.pad.blocked_sticks[i].blocks(*stick, held) || !self.pad_focused() {
                *stick = [0.0; 2];
                self.pad.peaks[i] = [0.0; 2];
            } else if was_blocked && held {
                // A fresh push can clear the block before Activity sees enough
                // movement from its own last sample. Reclaim the pointer now.
                activity = true;
            }
        }
        let edges = self.pad.edges.update(&state, threshold);
        if edges.iter().any(|(_, down)| *down) && self.pad_focused() {
            // The pad gets the press only when a physical button went down this poll: a
            // virtual stick merely tilted beside it must not lose the pad, and a virtual
            // button (no physical edge) must not claim it.
            let pad = self.pad.source().filter(|_| physical_press);
            self.pressed_in_play(Played::Pad(pad));
        }
        if activity && self.pad_focused() {
            self.last_input = Instant::now();
            self.pad.in_use = true;
            self.pad.keyboard_took_over = false;
        }
        self.pad.state = state;
        self.pad_radial_frame();
        self.pad_drop_frame();
        if self.options.agent_session.is_none() {
            self.pad_output_frame();
        }
        let ticking = self.title.is_none() && self.screen == Screen::Playing && !self.pause;
        let mut due = Vec::new();
        for button in std::mem::take(&mut self.pad.late_releases) {
            if !ticking || self.pad.pressed_at[button as usize] != Some(self.ticks) {
                due.push(button);
            } else {
                self.pad.late_releases.push(button);
            }
        }
        // The steps, in order: a press in the same poll as the opener's release, held back or
        // not, gets there first, so B still cancels.
        for step in radial_play::poll_order(due, edges, self.pad_radial_captures()) {
            let (button, down) = match step {
                radial_play::PollStep::Late(button) => {
                    self.pad_button_logged(event_loop, button, false);
                    continue;
                }
                radial_play::PollStep::Edge(button, down) => (button, down),
            };
            self.pad_edge(event_loop, button, down);
            if self.loading_overlay_preview_blocks_input() {
                self.pad_cancel_inputs(event_loop);
                return;
            }
            let context = self.pad_context();
            if let Some(old) = self.pad.context.filter(|old| *old != context) {
                self.pad_change_context(event_loop, old, context);
                self.pad.context = Some(context);
                break;
            }
        }
        self.pad_menu_frame(event_loop);
    }

    fn pad_edge(&mut self, event_loop: &dyn EventLoopCtl, button: Button, down: bool) {
        let ticking = self.title.is_none() && self.screen == Screen::Playing && !self.pause;
        if down {
            // Pressed again before its held-back release went out.
            if let Some(i) = self.pad.late_releases.iter().position(|b| *b == button) {
                self.pad.late_releases.remove(i);
                self.pad_button_logged(event_loop, button, false);
            }
            self.pad.pressed_at[button as usize] = Some(self.ticks);
        } else if ticking && self.pad.pressed_at[button as usize] == Some(self.ticks) {
            self.pad.late_releases.push(button);
            return;
        }
        self.pad_button_logged(event_loop, button, down);
    }

    fn pad_stick_held(&self, stick: usize, axes: [f32; 2], deadzone: f32) -> bool {
        if gamepad::radial(axes, deadzone) != [0.0; 2] {
            return true;
        }
        let hook_active = match stick {
            0 => mod_api::__private::enabled_listened(mod_api::HookId::ControllerMove),
            1 => mod_api::__private::enabled_listened(mod_api::HookId::ControllerLook),
            _ => false,
        };
        hook_active && axes != [0.0; 2]
    }

    fn pad_change_context(&mut self, event_loop: &dyn EventLoopCtl, old: Context, new: Context) {
        if old.screen != new.screen {
            self.pad_remember_focus(old.screen);
        }
        // Carry the original tilt through pause, settings and death, just as
        // through inventory. A small deadzone can miss neutral on every page.
        let resume =
            old.resume_path && new.resume_path && old.screen != new.screen && !old.osk && !new.osk;
        let handoff = (old.inventory != new.inventory || resume)
            && old.focused == new.focused
            && old.enabled
            && new.enabled
            && !self.pad_radial_captures();
        self.pad_block_sticks(handoff);
        self.pad_cancel_actions(event_loop);
    }

    fn pad_block_sticks(&mut self, handoff: bool) {
        for (i, (axes, deadzone)) in [
            (self.pad.state.left, self.settings.controller.move_deadzone),
            (self.pad.state.right, self.settings.controller.look_deadzone),
        ]
        .into_iter()
        .enumerate()
        {
            let held = self.pad_stick_held(i, axes, deadzone);
            self.pad.blocked_sticks[i].block(axes, held, handoff);
        }
        self.pad.state.left = [0.0; 2];
        self.pad.state.right = [0.0; 2];
        self.pad.stick_sample.set(None);
    }

    fn pad_cancel_inputs(&mut self, event_loop: &dyn EventLoopCtl) {
        self.pad_block_sticks(false);
        self.pad_cancel_actions(event_loop);
    }

    pub(super) fn pad_cancel_actions(&mut self, event_loop: &dyn EventLoopCtl) {
        // Before the releases below: a cancelled press must not click, a cancelled trigger
        // change the recipe book's category as it comes up, nor a cancelled radial menu
        // commit when its opener comes up.
        self.pad.menu.armed = None;
        self.pad.menu.trigger = None;
        self.pad.menu.next_category = false;
        self.pad.radial.cancel();
        self.direct_craft_stop();
        self.pad.late_releases.clear();
        for (button, down) in self.pad.edges.cancel() {
            self.pad_button_logged(event_loop, button, down);
        }
        // A short tap may already be up in Edges but still await its simulation tick.
        for button in Button::ALL {
            for action in std::mem::take(&mut self.pad.actions[button as usize]) {
                // A finger on the same touch button still holds it.
                #[cfg(target_os = "ios")]
                if self.touch_holds(action) {
                    continue;
                }
                if let Err(e) = self.pad_action(action, false) {
                    log::warn!("Horizon: releasing controller action {action}: {e}");
                }
            }
        }
        self.pad_cancel_menu(event_loop);
    }

    /// Steam Input can send a stick as a pad axis and gyro as mouse motion in the
    /// same frame. Only share controls in play. Menus still have one pointer.
    pub(super) fn pad_yield_to_desktop(&mut self, event_loop: &dyn EventLoopCtl) {
        if !self.settings.controller.mixed_input {
            self.pad_yield_input(event_loop);
        } else if self.pad_in_menu() {
            if self.pad_capture().is_some() || !self.pad_focused() {
                self.pad_yield_input(event_loop);
            } else if std::mem::take(&mut self.pad.in_use) {
                // Yield the pointer and its actions, not the physical direction
                // remembered across screens.
                self.pad_cancel_actions(event_loop);
            }
        }
    }

    pub(super) fn pad_yield_input(&mut self, event_loop: &dyn EventLoopCtl) {
        self.pad_keyboard_yields();
        if self.pad.in_use {
            self.pad.in_use = false;
            self.pad_cancel_inputs(event_loop);
        }
    }

    pub(super) fn pad_button_logged(
        &mut self,
        event_loop: &dyn EventLoopCtl,
        button: Button,
        down: bool,
    ) {
        if let Err(e) = self.pad_button(event_loop, button, down) {
            log::warn!("Horizon: controller {}: {e}", button.name());
        }
    }

    /// Input from the pad counts while the window has focus, or always for
    /// the virtual pad (a script can't focus the window).
    fn pad_focused(&self) -> bool {
        self.pad_has_window() || self.pad.virtual_input
    }

    /// The window has focus, or the player lets the pad play without it (Play in Background).
    pub(super) fn pad_has_window(&self) -> bool {
        self.focused || self.settings.controller.play_in_background
    }

    /// Losing focus doesn't pause a game the pad is playing in the background.
    pub(super) fn pad_keeps_playing_unfocused(&self) -> bool {
        self.settings.controller.enabled
            && self.settings.controller.play_in_background
            && self.pad.in_use
    }

    fn pad_button(
        &mut self,
        event_loop: &dyn EventLoopCtl,
        button: Button,
        down: bool,
    ) -> Result<()> {
        if down && !self.pad_focused() {
            return Ok(());
        }
        if !down {
            self.pad_radial_button_up(button);
        }
        // While the radial menu is open its presses are its own, but for the triggers'.
        if down && self.pad_radial_captures() && self.pad_radial_button(button)? {
            return Ok(());
        }
        let playing = !self.pad_in_menu();
        // A thumb rolling off a D-pad opener: its press, and so its release, reach nothing.
        if down && playing && self.pad_radial_settling(button) {
            self.pad.actions[button as usize].clear();
            return Ok(());
        }
        if down && playing && !self.captured && self.focused && !self.touch_play_active() {
            // Like a click into the window: take the pointer. A finger
            // takes nothing: there is no pointer to grab.
            self.capture(true);
        }
        if !playing {
            self.pad_menu_button(event_loop, button, down)?;
            if down {
                return Ok(());
            }
        } else if button == Button::Start && self.settings.controller.actions_of(button).is_empty()
        {
            // Start is the menu key only while nothing is bound to it: a player
            // who remaps it to an action gets that action during play.
            return if down { self.pad_back() } else { Ok(()) };
        }
        // Releases always reach the mappings, so nothing stays held when a
        // screen opened in between.
        let actions = if down {
            let mut actions = self.settings.controller.actions_of(button);
            // An opener sharing its button (marked in the binds list) has it to
            // itself wherever it can open, and gives it up elsewhere.
            if actions.contains(&gamepad::RADIAL) {
                if self.pad_radial_can_open() {
                    actions = vec![gamepad::RADIAL];
                } else {
                    actions.retain(|action| *action != gamepad::RADIAL);
                }
            }
            self.pad.actions[button as usize] = actions.clone();
            actions
        } else {
            std::mem::take(&mut self.pad.actions[button as usize])
        };
        for action in actions {
            // A finger on the same touch button still holds it.
            #[cfg(target_os = "ios")]
            if !down && self.touch_holds(action) {
                continue;
            }
            self.pad_action(action, down)?;
        }
        Ok(())
    }

    /// A bound action: a vanilla mapping acts as its default key or mouse
    /// button, like a rebound keyboard key.
    pub(super) fn pad_action(&mut self, action: &str, down: bool) -> Result<()> {
        self.pad_action_from(action, down, Source::Pad)
    }

    /// `pad_action` for another device firing the same labeled action
    /// (touch): the hold is recorded under that device's source, so one
    /// device letting go does not end what the other still holds.
    pub(super) fn pad_action_from(
        &mut self,
        action: &str,
        down: bool,
        source: Source,
    ) -> Result<()> {
        let Some(route) = gamepad::route(action) else {
            log::warn!("Horizon: controller action {action} has no handler");
            return Ok(());
        };
        match route {
            Route::Radial => {
                if down {
                    self.pad_radial_open();
                    Ok(())
                } else {
                    self.pad_radial_release()
                }
            }
            Route::HotbarStep { next } => {
                if down {
                    self.hotbar_step(next);
                }
                Ok(())
            }
            Route::Sneak
                if source == Source::Pad
                    && self.settings.controller.toggle_sneak
                    && !self.settings.toggle_crouch =>
            {
                // A stick click flips sneaking instead of holding it, as
                // vanilla's toggle crouch does: a screen opening releases it
                // and closing restores it (ToggleKeyMapping).
                if !down {
                    return Ok(());
                }
                let screen_open = self.screen != Screen::Playing || self.title.is_some();
                let was = self.keys.held(Action::Sneak);
                self.toggles.pad_toggle(SNEAK, screen_open);
                self.sync_toggle(SNEAK);
                if !was && self.keys.held(Action::Sneak) {
                    // The pad's latch: a keyboard handoff leaves it.
                    self.keys.press(KeyCode::ShiftLeft, source);
                    self.keys.release(&KeyCode::ShiftLeft, Source::Keyboard);
                }
                self.key_pressed(KeyCode::ShiftLeft, KeyCode::ShiftLeft)
            }
            Route::Sneak if source == Source::Touch => {
                self.touch_mapped_key(KeyCode::ShiftLeft, down)
            }
            Route::Sneak => {
                self.mapped_key(KeyCode::ShiftLeft, down, false, KeyCode::ShiftLeft, source)
            }
            Route::Screenshot => {
                if down {
                    self.screenshot_action();
                }
                Ok(())
            }
            Route::SmoothCamera => {
                if down {
                    self.smooth_camera_action();
                }
                Ok(())
            }
            Route::Fullscreen => {
                if down {
                    self.toggle_fullscreen();
                }
                Ok(())
            }
            // KeyboardHandler: F3 alone, let go, shows or hides the debug screen.
            Route::DebugOverlay => {
                if down {
                    self.debug = !self.debug;
                }
                Ok(())
            }
            Route::Held => Ok(()),
            Route::Mouse(button) if source == Source::Touch => {
                self.touch_mouse_mapping(button, down, true)
            }
            Route::Mouse(button) => {
                let playing = self.title.is_none() && self.screen == Screen::Playing;
                // What the window path tells mods and the click counters. Pick block isn't one
                // they count.
                if playing
                    && matches!(button, MouseButton::Left | MouseButton::Right)
                    && (down || !self.mouse_mapping_held_elsewhere(button, source))
                {
                    self.extras_mouse(button, down);
                }
                if !down || playing {
                    self.mouse_mapping(button, down, source)?;
                }
                Ok(())
            }
            Route::Key(KeyCode::KeyQ) => {
                self.pad.drop_stack = false;
                // The held-drop repeat is the pad's: it re-presses as
                // Source::Pad, which a touch release cannot end.
                if source == Source::Pad {
                    self.pad.held_drop = down.then(|| {
                        let delay = self.settings.controller.repeat_delay;
                        gamepad::HeldDrop::new(Instant::now(), Duration::from_secs_f32(delay))
                    });
                }
                if source == Source::Touch {
                    self.touch_mapped_key(KeyCode::KeyQ, down)
                } else {
                    self.mapped_key(KeyCode::KeyQ, down, false, KeyCode::KeyQ, source)
                }
            }
            Route::Key(key) if source == Source::Touch => self.touch_mapped_key(key, down),
            Route::Key(key) => self.mapped_key(key, down, false, key, source),
        }
    }

    /// Each poll: a held drop button, as a held Q's key repeats reach the mapping.
    fn pad_drop_frame(&mut self) {
        if self.pad_in_menu() || self.screen_over_playing() || self.pad_radial_captures() {
            return;
        }
        let interval = Duration::from_secs_f32(self.settings.controller.repeat_interval);
        let step = self
            .pad
            .held_drop
            .as_mut()
            .and_then(|held| held.due(Instant::now(), interval));
        let Some(step) = step else {
            return;
        };
        self.pad.drop_stack = step == gamepad::DropStep::Stack;
        if let Err(e) = self.mapped_key(KeyCode::KeyQ, true, true, KeyCode::KeyQ, Source::Pad) {
            log::warn!("Horizon: controller drop: {e}");
        }
    }

    /// B and Start: what Escape does where the pad is.
    pub(super) fn pad_back(&mut self) -> Result<()> {
        // The death confirm's buttons wait a second, as its Escape does.
        if self
            .ui
            .death_confirm
            .is_some_and(|shown| shown.elapsed() < DEATH_CONFIRM_WAIT)
        {
            return Ok(());
        }
        if self.prompt_open() {
            return self.pad_prompt_back();
        }
        // The options open over the title screen too: they come first, as
        // for the keyboard's Escape.
        if self.screen == Screen::Options {
            return self.options_key(KeyCode::Escape, None);
        }
        if self.title_input_active()
            && let Some(title) = self.title.as_mut()
        {
            title.escape();
            self.save_title_options();
            return Ok(());
        }
        if let Some(editor) = self.active_editor_overlay() {
            if !self.screen_key_pressed(KeyCode::Escape, false) {
                self.editor_input(editor, Some(KeyCode::Escape), None);
            }
            return Ok(());
        }
        // A mod's own screen hears Escape first, as from the keyboard, and may keep it.
        if self.mod_screen().is_some() && self.screen_key_pressed(KeyCode::Escape, false) {
            return Ok(());
        }
        self.key_pressed(KeyCode::Escape, KeyCode::Escape)
    }

    /// The left stick as the move vector, while playing.
    pub(super) fn pad_move(&self) -> Option<[f32; 2]> {
        gamepad::move_vector(
            self.pad_move_axes()?,
            self.settings.controller.move_deadzone,
        )
    }

    fn pad_move_axes(&self) -> Option<[f32; 2]> {
        if self.pad_in_menu()
            || !self.pad_focused()
            || (self.pad_radial_captures() && self.pad_radial_selects(0))
        {
            return None;
        }
        // The touch joystick is a stick too, whether or not controllers are on.
        #[cfg(target_os = "ios")]
        if let Some(axes) = self.touch_axes() {
            return Some(axes);
        }
        // Android play touch merges its axes into `pad.state` (part 11a), so
        // they read here even with controllers off.
        if !self.settings.controller.enabled && !self.touch_play_active() {
            return None;
        }
        Some(self.pad.state.left)
    }

    /// Read only at the gameplay movement tick, not when a HUD or tutorial observes keys. The
    /// move vector, the one-tick square-movement opt-out, and the keys a stock stick holds (none
    /// when a mod's `ControllerMove` answered).
    pub(super) fn pad_move_for_tick(&self, external_server: bool) -> super::play_input::TickMove {
        let Some(axes) = self.pad_move_axes() else {
            self.pad.stick_sample.set(None);
            return (None, false, None);
        };
        let deadzone = self.settings.controller.move_deadzone;
        if self.riding.is_none()
            && axes != [0.0; 2]
            && mod_api::__private::enabled_listened(mod_api::HookId::ControllerMove)
            && axes.iter().all(|axis| axis.is_finite())
        {
            let mut movement = None;
            self.native_controller_move(mod_api::__private::ControllerMoveCall {
                axes,
                deadzone,
                frame_seconds: self.frame_ticks / 20.0,
                external_server,
                movement: &mut movement,
            });
            if let Some(movement) = movement
                && let Some(direction) = bounded_move_override(movement.direction)
            {
                self.pad.stick_sample.set(Some(StickSample {
                    keys: horizon_client::sprint::axis_keys(direction),
                    stock: false,
                }));
                return (
                    (direction != [0.0; 2]).then_some(direction),
                    movement.bypass_square_movement,
                    None,
                );
            }
        }
        let stick = gamepad::move_vector(axes, deadzone);
        let previous = self.pad.stick_sample.get().filter(|sample| sample.stock);
        let keys = stick.map_or([false; 4], |v| {
            gamepad::eight_direction_keys_held(v, previous.map_or([false; 4], |s| s.keys))
        });
        self.pad
            .stick_sample
            .set(Some(StickSample { keys, stock: true }));
        // On a server the stick moves as the keys it holds (`tick.rs`), which a margin keeps
        // steady: the tick gets their heading, whose keys are exactly those.
        let held = stick.map(|_| keys);
        if external_server {
            return (
                gamepad::heading(keys),
                false,
                held.filter(|k| *k != [false; 4]),
            );
        }
        (stick, false, held)
    }

    /// A gameplay tick another context owns (a screen, a loading level): the stick starts from
    /// rest at the next one it plays.
    pub(super) fn pad_stick_rest(&self) {
        self.pad.stick_sample.set(None);
    }

    /// The movement keys the stick holds: those the last gameplay tick moved and sent, none of
    /// them included, or the raw stick's from rest while no tick has read it.
    pub(super) fn pad_movement_keys(&self) -> [bool; 4] {
        if self.pad_move_axes().is_none() {
            return [false; 4];
        }
        match self.pad.stick_sample.get() {
            Some(sample) => sample.keys,
            None => self
                .pad_move()
                .map_or([false; 4], gamepad::eight_direction_keys),
        }
    }

    /// The right stick turns the view, once per frame (`Entity.turn`).
    pub(super) fn pad_look(&mut self, seconds: f32) {
        let settings = &self.settings.controller;
        let axes = self.pad.state.right;
        if !settings.enabled
            || self.pad_in_menu()
            || self.player.is_none()
            || !self.pad_focused()
            || (self.pad_radial_captures() && self.pad_radial_selects(1))
        {
            // Keep the flick's reference point on the stick while a menu or a
            // focus gap holds it, so returning to play is not a fresh flick.
            if settings.flick_stick {
                self.pad.flick.track(axes, settings.look_deadzone);
            }
            return;
        }
        // A long frame (a hitch) must not spin the view.
        let seconds = seconds.min(horizon_client::input_source::LOOK_SECONDS_CAP);
        let scoping = self.camera_type.is_first_person() && self.scoping();
        let mut turn = None;
        if axes != [0.0; 2]
            && mod_api::__private::enabled_listened(mod_api::HookId::ControllerLook)
            && axes.iter().all(|axis| axis.is_finite())
        {
            let input = mod_api::ControllerLookInput::from_game(
                axes,
                settings.look_deadzone,
                settings.look_sensitivity,
                [settings.invert_x, settings.invert_y],
                seconds,
                scoping,
                self.input_is_external_multiplayer(),
            );
            self.native_controller_look(mod_api::__private::ControllerLookCall {
                input: &input,
                turn: &mut turn,
            });
        }
        // A deadzoned stick re-arms the flick even when a mod answered this
        // frame, since that answer bypasses `flick.turn` and its rest path.
        if settings.flick_stick && gamepad::radial(axes, settings.look_deadzone) == [0.0; 2] {
            self.pad.flick.rest();
        }
        let turn = match turn {
            Some([yaw, pitch]) if yaw.is_finite() && pitch.is_finite() => {
                (yaw.clamp(-180.0, 180.0), pitch.clamp(-180.0, 180.0))
            }
            _ if settings.flick_stick => {
                // Flick stick: the stick's angle turns the view at once, and its tilt pitches it.
                self.pad.flick.turn(axes, settings, seconds, scoping)
            }
            _ => {
                self.pad.flick.rest();
                gamepad::look_delta(axes, settings, seconds, scoping)
            }
        };
        // The cinematic camera eases the stick's turn in and out, as it does the mouse's.
        let (yaw, pitch) = self.pad.look.turn(turn, seconds, self.smooth_camera);
        if yaw == 0.0 && pitch == 0.0 {
            return;
        }
        self.look_turn(yaw / 0.15, pitch / 0.15);
    }

    /// Vibrate the active pad, when vibration is on and the pad is the one
    /// playing (a pad lying idle while the mouse plays stays still).
    pub(super) fn pad_rumble(&mut self, rumble: Rumble) {
        let settings = &self.settings.controller;
        if !settings.enabled || !settings.vibration || !self.pad.in_use {
            return;
        }
        // Bedrock's own switch, off for a player who doesn't want every block to tick. It
        // covers the split's buzz too: both are the same Bedrock-like feedback.
        match rumble {
            Rumble::BlockBroken | Rumble::ItemStackSplit if !settings.block_vibration => return,
            _ => {}
        }
        let Some(pulse) = rumble.pulse() else {
            return;
        };
        self.pad.last_rumble = Some((rumble.name(), pulse));
        if self.options.agent_session.is_none() {
            self.pad_vibrate(rumble, pulse);
        }
    }

    /// The pad this player played with is gone (disconnected): nothing drives until another is
    /// touched, and its on-screen keyboard closes, the text typed so far kept. It opens again
    /// once a pad is back (`pad_auto_keyboard`). Splitscreen's router says so for its players.
    pub(in crate::game) fn pad_lost(&mut self) {
        self.pad.in_use = false;
        self.pad_keyboard_yields();
    }

    /// `horizon-ctl pad ...`.
    /// A controller came or went with no splitscreen router: say so on this view, in its one
    /// notice. Nothing here decides what the controller drives; a player who turned controllers
    /// off isn't told about them.
    fn pad_connection_notice(&mut self, change: Connection) {
        // The pad that was playing is gone: nothing is driving until another is touched.
        if matches!(change, Connection::Disconnected { active: true }) {
            self.pad_lost();
        }
        if !self.settings.controller.enabled {
            return;
        }
        let split =
            |key: &str| horizon_client::lang::get(&format!("horizon.splitscreen.prompt.{key}"));
        let notice = match change {
            Connection::Connected(family) => Notice::new(
                NoticeId::Connection,
                Priority::Info,
                split("controller_connected"),
                horizon_client::lang::get("horizon.pad.notice.connected.press"),
            )
            // In the new pad's own glyphs, its letters included: pressed, it plays.
            .with_glyph(Glyph::menu(
                MenuJob::Confirm,
                Glyphs::of(&self.settings.controller, family),
            )),
            Connection::Disconnected { active } => Notice::new(
                NoticeId::Connection,
                if active {
                    Priority::Attention
                } else {
                    Priority::Info
                },
                split("controller_disconnected"),
                split("controller_disconnected.hint"),
            ),
        };
        self.split_hud.notice.raise(notice);
    }

    pub(super) fn pad_command(&mut self, words: &[&str]) -> Result<Value> {
        let arg = |i: usize| -> Result<&str> {
            words
                .get(i)
                .copied()
                .ok_or_else(|| format!("usage: {}", HELP[0]).into())
        };
        let number = |i: usize| -> Result<f32> {
            let v: f32 = arg(i)?.parse()?;
            if v.is_finite() {
                Ok(v)
            } else {
                Err("not a number".into())
            }
        };
        match arg(1)? {
            "status" => {
                let s = &self.pad.state;
                let held: Vec<&str> = Button::ALL
                    .into_iter()
                    .filter(|b| self.pad.edges.is_held(*b))
                    .map(Button::name)
                    .collect();
                let mut status = json!({
                    "enabled": self.settings.controller.enabled,
                    "glyphs": self.pad.style.name(),
                    "last_rumble": self.pad.last_rumble.map(|(why, p)| json!({
                        "reason": why, "strong": p.strong, "weak": p.weak,
                        "triggers": p.triggers, "ms": p.millis,
                    })),
                    "in_use": self.pad.in_use,
                    "notice": self.split_hud.notice.showing().map(|(title, body)| {
                        json!({ "title": title, "body": body })
                    }),
                    "prompt": self.split_hud.asks(),
                    "menu": self.pad_menu_status(),
                    "radial": self.pad_radial_status(),
                    "guide": self.pad_guide_status(),
                    "held": held,
                    "left": s.left,
                    "right": s.right,
                    "triggers": s.triggers,
                });
                if let (Some(status), Value::Object(devices)) =
                    (status.as_object_mut(), self.pad_devices_status())
                {
                    status.extend(devices);
                }
                Ok(status)
            }
            "connection" => {
                let change = match arg(2)? {
                    "connected" => Connection::Connected(match words.get(3) {
                        Some(family) => style_named(family)?,
                        None => GlyphStyle::PlayStation,
                    }),
                    "disconnected" => Connection::Disconnected { active: true },
                    other => {
                        return Err(format!(
                            "connection must be connected or disconnected, not {other}"
                        )
                        .into());
                    }
                };
                self.pad.connections.push(change);
                Ok(json!({ "ok": true }))
            }
            // The pad playing poses as this family's: its glyphs, and a Nintendo one's letters.
            "family" => {
                self.pad.style = style_named(arg(2)?)?;
                Ok(json!({ "ok": true }))
            }
            "release" => {
                self.pad.menu.drop_held();
                self.pad.radial.cancel();
                self.pad.injected = PadState::default();
                self.pad.taps.clear();
                Ok(json!({ "ok": true }))
            }
            "stick" => {
                let v = [number(3)?.clamp(-1.0, 1.0), number(4)?.clamp(-1.0, 1.0)];
                match arg(2)? {
                    "left" => self.pad.injected.left = v,
                    "right" => self.pad.injected.right = v,
                    other => return Err(format!("stick must be left or right, not {other}").into()),
                }
                Ok(json!({ "ok": true }))
            }
            "trigger" => {
                let v = number(3)?.clamp(0.0, 1.0);
                match arg(2)? {
                    "left" => self.pad.injected.triggers[0] = v,
                    "right" => self.pad.injected.triggers[1] = v,
                    other => {
                        return Err(format!("trigger must be left or right, not {other}").into());
                    }
                }
                Ok(json!({ "ok": true }))
            }
            name => {
                let button = Button::parse(name)
                    .ok_or_else(|| format!("unknown pad button {name}; {}", HELP[0]))?;
                match arg(2)? {
                    "down" => self.pad.injected.set(button, true),
                    "up" => self.pad.injected.set(button, false),
                    "tap" => {
                        self.pad.injected.set(button, true);
                        self.pad.taps.push(button);
                    }
                    other => {
                        return Err(
                            format!("pad action must be down, up or tap, not {other}").into()
                        );
                    }
                }
                Ok(json!({ "ok": true }))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::bounded_move_override;

    #[test]
    fn finite_extreme_controller_override_keeps_its_ratio() {
        let [x, y] = bounded_move_override([f32::MAX, f32::MAX / 2.0]).unwrap();
        assert!((x * x + y * y - 1.0).abs() < f32::EPSILON);
        assert_eq!(x, y * 2.0);
    }
}

//! The real controllers (the `controllers` feature): gilrs' pads, and the DualSense's and Xbox One's
//! own output over HID: rumble, adaptive triggers, lights, HD haptics and impulse triggers. A build
//! without the feature (the server build) has the stub in pad.rs instead, and only `horizon-ctl
//! pad`'s virtual pad.
use super::{
    super::{Game, Screen},
    Connection, PadEvent, Pads,
};
use crate::game::crossbow::DEFAULT_CROSSBOW_CHARGE_TICKS;
use horizon_client::controller_ui::Device;
use horizon_client::gamepad::{self, Button, GlyphStyle, PadState, Rumble, TriggerFeel};
use horizon_dualsense::xbox;
use serde_json::{Value, json};
use std::time::{Duration, Instant};

mod face_buttons;
mod hid_layout;
mod joycon_pair;
mod sdl_row;
mod trigger_effects;
mod triggers;

/// How long a connected pad may stay silent before its fallback twin takes over.
const SILENCE: Duration = Duration::from_secs(2);

/// The controllers gilrs sees and the pads' own outputs.
#[derive(Default)]
pub(super) struct Devices {
    gilrs: Option<gilrs::Gilrs>,
    started: bool,
    /// The pads seen so far, so one already there when gilrs opens isn't news.
    known: Vec<gilrs::GamepadId>,
    /// The pad last touched; only its input counts.
    active: Option<gilrs::GamepadId>,
    /// The pads whose first input the log has named.
    heard: Vec<gilrs::GamepadId>,
    /// Vibrations playing (an effect stops when dropped) and when they end.
    rumbles: Vec<(gilrs::ff::Effect, Instant)>,
    /// The active pad is a DualSense.
    dualsense: bool,
    /// Its own output over HID (rumble here; gilrs only reads it), started once this window
    /// has the pad in hand; dropped, it releases the pad.
    output: Option<horizon_dualsense::Link>,
    /// The active pad takes an output of its own: an Xbox One pad's reports (or Windows.Gaming.Input)
    /// or a DualShock 4's.
    xbox: bool,
    /// That pad is a DualShock 4, whose lightbar the output sets.
    dualshock: bool,
    /// Which physical pad that output drives: the active one, not just the first there is, so a
    /// second controller can't take the first one's motors.
    xbox_target: xbox::Target,
    /// Its own output over HID: the handles, and an Xbox One pad's impulse triggers, which gilrs
    /// has no force feedback for, or a DualShock 4's lightbar; started like the DualSense's.
    xbox_output: Option<xbox::Link>,
    /// The DualShock 4 lightbar's last colour, so a frame that changes nothing writes nothing.
    shown_light: Option<[u8; 3]>,
    /// Its HD haptics, on USB: looked for once each time the output opens.
    haptics: Option<horizon_dualsense::haptics::Haptics>,
    haptics_tried: bool,
    /// What it was last told to show.
    shown: Option<horizon_dualsense::device::State>,
    /// While `PadRouter` has the reader and isn't lending it: what `pad status` lists.
    routed: Option<Vec<Value>>,
    /// While `PadRouter` has the reader and isn't lending it: vibrations it hasn't played yet.
    routed_rumbles: Vec<gamepad::Pulse>,
    /// When the reader opened; a pad's silence is measured from it.
    opened: Option<Instant>,
    /// The fallback backend reads a silent pad's input in gilrs' place.
    gamecontroller: bool,
    /// The pads the fallback backend reads, for `pad status`.
    gc_names: Vec<String>,
    /// The GC pad names already logged and set as the device, so adoption
    /// logs once and styles the glyphs once per pad.
    gc_heard: Vec<String>,
    /// Whether the fallback backend played the last poll.
    gc_playing: bool,
    /// The registered fallback pad backend (the platform's GameController reader).
    fallback: Option<&'static dyn gamepad::fallback::FallbackBackend>,
}

/// `pad status`'s line for a controller. `uuid` is the id an SDL mapping row starts with, so a
/// report says which row a pad needs; `mapping_source` says whether one was found.
fn controller_status(
    id: gilrs::GamepadId,
    pad: &gilrs::Gamepad,
    active: Option<gilrs::GamepadId>,
) -> Value {
    json!({
        "name": pad.name(),
        "vendor": pad.vendor_id(),
        "product": pad.product_id(),
        "mapping_source": mapping_source(pad),
        "uuid": uuid_hex(pad.uuid()),
        "active": active == Some(id),
    })
}

/// Where gilrs took a pad's layout from, as `pad status` and the log name it.
fn mapping_source(pad: &gilrs::Gamepad) -> &'static str {
    match pad.mapping_source() {
        gilrs::MappingSource::SdlMappings => "sdl",
        gilrs::MappingSource::Driver => "driver",
        gilrs::MappingSource::None => "none",
    }
}

fn uuid_hex(uuid: [u8; 16]) -> String {
    uuid.iter().map(|b| format!("{b:02x}")).collect()
}

/// A pad as the log names it: what `pad status` lists for it, so a player's `latest.log` alone
/// says which pads the system handed the game and whether a mapping row was found for each.
fn describe(pad: &gilrs::Gamepad) -> String {
    pad_line(
        pad.name(),
        pad.os_name(),
        pad.vendor_id().zip(pad.product_id()),
        mapping_source(pad),
        pad.uuid(),
    )
}

fn pad_line(
    name: &str,
    os_name: &str,
    ids: Option<(u16, u16)>,
    mapping: &str,
    uuid: [u8; 16],
) -> String {
    let ids = ids.map_or_else(
        || "no ids".to_owned(),
        |(vendor, product)| format!("{vendor:04x}:{product:04x}"),
    );
    // A mapping row gives the pad its own name: the system's says what was plugged in.
    let listed = if os_name == name {
        String::new()
    } else {
        format!(", listed as {os_name}")
    };
    format!(
        "{name} ({ids}, mapping {mapping}, uuid {}{listed})",
        uuid_hex(uuid)
    )
}

/// Open gilrs and say in the log what it sees: that the reader started, then a `Controller
/// connected:` line for each pad already there. A log with the first line and none of the second
/// is a pad the system never handed over. It also says when the pads' own output is switched
/// off, so a log shows the switch was read. `None` on a platform without gilrs (or a Linux
/// without udev): controllers stay off and the game runs as before.
fn open_reader() -> Option<gilrs::Gilrs> {
    match gilrs_builder().build() {
        Ok(gilrs) => {
            log::info!(
                "Controller reader started: {} connected",
                gilrs.gamepads().count()
            );
            if !horizon_dualsense::output_allowed() {
                log::info!(
                    "Controller output off ({}=0): no pad is opened for writing; \
                     vibration still goes through gilrs",
                    horizon_dualsense::OUTPUT_SWITCH
                );
            }
            for (_, pad) in gilrs.gamepads() {
                log::info!("Controller connected: {}", describe(&pad));
            }
            Some(gilrs)
        }
        Err(gilrs::Error::NotImplemented(_)) => {
            log::info!("Controller reader unavailable: gilrs has no backend on this system");
            None
        }
        Err(e) => {
            log::warn!("Horizon: controllers are unavailable: {e}");
            None
        }
    }
}

/// The log's line for the first input a pad sends ([`touched`]: a press, or a stick or trigger
/// pushed far enough). With `Controller connected:` and no such line after a button was pressed,
/// the pad is listed and its input doesn't reach the game.
fn log_first_input(heard: &mut Vec<gilrs::GamepadId>, id: gilrs::GamepadId, pad: &gilrs::Gamepad) {
    if !heard.contains(&id) {
        heard.push(id);
        log::info!("Controller first input: {}", describe(pad));
    }
}

impl Devices {
    /// The pad's own output goes (the pad did, or its link): the next one must be told what to
    /// show again.
    fn drop_xbox_output(&mut self) {
        self.xbox_output = None;
        self.shown_light = None;
    }

    /// The hardware part of `pad status`.
    fn status(&self) -> Value {
        let pads: Vec<Value> = match (&self.gilrs, &self.routed) {
            (Some(g), _) => g
                .gamepads()
                .map(|(id, p)| controller_status(id, &p, self.active))
                .collect(),
            (None, Some(routed)) => routed.clone(),
            (None, None) => Vec::new(),
        };
        #[cfg_attr(not(target_os = "macos"), allow(unused_mut))]
        let mut status = json!({
            "backend": self.gilrs.is_some() || self.routed.is_some(),
            "controllers": pads,
            "dualsense_output": self.output.as_ref().and_then(|o| o.open()).map(|t| format!("{t:?}")),
            "pad_output": self.xbox_output.as_ref().and_then(|o| o.open()).map(|t| format!("{t:?}")),
            "trigger_effects": self.shown.map(|s| s.triggers),
        });
        // The pads the fallback backend reads, for `pad status`.
        status["gamecontroller"] = json!(self.gc_names);
        status
    }
}

fn gilrs_button(button: Button) -> gilrs::Button {
    use gilrs::Button as G;
    match button {
        Button::South => G::South,
        Button::East => G::East,
        Button::West => G::West,
        Button::North => G::North,
        Button::LeftBumper => G::LeftTrigger,
        Button::RightBumper => G::RightTrigger,
        Button::LeftTrigger => G::LeftTrigger2,
        Button::RightTrigger => G::RightTrigger2,
        Button::Select => G::Select,
        Button::Start => G::Start,
        Button::LeftStick => G::LeftThumb,
        Button::RightStick => G::RightThumb,
        Button::DPadUp => G::DPadUp,
        Button::DPadDown => G::DPadDown,
        Button::DPadLeft => G::DPadLeft,
        Button::DPadRight => G::DPadRight,
    }
}

fn is_dualsense(pad: &gilrs::Gamepad) -> bool {
    matches!((pad.vendor_id(), pad.product_id()),
        (Some(vendor), Some(product)) if horizon_dualsense::is_dualsense(vendor, product))
}

/// Whether a pad is a DualShock 4, whose lightbar its own output sets (docs/controllers.md).
fn is_dualshock(pad: &gilrs::Gamepad) -> bool {
    matches!((pad.vendor_id(), pad.product_id()),
        (Some(vendor), Some(product)) if horizon_dualsense::dualshock::is_dualshock(vendor, product))
}

/// Whether the game tries a pad's own output for it. On Windows, Windows.Gaming.Input drives the
/// four motors of any Xbox-style pad it lists, Microsoft's or not (a GameSir, an 8BitDo in Xbox
/// mode), so every pad that isn't a DualSense (which has its own output) rides that path; one WGI
/// can't reach leaves the link closed and gilrs' force feedback plays instead. Elsewhere
/// Microsoft's Xbox One ids and Sony's DualShock 4s are known to take their own reports. The name
/// is older than the DualShock 4 here and stays: `internals.json`, the mod API, may gain entries
/// but never lose one (docs/layers.md#mod-points-stay-put).
#[cfg(windows)]
fn is_xbox_pad(pad: &gilrs::Gamepad) -> bool {
    !is_dualsense(pad)
}

#[cfg(not(windows))]
fn is_xbox_pad(pad: &gilrs::Gamepad) -> bool {
    matches!((pad.vendor_id(), pad.product_id()),
        (Some(vendor), Some(product))
            if xbox::is_xbox_one(vendor, product)
                || horizon_dualsense::dualshock::is_dualshock(vendor, product))
}

/// The pad `id` as the Xbox writer names it: its ids, and which of several identical pads it is
/// in the system's order, so the writer opens this pad and not the first one there is.
fn xbox_target(gilrs: &gilrs::Gilrs, id: PadId) -> Option<xbox::Target> {
    let pad = gilrs.connected_gamepad(id)?;
    let (vendor, product) = (pad.vendor_id()?, pad.product_id()?);
    let mut index = 0;
    for (other, same) in gilrs.gamepads() {
        if other == id {
            return Some(xbox::Target::new(vendor, product, index));
        }
        if (same.vendor_id(), same.product_id()) == (Some(vendor), Some(product)) {
            index += 1;
        }
    }
    None
}

/// SDL rows gilrs' bundled DB is missing (or only ships for Windows). Newer
/// than the crate's copy; `GilrsBuilder::add_mappings` prefers these. The
/// Ultimate 2's Linux/BT rows put the right stick on a2/a3 — without them
/// look never moves (#4343).
const EXTRA_SDL_MAPPINGS: &str = concat!(
    "03000000c82d00001260000011010000,8BitDo Ultimate 2,a:b0,b:b1,back:b10,dpdown:h0.4,dpleft:h0.8,dpright:h0.2,dpup:h0.1,guide:b12,leftshoulder:b6,leftstick:b13,lefttrigger:a5,leftx:a0,lefty:a1,paddle1:b17,paddle2:b16,paddle3:b2,paddle4:b5,rightshoulder:b7,rightstick:b14,righttrigger:a4,rightx:a2,righty:a3,start:b11,x:b3,y:b4,platform:Linux,\n",
    "05000000c82d00001260000001000000,8BitDo Ultimate 2,a:b0,b:b1,back:b10,dpdown:h0.4,dpleft:h0.8,dpright:h0.2,dpup:h0.1,guide:b12,leftshoulder:b6,leftstick:b13,lefttrigger:a5,leftx:a0,lefty:a1,paddle1:b17,paddle2:b16,paddle3:b2,paddle4:b5,rightshoulder:b7,rightstick:b14,righttrigger:a4,rightx:a2,righty:a3,start:b11,x:b3,y:b4,platform:Linux,\n",
    "03000000c82d00000b31000014010000,8BitDo Ultimate 2,a:b0,b:b1,back:b6,dpdown:h0.4,dpleft:h0.8,dpright:h0.2,dpup:h0.1,guide:b8,leftshoulder:b4,leftstick:b9,lefttrigger:a2,leftx:a0,lefty:a1,rightshoulder:b5,rightstick:b10,righttrigger:a5,rightx:a3,righty:a4,start:b7,x:b2,y:b3,platform:Linux,\n",
);

/// The pad gilrs can make vibrate: the active one, or the same pad's other entry. Windows lists
/// an Xbox pad twice (the WGI gamepad, which has force feedback, and a raw HID one, which has
/// none), and whichever last sent input is the one the game reads.
fn ff_pad(gilrs: &gilrs::Gilrs, id: PadId) -> PadId {
    let Some(pad) = gilrs.connected_gamepad(id) else {
        return id;
    };
    if pad.is_ff_supported() {
        return id;
    }
    let device = (pad.vendor_id(), pad.product_id());
    gilrs
        .gamepads()
        .find(|(_, other)| {
            other.is_ff_supported() && (other.vendor_id(), other.product_id()) == device
        })
        .map_or(id, |(other, _)| other)
}

/// A vibration on pad `id` through gilrs' force feedback, kept alive until its end. Platforms
/// without it (gilrs on macOS) skip it.
fn play_pulse(
    gilrs: &mut gilrs::Gilrs,
    id: PadId,
    pulse: gamepad::Pulse,
) -> Option<(gilrs::ff::Effect, Instant)> {
    if !gilrs
        .connected_gamepad(id)
        .is_some_and(|g| g.is_ff_supported())
    {
        return None;
    }
    use gilrs::ff::{BaseEffect, BaseEffectType, EffectBuilder, Repeat, Replay, Ticks};
    let length = Ticks::from_ms(pulse.millis);
    let motor = |kind| BaseEffect {
        kind,
        scheduling: Replay {
            play_for: length,
            ..Default::default()
        },
        envelope: Default::default(),
    };
    let magnitude = |v: f32| (v.clamp(0.0, 1.0) * f32::from(u16::MAX)) as u16;
    let effect = EffectBuilder::new()
        .add_effect(motor(BaseEffectType::Strong {
            magnitude: magnitude(pulse.strong),
        }))
        .add_effect(motor(BaseEffectType::Weak {
            magnitude: magnitude(pulse.weak),
        }))
        .repeat(Repeat::For(length))
        .gamepads(&[id])
        .finish(gilrs);
    match effect.and_then(|e| e.play().map(|()| e)) {
        Ok(effect) => Some((
            effect,
            Instant::now() + Duration::from_millis(u64::from(pulse.millis) + 50),
        )),
        Err(e) => {
            log::debug!("Horizon: controller vibration: {e}");
            None
        }
    }
}

/// The steps an Xbox One pad's own output plays, with the triggers zeroed when the player turned
/// Impulse Triggers off. A broken block starts its handles 150 ms before adding the triggers; a
/// hit gives its weaker-feeling grips 220 ms. On a wired pad, starting all four together made the
/// immediate trigger motors mask the slower grips. The handles stay on when the triggers enter.
/// The player's two strengths scale the handles and the triggers apart.
fn xbox_steps(
    rumble: Rumble,
    impulse: bool,
    vibration: f32,
    impulse_strength: f32,
) -> Vec<(xbox::Motors, Duration)> {
    let triggers = |pulse: gamepad::Pulse| {
        if impulse { pulse.triggers } else { [0.0; 2] }
    };
    if matches!(rumble, Rumble::Hurt(_) | Rumble::BlockBroken)
        && let Some(p) = rumble.pulse()
    {
        let mut p = p.scaled(vibration, impulse_strength);
        if !impulse {
            // Turning the trigger motors off must not make the whole event faint. Give both
            // handles the maximum selected by the main vibration-strength slider; at 100% this
            // is the pad's full grip output, while lower player settings keep their squared
            // response curve.
            let handles = vibration.clamp(0.0, 1.0).powi(2);
            p.strong = p.strong.max(handles);
            p.weak = p.weak.max(handles);
        }
        let lead = p.millis.min(if matches!(rumble, Rumble::Hurt(_)) {
            220
        } else {
            150
        });
        let handles = xbox::Motors::levels(p.strong, p.weak, [0.0; 2]);
        let all = xbox::Motors::levels(p.strong, p.weak, triggers(p));
        let mut steps = vec![(handles, Duration::from_millis(u64::from(lead)))];
        if p.millis > lead {
            steps.push((all, Duration::from_millis(u64::from(p.millis - lead))));
        }
        return steps;
    }
    rumble
        .shape()
        .into_iter()
        .map(|step| {
            let step = step.scaled(vibration, impulse_strength);
            (
                xbox::Motors::levels(step.strong, step.weak, triggers(step)),
                Duration::from_millis(u64::from(step.millis)),
            )
        })
        .collect()
}

/// The one way to open gilrs: each reader needs the extra rows.
fn gilrs_builder() -> gilrs::GilrsBuilder {
    gilrs::GilrsBuilder::new().add_mappings(EXTRA_SDL_MAPPINGS)
}

impl Pads {
    /// Open gilrs on first use. A platform without it (or a Linux without
    /// udev) leaves controllers off; the game runs as before.
    fn start(&mut self) {
        if self.devices.started {
            return;
        }
        self.devices.started = true;
        self.devices.gilrs = open_reader();
        self.devices.opened = Some(Instant::now());
        // The platform's fallback backend, resolved once when the reader opens.
        self.devices.fallback = gamepad::fallback::backend();
        if let Some(gilrs) = &self.devices.gilrs {
            self.devices
                .known
                .extend(gilrs.gamepads().map(|(id, _)| id));
        }
    }

    /// Splitscreen reads the pads for every player (`PadRouter`): this game's own gilrs closes, or
    /// its events would queue up unread. It opens again if this game reads the pads itself.
    /// While several play, the router plays their rumble (`PadRouter::play_rumbles`), and nobody
    /// gets adaptive triggers or the lightbar: it has no output path for those yet.
    pub(in crate::game) fn release_hardware(&mut self) {
        if self.devices.started {
            // Its ids mean nothing to the next reader; the router's outlive this.
            if let Some(id) = self.devices.gilrs.take().and(self.played.pad()) {
                self.played.gone(id);
            }
            self.devices.started = false;
            self.devices.active = None;
            self.devices.known.clear();
            self.devices.heard.clear();
            self.device = None;
            self.devices.rumbles.clear();
            self.devices.dualsense = false;
            self.devices.output = None;
            self.devices.xbox = false;
            self.devices.dualshock = false;
            self.devices.drop_xbox_output();
            self.devices.opened = None;
            self.devices.gamecontroller = false;
            self.devices.gc_names.clear();
            self.devices.gc_heard.clear();
            self.devices.gc_playing = false;
            self.devices.shown = None;
        }
    }

    /// The pad last touched.
    pub(super) fn active(&self) -> Option<PadId> {
        self.devices.active
    }

    /// Drain gilrs' events and read the active pad (opening gilrs the first time).
    pub(super) fn read(&mut self) -> PadState {
        self.start();
        let Some(gilrs) = self.devices.gilrs.as_mut() else {
            return PadState::default();
        };
        let active = self.devices.active;
        self.peaks = [[0.0; 2]; 2];
        self.seen = gamepad::Seen::default();
        while let Some(gilrs::Event { id, event, .. }) = gilrs.next_event() {
            use gilrs::EventType as E;
            // The furthest each stick of the active pad leant between the events, which a read
            // after them all misses (`Pads::peaks`).
            if matches!(event, E::AxisChanged(..))
                && let Some(cur) = self.devices.active
                && joycon_pair::same_pair(cur, id, gilrs)
            {
                let state = state_for_id(gilrs, cur);
                keep_peaks(&mut self.peaks, [state.left, state.right]);
            }
            match event {
                E::Connected => {
                    log::info!("Controller connected: {}", describe(&gilrs.gamepad(id)));
                    // Some backends report the controllers already there as they open.
                    if !self.devices.known.contains(&id) {
                        self.devices.known.push(id);
                        let pad = gilrs.gamepad(id);
                        let style = GlyphStyle::of_device(pad.vendor_id(), pad.product_id());
                        self.connections.push(Connection::Connected(style));
                    }
                    if let Some(output) = &self.devices.output {
                        output.scan();
                    }
                    // The pad may have moved to its other link (cable ↔ Bluetooth). A handle to
                    // the old one keeps accepting writes and buzzes nothing, so drop it and open
                    // the pad afresh: `pad_output_frame` starts a new link while this pad plays.
                    self.devices.xbox_output = None;
                    self.devices.shown_light = None;
                }
                E::Disconnected => {
                    log::info!("Controller disconnected: {}", describe(&gilrs.gamepad(id)));
                    self.devices.known.retain(|known| *known != id);
                    self.played.gone(id);
                    self.devices.heard.retain(|heard| *heard != id);
                    let was_active_pair = self
                        .devices
                        .active
                        .is_some_and(|cur| joycon_pair::same_pair(cur, id, gilrs));
                    self.connections.push(Connection::Disconnected {
                        active: was_active_pair,
                    });
                    if was_active_pair {
                        self.devices.active = None;
                        // It may be back under its id before this read ends.
                        self.seen = gamepad::Seen::broken();
                        self.menu.armed = None;
                        self.radial.cancel();
                        self.menu.stop_craft();
                    }
                    if let Some(output) = &self.devices.output {
                        output.scan();
                    }
                    // The pad may have moved to its other link (cable ↔ Bluetooth). A handle to
                    // the old one keeps accepting writes and buzzes nothing, so drop it and open
                    // the pad afresh: `pad_output_frame` starts a new link while this pad plays.
                    self.devices.xbox_output = None;
                    self.devices.shown_light = None;
                }
                _ => {}
            }
            if touched(&event, &gilrs.gamepad(id)) {
                let same_logical = self
                    .devices
                    .active
                    .is_some_and(|cur| joycon_pair::same_pair(cur, id, gilrs));
                if !same_logical {
                    self.devices.active = Some(id);
                }
                log_first_input(&mut self.devices.heard, id, &gilrs.gamepad(id));
            }
            let Some(cur) = self.devices.active else {
                continue;
            };
            if !joycon_pair::same_pair(cur, id, gilrs) {
                continue;
            }
            if active != Some(cur) {
                // It took over from another pad.
                self.seen = gamepad::Seen::broken();
            }
            if moves(&event) {
                self.seen.see(&state_for_id(gilrs, cur));
            }
        }
        // A pad gilrs lists but never feeds events to is read through the registered
        // fallback backend once its silence runs out; a pad that talks again takes its
        // input back.
        if let Some(fallback) = self.devices.fallback {
            if self.devices.active.is_some() {
                // The pad talking again is the only input this game honours now: the
                // GameController pad's held buttons and opened menus do not carry over.
                if std::mem::take(&mut self.devices.gc_playing) {
                    self.seen = gamepad::Seen::broken();
                    self.menu.armed = None;
                    self.radial.cancel();
                    self.menu.stop_craft();
                }
                self.devices.gamecontroller = false;
            }
            let quiet = self
                .devices
                .opened
                .is_some_and(|opened| opened.elapsed() > SILENCE);
            if self.devices.gamecontroller || (quiet && self.devices.active.is_none()) {
                if let Some((state, name)) = fallback.poll() {
                    if !self.devices.gamecontroller {
                        self.devices.gamecontroller = true;
                        fallback.log_adopted(name.as_deref());
                        if let Some(name) = name.as_deref() {
                            if !self.devices.gc_heard.contains(&name.to_owned()) {
                                self.devices.gc_heard.push(name.to_owned());
                            }
                            // Glyphs follow the pad the way a gilrs pad's do, on every adoption.
                            self.style = style_of(name);
                            self.device = Some(Device {
                                name: name.to_owned(),
                                vendor: None,
                                product: None,
                            });
                        }
                    }
                    self.devices.gc_names.clear();
                    if let Some(name) = &name {
                        self.devices.gc_names.push(name.clone());
                    }
                    keep_peaks(&mut self.peaks, [state.left, state.right]);
                    self.seen.see(&state);
                    self.devices.gc_playing = true;
                    return state;
                }
                if std::mem::take(&mut self.devices.gc_playing) {
                    self.seen = gamepad::Seen::broken();
                    self.menu.armed = None;
                    self.radial.cancel();
                    self.menu.stop_craft();
                }
                self.devices.gamecontroller = false;
                self.devices.gc_names.clear();
            }
        }
        // Another pad, or none: its A going away isn't a release.
        if self.devices.active != active {
            self.menu.armed = None;
            self.radial.cancel();
            self.menu.stop_craft();
            // The output follows the pad in use: a new one must not keep writing to the old.
            self.devices.xbox_output = None;
            self.devices.shown_light = None;
        }
        let Some(pad) = self
            .devices
            .active
            .and_then(|id| gilrs.connected_gamepad(id))
        else {
            // Before any pad is touched (the virtual pad playing), a DualSense still shows it.
            self.devices.dualsense = gilrs.gamepads().any(|(_, pad)| is_dualsense(&pad));
            self.devices.xbox = gilrs.gamepads().any(|(_, pad)| is_xbox_pad(&pad));
            self.devices.dualshock = gilrs.gamepads().any(|(_, pad)| is_dualshock(&pad));
            // `Target::ANY` finds only Xbox One pads, so a lone DualShock 4 is named outright.
            self.devices.xbox_target = gilrs
                .gamepads()
                .find(|(_, pad)| !self.devices.xbox && is_dualshock(pad))
                .and_then(|(id, _)| xbox_target(gilrs, id))
                .unwrap_or(xbox::Target::ANY);
            self.device = gilrs.gamepads().next().map(|(_, pad)| device_of(&pad));
            return PadState::default();
        };
        self.device = Some(device_of(&pad));
        self.style = GlyphStyle::of_device(pad.vendor_id(), pad.product_id());
        self.devices.dualsense = is_dualsense(&pad);
        self.devices.xbox = is_xbox_pad(&pad);
        self.devices.dualshock = is_dualshock(&pad);
        self.devices.xbox_target = self
            .devices
            .active
            .and_then(|id| xbox_target(gilrs, id))
            .unwrap_or(xbox::Target::ANY);
        self.devices
            .active
            .map_or_else(PadState::default, |id| state_for_id(gilrs, id))
    }
}

/// What `id`'s events passed through, begun at its first.
fn seen_by(seen: &mut Vec<(PadId, gamepad::Seen)>, id: PadId) -> &mut gamepad::Seen {
    let i = match seen.iter().position(|(pad, _)| *pad == id) {
        Some(i) => i,
        None => {
            seen.push((id, gamepad::Seen::default()));
            seen.len() - 1
        }
    };
    &mut seen[i].1
}

/// The event can change what `state_of` reads.
fn moves(event: &gilrs::EventType) -> bool {
    use gilrs::EventType as E;
    matches!(
        event,
        E::ButtonPressed(..) | E::ButtonReleased(..) | E::ButtonChanged(..) | E::AxisChanged(..)
    )
}

/// The furthest each stick leant: `sticks` (left, right) where they lean further than `peaks`.
fn keep_peaks(peaks: &mut [[f32; 2]; 2], sticks: [[f32; 2]; 2]) {
    use horizon_client_input::radial::stick_length;
    for (peak, stick) in peaks.iter_mut().zip(sticks) {
        if stick_length(stick) > stick_length(*peak) {
            *peak = stick;
        }
    }
}

/// How far a stick or trigger has to go for its pad to become the active one.
const TAKEOVER: f32 = 0.5;

/// Whether this pad has a stick on Z, where most pads have triggers.
fn z_is_a_stick(pad: &gilrs::Gamepad) -> bool {
    hid_layout::right_stick_on_z(pad)
        || (pad.mapping_source() != gilrs::MappingSource::SdlMappings
            && (pad.vendor_id(), pad.product_id())
                == (
                    Some(gamepad::BITDO_ULTIMATE2_VID_PID.0),
                    Some(gamepad::BITDO_ULTIMATE2_VID_PID.1),
                ))
}

/// Whether an axis this far along means someone is using its pad. Z and axes gilrs has no name for
/// can be triggers, which rest at -1, so only their pulled end counts: touching an idle pad's
/// trigger mustn't take over from the pad in use.
fn axis_takes_over(axis: gilrs::Axis, value: f32, z_is_a_stick: bool) -> bool {
    use gilrs::Axis as A;
    match axis {
        A::LeftZ | A::RightZ if z_is_a_stick => value.abs() > TAKEOVER,
        A::LeftZ | A::RightZ | A::Unknown => value > TAKEOVER,
        _ => value.abs() > TAKEOVER,
    }
}

/// Whether an event is someone using its pad: a press, or a stick or trigger pushed far enough.
/// It makes the pad the active one, and it is what the log's first-input line waits for.
fn touched(event: &gilrs::EventType, pad: &gilrs::Gamepad) -> bool {
    use gilrs::EventType as E;
    match *event {
        E::ButtonPressed(..) => true,
        E::AxisChanged(axis, value, _) => axis_takes_over(axis, value, z_is_a_stick(pad)),
        E::ButtonChanged(_, value, _) => value > TAKEOVER,
        _ => false,
    }
}

/// The glyph family a fallback pad belongs to, from the vendor name it
/// reports (the backend gives no USB ids).
fn style_of(name: &str) -> GlyphStyle {
    let name = name.to_ascii_lowercase();
    if name.contains("sony") || name.contains("playstation") {
        GlyphStyle::PlayStation
    } else if name.contains("nintendo") {
        GlyphStyle::Nintendo
    } else {
        GlyphStyle::Xbox
    }
}

/// What the controller settings say about a pad.
fn device_of(pad: &gilrs::Gamepad) -> Device {
    Device {
        name: pad.name().to_owned(),
        vendor: pad.vendor_id(),
        product: pad.product_id(),
    }
}

/// The state for `id`, merging both halves when `id` is part of a split Joy-Con pair.
fn state_for_id(gilrs: &gilrs::Gilrs, id: PadId) -> PadState {
    if let Some((left_id, right_id)) = joycon_pair::pair_ids(id, gilrs) {
        let left = gilrs.gamepad(left_id);
        let right = gilrs.gamepad(right_id);
        return joycon_pair::merge(
            &state_of(&left),
            &state_of(&right),
            sdl_row::uses_sideways_joycon_row(&left),
            sdl_row::uses_sideways_joycon_row(&right),
        );
    }
    state_of(&gilrs.gamepad(id))
}

/// A pad's buttons, sticks and triggers now.
fn state_of(pad: &gilrs::Gamepad) -> PadState {
    let mut state = PadState::default();
    let crossed = face_buttons::crossed(pad);
    for button in Button::ALL {
        if !matches!(button, Button::LeftTrigger | Button::RightTrigger) {
            let named = face_buttons::named(gilrs_button(button), crossed);
            state.set(button, pad.is_pressed(named));
        }
    }
    [state.left, state.right] = sticks_of(pad);
    state.triggers = triggers::triggers(pad);
    state
}

/// A pad's sticks now (left, right).
fn sticks_of(pad: &gilrs::Gamepad) -> [[f32; 2]; 2] {
    let axis = |a| pad.value(a);
    use gilrs::Axis as A;
    let sdl_mapped = pad.mapping_source() == gilrs::MappingSource::SdlMappings;
    let (left, right) = gamepad::stick_axes(
        [axis(A::LeftStickX), axis(A::LeftStickY)],
        [axis(A::RightStickX), axis(A::RightStickY)],
        axis(A::LeftZ),
        pad.vendor_id(),
        pad.product_id(),
        sdl_mapped,
    );
    let (left, right) = sdl_row::sticks(pad, left, right);
    let right = if hid_layout::right_stick_on_z(pad) {
        hid_layout::right_stick([axis(A::LeftZ), axis(A::RightZ)])
    } else {
        right
    };
    [left, right]
}

/// A controller, as splitscreen tells them apart.
pub(in crate::game) type PadId = gilrs::GamepadId;

/// Splitscreen: one gilrs for every player's game in this process. The split decides which
/// player each pad drives; this reads them.
#[derive(Default)]
pub(in crate::game) struct PadRouter {
    gilrs: Option<gilrs::Gilrs>,
    started: bool,
    /// Vibrations playing while several play, each until its end.
    rumbles: Vec<(gilrs::ff::Effect, Instant)>,
    /// The furthest each pad's sticks leant since the last `events` (`Pads::peaks`).
    peaks: Vec<(PadId, [[f32; 2]; 2])>,
    /// What each pad's events passed through since the last `events` (`Pads::seen`).
    seen: Vec<(PadId, gamepad::Seen)>,
    /// Each player's own output while several play: gilrs' force feedback has no trigger
    /// motors, so a guest's vibration would move the grips alone. One link per pad, dropped
    /// when the pad goes or the router hands the reader back.
    xbox: Vec<(PadId, xbox::Link)>,
    /// The pads whose first input the log has named.
    heard: Vec<PadId>,
}

/// The pad `id` as the Xbox writer names it, if the Xbox path takes it (a DualSense has its own
/// output). `None` for a pad the writer can't drive.
fn xbox_pad_target(gilrs: &gilrs::Gilrs, id: PadId) -> Option<xbox::Target> {
    let pad = gilrs.connected_gamepad(id)?;
    is_xbox_pad(&pad).then(|| xbox_target(gilrs, id)).flatten()
}

impl PadRouter {
    /// Take over the reader P1 already has open, instead of opening a second and closing the
    /// first. A compositor can count who holds a pad to pause its own use of it (KWin's pointer
    /// emulation), and that count goes wrong when readers overlap: gilrs opens a pad twice at
    /// once, which inotify can merge into one event, and closes it twice apart (#9730).
    /// The pad P1 plays with (`Played`), as it takes over: still P1's, whichever was touched in a
    /// menu since. None with P1 on the keyboard and mouse: its pad is offered to join.
    pub(in crate::game) fn adopt(&mut self, pads: &mut Pads) -> Option<PadId> {
        if self.started {
            return None;
        }
        self.gilrs = Some(pads.devices.gilrs.take()?);
        self.started = true;
        // The same reader, the same pads: the log has named these.
        self.heard = std::mem::take(&mut pads.devices.heard);
        pads.played.pad().filter(|id| self.connected(*id))
    }

    /// Play on pad `id` what its player's turn asked for, and let finished vibrations go.
    /// `guest`: the player's game has no output path of its own (a splitscreen guest), so the
    /// router drives the pad's four motors itself; P1, in its turn, drives its own. `impulse` is
    /// that player's Impulse Triggers setting.
    pub(in crate::game) fn play_rumbles(
        &mut self,
        pads: &mut Pads,
        id: Option<PadId>,
        impulse: bool,
        guest: bool,
    ) {
        let now = Instant::now();
        self.rumbles.retain(|(_, end)| *end > now);
        let pulses = std::mem::take(&mut pads.devices.routed_rumbles);
        let Some(id) = id else {
            return;
        };
        // P1's turn lends its game the pad's own output, which plays the pulse on all four
        // motors already: opening the pad a second time here would fight it.
        if !guest || pads.devices.xbox_output.is_some() {
            if !pulses.is_empty()
                && let Some(gilrs) = self.gilrs.as_mut()
            {
                self.rumbles
                    .extend(pulses.into_iter().filter_map(|p| play_pulse(gilrs, id, p)));
            }
            return;
        }
        // With impulse motors disabled, use gilrs' native force-feedback path for the grips.
        // Sending a four-channel Windows state with two channels zero produced much weaker
        // handles across several Xbox pads than their normal grip-only driver path.
        if !impulse && cfg!(windows) {
            if let Some(gilrs) = self.gilrs.as_mut() {
                self.rumbles
                    .extend(pulses.into_iter().filter_map(|p| play_pulse(gilrs, id, p)));
            }
            return;
        }
        let Some(target) = self.gilrs.as_ref().and_then(|g| xbox_pad_target(g, id)) else {
            // A pad the output can't drive (a DualSense without its link): gilrs' force feedback
            // still buzzes its grips.
            if !pulses.is_empty()
                && let Some(gilrs) = self.gilrs.as_mut()
            {
                self.rumbles
                    .extend(pulses.into_iter().filter_map(|p| play_pulse(gilrs, id, p)));
            }
            return;
        };
        // Open the pad on a frame it isn't vibrating too: a link started on the pulse's own
        // frame has to find the pad first, and a slow one would lose that first vibration.
        let index = match self.xbox.iter().position(|(pad, _)| *pad == id) {
            Some(index) => index,
            None => {
                self.xbox.push((id, xbox::Link::start(target)));
                self.xbox.len() - 1
            }
        };
        if pulses.is_empty() {
            return;
        }
        let open = self.xbox[index].1.open().is_some();
        for pulse in &pulses {
            self.xbox[index].1.rumble({
                let lead = pulse.millis.min(150);
                let handles = xbox::Motors::levels(pulse.strong, pulse.weak, [0.0; 2]);
                let all = xbox::Motors::levels(
                    pulse.strong,
                    pulse.weak,
                    if impulse { pulse.triggers } else { [0.0; 2] },
                );
                let mut steps = vec![(handles, Duration::from_millis(u64::from(lead)))];
                if pulse.millis > lead {
                    steps.push((all, Duration::from_millis(u64::from(pulse.millis - lead))));
                }
                steps
            });
        }
        // A link still looking for the pad can't buzz this pulse yet: gilrs' force feedback
        // carries its grips now, and the link plays it too if the pad answers in time.
        if !open && let Some(gilrs) = self.gilrs.as_mut() {
            self.rumbles
                .extend(pulses.into_iter().filter_map(|p| play_pulse(gilrs, id, p)));
        }
    }

    /// Routing ends: P1 gets the reader back, open as it was, and plays on with `owner`.
    pub(in crate::game) fn hand_back(&mut self, pads: &mut Pads, owner: Option<PadId>) {
        self.started = false;
        // Its players' own outputs stop with it: dropping a link stops its motors.
        self.xbox.clear();
        let heard = std::mem::take(&mut self.heard);
        pads.devices.routed = None;
        if let Some(gilrs) = self.gilrs.take() {
            pads.devices.heard = heard;
            pads.devices.gilrs = Some(gilrs);
            pads.devices.started = true;
            pads.devices.active = owner;
            // The hand-back reopens the reader: the fallback's silence clock
            // restarts with it, or a GameController-only pad stays ineligible.
            pads.devices.opened = Some(Instant::now());
        }
    }

    /// Solo play uses this reader's device IDs for feedback too: another pad cannot steal
    /// the active output while its input is being offered to join. Reclaimed after P1's turn.
    pub(in crate::game) fn lend_output(&mut self, pads: &mut Pads, id: PadId) {
        if pads.devices.gilrs.is_some() {
            pads.release_hardware();
        }
        // That player's game opens its own output now: a link kept here would write to the same
        // pad twice (exclusive over HID).
        self.xbox.retain(|(pad, _)| *pad != id);
        if pads.devices.active != Some(id) {
            pads.devices.rumbles.clear();
            pads.devices.output = None;
            pads.devices.drop_xbox_output();
            pads.devices.shown = None;
        }
        pads.devices.dualsense = self
            .gilrs
            .as_ref()
            .and_then(|g| g.connected_gamepad(id))
            .is_some_and(|p| is_dualsense(&p));
        pads.devices.xbox = self
            .gilrs
            .as_ref()
            .and_then(|g| g.connected_gamepad(id))
            .is_some_and(|p| is_xbox_pad(&p));
        pads.devices.dualshock = self
            .gilrs
            .as_ref()
            .and_then(|g| g.connected_gamepad(id))
            .is_some_and(|p| is_dualshock(&p));
        pads.devices.active = Some(id);
        pads.devices.started = true;
        pads.devices.gilrs = self.gilrs.take();
    }

    pub(in crate::game) fn reclaim_output(&mut self, pads: &mut Pads) {
        self.gilrs = pads.devices.gilrs.take();
    }

    /// `pad status` is answered in P1's turn, which can't reach this reader: leave it what the
    /// reader sees. `owner`: the pad driving P1.
    pub(in crate::game) fn report_status(&self, pads: &mut Pads, owner: Option<PadId>) {
        pads.devices.routed = self.gilrs.as_ref().map(|g| {
            g.gamepads()
                .map(|(id, p)| controller_status(id, &p, owner))
                .collect()
        });
    }

    /// The buttons pressed and the controllers gone or back since the last call, in order.
    pub(in crate::game) fn events(&mut self) -> Vec<PadEvent> {
        if !self.started {
            self.started = true;
            self.gilrs = open_reader();
        }
        let Some(gilrs) = self.gilrs.as_mut() else {
            return Vec::new();
        };
        let mut events = Vec::new();
        self.peaks.clear();
        self.seen.clear();
        while let Some(gilrs::Event { id, event, .. }) = gilrs.next_event() {
            if matches!(event, gilrs::EventType::AxisChanged(..)) {
                let sticks = sticks_of(&gilrs.gamepad(id));
                match self.peaks.iter_mut().find(|(pad, _)| *pad == id) {
                    Some((_, peaks)) => keep_peaks(peaks, sticks),
                    None => self.peaks.push((id, sticks)),
                }
            }
            if moves(&event) {
                let state = state_of(&gilrs.gamepad(id));
                seen_by(&mut self.seen, id).see(&state);
            }
            if touched(&event, &gilrs.gamepad(id)) {
                log_first_input(&mut self.heard, id, &gilrs.gamepad(id));
            }
            match event {
                gilrs::EventType::ButtonPressed(pressed, _) => {
                    let crossed = face_buttons::crossed(&gilrs.gamepad(id));
                    if let Some(button) = Button::ALL
                        .into_iter()
                        .find(|&b| face_buttons::named(gilrs_button(b), crossed) == pressed)
                    {
                        events.push(PadEvent::Press(id, button));
                    }
                }
                gilrs::EventType::Disconnected => {
                    log::info!("Controller disconnected: {}", describe(&gilrs.gamepad(id)));
                    // Its own output goes with it: a link on the old one buzzes nothing.
                    self.xbox.retain(|(pad, _)| *pad != id);
                    self.heard.retain(|heard| *heard != id);
                    // The others' links that gave up get their tries back, as the solo reader's.
                    self.xbox.iter().for_each(|(_, link)| link.scan());
                    // It may be back under its id before these events end.
                    *seen_by(&mut self.seen, id) = gamepad::Seen::broken();
                    events.push(PadEvent::Gone(id));
                }
                gilrs::EventType::Connected => {
                    log::info!("Controller connected: {}", describe(&gilrs.gamepad(id)));
                    self.xbox.iter().for_each(|(_, link)| link.scan());
                    events.push(PadEvent::Back(id));
                }
                _ => {}
            }
        }
        events
    }

    fn connected(&self, id: PadId) -> bool {
        self.gilrs
            .as_ref()
            .is_some_and(|g| g.connected_gamepad(id).is_some())
    }

    /// The kind of controller (its maker, model and bus; two of one model share it), to know it
    /// back when it reconnects under a new id; zero when the system doesn't say.
    pub(in crate::game) fn uuid(&self, id: PadId) -> [u8; 16] {
        self.gilrs
            .as_ref()
            .map_or([0; 16], |g| g.gamepad(id).uuid())
    }

    /// The furthest the pad's sticks leant since the last `events`.
    pub(in crate::game) fn peaks(&self, id: PadId) -> [[f32; 2]; 2] {
        self.peaks
            .iter()
            .find(|(pad, _)| *pad == id)
            .map_or([[0.0; 2]; 2], |(_, peaks)| *peaks)
    }

    /// What the pad's events passed through since the last `events`.
    pub(in crate::game) fn seen(&self, id: PadId) -> gamepad::Seen {
        self.seen
            .iter()
            .find(|(pad, _)| *pad == id)
            .map_or_else(Default::default, |(_, seen)| seen.clone())
    }

    /// The pad's state now (released when it is gone).
    pub(in crate::game) fn state(&self, id: PadId) -> PadState {
        self.gilrs
            .as_ref()
            .filter(|g| g.connected_gamepad(id).is_some())
            .map_or_else(PadState::default, |g| state_for_id(g, id))
    }

    /// Its glyphs (Xbox, PlayStation, Nintendo), as `read` finds them for the active pad.
    pub(in crate::game) fn style(&self, id: PadId) -> GlyphStyle {
        self.gilrs
            .as_ref()
            .and_then(|g| g.connected_gamepad(id))
            .map_or(GlyphStyle::Auto, |pad| {
                GlyphStyle::of_device(pad.vendor_id(), pad.product_id())
            })
    }

    pub(in crate::game) fn device(&self, id: PadId) -> Option<Device> {
        self.gilrs
            .as_ref()
            .and_then(|g| g.connected_gamepad(id))
            .map(|pad| device_of(&pad))
    }

    pub(in crate::game) fn name(&self, id: PadId) -> String {
        self.gilrs
            .as_ref()
            .and_then(|g| g.connected_gamepad(id))
            .map_or_else(|| "A controller".into(), |pad| pad.name().to_owned())
    }
}

impl Game<'_> {
    /// Controllers are turned off: dropping the pads' outputs frees their triggers (and the
    /// Xbox pad's handle).
    pub(super) fn pad_output_off(&mut self) {
        self.pad.devices.output = None;
        self.pad.devices.drop_xbox_output();
        self.pad.devices.shown = None;
    }

    /// After each poll: a pad's own output opens once this window has the pad in hand, then
    /// shows what the game is doing; vibrations that are over stop.
    pub(super) fn pad_output_frame(&mut self) {
        if self.pad.devices.dualsense
            && self.pad.in_use
            && self.pad_has_window()
            && self.pad.devices.output.is_none()
        {
            self.pad.devices.output = Some(horizon_dualsense::Link::start());
        }
        if self.pad.devices.xbox
            && self.pad.in_use
            && self.pad_has_window()
            && self.pad.devices.xbox_output.is_none()
        {
            self.pad.devices.xbox_output = Some(xbox::Link::start(self.pad.devices.xbox_target));
        }
        self.pad_haptics();
        self.pad_show();
        let now = Instant::now();
        self.pad.devices.rumbles.retain(|(_, end)| *end > now);
    }

    /// The Xbox pad's HID output, while it is the active pad, open, and this window has focus
    /// (another game on the same pad keeps it otherwise).
    fn pad_xbox_output(&self) -> Option<&xbox::Link> {
        let output = self.pad.devices.xbox_output.as_ref()?;
        (self.pad.devices.xbox && self.pad_has_window() && output.open().is_some())
            .then_some(output)
    }

    /// The DualSense's HID output, while it is the active pad, open, and this window has focus
    /// (another game on the same pad keeps it otherwise).
    fn pad_output(&self) -> Option<&horizon_dualsense::Link> {
        let output = self.pad.devices.output.as_ref()?;
        (self.pad.devices.dualsense && self.pad_has_window() && output.open().is_some())
            .then_some(output)
    }

    /// What the pads show: while playing, the DualSense's triggers feel what their actions do; in
    /// menus, paused, unfocused or with another pad active, they are free. A DualShock 4 shows the
    /// same lightbar colour in its own report.
    fn pad_show(&mut self) {
        if self.pad.devices.output.is_none() && self.pad.devices.xbox_output.is_none() {
            return;
        }
        let playing = self.pad.devices.dualsense
            && self.pad_has_window()
            && self.title.is_none()
            && self.screen == Screen::Playing
            && !self.screen_over_playing()
            && !self.pause;
        let (using, attacking) = if playing {
            self.trigger_feels()
        } else {
            (TriggerFeel::Free, TriggerFeel::Free)
        };
        // The lightbar follows the player; menus keep the last colour.
        let in_world = self.title.is_none();
        let lightbar = match self.player.as_mut().filter(|_| in_world) {
            Some(p) => {
                let max = p.attribute("minecraft:max_health").unwrap_or(20.0) as f32;
                let health = p.health.health() / max.max(1.0);
                self.settings
                    .controller
                    .lightbar
                    .colour(health, self.dim.id())
            }
            None => self
                .pad
                .devices
                .shown
                .and_then(|s| s.lightbar)
                .or(self.pad.devices.shown_light),
        };
        let lights = self.settings.controller.lightbar != gamepad::Lightbar::Off;
        let lightbar = lightbar.filter(|_| lights);
        if self.pad.devices.output.is_some() {
            let state = horizon_dualsense::device::State {
                triggers: trigger_effects::effects(&self.settings.controller, using, attacking),
                lightbar,
                player_leds: lights.then_some(horizon_dualsense::PLAYER_1),
            };
            if self.pad.devices.shown != Some(state)
                && let Some(output) = &self.pad.devices.output
            {
                output.set(state);
                self.pad.devices.shown = Some(state);
            }
        }
        // The DualShock 4's lightbar, while its own output is open: the same colour, in a report
        // of its own. An Xbox One pad ignores it, so this runs only for the DualShock 4. Turning
        // the setting off sends `None`: the writer drops the colour it kept, so later rumble
        // reports leave the lightbar alone instead of showing the old colour again.
        if self.pad.devices.dualshock
            && self.pad.devices.xbox_output.is_some()
            && self.pad.devices.shown_light != lightbar
        {
            if let Some(output) = &self.pad.devices.xbox_output {
                output.light(lightbar);
            }
            self.pad.devices.shown_light = lightbar;
        }
    }

    /// What `key.use` and `key.attack` are doing, for the triggers bound to them.
    fn trigger_feels(&self) -> (TriggerFeel, TriggerFeel) {
        let using = match self.using {
            Some((slot, ticks)) => match self.stack_in(slot) {
                Some(s)
                    if self
                        .items()
                        .get(&s.item)
                        .is_some_and(|i| i.is("minecraft:bow")) =>
                {
                    TriggerFeel::Draw(gamepad::bow_power(ticks))
                }
                // TridentItem.THROW_THRESHOLD_TIME.
                Some(s) if &*s.item == "minecraft:trident" => {
                    TriggerFeel::Draw(ticks as f32 / 10.0)
                }
                Some(s) if &*s.item == "minecraft:crossbow" => {
                    let duration = self
                        .player
                        .as_ref()
                        .map_or(DEFAULT_CROSSBOW_CHARGE_TICKS, |p| {
                            self.crossbow_charge_preview(s, &p.random)
                        });
                    TriggerFeel::Draw(ticks as f32 / duration as f32)
                }
                Some(s) if self.blocks_attacks(s).is_some() => TriggerFeel::Brace,
                _ => TriggerFeel::Free,
            },
            None => self.idle_use_feel(),
        };
        // Creative breaks at once; blocks that can't be broken have a negative hardness.
        let attacking = match &self.mining {
            Some(m) if !self.creative => {
                let state = self.world.block(m.pos[0], m.pos[1], m.pos[2]);
                TriggerFeel::Texture(self.res.facts().get(state).hardness)
            }
            _ => TriggerFeel::Free,
        };
        (using, attacking)
    }

    /// The use trigger while nothing is in use: a loaded crossbow clicks, an item that boosts (a
    /// rocket while gliding, the stick of the mount being ridden) catches, a shield weighs, and
    /// locks while an axe has disabled it.
    fn idle_use_feel(&self) -> TriggerFeel {
        let gliding = self.player.as_ref().is_some_and(|p| p.fall_flying);
        let mount = self
            .riding
            .and_then(|id| self.mobs.iter().find(|m| m.id == id));
        let mount = mount.map_or("", |m| m.kind.id.as_str());
        let feel = |stack: Option<&horizon_client::items::ItemStack>| match stack
            .map(|s| (s, &*s.item))
        {
            Some((s, "minecraft:crossbow")) if s.data().is_some_and(|d| !d.charged.is_empty()) => {
                TriggerFeel::Click
            }
            Some((_, "minecraft:firework_rocket")) if gliding => TriggerFeel::Boost,
            Some((_, "minecraft:carrot_on_a_stick")) if mount == "minecraft:pig" => {
                TriggerFeel::Boost
            }
            Some((_, "minecraft:warped_fungus_on_a_stick")) if mount == "minecraft:strider" => {
                TriggerFeel::Boost
            }
            Some((s, _)) if self.blocks_attacks(s).is_some() => match self.shield_cooldown {
                0 => TriggerFeel::Brace,
                _ => TriggerFeel::Locked,
            },
            _ => TriggerFeel::Free,
        };
        // Use tries the main hand first.
        match feel(self.stack_in(self.selected)) {
            TriggerFeel::Free => feel(self.offhand.as_ref()),
            main => main,
        }
    }

    /// Open the pad's haptics once its output is open over USB (its audio device is there
    /// only then); close them when it goes. Opt-in with `HORIZON_DUALSENSE_HAPTICS=1` until
    /// they are proven on a pad (docs/controllers.md); never for games without sound (tests).
    fn pad_haptics(&mut self) {
        let usb = self.pad.devices.output.as_ref().and_then(|o| o.open())
            == Some(horizon_dualsense::Transport::Usb);
        if !usb {
            self.pad.devices.haptics = None;
            self.pad.devices.haptics_tried = false;
        } else if !self.pad.devices.haptics_tried {
            self.pad.devices.haptics_tried = true;
            if std::env::var_os("HORIZON_DUALSENSE_HAPTICS").is_some_and(|v| v == "1")
                && std::env::var_os("HORIZON_NO_AUDIO").is_none()
            {
                self.pad.devices.haptics = horizon_dualsense::haptics::Haptics::open();
            }
        }
    }

    /// Release the pads' outputs (the game is quitting).
    pub(in crate::game) fn pad_close_output(&mut self) {
        self.pad.devices.haptics = None;
        self.pad.devices.output = None;
        self.pad.devices.drop_xbox_output();
    }

    /// Play a vibration on the active pad: a DualSense through its own report, an Xbox One pad
    /// or a DualShock 4 through its own, else gilrs' force feedback, which platforms without it
    /// (gilrs on macOS) skip. The player's two strengths scale the handles and the impulse
    /// triggers apart, in one place, so every path plays the same pulse (docs/controllers.md
    /// "Rumble").
    pub(super) fn pad_vibrate(&mut self, rumble: Rumble, pulse: gamepad::Pulse) {
        let (vibration, impulse) = {
            let c = &self.settings.controller;
            (c.vibration_strength, c.impulse_strength)
        };
        let pulse = pulse.scaled(vibration, impulse);
        let describe = |path: &str| {
            if std::env::var_os("HORIZON_CONTROLLER_LOG").is_some() {
                log::info!(
                    "Horizon: controller: {} -> {path} (handles {:.2}/{:.2}, triggers {:.2}/{:.2}, strengths {vibration:.2}/{impulse:.2})",
                    rumble.name(),
                    pulse.strong,
                    pulse.weak,
                    pulse.triggers[0],
                    pulse.triggers[1],
                );
            }
        };
        let level = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
        if let Some(haptics) = self
            .pad
            .devices
            .haptics
            .as_ref()
            .filter(|_| self.pad_output().is_some())
        {
            describe("DualSense haptics");
            let steps = rumble.shape().into_iter().map(|step| {
                let step = step.scaled(vibration, impulse);
                (
                    step.strong,
                    step.weak,
                    Duration::from_millis(u64::from(step.millis)),
                )
            });
            haptics.play(&steps.collect::<Vec<_>>());
            return;
        }
        if let Some(output) = self.pad_output() {
            describe("DualSense report");
            let steps = rumble.shape().into_iter().map(|step| {
                let step = step.scaled(vibration, impulse);
                let length = Duration::from_millis(u64::from(step.millis));
                ([level(step.strong), level(step.weak)], length)
            });
            output.rumble(steps.collect());
            return;
        }
        if let Some(output) = self.pad_xbox_output().filter(|_| {
            self.settings.controller.impulse_triggers
                    // macOS (and other non-Windows platforms) has no gilrs force-feedback
                    // backend, so keep the HID grip path even when trigger motors are off.
                    || cfg!(not(windows))
        }) {
            // All four motors go through the pad's own output. The trigger motors have no other
            // path, and the handles ride along so the same pulse can't be cut: gilrs' force
            // feedback may overwrite its state, so one four-channel path owns a pulse while
            // impulse triggers are enabled. On Windows, with them disabled, the code falls
            // through to gilrs' native, stronger grip-only path. A DualShock 4 drops trigger
            // levels: it has no trigger motors.
            describe("pad report");
            output.rumble(xbox_steps(
                rumble,
                self.settings.controller.impulse_triggers,
                vibration,
                impulse,
            ));
            return;
        }
        // Splitscreen's router holds the only reader, and plays this after the player's turn.
        if self.pad.feed.is_some() && self.pad.devices.gilrs.is_none() {
            describe("the splitscreen router");
            self.pad.devices.routed_rumbles.push(pulse);
            return;
        }
        let (Some(gilrs), Some(id)) = (self.pad.devices.gilrs.as_mut(), self.pad.devices.active)
        else {
            describe("nothing: no pad is reading");
            return;
        };
        describe("gilrs force feedback");
        if let Some(playing) = play_pulse(gilrs, ff_pad(gilrs, id), pulse) {
            self.pad.devices.rumbles.push(playing);
        }
    }

    pub(super) fn pad_devices_status(&self) -> Value {
        self.pad.devices.status()
    }
}

#[cfg(test)]
mod one_reader_tests {
    use super::*;

    /// Whether a machine can open gilrs at all; a test without it has nothing to check.
    fn reader() -> Option<gilrs::Gilrs> {
        gilrs_builder().build().ok()
    }

    #[test]
    fn the_router_takes_a_players_rumble_even_with_no_pad_to_play_it_on() {
        let mut pads = Pads::default();
        pads.devices.routed_rumbles.push(gamepad::Pulse {
            strong: 1.0,
            weak: 1.0,
            triggers: [0.0, 0.0],
            millis: 100,
        });
        PadRouter::default().play_rumbles(&mut pads, None, true, true);
        assert!(pads.devices.routed_rumbles.is_empty(), "it can't queue up");
    }

    #[test]
    fn routing_takes_p1s_reader_and_gives_it_back_without_closing_it() {
        let Some(gilrs) = reader() else {
            return;
        };
        let mut pads = Pads::default();
        pads.devices.gilrs = Some(gilrs);
        pads.devices.started = true;
        let mut router = PadRouter::default();

        router.adopt(&mut pads);
        assert!(pads.devices.gilrs.is_none(), "P1 no longer holds it");
        assert!(router.gilrs.is_some(), "the router holds the same reader");
        assert!(router.started, "so the router won't open a second");

        pads.release_hardware();
        router.hand_back(&mut pads, None);
        assert!(router.gilrs.is_none());
        assert!(pads.devices.gilrs.is_some(), "P1 holds it again");
        assert!(pads.devices.started, "so P1 won't open a second");
    }

    /// While the router has the reader, `pad status` still says controllers can be read.
    #[test]
    fn status_sees_the_routers_reader_until_it_comes_back() {
        let Some(gilrs) = reader() else {
            return;
        };
        let mut pads = Pads::default();
        pads.devices.gilrs = Some(gilrs);
        pads.devices.started = true;
        let mut router = PadRouter::default();
        let backend = |pads: &Pads| pads.devices.status()["backend"].as_bool().unwrap();

        router.adopt(&mut pads);
        assert!(!backend(&pads), "nothing reported yet");
        router.report_status(&mut pads, None);
        assert!(backend(&pads), "the router's reader counts");

        router.hand_back(&mut pads, None);
        assert!(pads.devices.routed.is_none(), "P1 reads its own again");
        assert!(backend(&pads));
    }

    #[test]
    fn a_router_with_its_own_reader_leaves_a_lent_ones_owner_alone() {
        let (Some(own), Some(other)) = (reader(), reader()) else {
            return;
        };
        let mut pads = Pads::default();
        pads.devices.gilrs = Some(other);
        let mut router = PadRouter {
            gilrs: Some(own),
            started: true,
            ..Default::default()
        };
        router.adopt(&mut pads);
        assert!(pads.devices.gilrs.is_some());
    }
}

#[cfg(test)]
mod takeover_tests {
    use super::*;
    use gilrs::Axis as A;

    #[test]
    fn an_idle_pads_resting_trigger_doesnt_take_over() {
        for axis in [A::LeftZ, A::RightZ, A::Unknown] {
            assert!(!axis_takes_over(axis, -0.99, false), "{axis:?}");
            assert!(axis_takes_over(axis, 0.9, false), "{axis:?}");
        }
    }

    #[test]
    fn a_stick_takes_over_in_either_direction() {
        for axis in [A::LeftStickX, A::LeftStickY, A::RightStickX, A::RightStickY] {
            assert!(axis_takes_over(axis, -0.9, false), "{axis:?}");
            assert!(axis_takes_over(axis, 0.9, false), "{axis:?}");
            assert!(!axis_takes_over(axis, 0.2, false), "{axis:?}");
        }
    }

    #[test]
    fn a_right_stick_on_z_takes_over_in_either_direction() {
        // An Xbox pad over Bluetooth pushed left, or up.
        assert!(axis_takes_over(A::LeftZ, -0.9, true));
        assert!(axis_takes_over(A::RightZ, -0.9, true));
        assert!(
            !axis_takes_over(A::Unknown, -0.99, true),
            "its triggers rest here"
        );
    }
}

#[cfg(test)]
mod direct_output_tests {
    use super::*;

    #[test]
    fn a_handles_only_pulse_rides_the_pads_own_output_too() {
        // A radial tick moves no trigger. If it stayed on gilrs, its force feedback (triggers
        // always zero) could stop a trigger motor mid-vibration.
        let steps = xbox_steps(Rumble::RadialSlot, true, 1.0, 1.0);
        assert!(!steps.is_empty());
        let motors = steps[0].0;
        assert!(motors.strong > 0 || motors.weak > 0);
        assert_eq!([motors.left_trigger, motors.right_trigger], [0, 0]);
    }

    #[test]
    fn the_trigger_motors_follow_the_pulse_unless_turned_off() {
        let on = xbox_steps(Rumble::BlockBroken, true, 1.0, 1.0);
        assert_eq!([on[0].0.left_trigger, on[0].0.right_trigger], [0, 0]);
        assert_eq!([on[0].0.strong, on[0].0.weak], [179, 166]);
        assert_eq!([on[1].0.left_trigger, on[1].0.right_trigger], [115, 115]);
        assert_eq!([on[1].0.strong, on[1].0.weak], [179, 166]);
        let off = xbox_steps(Rumble::BlockBroken, false, 1.0, 1.0);
        assert!(
            off.iter()
                .all(|(motors, _)| { [motors.left_trigger, motors.right_trigger] == [0, 0] })
        );
        assert_eq!([off[0].0.strong, off[0].0.weak], [255, 255]);
    }

    #[test]
    fn the_strengths_scale_the_grips_and_the_triggers_apart() {
        let full = xbox_steps(Rumble::BlockBroken, true, 1.0, 1.0);
        // Half the handles, a quarter of the triggers, each squared (Pulse::scaled).
        let half = xbox_steps(Rumble::BlockBroken, true, 0.5, 0.25);
        assert_eq!([half[0].0.strong, half[0].0.weak], [45, 41]);
        assert_eq!([half[1].0.left_trigger, half[1].0.right_trigger], [7, 7]);
        // The pulse's length is its own, whatever the strengths.
        assert_eq!(
            half.iter().map(|step| step.1).sum::<Duration>(),
            full.iter().map(|step| step.1).sum::<Duration>()
        );
        // Zero on a strength stops that pair of motors.
        let quiet = xbox_steps(Rumble::BlockBroken, true, 0.0, 0.0);
        assert!(
            quiet
                .iter()
                .all(|(motors, _)| *motors == xbox::Motors::STOP)
        );
    }

    #[test]
    fn a_hit_drives_all_four_motors_hard() {
        let steps = xbox_steps(Rumble::Hurt(4.0), true, 1.0, 1.0);
        assert_eq!(steps.len(), 2);
        assert_eq!(steps[0].1, Duration::from_millis(220));
        assert_eq!(steps[1].1, Duration::from_millis(210));
        assert_eq!([steps[0].0.left_trigger, steps[0].0.right_trigger], [0, 0]);
        assert_eq!([steps[1].0.strong, steps[1].0.weak], [255, 255]);
        assert_eq!(
            [steps[1].0.left_trigger, steps[1].0.right_trigger],
            [166, 166]
        );
    }

    /// The log's line for a pad carries what `pad status` lists (the ids, where the layout came
    /// from, the id a mapping row starts with), and the system's own name when a row renamed it.
    #[test]
    fn the_log_names_a_pad_as_pad_status_does() {
        let uuid = [
            0x03, 0, 0, 0, 0x4c, 0x05, 0, 0, 0xe6, 0x0c, 0, 0, 0x11, 0x81, 0, 0,
        ];
        assert_eq!(
            pad_line(
                "PS5 Controller",
                "DualSense Wireless Controller",
                Some((0x054c, 0x0ce6)),
                "sdl",
                uuid
            ),
            "PS5 Controller (054c:0ce6, mapping sdl, uuid 030000004c050000e60c000011810000, \
             listed as DualSense Wireless Controller)"
        );
        assert_eq!(
            pad_line("Some Pad", "Some Pad", None, "none", [0; 16]),
            "Some Pad (no ids, mapping none, uuid 00000000000000000000000000000000)"
        );
    }
}

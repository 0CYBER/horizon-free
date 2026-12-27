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
mod grips;
mod hid_layout;
mod joycon_pair;
mod sdl_row;
mod steam_sdl;
mod trigger_effects;
mod triggers;

use grips::Grips;
use steam_sdl::rumble;

/// How long quitting waits for the pads' motors to stop: a pad that hangs isn't waited for.
const LAST_STOP: Duration = Duration::from_millis(200);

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
    sdl_only: bool,
    sdl_motor: rumble::Motor,
    /// The pads whose first input the log has named.
    heard: Vec<gilrs::GamepadId>,
    /// Vibration for a pad without an output of its own.
    rumbles: Grips,
    /// Vibration is off, for `PadRouter` to stop what it plays for this player.
    vibration_off: bool,
    /// The pad `PadRouter` last played this player's vibration on.
    routed_pad: Option<PadId>,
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
    /// While `PadRouter` holds this player's pad: the lightbar colour its game worked out this
    /// frame, for the router to send through its own link (a guest has no output of its own).
    routed_light: Option<Option<[u8; 3]>>,
    /// Its HD haptics, on USB: looked for once each time the output opens.
    haptics: Option<horizon_dualsense::haptics::Haptics>,
    haptics_tried: bool,
    /// What it was last told to show.
    shown: Option<horizon_dualsense::device::State>,
    /// While `PadRouter` has the reader and isn't lending it: what `pad status` lists.
    routed: Option<Vec<Value>>,
    /// While `PadRouter` has the reader and isn't lending it: vibrations it hasn't played yet.
    routed_rumbles: Vec<(Rumble, gamepad::Pulse)>,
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
        // SDL3 exposes Steam/Switch-specific buttons; gilrs has no portable equivalents.
        Button::L4 | Button::L5 | Button::R4 | Button::R5 | Button::C | Button::GL | Button::GR => {
            G::Unknown
        }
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
    !is_dualsense(pad) && !rumble::supported(pad.vendor_id(), pad.product_id())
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
    // Windows RawGameController, not the SDL HIDAPI joystick. WGI's default
    // b0 is West and a5 is camera Y; here they are A and the right trigger.
    "03000000de2800000512000000000000,Steam Deck,a:b0,b:b1,x:b2,y:b3,leftshoulder:b4,rightshoulder:b5,back:b6,start:b7,leftstick:b8,rightstick:b9,guide:b10,dpup:h0.1,dpright:h0.2,dpdown:h0.4,dpleft:h0.8,leftx:a0,lefty:a1,rightx:a2,righty:a3,lefttrigger:a4,righttrigger:a5,platform:Windows,\n",
    // These rows mirror SDL's own Triton mappings. In particular,
    // Back is b4 (not b14); b14 is Triton's fourth paddle.
    "03000000de2800000213000000000000,Steam Controller,a:b0,b:b1,x:b2,y:b3,back:b4,guide:b5,start:b6,leftstick:b7,rightstick:b8,leftshoulder:b9,rightshoulder:b10,dpdown:h0.4,dpleft:h0.8,dpright:h0.2,dpup:h0.1,paddle1:b12,paddle2:b13,paddle3:b14,paddle4:b15,misc1:b11,misc2:b16,touchpad:b17,misc3:b19,misc4:b18,misc5:b21,misc6:b20,platform:Windows,\n",
    "03000000de2800000313000000000000,Steam Controller,a:b0,b:b1,x:b2,y:b3,back:b4,guide:b5,start:b6,leftstick:b7,rightstick:b8,leftshoulder:b9,rightshoulder:b10,dpdown:h0.4,dpleft:h0.8,dpright:h0.2,dpup:h0.1,paddle1:b12,paddle2:b13,paddle3:b14,paddle4:b15,misc1:b11,misc2:b16,touchpad:b17,misc3:b19,misc4:b18,misc5:b21,misc6:b20,platform:Windows,\n",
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
            log::warn!("Controller vibration: gilrs refused it: {e}");
            None
        }
    }
}

/// The steps an Xbox One pad's own output plays, with the triggers zeroed when the player turned
/// Impulse Triggers off. A broken block starts its handles 150 ms before adding the triggers; a
/// hit starts all motors immediately. On a wired pad, starting all four together made the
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
        return xbox_pulse(rumble, p, impulse);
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

/// A fresh pulse replaces the previous one. A grip-only lead must never
/// turn a trigger-only pulse into silence or delay the impact of a hit.
fn xbox_pulse(
    rumble: Rumble,
    pulse: gamepad::Pulse,
    impulse: bool,
) -> Vec<(xbox::Motors, Duration)> {
    let motors = xbox::Motors::levels(
        pulse.strong,
        pulse.weak,
        if impulse { pulse.triggers } else { [0.0; 2] },
    );
    let length = Duration::from_millis(u64::from(pulse.millis));
    let lead = Duration::from_millis(150);
    let handles = xbox::Motors::levels(pulse.strong, pulse.weak, [0.0; 2]);
    if matches!(rumble, Rumble::Hurt(_))
        || handles == xbox::Motors::STOP
        || handles == motors
        || length <= lead
    {
        return vec![(motors, length)];
    }
    vec![(handles, lead), (motors, length - lead)]
}

/// The one way to open gilrs: each reader needs the extra rows.
fn gilrs_builder() -> gilrs::GilrsBuilder {
    // gilrs 0.11.2's FF mixer calls WGI SetVibration even with no effects,
    // overwriting GameInput/HID with zeroes every 50 ms. Use on-demand WGI
    // for grip fallback too. The output opt-out still gets gilrs as before.
    gilrs::GilrsBuilder::new()
        .with_force_feedback(!cfg!(windows) || !horizon_dualsense::output_allowed())
        .add_mappings(EXTRA_SDL_MAPPINGS)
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
    /// While several play, the router plays their rumble (`PadRouter::play_rumbles`) and sends
    /// their lightbar (`PadRouter::play_light`); adaptive triggers have no output path there yet.
    pub(in crate::game) fn release_hardware(&mut self) {
        if self.devices.started {
            self.devices.sdl_motor.stop();
            self.devices.sdl_only = false;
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
            self.devices.routed_light = None;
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
        self.devices.sdl_only = false;
        self.peaks = [[0.0; 2]; 2];
        self.seen = gamepad::Seen::default();
        steam_sdl::pump(self.devices.gilrs.as_ref());
        let Some(gilrs) = self.devices.gilrs.as_mut() else {
            if let Some((state, name, vendor, product)) =
                steam_sdl::state_any(&mut self.seen, &mut self.peaks)
            {
                self.devices.sdl_only = rumble::supported(Some(vendor), Some(product));
                self.device = Some(Device {
                    name,
                    vendor: Some(vendor),
                    product: Some(product),
                });
                self.style = GlyphStyle::of_device(Some(vendor), Some(product));
                return state;
            }
            return PadState::default();
        };
        let active = self.devices.active;
        while let Some(gilrs::Event { id, event, .. }) = gilrs.next_event() {
            use gilrs::EventType as E;
            // The furthest each stick of the active pad leant between the events, which a read
            // after them all misses (`Pads::peaks`).
            if matches!(event, E::AxisChanged(..))
                && let Some(cur) = self.devices.active
                && joycon_pair::same_pair(cur, id, gilrs)
                && gilrs_history(gilrs, cur)
            {
                let state = state_for_id(gilrs, cur);
                keep_peaks(&mut self.peaks, [state.left, state.right]);
            }
            match event {
                E::Connected => {
                    steam_sdl::connected(id, &gilrs.gamepad(id));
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
                    steam_sdl::forget(id);
                    log::info!("Controller disconnected: {}", describe(&gilrs.gamepad(id)));
                    self.devices.known.retain(|known| *known != id);
                    self.played.gone(id);
                    self.devices.heard.retain(|heard| *heard != id);
                    self.devices.rumbles.gone(id);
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
            if moves(&event) && gilrs_history(gilrs, cur) {
                self.seen.see(&state_for_id(gilrs, cur));
            }
        }
        // SDL exposes Steam/Switch-specific buttons that may not produce a gilrs
        // event. Select the physical pad from its sampled SDL state as well, so
        // pressing an extra paddle can start input and controller rebinding.
        if self.devices.active.is_none() {
            let ids: Vec<_> = gilrs.gamepads().map(|(id, _)| id).collect();
            for id in ids {
                let state = state_for_pad(gilrs, id);
                if meaningful_input(state) {
                    self.devices.active = Some(id);
                    self.seen = gamepad::Seen::broken();
                    log_first_input(&mut self.devices.heard, id, &gilrs.gamepad(id));
                    break;
                }
            }
        }
        // A Steam/Switch controller may be visible to SDL HIDAPI but absent
        // from gilrs entirely. Keep solo input working in that case too.
        if self.devices.active.is_none()
            && let Some((state, name, vendor, product)) =
                steam_sdl::state_any(&mut self.seen, &mut self.peaks)
        {
            self.devices.sdl_only = rumble::supported(Some(vendor), Some(product));
            self.devices.xbox = false;
            self.devices.dualsense = false;
            self.devices.dualshock = false;
            self.device = Some(Device {
                name,
                vendor: Some(vendor),
                product: Some(product),
            });
            self.style = GlyphStyle::of_device(Some(vendor), Some(product));
            return state;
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
            self.devices.sdl_motor.stop();
            self.menu.drop_held();
            self.radial.cancel();
            // The output follows the pad in use: a new one must not keep writing to the old.
            self.devices.rumbles.stop(|_| true);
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
        let Some(id) = self.devices.active else {
            return PadState::default();
        };
        let state = state_for_pad(gilrs, id);
        steam_sdl::replay(
            id,
            &mut self.seen,
            &mut self.peaks,
            wgi_common(&pad).then(|| state_of(&pad)),
        );
        state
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
        let left_sdl = sdl_row::uses_sideways_joycon_row(&left);
        let right_sdl = sdl_row::uses_sideways_joycon_row(&right);
        let mut state =
            joycon_pair::merge(&state_of(&left), &state_of(&right), left_sdl, right_sdl);
        for (pad, half, sideways) in [
            (left, joycon_pair::Half::Left, left_sdl),
            (right, joycon_pair::Half::Right, right_sdl),
        ] {
            if sideways {
                let pressed = pad
                    .state()
                    .buttons()
                    .filter_map(|(code, data)| data.is_pressed().then_some(code.into_u32()));
                joycon_pair::shoulders(&mut state, half, pressed);
            }
        }
        return state;
    }
    state_of(&gilrs.gamepad(id))
}

/// Prefer SDL's physical Steam/Switch mapping wherever the pad is routed, including splitscreen.
fn state_for_pad(gilrs: &gilrs::Gilrs, id: PadId) -> PadState {
    if let Some(state) = special_state(gilrs, id) {
        return state;
    }
    state_for_id(gilrs, id)
}

fn wgi_common(pad: &gilrs::Gamepad) -> bool {
    cfg!(windows)
        && steam_sdl::is_switch_2(pad.vendor_id(), pad.product_id())
        && pad.mapping_source() == gilrs::MappingSource::SdlMappings
}

fn gilrs_history(gilrs: &gilrs::Gilrs, id: PadId) -> bool {
    !steam_sdl::mapped(id) || wgi_common(&gilrs.gamepad(id))
}

fn special_state(gilrs: &gilrs::Gilrs, id: PadId) -> Option<PadState> {
    let pad = gilrs.connected_gamepad(id)?;
    let switch = steam_sdl::is_switch_2(pad.vendor_id(), pad.product_id());
    if !switch && !steam_sdl::is_steam_physical(pad.vendor_id(), pad.product_id()) {
        return None;
    }
    let mut state = steam_sdl::state_for(gilrs, id, pad.vendor_id(), pad.product_id())?;
    if wgi_common(&pad) {
        // WGI and HIDAPI number the extra buttons differently. Keep the
        // working WGI layout and supplement only the three Pro buttons.
        state = steam_sdl::with_extras(state_of(&pad), state);
    }
    Some(state)
}

// gilrs 0.11 maps misc2 and all paddles to Unknown. Its Windows WGI
// backend still stores each physical button under its own zero-based code.
#[cfg(windows)]
fn wgi_extra(pad: &gilrs::Gamepad, code: gilrs::ev::Code) -> Option<Button> {
    // gilrs uses a nil UUID for the standardized Gamepad interface. Its
    // codes are not the numbered buttons of a RawGameController.
    if pad.uuid() == [0; 16] {
        return None;
    }
    raw_extra(pad.vendor_id()?, pad.product_id()?, code.into_u32())
}

#[cfg(any(windows, test))]
fn raw_extra(vendor: u16, product: u16, code: u32) -> Option<Button> {
    match (vendor, product, code) {
        (0x057e, 0x2069, 20) => Some(Button::C),
        (0x057e, 0x2069, 18) => Some(Button::GR),
        (0x057e, 0x2069, 19) => Some(Button::GL),
        (0x28de, 0x1205 | 0x1302 | 0x1303, 12) => Some(Button::R4),
        (0x28de, 0x1205 | 0x1302 | 0x1303, 13) => Some(Button::L4),
        (0x28de, 0x1205 | 0x1302 | 0x1303, 14) => Some(Button::R5),
        (0x28de, 0x1205 | 0x1302 | 0x1303, 15) => Some(Button::L5),
        _ => None,
    }
}

fn meaningful_input(state: PadState) -> bool {
    state.buttons != 0
        || state.triggers.iter().any(|value| *value > 0.1)
        || state
            .left
            .into_iter()
            .chain(state.right)
            .any(|value| value.abs() > 0.2)
}

/// A pad's buttons, sticks and triggers now.
fn state_of(pad: &gilrs::Gamepad) -> PadState {
    let mut state = PadState::default();
    let crossed = face_buttons::crossed(pad);
    for button in Button::ALL {
        if !matches!(button, Button::LeftTrigger | Button::RightTrigger) {
            let named = face_buttons::named(gilrs_button(button), crossed);
            if named != gilrs::Button::Unknown {
                state.set(button, pad.is_pressed(named));
            }
        }
    }
    [state.left, state.right] = sticks_of(pad);
    state.triggers = triggers::triggers(pad);
    #[cfg(windows)]
    if matches!(
        (pad.vendor_id(), pad.product_id()),
        (Some(0x057e), Some(0x2069)) | (Some(0x28de), Some(0x1205 | 0x1302 | 0x1303))
    ) {
        for (code, data) in pad.state().buttons() {
            if let Some(button) = wgi_extra(pad, code) {
                state.set(button, data.is_pressed());
            }
        }
    }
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
    /// Vibration while several play, for a pad without an output of its own.
    rumbles: Grips,
    /// The furthest each pad's sticks leant since the last `events` (`Pads::peaks`).
    peaks: Vec<(PadId, [[f32; 2]; 2])>,
    /// What each pad's events passed through since the last `events` (`Pads::seen`).
    seen: Vec<(PadId, gamepad::Seen)>,
    /// Each player's own output while several play: gilrs' force feedback has no trigger
    /// motors, so a guest's vibration would move the grips alone. One link per pad, dropped
    /// when the pad goes or the router hands the reader back.
    xbox: Vec<(PadId, xbox::Target, xbox::Link, Instant, u8)>,
    /// The lightbar colour each routed player's pad was last told, so a frame that changes
    /// nothing sends nothing.
    lights: Vec<(PadId, Option<[u8; 3]>)>,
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

    /// The router's own Xbox-class output for pad `id`, opened if the writer can drive it. `None`
    /// for a pad with no routed output of its own (currently a DualSense, or one the writer can't
    /// reach), and with `HORIZON_CONTROLLER_OUTPUT=0`.
    fn link(&mut self, id: PadId) -> Option<usize> {
        if !horizon_dualsense::output_allowed() {
            return None;
        }
        let target = self.gilrs.as_ref().and_then(|g| xbox_pad_target(g, id))?;
        // Open the pad on a frame it isn't vibrating too: a link started on the pulse's own
        // frame has to find the pad first, and a slow one would lose that first vibration.
        Some(match self.xbox.iter().position(|(pad, ..)| *pad == id) {
            Some(index) => {
                let entry = &mut self.xbox[index];
                if entry.1 != target {
                    entry.2.retarget(target);
                    (entry.1, entry.3, entry.4) = (target, Instant::now(), 0);
                    self.lights.retain(|(pad, _)| *pad != id);
                } else if entry.2.open().is_some() {
                    // A recovered link gets a fresh retry budget if it disappears again.
                    entry.4 = 0;
                } else if entry.4 < 5 && entry.3.elapsed() >= Duration::from_secs(1) {
                    entry.2.scan();
                    entry.3 = Instant::now();
                    entry.4 += 1;
                }
                index
            }
            None => {
                self.xbox
                    .push((id, target, xbox::Link::start(target), Instant::now(), 0));
                self.xbox.len() - 1
            }
        })
    }

    /// Play on pad `id` what its player's turn asked for, and let finished vibrations go.
    /// `impulse` is that player's Impulse Triggers setting. A pad whose game already holds its
    /// own output (P1 alone, its output lent) plays there; otherwise the router drives the pad's
    /// four motors itself, since gilrs' force feedback has no trigger motors.
    pub(in crate::game) fn play_rumbles(
        &mut self,
        pads: &mut Pads,
        id: Option<PadId>,
        impulse: bool,
    ) {
        self.rumbles.retain_playing(Instant::now());
        let pulses = std::mem::take(&mut pads.devices.routed_rumbles);
        let last = std::mem::replace(&mut pads.devices.routed_pad, id);
        if last != id || pads.devices.vibration_off {
            pads.devices.sdl_motor.stop();
            self.rumbles.stop(|pad| Some(pad) == last);
        }
        let Some(id) = id else {
            return;
        };
        if let Some(gilrs) = &mut self.gilrs
            && gilrs
                .connected_gamepad(id)
                .is_some_and(|p| rumble::supported(p.vendor_id(), p.product_id()))
        {
            if !pads.devices.vibration_off {
                #[cfg(windows)]
                pads.devices
                    .sdl_motor
                    .resume(&mut self.rumbles, gilrs, Some(id));
                for (_, pulse) in pulses {
                    pads.devices
                        .sdl_motor
                        .play_mapped(&mut self.rumbles, gilrs, id, pulse);
                }
            }
            return;
        }
        // With impulse motors disabled, use native grip feedback even for
        // P1: its game queued the pulse here rather than using the open link.
        // Sending a four-channel Windows state with two channels zero produced much weaker
        // handles across several Xbox pads than their normal grip-only driver path.
        // A DualShock 4 has no trigger motors, and its lightbar holds the link open: two
        // backends on one pad would cut each other off.
        if !impulse && cfg!(windows) && !self.is_dualshock(id) {
            self.play_grips(id, pulses);
            return;
        }
        // P1's turn lends its game the pad's own output. Open, it plays the pulse on all four
        // motors already; not open, grip feedback carries it.
        if let Some(output) = &pads.devices.xbox_output {
            if output.open().is_none() {
                self.play_grips(id, pulses);
            } else if cfg!(windows) {
                self.rumbles.stop(|pad| pad == id);
            }
            return;
        }
        // A pad the output can't drive (a DualSense), or one it hasn't opened (still looking, or
        // Linux without access to its hidraw node): gilrs' force feedback still buzzes its grips.
        // Never both at once: they overwrite each other's state. Where gilrs has no force feedback
        // (macOS), the writer keeps the pulse for the pad it is still opening.
        let Some(index) = self
            .link(id)
            .filter(|&index| self.xbox[index].2.open().is_some() || !self.has_grips(id))
        else {
            self.play_grips(id, pulses);
            return;
        };
        #[cfg(windows)]
        if !pulses.is_empty() {
            self.rumbles.stop(|pad| pad == id);
        }
        for (rumble, pulse) in pulses {
            self.xbox[index]
                .2
                .rumble(xbox_pulse(rumble, pulse, impulse));
        }
    }

    /// Whether gilrs' force feedback reaches pad `id`'s grips.
    fn has_grips(&self, id: PadId) -> bool {
        self.gilrs
            .as_ref()
            .and_then(|g| g.connected_gamepad(id))
            .is_some_and(|pad| pad.is_ff_supported())
    }

    /// Play `pulses` on pad `id`'s grips through force feedback.
    fn play_grips(&mut self, id: PadId, pulses: Vec<(Rumble, gamepad::Pulse)>) {
        if let Some(gilrs) = self.gilrs.as_mut() {
            for (_, pulse) in pulses {
                self.rumbles.play(gilrs, id, pulse);
            }
        }
    }

    /// Whether the router's writer drives pad `id` as a DualShock 4, the one pad whose lightbar
    /// it sets.
    fn is_dualshock(&self, id: PadId) -> bool {
        self.gilrs
            .as_ref()
            .and_then(|g| xbox_pad_target(g, id))
            .is_some_and(|t| horizon_dualsense::dualshock::is_dualshock(t.vendor, t.product))
    }

    /// Hand a routed DualShock 4 player's pad the lightbar colour its game worked out this frame.
    /// A DualSense has no routed lightbar output path yet.
    pub(in crate::game) fn play_light(&mut self, pads: &mut Pads, id: Option<PadId>) {
        let Some(lightbar) = pads.devices.routed_light.take() else {
            return;
        };
        // An Xbox pad has no lightbar: opening its link for one would write STOP over a
        // vibration gilrs is playing.
        let Some(id) = id.filter(|&id| self.is_dualshock(id)) else {
            return;
        };
        let Some(index) = self.link(id) else {
            return;
        };
        let shown = self.lights.iter_mut().find(|(pad, _)| *pad == id);
        if shown
            .as_ref()
            .is_some_and(|(_, colour)| *colour == lightbar)
        {
            return;
        }
        self.xbox[index].2.light(lightbar);
        match shown {
            Some((_, colour)) => *colour = lightbar,
            None => self.lights.push((id, lightbar)),
        }
    }

    /// The game is quitting: let every pad's motors stop.
    pub(in crate::game) fn close_output(&mut self) {
        self.xbox.clear();
        self.rumbles.clear();
        horizon_dualsense::finish(LAST_STOP);
        #[cfg(target_os = "macos")]
        steam_sdl::close();
    }

    /// Routing ends: P1 gets the reader back, open as it was, and plays on with `owner`.
    pub(in crate::game) fn hand_back(&mut self, pads: &mut Pads, owner: Option<PadId>) {
        self.started = false;
        // Its players' own outputs stop with it: dropping a link stops its motors.
        self.xbox.clear();
        self.lights.clear();
        self.rumbles.clear();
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
        self.xbox.retain(|(pad, ..)| *pad != id);
        self.lights.retain(|(pad, _)| *pad != id);
        // The pad's own ids, not whichever pad this game last read: a second controller (an Xbox
        // one offered to join) must never take the player's motors and lightbar.
        let target = self
            .gilrs
            .as_ref()
            .and_then(|g| xbox_target(g, id))
            .unwrap_or(xbox::Target::ANY);
        if pads.devices.active != Some(id) || pads.devices.xbox_target != target {
            pads.devices.rumbles.clear();
            pads.devices.output = None;
            pads.devices.drop_xbox_output();
            pads.devices.shown = None;
        }
        pads.devices.xbox_target = target;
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
        steam_sdl::pump(Some(gilrs));
        while let Some(gilrs::Event { id, event, .. }) = gilrs.next_event() {
            let use_gilrs = gilrs_history(gilrs, id);
            if use_gilrs && matches!(event, gilrs::EventType::AxisChanged(..)) {
                let sticks = sticks_of(&gilrs.gamepad(id));
                match self.peaks.iter_mut().find(|(pad, _)| *pad == id) {
                    Some((_, peaks)) => keep_peaks(peaks, sticks),
                    None => self.peaks.push((id, sticks)),
                }
            }
            if use_gilrs && moves(&event) {
                let state = state_of(&gilrs.gamepad(id));
                seen_by(&mut self.seen, id).see(&state);
            }
            if touched(&event, &gilrs.gamepad(id)) {
                log_first_input(&mut self.heard, id, &gilrs.gamepad(id));
            }
            match event {
                gilrs::EventType::ButtonPressed(pressed, _code) => {
                    #[cfg(windows)]
                    if let Some(button) = wgi_extra(&gilrs.gamepad(id), _code) {
                        events.push(PadEvent::Press(id, button));
                        continue;
                    }
                    if pressed == gilrs::Button::Unknown {
                        continue;
                    }
                    let crossed = face_buttons::crossed(&gilrs.gamepad(id));
                    if let Some(button) = Button::ALL
                        .into_iter()
                        .find(|&b| face_buttons::named(gilrs_button(b), crossed) == pressed)
                    {
                        events.push(PadEvent::Press(id, button));
                    }
                }
                gilrs::EventType::Disconnected => {
                    steam_sdl::forget(id);
                    log::info!("Controller disconnected: {}", describe(&gilrs.gamepad(id)));
                    // Its own output goes with it: a link on the old one buzzes nothing.
                    self.xbox.retain(|(pad, ..)| *pad != id);
                    self.lights.retain(|(pad, _)| *pad != id);
                    self.heard.retain(|heard| *heard != id);
                    self.rumbles.gone(id);
                    // The others' links that gave up get their tries back, as the solo reader's.
                    self.xbox.iter().for_each(|(_, _, link, ..)| link.scan());
                    // It may be back under its id before these events end.
                    *seen_by(&mut self.seen, id) = gamepad::Seen::broken();
                    events.push(PadEvent::Gone(id));
                }
                gilrs::EventType::Connected => {
                    steam_sdl::connected(id, &gilrs.gamepad(id));
                    log::info!("Controller connected: {}", describe(&gilrs.gamepad(id)));
                    self.xbox.iter().for_each(|(_, _, link, ..)| link.scan());
                    events.push(PadEvent::Back(id));
                }
                _ => {}
            }
        }
        for (id, pad) in gilrs.gamepads() {
            // A same-model hotplug can invalidate the pairing after the SDL
            // pump. Recheck identity before consuming this frame's history.
            if !steam_sdl::mapped(id)
                && (steam_sdl::is_steam_physical(pad.vendor_id(), pad.product_id())
                    || steam_sdl::is_switch_2(pad.vendor_id(), pad.product_id()))
            {
                let _ = steam_sdl::state_for(gilrs, id, pad.vendor_id(), pad.product_id());
            }
            if steam_sdl::mapped(id) {
                let mut peaks = [[0.0; 2]; 2];
                steam_sdl::replay(
                    id,
                    seen_by(&mut self.seen, id),
                    &mut peaks,
                    wgi_common(&pad).then(|| state_of(&pad)),
                );
                if !wgi_common(&pad) {
                    self.peaks.push((id, peaks));
                }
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
            .map_or_else(PadState::default, |g| state_for_pad(g, id))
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
        self.pad.devices.sdl_motor.stop();
        self.pad.devices.output = None;
        self.pad.devices.drop_xbox_output();
        self.pad.devices.shown = None;
        self.pad.devices.vibration_off = true;
        self.pad.devices.rumbles.stop(|_| true);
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
        self.pad.devices.rumbles.retain_playing(Instant::now());
        self.pad.devices.vibration_off = !self.settings.controller.vibration;
        if self.pad.devices.vibration_off || !self.pad_has_window() {
            self.pad.devices.sdl_motor.stop();
        } else {
            let source = self.pad.source();
            let solo = self.pad.feed.is_none() && self.pad.devices.sdl_only;
            self.pad.devices.sdl_motor.follow(source, solo);
            #[cfg(windows)]
            if let Some(gilrs) = self.pad.devices.gilrs.as_mut() {
                self.pad
                    .devices
                    .sdl_motor
                    .resume(&mut self.pad.devices.rumbles, gilrs, source);
            }
        }
        if self.pad.devices.vibration_off {
            self.pad.devices.rumbles.stop(|_| true);
        }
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
    /// same lightbar colour in its own report. A routed player (a splitscreen guest, or P1 while
    /// the router holds every pad) has no output of its own here: its game still works the colour
    /// out, and `PadRouter::play_light` sends it through the router's link.
    fn pad_show(&mut self) {
        let routed = self.pad.feed.is_some() && self.pad.devices.gilrs.is_none();
        if self.pad.devices.output.is_none() && self.pad.devices.xbox_output.is_none() && !routed {
            return;
        }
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
        if routed {
            // Keep the menu/off fallback for the next routed frame, just as solo play does.
            self.pad.devices.shown_light = lightbar;
            self.pad.devices.routed_light = Some(lightbar);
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
                self.pad.devices.haptics = Some(horizon_dualsense::haptics::Haptics::start());
            }
        }
    }

    /// Release the pads' outputs (the game is quitting).
    pub(in crate::game) fn pad_close_output(&mut self) {
        self.pad.devices.sdl_motor.stop();
        self.pad.devices.haptics = None;
        self.pad.devices.output = None;
        self.pad.devices.drop_xbox_output();
        self.pad.devices.rumbles.clear();
        // Splitscreen's router waits once, for all its players.
        if self.pad.feed.is_none() {
            horizon_dualsense::finish(LAST_STOP);
            #[cfg(target_os = "macos")]
            steam_sdl::close();
        }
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
        // A routed guest queues its pulse for PadRouter, which owns its pad.
        if self.pad.feed.is_none() && self.pad.devices.sdl_only {
            if self.pad_has_window() && self.pad.devices.sdl_motor.play(None, pulse) {
                describe("SDL gamepad");
            } else {
                describe("SDL output unavailable");
            }
            return;
        }
        if let (Some(gilrs), Some(id)) = (&self.pad.devices.gilrs, self.pad.devices.active)
            && gilrs
                .connected_gamepad(id)
                .is_some_and(|p| rumble::supported(p.vendor_id(), p.product_id()))
        {
            if !self.pad_has_window() {
                return;
            }
            if let Some(gilrs) = self.pad.devices.gilrs.as_mut() {
                let sdl = self.pad.devices.sdl_motor.play_mapped(
                    &mut self.pad.devices.rumbles,
                    gilrs,
                    id,
                    pulse,
                );
                describe(if sdl {
                    "SDL gamepad"
                } else {
                    "same-pad force feedback"
                });
            }
            return;
        }
        let level = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
        if let Some(haptics) = self
            .pad
            .devices
            .haptics
            .as_ref()
            .filter(|h| h.is_open() && self.pad_output().is_some())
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
        let direct = self.settings.controller.impulse_triggers
            || self.pad.devices.dualshock
            || cfg!(not(windows));
        #[cfg(windows)]
        if direct && self.pad_xbox_output().is_some() {
            self.pad.devices.rumbles.stop(|_| true);
        }
        if let Some(output) = self.pad_xbox_output().filter(|_| direct) {
            // All four motors go through the pad's own output. The trigger motors have no other
            // path, and the handles ride along so the same pulse can't be cut: gilrs' force
            // feedback may overwrite its state, so one four-channel path owns a pulse while
            // impulse triggers are enabled. On Windows, with them disabled, the code falls
            // through to WGI's native grip-only path. A DualShock 4 drops trigger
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
            self.pad.devices.routed_rumbles.push((rumble, pulse));
            return;
        }
        let (Some(gilrs), Some(id)) = (self.pad.devices.gilrs.as_mut(), self.pad.devices.active)
        else {
            describe("nothing: no pad is reading");
            return;
        };
        describe("force feedback");
        let id = ff_pad(gilrs, id);
        self.pad.devices.rumbles.play(gilrs, id, pulse);
    }

    pub(super) fn pad_devices_status(&self) -> Value {
        self.pad.devices.status()
    }
}

#[cfg(test)]
mod one_reader_tests {
    use super::*;

    #[test]
    fn raw_extra_buttons_remain_independent_without_sdl_pairing() {
        for product in [0x1205, 0x1302, 0x1303] {
            let mut players = [PadState::default(); 2];
            for (player, code) in [(0, 12), (1, 13), (0, 14), (1, 15)] {
                players[player].set(raw_extra(0x28de, product, code).unwrap(), true);
            }
            for button in [Button::R4, Button::R5] {
                assert!(players[0].held(button) && !players[1].held(button));
            }
            for button in [Button::L4, Button::L5] {
                assert!(players[1].held(button) && !players[0].held(button));
            }
        }
        assert_eq!(raw_extra(0x057e, 0x2069, 20), Some(Button::C));
        assert_eq!(raw_extra(0x057e, 0x2069, 19), Some(Button::GL));
        assert_eq!(raw_extra(0x057e, 0x2069, 18), Some(Button::GR));
        assert_eq!(raw_extra(0x057e, 0x2009, 18), None);
        assert_eq!(raw_extra(0x28de, 0x11ff, 12), None);
    }

    /// Whether a machine can open gilrs at all; a test without it has nothing to check.
    fn reader() -> Option<gilrs::Gilrs> {
        gilrs_builder().build().ok()
    }

    #[test]
    fn the_router_takes_a_players_rumble_even_with_no_pad_to_play_it_on() {
        let mut pads = Pads::default();
        pads.devices.routed_rumbles.push((
            Rumble::BlockBroken,
            gamepad::Pulse {
                strong: 1.0,
                weak: 1.0,
                triggers: [0.0, 0.0],
                millis: 100,
            },
        ));
        PadRouter::default().play_rumbles(&mut pads, None, true);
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
#[path = "hardware/takeover_tests.rs"]
mod takeover_tests;

#[cfg(test)]
#[path = "hardware/direct_output_tests.rs"]
mod direct_output_tests;

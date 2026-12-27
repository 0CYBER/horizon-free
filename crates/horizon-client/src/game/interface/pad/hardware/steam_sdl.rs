//! Native SDL3/HIDAPI reader for physical Steam controllers.
//!
//! This deliberately reads only the gamepad buttons exposed by SDL. Trackpads,
//! sensors and motion reports are not part of Horizon's controller model.

use horizon_client::gamepad::{Button, PadState, Seen};
use sdl3::event::Event;
use sdl3::gamepad::{Axis, Button as SdlButton, Gamepad};
use sdl3::joystick::{Joystick, JoystickId};
pub(super) mod rumble;
#[cfg(not(target_os = "macos"))]
use std::cell::RefCell;
use std::{
    collections::{HashMap, HashSet},
    time::{Duration, Instant},
};
#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
use macos::with_sdl;
#[cfg(target_os = "macos")]
pub(super) use macos::{close, connected, forget, mapped, pump, replay, state_any, state_for};

struct SteamSdl {
    _sdl: sdl3::Sdl,
    events: sdl3::EventPump,
    gamepad: sdl3::GamepadSubsystem,
    pads: HashMap<gilrs::GamepadId, (JoystickId, Gamepad, Option<Joystick>)>,
    blocked: HashSet<Model>,
    targets: HashMap<gilrs::GamepadId, (Option<u16>, Option<u16>)>,
    scan_pending: bool,
    unmatched: HashSet<gilrs::GamepadId>,
    reported: HashSet<gilrs::GamepadId>,
    solo: Vec<(JoystickId, Gamepad, Option<Joystick>)>,
    /// When the newest pulse sent to each controller ends (`rumble::Motor::stop_with`).
    pulses: HashMap<JoystickId, Instant>,
    selected: Option<JoystickId>,
    solo_scan: Option<Instant>,
    histories: HashMap<JoystickId, History>,
    last_retry: Instant,
}

const SDL_EXTRA_MAPPINGS: [&str; 3] = [
    "03000000de2800000213000000000000,Steam Controller,a:b0,b:b1,x:b2,y:b3,back:b4,guide:b5,start:b6,leftstick:b7,rightstick:b8,leftshoulder:b9,rightshoulder:b10,dpdown:h0.4,dpleft:h0.8,dpright:h0.2,dpup:h0.1,paddle1:b12,paddle2:b13,paddle3:b14,paddle4:b15,misc1:b11,misc2:b16,touchpad:b17,misc3:b19,misc4:b18,misc5:b21,misc6:b20,platform:Windows,",
    "03000000de2800000313000000000000,Steam Controller,a:b0,b:b1,x:b2,y:b3,back:b4,guide:b5,start:b6,leftstick:b7,rightstick:b8,leftshoulder:b9,rightshoulder:b10,dpdown:h0.4,dpleft:h0.8,dpright:h0.2,dpup:h0.1,paddle1:b12,paddle2:b13,paddle3:b14,paddle4:b15,misc1:b11,misc2:b16,touchpad:b17,misc3:b19,misc4:b18,misc5:b21,misc6:b20,platform:Windows,",
    // SDL 3.4.22's HIDAPI Steam Deck mapping. The GUID includes the HIDAPI
    // driver marker; these indices must not be applied to generic HID input.
    "03000000de2800000512000000016800,Steam Deck Controller,a:b0,b:b1,back:b4,dpdown:h0.4,dpleft:h0.8,dpright:h0.2,dpup:h0.1,guide:b5,leftshoulder:b9,leftstick:b7,lefttrigger:a4,leftx:a0,lefty:a1,misc1:b11,paddle1:b12,paddle2:b13,paddle3:b14,paddle4:b15,touchpad:b17,misc2:b16,misc3:b19,misc4:b18,rightshoulder:b10,rightstick:b8,righttrigger:a5,rightx:a2,righty:a3,start:b6,x:b2,y:b3,",
];

pub(super) fn is_steam_physical(vendor: Option<u16>, product: Option<u16>) -> bool {
    vendor == Some(0x28de) && product != Some(0x11ff)
}

pub(super) fn is_switch_2(vendor: Option<u16>, product: Option<u16>) -> bool {
    vendor == Some(0x057e) && product == Some(0x2069)
}

impl SteamSdl {
    fn open() -> Option<Self> {
        // MFi's connect observer takes the joystick lock on the main thread.
        // We only need HIDAPI here. Disable both native joystick drivers
        // before SDL registers callbacks, even if the environment enables them.
        #[cfg(target_os = "macos")]
        for hint in ["SDL_JOYSTICK_MFI", "SDL_JOYSTICK_IOKIT"] {
            if !sdl3::hint::set_with_priority(hint, "0", &sdl3::hint::Hint::Override) {
                return None;
            }
        }
        sdl3::hint::set("SDL_JOYSTICK_HIDAPI_STEAMDECK", "1");
        sdl3::hint::set("SDL_JOYSTICK_HIDAPI_SWITCH2", "1");
        let sdl = sdl3::init().ok()?;
        let events = sdl.event_pump().ok()?;
        let gamepad = sdl.gamepad().ok()?;
        for mapping in SDL_EXTRA_MAPPINGS {
            let _ = gamepad.add_mapping(mapping);
        }
        Some(Self {
            _sdl: sdl,
            events,
            gamepad,
            pads: HashMap::new(),
            blocked: HashSet::new(),
            targets: HashMap::new(),
            scan_pending: true,
            unmatched: HashSet::new(),
            reported: HashSet::new(),
            solo: Vec::new(),
            pulses: HashMap::new(),
            selected: None,
            solo_scan: None,
            histories: HashMap::new(),
            last_retry: Instant::now(),
        })
    }

    fn topology_changed(&mut self) {
        // Keep unrelated mappings: their queued taps still need to reach
        // the router this frame, before the next pump clears the samples.
        self.pads.retain(|_, (_, pad, _)| pad.connected());
        self.unmatched.clear();
        self.blocked.clear();
        self.scan_pending = true;
    }

    fn find_pad(
        &mut self,
        gilrs: &GilrsInfo,
        id: gilrs::GamepadId,
        vendor: Option<u16>,
        product: Option<u16>,
    ) {
        self.pads.remove(&id);
        self.unmatched.remove(&id);
        self.pads.retain(|_, (_, pad, _)| pad.connected());
        let target = (vendor, product);
        let candidates = self.gamepad.gamepads().unwrap_or_default();
        let matched = unique_match(
            target,
            gilrs.models.iter().copied(),
            candidates.iter().copied().map(|key| {
                (
                    key,
                    (
                        self.gamepad.vendor_for_id(key),
                        self.gamepad.product_for_id(key),
                    ),
                )
            }),
        );
        // Linux can expose the very same event node through both APIs. An
        // exact path preserves SDL-only paddles even with duplicate models.
        #[cfg(target_os = "linux")]
        let matched = matched.or_else(|| {
            let path = gilrs.devpath.as_deref()?;
            matching_path(
                path,
                candidates.into_iter().filter_map(|key| {
                    if (
                        self.gamepad.vendor_for_id(key),
                        self.gamepad.product_for_id(key),
                    ) != target
                    {
                        return None;
                    }
                    Some((key, self.gamepad.path_for_id(key).ok()?))
                }),
            )
        });
        let matched = matched.filter(|key| !self.pads.values().any(|(used, _, _)| used == key));
        let Some(sdl_id) = matched else {
            if self.reported.insert(id) {
                log::warn!("No unique SDL match for {vendor:04x?}:{product:04x?}; using gilrs");
            }
            self.unmatched.insert(id);
            return;
        };
        if let Ok(pad) = self.gamepad.open(sdl_id) {
            self.solo.retain(|(key, _, _)| *key != sdl_id);
            self.reported.remove(&id);
            let raw = self
                ._sdl
                .joystick()
                .ok()
                .and_then(|joysticks| joysticks.open(sdl_id).ok());
            log::info!(
                "SDL controller opened: {} ({vendor:04x?}:{product:04x?}); raw joystick {}; mapping: {}",
                pad.name().unwrap_or_else(|| "unknown".into()),
                if raw.is_some() {
                    "available"
                } else {
                    "unavailable"
                },
                pad.mapping().unwrap_or_else(|| "unavailable".into())
            );
            // A hotplug can invalidate a pairing after pump recorded events.
            // Refresh the live state without losing that instance's samples.
            if let Some(history) = self.histories.get_mut(&sdl_id) {
                history.sample(&pad, raw.as_ref());
            }
            self.pads.insert(id, (sdl_id, pad, raw));
        } else {
            if self.reported.insert(id) {
                log::warn!("SDL could not open controller {vendor:04x?}:{product:04x?}");
            }
            self.unmatched.insert(id);
        }
    }

    // The event queue is global. Drain it once for all controllers, before
    // any reader asks for a final state, even when gilrs has no events.
    fn pump(&mut self) {
        self.gamepad.update();
        self.solo.retain(|(_, pad, _)| pad.connected());
        self.histories.retain(|id, _| {
            self.pads
                .values()
                .chain(self.solo.iter())
                .any(|(key, pad, _)| id == key && pad.connected())
        });
        for history in self.histories.values_mut() {
            history.samples.clear();
        }
        let mut changed = false;
        for event in self.events.poll_iter() {
            match event {
                Event::GamepadAdded { which, .. } => {
                    let model = (
                        self.gamepad.vendor_for_id(which),
                        self.gamepad.product_for_id(which),
                    );
                    self.pads.retain(|_, (key, pad, _)| {
                        keep_mapping(
                            *key,
                            (pad.vendor_id(), pad.product_id()),
                            model,
                            Some(which),
                        )
                    });
                    changed = true;
                }
                Event::GamepadRemoved { which, .. } => {
                    self.pads.retain(|_, (key, _, _)| *key != which);
                    changed = true;
                }
                _ => record_event(&mut self.histories, event),
            }
        }
        if changed {
            self.topology_changed();
        }
        for (id, pad, raw) in self.pads.values().chain(self.solo.iter()) {
            if let Some(history) = self.histories.get_mut(id) {
                history.sample(pad, raw.as_ref());
            }
        }
    }

    /// The final sample for the pad matching the gilrs device.
    fn state_for(
        &mut self,
        gilrs: &GilrsInfo,
        id: gilrs::GamepadId,
        vendor: Option<u16>,
        product: Option<u16>,
    ) -> Option<PadState> {
        if self.targets.insert(id, (vendor, product)) != Some((vendor, product)) {
            self.unmatched.remove(&id);
            self.reported.remove(&id);
        }
        if !self.unmatched.is_empty() && self.last_retry.elapsed() >= RETRY_DELAY {
            self.unmatched.clear();
            self.last_retry = Instant::now();
        }
        let mapped = self.pads.get(&id).is_some_and(|(_, pad, _)| {
            pad.connected()
                && pad.vendor_id() == vendor
                && (product.is_none() || pad.product_id() == product)
        });
        if !mapped && !self.unmatched.contains(&id) {
            self.find_pad(gilrs, id, vendor, product);
        }
        let (key, pad, raw) = self.pads.get(&id)?;
        if vendor != pad.vendor_id() || product.is_some() && product != pad.product_id() {
            return None;
        }
        let history = self
            .histories
            .entry(*key)
            .or_insert_with(|| History::new(pad, raw.as_ref()));
        Some(history.live)
    }

    // Keep every candidate open so SDL reports short taps even on an idle pad.
    fn scan_solo(&mut self) {
        if !self.scan_pending && self.solo_scan.is_some_and(|at| at.elapsed() < RETRY_DELAY) {
            return;
        }
        self.scan_pending = false;
        self.solo_scan = Some(Instant::now());
        let Ok(ids) = self.gamepad.gamepads() else {
            return;
        };
        for sdl_id in ids {
            if self
                .pads
                .values()
                .chain(self.solo.iter())
                .any(|(key, _, _)| *key == sdl_id)
            {
                continue;
            }
            let (Some(vendor), Some(product)) = (
                self.gamepad.vendor_for_id(sdl_id),
                self.gamepad.product_for_id(sdl_id),
            ) else {
                continue;
            };
            if !is_steam_physical(Some(vendor), Some(product))
                && !is_switch_2(Some(vendor), Some(product))
            {
                continue;
            }
            let Ok(pad) = self.gamepad.open(sdl_id) else {
                continue;
            };
            log::info!(
                "SDL controller connected: {} ({vendor:04x}:{product:04x})",
                self.gamepad
                    .name_for_id(sdl_id)
                    .unwrap_or_else(|_| "Steam/Switch controller".to_owned())
            );
            let raw = self
                ._sdl
                .joystick()
                .ok()
                .and_then(|joysticks| joysticks.open(sdl_id).ok());
            self.histories
                .insert(sdl_id, History::new(&pad, raw.as_ref()));
            self.solo.push((sdl_id, pad, raw));
        }
    }

    fn state_any(&mut self) -> Option<(PadState, Vec<PadState>, String, u16, u16)> {
        self.scan_solo();
        // Retry bookkeeping can expire before every peer is probed again.
        // Derive exclusions from all unresolved IDs, not the last lookup.
        self.blocked.clear();
        self.blocked.extend(
            self.targets
                .iter()
                .filter_map(|(id, &model)| (!self.pads.contains_key(id)).then_some(model)),
        );
        self.selected = select_eligible(
            self.selected,
            &self.histories,
            &self.blocked,
            self.solo
                .iter()
                .map(|(id, pad, _)| (*id, (pad.vendor_id(), pad.product_id()))),
            self.pads.values().map(|(key, _, _)| *key),
        );
        let key = self.selected?;
        let (_, pad, _) = self
            .solo
            .iter()
            .chain(self.pads.values())
            .find(|(id, _, _)| *id == key)?;
        let history = self.histories.get(&key)?;
        Some((
            history.live,
            history.samples.clone(),
            pad.name().unwrap_or_else(|| "Steam Controller".into()),
            pad.vendor_id()?,
            pad.product_id()?,
        ))
    }
}

type Model = (Option<u16>, Option<u16>);

struct GilrsInfo {
    models: Vec<Model>,
    #[cfg(target_os = "linux")]
    devpath: Option<String>,
}

#[cfg(not(target_os = "macos"))]
impl GilrsInfo {
    #[cfg_attr(not(target_os = "linux"), allow(unused_variables))]
    fn new(gilrs: &gilrs::Gilrs, id: gilrs::GamepadId) -> Self {
        Self {
            models: gilrs
                .gamepads()
                .map(|(_, p)| (p.vendor_id(), p.product_id()))
                .collect(),
            #[cfg(target_os = "linux")]
            devpath: {
                use gilrs::LinuxGamepadExt as _;
                gilrs
                    .connected_gamepad(id)
                    .and_then(|pad| pad.devpath().to_str().map(str::to_owned))
            },
        }
    }
}

// Only unidentified instances are ambiguous. A verified path on another
// controller of the same model is still safe to read.
fn select_eligible(
    current: Option<JoystickId>,
    histories: &HashMap<JoystickId, History>,
    blocked: &HashSet<Model>,
    solo: impl Iterator<Item = (JoystickId, Model)>,
    verified: impl Iterator<Item = JoystickId>,
) -> Option<JoystickId> {
    let eligible = solo.filter_map(|(key, model)| (!blocked.contains(&model)).then_some(key));
    select_pad(
        current,
        eligible
            .chain(verified)
            .filter_map(|id| Some((id, histories.get(&id)?))),
    )
}

fn keep_mapping(
    key: JoystickId,
    mapped: Model,
    added: Model,
    instance: Option<JoystickId>,
) -> bool {
    mapped != added || instance == Some(key)
}

#[cfg(any(target_os = "linux", test))]
fn matching_path(
    path: &str,
    candidates: impl Iterator<Item = (JoystickId, String)>,
) -> Option<JoystickId> {
    if path.is_empty() {
        return None;
    }
    let mut matches = candidates.filter(|(_, candidate)| candidate == path);
    let (key, _) = matches.next()?;
    matches.next().is_none().then_some(key)
}

// VID/PID identifies a model, not an individual pad. Neither enumeration
// order nor a free slot establishes which player's controller SDL opened.
fn unique_match(
    target: Model,
    gilrs: impl Iterator<Item = Model>,
    sdl: impl Iterator<Item = (JoystickId, Model)>,
) -> Option<JoystickId> {
    if target.0.is_none() || target.1.is_none() || gilrs.filter(|&m| m == target).count() != 1 {
        return None;
    }
    let mut matches = sdl.filter(|&(_, model)| model == target);
    let (id, _) = matches.next()?;
    matches.next().is_none().then_some(id)
}

fn select_pad<'a>(
    current: Option<JoystickId>,
    candidates: impl Iterator<Item = (JoystickId, &'a History)>,
) -> Option<JoystickId> {
    // Retain the current pad on ties, but never let an idle one block input.
    let mut active = None;
    let mut idle = None;
    for (id, history) in candidates {
        if super::meaningful_input(history.live)
            || history.samples.iter().copied().any(super::meaningful_input)
        {
            if Some(id) == current {
                return Some(id);
            }
            active.get_or_insert(id);
        } else if Some(id) == current {
            idle = current;
        }
    }
    active.or(idle)
}

fn buttons(triton: bool, switch: bool, mut button: impl FnMut(SdlButton, Button)) {
    button(SdlButton::South, Button::South);
    button(SdlButton::East, Button::East);
    button(SdlButton::West, Button::West);
    button(SdlButton::North, Button::North);
    if triton {
        // Triton's SDL HID report labels these two physical buttons opposite
        // to Horizon's Select/Start convention.
        button(SdlButton::Back, Button::Start);
        button(SdlButton::Start, Button::Select);
    } else {
        button(SdlButton::Back, Button::Select);
        button(SdlButton::Start, Button::Start);
    }
    button(SdlButton::LeftShoulder, Button::LeftBumper);
    button(SdlButton::RightShoulder, Button::RightBumper);
    button(SdlButton::LeftStick, Button::LeftStick);
    button(SdlButton::RightStick, Button::RightStick);
    button(SdlButton::DPadUp, Button::DPadUp);
    button(SdlButton::DPadDown, Button::DPadDown);
    button(SdlButton::DPadLeft, Button::DPadLeft);
    button(SdlButton::DPadRight, Button::DPadRight);
    if switch {
        for (sdl, horizon, _) in SWITCH_EXTRAS {
            button(sdl, horizon);
        }
    } else {
        button(SdlButton::LeftPaddle1, Button::L4);
        button(SdlButton::LeftPaddle2, Button::L5);
        button(SdlButton::RightPaddle1, Button::R4);
        button(SdlButton::RightPaddle2, Button::R5);
    }
}

const SWITCH_EXTRAS: [(SdlButton, Button, u8); 3] = [
    (SdlButton::Misc2, Button::C, 12),
    (SdlButton::RightPaddle1, Button::GR, 13),
    (SdlButton::LeftPaddle1, Button::GL, 14),
];

/// Start each poll at the previous live sample, apply queued changes in order,
/// then reconcile with the hardware. The samples belong to one SDL instance.
#[derive(Default)]
struct History {
    live: PadState,
    samples: Vec<PadState>,
    mapped: HashMap<SdlButton, Button>,
    raw: HashMap<u8, Button>,
}

impl History {
    fn new(pad: &Gamepad, raw: Option<&Joystick>) -> Self {
        let switch = is_switch_2(pad.vendor_id(), pad.product_id());
        let triton = matches!(pad.product_id(), Some(0x1302 | 0x1303));
        let mut history = Self::default();
        buttons(triton, switch, |sdl, button| {
            history.mapped.insert(sdl, button);
        });
        // Indices 12..14 are extras only on the 15-button HIDAPI layout.
        if switch && raw.is_some_and(|j| j.num_buttons() == 15) {
            for (sdl, button, index) in SWITCH_EXTRAS {
                if !pad.has_button(sdl) {
                    history.mapped.remove(&sdl);
                    history.raw.insert(index, button);
                }
            }
        }
        history.sample(pad, raw);
        history
    }

    fn sample(&mut self, pad: &Gamepad, raw: Option<&Joystick>) {
        for (&sdl, &button) in &self.mapped {
            self.live.set(button, pad.button(sdl));
        }
        if let Some(raw) = raw {
            for (&index, &button) in &self.raw {
                self.live
                    .set(button, raw.button(index.into()).unwrap_or(false));
            }
        }
        self.live.left = stick(pad, Axis::LeftX, Axis::LeftY);
        self.live.right = stick(pad, Axis::RightX, Axis::RightY);
        self.live.triggers = [
            trigger(pad.axis(Axis::TriggerLeft)),
            trigger(pad.axis(Axis::TriggerRight)),
        ];
    }

    #[cfg_attr(not(test), allow(dead_code))]
    fn replay(&self, seen: &mut Seen, peaks: &mut [[f32; 2]; 2], common: Option<PadState>) {
        replay_samples(&self.samples, seen, peaks, common);
    }
}

fn replay_samples(
    samples: &[PadState],
    seen: &mut Seen,
    peaks: &mut [[f32; 2]; 2],
    common: Option<PadState>,
) {
    for state in samples {
        if let Some(common) = common {
            seen.see(&with_extras(common, *state));
        } else {
            seen.see(state);
            super::keep_peaks(peaks, [state.left, state.right]);
        }
    }
}

pub(super) fn with_extras(mut common: PadState, sdl: PadState) -> PadState {
    for (_, button, _) in SWITCH_EXTRAS {
        common.set(button, common.held(button) || sdl.held(button));
    }
    common
}

fn record_event(histories: &mut HashMap<JoystickId, History>, event: Event) {
    let down = matches!(
        event,
        Event::GamepadButtonDown { .. } | Event::JoyButtonDown { .. }
    );
    let history = match event {
        Event::GamepadButtonDown { which, button, .. }
        | Event::GamepadButtonUp { which, button, .. } => {
            let Some(h) = histories.get_mut(&which) else {
                return;
            };
            let Some(&button) = h.mapped.get(&button) else {
                return;
            };
            h.live.set(button, down);
            h
        }
        Event::JoyButtonDown {
            which, button_idx, ..
        }
        | Event::JoyButtonUp {
            which, button_idx, ..
        } => {
            let Some(h) = histories.get_mut(&which) else {
                return;
            };
            let Some(&button) = h.raw.get(&button_idx) else {
                return;
            };
            h.live.set(button, down);
            h
        }
        Event::GamepadAxisMotion {
            which, axis, value, ..
        } => {
            let Some(h) = histories.get_mut(&which) else {
                return;
            };
            match axis {
                Axis::LeftX => h.live.left[0] = normal(value),
                Axis::LeftY => h.live.left[1] = -normal(value),
                Axis::RightX => h.live.right[0] = normal(value),
                Axis::RightY => h.live.right[1] = -normal(value),
                Axis::TriggerLeft => h.live.triggers[0] = trigger(value),
                Axis::TriggerRight => h.live.triggers[1] = trigger(value),
            }
            h
        }
        _ => return,
    };
    history.samples.push(history.live);
}

#[cfg(not(target_os = "macos"))]
thread_local! {
    static READER: RefCell<(Option<SteamSdl>, Option<Instant>)> =
        const { RefCell::new((None, None)) };
}

#[cfg(not(target_os = "macos"))]
fn with_sdl<R>(f: impl FnOnce(&mut Option<SteamSdl>, &mut Option<Instant>) -> R) -> R {
    READER.with(|reader| {
        let (sdl, failed_at) = &mut *reader.borrow_mut();
        f(sdl, failed_at)
    })
}

const RETRY_DELAY: Duration = Duration::from_secs(1);

#[cfg(not(target_os = "macos"))]
pub(super) fn pump(_gilrs: Option<&gilrs::Gilrs>) {
    with_sdl(|sdl, _| {
        if let Some(sdl) = sdl.as_mut() {
            sdl.pump();
        }
    });
}

#[cfg(not(target_os = "macos"))]
pub(super) fn forget(id: gilrs::GamepadId) {
    with_sdl(move |sdl, _| {
        if let Some(sdl) = sdl.as_mut() {
            sdl.topology_changed();
            sdl.pads.remove(&id);
            sdl.targets.remove(&id);
            sdl.reported.remove(&id);
        }
    });
}

#[cfg(not(target_os = "macos"))]
pub(super) fn connected(id: gilrs::GamepadId, pad: &gilrs::Gamepad) {
    let model = (pad.vendor_id(), pad.product_id());
    with_sdl(move |sdl, _| {
        if let Some(sdl) = sdl.as_mut() {
            sdl.topology_changed();
            sdl.pads.remove(&id);
            sdl.targets.remove(&id);
            sdl.reported.remove(&id);
            sdl.pads.retain(|_, (key, mapped, _)| {
                keep_mapping(*key, (mapped.vendor_id(), mapped.product_id()), model, None)
            });
        }
    });
}

#[cfg(not(target_os = "macos"))]
pub(super) fn mapped(id: gilrs::GamepadId) -> bool {
    with_sdl(move |sdl, _| {
        sdl.as_ref().is_some_and(|sdl| {
            sdl.pads
                .get(&id)
                .is_some_and(|(key, _, _)| sdl.histories.contains_key(key))
        })
    })
}

#[cfg(not(target_os = "macos"))]
pub(super) fn replay(
    id: gilrs::GamepadId,
    seen: &mut Seen,
    peaks: &mut [[f32; 2]; 2],
    common: Option<PadState>,
) {
    let samples = with_sdl(move |sdl, _| {
        let sdl = sdl.as_ref()?;
        let (key, _, _) = sdl.pads.get(&id)?;
        Some(sdl.histories.get(key)?.samples.clone())
    });
    if let Some(samples) = samples {
        replay_samples(&samples, seen, peaks, common);
    }
}

#[cfg(not(target_os = "macos"))]
pub(super) fn state_for(
    gilrs: &gilrs::Gilrs,
    id: gilrs::GamepadId,
    vendor: Option<u16>,
    product: Option<u16>,
) -> Option<PadState> {
    let gilrs = GilrsInfo::new(gilrs, id);
    with_sdl(move |reader, failed_at| {
        if reader.is_none() && (is_steam_physical(vendor, product) || is_switch_2(vendor, product))
        {
            if failed_at.is_some_and(|at| at.elapsed() < RETRY_DELAY) {
                return None;
            }
            *reader = SteamSdl::open();
            *failed_at = reader.is_none().then(Instant::now);
        }
        reader
            .as_mut()
            .and_then(|reader| reader.state_for(&gilrs, id, vendor, product))
    })
}

#[cfg(not(target_os = "macos"))]
pub(super) fn state_any(
    seen: &mut Seen,
    peaks: &mut [[f32; 2]; 2],
) -> Option<(PadState, String, u16, u16)> {
    let (live, samples, name, vendor, product) = with_sdl(|reader, failed_at| {
        if reader.is_none() {
            if failed_at.is_some_and(|at| at.elapsed() < RETRY_DELAY) {
                return None;
            }
            *reader = SteamSdl::open();
            *failed_at = reader.is_none().then(Instant::now);
        }
        reader.as_mut().and_then(SteamSdl::state_any)
    })?;
    replay_samples(&samples, seen, peaks, None);
    Some((live, name, vendor, product))
}

fn stick(pad: &Gamepad, x: Axis, y: Axis) -> [f32; 2] {
    [normal(pad.axis(x)), -normal(pad.axis(y))]
}

fn normal(value: i16) -> f32 {
    if value < 0 {
        f32::from(value) / 32768.0
    } else {
        f32::from(value) / 32767.0
    }
}

fn trigger(value: i16) -> f32 {
    (f32::from(value) / 32767.0).clamp(0.0, 1.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use horizon_client::gamepad::Taps;

    #[test]
    fn a_verified_pad_keeps_its_tap_while_its_unidentified_peer_is_blocked() {
        let model = (Some(0x057e), Some(0x2069));
        let a = JoystickId::new(3);
        let b = JoystickId::new(4);
        let mut tap = PadState::default();
        tap.set(Button::GL, true);
        let mut histories = HashMap::from([(a, History::default()), (b, History::default())]);
        histories.get_mut(&a).unwrap().samples.push(tap);
        histories.get_mut(&b).unwrap().live.set(Button::GR, true);
        let blocked = HashSet::from([model]);
        let paths = [
            (b, "/dev/input/event4".into()),
            (a, "/dev/input/event3".into()),
        ];
        let verified = matching_path("/dev/input/event3", paths.into_iter());
        let selected = select_eligible(
            Some(b),
            &histories,
            &blocked,
            [(b, model)].into_iter(),
            verified.into_iter(),
        );
        assert!(selected == Some(a));
        let mut seen = Seen::default();
        let history = &histories[&selected.unwrap()];
        history.replay(&mut seen, &mut [[0.0; 2]; 2], None);
        let mut taps = Taps::default();
        taps.read(&Seen::default(), &PadState::default(), 0.5);
        assert_eq!(taps.read(&seen, &history.live, 0.5), tap);
    }

    #[test]
    fn unrelated_hotplug_keeps_a_switch_paddle_tap_for_router_replay() {
        let which = JoystickId::new(8);
        let switch = (Some(0x057e), Some(0x2069));
        let steam = (Some(0x28de), Some(0x1302));
        let mut history = History::default();
        let button = SdlButton::LeftPaddle1;
        history.mapped.insert(button, Button::GL);
        let mut histories = HashMap::from([(which, history)]);
        record_event(
            &mut histories,
            Event::GamepadButtonDown {
                timestamp: 1,
                which,
                button,
            },
        );
        record_event(
            &mut histories,
            Event::GamepadButtonUp {
                timestamp: 2,
                which,
                button,
            },
        );
        let mut mappings = vec![(which, switch)];
        mappings.retain(|&(key, model)| keep_mapping(key, model, steam, None));
        let mut seen = Seen::default();
        for (key, _) in &mappings {
            histories[key].replay(&mut seen, &mut [[0.0; 2]; 2], None);
        }
        let mut taps = Taps::default();
        let neutral = PadState::default();
        taps.read(&Seen::default(), &neutral, 0.5);
        assert!(taps.read(&seen, &neutral, 0.5).held(Button::GL));
        assert!(!keep_mapping(which, switch, switch, None));
        assert!(!keep_mapping(
            which,
            switch,
            switch,
            Some(JoystickId::new(9))
        ));
    }

    #[test]
    fn exact_device_paths_retain_sdl_extras_when_identical_pads_enumerate_backwards() {
        let a = JoystickId::new(1);
        let b = JoystickId::new(2);
        let paths = [
            (b, "/dev/input/event7".to_owned()),
            (a, "/dev/input/event3".to_owned()),
        ];
        assert!(matching_path("/dev/input/event3", paths.clone().into_iter()) == Some(a));
        assert!(matching_path("/dev/input/event7", paths.clone().into_iter()) == Some(b));
        assert!(matching_path("/dev/hidraw3", paths.into_iter()).is_none());
        assert!(
            matching_path("same", [(a, "same".into()), (b, "same".into())].into_iter()).is_none()
        );
    }

    #[test]
    fn identical_pads_stay_on_gilrs_until_both_lists_are_unambiguous() {
        let model = (Some(0x057e), Some(0x2069));
        let other = (Some(0x28de), Some(0x1302));
        let a = JoystickId::new(1);
        let b = JoystickId::new(2);
        for order in [[a, b], [b, a]] {
            for count in [1, 2] {
                let devices = order.into_iter().map(|id| (id, model));
                assert!(
                    unique_match(model, [model, model].into_iter().take(count), devices).is_none()
                );
            }
        }
        assert!(
            unique_match(model, [model, model].into_iter(), [(b, model)].into_iter()).is_none()
        );
        assert!(
            unique_match(
                model,
                [model, other].into_iter(),
                [(a, other), (b, model)].into_iter()
            ) == Some(b)
        );
    }

    #[test]
    fn idle_steam_pad_does_not_block_a_second_switch_pad() {
        let steam = JoystickId::new(1);
        let switch = JoystickId::new(2);
        let mut first = History::default();
        first.live.left[0] = 0.03;
        let mut second = History::default();
        second.live.set(Button::GL, true);
        for current in [None, Some(steam)] {
            let selected = select_pad(current, [(steam, &first), (switch, &second)].into_iter());
            assert!(selected == Some(switch));
        }
        // A tap that ended before the next poll can also take over.
        second.live = PadState::default();
        let mut tap = PadState::default();
        tap.set(Button::South, true);
        first.samples.push(tap);
        let selected = select_pad(
            Some(switch),
            [(steam, &first), (switch, &second)].into_iter(),
        );
        assert!(selected == Some(steam));
        assert!(select_pad(selected, [(switch, &second)].into_iter()).is_none());
    }

    #[test]
    fn queued_tap_and_stick_excursion_survive_a_neutral_final_sample() {
        let which = JoystickId::new(1);
        let other = JoystickId::new(2);
        let mut history = History::default();
        buttons(false, false, |key, button| {
            history.mapped.insert(key, button);
        });
        let mut pads = HashMap::from([(which, history), (other, History::default())]);
        let button = SdlButton::South;
        for event in [
            Event::GamepadButtonDown {
                timestamp: 1,
                which,
                button,
            },
            Event::GamepadAxisMotion {
                timestamp: 2,
                which: other,
                axis: Axis::RightY,
                value: i16::MIN,
            },
            Event::GamepadButtonUp {
                timestamp: 3,
                which,
                button,
            },
            Event::GamepadAxisMotion {
                timestamp: 4,
                which: other,
                axis: Axis::RightY,
                value: 0,
            },
        ] {
            record_event(&mut pads, event);
        }
        let mut taps = Taps::default();
        let neutral = PadState::default();
        taps.read(&Seen::default(), &neutral, 0.5);
        let mut seen = Seen::default();
        let mut peaks = [[0.0; 2]; 2];
        pads[&which].replay(&mut seen, &mut peaks, None);
        assert_eq!(pads[&which].live, neutral);
        assert_eq!(peaks, [[0.0; 2]; 2]);
        assert!(taps.read(&seen, &neutral, 0.5).held(Button::South));
        assert_eq!(taps.read(&Seen::default(), &neutral, 0.5), neutral);
        let mut second = Seen::default();
        pads[&other].replay(&mut second, &mut peaks, None);
        assert_eq!(pads[&other].live, neutral);
        assert_eq!(peaks, [[0.0, 0.0], [0.0, 1.0]]);
        assert_eq!(taps.read(&second, &neutral, 0.5), neutral);
    }

    #[test]
    fn trigger_pulse_and_raw_switch_paddle_use_their_own_history() {
        let which = JoystickId::new(3);
        let mut history = History::default();
        history.raw.insert(14, Button::GL);
        let mut pads = HashMap::from([(which, history)]);
        for value in [i16::MAX, 0] {
            record_event(
                &mut pads,
                Event::GamepadAxisMotion {
                    timestamp: 0,
                    which,
                    axis: Axis::TriggerRight,
                    value,
                },
            );
        }
        let neutral = PadState::default();
        let mut taps = Taps::default();
        taps.read(&Seen::default(), &neutral, 0.5);
        let mut seen = Seen::default();
        let mut peaks = [[0.0; 2]; 2];
        pads[&which].replay(&mut seen, &mut peaks, None);
        assert!(taps.read(&seen, &neutral, 0.5).triggers[1] > 0.5);
        for event in [
            Event::JoyButtonDown {
                timestamp: 1,
                which,
                button_idx: 14,
            },
            Event::JoyButtonUp {
                timestamp: 2,
                which,
                button_idx: 14,
            },
        ] {
            record_event(&mut pads, event);
        }
        // In hybrid mode WGI owns the triggers, SDL adds only the paddle.
        let mut common = neutral;
        common.set(Button::East, true);
        let mut taps = Taps::default();
        taps.read(&Seen::default(), &common, 0.5);
        let mut seen = Seen::default();
        pads[&which].replay(&mut seen, &mut peaks, Some(common));
        let mut expected = common;
        expected.set(Button::GL, true);
        assert_eq!(taps.read(&seen, &common, 0.5), expected);
    }

    #[test]
    fn recognizes_new_steam_controller_and_excludes_virtual_pad() {
        assert!(is_steam_physical(Some(0x28de), Some(0x1302)));
        assert!(is_steam_physical(Some(0x28de), Some(0x1205)));
        assert!(!is_steam_physical(Some(0x28de), Some(0x11ff)));
        assert!(!is_steam_physical(Some(0x057e), Some(0x2069)));
    }

    #[test]
    fn recognizes_only_the_switch_2_pro_controller() {
        assert!(is_switch_2(Some(0x057e), Some(0x2069)));
        assert!(!is_switch_2(Some(0x057e), Some(0x2009)));
        assert!(!is_switch_2(Some(0x28de), Some(0x1205)));
    }
}

//! Windows output for an Xbox One pad. GameInput drives all four motors atomically; WGI remains
//! the fallback and finds pads that do not expose a writable HID endpoint. Both share the pad with
//! other programs.
use crate::xbox::{Motors, Target, is_xbox_one};
use libloading::Library;
use std::ffi::c_void;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use windows::Gaming::Input::{Gamepad, GamepadVibration, RawGameController};

/// A pad GameInput or WGI can make vibrate.
#[derive(Clone)]
pub struct Pad {
    gamepad: Option<Gamepad>,
    wireless: bool,
    /// GameInput sets all four motors atomically. This avoids XInput and WGI repeatedly zeroing
    /// each other's half of a Series pad's motors.
    gameinput: Option<GameInputPad>,
}

impl Pad {
    /// The Windows gamepad for `target`: a wired one before a wireless one, because a pad on a
    /// cable can still be listed over Bluetooth for a moment. A target with no matching WGI
    /// gamepad (the ids gilrs reports can differ from WGI's) falls back to the first WGI gamepad,
    /// so a third-party Xbox-style pad still takes its four motors. GameInput can open the target
    /// even when WGI exposes no gamepad object. [`Target::ANY`] keeps the old choice: the first
    /// Microsoft Xbox One pad. `None` when neither API finds one; an error when WGI itself is
    /// unavailable.
    pub fn open(target: Target) -> windows::core::Result<Option<Pad>> {
        // GameInput enumerates connected gamepads and selects the same vendor/product/rank.
        let gameinput = GameInputPad::open(target);
        let controllers = match RawGameController::RawGameControllers() {
            Ok(controllers) => controllers,
            Err(error) => {
                return gameinput.map(Pad::from_gameinput).map(Some).ok_or(error);
            }
        };
        // Not `into_iter()`: it crashes when the game runs through Steam (gilrs-core #132).
        let count = controllers.Size()?;
        let mut matching = Vec::new();
        let mut fallback = Vec::new();
        for index in 0..count {
            let Ok(controller) = controllers.GetAt(index) else {
                continue;
            };
            let (Ok(vendor), Ok(product)) = (
                controller.HardwareVendorId(),
                controller.HardwareProductId(),
            ) else {
                continue;
            };
            if target == Target::ANY && !is_xbox_one(vendor, product) {
                continue;
            }
            let Ok(gamepad) = Gamepad::FromGameController(&controller) else {
                continue;
            };
            let pad = Pad {
                gamepad: Some(gamepad),
                wireless: controller.IsWireless().unwrap_or(false),
                gameinput: gameinput.clone(),
            };
            if target.matches(vendor, product) {
                matching.push(pad);
            } else {
                fallback.push(pad);
            }
        }
        // Stable: wired stays before wireless, and same-link pads keep the system's order.
        matching.sort_by_key(|pad| pad.wireless);
        fallback.sort_by_key(|pad| pad.wireless);
        let rank = if target == Target::ANY {
            0
        } else {
            target.index
        };
        let selected = matching
            .get(rank)
            .or_else(|| matching.first())
            .or_else(|| fallback.first())
            .cloned();
        Ok(selected.or_else(|| gameinput.map(Pad::from_gameinput)))
    }

    /// Whether the system says the pad is on a wireless link: a wired pad goes through
    /// GameInput's four motors even when Windows still lists a Bluetooth entry for it.
    pub fn wireless(&self) -> bool {
        self.wireless
    }

    fn from_gameinput(gameinput: GameInputPad) -> Self {
        Pad {
            gamepad: None,
            wireless: gameinput.wireless,
            gameinput: Some(gameinput),
        }
    }

    /// All four motors, 0..1. GameInput sends one four-motor state to the selected controller.
    /// WGI is the fallback on a Windows installation without GameInput.
    pub fn write(&mut self, motors: Motors) -> windows::core::Result<()> {
        if let Some(gameinput) = &self.gameinput {
            gameinput.write(motors);
            Ok(())
        } else if let Some(gamepad) = &self.gamepad {
            gamepad.SetVibration(vibration(motors))
        } else {
            Ok(())
        }
    }
}

impl Drop for Pad {
    fn drop(&mut self) {
        // The pad keeps the last levels while this object lives; quitting must not leave its
        // motors running.
        if let Some(gameinput) = &self.gameinput {
            gameinput.write(Motors::STOP);
        } else if let Some(gamepad) = &self.gamepad {
            let _ = gamepad.SetVibration(vibration(Motors::STOP));
        }
    }
}

/// GameInput's one four-motor state.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
struct GameInputRumbleParams {
    low_frequency: f32,
    high_frequency: f32,
    left_trigger: f32,
    right_trigger: f32,
}

/// The prefix of GameInputDeviceInfo needed to identify an enumerated device.
#[repr(C)]
struct GameInputDeviceInfoPrefix {
    _info_size: u32,
    vendor_id: u16,
    product_id: u16,
}

fn gameinput_rumble(motors: Motors) -> GameInputRumbleParams {
    let level = |level: u8| f32::from(level) / 255.0;
    GameInputRumbleParams {
        low_frequency: level(motors.strong),
        high_frequency: level(motors.weak),
        left_trigger: level(motors.left_trigger),
        right_trigger: level(motors.right_trigger),
    }
}

/// One Nano-COM reference. GameInput's interfaces are agile and may be used by the output thread.
struct GameInputPtr(*mut c_void);

// SAFETY: GameInput documents every interface as agile; the pointer is reference-counted.
unsafe impl Send for GameInputPtr {}
// SAFETY: GameInput documents every interface as agile; its methods are thread-safe.
unsafe impl Sync for GameInputPtr {}

impl Drop for GameInputPtr {
    fn drop(&mut self) {
        type Release = unsafe extern "system" fn(*mut c_void) -> u32;
        // SAFETY: every stored pointer is a live GameInput interface. IUnknown::Release is vtable
        // slot 2 and consumes no Rust references.
        unsafe {
            let release: Release = std::mem::transmute(vtable_entry(self.0, 2));
            release(self.0);
        }
    }
}

impl GameInputPtr {
    /// Own one more reference to a borrowed GameInput interface.
    ///
    /// # Safety
    /// `pointer` must be a live GameInput interface for the duration of this call.
    unsafe fn add_ref(pointer: *mut c_void) -> Self {
        type AddRef = unsafe extern "system" fn(*mut c_void) -> u32;
        // SAFETY: guaranteed by the caller. IUnknown::AddRef is vtable slot 1.
        let add_ref: AddRef = unsafe { std::mem::transmute(vtable_entry(pointer, 1)) };
        // SAFETY: the callback lends a live interface.
        unsafe { add_ref(pointer) };
        GameInputPtr(pointer)
    }
}

/// The GameInput singleton and selected device. The DLL stays loaded until both interfaces have
/// been released.
struct GameInputInner {
    device: GameInputPtr,
    _input: GameInputPtr,
    _library: Library,
}

#[derive(Clone)]
struct GameInputPad {
    inner: Arc<GameInputInner>,
    wireless: bool,
}

impl GameInputPad {
    fn open(target: Target) -> Option<Self> {
        type Create = unsafe extern "system" fn(*mut *mut c_void) -> i32;
        type RegisterDeviceCallback = unsafe extern "system" fn(
            *mut c_void,
            *mut c_void,
            u32,
            u32,
            u32,
            *mut c_void,
            GameInputDeviceCallback,
            *mut u64,
        ) -> i32;
        type UnregisterCallback = unsafe extern "system" fn(*mut c_void, u64, u64) -> bool;

        // Restrict lookup to System32 rather than loading a DLL from the current directory or
        // PATH. If GameInput is absent there, WGI remains the fallback.
        const LOAD_LIBRARY_SEARCH_SYSTEM32: u32 = 0x0000_0800;
        // SAFETY: the system library is kept in GameInputInner for the lifetime of its symbols.
        let library = match unsafe {
            libloading::os::windows::Library::load_with_flags(
                "GameInput.dll",
                LOAD_LIBRARY_SEARCH_SYSTEM32,
            )
        } {
            Ok(library) => Library::from(library),
            Err(error) => {
                gameinput_log(format_args!("DLL load failed: {error}"));
                return None;
            }
        };
        // SAFETY: GameInput.dll exports GameInputCreate with this stable Nano-COM ABI.
        let create = match unsafe { library.get::<Create>(b"GameInputCreate\0") } {
            Ok(symbol) => *symbol,
            Err(error) => {
                gameinput_log(format_args!("GameInputCreate lookup failed: {error}"));
                return None;
            }
        };
        let mut input = std::ptr::null_mut();
        // SAFETY: `input` is a writable out pointer. A nonnegative HRESULT owns one reference.
        let result = unsafe { create(&mut input) };
        if result < 0 || input.is_null() {
            gameinput_log(format_args!(
                "GameInputCreate failed: HRESULT {result:#010x}, pointer {input:p}"
            ));
            return None;
        }
        let input = GameInputPtr(input);

        // IGameInput::RegisterDeviceCallback is vtable slot 9 in GameInput v0. Blocking
        // enumeration reports every already-connected gamepad before returning; unlike
        // GetCurrentReading, it does not require GameInput itself to have received input first.
        const GAMEINPUT_KIND_GAMEPAD: u32 = 0x0004_0000;
        const GAMEINPUT_DEVICE_CONNECTED: u32 = 0x0000_0001;
        const GAMEINPUT_BLOCKING_ENUMERATION: u32 = 2;
        let register: RegisterDeviceCallback =
            unsafe { std::mem::transmute(vtable_entry(input.0, 9)) };
        let mut selection = DeviceSelection {
            target,
            candidates: Vec::new(),
        };
        let mut token = 0;
        // SAFETY: `input` is live, blocking enumeration keeps `selection` valid through every
        // callback, and `token` is a writable out pointer.
        let result = unsafe {
            register(
                input.0,
                std::ptr::null_mut(),
                GAMEINPUT_KIND_GAMEPAD,
                GAMEINPUT_DEVICE_CONNECTED,
                GAMEINPUT_BLOCKING_ENUMERATION,
                (&mut selection as *mut DeviceSelection).cast(),
                select_gameinput_device,
                &mut token,
            )
        };
        if result < 0 {
            gameinput_log(format_args!(
                "RegisterDeviceCallback failed: HRESULT {result:#010x}"
            ));
            return None;
        }
        if token != 0 {
            // Remove the persistent callback before its stack context goes away; slot 13 is
            // IGameInput::UnregisterCallback in GameInput v0.
            let unregister: UnregisterCallback =
                unsafe { std::mem::transmute(vtable_entry(input.0, 13)) };
            // SAFETY: `input` and `token` are live. Blocking enumeration has completed; this waits
            // without a deadline if a final callback was already dispatched.
            if !unsafe { unregister(input.0, token, u64::MAX) } {
                gameinput_log(format_args!("UnregisterCallback did not finish"));
                return None;
            }
        }
        // Blocking enumeration has no useful ordering guarantee. Prefer the wired instance
        // explicitly: an Xbox pad connected by cable may still have its paired wireless instance
        // present, and attaching the wired WGI gamepad to that first callback sent the four-motor
        // state to the wrong link.
        selection
            .candidates
            .sort_by_key(|candidate| candidate.wireless);
        let rank = if target == Target::ANY {
            0
        } else {
            target.index
        };
        let index = (rank < selection.candidates.len())
            .then_some(rank)
            .or_else(|| (!selection.candidates.is_empty()).then_some(0));
        let Some(index) = index else {
            gameinput_log(format_args!(
                "blocking enumeration found no matching connected gamepad"
            ));
            return None;
        };
        let candidate = selection.candidates.remove(index);
        let device = candidate.device;
        let wireless = candidate.wireless;
        static OPENED: AtomicBool = AtomicBool::new(false);
        if !OPENED.swap(true, Ordering::Relaxed) {
            gameinput_log(format_args!(
                "opened the selected controller's four rumble motors over {}",
                if wireless { "wireless" } else { "cable" }
            ));
        }
        Some(GameInputPad {
            inner: Arc::new(GameInputInner {
                device,
                _input: input,
                _library: library,
            }),
            wireless,
        })
    }

    fn write(&self, motors: Motors) {
        type SetRumbleState = unsafe extern "system" fn(*mut c_void, *const GameInputRumbleParams);
        let params = gameinput_rumble(motors);
        // IGameInputDevice::SetRumbleState is vtable slot 10 in GameInput v0.
        // SAFETY: `device` is live and `params` has GameInputRumbleParams' C layout.
        unsafe {
            let set: SetRumbleState = std::mem::transmute(vtable_entry(self.inner.device.0, 10));
            set(self.inner.device.0, &params);
        }
    }
}

type GameInputDeviceCallback =
    unsafe extern "system" fn(u64, *mut c_void, *mut c_void, u64, u32, u32);

struct DeviceSelection {
    target: Target,
    candidates: Vec<GameInputCandidate>,
}

struct GameInputCandidate {
    device: GameInputPtr,
    wireless: bool,
}

/// Select `target` from GameInput's blocking enumeration. The device pointer is borrowed by the
/// callback, so the selected one is retained before the callback returns.
unsafe extern "system" fn select_gameinput_device(
    _token: u64,
    context: *mut c_void,
    device: *mut c_void,
    _timestamp: u64,
    current_status: u32,
    _previous_status: u32,
) {
    const GAMEINPUT_DEVICE_CONNECTED: u32 = 0x0000_0001;
    if context.is_null() || device.is_null() || current_status & GAMEINPUT_DEVICE_CONNECTED == 0 {
        return;
    }
    type GetDeviceInfo = unsafe extern "system" fn(*mut c_void) -> *const GameInputDeviceInfoPrefix;
    // SAFETY: GameInput invokes this with the registration context and a live IGameInputDevice.
    // GetDeviceInfo is vtable slot 3 in GameInput v0.
    let selection = unsafe { &mut *context.cast::<DeviceSelection>() };
    let get_info: GetDeviceInfo = unsafe { std::mem::transmute(vtable_entry(device, 3)) };
    let Some(info) = (unsafe { get_info(device).as_ref() }) else {
        return;
    };
    let matches = if selection.target == Target::ANY {
        is_xbox_one(info.vendor_id, info.product_id)
    } else {
        selection.target.matches(info.vendor_id, info.product_id)
    };
    if !matches {
        return;
    }
    // Keep every match until blocking enumeration finishes, then choose wired before wireless.
    // SAFETY: `device` is borrowed and live for this callback.
    selection.candidates.push(GameInputCandidate {
        device: unsafe { GameInputPtr::add_ref(device) },
        wireless: current_status & 0x0000_0080 != 0,
    });
}

/// Diagnostic for the opt-in controller log. `eprintln!` also makes the standalone Xbox example
/// useful without installing a logger.
fn gameinput_log(message: std::fmt::Arguments<'_>) {
    if std::env::var_os("HORIZON_CONTROLLER_LOG").is_some() {
        log::info!("Horizon: GameInput: {message}");
    }
}

/// A Nano-COM method pointer from `object`'s vtable.
///
/// # Safety
/// `object` must point to a live Nano-COM interface and `index` must be one of its methods.
unsafe fn vtable_entry(object: *mut c_void, index: usize) -> *const c_void {
    // SAFETY: guaranteed by the caller; the first machine word is the vtable pointer.
    let vtable = unsafe { *object.cast::<*const *const c_void>() };
    // SAFETY: guaranteed by the caller's interface and method index.
    unsafe { *vtable.add(index) }
}

/// The four levels WGI takes, 0..1 each: the heavy and light handles, then the triggers.
fn vibration(motors: Motors) -> GamepadVibration {
    let level = |level: u8| f64::from(level) / 255.0;
    GamepadVibration {
        LeftMotor: level(motors.strong),
        RightMotor: level(motors.weak),
        LeftTrigger: level(motors.left_trigger),
        RightTrigger: level(motors.right_trigger),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gameinput_keeps_all_four_channels_in_one_state() {
        assert_eq!(
            gameinput_rumble(Motors {
                strong: 255,
                weak: 128,
                left_trigger: 64,
                right_trigger: 0,
            }),
            GameInputRumbleParams {
                low_frequency: 1.0,
                high_frequency: 128.0 / 255.0,
                left_trigger: 64.0 / 255.0,
                right_trigger: 0.0,
            }
        );
        assert_eq!(
            gameinput_rumble(Motors::STOP),
            GameInputRumbleParams {
                low_frequency: 0.0,
                high_frequency: 0.0,
                left_trigger: 0.0,
                right_trigger: 0.0,
            }
        );
    }

    #[test]
    fn each_motor_keeps_its_own_channel() {
        let all = vibration(Motors {
            strong: 255,
            weak: 0,
            left_trigger: 0,
            right_trigger: 255,
        });
        assert_eq!(all.LeftMotor, 1.0);
        assert_eq!(all.RightMotor, 0.0);
        assert_eq!(all.LeftTrigger, 0.0);
        assert_eq!(all.RightTrigger, 1.0);
        let stopped = vibration(Motors::STOP);
        assert_eq!(
            (
                stopped.LeftMotor,
                stopped.RightMotor,
                stopped.LeftTrigger,
                stopped.RightTrigger
            ),
            (0.0, 0.0, 0.0, 0.0)
        );
    }
}

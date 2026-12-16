//! Client mod audio streams: open a PCM stream that the game's mixer plays
//! (`ClientHost::open_audio_stream`).
use crate::wire::{Reader, Wire, WireError, Writer};
use crate::{AccessRefusal, EntityRef, NoBackend, SoundSource};
use std::sync::Arc;

/// Where a mod audio stream is heard in the world.
#[derive(Clone, Copy, Debug, PartialEq, horizon_mod_api_macros::Wire)]
#[non_exhaustive]
pub enum StreamPlacement {
    /// Non-positional: heard at full volume with no stereo panning or distance attenuation.
    /// Keeps playing when the player leaves a world.
    Flat,
    /// Positioned at a fixed world coordinate, fading linearly to silence at `range` blocks.
    At {
        /// World-space coordinates `(x, y, z)`.
        position: [f64; 3],
        /// Maximum audible distance in blocks (must be finite and greater than 0).
        range: f32,
    },
    /// Follows a tracked client entity, fading linearly to silence at `range` blocks.
    /// While the entity is untracked, the stream reads [`AudioStreamState::Unplaced`] and
    /// plays silence while still consuming buffered audio.
    Entity {
        /// The client entity to follow.
        entity: EntityRef,
        /// Maximum audible distance in blocks (must be finite and greater than 0).
        range: f32,
    },
}

impl StreamPlacement {
    /// Validate coordinates and range.
    pub fn validate(&self) -> Result<(), SpecFault> {
        match *self {
            Self::Flat => Ok(()),
            Self::At { position, range } => {
                if !position.iter().all(|v| v.is_finite()) {
                    return Err(SpecFault::BadPosition);
                }
                if !range.is_finite() || range <= 0.0 {
                    return Err(SpecFault::BadRange);
                }
                Ok(())
            }
            Self::Entity { range, .. } => {
                if !range.is_finite() || range <= 0.0 {
                    return Err(SpecFault::BadRange);
                }
                Ok(())
            }
        }
    }
}

/// Configuration for opening a client mod audio stream (`ClientHost::open_audio_stream`).
#[derive(Clone, Debug, PartialEq, horizon_mod_api_macros::Wire)]
#[non_exhaustive]
pub struct StreamSpec {
    /// Sample rate in Hz (`8_000` to `192_000`).
    pub rate: u32,
    /// Interleaved channel count: `1` (mono) or `2` (stereo).
    /// Only mono streams are stereo-panned when positioned; stereo streams still attenuate by distance.
    pub channels: u16,
    /// Sound category whose volume slider scales this stream (together with Master).
    pub source: SoundSource,
    /// Initial spatial placement.
    pub placement: StreamPlacement,
    /// Initial stream volume multiplier (`0.0` to `2.0`, finite).
    pub volume: f32,
    /// Target prebuffer in milliseconds (`1` to `450`) accumulated before playback begins
    /// or resumes after an underrun.
    pub prebuffer_ms: u32,
}

impl StreamSpec {
    /// Minimum accepted sample rate in Hz.
    pub const MIN_RATE: u32 = 8_000;
    /// Maximum accepted sample rate in Hz.
    pub const MAX_RATE: u32 = 192_000;
    /// Maximum accepted stream volume multiplier.
    pub const MAX_VOLUME: f32 = 2.0;
    /// Minimum accepted prebuffer target in milliseconds.
    pub const MIN_PREBUFFER_MS: u32 = 1;
    /// Maximum accepted prebuffer target in milliseconds.
    pub const MAX_PREBUFFER_MS: u32 = 450;

    /// Construct a flat, full-volume stream spec with a 60 ms prebuffer.
    pub fn new(rate: u32, channels: u16, source: SoundSource) -> Self {
        Self {
            rate,
            channels,
            source,
            placement: StreamPlacement::Flat,
            volume: 1.0,
            prebuffer_ms: 60,
        }
    }

    /// Set the initial placement.
    pub fn with_placement(mut self, placement: StreamPlacement) -> Self {
        self.placement = placement;
        self
    }

    /// Set the initial volume multiplier.
    pub fn with_volume(mut self, volume: f32) -> Self {
        self.volume = volume;
        self
    }

    /// Set the prebuffer target in milliseconds.
    pub fn with_prebuffer_ms(mut self, prebuffer_ms: u32) -> Self {
        self.prebuffer_ms = prebuffer_ms;
        self
    }

    /// Validate all fields of this specification.
    pub fn validate(&self) -> Result<(), SpecFault> {
        if !(Self::MIN_RATE..=Self::MAX_RATE).contains(&self.rate) {
            return Err(SpecFault::BadRate);
        }
        if !matches!(self.channels, 1 | 2) {
            return Err(SpecFault::BadChannels);
        }
        if !self.volume.is_finite() || !(0.0..=Self::MAX_VOLUME).contains(&self.volume) {
            return Err(SpecFault::BadVolume);
        }
        if !(Self::MIN_PREBUFFER_MS..=Self::MAX_PREBUFFER_MS).contains(&self.prebuffer_ms) {
            return Err(SpecFault::BadPrebuffer);
        }
        self.placement.validate()
    }
}

/// Current playback state of an open [`AudioStreamRef`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, horizon_mod_api_macros::Wire)]
#[non_exhaustive]
pub enum AudioStreamState {
    /// Waiting for buffered audio to reach `prebuffer_ms` (initial fill or after an underrun).
    Buffering,
    /// Actively mixing buffered samples into the output.
    Playing,
    /// Positional stream with no resolved position (untracked entity, or after leaving a level
    /// or changing dimension until the next `set_placement`). Silent, while still consuming audio.
    Unplaced,
    /// Permanently stopped (explicitly, on drop, or because audio output was lost).
    #[default]
    Stopped,
}

/// Which field of a [`StreamSpec`] was invalid.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, horizon_mod_api_macros::Wire)]
#[non_exhaustive]
pub enum SpecFault {
    /// Sample rate outside `8_000..=192_000` Hz.
    BadRate,
    /// Channel count is neither `1` nor `2`.
    BadChannels,
    /// Volume is not finite or outside `0.0..=2.0`.
    BadVolume,
    /// Spatial range is not finite or `<= 0.0`.
    BadRange,
    /// Spatial position contains a non-finite coordinate.
    BadPosition,
    /// Prebuffer target is outside `1..=450` ms.
    BadPrebuffer,
}

impl std::fmt::Display for SpecFault {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::BadRate => f.write_str("sample rate must be between 8000 and 192000 Hz"),
            Self::BadChannels => f.write_str("channel count must be 1 or 2"),
            Self::BadVolume => f.write_str("volume must be finite and between 0.0 and 2.0"),
            Self::BadRange => f.write_str("spatial range must be finite and greater than 0"),
            Self::BadPosition => f.write_str("spatial position coordinates must be finite"),
            Self::BadPrebuffer => f.write_str("prebuffer_ms must be between 1 and 450"),
        }
    }
}

/// Why `ClientHost::open_audio_stream` refused to open a stream.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, horizon_mod_api_macros::Wire)]
#[non_exhaustive]
pub enum AudioRefusal {
    /// The supplied [`StreamSpec`] failed validation.
    InvalidSpec(SpecFault),
    /// The per-mod (32) or global (64) open stream limit has been reached.
    TooManyStreams,
    /// Audio output is unavailable (lost or failed to reopen).
    NoOutput,
    /// Streams are unavailable on this side, phase, host, or without a calling mod.
    Unavailable,
}

impl std::fmt::Display for AudioRefusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidSpec(fault) => write!(f, "invalid audio stream spec: {fault}"),
            Self::TooManyStreams => f.write_str("too many open mod audio streams"),
            Self::NoOutput => f.write_str("audio output is unavailable"),
            Self::Unavailable => f.write_str("audio streams are unavailable in this context"),
        }
    }
}

impl std::error::Error for AudioRefusal {}

impl NoBackend for AudioRefusal {
    fn no_backend() -> Self {
        Self::Unavailable
    }
}

impl AccessRefusal for AudioRefusal {
    fn access_refused() -> Self {
        Self::Unavailable
    }
}

/// The game's side of an open client audio stream. Mods interact with it through
/// [`AudioStreamRef`]; a wasm mod holds it by id across the wire boundary.
pub trait AudioStreamSource: Send + Sync + 'static {
    /// Push interleaved signed 16-bit PCM samples into the stream's ring buffer.
    /// Returns the number of complete frames accepted (excess on overflow is refused;
    /// returns `0` once stopped).
    fn push(&self, samples: &[i16]) -> u32;
    /// Update the stream's spatial placement. Returns `false` if invalid or stopped.
    fn set_placement(&self, placement: StreamPlacement) -> bool;
    /// Update the stream's volume multiplier (`0.0..=2.0`, finite). Returns `false` if invalid or stopped.
    fn set_volume(&self, volume: f32) -> bool;
    /// Current playback state.
    fn state(&self) -> AudioStreamState;
    /// Milliseconds of audio currently buffered in the ring (`0` when stopped).
    fn buffered_ms(&self) -> u32;
    /// Permanently stop the stream and release its ring buffer.
    fn stop(&self);
}
crate::wire::wire_handlers::handler!(dyn AudioStreamSource, "AudioStreamSource");

/// A held handle to an open client audio stream (`ClientHost::open_audio_stream`).
///
/// Native mods may send this handle to another thread and push samples directly without
/// waiting on the game thread. Dropping the last handle stops the stream and releases its buffer.
// no wire: the alias uses the handler's held Arc slot, not a separate value codec.
pub type AudioStreamRef = Arc<dyn AudioStreamSource>;

impl std::fmt::Debug for dyn AudioStreamSource {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AudioStreamRef")
            .field("state", &self.state())
            .finish()
    }
}

const _: () = {
    fn assert_send<T: Send>() {}
    let _ = assert_send::<AudioStreamRef>;
};

/// Microphone permission state for client mods (`ClientHost::microphone_permission`).
/// A mod declares `[native] microphone = true` in its manifest before requesting.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, horizon_mod_api_macros::Wire)]
#[non_exhaustive]
pub enum MicrophonePermission {
    /// The player has not been asked yet.
    #[default]
    NotAsked,
    /// The player granted microphone access.
    Granted,
    /// The player denied microphone access, or it was revoked.
    Denied,
}

/// Configuration for opening a microphone capture stream.
#[derive(Clone, Copy, Debug, PartialEq, Eq, horizon_mod_api_macros::Wire)]
#[non_exhaustive]
pub struct CaptureSpec {
    /// Sample rate in Hz (`8_000` to `192_000`); capture is always mono.
    pub rate: u32,
}

impl CaptureSpec {
    /// Construct a capture spec at `rate` Hz.
    pub fn new(rate: u32) -> Self {
        Self { rate }
    }
    /// Validate the sample rate.
    pub fn validate(&self) -> Result<(), SpecFault> {
        if (StreamSpec::MIN_RATE..=StreamSpec::MAX_RATE).contains(&self.rate) {
            Ok(())
        } else {
            Err(SpecFault::BadRate)
        }
    }
}

/// Why `ClientHost::open_microphone_capture` refused to open a stream.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, horizon_mod_api_macros::Wire)]
#[non_exhaustive]
pub enum CaptureRefusal {
    /// The supplied [`CaptureSpec`] failed validation.
    InvalidSpec(SpecFault),
    /// Microphone permission is not granted; read the state and request first.
    PermissionDenied(MicrophonePermission),
    /// No capture device is available.
    NoInput,
    /// Capture is unavailable on this side, phase, host, or without a calling mod
    /// that declared `[native] microphone = true`.
    Unavailable,
}

impl std::fmt::Display for CaptureRefusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidSpec(fault) => write!(f, "invalid capture spec: {fault}"),
            Self::PermissionDenied(_) => f.write_str("microphone permission is not granted"),
            Self::NoInput => f.write_str("no microphone input is available"),
            Self::Unavailable => f.write_str("microphone capture is unavailable in this context"),
        }
    }
}
impl std::error::Error for CaptureRefusal {}
impl NoBackend for CaptureRefusal {
    fn no_backend() -> Self {
        Self::Unavailable
    }
}
impl AccessRefusal for CaptureRefusal {
    fn access_refused() -> Self {
        Self::Unavailable
    }
}

/// The game's side of an open microphone capture stream. Frames arrive only
/// while the stream is open and permission stays granted; revocation closes it.
pub trait MicrophoneSource: Send + Sync + 'static {
    /// Poll up to `max` mono signed 16-bit PCM samples at the spec rate.
    /// Empty when none are ready or the stream closed. The samples return by
    /// value so the same call crosses the wire boundary for wasm mods.
    fn poll(&self, max: u32) -> Vec<i16>;
    /// Whether capture is still running.
    fn running(&self) -> bool;
    /// Permanently stop capture and release the device.
    fn stop(&self);
}
crate::wire::wire_handlers::handler!(dyn MicrophoneSource, "MicrophoneSource");

/// A held handle to an open microphone capture stream.
// no wire: the alias uses the handler's held Arc slot, not a separate value codec.
pub type MicrophoneRef = Arc<dyn MicrophoneSource>;

impl std::fmt::Debug for dyn MicrophoneSource {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MicrophoneRef")
            .field("running", &self.running())
            .finish()
    }
}

/// Synthetic capture source: deterministic samples for tests and host bring-up,
/// standing in for a device until the platform capture backend lands.
// no wire: a host-side source behind MicrophoneRef, never a value on the wire.
#[non_exhaustive]
pub struct SyntheticMicrophone {
    samples: std::sync::Mutex<std::collections::VecDeque<i16>>,
    running: std::sync::atomic::AtomicBool,
}

impl SyntheticMicrophone {
    /// A synthetic source preloaded with `samples`, running until drained or stopped.
    pub fn new(samples: Vec<i16>) -> Self {
        Self {
            samples: std::sync::Mutex::new(samples.into()),
            running: std::sync::atomic::AtomicBool::new(true),
        }
    }
}

impl MicrophoneSource for SyntheticMicrophone {
    fn poll(&self, max: u32) -> Vec<i16> {
        if !self.running() {
            return Vec::new();
        }
        let mut queue = self.samples.lock().unwrap();
        let n = (max as usize).min(queue.len());
        let samples: Vec<i16> = queue.drain(..n).collect();
        if queue.is_empty() {
            self.stop();
        }
        samples
    }
    fn running(&self) -> bool {
        self.running.load(std::sync::atomic::Ordering::SeqCst)
    }
    fn stop(&self) {
        self.running
            .store(false, std::sync::atomic::Ordering::SeqCst);
    }
}

#[cfg(test)]
mod capture_tests {
    use super::*;

    #[test]
    fn synthetic_frames_flow_then_stop_on_close() {
        let mic = SyntheticMicrophone::new(vec![1, 2, 3, 4]);
        assert_eq!(mic.poll(3), [1, 2, 3]);
        assert!(mic.running());
        mic.stop();
        assert_eq!(mic.poll(3), Vec::<i16>::new());
        assert!(!mic.running());
    }

    #[test]
    fn capture_spec_validates_rate() {
        assert!(CaptureSpec::new(48_000).validate().is_ok());
        assert_eq!(CaptureSpec::new(100).validate(), Err(SpecFault::BadRate));
    }
}

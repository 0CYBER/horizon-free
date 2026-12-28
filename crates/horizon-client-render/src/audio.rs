//! Sound playback: vanilla's `SoundEngine` bookkeeping (`sound_engine`) over a
//! small mixer standing in for OpenAL: one channel per source with its gain,
//! pitch, linear distance attenuation (`AL_LINEAR_DISTANCE`, reference 0,
//! rolloff 1), looping, relative flag and source state, Ogg/Vorbis decoding
//! (streams on a worker thread) and OpenAL Soft's mixing: mono sources panned
//! and attenuated, multi-channel buffers (stereo music and records) played
//! direct as OpenAL does.
pub(crate) mod capture;
mod hrtf;
mod streams;

use crate::Result;
use crate::sound_engine::{
    Attenuation, Backend, Bound, ChannelId, InstanceId, PlayResult, SoundEngine, SoundInstance,
    Sounds, TickContext,
};
use crate::sound_events::{Sound, SoundRegistry};
#[cfg(feature = "audio")]
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use horizon_assets::resource_source::ResourceSource;
use horizon_core::random::{LegacyRandom, RandomSource};
use std::path::Path;
use std::{
    collections::HashMap,
    sync::{
        Arc, Mutex, Weak,
        atomic::{AtomicUsize, Ordering},
    },
};

mod decode;
mod fx;
mod reverb;
#[cfg(test)]
use decode::CACHE_BYTES;
use decode::{Samples, SoundCache, decode};
use fx::Muffle;

/// An OpenAL source's state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    Initial,
    Playing,
    Paused,
    Stopped,
    /// Initial, held for a source a client mod paused (`Backend::hold`): it starts paused.
    Held,
}
/// An OpenAL source.
struct Channel {
    samples: Samples,
    stream: Option<StreamState>,
    position: f64,
    state: State,
    gain: f32,
    pitch: f32,
    /// `AL_LINEAR_DISTANCE` max distance, or no attenuation.
    linear: Option<f32>,
    looping: bool,
    at: [f32; 3],
    relative: bool,
    /// Whose sounds these are: 0 the game's, another splitscreen player's (`Audio::share`).
    owner: u8,
    /// Its world (`Mixer::world_id`; 0 none).
    world: u32,
    /// The sound file it started and when, to tell another player's copy of it.
    started: Option<(String, std::time::Instant)>,
    /// Its sound event plays clearly through a mod's muffle (`Audio::muffle`).
    unmuffled: bool,
    /// Where the mixer left it at the end of its last buffer, gliding to `gain` and `pitch`;
    /// None before its first buffer, which plays at them at once unless `rising`.
    played: Option<Played>,
    /// Its first buffer rises from silence: a mod's sound, whose level its fades steer
    /// (`SoundRef::fade`), and which the engine's first tick may already have raised.
    rising: bool,
    /// Per-sound gain, filtering, and shared reverb sends (`SoundPlay::effects`).
    effects: mod_api::SoundEffects,
    /// Fixed-size per-voice filter and send state (no heap allocation).
    fx: fx::VoiceFx,
    binaural: Option<Box<hrtf::Voice>>,
}
/// A channel's levels and speed as the mixer plays them: `[left, right, gain]` (`gain` is the
/// mono output's) and the source frames per output frame.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Played {
    gains: [f32; 3],
    step: f64,
}
/// How fast a channel's levels glide to a new volume, as a time constant in seconds: the game
/// sets volumes once a tick (50 ms), and a step there would click (as `MUFFLE_GLIDE`). OpenAL
/// Soft, which vanilla plays through, ramps a source's gains across each update the same way.
const GAIN_GLIDE: f32 = 0.008;
/// How fast its speed glides to a new pitch: a pitch set each tick (an engine's revs) slides
/// between the ticks instead of stepping.
const PITCH_GLIDE: f32 = 0.025;
/// How fast a channel stopped while it played fades out (`Released`), so it doesn't stop
/// mid-wave with a click (OpenAL Soft fades a stopped voice out too).
const RELEASE_GLIDE: f32 = 0.003;
/// A level below which a glide has arrived, or a released channel is silent.
const SETTLED: f32 = 1e-5;
/// A channel stopped while it played, still fading out (`RELEASE_GLIDE`).
struct Released {
    samples: Arc<Vec<f32>>,
    source_channels: usize,
    position: f64,
    looping: bool,
    played: Played,
    muffled: bool,
    owner: u8,
    fx: Option<(mod_api::SoundEffects, fx::VoiceFx)>,
    binaural: Option<Box<hrtf::Voice>>,
}
impl Released {
    /// `c` fading out from where it plays, when it is stopped mid-sound.
    fn from(c: &mut Channel) -> Option<Released> {
        if c.state != State::Playing {
            return None;
        }
        let (Some(played), Some((samples, _, source_channels))) = (c.played, &c.samples) else {
            return None;
        };
        if played.gains.iter().all(|g| g.abs() < SETTLED) {
            return None;
        }
        let fx = (!c.fx.is_plain(&c.effects)).then_some((c.effects, c.fx));
        let binaural = fx.is_none().then(|| c.binaural.take()).flatten();
        Some(Released {
            samples: samples.clone(),
            source_channels: usize::from(*source_channels),
            position: c.position,
            looping: c.looping,
            played,
            muffled: !c.unmuffled,
            owner: c.owner,
            fx,
            binaural,
        })
    }
}
struct Mixer {
    hrtf: hrtf::Banks,
    channels: crate::fast_hash::FxHashMap<ChannelId, Channel>,
    listener: [f64; 3],
    listener_yaw: f32,
    listener_pitch: f32,
    /// Splitscreen: the other players' cameras (position, yaw, pitch) by owner. A world sound is
    /// heard from the nearest camera, and panned half as wide while several share the speakers.
    listeners: crate::fast_hash::FxHashMap<u8, ([f64; 3], f32, f32)>,
    /// Each camera's world by owner, as ids: the callback compares and copies integers.
    worlds: crate::fast_hash::FxHashMap<u8, u32>,
    /// World names by id - 1 (`world_id`).
    world_names: Vec<String>,
    /// The callback's cameras (position, basis, world), kept to be refilled without allocating.
    cameras: Vec<([f64; 3], Basis, u32)>,
    /// Client mod audio streams (`ClientHost::open_audio_stream`), each with its preallocated ring.
    pub(super) mod_streams: Vec<streams::StreamVoice>,
    /// Effective category gains (`master * source_volume[i]`, without music fade) for mod streams.
    pub(super) stream_category_gains: [f32; 11],
    /// A mod's muffle of the sounds it does not exempt.
    muffle: Muffle,
    /// Voices share buses within a player, so one level can unload independently.
    reverbs: reverb::Owners,
    /// Channels stopped while they played, fading out.
    released: Vec<Released>,
    limiter_peak: f32,
    /// The output device the stream was opened on (`Library.currentDeviceName`).
    #[cfg(feature = "audio")]
    device_name: String,
    /// How the stream reported the output lost, if it did (`Lost`).
    #[cfg(any(feature = "audio", test))]
    lost: Option<Lost>,
    /// The stream's recent backend errors, which tell a dead stream from a hiccup.
    #[cfg(any(feature = "audio", test))]
    stream_errors: StreamErrors,
    /// How many times the output's buffer has been doubled this session (`buffer_frames`).
    #[cfg(any(feature = "audio", test))]
    buffer_steps: u32,
    /// The live output's format, while a stream is open: what a capture records.
    output: Option<AudioOutput>,
    /// Identifies which running callback is allowed to touch the mixer.
    #[cfg(feature = "audio")]
    stream_token: Option<Arc<StreamToken>>,
    /// Frames the output callback has mixed in this session, across reopens:
    /// a capture's `started_stream_frame` counts from here.
    output_frames: u64,
    /// The active capture's handoff to its writer, while one runs.
    capture: Option<Arc<capture::Producer>>,
}

/// A live output stream's format and device.
#[derive(Clone, Debug, PartialEq)]
pub struct AudioOutput {
    pub device_name: String,
    pub sample_rate: u32,
    pub channels: u16,
    pub sample_format: String,
}

impl Default for Mixer {
    fn default() -> Self {
        Self {
            hrtf: Default::default(),
            channels: Default::default(),
            listener: [0.0; 3],
            listener_yaw: 0.0,
            listener_pitch: 0.0,
            listeners: Default::default(),
            worlds: Default::default(),
            world_names: Vec::new(),
            cameras: Vec::new(),
            mod_streams: Vec::new(),
            stream_category_gains: [1.0; 11],
            muffle: Muffle::default(),
            reverbs: reverb::Owners::default(),
            released: Vec::new(),
            limiter_peak: 0.0,
            #[cfg(feature = "audio")]
            device_name: String::new(),
            #[cfg(any(feature = "audio", test))]
            lost: None,
            #[cfg(any(feature = "audio", test))]
            stream_errors: StreamErrors::default(),
            #[cfg(any(feature = "audio", test))]
            buffer_steps: 0,
            output: None,
            #[cfg(feature = "audio")]
            stream_token: None,
            output_frames: 0,
            capture: None,
        }
    }
}

/// How the output was lost, as the stream's error callback saw it. The worse one wins.
#[cfg(any(feature = "audio", test))]
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Lost {
    /// The stream stopped on a device that is still there (`StreamErrors::dead`): on ALSA an
    /// underrun the stream doesn't come back from, as cpal reports POLLERR again and again
    /// without preparing the PCM. Any stall longer than the buffer does it. Only the stream is
    /// opened again, with a longer buffer (`buffer_frames`), and the mixer keeps its channels,
    /// so the sounds playing go on. OpenAL Soft rides out an underrun under vanilla the same way:
    /// a hitch never stops a sound there.
    Stream,
    /// The device is gone (`Library.isCurrentDeviceDisconnected`): `SoundEngine.reload`, every
    /// sound stopped and the output opened again.
    Device,
}
#[cfg(any(feature = "audio", test))]
impl Mixer {
    /// An error from the stream at `now`; `gone` when it said its device is
    /// (`DeviceNotAvailable`), otherwise a backend error such as ALSA's POLLERR.
    fn stream_error(&mut self, gone: bool, now: std::time::Instant) {
        let lost = if gone {
            Some(Lost::Device)
        } else {
            self.stream_errors.dead(now).then_some(Lost::Stream)
        };
        if lost > self.lost {
            if lost == Some(Lost::Stream) {
                log::warn!("Horizon: the audio stream stopped; opening it again");
            }
            self.lost = lost;
        }
        if self.lost.is_some()
            && let Some(producer) = &self.capture
        {
            producer.fail(if self.lost == Some(Lost::Device) {
                "the audio output device was lost during capture"
            } else {
                "the audio output stream stopped during capture"
            });
        }
    }
    /// Takes a stopped stream (`Lost::Stream`), doubling the next stream's buffer up to
    /// `LONGEST_BUFFER`. A lost device is left to `should_change_device`.
    fn take_stopped_stream(&mut self) -> bool {
        if self.lost != Some(Lost::Stream) {
            return false;
        }
        self.lost = None;
        if buffer_frames(self.buffer_steps) < LONGEST_BUFFER {
            self.buffer_steps += 1;
        }
        true
    }
    /// Takes a lost device (`Lost::Device`).
    fn take_lost_device(&mut self) -> bool {
        let lost = self.lost == Some(Lost::Device);
        if lost {
            self.lost = None;
        }
        lost
    }
}
/// The buffer asked for on Linux first, in frames: about 23 ms at 44.1 kHz, so sound effects
/// come out without the ~100 ms delay of the ALSA backend's default buffer.
#[cfg(any(feature = "audio", test))]
const SHORT_BUFFER: u32 = 1024;
/// The longest buffer the doubling reaches: about 93 ms at 44.1 kHz, near the backend's default.
#[cfg(any(feature = "audio", test))]
const LONGEST_BUFFER: u32 = 4096;
/// The frames asked for after the stream stopped on underruns `steps` times (`Lost::Stream`):
/// `SHORT_BUFFER` doubled each time, up to `LONGEST_BUFFER`. A machine that can't keep the
/// short buffer fed gets a longer one instead of a stream that stops every few seconds.
#[cfg(any(feature = "audio", test))]
fn buffer_frames(steps: u32) -> u32 {
    SHORT_BUFFER
        .checked_shl(steps)
        .unwrap_or(u32::MAX)
        .min(LONGEST_BUFFER)
}

/// A stream's backend errors close together (`StreamErrors::dead`).
#[cfg(any(feature = "audio", test))]
#[derive(Default)]
struct StreamErrors {
    /// When the current run of errors began, and how many it holds.
    since: Option<std::time::Instant>,
    count: u32,
}
#[cfg(any(feature = "audio", test))]
impl StreamErrors {
    /// Errors this close together...
    const WINDOW: std::time::Duration = std::time::Duration::from_secs(2);
    /// ...this many of them: the stream is dead. Under vanilla a device that fails unrecoverably
    /// reads as disconnected (`ALC_CONNECTED`, the `ALC_EXT_disconnect` extension), and
    /// `SoundEngine` opens the output again; cpal reports a dead ALSA stream (`alsa::poll()`
    /// returning POLLERR, over and over) as a backend error like any other, so a run of them
    /// stands for it. One alone is a hiccup the stream recovers from.
    const DEAD_AFTER: u32 = 3;
    /// One more backend error at `now`: whether the stream counts as dead.
    fn dead(&mut self, now: std::time::Instant) -> bool {
        match self.since {
            Some(since) if now.duration_since(since) <= Self::WINDOW => self.count += 1,
            _ => {
                self.since = Some(now);
                self.count = 1;
            }
        }
        self.count >= Self::DEAD_AFTER
    }
}

/// Opening the output again after it failed: a few more tries, a couple of seconds apart, so a
/// device that is gone for good isn't asked forever.
#[cfg(any(feature = "audio", test))]
#[derive(Default, Debug, PartialEq)]
struct Reopen {
    /// The tries left; 0 while the output plays, or after the last try.
    tries: u32,
    /// Ticks since the last try.
    ticks: u32,
}
#[cfg(any(feature = "audio", test))]
impl Reopen {
    const TRIES: u32 = 5;
    /// Two seconds of client ticks.
    const TICKS: u32 = 40;
    /// The output failed to open: whether to keep trying.
    fn failed(&mut self, retrying: bool) -> bool {
        self.ticks = 0;
        self.tries = if retrying {
            self.tries.saturating_sub(1)
        } else {
            Self::TRIES
        };
        self.tries > 0
    }
    /// A tick while tries are left: whether to try now.
    fn due(&mut self) -> bool {
        if self.tries == 0 {
            return false;
        }
        self.ticks += 1;
        self.ticks >= Self::TICKS
    }
}
/// A camera's forward, up and right vectors.
type Basis = ([f64; 3], [f64; 3], [f64; 3]);
impl Mixer {
    /// `Library.createAttributes`: HRTF applies only to a stereo device.
    /// Set up histories away from the output callback, including on a reopen.
    fn prepare_hrtf(&mut self, channels: usize, rate: u32) {
        if !self.hrtf.select(channels, rate) {
            return;
        }
        let active = self.hrtf.current().is_some();
        for channel in self.channels.values_mut() {
            if channel.samples.as_ref().is_some_and(|s| s.2 == 1) {
                channel.binaural = active.then(hrtf::Voice::new);
                channel.played = None;
            }
        }
        self.released.retain(|r| r.binaural.is_none());
    }
    fn live_output(&self) -> Option<&AudioOutput> {
        #[cfg(any(feature = "audio", test))]
        if self.lost.is_some() {
            return None;
        }
        self.output.as_ref()
    }
    /// The id of world `name` (1 and up), given once per name.
    fn world_id(&mut self, name: &str) -> u32 {
        let i = match self.world_names.iter().position(|w| w == name) {
            Some(i) => i,
            None => {
                self.world_names.push(name.to_owned());
                self.world_names.len() - 1
            }
        };
        i as u32 + 1
    }
}
/// A sound the player could have heard (`SoundEventListener.onPlaySound`):
/// what the subtitle overlay needs.
#[derive(Clone, Debug, PartialEq)]
pub struct Heard {
    /// The `subtitle` translation key of the sound event.
    pub subtitle: String,
    /// The instance's position (relative sounds report their raw coordinates).
    pub at: Option<[f64; 3]>,
    /// `SoundEngine.getRange`: infinite for relative and non-attenuated sounds.
    pub range: f32,
    pub looping: bool,
}
/// A mod's muffle (`Audio::muffle`): its full strength, and the ticks it fades over and has left.
#[derive(Clone, Copy, Debug, PartialEq)]
struct MuffleFade {
    amount: f32,
    lowpass: f32,
    ticks: u32,
    left: u32,
}
impl MuffleFade {
    /// `[amount, lowpass]` now: full when set, falling in a straight line to none.
    fn level(&self) -> [f32; 2] {
        let left = self.left as f32 / self.ticks as f32;
        [self.amount * left, self.lowpass * left]
    }
}
/// The mixer side of the engine (`Backend`).
pub struct MixerBackend {
    mixer: Arc<Mutex<Mixer>>,
    root: ResourceSource,
    cache: Arc<Mutex<SoundCache>>,
    /// The decoder thread for static sounds, started with the first one.
    decoder: Option<std::sync::mpsc::SyncSender<Decode>>,
    stream_budget: Arc<StreamBudget>,
    next: ChannelId,
    live: bool,
    /// Whose channels these are (`Channel::owner`).
    owner: u8,
    world: u32,
    /// How many other players share this output: alone, a sound never looks for its copy.
    shares: Arc<std::sync::atomic::AtomicUsize>,
    /// Client mods' own samples (`Audio::play_mod_pcm`) by their sound's location, kept while
    /// their instance may still start (a delayed play, or a loop's repeat after its delay).
    mod_pcm: HashMap<String, ModPcm>,
    /// The last `mod_pcm` location's number; never reused.
    mod_pcm_next: u64,
}
/// A client mod's samples for one play (`Audio::play_mod_pcm`).
struct ModPcm {
    samples: Samples,
    /// The frame its first start begins at; later repeats begin at 0.
    start: u64,
    /// Its engine instance, once added.
    instance: Option<InstanceId>,
}
/// The namespace of client mods' sample locations (`Audio::play_mod_pcm`): no sound file has it.
const MOD_PCM_LOCATION: &str = "horizon:mod_pcm/";
/// A splitscreen player's backend leaving: its camera and sounds go with it.
impl Drop for MixerBackend {
    fn drop(&mut self) {
        if self.owner == 0 {
            return;
        }
        self.shares
            .fetch_sub(1, std::sync::atomic::Ordering::Relaxed);
        if let Ok(mut m) = self.mixer.lock() {
            m.listeners.remove(&self.owner);
            m.worlds.remove(&self.owner);
            let owner = self.owner;
            m.channels.retain(|_, c| c.owner != owner);
            m.discard_tails(owner);
        }
    }
}
/// Splitscreen: each shared backend's channel ids start at a block of their own, never handed out
/// again, so a player in a seat used before never reuses an id a departed one's decoder may
/// still attach to. The game's own backend counts from 0, as before.
static SHARED_CHANNELS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
/// Two players' copies of one sound: started within this of each other.
const SAME_SOUND: std::time::Duration = std::time::Duration::from_millis(150);
/// Decoded interleaved samples, their rate and channel count.
type PcmSamples = (Arc<Vec<f32>>, u32, u16);
/// A static sound to decode for a channel waiting on it.
struct Decode {
    key: String,
    source: ResourceSource,
    path: String,
    channel: ChannelId,
    looping: bool,
}
/// Give a channel waiting on its sound the decoded samples and start it, as
/// the buffer future attaching and playing the source. A failed load stops
/// the channel for the engine to reap; a source stopped or released meanwhile
/// stays so, and a held one starts paused.
fn attach(mixer: &Mutex<Mixer>, channel: ChannelId, samples: Samples, looping: bool) {
    attach_at(mixer, channel, samples, looping, 0);
}
/// [`attach`], starting `start` frames in.
fn attach_at(
    mixer: &Mutex<Mixer>,
    channel: ChannelId,
    samples: Samples,
    looping: bool,
    start: u64,
) {
    if let Ok(mut m) = mixer.lock() {
        m.attach_at(channel, samples, looping, start, None);
    }
}

impl Mixer {
    fn attach_at(
        &mut self,
        channel: ChannelId,
        samples: Samples,
        looping: bool,
        start: u64,
        stream: Option<StreamState>,
    ) {
        let Some(c) = self.channels.get_mut(&channel) else {
            return;
        };
        if !matches!(c.state, State::Initial | State::Held) {
            return;
        }
        c.stream = stream;
        if let Some((_, _, channels)) = &samples {
            if *channels == 1 && self.hrtf.current().is_some() {
                c.binaural = Some(hrtf::Voice::new());
            }
            c.position = start as f64;
            c.looping |= looping;
            c.state = if c.state == State::Held {
                State::Paused
            } else {
                State::Playing
            };
        } else {
            c.state = State::Stopped;
        }
        c.samples = samples;
    }
}

#[derive(Default)]
struct StreamSamples {
    used: usize,
    slack: usize,
    trim_requested: bool,
}

/// Per-output limits shared by its splitscreen players and resource generations.
struct StreamBudget {
    workers: AtomicUsize,
    samples: Mutex<StreamSamples>,
    trimmed: std::sync::Condvar,
    max_workers: usize,
    max_samples: usize,
}

impl StreamBudget {
    fn new(max_workers: usize, max_samples: usize) -> Self {
        Self {
            workers: AtomicUsize::new(0),
            samples: Mutex::default(),
            trimmed: std::sync::Condvar::new(),
            max_workers,
            max_samples,
        }
    }
}

impl Default for StreamBudget {
    fn default() -> Self {
        // Two decoders and 640 MiB of PCM capacity between all decoding and retained
        // streams. Two copies of the longest prepared track (~304 MiB each) fit once decoded.
        Self::new(2, (640 << 20) / size_of::<f32>())
    }
}

enum StreamState {
    Decoding { _pending: Arc<()> },
    Loaded { _pcm: StreamPcm },
}

/// Accounts for PCM capacity from before a decoder grows its buffer until the
/// mixer drops that buffer, including while the sound is paused or looping.
struct StreamPcm {
    budget: Arc<StreamBudget>,
    capacity: usize,
    used_len: usize,
}

impl StreamPcm {
    fn new(budget: Arc<StreamBudget>) -> Self {
        Self {
            budget,
            capacity: 0,
            used_len: 0,
        }
    }

    fn trim_requested(&self) -> bool {
        self.budget
            .samples
            .lock()
            .is_ok_and(|state| state.trim_requested)
    }

    /// Prefer exponential growth, but only take the spare capacity the mixer has.
    /// When another decoding stream holds unfilled growth slack that would cover
    /// `minimum`, ask it to trim and wait briefly rather than failing early.
    fn grow(
        &mut self,
        minimum: usize,
        preferred: usize,
        cancelled: &impl Fn() -> bool,
    ) -> Option<usize> {
        let mut state = self.budget.samples.lock().ok()?;
        let deadline = std::time::Instant::now() + std::time::Duration::from_millis(500);
        loop {
            let available = self.budget.max_samples.saturating_sub(state.used);
            let next = preferred.min(self.capacity + available);
            if next >= minimum {
                let added = next - self.capacity;
                state.used += added;
                state.slack += added;
                self.capacity = next;
                return Some(self.capacity);
            }
            let my_slack = self.capacity - self.used_len;
            let other_slack = state.slack.saturating_sub(my_slack);
            let needed = minimum - self.capacity;
            if cancelled() || available + other_slack < needed {
                return None;
            }
            state.trim_requested = true;
            let now = std::time::Instant::now();
            if now >= deadline {
                return None;
            }
            let wait = (deadline - now).min(std::time::Duration::from_millis(5));
            let (guard, _) = self.budget.trimmed.wait_timeout(state, wait).ok()?;
            state = guard;
        }
    }

    fn record_len(&mut self, len: usize) -> bool {
        let new_len = len.min(self.capacity);
        let old_slack = self.capacity - self.used_len;
        let new_slack = self.capacity - new_len;
        self.used_len = new_len;
        if let Ok(mut state) = self.budget.samples.lock() {
            state.slack = state.slack - old_slack + new_slack;
            state.trim_requested && new_slack > 0
        } else {
            false
        }
    }

    fn trim(&mut self, capacity: usize) {
        if self.capacity != capacity {
            let old_slack = self.capacity - self.used_len;
            let new_len = self.used_len.min(capacity);
            let new_slack = capacity - new_len;
            let released = self.capacity - capacity;
            self.capacity = capacity;
            self.used_len = new_len;
            if let Ok(mut state) = self.budget.samples.lock() {
                state.used -= released;
                state.slack = state.slack - old_slack + new_slack;
                if state.slack == 0 {
                    state.trim_requested = false;
                }
                self.budget.trimmed.notify_all();
            }
        }
    }
}

impl Drop for StreamPcm {
    fn drop(&mut self) {
        self.trim(0);
    }
}

/// Holds a worker slot until exit, even after its channel is cancelled. Dropping
/// an unfinished job (including on thread launch failure) stops its channel.
struct StreamDecode {
    budget: Arc<StreamBudget>,
    mixer: Arc<Mutex<Mixer>>,
    channel: Option<ChannelId>,
    pending: Weak<()>,
    /// Where a refused file is named.
    cache: Arc<Mutex<SoundCache>>,
}

impl StreamDecode {
    fn run(mut self, source: &ResourceSource, path: &str, looping: bool) {
        let mut pcm = StreamPcm::new(self.budget.clone());
        let samples = decode(
            source,
            path,
            DecodeLimits::STREAM,
            &self.cache,
            Some(&mut pcm),
            || self.cancelled(),
        );
        self.finish(samples.map(|(s, r, c)| ((Arc::new(s), r, c), pcm)), looping);
    }

    fn cancelled(&self) -> bool {
        self.pending.strong_count() == 0
    }

    fn finish(&mut self, decoded: Option<(PcmSamples, StreamPcm)>, looping: bool) {
        if let Some(channel) = self.channel.take()
            && let Ok(mut m) = self.mixer.lock()
        {
            let (samples, stream) = decoded.map_or((None, None), |(s, pcm)| {
                (Some(s), Some(StreamState::Loaded { _pcm: pcm }))
            });
            m.attach_at(channel, samples, looping, 0, stream);
        }
    }
}

impl Drop for StreamDecode {
    fn drop(&mut self) {
        self.finish(None, false);
        self.budget.workers.fetch_sub(1, Ordering::Relaxed);
    }
}
/// The open output stream. A build without the `audio` feature (the server build, which must not
/// need libasound) never has one.
///
/// A thread of its own holds cpal's stream: CoreAudio's is not `Send`, and a `Game`, which holds its
/// `Audio`, has to be, since regions move server games between threads. Dropping this stops that
/// thread and waits for it, so the device is let go before a new stream opens, as before.
#[cfg(feature = "audio")]
struct Stream {
    stop: Option<std::sync::mpsc::Sender<()>>,
    thread: Option<std::thread::JoinHandle<()>>,
}
#[cfg(feature = "audio")]
impl Drop for Stream {
    fn drop(&mut self) {
        drop(self.stop.take());
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}
#[cfg(not(feature = "audio"))]
type Stream = std::convert::Infallible;
/// A level sound retained for the network broadcaster, in playback order.
#[derive(Clone, Debug)]
pub struct CapturedSound {
    pub event: String,
    pub position: [f64; 3],
    pub volume: f32,
    pub pitch: f32,
    pub source: usize,
    pub entity: Option<u32>,
    pub except_entity: Option<u32>,
}

impl Audio {
    /// Opens a continuous PCM audio stream for `owner` (`ClientHost::open_audio_stream`).
    pub fn open_mod_audio_stream(
        &self,
        owner: &str,
        spec: &mod_api::StreamSpec,
        initial_entity_pos: Option<[f64; 3]>,
    ) -> std::result::Result<mod_api::AudioStreamRef, mod_api::AudioRefusal> {
        let mut pool = self.mod_streams.lock().unwrap_or_else(|e| e.into_inner());
        let handle = pool.open(
            self.backend.owner,
            owner,
            spec,
            initial_entity_pos,
            &self.backend.mixer,
        )?;
        self.has_mod_streams
            .store(!pool.is_empty(), std::sync::atomic::Ordering::Relaxed);
        Ok(handle)
    }

    /// Resolves entity-following audio stream placements for the current frame.
    /// Takes no lock when no streams are open or mod audio gain is zero.
    pub fn resolve_mod_audio_entities(
        &self,
        resolve: impl FnMut(mod_api::EntityRef) -> Option<[f64; 3]>,
    ) {
        if !self
            .has_mod_streams
            .load(std::sync::atomic::Ordering::Relaxed)
            || horizon_hooks::sound::mod_audio_gain() <= 0.0
        {
            return;
        }
        let pool = self.mod_streams.lock().unwrap_or_else(|e| e.into_inner());
        pool.resolve_entities(self.backend.owner, resolve);
    }

    /// Unplaces all positional mod audio streams (on level exit or dimension change).
    pub fn unplace_mod_audio_streams(&self) {
        if !self
            .has_mod_streams
            .load(std::sync::atomic::Ordering::Relaxed)
        {
            return;
        }
        let pool = self.mod_streams.lock().unwrap_or_else(|e| e.into_inner());
        pool.unplace_positional(self.backend.owner);
    }
}

pub use capture::CaptureSnapshot;

/// The listener, the live output and the capture, for `audio status`.
#[derive(Clone, Debug, PartialEq)]
pub struct AudioStatus {
    pub listener: [f64; 3],
    pub listener_yaw: f32,
    pub listener_pitch: f32,
    pub live: bool,
    pub output: Option<AudioOutput>,
    pub capture: CaptureSnapshot,
}

pub struct Audio {
    _stream: Option<Stream>,
    device_name: String,
    pub engine: SoundEngine,
    backend: MixerBackend,
    /// Record `Heard` sounds (the subtitle overlay is listening).
    pub record_heard: bool,
    pub listener: [f64; 3],
    pub listener_yaw: f32,
    pub listener_pitch: f32,
    pub master: f32,
    /// Seeds of positional plays (the client level random's `nextLong`).
    random: LegacyRandom,
    /// Positional sounds played since the last drain, kept while the world
    /// is open to the network so guests hear them too.
    pub capture: Option<Vec<CapturedSound>>,
    /// How many times each positional sound played (the control socket's `status`),
    /// with or without an audio device.
    pub heard: std::collections::BTreeMap<String, u32>,
    /// How many times each selection was stopped ("record *", "* minecraft:…", `*` for
    /// any), with or without an audio device, as `heard`.
    pub stopped: std::collections::BTreeMap<String, u32>,
    /// The volume sliders' `SoundPreviewHandler`.
    preview: crate::sound_preview::SoundPreview,
    /// A mod's muffle fading out (`muffle`), advanced by `tick`.
    muffle: Option<MuffleFade>,
    /// Whether the mixer's muffle bus should be released once its glide finishes.
    muffle_release_pending: bool,
    /// Open client mod audio streams (`ClientHost::open_audio_stream`), kept on the main thread.
    mod_streams: Arc<Mutex<streams::StreamPool>>,
    /// Fast-path flag so ticks and frames take no lock when no mod audio streams are open.
    has_mod_streams: Arc<std::sync::atomic::AtomicBool>,
    /// Last category gains pushed to the mixer for mod streams (`master * source_volume[i]`).
    stream_category_gains: [f32; 11],
    /// `SoundEngine.lastSeenDevices`: the system default output last seen.
    #[cfg(feature = "audio")]
    default_seen: Option<String>,
    /// The ALSA cards (Linux) or Core Audio devices (macOS) last seen: listing
    /// the output devices probes every one, so it waits for these to change
    /// (`card_fingerprint`).
    #[cfg(feature = "audio")]
    cards_seen: Option<String>,
    /// The other half of `lastSeenDevices`: every output device last seen.
    #[cfg(feature = "audio")]
    devices_seen: Vec<String>,
    /// Ticks since the output devices were last looked at (`DeviceTracker.tick`).
    #[cfg(feature = "audio")]
    device_ticks: u32,
    /// Opening the output again after it failed to (`Reopen`).
    #[cfg(feature = "audio")]
    reopen: Reopen,
    /// The look at the output devices running on its own thread, until a tick
    /// takes its answer: listing them can take 100 ms (#11490).
    #[cfg(feature = "audio")]
    device_probe: Option<PendingProbe>,
    recorder: capture::Recorder,
}
/// What one look at the output devices found: the system default, the
/// fingerprint, and the device list when those say it may have changed.
#[cfg(feature = "audio")]
struct DeviceProbe {
    default: Option<String>,
    cards: Option<String>,
    devices: Option<Vec<String>>,
}
#[cfg(feature = "audio")]
type PendingProbe = Arc<Mutex<Option<DeviceProbe>>>;
/// Looks at the output devices as `should_change_device` did on the render
/// thread: the device list only when the default or the fingerprint moved.
#[cfg(feature = "audio")]
fn probe_devices(default_seen: Option<String>, cards_seen: Option<String>) -> DeviceProbe {
    let default = default_output_name();
    let cards = card_fingerprint();
    // Listing the devices probes every one (on Linux every built-in PCM,
    // printing ALSA's errors for the plugins this system lacks; on macOS
    // every Core Audio device, about 90 ms with twenty of them; on Windows
    // every endpoint, with no fingerprint to skip it); only the fingerprint's
    // devices can change the list, and it is cheap.
    let devices = (default != default_seen
        || cards_changed(cards_seen.as_deref(), cards.as_deref()))
    .then(list_output_devices);
    DeviceProbe {
        default,
        cards,
        devices,
    }
}
#[derive(Clone, Copy)]
struct DecodeLimits {
    encoded_bytes: u64,
    pcm_samples: usize,
    seconds: u32,
    streamed: bool,
}

impl DecodeLimits {
    const STATIC: Self = Self {
        encoded_bytes: 4 << 20,
        pcm_samples: (16 << 20) / size_of::<f32>(),
        seconds: 90,
        streamed: false,
    };
    // The longest prepared track is about 15 minutes at stereo 44.1 kHz
    // (~304 MiB of PCM, ~11 MiB on disk). Leave room for longer pack music.
    const STREAM: Self = Self {
        encoded_bytes: 24 << 20,
        pcm_samples: (384 << 20) / size_of::<f32>(),
        seconds: 20 * 60,
        streamed: true,
    };
    /// What to do about a file over a limit, ending the warning that names it.
    fn advice(self) -> &'static str {
        if self.streamed {
            ""
        } else {
            "; mark it `\"stream\": true` in sounds.json, which allows larger and longer sounds"
        }
    }
}

struct DecodedPcm {
    samples: Vec<f32>,
    rate: u32,
    source_channels: usize,
    limit: usize,
}

impl DecodedPcm {
    fn new(rate: u32, source_channels: usize, limits: DecodeLimits) -> Option<Self> {
        if rate == 0 || source_channels == 0 {
            return None;
        }
        // Count actual complete frames at the source rate, not the Ogg granule
        // position or estimated frame count. Interleaving/downmixing stores at most two
        // samples per frame; the separate PCM cap also bounds high-rate files.
        let frames = u64::from(rate) * u64::from(limits.seconds);
        let duration_samples = usize::try_from(frames)
            .unwrap_or(usize::MAX)
            .saturating_mul(source_channels.min(2));
        Some(Self {
            samples: Vec::new(),
            rate,
            source_channels,
            limit: limits.pcm_samples.min(duration_samples),
        })
    }

    /// Why the next packet, of `frames` frames, does not fit, when it is the file that is too long.
    fn over_limit(&self, frames: usize) -> Option<String> {
        let channels = self.source_channels.min(2);
        let required = frames
            .saturating_mul(channels)
            .saturating_add(self.samples.len());
        (required > self.limit).then(|| {
            let seconds = self.limit / channels / self.rate as usize;
            let kind = if channels == 1 { "mono" } else { "stereo" };
            format!(
                "it is longer than {seconds} seconds, the most for {kind} at {} Hz",
                self.rate
            )
        })
    }

    fn append(
        &mut self,
        buffer: &symphonia::core::audio::AudioBuffer<f32>,
        mut reservation: Option<&mut StreamPcm>,
        cancelled: &impl Fn() -> bool,
    ) -> Option<()> {
        use symphonia::core::audio::Signal;

        let spec = buffer.spec();
        if spec.rate != self.rate || spec.channels.count() != self.source_channels {
            return None;
        }
        let frames = buffer.frames();
        let channels = self.source_channels.min(2);
        let required = self
            .samples
            .len()
            .checked_add(frames.checked_mul(channels)?)?;
        if required > self.limit {
            return None;
        }
        let capacity = self.samples.capacity();
        if required > capacity {
            let preferred = required
                .max(capacity.saturating_add(capacity / 2))
                .min(self.limit);
            let next = match reservation.as_deref_mut() {
                Some(pcm) => pcm.grow(required, preferred, cancelled)?,
                None => preferred,
            };
            self.samples
                .try_reserve_exact(next - self.samples.len())
                .ok()?;
        }
        // Vorbis already gives us floats. Write its planar channels straight into the
        // output, without a second interleaved allocation for a multichannel packet.
        match self.source_channels {
            1 => self.samples.extend_from_slice(buffer.chan(0)),
            2 => {
                for (&left, &right) in buffer.chan(0).iter().zip(buffer.chan(1)) {
                    self.samples.push(left);
                    self.samples.push(right);
                }
            }
            n => {
                // OpenAL direct stereo: keep the existing odd/even downmix.
                let lefts = n.div_ceil(2) as f32;
                let rights = (n / 2) as f32;
                for frame in 0..frames {
                    let (mut left, mut right) = (0.0, 0.0);
                    for ch in 0..n {
                        let sample = buffer.chan(ch)[frame];
                        if ch.is_multiple_of(2) {
                            left += sample;
                        } else {
                            right += sample;
                        }
                    }
                    self.samples.push(left / lefts);
                    self.samples.push(right / rights);
                }
            }
        }
        if let Some(pcm) = reservation
            && (pcm.record_len(self.samples.len()) || pcm.trim_requested())
            && self.samples.capacity() > self.samples.len()
        {
            self.samples.shrink_to_fit();
            pcm.trim(self.samples.capacity());
        }
        Some(())
    }
}
/// A sound file without its variant number (`mob/creeper/say2.ogg` is `mob/creeper/say`): each
/// player's game picks its own variant of the same event.
// ponytail: variants named by a trailing number, as vanilla's are; the event name if a pack breaks it.
fn variantless(key: &str) -> &str {
    key.trim_end_matches(".ogg")
        .trim_end_matches(|c: char| c.is_ascii_digit())
}
impl MixerBackend {
    /// Splitscreen: another player's game started this same sound here just now (both clients
    /// heard it); this copy stays stopped, the first is heard from the nearest camera.
    ///
    /// A copy is recognised only by its file (without the variant), world, place and time: the
    /// games pick variants on their own and play many sounds client-side (steps, digging), so
    /// nothing marks two copies of one event. Two different events alike in all four (two
    /// players' steps on grass, side by side, within 150 ms) are heard once. That is accepted:
    /// at that distance and timing they sound like one; a doubled sound is the louder fault.
    ///
    /// A copy held for a source a client mod paused (`Backend::hold`), or paused since it started,
    /// is not heard, so it never counts as the copy heard. A held copy still looks for one: when
    /// another player's copy is heard it is dropped, or it would play the sound a second time
    /// once its source carries on. It keeps its sound, and carried on (`unpause`) it counts as
    /// started then, so another player's copy started just after is dropped.
    fn duplicate(&self, channel: ChannelId, (namespace, path): (&str, &str)) -> bool {
        // Alone: nobody else's copy, and no lock taken for it.
        if self.shares.load(std::sync::atomic::Ordering::Relaxed) == 0 {
            return false;
        }
        let Ok(mut m) = self.mixer.lock() else {
            return false;
        };
        // Alone (no other player's camera), or a sound by the listener (a click, music): its own.
        let Some(c) = m.channels.get(&channel).filter(|c| !c.relative) else {
            return false;
        };
        if m.listeners.is_empty() {
            return false;
        }
        let key = format!("{namespace}:{path}");
        let key = variantless(&key);
        let at = c.at;
        let world = c.world;
        let twin = m.channels.values().any(|o| {
            o.owner != self.owner
                && o.state != State::Stopped
                && o.world == world
                && !o.relative
                && !matches!(o.state, State::Held | State::Paused)
                && o.started
                    .as_ref()
                    .is_some_and(|(k, t)| k == key && t.elapsed() < SAME_SOUND)
                && (0..3).map(|i| (o.at[i] - at[i]).powi(2)).sum::<f32>() < 4.0
        });
        if let Some(c) = m.channels.get_mut(&channel) {
            if twin {
                c.state = State::Stopped;
            } else {
                c.started = Some((key.to_owned(), std::time::Instant::now()));
            }
        }
        twin
    }
    fn with(&self, channel: ChannelId, f: impl FnOnce(&mut Channel)) {
        if let Ok(mut m) = self.mixer.lock()
            && let Some(c) = m.channels.get_mut(&channel)
        {
            f(c);
        }
    }

    fn begin_stream(&self, channel: ChannelId) -> Option<StreamDecode> {
        let mut m = self.mixer.lock().ok()?;
        let c = m.channels.get_mut(&channel)?;
        if c.state != State::Initial || c.stream.is_some() {
            return None;
        }
        let budget = &self.stream_budget;
        if budget
            .workers
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |n| {
                (n < budget.max_workers).then(|| n + 1)
            })
            .is_err()
        {
            c.state = State::Stopped;
            return None;
        }
        let pending = Arc::new(());
        let weak = Arc::downgrade(&pending);
        c.stream = Some(StreamState::Decoding { _pending: pending });
        Some(StreamDecode {
            budget: budget.clone(),
            mixer: self.mixer.clone(),
            channel: Some(channel),
            pending: weak,
            cache: self.cache.clone(),
        })
    }
}
impl Backend for MixerBackend {
    fn create(&mut self, _streaming: bool) -> Option<ChannelId> {
        self.next += 1;
        let id = self.next;
        self.mixer.lock().ok()?.channels.insert(
            id,
            Channel {
                samples: None,
                stream: None,
                position: 0.0,
                state: State::Initial,
                gain: 1.0,
                pitch: 1.0,
                linear: None,
                looping: false,
                at: [0.0; 3],
                relative: false,
                owner: self.owner,
                world: self.world,
                started: None,
                unmuffled: false,
                played: None,
                rising: false,
                effects: mod_api::SoundEffects::NONE,
                fx: fx::VoiceFx::default(),
                binaural: None,
            },
        );
        Some(id)
    }
    fn destroy(&mut self, channel: ChannelId) {
        if let Ok(mut m) = self.mixer.lock()
            && let Some(mut c) = m.channels.remove(&channel)
        {
            m.released.extend(Released::from(&mut c));
        }
    }
    fn set_pitch(&mut self, channel: ChannelId, pitch: f32) {
        self.with(channel, |c| c.pitch = pitch);
    }
    fn set_volume(&mut self, channel: ChannelId, volume: f32) {
        self.with(channel, |c| c.gain = volume);
    }
    fn set_attenuation(&mut self, channel: ChannelId, linear: Option<f32>) {
        self.with(channel, |c| c.linear = linear);
    }
    fn set_looping(&mut self, channel: ChannelId, looping: bool) {
        self.with(channel, |c| c.looping = looping);
    }
    fn set_position(&mut self, channel: ChannelId, p: [f64; 3]) {
        self.with(channel, |c| c.at = [p[0] as f32, p[1] as f32, p[2] as f32]);
    }
    fn set_relative(&mut self, channel: ChannelId, relative: bool) {
        self.with(channel, |c| c.relative = relative);
    }
    fn set_unmuffled(&mut self, channel: ChannelId, unmuffled: bool) {
        self.with(channel, |c| c.unmuffled = unmuffled);
    }
    fn set_rising(&mut self, channel: ChannelId) {
        self.with(channel, |c| c.rising = true);
    }
    fn set_effects(&mut self, channel: ChannelId, effects: mod_api::SoundEffects) {
        if let Ok(mut m) = self.mixer.lock()
            && let Some(c) = m.channels.get_mut(&channel)
        {
            c.effects = effects;
            m.reverbs.prepare(self.owner, effects);
        }
    }
    fn configure_channel(
        &mut self,
        channel: ChannelId,
        pitch: f32,
        volume: f32,
        attenuation: Option<f32>,
        looping: bool,
        position: [f64; 3],
        relative: bool,
        unmuffled: bool,
        effects: mod_api::SoundEffects,
    ) {
        if let Ok(mut m) = self.mixer.lock()
            && let Some(c) = m.channels.get_mut(&channel)
        {
            c.pitch = pitch;
            c.gain = volume;
            c.linear = attenuation;
            c.looping = looping;
            c.at = [position[0] as f32, position[1] as f32, position[2] as f32];
            c.relative = relative;
            c.unmuffled = unmuffled;
            c.effects = effects;
            c.fx = fx::VoiceFx::new(effects);
            m.reverbs.prepare(self.owner, effects);
        }
    }
    fn update_channel(
        &mut self,
        channel: ChannelId,
        volume: f32,
        pitch: f32,
        position: [f64; 3],
        effects: mod_api::SoundEffects,
    ) {
        self.update_channels(&[(channel, volume, pitch, position, effects)]);
    }
    fn update_channels(
        &mut self,
        updates: &[(ChannelId, f32, f32, [f64; 3], mod_api::SoundEffects)],
    ) {
        if let Ok(mut m) = self.mixer.lock() {
            for &(channel, volume, pitch, position, effects) in updates {
                if let Some(c) = m.channels.get_mut(&channel) {
                    c.gain = volume;
                    c.pitch = pitch;
                    c.at = [position[0] as f32, position[1] as f32, position[2] as f32];
                    c.effects = effects;
                    m.reverbs.prepare(self.owner, effects);
                }
            }
        }
    }
    fn destroy_batch(&mut self, channels: &[ChannelId]) {
        if let Ok(mut m) = self.mixer.lock() {
            for &channel in channels {
                if let Some(mut c) = m.channels.remove(&channel) {
                    m.released.extend(Released::from(&mut c));
                }
            }
        }
    }
    fn filter_stopped(&mut self, live: &[(u64, ChannelId)], stopped: &mut Vec<u64>) {
        if let Ok(m) = self.mixer.lock() {
            for &(h, c) in live {
                if m.channels
                    .get(&c)
                    .is_none_or(|ch| ch.state == State::Stopped)
                {
                    stopped.push(h);
                }
            }
        } else {
            stopped.extend(live.iter().map(|&(h, _)| h));
        }
    }
    /// `getCompleteBuffer` (cached, else decoded on the decoder thread) or
    /// `getStream` (decoded on a bounded worker), then attach and `alSourcePlay`.
    fn start(&mut self, channel: ChannelId, sound: &Sound, looping: bool) {
        if !self.live {
            self.stop(channel);
            return;
        }
        // A client mod's own samples: nothing to load, and no other player has a copy.
        if let Some(pcm) = self.mod_pcm.get_mut(sound.location.as_str()) {
            let start = std::mem::take(&mut pcm.start);
            attach_at(&self.mixer, channel, pcm.samples.clone(), looping, start);
            return;
        }
        // A looping sound follows its entity in one client's tracking only: each keeps its own.
        if !looping && self.shares.load(std::sync::atomic::Ordering::Relaxed) != 0 {
            let (namespace, path) = sound.path();
            if self.duplicate(channel, (namespace, &path)) {
                return;
            }
        }
        if sound.stream {
            if let Some(job) = self.begin_stream(channel) {
                let (namespace, path) = sound.path();
                let path = format!("assets/{namespace}/{path}");
                let root = self.root.clone();
                // A failed spawn drops the captured job, refusing its channel.
                let _ = std::thread::Builder::new()
                    .name("sound stream decoder".into())
                    .spawn(move || job.run(&root, &path, looping));
            }
            return;
        }
        let key = crate::sound_events::normalize_cow(&sound.location);
        let cached = self.cache.lock().ok().and_then(|mut c| c.get(key.as_ref()));
        if let Some(samples) = cached {
            attach(&self.mixer, channel, samples, looping);
            return;
        }
        let (namespace, path) = sound.path();
        let path = format!("assets/{namespace}/{path}");
        let key = key.into_owned();
        if self.decoder.is_none() {
            let (send, receive) =
                std::sync::mpsc::sync_channel::<Decode>(crate::sound_engine::STATIC_CHANNELS);
            let (mixer, cache) = (self.mixer.clone(), self.cache.clone());
            if std::thread::Builder::new()
                .name("sound decoder".into())
                .spawn(move || {
                    for job in receive {
                        if !mixer.lock().is_ok_and(|m| {
                            m.channels
                                .get(&job.channel)
                                .is_some_and(|c| matches!(c.state, State::Initial | State::Held))
                        }) {
                            continue;
                        }
                        // Queued twice before the first decode finished.
                        let cached = cache.lock().ok().and_then(|mut c| c.get(&job.key));
                        let samples = cached.unwrap_or_else(|| {
                            let samples = decode(
                                &job.source,
                                &job.path,
                                DecodeLimits::STATIC,
                                &cache,
                                None,
                                || false,
                            )
                            .map(|(s, r, c)| (Arc::new(s), r, c));
                            if let Ok(mut c) = cache.lock() {
                                c.insert(job.key, samples.clone());
                            }
                            samples
                        });
                        attach(&mixer, job.channel, samples, job.looping);
                    }
                })
                .is_err()
            {
                self.stop(channel);
                return;
            }
            self.decoder = Some(send);
        }
        let job = Decode {
            key,
            source: self.root.clone(),
            path,
            channel,
            looping,
        };
        if self.decoder.as_ref().unwrap().try_send(job).is_err() {
            self.stop(channel);
        }
    }
    /// `alSourceStop`: any state becomes stopped, an initial source too (a
    /// sound still decoding then never starts).
    fn stop(&mut self, channel: ChannelId) {
        if let Ok(mut m) = self.mixer.lock() {
            let Mixer {
                channels, released, ..
            } = &mut *m;
            if let Some(c) = channels.get_mut(&channel) {
                released.extend(Released::from(c));
                c.state = State::Stopped;
                c.samples = None;
                c.stream = None;
            }
        }
    }
    fn pause(&mut self, channel: ChannelId) {
        self.with(channel, |c| {
            if c.state == State::Playing {
                c.state = State::Paused;
            }
        });
    }
    fn unpause(&mut self, channel: ChannelId) {
        self.with(channel, |c| {
            match c.state {
                State::Paused => c.state = State::Playing,
                // Let go before its sound arrived: it plays when it does.
                State::Held => c.state = State::Initial,
                _ => return,
            }
            // Heard from now on: another player's copy started just after is its twin.
            if let Some((_, at)) = c.started.as_mut() {
                *at = std::time::Instant::now();
            }
        });
    }
    fn hold(&mut self, channel: ChannelId) {
        self.with(channel, |c| match c.state {
            State::Playing => c.state = State::Paused,
            State::Initial => c.state = State::Held,
            _ => {}
        });
    }
    fn stopped(&mut self, channel: ChannelId) -> bool {
        self.mixer
            .lock()
            .map(|m| {
                m.channels
                    .get(&channel)
                    .is_none_or(|c| c.state == State::Stopped)
            })
            .unwrap_or(true)
    }
}
/// OpenAL Soft's stereo gains `[left, right]` for a mono source in a
/// direction given in listener space (right, up, forward; any length).
/// Vanilla's context (`Library.createAttributes`: HRTF off) on a stereo
/// output renders pairwise: front azimuths are stretched by 1.5
/// (`ScaleAzimuthFront`, so 60 degrees off-centre pans fully) and the
/// direction is decoded by the first-order stereo decoder, 0.5 W, 0.5 Y and
/// 0.0957 X in this scaling. A centred source gets 0.596 on each side, one
/// behind 0.404, one above or below 0.5, one at the source's own position
/// is panned to the front. Matches OpenAL Soft 1.25.2 (LWJGL 3.4.3, the
/// pinned client's) rendered through `ALC_SOFT_loopback` within 1e-5.
fn stereo_gains(right: f32, up: f32, forward: f32) -> [f32; 2] {
    let length = (right * right + up * up + forward * forward).sqrt();
    stereo_gains_with_length(right, up, forward, length)
}
#[inline]
fn stereo_gains_with_length(right: f32, up: f32, forward: f32, length: f32) -> [f32; 2] {
    if length <= f32::EPSILON {
        return stereo_gains_with_length(0.0, 0.0, 1.0, 1.0);
    }
    let u = (up / length).clamp(-1.0, 1.0);
    let cos_elev = (1.0 - u * u).max(0.0).sqrt();
    let mut azimuth = right.atan2(forward);
    if azimuth.abs() < std::f32::consts::FRAC_PI_2 {
        azimuth = (azimuth.abs() * 1.5)
            .min(std::f32::consts::FRAC_PI_2)
            .copysign(azimuth);
    }
    let (sin_az, cos_az) = azimuth.sin_cos();
    let side = sin_az * cos_elev;
    let front = cos_az * cos_elev * 0.095_660_8;
    [0.5 - 0.5 * side + front, 0.5 + 0.5 * side + front]
}
/// The gain OpenAL applies for distance (`AL_LINEAR_DISTANCE` with reference
/// distance 0 and rolloff 1: the distance clamps to the max distance).
fn distance_gain(linear: Option<f32>, distance: f32) -> f32 {
    match linear {
        None => 1.0,
        Some(max) if max > 0.0 => (1.0 - distance.min(max) / max).clamp(0.0, 1.0),
        Some(_) => 0.0,
    }
}
#[cfg_attr(not(feature = "audio"), allow(dead_code))]
fn mix_channel(
    position: &mut f64,
    state: &mut State,
    looping: bool,
    samples: &[f32],
    source_channels: usize,
    frames: usize,
    out: &mut [f32],
    channels: usize,
    left: f32,
    right: f32,
    gain: f32,
    step: f64,
) {
    let buffer_frames = out.len() / channels;
    // Fast path: 1:1 unpitched sample-aligned stereo playback staying within the clip.
    if channels == 2 && step == 1.0 && *position >= 0.0 && position.fract() == 0.0 {
        let start_i = *position as usize;
        if start_i
            .checked_add(buffer_frames)
            .is_some_and(|end| end < frames)
        {
            if source_channels > 1 {
                for (frame, src) in out.as_chunks_mut::<2>().0.iter_mut().zip(
                    samples[start_i * 2..(start_i + buffer_frames) * 2]
                        .as_chunks::<2>()
                        .0,
                ) {
                    frame[0] += src[0] * left;
                    frame[1] += src[1] * right;
                }
            } else {
                for (frame, &s) in out
                    .as_chunks_mut::<2>()
                    .0
                    .iter_mut()
                    .zip(&samples[start_i..start_i + buffer_frames])
                {
                    frame[0] += s * left;
                    frame[1] += s * right;
                }
            }
            *position = (start_i + buffer_frames) as f64;
            return;
        }
    }
    match (source_channels > 1, channels >= 2) {
        (false, true) => {
            // Stereo out: fixed-size frames and a source slice bounded by `frames`, with the
            // position kept in a local across the buffer. Same interpolation arithmetic and
            // the same sequence of `position += step` updates as the general loop below.
            if channels == 2
                && out.len() == buffer_frames * 2
                && let Some(src) = samples.get(..frames)
            {
                let mut pos = *position;
                for frame in out.as_chunks_mut::<2>().0 {
                    let mut i = pos as usize;
                    if i + 1 >= frames {
                        if looping && frames > 1 {
                            pos = 0.0;
                            i = 0;
                        } else {
                            *state = State::Stopped;
                            *position = pos;
                            return;
                        }
                    }
                    let t = (pos - i as f64) as f32;
                    let s = src[i] + (src[i + 1] - src[i]) * t;
                    frame[0] += s * left;
                    frame[1] += s * right;
                    pos += step;
                }
                *position = pos;
                return;
            }
            for frame in out.chunks_mut(channels) {
                let mut i = *position as usize;
                if i + 1 >= frames {
                    if looping && frames > 1 {
                        *position = 0.0;
                        i = 0;
                    } else {
                        *state = State::Stopped;
                        break;
                    }
                }
                let t = (*position - i as f64) as f32;
                let s = samples[i] + (samples[i + 1] - samples[i]) * t;
                frame[0] += s * left;
                frame[1] += s * right;
                *position += step;
            }
        }
        (true, true) => {
            if channels == 2
                && out.len() == buffer_frames * 2
                && let Some(src) = frames.checked_mul(2).and_then(|n| samples.get(..n))
            {
                let mut pos = *position;
                for frame in out.as_chunks_mut::<2>().0 {
                    let mut i = pos as usize;
                    if i + 1 >= frames {
                        if looping && frames > 1 {
                            pos = 0.0;
                            i = 0;
                        } else {
                            *state = State::Stopped;
                            *position = pos;
                            return;
                        }
                    }
                    let t = (pos - i as f64) as f32;
                    let l = src[i * 2] + (src[(i + 1) * 2] - src[i * 2]) * t;
                    let r = src[i * 2 + 1] + (src[(i + 1) * 2 + 1] - src[i * 2 + 1]) * t;
                    frame[0] += l * left;
                    frame[1] += r * right;
                    pos += step;
                }
                *position = pos;
                return;
            }
            for frame in out.chunks_mut(channels) {
                let mut i = *position as usize;
                if i + 1 >= frames {
                    if looping && frames > 1 {
                        *position = 0.0;
                        i = 0;
                    } else {
                        *state = State::Stopped;
                        break;
                    }
                }
                let t = (*position - i as f64) as f32;
                let l = samples[i * 2] + (samples[(i + 1) * 2] - samples[i * 2]) * t;
                let r = samples[i * 2 + 1] + (samples[(i + 1) * 2 + 1] - samples[i * 2 + 1]) * t;
                frame[0] += l * left;
                frame[1] += r * right;
                *position += step;
            }
        }
        (false, false) => {
            if channels == 1
                && let Some(src) = samples.get(..frames)
            {
                let mut pos = *position;
                for frame in out.iter_mut() {
                    let mut i = pos as usize;
                    if i + 1 >= frames {
                        if looping && frames > 1 {
                            pos = 0.0;
                            i = 0;
                        } else {
                            *state = State::Stopped;
                            *position = pos;
                            return;
                        }
                    }
                    let t = (pos - i as f64) as f32;
                    let s = src[i] + (src[i + 1] - src[i]) * t;
                    // A mono output has no panning: the source's own gain.
                    *frame += s * gain;
                    pos += step;
                }
                *position = pos;
                return;
            }
            for frame in out.chunks_mut(channels) {
                let mut i = *position as usize;
                if i + 1 >= frames {
                    if looping && frames > 1 {
                        *position = 0.0;
                        i = 0;
                    } else {
                        *state = State::Stopped;
                        break;
                    }
                }
                let t = (*position - i as f64) as f32;
                let s = samples[i] + (samples[i + 1] - samples[i]) * t;
                // A mono output has no panning: the source's own gain.
                frame[0] += s * gain;
                *position += step;
            }
        }
        (true, false) => {
            if channels == 1
                && let Some(src) = frames.checked_mul(2).and_then(|n| samples.get(..n))
            {
                let mut pos = *position;
                for frame in out.iter_mut() {
                    let mut i = pos as usize;
                    if i + 1 >= frames {
                        if looping && frames > 1 {
                            pos = 0.0;
                            i = 0;
                        } else {
                            *state = State::Stopped;
                            *position = pos;
                            return;
                        }
                    }
                    let t = (pos - i as f64) as f32;
                    let l = src[i * 2] + (src[(i + 1) * 2] - src[i * 2]) * t;
                    let r = src[i * 2 + 1] + (src[(i + 1) * 2 + 1] - src[i * 2 + 1]) * t;
                    *frame += (l + r) * 0.5 * gain;
                    pos += step;
                }
                *position = pos;
                return;
            }
            for frame in out.chunks_mut(channels) {
                let mut i = *position as usize;
                if i + 1 >= frames {
                    if looping && frames > 1 {
                        *position = 0.0;
                        i = 0;
                    } else {
                        *state = State::Stopped;
                        break;
                    }
                }
                let t = (*position - i as f64) as f32;
                let l = samples[i * 2] + (samples[(i + 1) * 2] - samples[i * 2]) * t;
                let r = samples[i * 2 + 1] + (samples[(i + 1) * 2 + 1] - samples[i * 2 + 1]) * t;
                frame[0] += (l + r) * 0.5 * gain;
                *position += step;
            }
        }
    }
}
// Only the output stream mixes; a build without one (no `audio` feature) never does.
#[cfg_attr(not(feature = "audio"), allow(dead_code))]
fn mix(mixer: &mut Mixer, data: &mut [f32], channels: usize, rate: u32) {
    if channels == 0 {
        return;
    }
    data.fill(0.0);
    let muffling = mixer.muffle.active();
    // Idle fast path: no active sources, reverbs, or muffle -> skip trig, scanning, and per-frame limiter.
    if mixer.channels.is_empty()
        && mixer.mod_streams.is_empty()
        && mixer.released.is_empty()
        && !muffling
        && !mixer.reverbs.any_active()
    {
        mixer.muffle.current = [0.0; 2];
        mixer.muffle.stages = [[0.0; 2]; 2];
        if mixer.limiter_peak > 1.0 {
            let frames = data.len() / channels;
            let decay = (-(frames as f32) / (0.2 * rate as f32)).exp();
            mixer.limiter_peak = (mixer.limiter_peak * decay).max(1.0);
        } else {
            mixer.limiter_peak = 1.0;
        }
        return;
    }
    let frames = data.len() / channels;
    let max_samples = reverb::SEND_BLOCK_FRAMES * channels;
    let mut remaining = data.len();
    for chunk in data.chunks_mut(max_samples) {
        remaining -= chunk.len();
        mix_block(mixer, chunk, channels, rate, frames, remaining == 0);
    }
    // Limit the whole buffer together, preserving waveform and stereo balance
    // instead of flattening each overloaded sample; release over 200 ms
    // (OpenAL Soft's output limiter, `ALC_OUTPUT_LIMITER_SOFT`, releases
    // over 0.2 s). Skip the scaling pass when no sample exceeds 1.0 and the
    // limiter is already idle.
    let peak = data.iter().fold(1.0f32, |peak, s| peak.max(s.abs()));
    mixer.limiter_peak = mixer.limiter_peak.max(peak);
    if mixer.limiter_peak > 1.0 {
        let release = (-1.0 / (0.2 * rate as f32)).exp();
        for frame in data.chunks_mut(channels) {
            let gain = mixer.limiter_peak.recip();
            for s in frame {
                *s *= gain;
            }
            mixer.limiter_peak = (mixer.limiter_peak * release).max(peak);
        }
    }
}
#[cfg_attr(not(feature = "audio"), allow(dead_code))]
fn mix_block(
    mixer: &mut Mixer,
    data: &mut [f32],
    channels: usize,
    rate: u32,
    callback_frames: usize,
    last: bool,
) {
    let muffling = mixer.muffle.active();
    // The camera's forward and up vectors (`Camera.forwardVector`/`upVector`)
    // and OpenAL's right = forward x up.
    let basis = |yaw: f32, pitch: f32| {
        let (yaw, pitch) = (f64::from(yaw.to_radians()), f64::from(pitch.to_radians()));
        let (yaw_sin, yaw_cos) = yaw.sin_cos();
        let (pitch_sin, pitch_cos) = pitch.sin_cos();
        let forward = [-yaw_sin * pitch_cos, -pitch_sin, yaw_cos * pitch_cos];
        let up = [-yaw_sin * pitch_sin, pitch_cos, yaw_cos * pitch_sin];
        let right = [
            forward[1] * up[2] - forward[2] * up[1],
            forward[2] * up[0] - forward[0] * up[2],
            forward[0] * up[1] - forward[1] * up[0],
        ];
        (forward, up, right)
    };
    let shared = !mixer.listeners.is_empty();
    let primary_world = mixer.worlds.get(&0).copied().unwrap_or_default();
    let mut primary_basis: Option<Basis> = None;
    if shared {
        // Every camera hearing (splitscreen: the other players' too), in the mixer's own buffer.
        mixer.cameras.clear();
        mixer.cameras.extend(
            std::iter::once((
                0,
                (mixer.listener, mixer.listener_yaw, mixer.listener_pitch),
            ))
            .chain(
                mixer
                    .listeners
                    .iter()
                    .map(|(&owner, &camera)| (owner, camera)),
            )
            .map(|(owner, (at, yaw, pitch))| {
                (
                    at,
                    basis(yaw, pitch),
                    mixer.worlds.get(&owner).copied().unwrap_or_default(),
                )
            }),
        );
    }
    let dot = |a: [f64; 3], b: [f64; 3]| (a[0] * b[0] + a[1] * b[1] + a[2] * b[2]) as f32;
    let buffer_frames = data.len() / channels;
    // A mod's muffle: the sounds it doesn't exempt mix into a bus of their own first.
    let mut bus = std::mem::take(&mut mixer.muffle.bus);
    if muffling {
        bus.clear();
        bus.resize(data.len(), 0.0);
    }
    let listener_pos = mixer.listener;
    let listener_yaw = mixer.listener_yaw;
    let listener_pitch = mixer.listener_pitch;
    let cameras = &mixer.cameras;
    let bank = mixer.hrtf.current();
    for c in mixer.channels.values_mut() {
        let Channel {
            samples,
            position,
            state,
            gain: ch_gain,
            pitch,
            linear,
            looping,
            at: ch_at,
            relative,
            world,
            unmuffled,
            played,
            rising,
            owner,
            effects,
            fx,
            binaural,
            ..
        } = c;
        if *state != State::Playing {
            continue;
        }
        let Some((samples, source_rate, source_channels)) = samples.as_ref() else {
            continue;
        };
        let source_channels = *source_channels as usize;
        // OpenAL plays a multi-channel buffer direct: no panning and no distance attenuation
        // (`CalcVoiceParams`' non-spatialized path, vanilla's HRTF-off stereo context). Vanilla's
        // music and records are stereo. A mono buffer is the positional one.
        let direct = source_channels > 1;
        let plain_fx = fx.is_plain(effects);
        if !plain_fx && let Some(voice) = binaural.as_deref_mut() {
            voice.clear();
        }
        let mut headphone = plain_fx
            .then(|| bank.zip(binaural.as_deref_mut()))
            .flatten();
        let mut pan = |right: f32, up: f32, forward: f32, distance: f32| {
            if let Some((bank, voice)) = &mut headphone {
                let direction = if distance <= f32::EPSILON {
                    [0.0, 0.0, 1.0]
                } else {
                    [right, up, forward]
                };
                voice.aim(bank, direction, buffer_frames);
                [1.0; 2]
            } else {
                stereo_gains_with_length(right, up, forward, distance)
            }
        };
        let at = [
            f64::from(ch_at[0]),
            f64::from(ch_at[1]),
            f64::from(ch_at[2]),
        ];
        let away = |listener: [f64; 3]| {
            [
                at[0] - listener[0],
                at[1] - listener[1],
                at[2] - listener[2],
            ]
        };
        let length_sq = |d: [f64; 3]| d[0] * d[0] + d[1] * d[1] + d[2] * d[2];
        let (gain, [left, right]) = if !shared {
            if !*relative && primary_world != *world {
                (0.0, [0.0, 0.0])
            } else if direct {
                let gain = ch_gain.clamp(0.0, 1.0);
                (gain, [gain, gain])
            } else {
                let d = if *relative { at } else { away(listener_pos) };
                let d_sqr = length_sq(d);
                let zero = linear.is_some_and(|max| {
                    let max_d = f64::from(max);
                    max <= 0.0 || (!*relative && d_sqr >= max_d * max_d)
                });
                if zero {
                    (0.0, [0.0, 0.0])
                } else {
                    let distance = d_sqr.sqrt() as f32;
                    let gain = ch_gain.clamp(0.0, 1.0) * distance_gain(*linear, distance);
                    let [left, right] = if *relative {
                        pan(d[0] as f32, d[1] as f32, -d[2] as f32, distance)
                    } else {
                        let (forward, up, right_v) = *primary_basis
                            .get_or_insert_with(|| basis(listener_yaw, listener_pitch));
                        pan(dot(d, right_v), dot(d, up), dot(d, forward), distance)
                    };
                    (gain, [left * gain, right * gain])
                }
            }
        } else {
            let camera = cameras
                .iter()
                .filter(|camera| *relative || camera.2 == *world)
                .min_by(|a, b| length_sq(away(a.0)).total_cmp(&length_sq(away(b.0))))
                .map(|camera| (camera.0, camera.1));
            let Some((listener, (forward, up, right_v))) = camera else {
                // Camera in another world: inaudible, still advances position below.
                if let Some((_, voice)) = headphone {
                    voice.clear();
                }
                let step = f64::from(*source_rate) / f64::from(rate) * f64::from(pitch.max(0.0));
                let frames = samples.len() / source_channels;
                advance_inaudible(position, state, *looping, frames, buffer_frames, step);
                *played = Some(Played {
                    gains: [0.0; 3],
                    step,
                });
                continue;
            };
            if direct {
                let gain = ch_gain.clamp(0.0, 1.0);
                (gain, [gain, gain])
            } else {
                let d = if *relative { at } else { away(listener) };
                let d_sqr = length_sq(d);
                let zero = linear.is_some_and(|max| {
                    let max_d = f64::from(max);
                    max <= 0.0 || (!*relative && d_sqr >= max_d * max_d)
                });
                if zero {
                    (0.0, [0.0, 0.0])
                } else {
                    let distance = d_sqr.sqrt() as f32;
                    let gain = ch_gain.clamp(0.0, 1.0) * distance_gain(*linear, distance);
                    let [mut left, mut right] = if *relative {
                        pan(d[0] as f32, d[1] as f32, -d[2] as f32, distance)
                    } else {
                        pan(dot(d, right_v), dot(d, up), dot(d, forward), distance)
                    };
                    let middle = (left + right) * 0.5;
                    left = middle + (left - middle) * 0.5;
                    right = middle + (right - middle) * 0.5;
                    (gain, [left * gain, right * gain])
                }
            }
        };
        let step = f64::from(*source_rate) / f64::from(rate) * f64::from(pitch.max(0.0));
        let frames = samples.len() / source_channels;
        let target = Played {
            gains: [left, right, gain],
            step,
        };
        let from = played.unwrap_or(if *rising {
            Played {
                gains: [0.0; 3],
                step,
            }
        } else {
            target
        });
        let out: &mut [f32] = if muffling && !*unmuffled {
            &mut bus
        } else {
            &mut *data
        };
        if plain_fx {
            fx.mark_started_plain();
            if let Some((bank, voice)) = headphone {
                if gain == 0.0 && from.gains[2] == 0.0 && !voice.ringing() {
                    advance_inaudible(position, state, *looping, frames, buffer_frames, step);
                    *played = Some(target);
                } else {
                    *played = Some(voice.mix(
                        bank, position, state, *looping, samples, out, from, target, GAIN_GLIDE,
                    ));
                }
                continue;
            }
            if from != target {
                // A new volume or pitch since the last buffer: glide to it frame by frame.
                *played = Some(mix_gliding(
                    position,
                    state,
                    *looping,
                    samples,
                    source_channels,
                    frames,
                    out,
                    channels,
                    from,
                    target,
                    [GAIN_GLIDE, PITCH_GLIDE],
                    rate,
                ));
                continue;
            }
            *played = Some(target);
            let inaudible = if channels >= 2 {
                left == 0.0 && right == 0.0
            } else {
                gain == 0.0
            };
            if inaudible {
                advance_inaudible(position, state, *looping, frames, buffer_frames, step);
                continue;
            }
            mix_channel(
                position,
                state,
                *looping,
                samples,
                source_channels,
                frames,
                out,
                channels,
                left,
                right,
                gain,
                step,
            );
        } else {
            let mut fx_buf = fx.begin_block(*effects, callback_frames, rate);
            let mut send_slices = mixer.reverbs.slices(*owner, &fx_buf, buffer_frames);
            let src = fx::FxMixSource {
                position,
                state,
                looping: *looping,
                samples,
                source_channels,
                frames,
            };
            let dest = fx::FxMixDest {
                out,
                channels,
                reverb_sends: &mut send_slices,
            };
            if from != target {
                *played = Some(fx::mix_fx_gliding(
                    src,
                    dest,
                    fx::FxGlide {
                        from,
                        to: target,
                        glide: [GAIN_GLIDE, PITCH_GLIDE],
                        rate,
                    },
                    fx,
                    &mut fx_buf,
                ));
            } else {
                *played = Some(target);
                fx::mix_fx_channel(src, dest, [left, right, gain], step, fx, &mut fx_buf);
            }
            fx.finish_block(fx_buf, last);
        }
    }
    let mut released = std::mem::take(&mut mixer.released);
    released.retain_mut(|r| {
        let out: &mut [f32] = if muffling && r.muffled {
            &mut bus
        } else {
            &mut *data
        };
        let frames = r.samples.len() / r.source_channels.max(1);
        let mut state = State::Playing;
        let silence = Played {
            gains: [0.0; 3],
            step: r.played.step,
        };
        if let Some((effects, ref mut voice_fx)) = r.fx {
            let mut fx_buf = voice_fx.begin_block(effects, callback_frames, rate);
            let mut send_slices = mixer.reverbs.slices(r.owner, &fx_buf, buffer_frames);
            r.played = fx::mix_fx_gliding(
                fx::FxMixSource {
                    position: &mut r.position,
                    state: &mut state,
                    looping: r.looping,
                    samples: &r.samples,
                    source_channels: r.source_channels,
                    frames,
                },
                fx::FxMixDest {
                    out,
                    channels,
                    reverb_sends: &mut send_slices,
                },
                fx::FxGlide {
                    from: r.played,
                    to: silence,
                    glide: [RELEASE_GLIDE, PITCH_GLIDE],
                    rate,
                },
                voice_fx,
                &mut fx_buf,
            );
            voice_fx.finish_block(fx_buf, last);
            return state == State::Playing && r.played != silence;
        }
        if let Some((bank, voice)) = bank.zip(r.binaural.as_deref_mut()) {
            r.played = voice.mix(
                bank,
                &mut r.position,
                &mut state,
                r.looping,
                &r.samples,
                out,
                r.played,
                silence,
                RELEASE_GLIDE,
            );
            return state == State::Playing && (r.played != silence || voice.ringing());
        }
        r.played = mix_gliding(
            &mut r.position,
            &mut state,
            r.looping,
            &r.samples,
            r.source_channels,
            frames,
            out,
            channels,
            r.played,
            silence,
            [RELEASE_GLIDE, PITCH_GLIDE],
            rate,
        );
        state == State::Playing && r.played != silence
    });
    mixer.released = released;
    let reverb_out: &mut [f32] = if muffling { &mut bus } else { data };
    mixer.reverbs.run(buffer_frames, reverb_out, channels, rate);
    // Client mod audio streams (`ClientHost::open_audio_stream`): mix into the muffled bus when
    // muffling is active so `muffle_sounds` covers streams as well.
    if !mixer.mod_streams.is_empty() {
        let mix_ctx = streams::StreamMixCtx {
            channels,
            output_rate: rate,
            category_gains: &mixer.stream_category_gains,
            mod_gain: horizon_hooks::sound::mod_audio_gain(),
            listener: listener_pos,
        };
        let out = if muffling { &mut bus } else { &mut *data };
        for voice in &mut mixer.mod_streams {
            voice.mix(out, &mix_ctx, &mut primary_basis, || {
                basis(listener_yaw, listener_pitch)
            });
        }
    }
    if muffling {
        mixer.muffle.apply(&bus, data, channels, rate);
    } else {
        // Off: the next muffle starts from silence, not from the last one's filter.
        mixer.muffle.current = [0.0; 2];
        mixer.muffle.stages = [[0.0; 2]; 2];
    }
    mixer.muffle.bus = bus;
}
/// Mixes a channel while its levels and speed glide from `from` to `to` (one-pole, time
/// constants `glide` = `[levels, speed]` in seconds), as `mix_channel` mixes a settled one.
/// Answers where it got to; a glide within `SETTLED` of its target arrives.
#[cfg_attr(not(feature = "audio"), allow(dead_code))]
fn mix_gliding(
    position: &mut f64,
    state: &mut State,
    looping: bool,
    samples: &[f32],
    source_channels: usize,
    frames: usize,
    out: &mut [f32],
    channels: usize,
    from: Played,
    to: Played,
    glide: [f32; 2],
    rate: u32,
) -> Played {
    let rate = rate.max(1) as f32;
    let [k_gain, k_step] = glide.map(|seconds| 1.0 - (-1.0 / (seconds * rate)).exp());
    let mut gains = from.gains;
    let mut step = from.step;
    for frame in out.chunks_mut(channels) {
        for (g, t) in gains.iter_mut().zip(to.gains) {
            *g += (t - *g) * k_gain;
        }
        step += (to.step - step) * f64::from(k_step);
        let mut i = *position as usize;
        if i + 1 >= frames {
            if looping && frames > 1 {
                *position = 0.0;
                i = 0;
            } else {
                *state = State::Stopped;
                break;
            }
        }
        let t = (*position - i as f64) as f32;
        let [left, right, gain] = gains;
        if source_channels > 1 {
            let l = samples[i * 2] + (samples[(i + 1) * 2] - samples[i * 2]) * t;
            let r = samples[i * 2 + 1] + (samples[(i + 1) * 2 + 1] - samples[i * 2 + 1]) * t;
            if channels >= 2 {
                frame[0] += l * left;
                frame[1] += r * right;
            } else {
                frame[0] += (l + r) * 0.5 * gain;
            }
        } else {
            let s = samples[i] + (samples[i + 1] - samples[i]) * t;
            if channels >= 2 {
                frame[0] += s * left;
                frame[1] += s * right;
            } else {
                frame[0] += s * gain;
            }
        }
        *position += step;
    }
    let arrived = gains
        .iter()
        .zip(to.gains)
        .all(|(g, t)| (g - t).abs() < SETTLED)
        && (step - to.step).abs() < 1e-6;
    if arrived { to } else { Played { gains, step } }
}
#[cfg_attr(not(feature = "audio"), allow(dead_code))]
fn advance_inaudible(
    position: &mut f64,
    state: &mut State,
    looping: bool,
    frames: usize,
    buffer_frames: usize,
    step: f64,
) {
    // As the mixing loop: a sound of one frame or none stops, looping or not.
    if !looping || frames <= 1 {
        // `frames` may be 0: no `frames - 1` in usize. A step of 0 never
        // reaches the end, as in the mixing loop.
        let needed = frames as f64 - 1.0 - *position;
        if needed <= 0.0 {
            *state = State::Stopped;
        } else if step > 0.0 {
            let steps_to_stop = needed / step;
            if (buffer_frames as f64) >= steps_to_stop {
                *state = State::Stopped;
            } else {
                *position += step * (buffer_frames as f64);
            }
        }
    } else {
        let limit = (frames - 1) as f64;
        if *position >= 0.0
            && step >= 0.0
            && *position + step * (buffer_frames as f64) < limit - 1e-6
        {
            *position += step * (buffer_frames as f64);
        } else {
            for _ in 0..buffer_frames {
                let i = *position as usize;
                if i + 1 >= frames {
                    *position = 0.0;
                }
                *position += step;
            }
        }
    }
}
#[cfg(feature = "audio")]
fn prepare_audio_thread() {
    #[cfg(target_os = "linux")]
    if let Err(e) = horizon_threads::isolate_audio_thread() {
        log::warn!("Horizon: could not isolate audio thread scheduling: {e}");
    }
}

/// Plays the sound file at `path` in the resources at `root` once on the default output, at
/// `volume` on the output named `device` (the system default when empty or gone), for at most
/// `seconds` (faded out over the last 0.3 s), on a thread of its own: the
/// boot sound, before the game's mixer exists. Silent where [`output_disabled`] says so or
/// the file is missing (resources not prepared yet).
#[cfg(feature = "audio")]
pub fn play_once(
    root: std::path::PathBuf,
    path: &'static str,
    volume: f32,
    seconds: f32,
    device: String,
) {
    use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
    if let Some(why) = output_disabled(|k| std::env::var_os(k)) {
        log::info!("Horizon: boot sound skipped, {why}");
        return;
    }
    std::thread::spawn(move || {
        let source = ResourceSource::directory(root);
        let Some((samples, rate, channels)) = decode(
            &source,
            path,
            DecodeLimits::STATIC,
            &Mutex::default(),
            None,
            || false,
        ) else {
            log::info!("Horizon: boot sound skipped, {path} is not prepared yet");
            return;
        };
        prepare_audio_thread();
        let host = cpal::default_host();
        let named = (!device.is_empty())
            .then(|| host.output_devices().ok())
            .flatten()
            .and_then(|mut all| all.find(|d| d.name().is_ok_and(|n| n == device)));
        let Some(device) = named.or_else(|| host.default_output_device()) else {
            return;
        };
        let Ok(config) = device.default_output_config() else {
            return;
        };
        let (out_channels, channels) = (config.channels() as usize, channels.max(1) as usize);
        let step = rate as f32 / config.sample_rate().0 as f32;
        let frames = (samples.len() / channels).min((seconds * rate as f32) as usize);
        let fade = 0.3 * rate as f32;
        let mut position = 0.0f32;
        let fill = move |data: &mut [f32]| {
            for frame in data.chunks_mut(out_channels) {
                let (at, k) = (position as usize, position.fract());
                let gain = volume * ((frames as f32 - position) / fade).clamp(0.0, 1.0);
                for (c, out) in frame.iter_mut().enumerate() {
                    let c = c.min(channels - 1);
                    let sample = |f: usize| samples[f.min(frames - 1) * channels + c];
                    // Linear between neighbours: the file's rate rarely matches the device's.
                    *out = if at < frames {
                        (sample(at) + (sample(at + 1) - sample(at)) * k) * gain
                    } else {
                        0.0
                    };
                }
                position += step;
            }
        };
        // Any sample format, like `open_device`: fill in f32, then convert.
        fn open<T: cpal::SizedSample + cpal::FromSample<f32>>(
            device: &cpal::Device,
            config: &cpal::StreamConfig,
            mut fill: impl FnMut(&mut [f32]) + Send + 'static,
        ) -> std::result::Result<cpal::Stream, cpal::BuildStreamError> {
            let mut scratch = Vec::new();
            device.build_output_stream(
                config,
                move |data: &mut [T], _| {
                    scratch.resize(data.len(), 0.0f32);
                    fill(&mut scratch);
                    for (out, s) in data.iter_mut().zip(&scratch) {
                        *out = T::from_sample(*s);
                    }
                },
                |e| log::warn!("Horizon: boot sound stream error: {e}"),
                None,
            )
        }
        use cpal::SampleFormat as F;
        let stream_config = config.config();
        let stream = match config.sample_format() {
            F::F32 => open::<f32>(&device, &stream_config, fill),
            F::F64 => open::<f64>(&device, &stream_config, fill),
            F::I16 => open::<i16>(&device, &stream_config, fill),
            F::I32 => open::<i32>(&device, &stream_config, fill),
            F::I8 => open::<i8>(&device, &stream_config, fill),
            F::U16 => open::<u16>(&device, &stream_config, fill),
            F::U32 => open::<u32>(&device, &stream_config, fill),
            F::U8 => open::<u8>(&device, &stream_config, fill),
            other => {
                log::info!("Horizon: boot sound skipped, sample format {other}");
                return;
            }
        };
        if let Ok(stream) = stream
            && stream.play().is_ok()
        {
            std::thread::sleep(std::time::Duration::from_secs_f32(
                frames as f32 / rate as f32 + 0.2,
            ));
        }
    });
}
#[cfg(not(feature = "audio"))]
pub fn play_once(_: std::path::PathBuf, _: &'static str, _: f32, _: f32, _: String) {}
/// Why the game should not open an output, if it should not:
/// `HORIZON_NO_AUDIO`, or a virtual screen (`vscreen`), where agents and
/// harnesses run the game and must stay off the user's speakers.
/// `HORIZON_AUDIO=1` opens the output anyway (testing into a null sink).
#[cfg(any(feature = "audio", test))]
fn output_disabled(var: impl Fn(&str) -> Option<std::ffi::OsString>) -> Option<String> {
    if var("HORIZON_NO_AUDIO").is_some() {
        return Some("audio off: HORIZON_NO_AUDIO is set".into());
    }
    if var("HORIZON_AUDIO").is_some_and(|v| v == "1") {
        return None;
    }
    let display = var("WAYLAND_DISPLAY")?;
    Path::new(&display)
        .components()
        .any(|c| c.as_os_str() == "vscreen")
        .then(|| "audio off on a virtual screen (vscreen); HORIZON_AUDIO=1 opens it".into())
}
#[cfg(feature = "audio")]
#[derive(Default)]
struct StreamToken {
    lost_before_activation: std::sync::atomic::AtomicBool,
}

#[cfg(feature = "audio")]
struct OpenedOutput {
    stream: cpal::Stream,
    output: AudioOutput,
    token: Arc<StreamToken>,
}
#[cfg(feature = "audio")]
impl OpenedOutput {
    // The candidate already plays silence. Only let it mix (and allow its
    // error callback to update liveness) after the old tap has detached.
    fn activate(self, mixer: &Mutex<Mixer>, retire_old_tap: impl FnOnce()) -> Result<cpal::Stream> {
        let mut m = mixer.lock().map_err(|_| "the audio mixer is unavailable")?;
        if self
            .token
            .lost_before_activation
            .load(std::sync::atomic::Ordering::Relaxed)
        {
            return Err("the audio output was lost before it could be activated".into());
        }
        m.capture = None;
        retire_old_tap();
        m.prepare_hrtf(self.output.channels.into(), self.output.sample_rate);
        m.device_name = self.output.device_name.clone();
        m.output = Some(self.output);
        m.stream_token = Some(self.token);
        m.lost = None;
        m.stream_errors = StreamErrors::default();
        Ok(self.stream)
    }
}
#[cfg(not(feature = "audio"))]
type OpenedOutput = std::convert::Infallible;

/// Keep the selected endpoint when its default sample format cannot open.
#[cfg(feature = "audio")]
fn open_device(device: &cpal::Device, mixer: Arc<Mutex<Mixer>>) -> Result<OpenedOutput> {
    open_format(
        device.default_output_config()?,
        || device.supported_output_configs().into_iter().flatten(),
        |config| open_config(device, mixer.clone(), config),
    )
}

#[cfg(feature = "audio")]
fn open_format<T, I: Iterator<Item = cpal::SupportedStreamConfigRange>>(
    default: cpal::SupportedStreamConfig,
    supported: impl FnOnce() -> I,
    mut open: impl FnMut(cpal::SupportedStreamConfig) -> Result<T>,
) -> Result<T> {
    use cpal::{BuildStreamError, SampleFormat as F};
    let unsupported = |error: &(dyn std::error::Error + 'static)| {
        matches!(
            error.downcast_ref::<BuildStreamError>(),
            Some(BuildStreamError::StreamConfigNotSupported)
        )
    };
    let error = match open(default.clone()) {
        Err(err) if unsupported(err.as_ref()) => err,
        result => return result,
    };

    // WASAPI can reject the mix format after cpal converts it back to a
    // WAVEFORMATEXTENSIBLE. The advertised ranges have passed IsFormatSupported
    // with that conversion. Only change the sample representation (#17512).
    let compatible: Vec<_> = supported()
        .filter(|range| range.channels() == default.channels())
        .filter_map(|range| range.try_with_sample_rate(default.sample_rate()))
        .collect();
    for format in [F::F32, F::I32, F::I16] {
        if format != default.sample_format()
            && let Some(config) = compatible.iter().find(|c| c.sample_format() == format)
        {
            log::info!(
                "Horizon: audio output refused {} at {} Hz, {} channels; trying {format}",
                default.sample_format(),
                default.sample_rate().0,
                default.channels()
            );
            match open(config.clone()) {
                Err(err) if unsupported(err.as_ref()) => continue,
                result => return result,
            }
        }
    }
    Err(error)
}

#[cfg(feature = "audio")]
fn open_config(
    device: &cpal::Device,
    mixer: Arc<Mutex<Mixer>>,
    config: cpal::SupportedStreamConfig,
) -> Result<OpenedOutput> {
    use cpal::SampleFormat as F;
    let token = Arc::new(StreamToken::default());
    let build = |stream_config: &cpal::StreamConfig| match config.sample_format() {
        F::F32 => build_stream::<f32>(device, &config, stream_config, mixer.clone(), token.clone()),
        F::F64 => build_stream::<f64>(device, &config, stream_config, mixer.clone(), token.clone()),
        F::I16 => build_stream::<i16>(device, &config, stream_config, mixer.clone(), token.clone()),
        F::I32 => build_stream::<i32>(device, &config, stream_config, mixer.clone(), token.clone()),
        F::I8 => build_stream::<i8>(device, &config, stream_config, mixer.clone(), token.clone()),
        F::U16 => build_stream::<u16>(device, &config, stream_config, mixer.clone(), token.clone()),
        F::U32 => build_stream::<u32>(device, &config, stream_config, mixer.clone(), token.clone()),
        F::U8 => build_stream::<u8>(device, &config, stream_config, mixer.clone(), token.clone()),
        other => Err(format!("unsupported sample format {other}").into()),
    };
    let steps = mixer.lock().map_or(0, |m| m.buffer_steps);
    let short = audio_stream_config(&config, steps);
    if steps > 0 {
        log::info!(
            "Horizon: audio buffer {:?} (the stream stopped on underruns)",
            short.buffer_size
        );
    }
    let stream = match build(&short) {
        Ok(stream) => stream,
        // A device that refuses the short fixed buffer still plays with cpal's default one.
        Err(e) if short != config.config() => {
            log::info!("Horizon: audio output refused a short buffer ({e}); using the default");
            build(&config.config())?
        }
        Err(e) => return Err(e),
    };
    stream.play()?;
    let stream = OpenedOutput {
        stream,
        output: AudioOutput {
            device_name: device.name().unwrap_or_default(),
            sample_rate: config.sample_rate().0,
            channels: config.channels(),
            sample_format: config.sample_format().to_string(),
        },
        token,
    };
    let output = &stream.output;
    log::info!(
        "Horizon: audio output {} ({} Hz, {} channels, {})",
        output.device_name,
        output.sample_rate,
        output.channels,
        output.sample_format
    );
    Ok(stream)
}
#[cfg(feature = "audio")]
enum OutputAttempt {
    Preferred,
    SystemDefault,
    Alternative,
}

#[cfg(feature = "audio")]
fn try_open_device<T>(
    source: OutputAttempt,
    name: String,
    tried: &mut Vec<String>,
    errors: &mut Vec<String>,
    open: impl FnOnce() -> Result<T>,
) -> Option<T> {
    // WASAPI endpoints can share a friendly name. Always give the system
    // default its own attempt, then skip repeated names in the fallback scan.
    if matches!(source, OutputAttempt::Alternative) && tried.contains(&name) {
        return None;
    }
    tried.push(name.clone());
    match open() {
        Ok(stream) => Some(stream),
        Err(e) => {
            errors.push(format!("{name}: {e}"));
            None
        }
    }
}
/// The name of the system's default output device.
#[cfg(feature = "audio")]
fn default_output_name() -> Option<String> {
    cpal::default_host()
        .default_output_device()
        .and_then(|d| d.name().ok())
}
/// A cheap fingerprint of what `output_devices` can list. On Linux, the ALSA
/// cards: the rest are `cpal`'s fixed names. On macOS, every Core Audio
/// device's name, inputs included: telling which of them play opens each one
/// (about 90 ms a second with twenty devices), naming them takes 2 or 3 ms.
/// `None` elsewhere, where the list is always looked at.
#[cfg(feature = "audio")]
fn card_fingerprint() -> Option<String> {
    #[cfg(target_os = "linux")]
    {
        std::fs::read_to_string("/proc/asound/cards").ok()
    }
    #[cfg(target_os = "macos")]
    {
        let devices = cpal::default_host().devices().ok()?;
        Some(
            devices
                .filter_map(|d| d.name().ok())
                .collect::<Vec<_>>()
                .join("\n"),
        )
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        None
    }
}
/// Whether the output device list should be looked at again: only the ALSA
/// cards can add or remove an entry, and `None` means there is no fingerprint,
/// so the list has to be checked as before.
#[cfg(any(feature = "audio", test))]
fn cards_changed(seen: Option<&str>, cards: Option<&str>) -> bool {
    match (seen, cards) {
        (Some(seen), Some(cards)) => seen != cards,
        _ => true,
    }
}

/// The buffer size to request for `open_device`. On Linux and FreeBSD the ALSA
/// backend's `BufferSize::Default` means a ~100 ms buffer, so sound effects come
/// out about 100 ms late: request a short fixed buffer (1024 frames) by default,
/// doubled for each of the `steps` times it stopped on underruns this session
/// (`buffer_frames`). An environment override `HORIZON_AUDIO_BUFFER` can
/// specify `default` or a custom frame count (e.g. 2048) when the default short
/// buffer underruns (e.g. PipeWire min-quantum >= 1024); it is kept as given.
#[cfg(feature = "audio")]
fn target_buffer_size(
    range: (u32, u32),
    steps: u32,
    var: impl Fn(&str) -> Option<std::ffi::OsString>,
) -> Option<cpal::BufferSize> {
    // A broken backend range would panic in clamp before we could fall back.
    if range.0 > range.1 || range.1 == 0 {
        return None;
    }
    if let Some(val) = var("HORIZON_AUDIO_BUFFER").and_then(|v| v.into_string().ok()) {
        if val == "default" {
            return Some(cpal::BufferSize::Default);
        }
        if let Ok(frames) = val.parse::<u32>() {
            return Some(cpal::BufferSize::Fixed(frames.clamp(range.0, range.1)));
        }
    }
    #[cfg(any(target_os = "linux", target_os = "freebsd"))]
    {
        Some(cpal::BufferSize::Fixed(
            buffer_frames(steps).clamp(range.0, range.1),
        ))
    }
    #[cfg(not(any(target_os = "linux", target_os = "freebsd")))]
    {
        let _ = steps;
        None
    }
}

/// The cpal `StreamConfig` to open an output stream with. On Linux and FreeBSD
/// the ALSA backend's `BufferSize::Default` means a ~100 ms buffer, so sound
/// effects come out about 100 ms late: request a short fixed buffer there. Other
/// platforms keep cpal's default behaviour. `steps`: `target_buffer_size`.
#[cfg(feature = "audio")]
fn audio_stream_config(config: &cpal::SupportedStreamConfig, steps: u32) -> cpal::StreamConfig {
    let mut sc = config.config();
    let range = match config.buffer_size() {
        cpal::SupportedBufferSize::Range { min, max } => (*min, *max),
        cpal::SupportedBufferSize::Unknown => (256, 4096),
    };
    if let Some(bs) = target_buffer_size(range, steps, |name| std::env::var_os(name)) {
        sc.buffer_size = bs;
    }
    sc
}

#[cfg(feature = "audio")]
fn build_stream<T: cpal::SizedSample + cpal::FromSample<f32>>(
    device: &cpal::Device,
    config: &cpal::SupportedStreamConfig,
    stream_config: &cpal::StreamConfig,
    mixer: Arc<Mutex<Mixer>>,
    token: Arc<StreamToken>,
) -> Result<cpal::Stream> {
    let rate = config.sample_rate().0;
    let channels = config.channels() as usize;
    let mut scratch = Vec::new();
    let on_error = mixer.clone();
    let error_token = token.clone();
    let stream = device.build_output_stream(
        stream_config,
        move |data: &mut [T], _| {
            scratch.resize(data.len(), 0.0f32);
            if let Ok(mut m) = mixer.lock()
                && m.stream_token
                    .as_ref()
                    .is_some_and(|active| Arc::ptr_eq(active, &token))
            {
                mix(&mut m, &mut scratch, channels, rate);
                // Tap the finished mix (spatialized, muffled, limited) for a
                // capture: a lock-free push into its ring, before conversion.
                m.output_frames += scratch.len().checked_div(channels).unwrap_or(0) as u64;
                if let Some(producer) = &m.capture {
                    producer.push(&scratch);
                }
            } else {
                scratch.fill(0.0);
            }
            for (out, s) in data.iter_mut().zip(&scratch) {
                *out = T::from_sample(*s);
            }
        },
        move |e| {
            log::warn!("Horizon: audio stream error: {e}");
            if let Ok(mut m) = on_error.lock() {
                let gone = matches!(e, cpal::StreamError::DeviceNotAvailable);
                if m.stream_token
                    .as_ref()
                    .is_some_and(|active| Arc::ptr_eq(active, &error_token))
                {
                    m.stream_error(gone, std::time::Instant::now());
                } else if gone {
                    // Activation checks this under the same mixer lock.
                    error_token
                        .lost_before_activation
                        .store(true, std::sync::atomic::Ordering::Relaxed);
                }
            }
        },
        None,
    )?;
    Ok(stream)
}
/// Available audio output device names.
#[cfg(feature = "audio")]
pub fn output_devices() -> Vec<String> {
    // CPAL's ALSA enumeration actually opens playback and capture PCMs. Keep
    // plugin initialization off the render thread even for a synchronous list.
    #[cfg(target_os = "linux")]
    {
        match std::thread::Builder::new()
            .name("audio-devices".into())
            .spawn(list_output_devices)
        {
            Ok(worker) => worker.join().unwrap_or_default(),
            Err(e) => {
                log::warn!("Horizon: could not list audio devices: {e}");
                Vec::new()
            }
        }
    }
    #[cfg(not(target_os = "linux"))]
    list_output_devices()
}

#[cfg(feature = "audio")]
fn list_output_devices() -> Vec<String> {
    if output_disabled(|name| std::env::var_os(name)).is_some() {
        return Vec::new();
    }
    prepare_audio_thread();
    let host = cpal::default_host();
    let mut names = Vec::new();
    if let Ok(devices) = host.output_devices() {
        for device in devices {
            if let Ok(name) = device.name()
                && !names.contains(&name)
            {
                names.push(name);
            }
        }
    }
    names
}

#[cfg(not(feature = "audio"))]
pub fn output_devices() -> Vec<String> {
    Vec::new()
}

impl Audio {
    pub fn new(root: &ResourceSource) -> Self {
        Self::with_device(root, "", false)
    }
    pub fn with_device(root: &ResourceSource, device_name: &str, directional: bool) -> Self {
        Self::with_registry(root, SoundRegistry::load(root), device_name, directional)
    }
    /// [`Self::with_device`] with the root's sound events already read
    /// (`SoundRegistry::load`, which the loader runs off the main thread).
    pub fn with_registry(
        root: &ResourceSource,
        registry: SoundRegistry,
        device_name: &str,
        directional: bool,
    ) -> Self {
        Self::with_output(root, registry, true, device_name, directional)
    }
    /// No output device: the dedicated server.
    pub fn silent(root: &ResourceSource) -> Self {
        Self::with_output(root, SoundRegistry::load(root), false, "", false)
    }
    /// `Options.directionalAudio`: the primary player owns the shared stereo output.
    pub fn set_directional_audio(&mut self, enabled: bool) {
        if self.backend.owner == 0
            && let Ok(mut mixer) = self.backend.mixer.lock()
            && mixer.hrtf.enabled != enabled
        {
            mixer.hrtf.enabled = enabled;
            if let Some(output) = &mixer.output {
                let (channels, rate) = (output.channels, output.sample_rate);
                mixer.prepare_hrtf(channels.into(), rate);
            }
        }
    }
    /// The output device asked for (`soundDevice`), empty for the system's default; the
    /// default plays when that one can't be opened, as in vanilla.
    pub fn device(&self) -> &str {
        &self.device_name
    }
    /// The loop context of this client's current resource generation.
    pub fn loop_context(&self) -> Option<&horizon_world::native_load_context::LoopContext> {
        self.engine.loop_context()
    }
    /// Replace the loop context when a resource generation starts or reloads, and tell
    /// the sound hooks the engine is loaded with it.
    pub fn set_loop_context(&mut self, context: horizon_world::native_load_context::LoopContext) {
        self.engine.set_loop_context(context);
        self.engine.notify_loaded();
    }
    /// `SoundEngine.loadLibrary`: take the registry and configure the chosen output.
    fn with_output(
        root: &ResourceSource,
        registry: SoundRegistry,
        output: bool,
        target_device: &str,
        directional: bool,
    ) -> Self {
        if output && registry.is_empty() {
            // The game then plays nothing on a working output (#1035, #1076).
            log::warn!(
                "Horizon: no sounds in the active resources; prepare the game again in the \
                 launcher (or run horizon-prepare sounds)"
            );
        }
        let mut mixer = Mixer::default();
        mixer.hrtf.enabled = directional;
        let mixer = Arc::new(Mutex::new(mixer));
        let opened = if output {
            Self::open_output(mixer.clone(), target_device)
        } else {
            Err("no output on a dedicated server".into())
        };
        // Without `audio` a stream can't exist (`Infallible`), so the `Ok` arm never runs.
        #[cfg_attr(not(feature = "audio"), allow(unreachable_code))]
        let (stream, live): (Option<Stream>, bool) = match opened {
            Ok(v) => (Some(v), true),
            Err(e) => {
                if output {
                    log::warn!("Horizon: no sound: {e}");
                }
                (None, false)
            }
        };
        let mut engine = SoundEngine::new(registry);
        engine.loaded = live;
        #[cfg(feature = "audio")]
        let cards = if live { card_fingerprint() } else { None };
        // Where the cards gate the list (Linux, macOS), it starts empty: opening the
        // output does not need it, and listing it probes every device; the first
        // change fills it. Elsewhere it starts with every device listed, as before.
        #[cfg(feature = "audio")]
        let devices = if live && cards.is_none() {
            output_devices()
        } else {
            Vec::new()
        };
        Self {
            _stream: stream,
            device_name: target_device.to_owned(),
            engine,
            backend: MixerBackend {
                mixer,
                root: root.to_owned(),
                cache: Arc::default(),
                decoder: None,
                stream_budget: Arc::default(),
                next: 0,
                live,
                owner: 0,
                world: 0,
                shares: Arc::default(),
                mod_pcm: HashMap::new(),
                mod_pcm_next: 0,
            },
            record_heard: false,
            listener: [0.0; 3],
            listener_yaw: 0.0,
            listener_pitch: 0.0,
            master: 1.0,
            random: crate::random_source::create(),
            capture: None,
            heard: Default::default(),
            stopped: Default::default(),
            preview: Default::default(),
            muffle: None,
            muffle_release_pending: false,
            mod_streams: Arc::new(Mutex::new(streams::StreamPool::new(live))),
            has_mod_streams: Arc::default(),
            stream_category_gains: [1.0; 11],
            #[cfg(feature = "audio")]
            default_seen: if live { default_output_name() } else { None },
            #[cfg(feature = "audio")]
            cards_seen: cards,
            #[cfg(feature = "audio")]
            devices_seen: devices,
            #[cfg(feature = "audio")]
            device_ticks: 0,
            #[cfg(feature = "audio")]
            reopen: Reopen::default(),
            #[cfg(feature = "audio")]
            device_probe: None,
            recorder: capture::Recorder::default(),
        }
    }
    #[cfg(not(feature = "audio"))]
    fn open_named(_: Arc<Mutex<Mixer>>, _: &str) -> Result<OpenedOutput> {
        Err("this build has no sound output (built without the `audio` feature)".into())
    }
    /// Opens the output on a thread that then holds it (`Stream`).
    #[cfg(feature = "audio")]
    fn open_output(mixer: Arc<Mutex<Mixer>>, target: &str) -> Result<Stream> {
        Self::open_output_with(mixer, target, Self::open_named)
    }
    /// [`Self::open_output`] with the opener `change_output` is given: the
    /// candidate is opened and activated on the holding thread, which is
    /// the only thread the cpal stream ever touches.
    #[cfg(feature = "audio")]
    fn open_output_with(
        mixer: Arc<Mutex<Mixer>>,
        target: &str,
        open: impl FnOnce(Arc<Mutex<Mixer>>, &str) -> Result<OpenedOutput> + Send + 'static,
    ) -> Result<Stream> {
        let target = target.to_owned();
        let (opened_tx, opened_rx) = std::sync::mpsc::channel();
        let (stop, stopped) = std::sync::mpsc::channel::<()>();
        let thread = std::thread::Builder::new()
            .name("Audio output".into())
            .spawn(move || {
                prepare_audio_thread();
                match open(mixer.clone(), &target)
                    .and_then(|candidate| candidate.activate(&mixer, || {}))
                {
                    Ok(stream) => {
                        let _ = opened_tx.send(Ok(()));
                        // Until the `Audio` lets go of it: its sender drops.
                        let _ = stopped.recv();
                        drop(stream);
                    }
                    Err(e) => {
                        let _ = opened_tx.send(Err(e.to_string()));
                    }
                }
            })?;
        let opened = opened_rx.recv();
        match opened {
            Ok(Ok(())) => Ok(Stream {
                stop: Some(stop),
                thread: Some(thread),
            }),
            Ok(Err(e)) => {
                let _ = thread.join();
                Err(e.into())
            }
            Err(_) => {
                let _ = thread.join();
                Err("the audio output thread stopped".into())
            }
        }
    }
    #[cfg(not(feature = "audio"))]
    fn open_output(mixer: Arc<Mutex<Mixer>>, target: &str) -> Result<Stream> {
        Self::open_named(mixer, target).and_then(|candidate| match candidate {})
    }
    #[cfg(feature = "audio")]
    fn open_named(mixer: Arc<Mutex<Mixer>>, target: &str) -> Result<OpenedOutput> {
        if let Some(reason) = output_disabled(|name| std::env::var_os(name)) {
            return Err(reason.into());
        }
        let host = cpal::default_host();
        let mut errors = Vec::new();
        let mut tried = Vec::new();
        let mut attempt = |source, device: &cpal::Device, errors: &mut Vec<String>| {
            let name = device.name().unwrap_or_else(|_| "unnamed device".into());
            try_open_device(source, name, &mut tried, errors, || {
                open_device(device, mixer.clone())
            })
        };
        if !target.is_empty() {
            if let Some(device) = host.output_devices().ok().and_then(|mut devices| {
                devices.find(|device| device.name().is_ok_and(|name| name == target))
            }) && let Some(stream) = attempt(OutputAttempt::Preferred, &device, &mut errors)
            {
                return Ok(stream);
            }
            let reason = errors.last().map_or(target, String::as_str);
            log::warn!(
                "Horizon: preferred audio output unavailable ({reason}); trying the default"
            );
        }
        // Try the default before enumerating alternatives: ALSA probes every PCM.
        if let Some(device) = host.default_output_device() {
            if let Some(stream) = attempt(OutputAttempt::SystemDefault, &device, &mut errors) {
                return Ok(stream);
            }
            log::warn!(
                "Horizon: default audio output failed ({}); trying other devices",
                errors.join("; ")
            );
        } else {
            log::warn!("Horizon: no default audio output; trying other devices");
        }
        for device in host.output_devices().into_iter().flatten() {
            if let Some(stream) = attempt(OutputAttempt::Alternative, &device, &mut errors) {
                return Ok(stream);
            }
        }
        if errors.is_empty() {
            return Err(format!("no audio output device on the {} host", host.id().name()).into());
        }
        Err(format!("no audio output device opened ({})", errors.join("; ")).into())
    }
    /// Another local player's listener says the first player's device, the one it is heard on.
    pub fn follow_device(&mut self, name: &str) {
        if self.backend.owner != 0 && self.device_name != name {
            name.clone_into(&mut self.device_name);
        }
    }
    /// Opens the output on the device `name` (empty: the system's). Another local player's
    /// listener ([`Self::share`]) opens none: the output is the first player's.
    #[cfg(feature = "audio")]
    pub fn set_device(&mut self, name: &str) -> Result<()> {
        if self.backend.owner != 0 {
            return Ok(());
        }
        if !self.backend.live && self._stream.is_none() && !self.engine.loaded {
            self.device_name = name.to_owned();
            return Ok(());
        }
        if self.backend.owner != 0 {
            return Err("only the primary audio output can change the device".into());
        }
        self.change_output(name, Self::open_named)
    }
    #[cfg(feature = "audio")]
    fn change_output(
        &mut self,
        name: &str,
        open: impl FnOnce(Arc<Mutex<Mixer>>, &str) -> Result<OpenedOutput> + Send + 'static,
    ) -> Result<()> {
        self._stream = Some(Self::open_output_with(
            self.backend.mixer.clone(),
            name,
            open,
        )?);
        // The threaded open activated the candidate (detaching the capture
        // tap under the mixer lock) before it reported success, so closing
        // the recorder here ends the capture without recording across the
        // device change.
        self.recorder
            .close(Some("the audio output device changed during capture"));
        self.device_name = name.to_owned();
        self.backend.live = true;
        self.engine.loaded = true;
        self.mod_streams
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .on_output_restored();
        self.engine.notify_loaded();
        Ok(())
    }
    #[cfg(not(feature = "audio"))]
    pub fn set_device(&mut self, name: &str) -> Result<()> {
        if self.backend.owner != 0 {
            return Ok(());
        }
        self.device_name = name.to_owned();
        Ok(())
    }
    fn bound(&mut self) -> Bound<'_, MixerBackend> {
        Bound {
            engine: &mut self.engine,
            backend: &mut self.backend,
        }
    }
    /// World identity for this player's sources and camera. Existing channels keep their world.
    pub fn set_world(&mut self, world: &str) {
        if let Ok(mut mixer) = self.backend.mixer.lock() {
            let id = mixer.world_id(world);
            self.backend.world = id;
            mixer.worlds.insert(self.backend.owner, id);
        }
    }

    /// `SoundManager.updateSource`: the camera position and rotation
    /// (`Listener.setTransform` takes its forward and up vectors).
    pub fn set_listener(&mut self, position: [f64; 3], yaw: f32, pitch: f32) {
        if self.listener == position && self.listener_yaw == yaw && self.listener_pitch == pitch {
            return;
        }
        self.listener = position;
        self.listener_yaw = yaw;
        self.listener_pitch = pitch;
        if let Ok(mut m) = self.backend.mixer.lock() {
            if self.backend.owner == 0 {
                m.listener = position;
                m.listener_yaw = yaw;
                m.listener_pitch = pitch;
            } else {
                m.listeners
                    .insert(self.backend.owner, (position, yaw, pitch));
            }
        }
    }
    /// Splitscreen: another player's sounds on this output, heard from its camera too
    /// (`owner`: 1 to 255, its own). Dropped, its camera and sounds go.
    pub fn share(&self, owner: u8) -> Self {
        assert_ne!(owner, 0, "shared audio owners must be nonzero");
        self.backend
            .shares
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let mut engine = SoundEngine::new(self.engine.registry.clone());
        engine.loaded = self.backend.live;
        Self {
            _stream: None,
            device_name: self.device_name.clone(),
            engine,
            backend: MixerBackend {
                mixer: self.backend.mixer.clone(),
                root: self.backend.root.clone(),
                cache: self.backend.cache.clone(),
                decoder: None,
                stream_budget: self.backend.stream_budget.clone(),
                next: (SHARED_CHANNELS.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1)
                    << 40,
                live: self.backend.live,
                owner,
                world: self.backend.world,
                shares: self.backend.shares.clone(),
                mod_pcm: HashMap::new(),
                mod_pcm_next: 0,
            },
            record_heard: false,
            listener: [0.0; 3],
            listener_yaw: 0.0,
            listener_pitch: 0.0,
            master: self.master,
            random: crate::random_source::create(),
            capture: None,
            heard: Default::default(),
            stopped: Default::default(),
            preview: Default::default(),
            muffle: None,
            muffle_release_pending: false,
            mod_streams: self.mod_streams.clone(),
            has_mod_streams: self.has_mod_streams.clone(),
            stream_category_gains: self.stream_category_gains,
            // The device belongs to the first player's output, which looks after it.
            #[cfg(feature = "audio")]
            default_seen: self.default_seen.clone(),
            #[cfg(feature = "audio")]
            cards_seen: self.cards_seen.clone(),
            #[cfg(feature = "audio")]
            devices_seen: self.devices_seen.clone(),
            #[cfg(feature = "audio")]
            device_ticks: 0,
            #[cfg(feature = "audio")]
            reopen: Reopen::default(),
            #[cfg(feature = "audio")]
            device_probe: None,
            recorder: capture::Recorder::default(),
        }
    }
    /// Sync the volume options, refreshing the categories that changed
    /// (the option sliders' `refreshCategoryVolume`).
    fn sync_volumes(&mut self) {
        let mut volumes = [self.master; 11];
        for (i, v) in volumes.iter_mut().enumerate().skip(1) {
            *v = crate::settings::source_volume(i);
        }
        let mut effective = [self.master; 11];
        for i in 1..11 {
            effective[i] = self.master * volumes[i];
        }
        if self.stream_category_gains != effective {
            self.stream_category_gains = effective;
            if let Ok(mut m) = self.backend.mixer.lock() {
                m.stream_category_gains = effective;
            }
        }
        for source in 0..11 {
            if self.engine.source_volumes[source] != volumes[source] {
                self.engine.source_volumes[source] = volumes[source];
                self.engine
                    .refresh_category_volume(source, &mut self.backend);
            }
        }
        self.engine.listening = self.record_heard;
    }
    /// Records that the current output device was lost and refreshes the seen device lists.
    #[cfg(feature = "audio")]
    fn note_lost_device(&mut self) {
        log::info!("Horizon: audio device was lost");
        self.device_probe = None;
        self.default_seen = default_output_name();
        self.cards_seen = card_fingerprint();
        self.devices_seen = output_devices();
    }
    /// Retires the current stream and checks whether its error callback reported a lost
    /// device before stopping. Any trailing `Lost::Stream` from the retired stream is cleared.
    #[cfg(any(feature = "audio", test))]
    fn retire_stream_and_take_lost_device(&mut self) -> bool {
        self._stream = None;
        self.backend.mixer.lock().is_ok_and(|mut m| {
            // No stream is open now: stop advertising its format as the
            // live output until a reopened stream publishes a new one.
            m.output = None;
            #[cfg(feature = "audio")]
            {
                m.stream_token = None;
            }
            let lost = m.take_lost_device();
            if m.lost == Some(Lost::Stream) {
                m.lost = None;
            }
            lost
        })
    }
    /// `SoundEngine.shouldChangeDevice`: the open device was lost, the system
    /// default changed (with no device chosen in the options), or the chosen
    /// device came back; the output is then opened again. The devices are looked
    /// at once a second, on a thread of their own: a later tick reads what it
    /// found.
    #[cfg(feature = "audio")]
    fn should_change_device(&mut self, lost: bool, current: Option<String>) -> bool {
        if lost {
            self.note_lost_device();
            return true;
        }
        if let Some(pending) = &self.device_probe {
            let Some(probe) = pending.lock().ok().and_then(|mut found| found.take()) else {
                return false;
            };
            self.device_probe = None;
            return self.devices_changed(probe, current.unwrap_or_default());
        }
        self.device_ticks += 1;
        if self._stream.is_none() || self.device_ticks < 20 {
            return false;
        }
        self.device_ticks = 0;
        let pending = PendingProbe::default();
        let out = Arc::clone(&pending);
        let seen = (self.default_seen.clone(), self.cards_seen.clone());
        let started = std::thread::Builder::new()
            .name("audio-devices".into())
            .spawn(move || {
                let probe = probe_devices(seen.0, seen.1);
                if let Ok(mut found) = out.lock() {
                    *found = Some(probe);
                }
            });
        match started {
            Ok(_) => self.device_probe = Some(pending),
            Err(e) => log::warn!("Horizon: could not look at the audio devices: {e}"),
        }
        false
    }
    /// The rest of `shouldChangeDevice` with what a look at the devices found,
    /// `current` being the device playing now.
    #[cfg(feature = "audio")]
    fn devices_changed(&mut self, probe: DeviceProbe, current: String) -> bool {
        let DeviceProbe {
            default,
            cards,
            devices,
        } = probe;
        let Some(devices) = devices else {
            return false;
        };
        self.cards_seen = cards;
        // Only a change in the device lists is looked at, as in vanilla: a
        // preferred device that is listed but cannot open is not retried.
        if default == self.default_seen && devices == self.devices_seen {
            return false;
        }
        self.default_seen = default.clone();
        let wanted = self.device_name.clone();
        let available = devices.contains(&wanted);
        self.devices_seen = devices;
        if wanted.is_empty() {
            let changed = default.as_deref().is_some_and(|d| d != current);
            if changed {
                log::info!("Horizon: system default audio device has changed");
            }
            return changed;
        }
        let changed = current != wanted && available;
        if changed {
            log::info!("Horizon: preferred audio device has become available");
        }
        changed
    }
    /// Opens the output on the chosen device again; `retrying` after an earlier try failed.
    /// Whether it opened.
    #[cfg(feature = "audio")]
    fn reopen_output(&mut self, retrying: bool) -> bool {
        // A capture never records across a reopen: it ends as failed with
        // what it has, whatever format the new stream opens in.
        self.detach_capture(Some("the audio output was reopened during capture"));
        // The old stream lets go of the device first: a dead one may still hold it.
        self._stream = None;
        // Until a stream opens again (publishing its format in
        // `open_device`), no live output is advertised; a failed reopen
        // must not leave the retired stream's format behind as if live.
        if let Ok(mut m) = self.backend.mixer.lock() {
            m.output = None;
            m.stream_token = None;
        }
        let device = self.device_name.clone();
        match self.set_device(&device) {
            Ok(()) => {
                if retrying {
                    log::info!("Horizon: the audio output is back");
                }
                self.reopen = Reopen::default();
                self.mod_streams
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .on_output_restored();
                true
            }
            Err(e) if self.reopen.failed(retrying) => {
                log::warn!("Horizon: could not reopen the audio output ({e}); trying again soon");
                self.mod_streams
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .on_output_lost(&self.backend.mixer);
                self.has_mod_streams
                    .store(false, std::sync::atomic::Ordering::Relaxed);
                false
            }
            Err(e) => {
                log::warn!("Horizon: could not reopen the audio output ({e}); it stays off");
                self.mod_streams
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .on_output_lost(&self.backend.mixer);
                self.has_mod_streams
                    .store(false, std::sync::atomic::Ordering::Relaxed);
                false
            }
        }
    }
    /// Explicitly records the final mix from the primary live output only.
    pub fn start_capture(&mut self, path: &Path, tick: u64) -> Result<CaptureSnapshot> {
        if self.backend.owner != 0 {
            return Err("only the primary audio output can record a capture".into());
        }
        self.poll_capture();
        let unavailable =
            "no audio output stream is open: audio capture needs a live output device";
        let mixer = &self.backend.mixer;
        let output = mixer
            .lock()
            .map_err(|_| "the audio mixer is unavailable")?
            .live_output()
            .cloned()
            .ok_or(unavailable)?;
        self.recorder
            .start(path, tick, &output, |producer| {
                let mut m = mixer.lock().map_err(|_| "the audio mixer is unavailable")?;
                if m.capture.is_some() {
                    return Err("an audio capture is already in progress");
                }
                if m.live_output().ok_or(unavailable)? != &output {
                    return Err("the audio output changed while the capture was starting");
                }
                m.capture = Some(producer);
                Ok(m.output_frames)
            })
            .map_err(Into::into)
    }

    /// Stop feeding the writer now and send the result only after it finalizes.
    pub fn stop_capture(
        &mut self,
        reply: impl FnOnce(CaptureSnapshot) + Send + 'static,
    ) -> Result<()> {
        self.recorder.stop(Box::new(reply))?;
        self.detach_capture(None);
        self.poll_capture();
        Ok(())
    }

    pub fn capture_snapshot(&self) -> CaptureSnapshot {
        self.recorder.snapshot()
    }

    /// `audio status`: this listener, the live output, and the capture.
    pub fn audio_status(&self) -> AudioStatus {
        let output = self
            .backend
            .mixer
            .lock()
            .ok()
            .and_then(|m| m.live_output().cloned());
        AudioStatus {
            listener: self.listener,
            listener_yaw: self.listener_yaw,
            listener_pitch: self.listener_pitch,
            live: self.backend.live && output.is_some(),
            output,
            capture: self.capture_snapshot(),
        }
    }

    pub fn poll_capture(&mut self) {
        if self.recorder.writer_finished() {
            self.detach_capture(None);
            self.recorder.collect();
        }
    }

    fn detach_capture(&mut self, reason: Option<&str>) {
        if self.backend.owner == 0 {
            // Stop the callback before publishing the writer's close flag.
            if let Ok(mut m) = self.backend.mixer.lock() {
                m.capture = None;
            }
            self.recorder.close(reason);
        }
    }
    /// `SoundManager.tick(paused)`, once per client tick.
    pub fn tick(&mut self, paused: bool, ctx: &TickContext) {
        self.poll_capture();
        if !self.backend.mod_pcm.is_empty() {
            self.forget_mod_pcm();
        }
        if self
            .has_mod_streams
            .load(std::sync::atomic::Ordering::Relaxed)
        {
            let mut pool = self.mod_streams.lock().unwrap_or_else(|e| e.into_inner());
            pool.reap_stopped(&self.backend.mixer);
            self.has_mod_streams
                .store(!pool.is_empty(), std::sync::atomic::Ordering::Relaxed);
        }
        #[cfg(feature = "audio")]
        if self.backend.owner == 0 {
            // A splitscreen share leaves the output to the first player's. Lock the mixer
            // once for stream/device loss and only clone `device_name` while a probe is pending.
            let (stopped, lost_device, current) = match self.backend.mixer.lock() {
                Ok(mut m) => {
                    let stopped = m.take_stopped_stream();
                    let lost_device = m.take_lost_device();
                    let current = self.device_probe.is_some().then(|| m.device_name.clone());
                    (stopped, lost_device, current)
                }
                Err(_) => (false, false, None),
            };
            if self.should_change_device(lost_device, current) {
                // SoundEngine.reload: stop every sound, open the output again.
                self.stop_all();
                self.reopen_output(false);
            } else if stopped {
                // Retire the dead stream first so its error callback can no longer record
                // `Lost::Device`, then check whether the output disconnected during recovery.
                if self.retire_stream_and_take_lost_device() {
                    self.note_lost_device();
                    self.stop_all();
                    self.reopen_output(false);
                } else if !self.reopen_output(false) {
                    // The device is still there (`Lost::Stream`): only the stream is opened again.
                    // The mixer keeps its channels, so the sounds playing go on where they were.
                    // If it doesn't open, they stop as on a reload.
                    self.stop_all();
                }
            } else if self.reopen.due() {
                self.reopen_output(true);
            }
        }
        self.sync_volumes();
        self.engine.tick(paused, ctx, &mut self.backend);
        // A paused game holds a mod's muffle where it is, as it holds the sounds.
        if !paused && let Some(fade) = &mut self.muffle {
            fade.left = fade.left.saturating_sub(1);
            let level = fade.level();
            if fade.left == 0 {
                self.muffle = None;
                self.engine.set_unmuffled(Vec::new(), &mut self.backend);
            }
            self.set_muffle_level(level);
        } else if self.muffle_release_pending {
            self.try_release_muffle_bus();
        }
    }
    /// A mod's muffle (`native_muffle_sounds`): `amount` (0 to 1) of every sound's volume taken
    /// away and `lowpass` (0 to 1) dulling it, from untouched to a 300 Hz low-pass, fading in a
    /// straight line to none over `ticks` client ticks; the sound events in `exempt` (namespaced,
    /// `mymod:ear.ringing`) play clearly through it, those already playing too. It replaces any
    /// muffle in place; `ticks` 0 or no strength ends it. The output's, so in splitscreen every
    /// player hears it. False for an amount or strength outside 0 to 1.
    pub fn muffle(&mut self, amount: f32, lowpass: f32, ticks: u32, exempt: &[&str]) -> bool {
        if !(0.0..=1.0).contains(&amount) || !(0.0..=1.0).contains(&lowpass) {
            return false;
        }
        let on = ticks > 0 && (amount > 0.0 || lowpass > 0.0);
        let exempt = if on {
            exempt
                .iter()
                .map(|e| crate::sound_events::normalize(e))
                .collect()
        } else {
            Vec::new()
        };
        self.engine.set_unmuffled(exempt, &mut self.backend);
        self.muffle = on.then_some(MuffleFade {
            amount,
            lowpass,
            ticks,
            left: ticks,
        });
        self.set_muffle_level(self.muffle.map_or([0.0; 2], |fade| fade.level()));
        true
    }
    fn set_muffle_level(&mut self, level: [f32; 2]) {
        let mut old_bus = Vec::new();
        if let Ok(mut m) = self.backend.mixer.lock() {
            m.muffle.target = level;
            if level != [0.0; 2] {
                self.muffle_release_pending = false;
            } else if !m.muffle.active() {
                self.muffle_release_pending = false;
                old_bus = std::mem::take(&mut m.muffle.bus);
            } else {
                self.muffle_release_pending = true;
            }
        } else {
            self.muffle_release_pending = level == [0.0; 2];
        }
        drop(old_bus);
    }
    fn try_release_muffle_bus(&mut self) {
        let mut old_bus = Vec::new();
        if let Ok(mut m) = self.backend.mixer.lock() {
            if m.muffle.target != [0.0; 2] {
                self.muffle_release_pending = false;
            } else if !m.muffle.active() {
                self.muffle_release_pending = false;
                old_bus = std::mem::take(&mut m.muffle.bus);
            }
        }
        drop(old_bus);
    }
    fn record_heard(&mut self, event: &str) {
        if let Some(count) = self.heard.get_mut(event) {
            *count += 1;
        } else {
            self.heard.insert(event.to_owned(), 1);
        }
    }
    /// The `uiSoundReserve` extra: positional sounds leave
    /// `sound_engine::HEARD_RESERVE` static channels free (off: vanilla's pool).
    pub fn set_listener_reserve(&mut self, on: bool) {
        self.engine.listener_reserve = if on {
            crate::sound_engine::HEARD_RESERVE
        } else {
            0
        };
    }
    /// `SoundManager.pauseAllExcept(MUSIC, UI)`.
    pub fn pause(&mut self) {
        self.engine.pause_all_except(
            &[crate::sound_engine::MUSIC, crate::sound_engine::UI],
            &mut self.backend,
        );
    }
    /// `SoundManager.resume`: a source a client mod paused stays paused.
    pub fn resume(&mut self) {
        self.engine.resume(&mut self.backend);
    }
    /// A client mod's `sound_source_pause` (`SoundEngine::pause_source`): the sounds of one
    /// `SoundSource` index pause, or carry on.
    pub fn pause_source(&mut self, source: usize, paused: bool) {
        self.engine.pause_source(source, paused, &mut self.backend);
    }
    /// A client mod's `set_sound_source_scale` (`SoundEngine::set_source_scale`): scales a
    /// source's live volume (`0.0..=1.0`) without changing the player's sliders.
    pub fn set_source_scale(&mut self, source: usize, scale: f32) {
        self.engine
            .set_source_scale(source, scale, &mut self.backend);
    }
    /// Effective client-mod volume scale for `source` (`MASTER` included).
    pub fn source_scale(&self, source: usize) -> f32 {
        self.engine.source_scale(source)
    }
    /// A client mod's `set_sounds_paused` (`SoundEngine::set_all_paused`): pauses or resumes
    /// every channel, music and UI included, composing with game pause and per-source pauses.
    pub fn set_all_paused(&mut self, paused: bool) {
        self.engine.set_all_paused(paused, &mut self.backend);
    }
    /// `SoundManager.stop()`: every sound.
    pub fn stop_all(&mut self) {
        self.engine.stop_all(&mut self.backend);
        if let Ok(mut mixer) = self.backend.mixer.lock() {
            mixer.discard_tails(self.backend.owner);
        }
    }
    /// `SoundManager.reload` (resource packs changed): stop every sound, then
    /// read sound events and sound files from the new resource root.
    pub fn reload(&mut self, root: &ResourceSource) {
        self.reload_with(root, SoundRegistry::load(root));
    }
    /// [`Self::reload`] with the root's sound events already read
    /// (`SoundRegistry::load`, which a pack reload runs off the render thread).
    pub fn reload_with(&mut self, root: &ResourceSource, registry: SoundRegistry) {
        self.stop_all();
        self.engine.registry = registry;
        self.backend.root = root.to_owned();
        // A queued decode retains its old resource generation and cache. Dropping
        // the sender lets it finish without populating the new generation's cache.
        self.backend.decoder = None;
        self.backend.cache = Arc::new(Mutex::new(SoundCache::default()));
    }
    /// Reserve the seed of a local level request before its cancellable hooks run.
    pub fn next_sound_seed(&mut self) -> i64 {
        self.random.next_long()
    }
    /// Play a sound event at a world position, as `ClientLevel.playLocalSound`
    /// (a `SimpleSoundInstance` seeded from the level random), or relative to
    /// the listener without attenuation (`None`).
    pub fn play(&mut self, event: &str, at: Option<[f64; 3]>, volume: f32, pitch: f32) {
        let seed = self.random.next_long();
        self.play_seeded(event, at, volume, pitch, seed, None);
    }
    /// `ClientLevel.playLocalSound` with `distanceDelay`: a sound more than 10
    /// blocks from the camera starts `sqrt(distance) / 40` seconds later.
    pub fn play_distance_delayed(
        &mut self,
        event: &str,
        at: [f64; 3],
        volume: f32,
        pitch: f32,
        camera: [f64; 3],
    ) {
        let distance_sqr: f64 = (0..3).map(|i| (at[i] - camera[i]).powi(2)).sum();
        if distance_sqr <= 100.0 {
            self.play(event, Some(at), volume, pitch);
            return;
        }
        self.play_after(
            event,
            at,
            volume,
            pitch,
            (distance_sqr.sqrt() / 40.0 * 20.0) as i32,
        );
    }
    /// `play` at a world position, starting `ticks` sound-engine ticks (20 a
    /// second) from now: `SoundEngine.playDelayed`.
    pub fn play_after(&mut self, event: &str, at: [f64; 3], volume: f32, pitch: f32, ticks: i32) {
        let seed = self.random.next_long();
        let normalized = crate::sound_events::normalize_cow(event);
        let source = crate::settings::sound_source(&normalized);
        if let Some(capture) = self.capture.as_mut() {
            capture.push(CapturedSound {
                event: event.to_owned(),
                position: at,
                volume,
                pitch,
                source,
                entity: None,
                except_entity: None,
            });
        }
        self.record_heard(event);
        self.sync_volumes();
        let instance = SoundInstance::at(
            &normalized,
            source,
            volume,
            pitch,
            LegacyRandom::new(seed),
            at,
        );
        let id = self.engine.add(instance, false);
        self.engine.play_delayed(id, ticks);
    }
    /// A client mod's sound (`ClientHost::play_local_sound`), as its `SoundPlay` gives it,
    /// starting `after` sound-engine ticks from now (`SoundEngine.playDelayed`) or at once.
    pub fn play_mod_sound(&mut self, sound: &mod_api::SoundPlay, after: u32) -> InstanceId {
        let seed = self.random.next_long();
        if let Some(capture) = self.capture.as_mut().filter(|_| !sound.relative) {
            capture.push(CapturedSound {
                event: sound.identifier.clone(),
                position: sound.position,
                volume: sound.volume,
                pitch: sound.pitch,
                source: sound.source.index(),
                entity: None,
                except_entity: None,
            });
        }
        self.record_heard(&sound.identifier);
        let mut instance = SoundInstance::from_play(sound, LegacyRandom::new(seed));
        instance.identifier = crate::sound_events::normalize(&sound.identifier);
        // Tickable, so the engine applies a fade's volume each tick it plays; and it may start
        // silent (`canStartSilent`, as vanilla's tickable loops), so a play at volume 0 is
        // still there when a fade raises it.
        instance.ticking = crate::sound_engine::Ticking::Mod { fade: None };
        instance.can_start_silent = true;
        if after == 0 {
            self.play_instance(instance, false).0
        } else {
            self.sync_volumes();
            let id = self.engine.add(instance, false);
            self.engine.play_delayed(id, after as i32);
            id
        }
    }
    /// Where a client mod's sound (`SoundRef`) is.
    pub fn mod_sound_state(&self, id: InstanceId) -> mod_api::SoundState {
        self.engine.mod_sound_state(id)
    }
    /// A client mod's `SoundRef::stop`.
    pub fn stop_mod_sound(&mut self, id: InstanceId) {
        self.engine.stop_for_good(id, &mut self.backend);
    }
    /// A client mod's `SoundRef::fade`; a fade to 0 at once stops it as `stop_mod_sound` does.
    pub fn fade_mod_sound(&mut self, id: InstanceId, volume: f32, ticks: u32) {
        if ticks == 0 && volume <= 0.0 {
            self.stop_mod_sound(id);
        } else if let Some(instance) = self.engine.instance_mut(id) {
            instance.fade_to(volume, ticks);
        }
    }
    /// A client mod's `SoundRef::set_pitch`: its sound plays at `pitch` from this update.
    pub fn pitch_mod_sound(&mut self, id: InstanceId, pitch: f32) {
        if let Some(instance) = self.engine.instance_mut(id) {
            instance.pitch_to(pitch);
        }
    }
    /// A client mod's own samples (`ClientHost::play_local_pcm`): `samples` interleaved, -1 to
    /// 1, `channels` to a frame at `rate`, played as `sound` says (its event names the play for
    /// hooks, muffle exemptions and a subtitle, but no file of it is loaded), beginning `start`
    /// frames in. It goes through the engine as `play_mod_sound`'s: the source's volume slider,
    /// pausing, fades and the channel limits all apply.
    pub fn play_mod_pcm(
        &mut self,
        sound: &mod_api::SoundPlay,
        samples: Arc<Vec<f32>>,
        rate: u32,
        channels: u16,
        start: u64,
        after: u32,
    ) -> InstanceId {
        self.backend.mod_pcm_next += 1;
        let location = format!("{MOD_PCM_LOCATION}{}", self.backend.mod_pcm_next);
        self.backend.mod_pcm.insert(
            location.clone(),
            ModPcm {
                samples: Some((samples, rate, channels)),
                start,
                instance: None,
            },
        );
        let seed = self.random.next_long();
        self.record_heard(&sound.identifier);
        let mut instance = SoundInstance::from_play(sound, LegacyRandom::new(seed));
        instance.identifier = crate::sound_events::normalize(&sound.identifier);
        instance.ticking = crate::sound_engine::Ticking::Mod { fade: None };
        instance.can_start_silent = true;
        instance.event = Some(
            self.engine
                .registry
                .get(&instance.identifier)
                .and_then(|event| event.subtitle.clone()),
        );
        instance.sound = Some(Sound {
            location: location.clone(),
            volume: crate::sound_events::Sampled::Constant(1.0),
            pitch: crate::sound_events::Sampled::Constant(1.0),
            weight: 1,
            event: false,
            stream: false,
            preload: false,
            attenuation_distance: 16,
        });
        instance.chosen = true;
        let id = if after == 0 {
            self.play_instance(instance, false).0
        } else {
            self.sync_volumes();
            let id = self.engine.add(instance, false);
            self.engine.play_delayed(id, after as i32);
            id
        };
        if let Some(pcm) = self.backend.mod_pcm.get_mut(&location) {
            pcm.instance = Some(id);
        }
        self.forget_mod_pcm();
        id
    }
    /// Lets go of client mods' samples whose instance is over (a playing channel keeps its own).
    fn forget_mod_pcm(&mut self) {
        let engine = &self.engine;
        self.backend.mod_pcm.retain(|_, pcm| {
            pcm.instance
                .is_none_or(|id| engine.mod_sound_state(id) != mod_api::SoundState::Stopped)
        });
    }
    /// A client mod's `SoundRef::set_position`: the sound moves there from the next tick it
    /// plays, as a tickable sound following its entity does.
    pub fn move_mod_sound(&mut self, id: InstanceId, position: [f64; 3]) {
        if let Some(instance) = self.engine.instance_mut(id) {
            instance.position = position;
        }
    }
    /// `SoundManager.playDelayed` of an instance the caller made: it starts
    /// `ticks` sound-engine ticks from now.
    pub fn play_instance_after(&mut self, instance: SoundInstance, ticks: i32) {
        self.record_heard(&instance.identifier);
        self.sync_volumes();
        let id = self.engine.add(instance, false);
        self.engine.play_delayed(id, ticks);
    }
    /// `play` for this client only: a sound a packet's handler plays
    /// (`playLocalSound`), which the guests play from that packet themselves.
    pub fn play_unshared(&mut self, event: &str, at: Option<[f64; 3]>, volume: f32, pitch: f32) {
        let capture = self.capture.take();
        self.play(event, at, volume, pitch);
        self.capture = capture;
    }
    /// `play_unshared` on a given `SoundSource` index: a packet handler's
    /// `playLocalSound` that names its source.
    pub fn play_unshared_on(
        &mut self,
        source: usize,
        event: &str,
        at: Option<[f64; 3]>,
        volume: f32,
        pitch: f32,
    ) {
        let capture = self.capture.take();
        self.play_on(source, event, at, volume, pitch);
        self.capture = capture;
    }
    /// `SimpleSoundInstance.forUI(sound, pitch, volume)`: an unseeded,
    /// relative sound on the UI source, as a screen's widget plays it.
    pub fn play_ui(&mut self, event: &str, pitch: f32, volume: f32) {
        let event = crate::sound_events::normalize_cow(event);
        self.play_instance(
            SoundInstance::for_ui(&event, pitch, volume, crate::random_source::create()),
            false,
        );
    }
    /// `AbstractWidget.playButtonClickSound`: an unseeded, relative UI sound.
    pub fn play_button_click(&mut self) {
        self.play_instance(
            SoundInstance::for_ui(
                "minecraft:ui.button.click",
                1.0,
                0.25,
                crate::random_source::create(),
            ),
            false,
        );
    }
    /// `SoundPreviewHandler.preview`: a category volume slider moved to
    /// `volume` on the title screen's options.
    pub fn preview(&mut self, source: usize, volume: f32) {
        let mut preview = std::mem::take(&mut self.preview);
        preview.preview(self, source, volume);
        self.preview = preview;
    }
    /// An incoming entity-sound packet: retain its seed and category without rebroadcasting it.
    pub fn play_entity_seeded(
        &mut self,
        event: &str,
        source: usize,
        volume: f32,
        pitch: f32,
        seed: i64,
        entity: crate::sound_engine::SoundEntity,
    ) {
        self.record_heard(event);
        let event = crate::sound_events::normalize_cow(event);
        let instance = SoundInstance::entity_bound(
            &event,
            source,
            volume,
            pitch,
            LegacyRandom::new(seed),
            entity,
        );
        self.play_instance(instance, false);
    }
    /// A level's entity overload: preserve the emitter and excluded player for
    /// the server broadcaster while the local sound follows the same object.
    pub fn play_bound(
        &mut self,
        event: &str,
        source: usize,
        volume: f32,
        pitch: f32,
        entity: crate::sound_engine::SoundEntity,
        except_entity: Option<u32>,
    ) {
        if let Some(capture) = self.capture.as_mut() {
            capture.push(CapturedSound {
                event: event.to_owned(),
                position: entity.state().position,
                volume,
                pitch,
                source,
                entity: Some(entity.id),
                except_entity,
            });
        }
        let seed = self.random.next_long();
        self.play_entity_seeded(event, source, volume, pitch, seed, entity);
    }
    /// Removal belongs to the old object even if its numeric id is immediately reused.
    pub fn remove_sound_entity(&mut self, id: u32) {
        for entity in self
            .engine
            .bound_entities()
            .into_iter()
            .filter(|e| e.id == id)
        {
            let mut state = entity.state();
            state.removed = true;
            entity.update(state);
        }
    }
    /// `play` with a sound packet's seed, on a `SoundSource` index (`playSeededSound`).
    pub fn play_seeded(
        &mut self,
        event: &str,
        at: Option<[f64; 3]>,
        volume: f32,
        pitch: f32,
        seed: i64,
        source: Option<usize>,
    ) {
        let normalized = crate::sound_events::normalize_cow(event);
        let source = source.unwrap_or_else(|| crate::settings::sound_source(&normalized));
        if let (Some(capture), Some(at)) = (self.capture.as_mut(), at) {
            capture.push(CapturedSound {
                event: event.to_owned(),
                position: at,
                volume,
                pitch,
                source,
                entity: None,
                except_entity: None,
            });
        }
        if at.is_some() {
            self.record_heard(event);
        }
        let random = LegacyRandom::new(seed);
        let instance = match at {
            Some(at) => SoundInstance::at(&normalized, source, volume, pitch, random, at),
            None => SoundInstance::new(
                &normalized,
                source,
                volume,
                pitch,
                random,
                false,
                0,
                Attenuation::None,
                [0.0; 3],
                true,
            ),
        };
        self.play_instance(instance, false);
    }
    /// Play a sound on a given `SoundSource` index (`/playsound`).
    pub fn play_on(
        &mut self,
        source: usize,
        event: &str,
        at: Option<[f64; 3]>,
        volume: f32,
        pitch: f32,
    ) {
        let seed = self.random.next_long();
        self.play_on_seeded(source, event, at, volume, pitch, seed);
    }
    /// A level sound with an explicit category and seed, as received from the server.
    pub fn play_on_seeded(
        &mut self,
        source: usize,
        event: &str,
        at: Option<[f64; 3]>,
        volume: f32,
        pitch: f32,
        seed: i64,
    ) {
        self.play_seeded(event, at, volume, pitch, seed, Some(source));
    }
    /// `SimpleSoundInstance.forJukeboxSong` at a jukebox; the handle stays
    /// until `release`.
    pub fn play_jukebox_song(&mut self, event: &str, pos: [i32; 3]) -> InstanceId {
        let at = [
            f64::from(pos[0]) + 0.5,
            f64::from(pos[1]) + 0.5,
            f64::from(pos[2]) + 0.5,
        ];
        let event = crate::sound_events::normalize_cow(event);
        // Keep the sound's random stream inside the audio engine. Allocating a
        // new RandomSource here runs on the game thread and shifts entity
        // RandomSource.create() draws in local parity runs.
        let instance =
            SoundInstance::for_jukebox_song(&event, at, LegacyRandom::new(self.random.next_long()));
        self.play_instance(instance, true).0
    }
    /// Stop and drop a held instance.
    pub fn stop_and_release(&mut self, id: InstanceId) {
        self.stop_instance(id);
        self.release(id);
    }
    /// `SoundBufferLibrary.enumerate`: the decoded buffers kept and their bytes.
    pub fn cache_stats(&self) -> (usize, usize) {
        self.backend
            .cache
            .lock()
            .map_or((0, 0), |c| (c.entries.len(), c.bytes))
    }
    /// Every sound event id (for command completion).
    /// The engine's table sizes and the mixer's channels (`status`).
    pub fn census(&self) -> serde_json::Value {
        let mut census = self.engine.census();
        census["channels"] = self
            .backend
            .mixer
            .lock()
            .map_or(0, |m| m.channels.len())
            .into();
        if let Ok(cache) = self.backend.cache.lock() {
            census["decoded"] = cache.entries.len().into();
            census["decoded_mib"] = (cache.bytes >> 20).into();
        }
        census
    }
    pub fn event_names(&self) -> Vec<String> {
        let mut v: Vec<String> = self.engine.registry.names().cloned().collect();
        v.sort();
        v
    }
    /// `ClientboundStopSoundPacket`: stop the playing sounds of an event
    /// and/or a source.
    pub fn stop_sounds(&mut self, event: Option<&str>, source: Option<usize>) {
        let event = event.map(crate::sound_events::normalize);
        let selection = format!(
            "{} {}",
            source
                .and_then(|s| crate::settings::SOUND_SOURCES.get(s))
                .map_or("*", |s| s),
            event.as_deref().unwrap_or("*")
        );
        *self.stopped.entry(selection).or_default() += 1;
        self.engine
            .stop_matching(event.as_deref(), source, &mut self.backend);
    }
    /// The sounds played since the last call, for the subtitle overlay.
    pub fn take_heard(&mut self) -> Vec<Heard> {
        std::mem::take(&mut self.engine.notifications)
            .into_iter()
            .filter_map(|n| {
                Some(Heard {
                    subtitle: n.subtitle?,
                    at: Some(n.position),
                    range: n.range,
                    looping: n.looping,
                })
            })
            .collect()
    }
    /// Mixes one buffer of audio into `data` (channels: 1 or 2, rate in Hz).
    pub fn mix_buffer(&mut self, data: &mut [f32], channels: usize, rate: u32) {
        if let Ok(mut m) = self.backend.mixer.lock() {
            m.prepare_hrtf(channels, rate);
            mix(&mut m, data, channels, rate);
        }
    }
    #[doc(hidden)]
    pub fn insert_cached_sound(
        &mut self,
        key: &str,
        mut samples: Vec<f32>,
        rate: u32,
        channels: u16,
    ) {
        samples.shrink_to_fit();
        let key = crate::sound_events::normalize_cow(key).into_owned();
        if let Ok(mut c) = self.backend.cache.lock() {
            c.insert(key, Some((std::sync::Arc::new(samples), rate, channels)));
        }
    }
    #[doc(hidden)]
    pub fn backend_live_for_bench(&mut self) {
        self.backend.live = true;
    }
}
/// Dropping the primary output detaches the tap and asks the writer to finish.
/// Callers that need a finalized WAV must wait for the stop reply before exit.
impl Drop for Audio {
    fn drop(&mut self) {
        self.detach_capture(None);
    }
}

impl Sounds for Audio {
    fn engine(&mut self) -> &mut SoundEngine {
        &mut self.engine
    }
    fn play_instance(&mut self, instance: SoundInstance, retain: bool) -> (InstanceId, PlayResult) {
        self.sync_volumes();
        self.bound().play_instance(instance, retain)
    }
    fn play_id(&mut self, id: InstanceId) -> PlayResult {
        self.sync_volumes();
        self.bound().play_id(id)
    }
    fn stop_instance(&mut self, id: InstanceId) {
        self.bound().stop_instance(id);
    }
    fn update_category_volume(&mut self, source: usize, gain: f32) {
        self.bound().update_category_volume(source, gain);
    }
}

#[cfg(test)]
mod fx_tests;
#[cfg(test)]
mod tests;

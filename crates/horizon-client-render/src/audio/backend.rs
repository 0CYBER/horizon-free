// OpenAL-equivalent mixer state, channel table, and SoundEngine backend.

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
            looping: c.looping && c.stream.is_none(),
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
    /// Blocks a stream sat silent waiting for its decoder.
    underruns: u64,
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
            underruns: 0,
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
    /// Live stream decoders of every player sharing the output.
    stream_workers: Arc<AtomicUsize>,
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
        m.attach_at(channel, samples, looping, start);
    }
}

impl Mixer {
    fn attach_at(&mut self, channel: ChannelId, samples: Samples, looping: bool, start: u64) {
        let Some(c) = self.channels.get_mut(&channel) else {
            return;
        };
        if !matches!(c.state, State::Initial | State::Held) {
            return;
        }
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

#[derive(Clone, Copy)]
struct DecodeLimits {
    encoded_bytes: u64,
    pcm_samples: usize,
    seconds: u32,
}

impl DecodeLimits {
    const STATIC: Self = Self {
        encoded_bytes: 4 << 20,
        pcm_samples: (16 << 20) / size_of::<f32>(),
        seconds: 90,
    };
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

    fn append(&mut self, buffer: &symphonia::core::audio::AudioBuffer<f32>) -> Option<()> {
        use symphonia::core::audio::Signal;

        let spec = buffer.spec();
        if spec.rate != self.rate || spec.channels.count() != self.source_channels {
            return None;
        }
        let added = buffer.frames().checked_mul(self.source_channels.min(2))?;
        let required = self.samples.len().checked_add(added)?;
        if required > self.limit {
            return None;
        }
        let capacity = self.samples.capacity();
        if required > capacity {
            let next = required
                .max(capacity.saturating_add(capacity / 2))
                .min(self.limit);
            self.samples
                .try_reserve_exact(next - self.samples.len())
                .ok()?;
        }
        decode::interleave(buffer, &mut self.samples);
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

    fn begin_stream(
        &self,
        channel: ChannelId,
        path: String,
        looping: bool,
    ) -> Option<StreamDecode> {
        let mut m = self.mixer.lock().ok()?;
        let c = m.channels.get_mut(&channel)?;
        if c.state != State::Initial || c.stream.is_some() {
            return None;
        }
        // A decoder lives as long as its stream: the streaming pool of each player.
        let players = self.shares.load(Ordering::Relaxed) + 1;
        let max = crate::sound_engine::STREAMING_CHANNELS * players;
        if self
            .stream_workers
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |n| {
                (n < max).then(|| n + 1)
            })
            .is_err()
        {
            c.state = State::Stopped;
            return None;
        }
        let pending = Arc::new(());
        let weak = Arc::downgrade(&pending);
        c.stream = Some(StreamState {
            _pending: pending,
            worker: None,
            ended: false,
        });
        Some(StreamDecode::new(
            self.stream_workers.clone(),
            self.mixer.clone(),
            channel,
            weak,
            self.root.clone(),
            path,
            looping,
            self.cache.clone(),
        ))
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
            let (namespace, path) = sound.path();
            let path = format!("assets/{namespace}/{path}");
            if let Some(job) = self.begin_stream(channel, path, looping) {
                // A failed spawn drops the captured job, refusing its channel.
                let _ = std::thread::Builder::new()
                    .name("sound stream decoder".into())
                    .spawn(move || job.run());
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
                            let samples =
                                decode(&job.source, &job.path, DecodeLimits::STATIC, &cache)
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

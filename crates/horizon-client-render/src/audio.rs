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
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
};

mod decode;
mod fx;
mod reverb;
#[cfg(test)]
use decode::CACHE_BYTES;
use decode::{Samples, SoundCache, StreamDecode, StreamState, decode};
use fx::Muffle;

include!("audio/backend.rs");
include!("audio/mix.rs");
include!("audio/output.rs");

/// A live output stream's format and device.
#[derive(Clone, Debug, PartialEq)]
pub struct AudioOutput {
    pub device_name: String,
    pub sample_rate: u32,
    pub channels: u16,
    pub sample_format: String,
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

/// A level sound retained for the network broadcaster, in playback order.
#[derive(Clone, Debug)]
pub struct CapturedSound {
    pub event: String,
    /// A direct SoundEvent's fixed broadcast radius, independent of volume.
    pub fixed_range: Option<f32>,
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

    /// Stop streams held by disabled mods, including handles on their audio workers.
    pub fn stop_disabled_mod_streams(&self, disabled: &std::collections::BTreeSet<String>) {
        let mut pool = self.mod_streams.lock().unwrap_or_else(|e| e.into_inner());
        pool.stop_disabled(disabled, &self.backend.mixer);
        self.has_mod_streams
            .store(!pool.is_empty(), std::sync::atomic::Ordering::Relaxed);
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
                stream_workers: Arc::default(),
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
            // iOS can refuse the sound for a moment (a call, the app not in front yet), and no
            // device change would open the output later.
            reopen: if cfg!(target_os = "ios") && output && !live {
                Reopen::first()
            } else {
                Reopen::default()
            },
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
                stream_workers: self.backend.stream_workers.clone(),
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
        self.reopen_output_with(retrying, Self::open_named)
    }
    #[cfg(feature = "audio")]
    fn reopen_output_with(
        &mut self,
        retrying: bool,
        open: impl FnOnce(Arc<Mutex<Mixer>>, &str) -> Result<OpenedOutput> + Send + 'static,
    ) -> bool {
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
        // Not `set_device`: with no output since the start, it only notes the name.
        match self.change_output(&device, open) {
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
}

/// Dropping the primary output detaches the tap and asks the writer to finish.
/// Callers that need a finalized WAV must wait for the stop reply before exit.
impl Drop for Audio {
    fn drop(&mut self) {
        self.detach_capture(None);
    }
}

include!("audio/playback.rs");

#[cfg(test)]
mod fx_tests;
#[cfg(test)]
mod tests;

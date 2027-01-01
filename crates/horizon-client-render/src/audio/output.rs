// Audio output device enumeration, cpal stream management, and reconnect policy.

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
    /// The output didn't open at the start: the tries a lost one gets.
    #[cfg(feature = "audio")]
    fn first() -> Self {
        Self {
            tries: Self::TRIES,
            ticks: 0,
        }
    }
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
        let Some((samples, rate, channels)) =
            decode(&source, path, DecodeLimits::STATIC, &Mutex::default())
        else {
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

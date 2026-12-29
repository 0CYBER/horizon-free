//! Ogg/Vorbis sound decoding, the stream decoder thread and the static LRU buffer cache.
use super::{
    ChannelId, DecodeLimits, DecodedPcm, Mixer, PcmSamples, ResourceSource, State, attach_at,
};
use std::collections::{BTreeSet, HashMap};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;
use symphonia::core::audio::{AudioBuffer, AudioBufferRef, Signal};

/// Decoded interleaved samples, their rate and channel count (`None`: the file did not load).
pub(super) type Samples = Option<PcmSamples>;

/// Decoded static sounds (`SoundBufferLibrary`'s buffers), dropped least
/// recently used first past `CACHE_BYTES`: kept forever, every sound heard in
/// a session stayed (up to 1.4 GiB of samples, villages playing hundreds).
#[derive(Default)]
pub(super) struct SoundCache {
    pub(super) entries: HashMap<String, (Samples, u64)>,
    pub(super) bytes: usize,
    clock: u64,
    /// The files a warning has named, and whether as a stream: one line in the log however often
    /// a sound is asked for, and a new one after a reload, which starts a new cache.
    pub(super) refused: BTreeSet<(String, bool)>,
}

pub(super) const CACHE_BYTES: usize = 64 << 20;

impl SoundCache {
    pub(super) fn get(&mut self, key: &str) -> Option<Samples> {
        self.clock += 1;
        let entry = self.entries.get_mut(key)?;
        entry.1 = self.clock;
        Some(entry.0.clone())
    }
    pub(super) fn insert(&mut self, key: String, samples: Samples) {
        self.clock += 1;
        self.bytes += Self::size(&samples);
        if let Some((old, _)) = self.entries.insert(key, (samples, self.clock)) {
            self.bytes -= Self::size(&old);
        }
        while self.bytes > CACHE_BYTES && self.entries.len() > 1 {
            let Some(oldest) = self
                .entries
                .iter()
                .min_by_key(|(_, (_, used))| *used)
                .map(|(k, _)| k.clone())
            else {
                break;
            };
            if let Some((gone, _)) = self.entries.remove(&oldest) {
                self.bytes -= Self::size(&gone);
            }
        }
    }
    fn size(samples: &Samples) -> usize {
        samples
            .as_ref()
            .map_or(0, |(s, _, _)| s.len() * std::mem::size_of::<f32>())
    }
}

/// An open Ogg/Vorbis file, read a packet at a time.
struct Track {
    format: Box<dyn symphonia::core::formats::FormatReader>,
    decoder: Box<dyn symphonia::core::codecs::Decoder>,
    id: u32,
    rate: u32,
    source_channels: usize,
}

impl Track {
    fn open(file: Arc<[u8]>) -> Option<Track> {
        use symphonia::core::{
            codecs::DecoderOptions, formats::FormatOptions, io::MediaSourceStream,
            meta::MetadataOptions, probe::Hint,
        };
        let stream =
            MediaSourceStream::new(Box::new(std::io::Cursor::new(file)), Default::default());
        let mut hint = Hint::new();
        hint.with_extension("ogg");
        let format = symphonia::default::get_probe()
            .format(
                &hint,
                stream,
                &FormatOptions::default(),
                &MetadataOptions::default(),
            )
            .ok()?
            .format;
        let track = format.default_track()?;
        let id = track.id;
        let rate = track.codec_params.sample_rate?;
        let source_channels = track.codec_params.channels?.count();
        let decoder = symphonia::default::get_codecs()
            .make(&track.codec_params, &DecoderOptions::default())
            .ok()?;
        (rate != 0 && source_channels != 0).then_some(Track {
            format,
            decoder,
            id,
            rate,
            source_channels,
        })
    }

    /// Hands the next decoded packet to `f`; None at the end of the file.
    fn packet<T>(&mut self, f: impl FnOnce(&AudioBuffer<f32>) -> T) -> Option<T> {
        loop {
            let packet = self.format.next_packet().ok()?;
            if packet.track_id() != self.id {
                continue;
            }
            if let Ok(AudioBufferRef::F32(buffer)) = self.decoder.decode(&packet) {
                return Some(f(&buffer));
            }
        }
    }
}

/// Appends a packet as interleaved mono or stereo.
pub(super) fn interleave(buffer: &AudioBuffer<f32>, out: &mut Vec<f32>) {
    // Vorbis already gives us floats. Write its planar channels straight into the
    // output, without a second interleaved allocation for a multichannel packet.
    match buffer.spec().channels.count() {
        1 => out.extend_from_slice(buffer.chan(0)),
        2 => {
            for (&left, &right) in buffer.chan(0).iter().zip(buffer.chan(1)) {
                out.push(left);
                out.push(right);
            }
        }
        n => {
            // OpenAL direct stereo: keep the existing odd/even downmix.
            let lefts = n.div_ceil(2) as f32;
            let rights = (n / 2) as f32;
            for frame in 0..buffer.frames() {
                let (mut left, mut right) = (0.0, 0.0);
                for ch in 0..n {
                    let sample = buffer.chan(ch)[frame];
                    if ch.is_multiple_of(2) {
                        left += sample;
                    } else {
                        right += sample;
                    }
                }
                out.push(left / lefts);
                out.push(right / rights);
            }
        }
    }
}

/// Say once why a file does not play. Vanilla has no such limits, so a pack or mod that sounds
/// right there would otherwise fall silent here with nothing to go by.
fn warn_refused(cache: &Mutex<SoundCache>, path: &str, streamed: bool, why: &str) {
    if cache
        .lock()
        .is_ok_and(|mut c| c.refused.insert((path.to_owned(), streamed)))
    {
        log::warn!("Horizon: the sound {path} does not play: {why}");
    }
}

/// What the log says of a file that could not be read. Nothing for a missing one: that is the
/// sound list's to report.
pub(super) fn unread(e: &std::io::Error, encoded_bytes: u64, advice: &str) -> Option<String> {
    use std::io::ErrorKind;
    let why = e.to_string();
    match e.kind() {
        ErrorKind::NotFound => None,
        ErrorKind::InvalidData if why.contains("exceeds the size limit") => {
            let most = encoded_bytes >> 20;
            Some(format!("its file is over {most} MiB{advice}"))
        }
        _ => Some(why),
    }
}

pub(super) const STATIC_ADVICE: &str =
    "; mark it `\"stream\": true` in sounds.json, which allows larger and longer sounds";

/// A whole file decoded at once (a static sound).
pub(super) fn decode(
    source: &ResourceSource,
    path: &str,
    limits: DecodeLimits,
    cache: &Mutex<SoundCache>,
) -> Option<(Vec<f32>, u32, u16)> {
    let file = match source.read_limited(path, limits.encoded_bytes) {
        Ok(file) => file,
        Err(e) => {
            if let Some(why) = unread(&e, limits.encoded_bytes, STATIC_ADVICE) {
                warn_refused(cache, path, false, &why);
            }
            return None;
        }
    };
    let mut track = Track::open(file.into())?;
    let mut pcm = DecodedPcm::new(track.rate, track.source_channels, limits)?;
    let mut over = None;
    while let Some(appended) = track.packet(|buffer| match pcm.over_limit(buffer.frames()) {
        Some(why) => {
            over = Some(why);
            None
        }
        None => pcm.append(buffer),
    }) {
        if over.is_some() {
            break;
        }
        appended?;
    }
    if let Some(why) = over {
        warn_refused(cache, path, false, &format!("{why}{STATIC_ADVICE}"));
        return None;
    }
    if pcm.samples.is_empty() {
        return None;
    }
    pcm.samples.shrink_to_fit();
    Some((pcm.samples, pcm.rate, pcm.source_channels.min(2) as u16))
}

/// Largest streamed file, encoded: longer pack music than any prepared track (~11 MiB).
pub(super) const STREAM_ENCODED_BYTES: u64 = 24 << 20;
/// Highest streamed sample rate: it sizes the window, and a pack's header can claim any.
const STREAM_MAX_RATE: u32 = 192_000;
/// Seconds a stream's window holds (vanilla queues four one-second buffers).
pub(super) const WINDOW_SECONDS: usize = 4;
/// Samples of the longest Vorbis packet (8192 frames, stereo).
const PACKET_SAMPLES: usize = 8192 * 2;

/// What a channel keeps of its stream. Dropping it (stop, destroy) ends the decoder thread.
pub(super) struct StreamState {
    pub(super) _pending: Arc<()>,
    pub(super) worker: Option<std::thread::Thread>,
    /// The track is over and all of it is in the window: the mixer may play it out.
    pub(super) ended: bool,
}

impl Drop for StreamState {
    fn drop(&mut self) {
        // It can only look again once the mixer lock this runs under is released.
        if let Some(worker) = &self.worker {
            worker.unpark();
        }
    }
}

/// What the decoder thread does after a `step`.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Step {
    Again,
    Park(Duration),
    Exit,
}

/// The file being streamed and what of it is decoded but not yet in the window.
struct Reader {
    file: Arc<[u8]>,
    track: Track,
    pending: Vec<f32>,
    ended: bool,
}

impl Reader {
    /// Decode until `pending` holds `want` samples or the track is over, rewinding a
    /// looping one so the window never sees the seam.
    fn fill(&mut self, want: usize, looping: bool, cancelled: impl Fn() -> bool) {
        // Guards a file with no samples: rewinding it forever would spin.
        let mut rewound = false;
        while self.pending.len() < want && !cancelled() {
            if !self.ended {
                let (rate, channels, pending) = (
                    self.track.rate,
                    self.track.source_channels,
                    &mut self.pending,
                );
                let read = self.track.packet(|buffer| {
                    let spec = buffer.spec();
                    let same = spec.rate == rate && spec.channels.count() == channels;
                    if same {
                        interleave(buffer, pending);
                    }
                    same.then_some(buffer.frames())
                });
                match read {
                    Some(Some(frames)) => {
                        rewound &= frames == 0;
                        continue;
                    }
                    _ => self.ended = true,
                }
            }
            if !looping || rewound {
                break;
            }
            let Some(track) = Track::open(self.file.clone()) else {
                break;
            };
            self.track = track;
            self.ended = false;
            rewound = true;
        }
    }
}

/// A stream's decoder. Holds a worker slot until dropped, even after its channel is
/// cancelled. Dropping an unattached one (bad file, thread launch failure) stops its channel.
pub(super) struct StreamDecode {
    pub(super) workers: Arc<AtomicUsize>,
    pub(super) mixer: Arc<Mutex<Mixer>>,
    pub(super) channel: ChannelId,
    pub(super) pending: Weak<()>,
    pub(super) source: ResourceSource,
    pub(super) path: String,
    pub(super) looping: bool,
    cache: Arc<Mutex<SoundCache>>,
    reader: Option<Reader>,
    attached: bool,
}

impl StreamDecode {
    pub(super) fn new(
        workers: Arc<AtomicUsize>,
        mixer: Arc<Mutex<Mixer>>,
        channel: ChannelId,
        pending: Weak<()>,
        source: ResourceSource,
        path: String,
        looping: bool,
        cache: Arc<Mutex<SoundCache>>,
    ) -> Self {
        Self {
            workers,
            mixer,
            channel,
            pending,
            source,
            path,
            looping,
            cache,
            reader: None,
            attached: false,
        }
    }

    /// Names the file as refused, once per file and way of playing (see `SoundCache::refused`).
    fn refuse(&self, why: &str) {
        warn_refused(&self.cache, &self.path, true, why);
    }

    pub(super) fn run(mut self) {
        loop {
            match self.step() {
                Step::Again => {}
                Step::Park(timeout) => std::thread::park_timeout(timeout),
                Step::Exit => break,
            }
        }
    }

    pub(super) fn cancelled(&self) -> bool {
        self.pending.strong_count() == 0
    }

    /// One round: move decoded samples into the window, or decode more of them.
    pub(super) fn step(&mut self) -> Step {
        if self.cancelled() {
            return Step::Exit;
        }
        if self.attached {
            self.refill()
        } else {
            self.begin()
        }
    }

    /// Fill the first window and attach it.
    fn begin(&mut self) -> Step {
        let file = match self.source.read_limited(&self.path, STREAM_ENCODED_BYTES) {
            Ok(file) => Arc::<[u8]>::from(file),
            Err(e) => {
                if let Some(why) = unread(&e, STREAM_ENCODED_BYTES, "") {
                    self.refuse(&why);
                }
                return Step::Exit;
            }
        };
        let Some(track) = Track::open(file.clone()) else {
            return Step::Exit;
        };
        let rate = track.rate;
        if rate > STREAM_MAX_RATE {
            self.refuse(&format!(
                "its sample rate is {rate} Hz, over the {STREAM_MAX_RATE} Hz most for a stream"
            ));
            return Step::Exit;
        }
        let channels = track.source_channels.min(2);
        let window = rate as usize * WINDOW_SECONDS * channels;
        let looping = self.looping
            || self
                .mixer
                .lock()
                .is_ok_and(|m| m.channels.get(&self.channel).is_some_and(|c| c.looping));
        let mut reader = Reader {
            file,
            track,
            pending: Vec::with_capacity(window + PACKET_SAMPLES),
            ended: false,
        };
        let pending = self.pending.clone();
        reader.fill(window, looping, || pending.strong_count() == 0);
        if self.cancelled() || reader.pending.is_empty() {
            return Step::Exit;
        }
        let mut samples = Vec::with_capacity(window);
        let moved = reader.pending.len().min(window);
        samples.extend(reader.pending.drain(..moved));
        if let Ok(mut m) = self.mixer.lock()
            && let Some(c) = m.channels.get_mut(&self.channel)
            && let Some(stream) = &mut c.stream
        {
            stream.ended = reader.ended && reader.pending.is_empty();
        }
        let samples = Some((Arc::new(samples), rate, channels as u16));
        attach_at(&self.mixer, self.channel, samples, self.looping, 0);
        self.attached = true;
        self.reader = Some(reader);
        Step::Again
    }

    /// Drop the played frames and top the window up, under the lock and without allocating.
    fn refill(&mut self) -> Step {
        let Some(reader) = &mut self.reader else {
            return Step::Exit;
        };
        let (moved, free, looping, park) = {
            let Ok(mut m) = self.mixer.lock() else {
                return Step::Exit;
            };
            let Some(c) = m.channels.get_mut(&self.channel) else {
                return Step::Exit;
            };
            if c.state == State::Stopped {
                return Step::Exit;
            }
            let (Some(stream), Some((samples, rate, channels))) = (&mut c.stream, &mut c.samples)
            else {
                return Step::Exit;
            };
            // A live channel's window has no other holder (`Released` takes it when stopped).
            let Some(samples) = Arc::get_mut(samples) else {
                return Step::Exit;
            };
            let channels = usize::from(*channels);
            if stream.worker.is_none() {
                stream.worker = Some(std::thread::current());
            }
            // The frame at `position` stays: interpolation reads it.
            let played = (c.position as usize).min(samples.len() / channels);
            samples.drain(..played * channels);
            c.position -= played as f64;
            let window = *rate as usize * WINDOW_SECONDS * channels;
            let room = window.saturating_sub(samples.len());
            let moved = reader.pending.len().min(room) / channels * channels;
            samples.extend_from_slice(&reader.pending[..moved]);
            let looping = c.looping;
            stream.ended = reader.ended && !looping && reader.pending.len() == moved;
            let buffered = (samples.len() / channels) as f32 / *rate as f32;
            // An eighth of what is left, so two to four wakes a second on a full window.
            let park = (buffered / c.pitch.max(1.0) / 8.0).clamp(0.05, 0.5);
            (moved, room - moved, looping, Duration::from_secs_f32(park))
        };
        reader.pending.drain(..moved);
        // `set_looping` turned on after the end rewinds here.
        if free == 0 || !reader.pending.is_empty() || (reader.ended && !looping) {
            return Step::Park(park);
        }
        let pending = self.pending.clone();
        reader.fill(free, looping, || pending.strong_count() == 0);
        // Again appends what came, or tells the mixer the track is over.
        if !reader.pending.is_empty() || (reader.ended && !looping) {
            Step::Again
        } else {
            Step::Park(park)
        }
    }
}

impl Drop for StreamDecode {
    fn drop(&mut self) {
        // Still the channel's decoder: a file that never loaded stops it, and a dead
        // thread lets the window play out instead of underrunning forever.
        if !self.cancelled() {
            if !self.attached {
                attach_at(&self.mixer, self.channel, None, false, 0);
            } else if let Ok(mut m) = self.mixer.lock()
                && let Some(c) = m.channels.get_mut(&self.channel)
                && let Some(stream) = &mut c.stream
            {
                stream.ended = true;
            }
        }
        self.workers.fetch_sub(1, Ordering::Relaxed);
    }
}

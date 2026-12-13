//! Explicit capture of Horizon's own final output mix to a WAV file, for the
//! control socket's `audio record` commands: the callback hands finished f32
//! frames to a bounded ring (no file I/O, no allocation, no blocking), a
//! writer thread turns them into 32-bit float WAV, and a writer that falls
//! behind fails the capture instead of dropping or corrupting audio.
use std::fs::File;
use std::io::{Seek, SeekFrom, Write};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

/// The most audio data a 44-byte RIFF header can size: the RIFF chunk size
/// (`36 + data`) must fit a `u32`, which is the tighter of the two fields.
pub const MAX_DATA_BYTES: u64 = u32::MAX as u64 - 36;
/// The writer fell behind its ring (`Producer::push` overflow).
const ERR_OVERFLOW: u8 = 1;
/// A failure with a detailed reason kept in [`Producer::error`].
const ERR_OTHER: u8 = 2;
/// The overflow reason, reported from the lock-free kind when no detailed
/// string was kept.
const OVERFLOW_MESSAGE: &str = "audio capture overflowed: the WAV writer fell behind";

/// Seconds of finished mix the ring holds before the writer is behind.
const RING_SECONDS: u64 = 2;
/// The smallest ring, in frames, whatever the output rate.
const RING_MIN_FRAMES: u64 = 8192;

/// One capture's outcome, as its writer thread reports it.
#[derive(Clone, Debug, PartialEq)]
pub struct WriterOutcome {
    pub frames_written: u64,
    pub bytes_written: u64,
    pub error: Option<String>,
}

/// The bounded handoff between the output callback and the writer thread:
/// a preallocated sample ring with monotonic read/write counters. The
/// producer never waits: a full ring fails the capture (see
/// [`Producer::fail`]) and the callback stops feeding it, so the audio
/// plays on untouched while the writer drains what it has and finalizes.
pub struct Producer {
    // Sample slots hold f32 bits, so the callback writes through `&self`
    // with no lock and no unsafe code; relaxed is enough under the
    // head/tail counters' acquire/release pairing.
    buf: Vec<AtomicU32>,
    mask: usize,
    channels: u16,
    sample_rate: u32,
    head: AtomicU64,
    tail: AtomicU64,
    frames_pushed: AtomicU64,
    /// Frames the writer thread has actually written to the file.
    frames_written: AtomicU64,
    closed: AtomicBool,
    failed: AtomicBool,
    finished: AtomicBool,
    /// Which failure happened first, claimed lock-free so the output
    /// callback never blocks on `error`.
    error_kind: AtomicU8,
    error: Mutex<Option<String>>,
}

impl Producer {
    /// A ring holding `capacity_frames` frames (rounded up to a power of two).
    pub fn new(sample_rate: u32, channels: u16, capacity_frames: u64) -> Self {
        let samples = (capacity_frames.max(1) * u64::from(channels.max(1)))
            .next_power_of_two()
            .max(2);
        Self {
            mask: (samples - 1) as usize,
            buf: (0..samples).map(|_| AtomicU32::new(0)).collect(),
            channels: channels.max(1),
            sample_rate,
            head: AtomicU64::new(0),
            tail: AtomicU64::new(0),
            frames_pushed: AtomicU64::new(0),
            frames_written: AtomicU64::new(0),
            closed: AtomicBool::new(false),
            failed: AtomicBool::new(false),
            finished: AtomicBool::new(false),
            error_kind: AtomicU8::new(0),
            error: Mutex::new(None),
        }
    }
    /// The ring for an output of `channels` at `sample_rate`: a few seconds.
    pub fn for_output(sample_rate: u32, channels: u16) -> Self {
        let frames = (u64::from(sample_rate) * RING_SECONDS).max(RING_MIN_FRAMES);
        Self::new(sample_rate, channels, frames)
    }
    pub fn sample_rate(&self) -> u32 {
        self.sample_rate
    }
    pub fn channels(&self) -> u16 {
        self.channels
    }
    pub fn is_failed(&self) -> bool {
        self.failed.load(Ordering::Acquire)
    }
    /// Whether the writer thread has finalized the file and will write no more.
    pub fn is_finished(&self) -> bool {
        self.finished.load(Ordering::Acquire)
    }
    pub fn frames_pushed(&self) -> u64 {
        self.frames_pushed.load(Ordering::Relaxed)
    }
    /// Frames the writer thread has written to the file so far.
    pub fn frames_written(&self) -> u64 {
        self.frames_written.load(Ordering::Acquire)
    }
    pub fn error(&self) -> Option<String> {
        let detailed = match self.error.lock() {
            Ok(error) => error.clone(),
            Err(poisoned) => poisoned.into_inner().clone(),
        };
        detailed.or_else(|| match self.error_kind.load(Ordering::Acquire) {
            ERR_OVERFLOW => Some(OVERFLOW_MESSAGE.to_owned()),
            ERR_OTHER => Some("audio capture failed".to_owned()),
            _ => None,
        })
    }
    /// Claims the failure kind lock-free (the first failure wins), so
    /// reporting one never blocks the real-time output callback.
    fn fail_kind(&self, kind: u8, reason: Option<String>) {
        let won = self
            .error_kind
            .compare_exchange(0, kind, Ordering::AcqRel, Ordering::Acquire)
            .is_ok();
        self.failed.store(true, Ordering::Release);
        // Only the failure that claimed the kind keeps its detailed reason,
        // and only when the mutex is free, without waiting for it: the kind
        // above still reports a failure when it is not.
        if won
            && let Some(reason) = reason
            && let Ok(mut error) = self.error.try_lock()
            && error.is_none()
        {
            *error = Some(reason);
        }
    }
    /// Fails the capture with `reason` (the first reason wins): the callback
    /// stops feeding the ring and the writer finalizes what it already has.
    /// Never blocks: a contended error mutex keeps only the failure kind.
    pub fn fail(&self, reason: impl Into<String>) {
        self.fail_kind(ERR_OTHER, Some(reason.into()));
    }
    /// Fails the capture as overflowed, with no lock taken at all.
    #[cfg_attr(not(any(feature = "audio", test)), allow(dead_code))]
    fn fail_overflow(&self) {
        self.fail_kind(ERR_OVERFLOW, None);
    }
    /// No more frames are coming; the writer drains the ring and finalizes.
    pub fn close(&self) {
        self.closed.store(true, Ordering::Release);
    }
    /// Hands one finished output buffer (whole frames) to the writer.
    /// False when the capture has ended: closed, failed, or the ring cannot
    /// hold it (which fails the capture as overflowed, never drops silently).
    #[cfg_attr(not(any(feature = "audio", test)), allow(dead_code))]
    pub fn push(&self, samples: &[f32]) -> bool {
        if samples.is_empty() {
            return true;
        }
        if self.closed.load(Ordering::Acquire) || self.is_failed() || self.is_finished() {
            return false;
        }
        let tail = self.tail.load(Ordering::Relaxed);
        let head = self.head.load(Ordering::Acquire);
        let capacity = (self.mask + 1) as u64;
        if samples.len() as u64 > capacity - (tail - head) {
            self.fail_overflow();
            return false;
        }
        let mut at = tail as usize & self.mask;
        let mut rest = samples;
        while !rest.is_empty() {
            let n = rest.len().min(self.mask + 1 - at);
            for (slot, sample) in self.buf[at..at + n].iter().zip(&rest[..n]) {
                slot.store(sample.to_bits(), Ordering::Relaxed);
            }
            at = (at + n) & self.mask;
            rest = &rest[n..];
        }
        // Publish the count before making the samples available to the writer.
        self.frames_pushed.fetch_add(
            samples.len() as u64 / u64::from(self.channels),
            Ordering::Relaxed,
        );
        self.tail
            .store(tail + samples.len() as u64, Ordering::Release);
        true
    }
    /// Copies up to `out.len()` queued samples (a whole number of frames)
    /// into `out`; how many it copied.
    fn drain(&self, out: &mut [f32]) -> usize {
        let head = self.head.load(Ordering::Relaxed);
        let tail = self.tail.load(Ordering::Acquire);
        let channels = u64::from(self.channels);
        let queued = ((tail - head) / channels * channels) as usize;
        let n = queued.min(out.len());
        if n == 0 {
            return 0;
        }
        let mut at = head as usize & self.mask;
        let mut done = 0;
        while done < n {
            let take = (n - done).min(self.mask + 1 - at);
            for (sample, slot) in out[done..done + take]
                .iter_mut()
                .zip(&self.buf[at..at + take])
            {
                *sample = f32::from_bits(slot.load(Ordering::Relaxed));
            }
            at = (at + take) & self.mask;
            done += take;
        }
        self.head.store(head + n as u64, Ordering::Release);
        n
    }
    fn stopping(&self) -> bool {
        self.closed.load(Ordering::Acquire) || self.is_failed()
    }
}

/// The 44-byte RIFF header of a 32-bit float WAV holding `data_bytes` of audio
/// (clamped to [`MAX_DATA_BYTES`], the most the two `u32` sizes can hold).
pub fn wav_header(sample_rate: u32, channels: u16, data_bytes: u64) -> [u8; 44] {
    let channels = u32::from(channels.max(1));
    let block_align = channels * 4;
    let data_bytes = data_bytes.min(MAX_DATA_BYTES);
    let mut h = [0u8; 44];
    h[0..4].copy_from_slice(b"RIFF");
    h[4..8].copy_from_slice(&((36 + data_bytes) as u32).to_le_bytes());
    h[8..12].copy_from_slice(b"WAVE");
    h[12..16].copy_from_slice(b"fmt ");
    h[16..20].copy_from_slice(&16u32.to_le_bytes());
    h[20..22].copy_from_slice(&3u16.to_le_bytes()); // IEEE float
    h[22..24].copy_from_slice(&(channels as u16).to_le_bytes());
    h[24..28].copy_from_slice(&sample_rate.to_le_bytes());
    h[28..32].copy_from_slice(&(sample_rate * block_align).to_le_bytes());
    h[32..34].copy_from_slice(&(block_align as u16).to_le_bytes());
    h[34..36].copy_from_slice(&32u16.to_le_bytes());
    h[36..40].copy_from_slice(b"data");
    h[40..44].copy_from_slice(&(data_bytes as u32).to_le_bytes());
    h
}

/// Encodes `samples` as little-endian float bytes into `out` (cleared first).
pub fn encode_le(samples: &[f32], out: &mut Vec<u8>) {
    out.clear();
    out.reserve_exact(samples.len() * 4);
    for s in samples {
        out.extend_from_slice(&s.to_le_bytes());
    }
}

/// Starts the writer thread draining `producer` into `file` (whose WAV header
/// the caller has already written as a placeholder). It finalizes the RIFF
/// and data sizes with what it wrote, on close, failure, or its own error.
pub fn spawn_writer(
    file: File,
    producer: Arc<Producer>,
) -> std::io::Result<std::thread::JoinHandle<WriterOutcome>> {
    std::thread::Builder::new()
        .name("audio-capture".into())
        .spawn(move || write_capture(file, &producer, MAX_DATA_BYTES))
}

/// How writing one drained chunk can fail.
enum ChunkFail {
    /// The chunk would pass the RIFF size limit.
    Limit,
    Io(String),
}

/// Writes one drained chunk up to `max_data_bytes`: when the chunk would
/// pass the limit, only the whole frames that fit are written and the
/// capture fails there, instead of writing a header whose `u32` sizes
/// cannot hold what followed them. On a write the producer's written
/// counter (what a running snapshot reports) advances.
fn write_chunk(
    file: &mut impl Write,
    producer: &Producer,
    samples: &[f32],
    bytes: &mut Vec<u8>,
    data_bytes: &mut u64,
    max_data_bytes: u64,
) -> Result<(), ChunkFail> {
    let channels = usize::from(producer.channels());
    let frame_bytes = channels as u64 * 4;
    let fits = ((max_data_bytes - *data_bytes) / frame_bytes) as usize * channels;
    let kept = fits.min(samples.len());
    let truncated = kept < samples.len();
    let samples = &samples[..kept];
    encode_le(samples, bytes);
    if !samples.is_empty() {
        file.write_all(bytes)
            .map_err(|e| ChunkFail::Io(format!("audio capture writer failed: {e}")))?;
        *data_bytes += bytes.len() as u64;
        producer
            .frames_written
            .fetch_add(samples.len() as u64 / channels as u64, Ordering::Release);
    }
    if truncated {
        producer.fail(format!(
            "audio capture reached the RIFF size limit ({max_data_bytes} data bytes); \
             stopping before the WAV header would overflow"
        ));
        return Err(ChunkFail::Limit);
    }
    Ok(())
}

trait WavTarget: Write + Seek {
    fn truncate(&mut self, len: u64) -> std::io::Result<()>;
}
impl WavTarget for File {
    fn truncate(&mut self, len: u64) -> std::io::Result<()> {
        self.set_len(len)
    }
}

fn write_capture(
    mut file: impl WavTarget,
    producer: &Producer,
    max_data_bytes: u64,
) -> WriterOutcome {
    let channels = usize::from(producer.channels());
    let mut samples = vec![0.0f32; 4096 * channels];
    let mut bytes = Vec::with_capacity(samples.len() * 4);
    let mut data_bytes = 0;
    let mut write_error = None;
    loop {
        // Read the stop flag first: a clean close publishes the final tail
        // before setting the flag. Still drain all the remaining buffers.
        let stopping = producer.stopping();
        let n = producer.drain(&mut samples);
        if n == 0 {
            if stopping {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
            continue;
        }
        match write_chunk(
            &mut file,
            producer,
            &samples[..n],
            &mut bytes,
            &mut data_bytes,
            max_data_bytes,
        ) {
            Ok(()) => {}
            Err(ChunkFail::Limit) => break,
            Err(ChunkFail::Io(reason)) => {
                producer.fail(reason.clone());
                write_error = Some(reason);
                break;
            }
        }
    }
    // write_all may have written a prefix of its last chunk before failing.
    // Keep only confirmed complete chunks and always try to seal the header.
    let salvage = if write_error.is_some() {
        file.truncate(44 + data_bytes).err()
    } else {
        None
    };
    let finalize = file
        .seek(SeekFrom::Start(0))
        .and_then(|_| {
            file.write_all(&wav_header(
                producer.sample_rate(),
                producer.channels(),
                data_bytes,
            ))
        })
        .and_then(|_| file.flush());
    let mut error = write_error.or_else(|| producer.error());
    for (operation, failure) in [
        ("truncate the partial WAV chunk", salvage),
        ("finalize the WAV header", finalize.err()),
    ] {
        if let Some(failure) = failure {
            let message = format!("audio capture could not {operation}: {failure}");
            if let Some(primary) = &mut error {
                primary.push_str("; ");
                primary.push_str(&message);
            } else {
                error = Some(message);
            }
        }
    }
    producer.finished.store(true, Ordering::Release);
    WriterOutcome {
        frames_written: producer.frames_written(),
        bytes_written: data_bytes,
        error,
    }
}

/// Creates a new take and reserves its header, without modifying an existing path.
fn create_wav(path: &Path, sample_rate: u32, channels: u16) -> std::io::Result<File> {
    let mut file = File::create_new(path)?;
    file.write_all(&wav_header(sample_rate, channels, 0))?;
    Ok(file)
}

/// A session owns file setup and writer finalization; the mixer only holds the tap.
#[derive(Default)]
pub(super) struct Recorder {
    session: Option<Session>,
    last: Option<CaptureSnapshot>,
}

type StopReply = Box<dyn FnOnce(CaptureSnapshot) + Send>;

struct Session {
    producer: Arc<Producer>,
    writer: Option<std::thread::JoinHandle<WriterOutcome>>,
    path: String,
    started_stream_frame: u64,
    started_unix_ms: i64,
    started_tick: u64,
    closing: bool,
    reply: Option<StopReply>,
}
/// What a capture holds or held, for `audio status` and `audio record status`:
/// timing counts a video alignment can use (`started_stream_frame` against
/// `ended_stream_frame`, the output frame counter, `started_unix_ms`, the
/// game `started_tick`) beside the format and how far the writer got.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct CaptureSnapshot {
    pub active: bool,
    pub failed: bool,
    pub error: Option<String>,
    pub path: Option<String>,
    pub sample_rate: Option<u32>,
    pub channels: Option<u16>,
    /// Frames the writer thread has actually written to the file.
    pub frames_written: u64,
    pub frames_pushed: u64,
    pub bytes_written: u64,
    pub started_stream_frame: Option<u64>,
    /// Exclusive end of the accepted input, which can outlast the written WAV prefix on error.
    pub ended_stream_frame: Option<u64>,
    /// No more samples are being accepted; the file is still being finalized.
    pub finalizing: bool,
    pub started_unix_ms: Option<i64>,
    pub started_tick: Option<u64>,
    pub duration_seconds: Option<f64>,
}
impl Session {
    fn snapshot(&self, outcome: Option<&WriterOutcome>) -> CaptureSnapshot {
        // The writer publishes its count with Release after acquiring the
        // producer's tail, which was published after frames_pushed.
        let frames_written =
            outcome.map_or_else(|| self.producer.frames_written(), |o| o.frames_written);
        let frames_pushed = self.producer.frames_pushed();
        let error = outcome
            .and_then(|o| o.error.clone())
            .or_else(|| self.producer.error());
        let rate = self.producer.sample_rate();
        let stopped = self.closing || outcome.is_some() || self.producer.is_failed();
        CaptureSnapshot {
            active: !stopped,
            finalizing: stopped && outcome.is_none(),
            failed: error.is_some() || self.producer.is_failed(),
            error,
            path: Some(self.path.clone()),
            sample_rate: Some(rate),
            channels: Some(self.producer.channels()),
            frames_written,
            frames_pushed,
            bytes_written: outcome.map_or(
                frames_written * u64::from(self.producer.channels()) * 4,
                |o| o.bytes_written,
            ),
            started_stream_frame: Some(self.started_stream_frame),
            // Until the first rejected buffer, accepted frames are contiguous.
            // Later callbacks can never add frames to a failed/closed producer.
            ended_stream_frame: (stopped && outcome.is_some())
                .then(|| self.started_stream_frame + frames_pushed),
            started_unix_ms: Some(self.started_unix_ms),
            started_tick: Some(self.started_tick),
            duration_seconds: (rate > 0).then(|| frames_written as f64 / f64::from(rate)),
        }
    }
}

impl Recorder {
    pub(super) fn start(
        &mut self,
        path: &Path,
        tick: u64,
        output: &super::AudioOutput,
        install: impl FnOnce(Arc<Producer>) -> Result<u64, &'static str>,
    ) -> Result<CaptureSnapshot, String> {
        if let Some(s) = &self.session {
            return Err(format!(
                "an audio capture is already in progress: {}",
                s.path
            ));
        }
        let file = create_wav(path, output.sample_rate, output.channels)
            .map_err(|e| format!("could not create audio capture {}: {e}", path.display()))?;
        let producer = Arc::new(Producer::for_output(output.sample_rate, output.channels));
        let writer = spawn_writer(file, producer.clone()).map_err(|e| {
            format!(
                "could not start the audio capture writer for {}: {e}",
                path.display()
            )
        })?;
        let started_stream_frame = install(producer.clone()).inspect_err(|_| producer.close())?;
        let session = Session {
            producer,
            writer: Some(writer),
            path: path.display().to_string(),
            started_stream_frame,
            started_unix_ms: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_millis() as i64),
            started_tick: tick,
            closing: false,
            reply: None,
        };
        let snapshot = session.snapshot(None);
        self.session = Some(session);
        Ok(snapshot)
    }

    pub(super) fn stop(&mut self, reply: StopReply) -> Result<(), &'static str> {
        let Some(s) = self.session.as_mut() else {
            let last = self
                .last
                .as_ref()
                .filter(|s| s.failed)
                .ok_or("no active audio capture")?;
            reply(last.clone());
            return Ok(());
        };
        if s.reply.is_some() {
            return Err("an audio capture stop is already in progress");
        }
        s.reply = Some(reply);
        Ok(())
    }

    pub(super) fn close(&mut self, reason: Option<&str>) {
        if let Some(s) = &mut self.session
            && !s.closing
        {
            s.closing = true;
            if let Some(reason) = reason {
                s.producer.fail(reason);
            }
            s.producer.close();
        }
    }

    pub(super) fn writer_finished(&self) -> bool {
        self.session
            .as_ref()
            .is_some_and(|s| s.writer.as_ref().is_some_and(|w| w.is_finished()))
    }

    pub(super) fn collect(&mut self) {
        let Some(mut s) = self
            .session
            .take_if(|s| s.writer.as_ref().is_some_and(|w| w.is_finished()))
        else {
            return;
        };
        let outcome = match s.writer.take().expect("finished writer").join() {
            Ok(outcome) => outcome,
            Err(_) => WriterOutcome {
                frames_written: s.producer.frames_written(),
                bytes_written: s.producer.frames_written() * u64::from(s.producer.channels()) * 4,
                error: Some("the audio capture writer thread ended early".into()),
            },
        };
        // A completed worker cannot block the game thread. Use its final counts.
        let snapshot = s.snapshot(Some(&outcome));
        if let Some(reply) = s.reply {
            reply(snapshot.clone());
        }
        self.last = Some(snapshot);
    }

    pub(super) fn snapshot(&self) -> CaptureSnapshot {
        self.session
            .as_ref()
            .map(|s| s.snapshot(None))
            .or_else(|| self.last.clone())
            .unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wav_header_and_encoding_are_float_le_with_patched_sizes() {
        // 3 stereo frames: -1, 0, 0.5, 1, -0.25, 2 (independent expectations).
        let samples = [-1.0f32, 0.0, 0.5, 1.0, -0.25, 2.0];
        let mut bytes = Vec::new();
        encode_le(&samples, &mut bytes);
        let expected: Vec<u8> = samples.iter().flat_map(|s| s.to_le_bytes()).collect();
        assert_eq!(bytes, expected);
        let h = wav_header(48_000, 2, bytes.len() as u64);
        assert_eq!(&h[0..4], b"RIFF");
        assert_eq!(u32::from_le_bytes(h[4..8].try_into().unwrap()), 36 + 24);
        assert_eq!(&h[8..12], b"WAVE");
        assert_eq!(&h[12..16], b"fmt ");
        assert_eq!(u32::from_le_bytes(h[16..20].try_into().unwrap()), 16);
        assert_eq!(
            u16::from_le_bytes(h[20..22].try_into().unwrap()),
            3,
            "IEEE float"
        );
        assert_eq!(u16::from_le_bytes(h[22..24].try_into().unwrap()), 2);
        assert_eq!(u32::from_le_bytes(h[24..28].try_into().unwrap()), 48_000);
        assert_eq!(
            u32::from_le_bytes(h[28..32].try_into().unwrap()),
            48_000 * 8
        );
        assert_eq!(u16::from_le_bytes(h[32..34].try_into().unwrap()), 8);
        assert_eq!(u16::from_le_bytes(h[34..36].try_into().unwrap()), 32);
        assert_eq!(&h[36..40], b"data");
        assert_eq!(u32::from_le_bytes(h[40..44].try_into().unwrap()), 24);
    }

    #[test]
    fn a_full_ring_fails_the_capture_instead_of_dropping() {
        // 4 frames of stereo; no writer drains it.
        let p = Producer::new(48_000, 2, 4);
        assert!(p.push(&[1.0, 2.0, 3.0, 4.0]));
        assert!(
            p.push(&[5.0, 6.0, 7.0, 8.0]),
            "the ring holds 4 frames exactly"
        );
        assert!(!p.push(&[9.0, 10.0]), "a 5th frame overflows");
        assert!(p.is_failed());
        assert!(p.error().unwrap().contains("overflowed"), "{:?}", p.error());
        assert!(!p.push(&[9.0, 10.0]), "a failed capture takes no more");
        assert_eq!(p.frames_pushed(), 4);
    }

    #[test]
    fn the_writer_finalizes_what_was_pushed_then_reports_done() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("take.wav");
        let producer = Arc::new(Producer::for_output(48_000, 2));
        let file = create_wav(&path, 48_000, 2).unwrap();
        let writer = spawn_writer(file, producer.clone()).unwrap();
        let frames = [0.25f32, -0.5, 0.75, -1.0, 0.0, 0.125];
        assert!(producer.push(&frames[..4]));
        assert!(producer.push(&frames[4..]));
        producer.close();
        let outcome = writer.join().unwrap();
        assert_eq!(outcome.error, None);
        assert_eq!(outcome.frames_written, 3);
        assert_eq!(outcome.bytes_written, 24);
        let on_disk = std::fs::read(&path).unwrap();
        assert_eq!(on_disk.len(), 44 + 24);
        assert_eq!(&on_disk[0..4], b"RIFF");
        assert_eq!(
            u32::from_le_bytes(on_disk[4..8].try_into().unwrap()),
            36 + 24
        );
        assert_eq!(u32::from_le_bytes(on_disk[40..44].try_into().unwrap()), 24);
        let expected: Vec<u8> = frames.iter().flat_map(|s| s.to_le_bytes()).collect();
        assert_eq!(&on_disk[44..], expected.as_slice());
        assert!(producer.is_finished());
    }

    #[test]
    fn a_failed_capture_still_finalizes_the_frames_it_wrote() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("overflow.wav");
        let producer = Arc::new(Producer::new(44_100, 1, 4));
        let file = create_wav(&path, 44_100, 1).unwrap();
        let writer = spawn_writer(file, producer.clone()).unwrap();
        assert!(producer.push(&[1.0, 2.0, 3.0, 4.0]));
        // Overflow without waiting for the writer: it may have drained some,
        // so only the failure and a valid, sized header are pinned.
        producer.fail("audio capture overflowed: the WAV writer fell behind");
        let outcome = writer.join().unwrap();
        assert!(outcome.error.unwrap().contains("overflowed"));
        let on_disk = std::fs::read(&path).unwrap();
        assert_eq!(on_disk.len() as u64, 44 + outcome.bytes_written);
        assert_eq!(
            u32::from_le_bytes(on_disk[40..44].try_into().unwrap()) as u64,
            outcome.bytes_written
        );
        assert_eq!(outcome.frames_written * 4, outcome.bytes_written);
    }

    #[test]
    fn an_overflow_is_reported_without_blocking_on_the_error_mutex() {
        // 4 frames of stereo; no writer drains it.
        let p = Producer::new(48_000, 2, 4);
        assert!(p.push(&[1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0, 8.0]));
        // Hold the detailed-error mutex: the overflowing push (the output
        // callback's path) must fail the capture, not wait for it.
        let held = p.error.lock().unwrap();
        assert!(!p.push(&[9.0, 10.0]));
        assert!(p.is_failed());
        drop(held);
        assert!(p.error().unwrap().contains("overflowed"), "{:?}", p.error());
    }

    #[test]
    fn only_the_first_failure_stores_its_reason() {
        let p = Producer::new(48_000, 2, 4);
        p.fail("first detailed");
        p.fail("second detailed");
        assert_eq!(p.error().as_deref(), Some("first detailed"));
        // An overflow that wins the kind keeps its own report: a later
        // detailed failure must not take its place.
        let p = Producer::new(48_000, 2, 4);
        assert!(p.push(&[1.0; 8]));
        assert!(!p.push(&[9.0, 10.0]), "a 5th frame overflows");
        p.fail("later detailed");
        let error = p.error().unwrap();
        assert!(error.contains("overflowed"), "{error}");
        assert!(!error.contains("later detailed"), "{error}");
    }

    #[test]
    fn a_failed_create_leaves_the_pre_existing_path_alone() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("take.wav");
        // A directory where the file should go: creating it fails without
        // any permission games (which root would not notice).
        std::fs::create_dir(&path).unwrap();
        assert!(create_wav(&path, 48_000, 2).is_err());
        assert!(path.is_dir(), "the pre-existing path must survive");
    }

    #[test]
    fn an_existing_take_is_never_truncated() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("take.wav");
        std::fs::write(&path, b"previous take").unwrap();
        assert_eq!(
            create_wav(&path, 48_000, 2).unwrap_err().kind(),
            std::io::ErrorKind::AlreadyExists
        );
        assert_eq!(std::fs::read(&path).unwrap(), b"previous take");
    }

    #[test]
    fn a_late_partial_write_salvages_the_complete_wav_prefix() {
        struct Limited {
            bytes: std::io::Cursor<Vec<u8>>,
            limit: usize,
        }
        impl Write for Limited {
            fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
                let left = self.limit.saturating_sub(self.bytes.position() as usize);
                if left == 0 {
                    return Err(std::io::Error::other("test disk full"));
                }
                self.bytes.write(&bytes[..bytes.len().min(left)])
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        impl Seek for Limited {
            fn seek(&mut self, from: SeekFrom) -> std::io::Result<u64> {
                self.bytes.seek(from)
            }
        }
        impl WavTarget for &mut Limited {
            fn truncate(&mut self, len: u64) -> std::io::Result<()> {
                self.bytes.get_mut().truncate(len as usize);
                Ok(())
            }
        }
        let mut file = Limited {
            bytes: std::io::Cursor::new(Vec::new()),
            limit: 44 + 4096 * 4 + 7,
        };
        file.write_all(&wav_header(48_000, 1, 0)).unwrap();
        let producer = Producer::new(48_000, 1, 8192);
        assert!(producer.push(&[1.0; 4200]));
        producer.close();
        let result = write_capture(&mut file, &producer, MAX_DATA_BYTES);
        assert_eq!(result.frames_written, 4096);
        assert!(result.error.unwrap().contains("test disk full"));
        let bytes = file.bytes.into_inner();
        assert_eq!(bytes.len(), 44 + 4096 * 4);
        assert_eq!(&bytes[..44], &wav_header(48_000, 1, 4096 * 4));
    }

    #[test]
    fn a_stalled_writer_does_not_block_detaching_or_polling() {
        let (unblock, blocked) = std::sync::mpsc::channel();
        let producer = Arc::new(Producer::new(48_000, 1, 4));
        let mut recorder = Recorder {
            session: Some(Session {
                producer: producer.clone(),
                writer: Some(std::thread::spawn(move || {
                    blocked.recv().unwrap();
                    WriterOutcome {
                        frames_written: 0,
                        bytes_written: 0,
                        error: None,
                    }
                })),
                path: "blocked.wav".into(),
                started_stream_frame: 100,
                started_unix_ms: 0,
                started_tick: 0,
                closing: false,
                reply: None,
            }),
            last: None,
        };
        let (send, recv) = std::sync::mpsc::channel();
        assert!(
            recorder
                .stop(Box::new(move |v| {
                    let _ = send.send(v);
                }))
                .is_ok()
        );
        recorder.close(None);
        recorder.collect();
        assert!(recorder.snapshot().finalizing);
        assert!(recv.try_recv().is_err());
        assert!(!producer.push(&[1.0]));
        unblock.send(()).unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while !recorder.writer_finished() {
            assert!(std::time::Instant::now() < deadline);
            std::thread::yield_now();
        }
        recorder.collect();
        let snapshot = recv.try_recv().unwrap();
        assert!(!snapshot.finalizing && !snapshot.active);
        assert_eq!(snapshot.ended_stream_frame, Some(100));
    }

    #[test]
    fn frames_written_counts_what_the_writer_wrote_not_what_was_pushed() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("progress.wav");
        let producer = Arc::new(Producer::new(48_000, 2, 16));
        assert!(producer.push(&[0.5, -0.5, 0.25, -0.25, 1.0, -1.0]));
        assert_eq!(producer.frames_pushed(), 3);
        assert_eq!(producer.frames_written(), 0, "no writer has run");
        let file = create_wav(&path, 48_000, 2).unwrap();
        let writer = spawn_writer(file, producer.clone()).unwrap();
        producer.close();
        let outcome = writer.join().unwrap();
        assert_eq!(outcome.frames_written, 3);
        assert_eq!(producer.frames_written(), 3);
    }

    #[test]
    fn wav_header_at_the_riff_limit_sizes_both_fields_exactly() {
        let h = wav_header(48_000, 2, MAX_DATA_BYTES);
        assert_eq!(u32::from_le_bytes(h[4..8].try_into().unwrap()), u32::MAX);
        assert_eq!(
            u32::from_le_bytes(h[40..44].try_into().unwrap()) as u64,
            MAX_DATA_BYTES
        );
        // Past the limit the header stays consistent rather than wrapping.
        let h = wav_header(48_000, 2, MAX_DATA_BYTES + 8);
        assert_eq!(u32::from_le_bytes(h[4..8].try_into().unwrap()), u32::MAX);
        assert_eq!(
            u32::from_le_bytes(h[40..44].try_into().unwrap()) as u64,
            MAX_DATA_BYTES
        );
    }

    #[test]
    fn the_writer_fails_at_the_riff_limit_instead_of_exceeding_it() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("limit.wav");
        let producer = Producer::new(48_000, 1, 16);
        let file = create_wav(&path, 48_000, 1).unwrap();
        // 8 mono frames (32 bytes) queued; the limit holds only 4 frames.
        assert!(producer.push(&[1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0, 8.0]));
        producer.close();
        let outcome = write_capture(file, &producer, 16);
        assert_eq!(outcome.frames_written, 4);
        assert_eq!(outcome.bytes_written, 16);
        assert!(
            outcome
                .error
                .as_deref()
                .unwrap()
                .contains("RIFF size limit"),
            "{outcome:?}"
        );
        let on_disk = std::fs::read(&path).unwrap();
        assert_eq!(on_disk.len(), 44 + 16);
        assert_eq!(
            u32::from_le_bytes(on_disk[4..8].try_into().unwrap()),
            36 + 16
        );
        assert_eq!(u32::from_le_bytes(on_disk[40..44].try_into().unwrap()), 16);
    }
}

//! Continuous PCM audio streams opened by client mods (`ClientHost::open_audio_stream`).
//!
//! Each stream owns a fixed-size SPSC ring buffer allocated once at open. A mod thread pushes
//! interleaved `i16` samples using atomics only (guarded against concurrent pushes on the same
//! handle by a push-side lock the audio callback never touches). The audio callback reads from
//! the ring and a seqlock placement snapshot without blocking or allocating.
use super::{Basis, distance_gain, stereo_gains};
use mod_api::{
    AudioRefusal, AudioStreamRef, AudioStreamSource, AudioStreamState, EntityRef, StreamPlacement,
    StreamSpec,
};
use std::sync::atomic::{AtomicBool, AtomicI16, AtomicU8, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Weak};

#[inline]
fn dot(a: [f64; 3], b: [f64; 3]) -> f32 {
    (a[0] * b[0] + a[1] * b[1] + a[2] * b[2]) as f32
}

/// Maximum open audio streams per mod.
pub(crate) const MAX_STREAMS_PER_MOD: usize = 32;
/// Maximum open audio streams across all mods.
pub(crate) const MAX_STREAMS_TOTAL: usize = 64;
/// Maximum ring buffer duration in milliseconds.
const MAX_RING_MS: u32 = 1_000;

const KIND_FLAT: u8 = 0;
const KIND_AT: u8 = 1;
const KIND_UNPLACED: u8 = 2;

/// Resolved spatial placement read by the audio callback.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum ResolvedPlacement {
    Flat,
    At { position: [f64; 3], range: f32 },
    Unplaced,
}

/// Seqlock-protected placement snapshot written under `StreamCore::placement_lock` and read
/// wait-free by the audio callback.
struct PlacementSeqlock {
    seq: AtomicU64,
    kind: AtomicU8,
    x: AtomicU64,
    y: AtomicU64,
    z: AtomicU64,
    range: AtomicU32,
}

impl PlacementSeqlock {
    fn new(initial: ResolvedPlacement) -> Self {
        let (kind, x, y, z, range) = Self::encode(initial);
        Self {
            seq: AtomicU64::new(0),
            kind: AtomicU8::new(kind),
            x: AtomicU64::new(x),
            y: AtomicU64::new(y),
            z: AtomicU64::new(z),
            range: AtomicU32::new(range),
        }
    }

    fn encode(placement: ResolvedPlacement) -> (u8, u64, u64, u64, u32) {
        match placement {
            ResolvedPlacement::Flat => (KIND_FLAT, 0, 0, 0, 0),
            ResolvedPlacement::At { position, range } => (
                KIND_AT,
                position[0].to_bits(),
                position[1].to_bits(),
                position[2].to_bits(),
                range.to_bits(),
            ),
            ResolvedPlacement::Unplaced => (KIND_UNPLACED, 0, 0, 0, 0),
        }
    }

    /// Publish a new placement. Caller must hold `StreamCore::placement_lock`.
    fn write_locked(&self, placement: ResolvedPlacement) {
        let (kind, x, y, z, range) = Self::encode(placement);
        self.seq.fetch_add(1, Ordering::Relaxed);
        std::sync::atomic::fence(Ordering::Release);
        self.kind.store(kind, Ordering::Relaxed);
        self.x.store(x, Ordering::Relaxed);
        self.y.store(y, Ordering::Relaxed);
        self.z.store(z, Ordering::Relaxed);
        self.range.store(range, Ordering::Relaxed);
        self.seq.fetch_add(1, Ordering::Release);
    }

    /// Wait-free snapshot read for the audio callback; falls back to `fallback` if a writer is
    /// actively mid-update across all retry attempts.
    fn read_or(&self, fallback: ResolvedPlacement) -> ResolvedPlacement {
        for _ in 0..4 {
            let s1 = self.seq.load(Ordering::Acquire);
            if s1 & 1 != 0 {
                std::hint::spin_loop();
                continue;
            }
            let kind = self.kind.load(Ordering::Relaxed);
            let x = f64::from_bits(self.x.load(Ordering::Relaxed));
            let y = f64::from_bits(self.y.load(Ordering::Relaxed));
            let z = f64::from_bits(self.z.load(Ordering::Relaxed));
            let range = f32::from_bits(self.range.load(Ordering::Relaxed));
            std::sync::atomic::fence(Ordering::Acquire);
            if self.seq.load(Ordering::Relaxed) == s1 {
                return match kind {
                    KIND_FLAT => ResolvedPlacement::Flat,
                    KIND_AT => ResolvedPlacement::At {
                        position: [x, y, z],
                        range,
                    },
                    _ => ResolvedPlacement::Unplaced,
                };
            }
        }
        fallback
    }

    fn is_unplaced(&self) -> bool {
        self.kind.load(Ordering::Acquire) == KIND_UNPLACED
    }
}

/// Mod-requested placement state guarded by `StreamCore::placement_lock`.
struct RequestedPlacement {
    generation: u64,
    placement: StreamPlacement,
    /// Set when leaving a level or changing dimension so entity follow stays unplaced until
    /// the next `set_placement`.
    level_unplaced: bool,
}

/// Fixed-capacity SPSC ring buffer of interleaved `i16` PCM samples.
struct StreamRing {
    samples: Box<[AtomicI16]>,
    capacity_frames: usize,
    channels: usize,
    write_pos: AtomicU64,
    read_pos: AtomicU64,
    /// Serializes concurrent `push` calls from mod threads; never touched by the audio callback.
    push_lock: Mutex<()>,
}

impl StreamRing {
    fn new(rate: u32, channels: u16, prebuffer_ms: u32) -> Self {
        let ring_ms = prebuffer_ms
            .saturating_mul(2)
            .saturating_add(100)
            .min(MAX_RING_MS);
        let capacity_frames = ((u64::from(rate) * u64::from(ring_ms)) / 1_000).max(1) as usize;
        let channels = usize::from(channels);
        let total = capacity_frames * channels;
        let samples: Vec<AtomicI16> = (0..total).map(|_| AtomicI16::new(0)).collect();
        Self {
            samples: samples.into_boxed_slice(),
            capacity_frames,
            channels,
            write_pos: AtomicU64::new(0),
            read_pos: AtomicU64::new(0),
            push_lock: Mutex::new(()),
        }
    }

    fn push(&self, samples: &[i16]) -> u32 {
        let _guard = self.push_lock.lock().unwrap_or_else(|e| e.into_inner());
        let input_frames = samples.len() / self.channels;
        if input_frames == 0 {
            return 0;
        }
        let write = self.write_pos.load(Ordering::Relaxed);
        let read = self.read_pos.load(Ordering::Acquire);
        let used = write.saturating_sub(read) as usize;
        let free = self.capacity_frames.saturating_sub(used);
        let accept = input_frames.min(free);
        if accept == 0 {
            return 0;
        }
        let start_frame = (write % self.capacity_frames as u64) as usize;
        let first_frames = accept.min(self.capacity_frames - start_frame);
        let first_samples = first_frames * self.channels;
        let start_idx = start_frame * self.channels;
        for (dst, &src) in self.samples[start_idx..start_idx + first_samples]
            .iter()
            .zip(&samples[..first_samples])
        {
            dst.store(src, Ordering::Relaxed);
        }
        let rem_frames = accept - first_frames;
        if rem_frames > 0 {
            let rem_samples = rem_frames * self.channels;
            for (dst, &src) in self.samples[..rem_samples]
                .iter()
                .zip(&samples[first_samples..first_samples + rem_samples])
            {
                dst.store(src, Ordering::Relaxed);
            }
        }
        self.write_pos
            .store(write + accept as u64, Ordering::Release);
        accept as u32
    }

    #[inline]
    fn available(&self) -> u64 {
        self.write_pos
            .load(Ordering::Acquire)
            .saturating_sub(self.read_pos.load(Ordering::Relaxed))
    }

    #[inline]
    fn read_sample(&self, frame_index: u64, ch: usize) -> f32 {
        let slot = (frame_index % self.capacity_frames as u64) as usize;
        f32::from(self.samples[slot * self.channels + ch].load(Ordering::Relaxed)) / 32768.0
    }

    #[inline]
    fn consume(&self, frames: u64) {
        let read = self.read_pos.load(Ordering::Relaxed);
        self.read_pos.store(read + frames, Ordering::Release);
    }
}

/// Small shared stream metadata held by both the mixer voice and the mod handle.
pub(super) struct StreamCore {
    rate: u32,
    channels: u16,
    source_index: usize,
    volume: AtomicU32,
    stopped: AtomicBool,
    playing: AtomicBool,
    placement_lock: Mutex<RequestedPlacement>,
    snapshot: PlacementSeqlock,
}

impl StreamCore {
    fn new(spec: &StreamSpec, initial: ResolvedPlacement) -> Self {
        Self {
            rate: spec.rate,
            channels: spec.channels,
            source_index: spec.source.index(),
            volume: AtomicU32::new(spec.volume.to_bits()),
            stopped: AtomicBool::new(false),
            playing: AtomicBool::new(false),
            placement_lock: Mutex::new(RequestedPlacement {
                generation: 0,
                placement: spec.placement,
                level_unplaced: false,
            }),
            snapshot: PlacementSeqlock::new(initial),
        }
    }

    fn state(&self) -> AudioStreamState {
        if self.stopped.load(Ordering::Acquire) {
            AudioStreamState::Stopped
        } else if self.snapshot.is_unplaced() {
            AudioStreamState::Unplaced
        } else if self.playing.load(Ordering::Acquire) {
            AudioStreamState::Playing
        } else {
            AudioStreamState::Buffering
        }
    }

    fn is_stopped(&self) -> bool {
        self.stopped.load(Ordering::Acquire)
    }

    fn stop(&self) {
        self.stopped.store(true, Ordering::Release);
    }

    /// Resolve entity placement on the main thread without overwriting a newer `set_placement`.
    fn resolve_entity(&self, resolve: &mut impl FnMut(EntityRef) -> Option<[f64; 3]>) {
        if self.is_stopped() {
            return;
        }
        let (generation, entity, range) = {
            let req = self
                .placement_lock
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if req.level_unplaced {
                return;
            }
            match req.placement {
                StreamPlacement::Entity { entity, range } => (req.generation, entity, range),
                _ => return,
            }
        };
        let resolved = match resolve(entity) {
            Some(position) if position.iter().all(|v| v.is_finite()) => {
                ResolvedPlacement::At { position, range }
            }
            _ => ResolvedPlacement::Unplaced,
        };
        let req = self
            .placement_lock
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if req.generation == generation && !req.level_unplaced {
            self.snapshot.write_locked(resolved);
        }
    }

    /// Unplace positional streams when leaving a level or changing dimension.
    fn unplace_if_positional(&self) {
        if self.is_stopped() {
            return;
        }
        let mut req = self
            .placement_lock
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if !matches!(req.placement, StreamPlacement::Flat) {
            req.generation += 1;
            req.level_unplaced = true;
            self.snapshot.write_locked(ResolvedPlacement::Unplaced);
        }
    }
}

/// Handle implementation backing `mod_api::AudioStreamRef`. Holds only a `Weak` reference to the
/// ring so stopping a stream releases its sample memory regardless of handles kept by the mod.
struct StreamHandle {
    core: Arc<StreamCore>,
    ring: Weak<StreamRing>,
}

impl Drop for StreamHandle {
    fn drop(&mut self) {
        self.core.stop();
    }
}

impl AudioStreamSource for StreamHandle {
    fn push(&self, samples: &[i16]) -> u32 {
        if self.core.is_stopped() {
            return 0;
        }
        let Some(ring) = self.ring.upgrade() else {
            return 0;
        };
        ring.push(samples)
    }

    fn set_placement(&self, placement: StreamPlacement) -> bool {
        if self.core.is_stopped() || placement.validate().is_err() {
            return false;
        }
        let mut req = self
            .core
            .placement_lock
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if self.core.is_stopped() {
            return false;
        }
        req.generation += 1;
        req.placement = placement;
        req.level_unplaced = false;
        let resolved = match placement {
            StreamPlacement::Flat => ResolvedPlacement::Flat,
            StreamPlacement::At { position, range } => ResolvedPlacement::At { position, range },
            StreamPlacement::Entity { .. } | _ => ResolvedPlacement::Unplaced,
        };
        self.core.snapshot.write_locked(resolved);
        true
    }

    fn set_volume(&self, volume: f32) -> bool {
        if self.core.is_stopped()
            || !volume.is_finite()
            || !(0.0..=StreamSpec::MAX_VOLUME).contains(&volume)
        {
            return false;
        }
        self.core.volume.store(volume.to_bits(), Ordering::Relaxed);
        true
    }

    fn state(&self) -> AudioStreamState {
        self.core.state()
    }

    fn buffered_ms(&self) -> u32 {
        if self.core.is_stopped() {
            return 0;
        }
        let Some(ring) = self.ring.upgrade() else {
            return 0;
        };
        ((ring.available() * 1_000) / u64::from(self.core.rate)) as u32
    }

    fn stop(&self) {
        self.core.stop();
    }
}

/// Mixer-owned voice for one open client mod audio stream.
pub(super) struct StreamVoice {
    core: Arc<StreamCore>,
    ring: Arc<StreamRing>,
    prebuffer_frames: u64,
    playing: bool,
    frac: f64,
    last_placement: ResolvedPlacement,
}

/// Shared output-buffer parameters for mixing mod audio streams in one callback.
pub(super) struct StreamMixCtx<'a> {
    pub(super) channels: usize,
    pub(super) output_rate: u32,
    pub(super) category_gains: &'a [f32; 11],
    pub(super) mod_gain: f32,
    pub(super) listener: [f64; 3],
}

impl StreamVoice {
    pub(super) fn is_stopped(&self) -> bool {
        self.core.is_stopped()
    }

    /// Mix this voice into `out` (interleaved `ctx.channels` at `ctx.output_rate` Hz).
    /// Returns whether this voice transitioned from `Playing` back to `Buffering` due to underrun.
    pub(super) fn mix(
        &mut self,
        out: &mut [f32],
        ctx: &StreamMixCtx<'_>,
        basis: &mut Option<Basis>,
        compute_basis: impl FnOnce() -> Basis,
    ) -> bool {
        let channels = ctx.channels;
        let output_rate = ctx.output_rate;
        let category_gains = ctx.category_gains;
        let mod_gain = ctx.mod_gain;
        let listener = ctx.listener;
        if self.core.is_stopped() {
            return false;
        }
        let placement = self.core.snapshot.read_or(self.last_placement);
        self.last_placement = placement;

        let output_frames = out.len() / channels;
        if output_frames == 0 {
            return false;
        }

        // Wait until prebuffer is met before entering Playing.
        if !self.playing {
            if self.ring.available() >= self.prebuffer_frames {
                self.playing = true;
                self.core.playing.store(true, Ordering::Release);
            } else {
                return false;
            }
        }

        let category_gain = category_gains
            .get(self.core.source_index)
            .copied()
            .unwrap_or(1.0);
        let stream_volume = f32::from_bits(self.core.volume.load(Ordering::Relaxed));
        let base_gain = mod_gain * category_gain * stream_volume;

        // Compute spatial gains (or detect inaudible/unplaced silent fast path).
        let (audible, left_gain, right_gain, mono_gain) = if base_gain <= 0.0 {
            (false, 0.0, 0.0, 0.0)
        } else {
            match placement {
                ResolvedPlacement::Unplaced => (false, 0.0, 0.0, 0.0),
                ResolvedPlacement::Flat => (true, base_gain, base_gain, base_gain),
                ResolvedPlacement::At { position, range } => {
                    let d = [
                        position[0] - listener[0],
                        position[1] - listener[1],
                        position[2] - listener[2],
                    ];
                    let dist = dot(d, d).sqrt();
                    let dist_gain = distance_gain(Some(range), dist);
                    let total = base_gain * dist_gain;
                    if total <= 0.0 {
                        (false, 0.0, 0.0, 0.0)
                    } else if self.core.channels == 1 {
                        let (forward, up, right) = *basis.get_or_insert_with(compute_basis);
                        let [l, r] = stereo_gains(dot(d, right), dot(d, up), dot(d, forward));
                        (true, l * total, r * total, total)
                    } else {
                        // Stereo streams attenuate with distance but are not panned.
                        (true, total, total, total)
                    }
                }
            }
        };

        let step = f64::from(self.core.rate) / f64::from(output_rate);
        let mut avail = self.ring.available();
        let mut read = self.ring.read_pos.load(Ordering::Relaxed);
        let mut consumed = 0u64;
        let mut underran = false;

        if !audible {
            // Silent fast path: advance the ring head at playback rate without resampling or mixing.
            for _ in 0..output_frames {
                if avail == 0 {
                    underran = true;
                    break;
                }
                self.frac += step;
                let advance = self.frac.floor() as u64;
                self.frac -= advance as f64;
                let step_frames = advance.min(avail);
                avail -= step_frames;
                consumed += step_frames;
            }
        } else if self.core.channels == 1 {
            for f in 0..output_frames {
                if avail == 0 {
                    underran = true;
                    break;
                }
                let s0 = self.ring.read_sample(read, 0);
                let s = if self.frac == 0.0 || avail < 2 {
                    s0
                } else {
                    let s1 = self.ring.read_sample(read + 1, 0);
                    s0 + (s1 - s0) * self.frac as f32
                };
                let frame = &mut out[f * channels..(f + 1) * channels];
                if channels >= 2 {
                    frame[0] += s * left_gain;
                    frame[1] += s * right_gain;
                } else {
                    frame[0] += s * mono_gain;
                }
                self.frac += step;
                let advance = self.frac.floor() as u64;
                self.frac -= advance as f64;
                let step_frames = advance.min(avail);
                read += step_frames;
                avail -= step_frames;
                consumed += step_frames;
            }
        } else {
            // Stereo source: L->L, R->R (or downmix to mono output).
            for f in 0..output_frames {
                if avail == 0 {
                    underran = true;
                    break;
                }
                let l0 = self.ring.read_sample(read, 0);
                let r0 = self.ring.read_sample(read, 1);
                let (sl, sr) = if self.frac == 0.0 || avail < 2 {
                    (l0, r0)
                } else {
                    let l1 = self.ring.read_sample(read + 1, 0);
                    let r1 = self.ring.read_sample(read + 1, 1);
                    let t = self.frac as f32;
                    (l0 + (l1 - l0) * t, r0 + (r1 - r0) * t)
                };
                let frame = &mut out[f * channels..(f + 1) * channels];
                if channels >= 2 {
                    frame[0] += sl * left_gain;
                    frame[1] += sr * right_gain;
                } else {
                    frame[0] += 0.5 * (sl + sr) * mono_gain;
                }
                self.frac += step;
                let advance = self.frac.floor() as u64;
                self.frac -= advance as f64;
                let step_frames = advance.min(avail);
                read += step_frames;
                avail -= step_frames;
                consumed += step_frames;
            }
        }

        if consumed > 0 {
            self.ring.consume(consumed);
        }
        if underran {
            self.playing = false;
            self.frac = 0.0;
            self.core.playing.store(false, Ordering::Release);
        }
        underran
    }
}

struct OpenStream {
    seat: u8,
    owner: String,
    core: Arc<StreamCore>,
}

/// Main-thread bookkeeper for open client mod audio streams. Kept apart from `Mixer` so that when
/// no streams are open, neither ticks nor frames take any mixer lock.
pub(super) struct StreamPool {
    entries: Vec<OpenStream>,
    output_available: bool,
}

impl StreamPool {
    pub(super) fn new(output_available: bool) -> Self {
        Self {
            entries: Vec::new(),
            output_available,
        }
    }

    pub(super) fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub(super) fn open(
        &mut self,
        seat: u8,
        owner: &str,
        spec: &StreamSpec,
        initial_entity_pos: Option<[f64; 3]>,
        mixer: &Mutex<super::Mixer>,
    ) -> Result<AudioStreamRef, AudioRefusal> {
        if !self.output_available {
            return Err(AudioRefusal::NoOutput);
        }
        spec.validate().map_err(AudioRefusal::InvalidSpec)?;
        // Reap any already-stopped streams before enforcing caps.
        self.reap_stopped(mixer);
        if self.entries.len() >= MAX_STREAMS_TOTAL {
            return Err(AudioRefusal::TooManyStreams);
        }
        let mod_count = self.entries.iter().filter(|e| e.owner == owner).count();
        if mod_count >= MAX_STREAMS_PER_MOD {
            return Err(AudioRefusal::TooManyStreams);
        }

        let initial = match spec.placement {
            StreamPlacement::Flat => ResolvedPlacement::Flat,
            StreamPlacement::At { position, range } => ResolvedPlacement::At { position, range },
            StreamPlacement::Entity { range, .. } => match initial_entity_pos {
                Some(position) if position.iter().all(|v| v.is_finite()) => {
                    ResolvedPlacement::At { position, range }
                }
                _ => ResolvedPlacement::Unplaced,
            },
            _ => ResolvedPlacement::Unplaced,
        };

        let core = Arc::new(StreamCore::new(spec, initial));
        let ring = Arc::new(StreamRing::new(spec.rate, spec.channels, spec.prebuffer_ms));
        let prebuffer_frames =
            ((u64::from(spec.rate) * u64::from(spec.prebuffer_ms)) / 1_000).max(1);
        let handle = Arc::new(StreamHandle {
            core: core.clone(),
            ring: Arc::downgrade(&ring),
        });
        let voice = StreamVoice {
            core: core.clone(),
            ring,
            prebuffer_frames,
            playing: false,
            frac: 0.0,
            last_placement: initial,
        };

        let Ok(mut m) = mixer.lock() else {
            return Err(AudioRefusal::NoOutput);
        };
        m.mod_streams.push(voice);
        drop(m);

        self.entries.push(OpenStream {
            seat,
            owner: owner.to_owned(),
            core,
        });
        Ok(handle)
    }

    pub(super) fn stop_disabled(
        &mut self,
        disabled: &std::collections::BTreeSet<String>,
        mixer: &Mutex<super::Mixer>,
    ) {
        for entry in &self.entries {
            if disabled.contains(&entry.owner) {
                entry.core.stop();
            }
        }
        self.reap_stopped(mixer);
    }

    /// Reap stopped streams from the main-thread list and the mixer's voice list (dropping their
    /// rings). Takes no mixer lock when no stream has stopped.
    pub(super) fn reap_stopped(&mut self, mixer: &Mutex<super::Mixer>) {
        if !self.entries.iter().any(|e| e.core.is_stopped()) {
            return;
        }
        self.entries.retain(|e| !e.core.is_stopped());
        if let Ok(mut m) = mixer.lock() {
            m.mod_streams.retain(|v| !v.is_stopped());
        }
    }

    /// Resolve entity placements on each frame. Takes no mixer lock, and skips work when no
    /// streams are open or mod audio gain is zero.
    pub(super) fn resolve_entities(
        &self,
        seat: u8,
        mut resolve: impl FnMut(EntityRef) -> Option<[f64; 3]>,
    ) {
        if self.entries.is_empty() || horizon_hooks::sound::mod_audio_gain() <= 0.0 {
            return;
        }
        for entry in self.entries.iter().filter(|e| e.seat == seat) {
            entry.core.resolve_entity(&mut resolve);
        }
    }

    /// Unplace all positional streams on level exit or dimension change.
    pub(super) fn unplace_positional(&self, seat: u8) {
        for entry in self.entries.iter().filter(|e| e.seat == seat) {
            entry.core.unplace_if_positional();
        }
    }

    /// Stop every open stream and refuse new ones until the output is back.
    #[cfg(any(feature = "audio", test))]
    pub(super) fn on_output_lost(&mut self, mixer: &Mutex<super::Mixer>) {
        self.output_available = false;
        for entry in self.entries.drain(..) {
            entry.core.stop();
        }
        if let Ok(mut m) = mixer.lock() {
            m.mod_streams.clear();
        }
    }

    /// Mark audio output as available again after a successful open/reopen.
    #[cfg(any(feature = "audio", test))]
    pub(super) fn on_output_restored(&mut self) {
        self.output_available = true;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio::Mixer;
    use mod_api::{SoundSource, SpecFault};

    fn new_mixer() -> Mutex<Mixer> {
        Mutex::new(Mixer::default())
    }

    #[test]
    fn open_push_mix_and_stop_lifecycle() {
        let mixer = new_mixer();
        let mut pool = StreamPool::new(true);
        let spec = StreamSpec::new(48_000, 1, SoundSource::Voice).with_prebuffer_ms(20);
        let stream = pool.open(0, "voice", &spec, None, &mixer).unwrap();
        assert_eq!(stream.state(), AudioStreamState::Buffering);
        assert_eq!(stream.buffered_ms(), 0);

        // Push 10 ms (480 frames) — still below 20 ms prebuffer.
        let ten_ms = vec![16384i16; 480];
        assert_eq!(stream.push(&ten_ms), 480);
        assert_eq!(stream.buffered_ms(), 10);
        let mut buf = vec![0.0f32; 480 * 2];
        crate::audio::mix(&mut mixer.lock().unwrap(), &mut buf, 2, 48_000);
        assert_eq!(stream.state(), AudioStreamState::Buffering);
        assert!(buf.iter().all(|&s| s == 0.0));

        // Push another 20 ms (960 frames) -> total 30 ms >= 20 ms prebuffer -> starts playing!
        let twenty_ms = vec![16384i16; 960];
        assert_eq!(stream.push(&twenty_ms), 960);
        crate::audio::mix(&mut mixer.lock().unwrap(), &mut buf, 2, 48_000);
        assert_eq!(stream.state(), AudioStreamState::Playing);
        assert!(buf.iter().all(|&s| (s - 0.5).abs() < 1e-3));

        // Explicit stop: push returns 0, state is Stopped, ring is freed on reap.
        stream.stop();
        assert_eq!(stream.state(), AudioStreamState::Stopped);
        assert_eq!(stream.buffered_ms(), 0);
        assert_eq!(stream.push(&ten_ms), 0);
        pool.reap_stopped(&mixer);
        assert!(pool.is_empty());
        assert!(mixer.lock().unwrap().mod_streams.is_empty());
    }

    #[test]
    fn overflow_refuses_excess_without_blocking() {
        let mixer = new_mixer();
        let mut pool = StreamPool::new(true);
        // prebuffer 50 ms -> ring is 2 * 50 + 100 = 200 ms = 9600 frames at 48 kHz.
        let spec = StreamSpec::new(48_000, 1, SoundSource::Voice).with_prebuffer_ms(50);
        let stream = pool.open(0, "voice", &spec, None, &mixer).unwrap();
        let big = vec![1000i16; 12_000];
        let accepted = stream.push(&big);
        assert_eq!(accepted, 9_600);
        assert_eq!(stream.push(&[1000i16; 100]), 0);
    }

    #[test]
    fn spec_validation_and_stream_limits() {
        let mixer = new_mixer();
        let mut pool = StreamPool::new(true);

        assert_eq!(
            pool.open(
                0,
                "m",
                &StreamSpec::new(4000, 1, SoundSource::Voice),
                None,
                &mixer
            )
            .unwrap_err(),
            AudioRefusal::InvalidSpec(SpecFault::BadRate)
        );
        assert_eq!(
            pool.open(
                0,
                "m",
                &StreamSpec::new(48000, 3, SoundSource::Voice),
                None,
                &mixer
            )
            .unwrap_err(),
            AudioRefusal::InvalidSpec(SpecFault::BadChannels)
        );
        assert_eq!(
            pool.open(
                0,
                "m",
                &StreamSpec::new(48000, 1, SoundSource::Voice).with_volume(f32::NAN),
                None,
                &mixer
            )
            .unwrap_err(),
            AudioRefusal::InvalidSpec(SpecFault::BadVolume)
        );
        assert_eq!(
            pool.open(
                0,
                "m",
                &StreamSpec::new(48000, 1, SoundSource::Voice).with_prebuffer_ms(0),
                None,
                &mixer
            )
            .unwrap_err(),
            AudioRefusal::InvalidSpec(SpecFault::BadPrebuffer)
        );

        // Per-mod limit: 32.
        let spec = StreamSpec::new(48_000, 1, SoundSource::Voice);
        let mut mod_a = Vec::new();
        for _ in 0..MAX_STREAMS_PER_MOD {
            mod_a.push(pool.open(0, "mod_a", &spec, None, &mixer).unwrap());
        }
        assert_eq!(
            pool.open(0, "mod_a", &spec, None, &mixer).unwrap_err(),
            AudioRefusal::TooManyStreams
        );

        // Global limit: 64 across mods.
        let mut mod_b = Vec::new();
        for _ in 0..MAX_STREAMS_PER_MOD {
            mod_b.push(pool.open(0, "mod_b", &spec, None, &mixer).unwrap());
        }
        assert_eq!(
            pool.open(1, "mod_c", &spec, None, &mixer).unwrap_err(),
            AudioRefusal::TooManyStreams
        );

        // Dropping one handle frees a slot on next open.
        drop(mod_a.pop());
        assert!(pool.open(0, "mod_a", &spec, None, &mixer).is_ok());
    }

    #[test]
    fn disabling_a_mod_stops_only_its_streams_and_frees_the_slots() {
        let mixer = new_mixer();
        let mut pool = StreamPool::new(true);
        let spec = StreamSpec::new(48_000, 1, SoundSource::Music);
        let menu = pool.open(0, "menu", &spec, None, &mixer).unwrap();
        let player = pool.open(0, "player", &spec, None, &mixer).unwrap();
        pool.unplace_positional(0);
        pool.stop_disabled(&["player".to_owned()].into(), &mixer);
        assert_eq!(player.state(), AudioStreamState::Stopped);
        assert_eq!(player.push(&[1]), 0);
        assert_eq!(menu.push(&[1]), 1);
        assert_eq!(pool.entries.len(), 1);
        assert_eq!(mixer.lock().unwrap().mod_streams.len(), 1);
    }

    #[test]
    fn a_lost_output_stops_every_stream_and_refuses_new_ones_until_it_is_back() {
        let mixer = new_mixer();
        let mut pool = StreamPool::new(true);
        let spec = StreamSpec::new(48_000, 1, SoundSource::Voice);
        let s1 = pool.open(0, "a", &spec, None, &mixer).unwrap();
        let s2 = pool.open(1, "b", &spec, None, &mixer).unwrap();

        pool.on_output_lost(&mixer);
        assert_eq!(s1.state(), AudioStreamState::Stopped);
        assert_eq!(s2.state(), AudioStreamState::Stopped);
        assert_eq!(s1.push(&[100; 16]), 0);
        assert_eq!(
            pool.open(0, "a", &spec, None, &mixer).unwrap_err(),
            AudioRefusal::NoOutput
        );

        pool.on_output_restored();
        assert!(pool.open(0, "a", &spec, None, &mixer).is_ok());
    }

    #[test]
    fn placement_attenuation_panning_and_level_unplace() {
        let mixer = new_mixer();
        let mut pool = StreamPool::new(true);

        // Mono positioned 8 blocks to the right with range 16 -> attenuated to 0.5 and panned right.
        let spec = StreamSpec::new(48_000, 1, SoundSource::Voice)
            .with_prebuffer_ms(10)
            .with_placement(StreamPlacement::At {
                position: [-8.0, 0.0, 0.0],
                range: 16.0,
            });
        let stream = pool.open(0, "voice", &spec, None, &mixer).unwrap();
        stream.push(&vec![16384i16; 960]);
        let mut buf = vec![0.0f32; 480 * 2];
        crate::audio::mix(&mut mixer.lock().unwrap(), &mut buf, 2, 48_000);
        // Listener at (0,0,0) facing +Z (yaw 0): right vector is (-1, 0, 0), so (-8,0,0) is right.
        let left = buf[0];
        let right = buf[1];
        assert!(right > left && right > 0.1, "left={left} right={right}");

        // Leaving a level unplaces positional streams; they become Unplaced and silent while consuming.
        pool.unplace_positional(0);
        assert_eq!(stream.state(), AudioStreamState::Unplaced);
        let before = stream.buffered_ms();
        crate::audio::mix(&mut mixer.lock().unwrap(), &mut buf, 2, 48_000);
        assert!(buf.iter().all(|&s| s == 0.0));
        assert!(stream.buffered_ms() < before);
    }

    #[test]
    fn stereo_attenuates_without_panning_and_resamples() {
        let mixer = new_mixer();
        let mut pool = StreamPool::new(true);
        // 24 kHz stereo -> resampled to 48 kHz output, placed to the right at half range.
        let spec = StreamSpec::new(24_000, 2, SoundSource::Records)
            .with_prebuffer_ms(10)
            .with_placement(StreamPlacement::At {
                position: [-8.0, 0.0, 0.0],
                range: 16.0,
            });
        let stream = pool.open(0, "music", &spec, None, &mixer).unwrap();
        // Interleaved stereo: left = +16384 (0.5), right = -8192 (-0.25).
        let mut samples = Vec::with_capacity(480 * 2);
        for _ in 0..480 {
            samples.push(16384);
            samples.push(-8192);
        }
        assert_eq!(stream.push(&samples), 480);

        let mut buf = vec![0.0f32; 480 * 2];
        crate::audio::mix(&mut mixer.lock().unwrap(), &mut buf, 2, 48_000);
        // Half distance -> 0.5 attenuation, no panning: L = 0.25, R = -0.125.
        assert!((buf[0] - 0.25).abs() < 1e-3, "L={}", buf[0]);
        assert!((buf[1] - -0.125).abs() < 1e-3, "R={}", buf[1]);
    }

    #[test]
    fn tick_paced_underruns() {
        // Simulates a wasm mod pushing one 50 ms chunk per tick, with up to 50 ms of tick jitter,
        // over 30 s of 48 kHz mono and a 10 ms output callback.
        let simulate = |prebuffer_ms: u32| -> u32 {
            let mixer = new_mixer();
            let mut pool = StreamPool::new(true);
            let spec =
                StreamSpec::new(48_000, 1, SoundSource::Voice).with_prebuffer_ms(prebuffer_ms);
            let stream = pool.open(0, "wasm_sim", &spec, None, &mixer).unwrap();
            let chunk = vec![8192i16; 2400]; // 50 ms at 48 kHz
            let mut out = vec![0.0f32; 480 * 2]; // 10 ms callback
            let mut underruns = 0u32;
            let mut prev_playing = false;
            // Deterministic tick schedule: each 50 ms tick arrives 0..=50 ms late.
            let mut next_tick = 0u32;
            for cb_idx in 0u32..3000 {
                let now_ms = cb_idx * 10;
                while next_tick < 600 {
                    let jitter_ms = if next_tick % 5 == 2 {
                        50
                    } else {
                        (next_tick * 13) % 41
                    };
                    let arrival_ms = next_tick * 50 + jitter_ms;
                    if arrival_ms > now_ms {
                        break;
                    }
                    stream.push(&chunk);
                    next_tick += 1;
                }
                crate::audio::mix(&mut mixer.lock().unwrap(), &mut out, 2, 48_000);
                let playing = stream.state() == AudioStreamState::Playing;
                if prev_playing && !playing {
                    underruns += 1;
                }
                prev_playing = playing;
            }
            underruns
        };

        assert!(
            simulate(50) > 0,
            "50 ms prebuffer should underrun under 50 ms jitter"
        );
        assert_eq!(
            simulate(100),
            0,
            "100 ms prebuffer should absorb 50 ms jitter"
        );
        assert_eq!(
            simulate(150),
            0,
            "150 ms prebuffer should absorb 50 ms jitter"
        );
    }
}

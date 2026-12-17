//! Ogg/Vorbis sound decoding and bounded LRU buffer cache.
use super::{DecodeLimits, DecodedPcm, PcmSamples, ResourceSource, StreamPcm};
use std::collections::HashMap;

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

pub(super) fn decode(
    source: &ResourceSource,
    path: &str,
    limits: DecodeLimits,
    mut reservation: Option<&mut StreamPcm>,
    cancelled: impl Fn() -> bool,
) -> Option<(Vec<f32>, u32, u16)> {
    use symphonia::core::{
        audio::AudioBufferRef, codecs::DecoderOptions, formats::FormatOptions,
        io::MediaSourceStream, meta::MetadataOptions, probe::Hint,
    };
    if cancelled() {
        return None;
    }
    let file = std::io::Cursor::new(source.read_limited(path, limits.encoded_bytes).ok()?);
    if cancelled() {
        return None;
    }
    let stream = MediaSourceStream::new(Box::new(file), Default::default());
    let mut hint = Hint::new();
    hint.with_extension("ogg");
    let probed = symphonia::default::get_probe()
        .format(
            &hint,
            stream,
            &FormatOptions::default(),
            &MetadataOptions::default(),
        )
        .ok()?;
    let mut format = probed.format;
    let track = format.default_track()?;
    let id = track.id;
    let mut pcm = DecodedPcm::new(
        track.codec_params.sample_rate?,
        track.codec_params.channels?.count(),
        limits,
    )?;
    let mut decoder = symphonia::default::get_codecs()
        .make(&track.codec_params, &DecoderOptions::default())
        .ok()?;
    while !cancelled() {
        let Ok(packet) = format.next_packet() else {
            break;
        };
        if packet.track_id() != id {
            continue;
        }
        let Ok(AudioBufferRef::F32(buffer)) = decoder.decode(&packet) else {
            continue;
        };
        pcm.append(&buffer, reservation.as_deref_mut(), &cancelled)?;
    }
    if cancelled() || pcm.samples.is_empty() {
        return None;
    }
    // Long tracks should stop charging growth slack as soon as they enter the mixer.
    pcm.samples.shrink_to_fit();
    if let Some(reservation) = reservation {
        reservation.trim(pcm.samples.capacity());
    }
    Some((pcm.samples, pcm.rate, pcm.source_channels.min(2) as u16))
}

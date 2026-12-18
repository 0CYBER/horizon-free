//! Audio mixing / resampling benchmark with a deterministic output hash.
//!
//! `audio_bench` plays 48 kHz mono loops into a 48 kHz output, which the mixer
//! serves through its 1:1 fast path. Real playback is mostly 44.1 kHz Ogg into
//! a 48 kHz device (and pitched sounds), i.e. the linear-interpolation paths
//! in `mix_channel`. This bench exercises those paths (mono->stereo,
//! stereo->stereo, mono->mono and stereo->mono, pitched and unpitched) over a
//! fixed number of buffers and prints an FNV-1a hash of every output sample's
//! bits, so a change must be bit-identical to keep the hash.
//!
//! Run with: `cargo run --profile fast -p horizon-client-render --example audio_mix_bench [-- small]`
//! `small` (or `AUDIO_MIX_BENCH_SMALL=1`) cuts the buffer count for callgrind.
use horizon_client_render::resource_source::ResourceSource;
use horizon_client_render::{
    audio::Audio,
    sound_engine::{Attenuation, SoundInstance, Sounds},
};
use std::time::Instant;

struct Scenario {
    name: &'static str,
    event: &'static str,
    cache_key: &'static str,
    rate: u32,
    source_channels: u16,
    pitch: f32,
    out_channels: usize,
    seed: f32,
}

const SCENARIOS: &[Scenario] = &[
    // 44.1 kHz mono into 48 kHz stereo: step != 1 (resampling), positional.
    Scenario {
        name: "mono44_to_stereo48",
        event: "minecraft:bench.mono44",
        cache_key: "minecraft:bench/mono44",
        rate: 44_100,
        source_channels: 1,
        pitch: 1.0,
        out_channels: 2,
        seed: 0.0,
    },
    // 44.1 kHz stereo into 48 kHz stereo: direct, resampled.
    Scenario {
        name: "stereo44_to_stereo48",
        event: "minecraft:bench.stereo44",
        cache_key: "minecraft:bench/stereo44",
        rate: 44_100,
        source_channels: 2,
        pitch: 1.0,
        out_channels: 2,
        seed: 1.7,
    },
    // 48 kHz mono pitched up: step 1.5 into stereo.
    Scenario {
        name: "mono48_pitch15_to_stereo48",
        event: "minecraft:bench.mono48",
        cache_key: "minecraft:bench/mono48",
        rate: 48_000,
        source_channels: 1,
        pitch: 1.5,
        out_channels: 2,
        seed: 3.1,
    },
    // 44.1 kHz mono into a mono 48 kHz output.
    Scenario {
        name: "mono44_to_mono48",
        event: "minecraft:bench.mono44",
        cache_key: "minecraft:bench/mono44",
        rate: 44_100,
        source_channels: 1,
        pitch: 1.0,
        out_channels: 1,
        seed: 0.0,
    },
    // 44.1 kHz stereo into a mono 48 kHz output (downmix).
    Scenario {
        name: "stereo44_to_mono48",
        event: "minecraft:bench.stereo44",
        cache_key: "minecraft:bench/stereo44",
        rate: 44_100,
        source_channels: 2,
        pitch: 1.0,
        out_channels: 1,
        seed: 1.7,
    },
];

/// One second of deterministic pseudo-random samples per channel (an LCG, so
/// setup stays cheap under callgrind), amplitudes below 1/32 so even all 16
/// synchronized sources summed together stay below 1.0, keeping the limiter
/// out of the way so the hash measures mixing itself.
fn clip(rate: u32, channels: u16, seed: f32) -> Vec<f32> {
    let frames = rate as usize;
    let mut out = Vec::with_capacity(frames * channels as usize);
    let mut state =
        0x9e37_79b9_7f4a_7c15u64 ^ u64::from(seed.to_bits()).wrapping_mul(0x2545_f491_4f6c_dd1d);
    for _ in 0..frames * channels as usize {
        state = state
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        let unit = (state >> 40) as f32 * (1.0 / 16_777_216.0);
        out.push((unit - 1.0) * (1.0 / 32.0));
    }
    out
}

fn hash_step(hash: u64, sample: f32) -> u64 {
    (hash ^ u64::from(sample.to_bits())).wrapping_mul(0x100_0000_01b3)
}

fn main() {
    let small = std::env::args().any(|a| a == "small")
        || std::env::var_os("AUDIO_MIX_BENCH_SMALL").is_some();
    let buffers: usize = if small { 120 } else { 1500 };
    let channels_per_scenario = 16usize;
    let listener = [0.0, 64.0, 0.0];

    println!(
        "=== Horizon Audio Mix/Resample Benchmark ({} buffers) ===",
        buffers
    );
    let mut total_hash = 0xcbf2_9ce4_8422_2325u64;
    let mut total_ns: u128 = 0;

    for s in SCENARIOS {
        let mut audio = Audio::silent(&ResourceSource::indexed(Default::default()));
        audio.engine.loaded = true;
        audio.backend_live_for_bench();
        audio.record_heard = false;
        audio.set_listener(listener, 0.3, 0.1);
        audio.engine.registry.add_file(
            "minecraft",
            br#"{"bench.mono44":{"attenuation_distance":16,"sounds":[{"name":"bench/mono44","stream":false}]},"bench.stereo44":{"attenuation_distance":16,"sounds":[{"name":"bench/stereo44","stream":false}]},"bench.mono48":{"attenuation_distance":16,"sounds":[{"name":"bench/mono48","stream":false}]}}"#,
            &|_, _| true,
        );
        audio.insert_cached_sound(
            s.cache_key,
            clip(s.rate, s.source_channels, s.seed),
            s.rate,
            s.source_channels,
        );
        for i in 0..channels_per_scenario {
            let angle = i as f64 * 2.399963; // golden-angle-ish spread
            let dist = 1.0 + (i % 13) as f64 * 1.1;
            let pos = [
                listener[0] + angle.cos() * dist,
                listener[1] + (i % 5) as f64 - 2.0,
                listener[2] + angle.sin() * dist,
            ];
            let instance = SoundInstance::new(
                s.event,
                4, // blocks
                1.0,
                s.pitch,
                horizon_core::random::LegacyRandom::new(i as i64),
                true,
                0,
                Attenuation::Linear,
                pos,
                false,
            );
            audio.play_instance(instance, false);
        }

        let mut buffer = vec![0.0f32; 1024 * s.out_channels];
        let mut hash = 0xcbf2_9ce4_8422_2325u64;
        let start = Instant::now();
        for _ in 0..buffers {
            audio.mix_buffer(&mut buffer, s.out_channels, 48_000);
            for &sample in &buffer {
                hash = hash_step(hash, sample);
            }
        }
        let ns = start.elapsed().as_nanos();
        total_ns += ns;
        total_hash = hash_step(total_hash, (hash & 0xffff_ffff) as u32 as f32);
        println!(
            "scenario={} hash={hash:016x} ns={ns} buffers={buffers} channels={channels_per_scenario}",
            s.name
        );
    }
    println!("hash={total_hash:016x} total_ns={total_ns}");
}

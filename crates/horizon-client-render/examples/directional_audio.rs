//! Offline sound-engine probe for comparison with ALC_SOFT_loopback.
//! No device, sound assets or saved options. Run with:
//! `cargo run -p horizon-client-render --example directional_audio`
use horizon_client_render::{
    audio::Audio,
    resource_source::ResourceSource,
    settings::Settings,
    sound_engine::{Attenuation, SoundInstance, Sounds},
};
use horizon_client_ui::options_ui::Opt;
use horizon_core::random::LegacyRandom;

fn main() {
    let mut audio = Audio::silent(&ResourceSource::indexed(Default::default()));
    audio.engine.loaded = true;
    audio.backend_live_for_bench();
    audio.engine.registry.add_file(
        "minecraft",
        br#"{"probe.impulse":{"sounds":["probe/impulse"]}}"#,
        &|_, _| true,
    );
    let mut settings = Settings::parse("");
    for _ in 0..2 {
        let saved = Settings::parse(&settings.serialize());
        audio.set_directional_audio(saved.directional_audio());
        for rate in [48_000, 44_100, 96_000] {
            let mut impulse = vec![0.0; 256];
            impulse[0] = 1.0;
            audio.insert_cached_sound("minecraft:probe/impulse", impulse, rate, 1);
            let sound = SoundInstance::new(
                "minecraft:probe.impulse",
                4,
                1.0,
                1.0,
                LegacyRandom::new(0),
                false,
                0,
                Attenuation::None,
                [-1.0, 0.0, 0.0], // camera right at yaw 0
                false,
            );
            audio.play_instance(sound, false);
            let mut out = [0.0; 1024];
            for buffer in out.chunks_mut(32) {
                audio.mix_buffer(buffer, 2, rate);
            }
            print!("{rate} Hz directionalAudio={}", saved.directional_audio());
            for ear in 0..2 {
                let (frame, peak) = out[ear..]
                    .iter()
                    .step_by(2)
                    .enumerate()
                    .max_by(|a, b| a.1.abs().total_cmp(&b.1.abs()))
                    .unwrap();
                if *peak == 0.0 {
                    print!(" silent");
                } else {
                    print!(" {frame}:{peak:.8}");
                }
            }
            println!();
        }
        Opt::DirectionalAudio.cycle(&mut settings, false, [854, 480]);
    }
}

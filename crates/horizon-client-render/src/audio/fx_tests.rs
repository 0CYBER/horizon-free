use super::*;

fn sine(hz: f32) -> Vec<f32> {
    (0..48_000)
        .map(|i| (std::f32::consts::TAU * hz * i as f32 / 48_000.0).sin() * 0.5)
        .collect()
}

fn fx_channel(samples: Vec<f32>, at: [f32; 3], looping: bool) -> Channel {
    Channel {
        samples: Some((Arc::new(samples), 48_000, 1)),
        stream: None,
        position: 0.0,
        state: State::Playing,
        gain: 1.0,
        pitch: 1.0,
        linear: None,
        looping,
        at,
        relative: false,
        owner: 0,
        world: 0,
        started: None,
        unmuffled: false,
        played: None,
        rising: false,
        effects: mod_api::SoundEffects::NONE,
        fx: fx::VoiceFx::default(),
        binaural: None,
    }
}

#[test]
fn sound_effects_applied_from_first_frame_and_glides_live() {
    let mut mixer = Mixer::default();
    let mut c = fx_channel(sine(1000.0), [0.0, 0.0, 2.0], true);
    c.effects = mod_api::SoundEffects {
        gain: 0.0,
        ..mod_api::SoundEffects::NONE
    };
    insert(&mut mixer, c);

    let mut out = vec![0.0f32; 512 * 2];
    mix(&mut mixer, &mut out, 2, 48_000);
    assert!(
        out.iter().all(|&s| s == 0.0),
        "a sound started with effects.gain = 0 must be silent from frame 0"
    );

    mixer.channels.get_mut(&1).unwrap().effects.gain = 1.0;
    mix(&mut mixer, &mut out, 2, 48_000);
    let first_quarter_peak = out[..256].iter().fold(0.0f32, |m, s| m.max(s.abs()));
    let last_quarter_peak = out[768..].iter().fold(0.0f32, |m, s| m.max(s.abs()));
    assert!(
        last_quarter_peak > first_quarter_peak * 2.0,
        "live gain change should glide smoothly across the buffer (start={first_quarter_peak}, end={last_quarter_peak})"
    );
}

#[test]
fn shared_reverb_sends_ring_out_and_are_muffled_when_muffle_is_on() {
    let mut mixer = Mixer::default();
    let mut impulse = vec![0.0f32; 48_000];
    for (i, s) in impulse.iter_mut().enumerate().take(256) {
        *s = (std::f32::consts::TAU * 6000.0 * (i as f32) / 48_000.0).sin() * 0.5;
    }
    let mut c = fx_channel(impulse, [0.0, 0.0, 2.0], false);
    c.effects = mod_api::SoundEffects {
        direct: 0.0,
        hall: 0.8,
        ..mod_api::SoundEffects::NONE
    };
    insert(&mut mixer, c);

    let mut buf = vec![0.0f32; 1024 * 2];
    mix(&mut mixer, &mut buf, 2, 48_000);
    mixer.channels.clear();
    assert!(mixer.reverbs.any_active());

    let mut unmuffled_energy = 0.0f32;
    for _ in 0..8 {
        mix(&mut mixer, &mut buf, 2, 48_000);
        unmuffled_energy += buf.iter().map(|s| s * s).sum::<f32>();
    }
    assert!(
        unmuffled_energy > 1e-4,
        "hall reverb tail should ring out after channel stops (energy={unmuffled_energy})"
    );

    let mut muffled_mixer = Mixer::default();
    let mut impulse2 = vec![0.0f32; 48_000];
    for (i, s) in impulse2.iter_mut().enumerate().take(256) {
        *s = (std::f32::consts::TAU * 6000.0 * (i as f32) / 48_000.0).sin() * 0.5;
    }
    let mut c2 = fx_channel(impulse2, [0.0, 0.0, 2.0], false);
    c2.effects = mod_api::SoundEffects {
        direct: 0.0,
        hall: 0.8,
        ..mod_api::SoundEffects::NONE
    };
    insert(&mut muffled_mixer, c2);
    muffled_mixer.muffle.target = [0.0, 1.0];
    muffled_mixer.muffle.current = [0.0, 1.0];
    mix(&mut muffled_mixer, &mut buf, 2, 48_000);
    muffled_mixer.channels.clear();
    let mut muffled_energy = 0.0f32;
    for _ in 0..8 {
        mix(&mut muffled_mixer, &mut buf, 2, 48_000);
        muffled_energy += buf.iter().map(|s| s * s).sum::<f32>();
    }
    assert!(
        muffled_energy < unmuffled_energy * 0.1,
        "reverb tail should be muffled with global muffle (unmuffled={unmuffled_energy}, muffled={muffled_energy})"
    );
}

#[test]
fn a_mono_output_plays_a_sound_with_effects_unpanned() {
    let mut mixer = Mixer::default();
    let mut c = fx_channel(sine(440.0), [-4.0, 0.0, 0.0], true);
    c.effects = mod_api::SoundEffects {
        lowpass: 2000.0,
        room: 0.5,
        ..mod_api::SoundEffects::NONE
    };
    insert(&mut mixer, c);

    let mut out = vec![0.0f32; 1024];
    mix(&mut mixer, &mut out, 1, 48_000);
    let peak = out.iter().fold(0.0f32, |m, s| m.max(s.abs()));
    assert!(
        peak > 0.1,
        "mono output with effects should be audible (peak={peak})"
    );
    assert!(mixer.reverbs.any_active());
}

#[test]
fn huge_buffer_never_grows_reverb_send_buffer() {
    let mut mixer = Mixer::default();
    let mut c = fx_channel(sine(440.0), [0.0, 0.0, 2.0], true);
    c.effects = mod_api::SoundEffects {
        cavern: 0.4,
        ..mod_api::SoundEffects::NONE
    };
    insert(&mut mixer, c);

    let mut huge = vec![0.0f32; 8192 * 2];
    mix(&mut mixer, &mut huge, 2, 48_000);
    for send in &mixer.reverbs.0[&0].sends {
        assert_eq!(send.len(), reverb::SEND_BLOCK_FRAMES);
    }
    assert!(huge.iter().any(|&s| s.abs() > 0.01));
}

fn insert(mixer: &mut Mixer, mut c: Channel) {
    c.fx = fx::VoiceFx::new(c.effects);
    mixer.reverbs.prepare(c.owner, c.effects);
    mixer.channels.insert(1, c);
}

#[test]
fn plain_limiter_uses_the_peak_of_the_whole_callback() {
    let mut mixer = Mixer::default();
    let mut samples = vec![0.5; 2049];
    samples[1800] = 2.0;
    insert(&mut mixer, fx_channel(samples, [0.0; 3], false));
    let mut out = [0.0; 2048];
    mix(&mut mixer, &mut out, 1, 48_000);
    assert_eq!(out[0], 0.25);
    assert_eq!(out[1800], 1.0);
}

fn live_audio() -> Audio {
    let mut audio = Audio::silent(&ResourceSource::indexed(Default::default()));
    audio.engine.loaded = true;
    audio.backend.live = true;
    audio
}

fn play_pcm(audio: &mut Audio, effects: mod_api::SoundEffects) -> InstanceId {
    let sound = mod_api::SoundPlay::ui("test:loop")
        .looping(0)
        .with_effects(effects);
    audio.play_mod_pcm(&sound, Arc::new(vec![0.5; 4096]), 48_000, 1, 0, 0)
}

#[test]
fn invalid_pcm_effects_are_refused_without_a_listener() {
    let mut audio = live_audio();
    let id = play_pcm(
        &mut audio,
        mod_api::SoundEffects {
            gain: f32::NAN,
            ..mod_api::SoundEffects::NONE
        },
    );
    assert!(audio.engine.channel(id).is_none());
}

#[test]
fn pre_render_edits_wait_until_after_the_first_callback_then_glide() {
    for batch in [false, true] {
        let mut audio = live_audio();
        let id = play_pcm(
            &mut audio,
            mod_api::SoundEffects {
                gain: 0.0,
                ..mod_api::SoundEffects::NONE
            },
        );
        let channel = audio.engine.channel(id).unwrap();
        let live = mod_api::SoundEffects::NONE;
        if batch {
            audio
                .backend
                .update_channels(&[(channel, 1.0, 1.0, [0.0; 3], live)]);
        } else {
            audio.backend.set_effects(channel, live);
        }
        let mut mixer = audio.backend.mixer.lock().unwrap();
        let mut out = [0.0; 4096];
        mix(&mut mixer, &mut out, 1, 48_000);
        assert!(out.iter().all(|&s| s == 0.0));
        mix(&mut mixer, &mut out, 1, 48_000);
        assert!((out[1023] - 0.125).abs() < 0.001);
        assert!((out[4095] - 0.5).abs() < 0.001);
    }
}

#[test]
fn a_level_change_drops_only_the_departing_players_tail_and_released_voices() {
    let mut host = live_audio();
    let mut guest = host.share(1);
    let wet = mod_api::SoundEffects {
        direct: 0.0,
        room: 1.0,
        ..mod_api::SoundEffects::NONE
    };
    play_pcm(&mut host, wet);
    play_pcm(&mut guest, wet);
    let mut out = [0.0; 1024];
    mix(&mut host.backend.mixer.lock().unwrap(), &mut out, 1, 48_000);
    guest.stop_all();
    {
        let mut mixer = host.backend.mixer.lock().unwrap();
        mix(&mut mixer, &mut out, 1, 48_000);
        assert!(out.iter().any(|s| s.abs() > 0.001));
        assert!(!mixer.reverbs.0.contains_key(&1));
    }
    host.reload_with(
        &ResourceSource::indexed(Default::default()),
        SoundRegistry::default(),
    );
    mix(&mut host.backend.mixer.lock().unwrap(), &mut out, 1, 48_000);
    assert!(out.iter().all(|&s| s == 0.0));
}

#[test]
fn a_silent_send_does_not_wake_a_bus() {
    let mut mixer = Mixer::default();
    let mut c = fx_channel(vec![0.5; 32], [0.0; 3], true);
    c.effects.gain = 0.0;
    c.effects.room = 1.0;
    insert(&mut mixer, c);
    mix(&mut mixer, &mut [0.0; 512], 1, 48_000);
    assert!(!mixer.reverbs.any_active());
}

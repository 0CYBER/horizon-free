use super::*;
use horizon_assets::resource_source::Resource;

/// A run of backend errors close together is a dead stream; one or two, or errors far apart,
/// are hiccups.
#[test]
fn a_run_of_stream_errors_is_a_dead_stream() {
    use std::time::{Duration, Instant};
    let start = Instant::now();
    let at = |ms: u64| start + Duration::from_millis(ms);
    let mut errors = StreamErrors::default();
    assert!(!errors.dead(at(0)));
    assert!(!errors.dead(at(500)));
    assert!(errors.dead(at(900)));
    // Spread out, they never add up.
    let mut apart = StreamErrors::default();
    for k in 0..10 {
        assert!(!apart.dead(at(k * 2500)), "error {k}");
    }
}

/// A stream that stops on a run of backend errors (ALSA's POLLERR after an underrun) is opened
/// again with the mixer's channels left playing where they were; a device that is gone reloads
/// the output, and wins over a stopped stream whichever came first.
#[test]
fn a_stopped_stream_keeps_its_sounds_and_a_lost_device_does_not() {
    use std::time::{Duration, Instant};
    let start = Instant::now();
    let at = |ms: u64| start + Duration::from_millis(ms);
    let mut m = Mixer::default();
    m.channels
        .insert(1, channel(sine(440.0), None, [0.0; 3], true));
    let mut data = [0.0f32; 512];
    mix(&mut m, &mut data, 2, 48_000);
    let played = m.channels[&1].position;
    assert!(played > 0.0);
    // One hiccup is nothing; a run of them stops the stream.
    m.stream_error(false, at(0));
    assert_eq!(m.lost, None);
    m.stream_error(false, at(10));
    m.stream_error(false, at(20));
    assert_eq!(m.lost, Some(Lost::Stream));
    assert!(
        !m.take_lost_device(),
        "a stopped stream is not a lost device"
    );
    assert!(m.take_stopped_stream());
    assert_eq!(m.lost, None);
    assert!(!m.take_stopped_stream(), "taken once");
    // The next stream mixes the same channel on from where it was.
    assert_eq!(m.channels[&1].state, State::Playing);
    assert_eq!(m.channels[&1].position, played);
    mix(&mut m, &mut data, 2, 48_000);
    assert!(m.channels[&1].position > played);
    // The device going away after (or before) the stream stopped: the output is reloaded.
    for device_first in [false, true] {
        let mut m = Mixer::default();
        if device_first {
            m.stream_error(true, at(0));
        }
        for k in 1..=5 {
            m.stream_error(false, at(k * 10));
        }
        m.stream_error(true, at(100));
        assert_eq!(m.lost, Some(Lost::Device));
        assert!(!m.take_stopped_stream());
        assert!(m.take_lost_device());
        assert_eq!(m.lost, None);
    }
}

/// Each stream stopped on underruns doubles the next one's buffer, from the short 1024
/// frames to 4096; a lost device doesn't.
#[test]
fn a_stream_stopped_on_underruns_reopens_with_a_longer_buffer() {
    use std::time::Instant;
    assert_eq!(buffer_frames(0), SHORT_BUFFER);
    assert_eq!(buffer_frames(1), 2048);
    assert_eq!(buffer_frames(2), LONGEST_BUFFER);
    assert_eq!(buffer_frames(40), LONGEST_BUFFER);
    let mut m = Mixer::default();
    let mut frames = Vec::new();
    for _ in 0..4 {
        // A reopened stream starts with no errors (`open_device`).
        m.stream_errors = StreamErrors::default();
        for _ in 0..StreamErrors::DEAD_AFTER {
            m.stream_error(false, Instant::now());
        }
        assert!(m.take_stopped_stream());
        frames.push(buffer_frames(m.buffer_steps));
    }
    assert_eq!(frames, [2048, 4096, 4096, 4096]);
    assert_eq!(m.buffer_steps, 2, "the steps stop at the longest buffer");
    let mut lost = Mixer::default();
    lost.stream_error(true, Instant::now());
    assert!(lost.take_lost_device());
    assert_eq!(lost.buffer_steps, 0);
}

/// A failed reopening is tried again every two seconds, five more times, then given up.
#[test]
fn a_failed_reopening_retries_a_few_times_then_stops() {
    let mut reopen = Reopen::default();
    assert!(!reopen.due(), "nothing to retry while the output plays");
    assert!(reopen.failed(false));
    let mut tries = 0;
    for _ in 0..1000 {
        if reopen.due() {
            tries += 1;
            if !reopen.failed(true) {
                break;
            }
        }
    }
    assert_eq!(tries, Reopen::TRIES);
    assert_eq!(reopen, Reopen::default());
    // The next lost device starts a fresh run.
    assert!(reopen.failed(false));
    assert_eq!(reopen.tries, Reopen::TRIES);
}

/// An output refused at the start is really asked for again, and stays due when refused once more.
#[cfg(feature = "audio")]
#[test]
fn an_output_refused_at_the_start_is_opened_by_a_retry() {
    let mut audio = Audio::silent(&ResourceSource::indexed(Default::default()));
    audio.reopen = Reopen::first();
    let (asked_tx, asked) = std::sync::mpsc::channel();
    let opened = audio.reopen_output_with(true, move |_, _| {
        asked_tx.send(()).unwrap();
        Err("refused again".into())
    });
    assert!(asked.try_recv().is_ok(), "the retry opens the output");
    assert!(!opened);
    let due = (0..1000).filter(|_| audio.reopen.due()).count();
    assert!(due > 0, "the next try is still to come");
}

#[test]
fn reload_isolates_pending_decodes_from_the_new_resource_cache() {
    let source = ResourceSource::indexed(Default::default());
    let mut audio = Audio::silent(&source);
    let old = audio.backend.cache.clone();
    old.lock().unwrap().insert("old".into(), None);
    audio.reload(&source);
    assert!(!Arc::ptr_eq(&old, &audio.backend.cache));
    old.lock().unwrap().insert("late".into(), None);
    assert!(audio.backend.cache.lock().unwrap().entries.is_empty());
}

#[test]
#[ignore = "daily"]
fn archive_sound_decodes_like_the_original_without_unpacking() {
    use std::io::Write;
    let prepared =
        std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").expect("resources"));
    let source = ResourceSource::directory(prepared);
    let name = source
        .list("assets/minecraft/sounds/")
        .into_iter()
        .find(|name| name.ends_with(".ogg"))
        .expect("imported ogg");
    let bytes = source.read(&name).unwrap();
    let original = decode(&source, &name, DecodeLimits::STATIC, &Mutex::default())
        .expect("vanilla ogg decodes");
    assert!(!original.0.is_empty());
    let folder = std::env::temp_dir().join(format!(
        "horizon-archive-sound-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir(&folder).unwrap();
    let jar = folder.join("sound.jar");
    let mut writer = zip::ZipWriter::new(std::fs::File::create(&jar).unwrap());
    writer
        .start_file(&name, zip::write::SimpleFileOptions::default())
        .unwrap();
    writer.write_all(&bytes).unwrap();
    writer.finish().unwrap();
    let archive = ResourceSource::archive(&jar).unwrap();
    std::fs::remove_file(&jar).unwrap();
    let archived = decode(&archive, &name, DecodeLimits::STATIC, &Mutex::default())
        .expect("retained archive ogg decodes");
    assert_eq!(archived, original);
    assert_eq!(std::fs::read_dir(&folder).unwrap().count(), 0);
    std::fs::remove_dir(&folder).unwrap();
}

#[test]
fn explicit_category_seed_does_not_advance_local_sound_random() {
    let source = ResourceSource::indexed(Default::default());
    let mut audio = Audio::silent(&source);
    let mut expected = audio.random.clone();
    audio.capture = Some(Vec::new());
    audio.play_on_seeded(
        8,
        "minecraft:entity.cow.ambient",
        Some([1.0; 3]),
        0.5,
        1.5,
        -17,
    );
    assert_eq!(audio.random.next_long(), expected.next_long());
    let capture = audio.capture.as_ref().unwrap();
    assert_eq!(capture.len(), 1);
    assert_eq!(capture[0].source, 8);
    assert_eq!(capture[0].position, [1.0; 3]);
    assert_eq!((capture[0].volume, capture[0].pitch), (0.5, 1.5));
    // A local request reserves one draw before dispatch, and playback reuses it.
    let seed = audio.next_sound_seed();
    assert_eq!(seed, expected.next_long());
    audio.play_on_seeded(
        7,
        "minecraft:entity.player.swim",
        Some([0.0; 3]),
        1.0,
        1.0,
        seed,
    );
    assert_eq!(audio.random.next_long(), expected.next_long());
}

#[test]
fn level_capture_keeps_order_category_entity_and_actor_exclusion() {
    let mut audio = Audio::silent(&horizon_assets::resource_source::ResourceSource::directory(
        (Path::new("/nonexistent/horizon-entity-sound-test")).to_path_buf(),
    ));
    audio.capture = Some(Vec::new());
    let mut expected = audio.random.clone();
    audio.play_on(
        7,
        "minecraft:block.amethyst_block.chime",
        Some([1.0; 3]),
        0.5,
        1.0,
    );
    let entity = crate::sound_engine::SoundEntity::new(37, [2.123456789, 64.0, -3.0], false);
    audio.play_bound(
        "minecraft:block.amethyst_block.chime",
        6,
        2.0,
        1.2,
        entity,
        Some(17),
    );
    let sounds = audio.capture.as_ref().unwrap();
    assert_eq!(sounds.len(), 2);
    assert_eq!(
        (sounds[0].source, sounds[0].entity, sounds[0].except_entity),
        (7, None, None)
    );
    let bound = &sounds[1];
    assert_eq!(
        (bound.source, bound.entity, bound.except_entity),
        (6, Some(37), Some(17))
    );
    assert_eq!(bound.position, [2.123456789, 64.0, -3.0]);
    assert_eq!((bound.volume, bound.pitch), (2.0, 1.2));
    expected.next_long();
    expected.next_long();
    assert_eq!(audio.random.next_long(), expected.next_long());
}

#[test]
fn entity_sound_packets_neither_rebroadcast_nor_advance_the_local_seed_generator() {
    let mut audio = Audio::silent(&horizon_assets::resource_source::ResourceSource::directory(
        (Path::new("/nonexistent/horizon-entity-sound-test")).to_path_buf(),
    ));
    audio.capture = Some(Vec::new());
    let mut expected = audio.random.clone();
    let entity = crate::sound_engine::SoundEntity::new(7, [1.0, 2.0, 3.0], false);
    audio.play_entity_seeded("minecraft:fixture.bound", 6, 0.7, 1.2, 42, entity);
    assert!(audio.capture.as_ref().unwrap().is_empty());
    assert_eq!(audio.random.next_long(), expected.next_long());
}
#[test]
fn removal_marks_only_existing_references_to_that_entity() {
    use crate::sound_engine::SoundEntity;
    let mut audio = Audio::silent(&horizon_assets::resource_source::ResourceSource::directory(
        (Path::new("/nonexistent/horizon-entity-sound-test")).to_path_buf(),
    ));
    let old = SoundEntity::new(7, [0.0; 3], false);
    let other = SoundEntity::new(8, [0.0; 3], false);
    for entity in [old.clone(), other.clone()] {
        audio.engine.add(
            SoundInstance::entity_bound(
                "minecraft:fixture.bound",
                6,
                1.0,
                1.0,
                LegacyRandom::new(42),
                entity,
            ),
            true,
        );
    }
    audio.remove_sound_entity(7);
    let replacement = SoundEntity::new(7, [10.0; 3], false);
    assert!(old.state().removed);
    assert!(!other.state().removed);
    assert!(!replacement.state().removed);
}

#[test]
fn button_click_uses_vanilla_ui_parameters_without_advancing_world_random() {
    let mut audio = Audio::silent(&horizon_assets::resource_source::ResourceSource::directory(
        (Path::new("/nonexistent/horizon-test-assets")).to_path_buf(),
    ));
    audio.engine.registry.add_file(
        "minecraft",
        br#"{"ui.button.click":{"sounds":["gui/button"]}}"#,
        &|_, _| true,
    );
    // Exercise the mixer without opening an output device. Seed the cache so
    // start attaches synchronously and never races a decoder thread.
    audio.backend.cache.lock().unwrap().insert(
        "minecraft:gui/button".to_owned(),
        Some((Arc::new(vec![0.0; 64]), 48_000, 1)),
    );
    audio.engine.loaded = true;
    audio.backend.live = true;
    let mut random = audio.random.clone();
    audio.play_button_click();
    let instance = audio.engine.instance(1).expect("click reached the engine");
    assert_eq!(instance.identifier, "minecraft:ui.button.click");
    assert_eq!(instance.source, crate::sound_engine::UI);
    assert_eq!(instance.volume, 0.25);
    assert_eq!(instance.pitch, 1.0);
    assert_eq!(instance.attenuation, Attenuation::None);
    assert_eq!(instance.position, [0.0; 3]);
    assert!(instance.relative);
    assert!(!instance.looping);
    assert_eq!(audio.random.next_long(), random.next_long());
    audio.pause();
    assert_eq!(
        audio.backend.mixer.lock().unwrap().channels[&1].state,
        State::Playing
    );
    audio.stop_all();
}

/// A client mod's `SoundPlay` reaches the engine as it says: an interface sound at once,
/// at the listener; a positioned, looping one on its own source, queued `after` ticks.
#[test]
fn a_mod_sound_plays_as_its_sound_play_says() {
    use mod_api::{SoundPlay, SoundSource};
    let mut audio = Audio::silent(&horizon_assets::resource_source::ResourceSource::directory(
        (Path::new("/nonexistent/horizon-test-assets")).to_path_buf(),
    ));
    audio.engine.registry.add_file(
        "minecraft",
        br#"{"ui.button.click":{"sounds":["gui/button"]}}"#,
        &|_, _| true,
    );
    audio.engine.registry.add_file(
        "mymod",
        br#"{"boom":{"sounds":["mymod:boom"]}}"#,
        &|_, _| true,
    );
    audio.engine.loaded = true;
    audio.backend.live = true;

    audio.play_mod_sound(
        &SoundPlay::ui("minecraft:ui.button.click").with_volume(0.5),
        0,
    );
    let click = audio
        .engine
        .instance(1)
        .expect("the click reached the engine");
    assert_eq!(click.source, crate::sound_engine::UI);
    assert_eq!((click.volume, click.pitch), (0.5, 1.0));
    assert_eq!(click.attenuation, Attenuation::None);
    assert!(click.relative && !click.looping);
    assert_eq!(audio.engine.census()["queued"], 0);

    let boom = SoundPlay::at("mymod:boom", SoundSource::Hostile, [1.0, 64.0, 2.0])
        .with_pitch(1.5)
        .looping(20);
    audio.play_mod_sound(&boom, 40);
    let queued = audio
        .engine
        .instance(2)
        .expect("the boom is held for later");
    assert_eq!(queued.source, SoundSource::Hostile as usize);
    assert_eq!(queued.position, [1.0, 64.0, 2.0]);
    assert_eq!((queued.pitch, queued.delay), (1.5, 20));
    assert_eq!(queued.attenuation, Attenuation::Linear);
    assert!(queued.looping && !queued.relative);
    assert_eq!(audio.engine.census()["queued"], 1, "it waits its 40 ticks");
    audio.stop_all();
}

fn channel(samples: Vec<f32>, linear: Option<f32>, at: [f32; 3], looping: bool) -> Channel {
    Channel {
        samples: Some((Arc::new(samples), 48_000, 1)),
        stream: None,
        position: 0.0,
        state: State::Playing,
        gain: 1.0,
        pitch: 1.0,
        linear,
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
/// A channel whose buffer is interleaved stereo.
fn stereo_channel(samples: Vec<f32>, linear: Option<f32>, at: [f32; 3], looping: bool) -> Channel {
    let mut c = channel(Vec::new(), linear, at, looping);
    c.samples = Some((Arc::new(samples), 48_000, 2));
    c
}
#[test]
fn decoded_sounds_stay_within_the_budget_least_recently_used_out() {
    let mut cache = SoundCache::default();
    let quarter = CACHE_BYTES / 4 / std::mem::size_of::<f32>();
    let sound = || Some((Arc::new(vec![0.0f32; quarter]), 44100, 1));
    for key in ["a", "b", "c", "d"] {
        cache.insert(key.into(), sound());
    }
    assert!(cache.get("a").is_some());
    cache.insert("e".into(), sound());
    assert!(cache.bytes <= CACHE_BYTES);
    assert!(
        cache.get("b").is_none(),
        "the least recently used goes first"
    );
    assert!(cache.get("a").is_some() && cache.get("e").is_some());
    // A failed load is remembered without counting.
    cache.insert("missing".into(), None);
    assert_eq!(cache.get("missing"), Some(None));
}
#[test]
fn output_stays_off_on_a_virtual_screen_unless_asked() {
    let env = |pairs: &'static [(&'static str, &'static str)]| {
        move |name: &str| {
            pairs
                .iter()
                .find(|(k, _)| *k == name)
                .map(|(_, v)| std::ffi::OsString::from(*v))
        }
    };
    assert!(output_disabled(env(&[("WAYLAND_DISPLAY", "wayland-1")])).is_none());
    assert!(output_disabled(env(&[])).is_none());
    const VSCREEN: &str = "/run/user/1000/vscreen/main/wayland-1";
    assert!(output_disabled(env(&[("WAYLAND_DISPLAY", VSCREEN)])).is_some());
    assert!(
        output_disabled(env(&[("WAYLAND_DISPLAY", VSCREEN), ("HORIZON_AUDIO", "1")])).is_none()
    );
    assert!(output_disabled(env(&[("HORIZON_NO_AUDIO", "1"), ("HORIZON_AUDIO", "1")])).is_some());
}
#[test]
#[cfg(feature = "audio")]
fn buffer_size_override_and_defaults() {
    let env = |pairs: &'static [(&'static str, &'static str)]| {
        move |name: &str| {
            pairs
                .iter()
                .find(|(k, _)| *k == name)
                .map(|(_, v)| std::ffi::OsString::from(*v))
        }
    };
    let range = (256, 4096);
    assert_eq!(
        target_buffer_size(range, 0, env(&[("HORIZON_AUDIO_BUFFER", "default")])),
        Some(cpal::BufferSize::Default)
    );
    assert_eq!(
        target_buffer_size(range, 0, env(&[("HORIZON_AUDIO_BUFFER", "2048")])),
        Some(cpal::BufferSize::Fixed(2048))
    );
    assert_eq!(
        target_buffer_size(range, 0, env(&[("HORIZON_AUDIO_BUFFER", "100")])),
        Some(cpal::BufferSize::Fixed(256))
    );
    assert_eq!(
        target_buffer_size(range, 0, env(&[("HORIZON_AUDIO_BUFFER", "10000")])),
        Some(cpal::BufferSize::Fixed(4096))
    );
    #[cfg(target_os = "linux")]
    assert_eq!(
        target_buffer_size(range, 0, env(&[])),
        Some(cpal::BufferSize::Fixed(1024))
    );
    #[cfg(not(target_os = "linux"))]
    assert_eq!(target_buffer_size(range, 0, env(&[])), None);
    // After the stream stopped on underruns: twice as long each time, within the device's
    // range; an override stays as given.
    #[cfg(target_os = "linux")]
    {
        assert_eq!(
            target_buffer_size(range, 1, env(&[])),
            Some(cpal::BufferSize::Fixed(2048))
        );
        assert_eq!(
            target_buffer_size(range, 9, env(&[])),
            Some(cpal::BufferSize::Fixed(4096))
        );
        assert_eq!(
            target_buffer_size((256, 3000), 2, env(&[])),
            Some(cpal::BufferSize::Fixed(3000))
        );
    }
    assert_eq!(
        target_buffer_size(range, 2, env(&[("HORIZON_AUDIO_BUFFER", "512")])),
        Some(cpal::BufferSize::Fixed(512))
    );
}
#[test]
fn linear_attenuation_reaches_zero_at_the_max_distance() {
    assert_eq!(distance_gain(None, 100.0), 1.0);
    assert_eq!(distance_gain(Some(16.0), 0.0), 1.0);
    assert_eq!(distance_gain(Some(16.0), 8.0), 0.5);
    assert_eq!(distance_gain(Some(16.0), 16.0), 0.0);
    assert_eq!(distance_gain(Some(16.0), 40.0), 0.0);
}

#[test]
fn overlapping_voices_are_limited_without_flattening_or_changing_stereo_balance() {
    let mut m = Mixer::default();
    let wave = vec![0.25, 0.5, 0.75, 1.0, -1.0, -0.75, -0.5, -0.25, 0.0];
    for id in 1..=4 {
        m.channels
            .insert(id, channel(wave.clone(), None, [-1.0, 0.0, 0.0], false));
    }
    let mut data = [0.0; 16];
    mix(&mut m, &mut data, 2, 48_000);
    // West of a listener facing south: fully on the right.
    for (frame, sample) in data.as_chunks::<2>().0.iter().zip(wave) {
        assert!(frame[0].abs() < 1e-6, "{frame:?}");
        assert!((frame[1] - sample).abs() < 1e-6, "{frame:?}");
    }
    assert!(data.iter().all(|s| s.abs() <= 1.0));
}

#[test]
fn limiter_leaves_quiet_audio_alone_and_recovers_across_callbacks() {
    let mut m = Mixer::default();
    m.channels
        .insert(1, channel(vec![0.25; 2], None, [0.0; 3], true));
    let quiet = 0.25 * stereo_gains(0.0, 0.0, 1.0)[0];
    let mut data = [0.0; 16];
    mix(&mut m, &mut data, 2, 48_000);
    assert_eq!(data, [quiet; 16]);

    for id in 2..=5 {
        m.channels
            .insert(id, channel(vec![1.0; 2], None, [0.0; 3], true));
    }
    mix(&mut m, &mut data, 2, 48_000);
    assert!(data.iter().all(|s| s.abs() <= 1.0));
    m.channels.retain(|&id, _| id == 1);
    let mut recovery = vec![0.0; 2 * 48_000];
    mix(&mut m, &mut recovery, 2, 48_000);
    assert!(recovery[0] > 0.0 && recovery[0] < 0.1);
    assert!(recovery.windows(2).all(|w| w[1] >= w[0]));
    assert_eq!(*recovery.last().unwrap(), quiet);
}

#[test]
fn sources_play_attenuated_then_stop_or_loop() {
    let mut m = Mixer::default();
    m.channels
        .insert(1, channel(vec![1.0; 4], Some(16.0), [8.0, 0.0, 0.0], false));
    m.channels
        .insert(2, channel(vec![1.0; 4], None, [0.0; 3], true));
    let mut data = [0.0f32; 16];
    mix(&mut m, &mut data, 2, 48_000);
    assert_eq!(m.channels[&1].state, State::Stopped);
    assert_eq!(m.channels[&2].state, State::Playing);
    // Mono sum of the two at the first frame: the far one is half as loud.
    let first = data[0] + data[1];
    assert!(first > 1.4 && first < 3.1, "{first}");
}

#[test]
fn stereo_panning_matches_openal_soft() {
    // OpenAL Soft 1.25.2 (LWJGL 3.4.3's macOS build), stereo loopback
    // device with vanilla's attributes, 1 kHz sine 4 blocks away.
    let cases = [
        ((0.0, 0.0, 1.0), [0.5957, 0.5957]),
        ((-1.0, 0.0, 0.0), [1.0, 0.0]),
        ((1.0, 0.0, 0.0), [0.0, 1.0]),
        ((0.0, 0.0, -1.0), [0.4043, 0.4043]),
        ((0.0, 1.0, 0.0), [0.5, 0.5]),
        ((0.0, -1.0, 0.0), [0.5, 0.5]),
        ((-1.0, 0.0, 1.0), [0.9985, 0.0747]),
        ((-1.0, 0.0, -1.0), [0.7859, 0.0788]),
        ((0.0, 0.0, 0.0), [0.5957, 0.5957]),
    ];
    for ((right, up, forward), expected) in cases {
        let gains = stereo_gains(right, up, forward);
        for (g, e) in gains.into_iter().zip(expected) {
            assert!((g - e).abs() < 1e-4, "{right} {up} {forward}: {gains:?}");
        }
    }
}

/// Peak frame and signed amplitude from OpenAL Soft 1.25.2's stereo
/// ALC_SOFT_loopback, float mono unit impulse, HRTF on, limiter off.
#[test]
fn directional_audio_matches_openal_loopback() {
    for (rate, at, expected) in [
        (48_000, [-1., 0., 0.], [(41, 0.0897553), (1, 0.5347016)]),
        (44_100, [-1., 0., 0.], [(37, 0.0916212), (1, 0.5072676)]),
        (96_000, [-1., 0., 0.], [(54, 0.0918561), (2, 0.5347109)]),
        (48_000, [0., 0., 1.], [(27, 0.2986616); 2]),
        (48_000, [0., 0., -1.], [(19, 0.2096281); 2]),
        (48_000, [0., 1., 0.], [(8, 0.2767663); 2]),
        (48_000, [0., -1., 0.], [(8, 0.3461636); 2]),
        (48_000, [-1., 0.5, 2.], [(31, 0.1608168), (17, 0.4221221)]),
    ] {
        let mut m = Mixer::default();
        let mut impulse = channel(vec![1.0], None, at, false);
        impulse.samples.as_mut().unwrap().1 = rate;
        m.channels.insert(1, impulse);
        m.hrtf.enabled = true;
        m.prepare_hrtf(2, rate);
        let mut output = [0.0; 512];
        // The source is already over when the far ear receives the impulse.
        for buffer in output.chunks_mut(14) {
            mix(&mut m, buffer, 2, rate);
        }
        for (ear, (index, level)) in expected.into_iter().enumerate() {
            let (i, &v) = output[ear..]
                .iter()
                .step_by(2)
                .enumerate()
                .max_by(|a, b| a.1.abs().total_cmp(&b.1.abs()))
                .unwrap();
            assert_eq!(i, index, "{rate} Hz, {at:?}, ear {ear}");
            assert!(
                (v - level).abs() < 1e-5,
                "{rate} Hz, {at:?}, ear {ear}: {v}"
            );
        }
    }
}

#[test]
fn directional_audio_uses_the_nearest_camera_and_keeps_stereo_direct() {
    let mut m = Mixer::default();
    m.listeners.insert(1, ([9., 0., 0.], 180., 0.));
    // Put the positional impulse one frame after the direct stereo sample.
    m.channels
        .insert(1, channel(vec![0., 1.], Some(2.), [10., 0., 0.], false));
    m.channels.insert(
        2,
        stereo_channel(vec![0.4, -0.3, 0., 0.], None, [0.; 3], false),
    );
    m.hrtf.enabled = true;
    m.prepare_hrtf(2, 48_000);
    let mut output = [0.0; 256];
    mix(&mut m, &mut output, 2, 48_000);
    assert_eq!(&output[..2], &[0.4, -0.3]);
    // The guest faces north and the source is east (right), at half gain.
    assert!((output[5] - 0.5347016 * 0.5).abs() < 1e-5);
    assert!((output[84] - 0.0897553 * 0.5).abs() < 1e-5);
}

#[test]
fn directional_audio_switches_a_playing_channel_back_to_plain_panning() {
    let mut audio = Audio::silent(&ResourceSource::indexed(Default::default()));
    let mut samples = vec![0.0; 384];
    for i in [0, 128, 256] {
        samples[i] = 1.0;
    }
    audio
        .backend
        .mixer
        .lock()
        .unwrap()
        .channels
        .insert(1, channel(samples, None, [0., 0., 1.], false));
    let mut plain = [0.; 256];
    audio.mix_buffer(&mut plain, 2, 48_000);
    assert_eq!(&plain[..2], &[0.5956608; 2]);
    let mut out = [0.; 256];
    audio.set_directional_audio(true);
    audio.mix_buffer(&mut out, 2, 48_000);
    assert!((out[54] - 0.2986616).abs() < 1e-5);
    audio.set_directional_audio(false);
    audio.mix_buffer(&mut out, 2, 48_000);
    assert_eq!(out, plain);
}

#[test]
fn directional_audio_a_turn_crossfades_without_losing_the_delayed_ear() {
    let mut m = Mixer::default();
    let mut samples = vec![0.; 400];
    samples[0] = 1.;
    samples[1] = 0.5;
    samples[200] = 1.;
    m.channels
        .insert(1, channel(samples, None, [-1., 0., 0.], false));
    m.hrtf.enabled = true;
    m.prepare_hrtf(2, 48_000);
    let mut output = [0.0; 640];
    mix(&mut m, &mut output[..2], 2, 48_000);
    m.listener_yaw = 180.;
    mix(&mut m, &mut output[2..], 2, 48_000);
    // Two adjacent impulses still reach the old far ear, not the new near ear.
    assert_eq!(output[2], 0.);
    assert!(output[82].abs() > 0.01);
    assert!((output[400 + 2] - 0.5347016).abs() < 1e-5);
    assert!((output[400 + 83] - 0.0897553).abs() < 1e-5);
}

#[test]
fn stereo_sounds_play_direct_without_panning_or_distance() {
    // OpenAL Soft plays a multi-channel buffer direct (its non-spatialized path), so vanilla's
    // stereo music and records keep their own left/right mix at full volume whichever way the
    // camera faces and however far it is. Only mono buffers are panned and attenuated.
    let wave = [0.1, -0.2, 0.3, -0.4, 0.5, -0.6]; // three stereo frames
    let expected = [wave[0], wave[1], wave[2], wave[3]];
    for (yaw, at, linear, listener) in [
        (0.0, [100.0, 0.0, 0.0], Some(16.0), [0.0; 3]),
        (180.0, [0.0, 0.0, -100.0], Some(16.0), [0.0; 3]),
        (90.0, [2.0, 1.0, -3.0], Some(16.0), [5.0, 60.0, 5.0]),
        (0.0, [0.0, 0.0, 0.0], None, [0.0; 3]),
    ] {
        let mut m = Mixer {
            listener,
            listener_yaw: yaw,
            ..Mixer::default()
        };
        m.channels
            .insert(1, stereo_channel(wave.to_vec(), linear, at, false));
        let mut data = [0.0; 4];
        mix(&mut m, &mut data, 2, 48_000);
        assert_eq!(data, expected, "yaw {yaw}, source {at:?}");
    }
}

#[test]
fn panning_follows_the_camera_rotation() {
    let gains = |yaw: f32, pitch: f32, at: [f32; 3]| {
        let mut m = Mixer {
            listener_yaw: yaw,
            listener_pitch: pitch,
            ..Mixer::default()
        };
        m.channels.insert(1, channel(vec![1.0; 4], None, at, true));
        let mut data = [0.0; 2];
        mix(&mut m, &mut data, 2, 48_000);
        data
    };
    let close = |a: [f32; 2], b: [f32; 2]| (a[0] - b[0]).abs() < 1e-4 && (a[1] - b[1]).abs() < 1e-4;
    // Facing south (yaw 0), east is on the left; facing north, on the right.
    assert!(close(gains(0.0, 0.0, [1.0, 0.0, 0.0]), [1.0, 0.0]));
    assert!(close(gains(180.0, 0.0, [1.0, 0.0, 0.0]), [0.0, 1.0]));
    // Looking straight down, a source below is ahead and one south is above.
    assert!(close(gains(0.0, 90.0, [0.0, -1.0, 0.0]), [0.5957, 0.5957]));
    assert!(close(gains(0.0, 90.0, [0.0, 0.0, 1.0]), [0.5, 0.5]));
}

/// Mixes 150 ms, so a level that changed has glided to where it goes (`GAIN_GLIDE`).
fn settle(m: &mut Mixer) {
    let mut scratch = vec![0.0; 7200 * 2];
    mix(m, &mut scratch, 2, 48_000);
}

#[test]
fn splitscreen_sounds_are_heard_from_the_nearest_camera() {
    // P1 far away, a second player beside the source: heard at full gain, centred.
    let mut m = Mixer {
        listener: [100.0, 0.0, 0.0],
        ..Mixer::default()
    };
    m.listeners.insert(1, ([0.0, 0.0, 1.0], 0.0, 0.0));
    m.channels
        .insert(1, channel(vec![1.0; 4], Some(16.0), [0.0, 0.0, 2.0], true));
    let mut data = [0.0; 2];
    mix(&mut m, &mut data, 2, 48_000);
    assert!(
        data[0] > 0.5 && (data[0] - data[1]).abs() < 1e-4,
        "{data:?}"
    );
    // Alone, P1 would not hear it: 100 blocks past its 16 (once its level has glided out).
    m.listeners.clear();
    settle(&mut m);
    let mut data = [0.0; 2];
    mix(&mut m, &mut data, 2, 48_000);
    assert_eq!(data, [0.0; 2]);
}

#[test]
fn a_shared_listener_registers_even_in_the_hosts_world() {
    let mut host = Audio::silent(&horizon_assets::resource_source::ResourceSource::directory(
        (Path::new("/nonexistent/horizon-test-audio")).to_path_buf(),
    ));
    host.set_world("minecraft:overworld");
    let mut guest = host.share(1);
    guest.set_world("minecraft:overworld");
    guest.set_listener([1.0, 2.0, 3.0], 0.0, 0.0);
    let id = guest.backend.create(false).unwrap();
    let mixer = host.backend.mixer.lock().unwrap();
    let overworld = mixer
        .world_names
        .iter()
        .position(|w| w == "minecraft:overworld");
    let overworld = overworld.map(|i| i as u32 + 1);
    assert_eq!(mixer.worlds.get(&1).copied(), overworld);
    assert_eq!(Some(mixer.channels[&id].world), overworld);
}

#[test]
fn cameras_in_other_dimensions_cannot_hear_a_source() {
    let mut m = Mixer {
        listener: [100.0, 0.0, 0.0],
        ..Default::default()
    };
    m.listeners.insert(1, ([0.0, 0.0, 1.0], 0.0, 0.0));
    let nether = m.world_id("nether");
    m.worlds.insert(1, nether);
    m.channels
        .insert(1, channel(vec![1.0; 4], Some(16.0), [0.0, 0.0, 2.0], true));
    let mut data = [0.0; 2];
    mix(&mut m, &mut data, 2, 48_000);
    assert_eq!(
        data, [0.0; 2],
        "nearby Nether camera must not hear Overworld source"
    );
    m.channels.get_mut(&1).unwrap().world = nether;
    settle(&mut m);
    mix(&mut m, &mut data, 2, 48_000);
    assert!(data[0] > 0.5, "same-world camera must hear source");
    let end = m.world_id("end");
    m.worlds.insert(1, end);
    settle(&mut m);
    data.fill(0.0);
    mix(&mut m, &mut data, 2, 48_000);
    assert_eq!(data, [0.0; 2], "no listener remains in source's world");
}

#[test]
fn sounds_in_a_world_without_listeners_finish_while_inaudible() {
    let mut mixer = Mixer::default();
    let mut source = channel(vec![1.0; 4], None, [0.0; 3], false);
    let nether = mixer.world_id("nether");
    source.world = nether;
    mixer.channels.insert(1, source);
    let mut data = [0.0; 4];
    mix(&mut mixer, &mut data, 2, 48_000);
    assert_eq!(data, [0.0; 4]);
    assert!(mixer.channels[&1].position > 0.0);
    mix(&mut mixer, &mut data, 2, 48_000);
    assert_eq!(mixer.channels[&1].state, State::Stopped);
    mixer.worlds.insert(0, nether);
    mix(&mut mixer, &mut data, 2, 48_000);
    assert_eq!(data, [0.0; 4], "returning must not resume the old one-shot");
}

/// A sound of one frame or none, heard or not, looping or not, stops at its first
/// buffer as the mixing loop stops it: none stays playing (and holds its channel).
#[test]
fn sounds_too_short_to_mix_stop_even_unheard() {
    for (samples, looping) in [(vec![], false), (vec![1.0], false), (vec![1.0], true)] {
        let mut mixer = Mixer::default();
        let mut source = channel(samples.clone(), None, [0.0; 3], looping);
        source.gain = 0.0;
        mixer.channels.insert(1, source);
        let mut data = [0.0; 4];
        mix(&mut mixer, &mut data, 2, 48_000);
        assert_eq!(
            mixer.channels[&1].state,
            State::Stopped,
            "{samples:?} {looping}"
        );
    }
}

#[test]
fn variants_of_one_sound_are_the_same_sound() {
    assert_eq!(
        variantless("minecraft:mob/creeper/say1.ogg"),
        "minecraft:mob/creeper/say"
    );
    assert_eq!(
        variantless("minecraft:step/grass6.ogg"),
        "minecraft:step/grass"
    );
    assert_eq!(
        variantless("minecraft:random/click.ogg"),
        "minecraft:random/click"
    );
}

#[test]
fn another_players_copy_of_a_sound_is_dropped() {
    let mixer = Arc::new(Mutex::new(Mixer::default()));
    // One other player shares the output.
    let shares = Arc::new(std::sync::atomic::AtomicUsize::new(1));
    let backend = |owner| MixerBackend {
        mixer: mixer.clone(),
        root: ResourceSource::indexed(Default::default()),
        cache: Arc::default(),
        decoder: None,
        stream_workers: Arc::default(),
        next: (u64::from(owner)) << 40,
        live: true,
        owner,
        world: 0,
        shares: shares.clone(),
        mod_pcm: HashMap::new(),
        mod_pcm_next: 0,
    };
    let (mut p1, mut p2) = (backend(0), backend(1));
    // P2 is listening (its camera is in the mixer), so two players share the speakers.
    mixer
        .lock()
        .unwrap()
        .listeners
        .insert(1, ([0.0; 3], 0.0, 0.0));
    let started = |b: &mut MixerBackend, at: [f64; 3]| {
        let id = b.create(false).unwrap();
        b.set_position(id, at);
        !b.duplicate(id, ("minecraft", "mob/creeper/say1.ogg"))
    };
    assert!(started(&mut p1, [5.0, 64.0, 5.0]));
    // P2's client got the same sound at the same place: one copy plays.
    assert!(!started(&mut p2, [5.2, 64.0, 5.0]));
    // Elsewhere, or P1's own second one, it is a sound of its own.
    assert!(started(&mut p2, [40.0, 64.0, 5.0]));
    assert!(started(&mut p1, [5.0, 64.0, 5.0]));
    // Equal coordinates in another dimension describe a different sound.
    p2.world = mixer.lock().unwrap().world_id("nether");
    assert!(started(&mut p2, [5.0, 64.0, 5.0]));
    // P2 leaving takes its sounds.
    drop(p2);
    assert!(
        mixer
            .lock()
            .unwrap()
            .channels
            .values()
            .all(|c| c.owner == 0)
    );
}

#[test]
fn a_copy_nobody_hears_does_not_drop_another_players() {
    let mixer = Arc::new(Mutex::new(Mixer::default()));
    let shares = Arc::new(std::sync::atomic::AtomicUsize::new(1));
    let backend = |owner| MixerBackend {
        mixer: mixer.clone(),
        root: ResourceSource::indexed(Default::default()),
        cache: Arc::default(),
        decoder: None,
        stream_workers: Arc::default(),
        next: (u64::from(owner)) << 40,
        live: true,
        owner,
        world: 0,
        shares: shares.clone(),
        mod_pcm: HashMap::new(),
        mod_pcm_next: 0,
    };
    let (mut p1, mut p2) = (backend(0), backend(1));
    mixer
        .lock()
        .unwrap()
        .listeners
        .insert(1, ([0.0; 3], 0.0, 0.0));
    let at = |b: &mut MixerBackend, at: [f64; 3]| {
        let id = b.create(false).unwrap();
        b.set_position(id, at);
        id
    };
    let sound = ("minecraft", "mob/creeper/say1.ogg");
    // P1's source is paused by a client mod: its copy is held, and P2's copy still plays.
    let held = at(&mut p1, [5.0, 64.0, 5.0]);
    p1.hold(held);
    assert!(!p1.duplicate(held, sound));
    let heard = at(&mut p2, [5.2, 64.0, 5.0]);
    assert!(!p2.duplicate(heard, sound));
    assert_eq!(state_of(&mixer, held), Some(State::Held));
    assert_eq!(state_of(&mixer, heard), Some(State::Initial));
    // A copy that started and was paused since is not heard either.
    let first = at(&mut p1, [40.0, 64.0, 5.0]);
    assert!(!p1.duplicate(first, sound));
    mixer
        .lock()
        .unwrap()
        .channels
        .get_mut(&first)
        .unwrap()
        .state = State::Playing;
    p1.pause(first);
    let second = at(&mut p2, [40.0, 64.0, 5.0]);
    assert!(!p2.duplicate(second, sound));
    // Playing, it is the copy heard, as before.
    p1.unpause(first);
    let third = at(&mut p2, [40.0, 64.0, 5.0]);
    assert!(p2.duplicate(third, sound));
    // Held after P2's copy started: P2's is heard and P1's is dropped, or the sound would play
    // a second time once P1's source carries on.
    let audible = at(&mut p2, [80.0, 64.0, 5.0]);
    assert!(!p2.duplicate(audible, sound));
    let held_after = at(&mut p1, [80.0, 64.0, 5.0]);
    p1.hold(held_after);
    assert!(p1.duplicate(held_after, sound));
    assert_eq!(state_of(&mixer, held_after), Some(State::Stopped));
    assert_eq!(state_of(&mixer, audible), Some(State::Initial));
    // Carried on, a held copy is heard: another player's copy started after it is dropped.
    let resumed = at(&mut p1, [120.0, 64.0, 5.0]);
    p1.hold(resumed);
    assert!(!p1.duplicate(resumed, sound));
    p1.unpause(resumed);
    let late = at(&mut p2, [120.0, 64.0, 5.0]);
    assert!(p2.duplicate(late, sound));
}

fn state_of(mixer: &Mutex<Mixer>, channel: ChannelId) -> Option<State> {
    mixer
        .lock()
        .unwrap()
        .channels
        .get(&channel)
        .map(|c| c.state)
}

#[test]
fn another_players_listener_leaves_the_output_to_the_first() {
    let mut host = Audio::silent(&horizon_assets::resource_source::ResourceSource::directory(
        (Path::new("/nonexistent/horizon-test-audio")).to_path_buf(),
    ));
    host.set_device("Speakers").unwrap();
    let mut guest = host.share(1);
    guest.set_device("Headphones").unwrap();
    assert_eq!((guest.device(), host.device()), ("Speakers", "Speakers"));
    assert!(guest._stream.is_none());
    host.set_device("Headphones").unwrap();
    guest.follow_device(host.device());
    assert_eq!(
        (guest.device(), host.device()),
        ("Headphones", "Headphones")
    );
    host.follow_device("Speakers");
    assert_eq!(host.device(), "Headphones");
}

#[test]
fn reusing_a_seat_does_not_reuse_its_channels_or_leave_its_camera() {
    let host = Audio::silent(&horizon_assets::resource_source::ResourceSource::directory(
        (Path::new("/nonexistent/horizon-test-audio")).to_path_buf(),
    ));
    let mut guest = host.share(1);
    guest.set_world("overworld");
    guest.set_listener([1.0, 0.0, 0.0], 0.0, 0.0);
    let old = guest.backend.create(false).unwrap();
    drop(guest);
    {
        let mixer = host.backend.mixer.lock().unwrap();
        assert!(!mixer.channels.contains_key(&old));
        assert!(!mixer.listeners.contains_key(&1));
        assert!(!mixer.worlds.contains_key(&1));
    }
    let mut replacement = host.share(1);
    let new = replacement.backend.create(false).unwrap();
    assert_ne!(old, new);
    assert!(
        replacement
            .backend
            .mixer
            .lock()
            .unwrap()
            .channels
            .contains_key(&new)
    );
}

#[test]
fn a_mono_output_plays_sources_unpanned() {
    let mut m = Mixer::default();
    m.channels
        .insert(1, channel(vec![0.5; 4], None, [0.0, 0.0, -3.0], true));
    let mut data = [0.0; 2];
    mix(&mut m, &mut data, 1, 48_000);
    assert_eq!(data, [0.5; 2]);
}

/// One second of a `hz` sine at 48 kHz, amplitude 0.3 (looped, it repeats seamlessly).
fn sine(hz: f32) -> Vec<f32> {
    (0..48_000)
        .map(|i| 0.3 * (std::f32::consts::TAU * hz * i as f32 / 48_000.0).sin())
        .collect()
}

fn rms(data: &[f32]) -> f32 {
    (data.iter().map(|s| s * s).sum::<f32>() / data.len() as f32).sqrt()
}

/// `seconds` of the mixer's stereo output, in the 10 ms buffers an output stream asks for.
fn listen(m: &mut Mixer, seconds: f32) -> Vec<f32> {
    let mut out = Vec::new();
    let mut buffer = [0.0; 960];
    for _ in 0..(seconds * 100.0).round() as usize {
        mix(m, &mut buffer, 2, 48_000);
        out.extend_from_slice(&buffer);
    }
    out
}

#[test]
fn a_muffle_dulls_and_quietens_every_sound_but_the_exempt_ones() {
    // A looping tone heard through a muffle of `[amount, lowpass]`, once it has settled.
    let heard = |hz: f32, muffle: [f32; 2], unmuffled: bool| {
        let mut m = Mixer::default();
        let mut c = channel(sine(hz), None, [0.0, 0.0, 2.0], true);
        c.unmuffled = unmuffled;
        m.channels.insert(1, c);
        m.muffle.target = muffle;
        listen(&mut m, 0.2);
        listen(&mut m, 0.2)
    };
    let plain = |hz: f32| rms(&heard(hz, [0.0; 2], false));
    // Fully low-passed, a 6 kHz whine all but goes and a 100 Hz hum keeps most of its level.
    assert!(rms(&heard(6000.0, [0.0, 1.0], false)) < plain(6000.0) * 0.05);
    assert!(rms(&heard(100.0, [0.0, 1.0], false)) > plain(100.0) * 0.8);
    // Half the volume taken and no low-pass: half the level, the tone itself untouched.
    let ducked = rms(&heard(6000.0, [0.5, 0.0], false)) / plain(6000.0);
    assert!((ducked - 0.5).abs() < 1e-3, "{ducked}");
    // An exempt sound plays through as if there were no muffle, sample for sample.
    assert_eq!(
        heard(6000.0, [0.5, 1.0], true),
        heard(6000.0, [0.0; 2], false)
    );
}

#[test]
fn a_faded_muffle_leaves_the_sound_as_it_was() {
    let mixer = || {
        let mut m = Mixer::default();
        m.channels
            .insert(1, channel(sine(3000.0), None, [2.0, 0.0, 1.0], true));
        m
    };
    let (mut muffled, mut plain) = (mixer(), mixer());
    muffled.muffle.target = [0.7, 1.0];
    assert_ne!(listen(&mut muffled, 0.1), listen(&mut plain, 0.1));
    muffled.muffle.target = [0.0; 2];
    listen(&mut muffled, 0.5);
    listen(&mut plain, 0.5);
    assert_eq!(listen(&mut muffled, 0.1), listen(&mut plain, 0.1));
}

#[test]
fn a_mods_muffle_fades_with_the_game_ticks_and_spares_its_exempt_sounds() {
    let mut audio = Audio::silent(&ResourceSource::directory(
        "/nonexistent/horizon-test-assets".into(),
    ));
    audio.engine.registry.add_file(
        "minecraft",
        br#"{"ambient.cave":{"sounds":["ambient/cave/cave1"]}}"#,
        &|_, _| true,
    );
    audio.engine.registry.add_file(
        "hztest",
        br#"{"ear.ringing":{"sounds":["ear/ringing"]}}"#,
        &|_, _| true,
    );
    // Keep the test independent of an audio output device while attaching cached
    // samples so channels stay Playing across game ticks.
    let clip = Some((Arc::new(vec![0.0; 64]), 48_000, 1));
    {
        let mut cache = audio.backend.cache.lock().unwrap();
        cache.insert("minecraft:ambient/cave/cave1".to_owned(), clip.clone());
        cache.insert("minecraft:ear/ringing".to_owned(), clip);
    }
    audio.engine.loaded = true;
    audio.backend.live = true;
    let marks = |audio: &Audio| {
        let m = audio.backend.mixer.lock().unwrap();
        let mut marks: Vec<_> = m
            .channels
            .iter()
            .map(|(&id, c)| (id, c.unmuffled))
            .collect();
        marks.sort();
        marks
    };
    let level = |audio: &Audio| audio.backend.mixer.lock().unwrap().muffle.target;
    let close = |a: [f32; 2], b: [f32; 2]| (a[0] - b[0]).abs() < 1e-6 && (a[1] - b[1]).abs() < 1e-6;
    // Two sounds already playing, and one exempt sound started under the muffle.
    audio.play("ambient.cave", None, 1.0, 1.0);
    audio.play("hztest:ear.ringing", None, 1.0, 1.0);
    assert!(audio.muffle(0.8, 1.0, 4, &["hztest:ear.ringing"]));
    audio.play("hztest:ear.ringing", None, 1.0, 1.0);
    assert_eq!(marks(&audio), [(1, false), (2, true), (3, true)]);
    assert!(close(level(&audio), [0.8, 1.0]));
    let ticks = TickContext::default();
    audio.tick(false, &ticks);
    assert!(close(level(&audio), [0.6, 0.75]), "{:?}", level(&audio));
    // A paused game holds it.
    audio.tick(true, &ticks);
    assert!(close(level(&audio), [0.6, 0.75]), "{:?}", level(&audio));
    for _ in 0..3 {
        audio.tick(false, &ticks);
    }
    assert_eq!(level(&audio), [0.0; 2]);
    // Over: its exemptions go with it.
    assert_eq!(marks(&audio), [(1, false), (2, false), (3, false)]);
    // Out of range changes nothing.
    assert!(!audio.muffle(1.5, 0.0, 10, &[]));
    assert_eq!(level(&audio), [0.0; 2]);
}

#[test]
fn output_devices_are_looked_at_again_only_when_the_cards_change() {
    // No fingerprint (not Linux, or the cards could not be read): the list
    // has to be looked at as before.
    assert!(cards_changed(None, None));
    assert!(cards_changed(Some("0 [PCH ]"), None));
    // The same cards list the same devices; a card added or removed does not.
    assert!(!cards_changed(Some("0 [PCH ]"), Some("0 [PCH ]")));
    assert!(cards_changed(Some("0 [PCH ]"), Some("0 [PCH ]\n 1 [USB ]")));
}

/// The mixer live without an output device, and the button click's event: a sound
/// holds a channel, and a stopped channel is let go at the next update. The click
/// is decoded already, so a play attaches on the spot: unseeded, the decoder
/// thread's failed attach (there is no such file) stops the channel and races the
/// test thread's ticks, reaping it before its asserts under load.
fn live_audio() -> Audio {
    let mut audio = Audio::silent(&horizon_assets::resource_source::ResourceSource::directory(
        (Path::new("/nonexistent/horizon-test-assets")).to_path_buf(),
    ));
    audio.engine.registry.add_file(
        "minecraft",
        br#"{"ui.button.click":{"sounds":["gui/button"]}}"#,
        &|_, _| true,
    );
    audio.engine.loaded = true;
    audio.backend.live = true;
    audio.insert_cached_sound("minecraft:gui/button", vec![0.0; 4800], 48_000, 1);
    audio
}

#[test]
fn a_mod_sound_waits_out_its_delay_plays_and_stops_for_good() {
    use mod_api::SoundState::*;
    let mut audio = live_audio();
    let ctx = TickContext::default();
    let click = mod_api::SoundPlay::ui("minecraft:ui.button.click");
    let sound = audio.play_mod_sound(&click, 2);
    assert_eq!(audio.mod_sound_state(sound), Waiting);
    audio.tick(false, &ctx);
    assert_eq!(audio.mod_sound_state(sound), Waiting, "one tick of two");
    audio.tick(false, &ctx);
    assert_eq!(audio.mod_sound_state(sound), Playing);
    audio.stop_mod_sound(sound);
    audio.tick(false, &ctx);
    audio.tick(false, &ctx);
    assert_eq!(audio.mod_sound_state(sound), Stopped);
    // Stopped while it waits, it never starts; a looping one never repeats.
    let never = audio.play_mod_sound(&click.clone().looping(0), 3);
    audio.stop_mod_sound(never);
    assert_eq!(audio.mod_sound_state(never), Stopped);
    for _ in 0..5 {
        audio.tick(false, &ctx);
        assert_eq!(audio.mod_sound_state(never), Stopped);
    }
}

#[test]
fn a_mod_sound_fades_to_its_volume_and_a_fade_to_zero_stops_it() {
    use mod_api::SoundState::*;
    let mut audio = live_audio();
    let ctx = TickContext::default();
    let sound = audio.play_mod_sound(&mod_api::SoundPlay::ui("minecraft:ui.button.click"), 0);
    assert_eq!(audio.mod_sound_state(sound), Playing);
    let volume = |audio: &Audio| audio.engine.instance(sound).map(|i| i.volume);
    audio.fade_mod_sound(sound, 0.5, 2);
    let mut volumes = Vec::new();
    for _ in 0..3 {
        audio.tick(false, &ctx);
        volumes.push(volume(&audio));
    }
    assert_eq!(
        volumes,
        [Some(0.75), Some(0.5), Some(0.5)],
        "two equal steps, then held"
    );
    // Paused, a fade waits.
    audio.fade_mod_sound(sound, 0.0, 2);
    audio.tick(true, &ctx);
    assert_eq!(volume(&audio), Some(0.5));
    audio.tick(false, &ctx);
    assert_eq!(volume(&audio), Some(0.25));
    assert_eq!(audio.mod_sound_state(sound), Playing);
    for _ in 0..4 {
        audio.tick(false, &ctx);
    }
    assert_eq!(audio.mod_sound_state(sound), Stopped, "faded out");
    // A fade at once: to a volume sets it, to 0 stops it.
    let other = audio.play_mod_sound(&mod_api::SoundPlay::ui("minecraft:ui.button.click"), 0);
    audio.fade_mod_sound(other, 0.3, 0);
    assert_eq!(volume_of(&audio, other), Some(0.3));
    audio.fade_mod_sound(other, 0.0, 0);
    for _ in 0..2 {
        audio.tick(false, &ctx);
    }
    assert_eq!(audio.mod_sound_state(other), Stopped);
}

#[test]
fn a_mod_sound_moves_and_changes_pitch_on_the_same_instance() {
    use mod_api::SoundState::*;
    let mut audio = live_audio();
    let ctx = TickContext::default();
    let play = mod_api::SoundPlay::at(
        "minecraft:ui.button.click",
        mod_api::SoundSource::Blocks,
        [1.0, 64.0, 2.0],
    )
    .looping(0);
    let sound = audio.play_mod_sound(&play, 0);
    assert_eq!(audio.mod_sound_state(sound), Playing);
    let channel_id = *audio
        .backend
        .mixer
        .lock()
        .unwrap()
        .channels
        .keys()
        .next()
        .unwrap();

    audio.move_mod_sound(sound, [8.0, 70.0, -4.0]);
    audio.pitch_mod_sound(sound, 1.5);
    audio.tick(false, &ctx);

    let instance = audio.engine.instance(sound).expect("still playing");
    assert_eq!(instance.position, [8.0, 70.0, -4.0]);
    assert_eq!(instance.pitch, 1.5);
    let mixer = audio.backend.mixer.lock().unwrap();
    assert_eq!(mixer.channels.len(), 1, "same channel, not restarted");
    let channel = &mixer.channels[&channel_id];
    assert_eq!(channel.at, [8.0, 70.0, -4.0]);
    assert_eq!(channel.pitch, 1.5);
    drop(mixer);

    audio.stop_mod_sound(sound);
    audio.tick(false, &ctx);
    assert_eq!(audio.mod_sound_state(sound), Stopped);
}

/// A sound that repeats after a gap (`looping` with a delay) keeps its handle across the
/// gap: once its sample ends it waits for the repeat, plays again, and still stops.
#[test]
fn a_repeating_mod_sound_waits_between_its_repeats_and_plays_again() {
    use mod_api::SoundState::*;
    let mut audio = live_audio();
    let ctx = TickContext::default();
    let click = mod_api::SoundPlay::ui("minecraft:ui.button.click").looping(2);
    let sound = audio.play_mod_sound(&click, 0);
    assert_eq!(audio.mod_sound_state(sound), Playing);
    // The sample ends on its own, as the mixer stops a channel that runs out.
    for channel in audio.backend.mixer.lock().unwrap().channels.values_mut() {
        channel.state = State::Stopped;
    }
    let mut states = Vec::new();
    for _ in 0..30 {
        audio.tick(false, &ctx);
        states.push(audio.mod_sound_state(sound));
    }
    assert_eq!(states[0], Waiting, "{states:?}");
    assert!(!states.contains(&Stopped), "{states:?}");
    assert_eq!(states.last(), Some(&Playing), "repeated: {states:?}");
    audio.stop_mod_sound(sound);
    audio.tick(false, &ctx);
    assert_eq!(audio.mod_sound_state(sound), Stopped);
}

/// A mod's own samples (`play_mod_pcm`) need no file: they start at once from the frame
/// asked, follow `move_mod_sound`, repeat from the first frame after a loop's delay, and are
/// let go once the play is over.
#[test]
fn a_mod_pcm_play_starts_where_asked_follows_and_is_let_go() {
    use mod_api::SoundState::*;
    let mut audio = live_audio();
    let ctx = TickContext::default();
    let samples = Arc::new((0..4800).map(|i| i as f32 / 4800.0).collect::<Vec<_>>());
    let play = mod_api::SoundPlay::at(
        "mymod:song",
        mod_api::SoundSource::Players,
        [1.0, 64.0, 2.0],
    )
    .looping(2);
    let song = audio.play_mod_pcm(&play, samples, 48_000, 1, 1200, 0);
    assert_eq!(audio.mod_sound_state(song), Playing);
    let channel = |audio: &Audio| {
        let m = audio.backend.mixer.lock().unwrap();
        m.channels.values().find(|c| c.samples.is_some()).map(|c| {
            let (samples, rate, channels) = c.samples.as_ref().unwrap();
            (c.state, c.position, c.at, samples.len(), *rate, *channels)
        })
    };
    assert_eq!(
        channel(&audio),
        Some((State::Playing, 1200.0, [1.0, 64.0, 2.0], 4800, 48_000, 1))
    );
    audio.move_mod_sound(song, [5.0, 70.0, -3.0]);
    audio.tick(false, &ctx);
    assert_eq!(channel(&audio).map(|c| c.2), Some([5.0, 70.0, -3.0]));
    // The clip ends; after the loop's delay it plays again from its first frame.
    for channel in audio.backend.mixer.lock().unwrap().channels.values_mut() {
        channel.state = State::Stopped;
    }
    let mut states = Vec::new();
    for _ in 0..30 {
        audio.tick(false, &ctx);
        states.push(audio.mod_sound_state(song));
    }
    assert_eq!(states.last(), Some(&Playing), "repeated: {states:?}");
    assert_eq!(
        channel(&audio).map(|c| (c.0, c.1)),
        Some((State::Playing, 0.0))
    );
    assert_eq!(audio.backend.mod_pcm.len(), 1, "kept for its repeats");
    audio.stop_mod_sound(song);
    audio.tick(false, &ctx);
    assert_eq!(audio.mod_sound_state(song), Stopped);
    audio.tick(false, &ctx);
    assert!(audio.backend.mod_pcm.is_empty(), "let go");
}

/// A mod sound at volume 0 starts silent and keeps its handle, so a fade raises it.
#[test]
fn a_silent_mod_sound_starts_and_a_fade_raises_it() {
    use mod_api::SoundState::*;
    let mut audio = live_audio();
    let ctx = TickContext::default();
    let silent = mod_api::SoundPlay::ui("minecraft:ui.button.click").with_volume(0.0);
    let sound = audio.play_mod_sound(&silent, 0);
    assert_eq!(audio.mod_sound_state(sound), Playing, "started silently");
    audio.fade_mod_sound(sound, 1.0, 2);
    audio.tick(false, &ctx);
    assert_eq!(volume_of(&audio, sound), Some(0.5));
    audio.tick(false, &ctx);
    assert_eq!(volume_of(&audio, sound), Some(1.0));
    assert_eq!(audio.mod_sound_state(sound), Playing);
}

/// A source a client mod paused (`pause_source`) stays paused through the game's own pause
/// and resume. A streamed or looping sound of it that starts meanwhile starts paused and
/// keeps its channel, one still loading too, so the music manager keeps its track. A source
/// carried on while the game is paused waits for the game; carried on, each sound plays, a
/// held one from its start.
#[test]
fn a_paused_source_stays_paused_through_the_games_pause_and_holds_new_sounds() {
    use crate::sound_engine::{BLOCKS, MUSIC};
    let mut audio = live_audio();
    audio.engine.registry.add_file(
        "minecraft",
        br#"{"music.game": {"sounds": [{"name": "music/game/calm1", "stream": true}]},
             "music.menu": {"sounds": ["music/menu/menu1"]},
             "block.stone.break": {"sounds": ["dig/stone1"]}}"#,
        &|_, _| true,
    );
    // Decoded already, so they start at once: the stone and the track already
    // playing. The game music is streamed, as vanilla's, and its files never
    // load here: `arrive` stands in for a stream arriving. The playing track is
    // not streamed, or its worker thread's failed attach would race `arrive`.
    audio.insert_cached_sound("minecraft:dig/stone1", vec![0.1; 4800], 48_000, 1);
    audio.insert_cached_sound("minecraft:music/menu/menu1", vec![0.1; 4800], 48_000, 1);
    let state = |audio: &Audio, id: InstanceId| -> Option<State> {
        let channel = audio.engine.channel(id)?;
        let mixer = audio.backend.mixer.lock().unwrap();
        mixer.channels.get(&channel).map(|c| c.state)
    };
    let arrive = |audio: &Audio, id: InstanceId| {
        let channel = audio.engine.channel(id).unwrap();
        let samples = Some((Arc::new(vec![0.1; 4800]), 48_000, 1));
        attach(&audio.backend.mixer, channel, samples, false);
    };
    let music = |audio: &mut Audio, event: &str| {
        let instance = SoundInstance::for_music(event, LegacyRandom::new(1));
        audio.play_instance(instance, true).0
    };
    let track = music(&mut audio, "minecraft:music.menu");
    let stone = mod_api::SoundPlay::at(
        "minecraft:block.stone.break",
        mod_api::SoundSource::Blocks,
        [0.0; 3],
    );
    let block = audio.play_mod_sound(&stone, 0);
    assert_eq!(state(&audio, track), Some(State::Playing));
    assert_eq!(state(&audio, block), Some(State::Playing));

    audio.pause_source(MUSIC, true);
    assert_eq!(state(&audio, track), Some(State::Paused));
    assert_eq!(
        state(&audio, block),
        Some(State::Playing),
        "that source only"
    );
    audio.pause();
    audio.resume();
    assert_eq!(
        state(&audio, track),
        Some(State::Paused),
        "the game's resume"
    );
    assert_eq!(state(&audio, block), Some(State::Playing));

    // Tracks started meanwhile start paused, once their stream arrives.
    let arrives = music(&mut audio, "minecraft:music.game");
    let late = music(&mut audio, "minecraft:music.game");
    assert_eq!(state(&audio, arrives), Some(State::Held));
    assert_eq!(state(&audio, late), Some(State::Held));
    arrive(&audio, arrives);
    assert_eq!(state(&audio, arrives), Some(State::Paused));
    // Their channels are kept: the music manager's track stays active and no other starts.
    let ctx = TickContext::default();
    for _ in 0..40 {
        audio.tick(false, &ctx);
    }
    for id in [track, arrives, late] {
        assert!(audio.engine.is_active(id), "{id}");
    }

    // A looping sound started on a paused source is held too: decoded already, it starts
    // paused at once.
    audio.pause_source(BLOCKS, true);
    let held = audio.play_mod_sound(&stone.clone().looping(0), 0);
    assert_eq!(state(&audio, held), Some(State::Paused));
    // Carried on while the game is paused, a source waits for the game's resume.
    audio.pause();
    audio.pause_source(BLOCKS, false);
    assert_eq!(state(&audio, block), Some(State::Paused));
    audio.resume();
    for id in [block, held] {
        assert_eq!(state(&audio, id), Some(State::Playing), "{id}");
    }

    audio.pause_source(MUSIC, false);
    for id in [track, arrives] {
        assert_eq!(state(&audio, id), Some(State::Playing), "{id}");
    }
    assert_eq!(
        state(&audio, late),
        Some(State::Initial),
        "it plays on arrival"
    );
    audio.stop_all();
}

/// While its source is paused, a sound that ends on its own doesn't start, as vanilla's
/// `play` doesn't start one at no volume: one not streamed, not looping and not of music, a
/// mod's own (tickable) one-shot and a note block on records too. Held, each would keep its
/// channel until the resume: rain on a paused weather source would take them all, and no
/// sound of any source could start. A track is held even when its pack doesn't stream it,
/// and starts silently, so the music manager keeps it and shows no Now Playing toast for it.
#[test]
fn one_shots_of_a_paused_source_take_no_channels() {
    use crate::sound_engine::{MUSIC, RECORDS, STATIC_CHANNELS, WEATHER};
    let mut audio = live_audio();
    audio.engine.registry.add_file(
        "minecraft",
        br#"{"weather.rain": {"sounds": ["ambient/weather/rain1"]},
             "block.note_block.harp": {"sounds": ["note/harp"]},
             "music.game": {"sounds": ["music/game/calm1"]}}"#,
        &|_, _| true,
    );
    let rain = || {
        SoundInstance::at(
            "minecraft:weather.rain",
            WEATHER,
            1.0,
            1.0,
            LegacyRandom::new(1),
            [0.0; 3],
        )
    };
    audio.pause_source(WEATHER, true);
    for _ in 0..=STATIC_CHANNELS {
        assert_eq!(audio.play_instance(rain(), false).1, PlayResult::NotStarted);
    }
    let raindrop = mod_api::SoundPlay::at(
        "minecraft:weather.rain",
        mod_api::SoundSource::Weather,
        [0.0; 3],
    );
    let sound = audio.play_mod_sound(&raindrop, 0);
    assert_eq!(audio.mod_sound_state(sound), mod_api::SoundState::Stopped);
    audio.pause_source(RECORDS, true);
    let note = SoundInstance::at(
        "minecraft:block.note_block.harp",
        RECORDS,
        3.0,
        1.0,
        LegacyRandom::new(1),
        [0.0; 3],
    );
    assert_eq!(audio.play_instance(note, false).1, PlayResult::NotStarted);
    assert_eq!(audio.engine.used_channels(), [0, 0]);
    // A track its pack doesn't stream is held all the same, and starts silently.
    audio.pause_source(MUSIC, true);
    let music = SoundInstance::for_music("minecraft:music.game", LegacyRandom::new(1));
    let (track, result) = audio.play_instance(music, true);
    assert_eq!(result, PlayResult::StartedSilently);
    assert!(audio.engine.is_active(track));
    // Another source's sound still starts, and so does rain once its source carries on.
    let random = LegacyRandom::new(1);
    let click = SoundInstance::for_ui("minecraft:ui.button.click", 1.0, 0.25, random);
    assert_eq!(audio.play_instance(click, false).1, PlayResult::Started);
    audio.pause_source(WEATHER, false);
    assert_eq!(audio.play_instance(rain(), false).1, PlayResult::Started);
    assert_eq!(audio.engine.used_channels(), [3, 0]);
}

fn volume_of(audio: &Audio, id: InstanceId) -> Option<f32> {
    audio.engine.instance(id).map(|i| i.volume)
}

#[test]
fn idle_mixer_fast_path_zeroes_output_and_decays_limiter() {
    let mut mixer = Mixer {
        limiter_peak: 2.0,
        ..Mixer::default()
    };
    let mut out = vec![0.5f32; 480 * 2];
    mix(&mut mixer, &mut out, 2, 48_000);
    assert!(out.iter().all(|&s| s == 0.0));
    assert!(mixer.limiter_peak < 2.0 && mixer.limiter_peak > 1.0);
    // Once settled at 1.0, stays at 1.0.
    mixer.limiter_peak = 1.0;
    mix(&mut mixer, &mut out, 2, 48_000);
    assert_eq!(mixer.limiter_peak, 1.0);
}

/// A volume the game sets between buffers (once a tick) glides there instead of stepping,
/// which clicked at every tick, and a channel stopped mid-sound fades out instead of ending
/// mid-wave.
#[test]
fn a_new_volume_glides_and_a_stopped_channel_fades_out() {
    let mut mixer = Mixer::default();
    let mut ch = stereo_channel(vec![1.0; 96_000], None, [0.0; 3], true);
    ch.relative = true;
    mixer.channels.insert(1, ch);
    let mut out = vec![0.0f32; 480 * 2];
    // Its first buffer plays at its volume at once, as before.
    mix(&mut mixer, &mut out, 2, 48_000);
    assert!(out.iter().all(|&s| s == 1.0));
    let jumps = |out: &[f32], before: f32| {
        out.chunks(2).fold((before, 0.0f32), |(last, most), f| {
            (f[0], most.max((f[0] - last).abs()))
        })
    };
    mixer.channels.get_mut(&1).expect("playing").gain = 0.25;
    let mut last = 1.0;
    for _ in 0..8 {
        mix(&mut mixer, &mut out, 2, 48_000);
        let (end, most) = jumps(&out, last);
        assert!(most < 0.005, "a step of {most} between two frames");
        assert!(end < last && end >= 0.25);
        last = end;
    }
    assert!((last - 0.25).abs() < 1e-3, "arrived at {last}");
    // Stopped: it fades from where it played, and is gone once silent.
    let mut c = mixer.channels.remove(&1).expect("playing");
    mixer.released.extend(Released::from(&mut c));
    mix(&mut mixer, &mut out, 2, 48_000);
    let (end, most) = jumps(&out, last);
    assert!(most < 0.005, "a step of {most} as it stopped");
    assert!(end < 0.02, "faded to {end} within a buffer of 10 ms");
    for _ in 0..4 {
        mix(&mut mixer, &mut out, 2, 48_000);
    }
    assert!(mixer.released.is_empty());
    // A mod's sound (`rising`) rises from silence on its first buffer instead of starting
    // at a level its fade already raised.
    let mut rising = stereo_channel(vec![1.0; 96_000], None, [0.0; 3], true);
    rising.relative = true;
    rising.rising = true;
    mixer.channels.insert(2, rising);
    mix(&mut mixer, &mut out, 2, 48_000);
    let (end, most) = jumps(&out, 0.0);
    assert!(
        most < 0.005 && end > 0.6,
        "rose by {most} at most, to {end}"
    );
}

#[test]
fn unpitched_stereo_fast_path_and_inaudible_loop_advance_match_reference() {
    // Six stereo frames with distinct left and right samples.
    // Direct stereo playback at gain 0.5 halves each sample with no panning.
    let stereo_src: Vec<f32> = vec![
        0.25, -0.5, // frame 0 -> [ 0.125, -0.25  ]
        0.5, -0.25, // frame 1 -> [ 0.25,  -0.125 ]
        0.75, 0.125, // frame 2 -> [ 0.375,  0.0625]
        -0.25, 0.75, // frame 3 -> [-0.125,  0.375 ]
        -0.5, 0.25, // frame 4 -> [-0.25,   0.125 ]
        0.125, -0.75, // frame 5 (last frame: stops once i + 1 >= frames)
    ];
    let mut mixer = Mixer::default();
    let mut ch = stereo_channel(stereo_src, None, [0.0; 3], false);
    ch.gain = 0.5;
    ch.relative = true;
    mixer.channels.insert(1, ch);
    // Inaudible looping channel (gain 0) advancing across buffers without wrapping.
    let mut inaudible = channel(vec![0.25; 100], None, [0.0; 3], true);
    inaudible.position = 5.0;
    inaudible.gain = 0.0;
    inaudible.relative = true;
    mixer.channels.insert(2, inaudible);

    // Buffer 1 (2 frames, 0 + 2 < 6): takes the stereo fast path.
    let mut out = [0.0f32; 4];
    mix(&mut mixer, &mut out, 2, 48_000);
    assert_eq!(out, [0.125, -0.25, 0.25, -0.125]);
    assert_eq!(mixer.channels[&1].position, 2.0);
    assert_eq!(mixer.channels[&1].state, State::Playing);
    assert_eq!(mixer.channels[&2].position, 7.0);
    assert_eq!(mixer.channels[&2].state, State::Playing);

    // Buffer 2 (2 frames, 2 + 2 < 6): next buffer continues from frame 2 on the fast path.
    mix(&mut mixer, &mut out, 2, 48_000);
    assert_eq!(out, [0.375, 0.0625, -0.125, 0.375]);
    assert_eq!(mixer.channels[&1].position, 4.0);
    assert_eq!(mixer.channels[&1].state, State::Playing);
    assert_eq!(mixer.channels[&2].position, 9.0);

    // Buffer 3 (2 frames, 4 + 2 == 6): crosses the fast-path boundary, plays frame 4 and stops.
    mix(&mut mixer, &mut out, 2, 48_000);
    assert_eq!(out, [-0.25, 0.125, 0.0, 0.0]);
    assert_eq!(mixer.channels[&1].state, State::Stopped);
    assert_eq!(mixer.channels[&2].position, 11.0);
    assert_eq!(mixer.channels[&2].state, State::Playing);

    // Looping stereo clip crossing the fast-path boundary and continuing on the next buffer.
    let loop_src: Vec<f32> = vec![
        0.25, -0.5, // frame 0 -> [ 0.125, -0.25  ]
        0.5, -0.25, // frame 1 -> [ 0.25,  -0.125 ]
        0.75, 0.125, // frame 2 -> [ 0.375,  0.0625]
        -0.25, 0.75, // frame 3 (wrap boundary: i + 1 >= 4 wraps to frame 0)
    ];
    let mut loop_mixer = Mixer::default();
    let mut looping = stereo_channel(loop_src, None, [0.0; 3], true);
    looping.gain = 0.5;
    looping.relative = true;
    loop_mixer.channels.insert(1, looping);

    // Buffer 1 (0 + 2 < 4): fast path frames 0 and 1.
    mix(&mut loop_mixer, &mut out, 2, 48_000);
    assert_eq!(out, [0.125, -0.25, 0.25, -0.125]);
    assert_eq!(loop_mixer.channels[&1].position, 2.0);

    // Buffer 2 (2 + 2 == 4): crosses fast-path boundary, plays frame 2 then wraps to frame 0.
    mix(&mut loop_mixer, &mut out, 2, 48_000);
    assert_eq!(out, [0.375, 0.0625, 0.125, -0.25]);
    assert_eq!(loop_mixer.channels[&1].position, 1.0);
    assert_eq!(loop_mixer.channels[&1].state, State::Playing);

    // Buffer 3 (1 + 2 < 4): back on fast path, continues cleanly from frames 1 and 2.
    mix(&mut loop_mixer, &mut out, 2, 48_000);
    assert_eq!(out, [0.25, -0.125, 0.375, 0.0625]);
    assert_eq!(loop_mixer.channels[&1].position, 3.0);
}

#[test]
fn late_device_loss_during_stream_recovery_is_caught_after_retiring_stream() {
    use std::time::Instant;
    let mut audio = live_audio();
    let now = Instant::now();
    {
        let mut m = audio.backend.mixer.lock().unwrap();
        for _ in 0..StreamErrors::DEAD_AFTER {
            m.stream_error(false, now);
        }
        assert!(m.take_stopped_stream());
        // Callback reports device loss after the initial status read and before retiring.
        m.stream_error(true, now);
    }
    assert!(audio.retire_stream_and_take_lost_device());
    assert_eq!(audio.backend.mixer.lock().unwrap().lost, None);
    // Trailing stream-only error without device loss preserves active sounds and clears `lost`.
    {
        let mut m = audio.backend.mixer.lock().unwrap();
        m.stream_errors = StreamErrors::default();
        for _ in 0..StreamErrors::DEAD_AFTER {
            m.stream_error(false, now);
        }
        assert_eq!(m.lost, Some(Lost::Stream));
    }
    assert!(!audio.retire_stream_and_take_lost_device());
    assert_eq!(audio.backend.mixer.lock().unwrap().lost, None);
}

#[test]
fn muffle_bus_is_released_on_a_later_tick_once_the_glide_finishes() {
    let mut audio = live_audio();
    let ctx = TickContext::default();
    audio
        .backend
        .mixer
        .lock()
        .unwrap()
        .channels
        .insert(1, channel(sine(440.0), None, [0.0, 0.0, 2.0], true));
    assert!(audio.muffle(0.8, 1.0, 1, &[]));
    // Audio callback allocates the muffle bus and glides `current` above `1e-4`.
    {
        let mut m = audio.backend.mixer.lock().unwrap();
        listen(&mut m, 0.1);
        assert!(m.muffle.active());
        assert!(m.muffle.bus.capacity() > 0);
    }
    // Final fade tick sets target to zero while `current > 1e-4`: bus stays allocated.
    audio.tick(false, &ctx);
    assert!(audio.muffle.is_none());
    assert!(audio.muffle_release_pending);
    {
        let m = audio.backend.mixer.lock().unwrap();
        assert_eq!(m.muffle.target, [0.0; 2]);
        assert!(m.muffle.active());
        assert!(m.muffle.bus.capacity() > 0);
    }
    // A tick before the glide finishes still keeps the bus.
    audio.tick(false, &ctx);
    assert!(audio.muffle_release_pending);
    assert!(audio.backend.mixer.lock().unwrap().muffle.bus.capacity() > 0);
    // Audio callback finishes the glide without deallocating the bus itself.
    {
        let mut m = audio.backend.mixer.lock().unwrap();
        listen(&mut m, 0.5);
        assert!(!m.muffle.active());
        assert!(m.muffle.bus.capacity() > 0);
    }
    // A later game tick reclaims the bus now that the mixer is inactive.
    audio.tick(false, &ctx);
    assert!(!audio.muffle_release_pending);
    {
        let m = audio.backend.mixer.lock().unwrap();
        assert!(m.muffle.bus.is_empty());
        assert_eq!(m.muffle.bus.capacity(), 0);
    }
}

fn frame(rate: u32, channels: &[&[f32]]) -> symphonia::core::audio::AudioBuffer<f32> {
    use symphonia::core::audio::{AudioBuffer, Channels, Signal, SignalSpec};
    let layout = match channels.len() {
        1 => Channels::FRONT_LEFT,
        2 => Channels::FRONT_LEFT | Channels::FRONT_RIGHT,
        4 => {
            Channels::FRONT_LEFT
                | Channels::FRONT_RIGHT
                | Channels::REAR_LEFT
                | Channels::REAR_RIGHT
        }
        _ => unreachable!(),
    };
    let mut buffer = AudioBuffer::new(8, SignalSpec::new(rate, layout));
    buffer.render_reserved(Some(channels[0].len()));
    for (index, samples) in channels.iter().enumerate() {
        buffer.chan_mut(index).copy_from_slice(samples);
    }
    buffer
}

#[test]
fn bounded_audio_counts_interleaved_downmix_samples() {
    let buffer = frame(48_000, &[&[0.25], &[0.5], &[0.75], &[1.0]]);
    let limits = DecodeLimits {
        pcm_samples: 2,
        ..DecodeLimits::STATIC
    };
    let mut pcm = DecodedPcm::new(48_000, 4, limits).unwrap();
    assert!(pcm.append(&buffer).is_some());
    assert_eq!(pcm.samples, [0.5, 0.75]);
    assert!(pcm.append(&buffer).is_none());
    assert_eq!(pcm.samples, [0.5, 0.75]);
}

#[test]
fn bounded_audio_limits_duration_independently_of_size() {
    let buffer = frame(8_000, &[&[0.25; 8]]);
    let limits = DecodeLimits {
        pcm_samples: 16_000,
        seconds: 1,
        ..DecodeLimits::STATIC
    };
    let mut pcm = DecodedPcm::new(8_000, 1, limits).unwrap();
    for _ in 0..1_000 {
        assert!(pcm.append(&buffer).is_some());
    }
    assert!(pcm.append(&buffer).is_none());
    assert_eq!(pcm.samples.len(), 8_000);
}

/// 13 s of stereo chirps at 8 kHz (ffmpeg `aevalsrc`), over three stream windows long.
const CHIRP: &str = "chirp.ogg";
const CHIRP_WINDOW: usize = 8_000 * decode::WINDOW_SECONDS * 2;

fn chirp_source_dir() -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("src/audio/testdata")
}

fn chirp_source() -> ResourceSource {
    ResourceSource::directory(chirp_source_dir())
}

fn chirp_samples() -> Vec<f32> {
    decode(
        &chirp_source(),
        CHIRP,
        DecodeLimits::STATIC,
        &Mutex::default(),
    )
    .unwrap()
    .0
}

fn streaming(looping: bool) -> (Audio, ChannelId, decode::StreamDecode) {
    let mut audio = Audio::silent(&chirp_source());
    let channel = audio.backend.create(true).unwrap();
    audio.backend.set_looping(channel, looping);
    let job = audio
        .backend
        .begin_stream(channel, CHIRP.to_owned(), looping)
        .unwrap();
    (audio, channel, job)
}

/// Run the decoder as its thread would, up to where it parks.
fn pump(job: &mut decode::StreamDecode) {
    while job.step() == decode::Step::Again {}
}

fn block(audio: &mut Audio) -> [f32; 1024] {
    let mut out = [0.0; 1024];
    audio.mix_buffer(&mut out, 2, 8_000);
    out
}

fn retained(audio: &Audio, channel: ChannelId) -> usize {
    let m = audio.backend.mixer.lock().unwrap();
    m.channels[&channel].samples.as_ref().unwrap().0.capacity()
}

/// The same samples played as a static sound, to the end.
fn played_whole(samples: Vec<f32>, pitch: f32) -> Vec<f32> {
    played_static(samples, |backend, channel| {
        backend.set_pitch(channel, pitch)
    })
}

fn played_static(samples: Vec<f32>, set: impl Fn(&mut MixerBackend, ChannelId)) -> Vec<f32> {
    let mut audio = Audio::silent(&chirp_source());
    let channel = audio.backend.create(false).unwrap();
    set(&mut audio.backend, channel);
    attach(
        &audio.backend.mixer,
        channel,
        Some((Arc::new(samples), 8_000, 2)),
        false,
    );
    let mut out = Vec::new();
    while !audio.backend.stopped(channel) {
        out.extend(block(&mut audio));
    }
    out
}

#[test]
fn a_stream_sounds_as_the_file_decoded_whole() {
    for pitch in [1.0, 1.25] {
        let (mut audio, channel, mut job) = streaming(false);
        audio.backend.set_pitch(channel, pitch);
        pump(&mut job);
        let mut out = Vec::new();
        while !audio.backend.stopped(channel) {
            assert_eq!(retained(&audio, channel), CHIRP_WINDOW);
            out.extend(block(&mut audio));
            pump(&mut job);
        }
        assert!(out == played_whole(chirp_samples(), pitch), "pitch {pitch}");
        assert_eq!(audio.census()["stream_underruns"], 0);
    }
}

#[test]
fn a_looping_stream_continues_past_its_end_until_told_otherwise() {
    let whole = chirp_samples();
    let (mut audio, channel, mut job) = streaming(true);
    pump(&mut job);
    let mut out = Vec::new();
    while out.len() < whole.len() * 2 {
        out.extend(block(&mut audio));
        pump(&mut job);
    }
    let twice = [whole.as_slice(), whole.as_slice()].concat();
    assert!(out[..twice.len()] == twice[..]);
    audio.backend.set_looping(channel, false);
    for _ in 0..1_000 {
        pump(&mut job);
        block(&mut audio);
    }
    assert!(audio.backend.stopped(channel));
}

#[test]
fn an_underrun_or_pause_neither_stops_nor_skips_a_stream() {
    let (mut audio, channel, mut job) = streaming(false);
    pump(&mut job);
    let mut out = Vec::new();
    let mut silent = 0;
    while silent < 3 {
        let block = block(&mut audio);
        if block.iter().all(|&s| s == 0.0) {
            silent += 1;
        } else {
            out.extend(block);
        }
    }
    assert!(!audio.backend.stopped(channel));
    assert_eq!(audio.census()["stream_underruns"], 3);
    pump(&mut job);
    audio.backend.pause(channel);
    assert!(block(&mut audio).iter().all(|&s| s == 0.0));
    audio.backend.unpause(channel);
    while !audio.backend.stopped(channel) {
        out.extend(block(&mut audio));
        pump(&mut job);
    }
    assert!(out == played_whole(chirp_samples(), 1.0));
}

#[test]
fn stopping_a_stream_ends_its_decoder_and_keeps_the_fade_out() {
    let (mut audio, channel, mut job) = streaming(false);
    pump(&mut job);
    block(&mut audio);
    audio.backend.stop(channel);
    assert_eq!(job.step(), decode::Step::Exit);
    assert!(block(&mut audio).iter().any(|&s| s != 0.0));

    let (mut audio, channel, mut job) = streaming(true);
    pump(&mut job);
    audio.backend.destroy(channel);
    assert_eq!(job.step(), decode::Step::Exit);
}

#[test]
fn a_stream_takes_filters_and_reverb_sends_as_a_static_sound_does() {
    let effects = mod_api::SoundEffects {
        lowpass: 700.0,
        highpass: 100.0,
        room: 0.5,
        cavern: 0.25,
        ..mod_api::SoundEffects::NONE
    };
    let (mut audio, channel, mut job) = streaming(false);
    audio.backend.set_effects(channel, effects);
    pump(&mut job);
    let mut out = Vec::new();
    while !audio.backend.stopped(channel) {
        out.extend(block(&mut audio));
        pump(&mut job);
    }
    let expected = played_static(chirp_samples(), |backend, channel| {
        backend.set_effects(channel, effects)
    });
    assert!(out == expected);
    assert!(out != played_whole(chirp_samples(), 1.0));
}

#[test]
fn two_players_streams_mix_on_one_output() {
    let (mut audio, first, mut first_job) = streaming(false);
    let mut guest = audio.share(1);
    let second = guest.backend.create(true).unwrap();
    guest.backend.set_pitch(second, 1.5);
    let mut second_job = guest
        .backend
        .begin_stream(second, CHIRP.to_owned(), false)
        .unwrap();
    pump(&mut first_job);
    pump(&mut second_job);
    let mut out = Vec::new();
    while !audio.backend.stopped(first) || !guest.backend.stopped(second) {
        out.extend(block(&mut audio));
        pump(&mut first_job);
        pump(&mut second_job);
    }

    let mut expected = Audio::silent(&chirp_source());
    let samples = Some((Arc::new(chirp_samples()), 8_000, 2));
    let channels = [1.0, 1.5].map(|pitch| {
        let channel = expected.backend.create(false).unwrap();
        expected.backend.set_pitch(channel, pitch);
        attach(&expected.backend.mixer, channel, samples.clone(), false);
        channel
    });
    let mut whole = Vec::new();
    while !channels.iter().all(|&c| expected.backend.stopped(c)) {
        whole.extend(block(&mut expected));
    }
    assert!(out == whole);
}

/// A scratch resource root holding `bytes` as `sound.ogg`, played as a stream to its end.
fn play_bytes(name: &str, bytes: &[u8]) -> Vec<f32> {
    play_named(name, bytes).0
}

/// What played, and the files the log named as refused.
fn play_named(name: &str, bytes: &[u8]) -> (Vec<f32>, std::collections::BTreeSet<(String, bool)>) {
    let folder = std::env::temp_dir().join(format!("horizon-{name}-{}", std::process::id()));
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("sound.ogg"), bytes).unwrap();
    let mut audio = Audio::silent(&ResourceSource::directory(folder.clone()));
    let channel = audio.backend.create(true).unwrap();
    let mut job = audio
        .backend
        .begin_stream(channel, "sound.ogg".to_owned(), false)
        .unwrap();
    let mut out = Vec::new();
    loop {
        match job.step() {
            decode::Step::Again => continue,
            decode::Step::Park(_) => {}
            decode::Step::Exit => break,
        }
        out.extend(block(&mut audio));
    }
    drop(job);
    while !audio.backend.stopped(channel) {
        out.extend(block(&mut audio));
    }
    std::fs::remove_dir_all(&folder).unwrap();
    let refused = audio.backend.cache.lock().unwrap().refused.clone();
    (out, refused)
}

#[test]
fn a_cut_off_file_plays_to_the_cut_and_a_broken_one_stops() {
    let bytes = std::fs::read(chirp_source_dir().join(CHIRP)).unwrap();
    let out = play_bytes("cut-ogg", &bytes[..bytes.len() / 2]);
    // The chirp is 13 s of 8 kHz stereo; half its bytes are some seconds of it.
    let whole = played_whole(chirp_samples(), 1.0);
    let heard = out.iter().rposition(|&s| s != 0.0).unwrap();
    assert!(heard > 3 * 16_000 && heard < 10 * 16_000, "{heard}");
    assert!(out[..heard] == whole[..heard]);

    assert!(play_bytes("broken-ogg", b"OggS, but not really").is_empty());
}

/// A header claiming `rate`, its page checksum redone (Ogg: CRC-32 0x04c11db7, unreflected).
fn with_sample_rate(mut bytes: Vec<u8>, rate: u32) -> Vec<u8> {
    // The first page is the 30-byte identification header after a 28-byte page header.
    bytes[40..44].copy_from_slice(&rate.to_le_bytes());
    bytes[22..26].fill(0);
    let crc = bytes[..58].iter().fold(0u32, |crc, &byte| {
        (0..8).fold(crc ^ (u32::from(byte) << 24), |crc, _| {
            (crc << 1) ^ if crc >> 31 == 1 { 0x04c1_1db7 } else { 0 }
        })
    });
    bytes[22..26].copy_from_slice(&crc.to_le_bytes());
    bytes
}

#[test]
fn a_stream_claiming_an_absurd_sample_rate_is_refused() {
    let bytes = std::fs::read(chirp_source_dir().join(CHIRP)).unwrap();
    assert!(!play_bytes("fast-ogg", &with_sample_rate(bytes.clone(), 192_000)).is_empty());
    let (samples, refused) = play_named("absurd-ogg", &with_sample_rate(bytes, u32::MAX));
    assert!(samples.is_empty());
    // Named once, as a stream, with the rate it claims.
    assert_eq!(
        refused,
        std::collections::BTreeSet::from([("sound.ogg".to_owned(), true)])
    );
}

#[test]
fn stream_decoders_are_capped_per_player_and_a_bad_file_stops_its_channel() {
    let mut audio = Audio::silent(&chirp_source());
    let mut guest = audio.share(1);
    let jobs: Vec<_> = (0..crate::sound_engine::STREAMING_CHANNELS * 2)
        .map(|_| {
            let channel = audio.backend.create(true).unwrap();
            let job = audio
                .backend
                .begin_stream(channel, "missing.ogg".to_owned(), false)
                .unwrap();
            (channel, job)
        })
        .collect();
    let refused = guest.backend.create(true).unwrap();
    assert!(
        guest
            .backend
            .begin_stream(refused, CHIRP.to_owned(), false)
            .is_none()
    );
    assert!(guest.backend.stopped(refused));
    for (channel, job) in jobs {
        job.run();
        assert!(audio.backend.stopped(channel));
    }
    let next = guest.backend.create(true).unwrap();
    assert!(
        guest
            .backend
            .begin_stream(next, CHIRP.to_owned(), false)
            .is_some()
    );
}

fn await_capture_stop(audio: &mut Audio) -> Result<CaptureSnapshot> {
    let (send, recv) = std::sync::mpsc::channel();
    audio.stop_capture(move |snapshot| {
        let _ = send.send(snapshot);
    })?;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        audio.poll_capture();
        if let Ok(snapshot) = recv.try_recv() {
            return Ok(snapshot);
        }
        assert!(
            std::time::Instant::now() < deadline,
            "capture did not finalize"
        );
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
}

/// A capture needs a live output: a silent (dedicated/no-device) `Audio`
/// refuses to start one and to stop one that never ran.
#[test]
fn capture_refuses_without_an_output_stream() {
    let source = ResourceSource::indexed(Default::default());
    let mut audio = Audio::silent(&source);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("none.wav");
    let err = audio.start_capture(&path, 7).unwrap_err();
    assert!(err.to_string().contains("no audio output stream"), "{err}");
    assert!(!path.exists(), "nothing was created");
    let err = await_capture_stop(&mut audio).unwrap_err();
    assert!(err.to_string().contains("no active audio capture"), "{err}");
    let status = audio.audio_status();
    assert!(!status.live && status.output.is_none());
    assert!(!status.capture.active && status.capture.path.is_none());
}

/// With an output format on the mixer (as `open_device` leaves it), a capture
/// records what the callback taps, refuses a second start, and finalizes.
#[test]
fn capture_records_the_output_format_and_finalizes_on_stop() {
    let source = ResourceSource::indexed(Default::default());
    let mut audio = Audio::silent(&source);
    {
        let mut m = audio.backend.mixer.lock().unwrap();
        m.output = Some(AudioOutput {
            device_name: "test device".into(),
            sample_rate: 48_000,
            channels: 2,
            sample_format: "f32".into(),
        });
        m.output_frames = 100;
    }
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("take.wav");
    let started = audio.start_capture(&path, 42).unwrap();
    assert!(started.active && !started.failed);
    assert_eq!(started.sample_rate, Some(48_000));
    assert_eq!(started.channels, Some(2));
    assert_eq!(started.started_stream_frame, Some(100));
    assert_eq!(started.frames_written, 0, "nothing pushed yet");
    assert_eq!(started.started_tick, Some(42));
    assert!(started.started_unix_ms.is_some_and(|ms| ms > 0));
    let err = audio.start_capture(&path, 43).unwrap_err();
    assert!(err.to_string().contains("already in progress"), "{err}");
    // As the output callback does after `mix`: tap finished frames in.
    let frames = [0.5f32, -0.5, 0.25, -0.25, 1.0, -1.0, 0.0, 0.125];
    {
        let mut m = audio.backend.mixer.lock().unwrap();
        mix(&mut m, &mut [0.0f32; 8], 2, 48_000);
        m.output_frames += 4;
        assert!(m.capture.as_ref().unwrap().push(&frames));
    }
    let stopped = await_capture_stop(&mut audio).unwrap();
    assert!(!stopped.active && !stopped.failed, "{stopped:?}");
    assert_eq!(stopped.frames_written, 4);
    assert_eq!(stopped.frames_pushed, 4);
    assert_eq!(stopped.bytes_written, 32);
    assert_eq!(stopped.ended_stream_frame, Some(104));
    assert_eq!(stopped.duration_seconds, Some(4.0 / 48_000.0));
    let on_disk = std::fs::read(&path).unwrap();
    assert_eq!(on_disk.len(), 44 + 32);
    assert_eq!(
        u32::from_le_bytes(on_disk[24..28].try_into().unwrap()),
        48_000
    );
    assert_eq!(u32::from_le_bytes(on_disk[40..44].try_into().unwrap()), 32);
    let expected: Vec<u8> = frames.iter().flat_map(|s| s.to_le_bytes()).collect();
    assert_eq!(&on_disk[44..], expected.as_slice());
    // The stopped capture stays as the last one; stopping again fails.
    let status = audio.audio_status();
    assert_eq!(status.capture.path, stopped.path);
    assert!(!status.capture.active);
    let err = await_capture_stop(&mut audio).unwrap_err();
    assert!(err.to_string().contains("no active audio capture"), "{err}");
}

fn output_on_mixer(audio: &Audio, frames: u64) {
    let mut m = audio.backend.mixer.lock().unwrap();
    m.output = Some(AudioOutput {
        device_name: "test device".into(),
        sample_rate: 48_000,
        channels: 2,
        sample_format: "f32".into(),
    });
    m.output_frames = frames;
}

/// A start that cannot create its file leaves nothing behind: no installed
/// producer, no session, and the next start to a good path still works.
#[test]
fn a_capture_start_that_fails_to_create_its_file_leaves_no_capture_behind() {
    let source = ResourceSource::indexed(Default::default());
    let mut audio = Audio::silent(&source);
    output_on_mixer(&audio, 100);
    let dir = tempfile::tempdir().unwrap();
    let bad = dir.path().join("missing").join("take.wav");
    let err = audio.start_capture(&bad, 1).unwrap_err();
    assert!(
        err.to_string().contains("could not create audio capture"),
        "{err}"
    );
    assert!(audio.backend.mixer.lock().unwrap().capture.is_none());
    let snapshot = audio.capture_snapshot();
    assert!(!snapshot.active && snapshot.path.is_none());
    let path = dir.path().join("take.wav");
    let started = audio.start_capture(&path, 2).unwrap();
    assert!(started.active);
    assert_eq!(started.started_stream_frame, Some(100));
    let stopped = await_capture_stop(&mut audio).unwrap();
    assert!(!stopped.failed, "{stopped:?}");
}

/// Retiring the stream stops advertising its format as the live output:
/// `audio status` shows no output until a reopened stream publishes one.
#[test]
fn a_retired_stream_no_longer_advertises_an_output() {
    let source = ResourceSource::indexed(Default::default());
    let mut audio = Audio::silent(&source);
    output_on_mixer(&audio, 0);
    assert!(audio.audio_status().output.is_some());
    audio.retire_stream_and_take_lost_device();
    assert!(audio.backend.mixer.lock().unwrap().output.is_none());
    let status = audio.audio_status();
    assert!(!status.live && status.output.is_none());
}

/// The accepted prefix gives the end even if the mixer is no longer available.
#[test]
fn stopping_a_capture_with_an_unavailable_mixer_knows_the_accepted_end() {
    let source = ResourceSource::indexed(Default::default());
    let mut audio = Audio::silent(&source);
    output_on_mixer(&audio, 100);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("take.wav");
    audio.start_capture(&path, 42).unwrap();
    {
        let mut m = audio.backend.mixer.lock().unwrap();
        m.output_frames += 4;
        assert!(m.capture.as_ref().unwrap().push(&[0.5, -0.5, 0.25, -0.25]));
    }
    let mixer = audio.backend.mixer.clone();
    let _ = std::panic::catch_unwind(move || {
        let _held = mixer.lock().unwrap();
        panic!("poison the mixer for the test");
    });
    let stopped = await_capture_stop(&mut audio).unwrap();
    assert_eq!(stopped.ended_stream_frame, Some(102));
    assert_eq!(stopped.frames_written, 2);
    assert!(!stopped.failed, "{stopped:?}");
}

#[test]
fn shared_and_lost_outputs_refuse_capture_before_creating_a_file() {
    let source = ResourceSource::indexed(Default::default());
    let mut primary = Audio::silent(&source);
    output_on_mixer(&primary, 50);
    let mut guest = primary.share(1);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("take.wav");
    assert!(
        guest
            .start_capture(&path, 0)
            .unwrap_err()
            .to_string()
            .contains("primary")
    );
    assert!(!path.exists());
    primary
        .backend
        .mixer
        .lock()
        .unwrap()
        .stream_error(true, std::time::Instant::now());
    assert!(primary.audio_status().output.is_none());
    assert!(primary.start_capture(&path, 1).is_err());
    assert!(!path.exists());
}

#[test]
fn the_end_is_the_accepted_prefix_even_after_overflow_and_later_playback() {
    let source = ResourceSource::indexed(Default::default());
    let mut audio = Audio::silent(&source);
    output_on_mixer(&audio, 100);
    let dir = tempfile::tempdir().unwrap();
    audio
        .start_capture(&dir.path().join("take.wav"), 42)
        .unwrap();
    {
        let mut m = audio.backend.mixer.lock().unwrap();
        let producer = m.capture.as_ref().unwrap();
        assert!(producer.push(&[0.5, -0.5, 0.25, -0.25]));
        let oversized = vec![0.0; 1_048_576];
        assert!(!producer.push(&oversized));
        m.output_frames = 112;
    }
    let stopped = await_capture_stop(&mut audio).unwrap();
    assert!(stopped.failed);
    assert_eq!(stopped.ended_stream_frame, Some(102));
    assert_eq!(stopped.frames_pushed, 2);
}

#[cfg(feature = "audio")]
#[test]
fn a_failed_device_change_keeps_the_previous_recording() {
    let mut audio = Audio::silent(&ResourceSource::indexed(Default::default()));
    output_on_mixer(&audio, 100);
    let dir = tempfile::tempdir().unwrap();
    audio
        .start_capture(&dir.path().join("old output.wav"), 42)
        .unwrap();
    let err = audio
        .change_output("unavailable", |_, _| Err("cannot open device".into()))
        .unwrap_err();
    assert_eq!(err.to_string(), "cannot open device");
    assert_eq!(
        audio.audio_status().output.unwrap().device_name,
        "test device"
    );
    assert!(audio.capture_snapshot().active);
    assert!(
        audio
            .backend
            .mixer
            .lock()
            .unwrap()
            .capture
            .as_ref()
            .unwrap()
            .push(&[0.25, -0.25])
    );
    let last = await_capture_stop(&mut audio).unwrap();
    assert!(!last.failed);
    assert_eq!(last.frames_written, 1);
}

#[cfg(feature = "audio")]
#[test]
fn invalid_device_buffer_limits_use_the_backend_default() {
    assert_eq!(target_buffer_size((4096, 64), 0, |_| None), None);
    assert_eq!(target_buffer_size((0, 0), 0, |_| Some("256".into())), None);
}

#[cfg(feature = "audio")]
#[test]
fn same_named_system_default_can_play_after_preferred_output_fails() {
    let mut tried = Vec::new();
    let mut errors = Vec::new();
    let mut attempt = |source, result| {
        try_open_device(source, "Speakers".into(), &mut tried, &mut errors, || {
            result
        })
    };
    let stream = attempt(OutputAttempt::Preferred, Err("offline".into()))
        .or_else(|| attempt(OutputAttempt::SystemDefault, Ok("default stream")));
    assert_eq!(stream, Some("default stream"));
}

#[cfg(feature = "audio")]
#[test]
fn refused_mix_format_keeps_the_device_at_its_original_rate_and_channels() {
    use cpal::{SampleFormat as F, SampleRate, SupportedBufferSize, SupportedStreamConfigRange};
    let range = |format, channels, hz| {
        SupportedStreamConfigRange::new(
            channels,
            SampleRate(hz),
            SampleRate(hz),
            SupportedBufferSize::Unknown,
            format,
        )
    };
    let default = range(F::I16, 2, 48000).with_max_sample_rate();
    let result = open_format(
        default,
        || {
            [
                range(F::F32, 1, 48000),
                range(F::F32, 2, 44100),
                range(F::F32, 2, 48000),
            ]
            .into_iter()
        },
        |config| {
            if config.sample_format() == F::I16 {
                return Err(cpal::BuildStreamError::StreamConfigNotSupported.into());
            }
            Ok((
                config.sample_format(),
                config.channels(),
                config.sample_rate().0,
            ))
        },
    );
    assert_eq!(result.unwrap(), (F::F32, 2, 48000));
}

/// 50 seconds of silence, stereo at 44.1 kHz: past an ordinary sound's 16 MiB of samples (47
/// seconds of it). Vanilla plays it either way; a stream holds it in its window.
const LONG_OGG: &[u8] = include_bytes!("fixtures/silence-50s-stereo.ogg");

#[test]
fn a_sound_over_a_limit_is_named_in_the_log() {
    let name = "assets/test/sounds/long.ogg";
    let source =
        ResourceSource::indexed([(name.to_owned(), Resource::bytes(LONG_OGG.to_vec()))].into());
    let cache = Mutex::<SoundCache>::default();
    let named = |streamed| {
        let cache = cache.lock().unwrap();
        cache.refused.contains(&(name.to_owned(), streamed))
    };

    assert!(decode(&source, name, DecodeLimits::STATIC, &cache).is_none());
    assert!(named(false));
    assert!(!named(true));

    // A missing file is not this warning's.
    let missing = "assets/test/sounds/missing.ogg";
    assert!(decode(&source, missing, DecodeLimits::STATIC, &cache).is_none());
    assert_eq!(cache.lock().unwrap().refused.len(), 1);
}

/// Somebody shortening a file reloads the packs in the same game: still too long, it is named again.
#[test]
fn a_reload_names_a_sound_still_over_a_limit_again() {
    let files = |stream: usize| {
        let file = |n: &str, bytes| {
            (
                format!("assets/minecraft/sounds/{n}.ogg"),
                Resource::bytes(bytes),
            )
        };
        ResourceSource::indexed(
            [
                file("long", LONG_OGG.to_vec()),
                file("big", vec![0; stream]),
            ]
            .into(),
        )
    };
    let sound = |name: &str, stream| Sound {
        location: format!("minecraft:{name}"),
        volume: crate::sound_events::Sampled::Constant(1.0),
        pitch: crate::sound_events::Sampled::Constant(1.0),
        weight: 1,
        event: false,
        stream,
        preload: false,
        attenuation_distance: 16,
    };
    let play_both = |audio: &mut Audio| {
        for (name, stream) in [("long", false), ("big", true)] {
            let channel = audio.backend.create(stream).unwrap();
            audio.backend.start(channel, &sound(name, stream), false);
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
            while !audio.backend.stopped(channel) {
                assert!(
                    std::time::Instant::now() < deadline,
                    "{name} was not refused"
                );
                std::thread::yield_now();
            }
        }
        audio.backend.cache.lock().unwrap().refused.clone()
    };
    let both = std::collections::BTreeSet::from([
        ("assets/minecraft/sounds/big.ogg".to_owned(), true),
        ("assets/minecraft/sounds/long.ogg".to_owned(), false),
    ]);

    let mut audio = Audio::silent(&files((24 << 20) + 1));
    audio.backend.live = true;
    assert_eq!(play_both(&mut audio), both);
    let guest = audio.share(1);
    assert_eq!(guest.backend.cache.lock().unwrap().refused, both);

    audio.reload_with(&files((24 << 20) + 2), audio.engine.registry.clone());
    assert!(audio.backend.cache.lock().unwrap().refused.is_empty());
    assert_eq!(play_both(&mut audio), both);
}

/// The size error is told by its text, which each kind of source words itself: a plain file in a
/// folder and an entry of a zip.
#[test]
fn a_file_over_the_size_limit_is_advised_to_stream_and_a_broken_one_is_not() {
    use std::io::Write;
    let folder = tempfile::tempdir().unwrap();
    let name = "big.ogg";
    std::fs::write(folder.path().join(name), vec![0; (4 << 20) + 1]).unwrap();
    let jar = folder.path().join("sound.jar");
    let mut writer = zip::ZipWriter::new(std::fs::File::create(&jar).unwrap());
    writer
        .start_file(name, zip::write::SimpleFileOptions::default())
        .unwrap();
    writer.write_all(&vec![0; (4 << 20) + 1]).unwrap();
    writer.finish().unwrap();
    let indexed = [(name.to_owned(), Resource::bytes(vec![0; (4 << 20) + 1]))];
    let static_limit = DecodeLimits::STATIC.encoded_bytes;
    for source in [
        ResourceSource::directory(folder.path().to_path_buf()),
        ResourceSource::archive(&jar).unwrap(),
        ResourceSource::indexed(indexed.into()),
    ] {
        let error = source.read_limited(name, static_limit).unwrap_err();
        let why = decode::unread(&error, static_limit, decode::STATIC_ADVICE).unwrap();
        assert!(
            why.starts_with("its file is over 4 MiB; mark it `\"stream\""),
            "{why}"
        );
        let why = decode::unread(&error, decode::STREAM_ENCODED_BYTES, "").unwrap();
        assert_eq!(why, "its file is over 24 MiB");
    }
    let denied = std::io::Error::new(std::io::ErrorKind::PermissionDenied, "not yours");
    let why = decode::unread(&denied, static_limit, decode::STATIC_ADVICE);
    assert_eq!(why.as_deref(), Some("not yours"));
    let missing = std::io::ErrorKind::NotFound.into();
    assert_eq!(
        decode::unread(&missing, static_limit, decode::STATIC_ADVICE),
        None
    );
}

#[test]
fn the_warning_gives_the_length_that_fits() {
    let mut pcm = DecodedPcm::new(44_100, 2, DecodeLimits::STATIC).unwrap();
    assert_eq!(pcm.over_limit(64), None);
    pcm.samples = vec![0.0; pcm.limit - 127];
    assert_eq!(
        pcm.over_limit(64).as_deref(),
        Some("it is longer than 47 seconds, the most for stereo at 44100 Hz")
    );
}

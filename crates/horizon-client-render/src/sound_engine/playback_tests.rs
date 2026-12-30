use super::*;
use horizon_core::random::RandomSource;

fn setup() -> (SoundEngine, test_backend::Null) {
    let mut registry = SoundRegistry::default();
    registry.add_file(
        "test",
        br#"{"beep":{"subtitle":"test.beep","sounds":[{"name":"beep","volume":0.5,"pitch":0.5}]}}"#,
        &|_, _| true,
    );
    let mut engine = SoundEngine::new(registry);
    engine.playback_hook = None;
    engine.listening = true;
    (engine, test_backend::Null::default())
}
fn instance() -> SoundInstance {
    SoundInstance::at(
        "test:beep",
        4,
        0.8,
        1.2,
        LegacyRandom::new(1),
        [2.0, 3.0, 4.0],
    )
}
fn adjust(sound: &SoundPlayback<'_>, volume: &mut f32, pitch: &mut f32, _: &mut bool) {
    assert_eq!(sound.identifier, "test:beep");
    assert_eq!(sound.source, 4);
    assert!(!sound.relative);
    *volume *= 0.5;
    *pitch = 2.0;
}

#[test]
fn played_parameters_reach_channels_without_changing_the_instance() {
    let (mut engine, mut backend) = setup();
    engine.set_test_playback_hook(adjust);
    let (id, result) = engine.play_new(instance(), true, &mut backend);
    assert_eq!(result, PlayResult::Started);
    let channel = engine.channel(id).unwrap();
    assert_eq!(backend.volume[&channel], 0.2);
    assert_eq!(backend.pitch[&channel], 1.0);
    assert_eq!(backend.position[&channel], [2.0, 3.0, 4.0]);
    assert_eq!(engine.instances[&id].volume, 0.8);
    assert_eq!(engine.instances[&id].pitch, 1.2);
    assert_eq!(engine.notifications.len(), 1);
}

#[test]
fn delayed_and_manually_looped_plays_do_not_compound_edits() {
    let (mut engine, mut backend) = setup();
    engine.set_test_playback_hook(adjust);
    let mut sound = instance();
    sound.looping = true;
    sound.delay = 2;
    let id = engine.add(sound, true);
    engine.play_delayed(id, 2);
    engine.tick(false, &TickContext::default(), &mut backend);
    assert!(backend.volume.is_empty() && engine.notifications.is_empty());
    engine.tick(false, &TickContext::default(), &mut backend);
    let first = engine.channel(id).unwrap();
    assert_eq!(backend.volume[&first], 0.2);
    backend.stopped.insert(first, true);
    for _ in 0..22 {
        engine.tick(false, &TickContext::default(), &mut backend);
    }
    let replay = engine.channel(id).unwrap();
    assert_ne!(first, replay);
    assert_eq!(backend.volume[&replay], 0.2);
    assert_eq!(engine.instances[&id].volume, 0.8);
}

#[test]
fn replay_reclaims_the_finished_handle_and_restarts_the_deletion_window() {
    let (mut engine, mut backend) = setup();
    let ctx = TickContext::default();
    let (id, _) = engine.play_new(instance(), false, &mut backend);
    engine.stop(id, &mut backend);
    engine.tick(false, &ctx, &mut backend);
    assert_eq!(engine.used_channels(), [0, 0]);
    engine.tick(false, &ctx, &mut backend);
    assert!(engine.is_active(id));

    assert_eq!(engine.play(id, &mut backend), PlayResult::Started);
    let channel = engine.channel(id).unwrap();
    engine.tick(false, &ctx, &mut backend);
    assert_eq!(engine.census()["handles"], 1);
    assert_eq!(engine.channel(id), Some(channel));
    backend.stopped.insert(channel, true);
    for _ in 0..18 {
        engine.tick(false, &ctx, &mut backend);
    }
    assert_eq!(engine.used_channels(), [0, 0]);
    assert!(engine.is_active(id));
    engine.tick(false, &ctx, &mut backend);
    assert!(engine.instance(id).is_none());
}

#[test]
fn paused_stream_completion_releases_music_on_the_following_tick() {
    let (mut engine, mut backend) = setup();
    engine.registry.add_file(
        "test",
        br#"{"track":{"sounds":[{"name":"track","stream":true}]}}"#,
        &|_, _| true,
    );
    let ctx = TickContext::default();
    let music = SoundInstance::for_music("test:track", LegacyRandom::new(1));
    let (id, _) = engine.play_new(music, false, &mut backend);
    let channel = engine.channel(id).unwrap();
    engine.tick(true, &ctx, &mut backend);
    assert_eq!(engine.used_channels(), [0, 1]);
    backend.stopped.insert(channel, true);
    engine.tick(true, &ctx, &mut backend);
    assert_eq!(engine.used_channels(), [0, 0]);
    assert!(engine.is_active(id));
    engine.tick(true, &ctx, &mut backend);
    assert!(engine.instance(id).is_none());
    assert_eq!(engine.tick_count(), 0);
}

#[test]
fn tickable_and_category_updates_keep_transient_edits_and_can_cancel() {
    let (mut engine, mut backend) = setup();
    engine.set_test_playback_hook(adjust);
    let mut sound = instance();
    sound.ticking = Ticking::Native;
    let (id, _) = engine.play_new(sound, true, &mut backend);
    let channel = engine.channel(id).unwrap();
    let sound = engine.instance_mut(id).unwrap();
    sound.volume = 0.4;
    sound.position = [8.0, 9.0, 10.0];
    engine.tick(false, &TickContext::default(), &mut backend);
    assert_eq!(backend.volume[&channel], 0.1);
    assert_eq!(backend.position[&channel], [8.0, 9.0, 10.0]);
    engine.set_test_playback_hook(|_, volume, _, _| *volume *= 0.5);
    engine.update_category_volume(4, 0.5, &mut backend);
    assert_eq!(backend.volume[&channel], 0.05);
    assert_eq!(
        backend.pitch[&channel], 0.6,
        "a later no-pitch edit restores the base pitch"
    );
    engine.notifications.clear();
    engine.set_test_playback_hook(|sound, _, _, cancel| {
        assert!(!sound.starting);
        *cancel = true;
    });
    engine.tick(false, &TickContext::default(), &mut backend);
    assert!(backend.stopped(channel));
    assert!(engine.notifications.is_empty());
}

#[test]
fn cancellation_and_invalid_edits_never_allocate_or_notify() {
    let edits: [PlaybackHook; 6] = [
        |_, _, _, cancel| *cancel = true,
        |_, volume, _, _| *volume = f32::NAN,
        |_, volume, _, _| *volume = f32::INFINITY,
        |_, volume, _, _| *volume = -1.0,
        |_, _, pitch, _| *pitch = 0.0,
        |_, _, pitch, _| *pitch = f32::NEG_INFINITY,
    ];
    for hook in edits {
        let (mut engine, mut backend) = setup();
        engine.set_test_playback_hook(hook);
        let (_, result) = engine.play_new(instance(), false, &mut backend);
        assert_eq!(result, PlayResult::NotStarted);
        assert!(backend.stopped.is_empty() && engine.notifications.is_empty());
    }
}

#[test]
fn no_op_dispatch_preserves_random_sampling_and_failed_pool_behavior() {
    let (mut plain, mut plain_backend) = setup();
    let (mut hooked, mut hooked_backend) = setup();
    hooked.set_test_playback_hook(|_, _, _, _| {});
    for (engine, backend) in [
        (&mut plain, &mut plain_backend),
        (&mut hooked, &mut hooked_backend),
    ] {
        engine.limits = [0, 0];
        let id = engine.add(instance(), true);
        assert_eq!(engine.play(id, backend), PlayResult::NotStarted);
        engine.limits = [247, 8];
        assert_eq!(engine.play(id, backend), PlayResult::Started);
    }
    assert_eq!(plain_backend.volume, hooked_backend.volume);
    assert_eq!(plain_backend.pitch, hooked_backend.pitch);
    assert_eq!(plain.notifications, hooked.notifications);
    assert_eq!(
        plain.instances.get_mut(&1).unwrap().random.next_long(),
        hooked.instances.get_mut(&1).unwrap().random.next_long()
    );
}

#[test]
fn entity_bound_updates_are_intercepted_at_the_new_position() {
    let (mut engine, mut backend) = setup();
    let entity = SoundEntity::new(42, [2.0, 3.0, 4.0], false);
    engine.set_test_playback_hook(|sound, volume, _, _| {
        if !sound.starting {
            assert_eq!(sound.position, [8.0, 9.0, 10.0]);
        }
        *volume *= 0.5;
    });
    let sound = SoundInstance::entity_bound(
        "test:beep",
        4,
        0.8,
        1.0,
        LegacyRandom::new(1),
        entity.clone(),
    );
    let (id, _) = engine.play_new(sound, true, &mut backend);
    entity.update(SoundEntityState {
        position: [8.0, 9.0, 10.0],
        silent: false,
        removed: false,
    });
    engine.tick(false, &TickContext::default(), &mut backend);
    let channel = engine.channel(id).unwrap();
    assert_eq!(backend.position[&channel], [8.0, 9.0, 10.0]);
    assert_eq!(backend.volume[&channel], 0.2);
}

#[test]
fn a_volume_only_edit_preserves_legacy_zero_pitch_clamping() {
    let (mut engine, mut backend) = setup();
    engine.set_test_playback_hook(|_, volume, _, _| *volume *= 0.5);
    let mut sound = instance();
    sound.pitch = 0.0;
    let (id, result) = engine.play_new(sound, true, &mut backend);
    assert_eq!(result, PlayResult::Started);
    let channel = engine.channel(id).unwrap();
    assert_eq!(backend.volume[&channel], 0.2);
    assert_eq!(backend.pitch[&channel], 0.5);
}

#[test]
fn a_source_scale_reaches_playing_channels_and_keeps_apart_from_the_gain() {
    let (mut engine, mut backend) = setup();
    engine.source_volumes[4] = 0.8;
    let slider_before = engine.source_volumes;
    let (id, result) = engine.play_new(instance(), true, &mut backend);
    assert_eq!(result, PlayResult::Started);
    let channel = engine.channel(id).unwrap();
    // instance volume 0.8 * sound volume 0.5 = 0.4; * slider 0.8 = 0.32
    let base = 0.4 * 0.8;
    assert!((backend.volume[&channel] - base).abs() < 1e-6);

    // Source scale updates playing channel live without changing player slider.
    engine.set_source_scale(4, 0.5, &mut backend);
    assert_eq!(engine.source_scale(4), 0.5);
    assert!((backend.volume[&channel] - base * 0.5).abs() < 1e-6);
    assert_eq!(engine.source_volumes, slider_before);

    // Master scale multiplies on top of the source scale.
    engine.set_source_scale(MASTER, 0.5, &mut backend);
    assert_eq!(engine.source_scale(MASTER), 0.5);
    assert_eq!(engine.source_scale(4), 0.25);
    assert!((backend.volume[&channel] - base * 0.25).abs() < 1e-6);

    // Category fade gain multiplies on top without overwriting the scale.
    engine.update_category_volume(4, 0.5, &mut backend);
    assert_eq!(engine.source_scale(4), 0.25);
    assert!((backend.volume[&channel] - base * 0.125).abs() < 1e-6);

    // Clamping: >1 clamps to 1, <0 clamps to 0, NaN is ignored.
    engine.set_source_scale(4, 2.5, &mut backend);
    assert_eq!(engine.source_scale(4), 0.5);
    engine.set_source_scale(4, -0.5, &mut backend);
    assert_eq!(engine.source_scale(4), 0.0);
    engine.set_source_scale(4, f32::NAN, &mut backend);
    assert_eq!(engine.source_scale(4), 0.0);

    // Restoring both scales to 1.0 leaves the category fade gain and player sliders intact.
    engine.set_source_scale(MASTER, 1.0, &mut backend);
    engine.set_source_scale(4, 1.0, &mut backend);
    assert_eq!(engine.source_scale(4), 1.0);
    assert!((backend.volume[&channel] - base * 0.5).abs() < 1e-6);
    assert_eq!(engine.source_volumes, slider_before);
}

#[test]
fn all_paused_composes_with_game_pause_and_source_pause() {
    let (mut engine, mut backend) = setup();
    let world_sound = instance(); // source 4 (BLOCKS)
    let music_sound = SoundInstance::at(
        "test:beep",
        MUSIC,
        0.8,
        1.0,
        LegacyRandom::new(2),
        [0.0, 0.0, 0.0],
    );
    let ui_sound = SoundInstance::at(
        "test:beep",
        UI,
        0.8,
        1.0,
        LegacyRandom::new(3),
        [0.0, 0.0, 0.0],
    );
    let (world_id, _) = engine.play_new(world_sound, true, &mut backend);
    let (music_id, _) = engine.play_new(music_sound, true, &mut backend);
    let (ui_id, _) = engine.play_new(ui_sound, true, &mut backend);
    let world_ch = engine.channel(world_id).unwrap();
    let music_ch = engine.channel(music_id).unwrap();
    let ui_ch = engine.channel(ui_id).unwrap();

    // Pause all pauses every channel, music and UI included.
    engine.set_all_paused(true, &mut backend);
    assert!(engine.all_paused());
    assert!(backend.paused[&world_ch]);
    assert!(backend.paused[&music_ch]);
    assert!(backend.paused[&ui_ch]);

    // Game pause + resume never unpauses while all_paused is active.
    engine.pause_all_except(&[MUSIC, UI], &mut backend);
    engine.resume(&mut backend);
    assert!(backend.paused[&world_ch]);
    assert!(backend.paused[&music_ch]);
    assert!(backend.paused[&ui_ch]);

    // Unpausing a single source while all_paused is active leaves it paused.
    engine.pause_source(MUSIC, true, &mut backend);
    engine.pause_source(MUSIC, false, &mut backend);
    assert!(backend.paused[&music_ch]);

    // Re-pause MUSIC per-source and pause the game; lifting all_paused unpauses only UI.
    engine.pause_source(MUSIC, true, &mut backend);
    engine.pause_all_except(&[MUSIC, UI], &mut backend);
    engine.set_all_paused(false, &mut backend);
    assert!(!engine.all_paused());
    assert!(
        backend.paused[&world_ch],
        "mod resume never unpauses a paused game"
    );
    assert!(
        backend.paused[&music_ch],
        "mod resume never unpauses a paused source"
    );
    assert!(!backend.paused[&ui_ch], "unheld UI resumes");

    // Game resuming unpauses world sounds, still keeping per-source paused MUSIC held.
    engine.resume(&mut backend);
    assert!(!backend.paused[&world_ch]);
    assert!(backend.paused[&music_ch]);
    assert!(!backend.paused[&ui_ch]);

    // Lifting the per-source pause finally resumes MUSIC.
    engine.pause_source(MUSIC, false, &mut backend);
    assert!(!backend.paused[&music_ch]);
}

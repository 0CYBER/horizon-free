use super::*;
use horizon_client::{
    packet_source::{PacketSource, TimestampedPacket},
    studio::{McprWriter, Metadata, ReplayDriver},
};
use horizon_protocol::{buf::Reader, packets::play};

#[test]
fn outstanding_export_turn_rejects_server_queries_but_accepts_camera_stop_and_status() {
    for query in [
        &["getblock", "0", "64", "0"][..],
        &["container", "0", "64", "0"],
        &["simulation"],
        &["mobs"],
        &["memory"],
        &["lan", "status"],
    ] {
        assert!(allowed_while_running(query));
        assert!(check_export_server_command(true, query).is_err());
        assert!(check_export_server_command(false, query).is_ok());
    }
    for command in [
        &["export", "stop"][..],
        &["export", "status"],
        &["server-hold", "off"],
        &["camera", "pose", "0", "64", "0", "0", "0"],
    ] {
        assert!(check_export_server_command(true, command).is_ok());
    }
}

#[test]
fn failed_server_save_waits_for_mod_export_manifest_to_settle() {
    use crate::game::saving::integrated_save_ready;

    let root = tempfile::tempdir().unwrap();
    let mut session = test_session(root.path());
    session.mod_request = Some(14);
    let (release, stalled) = sync_channel::<()>(1);
    let manifest = ManifestJob::spawn(session.status("failed"), move |_| {
        let _ = stalled.recv_timeout(Duration::from_secs(10));
        Ok(())
    });
    let started = manifest.started;
    session.draining = Some(Drain {
        manifest: Some(manifest),
        ..Drain::new("failed")
    });
    let deadline = started + FRAME_EXPORT_STALL_TIMEOUT;
    assert!(
        session
            .poll_manifest_finish(
                deadline - Duration::from_millis(1),
                FRAME_EXPORT_STALL_TIMEOUT
            )
            .is_none()
    );
    assert!(!integrated_save_ready(true, session.is_mod_export()));

    let event = session
        .poll_manifest_finish(deadline, FRAME_EXPORT_STALL_TIMEOUT)
        .unwrap();
    let ended = session.mod_completion(&event).unwrap();
    assert_eq!(
        (ended.request, ended.state, ended.frame),
        (14, ExportState::Failed, 0)
    );
    assert!(integrated_save_ready(true, false));
    release.send(()).unwrap();
}

#[test]
fn a_settled_export_reserves_no_frame_during_the_loading_screen_delay() {
    use super::super::screenshot_sequence::capture_level_loading;
    use horizon_client::level_loading::{LevelLoadTracker, PlayerCheck, Reason};
    let root = tempfile::tempdir().unwrap();
    let mut session = test_session(root.path());
    let mut load = LevelLoadTracker::new(500);
    load.start_client_load(100, Reason::Other);
    load.loading_packets_received();
    let player = || PlayerCheck {
        alive: true,
        spectator: false,
        outside_build_height: false,
    };
    let mut try_frame = |now| {
        load.poll_client_load(now, true, player());
        capture_when_ready(
            !capture_level_loading(Some(&load), true, false),
            &mut session,
            |_| Ok(true),
            |session| {
                let step = session.clock.step(1_000_000, 50_000_000)?;
                session.begin_capture();
                Ok(step)
            },
        )
        .unwrap()
        .map(|step| step.index)
    };
    assert_eq!(try_frame(100), None);
    assert_eq!(try_frame(599), None);
    assert_eq!(try_frame(600), Some(0));
    assert_eq!(session.pending, Some(0));
}

#[test]
fn a_publication_during_control_admission_leaves_the_name_available() {
    crate::game::integrated::with_export_clock(|server| {
        let root = tempfile::tempdir().unwrap();
        assert!(server.published().is_none());
        let refused = admit_control_output(
            || {
                server.set_test_published(25565);
                LiveExport::new(server, 1).map(Some)
            },
            root.path(),
            "take",
        );
        assert!(refused.is_err());
        assert!(!root.path().join("exports/take").exists());

        server.set_test_published(0);
        let (lease, folder) =
            admit_control_output(|| LiveExport::new(server, 1).map(Some), root.path(), "take")
                .unwrap();
        assert!(folder.path().is_dir());
        drop(lease);
        assert!(
            admit_control_output(|| LiveExport::new(server, 1).map(Some), root.path(), "take",)
                .is_err()
        );
        assert!(
            server.export_lockstep(0).is_ok(),
            "failed output creation released the lease"
        );
    });
}

#[test]
fn export_source_requires_a_private_integrated_server_for_live_play() {
    for (lan, split, server, error) in [
        (true, false, Some(1), "LAN"),
        (false, true, Some(1), "splitscreen"),
        (false, false, None, "local single-player"),
    ] {
        assert!(
            export_source(false, lan, split, server)
                .unwrap_err()
                .contains(error)
        );
        assert_eq!(export_source(true, lan, split, server), Ok(None));
    }
    assert_eq!(export_source(false, false, false, Some(1)), Ok(Some(1)));
}

struct TestLoop;
impl EventLoopCtl for TestLoop {
    fn exit(&self) {
        panic!("unexpected client exit");
    }
    fn set_control_flow(&self, _: winit::event_loop::ControlFlow) {}
}

#[track_caller]
fn until(timeout: Duration, mut ready: impl FnMut() -> bool) {
    let deadline = Instant::now() + timeout;
    while !ready() {
        assert!(Instant::now() < deadline, "live export fixture timed out");
        thread::sleep(Duration::from_millis(1));
    }
}

fn with_live_export_world(name: &str, test: impl FnOnce(&mut Game<'_>, &std::path::Path)) {
    use crate::game::{execution_role::ExecutionRole, native_entity_refs::tests::with_game_role};
    crate::game::in_own_process(name, || {
        let resources = std::fs::canonicalize(
            std::env::var_os("HORIZON_TEST_RESOURCES").expect("prepared vanilla resources"),
        )
        .unwrap();
        let game_dir = tempfile::tempdir().unwrap();
        let original_dir = std::env::current_dir().unwrap();
        std::env::set_current_dir(game_dir.path()).unwrap();
        with_game_role(resources, ExecutionRole::Client, |game| {
            game.options.offscreen = true;
            game.settings.render_distance = 2;
            game.settings.simulation_distance = 2;
            let options = horizon_client::title::WorldOptions {
                world_type: horizon_client::save::WorldPreset::Flat,
                ..Default::default()
            };
            game.open_integrated("export", Some("Export"), Some(1), true, Some(&options))
                .unwrap();
            until(Duration::from_secs(60), || {
                game.update_world();
                game.remote
                    .as_ref()
                    .is_some_and(|r| r.logged_in && r.joined)
                    && game.player.is_some()
            });
            game.screen = Screen::Playing;
            game.pause = true;
            let mut session = test_session(game_dir.path());
            session.mod_request = Some(1);
            session.live = Some(
                LiveExport::new(
                    game.export_server().unwrap().unwrap(),
                    game.remote.as_ref().unwrap().session.serial(),
                )
                .unwrap(),
            );
            session.server_clock = true;
            session.requests.hold = true;
            game.export = Some(session);
            until(Duration::from_secs(4), || {
                game.poll_remote().unwrap();
                game.export
                    .as_ref()
                    .unwrap()
                    .live
                    .as_ref()
                    .unwrap()
                    .started()
            });
            test(game, game_dir.path());
        });
        std::env::set_current_dir(original_dir).unwrap();
    });
}

#[test]
#[ignore = "daily"]
fn live_export_steps_a_joined_world_and_interrupts_on_lan_publication() {
    with_live_export_world(
        "game::export::tests::live_export_steps_a_joined_world_and_interrupts_on_lan_publication",
        |game, game_dir| {
            use horizon_client::level_loading::{LevelLoadTracker, PlayerCheck, Reason};

            // The 500 ms close delay is a local gate even when transport is ready.
            let mut loading = LevelLoadTracker::new(500);
            loading.start_client_load(1_000_000, Reason::Other);
            loading.loading_packets_received();
            loading.player_section_ready();
            loading.tick_client_load(
                1_000_000,
                PlayerCheck {
                    alive: true,
                    spectator: false,
                    outside_build_height: false,
                },
            );
            game.remote.as_mut().unwrap().level_load = loading;
            game.frame_export_command(&["step", "1"]).unwrap();
            assert!(game.export_begin_frame().unwrap().is_none());
            assert!(game.export_progress_frame(&TestLoop).unwrap());
            assert!(game.export.as_ref().unwrap().pending.is_none());
            assert_eq!(game.mod_export_status().unwrap().frame, 0);
            assert_eq!(game.export.as_ref().unwrap().requests.remaining, 1);
            assert!(game.remote_loading());
            game.remote.as_mut().unwrap().level_load.finish();
            assert!(!game.remote_loading());

            let server =
                |game: &Game<'_>| game.integrated.as_ref().unwrap().call(|g| g.ticks).unwrap();
            let before = game
                .integrated
                .as_ref()
                .unwrap()
                .call(|g| {
                    g.world.game_time = 12_345;
                    g.lan.as_mut().unwrap().hub.ticks = 19;
                    g.agent.hold_server = true;
                    g.ticks
                })
                .unwrap();

            let step = ExportClock::new((20, 1))
                .unwrap()
                .step(1_000_000, 50_000_000)
                .unwrap();
            assert_eq!(step.ticks, 1);
            game.export_tick_frame(&step, &TestLoop).unwrap();
            assert!(!game.export_progress_frame(&TestLoop).unwrap());
            for _ in 0..3 {
                assert!(!game.export_progress_frame(&TestLoop).unwrap());
                assert_eq!(server(game), before);
            }
            game.integrated
                .as_ref()
                .unwrap()
                .call(|g| g.agent.hold_server = false)
                .unwrap();
            until(Duration::from_secs(4), || {
                game.export_progress_frame(&TestLoop).unwrap()
            });
            assert_eq!(server(game), before + 1);
            // The hub's twentieth tick publishes its time. The client was paused
            // for the test, so only receiving that packet can update its time.
            assert!((12_345..=12_346).contains(&game.world.game_time));
            thread::sleep(Duration::from_millis(120));
            assert_eq!(server(game), before + 1);

            game.lan_open(crate::game::lan::LanSettings {
                port: 0,
                guest_commands: false,
                force_game_mode: false,
            })
            .unwrap();
            until(Duration::from_secs(5), || {
                game.poll_export();
                game.export.is_none()
            });
            let status = game.mod_export_status().unwrap();
            assert_eq!(
                (status.request, status.state, status.frame),
                (1, ExportState::Failed, 0)
            );
            until(Duration::from_secs(5), || server(game) > before + 1);
            let error = game
                .frame_export_command(&["start", "refused", "--size", "16x16", "--fps", "20"])
                .unwrap_err();
            assert!(error.to_string().contains("LAN"));
            assert!(!game_dir.join("exports/refused").exists());
        },
    );
}

#[test]
#[ignore = "daily"]
fn stalled_export_redraw_keeps_packets_and_disconnect_bounded() {
    with_live_export_world(
        "game::export::tests::stalled_export_redraw_keeps_packets_and_disconnect_bounded",
        |game, _| {
            let (reply, _) = std::sync::mpsc::channel();
            // Export needs an offscreen client. This fixture has no winit window,
            // so deliver its redraw just after window selection.
            let redraw = |game: &mut Game<'_>| {
                game.handle_window_event_inner(
                    &TestLoop,
                    winit::event::WindowEvent::RedrawRequested,
                )
            };
            let owner = game
                .integrated
                .as_ref()
                .unwrap()
                .call(|server| {
                    server.agent.hold_server = true;
                    server.lan.as_ref().unwrap().hub.guests[0].sender.clone()
                })
                .unwrap();
            game.remote.as_mut().unwrap().level_load.finish();
            let queued = game
                .control_command("export step 1", &reply, &TestLoop)
                .unwrap()
                .unwrap();
            assert_eq!(queued["queued"], 1, "{queued}");
            // The fixture reserves a frame in place of a window/GPU readback.
            let step = ExportClock::new((20, 1))
                .unwrap()
                .step(1_000_000, 50_000_000)
                .unwrap();
            game.export.as_mut().unwrap().begin_capture();
            game.export_tick_frame(&step, &TestLoop).unwrap();
            until(Duration::from_secs(3), || {
                redraw(game);
                matches!(game.export_ingress(), Some(ExportIngress::Blocked))
            });
            let before = game.world.game_time;
            owner.send(
                play::Clientbound::SetTime(play::SetTime {
                    game_time: 56_789,
                    clocks: Vec::new(),
                })
                .encode(),
            );
            until(Duration::from_secs(1), || {
                redraw(game);
                game.remote_backlog() > 0
            });
            assert_eq!(
                game.world.game_time, before,
                "redraw dispatched an unfinished batch"
            );

            let (entered, started) = std::sync::mpsc::channel();
            let (release, wait) = std::sync::mpsc::channel::<()>();
            assert!(game.integrated.as_ref().unwrap().post(move |_| {
                entered.send(()).unwrap();
                let _ = wait.recv_timeout(Duration::from_secs(12));
            }));
            started.recv_timeout(Duration::from_secs(2)).unwrap();
            let begin = Instant::now();
            assert!(
                game.control_command("server-hold off", &reply, &TestLoop)
                    .unwrap()
                    .unwrap()["ok"]
                    == true
            );
            for query in ["getblock 0 64 0", "container 0 64 0"] {
                assert!(game.control_command(query, &reply, &TestLoop).is_err());
            }
            let status = game
                .control_command("export status", &reply, &TestLoop)
                .unwrap()
                .unwrap();
            assert_eq!(status["state"], "running", "{status}");
            assert!(begin.elapsed() < Duration::from_secs(1));
            owner.disconnect(horizon_protocol::text::translatable(
                "disconnect.closed",
                &[],
            ));
            until(Duration::from_secs(2), || {
                redraw(game);
                game.pending_save.is_some()
            });
            until(Duration::from_secs(2), || {
                game.idle(&TestLoop);
                game.export.is_none()
            });
            let ended = game.mod_export_status().unwrap();
            assert_eq!((ended.state, ended.frame), (ExportState::Failed, 0));
            assert!(game.pending_save.is_some(), "server still owns its save");
            let stop = game
                .control_command("export stop", &reply, &TestLoop)
                .unwrap()
                .unwrap();
            assert_eq!(stop["state"], "idle", "{stop}");
            drop(release);
        },
    );
}

#[test]
fn held_export_accepts_exactly_the_requested_frames_and_automatic_export_gates_commands() {
    let parsed = parse_start(&[
        "take",
        "--size",
        "1080x1920",
        "--fps",
        "30000/1001",
        "--seconds",
        "2",
        "--hold",
        "--no-settle",
    ])
    .unwrap();
    assert_eq!(parsed.spec.frames, 60);
    assert!(parsed.hold && !parsed.settle);
    let mut requests = Requests {
        hold: parsed.hold,
        remaining: 0,
    };
    assert!(requests.held());
    assert_eq!(requests.add(2).unwrap(), 2);
    assert!(requests.check_command(&["look", "30", "0"]).is_err());
    assert!(requests.check_command(&["export", "stop"]).is_ok());
    assert!(requests.check_command(&["quit"]).is_ok());
    assert!(requests.check_command(&["state"]).is_ok());
    requests.captured();
    assert!(!requests.held());
    assert!(requests.check_command(&["tp", "0", "64", "0"]).is_err());
    requests.captured();
    assert!(requests.held());
    assert!(requests.add(0).is_err());
    assert!(Requests::default().add(2).is_err());

    for words in [
        &["tp", "0", "64", "0"][..],
        &["look", "0", "0"],
        &["stats", "reset"],
        &["studio", "replay", "seek", "0"],
    ] {
        assert!(!allowed_while_running(words));
    }
    for words in [
        &["export", "status"][..],
        &["export", "stop"],
        &["events"],
        &["looking-at"],
        &["find-block", "stone"],
        &["wait-for", "event", "export"],
        &["quit"],
    ] {
        assert!(allowed_while_running(words));
    }
    assert_eq!(idle()["active"], false);

    assert!(requests.check_command(&["look", "30", "0"]).is_ok());
    assert!(requests.check_command(&["pause"]).is_err());
}

#[test]
fn automatic_exports_accept_queries_without_enabling_their_mutating_variants() {
    let running = Requests::default();
    for query in [
        &["options-get", "renderDistance"][..],
        &["servers"],
        &["effects"],
        &["book"],
        &["emote"],
        &["lan", "status"],
        &["friends", "status"],
        &["pad", "status"],
        &["camera", "status"],
        &["profile", "server", "status"],
        &["profile", "status", "--side", "client"],
        &["trace"],
        &["gpu-passes"],
        &["render-capture"],
        &["parallel-tick"],
        &["gpu-culling"],
        &["section-draws"],
        &["section-cull"],
        &["section-sides"],
        &["sculk"],
    ] {
        assert!(running.check_command(query).is_ok(), "{query:?}");
    }
    for mutation in [
        &["options-set", "renderDistance", "8"][..],
        &["connect", "server"],
        &["effect", "clear"],
        &["book", "next"],
        &["emote", "stop"],
        &["lan", "close"],
        &["friends", "stop"],
        &["pad", "release"],
        &["camera", "off"],
        &["camera", "path", "play"],
        &["profile", "server", "start"],
        &["trace", "out.hzperf"],
        &["gpu-passes", "on"],
        &["render-capture", "on"],
        &["render-capture", "start"],
        &["parallel-tick", "on"],
        &["gpu-culling", "off"],
        &["section-draws", "flat"],
        &["section-cull", "off"],
        &["section-sides", "on"],
        &["sculk", "warn", "4"],
        &["hurtlog"],
    ] {
        assert!(running.check_command(mutation).is_err(), "{mutation:?}");
    }
}

#[test]
fn replay_settling_reaches_load_start_and_chunk_packets_after_respawn() {
    use horizon_client::level_loading::{LevelLoadTracker, PlayerCheck, Reason};

    // These packets arrive in three separate 30 fps steps. Respawn
    // arrives after the first frame's last tick, as at a portal.
    let mut packets = [20, 60, 85].into_iter().enumerate().peekable();
    let mut clock = ExportClock::new((30, 1)).unwrap();
    let mut load = LevelLoadTracker::new(100);
    let mut ticks = Vec::new();
    let mut has_player_column = false;
    let mut advance = |start, load: &mut LevelLoadTracker, has_player_column: &mut bool| {
        let step = clock.step(1_000_000, 50_000_000).unwrap();
        drive_replay_frame(&step, start, 1_000_000_000, |time| {
            let cursor = match time {
                ReplayFrameTime::Tick(ns) | ReplayFrameTime::End(ns) => ns,
            };
            while let Some((packet, _)) = packets.next_if(|&(_, ms)| ms * NS_PER_MS <= cursor) {
                match packet {
                    0 => load.start_client_load(1_000, Reason::NetherPortal),
                    1 => load.loading_packets_received(),
                    2 => *has_player_column = true,
                    _ => unreachable!(),
                }
            }
            if let ReplayFrameTime::Tick(ns) = time {
                ticks.push(ns);
            }
            Ok(())
        })
        .unwrap()
    };

    let mut cursor = advance(0, &mut load, &mut has_player_column);
    assert_eq!(cursor, 33_333_333);
    assert!(load.is_active());
    assert!(load.needs_load_packets(true));
    while load.needs_load_packets(has_player_column) {
        cursor = advance(cursor, &mut load, &mut has_player_column);
        assert!(cursor <= 100_000_000);
    }
    assert_eq!(cursor, 100_000_000);
    assert_eq!(ticks, [50_000_000, 100_000_000]);
    assert!(has_player_column);
    assert!(load.is_active());

    let player = PlayerCheck {
        outside_build_height: false,
        spectator: false,
        alive: true,
    };
    assert!(!load.poll_client_load(1_010, false, player));
    assert!(!load.poll_client_load(1_020, true, player));
    assert!(!load.needs_load_packets(false));
    assert!(load.poll_client_load(1_120, true, player));
    assert!(!load.is_active());
}

#[test]
fn the_tick_target_is_sampled_only_after_settle_and_slot_reservation() {
    let mut state = (ExportClock::new((24, 1)).unwrap(), 0);
    for (ready, slot, expected_calls) in [
        (false, false, 0),
        (false, true, 0),
        (true, false, 0),
        (true, true, 1),
        (true, false, 1),
        (true, true, 2),
    ] {
        let step = capture_when_ready(
            ready,
            &mut state,
            |_| {
                assert!(ready, "reserving a slot before settling");
                Ok(slot)
            },
            |(clock, samples)| {
                *samples += 1;
                Ok(clock.step(1_000_000, 50_000_000)?)
            },
        )
        .unwrap();
        assert_eq!(state.1, expected_calls);
        if ready && slot {
            assert_eq!(step.unwrap().index, expected_calls - 1);
        } else {
            assert!(step.is_none());
        }
    }
}

pub(super) fn test_session(root: &std::path::Path) -> Session {
    let folder = Arc::new(ExportFolder::create(root, "take").unwrap());
    let spec = parse_start(&["take", "--size", "16x16", "--fps", "30"])
        .unwrap()
        .spec;
    Session {
        clock: ExportClock::new(spec.fps).unwrap(),
        mod_request: None,
        stop_requested: false,
        spec,
        requests: Requests::default(),
        settle: true,
        stall_since: None,
        real: Duration::ZERO,
        visual_origin: 0,
        frame_elapsed: Duration::ZERO,
        replay: None,
        pending: None,
        draining: None,
        submitted: 0,
        folder,
        gpu: "fixture".into(),
        previous_hide_gui: false,
        released_mappings: HashSet::new(),
        server_clock: false,
        live: None,
        writer: None,
        cancel_encoder: None,
        progress: Arc::default(),
    }
}

#[test]
fn mod_status_tracks_the_current_capture_until_it_is_submitted() {
    let root = tempfile::tempdir().unwrap();
    let mut session = test_session(root.path());
    let mut api = native_export::NativeExport::default();
    assert!(session.mod_status().is_none());
    assert_eq!(
        api.request_stop(None),
        Err(mod_api::ExportError::NotRunning)
    );
    assert_eq!(
        api.request_stop(Some(&mut session)),
        Err(mod_api::ExportError::NotRunning)
    );
    session.mod_request = Some(31);
    for frame in 0..3 {
        session.begin_capture();
        let status = session.mod_status().unwrap();
        assert_eq!(
            (status.request, status.state, status.frame),
            (31, ExportState::Running, frame)
        );
        assert!(!session.can_begin_frame());
        if frame == 2 {
            api.request_stop(Some(&mut session)).unwrap();
            assert!(!session.stop_between_frames());
        }
        session.capture_submitted();
    }
    assert!(session.stop_between_frames());
    assert_eq!(session.mod_status().unwrap().frame, 3);
}

#[test]
fn mod_completion_follows_drained_output_and_the_manifest_rename() {
    let root = tempfile::tempdir().unwrap();
    let mut session = test_session(root.path());
    session.mod_request = Some(8);
    session.draining = Some(Drain::new("stopped"));
    let writer = Writer::png(Arc::clone(&session.folder), 1).unwrap();
    session.progress = writer.progress();
    for index in 0..2 {
        writer.write(index, [16, 16], vec![0; 16 * 16 * 3]).unwrap();
    }
    session.writer = Some(thread::spawn(move || writer.finish()));
    let writer = session.writer.take().unwrap();
    let completed_bytes = writer.join().unwrap().unwrap();
    let now = Instant::now();
    session.poll_writer_finish(now, STALL).unwrap();
    let job = session
        .draining
        .as_mut()
        .unwrap()
        .manifest
        .as_mut()
        .unwrap();
    let worker = std::mem::replace(
        &mut job.worker,
        Err(std::io::Error::other("joined by test")),
    );
    worker.unwrap().join().unwrap().unwrap();
    let event = session.poll_manifest_finish(now, STALL).unwrap();
    let status = session.mod_completion(&event).unwrap();
    assert_eq!(
        (status.request, status.state, status.frame, status.bytes),
        (8, ExportState::Finished, 2, completed_bytes)
    );
    let manifest: Value =
        serde_json::from_slice(&std::fs::read(session.folder.path().join("export.json")).unwrap())
            .unwrap();
    assert_eq!(manifest["state"], "stopped");
    assert_eq!(manifest["frames_written"], 2);
    assert!(session.folder.path().join("frame_000001.png").is_file());
    assert!(session.poll_manifest_finish(now, STALL).is_none());
    session.mod_request = None;
    assert!(session.mod_completion(&event).is_none());
}

#[test]
fn a_failed_mod_export_settles_with_a_failed_manifest() {
    let root = tempfile::tempdir().unwrap();
    let mut session = test_session(root.path());
    session.mod_request = Some(9);
    let mut job = session.begin_manifest("failed", Some("test readback failure".into()));
    let worker = std::mem::replace(
        &mut job.worker,
        Err(std::io::Error::other("joined by test")),
    );
    worker.unwrap().join().unwrap().unwrap();
    session.draining = Some(Drain {
        manifest: Some(job),
        ..Drain::new("failed")
    });
    let event = session.poll_manifest_finish(Instant::now(), STALL).unwrap();
    let status = session.mod_completion(&event).unwrap();
    assert_eq!(
        (status.request, status.state, status.frame),
        (9, ExportState::Failed, 0)
    );
    let manifest: Value =
        serde_json::from_slice(&std::fs::read(session.folder.path().join("export.json")).unwrap())
            .unwrap();
    assert_eq!(manifest["state"], "failed");
}

#[test]
fn world_exit_and_disconnection_report_failed_mod_completions() {
    for (request, reason) in [
        (Some(10), "export interrupted because the world closed"),
        (
            Some(11),
            "export interrupted because the client disconnected",
        ),
        (None, "export interrupted because the world closed"),
    ] {
        let root = tempfile::tempdir().unwrap();
        let mut session = test_session(root.path());
        session.mod_request = request;
        let writer = Writer::png(Arc::clone(&session.folder), 1).unwrap();
        session.progress = writer.progress();
        writer
            .write(0, session.spec.size, vec![0; 16 * 16 * 3])
            .unwrap();
        writer.finish().unwrap();

        session.draining = Some(Drain::new("stopped"));
        session.note_world_exit(reason);
        session.note_world_exit("another close path reached the same session");
        session.poll_writer_finish(Instant::now(), STALL).unwrap();
        let mut job = session.take_manifest().unwrap();
        let worker = std::mem::replace(
            &mut job.worker,
            Err(std::io::Error::other("joined by test")),
        );
        worker.unwrap().join().unwrap().unwrap();
        session.draining.as_mut().unwrap().manifest = Some(job);
        let event = session.poll_manifest_finish(Instant::now(), STALL).unwrap();
        let manifest: Value = serde_json::from_slice(
            &std::fs::read(session.folder.path().join("export.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(event["frames_written"], 1);
        assert_eq!(event["state"], manifest["state"]);
        if let Some(id) = request {
            assert_eq!(event["error"], reason);
            let status = session.mod_completion(&event).unwrap();
            assert_eq!(
                (status.request, status.state, status.frame),
                (id, ExportState::Failed, 1)
            );
            assert_eq!(status.bytes, event["bytes_written"].as_u64().unwrap());
        } else {
            assert_eq!(event["state"], "stopped");
            assert!(session.mod_completion(&event).is_none());
        }
        assert!(
            session
                .poll_manifest_finish(Instant::now(), STALL)
                .is_none()
        );
    }
}

#[test]
fn replacing_a_replay_drains_its_capture_to_a_failed_manifest() {
    use crate::game::{native_replay_tests::write_recording, replay::Replay};
    use horizon_client::studio::ReplayDriver;

    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("outgoing.mcpr");
    write_recording(&path, 1000, &[]);
    let mut replay = Replay::default();
    replay.driver = Some(Box::new(ReplayDriver::open(&path).unwrap()));
    replay.recording = "outgoing".into();
    let mut session = test_session(root.path());
    assert_eq!(
        replay
            .take_replaced_recording(Some(&mut session), None)
            .as_deref(),
        Some("outgoing")
    );
    assert!(
        session.draining.is_none(),
        "a live capture is independent of the replay"
    );

    replay.driver = Some(Box::new(ReplayDriver::open(&path).unwrap()));
    replay.recording = "outgoing".into();
    session.mod_request = Some(1);
    session.replay = Some(ReplayTime {
        generation: replay.generation,
        cursor_ns: 0,
        pre_roll: false,
        initial_tick_phase: false,
        partial: 0.0,
    });

    assert_eq!(
        replay
            .take_replaced_recording(Some(&mut session), None)
            .as_deref(),
        Some("outgoing")
    );
    assert!(replay.driver.is_none());
    session.poll_writer_finish(Instant::now(), STALL).unwrap();
    let job = session.take_manifest().unwrap();
    job.worker.unwrap().join().unwrap().unwrap();
    let status = session.mod_completion(&job.event).unwrap();
    assert_eq!((status.request, status.state), (1, ExportState::Failed));
    assert_eq!(
        job.event["error"],
        "export interrupted because the replay closed"
    );
    let bytes = std::fs::read(session.folder.path().join("export.json")).unwrap();
    let manifest: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(manifest["state"], "failed");
}

#[test]
fn flight_across_a_chunk_boundary_waits_to_capture_the_same_frame() {
    let root = tempfile::tempdir().unwrap();
    let mut session = test_session(root.path());
    let settled = (0, 0);
    assert!(terrain_ready(
        Some(Vec3::new(15.5, 64.0, 0.0)),
        settled,
        false
    ));
    session.begin_capture();
    let elapsed = session.elapsed();
    let moved = Some(Vec3::new(16.5, 64.0, 0.0));

    assert!(!terrain_ready(moved, settled, false));
    assert!(!session.can_begin_frame());
    assert_eq!(session.pending, Some(0));
    assert!(!terrain_ready(moved, (1, 0), true));

    assert!(terrain_ready(moved, (1, 0), false));
    assert_eq!(session.elapsed(), elapsed);
    assert_eq!(session.pending, Some(0));
}

#[test]
fn cancelling_a_drain_does_not_wait_for_a_blocked_writer() {
    let root = tempfile::tempdir().unwrap();
    let mut session = test_session(root.path());
    session.draining = Some(Drain::new("stopped"));
    let (release, hold) = sync_channel(0);
    session.writer = Some(thread::spawn(move || {
        hold.recv().unwrap();
        Ok(0)
    }));
    let (cancel, cancelled) = sync_channel(1);
    session.cancel_encoder = Some(Box::new(move || cancel.send(()).unwrap()));

    let (reply, result) = sync_channel(1);
    let control = thread::spawn(move || {
        assert!(!session.writer_finished());
        session.cancel_output();
        let manifest = session.begin_manifest("failed", Some("export cancelled".into()));
        reply.send(manifest.finish("export aborted")).unwrap();
    });
    let value = result.recv_timeout(Duration::from_secs(2));
    release.send(()).unwrap();
    control.join().unwrap();

    assert_eq!(value.unwrap()["state"], "failed");
    cancelled.try_recv().unwrap();
}

#[test]
fn a_stalled_writer_fails_at_the_finish_deadline() {
    let root = tempfile::tempdir().unwrap();
    let mut session = test_session(root.path());
    session.draining = Some(Drain::new("stopped"));
    let (release, hold) = sync_channel(1);
    session.writer = Some(thread::spawn(move || {
        hold.recv_timeout(Duration::from_secs(5)).unwrap();
        Ok(0)
    }));

    let start = Instant::now();
    let budget = Duration::from_millis(50);
    session.poll_writer_finish(start, budget).unwrap();
    session
        .poll_writer_finish(start + budget - Duration::from_millis(1), budget)
        .unwrap();
    assert!(session.take_manifest().is_none());
    let err = session
        .poll_writer_finish(start + budget, budget)
        .unwrap_err();
    assert_eq!(
        err.downcast_ref::<std::io::Error>().unwrap().kind(),
        std::io::ErrorKind::TimedOut
    );
    session.cancel_output();
    let manifest = session.begin_manifest("failed", Some(err.to_string()));
    assert_eq!(manifest.finish("export aborted")["state"], "failed");
    release.send(()).unwrap();
}

#[test]
fn a_stalled_manifest_fails_at_the_publication_deadline() {
    let root = tempfile::tempdir().unwrap();
    let mut session = test_session(root.path());
    let (release, hold) = sync_channel(1);
    let manifest = ManifestJob::spawn(session.status("finished"), move |_| {
        hold.recv_timeout(Duration::from_secs(5)).unwrap();
        Ok(())
    });
    let started = manifest.started;
    let publication = Arc::clone(&manifest.publication);
    session.draining = Some(Drain {
        manifest: Some(manifest),
        ..Drain::new("finished")
    });

    let budget = Duration::from_millis(50);
    assert!(session.poll_manifest_finish(started, budget).is_none());
    assert!(
        session
            .poll_manifest_finish(started + budget - Duration::from_millis(1), budget)
            .is_none()
    );
    let failed = session
        .poll_manifest_finish(started + budget, budget)
        .unwrap();
    release.send(()).unwrap();
    assert_eq!(failed["state"], "failed");
    assert_eq!(failed["ok"], false);
    assert_eq!(
        failed["error"],
        "export manifest stalled while publishing export.json"
    );
    assert_eq!(publication.state(), ManifestState::Cancelled);
    assert!(session.take_manifest().is_none());
}

#[test]
fn a_mod_finishes_failed_at_the_deadline_even_inside_manifest_rename() {
    let root = tempfile::tempdir().unwrap();
    let mut session = test_session(root.path());
    session.mod_request = Some(13);
    let (entered, publishing) = sync_channel(0);
    let (release, stalled) = sync_channel(0);
    let manifest = ManifestJob::spawn(session.status("finished"), move |publication| {
        publication.publish(|| {
            entered.send(()).unwrap();
            stalled.recv_timeout(Duration::from_secs(5)).unwrap();
            Ok(())
        })
    });
    publishing.recv_timeout(Duration::from_secs(2)).unwrap();
    let start = manifest.started;
    let publication = Arc::clone(&manifest.publication);
    session.draining = Some(Drain {
        manifest: Some(manifest),
        ..Drain::new("finished")
    });
    let budget = Duration::from_millis(50);
    assert!(
        session
            .poll_manifest_finish(start + budget / 2, budget)
            .is_none()
    );
    let event = session.poll_manifest_finish(start + budget, budget);
    assert_eq!(publication.state(), ManifestState::Publishing);
    release.send(()).unwrap();

    let event = event.expect("do not hold the export open for a stalled rename");
    assert_eq!(event["active"], false);
    assert!(
        event["error"]
            .as_str()
            .unwrap()
            .contains("publication unconfirmed")
    );
    let status = session.mod_completion(&event).unwrap();
    assert_eq!(
        (status.request, status.state, status.frame),
        (13, ExportState::Failed, 0)
    );
    assert!(
        session
            .poll_manifest_finish(start + budget, budget)
            .is_none()
    );
}

#[test]
fn an_aborted_control_export_can_publish_its_failure_after_the_reply() {
    let root = tempfile::tempdir().unwrap();
    let session = test_session(root.path());
    let (release, hold) = sync_channel(0);
    let folder = Arc::clone(&session.folder);
    let spec = session.spec.clone();
    let (published, done) = sync_channel(0);
    let mut event = session.status("failed");
    ManifestJob::mark_failed(&mut event, "readback failed");
    let job = ManifestJob::spawn(event, move |publication| {
        hold.recv_timeout(Duration::from_secs(5)).unwrap();
        let result = folder.write_manifest_tracked(
            &ExportManifest {
                spec: &spec,
                state: "failed",
                frames_written: 0,
                build: "test",
                gpu: "fixture",
            },
            publication,
        );
        published.send(result).unwrap();
        Ok(())
    });

    let event = job.finish("export aborted");
    release.send(()).unwrap();
    done.recv_timeout(Duration::from_secs(2)).unwrap().unwrap();
    assert_eq!(event["error"], "readback failed");
    assert!(session.folder.path().join("export.json").is_file());
}

#[test]
fn quitting_during_manifest_publication_reports_failure() {
    let root = tempfile::tempdir().unwrap();
    let mut session = test_session(root.path());
    let (release, hold) = sync_channel(1);
    let (started, publishing) = sync_channel(1);
    let manifest = ManifestJob::spawn(session.status("stopped"), move |_| {
        started.send(()).unwrap();
        hold.recv_timeout(Duration::from_secs(5)).unwrap();
        Ok(())
    });
    let publication = Arc::clone(&manifest.publication);
    publishing.recv_timeout(Duration::from_secs(2)).unwrap();
    session.draining = Some(Drain {
        manifest: Some(manifest),
        ..Drain::new("stopped")
    });
    let (reply, result) = sync_channel(1);
    let control = thread::spawn(move || {
        let job = session.take_manifest().unwrap();
        assert!(!job.is_finished());
        reply
            .send(job.finish("export cancelled because the game is closing"))
            .unwrap();
    });
    let quit = result.recv_timeout(Duration::from_secs(2));
    release.send(()).unwrap();
    control.join().unwrap();
    let quit = quit.unwrap();
    assert_eq!(quit["state"], "failed");
    assert_eq!(quit["ok"], false);
    assert_eq!(
        quit["error"],
        "export cancelled because the game is closing"
    );
    assert_eq!(publication.state(), ManifestState::Cancelled);
}

#[test]
fn quitting_after_manifest_rename_keeps_the_published_state() {
    let root = tempfile::tempdir().unwrap();
    let session = test_session(root.path());
    let folder = Arc::clone(&session.folder);
    let (renamed, published) = sync_channel(1);
    let (release, cleanup) = sync_channel(1);
    let spec = session.spec.clone();
    let manifest = ManifestJob::spawn(session.status("stopped"), move |publication| {
        folder.write_manifest_tracked(
            &ExportManifest {
                spec: &spec,
                state: "stopped",
                frames_written: 0,
                build: "test",
                gpu: "fixture",
            },
            publication,
        )?;
        renamed.send(()).unwrap();
        // Keep the worker busy after a real rename, as during slow staging cleanup.
        cleanup.recv_timeout(Duration::from_secs(5)).unwrap();
        Ok(())
    });
    published.recv_timeout(Duration::from_secs(2)).unwrap();
    assert!(!manifest.worker_finished());

    let (reply, result) = sync_channel(1);
    let control = thread::spawn(move || {
        reply
            .send(manifest.finish("export cancelled because the game is closing"))
            .unwrap();
    });
    let event = result.recv_timeout(Duration::from_secs(2));
    release.send(()).unwrap();
    control.join().unwrap();

    let event = event.unwrap();
    let file = std::fs::File::open(session.folder.path().join("export.json")).unwrap();
    let manifest: Value = serde_json::from_reader(file).unwrap();
    assert_eq!(event["ok"], true);
    assert_eq!(event["state"], "stopped");
    assert_eq!(event["state"], manifest["state"]);
}

#[test]
fn stopping_flushes_queued_frames_and_writes_the_final_status() {
    let root = tempfile::tempdir().unwrap();
    let mut session = test_session(root.path());
    let writer = Writer::png(Arc::clone(&session.folder), 1).unwrap();
    session.progress = writer.progress();
    writer
        .write(0, session.spec.size, vec![19; 16 * 16 * 3])
        .unwrap();
    session.submitted = 1;
    session.draining = Some(Drain::new("stopped"));
    session.writer = Some(thread::spawn(move || writer.finish()));
    let deadline = Instant::now() + Duration::from_secs(5);
    while !session.writer_finished() {
        assert!(Instant::now() < deadline);
        thread::yield_now();
    }
    assert_eq!(session.status("draining")["active"], true);
    session
        .poll_writer_finish(Instant::now(), Duration::from_secs(1))
        .unwrap();
    let manifest = session.take_manifest().unwrap();
    while !manifest.is_finished() {
        assert!(Instant::now() < deadline);
        thread::yield_now();
    }
    let stopped = manifest.finish("export manifest is pending");
    assert_eq!(stopped["active"], false);
    assert_eq!(stopped["state"], "stopped");
    assert_eq!(stopped["frames_written"], 1);
    let dir = session.folder.path();
    let manifest: Value =
        serde_json::from_slice(&std::fs::read(dir.join("export.json")).unwrap()).unwrap();
    assert_eq!(manifest["state"], "stopped");
    assert_eq!(manifest["frames_written"], 1);
    let file = std::io::BufReader::new(std::fs::File::open(dir.join("frame_000000.png")).unwrap());
    let mut reader = png::Decoder::new(file).read_info().unwrap();
    let mut pixels = vec![0; 16 * 16 * 3];
    reader.next_frame(&mut pixels).unwrap();
    assert!(pixels.iter().all(|&p| p == 19));
}

/// A replay packet schedules a three-tick entity move. At a clock boundary
/// the packet must reach the entity before the corresponding client tick.
#[derive(Default)]
struct Entity {
    x: f64,
    target: f64,
    ticks: u32,
}

impl Entity {
    fn packets(&mut self, packets: Vec<TimestampedPacket>) {
        for pkt in packets {
            if let Ok(play::Clientbound::EntityPositionSync(sync)) =
                play::Clientbound::decode(pkt.id, &pkt.payload)
                && let play::PositionPath::Linear([x, ..]) = sync.path
            {
                self.target = x;
                self.ticks = 3;
            }
        }
    }

    fn tick(&mut self) {
        if self.ticks != 0 {
            self.x += (self.target - self.x) / f64::from(self.ticks);
            self.ticks -= 1;
        }
    }
}

#[test]
fn replay_frame_rates_and_pre_roll_deliver_moves_at_the_same_recording_ticks() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("moves.mcpr");
    let mut writer = McprWriter::new(
        path.clone(),
        Metadata {
            duration: 1500,
            ..Default::default()
        },
    )
    .unwrap();
    let mut store = |ms, packet: play::Clientbound| {
        let raw = packet.encode();
        let mut input = Reader::new(&raw);
        let id = input.varint().unwrap();
        writer.write_packet(ms, id, input.rest()).unwrap();
    };
    store(
        0,
        play::Clientbound::Login(play::Login {
            player_id: 1,
            hardcore: false,
            levels: vec!["minecraft:overworld".into()],
            max_players: 1,
            chunk_radius: 2,
            simulation_distance: 2,
            reduced_debug_info: false,
            show_death_screen: true,
            limited_crafting: false,
            spawn: play::SpawnInfo {
                dimension_type: 0,
                dimension: "minecraft:overworld".into(),
                game_type: 0,
                previous_game_type: None,
                flat: false,
                last_death: None,
                portal_cooldown: 0,
                sea_level: 63,
            },
            online_mode: false,
            enforces_secure_chat: false,
        }),
    );
    for (time, x) in [
        (100, 6.0),
        (200, 15.0),
        (800, 18.0),
        (950, 27.0),
        (1000, 37.0),
    ] {
        store(
            time,
            play::Clientbound::EntityPositionSync(play::EntityPositionSync {
                id: 2,
                path: play::PositionPath::Linear([x, 64.0, 0.0]),
                yaw: 0.0,
                pitch: 0.0,
                head_yaw: 0.0,
                on_ground: true,
            }),
        );
    }
    writer.finish(1500).unwrap();
    let open = || ReplayDriver::open(&path).unwrap();
    let mut driver = open();
    let mut normal = Entity::default();
    for _ in 0..20 {
        normal.packets(driver.advance(Duration::from_millis(50)).unwrap());
        normal.tick();
    }
    assert_eq!(driver.position_ms(), 1000);
    // The move at 950 got one tick (18 -> 21) before the move at 1000 replaced it.
    assert_eq!(normal.x, 21.0 + 16.0 / 3.0);

    for (fps, speed) in [(24, 1), (30, 1), (60, 1), (24, 2), (30, 3), (60, 3)] {
        let mut clock = ExportClock::new((fps, 1)).unwrap();
        let mut driver = open();
        let mut actual = Entity::default();
        let mut cursor = 0;
        while cursor < 1_000_000_000 {
            let step = clock.step(speed * 1_000_000, 50_000_000).unwrap();
            cursor = drive_replay_frame(&step, cursor, 1_000_000_000, |time| {
                let ns = match time {
                    ReplayFrameTime::Tick(ns) | ReplayFrameTime::End(ns) => ns,
                };
                actual.packets(driver.advance_to(recording_ms(ns))?);
                if matches!(time, ReplayFrameTime::Tick(_)) {
                    actual.tick();
                }
                Ok(())
            })
            .unwrap();
        }
        assert_eq!(driver.position_ms(), 1000);
        assert_eq!(actual.x, normal.x, "{fps} fps at {speed}x");
    }

    // Reconstruct a standalone replay sought past the target. Pre-roll
    // supplies all the entity ticks that a direct seek skipped.
    driver.seek_and_collect(1200).unwrap();
    let (start, ticks) = pre_roll_times(1000);
    let mut rebuilt = Entity::default();
    rebuilt.packets(driver.seek_and_collect(start).unwrap());
    let mut pre_rolled = 0;
    for time in ticks {
        pre_rolled += 1;
        rebuilt.packets(driver.advance_to(recording_ms(time)).unwrap());
        rebuilt.tick();
    }
    assert_eq!(pre_rolled, 20);
    assert_eq!(rebuilt.x, normal.x);
    assert_eq!(rebuilt.ticks, normal.ticks);
}

use super::*;

#[test]
fn names_become_folder_slugs() {
    assert_eq!(slug("My Bug!"), "my-bug");
    assert_eq!(slug("  "), "session");
    assert_eq!(slug("a/b"), "a-b");
}

#[test]
fn a_replay_timeout_the_clock_cannot_hold_is_refused() {
    assert_eq!(replay_timeout(Some("300")).unwrap(), 300);
    assert_eq!(replay_timeout(Some("86400")).unwrap(), 86400);
    for bad in [None, Some("x"), Some("-1"), Some("18446744073709551615")] {
        let error = replay_timeout(bad).unwrap_err().to_string();
        assert!(error.contains("--timeout"), "{bad:?}: {error}");
    }
}

#[test]
fn a_world_copy_skips_the_lock_and_symlinks() {
    let root = std::env::temp_dir().join(format!("horizon-repro-test-{}", std::process::id()));
    let src = root.join("src");
    let dst = root.join("dst");
    fs::create_dir_all(src.join("region")).unwrap();
    fs::write(src.join("level.dat"), b"level").unwrap();
    fs::write(src.join("session.lock"), b"lock").unwrap();
    fs::write(src.join("region/world.mca"), b"region").unwrap();
    copy_tree(&src, &dst).unwrap();
    assert!(dst.join("level.dat").is_file());
    assert!(dst.join("region/world.mca").is_file());
    assert!(!dst.join("session.lock").exists());
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn a_trace_event_round_trips_through_an_inputs_line() {
    let event = TraceEvent {
        seq: 3,
        tick: 42,
        ms: 137,
        origin: InputOrigin::User,
        kind: TraceKind::Key {
            key: "key.keyboard.w".into(),
            action: "down".into(),
        },
    };
    let line = serde_json::to_string(&event).unwrap();
    let back: TraceEvent = serde_json::from_str(&line).unwrap();
    assert_eq!(back.seq, 3);
    assert_eq!(back.origin, InputOrigin::User);
    assert!(matches!(back.kind, TraceKind::Key { ref key, .. } if key == "key.keyboard.w"));
}

#[test]
fn every_trace_kind_survives_a_hand_written_line() {
    let lines = [
        r#"{"seq":1,"tick":1,"ms":0,"origin":"user","kind":"key","key":"key.keyboard.w","action":"down"}"#,
        r#"{"seq":2,"tick":2,"ms":10,"origin":"user","kind":"mouse","button":"key.mouse.left","action":"down"}"#,
        r#"{"seq":3,"tick":3,"ms":20,"origin":"user","kind":"wheel","x":0.0,"y":1.0,"lines":true}"#,
        r#"{"seq":4,"tick":4,"ms":30,"origin":"user","kind":"cursor","x":1.5,"y":2.5}"#,
        r#"{"seq":5,"tick":5,"ms":40,"origin":"user","kind":"motion","x":10.0,"y":-2.0}"#,
        r#"{"seq":6,"tick":6,"ms":50,"origin":"agent","kind":"pad","button":"south","action":"down"}"#,
        r#"{"seq":7,"tick":7,"ms":60,"origin":"agent","kind":"command","line":"key w down"}"#,
    ];
    let events: Vec<TraceEvent> = lines
        .iter()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(events.len(), 7);
    // Each kind keeps what the replay needs.
    assert!(matches!(events[0].kind, TraceKind::Key { .. }));
    assert!(matches!(events[1].kind, TraceKind::Mouse { .. }));
    assert!(matches!(
        events[2].kind,
        TraceKind::Wheel { lines: true, .. }
    ));
    assert!(matches!(events[3].kind, TraceKind::Cursor { .. }));
    assert!(matches!(events[4].kind, TraceKind::Motion { .. }));
    assert!(matches!(events[5].kind, TraceKind::Pad { .. }));
    assert!(matches!(events[6].kind, TraceKind::Command { .. }));
}

#[test]
fn only_input_movement_and_camera_commands_replay() {
    for name in [
        "key",
        "mouse",
        "look",
        "click-slot",
        "goto",
        "pad",
        "camera",
    ] {
        assert!(REPLAY_COMMANDS.contains(&name), "{name}");
    }
    for name in [
        "world-delete",
        "world-rename",
        "connect",
        "chat",
        "command",
        "quit",
    ] {
        assert!(!REPLAY_COMMANDS.contains(&name), "{name}");
    }
}

#[test]
fn the_bundle_status_loses_the_server_and_clipboard() {
    let status = json!({
        "server": { "address": "mc.example.net", "players": [{"name": "Alice"}] },
        "name_tags": ["Alice"],
        "sidebar": "scores",
        "input": { "recording": { "dir": "/home/alice/recordings/x" } },
        "debug": { "clipboard": "invite-code", "fps": 60 },
        "fps": 60,
    });
    let reduced = bundle_status(&status);
    assert!(reduced.get("server").is_none());
    assert!(reduced.get("name_tags").is_none());
    assert!(reduced.get("sidebar").is_none());
    assert!(reduced.get("input").is_none());
    assert!(reduced.pointer("/debug/clipboard").is_none());
    assert_eq!(reduced["fps"], 60);
}

#[test]
fn the_scrubber_hides_the_world_and_the_user() {
    let status = json!({
        "server": { "address": "mc.example.net", "name": "Example" },
        "input": { "recording": { "world": "Secret World" } },
    });
    let scrubber = bundle_scrubber(Path::new("/home/alice/recordings/x"), &status);
    let text = scrubber.scrub("play on Example at mc.example.net in Secret World, /home/alice");
    assert!(!text.contains("Example"), "{text}");
    assert!(!text.contains("mc.example.net"), "{text}");
    assert!(!text.contains("Secret World"), "{text}");
    assert!(!text.contains("/home/alice"), "{text}");
}

#[test]
fn an_export_name_that_is_taken_gets_a_number() {
    let root = std::env::temp_dir().join(format!("horizon-repro-dest-{}", std::process::id()));
    fs::create_dir_all(&root).unwrap();
    let first = root.join("repro.zip");
    fs::write(&first, b"x").unwrap();
    assert_eq!(unique_dest(&first), root.join("repro (1).zip"));
    let _ = fs::remove_dir_all(&root);
}

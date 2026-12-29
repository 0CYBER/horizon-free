use super::*;

#[test]
fn click_at_names_left_right_and_middle() {
    let button = |line: &[&str]| click_at_button(&parse_args(line));
    assert_eq!(button(&["10", "20"]).unwrap(), MouseButton::Left);
    assert_eq!(button(&["10", "20", "right"]).unwrap(), MouseButton::Right);
    assert_eq!(
        button(&["10", "20", "right", "--if-frame", "120"]).unwrap(),
        MouseButton::Right
    );
    assert_eq!(
        button(&["10", "20", "middle"]).unwrap(),
        MouseButton::Middle
    );
    assert!(button(&["10", "20", "shift"]).is_err());
    assert!(
        button(&["10", "20", "--middle"]).is_err(),
        "an option is no button"
    );
    assert!(button(&["10", "20", "right", "middle"]).is_err());
}

#[test]
#[ignore = "daily"]
fn region_adoption_agent_state_reports_the_actual_title_mode() {
    crate::game::native_entity_refs::tests::with_game(|game| {
        use horizon_client::title::{Mode, Title, list_worlds};
        let scratch = tempfile::tempdir().unwrap();
        let saves = scratch.path().join("saves");
        horizon_client::save::Level {
            name: "Moor".into(),
            ..Default::default()
        }
        .write(&saves.join("Moor"))
        .unwrap();
        let world = list_worlds(&saves).remove(0);
        let mut title = Title::new(saves, scratch.path(), "");
        title.mode = Mode::Edit {
            world: world.clone(),
            name: "Typed name".into(),
            focused: true,
            adopt_regions: true,
        };
        game.title = Some(title);
        assert_eq!(
            game.title_value(),
            json!({"mode":"edit-world", "folder":"Moor", "fields":{"name":"Typed name"}, "focus":"name", "adopt_biome_regions":true})
        );
        game.title.as_mut().unwrap().mode = Mode::AdoptBiomeRegions {
            world,
            name: "Typed name".into(),
        };
        assert_eq!(
            game.title_value(),
            json!({"mode":"adopt-biome-regions", "folder":"Moor", "name":"Moor"})
        );
    });
}

#[test]
fn whole_goto_coordinates_name_a_block() {
    assert!(whole("8") && whole("-12"));
    assert!(!whole("8.0") && !whole("8.25") && !whole("1e2"));
}

#[test]
#[ignore = "daily"]
fn death_or_world_close_interrupts_a_jump_even_at_the_deadline() {
    crate::game::native_entity_refs::tests::with_game(|game| {
        let release_tick = game.ticks + 3;
        let jump = || TaskKind::Jump {
            release_tick,
            from_y: 64.0,
        };
        // Immediate respawn can leave no death screen for the next frame to see.
        let (reply, received) = std::sync::mpsc::channel();
        game.agent.task = Some(Task {
            input_seq: 0,
            kind: jump(),
            name: "jump",
            reply,
            cancelled: Arc::default(),
            deadline: Instant::now(),
        });
        game.agent_player_died();
        assert!(!game.agent_busy());
        let reply: Value = serde_json::from_str(&received.try_recv().unwrap()).unwrap();
        assert_eq!(reply["error"], "the player died");
        assert!(reply.get("ok").is_none());

        game.player = None;
        let reply = game.step_task(&mut jump(), true).unwrap();
        assert_eq!(reply["error"], "the world closed");
        assert!(reply.get("ok").is_none());
    });
}

#[test]
fn only_wait_keeps_held_input() {
    assert!(!TaskKind::Wait { until_tick: 40 }.releases_input());
    let jump = TaskKind::Jump {
        release_tick: 4,
        from_y: 64.0,
    };
    assert!(jump.releases_input());
}

#[test]
fn block_box_limits_inclusive_volume_without_overflow() {
    assert_eq!(
        block_box([31, 0, 31], [0, 31, 0]).unwrap(),
        ([0; 3], [31; 3])
    );
    assert!(block_box([0; 3], [32768, 0, 0]).is_err());
    assert!(block_box([0; 3], [2_097_151; 3]).is_err());
    assert!(block_box([i32::MIN; 3], [i32::MAX; 3]).is_err());
}

#[test]
fn parses_flags_and_values() {
    assert!(
        parse_args(&["--timeout", "NaN"])
            .num("timeout", 0.0)
            .is_err()
    );
    assert!(parse_args(&["inf"]).f64(0, "SECONDS").is_err());
    let a = parse_args(&["1", "2", "--near", "3", "--sprint", "--timeout=9", "-4"]);
    assert_eq!(a.pos, ["1", "2", "-4"]);
    assert_eq!(a.flags["near"], Some("3"));
    assert_eq!(a.flags["sprint"], None);
    assert_eq!(a.flags["timeout"], Some("9"));
    assert_eq!(a.num("near", 0.0).unwrap(), 3.0);
    assert_eq!(a.num("missing", 7.0).unwrap(), 7.0);
    assert!(a.f64(5, "X").is_err());
    assert_eq!(a.block_pos(0).ok(), Some([1, 2, -4]));
    assert!(a.block_pos(1).is_err());
    assert_eq!(
        parse_args(&["-1", "64", "2"]).block_pos(0).unwrap(),
        [-1, 64, 2]
    );
}

#[test]
fn yaw_and_pitch_follow_minecraft() {
    let (yaw, pitch) = yaw_pitch([0.0; 3], [0.0, 0.0, 1.0]);
    assert!(yaw.abs() < 1e-4 && pitch.abs() < 1e-4);
    let (yaw, _) = yaw_pitch([0.0; 3], [-1.0, 0.0, 0.0]);
    assert!((yaw - 90.0).abs() < 1e-4);
    let (_, pitch) = yaw_pitch([0.0; 3], [0.0, -1.0, 0.0]);
    assert!((pitch - 90.0).abs() < 1e-4);
}

#[test]
fn faces_round_trip() {
    for (name, dir) in FACES {
        assert_eq!(face_dir(name).unwrap(), dir);
        assert_eq!(face_name(dir), name);
    }
    assert!(face_dir("sideways").is_err());
}

#[test]
fn inventory_delta() {
    let before = BTreeMap::from([("a".to_owned(), 2), ("b".to_owned(), 1)]);
    let after = BTreeMap::from([("a".to_owned(), 5), ("c".to_owned(), 1)]);
    let d = delta(&before, &after);
    assert_eq!(
        d,
        BTreeMap::from([
            ("a".to_owned(), 3),
            ("b".to_owned(), -1),
            ("c".to_owned(), 1)
        ])
    );
}

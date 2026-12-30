use super::*;

#[test]
fn extra_buttons_survive_rebinding_and_report_independent_edges() {
    use Button::{C, GL, GR, L4, L5, R4, R5};
    let mut settings = PadSettings::default();
    let mut state = PadState::default();
    let mut edges = Edges::default();
    for (i, button) in [C, GL, GR, L4, L5, R4, R5].into_iter().enumerate() {
        settings.bind(&format!("key.hotbar.{}", i + 1), Some(button));
        state.set(button, true);
        assert_eq!(edges.update(&state.by_letter(), 0.5), [(button, true)]);
    }
    let restored = PadSettings::parse(&settings.serialize());
    for (i, button) in [C, GL, GR, L4, L5, R4, R5].into_iter().enumerate() {
        let action = format!("key.hotbar.{}", i + 1);
        assert_eq!(restored.binding(&action), Some(button));
        state.set(button, false);
        assert_eq!(edges.update(&state, 0.5), [(button, false)]);
    }
}

#[test]
fn every_bindable_action_reaches_the_game() {
    for (action, _) in ACTIONS {
        assert!(route(action).is_some(), "{action} has nowhere to go");
    }
}

#[test]
fn a_held_drop_repeats_then_throws_the_stack() {
    let t = Instant::now();
    let at = |ms: u64| t + Duration::from_millis(ms);
    let (delay, interval) = (Duration::from_millis(350), Duration::from_millis(90));
    let mut held = HeldDrop::new(t, delay);
    assert_eq!(held.due(at(100), interval), None, "a tap is one item");
    assert_eq!(held.due(at(349), interval), None);
    assert_eq!(held.due(at(350), interval), Some(DropStep::One));
    assert_eq!(held.due(at(400), interval), None, "not before the interval");
    assert_eq!(held.due(at(440), interval), Some(DropStep::One));
    assert_eq!(held.due(at(999), interval), Some(DropStep::One));
    assert_eq!(held.due(at(1000), interval), None);
    assert_eq!(held.due(at(1100), interval), Some(DropStep::Stack));
    assert_eq!(held.due(at(1200), interval), Some(DropStep::Stack));
    assert_eq!(held.due(at(1201), interval), None);
}

#[test]
fn the_later_actions_have_no_default_button_and_leave_saved_bindings() {
    let defaults = PadSettings::default();
    for action in [
        "key.fullscreen",
        "key.otherPlayers",
        "key.quickActions",
        "key.saveToolbarActivator",
        "key.loadToolbarActivator",
        "key.hotbar.1",
        "key.hotbar.9",
    ] {
        assert_eq!(defaults.binding(action), None, "{action}");
    }
    let read = PadSettings::parse(
        "bindLayout:1
bind_key.jump:east
bind_key.hotbar.2:north
",
    );
    assert_eq!(read.binding("key.jump"), Some(Button::East));
    assert_eq!(read.binding("key.inventory"), Some(Button::North));
    assert_eq!(
        read.actions_of(Button::North),
        ["key.inventory", "key.hotbar.2"]
    );
}

#[test]
fn navigation_preferences_migrate_and_round_trip() {
    // An older file, with the removed menuNavigation key: bindings kept.
    let legacy =
        PadSettings::parse("menuNavigation:pointer\nbind_key.jump:east\nlookSensitivity:0.7\n");
    assert_eq!(legacy.binding("key.jump"), Some(Button::East));
    assert_eq!(legacy.look_sensitivity, 0.7);
    let mut other = legacy;
    other.pointer_speed = 2.5;
    other.scroll_speed = 24.0;
    other.repeat_delay = 0.6;
    other.repeat_interval = 0.12;
    assert_eq!(PadSettings::parse(&other.serialize()), other);
    let invalid = PadSettings::parse(
        "pointerSpeed:NaN\nscrollSpeed:inf\nrepeatDelay:-10\nrepeatInterval:20\n",
    );
    assert_eq!((invalid.pointer_speed, invalid.scroll_speed), (1.0, 12.0));
    assert_eq!((invalid.repeat_delay, invalid.repeat_interval), (0.1, 0.3));
    let bounded = PadSettings::parse(
        "pointerSpeed:10\nscrollSpeed:-1\nrepeatDelay:NaN\nrepeatInterval:inf\n",
    );
    assert_eq!((bounded.pointer_speed, bounded.scroll_speed), (3.0, 1.0));
    assert_eq!(
        (bounded.repeat_delay, bounded.repeat_interval),
        (0.35, 0.09)
    );
}

#[test]
fn ownership_requires_new_activity_and_ignores_drift() {
    let settings = PadSettings::default();
    let mut p1 = Activity::default();
    let mut p2 = Activity::default();
    let mut state = PadState {
        left: [0.04, 0.03],
        ..PadState::default()
    };
    assert!(!p1.observe(&state, &settings));
    state.set(Button::South, true);
    assert!(p1.observe(&state, &settings));
    assert!(
        !p1.observe(&state, &settings),
        "held pad cannot reclaim mouse ownership"
    );
    assert!(
        p2.observe(&state, &settings),
        "another player's tracker is independent"
    );
    state.set(Button::South, false);
    assert!(!p1.observe(&state, &settings));
    state.left = [0.5, 0.0];
    assert!(p1.observe(&state, &settings));
    state.left = [0.52, 0.0];
    assert!(!p1.observe(&state, &settings));
    for x in [0.54, 0.56] {
        state.left = [x, 0.0];
        assert!(!p1.observe(&state, &settings));
    }
    state.left = [0.6, 0.0];
    assert!(
        p1.observe(&state, &settings),
        "slow intentional movement accumulates"
    );
    state.left = [0.0; 2];
    state.triggers[0] = 0.5;
    assert!(p1.observe(&state, &settings));
    state.triggers[0] = 0.35;
    assert!(!p1.observe(&state, &settings));
    state.triggers[0] = 0.45;
    assert!(
        !p1.observe(&state, &settings),
        "trigger threshold noise is not new activity"
    );
}

#[test]
fn cancelled_holds_stay_released_until_neutral_then_press_again() {
    let mut edges = Edges::default();
    let mut state = PadState::default();
    state.set(Button::South, true);
    state.triggers[1] = 0.8;
    assert_eq!(
        edges.update(&state, 0.4),
        vec![(Button::South, true), (Button::RightTrigger, true)]
    );
    assert_eq!(
        edges.cancel(),
        vec![(Button::South, false), (Button::RightTrigger, false)]
    );
    assert!(edges.update(&state, 0.4).is_empty());
    state.triggers[1] = 0.35;
    assert!(edges.update(&state, 0.4).is_empty());
    assert!(edges.update(&PadState::default(), 0.4).is_empty());
    assert_eq!(edges.update(&state, 0.4), vec![(Button::South, true)]);
    state.triggers[1] = 0.7;
    assert_eq!(
        edges.update(&state, 0.4),
        vec![(Button::RightTrigger, true)]
    );
}

#[test]
fn every_action_has_its_default() {
    let s = PadSettings::default();
    assert_eq!(s.actions_of(Button::South), ["key.jump"]);
    assert_eq!(s.actions_of(Button::RightTrigger), ["key.attack"]);
    assert_eq!(s.actions_of(Button::LeftTrigger), ["key.use"]);
    assert_eq!(s.actions_of(Button::North), ["key.inventory"]);
    assert_eq!(s.actions_of(Button::RightBumper), [HOTBAR_NEXT]);
    assert!(s.actions_of(Button::Start).is_empty());
    // Every default action names a key mapping or a pad action.
    for (action, _) in ACTIONS {
        assert!(
            action.starts_with("pad.") || crate::keybinds::all_mappings().any(|m| m.0 == *action),
            "{action}"
        );
    }
}

#[test]
fn playing_in_the_background_is_off_until_saved_on() {
    assert!(!PadSettings::parse("vibration:false\n").play_in_background);
    let mut on = PadSettings::default();
    assert!(!on.play_in_background);
    on.play_in_background = true;
    assert!(PadSettings::parse(&on.serialize()).play_in_background);
}

#[test]
fn a_file_from_before_these_defaults_keeps_its_buttons() {
    // Saved settings that never bound D-pad down: it stays on the advancements.
    let s = PadSettings::parse("vibration:false\nbind_key.chat:up\n");
    assert_eq!(s.binding("key.advancements"), Some(Button::DPadDown));
    assert_eq!(s.binding("key.chat"), Some(Button::DPadUp));
    assert_eq!(s.binding("key.drop"), Some(Button::East));
    assert_eq!(s.binding("key.togglePerspective"), Some(Button::DPadUp));
    assert_eq!(s.binding("key.playerlist"), Some(Button::Select));
    assert!(!s.conflicts("key.advancements"));
    // Advancements moved by hand stays moved, and the file stays this way from then on.
    let s = PadSettings::parse("bind_key.advancements:left\nbind_key.drop:down\n");
    assert_eq!(s.binding("key.advancements"), Some(Button::DPadLeft));
    assert_eq!(s.binding("key.drop"), Some(Button::DPadDown));
    assert_eq!(PadSettings::parse(&s.serialize()), s);
}

#[test]
fn a_new_player_drops_on_d_pad_down_and_chats_on_d_pad_up() {
    for s in [PadSettings::default(), PadSettings::parse("")] {
        assert_eq!(s.binding("key.drop"), Some(Button::DPadDown));
        assert_eq!(s.binding("key.chat"), Some(Button::DPadUp));
        assert_eq!(s.binding("key.togglePerspective"), Some(Button::Select));
        assert_eq!(s.binding("key.playerlist"), None);
        assert_eq!(s.binding("key.advancements"), None);
    }
    let s = PadSettings::parse(&PadSettings::default().serialize());
    assert_eq!(s, PadSettings::default());
}

#[test]
fn settings_round_trip_and_store_only_changes() {
    let mut s = PadSettings::default();
    assert!(!s.serialize().contains("bind_"));
    s.bind("key.jump", Some(Button::East));
    s.bind("key.drop", None);
    s.bind("key.sneak", Some(Button::RightStick));
    s.invert_y = true;
    s.mixed_input = true;
    s.trackpad_shortcuts = true;
    s.look_sensitivity = 0.75;
    s.glyphs = GlyphStyle::PlayStation;
    s.nintendo_letters = !s.nintendo_letters;
    s.guide_detail = GuideDetail::Basic;
    let text = s.serialize();
    assert!(text.contains(&format!("nintendoLetters:{}\n", s.nintendo_letters)));
    assert!(text.contains("bind_key.jump:east\n"));
    assert!(text.contains("bind_key.drop:none\n"));
    assert!(!text.contains("key.sneak"));
    let back = PadSettings::parse(&text);
    assert_eq!(back, s);
    assert_eq!(back.binding("key.drop"), None);
    assert_eq!(back.actions_of(Button::East), ["key.jump"]);
    // Garbage keeps the defaults.
    let odd = PadSettings::parse(
        "lookSensitivity:NaN\nbind_key.nope:south\nbind_key.jump:x9\nbindLayout:1\n",
    );
    assert_eq!(
        odd.look_sensitivity,
        PadSettings::default().look_sensitivity
    );
    assert_eq!(odd.binding("key.jump"), Some(Button::South));
    assert_eq!(odd.actions_of(Button::South), ["key.jump"]);
}

#[test]
fn lines_this_game_doesnt_read_survive_a_save() {
    // A newer Horizon's setting, an action this game doesn't have, a button it doesn't know.
    let text = "bindLayout:2\nhapticStrength:0.4\nbind_horizon:dash:south\nbind_key.jump:paddle1\n";
    let s = PadSettings::parse(text);
    assert_eq!(
        s.binding("key.jump"),
        Some(Button::South),
        "the default meanwhile"
    );
    let saved = s.serialize();
    for line in [
        "hapticStrength:0.4\n",
        "bind_horizon:dash:south\n",
        "bind_key.jump:paddle1\n",
    ] {
        assert!(saved.contains(line), "{line} lost from\n{saved}");
    }
    assert_eq!(PadSettings::parse(&saved), s);
    // Bound here since, the action's own line is the one written.
    let mut s = s;
    s.bind("key.jump", Some(Button::West));
    let saved = s.serialize();
    assert!(!saved.contains("paddle1"), "{saved}");
    assert_eq!(
        PadSettings::parse(&saved).binding("key.jump"),
        Some(Button::West)
    );
}

#[test]
fn a_newer_bind_layout_is_kept() {
    let newer = BIND_LAYOUT + 1;
    let s = PadSettings::parse(&format!("bindLayout:{newer}\nvibration:false\n"));
    assert!(s.serialize().contains(&format!("bindLayout:{newer}\n")));
    let s = PadSettings::parse("bindLayout:1\nvibration:false\n");
    assert!(
        s.serialize()
            .contains(&format!("bindLayout:{BIND_LAYOUT}\n"))
    );
}

#[test]
fn ultimate2_right_stick_on_z_without_sdl() {
    let (left, right) = stick_axes(
        [0.2, 0.3],
        [0.7, -0.9],
        -0.5,
        Some(BITDO_ULTIMATE2_VID_PID.0),
        Some(BITDO_ULTIMATE2_VID_PID.1),
        false,
    );
    assert_eq!(left, [0.2, 0.3]);
    assert_eq!(
        right,
        [-0.5, -0.7],
        "X from LeftZ, Y from RightStickX, turned over"
    );
    let kept = stick_axes(
        [0.2, 0.3],
        [0.7, -0.9],
        -0.5,
        Some(BITDO_ULTIMATE2_VID_PID.0),
        Some(BITDO_ULTIMATE2_VID_PID.1),
        true,
    );
    assert_eq!(kept, ([0.2, 0.3], [0.7, -0.9]), "SDL row already remapped");
    let other = stick_axes(
        [0.0, 0.0],
        [1.0, 0.0],
        0.5,
        Some(0x045e),
        Some(0x028e),
        false,
    );
    assert_eq!(other, ([0.0, 0.0], [1.0, 0.0]));
}

#[test]
fn a_nintendo_pad_by_its_letters_confirms_with_a() {
    // The pad's A sits on the right (East): going by letters it plays South, confirm and jump.
    let mut pad = PadState::default();
    pad.set(Button::East, true);
    pad.set(Button::LeftBumper, true);
    pad.left = [0.5, -0.25];
    let parts = pad.by_letter();
    assert!(parts.held(Button::South));
    assert!(!parts.held(Button::East));
    // Other buttons and the sticks stay; reading by letters again gives the pad back.
    assert!(parts.held(Button::LeftBumper));
    assert_eq!(parts.left, [0.5, -0.25]);
    assert_eq!(parts.by_letter(), pad);
}

#[test]
fn steams_keyboard_only_when_steam_started_the_game() {
    let env = |vars: &'static [(&'static str, &'static str)]| {
        move |name: &str| {
            vars.iter()
                .find(|(k, _)| *k == name)
                .map(|(_, v)| v.to_string())
        }
    };
    let steam = env(&[("SteamGameId", "123")]);
    let deck = env(&[("SteamAppId", "123"), ("SteamDeck", "1")]);
    let outside = env(&[]);
    assert!(steam_keyboard_in(TextKeyboard::Steam, steam));
    assert!(!steam_keyboard_in(TextKeyboard::Auto, steam));
    assert!(steam_keyboard_in(TextKeyboard::Auto, deck));
    assert!(!steam_keyboard_in(TextKeyboard::Horizon, deck));
    // Chosen outside Steam, nothing would answer: Horizon's keyboard opens instead.
    assert!(!steam_keyboard_in(TextKeyboard::Steam, outside));
}

#[test]
fn letters_follow_a_nintendo_pad_or_the_nintendo_glyphs_chosen() {
    let s = |text: &str| PadSettings::parse(text);
    // A Switch-layout pad detected as an Xbox one goes by letters once Nintendo glyphs are chosen.
    assert!(s("glyphs:nintendo\nnintendoLetters:true\n").by_letter(GlyphStyle::Xbox));
    // A real Nintendo pad does on any glyphs, as before.
    assert!(s("glyphs:xbox\nnintendoLetters:true\n").by_letter(GlyphStyle::Nintendo));
    // Neither the glyphs nor a Nintendo pad alone turn letters on.
    assert!(!s("glyphs:nintendo\nnintendoLetters:false\n").by_letter(GlyphStyle::Xbox));
    assert!(!s("glyphs:auto\nnintendoLetters:true\n").by_letter(GlyphStyle::Xbox));
}

#[test]
fn a_stick_holds_the_keys_of_its_nearest_heading() {
    // Forward, backward, left, right, by the heading counted from forward toward left.
    let headings = [
        [true, false, false, false],
        [true, false, true, false],
        [false, false, true, false],
        [false, true, true, false],
        [false, true, false, false],
        [false, true, false, true],
        [false, false, false, true],
        [true, false, false, true],
    ];
    for tenth in 0..3600 {
        let degrees = tenth as f32 / 10.0;
        if degrees % 45.0 == 22.5 {
            continue;
        }
        for tilt in [0.31, 0.5, 1.0] {
            let (s, c) = degrees.to_radians().sin_cos();
            let keys = eight_direction_keys([tilt * s, tilt * c]);
            let sector = ((degrees / 45.0).round() as usize) % 8;
            assert_eq!(keys, headings[sector], "{degrees} at {tilt}");
            let [left, forward] =
                crate::input::keyboard_direction(keys[0], keys[1], keys[2], keys[3]);
            let off = (left.atan2(forward).to_degrees() - degrees).rem_euclid(360.0);
            assert!(off.min(360.0 - off) <= 22.5 + 1e-3, "{degrees}: {off}");
        }
    }
}

#[test]
fn a_sector_edge_goes_to_the_straight_heading() {
    assert_eq!(
        eight_direction_keys([0.414_213_57, 1.0]),
        [true, false, false, false]
    );
    assert_eq!(
        eight_direction_keys([0.4143, 1.0]),
        [true, false, true, false]
    );
    assert_eq!(
        eight_direction_keys([1.0, 0.414_213_57]),
        [false, false, true, false]
    );
}

/// A stick `degrees` from forward, towards the left.
fn at(degrees: f32, tilt: f32) -> [f32; 2] {
    let (s, c) = degrees.to_radians().sin_cos();
    [tilt * s, tilt * c]
}

#[test]
fn a_stick_resting_on_a_sector_edge_or_the_key_tilt_keeps_its_keys() {
    // Each edge from either side: 2 degrees across it the keys stay, 4 across they change.
    for edge in (0..8).map(|i| 22.5 + 45.0 * i as f32) {
        for side in [-1.0, 1.0] {
            let start = eight_direction_keys(at(edge + side * 10.0, 1.0));
            assert_eq!(
                eight_direction_keys_held(at(edge - side * 2.0, 1.0), start),
                start,
                "{edge} from {side}"
            );
            assert_ne!(
                eight_direction_keys_held(at(edge - side * 4.0, 1.0), start),
                start,
                "{edge} from {side}"
            );
        }
    }
    // Around the tilt that starts walking: on at 0.31, kept at 0.29, off at 0.24.
    let walking = eight_direction_keys_held(at(0.0, 0.31), [false; 4]);
    assert_eq!(walking, [true, false, false, false]);
    assert_eq!(eight_direction_keys_held(at(0.0, 0.29), walking), walking);
    assert_eq!(
        eight_direction_keys_held(at(0.0, 0.24), walking),
        [false; 4]
    );
    assert_eq!(
        eight_direction_keys_held(at(0.0, 0.29), [false; 4]),
        [false; 4]
    );
}

#[test]
fn a_diagonal_tilt_past_the_key_tilt_holds_both_keys() {
    // Per axis each part of 0.41 at 45 degrees is 0.29, under 0.3: it used to stand still.
    assert_eq!(
        eight_direction_keys_held(at(45.0, 0.41), [false; 4]),
        [true, false, true, false]
    );
    let [left, forward] = heading([true, false, true, false]).unwrap();
    assert!((left - forward).abs() < 1e-6 && (left * left + forward * forward - 1.0).abs() < 1e-5);
    assert_eq!(heading([true, true, false, false]), None);
}

#[test]
fn a_light_turn_keeps_moving_through_a_sector_change() {
    // (degrees from forward, tilt) a tick apart: forward, then past the edge's margin under
    // the starting tilt, then back above it. No tick drops every key.
    let mut keys = [false; 4];
    let mut seen = Vec::new();
    for (degrees, tilt) in [(20.0, 0.31), (27.0, 0.29), (27.0, 0.31)] {
        keys = eight_direction_keys_held(at(degrees, tilt), keys);
        seen.push(keys);
    }
    let forward_left = [true, false, true, false];
    assert_eq!(
        seen,
        [[true, false, false, false], forward_left, forward_left]
    );
    // A strafe that swings near the forward-left edge keeps one heading: 60, 71, 67 degrees.
    let mut keys = [false; 4];
    let mut forward = Vec::new();
    for degrees in [60.0, 71.0, 67.0] {
        keys = eight_direction_keys_held(at(degrees, 0.6), keys);
        forward.push(keys[0]);
    }
    assert_eq!(forward, [true, false, false]);
}

#[test]
fn a_small_tilt_holds_no_key() {
    assert_eq!(eight_direction_keys([0.0, 0.0]), [false; 4]);
    assert_eq!(eight_direction_keys([0.2, 0.2]), [false; 4]);
    assert_eq!(
        eight_direction_keys([0.0, 0.31]),
        [true, false, false, false]
    );
}

#[test]
fn radial_deadzone_rescales() {
    assert_eq!(radial([0.1, 0.05], 0.15), [0.0, 0.0]);
    let full = radial([1.0, 0.0], 0.15);
    assert!((full[0] - 1.0).abs() < 1e-6);
    let half = radial([0.0, 0.575], 0.15);
    assert!((half[1] - 0.5).abs() < 1e-6);
    // A worn stick reporting more than 1 still caps at 1.
    let over = radial([1.0, 1.0], 0.15);
    assert!((length(over) - 1.0).abs() < 1e-6);
    assert_eq!(move_vector([0.0, 0.0], 0.15), None);
    let m = move_vector([1.0, 0.0], 0.15).unwrap();
    assert!(m[0] < -0.99 && m[1] == 0.0, "right is negative left");
}

#[test]
fn look_turns_right_and_up() {
    let s = PadSettings::default();
    let (yaw, pitch) = look_delta([1.0, 0.0], &s, 1.0, false);
    assert!((yaw - YAW_SPEED).abs() < 1e-3 && pitch == 0.0);
    let (_, pitch) = look_delta([0.0, 1.0], &s, 0.5, false);
    assert!((pitch + PITCH_SPEED * 0.5).abs() < 1e-3, "up looks up");
    let inverted = PadSettings {
        invert_y: true,
        ..PadSettings::default()
    };
    assert!(look_delta([0.0, 1.0], &inverted, 1.0, false).1 > 0.0);
    let (small, _) = look_delta([0.5, 0.0], &s, 1.0, false);
    assert!(
        small < YAW_SPEED * 0.5,
        "the curve is gentler near the centre"
    );
    assert_eq!(look_delta([0.05, 0.05], &s, 1.0, false), (0.0, 0.0));
    assert!(look_delta([1.0, 0.0], &s, 1.0, true).0 < YAW_SPEED * 0.5);
}

#[test]
fn the_cinematic_camera_eases_the_sticks_turn_in_and_out() {
    let frame = 1.0 / 60.0;
    let mut look = SmoothLook::default();
    assert_eq!(
        look.turn((2.0, -1.0), frame, false),
        (2.0, -1.0),
        "without it the stick turns at once"
    );
    let first = look.turn((2.0, -1.0), frame, true);
    assert!(
        first.0 > 0.0 && first.0 < 2.0 && first.1 < 0.0 && first.1 > -1.0,
        "only part of the turn on its first frame: {first:?}"
    );
    let after = look.turn((0.0, 0.0), frame, true);
    assert!(after.0 > 0.0, "the turn goes on once the stick is centred");
    let mut total = (first.0 + after.0, first.1 + after.1);
    for _ in 0..3000 {
        let (yaw, pitch) = look.turn((0.0, 0.0), frame, true);
        total.0 += yaw;
        total.1 += pitch;
    }
    assert!(
        (total.0 - 2.0).abs() < 1e-6 && (total.1 + 1.0).abs() < 1e-6,
        "all of the turn in the end: {total:?}"
    );
}

#[test]
fn edges_with_trigger_hysteresis() {
    let mut edges = Edges::default();
    let mut state = PadState::default();
    state.set(Button::South, true);
    assert_eq!(edges.update(&state, 0.4), [(Button::South, true)]);
    assert!(edges.update(&state, 0.4).is_empty());
    state.triggers[1] = 0.45;
    assert_eq!(edges.update(&state, 0.4), [(Button::RightTrigger, true)]);
    state.triggers[1] = 0.35;
    assert!(
        edges.update(&state, 0.4).is_empty(),
        "inside the hysteresis"
    );
    state.triggers[1] = 0.2;
    state.set(Button::South, false);
    assert_eq!(
        edges.update(&state, 0.4),
        [(Button::South, false), (Button::RightTrigger, false)]
    );
    state.set(Button::DPadUp, true);
    edges.update(&state, 0.4);
    assert_eq!(edges.release_all(), [(Button::DPadUp, false)]);
}

fn holding(buttons: &[Button], left_trigger: f32) -> PadState {
    let mut state = PadState {
        triggers: [left_trigger, 0.0],
        ..PadState::default()
    };
    for &button in buttons {
        state.set(button, true);
    }
    state
}
/// The pad's states at a poll's events; the last is the pad at the read.
fn seen(events: &[PadState]) -> Seen {
    let mut seen = Seen::default();
    for state in events {
        seen.see(state);
    }
    seen
}
/// Each poll's edges, read from its events through `Taps`, from a pad at `start`.
fn tap_edges(start: PadState, polls: &[&[PadState]]) -> Vec<Vec<(Button, bool)>> {
    let (mut taps, mut edges) = (Taps::default(), Edges::default());
    edges.update(&taps.read(&Seen::default(), &start, 0.4), 0.4);
    let mut live = start;
    polls
        .iter()
        .map(|events| {
            live = *events.last().unwrap_or(&live);
            edges.update(&taps.read(&seen(events), &live, 0.4), 0.4)
        })
        .collect()
}

#[test]
fn a_tap_inside_one_poll_presses_then_lets_go() {
    let (rest, a) = (holding(&[], 0.0), holding(&[Button::South], 0.0));
    let (press, release) = (vec![(Button::South, true)], vec![(Button::South, false)]);
    let tap: &[PadState] = &[a, rest];
    assert_eq!(
        tap_edges(rest, &[tap, &[], &[]]),
        [press.clone(), release.clone(), vec![]]
    );
    // A second tap in the same poll, or in the next, is lost; the first still lets go.
    assert_eq!(
        tap_edges(rest, &[&[a, rest, a, rest], &[], &[]]),
        [press.clone(), release.clone(), vec![]]
    );
    assert_eq!(
        tap_edges(rest, &[tap, tap, tap, &[]]),
        [press.clone(), release.clone(), press, release]
    );
    // With another button held all the while, and a stick on the move.
    let lt = holding(&[], 0.9);
    let mut lt_a = holding(&[Button::South], 0.9);
    lt_a.left = [0.0, 1.0];
    assert_eq!(
        tap_edges(lt, &[&[lt_a, lt], &[]]),
        [[(Button::South, true)], [(Button::South, false)]]
    );
    // A trigger.
    assert_eq!(
        tap_edges(rest, &[&[lt, rest], &[]]),
        [
            [(Button::LeftTrigger, true)],
            [(Button::LeftTrigger, false)]
        ]
    );
}

#[test]
fn a_press_held_after_a_tap_is_a_press_of_its_own() {
    // Tapped in one poll, then down at the next poll's end and held: let go, then pressed.
    let rest = holding(&[], 0.0);
    for (down, button) in [
        (holding(&[Button::South], 0.0), Button::South),
        (holding(&[], 0.9), Button::LeftTrigger),
    ] {
        assert_eq!(
            tap_edges(rest, &[&[down, rest], &[down], &[], &[], &[rest]]),
            [
                vec![(button, true)],
                vec![(button, false)],
                vec![(button, true)],
                vec![],
                vec![(button, false)],
            ]
        );
    }
}

#[test]
fn a_combination_after_a_tap_stays_together() {
    let rest = holding(&[], 0.0);
    let rs = holding(&[Button::RightStick], 0.0);
    let rs_lt = holding(&[Button::RightStick], 0.9);
    // Tapped, then down at the next poll's end together with another button: the tap
    // presses, and the stick stays down into the combination, with no second press.
    assert_eq!(
        tap_edges(rest, &[&[rs, rest], &[rs, rs_lt]]),
        [
            vec![(Button::RightStick, true)],
            vec![(Button::LeftTrigger, true)],
        ]
    );
    // A tapped trigger short of a press is let go whatever else goes down.
    let (lt, a) = (holding(&[], 0.9), holding(&[Button::South], 0.35));
    assert_eq!(
        tap_edges(rest, &[&[lt, rest], &[a]]),
        [
            vec![(Button::LeftTrigger, true)],
            vec![(Button::South, true), (Button::LeftTrigger, false)],
        ]
    );
}

/// The read after a tap that is another pad's, or from around a disconnect, is that pad as it
/// is: the tap's release takes nothing it holds.
#[test]
fn a_broken_read_after_a_tap_lets_go_of_nothing() {
    let (rest, rb) = (holding(&[], 0.0), holding(&[Button::RightBumper], 0.0));
    let (mut taps, mut edges) = (Taps::default(), Edges::default());
    edges.update(&taps.read(&Seen::default(), &rest, 0.4), 0.4);
    let tapped = taps.read(&seen(&[rb, rest]), &rest, 0.4);
    assert_eq!(edges.update(&tapped, 0.4), [(Button::RightBumper, true)]);
    // Another pad took over holding the same button: it stays held, as on main.
    let taken = taps.read(&Seen::broken(), &rb, 0.4);
    assert!(taken.held(Button::RightBumper));
    assert_eq!(edges.update(&taken, 0.4), []);
    let let_go = taps.read(&seen(&[rest]), &rest, 0.4);
    assert_eq!(edges.update(&let_go, 0.4), [(Button::RightBumper, false)]);
}

#[test]
fn anything_but_one_tap_is_the_pad_as_it_is() {
    let rest = holding(&[], 0.0);
    let (a, b) = (
        holding(&[Button::South], 0.0),
        holding(&[Button::East], 0.0),
    );
    let (lt, lt_a) = (holding(&[], 0.9), holding(&[Button::South], 0.9));
    let cases: &[(PadState, &[PadState])] = &[
        // A press, a release, a hold, and a held button let go and pressed again.
        (rest, &[a]),
        (a, &[rest]),
        (a, &[]),
        (a, &[rest, a]),
        (rest, &[a, rest, a]),
        // Two buttons tapped, together or one after the other.
        (rest, &[a, rest, b, rest]),
        (rest, &[lt, lt_a, lt, rest]),
        (rest, &[lt, rest, a, rest]),
        // A tap while another button goes down, comes up, or does both.
        (rest, &[a, rest, lt]),
        (lt, &[lt_a, lt, rest]),
        (lt, &[rest, a, rest]),
        (lt, &[rest, a]),
        (lt, &[lt_a, a, rest, lt]),
        // A trigger that stops short of letting go, or of a press.
        (rest, &[lt, holding(&[], 0.35)]),
        (rest, &[holding(&[], 0.39), rest]),
    ];
    for (start, events) in cases {
        let mut taps = Taps::default();
        taps.read(&Seen::default(), start, 0.4);
        let live = events.last().unwrap_or(start);
        assert_eq!(
            taps.read(&seen(events), live, 0.4),
            *live,
            "{start:?} {events:?}"
        );
    }
    // Nor is one a tap on a pad not read before, not read since, or not the same throughout.
    let mut taps = Taps::default();
    assert_eq!(taps.read(&seen(&[a, rest]), &rest, 0.4), rest);
    taps.reset();
    assert_eq!(taps.read(&seen(&[a, rest]), &rest, 0.4), rest);
    let mut broken = Seen::broken();
    broken.see(&a);
    broken.see(&rest);
    assert_eq!(taps.read(&broken, &rest, 0.4), rest);
}

#[test]
fn merge_and_activity() {
    let s = PadSettings::default();
    let mut a = PadState::default();
    assert!(!a.active(&s));
    a.left = [0.1, 0.0];
    assert!(!a.active(&s), "drift inside the deadzone");
    let mut b = PadState::default();
    b.set(Button::North, true);
    b.left = [0.95, 0.0];
    let m = a.merge(&b);
    assert!(m.held(Button::North) && m.left[0] == 1.0 && m.active(&s));
}

#[test]
fn focus_moves_between_slots() {
    // A 3x2 grid of slots 18 apart and a button below it.
    let mut targets: Vec<(f32, f32)> = (0..6)
        .map(|i| (8.0 + (i % 3) as f32 * 18.0, 8.0 + (i / 3) as f32 * 18.0))
        .collect();
    targets.push((26.0, 80.0));
    let from = targets[0];
    assert_eq!(focus_step(from, Button::DPadRight, &targets), Some(1));
    assert_eq!(focus_step(from, Button::DPadDown, &targets), Some(3));
    assert_eq!(focus_step(from, Button::DPadUp, &targets), None);
    assert_eq!(focus_step(from, Button::DPadLeft, &targets), None);
    assert_eq!(focus_step(targets[4], Button::DPadDown, &targets), Some(6));
    // The far end of a row skips nothing in between.
    assert_eq!(focus_step(targets[2], Button::DPadLeft, &targets), Some(1));
    assert_eq!(nearest((12.0, 10.0), &targets, 9.0), Some(0));
    assert_eq!(nearest((100.0, 100.0), &targets, 9.0), None);
    let (x, y) = cursor_delta([0.0, 1.0], 0.15, 0.1);
    assert!(x == 0.0 && y < -30.0, "up moves up the screen");
    assert_eq!(cursor_delta([0.1, 0.0], 0.15, 0.1), (0.0, 0.0));
}

#[test]
fn focus_follows_vanilla_arrow_navigation() {
    // An options screen: two columns of 150-wide buttons 20 high with
    // 4 pixels between rows, a full-width Done button under them.
    let mut rects: Vec<Rect> = (0..6)
        .map(|i| {
            let (col, row) = (i % 2, i / 2);
            [
                5.0 + col as f32 * 160.0,
                40.0 + row as f32 * 24.0,
                150.0,
                20.0,
            ]
        })
        .collect();
    rects.push([85.0, 120.0, 150.0, 20.0]);
    assert_eq!(
        focus_step_rect(rects[0], Button::DPadRight, &rects),
        Some(1)
    );
    assert_eq!(focus_step_rect(rects[1], Button::DPadRight, &rects), None);
    assert_eq!(focus_step_rect(rects[0], Button::DPadDown, &rects), Some(2));
    assert_eq!(focus_step_rect(rects[3], Button::DPadUp, &rects), Some(1));
    assert_eq!(focus_step_rect(rects[0], Button::DPadUp, &rects), None);
    // Done overlaps both columns: down from either bottom button lands
    // on it, up from it picks the leftmost overlapping one.
    assert_eq!(focus_step_rect(rects[5], Button::DPadDown, &rects), Some(6));
    assert_eq!(focus_step_rect(rects[4], Button::DPadDown, &rects), Some(6));
    assert_eq!(focus_step_rect(rects[6], Button::DPadUp, &rects), Some(4));
    // Nothing overlaps on the other axis: the vague pass takes the
    // nearest facing edge (a crafting result right of the grid).
    let grid: Vec<Rect> = vec![
        [10.0, 10.0, 16.0, 16.0],
        [28.0, 10.0, 16.0, 16.0],
        [10.0, 28.0, 16.0, 16.0],
        [28.0, 28.0, 16.0, 16.0],
        [80.0, 50.0, 16.0, 16.0],
    ];
    assert_eq!(focus_step_rect(grid[1], Button::DPadRight, &grid), Some(4));
    assert_eq!(focus_step_rect(grid[4], Button::DPadLeft, &grid), Some(3));
    assert_eq!(focus_step_rect(grid[0], Button::DPadDown, &grid), Some(2));
    // The focused rectangle itself is never a step, even listed twice.
    let dup = vec![grid[0], grid[0]];
    assert_eq!(focus_step_rect(grid[0], Button::DPadRight, &dup), None);
    assert_eq!(focus_step_rect(grid[0], Button::South, &grid), None);
}

#[test]
fn follow_scroll_keeps_rows_and_fixed_widgets() {
    // Rows 36 tall scrolled down 18: a fifth row comes into view, so +18
    // carries as many rows as the real -18. Back, below, stays.
    let back = [296.0, 212.0, 71.0, 20.0];
    let rows = |ys: &[f32]| -> Vec<(Rect, bool)> {
        let rows = ys.iter().map(|y| ([78.0, *y, 270.0, 36.0], true));
        rows.chain([(back, false)]).collect()
    };
    let rects = |t: &[(Rect, bool)]| -> Vec<Rect> { t.iter().map(|t| t.0).collect() };
    let before = rects(&rows(&[33.0, 69.0, 105.0, 141.0]));
    let after = rows(&[15.0, 51.0, 87.0, 123.0, 159.0]);
    assert_eq!(follow_scroll(before[1], true, &before, &after), Some(1));
    assert_eq!(follow_scroll(back, true, &before, &after), Some(5));
    // And back up.
    let up = rows(&[33.0, 69.0, 105.0, 141.0]);
    let was = rects(&after);
    assert_eq!(follow_scroll(was[2], false, &was, &up), Some(2));
    // Nothing moved, as on a screen with no list.
    let still = rows(&[33.0, 69.0, 105.0, 141.0]);
    assert_eq!(follow_scroll(before[1], true, &before, &still), None);
    // A sidebar's tabs spaced exactly like the list's shift stay put.
    let tab = |y: f32| [8.0, y, 112.0, 16.0];
    let with_tabs = |t: &[(Rect, bool)]| -> Vec<(Rect, bool)> {
        t.iter()
            .copied()
            .chain([(tab(100.0), true), (tab(118.0), true)])
            .collect()
    };
    let was = rects(&with_tabs(&rows(&[33.0, 69.0, 105.0, 141.0])));
    let now = with_tabs(&after);
    assert_eq!(follow_scroll(tab(118.0), true, &was, &now), Some(7));
}

#[test]
fn follow_scroll_lands_on_the_nearest_row_when_its_row_leaves() {
    // The row at 33 left the top; the next one is at 51. Nothing fixed.
    let row = |y: f32| [78.0, y, 270.0, 36.0];
    let before = [row(33.0), row(69.0), row(105.0)];
    let after = [(row(51.0), true), (row(87.0), true)];
    assert_eq!(follow_scroll(row(33.0), true, &before, &after), Some(0));
    // The last row left the bottom: the list's new last row, not a fixed
    // widget of its kind (at 200) nearer where the row went.
    let fixed = [78.0, 200.0, 270.0, 36.0];
    let before = [row(15.0), row(51.0), row(87.0), row(159.0), fixed];
    let after = [
        (row(33.0), true),
        (row(69.0), true),
        (row(105.0), true),
        (fixed, true),
    ];
    assert_eq!(follow_scroll(row(159.0), false, &before, &after), Some(2));
    // Nothing of its kind left.
    let other = after.map(|t| (t.0, false));
    assert_eq!(follow_scroll(row(159.0), false, &before, &other), None);
}

#[test]
fn refind_tabs_sliders_and_stick_steps() {
    let rects: Vec<Rect> = vec![[0.0, 0.0, 10.0, 10.0], [0.0, 20.0, 10.0, 10.0]];
    assert_eq!(refind([0.0, 20.0, 10.0, 10.0], &rects, 8.0), Some(1));
    // A list scrolled by 4 pixels keeps the row.
    assert_eq!(refind([0.0, 24.0, 10.0, 10.0], &rects, 8.0), Some(1));
    assert_eq!(refind([90.0, 90.0, 10.0, 10.0], &rects, 8.0), None);
    // Rows 24 apart scrolled up by 24 under a fixed button.
    let before: Vec<Rect> = (0..5)
        .map(|i| [10.0, 40.0 + 24.0 * i as f32, 100.0, 20.0])
        .chain([[10.0, 200.0, 50.0, 20.0]])
        .collect();
    let after: Vec<Rect> = (0..5)
        .map(|i| [10.0, 16.0 + 24.0 * i as f32, 100.0, 20.0])
        .chain([[10.0, 200.0, 50.0, 20.0]])
        .collect();
    assert_eq!(scroll_shift(&before, &after, true), Some(-24.0));
    // Rows this far apart line up the other way too; the direction is what tells them apart.
    assert_eq!(scroll_shift(&before, &after, false), Some(24.0));
    assert_eq!(scroll_shift(&before, &before, true), None);
    let tabs = [
        ([60.0, 0.0, 26.0, 32.0], false),
        ([0.0, 0.0, 26.0, 32.0], true),
        ([30.0, 0.0, 26.0, 32.0], false),
    ];
    assert_eq!(tab_step(&tabs, true), Some(2));
    assert_eq!(tab_step(&tabs, false), Some(0), "wraps to the last");
    assert_eq!(tab_step(&tabs[..1], true), None);
    assert_eq!(slider_x([14.0, 142.0], 0.0), 14.0);
    assert_eq!(slider_x([14.0, 142.0], 1.0), 156.0);
    assert!(slider_step(0) == 1.0 && slider_step(99) == 8.0);
    assert_eq!(stick_direction([0.9, 0.2], 0.5), Some(Button::DPadRight));
    assert_eq!(stick_direction([-0.2, -0.8], 0.5), Some(Button::DPadDown));
    assert_eq!(stick_direction([0.3, 0.3], 0.5), None);
    let s = PadSettings {
        keyboard: TextKeyboard::Horizon,
        ..PadSettings::default()
    };
    assert_eq!(
        PadSettings::parse(&s.serialize()).keyboard,
        TextKeyboard::Horizon
    );
}

#[test]
fn a_list_step_scrolls_rather_than_leave_a_list_that_can() {
    let rows = |n: usize| -> Vec<Rect> {
        (0..n)
            .map(|i| [100.0, 40.0 + i as f32 * 36.0, 270.0, 36.0])
            .collect()
    };
    let back: Rect = [150.0, 220.0, 150.0, 20.0];
    let search: Rect = [150.0, 10.0, 150.0, 20.0];
    let mut targets = rows(4);
    targets.extend([back, search]);
    let area = |up, down| ScrollArea {
        rect: [0.0, 40.0, 380.0, 144.0],
        amount: 0.0,
        up,
        down,
    };
    let (down, up) = (Button::DPadDown, Button::DPadUp);
    let step = |from, button, area: &[ScrollArea]| list_step(from, button, &targets, area);
    // A row below in view comes first.
    assert_eq!(step(targets[1], down, &[area(true, true)]), Some(2));
    // The last row in view: more below scrolls; none leaves.
    assert_eq!(step(targets[3], down, &[area(true, true)]), None);
    assert_eq!(step(targets[3], down, &[area(true, false)]), Some(4));
    // The first row in view, the same upwards.
    assert_eq!(step(targets[0], up, &[area(true, false)]), None);
    assert_eq!(step(targets[0], up, &[area(false, true)]), Some(5));
    // From outside the list it enters it, and no list means a plain step.
    assert_eq!(step(back, up, &[area(true, true)]), Some(3));
    assert_eq!(step(targets[3], down, &[]), Some(4));
}

#[test]
fn a_list_step_shows_its_row_whole_and_starts_from_one_nearly_gone() {
    let area = |up, down| ScrollArea {
        rect: [0.0, 40.0, 380.0, 100.0],
        amount: 50.0,
        up,
        down,
    };
    let (down, up) = (Button::DPadDown, Button::DPadUp);
    // The next row is cut by the view's bottom: it scrolls first, unless that's the end.
    let targets: Vec<Rect> = vec![[100.0, 100.0, 270.0, 25.0], [100.0, 125.0, 270.0, 25.0]];
    assert_eq!(
        list_step(targets[0], down, &targets, &[area(true, true)]),
        None
    );
    assert_eq!(
        list_step(targets[0], down, &targets, &[area(true, false)]),
        Some(1)
    );
    // The same at its top.
    let targets: Vec<Rect> = vec![[100.0, 30.0, 270.0, 25.0], [100.0, 55.0, 270.0, 25.0]];
    assert_eq!(
        list_step(targets[1], up, &targets, &[area(true, true)]),
        None
    );
    // A focused row with its last pixels in view is still in the list: going up scrolls,
    // even with something above the list to go to.
    let row: Rect = [100.0, 18.0, 270.0, 25.0];
    let field: Rect = [150.0, 0.0, 150.0, 15.0];
    assert!(area(true, true).holds(&row));
    assert_eq!(list_step(row, up, &[row, field], &[area(true, true)]), None);
    // Above the view altogether, it isn't.
    assert!(!area(true, true).holds(&[100.0, 10.0, 270.0, 25.0]));
}

#[test]
fn a_stick_holds_its_direction_until_it_lets_go_or_turns() {
    let step = 0.55;
    let (up, right) = (Some(Button::DPadUp), Some(Button::DPadRight));
    // Only a push past the threshold starts a step.
    assert_eq!(stick_direction_held([0.0, 0.5], step, None), None);
    assert_eq!(stick_direction_held([0.0, 0.6], step, None), up);
    // Wobbling on the threshold keeps it; falling back past the release lets go.
    assert_eq!(stick_direction_held([0.0, 0.5], step, up), up);
    assert_eq!(stick_direction_held([0.0, 0.3], step, up), None);
    // A diagonal doesn't flip it, but a clear turn does.
    assert_eq!(stick_direction_held([0.6, 0.55], step, up), up);
    assert_eq!(stick_direction_held([0.55, 0.6], step, right), right);
    assert_eq!(stick_direction_held([0.9, 0.3], step, up), right);
    // Straight across to the other side.
    assert_eq!(
        stick_direction_held([0.0, -0.9], step, up),
        Some(Button::DPadDown)
    );
    // Past the release on the far side, but not far enough for a step.
    assert_eq!(stick_direction_held([0.0, -0.45], step, up), None);
}

#[test]
fn a_repeat_stops_where_the_slots_end() {
    let at = (100.0, 100.0);
    assert!(!repeat_crosses_slots(at, (118.0, 100.0), true));
    // The hotbar, over its small gap, is the same run of slots.
    assert!(!repeat_crosses_slots(at, (100.0, 122.0), true));
    // Another block of slots, or a button.
    assert!(repeat_crosses_slots(at, (100.0, 132.0), true));
    assert!(repeat_crosses_slots(at, (118.0, 100.0), false));
}

#[test]
fn a_resize_keeps_the_same_widget() {
    let before: Vec<Rect> = vec![[10.0, 10.0, 20.0, 20.0], [100.0, 10.0, 20.0, 20.0]];
    let after: Vec<Rect> = vec![[300.0, 90.0, 20.0, 20.0], [400.0, 90.0, 20.0, 20.0]];
    let (old, new) = ((200.0, 100.0), (800.0, 400.0));
    // The same count: the same place in the draw order, however far it moved.
    assert_eq!(
        refind_resized(before[0], &before, &after, old, new),
        Some(0)
    );
    // A list showing more rows: the nearest to where it would be.
    let more: Vec<Rect> = vec![
        [30.0, 30.0, 20.0, 20.0],
        [395.0, 35.0, 20.0, 20.0],
        [700.0, 300.0, 20.0, 20.0],
    ];
    assert_eq!(refind_resized(before[1], &before, &more, old, new), Some(1));
    assert_eq!(refind_resized(before[0], &before, &[], old, new), None);
}

#[test]
fn styles_resolve_and_conflicts() {
    assert_eq!(
        GlyphStyle::Auto.resolve(GlyphStyle::PlayStation),
        GlyphStyle::PlayStation
    );
    assert_eq!(
        GlyphStyle::Xbox.resolve(GlyphStyle::PlayStation),
        GlyphStyle::Xbox
    );
    assert_eq!(GlyphStyle::Auto.resolve(GlyphStyle::Auto), GlyphStyle::Xbox);
    let mut s = PadSettings::default();
    assert!(!s.conflicts("key.jump"));
    s.bind("key.drop", Some(Button::South));
    assert!(s.conflicts("key.jump") && s.conflicts("key.drop"));
    assert!(!s.is_default("key.drop") && s.is_default("key.jump"));
    assert_eq!(action_caption(HOTBAR_NEXT), "Hotbar: Next Slot");
    assert_eq!(action_caption("key.jump"), "key.jump");
}

#[test]
fn health_watch_only_counts_damage_in_one_life() {
    let mut w = HealthWatch::default();
    assert_eq!(w.observe(Some(20.0)), None);
    assert_eq!(w.observe(Some(15.0)), Some(5.0));
    assert_eq!(w.observe(Some(18.0)), None, "healing");
    // A new player entity (world, respawn, server, dimension).
    w.forget();
    assert_eq!(w.observe(Some(6.0)), None);
    // No player in between (title, loading) forgets too.
    assert_eq!(w.observe(None), None);
    assert_eq!(w.observe(Some(2.0)), None);
    assert_eq!(w.observe(Some(1.0)), Some(1.0));
}

#[test]
fn lightbar_colours() {
    let full = Lightbar::Health.colour(1.0, "minecraft:overworld").unwrap();
    let empty = Lightbar::Health.colour(0.0, "minecraft:overworld").unwrap();
    assert!(full[1] > full[0], "green at full health: {full:?}");
    assert!(empty[0] > empty[1], "red when dying: {empty:?}");
    assert_eq!(Lightbar::Health.colour(0.5, ""), Some([123, 79, 6]));
    // A player near full health gets a green: mixing the anchors' channels left the amber's
    // red high and the light olive.
    assert_eq!(
        Lightbar::Health.colour(0.9, ""),
        Some([15, 103, 17]),
        "green, not olive, at 90% health"
    );
    assert_ne!(
        Lightbar::Dimension.colour(1.0, "minecraft:the_nether"),
        Lightbar::Dimension.colour(1.0, "minecraft:overworld")
    );
    assert_eq!(Lightbar::Off.colour(1.0, ""), None);
    for l in Lightbar::ALL {
        assert_eq!(Lightbar::parse(l.name()), l);
    }
}

#[test]
fn bow_draw() {
    assert_eq!(bow_power(0), 0.0);
    assert!((bow_power(10) - 5.0 / 12.0).abs() < 1e-6);
    assert_eq!(bow_power(20), 1.0);
    assert_eq!(bow_power(40), 1.0);
}

#[test]
fn rumble_pulses() {
    let small = Rumble::Hurt(1.0).pulse().unwrap();
    let big = Rumble::Hurt(10.0).pulse().unwrap();
    assert_eq!([small.strong, small.weak], [1.0, 1.0]);
    assert!(big.millis > small.millis);
    assert_eq!(Rumble::Hurt(100.0).pulse().unwrap().strong, 1.0);
    assert_eq!(Rumble::Hurt(0.0).pulse(), None);
    let near = Rumble::Explosion {
        distance: 2.0,
        radius: 4.0,
    }
    .pulse()
    .unwrap();
    let far = Rumble::Explosion {
        distance: 12.0,
        radius: 4.0,
    }
    .pulse()
    .unwrap();
    assert!(near.strong > far.strong);
    assert_eq!(
        Rumble::Explosion {
            distance: 20.0,
            radius: 4.0
        }
        .pulse(),
        None
    );
    let broken = Rumble::BlockBroken.pulse().unwrap();
    // One fixed level, long enough for the grips to spin up.
    assert_eq!(
        (broken.strong, broken.weak, broken.triggers, broken.millis),
        (0.7, 0.65, [0.45, 0.45], 250)
    );
    // Shapes open at the pulse's strength and fade; nothing for what isn't felt.
    for rumble in [
        Rumble::Hurt(4.0),
        Rumble::Explosion {
            distance: 2.0,
            radius: 4.0,
        },
    ] {
        let (pulse, shape) = (rumble.pulse().unwrap(), rumble.shape());
        assert_eq!(shape[0].strong, pulse.strong);
        assert!(shape.windows(2).all(|w| w[1].strong < w[0].strong));
    }
    let hurt: u32 = Rumble::Hurt(4.0).shape().iter().map(|s| s.millis).sum();
    assert!(hurt.abs_diff(Rumble::Hurt(4.0).pulse().unwrap().millis) <= 1);
    assert_eq!(
        Rumble::Totem.shape().iter().map(|s| s.millis).sum::<u32>(),
        500
    );
    assert_eq!(
        Rumble::BlockBroken.shape()[0].millis,
        Rumble::BlockBroken.pulse().unwrap().millis
    );
    assert!(Rumble::Hurt(0.0).shape().is_empty());
}

#[test]
fn impulse_triggers_and_block_vibration_are_on_until_saved_off() {
    let settings = PadSettings::default();
    assert!(settings.impulse_triggers && settings.block_vibration);
    let off = PadSettings::parse("impulseTriggers:false\nblockVibration:false\n");
    assert!(!off.impulse_triggers && !off.block_vibration);
    assert!(
        off.serialize()
            .contains("impulseTriggers:false\nblockVibration:false\n")
    );
    assert_eq!(PadSettings::parse(&off.serialize()), off);
}

#[test]
fn old_haptics_switches_keep_either_opt_out() {
    assert!(!PadSettings::parse("splitVibration:false\n").block_vibration);
    assert!(PadSettings::parse("").block_vibration);
    for (block, split, expected) in [
        (true, true, true),
        (true, false, false),
        (false, true, false),
        (false, false, false),
    ] {
        for text in [
            format!("blockVibration:{block}\nsplitVibration:{split}\nfuture:true\n"),
            format!("splitVibration:{split}\nblockVibration:{block}\nfuture:true\n"),
        ] {
            let settings = PadSettings::parse(&text);
            assert_eq!(settings.block_vibration, expected, "{text}");
            assert!(settings.vibration && settings.impulse_triggers);
            let saved = settings.serialize();
            assert!(!saved.contains("splitVibration:"));
            assert!(saved.contains("future:true\n"));
            assert_eq!(PadSettings::parse(&saved), settings);
        }
    }
}

/// One switch covers both Bedrock-like ticks (a broken block and a split); the split is
/// lighter and shorter than the block's.
#[test]
fn a_split_buzzes_lighter_and_shorter_than_a_block() {
    let split = Rumble::ItemStackSplit.pulse().unwrap();
    let broken = Rumble::BlockBroken.pulse().unwrap();
    assert!(split.millis < broken.millis);
    assert!(split.strong < broken.strong);
    assert!(split.weak > 0.0 && split.triggers.iter().all(|t| *t > 0.0));
    // One flat step: nothing to fade out of in 90 ms.
    assert_eq!(Rumble::ItemStackSplit.shape().len(), 1);
    assert_eq!(Rumble::ItemStackSplit.name(), "split");
}

#[test]
fn the_trigger_motors_buzz_where_the_action_is() {
    // The broken block is felt in each grip and in each trigger.
    let broken = Rumble::BlockBroken.pulse().unwrap();
    assert_eq!(broken.triggers, [0.45, 0.45]);
    assert!(broken.strong > 0.0 && broken.weak > 0.0);
    // A blast and a totem are felt in both.
    let blast = Rumble::Explosion {
        distance: 2.0,
        radius: 4.0,
    }
    .pulse()
    .unwrap();
    assert!(blast.triggers[0] > 0.0 && blast.triggers[1] > 0.0);
    assert!(Rumble::Totem.pulse().unwrap().triggers[0] > 0.0);
    // A hit is felt in all four motors, the handles strongly enough not to be masked by
    // the trigger motors, and it holds before fading.
    let hurt = Rumble::Hurt(4.0).pulse().unwrap();
    assert!(hurt.strong >= 0.6 && hurt.weak >= 0.5);
    assert_eq!(hurt.triggers, [0.65, 0.65]);
    assert!(Rumble::Hurt(4.0).shape()[0].millis >= 120);
    // The radial ticks are the handles' alone.
    assert_eq!(Rumble::RadialSlot.pulse().unwrap().triggers, [0.0, 0.0]);
    // The shaped steps keep them and fade as the handles do.
    let shape = Rumble::Explosion {
        distance: 2.0,
        radius: 4.0,
    }
    .shape();
    assert_eq!(shape[0].triggers, blast.triggers);
    assert!(
        shape
            .windows(2)
            .all(|w| w[1].triggers[0] < w[0].triggers[0])
    );
}

/// The two strength sliders save, clamp, and a file from before them reads as full strength.
#[test]
fn the_strengths_save_and_an_older_file_reads_as_full_strength() {
    let settings = PadSettings::default();
    assert_eq!(
        (settings.vibration_strength, settings.impulse_strength),
        (1.0, 1.0)
    );
    // A file written before the sliders existed: both stay full.
    let old = PadSettings::parse("vibration:true\nimpulseTriggers:true\nblockVibration:true\n");
    assert_eq!((old.vibration_strength, old.impulse_strength), (1.0, 1.0));
    // What the sliders write, and a value from a hand-edited file.
    let set = PadSettings::parse("vibrationStrength:0.45\nimpulseStrength:1.5\n");
    assert_eq!((set.vibration_strength, set.impulse_strength), (0.45, 1.0));
    assert_eq!(PadSettings::parse(&set.serialize()), set);
}

/// A strength scales its own motors along its curve; the other motors, the length and full
/// strength stay as they were.
#[test]
fn a_strength_scales_only_its_own_motors() {
    let pulse = Rumble::BlockBroken.pulse().unwrap();
    // The slider's middle is a quarter of the level, its quarter a sixteenth: a motor's
    // force trails its level, so the number the player picks is applied squared.
    let half = pulse.scaled(0.5, 0.25);
    assert_eq!(half.strong, pulse.strong * 0.25);
    assert_eq!(half.weak, pulse.weak * 0.25);
    assert_eq!(
        half.triggers,
        [pulse.triggers[0] * 0.0625, pulse.triggers[1] * 0.0625]
    );
    assert_eq!(half.millis, pulse.millis);
    assert_eq!(pulse.scaled(1.0, 1.0), pulse);
    // Zero silences that motor; beyond the sliders' range the clamp holds it at full or none.
    let silent = pulse.scaled(0.0, 0.0);
    assert_eq!((silent.strong, silent.weak), (0.0, 0.0));
    assert_eq!(silent.triggers, [0.0, 0.0]);
    assert_eq!(pulse.scaled(2.0, 1.0), pulse);
}

#[test]
fn glyphs_follow_the_vendor() {
    let of = |vendor, product| GlyphStyle::of_device(Some(vendor), Some(product));
    // Any product of the consoles' makers.
    assert_eq!(of(0x054c, 0x0ce6), GlyphStyle::PlayStation);
    assert_eq!(of(0x054c, 0x0001), GlyphStyle::PlayStation);
    assert_eq!(of(0x057e, 0x2009), GlyphStyle::Nintendo);
    // A pad made for a console by another maker, and that maker's others.
    assert_eq!(of(0x0f0d, 0x0066), GlyphStyle::PlayStation);
    assert_eq!(of(0x0f0d, 0x00c1), GlyphStyle::Nintendo);
    assert_eq!(of(0x0f0d, 0x0067), GlyphStyle::Xbox);
    assert_eq!(of(0x20d6, 0xa711), GlyphStyle::Nintendo);
    // Valve's virtual pad, Microsoft's, nothing known, nothing reported.
    assert_eq!(of(0x28de, 0x11ff), GlyphStyle::Xbox);
    // The Steam Deck's own controls, outside Steam.
    assert_eq!(of(0x28de, 0x1205), GlyphStyle::Steam);
    assert_eq!(of(0x045e, 0x0b12), GlyphStyle::Xbox);
    assert_eq!(of(0x1234, 0x5678), GlyphStyle::Xbox);
    assert_eq!(GlyphStyle::of_device(None, None), GlyphStyle::Xbox);
    // A vendor alone is enough only for the consoles' makers.
    assert_eq!(
        GlyphStyle::of_device(Some(0x054c), None),
        GlyphStyle::PlayStation
    );
    assert_eq!(GlyphStyle::of_device(Some(0x0f0d), None), GlyphStyle::Xbox);
}

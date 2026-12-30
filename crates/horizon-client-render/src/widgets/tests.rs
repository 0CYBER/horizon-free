use super::*;

fn w(label: &str) -> Widget {
    Widget {
        id: None,
        control: None,
        focused: false,
        label: label.into(),
        x: 0.0,
        y: 0.0,
        w: 10.0,
        h: 10.0,
        enabled: true,
        kind: Kind::Button,
    }
}

#[test]
fn finds_exact_then_unique_partial() {
    let list = [w("Play Selected World"), w("Create New World"), w("Back")];
    assert_eq!(find(&list, "back").unwrap().label, "Back");
    assert_eq!(find(&list, "create").unwrap().label, "Create New World");
    assert!(find(&list, "world").is_err());
    assert!(find(&list, "options").is_err());
}

#[test]
fn tree_merges_labels_with_targets_and_names_them() {
    let slider = Kind::Slider {
        value: 0.25,
        track: [4.0, 142.0],
    };
    let mut fov = w("FOV: 70");
    fov.kind = slider;
    let mut done = w("Done");
    done.y = 30.0;
    let mut done2 = w("Done");
    done2.y = 60.0;
    let widgets = [fov, w("Video Settings..."), done, done2];
    let targets = [
        Target {
            rect: [0.0, 0.0, 10.0, 10.0],
            kind: slider,
        },
        Target {
            rect: [0.0, 90.0, 10.0, 10.0],
            kind: Kind::Row,
        },
        Target {
            rect: [0.0, 100.0, 10.0, 10.0],
            kind: Kind::Row,
        },
    ];
    let mut probe = w("Done");
    probe.x = -10_000.0;
    let widgets = [&[probe][..], &widgets].concat();
    let nodes = tree(&widgets, &targets, Some([400.0, 200.0]));
    let ids: Vec<&str> = nodes.iter().map(|n| n.id.as_str()).collect();
    assert_eq!(
        ids,
        ["fov", "video-settings", "done", "done-2", "row-0", "row-1"]
    );
    assert_eq!(nodes[0].kind, slider, "the target's kind carries the value");
    assert_eq!(nodes[4].label, None);
    assert_eq!(slug("Music & Sounds..."), "music-sounds");
    assert_eq!(slug("Difficulty: Normal"), "difficulty");
    assert_eq!(slug("Économie"), "économie");
}

#[test]
fn registered_ids_take_precedence_over_data_labels() {
    let mut world = w("Create New World");
    world.kind = Kind::Row;
    let mut create = w("Создать новый мир");
    create.id = Some("create-new-world");
    create.y = 30.0;
    let nodes = tree(&[world, create], &[], None);
    assert_eq!(nodes[0].id, "create-new-world-2");
    assert_eq!(nodes[1].id, "create-new-world");
    assert_eq!(nodes[1].label.as_deref(), Some("Создать новый мир"));
}

#[test]
fn declared_buttons_are_only_those_of_the_screen_drawn() {
    let done = |x| declare_action(Action::Done, [x, 0.0, 5.0, 5.0], true);
    done(0.0);
    set_action_screen(7);
    end_frame(200);
    assert_eq!(last_actions(7).len(), 1);
    // Another screen opened and hasn't been drawn yet.
    assert!(last_actions(8).is_empty());
}

#[test]
fn a_popup_drops_the_buttons_declared_under_it() {
    declare_action(Action::Done, [0.0, 0.0, 5.0, 5.0], true);
    begin_screen(|| ScreenInfo::new("popup", ""));
    declare_action(Action::Cancel, [9.0, 0.0, 5.0, 5.0], true);
    set_action_screen(7);
    end_frame(300);
    let actions = last_actions(7);
    assert_eq!(actions.len(), 1);
    assert_eq!(actions[0].action, Action::Cancel);
}

#[test]
fn last_lists_buttons_only() {
    end_frame(100);
    record("Back", [0.0, 0.0, 5.0, 5.0], true);
    record_as("FOV: 70", [0.0, 9.0, 5.0, 5.0], true, Kind::Tab(true));
    end_frame(101);
    assert_eq!(last().len(), 1);
    assert_eq!(last_labelled().len(), 2);
}

#[test]
fn frames_rotate_only_when_drawn() {
    record("Respawn", [1.0, 2.0, 3.0, 4.0], true);
    target_as(
        [1.0, 2.0, 3.0, 4.0],
        Kind::Slider {
            value: 0.5,
            track: [1.0, 3.0],
        },
    );
    target_as([1.0, 2.0, 0.0, 4.0], Kind::Row);
    let before = generation();
    end_frame(1);
    assert_eq!(last().len(), 1);
    assert_eq!(last_targets().len(), 1, "an empty rectangle isn't a target");
    assert!(matches!(last_targets()[0].kind, Kind::Slider { value, .. } if value == 0.5));
    assert_eq!(last_targets()[0].center(), (2.5, 4.0));
    end_frame(1);
    assert_eq!(last().len(), 1);
    assert_eq!(generation(), before + 1);
    end_frame(2);
    assert!(last().is_empty() && last_targets().is_empty());
    target([0.0, 0.0, 5.0, 5.0]);
    let mark = targets_mark();
    target([0.0, 10.0, 5.0, 5.0]);
    target([0.0, 40.0, 5.0, 5.0]);
    clip_targets(mark, 8.0, 30.0);
    end_frame(3);
    assert_eq!(
        last_targets().len(),
        2,
        "the clipped row is gone, earlier ones stay"
    );
}

#[test]
fn a_scrolled_body_loses_what_it_clips_and_nothing_before_it() {
    let _ = take();
    target([0.0, 0.0, 5.0, 5.0]);
    record("warning", [0.0, 0.0, 5.0, 5.0], true);
    let mark = frame_mark();
    record("shown", [0.0, 10.0, 5.0, 10.0], true);
    target([0.0, 10.0, 5.0, 10.0]);
    // Half in view is still pressed at its middle, which a mouse could reach.
    record("half", [0.0, 25.0, 5.0, 10.0], true);
    target([0.0, 25.0, 5.0, 10.0]);
    record("gone", [0.0, 40.0, 5.0, 10.0], true);
    target([0.0, 40.0, 5.0, 10.0]);
    clip_frame(mark, 8.0, 32.0);
    end_frame(101);
    let names: Vec<String> = last_labelled().into_iter().map(|w| w.label).collect();
    assert_eq!(names, ["warning", "shown", "half"]);
    assert_eq!(last_targets().len(), 3);
}

#[test]
fn a_prompt_covers_what_was_drawn_before_it() {
    let _ = take();
    record("under", [0.0, 0.0, 5.0, 5.0], true);
    target([0.0, 10.0, 5.0, 5.0]);
    declare_action(Action::Done, [0.0, 0.0, 5.0, 5.0], true);
    scroll_area([0.0, 0.0, 5.0, 5.0], 0.0, 5.0);
    cover_frame();
    record("over", [0.0, 20.0, 5.0, 5.0], true);
    set_action_screen(7);
    end_frame(102);
    let names: Vec<String> = last_labelled().into_iter().map(|w| w.label).collect();
    assert_eq!(names, ["over"]);
    assert!(last_targets().is_empty());
    assert!(last_actions(7).is_empty());
    assert!(last_scroll_areas().is_empty());
}

#[test]
fn field_drawer_reports_keyboard_focus_with_narration_off_and_keeps_values_private() {
    let saved = take();
    let narrating = narrating();
    set_narrating(false);
    let mut batch = crate::hud::HudBatch::scratch([320, 240]);
    let atlas = crate::hud::test_atlas();
    let mut field = crate::ui::EditBox::new(10.0, 10.0, 85.0, 20.0);
    field.value = "Private search".into();
    for focused in [true, false] {
        cover_frame();
        field.focused = focused;
        field.draw(&mut batch, &atlas, None);
        let tree = current_tree([320.0, 240.0], &[]);
        assert_eq!(tree.len(), 1);
        assert_eq!(tree[0].kind, Kind::Field);
        assert_eq!(tree[0].focused, focused);
        assert!(tree[0].label.is_none());
        assert_eq!(tree[0].id, "field-0");
    }
    set_narrating(narrating);
    put(saved);
}

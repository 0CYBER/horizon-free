use super::*;

fn frame(n: u64) -> Narration {
    end_frame(n);
    take_last_narration()
}

#[test]
fn nothing_is_recorded_or_built_unless_narrating() {
    set_narrating(false);
    let _ = frame(1000);
    begin_screen(|| unreachable!("not built while the narrator is off"));
    narratable(|| unreachable!());
    narrate_now();
    let last = frame(1001);
    assert!(last.screen.is_none() && last.items.is_empty());
    assert!(!take_narrate_now());
}

#[test]
fn a_frame_keeps_the_last_screen_begun_and_its_widgets() {
    set_narrating(true);
    let _ = frame(2000);
    // Without a screen, widgets aren't kept.
    narratable(|| Narratable::button("Stray", [0.0; 4], true));
    begin_screen(|| ScreenInfo::new("pause", "Game Menu"));
    narratable(|| Narratable::button("Back to Game", [0.0, 0.0, 200.0, 20.0], true));
    frame_tooltip(&[crate::text::Text::literal("Under")]);
    // An overlay over the pause menu: its own screen and widgets.
    begin_screen(|| ScreenInfo::new("confirm", "Sure?"));
    narratable(|| Narratable::button("Yes", [0.0, 30.0, 100.0, 20.0], true));
    screen_mut(|s| s.title.push('!'));
    frame_tooltip(&[
        crate::text::Text::literal("Two"),
        crate::text::Text::literal("lines"),
    ]);
    let last = frame(2001);
    assert_eq!(last.screen.unwrap().title, "Sure?!");
    assert_eq!(last.items.len(), 1);
    assert_eq!(
        last.items[0].what,
        What::Button {
            message: "Yes".into(),
            active: true
        }
    );
    assert_eq!(last.tooltip.as_deref(), Some("Two lines"));
    // Taken: read once.
    assert!(take_last_narration().screen.is_none());
    // A frame not drawn doesn't rotate.
    begin_screen(|| ScreenInfo::new("title", ""));
    assert!(frame(2001).screen.is_none());
    assert_eq!(frame(2002).screen.unwrap().id, "title");
    // Switching off drops what was recorded.
    begin_screen(|| ScreenInfo::new("title", ""));
    set_narrating(false);
    assert!(frame(2003).screen.is_none());
}

#[test]
fn the_last_widget_recorded_can_be_named_after_the_fact() {
    set_narrating(true);
    let _ = frame(3000);
    begin_screen(|| ScreenInfo::new("select_world", "Select World"));
    // A shared drawer records the box without its message.
    narratable(|| Narratable::edit_box("", "abc", [0.0; 4]));
    last_narratable(|n| {
        if let What::EditBox { message, .. } = &mut n.what {
            *message = "Search for worlds".into();
        }
        n.order = -1;
    });
    let last = frame(3001);
    assert_eq!(
        last.items[0].what,
        What::EditBox {
            message: "Search for worlds".into(),
            value: "abc".into(),
            active: true,
        }
    );
    assert_eq!(last.items[0].order, -1);
    set_narrating(false);
    last_narratable(|_| unreachable!("nothing recorded while off"));
}

#[test]
fn widgets_drawn_late_can_be_moved_to_where_they_were_added() {
    set_narrating(true);
    let _ = frame(4000);
    begin_screen(|| ScreenInfo::new("command_block", ""));
    narratable(|| Narratable::button("Done", [0.0; 4], true));
    narratable(|| Narratable::button("Cancel", [0.0; 4], true));
    let mark = narratables_mark();
    narratable(|| Narratable::edit_box("Command", "", [0.0; 4]));
    narratable(|| Narratable::button("Late", [0.0; 4], true));
    move_narratables(mark, 0);
    let order: Vec<String> = frame(4001)
        .items
        .iter()
        .map(|n| match &n.what {
            What::Button { message, .. } | What::EditBox { message, .. } => message.clone(),
            _ => String::new(),
        })
        .collect();
    assert_eq!(order, ["Command", "Late", "Done", "Cancel"]);
    set_narrating(false);
    assert_eq!(narratables_mark(), 0);
}

#[test]
fn widgets_know_who_they_are_and_whether_they_are_narrated() {
    let a = Narratable::button("A", [10.0, 20.0, 200.0, 20.0], true);
    let moved = Narratable::button("A", [10.0, 44.0, 200.0, 20.0], true);
    let slider = Narratable::slider("A", [10.0, 20.0, 200.0, 20.0], true);
    assert_eq!(
        a.identity(),
        Narratable::button("B", a.rect, false).identity()
    );
    assert_ne!(a.identity(), moved.identity());
    assert_ne!(a.identity(), slider.identity());
    assert_eq!(a.clone().key(7).identity(), 7);
    assert_ne!(key_of(&"options"), 0);
    assert!(a.is_active());
    assert!(!Narratable::button("B", a.rect, false).is_active());
    assert!(Narratable::edit_box("Search", "", a.rect).is_active());
    let mut port = Narratable::edit_box("Port", "", a.rect);
    if let What::EditBox { active, .. } = &mut port.what {
        *active = false;
    }
    assert!(!port.is_active());
    assert!(Narratable::group(false, a.rect).is_active());
    let recipe = Narratable::recipe("Torch", true, a.rect).in_group(9);
    assert_eq!(recipe.parent, Some((9, 0)));
    assert_eq!(join_for_narration(&["Title", "Message"]), "Title. Message");
}

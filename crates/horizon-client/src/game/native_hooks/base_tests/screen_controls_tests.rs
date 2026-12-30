use super::*;

#[test]
#[ignore = "daily"]
fn screen_controls_keep_their_skin_across_resize_not_close_and_never_own_the_action() {
    use horizon_client::{widgets, window::GuiSize};
    use mod_api::{ControlPresentation, ScreenControl, ScreenControlsEvent};

    struct Skin(Arc<Mutex<Vec<ScreenControl>>>);
    #[mod_api::__subscriptions]
    impl Hooks for Skin {
        fn screen_controls(&self, _: &dyn ClientHost, event: &mut ScreenControlsEvent<'_>) {
            if event.screen.id != "paused" {
                return;
            }
            let back = event
                .controls
                .iter()
                .find(|c| c.name == "back-to-game")
                .unwrap();
            let mut seen = self.0.lock().unwrap();
            if seen.is_empty() || seen.len() == 2 {
                // On reopen try to reuse the stale id. The screen must reject it.
                let mut skin = ControlPresentation::new(seen.first().unwrap_or(back).id);
                skin.tint = Some(0xff12_3456);
                event.presentation.push(skin);
            }
            seen.push(back.clone());
        }
    }

    fn draw(game: &mut Game<'_>, width: u32) -> bool {
        let size = [width, 240];
        let gui = GuiSize::new(size, 1, false);
        game.screen_state
            .build
            .sync(Screen::Paused, true, None, gui, None);
        let mut batch = HudBatch::scratch(size);
        assert!(game.draw_screen_with_pre_hook(&mut batch));
        game.draw_pause_menu(&mut batch);
        game.draw_screen_with_post_hook(&mut batch);
        game.frames += 1;
        widgets::end_frame(game.frames);
        batch.vertices.iter().any(|v| v.color == 0x4056_3412)
    }

    let seen = Arc::new(Mutex::new(Vec::new()));
    with_game_of(
        vec![ModEntry::new("skin", Box::new(Skin(seen.clone())))].into(),
        |game| {
            let previous = widgets::take();
            game.set_screen(Screen::Paused);
            game.pause_menu = true;
            assert!(draw(game, 320));
            game.pause_key(winit::keyboard::KeyCode::Tab).unwrap();
            assert!(draw(game, 440));
            game.pause_key(winit::keyboard::KeyCode::Enter).unwrap();
            assert_eq!(
                game.screen,
                Screen::Playing,
                "Back still closes the pause menu"
            );
            game.set_screen(Screen::Paused);
            assert!(!draw(game, 440));
            widgets::put(previous);
        },
    );
    let seen = seen.lock().unwrap();
    assert_eq!(seen[0].id, seen[1].id);
    assert_ne!(seen[0].rect[0], seen[1].rect[0]);
    assert!(!seen[0].focused && seen[1].focused);
    assert_ne!(seen[1].id, seen[2].id);
}

#[test]
#[ignore = "daily"]
fn screen_controls_observe_retained_input_and_only_visible_rows() {
    use horizon_client::widgets::{self, Kind, What};
    use mod_api::client::widgets::{
        Checkbox, CycleButton, Icon, Image, Outcome, SelectionList, Slider, TextField, WidgetId,
        Widgets,
    };
    use mod_api::{
        ScreenControl, ScreenControlKind, ScreenControlsEvent, ScreenMouseButtonPressedPreEvent,
        ScreenMouseButtonReleasedPreEvent, ScreenMouseDraggedPreEvent, ScreenRenderPostEvent,
    };

    #[derive(Default)]
    struct Observed {
        outcomes: Vec<Outcome>,
        frames: Vec<Vec<ScreenControl>>,
    }
    struct Page {
        group: Mutex<Widgets>,
        seen: Arc<Mutex<Observed>>,
    }
    impl Page {
        fn answer(&self, answer: Outcome) -> Flow {
            self.seen.lock().unwrap().outcomes.push(answer);
            if answer.handled() {
                Flow::Cancel
            } else {
                Flow::Continue
            }
        }
    }
    #[mod_api::__subscriptions]
    impl Hooks for Page {
        fn screen_render_post(&self, host: &dyn ClientHost, event: &mut ScreenRenderPostEvent<'_>) {
            if event.screen.id == "mod" {
                self.group
                    .lock()
                    .unwrap()
                    .draw(event.draw, host, event.screen.mouse)
                    .unwrap();
            }
        }
        fn screen_controls(&self, _: &dyn ClientHost, event: &mut ScreenControlsEvent<'_>) {
            if let Some(row) = event
                .controls
                .iter()
                .find(|c| c.label.as_deref() == Some("Two"))
            {
                let mut tint = mod_api::ControlPresentation::new(row.id);
                tint.tint = Some(0x3021_4365);
                event.presentation.push(tint);
            }
            self.seen
                .lock()
                .unwrap()
                .frames
                .push(event.controls.to_vec());
        }
        fn screen_mouse_button_pressed_pre(
            &self,
            host: &dyn ClientHost,
            event: &mut ScreenMouseButtonPressedPreEvent<'_>,
        ) -> Flow {
            self.answer(self.group.lock().unwrap().mouse_pressed(
                host,
                event.screen.mouse,
                event.button,
                event.modifiers,
            ))
        }
        fn screen_mouse_dragged_pre(
            &self,
            host: &dyn ClientHost,
            event: &mut ScreenMouseDraggedPreEvent<'_>,
        ) -> Flow {
            let mut group = self.group.lock().unwrap();
            let answer = group.mouse_dragged(host, event.screen.mouse, event.button);
            if let Outcome::Changed(id) = answer {
                group.slider_mut(id).unwrap().label = mod_api::Text::literal("Pitch");
            }
            self.answer(answer)
        }
        fn screen_mouse_button_released_pre(
            &self,
            _: &dyn ClientHost,
            event: &mut ScreenMouseButtonReleasedPreEvent<'_>,
        ) -> Flow {
            self.answer(self.group.lock().unwrap().mouse_released(event.button))
        }
    }

    let seen = Arc::new(Mutex::new(Observed::default()));
    let mut group = Widgets::new();
    let slider: WidgetId = group.add_slider(Slider::new(
        [10.0, 10.0, 108.0],
        mod_api::Text::literal("Initial value"),
        0.0,
    ));
    group.add_selection_list(SelectionList::new(
        [10.0, 50.0, 108.0, 36.0],
        ["One", "Two", "Offscreen"]
            .map(mod_api::Text::literal)
            .into(),
        20.0,
    ));
    let mut field = TextField::new([130.0, 10.0, 96.0, 20.0], 32);
    field.message = "Nickname".into();
    field.set_value("Private buffer");
    field.active = false;
    group.add_text_field(field);
    group.add_icon(Icon::new(
        Image::new(
            [230.0, 10.0, 20.0, 20.0],
            "missing:example",
            [0.0, 0.0, 16.0, 16.0],
        ),
        mod_api::Text::literal("Help"),
    ));
    group.add_checkbox(Checkbox::new(
        [130.0, 40.0, 100.0, 20.0],
        mod_api::Text::literal("Enabled"),
        true,
    ));
    group.add_cycle_button(
        CycleButton::new(
            [130.0, 65.0, 100.0, 20.0],
            ["Mono", "Stereo"].map(mod_api::Text::literal).into(),
            0,
        )
        .unwrap(),
    );
    let page = Page {
        group: Mutex::new(group),
        seen: seen.clone(),
    };
    with_game_of(vec![ModEntry::new("page", Box::new(page))].into(), |game| {
        let previous = widgets::take();
        let narrating = widgets::narrating();
        widgets::set_narrating(true);
        game.apply_screen(Screen::Mod, Some("page"));
        let draw = |game: &mut Game<'_>| {
            let mut batch = HudBatch::scratch([320, 240]);
            assert!(game.draw_screen_with_pre_hook(&mut batch));
            game.draw_screen_with_post_hook(&mut batch);
            // The decorator runs after the list popped its scissor. It may tint only the
            // visible 16 pixels of row two, not the four below the viewport.
            let mut tint = batch.vertices.iter().filter(|v| v.color == 0x3065_4321);
            assert!(tint.clone().any(|v| v.pos[1] == 86.0));
            assert!(tint.all(|v| (70.0..=86.0).contains(&v.pos[1])));
            game.frames += 1;
            widgets::end_frame(game.frames);
        };
        draw(game);
        let mut view = game.screen_change_view(Screen::Mod);
        view.mouse = [39.0, 14.0];
        let mut canceled = false;
        game.native_screen_mouse_button_pressed_pre(&view, 0, 0, &mut canceled);
        assert!(canceled);
        view.mouse = [154.0, 14.0];
        canceled = false;
        game.native_screen_mouse_dragged_pre(&view, 0, [115.0, 0.0], 0, &mut canceled);
        assert!(canceled);
        for expected in [true, false] {
            canceled = false;
            game.native_screen_mouse_button_released_pre(&view, 0, 0, &mut canceled);
            assert_eq!(canceled, expected);
        }
        draw(game);
        let targets = crate::game::key_focus::drawn_targets();
        assert_eq!(targets.iter().filter(|t| t.kind == Kind::Row).count(), 2);
        assert!(targets.iter().any(|t| t.kind
            == Kind::Slider {
                value: 1.0,
                track: [14.0, 100.0]
            }));
        assert!(
            !targets.iter().any(|t| t.kind == Kind::Field),
            "disabled fields cannot receive controller focus"
        );
        let narration = widgets::take_last_narration();
        assert!(narration.items.iter().any(|n| matches!(&n.what, What::EditBox { message, active: false, .. } if message == "Nickname")));
        assert!(narration.items.iter().any(|n| matches!(&n.what, What::Cycle { message, next, .. } if message == "Mono" && next == "Stereo")));
        assert!(narration.items.iter().any(|n| matches!(&n.what, What::Checkbox { message, selected: true, .. } if message == "Enabled")));
        assert!(
            narration.items.iter().any(|n| n.focused
                && matches!(&n.what, What::Slider { message, .. } if message == "Pitch"))
        );
        assert!(
            narration
                .items
                .iter()
                .any(|n| matches!(&n.what, What::List { total: 3, .. }))
        );
        widgets::set_narrating(narrating);
        widgets::put(previous);
    });
    let seen = seen.lock().unwrap();
    assert_eq!(
        seen.outcomes,
        [
            Outcome::Changed(slider),
            Outcome::Changed(slider),
            Outcome::Settled(slider),
            Outcome::Ignored
        ]
    );
    let first = &seen.frames[0];
    let last = &seen.frames[1];
    assert_ne!(last[0].name, first[0].name);
    assert_eq!(last[0].id, first[0].id);
    assert!(last[0].focused);
    assert_eq!(
        last[0].kind,
        ScreenControlKind::Slider {
            value: 1.0,
            track: [14.0, 100.0]
        }
    );
    assert_eq!(
        last.iter()
            .filter_map(|c| c.label.as_deref())
            .collect::<Vec<_>>(),
        ["Pitch", "One", "Two", "Nickname", "Help", "Enabled", "Mono"]
    );
    let field = last
        .iter()
        .find(|c| c.kind == ScreenControlKind::Field)
        .unwrap();
    assert!(!field.active && !field.focused);
    assert!(
        last.iter()
            .any(|c| c.kind == ScreenControlKind::Icon && c.label.as_deref() == Some("Help"))
    );
    assert!(!last.iter().any(|c| c.name.contains("private")));
}

#[test]
#[ignore = "daily"]
fn label_layouts_clip_styled_text_and_measure_the_ellipsis() {
    use horizon_client::widgets;
    with_game_of(Vec::new().into(), |game| {
        let narrating = widgets::narrating();
        widgets::set_narrating(false);
        {
            use mod_api::{DrawContext, LabelLayout};
            let text = |layout, source: &str| {
                let mut batch = HudBatch::scratch([320, 240]);
                crate::game::host::draw::GameDrawContext::new(game, &mut batch)
                    .widget_label(
                        [10.0, 20.0, 40.0, 18.0],
                        &mod_api::Text::literal(source),
                        layout,
                        u32::MAX,
                    )
                    .unwrap();
                batch.vertices
            };
            let long = "AAAAAAAAAAAAAAAAA";
            let wrapped = text(LabelLayout::Wrap, long);
            let shortened = text(LabelLayout::Ellipsis, long);
            let scrolling = text(LabelLayout::Scroll, long);
            assert!(wrapped.iter().any(|v| v.pos[1] > 30.0));
            for vertices in [&wrapped, &shortened, &scrolling] {
                assert!(!vertices.is_empty());
                assert!(vertices.iter().all(
                    |v| (10.0..=50.0).contains(&v.pos[0]) && (20.0..=38.0).contains(&v.pos[1])
                ));
            }
            // Default font advances are 6 for A and 2 for a full stop. A sixth A plus
            // the three dots needs 42 pixels, so the 40-pixel box fits five As.
            let mut expected = HudBatch::scratch([320, 240]);
            expected.text(&game.gui.atlas, "AAAAA...", 10.0, 25.0, u32::MAX, true);
            assert_eq!(
                bytemuck::cast_slice::<_, u8>(&shortened),
                bytemuck::cast_slice::<_, u8>(&expected.vertices)
            );
        }
        widgets::set_narrating(narrating);
    });
}

#[path = "../screen_controls/tests/retained.rs"]
mod retained;

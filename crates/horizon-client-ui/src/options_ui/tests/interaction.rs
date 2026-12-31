use super::*;

#[test]
fn classic_video_gui_scale_cycles_on_press_without_dragging() {
    let atlas = atlas();
    let mut s = Settings::default();
    let mut ui = OptionsUi::default();
    ui.show(Page::Video);
    let size = (480.0, 480.0);
    let (widgets, _, _, _) = ui.layout(&s, size.0, size.1);
    let button = widgets
        .iter()
        .find(|wd| {
            matches!(
                wd.kind,
                WKind::Button {
                    active: true,
                    act: Act::Cycle(Opt::GuiScale),
                    ..
                }
            )
        })
        .expect("GUI Scale must be a cycle button in classic Video Settings");
    let (x, y) = (button.x + 1.0, button.y + 1.0);
    assert!(Opt::GuiScale.slider_position(&s).is_none());
    assert!(
        ui.click(&mut s, &atlas, x, y, size, [854, 480], false, true)
            .is_empty()
    );
    assert_eq!(s.gui_scale, 0);
    for expected in [1, 2, 0] {
        assert_eq!(
            ui.click(&mut s, &atlas, x, y, size, [854, 480], false, false),
            vec![Event::ButtonClick, Event::Changed]
        );
        assert_eq!(s.gui_scale, expected);
        assert!(
            ui.click(&mut s, &atlas, x + 100.0, y, size, [854, 480], true, false)
                .is_empty()
        );
        assert_eq!(s.gui_scale, expected);
        assert!(ui.release().is_empty());
    }
}

#[test]
fn extras_from_horizon_settings_edit_shared_settings_and_return() {
    let atlas = atlas();
    let mut s = Settings::default();
    let mut ui = OptionsUi::default();
    let size = (480.0, 480.0);
    let click = |ui: &mut OptionsUi, s: &mut Settings, act: Act| {
        let (widgets, _, _, _) = ui.layout(s, size.0, size.1);
        let widget = widgets
            .iter()
            .find(|w| matches!(&w.kind, WKind::Button { act: a, active: true, .. } if *a == act))
            .unwrap();
        ui.click(
            s,
            &atlas,
            widget.x + 1.0,
            widget.y + 1.0,
            size,
            [960, 960],
            false,
            false,
        )
    };
    for page in [Page::Horizon, Page::Extras] {
        assert_eq!(
            click(&mut ui, &mut s, Act::Push(page)),
            vec![Event::ButtonClick]
        );
        assert_eq!(ui.page(), page);
    }
    assert_eq!(
        ui.extras.row_labels(&s).len(),
        // And the note about the Zoom mod over them.
        1 + crate::extras::rows().iter().filter(|r| r.is_ok()).count()
    );
    let press = |ui: &mut OptionsUi, s: &mut Settings, item: crate::extras::Item| {
        let at = ui.extras.point_at(s, size, ExtraRow::Item(item));
        ui.click(s, &atlas, at.0, at.1, size, [960, 960], false, false)
    };
    assert_eq!(
        press(&mut ui, &mut s, crate::extras::Item::AutoReconnect),
        vec![Event::ButtonClick, Event::Changed]
    );
    assert!(s.extras.auto_reconnect);
    assert_eq!(
        press(&mut ui, &mut s, crate::extras::Item::ChatAnimation),
        vec![Event::ButtonClick, Event::Changed]
    );
    assert!(s.extras.chat_animation);
    assert_eq!(
        crate::extras::Extras::parse(&s.extras.serialize()),
        s.extras
    );
    assert_eq!(
        ui.key(&mut s, &atlas, winit::keyboard::KeyCode::Escape, None),
        vec![Event::Changed]
    );
    assert_eq!(ui.page(), Page::Horizon);
}

/// A Bindings row pressed waits for a controller button: the next click or key cancels the
/// wait, Escape unbinds the action as on Key Binds, and none of them leaves the screen.
#[test]
fn a_controller_binding_waits_and_a_click_or_a_key_ends_the_wait() {
    use crate::controller_ui::Item;
    use winit::keyboard::KeyCode as K;
    let atlas = atlas();
    let mut s = Settings::default();
    let mut ui = OptionsUi::default();
    ui.show(Page::PadBinds);
    let size = (854.0, 480.0);
    ui.size = size;
    let jump = Item::Bind("key.jump");
    let (x, y) = ui.controller.point_at(&s, size, jump);
    let press = |ui: &mut OptionsUi, s: &mut Settings| {
        ui.click(s, &atlas, x, y, size, [1708, 960], false, false)
    };
    assert_eq!(press(&mut ui, &mut s), vec![Event::ButtonClick]);
    assert_eq!(ui.selected_pad_action, Some("key.jump"));
    assert!(press(&mut ui, &mut s).is_empty());
    assert_eq!(ui.selected_pad_action, None);
    press(&mut ui, &mut s);
    assert_eq!(ui.key(&mut s, &atlas, K::KeyQ, None), vec![Event::Changed]);
    assert_eq!(
        (ui.selected_pad_action, s.controller.is_default("key.jump")),
        (None, true)
    );
    press(&mut ui, &mut s);
    assert_eq!(
        ui.key(&mut s, &atlas, winit::keyboard::KeyCode::Escape, None),
        vec![Event::Changed]
    );
    assert_eq!(s.controller.binding("key.jump"), None);
    assert_eq!(ui.page(), Page::PadBinds);
}

/// Every way a pad or a wheel scrolls a page on the shell moves the same list.
#[test]
fn the_wheel_and_the_stick_scroll_a_page_on_the_shell_alike() {
    let mut s = Settings::default();
    let mut ui = OptionsUi::default();
    ui.show(Page::Extras);
    // Too short for the page.
    let short = (480.0, 180.0);
    ui.wheel(&mut s, short, (0.0, 0.0), [960, 360], -1.0);
    let one = ui.extras.scroll_amount();
    assert!(one > 0.0);
    ui.scroll_at(&s, short, (0.0, 0.0), -1.0);
    assert_eq!(ui.extras.scroll_amount(), 2.0 * one);
    ui.scroll_at(&s, short, (0.0, 0.0), 2.0);
    assert_eq!(ui.extras.scroll_amount(), 0.0);
}

#[test]
fn classic_graphics_presets_set_the_distances() {
    let atlas = atlas();
    let mut s = Settings::default();
    let mut ui = OptionsUi::default();
    ui.show(Page::Video);
    let size = (480.0, 480.0);
    let (widgets, _, _, _) = ui.layout(&s, size.0, size.1);
    let preset = widgets
        .iter()
        .find(|wd| {
            matches!(
                wd.kind,
                WKind::Slider {
                    opt: Opt::Preset,
                    ..
                }
            )
        })
        .expect("the Graphics preset slider is in classic Video Settings");
    // Dragging the slider across its range (GraphicsPreset.apply on each change).
    let y = preset.y + 1.0;
    let mut seen = Vec::new();
    ui.click(
        &mut s,
        &atlas,
        preset.x + 1.0,
        y,
        size,
        [854, 480],
        false,
        false,
    );
    for step in 0..=20 {
        let x = preset.x + preset.w * step as f32 / 20.0;
        ui.click(&mut s, &atlas, x, y, size, [854, 480], true, false);
        seen.push((
            s.graphics_preset.clone(),
            s.render_distance,
            s.simulation_distance,
            s.cloud_range,
        ));
    }
    ui.release();
    for expected in [
        ("fast", 8, 6, 32),
        ("fancy", 16, 12, 64),
        ("fabulous", 32, 12, 128),
    ] {
        assert!(
            seen.iter()
                .any(|(p, r, d, c)| (p.as_str(), *r, *d, *c) == expected),
            "{expected:?} in {seen:?}"
        );
    }
}

#[test]
fn gui_scale_cycle_handles_reverse_and_out_of_range_saved_values() {
    for (framebuffer, force_unicode, max) in [
        ([854, 480], false, 2),
        ([1920, 1080], false, 4),
        ([1280, 720], true, 4),
        ([3840, 2160], false, 9),
        ([320, 240], false, 1),
    ] {
        let mut s = Settings {
            force_unicode,
            ..Settings::default()
        };
        for expected in (0..=max).rev() {
            Opt::GuiScale.cycle(&mut s, true, framebuffer);
            assert_eq!(s.gui_scale, expected);
        }
        for expected in (1..=max).chain([0]) {
            Opt::GuiScale.cycle(&mut s, false, framebuffer);
            assert_eq!(s.gui_scale, expected);
        }
        s.gui_scale = u32::MAX;
        Opt::GuiScale.cycle(&mut s, false, framebuffer);
        assert_eq!(s.gui_scale, 0);
        s.gui_scale = u32::MAX;
        Opt::GuiScale.cycle(&mut s, true, framebuffer);
        assert_eq!(s.gui_scale, max - 1);
    }
    let mut s = Settings {
        gui_scale: 4,
        ..Settings::default()
    };
    // A resized window supplies a new maximum on the next interaction.
    Opt::GuiScale.cycle(&mut s, true, [854, 480]);
    assert_eq!(s.gui_scale, 1);
}

#[test]
fn classic_buttons_sound_but_disabled_and_nonprimary_clicks_are_silent() {
    let atlas = atlas();
    let mut s = Settings::default();
    let mut ui = OptionsUi::default();
    ui.show(Page::Mouse);
    let size = (480.0, 320.0);
    let (widgets, _, _, _) = ui.layout(&s, size.0, size.1);
    let button = widgets
        .iter()
        .find(|wd| {
            matches!(
                wd.kind,
                WKind::Button {
                    active: true,
                    act: Act::Cycle(_),
                    ..
                }
            )
        })
        .unwrap();
    let (x, y) = (button.x + 1.0, button.y + 1.0);
    assert!(
        ui.click(&mut s, &atlas, x, y, size, [854, 480], false, true)
            .is_empty()
    );
    assert_eq!(
        ui.click(&mut s, &atlas, x, y, size, [854, 480], false, false),
        vec![Event::ButtonClick, Event::Changed]
    );
    assert!(ui.release().is_empty());
    assert!(
        ui.click(&mut s, &atlas, 0.0, 0.0, size, [854, 480], false, false)
            .is_empty()
    );
    ui.show(Page::KeyBinds);
    let (widgets, _, _, _) = ui.layout(&s, size.0, size.1);
    let disabled = widgets
        .iter()
        .find(|wd| matches!(wd.kind, WKind::Button { active: false, .. }))
        .unwrap();
    assert!(
        ui.click(
            &mut s,
            &atlas,
            disabled.x + 1.0,
            disabled.y + 1.0,
            size,
            [854, 480],
            false,
            false
        )
        .is_empty()
    );
}

#[test]
fn classic_sliders_sound_once_on_release_including_unchanged_values() {
    let atlas = atlas();
    let size = (480.0, 320.0);
    let mut s = Settings::default();
    let mut ui = OptionsUi::default();
    ui.show(Page::Sound);
    let (widgets, _, _, _) = ui.layout(&s, size.0, size.1);
    let slider = widgets
        .iter()
        .find(|wd| {
            matches!(
                wd.kind,
                WKind::Slider {
                    opt: Opt::Volume(0),
                    ..
                }
            )
        })
        .unwrap();
    let (x, y) = (slider.x + slider.w - 1.0, slider.y + 1.0);
    assert_eq!(
        ui.click(&mut s, &atlas, x, y, size, [854, 480], false, false),
        vec![Event::SliderDrag]
    );
    assert_eq!(s.master_volume, 1.0);
    assert_eq!(ui.release(), vec![Event::ButtonClick, Event::Changed]);
    assert!(ui.release().is_empty());
    assert_eq!(
        ui.click(&mut s, &atlas, x, y, size, [854, 480], false, false),
        vec![Event::SliderDrag]
    );
    for cx in [-100.0, 250.0, 1000.0] {
        assert_eq!(
            ui.click(&mut s, &atlas, cx, -100.0, size, [854, 480], true, false),
            vec![Event::SliderDrag, Event::Volume(0, s.master_volume)]
        );
    }
    assert_eq!(ui.release(), vec![Event::ButtonClick, Event::Changed]);
    assert!(
        ui.click(&mut s, &atlas, x, y, size, [854, 480], true, false)
            .is_empty()
    );
}

#[test]
fn a_moved_volume_slider_reports_its_category_and_value() {
    let atlas = atlas();
    let size = (480.0, 320.0);
    let mut s = Settings::default();
    let mut ui = OptionsUi::default();
    ui.show(Page::Sound);
    let hostile = SOUND_SOURCES.iter().position(|n| *n == "hostile").unwrap();
    let (widgets, _, _, _) = ui.layout(&s, size.0, size.1);
    let slider = widgets
        .iter()
        .find(|wd| matches!(wd.kind, WKind::Slider { opt: Opt::Volume(i), .. } if i == hostile))
        .unwrap();
    let y = slider.y + 1.0;
    let x = slider.x + 4.0 + (slider.w - 8.0) * 0.5;
    let events = ui.click(&mut s, &atlas, x, y, size, [854, 480], false, false);
    let volume = s.volumes[hostile];
    assert!((volume - 0.5).abs() < 1e-3, "{volume}");
    assert_eq!(
        events,
        vec![Event::SliderDrag, Event::Volume(hostile, volume)]
    );
    // OptionInstance.set: an unchanged value runs no callback.
    assert_eq!(
        ui.click(&mut s, &atlas, x, -50.0, size, [854, 480], true, false),
        vec![Event::SliderDrag]
    );
}

#[test]
fn classic_sliders_follow_the_pointer_and_snap_on_release() {
    let atlas = atlas();
    let size = (480.0, 320.0);
    let mut s = Settings::default();
    let mut ui = OptionsUi::default();
    ui.show(Page::Sound);
    let (widgets, _, _, _) = ui.layout(&s, size.0, size.1);
    let slider = widgets
        .iter()
        .find(|wd| {
            matches!(
                wd.kind,
                WKind::Slider {
                    opt: Opt::Volume(0),
                    ..
                }
            )
        })
        .unwrap();
    let (x, y) = (slider.x + 4.0 + (slider.w - 8.0) * 0.3, slider.y + 1.0);
    ui.click(&mut s, &atlas, x, y, size, [854, 480], false, false);
    let raw = ui::slider_value(slider.x, slider.w, x);
    // Held: the handle stays under the pointer whatever the stepped value.
    assert_eq!(ui.slider_shown(Opt::Volume(0), 0.25), raw);
    assert_eq!(ui.slider_shown(Opt::Volume(1), 0.25), 0.25);
    ui.click(
        &mut s,
        &atlas,
        x + 10.0,
        -50.0,
        size,
        [854, 480],
        true,
        false,
    );
    let raw = ui::slider_value(slider.x, slider.w, x + 10.0);
    assert_eq!(ui.slider_shown(Opt::Volume(0), 0.25), raw);
    ui.release();
    assert_eq!(ui.slider_shown(Opt::Volume(0), 0.25), 0.25);
    // Render distance applies late (applyValueImmediately = false) and
    // keeps its position until then, even once released.
    ui.slider_value = Some((Opt::RenderDistance, 0.51, Instant::now()));
    assert_eq!(ui.slider_shown(Opt::RenderDistance, 0.5), 0.51);
    ui.slider_value = Some((
        Opt::RenderDistance,
        0.51,
        Instant::now() - std::time::Duration::from_millis(600),
    ));
    assert_eq!(ui.slider_shown(Opt::RenderDistance, 0.5), 0.5);
}

#[test]
fn classic_language_rows_and_text_fields_are_silent() {
    let atlas = atlas();
    let mut s = Settings::default();
    let mut ui = OptionsUi {
        languages: languages(),
        ..Default::default()
    };
    ui.show(Page::Language);
    let size = (480.0, 320.0);
    let (widgets, top, bottom, _) = ui.layout(&s, size.0, size.1);
    let row = widgets
        .iter()
        .find(|wd| {
            matches!(wd.kind, WKind::LanguageRow { .. }) && wd.y >= top && wd.y + wd.h <= bottom
        })
        .unwrap();
    assert!(
        ui.click(
            &mut s,
            &atlas,
            row.x + 1.0,
            row.y + 1.0,
            size,
            [854, 480],
            false,
            false
        )
        .is_empty()
    );
    assert!(ui.release().is_empty());
    let search = ui.language_search.clone();
    assert!(
        ui.click(
            &mut s,
            &atlas,
            search.x + 1.0,
            search.y + 1.0,
            size,
            [854, 480],
            false,
            false
        )
        .is_empty()
    );
}

/// `LanguageSelectionList.Entry.keyPressed`: the selection key picks the
/// row's language and finishes the screen in one press (`onDone`), so the
/// page is gone after Enter and the language is already applied.
#[test]
fn the_selection_key_picks_a_language_and_finishes_the_page() {
    let atlas = atlas();
    let rows = languages();
    let code = {
        let s = Settings::default();
        let mut ui = OptionsUi {
            languages: rows.clone(),
            ..Default::default()
        };
        ui.size = (480.0, 320.0);
        ui.show(Page::Language);
        let (widgets, ..) = ui.layout(&s, 480.0, 320.0);
        widgets
            .iter()
            .find_map(|wd| match &wd.kind {
                WKind::LanguageRow { code, .. } => Some(code.clone()),
                _ => None,
            })
            .expect("a language row")
    };
    for key in [KeyCode::Enter, KeyCode::NumpadEnter, KeyCode::Space] {
        let mut s = Settings::default();
        assert_ne!(s.language, code, "the row starts unchosen");
        let mut ui = OptionsUi {
            languages: rows.clone(),
            ..Default::default()
        };
        ui.size = (480.0, 320.0);
        ui.show(Page::Language);
        ui.focus = Some(FocusId::Lang(code.clone()));
        ui.focus_from_keyboard = true;
        let events = ui.key(&mut s, &atlas, key, None);
        assert_eq!(s.language, code, "{key:?} applies the row's language");
        assert!(events.contains(&Event::Language(code.clone())), "{key:?}");
        assert_eq!(ui.page(), Page::Main, "{key:?} finishes the language page");
    }
}

#[test]
fn language_search_hint_does_not_overlap_the_focused_caret() {
    let atlas = atlas();
    let settings = Settings::default();
    let mut ui = OptionsUi::default();
    ui.show(Page::Language);
    let draw_hint = |ui: &mut OptionsUi| {
        let mut batch = HudBatch::scratch([960, 640]);
        ui.draw_test_frame(
            &settings,
            NONE,
            &mut batch,
            &atlas,
            (-1.0, -1.0),
            &mut |_, _| {},
        );
        let search = &ui.language_search;
        batch.vertices.iter().any(|v| {
            v.color == rgba(170, 170, 170, 255)
                && v.pos[0] >= search.text_x()
                && v.pos[0] < search.x + search.width
                && v.pos[1] >= search.text_y()
                && v.pos[1] < search.y + search.height
        })
    };
    ui.language_search.focused = false;
    assert!(draw_hint(&mut ui));
    ui.language_search.focused = true;
    assert!(!draw_hint(&mut ui));
    ui.language_search.focused = false;
    ui.language_search.set_value("english");
    assert!(!draw_hint(&mut ui));
    ui.language_search.set_value("");
    assert!(draw_hint(&mut ui));
}

pub(super) fn languages() -> Vec<LanguageInfo> {
    (0..30)
        .map(|i| LanguageInfo {
            code: format!("language_{i}"),
            name: format!("Language {i}"),
            region: String::new(),
            bidirectional: false,
        })
        .collect()
}

#[test]
fn classic_scroll_stops_at_both_limits_before_layout() {
    let s = Settings::default();
    let size = (480.0, 120.0);
    for page in [Page::KeyBinds, Page::Chat, Page::Sound, Page::Language] {
        let mut ui = OptionsUi {
            languages: languages(),
            ..Default::default()
        };
        ui.show(page);
        let (_, top, bottom, content) = ui.layout(&s, size.0, size.1);
        let max = content - (bottom - top);
        assert!(max > 4.5, "{page:?}");
        for _ in 0..3 {
            ui.scroll_at(&s, size, (240.0, 60.0), 1000.0);
            assert_eq!(ui.scroll, 0.0, "{page:?}");
        }
        for _ in 0..3 {
            ui.scroll_at(&s, size, (240.0, 60.0), -1000.0);
            assert_eq!(ui.scroll, max, "{page:?}");
        }
        ui.scroll_at(&s, size, (240.0, 60.0), 0.25);
        assert_eq!(ui.scroll, max - 4.5, "{page:?}");
        ui.scroll_at(&s, size, (240.0, 60.0), 1000.0);
        ui.scroll_at(&s, size, (240.0, 60.0), -0.25);
        assert_eq!(ui.scroll, 4.5, "{page:?}");
    }
}

#[test]
fn partially_visible_keybind_rows_are_clipped_and_clickable() {
    let mut atlas = atlas();
    let button = crate::hud::Rect {
        u0: 0.25,
        v0: 0.25,
        u1: 0.5,
        v1: 0.5,
        w: 20,
        h: 20,
    };
    for name in ["button", "button_disabled", "button_highlighted"] {
        atlas
            .sprites
            .insert(format!("gui/sprites/widget/{name}"), button);
    }
    for above in [true, false] {
        let mut s = Settings::default();
        let mut ui = OptionsUi::default();
        ui.show(Page::KeyBinds);
        let mut batch = HudBatch::scratch([480, 240]);
        let size = (batch.width, batch.height);
        let (widgets, top, bottom, _) = ui.layout(&s, size.0, size.1);
        let row = widgets
            .iter()
            .filter(|w| {
                matches!(
                    w.kind,
                    WKind::Button {
                        act: Act::Key(_),
                        ..
                    }
                )
            })
            .nth(10)
            .unwrap();
        let WKind::Button {
            act: Act::Key(key), ..
        } = row.kind
        else {
            unreachable!()
        };
        let row_y = if above { top - 5.0 } else { bottom - 16.0 };
        ui.scroll = row.y - row_y;
        let (x, width, height) = (row.x, row.w, row.h);
        ui.draw_test_frame(&s, NONE, &mut batch, &atlas, (-1.0, -1.0), &mut |_, _| {});
        let vertices: Vec<_> = batch
            .vertices
            .iter()
            .filter(|v| {
                (0.25..=0.5).contains(&v.uv[0])
                    && (0.25..=0.5).contains(&v.uv[1])
                    && v.pos[0] >= x
                    && v.pos[0] <= x + width
                    && v.pos[1] >= row_y
                    && v.pos[1] <= row_y + height
            })
            .collect();
        assert!(!vertices.is_empty());
        let lo = vertices
            .iter()
            .map(|v| v.pos[1])
            .fold(f32::INFINITY, f32::min);
        let hi = vertices
            .iter()
            .map(|v| v.pos[1])
            .fold(f32::NEG_INFINITY, f32::max);
        assert_eq!(lo, row_y.max(top));
        assert_eq!(hi, (row_y + height).min(bottom));
        let hidden_y = if above {
            row_y + 1.0
        } else {
            row_y + height - 1.0
        };
        assert!(
            ui.click(
                &mut s,
                &atlas,
                x + 1.0,
                hidden_y,
                size,
                [480, 240],
                false,
                false
            )
            .is_empty()
        );
        assert_eq!(ui.selected_key, None);
        assert_eq!(
            ui.click(
                &mut s,
                &atlas,
                x + 1.0,
                (lo + hi) / 2.0,
                size,
                [480, 240],
                false,
                false
            ),
            vec![Event::ButtonClick]
        );
        assert_eq!(ui.selected_key, Some(key));
    }
}

#[test]
fn classic_scrollbar_drag_is_bounded_silent_and_stops_on_release() {
    let atlas = atlas();
    let size = (480.0, 160.0);
    for page in [Page::KeyBinds, Page::Language, Page::Chat] {
        let mut s = Settings::default();
        let mut ui = OptionsUi {
            languages: languages(),
            ..Default::default()
        };
        ui.show(page);
        let (_, top, bottom, content) = ui.layout(&s, size.0, size.1);
        let max = content - (bottom - top);
        assert!(max > 0.0, "{page:?}");
        let x = ui.scrollbar_x(size.0) + 2.0;
        let (_, thumb) = ui::scrollbar_thumb(top, bottom, content, ui.scroll).unwrap();
        let y = top + thumb / 2.0;
        assert!(
            ui.click(&mut s, &atlas, x, y, size, [960, 480], false, true)
                .is_empty()
        );
        assert_eq!(ui.scrollbar_drag_y, None);
        assert!(
            ui.click(&mut s, &atlas, x, y, size, [960, 480], false, false)
                .is_empty()
        );
        assert_eq!(ui.scrollbar_drag_y, Some(y));
        let delta = 5.0;
        assert!(
            ui.click(
                &mut s,
                &atlas,
                x - 100.0,
                y + delta,
                size,
                [960, 480],
                true,
                false
            )
            .is_empty()
        );
        assert!((ui.scroll - delta * max / (bottom - top - thumb)).abs() < 0.001);
        for (y, expected) in [(bottom + 100.0, max), (top - 100.0, 0.0)] {
            assert!(
                ui.click(&mut s, &atlas, x, y, size, [960, 480], true, false)
                    .is_empty()
            );
            assert!((ui.scroll - expected).abs() < 0.001, "{page:?}");
        }
        assert!(ui.release().is_empty());
        assert_eq!(ui.scrollbar_drag_y, None);
        assert!(
            ui.click(
                &mut s,
                &atlas,
                x,
                bottom + 100.0,
                size,
                [960, 480],
                true,
                false
            )
            .is_empty()
        );
        assert_eq!(ui.scroll, 0.0);
        assert_eq!(s.keys, Settings::default().keys);
        ui.click(&mut s, &atlas, x, top + 1.0, size, [960, 480], false, false);
        assert!(ui.scrollbar_drag_y.is_some());
        ui.show(Page::Mouse);
        assert_eq!(ui.scrollbar_drag_y, None);
    }
}

#[test]
fn extras_and_vanilla_bindings_accept_mouse_buttons() {
    use crate::extras::Extras;
    use crate::pvp::HUD_EDITOR_KEY;
    use winit::event::MouseButton;
    for button in [
        MouseButton::Left,
        MouseButton::Right,
        MouseButton::Middle,
        MouseButton::Back,
        MouseButton::Forward,
    ] {
        for name in [HUD_EDITOR_KEY, "key.jump"] {
            let mut ui = OptionsUi::default();
            let mut s = Settings::default();
            ui.selected_key = Some(name);
            assert_eq!(ui.bind_mouse(&mut s, button), vec![Event::Changed]);
            assert_eq!(ui.selected_key, None);
            let value = keybinds::mouse_name(button);
            match name {
                HUD_EDITOR_KEY => assert_eq!(s.extras.pvp.editor_key, value),
                _ => assert_eq!(s.keys.get(name), value),
            }
            assert_eq!(Extras::parse(&s.extras.serialize()), s.extras);
            if name != "key.jump" {
                assert_eq!(s.keys, Settings::default().keys);
            }
            assert!(ui.bind_mouse(&mut s, button).is_empty());
        }
    }
}

#[test]
fn horizon_extra_mouse_binding_consumes_the_click() {
    let atlas = atlas();
    let mut s = Settings::default();
    let mut ui = OptionsUi::default();
    ui.show(Page::Extras);
    for (right, expected) in [(false, "key.mouse.left"), (true, "key.mouse.right")] {
        ui.selected_key = Some(crate::pvp::HUD_EDITOR_KEY);
        assert_eq!(
            ui.click(
                &mut s,
                &atlas,
                2.0,
                2.0,
                (480.0, 240.0),
                [960, 480],
                false,
                right
            ),
            vec![Event::Changed]
        );
        assert_eq!(s.extras.pvp.editor_key, expected);
        assert_eq!(ui.selected_key, None);
        assert_eq!(ui.page(), Page::Extras);
    }
}

#[test]
fn key_rebinding_takes_precedence_over_scrollbar_dragging() {
    let atlas = atlas();
    let mut s = Settings::default();
    let mut ui = OptionsUi::default();
    ui.show(Page::KeyBinds);
    ui.selected_key = Some("key.jump");
    let x = ui.scrollbar_x(480.0) + 2.0;
    assert_eq!(
        ui.click(
            &mut s,
            &atlas,
            x,
            50.0,
            (480.0, 240.0),
            [960, 480],
            false,
            false
        ),
        vec![Event::Changed]
    );
    assert_eq!(s.keys.get("key.jump"), "key.mouse.left");
    assert_eq!(ui.scrollbar_drag_y, None);
    assert!(ui.release().is_empty());
}

/// The `Act::Key` rows of the Key Binds page, all of them on one tall screen.
fn key_bind_rows(ui: &mut OptionsUi, s: &Settings) -> Vec<&'static str> {
    let (widgets, _, _, _) = ui.layout(s, 480.0, 8000.0);
    widgets
        .iter()
        .filter_map(|w| match &w.kind {
            WKind::Button {
                act: Act::Key(name),
                ..
            } => Some(*name),
            _ => None,
        })
        .collect()
}

#[test]
fn key_binds_list_the_emote_key_and_escape_unbinds_it() {
    // `key.emote` is Horizon's own (`HORIZON_MAPPINGS`, kept in horizon-extras.txt). #18361
    let atlas = atlas();
    let dir = std::env::temp_dir().join(format!(
        "horizon-key-binds-emote-{}-{:?}",
        std::process::id(),
        std::thread::current().id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let options = dir.join("options.txt");
    let mut s = Settings::default();
    let mut ui = OptionsUi::default();
    ui.show(Page::KeyBinds);
    assert!(key_bind_rows(&mut ui, &s).contains(&"key.emote"));
    // Another key put on B warns on the emote row.
    s.keys.set("key.jump", "key.keyboard.b");
    let warned = |s: &Settings| {
        !key_conflicts(
            s,
            "",
            "key.emote",
            s.keys.get("key.emote"),
            0,
            crate::mod_list::KeyConflictContext::Universal,
            s.keys.is_default("key.emote"),
        )
        .is_empty()
    };
    assert!(warned(&s));
    s.keys.reset_all();
    assert!(!warned(&s));
    // Click the row, then Escape: "Not Bound".
    let (widgets, _, _, _) = ui.layout(&s, 480.0, 8000.0);
    let row = widgets
        .iter()
        .find(|w| {
            matches!(
                w.kind,
                WKind::Button {
                    act: Act::Key("key.emote"),
                    ..
                }
            )
        })
        .unwrap();
    let (x, y) = (row.x + row.w / 2.0, row.y + row.h / 2.0);
    assert_eq!(
        ui.click(
            &mut s,
            &atlas,
            x,
            y,
            (480.0, 8000.0),
            [480, 8000],
            false,
            false
        ),
        vec![Event::ButtonClick]
    );
    assert_eq!(ui.selected_key, Some("key.emote"));
    assert_eq!(
        ui.key(&mut s, &atlas, winit::keyboard::KeyCode::Escape, None),
        vec![Event::Changed]
    );
    assert_eq!(s.keys.get("key.emote"), "key.keyboard.unknown");
    // Saved to horizon-extras.txt, options.txt stays vanilla's, and a restart keeps it.
    s.save(&options);
    let extras = std::fs::read_to_string(dir.join(crate::extras::FILE)).unwrap();
    assert!(
        extras.lines().any(|l| l == "emoteKey:key.keyboard.unknown"),
        "{extras}"
    );
    assert!(!std::fs::read_to_string(&options).unwrap().contains("emote"));
    assert_eq!(
        Settings::load(&options).keys.get("key.emote"),
        "key.keyboard.unknown"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn every_mapping_the_game_binds_has_a_key_binds_row() {
    let s = Settings::default();
    let mut ui = OptionsUi::default();
    ui.show(Page::KeyBinds);
    let rows = key_bind_rows(&mut ui, &s);
    let (widgets, _, _, _) = ui.layout(&s, 480.0, 8000.0);
    for &(name, _, _) in keybinds::all_mappings() {
        assert_eq!(rows.iter().filter(|r| **r == name).count(), 1, "{name}");
        assert!(
            widgets.iter().any(|w| matches!(
                w.kind,
                WKind::Button {
                    act: Act::ResetKey(n),
                    ..
                } if n == name
            )),
            "{name} has no Reset"
        );
        // Searching for its name finds it, and only rows that match.
        let query = lang::get(name);
        ui.settings_search.value = query.clone();
        let found = key_bind_rows(&mut ui, &s);
        assert!(found.contains(&name), "{name}");
        assert!(found.len() < rows.len(), "{name}");
        assert!(
            found
                .iter()
                .all(|r| lang::get(r).to_lowercase().contains(&query.to_lowercase())),
            "{name}: {found:?}"
        );
        ui.settings_search.value.clear();
    }
    assert_eq!(rows.len(), keybinds::all_mappings().count());
}

#[test]
fn reset_all_is_active_only_after_a_binding_moves() {
    // `KeyBindsScreen.extractRenderState`: Reset All is active only while
    // a mapping differs from its default.
    let mut s = Settings::default();
    let mut ui = OptionsUi::default();
    ui.show(Page::KeyBinds);
    let reset_all_active = |ui: &mut OptionsUi, s: &Settings| {
        let (widgets, ..) = ui.layout(s, 480.0, 800.0);
        widgets.iter().any(|w| {
            matches!(
                &w.kind,
                WKind::Button {
                    act: Act::ResetKeys,
                    active: true,
                    ..
                }
            )
        })
    };
    assert!(!reset_all_active(&mut ui, &s), "at the defaults, inactive");
    s.keys.set("key.jump", "key.keyboard.z");
    assert!(
        reset_all_active(&mut ui, &s),
        "a moved binding activates it"
    );
    s.reset_bindings();
    assert!(
        !reset_all_active(&mut ui, &s),
        "back at the defaults, inactive"
    );
    // Reset All also clears the native mods' bindings, so one of those
    // differing from its registered default (key, or modifiers alone)
    // activates it too.
    s.mods.installed.push(crate::mod_list::Installed {
        id: "sample".into(),
        title: "Sample".into(),
        description: String::new(),
        problem: None,
        dev: false,
        native: Some(crate::mod_list::NativePage {
            mappings: vec![crate::mod_list::KeyMapping {
                id: "zoom".into(),
                label: "controls.reset".into(),
                category: "controls.keybinds.title".into(),
                key: "key.keyboard.z".into(),
                ..Default::default()
            }],
            ..Default::default()
        }),
    });
    assert!(
        !reset_all_active(&mut ui, &s),
        "a mod mapping at its registered default leaves it inactive"
    );
    s.mods.set_binding("sample", "zoom", "key.keyboard.z", 1);
    assert!(
        reset_all_active(&mut ui, &s),
        "a mod mapping differing only in modifiers activates it"
    );
    s.mods.set_binding("sample", "zoom", "key.keyboard.x", 0);
    assert!(
        reset_all_active(&mut ui, &s),
        "a moved mod mapping activates it"
    );
    s.mods.keys.clear();
    assert!(
        !reset_all_active(&mut ui, &s),
        "mod bindings cleared: inactive again"
    );
}

#[test]
fn enter_does_not_redispatch_a_reset_all_made_inactive() {
    // The first Enter resets and disables Reset All but keeps its
    // focus; a second Enter must not dispatch the inactive button.
    let atlas = atlas();
    let mut s = Settings::default();
    s.keys.set("key.jump", "key.keyboard.z");
    let mut ui = OptionsUi::default();
    ui.show(Page::KeyBinds);
    let _ = ui.layout(&s, 480.0, 800.0);
    ui.focus = Some(FocusId::Act(Act::ResetKeys));
    let events = ui.key(&mut s, &atlas, KeyCode::Enter, None);
    assert!(
        events.contains(&Event::ButtonClick) && events.contains(&Event::Changed),
        "the first Enter resets: {events:?}"
    );
    assert!(s.keys.is_default("key.jump"), "the binding was reset");
    let events = ui.key(&mut s, &atlas, KeyCode::Enter, None);
    assert!(
        events.is_empty(),
        "the second Enter dispatches nothing: {events:?}"
    );
}

#[test]
fn tab_reaches_a_section_header() {
    // `OptionsList.addHeader`'s `FocusableTextWidget` is a child of the
    // list entry: keyboard focus lands on it between the options.
    let atlas = atlas();
    let mut s = Settings::default();
    let mut ui = OptionsUi::default();
    ui.show(Page::Video);
    let (widgets, ..) = ui.layout(&s, 480.0, 800.0);
    assert!(
        widgets
            .iter()
            .any(|w| matches!(w.kind, WKind::Header { .. })),
        "the Video page has headers"
    );
    let mut saw_header = false;
    for _ in 0..60 {
        ui.key(&mut s, &atlas, KeyCode::Tab, None);
        let (widgets, ..) = ui.layout(&s, 480.0, 800.0);
        if let Some(FocusId::Index(i)) = ui.focus
            && matches!(widgets.get(i).map(|w| &w.kind), Some(WKind::Header { .. }))
        {
            saw_header = true;
            break;
        }
    }
    assert!(saw_header, "Tab focus reaches a header widget");
}

#[test]
fn tab_reaches_a_keybinds_category_header() {
    // `KeyBindsList.CategoryEntry` is the same `FocusableTextWidget` as
    // `OptionsList.HeaderEntry`: in its 20-tall entry it is
    // bottom-aligned in the content box (`getContentBottom()` is
    // entryY+18), so the 17-tall widget sits at entry y+1 (its text,
    // 4 down, at y+5).
    let atlas = atlas();
    let mut s = Settings::default();
    let mut ui = OptionsUi::default();
    ui.show(Page::KeyBinds);
    let (widgets, top, ..) = ui.layout(&s, 480.0, 8000.0);
    let header = widgets
        .iter()
        .find(|w| matches!(w.kind, WKind::Header { .. }))
        .expect("the vanilla categories are header widgets");
    assert_eq!(header.y, top + 2.0 + 1.0);
    assert_eq!(header.h, 17.0);
    let mut saw_header = false;
    for _ in 0..60 {
        ui.key(&mut s, &atlas, KeyCode::Tab, None);
        let (widgets, ..) = ui.layout(&s, 480.0, 8000.0);
        if let Some(FocusId::Index(i)) = ui.focus
            && matches!(widgets.get(i).map(|w| &w.kind), Some(WKind::Header { .. }))
        {
            saw_header = true;
            break;
        }
    }
    assert!(saw_header, "Tab focus reaches a category header");
}

#[test]
fn online_headers_register_as_keyboard_focus_targets() {
    // The shared keyboard handler tabs through the last drawn frame's
    // registered targets (`key_focus::drawn_targets`), not through this
    // screen's own keys: a header registered only for narration is
    // skipped wherever the handler takes Tab first (the Online page
    // has an enabled Done). Drawing it must register its padded text
    // rect as a target, and its focused fill must follow the focus.
    let atlas = atlas();
    let s = Settings::default();
    let mut ui = OptionsUi::default();
    ui.show(Page::Online);
    let mut batch = HudBatch::scratch([854, 480]);
    let (widgets, ..) = ui.layout(&s, batch.width, batch.height);
    let header = widgets
        .iter()
        .position(|w| matches!(w.kind, WKind::Header { .. }))
        .expect("the Online page has headers");
    let header_y = widgets[header].y;
    ui.draw_test_frame(&s, NONE, &mut batch, &atlas, (-1.0, -1.0), &mut |_, _| {});
    let unfocused = batch.vertices.len();
    crate::widgets::end_frame(21709);
    let targets = crate::widgets::last_targets();
    assert!(
        targets
            .iter()
            .any(|t| t.kind == crate::widgets::Kind::Button
                && t.rect[3] == 17.0
                && (t.rect[1] - header_y).abs() < 0.5),
        "a header target at the header's row: {targets:?}"
    );
    let rect = targets
        .iter()
        .find(|t| t.rect[3] == 17.0 && (t.rect[1] - header_y).abs() < 0.5)
        .unwrap()
        .rect;
    let at = (rect[0] + 1.0, rect[1] + 1.0);
    let mut hovered = HudBatch::scratch([854, 480]);
    ui.draw_test_frame(&s, NONE, &mut hovered, &atlas, at, &mut |_, _| {});
    assert_eq!(hovered.vertices.len(), unfocused, "hover draws no box");
    ui.focus = Some(FocusId::Index(header));
    let mut focused = HudBatch::scratch([854, 480]);
    ui.draw_test_frame(&s, NONE, &mut focused, &atlas, (-1.0, -1.0), &mut |_, _| {});
    assert!(
        focused.vertices.len() > unfocused,
        "focused header draws its fill ({} vs {unfocused})",
        focused.vertices.len()
    );
    ui.focus = None;
    ui.nav_focus = Some(rect);
    let mut navigated = HudBatch::scratch([854, 480]);
    ui.draw_test_frame(
        &s,
        NONE,
        &mut navigated,
        &atlas,
        (-1.0, -1.0),
        &mut |_, _| {},
    );
    assert!(
        navigated.vertices.len() > unfocused,
        "a header under the shared nav focus draws its fill"
    );
}

#[test]
fn classic_pages_without_overflow_do_not_scroll() {
    let s = Settings::default();
    for page in [Page::Main, Page::Font, Page::Mouse] {
        let mut ui = OptionsUi::default();
        ui.show(page);
        for amount in [-1000.0, 1000.0, -0.25] {
            ui.scroll(&s, (480.0, 720.0), amount);
            assert_eq!(ui.scroll, 0.0, "{page:?}");
        }
    }
}

#[test]
fn classic_resize_positions_rows_at_the_clamped_offset() {
    let s = Settings::default();
    let mut ui = OptionsUi::default();
    ui.show(Page::KeyBinds);
    ui.scroll(&s, (480.0, 120.0), -1000.0);
    assert!(ui.scroll > 0.0);
    let (widgets, _, _, _) = ui.layout(&s, 480.0, 4000.0);
    assert_eq!(ui.scroll, 0.0);
    let (expected, _, _, _) = ui.layout(&s, 480.0, 4000.0);
    assert_eq!(
        widgets.iter().map(|w| w.y).collect::<Vec<_>>(),
        expected.iter().map(|w| w.y).collect::<Vec<_>>()
    );
}

#[test]
fn language_centering_and_filtering_use_bounded_row_positions() {
    let s = Settings {
        language: "language_29".into(),
        ..Default::default()
    };
    let mut ui = OptionsUi {
        languages: languages(),
        ..Default::default()
    };
    ui.show(Page::Language);
    let (widgets, top, bottom, content) = ui.layout(&s, 480.0, 240.0);
    assert_eq!(ui.scroll, content - (bottom - top));
    let (expected, _, _, _) = ui.layout(&s, 480.0, 240.0);
    assert_eq!(
        widgets.iter().map(|w| w.y).collect::<Vec<_>>(),
        expected.iter().map(|w| w.y).collect::<Vec<_>>()
    );
    ui.language_search.set_value("language_29");
    let (widgets, top, _, _) = ui.layout(&s, 480.0, 240.0);
    assert_eq!(ui.scroll, 0.0);
    assert_eq!(widgets.iter().find(|w| w.list).unwrap().y, top + 2.0);
}

#[test]
fn title_shortcuts_initialize_pages_and_return_directly_to_the_title() {
    let mut ui = OptionsUi::default();
    let mut s = Settings::default();
    for page in [Page::Accessibility, Page::Language] {
        ui.language_choice = Some("de_de".into());
        ui.language_search.set_value("old query");
        ui.open_at(false, page);
        assert_eq!(ui.page(), page);
        assert!(!ui.in_world);
        if page == Page::Language {
            assert_eq!(ui.language_choice, None);
            assert!(ui.language_search.value.is_empty());
            assert!(ui.center_language);
        }
        assert!(ui.back(&mut s).contains(&Event::Close));
        assert_eq!(s.language, "en_us");
        ui.open(false);
        ui.show(page);
        assert!(!ui.back(&mut s).contains(&Event::Close));
        assert_eq!(ui.page(), Page::Main);
    }
    ui.open_at(false, Page::Language);
    ui.language_choice = Some("de_de".into());
    let events = ui.back(&mut s);
    assert!(events.contains(&Event::Language("de_de".into())));
    assert!(events.contains(&Event::Close));
    assert_eq!(s.language, "de_de");
}

#[test]
fn escape_leaves_the_language_as_it_was() {
    let atlas = HudAtlas::boot();
    let mut ui = OptionsUi::default();
    let mut s = Settings::default();
    ui.open_at(false, Page::Language);
    ui.language_choice = Some("de_de".into());
    let events = ui.key(&mut s, &atlas, KeyCode::Escape, None);
    assert!(events.contains(&Event::Close));
    assert!(!events.iter().any(|e| matches!(e, Event::Language(_))));
    assert_eq!(s.language, "en_us");
}

/// Every setting a player reaches, from the Options screen through every button that opens
/// a page, is in one place, and every page has one way in. Vanilla's own repeats stay as
/// vanilla has them; the graphics screen stands for Video Settings, so the vanilla video
/// options it shows count as Video Settings' (Menu Background Blur is in both of
/// vanilla's). Vanilla's Video Settings rows are all on the graphics screen.
#[test]
fn every_setting_and_page_is_reached_from_one_place() {
    use std::collections::{BTreeMap, BTreeSet};
    let mut s = Settings::default();
    // The Music page shows once its extra is on.
    s.extras.music_page = true;
    let mut ui = OptionsUi::default();
    let mut places: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut ways_in: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut put = |id: String, page: &str| {
        places.entry(id).or_default().insert(page.to_owned());
    };
    // The graphics screen, drawn by `graphics_ui`.
    let mut graphics_rows = BTreeSet::new();
    for (page, groups) in crate::graphics_ui::rows() {
        for row in groups.into_iter().flat_map(|(_, rows)| rows) {
            use crate::graphics_ui::{H, Item};
            let id = match row.item {
                // Vanilla's Graphics API button sets the same setting.
                Item::Horizon(H::GraphicsApi) => "graphics-api".to_owned(),
                Item::Horizon(H::ShaderPacks) => {
                    ways_in
                        .entry(format!("{:?}", Page::ShaderPacks))
                        .or_default()
                        .insert(format!("Graphics/{page:?}"));
                    continue;
                }
                Item::Vanilla(o) => format!("{o:?}"),
                Item::Horizon(h) => format!("graphics:{h:?}"),
                Item::Extra(e) => format!("extra:{e:?}"),
                // Benchmark actions and measurements are not settings.
                Item::Benchmark(_) => continue,
            };
            graphics_rows.insert(id.clone());
            put(id, "Graphics");
        }
    }
    for &opt in crate::pvp::Opt::ALL {
        put(format!("extra:{:?}", crate::extras::Item::Pvp(opt)), "Pvp");
    }
    // Every page from the Options screen, through its buttons.
    let mut seen = BTreeSet::new();
    let mut todo = vec![Page::Main];
    while let Some(page) = todo.pop() {
        if !seen.insert(format!("{page:?}")) {
            continue;
        }
        ui.stack = vec![page];
        let (widgets, _, _, _) = ui.layout(&s, 427.0, 4000.0);
        let name = format!("{page:?}");
        for w in &widgets {
            let id = match &w.kind {
                WKind::Slider { opt, .. } => format!("{opt:?}"),
                WKind::Button { act, .. } => match act {
                    Act::Cycle(Opt::GraphicsBackend) => "graphics-api".to_owned(),
                    Act::Cycle(opt) => format!("{opt:?}"),
                    Act::Extra(e) => format!("extra:{e:?}"),
                    Act::Push(to) => {
                        ways_in
                            .entry(format!("{to:?}"))
                            .or_default()
                            .insert(name.clone());
                        // The graphics screen's pages are one screen, listed above.
                        if OptionsUi::graphics_page(*to).is_none() {
                            todo.push(*to);
                        }
                        continue;
                    }
                    _ => continue,
                },
                _ => continue,
            };
            put(id, &name);
        }
    }
    // Vanilla's own: the same option on two of its screens.
    let vanilla_repeats: BTreeMap<&str, &[&str]> = [
        ("MenuBlur", &["Accessibility", "Graphics"][..]),
        ("ShowSubtitles", &["Accessibility", "Sound"][..]),
        ("Narrator", &["Accessibility", "Chat"][..]),
        ("ChatOpacity", &["Accessibility", "Chat"][..]),
        ("TextBackgroundOpacity", &["Accessibility", "Chat"][..]),
        ("ChatLineSpacing", &["Accessibility", "Chat"][..]),
    ]
    .into();
    for (id, pages) in &places {
        let pages: Vec<&str> = pages.iter().map(String::as_str).collect();
        match vanilla_repeats.get(id.as_str()) {
            Some(expected) => assert_eq!(&pages, expected, "{id}"),
            None => assert_eq!(pages.len(), 1, "{id} is on {pages:?}"),
        }
    }
    // AccessibilityOptionsScreen links Controls, as vanilla's does.
    for (page, from) in &ways_in {
        let from: Vec<&str> = from.iter().map(String::as_str).collect();
        match page.as_str() {
            "Controls" => assert_eq!(from, ["Accessibility", "Main"]),
            _ => assert_eq!(from.len(), 1, "{page} opens from {from:?}"),
        }
    }
    assert_eq!(
        ways_in.get("ShaderPacks").map(|f| f.len()),
        Some(1),
        "{ways_in:?}"
    );
    assert!(
        !seen.contains("Video"),
        "vanilla's own layout has no way in"
    );
    // Every row of vanilla's Video Settings is on the graphics screen.
    ui.stack = vec![Page::Video];
    for row in ui.list_rows(&s) {
        let opts = match row {
            Row::Big(o) => vec![o],
            Row::Pair(a, b) => std::iter::once(a).chain(b).collect(),
            _ => Vec::new(),
        };
        for o in opts {
            let id = match o {
                Opt::GraphicsBackend => "graphics-api".to_owned(),
                // One row there for vanilla's two switches, and Horizon's presets for its.
                Opt::Fullscreen | Opt::ExclusiveFullscreen | Opt::Preset => continue,
                o => format!("{o:?}"),
            };
            // macOS has one graphics API: the graphics screen leaves the row out.
            if id == "graphics-api" && cfg!(target_os = "macos") {
                continue;
            }
            assert!(
                graphics_rows.contains(&id),
                "{id} is not on the graphics screen"
            );
        }
    }
}

#[test]
fn horizon_settings_hang_off_options_and_reach_every_horizon_page() {
    let s = Settings::default();
    let mut ui = OptionsUi::default();
    let pushes = |ui: &mut OptionsUi| -> Vec<Page> {
        let (widgets, _, _, _) = ui.layout(&s, 427.0, 240.0);
        widgets
            .iter()
            .filter_map(|w| match &w.kind {
                WKind::Button {
                    act: Act::Push(page),
                    active: true,
                    ..
                } => Some(*page),
                _ => None,
            })
            .collect()
    };
    // Vanilla's Options buttons, Horizon's two in the Telemetry and Credits slots, then
    // Credits & Attribution (WinScreen's credits).
    let main = pushes(&mut ui);
    assert_eq!(
        &main[main.len() - 3..],
        [Page::Horizon, Page::Mods, Page::Credits]
    );
    // Video Settings... is the graphics screen, as Sodium's.
    assert!(main.contains(&Page::Graphics) && !main.contains(&Page::Video));
    ui.push(Page::Horizon);
    assert_eq!(
        pushes(&mut ui),
        [
            Page::Extras,
            Page::Pvp,
            Page::SplitSetup,
            Page::ModBrowser,
            Page::Agent,
        ]
    );
    // No AI greys AI Agent... out and moves neither it nor the switch (#18635).
    let agent_and_switch = |ui: &mut OptionsUi, s: &Settings| {
        let (widgets, _, _, _) = ui.layout(s, 427.0, 240.0);
        widgets
            .into_iter()
            .filter_map(|w| match w.kind {
                WKind::Button {
                    act: act @ (Act::Push(Page::Agent) | Act::Extra(crate::extras::Item::NoAi)),
                    active,
                    ..
                } => Some((act, active, [w.x, w.y, w.w, w.h])),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    let mut no_ai = Settings::default();
    no_ai.extras.no_ai = true;
    let off = agent_and_switch(&mut ui, &s);
    let on = agent_and_switch(&mut ui, &no_ai);
    let states = |buttons: &[(Act, bool, [f32; 4])]| -> Vec<(Act, bool)> {
        buttons
            .iter()
            .map(|(act, active, _)| (act.clone(), *active))
            .collect()
    };
    let agent = Act::Push(Page::Agent);
    let switch = Act::Extra(crate::extras::Item::NoAi);
    assert_eq!(
        states(&off),
        [(agent.clone(), true), (switch.clone(), true)]
    );
    assert_eq!(states(&on), [(agent, false), (switch, true)]);
    let places = |buttons: &[(Act, bool, [f32; 4])]| -> Vec<[f32; 4]> {
        buttons.iter().map(|b| b.2).collect()
    };
    assert_eq!(places(&on), places(&off));
    // The AI Agent page: the switch, Copy and the status the game sets.
    ui.push(Page::Agent);
    ui.agent_status = vec!["Waiting for an agent.".into()];
    let (widgets, _, _, _) = ui.layout(&s, 427.0, 240.0);
    let acts: Vec<&Act> = widgets
        .iter()
        .filter_map(|w| match &w.kind {
            WKind::Button { act, .. } => Some(act),
            _ => None,
        })
        .collect();
    assert!(acts.contains(&&Act::Extra(crate::extras::Item::AgentControl)));
    assert!(acts.contains(&&Act::CopyAgentDetails));
    ui.stack = vec![Page::Main, Page::Controls];
    assert!(pushes(&mut ui).contains(&Page::Controller));
}

#[test]
fn directional_audio_cycles_and_persists() {
    let mut s = Settings::parse("");
    assert!(!s.directional_audio());
    Opt::DirectionalAudio.cycle(&mut s, false, [854, 480]);
    let mut reloaded = Settings::parse(&s.serialize());
    assert!(reloaded.directional_audio());
    Opt::DirectionalAudio.cycle(&mut reloaded, true, [854, 480]);
    assert!(!Settings::parse(&reloaded.serialize()).directional_audio());
}

#[test]
fn guest_directional_audio_label_tooltip_and_narration_follow_the_host() {
    let language = lang::Language::of(
        "en_us",
        [
            ("options.generic_value", "%s: %s"),
            ("options.directionalAudio", "Headphones"),
            ("options.on", "On"),
            ("options.off", "Off"),
            ("options.directionalAudio.on.tooltip", "Spatial"),
            ("options.directionalAudio.off.tooltip", "Plain"),
        ]
        .map(|(key, value)| (key.into(), value.into())),
    );
    lang::scoped(language, || {
        let mut ui = OptionsUi {
            split_guest: true,
            ..Default::default()
        };
        ui.show(Page::Sound);
        for (host, label, tip) in [
            (true, "Headphones: On", "Spatial"),
            (false, "Headphones: Off", "Plain"),
        ] {
            let s = Settings::parse(&format!("directionalAudio:{}\n", !host));
            ui.set_split_output("", host);
            let (widgets, ..) = ui.layout(&s, 480.0, 480.0);
            let (wd, shown) = widgets
                .iter()
                .find_map(|wd| match &wd.kind {
                    WKind::Button {
                        act: Act::Cycle(Opt::DirectionalAudio),
                        label,
                        active: false,
                    } => Some((wd, label.plain())),
                    _ => None,
                })
                .expect("guest's read-only headphone setting");
            assert_eq!(shown, label);
            assert_eq!(tooltip_text(&ui, &s, wd).unwrap().plain(), tip);
            let mut narration = crate::widgets::Narratable::button("", [0.; 4], false);
            narrate_widget(&ui, &mut narration, &s, wd, true, 0, [480, 480]);
            assert_eq!(narration.hint.as_deref(), Some(tip));
            assert_eq!(s.directional_audio(), !host);
        }
    });
}

#[test]
fn sound_device_button_in_sound_page_and_cycles() {
    let mut s = Settings::default();
    let mut ui = OptionsUi::default();
    ui.show(Page::Sound);
    let rows = ui.list_rows(&s);
    assert!(
        rows.iter().any(|r| matches!(r, Row::Big(Opt::SoundDevice))),
        "Sound page should contain Row::Big(Opt::SoundDevice)"
    );
    // The output is P1's: another splitscreen player's row is greyed.
    for guest in [false, true] {
        ui.split_guest = guest;
        ui.set_split_output("P1's Speakers", true);
        s.sound_device = "Own Headphones".into();
        let (widgets, ..) = ui.layout(&s, 480.0, 480.0);
        let row = widgets.iter().find_map(|widget| match &widget.kind {
            WKind::Button {
                act: Act::Cycle(Opt::SoundDevice),
                active,
                label,
                ..
            } => Some((*active, format!("{label:?}").contains("P1's Speakers"))),
            _ => None,
        });
        assert_eq!(row, Some((!guest, guest)));
        let directional = widgets.iter().find_map(|widget| match &widget.kind {
            WKind::Button {
                act: Act::Cycle(Opt::DirectionalAudio),
                active,
                ..
            } => Some(*active),
            _ => None,
        });
        assert_eq!(directional, Some(!guest));
    }
    s.sound_device.clear();
    assert_eq!(s.sound_device, "");
    let devices = crate::audio::output_devices();
    let count = 1 + devices.len();
    // Cycling forward 'count' times wraps around back to the initial selection ("")
    for _ in 0..count {
        Opt::SoundDevice.cycle(&mut s, false, [854, 480]);
    }
    assert_eq!(s.sound_device, "");
    // Cycling backward 'count' times also wraps around back to ""
    for _ in 0..count {
        Opt::SoundDevice.cycle(&mut s, true, [854, 480]);
    }
    assert_eq!(s.sound_device, "");
}

#[test]
fn slider_keyboard_navigation_and_selection_toggle_parity() {
    let atlas = atlas();
    let mut s = Settings::default();
    let mut ui = OptionsUi::default();
    ui.show(Page::Main);
    s.fov = 70.0;

    // 1. Tab focuses the first interactive widget: FOV slider
    ui.key(&mut s, &atlas, KeyCode::Tab, None);
    assert_eq!(ui.focus, Some(FocusId::Slider(Opt::Fov)));
    assert!(
        ui.can_change_value,
        "Tab onto slider enables can_change_value (Vanilla behavior)"
    );

    // 2. Right Arrow steps FOV up to 71
    let events = ui.key(&mut s, &atlas, KeyCode::ArrowRight, None);
    assert_eq!(s.fov, 71.0);
    assert!(events.contains(&Event::Changed));

    // 3. Left Arrow steps FOV down back to 70, then 69
    ui.key(&mut s, &atlas, KeyCode::ArrowLeft, None);
    assert_eq!(s.fov, 70.0);
    ui.key(&mut s, &atlas, KeyCode::ArrowLeft, None);
    assert_eq!(s.fov, 69.0);

    // 4. Space / Enter toggles can_change_value to false
    ui.key(&mut s, &atlas, KeyCode::Space, None);
    assert!(
        !ui.can_change_value,
        "Space toggles can_change_value to false"
    );

    // 5. With can_change_value false, Left/Right arrow keys navigate focus instead of changing value!
    ui.key(&mut s, &atlas, KeyCode::ArrowRight, None);
    assert_eq!(
        s.fov, 69.0,
        "FOV must not change when can_change_value is false"
    );
    assert_ne!(
        ui.focus,
        Some(FocusId::Slider(Opt::Fov)),
        "Focus moved to next widget horizontally"
    );

    // 6. Navigate back to FOV slider with Left Arrow
    ui.key(&mut s, &atlas, KeyCode::ArrowLeft, None);
    assert_eq!(ui.focus, Some(FocusId::Slider(Opt::Fov)));
    assert!(
        !ui.can_change_value,
        "Arrow navigation onto slider keeps can_change_value false"
    );

    // 7. Space toggles can_change_value back to true
    ui.key(&mut s, &atlas, KeyCode::Enter, None);
    assert!(ui.can_change_value);
    ui.key(&mut s, &atlas, KeyCode::ArrowRight, None);
    assert_eq!(s.fov, 70.0);

    // 8. Escape closes the options page immediately, even while a slider
    // is focused for value changes.
    let events = ui.key(&mut s, &atlas, KeyCode::Escape, None);
    assert!(!ui.can_change_value);
    assert_eq!(
        ui.page(),
        Page::Main,
        "Escape must close the options page from value edit"
    );
    assert!(events.contains(&Event::Close));
}

#[test]
fn escape_closes_options_with_search_focused() {
    let atlas = atlas();
    let mut s = Settings::default();
    let mut ui = OptionsUi::default();
    ui.show(Page::Video);
    ui.focus = Some(FocusId::Search);
    ui.settings_search.focused = true;

    let events = ui.key(&mut s, &atlas, KeyCode::Escape, None);
    assert!(events.contains(&Event::Changed));
    assert_eq!(ui.page(), Page::Main);
    assert_eq!(ui.focus, None);
    assert!(!ui.settings_search.focused);
}

#[test]
fn slider_mouse_wheel_scrolls_list_parity() {
    let mut s = Settings::default();
    let mut ui = OptionsUi::default();
    ui.show(Page::Main);
    s.fov = 70.0;
    let size: (f32, f32) = (427.0, 240.0);
    let cx = (size.0 / 2.0_f32).floor();

    // Cursor over FOV slider (cx - 154.0, 29.0, 150.0, 20.0)
    let cursor = (cx - 100.0, 35.0);
    // In vanilla parity, mouse wheel over a slider does not change the slider value.
    ui.wheel(&mut s, size, cursor, [854, 480], 1.0);
    assert_eq!(s.fov, 70.0);

    // Sound page: Master Volume slider
    ui.show(Page::Sound);
    s.master_volume = 0.5;
    let (widgets, _, _, _) = ui.layout(&s, size.0, size.1);
    let master = widgets
        .iter()
        .find(|w| {
            matches!(
                w.kind,
                WKind::Slider {
                    opt: Opt::Volume(0),
                    ..
                }
            )
        })
        .unwrap();
    let cursor = (master.x + 10.0, master.y + 10.0);
    let events = ui.wheel(&mut s, size, cursor, [854, 480], 1.0);
    assert_eq!(s.master_volume, 0.5);
    assert!(!events.iter().any(|e| matches!(e, Event::Volume(0, _))));
}

#[test]
fn horizon_pages_slider_and_wheel_parity() {
    use winit::keyboard::KeyCode as K;
    let atlas = atlas();
    let mut s = Settings::default();
    let mut ui = OptionsUi::default();

    // 1. Extras page: with the wheel extra on, the wheel on the ChatAnimation switch cycles it
    s.extras.wheel_cycles_settings = true;
    ui.show(Page::Extras);
    let size = (480.0, 600.0);
    let cursor = ui
        .extras
        .point_at(&s, size, ExtraRow::Item(crate::extras::Item::ChatAnimation));
    assert!(!s.extras.chat_animation);
    ui.wheel(&mut s, size, cursor, [854, 480], 1.0);
    assert!(s.extras.chat_animation);
    ui.wheel(&mut s, size, cursor, [854, 480], 1.0);
    assert!(!s.extras.chat_animation);

    // 2. Horizon Graphics page through OptionsUi:
    // Tab onto ChunkUpdates slider, ArrowRight adjusts value, Space toggles can_change_value
    ui.show(Page::Graphics);
    ui.graphics.show(crate::graphics_ui::Page::Advanced);
    s.horizon.chunk_updates = 10;
    let chunk_updates = crate::graphics_ui::Item::Horizon(crate::graphics_ui::H::ChunkUpdates);
    ui.size = size;
    ui.framebuffer = [854, 480];

    // Tab into controls
    for _ in 0..80 {
        ui.key(&mut s, &atlas, K::Tab, None);
        if ui.graphics.focused_row() == Some(chunk_updates) {
            break;
        }
    }
    assert_eq!(ui.graphics.focused_row(), Some(chunk_updates));
    assert!(ui.graphics.changes_value());

    // Right arrow steps ChunkUpdates to 11
    let events = ui.key(&mut s, &atlas, K::ArrowRight, None);
    assert_eq!(s.horizon.chunk_updates, 11);
    assert!(events.contains(&Event::SliderDrag));

    // Space toggles can_change_value to false
    ui.key(&mut s, &atlas, K::Space, None);
    assert!(!ui.graphics.changes_value());

    // ArrowRight does not change ChunkUpdates when can_change_value is false
    ui.key(&mut s, &atlas, K::ArrowRight, None);
    assert_eq!(s.horizon.chunk_updates, 11);
}

/// Vanilla's wheel scrolls the list (`AbstractScrollArea.mouseScrolled`); with the
/// extra on, a widget focused by the keyboard takes the step from anywhere on the
/// screen. A click focuses its widget for the highlight, and honouring that focus made a
/// clicked option toggle on every later wheel event while the list never scrolled.
#[test]
fn a_clicked_option_lets_the_wheel_scroll_the_list() {
    let atlas = atlas();
    let mut s = Settings::default();
    let mut ui = OptionsUi::default();
    ui.show(Page::Video);
    let framebuffer = [854, 480];
    let click_size = (427.0, 400.0);
    let (widgets, click_top, click_bottom, _) = ui.layout(&s, click_size.0, click_size.1);

    // A click leaves the widget focused for its highlight, not for the wheel.
    let wd = widgets
        .iter()
        .find(|wd| {
            matches!(
                wd.kind,
                WKind::Button {
                    act: Act::Cycle(_),
                    ..
                }
            ) && (!wd.list || (wd.y >= click_top && wd.y + wd.h <= click_bottom))
        })
        .expect("a visible cycle button");
    ui.click(
        &mut s,
        &atlas,
        wd.x + 5.0,
        wd.y + 5.0,
        click_size,
        framebuffer,
        false,
        false,
    );
    assert!(
        matches!(ui.focus, Some(FocusId::Cycle(_))),
        "the click focuses the cycle button it hit"
    );
    assert!(
        !ui.focus_from_keyboard,
        "a click does not leave keyboard focus"
    );

    // The wheel over the list's empty margin scrolls it at a size where the
    // page overflows, and the clicked cycle option stays put: no ButtonClick,
    // no Changed.
    let size = (427.0, 240.0);
    let (_, top, bottom, content) = ui.layout(&s, size.0, size.1);
    assert!(
        content > bottom - top,
        "the video page scrolls at this size"
    );
    let before = s.view_bobbing;
    let start = ui.scroll;
    let cursor = (2.0, (top + bottom) / 2.0);
    let events = ui.wheel(&mut s, size, cursor, framebuffer, -1.0);
    assert_eq!(s.view_bobbing, before, "the clicked option does not toggle");
    assert!(!events.contains(&Event::ButtonClick), "no click reaches it");
    assert!(!events.contains(&Event::Changed));
    assert!(ui.scroll > start, "the list scrolls down instead");

    // With the extra on, keyboard focus keeps the documented divergence: the
    // wheel steps it wherever the cursor is, even off the widget.
    s.extras.wheel_cycles_settings = true;
    ui.focus = Some(FocusId::Cycle(Opt::ViewBobbing));
    ui.focus_from_keyboard = true;
    let events = ui.wheel(&mut s, size, cursor, framebuffer, -1.0);
    assert_ne!(s.view_bobbing, before, "a keyboard-focused option cycles");
    assert!(events.contains(&Event::ButtonClick));
    assert!(events.contains(&Event::Changed));
}

#[test]
fn the_wheel_scrolls_a_list_past_its_cycle_buttons_with_the_extra_off() {
    let mut s = Settings::default();
    let mut ui = OptionsUi::default();
    ui.show(Page::Video);
    let framebuffer = [854, 480];
    let size = (427.0, 240.0);
    let (widgets, top, bottom, content) = ui.layout(&s, size.0, size.1);
    assert!(
        content > bottom - top,
        "the video page scrolls at this size"
    );
    let (opt, over, list) = widgets
        .iter()
        .find_map(|wd| match wd.kind {
            WKind::Button {
                act: Act::Cycle(opt),
                ..
            } if wd.y >= top && wd.y + wd.h <= bottom => {
                Some((opt, (wd.x + 5.0, wd.y + 5.0), wd.list))
            }
            _ => None,
        })
        .expect("a visible cycle button");

    assert!(list, "{opt:?} is a row of the video list");
    // The default, as in vanilla (#9633).
    assert!(!s.extras.wheel_cycles_settings);
    let before = format!("{s:?}");
    let start = ui.scroll;
    let events = ui.wheel(&mut s, size, over, framebuffer, -1.0);
    assert_eq!(format!("{s:?}"), before, "the hovered option stays put");
    assert!(!events.contains(&Event::Changed));
    assert!(
        ui.scroll > start,
        "the list scrolls under the cursor instead"
    );
    // Keyboard focus doesn't take the wheel either.
    ui.focus = Some(FocusId::Cycle(opt));
    ui.focus_from_keyboard = true;
    ui.wheel(&mut s, size, over, framebuffer, -1.0);
    assert_eq!(format!("{s:?}"), before);

    // On, the row under the cursor takes the step.
    s.extras.wheel_cycles_settings = true;
    let before = format!("{s:?}");
    let events = ui.wheel(&mut s, size, over, framebuffer, -1.0);
    assert_ne!(format!("{s:?}"), before, "{opt:?} cycles");
    assert!(events.contains(&Event::Changed));
}

#[test]
fn options_step_slider_matches_set_slider_for_all_stepped_options() {
    let stepped_opts = [
        Opt::Fov,
        Opt::RenderDistance,
        Opt::SimulationDistance,
        Opt::MaxFps,
        Opt::CloudRange,
        Opt::EntityDistance,
        Opt::BiomeBlend,
        Opt::Preset,
        Opt::Mipmaps,
        Opt::WeatherRadius,
        Opt::ChunkFade,
        Opt::MenuBlur,
        Opt::NotificationDisplayTime,
        Opt::PadMoveDeadzone,
        Opt::PadLookDeadzone,
        Opt::PadTriggerThreshold,
        Opt::PadVibrationStrength,
        Opt::PadImpulseStrength,
        Opt::SprintWindow,
    ];
    for opt in stepped_opts {
        let steps = opt.slider_steps().expect("slider steps");
        for i in 0..steps {
            let pos = i as f32 / steps as f32;
            let mut s1 = Settings::default();
            let mut s2 = Settings::default();
            opt.set_slider(&mut s1, pos);

            opt.step_slider(&mut s1, true, 200.0);
            let next_pos = (i + 1) as f32 / steps as f32;
            opt.set_slider(&mut s2, next_pos);
            assert_eq!(
                opt.slider_position(&s1),
                opt.slider_position(&s2),
                "{opt:?} forward from {i}"
            );
        }
        for i in 1..=steps {
            let pos = i as f32 / steps as f32;
            let mut s1 = Settings::default();
            let mut s2 = Settings::default();
            opt.set_slider(&mut s1, pos);

            opt.step_slider(&mut s1, false, 200.0);
            let prev_pos = (i - 1) as f32 / steps as f32;
            opt.set_slider(&mut s2, prev_pos);
            assert_eq!(
                opt.slider_position(&s1),
                opt.slider_position(&s2),
                "{opt:?} backward from {i}"
            );
        }
    }
}

#[test]
fn options_keyboard_space_enter_emits_button_click_for_cycle_and_default_buttons() {
    let mut ui = OptionsUi::default();
    let mut s = Settings::default();
    let atlas = atlas();

    ui.focus = Some(FocusId::Cycle(Opt::ViewBobbing));
    for key in [KeyCode::Space, KeyCode::Enter] {
        let events = ui.key(&mut s, &atlas, key, None);
        assert_eq!(events.first(), Some(&Event::ButtonClick), "{key:?}");
        assert!(events.contains(&Event::Changed));
    }
    for key in [KeyCode::Space, KeyCode::Enter] {
        ui.focus = Some(FocusId::Act(Act::Done));
        let events = ui.key(&mut s, &atlas, key, None);
        assert_eq!(events.first(), Some(&Event::ButtonClick), "{key:?}");
        assert!(ui.focus.is_none());
    }

    ui.open(false);
    ui.focus = Some(FocusId::Act(Act::Push(Page::Controls)));
    ui.focus_from_keyboard = true;
    let events = ui.key(&mut s, &atlas, KeyCode::Enter, None);
    assert_eq!(events, [Event::ButtonClick]);
    assert_eq!(ui.page(), Page::Controls);
    assert!(ui.focus.is_none());
    assert!(!ui.focus_from_keyboard);
}

/// Browse Mods is on the Horizon settings page (the Mods footer has only Open Mods Folder
/// and Back): clicking it lists the registry's mods and opens the browser.
#[test]
fn browse_mods_opens_the_registry_browser_from_the_horizon_page() {
    let atlas = atlas();
    let size = (960.0, 540.0);
    let mut s = Settings::default();
    let mut ui = OptionsUi::default();
    ui.show(Page::Horizon);
    let (widgets, ..) = ui.layout(&s, size.0, size.1);
    let browse = widgets
        .into_iter()
        .find(
            |w| matches!(&w.kind, WKind::Button { act, .. } if *act == Act::Push(Page::ModBrowser)),
        )
        .expect("Browse Mods... on the Horizon page");
    let events = ui.click(
        &mut s,
        &atlas,
        browse.x + browse.w / 2.0,
        browse.y + browse.h / 2.0,
        size,
        [854, 480],
        false,
        false,
    );
    assert_eq!(events, vec![Event::ButtonClick, Event::BrowseMods]);
    assert_eq!(ui.page(), Page::ModBrowser);
}

#[test]
fn the_music_page_button_follows_the_extra() {
    let atlas = atlas();
    let size = (960.0, 540.0);
    let mut s = Settings::default();
    let mut ui = OptionsUi::default();
    ui.show(Page::Sound);
    let open = |ui: &mut OptionsUi, s: &Settings| {
        let (widgets, ..) = ui.layout(s, size.0, size.1);
        widgets.into_iter().find(
            |w| matches!(&w.kind, WKind::Button { act, .. } if *act == Act::Push(Page::Music)),
        )
    };
    // The extra is off by default: Music & Sounds is vanilla's page.
    assert!(open(&mut ui, &s).is_none());
    s.extras.music_page = true;
    assert!(open(&mut ui, &s).is_some(), "Music... once the extra is on");
    // It is the last row: scroll the list to its end before clicking it.
    ui.scroll(&s, size, -1000.0);
    let (widgets, ..) = ui.layout(&s, size.0, size.1);
    let open_button = widgets
        .into_iter()
        .find(|w| matches!(&w.kind, WKind::Button { act, .. } if *act == Act::Push(Page::Music)))
        .expect("Music... on the Music & Sounds page");
    let events = ui.click(
        &mut s,
        &atlas,
        open_button.x + open_button.w / 2.0,
        open_button.y + open_button.h / 2.0,
        size,
        [854, 480],
        false,
        false,
    );
    assert_eq!(ui.page(), Page::Music);
    assert!(events.contains(&Event::ListMusicTracks));
}

#[test]
fn the_music_page_plays_a_track_now_and_turns_tracks_off() {
    let atlas = atlas();
    let size = (960.0, 540.0);
    let mut s = Settings::default();
    let mut ui = OptionsUi {
        music_groups: vec![MusicGroup {
            label: "horizon.pages.music.overworld".into(),
            tracks: vec![
                MusicTrack {
                    event: "minecraft:music.game".into(),
                    id: "minecraft:music/game/calm1".into(),
                },
                MusicTrack {
                    event: "minecraft:music.overworld.forest".into(),
                    id: "minecraft:music/game/bromeliad".into(),
                },
            ],
        }],
        ..OptionsUi::default()
    };
    ui.show(Page::Music);
    let at = |ui: &mut OptionsUi, s: &Settings, want: &Act| {
        let (widgets, ..) = ui.layout(s, size.0, size.1);
        let w = widgets
            .into_iter()
            .find(|w| matches!(&w.kind, WKind::Button { act, .. } if act == want))
            .expect("button");
        (w.x + w.w / 2.0, w.y + w.h / 2.0)
    };
    // The left of a row plays that track now, from its own pool (a biome
    // pool's track plays from that pool).
    let calm1 = "minecraft:music/game/calm1";
    let (x, y) = at(
        &mut ui,
        &s,
        &Act::PlayMusicTrack("minecraft:music.game".into(), calm1.into()),
    );
    let events = ui.click(&mut s, &atlas, x, y, size, [854, 480], false, false);
    assert!(events.contains(&Event::PlayMusicTrack(
        "minecraft:music.game".into(),
        calm1.into()
    )));
    let bromeliad = "minecraft:music/game/bromeliad";
    let (x, y) = at(
        &mut ui,
        &s,
        &Act::PlayMusicTrack("minecraft:music.overworld.forest".into(), bromeliad.into()),
    );
    let events = ui.click(&mut s, &atlas, x, y, size, [854, 480], false, false);
    assert!(events.contains(&Event::PlayMusicTrack(
        "minecraft:music.overworld.forest".into(),
        bromeliad.into()
    )));
    // The right of a row turns it off, and the game saves that on `Changed`.
    let (x, y) = at(&mut ui, &s, &Act::MusicTrackOn(calm1.into(), true));
    let events = ui.click(&mut s, &atlas, x, y, size, [854, 480], false, false);
    assert!(events.contains(&Event::Changed));
    assert_eq!(s.extras.music_off, [calm1.to_owned()]);
    // And back on.
    let (x, y) = at(&mut ui, &s, &Act::MusicTrackOn(calm1.into(), false));
    let events = ui.click(&mut s, &atlas, x, y, size, [854, 480], false, false);
    assert!(events.contains(&Event::Changed));
    assert!(s.extras.music_off.is_empty());
}

#[test]
fn options_cycle_button_cycles_forward_and_shift_click_cycles_backward_with_wrapping() {
    let atlas = atlas();
    let mut s = Settings::default();
    let mut ui = OptionsUi::default();
    ui.show(Page::Chat);
    let size = (480.0, 480.0);
    let (widgets, _, _, _) = ui.layout(&s, size.0, size.1);
    let button = widgets
        .iter()
        .find(|wd| {
            matches!(
                wd.kind,
                WKind::Button {
                    active: true,
                    act: Act::Cycle(Opt::ChatVisibility),
                    ..
                }
            )
        })
        .expect("ChatVisibility must be a cycle button");
    let (x, y) = (button.x + 1.0, button.y + 1.0);

    // Initial chat_visibility is 0
    assert_eq!(s.chat_visibility, 0);

    // 1. Feature without shift (normal click): cycles forward (+1)
    assert_eq!(
        ui.click(&mut s, &atlas, x, y, size, [854, 480], false, false),
        vec![Event::ButtonClick, Event::Changed]
    );
    assert_eq!(s.chat_visibility, 1);

    assert_eq!(
        ui.click(&mut s, &atlas, x, y, size, [854, 480], false, false),
        vec![Event::ButtonClick, Event::Changed]
    );
    assert_eq!(s.chat_visibility, 2);

    // 3. Wrap-around forward (at max value, normal click wraps to min / 0)
    assert_eq!(
        ui.click(&mut s, &atlas, x, y, size, [854, 480], false, false),
        vec![Event::ButtonClick, Event::Changed]
    );
    assert_eq!(s.chat_visibility, 0);

    // 4. Wrap-around backward (at min / 0, shift-click wraps to max)
    ui.shift = true;
    assert_eq!(
        ui.click(&mut s, &atlas, x, y, size, [854, 480], false, false),
        vec![Event::ButtonClick, Event::Changed]
    );
    assert_eq!(s.chat_visibility, 2);

    // 2. Feature with shift: cycles backward (-1)
    assert_eq!(
        ui.click(&mut s, &atlas, x, y, size, [854, 480], false, false),
        vec![Event::ButtonClick, Event::Changed]
    );
    assert_eq!(s.chat_visibility, 1);

    assert_eq!(
        ui.click(&mut s, &atlas, x, y, size, [854, 480], false, false),
        vec![Event::ButtonClick, Event::Changed]
    );
    assert_eq!(s.chat_visibility, 0);
    ui.shift = false;

    // Also test Opt::Particles on Page::Video
    ui.show(Page::Video);
    let (widgets, _, _, _) = ui.layout(&s, size.0, size.1);
    let button = widgets
        .iter()
        .find(|wd| {
            matches!(
                wd.kind,
                WKind::Button {
                    active: true,
                    act: Act::Cycle(Opt::Particles),
                    ..
                }
            )
        })
        .expect("Particles must be a cycle button");
    let (px, py) = (button.x + 1.0, button.y + 1.0);

    // Initial particles is 0
    assert_eq!(s.particles, 0);

    // Forward
    ui.click(&mut s, &atlas, px, py, size, [854, 480], false, false);
    assert_eq!(s.particles, 1);
    ui.click(&mut s, &atlas, px, py, size, [854, 480], false, false);
    assert_eq!(s.particles, 2);
    // Wrap forward
    ui.click(&mut s, &atlas, px, py, size, [854, 480], false, false);
    assert_eq!(s.particles, 0);

    // Wrap backward with shift
    ui.shift = true;
    ui.click(&mut s, &atlas, px, py, size, [854, 480], false, false);
    assert_eq!(s.particles, 2);
    // Backward with shift
    ui.click(&mut s, &atlas, px, py, size, [854, 480], false, false);
    assert_eq!(s.particles, 1);
    ui.click(&mut s, &atlas, px, py, size, [854, 480], false, false);
    assert_eq!(s.particles, 0);
    ui.shift = false;
}

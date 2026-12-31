use super::*;

/// At 480x240, the list starts at (38, 32) and each row is 28 px tall.
/// The panel buttons start at (190, 182), 84 px apart. The footer starts at y 213.
#[test]
fn the_mods_page_opens_the_folder_and_a_native_mods_settings() {
    let atlas = atlas();
    let mut s = Settings::default();
    let mut ui = OptionsUi::default();
    let size = (480.0, 240.0);
    assert!(ui.layout(&s, size.0, size.1).0.iter().any(|w| {
        matches!(
            w.kind,
            WKind::Button {
                active: true,
                act: Act::Push(Page::Mods),
                ..
            }
        )
    }));
    s.mods.installed.push(crate::mod_list::Installed {
        id: "native".into(),
        title: "Native 1.0".into(),
        description: String::new(),
        problem: None,
        dev: false,
        native: Some(crate::mod_list::NativePage {
            settings: vec![crate::mod_list::NativeSetting {
                key: "trails".into(),
                label: "Trails".into(),
                tooltip: None,
                value: crate::mod_list::NativeSettingValue::Toggle(true),
                category: None,
                show_when: None,
            }],
            ..Default::default()
        }),
    });
    let click = |ui: &mut OptionsUi, s: &mut Settings, x: f32, y: f32| {
        ui.click(s, &atlas, x, y, size, [480, 240], false, false)
    };
    ui.show(Page::Mods);
    assert_eq!(
        click(&mut ui, &mut s, 160.0, 223.0),
        vec![Event::ButtonClick, Event::OpenModFolder]
    );
    // Config does nothing until a native mod with settings is picked from the list
    // (Horizon, Minecraft, then Native).
    assert!(click(&mut ui, &mut s, 397.0, 192.0).is_empty());
    assert!(click(&mut ui, &mut s, 61.0, 104.0).is_empty());
    let events = click(&mut ui, &mut s, 397.0, 192.0);
    // Its labels were made with the list, maybe in another language.
    assert_eq!(events, vec![Event::ButtonClick, Event::NativeSettings(0)]);
    assert_eq!(ui.page(), Page::NativeMod(0));
    ui.back(&mut s);
    assert_eq!(ui.page(), Page::Mods);
    // Back leaves the page.
    let events = click(&mut ui, &mut s, 320.0, 223.0);
    assert_eq!(events.first(), Some(&Event::ButtonClick));
    assert_eq!(ui.page(), Page::Main);
}

#[test]
fn range_captions_round_decimal_ties_up_before_trimming_zeroes() {
    use crate::mod_list::NativeSettingValue;
    for (value, expected) in [
        (1.005_f64.next_down(), "Speed: 1"),
        (1.005, "Speed: 1.01"),
        (1.005_f64.next_up(), "Speed: 1.01"),
        (1.125, "Speed: 1.13"),
        (100_000_000_000_000.0 + 0.125, "Speed: 100000000000000.12"),
        (-1.125, "Speed: -1.13"),
        (1.995, "Speed: 2"),
        (1.2, "Speed: 1.2"),
    ] {
        let setting = NativeSetting {
            key: "speed".into(),
            label: "Speed".into(),
            tooltip: None,
            category: None,
            show_when: None,
            value: NativeSettingValue::Range {
                min: -2.0,
                max: 200_000_000_000_000.0,
                step: 0.001,
                value,
            },
        };
        assert_eq!(mod_setting_label(&setting).plain(), expected, "{value}");
    }
}

#[test]
fn a_mod_page_draws_its_settings_and_a_change_reaches_the_game() {
    let atlas = atlas();
    let mut s = Settings::default();
    let mut ui = OptionsUi::default();
    let size = (480.0, 240.0);
    let setting = |key: &str, category: Option<&str>, value: V| NativeSetting {
        key: key.into(),
        label: key.into(),
        tooltip: None,
        category: category.map(str::to_owned),
        value,
        show_when: None,
    };
    s.mods.installed.push(crate::mod_list::Installed {
        id: "native".into(),
        title: "Native 1.0".into(),
        description: String::new(),
        problem: None,
        dev: false,
        native: Some(crate::mod_list::NativePage {
            settings: vec![
                setting("trails", None, V::Toggle(true)),
                setting(
                    "speed",
                    Some("test.movement"),
                    V::Range {
                        min: 0.0,
                        max: 4.0,
                        step: 1.0,
                        value: 1.0,
                    },
                ),
                setting("jump", Some("test.movement"), V::Toggle(false)),
                setting("sneak", Some("test.safety"), V::Toggle(false)),
                // Registered after another category began: still draws under the
                // movement heading, not a second one.
                setting("grip", Some("test.movement"), V::Toggle(false)),
            ],
            ..Default::default()
        }),
    });
    ui.show(Page::NativeMod(0));
    // One heading per category, at its first setting; each setting's (i, j)
    // is its index in the page, headings never taking one.
    let rows = ui.native_rows(&s, 0);
    let summary: Vec<String> = rows
        .iter()
        .map(|row| match row {
            Row::Note(_) => "note".to_string(),
            Row::Heading(key) => format!("heading:{key}"),
            Row::Buttons(widget, _) => match &widget.kind {
                WKind::Button {
                    act: Act::NativeSetting(_, j),
                    ..
                } => format!("button:{j}"),
                WKind::Slider {
                    opt: Opt::ModSetting(_, j),
                    ..
                } => format!("slider:{j}"),
                _ => "other".to_string(),
            },
            _ => "other".to_string(),
        })
        .collect();
    assert_eq!(
        summary.iter().map(String::as_str).collect::<Vec<_>>(),
        [
            "note",
            "button:0",
            "heading:test.movement",
            "slider:1",
            "button:2",
            "button:4",
            "heading:test.safety",
            "button:3",
        ]
    );
    let (widgets, ..) = ui.layout(&s, size.0, size.1);
    let toggle = widgets
        .iter()
        .find(|w| {
            matches!(
                w.kind,
                WKind::Button {
                    act: Act::NativeSetting(0, 0),
                    ..
                }
            )
        })
        .expect("a toggle is a button");
    let slider = widgets
        .iter()
        .find(|w| {
            matches!(
                w.kind,
                WKind::Slider {
                    opt: Opt::ModSetting(0, 1),
                    ..
                }
            )
        })
        .expect("a range is a slider");
    let (slider_x, slider_y, slider_w) = (slider.x, slider.y, slider.w);
    let events = ui.click(
        &mut s,
        &atlas,
        toggle.x + 1.0,
        toggle.y + 1.0,
        size,
        [480, 240],
        false,
        false,
    );
    assert!(events.contains(&Event::NativeSetting(0, 0)), "{events:?}");
    let page = |s: &Settings| s.mods.installed[0].native.clone().unwrap();
    assert_eq!(page(&s).settings[0].value, V::Toggle(false));
    let events = ui.click(
        &mut s,
        &atlas,
        slider_x + slider_w - 1.0,
        slider_y + 1.0,
        size,
        [480, 240],
        false,
        false,
    );
    assert!(events.contains(&Event::NativeSetting(0, 1)), "{events:?}");
    assert_eq!(
        page(&s).settings[1].value,
        V::Range {
            min: 0.0,
            max: 4.0,
            step: 1.0,
            value: 4.0
        }
    );
}

#[test]
fn an_uncategorized_mod_page_has_no_headings() {
    let mut s = Settings::default();
    let ui = OptionsUi::default();
    let setting = |key: &str, value: V| NativeSetting {
        key: key.into(),
        label: key.into(),
        tooltip: None,
        category: None,
        value,
        show_when: None,
    };
    s.mods.installed.push(crate::mod_list::Installed {
        id: "native".into(),
        title: "Native 1.0".into(),
        description: String::new(),
        problem: None,
        dev: false,
        native: Some(crate::mod_list::NativePage {
            settings: vec![
                setting("trails", V::Toggle(true)),
                setting(
                    "speed",
                    V::Range {
                        min: 0.0,
                        max: 4.0,
                        step: 1.0,
                        value: 1.0,
                    },
                ),
            ],
            ..Default::default()
        }),
    });
    let rows = ui.native_rows(&s, 0);
    assert_eq!(
        rows.iter()
            .filter(|row| matches!(row, Row::Heading(_)))
            .count(),
        0,
        "uncategorized settings draw no headings"
    );
}

#[test]
fn keybind_only_native_mod_page_supports_capture_reset_conflicts_and_live_refresh() {
    use winit::keyboard::KeyCode as K;

    let atlas = atlas();
    let size = (480.0, 240.0);
    let mut s = Settings::default();
    s.mods.installed.push(crate::mod_list::Installed {
        id: "zoom".into(),
        title: "Zoom 1.0".into(),
        description: String::new(),
        problem: None,
        dev: false,
        native: Some(crate::mod_list::NativePage {
            mappings: vec![crate::mod_list::KeyMapping {
                id: "hold".into(),
                label: "key.zoom.hold".into(),
                category: "key.categories.misc".into(),
                key: "key.keyboard.c".into(),
                ..Default::default()
            }],
            settings: Vec::new(),
        }),
    });
    let mut ui = OptionsUi::default();
    ui.show(Page::NativeMod(0));

    // Title + keybind row, no settings headings.
    let rows = ui.native_rows(&s, 0);
    assert_eq!(rows.len(), 2, "title note + one keybind row");
    assert!(matches!(&rows[0], Row::Note(t) if t == "Zoom 1.0"));
    assert!(matches!(
        &rows[1],
        Row::Key {
            change: Widget {
                kind: WKind::Button {
                    act: Act::ModKey(0, 0),
                    active: true,
                    ..
                },
                ..
            },
            reset: Widget {
                kind: WKind::Button {
                    act: Act::ResetModKey(0, 0),
                    active: false,
                    ..
                },
                ..
            },
            ..
        }
    ));

    let find_button = |ui: &mut OptionsUi, s: &Settings, target: Act| {
        let (widgets, ..) = ui.layout(s, size.0, size.1);
        widgets
            .into_iter()
            .find(|w| matches!(&w.kind, WKind::Button { act, .. } if *act == target))
            .expect("expected button on native mod page")
    };

    // Clicking the ModKey button starts capture and highlights the button.
    let change = find_button(&mut ui, &s, Act::ModKey(0, 0));
    let events = ui.click(
        &mut s,
        &atlas,
        change.x + 1.0,
        change.y + 1.0,
        size,
        [480, 240],
        false,
        false,
    );
    assert!(events.contains(&Event::ButtonClick));
    assert_eq!(ui.selected_key, Some(MOD_KEY));
    assert_eq!(ui.selected_mod_key, Some((0, 0)));
    let capturing = find_button(&mut ui, &s, Act::ModKey(0, 0));
    let WKind::Button { label, .. } = &capturing.kind else {
        unreachable!();
    };
    assert!(
        label.plain().starts_with("> ") && label.plain().ends_with(" <"),
        "capture prompt shown: {:?}",
        label.plain()
    );

    // Binding to W (collides with vanilla key.forward) updates the binding,
    // activates Reset, brackets the label, and exposes the conflict tooltip.
    let events = ui.key(&mut s, &atlas, K::KeyW, None);
    assert!(events.contains(&Event::Changed));
    assert_eq!(ui.selected_key, None);
    assert_eq!(
        s.mods.binding("zoom", "hold", ("key.keyboard.c", 0)),
        ("key.keyboard.w".into(), 0)
    );
    let conflicted = find_button(&mut ui, &s, Act::ModKey(0, 0));
    let WKind::Button { label, .. } = &conflicted.kind else {
        unreachable!();
    };
    assert!(
        label.plain().starts_with("[ ") && label.plain().ends_with(" ]"),
        "conflict highlight shown: {:?}",
        label.plain()
    );
    assert!(
        tooltip_text(&ui, &s, &conflicted).is_some(),
        "conflicting ModKey exposes duplicate keybind tooltip"
    );
    let reset = find_button(&mut ui, &s, Act::ResetModKey(0, 0));
    assert!(matches!(reset.kind, WKind::Button { active: true, .. }));

    // Clicking Reset restores the default and disables Reset.
    let events = ui.click(
        &mut s,
        &atlas,
        reset.x + 1.0,
        reset.y + 1.0,
        size,
        [480, 240],
        false,
        false,
    );
    assert!(events.contains(&Event::Changed));
    assert_eq!(
        s.mods.binding("zoom", "hold", ("key.keyboard.c", 0)),
        ("key.keyboard.c".into(), 0)
    );
    let reset_after = find_button(&mut ui, &s, Act::ResetModKey(0, 0));
    assert!(matches!(
        reset_after.kind,
        WKind::Button { active: false, .. }
    ));

    // External rebind (as from Controls) reflects immediately on the next draw/layout.
    s.mods.set_binding("zoom", "hold", "key.keyboard.k", 0);
    let refreshed = find_button(&mut ui, &s, Act::ModKey(0, 0));
    let WKind::Button { label, .. } = &refreshed.kind else {
        unreachable!();
    };
    assert_eq!(label.plain(), binding_text("key.keyboard.k", 0).plain());
    let reset_refreshed = find_button(&mut ui, &s, Act::ResetModKey(0, 0));
    assert!(matches!(
        reset_refreshed.kind,
        WKind::Button { active: true, .. }
    ));
}

#[test]
fn native_mod_with_keys_and_settings_draws_keys_before_grouped_settings() {
    use crate::mod_list::KeyMapping;

    let mut s = Settings::default();
    s.mods.installed.push(crate::mod_list::Installed {
        id: "combo".into(),
        title: "Combo 1.0".into(),
        description: String::new(),
        problem: None,
        dev: false,
        native: Some(crate::mod_list::NativePage {
            mappings: vec![KeyMapping {
                id: "toggle".into(),
                label: "key.combo.toggle".into(),
                category: "key.categories.misc".into(),
                key: "key.keyboard.v".into(),
                ..Default::default()
            }],
            settings: vec![
                NativeSetting {
                    key: "smooth".into(),
                    label: "smooth".into(),
                    tooltip: None,
                    category: Some("test.camera".into()),
                    value: V::Toggle(true),
                    show_when: None,
                },
                NativeSetting {
                    key: "fov".into(),
                    label: "fov".into(),
                    tooltip: None,
                    category: Some("test.camera".into()),
                    value: V::Toggle(false),
                    show_when: None,
                },
            ],
        }),
    });
    let ui = OptionsUi::default();
    let rows = ui.native_rows(&s, 0);
    let summary: Vec<&str> = rows
        .iter()
        .map(|row| match row {
            Row::Note(_) => "note",
            Row::Key { .. } => "key",
            Row::Heading(_) => "heading",
            Row::Buttons(..) => "setting",
            _ => "other",
        })
        .collect();
    assert_eq!(summary, ["note", "key", "heading", "setting", "setting"]);
}

#[test]
fn a_mod_page_shows_only_matching_conditional_settings() {
    use crate::mod_list::NativeSettingVisibility;
    use mod_api::SettingValue;
    let atlas = atlas();
    let mut s = Settings::default();
    let mut ui = OptionsUi::default();
    let size = (480.0, 240.0);
    let setting = |key: &str,
                   category: Option<&str>,
                   value: V,
                   show_when: Option<(&str, SettingValue)>| NativeSetting {
        key: key.into(),
        label: key.into(),
        tooltip: None,
        category: category.map(str::to_owned),
        value,
        show_when: show_when.map(|(k, v)| NativeSettingVisibility {
            key: k.into(),
            value: v,
        }),
    };
    s.mods.installed.push(crate::mod_list::Installed {
        id: "native".into(),
        title: "Native 1.0".into(),
        description: String::new(),
        problem: None,
        dev: false,
        native: Some(crate::mod_list::NativePage {
            settings: vec![
                setting(
                    "mode",
                    None,
                    V::Choice {
                        options: vec!["a".into(), "b".into()],
                        index: 0,
                    },
                    None,
                ),
                // Non-default saved value (3.0) hidden while `mode` is 0; must stay 3.0
                // across hide and reopen.
                setting(
                    "strength",
                    Some("test.advanced"),
                    V::Range {
                        min: 0.0,
                        max: 4.0,
                        step: 1.0,
                        value: 3.0,
                    },
                    Some(("mode", SettingValue::Choice(1))),
                ),
                setting(
                    "boost",
                    Some("test.advanced"),
                    V::Toggle(true),
                    Some(("strength", SettingValue::Range(3.0))),
                ),
            ],
            ..Default::default()
        }),
    });
    ui.show(Page::NativeMod(0));
    let row_summary = |ui: &OptionsUi, s: &Settings| -> Vec<String> {
        ui.native_rows(s, 0)
            .iter()
            .map(|row| match row {
                Row::Note(_) => "note".to_string(),
                Row::Heading(key) => format!("heading:{key}"),
                Row::Buttons(widget, _) => match &widget.kind {
                    WKind::Button {
                        act: Act::NativeSetting(_, j),
                        ..
                    } => format!("button:{j}"),
                    WKind::Slider {
                        opt: Opt::ModSetting(_, j),
                        ..
                    } => format!("slider:{j}"),
                    _ => "other".to_string(),
                },
                _ => "other".to_string(),
            })
            .collect()
    };
    // Initially `mode` is 0, so `strength`, `boost`, and their heading are all omitted.
    assert_eq!(row_summary(&ui, &s), ["note", "button:0"]);

    // Clicking `mode` switches it to 1, revealing the heading, `strength` (still 3.0),
    // and `boost` (since `strength` == 3.0).
    let (widgets, ..) = ui.layout(&s, size.0, size.1);
    let mode_btn = widgets
        .iter()
        .find(|w| {
            matches!(
                w.kind,
                WKind::Button {
                    act: Act::NativeSetting(0, 0),
                    ..
                }
            )
        })
        .expect("mode button");
    let (mx, my) = (mode_btn.x + 1.0, mode_btn.y + 1.0);
    let events = ui.click(&mut s, &atlas, mx, my, size, [480, 240], false, false);
    assert!(events.contains(&Event::NativeSetting(0, 0)), "{events:?}");
    assert_eq!(
        row_summary(&ui, &s),
        [
            "note",
            "button:0",
            "heading:test.advanced",
            "slider:1",
            "button:2"
        ]
    );

    // Clicking `mode` again hides them, while preserving `strength`'s saved 3.0 value.
    ui.click(&mut s, &atlas, mx, my, size, [480, 240], false, false);
    assert_eq!(row_summary(&ui, &s), ["note", "button:0"]);
    assert_eq!(
        s.mods.installed[0].native.as_ref().unwrap().settings[1].value,
        V::Range {
            min: 0.0,
            max: 4.0,
            step: 1.0,
            value: 3.0,
        }
    );

    // Reopening the page still keeps the hidden setting hidden and its value untouched.
    ui.show(Page::NativeMod(0));
    assert_eq!(row_summary(&ui, &s), ["note", "button:0"]);
    assert_eq!(
        s.mods.installed[0].native.as_ref().unwrap().settings[1].value,
        V::Range {
            min: 0.0,
            max: 4.0,
            step: 1.0,
            value: 3.0,
        }
    );
}

#[test]
fn hiding_a_mod_setting_drops_its_keyboard_focus_and_slider_drag() {
    use crate::mod_list::NativeSettingVisibility;
    use mod_api::SettingValue;
    let mut s = Settings::default();
    let mut ui = OptionsUi::default();
    s.mods.installed.push(crate::mod_list::Installed {
        id: "native".into(),
        title: "Native 1.0".into(),
        description: String::new(),
        problem: None,
        dev: false,
        native: Some(crate::mod_list::NativePage {
            settings: vec![
                NativeSetting {
                    key: "enabled".into(),
                    label: "enabled".into(),
                    tooltip: None,
                    value: V::Toggle(true),
                    category: None,
                    show_when: None,
                },
                NativeSetting {
                    key: "extra".into(),
                    label: "extra".into(),
                    tooltip: None,
                    value: V::Toggle(false),
                    category: None,
                    show_when: Some(NativeSettingVisibility {
                        key: "enabled".into(),
                        value: SettingValue::Toggle(true),
                    }),
                },
                NativeSetting {
                    key: "scale".into(),
                    label: "scale".into(),
                    tooltip: None,
                    value: V::Range {
                        min: 0.0,
                        max: 2.0,
                        step: 0.5,
                        value: 1.0,
                    },
                    category: None,
                    show_when: Some(NativeSettingVisibility {
                        key: "enabled".into(),
                        value: SettingValue::Toggle(true),
                    }),
                },
            ],
            ..Default::default()
        }),
    });
    ui.show(Page::NativeMod(0));
    ui.focus = Some(FocusId::Act(Act::NativeSetting(0, 1)));
    ui.focus_from_keyboard = true;
    ui.dragging = Some(Opt::ModSetting(0, 2));
    ui.slider_value = Some((Opt::ModSetting(0, 2), 0.5, Instant::now()));
    // While visible, layout keeps focus and drag.
    let _ = ui.layout(&s, 480.0, 240.0);
    assert_eq!(ui.focus, Some(FocusId::Act(Act::NativeSetting(0, 1))));
    assert_eq!(ui.dragging, Some(Opt::ModSetting(0, 2)));

    // Hiding the dependent settings drops their stale focus and drag on relayout.
    s.mods.installed[0].native.as_mut().unwrap().settings[0].value = V::Toggle(false);
    let _ = ui.layout(&s, 480.0, 240.0);
    assert_eq!(ui.focus, None);
    assert!(!ui.focus_from_keyboard);
    assert_eq!(ui.dragging, None);
    assert!(ui.slider_value.is_none());

    // Slider focus is dropped too when the slider becomes hidden.
    s.mods.installed[0].native.as_mut().unwrap().settings[0].value = V::Toggle(true);
    ui.focus = Some(FocusId::Slider(Opt::ModSetting(0, 2)));
    ui.focus_from_keyboard = true;
    ui.can_change_value = true;
    let _ = ui.layout(&s, 480.0, 240.0);
    assert_eq!(ui.focus, Some(FocusId::Slider(Opt::ModSetting(0, 2))));
    s.mods.installed[0].native.as_mut().unwrap().settings[0].value = V::Toggle(false);
    let _ = ui.layout(&s, 480.0, 240.0);
    assert_eq!(ui.focus, None);
    assert!(!ui.can_change_value);
}

#[test]
fn rebuilding_video_layout_keeps_separately_drawn_search_focus() {
    let s = Settings::default();
    let mut ui = OptionsUi::default();
    ui.show(Page::Video);
    ui.focus = Some(FocusId::Search);
    ui.focus_from_keyboard = true;
    let _ = ui.layout(&s, 480.0, 240.0);
    assert_eq!(ui.focus, Some(FocusId::Search));
    assert!(ui.focus_from_keyboard);
}

#[test]
fn toggle_choice_and_colour_buttons_carry_their_settings_tooltips() {
    // Real bundled tooltip keys stand in for the ones a mod registers.
    const TOGGLE: &str = "horizon.pages.mods.tooltip";
    const CHOICE: &str = "horizon.pages.music.tooltip";
    const COLOUR: &str = "horizon.pages.graphics.tooltip";
    const RANGE: &str = "horizon.pages.settings.tooltip";
    const MISSING: &str = "test.mod.absent.tooltip";
    let setting = |key: &str, tooltip: Option<&str>, value: V| NativeSetting {
        key: key.into(),
        label: key.into(),
        tooltip: tooltip.map(str::to_owned),
        category: None,
        value,
        show_when: None,
    };
    let mut s = Settings::default();
    s.mods.installed.push(crate::mod_list::Installed {
        id: "native".into(),
        title: "Native 1.0".into(),
        description: String::new(),
        problem: None,
        dev: false,
        native: Some(crate::mod_list::NativePage {
            settings: vec![
                setting("trails", Some(TOGGLE), V::Toggle(true)),
                setting(
                    "mode",
                    Some(CHOICE),
                    V::Choice {
                        options: vec!["options.on".into(), "options.off".into()],
                        index: 0,
                    },
                ),
                setting("tint", Some(COLOUR), V::Color(0xF9801D)),
                setting("plain", None, V::Toggle(false)),
                setting("lost", Some(MISSING), V::Toggle(false)),
                setting(
                    "speed",
                    Some(RANGE),
                    V::Range {
                        min: 0.0,
                        max: 4.0,
                        step: 1.0,
                        value: 1.0,
                    },
                ),
            ],
            ..Default::default()
        }),
    });
    let ui = OptionsUi::default();
    let rows = ui.native_rows(&s, 0);
    // Uncategorized settings draw in registration order, one row each.
    let widgets: Vec<&Widget> = rows
        .iter()
        .filter_map(|row| match row {
            Row::Buttons(widget, _) => Some(widget),
            _ => None,
        })
        .collect();
    assert_eq!(widgets.len(), 6, "one row per setting");
    let _ = lang::scoped(lang::Language::load(&[], "en_us"), || {
        for key in [TOGGLE, CHOICE, COLOUR, RANGE] {
            assert!(
                lang::has(key),
                "{key} is a bundled tooltip, not the key itself"
            );
        }
        assert!(!lang::has(MISSING), "{MISSING} stays untranslated");
        let hint = |widget: &Widget| {
            let mut narration = crate::widgets::Narratable::button("", [0.0; 4], true);
            narrate_widget(&ui, &mut narration, &s, widget, false, 0, [480, 240]);
            narration.hint
        };
        for (j, key) in [(0, TOGGLE), (1, CHOICE), (2, COLOUR)] {
            let expected = lang::get(key);
            assert_eq!(
                tooltip_text(&ui, &s, widgets[j]).map(|tip| tip.plain()),
                Some(expected.clone()),
                "setting {j} shows its tooltip"
            );
            assert_eq!(
                hint(widgets[j]).as_deref(),
                Some(expected.as_str()),
                "setting {j} narrates its tooltip"
            );
        }
        // No tooltip registered, or none in this language: nothing shows or narrates.
        for j in [3, 4] {
            assert_eq!(
                tooltip_text(&ui, &s, widgets[j]).map(|tip| tip.plain()),
                None,
                "setting {j} has no tooltip to show"
            );
            assert_eq!(hint(widgets[j]), None, "setting {j} narrates no hint");
        }
        // The slider beside them keeps its tooltip.
        let expected = lang::get(RANGE);
        assert_eq!(
            tooltip_text(&ui, &s, widgets[5]).map(|tip| tip.plain()),
            Some(expected)
        );
    });
}

/// Typing goes to the Mods search box once a click focuses it; the one match is selected,
/// so Homepage opens that installed mod's declared link without product-global state.
#[test]
fn the_mods_search_takes_the_typing_after_a_click() {
    let atlas = atlas();
    let mut s = Settings::default();
    s.mods.installed.push(crate::mod_list::Installed {
        id: "search_fixture".into(),
        title: "Search fixture".into(),
        description: String::new(),
        problem: None,
        dev: false,
        native: None,
    });
    s.mods.info.insert(
        "search_fixture".into(),
        crate::mod_list::ModInfo {
            name: "Search fixture".into(),
            homepage: Some("https://example.org/search".into()),
            ..Default::default()
        },
    );
    let mut ui = OptionsUi::default();
    let size = (480.0, 240.0);
    ui.show(Page::Mods);
    assert!(!ui.typing());
    ui.click(&mut s, &atlas, 60.0, 16.0, size, [480, 240], false, false);
    assert!(ui.typing());
    ui.type_text(&atlas, "fixture");
    let events = ui.click(&mut s, &atlas, 229.0, 192.0, size, [480, 240], false, false);
    assert_eq!(
        events,
        vec![
            Event::ButtonClick,
            Event::OpenLink("https://example.org/search".into())
        ]
    );
    assert!(!ui.typing());
}

#[test]
fn mod_mapping_labels_and_category_search_use_translations() {
    let mut settings = Settings::default();
    settings.mods.installed.push(crate::mod_list::Installed {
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
    let mut ui = OptionsUi::default();
    ui.show(Page::KeyBinds);
    for (key, bound) in [("key.keyboard.z", true), ("key.keyboard.unknown", false)] {
        settings.mods.set_binding("sample", "zoom", key, 0);
        for act in [Act::ModKey(0, 0), Act::ResetModKey(0, 0)] {
            let reset = matches!(act, Act::ResetModKey(..));
            let widget = button(0.0, 0.0, 75.0, Text::literal("Z"), act);
            let mut narration = crate::widgets::Narratable::button("", [0.0; 4], true);
            narrate_widget(
                &ui,
                &mut narration,
                &settings,
                &widget,
                false,
                0,
                [480, 240],
            );
            let name = tr("controls.reset");
            let expected = if reset {
                Text::translate("narrator.controls.reset", &[name])
            } else if bound {
                Text::translate(
                    "narrator.controls.bound",
                    &[
                        name,
                        Text::translate("gui.narrate.button", &[Text::literal("Z")]),
                    ],
                )
            } else {
                Text::translate("narrator.controls.unbound", &[name])
            };
            assert_eq!(
                narration.what,
                crate::widgets::What::Named {
                    title: expected.plain(),
                    active: true,
                }
            );
            assert_eq!(
                narration.hint,
                tooltip_text(&ui, &settings, &widget).map(|tip| tip.plain())
            );
        }
    }
    for query in [
        lang::get("controls.reset"),
        lang::get("controls.keybinds.title"),
    ] {
        ui.settings_search.set_value(&query);
        let (widgets, ..) = ui.layout(&settings, 480.0, 240.0);
        assert!(widgets.iter().any(|widget| matches!(
            widget.kind,
            WKind::Button {
                act: Act::ModKey(0, 0),
                ..
            }
        )));
        assert!(widgets.iter().any(|widget| matches!(
            &widget.kind,
            WKind::Text { text, .. } if text.plain() == lang::get("controls.reset")
        )));
    }
}

#[test]
fn conflicts_include_vanilla_mods_and_contexts() {
    use crate::mod_list::{Installed, KeyConflictContext as Context, KeyMapping, NativePage};
    let mut settings = Settings::default();
    for id in ["first", "second"] {
        settings.mods.installed.push(Installed {
            id: id.into(),
            title: id.into(),
            description: String::new(),
            problem: None,
            dev: false,
            native: Some(NativePage {
                mappings: vec![KeyMapping {
                    id: "zoom".into(),
                    label: "key.zoom".into(),
                    key: "key.keyboard.z".into(),
                    context: Context::InGame,
                    ..Default::default()
                }],
                ..Default::default()
            }),
        });
    }
    settings
        .mods
        .set_binding("first", "zoom", "key.keyboard.w", 0);
    assert!(
        !key_conflicts(
            &settings,
            "first",
            "zoom",
            "key.keyboard.w",
            0,
            Context::InGame,
            false
        )
        .is_empty()
    );
    assert!(
        !key_conflicts(
            &settings,
            "",
            "key.forward",
            "key.keyboard.w",
            0,
            Context::Universal,
            true
        )
        .is_empty()
    );
    settings
        .mods
        .set_binding("first", "zoom", "key.keyboard.f24", 0);
    settings
        .mods
        .set_binding("second", "zoom", "key.keyboard.f24", 0);
    assert_eq!(
        key_conflicts(
            &settings,
            "first",
            "zoom",
            "key.keyboard.f24",
            0,
            Context::InGame,
            false
        ),
        [lang::get("key.zoom")]
    );
    assert!(
        key_conflicts(
            &settings,
            "first",
            "zoom",
            "key.keyboard.f24",
            0,
            Context::Gui,
            false
        )
        .is_empty()
    );
    assert!(
        key_conflicts(
            &settings,
            "first",
            "zoom",
            "key.keyboard.f24",
            1,
            Context::InGame,
            false
        )
        .is_empty()
    );
    assert!(
        key_conflicts(
            &settings,
            "first",
            "zoom",
            "key.keyboard.unknown",
            0,
            Context::Universal,
            false
        )
        .is_empty()
    );
}

#[test]
fn each_options_renderer_emits_one_phase_pair_around_contents() {
    use crate::screen_draw::RenderPhase::{Background, Foreground};
    let atlas = atlas();
    let settings = Settings::default();
    for page in [
        Page::Main,
        Page::Video,
        Page::Language,
        Page::Graphics,
        Page::Controller,
        Page::ControllerRadial,
        Page::Extras,
        Page::Pvp,
        Page::ShaderOptions,
        Page::PackOptions,
        Page::Mods,
        Page::Packs,
        Page::SplitSetup,
        Page::SplitProfiles,
    ] {
        let mut ui = OptionsUi::default();
        ui.show(page);
        let mut batch = HudBatch::scratch([854, 480]);
        let mut calls = Vec::new();
        // A cancelled frame must release the hosted shell's prepared view too.
        ui.draw_background(&settings, NONE, &mut batch, &atlas);
        ui.discard_draw();
        batch = HudBatch::scratch([854, 480]);
        ui.draw_test_frame(
            &settings,
            NONE,
            &mut batch,
            &atlas,
            (-1.0, -1.0),
            &mut |phase, batch| calls.push((phase, batch.vertices.len())),
        );
        assert_eq!(
            calls.iter().map(|(phase, _)| *phase).collect::<Vec<_>>(),
            [Background, Foreground],
            "{page:?}",
        );
        assert!(calls[0].1 > 0, "{page:?}: background painted first");
        assert!(calls[1].1 > calls[0].1, "{page:?}: contents between phases");
        assert_eq!(calls[1].1, batch.vertices.len(), "{page:?}: no tooltip");
    }
}

#[test]
fn mod_key_capture_waits_for_a_chord_or_modifier_release() {
    use winit::keyboard::KeyCode as K;
    let atlas = atlas();
    let mut settings = Settings::default();
    settings.mods.installed.push(crate::mod_list::Installed {
        id: "sample".into(),
        title: "Sample".into(),
        description: String::new(),
        problem: None,
        dev: false,
        native: Some(crate::mod_list::NativePage {
            mappings: vec![crate::mod_list::KeyMapping {
                id: "zoom".into(),
                ..Default::default()
            }],
            ..Default::default()
        }),
    });
    let mut ui = OptionsUi::default();
    for (keys, modifiers, mouse, expected) in [
        (
            vec![K::ShiftLeft, K::KeyZ],
            1,
            false,
            "shift+key.keyboard.z",
        ),
        (
            vec![K::ControlLeft, K::AltLeft, K::KeyZ],
            6,
            false,
            "ctrl+alt+key.keyboard.z",
        ),
        (vec![K::ShiftLeft], 1, true, "shift+key.mouse.right"),
        (vec![K::ShiftLeft], 1, false, "key.keyboard.left.shift"),
    ] {
        ui.selected_key = Some(MOD_KEY);
        ui.selected_mod_key = Some((0, 0));
        ui.modifiers = modifiers;
        for key in &keys {
            ui.key(&mut settings, &atlas, *key, None);
        }
        if mouse {
            ui.bind_mouse(&mut settings, winit::event::MouseButton::Right);
        } else if keys.len() == 1 {
            ui.key_released(&mut settings, keys[0]);
        }
        assert_eq!(settings.mods.keys["sample"]["zoom"], expected);
        assert_eq!(ui.selected_key, None);
    }
}

#[test]
fn a_native_mods_key_shows_and_keeps_the_key_pressed() {
    // #3539: Zoom's key set to R showed another key.
    let atlas = atlas();
    let mut s = Settings::default();
    let mut ui = OptionsUi::default();
    let size = (480.0, 240.0);
    s.mods.installed.push(crate::mod_list::Installed {
        id: "zoom".into(),
        title: "Zoom 2.0.0".into(),
        description: String::new(),
        problem: None,
        dev: false,
        native: Some(crate::mod_list::NativePage {
            mappings: vec![crate::mod_list::KeyMapping {
                id: "zoom".into(),
                label: "key.zoom".into(),
                key: "key.keyboard.z".into(),
                ..Default::default()
            }],
            settings: Vec::new(),
        }),
    });
    ui.show(Page::KeyBinds);
    ui.scroll(&s, size, -10_000.0);
    let key_label = |ui: &mut OptionsUi, s: &Settings| {
        let (widgets, ..) = ui.layout(s, size.0, size.1);
        widgets.into_iter().find_map(|w| match w.kind {
            WKind::Button {
                label,
                act: Act::ModKey(0, 0),
                ..
            } => Some((label.plain(), w.x, w.y)),
            _ => None,
        })
    };
    let (label, x, y) = key_label(&mut ui, &s).expect("the key's row");
    let (_, top, bottom, _) = ui.layout(&s, size.0, size.1);
    assert!(y >= top && y + 20.0 <= bottom);
    assert_eq!(label, "Z");
    ui.click(
        &mut s,
        &atlas,
        x + 1.0,
        y + 1.0,
        size,
        [480, 240],
        false,
        false,
    );
    assert_eq!(ui.selected_key, Some(MOD_KEY));
    assert_eq!(
        ui.key(&mut s, &atlas, winit::keyboard::KeyCode::KeyR, Some("r")),
        vec![Event::Changed]
    );
    // 26.4 binds R by default (key.repeatRecipeOrTrade), so the binding
    // conflicts and Controls shows it bracketed, as vanilla does.
    assert_eq!(key_label(&mut ui, &s).unwrap().0, "[ R ]");
    let saved = crate::mod_list::ModList::parse(&s.mods.serialize());
    assert_eq!(saved.keys_of("zoom"), vec![("zoom", "key.keyboard.r")]);
}

#[test]
fn video_page_lists_vanilla_display_and_quality_options_in_order() {
    let mut ui = OptionsUi::default();
    ui.show(Page::Video);
    let rows = ui.list_rows(&Settings::default());
    let opts: Vec<Opt> = rows
        .iter()
        .flat_map(|r| match r {
            Row::Big(o) => vec![*o],
            Row::Pair(a, b) => std::iter::once(*a).chain(*b).collect(),
            _ => Vec::new(),
        })
        .collect();
    // VideoSettingsScreen.addOptions: the exclusive mode row, displayOptions, the preset,
    // qualityOptions, then the preferences.
    assert_eq!(
        opts[..9],
        [
            Opt::ExclusiveMode,
            Opt::MaxFps,
            Opt::Vsync,
            Opt::InactivityFps,
            Opt::GuiScale,
            Opt::Fullscreen,
            Opt::ExclusiveFullscreen,
            Opt::Gamma,
            Opt::GraphicsBackend,
        ]
    );
    let at = |o| opts.iter().position(|x| *x == o).unwrap();
    assert_eq!(at(Opt::ImprovedTransparency) + 1, at(Opt::TextureFiltering));
    assert_eq!(at(Opt::TextureFiltering) + 1, at(Opt::MaxAnisotropy));
    assert_eq!(at(Opt::MaxAnisotropy) + 1, at(Opt::WeatherRadius));
}

#[test]
fn exclusive_fullscreen_mode_picks_a_monitor_mode_or_the_current_one() {
    let mut s = Settings::default();
    // No monitor mode: the slider changes nothing.
    Opt::ExclusiveMode.set_slider(&mut s, 1.0);
    assert_eq!(s.file.fullscreen_resolution, None);
    s.video_modes = vec![mode(1280, 60.0), mode(1920, 144.0), mode(2560, 59.94)];
    assert_eq!(s.video_mode_index(), -1);
    // IntRange(-1, 2): the slider's thirds are -1, 0, 1, 2.
    Opt::ExclusiveMode.set_slider(&mut s, 2.0 / 3.0);
    assert_eq!(s.video_mode_index(), 1);
    assert_eq!(Opt::ExclusiveMode.slider_position(&s), Some(2.0 / 3.0));
    Opt::ExclusiveMode.set_slider(&mut s, 1.0);
    assert_eq!(s.video_mode_index(), 2);
    Opt::ExclusiveMode.set_slider(&mut s, 0.0);
    assert_eq!(s.file.fullscreen_resolution, None);
}

#[test]
fn pointer_cursor_leaves_a_clicked_option_while_its_focus_stays() {
    let atlas = atlas();
    let mut s = Settings::default();
    let mut ui = OptionsUi::default();
    ui.show(Page::Video);
    let size = (480.0, 480.0);
    let (widgets, top, bottom, _) = ui.layout(&s, size.0, size.1);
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
            ) && (!wd.list || wd.y >= top && wd.y + wd.h <= bottom)
        })
        .expect("visible cycle button");
    let over = (button.x + 1.0, button.y + 1.0);
    ui.click(
        &mut s,
        &atlas,
        over.0,
        over.1,
        size,
        [480, 480],
        false,
        false,
    );
    ui.release();
    assert!(
        ui.focus.is_some(),
        "the accepted click keeps vanilla's focus"
    );
    assert!(!ui.focus_from_keyboard);
    let _ = take_cursor();
    ui.draw_test_frame(
        &s,
        NONE,
        &mut HudBatch::new(
            [480, 480],
            crate::hud::GuiScale {
                requested: 0,
                unicode: false,
            },
        ),
        &atlas,
        over,
        &mut |_, _| {},
    );
    assert_eq!(take_cursor(), Cursor::PointingHand);
    ui.draw_test_frame(
        &s,
        NONE,
        &mut HudBatch::new(
            [480, 480],
            crate::hud::GuiScale {
                requested: 0,
                unicode: false,
            },
        ),
        &atlas,
        (-10.0, -10.0),
        &mut |_, _| {},
    );
    assert_eq!(take_cursor(), Cursor::Arrow, "focus is not mouse hover");
    assert!(
        ui.focus.is_some(),
        "moving the pointer does not clear focus"
    );
    ui.focus_from_keyboard = true;
    ui.draw_test_frame(
        &s,
        NONE,
        &mut HudBatch::new(
            [480, 480],
            crate::hud::GuiScale {
                requested: 0,
                unicode: false,
            },
        ),
        &atlas,
        (-10.0, -10.0),
        &mut |_, _| {},
    );
    assert_eq!(
        take_cursor(),
        Cursor::Arrow,
        "keyboard focus is not mouse hover either"
    );
}

#[test]
fn pointer_cursor_on_the_list_scrollbar_points_then_resizes_while_dragged() {
    let atlas = atlas();
    let s = Settings::default();
    let mut ui = OptionsUi::default();
    // A long list at a size where it scrolls (the same page and window the
    // wheel test above uses); the bar code is shared by every list page.
    ui.show(Page::KeyBinds);
    let frame = |ui: &mut OptionsUi, cursor: (f32, f32)| {
        let _ = take_cursor();
        ui.draw_test_frame(
            &s,
            NONE,
            &mut HudBatch::new(
                [1708, 960],
                crate::hud::GuiScale {
                    requested: 0,
                    unicode: false,
                },
            ),
            &atlas,
            cursor,
            &mut |_, _| {},
        );
        take_cursor()
    };
    // The first frame lays the page out at the batch's GUI size, which is
    // what `ui.size` then holds; the bar's x comes from that size, not the
    // window's pixels.
    let _ = frame(&mut ui, (-10.0, -10.0));
    let (w, h) = ui.size;
    let (_, top, bottom, content) = ui.layout(&s, w, h);
    assert!(
        ui::scrollbar_thumb(top, bottom, content, ui.scroll).is_some(),
        "the key binds list has more rows than the window"
    );
    // Just inside the bar's left edge, near its top.
    let over = (ui.scrollbar_x(w) + 1.0, top + 1.0);
    assert_eq!(frame(&mut ui, over), Cursor::PointingHand);
    // Pressing the bar holds it: the resize cursor, wherever the pointer is.
    ui.scrollbar_drag_y = Some(over.1);
    assert_eq!(frame(&mut ui, over), Cursor::ResizeNs);
    ui.scrollbar_drag_y = None;
    assert_eq!(frame(&mut ui, over), Cursor::PointingHand);
}

#[test]
fn pointer_cursor_leaves_a_disabled_option_without_focusing_it() {
    let atlas = atlas();
    let mut s = Settings::default();
    let mut ui = OptionsUi::default();
    ui.show(Page::KeyBinds);
    let size = (480.0, 480.0);
    let (widgets, top, bottom, _) = ui.layout(&s, size.0, size.1);
    let button = widgets
        .iter()
        .find(|wd| {
            matches!(wd.kind, WKind::Button { active: false, .. })
                && (!wd.list || wd.y >= top && wd.y + wd.h <= bottom)
        })
        .expect("visible disabled button");
    let over = (button.x + 1.0, button.y + 1.0);
    let _ = take_cursor();
    ui.draw_test_frame(
        &s,
        NONE,
        &mut HudBatch::new(
            [480, 480],
            crate::hud::GuiScale {
                requested: 0,
                unicode: false,
            },
        ),
        &atlas,
        over,
        &mut |_, _| {},
    );
    assert_eq!(take_cursor(), Cursor::NotAllowed);
    assert!(
        ui.click(
            &mut s,
            &atlas,
            over.0,
            over.1,
            size,
            [480, 480],
            false,
            false
        )
        .is_empty()
    );
    assert!(
        ui.focus.is_none(),
        "an inactive widget rejects the click before focus"
    );
    ui.draw_test_frame(
        &s,
        NONE,
        &mut HudBatch::new(
            [480, 480],
            crate::hud::GuiScale {
                requested: 0,
                unicode: false,
            },
        ),
        &atlas,
        (-10.0, -10.0),
        &mut |_, _| {},
    );
    assert_eq!(take_cursor(), Cursor::Arrow);
}

#[test]
fn a_clicked_extras_tooltip_leaves_with_the_pointer() {
    let atlas = atlas();
    let mut s = Settings::default();
    let mut ui = OptionsUi::default();
    ui.show(Page::Horizon);
    let (widgets, _, _, _) = ui.layout(&s, 480.0, 480.0);
    let extra = widgets
        .iter()
        .find(|w| {
            matches!(
                &w.kind,
                WKind::Button {
                    act: Act::Extra(item),
                    ..
                } if item.key_name().is_none()
            )
        })
        .unwrap();
    ui.click(
        &mut s,
        &atlas,
        extra.x + 1.0,
        extra.y + 1.0,
        (480.0, 480.0),
        [960, 540],
        false,
        false,
    );
    // The pointer is still on the clicked widget: it carries the
    // description (`setTooltip`, drawn while hovered).
    let mut on = HudBatch::scratch([480, 480]);
    ui.draw_test_frame(
        &s,
        NONE,
        &mut on,
        &atlas,
        (extra.x + extra.w / 2.0, extra.y + extra.h / 2.0),
        &mut |_, _| {},
    );
    // The pointer moved off: the description goes with it. A mouse
    // focus a click left behind (the look-up keeps the click's widget,
    // `focus_from_keyboard` false) does not keep the tooltip against
    // the widget, like vanilla's `MenuTooltipPositioner` does for a
    // keyboard focus.
    let mut off = HudBatch::scratch([480, 480]);
    ui.draw_test_frame(
        &s,
        NONE,
        &mut off,
        &atlas,
        (extra.x + extra.w + 40.0, extra.y + extra.h + 40.0),
        &mut |_, _| {},
    );
    assert!(
        off.vertices.len() < on.vertices.len(),
        "a click left {} tooltip vertices behind when the pointer left ({} vs {})",
        on.vertices.len() - off.vertices.len(),
        on.vertices.len(),
        off.vertices.len(),
    );
}

#[test]
fn extras_reaches_the_zoom_mod_that_replaced_the_extra() {
    let atlas = atlas();
    let mut s = Settings::default();
    let mut ui = OptionsUi::default();
    ui.show(Page::Extras);
    let english = || lang::Language::load(&[], "en_us");
    // Without the mod, Extras says where it is installed (a note, not a second way into
    // Options > Mods).
    let labels = lang::scoped(english(), || ui.extras.row_labels(&s)).0;
    assert!(
        labels.iter().any(|l| l == "Zoom: install from Mods"),
        "Extras has no hint for the Zoom mod: {labels:?}"
    );
    // Built in, Zoom's settings live on its page: Extras opens that page.
    s.mods.installed.push(crate::mod_list::Installed {
        id: "zoom".into(),
        title: "Zoom 2.0.0".into(),
        description: String::new(),
        problem: None,
        dev: false,
        native: Some(crate::mod_list::NativePage {
            mappings: Vec::new(),
            settings: vec![crate::mod_list::NativeSetting {
                key: "trails".into(),
                label: "Trails".into(),
                tooltip: None,
                value: crate::mod_list::NativeSettingValue::Toggle(true),
                category: None,
                show_when: None,
            }],
        }),
    });
    let labels = lang::scoped(english(), || ui.extras.row_labels(&s)).0;
    assert!(labels.iter().any(|l| l == "Settings"), "{labels:?}");
    // The mod's switch is beside it, so Extras keeps the Zoom setting it had.
    assert!(labels.iter().any(|l| l.starts_with("Zoom: ")), "{labels:?}");
    let size = (480.0, 480.0);
    let on = s.mods.is_on(0);
    let at = ui.extras.point_at(&s, size, ExtraRow::Zoom(0));
    assert_eq!(
        ui.click(&mut s, &atlas, at.0, at.1, size, [960, 960], false, false),
        vec![Event::ButtonClick, Event::Changed]
    );
    assert_ne!(s.mods.is_on(0), on);
    let at = ui.extras.point_at(&s, size, ExtraRow::ZoomSettings(0));
    assert_eq!(
        ui.click(&mut s, &atlas, at.0, at.1, size, [960, 960], false, false),
        vec![
            Event::ButtonClick,
            Event::ButtonClick,
            Event::NativeSettings(0)
        ]
    );
    assert_eq!(ui.page(), Page::NativeMod(0));
}

#[test]
fn exclusive_fullscreen_and_its_tooltips_follow_the_option() {
    let mut s = Settings::default();
    assert!(!s.file.bool("exclusiveFullscreen"));
    assert_eq!(
        Opt::ExclusiveFullscreen.tooltip_key(&s),
        "options.exclusiveFullscreen.off.tooltip"
    );
    Opt::ExclusiveFullscreen.cycle(&mut s, false, [854, 480]);
    assert!(s.file.bool("exclusiveFullscreen"));
    assert_eq!(
        Opt::ExclusiveFullscreen.tooltip_key(&s),
        "options.exclusiveFullscreen.on.tooltip"
    );
    // The mode row's own tooltip says it only matters with Exclusive Fullscreen.
    assert_eq!(
        Opt::ExclusiveMode.tooltip_key(&s),
        "options.fullscreen.exclusive.mode.tooltip"
    );
}

#[test]
fn the_graphics_api_option_cycles_default_opengl_vulkan_and_asks_for_a_restart() {
    use crate::graphics::GraphicsApi;
    let mut s = Settings::default();
    s.startup_api = s.horizon.api;
    let offered = GraphicsApi::choices();
    let mut seen = vec![s.horizon.api];
    for _ in 1..offered.len() {
        Opt::GraphicsBackend.cycle(&mut s, false, [854, 480]);
        seen.push(s.horizon.api);
    }
    // Dx12 is Horizon's own Graphics page's; this option has the three of vanilla.
    assert!(!seen.contains(&GraphicsApi::Dx12));
    assert_eq!(seen[0], GraphicsApi::Auto);
    if offered.len() == 3 {
        assert_eq!(seen[1..], [GraphicsApi::OpenGl, GraphicsApi::Vulkan]);
        assert_eq!(s.file.name("preferredGraphicsBackend"), "vulkan");
        Opt::GraphicsBackend.cycle(&mut s, false, [854, 480]);
        assert_eq!(s.horizon.api, GraphicsApi::Auto);
        assert_eq!(s.file.name("preferredGraphicsBackend"), "default");
    }
}

#[test]
fn texture_filtering_rows_exist_and_the_presets_set_them() {
    let mut s = Settings::default();
    for (preset, bit, filtering) in [("fast", 1, 0), ("fancy", 1, 1), ("fabulous", 2, 2)] {
        s.graphics_preset = preset.into();
        apply_preset(&mut s);
        assert_eq!(s.file.int("maxAnisotropyBit"), bit, "{preset}");
        assert_eq!(s.file.int("textureFiltering"), filtering, "{preset}");
    }
    assert!(Opt::TextureFiltering.available());
    assert!(Opt::MaxAnisotropy.available());
    // The anisotropy slider only works with Anisotropic filtering (VideoSettingsScreen.tick).
    let grey = |s: &Settings| {
        matches!(
            option_widget(s, Opt::MaxAnisotropy, 0.0, 0.0, 150.0).kind,
            WKind::Button { active: false, .. }
        )
    };
    s.file
        .set("textureFiltering", crate::options_file::V::Int(1));
    assert!(grey(&s));
    s.file
        .set("textureFiltering", crate::options_file::V::Int(2));
    assert!(!grey(&s));
}

/// `Options.percentValueLabel` widens the stored double: 0.7 and 0.9 are
/// whole percents in `f64` but truncate to 69/89 through an `f32`.
#[test]
fn percent_labels_widen_the_stored_double() {
    let mut s = Settings::default();
    for (key, stored, shown) in [
        ("panoramaScrollSpeed", 0.7, ": 70%"),
        ("glintSpeed", 0.9, ": 90%"),
        ("damageTiltStrength", 0.29, ": 28%"),
    ] {
        s.file.set(key, crate::options_file::V::Double(stored));
        let opt = match key {
            "panoramaScrollSpeed" => Opt::PanoramaSpeed,
            "glintSpeed" => Opt::GlintSpeed,
            _ => Opt::DamageTilt,
        };
        assert!(
            opt.label(&s).plain().ends_with(shown),
            "{key}={stored}: {}",
            opt.label(&s).plain()
        );
    }
}

#[test]
fn option_tooltip_keys_follow_value_dependent_descriptions() {
    let mut s = Settings::default();
    assert_eq!(
        Opt::InactivityFps.tooltip_key(&s),
        "options.inactivityFpsLimit.afk.tooltip"
    );
    s.inactivity_fps_limit = "minimized".into();
    assert_eq!(
        Opt::InactivityFps.tooltip_key(&s),
        "options.inactivityFpsLimit.minimized.tooltip"
    );
    for (value, name) in ["none", "byPlayer", "nearby"].iter().enumerate() {
        s.prioritize_chunk_updates = value as u8;
        assert_eq!(
            Opt::ChunkBuilder.tooltip_key(&s),
            format!("options.prioritizeChunkUpdates.{name}.tooltip")
        );
    }
    for (value, name) in ["never", "pauseMenu", "pauseMenuAndToast"]
        .iter()
        .enumerate()
    {
        s.file
            .set("musicToast", crate::options_file::V::Int(value as i32));
        assert_eq!(
            Opt::MusicToast.tooltip_key(&s),
            format!("options.musicToast.{name}.tooltip")
        );
    }
    for (value, name) in ["none", "limited", "all"].iter().enumerate() {
        s.file
            .set("sharePresence", crate::options_file::V::Int(value as i32));
        assert_eq!(
            Opt::SharePresence.tooltip_key(&s),
            format!("options.sharePresence.{name}.tooltip")
        );
    }
    assert_eq!(
        Opt::DirectionalAudio.tooltip_key(&s),
        "options.directionalAudio.off.tooltip"
    );
    s.file
        .set("directionalAudio", crate::options_file::V::Bool(true));
    assert_eq!(
        Opt::DirectionalAudio.tooltip_key(&s),
        "options.directionalAudio.on.tooltip"
    );
    for enabled in [false, true] {
        s.improved_transparency = enabled;
        assert_eq!(
            Opt::ImprovedTransparency.tooltip_key(&s),
            "options.improvedTransparency.oitWithCloudsInFog.tooltip",
            "{enabled}"
        );
        s.file
            .set("realmsNotifications", crate::options_file::V::Bool(enabled));
        assert_eq!(
            Opt::RealmsNotifications.tooltip_key(&s),
            "options.realmsNotifications.tooltip",
            "{enabled}"
        );
    }
    assert_eq!(
        Opt::MenuBlur.tooltip_key(&s),
        "options.accessibility.menu_background_blurriness.tooltip"
    );
}

#[test]
fn classic_video_search_keeps_only_headings_with_matching_options() {
    let mut ui = OptionsUi::default();
    ui.show(Page::Video);
    let settings = Settings::default();
    let headers = |rows: Vec<Row>| {
        rows.into_iter()
            .filter_map(|row| match row {
                Row::Header(key) => Some(key),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    let all_headers = vec![
        "options.video.display.header",
        "options.video.quality.header",
        "options.video.preferences.header",
    ];
    assert_eq!(headers(ui.list_rows(&settings)), all_headers);
    for (opt, header) in [
        (Opt::Fullscreen, all_headers[0]),
        (Opt::RenderDistance, all_headers[1]),
        (Opt::Preset, all_headers[1]),
        (Opt::Autosave, all_headers[2]),
    ] {
        ui.settings_search
            .set_value(&lang::get(opt.caption()).to_uppercase());
        let rows = ui.list_rows(&settings);
        assert_eq!(headers(ui.list_rows(&settings)), vec![header]);
        assert!(rows.iter().any(|row| match row {
            Row::Big(found) => *found == opt,
            Row::Pair(a, b) => *a == opt || *b == Some(opt),
            _ => false,
        }));
    }
    ui.settings_search.set_value("no matching video setting");
    let rows = ui.list_rows(&settings);
    assert!(headers(ui.list_rows(&settings)).is_empty());
    assert!(rows.is_empty(), "{}", rows.len());
    ui.settings_search.set_value("");
    assert_eq!(headers(ui.list_rows(&settings)), all_headers);
}

#[test]
fn classic_search_emits_each_matching_heading_once_in_section_order() {
    let mut ui = OptionsUi::default();
    ui.settings_search
        .set_value(&lang::get(Opt::Fullscreen.caption()));
    let rows = ui.filter_option_rows(vec![
        Row::Header("empty"),
        Row::Header("display"),
        Row::Pair(Opt::Fullscreen, Some(Opt::Fullscreen)),
        Row::Big(Opt::Fullscreen),
        Row::Header("quality"),
        Row::Big(Opt::Fullscreen),
        Row::Header("trailing empty"),
    ]);
    assert!(matches!(
        rows.as_slice(),
        [
            Row::Header("display"),
            Row::Pair(Opt::Fullscreen, Some(Opt::Fullscreen)),
            Row::Big(Opt::Fullscreen),
            Row::Header("quality"),
            Row::Big(Opt::Fullscreen),
        ]
    ));
}

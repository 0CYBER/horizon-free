use super::*;
use crate::bundled_text::bundled;
use crate::extras_ui::ExtraRow;
use crate::gfx::EffectiveOutput;
use crate::{
    mod_list::{NativeSetting, NativeSettingValue as V},
    widgets::{Cursor, take_cursor},
};
use winit::keyboard::KeyCode;

/// A renderer whose destination offers nothing and whose display reports nothing.
const NONE: EffectiveOutput = EffectiveOutput::NONE;

mod interaction;
mod mods_and_video;

use interaction::languages;

#[test]
fn a_mods_text_fields_take_typing_and_its_lists_add_and_remove_rows() {
    use winit::keyboard::KeyCode as K;
    let setting = |key: &str, value: V| NativeSetting {
        key: key.into(),
        label: key.into(),
        tooltip: None,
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
                setting(
                    "prefix",
                    V::Text {
                        value: "a".into(),
                        max_len: 3,
                    },
                ),
                setting(
                    "skip",
                    V::TextList {
                        values: Vec::new(),
                        max_len: 16,
                        most: 2,
                    },
                ),
            ],
            ..Default::default()
        }),
    });
    let atlas = crate::hud::test_atlas();
    let value = |s: &Settings, j: usize| {
        s.mods.installed[0].native.as_ref().unwrap().settings[j]
            .value
            .clone()
    };
    let entries = |s: &Settings| match value(s, 1) {
        V::TextList { values, .. } => values,
        other => panic!("{other:?}"),
    };
    let mut ui = OptionsUi::default();
    ui.show(Page::NativeMod(0));
    assert!(!ui.typing());

    ui.focus = Some(FocusId::Act(Act::NativeField(0, 0, 0)));
    assert!(ui.typing());
    let events = ui.key(&mut s, &atlas, K::KeyB, Some("b"));
    assert_eq!(events, [Event::NativeSetting(0, 0)]);
    ui.key(&mut s, &atlas, K::KeyC, Some("cd"));
    ui.key(&mut s, &atlas, K::Backspace, None);
    assert!(matches!(value(&s, 0), V::Text { value, .. } if value == "ab"));

    ui.focus = Some(FocusId::Act(Act::NativeAdd(0, 1)));
    let events = ui.key(&mut s, &atlas, K::Enter, None);
    assert!(events.contains(&Event::NativeSetting(0, 1)), "{events:?}");
    ui.type_text(&atlas, "stone");
    assert_eq!(ui.take_typed(&mut s), [Event::NativeSetting(0, 1)]);
    assert_eq!(entries(&s), ["stone"]);

    for _ in 0..2 {
        ui.focus = Some(FocusId::Act(Act::NativeAdd(0, 1)));
        ui.key(&mut s, &atlas, K::Enter, None);
    }
    assert_eq!(entries(&s), ["stone", ""], "the list stops at its most");

    ui.focus = Some(FocusId::Act(Act::NativeRemove(0, 1, 0)));
    ui.key(&mut s, &atlas, K::Enter, None);
    assert_eq!(entries(&s), [""]);

    // An arrow that reaches a field readies it for pasted and composed text.
    ui.focus = Some(FocusId::Act(Act::NativeAdd(0, 1)));
    ui.key(&mut s, &atlas, K::ArrowUp, None);
    assert!(ui.focused_field().is_some());
    assert!(ui.focused_box().is_some());

    // A character typing cannot enter stays through focus and a cursor key.
    let V::Text { value: held, .. } =
        &mut s.mods.installed[0].native.as_mut().unwrap().settings[0].value
    else {
        panic!("a text setting");
    };
    *held = "\u{a7}a".into();
    ui.focus = Some(FocusId::Act(Act::NativeField(0, 0, 0)));
    ui.key(&mut s, &atlas, K::ArrowLeft, None);
    assert!(matches!(value(&s, 0), V::Text { value, .. } if value == "\u{a7}a"));
}

#[test]
fn pack_options_leave_with_a_change_and_with_nothing_after_its_undo() {
    use crate::settings_shell::Screen as _;
    let mut s = Settings::default();
    let atlas = crate::hud::test_atlas();
    let mut ui = OptionsUi::default();
    let mut configs = horizon_polytone::pack::Configs::default();
    let birds = serde_json::json!({"default_value": true});
    configs.add_entry("p:birds".into(), &birds);
    ui.pack_configs.insert("pack".into(), configs);
    for undone in [false, true] {
        ui.open_pack_options("pack");
        assert!(ui.shell().is_some(), "Pack Options is on the shell");
        let birds = crate::pack_options_ui::Item::Entry(0);
        ui.pack_options.screen.press(&mut s, birds, false);
        if undone {
            let before = s.clone();
            ui.pack_options.screen.undo(&mut s, &before);
        }
        let events = ui.key(&mut s, &atlas, winit::keyboard::KeyCode::Escape, None);
        let sent = events
            .iter()
            .any(|e| matches!(e, Event::PackOptions { .. }));
        assert_eq!(sent, !undone, "undone: {undone}");
    }
}

/// The window allows the input method only while `typing` says a search
/// box has the focus (`Game::text_field_focused`), so a page without one
/// must not claim the keys: the movement and menu keys keep working there.
#[test]
fn only_a_focused_search_box_takes_text() {
    let mut ui = OptionsUi::default();
    assert!(!ui.typing(), "the main page has no text box");
    ui.show(Page::Language);
    assert!(ui.typing(), "the language list's search takes the keys");
    ui.show(Page::Video);
    assert!(!ui.typing(), "the settings search is not focused");
    ui.settings_search.focused = true;
    assert!(ui.typing(), "the settings search, once focused, does");
    ui.settings_search.focused = false;
    ui.show(Page::Packs);
    assert!(!ui.typing(), "the pack screen's search is not open yet");
}

/// The keyboard reaches the pack and mod searches as the window sends it: a key with the
/// text it types.
#[test]
fn the_pack_and_mod_searches_take_the_keyboard() {
    use winit::keyboard::KeyCode as K;
    let atlas = atlas();
    let mut s = Settings::default();
    let mut ui = OptionsUi::default();
    let size = (480.0, 320.0);
    ui.show(Page::Packs);
    ui.packs(&atlas, size);
    assert!(ui.typing(), "the pack search opens with the focus");
    let searched = |ui: &OptionsUi| match ui.page() {
        Page::Packs => ui.pack_screen.as_ref().unwrap().search.value.clone(),
        _ => ui.mods_screen.as_ref().unwrap().search.value.clone(),
    };
    for page in [Page::Packs, Page::Mods] {
        if page == Page::Mods {
            ui.show(page);
            ui.click(&mut s, &atlas, 60.0, 16.0, size, [480, 320], false, false);
            assert!(ui.typing());
        }
        for (key, text) in [(K::KeyF, "f"), (K::KeyA, "a"), (K::KeyR, "r")] {
            ui.key(&mut s, &atlas, key, Some(text));
        }
        assert_eq!(searched(&ui), "far");
        ui.key(&mut s, &atlas, K::Home, None);
        ui.key(&mut s, &atlas, K::Delete, None);
        ui.key(&mut s, &atlas, K::ArrowRight, None);
        ui.key(&mut s, &atlas, K::KeyI, Some("i"));
        assert_eq!(searched(&ui), "air");
        ui.key(&mut s, &atlas, K::End, None);
        ui.key(&mut s, &atlas, K::Space, Some(" "));
        ui.key(&mut s, &atlas, K::KeyX, Some("x"));
        assert_eq!(searched(&ui), "air x");
        ui.modifiers = EDIT_MODIFIER;
        ui.key(&mut s, &atlas, K::Backspace, None);
        assert_eq!(searched(&ui), "air ", "a word at a time with Ctrl");
        ui.key(&mut s, &atlas, K::KeyB, Some("b"));
        assert_eq!(searched(&ui), "air ", "Ctrl+B types nothing");
        // Polish AltGr+A, which Windows reports as Ctrl+Alt+A.
        ui.modifiers = crate::mod_list::ALT;
        if crate::clipboard::ALTGR_IS_CTRL_ALT {
            ui.modifiers |= EDIT_MODIFIER;
        }
        ui.key(&mut s, &atlas, K::KeyA, Some("ą"));
        ui.modifiers = 0;
        ui.key(&mut s, &atlas, K::KeyB, Some("b"));
        assert_eq!(searched(&ui), "air ąb", "AltGr+A types and selects nothing");
        ui.modifiers = crate::mod_list::SHIFT;
        ui.key(&mut s, &atlas, K::ArrowLeft, None);
        ui.modifiers = 0;
        ui.key(&mut s, &atlas, K::KeyX, Some("x"));
        assert_eq!(searched(&ui), "air ąx", "Shift+Left selects one letter");
    }
}

/// The page layout is made once per size and revision, not per frame,
/// draw, hit test or scroll that changed nothing it reads.
#[test]
fn the_page_layout_is_built_once_per_size_and_revision() {
    let mut s = Settings::default();
    let mut ui = OptionsUi::default();
    let size = (427.0, 240.0);
    let first = ui.built_layout(&s, size.0, size.1);
    assert_eq!(ui.layouts_built, 1);
    // Frames and hit tests read the built one.
    for _ in 0..3 {
        assert!(std::sync::Arc::ptr_eq(
            &first,
            &ui.built_layout(&s, size.0, size.1)
        ));
    }
    assert_eq!(ui.layouts_built, 1);
    // A click on empty space changed nothing the layout reads.
    let events = ui.click(&mut s, &atlas(), 2.0, 2.0, size, [854, 480], false, false);
    assert!(events.is_empty());
    assert_eq!(ui.layouts_built, 1);
    // A scroll is a revision: one rebuild, then quiet again.
    ui.scroll(&s, size, 1.0);
    ui.built_layout(&s, size.0, size.1);
    assert_eq!(ui.layouts_built, 2);
    ui.built_layout(&s, size.0, size.1);
    assert_eq!(ui.layouts_built, 2);
    // A page change is a revision too.
    ui.show(Page::Video);
    ui.built_layout(&s, size.0, size.1);
    assert_eq!(ui.layouts_built, 3);
    // A resize makes the layout once at the new size.
    ui.built_layout(&s, 854.0, 480.0);
    assert_eq!(ui.layouts_built, 4);
    ui.built_layout(&s, 854.0, 480.0);
    assert_eq!(ui.layouts_built, 4);
    // Search text changes the video page's rows.
    ui.settings_search.focused = true;
    ui.type_text(&atlas(), "abc");
    ui.built_layout(&s, 854.0, 480.0);
    assert_eq!(ui.layouts_built, 5);
}

/// Every operation that changes an input the page layout reads must show
/// in the cached layout: after each step it equals one built fresh from
/// the same state. Covers the wheel and a scrollbar drag, Tab and arrow
/// focus movement that scrolls the list, search typing, clipboard paste
/// and cut, a modifier-only key bind and the Agent page's status.
#[test]
fn the_cached_layout_follows_every_input() {
    use crate::clipboard::{EditShortcut, MemoryClipboard};
    use winit::keyboard::KeyCode as K;

    let atlas = atlas();
    let mut s = Settings::default();
    s.mods.installed.push(crate::mod_list::Installed {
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
    ui.open_at(false, Page::Main);
    ui.size = (427.0, 240.0);
    fn fresh(ui: &mut OptionsUi, s: &Settings, step: &str, stale: &mut Vec<String>) {
        let size = ui.size;
        let built = ui.built_layout(s, size.0, size.1);
        let now = ui.layout_now(s, size.0, size.1);
        if *built != now {
            stale.push(step.to_owned());
        }
    }
    let mut stale = Vec::new();

    fresh(&mut ui, &s, "open", &mut stale);
    ui.size = (854.0, 480.0);
    fresh(&mut ui, &s, "resize", &mut stale);

    // A long page: the wheel, a scrollbar drag, Tab and the arrows all
    // move the list under the drawing.
    ui.show(Page::KeyBinds);
    fresh(&mut ui, &s, "Key Binds", &mut stale);
    ui.wheel(&mut s, ui.size, (200.0, 200.0), [1708, 960], -3.0);
    fresh(&mut ui, &s, "wheel scroll", &mut stale);
    let sx = ui.scrollbar_x(ui.size.0);
    ui.scrollbar_drag_y = Some(100.0);
    ui.click(
        &mut s,
        &atlas,
        sx + 1.0,
        120.0,
        ui.size,
        [1708, 960],
        true,
        false,
    );
    fresh(&mut ui, &s, "scrollbar drag", &mut stale);
    for step in 0..60 {
        ui.key(&mut s, &atlas, K::Tab, None);
        fresh(&mut ui, &s, &format!("Tab {step}"), &mut stale);
    }
    for step in 0..40 {
        ui.key(&mut s, &atlas, K::ArrowDown, None);
        fresh(&mut ui, &s, &format!("arrow down {step}"), &mut stale);
    }

    // Search typing, then the clipboard shortcuts in the same box.
    ui.show(Page::Video);
    ui.settings_search.focused = true;
    for (step, c) in ["a", "b", "c"].iter().enumerate() {
        ui.key(&mut s, &atlas, K::KeyA, Some(c));
        fresh(&mut ui, &s, &format!("typing {step}"), &mut stale);
    }
    // A query that matches options: the rows change with the text.
    let mut clipboard = MemoryClipboard("render".into());
    ui.shortcut(&atlas, EditShortcut::SelectAll, &mut clipboard);
    fresh(&mut ui, &s, "select all", &mut stale);
    ui.shortcut(&atlas, EditShortcut::Paste, &mut clipboard);
    assert_eq!(
        ui.settings_search.value, "render",
        "the clipboard went into the box"
    );
    fresh(&mut ui, &s, "paste", &mut stale);
    ui.shortcut(&atlas, EditShortcut::SelectAll, &mut clipboard);
    ui.shortcut(&atlas, EditShortcut::Cut, &mut clipboard);
    assert!(ui.settings_search.value.is_empty());
    fresh(&mut ui, &s, "cut", &mut stale);

    ui.languages = languages();
    ui.show(Page::Language);
    fresh(&mut ui, &s, "language open", &mut stale);
    let (widgets, top, bottom, _) = ui.layout(&s, ui.size.0, ui.size.1);
    let row = widgets
        .iter()
        .find(|w| {
            matches!(
                &w.kind,
                WKind::LanguageRow {
                    selected: false,
                    ..
                }
            ) && w.y >= top
                && w.y + w.h <= bottom
        })
        .unwrap();
    let WKind::LanguageRow { code, .. } = &row.kind else {
        unreachable!()
    };
    let code = code.clone();
    ui.click(
        &mut s,
        &atlas,
        row.x + 1.0,
        row.y + 1.0,
        ui.size,
        [1708, 960],
        false,
        false,
    );
    fresh(&mut ui, &s, "language selection", &mut stale);
    assert!(ui.built_layout(&s, ui.size.0, ui.size.1).parts().0.iter().any(|w|
        matches!(&w.kind, WKind::LanguageRow { code: selected, selected: true, .. } if selected == &code)));

    // A modifier-only key bind takes the waiting selection away.
    ui.show(Page::KeyBinds);
    ui.selected_key = Some(MOD_KEY);
    ui.selected_mod_key = Some((0, 0));
    ui.pending_mod_key = Some(K::ShiftLeft);
    fresh(&mut ui, &s, "waiting for a mod key", &mut stale);
    ui.key_released(&mut s, K::ShiftLeft);
    fresh(&mut ui, &s, "modifier-only bind", &mut stale);

    // The Agent page's status and recording, as the game's poll sets them.
    ui.show(Page::Agent);
    fresh(&mut ui, &s, "agent page", &mut stale);
    ui.set_agent_status(vec!["Running.".into()], true);
    fresh(&mut ui, &s, "agent status", &mut stale);

    // The language page's search click moves the list back to the top.
    ui.show(Page::Language);
    ui.wheel(&mut s, ui.size, (200.0, 200.0), [1708, 960], -3.0);
    fresh(&mut ui, &s, "language wheel", &mut stale);
    let (x, y) = (ui.language_search.x, ui.language_search.y);
    ui.click(
        &mut s,
        &atlas,
        x + 5.0,
        y + 5.0,
        ui.size,
        [1708, 960],
        false,
        false,
    );
    fresh(&mut ui, &s, "language search click", &mut stale);

    assert!(
        stale.is_empty(),
        "the cached layout is stale after: {stale:?}"
    );
}

#[test]
fn accessibility_sliders_and_toggles_survive_options_round_trip() {
    let mut s = Settings::default();
    for opt in [
        Opt::FovEffects,
        Opt::DarknessPulsing,
        Opt::DamageTilt,
        Opt::PanoramaSpeed,
    ] {
        for position in [0.0, 0.5, 1.0] {
            opt.set_slider(&mut s, position);
            let loaded = Settings::parse(&s.serialize());
            assert_eq!(opt.slider_position(&loaded), Some(position));
            let expected = if matches!(opt, Opt::FovEffects | Opt::DarknessPulsing) {
                f64::from(position).powi(2)
            } else {
                f64::from(position)
            };
            assert_eq!(loaded.file.double(opt.file_key().unwrap()), expected);
        }
    }
    assert!(Opt::MonochromeLogo.available());
    for opt in [
        Opt::TextBackground,
        Opt::HideLightningFlashes,
        Opt::HideSplashTexts,
        Opt::AllowModScreenReplacement,
        Opt::MonochromeLogo,
    ] {
        let key = opt.file_key().unwrap();
        let before = s.file.bool(key);
        opt.cycle(&mut s, false, [854, 480]);
        assert_eq!(Settings::parse(&s.serialize()).file.bool(key), !before);
    }
    Opt::TextBackground.cycle(&mut s, false, [854, 480]);
    let chat_only = s.text_background(0.0);
    Opt::TextBackground.cycle(&mut s, false, [854, 480]);
    assert_ne!(s.text_background(0.0), chat_only);
}

#[test]
fn mouse_settings_match_java_26_3_option_order() {
    let mut ui = OptionsUi::default();
    ui.show(Page::Mouse);
    let mut options = Vec::new();
    for row in ui.list_rows(&Settings::default()) {
        if let Row::Pair(a, b) = row {
            options.push(a);
            if let Some(b) = b {
                options.push(b);
            }
        }
    }
    assert_eq!(
        options,
        vec![
            Opt::Sensitivity,
            Opt::WheelSensitivity,
            Opt::DiscreteScroll,
            Opt::InvertX,
            Opt::InvertY,
            Opt::AllowCursorChanges,
        ]
    );
}

#[test]
fn mouse_settings_round_trip_with_java_defaults() {
    let mut settings = Settings::default();
    assert!(!settings.invert_x);
    assert!(settings.allow_cursor_changes);
    Opt::InvertX.cycle(&mut settings, false, [854, 480]);
    Opt::AllowCursorChanges.cycle(&mut settings, false, [854, 480]);
    let loaded = Settings::parse(&settings.serialize());
    assert!(loaded.invert_x);
    assert!(!loaded.allow_cursor_changes);
    assert!(!loaded.file.bool("allowCursorChanges"));
}

#[test]
fn accessibility_has_all_options_and_disabled_placeholders() {
    let mut s = Settings::default();
    let mut ui = OptionsUi::default();
    ui.show(Page::Accessibility);
    let (widgets, _, _, _) = ui.layout(&s, 480.0, 1200.0);
    let options: Vec<_> = widgets
        .iter()
        .filter_map(|w| match w.kind {
            WKind::Button {
                act: Act::Cycle(opt),
                ..
            }
            | WKind::Slider { opt, .. } => Some(opt),
            _ => None,
        })
        .collect();
    assert_eq!(options, ACCESSIBILITY_OPTIONS);
    for &opt in ACCESSIBILITY_OPTIONS {
        let widget = widgets
            .iter()
            .find(|w| match w.kind {
                WKind::Button {
                    act: Act::Cycle(o), ..
                }
                | WKind::Slider { opt: o, .. } => o == opt,
                _ => false,
            })
            .expect("every accessibility option has a control");
        if !opt.available() {
            assert!(matches!(widget.kind, WKind::Button { active: false, .. }));
            let before = s.serialize();
            opt.cycle(&mut s, false, [854, 480]);
            opt.set_slider(&mut s, 0.0);
            assert_eq!(s.serialize(), before);
        }
    }
    assert!(widgets.iter().any(|w| matches!(
        w.kind,
        WKind::Button {
            act: Act::Push(Page::Controls),
            active: true,
            ..
        }
    )));
    // `AccessibilityOptionsScreen.addFooter`: the "Accessibility Help"
    // link button sits beside Done.
    assert!(widgets.iter().any(|w| matches!(
        w.kind,
        WKind::Button {
            act: Act::AccessibilityHelp,
            active: true,
            ..
        }
    )));
}

#[test]
fn the_narrator_option_cycles_its_four_statuses_and_announces_them() {
    use horizon_narrator::Status;
    let mut s = Settings::default();
    for want in [Status::All, Status::Chat, Status::System, Status::Off] {
        Opt::Narrator.cycle(&mut s, false, [854, 480]);
        assert_eq!(s.narrator(), want);
    }
    Opt::Narrator.cycle(&mut s, true, [854, 480]);
    assert_eq!(s.narrator(), Status::System);
    let mut ui = OptionsUi::default();
    assert_eq!(
        ui.cycle_option(&mut s, Opt::Narrator, false, [854, 480]),
        [Event::Changed, Event::Narrator]
    );
    assert_eq!(
        ui.cycle_option(&mut s, Opt::NarratorHotkey, false, [854, 480]),
        [Event::Changed]
    );
    assert!(!s.file.bool("narratorHotkey"));
}

#[test]
fn without_speech_the_narrator_button_is_inactive_and_not_available() {
    // Tests never open the narrator: text2speech's Narrator.EMPTY.
    let s = Settings::default();
    let widget = option_widget(&s, Opt::Narrator, 0.0, 0.0, 150.0);
    assert!(matches!(widget.kind, WKind::Button { active: false, .. }));
    assert_eq!(
        Opt::Narrator.value_text(&s).plain(),
        tr("options.narrator.notavailable").plain()
    );
    let hotkey = option_widget(&s, Opt::NarratorHotkey, 0.0, 0.0, 150.0);
    assert!(matches!(hotkey.kind, WKind::Button { active: true, .. }));
}

#[test]
fn chat_settings_show_the_narrator_where_vanilla_does() {
    let mut ui = OptionsUi::default();
    ui.show(Page::Chat);
    let options: Vec<Opt> = ui
        .list_rows(&Settings::default())
        .into_iter()
        .flat_map(|row| match row {
            Row::Big(opt) => vec![opt],
            Row::Pair(a, b) => std::iter::once(a).chain(b).collect(),
            _ => Vec::new(),
        })
        .collect();
    let at = options.iter().position(|o| *o == Opt::Narrator).unwrap();
    assert_eq!(options[at - 1], Opt::ChatHeightUnfocused);
    assert_eq!(options[at + 1], Opt::AutoSuggestions);
}

#[test]
fn controls_match_java_26_3_option_order() {
    let mut ui = OptionsUi::default();
    ui.show(Page::Controls);
    let options =
        ui.list_rows(&Settings::default())
            .into_iter()
            .fold(Vec::new(), |mut options, row| {
                match row {
                    Row::Big(opt) => options.push(opt),
                    Row::Pair(a, b) => {
                        options.push(a);
                        options.extend(b);
                    }
                    _ => {}
                }
                options
            });
    let mut expected = vanilla_control_options();
    // Horizon's macOS-only Shift-scroll fix (MC-266429) follows vanilla's
    // rows on macOS, off by default.
    if horizon_extras() && cfg!(target_os = "macos") {
        expected.push(Opt::MacosShiftHotbarScrollFix);
    }
    assert_eq!(options, expected);
}

#[test]
fn sprint_window_and_new_control_switches_round_trip() {
    let mut settings = Settings::default();
    set_slider(Opt::SprintWindow, &mut settings, 0.5);
    settings.operator_items_tab = true;
    settings.quit_shortcuts = false;
    settings.ctrl_click_emulates_right_click = true;
    settings.toggle_attack = true;
    settings.toggle_use = true;
    let loaded = Settings::parse(&settings.serialize());
    assert_eq!(loaded.sprint_window, 5);
    assert!(loaded.operator_items_tab);
    assert!(!loaded.quit_shortcuts);
    assert!(loaded.ctrl_click_emulates_right_click);
    assert!(loaded.toggle_attack && loaded.toggle_use);
}

#[test]
fn quit_shortcuts_option_can_be_switched() {
    assert!(Opt::QuitShortcuts.available());
    let s = Settings::default();
    assert_eq!(Opt::QuitShortcuts.caption(), "options.quitShortcuts");
    assert_eq!(
        Opt::QuitShortcuts.tooltip_key(&s),
        "options.quitShortcuts.tooltip"
    );
}

/// The gating is for genuinely unread keys only: every option a system
/// already consumes must stay clickable.
#[test]
fn read_options_are_not_greyed_out() {
    for opt in [
        Opt::ChunkFade,
        Opt::ImprovedTransparency,
        Opt::ChunkBuilder,
        Opt::ChatDelay,
        Opt::SaveChatDrafts,
        Opt::HideMatchedNames,
        Opt::MusicToast,
        Opt::CtrlClickEmulatesRightClick,
    ] {
        assert!(opt.available(), "{opt:?} is read and must be clickable");
    }
    for opt in [
        Opt::OnlySecureChat,
        Opt::RealmsNotifications,
        Opt::InGameNotification,
        Opt::SharePresence,
    ] {
        assert!(!opt.available(), "{opt:?} still has no reader");
    }
}

#[test]
fn chunk_builder_cycles_both_ways_and_keeps_its_mode_after_reload() {
    let mut settings = Settings::parse("graphicsPreset:\"fancy\"\nprioritizeChunkUpdates:0\n");
    for (back, mode) in [(false, 1), (false, 2), (false, 0), (true, 2)] {
        Opt::ChunkBuilder.cycle(&mut settings, back, [854, 480]);
        settings = Settings::parse(&settings.serialize());
        assert_eq!(settings.prioritize_chunk_updates, mode);
        assert_eq!(settings.graphics_preset, "custom");
    }
}

#[test]
fn macos_shift_hotbar_scroll_fix_option_can_be_switched() {
    // MC-266429: the hotbar wheel in play reads it, so it stays clickable.
    assert!(Opt::MacosShiftHotbarScrollFix.available());
    assert_eq!(
        Opt::MacosShiftHotbarScrollFix.caption(),
        "horizon.options.macos_shift_hotbar_scroll_fix"
    );
    let mut s = Settings::default();
    assert!(!s.extras.macos_shift_hotbar_scroll_fix);
    Opt::MacosShiftHotbarScrollFix.cycle(&mut s, false, [854, 480]);
    assert!(s.extras.macos_shift_hotbar_scroll_fix);
    assert!(crate::extras::Extras::parse(&s.extras.serialize()).macos_shift_hotbar_scroll_fix);
}

#[test]
fn operator_items_tab_option_can_be_switched() {
    // The creative screen reads it (CreativeModeInventoryScreen.hasPermissions).
    assert!(Opt::OperatorItemsTab.available());
    let mut s = Settings::default();
    assert!(!s.operator_items_tab);
    Opt::OperatorItemsTab.cycle(&mut s, false, [854, 480]);
    assert!(s.operator_items_tab);
}

#[test]
fn render_distance_slider_round_trips_through_extended_options_range() {
    let mut s = Settings::default();
    for (position, distance) in [(0.0, 2), (0.5, 65), (1.0, 128)] {
        set_slider(Opt::RenderDistance, &mut s, position);
        assert_eq!(s.render_distance, distance);
        let reloaded = Settings::parse(&s.serialize());
        assert_eq!(reloaded.render_distance, distance);
        assert_eq!(
            Opt::RenderDistance.slider_position(&reloaded),
            Some(position)
        );
    }
    let mut file = crate::options_file::OptionsFile::default();
    file.set_text("renderDistance", "128").unwrap();
    assert!(file.set_text("renderDistance", "129").is_err());
    assert!(file.set_text("renderDistance", "1").is_err());
    assert_eq!(file.int("renderDistance"), 128);
}
pub(super) use crate::hud::test_atlas as atlas;

/// Picking another pack keeps the last one's changed options before the next one's are
/// read, and leaving the shader screen applies them.
#[test]
fn the_shader_screen_saves_changed_options_before_reading_the_next_packs() {
    use crate::shader_pack_list::{Entry, Kind};
    let entry = |file: &str| Entry {
        file: file.into(),
        key: file.into(),
        title: file.into(),
        kind: Kind::Classic,
        options: Vec::new(),
        values: Vec::new(),
        pages: Vec::new(),
        traces: false,
    };
    let mut s = Settings {
        shader_packs: vec![entry("A.zip"), entry("B.zip")],
        ..Settings::default()
    };
    s.horizon.shader_pack = "A.zip".into();
    let mut options = crate::shader_options::ShaderOptions::new(
        "A.zip".into(),
        Default::default(),
        Default::default(),
        Default::default(),
        Default::default(),
    );
    options.changed = true;
    s.shader_options = Some(options);
    let mut ui = OptionsUi::default();
    ui.open(false);
    ui.push(Page::ShaderPacks);
    let size = (854.0, 480.0);
    let (x, y) = ui
        .shader
        .point_at(&s, size, crate::shader_ui::Item::Pack(1));
    let events = ui.click(&mut s, &atlas(), x, y, size, [1708, 960], false, false);
    assert!(matches!(
        events[..],
        [
            Event::ButtonClick,
            Event::ShaderOptions,
            Event::ShaderPack,
            Event::OpenShaderOptions
        ]
    ));
    assert_eq!(s.horizon.shader_pack, "B.zip");
    let events = ui.back(&mut s);
    assert!(matches!(events[0], Event::ShaderOptions));
}

#[test]
fn resource_reload_error_blocks_options_until_dismissed() {
    let atlas = atlas();
    let mut settings = Settings::default();
    let mut ui = OptionsUi {
        resource_error: Some("broken pack".into()),
        ..Default::default()
    };
    let stack = ui.stack.clone();
    assert!(
        ui.click(
            &mut settings,
            &atlas,
            10.0,
            10.0,
            (480.0, 270.0),
            [960, 540],
            false,
            false
        )
        .is_empty()
    );
    assert!(ui.resource_error.is_some());
    assert!(
        ui.key(&mut settings, &atlas, KeyCode::KeyW, None)
            .is_empty()
    );
    assert!(ui.resource_error.is_some());
    ui.key(&mut settings, &atlas, KeyCode::Escape, None);
    assert!(ui.resource_error.is_none());
    assert_eq!(ui.stack, stack);
    ui.resource_error = Some("broken pack".into());
    assert_eq!(
        ui.click(
            &mut settings,
            &atlas,
            240.0,
            250.0,
            (480.0, 270.0),
            [960, 540],
            false,
            false
        ),
        vec![Event::ButtonClick]
    );
    assert!(ui.resource_error.is_none());
}

/// The Extras page joins caption and value with the language's `options.generic_value`
/// (26.3's templates), not an English ": " (#6072).
#[test]
fn extras_captions_use_the_languages_separator() {
    struct Vanilla;
    impl lang::ResourceSource for Vanilla {
        fn read(&self, path: &str) -> Option<Vec<u8>> {
            let generic = match path {
                "assets/minecraft/lang/fr_fr.json" => "%s : %s",
                "assets/minecraft/lang/zh_cn.json" => "%s：%s",
                _ => return None,
            };
            serde_json::to_vec(&serde_json::json!({ "options.generic_value": generic })).ok()
        }
    }
    let s = Settings::default();
    let ui = OptionsUi::default();
    for (code, shown) in [("fr_fr", "Sans IA : Non"), ("zh_cn", "关闭 AI：关")] {
        let (label, _) = lang::scoped(lang::Language::load(&[&Vanilla], code), || {
            match ui.extra_button(&s, crate::extras::Item::NoAi).kind {
                WKind::Button { label, .. } => label.plain(),
                _ => String::new(),
            }
        });
        assert_eq!(label, shown, "{code}");
    }
}

/// The texts of an options page, as laid out in `code`'s language, and the keys it lacked.
fn page_texts(code: &str, pages: &[Page]) -> (Vec<String>, Vec<String>) {
    let s = Settings::default();
    lang::scoped(lang::Language::load(&[], code), || {
        let mut texts = Vec::new();
        for page in pages {
            let mut ui = OptionsUi::default();
            ui.show(*page);
            for w in ui.layout(&s, 480.0, 4000.0).0 {
                match w.kind {
                    WKind::Button { label: t, .. }
                    | WKind::Slider { label: t, .. }
                    | WKind::Text { text: t, .. }
                    | WKind::Header { text: t } => texts.push(t.plain()),
                    _ => {}
                }
            }
            if ui.controller_open() {
                texts.extend(ui.controller.row_names(&s));
            }
            if ui.page() == Page::Extras {
                texts.extend(ui.extras.row_labels(&s));
            }
        }
        texts
    })
}

/// Horizon's own options pages said "Splitscreen...", "Hide block-break particles" and
/// "Hotbar: Previous Slot" in every language (#1927).
#[test]
fn horizon_option_pages_follow_the_language() {
    let (texts, missed) = page_texts("de_de", &[Page::Horizon, Page::Extras, Page::PadBinds]);
    let de = |key| bundled("de_de", key);
    let label = |name, value| format!("{}: {}", de(name), de(value));
    for want in [
        de("horizon.pages.open.split_setup"),
        label("horizon.extras.chat_animation", "Off"),
        label("horizon.extras.chat_indicator", "On"),
        label("horizon.extras.ui_sound_reserve", "Off"),
        de("Hotbar: Previous Slot"),
        de("Hotbar: Next Slot"),
    ] {
        assert!(texts.contains(&want), "{want:?} not in {texts:?}");
    }
    // Every key these pages ask for is in the table; vanilla's own keys (`options.*`,
    // `key.*`: dotted ids without spaces) come from the prepared resources, which this
    // language does not have.
    let missed: Vec<_> = missed
        .into_iter()
        .filter(|k| k.starts_with("horizon.") || k.contains(' ') || !k.contains('.'))
        .collect();
    assert_eq!(missed, Vec::<String>::new());
    let (texts, _) = page_texts("pl_pl", &[Page::Extras, Page::PadBinds]);
    let pl = |key| bundled("pl_pl", key);
    for want in [
        format!("{}: {}", pl("horizon.extras.chat_animation"), pl("Off")),
        pl("Hotbar: Previous Slot"),
    ] {
        assert!(texts.contains(&want), "{want:?} not in {texts:?}");
    }
}

fn mode(width: i32, rate: f32) -> crate::window::VideoMode {
    crate::window::VideoMode {
        width,
        height: width * 9 / 16,
        red_bits: 8,
        green_bits: 8,
        blue_bits: 8,
        refresh_rate: rate,
    }
}

#[test]
#[ignore = "daily"]
fn the_new_video_options_read_as_vanilla_words_them() {
    use crate::graphics::GraphicsApi;
    let root = std::path::PathBuf::from(
        std::env::var_os("HORIZON_TEST_RESOURCES").expect("HORIZON_TEST_RESOURCES"),
    );
    lang::scoped(lang::Language::load(&[&root], "en_us"), || {
        let mut s = Settings::default();
        assert_eq!(Opt::ExclusiveMode.label(&s).plain(), "Setting Unavailable");
        s.video_modes = vec![mode(1280, 60.0), mode(1920, 144.0), mode(2560, 59.94)];
        assert_eq!(
            Opt::ExclusiveMode.label(&s).plain(),
            "Exclusive Fullscreen Mode: Current"
        );
        Opt::ExclusiveMode.set_slider(&mut s, 2.0 / 3.0);
        assert_eq!(
            Opt::ExclusiveMode.label(&s).plain(),
            "Exclusive Fullscreen Mode: 1920x1080@144 (24-bit)"
        );
        Opt::ExclusiveMode.set_slider(&mut s, 1.0);
        assert_eq!(
            Opt::ExclusiveMode.label(&s).plain(),
            "Exclusive Fullscreen Mode: 2560x1440@59.94 (24-bit)"
        );
        s.horizon.api = GraphicsApi::Vulkan;
        assert_eq!(
            Opt::GraphicsBackend.label(&s).plain(),
            "Graphics API: Prefer Vulkan"
        );
        assert!(
            graphics_api_tooltip(&s)
                .plain()
                .starts_with("Requires a game restart to take effect.\n\n")
        );
        s.startup_api = GraphicsApi::Vulkan;
        assert!(
            graphics_api_tooltip(&s)
                .plain()
                .starts_with("Which graphics API")
        );
        s.file
            .set("maxAnisotropyBit", crate::options_file::V::Int(2));
        s.file
            .set("textureFiltering", crate::options_file::V::Int(2));
        assert_eq!(
            Opt::MaxAnisotropy.label(&s).plain(),
            "Anisotropic Filtering: 4x"
        );
        assert_eq!(
            Opt::TextureFiltering.label(&s).plain(),
            "Texture Filtering: Anisotropic"
        );
    });
}

#[test]
#[ignore = "daily"]
fn classic_hover_draws_the_selected_options_wrapped_tooltip() {
    let root = std::path::PathBuf::from(
        std::env::var_os("HORIZON_TEST_RESOURCES").expect("HORIZON_TEST_RESOURCES"),
    );
    lang::scoped(lang::Language::load(&[&root], "en_us"), || {
        let atlas = atlas();
        let mut s = Settings::default();
        let mut ui = OptionsUi::default();
        ui.show(Page::Video);
        for mode in ["afk", "minimized"] {
            s.inactivity_fps_limit = mode.into();
            let (widgets, _, _, _) = ui.layout(&s, 480.0, 480.0);
            let option = widgets
                .iter()
                .find(|w| {
                    matches!(
                        w.kind,
                        WKind::Button {
                            act: Act::Cycle(Opt::InactivityFps),
                            ..
                        }
                    )
                })
                .unwrap();
            let cursor = (option.x + 1.0, option.y + 1.0);
            let mut actual = HudBatch::scratch([480, 480]);
            let mut foreground_end = None;
            ui.draw_test_frame(
                &s,
                NONE,
                &mut actual,
                &atlas,
                cursor,
                &mut |phase, batch| {
                    if phase == crate::screen_draw::RenderPhase::Foreground {
                        foreground_end = Some(batch.vertices.len());
                    }
                },
            );
            let key = format!("options.inactivityFpsLimit.{mode}.tooltip");
            assert!(lang::has(&key));
            let mut expected = HudBatch::scratch([480, 480]);
            ui::tooltip(
                &mut expected,
                &atlas,
                &atlas.font.split(&tr(&key), 170.0),
                cursor,
            );
            assert!(!expected.vertices.is_empty());
            assert_eq!(
                foreground_end,
                Some(actual.vertices.len() - expected.vertices.len()),
                "foreground precedes the tooltip",
            );
            let tail = &actual.vertices[actual.vertices.len() - expected.vertices.len()..];
            assert_eq!(
                bytemuck::cast_slice::<_, u8>(tail),
                bytemuck::cast_slice::<_, u8>(&expected.vertices)
            );
        }
    });
}

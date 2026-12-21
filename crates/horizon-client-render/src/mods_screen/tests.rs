use super::*;
use crate::mod_list::{Installed, ModInfo, NativePage};

#[test]
fn built_in_links_come_from_the_product_and_keep_the_first_registration() {
    let mods = ModList::default();
    let plain = ModsScreen::with_links(427, 240, false, &mods, &[]);
    assert!(
        plain
            .entries
            .iter()
            .all(|entry| { entry.homepage.is_none() && entry.issues.is_none() })
    );
    assert_eq!(
        plain.entries[0].license_url.as_deref(),
        Some("https://aka.ms/MinecraftEULA")
    );
    let first = Links {
        id: "horizon",
        license: Some("https://example.org/LICENSE"),
        homepage: Some("https://example.org"),
        issues: Some("https://example.org/issues"),
    };
    let second = Links {
        homepage: Some("https://other.example.org"),
        ..first
    };
    let product = ModsScreen::with_links(427, 240, false, &mods, &[&first, &second]);
    let entry = &product.entries[1];
    assert_eq!(entry.license_url.as_deref(), first.license);
    assert_eq!(entry.homepage.as_deref(), first.homepage);
    assert_eq!(entry.issues.as_deref(), first.issues);
}

fn atlas() -> HudAtlas {
    HudAtlas::build(&horizon_assets::resource_source::ResourceSource::directory(
        std::path::PathBuf::from("/nonexistent/horizon-test-assets"),
    ))
    .unwrap()
}
fn installed(id: &str, name: &str, native: Option<NativePage>) -> (Installed, ModInfo) {
    (
        Installed {
            id: id.into(),
            title: format!("{name} 1.0"),
            description: format!("{name} does things."),
            problem: None,
            dev: false,
            native,
        },
        ModInfo {
            name: name.into(),
            version: "1.0".into(),
            authors: vec!["Alex".into(), "Sam".into()],
            homepage: Some("https://example.org/zoom".into()),
            ..ModInfo::default()
        },
    )
}
fn mods(list: &[(Installed, ModInfo)]) -> ModList {
    let mut mods = ModList::default();
    for (row, info) in list {
        mods.installed.push(row.clone());
        mods.info.insert(row.id.clone(), info.clone());
    }
    mods
}
fn names(screen: &ModsScreen) -> Vec<&str> {
    screen
        .shown
        .iter()
        .map(|&i| screen.entries[i].name.as_str())
        .collect()
}
fn centre(r: [i32; 4]) -> (f64, f64) {
    (f64::from(r[0] + r[2] / 2), f64::from(r[1] + r[3] / 2))
}

#[test]
fn the_list_has_the_built_in_entries_and_follows_the_search_and_the_sort() {
    let atlas = atlas();
    let m = Measure(&atlas.font);
    let mut screen = ModsScreen::new(427, 240, false, &mods(&[installed("zoom", "Zoom", None)]));
    assert_eq!(names(&screen), ["Horizon", "Minecraft", "Zoom"]);
    // The sort button reverses the order.
    let (action, sound) =
        screen.click(&m, centre(screen.geo().sort).0, centre(screen.geo().sort).1);
    assert_eq!((action, sound), (Action::None, true));
    assert_eq!(names(&screen), ["Zoom", "Minecraft", "Horizon"]);
    // The search keeps the names that contain it, in any case.
    let (x, y) = centre(screen.geo().search);
    screen.click(&m, x, y);
    assert!(screen.search_focused());
    screen.type_text(&m, "OOM");
    assert_eq!(names(&screen), ["Zoom"]);
    // A lone match is selected; a click elsewhere takes the focus off the box.
    assert_eq!(screen.current().map(|e| e.id.as_str()), Some("zoom"));
    let (x, y) = centre(screen.geo().panel);
    screen.click(&m, x, y);
    assert!(!screen.search_focused());
    screen.search.focused = true;
    for _ in 0..3 {
        screen.erase(&m, 1);
    }
    // Everything is listed again and the selection stays.
    assert_eq!(names(&screen).len(), 3);
    assert_eq!(screen.current().map(|e| e.id.as_str()), Some("zoom"));
    // A search that drops the selected mod leaves nothing selected.
    screen.type_text(&m, "x");
    assert!(names(&screen).is_empty());
    assert!(screen.current().is_none());
}

#[test]
fn the_mod_list_and_its_panel_fit_and_keep_separate_hit_targets() {
    let atlas = atlas();
    let m = Measure(&atlas.font);
    let page = NativePage {
        settings: vec![crate::mod_list::NativeSetting {
            key: "open".into(),
            label: "Open".into(),
            tooltip: None,
            value: crate::mod_list::NativeSettingValue::Toggle(true),
            category: None,
            show_when: None,
        }],
        ..NativePage::default()
    };
    let (installed, mut info) = installed("zoom", "Zoom", Some(page));
    info.issues = Some("https://example.org/issues".into());
    let mods = mods(&[(installed, info)]);
    let [unicode_width, unicode_height] = crate::window::GuiSize::new([320, 240], 1, true)
        .size
        .map(|pixels| pixels as i32);
    for (width, height, frame_width) in [
        (unicode_width, unicode_height, 80),
        (320, 240, 170),
        (427, 240, 254),
        (640, 360, 254),
    ] {
        let mut screen = ModsScreen::new(width, height, true, &mods);
        let g = screen.geo();
        let [lx, ly, lw, lh] = g.list;
        let fits = |[x, y, w, h]: [i32; 4]| {
            w > 0 && h > 0 && x >= 0 && x + w <= width && y >= 0 && y + h <= height
        };
        assert!(fits(g.search) && fits(g.sort) && fits(g.list));
        let row = screen
            .shown
            .iter()
            .position(|&i| screen.entries[i].id == "zoom")
            .unwrap();
        let row_top = ly + 2 + row as i32 * ROW_H;
        if row_top + ROW_H > ly + lh {
            screen.scroll(f64::from(lx + 20), f64::from(ly + 1), -10.0);
        }
        let row_y = row_top - screen.list.amount as i32;
        screen.click(&m, f64::from(lx + 20), f64::from(row_y + ROW_H / 2));
        let draws = screen.draw(&m, (0, 0), 0, 0);
        let backgrounds: Vec<_> = draws
            .iter()
            .filter_map(|draw| match draw {
                Draw::Blit {
                    texture,
                    x,
                    y,
                    w,
                    h,
                    ..
                } if texture == "textures/gui/inworld_menu_list_background.png" => {
                    Some([*x, *y, *w, *h])
                }
                _ => None,
            })
            .collect();
        let [frame, list] = backgrounds.as_slice() else {
            panic!("expected two column backgrounds")
        };
        assert_eq!(*list, g.list);
        assert!(
            lx + lw <= frame[0],
            "{width}x{height}: list ends at {}, panel starts at {}",
            lx + lw,
            frame[0]
        );
        assert_eq!(frame[2], frame_width);
        assert!(fits(*frame), "{width}x{height}: panel exceeds viewport");
        assert!(
            draws.iter().any(|draw| matches!(draw,
                Draw::Fill {y0, x1, y1, color: -1, ..}
                    if *y0 == row_y && *y1 == row_y + ROW_H && *x1 <= frame[0]
            )),
            "{width}x{height}: the selected row should have a visible outline"
        );

        let expected = [
            Action::Link("https://example.org/zoom".into()),
            Action::Link("https://example.org/issues".into()),
            Action::Config(0),
            Action::OpenFolder,
            Action::Back,
        ];
        for (bounds, action) in g.buttons.into_iter().chain(g.footer).zip(expected) {
            assert!(
                fits(bounds),
                "{width}x{height}: button {bounds:?} exceeds viewport"
            );
            let [x, y, w, h] = bounds;
            assert!(draws.iter().any(
                |draw| matches!(draw, Draw::Sprite { sprite, x: bx, y: by, w: bw, h: bh, .. }
                    if sprite == "widget/button" && (*bx, *by, *bw, *bh) == (x, y, w, h)
                )
            ));
            assert_eq!(
                screen.click(&m, f64::from(x) + 0.5, f64::from(y + h / 2)),
                (action, true),
                "{width}x{height}: action should work just inside the left edge",
            );
        }
    }
}

#[test]
fn the_panel_buttons_follow_the_selected_mod() {
    let atlas = atlas();
    let m = Measure(&atlas.font);
    let page = NativePage {
        settings: vec![crate::mod_list::NativeSetting {
            key: "open".into(),
            label: "Open".into(),
            tooltip: None,
            value: crate::mod_list::NativeSettingValue::Toggle(true),
            category: None,
            show_when: None,
        }],
        ..NativePage::default()
    };
    let list = mods(&[
        installed("zoom", "Zoom", Some(page)),
        installed("plain", "Plain", None),
    ]);
    let links = Links {
        id: "minecraft",
        license: None,
        homepage: Some("https://minecraft.net"),
        issues: Some("https://bugs.mojang.com"),
    };
    let mut screen = ModsScreen::with_links(427, 240, false, &list, &[&links]);
    let click_row = |screen: &mut ModsScreen, name: &str| {
        let g = screen.geo();
        let at = screen
            .shown
            .iter()
            .position(|&i| screen.entries[i].name == name)
            .unwrap();
        let y = g.list[1] + 2 + at as i32 * ROW_H + ROW_H / 2;
        screen.click(&m, f64::from(g.list[0] + 20), f64::from(y))
    };
    let press = |screen: &mut ModsScreen, button: usize| {
        let (x, y) = centre(screen.geo().buttons[button]);
        screen.click(&m, x, y)
    };
    // Nothing selected: no button does anything.
    assert_eq!(press(&mut screen, 0), (Action::None, false));
    assert_eq!(click_row(&mut screen, "Zoom"), (Action::None, false));
    assert_eq!(
        press(&mut screen, 0),
        (Action::Link("https://example.org/zoom".into()), true)
    );
    // No issues link; Config opens the native mod's page, by its place in the installed list.
    assert_eq!(press(&mut screen, 1), (Action::None, false));
    assert_eq!(press(&mut screen, 2), (Action::Config(0), true));
    click_row(&mut screen, "Plain");
    assert_eq!(press(&mut screen, 2), (Action::None, false));
    // Minecraft's links are its own.
    click_row(&mut screen, "Minecraft");
    assert_eq!(
        press(&mut screen, 1),
        (Action::Link("https://bugs.mojang.com".into()), true)
    );
}

#[test]
fn the_footer_asks_for_the_folder_and_the_way_back() {
    let atlas = atlas();
    let m = Measure(&atlas.font);
    let mut screen = ModsScreen::new(427, 240, false, &ModList::default());
    let actions: Vec<_> = screen
        .geo()
        .footer
        .into_iter()
        .map(|r| {
            let (x, y) = centre(r);
            screen.click(&m, x, y)
        })
        .collect();
    assert_eq!(actions, [(Action::OpenFolder, true), (Action::Back, true)]);
}

/// Literal rectangles, not `geo()` read back: two 150 px buttons 4 px apart, centred, 11 px
/// below the footer separator's row (`height - 38`); narrow screens shrink both equally.
#[test]
fn the_footer_buttons_sit_at_fixed_rectangles() {
    let footer = |w, h| {
        ModsScreen::new(w, h, false, &ModList::default())
            .geo()
            .footer
    };
    assert_eq!(footer(427, 240), [[61, 213, 150, 20], [215, 213, 150, 20]]);
    // Too narrow for 150 px: (240 - 4) / 2 = 118 each, flush to the edges.
    assert_eq!(footer(240, 180), [[0, 153, 118, 20], [122, 153, 118, 20]]);
}

#[test]
fn a_click_on_the_id_or_the_version_copies_it() {
    let atlas = atlas();
    let m = Measure(&atlas.font);
    let mut screen = ModsScreen::new(427, 240, false, &mods(&[installed("zoom", "Zoom", None)]));
    let mut copied = Vec::new();
    screen.select(screen.entries.iter().position(|e| e.id == "zoom").unwrap());
    let g = screen.geo();
    let e = screen.current().unwrap().clone();
    let (items, ..) = screen.panel_items(&m, &e);
    for placed in &items {
        if let Kind::Subtitle(pieces) = &placed.kind {
            for piece in pieces {
                let at = [g.panel[0] + piece.x, g.panel[1] + placed.y, piece.w, 9];
                let (x, y) = centre(at);
                copied.push(screen.click(&m, x, y).0);
            }
        }
    }
    assert_eq!(
        copied,
        [Action::Copy("zoom".into()), Action::Copy("1.0".into())]
    );
}

#[test]
fn the_arrow_keys_walk_the_list_and_scroll_it() {
    let list: Vec<_> = (0..20)
        .map(|i| installed(&format!("m{i:02}"), &format!("Mod {i:02}"), None))
        .collect();
    let mut screen = ModsScreen::new(427, 240, false, &mods(&list));
    screen.step(1);
    assert_eq!(screen.current().map(|e| e.name.as_str()), Some("Horizon"));
    for _ in 0..21 {
        screen.step(1);
    }
    assert_eq!(screen.current().map(|e| e.name.as_str()), Some("Mod 19"));
    assert!(screen.list.amount > 0.0);
    screen.step(1);
    assert_eq!(screen.current().map(|e| e.name.as_str()), Some("Mod 19"));
    screen.step(-30);
    assert_eq!(screen.current().map(|e| e.name.as_str()), Some("Horizon"));
    assert_eq!(screen.list.amount, 0.0);
}

/// The rows a frame registered for a controller's focus: what each says and where it is.
fn drawn_rows(screen: &ModsScreen, m: &Measure, frame: u64) -> Vec<(String, [f32; 4])> {
    screen.draw(m, (0, 0), 0, 0);
    crate::widgets::end_frame(frame);
    let rows: Vec<_> = crate::widgets::last_labelled()
        .into_iter()
        .filter(|w| w.kind == crate::widgets::Kind::Row)
        .map(|w| (w.label, [w.x, w.y, w.w, w.h]))
        .collect();
    // Each is a target as well as a name.
    let targets = crate::widgets::last_targets();
    for (name, rect) in &rows {
        let kind = crate::widgets::Kind::Row;
        let target = crate::widgets::Target { rect: *rect, kind };
        assert!(targets.contains(&target), "{name}");
    }
    rows
}
fn row_names(rows: &[(String, [f32; 4])]) -> Vec<&str> {
    rows.iter().map(|(name, _)| name.as_str()).collect()
}

#[test]
fn a_controller_focuses_the_rows_in_view_and_the_focus_selects_one() {
    let atlas = atlas();
    let m = Measure(&atlas.font);
    let list: Vec<_> = (0..20)
        .map(|i| installed(&format!("m{i:02}"), &format!("Mod {i:02}"), None))
        .collect();
    let mut screen = ModsScreen::new(427, 240, false, &mods(&list));
    // Six 28 px rows have their middle in the 169 px the list shows at this size.
    let rows = drawn_rows(&screen, &m, 1);
    let first_six = [
        "Horizon",
        "Minecraft",
        "Mod 00",
        "Mod 01",
        "Mod 02",
        "Mod 03",
    ];
    assert_eq!(row_names(&rows), first_six);
    // A step off them scrolls the list first: it can go down, not up.
    let areas = crate::widgets::last_scroll_areas();
    assert_eq!(areas.len(), 1);
    assert!(areas[0].down && !areas[0].up);
    assert!(rows.iter().all(|(_, rect)| areas[0].holds(rect)));

    // Nothing is selected until the focus lands on a row, which selects that mod.
    assert!(screen.current().is_none());
    let [x, y, w, h] = rows[2].1;
    let middle = (f64::from(x + w / 2.0), f64::from(y + h / 2.0));
    assert!(screen.focus_row(middle.0, middle.1, 0.0));
    assert_eq!(screen.current().map(|e| e.name.as_str()), Some("Mod 00"));
    assert!(screen.list_focused && !screen.search_focused());
    // The search box above the list is no row.
    let search = centre(screen.geo().search);
    assert!(!screen.focus_row(search.0, search.1, 0.0));
    assert_eq!(screen.current().map(|e| e.name.as_str()), Some("Mod 00"));

    // Scrolled two rows and a half on, the six in view start at the third, half hidden, and
    // each is found where it is drawn.
    screen.scroll(middle.0, middle.1, -f64::from(ROW_H) * 2.5 / WHEEL_STEP);
    let rows = drawn_rows(&screen, &m, 2);
    assert_eq!(rows.first().map(|(name, _)| name.as_str()), Some("Mod 00"));
    assert_eq!(rows.len(), 6);
    let [x, y, w, h] = rows[0].1;
    let drawn = screen.list.amount;
    assert!(screen.focus_row((x + w / 2.0).into(), (y + h / 2.0).into(), drawn));
    assert_eq!(screen.current().map(|e| e.name.as_str()), Some("Mod 00"));
    let [x, y, w, h] = rows[5].1;
    let at = (f64::from(x + w / 2.0), f64::from(y + h / 2.0));
    assert!(screen.focus_row(at.0, at.1, drawn));
    assert_eq!(screen.current().map(|e| e.name.as_str()), Some("Mod 05"));
    // A scroll not drawn yet doesn't change which mod the drawn row is.
    screen.scroll(at.0, at.1, -f64::from(ROW_H) * 2.0 / WHEEL_STEP);
    assert!(screen.focus_row(at.0, at.1, drawn));
    assert_eq!(screen.current().map(|e| e.name.as_str()), Some("Mod 05"));
    assert!(crate::widgets::last_scroll_areas()[0].up);
}

#[test]
fn a_list_that_fits_registers_its_rows_and_nothing_to_scroll() {
    let atlas = atlas();
    let m = Measure(&atlas.font);
    let screen = ModsScreen::new(427, 240, false, &ModList::default());
    let rows = drawn_rows(&screen, &m, 1);
    assert_eq!(row_names(&rows), ["Horizon", "Minecraft"]);
    assert!(crate::widgets::last_scroll_areas().is_empty());
}

#[test]
fn the_stick_scrolls_the_list_or_the_panel_of_the_focused_column() {
    let list: Vec<_> = (0..20)
        .map(|i| installed(&format!("m{i:02}"), &format!("Mod {i:02}"), None))
        .collect();
    let mut screen = ModsScreen::new(427, 240, false, &mods(&list));
    let g = screen.geo();
    let at = |r: [i32; 4]| {
        let (x, y) = centre(r);
        (x as f32, y as f32)
    };
    let inside = |r: [i32; 4], (x, y): (f32, f32)| hit(r, x.into(), y.into());
    // Over the list or the panel, the pointer stays where it is.
    assert_eq!(screen.stick_scroll_point(at(g.list)), at(g.list));
    assert_eq!(screen.stick_scroll_point(at(g.panel)), at(g.panel));
    // From the search box and the sort button, the list; from the panel's buttons, the panel.
    assert!(inside(g.list, screen.stick_scroll_point(at(g.search))));
    assert!(inside(g.list, screen.stick_scroll_point(at(g.sort))));
    for button in g.buttons {
        assert!(inside(g.panel, screen.stick_scroll_point(at(button))));
    }
    // So the wheel sent there scrolls the list, which the search box's own place does not.
    let (x, y) = at(g.search);
    screen.scroll(x.into(), y.into(), -1.0);
    assert_eq!(screen.list.amount, 0.0);
    let (x, y) = screen.stick_scroll_point(at(g.search));
    screen.scroll(x.into(), y.into(), -1.0);
    assert_eq!(screen.list.amount, WHEEL_STEP);
}

#[test]
fn a_stopped_or_unlisted_mod_says_so_in_its_panel() {
    let (mut broken, info) = installed("broken", "Broken", None);
    broken.problem = Some("Not loaded: boom".into());
    let screen = ModsScreen::new(427, 240, false, &mods(&[(broken, info)]));
    let note = screen
        .entries
        .iter()
        .find(|e| e.id == "broken")
        .and_then(|e| e.status.as_ref())
        .map(Text::plain);
    assert_eq!(note.as_deref(), Some("Not loaded: boom"));
    // Without a problem, a mod that is not on says that instead.
    let (idle, info) = installed("idle", "Idle", None);
    let screen = ModsScreen::new(427, 240, false, &mods(&[(idle, info)]));
    let idle = screen.entries.iter().find(|e| e.id == "idle").unwrap();
    assert!(idle.status.is_some());
}

#[test]
fn a_loading_warning_shows_in_the_players_language_without_failing_the_row() {
    let (mut row, mut info) = installed("warns", "Warns", None);
    row.dev = true;
    info.warnings = vec![("test.warn.optional".into(), vec!["jei".into()])];
    let note = |language| {
        crate::lang::scoped(language, || {
            let screen = ModsScreen::new(427, 240, false, &mods(&[(row.clone(), info.clone())]));
            let entry = screen.entries.iter().find(|e| e.id == "warns").unwrap();
            entry.note.as_ref().map(Text::plain)
        })
        .0
    };
    let english = crate::lang::Language::of(
        "en_us",
        [(
            "test.warn.optional".to_owned(),
            "No %s: recipes hidden".to_owned(),
        )],
    );
    assert_eq!(note(english).as_deref(), Some("No jei: recipes hidden"));
    let missing = crate::lang::Language::of("en_us", Vec::<(String, String)>::new());
    assert_eq!(note(missing).as_deref(), Some("test.warn.optional"));
}

#[test]
fn all_loading_notices_remain_visible_beside_failed_and_off_status() {
    let language = crate::lang::Language::of(
        "en_us",
        [
            (
                "horizon.mods.screen.off".to_owned(),
                "Off for this launch".to_owned(),
            ),
            ("test.first".to_owned(), "First warning: %s".to_owned()),
            ("test.second".to_owned(), "Second override: %s".to_owned()),
        ],
    );
    let _ = crate::lang::scoped(language, || {
        for problem in [None, Some("Refused fixture")] {
            let (mut row, mut info) = installed("warns", "Warns", None);
            row.problem = problem.map(str::to_owned);
            info.warnings = vec![
                ("test.first".into(), vec!["other".into()]),
                ("test.second".into(), vec!["third".into()]),
            ];
            let screen = ModsScreen::new(427, 240, false, &mods(&[(row, info)]));
            let entry = screen
                .entries
                .iter()
                .find(|entry| entry.id == "warns")
                .unwrap();
            assert_eq!(
                entry.status.as_ref().unwrap().plain(),
                problem.unwrap_or("Off for this launch")
            );
            assert_eq!(
                entry.note.as_ref().unwrap().plain(),
                "First warning: other\n\nSecond override: third"
            );
        }
    });
}

#[test]
fn scrolling_long_notices_keeps_the_selected_mod_and_failure_status_fixed() {
    let language = crate::lang::Language::of(
        "en_us",
        [
            (
                "horizon.mods.screen.off".to_owned(),
                "Off for this launch".to_owned(),
            ),
            ("test.long".to_owned(), "%s".to_owned()),
        ],
    );
    let _ = crate::lang::scoped(language, || {
        let atlas = atlas();
        let m = Measure(&atlas.font);
        for problem in [None, Some("Refused fixture")] {
            let (mut row, mut info) = installed("warns", "Warns", None);
            row.problem = problem.map(str::to_owned);
            info.warnings = vec![(
                "test.long".into(),
                vec!["A complete warning sentence. ".repeat(100)],
            )];
            let mut screen = ModsScreen::new(427, 240, false, &mods(&[(row, info)]));
            screen.select(
                screen
                    .entries
                    .iter()
                    .position(|entry| entry.id == "warns")
                    .unwrap(),
            );
            let [px, py, _, view] = screen.geo().panel;
            let at = |draws: &[Draw], expected: &str| {
                draws.iter().find_map(|draw| match draw {
                    Draw::Text { text, x, y, .. } if *x >= px && text.plain() == expected => {
                        Some((*x, *y))
                    }
                    _ => None,
                })
            };
            let before = screen.draw(&m, (0, 0), 0, 0);
            assert!(screen.panel_content.get() > view);
            screen.scroll(f64::from(px + 20), f64::from(py + view - 1), -100.0);
            assert!(screen.panel.amount > 0.0);
            let after = screen.draw(&m, (0, 0), 0, 0);
            for text in [
                "Warns",
                "warns",
                "1.0",
                problem.unwrap_or("Off for this launch"),
            ] {
                assert!(at(&before, text).is_some(), "missing header: {text}");
                assert_eq!(
                    at(&before, text),
                    at(&after, text),
                    "scrolled header: {text}"
                );
            }
        }
    });
}

#[test]
fn a_tall_failure_status_leaves_the_whole_small_pane_scrollable() {
    let atlas = atlas();
    let m = Measure(&atlas.font);
    let (mut row, mut info) = installed("failed", "Failed", None);
    row.problem = Some("A complete refusal sentence. ".repeat(12));
    info.warnings = vec![(
        "test.long".into(),
        vec!["An overflowing warning. ".repeat(100)],
    )];
    let mut screen = ModsScreen::new(427, 100, false, &mods(&[(row, info)]));
    screen.select(0);
    screen.draw(&m, (0, 0), 0, 0);
    assert_eq!(screen.panel_pinned.get(), 0);
    assert!(screen.panel_content.get() > screen.geo().panel[3]);
}

/// `BackgroundWithPipingWidget`: the info panel is framed like the list, 2 px beyond its
/// 250 px contents on every side, with the list's background between two separators.
#[test]
fn the_info_panel_has_the_lists_background_and_separators() {
    let atlas = atlas();
    let m = Measure(&atlas.font);
    let screen = ModsScreen::new(427, 240, false, &ModList::default());
    let [px, py, _, view] = screen.geo().panel;
    let draws = screen.draw(&m, (0, 0), 0, 0);
    let blit = |texture: &str, x: i32, y: i32, w: i32, h: i32| {
        draws.iter().any(|call| {
            matches!(call, Draw::Blit { texture: t, x: bx, y: by, w: bw, h: bh, .. }
                if t == texture && (*bx, *by, *bw, *bh) == (x, y, w, h))
        })
    };
    assert!(blit(
        "textures/gui/menu_list_background.png",
        px - 2,
        py - 2,
        254,
        view + 4
    ));
    assert!(blit(
        "textures/gui/header_separator.png",
        px - 2,
        py - 2,
        254,
        2
    ));
    assert!(blit(
        "textures/gui/footer_separator.png",
        px - 2,
        py + view,
        254,
        2
    ));
}

#[test]
fn the_panel_frame_is_drawn_before_the_list() {
    let atlas = atlas();
    let m = Measure(&atlas.font);
    let screen = ModsScreen::new(427, 240, false, &ModList::default());
    let [px, _, _, _] = screen.geo().panel;
    let [lx, ..] = screen.geo().list;
    let draws = screen.draw(&m, (0, 0), 0, 0);
    let background_at = |x: i32| {
        draws.iter().position(|call| {
            matches!(call, Draw::Blit { texture, x: bx, .. }
                if texture == "textures/gui/menu_list_background.png" && *bx == x)
        })
    };
    let (frame, list) = (background_at(px - 2).unwrap(), background_at(lx).unwrap());
    assert!(frame < list, "frame at {frame}, list at {list}");
}

#[test]
fn keybind_only_native_mod_enables_config_button() {
    let (mut keybind_only, keybind_info) = installed("zoom", "Zoom", Some(NativePage::default()));
    keybind_only.native = Some(NativePage {
        mappings: vec![crate::mod_list::KeyMapping {
            id: "zoom".into(),
            label: "key.zoom".into(),
            category: "key.categories.misc".into(),
            key: "key.keyboard.c".into(),
            ..Default::default()
        }],
        settings: Vec::new(),
    });
    let (empty_native, empty_info) = installed("empty", "Empty", Some(NativePage::default()));
    let screen = ModsScreen::new(
        427,
        240,
        false,
        &mods(&[(keybind_only, keybind_info), (empty_native, empty_info)]),
    );
    let zoom_entry = screen
        .entries
        .iter()
        .find(|e| e.id == "zoom")
        .expect("keybind-only mod entry");
    assert!(zoom_entry.config, "keybind-only mod exposes Config");
    let empty_entry = screen
        .entries
        .iter()
        .find(|e| e.id == "empty")
        .expect("empty native mod entry");
    assert!(
        !empty_entry.config,
        "native mod with neither settings nor mappings has no Config"
    );
}

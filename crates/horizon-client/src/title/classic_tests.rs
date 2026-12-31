use super::*;

fn empty_title() -> Title {
    Title::new(
        PathBuf::new(),
        Path::new("/nonexistent/horizon-test-resources"),
        "",
    )
}

fn empty_realms() -> crate::realms::Screen {
    let mut screen = crate::realms::Screen::with_saves(None);
    screen.state = crate::realms::FetchState::Loaded(Vec::new());
    screen
}

fn add_realm_screen() -> crate::realms::Screen {
    let mut screen = empty_realms();
    screen.click(Some(13), 0.0, 0.0, (854.0, 480.0));
    screen
}

/// Tab is how a keyboard player reaches the world list: from the search
/// box it hands focus to the list (where the arrow keys pick a row and
/// Enter joins it), and from the list it moves on to the buttons.
#[test]
fn tab_walks_from_the_search_box_to_the_world_list() {
    let mut title = empty_title();
    title.mode = Mode::Select {
        worlds: Vec::new(),
        selected: None,
    };
    title.search_focused = true;
    title.focused_button = None;
    title.tab_dir(false, (854.0, 480.0));
    assert!(!title.search_focused, "the search box lets go");
    assert!(
        title.focused_button.is_none() && title.list_focused(),
        "the world list has focus"
    );
    title.tab_dir(false, (854.0, 480.0));
    assert!(
        title.focused_button.is_some(),
        "the next Tab reaches the buttons"
    );
}

/// Tab reaches the Realms screen's buttons too: the focus is the same
/// `focused_button` every other screen uses.
#[test]
fn tab_reaches_the_realms_screens_buttons() {
    let mut title = empty_title();
    let screen = empty_realms();
    title.mode = Mode::Realms(screen);
    title.focused_button = None;
    title.tab_dir(false, (854.0, 480.0));
    assert!(
        title.focused_button.is_some(),
        "the first Tab focuses a Realms button"
    );
    let first = title.focused_button;
    title.tab_dir(false, (854.0, 480.0));
    assert!(title.focused_button.is_some());
    assert_ne!(title.focused_button, first, "and the next moves on");
}

/// A control a `screen_init_post` listener removed is not a Tab stop on
/// the Realms screen either, even though that screen's buttons come from
/// its own list rather than `Title::buttons`.
#[test]
fn tab_skips_removed_realms_buttons() {
    let mut title = empty_title();
    let screen = empty_realms();
    let removed_id = screen
        .buttons(854.0, 480.0)
        .into_iter()
        .find(|b| b.4)
        .map(|b| b.5)
        .expect("Realms Main always supplies an enabled button");
    title.mode = Mode::Realms(screen);
    title.set_removed_children([format!("button-{removed_id}")].into_iter().collect());
    title.focused_button = None;
    title.tab_dir(false, (854.0, 480.0));
    assert_ne!(
        title.focused_button,
        Some(removed_id),
        "Tab must not focus the removed Realms control"
    );
    assert!(
        title.focused_button.is_some(),
        "the remaining Realms controls are still Tab stops"
    );
}

/// The mouse wheel cycles a create-world button only while the control
/// is present: removing `game-mode` stops the wheel over its old bounds
/// from changing the game mode.
#[test]
fn wheel_does_not_cycle_a_removed_game_mode_button() {
    let size = (854.0, 480.0);
    let options = WorldOptions::default();
    let game_mode = create_world::buttons(size.0, size.1, false, &options, false)
        .into_iter()
        .find(|b| b.agent_id == Some("game-mode"))
        .expect("the game-mode cycle button");
    let cursor = (game_mode.x + game_mode.w / 2.0, game_mode.y + 10.0);
    let create = |title: &mut Title| {
        title.mode = Mode::Create {
            name: String::new(),
            seed: String::new(),
            creative: false,
            focus: 0,
            options: WorldOptions::default(),
        };
    };
    let creative = |title: &Title| match &title.mode {
        Mode::Create { creative, .. } => *creative,
        _ => unreachable!(),
    };
    // Positive control: present, the wheel cycles it.
    let mut title = empty_title();
    create(&mut title);
    assert!(title.scroll_worlds(1.0, cursor, size));
    assert!(creative(&title), "the wheel cycled the game mode");
    // Removed: the same wheel stroke does nothing.
    let mut title = empty_title();
    create(&mut title);
    title.set_removed_children(["game-mode".to_owned()].into_iter().collect());
    assert!(!title.scroll_worlds(1.0, cursor, size));
    assert!(!creative(&title), "a removed control does not cycle");
}

/// Enter activates the Realms button the keyboard focus is on, the way it
/// does on every other screen.
#[test]
fn enter_presses_the_focused_realms_button() {
    let mut title = empty_title();
    let screen = empty_realms();
    title.mode = Mode::Realms(screen);
    title.focused_button = Some(13);
    title.confirm_key_size((854.0, 480.0));
    let Mode::Realms(screen) = &title.mode else {
        panic!("still the Realms screen");
    };
    assert!(matches!(
        screen.subscreen,
        crate::realms::SubScreen::AddRealm { .. }
    ));
}

/// `RealmsPdpScreen.PdpList`: the arrows move through the product page's rows while the
/// list has the focus (`ObjectSelectionList.nextFocusPath`).
#[test]
fn the_pdp_rows_take_the_arrow_keys() {
    use winit::keyboard::KeyCode;
    let mut title = empty_title();
    let screen = add_realm_screen();
    title.mode = Mode::Realms(screen);
    title.focused_button = None;
    title.arrow_key(KeyCode::ArrowDown, (854.0, 480.0), false);
    let Mode::Realms(screen) = &title.mode else {
        panic!("still the Realms screen");
    };
    assert_eq!(screen.pdp_row, Some(0));
    title.arrow_key(KeyCode::ArrowDown, (854.0, 480.0), false);
    let Mode::Realms(screen) = &title.mode else {
        panic!("still the Realms screen");
    };
    assert_eq!(screen.pdp_row, Some(1));
}

/// A product page's list is a Tab stop: after its last button Tab goes to the list,
/// and Tab from the list goes on to the first button.
#[test]
fn tab_reaches_the_pdp_list_and_back() {
    let mut title = empty_title();
    let screen = add_realm_screen();
    title.mode = Mode::Realms(screen);
    title.focused_button = None;
    for _ in 0..8 {
        title.tab_dir(false, (854.0, 480.0));
        if title.focused_button.is_none() {
            break;
        }
    }
    assert!(
        title.focused_button.is_none(),
        "Tab leaves the last button for the list"
    );
    title.tab_dir(false, (854.0, 480.0));
    assert!(
        title.focused_button.is_some(),
        "and Tab leaves the list for the first button"
    );
}

/// `AbstractSelectionList.mouseClicked`: a click on a product-page row selects it and
/// takes the keyboard focus from the buttons.
#[test]
fn clicking_a_pdp_row_takes_the_keyboard_focus() {
    let mut title = empty_title();
    let screen = add_realm_screen();
    if let crate::realms::SubScreen::AddRealm { rows, .. } = &screen.subscreen {
        // The draw fills these in; one row of the PDP's width at the list's top.
        rows.borrow_mut().push([282.0, 44.0, 290.0, 61.0]);
    }
    title.mode = Mode::Realms(screen);
    title.focused_button = Some(40);
    let (action, _) = title.click(300.0, 50.0, (854.0, 480.0));
    assert!(matches!(action, Action::None));
    assert!(title.focused_button.is_none(), "the list has the focus");
    let Mode::Realms(screen) = &title.mode else {
        panic!("still the Realms screen");
    };
    assert_eq!(screen.pdp_row, Some(0));
}

/// Vanilla: clicking an EditBox focuses it, so a button focused earlier stops
/// reacting to Space (which the box types).
#[test]
fn clicking_a_text_field_drops_the_focused_button() {
    let mut title = empty_title();
    title.mode = Mode::Create {
        name: String::new(),
        seed: String::new(),
        creative: false,
        focus: 0,
        options: WorldOptions::default(),
    };
    title.focused_button = Some(1);
    // A click inside the name field hits no button and focuses the field.
    let (_, [fx, fy, fw, fh]) = create_world::field_rect(854.0, 480.0, 0).unwrap();
    let (action, _) = title.click(fx + fw / 2.0, fy + fh / 2.0, (854.0, 480.0));
    assert!(matches!(action, Action::None));
    assert!(title.focused_button.is_none());
    assert!(title.has_caret_field());
    title.type_text(" ");
    match &title.mode {
        Mode::Create { name, .. } => assert_eq!(name, " "),
        _ => unreachable!(),
    }
}

#[test]
fn ban_notices_chain_into_the_title_and_gate_multiplayer() {
    use crate::ban_notice::{BanDetails, Notice};
    let mut title = empty_title();
    let multiplayer = |title: &Title| {
        title
            .buttons(427.0, 240.0)
            .into_iter()
            .find(|b| b.id == 4)
            .unwrap()
            .enabled
    };
    assert!(multiplayer(&title));
    assert_eq!(title.button_tooltip(4), None);
    title.allows_multiplayer = false;
    assert!(!multiplayer(&title));
    // TitleScreen.getMultiplayerDisabledReason's tooltip, on Multiplayer and Realms.
    title.multiplayer_disabled = "title.multiplayer.disabled.banned.temporary";
    for id in [4, 8] {
        assert_eq!(
            title.button_tooltip(id),
            Some("title.multiplayer.disabled.banned.temporary")
        );
    }
    assert_eq!(title.button_tooltip(1), None);
    // Gui.buildInitialScreens: each notice runs `next`, the last one opens the title.
    let ban = BanDetails {
        expires_ms: None,
        reason: None,
        reason_message: None,
    };
    title.ban_queue = [Notice::Name("Steve".into()), Notice::Skin].into();
    title.mode = Mode::BanNotice(Notice::Multiplayer(ban));
    assert_eq!(title.buttons(427.0, 240.0).len(), 3);
    title.escape();
    assert!(matches!(&title.mode, Mode::BanNotice(Notice::Name(n)) if n == "Steve"));
    title.escape();
    assert!(matches!(title.mode, Mode::BanNotice(Notice::Skin)));
    title.next_ban_notice();
    assert!(matches!(title.mode, Mode::Main));
}

#[test]
fn the_bottom_text_button_opens_the_credits() {
    // TitleScreen.init's PlainTextButton: a press inside its drawn rect.
    let mut title = empty_title();
    title.credits_button.set([300.0, 230.0, 120.0, 10.0]);
    assert_eq!(
        title.click(310.0, 235.0, (427.0, 240.0)),
        (Action::Credits, true)
    );
    assert_eq!(
        title.click(310.0, 225.0, (427.0, 240.0)),
        (Action::None, false)
    );
}

#[test]
fn classic_main_menu_icons_route_friends_language_and_accessibility() {
    crate::net::JOINS_FRIENDS_IN_TEST.set(true);
    let mut title = empty_title();
    for (w, h) in [(960.0, 523.0), (480.0, 320.0), (427.0, 240.0)] {
        let buttons = title.buttons(w, h);
        let cx = (w / 2.0).floor();
        let y = (h / 4.0).floor() + 48.0;
        for (id, x, enabled, icon) in [
            (5, cx - 34.0, true, "friends/friends"),
            (6, cx - 10.0, true, "icon/language"),
            (7, cx + 14.0, true, "icon/accessibility"),
        ] {
            let b = buttons.iter().find(|b| b.id == id).unwrap();
            assert_eq!(
                (b.x, b.y, b.w, b.enabled, b.icon),
                (x, y + 72.0, 20.0, enabled, Some((icon, 15.0)))
            );
            assert_eq!(
                title.click(x + 10.0, y + 82.0, (w, h)),
                match id {
                    6 => (Action::Language, true),
                    7 => (Action::Accessibility, true),
                    _ => (Action::None, true),
                }
            );
            if id == 5 {
                assert!(matches!(
                    title.mode,
                    Mode::Multiplayer(crate::multiplayer::Screen::Friend { .. })
                ));
                title.mode = Mode::Main;
            }
        }
        for id in [2, 3] {
            assert_eq!(buttons.iter().find(|b| b.id == id).unwrap().y, y + 96.0);
        }
        // The four-pixel gaps around icons must not activate a button.
        assert_eq!(
            title.click(cx + 12.0, y + 82.0, (w, h)),
            (Action::None, false)
        );
        assert_eq!(
            title.click(cx + 24.0, y + 92.0, (w, h)),
            (Action::None, false)
        );
    }
}

#[test]
fn an_added_button_takes_a_full_row_below_realms_only_while_it_shows() {
    struct WhenMods;
    impl horizon_hooks::title::Button for WhenMods {
        fn label(&self) -> &'static str {
            "horizon.mods.screen.title"
        }
        fn shown(&self, title: &horizon_hooks::title::Title) -> bool {
            title.mods > 0
        }
        fn opens(&self) -> horizon_hooks::title::Opens {
            horizon_hooks::title::Opens::Mods
        }
    }
    static BUTTON: WhenMods = WhenMods;
    static REGISTERED: [&dyn horizon_hooks::title::Button; 1] = [&BUTTON];

    let mut title = empty_title();
    title.added_buttons_override = Some(&REGISTERED);

    // With 0 mods, the button is hidden and vanilla's exact layout is preserved.
    let (w, h): (f32, f32) = (427.0, 240.0);
    let cx = (w / 2.0).floor();
    let vanilla_y = (h / 4.0).floor() + 48.0;
    let buttons = title.buttons(w, h);
    assert!(buttons.iter().all(|b| b.id < ADDED_BUTTON_BASE));
    assert_eq!(
        buttons.iter().find(|b| b.id == 8).unwrap().y,
        vanilla_y + 48.0
    );
    assert_eq!(
        buttons.iter().find(|b| b.id == 6).unwrap().y,
        vanilla_y + 72.0
    );
    assert_eq!(
        buttons.iter().find(|b| b.id == 3).unwrap().y,
        vanilla_y + 96.0
    );

    // With 1 mod installed, the added button takes a full-width row below Realms,
    // lifting on the short 427x240 screen so Options/Quit stay clear of the copyright line.
    title.mods = 1;
    let buttons = title.buttons(w, h);
    let realms = buttons.iter().find(|b| b.id == 8).unwrap();
    let added = buttons.iter().find(|b| b.id == ADDED_BUTTON_BASE).unwrap();
    assert_eq!(title.child_id(added), "mods");
    let icon = buttons.iter().find(|b| b.id == 6).unwrap();
    let options = buttons.iter().find(|b| b.id == 3).unwrap();
    assert_eq!((added.x, added.w, added.enabled), (cx - 100.0, 200.0, true));
    assert_eq!(added.y, realms.y + 24.0);
    assert_eq!(added.y, 160.0);
    assert_eq!(icon.y, added.y + 24.0);
    assert_eq!(options.y, added.y + 48.0);
    assert!(options.y + 20.0 <= h - 10.0);
    assert_eq!(
        title.click(added.x + 100.0, added.y + 10.0, (w, h)),
        (Action::Mods, true)
    );
}

#[test]
fn splash_selection_filters_the_forbidden_hash_and_has_no_fallback() {
    let hidden = "This message will never appear on the splash screen, isn't that weird?";
    assert_eq!(
        horizon_core::random::java_string_hash(hidden.encode_utf16()),
        125780783
    );
    let text = format!("\n First! \r\n{hidden}\nSecond!\n");
    for index in 0..6 {
        assert_eq!(
            choose_splash(&text, index, (10, 15)).as_deref(),
            Some(["", "First!", "Second!"][index % 3])
        );
    }
    assert_eq!(choose_splash(" \r\n", 42, (10, 15)).as_deref(), Some(""));
    for text in ["", hidden] {
        assert_eq!(choose_splash(text, 42, (10, 15)), None);
    }
}

#[test]
fn special_date_splashes_override_resources_even_when_the_list_is_empty() {
    for (date, expected) in [
        ((12, 24), "Merry X-mas!"),
        ((1, 1), "Happy new year!"),
        ((10, 31), "OOoooOOOoooo! Spooky!"),
    ] {
        for text in ["", "Ordinary splash!"] {
            assert_eq!(choose_splash(text, 0, date).as_deref(), Some(expected));
        }
    }
}

#[test]
fn classic_logo_and_icon_geometry_matches_minecraft() {
    let root = Path::new("/nonexistent/horizon-test-resources");
    let mut atlas = HudAtlas::build(&horizon_assets::resource_source::ResourceSource::directory(
        root.to_path_buf(),
    ))
    .unwrap();
    let r = crate::hud::Rect {
        u0: 0.0,
        v0: 0.0,
        u1: 1.0,
        v1: 1.0,
        w: 1024,
        h: 256,
    };
    atlas.sprites.insert("gui/title/minecraft".into(), r);
    atlas.sprites.insert(
        "gui/title/edition".into(),
        crate::hud::Rect { w: 128, h: 16, ..r },
    );
    for (i, icon) in ["friends/friends", "icon/language", "icon/accessibility"]
        .into_iter()
        .enumerate()
    {
        atlas.sprites.insert(
            format!("gui/sprites/{icon}"),
            crate::hud::Rect {
                u0: 0.25 + i as f32 * 0.125,
                w: 15,
                h: 15,
                ..r
            },
        );
    }
    let mut title = Title::new(PathBuf::new(), root, "");
    title.splash = Some("Visible splash!".into());
    let mut batch = HudBatch::scratch([1920, 1080]);
    title.draw(&atlas, &mut batch, (0.0, 0.0), false, &mut |_, _| {});
    let cx = (batch.width / 2.0).floor();
    assert_eq!(batch.vertices[0].pos, [cx - 128.0, 30.0]);
    assert_eq!(batch.vertices[2].pos, [cx + 128.0, 74.0]);
    assert_eq!(batch.vertices[2].uv, [1.0, 44.0 / 64.0]);
    assert_eq!(batch.vertices[6].pos, [cx - 64.0, 67.0]);
    assert_eq!(batch.vertices[8].pos, [cx + 64.0, 81.0]);
    assert_eq!(batch.vertices[8].uv, [1.0, 14.0 / 16.0]);
    for i in 0..3 {
        let quad = batch
            .vertices
            .as_chunks::<6>()
            .0
            .iter()
            .find(|quad| quad[0].uv == [0.25 + i as f32 * 0.125, 0.0])
            .unwrap();
        let x = cx - 34.0 + i as f32 * 24.0 + 3.0;
        let y = (batch.height / 4.0).floor() + 48.0 + 72.0 + 3.0;
        assert_eq!(quad[0].pos, [x, y]);
        assert_eq!(quad[2].pos, [x + 15.0, y + 15.0]);
        assert!(quad.iter().all(|v| v.color == u32::MAX));
    }
    assert!(
        batch.vertices[12..]
            .iter()
            .any(|v| v.color == rgba(255, 255, 0, 255))
    );
    let settings = crate::settings::Settings::parse("hideSplashTexts:true\n");
    for (hide_splash, splash) in [
        (
            settings.file.bool("hideSplashTexts"),
            Some("Hidden splash!".into()),
        ),
        (false, None),
    ] {
        title.splash = splash;
        let mut hidden = HudBatch::scratch([1920, 1080]);
        title.draw(&atlas, &mut hidden, (0.0, 0.0), hide_splash, &mut |_, _| {});
        assert!(
            !hidden
                .vertices
                .iter()
                .any(|v| v.color == rgba(255, 255, 0, 255))
        );
    }
}

#[test]
fn edition_banner_idle_parallax_respects_extras_toggle() {
    let root = Path::new("/nonexistent/horizon-test-resources");
    let mut atlas = HudAtlas::build(&horizon_assets::resource_source::ResourceSource::directory(
        root.to_path_buf(),
    ))
    .unwrap();
    let r = crate::hud::Rect {
        u0: 0.0,
        v0: 0.0,
        u1: 1.0,
        v1: 1.0,
        w: 1024,
        h: 256,
    };
    atlas.sprites.insert("gui/title/minecraft".into(), r);
    atlas.sprites.insert(
        crate::title_edition::SPRITE.into(),
        crate::hud::Rect { w: 128, h: 16, ..r },
    );
    atlas.sprites.insert(
        crate::title_edition::LIVE_SPRITE.into(),
        crate::hud::Rect {
            u0: 0.25,
            v0: 0.5,
            u1: 0.75,
            v1: 0.75,
            w: crate::title_edition::LIVE_WIDTH as u32,
            h: crate::title_edition::LIVE_HEIGHT as u32,
        },
    );
    atlas.edition_palette = Some(crate::title_edition::Palette::sample(&[]));

    // Off by default: stays static even past the idle threshold.
    let mut title = Title::new(PathBuf::new(), root, "");
    title.edition_3d.borrow_mut().main_secs = 240.0;
    let mut default_off = HudBatch::scratch([1920, 1080]);
    title.draw(
        &atlas,
        &mut default_off,
        (1920.0, 200.0),
        true,
        &mut |_, _| {},
    );
    assert!(default_off.patches.is_empty());
    assert_eq!(default_off.vertices[6].uv, [0.0, 0.0]);

    // Enabled via Extra, but idle < 60s and away-gaps stay static.
    title.edition_3d.borrow_mut().main_secs = 0.0;
    title.set_title_banner_mode(crate::extras::TitleBannerMode::Tilt);
    let mut resting = HudBatch::scratch([1920, 1080]);
    let size = (resting.width, resting.height);
    title.draw(&atlas, &mut resting, (1920.0, 200.0), true, &mut |_, _| {});
    assert!(resting.patches.is_empty());
    assert_eq!(resting.vertices[6].uv, [0.0, 0.0]);

    // Time spent away on another screen (e.g., Options) must not advance the idle ramp,
    // including short sub-screen visits under 500 ms.
    title.edition_3d.borrow_mut().last_frame =
        Some(std::time::Instant::now() - std::time::Duration::from_secs(300));
    let mut returned = HudBatch::scratch([1920, 1080]);
    title.draw(&atlas, &mut returned, (1920.0, 200.0), true, &mut |_, _| {});
    assert!(returned.patches.is_empty());
    assert!(title.edition_3d.borrow().main_secs < 1.0);

    {
        let mut st = title.edition_3d.borrow_mut();
        st.main_secs = 59.9;
        st.last_frame = Some(std::time::Instant::now() - std::time::Duration::from_millis(50));
    }
    title.preparing = true;
    let mut away_short = HudBatch::scratch([1920, 1080]);
    title.draw(
        &atlas,
        &mut away_short,
        (1920.0, 200.0),
        true,
        &mut |_, _| {},
    );
    title.preparing = false;
    let mut back_short = HudBatch::scratch([1920, 1080]);
    title.draw(
        &atlas,
        &mut back_short,
        (1920.0, 200.0),
        true,
        &mut |_, _| {},
    );
    assert!(back_short.patches.is_empty());
    assert!((title.edition_3d.borrow().main_secs - 59.9).abs() < 1e-4);

    // Reaching full idle on the main screen wakes 3D cursor parallax without a click.
    let cx = (size.0 / 2.0).floor();
    {
        let mut st = title.edition_3d.borrow_mut();
        st.main_secs = 240.0;
        st.last_frame = Some(std::time::Instant::now() - std::time::Duration::from_millis(50));
    }

    let mut tilted = HudBatch::scratch([1920, 1080]);
    title.draw(&atlas, &mut tilted, (1920.0, 200.0), true, &mut |_, _| {});
    assert_eq!(tilted.patches.len(), 1);
    let patch = &tilted.patches[0];
    assert_eq!(
        (patch.x, patch.y, patch.width, patch.height),
        (
            (0.25 * atlas.width as f32).round() as u32,
            (0.5 * atlas.height as f32).round() as u32,
            crate::title_edition::LIVE_WIDTH as u32,
            crate::title_edition::LIVE_HEIGHT as u32,
        )
    );
    assert_eq!(
        patch.rgba.len(),
        crate::title_edition::LIVE_WIDTH * crate::title_edition::LIVE_HEIGHT * 4
    );
    assert_eq!(tilted.vertices[6].pos, [cx - 68.0, 63.0]);
    assert_eq!(tilted.vertices[8].pos, [cx + 68.0, 87.0]);
    assert_eq!(tilted.vertices[6].uv, [0.25, 0.5]);

    // Parallax-only stays clean stone even at full idle (oxidation Extra is still off).
    let pad = crate::title_edition::LIVE_PAD;
    let rust_warm_count = |buf: &[u8]| -> usize {
        (0..crate::title_edition::LIVE_HEIGHT)
            .flat_map(|y| (pad..pad + 195).map(move |x| (x, y)))
            .filter(|&(x, y)| {
                let i = (y * crate::title_edition::LIVE_WIDTH + x) * 4;
                buf[i + 3] == 255 && buf[i] > buf[i + 2] + 35
            })
            .count()
    };
    assert_eq!(rust_warm_count(&patch.rgba), 0);

    // Forgetting atlas slots (device rebuild) forces a re-upload even while stationary.
    {
        let mut st = title.edition_3d.borrow_mut();
        st.last_frame = Some(std::time::Instant::now() - std::time::Duration::from_millis(5));
        st.last_upload = Some(std::time::Instant::now());
    }
    crate::title_edition::reset_live_uploads();
    let mut rebuilt = HudBatch::scratch([1920, 1080]);
    title.draw(&atlas, &mut rebuilt, (1920.0, 200.0), true, &mut |_, _| {});
    assert_eq!(rebuilt.patches.len(), 1);

    // Rust-only stays level (`Tilt` off) while creeping deterministic oxidation over 1..4m.
    title.set_title_banner_mode(crate::extras::TitleBannerMode::Rust);
    {
        let mut st = title.edition_3d.borrow_mut();
        st.rust_seed = 101;
        st.yaw_deg = 0.0;
        st.pitch_deg = 0.0;
        st.main_secs = 150.0;
        st.last_frame = Some(std::time::Instant::now() - std::time::Duration::from_millis(50));
        st.last_upload = None;
    }
    let mut mid_ox = HudBatch::scratch([1920, 1080]);
    title.draw(&atlas, &mut mid_ox, (1920.0, 200.0), true, &mut |_, _| {});
    assert_eq!(mid_ox.patches.len(), 1);
    assert_eq!(title.edition_3d.borrow().yaw_deg, 0.0);
    assert_eq!(title.edition_3d.borrow().pitch_deg, 0.0);
    let mid_warm = rust_warm_count(&mid_ox.patches[0].rgba);

    {
        let mut st = title.edition_3d.borrow_mut();
        st.main_secs = 250.0;
        st.last_frame = Some(std::time::Instant::now() - std::time::Duration::from_millis(50));
        st.last_upload = None;
    }
    let mut full_ox = HudBatch::scratch([1920, 1080]);
    title.draw(&atlas, &mut full_ox, (cx, 74.0), true, &mut |_, _| {});
    assert_eq!(full_ox.patches.len(), 1);
    let full_warm = rust_warm_count(&full_ox.patches[0].rgba);
    assert!(mid_warm > 0 && full_warm > mid_warm);

    // `Both` tilts and oxidizes together.
    title.set_title_banner_mode(crate::extras::TitleBannerMode::Both);
    {
        let mut st = title.edition_3d.borrow_mut();
        st.main_secs = 240.0;
        st.last_frame = Some(std::time::Instant::now() - std::time::Duration::from_millis(50));
        st.last_upload = None;
    }
    let mut both = HudBatch::scratch([1920, 1080]);
    title.draw(&atlas, &mut both, (1920.0, 200.0), true, &mut |_, _| {});
    assert_eq!(both.patches.len(), 1);
    assert!(title.edition_3d.borrow().yaw_deg.abs() > 0.01);
    assert!(rust_warm_count(&both.patches[0].rgba) > mid_warm);

    // Custom packs (`edition_palette == None`) stay static even when Extra is enabled.
    atlas.edition_palette = None;
    let custom = Title::new(PathBuf::new(), root, "");
    custom.set_title_banner_mode(crate::extras::TitleBannerMode::Both);
    {
        let mut st = custom.edition_3d.borrow_mut();
        st.main_secs = 240.0;
        st.last_frame = Some(std::time::Instant::now() - std::time::Duration::from_millis(50));
    }
    let mut after = HudBatch::scratch([1920, 1080]);
    custom.draw(&atlas, &mut after, (1920.0, 200.0), true, &mut |_, _| {});
    assert!(after.patches.is_empty());
}

/// `ServerData.validateIcon`: a PNG up to 1024x1024 is kept for
/// servers.dat, though only a 64x64 one is drawn.
#[test]
#[ignore = "daily"]
fn an_icon_up_to_1024_square_is_kept() {
    assert!(decode_icon(&png(64, 64)).is_some());
    assert!(decode_icon(&png(128, 128)).is_some());
    assert!(decode_icon(&png(1024, 1024)).is_some());
    assert!(decode_icon(&png(1025, 1025)).is_none());
    assert!(decode_icon(b"not a png").is_none());
}
#[test]
fn favicons_are_64_pixel_pngs_behind_the_data_url() {
    let icon = png(64, 64);
    let encoded = crate::lan::base64(&icon);
    let (a, b) = encoded.split_at(10);
    let json = serde_json::json!({ "favicon": format!("data:image/png;base64,{a}\n{b}") });
    let bytes = favicon_bytes(&json).unwrap();
    assert_eq!(bytes, icon);
    assert_eq!(
        decode_icon(&bytes).and_then(icon_pixels).unwrap().len(),
        64 * 64 * 4
    );
    assert!(decode_icon(&png(1025, 1)).is_none());
    assert!(decode_icon(&png(1, 1025)).is_none());
    // A matching IHDR alone does not make a truncated icon fit for servers.dat.
    assert!(decode_icon(&bytes[..24]).is_none());
    // FaviconTexture refuses other sizes; other formats are not icons.
    assert!(icon_pixels(decode_icon(&png(32, 32)).unwrap()).is_none());
    assert!(favicon_bytes(&serde_json::json!({ "favicon": encoded })).is_none());
}

#[test]
#[ignore = "daily"]
fn arrow_keys_select_servers_and_shift_moves_them() {
    let dir = std::env::temp_dir().join(format!("horizon-mp-keys-{}", std::process::id()));
    let saves = dir.join("saves");
    std::fs::create_dir_all(&saves).unwrap();
    let file = servers_file(&saves);
    let list: Vec<ServerEntry> = ["a", "b", "c"]
        .iter()
        .map(|n| ServerEntry::new(n, "127.0.0.1:2"))
        .collect();
    servers::save(&file, &list).unwrap();
    let mut screen = Screen::list(&saves);
    let size = (427.0, 240.0);
    let state = |screen: &Screen| match screen {
        Screen::List {
            servers, selected, ..
        } => (
            servers.iter().map(|s| s.name.clone()).collect::<Vec<_>>(),
            *selected,
        ),
        _ => unreachable!(),
    };
    let abc = vec!["a".to_owned(), "b".into(), "c".into()];
    // None selected: Down takes the first, as vanilla's nextEntry does.
    assert!(screen.arrow(false, false, size, &saves));
    assert_eq!(state(&screen), (abc.clone(), Some(0)));
    // Up at the top stays; Down walks; the last stays.
    screen.arrow(true, false, size, &saves);
    assert_eq!(state(&screen).1, Some(0));
    screen.arrow(false, false, size, &saves);
    screen.arrow(false, false, size, &saves);
    screen.arrow(false, false, size, &saves);
    assert_eq!(state(&screen).1, Some(2));
    // Shift+Up moves "c" above "b", keeps it selected and saves the order.
    screen.arrow(true, true, size, &saves);
    assert_eq!(
        state(&screen),
        (vec!["a".to_owned(), "c".into(), "b".into()], Some(1))
    );
    let saved: Vec<String> = servers::load(&file).into_iter().map(|s| s.name).collect();
    assert_eq!(saved, ["a", "c", "b"]);
    // Nothing moves past the first server.
    screen.arrow(true, true, size, &saves);
    screen.arrow(true, true, size, &saves);
    assert_eq!(state(&screen).1, Some(0));
    assert_eq!(state(&screen).0[0], "c");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
#[ignore = "daily"]
fn enter_joins_the_selected_server() {
    let dir = std::env::temp_dir().join(format!("horizon-mp-enter-{}", std::process::id()));
    let saves = dir.join("saves");
    std::fs::create_dir_all(&saves).unwrap();
    let file = servers_file(&saves);
    let list = vec![
        ServerEntry::new("a", "127.0.0.1:2"),
        ServerEntry::new("b", "127.0.0.1:3"),
    ];
    servers::save(&file, &list).unwrap();
    let mut screen = Screen::list(&saves);
    // Nothing selected: Enter joins nothing.
    assert!(matches!(screen.confirm(), Outcome::None));
    let size = (427.0, 240.0);
    assert!(screen.arrow(false, false, size, &saves));
    match screen.confirm() {
        Outcome::Connect { address, lan, .. } => {
            assert_eq!(address, "127.0.0.1:2");
            assert!(!lan);
        }
        _ => panic!("Enter did not join the selected server"),
    }
    // Down picks the next server, and Enter joins that one.
    assert!(screen.arrow(false, false, size, &saves));
    match screen.confirm() {
        Outcome::Connect { address, lan, .. } => {
            assert_eq!(address, "127.0.0.1:3");
            assert!(!lan);
        }
        _ => panic!("Enter did not join the second server"),
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_failed_drag_restores_the_order_and_selection_from_before_the_drag() {
    let (_dir, saves, _file) = server_list_with_save_error();
    let mut screen = Screen::list(&saves);
    let size = (427.0, 240.0);
    let row = |i: f32| 37.0 + 10.0 + i * ROW_HEIGHT;
    let order = |screen: &Screen| match screen {
        Screen::List {
            servers,
            selected,
            save_error,
            ..
        } => (
            servers.iter().map(|s| s.name.clone()).collect::<String>(),
            *selected,
            *save_error,
        ),
        _ => unreachable!(),
    };
    assert_eq!(order(&screen), ("ab".into(), None, true));
    assert!(matches!(
        screen.click(None, 130.0, row(0.0), size, &saves),
        Outcome::None
    ));
    screen.drag(row(1.0), size);
    assert_eq!(order(&screen), ("ba".into(), Some(1), true));
    screen.release(&saves);
    assert_eq!(order(&screen), ("ab".into(), Some(0), true));
}

#[test]
#[ignore = "daily"]
fn a_server_dragged_by_its_row_moves_and_is_saved_on_release() {
    let dir = std::env::temp_dir().join(format!("horizon-mp-drag-{}", std::process::id()));
    let saves = dir.join("saves");
    std::fs::create_dir_all(&saves).unwrap();
    let file = servers_file(&saves);
    let list: Vec<ServerEntry> = ["a", "b", "c", "d"]
        .iter()
        .map(|n| ServerEntry::new(n, &format!("{n}.example:25565")))
        .collect();
    servers::save(&file, &list).unwrap();
    let mut screen = Screen::list(&saves);
    let size = (427.0, 240.0);
    let order = |screen: &Screen| match screen {
        Screen::List {
            servers, selected, ..
        } => (
            servers.iter().map(|s| s.name.clone()).collect::<String>(),
            *selected,
        ),
        _ => unreachable!(),
    };
    let saved = || {
        servers::load(&file)
            .into_iter()
            .map(|s| s.name)
            .collect::<String>()
    };
    // 427x240: rows start at x 61, the first at y 35; the name, right of the icon.
    let (x, row) = (130.0, |i: f32| 37.0 + 10.0 + i * ROW_HEIGHT);
    // A press on "a"'s name selects it and holds it; dragging over "c"'s
    // row puts it there, "b" and "c" close up, and nothing is saved yet.
    assert!(matches!(
        screen.click(None, x, row(0.0), size, &saves),
        Outcome::None
    ));
    screen.drag(row(1.0), size);
    screen.drag(row(2.0), size);
    assert_eq!(order(&screen), ("bcad".into(), Some(2)));
    assert_eq!(saved(), "abcd");
    // Past the last server it stays the last.
    screen.drag(row(3.0), size);
    screen.drag(row(6.0), size);
    assert_eq!(order(&screen), ("bcda".into(), Some(3)));
    screen.release(&saves);
    assert_eq!(saved(), "bcda");
    // The held server is dropped: moving the pointer moves nothing now.
    screen.drag(row(0.0), size);
    assert_eq!(order(&screen).0, "bcda");
    // A press on the selected server joins, as vanilla's does, and holds nothing.
    match screen.click(None, x, row(3.0), size, &saves) {
        Outcome::Connect { address, .. } => assert_eq!(address, "a.example:25565"),
        _ => panic!("the selected server joins"),
    }
    screen.drag(row(0.0), size);
    assert_eq!(order(&screen).0, "bcda");
    // A press and release with no move saves nothing new.
    std::fs::remove_file(&file).unwrap();
    screen.click(None, x, row(1.0), size, &saves);
    screen.release(&saves);
    assert!(!file.exists());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
#[ignore = "daily"]
fn icon_arrows_join_and_move_servers() {
    let dir = std::env::temp_dir().join(format!("horizon-mp-arrows-{}", std::process::id()));
    let saves = dir.join("saves");
    std::fs::create_dir_all(&saves).unwrap();
    let file = servers_file(&saves);
    let names = ["a", "b", "c"];
    let list: Vec<ServerEntry> = names
        .iter()
        .map(|n| ServerEntry::new(n, &format!("127.0.0.1:{}", 1 + n.len())))
        .collect();
    servers::save(&file, &list).unwrap();
    let mut screen = Screen::list(&saves);
    let size = (427.0, 240.0);
    let order = |screen: &Screen| match screen {
        Screen::List {
            servers, selected, ..
        } => (
            servers.iter().map(|s| s.name.clone()).collect::<Vec<_>>(),
            *selected,
        ),
        _ => unreachable!(),
    };
    // 427x240: rows start at x 61, the first icon at (63, 37).
    let (ix, iy) = (63.0, 37.0);
    // The first server has no up arrow: its top-left quarter selects it.
    assert!(matches!(
        click(&mut screen, None, ix + 4.0, iy + 4.0, size, &saves),
        Outcome::None
    ));
    assert_eq!(
        order(&screen),
        (vec!["a".into(), "b".into(), "c".into()], Some(0))
    );
    // Bottom-left quarter: down, saved, and still selected.
    click(&mut screen, None, ix + 4.0, iy + 20.0, size, &saves);
    assert_eq!(
        order(&screen),
        (vec!["b".into(), "a".into(), "c".into()], Some(1))
    );
    let saved: Vec<String> = servers::load(&file).into_iter().map(|s| s.name).collect();
    assert_eq!(saved, ["b", "a", "c"]);
    // Top-left quarter of the second row: back up.
    click(
        &mut screen,
        None,
        ix + 4.0,
        iy + ROW_HEIGHT + 4.0,
        size,
        &saves,
    );
    assert_eq!(
        order(&screen),
        (vec!["a".into(), "b".into(), "c".into()], Some(0))
    );
    // The right half joins at once.
    match click(
        &mut screen,
        None,
        ix + 20.0,
        iy + 2.0 * ROW_HEIGHT + 10.0,
        size,
        &saves,
    ) {
        Outcome::Connect { address, lan, .. } => {
            assert_eq!(address, list[2].ip);
            assert!(!lan);
        }
        _ => panic!("the join arrow connects"),
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
#[ignore = "daily"]
fn delete_asks_before_removing_the_server() {
    let dir = std::env::temp_dir().join(format!("horizon-mp-delete-{}", std::process::id()));
    let saves = dir.join("saves");
    std::fs::create_dir_all(&saves).unwrap();
    let file = servers_file(&saves);
    let list = vec![
        ServerEntry::new("Keep", "127.0.0.1:2"),
        ServerEntry::new("Gone", "127.0.0.1:3"),
    ];
    servers::save(&file, &list).unwrap();
    let size = (427.0, 240.0);
    let names = || -> Vec<String> { servers::load(&file).into_iter().map(|s| s.name).collect() };
    let mut screen = Screen::list(&saves);
    let select = |screen: &mut Screen| {
        if let Screen::List { selected, .. } = screen {
            *selected = Some(1);
        }
    };
    select(&mut screen);
    // Delete opens the ConfirmScreen: nothing is removed yet.
    click(&mut screen, Some(44), 0.0, 0.0, size, &saves);
    assert!(matches!(&screen, Screen::ConfirmDelete { name, .. } if name == "Gone"));
    let labels: Vec<(f32, f32, String, u8)> = screen
        .buttons(size.0, size.1)
        .into_iter()
        .map(|b| (b.0, b.1, b.3, b.5))
        .collect();
    assert_eq!(
        labels,
        [
            (61.0, 135.0, "Delete".to_owned(), 58),
            (215.0, 135.0, "Cancel".to_owned(), 59),
        ]
    );
    assert_eq!(names(), ["Keep", "Gone"]);
    // Cancel and Escape return to the list with the selection kept.
    click(&mut screen, Some(59), 0.0, 0.0, size, &saves);
    assert!(matches!(
        &screen,
        Screen::List {
            selected: Some(1),
            ..
        }
    ));
    click(&mut screen, Some(44), 0.0, 0.0, size, &saves);
    let Outcome::Open(back) = screen.escape(&saves) else {
        panic!("escape left the multiplayer screens")
    };
    screen = *back;
    assert!(matches!(
        &screen,
        Screen::List {
            selected: Some(1),
            ..
        }
    ));
    assert_eq!(names(), ["Keep", "Gone"]);
    // Delete removes it, saves, and clears the selection.
    click(&mut screen, Some(44), 0.0, 0.0, size, &saves);
    click(&mut screen, Some(58), 0.0, 0.0, size, &saves);
    assert!(matches!(&screen, Screen::List { selected: None, servers, .. } if servers.len() == 1));
    assert_eq!(names(), ["Keep"]);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn server_list_failures_keep_the_edit_and_direct_joins_leave_corruption_alone() {
    let dir = tempfile::tempdir().unwrap();
    let saves = dir.path().join("player/saves");
    let file = dir.path().join("player/servers.dat");
    let mut screen = Screen::Edit {
        index: Some(0),
        name: "  My server ".into(),
        address: "example.org".into(),
        focus: 1,
        packs: Some(false),
        save_error: false,
    };
    let submit = |screen: &mut Screen| {
        assert!(matches!(
            screen.click(Some(50), 0.0, 0.0, (427.0, 240.0), &saves),
            Outcome::None
        ));
        assert!(matches!(
            screen,
            Screen::Edit {
                index: Some(0), name, address, focus: 1, packs: Some(false), save_error: true,
            } if name == "  My server " && address == "example.org"
        ));
    };
    // Missing parent: the read sees a new list but writing it fails.
    submit(&mut screen);
    std::fs::create_dir_all(&saves).unwrap();
    std::fs::write(&file, b"not nbt").unwrap();
    assert!(matches!(
        Screen::list(&saves),
        Screen::List { save_error: true, servers, .. } if servers.is_empty()
    ));
    submit(&mut screen);
    remember_direct_join(&saves, "example.org");
    assert_eq!(std::fs::read(file).unwrap(), b"not nbt");
}

#[test]
#[ignore = "daily"]
fn edit_cycles_and_saves_the_server_resource_pack_setting() {
    let dir = std::env::temp_dir().join(format!("horizon-mp-packs-{}", std::process::id()));
    let saves = dir.join("saves");
    std::fs::create_dir_all(&saves).unwrap();
    let file = servers_file(&saves);
    let mut entry = ServerEntry::new("Packs", "127.0.0.1:4");
    entry.accept_textures = Some(false);
    servers::save(&file, &[entry]).unwrap();
    let size = (427.0, 240.0);
    let mut screen = Screen::list(&saves);
    if let Screen::List { selected, .. } = &mut screen {
        *selected = Some(0);
    }
    click(&mut screen, Some(43), 0.0, 0.0, size, &saves);
    let cycle = |screen: &Screen| {
        screen
            .buttons(size.0, size.1)
            .into_iter()
            .find(|b| b.5 == 60)
            .map(|b| (b.0, b.1, b.2, b.3))
    };
    // ManageServerScreen: 200 wide at width / 2 - 100 (ints: 427 / 2 is
    // 213) and height / 4 + 72, the saved value first.
    assert_eq!(
        cycle(&screen),
        Some((
            113.0,
            132.0,
            200.0,
            "Server Resource Packs: Disabled".into()
        ))
    );
    // Disabled, Prompt, Enabled: Cancel keeps what was saved.
    click(&mut screen, Some(60), 0.0, 0.0, size, &saves);
    assert_eq!(cycle(&screen).unwrap().3, "Server Resource Packs: Prompt");
    click(&mut screen, Some(51), 0.0, 0.0, size, &saves);
    assert_eq!(servers::load(&file)[0].accept_textures, Some(false));
    // Done saves it.
    if let Screen::List { selected, .. } = &mut screen {
        *selected = Some(0);
    }
    click(&mut screen, Some(43), 0.0, 0.0, size, &saves);
    click(&mut screen, Some(60), 0.0, 0.0, size, &saves);
    click(&mut screen, Some(60), 0.0, 0.0, size, &saves);
    assert_eq!(cycle(&screen).unwrap().3, "Server Resource Packs: Enabled");
    click(&mut screen, Some(50), 0.0, 0.0, size, &saves);
    assert_eq!(servers::load(&file)[0].accept_textures, Some(true));
    // A new server asks.
    click(&mut screen, Some(42), 0.0, 0.0, size, &saves);
    assert_eq!(cycle(&screen).unwrap().3, "Server Resource Packs: Prompt");
    let _ = std::fs::remove_dir_all(&dir);
}

/// DisconnectedScreen.getNarrationMessage: the reason reads as the player's language
/// renders it, and a plain-text reason is unchanged.
/// #18380: `createDisconnectScreen` without `ServerData` (single player) returns to the
/// title screen, so Back never opens the server list and its LAN discovery.
#[test]
fn back_from_a_single_player_disconnect_goes_to_the_title() {
    let saves =
        std::env::temp_dir().join(format!("horizon-mp-disconnect-back-{}", std::process::id()));
    let size = (427.0, 240.0);
    assert!(matches!(
        lost(DisconnectBack::SinglePlayer).click(Some(54), 0.0, 0.0, size, &saves),
        Outcome::Back
    ));
    assert!(matches!(
        lost(DisconnectBack::SinglePlayer).escape(&saves),
        Outcome::Back
    ));
    assert!(matches!(
        lost(DisconnectBack::ServerList).click(Some(54), 0.0, 0.0, size, &saves),
        Outcome::Open(list) if matches!(*list, Screen::List { .. })
    ));
}

/// #20925: `DisconnectedScreen.init` with a report and a bug report link puts Report to
/// Server, then Open Report Directory, above Back. Report to Server asks with
/// `ConfirmLinkScreen` (untrusted), whose answers return to the disconnect screen; Open
/// Report Directory opens the report's folder.
#[test]
fn a_disconnect_report_and_a_bug_link_get_their_buttons() {
    let saves = std::env::temp_dir().join(format!(
        "horizon-mp-disconnect-report-{}",
        std::process::id()
    ));
    let url = "https://example.com/bugs";
    let report = PathBuf::from("game")
        .join("debug")
        .join("disconnect-x-client.txt");
    let mut screen = Screen::Disconnected {
        title: DisconnectTitle::Lost,
        reason: Text::literal("Network Protocol Error"),
        retry: None,
        lines: std::cell::Cell::new(1),
        back: DisconnectBack::ServerList,
        report: Some(report.clone()),
        bug_report: Some(url.to_owned()),
    };
    let buttons: Vec<(f32, u8)> = screen
        .buttons(427.0, 253.0)
        .iter()
        .map(|b| (b.1, b.5))
        .collect();
    assert_eq!(
        buttons,
        [
            (121.0, REPORT_TO_SERVER),
            (145.0, OPEN_REPORT_DIR),
            (169.0, 54)
        ]
    );
    let size = (427.0, 253.0);
    assert!(matches!(
        screen.click(Some(OPEN_REPORT_DIR), 0.0, 0.0, size, &saves),
        Outcome::OpenFolder(dir) if dir == Path::new("game").join("debug")
    ));
    let lost = screen.clone();
    click(&mut screen, Some(REPORT_TO_SERVER), 0.0, 0.0, size, &saves);
    assert!(matches!(&screen, Screen::ConfirmLink { url: u, .. } if u == url));
    assert!(matches!(
        screen.click(Some(CONFIRM_LINK_YES), 0.0, 0.0, size, &saves),
        Outcome::OpenUri(u, back) if u == url && matches!(*back, Screen::Disconnected { .. })
    ));
    assert!(matches!(
        screen.click(Some(CONFIRM_LINK_COPY), 0.0, 0.0, size, &saves),
        Outcome::CopyText(u, _) if u == url
    ));
    assert!(
        matches!(screen.escape(&saves), Outcome::Open(back) if matches!(*back, Screen::Disconnected { .. }))
    );
    click(&mut screen, Some(CONFIRM_LINK_NO), 0.0, 0.0, size, &saves);
    assert!(matches!(
        screen,
        Screen::Disconnected {
            bug_report: Some(_),
            report: Some(_),
            ..
        }
    ));
    // Without either, Back stays alone.
    let Screen::Disconnected { reason, .. } = lost else {
        unreachable!()
    };
    let plain = disconnected(reason, DisconnectBack::ServerList);
    assert_eq!(plain.buttons(427.0, 253.0).len(), 1);
}

/// #20951: `createDisconnectScreen` gives a Realm's connection `CommonComponents.GUI_BACK`
/// and the Realms screen it joined from; `DisconnectedScreen.init` replaces any button with
/// `gui.toTitle` to the title screen while the account may not play multiplayer.
#[test]
fn a_realm_disconnect_says_back_to_realms_and_no_multiplayer_goes_to_the_title() {
    let saves = std::env::temp_dir().join(format!(
        "horizon-mp-disconnect-realms-{}",
        std::process::id()
    ));
    // 26.3's en_us.json.
    let language = crate::lang::Language::of(
        "en_us",
        [
            ("gui.toMenu".into(), "Back to Server List".into()),
            ("gui.back".into(), "Back".into()),
            ("gui.toTitle".into(), "Back to Title Screen".into()),
        ],
    );
    let label = |screen: &Screen| {
        let buttons = screen.buttons(427.0, 240.0);
        buttons.iter().find(|b| b.5 == 54).unwrap().3.clone()
    };
    let size = (427.0, 240.0);
    let ((), _missed) = crate::lang::scoped(language, || {
        let realm = lost(DisconnectBack::after(false, true));
        assert_eq!(label(&realm), "Back");
        assert!(matches!(
            lost(DisconnectBack::Realms).click(Some(54), 0.0, 0.0, size, &saves),
            Outcome::Realms
        ));
        assert!(matches!(realm.escape(&saves), Outcome::Realms));
        assert_eq!(
            label(&lost(DisconnectBack::after(false, false))),
            "Back to Server List"
        );
        assert_eq!(
            label(&lost(DisconnectBack::after(true, true))),
            "Back to Server List"
        );
        let banned = lost(DisconnectBack::NoMultiplayer);
        assert_eq!(label(&banned), "Back to Title Screen");
        assert!(matches!(
            lost(DisconnectBack::NoMultiplayer).click(Some(54), 0.0, 0.0, size, &saves),
            Outcome::Back
        ));
    });
}

/// `QuickPlay.joinSingleplayerWorld`'s DisconnectedScreen: its button leads to Select World.
#[test]
fn a_failed_quick_play_goes_back_to_the_world_list() {
    let saves = std::path::PathBuf::from("saves");
    let mut screen = Screen::quick_play_failed();
    let click = screen.click(Some(54), 0.0, 0.0, (427.0, 240.0), &saves);
    assert!(matches!(click, Outcome::Worlds));
    assert!(matches!(screen.escape(&saves), Outcome::Worlds));
}

#[test]
fn disconnect_screen_narrates_a_translated_reason() {
    let language = crate::lang::Language::of(
        "fr_fr",
        [
            ("disconnect.lost".into(), "Connexion perdue".into()),
            ("mymod.kicked".into(), "Expulsé par le mod".into()),
        ],
    );
    let ((), _missed) = crate::lang::scoped(language, || {
        let translated = disconnected(
            Text::translate("mymod.kicked", &[]),
            DisconnectBack::ServerList,
        );
        assert_eq!(
            translated.narration().title,
            "Connexion perdue. Expulsé par le mod"
        );
        let plain = disconnected(Text::literal("You were kicked"), DisconnectBack::ServerList);
        assert_eq!(plain.narration().title, "Connexion perdue. You were kicked");
    });
}

/// #20899: `DisconnectedScreen`'s title names where the connection ended. Before the
/// socket opens it is `ConnectScreen.startConnecting`'s title (a transfer's, quick play's or
/// `connect.failed`); during the login `ClientHandshakePacketListenerImpl.onDisconnect`'s
/// (a transfer's or `connect.failed`); after `handleLoginFinished` the connection is lost.
#[test]
fn the_disconnect_title_names_where_the_connection_ended() {
    use crate::net::Reached;
    // en_us.json of 26.3.
    let english = crate::lang::Language::of(
        "en_us",
        [
            ("disconnect.lost".into(), "Connection Lost".into()),
            (
                "connect.failed".into(),
                "Failed to connect to the server".into(),
            ),
            (
                "connect.failed.transfer".into(),
                "Connection failed while transferring to the server".into(),
            ),
            (
                "quickplay.error.title".into(),
                "Failed to Quick Play".into(),
            ),
        ],
    );
    let ((), _missed) = crate::lang::scoped(english, || {
        let narrated = |reached, transferred, quick_play| {
            Screen::Disconnected {
                title: DisconnectTitle::after(reached, transferred, quick_play),
                reason: Text::literal("Server is full"),
                retry: None,
                lines: std::cell::Cell::new(1),
                back: DisconnectBack::ServerList,
                report: None,
                bug_report: None,
            }
            .narration()
            .title
        };
        let failed = "Failed to connect to the server. Server is full";
        let transfer = "Connection failed while transferring to the server. Server is full";
        let lost = "Connection Lost. Server is full";
        for (reached, transferred, quick_play, expected) in [
            (Reached::Connecting, false, false, failed),
            (Reached::Connecting, true, false, transfer),
            (Reached::Connecting, true, true, transfer),
            (
                Reached::Connecting,
                false,
                true,
                "Failed to Quick Play. Server is full",
            ),
            (Reached::Login, false, false, failed),
            (Reached::Login, false, true, failed),
            (Reached::Login, true, false, transfer),
            (Reached::LoggedIn, false, false, lost),
            (Reached::LoggedIn, true, true, lost),
        ] {
            assert_eq!(
                narrated(reached, transferred, quick_play),
                expected,
                "{reached:?}, transferred {transferred}, quick play {quick_play}"
            );
        }
    });
}

/// The reason is rendered where the screen draws and narrates, not where it was built: a
/// `Text` caches the spans of the language it was resolved in, so a reason built under one
/// language must read in the one active when it is drawn or narrated.
#[test]
fn a_reason_built_in_one_language_is_narrated_in_another() {
    let french = crate::lang::Language::of(
        "fr_fr",
        [
            ("disconnect.lost".into(), "Connexion perdue".into()),
            ("mymod.kicked".into(), "Expulsé par le mod".into()),
        ],
    );
    let english = crate::lang::Language::of(
        "en_us",
        [
            ("disconnect.lost".into(), "Connection Lost".into()),
            ("mymod.kicked".into(), "Kicked by the mod".into()),
        ],
    );
    // Built while the game speaks French, as a server turning a French player away does.
    let (screen, _missed) = crate::lang::scoped(french, || {
        let reason = Text::translate("mymod.kicked", &[]);
        assert_eq!(reason.plain(), "Expulsé par le mod");
        disconnected(reason, DisconnectBack::ServerList)
    });
    let ((), _missed) = crate::lang::scoped(english, || {
        let Screen::Disconnected { reason, .. } = &screen else {
            unreachable!("a disconnected screen was just built")
        };
        // The player switches language while the screen is up: what it draws and
        // narrates follows the language now, not the one the reason was resolved in.
        assert_eq!(reason_plain(reason), "Kicked by the mod");
        assert_eq!(
            screen.narration().title,
            "Connection Lost. Kicked by the mod"
        );
    });
}

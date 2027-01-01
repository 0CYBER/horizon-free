fn disconnected(reason: Text, back: DisconnectBack) -> Screen {
    Screen::Disconnected {
        title: DisconnectTitle::Lost,
        reason,
        retry: None,
        lines: std::cell::Cell::new(1),
        back,
        report: None,
        bug_report: None,
    }
}

fn lost(back: DisconnectBack) -> Screen {
    disconnected(Text::literal("Disconnected"), back)
}

/// `Screen::click` as the title applies it: an `Open` replaces the screen.
fn click(
    screen: &mut Screen,
    id: Option<u8>,
    x: f32,
    y: f32,
    size: (f32, f32),
    saves: &Path,
) -> Outcome {
    match screen.click(id, x, y, size, saves) {
        Outcome::Open(next) => {
            *screen = *next;
            Outcome::None
        }
        outcome => outcome,
    }
}

fn server_file_bytes(rows: &[(&str, &str)], broken_row: bool) -> Vec<u8> {
    let mut entries: Vec<_> = rows
        .iter()
        .map(|(name, ip)| {
            horizon_core::nbt::Tag::compound([
                ("name", horizon_core::nbt::Tag::String((*name).into())),
                ("ip", horizon_core::nbt::Tag::String((*ip).into())),
            ])
        })
        .collect();
    if broken_row {
        entries.push(horizon_core::nbt::Tag::compound([(
            "name",
            horizon_core::nbt::Tag::String("Unreadable".into()),
        )]));
    }
    horizon_core::nbt::write_named(
        &horizon_core::nbt::NamedTag {
            name: "".into(),
            tag: horizon_core::nbt::Tag::compound([(
                "servers",
                horizon_core::nbt::Tag::List(entries),
            )]),
        },
        horizon_core::nbt::Limits::default(),
    )
    .unwrap()
}

fn server_list_with_save_error() -> (tempfile::TempDir, PathBuf, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let saves = dir.path().join("player/saves");
    std::fs::create_dir_all(&saves).unwrap();
    let file = servers_file(&saves);
    std::fs::write(
        &file,
        server_file_bytes(&[("a", "a.example"), ("b", "b.example")], true),
    )
    .unwrap();
    (dir, saves, file)
}

#[test]
fn servers_dat_is_beside_saves_or_in_the_player_dir() {
    let saves = Path::new("/games/shared/saves");
    assert_eq!(
        servers_file_of(None, saves),
        Path::new("/games/shared/servers.dat")
    );
    assert_eq!(
        servers_file_of(Some(Path::new("/games/players/alex")), saves),
        Path::new("/games/players/alex/servers.dat")
    );
}

#[test]
fn incompatible_server_narration_matches_vanilla_order() {
    struct Vanilla;
    impl crate::lang::ResourceSource for Vanilla {
        fn read(&self, path: &str) -> Option<Vec<u8>> {
            (path == "assets/minecraft/lang/en_us.json").then(|| {
                br#"{
                    "narrator.select": "Select %s",
                    "multiplayer.status.incompatible": "Incompatible version",
                    "multiplayer.status.version.narration": "Version %s",
                    "multiplayer.status.motd.narration": "MOTD %s"
                }"#
                .to_vec()
            })
        }
        fn namespaces(&self) -> Vec<String> {
            vec!["minecraft".into()]
        }
    }

    crate::lang::scoped(crate::lang::Language::load(&[&Vanilla], "en_us"), || {
        let entry = ServerEntry::new("Vanilla Legacy", "127.0.0.1:25565");
        let ping = Ping::Incompatible {
            motd: Text::literal("A Server"),
            players: None,
            player_list: Vec::new(),
            version: Text::literal("1.12.2"),
        };
        let narration = Screen::server_narration(&entry, Some(&ping));
        assert!(narration.contains("Vanilla Legacy"));
        assert!(narration.contains("1.12.2"));
        assert!(narration.contains("A Server"));
        assert!(narration.contains("Incompatible version"));
        // Vanilla: name -> incompatible -> version -> motd
        let select = crate::screen_narrator::translate("narrator.select", &["Vanilla Legacy"]);
        let incomp = crate::screen_narrator::translate("multiplayer.status.incompatible", &[]);
        let version =
            crate::screen_narrator::translate("multiplayer.status.version.narration", &["1.12.2"]);
        let motd =
            crate::screen_narrator::translate("multiplayer.status.motd.narration", &["A Server"]);
        assert_eq!(
            narration,
            crate::widgets::join_for_narration(&[&select, &incomp, &version, &motd])
        );
    });
}

#[test]
fn only_discovered_entries_get_lan_authentication() {
    let address = "127.0.0.1:25565";
    let mut screen = Screen::List {
        servers: vec![ServerEntry::new("Saved", address)],
        selected: Some(0),
        save_error: false,
        pings: Arc::default(),
        icons: Arc::default(),
        lan: Scanner::for_tests(vec![crate::lan::discovery::LanGame {
            motd: "LAN".into(),
            address: address.into(),
            join: address.parse().ok(),
        }]),
        scroll: Default::default(),
        held: None,
    };
    for (index, expected_lan, expected_name) in [(0, false, Some("Saved")), (1, true, None)] {
        if let Screen::List { selected, .. } = &mut screen {
            *selected = Some(index);
        }
        let Outcome::Connect {
            address: actual,
            lan,
            server_name,
        } = click(
            &mut screen,
            Some(40),
            0.0,
            0.0,
            (640.0, 480.0),
            Path::new(""),
        )
        else {
            panic!("join did not connect")
        };
        assert_eq!(actual, address);
        assert_eq!(lan, expected_lan);
        assert_eq!(server_name.as_deref(), expected_name);
    }
    let direct = Screen::Direct {
        address: address.into(),
    };
    assert!(matches!(
        direct.confirm(),
        Outcome::Connect { lan: false, .. }
    ));
}

#[test]
fn done_and_join_server_follow_server_address_is_valid_address() {
    let enabled = |screen: &Screen, id: u8| {
        screen
            .buttons(427.0, 240.0)
            .iter()
            .find(|b| b.5 == id)
            .map(|b| b.4)
    };
    for (address, valid) in [
        ("play.example.org:25570", true),
        ("play..example.org", false),
    ] {
        let edit = Screen::Edit {
            index: None,
            name: "Server".into(),
            address: address.into(),
            focus: 1,
            packs: None,
            save_error: false,
        };
        assert_eq!(enabled(&edit, 50), Some(valid), "Done: {address}");
        let direct = Screen::Direct {
            address: address.into(),
        };
        assert_eq!(enabled(&direct, 52), Some(valid), "Join Server: {address}");
        assert_eq!(
            matches!(direct.confirm(), Outcome::Connect { .. }),
            valid,
            "confirm: {address}"
        );
    }
}

#[test]
fn direct_connection_keeps_host_names() {
    for host in ["localhost", "example.org:25566", "abcdefgh", "[::1]:25568"] {
        assert_eq!(direct_address(&format!(" {host} ")), host);
    }
}

#[test]
fn ping_tooltip_follows_only_visible_status_bars_and_current_ping() {
    let servers: Vec<_> = (0..6)
        .map(|i| ServerEntry::new("Test", &format!("server{i}")))
        .collect();
    let mut pings = HashMap::new();
    let size = (427.0, 240.0);
    let hover = |pings: &HashMap<String, Ping>, scroll, cursor| {
        ping_tooltip(&servers, pings, size, scroll, cursor).map(|t| t.plain())
    };
    // The first bar is at (349, 37), with a 10 by 8 hit area.
    assert_eq!(
        hover(&pings, 0.0, (349.0, 37.0)).as_deref(),
        Some("Pinging...")
    );
    pings.insert(
        "server0".into(),
        Ping::Ok {
            motd: Text::empty(),
            players: None,
            player_list: Vec::new(),
            ms: 42,
            version: String::new(),
        },
    );
    assert_eq!(hover(&pings, 0.0, (358.9, 44.9)).as_deref(), Some("42 ms"));
    pings.insert("server1".into(), Ping::Pinging);
    for cursor in [
        (348.9, 37.0),
        (359.0, 37.0),
        (349.0, 36.9),
        (349.0, 45.0),
        (100.0, 40.0),
        (349.0, 32.0),
        (349.0, 181.0),
    ] {
        assert!(hover(&pings, 0.0, cursor).is_none(), "{cursor:?}");
    }
    // Scrolling moves the next row's bars into the same location.
    assert_eq!(
        hover(&pings, 36.0, (349.0, 37.0)).as_deref(),
        Some("Pinging...")
    );
    assert_eq!(hover(&pings, 5.0, (349.0, 34.0)).as_deref(), Some("42 ms"));
    assert!(hover(&pings, 36.0, (349.0, 33.0)).is_none());
    assert!(hover(&pings, 0.0, (349.0, 179.0)).is_none());
    assert!(hover(&pings, 216.0, (349.0, 37.0)).is_none()); // LAN header
    pings.insert(
        "server0".into(),
        Ping::Failed("private connection error".into()),
    );
    assert_eq!(
        hover(&pings, 0.0, (349.0, 37.0)).as_deref(),
        Some("(no connection)")
    );
}

#[test]
fn screens_lay_out_on_whole_gui_pixels_at_any_window_size() {
    // A 1000-pixel-high window at GUI scale 3 is 334 GUI pixels high and
    // a 1281-wide one 427 wide: vanilla's `height / 4` is 83 and
    // `width / 2` 213, never 83.5 and 213.5.
    let direct = Screen::Direct {
        address: "localhost".into(),
    };
    let at = |screen: &Screen, w, h| -> Vec<(f32, f32)> {
        screen.buttons(w, h).iter().map(|b| (b.0, b.1)).collect()
    };
    assert_eq!(at(&direct, 427.0, 334.0), [(113.0, 191.0), (113.0, 215.0)]);
    assert_eq!(at(&direct, 320.0, 240.0), [(60.0, 168.0), (60.0, 192.0)]);
    let friend = Screen::Friend {
        from_title: false,
        code: String::new(),
        relay: String::new(),
        focus: 0,
    };
    assert_eq!(at(&friend, 427.0, 253.0), [(113.0, 177.0), (113.0, 201.0)]);
    let lost = disconnected(Text::empty(), DisconnectBack::ServerList);
    assert_eq!(at(&lost, 427.0, 253.0), [(113.0, 145.0)]);
    // Taller messages push the button down instead of under the text.
    let l1 = disconnected_layout(253.0, 1, false, 0);
    let l6 = disconnected_layout(253.0, 6, false, 0);
    assert!(l6.buttons >= l6.message + 6.0 * 9.0);
    assert!(l1.buttons >= l1.message + 9.0);
    // centeredText: `width / 2 - font.width(text) / 2`.
    assert_eq!(centered_x(427.0, 85.0), 171.0);
    assert_eq!(centered_x(320.0, 84.0), 118.0);
}

#[test]
fn player_list_styles_sample_names_and_counts_the_rest() {
    let players = serde_json::json!({
        "online": 5,
        "sample": [
            {"name": "\u{a7}b\u{a7}lBIT\u{a7}rMADE"},
            {"name": ""},
            {"name": "\u{a7}8\u{2022}\u{a7}r \u{a7}bLobby"},
        ]
    });
    let lines = player_list(&players, 5);
    assert_eq!(lines.len(), 4);
    let plain: Vec<String> = lines.iter().take(3).map(Text::plain).collect();
    assert_eq!(plain, ["BITMADE", "", "\u{2022} Lobby"]);
    assert_eq!(player_list(&players, 3).len(), 3);
    assert!(player_list(&serde_json::json!({"online": 2}), 2).is_empty());
    assert!(player_list(&serde_json::json!({"online": 2, "sample": []}), 2).is_empty());
}

/// A player who isn't listed shows in the reader's language; a player really called that doesn't.
#[test]
fn an_unlisted_player_is_named_in_the_games_language() {
    let players = serde_json::json!({"online": 2, "sample": [
        {"name": "Anonymous Player", "id": "00000000-0000-0000-0000-000000000000"},
        {"name": "Anonymous Player", "id": "00000000-0000-0000-0000-000000000005"},
    ]});
    let lines = player_list(&players, 2);
    assert_eq!(
        lines[0].translation_key(),
        Some("multiplayer.status.anonymous_player")
    );
    assert_eq!(lines[1].translation_key(), None);
}

#[test]
fn player_list_tooltip_covers_only_the_player_count() {
    let servers = vec![ServerEntry::new("Test", "server0")];
    let size = (427.0, 240.0);
    let mut pings = HashMap::new();
    let hover = |pings: &HashMap<String, Ping>, cursor| {
        player_list_tooltip(&servers, pings, size, 0.0, cursor, |_| 20.0)
            .map(|l| l.iter().map(Text::plain).collect::<Vec<_>>())
    };
    assert!(hover(&pings, (324.0, 37.0)).is_none());
    let ok = |player_list| Ping::Ok {
        motd: Text::empty(),
        players: Some((0, 500)),
        player_list,
        ms: 1,
        version: String::new(),
    };
    pings.insert("server0".into(), ok(vec![Text::literal("Lobby")]));
    // The 20-wide count ends 5 pixels left of the bars at (349, 37).
    for cursor in [(324.0, 37.0), (343.9, 44.9)] {
        assert_eq!(hover(&pings, cursor), Some(vec!["Lobby".to_owned()]));
    }
    for cursor in [
        (323.9, 37.0),
        (344.0, 37.0),
        (324.0, 36.9),
        (324.0, 45.0),
        (349.0, 37.0),
    ] {
        assert!(hover(&pings, cursor).is_none(), "{cursor:?}");
    }
    pings.insert("server0".into(), ok(Vec::new()));
    assert!(hover(&pings, (324.0, 37.0)).is_none());
}

#[test]
fn the_lan_header_follows_the_saved_servers() {
    let all: Vec<Row> = rows(2, 1).collect();
    assert_eq!(
        all,
        [Row::Server(0), Row::Server(1), Row::LanHeader, Row::Lan(0)]
    );
    // No saved servers: the list is the scanning header alone.
    assert_eq!(rows(0, 0).collect::<Vec<_>>(), [Row::LanHeader]);
    assert_eq!(content_height(0, 0), 40.0);
}

#[test]
fn rows_sit_two_pixels_under_the_header_and_scroll_with_the_list() {
    // 427x240 GUI: the list spans 33..180, rows 305 wide from x 61.
    let size = (427.0, 240.0);
    assert_eq!(list_area(size.0, size.1), (33.0, 180.0, 61.0));
    assert_eq!(row_at(3, 0, (100.0, 35.0), size, 0.0), Some(Row::Server(0)));
    assert_eq!(row_at(3, 0, (100.0, 70.9), size, 0.0), Some(Row::Server(0)));
    assert_eq!(row_at(3, 0, (100.0, 71.0), size, 0.0), Some(Row::Server(1)));
    assert_eq!(
        row_at(3, 0, (100.0, 35.0), size, 36.0),
        Some(Row::Server(1))
    );
    assert_eq!(
        row_at(3, 0, (100.0, 143.0), size, 0.0),
        Some(Row::LanHeader)
    );
    assert_eq!(row_at(3, 0, (60.0, 40.0), size, 0.0), None);
    assert_eq!(row_at(3, 0, (100.0, 32.0), size, 0.0), None);
}

#[test]
fn saved_row_hover_uses_the_visible_part_of_the_drawn_rect() {
    let server = ServerEntry::new("Example", "127.0.0.1");
    // At high GUI scale the window can be narrower than the row. A scrolled
    // row can touch either list edge or lie entirely behind the header.
    let viewport = (33.0, 180.0, 270.0);
    let top = [-17.0, 25.0, ROW_WIDTH, ROW_HEIGHT];
    let clip = |rect, mouse| SavedServerRow::visible(&server, rect, viewport, mouse);
    let row = clip(top, (0.0, 33.0)).unwrap();
    assert_eq!(row.rect, top);
    assert_eq!(row.visible_rect, [0.0, 33.0, 270.0, 28.0]);
    assert_eq!(row.mouse, Some([0.0, 33.0]));
    assert!(clip(top, (1.0, 32.9)).unwrap().mouse.is_none());
    assert!(clip(top, (270.0, 33.0)).unwrap().mouse.is_none());
    assert!(clip([-17.0, -3.0, ROW_WIDTH, ROW_HEIGHT], (1.0, 33.0)).is_none());
    let bottom = [-17.0, 169.0, ROW_WIDTH, ROW_HEIGHT];
    assert_eq!(
        clip(bottom, (1.0, 179.9)).unwrap().visible_rect,
        [0.0, 169.0, 270.0, 11.0]
    );
    assert!(clip(bottom, (1.0, 180.0)).unwrap().mouse.is_none());
}

#[test]
fn title_screen_pings_servers_before_the_list_opens() {
    let dir = tempfile::tempdir().unwrap();
    let saves = dir.path().join("player/saves");
    std::fs::create_dir_all(&saves).unwrap();
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap().to_string();
    std::fs::write(
        servers_file(&saves),
        server_file_bytes(&[("Server", &address)], false),
    )
    .unwrap();
    let mut title = crate::title::Title::new(saves, dir.path(), "");
    title.skip_multiplayer_warning = true;

    title.poll_backup();
    // Hang up on the status ping and its legacy fallback. Later pings connect but
    // get no answer, so only the title's own ping can settle the row below.
    let (sent, accepted) = std::sync::mpsc::channel();
    let server = listener.try_clone().unwrap();
    std::thread::spawn(move || {
        for _ in 0..2 {
            drop(server.accept().unwrap());
            sent.send(()).unwrap();
        }
    });
    for _ in 0..2 {
        accepted.recv_timeout(Duration::from_secs(10)).unwrap();
    }
    let known = title.known_pings.clone().unwrap();
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while matches!(known.lock().unwrap()[&address], Ping::Pinging) {
        assert!(
            std::time::Instant::now() < deadline,
            "the ping never settled"
        );
        std::thread::yield_now();
    }

    title.open_server_list();
    let crate::title::Mode::Multiplayer(Screen::List { pings, .. }) = &title.mode else {
        panic!("expected the server list");
    };
    assert!(matches!(pings.lock().unwrap()[&address], Ping::Failed(_)));
    // Refresh asks again from the start.
    title.refresh_servers();
    let crate::title::Mode::Multiplayer(Screen::List { pings, .. }) = &title.mode else {
        panic!("expected the server list");
    };
    assert!(matches!(pings.lock().unwrap()[&address], Ping::Pinging));
    assert!(Arc::ptr_eq(title.known_pings.as_ref().unwrap(), pings));
}

#[test]
fn an_online_session_pings_only_once_its_account_allows_multiplayer() {
    let dir = tempfile::tempdir().unwrap();
    let saves = dir.path().join("player/saves");
    std::fs::create_dir_all(&saves).unwrap();
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap().to_string();
    std::fs::write(
        servers_file(&saves),
        server_file_bytes(&[("Server", &address)], false),
    )
    .unwrap();
    let mut title = crate::title::Title::new(saves, dir.path(), "");
    let mut status = crate::ban_notice::AccountStatus::default();
    status.properties.servers_allowed = false;

    title.prefetch_server_pings(true, None);
    title.prefetch_server_pings(true, Some(status.clone()));
    assert!(title.known_pings.is_none());
    listener.set_nonblocking(true).unwrap();
    assert!(listener.accept().is_err());

    listener.set_nonblocking(false).unwrap();
    status.properties.servers_allowed = true;
    title.prefetch_server_pings(true, Some(status.clone()));
    let started = title.known_pings.clone().unwrap();
    listener.accept().unwrap();
    title.prefetch_server_pings(true, Some(status));
    assert!(Arc::ptr_eq(title.known_pings.as_ref().unwrap(), &started));
}

#[test]
fn server_list_keeps_readable_rows_when_one_row_is_invalid() {
    let dir = tempfile::tempdir().unwrap();
    let saves = dir.path().join("player/saves");
    std::fs::create_dir_all(&saves).unwrap();
    let file = servers_file(&saves);
    let original = server_file_bytes(&[("Readable", "readable.example")], true);
    std::fs::write(&file, &original).unwrap();

    let screen = Screen::list(&saves);
    assert!(matches!(
        &screen,
        Screen::List {
            save_error: true,
            servers,
            ..
        } if servers.iter().map(|s| s.name.as_str()).collect::<Vec<_>>() == ["Readable"]
    ));
    assert_eq!(std::fs::read(file).unwrap(), original);
}

#[test]
fn server_list_clears_save_error_after_successful_move_drag_shift_and_delete() {
    let (_dir, saves, file) = server_list_with_save_error();
    let mut screen = Screen::list(&saves);
    std::fs::write(
        &file,
        server_file_bytes(&[("a", "a.example"), ("b", "b.example")], false),
    )
    .unwrap();
    if let Screen::List { selected, .. } = &mut screen {
        *selected = Some(0);
    }
    assert!(screen.move_selected(true, &saves));
    assert!(matches!(
        &screen,
        Screen::List {
            save_error: false,
            ..
        }
    ));

    let (_dir, saves, file) = server_list_with_save_error();
    let mut screen = Screen::list(&saves);
    std::fs::write(
        &file,
        server_file_bytes(&[("a", "a.example"), ("b", "b.example")], false),
    )
    .unwrap();
    if let Screen::List { selected, .. } = &mut screen {
        *selected = Some(0);
    }
    assert!(screen.arrow(false, true, (427.0, 240.0), &saves));
    assert!(matches!(
        &screen,
        Screen::List {
            save_error: false,
            ..
        }
    ));

    let (_dir, saves, file) = server_list_with_save_error();
    let mut screen = Screen::list(&saves);
    std::fs::write(
        &file,
        server_file_bytes(&[("a", "a.example"), ("b", "b.example")], false),
    )
    .unwrap();
    screen.click(None, 130.0, 47.0, (427.0, 240.0), &saves);
    screen.drag(83.0, (427.0, 240.0));
    screen.release(&saves);
    assert!(matches!(
        &screen,
        Screen::List {
            save_error: false,
            ..
        }
    ));

    let (_dir, saves, file) = server_list_with_save_error();
    let mut screen = Screen::list(&saves);
    std::fs::write(
        &file,
        server_file_bytes(&[("a", "a.example"), ("b", "b.example")], false),
    )
    .unwrap();
    if let Screen::List { selected, .. } = &mut screen {
        *selected = Some(1);
    }
    click(&mut screen, Some(44), 0.0, 0.0, (427.0, 240.0), &saves);
    click(&mut screen, Some(58), 0.0, 0.0, (427.0, 240.0), &saves);
    assert!(matches!(
        &screen,
        Screen::List {
            save_error: false,
            ..
        }
    ));
}

#[test]
fn loading_dots_step_every_300_ms() {
    let frames: Vec<&str> = [0, 299, 300, 600, 900, 1200]
        .map(crate::ui::loading_dots)
        .to_vec();
    assert_eq!(
        frames,
        ["O o o", "O o o", "o O o", "o o O", "o O o", "O o o"]
    );
}

#[test]
fn player_count_is_dark_gray_with_gray_numbers() {
    assert_eq!(
        Ping::player_count(Some((3, 20))).component(),
        serde_json::json!({
            "translate": "multiplayer.status.player_count",
            "with": [{"text": "3", "color": "gray"}, {"text": "20", "color": "gray"}],
            "color": "dark_gray",
        })
    );
    assert_eq!(
        Ping::player_count(None).component(),
        serde_json::json!({"translate": "multiplayer.status.unknown", "color": "dark_gray"})
    );
}

fn png(width: u32, height: u32) -> Vec<u8> {
    let mut out = Vec::new();
    let mut encoder = png::Encoder::new(&mut out, width, height);
    encoder.set_color(png::ColorType::Rgba);
    let mut writer = encoder.write_header().unwrap();
    writer
        .write_image_data(&vec![200; (width * height * 4) as usize])
        .unwrap();
    writer.finish().unwrap();
    out
}

/// `ServerList.saveSingleServer`: only the joined row's entry (first by
/// name and address, else a hidden one by address) takes the joined
/// server's icon; a packet icon validation refuses (which `Optional.map`
/// turns into no icon at all) and a packet with no icon both leave the
/// stored one.
#[test]
fn a_joined_servers_icon_replaces_only_its_entrys_icon() {
    let dir = std::env::temp_dir().join(format!("horizon-mp-server-data-{}", std::process::id()));
    let saves = dir.join("saves");
    std::fs::create_dir_all(&saves).unwrap();
    let file = servers_file(&saves);
    let shown = vec![
        ServerEntry {
            icon: Some("first".into()),
            ..ServerEntry::new("First", "example.org")
        },
        ServerEntry {
            icon: Some("second".into()),
            ..ServerEntry::new("Second", "example.org")
        },
    ];
    let hidden = vec![ServerEntry {
        icon: Some("hidden".into()),
        ..ServerEntry::new("Minecraft Server", "direct.example")
    }];
    servers::save_all(&file, &shown, &hidden).unwrap();
    let icon = png(64, 64);
    save_server_icon(&saves, "example.org", Some("Second"), Some(&icon));
    let (shown, hidden) = servers::load_all(&file);
    let encoded = crate::lan::base64(&icon);
    assert_eq!(shown[0].icon.as_deref(), Some("first"));
    assert_eq!(shown[1].icon.as_deref(), Some(encoded.as_str()));
    assert_eq!(hidden[0].icon.as_deref(), Some("hidden"));

    // No icon in the packet: nothing changes. An icon validation
    // refuses: `validateIcon` returns null and `Optional.map` yields no
    // icon, so the stored one stays too.
    save_server_icon(&saves, "example.org", Some("Second"), None);
    let (shown, _) = servers::load_all(&file);
    assert_eq!(shown[1].icon.as_deref(), Some(encoded.as_str()));
    save_server_icon(&saves, "example.org", Some("Second"), Some(b"not a png"));
    let (shown, _) = servers::load_all(&file);
    assert_eq!(shown[1].icon.as_deref(), Some(encoded.as_str()));

    // A named lookup matches the hidden entry by name and address
    // too: a hidden entry with only the address matching is not the
    // joined row, so its icon stays.
    save_server_icon(
        &saves,
        "direct.example",
        Some("Not Minecraft Server"),
        Some(&icon),
    );
    let (_, hidden) = servers::load_all(&file);
    assert_eq!(hidden[0].icon.as_deref(), Some("hidden"));

    // A direct join (no row name) reaches the hidden entry by address.
    save_server_icon(&saves, "direct.example", None, Some(&icon));
    let (_, hidden) = servers::load_all(&file);
    assert_eq!(hidden[0].icon.as_deref(), Some(encoded.as_str()));
    std::fs::remove_dir_all(&dir).unwrap();
}

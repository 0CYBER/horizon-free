/// `server_chat`'s replies reach the sender alone, as system chat, whether
/// or not the message goes out; a canceled message reaches nobody.
#[test]
#[ignore = "daily"]
fn server_chat_replies_reach_the_sender_alone() {
    use super::super::native_entity_refs::tests::with_game;
    use horizon_client::lan::hub::{HubConfig, chat::ChatMessage};
    use horizon_client::lan::{NetConfig, Out};
    use horizon_client::text::Text;
    use horizon_protocol::packets::configuration::ClientInformation;
    use mod_api::{Flow, Hooks, ServerChatEvent, ServerHost};

    struct Replier;
    #[mod_api::__subscriptions]
    impl Hooks for Replier {
        fn server_chat(&self, _host: &mut dyn ServerHost, event: &mut ServerChatEvent<'_>) -> Flow {
            event
                .replies
                .push(mod_api::Text::literal(format!("heard {}", event.raw_text)));
            if event.raw_text == "secret" {
                Flow::Cancel
            } else {
                Flow::Continue
            }
        }
    }
    let mods: mod_api::Mods = vec![mod_api::ModEntry::new("replier", Box::new(Replier))].into();
    mod_platform::testing::with_mods(mods, || {
        with_game(|game| {
            let settings = super::LanSettings {
                port: 0,
                guest_commands: false,
                force_game_mode: false,
            };
            let net = NetConfig {
                listen: false,
                announce: false,
                lod_distance: 0,
                ..NetConfig::lan(0, String::new(), 3)
            };
            let config = HubConfig {
                default_game_mode: 0,
                guest_commands: false,
                force_game_mode: false,
                hardcore: false,
                view_distance: 2,
                simulation_distance: 2,
                dimension: game.dim.id().to_owned(),
                allow_flight: true,
                seed: 0,
                max_players: 3,
                integrated: true,
                levels: game.level_shapes.clone(),
                level_seeds: game.levels.runtime.seeds(),
            };
            game.lan_host(settings, net, config).unwrap();
            let mut join = |conn: u32| {
                let (tx, rx) = mpsc::channel();
                let mut guest = Guest::new(
                    Joined {
                        conn,
                        uuid: conn as u128,
                        name: format!("guest{conn}"),
                        properties: Vec::new(),
                        info: ClientInformation::new(8),
                        brand: String::new(),
                        sender: PlayerSender::new(tx, Arc::default()),
                        latency: Arc::new(AtomicI32::new(0)),
                        address: "127.0.0.1:1".parse().unwrap(),
                        expected: false,
                    },
                    conn as i32,
                    [0.5, 64.0, 0.5],
                    2,
                );
                guest.placed = true;
                game.lan.as_mut().unwrap().hub.guests.push(guest);
                rx
            };
            let (sender, other) = (join(12), join(13));
            // The chat packets each guest got, in order.
            let received = |rx: &mpsc::Receiver<Out>| {
                let mut seen = Vec::new();
                while let Ok(out) = rx.try_recv() {
                    let bodies = match out {
                        Out::Packet(body) => vec![body],
                        Out::Packets(bodies) => bodies,
                        Out::Disconnect(_) => continue,
                    };
                    for body in bodies {
                        let mut reader = horizon_protocol::buf::Reader::new(&body);
                        let id = reader.varint().unwrap();
                        match play::Clientbound::decode(id, reader.rest()) {
                            Ok(play::Clientbound::SystemChat(chat)) => seen.push(format!(
                                "system {}",
                                horizon_client::component::name_text(&chat.content).plain()
                            )),
                            Ok(play::Clientbound::PlayerChat(_)) => seen.push("player".to_owned()),
                            _ => {}
                        }
                    }
                }
                seen
            };
            received(&sender);
            received(&other);
            let say = |game: &mut super::Game<'_>, content: &str| {
                let message = ChatMessage {
                    sender: 12,
                    index: 0,
                    signature: None,
                    content: content.to_owned(),
                    timestamp: 0,
                    salt: 0,
                    last_seen: Vec::new(),
                    unsigned_content: None,
                };
                let bound = play::ChatTypeBound {
                    chat_type: play::ChatTypeHolder::Registry(0),
                    name: horizon_client::lan::data::component_nbt(
                        &Text::literal("guest12").component(),
                    ),
                    target: None,
                };
                let event = HostEvent::ChatSubmitted {
                    message: Box::new(message),
                    bound: Box::new(bound),
                    name: "guest12".into(),
                };
                let host = game.lan.take().unwrap();
                game.lan = game.lan_process_events(host, [event], &[], [0.5, 64.0, 0.5]);
            };

            say(game, "secret");
            assert_eq!(received(&sender), ["system heard secret"]);
            assert!(received(&other).is_empty());

            say(game, "hello");
            assert_eq!(received(&sender), ["system heard hello", "player"]);
            assert_eq!(received(&other), ["player"]);
        });
    });
}

/// What a login announcement heard, in order: false for the joined
/// client information, true for the login itself.
struct LoginHeard(std::sync::Arc<std::sync::Mutex<Vec<bool>>>);
#[mod_api::__subscriptions]
impl mod_api::Hooks for LoginHeard {
    fn client_information_updated(
        &self,
        _: &mut dyn mod_api::ServerHost,
        _: &mut mod_api::ClientInformationUpdatedEvent<'_>,
    ) {
        self.0.lock().unwrap().push(false);
    }
    fn player_logged_in(
        &self,
        _: &mut dyn mod_api::ServerHost,
        _: &mut mod_api::PlayerLoggedInEvent<'_>,
    ) {
        self.0.lock().unwrap().push(true);
    }
}

/// A deferred join's login announcements are held while its spawn
/// search waits and fire exactly once when the placement lands
/// (`announce_login`'s client-information hook, then the login).
#[test]
#[ignore = "daily"]
fn a_deferred_join_announces_its_login_once_when_placed() {
    let heard = Arc::new(Mutex::new(Vec::new()));
    let mods: mod_api::Mods = vec![mod_api::ModEntry::new(
        "login_count",
        Box::new(LoginHeard(heard.clone())),
    )]
    .into();
    mod_platform::testing::with_mods(mods, || {
        crate::game::native_guest_turn_tests::with_guests(|game| {
            game.lan
                .as_mut()
                .unwrap()
                .hub
                .update_guest(13, |g| g.placed = false)
                .unwrap();
            let host = game.lan.take().unwrap();
            game.lan =
                game.lan_process_events(host, [HostEvent::Joined(13)], &[], [1000.5, 64.0, 1000.5]);
            assert_eq!(game.pending_spawns.len(), 1, "the spawn search waits");
            assert!(!game.lan.as_ref().unwrap().hub.guest(13).unwrap().placed);
            assert!(
                heard.lock().unwrap().is_empty(),
                "no login announcements while the spawn waits"
            );
            for x in 59..=65 {
                for z in 59..=65 {
                    game.streaming
                        .insert_remote(&mut game.world, horizon_client::chunk::Chunk::empty(x, z));
                }
            }
            let host = game.lan.take().unwrap();
            game.lan = game.lan_process_events(host, [], &[], [1000.5, 64.0, 1000.5]);
            assert!(game.lan.as_ref().unwrap().hub.guest(13).unwrap().placed);
            assert_eq!(*heard.lock().unwrap(), [false, true]);
            let host = game.lan.take().unwrap();
            game.lan = game.lan_process_events(host, [], &[], [1000.5, 64.0, 1000.5]);
            assert_eq!(
                *heard.lock().unwrap(),
                [false, true],
                "the resumed join is not announced twice"
            );
        });
    });
}

/// A line read before an earlier one of the same batch got its sender kicked goes nowhere:
/// `server_chat` hears only the first.
#[test]
#[ignore = "daily"]
fn chat_read_before_a_kick_goes_nowhere() {
    use horizon_client::lan::hub::chat::ChatMessage;
    use mod_api::{Flow, Hooks, ServerChatEvent, ServerHost};

    /// Keeps what it hears and kicks whoever says "slur".
    struct Kicker(Arc<Mutex<Vec<String>>>);
    #[mod_api::__subscriptions]
    impl Hooks for Kicker {
        fn server_chat(&self, host: &mut dyn ServerHost, event: &mut ServerChatEvent<'_>) -> Flow {
            self.0.lock().unwrap().push(event.raw_text.to_owned());
            if event.raw_text == "slur" {
                let player = host.player(event.player).unwrap();
                assert_eq!(
                    player.disconnect(host, mod_api::Text::literal("slurs")),
                    Ok(true)
                );
                return Flow::Cancel;
            }
            Flow::Continue
        }
    }
    let heard = Arc::new(Mutex::new(Vec::new()));
    let mods: mod_api::Mods = vec![mod_api::ModEntry::new(
        "kicker",
        Box::new(Kicker(heard.clone())),
    )]
    .into();
    mod_platform::testing::with_mods(mods, || {
        super::super::native_guest_turn_tests::with_guests(|game| {
            let said = |content: &str| HostEvent::ChatSubmitted {
                message: Box::new(ChatMessage {
                    sender: 12,
                    index: 0,
                    signature: None,
                    content: content.to_owned(),
                    timestamp: 0,
                    salt: 0,
                    last_seen: Vec::new(),
                    unsigned_content: None,
                }),
                bound: Box::new(play::ChatTypeBound {
                    chat_type: play::ChatTypeHolder::Registry(0),
                    name: horizon_core::nbt::Tag::String("guest12".into()),
                    target: None,
                }),
                name: "guest12".into(),
            };
            let host = game.lan.take().unwrap();
            game.lan =
                game.lan_process_events(host, [said("slur"), said("hello")], &[], [0.5, 64.0, 0.5]);
            assert_eq!(*heard.lock().unwrap(), ["slur"]);
        });
    });
}

/// `PlayerList.placeNewPlayer` on an integrated server: the joined
/// guest is added to the nameToIdCache (and `usercache.json` saved),
/// and a guest the cache knew under another name is announced to the
/// guests already in as renamed. The cache is the one
/// `integrated_open` loads and `stop_integrated` clears, so the test
/// goes through those helpers; `USER_CACHE` is process-wide, and an
/// integrated server started or stopped by another test in this
/// binary would replace or clear it under this fixture, so it runs
/// alone in a fresh process.
#[test]
#[ignore = "daily"]
fn a_lan_join_fills_the_user_cache() {
    if crate::game::native_entity_refs::tests::run_fresh_cases(
        "game::lan::tests::a_lan_join_fills_the_user_cache",
        "HORIZON_LAN_USER_CACHE_JOIN",
        &["join"],
    ) {
        return;
    }
    use horizon_client::lan::Out;
    use horizon_protocol::packets::configuration::ClientInformation;
    use std::sync::atomic::AtomicUsize;

    super::super::native_guest_turn_tests::with_guests(|game| {
        crate::game::native_entity_refs::tests::load_join_area(game);
        let dir =
            std::env::temp_dir().join(format!("hz-integrated-usercache-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("usercache.json");
        // UUID 12345 under its former name.
        std::fs::write(
            &file,
            r#"[{"uuid":"00000000-0000-0000-0000-000000003039","name":"OldName","expiresOn":"2099-01-01 00:00:00 +0000"}]"#,
        )
        .unwrap();
        // `integrated_open`'s load: the game directory's cache, installed.
        crate::game::dedicated::load_integrated_user_cache(&dir);
        assert_eq!(
            crate::game::dedicated::cached_user_by_id(12345).map(|u| u.name),
            Some("OldName".to_owned())
        );

        let (tx12, rx12) = mpsc::channel();
        let (tx20, _rx20) = mpsc::channel();
        let host = game.lan.as_mut().unwrap();
        let i = host.hub.guests.iter().position(|g| g.conn == 12).unwrap();
        host.hub
            .guests
            .update(i, |g| g.sender = PlayerSender::new(tx12, Arc::default()));
        host.hub.guests.push(Guest::new(
            Joined {
                conn: 20,
                uuid: 12345,
                name: "NewName".into(),
                properties: Vec::new(),
                info: ClientInformation::new(8),
                brand: String::new(),
                sender: PlayerSender::new(tx20, Arc::new(AtomicUsize::new(0))),
                latency: Arc::new(AtomicI32::new(0)),
                address: "127.0.0.1:1".parse().unwrap(),
                expected: false,
            },
            20,
            [0.5, 64.0, 0.5],
            2,
        ));

        // A new player's spawn search waits for its candidate chunks
        // (`ServerPlayer.adjustSpawnLocation`'s `managedBlock`): load
        // the chunks around the suggestion so this join places at once
        // (the waiting itself is pinned by
        // `a_deferred_join_announces_its_login_once_when_placed`).
        for x in -2..=2 {
            for z in -2..=2 {
                game.streaming
                    .insert_remote(&mut game.world, horizon_client::chunk::Chunk::empty(x, z));
            }
        }
        let host = game.lan.take().unwrap();
        game.lan = game.lan_process_events(host, [HostEvent::Joined(20)], &[], [0.5, 64.0, 0.5]);

        // The join added the new name and saved the file.
        let saved = std::fs::read_to_string(&file).unwrap();
        assert!(saved.contains(r#""name":"NewName""#), "{saved}");
        assert_eq!(
            crate::game::dedicated::cached_user_by_id(12345).map(|u| u.name),
            Some("NewName".to_owned())
        );
        // The guest already in hears of the rename.
        let mut heard = Vec::new();
        for out in rx12.try_iter() {
            let bodies = match out {
                Out::Packet(body) => vec![body],
                Out::Packets(bodies) => bodies,
                Out::Disconnect(_) => continue,
            };
            for body in bodies {
                let mut reader = horizon_protocol::buf::Reader::new(&body);
                if let Ok(id) = reader.varint()
                    && let Ok(play::Clientbound::SystemChat(chat)) =
                        play::Clientbound::decode(id, reader.rest())
                {
                    heard.push(horizon_client::component::name_text(&chat.content).plain());
                }
            }
        }
        assert!(
            heard
                .iter()
                .any(|line| line.contains("NewName") && line.contains("OldName")),
            "{heard:?}"
        );

        // `stop_integrated`'s clear: the cache goes with the server.
        crate::game::dedicated::clear_user_cache();
        assert!(crate::game::dedicated::cached_user_by_id(12345).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    });
}

/// What guest 13 is relayed of guest 12's chat lines `said` in one batch, with `mods` loaded:
/// the content of each player chat packet that reaches it.
fn relayed_to_another(mods: mod_api::Mods, said: &[&str]) -> Vec<String> {
    use horizon_client::lan::Out;
    use horizon_client::lan::hub::chat::ChatMessage;
    let mut relayed = Vec::new();
    mod_platform::testing::with_mods(mods, || {
        super::super::native_guest_turn_tests::with_guests(|game| {
            let (tx, rx) = mpsc::channel();
            let host = game.lan.as_mut().unwrap();
            let i = host.hub.guests.iter().position(|g| g.conn == 13).unwrap();
            host.hub
                .guests
                .update(i, |g| g.sender = PlayerSender::new(tx, Arc::default()));
            let events = said.iter().map(|content| HostEvent::ChatSubmitted {
                message: Box::new(ChatMessage {
                    sender: 12,
                    index: 0,
                    signature: None,
                    content: (*content).to_owned(),
                    timestamp: 0,
                    salt: 0,
                    last_seen: Vec::new(),
                    unsigned_content: None,
                }),
                bound: Box::new(play::ChatTypeBound {
                    chat_type: play::ChatTypeHolder::Registry(0),
                    name: horizon_core::nbt::Tag::String("guest12".into()),
                    target: None,
                }),
                name: "guest12".into(),
            });
            let host = game.lan.take().unwrap();
            game.lan = game.lan_process_events(host, events, &[], [0.5, 64.0, 0.5]);
            for out in rx.try_iter() {
                let bodies = match out {
                    Out::Packet(body) => vec![body],
                    Out::Packets(bodies) => bodies,
                    Out::Disconnect(_) => continue,
                };
                for body in bodies {
                    let mut reader = horizon_protocol::buf::Reader::new(&body);
                    let id = reader.varint().unwrap();
                    if let Ok(play::Clientbound::PlayerChat(chat)) =
                        play::Clientbound::decode(id, reader.rest())
                    {
                        relayed.push(chat.content);
                    }
                }
            }
        });
    });
    relayed
}

/// A line whose `server_chat` message is not a valid text (deeper than 512 nodes) is dropped,
/// not relayed as typed: a filter that broke its text never lets the line through.
#[test]
#[ignore = "daily"]
fn a_line_a_listener_left_invalid_goes_nowhere() {
    use mod_api::{Flow, Hooks, ServerChatEvent, ServerHost};
    struct Deepens;
    #[mod_api::__subscriptions]
    impl Hooks for Deepens {
        fn server_chat(&self, _host: &mut dyn ServerHost, event: &mut ServerChatEvent<'_>) -> Flow {
            if event.raw_text == "deep" {
                let mut text = mod_api::Text::literal("leaf");
                for _ in 1..513 {
                    text = mod_api::Text::literal("parent").append(text);
                }
                *event.message = text;
            }
            Flow::Continue
        }
    }
    let mods: mod_api::Mods = vec![mod_api::ModEntry::new("deepens", Box::new(Deepens))].into();
    assert_eq!(relayed_to_another(mods, &["deep", "hello"]), ["hello"]);
}

/// A `server_chat` listener that panics drops its line, as a cancel, and the server goes on:
/// the next line of the batch is relayed.
#[test]
#[ignore = "daily"]
fn a_line_whose_listener_panics_goes_nowhere_and_the_batch_goes_on() {
    use mod_api::{Flow, Hooks, ServerChatEvent, ServerHost};
    struct Panics;
    #[mod_api::__subscriptions]
    impl Hooks for Panics {
        fn server_chat(&self, _host: &mut dyn ServerHost, event: &mut ServerChatEvent<'_>) -> Flow {
            assert_ne!(event.raw_text, "boom", "a broken filter");
            Flow::Continue
        }
    }
    let mods: mod_api::Mods = vec![mod_api::ModEntry::new("panics", Box::new(Panics))].into();
    assert_eq!(relayed_to_another(mods, &["boom", "hello"]), ["hello"]);
}

/// A guest who left takes its menu owners with it: the hub's leave event (`HostEvent::Left`)
/// removes them with the play state, and another guest's stay.
#[test]
#[ignore = "daily"]
fn a_guest_who_left_has_no_menu_owners() {
    use super::super::transactions::decision::{
        Admission,
        engine::{Owner, Target},
    };
    use horizon_client::menu::{Kind, Menu};
    super::super::native_guest_turn_tests::with_guests(|game| {
        let host = game.lan.as_mut().unwrap();
        for conn in [12, 13] {
            *host.menus.entry(conn).or_default().crafting.inventory =
                Some(Box::new(Menu::new(Kind::Inventory)));
            host.play.entry(conn).or_default();
        }
        // The hub takes a guest out of its list before it reports the leave.
        let guest = host.hub.guests.remove(0);
        assert_eq!(guest.conn, 12);
        let event = host.hub.leave_event(guest);
        let host = game.lan.take().unwrap();
        game.lan = game.lan_process_events(host, [event], &[], [0.5, 64.0, 0.5]);
        let host = game.lan.as_ref().unwrap();
        assert!(!host.menus.contains_key(&12));
        assert!(!host.play.contains_key(&12));
        assert!(host.menus.contains_key(&13));
        assert!(matches!(
            Target::admit(game, 12, Owner::Inventory),
            Err(Admission::MissingHolder)
        ));
        assert!(Target::admit(game, 13, Owner::Inventory).is_ok());
    });
}

#[test]
#[ignore = "daily"]
fn a_pending_logout_blocks_inventory_edits_during_autosave_completion() {
    use horizon_client::items::ItemStack;
    use mod_api::{
        Hooks, PlayerInventoryError, PlayerInventoryKind, PlayerInventoryMove,
        PlayerSaveToFileEvent, ServerHost,
    };
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn assert_unavailable(host: &mut dyn ServerHost, request: &PlayerInventoryMove) {
        assert!(matches!(
            host.server_player_inventory(12, PlayerInventoryKind::Player),
            Err(PlayerInventoryError::LoggingIn)
        ));
        assert_eq!(
            host.server_move_inventory_stack(request),
            Err(PlayerInventoryError::LoggingIn)
        );
    }

    struct Probe {
        calls: Arc<AtomicUsize>,
        request: PlayerInventoryMove,
    }

    #[mod_api::__subscriptions]
    impl Hooks for Probe {
        fn player_save_to_file(
            &self,
            host: &mut dyn ServerHost,
            event: &mut PlayerSaveToFileEvent<'_>,
        ) {
            if event.player == 12 {
                assert_unavailable(host, &self.request);
                self.calls.fetch_add(1, Ordering::Relaxed);
            }
        }
    }

    super::super::native_guest_turn_tests::with_guests(|game| {
        let dir = tempfile::tempdir().unwrap();
        game.world_root = dir.path().to_owned();
        let apple = ItemStack::new("minecraft:apple", 1);
        let bread = ItemStack::new("minecraft:bread", 2);
        let (request, final_stack) = {
            let hub = &mut game.lan.as_mut().unwrap().hub;
            hub.update_guest(12, |g| g.inventory[0] = Some(apple));
            hub.update_guest(13, |g| g.inventory[0] = Some(bread.clone()));
            let g = hub.guest(12).unwrap();
            game.player_autosaves.enqueue(g, &game.world_root);
            let source = game
                .server_player_inventory(13, PlayerInventoryKind::Player)
                .unwrap();
            (
                PlayerInventoryMove::new(
                    (13, PlayerInventoryKind::Player, 0),
                    source.slots[0].clone().unwrap(),
                    (12, PlayerInventoryKind::Player),
                ),
                source.slots[0].clone().unwrap(),
            )
        };

        let hub = &mut game.lan.as_mut().unwrap().hub;
        hub.update_guest(12, |g| g.inventory[0] = Some(bread));
        let guest = hub.guests.remove(0);
        let event = hub.leave_event(guest);
        assert_unavailable(game, &request);

        let calls = Arc::new(AtomicUsize::new(0));
        let mods: mod_api::Mods = vec![mod_api::ModEntry::new(
            "inventory_logout",
            Box::new(Probe {
                calls: calls.clone(),
                request,
            }),
        )]
        .into();
        mod_platform::testing::with_mods(mods, || {
            let host = game.lan.take().unwrap();
            game.lan = game.lan_process_events(host, [event], &[], [0.5, 64.0, 0.5]);
        });

        assert_eq!(calls.load(Ordering::Relaxed), 2);
        let snapshot = game
            .server_player_inventory(12, PlayerInventoryKind::Player)
            .unwrap();
        assert!(!snapshot.online);
        assert_eq!(snapshot.slots[0], Some(final_stack.clone()));
        let source = game
            .server_player_inventory(13, PlayerInventoryKind::Player)
            .unwrap();
        assert_eq!(source.slots[0], Some(final_stack));
    });
}

#[test]
#[ignore = "daily"]
fn a_failed_logout_save_blocks_offline_inventory_until_a_successful_save() {
    use super::super::{
        native_guest_turn_tests::with_guests, native_player_death::tests::new_guest,
    };
    use horizon_client::{items::ItemStack, lan::playerdata};
    use mod_api::{PlayerInventoryError, PlayerInventoryKind, PlayerInventoryMove};

    fn leave(game: &mut super::Game<'_>, conn: u32) {
        let mut host = game.lan.take().unwrap();
        let index = host.hub.guests.connection_index(conn).unwrap();
        let guest = host.hub.guests.remove(index);
        let event = host.hub.leave_event(guest);
        game.lan = game.lan_process_events(host, [event], &[], [0.5, 64.0, 0.5]);
    }

    with_guests(|game| {
        let dir = tempfile::tempdir().unwrap();
        game.world_root = dir.path().to_owned();
        let kind = PlayerInventoryKind::Player;
        let file = playerdata::path(dir.path(), 12);
        let hub = &mut game.lan.as_mut().unwrap().hub;
        hub.update_guest(12, |g| {
            g.inventory[0] = Some(ItemStack::new("minecraft:apple", 1));
        });
        assert!(playerdata::save(hub.guest(12).unwrap(), dir.path()));
        let stale = std::fs::read(&file).unwrap();
        let stack = game.server_player_inventory(12, kind).unwrap().slots[0]
            .clone()
            .unwrap();
        let request = PlayerInventoryMove::new((12, kind, 0), stack, (13, kind));
        let live_before = game.server_player_inventory(13, kind).unwrap().slots;
        game.lan
            .as_mut()
            .unwrap()
            .hub
            .update_guest(12, |g| g.inventory[0] = None);

        let temporary = file.with_extension("dat_new");
        std::fs::create_dir(&temporary).unwrap();
        leave(game, 12);
        std::fs::remove_dir(&temporary).unwrap();

        assert_eq!(std::fs::read(&file).unwrap(), stale);
        assert!(matches!(
            game.server_player_inventory(12, kind),
            Err(PlayerInventoryError::File(_))
        ));
        assert!(matches!(
            game.server_move_inventory_stack(&request),
            Err(PlayerInventoryError::File(_))
        ));
        assert_eq!(
            game.server_player_inventory(13, kind).unwrap().slots,
            live_before
        );
        assert_eq!(std::fs::read(&file).unwrap(), stale);

        let mut returning = new_guest(14, 12);
        returning.dimension = game.dim.id().into();
        game.lan.as_mut().unwrap().hub.guests.push(returning);
        assert!(game.server_player_inventory(12, kind).unwrap().online);
        leave(game, 14);
        let offline = game.server_player_inventory(12, kind).unwrap();
        assert!(!offline.online);
        assert!(offline.slots[0].is_none());
    });
}

/// `effect_particle_modification` is asked once per effect of a mob and a
/// guest, hidden ones included, and what it leaves is what players are
/// sent: a replaced particle, the default again, a visible effect hidden
/// and a hidden one shown, with the ambient flag decided from the result.
/// With no listener, vanilla's list goes out. As vanilla, the mods are
/// asked when an entity's effects change, not each tick, and their last
/// answers go out until then (a guest whose effects just changed included).
#[test]
#[ignore = "daily"]
fn a_mod_changes_the_effect_particles_players_are_sent() {
    use super::super::api_values::{TryIntoApi, TryIntoEngine};
    use super::super::lan::LanSettings;
    use horizon_client::effects::EffectInstance;
    use horizon_client::lan::{NetConfig, hub::HubConfig};
    use horizon_client::particles::{ParticleOptions, ParticleType};
    use horizon_core::geometry::Vec3;
    use horizon_protocol::entity_data::{Particle, ParticleData};
    use horizon_protocol::packets::configuration::ClientInformation;
    use mod_api::{EffectParticleModificationEvent, Hooks, Host, ModEntry, Mods};
    use std::sync::atomic::AtomicUsize;
    const ZOMBIE: i32 = 40;
    const PLAYER: i32 = 12;
    // What the first mod was asked: the entity, the effect's name and
    // amplifier, the original and current particle, and `visible`.
    type Asked = (
        u32,
        String,
        i32,
        ParticleOptions,
        Option<ParticleOptions>,
        bool,
    );
    static ASKED: Mutex<Vec<Asked>> = Mutex::new(Vec::new());
    // MobEffects' colours as `entity_effect` takes them, with their alpha.
    let swirl = |alpha: u32, rgb: u32| ParticleData::Color(((alpha << 24) | rgb) as i32);
    let options = |alpha: f32, rgb: u32| {
        let channel = |shift: u32| ((rgb >> shift) & 255) as f32 / 255.0;
        ParticleOptions::colored(
            ParticleType::EntityEffect,
            [channel(16), channel(8), channel(0), alpha],
        )
    };
    const SPEED: u32 = 0x33_EB_FF;
    const STRENGTH: u32 = 0xFF_C7_00;
    const REGENERATION: u32 = 0xCD_5C_AB;
    const SLOWNESS: u32 = 0x8B_AF_E0;
    const WEAKNESS: u32 = 0x48_4D_48;
    const FAINT: f32 = 38.0 / 255.0;
    // Replaces, shows and hides, and tries to replace the omen.
    struct Mod;
    #[mod_api::__subscriptions]
    impl Hooks for Mod {
        fn effect_particle_modification(
            &self,
            host: &dyn Host,
            event: &mut EffectParticleModificationEvent<'_>,
        ) {
            let id = event.entity.id();
            let name = event.effect.id.id(host).to_string();
            assert_eq!(event.visible, event.effect.visible);
            ASKED.lock().unwrap().push((
                id,
                name.clone(),
                event.effect.amplifier,
                event.original_particle.try_into_engine(&()).unwrap(),
                event.particle.try_into_engine(&()).unwrap(),
                event.visible,
            ));
            match name.as_str() {
                "minecraft:speed" if id == ZOMBIE as u32 => {
                    *event.particle = Some(
                        ParticleOptions::simple(ParticleType::Flame)
                            .try_into_api()
                            .unwrap(),
                    )
                }
                "minecraft:trial_omen" => {
                    *event.particle = Some(
                        ParticleOptions::simple(ParticleType::Flame)
                            .try_into_api()
                            .unwrap(),
                    )
                }
                "minecraft:strength" | "minecraft:weakness" => event.visible = true,
                "minecraft:regeneration" | "minecraft:slowness" => event.visible = false,
                _ => {}
            }
        }
    }
    // Puts the omen back to its default after the first mod.
    struct Reset;
    #[mod_api::__subscriptions]
    impl Hooks for Reset {
        fn effect_particle_modification(
            &self,
            host: &dyn Host,
            event: &mut EffectParticleModificationEvent<'_>,
        ) {
            if event.effect.id.id(host) == "minecraft:trial_omen" {
                assert_eq!(
                    *event.particle,
                    Some(
                        ParticleOptions::simple(ParticleType::Flame)
                            .try_into_api()
                            .unwrap()
                    )
                );
                *event.particle = None;
            }
        }
    }
    super::super::native_entity_refs::tests::with_game(|game| {
        let settings = LanSettings {
            port: 0,
            guest_commands: false,
            force_game_mode: false,
        };
        let net = NetConfig {
            listen: false,
            announce: false,
            lod_distance: 0,
            ..NetConfig::lan(0, String::new(), 2)
        };
        let config = HubConfig {
            default_game_mode: 0,
            guest_commands: false,
            force_game_mode: false,
            hardcore: false,
            view_distance: 2,
            simulation_distance: 2,
            dimension: game.dim.id().to_owned(),
            allow_flight: true,
            seed: 0,
            max_players: 2,
            integrated: true,
            levels: game.level_shapes.clone(),
            level_seeds: game.levels.runtime.seeds(),
        };
        game.lan_host(settings, net, config).unwrap();
        let (tx, _rx) = std::sync::mpsc::channel();
        let mut guest = Guest::new(
            Joined {
                conn: 12,
                uuid: 12,
                name: "guest12".into(),
                properties: Vec::new(),
                info: ClientInformation::new(8),
                brand: String::new(),
                sender: PlayerSender::new(tx, Arc::new(AtomicUsize::new(0))),
                latency: Arc::new(AtomicI32::new(0)),
                address: "127.0.0.1:1".parse().unwrap(),
                expected: false,
            },
            PLAYER,
            [3.0, 64.0, 5.0],
            10,
        );
        guest.placed = true;
        let mut faint_speed = EffectInstance::new("speed", 600, 0);
        faint_speed.ambient = true;
        guest.effects.list = vec![faint_speed.clone(), EffectInstance::new("slowness", 600, 0)];
        game.lan.as_mut().unwrap().hub.guests.push(guest);
        let kind = game
            .res
            .mob_types()
            .get("minecraft:zombie")
            .unwrap()
            .clone();
        let mut zombie = Mob::new(ZOMBIE as u32, kind, Vec3::ZERO, 0.0);
        zombie.extra.effects.extend(
            [
                ("speed", 1),
                ("strength", 0),
                ("trial_omen", 0),
                ("regeneration", 0),
            ]
            .map(|(id, amplifier)| horizon_client::mobs::StoredEffect::new(id, 600, amplifier)),
        );
        zombie.extra.hidden_effects.push("strength");
        game.mobs.push(zombie);

        let builtin = super::sync::sync_data(
            &game.options.resources,
            &game.res.core.item_data,
            &game.pack_files(),
        )
        .unwrap()
        .builtin
        .clone();
        let named = |p: &Particle| {
            let types = builtin.get("minecraft:particle_type").unwrap();
            (types.name(p.id).unwrap().to_owned(), p.data.clone())
        };
        let effect_entries = |meta: &[(u8, i32, Value)]| {
            (meta.iter())
                .filter_map(|(index, _, value)| match value {
                    Value::Particles(list) if *index == 10 => {
                        Some((10, list.iter().map(named).collect::<Vec<_>>()))
                    }
                    Value::Bool(ambient) if *index == 11 => {
                        assert!(*ambient);
                        Some((11, Vec::new()))
                    }
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        // One pass of the entities players are sent, then the guest's
        // swirls as the hub sends them.
        let sent = |game: &mut super::Game<'_>| {
            let mut states = super::States::default();
            game.lan_entities(&mut states, false, 0, None);
            let zombie = states.as_slice().iter().find(|e| e.id == ZOMBIE).unwrap();
            let hub = &game.lan.as_ref().unwrap().hub;
            let listened =
                mod_api::__private::listened(mod_api::HookId::EffectParticleModification);
            let player = hub.player_effect_meta(&hub.guests[0], listened);
            (effect_entries(&zombie.meta), effect_entries(&player))
        };
        let asked = || std::mem::take(&mut *ASKED.lock().unwrap());
        let particle = |name: &str, data| (format!("minecraft:{name}"), data);
        let entity_effect = |alpha, rgb| particle("entity_effect", Some(swirl(alpha, rgb)));
        let omen = particle("trial_omen", None);
        assert_eq!(
            sent(game),
            (
                vec![(
                    10,
                    vec![
                        entity_effect(255, SPEED),
                        omen.clone(),
                        entity_effect(255, REGENERATION),
                    ],
                )],
                vec![(
                    10,
                    vec![entity_effect(38, SPEED), entity_effect(255, SLOWNESS)],
                )],
            )
        );

        let mods: Mods = vec![
            ModEntry::new("effect-swirls", Box::new(Mod)),
            ModEntry::new("effect-reset", Box::new(Reset)),
        ]
        .into();
        mod_platform::testing::with_mods(mods, || {
            // The zombie's speed is replaced, its hidden strength shown,
            // its omen back at the default and its regeneration hidden,
            // and the strength it shows keeps the flag off. The guest's
            // slowness is hidden, which leaves only ambient swirls.
            let zombie_swirls = vec![(
                10,
                vec![
                    particle("flame", None),
                    entity_effect(255, STRENGTH),
                    omen.clone(),
                ],
            )];
            let guest_swirls = vec![(10, vec![entity_effect(38, SPEED)]), (11, Vec::new())];
            assert_eq!(sent(game), (zombie_swirls.clone(), guest_swirls.clone()));
            let omen_options = ParticleOptions::simple(ParticleType::TrialOmen);
            let asked_for =
                |id: i32, name: &str, amplifier, original: &ParticleOptions, visible| {
                    (
                        id as u32,
                        format!("minecraft:{name}"),
                        amplifier,
                        original.clone(),
                        Some(original.clone()),
                        visible,
                    )
                };
            let mut first = asked();
            first.sort_by_key(|a| a.0);
            assert_eq!(
                first,
                [
                    asked_for(PLAYER, "speed", 0, &options(FAINT, SPEED), true),
                    asked_for(PLAYER, "slowness", 0, &options(1.0, SLOWNESS), true),
                    asked_for(ZOMBIE, "speed", 1, &options(1.0, SPEED), true),
                    asked_for(ZOMBIE, "strength", 0, &options(1.0, STRENGTH), false),
                    asked_for(ZOMBIE, "trial_omen", 0, &omen_options, true),
                    asked_for(ZOMBIE, "regeneration", 0, &options(1.0, REGENERATION), true),
                ]
            );

            // Nothing changed: not asked again, and the answers still go
            // out. A duration counting down is no change either.
            assert_eq!(sent(game), (zombie_swirls.clone(), guest_swirls.clone()));
            assert!(asked().is_empty());
            let zombie = game
                .mobs
                .iter_mut()
                .find(|m| m.id == ZOMBIE as u32)
                .unwrap();
            zombie.extra.effects[0].duration -= 1;
            assert_eq!(sent(game), (zombie_swirls.clone(), guest_swirls.clone()));
            assert!(asked().is_empty());

            // The guest's slowness goes and a hidden weakness comes: their
            // answers still go out until the next pass, which asks about
            // both effects. The weakness the mod shows is visible and not
            // ambient, so the flag goes, where vanilla would have set it.
            let hub = &mut game.lan.as_mut().unwrap().hub;
            let mut weakness = EffectInstance::new("weakness", 600, 0);
            weakness.visible = false;
            hub.guests
                .update(0, |g| g.effects.list = vec![faint_speed, weakness]);
            assert_eq!(
                effect_entries(&hub.player_effect_meta(&hub.guests[0], true)),
                guest_swirls
            );
            assert_eq!(
                sent(game),
                (
                    zombie_swirls.clone(),
                    vec![(
                        10,
                        vec![entity_effect(38, SPEED), entity_effect(255, WEAKNESS)],
                    )],
                )
            );
            assert_eq!(
                asked(),
                [
                    asked_for(PLAYER, "speed", 0, &options(FAINT, SPEED), true),
                    asked_for(PLAYER, "weakness", 0, &options(1.0, WEAKNESS), false),
                ]
            );

            // The guest's effects run out: nothing is kept or sent.
            let hub = &mut game.lan.as_mut().unwrap().hub;
            hub.guests.update(0, |g| g.effects.list.clear());
            assert_eq!(sent(game), (zombie_swirls, Vec::new()));
            assert!(asked().is_empty());
        });
    });
}

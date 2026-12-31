use super::{BanEntry, BanList, Lists, NameAndId, chat_filter_warning, removed_moderation_warning};
use horizon_server_files::duration::now_millis;
use std::time::{Duration, Instant};

/// A new world's data is read early, unless packs wait in its folder for the world's making to
/// choose from.
#[test]
fn a_new_worlds_waiting_packs_are_not_read_early() {
    let world = std::env::temp_dir().join(format!("horizon-new-world-{}", std::process::id()));
    let packs = world.join("datapacks");
    assert!(super::preloadable_world(&world));
    std::fs::create_dir_all(&packs).unwrap();
    assert!(super::preloadable_world(&world));
    std::fs::write(packs.join("pack.zip"), b"").unwrap();
    assert!(!super::preloadable_world(&world));
    std::fs::write(world.join("level.dat"), b"").unwrap();
    assert!(super::preloadable_world(&world), "the world's own choice");
    std::fs::remove_dir_all(&world).unwrap();
}

/// A cache-miss legacy owner name on an offline-mode dedicated server:
/// vanilla's `lookupGameProfile` asks the profile service in both modes,
/// and only a name nobody answers for takes the offline player of the
/// lower-cased name (`CachedUserNameToIdResolver.get` lower-cases first),
/// cached under that name. A profile the services do answer with wins
/// even offline, and on an online-mode server an unanswered name is
/// nobody.
#[test]
fn a_legacy_owner_name_on_an_offline_dedicated_server_converts_to_the_lowercased_offline_player() {
    let dir = std::env::temp_dir().join(format!(
        "horizon-legacy-owner-offline-{}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let (mut cache, _warnings) = super::UserCache::load(dir.join("usercache.json"));
    cache.resolve_offline_users = true;
    let id = super::legacy_mob_owner_uuid_with(&mut cache, "Alex", |_| None)
        .expect("an offline-mode server resolves a legacy owner name")
        .id;
    assert_eq!(id, horizon_protocol::crypto::offline_uuid("alex"));
    assert_ne!(id, horizon_protocol::crypto::offline_uuid("Alex"));
    let cached = cache
        .find_by_name("ALEX")
        .expect("the resolved offline player is cached");
    assert_eq!(cached.id, id);
    assert_eq!(cached.name, "alex");
    // The services answer: their profile, cached, not the offline one.
    cache.resolve_offline_users = true;
    let profile = super::NameAndId {
        id: 0x069a79f444e94726a5befca90e38aaf5,
        name: "Steve".to_owned(),
    };
    let found = super::legacy_mob_owner_uuid_with(&mut cache, "Steve", |lower| {
        assert_eq!(lower, "steve");
        Some(profile.clone())
    })
    .expect("an answered name resolves offline too");
    assert_eq!(found.id, profile.id);
    assert_eq!(cache.find_by_name("steve").unwrap().id, profile.id);
    // Online mode, nobody answers: nobody, and nothing cached.
    cache.resolve_offline_users = false;
    assert!(super::legacy_mob_owner_uuid_with(&mut cache, "NobodyHere", |_| None).is_none());
    assert!(cache.find_by_name("nobodyhere").is_none());
    let _ = std::fs::remove_dir_all(&dir);
}

/// The integrated server's user cache answers a legacy owner name
/// (`convertMobOwnerIfNecessary`'s cache check) over the
/// usercache.json loaded at world open: a live entry, in any case.
/// An expired entry or an unknown name misses, and single player
/// then takes its offline branch.
#[test]
fn a_legacy_owner_name_in_the_user_cache_converts_to_the_cached_uuid() {
    let dir = std::env::temp_dir().join(format!(
        "horizon-legacy-owner-usercache-{}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("usercache.json"),
        r#"[{"uuid":"61699b2e-d327-4a01-9f1e-0ea8c3f06bc6","name":"CachedOwner","expiresOn":"2099-01-01 00:00:00 +0000"},
            {"uuid":"853c80ef-3c37-49fd-aa49-938b674adae6","name":"ExpiredOwner","expiresOn":"2000-01-01 00:00:00 +0000"}]"#,
    )
    .unwrap();
    let (cache, warnings) = super::UserCache::load(dir.join("usercache.json"));
    assert!(warnings.is_empty(), "{warnings:?}");
    let cached = 0x6169_9b2e_d327_4a01_9f1e_0ea8_c3f0_6bc6u128;
    for owner in ["CachedOwner", "cachedowner", "CACHEDOWNER"] {
        assert_eq!(
            super::user_cache_legacy_owner_uuid_in(&cache, owner),
            Some(cached),
            "{owner}"
        );
    }
    assert_eq!(
        super::user_cache_legacy_owner_uuid_in(&cache, "ExpiredOwner"),
        None
    );
    assert_eq!(
        super::user_cache_legacy_owner_uuid_in(&cache, "NobodyHere"),
        None
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// `server-ip` is resolved like vanilla's `InetAddress.getByName`: a name
/// binds the address it names instead of silently listening everywhere.
#[test]
fn a_named_bind_address_is_resolved_not_ignored() {
    use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
    assert_eq!(super::bind_address(""), Ok(None), "every address");
    assert_eq!(
        super::bind_address("127.0.0.1"),
        Ok(Some(IpAddr::V4(Ipv4Addr::LOCALHOST)))
    );
    assert_eq!(
        super::bind_address("::1"),
        Ok(Some(IpAddr::V6(Ipv6Addr::LOCALHOST)))
    );
    let named = super::bind_address("localhost").expect("localhost resolves");
    assert!(
        named.is_some_and(|ip| ip.is_loopback()),
        "localhost is loopback, not every address: {named:?}"
    );
    // Java prefers IPv4 among a name's addresses; so does the pick.
    use std::net::{SocketAddr, SocketAddrV6};
    let v6 = SocketAddr::V6(SocketAddrV6::new(Ipv6Addr::LOCALHOST, 0, 0, 0));
    let v4 = SocketAddr::V4(std::net::SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0));
    assert_eq!(
        super::preferred_address(vec![v6, v4].into_iter()),
        Some(IpAddr::V4(Ipv4Addr::LOCALHOST)),
        "an IPv6-first resolver still binds IPv4, as vanilla does"
    );
    assert_eq!(
        super::preferred_address(vec![v6].into_iter()),
        Some(IpAddr::V6(Ipv6Addr::LOCALHOST))
    );
}

/// `[antidupe]` enabled but unable to run stops the start with the reason, where it used to
/// log one line and run without anti-dupe; off stays off, and on says its mode and tracking.
#[test]
fn antidupe_that_cannot_run_stops_the_start() {
    use horizon_core::provenance::Loaded;
    let broken = "[antidupe]\nenabled = true\nhistory_keep_days = 14\n";
    let err = super::provenance_from(
        broken,
        Loaded::Error("unknown field `history_keep_days`".into()),
    )
    .err()
    .expect("a broken [antidupe] stops the start");
    assert!(err.contains("history_keep_days"), "{err}");
    assert!(err.contains("enabled = false"), "{err}");
    let err = super::provenance_from("[antidupe]\nenabled = true\n", Loaded::MissingLoader)
        .err()
        .expect("no loader stops the start");
    assert!(err.contains("no loader"), "{err}");
    assert!(matches!(
        super::provenance_from("[antidupe]\nenabled = false\n", Loaded::Disabled),
        Ok(None)
    ));
    assert!(matches!(
        super::provenance_from("", Loaded::MissingLoader),
        Ok(None)
    ));
    assert_eq!(
        super::antidupe_summary(
            "[antidupe]\nenabled = true\nmode = 'alert'\ntrack = 'valuables'\n"
        ),
        "mode=alert, track=valuables"
    );
    assert_eq!(
        super::antidupe_summary("[antidupe]\nenabled = true\n"),
        "mode=alert, track=unstackable"
    );
}

/// A server.toml that can't be read stops the start, where it used to read as no file and
/// leave anti-dupe off; only a missing file does that.
#[test]
fn an_unreadable_server_toml_stops_the_start() {
    let dir = tempfile::tempdir().unwrap();
    let world = dir.path().join("world");
    let missing = dir.path().join("missing.toml");
    assert!(matches!(
        super::load_provenance_from(&missing, &world),
        Ok(None)
    ));
    // Not UTF-8: the read fails with InvalidData.
    let garbled = dir.path().join("garbled.toml");
    std::fs::write(&garbled, b"[antidupe]\nenabled = true\n\xff\xfe\n").unwrap();
    // A folder where the file goes: the read fails, whoever runs the test (root reads any file).
    let folder = dir.path().join("folder.toml");
    std::fs::create_dir(&folder).unwrap();
    for file in [garbled, folder] {
        let err = super::load_provenance_from(&file, &world)
            .err()
            .unwrap_or_else(|| panic!("{} was read as no file", file.display()))
            .to_string();
        assert!(err.contains("can't read"), "{err}");
        assert!(!world.join("horizon-antidupe").exists(), "no ledger opened");
    }
}

/// Until the chat_guard mod is installed, every start says that chat is not filtered, with
/// or without `[chat_filter]`; once it is, nothing is said.
#[test]
fn a_server_without_chat_guard_is_told_at_each_start() {
    let none = |_: &str| false;
    for toml in ["", "[chat_filter]\nenabled = true\n"] {
        let warning = chat_filter_warning(toml, none).expect("warned");
        assert!(warning.contains("chat_guard"), "{warning}");
    }
    let guard = |id: &str| id == "chat_guard";
    assert_eq!(chat_filter_warning("", guard), None);
    assert_eq!(chat_filter_warning("[chat_filter]\n", guard), None);
}

/// A server that never wants a filter turns the warning off with `[chat_filter] enabled =
/// false`, and the warning says so.
#[test]
fn a_server_that_turned_the_filter_off_is_not_told() {
    let none = |_: &str| false;
    assert_eq!(
        chat_filter_warning("[chat_filter]\nenabled = false\n", none),
        None
    );
    let warning = chat_filter_warning("", none).expect("warned");
    assert!(warning.contains("enabled = false"), "{warning}");
}

/// The warning's way to silence it says what else `enabled = false` turns off: the word list
/// `text_allowed` answers from.
#[test]
fn the_silence_clause_says_the_word_list_goes_too() {
    let warning = super::chat_filter_warning("", |_: &str| false).expect("warned");
    assert!(
        warning.contains("silences this and turns that list off too"),
        "{warning}"
    );
}

/// Only a chat_guard the server runs silences the warning. Its package stays in the server's
/// package list when it is switched off or did not start, and that leaves the warning.
#[test]
fn a_chat_guard_that_did_not_start_still_warns() {
    use super::running;
    use mod_api::{Flow, Hooks, ServerChatEvent, ServerHost};
    struct Guard;
    #[mod_api::__subscriptions]
    impl Hooks for Guard {
        fn server_chat(&self, _: &mut dyn ServerHost, _: &mut ServerChatEvent<'_>) -> Flow {
            Flow::Continue
        }
    }
    mod_platform::__private::with_test_packages(&["chat_guard"], || {
        let mods: mod_api::Mods =
            vec![mod_api::ModEntry::new("chat_guard", Box::new(Guard))].into();
        mod_platform::testing::with_mods(mods, || {
            assert!(running("chat_guard"), "a started chat_guard counts");
            assert_eq!(chat_filter_warning("", running), None);
            mod_api::__private::set_mod_enabled("chat_guard", false);
            assert!(
                !running("chat_guard"),
                "a chat_guard switched off does not, though its package is there"
            );
            assert!(chat_filter_warning("", running).is_some());
        });
        // The package with no mod that started from it.
        mod_platform::testing::with_mods(Vec::new().into(), || {
            assert!(
                !running("chat_guard"),
                "a chat_guard that did not start does not, though its package is there"
            );
            assert!(chat_filter_warning("", running).is_some());
        });
    });
}

#[test]
fn streaming_radius_follows_render_distance_on_integrated_and_populated_servers() {
    assert_eq!(super::streaming_radius(true, false, 56), -1);
    assert_eq!(super::streaming_radius(true, true, 56), 56);
    assert_eq!(super::streaming_radius(false, true, 128), 128);
    assert_eq!(super::streaming_radius(false, true, 56), 56);
    assert_eq!(super::streaming_radius(false, false, 56), 56);
}

#[test]
fn entering_unpopulated_dimension_keeps_dedicated_streaming_radius_disabled_with_overworld_guests()
{
    let (mut hub, _rx_near, _rx_far) =
        crate::game::lan_particles::tests::test_hub("ded-radius", Vec::new(), None);
    let radius_for = |hub: &horizon_client::lan::hub::Hub| {
        let has_guest = hub
            .loading_chunks(|g| crate::game::game_mode::loads_chunks(true, g.spectator()))
            .next()
            .is_some();
        super::streaming_radius(true, has_guest, 12)
    };
    // Guests are in the Overworld, so Overworld streams at render_distance.
    assert_eq!(radius_for(&hub), 12);
    // Once enter_level switches the hub to an unpopulated dimension before apply_settings(),
    // loading_chunks finds no guests in the Nether and keeps radius disabled (-1).
    hub.set_dimension("minecraft:the_nether");
    assert_eq!(radius_for(&hub), -1);
    // Returning to the Overworld restores the populated radius.
    hub.set_dimension("minecraft:overworld");
    assert_eq!(radius_for(&hub), 12);
}

#[test]
#[ignore = "daily"]
fn integrated_server_streaming_radius_follows_view_distance_changes() {
    use crate::game::execution_role::ExecutionRole;
    let mut resources = None;
    let mut game = crate::game::game_tests::tests::server_game(&mut resources);
    game.options.dedicated = None;
    game.options.execution_role = ExecutionRole::IntegratedServer;

    for radius in [32, 8, 16] {
        game.settings.render_distance = radius;
        game.update_dedicated_streaming();
        assert_eq!(game.streaming.radius, radius);
    }
}
#[test]
#[ignore = "daily"]
fn broadcast_console_destination_follows_role_not_launch_marker() {
    use crate::game::execution_role::ExecutionRole;
    let mut resources = None;
    let mut game = crate::game::game_tests::tests::server_game(&mut resources);
    game.options.dedicated = Some(Vec::new());
    for (role, expected) in [
        (
            ExecutionRole::DedicatedServer,
            vec!["destination probe".to_owned()],
        ),
        (ExecutionRole::IntegratedServer, Vec::new()),
        (ExecutionRole::Client, Vec::new()),
    ] {
        game.options.execution_role = role;
        let lines = capture_log(|| {
            game.native_broadcast(horizon_client::text::Text::literal("destination probe"))
        });
        assert_eq!(lines, expected, "{role:?}");
    }
}

use super::{
    Options, StartupControl, capture_log, log, log_from, overload_warning, panic_message,
    parse_whitelist_bypass,
};
use std::{
    fs,
    io::{self, BufRead, BufReader, Read, Write},
    process::{Command, Stdio},
    time::{SystemTime, UNIX_EPOCH},
};

/// An emergency save waits for the server's run to save and give up on the
/// timeout; on the server thread itself it returns at once, as the tick
/// loop's own handler saves there. Mirrors `world/integrated.rs`'s
/// `emergency_save_waits_for_finished_and_times_out`.
#[test]
fn an_emergency_save_waits_for_the_run_and_gives_up_at_the_timeout() {
    use super::{EmergencyStop, Finished};
    use std::sync::atomic::Ordering;

    // A run that saves when it is asked to: the guard marks it finished as
    // the server's teardown does on its way out.
    let emergency = std::sync::Arc::new(EmergencyStop::default());
    let server = {
        let emergency = emergency.clone();
        std::thread::spawn(move || {
            let _finished = Finished(emergency.clone());
            while !emergency.stop.load(Ordering::Relaxed) {
                std::thread::yield_now();
            }
        })
    };
    let id = server.thread().id();
    emergency.server.set(id).unwrap();
    assert!(emergency.request_and_wait(Duration::from_secs(2)));
    assert!(emergency.finished.load(Ordering::Acquire));
    assert!(emergency.stop.load(Ordering::Relaxed));
    server.join().unwrap();
    // A run that already ended needs nothing, and asks for no stop.
    let over = EmergencyStop::default();
    over.finished.store(true, Ordering::Release);
    assert!(over.request_and_wait(Duration::ZERO));
    assert!(!over.stop.load(Ordering::Relaxed));
    // A run that does not finish in time: bounded, and the stop is still asked.
    let stuck = EmergencyStop::default();
    stuck.server.set(id).unwrap();
    let started = Instant::now();
    assert!(!stuck.request_and_wait(Duration::from_millis(20)));
    assert!(started.elapsed() < Duration::from_secs(1));
    assert!(stuck.stop.load(Ordering::Relaxed));
    // On the server thread's own panic the tick loop saves: no wait, no stop.
    let own = EmergencyStop::default();
    own.server.set(std::thread::current().id()).unwrap();
    assert!(own.request_and_wait(Duration::ZERO));
    assert!(!own.stop.load(Ordering::Relaxed));
}

/// Run a failed upgrade after the supervisor's last startup poll and exercise the real drop
/// path while management fetches its final event.
#[test]
fn upgrade_world_failure_is_served_during_startup_shutdown_handoff() {
    let _event_serial = super::events::TEST_SERIAL
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("control.sock");
    let server = super::control::Server::start(&path).unwrap();
    let startup = StartupControl::start(server).unwrap();
    let mut client = horizon_client::control::connect(&path).unwrap();
    client
        .set_read_timeout(Some(std::time::Duration::from_secs(2)))
        .unwrap();
    let mut reader = BufReader::new(client.try_clone().unwrap());

    let cursor = super::events::since(u64::MAX)["next"].as_u64().unwrap();
    let request = format!("server-events {cursor}");
    writeln!(client, "{request}").unwrap();
    let mut line = String::new();
    reader.read_line(&mut line).unwrap();
    let before_failure: serde_json::Value = serde_json::from_str(&line).unwrap();
    assert!(
        !before_failure["events"]
            .as_array()
            .unwrap()
            .iter()
            .any(|event| event["type"] == "world_upgrade_failed")
    );

    let world = temp.path().join("old-world");
    horizon_client::save::write_dat(
        &world.join("level.dat"),
        horizon_core::nbt::Tag::compound([(
            "Data",
            horizon_core::nbt::Tag::compound([
                ("version", horizon_core::nbt::Tag::Int(19133)),
                ("DataVersion", horizon_core::nbt::Tag::Int(4899)),
            ]),
        )]),
    )
    .unwrap();
    let broken_region = world.join("dimensions/minecraft/overworld/region/broken.mca");
    fs::create_dir_all(broken_region.parent().unwrap()).unwrap();
    fs::write(&broken_region, b"x").unwrap();

    let mut options = Options::parse(std::iter::empty()).unwrap().unwrap();
    options.execution_role = crate::game::execution_role::ExecutionRole::DedicatedServer;
    assert!(
        crate::game::world_loading::upgrade_world(
            &world,
            &options,
            &horizon_world::datafix::progress::UpgradeProgress::new(),
        )
        .is_err()
    );
    let finishing = std::thread::spawn(move || drop(startup));

    line.clear();
    writeln!(client, "{request}").unwrap();
    reader.read_line(&mut line).unwrap();
    let during_shutdown: serde_json::Value = serde_json::from_str(&line).unwrap();
    assert!(
        during_shutdown["events"]
            .as_array()
            .unwrap()
            .iter()
            .any(|event| {
                event["type"] == "world_upgrade_failed" && event["reason"] == "World upgrade failed"
            }),
        "late failure event missing from {during_shutdown}"
    );

    finishing.join().unwrap();
    drop(reader);
    drop(client);
}

/// `banned-ips.json` holds addresses as text: one written by vanilla spells `::1` as Java does
/// (`0:0:0:0:0:0:0:1`), and an IPv4 player may arrive in its `::ffff:` form. The same address bans
/// whatever its spelling; other addresses and keys that are no address do not.
#[test]
fn an_ip_ban_matches_the_address_not_its_spelling() {
    let keys = [
        "203.0.113.7",
        "0:0:0:0:0:0:0:1",
        "::ffff:198.51.100.2",
        "not an address",
    ];
    let ip = |s: &str| s.parse::<std::net::IpAddr>().unwrap();
    let ip_ban_key = |keys: [&'static str; 4], ip| super::ip_ban_keys(keys, ip).next();
    assert_eq!(ip_ban_key(keys, ip("203.0.113.7")), Some("203.0.113.7"));
    assert_eq!(
        ip_ban_key(keys, ip("::ffff:203.0.113.7")),
        Some("203.0.113.7")
    );
    assert_eq!(ip_ban_key(keys, ip("::1")), Some("0:0:0:0:0:0:0:1"));
    assert_eq!(
        ip_ban_key(keys, ip("198.51.100.2")),
        Some("::ffff:198.51.100.2")
    );
    assert_eq!(ip_ban_key(keys, ip("203.0.113.8")), None);
    assert_eq!(ip_ban_key(keys, ip("::2")), None);
}

/// `/restart` without `horizon-server` refuses and stops nothing; with it, it asks the server loop to end.
#[test]
fn restart_without_a_supervisor_does_nothing_and_says_why() {
    let mut stop = false;
    let reply = super::request_restart(false, &mut stop);
    assert!(!stop);
    assert!(!super::super::exit_code::restart_requested());
    assert_eq!(
        reply.translation_key(),
        Some("horizon.commands.restart.unsupervised")
    );
    let reply = super::request_restart(true, &mut stop);
    assert!(stop);
    assert_eq!(
        reply.translation_key(),
        Some("horizon.commands.restart.restarting")
    );
}

/// A capture inside another keeps its own lines and leaves the outer one as it was.
#[test]
fn a_nested_log_capture_leaves_the_outer_one_unchanged() {
    let mut inner = Vec::new();
    let outer = capture_log(|| {
        log("INFO", "outer before");
        inner = capture_log(|| log("INFO", "inner"));
        log("INFO", "outer after");
    });
    assert_eq!(inner, ["inner"]);
    assert_eq!(outer, ["outer before", "outer after"]);
}

/// A console line runs in the overworld even after a server tick left the nether in place.
#[test]
fn console_commands_run_in_the_overworld() {
    use super::super::Dim;
    assert_eq!(super::console_level(Dim::Nether), Some(Dim::Overworld));
    assert_eq!(super::console_level(Dim::End), Some(Dim::Overworld));
    assert_eq!(super::console_level(Dim::Overworld), None);
}

/// `BanIpCommands.banIp`: the info line names the affected players, one or several, and is
/// absent when no one is affected.
#[test]
fn ban_ip_info_names_the_affected_players() {
    let args = |t: &super::Text| {
        let c = t.component();
        c["with"]
            .as_array()
            .unwrap()
            .iter()
            .map(|a| a.to_string())
            .collect::<Vec<_>>()
    };
    assert!(super::ban_ip_info(&[]).is_none());
    let name = |n| super::Text::literal(n).with_color(horizon_client::text::RED);
    let one = super::ban_ip_info(&[name("Alex")]).unwrap();
    assert_eq!(one.translation_key(), Some("commands.banip.info"));
    let a = args(&one);
    assert!(a[0].contains('1') && a[1].contains("Alex"), "{a:?}");
    let two = super::ban_ip_info(&[name("Alex"), name("Steve")]).unwrap();
    let a = args(&two);
    assert!(a[0].contains('2'), "{a:?}");
    assert!(
        a[1].contains("Alex") && a[1].contains(", ") && a[1].contains("Steve"),
        "{a:?}"
    );
}

/// The streaming centre goes from one player to another, or to the spawn, without anybody
/// moving: only a player's own jump grows the ticket map.
#[test]
#[ignore = "daily"]
fn the_ticket_map_grows_with_a_players_jump_not_with_the_streaming_centre() {
    crate::game::native_guest_turn_tests::with_guests(|game| {
        let mut tick = |conn, x: f64, dimension: &str| {
            let hub = &mut game.lan.as_mut().unwrap().hub;
            hub.update_guest(conn, |guest| {
                guest.position[0] = x;
                guest.dimension = dimension.into();
            })
            .unwrap();
            game.update_dedicated_streaming();
            (game.streaming.center.0, game.streaming.ticket_slots())
        };
        assert_eq!(tick(12, 8.0, "minecraft:overworld"), (0, 8192));
        assert_eq!(tick(13, 16_008.0, "minecraft:overworld"), (0, 8192));
        assert_eq!(tick(12, 8.0, "minecraft:the_nether"), (1000, 8192));
        assert_eq!(tick(12, 32_008.0, "minecraft:overworld").1, 8192);
        assert_eq!(tick(13, 8.0, "minecraft:overworld").1, 16_384);
    });
}

/// The tickets stay where a teleport left from until the client confirms it.
#[test]
#[ignore = "daily"]
fn a_teleport_moves_the_tickets_once_it_is_confirmed() {
    crate::game::native_guest_turn_tests::with_guests(|game| {
        let mut tick = |x: f64, held: Option<(i32, i32)>| {
            let hub = &mut game.lan.as_mut().unwrap().hub;
            for conn in [12, 13] {
                hub.update_guest(conn, |guest| {
                    guest.position[0] = x;
                    guest.held_ticket_chunk = held;
                })
                .unwrap();
            }
            game.update_dedicated_streaming();
            (game.streaming.center.0, game.streaming.ticket_slots())
        };
        assert_eq!(tick(8.0, None), (0, 8192));
        assert_eq!(tick(16_008.0, Some((0, 0))), (1000, 8192));
        assert_eq!(tick(8.0, Some((0, 0))), (0, 8192));
        assert_eq!(tick(16_008.0, Some((0, 0))), (1000, 8192));
        assert_eq!(tick(16_008.0, None), (1000, 16_384));
    });
}

/// Nothing ticks a level its last player left, which still has to notice that they are gone.
#[test]
#[ignore = "daily"]
fn coming_back_to_an_empty_level_does_not_grow_its_ticket_map() {
    crate::game::native_guest_turn_tests::with_guests(|game| {
        let mut tick = |x: f64, dimension: &str| {
            let hub = &mut game.lan.as_mut().unwrap().hub;
            for conn in [12, 13] {
                hub.update_guest(conn, |guest| {
                    guest.position[0] = x;
                    guest.dimension = dimension.into();
                })
                .unwrap();
            }
            game.tick_server(false).unwrap();
            game.enter_level(crate::game::Dim::Overworld).unwrap();
            game.streaming.ticket_slots()
        };
        assert_eq!(tick(8.0, "minecraft:overworld"), 8192);
        assert_eq!(tick(8.0, "minecraft:the_nether"), 8192);
        assert_eq!(tick(16_008.0, "minecraft:overworld"), 8192);
        assert_eq!(tick(8.0, "minecraft:overworld"), 16_384);
    });
}

/// Players sent out of a level after its turn and back before its next one never left it, though
/// it is not ticked meanwhile: the two areas around them do not count as gone.
#[test]
#[ignore = "daily"]
fn players_back_before_a_levels_turn_do_not_grow_its_ticket_map() {
    use crate::game::{Dim, server_travel::LevelTeleport};
    crate::game::native_guest_turn_tests::with_guests(|game| {
        let place = |game: &mut crate::game::Game<'_>, conn, dimension: &str, x| {
            let hub = &mut game.lan.as_mut().unwrap().hub;
            hub.update_guest(conn, |guest| {
                guest.position[0] = x;
                guest.dimension = dimension.into();
            })
            .unwrap();
        };
        let tick = |game: &mut crate::game::Game<'_>| {
            game.tick_server(false).unwrap();
            game.enter_level(Dim::Nether).unwrap();
            game.streaming.ticket_slots()
        };
        // One after the other, so that joining does not grow the map.
        for (conn, x) in [(12, 8.0), (13, 16_008.0)] {
            place(game, conn, "minecraft:the_nether", x);
            assert_eq!(tick(game), 8192);
        }
        for (conn, x) in [(12, 8.0), (13, 16_008.0)] {
            place(game, conn, "minecraft:overworld", x);
            game.level_teleports.push(LevelTeleport {
                conn,
                dim: Dim::Nether,
                from: None,
                at: [x, 70.0, 8.0],
                rotation: None,
                vehicle: None,
                hurt: None,
            });
        }
        assert_eq!(tick(game), 8192, "sent back in the Overworld's turn");
        assert!(game.level_has_players(Dim::Nether));
        assert_eq!(tick(game), 8192);
    });
}

/// Two players apart in a level leave it, come back together in an earlier level's turn, and are
/// gone again before it is ticked. Its own turn saw them together: then one area goes, not two.
#[test]
#[ignore = "daily"]
fn a_visit_between_a_levels_ticks_counts_at_its_turn() {
    use crate::game::{Dim, server_travel::LevelTeleport};
    crate::game::native_guest_turn_tests::with_guests(|game| {
        let place = |game: &mut crate::game::Game<'_>, conn, dimension: &str, x| {
            let hub = &mut game.lan.as_mut().unwrap().hub;
            hub.update_guest(conn, |guest| {
                guest.position[0] = x;
                guest.dimension = dimension.into();
            })
            .unwrap();
        };
        let tick = |game: &mut crate::game::Game<'_>| {
            game.tick_server(false).unwrap();
            game.enter_level(Dim::Nether).unwrap();
            game.streaming.ticket_slots()
        };
        for (conn, x) in [(12, 8.0), (13, 648.0)] {
            place(game, conn, "minecraft:the_nether", x);
            assert_eq!(tick(game), 8192);
        }
        for conn in [12, 13] {
            place(game, conn, "minecraft:overworld", 8.0);
            game.level_teleports.push(LevelTeleport {
                conn,
                dim: Dim::Nether,
                from: None,
                at: [8.0, 70.0, 8.0],
                rotation: None,
                vehicle: None,
                hurt: None,
            });
        }
        assert_eq!(tick(game), 8192);
        assert!(game.level_has_players(Dim::Nether), "back for a visit");
        for conn in [12, 13] {
            place(game, conn, "minecraft:overworld", 8.0);
        }
        assert_eq!(tick(game), 8192);
    });
}

/// Take the two guests out of the server's game as a region does. What is returned holds them.
fn lend_both_guests(game: &mut crate::game::Game<'_>) -> impl Sized + use<> {
    game.lan.as_ref().unwrap().hub.publish_roster();
    [12, 13].map(|conn| {
        let kit = game.take_player_kit(conn, game.dim).unwrap();
        game.lan.as_mut().unwrap().hub.away.insert(conn);
        kit
    })
}

/// Two players stand together in a region and one disconnects there. The other's jump then
/// leaves nobody behind, so it counts both areas.
#[test]
#[ignore = "daily"]
fn a_player_who_disconnects_in_a_region_leaves_the_ticket_map() {
    crate::game::native_guest_turn_tests::with_guests(|game| {
        let kits = lend_both_guests(game);
        let mut region = game.streaming.fork();
        region.move_players([(12, Some((0, 0))), (13, Some((0, 0)))].into_iter());
        game.update_dedicated_streaming();
        game.lan.as_ref().unwrap().hub.lan.shared.roster_remove(13);
        region.move_players([(12, Some((0, 0)))].into_iter());
        game.update_dedicated_streaming();
        assert_eq!(region.ticket_slots(), 8192, "nobody moved");
        region.move_players([(12, Some((1000, 0)))].into_iter());
        game.update_dedicated_streaming();
        assert_eq!(region.ticket_slots(), 16_384);
        drop(kits);
    });
}

/// Players lent to a region stay in the level, whose ticket map the region's streamer shares.
#[test]
#[ignore = "daily"]
fn regions_share_their_levels_ticket_map() {
    crate::game::native_guest_turn_tests::with_guests(|game| {
        let place = |game: &mut crate::game::Game<'_>, conn, x: f64| {
            let hub = &mut game.lan.as_mut().unwrap().hub;
            hub.update_guest(conn, |guest| guest.position[0] = x)
                .unwrap();
            game.update_dedicated_streaming();
            game.streaming.ticket_slots()
        };
        assert_eq!(place(game, 13, 8.0), 8192);
        assert_eq!(place(game, 13, 328.0), 8192);
        assert_eq!(place(game, 13, 648.0), 8192);

        let kits = lend_both_guests(game);
        game.update_dedicated_streaming();
        let mut region = game.streaming.fork();
        let here = |x| [(12, Some((0, 0))), (13, Some((x, 0)))].into_iter();
        region.move_players(here(40));
        game.update_dedicated_streaming();
        assert_eq!(region.ticket_slots(), 8192, "nobody moved");
        region.move_players(here(1000));
        game.update_dedicated_streaming();
        assert_eq!(
            game.streaming.ticket_slots(),
            16_384,
            "a jump in the region"
        );
        drop(kits);
    });
}

#[test]
#[ignore = "daily"]
fn console_and_management_ip_ban_sets_skip_fake_players() {
    crate::game::native_guest_turn_tests::with_guests(|game| {
        let level = game.level("minecraft:overworld").unwrap();
        game.fake_player(level, 100, "robot").unwrap();
        assert!(game.ip_ban_players("0.0.0.0").is_empty());
        assert_eq!(game.ip_ban_players("127.0.0.1"), [12, 13]);
        // Even with a matching real peer, the fake is not counted as affected.
        game.lan
            .as_mut()
            .unwrap()
            .hub
            .update_guest(12, |guest| guest.address = "0.0.0.0:1".parse().unwrap())
            .unwrap();
        assert_eq!(game.ip_ban_players("0.0.0.0"), [12]);
        assert_eq!(game.ip_ban_players("127.0.0.1"), [13]);
    });
}

include!("moderation_tests.rs");

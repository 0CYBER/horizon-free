#[cfg(test)]
mod chat_blame_tests {
    /// With one chat listener the drop log names it; with several, the one at fault can't be told
    /// apart, so it names each of them.
    #[test]
    fn a_dropped_line_names_the_chat_listeners_it_could_be() {
        use super::chat_listener_blame;
        assert_eq!(chat_listener_blame(&["guard"]), "guard's chat listener");
        assert_eq!(
            chat_listener_blame(&["guard", "emotes"]),
            "one of the chat listeners (guard, emotes)"
        );
    }
}

#[cfg(test)]
mod sources_tests {
    use super::sync::overlay_key;
    use horizon_world::loot::PackOverlay;

    /// A pack set is told apart by its bytes, so a preload read without
    /// packs is not adopted by a world that has them.
    #[test]
    fn the_server_sources_key_follows_the_packs_bytes() {
        let files = vec![("recipe/a:b".to_owned(), vec![b"{}".to_vec()])];
        let changed = vec![("recipe/a:b".to_owned(), vec![b"{ }".to_vec()])];
        let key = |files: &[(String, Vec<Vec<u8>>)]| {
            overlay_key(&PackOverlay {
                conditions: &horizon_world::conditions::LoadConditions::vanilla(),
                files,
                hidden: &[],
            })
        };
        assert_eq!(key(&files), key(&files.clone()));
        assert_ne!(key(&files), key(&changed));
        assert_ne!(key(&files), key(&[]));
    }
    include!("sulfur_cube_meta_tests.rs");
}

#[cfg(test)]
pub(super) fn host_test_lan(
    game: &mut Game<'_>,
    net: NetConfig,
    max_players: usize,
    integrated: bool,
) {
    game.lan_host(
        LanSettings {
            port: 0,
            guest_commands: true,
            force_game_mode: false,
        },
        net,
        HubConfig {
            default_game_mode: 0,
            guest_commands: true,
            force_game_mode: false,
            hardcore: false,
            view_distance: 2,
            simulation_distance: 2,
            dimension: "minecraft:overworld".into(),
            allow_flight: false,
            seed: 0,
            max_players,
            integrated,
            levels: Default::default(),
            level_seeds: Default::default(),
        },
    )
    .unwrap();
}

#[cfg(test)]
fn placed_test_guest(
    name: &str,
    at: [f64; 3],
) -> (lan::guest::Guest, std::sync::mpsc::Receiver<lan::Out>) {
    use horizon_client::lan::{Joined, PlayerSender, guest::Guest};
    use std::sync::{atomic::AtomicI32, mpsc};

    let (tx, rx) = mpsc::channel();
    let mut guest = Guest::new(
        Joined {
            conn: 1,
            uuid: 1,
            name: name.into(),
            properties: Vec::new(),
            info: horizon_protocol::packets::configuration::ClientInformation::new(2),
            brand: String::new(),
            sender: PlayerSender::new(tx, Arc::default()),
            latency: Arc::new(AtomicI32::new(0)),
            address: "127.0.0.1:1".parse().unwrap(),
            expected: false,
        },
        1,
        at,
        2,
    );
    guest.placed = true;
    (guest, rx)
}

#[cfg(test)]
pub(crate) mod world_spawn_sync_tests {
    use super::*;
    use horizon_client::lan::Out;
    use std::sync::mpsc;

    /// An integrated LAN host with one placed guest (uuid 1) in the Nether.
    pub(crate) fn host_for(game: &mut Game<'_>) -> mpsc::Receiver<Out> {
        host_test_lan(
            game,
            NetConfig {
                listen: false,
                announce: false,
                ..NetConfig::loopback(0, String::new(), 2)
            },
            20,
            true,
        );
        let (mut guest, rx) = placed_test_guest("SpawnTest", [0.5, 80.0, 0.5]);
        guest.dimension = "minecraft:the_nether".into();
        // The guest's entity id is taken.
        game.next_entity = game.next_entity.max(1);
        game.lan.as_mut().unwrap().hub.guests.push(guest);
        rx
    }

    fn spawns(rx: &mpsc::Receiver<Out>) -> Vec<play::SetDefaultSpawnPosition> {
        rx.try_iter()
            .flat_map(|out| match out {
                Out::Packet(body) => vec![body],
                Out::Packets(bodies) => bodies,
                Out::Disconnect(_) => panic!("unexpected disconnect"),
            })
            .filter_map(|body| {
                let mut r = horizon_protocol::buf::Reader::new(&body);
                let id = r.varint().unwrap();
                match C::decode(id, r.rest()).unwrap() {
                    C::SetDefaultSpawnPosition(p) => Some(p),
                    _ => None,
                }
            })
            .collect()
    }

    #[test]
    #[ignore = "daily"]
    fn join_and_respawn_contexts_use_world_spawn_not_a_personal_spawn() {
        crate::game::native_entity_refs::tests::with_game(|game| {
            game.level.world_spawn = Some([100, 140, -20]);
            game.spawn = Some(horizon_core::geometry::Vec3::new(96.5, 145.0, -31.5));
            let ctx = game.server_ctx();
            let block = ctx.spawn.map(|v| v.floor() as i32);
            println!(
                "world-spawn\tcontext\tminecraft:overworld\t{}\t{}\t{}",
                block[0], block[1], block[2]
            );
            assert_eq!(ctx.spawn, [100.5, 140.0, -19.5]);
            game.level.world_spawn_angle = [45.0, -10.0];
            assert_eq!(game.server_ctx().spawn_angle, [45.0, -10.0]);
        });
    }

    #[test]
    #[ignore = "daily"]
    fn setworldspawn_reaches_guests_in_other_dimensions_and_keeps_compass_overrides() {
        crate::game::native_entity_refs::tests::with_game(|game| {
            game.build_registries();
            game.level.world_spawn = None;
            let personal = horizon_core::geometry::Vec3::new(96.5, 145.0, -31.5);
            game.spawn = Some(personal);
            for (x, z) in [(0, 0), (6, -2), (-1, 0)] {
                game.world
                    .chunks
                    .insert((x, z), Arc::new(horizon_client::chunk::Chunk::empty(x, z)));
            }
            let rx = host_for(game);
            // Materializing the effective fallback does not change the packet data.
            game.as_console(|game| assert!(game.run_command("setworldspawn 0 80 0")));
            assert!(spawns(&rx).is_empty());
            game.as_console(|game| assert!(game.run_command("setworldspawn 100 140 -20")));
            assert_eq!(
                game.spawn,
                Some(personal),
                "a personal respawn point stays personal"
            );
            let sent = spawns(&rx);
            assert_eq!(
                sent.len(),
                1,
                "a placed Nether guest must hear the world spawn change"
            );
            assert_eq!(sent[0].pos.dimension, "minecraft:overworld");
            assert_eq!(sent[0].pos.pos, [100, 140, -20]);
            println!(
                "world-spawn\tchanged\t{}\t{}\t{}\t{}",
                sent[0].pos.dimension, sent[0].pos.pos[0], sent[0].pos.pos[1], sent[0].pos.pos[2]
            );
            game.as_console(|game| assert!(game.run_command("setworldspawn 100 140 -20")));
            assert!(
                spawns(&rx).is_empty(),
                "unchanged respawn data is not broadcast again"
            );
            // RespawnData.of(level.dimension(), ..): the same block set from the
            // End is a changed RespawnData, sent with the End as its dimension.
            game.as_console(|game| {
                assert!(
                    game.run_command("execute in minecraft:the_end run setworldspawn 100 140 -20")
                )
            });
            let sent = spawns(&rx);
            assert_eq!(
                sent.len(),
                1,
                "a spawn that only changes dimension is broadcast"
            );
            assert_eq!(sent[0].pos.dimension, "minecraft:the_end");
            assert_eq!(sent[0].pos.pos, [100, 140, -20]);
            game.as_console(|game| {
                assert!(game.run_command("execute in minecraft:the_end run setworldspawn 9 70 -4"))
            });
            let sent = spawns(&rx);
            assert_eq!(sent.len(), 1);
            assert_eq!(sent[0].pos.dimension, "minecraft:the_end");
            assert_eq!(sent[0].pos.pos, [9, 70, -4]);
            println!(
                "world-spawn\toverride\t{}\t{}\t{}\t{}",
                sent[0].pos.dimension, sent[0].pos.pos[0], sent[0].pos.pos[1], sent[0].pos.pos[2]
            );
            game.as_console(|game| assert!(game.run_command("setworldspawn -7 90 12")));
            let sent = spawns(&rx);
            assert_eq!(sent.len(), 1);
            assert_eq!(sent[0].pos.dimension, "minecraft:overworld");
            assert_eq!(sent[0].pos.pos, [-7, 90, 12]);
            // Rotation alone is a changed RespawnData, even at the same block.
            game.as_console(|game| assert!(game.run_command("setworldspawn -7 90 12 45 -10")));
            let sent = spawns(&rx);
            assert_eq!(sent.len(), 1);
            assert_eq!(sent[0].pos.pos, [-7, 90, 12]);
            assert_eq!([sent[0].yaw, sent[0].pitch], [45.0, -10.0]);
            println!(
                "world-spawn\tangle\t{}\t{}\t{}\t{}\t{:.1}\t{:.1}",
                sent[0].pos.dimension,
                sent[0].pos.pos[0],
                sent[0].pos.pos[1],
                sent[0].pos.pos[2],
                sent[0].yaw,
                sent[0].pitch
            );
            game.as_console(|game| assert!(game.run_command("setworldspawn -7 90 12 45 -10")));
            assert!(spawns(&rx).is_empty());
            // RespawnData.of wraps yaw and clamps pitch before storing or comparing.
            game.as_console(|game| assert!(game.run_command("setworldspawn -7 90 12 405 100")));
            let sent = spawns(&rx);
            assert_eq!(sent.len(), 1);
            assert_eq!(game.level.world_spawn_angle, [45.0, 90.0]);
            assert_eq!([sent[0].yaw, sent[0].pitch], [45.0, 90.0]);
            println!(
                "world-spawn\tnormalized\t{}\t{}\t{}\t{}\t{:.1}\t{:.1}",
                sent[0].pos.dimension,
                sent[0].pos.pos[0],
                sent[0].pos.pos[1],
                sent[0].pos.pos[2],
                sent[0].yaw,
                sent[0].pitch
            );
            for command in [
                "setworldspawn -7 90 12 45 90",
                "setworldspawn -7 90 12 405 100",
            ] {
                game.as_console(|game| assert!(game.run_command(command)));
                assert!(
                    spawns(&rx).is_empty(),
                    "equivalent normalized rotations are unchanged"
                );
            }
            // Clamp raw pitch: wrapping -270 first would incorrectly produce +90.
            game.as_console(|game| assert!(game.run_command("setworldspawn -7 90 12 405 -270")));
            let sent = spawns(&rx);
            assert_eq!(sent.len(), 1);
            assert_eq!(game.level.world_spawn_angle, [45.0, -90.0]);
            assert_eq!([sent[0].yaw, sent[0].pitch], [45.0, -90.0]);
            println!(
                "world-spawn\tclamped\t{}\t{}\t{}\t{}\t{:.1}\t{:.1}",
                sent[0].pos.dimension,
                sent[0].pos.pos[0],
                sent[0].pos.pos[1],
                sent[0].pos.pos[2],
                sent[0].yaw,
                sent[0].pitch
            );
        });
    }

    #[test]
    #[ignore = "daily"]
    fn guest_respawn_without_a_known_world_spawn_never_advertises_the_hosts_personal_point() {
        crate::game::native_entity_refs::tests::with_game(|game| {
            game.level.world_spawn = None;
            game.level.world_spawn_angle = [45.0, -10.0];
            let host_personal = horizon_core::geometry::Vec3::new(96.5, 145.0, -31.5);
            let guest_personal = [5.5, 81.0, 5.5];
            game.spawn = Some(host_personal);
            let rx = host_for(game);
            let mut host = game.lan.take().unwrap();
            host.hub.guests.update(0, |guest| {
                guest.dimension = "minecraft:overworld".into();
                guest.spawn = Some(guest_personal);
                guest.health = 0.0;
                guest.dead = true;
                guest.loaded = true;
            });
            game.lan = Some(host);
            game.guest_respawn(1);
            let guest = &game.lan.as_ref().unwrap().hub.guests[0];
            assert_eq!(
                guest.position, guest_personal,
                "the guest's landing stays personal"
            );
            assert!(!guest.dead);
            assert_eq!(game.spawn, Some(host_personal));
            let sent = spawns(&rx);
            assert_eq!(sent.len(), 2, "respawn and level info both send world data");
            for point in &sent {
                assert_eq!(point.pos.dimension, "minecraft:overworld");
                assert_eq!(
                    point.pos.pos,
                    [0, 80, 0],
                    "the host's personal point is not world data"
                );
                assert_eq!([point.yaw, point.pitch], [45.0, -10.0]);
            }
            println!(
                "world-spawn\trespawn\t{}\t{}\t{}\t{}\t{:.1}\t{:.1}",
                sent[0].pos.dimension,
                sent[0].pos.pos[0],
                sent[0].pos.pos[1],
                sent[0].pos.pos[2],
                sent[0].yaw,
                sent[0].pitch
            );
        });
    }
}

#[cfg(test)]
mod mob_pickup_sync_tests {
    use super::*;
    use crate::game::native_entity_refs::tests::with_client_game;
    use horizon_client::lan::Out;
    use std::sync::mpsc;

    /// A server with one placed guest beside the mob.
    fn guest_at(game: &mut Game<'_>, at: [f64; 3]) -> mpsc::Receiver<Out> {
        host_test_lan(game, NetConfig::loopback(0, String::new(), 2), 20, false);
        let (guest, rx) = placed_test_guest("PickupGuest", at);
        game.lan.as_mut().unwrap().hub.guests.push(guest);
        rx
    }

    fn takes(rx: &mpsc::Receiver<Out>) -> Vec<play::TakeItemEntity> {
        rx.try_iter()
            .flat_map(|out| match out {
                Out::Packet(body) => vec![body],
                Out::Packets(bodies) => bodies,
                Out::Disconnect(_) => panic!("unexpected disconnect"),
            })
            .filter_map(|body| {
                let mut r = horizon_protocol::buf::Reader::new(&body);
                let id = r.varint().unwrap();
                match C::decode(id, r.rest()).unwrap() {
                    C::TakeItemEntity(p) => Some(p),
                    _ => None,
                }
            })
            .collect()
    }

    /// The window is a guest too. A piglin taking one ingot must leave the
    /// rest of the same drop visible there (#12493, #31799).
    #[test]
    #[ignore = "daily"]
    fn a_mob_pickup_reaches_guests_as_a_take() {
        let mut resources = None;
        let mut game = super::super::game_tests::tests::server_game(&mut resources);
        game.build_registries();
        game.set_allow_commands(true);
        assert!(game.run_command("summon piglin 8.5 80 8.5 {CanPickUpLoot:1b}"));
        let mob = game.mobs[0].id;
        game.spawn_item(
            ItemStack::new("minecraft:gold_ingot", 3),
            [8.5, 80.0, 8.5],
            [0.0; 3],
            0,
        );
        let item = game.dropped[0].clone();
        let rx = guest_at(&mut game, [8.5, 80.0, 8.5]);
        game.creatures.ticked.insert(mob);
        game.piglin_pickups();
        let mut sent = takes(&rx);
        assert_eq!(sent.len(), 1, "the take: {sent:?}");
        let take = sent.pop().unwrap();
        assert_eq!(
            (take.item, take.player, take.amount),
            (item.id as i32, mob as i32, 1)
        );
        assert_eq!(game.dropped[0].stack.count, 2);
        drop(game);

        with_client_game(|client| {
            let id = item.id;
            client.dropped.push(item);
            client.handle_packet(C::TakeItemEntity(take)).unwrap();
            let rest = client.dropped.iter().find(|d| d.id == id).unwrap();
            assert_eq!(rest.stack.count, 2);
        });
    }
}

#[cfg(test)]
pub(super) mod mob_swing_sync_tests {
    use super::*;
    use horizon_client::{first_person::SwingAnimation, lan::Out};
    use std::sync::mpsc;

    /// A server with one placed guest beside the mobs.
    pub(in crate::game) fn guest_at(game: &mut Game<'_>, at: [f64; 3]) -> mpsc::Receiver<Out> {
        host_test_lan(
            game,
            NetConfig {
                listen: false,
                ..NetConfig::loopback(0, String::new(), 2)
            },
            20,
            false,
        );
        let (guest, rx) = placed_test_guest("SwingGuest", at);
        game.lan.as_mut().unwrap().hub.guests.push(guest);
        rx
    }

    pub(super) fn swings(rx: &mpsc::Receiver<Out>) -> Vec<play::SwingAnimation> {
        rx.try_iter()
            .flat_map(|out| match out {
                Out::Packet(body) => vec![body],
                Out::Packets(bodies) => bodies,
                Out::Disconnect(_) => panic!("unexpected disconnect"),
            })
            .filter_map(|body| {
                let mut r = horizon_protocol::buf::Reader::new(&body);
                let id = r.varint().unwrap();
                match C::decode(id, r.rest()).unwrap() {
                    C::SwingAnimation(p) => Some(p),
                    _ => None,
                }
            })
            .collect()
    }

    /// `LivingEntity.swing` names the hand; the flush reads the arm the swing
    /// recorded, so an off-hand throw reaches guests as the off hand (#12512).
    #[test]
    #[ignore = "daily"]
    fn an_off_hand_mob_swing_reaches_guests_as_the_off_hand() {
        let mut resources = None;
        let mut game = crate::game::game_tests::tests::server_game(&mut resources);
        game.build_registries();
        game.set_allow_commands(true);
        let piglin = "{NoAI:1b,PersistenceRequired:1b}";
        assert!(game.run_command(&format!("summon piglin 8.5 80 8.5 {piglin}")));
        assert!(game.run_command(&format!("summon piglin 10.5 80 10.5 {piglin}")));
        let (off, main) = (game.mobs[0].id, game.mobs[1].id);
        let rx = guest_at(&mut game, [8.5, 80.0, 8.5]);
        game.mobs[0].swing_hand_modified(true, SwingAnimation::DEFAULT);
        game.mobs[1].swing_hand_modified(false, SwingAnimation::DEFAULT);
        let host = game.lan.take().expect("the hub");
        game.lan = Some(host);
        game.lan_flush_effects();
        let host = game.lan.take().unwrap();
        game.lan = Some(host);
        let sent = swings(&rx);
        assert!(
            sent.iter().any(|p| p.id == off as i32 && p.hand == 1),
            "the off hand: {sent:?}"
        );
        assert!(
            sent.iter().any(|p| p.id == main as i32 && p.hand == 0),
            "the main hand: {sent:?}"
        );
    }
}

#[cfg(test)]
mod spawn_location_hook_tests {
    use mod_api::{Hooks, ModEntry, PlayerSpawnLocationEvent, ServerHost};

    struct Vanish;
    #[mod_api::__subscriptions]
    impl Hooks for Vanish {
        fn player_spawn_location(
            &self,
            host: &mut dyn ServerHost,
            event: &mut PlayerSpawnLocationEvent<'_>,
        ) {
            let node = mod_api::PermissionNode::new(
                "staff-tools.vanish.see",
                mod_api::PermissionValueType::Boolean,
            );
            if let Some(player) = host.player(event.player) {
                player.hide_node(host, Some(&node));
            }
        }
    }

    /// A player a proxy holds is not placed, so its login hooks, which may hide it, have not run.
    #[test]
    #[ignore = "daily"]
    fn a_held_arrival_is_in_no_status_answer() {
        crate::game::native_guest_turn_tests::with_guests(|game| {
            let hub = &mut game.lan.as_mut().unwrap().hub;
            let address = "127.0.0.1:1".parse().unwrap();
            assert!(hub.lan.shared.try_admit(address, 12, "guest12").is_none());
            hub.update_guest(12, |g| {
                g.placed = false;
                g.held = true;
            })
            .unwrap();
            let online = |game: &crate::game::Game<'_>| {
                let status = game.lan.as_ref().unwrap().hub.lan.shared.status_json();
                let status: serde_json::Value = serde_json::from_str(&status).unwrap();
                status["players"]["online"].as_u64()
            };
            game.announce_guest_joined(12, None);
            assert_eq!(online(game), Some(0));
            // What placing the arrival does (`arrival_placed`).
            game.announce_login(12, "guest12");
            // Any change of names builds the next answer anew.
            let hub = &game.lan.as_ref().unwrap().hub;
            hub.lan.shared.change_names(0, 99, |_| {});
            assert_eq!(online(game), Some(1));
        });
    }

    #[test]
    #[ignore = "daily"]
    fn vanished_join_sends_no_announcement_or_tab_entry() {
        use horizon_client::lan::PlayerSender;
        use horizon_protocol::packets::play::Clientbound as C;
        use std::sync::{Arc, mpsc};

        let mods: mod_api::Mods = vec![ModEntry::new("vanish", Box::new(Vanish))].into();
        mod_platform::testing::with_mods(mods, || {
            crate::game::native_guest_turn_tests::with_guests(|game| {
                let (tx, rx) = mpsc::channel();
                let hub = &mut game.lan.as_mut().unwrap().hub;
                hub.update_guest(12, |g| g.sender = PlayerSender::new(tx, Arc::default()));
                hub.update_guest(13, |g| g.placed = false);
                // The players' own entries, which their joins sent.
                hub.end_tick();
                let _ = crate::game::native_stations_tests::sent(&rx);
                assert!(game.player(13).is_none());
                // The spawn search can choose a neighbouring chunk. Placement
                // waits for the 7x7 square around that result.
                for x in -4..=4 {
                    for z in -4..=4 {
                        game.streaming.insert_remote(
                            &mut game.world,
                            horizon_client::chunk::Chunk::empty(x, z),
                        );
                    }
                }
                game.lan_guest_joined(13, &[], [3.0, 64.0, 5.0]);

                let hub = &game.lan.as_ref().unwrap().hub;
                assert!(hub.guest(13).unwrap().placed);
                assert!(!hub.guest(12).unwrap().sender.has_tab_entry(13));
                for packet in crate::game::native_stations_tests::sent(&rx) {
                    assert!(!matches!(packet, C::SystemChat(_) | C::PlayerInfoUpdate(_)));
                }
            });
        });
    }

    /// Places every joining player at `1, 70, 2` facing 90 degrees.
    struct Lobby;
    #[mod_api::__subscriptions]
    impl Hooks for Lobby {
        fn player_spawn_location(
            &self,
            _: &mut dyn ServerHost,
            event: &mut PlayerSpawnLocationEvent<'_>,
        ) {
            *event.position = [1.0, 70.0, 2.0];
            event.yaw = 90.0;
        }
    }

    /// A listener's position and look are what the joining guest is placed with, and the level
    /// they were in stays.
    #[test]
    #[ignore = "daily"]
    fn a_mod_moves_a_joining_player_before_placement() {
        let mods: mod_api::Mods = vec![ModEntry::new("lobby", Box::new(Lobby))].into();
        mod_platform::testing::with_mods(mods, || {
            crate::game::native_guest_turn_tests::with_guests(|game| {
                game.mods_place_joining_player(13);
                let g = game.lan.as_ref().unwrap().hub.guest(13).unwrap();
                assert_eq!(g.position, [1.0, 70.0, 2.0]);
                assert_eq!(g.yaw, 90.0);
                assert_eq!(g.dimension, "minecraft:overworld");
                let other = game.lan.as_ref().unwrap().hub.guest(12).unwrap();
                assert_eq!(
                    other.position,
                    [3.0, 64.0, 5.0],
                    "another guest is not moved"
                );
            });
        });
    }
}

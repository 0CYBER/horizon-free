//! A command that goes to every region, and a region that splits before or after it has run it.
use super::tests::{region_of_two_far_players, spare_game};
use super::*;
use crate::game::native_guest_turn_tests::guest;
use horizon_core::geometry::Vec3;

const EVERYBODY: &str = "experience add @a 5 levels";

/// The levels of the players 12 and 13, in the games that hold them.
fn levels<const N: usize>(games: [&Game<'_>; N]) -> [i32; 2] {
    let guests = games.map(|g| &g.lan.as_ref().unwrap().hub.guests);
    [12, 13].map(|conn| {
        let guest = (guests.iter().flat_map(|g| g.iter())).find(|g| g.conn == conn);
        guest.expect("in one of them").xp_level
    })
}

/// The player 13 goes from one game to the other.
fn give_bob(from: &mut Game<'_>, to: &mut Game<'_>) {
    let guests = &mut from.lan.as_mut().unwrap().hub.guests;
    let at = guests.iter().position(|g| g.conn == 13).unwrap();
    let bob = guests.remove(at);
    to.lan.as_mut().unwrap().hub.guests.push(bob);
}

/// The server's game over the region and the `live` ones, without players.
fn server_of(region: &mut Game<'_>, live: Vec<RegionId>) -> Box<Game<'static>> {
    let host = region.lan.as_ref().unwrap();
    host.hub.publish_roster();
    let shell = host.region_shell();
    let mut server = spare_game(region);
    server.copy_world_settings_from(region);
    server.lan = Some(shell);
    server.regions.worker = false;
    server.regions.tasks = Arc::clone(&region.regions.tasks);
    server.regions.tasks.set_live(live);
    server
}

/// The server's game sends the command to the region and, if it is for everybody, to another one (50). `test` gets the
/// region, and the half that split off it after `before`.
fn split_after(
    command: &str,
    before: impl FnOnce(&mut Game<'_>),
    test: impl FnOnce(&mut Game<'_>, &mut Game<'_>, RegionId),
) {
    region_of_two_far_players(|region, spare, shared, spares| {
        spares.give(spare);
        let mut server = server_of(region, vec![7, 50]);
        server.regions.tasks.set_level_map(region.dim, Some(shared));
        server.build_registries();
        server.console_run_line(command);
        before(region);
        let born = region.region_topology().born.into_iter().next();
        let mut born = born.expect("the far player's half");
        test(region, &mut born.game, born.id);
    });
}

#[test]
#[ignore = "daily"]
fn a_command_that_waits_in_a_region_that_splits_runs_in_both_halves() {
    crate::game::region_teleport_tests::on_server_stack(|| {
        split_after(
            EVERYBODY,
            |_| {},
            |a, b, _| {
                a.run_queued_tasks();
                b.run_queued_tasks();
                assert_eq!(levels([a, b]), [5, 5]);
            },
        );
    });
}

/// A command for a place is given to the one region that owns it.
#[test]
#[ignore = "daily"]
fn a_command_given_to_one_region_runs_once_though_it_splits() {
    crate::game::region_teleport_tests::on_server_stack(|| {
        split_after(
            "summon minecraft:pig 3 64 5",
            |_| {},
            |a, b, _| {
                // What the half sends back to the region runs there.
                b.run_queued_tasks();
                a.run_queued_tasks();
                let pigs = [&*a, &*b].map(|game| {
                    (game.mobs.iter().filter(|m| m.kind.id == "minecraft:pig")).count()
                });
                assert_eq!(pigs, [1, 0]);
            },
        );
    });
}

/// A region kills the cows at a place no region owns. While that waits in the server's game, a region is made from it
/// over the same place, in this level or in another one.
#[test]
#[ignore = "daily"]
fn a_command_for_a_place_does_not_run_in_another_level() {
    for (level, lives) in [(Dim::Overworld, false), (Dim::Nether, true)] {
        crate::game::region_teleport_tests::on_server_stack(move || {
            region_of_two_far_players(|region, mut new, shared, spares| {
                let server = server_of(region, vec![7]);
                let tasks = Arc::clone(&region.regions.tasks);
                tasks.set_level_map(region.dim, Some(Arc::clone(&shared)));
                region
                    .console_run_line("kill @e[type=minecraft:cow,x=-3000,y=64,z=5,distance=..20]");
                let home = std::mem::replace(&mut region.dim, level);
                new.copy_world_settings_from(region);
                region.dim = home;
                new.lan = Some(server.lan.as_ref().unwrap().region_shell());
                new.regions.tasks = tasks;
                new.regions.link = Some(RegionLink {
                    shared,
                    id: 60,
                    spares,
                    ids: Arc::new(AtomicU64::new(60)),
                    pool: Arc::new(AtomicU32::new(2_000_000)),
                });
                let kind = region.res.mob_types().get("minecraft:cow").unwrap().clone();
                new.mobs
                    .push(Mob::new(303, kind, Vec3::new(-3000.0, 64.0, 5.0), 0.0));
                server.region_born(&mut new, 60);
                new.run_queued_tasks();
                assert_eq!(new.mobs.iter().any(|m| m.health > 0.0), lives, "{level:?}");
            });
        });
    }
}

/// The command is typed in the Overworld, and the region with the players is the Nether's.
#[test]
#[ignore = "daily"]
fn a_command_for_a_place_runs_in_the_level_it_names() {
    crate::game::region_teleport_tests::on_server_stack(|| {
        region_of_two_far_players(|region, _, shared, _| {
            region.dim = Dim::Nether;
            for conn in [12, 13] {
                let hub = &mut region.lan.as_mut().unwrap().hub;
                hub.update_guest(conn, |g| g.dimension = Dim::Nether.id().into())
                    .unwrap();
            }
            let mut server = server_of(region, vec![7]);
            server.regions.tasks.set_level_map(region.dim, Some(shared));
            server.dim = Dim::Overworld;
            for (level, at, levels_then) in [
                ("overworld", "as @a[distance=0..]", [0, 0]),
                ("the_nether", "as @a[distance=0..]", [5, 5]),
                (
                    "the_nether",
                    "positioned 3 64 5 as @a[distance=..20]",
                    [10, 5],
                ),
                // The place 24 64 40, where the command is sent from, is 3 64 5 there.
                ("the_nether", "as @a[distance=..20]", [15, 5]),
            ] {
                server.console_run_line(&format!(
                    "execute positioned 24 64 40 in minecraft:{level} {at} run experience add @s 5 levels"
                ));
                region.run_queued_tasks();
                assert_eq!(levels([region]), levels_then, "{level} {at}");
            }
        });
    });
}

/// A region holds the players near the same place in the level the command is typed in.
#[test]
#[ignore = "daily"]
fn a_command_for_another_level_finds_nobody_in_the_region_it_is_typed_in() {
    crate::game::region_teleport_tests::on_server_stack(|| {
        region_of_two_far_players(|region, _, _, _| {
            let _server = server_of(region, vec![7]);
            for (level, near) in [("the_nether", 0), ("overworld", 5)] {
                region.console_run_line(&format!(
                    "execute in minecraft:{level} positioned 3 64 5 as @a[distance=..20] run experience add @s 5 levels"
                ));
                assert_eq!(levels([region]), [near, 0], "{level}");
            }
        });
    });
}

/// The region holds all that is near the place, so the command after `run` goes out from there.
#[test]
#[ignore = "daily"]
fn a_command_for_everybody_reaches_them_from_an_execute_at_a_place() {
    crate::game::region_teleport_tests::on_server_stack(|| {
        region_of_two_far_players(|region, _, shared, _| {
            let mut server = server_of(region, vec![7]);
            server.regions.tasks.set_level_map(region.dim, Some(shared));
            give_bob(region, &mut server);
            region.console_run_line(&format!(
                "execute positioned 3 64 5 as @a[distance=..20] run {EVERYBODY}"
            ));
            server.run_queued_tasks();
            assert_eq!(levels([region, &server]), [5, 5]);
        });
    });
}

/// The command goes after the player 13, whom it only reads from, and they come to the region it was typed in.
#[test]
#[ignore = "daily"]
fn a_command_that_reads_from_a_player_runs_where_it_was_typed_too() {
    crate::game::region_teleport_tests::on_server_stack(|| {
        region_of_two_far_players(|region, _, _, _| {
            let mut server = server_of(region, vec![7]);
            give_bob(region, &mut server);
            region.console_run_line(
                "data modify storage test:read health set from entity guest13 Health",
            );
            let read = |game: &Game<'_>| game.score.storage.get("test:read").get("health").cloned();
            assert_eq!(read(region), None);
            give_bob(&mut server, region);
            region.run_queued_tasks();
            assert_eq!(
                read(region),
                Some(horizon_core::nbt::Tag::Float(7.5f32.to_bits()))
            );
        });
    });
}

/// The player 13 has the command in the server's game, and comes to the region before that runs it.
#[test]
#[ignore = "daily"]
fn a_command_reads_from_a_player_who_has_had_it() {
    crate::game::region_teleport_tests::on_server_stack(|| {
        region_of_two_far_players(|region, _, _, _| {
            let held = |game: &Game<'_>, conn| {
                let guests = &game.lan.as_ref().unwrap().hub.guests;
                let guest = guests.iter().find(|g| g.conn == conn).unwrap();
                guest.inventory[0].as_ref().map(|s| s.item.to_string())
            };
            region.build_registries();
            region
                .console_run_line("item replace entity guest13 container.0 with minecraft:emerald");
            let mut server = server_of(region, vec![7]);
            give_bob(region, &mut server);
            server.console_run_line(
                "item replace entity @a container.0 from entity guest13 container.0",
            );
            give_bob(&mut server, region);
            region.run_queued_tasks();
            assert_eq!(held(region, 12).as_deref(), Some("minecraft:emerald"));
        });
    });
}

/// The server's game has run the command when a player joins it. What waited in a region that hung goes to that game.
#[test]
#[ignore = "daily"]
fn a_command_does_not_reach_who_joins_after_it() {
    crate::game::region_teleport_tests::on_server_stack(|| {
        region_of_two_far_players(|region, _, _, _| {
            let mut server = server_of(region, vec![7]);
            server.console_run_line(EVERYBODY);
            let mut late = guest(14, 99);
            late.placed = true;
            (server.lan.as_mut().unwrap().hub.guests).push(late);
            server
                .regions
                .tasks
                .merge_region(7, crate::game::region_tasks::SERVER);
            server.run_queued_tasks();
            let guests = &server.lan.as_ref().unwrap().hub.guests;
            assert_eq!(guests.iter().next().unwrap().xp_level, 0);
        });
    });
}

/// The new half then takes in a region where the command still waits.
#[test]
#[ignore = "daily"]
fn a_command_a_region_ran_before_it_split_does_not_run_again_in_the_new_half() {
    crate::game::region_teleport_tests::on_server_stack(|| {
        split_after(
            EVERYBODY,
            |region| {
                region.run_queued_tasks();
            },
            |a, b, born| {
                let tasks = Arc::clone(&b.regions.tasks);
                assert!(tasks.merge_would_repeat(born, 50), "they wait");
                tasks.merge_region(50, born);
                b.run_queued_tasks();
                assert_eq!(levels([a, b]), [5, 5]);
            },
        );
    });
}

/// The watchdog lets a region go that splits before (`split_first`) or after that, in the tick it never ends: nobody is
/// given the new half, so nothing may wait for it.
fn let_go_around_a_split(split_first: bool) {
    region_of_two_far_players(|region, spare, shared, spares| {
        spares.give(spare);
        let mut server = server_of(region, vec![7]);
        let mut slot = Slot::new(spare_game(region), 7);
        std::mem::forget(slot.game.take());
        region.regions.abandoned = Some(Arc::clone(&slot.cell.abandoned));
        let mut set = ResidentSet {
            games: vec![slot],
            lent: Arc::default(),
            shared: Arc::clone(&shared),
        };
        let split = |region: &mut Game<'_>| {
            let born = region.region_topology().born;
            assert_eq!(born.len(), 1, "the far player's half");
            std::mem::forget(born);
        };
        if split_first {
            split(region);
            assert_eq!(server.regions.tasks.live().len(), 2);
        }
        server.let_region_go(&mut set, 0, None, "its tick hangs (test)");
        if split_first {
            let owner = shared.map.owner_of_chunk((300, 0));
            assert!(owner.is_none(), "nobody can load the ground");
        } else {
            split(region);
        }
        assert!(server.regions.tasks.live().is_empty());
    });
}

#[test]
#[ignore = "daily"]
fn a_half_that_never_arrives_goes_with_the_region_it_split_off() {
    crate::game::region_teleport_tests::on_server_stack(|| let_go_around_a_split(true));
}

#[test]
#[ignore = "daily"]
fn a_region_that_was_let_go_adds_no_half() {
    crate::game::region_teleport_tests::on_server_stack(|| let_go_around_a_split(false));
}

/// The player 12 logs in again while their region still has them: the command finds them there alone.
#[test]
#[ignore = "daily"]
fn a_command_reaches_who_is_logging_in_again() {
    crate::game::region_teleport_tests::on_server_stack(|| {
        region_of_two_far_players(|region, _, _, _| {
            let mut server = server_of(region, vec![7]);
            (server.lan.as_mut().unwrap().hub.guests).push(guest(14, 12));
            server.console_run_line(EVERYBODY);
            region.run_queued_tasks();
            assert_eq!(levels([region]), [5, 5]);
        });
    });
}

/// The player 12 left before their region ran the command, and came back to the server's game, which had run it. From
/// there they go to a region made for them.
#[test]
#[ignore = "daily"]
fn a_command_goes_after_who_came_back_into_a_new_region() {
    crate::game::region_teleport_tests::on_server_stack(|| {
        region_of_two_far_players(|region, mut new, _, _| {
            let mut server = server_of(region, vec![7]);
            server.console_run_line(EVERYBODY);
            new.lan = Some(server.lan.as_ref().unwrap().region_shell());
            new.copy_world_settings_from(region);
            new.regions.tasks = Arc::clone(&region.regions.tasks);
            let mut back = guest(14, 12);
            back.placed = true;
            new.lan.as_mut().unwrap().hub.guests.push(back);
            server.region_born(&mut new, 60);
            new.run_queued_tasks();
            let guests = &new.lan.as_ref().unwrap().hub.guests;
            assert_eq!(guests.iter().next().unwrap().xp_level, 5);
        });
    });
}

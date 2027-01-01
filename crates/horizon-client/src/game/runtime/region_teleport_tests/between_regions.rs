//! Who and what is between two games when a save begins: no tick comes that would take it in first.
use super::*;
use horizon_client::lan::playerdata;
use horizon_core::nbt::Tag;

/// [`regions_apart`], with all of it saved and every region known to the others: a command finds their players.
fn apart_and_saved<'a>(
    resources: &'a mut Option<Arc<Resources>>,
    folder: &str,
    names: &[&'static str],
) -> (Game<'a>, Vec<Bot>, f64) {
    let (mut game, bots, y) = regions_apart(resources, folder, names);
    game.tick_server(false).expect("a tick");
    game.save_game().expect("a flush before");
    (game, bots, y)
}

fn file(root: &std::path::Path, name: &str) -> Tag {
    let file = playerdata::path(root, offline_uuid(name));
    horizon_client::save::read_dat(&file).expect(name)
}

/// Alpha's file had a pearl far away, in a chunk that is not loaded: as at a login.
fn a_pearl_comes_back(game: &mut Game<'_>) -> Tag {
    let uuid = Tag::IntArray(vec![1, 2, 3, 4]);
    let owner = playerdata::uuid_ints(offline_uuid("Alpha"));
    let double = |v: f64| Tag::Double(v.to_bits());
    let pearl = Tag::Compound(
        [
            ("id".into(), Tag::String("minecraft:ender_pearl".into())),
            ("UUID".into(), uuid.clone()),
            ("Owner".into(), Tag::IntArray(owner.to_vec())),
            ("NoGravity".into(), Tag::Byte(1)),
            (
                "Pos".into(),
                Tag::List(vec![double(-9600.5), double(100.0), double(5.5)]),
            ),
            (
                "ender_pearl_dimension".into(),
                Tag::String("minecraft:overworld".into()),
            ),
        ]
        .into_iter()
        .collect(),
    );
    in_region(game, "Alpha", |w| {
        let guests = &mut w.lan.as_mut().unwrap().hub.guests;
        let conn = guests.iter().next().unwrap().conn;
        guests.update_all(|g| {
            let saved = g
                .saved
                .get_or_insert_with(|| Tag::Compound(Default::default()));
            if let Tag::Compound(map) = saved {
                map.insert("ender_pearls".into(), Tag::List(vec![pearl.clone()]));
            }
        });
        w.load_and_spawn_ender_pearls(conn);
    })
    .expect("Alpha's region");
    uuid
}

/// How often the pearl `uuid` is in Alpha's file.
fn in_file(root: &std::path::Path, uuid: &Tag) -> usize {
    match file(root, "Alpha").get("ender_pearls") {
        Some(Tag::List(pearls)) => pearls
            .iter()
            .filter(|p| p.get("UUID") == Some(uuid))
            .count(),
        _ => 0,
    }
}

#[test]
#[ignore = "daily"]
fn a_flush_has_a_pearl_that_waits_for_its_chunk() {
    on_server_stack(|| {
        let mut resources = None;
        let (mut game, _bots, _) =
            apart_and_saved(&mut resources, "between-pearl", &["Alpha", "Bravo"]);

        let uuid = a_pearl_comes_back(&mut game);
        game.save_game().expect("save-all flush");
        let root = game.world_root.clone();
        let in_chunk = game.save.load_entities(-601, 0).len();
        assert_eq!(in_file(&root, &uuid) + in_chunk, 1);
    });
}

/// It joins the world in another region than its thrower's: from then on their file is without it.
#[test]
#[ignore = "daily"]
fn a_pearl_that_joins_the_world_far_from_its_thrower_leaves_their_file() {
    on_server_stack(|| {
        let mut resources = None;
        let (mut game, _bots, _) =
            apart_and_saved(&mut resources, "between-landed", &["Alpha", "Bravo"]);
        let pearl = a_pearl_comes_back(&mut game);
        let root = game.world_root.clone();
        game.save_game().expect("a save before its chunk is there");
        assert_eq!(in_file(&root, &pearl), 1);
        until(&mut game, "the pearl in the world", 120, |g| {
            in_region(g, "Alpha", |w| {
                let guests = &w.lan.as_ref().unwrap().hub.guests;
                let guest = guests.iter().next().unwrap();
                (guest.saved.as_ref()).is_none_or(|file| file.get("ender_pearls").is_none())
            }) == Some(true)
        });
        let save = game.save.clone();
        game.stop_dedicated(false).expect("the stop's save");
        let saved = save.load_entities(-601, 0);
        let in_chunk = saved.iter().filter(|e| e.get("UUID") == Some(&pearl));
        assert_eq!((in_file(&root, &pearl), in_chunk.count()), (0, 1));
    });
}

#[test]
#[ignore = "daily"]
fn a_stop_has_a_pearl_that_waits_for_its_chunk() {
    on_server_stack(|| {
        let mut resources = None;
        let (mut game, _bots, _) =
            apart_and_saved(&mut resources, "between-pearl-stop", &["Alpha", "Bravo"]);

        let uuid = a_pearl_comes_back(&mut game);
        let root = game.world_root.clone();
        game.stop_dedicated(false).expect("the stop's save");
        assert_eq!(in_file(&root, &uuid), 1);
    });
}

/// It waits in the server's game, which holds its chunk. Who leaves meanwhile has it in their file, once, and it joins
/// no level without them.
#[test]
#[ignore = "daily"]
fn a_player_who_leaves_takes_the_pearl_that_waits_for_its_chunk() {
    on_server_stack(|| {
        let mut resources = None;
        let (mut game, bots, _) =
            apart_and_saved(&mut resources, "between-pearl-leave", &["Alpha", "Bravo"]);

        let uuid = a_pearl_comes_back(&mut game);
        bots[0].hang_up();
        until(&mut game, "Alpha gone", 120, |g| find(g, "Alpha").is_none());
        let mut ticks = 0;
        until(&mut game, "its chunk had time to load", 120, |_| {
            ticks += 1;
            ticks > 100
        });
        game.save_game().expect("save-all flush");
        let root = game.world_root.clone();
        assert_eq!(in_file(&root, &uuid), 1);
        game.enter_level(Dim::Overworld).unwrap();
        let in_world = |w: &Game<'_>| w.creatures.projectiles.len();
        assert_eq!(in_world(&game), 0);
    });
}

fn place(tag: &Tag) -> [f64; 3] {
    let Some(Tag::List(at)) = tag.get("Pos") else {
        panic!("{tag:?}");
    };
    let number = |v: &Tag| match v {
        Tag::Double(v) => f64::from_bits(*v),
        _ => f64::NAN,
    };
    [number(&at[0]), number(&at[1]), number(&at[2])]
}

/// How many emeralds the player file `tag` has.
fn emeralds(tag: &Tag) -> i32 {
    let Some(Tag::List(items)) = tag.get("Inventory") else {
        return 0;
    };
    let emerald = Tag::String("minecraft:emerald".into());
    (items.iter())
        .filter(|item| item.get("id") == Some(&emerald))
        .map(|item| match item.get("count") {
            Some(Tag::Int(n)) => *n,
            _ => 0,
        })
        .sum()
}

const SENT: [&str; 4] = ["Alpha", "Bravo", "Charlie", "Delta"];

/// Where [`SENT`] are sent: into another's region, to ground nobody has loaded, and into two levels nobody is in.
fn places(y: f64) -> [(Dim, [f64; 3]); 4] {
    [
        (Dim::Overworld, [4810.5, y, 7.5]),
        (Dim::Overworld, [-9600.5, y, 5.5]),
        (Dim::Nether, [100.5, 70.0, 100.5]),
        (Dim::End, [300.5, 80.0, 300.5]),
    ]
}

/// Each player has changed since the last save, `send` sends them on, and the server stops `ticks` ticks later: every
/// file has what the player has, at the place they were sent to.
fn a_stop_after(
    folder: &str,
    ticks: u32,
    given: i32,
    send: impl Fn(&mut Game<'_>, &str, Dim, [f64; 3]),
) {
    let mut resources = None;
    let (mut game, _bots, y) = apart_and_saved(&mut resources, folder, &SENT);

    for (name, food) in SENT.into_iter().zip(7..) {
        in_region(&mut game, name, |w| {
            let guests = &mut w.lan.as_mut().unwrap().hub.guests;
            guests.update_all(|g| {
                g.food = food;
                g.motion.as_mut().expect(name).fall_distance = 30.0;
            });
        })
        .expect(name);
    }
    for (name, (dim, at)) in SENT.into_iter().zip(places(y)) {
        send(&mut game, name, dim, at);
    }
    for _ in 0..ticks {
        game.tick_server(false).expect("a tick");
    }
    let root = game.world_root.clone();
    game.stop_dedicated(false).expect("the stop's save");
    for ((name, food), (dim, at)) in SENT.into_iter().zip(7..).zip(places(y)) {
        let tag = file(&root, name);
        assert_eq!(tag.get("foodLevel"), Some(&Tag::Int(food)), "{name}");
        let level = Tag::String(dim.id().into());
        assert_eq!(tag.get("Dimension"), Some(&level), "{name}");
        assert_eq!(place(&tag), at, "{name}");
        assert_eq!(emeralds(&tag), given, "{name}");
        if dim != Dim::Overworld {
            let fall = tag.get("fall_distance");
            assert_eq!(fall, Some(&Tag::Double(0f64.to_bits())), "{name}");
        }
    }
}

fn teleport(game: &mut Game<'_>, name: &str, dim: Dim, position: [f64; 3]) {
    let arrival = super::super::region_tasks::Arrival {
        dim,
        position,
        rotation: None,
        keep_motion: false,
    };
    in_region(game, name, |w| {
        w.teleport_player_task(offline_uuid(name), arrival);
    })
    .expect(name);
}

#[test]
#[ignore = "daily"]
fn a_stop_saves_players_where_they_were_sent() {
    on_server_stack(|| a_stop_after("between-stop", 0, 0, teleport));
}

#[test]
#[ignore = "daily"]
fn a_stop_a_tick_later_saves_players_where_they_were_sent() {
    on_server_stack(|| a_stop_after("between-stop-1", 1, 0, teleport));
}

#[test]
#[ignore = "daily"]
fn a_stop_a_few_ticks_later_saves_players_where_they_were_sent() {
    on_server_stack(|| a_stop_after("between-stop-3", 3, 0, teleport));
}

struct NoTrips;
#[mod_api::__subscriptions]
impl mod_api::Hooks for NoTrips {
    fn entity_travel_to_dimension(
        &self,
        _: &mut dyn mod_api::ServerHost,
        event: &mut mod_api::EntityTravelToDimensionEvent,
    ) -> mod_api::Flow {
        match event.dimension.to_string().as_str() {
            "minecraft:the_nether" => mod_api::Flow::Cancel,
            _ => mod_api::Flow::Continue,
        }
    }
}

/// A mod lets nobody into the Nether. It is asked about the End as well.
#[test]
#[ignore = "daily"]
fn a_stop_makes_no_trip_that_a_mod_refuses() {
    on_server_stack(|| {
        let entry = mod_api::ModEntry::new("notrips", Box::new(NoTrips));
        let mods: mod_api::Mods = vec![entry].into();
        crate::game::api_values::install_parts(&mods).unwrap();
        mod_platform::testing::with_mods(mods, || {
            let mut resources = None;
            let (mut game, _bots, _) =
                apart_and_saved(&mut resources, "between-refused", &["Alpha", "Bravo"]);
            game.lan.as_mut().unwrap().hub.mods_loaded = true;
            game.native_lifecycle_open_started();
            game.native_lifecycle_world_ready();
            let before = place(&file(&game.world_root, "Alpha"));
            teleport(&mut game, "Alpha", Dim::Nether, [-300.5, 70.0, 5.5]);
            teleport(&mut game, "Bravo", Dim::End, [100.5, 70.0, 5.5]);
            let root = game.world_root.clone();
            game.stop_dedicated(false).expect("the stop's save");
            for (name, level, at) in [
                ("Alpha", "minecraft:overworld", before),
                ("Bravo", "minecraft:the_end", [100.5, 70.0, 5.5]),
            ] {
                let file = file(&root, name);
                let level = Tag::String(level.into());
                assert_eq!((place(&file), file.get("Dimension")), (at, Some(&level)));
            }
        });
    });
}

/// A teleport wakes a sleeper: their file has no bed.
#[test]
#[ignore = "daily"]
fn a_stop_wakes_a_sleeper_who_was_sent_on() {
    on_server_stack(|| {
        let mut resources = None;
        let (mut game, _bots, y) =
            apart_and_saved(&mut resources, "between-sleeper", &["Alpha", "Bravo"]);
        let bed = [3, y as i32, -8];
        in_region(&mut game, "Alpha", |w| {
            let line = format!("setblock 3 {y} -8 minecraft:red_bed[part=head]");
            assert!(w.native_run_command(&line));
            let guests = &mut w.lan.as_mut().unwrap().hub.guests;
            guests.update_all(|g| (g.bed, g.sleeping) = (Some(bed), true));
        })
        .expect("Alpha's region");
        let at = [-9600.5, y, 5.5];
        teleport(&mut game, "Alpha", Dim::Overworld, at);
        let root = game.world_root.clone();
        game.stop_dedicated(false).expect("the stop's save");
        let tag = file(&root, "Alpha");
        assert_eq!(place(&tag), at);
        assert_eq!(tag.get("sleeping_pos"), None);
    });
}

fn command(game: &mut Game<'_>, name: &str, dim: Dim, [x, y, z]: [f64; 3]) {
    let level = dim.id();
    for line in [
        format!("execute in {level} run tp {name} {x} {y} {z}"),
        format!("give {name} minecraft:emerald 5"),
    ] {
        game.console_run_line(&line);
    }
}

#[test]
#[ignore = "daily"]
fn a_stop_runs_the_commands_sent_to_players() {
    on_server_stack(|| a_stop_after("between-commands", 0, 5, command));
}

#[test]
#[ignore = "daily"]
fn a_stop_a_tick_later_runs_the_commands_sent_to_players() {
    on_server_stack(|| a_stop_after("between-commands-1", 1, 5, command));
}

/// The first teleport makes the server's game their holder, which makes the second itself.
#[test]
#[ignore = "daily"]
fn a_stop_runs_every_teleport_sent_to_a_player() {
    on_server_stack(|| {
        a_stop_after("between-twice", 0, 15, |game, name, dim, at| {
            command(game, name, Dim::Overworld, [-14400.5, 100.0, 5.5]);
            command(game, name, Dim::Nether, [-300.5, 70.0, 5.5]);
            command(game, name, dim, at);
        });
    });
}

/// The first player of the game `w` gives everybody emeralds.
fn give_everybody(w: &mut Game<'_>) {
    let conn = w.lan.as_ref().unwrap().hub.guests[0].conn;
    w.run_guest_command(crate::game::lan_actions::GuestCommand {
        conn,
        command: "give @a minecraft:emerald 5".into(),
        permission: 4,
        integrated: false,
        quiet: false,
    });
}

/// A command for everybody in Alpha's region, which then sends them to the server's game.
fn for_everybody(w: &mut Game<'_>) {
    give_everybody(w);
    let arrival = super::super::region_tasks::Arrival {
        dim: Dim::Nether,
        position: [-300.5, 70.0, 5.5],
        rotation: None,
        keep_motion: false,
    };
    w.teleport_player_task(offline_uuid("Alpha"), arrival);
}

/// Alpha's region has given them theirs, and sends them to the server's game, which has yet to run the command.
#[test]
#[ignore = "daily"]
fn a_stop_gives_what_is_for_everybody_once_to_who_is_on_the_way() {
    on_server_stack(|| {
        let mut resources = None;
        let (mut game, _bots, _) =
            apart_and_saved(&mut resources, "between-everybody", &["Alpha", "Bravo"]);
        in_region(&mut game, "Alpha", for_everybody).expect("Alpha's region");
        let root = game.world_root.clone();
        game.stop_dedicated(false).expect("the stop's save");
        for name in ["Alpha", "Bravo"] {
            assert_eq!(emeralds(&file(&root, name)), 5, "{name}");
        }
    });
}

/// The same when their region does both only at the stop, after the server's game has had its turn.
#[test]
#[ignore = "daily"]
fn a_stop_gives_what_is_for_everybody_once_to_who_leaves_their_region_at_the_stop() {
    on_server_stack(|| {
        let mut resources = None;
        let (mut game, _bots, _) = apart_and_saved(
            &mut resources,
            "between-everybody-late",
            &["Alpha", "Bravo"],
        );
        let alpha = region_of_player(&mut game, "Alpha").expect("Alpha's region");
        game.regions.tasks.region(alpha, for_everybody, None);
        let root = game.world_root.clone();
        game.stop_dedicated(false).expect("the stop's save");
        for name in ["Alpha", "Bravo"] {
            assert_eq!(emeralds(&file(&root, name)), 5, "{name}");
        }
    });
}

/// The same with a command that another region sends at the stop, and a teleport that waits for the player: whichever
/// region's turn comes first.
fn from_another_region(folder: &str, sender: &str, sent_on: &str) {
    let mut resources = None;
    let (mut game, _bots, _) = apart_and_saved(&mut resources, folder, &["Alpha", "Bravo"]);
    let region = region_of_player(&mut game, sender).expect(sender);
    game.regions.tasks.region(region, give_everybody, None);
    game.console_run_line(&format!(
        "execute in minecraft:the_nether run tp {sent_on} -300.5 70 5.5"
    ));
    let root = game.world_root.clone();
    game.stop_dedicated(false).expect("the stop's save");
    for name in [sender, sent_on] {
        assert_eq!(emeralds(&file(&root, name)), 5, "{name}");
    }
}

#[test]
#[ignore = "daily"]
fn a_stop_gives_what_another_region_sends_to_everybody_once() {
    on_server_stack(|| {
        from_another_region("between-other-1", "Alpha", "Bravo");
        from_another_region("between-other-2", "Bravo", "Alpha");
    });
}

/// Where `name` stands, as a command names it.
fn stands(game: &mut Game<'_>, name: &str) -> String {
    let at = in_region(game, name, |w| {
        let guests = &w.lan.as_ref().unwrap().hub.guests;
        guests.iter().next().unwrap().position
    });
    let [x, y, z] = at.expect(name).map(|v| v.floor());
    format!("{x} {y} {z}")
}

/// Alpha's region and then Bravo's pass the command on, and both are sent away.
fn passed_on(folder: &str, send: impl Fn(&mut Game<'_>, &str)) {
    let names = ["Alpha", "Bravo", "Charlie"];
    let mut resources = None;
    let (mut game, _bots, _) = apart_and_saved(&mut resources, folder, &names);
    let (alpha, bravo) = (stands(&mut game, "Alpha"), stands(&mut game, "Bravo"));
    for (name, at) in [("Alpha", &alpha), ("Bravo", &bravo)] {
        let loaded = format!("execute if loaded {at}");
        until(&mut game, "the ground they stand on", 120, |g| {
            in_region(g, name, |w| w.native_run_command(&loaded)) == Some(true)
        });
    }
    for name in ["Alpha", "Bravo"] {
        send(&mut game, name);
    }
    game.console_run_line(&format!(
        "execute if loaded {alpha} run execute if loaded {bravo} run give @a minecraft:emerald 5"
    ));
    let root = game.world_root.clone();
    game.stop_dedicated(false).expect("the stop's save");
    for name in names {
        assert_eq!(emeralds(&file(&root, name)), 5, "{name}");
    }
}

/// The teleports wait for the players, who leave after their regions' commands.
#[test]
#[ignore = "daily"]
fn a_stop_gives_what_two_regions_pass_on_once() {
    on_server_stack(|| {
        let send = |game: &mut Game<'_>, name: &str| {
            game.console_run_line(&format!(
                "execute in minecraft:the_nether run tp {name} -300.5 70 5.5"
            ));
        };
        passed_on("between-passed", send);
    });
}

/// The teleports come first.
#[test]
#[ignore = "daily"]
fn a_stop_gives_what_two_regions_pass_on_once_after_teleports() {
    on_server_stack(|| {
        let send = |game: &mut Game<'_>, name: &str| {
            let region = region_of_player(game, name).expect(name);
            let uuid = offline_uuid(name);
            let arrival = super::super::region_tasks::Arrival {
                dim: Dim::Nether,
                position: [-300.5, 70.0, 5.5],
                rotation: None,
                keep_motion: false,
            };
            let sent = move |w: &mut Game<'_>| w.teleport_player_task(uuid, arrival);
            game.regions.tasks.region(region, sent, None);
        };
        passed_on("between-passed-after", send);
    });
}

/// To the Nether, whose ground no region has: the server's game takes them in.
fn leaves(w: &mut Game<'_>, name: &str) {
    let arrival = super::super::region_tasks::Arrival {
        dim: Dim::Nether,
        position: [-300.5, 70.0, 5.5],
        rotation: None,
        keep_motion: false,
    };
    w.teleport_player_task(offline_uuid(name), arrival);
}

/// Bravo's region sends a command for everybody, and Alpha goes from their region to the server's game. `tick` has both
/// in the order of some tick, with every region at rest.
fn in_a_tick(folder: &str, tick: impl Fn(&mut Game<'_>, &dyn Fn(&mut Game<'_>))) {
    let mut resources = None;
    let (mut game, _bots, _) = apart_and_saved(&mut resources, folder, &["Alpha", "Bravo"]);
    tick(&mut game, &|game| {
        in_region(game, "Bravo", give_everybody).expect("Bravo's region");
    });
    for _ in 0..40 {
        game.tick_server(false).expect("a tick");
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(
        game.regions.tasks.tasks_left(),
        0,
        "the stop has none to run"
    );
    let root = game.world_root.clone();
    game.stop_dedicated(false).expect("the stop's save");
    for name in ["Alpha", "Bravo"] {
        assert_eq!(emeralds(&file(&root, name)), 5, "{name}");
    }
}

#[test]
#[ignore = "daily"]
fn what_is_for_everybody_is_given_once_to_who_goes_where_it_has_still_to_run() {
    on_server_stack(|| {
        in_a_tick("everybody-before", |game, send| {
            in_region(game, "Alpha", |_| {}).expect("at rest");
            send(game);
            in_region(game, "Alpha", |w| {
                w.run_queued_tasks();
                leaves(w, "Alpha");
            });
            game.deliver_server_handoffs();
            game.run_queued_tasks();
        });
    });
}

#[test]
#[ignore = "daily"]
fn what_is_for_everybody_is_given_to_who_goes_where_it_has_run() {
    on_server_stack(|| {
        in_a_tick("everybody-after", |game, send| {
            in_region(game, "Alpha", |_| {}).expect("at rest");
            send(game);
            in_region(game, "Alpha", |w| leaves(w, "Alpha"));
            game.run_queued_tasks();
            game.deliver_server_handoffs();
        });
    });
}

#[test]
#[ignore = "daily"]
fn what_is_for_everybody_is_given_to_who_is_on_the_way_as_it_is_sent() {
    on_server_stack(|| {
        in_a_tick("everybody-sent", |game, send| {
            in_region(game, "Alpha", |w| leaves(w, "Alpha")).expect("Alpha's region");
            send(game);
            game.run_queued_tasks();
            game.deliver_server_handoffs();
        });
    });
}

/// Both are told to go while the tick of Alpha's region runs, which then fails.
#[test]
#[ignore = "daily"]
fn a_stop_with_a_region_that_failed_saves_the_others() {
    on_server_stack(|| {
        let mut resources = None;
        let (mut game, _bots, y) =
            apart_and_saved(&mut resources, "between-failed", &["Alpha", "Bravo"]);
        let alpha = region_of_player(&mut game, "Alpha").expect("Alpha's region");
        let begun = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let begins = Arc::clone(&begun);
        let fails = move |_: &mut Game<'_>| {
            begins.store(true, std::sync::atomic::Ordering::Release);
            std::thread::sleep(Duration::from_secs(1));
            panic!("the test's region fails");
        };
        game.regions.tasks.region(alpha, fails, None);
        until(&mut game, "Alpha's region in its tick", 120, |_| {
            begun.load(std::sync::atomic::Ordering::Acquire)
        });
        let at = [-9600.5, y, 5.5];
        command(&mut game, "Alpha", Dim::Overworld, at);
        command(&mut game, "Bravo", Dim::Overworld, at);
        let root = game.world_root.clone();
        let _ = game.stop_dedicated(false);
        let tag = file(&root, "Bravo");
        assert_eq!((place(&tag), emeralds(&tag)), (at, 5));
        assert_ne!(place(&file(&root, "Alpha")), at);
    });
}

#[test]
#[ignore = "daily"]
fn a_stop_has_an_entity_handed_to_another_region() {
    on_server_stack(|| {
        let mut resources = None;
        let (mut game, _bots, y) =
            apart_and_saved(&mut resources, "between-entity", &["Alpha", "Bravo"]);
        until(&mut game, "the chunk in Bravo's region", 120, |g| {
            in_region(g, "Bravo", |w| w.world.chunks.contains_key(&(300, 0))) == Some(true)
        });

        in_region(&mut game, "Alpha", |w| {
            w.next_entity += 1;
            let id = w.next_entity;
            let kind = w.res.mob_types().get("minecraft:sniffer").unwrap().clone();
            let at = horizon_core::geometry::Vec3::new(4806.5, y, 6.5);
            w.mobs.push(crate::game::Mob::new(id, kind, at, 0.0));
            w.hand_off_strays(None);
            assert!(w.mobs.iter().all(|m| m.id != id), "it is on its way");
        })
        .expect("Alpha's region");
        let save = game.save.clone();
        game.stop_dedicated(false).expect("the stop's save");
        let sniffer = Tag::String("minecraft:sniffer".into());
        let saved = save.load_entities(300, 0);
        let sniffers = saved.iter().filter(|e| e.get("id") == Some(&sniffer));
        assert_eq!(sniffers.count(), 1);
    });
}

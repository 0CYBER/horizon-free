/// A server by regions with Alpha near the spawn and Bravo 4800 blocks east, each in a region of their own, both
/// operators, Alpha's terrain loaded around them. Without `regions`, Alpha alone: the level is whole.
fn alpha_in_a_region<'a>(
    resources: &'a mut Option<Arc<Resources>>,
    folder: &str,
    regions: bool,
) -> (Game<'a>, Vec<Bot>) {
    alpha_in_a_region_in(resources, folder, regions, false)
}

/// [`alpha_in_a_region`], with the world the mods see open first when `open` (a dedicated server's does after its
/// levels load): the handles that riding and passengers go by exist then.
fn alpha_in_a_region_in<'a>(
    resources: &'a mut Option<Arc<Resources>>,
    folder: &str,
    regions: bool,
    open: bool,
) -> (Game<'a>, Vec<Bot>) {
    let (mut game, port) = serve_by_regions(resources, folder, 3);
    if open {
        game.native_lifecycle_open_started();
        game.native_lifecycle_world_ready();
    }
    let names: &[&'static str] = if regions {
        &["Alpha", "Bravo"]
    } else {
        &["Alpha"]
    };
    let bots = join_bots(&mut game, port, names);
    wait_for_bots(&mut game, &bots);
    grant_commands(&mut game, &bots);
    if regions {
        let y = find(&mut game, "Alpha").unwrap().position[1];
        let bravo = guest_conn(&game, "Bravo");
        game.teleport_to(Target::Guest(bravo), [4800.5, y, 5.5], None, true, false);
        until(&mut game, "two regions", 240, |g| {
            regions_of(g, Dim::Overworld) == 2
                && bots
                    .iter()
                    .all(|b| find(g, b.name).is_some_and(|h| h.region.is_some()))
        });
    }
    let mut waited = 0;
    until(&mut game, "the terrain around Alpha", 120, |_| {
        waited += 1;
        waited > 100 && bots[0].has_terrain()
    });
    (game, bots)
}

/// Ticks the server `n` times.
fn ticks(game: &mut Game<'_>, what: &str, n: u32) {
    let mut done = 0;
    until(game, what, 240, |_| {
        done += 1;
        done > n
    });
}

/// The block at `pos` where the server holds Alpha's ground (Alpha's region's game, or its own): its name and
/// state.
fn block_at_alpha(game: &mut Game<'_>, pos: [i32; 3]) -> String {
    let name = |w: &mut Game<'_>| {
        let state = w.world.block(pos[0], pos[1], pos[2]);
        let lit = w
            .pack
            .assets
            .registry
            .default_state("minecraft:redstone_lamp")
            != Some(state);
        format!("{} {state:?} {lit}", w.res.facts().get(state).name)
    };
    in_region(game, "Alpha", name).unwrap_or_else(|| name(game))
}

/// How many entities of each kind the Nether holds: cows, stone items, minecarts, ender pearls.
fn nether_census(game: &mut Game<'_>) -> [usize; 4] {
    let back = game.dim;
    game.enter_level(Dim::Nether).unwrap();
    let count = [
        game.mobs
            .iter()
            .filter(|m| &*m.kind.id == "minecraft:cow" && !m.removed)
            .count(),
        game.dropped
            .iter()
            .filter(|d| &*d.stack.item == "minecraft:stone")
            .count(),
        game.carts.len(),
        game.creatures
            .projectiles
            .iter()
            .filter(|p| p.kind == horizon_client::projectiles::ProjectileKind::EnderPearl)
            .count(),
    ];
    game.enter_level(back).unwrap();
    count
}

fn build_portal(bot: &Bot, at: [f64; 3]) -> (i32, i32, i32) {
    let (x, y, z) = (
        at[0].floor() as i32 + 3,
        at[1].floor() as i32,
        at[2].floor() as i32 + 3,
    );
    bot.command(&format!(
        "fill {} {} {z} {} {} {z} minecraft:obsidian",
        x - 1,
        y - 1,
        x + 2,
        y + 3
    ));
    bot.command(&format!(
        "fill {x} {y} {z} {} {} {z} minecraft:nether_portal[axis=x]",
        x + 1,
        y + 2
    ));
    (x, y, z)
}

/// A cow, an item, a minecart and a thrown pearl sent into a Nether portal next to Alpha (`regions`: Alpha in a
/// region, Bravo far away; without, the level whole), then Alpha walking through after them: what the Nether
/// holds of them once the cow and the minecart are there (cows, stone items, minecarts, ender pearls).
fn a_portal_walk(regions: bool) -> [usize; 4] {
    let mut resources = None;
    let folder = if regions {
        "region-portal"
    } else {
        "level-portal"
    };
    let (mut game, bots) = alpha_in_a_region(&mut resources, folder, regions);
    let at = find(&mut game, "Alpha").unwrap().position;
    let (x, y, z) = build_portal(&bots[0], at);
    ticks(&mut game, "the portal built", 20);
    let (cx, cz) = (f64::from(x) + 0.5, f64::from(z) + 0.5);
    bots[0].command(&format!("summon minecraft:cow {cx} {y} {cz}"));
    bots[0].command(&format!(
        "summon minecraft:item {} {} {cz} {{Item:{{id:\"minecraft:stone\",count:1}}}}",
        cx + 1.0,
        y + 1
    ));
    bots[0].command(&format!("summon minecraft:minecart {cx} {} {cz}", y + 1));
    // A pearl flying through the portal's plane.
    bots[0].command(&format!(
        "summon minecraft:ender_pearl {} {} {} {{NoGravity:1b,Motion:[0.0d,0.0d,0.4d]}}",
        cx + 1.0,
        y + 2,
        cz - 2.0
    ));
    until(
        &mut game,
        "the cow and the minecart in the Nether",
        180,
        |g| {
            let n = nether_census(g);
            n[0] == 1 && n[2] == 1
        },
    );
    ticks(&mut game, "the others' time to follow", 60);
    let census = nether_census(&mut game);
    // Alpha (in creative: a portal takes them at once) steps into it.
    bots[0].step_to(cx, f64::from(y), cz);
    until(&mut game, "Alpha in the Nether", 180, |g| {
        bots[0].step_to(cx, f64::from(y), cz);
        find(g, "Alpha").is_some_and(|h| h.dimension == "minecraft:the_nether")
    });
    until(&mut game, "Alpha's client in the Nether", 120, |_| {
        bots[0].dimension() == "minecraft:the_nether"
    });
    // Nothing went through twice.
    assert_eq!(nether_census(&mut game), census);
    census
}

/// Portals in a region: what enters a Nether portal next to a player in a region comes out in the Nether as with
/// regions off, and the player walks through after it, with no region coming home for any of it.
#[test]
#[ignore = "daily"]
fn entities_and_a_player_go_through_a_nether_portal_in_a_region_with_no_landing() {
    on_server_stack(|| {
        let on = a_portal_walk(true);
        let off = a_portal_walk(false);
        assert_eq!(on, off);
        assert_eq!(
            [on[0], on[2]],
            [1, 1],
            "the cow and the minecart went through"
        );
    });
}

/// What `count` finds in the level `dim`: in the server's game of it and in each region of it.
fn count_in_level(game: &mut Game<'_>, dim: Dim, count: impl Fn(&Game<'_>) -> usize) -> usize {
    let back = game.dim;
    game.enter_level(dim).unwrap();
    let mut n = count(game);
    if let Some(set) = game.regions.resident.get_mut(&dim) {
        for slot in &mut set.games {
            // A region in its tick (each ticks on its own schedule) is waited for a moment.
            let _ = slot.home(Some(Instant::now() + Duration::from_secs(5)));
            n += slot.game.as_deref().map_or(0, &count);
        }
    }
    game.enter_level(back).unwrap();
    n
}

/// `f` on the game that holds Alpha, with Alpha's level in place and the entity they ride (None: none).
fn at_alphas_game<R>(
    game: &mut Game<'_>,
    f: impl FnOnce(&Game<'_>, Option<u32>) -> R,
) -> Option<R> {
    let alpha = |w: &Game<'_>| {
        w.lan.as_ref().and_then(|h| {
            h.hub
                .guests
                .iter()
                .find(|g| g.name == "Alpha" && g.placed)
                .map(|g| (g.vehicle, g.dimension))
        })
    };
    if let Some((vehicle, dim)) = alpha(game) {
        let back = game.dim;
        game.enter_level(Dim::from_id(&dim)).unwrap();
        let out = f(game, vehicle);
        game.enter_level(back).unwrap();
        return Some(out);
    }
    in_region(game, "Alpha", |w| {
        let (vehicle, _) = alpha(w)?;
        Some(f(w, vehicle))
    })
    .flatten()
}

/// The ids of the minecarts or the boats a game holds.
type VehiclesOf = fn(&Game<'_>) -> Vec<u32>;

fn carts_of(w: &Game<'_>) -> Vec<u32> {
    w.carts.iter().map(|c| c.id).collect()
}

fn boats_of(w: &Game<'_>) -> Vec<u32> {
    w.boats.iter().map(|b| b.id).collect()
}

/// The horse a test summoned: the world's own horses, which spawn with its chunks, are none of them.
fn horses_of(w: &Game<'_>) -> Vec<u32> {
    w.mobs
        .iter()
        .filter(|m| {
            &*m.kind.id == "minecraft:horse"
                && m.custom_name.as_deref() == Some("ridden horse")
                && !m.removed
        })
        .map(|m| m.id)
        .collect()
}

/// The pig a test put on a boat: the world's own pigs, which spawn with its chunks as they
/// load, are none of the count.
fn pigs(w: &Game<'_>) -> usize {
    w.mobs
        .iter()
        .filter(|m| {
            &*m.kind.id == "minecraft:pig"
                && m.custom_name.as_deref() == Some("ridden pig")
                && !m.removed
        })
        .count()
}

/// [`in_region`], or the server's own game with the level of the player `name` in place when it holds them (a
/// level whole, or a player no region has).
fn in_players_game<R>(
    game: &mut Game<'_>,
    name: &str,
    f: impl FnOnce(&mut Game<'_>) -> R,
) -> Option<R> {
    let level = game.lan.as_ref().and_then(|h| {
        h.hub
            .guests
            .iter()
            .find(|g| g.name == name && g.placed)
            .map(|g| Dim::from_id(&g.dimension))
    });
    let Some(level) = level else {
        return in_region(game, name, f);
    };
    let back = game.dim;
    game.enter_level(level).unwrap();
    let out = f(game);
    game.enter_level(back).unwrap();
    Some(out)
}

/// Alpha sits on the one vehicle their game holds. `ride` needs a mod lifecycle a test server has none of: Alpha is
/// seated as a login restores a rider (`restore_guest_vehicles`).
fn seat_alpha_on_the_vehicle(game: &mut Game<'_>, vehicles: VehiclesOf) {
    let seated = in_players_game(game, "Alpha", |w| {
        let id = *vehicles(w).first()?;
        let host = w.lan.as_ref()?;
        let i = host.hub.guests.iter().position(|g| g.name == "Alpha")?;
        let entity = host.hub.guests[i].entity_id as u32;
        let order = w.boarding_order(id, entity, true);
        w.lan.as_mut()?.hub.guests.update(i, |g| {
            g.vehicle = Some(id);
            g.vehicle_order = order;
            g.moved = true;
        });
        Some(())
    });
    assert_eq!(seated, Some(Some(())), "Alpha sits on the vehicle");
}

/// What a ridden walk through a portal rides: the kind to summon, how to count them in a game, and whether a pig
/// rides along (`pig`) or the portal stands among water (`water`).
struct Ride {
    kind: &'static str,
    vehicles: VehiclesOf,
    pig: bool,
    water: bool,
}

/// Alpha rides a vehicle into a Nether portal, in a region. Returns what the Nether holds of them afterwards: the
/// vehicles and the pigs. Checks on the way that the region never came home, that Alpha arrived in the Nether
/// riding the vehicle, and that the pig still rides the boat.
fn a_ridden_portal_walk(ride: Ride) -> [usize; 2] {
    let Ride {
        kind: vehicle,
        vehicles,
        pig,
        water,
    } = ride;
    let mut resources = None;
    let (mut game, bots) = alpha_in_a_region_in(&mut resources, "region-ridden-portal", true, true);
    let at = find(&mut game, "Alpha").unwrap().position;
    let (x, y, z) = build_portal(&bots[0], at);
    if water {
        // A pool on both sides of the portal's thin plane: a boat in the portal floats in it.
        for (from, to) in [(z - 3, z - 1), (z + 1, z + 3)] {
            bots[0].command(&format!(
                "fill {} {y} {from} {} {y} {to} minecraft:water",
                x - 1,
                x + 2
            ));
        }
    }
    ticks(&mut game, "the portal built", 20);
    // The vehicle (and the pig on it) beside Alpha, a good way from the portal: Alpha sits on it, and it is moved into
    // the portal with them. Not in the pool: an empty boat there drifts through the portal by itself.
    let (cx, cz) = (f64::from(x) + 0.5, f64::from(z) + 0.5);
    let (px, py, pz) = (at[0] - 2.5, at[1], at[2]);
    let selector = format!("@e[type={vehicle},limit=1]");
    let passengers = if pig {
        " {Passengers:[{id:\"minecraft:pig\",NoAI:1b,CustomName:\"ridden pig\"}]}"
    } else if vehicle == "minecraft:horse" {
        " {NoAI:1b,CustomName:\"ridden horse\"}"
    } else {
        ""
    };
    bots[0].command(&format!("summon {vehicle} {px} {py} {pz}{passengers}"));
    until(&mut game, "the vehicle summoned", 60, |g| {
        count_in_level(g, Dim::Overworld, |w| vehicles(w).len()) == 1
            && count_in_level(g, Dim::Overworld, pigs) == usize::from(pig)
    });
    seat_alpha_on_the_vehicle(&mut game, vehicles);
    bots[0].command(&format!("tp {selector} {cx} {y} {cz}"));
    until(&mut game, "Alpha in the Nether, riding", 240, |g| {
        find(g, "Alpha").is_some_and(|h| h.dimension == "minecraft:the_nether")
            && at_alphas_game(g, |w, v| v.is_some_and(|v| vehicles(w).contains(&v)))
                .unwrap_or(false)
    });
    // What it all comes to, waited for as an outcome (a region ticks on its own schedule, later under load): the
    // Overworld holds none of them, the Nether the vehicle and its pig.
    let held = |g: &mut Game<'_>| {
        [
            count_in_level(g, Dim::Overworld, |w| vehicles(w).len()),
            count_in_level(g, Dim::Overworld, pigs),
            count_in_level(g, Dim::Nether, |w| vehicles(w).len()),
            count_in_level(g, Dim::Nether, pigs),
        ]
    };
    until(
        &mut game,
        "the vehicle and its pig all in the Nether",
        60,
        |g| held(g) == [0, 0, 1, usize::from(pig)],
    );
    // Let anything that would follow, or come back, show.
    ticks(&mut game, "the others' time to follow", 100);
    let riding = at_alphas_game(&mut game, |w, v| {
        let v = v?;
        let pig_mounted = w
            .mobs
            .iter()
            .filter(|m| {
                &*m.kind.id == "minecraft:pig" && m.custom_name.as_deref() == Some("ridden pig")
            })
            .all(|m| m.extra.mount == Some(v));
        Some((vehicles(w).contains(&v), pig_mounted))
    })
    .flatten();
    assert_eq!(
        riding,
        Some((true, true)),
        "Alpha, and the pig, still sit on the vehicle in the Nether"
    );
    let [left_vehicles, left_pigs, vehicles, pigs] = held(&mut game);
    assert_eq!(
        (left_vehicles, left_pigs),
        (0, 0),
        "nothing is left behind in the Overworld"
    );
    [vehicles, pigs]
}

/// A player riding a minecart, a horse, or a boat (with a pig on it, or afloat in a pool) through a Nether portal
/// in a region arrives in the Nether still riding it, the pig still on the boat; the region never comes home for
/// it and nothing is left behind or made twice.
#[test]
#[ignore = "daily"]
fn a_player_riding_a_vehicle_through_a_nether_portal_in_a_region_arrives_riding_with_no_landing() {
    on_server_stack(|| {
        let ride = |kind, vehicles, pig, water| Ride {
            kind,
            vehicles,
            pig,
            water,
        };
        assert_eq!(
            a_ridden_portal_walk(ride("minecraft:minecart", carts_of, false, false)),
            [1, 0]
        );
        assert_eq!(
            a_ridden_portal_walk(ride("minecraft:oak_boat", boats_of, true, false)),
            [1, 1]
        );
        assert_eq!(
            a_ridden_portal_walk(ride("minecraft:horse", horses_of, false, false)),
            [1, 0]
        );
        assert_eq!(
            a_ridden_portal_walk(ride("minecraft:oak_boat", boats_of, false, true)),
            [1, 0]
        );
    });
}

/// Alpha, riding `ride` in the End (`regions`: in a region, with Bravo in another; else the level whole), goes
/// down the End's exit portal with their respawn point at x 4800 of the Overworld, a long way from the world spawn
/// (and in Bravo's ground, with regions). Returns where they are afterwards: their dimension, whether they sit
/// on the vehicle in the game that holds them, and whether they stand near the world spawn.
fn an_end_exit_walk(ride: Ride, regions: bool) -> (String, bool, bool) {
    let Ride {
        kind: vehicle,
        vehicles,
        ..
    } = ride;
    let mut resources = None;
    let folder = if regions {
        "region-end-exit"
    } else {
        "level-end-exit"
    };
    let (mut game, bots) = alpha_in_a_region_in(&mut resources, folder, regions, true);
    bots[0].command("setworldspawn 0 80 0");
    ticks(&mut game, "the world spawn set", 10);
    let y = find(&mut game, "Alpha").unwrap().position[1].floor() as i32;
    bots[0].command(&format!(
        "execute in minecraft:overworld run spawnpoint @s 4800 {y} 5"
    ));
    until(&mut game, "Alpha's respawn point set", 60, |g| {
        in_players_game(g, "Alpha", |w| {
            let conn = guest_conn(w, "Alpha");
            w.as_guest(conn, |g| g.respawn_config.map(|c| c.pos[0]))
                .flatten()
        })
        .flatten()
            == Some(4800)
    });
    // Out in the End's void, away from the dragon: a floor, and an exit portal on it.
    bots[0].command("execute in minecraft:the_end run tp @s 4802.5 71 4800.5");
    until(&mut game, "Alpha's chunks in the End", 300, |g| {
        find(g, "Alpha").is_some_and(|h| h.dimension == Dim::End.id())
            && (299..=301).all(|cz| bots[0].seen.lock().unwrap().chunks.contains(&(300, cz)))
    });
    bots[0]
        .command("execute in minecraft:the_end run fill 4797 70 4797 4803 70 4803 minecraft:stone");
    bots[0].command(
        "execute in minecraft:the_end run fill 4799 71 4799 4801 71 4801 minecraft:end_portal",
    );
    ticks(&mut game, "the portal built", 20);
    bots[0].command(&format!(
        "execute in minecraft:the_end run summon {vehicle} 4802.5 71 4800.5"
    ));
    until(&mut game, "the vehicle summoned", 60, |g| {
        count_in_level(g, Dim::End, |w| vehicles(w).len()) == 1
    });
    seat_alpha_on_the_vehicle(&mut game, vehicles);
    // Entity.canTeleport: out of the End only after the credits.
    let credited = in_players_game(&mut game, "Alpha", |w| {
        let host = w.lan.as_mut()?;
        let i = host.hub.guests.iter().position(|g| g.name == "Alpha")?;
        host.hub.guests.update(i, |g| g.seen_credits = true);
        Some(())
    });
    assert_eq!(credited, Some(Some(())));
    bots[0].command(&format!(
        "execute in minecraft:the_end run tp @e[type={vehicle},limit=1] 4800.5 71 4800.5"
    ));
    until(&mut game, "Alpha out of the End", 240, |g| {
        find(g, "Alpha").is_some_and(|h| h.dimension == Dim::Overworld.id())
    });
    // Wherever they land, riding or not, waited for as an outcome.
    let riding = |g: &mut Game<'_>| {
        at_alphas_game(g, |w, v| v.is_some_and(|v| vehicles(w).contains(&v))).unwrap_or(false)
    };
    let deadline = Instant::now() + Duration::from_secs(120);
    until(&mut game, "Alpha riding in the Overworld", 200, |g| {
        riding(g) || Instant::now() >= deadline
    });
    ticks(&mut game, "the others' time to follow", 40);
    let held = find(&mut game, "Alpha").unwrap();
    eprintln!(
        "end exit (regions {regions}), {vehicle}: Alpha at {:?} in {}",
        held.position, held.dimension
    );
    (
        held.dimension.to_string(),
        riding(&mut game),
        held.position[0].abs() < 200.0,
    )
}

/// Out of the End, a player riding a vehicle goes where the vehicle does, to the world spawn, and rides it still:
/// `Entity.teleportCrossDimension` takes the passengers of the vehicle that touched the portal along
/// (`TeleportTransition.asPassenger`: `ServerPlayer.teleport` does not `removeVehicle`), and only the vehicle asks
/// `EndPortalBlock.getPortalDestination`, which gives it the world spawn. The rider's own respawn point is not
/// asked, so rider and vehicle never land in different games. The same in a region and with regions off.
#[test]
#[ignore = "daily"]
fn a_player_riding_a_vehicle_out_of_the_end_arrives_riding_at_the_world_spawn_in_a_region_and_without()
 {
    on_server_stack(|| {
        let ride = |kind, vehicles| Ride {
            kind,
            vehicles,
            pig: false,
            water: false,
        };
        let walks = [
            (
                "a minecart, regions off",
                ride("minecraft:minecart", carts_of),
                false,
            ),
            (
                "a minecart, in a region",
                ride("minecraft:minecart", carts_of),
                true,
            ),
            (
                "a boat, in a region",
                ride("minecraft:oak_boat", boats_of),
                true,
            ),
        ];
        // Every walk is made, whatever the one before found.
        let found: Vec<_> = walks
            .into_iter()
            .map(|(what, ride, regions)| (what, an_end_exit_walk(ride, regions)))
            .collect();
        let overworld = || (Dim::Overworld.id().to_string(), true, true);
        assert_eq!(
            found,
            vec![
                ("a minecart, regions off", overworld()),
                ("a minecart, in a region", overworld()),
                ("a boat, in a region", overworld()),
            ]
        );
    });
}

/// A rider the hand-off through a portal left unseated, naming the mount it sat on (`saved_vehicle`, and the
/// vehicle's `RootVehicle` in their file), whose vehicle is lost on the way and never arrives: once the arrival
/// timeout (`ARRIVAL_STUCK_TICKS` of region ticks) has passed they keep no note of it and their file, as a save or
/// a relog would write it, names no vehicle; they are not seated on a ghost.
#[test]
#[ignore = "daily"]
fn a_rider_whose_vehicle_never_arrives_forgets_it_after_the_arrival_timeout() {
    on_server_stack(|| {
        let mut resources = None;
        let (mut game, _bots) = alpha_in_a_region(&mut resources, "region-lost-vehicle", true);
        let mount = [7, 8, 9, 10];
        let (root, _) = horizon_core::nbt::parse_snbt(
            "{Attach:[I;7,8,9,10],Entity:{id:\"minecraft:no_such_vehicle\",UUID:[I;7,8,9,10],Pos:[0.0d,64.0d,0.0d]}}",
        )
        .unwrap();
        let noted = in_region(&mut game, "Alpha", |w| {
            let host = w.lan.as_mut()?;
            let i = host.hub.guests.iter().position(|g| g.name == "Alpha")?;
            host.hub.guests.update(i, |g| {
                g.vehicle = None;
                g.saved_vehicle = Some(mount);
                if let horizon_core::nbt::Tag::Compound(p) = g
                    .saved
                    .get_or_insert_with(|| horizon_core::nbt::Tag::Compound(Default::default()))
                {
                    p.insert("RootVehicle".into(), root);
                }
            });
            Some(())
        });
        assert_eq!(noted, Some(Some(())));
        // What Alpha's file names: the vehicle UUID of the level data and `RootVehicle` of the player's data.
        let file = |g: &mut Game<'_>| {
            in_region(g, "Alpha", |w| {
                let guest = w
                    .lan
                    .as_ref()?
                    .hub
                    .guests
                    .iter()
                    .find(|g| g.name == "Alpha")?;
                let mut level = horizon_client::save::Level::default();
                horizon_client::lan::playerdata::store(guest, &mut level, None);
                let root = level
                    .player_extra
                    .as_ref()
                    .and_then(|p| p.get("RootVehicle"));
                Some((
                    guest.saved_vehicle,
                    level.root_vehicle,
                    root.is_some(),
                    guest.vehicle,
                ))
            })
            .flatten()
        };
        assert_eq!(
            file(&mut game),
            Some((Some(mount), Some(mount), true, None)),
            "the rider waits for the vehicle at first"
        );
        until(&mut game, "the note forgotten", 120, |g| {
            file(g).is_some_and(|f| f.0.is_none())
        });
        assert_eq!(
            file(&mut game),
            Some((None, None, false, None)),
            "no note, no vehicle in the file and no seat after the timeout"
        );
    });
}

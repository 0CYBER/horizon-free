//! Portal regression tests when the destination dimension already has resident regions.
use super::*;

/// `(g.landing, g.tp_held)` for player `name`, wherever the server holds them.
fn landing_flags(game: &mut Game<'_>, name: &str) -> Option<(bool, bool)> {
    in_players_game(game, name, |w| {
        w.lan
            .as_ref()
            .and_then(|h| h.hub.guests.iter().find(|g| g.name == name && g.placed))
            .map(|g| (g.landing, g.tp_held))
    })
    .flatten()
}

/// Counts live villagers with `custom_name` in `w`.
fn named_villagers(w: &Game<'_>, name: &str) -> usize {
    w.mobs
        .iter()
        .filter(|m| {
            &*m.kind.id == "minecraft:villager"
                && m.custom_name.as_deref() == Some(name)
                && !m.removed
        })
        .count()
}

/// First position of a live villager with `custom_name` anywhere in `dim`.
fn find_named_villager(game: &mut Game<'_>, dim: Dim, name: &str) -> Option<[f64; 3]> {
    let pick = |w: &Game<'_>| {
        w.mobs
            .iter()
            .find(|m| {
                &*m.kind.id == "minecraft:villager"
                    && m.custom_name.as_deref() == Some(name)
                    && !m.removed
            })
            .map(|m| [m.position.x, m.position.y, m.position.z])
    };
    let back = game.dim;
    game.enter_level(dim).unwrap();
    let mut found = pick(game);
    if found.is_none()
        && let Some(set) = game.regions.resident.get_mut(&dim)
    {
        for slot in &mut set.games {
            let _ = slot.home(Some(Instant::now() + Duration::from_secs(5)));
            if let Some(pos) = slot.game.as_deref().and_then(pick) {
                found = Some(pos);
                break;
            }
        }
    }
    game.enter_level(back).unwrap();
    found
}

/// Joins four operator bots onto a dedicated region server.
fn four_ops<'a>(
    resources: &'a mut Option<Arc<Resources>>,
    folder: &str,
) -> (Game<'a>, Vec<Bot>) {
    let (mut game, port) = serve_by_regions(resources, folder, 3);
    let bots: Vec<Bot> = ["Alpha", "Bravo", "Charlie", "Delta"]
        .into_iter()
        .map(|n| join_bot(&mut game, port, n))
        .collect();
    until(&mut game, "all four bots in the world", 120, |g| {
        bots.iter()
            .all(|b| find(g, b.name).is_some() && b.position().is_some())
    });
    let hub = &mut game.lan.as_mut().unwrap().hub;
    for b in &bots {
        hub.ops.insert(offline_uuid(b.name), 4);
    }
    hub.refresh_permissions();
    (game, bots)
}

/// Nether portals into a Nether that already has resident regions:
/// - a player and a villager entering an area owned by an existing Nether region (`place_in_set`)
///   link to its existing offset portal and complete landing with chunks streamed;
/// - a player and a villager entering an unowned Nether area (`new_region_for`) create a new
///   region and portal and complete landing with chunks streamed.
#[test]
#[ignore = "daily"]
fn nether_portals_complete_into_resident_nether_regions_for_existing_and_new_areas_and_mobs() {
    on_server_stack(|| {
        let mut resources = None;
        let (mut game, bots) = four_ops(&mut resources, "region-nether-resident-portals");
        let [alpha, bravo, charlie, delta] = bots.as_slice() else {
            unreachable!();
        };

        // Establish a 2-region ResidentSet in the Nether (Charlie near (100, 70, 100), Delta far away)
        // and a 2-region ResidentSet in the Overworld (Alpha at (800, 70, 800), Bravo at (-2400, 70, 800)).
        charlie.command("execute in minecraft:the_nether run tp @s 100.5 70 100.5");
        delta.command("execute in minecraft:the_nether run tp @s 4800.5 70 100.5");
        alpha.command("tp @s 800.5 70 800.5");
        bravo.command("tp @s -2400.5 70 800.5");
        until(&mut game, "two regions in both Overworld and Nether", 240, |g| {
            regions_of(g, Dim::Nether) == 2
                && regions_of(g, Dim::Overworld) == 2
                && find(g, "Charlie")
                    .is_some_and(|h| h.dimension == Dim::Nether.id() && h.region.is_some() && h.moves)
                && find(g, "Delta")
                    .is_some_and(|h| h.dimension == Dim::Nether.id() && h.region.is_some() && h.moves)
                && find(g, "Alpha")
                    .is_some_and(|h| h.dimension == Dim::Overworld.id() && h.region.is_some() && h.moves)
                && find(g, "Bravo")
                    .is_some_and(|h| h.dimension == Dim::Overworld.id() && h.region.is_some() && h.moves)
        });
        until(&mut game, "Charlie's Nether chunks loaded", 120, |_| {
            let seen = charlie.seen.lock().unwrap();
            (5..=7).all(|cx| (5..=7).all(|cz| seen.chunks.contains(&(cx, cz))))
        });

        // Build an existing Nether portal in Charlie's region, offset 8 blocks east of (100, 70, 100)
        // so portal linking is distinguishable from raw scaled coordinates (100.5, 70.0, 100.5).
        charlie.command("fill 105 69 98 112 69 102 minecraft:netherrack");
        charlie.command("fill 105 70 98 112 74 102 minecraft:air");
        charlie.command("fill 107 69 100 110 73 100 minecraft:obsidian");
        charlie.command("fill 108 70 100 109 72 100 minecraft:nether_portal[axis=x]");

        // Build Overworld portals for Alpha (scaled -> (100, 70, 100), inside Charlie's region)
        // and Bravo (scaled -> (-300, 70, 100), unowned in the Nether -> new_region_for).
        alpha.command("fill 797 69 797 804 69 804 minecraft:stone");
        alpha.command("fill 799 69 803 802 73 803 minecraft:obsidian");
        alpha.command("fill 800 70 803 801 72 803 minecraft:nether_portal[axis=x]");

        bravo.command("fill -2403 69 797 -2396 69 804 minecraft:stone");
        bravo.command("fill -2401 69 803 -2398 73 803 minecraft:obsidian");
        bravo.command("fill -2400 70 803 -2399 72 803 minecraft:nether_portal[axis=x]");
        ticks(&mut game, "all three portals built", 25);

        // 1. Villager through Alpha's portal into Charlie's existing Nether region.
        alpha.command(
            "summon minecraft:villager 800.5 70 803.5 {NoAI:1b,CustomName:\"linked villager\"}",
        );
        until(
            &mut game,
            "linked villager arrived in Charlie's Nether region",
            180,
            |g| {
                count_in_level(g, Dim::Overworld, |w| named_villagers(w, "linked villager")) == 0
                    && count_in_level(g, Dim::Nether, |w| named_villagers(w, "linked villager"))
                        == 1
            },
        );
        let villager_pos = find_named_villager(&mut game, Dim::Nether, "linked villager")
            .expect("villager position in Nether");
        assert!(
            (villager_pos[0] - 109.0).abs() <= 2.0 && (villager_pos[2] - 100.5).abs() <= 2.0,
            "villager should link to Charlie's offset portal at (108..109, 70, 100), got {villager_pos:?}"
        );

        // 2. Villager through Bravo's portal into an unowned Nether area while Nether has a ResidentSet.
        bravo.command(
            "summon minecraft:villager -2399.5 70 803.5 {NoAI:1b,CustomName:\"new-area villager\"}",
        );
        until(
            &mut game,
            "new-area villager arrived in Nether",
            240,
            |g| {
                count_in_level(g, Dim::Overworld, |w| {
                    named_villagers(w, "new-area villager")
                }) == 0
                    && count_in_level(g, Dim::Nether, |w| {
                        named_villagers(w, "new-area villager")
                    }) == 1
            },
        );

        // 3. Alpha enters Overworld portal -> placed into existing Nether region (`place_in_set`).
        let alpha_loads_before = alpha.seen.lock().unwrap().load_starts;
        let charlie_region = find(&mut game, "Charlie").unwrap().region.unwrap();
        alpha.step_to(800.5, 70.0, 803.5);
        until(
            &mut game,
            "Alpha fully landed in Charlie's Nether region",
            180,
            |g| {
                if find(g, "Alpha").is_some_and(|h| h.dimension == Dim::Overworld.id()) {
                    alpha.step_to(800.5, 70.0, 803.5);
                }
                let seen = alpha.seen.lock().unwrap();
                find(g, "Alpha").is_some_and(|h| {
                    h.dimension == Dim::Nether.id() && h.region == Some(charlie_region) && h.moves
                }) && seen.dimension == Dim::Nether.id()
                    && seen.load_starts > alpha_loads_before
                    && seen.chunks.contains(&(6, 6))
            },
        );
        assert_eq!(landing_flags(&mut game, "Alpha"), Some((false, false)));
        let alpha_pos = find(&mut game, "Alpha").unwrap().position;
        assert!(
            (alpha_pos[0] - 109.0).abs() <= 2.5 && (alpha_pos[2] - 100.5).abs() <= 2.0,
            "Alpha should link to Charlie's offset portal at (108..109, 70, 100), got {alpha_pos:?}"
        );
        assert!(
            alpha
                .position()
                .is_some_and(|p| (p[0] - alpha_pos[0]).abs() < 1.0 && (p[2] - alpha_pos[2]).abs() < 1.0),
            "Alpha's client received the final linked PlayerPosition"
        );

        // 4. Bravo enters Overworld portal -> placed into a new Nether region (`new_region_for`).
        let bravo_loads_before = bravo.seen.lock().unwrap().load_starts;
        bravo.step_to(-2399.5, 70.0, 803.5);
        until(
            &mut game,
            "Bravo fully landed in a new Nether region",
            240,
            |g| {
                if find(g, "Bravo").is_some_and(|h| h.dimension == Dim::Overworld.id()) {
                    bravo.step_to(-2399.5, 70.0, 803.5);
                }
                let Some(held) = find(g, "Bravo") else {
                    return false;
                };
                if held.dimension != Dim::Nether.id() || held.region.is_none() || !held.moves {
                    return false;
                }
                let chunk = (
                    (held.position[0].floor() as i32) >> 4,
                    (held.position[2].floor() as i32) >> 4,
                );
                let seen = bravo.seen.lock().unwrap();
                seen.dimension == Dim::Nether.id()
                    && seen.load_starts > bravo_loads_before
                    && seen.chunks.contains(&chunk)
            },
        );
        assert_eq!(landing_flags(&mut game, "Bravo"), Some((false, false)));
        let bravo_pos = find(&mut game, "Bravo").unwrap().position;
        assert!(
            (bravo_pos[0] + 300.0).abs() <= 24.0 && (bravo_pos[2] - 100.0).abs() <= 24.0,
            "Bravo should land near scaled (-300, *, 100), got {bravo_pos:?}"
        );
        let has_portal_block = in_region(&mut game, "Bravo", |w| {
            let (bx, by, bz) = (
                bravo_pos[0].floor() as i32,
                bravo_pos[1].floor() as i32,
                bravo_pos[2].floor() as i32,
            );
            (-2..=2).any(|dx| {
                (-2..=2).any(|dy| {
                    (-2..=2).any(|dz| {
                        w.block_name_ref([bx + dx, by + dy, bz + dz]) == "minecraft:nether_portal"
                    })
                })
            })
        })
        .unwrap_or(false);
        assert!(
            has_portal_block,
            "a Nether portal should exist where Bravo landed at {bravo_pos:?}"
        );
    });
}

/// End portals into an End that already has resident regions:
/// - first entry into unowned `(100, 49, 0)` (`new_region_for`) builds the 5x5 obsidian platform,
///   clears air above it, lands the player safely at `(100.5, 49.0, 0.5)` with `landing == false`,
///   and sends `LEVEL_CHUNKS_LOAD_START` and chunks;
/// - second entry into the now-existing End region (`place_in_set`) completes cleanly too.
#[test]
#[ignore = "daily"]
fn end_portal_builds_obsidian_platform_and_lands_player_in_resident_end() {
    on_server_stack(|| {
        let mut resources = None;
        let (mut game, bots) = four_ops(&mut resources, "region-end-resident-portals");
        let [alpha, bravo, charlie, delta] = bots.as_slice() else {
            unreachable!();
        };

        // Establish a 2-region ResidentSet in the End far from (100, 49, 0) so chunk (6, 0) is unowned.
        charlie.command("execute in minecraft:the_end run tp @s 2000.5 80 0.5");
        delta.command("execute in minecraft:the_end run tp @s -2000.5 80 0.5");
        alpha.command("tp @s 0.5 70 0.5");
        bravo.command("tp @s 4800.5 70 0.5");
        until(&mut game, "two regions in both Overworld and End", 240, |g| {
            regions_of(g, Dim::End) == 2
                && regions_of(g, Dim::Overworld) == 2
                && find(g, "Charlie")
                    .is_some_and(|h| h.dimension == Dim::End.id() && h.region.is_some() && h.moves)
                && find(g, "Delta")
                    .is_some_and(|h| h.dimension == Dim::End.id() && h.region.is_some() && h.moves)
                && find(g, "Alpha")
                    .is_some_and(|h| h.dimension == Dim::Overworld.id() && h.region.is_some() && h.moves)
                && find(g, "Bravo")
                    .is_some_and(|h| h.dimension == Dim::Overworld.id() && h.region.is_some() && h.moves)
        });

        // Build End portals next to Alpha and Bravo in Overworld.
        alpha.command("fill -2 69 -2 5 69 5 minecraft:stone");
        alpha.command("fill 2 70 2 4 70 4 minecraft:end_portal");
        bravo.command("fill 4798 69 -2 4805 69 5 minecraft:stone");
        bravo.command("fill 4802 70 2 4804 70 4 minecraft:end_portal");
        ticks(&mut game, "End portals built", 20);

        // 1. Alpha enters End portal -> `new_region_for` creates a region at (6, 0) and builds obsidian platform.
        let alpha_loads_before = alpha.seen.lock().unwrap().load_starts;
        alpha.step_to(3.5, 70.0, 3.5);
        until(
            &mut game,
            "Alpha fully landed on the End obsidian platform",
            240,
            |g| {
                if find(g, "Alpha").is_some_and(|h| h.dimension == Dim::Overworld.id()) {
                    alpha.step_to(3.5, 70.0, 3.5);
                }
                let seen = alpha.seen.lock().unwrap();
                find(g, "Alpha").is_some_and(|h| {
                    h.dimension == Dim::End.id() && h.region.is_some() && h.moves
                }) && seen.dimension == Dim::End.id()
                    && seen.load_starts > alpha_loads_before
                    && seen.chunks.contains(&(6, 0))
            },
        );
        assert_eq!(landing_flags(&mut game, "Alpha"), Some((false, false)));
        let alpha_pos = find(&mut game, "Alpha").unwrap().position;
        assert!(
            (alpha_pos[0] - 100.5).abs() < 1.0
                && (alpha_pos[1] - 49.0).abs() < 1.0
                && (alpha_pos[2] - 0.5).abs() < 1.0,
            "Alpha should land at (100.5, 49.0, 0.5), got {alpha_pos:?}"
        );
        assert!(
            alpha
                .position()
                .is_some_and(|p| (p[0] - 100.5).abs() < 1.0 && (p[1] - 49.0).abs() < 1.0 && (p[2] - 0.5).abs() < 1.0),
            "Alpha's client received the final End platform PlayerPosition"
        );
        let platform_ok = in_region(&mut game, "Alpha", |w| {
            let floor = (-2..=2).all(|dx| {
                (-2..=2).all(|dz| {
                    w.block_name_ref([100 + dx, 48, dz]) == "minecraft:obsidian"
                })
            });
            let cleared = (-2..=2).all(|dx| {
                (-2..=2).all(|dz| {
                    (49..=51).all(|y| w.block_name_ref([100 + dx, y, dz]) == "minecraft:air")
                })
            });
            floor && cleared
        })
        .unwrap_or(false);
        assert!(
            platform_ok,
            "5x5 obsidian platform at (98..=102, 48, -2..=2) with air above must be built"
        );

        // 2. Bravo enters End portal -> `place_in_set` places Bravo into Alpha's existing End region.
        let alpha_end_region = find(&mut game, "Alpha").unwrap().region.unwrap();
        let bravo_loads_before = bravo.seen.lock().unwrap().load_starts;
        bravo.step_to(4803.5, 70.0, 3.5);
        until(
            &mut game,
            "Bravo fully landed in Alpha's End region",
            180,
            |g| {
                if find(g, "Bravo").is_some_and(|h| h.dimension == Dim::Overworld.id()) {
                    bravo.step_to(4803.5, 70.0, 3.5);
                }
                let seen = bravo.seen.lock().unwrap();
                find(g, "Bravo").is_some_and(|h| {
                    h.dimension == Dim::End.id()
                        && h.region == Some(alpha_end_region)
                        && h.moves
                }) && seen.dimension == Dim::End.id()
                    && seen.load_starts > bravo_loads_before
                    && seen.chunks.contains(&(6, 0))
            },
        );
        assert_eq!(landing_flags(&mut game, "Bravo"), Some((false, false)));
        let bravo_pos = find(&mut game, "Bravo").unwrap().position;
        assert!(
            (bravo_pos[0] - 100.5).abs() < 1.0
                && (bravo_pos[1] - 49.0).abs() < 1.0
                && (bravo_pos[2] - 0.5).abs() < 1.0,
            "Bravo should land at (100.5, 49.0, 0.5), got {bravo_pos:?}"
        );
    });
}

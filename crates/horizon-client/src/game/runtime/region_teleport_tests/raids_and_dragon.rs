/// The raid boss bars (`event.minecraft.raid…`) a bot was shown: each one's titles and whether it went.
fn raid_bars(bot: &Bot) -> Vec<(Vec<String>, bool)> {
    bot.seen
        .lock()
        .unwrap()
        .bars
        .iter()
        .filter(|b| {
            b.1.first()
                .is_some_and(|t| t.contains("event.minecraft.raid"))
        })
        .map(|b| (b.1.clone(), b.2))
        .collect()
}

fn start_raid_in_bravo_region(game: &mut Game<'_>) {
    let (bx, bz) = (4800, 5);
    // The ground around the village loaded in Bravo's region: a wave is spawned within a few blocks of it, on
    // loaded and entity-ticking chunks (`findRandomSpawnPos`).
    until(game, "the village's ground in Bravo's region", 120, |g| {
        in_region(g, "Bravo", |w| {
            (-1..=1).all(|dx| {
                (-1..=1).all(|dz| {
                    w.world
                        .chunks
                        .contains_key(&((bx >> 4) + dx, (bz >> 4) + dz))
                })
            })
        }) == Some(true)
    });
    // A village by Bravo, on the ground: a bed a villager claims. A raid's wave spawns on the surface no more than
    // 96 blocks from its centre, and Bravo stands well above this flat world's ground.
    let bravo = guest_conn_in(game, "Bravo");
    let started = in_region(game, "Bravo", |w| {
        let by = w.surface_height(bx, bz);
        // Bravo by it, within the raid's reach (its bar is for the players near it).
        let at = [f64::from(bx) + 0.5, f64::from(by), f64::from(bz) + 0.5];
        w.teleport_to(Target::Guest(bravo), at, None, true, false);
        for line in [
            format!(
                "setblock {} {by} {} minecraft:white_bed[part=foot,facing=north]",
                bx + 2,
                bz + 2
            ),
            format!(
                "setblock {} {by} {} minecraft:white_bed[part=head,facing=north]",
                bx + 2,
                bz + 1
            ),
        ] {
            assert!(w.native_run_command_with_output(&line).success, "{line}");
        }
        let at = [f64::from(bx) + 3.5, f64::from(by), f64::from(bz) + 2.5];
        let id = w
            .spawn_mob(
                "minecraft:villager",
                at,
                true,
                crate::game::creatures::SpawnSite::Plain,
            )
            .expect("a villager");
        let v = w.mobs.iter_mut().find(|m| m.id == id).unwrap();
        v.no_ai = true;
        v.extra.bed = Some([bx + 2, by, bz + 1]);
        w.raid_command_create([bx, by, bz], 1)
    });
    assert_eq!(started, Some(true), "the raid starts in Bravo's region");
}

/// A raid runs whole in the region that holds its village, off the server's thread: its waves spawn there, its
/// raiders are its own, its bar is shown to the region's player and to no player of another region, and it is won
/// there. Nothing lands, and the server's own game never holds the raid.
#[test]
#[ignore = "daily"]
fn a_raid_runs_its_waves_and_its_bar_in_the_region_of_its_village_with_no_landing() {
    on_server_stack(|| {
        let mut resources = None;
        let (mut game, bots, _) =
            regions_apart_seeing(&mut resources, "region-raid", &["Alpha", "Bravo"], 6, |g| {
                // Easy: three waves.
                g.ui.difficulty = 1;
                g.world.health_rules.difficulty = horizon_world::food::Difficulty::Easy;
            });
        start_raid_in_bravo_region(&mut game);
        let raiders = [
            "pillager",
            "vindicator",
            "evoker",
            "witch",
            "ravager",
            "illusioner",
            "vex",
        ];
        let mut waves_seen = std::collections::BTreeSet::new();
        let mut num_groups = 0;
        until(&mut game, "the raid won in Bravo's region", 900, |g| {
            let state = in_region(g, "Bravo", |w| {
                let (_, raid) = w.raiding.raids.map.iter_mut().next()?;
                // Between waves the countdown is cut short, and each wave is beaten at once.
                raid.cooldown_ticks = raid.cooldown_ticks.min(20);
                let state = (raid.groups_spawned, raid.num_groups, raid.is_victory());
                for r in raiders {
                    let _ =
                        w.native_run_command_with_output(&format!("kill @e[type=minecraft:{r}]"));
                }
                Some(state)
            })
            .flatten();
            let Some((spawned, groups, won)) = state else {
                return false;
            };
            num_groups = groups;
            if spawned > 0 {
                waves_seen.insert(spawned);
            }
            assert_eq!(regions_of(g, Dim::Overworld), 2, "the regions stay apart");
            assert!(
                g.raiding.raids.map.is_empty(),
                "the server's own game never holds the raid"
            );
            won
        });
        assert_eq!(num_groups, 3);
        assert_eq!(
            waves_seen.into_iter().collect::<Vec<_>>(),
            vec![1, 2, 3],
            "every wave spawned in Bravo's region"
        );
        // The bar: shown to Bravo with the raid's titles up to its victory, never to Alpha in the other region.
        until(&mut game, "the victory on Bravo's bar", 60, |_| {
            raid_bars(&bots[1]).iter().any(|(titles, _)| {
                titles
                    .iter()
                    .any(|t| t.contains("event.minecraft.raid.victory"))
            })
        });
        // From its start: the raid's own title came first. (Its "raiders remaining" title shows only while one or
        // two raiders are alive at a twentieth tick, and each wave here is killed as it spawns.)
        let bars = raid_bars(&bots[1]);
        assert!(
            bars.iter().any(|(titles, _)| titles
                .first()
                .is_some_and(|t| t.contains("\"event.minecraft.raid\""))),
            "{bars:?}"
        );
        assert!(raid_bars(&bots[0]).is_empty(), "Alpha saw no raid bar");
    });
}

/// A region that held a raid is let go by the watchdog (its tick panics): the raid goes on in the server's game,
/// with its id, instead of being lost until a restart. Only Bravo's region goes; Alpha's ticks on.
#[test]
#[ignore = "daily"]
fn a_raid_goes_on_when_the_watchdog_lets_go_of_the_region_that_held_it() {
    on_server_stack(|| {
        let mut resources = None;
        let (mut game, bots, _) = regions_apart_seeing(
            &mut resources,
            "region-raid-let-go",
            &["Alpha", "Bravo"],
            6,
            |g| {
                g.ui.difficulty = 1;
                g.world.health_rules.difficulty = horizon_world::food::Difficulty::Easy;
            },
        );
        start_raid_in_bravo_region(&mut game);
        let id = in_region(&mut game, "Bravo", |w| {
            w.raiding.raids.map.keys().copied().next()
        })
        .flatten()
        .expect("Bravo holds the raid");
        let alpha = cell_of(&mut game, "Alpha");
        let bravo = cell_of(&mut game, "Bravo");
        // A few of Bravo's ticks, so it has told the raid at the end of one.
        ticks_over(&mut game, &[&bravo], 0.5);
        bravo.lock().fault = Some(super::region_cell::Fault::Panic);
        until(&mut game, "Bravo's region let go", 60, |g| {
            regions_of(g, Dim::Overworld) == 1 && bots[1].seen.lock().unwrap().left.is_some()
        });
        assert!(
            bots[0].seen.lock().unwrap().left.is_none(),
            "Alpha was kicked"
        );
        assert!(
            game.raiding.raids.map.contains_key(&id),
            "the server's game holds the raid {id} now: {:?}",
            game.raiding.raids.map.keys().collect::<Vec<_>>()
        );
        let before = alpha.lock().ticks;
        ticks_over(&mut game, &[&alpha], 1.0);
        assert!(alpha.lock().ticks > before, "Alpha's region ticks on");
    });
}

/// How many end crystals the End's entity files hold around the island.
fn crystals_on_disk(game: &mut Game<'_>) -> usize {
    let back = game.dim;
    game.enter_level(Dim::End).unwrap();
    let mut n = 0;
    for x in -5..=5 {
        for z in -5..=5 {
            n += game
                .save
                .load_entities(x, z)
                .iter()
                .filter(|t| {
                    matches!(t.get("id"), Some(horizon_core::nbt::Tag::String(s))
                        if s.to_string().is_ok_and(|s| s == "minecraft:end_crystal"))
                })
                .count();
        }
    }
    game.enter_level(back).unwrap();
    n
}

/// The dragon (its UUID and health) and the count of end crystals in the region that holds the player `name`.
fn island_of(game: &mut Game<'_>, name: &str) -> Option<(Option<([i32; 4], f32)>, usize)> {
    in_region(game, name, |w| {
        let dragon = w.dragon.as_ref().map(|d| (d.id, d.health));
        (
            dragon.map(|(id, health)| (w.uuid_for(id), health)),
            w.crystals.len(),
        )
    })
}

fn dragon_bots(game: &mut Game<'_>, port: u16, names: &[&'static str]) -> Vec<Bot> {
    let bots = join_bots(game, port, names);
    wait_for_bots(game, &bots);
    grant_commands(game, &bots);
    bots
}

fn split_dragon_regions(game: &mut Game<'_>, port: u16) -> Vec<Bot> {
    let bots = dragon_bots(game, port, &["Alpha", "Bravo", "Charlie"]);
    // Bravo by the island, Charlie far out in the End: two regions of the End.
    bots[1].command("execute in minecraft:the_end run tp @s 0.5 80 40.5");
    bots[2].command("execute in minecraft:the_end run tp @s 4800.5 70 4800.5");
    until(game, "two regions of the End", 300, |g| {
        let end = Dim::End.id();
        let (b, c) = (find(g, "Bravo"), find(g, "Charlie"));
        b.zip(c).is_some_and(|(b, c)| {
            b.dimension == end && c.dimension == end && b.region.is_some() && b.region != c.region
        })
    });
    bots
}

/// Hurts the dragon of the region that holds the player `name` down to 100 of its 200 health, once its ten
/// pillar crystals are there too; its UUID.
fn hurt_the_dragon(game: &mut Game<'_>, name: &str) -> [i32; 4] {
    // `EndSpikeFeature`: ten spikes, a crystal on each.
    until(
        game,
        "the dragon and the ten crystals in the island's region",
        300,
        |g| island_of(g, name).is_some_and(|(dragon, crystals)| dragon.is_some() && crystals == 10),
    );
    in_region(game, name, |w| w.dragon.as_mut().unwrap().health = 100.0).unwrap();
    island_of(game, name).unwrap().0.unwrap().0
}

/// The player `name`, come to the island's region, finds the dragon `uuid` that was saved hurt (its crystals have
/// healed it a little since, never to a new dragon's full health) and the ten crystals.
fn the_saved_dragon_is_back(game: &mut Game<'_>, name: &str, uuid: [i32; 4]) {
    until(game, "a dragon and the ten crystals back", 300, |g| {
        island_of(g, name).is_some_and(|(dragon, crystals)| dragon.is_some() && crystals == 10)
    });
    ticks(game, "the fight's own ticks", 100);
    let (dragon, crystals) = island_of(game, name).unwrap();
    let (back, health) = dragon.expect("a dragon");
    assert_eq!(
        back, uuid,
        "the saved dragon, not a new one (health {health})"
    );
    assert!(
        (100.0..200.0).contains(&health),
        "the saved health, healing: {health}"
    );
    assert_eq!(crystals, 10, "the pillars' crystals");
}

/// A region that holds the End's island ends because its player left the End: its ground unloads and the fight goes
/// back to the server's game. A player who comes to the island afterwards finds the saved dragon and the crystals,
/// in a region of their own.
#[test]
#[ignore = "daily"]
fn the_dragon_and_crystals_come_back_after_the_islands_region_ended() {
    on_server_stack(|| {
        let mut resources = None;
        let (mut game, port) = serve_by_regions(&mut resources, "region-dragon-return", 4);
        let bots = dragon_bots(&mut game, port, &["Bravo", "Charlie"]);
        // Bravo by the island, Charlie far out in the End, which keeps the End ticked by regions throughout.
        bots[0].command("execute in minecraft:the_end run tp @s 0.5 80 40.5");
        bots[1].command("execute in minecraft:the_end run tp @s 4800.5 70 4800.5");
        let uuid = hurt_the_dragon(&mut game, "Bravo");
        bots[0].command("execute in minecraft:overworld run tp @s 0.5 80 0.5");
        until(&mut game, "the island's region ended", 300, |g| {
            find(g, "Bravo").is_some_and(|h| h.dimension == Dim::Overworld.id())
                && regions_of(g, Dim::End) == 1
        });
        bots[0].command("execute in minecraft:the_end run tp @s 0.5 80 40.5");
        until(&mut game, "Bravo by the island again", 300, |g| {
            find(g, "Bravo").is_some_and(|h| h.dimension == Dim::End.id() && h.region.is_some())
        });
        the_saved_dragon_is_back(&mut game, "Bravo", uuid);
    });
}

/// The End's fight is held by a region that panics: the server's game takes the fight back as it was last saved
/// (its flag as saved, not as the region left it, not won) and the crystals saved stay in the End's files. A player
/// who comes to the island afterwards finds the saved dragon and the crystals.
#[test]
#[ignore = "daily"]
fn the_dragon_fight_goes_on_from_its_last_save_when_the_watchdog_lets_go_of_its_region() {
    on_server_stack(|| {
        let mut resources = None;
        let (mut game, port) = serve_by_regions(&mut resources, "region-dragon-let-go", 4);
        let bots = split_dragon_regions(&mut game, port);
        let uuid = hurt_the_dragon(&mut game, "Bravo");
        // What the save will hold: a flag the fight starts without.
        in_region(&mut game, "Bravo", |w| {
            w.fight.previously_killed = true;
            w.fight.dirty = true;
        })
        .unwrap();
        game.save_game().expect("save-all");
        let path = horizon_client::save::dimension_dir(&game.world_root, "minecraft:the_end");
        let fight_file = path.join("data/minecraft/ender_dragon_fight.dat");
        until(&mut game, "the fight saved with its flag", 60, |_| {
            horizon_client::save::read_dat(&fight_file)
                .and_then(|t| {
                    t.get("data")
                        .and_then(|d| d.get("previously_killed"))
                        .cloned()
                })
                .is_some_and(|k| matches!(k, horizon_core::nbt::Tag::Byte(1)))
        });
        until(&mut game, "Bravo's region's save", 60, |g| {
            in_region(g, "Bravo", |w| {
                w.regions.saves.due.is_none() && w.regions.saves.saved >= 1
            })
            .unwrap_or(false)
        });
        game.save.flush().unwrap();
        let on_disk = crystals_on_disk(&mut game);
        assert!(on_disk > 0, "the End's files hold the pillars' crystals");
        // What the region does after the save, which the watchdog must not keep: the flag away.
        in_region(&mut game, "Bravo", |w| w.fight.previously_killed = false).unwrap();
        let bravo = cell_of(&mut game, "Bravo");
        ticks_over(&mut game, &[&bravo], 0.5);
        bravo.lock().fault = Some(super::region_cell::Fault::Panic);
        until(&mut game, "Bravo's region let go", 60, |g| {
            regions_of(g, Dim::End) == 1 && bots[1].seen.lock().unwrap().left.is_some()
        });
        assert!(
            bots[2].seen.lock().unwrap().left.is_none(),
            "Charlie was kicked"
        );
        // The fight is the server's game's, as saved: not elsewhere, its flag set, not won.
        let back = game.dim;
        game.enter_level(Dim::End).unwrap();
        let (holds, previously_killed, killed) = (
            game.holds_fight(),
            game.fight.previously_killed,
            game.fight.killed,
        );
        game.enter_level(back).unwrap();
        assert!(holds, "the server's game holds the End's fight again");
        assert!(previously_killed, "the fight's flag is as it was saved");
        assert!(!killed, "the fight is not won");
        assert_eq!(
            crystals_on_disk(&mut game),
            on_disk,
            "the crystals saved are still in the End's files"
        );
        bots[0].command("execute in minecraft:the_end run tp @s 0.5 80 40.5");
        until(&mut game, "Alpha by the island", 300, |g| {
            find(g, "Alpha").is_some_and(|h| h.dimension == Dim::End.id() && h.region.is_some())
        });
        the_saved_dragon_is_back(&mut game, "Alpha", uuid);
    });
}

/// The End's dragon fight runs in the region that holds the island, off the server's thread: the dragon is that
/// region's and flies there, its bar is shown to the region's player, the other region of the End holds no fight,
/// and the dragon's death ends the fight there and is saved by that region. Nothing lands.
#[test]
#[ignore = "daily"]
fn the_dragon_fight_runs_in_the_region_that_holds_the_island_with_no_landing() {
    on_server_stack(|| {
        let mut resources = None;
        let (mut game, port) = serve_by_regions(&mut resources, "region-dragon", 4);
        let bots = split_dragon_regions(&mut game, port);
        until(&mut game, "the dragon in Bravo's region", 300, |g| {
            in_region(g, "Bravo", |w| {
                w.holds_fight() && w.dragon.as_ref().is_some()
            }) == Some(true)
        });
        let elsewhere = in_region(&mut game, "Charlie", |w| {
            w.fight.is_elsewhere() && w.dragon.is_none()
        });
        assert_eq!(elsewhere, Some(true), "Charlie's region holds no fight");
        // The dragon flies on Bravo's region's thread.
        let at = |g: &mut Game<'_>| {
            in_region(g, "Bravo", |w| w.dragon.as_ref().map(|d| d.position)).flatten()
        };
        let start = at(&mut game).unwrap();
        until(&mut game, "the dragon flying", 60, |g| {
            at(g).is_some_and(|p| {
                (p.x - start.x).abs() + (p.y - start.y).abs() + (p.z - start.z).abs() > 2.0
            })
        });
        until(&mut game, "the dragon's bar on Bravo", 60, |_| {
            bots[1].seen.lock().unwrap().bars.iter().any(|b| {
                b.1.first()
                    .is_some_and(|t| t.contains("entity.minecraft.ender_dragon"))
            })
        });
        // Killed there: the fight is won in Bravo's region, and its bar goes.
        let killed = in_region(&mut game, "Bravo", |w| {
            w.native_run_command_with_output("kill @e[type=minecraft:ender_dragon]")
                .success
        });
        assert_eq!(killed, Some(true));
        until(&mut game, "the fight won in Bravo's region", 120, |g| {
            in_region(g, "Bravo", |w| w.fight.killed && w.dragon.is_none()) == Some(true)
        });
        until(&mut game, "the dragon's bar gone from Bravo", 60, |_| {
            bots[1].seen.lock().unwrap().bars.iter().any(|b| {
                b.2 && b
                    .1
                    .first()
                    .is_some_and(|t| t.contains("entity.minecraft.ender_dragon"))
            })
        });
        assert!(
            !bots[2].seen.lock().unwrap().bars.iter().any(|b| b
                .1
                .first()
                .is_some_and(|t| t.contains("entity.minecraft.ender_dragon"))),
            "Charlie saw no dragon bar"
        );
        // Bravo's region writes the fight with its own save.
        game.save_game().expect("save-all");
        let path = horizon_client::save::dimension_dir(&game.world_root, "minecraft:the_end");
        until(&mut game, "the fight saved", 60, |_| {
            std::fs::read_dir(path.join("data/minecraft"))
                .into_iter()
                .flatten()
                .flatten()
                .filter_map(|e| horizon_client::save::read_dat(&e.path()))
                .any(|t| {
                    t.get("data")
                        .and_then(|d| d.get("dragon_killed"))
                        .is_some_and(|k| matches!(k, horizon_core::nbt::Tag::Byte(1)))
                })
        });
    });
}

/// The level-wide spawners count on the global tick, once for the level, however many regions it has: with four
/// regions whose own cat countdowns would all run out at the next tick, the level makes one cat attempt, run by
/// one region, and no region counts down a countdown of its own. Vanilla makes one attempt per level too.
#[test]
#[ignore = "daily"]
fn four_regions_make_the_level_wide_spawners_attempts_no_more_often_than_one_level() {
    on_server_stack(|| {
        use super::global_tick::SpawnerKind;
        let mut resources = None;
        let names = ["Alpha", "Bravo", "Charlie", "Delta"];
        let (mut game, _bots, _) =
            regions_apart_seeing(&mut resources, "region-spawners", &names, 2, |_| {});
        until(&mut game, "the regions' census", 120, |g| {
            g.regions
                .gstate
                .alive(Dim::Overworld)
                .iter()
                .filter(|(r, _)| *r != super::region_tasks::SERVER)
                .count()
                == names.len()
        });
        assert_eq!(game.dim, Dim::Overworld);
        for n in names {
            in_region(&mut game, n, |w| w.creatures.cat.next_tick = 2).expect("the region");
        }
        game.creatures.cat.next_tick = 2;
        let before = game.regions.global.claimed().len();
        let from = game.world.game_time;
        until(&mut game, "a hundred ticks of the level", 120, |g| {
            g.world.game_time >= from + 100
        });
        let cats: Vec<_> = game.regions.global.claimed()[before..]
            .iter()
            .filter(|(k, _)| *k == SpawnerKind::Cat)
            .copied()
            .collect();
        assert_eq!(cats.len(), 1, "one attempt for the level: {cats:?}");
        for n in names {
            let left = in_region(&mut game, n, |w| w.creatures.cat.next_tick).unwrap();
            assert_eq!(left, 2, "{n}'s region counted no countdown of its own");
        }
    });
}

/// A map and `/locate` used from two regions at the same moment: each region changes the one map of the level
/// under its own lock, at once, and no change is lost; each player's `/locate` is answered in their region. Nothing
/// lands.
#[test]
#[ignore = "daily"]
fn a_map_and_locate_used_from_two_regions_at_once_lose_nothing_and_land_nothing() {
    on_server_stack(|| {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let mut resources = None;
        let (mut game, bots, _) =
            regions_apart_seeing(&mut resources, "region-map", &["Alpha", "Bravo"], 2, |_| {});
        game.maps.data.insert(
            7,
            crate::game::maps::MapData::fresh(0.0, 0.0, 0, "minecraft:overworld"),
        );
        let arrived = Arc::new(AtomicUsize::new(0));
        let done = Arc::new(AtomicUsize::new(0));
        let together = Arc::new(AtomicUsize::new(0));
        for n in ["Alpha", "Bravo"] {
            let region = region_of_player(&mut game, n).unwrap();
            let (arrived, done, together) = (
                Arc::clone(&arrived),
                Arc::clone(&done),
                Arc::clone(&together),
            );
            game.regions.tasks.region(
                region,
                move |g| {
                    // Both regions in their ticks at once, on their own threads.
                    arrived.fetch_add(1, Ordering::SeqCst);
                    let deadline = Instant::now() + Duration::from_secs(10);
                    while arrived.load(Ordering::SeqCst) < 2 && Instant::now() < deadline {
                        std::thread::yield_now();
                    }
                    if arrived.load(Ordering::SeqCst) == 2 {
                        together.fetch_add(1, Ordering::SeqCst);
                    }
                    for _ in 0..100 {
                        let mut m = g.maps.data.get_mut(7).expect("the level's map");
                        m.colors[0] += 1;
                        drop(m);
                        std::thread::yield_now();
                    }
                    done.fetch_add(1, Ordering::SeqCst);
                },
                None,
            );
        }
        for b in &bots {
            b.command("locate biome minecraft:plains");
        }
        until(&mut game, "both regions' map changes", 60, |_| {
            done.load(Ordering::SeqCst) == 2
        });
        assert_eq!(together.load(Ordering::SeqCst), 2, "the two ran at once");
        assert_eq!(
            game.maps.data.get(7).unwrap().colors[0],
            200,
            "both regions' changes are in the one map"
        );
        until(&mut game, "both answers to /locate", 120, |_| {
            bots.iter().all(|b| {
                b.seen
                    .lock()
                    .unwrap()
                    .chat
                    .iter()
                    .any(|c| c.contains("commands.locate.biome.success"))
            })
        });
        assert_eq!(regions_of(&game, Dim::Overworld), 2);
    });
}

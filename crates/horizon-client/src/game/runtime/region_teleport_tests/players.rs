/// A player's connection belongs to their region. With players in three regions of a level, a late join, chat, a
/// tab list change, a leave, a death and a respawn each happen in the region that holds the player, with no
/// region coming home for any of them; chat and the tab list reach the players of the other regions; and the
/// packets of a player handed from one region to another arrive in the order they were sent, none lost.
#[test]
#[ignore = "daily"]
fn players_join_leave_die_respawn_chat_and_change_the_tab_list_across_regions_with_no_landing() {
    on_server_stack(|| {
        let mut resources = None;
        let (mut game, port) = serve_by_regions(&mut resources, "region-connections", 2);
        let (alpha, bravo, charlie, delta) = (
            join_bot(&mut game, port, "Alpha"),
            join_bot(&mut game, port, "Bravo"),
            join_bot(&mut game, port, "Charlie"),
            join_bot(&mut game, port, "Delta"),
        );
        until(&mut game, "the bots in the world", 120, |g| {
            [&alpha, &bravo, &charlie, &delta]
                .iter()
                .all(|b| find(g, b.name).is_some() && b.position().is_some())
        });
        let y = find(&mut game, "Alpha").unwrap().position[1];
        // Alpha stays at the spawn; Bravo and Charlie are together far east; Delta is far west: three regions.
        let east = [4800.5, y, 5.5];
        for (name, at) in [
            ("Bravo", east),
            ("Charlie", [4802.5, y, 5.5]),
            ("Delta", [-4800.5, y, 4800.5]),
        ] {
            let conn = guest_conn(&game, name);
            game.teleport_to(Target::Guest(conn), at, None, true, false);
        }
        until(&mut game, "three regions", 240, |g| {
            regions_of(g, Dim::Overworld) == 3
                && ["Alpha", "Bravo", "Charlie", "Delta"]
                    .iter()
                    .all(|n| find(g, n).is_some_and(|h| h.region.is_some()))
        });
        let region_of = |g: &mut Game<'_>, n: &str| find(g, n).and_then(|h| h.region);
        assert_eq!(
            region_of(&mut game, "Bravo"),
            region_of(&mut game, "Charlie")
        );

        // A join: Echo logs in while the regions are out, at the spawn where Alpha's region holds the ground.
        let echo = join_bot(&mut game, port, "Echo");
        until(&mut game, "Echo in a region", 240, |g| {
            find(g, "Echo").is_some_and(|h| h.region.is_some()) && echo.position().is_some()
        });
        let (e, a) = (region_of(&mut game, "Echo"), region_of(&mut game, "Alpha"));
        assert_eq!(e, a, "Echo joined the region that owns the spawn");
        until(&mut game, "the others told of Echo", 60, |_| {
            [&alpha, &bravo, &delta].iter().all(|b| {
                b.seen
                    .lock()
                    .unwrap()
                    .chat
                    .iter()
                    .any(|l| l.contains("multiplayer.player.joined") && l.contains("Echo"))
            })
        });

        // Chat: Delta speaks in a region of their own; the players of the other regions read it.
        delta.say("hello from the west");
        until(&mut game, "Delta's line in every region", 120, |_| {
            [&alpha, &bravo, &charlie, &echo].iter().all(|b| {
                b.seen
                    .lock()
                    .unwrap()
                    .said
                    .iter()
                    .any(|t| t == "hello from the west")
            })
        });

        // The tab list: Bravo changes their skin layers; the players of other regions are sent the change.
        let bravo_uuid = offline_uuid("Bravo");
        let hats = |b: &Bot| {
            b.seen
                .lock()
                .unwrap()
                .tab
                .iter()
                .filter(|(u, hat)| *u == bravo_uuid && hat.is_some())
                .count()
        };
        let before = (hats(&alpha), hats(&delta));
        bravo.skin_parts(0);
        bravo.skin_parts(0x40);
        until(
            &mut game,
            "Bravo's hat in the tab list of other regions",
            120,
            |_| hats(&alpha) > before.0 && hats(&delta) > before.1,
        );

        // A leave: Charlie hangs up. Their region saves them and tells the others; Bravo's region stays out.
        charlie.hang_up();
        let charlie_uuid = offline_uuid("Charlie");
        until(&mut game, "Charlie gone, the others told", 240, |g| {
            find(g, "Charlie").is_none()
                && [&alpha, &bravo, &delta].iter().all(|b| {
                    let seen = b.seen.lock().unwrap();
                    seen.tab_removed.contains(&charlie_uuid)
                        && seen
                            .chat
                            .iter()
                            .any(|l| l.contains("multiplayer.player.left") && l.contains("Charlie"))
                })
        });
        assert!(
            game.lan
                .as_ref()
                .unwrap()
                .hub
                .guests
                .iter()
                .all(|g| g.name != "Charlie")
        );
        assert!(
            horizon_client::lan::playerdata::path(&game.world_root, charlie_uuid).exists(),
            "the leave saved Charlie"
        );

        // Order over a hand-off: Bravo says 0 to 59, one a tick, and is handed from the east region to the one at the
        // spawn in the middle. Every region's players read all sixty, in order.
        let spawn_at = find(&mut game, "Alpha").unwrap().position;
        let mut tick = 0u32;
        until(&mut game, "sixty lines", 240, |g| {
            if tick < 60 {
                bravo.say(&format!("n{tick}"));
            }
            if tick == 25 {
                let uuid = bravo_uuid;
                in_region(g, "Bravo", |w| {
                    w.teleport_player_task(
                        uuid,
                        super::region_tasks::Arrival {
                            dim: Dim::Overworld,
                            position: spawn_at,
                            rotation: None,
                            keep_motion: false,
                        },
                    );
                })
                .expect("Bravo's region at rest");
            }
            tick += 1;
            tick > 60
        });
        let numbered = |b: &Bot| -> Vec<u32> {
            b.seen
                .lock()
                .unwrap()
                .said
                .iter()
                .filter_map(|t| t.strip_prefix('n').and_then(|n| n.parse().ok()))
                .collect()
        };
        until(&mut game, "every line delivered", 120, |_| {
            [&alpha, &delta, &echo]
                .iter()
                .all(|b| numbered(b).len() >= 60)
        });
        for b in [&alpha, &delta, &echo] {
            assert_eq!(
                numbered(b),
                (0..60).collect::<Vec<u32>>(),
                "{} read Bravo's lines in order, none lost",
                b.name
            );
        }
        until(&mut game, "Bravo handed to the spawn's region", 120, |g| {
            let (b, a) = (find(g, "Bravo"), find(g, "Alpha"));
            b.zip(a)
                .is_some_and(|(b, a)| b.region.is_some() && b.region == a.region)
        });

        // A death and a respawn: Bravo dies in their region, is told of it (and the others read the message), asks to
        // respawn, and is sent the new life, at the world spawn.
        let deaths = bravo.seen.lock().unwrap().deaths;
        let respawns = bravo.seen.lock().unwrap().respawns;
        let said_before = alpha.seen.lock().unwrap().chat.len();
        let conn = guest_conn_in(&mut game, "Bravo");
        until(&mut game, "Bravo dying", 120, |g| {
            in_region(g, "Bravo", |w| {
                w.lan
                    .as_mut()
                    .unwrap()
                    .hub
                    .update_guest(conn, |g| g.health = 0.0)
                    .is_some()
            })
            .unwrap_or(false)
                && bravo.seen.lock().unwrap().deaths > deaths
        });
        until(&mut game, "the death told to the others", 120, |_| {
            delta
                .seen
                .lock()
                .unwrap()
                .chat
                .iter()
                .any(|l| l.contains("death."))
                && { alpha.seen.lock().unwrap().chat.len() > said_before }
        });
        // The dead player stays out of the way: no region comes home for 60 ticks.
        let mut waited = 0;
        until(&mut game, "a dead player's ticks", 60, |_| {
            waited += 1;
            waited > 60
        });
        bravo.respawn();
        until(&mut game, "Bravo respawned", 240, |g| {
            bravo.seen.lock().unwrap().respawns > respawns
                && find(g, "Bravo").is_some_and(|h| h.region.is_some())
                && in_region(g, "Bravo", |w| {
                    w.lan
                        .as_ref()
                        .unwrap()
                        .hub
                        .guests
                        .iter()
                        .any(|g| g.name == "Bravo" && !g.dead && g.health > 0.0)
                })
                .unwrap_or(false)
        });

        for b in [&alpha, &bravo, &delta, &echo] {
            assert!(
                b.seen.lock().unwrap().left.is_none(),
                "{} was kicked",
                b.name
            );
        }
    });
}

/// The connection of the player `name` in whichever game holds them.
fn guest_conn_in(game: &mut Game<'_>, name: &str) -> u32 {
    in_region(game, name, |w| guest_conn(w, name)).expect("a region holds the player")
}

/// The player `name` wherever the server holds them, read by `f`: the server's own game, or a resident region at
/// rest.
fn holding<R>(
    game: &mut Game<'_>,
    name: &str,
    f: impl FnOnce(&horizon_client::lan::guest::Guest) -> R,
) -> Option<R> {
    if let Some(g) = game
        .lan
        .as_ref()?
        .hub
        .guests
        .iter()
        .find(|g| g.name == name && g.placed)
    {
        return Some(f(g));
    }
    for set in game.regions.resident.values_mut() {
        for slot in &mut set.games {
            // A region in its tick (each ticks on its own schedule) is waited for a moment.
            let _ = slot.home(Some(Instant::now() + Duration::from_secs(5)));
            let Some(w) = slot.game.as_deref() else {
                continue;
            };
            if let Some(g) = w
                .lan
                .as_ref()
                .and_then(|h| h.hub.guests.iter().find(|g| g.name == name && g.placed))
            {
                return Some(f(g));
            }
        }
    }
    None
}

/// Whether the player has the effect `name` (an id with or without its namespace).
fn has_effect(p: &horizon_client::lan::guest::Guest, name: &str) -> bool {
    p.effects
        .list
        .iter()
        .any(|e| e.id.trim_start_matches("minecraft:") == name)
}

/// How many of `item` the player `name` carries.
fn carried(game: &mut Game<'_>, name: &str, item: &str) -> i64 {
    holding(game, name, |g| {
        g.inventory
            .iter()
            .flatten()
            .filter(|s| &*s.item == item)
            .map(|s| i64::from(s.count))
            .sum()
    })
    .unwrap_or(0)
}

/// A player's chat, as the server told their client, holds `key` this many times.
fn told(bot: &Bot, key: &str) -> usize {
    bot.seen
        .lock()
        .unwrap()
        .chat
        .iter()
        .filter(|l| l.contains(key))
        .count()
}

/// Players in several regions of the Overworld and the End, and the commands they type. Every row of the review's
/// teleport table passes (the End included), and `/give`, `/kill`, `/effect`, `/msg`, `/data get`, `execute as @a`,
/// a plain `@a` and the console's `give @a` reach players in other regions and levels, with no region coming home
/// for any of them.
#[test]
#[ignore = "daily"]
fn commands_reach_players_in_other_regions_and_levels_and_the_teleport_table_passes_with_no_landing()
 {
    on_server_stack(|| {
        let mut resources = None;
        let (mut game, port) = serve_by_regions(&mut resources, "region-commands", 2);
        // The End is one region while its dragon's fight runs (`tick_world_regions`): this world's is over.
        game.fight.loaded = true;
        game.fight.killed = true;
        game.fight.previously_killed = true;
        let bots = join_bots(
            &mut game,
            port,
            &["Alpha", "Bravo", "Charlie", "Delta", "Echo"],
        );
        let [alpha, _bravo, charlie, delta, echo] = &bots[..] else {
            unreachable!()
        };
        wait_for_bots(&mut game, &bots);
        let y = find(&mut game, "Alpha").unwrap().position[1];
        grant_commands(&mut game, &bots);

        // Bravo (east) and Charlie (west) are moved far from Alpha at the spawn: three regions of the Overworld.
        let (bravo_at, charlie_at) = ([4800.5, y, 5.5], [-4800.5, y, 4800.5]);
        for (name, at) in [("Bravo", bravo_at), ("Charlie", charlie_at)] {
            let conn = guest_conn(&game, name);
            game.teleport_to(Target::Guest(conn), at, None, true, false);
        }
        until(&mut game, "three regions of the Overworld", 240, |g| {
            regions_of(g, Dim::Overworld) == 3
                && bots
                    .iter()
                    .all(|b| find(g, b.name).is_some_and(|h| h.region.is_some()))
        });
        // Delta and Echo go to the End, far from each other, by their own commands: two regions of the End.
        let delta_end = [100.5, 70.0, 100.5];
        delta.command("execute in minecraft:the_end run tp @s 100.5 70 100.5");
        echo.command("execute in minecraft:the_end run tp @s 4800.5 70 4800.5");
        until(
            &mut game,
            "Delta and Echo in two regions of the End",
            300,
            |g| {
                let end = Dim::End.id();
                let (d, e) = (find(g, "Delta"), find(g, "Echo"));
                d.zip(e).is_some_and(|(d, e)| {
                    d.dimension == end
                        && e.dimension == end
                        && is(Some(d.position), delta_end)
                        && d.region.is_some()
                        && d.region != e.region
                }) && delta.dimension() == end
                    && echo.dimension() == end
            },
        );

        let at =
            |g: &mut Game<'_>, n: &str| find(g, n).map(|h| (h.position, h.dimension, h.region));

        // The review's table. Row 1: the Overworld, to a player in another region of it.
        alpha.command("tp Bravo");
        until(&mut game, "Alpha at Bravo", 180, |g| {
            let (a, b) = (at(g, "Alpha"), at(g, "Bravo"));
            a.zip(b).is_some_and(|(a, b)| {
                is(Some(a.0), bravo_at) && a.1 == Dim::Overworld.id() && a.2.is_some() && a.2 == b.2
            }) && is(alpha.position(), bravo_at)
        });
        // Row 2: the Overworld, to a player in the End.
        alpha.command("tp Delta");
        until(&mut game, "Alpha at Delta in the End", 300, |g| {
            let (a, d) = (at(g, "Alpha"), at(g, "Delta"));
            a.zip(d).is_some_and(|(a, d)| {
                is(Some(a.0), delta_end) && a.1 == Dim::End.id() && a.2.is_some() && a.2 == d.2
            }) && alpha.dimension() == Dim::End.id()
        });
        // Row 3: the End, to a player in another region of the End.
        echo.command("tp Delta");
        until(&mut game, "Echo at Delta", 180, |g| {
            let (e, d) = (at(g, "Echo"), at(g, "Delta"));
            e.zip(d).is_some_and(|(e, d)| {
                is(Some(e.0), delta_end) && e.1 == Dim::End.id() && e.2.is_some() && e.2 == d.2
            }) && is(echo.position(), delta_end)
        });
        // Row 4: the End, to a player in a region of the Overworld (the row that failed: "No entity was found").
        delta.command("tp Charlie");
        until(&mut game, "Delta at Charlie in the Overworld", 300, |g| {
            let (d, c) = (at(g, "Delta"), at(g, "Charlie"));
            d.zip(c).is_some_and(|(d, c)| {
                is(Some(d.0), charlie_at)
                    && d.1 == Dim::Overworld.id()
                    && d.2.is_some()
                    && d.2 == c.2
            }) && delta.dimension() == Dim::Overworld.id()
        });
        // Row 5: the End, a command into the Overworld, `execute in`, for the player who typed it.
        echo.command("execute in minecraft:overworld run tp Echo 100.5 90.5 100.5");
        until(&mut game, "Echo in the Overworld", 300, |g| {
            at(g, "Echo").is_some_and(|(p, d, r)| {
                is(Some(p), [100.5, 90.5, 100.5]) && d == Dim::Overworld.id() && r.is_some()
            }) && echo.dimension() == Dim::Overworld.id()
        });
        for b in &bots {
            assert_eq!(
                b.seen.lock().unwrap().notfound,
                0,
                "{} was told \"No entity was found\": {:?}",
                b.name,
                b.seen.lock().unwrap().chat
            );
        }

        // Alpha is now in the End, Delta and Charlie in one region of the Overworld, Bravo and Echo in two others.
        // /give to a player in another region and level, and the feedback comes back to the sender.
        alpha.command("give Charlie minecraft:diamond 3");
        alpha.command("give Delta minecraft:emerald 2");
        until(&mut game, "the diamonds and emeralds given", 180, |g| {
            carried(g, "Charlie", "minecraft:diamond") == 3
                && carried(g, "Delta", "minecraft:emerald") == 2
                && told(alpha, "commands.give.success.single") >= 2
        });
        // /effect in another region.
        alpha.command("effect give Bravo minecraft:speed 60");
        until(&mut game, "speed on Bravo", 180, |g| {
            holding(g, "Bravo", |p| has_effect(p, "speed")).unwrap_or(false)
        });
        // /msg: Delta, in a region of the Overworld, reads what Alpha, in the End, whispered.
        alpha.command("msg Delta hello across");
        until(&mut game, "Delta's whisper", 180, |_| {
            delta
                .seen
                .lock()
                .unwrap()
                .whispers
                .iter()
                .any(|w| w.contains("hello across"))
                && alpha
                    .seen
                    .lock()
                    .unwrap()
                    .whispers
                    .iter()
                    .any(|w| w.contains("hello across"))
        });
        // /data get entity: read in Bravo's region, told to Alpha.
        alpha.command("data get entity Bravo Health");
        until(&mut game, "Bravo's health read", 180, |_| {
            told(alpha, "commands.data.entity.query") >= 1
        });
        // execute as @a: every player in every region and both levels runs the command as themselves.
        alpha.command("execute as @a run give @s minecraft:stone 2");
        until(&mut game, "stone for every player", 240, |g| {
            bots.iter()
                .all(|b| carried(g, b.name, "minecraft:stone") == 2)
        });
        // A plain @a, and an `at @s` chain that runs where each player stands.
        alpha.command("give @a minecraft:apple 1");
        alpha.command("execute as @a at @s run effect give @s minecraft:glowing 30");
        until(
            &mut game,
            "an apple and glowing for every player",
            240,
            |g| {
                bots.iter().all(|b| {
                    carried(g, b.name, "minecraft:apple") == 1
                        && holding(g, b.name, |p| has_effect(p, "glowing")).unwrap_or(false)
                })
            },
        );
        // The console: `give @a` runs on the server thread's game and in every region.
        let (tx, rx) = std::sync::mpsc::channel();
        game.console_run_line("give @a minecraft:cobblestone 1");
        assert!(
            game.hold_console_scatter(Vec::new(), Some(tx)),
            "the console's line is also sent to the regions"
        );
        until(&mut game, "the console's line told", 120, |_| {
            rx.try_recv().is_ok()
        });
        until(&mut game, "cobblestone for every player", 120, |g| {
            bots.iter()
                .all(|b| carried(g, b.name, "minecraft:cobblestone") == 1)
        });
        // A name nobody has still fails, once, with the sender's own region's message.
        let before = alpha.seen.lock().unwrap().notfound;
        alpha.command("give Nobody minecraft:dirt");
        until(&mut game, "the failure told", 240, |_| {
            alpha.seen.lock().unwrap().notfound > before
        });
        // A teleport inside an `execute` chain finds a player in another region and level: Alpha, in the End, goes
        // to Bravo in the Overworld (the chain is no plain `/tp`, so nothing holds it for an answer).
        alpha.command("execute as @s run tp @s Bravo");
        until(&mut game, "Alpha at Bravo by an execute chain", 300, |g| {
            let (a, b) = (at(g, "Alpha"), at(g, "Bravo"));
            a.zip(b).is_some_and(|(a, b)| {
                is(Some(a.0), bravo_at) && a.1 == Dim::Overworld.id() && a.2.is_some() && a.2 == b.2
            }) && alpha.dimension() == Dim::Overworld.id()
        });
        // /kill: Charlie dies in their region, and the sender is told.
        let deaths = charlie.seen.lock().unwrap().deaths;
        alpha.command("kill Charlie");
        until(&mut game, "Charlie killed", 180, |_| {
            charlie.seen.lock().unwrap().deaths > deaths
                && told(alpha, "commands.kill.success") >= 1
        });
        for b in &bots {
            assert!(
                b.seen.lock().unwrap().left.is_none(),
                "{} was kicked",
                b.name
            );
        }
        assert_eq!(
            alpha.seen.lock().unwrap().notfound,
            before + 1,
            "only the name nobody has was not found"
        );
    });
}

/// The uid of the region that holds the player `name` (None: the server's own game holds them).
fn region_of_player(game: &mut Game<'_>, name: &str) -> Option<super::region_map::RegionId> {
    find(game, name).and_then(|h| h.region)
}

/// An autosave and a `save-all` with players in separate regions bring no region home: each region writes its own
/// chunks and entities on its own thread, and they are on disk once its next tick has ended.
#[test]
#[ignore = "daily"]
fn an_autosave_brings_no_region_home_and_each_region_writes_its_own_chunks_and_entities() {
    on_server_stack(|| {
        let mut resources = None;
        let (mut game, port) = serve_by_regions(&mut resources, "region-saves", 2);
        let _alpha = join_bot(&mut game, port, "Alpha");
        let bravo = join_bot(&mut game, port, "Bravo");
        until(&mut game, "the bots in the world", 120, |g| {
            find(g, "Alpha").is_some() && find(g, "Bravo").is_some() && bravo.position().is_some()
        });
        let y = find(&mut game, "Alpha").unwrap().position[1];
        let conn = guest_conn(&game, "Bravo");
        game.teleport_to(Target::Guest(conn), [4800.5, y, 5.5], None, true, false);
        until(&mut game, "two regions of the Overworld", 240, |g| {
            regions_of(g, Dim::Overworld) == 2
                && ["Alpha", "Bravo"]
                    .iter()
                    .all(|n| region_of_player(g, n).is_some())
        });
        // In Bravo's region, on its game: a block placed and an armor stand with a name, a chunk from Bravo.
        let (bx, bz) = (4800 + 20, 5);
        let (cx, cz) = (bx >> 4, bz >> 4);
        let yi = y.floor() as i32;
        until(&mut game, "the chunk loaded in Bravo's region", 120, |g| {
            in_region(g, "Bravo", |w| w.world.chunks.contains_key(&(cx, cz))) == Some(true)
        });
        let made = in_region(&mut game, "Bravo", |w| {
            [
                format!("setblock {bx} {yi} {bz} minecraft:gold_block"),
                format!(
                    "summon minecraft:armor_stand {bx} {} {bz} {{CustomName:\"keep\",NoGravity:1b}}",
                    yi + 1
                ),
            ]
            .map(|line| w.native_run_command_with_output(&line))
        })
        .expect("Bravo's region");
        assert!(
            made.iter().all(|r| r.success),
            "the block and the stand made in Bravo's region: {made:?}"
        );
        let before = (
            region_of_player(&mut game, "Alpha"),
            region_of_player(&mut game, "Bravo"),
        );
        let regions_made = game.regions.ids.load(std::sync::atomic::Ordering::Relaxed);

        // The autosave, on the server's thread while the regions tick, then the save `save-all` runs.
        game.save_game_with(false).expect("the autosave");
        game.save_game().expect("save-all");
        until(&mut game, "each region's save", 60, |g| {
            ["Alpha", "Bravo"].iter().all(|n| {
                in_region(g, n, |w| {
                    w.regions.saves.due.is_none() && w.regions.saves.saved >= 2
                })
                .unwrap_or(false)
            })
        });
        game.save.flush().unwrap();
        assert_eq!(
            (
                region_of_player(&mut game, "Alpha"),
                region_of_player(&mut game, "Bravo")
            ),
            before,
            "the same regions hold the players: none came home and was split again"
        );
        assert_eq!(
            game.regions.ids.load(std::sync::atomic::Ordering::Relaxed),
            regions_made,
            "no region was made since: none came home"
        );
        let stands: Vec<String> = game
            .save
            .load_entities(cx, cz)
            .iter()
            .map(|t| readable(&format!("{t:?}")))
            .filter(|t| t.contains("minecraft:armor_stand"))
            .collect();
        assert!(
            stands.iter().any(|t| t.contains("keep")),
            "the region's armor stand is in its chunk's entity file: {stands:?}"
        );
        let chunk = game
            .save
            .raw_chunk(cx, cz)
            .expect("the region's chunk is saved");
        assert!(
            readable(&format!("{chunk:?}")).contains("minecraft:gold_block"),
            "the region's block is in its saved chunk"
        );
    });
}

/// B4: `save-all flush` (`save_game_with(true)`) waits boundedly until every resident region has
/// finished writing and flushing that save round, so backups taken immediately upon return see
/// every region's chunks and entities on disk. With a region that hangs, it fails before the
/// watchdog's limit, and the next save has what it missed.
#[test]
#[ignore = "daily"]
fn save_all_flush_waits_for_resident_regions_to_finish_round() {
    on_server_stack(|| {
        let mut resources = None;
        let (mut game, port) = serve_by_regions(&mut resources, "region-save-all-flush", 2);
        let alpha = join_bot(&mut game, port, "Alpha");
        let bravo = join_bot(&mut game, port, "Bravo");
        until(&mut game, "the bots in the world", 120, |g| {
            find(g, "Alpha").is_some()
                && find(g, "Bravo").is_some()
                && alpha.position().is_some()
                && bravo.position().is_some()
        });
        let y = find(&mut game, "Alpha").unwrap().position[1];
        let yi = y.floor() as i32;
        game.teleport_to(
            Target::Guest(guest_conn(&game, "Bravo")),
            [640.5, y, 0.5],
            None,
            true,
            false,
        );
        until(&mut game, "two regions of the Overworld", 240, |g| {
            regions_of(g, Dim::Overworld) == 2
                && region_of_player(g, "Alpha").is_some()
                && region_of_player(g, "Bravo").is_some()
                && region_of_player(g, "Alpha") != region_of_player(g, "Bravo")
        });
        let (bx, bz) = (642, 2);
        let (cx, cz) = (bx >> 4, bz >> 4);
        until(&mut game, "Bravo's chunk loaded", 120, |g| {
            in_region(g, "Bravo", |w| w.world.chunks.contains_key(&(cx, cz))) == Some(true)
        });
        let made = in_region(&mut game, "Bravo", |w| {
            [
                format!("setblock {bx} {yi} {bz} minecraft:gold_block"),
                format!(
                    "summon minecraft:armor_stand {bx} {} {bz} {{CustomName:\"flush_keep\",NoGravity:1b}}",
                    yi + 1
                ),
            ]
            .map(|line| w.native_run_command_with_output(&line))
        })
        .expect("Bravo's region");
        assert!(made.iter().all(|r| r.success), "setup in Bravo: {made:?}");

        // `save-all flush` returns only AFTER every resident region finishes writing and flushing
        // round 1 — no extra polling ticks or `save.flush()` required.
        game.save_game().expect("save-all flush");
        for name in ["Alpha", "Bravo"] {
            let saved = in_region(&mut game, name, |w| {
                (w.regions.saves.saved, w.regions.saves.due)
            })
            .unwrap();
            assert!(
                saved.0 >= 1 && saved.1.is_none(),
                "{name}'s region must already have completed round 1 on return from save-all flush: {saved:?}"
            );
        }
        let reopened = horizon_client::save::SaveDir::new(
            game.save.root.clone(),
            horizon_client::save::LevelShape::OVERWORLD,
        );
        let stands: Vec<String> = reopened
            .load_entities(cx, cz)
            .iter()
            .map(|t| readable(&format!("{t:?}")))
            .filter(|t| t.contains("minecraft:armor_stand"))
            .collect();
        assert!(
            stands.iter().any(|t| t.contains("flush_keep")),
            "Bravo's armor stand must already be on disk when save-all flush returns: {stands:?}"
        );
        let chunk = reopened
            .raw_chunk(cx, cz)
            .expect("Bravo's chunk must already be on disk when save-all flush returns");
        assert!(
            readable(&format!("{chunk:?}")).contains("minecraft:gold_block"),
            "Bravo's gold block must already be on disk when save-all flush returns"
        );

        // Bravo's region changes once more and then hangs in its tick.
        let made = in_region(&mut game, "Bravo", |w| {
            w.native_run_command_with_output(&format!(
                "setblock {bx} {yi} {bz} minecraft:diamond_block"
            ))
        });
        assert!(made.expect("Bravo's region").success);
        let release = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let _guard = HangGuard(Arc::clone(&release));
        let bravo_cell = cell_of(&mut game, "Bravo");
        hang_in_its_tick(&mut game, &bravo_cell, &release);

        // The save says which region it is without, before the limit at which the server itself is stopped. So do
        // more that waited for it and run in the same tick.
        let limit = Duration::from_secs(20);
        super::region_cell::HANG_LIMIT.with(|l| l.set(Some(limit)));
        game.message = None;
        let began = Instant::now();
        game.server_tick_deadline = Some(began);
        for _ in 0..5 {
            let error = game.save_game().expect_err("Bravo's region did not save");
            assert!(
                error.is::<super::region_saves::RegionsNotSaved>(),
                "{error}"
            );
        }
        let took = began.elapsed();
        assert!(took >= limit / 2 && took < limit, "they took {took:?}");
        assert!(game.message.is_none(), "{:?}", game.message);
        // The save of a server that goes on is no reason to stop it.
        super::region_cell::HANG_LIMIT.with(|l| l.set(Some(Duration::from_secs(1))));
        assert!(!game.save_game_if_storage_healthy(true).unwrap());
        super::region_cell::HANG_LIMIT.with(|l| l.set(None));

        // The region goes on, and the next save has what this one missed.
        release.store(true, std::sync::atomic::Ordering::Relaxed);
        game.save_game().expect("the next save-all flush");
        let reopened = horizon_client::save::SaveDir::new(
            game.save.root.clone(),
            horizon_client::save::LevelShape::OVERWORLD,
        );
        let chunk = reopened.raw_chunk(cx, cz).expect("Bravo's chunk");
        assert!(readable(&format!("{chunk:?}")).contains("minecraft:diamond_block"));
    });
}

/// The region of `cell` begins a tick and stays in it until `release`. The server gives back the regions it looked
/// into: one that it holds does not tick.
fn hang_in_its_tick(
    game: &mut Game<'_>,
    cell: &super::region_cell::RegionCell,
    release: &Arc<std::sync::atomic::AtomicBool>,
) {
    cell.lock().fault = Some(super::region_cell::Fault::Block(Arc::clone(release)));
    for slot in (game.regions.resident.values_mut()).flat_map(|set| &mut set.games) {
        if let Some(region) = slot.game.take() {
            assert!(slot.cell.put(region).is_ok());
        }
    }
    cell.lock().wanted = false;
    let began = Instant::now();
    while cell.lock().fault.is_some() {
        assert!(began.elapsed() < Duration::from_secs(10), "no tick");
        std::thread::sleep(Duration::from_millis(1));
    }
}

/// A region that has just split off is in no part of the region it came from: `save-all flush` writes its ground
/// too, also if the other region does not finish its own part.
#[test]
#[ignore = "daily"]
fn save_all_flush_has_a_region_that_split_off_as_it_began() {
    on_server_stack(|| {
        let mut resources = None;
        let (mut game, _bots, y) =
            regions_apart(&mut resources, "region-flush-born", &["Alpha", "Bravo"]);
        let (x, z) = (4803, 5);
        let chunk = (x >> 4, z >> 4);
        until(&mut game, "the chunk in Bravo's region", 120, |g| {
            in_region(g, "Bravo", |w| w.world.chunks.contains_key(&chunk)) == Some(true)
        });
        let line = format!("setblock {x} {} {z} minecraft:gold_block", y.floor());
        assert!(in_region(&mut game, "Bravo", |w| w.native_run_command(&line)).unwrap());
        // As after the tick in which Bravo's ground split off: reported by the other region, without a slot yet.
        let uid = region_of_player(&mut game, "Bravo").unwrap();
        let set = game.regions.resident.get_mut(&Dim::Overworld).unwrap();
        let at = set.games.iter().position(|s| s.uid == uid).unwrap();
        let mut slot = set.games.remove(at);
        assert!(
            slot.home(Some(Instant::now() + Duration::from_secs(5)))
                .unwrap()
        );
        let born = super::regions::Born {
            game: slot.game.take().unwrap(),
            id: uid,
            conns: std::mem::take(&mut slot.conns),
        };
        drop(slot);
        let release = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let _guard = HangGuard(Arc::clone(&release));
        let (alpha, alpha_cell) = (set.games[0].uid, Arc::clone(&set.games[0].cell));
        hang_in_its_tick(&mut game, &alpha_cell, &release);
        alpha_cell.lock().report.born.push(born);
        super::region_cell::HANG_LIMIT.with(|l| l.set(Some(Duration::from_secs(4))));
        let error = game.save_game().expect_err("Alpha's region did not save");
        super::region_cell::HANG_LIMIT.with(|l| l.set(None));
        let error = error.to_string();
        assert!(
            error.starts_with(&format!("not saved: region {alpha} of"))
                && !error.contains(&format!("region {uid} of")),
            "{error}"
        );
        let disk = horizon_client::save::SaveDir::new(
            game.save.root.clone(),
            horizon_client::save::LevelShape::OVERWORLD,
        );
        let chunk = disk.raw_chunk(chunk.0, chunk.1).expect("Bravo's chunk");
        assert!(readable(&format!("{chunk:?}")).contains("minecraft:gold_block"));
    });
}

/// Two players walk together until their regions merge, and apart until the region splits again, with a block and
/// a named armor stand on the moving player's ground; then the server stops and the world opens again. Nothing is
/// lost or doubled: the block is in its chunk, there is one stand, and both players come back where they stood.
#[test]
#[ignore = "daily"]
fn two_players_walk_together_until_their_regions_merge_and_apart_until_they_split_and_the_world_reopens_whole()
 {
    on_server_stack(|| {
        let mut resources = None;
        let (mut game, port) = serve_by_regions(&mut resources, "region-merge-split", 2);
        let alpha = join_bot(&mut game, port, "Alpha");
        let bravo = join_bot(&mut game, port, "Bravo");
        until(&mut game, "the bots in the world", 120, |g| {
            find(g, "Alpha").is_some() && find(g, "Bravo").is_some() && bravo.position().is_some()
        });
        let y = find(&mut game, "Alpha").unwrap().position[1];
        // Bravo 480 blocks east (more than seven sections): two regions.
        let far = 480.5;
        game.teleport_to(
            Target::Guest(guest_conn(&game, "Bravo")),
            [far, y, 0.5],
            None,
            true,
            false,
        );
        until(&mut game, "two regions of the Overworld", 240, |g| {
            regions_of(g, Dim::Overworld) == 2
                && region_of_player(g, "Alpha").is_some()
                && region_of_player(g, "Bravo").is_some()
                && region_of_player(g, "Alpha") != region_of_player(g, "Bravo")
        });
        until(&mut game, "Bravo told where it stands", 60, |_| {
            is(bravo.position(), [far, y, 0.5])
        });
        // On Bravo's ground, in Bravo's region: a block, and an armor stand with a name.
        let (bx, bz, yi) = (470, 4, y.floor() as i32);
        let (cx, cz) = (bx >> 4, bz >> 4);
        until(&mut game, "the chunk loaded in Bravo's region", 120, |g| {
            in_region(g, "Bravo", |w| w.world.chunks.contains_key(&(cx, cz))) == Some(true)
        });
        let made = in_region(&mut game, "Bravo", |w| {
            [
                format!("setblock {bx} {yi} {bz} minecraft:gold_block"),
                format!(
                    "summon minecraft:armor_stand {bx} {} {bz} {{CustomName:\"walker\",NoGravity:1b}}",
                    yi + 1
                ),
            ]
            .map(|line| w.native_run_command_with_output(&line))
        })
        .expect("Bravo's region");
        assert!(
            made.iter().all(|r| r.success),
            "made in Bravo's region: {made:?}"
        );
        // A flying player's pace (a block every 100 ms, each region on its own schedule) from `from` to `to` on x.
        let walk = |game: &mut Game<'_>, from: f64, to: f64, what: &str| {
            let start = Instant::now();
            let blocks = (to - from).abs().ceil() as u32;
            let step = (to - from).signum();
            let mut stepped = 0u32;
            until(game, what, 240, |_| {
                let due = ((start.elapsed().as_millis() / 100) as u32).min(blocks);
                while stepped < due {
                    stepped += 1;
                    bravo.step_to(from + step * f64::from(stepped), y, 0.5);
                }
                stepped >= blocks
            });
        };
        let regions_made = game.regions.ids.load(std::sync::atomic::Ordering::Relaxed);
        walk(&mut game, far, 24.5, "the walk together");
        until(&mut game, "one region for both", 120, |g| {
            regions_of(g, Dim::Overworld) == 1
                && region_of_player(g, "Alpha").is_some()
                && region_of_player(g, "Alpha") == region_of_player(g, "Bravo")
        });
        // A region splits only once its parts are `SPLIT_SLACK` sections further apart than a merge needs: Bravo walks
        // three sections past where it started.
        let apart = far + 192.0;
        walk(&mut game, 24.5, apart, "the walk apart");
        until(&mut game, "two regions again", 240, |g| {
            regions_of(g, Dim::Overworld) == 2
                && region_of_player(g, "Alpha").is_some()
                && region_of_player(g, "Bravo").is_some()
                && region_of_player(g, "Alpha") != region_of_player(g, "Bravo")
        });
        assert!(
            game.regions.ids.load(std::sync::atomic::Ordering::Relaxed) > regions_made,
            "the split made a new region"
        );
        let alpha_at = find(&mut game, "Alpha").unwrap().position;
        let bravo_at = find(&mut game, "Bravo").unwrap().position;
        assert!(bravo_at[0] > 400.0, "Bravo walked back east: {bravo_at:?}");

        // The server stops (each region saves its players and ground, the server its own), and the world opens again.
        game.stop_dedicated(false).expect("the stop's save");
        drop(game);
        drop((alpha, bravo));
        let root = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
        let home = std::path::PathBuf::from(std::env::var_os("HORIZON_HOME").unwrap())
            .join("region-merge-split");
        let mut resources = None;
        let mut game = open_flat_with(&mut resources, &root, &home, false);
        let port = serve(&mut game);
        let chunk = game.save.raw_chunk(cx, cz).expect("Bravo's chunk is saved");
        assert!(
            readable(&format!("{chunk:?}")).contains("minecraft:gold_block"),
            "the block made in Bravo's region is in its saved chunk"
        );
        let stands: Vec<String> = game
            .save
            .load_entities(cx, cz)
            .iter()
            .map(|t| readable(&format!("{t:?}")))
            .filter(|t| t.contains("minecraft:armor_stand") && t.contains("walker"))
            .collect();
        assert_eq!(
            stands.len(),
            1,
            "one armor stand, neither lost nor doubled: {stands:?}"
        );
        let _alpha = join_bot(&mut game, port, "Alpha");
        let _bravo = join_bot(&mut game, port, "Bravo");
        until(&mut game, "the bots back in the world", 120, |g| {
            find(g, "Alpha").is_some() && find(g, "Bravo").is_some()
        });
        for (name, at) in [("Alpha", alpha_at), ("Bravo", bravo_at)] {
            let now = find(&mut game, name).unwrap().position;
            let off = (0..3).map(|i| (now[i] - at[i]).abs()).fold(0.0, f64::max);
            assert!(
                off < 1.5,
                "{name} came back where they stood: {at:?} then {now:?}"
            );
        }
    });
}

/// Ground the server's game keeps loaded (`/forceload`) that a region grows over: the entities of its chunk go to
/// the region once. Its chunk is on disk from an earlier save, so an unload that left them out had the region read
/// that save beside the ones the server handed over.
#[test]
#[ignore = "daily"]
fn entities_of_a_chunk_the_server_held_are_neither_doubled_nor_lost_when_a_region_claims_it() {
    on_server_stack(|| {
        let mut resources = None;
        let (mut game, bots, y) =
            regions_apart(&mut resources, "region-claims", &["Alpha", "Bravo"]);
        // Three sections past Bravo's view: nobody's ground, so the server's.
        let chunk = (312, 0);
        let (x, z, yi) = (chunk.0 * 16 + 5, 5, y.floor() as i32);
        let run = |game: &mut Game<'_>, line: String| {
            let made = game.native_run_command_with_output(&line);
            assert!(made.success, "{line}: {made:?}");
        };
        run(&mut game, format!("forceload add {x} {z}"));
        until(
            &mut game,
            "the forced chunk in the server's game",
            120,
            |g| g.world.chunks.contains_key(&chunk),
        );
        run(&mut game, format!("setblock {x} {yi} {z} minecraft:stone"));
        for line in [
            "armor_stand {x} {y1} {z} {NoGravity:1b,UUID:[I;25,9,62,1]}",
            "item {x} {y1} {z} {NoGravity:1b,Age:-32768,PickupDelay:32767,Item:{id:\"minecraft:diamond\",count:3},UUID:[I;25,9,62,2]}",
            "item_frame {x} {y} {z1} {block_pos:[I;{x},{y},{z1}],Facing:3b,Item:{id:\"minecraft:diamond\",count:1},UUID:[I;25,9,62,3]}",
        ] {
            let line = line
                .replace("{x}", &x.to_string())
                .replace("{y1}", &(yi + 1).to_string())
                .replace("{y}", &yi.to_string())
                .replace("{z1}", &(z + 1).to_string())
                .replace("{z}", &z.to_string());
            run(&mut game, format!("summon minecraft:{line}"));
        }
        game.save_game_with(false).expect("a save");
        game.save.flush().unwrap();
        assert_eq!(game.save.load_entities(chunk.0, chunk.1).len(), 3);
        // Placed since that save: only the unload can write it.
        run(
            &mut game,
            format!(
                "summon minecraft:armor_stand {x} {} {z} {{NoGravity:1b}}",
                yi + 3
            ),
        );
        let there = |w: &Game<'_>| {
            let here = |x: f64, z: f64| (x.floor() as i32 >> 4, z.floor() as i32 >> 4) == chunk;
            (
                w.armor_stands
                    .iter()
                    .filter(|s| here(s.position.x, s.position.z))
                    .count(),
                w.dropped
                    .iter()
                    .filter(|d| here(d.position.x, d.position.z))
                    .count(),
                w.item_frames.len(),
            )
        };
        assert_eq!(there(&game), (2, 1, 1));

        let start = Instant::now();
        let mut stepped = 0;
        until(&mut game, "Bravo's region holds the chunk", 120, |g| {
            while stepped < 160 && start.elapsed().as_millis() / 100 > stepped {
                stepped += 1;
                bots[1].step_to(4800.5 + stepped as f64, y, 5.5);
            }
            in_region(g, "Bravo", |w| w.world.chunks.contains_key(&chunk)) == Some(true)
        });
        ticks(&mut game, "the hand-over settles", 60);

        let bravos = in_region(&mut game, "Bravo", |w| there(w));
        assert_eq!(
            (there(&game), bravos),
            ((0, 0, 0), Some((2, 1, 1))),
            "stands, items and frames in the server's game and in Bravo's region"
        );
    });
}

/// The server's thread stands still for some seconds while a player walks, which it hands on to the player's region
/// only later, and is teleported by their region onto ground nobody owned: no answer comes for the ground the
/// region claims, so its chunks wait. The player neither falls nor is thrown out, and the chunks come once the
/// server goes on.
#[test]
#[ignore = "daily"]
fn a_player_on_claimed_ground_keeps_their_place_while_the_server_stands_still() {
    on_server_stack(|| {
        let mut resources = None;
        let (mut game, bots, y) =
            regions_apart(&mut resources, "region-stall", &["Alpha", "Bravo"]);
        let bravo = &bots[1];
        let lost = |b: &Bot| b.seen.lock().unwrap().left.clone();
        let place = |game: &mut Game<'_>| {
            in_region(game, "Bravo", |w| {
                let host = w.lan.as_ref().unwrap();
                let g = host.hub.guests.iter().find(|g| g.name == "Bravo").unwrap();
                let at = g.position;
                let chunk = (at[0].floor() as i32 >> 4, at[2].floor() as i32 >> 4);
                (at, chunk, w.world.chunks.contains_key(&chunk))
            })
            .expect("Bravo in their region")
        };
        until(&mut game, "Bravo can walk", 120, |g| {
            find(g, "Bravo").is_some_and(|b| b.moves) && place(g).2
        });
        let mut x = 4800.5;
        // Nothing here ticks the server; the regions tick on their own threads.
        for _ in 0..60 {
            x += 1.0;
            bravo.step_to(x, y, 5.5);
            std::thread::sleep(Duration::from_millis(50));
        }
        let (at, _, loaded) = place(&mut game);
        assert_eq!((at[1], loaded, lost(bravo)), (y, true, None));

        let far = 5600.5;
        let conn = guest_conn_in(&mut game, "Bravo");
        in_region(&mut game, "Bravo", |w| {
            w.teleport_to(Target::Guest(conn), [far, y, 5.5], None, true, false)
        });
        for _ in 0..30 {
            std::thread::sleep(Duration::from_millis(100));
            let (at, _, loaded) = place(&mut game);
            assert_eq!((at[1], lost(bravo)), (y, None));
            assert!(!loaded || at[0] < far - 1.0, "no answer, no chunk");
        }
        let stalled = place(&mut game);
        println!("teleported to {far}, 3 s later: {stalled:?}");

        until(&mut game, "Bravo on loaded ground", 120, |g| {
            find(g, "Bravo").is_some_and(|b| b.region.is_some()) && {
                let (at, _, loaded) = place(g);
                loaded && at == [far, y, 5.5]
            }
        });
        ticks(&mut game, "Bravo stays there", 40);
        assert_eq!((place(&mut game).0, lost(bravo)), ([far, y, 5.5], None));
    });
}

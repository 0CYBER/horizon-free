//! Commands that work on blocks, on what only the server keeps, and through functions, with players in separate
//! regions of two levels: each runs in the game that owns what it works on, and no region comes home for any.
use super::*;

/// The block at `(x, y, z)` of the game that holds the player `name` (their region's).
fn block_near(game: &mut Game<'_>, name: &str, at: [i32; 3]) -> Option<String> {
    in_region(game, name, |w| {
        w.world
            .chunks
            .contains_key(&(at[0] >> 4, at[2] >> 4))
            .then(|| {
                w.res
                    .facts()
                    .get(w.world.block(at[0], at[1], at[2]))
                    .name
                    .to_string()
            })
    })
    .flatten()
}

/// The block at `at` in the level `dim` of the server thread's game (the levels no region holds).
fn block_on_server(game: &mut Game<'_>, dim: Dim, at: [i32; 3]) -> Option<String> {
    let back = game.enter_command_level(dim);
    let block = game
        .world
        .chunks
        .contains_key(&(at[0] >> 4, at[2] >> 4))
        .then(|| {
            game.res
                .facts()
                .get(game.world.block(at[0], at[1], at[2]))
                .name
                .to_string()
        });
    if let Some(back) = back {
        game.enter_command_level(back);
    }
    block
}

/// The world's datapack with the functions the test runs.
fn write_pack(world: &std::path::Path) {
    let pack = world.join("datapacks/regions");
    std::fs::create_dir_all(pack.join("data/regions/function")).unwrap();
    std::fs::write(
        pack.join("pack.mcmeta"),
        r#"{"pack":{"description":"regions","pack_format":121}}"#,
    )
    .unwrap();
    // A trip to a player in another region, a block on that region's ground and a score, from one function.
    std::fs::write(
        pack.join("data/regions/function/trip.mcfunction"),
        "tp @s Bravo\nsetblock 4803 ~ 5 minecraft:emerald_block\nscoreboard players add @s pts 1\n",
    )
    .unwrap();
}

/// A tick function that, once `#go` is 1, places a block on Bravo's ground at the height `y`.
fn write_tick(world: &std::path::Path, y: i32) {
    let pack = world.join("datapacks/regions");
    std::fs::create_dir_all(pack.join("data/minecraft/tags/function")).unwrap();
    std::fs::write(
        pack.join("data/minecraft/tags/function/tick.json"),
        r#"{"values":["regions:tick"]}"#,
    )
    .unwrap();
    std::fs::write(
        pack.join("data/regions/function/tick.mcfunction"),
        format!(
            "execute if score #go pts matches 1 run setblock 4805 {y} 5 minecraft:redstone_block\n\
             execute if score #go pts matches 1 run scoreboard players set #go pts 0\n"
        ),
    )
    .unwrap();
}

/// Players in three regions of the Overworld and one in the End type commands on blocks in each other's regions
/// (`/setblock`, `/fill`, `/clone`, `execute in`), on what only the server's game keeps (the scoreboard,
/// storage), and run a function that teleports them to a player in another region, places a block there and adds
/// a score. Each runs in the game that owns its blocks, an area across two games is refused, the console's
/// commands go the same way, the scoreboard and storage commands change the region's copy of the global tick's; `@p` and `limit=`/`sort=` pick among every region's players, `execute store` adds up
/// every region's result, `execute if`/`unless` tests run where they read, and a tick function and a command
/// block reach another region's ground. No region comes home for any of them.
#[test]
#[ignore = "daily"]
fn commands_on_blocks_scores_and_functions_run_where_they_belong_with_no_landing() {
    crate::game::region_teleport_tests::on_server_stack(|| {
        let mut resources = None;
        let (mut game, port) = serve_by_regions(&mut resources, "region-block-commands", 2);
        game.fight.loaded = true;
        game.fight.killed = true;
        game.fight.previously_killed = true;
        write_pack(&game.world_root.clone());
        game.console_run_line("reload");
        assert!(
            game.fns.store.functions.contains_key("regions:trip"),
            "the test's function was loaded"
        );
        let bots: Vec<Bot> = ["Alpha", "Bravo", "Charlie", "Delta"]
            .into_iter()
            .map(|n| join_bot(&mut game, port, n))
            .collect();
        let [alpha, _bravo, charlie, delta] = &bots[..] else {
            unreachable!()
        };
        until(&mut game, "the bots in the world", 120, |g| {
            bots.iter()
                .all(|b| find(g, b.name).is_some() && b.position().is_some())
        });
        let y = find(&mut game, "Alpha").unwrap().position[1];
        let yi = y.floor() as i32;
        let hub = &mut game.lan.as_mut().unwrap().hub;
        for b in &bots {
            hub.ops.insert(offline_uuid(b.name), 4);
        }
        hub.refresh_permissions();
        let (bravo_at, charlie_at) = ([4800.5, y, 5.5], [-4800.5, y, 4800.5]);
        for (name, at) in [("Bravo", bravo_at), ("Charlie", charlie_at)] {
            let conn = guest_conn(&game, name);
            game.teleport_to(Target::Guest(conn), at, None, true, false);
        }
        let delta_end = [100.5, 70.0, 100.5];
        delta.command("execute in minecraft:the_end run tp @s 100.5 70 100.5");
        // Delta alone in the End stays on the server thread's game, which holds that level.
        until(
            &mut game,
            "three regions of the Overworld, Delta in the End",
            300,
            |g| {
                regions_of(g, Dim::Overworld) == 3
                    && bots[..3]
                        .iter()
                        .all(|b| find(g, b.name).is_some_and(|h| h.region.is_some()))
                    && find(g, "Delta").is_some_and(|d| {
                        d.dimension == Dim::End.id() && is(Some(d.position), delta_end)
                    })
            },
        );
        // Each region has the ground its player stands on.
        until(
            &mut game,
            "Bravo's and Charlie's ground in their regions",
            180,
            |g| {
                block_near(g, "Bravo", [4800, yi, 5]).is_some()
                    && block_near(g, "Charlie", [-4801, yi, 4800]).is_some()
            },
        );

        // A block on Bravo's ground, typed by Alpha at the spawn: Bravo's region places it.
        alpha.command(&format!("setblock 4801 {yi} 5 minecraft:gold_block"));
        until(&mut game, "the gold block in Bravo's region", 180, |g| {
            block_near(g, "Bravo", [4801, yi, 5]).as_deref() == Some("minecraft:gold_block")
                && told(alpha, "commands.setblock.success") >= 1
        });
        // An area in the chunk Charlie stands in: Charlie's region fills it, and Alpha is told how many blocks.
        alpha.command(&format!(
            "fill -4806 {yi} 4801 -4804 {yi} 4803 minecraft:stone"
        ));
        until(&mut game, "the stone in Charlie's region", 180, |g| {
            [[-4806, yi, 4801], [-4804, yi, 4803]]
                .iter()
                .all(|&at| block_near(g, "Charlie", at).as_deref() == Some("minecraft:stone"))
                && told(alpha, "commands.fill.success") >= 1
        });
        // A clone within Bravo's ground.
        alpha.command(&format!("clone 4801 {yi} 5 4801 {yi} 5 4801 {} 5", yi + 1));
        until(&mut game, "the gold block cloned", 180, |g| {
            block_near(g, "Bravo", [4801, yi + 1, 5]).as_deref() == Some("minecraft:gold_block")
        });
        // An area that Bravo's region and the ground beyond it share is refused: no one game holds all of it.
        let unloaded = told(alpha, "argument.pos.unloaded");
        alpha.command(&format!("fill 4802 {yi} 5 5400 {yi} 5 minecraft:stone"));
        until(&mut game, "the fill across two games refused", 180, |_| {
            told(alpha, "argument.pos.unloaded") > unloaded
        });
        assert_eq!(
            block_near(&mut game, "Bravo", [4802, yi, 5]).as_deref(),
            Some("minecraft:air"),
            "nothing of the refused fill was placed"
        );
        // In another level: `execute in` puts the block on Delta's ground in the End, which the server's game holds.
        alpha.command("execute in minecraft:the_end run setblock 101 71 101 minecraft:obsidian");
        until(&mut game, "the obsidian in the End", 180, |g| {
            block_on_server(g, Dim::End, [101, 71, 101]).as_deref() == Some("minecraft:obsidian")
        });
        // The console's block on Bravo's ground goes to Bravo's region too.
        game.console_run_line(&format!("setblock 4802 {yi} 6 minecraft:diamond_block"));
        until(
            &mut game,
            "the console's block in Bravo's region",
            180,
            |g| block_near(g, "Bravo", [4802, yi, 6]).as_deref() == Some("minecraft:diamond_block"),
        );

        // The scoreboard and storage are the global tick's: a region's player changes the region's copy, and the
        // change reaches the server's.
        alpha.command("scoreboard objectives add pts dummy");
        alpha.command("scoreboard players set Bravo pts 7");
        alpha.command("data modify storage regions:test v set value 3");
        until(
            &mut game,
            "the score and the storage on the server",
            180,
            |g| {
                g.score.board.score("Bravo", "pts").map(|s| s.value) == Some(7)
                    && g.run_command_quietly("execute if data storage regions:test {v:3}")
            },
        );

        // Picks among every region's players: `@p` from a place on Bravo's ground finds Bravo, the two furthest from
        // Alpha are Charlie and Bravo (Delta in the End is near the spawn's x and z).
        alpha.command("execute positioned 4800 ~ 5 run give @p minecraft:diamond 1");
        alpha.command("give @a[limit=2,sort=furthest] minecraft:apple 1");
        until(&mut game, "the picked players' items", 180, |g| {
            carried(g, "Bravo", "minecraft:diamond") == 1
                && carried(g, "Bravo", "minecraft:apple") == 1
                && carried(g, "Charlie", "minecraft:apple") == 1
        });
        for (name, item) in [
            ("Alpha", "minecraft:diamond"),
            ("Alpha", "minecraft:apple"),
            ("Charlie", "minecraft:diamond"),
        ] {
            assert_eq!(
                carried(&mut game, name, item),
                0,
                "{name} was not picked for {item}"
            );
        }
        // `execute store` adds up what every region did: four players, in three regions and the server's End.
        alpha.command("execute store result score #given pts run give @a minecraft:stick 1");
        until(&mut game, "the total stored on the server", 180, |g| {
            g.score.board.score("#given", "pts").map(|s| s.value) == Some(4)
        });
        // A test on another region's block, and one on the server's scores, run where they read; the command after
        // them goes on to the ground it names.
        alpha.command(&format!(
            "execute if block 4801 {yi} 5 minecraft:gold_block run setblock 4801 {} 5 minecraft:lapis_block",
            yi + 2
        ));
        alpha.command(&format!(
            "execute if score Bravo pts matches 7 run setblock 4804 {yi} 5 minecraft:iron_block"
        ));
        alpha.command(&format!(
            "execute unless score Bravo pts matches 7 run setblock 4804 {yi} 6 minecraft:iron_block"
        ));
        until(&mut game, "the tested blocks in Bravo's region", 180, |g| {
            block_near(g, "Bravo", [4801, yi + 2, 5]).as_deref() == Some("minecraft:lapis_block")
                && block_near(g, "Bravo", [4804, yi, 5]).as_deref() == Some("minecraft:iron_block")
        });
        assert_eq!(
            block_near(&mut game, "Bravo", [4804, yi, 6]).as_deref(),
            Some("minecraft:air"),
            "the failed test ran nothing"
        );
        // A tick function (the server thread's) and a command block on Alpha's ground place blocks on Bravo's.
        write_tick(&game.world_root.clone(), yi);
        game.console_run_line("reload");
        alpha.command("scoreboard players set #go pts 1");
        game.console_run_line(&format!(
            "setblock 2 {yi} 2 minecraft:command_block{{auto:1b,Command:\"setblock 4806 {yi} 5 minecraft:copper_block\"}}"
        ));
        until(
            &mut game,
            "the tick function's and the command block's blocks",
            180,
            |g| {
                block_near(g, "Bravo", [4805, yi, 5]).as_deref() == Some("minecraft:redstone_block")
                    && block_near(g, "Bravo", [4806, yi, 5]).as_deref()
                        == Some("minecraft:copper_block")
            },
        );

        // A function typed in Alpha's region: its teleport finds Bravo in another region, its block goes to Bravo's
        // ground and its score to the server's scoreboard.
        alpha.command("function regions:trip");
        until(
            &mut game,
            "the function's trip, block and score",
            240,
            |g| {
                let (a, b) = (find(g, "Alpha"), find(g, "Bravo"));
                a.zip(b)
                    .is_some_and(|(a, b)| is(Some(a.position), bravo_at) && a.region == b.region)
                    && block_near(g, "Bravo", [4803, yi, 5]).as_deref()
                        == Some("minecraft:emerald_block")
                    && g.score.board.score("Alpha", "pts").map(|s| s.value) == Some(1)
            },
        );

        // `@a` as a score holder counts the players of every region and level.
        alpha.command("scoreboard players add @a pts 5");
        until(&mut game, "every player's score", 180, |g| {
            [("Alpha", 6), ("Bravo", 12), ("Charlie", 5), ("Delta", 5)]
                .iter()
                .all(|&(n, v)| g.score.board.score(n, "pts").map(|s| s.value) == Some(v))
        });

        // `/kick` of a player in another region.
        alpha.command("kick Charlie");
        until(&mut game, "Charlie kicked", 180, |_| {
            charlie.seen.lock().unwrap().left.is_some()
        });
    });
}

/// Runs `line` on the console and waits for what it is told, once every game it reached has answered. Empty when
/// it reached no other game.
fn console_told(game: &mut Game<'_>, line: &str) -> String {
    let (tx, rx) = std::sync::mpsc::channel();
    game.console_run_line(line);
    if !game.hold_console_scatter(Vec::new(), Some(tx)) {
        return String::new();
    }
    let mut told = String::new();
    until(game, &format!("the console told of `{line}`"), 120, |_| {
        rx.try_recv().map(|s| told = s).is_ok()
    });
    told
}

/// How many entities of every region and level the console's `execute if entity` finds for `selector`.
fn console_count(game: &mut Game<'_>, selector: &str) -> Option<i32> {
    console_told(
        game,
        &format!("execute store result score #count pts if entity {selector}"),
    );
    game.score.board.score("#count", "pts").map(|s| s.value)
}

/// Two villagers, one near Alpha at the spawn and one on Bravo's ground in another region, and the commands that
/// pick among every region's entities and players at once: the console's `execute if entity` counts both, its
/// `data get entity @e[…,limit=1]` reads the far one; Alpha's `@n`, `sort=furthest`, and picks of players by
/// `tag=`, `scores=` and `team=` find what Bravo's region holds; `execute if score` reads a holder a region holds.
/// No region comes home for any of them.
#[test]
#[ignore = "daily"]
fn selectors_that_pick_a_few_or_filter_find_entities_and_players_in_every_region_with_no_landing() {
    crate::game::region_teleport_tests::on_server_stack(|| {
        let mut resources = None;
        let (mut game, port) = serve_by_regions(&mut resources, "region-selector-picks", 2);
        let bots: Vec<Bot> = ["Alpha", "Bravo"]
            .into_iter()
            .map(|n| join_bot(&mut game, port, n))
            .collect();
        let alpha = &bots[0];
        until(&mut game, "the bots in the world", 120, |g| {
            bots.iter()
                .all(|b| find(g, b.name).is_some() && b.position().is_some())
        });
        let y = find(&mut game, "Alpha").unwrap().position[1];
        let yi = y.floor() as i32;
        let hub = &mut game.lan.as_mut().unwrap().hub;
        for b in &bots {
            hub.ops.insert(offline_uuid(b.name), 4);
        }
        hub.refresh_permissions();
        let bravo_at = [4800.5, y, 5.5];
        let conn = guest_conn(&game, "Bravo");
        game.teleport_to(Target::Guest(conn), bravo_at, None, true, false);
        until(&mut game, "Alpha and Bravo in two regions", 300, |g| {
            regions_of(g, Dim::Overworld) == 2
                && bots
                    .iter()
                    .all(|b| find(g, b.name).is_some_and(|h| h.region.is_some()))
        });
        until(&mut game, "Bravo's ground in their region", 180, |g| {
            block_near(g, "Bravo", [4803, yi, 5]).is_some()
        });

        game.console_run_line("scoreboard objectives add pts dummy");
        game.console_run_line(&format!(
            "summon minecraft:villager 3 {yi} 3 {{Tags:[\"near\"],NoAI:1b}}"
        ));
        game.console_run_line(&format!(
            "summon minecraft:villager 4803 {yi} 5 {{Tags:[\"far\"],NoAI:1b}}"
        ));
        until(&mut game, "the far villager in Bravo's region", 180, |g| {
            in_region(g, "Bravo", |w| {
                w.mobs
                    .iter()
                    .any(|m| w.target_type(Target::Mob(m.id)) == "minecraft:villager")
            })
            .unwrap_or(false)
        });
        // The console's tests and reads find the villager Bravo's region holds.
        assert_eq!(
            console_count(&mut game, "@e[type=minecraft:villager]"),
            Some(2),
            "`execute if entity` counts the villagers of every region"
        );
        let told = console_told(
            &mut game,
            "data get entity @e[type=minecraft:villager,tag=far,limit=1] Tags",
        );
        assert!(
            told.contains("far"),
            "the far villager's tags were read: {told}"
        );

        // Alpha's picks among every region's entities: the nearest villager tagged `far`, and the furthest one.
        alpha.command("tag @n[type=minecraft:villager,tag=far] add nearest_far");
        alpha.command("tag @e[type=minecraft:villager,sort=furthest,limit=1] add furthest");
        until(&mut game, "the far villager tagged twice", 180, |g| {
            console_count(g, "@e[tag=far,tag=nearest_far,tag=furthest]") == Some(1)
        });
        assert_eq!(
            console_count(&mut game, "@e[tag=near,tag=furthest]"),
            Some(0),
            "the near villager is not the furthest"
        );

        // Picks of players by what only their region knows: a tag, a score and a team.
        game.console_run_line("tag Bravo add picked");
        game.console_run_line("scoreboard players set Bravo pts 3");
        game.console_run_line("team add blue");
        game.console_run_line("team join blue Bravo");
        alpha.command("give @p[tag=picked] minecraft:diamond 1");
        alpha.command("give @r[scores={pts=3}] minecraft:emerald 1");
        alpha.command("give @a[team=blue,limit=1] minecraft:gold_ingot 1");
        until(&mut game, "Bravo's picked items", 180, |g| {
            [
                "minecraft:diamond",
                "minecraft:emerald",
                "minecraft:gold_ingot",
            ]
            .iter()
            .all(|item| carried(g, "Bravo", item) == 1)
        });
        for item in [
            "minecraft:diamond",
            "minecraft:emerald",
            "minecraft:gold_ingot",
        ] {
            assert_eq!(
                carried(&mut game, "Alpha", item),
                0,
                "Alpha was not picked for {item}"
            );
        }

        // `execute if score` on a holder Bravo's region holds.
        console_told(
            &mut game,
            "execute if score @p[tag=picked] pts matches 3 run scoreboard players set #scored pts 1",
        );
        assert_eq!(
            game.score.board.score("#scored", "pts").map(|s| s.value),
            Some(1),
            "the test read Bravo's score"
        );
    });
}

/// The console's stop with players in two regions: no region comes home. Each region's players are sent away and
/// saved there, and its ground is written: after a restart the block placed on Bravo's ground is in its saved chunk
/// and Bravo is back where they stood.
#[test]
#[ignore = "daily"]
fn the_consoles_stop_brings_no_region_home_and_each_region_saves_its_players_and_ground() {
    crate::game::region_teleport_tests::on_server_stack(|| {
        let folder = "region-stop";
        let mut resources = None;
        let (mut game, port) = serve_by_regions(&mut resources, folder, 2);
        let bots: Vec<Bot> = ["Alpha", "Bravo"]
            .into_iter()
            .map(|n| join_bot(&mut game, port, n))
            .collect();
        until(&mut game, "the bots in the world", 120, |g| {
            bots.iter()
                .all(|b| find(g, b.name).is_some() && b.position().is_some())
        });
        let y = find(&mut game, "Alpha").unwrap().position[1];
        let yi = y.floor() as i32;
        let conn = guest_conn(&game, "Bravo");
        game.teleport_to(Target::Guest(conn), [4800.5, y, 5.5], None, true, false);
        until(&mut game, "Alpha and Bravo in two regions", 300, |g| {
            regions_of(g, Dim::Overworld) == 2
                && bots
                    .iter()
                    .all(|b| find(g, b.name).is_some_and(|h| h.region.is_some()))
        });
        until(&mut game, "Bravo's ground in their region", 180, |g| {
            block_near(g, "Bravo", [4803, yi, 5]).is_some()
        });
        // Sent again now and then: a region splitting or merging as it arrives may not run it.
        let mut checks = 0;
        until(&mut game, "the gold block in Bravo's region", 180, |g| {
            let placed =
                block_near(g, "Bravo", [4803, yi, 5]).as_deref() == Some("minecraft:gold_block");
            if !placed && checks % 40 == 0 {
                g.console_run_line(&format!("setblock 4803 {yi} 5 minecraft:gold_block"));
            }
            checks += 1;
            placed
        });
        let bravo_at = find(&mut game, "Bravo").unwrap().position;

        game.stop_dedicated(false).expect("the stop's save");
        assert_eq!(
            regions_of(&game, Dim::Overworld),
            2,
            "no region came home for the stop"
        );
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while bots.iter().any(|b| b.seen.lock().unwrap().left.is_none())
            && std::time::Instant::now() < deadline
        {
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        for b in &bots {
            assert!(
                b.seen.lock().unwrap().left.is_some(),
                "{} was sent away",
                b.name
            );
        }
        drop(game);
        drop(bots);

        let root = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
        let home = std::path::PathBuf::from(std::env::var_os("HORIZON_HOME").unwrap()).join(folder);
        let mut resources = None;
        let mut game = open_flat_with(&mut resources, &root, &home, false);
        let port = serve(&mut game);
        let chunk = game
            .save
            .raw_chunk(4803 >> 4, 0)
            .expect("Bravo's chunk is saved");
        assert!(
            readable(&format!("{chunk:?}")).contains("minecraft:gold_block"),
            "the block placed in Bravo's region is in its saved chunk"
        );
        let _bravo = join_bot(&mut game, port, "Bravo");
        until(&mut game, "Bravo back in the world", 120, |g| {
            find(g, "Bravo").is_some()
        });
        let now = find(&mut game, "Bravo").unwrap().position;
        let off = (0..3)
            .map(|i| (now[i] - bravo_at[i]).abs())
            .fold(0.0, f64::max);
        assert!(
            off < 1.5,
            "Bravo came back where they stood: {bravo_at:?} then {now:?}"
        );
    });
}

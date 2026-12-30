/// A redstone line from x -10 to a lamp at x 5, over the section border at x 0 in Alpha's ticking ground
/// (`regions`: Alpha in a region, Bravo far away; without, the level whole): the lamp's state once powered, then
/// the line's states once the power went.
fn a_redstone_line_over_a_border(regions: bool) -> (String, Vec<String>) {
    let mut resources = None;
    let folder = if regions {
        "region-redstone"
    } else {
        "level-redstone"
    };
    let (mut game, bots) = alpha_in_a_region(&mut resources, folder, regions);
    let at = find(&mut game, "Alpha").unwrap().position;
    let (y, z) = (at[1].floor() as i32, at[2].floor() as i32 + 2);
    let (from, lamp) = (-10, 5);
    bots[0].command(&format!(
        "fill {from} {} {z} {lamp} {} {z} minecraft:stone",
        y - 1,
        y - 1
    ));
    bots[0].command(&format!(
        "fill {} {y} {z} {} {y} {z} minecraft:redstone_wire",
        from + 1,
        lamp - 1
    ));
    bots[0].command(&format!("setblock {lamp} {y} {z} minecraft:redstone_lamp"));
    ticks(&mut game, "the line built", 20);
    bots[0].command(&format!("setblock {from} {y} {z} minecraft:redstone_block"));
    // The lamp lights when the region's own clock has run the power over the border, not after a fixed count of
    // server ticks.
    let waited = Instant::now();
    until(&mut game, "the lamp lit", 60, |g| {
        block_at_alpha(g, [lamp, y, z]).ends_with(" true")
    });
    eprintln!(
        "redstone border (regions {regions}): lamp lit after {:?}",
        waited.elapsed()
    );
    let lit = block_at_alpha(&mut game, [lamp, y, z]);
    // The power goes: the wire's updates run back over the border at once, the lamp turns off by a block tick.
    bots[0].command(&format!("setblock {from} {y} {z} minecraft:air"));
    let waited = Instant::now();
    until(&mut game, "the lamp off", 60, |g| {
        block_at_alpha(g, [lamp, y, z]).ends_with(" false")
    });
    eprintln!(
        "redstone border (regions {regions}): lamp off after {:?}",
        waited.elapsed()
    );
    let states = (from..=lamp)
        .map(|x| block_at_alpha(&mut game, [x, y, z]))
        .collect();
    (lit, states)
}

/// Block updates at a border: a redstone line powered over a section border in a region lights its lamp and,
/// once its power goes, leaves the states it leaves with regions off (the lamp off again, by its block tick).
#[test]
#[ignore = "daily"]
fn a_redstone_line_over_a_regions_border_ends_as_with_regions_off() {
    on_server_stack(|| {
        let on = a_redstone_line_over_a_border(true);
        let off = a_redstone_line_over_a_border(false);
        assert!(
            on.0.ends_with(" true"),
            "the powered line lit the lamp: {}",
            on.0
        );
        assert_eq!(on, off);
        assert!(
            off.1.last().unwrap().ends_with(" false"),
            "the lamp went off: {:?}",
            off.1
        );
    });
}

/// A big explosion at a section border (a block of primed TNT across x 64): the light of every chunk is the
/// light its blocks give, as with regions off (`regions`: Alpha in a region, Bravo far away).
fn a_big_explosion_converges(regions: bool) {
    let mut resources = None;
    let folder = if regions {
        "region-explosion"
    } else {
        "level-explosion"
    };
    let (mut game, bots) = alpha_in_a_region(&mut resources, folder, regions);
    let at = find(&mut game, "Alpha").unwrap().position;
    let (y, z) = (at[1].floor() as i32, at[2].floor() as i32);
    bots[0].command(&format!(
        "fill 56 {} {} 63 {} {} minecraft:tnt",
        y - 4,
        z - 4,
        y - 1,
        z + 4
    ));
    bots[0].command(&format!("setblock 60 {y} {z} minecraft:redstone_block"));
    let mut n = 0;
    until(&mut game, "the blast and its light settled", 300, |_| {
        n += 1;
        n > 600
    });
    let tables = game.pack.context.light.clone();
    let compared = if regions {
        in_region(&mut game, "Alpha", |w| {
            assert!(w.world.light_edits.is_empty() && w.world.dirty_light.is_empty());
            light_matches_blocks(&w.world, &tables)
        })
        .expect("Alpha in a region")
    } else {
        light_matches_blocks(&game.world, &tables)
    };
    let compared = compared.unwrap_or_else(|e| panic!("regions {regions}: {e}"));
    assert!(compared > 20, "chunks compared: {compared}");
}

#[test]
#[ignore = "daily"]
fn a_big_explosion_at_a_regions_border_converges_to_the_light_of_its_blocks() {
    on_server_stack(|| {
        a_big_explosion_converges(true);
    });
}

#[test]
#[ignore = "daily"]
fn a_big_explosion_in_a_whole_level_converges_to_the_light_of_its_blocks() {
    on_server_stack(|| {
        a_big_explosion_converges(false);
    });
}

/// What the region test's mod heard, from whichever thread called it.
#[derive(Default)]
struct ModHeard {
    /// Set by the test: the next tick's end does the mod's work once.
    go: bool,
    done: bool,
    /// `server_players` on the global tick: each player's name, position and health.
    listed: Vec<(String, [f64; 3], f32)>,
    /// Whether the mod's command ran.
    ran: bool,
    /// The tasks that fired: their token and whether a region's thread ran them.
    tasks: Vec<(u64, bool)>,
    /// `level_tick_post` calls on a region's thread.
    region_posts: u32,
    /// The Input and Sneak events: the player, and whether a region's thread told them.
    inputs: Vec<(String, bool)>,
    sneaks: Vec<(String, bool, bool)>,
}

fn on_region_thread() -> bool {
    std::thread::current()
        .name()
        .is_some_and(|n| n.starts_with("Region worker"))
}

/// The mod: on the global tick it reads, renames, hides and tells players other regions hold, schedules a task of
/// each kind and runs a command; it notes where its tasks, its level hooks and its players' input ran.
struct RegionProbe(Arc<Mutex<ModHeard>>);
#[mod_api::__subscriptions]
impl mod_api::Hooks for RegionProbe {
    fn server_tick(
        &self,
        host: &mut dyn mod_api::ServerHost,
        event: &mut mod_api::ServerTickEvent<'_>,
    ) {
        if !matches!(event.phase, mod_api::ServerTickPhase::ServerTickEnd { .. }) {
            return;
        }
        {
            let mut heard = self.0.lock().unwrap();
            if !heard.go || heard.done {
                return;
            }
            heard.done = true;
        }
        let mut listed = Vec::new();
        let players = host.players().server_players();
        for p in players {
            let h: &dyn mod_api::ServerHost = &*host;
            let name = p.name(h).unwrap_or_default();
            let position = p.entity().position(h).unwrap_or_default();
            let health = h
                .living(p.entity())
                .and_then(|l| l.health(h))
                .unwrap_or(-1.0);
            listed.push((name, position, health));
        }
        let (delta, bravo) = (
            host.player(offline_uuid("Delta")).unwrap(),
            host.player(offline_uuid("Bravo")).unwrap(),
        );
        assert!(delta.set_nickname(host, Some("Wanderer")));
        assert!(bravo.hide(host, Some(5)));
        assert_eq!(
            delta.tell(host, mod_api::Text::literal("from the global tick")),
            Ok(true)
        );
        assert!(
            host.schedule_entity_task(delta.entity(), 1, 1)
                .unwrap()
                .is_some()
        );
        let level = bravo.level(&*host).unwrap();
        let at = bravo.entity().position(&*host).unwrap();
        let chunk = mod_api::ChunkRef::new(
            level,
            [(at[0].floor() as i32) >> 4, (at[2].floor() as i32) >> 4],
        );
        host.schedule_chunk_task(chunk, 1, 2).unwrap();
        host.schedule_task(1, 3).unwrap();
        let ran = host
            .commands()
            .run_command("effect give Delta minecraft:glowing 60");
        let mut heard = self.0.lock().unwrap();
        heard.listed = listed;
        heard.ran = ran;
    }

    fn scheduled_task(
        &self,
        host: &mut dyn mod_api::ServerHost,
        event: &mut mod_api::ScheduledTaskEvent<'_>,
    ) {
        if event.owner != "regionprobe" {
            return;
        }
        if event.token == 1 {
            // Only the game that holds Delta changes them. A spectator takes no damage where they stand.
            let delta = host.player(offline_uuid("Delta")).unwrap();
            assert!(delta.set_game_mode(host, mod_api::GameMode::Spectator));
        }
        self.0
            .lock()
            .unwrap()
            .tasks
            .push((event.token, on_region_thread()));
    }

    fn level_tick_post(&self, _: mod_api::HostSide, _: &mut mod_api::LevelTickPostEvent) {
        if on_region_thread() {
            self.0.lock().unwrap().region_posts += 1;
        }
    }

    fn player_input(
        &self,
        _: &mut dyn mod_api::ServerHost,
        event: &mut mod_api::PlayerInputEvent<'_>,
    ) {
        self.0
            .lock()
            .unwrap()
            .inputs
            .push((event.name.to_owned(), on_region_thread()));
    }

    fn player_toggle_sneak(
        &self,
        _: &mut dyn mod_api::ServerHost,
        event: &mut mod_api::PlayerToggleSneakEvent<'_>,
    ) {
        self.0.lock().unwrap().sneaks.push((
            event.name.to_owned(),
            event.sneaking,
            on_region_thread(),
        ));
    }
}

/// A native mod with players in three regions of a level: on the global tick it lists every player with their
/// place and health, renames one and hides another in every region's Tab list, tells a player of another region a
/// line, and runs a command on one; its entity task runs in the region of its player, its chunk task in the region
/// of the chunk and its global task on the server's thread; `level_tick_post` and a player's Input and Sneak
/// events run on their region's thread. No region comes home for any of it.
#[test]
#[ignore = "daily"]
fn a_native_mod_reaches_players_in_every_region_and_its_tasks_run_where_their_place_is_with_no_landing()
 {
    on_server_stack(|| {
        let heard = Arc::new(Mutex::new(ModHeard::default()));
        let mods: mod_api::Mods = vec![mod_api::ModEntry::new(
            "regionprobe",
            Box::new(RegionProbe(Arc::clone(&heard))),
        )]
        .into();
        crate::game::api_values::install_parts(&mods).unwrap();
        // The effects' keys, as loading the content does: a mod is told of each one that ends.
        mod_api::__private::resolve_effects(
            horizon_client_core::potions::all_effects()
                .map(|def| horizon_client_core::potions::namespaced(def.id)),
            |id| horizon_client_core::potions::effect(id).map(|def| def.index),
        )
        .unwrap();
        mod_platform::testing::with_mods(mods, || {
            let mut resources = None;
            let (mut game, port) = serve_by_regions(&mut resources, "region-native-mods", 2);
            game.lan.as_mut().unwrap().hub.mods_loaded = true;
            // The world the mods see opens, as a dedicated server's does after its levels load.
            game.native_lifecycle_open_started();
            game.native_lifecycle_world_ready();
            let (alpha, bravo, delta) = (
                join_bot(&mut game, port, "Alpha"),
                join_bot(&mut game, port, "Bravo"),
                join_bot(&mut game, port, "Delta"),
            );
            until(&mut game, "the bots in the world", 120, |g| {
                [&alpha, &bravo, &delta]
                    .iter()
                    .all(|b| find(g, b.name).is_some() && b.position().is_some())
            });
            let y = find(&mut game, "Alpha").unwrap().position[1];
            let west = [-4800.5, y, 4800.5];
            for (name, at) in [("Bravo", [4800.5, y, 5.5]), ("Delta", west)] {
                let conn = guest_conn(&game, name);
                game.teleport_to(Target::Guest(conn), at, None, true, false);
            }
            until(&mut game, "three regions", 240, |g| {
                regions_of(g, Dim::Overworld) == 3
                    && ["Alpha", "Bravo", "Delta"]
                        .iter()
                        .all(|n| find(g, n).is_some_and(|h| h.region.is_some()))
            });
            // Delta's client loaded (their far terrain may still be on its way: before it, a player's moves and input
            // count for nothing, as in vanilla), and they step on in their own region: the global tick reads where they
            // are now, not where they were handed over.
            delta.send(S::PlayerLoaded(Empty));
            let west = [west[0] + 2.0, y, west[2]];
            until(&mut game, "Delta's step in their region", 60, |g| {
                // Again until it counts: a step before their client took the teleport is ignored.
                delta.step_to(west[0], west[1], west[2]);
                find(g, "Delta").is_some_and(|h| is(Some(h.position), west))
            });

            heard.lock().unwrap().go = true;
            let (delta_uuid, bravo_uuid) = (offline_uuid("Delta"), offline_uuid("Bravo"));
            until(&mut game, "the mod's work and its tasks", 240, |_| {
                let h = heard.lock().unwrap();
                h.done && [1, 2, 3].iter().all(|t| h.tasks.iter().any(|x| x.0 == *t))
            });
            {
                let h = heard.lock().unwrap();
                let names: Vec<&str> = h.listed.iter().map(|l| l.0.as_str()).collect();
                for name in ["Alpha", "Bravo", "Delta"] {
                    assert!(
                        names.contains(&name),
                        "{name} listed on the global tick: {names:?}"
                    );
                }
                let (_, at, health) = h.listed.iter().find(|l| l.0 == "Delta").unwrap();
                assert!(
                    is(Some(*at), west),
                    "Delta's place read from another region: {at:?}"
                );
                assert!(*health > 0.0, "Delta's health read from another region");
                assert!(h.ran, "the mod's command ran");
                // Each ran on its own thread: in no order between them.
                let mut tasks = h.tasks.clone();
                tasks.sort();
                assert_eq!(
                    tasks,
                    [(1, true), (2, true), (3, false)],
                    "the entity's and the chunk's tasks ran on regions' threads, the global one on the server's"
                );
            }
            // The entity task changed Delta in their own region, and the command reached them there.
            until(&mut game, "Delta changed in their region", 60, |g| {
                in_region(g, "Delta", |w| {
                    w.lan
                        .as_ref()
                        .unwrap()
                        .hub
                        .guests
                        .iter()
                        .any(|p| p.name == "Delta" && p.game_mode == 3 && has_effect(p, "glowing"))
                })
                .unwrap_or(false)
            });
            // The nickname and the hide reach the Tab lists of the other regions' players, the line its player.
            until(
                &mut game,
                "the names, the hide and the line delivered",
                120,
                |_| {
                    let renamed = |b: &Bot| {
                        b.seen
                            .lock()
                            .unwrap()
                            .display_names
                            .iter()
                            .any(|(u, n)| *u == delta_uuid && n.contains("Wanderer"))
                    };
                    renamed(&alpha)
                        && renamed(&bravo)
                        && [&alpha, &delta]
                            .iter()
                            .all(|b| b.seen.lock().unwrap().tab_removed.contains(&bravo_uuid))
                        && delta
                            .seen
                            .lock()
                            .unwrap()
                            .chat
                            .iter()
                            .any(|l| l.contains("from the global tick"))
                },
            );
            // Delta sneaks: their region tells the mod of the input and the sneak.
            delta.send(S::PlayerInput(play::PlayerInput { flags: 0x20 }));
            until(&mut game, "Delta's input and sneak heard", 60, |_| {
                let h = heard.lock().unwrap();
                h.sneaks
                    .iter()
                    .any(|s| *s == ("Delta".to_owned(), true, true))
                    && h.inputs.iter().any(|i| *i == ("Delta".to_owned(), true))
            });
            assert!(
                heard.lock().unwrap().region_posts > 0,
                "level_tick_post ran in the regions"
            );
            for b in [&alpha, &bravo, &delta] {
                let seen = b.seen.lock().unwrap();
                assert!(seen.left.is_none(), "{} was kicked", b.name);
                assert_eq!(seen.deaths, 0, "{} died", b.name);
            }
        });
    });
}

/// Dying in a non-Overworld resident region with no bed and respawning into a newly created Overworld region
/// at world spawn must leave movement unlocked so walking away updates the server-side position and digging
/// blocks does not trip reach checks.
#[test]
#[ignore = "daily"]
fn respawning_from_another_region_into_a_new_overworld_region_updates_position_and_allows_digging()
{
    on_server_stack(|| {
        let mut resources = None;
        let (mut game, bots) = alpha_in_a_region(&mut resources, "region-respawn-freeze", true);
        let alpha = &bots[0];
        let bravo = &bots[1];
        // Move Alpha into the End far from spawn (with no bed) and keep Bravo in a distant Overworld region
        // so Overworld stays split and world spawn (0, 0) has no owning region yet.
        alpha.command("setworldspawn 0 64 0");
        ticks(&mut game, "world spawn set", 10);
        alpha.command("execute in minecraft:the_end run tp @s 3254.5 118.0 -2090.5");
        until(&mut game, "Alpha in the End", 240, |g| {
            find(g, "Alpha").is_some_and(|h| h.dimension == Dim::End.id() && h.moves)
        });
        let deaths = alpha.seen.lock().unwrap().deaths;
        let respawns = alpha.seen.lock().unwrap().respawns;
        alpha.command("kill @s");
        until(&mut game, "Alpha died in the End", 120, |_| {
            alpha.seen.lock().unwrap().deaths > deaths
        });
        alpha.respawn();
        until(
            &mut game,
            "Alpha respawned in a new Overworld region ready to move",
            240,
            |g| {
                alpha.seen.lock().unwrap().respawns > respawns
                    && find(g, "Alpha").is_some_and(|h| {
                        h.dimension == Dim::Overworld.id() && h.region.is_some() && h.moves
                    })
            },
        );
        // Enable flight so step_to can walk 20 blocks smoothly across any terrain without colliding.
        alpha.command("gamemode creative @s");
        ticks(&mut game, "creative mode applied", 10);
        let start = find(&mut game, "Alpha").unwrap().position;
        let target_x = start[0] - 20.0;
        let target_y = start[1] + 5.0;
        let target_z = start[2] - 15.0;
        for step in 1..=40 {
            let t = f64::from(step) / 40.0;
            alpha.step_to(
                start[0] + (target_x - start[0]) * t,
                start[1] + (target_y - start[1]) * t,
                start[2] + (target_z - start[2]) * t,
            );
            ticks(&mut game, "walk step", 1);
        }
        until(
            &mut game,
            "Alpha's server position moved away from spawn",
            60,
            |g| find(g, "Alpha").is_some_and(|h| (h.position[0] - target_x).abs() < 2.0),
        );
        let after = find(&mut game, "Alpha").unwrap().position;
        assert!(
            (after[0] - start[0]).hypot(after[2] - start[2]) > 15.0,
            "server position stayed frozen at {start:?} (after: {after:?})"
        );
        // Dig a block next to the new position: must not trip reach anticheat or kick.
        let dig_pos = [
            after[0].floor() as i32,
            (after[1] - 1.0).floor() as i32,
            after[2].floor() as i32,
        ];
        alpha.send(S::PlayerAction(play::PlayerAction {
            action: 0,
            pos: dig_pos,
            direction: 1,
            sequence: 1,
        }));
        ticks(&mut game, "dig processed", 10);
        for b in [alpha, bravo] {
            assert!(
                b.seen.lock().unwrap().left.is_none(),
                "{} was kicked after respawn + walk + dig",
                b.name
            );
        }
    });
}

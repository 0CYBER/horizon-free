/// The cell of the region that holds the player `name` (its game home a moment, then left for the next turn).
fn cell_of(game: &mut Game<'_>, name: &str) -> Arc<super::region_cell::RegionCell> {
    let uid = region_of_player(game, name).expect("the player is in a region");
    game.regions
        .resident
        .values()
        .flat_map(|s| s.games.iter())
        .find(|s| s.uid == uid)
        .map(|s| Arc::clone(&s.cell))
        .expect("the region's slot")
}

fn move_apart(game: &mut Game<'_>, names: &[&str], y: f64) {
    // All moved before the next tick: the level is split once, with each player in place.
    for (k, name) in names.iter().enumerate().skip(1) {
        let conn = guest_conn(game, name);
        game.teleport_to(
            Target::Guest(conn),
            [4800.5 * k as f64, y, 5.5],
            None,
            true,
            false,
        );
    }
    until(game, "a region for each player", 240, |g| {
        regions_of(g, Dim::Overworld) == names.len()
            && names.iter().all(|n| region_of_player(g, n).is_some())
    });
}

/// A level served by regions, with the players `names` joined: the first at the world spawn, each other one 4800
/// blocks further along x, each in a region of their own. The game, the bots and the players' y.
fn regions_apart<'a>(
    resources: &'a mut Option<Arc<Resources>>,
    folder: &str,
    names: &[&'static str],
) -> (Game<'a>, Vec<Bot>, f64) {
    let (mut game, port) = serve_by_regions(resources, folder, 2);
    let bots = join_bots(&mut game, port, names);
    wait_for_bots(&mut game, &bots);
    let y = find(&mut game, names[0]).unwrap().position[1];
    move_apart(&mut game, names, y);
    (game, bots, y)
}

/// The hold `/setblock` puts on the chunk it edits (`TicketType.UNKNOWN`) times out in a region too: kept, the chunk
/// stayed loaded for as long as the region ran.
#[test]
#[ignore = "daily"]
fn a_chunk_a_command_edits_in_a_region_is_held_for_a_moment_only() {
    on_server_stack(|| {
        let mut resources = None;
        let (mut game, _bots, y) =
            regions_apart(&mut resources, "region-edit-hold", &["Alpha", "Bravo"]);
        let chunk = (4803 >> 4, 0);
        until(&mut game, "the chunk in Bravo's region", 120, |g| {
            in_region(g, "Bravo", |w| w.world.chunks.contains_key(&chunk)) == Some(true)
        });
        let line = format!("setblock 4803 {} 5 minecraft:gold_block", y.floor());
        let held = in_region(&mut game, "Bravo", |w| {
            assert!(w.native_run_command(&line));
            w.streaming.has_unknown_ticket(chunk)
        });
        assert_eq!(held, Some(true), "the command holds its chunk");
        until(&mut game, "the hold's end", 60, |g| {
            in_region(g, "Bravo", |w| w.streaming.has_unknown_ticket(chunk)) == Some(false)
        });
    });
}

/// A portal's hold on a chunk at the edge of a region that nobody is in any more, its neighbours another's or nobody's
/// ground: it runs out all the same, and the region ends. Waiting for the neighbours, it kept both for good.
#[test]
#[ignore = "daily"]
fn a_portals_hold_at_the_edge_of_an_empty_region_runs_out_and_the_region_ends() {
    on_server_stack(|| {
        let mut resources = None;
        let (mut game, _bots, y) =
            regions_apart(&mut resources, "region-portal-edge", &["Alpha", "Bravo"]);
        let bravo = region_of_player(&mut game, "Bravo").unwrap();
        in_region(&mut game, "Bravo", |w| {
            let shift = super::regions::SECTION_SHIFT;
            let &(x, z) = w.regions.area.keys().max().unwrap();
            let edge = ((x << shift) + (1 << shift) - 1, z << shift);
            let map = &w.regions.link.as_ref().unwrap().shared.map;
            assert!(map.owner_of_chunk(edge).is_some_and(|o| o.id == bravo));
            assert!(map.owner_of_chunk((edge.0 + 1, edge.1)).is_none());
            w.tickets.add_portal(edge);
            let to = super::region_tasks::Arrival {
                dim: Dim::Overworld,
                position: [8.5, y, 5.5],
                rotation: None,
                keep_motion: false,
            };
            w.teleport_player_task(offline_uuid("Bravo"), to);
        })
        .expect("Bravo's region");
        until(&mut game, "the end of the region Bravo left", 90, |g| {
            !g.live_region_ids().contains(&bravo)
        });
        assert_eq!(game.tickets.portal_tickets(), [], "the hold ran out");
    });
}

/// A mod's sidebars for a player who goes to another region in the tick they are sent in: their client is never
/// told of an objective it has (a vanilla one ends its connection at that), and has none once they are taken away.
#[test]
#[ignore = "daily"]
fn a_sidebar_sent_as_its_player_changes_regions_is_added_once_and_taken_away() {
    on_server_stack(|| {
        let mut resources = None;
        let (mut game, bots, y) =
            regions_apart(&mut resources, "region-sidebar", &["Alpha", "Bravo"]);
        let bravo = offline_uuid("Bravo");
        let sidebar = |line: String| crate::game::native_server::NativeSidebar {
            title: horizon_client::text::Text::literal("SMP"),
            lines: vec![(horizon_client::text::Text::literal(&line), None)],
        };
        let changes = |added: bool| {
            let seen = bots[1].seen.lock().unwrap();
            seen.objective_changes
                .iter()
                .filter(|c| c.0 == added)
                .count()
        };
        for k in 0..4 {
            let to = [[40.5, y, 5.5], [4800.5, y, 5.5]][k % 2];
            let left = Arc::new(Mutex::new(false));
            let tasks = Arc::clone(&game.regions.tasks);
            let gone = Arc::clone(&left);
            let board = sidebar(format!("on the way {k}"));
            let before = changes(true);
            tasks.entity(
                bravo,
                move |w| {
                    let arrival = super::region_tasks::Arrival {
                        dim: Dim::Overworld,
                        position: to,
                        rotation: None,
                        keep_motion: false,
                    };
                    w.teleport_player_task(bravo, arrival);
                    let held = |w: &Game<'_>| {
                        let hub = &w.lan.as_ref().unwrap().hub;
                        hub.guests.iter().any(|g| g.uuid == bravo)
                    };
                    *gone.lock().unwrap() = !held(w);
                    assert!(w.native_send_sidebar(bravo, Some(&board)));
                    assert!(w.native_sidebar(bravo, Some(&board)));
                },
                None,
                None,
            );
            until(&mut game, "both sidebars at the client", 60, |_| {
                changes(true) >= before + 2
            });
            assert!(*left.lock().unwrap(), "sent as Bravo was on the way");
            until(&mut game, "Bravo in the other region", 60, |g| {
                find(g, "Bravo").is_some_and(|h| h.region.is_some() && is(Some(h.position), to))
            });
        }
        let before = changes(false);
        game.regions.tasks.entity(
            bravo,
            move |w| {
                assert!(w.native_send_sidebar(bravo, None));
                assert!(w.native_sidebar(bravo, None));
            },
            None,
            None,
        );
        until(&mut game, "both sidebars taken away", 60, |_| {
            changes(false) >= before + 2
        });
        let mut shown = std::collections::HashSet::new();
        for (added, name) in &bots[1].seen.lock().unwrap().objective_changes {
            if *added {
                assert!(shown.insert(name.clone()), "{name} added twice");
            } else {
                assert!(shown.remove(name), "{name} taken away, not there");
            }
        }
        assert!(shown.is_empty(), "{shown:?} left");
    });
}

/// The server ticks (as fast as it can, as `until` does) for `secs` seconds; the ticks each cell made meanwhile.
fn ticks_over(
    game: &mut Game<'_>,
    cells: &[&Arc<super::region_cell::RegionCell>],
    secs: f64,
) -> Vec<u64> {
    let before: Vec<u64> = cells.iter().map(|c| c.lock().ticks).collect();
    let end = Instant::now() + Duration::from_secs_f64(secs);
    until(game, "the measured window", secs as u64 + 30, |_| {
        Instant::now() >= end
    });
    cells
        .iter()
        .zip(before)
        .map(|(c, b)| c.lock().ticks - b)
        .collect()
}

/// Each region ticks on its own schedule: one whose ticks take four times their budget falls behind alone. The
/// other region keeps its 20 ticks a second, and the server's thread never waits for the slow one.
#[test]
#[ignore = "daily"]
fn a_slow_region_falls_behind_alone_and_the_others_tick_twenty_times_a_second() {
    on_server_stack(|| {
        let mut resources = None;
        let (mut game, bots, _) = regions_apart(&mut resources, "region-slow", &["Alpha", "Bravo"]);
        let alpha = cell_of(&mut game, "Alpha");
        let bravo = cell_of(&mut game, "Bravo");
        bravo.lock().fault = Some(super::region_cell::Fault::Slow(Duration::from_millis(200)));
        let started = Instant::now();
        let mut slowest = Duration::ZERO;
        let end = started + Duration::from_secs(4);
        let before = (alpha.lock().ticks, bravo.lock().ticks);
        // The server's own ticks, timed one by one.
        while Instant::now() < end {
            let at = Instant::now();
            game.tick_server(false).unwrap();
            slowest = slowest.max(at.elapsed());
            std::thread::sleep(Duration::from_millis(15));
        }
        let secs = started.elapsed().as_secs_f64();
        let (a, b) = (
            (alpha.lock().ticks - before.0) as f64 / secs,
            (bravo.lock().ticks - before.1) as f64 / secs,
        );
        bravo.lock().fault = None;
        assert!(a >= 17.0, "the other region ticked {a:.1} times a second");
        assert!(b <= 6.0, "the slow region ticked {b:.1} times a second");
        assert!(
            slowest < Duration::from_millis(200),
            "a server tick waited for the slow region: {slowest:?}"
        );
        for b in &bots {
            assert!(
                b.seen.lock().unwrap().left.is_none(),
                "{} was kicked",
                b.name
            );
        }
        // Its own TPS, as /tps shows it, is the slow one's own.
        let rate = bravo.health(20.0).0;
        assert!(rate < 10.0, "the slow region's own TPS: {rate}");
    });
}

/// A region takes in the chunks its workers finish between its ticks, as the server's thread does: waiting for
/// its next tick, each step of a chunk (generation, decoration, the final column, light) took a tick.
#[test]
#[ignore = "daily"]
fn a_region_loads_a_chunk_between_its_ticks() {
    on_server_stack(|| {
        let mut resources = None;
        let (mut game, bots, _) = regions_apart(&mut resources, "region-pump", &["Alpha", "Bravo"]);
        let uid = region_of_player(&mut game, "Bravo").unwrap();
        let slot = game
            .regions
            .resident
            .values_mut()
            .flat_map(|s| s.games.iter_mut())
            .find(|s| s.uid == uid)
            .expect("the region's slot");
        let soon = || Some(Instant::now() + Duration::from_secs(10));
        assert!(slot.home(soon()).unwrap(), "a parked region");
        let w = slot.game.as_deref_mut().unwrap();
        let own = w.streaming.own.clone().expect("a region's streamer");
        let chunk = (1..64)
            .map(|d| (4800 >> 4, d))
            .find(|&(x, z)| own(x, z).is_some() && !w.world.chunks.contains_key(&(x, z)))
            .expect("ground the region owns and has not loaded");
        w.streaming.set_forced(chunk.0, chunk.1, true);
        // One tick at once, the next a second later: only what happens between them can load the chunk.
        w.clock.set_rate(1.0);
        let before = slot.cell.lock().ticks;
        slot.release().unwrap();
        std::thread::sleep(Duration::from_millis(800));
        assert!(slot.home(soon()).unwrap(), "a parked region");
        assert!(slot.cell.lock().ticks <= before + 1, "one tick at most");
        let w = slot.game.as_deref().unwrap();
        assert!(
            w.world.chunks.get(&chunk).is_some_and(|c| c.lit),
            "the chunk is loaded and lit between the ticks"
        );
        slot.release().unwrap();
        for b in &bots {
            assert!(
                b.seen.lock().unwrap().left.is_none(),
                "{} was kicked",
                b.name
            );
        }
    });
}

const WATCHDOG_BLOCK: (i32, i32) = (4800 + 20, 5);

fn save_watchdog_chunk(game: &mut Game<'_>, y: f64) {
    // In Bravo's region: a block saved, then one that is not.
    let (bx, bz) = WATCHDOG_BLOCK;
    let (cx, cz) = (bx >> 4, bz >> 4);
    let yi = y.floor() as i32;
    until(game, "the chunk loaded in Bravo's region", 120, |g| {
        in_region(g, "Bravo", |w| w.world.chunks.contains_key(&(cx, cz))) == Some(true)
    });
    let placed = in_region(game, "Bravo", |w| {
        w.native_run_command_with_output(&format!("setblock {bx} {yi} {bz} minecraft:gold_block"))
            .success
    });
    assert_eq!(placed, Some(true));
    game.save_game().expect("save-all");
    until(game, "Bravo's region's save", 60, |g| {
        in_region(g, "Bravo", |w| {
            w.regions.saves.due.is_none() && w.regions.saves.saved >= 1
        })
        .unwrap_or(false)
    });
    game.save.flush().unwrap();
    let saved = game
        .save
        .raw_chunk(cx, cz)
        .expect("the region's chunk is saved");
    assert!(readable(&format!("{saved:?}")).contains("minecraft:gold_block"));
    let unsaved = in_region(game, "Bravo", |w| {
        w.native_run_command_with_output(&format!(
            "setblock {} {yi} {bz} minecraft:diamond_block",
            bx + 1
        ))
        .success
    });
    assert_eq!(unsaved, Some(true));
}

fn assert_watchdog_chunk(game: &mut Game<'_>, y: f64) {
    // Alpha goes where Bravo was: the chunk comes from disk, with the saved block and without the other.
    let (bx, bz) = WATCHDOG_BLOCK;
    let (cx, cz) = (bx >> 4, bz >> 4);
    let yi = y.floor() as i32;
    let moved = in_region(game, "Alpha", |w| {
        let conn = guest_conn(w, "Alpha");
        w.teleport_to(
            Target::Guest(conn),
            [f64::from(bx) + 0.5, y, f64::from(bz) + 0.5],
            None,
            true,
            false,
        );
    });
    assert!(moved.is_some(), "Alpha sent where Bravo was");
    until(game, "Alpha by the chunk", 120, |g| {
        in_region(g, "Alpha", |w| {
            w.world.chunks.get(&(cx, cz)).is_some_and(|c| c.lit)
        }) == Some(true)
    });
    let blocks = in_region(game, "Alpha", |w| {
        [
            format!("execute if block {bx} {yi} {bz} minecraft:gold_block"),
            format!(
                "execute if block {} {yi} {bz} minecraft:diamond_block",
                bx + 1
            ),
        ]
        .map(|line| w.native_run_command_with_output(&line).success)
    })
    .expect("Alpha's region");
    assert_eq!(
        blocks,
        [true, false],
        "the saved block is there and the unsaved one is not"
    );
}

/// The watchdog: a region whose tick panics and one whose tick hangs are each let go alone. Their players are
/// disconnected, their chunks are read again from disk by the next game that needs them (what was changed since
/// the last save is gone), and the region left ticks 20 times a second throughout.
#[test]
#[ignore = "daily"]
fn a_region_that_panics_or_hangs_is_let_go_alone_and_its_chunks_are_read_again_from_disk() {
    on_server_stack(|| {
        let mut resources = None;
        let (mut game, bots, y) = regions_apart(
            &mut resources,
            "region-watchdog",
            &["Alpha", "Bravo", "Charlie"],
        );
        save_watchdog_chunk(&mut game, y);

        let alpha = cell_of(&mut game, "Alpha");
        let bravo = cell_of(&mut game, "Bravo");
        let charlie = cell_of(&mut game, "Charlie");
        super::region_cell::HANG_LIMIT.with(|l| l.set(Some(Duration::from_secs(2))));
        bravo.lock().fault = Some(super::region_cell::Fault::Panic);
        charlie.lock().fault = Some(super::region_cell::Fault::Hang(Duration::from_secs(8)));
        let started = Instant::now();
        let before = alpha.lock().ticks;
        until(&mut game, "both regions let go", 60, |g| {
            regions_of(g, Dim::Overworld) == 1
                && bots[1].seen.lock().unwrap().left.is_some()
                && bots[2].seen.lock().unwrap().left.is_some()
        });
        // A few seconds more: the hung thread wakes meanwhile and must change nothing.
        let after = ticks_over(&mut game, &[&alpha], 9.0)[0];
        let secs = started.elapsed().as_secs_f64();
        let rate = (alpha.lock().ticks - before) as f64 / secs;
        super::region_cell::HANG_LIMIT.with(|l| l.set(None));
        assert!(after > 0);
        assert!(
            rate >= 17.0,
            "the region left ticked {rate:.1} times a second"
        );
        assert!(
            bots[0].seen.lock().unwrap().left.is_none(),
            "Alpha was kicked"
        );
        assert!(region_of_player(&mut game, "Alpha").is_some());
        assert_watchdog_chunk(&mut game, y);
    });
}

/// Ends a test's blocked region tick and the test's watchdog limit, whichever way the test ends.
struct HangGuard(Arc<std::sync::atomic::AtomicBool>);
impl Drop for HangGuard {
    fn drop(&mut self) {
        self.0.store(true, std::sync::atomic::Ordering::Relaxed);
        super::region_cell::HANG_LIMIT.with(|l| l.set(None));
    }
}

/// A region whose tick never returns (blocked, not just slow) is let go once it has run past the watchdog's limit:
/// its player is disconnected, the other region ticks on throughout (a sand block there falls before the region is
/// let go and after), and the chunks it held are read again from disk when its thread is released and finishes:
/// the block saved before the hang is there, the one placed after the save is not.
#[test]
#[ignore = "daily"]
fn a_region_whose_tick_never_returns_is_let_go_after_the_limit_and_its_chunks_come_from_disk() {
    on_server_stack(|| {
        let mut resources = None;
        let (mut game, bots, y) = regions_apart(&mut resources, "region-hang", &["Alpha", "Bravo"]);
        save_watchdog_chunk(&mut game, y);

        let alpha = cell_of(&mut game, "Alpha");
        let bravo = cell_of(&mut game, "Bravo");
        let release = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let _guard = HangGuard(Arc::clone(&release));
        super::region_cell::HANG_LIMIT.with(|l| l.set(Some(Duration::from_secs(6))));
        bravo.lock().fault = Some(super::region_cell::Fault::Block(Arc::clone(&release)));
        // Alpha's sand, ten blocks up: it falls (leaves the air block it was set in) while Bravo's tick is stuck.
        let (ax, az) = (3, 5);
        let sand_at = y.floor() as i32 + 10;
        let falls = |game: &mut Game<'_>, x: i32| {
            let placed = in_region(game, "Alpha", |w| {
                w.native_run_command_with_output(&format!(
                    "setblock {x} {sand_at} {az} minecraft:sand"
                ))
                .success
            });
            assert_eq!(placed, Some(true));
            until(game, "the sand to fall", 60, |g| {
                in_region(g, "Alpha", |w| {
                    w.native_run_command_with_output(&format!(
                        "execute if block {x} {sand_at} {az} minecraft:air"
                    ))
                    .success
                }) == Some(true)
            });
        };
        falls(&mut game, ax);
        assert!(
            bots[1].seen.lock().unwrap().left.is_none(),
            "the limit has not passed yet"
        );
        until(&mut game, "the hung region let go", 60, |g| {
            regions_of(g, Dim::Overworld) == 1 && bots[1].seen.lock().unwrap().left.is_some()
        });
        assert!(
            bots[0].seen.lock().unwrap().left.is_none(),
            "Alpha was kicked"
        );
        falls(&mut game, ax + 1);
        // Released: the stuck tick ends, finds itself let go and changes nothing.
        release.store(true, std::sync::atomic::Ordering::Relaxed);
        let after = ticks_over(&mut game, &[&alpha], 2.0)[0];
        assert!(
            after >= 20,
            "Alpha's region ticked {after} times in two seconds"
        );
        assert_watchdog_chunk(&mut game, y);
    });
}

/// A region the watchdog let go wakes up and finishes the tick it hung in, with a cow, an item, a boat and its rider
/// and its player all about to be another region's, and a score changed. None of it is written: the entities
/// stay where the last save left them, and the player stays gone.
#[test]
#[ignore = "daily"]
fn a_region_that_was_let_go_no_longer_writes() {
    on_server_stack(|| {
        let mut resources = None;
        let (mut game, bots, y) = regions_apart(&mut resources, "region-late", &["Alpha", "Bravo"]);
        let uuids: [u128; 4] = std::array::from_fn(|k| (0x11E << 64) | (k as u128 + 1));
        let snbt = |k: usize| {
            let [a, b, c, d] = horizon_client::lan::playerdata::uuid_ints(uuids[k]);
            format!("UUID:[I;{a},{b},{c},{d}]")
        };
        let (bx, bz) = (4800.5 + 20.0, 5.5);
        let key = ((bx as i32) >> 4, (bz as i32) >> 4);
        until(&mut game, "the chunk loaded in Bravo's region", 120, |g| {
            in_region(g, "Bravo", |w| w.world.chunks.contains_key(&key)) == Some(true)
        });
        let summoned = in_region(&mut game, "Bravo", |w| {
            [
                format!("summon cow {bx} {y} {bz} {{NoAI:1b,{}}}", snbt(0)),
                format!(
                    "summon item {bx} {y} {} {{Item:{{id:\"minecraft:stick\",count:3}},Age:-32768s,\
                     PickupDelay:32767s,{}}}",
                    bz + 2.0,
                    snbt(1)
                ),
                format!(
                    "summon oak_boat {bx} {y} {} {{{},Passengers:[{{id:\"minecraft:pig\",NoAI:1b,{}}}]}}",
                    bz + 4.0,
                    snbt(2),
                    snbt(3)
                ),
            ]
            .map(|line| w.native_run_command_with_output(&line).success)
        });
        assert_eq!(summoned, Some([true; 3]));
        until(&mut game, "Bravo's region holds them", 30, |g| {
            in_region(g, "Bravo", |w| uuids.iter().all(|&u| w.holds_entity(u))) == Some(true)
        });
        let round = in_region(&mut game, "Bravo", |w| w.regions.saves.saved).unwrap();
        game.save_game().expect("save-all");
        until(&mut game, "Bravo's region's save", 60, |g| {
            in_region(g, "Bravo", |w| {
                w.regions.saves.due.is_none() && w.regions.saves.saved > round
            })
            .unwrap_or(false)
        });
        game.save.flush().unwrap();
        let on_disk = |game: &Game<'_>| {
            let saved = readable(&format!("{:?}", game.save.load_entities(key.0, key.1)));
            [
                "minecraft:cow",
                "minecraft:stick",
                "minecraft:oak_boat",
                "minecraft:pig",
            ]
            .map(|id| saved.matches(id).count())
        };
        assert_eq!(on_disk(&game), [1; 4], "all are saved");
        let bravo_uuid = offline_uuid("Bravo");
        let file = horizon_client::lan::playerdata::path(&game.world_root, bravo_uuid);
        let file_before = std::fs::read(&file).expect("Bravo's saved file");

        let alpha = cell_of(&mut game, "Alpha");
        let uid = region_of_player(&mut game, "Bravo").unwrap();
        let release = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let finished = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let _guard = HangGuard(Arc::clone(&release));
        super::region_cell::HANG_LIMIT.with(|l| l.set(Some(Duration::from_secs(3))));
        let (wake, done) = (Arc::clone(&release), Arc::clone(&finished));
        // The tick hangs in the middle, where a look at the start of a tick cannot catch it.
        game.regions.tasks.region(
            uid,
            move |w| {
                while !wake.load(std::sync::atomic::Ordering::Relaxed) {
                    std::thread::sleep(Duration::from_millis(10));
                }
                // All in Alpha's ground now: the end of this tick would hand them over.
                for (k, z) in [(0, 6.5), (1, 8.5), (2, 10.5)] {
                    let t = w.target_by_uuid(uuids[k]).expect("still held");
                    w.teleport_to(t, [6.5, y, z], None, true, false);
                }
                w.native_run_command_with_output("scoreboard objectives add late dummy");
                w.teleport_player_task(
                    bravo_uuid,
                    super::region_tasks::Arrival {
                        dim: Dim::Overworld,
                        position: [8.5, y, 6.5],
                        rotation: None,
                        keep_motion: false,
                    },
                );
                done.store(true, std::sync::atomic::Ordering::Relaxed);
            },
            None,
        );
        until(&mut game, "the hung region let go", 60, |g| {
            regions_of(g, Dim::Overworld) == 1 && bots[1].seen.lock().unwrap().left.is_some()
        });
        release.store(true, std::sync::atomic::Ordering::Relaxed);
        until(&mut game, "the late tick", 30, |_| {
            finished.load(std::sync::atomic::Ordering::Relaxed)
        });
        assert!(ticks_over(&mut game, &[&alpha], 3.0)[0] > 0);

        // Whether a live game holds the cow, the item, the boat or its rider, or Bravo, a score of the late tick arrived,
        // and Bravo's file changed.
        let live = in_region(&mut game, "Alpha", |w| uuids.map(|u| w.holds_entity(u))).unwrap();
        let live: [bool; 4] = std::array::from_fn(|k| live[k] || game.holds_entity(uuids[k]));
        let back = find(&mut game, "Bravo").is_some();
        let scored = (game.score.board.objectives.iter()).any(|o| o.name == "late");
        let rewritten = std::fs::read(&file).unwrap() != file_before;
        assert_eq!(
            (live, back, scored, rewritten),
            ([false; 4], false, false, false),
            "a region that was let go no longer writes"
        );
        assert_eq!(on_disk(&game), [1; 4], "what was saved stays");
    });
}

/// The cow is of a region that hangs in the first of its three tasks, for longer than a task waits for an owner that
/// is gone. Once the region is let go, the game that holds the cow then runs the other two.
#[test]
#[ignore = "daily"]
fn tasks_of_an_entity_outlast_the_hang_of_its_region() {
    on_server_stack(|| {
        let mut resources = None;
        let (mut game, bots, y) =
            regions_apart(&mut resources, "region-hang-tasks", &["Alpha", "Bravo"]);
        let uid = region_of_player(&mut game, "Bravo").unwrap();
        let tasks = Arc::clone(&game.regions.tasks);
        let release = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let _guard = HangGuard(Arc::clone(&release));
        super::region_cell::HANG_LIMIT.with(|l| l.set(Some(Duration::from_secs(12))));
        let ran = Arc::new(std::sync::Mutex::new(Vec::new()));
        let cow = 0xC0B;
        let put_cow = move |w: &mut Game<'_>, id: u32| {
            let kind = w.res.mob_types().get("minecraft:cow").unwrap().clone();
            let at = horizon_core::geometry::Vec3::new(4805.5, y, 5.5);
            w.mobs.push(crate::game::Mob::new(id, kind, at, 0.0));
            w.persist.uuids.insert(id, [0, 0, 0, cow as i32]);
        };
        let (queues, log, wake) = (Arc::clone(&tasks), Arc::clone(&ran), Arc::clone(&release));
        tasks.region(
            uid,
            move |w| {
                put_cow(w, 77_004);
                for n in 1..=3 {
                    let (log, wake) = (Arc::clone(&log), Arc::clone(&wake));
                    let run = move |w: &mut Game<'_>| {
                        log.lock().unwrap().push((w.regions.link.is_some(), n));
                        while n == 1 && !wake.load(std::sync::atomic::Ordering::Relaxed) {
                            std::thread::sleep(Duration::from_millis(10));
                        }
                    };
                    queues.entity(cow, run, None, None);
                }
            },
            None,
        );
        until(&mut game, "the first task", 30, |_| {
            ran.lock().unwrap().len() == 1
        });
        let since = tasks.now();
        until(&mut game, "the hung region let go", 60, |g| {
            regions_of(g, Dim::Overworld) == 1 && bots[1].seen.lock().unwrap().left.is_some()
        });
        let hung = tasks.now() - since;
        assert!(hung > 150, "only {hung} server ticks");
        // As when it is read from the disk again.
        put_cow(&mut game, 77_005);
        until(&mut game, "the tasks left", 10, |_| {
            tasks.entity_len(cow) == 0
        });
        assert_eq!(*ran.lock().unwrap(), [(true, 1), (false, 2), (false, 3)]);
    });
}

/// Alpha teleports to the ground of a region that ends after the look at who owns the place and before Alpha is handed
/// over: they arrive all the same.
#[test]
#[ignore = "daily"]
fn a_player_sent_to_a_region_that_ends_meanwhile_arrives() {
    on_server_stack(|| {
        let mut resources = None;
        let names = ["Alpha", "Bravo", "Charlie"];
        let (mut game, bots, y) = regions_apart(&mut resources, "region-ends", &names);
        let there = [4808.5, y, 8.5];
        let release = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let _guard = HangGuard(Arc::clone(&release));
        let looked = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let (wake, seen) = (Arc::clone(&release), Arc::clone(&looked));
        *game.regions.tasks.before_hand_over.lock().unwrap() = Some(Box::new(move || {
            seen.store(true, std::sync::atomic::Ordering::Relaxed);
            while !wake.load(std::sync::atomic::Ordering::Relaxed) {
                std::thread::sleep(Duration::from_millis(10));
            }
        }));
        let bravo = region_of_player(&mut game, "Bravo").unwrap();
        let alpha = region_of_player(&mut game, "Alpha").unwrap();
        let to = move |position| super::region_tasks::Arrival {
            dim: Dim::Overworld,
            position,
            rotation: None,
            keep_motion: false,
        };
        let goes = move |w: &mut Game<'_>| w.teleport_player_task(offline_uuid("Alpha"), to(there));
        game.regions.tasks.region(alpha, goes, None);
        until(&mut game, "Alpha about to be handed over", 30, |_| {
            looked.load(std::sync::atomic::Ordering::Relaxed)
        });
        // Bravo goes to Charlie, and nobody is left in the region.
        let leaves = move |w: &mut Game<'_>| {
            w.teleport_player_task(offline_uuid("Bravo"), to([9604.5, y, 5.5]));
        };
        game.regions.tasks.region(bravo, leaves, None);
        until(&mut game, "Bravo's region ended", 50, |g| {
            !g.live_region_ids().contains(&bravo)
        });
        release.store(true, std::sync::atomic::Ordering::Relaxed);
        until(&mut game, "Alpha there", 60, |g| {
            let held = region_of_player(g, "Alpha").is_some_and(|r| r != alpha && r != bravo);
            held && is(bots[0].position(), there)
        });
        for bot in &bots {
            assert!(bot.seen.lock().unwrap().left.is_none(), "{}", bot.name);
        }
    });
}

/// [`regions_apart`] with a view distance of `view`: the players 4800 blocks apart along x, each in a region.
fn regions_apart_seeing<'a>(
    resources: &'a mut Option<Arc<Resources>>,
    folder: &str,
    names: &[&'static str],
    view: i32,
    before_join: impl FnOnce(&mut Game<'_>),
) -> (Game<'a>, Vec<Bot>, f64) {
    let (mut game, port) = serve_by_regions(resources, folder, view);
    before_join(&mut game);
    let bots = join_bots(&mut game, port, names);
    wait_for_bots(&mut game, &bots);
    let y = find(&mut game, names[0]).unwrap().position[1];
    grant_commands(&mut game, &bots);
    move_apart(&mut game, names, y);
    (game, bots, y)
}

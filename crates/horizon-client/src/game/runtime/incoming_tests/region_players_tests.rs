//! Players and the global tick across regions and levels, end to end (docs/server-levels.md): the scoreboard,
//! teams, storage and boss bars the global tick holds; ops, bans and the whitelist; a duplicate login, a join into
//! a region, a respawn in another level, difficulty, a spectator's teleport to a player of another region and a
//! region's last player leaving. None of them brings a region home.
use super::*;
use horizon_client::scoreboard::{RenderType, literal};
use horizon_client::server::user_lists::{
    BanEntry, BanList, IpBanList, NameAndId, OpEntry, OpList, WhiteEntry, WhiteList,
};
use horizon_core::nbt::{Compound, Tag};

/// The reason a bot was disconnected with, spelled out, holds `key`.
fn left_with(bot: &Bot, key: &str) -> bool {
    bot.seen
        .lock()
        .unwrap()
        .left
        .as_deref()
        .is_some_and(|l| readable(l).contains(key))
}

/// The players of `names` in their places: Alpha at the spawn, Bravo far east and Delta far west in the Overworld;
/// Charlie and Echo side by side in the End, Foxtrot far from them there (a level with one group of players is not
/// split into regions). The End's players must be ops: they go there by a command.
fn spread<'a>(game: &mut Game<'a>, port: u16, names: &[&'static str]) -> Vec<Bot> {
    // The End is one region while its dragon's fight runs (`tick_world_regions`): this world's is over.
    game.fight.loaded = true;
    game.fight.killed = true;
    game.fight.previously_killed = true;
    let bots: Vec<Bot> = names.iter().map(|n| join_bot(game, port, n)).collect();
    until(game, "the bots in the world", 120, |g| {
        bots.iter()
            .all(|b| find(g, b.name).is_some() && b.position().is_some())
    });
    game.lan.as_mut().unwrap().hub.refresh_permissions();
    let y = find(game, "Alpha").unwrap().position[1];
    for (name, at) in [("Bravo", [4800.5, y, 5.5]), ("Delta", [-4800.5, y, 4800.5])] {
        if names.contains(&name) {
            let conn = guest_conn(game, name);
            game.teleport_to(Target::Guest(conn), at, None, true, false);
        }
    }
    for (name, x, z) in [
        ("Charlie", 100.5, 100.5),
        ("Echo", 104.5, 100.5),
        ("Foxtrot", 4800.5, 4800.5),
    ] {
        if let Some(b) = bots.iter().find(|b| b.name == name) {
            b.command(&format!(
                "execute in minecraft:the_end run tp @s {x} 70 {z}"
            ));
        }
    }
    let end = Dim::End.id();
    until(game, "the regions of both levels", 300, |g| {
        let overworld = names
            .iter()
            .filter(|n| ["Alpha", "Bravo", "Delta"].contains(n))
            .count();
        regions_of(g, Dim::Overworld) == overworld
            && bots.iter().all(|b| {
                find(g, b.name).is_some_and(|h| {
                    h.region.is_some() && (h.dimension == end) == END.contains(&b.name)
                })
            })
            && bots
                .iter()
                .filter(|b| END.contains(&b.name))
                .all(|b| b.dimension() == end)
    });
    bots
}

/// The players [`spread`] sends to the End.
const END: [&str; 3] = ["Charlie", "Echo", "Foxtrot"];

fn bot<'b>(bots: &'b [Bot], name: &str) -> &'b Bot {
    bots.iter().find(|b| b.name == name).unwrap()
}

/// The scoreboard, a team, the command storage and a custom boss bar belong to the global tick. Three regions over
/// two levels change one score in the same tick and the global board has every change; a team a region makes
/// names its players in every region; two regions write one storage and both keys stand; two regions tell their
/// players of one bar and both are shown it. Every player is sent the board. No region comes home.
#[test]
#[ignore = "daily"]
fn the_scoreboard_teams_storage_and_bars_are_the_global_ticks_and_every_region_changes_them_without_landing()
 {
    crate::game::region_teleport_tests::on_server_stack(|| {
        let mut resources = None;
        let (mut game, port) = serve_by_regions(&mut resources, "region-scores", 2);
        let hub = &mut game.lan.as_mut().unwrap().hub;
        for n in ["Charlie", "Foxtrot"] {
            hub.ops.insert(offline_uuid(n), 4);
        }
        let bots = spread(&mut game, port, &["Alpha", "Bravo", "Charlie", "Foxtrot"]);
        let (alpha, bravo, charlie) = (
            bot(&bots, "Alpha"),
            bot(&bots, "Bravo"),
            bot(&bots, "Charlie"),
        );

        // The global tick's board: an objective on the sidebar, a score, a team with Alpha on it; and a bar.
        game.load_scoreboard();
        game.load_bossbars();
        let board = &mut game.score.board;
        board.add_objective(
            "points",
            "dummy",
            literal("Points"),
            RenderType::Integer,
            false,
            None,
        );
        board.set("Shared", "points", 10);
        board.set_display_objective("sidebar", Some("points"));
        board.add_team("red");
        board.add_to_team("Alpha", "red");
        let bar = game
            .add_custom_bossbar("test:bar", literal("Bar"))
            .expect("a new bar");
        let score_of = |b: &Bot, holder: &str| {
            b.seen
                .lock()
                .unwrap()
                .scores
                .iter()
                .rev()
                .find(|(h, o, _)| h == holder && o == "points")
                .map(|s| s.2)
        };
        until(
            &mut game,
            "every region's players sent the board",
            120,
            |_| {
                bots.iter().all(|b| {
                    score_of(b, "Shared") == Some(10)
                        && b.seen
                            .lock()
                            .unwrap()
                            .objectives
                            .iter()
                            .any(|o| o == "points")
                        && b.seen
                            .lock()
                            .unwrap()
                            .teams
                            .iter()
                            .any(|(t, _, p)| t == "red" && p.iter().any(|n| n == "Alpha"))
                })
            },
        );
        until(&mut game, "each region reading the board", 60, |g| {
            ["Alpha", "Bravo", "Charlie"].iter().all(|n| {
                in_region(g, n, |w| {
                    w.score.board.score("Shared", "points").map(|s| s.value) == Some(10)
                        && w.bosses.bars.get("test:bar").is_some()
                })
                .unwrap_or(false)
            })
        });

        // One tick's changes in three regions, each from the same snapshot: the server's thread does not tick between
        // them, so none has read another's.
        let ints = |n: &str| horizon_client::lan::playerdata::uuid_ints(offline_uuid(n));
        in_region(&mut game, "Alpha", |w| {
            w.score.board.add("Shared", "points", 3);
            w.score.board.add("Alpha", "points", 1);
            w.score.storage.set(
                "test:data",
                Tag::Compound(Compound::from([("a".into(), Tag::Int(1))])),
            );
            w.bosses
                .bars
                .get_mut("test:bar")
                .unwrap()
                .players
                .push(ints("Alpha"));
        })
        .unwrap();
        in_region(&mut game, "Bravo", |w| {
            w.score.board.add("Shared", "points", 4);
            let blue = w.score.board.add_team("blue");
            blue.prefix = literal("[B] ");
            w.score.board.add_to_team("Bravo", "blue");
            w.bosses
                .bars
                .get_mut("test:bar")
                .unwrap()
                .players
                .push(ints("Bravo"));
        })
        .unwrap();
        in_region(&mut game, "Charlie", |w| {
            w.score.board.add("Shared", "points", 5);
            w.score.storage.set(
                "test:data",
                Tag::Compound(Compound::from([("b".into(), Tag::Int(2))])),
            );
        })
        .unwrap();

        until(
            &mut game,
            "the global tick holding every change",
            120,
            |g| {
                let b = &g.score.board;
                b.score("Shared", "points").map(|s| s.value) == Some(22)
                    && b.score("Alpha", "points").map(|s| s.value) == Some(1)
                    && b.players_team("Bravo").map(|t| t.name.as_str()) == Some("blue")
                    && g.score.storage.get("test:data")
                        == Tag::Compound(Compound::from([
                            ("a".into(), Tag::Int(1)),
                            ("b".into(), Tag::Int(2)),
                        ]))
                    && g.bosses.bars.get("test:bar").is_some_and(|x| {
                        x.players.contains(&ints("Alpha")) && x.players.contains(&ints("Bravo"))
                    })
            },
        );
        until(&mut game, "every player sent the sum", 120, |_| {
            bots.iter().all(|b| score_of(b, "Shared") == Some(22))
        });
        // Bravo's team reaches the players of the other regions, and the names their regions show (chat, deaths).
        until(&mut game, "Bravo's team everywhere", 120, |g| {
            [alpha, charlie].iter().all(|b| {
                b.seen
                    .lock()
                    .unwrap()
                    .teams
                    .iter()
                    .any(|(t, _, p)| t == "blue" && p.iter().any(|n| n == "Bravo"))
            }) && ["Alpha", "Charlie"].iter().all(|n| {
                in_region(g, n, |w| {
                    let hub = &w.lan.as_ref().unwrap().hub;
                    hub.teams
                        .iter()
                        .any(|t| t.name == "blue" && t.players.contains("Bravo"))
                })
                .unwrap_or(false)
            })
        });
        // Each region's storage has both keys; each player told of the bar is shown it by their region.
        until(
            &mut game,
            "the storage and the bar in each region",
            120,
            |g| {
                ["Alpha", "Bravo", "Charlie"].iter().all(|n| {
                    in_region(g, n, |w| {
                    matches!(w.score.storage.get("test:data"), Tag::Compound(c) if c.len() == 2)
                })
                .unwrap_or(false)
                }) && [alpha, bravo]
                    .iter()
                    .all(|b| b.seen.lock().unwrap().bars.iter().any(|x| x.0 == bar))
            },
        );
        assert!(
            !charlie.seen.lock().unwrap().bars.iter().any(|x| x.0 == bar),
            "Charlie was not told of the bar"
        );
    });
}

/// The lists, a duplicate login, a join, a respawn, difficulty, a spectator's teleport and a region's last player
/// leaving, across regions and levels, with no landing: an op made on the console reaches a player in a region; that
/// player's difficulty change reaches every player; a spectator at the spawn goes to a player in the End; a ban
/// sends a player away from their region, which then ends; a duplicate login kicks the old one in their region; a
/// player who logs in again goes straight to the region of the End they left; a player who dies in the End
/// respawns in the Overworld; the whitelist kicks a player in a region.
#[test]
#[ignore = "daily"]
fn the_lists_logins_respawns_difficulty_and_spectators_cross_regions_and_levels_without_landing() {
    crate::game::region_teleport_tests::on_server_stack(|| {
        let mut resources = None;
        let (mut game, port) = serve_by_regions(&mut resources, "region-players", 2);
        let root = game.world_root.clone();
        let lists = Arc::new(Mutex::new(crate::game::dedicated::Lists {
            ops: OpList::new(root.join("ops.json")),
            white: WhiteList::new(root.join("whitelist.json")),
            bans: BanList::new(root.join("banned-players.json")),
            ip_bans: IpBanList::new(root.join("banned-ips.json")),
            use_whitelist: false,
            enforce_whitelist: false,
            op_level: 4,
            player_idle_timeout: 0,
            stop: false,
            autosave: true,
            whitelist_bypass: Vec::new(),
        }));
        let op = |name: &str| OpEntry {
            user: NameAndId::offline(name),
            level: 4,
            bypasses_player_limit: false,
        };
        for n in ["Alpha", "Charlie", "Echo", "Foxtrot"] {
            lists.lock().unwrap().ops.add(op(n));
        }
        game.server_lists = Some(Arc::clone(&lists));
        game.sync_ops(&lists);
        let names = ["Alpha", "Bravo", "Charlie", "Delta", "Echo", "Foxtrot"];
        let bots = spread(&mut game, port, &names);
        let [alpha, bravo, charlie, delta, echo, _foxtrot] = &bots[..] else {
            unreachable!()
        };
        let (joined, ended) = (game.regions.prof.joined(), game.regions.prof.ended());

        // An op made on the server's thread reaches Bravo in their region.
        lists.lock().unwrap().ops.add(op("Bravo"));
        game.sync_ops(&lists);
        until(&mut game, "Bravo an op in their region", 120, |g| {
            holding(g, "Bravo", |p| p.permission) == Some(4)
        });

        // Bravo changes the difficulty in their region: the global tick takes it, and every player is told.
        let to = if game.ui.difficulty == 3 { 2 } else { 3 };
        bravo.send(S::ChangeDifficulty(play::ChangeDifficultyRequest {
            difficulty: i32::from(to),
        }));
        until(&mut game, "the difficulty in every region", 120, |g| {
            g.ui.difficulty == to
                && bots
                    .iter()
                    .all(|b| b.seen.lock().unwrap().difficulty == Some(i32::from(to)))
                && ["Alpha", "Charlie", "Delta"]
                    .iter()
                    .all(|n| in_region(g, n, |w| w.ui.difficulty == to).unwrap_or(false))
        });

        // Alpha, a spectator at the spawn, goes to Charlie in the End.
        let alpha_conn = guest_conn_in(&mut game, "Alpha");
        in_region(&mut game, "Alpha", |w| {
            w.lan
                .as_mut()
                .unwrap()
                .hub
                .update_guest(alpha_conn, |g| g.game_mode = 3)
        })
        .unwrap();
        alpha.send(S::TeleportToEntity(play::TeleportToEntity {
            uuid: offline_uuid("Charlie"),
        }));
        until(&mut game, "Alpha at Charlie in the End", 300, |g| {
            let (a, c) = (find(g, "Alpha"), find(g, "Charlie"));
            a.zip(c).is_some_and(|(a, c)| {
                a.dimension == Dim::End.id() && a.region.is_some() && a.region == c.region
            }) && alpha.dimension() == Dim::End.id()
        });

        // Delta is banned: their region sends them away, and with its last player gone it ends.
        lists.lock().unwrap().bans.add(BanEntry::new(
            NameAndId::offline("Delta"),
            Some("Server".into()),
            None,
            None,
        ));
        game.server_lists_changed();
        until(&mut game, "Delta banned, their region ended", 300, |g| {
            left_with(delta, "multiplayer.disconnect.banned")
                && find(g, "Delta").is_none()
                && g.regions.prof.ended() > ended
        });

        // Bravo logs in again from another place: their region kicks the old login, and the new one plays.
        let bravo_again = join_bot(&mut game, port, "Bravo");
        // Alone in the Overworld by now: whether they get a region depends on whether the old one's had ended.
        until(&mut game, "the second Bravo playing", 240, |g| {
            left_with(bravo, "multiplayer.disconnect.duplicate_login")
                && find(g, "Bravo").is_some_and(|h| h.moves)
                && bravo_again.position().is_some()
        });
        assert_eq!(
            find(&mut game, "Bravo").unwrap().position[0],
            4800.5,
            "where the first login left them"
        );

        // Echo leaves the End and logs in again: they go straight to Charlie's region there.
        echo.hang_up();
        until(&mut game, "Echo gone and saved", 240, |g| {
            find(g, "Echo").is_none()
                && horizon_client::lan::playerdata::path(&g.world_root, offline_uuid("Echo"))
                    .exists()
        });
        let echo_again = join_bot(&mut game, port, "Echo");
        until(&mut game, "Echo back in Charlie's region", 240, |g| {
            let (e, c) = (find(g, "Echo"), find(g, "Charlie"));
            e.zip(c).is_some_and(|(e, c)| {
                e.dimension == Dim::End.id() && e.region.is_some() && e.region == c.region
            }) && echo_again.dimension() == Dim::End.id()
        });
        assert!(
            game.regions.prof.joined() > joined,
            "the join went to the region, not through the server's thread"
        );

        // Charlie dies in the End and respawns at the world spawn, in a region of the Overworld.
        let deaths = charlie.seen.lock().unwrap().deaths;
        let conn = guest_conn_in(&mut game, "Charlie");
        until(&mut game, "Charlie dying", 120, |g| {
            in_region(g, "Charlie", |w| {
                w.lan
                    .as_mut()
                    .unwrap()
                    .hub
                    .update_guest(conn, |p| p.health = 0.0)
                    .is_some()
            })
            .unwrap_or(false)
                && charlie.seen.lock().unwrap().deaths > deaths
        });
        charlie.respawn();
        until(&mut game, "Charlie respawned in the Overworld", 300, |g| {
            find(g, "Charlie")
                .is_some_and(|h| h.dimension == Dim::Overworld.id() && h.region.is_some())
                && charlie.dimension() == Dim::Overworld.id()
                && holding(g, "Charlie", |p| !p.dead && p.health > 0.0).unwrap_or(false)
        });

        // The whitelist, turned on and enforced without Bravo on it: their region sends them away.
        {
            let mut l = lists.lock().unwrap();
            l.use_whitelist = true;
            l.enforce_whitelist = true;
            for n in ["Alpha", "Charlie", "Echo", "Foxtrot"] {
                l.white.add(WhiteEntry {
                    user: NameAndId::offline(n),
                });
            }
        }
        game.kick_unlisted_players(&lists);
        until(&mut game, "Bravo off the whitelist", 120, |g| {
            left_with(&bravo_again, "multiplayer.disconnect.not_whitelisted")
                && find(g, "Bravo").is_none()
        });

        for b in [alpha, charlie, &echo_again] {
            assert!(
                b.seen.lock().unwrap().left.is_none(),
                "{} was kicked: {:?}",
                b.name,
                b.seen.lock().unwrap().left
            );
        }
    });
}

/// A player who logs in again while their region still takes their leave is read once the region has saved them.
#[test]
#[ignore = "daily"]
fn a_login_is_read_after_the_players_region_has_saved_them() {
    crate::game::region_teleport_tests::on_server_stack(|| {
        let mut resources = None;
        let (mut game, port) = serve_by_regions(&mut resources, "region-quick-return", 2);
        let bots = spread(&mut game, port, &["Alpha", "Bravo"]);
        let (held, is_held) = std::sync::mpsc::channel();
        let (go, wait) = std::sync::mpsc::channel::<()>();
        game.regions.tasks.entity(
            offline_uuid("Bravo"),
            move |_| {
                held.send(()).unwrap();
                let _ = wait.recv_timeout(Duration::from_secs(60));
            },
            None,
            None,
        );
        until(&mut game, "Bravo's region held up", 60, |_| {
            is_held.try_recv().is_ok()
        });
        bot(&bots, "Bravo").hang_up();
        let since = Instant::now();
        let mut go = Some(go);
        let joining = std::thread::spawn(move || Bot::connect(port, "Bravo"));
        until(&mut game, "Bravo's second login", 120, |_| {
            if since.elapsed() > Duration::from_secs(3) {
                go.take();
            }
            go.is_none() && joining.is_finished()
        });
        let _again = joining.join().unwrap().unwrap();
        until(&mut game, "Bravo back in play", 120, |g| {
            find(g, "Bravo").is_some_and(|h| h.moves)
        });
        assert_eq!(find(&mut game, "Bravo").unwrap().position[0], 4800.5);
    });
}

/// A join that waits on ground a region loaded itself, which only that region's streamer loads. A player who logged
/// out there gets into play once the region has it, with no region coming home; one new to the world, whose spawn
/// search reaches a region's ground, gets into play too.
#[test]
#[ignore = "daily"]
fn a_join_waiting_on_a_regions_ground_gets_into_play() {
    crate::game::region_teleport_tests::on_server_stack(|| {
        let mut resources = None;
        let (mut game, port) = serve_by_regions(&mut resources, "region-join-wait", 2);
        let alpha = join_bot(&mut game, port, "Alpha");
        let bravo = join_bot(&mut game, port, "Bravo");
        let charlie = join_bot(&mut game, port, "Charlie");
        until(&mut game, "the bots in the world", 120, |g| {
            ["Alpha", "Bravo", "Charlie"]
                .iter()
                .all(|n| find(g, n).is_some())
                && charlie.position().is_some()
        });
        let y = find(&mut game, "Alpha").unwrap().position[1];
        for name in ["Bravo", "Charlie"] {
            let conn = guest_conn(&game, name);
            game.teleport_to(Target::Guest(conn), [4800.5, y, 5.5], None, true, false);
        }
        until(&mut game, "two regions", 240, |g| {
            regions_of(g, Dim::Overworld) == 2
                && ["Bravo", "Charlie"]
                    .iter()
                    .all(|n| find(g, n).is_some_and(|h| h.region.is_some()))
        });
        // On from within their region: the ground there is loaded by the region, never by the server.
        let there = [5600.5, y, 5.5];
        for name in ["Bravo", "Charlie"] {
            let conn = guest_conn_in(&mut game, name);
            in_region(&mut game, name, |w| {
                w.teleport_to(Target::Guest(conn), there, None, true, false);
            })
            .unwrap();
        }
        until(&mut game, "Bravo and Charlie settled there", 240, |g| {
            ["Bravo", "Charlie"].iter().all(|n| {
                find(g, n).is_some_and(|h| h.region.is_some() && h.moves && h.position == there)
            })
        });
        charlie.hang_up();
        until(&mut game, "Charlie gone and saved", 240, |g| {
            find(g, "Charlie").is_none()
                && horizon_client::lan::playerdata::path(&g.world_root, offline_uuid("Charlie"))
                    .exists()
        });

        let charlie = join_bot(&mut game, port, "Charlie");
        until(&mut game, "Charlie back in play", 120, |g| {
            assert_eq!(regions_of(g, Dim::Overworld), 2, "no region came home");
            find(g, "Charlie").is_some_and(|h| h.region.is_some() && h.position == there)
                && charlie.position().is_some()
        });
        until(&mut game, "two regions again", 240, |g| {
            regions_of(g, Dim::Overworld) == 2
        });

        // Delta is new: the search round the world spawn, which Alpha's region holds.
        let delta = join_bot(&mut game, port, "Delta");
        until(&mut game, "Delta in play", 120, |g| {
            assert_eq!(regions_of(g, Dim::Overworld), 2, "no region came home");
            find(g, "Delta").is_some_and(|h| h.region.is_some()) && delta.position().is_some()
        });
        let delta_at = find(&mut game, "Delta").unwrap().position;
        assert_eq!(delta_at[1], y, "placed on the ground");
        assert!(alpha.seen.lock().unwrap().left.is_none());
        assert!(bravo.seen.lock().unwrap().left.is_none());
    });
}

/// `/tick freeze` with the level in regions: the world stands still in the regions' ground too, a new player whose
/// spawn search reaches that ground still gets into play, and the level is split again once it runs.
#[test]
#[ignore = "daily"]
fn a_new_player_joins_a_frozen_world_that_was_in_regions() {
    crate::game::region_teleport_tests::on_server_stack(|| {
        let mut resources = None;
        let (mut game, port) = serve_by_regions(&mut resources, "region-join-frozen", 2);
        let alpha = join_bot(&mut game, port, "Alpha");
        let bravo = join_bot(&mut game, port, "Bravo");
        until(&mut game, "the bots in the world", 120, |g| {
            ["Alpha", "Bravo"].iter().all(|n| find(g, n).is_some())
                && alpha.position().is_some()
                && bravo.position().is_some()
        });
        let hub = &mut game.lan.as_mut().unwrap().hub;
        hub.ops.insert(offline_uuid("Bravo"), 4);
        hub.refresh_permissions();
        let charlie = join_bot(&mut game, port, "Charlie");
        until(&mut game, "Charlie in the world", 120, |g| {
            find(g, "Charlie").is_some() && charlie.position().is_some()
        });
        let y = find(&mut game, "Alpha").unwrap().position[1];
        let conn = guest_conn(&game, "Charlie");
        game.teleport_to(Target::Guest(conn), [4800.5, y, 5.5], None, true, false);
        let conn = guest_conn(&game, "Bravo");
        game.teleport_to(Target::Guest(conn), [4800.5, y, 5.5], None, true, false);
        until(&mut game, "two regions", 240, |g| {
            regions_of(g, Dim::Overworld) == 2
                && ["Alpha", "Bravo"]
                    .iter()
                    .all(|n| find(g, n).is_some_and(|h| h.region.is_some()))
        });
        until(&mut game, "Bravo's moves taken", 60, |g| {
            find(g, "Bravo").is_some_and(|h| h.moves)
        });
        bravo.command(&format!(
            "summon minecraft:item 4810.5 {y} 5.5 {{Item:{{id:\"minecraft:stone\",count:1}}}}"
        ));
        until(&mut game, "an item in Bravo's region", 60, |g| {
            in_region(g, "Bravo", |w| w.dropped.len()) == Some(1)
        });

        // Charlie logs out in the region's ground, to come back to a frozen world.
        charlie.hang_up();
        until(&mut game, "Charlie gone and saved", 240, |g| {
            find(g, "Charlie").is_none()
                && horizon_client::lan::playerdata::path(&g.world_root, offline_uuid("Charlie"))
                    .exists()
        });
        assert!(game.run_command("tick freeze"));
        assert!(game.run_command("tick step 1"));
        ticks(&mut game, "the step", 1);
        assert_eq!(
            regions_of(&game, Dim::Overworld),
            0,
            "the step ticks the whole level"
        );
        ticks(&mut game, "the freeze taken", 2);
        let ages = |g: &Game<'_>| g.dropped.iter().map(|i| i.age).collect::<Vec<_>>();
        let (time, age) = (game.world.game_time, ages(&game));
        assert_eq!(age.len(), 1, "the region's item is with the frozen level");
        let delta = join_bot(&mut game, port, "Delta");
        until(&mut game, "Delta in play", 120, |g| {
            find(g, "Delta").is_some() && delta.position().is_some()
        });
        assert_eq!(find(&mut game, "Delta").unwrap().position[1], y);
        let charlie = join_bot(&mut game, port, "Charlie");
        until(&mut game, "Charlie back in play", 120, |g| {
            find(g, "Charlie").is_some() && charlie.position().is_some()
        });
        assert_eq!(
            find(&mut game, "Charlie").unwrap().position,
            [4800.5, y, 5.5]
        );
        assert!(game.clock.frozen());
        assert_eq!((game.world.game_time, ages(&game)), (time, age));

        assert!(game.run_command("tick unfreeze"));
        until(&mut game, "two regions again", 240, |g| {
            regions_of(g, Dim::Overworld) == 2
                && find(g, "Delta").is_some_and(|h| h.region.is_some())
        });
    });
}

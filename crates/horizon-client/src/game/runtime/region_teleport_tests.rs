//! Teleports between regions, end to end: a dedicated server by regions, a LAN host with three protocol bots far
//! apart in separate regions (the way `crates/horizon-client/tests/lan_bot.rs` joins one), and a teleport
//! within a level, into another level and out of it. Each is checked from both sides: the position the bot's
//! client was told, and the one the server holds, in the game of the region that owns the player.
use super::*;
use crate::game::commands::Target;
use horizon_protocol::{
    PROTOCOL_VERSION,
    connection::{ConnWriter, Connection},
    crypto::{OPTION_COMPRESSION, offline_uuid},
    packets::{
        Empty,
        configuration::{self as cfg, ClientInformation},
        handshake, login,
        play::{self, Clientbound as C, Serverbound as S},
    },
};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// What a bot's client has been told so far.
#[derive(Default)]
struct Seen {
    /// The last place the server put it (`ClientboundPlayerPosition`).
    position: Option<[f64; 3]>,
    /// The level it is in, from its login or last respawn.
    dimension: String,
    /// "No entity was found" and the like, as the server told it.
    notfound: u32,
    left: Option<String>,
    /// What the server said in chat, for a failure's report.
    chat: Vec<String>,
    /// The chunks the server sent and has not told it to forget.
    chunks: std::collections::HashSet<(i32, i32)>,
    /// The chat messages players said, as it was sent them (`ClientboundPlayerChatPacket`), in order.
    said: Vec<String>,
    /// The tab list updates: the player and the hat flag it carried, in order.
    tab: Vec<(u128, Option<bool>)>,
    /// The players the tab list dropped.
    tab_removed: Vec<u128>,
    /// The names the tab list was given to show for players: the player and the name's text, in order.
    display_names: Vec<(u128, String)>,
    /// How many times it was shown the death screen, and was sent a respawn.
    deaths: u32,
    respawns: u32,
    /// How many times the server sent `LEVEL_CHUNKS_LOAD_START` (game event 13), closing the loading screen.
    load_starts: u32,
    /// The private messages it was sent (`/msg`), as `ClientboundDisguisedChatPacket` text.
    whispers: Vec<String>,
    /// The scores it was sent: holder, objective, value, in order.
    scores: Vec<(String, String, i32)>,
    /// The objectives it was told were made.
    objectives: Vec<String>,
    /// The objectives it was told were made (true) and taken away, in order.
    objective_changes: Vec<(bool, String)>,
    /// The team packets: the team, its method and the players named, in order.
    teams: Vec<(String, i8, Vec<String>)>,
    /// The last difficulty it was sent.
    difficulty: Option<i32>,
    /// The boss bars it was shown, by id: each title it had, in order, and whether it was taken away.
    bars: Vec<(u128, Vec<String>, bool)>,
}

thread_local! {
    /// The bots of the running test, for the report of a timeout.
    static BOTS: std::cell::RefCell<Vec<Arc<BotSeen>>> = const { std::cell::RefCell::new(Vec::new()) };
}

struct BotSeen {
    name: &'static str,
    seen: Arc<Mutex<Seen>>,
}

/// A protocol bot: joined, answering what a client must (teleports, chunk batches, keep-alives).
struct Bot {
    name: &'static str,
    writer: Arc<Mutex<ConnWriter>>,
    seen: Arc<Mutex<Seen>>,
}

impl Bot {
    fn connect(port: u16, name: &'static str) -> std::result::Result<Bot, String> {
        let e = |e: horizon_protocol::Error| e.to_string();
        let mut c = Connection::connect("127.0.0.1", port, Duration::from_secs(5)).map_err(e)?;
        c.reader
            .set_read_timeout(Some(Duration::from_secs(120)))
            .map_err(e)?;
        c.send(
            &handshake::Serverbound::Intention(handshake::Intention {
                protocol: PROTOCOL_VERSION,
                host: "127.0.0.1".into(),
                port,
                intent: handshake::LOGIN,
            })
            .encode(),
        )
        .map_err(e)?;
        c.send(
            &login::Serverbound::Hello(login::ServerHello {
                name: name.into(),
                uuid: offline_uuid(name),
            })
            .encode(),
        )
        .map_err(e)?;
        let mut pending_compression = None;
        loop {
            let (id, payload) = c.recv().map_err(e)?;
            match login::Clientbound::decode(id, &payload).map_err(e)? {
                login::Clientbound::SetupCompression(p) => pending_compression = Some(p.threshold),
                login::Clientbound::LoginFinished(p) => {
                    c.send(&login::Serverbound::LoginAcknowledged(Empty).encode())
                        .map_err(e)?;
                    // LoginFinished and its acknowledgement both use the old framing.
                    if p.options & OPTION_COMPRESSION != 0 {
                        let threshold = pending_compression
                            .ok_or("compression was enabled without a threshold")?;
                        c.set_compression(threshold);
                    }
                    break;
                }
                login::Clientbound::Disconnect(d) => return Err(d.reason_json),
                other => return Err(format!("unexpected login packet {other:?}")),
            }
        }
        c.send(&cfg::Serverbound::ClientInformation(ClientInformation::new(2)).encode())
            .map_err(e)?;
        loop {
            let (id, payload) = c.recv().map_err(e)?;
            match cfg::Clientbound::decode(id, &payload).map_err(e)? {
                cfg::Clientbound::SelectKnownPacks(p) => {
                    c.send(
                        &cfg::Serverbound::SelectKnownPacks(cfg::SelectKnownPacks {
                            packs: p.packs,
                        })
                        .encode(),
                    )
                    .map_err(e)?;
                }
                cfg::Clientbound::FinishConfiguration(_) => {
                    c.send(&cfg::Serverbound::FinishConfiguration(Empty).encode())
                        .map_err(e)?;
                    break;
                }
                _ => {}
            }
        }
        let (mut reader, writer) = c.split();
        let writer = Arc::new(Mutex::new(writer));
        let seen = Arc::new(Mutex::new(Seen::default()));
        let (w, s) = (Arc::clone(&writer), Arc::clone(&seen));
        std::thread::spawn(move || {
            let send = |p: S| {
                let _ = w.lock().unwrap().send(&p.encode());
            };
            while let Ok((id, payload)) = reader.recv() {
                // The command tree has argument nodes the client side does not decode.
                let Ok(packet) = C::decode(id, &payload) else {
                    continue;
                };
                match packet {
                    C::Login(l) => s.lock().unwrap().dimension = l.spawn.dimension,
                    C::Respawn(r) => {
                        let mut seen = s.lock().unwrap();
                        seen.dimension = r.spawn.dimension;
                        seen.respawns += 1;
                    }
                    C::PlayerChat(c) => s.lock().unwrap().said.push(c.content),
                    C::DisguisedChat(c) => s
                        .lock()
                        .unwrap()
                        .whispers
                        .push(readable(&format!("{:?}", c.message))),
                    C::PlayerInfoUpdate(u) => {
                        let mut seen = s.lock().unwrap();
                        for e in u.entries {
                            seen.tab.push((e.uuid, e.show_hat));
                            if let Some(Some(name)) = &e.display_name {
                                seen.display_names
                                    .push((e.uuid, readable(&format!("{name:?}"))));
                            }
                        }
                    }
                    C::PlayerInfoRemove(r) => s.lock().unwrap().tab_removed.extend(r.uuids),
                    C::SetScore(p) => {
                        s.lock()
                            .unwrap()
                            .scores
                            .push((p.owner, p.objective, p.score))
                    }
                    C::SetObjective(p) if p.method != 2 => {
                        let mut seen = s.lock().unwrap();
                        seen.objective_changes.push((p.method == 0, p.name.clone()));
                        if p.method == 0 {
                            seen.objectives.push(p.name)
                        }
                    }
                    C::SetPlayerTeam(p) => {
                        s.lock().unwrap().teams.push((p.name, p.method, p.players))
                    }
                    C::ChangeDifficulty(p) => s.lock().unwrap().difficulty = Some(p.difficulty),
                    C::GameEvent(g) if g.event == 13 => s.lock().unwrap().load_starts += 1,
                    C::PlayerCombatKill(_) => s.lock().unwrap().deaths += 1,
                    C::PlayerPosition(p) => {
                        s.lock().unwrap().position = Some(p.position);
                        send(S::AcceptTeleportation(play::AcceptTeleportation {
                            id: p.teleport,
                            x: p.position[0],
                            y: p.position[1],
                            z: p.position[2],
                            yaw: p.yaw,
                            pitch: p.pitch,
                        }));
                    }
                    C::LevelChunkWithLight(c) => {
                        s.lock().unwrap().chunks.insert((c.x, c.z));
                    }
                    C::ForgetLevelChunk(c) => {
                        s.lock().unwrap().chunks.remove(&(c.pos[0], c.pos[1]));
                    }
                    C::ChunkBatchFinished(_) => {
                        send(S::ChunkBatchReceived(play::ChunkBatchReceived {
                            chunks_per_tick: 20.0,
                        }));
                        send(S::PlayerLoaded(Empty));
                    }
                    C::KeepAlive(k) => send(S::KeepAlive(k)),
                    C::Ping(p) => send(S::Pong(p)),
                    C::SystemChat(chat) => {
                        // The strings spelled out: a component's debug text holds their bytes.
                        let text = readable(&format!("{:?}", chat.content));
                        let mut seen = s.lock().unwrap();
                        if text.contains("argument.entity.notfound") {
                            seen.notfound += 1;
                        }
                        seen.chat.push(text);
                    }
                    C::BossEvent(b) => {
                        use horizon_protocol::packets::play::BossAction as A;
                        let mut seen = s.lock().unwrap();
                        match b.action {
                            A::Add { name, .. } => {
                                seen.bars
                                    .push((b.id, vec![readable(&format!("{name:?}"))], false))
                            }
                            A::UpdateName { name } => {
                                if let Some(bar) = seen.bars.iter_mut().rev().find(|x| x.0 == b.id)
                                {
                                    bar.1.push(readable(&format!("{name:?}")));
                                }
                            }
                            A::Remove => {
                                if let Some(bar) = seen.bars.iter_mut().rev().find(|x| x.0 == b.id)
                                {
                                    bar.2 = true;
                                }
                            }
                            _ => {}
                        }
                    }
                    C::Disconnect(d) => {
                        s.lock().unwrap().left = Some(format!("{d:?}"));
                        return;
                    }
                    _ => {}
                }
            }
        });
        Ok(Bot { name, writer, seen })
    }

    /// Types `line` (a command without its slash).
    fn command(&self, line: &str) {
        let body = S::ChatCommand(play::ChatCommand {
            command: line.to_owned(),
        })
        .encode();
        self.writer.lock().unwrap().send(&body).unwrap();
    }

    /// Sends the packet `p`.
    fn send(&self, p: S) {
        self.writer.lock().unwrap().send(&p.encode()).unwrap();
    }

    /// Says `text` in chat.
    fn say(&self, text: &str) {
        let body = S::Chat(play::Chat {
            message: text.to_owned(),
            timestamp: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_millis() as i64),
            salt: 0,
            signature: None,
            last_seen: play::LastSeenUpdate {
                offset: 0,
                acknowledged: [0; 3],
                checksum: 0,
            },
        })
        .encode();
        self.writer.lock().unwrap().send(&body).unwrap();
    }

    /// Asks to respawn from the death screen.
    fn respawn(&self) {
        let body = S::ClientCommand(play::ClientCommand { action: 0 }).encode();
        self.writer.lock().unwrap().send(&body).unwrap();
    }

    /// Sends its client information with the skin layers `parts` (bit 6: the hat).
    fn skin_parts(&self, parts: u8) {
        let mut info = ClientInformation::new(2);
        info.model_customisation = parts;
        let body = S::ClientInformation(info).encode();
        self.writer.lock().unwrap().send(&body).unwrap();
    }

    /// Closes its connection.
    fn hang_up(&self) {
        if let Ok(closer) = self.writer.lock().unwrap().closer() {
            closer.close();
        }
    }

    /// Says it stands at `(x, y, z)`: a step of a walk (the server's movement check allows a flying player this).
    fn step_to(&self, x: f64, y: f64, z: f64) {
        let body = S::MovePlayerPos(play::MovePlayerPos { x, y, z, flags: 1 }).encode();
        let mut writer = self.writer.lock().unwrap();
        let _ = writer.send(&body);
        // A client ends each of its ticks: the server counts one position a tick.
        let _ = writer.send(&S::ClientTickEnd(Empty).encode());
    }

    fn position(&self) -> Option<[f64; 3]> {
        self.seen.lock().unwrap().position
    }

    /// Whether the client was sent the 7x7 chunks round where it stands.
    fn has_terrain(&self) -> bool {
        self.position().is_some_and(|at| self.has_terrain_at(at))
    }

    fn has_terrain_at(&self, at: [f64; 3]) -> bool {
        let (cx, cz) = ((at[0].floor() as i32) >> 4, (at[2].floor() as i32) >> 4);
        let seen = self.seen.lock().unwrap();
        (cx - 3..=cx + 3).all(|x| (cz - 3..=cz + 3).all(|z| seen.chunks.contains(&(x, z))))
    }

    fn dimension(&self) -> String {
        self.seen.lock().unwrap().dimension.clone()
    }
}

/// Where the server holds a player: its place and level, and the region of the level that has them (None: the
/// server thread's own game).
#[derive(Debug)]
struct Held {
    position: [f64; 3],
    dimension: horizon_core::LevelName,
    region: Option<u64>,
    /// The server takes their moves: their client said it loaded (or the wait ran out), and no teleport or hold
    /// for chunks is pending (`hasClientLoaded`, `awaitingPositionFromClient`).
    moves: bool,
}

/// The player `name` wherever the server holds them: its own game, or a resident region's that is at rest.
fn find(game: &mut Game<'_>, name: &str) -> Option<Held> {
    if let Some(g) = game
        .lan
        .as_ref()?
        .hub
        .guests
        .iter()
        .find(|g| g.name == name && g.placed)
    {
        return Some(Held {
            position: g.position,
            dimension: g.dimension,
            region: None,
            moves: takes_moves(g),
        });
    }
    for set in game.regions.resident.values_mut() {
        for slot in &mut set.games {
            // A region in its tick (each ticks on its own schedule) is waited for a moment.
            let _ = slot.home(Some(Instant::now() + Duration::from_secs(5)));
            let Some(w) = slot.game.as_deref() else {
                continue;
            };
            let Some(g) = w
                .lan
                .as_ref()
                .and_then(|h| h.hub.guests.iter().find(|g| g.name == name && g.placed))
            else {
                continue;
            };
            return Some(Held {
                position: g.position,
                dimension: g.dimension,
                region: Some(slot.uid),
                moves: takes_moves(g),
            });
        }
    }
    None
}

fn takes_moves(g: &horizon_client::lan::guest::Guest) -> bool {
    g.client_loaded() && !g.landing && !g.tp_held && g.awaiting_teleport.is_none()
}

/// How many resident regions the Overworld has.
fn regions_of(game: &Game<'_>, dim: Dim) -> usize {
    game.regions.resident.get(&dim).map_or(0, |s| s.games.len())
}

/// Ticks the server until `done` (at most `secs` seconds), as the game loop would, with the bots' threads
/// running meanwhile.
fn until(game: &mut Game<'_>, what: &str, secs: u64, mut done: impl FnMut(&mut Game<'_>) -> bool) {
    let bots = BOTS.with(|b| b.borrow().clone());
    let deadline = Instant::now() + Duration::from_secs(secs);
    while !done(game) {
        if Instant::now() >= deadline {
            let held: Vec<_> = ["Alpha", "Bravo", "Charlie", "Delta", "Echo", "Foxtrot"]
                .iter()
                .map(|n| (*n, find(game, n)))
                .collect();
            let host = game.lan.as_ref().unwrap();
            let slots: Vec<_> = game
                .regions
                .resident
                .iter()
                .map(|(d, s)| {
                    (
                        d.id(),
                        s.games
                            .iter()
                            .map(|x| (x.uid, x.conns.clone(), x.game.is_none()))
                            .collect::<Vec<_>>(),
                    )
                })
                .collect();
            let report = format!(
                "timed out waiting for {what}: {held:#?}\nslots {slots:?}\ndeferred {} commands {} questions {} away {:?}",
                host.deferred_commands.len(),
                host.commands.len(),
                game.regions.questions.len(),
                host.hub.away
            ) + &bots
                .iter()
                .map(|b| format!("\n{}: {:?}", b.name, b.seen.lock().unwrap().chat))
                .collect::<String>();
            panic!("{report}");
        }
        game.tick_server(false).unwrap();
        std::thread::sleep(Duration::from_millis(15));
    }
}

fn is(position: Option<[f64; 3]>, want: [f64; 3]) -> bool {
    position.is_some_and(|p| p.iter().zip(want).all(|(a, b)| (a - b).abs() < 1e-6))
}

fn open_flat<'a>(
    resources: &'a mut Option<Arc<Resources>>,
    root: &std::path::Path,
    home: &std::path::Path,
) -> Game<'a> {
    open_flat_with(resources, root, home, true)
}

/// [`open_flat`]; `create` false opens the world `home` saved before instead of making one.
fn open_flat_with<'a>(
    resources: &'a mut Option<Arc<Resources>>,
    root: &std::path::Path,
    home: &std::path::Path,
    create: bool,
) -> Game<'a> {
    use crate::game::{Audio, Options, Progress, Settings, load_resources};
    let settings = Settings::default();
    let loading = crate::game::native_entity_refs::tests::resource_load_lock();
    let loaded = load_resources(
        horizon_assets::resource_source::ResourceRoot::directory(root.to_path_buf()),
        Vec::new(),
        None,
        root,
        &settings,
        Instant::now(),
        false,
        crate::game::execution_role::ExecutionRole::IntegratedServer,
        &Progress::new(),
        &mut |_, _| unreachable!(),
    )
    .unwrap();
    drop(loading);
    let resources = resources.insert(loaded.resources);
    let mut options = Options::parse(std::iter::empty()).unwrap().unwrap();
    options.resources = root.to_path_buf();
    options.game_dir = Some(home.to_path_buf());
    options.player_name = Some("Host".into());
    options.execution_role = crate::game::execution_role::ExecutionRole::IntegratedServer;
    let mut game = Game::new(
        resources,
        loaded.pack,
        loaded.gui.unwrap(),
        options,
        settings,
        Audio::silent(&horizon_assets::resource_source::ResourceSource::directory(
            root.to_path_buf(),
        )),
        None,
    )
    .unwrap();
    game.build_registries();
    let rules = Arc::new(horizon_client::gamerules::RuleRegistry::vanilla());
    let options = horizon_client::title::WorldOptions {
        world_type: horizon_client::save::WorldPreset::Flat,
        rules: horizon_client::gamerules::GameRules::with_registry(rules.clone(), &[]),
        ..Default::default()
    };
    let mut request = crate::game::world_loading::WorldRequest::new(
        "regions",
        Some("regions"),
        Some(1),
        true,
        create.then_some(&options),
        rules,
    )
    .unwrap();
    request.save_root = home.join("saves/regions");
    game.load_world(request).unwrap();
    game
}

/// Makes `game` a dedicated server ticking by regions on this thread, open to the network on a free port of
/// 127.0.0.1; returns the port.
fn serve(game: &mut Game<'_>) -> u16 {
    let port = serve_with_distance(game, 2);
    assert_ne!(port, 0);
    port
}

fn serve_with_distance(game: &mut Game<'_>, view: i32) -> u16 {
    // A dedicated server ticking by regions, on this thread.
    game.options.dedicated = Some(Vec::new());
    game.options.execution_role = crate::game::execution_role::ExecutionRole::DedicatedServer;
    horizon_client::parallel::set_setting(horizon_client::graphics::ParallelTickMode::On);
    crate::game::regions::tests::REGIONS_FORCED.with(|f| f.set(true));
    game.set_allow_commands(true);
    // The ticks run as fast as the machine does: no autosave in the middle of the test.
    game.ticks_until_autosave = i64::MAX / 2;
    let net = horizon_client::lan::NetConfig::loopback(0, "regions".into(), 8);
    let settings = crate::game::lan::LanSettings {
        port: 0,
        guest_commands: true,
        force_game_mode: false,
    };
    let hub = horizon_client::lan::hub::HubConfig {
        default_game_mode: 1,
        guest_commands: true,
        force_game_mode: false,
        hardcore: false,
        view_distance: view,
        simulation_distance: view,
        dimension: game.dim.id().to_owned(),
        allow_flight: true,
        seed: 1,
        max_players: 8,
        integrated: false,
        levels: game.level_shapes.clone(),
        level_seeds: game.levels.runtime.seeds(),
    };
    game.lan_host(settings, net, hub).unwrap();
    game.lan.as_ref().unwrap().settings.port
}

#[test]
#[ignore = "daily"]
fn players_in_separate_regions_teleport_to_each_other_within_a_level_and_across_levels() {
    on_server_stack(|| {
        let root = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
        let home =
            std::path::PathBuf::from(std::env::var_os("HORIZON_HOME").unwrap()).join("region-tp");
        let _ = std::fs::remove_dir_all(&home);
        let mut resources = None;
        let mut game = open_flat(&mut resources, &root, &home);
        let port = serve(&mut game);

        // Three bots join at the world spawn.
        let bots = join_bots(&mut game, port, &["Alpha", "Bravo", "Charlie"]);
        let [alpha, bravo, charlie] = &bots[..] else {
            unreachable!()
        };
        wait_for_bots(&mut game, &bots);
        let y = find(&mut game, "Alpha").unwrap().position[1];
        // They are operators.
        grant_commands(&mut game, &bots);

        // Bravo and Charlie are moved far from Alpha and from each other: three regions.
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
        until(&mut game, "the bots told where they stand", 60, |_| {
            is(bravo.position(), bravo_at) && is(charlie.position(), charlie_at)
        });

        // Within a level: Alpha types `/tp Bravo`, and Bravo's region takes Alpha in.
        alpha.command("tp Bravo");
        until(&mut game, "Alpha at Bravo, in Bravo's region", 120, |g| {
            let (a, b) = (find(g, "Alpha"), find(g, "Bravo"));
            a.zip(b).is_some_and(|(a, b)| {
                is(Some(a.position), bravo_at) && a.region.is_some() && a.region == b.region
            }) && is(alpha.position(), bravo_at)
        });
        assert_eq!(alpha.seen.lock().unwrap().notfound, 0);
        assert!(is(find(&mut game, "Bravo").map(|h| h.position), bravo_at));
        // The other region went on by itself: Charlie never came home for it.
        assert!(is(charlie.position(), charlie_at));

        // Alpha goes to ground no region owns: a region of its own is made for it.
        alpha.command("tp Alpha 0.5 ~ 0.5");
        until(&mut game, "Alpha alone in a region of its own", 240, |g| {
            let (a, b) = (find(g, "Alpha"), find(g, "Bravo"));
            a.zip(b).is_some_and(|(a, b)| {
                is(Some(a.position), [0.5, y, 0.5]) && a.region.is_some() && a.region != b.region
            }) && regions_of(g, Dim::Overworld) == 3
        });
        assert!(is(alpha.position(), [0.5, y, 0.5]));

        // Into another level: Bravo is sent to the Nether and stands there alone (the review's last row, which
        // worked before: a command whose place is in another level).
        bravo.command("execute in minecraft:the_nether run tp @s 100.5 70 100.5");
        until(&mut game, "Bravo in the Nether", 300, |g| {
            find(g, "Bravo").is_some_and(|h| h.dimension == Dim::Nether.id())
                && bravo.dimension() == Dim::Nether.id()
        });

        // The review's failing row: out of a level, to a player in a region of another. Bravo types `/tp Charlie`;
        // Charlie's region answers with their place, and Bravo arrives in the Overworld at it.
        bravo.command("tp Charlie");
        until(
            &mut game,
            "Bravo at Charlie, in Charlie's region",
            300,
            |g| {
                let (b, c) = (find(g, "Bravo"), find(g, "Charlie"));
                b.zip(c).is_some_and(|(b, c)| {
                    is(Some(b.position), charlie_at)
                        && b.dimension == Dim::Overworld.id()
                        && b.region.is_some()
                        && b.region == c.region
                }) && is(bravo.position(), charlie_at)
            },
        );
        assert_eq!(bravo.dimension(), Dim::Overworld.id());
        assert_eq!(
            bravo.seen.lock().unwrap().notfound,
            0,
            "no \"No entity was found\""
        );
        assert!(bravo.seen.lock().unwrap().left.is_none());
        // Into another level from a region: Charlie goes to the Nether, and Alpha, in a region of the Overworld,
        // follows with `/tp Charlie`.
        charlie.command("execute in minecraft:the_nether run tp @s 100.5 70 100.5");
        until(&mut game, "Charlie in the Nether", 300, |g| {
            find(g, "Charlie").is_some_and(|h| h.dimension == Dim::Nether.id())
                && charlie.dimension() == Dim::Nether.id()
        });
        alpha.command("tp Charlie");
        until(&mut game, "Alpha at Charlie in the Nether", 300, |g| {
            find(g, "Alpha").is_some_and(|h| {
                is(Some(h.position), [100.5, 70.0, 100.5]) && h.dimension == Dim::Nether.id()
            }) && is(alpha.position(), [100.5, 70.0, 100.5])
                && alpha.dimension() == Dim::Nether.id()
        });
        for b in &bots {
            assert!(
                b.seen.lock().unwrap().left.is_none(),
                "{} was kicked",
                b.name
            );
        }
    });
}

/// The entity ids the game's own residency table holds (what it would find a player or a hook by).
fn table_ids(game: &Game<'_>) -> std::collections::HashSet<u32> {
    let mut table = game.resident_entities.table.borrow_mut();
    table.admitted_metadata().map(|(id, ..)| id).collect()
}

/// Players lent to regions are bound to the table of the game that ticks them (`Game::bind_lan_residents`), and a
/// server that ticks them for a while never ends a tick with a residency operation open
/// (`EntityTable::end_tick`, which `tick_server` turns into an error: `UnbalancedPass`) or with an entity pass
/// left lifted (`Game::admit_entity_save`, which a save and a stop ask first: "entity pass is lifted").
#[test]
#[ignore = "daily"]
fn lent_players_are_bound_to_their_region_and_no_tick_ends_unbalanced_or_with_a_pass_lifted() {
    on_server_stack(|| {
        use horizon_client::join_seq::visibility::{PassOwner, pass_report};
        // The passes this thread takes (the server's game's) are counted apart from those of the other tests of the
        // process, as each region's game's are on its own thread.
        let server = PassOwner::default();
        let _scope = server.scope();
        let root = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
        let home =
            std::path::PathBuf::from(std::env::var_os("HORIZON_HOME").unwrap()).join("region-bind");
        let _ = std::fs::remove_dir_all(&home);
        let mut resources = None;
        let mut game = open_flat(&mut resources, &root, &home);
        let port = serve(&mut game);
        let bots = join_bots(&mut game, port, &["Alpha", "Bravo", "Charlie"]);
        wait_for_bots(&mut game, &bots);
        let y = find(&mut game, "Alpha").unwrap().position[1];
        for (name, at) in [
            ("Bravo", [4800.5, y, 5.5]),
            ("Charlie", [-4800.5, y, 4800.5]),
        ] {
            let conn = guest_conn(&game, name);
            game.teleport_to(Target::Guest(conn), at, None, true, false);
        }
        until(&mut game, "three regions of the Overworld", 240, |g| {
            regions_of(g, Dim::Overworld) == 3
                && bots
                    .iter()
                    .all(|b| find(g, b.name).is_some_and(|h| h.region.is_some()))
        });

        // Every lent player is in the table of the game that holds them, and in no other.
        let server_ids = table_ids(&game);
        let mut lent = 0;
        for set in game.regions.resident.values_mut() {
            for slot in &mut set.games {
                // A region in its tick (each ticks on its own schedule) is waited for a moment.
                let _ = slot.home(Some(Instant::now() + Duration::from_secs(5)));
                let Some(w) = slot.game.as_deref() else {
                    continue;
                };
                let held = table_ids(w);
                for g in w
                    .lan
                    .as_ref()
                    .unwrap()
                    .hub
                    .guests
                    .iter()
                    .filter(|g| g.placed)
                {
                    lent += 1;
                    let id = g.entity_id as u32;
                    assert!(
                        held.contains(&id),
                        "{} is not in the table of their region",
                        g.name
                    );
                    assert!(
                        !server_ids.contains(&id),
                        "{} is still in the server's table",
                        g.name
                    );
                }
            }
        }
        assert_eq!(lent, 3, "the three bots are lent");

        // Ticks with the regions running: none may fail (`UnbalancedPass` ends `tick_server` with an error), and
        // whenever every region is at rest no pass may be outstanding.
        let (mut at_rest, mut leaked) = (0, Vec::new());
        for tick in 0..600 {
            game.tick_server(false).unwrap();
            let mut resting = true;
            for set in game.regions.resident.values_mut() {
                for slot in &mut set.games {
                    resting &= slot.home(Some(Instant::now())).unwrap_or(false);
                }
            }
            if resting {
                at_rest += 1;
                let mut owners = vec![pass_report(Some(&server))];
                for set in game.regions.resident.values() {
                    for slot in &set.games {
                        if let Some(w) = slot.game.as_deref() {
                            owners.push(pass_report(Some(&w.regions.pass_owner)));
                        }
                    }
                }
                if owners.iter().any(|(n, _)| *n != 0) {
                    leaked.push((tick, owners));
                }
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(
            at_rest > 0,
            "the regions were never at rest between two ticks"
        );
        assert!(
            leaked.is_empty(),
            "passes outstanding with every region at rest (set HORIZON_TRACE_PASSES=1 for where): {leaked:?}"
        );
        // A stop: every region comes home, and then the save is admitted and written.
        game.land_residents();
        assert_eq!(server.outstanding(), 0, "{:?}", pass_report(Some(&server)));
        Game::admit_entity_save().expect("a save is admitted once every region is home");
        game.save_game()
            .expect("the save after the regions came home");
        game.tick_server(false)
            .expect("a tick after the regions came home and the save");
    });
}

/// A component's debug text with its strings spelled out (`JavaString([104, 105])` is `"hi"`).
fn readable(debug: &str) -> String {
    let mut out = String::new();
    let mut rest = debug;
    while let Some(i) = rest.find("JavaString([") {
        out.push_str(&rest[..i]);
        let after = &rest[i + "JavaString([".len()..];
        let end = after.find("])").unwrap_or(after.len());
        let text: String = after[..end]
            .split(", ")
            .filter_map(|n| n.parse::<u8>().ok())
            .map(char::from)
            .collect();
        out.push('"');
        out.push_str(&text);
        out.push('"');
        rest = &after[(end + 2).min(after.len())..];
    }
    out.push_str(rest);
    out
}

/// A dedicated server of a flat world ticking by regions on this thread, open on a loopback port; its port.
fn serve_by_regions<'a>(
    resources: &'a mut Option<Arc<Resources>>,
    folder: &str,
    view: i32,
) -> (Game<'a>, u16) {
    let root = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
    let home = std::path::PathBuf::from(std::env::var_os("HORIZON_HOME").unwrap()).join(folder);
    let _ = std::fs::remove_dir_all(&home);
    let mut game = open_flat(resources, &root, &home);
    let port = serve_with_distance(&mut game, view);
    (game, port)
}

/// A dedicated server given another view and simulation distance while it runs (`config set`, the management
/// protocol, a mod): each region loads and ticks its players' chunks out to the new distances and sends them, and
/// takes them away again, with no player joining anew.
#[test]
#[ignore = "daily"]
fn players_in_regions_follow_the_distances_a_running_server_is_given() {
    on_server_stack(|| {
        let mut resources = None;
        let (mut game, port) = serve_by_regions(&mut resources, "region-distances", 2);
        assert!(game.server_set_view_distance(2) && game.server_set_simulation_distance(2));
        let bots = join_bots(&mut game, port, &["Alpha", "Bravo"]);
        wait_for_bots(&mut game, &bots);
        // Their clients ask for more than the server gives.
        for b in &bots {
            b.send(S::ClientInformation(ClientInformation::new(16)));
        }
        let bravo_at = [4800.5, find(&mut game, "Bravo").unwrap().position[1], 5.5];
        let bravo = Target::Guest(guest_conn(&game, "Bravo"));
        game.teleport_to(bravo, bravo_at, None, true, false);
        until(&mut game, "a region for each bot", 240, |g| {
            regions_of(g, Dim::Overworld) == 2
                && bots
                    .iter()
                    .all(|b| find(g, b.name).is_some_and(|h| h.region.is_some()))
                && is(bots[1].position(), bravo_at)
                && bots.iter().all(Bot::has_terrain)
        });
        // A view of 2 reaches 3 chunks along an axis, one of 6 reaches 7 (`ChunkTrackingView.isInViewDistance`).
        let sees = |b: &Bot, chunks: i32| {
            let at = b.position().unwrap();
            let (x, z) = ((at[0].floor() as i32) >> 4, (at[2].floor() as i32) >> 4);
            let seen = b.seen.lock().unwrap();
            seen.chunks.contains(&(x + chunks, z)) && !seen.chunks.contains(&(x + chunks + 1, z))
        };
        until(&mut game, "a view of 2", 60, |_| {
            bots.iter().all(|b| sees(b, 3))
        });
        assert!(bots.iter().all(|b| !region_ticks(&mut game, b.name, 5)));

        assert!(game.server_set_view_distance(6) && game.server_set_simulation_distance(5));
        until(
            &mut game,
            "a view of 6 and chunks ticking 5 away",
            120,
            |g| {
                bots.iter()
                    .all(|b| sees(b, 7) && region_ticks(g, b.name, 5))
            },
        );
        assert!(game.server_set_view_distance(2) && game.server_set_simulation_distance(2));
        until(&mut game, "a view of 2 again", 120, |g| {
            bots.iter()
                .all(|b| sees(b, 3) && !region_ticks(g, b.name, 5))
        });
        assert_eq!(regions_of(&game, Dim::Overworld), 2);
    });
}

/// The worker is busy throughout a server settings change. Once that tick ends it must be able
/// to use the new distances on its next turn without another server tick to let it go.
#[test]
#[ignore = "daily"]
fn a_busy_region_gets_changed_distances_without_waiting_for_another_server_tick() {
    use std::sync::mpsc::channel;

    on_server_stack(|| {
        let mut resources = None;
        let (mut game, _bots, _) =
            regions_apart(&mut resources, "busy-region-distances", &["Alpha", "Bravo"]);
        let bravo = cell_of(&mut game, "Bravo");
        game.tick_server(false).unwrap();
        let (started, busy) = channel();
        let (release, resume) = channel();
        let timeout = Duration::from_secs(5);
        bravo.post(move |_| {
            started.send(()).unwrap();
            let _ = resume.recv_timeout(timeout);
        });
        busy.recv_timeout(timeout).expect("Bravo began its tick");
        assert!(game.server_set_view_distance(6) && game.server_set_simulation_distance(5));
        for _ in 0..16 {
            game.tick_server(false).unwrap();
        }

        let (send, distances) = channel();
        bravo.post(move |w| {
            let _ = send.send((
                w.server_view_distance(),
                w.server_simulation_distance(),
                w.settings.render_distance,
                w.settings.simulation_distance,
            ));
        });
        release.send(()).unwrap();
        assert_eq!(
            distances.recv_timeout(timeout).expect("Bravo ticked again"),
            (Some(6), Some(5), 6, 5)
        );
    });
}

/// Whether the region that holds the player `name` ticks the blocks of the chunk `east` chunks east of them.
fn region_ticks(game: &mut Game<'_>, name: &str, east: i32) -> bool {
    game.regions
        .resident
        .values_mut()
        .flat_map(|set| &mut set.games)
        .any(|slot| {
            let _ = slot.home(Some(Instant::now() + Duration::from_secs(5)));
            slot.game.as_deref().is_some_and(|w| {
                let guests = &w.lan.as_ref().unwrap().hub.guests;
                guests.iter().find(|g| g.name == name).is_some_and(|g| {
                    let (x, z) = g.chunk();
                    w.tickets.levels().block_ticking(x + east, z)
                })
            })
        })
}

/// Bots that walk across new ground in separate regions: each region loads, lights and sends the chunks ahead of
/// its player itself. No landing is for terrain or for an area that changed, every chunk a bot's view holds is
/// lit in its region's world, and the bot was sent each of them.
#[test]
#[ignore = "daily"]
fn bots_exploring_in_separate_regions_load_their_terrain_without_landing() {
    on_server_stack(|| {
        let mut resources = None;
        let (mut game, port) = serve_by_regions(&mut resources, "region-explore", 3);
        let bots = join_bots(&mut game, port, &["Alpha", "Bravo"]);
        wait_for_bots(&mut game, &bots);
        let y = find(&mut game, "Alpha").unwrap().position[1];
        let conn = |game: &Game<'_>, name: &str| {
            game.lan
                .as_ref()
                .unwrap()
                .hub
                .guests
                .iter()
                .find(|g| g.name == name)
                .map(|g| g.conn)
        };
        // Bravo far from Alpha: two regions.
        let start = [[0.5, 0.5], [4800.5, 5.5]];
        let bravo_conn = conn(&game, "Bravo").unwrap();
        game.teleport_to(
            Target::Guest(bravo_conn),
            [4800.5, y, 5.5],
            None,
            true,
            false,
        );
        until(&mut game, "two regions of the Overworld", 240, |g| {
            regions_of(g, Dim::Overworld) == 2
                && bots
                    .iter()
                    .all(|b| find(g, b.name).is_some_and(|h| h.region.is_some()))
        });
        until(&mut game, "Bravo told where it stands", 60, |_| {
            is(bots[1].position(), [4800.5, y, 5.5])
        });
        // A client walks once it has loaded where it stands: until then the server ignores its moves (vanilla's
        // `hasClientLoaded`, and the hold while the chunks there load), and a bot that walked on regardless would be
        // more than ten blocks from where the server holds it by its first move that counts.
        until(&mut game, "the bots' moves taken", 60, |g| {
            bots.iter()
                .all(|b| find(g, b.name).is_some_and(|h| h.moves))
        });
        // Both walk on, a flying player's pace: a block every other tick (100 ms: a region ticks on its own schedule,
        // not with the server's loop), 600 blocks (nearly forty sections of new ground each).
        let walk = Instant::now();
        let mut stepped = 0u32;
        until(&mut game, "the walk", 240, |_| {
            let due = (walk.elapsed().as_millis() / 100).min(600) as u32;
            while stepped < due {
                stepped += 1;
                let along = f64::from(stepped);
                bots[0].step_to(start[0][0] + along, y, start[0][1]);
                bots[1].step_to(start[1][0], y, start[1][1] + along);
            }
            stepped >= 600
        });
        // Let the last chunks arrive.
        let mut still = 0u32;
        until(&mut game, "the terrain around the bots", 120, |g| {
            still += 1;
            still > 100
                && bots
                    .iter()
                    .all(|b| b.has_terrain_at(find(g, b.name).unwrap().position))
        });
        // A third player joins at the world spawn, where no region is any more: a region is made there, and its
        // streamer loads the spawn's chunks.
        let before = regions_of(&game, Dim::Overworld);
        let joining = std::thread::spawn(move || Bot::connect(port, "Charlie"));
        until(&mut game, "a late bot's login", 120, |_| {
            joining.is_finished()
        });
        let charlie = joining.join().unwrap().unwrap();
        until(&mut game, "Charlie in a region of their own", 240, |g| {
            regions_of(g, Dim::Overworld) == before + 1
                && find(g, "Charlie").is_some_and(|h| h.region.is_some())
                && charlie.has_terrain()
        });
        assert!(
            regions_of(&game, Dim::Overworld) >= 2,
            "the regions stayed out"
        );
        // They did walk: the server holds each where the walk ended, hundreds of blocks on.
        assert!(find(&mut game, "Alpha").unwrap().position[0] > 500.0);
        assert!(find(&mut game, "Bravo").unwrap().position[2] > 500.0);
        // Every chunk in a bot's view is in its region's world and lit.
        for b in &bots {
            let h = find(&mut game, b.name).unwrap();
            let (cx, cz) = (
                (h.position[0].floor() as i32) >> 4,
                (h.position[2].floor() as i32) >> 4,
            );
            let slot = game
                .regions
                .resident
                .values_mut()
                .flat_map(|s| s.games.iter_mut())
                .find(|s| Some(s.uid) == h.region)
                .unwrap();
            // A region still in its tick (a busy machine) is waited for.
            slot.home(None).unwrap();
            let w = slot.game.as_deref().unwrap();
            for x in cx - 3..=cx + 3 {
                for z in cz - 3..=cz + 3 {
                    let c = w.world.chunks.get(&(x, z));
                    assert!(
                        c.is_some_and(|c| c.lit),
                        "{}: chunk {x},{z} is missing or dark in region {:?}",
                        b.name,
                        h.region
                    );
                }
            }
            assert!(
                b.seen.lock().unwrap().left.is_none(),
                "{} was kicked",
                b.name
            );
        }
    });
}

/// Every chunk of `world` with its eight neighbours is lit as its blocks give: its light is what lighting it again
/// from scratch gives. How many chunks were compared.
fn light_matches_blocks(
    world: &horizon_client::world::World,
    tables: &horizon_client::light::LightTables,
) -> std::result::Result<usize, String> {
    use horizon_client::light::{apply_lighting, light_chunk};
    let mut compared = 0;
    let mut wrong: Vec<String> = Vec::new();
    for (&(x, z), chunk) in world.chunks.iter() {
        let around: [[Option<&horizon_client::chunk::Chunk>; 3]; 3] = std::array::from_fn(|dz| {
            std::array::from_fn(|dx| {
                world
                    .chunks
                    .get(&(x + dx as i32 - 1, z + dz as i32 - 1))
                    .map(|c| &**c)
            })
        });
        if !chunk.lit || around.iter().flatten().any(Option::is_none) {
            continue;
        }
        let mut again = (**chunk).clone();
        apply_lighting(&mut again, light_chunk(&around, tables, true));
        let (mut count, mut first) = (0, None);
        for sy in 0..world.layout().sections() as i32 * 16 {
            let y = world.layout().min_y() + sy;
            for bz in 0..16 {
                for bx in 0..16 {
                    let (stored, scratch) = (chunk.light(bx, y, bz), again.light(bx, y, bz));
                    if stored != scratch {
                        count += 1;
                        first.get_or_insert((bx, y, bz, stored, scratch));
                    }
                }
            }
        }
        if let Some((bx, y, bz, stored, scratch)) = first {
            wrong.push(format!(
                "chunk {x},{z}: {count} cells differ, first {bx},{y},{bz}: stored {stored}, from its blocks {scratch} (lit {})",
                chunk.lit
            ));
        }
        compared += 1;
    }
    if wrong.is_empty() {
        Ok(compared)
    } else {
        wrong.sort();
        Err(format!(
            "{} of {compared} chunks:\n{}",
            wrong.len(),
            wrong.join("\n")
        ))
    }
}

/// A big `/fill` typed by a player, up to the edge of the chunks loaded: the light of every chunk is the light its
/// blocks give. `regions`: the player stands in a region (with another far away); without, the level is whole.
fn a_big_fill_converges(regions: bool) {
    let mut resources = None;
    // A folder of its own for each: the two tests run side by side in one process.
    let folder = if regions { "region-fill" } else { "level-fill" };
    let (mut game, port) = serve_by_regions(&mut resources, folder, 3);
    let names: &[&'static str] = if regions {
        &["Alpha", "Bravo"]
    } else {
        &["Alpha"]
    };
    let bots = join_bots(&mut game, port, names);
    wait_for_bots(&mut game, &bots);
    let y = find(&mut game, "Alpha").unwrap().position[1];
    grant_commands(&mut game, &bots);
    if regions {
        let bravo_conn = game
            .lan
            .as_ref()
            .unwrap()
            .hub
            .guests
            .iter()
            .find(|g| g.name == "Bravo")
            .unwrap()
            .conn;
        game.teleport_to(
            Target::Guest(bravo_conn),
            [4800.5, y, 5.5],
            None,
            true,
            false,
        );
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
    // Alpha lights the sky and the ground over 31 x 21 x 31 blocks from two chunks east to the third, then
    // hollows it out.
    bots[0].command("fill ~20 ~ ~-15 ~50 ~20 ~15 minecraft:glowstone");
    bots[0].command("fill ~25 ~5 ~-5 ~45 ~15 ~5 minecraft:air");
    let mut ticks = 0;
    until(
        &mut game,
        "the fill made and its light settled",
        240,
        |_| {
            ticks += 1;
            ticks > 400
        },
    );
    let tables = game.pack.context.light.clone();
    let compared = if regions {
        // Grass under the glowstone turns to dirt at random: a region at rest may hold an edit for its next tick.
        until(&mut game, "a rest with no light edit left", 60, |g| {
            in_region(g, "Alpha", |w| {
                w.world.light_edits.is_empty() && w.world.dirty_light.is_empty()
            })
            .unwrap()
        });
        let h = find(&mut game, "Alpha").unwrap();
        let slot = game
            .regions
            .resident
            .values_mut()
            .flat_map(|s| s.games.iter_mut())
            .find(|s| Some(s.uid) == h.region)
            .unwrap();
        let w = slot.game.as_deref().unwrap();
        light_matches_blocks(&w.world, &tables)
    } else {
        light_matches_blocks(&game.world, &tables)
    };
    let compared = compared.unwrap_or_else(|e| panic!("regions {regions}: {e}"));
    assert!(compared > 20, "chunks compared: {compared}");
}

#[test]
#[ignore = "daily"]
fn a_big_fill_in_a_region_converges_to_the_light_of_its_blocks() {
    on_server_stack(|| {
        a_big_fill_converges(true);
    });
}

/// The same fill with regions off: the light the level itself leaves, what the region's must match.
#[test]
#[ignore = "daily"]
fn a_big_fill_in_a_whole_level_converges_to_the_light_of_its_blocks() {
    on_server_stack(|| {
        a_big_fill_converges(false);
    });
}

/// Runs `f` on the game of the region that holds the player `name`, while it is at rest between two ticks.
fn in_region<R>(game: &mut Game<'_>, name: &str, f: impl FnOnce(&mut Game<'_>) -> R) -> Option<R> {
    for set in game.regions.resident.values_mut() {
        for slot in &mut set.games {
            // A region in its tick (each ticks on its own schedule) is waited for a moment.
            let _ = slot.home(Some(Instant::now() + Duration::from_secs(5)));
            let Some(w) = slot.game.as_deref_mut() else {
                continue;
            };
            if w.lan
                .as_ref()
                .is_some_and(|h| h.hub.guests.iter().any(|g| g.name == name && g.placed))
            {
                return Some(f(w));
            }
        }
    }
    None
}

fn join_bot(game: &mut Game<'_>, port: u16, name: &'static str) -> Bot {
    let joining = std::thread::spawn(move || Bot::connect(port, name));
    until(game, "a bot's login", 120, |_| joining.is_finished());
    let bot = joining.join().unwrap().unwrap();
    BOTS.with(|b| {
        b.borrow_mut().push(Arc::new(BotSeen {
            name: bot.name,
            seen: Arc::clone(&bot.seen),
        }))
    });
    bot
}

fn join_bots(game: &mut Game<'_>, port: u16, names: &[&'static str]) -> Vec<Bot> {
    names.iter().map(|&n| join_bot(game, port, n)).collect()
}

fn wait_for_bots(game: &mut Game<'_>, bots: &[Bot]) {
    until(game, "the bots in the world", 120, |g| {
        bots.iter()
            .all(|b| find(g, b.name).is_some() && b.position().is_some())
    });
}

fn grant_commands(game: &mut Game<'_>, bots: &[Bot]) {
    let hub = &mut game.lan.as_mut().unwrap().hub;
    for b in bots {
        hub.ops.insert(offline_uuid(b.name), 4);
    }
    hub.refresh_permissions();
}

fn guest_conn(game: &Game<'_>, name: &str) -> u32 {
    game.lan
        .as_ref()
        .unwrap()
        .hub
        .guests
        .iter()
        .find(|g| g.name == name)
        .unwrap()
        .conn
}

/// Runs `test` on a thread with the server thread's stack (`integrated::server_thread_stack`): the server's tick
/// runs on the test's thread in the regions tests, and their raids, explosions, the dragon's fight or `/locate` take
/// more than the 2 MiB a test thread has.
pub(in crate::game) fn on_server_stack(test: impl FnOnce() + Send + 'static) {
    let thread = std::thread::Builder::new()
        .name("Server thread".into())
        .stack_size(crate::game::integrated::server_thread_stack())
        .spawn(test)
        .unwrap();
    if let Err(panic) = thread.join() {
        std::panic::resume_unwind(panic);
    }
}

#[path = "region_teleport_tests/commands.rs"]
mod commands;

#[path = "region_teleport_tests/block_entities.rs"]
mod block_entities;

#[path = "region_teleport_tests/queued_entities.rs"]
mod queued_entities;

#[path = "region_teleport_tests/region_pearls.rs"]
mod region_pearls;

#[path = "region_teleport_tests/between_regions.rs"]
mod between_regions;

#[path = "region_teleport_tests/cures.rs"]
mod cures;

#[path = "region_teleport_tests/portals.rs"]
mod portals;

#[path = "incoming_tests/region_players_tests.rs"]
mod region_players_tests;

include!("region_teleport_tests/players.rs");
include!("region_teleport_tests/workers.rs");
include!("region_teleport_tests/raids_and_dragon.rs");
include!("region_teleport_tests/riders.rs");
include!("region_teleport_tests/borders_and_events.rs");

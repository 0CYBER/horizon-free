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
        view_distance: 2,
        simulation_distance: 2,
        dimension: game.dim.id().to_owned(),
        allow_flight: true,
        seed: 1,
        max_players: 8,
        integrated: false,
        levels: game.level_shapes.clone(),
        level_seeds: game.levels.runtime.seeds(),
    };
    game.lan_host(settings, net, hub).unwrap();
    let port = game.lan.as_ref().unwrap().settings.port;
    assert_ne!(port, 0);
    port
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
        let bots: Vec<_> = ["Alpha", "Bravo", "Charlie"]
            .into_iter()
            .map(|name| join_bot(&mut game, port, name))
            .collect();
        let [alpha, bravo, charlie] = &bots[..] else {
            unreachable!()
        };
        until(&mut game, "the bots in the world", 120, |g| {
            bots.iter()
                .all(|b| find(g, b.name).is_some() && b.position().is_some())
        });
        let y = find(&mut game, "Alpha").unwrap().position[1];
        // They are operators.
        let hub = &mut game.lan.as_mut().unwrap().hub;
        for b in &bots {
            hub.ops.insert(offline_uuid(b.name), 4);
        }
        hub.refresh_permissions();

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
        let bots: Vec<_> = ["Alpha", "Bravo", "Charlie"]
            .into_iter()
            .map(|name| join_bot(&mut game, port, name))
            .collect();
        until(&mut game, "the bots in the world", 120, |g| {
            bots.iter()
                .all(|b| find(g, b.name).is_some() && b.position().is_some())
        });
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
    game.options.dedicated = Some(Vec::new());
    game.options.execution_role = crate::game::execution_role::ExecutionRole::DedicatedServer;
    horizon_client::parallel::set_setting(horizon_client::graphics::ParallelTickMode::On);
    crate::game::regions::tests::REGIONS_FORCED.with(|f| f.set(true));
    game.set_allow_commands(true);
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
    let port = game.lan.as_ref().unwrap().settings.port;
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
        let bots: Vec<_> = ["Alpha", "Bravo"]
            .into_iter()
            .map(|name| join_bot(&mut game, port, name))
            .collect();
        until(&mut game, "the bots in the world", 120, |g| {
            bots.iter()
                .all(|b| find(g, b.name).is_some() && b.position().is_some())
        });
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
        let bots: Vec<_> = ["Alpha", "Bravo"]
            .into_iter()
            .map(|name| join_bot(&mut game, port, name))
            .collect();
        until(&mut game, "the bots in the world", 120, |g| {
            bots.iter()
                .all(|b| find(g, b.name).is_some() && b.position().is_some())
        });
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
    let bots: Vec<_> = names
        .iter()
        .copied()
        .map(|name| join_bot(&mut game, port, name))
        .collect();
    until(&mut game, "the bots in the world", 120, |g| {
        bots.iter()
            .all(|b| find(g, b.name).is_some() && b.position().is_some())
    });
    let y = find(&mut game, "Alpha").unwrap().position[1];
    let hub = &mut game.lan.as_mut().unwrap().hub;
    for b in &bots {
        hub.ops.insert(offline_uuid(b.name), 4);
    }
    hub.refresh_permissions();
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
        let bots: Vec<Bot> = ["Alpha", "Bravo", "Charlie", "Delta", "Echo"]
            .into_iter()
            .map(|n| join_bot(&mut game, port, n))
            .collect();
        let [alpha, _bravo, charlie, delta, echo] = &bots[..] else {
            unreachable!()
        };
        until(&mut game, "the bots in the world", 120, |g| {
            bots.iter()
                .all(|b| find(g, b.name).is_some() && b.position().is_some())
        });
        let y = find(&mut game, "Alpha").unwrap().position[1];
        let hub = &mut game.lan.as_mut().unwrap().hub;
        for b in &bots {
            hub.ops.insert(offline_uuid(b.name), 4);
        }
        hub.refresh_permissions();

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
/// every region's chunks and entities on disk; a hung region does not stall past the watchdog
/// bound.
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

        // Bounded wait: a hung region does not block `save-all flush` past `hang_limit()`.
        let release = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let bravo_cell = cell_of(&mut game, "Bravo");
        bravo_cell.lock().fault = Some(super::region_cell::Fault::Block(std::sync::Arc::clone(
            &release,
        )));
        let began = std::time::Instant::now();
        super::region_cell::HANG_LIMIT.with(|limit| {
            limit.set(Some(std::time::Duration::from_millis(150)));
        });
        let res = game.save_game();
        super::region_cell::HANG_LIMIT.with(|limit| limit.set(None));
        release.store(true, std::sync::atomic::Ordering::Relaxed);
        assert!(
            res.is_ok(),
            "save-all flush succeeds even if a region times out"
        );
        assert!(
            began.elapsed() < std::time::Duration::from_secs(5),
            "save-all flush wait must be bounded: took {:?}",
            began.elapsed()
        );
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

/// A level served by regions, with the players `names` joined: the first at the world spawn, each other one 4800
/// blocks further along x, each in a region of their own. The game, the bots and the players' y.
fn regions_apart<'a>(
    resources: &'a mut Option<Arc<Resources>>,
    folder: &str,
    names: &[&'static str],
) -> (Game<'a>, Vec<Bot>, f64) {
    let (mut game, port) = serve_by_regions(resources, folder, 2);
    let bots: Vec<Bot> = names.iter().map(|n| join_bot(&mut game, port, n)).collect();
    until(&mut game, "the bots in the world", 120, |g| {
        bots.iter()
            .all(|b| find(g, b.name).is_some() && b.position().is_some())
    });
    let y = find(&mut game, names[0]).unwrap().position[1];
    // All moved before the next tick: the level is split once, with each player in place.
    for (k, name) in names.iter().enumerate().skip(1) {
        let conn = guest_conn(&game, name);
        game.teleport_to(
            Target::Guest(conn),
            [4800.5 * k as f64, y, 5.5],
            None,
            true,
            false,
        );
    }
    until(&mut game, "a region for each player", 240, |g| {
        regions_of(g, Dim::Overworld) == names.len()
            && names.iter().all(|n| region_of_player(g, n).is_some())
    });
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
    let bots: Vec<Bot> = names.iter().map(|n| join_bot(&mut game, port, n)).collect();
    until(&mut game, "the bots in the world", 120, |g| {
        bots.iter()
            .all(|b| find(g, b.name).is_some() && b.position().is_some())
    });
    let y = find(&mut game, names[0]).unwrap().position[1];
    let hub = &mut game.lan.as_mut().unwrap().hub;
    for b in &bots {
        hub.ops.insert(offline_uuid(b.name), 4);
    }
    hub.refresh_permissions();
    for (k, name) in names.iter().enumerate().skip(1) {
        let conn = guest_conn(&game, name);
        game.teleport_to(
            Target::Guest(conn),
            [4800.5 * k as f64, y, 5.5],
            None,
            true,
            false,
        );
    }
    until(&mut game, "a region for each player", 240, |g| {
        regions_of(g, Dim::Overworld) == names.len()
            && names.iter().all(|n| region_of_player(g, n).is_some())
    });
    (game, bots, y)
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
    let bots: Vec<Bot> = names.iter().map(|&n| join_bot(game, port, n)).collect();
    until(game, "the bots in the world", 120, |g| {
        bots.iter()
            .all(|b| find(g, b.name).is_some() && b.position().is_some())
    });
    let hub = &mut game.lan.as_mut().unwrap().hub;
    for b in &bots {
        hub.ops.insert(offline_uuid(b.name), 4);
    }
    hub.refresh_permissions();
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

#[path = "region_teleport_tests/commands.rs"]
mod commands;

#[path = "region_teleport_tests/block_entities.rs"]
mod block_entities;

#[path = "region_teleport_tests/queued_entities.rs"]
mod queued_entities;

#[path = "region_teleport_tests/region_pearls.rs"]
mod region_pearls;

#[path = "region_teleport_tests/portals.rs"]
mod portals;

#[path = "incoming_tests/region_players_tests.rs"]
mod region_players_tests;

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
    let bots: Vec<Bot> = names
        .iter()
        .map(|&n| join_bot(&mut game, port, n))
        .collect();
    until(&mut game, "the bots in the world", 120, |g| {
        bots.iter()
            .all(|b| find(g, b.name).is_some() && b.position().is_some())
    });
    let hub = &mut game.lan.as_mut().unwrap().hub;
    for b in &bots {
        hub.ops.insert(offline_uuid(b.name), 4);
    }
    hub.refresh_permissions();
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

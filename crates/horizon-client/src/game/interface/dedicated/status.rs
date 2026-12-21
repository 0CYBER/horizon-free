//! What `horizon-server` asks the dedicated server on its control endpoint (`--control-socket`, docs/server.md
//! section 2): `server-status` answers with the tick rate, the tick times `/tick query` reports, the players
//! (including their positions) and the loaded chunks; `server-mods` answers with the canonical loaded package
//! inventory; `console <line>` runs a console command and answers with the lines it logged;
//! `server-events <since>` answers the typed events after that number (events.rs); `management <connection>
//! <json>` edits the lists as vanilla's management protocol does (management.rs).
//! `player-expect <uuid> [seconds]`, `player-drop <uuid>`, `player-export <uuid> [freeze]`,
//! `player-release <uuid> ...`, `player-import <uuid> <json>` and `player-confirm <uuid> ...` are a proxy's,
//! for a player it moves between two servers, and `transfer-status` the counts it reads first (transfer.rs).
//! `view-center` moves a player's chunk streaming center for privileged camera automation.
use super::{ServerState, capture_log};
use crate::game::Game;
use horizon_client::lan::{arrivals, hub::ViewCenterRefusal};
use serde_json::{Value, json};
use std::{
    sync::atomic::Ordering,
    time::{Duration, Instant},
};

/// The window the tick rate is measured over.
const TPS_WINDOW: Duration = Duration::from_secs(5);

impl ServerState {
    /// One pass of the server loop ended.
    pub(super) fn ticked(&mut self, at: Instant) {
        self.ticks.push_back(at);
        while self
            .ticks
            .front()
            .is_some_and(|t| at.duration_since(*t) > TPS_WINDOW)
        {
            self.ticks.pop_front();
        }
    }
    /// Ticks per second over the last few seconds.
    pub(super) fn tps(&self) -> f64 {
        match (self.ticks.front(), self.ticks.back()) {
            (Some(first), Some(last)) if self.ticks.len() > 1 => {
                (self.ticks.len() - 1) as f64 / last.duration_since(*first).as_secs_f64().max(1e-9)
            }
            _ => 0.0,
        }
    }
}

impl Game<'_> {
    /// A `console` control request (`horizon-server cmd`): the line runs as the server console, whose feedback is
    /// logged as system chat; the reply carries the text alone. It runs through `console_line`, so the console takes
    /// success feedback as in vanilla (`CommandSource.acceptsSuccess` is true for the server console). Run bare, it
    /// fell back to the `send_command_feedback` game rule: with that rule off the request answered failures only.
    /// A line that also ran in other regions has its reply held for them (`hold_console_scatter`): None.
    pub(super) fn control_console(
        &mut self,
        state: &mut ServerState,
        line: &str,
        reply: &std::sync::mpsc::Sender<String>,
    ) -> Option<Value> {
        let output: Vec<String> = capture_log(|| self.console_line(state, line))
            .into_iter()
            .map(|l| {
                l.strip_prefix("System chat: ")
                    .map_or(l.clone(), str::to_owned)
            })
            .collect();
        if self.hold_console_scatter(output.clone(), Some(reply.clone())) {
            return None;
        }
        Some(json!({ "output": output }))
    }

    /// A privileged automation request moving one online player's chunk streaming center without
    /// moving the player: `view-center UUID`, `view-center UUID off` or `view-center UUID X Z`,
    /// with X/Z in world block coordinates.
    pub(super) fn control_view_center(&mut self, args: &str) -> Value {
        const USAGE: &str = "usage: view-center UUID [off|X Z]";
        let mut parts = args.split_whitespace();
        let Some(id) = parts.next() else {
            return json!({ "error": USAGE });
        };
        let Some(uuid) = arrivals::parse_uuid(id) else {
            return json!({ "error": "view-center needs the player's unique id" });
        };
        let Some(host) = self.lan.as_mut() else {
            return json!({ "error": "the server is not open to players" });
        };
        if !host
            .hub
            .guests
            .iter()
            .any(|g| g.uuid == uuid && g.participates_online())
        {
            return json!({ "error": "the player is not online" });
        }
        let uuid_text = horizon_protocol::crypto::uuid_string(uuid);
        match (parts.next(), parts.next(), parts.next()) {
            (None, None, None) => {
                let mut reply = view_center_json(&uuid_text, host.hub.view_center(uuid));
                reply["ok"] = true.into();
                reply
            }
            (Some("off"), None, None) => {
                view_center_set_reply(host.hub.set_view_center(uuid, None), &uuid_text, None)
            }
            (Some(x), Some(z), None) => {
                let (Ok(x), Ok(z)) = (x.parse::<f64>(), z.parse::<f64>()) else {
                    return json!({ "error": USAGE });
                };
                if !x.is_finite() || !z.is_finite() {
                    return json!({ "error": "view center coordinates must be finite" });
                }
                let center = Some((
                    (x.floor() as i32).div_euclid(16),
                    (z.floor() as i32).div_euclid(16),
                ));
                view_center_set_reply(host.hub.set_view_center(uuid, center), &uuid_text, center)
            }
            _ => json!({ "error": USAGE }),
        }
    }

    /// Answers the requests waiting on the control endpoint.
    pub(super) fn poll_server_control(&mut self, state: &mut ServerState) {
        use horizon_client::lan::playerdata;
        use horizon_gameplay::lan::arrival_writes::Batch;

        let mut next = None;
        while let Some(request) = next.take().or_else(|| self.control.as_ref()?.try_recv()) {
            // A `console stop` just before stops this server for the next request too.
            self.note_stopping(state.lists.lock().unwrap().stop);
            let request = if let Some(host) = &self.lan
                && host.hub.transfers.is_some()
                && request.line.trim().starts_with("player-confirm ")
            {
                match Batch::take(&host.hub, request, &mut next, || {
                    self.control.as_ref()?.try_recv()
                }) {
                    Ok(batch) => {
                        let _ = self.finish_player_autosaves(true);
                        self.note_stopping(state.lists.lock().unwrap().stop);
                        let host = self.lan.as_ref().expect("server host is present");
                        let prepared = batch.prepare(&host.hub, &self.adv.tree, |conn| {
                            host.play.get(&conn).map(|p| &p.stats)
                        });
                        let world = self.world_root.clone();
                        prepared.write(&world, |file| {
                            // A stop signal or an earlier arrival's login hook stops later members.
                            self.note_stopping(state.lists.lock().unwrap().stop);
                            file.finish(
                                |uuid, id, name| {
                                    let host = self.lan.as_mut().expect("server host is present");
                                    let announced = host.hub.confirm_arrival(uuid, id)?;
                                    if let Some(i) = host.hub.placed_arrival(uuid, id) {
                                        let conn = host.hub.guests[i].conn;
                                        self.send_held_initial_tree(conn);
                                    }
                                    let directory = playerdata::directory(&self.world_root);
                                    self.native_player_save_to_file(uuid, name, &directory);
                                    self.arrival_placed(uuid, name, announced);
                                    Ok(announced)
                                },
                                super::log,
                            );
                        });
                        continue;
                    }
                    Err(single) => single,
                }
            } else {
                request
            };
            // No request brings a region home. The console's and RCON's lines run as the console's do
            // (region_scatter.rs); `server-status`, asked every second by the supervisor, reads the regions' last
            // reports (`away_status_players`); the management API's kicks and permission changes reach a player
            // in a region as a task there.
            let reply = match request.line.trim().split_once(' ') {
                _ if request.line.trim() == "server-status" => self.server_status(state),
                _ if request.line.trim() == "server-mods" => server_mods(),
                _ if request.line.trim() == "server-tick-times" => json!({
                    "end": self.clock.tick_samples_taken(),
                    "nanos": self.clock.tick_times(),
                }),
                // `horizon-ctl memory`: what holds the server's memory (memory.rs).
                _ if request.line.trim() == "memory" => self.memory_value(),
                // A proxy reading whether it may send players here (transfer.rs).
                _ if request.line.trim() == "transfer-status" => self.transfer_status(),
                Some(("server-events", since)) => {
                    super::events::since(since.trim().parse().unwrap_or(0))
                }
                Some(("management", rest)) => self.management(state, rest),
                // Run player-specific controls on the region that owns the guest.
                Some((verb, rest)) if verb == "view-center" || verb.starts_with("player-") => {
                    if self.forward_player_request(verb, rest, &request.reply) {
                        continue;
                    }
                    self.player_request(verb, rest)
                }
                Some(("console", line)) => {
                    // Also run in other regions: the reply waits for them.
                    match self.control_console(state, line, &request.reply) {
                        Some(reply) => reply,
                        None => continue,
                    }
                }
                // An RCON command: run as the console, with the `Rcon` source, whose feedback the
                // operators are told of when `broadcast-rcon-to-ops` is on.
                Some(("rcon", line)) => {
                    let output: Vec<String> = capture_log(|| self.rcon_line(state, line))
                        .into_iter()
                        .map(|l| {
                            l.strip_prefix("System chat: ")
                                .map_or(l.clone(), str::to_owned)
                        })
                        .collect();
                    if self.hold_console_scatter(output.clone(), Some(request.reply.clone())) {
                        continue;
                    }
                    json!({ "output": output })
                }
                _ => json!({ "error": format!("unknown request {:?}", request.line) }),
            };
            let _ = request.reply.send(reply.to_string());
        }
    }

    /// Each level's loaded chunks and entities (players and block entities apart), the level in place
    /// first: what the Prometheus text reports by dimension.
    fn status_levels(&self) -> Value {
        let (lent_chunks, lent_entities) = self.resident_totals(self.dim);
        let mut levels = vec![json!({
            "dimension": self.dim.id(),
            "chunks": self.world.chunks.len() + lent_chunks,
            "entities": self.entity_count() + lent_entities,
        })];
        for dim in self.levels.parked_dims() {
            if let (Some(world), Some(entities)) = (
                self.levels.parked_world(dim),
                self.levels.parked_entity_count(dim),
            ) {
                let (lent_chunks, lent_entities) = self.resident_totals(dim);
                levels.push(json!({
                    "dimension": dim.id(),
                    "chunks": world.chunks.len() + lent_chunks,
                    "entities": entities + lent_entities,
                }));
            }
        }
        Value::Array(levels)
    }

    /// The entities of the level in place: mobs, items, orbs, projectiles, vehicles, falling blocks,
    /// hangings, armor stands, cushions, tridents, rockets, primed TNT, crystals, breath clouds,
    /// ominous spawners, other entities, lightning bolts, fangs, the Ender Dragon, leash knots and general entities.
    pub(in crate::game) fn entity_count(&self) -> usize {
        self.mobs.iter().filter(|m| !m.removed).count()
            + self.dropped.len()
            + self.orbs.len()
            + self.creatures.projectiles.len()
            + self.carts.len()
            + self.boats.len()
            + self.falling.len()
            + self.paintings.len()
            + self.item_frames.len()
            + self.armor_stands.len()
            + self.cushions.len()
            + self.tridents.len()
            + self.rockets.len()
            + self.tnts.len()
            + self.crystals.len()
            + self.breath_clouds.len()
            + self.ominous_spawners.len()
            + self.others.len()
            + self.bolts.len()
            + self.fangs.list.len()
            + usize::from(self.dragon.as_ref().is_some())
            + self.resident_entities.knots.len()
            + self.resident_entities.general.rows.len()
    }

    fn server_status(&self, state: &ServerState) -> Value {
        let millis = |nanos: u64| nanos as f64 / 1e6;
        let samples = self.clock.sorted_samples();
        // The percentiles `/tick query` prints (TickCommand.percentileToString).
        let at = |q: f64| {
            let i = ((samples.len() as f64 * q) as usize).min(samples.len().saturating_sub(1));
            samples.get(i).copied().map_or(0.0, millis)
        };
        let (players, max_players) = self.lan.as_ref().map_or((Vec::new(), 0), |h| {
            let players = h
                .hub
                .guests
                .iter()
                .filter(|g| g.participates_online())
                .map(|g| {
                    player_status(
                        &g.name,
                        g.uuid,
                        &g.address.ip().to_string(),
                        g.latency.load(Ordering::Relaxed),
                        &g.dimension,
                        g.position,
                    )
                })
                .collect();
            (players, h.hub.lan.shared.max_players())
        });
        let mut players: Vec<Value> = players;
        players.extend(self.away_status_players().map(|p| {
            player_status(
                &p.name,
                p.uuid,
                &p.address.ip().to_string(),
                p.latency.load(Ordering::Relaxed),
                &p.dimension,
                p.position,
            )
        }));
        // Parallel Tick: the setting, whether the next tick shares its work, and where Auto is.
        let (parallel_setting, parallel_on, parallel_auto) = horizon_client::parallel::status();
        json!({
            "tps": state.tps(),
            "target_tps": self.clock.rate(),
            "mspt": {
                "average": millis(self.clock.average_nanos()),
                "p50": at(0.5),
                "p95": at(0.95),
                "p99": at(0.99),
            },
            "players": players,
            "max_players": max_players,
            "chunks": self.world.chunks.len() + self.resident_totals(self.dim).0,
            "levels": self.status_levels(),
            "paused": state.paused,
            "parallel_tick": { "setting": parallel_setting, "on": parallel_on, "auto": parallel_auto },
        })
    }
}

fn view_center_json(uuid: &str, center: Option<(i32, i32)>) -> Value {
    json!({
        "uuid": uuid,
        "chunk": center.map(|(x, z)| [x, z]),
    })
}

fn view_center_set_reply(
    result: Result<(), ViewCenterRefusal>,
    uuid: &str,
    center: Option<(i32, i32)>,
) -> Value {
    match result {
        Ok(()) => {
            let mut reply = view_center_json(uuid, center);
            reply["ok"] = true.into();
            reply
        }
        Err(ViewCenterRefusal::NotOnline) => {
            json!({ "error": "the player is not online" })
        }
        Err(ViewCenterRefusal::OutOfRange) => {
            json!({ "error": "the view center is out of range" })
        }
    }
}

/// Reads the same package inventory as registration and the runtime Host.
fn server_mods() -> Value {
    let mods: Vec<_> = mod_api::__private::loaded_mods()
        .iter()
        .map(|package| json!({ "id": package.id(), "version": package.version() }))
        .collect();
    json!({ "mods": mods })
}

fn player_status(
    name: &str,
    uuid: u128,
    address: &str,
    ping_ms: i32,
    dimension: &str,
    position: [f64; 3],
) -> Value {
    json!({
        "name": name,
        "uuid": horizon_protocol::crypto::uuid_string(uuid),
        "address": address,
        "ping_ms": ping_ms,
        "dimension": dimension,
        "position": position,
    })
}

#[cfg(test)]
mod tests {
    use super::{player_status, server_mods};
    use serde_json::json;

    /// A server state with nothing in it, for a control request: lists in a folder of its own, no console input.
    fn bare_state() -> super::super::ServerState {
        use super::super::{BanList, IpBanList, Lists, OpList, SLOW_TICK_MS, WhiteList};
        use std::sync::{Arc, Mutex, mpsc};
        let dir =
            std::env::temp_dir().join(format!("horizon-control-console-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let lists = Lists {
            ops: OpList::new(dir.join("ops.json")),
            white: WhiteList::new(dir.join("whitelist.json")),
            bans: BanList::new(dir.join("banned-players.json")),
            ip_bans: IpBanList::new(dir.join("banned-ips.json")),
            use_whitelist: false,
            enforce_whitelist: false,
            op_level: 4,
            player_idle_timeout: 0,
            stop: false,
            autosave: true,
            whitelist_bypass: Vec::new(),
        };
        super::super::ServerState {
            lists: Arc::new(Mutex::new(lists)),
            console: mpsc::channel().1,
            empty_ticks: 0,
            empty_since: None,
            given_back: 0,
            released_at: std::time::Instant::now(),
            pause_when_empty_seconds: 0,
            ticks: Default::default(),
            paused: false,
            broadcast_console: false,
            broadcast_rcon: false,
            op_level: 4,
            report: None,
            memory_due: None,
            perf: horizon_client::server_perf::ServerPerf::new(0.0, SLOW_TICK_MS),
            perf_epoch: std::time::Instant::now(),
            horizon: horizon_client::server_perf::horizon_options(0, 0, false),
            view: (2, 2),
            max_players: 20,
            compression: 256,
            game_mode: 0,
            force_game_mode: false,
            virtual_operator: Default::default(),
        }
    }

    /// `horizon-server cmd` on a server whose `send_command_feedback` rule is off: the server console takes success
    /// feedback whatever the rule says (vanilla's console `acceptsSuccess` is always true), so a command that works
    /// answers, and one that fails still does.
    #[test]
    #[ignore = "daily"]
    fn a_control_console_request_gets_success_feedback_with_the_rule_off() {
        crate::game::native_guest_turn_tests::with_guests(|game| {
            use horizon_client::gamerules::vanilla::SEND_COMMAND_FEEDBACK;
            assert!(game.native_run_command("gamerule send_command_feedback false"));
            assert!(
                !game.ui.rules.bool_at(SEND_COMMAND_FEEDBACK),
                "the rule is off"
            );
            let mut state = bare_state();
            let (tx, _rx) = std::sync::mpsc::channel();
            let reply = game
                .control_console(&mut state, "time query gametime", &tx)
                .unwrap();
            let text = reply["output"].to_string();
            assert!(
                text.contains("The game time is"),
                "a success answers: {reply}"
            );
            let reply = game
                .control_console(&mut state, "gamerule nosuchrule", &tx)
                .unwrap();
            assert!(
                !reply["output"].as_array().unwrap().is_empty(),
                "a failure answers: {reply}"
            );
        });
    }

    /// A view-center control request converts world block coordinates to the player's chunk
    /// streaming center, while the player record stays put.
    #[test]
    #[ignore = "daily"]
    fn control_view_center_sets_queries_and_clears_chunk_coordinates() {
        crate::game::native_guest_turn_tests::with_guests(|game| {
            let uuid = horizon_protocol::crypto::uuid_string(12);
            let query = game.player_request("view-center", &uuid);
            assert_eq!(query["ok"], true);
            assert_eq!(query["uuid"], uuid);
            assert_eq!(query["chunk"], json!(null));

            let set = game.player_request("view-center", &format!("{uuid} 31.9 -0.1"));
            assert_eq!(set["ok"], true);
            assert_eq!(set["uuid"], uuid);
            assert_eq!(set["chunk"], json!([1, -1]));
            assert_eq!(
                game.lan.as_ref().unwrap().hub.view_center(12),
                Some((1, -1))
            );
            let guest = &game.lan.as_ref().unwrap().hub.guests[0];
            assert_eq!(guest.uuid, 12);
            assert_eq!(guest.position, [3.0, 64.0, 5.0]);

            let query = game.control_view_center(&uuid);
            assert_eq!(query["chunk"], json!([1, -1]));
            let clear = game.player_request("view-center", &format!("{uuid} off"));
            assert_eq!(clear["ok"], true);
            assert_eq!(clear["chunk"], json!(null));
            assert_eq!(game.lan.as_ref().unwrap().hub.view_center(12), None);

            assert_eq!(
                game.control_view_center(&format!("{uuid} NaN 0"))["error"],
                "view center coordinates must be finite"
            );
            assert_eq!(
                game.control_view_center(&format!("{uuid} 30000016 0"))["error"],
                "the view center is out of range"
            );
            let offline = horizon_protocol::crypto::uuid_string(99);
            assert_eq!(
                game.control_view_center(&format!("{offline} 0 0"))["error"],
                "the player is not online"
            );
        });
    }

    #[test]
    fn server_mods_uses_canonical_inventory_order() {
        mod_platform::__private::with_test_packages(&["second", "first"], || {
            assert_eq!(
                server_mods(),
                json!({"mods": [
                    {"id": "second", "version": "1"},
                    {"id": "first", "version": "1"},
                ]})
            );
        });
        mod_platform::__private::with_test_packages(&[], || {
            assert_eq!(server_mods(), json!({"mods": []}));
        });
    }

    #[test]
    fn player_status_includes_coordinates() {
        assert_eq!(
            player_status(
                "Alex",
                1,
                "203.0.113.7",
                42,
                "minecraft:the_nether",
                [1.5, 64.0, -2.25]
            ),
            json!({
                "name": "Alex",
                "uuid": "00000000-0000-0000-0000-000000000001",
                "address": "203.0.113.7",
                "ping_ms": 42,
                "dimension": "minecraft:the_nether",
                "position": [1.5, 64.0, -2.25],
            })
        );
    }
}

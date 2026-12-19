//! Dedicated-server virtual operator (`[virtual_operator]` in `server.toml`, console-only `vop`).
//!
//! Lets server operators drive player-scoped third-party/closed-source mod commands and chest menus
//! from the dedicated console, RCON, or `horizon-server cmd` without keeping a real Mojang account
//! connected. Disabled by default (`enabled = false`).

use super::{ServerState, log};
use crate::game::{Dim, Game};
use horizon_client::{
    lan::{guest::Guest, menu::Slots, virtual_op::CaptureSink},
    motion::PlayerMotion,
};
use horizon_core::geometry::Vec3;
use horizon_protocol::{crypto::uuid_string, packets::play};
use horizon_server_files::virtual_operator::VirtualOperatorConfig;
use serde::Deserialize;
use std::sync::Arc;

/// Validated runtime settings loaded from `server.toml`'s `[virtual_operator]` section.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct VirtualOperatorSettings {
    pub enabled: bool,
    pub name: String,
    pub uuid: u128,
    pub log_capacity: usize,
}

impl Default for VirtualOperatorSettings {
    fn default() -> Self {
        let cfg = VirtualOperatorConfig::default();
        let uuid = cfg
            .check()
            .expect("default virtual_operator config is valid");
        Self {
            enabled: false,
            name: cfg.name,
            uuid,
            log_capacity: cfg.log_capacity,
        }
    }
}

#[derive(Default, Deserialize)]
struct TomlFile {
    #[serde(default)]
    virtual_operator: VirtualOperatorConfig,
}

/// Parses `[virtual_operator]` from `server.toml` text; absent section keeps it disabled.
pub(super) fn parse_settings(text: &str) -> Result<VirtualOperatorSettings, String> {
    let parsed: TomlFile = toml::from_str(text).map_err(|e| e.to_string())?;
    let cfg = parsed.virtual_operator;
    let uuid = cfg.check()?;
    Ok(VirtualOperatorSettings {
        enabled: cfg.enabled,
        name: cfg.name,
        uuid,
        log_capacity: cfg.log_capacity,
    })
}

/// Loads `[virtual_operator]` from `server.toml` in the server working directory.
/// Missing file or parse error leaves it safely disabled.
pub(super) fn load_settings() -> VirtualOperatorSettings {
    let Ok(text) = std::fs::read_to_string("server.toml") else {
        return VirtualOperatorSettings::default();
    };
    match parse_settings(&text) {
        Ok(settings) => {
            if settings.enabled {
                log(
                    "INFO",
                    &format!(
                        "Virtual operator enabled as {} ({}) (server.toml [virtual_operator]; enabled = false turns it off)",
                        settings.name,
                        uuid_string(settings.uuid)
                    ),
                );
            }
            settings
        }
        Err(e) => {
            log(
                "WARN",
                &format!("server.toml: {e}; virtual operator stays off"),
            );
            VirtualOperatorSettings::default()
        }
    }
}

/// Parsed console-only `vop ...` subcommand.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum Command {
    Status,
    Spawn {
        dimension: Option<String>,
        position: Option<[f64; 3]>,
    },
    Despawn,
    Pos {
        position: [f64; 3],
        dimension: Option<String>,
    },
    Run {
        command: String,
    },
    Menu,
    Click {
        slot: i16,
        button: i8,
        mode: i32,
    },
    Close,
    Log {
        limit: usize,
    },
    LogClear,
}

pub(super) const USAGE: &str = "vop <status | spawn [dim] [x y z] | despawn | pos <x> <y> <z> [dim] | run <command> | menu | click <slot> [button] [mode] | close | log [count|clear]>";

fn parse_coords(x: &str, y: &str, z: &str) -> Result<[f64; 3], String> {
    let coords = [
        x.parse::<f64>().map_err(|_| format!("invalid x: {x:?}"))?,
        y.parse::<f64>().map_err(|_| format!("invalid y: {y:?}"))?,
        z.parse::<f64>().map_err(|_| format!("invalid z: {z:?}"))?,
    ];
    if !coords.iter().all(|v| v.is_finite()) {
        return Err("coordinates must be finite numbers".into());
    }
    Ok(coords)
}

/// Parses everything after the leading `vop` keyword (keeping raw spacing for `vop run`).
pub(super) fn parse_command(after_vop: &str) -> Result<Command, String> {
    let trimmed = after_vop.trim();
    if trimmed.is_empty() {
        return Err(USAGE.into());
    }
    let (sub, rest_raw) = match trimmed.find(char::is_whitespace) {
        Some(idx) => (&trimmed[..idx], trimmed[idx..].trim_start()),
        None => (trimmed, ""),
    };
    let words: Vec<&str> = rest_raw.split_whitespace().collect();
    match sub {
        "status" if words.is_empty() => Ok(Command::Status),
        "despawn" if words.is_empty() => Ok(Command::Despawn),
        "menu" if words.is_empty() => Ok(Command::Menu),
        "close" if words.is_empty() => Ok(Command::Close),
        "spawn" => match words.as_slice() {
            [] => Ok(Command::Spawn {
                dimension: None,
                position: None,
            }),
            [dim] => Ok(Command::Spawn {
                dimension: Some((*dim).to_owned()),
                position: None,
            }),
            [x, y, z] => Ok(Command::Spawn {
                dimension: None,
                position: Some(parse_coords(x, y, z)?),
            }),
            [dim, x, y, z] => Ok(Command::Spawn {
                dimension: Some((*dim).to_owned()),
                position: Some(parse_coords(x, y, z)?),
            }),
            _ => Err("usage: vop spawn [dimension] [x y z]".into()),
        },
        "pos" => match words.as_slice() {
            [x, y, z] => Ok(Command::Pos {
                position: parse_coords(x, y, z)?,
                dimension: None,
            }),
            [x, y, z, dim] => Ok(Command::Pos {
                position: parse_coords(x, y, z)?,
                dimension: Some((*dim).to_owned()),
            }),
            _ => Err("usage: vop pos <x> <y> <z> [dimension]".into()),
        },
        "run" => {
            let cmd = rest_raw.strip_prefix('/').unwrap_or(rest_raw).trim();
            if cmd.is_empty() {
                return Err("usage: vop run <command>".into());
            }
            Ok(Command::Run {
                command: cmd.to_owned(),
            })
        }
        "click" => match words.as_slice() {
            [slot] => Ok(Command::Click {
                slot: slot
                    .parse::<i16>()
                    .map_err(|_| format!("invalid slot: {slot:?}"))?,
                button: 0,
                mode: 0,
            }),
            [slot, button] => Ok(Command::Click {
                slot: slot
                    .parse::<i16>()
                    .map_err(|_| format!("invalid slot: {slot:?}"))?,
                button: button
                    .parse::<i8>()
                    .map_err(|_| format!("invalid button: {button:?}"))?,
                mode: 0,
            }),
            [slot, button, mode] => Ok(Command::Click {
                slot: slot
                    .parse::<i16>()
                    .map_err(|_| format!("invalid slot: {slot:?}"))?,
                button: button
                    .parse::<i8>()
                    .map_err(|_| format!("invalid button: {button:?}"))?,
                mode: mode
                    .parse::<i32>()
                    .map_err(|_| format!("invalid mode: {mode:?}"))?,
            }),
            _ => Err("usage: vop click <slot> [button] [mode]".into()),
        },
        "log" => match words.as_slice() {
            [] => Ok(Command::Log { limit: 20 }),
            ["clear"] => Ok(Command::LogClear),
            [n] => {
                let limit = n
                    .parse::<usize>()
                    .map_err(|_| format!("invalid count: {n:?}"))?;
                if limit == 0 {
                    return Err("count must be at least 1".into());
                }
                Ok(Command::Log { limit })
            }
            _ => Err("usage: vop log [count | clear]".into()),
        },
        _ => Err(USAGE.into()),
    }
}

/// Normalizes a dimension token (`overworld` -> `minecraft:overworld`, or explicit `ns:path`).
fn normalize_dimension(raw: &str) -> String {
    if raw.contains(':') {
        raw.to_owned()
    } else {
        format!("minecraft:{raw}")
    }
}

/// Human-readable vanilla game-mode label for `vop status`.
fn game_mode_name(mode: i32) -> &'static str {
    match mode {
        0 => "survival",
        1 => "creative",
        2 => "adventure",
        3 => "spectator",
        _ => "unknown",
    }
}

/// Checks whether spawning a virtual operator with `(uuid, name)` would collide with any
/// existing guest row (placed, connecting/unplaced, held, or fake) or any player held by
/// another region hub in the shared roster.
fn find_vop_collision<'a>(
    guests: impl IntoIterator<Item = (u128, &'a str)>,
    roster_others: impl IntoIterator<Item = (u128, Option<&'a str>)>,
    uuid: u128,
    name: &str,
) -> Option<String> {
    for (peer_uuid, peer_name) in guests {
        if peer_uuid == uuid || peer_name.eq_ignore_ascii_case(name) {
            return Some(format!("{peer_name} ({})", uuid_string(peer_uuid)));
        }
    }
    for (peer_uuid, peer_name) in roster_others {
        if peer_uuid == uuid || peer_name.is_some_and(|n| n.eq_ignore_ascii_case(name)) {
            let label = peer_name.unwrap_or("<unknown>");
            return Some(format!("{label} ({})", uuid_string(peer_uuid)));
        }
    }
    None
}

fn format_vop_status(vop: &Guest, log_capacity: usize, retained: usize, dropped: u64) -> String {
    let menu = match &vop.menu {
        Some(m) => format!(
            "open(window={}, type={}, slots={})",
            m.window, m.registry_id, m.size
        ),
        None => "none".into(),
    };
    format!(
        "[vop] active name={} uuid={} dim={} pos=({:.2}, {:.2}, {:.2}) perm={} mode={} health={:.1} dead={} kicked={} menu={} log={}/{} (dropped={})",
        vop.name,
        uuid_string(vop.uuid),
        vop.dimension.as_str(),
        vop.position[0],
        vop.position[1],
        vop.position[2],
        vop.permission,
        game_mode_name(vop.game_mode),
        vop.health,
        vop.dead,
        vop.disconnect_pending,
        menu,
        retained,
        log_capacity,
        dropped
    )
}

impl Game<'_> {
    /// Handles the console-only `vop` command. Never exposed in the Brigadier tree or to players.
    pub(super) fn console_vop(&mut self, state: &ServerState, raw_line: &str) {
        let cfg = &state.virtual_operator;
        if !cfg.enabled {
            log(
                "INFO",
                "Virtual operator is disabled (set [virtual_operator] enabled = true in server.toml)",
            );
            return;
        }
        let after = raw_line
            .trim_start()
            .strip_prefix("vop")
            .unwrap_or_default();
        let command = match parse_command(after) {
            Ok(cmd) => cmd,
            Err(msg) => {
                log("INFO", &msg);
                return;
            }
        };
        match command {
            Command::Status => self.vop_status(cfg),
            Command::Spawn {
                dimension,
                position,
            } => self.vop_spawn(cfg, dimension.as_deref(), position),
            Command::Despawn => self.vop_despawn(),
            Command::Pos {
                position,
                dimension,
            } => self.vop_pos(position, dimension.as_deref()),
            Command::Run { command } => self.vop_run(cfg, &command),
            Command::Menu => self.vop_menu(),
            Command::Click { slot, button, mode } => self.vop_click(slot, button, mode),
            Command::Close => self.vop_close(),
            Command::Log { limit } => self.vop_log(limit),
            Command::LogClear => self.vop_log_clear(),
        }
    }

    /// Cleanly despawns any active virtual operator without broadcasting or saving playerdata.
    pub(super) fn despawn_virtual_operator(&mut self) -> bool {
        let Some(conn) = self
            .lan
            .as_ref()
            .and_then(|host| host.hub.virtual_operator())
            .map(|g| g.conn)
        else {
            return false;
        };
        if let Some(host) = self.lan.as_mut() {
            // Mark leaving before firing `menu_closed` so a close hook cannot reopen a replacement
            // menu on the despawning virtual operator.
            if let Some(i) = host
                .hub
                .guests
                .iter()
                .position(|g| g.conn == conn && g.is_virtual_operator())
            {
                host.hub.guests.update(i, |g| g.disconnect_pending = true);
            }
            host.hub.close_container(conn);
        }
        self.run_native_menu_events();
        let removed = self.with_lan_lifted(|game, host| {
            let index = host
                .hub
                .guests
                .iter()
                .position(|g| g.conn == conn && g.is_virtual_operator())?;
            let guest = host.hub.guests.remove(index);
            game.cleanup_fake_player(host, &guest);
            Some(guest.uuid)
        });
        if let Some(Some(uuid)) = removed {
            self.forget_node_answers(Some(uuid));
            true
        } else {
            false
        }
    }

    fn default_vop_spawn_pos(&self) -> [f64; 3] {
        self.level.spawn.unwrap_or([0.5, 64.0, 0.5])
    }

    fn ensure_vop_spawned(
        &mut self,
        cfg: &VirtualOperatorSettings,
        dimension: Option<&str>,
        position: Option<[f64; 3]>,
    ) -> Result<(u32, Arc<CaptureSink>, bool), String> {
        if !self.lan_guest_swaps.is_empty() {
            return Err("cannot spawn virtual operator inside an active player turn".into());
        }
        let existing_state = self
            .lan
            .as_ref()
            .and_then(|host| host.hub.virtual_operator())
            .map(|g| {
                (
                    g.conn,
                    g.dead,
                    g.disconnect_pending,
                    g.sender.virtual_sink().cloned(),
                )
            });
        if let Some((conn, dead, kicked, sink)) = existing_state {
            if !dead && !kicked {
                let sink =
                    sink.ok_or_else(|| "virtual operator is missing its capture sink".to_owned())?;
                return Ok((conn, sink, false));
            }
            // Never keep running commands on a dead or kicked virtual operator: replace it
            // cleanly with a fresh healthy actor.
            let reason = if kicked { "kicked" } else { "dead" };
            let _ = self.despawn_virtual_operator();
            log(
                "INFO",
                &format!("[vop] replacing {reason} virtual operator with a fresh actor"),
            );
        }

        let dim_id = dimension
            .map(normalize_dimension)
            .unwrap_or_else(|| "minecraft:overworld".to_owned());
        if !Dim::exists(&dim_id) {
            return Err(format!("unknown dimension: {dim_id}"));
        }
        let pos = position.unwrap_or_else(|| self.default_vop_spawn_pos());

        if self
            .level
            .player_uuid
            .map(horizon_client::lan::playerdata::ints_uuid)
            == Some(cfg.uuid)
        {
            return Err("virtual operator UUID collides with the local owner UUID".into());
        }
        let (lang, collision) = {
            let Some(host) = self.lan.as_ref() else {
                return Err("network hub is not running".into());
            };
            let away = host
                .hub
                .lan
                .shared
                .roster_others(|c| host.hub.guest(c).is_some());
            let collision = find_vop_collision(
                host.hub.guests.iter().map(|g| (g.uuid, g.name.as_str())),
                away.iter().map(|e| (e.uuid, e.info.name.as_deref())),
                cfg.uuid,
                &cfg.name,
            );
            let lang = host
                .hub
                .lan
                .shared
                .config
                .log
                .as_ref()
                .map(|l| Arc::clone(&l.lang));
            (lang, collision)
        };
        if let Some(peer) = collision {
            return Err(format!(
                "cannot spawn virtual operator: collides with active player {peer}"
            ));
        }

        let entity_u32 = self
            .next_entity
            .checked_add(1)
            .ok_or_else(|| "entity id space exhausted".to_owned())?;
        let motion = PlayerMotion::new(self.motion, Vec3::new(pos[0], pos[1], pos[2]))
            .map_err(|e| format!("could not initialize virtual operator body: {e}"))?;
        let sink = Arc::new(CaptureSink::new(cfg.log_capacity, lang));

        let Some(host) = self.lan.as_mut() else {
            return Err("network hub is not running".into());
        };
        let conn = host
            .hub
            .lan
            .shared
            .next_id()
            .ok_or_else(|| "connection id space exhausted".to_owned())?;
        let guest = Guest::virtual_operator(
            conn,
            cfg.uuid,
            cfg.name.clone(),
            entity_u32 as i32,
            (dim_id, pos),
            Some(motion),
            Arc::clone(&sink),
        );
        host.hub.guests.push(guest);
        host.play
            .insert(conn, crate::game::lan_actions::GuestPlay::default());
        self.next_entity = entity_u32;
        Ok((conn, sink, true))
    }

    /// Immediately despawns the virtual operator if a command or menu hook kicked or killed it,
    /// so it never lingers as a zombie (even while the server is paused when empty).
    fn cleanup_vop_if_terminated(&mut self, conn: u32) {
        let state = self
            .lan
            .as_ref()
            .and_then(|host| host.hub.guest(conn))
            .filter(|g| g.is_virtual_operator())
            .map(|g| (g.disconnect_pending, g.dead));
        let reason = match state {
            Some((true, _)) => Some("kicked"),
            Some((_, true)) => Some("died"),
            _ => None,
        };
        if let Some(reason) = reason
            && self.despawn_virtual_operator()
        {
            log("INFO", &format!("[vop] despawned ({reason})"));
        }
    }

    fn vop_status(&self, cfg: &VirtualOperatorSettings) {
        let Some(vop) = self
            .lan
            .as_ref()
            .and_then(|host| host.hub.virtual_operator())
        else {
            log(
                "INFO",
                &format!(
                    "[vop] inactive (configured as {} / {})",
                    cfg.name,
                    uuid_string(cfg.uuid)
                ),
            );
            return;
        };
        let (retained, dropped) = vop
            .sender
            .virtual_sink()
            .map_or((0, 0), |s| (s.len(), s.dropped()));
        log(
            "INFO",
            &format_vop_status(vop, cfg.log_capacity, retained, dropped),
        );
    }

    fn vop_spawn(
        &mut self,
        cfg: &VirtualOperatorSettings,
        dimension: Option<&str>,
        position: Option<[f64; 3]>,
    ) {
        match self.ensure_vop_spawned(cfg, dimension, position) {
            Ok((_, _, true)) => {
                if let Some(vop) = self
                    .lan
                    .as_ref()
                    .and_then(|host| host.hub.virtual_operator())
                {
                    log(
                        "INFO",
                        &format!(
                            "[vop] spawned {} ({}) in {} at ({:.2}, {:.2}, {:.2})",
                            vop.name,
                            uuid_string(vop.uuid),
                            vop.dimension.as_str(),
                            vop.position[0],
                            vop.position[1],
                            vop.position[2]
                        ),
                    );
                }
            }
            Ok((_, _, false)) => {
                log(
                    "INFO",
                    "[vop] already active (use 'vop pos' to move or 'vop despawn' to remove)",
                );
            }
            Err(e) => log("WARN", &format!("[vop] {e}")),
        }
    }

    fn vop_despawn(&mut self) {
        let sink_before = self
            .lan
            .as_ref()
            .and_then(|host| host.hub.virtual_operator())
            .and_then(|g| g.sender.virtual_sink().cloned())
            .map(|sink| {
                let seq = sink.next_seq();
                (sink, seq)
            });
        if self.despawn_virtual_operator() {
            if let Some((sink, seq_before)) = sink_before {
                for event in sink.since(seq_before) {
                    log("INFO", &event.kind.format_line());
                }
            }
            log("INFO", "[vop] despawned");
        } else {
            log("INFO", "[vop] not active");
        }
    }

    fn vop_pos(&mut self, position: [f64; 3], dimension: Option<&str>) {
        let new_dim = match dimension {
            Some(raw) => {
                let norm = normalize_dimension(raw);
                if !Dim::exists(&norm) {
                    log("WARN", &format!("[vop] unknown dimension: {norm}"));
                    return;
                }
                Some(norm)
            }
            None => None,
        };
        let Some(host) = self.lan.as_mut() else {
            log("WARN", "[vop] network hub is not running");
            return;
        };
        let Some(index) = host
            .hub
            .guests
            .iter()
            .position(|g| g.placed && g.is_virtual_operator())
        else {
            log("INFO", "[vop] not active (run 'vop spawn' first)");
            return;
        };
        let dim_str = host.hub.guests.update(index, |g| {
            g.position = position;
            g.last_reported.0 = position;
            if let Some(motion) = g.motion.as_deref_mut() {
                motion.position = Vec3::new(position[0], position[1], position[2]);
            }
            if let Some(dim) = new_dim {
                g.dimension = dim.into();
            }
            g.dimension.as_str().to_owned()
        });
        log(
            "INFO",
            &format!(
                "[vop] moved to {} ({:.2}, {:.2}, {:.2})",
                dim_str, position[0], position[1], position[2]
            ),
        );
    }

    fn vop_run(&mut self, cfg: &VirtualOperatorSettings, command: &str) {
        let (conn, sink, _) = match self.ensure_vop_spawned(cfg, None, None) {
            Ok(v) => v,
            Err(e) => {
                log("WARN", &format!("[vop] {e}"));
                return;
            }
        };
        let seq_before = sink.next_seq();
        let vop_dim = self
            .lan
            .as_ref()
            .and_then(|host| host.hub.guest(conn))
            .map(|g| Dim::from_name(g.dimension))
            .unwrap_or(Dim::Overworld);
        let back = if self.dim != vop_dim {
            let prev = self.dim;
            if let Err(e) = self.enter_level(vop_dim) {
                log(
                    "WARN",
                    &format!("[vop] could not enter dimension {}: {e}", vop_dim.id()),
                );
                return;
            }
            Some(prev)
        } else {
            None
        };

        // Route through the exact real guest command path (PlayerCommand hooks, /list, native
        // mod commands, and vanilla Brigadier commands) and execute queued entries for `conn`
        // synchronously so console/RCON/control API callers get immediate captured output.
        let gathers_before = self.regions.tasks.pending_gathers_len();
        let accepted = self.guest_command(conn, command, None);
        let mut ran_any = false;
        let mut all_ok = accepted;
        loop {
            let next = self.lan.as_mut().and_then(|host| {
                let pos = host.commands.iter().position(|c| c.conn == conn)?;
                Some(host.commands.remove(pos))
            });
            let Some(queued) = next else {
                break;
            };
            ran_any = true;
            match self.run_guest_command_told(queued) {
                Some((ok, _)) => all_ok = all_ok && ok,
                None => all_ok = false,
            }
        }
        self.run_native_menu_events();

        if let Some(back) = back {
            let _ = self.enter_level(back);
        }

        let pending_regions = self.regions.tasks.pending_gathers_len() > gathers_before;
        // Run terminal cleanup before reading the sink so any `menu_closed` hook output emitted
        // during despawn is still delivered to the caller.
        self.cleanup_vop_if_terminated(conn);
        let captured = sink.since(seq_before);
        if captured.is_empty() {
            if !accepted {
                log("INFO", "[vop] (canceled, no output)");
            } else if pending_regions {
                log(
                    "INFO",
                    "[vop] (pending in worker region; run 'vop log' to read output)",
                );
            } else {
                let status = if !ran_any || all_ok { "ok" } else { "failed" };
                log("INFO", &format!("[vop] ({status}, no output)"));
            }
        } else {
            for event in captured {
                log("INFO", &event.kind.format_line());
            }
            if pending_regions {
                log(
                    "INFO",
                    "[vop] (pending in worker region; run 'vop log' to read output)",
                );
            }
        }
    }

    fn vop_menu(&self) {
        let Some(vop) = self
            .lan
            .as_ref()
            .and_then(|host| host.hub.virtual_operator())
        else {
            log("INFO", "[vop] not active");
            return;
        };
        let Some(menu) = &vop.menu else {
            log("INFO", "[vop:menu] no open menu");
            return;
        };
        log(
            "INFO",
            &format!(
                "[vop:menu] window={} type={} slots={} native={}",
                menu.window,
                menu.registry_id,
                menu.size,
                menu.slots == Slots::Native
            ),
        );
        if menu.slots == Slots::Native {
            let mut shown = 0usize;
            for (idx, stack) in vop.native_menu.iter().enumerate() {
                if let Some(item) = stack {
                    shown += 1;
                    log(
                        "INFO",
                        &format!("[vop:slot] {idx}: {} x{}", item.item, item.count),
                    );
                }
            }
            if shown == 0 {
                log("INFO", "[vop:menu] (all slots empty)");
            }
        }
    }

    fn vop_click(&mut self, slot: i16, button: i8, mode: i32) {
        let Some((conn, dead, kicked, spectator, menu_window, is_native, sink)) = self
            .lan
            .as_ref()
            .and_then(|host| host.hub.virtual_operator())
            .and_then(|g| {
                let sink = g.sender.virtual_sink()?.clone();
                let (window, is_native) = match g.menu.as_ref() {
                    Some(m) => (Some(m.window), m.slots == Slots::Native),
                    None => (None, false),
                };
                Some((
                    g.conn,
                    g.dead,
                    g.disconnect_pending,
                    g.spectator(),
                    window,
                    is_native,
                    sink,
                ))
            })
        else {
            log("INFO", "[vop:menu] no open menu to click");
            return;
        };
        if dead || kicked {
            let why = if kicked { "kicked" } else { "dead" };
            log(
                "WARN",
                &format!("[vop:menu] virtual operator is {why}; run 'vop despawn' or 'vop spawn'"),
            );
            return;
        }
        let Some(window) = menu_window else {
            log("INFO", "[vop:menu] no open menu to click");
            return;
        };
        if spectator {
            log(
                "WARN",
                "[vop:menu] cannot click while in spectator mode (run 'vop run gamemode creative @s')",
            );
            return;
        }
        if !is_native {
            log(
                "WARN",
                "[vop:menu] click is only supported for native mod menus",
            );
            return;
        }
        let seq_before = sink.next_seq();
        let click = play::ContainerClick {
            container: window,
            state: 0,
            slot,
            button,
            input: mode,
            changed: Vec::new(),
            carried: None,
        };
        if let Some(host) = self.lan.as_mut() {
            let _ = host.hub.prepare_click(conn, &click, &self.world);
        }
        self.run_native_menu_events();
        // Run terminal cleanup before reading the sink so any `menu_closed` hook output emitted
        // during despawn is still delivered to the caller.
        self.cleanup_vop_if_terminated(conn);
        let captured = sink.since(seq_before);
        if captured.is_empty() {
            log(
                "INFO",
                &format!(
                    "[vop:menu] clicked window={window} slot={slot} button={button} mode={mode}"
                ),
            );
        } else {
            for event in captured {
                log("INFO", &event.kind.format_line());
            }
        }
    }

    fn vop_close(&mut self) {
        let Some((conn, window, sink)) = self
            .lan
            .as_ref()
            .and_then(|host| host.hub.virtual_operator())
            .and_then(|g| {
                let menu = g.menu.as_ref()?;
                let sink = g.sender.virtual_sink()?.clone();
                Some((g.conn, menu.window, sink))
            })
        else {
            log("INFO", "[vop:menu] no open menu");
            return;
        };
        let seq_before = sink.next_seq();
        if let Some(host) = self.lan.as_mut() {
            host.hub.close_container(conn);
        }
        self.run_native_menu_events();
        let captured = sink.since(seq_before);
        if captured.is_empty() {
            log("INFO", &format!("[vop:menu] closed window={window}"));
        } else {
            for event in captured {
                log("INFO", &event.kind.format_line());
            }
        }
    }

    fn vop_log(&self, limit: usize) {
        let Some(sink) = self
            .lan
            .as_ref()
            .and_then(|host| host.hub.virtual_operator())
            .and_then(|g| g.sender.virtual_sink())
        else {
            log("INFO", "[vop] not active");
            return;
        };
        let events = sink.recent(limit);
        if events.is_empty() {
            log("INFO", "[vop:log] (empty)");
            return;
        }
        for event in events {
            log(
                "INFO",
                &format!("#{} {}", event.seq, event.kind.format_line()),
            );
        }
    }

    fn vop_log_clear(&self) {
        let Some(sink) = self
            .lan
            .as_ref()
            .and_then(|host| host.hub.virtual_operator())
            .and_then(|g| g.sender.virtual_sink())
        else {
            log("INFO", "[vop] not active");
            return;
        };
        sink.clear();
        log("INFO", "[vop:log] cleared");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_settings_defaults_to_disabled_and_validates() {
        let default = parse_settings("").unwrap();
        assert!(!default.enabled);
        assert_eq!(default.name, "VirtualOp");
        assert_eq!(default.log_capacity, 256);

        let enabled = parse_settings(
            "[virtual_operator]\nenabled = true\nname = \"OpsConsole\"\nlog_capacity = 64\n",
        )
        .unwrap();
        assert!(enabled.enabled);
        assert_eq!(enabled.name, "OpsConsole");
        assert_eq!(enabled.log_capacity, 64);

        assert!(
            parse_settings("[virtual_operator]\nenabled = true\nname = \"bad name\"\n").is_err()
        );
        assert!(parse_settings("[virtual_operator]\nlog_capacity = 4\n").is_err());
    }

    #[test]
    fn parse_command_covers_all_subcommands_and_preserves_run_spacing() {
        assert_eq!(parse_command("status").unwrap(), Command::Status);
        assert_eq!(parse_command("despawn").unwrap(), Command::Despawn);
        assert_eq!(parse_command("menu").unwrap(), Command::Menu);
        assert_eq!(parse_command("close").unwrap(), Command::Close);
        assert_eq!(
            parse_command("spawn").unwrap(),
            Command::Spawn {
                dimension: None,
                position: None,
            }
        );
        assert_eq!(
            parse_command("spawn the_nether 10 64 -5.5").unwrap(),
            Command::Spawn {
                dimension: Some("the_nether".into()),
                position: Some([10.0, 64.0, -5.5]),
            }
        );
        assert_eq!(
            parse_command("pos 1 2 3 minecraft:the_end").unwrap(),
            Command::Pos {
                position: [1.0, 2.0, 3.0],
                dimension: Some("minecraft:the_end".into()),
            }
        );
        assert_eq!(
            parse_command("run /plugin   say  hi  there").unwrap(),
            Command::Run {
                command: "plugin   say  hi  there".into(),
            }
        );
        assert_eq!(
            parse_command("click 13 1 0").unwrap(),
            Command::Click {
                slot: 13,
                button: 1,
                mode: 0,
            }
        );
        assert_eq!(parse_command("log").unwrap(), Command::Log { limit: 20 });
        assert_eq!(parse_command("log 5").unwrap(), Command::Log { limit: 5 });
        assert_eq!(parse_command("log clear").unwrap(), Command::LogClear);

        assert!(parse_command("").is_err());
        assert!(parse_command("run").is_err());
        assert!(parse_command("run /").is_err());
        assert!(parse_command("pos NaN 0 0").is_err());
        assert!(parse_command("log 0").is_err());
        assert!(parse_command("unknown").is_err());
    }

    #[test]
    fn find_vop_collision_checks_all_guests_and_away_roster_case_insensitively() {
        let vop_uuid = 0xAAAA_BBBBu128;
        // Exact UUID match on local guest (e.g. unplaced/connecting or fake row).
        assert!(find_vop_collision([(vop_uuid, "Other")], [], vop_uuid, "VirtualOp").is_some());
        // Case-insensitive name match on local guest.
        assert!(find_vop_collision([(0x1111, "virtualop")], [], vop_uuid, "VirtualOp").is_some());
        // UUID match on away/region-held roster entry.
        assert!(
            find_vop_collision([], [(vop_uuid, Some("FarPlayer"))], vop_uuid, "VirtualOp")
                .is_some()
        );
        // Case-insensitive name match on away/region-held roster entry.
        assert!(
            find_vop_collision([], [(0x2222, Some("VIRTUALOP"))], vop_uuid, "VirtualOp").is_some()
        );
        // Distinct guest & away player: no collision.
        assert!(
            find_vop_collision(
                [(0x1111, "Alice")],
                [(0x2222, Some("Bob"))],
                vop_uuid,
                "VirtualOp"
            )
            .is_none()
        );
    }

    #[test]
    fn format_vop_status_surfaces_gamemode_health_death_and_kick_state() {
        let sink = Arc::new(CaptureSink::new(32, None));
        let mut vop = Guest::virtual_operator(
            9001,
            0xDEAD_BEEFu128,
            "VirtualOp".into(),
            9002,
            ("minecraft:overworld".into(), [1.0, 64.0, -2.0]),
            None,
            sink,
        );
        let healthy = format_vop_status(&vop, 32, 0, 0);
        assert!(healthy.contains("mode=creative"));
        assert!(healthy.contains("health=20.0"));
        assert!(healthy.contains("dead=false"));
        assert!(healthy.contains("kicked=false"));

        vop.game_mode = 3;
        vop.health = 0.0;
        vop.dead = true;
        vop.disconnect_pending = true;
        let degraded = format_vop_status(&vop, 32, 1, 2);
        assert!(degraded.contains("mode=spectator"));
        assert!(degraded.contains("health=0.0"));
        assert!(degraded.contains("dead=true"));
        assert!(degraded.contains("kicked=true"));
    }

    #[test]
    #[ignore = "daily"]
    fn virtual_operator_runs_mod_commands_and_menus_while_hidden_from_world() {
        use super::super::{
            BanList, IpBanList, Lists, OpList, SLOW_TICK_MS, ServerState, WhiteList, capture_log,
        };
        use crate::game::api_values::TryIntoApi;
        use mod_api::{Command as ModCommand, Flow, Hooks, MenuReplace, ModEntry, ServerHost};
        use std::sync::{Arc, Mutex, mpsc};
        use std::time::Instant;

        type ClickLog = Arc<Mutex<Vec<(u128, i32, i32)>>>;
        type CloseLog = Arc<Mutex<Vec<(u128, i32)>>>;
        type DetachedSlot = Arc<Mutex<Option<mod_api::CommandReplyHandle>>>;

        struct Plugin {
            clicked: ClickLog,
            closed: CloseLog,
            detached: DetachedSlot,
        }

        #[mod_api::__subscriptions]
        impl Hooks for Plugin {
            fn register_commands(
                &self,
                _: &mut dyn ServerHost,
                event: &mut mod_api::RegisterCommandsEvent<'_>,
            ) {
                event.commands.extend([
                    ModCommand::new("vopcheck <msg:greedy_string>"),
                    ModCommand::new("vopmenu"),
                ]);
            }

            fn run_mod_command(
                &self,
                host: &mut dyn ServerHost,
                event: &mut mod_api::RunModCommandEvent<'_>,
            ) -> Flow {
                let Some(root) = event.command.literals.first().map(String::as_str) else {
                    return Flow::Continue;
                };
                if root != "vopcheck" && root != "vopmenu" {
                    return Flow::Continue;
                }
                let player = host
                    .players()
                    .acting_player()
                    .expect("virtual operator exposes acting_player");
                assert_eq!(player.is_fake(host), Some(false));
                assert_eq!(player.permission_level(host), Some(4));
                let name = player.name(host).unwrap_or_default();
                match root {
                    "vopcheck" => {
                        let msg = match event.command.argument("msg") {
                            Some(mod_api::CommandArgumentValue::String(s)) => s.as_str(),
                            _ => "",
                        };
                        assert!(
                            player
                                .tell(host, mod_api::Text::literal(format!("hello {name}: {msg}")))
                                .unwrap()
                        );
                        assert!(
                            player
                                .action_bar(host, mod_api::Text::literal("vop-bar"))
                                .unwrap()
                        );
                        if let Some(handle) = host.commands().detach_reply() {
                            *self.detached.lock().unwrap() = Some(handle);
                        }
                    }
                    "vopmenu" => {
                        let emerald = horizon_client::items::ItemStack::new("minecraft:emerald", 3)
                            .try_into_api()
                            .unwrap();
                        let _ = host
                            .open_menu(
                                player.uuid(),
                                1,
                                mod_api::Text::literal("Vop Panel"),
                                vec![Some(emerald)],
                                MenuReplace::InPlace,
                            )
                            .unwrap();
                    }
                    _ => {}
                }
                Flow::Cancel
            }

            fn menu_clicked(
                &self,
                host: &mut dyn ServerHost,
                event: &mut mod_api::MenuClickedEvent,
            ) {
                self.clicked
                    .lock()
                    .unwrap()
                    .push((event.uuid, event.window, event.slot));
                if let Some(pref) = host.player(event.uuid) {
                    let _ = pref.tell(
                        host,
                        mod_api::Text::literal(format!("clicked slot {}", event.slot)),
                    );
                }
            }

            fn menu_closed(
                &self,
                _host: &mut dyn ServerHost,
                event: &mut mod_api::MenuClosedEvent,
            ) {
                self.closed.lock().unwrap().push((event.uuid, event.window));
            }
        }

        let clicked: ClickLog = Arc::default();
        let closed: CloseLog = Arc::default();
        let detached: DetachedSlot = Arc::default();
        let plugin = Plugin {
            clicked: Arc::clone(&clicked),
            closed: Arc::clone(&closed),
            detached: Arc::clone(&detached),
        };
        mod_platform::testing::with_mods(
            vec![ModEntry::new("vop_test_plugin", Box::new(plugin))].into(),
            || {
                crate::game::native_guest_turn_tests::with_guests(|game| {
                    game.options.dedicated = Some(Vec::new());
                    game.build_registries();
                    game.register_native_commands();

                    let dir = std::env::temp_dir()
                        .join(format!("horizon-vop-test-{}", std::process::id()));
                    let _ = std::fs::create_dir_all(&dir);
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
                    let mut state = ServerState {
                        lists: Arc::new(Mutex::new(lists)),
                        console: mpsc::channel().1,
                        empty_ticks: 0,
                        empty_since: None,
                        given_back: 0,
                        released_at: Instant::now(),
                        pause_when_empty_seconds: 0,
                        ticks: Default::default(),
                        paused: false,
                        broadcast_console: false,
                        broadcast_rcon: false,
                        op_level: 4,
                        report: None,
                        memory_due: None,
                        perf: horizon_client::server_perf::ServerPerf::new(0.0, SLOW_TICK_MS),
                        perf_epoch: Instant::now(),
                        horizon: horizon_client::server_perf::horizon_options(
                            0,
                            horizon_client::lod_net::distance_property(None),
                            false,
                        ),
                        view: (2, 2),
                        max_players: 4,
                        compression: 256,
                        game_mode: 0,
                        force_game_mode: false,
                        virtual_operator: VirtualOperatorSettings::default(),
                    };

                    // Disabled by default: refuses and spawns nothing.
                    let disabled_out =
                        capture_log(|| game.console_vop(&state, "vop run vopcheck ping"));
                    assert!(disabled_out.iter().any(|l| l.contains("disabled")));
                    assert!(game.lan.as_ref().unwrap().hub.virtual_operator().is_none());

                    // Enable virtual operator.
                    state.virtual_operator.enabled = true;
                    let before_online = game.lan.as_ref().unwrap().hub.online_count();
                    let before_sleep = game.sleep_counts();

                    let out =
                        capture_log(|| game.console_vop(&state, "vop run /vopcheck alpha beta"));
                    assert!(
                        out.iter()
                            .any(|l| l.contains("[vop:chat] hello VirtualOp: alpha beta")),
                        "missing chat reply: {out:?}"
                    );
                    assert!(
                        out.iter().any(|l| l.contains("[vop:actionbar] vop-bar")),
                        "missing actionbar reply: {out:?}"
                    );

                    // Async detached reply arrives in CaptureSink after the command turn ended.
                    let handle = detached.lock().unwrap().take().expect("detached reply");
                    assert!(
                        game.native_reply_later(
                            handle,
                            horizon_client::text::Text::literal("async ok")
                        )
                        .is_ok()
                    );
                    let log_out = capture_log(|| game.console_vop(&state, "vop log 5"));
                    assert!(
                        log_out.iter().any(|l| l.contains("[vop:chat] async ok")),
                        "missing async reply: {log_out:?}"
                    );

                    // Invisibility invariants: online count, /list, online_players_named, IP bans, sleep counts unchanged.
                    assert_eq!(game.lan.as_ref().unwrap().hub.online_count(), before_online);
                    assert_eq!(game.sleep_counts(), before_sleep);
                    assert!(
                        game.lan
                            .as_ref()
                            .unwrap()
                            .hub
                            .online_players_named("VirtualOp")
                            .next()
                            .is_none()
                    );
                    assert_eq!(game.ip_ban_players("127.0.0.1").len(), before_online);
                    let list_text = horizon_protocol::text::plain(
                        &game.lan.as_ref().unwrap().hub.list_reply(false),
                        &Default::default(),
                    );
                    assert!(
                        !list_text.contains("VirtualOp"),
                        "leaked into /list: {list_text}"
                    );

                    // Open chest menu, inspect slots, click slot 0, then close.
                    let open_out = capture_log(|| game.console_vop(&state, "vop run vopmenu"));
                    assert!(
                        open_out
                            .iter()
                            .any(|l| l.contains("[vop:menu] opened") && l.contains("Vop Panel")),
                        "missing menu open event: {open_out:?}"
                    );
                    let inspect_out = capture_log(|| game.console_vop(&state, "vop menu"));
                    assert!(
                        inspect_out
                            .iter()
                            .any(|l| l.contains("minecraft:emerald x3")),
                        "missing menu slot: {inspect_out:?}"
                    );
                    let click_out = capture_log(|| game.console_vop(&state, "vop click 0"));
                    assert!(
                        click_out
                            .iter()
                            .any(|l| l.contains("[vop:chat] clicked slot 0")),
                        "missing click reply: {click_out:?}"
                    );
                    assert_eq!(clicked.lock().unwrap().len(), 1);

                    let close_out = capture_log(|| game.console_vop(&state, "vop close"));
                    assert!(close_out.iter().any(|l| l.contains("[vop:menu] closed")));
                    assert_eq!(closed.lock().unwrap().len(), 1);

                    // P1-4: gamemode surfaces in `vop status`, spectator refuses clicks cleanly.
                    let _ =
                        capture_log(|| game.console_vop(&state, "vop run gamemode spectator @s"));
                    let status_out = capture_log(|| game.console_vop(&state, "vop status"));
                    assert!(
                        status_out
                            .iter()
                            .any(|l| l.contains("mode=spectator") && l.contains("dead=false")),
                        "status missing gamemode/dead: {status_out:?}"
                    );
                    let _ = capture_log(|| game.console_vop(&state, "vop run vopmenu"));
                    let spec_click = capture_log(|| game.console_vop(&state, "vop click 0"));
                    assert!(
                        spec_click.iter().any(|l| l.contains("spectator mode")),
                        "spectator click should be refused clearly: {spec_click:?}"
                    );
                    let _ = capture_log(|| game.console_vop(&state, "vop close"));

                    // P1-2: advancement grants while vop is acting succeed and never queue public announcements.
                    let adv_out = capture_log(|| {
                        game.console_vop(
                            &state,
                            "vop run advancement grant @s only minecraft:story/mine_stone",
                        )
                    });
                    let mine_stone = game
                        .adv
                        .tree
                        .list
                        .iter()
                        .find(|a| a.id == "minecraft:story/mine_stone")
                        .expect("minecraft:story/mine_stone exists in advancement tree");
                    assert!(
                        game.lan
                            .as_ref()
                            .and_then(|h| h.hub.virtual_operator())
                            .is_some_and(|v| v.advancements.done(mine_stone)),
                        "expected advancement grant to succeed on virtual operator: {adv_out:?}"
                    );
                    assert!(
                        !adv_out.iter().any(|l| l.contains("System chat:")),
                        "vop advancement leaked into System chat: {adv_out:?}"
                    );
                    assert!(game.adv.announced.is_empty());

                    // P1-1 & P1-4: killing the vop suppresses death broadcast/logs and cleanly
                    // despawns it so it never lingers as a corpse.
                    let kill_out = capture_log(|| game.console_vop(&state, "vop run kill @s"));
                    assert!(
                        !kill_out.iter().any(|l| l.contains("System chat:")),
                        "vop death leaked into System chat: {kill_out:?}"
                    );
                    assert!(
                        kill_out.iter().any(|l| l.contains("despawned (died)")),
                        "vop death should auto-despawn cleanly: {kill_out:?}"
                    );
                    assert!(game.lan.as_ref().unwrap().hub.virtual_operator().is_none());

                    // P1-3: kicking the vop captures the disconnect reason and despawns cleanly.
                    let kick_out = capture_log(|| game.console_vop(&state, "vop run kick @s"));
                    assert!(
                        kick_out.iter().any(|l| l.contains("[vop:disconnect]")),
                        "missing disconnect capture: {kick_out:?}"
                    );
                    assert!(
                        kick_out.iter().any(|l| l.contains("despawned (kicked)")),
                        "kicked vop should auto-despawn cleanly: {kick_out:?}"
                    );
                    assert!(game.lan.as_ref().unwrap().hub.virtual_operator().is_none());

                    // P1-6: spawn refuses collision with an existing real guest's name.
                    let real_name = game
                        .lan
                        .as_ref()
                        .unwrap()
                        .hub
                        .online_players()
                        .next()
                        .map(|g| g.name.clone());
                    if let Some(real_name) = real_name {
                        let orig_name =
                            std::mem::replace(&mut state.virtual_operator.name, real_name);
                        let col_out = capture_log(|| game.console_vop(&state, "vop spawn"));
                        state.virtual_operator.name = orig_name;
                        assert!(
                            col_out
                                .iter()
                                .any(|l| l.contains("collides with active player")),
                            "expected spawn collision refusal: {col_out:?}"
                        );
                        assert!(game.lan.as_ref().unwrap().hub.virtual_operator().is_none());
                    }

                    // Respawn and despawn cleanly.
                    let _ = capture_log(|| game.console_vop(&state, "vop spawn"));
                    let despawn_out = capture_log(|| game.console_vop(&state, "vop despawn"));
                    assert!(despawn_out.iter().any(|l| l.contains("despawned")));
                    assert!(game.lan.as_ref().unwrap().hub.virtual_operator().is_none());
                    let _ = std::fs::remove_dir_all(&dir);
                });
            },
        );
    }
}

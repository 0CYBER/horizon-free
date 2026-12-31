// Included in dedicated/mod.rs to preserve its existing module scope.

/// The replies of the console's own handlers (`console_command`) that vanilla sends with `broadcast`
/// (`sendSuccess(..., true)`): the operators hear of them. The dispatcher's commands tell them
/// themselves (`Game::feedback`).
const BROADCAST: &[&str] = &[
    "commands.banip.info",
    "commands.banip.success",
    "commands.pardonip.success",
];

impl Game<'_> {
    pub(super) fn ban_ip_target(&self, target: &str) -> Option<String> {
        if target.parse::<std::net::IpAddr>().is_ok() {
            Some(target.to_owned())
        } else {
            self.lan
                .as_ref()
                .and_then(|h| {
                    h.hub
                        .guests
                        .iter()
                        .find(|g| g.participates_online() && g.name.eq_ignore_ascii_case(target))
                        .map(|g| g.address.ip().to_string())
                })
                .or_else(|| {
                    self.away_status_players()
                        .find(|p| p.name.eq_ignore_ascii_case(target))
                        .map(|p| p.address.ip().to_string())
                })
        }
    }

    /// Online players matching `ip` (canonical address), here and in resident worker regions.
    pub(super) fn ip_ban_player_names(&self, ip: &str) -> Vec<(u128, String)> {
        // By the canonical address, as the login check finds a ban: a client on
        // `::ffff:192.0.2.1` is on `192.0.2.1`.
        let Ok(ip) = ip.parse::<std::net::IpAddr>().map(|ip| ip.to_canonical()) else {
            return Vec::new();
        };
        let mut out: Vec<(u128, String)> = self.lan.as_ref().map_or_else(Vec::new, |h| {
            h.hub
                .guests
                .iter()
                .filter(|g| g.participates_online() && g.address.ip().to_canonical() == ip)
                .map(|g| (g.uuid, g.name.clone()))
                .collect()
        });
        for p in self.away_status_players() {
            if p.address.ip().to_canonical() == ip && !out.iter().any(|(uuid, _)| *uuid == p.uuid) {
                out.push((p.uuid, p.name.clone()));
            }
        }
        out
    }

    /// Network players `BanIpCommands` and the management service disconnect for an address.
    pub(super) fn ip_ban_players(&self, ip: &str) -> Vec<u128> {
        self.ip_ban_player_names(ip)
            .into_iter()
            .map(|(uuid, _)| uuid)
            .collect()
    }

    /// The players this game holds, idle longer than the timeout, are kicked: at the end of each tick of the
    /// server's own game and of every region. `PlayerList.tick` reads `MinecraftServer.playerIdleTimeout` every
    /// tick, so `/setidletimeout` changes it while the server runs.
    pub(in crate::game) fn kick_idle_players(&mut self) {
        // Every region asks every tick: no lock for it.
        let minutes = (self.regions.global.idle_minutes).load(std::sync::atomic::Ordering::Relaxed);
        if minutes > 0 {
            self.kick_idle(minutes);
        }
    }

    /// ServerGamePacketListenerImpl.tick: players idle longer than the
    /// timeout are kicked.
    pub(super) fn kick_idle(&mut self, minutes: i32) {
        let Some(host) = self.lan.as_mut() else {
            return;
        };
        let idle: Vec<u32> = host
            .hub
            .guests
            .iter()
            .filter(|g| {
                let idle_ticks = host.hub.ticks.saturating_sub(g.last_action_tick);
                g.participates_online() && idles_out(idle_ticks, minutes, g.won_game)
            })
            .map(|g| g.conn)
            .collect();
        for conn in idle {
            host.hub
                .kick(conn, translatable("multiplayer.disconnect.idling", &[]));
        }
    }

    /// Ops' permission levels for the hub (PlayerList.getProfilePermissions).
    pub(super) fn sync_ops(&mut self, lists: &Arc<Mutex<Lists>>) {
        let Some(host) = self.lan.as_mut() else {
            return;
        };
        host.hub.ops = lists
            .lock()
            .unwrap()
            .ops
            .entries()
            .iter()
            .map(|e| (e.user.id, e.level as u8))
            .collect();
        self.resend_commands_filtered();
        // The players of the other regions get their levels again too.
        self.server_lists_changed();
    }

    /// The mods' say on `user` getting the permission level `new` (0 for `deop`) in the
    /// operator list: true when one canceled it. The old level is the entry's, else 0.
    pub(super) fn permission_change(
        &mut self,
        lists: &Arc<Mutex<Lists>>,
        user: &NameAndId,
        new: i32,
    ) -> bool {
        let old = lists.lock().unwrap().ops.get(user).map_or(0, |e| e.level);
        let entity = self
            .lan
            .as_ref()
            .and_then(|h| {
                h.hub
                    .guests
                    .iter()
                    .find(|g| g.participates_online() && g.uuid == user.id)
            })
            .map(|g| g.entity_id);
        let mut cancel = false;
        self.native_permissions_changed(
            user.id,
            entity,
            &user.name,
            PermissionLevel::from_level(old),
            PermissionLevel::from_level(new),
            &mut cancel,
        );
        cancel
    }

    /// `Services.nameToIdCache().get(name)`: the user cache, else the profile
    /// service, else (offline) the offline player.
    pub(super) fn resolve_name(&self, name: &str) -> Option<NameAndId> {
        USER_CACHE.lock().unwrap().as_mut().and_then(|cache| {
            cache.get_by_name(name, |lower| {
                let found = profiles::find_by_name(&profiles::discovery_url(), lower);
                if found.is_none() {
                    log("WARN", &format!("Couldn't find profile with name: {lower}"));
                }
                found
            })
        })
    }

    pub(in crate::game) fn schedule_restart(&self, reason: &str) -> Text {
        if supervised()
            && let Some(host) = &self.lan
        {
            return host.hub.schedule_restart(reason);
        }
        Text::translate("horizon.commands.restart.unsupervised", &[])
    }

    /// MinecraftServer.sendSystemMessage: what the console is told; while
    /// the console runs a command, the replies vanilla broadcasts go to the
    /// operators too.
    fn console_reply(&mut self, text: Text) {
        log("INFO", &format!("System chat: {}", text.plain()));
        if self.console_broadcast.is_some()
            && text
                .translation_key()
                .is_some_and(|k| BROADCAST.contains(&k))
        {
            self.broadcast_to_admins(text);
        }
    }

    /// One console line, then the operators' share of its feedback.
    fn console_line(&mut self, state: &mut ServerState, line: &str) {
        self.console_line_telling(state, line, state.broadcast_console);
    }

    /// A console line that also ran in other regions (region_scatter.rs) is told once they have answered:
    /// the lines of the regions where it did something, or the console's own failure. `output` is what the line
    /// logged meanwhile and `reply` where the answer goes (the control socket's request), if it came from there.
    pub(in crate::game) fn hold_console_scatter(
        &mut self,
        output: Vec<String>,
        reply: Option<std::sync::mpsc::Sender<String>>,
    ) -> bool {
        let Some((scattered, local)) = self.regions.console_scattered.take() else {
            return false;
        };
        self.regions.tasks.gather(
            scattered,
            local,
            Box::new(move |_game, local, got| {
                let mut output = output;
                for line in crate::game::region_tasks::merged_lines(local, got) {
                    output.push(line.plain());
                    // The dispatchers told the operators already: the console only logs.
                    log("INFO", &format!("System chat: {}", line.plain()));
                }
                if let Some(reply) = reply {
                    let _ = reply.send(serde_json::json!({ "output": output }).to_string());
                }
            }),
            self.regions.abandoned.as_deref(),
        );
        true
    }

    /// A server log line that is not part of an RCON command's reply.
    pub(super) fn log_outside_rcon_reply(&self, level: &str, message: &str) {
        let held = self.rcon_source.then(|| CAPTURE.take());
        log(level, message);
        if let Some(held) = held {
            CAPTURE.set(held);
        }
    }

    /// One console line run as `RconConsoleSource` runs an RCON command: the same console at level 4,
    /// its source named `Rcon`, and the operators told when `broadcast-rcon-to-ops` is on.
    fn rcon_line(&mut self, state: &mut ServerState, line: &str) {
        self.rcon_source = true;
        self.console_line_telling(state, line, state.broadcast_rcon);
        self.rcon_source = false;
    }

    /// `console_line` with `inform` as `CommandSource.shouldInformAdmins`.
    fn console_line_telling(&mut self, state: &mut ServerState, line: &str, inform: bool) {
        // No region comes home for the console: a command on a place runs in the region that owns it, one on targets
        // in the regions that hold them, and what only the server keeps here (region_scatter.rs). `save-all` saves
        // each region's own part on its thread (region_saves.rs).
        self.console_broadcast = Some(inform);
        self.console_command(state, line);
        self.console_broadcast = None;
        if self.lan.is_some() {
            self.run_level_teleports();
            self.send_admin_feedback(None);
        }
        self.admin_feedback.clear();
    }

    /// `MinecraftServer.createCommandSourceStack`: the console's source is
    /// bound to the overworld, whichever level the last server tick left in
    /// place (the last one ticked, often the nether). Its commands run there
    /// and the level in place is put back afterwards.
    pub(super) fn as_console_in_overworld<T>(&mut self, f: impl FnOnce(&mut Self) -> T) -> T {
        let back = console_level(self.dim).and_then(|dim| self.enter_command_level(dim));
        let source = super::commands::execute::Source {
            silent: false,
            ..self.server_source()
        };
        let outer = self.command_source.replace(source);
        let out = self.as_console(f);
        self.command_source = outer;
        if let Some(back) = back {
            self.enter_command_level(back);
        }
        out
    }

    /// `ServerCommandEvent` / `RemoteServerCommandEvent`: the mods hear a console or RCON line
    /// (as `console_command` reads it: one leading slash already dropped) before it is read; false when one canceled it.
    fn console_line_allowed(&mut self, line: &str) -> bool {
        let mut canceled = false;
        self.native_console_command(mod_api::__private::ConsoleCommandCall {
            line,
            source: if self.rcon_source { "rcon" } else { "console" },
            canceled: &mut canceled,
        });
        !canceled
    }

    /// Console `/ban-ip <target> [reason]`: resolves local or worker-region players, updates the shared
    /// IP ban list, notifies worker regions (`server_lists_changed`), reports affected players, and kicks them.
    pub(in crate::game) fn console_ban_ip(&mut self, lists: &Arc<Mutex<Lists>>, rest: &[&str]) {
        if rest.is_empty() {
            return;
        }
        let lit = |s: &str| Text::literal(s.to_owned());
        let target = rest[0];
        let ip = self.ban_ip_target(target);
        let Some(ip) = ip else {
            self.console_reply(Text::translate("commands.banip.invalid", &[]));
            return;
        };
        let reason = (rest.len() > 1).then(|| rest[1..].join(" "));
        let added = lists.lock().unwrap().ban_ip(&ip, reason.clone());
        if !added {
            self.console_reply(Text::translate("commands.banip.failed", &[]));
            return;
        }
        // Notify resident worker regions so they reconcile the updated IP ban list.
        self.server_lists_changed();
        self.console_reply(Text::translate(
            "commands.banip.success",
            &[
                lit(&ip),
                reason.as_deref().map_or_else(
                    || Text::translate("multiplayer.disconnect.banned.reason.default", &[]),
                    lit,
                ),
            ],
        ));
        let banned = self.ip_ban_player_names(&ip);
        let names: Vec<Text> = banned
            .iter()
            .map(|(uuid, name)| self.player_text(name, *uuid))
            .collect();
        if let Some(info) = ban_ip_info(&names) {
            self.console_reply(info);
        }
        for (uuid, _) in banned {
            self.kick_uuid(uuid, translatable("multiplayer.disconnect.ip_banned", &[]));
        }
    }

    /// `DedicatedServer.handleConsoleInputs` and `DedicatedServer.runCommand`: one console or RCON line,
    /// run as the server (permission level 4) through `Commands.performPrefixedCommand`. Horizon's own
    /// console commands and the few vanilla ones not moved to the dispatcher yet are here; everything
    /// else, `op`, `deop`, `ban`, `pardon`, `whitelist`, `banlist`, `list`, `stop`, `kick` and `save-*`
    /// included, goes to the game's dispatcher, where `GameProfileArgument` and `EntityArgument`
    /// read selectors and Brigadier refuses what is left over (`command.unknown.argument`).
    fn console_command(&mut self, state: &mut ServerState, line: &str) {
        let lists = state.lists.clone();
        self.console_builtin(Some(state), &lists, line, true);
    }

    /// The console's line as `console_command` runs it, with only the lists a mod can reach.
    /// With `dispatch` off, a line no dedicated-only command takes is not run and the answer is
    /// false (a mod's `Commands::run_console_command` hands it to the game's dispatcher itself);
    /// without `state` the commands that need the tick loop's own state (`horizon-report`,
    /// `horizon-trace`) answer that they cannot run. True when the line was taken.
    /// This is `DedicatedServer.handleConsoleInputs` for one line.
    pub(in crate::game) fn console_builtin(
        &mut self,
        state: Option<&mut ServerState>,
        lists: &Arc<Mutex<Lists>>,
        line: &str,
        dispatch: bool,
    ) -> bool {
        let line = line.strip_prefix('/').unwrap_or(line);
        // Only typed console and RCON input is heard (`ServerCommandEvent`); a mod's own
        // `run_console_command` is not, as Paper's `dispatchCommand` is not.
        if dispatch && !self.console_line_allowed(line) {
            // A mod refused the line: it counts as taken, so nothing else runs it.
            return true;
        }
        let mut words = line.split_whitespace();
        let Some(command) = words.next() else {
            return false;
        };
        let rest: Vec<&str> = words.collect();
        // A vanilla root a mod took over (`replace_vanilla_commands`) skips the console's own
        // commands below and goes to the dispatcher, where the mod's command is.
        let command = if self.native_commands.taken(command).is_some() {
            ""
        } else {
            command
        };
        let lit = |s: &str| Text::literal(s.to_owned());
        #[cfg(feature = "state-digest")]
        if command == "digest-sync" {
            match self.as_console_in_overworld(|g| g.state_digest_sync(&rest)) {
                Ok(()) => log("INFO", "digest-sync done"),
                Err(e) => log("WARN", &format!("digest-sync: {e}")),
            }
            return true;
        }
        #[cfg(feature = "state-digest")]
        if command == "rng-tape-load" {
            match self.as_console_in_overworld(|g| g.state_digest_tape_load()) {
                Ok(()) => log("INFO", "rng-tape done"),
                Err(e) => log("WARN", &format!("rng-tape: {e}")),
            }
            return true;
        }
        match command {
            // Horizon's own, unlike its tree entry also here without the supervisor, to say why it does nothing.
            "restart" => {
                let reply = self.schedule_restart(&rest.join(" "));
                self.console_reply(reply);
            }
            // Horizon's own, on the console only: opt-in server-side virtual operator (virtual_op.rs).
            // When disabled (or invoked without console state), preserve any mod-registered `vop` root.
            "vop" if state.as_ref().is_some_and(|s| s.virtual_operator.enabled) => {
                if let Some(state) = state {
                    self.console_vop(state, line);
                }
            }
            "vop" if self.native_commands.level("vop").is_none() => {
                if state.is_none() {
                    log("INFO", "vop runs from the console only");
                } else {
                    log(
                        "INFO",
                        "Virtual operator is disabled (set [virtual_operator] enabled = true in server.toml)",
                    );
                }
            }
            // Horizon's own, on the console only: a performance report (report.rs).
            "horizon-report" | "horizon-trace" => {
                let Some(state) = state else {
                    log(
                        "INFO",
                        "horizon-report and horizon-trace run from the console only",
                    );
                    return true;
                };
                let trace = command == "horizon-trace";
                let parsed = if trace {
                    report::parse_trace(&rest)
                } else {
                    report::parse(&rest)
                };
                match parsed {
                    Err(()) if trace => log(
                        "INFO",
                        &format!(
                            "horizon-trace [SECONDS | stop]: 1 to {} seconds, 30 by default",
                            report::MAX_SECONDS
                        ),
                    ),
                    Err(()) => log(
                        "INFO",
                        &format!(
                            "horizon-report [SECONDS | stop | status] [--no-samples] [--timeline]: 1 to {} seconds, 60 by default",
                            report::MAX_SECONDS
                        ),
                    ),
                    Ok(report::Command::Stop) if state.report.is_some() => {
                        log("INFO", "Stopping the performance report: writing it now");
                        self.finish_perf_capture(state, StopReason::Normal);
                    }
                    Ok(report::Command::Stop) => {
                        log("INFO", "No performance report is being recorded")
                    }
                    Ok(report::Command::Status) => match &state.report {
                        Some(recording) => log("INFO", &recording.status()),
                        None => log("INFO", "No performance report is being recorded"),
                    },
                    Ok(report::Command::Record {
                        seconds,
                        samples,
                        timeline,
                    }) if state.report.is_none() => {
                        self.record_report(
                            state,
                            &report::Plan {
                                seconds,
                                samples,
                                timeline,
                                file: None,
                                trigger: Trigger::Console,
                                sampler: Default::default(),
                            },
                        );
                        log(
                            "INFO",
                            &format!("Recording a performance report for {seconds} s (reports/)"),
                        );
                    }
                    Ok(report::Command::Record { .. }) => {
                        log("INFO", "A performance report is already being recorded")
                    }
                }
            }
            "ban-ip" if !rest.is_empty() => {
                self.console_ban_ip(lists, &rest);
            }
            "pardon-ip" if !rest.is_empty() => {
                let ip = rest[0].to_owned();
                if ip.parse::<std::net::IpAddr>().is_err() {
                    self.console_reply(Text::translate("commands.pardonip.invalid", &[]));
                    return true;
                }
                let removed = lists.lock().unwrap().ip_bans.remove(&ip);
                let key = if removed {
                    "commands.pardonip.success"
                } else {
                    "commands.pardonip.failed"
                };
                self.console_reply(Text::translate(key, &[lit(&ip)]));
            }
            "say" if !rest.is_empty() => {
                // SayCommand from the console: an unsigned system chat
                // message of type say_command, logged as not secure.
                let message = match self.console_say_message(line) {
                    Ok(message) => message,
                    Err(replies) => {
                        for text in replies {
                            self.console_reply(text);
                        }
                        return true;
                    }
                };
                // An RCON client's `say` is `[Rcon] message`, and its reply stays empty: the line is
                // the console's own log, not a message to the source.
                let name = if self.rcon_source { "Rcon" } else { "Server" };
                self.log_outside_rcon_reply("INFO", &format!("[Not Secure] [{name}] {message}"));
                if let Some(h) = &self.lan {
                    h.hub.say(name, &message);
                }
            }
            _ if !dispatch => return false,
            _ => self.console_run_line(line),
        }
        true
    }

    /// A console line the dedicated-only commands above did not take: the game's dispatcher, captured for the
    /// console.
    pub(in crate::game) fn console_run_line(&mut self, line: &str) {
        self.chat_capture = Some(Vec::new());
        self.regions.routed_away = false;
        // A command a native mod registered goes to the mods first,
        // looked up by the same first word `console_command` read.
        let ok = self.perform_native_console_command(line.trim())
            || self.as_console_in_overworld(|g| g.run_command(line));
        // A line of a secret root (`Command::secret_input`) the dispatcher refuses before it reaches
        // the mods (a tab for a space) fails with the typed text in its answer: logged as the mods'
        // own failure is, without it.
        if !ok
            && self.native_commands.secret(line)
            && let Some(captured) = self.chat_capture.as_mut()
        {
            captured.clear();
            captured.push(Text::literal(super::native_server::SECRET_INPUT_FAILED));
        }
        let lines = self.chat_capture.take().unwrap_or_default();
        let scattered = self.take_scattered();
        let routed = std::mem::take(&mut self.regions.routed_away);
        if scattered.is_empty() {
            // The dispatcher's `sendSuccess(..., true)` told the operators already
            // (`broadcast_to_admins`): the console only logs its lines.
            for text in lines {
                log("INFO", &format!("System chat: {}", text.plain()));
            }
        } else {
            // Also sent to other regions: told once they answered (`hold_console_scatter`).
            self.regions.console_scattered = Some((
                scattered,
                crate::game::region_tasks::Outcome {
                    ok: ok && !routed,
                    lines,
                    ..Default::default()
                },
            ));
        }
        // ServerPlayer.onEffectAdded and onEffectUpdated send an effect
        // the command gave as it was given: vanilla's console runs after
        // the players' tick (`DedicatedServer.tickConnection`), so the
        // next tick is the first to count it down. A player's own
        // commands sync theirs the same way (`run_guest_command`).
        if let Some(h) = self.lan.as_mut() {
            h.hub.sync_all_effects();
        }
    }

    /// `Commands::run_console_command`'s first half: `line` (no slash) as the dedicated console
    /// runs a command only it knows (`restart`, `horizon-report`, `say`, a single-name `kick`...),
    /// with the lines it answered, as plain text. None when `line` is not one of those, or no
    /// dedicated server is open: the game's dispatcher is then the caller's to ask. The
    /// operators are not told of what it did (`broadcast-console-to-ops` is not the mod's).
    pub(in crate::game) fn console_builtin_for_mod(&mut self, line: &str) -> Option<Vec<String>> {
        // The caller removed one leading slash; a second one is no console command, and
        // `console_builtin` would remove it too.
        if line.starts_with('/') {
            return None;
        }
        let lists = self.server_lists.clone()?;
        let outer = self.console_broadcast.replace(false);
        // A mod's line runs as the console's even inside an RCON line's handler.
        let outer_rcon = std::mem::replace(&mut self.rcon_source, false);
        // A captured mod command may have feedback pending in the chat capture: the built-in
        // runs with its own, and the outer one is put back after it, a panic included.
        let outer_chat = self.chat_capture.take();
        let mut taken = false;
        let ran = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            capture_log(|| taken = self.console_builtin(None, &lists, line, false))
        }));
        self.console_broadcast = outer;
        self.rcon_source = outer_rcon;
        self.chat_capture = outer_chat;
        let lines = match ran {
            Ok(lines) => lines,
            Err(payload) => std::panic::resume_unwind(payload),
        };
        taken.then(|| {
            lines
                .into_iter()
                .map(|l| {
                    l.strip_prefix("System chat: ")
                        .map_or(l.clone(), str::to_owned)
                })
                .collect()
        })
    }

    /// The message of a console `say` line as `SayCommand` takes it: the line is parsed as the
    /// dispatcher parses a player's, so a bad selector fails the command (the error lines are the
    /// `Err`), and a good one becomes the names it selects.
    fn console_say_message(&mut self, line: &str) -> std::result::Result<String, Vec<Text>> {
        self.as_console_in_overworld(|g| {
            let dispatcher = g.ui.dispatcher.0.clone();
            let parse = dispatcher.parse(line, &g.ui.registries);
            match parse.executable() {
                Ok((ctx, _)) => match ctx.get("message") {
                    Some(horizon_client::command::Arg::Str(s)) => Ok(g.expand_selectors(s).plain()),
                    _ => Ok(line
                        .split_whitespace()
                        .skip(1)
                        .collect::<Vec<_>>()
                        .join(" ")),
                },
                Err(e) => {
                    g.chat_capture = Some(Vec::new());
                    g.syntax_failure(&e, line);
                    Err(g.chat_capture.take().unwrap_or_default())
                }
            }
        })
    }

    /// `DedicatedServer.setUsingWhitelist`: the flag, and `white-list` in
    /// server.properties.
    pub(super) fn set_using_whitelist(&mut self, lists: &Arc<Mutex<Lists>>, on: bool) {
        let changed = {
            let mut lists = lists.lock().unwrap();
            let changed = lists.use_whitelist != on;
            lists.use_whitelist = on;
            changed
        };
        self.store_property("white-list", on.to_string());
        if changed {
            self.native_whitelist_state_update(on);
        }
    }

    /// `DedicatedServer.setPlayerIdleTimeout`: update the live idle sweep and persist its minutes.
    pub(super) fn set_player_idle_timeout(&mut self, lists: &Arc<Mutex<Lists>>, minutes: i32) {
        lists.lock().unwrap().player_idle_timeout = minutes;
        self.regions
            .global
            .idle_minutes
            .store(minutes, std::sync::atomic::Ordering::Relaxed);
        self.store_property("player-idle-timeout", minutes.to_string());
    }

    /// `DedicatedServer.setMaxPlayers`: the live login limit, and `max-players` in
    /// server.properties.
    fn set_max_players(&mut self, state: &mut ServerState, max_players: usize) {
        state.max_players = max_players;
        if let Some(lan) = &self.lan {
            lan.hub.lan.shared.set_max_players(max_players);
        }
        self.store_property("max-players", max_players.to_string());
    }

    /// `DedicatedServer.setAcceptsTransfers`: whether a transfer's handshake is accepted from
    /// now on, and `accepts-transfers` in server.properties.
    fn set_accepts_transfers(&mut self, accept: bool) {
        if let Some(lan) = &self.lan {
            lan.hub.lan.shared.set_accepts_transfers(accept);
        }
        self.store_property("accepts-transfers", accept.to_string());
    }

    /// `DedicatedServer.setEnforceWhitelist`: the flag, and `enforce-whitelist` in
    /// server.properties.
    pub(super) fn set_enforce_whitelist(&mut self, lists: &Arc<Mutex<Lists>>, on: bool) {
        lists.lock().unwrap().enforce_whitelist = on;
        self.store_property("enforce-whitelist", on.to_string());
    }

    /// `DedicatedServer.setPauseWhenEmptySeconds`: the live pause timer, and
    /// `pause-when-empty-seconds` in server.properties.
    fn set_pause_when_empty_seconds(&mut self, state: &mut ServerState, seconds: i32) {
        state.pause_when_empty_seconds = seconds;
        self.store_property("pause-when-empty-seconds", seconds.to_string());
    }

    /// DedicatedServerSettings.update: change one key and store the file.
    pub(super) fn store_property(&mut self, key: &str, value: String) {
        let path = PathBuf::from("server.properties");
        let result = ServerProperties::from_file(&path, &mut SystemEntropy::default())
            .and_then(|p| p.update(key, value))
            .and_then(|p| p.store(&path).map_err(|e| e.to_string()));
        if let Err(e) = result {
            log(
                "WARN",
                &format!("Failed to save '{key}' in {}: {e}", path.display()),
            );
        }
    }

    /// MinecraftServer.kickUnlistedPlayers: with `enforce-whitelist` and the
    /// whitelist on, whoever is online and not on the whitelist file is
    /// disconnected (operators are not spared here).
    pub(super) fn kick_unlisted_players(&mut self, lists: &Arc<Mutex<Lists>>) {
        let unlisted: Vec<u128> = {
            let l = lists.lock().unwrap();
            let Some(host) = self.lan.as_ref() else {
                return;
            };
            if !(l.enforce_whitelist && l.use_whitelist) {
                return;
            }
            let listed = |id: u128, name: &str| {
                l.listed_for_kick(&NameAndId {
                    id,
                    name: name.to_owned(),
                })
            };
            let mut unlisted: Vec<u128> = host
                .hub
                .guests
                .iter()
                .filter(|g| g.participates_online() && !listed(g.uuid, &g.name))
                .map(|g| g.uuid)
                .collect();
            // And those another region holds (`kick_uuid` sends the kick there).
            unlisted.extend(
                host.hub
                    .lan
                    .shared
                    .roster_others(|c| host.hub.guest(c).is_some())
                    .into_iter()
                    .filter(|e| !listed(e.uuid, e.info.name.as_deref().unwrap_or_default()))
                    .map(|e| e.uuid),
            );
            unlisted
        };
        for uuid in unlisted {
            self.kick_uuid(
                uuid,
                translatable("multiplayer.disconnect.not_whitelisted", &[]),
            );
        }
        // The players of the other regions are checked against the whitelist too.
        self.server_lists_changed();
    }

    /// Kicks the player `uuid` wherever the server holds them: here, or in the region that holds them, which a
    /// task asks at its next tick (region_players.rs).
    pub(super) fn kick_uuid(&mut self, uuid: u128, reason: Tag) {
        if !self.kick_uuid_here(uuid, reason.clone()) {
            self.kick_away(uuid, reason);
        }
    }

    /// Kicks the player `uuid` if this game holds them; whether it does.
    pub(super) fn kick_uuid_here(&mut self, uuid: u128, reason: Tag) -> bool {
        let conns: Vec<u32> = self.lan.as_ref().map_or_else(Vec::new, |h| {
            h.hub
                .guests
                .iter()
                .filter(|g| g.participates_online() && g.uuid == uuid)
                .map(|g| g.conn)
                .collect()
        });
        let found = !conns.is_empty();
        for conn in conns {
            self.kick_conn(conn, reason.clone());
        }
        found
    }

    /// The guests of this game a ban names now are sent away: the lists changed in another region or on the
    /// server's thread (`/ban`, `/ban-ip`, the management API), which reach every region (region_players.rs).
    pub(super) fn kick_banned_players(&mut self, lists: &Arc<Mutex<Lists>>) {
        let gone: Vec<(u128, Tag)> = {
            let l = lists.lock().unwrap();
            let Some(host) = self.lan.as_ref() else {
                return;
            };
            let entries = l.ip_bans.entries();
            host.hub
                .guests
                .iter()
                .filter(|g| g.participates_online())
                .filter_map(|g| {
                    let user = NameAndId {
                        id: g.uuid,
                        name: g.name.clone(),
                    };
                    if l.bans.contains(&user) {
                        return Some((g.uuid, translatable("multiplayer.disconnect.banned", &[])));
                    }
                    ip_ban_keys(entries.iter().map(|e| e.user.as_str()), g.address.ip())
                        .next()
                        .is_some()
                        .then(|| {
                            (
                                g.uuid,
                                translatable("multiplayer.disconnect.ip_banned", &[]),
                            )
                        })
                })
                .collect()
        };
        for (uuid, reason) in gone {
            self.kick_uuid_here(uuid, reason);
        }
    }

    /// Whether the player `uuid` is online in another hub than this game's (a region holds them).
    pub(super) fn away_player(&self, uuid: u128) -> bool {
        self.lan.as_ref().is_some_and(|h| {
            h.hub
                .lan
                .shared
                .roster_others(|c| h.hub.guest(c).is_some())
                .iter()
                .any(|e| e.uuid == uuid)
        })
    }

    /// `Hub::kick`, with the server's `kick` event recorded. Whether it started the guest's
    /// disconnect: false for a missing guest and one whose disconnect is already pending or who is hearing `player_leaving`.
    pub(super) fn kick_conn(&mut self, conn: u32, reason: Tag) -> bool {
        let Some(h) = self.lan.as_mut() else {
            return false;
        };
        if h.hub
            .guest(conn)
            .is_none_or(|g| g.disconnect_pending || g.leaving)
        {
            return false;
        }
        h.hub.kick(conn, reason);
        let Some(g) = h.hub.guest(conn) else {
            return false;
        };
        events::record(
            "kick",
            &g.name,
            g.uuid,
            serde_json::json!({ "reason": g.left_reason }),
        );
        true
    }
}

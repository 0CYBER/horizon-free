//! `horizon-launcher mcp`: the Model Context Protocol over stdin and stdout (JSON-RPC 2.0, one
//! message per line), so AI agents can install, prepare and run Horizon. Every tool goes through
//! `backend`. A server started here lives as long as the session. The running game's own tools
//! come from its `horizon-ctl` as `game_*` (game_tools.rs).
use crate::cli_tools;
use crate::game_tools::{self, GameTools};
use horizon_launcher::account::{self, Accounts, SignIn, SignInState};
use horizon_launcher::backend::{self, Job, Logged};
use horizon_launcher::instances;
use horizon_launcher::jars::{self, Permission};
use serde_json::{json, Value};
use std::path::PathBuf;
use std::time::Duration;

/// What an agent reads before its first call.
const INSTRUCTIONS: &str = concat!("Manage Horizon, a Rust reimplementation of Minecraft Java Edition: install versions, prepare them from the player's own Minecraft, start the client or a dedicated server. Every tool is a horizon-launcher CLI command of the same name (mods_search is horizon-launcher mods search). Once play started the game, or the player turned on Agent Control in a game they started, the game_* tools play it: game_state, game_ui (every widget of the open screen), game_click, game_goto, game_screenshot... ", horizon_mcp::untrusted_rule!());

/// The revisions this server advertises: `horizon_mcp` serves them (`2026-07-28` stateless,
/// `2025-06-18` for the clients that still open with `initialize`).
fn server() -> horizon_mcp::Server<'static> {
    horizon_mcp::Server::new("horizon-launcher", backend::VERSION, INSTRUCTIONS)
}

struct Session {
    server: Option<Logged>,
    client: Option<Logged>,
    sign_in: Option<SignIn>,
    /// The selected version's `horizon-ctl mcp`, once a version is installed.
    game: Option<GameTools>,
    /// After a private launch request, never route to the player's game.
    isolated: bool,
}

/// The tools the session runs itself, under their CLI names: they keep a process (the game, a
/// server) or a sign-in going between calls. Every other CLI command is generated (cli_tools.rs).
fn session_tools() -> Value {
    let version = json!({ "type": "string", "description": "An installed version tag such as v2026.10.13. Default: the selected version (play: the instance's own first)." });
    let none = json!({ "type": "object", "properties": {} });
    let jar_downloads = json!({ "type": "boolean", "description": "Explicit consent to download missing original Java asset/data jars from Modrinth for this launch. Default: false; verified cached jars work offline." });
    json!([
        { "name": "play", "description": "Start the Horizon client (a game window on the player's screen) under agent control: the game_* tools then play it. Returns once it has started; game_wait_ready waits for the world. CLI: horizon-launcher play",
          "inputSchema": { "type": "object", "properties": { "version": version,
            "allow_jar_downloads": jar_downloads,
            "instance": { "type": "string", "description": "The instance to play, by name or id (instance_list). Default: the selected one." },
            "world": { "type": "string", "description": "Open or create this world (a folder under saves) at once." },
            "creative": { "type": "boolean", "description": "Creative mode for a new world." },
            "join": { "type": "string", "description": "Join a friend's world with its invite code. Only when the player asks." },
            "server": { "type": "string", "description": "Join this server at once: an address, or a server of the instance's list (multiplayer_list) by name or position. Only when the player asks." },
            "offscreen": { "type": "boolean", "description": "Render without showing a window (game_screenshot still works)." },
            "arg": { "type": "array", "items": { "type": "string" }, "description": "Extra game arguments, passed through as-is (for example \"--server-thread\"). They decide what the game joins, reads, writes and deletes (--server, --session-file, --smoke-report): needs confirm, only when the player asks." },
            "confirm": { "type": "boolean", "description": "true once the player agreed to the extra game arguments in arg." } } } },
        { "name": "server", "description": "Start a Horizon dedicated server. It runs until server_stop or the end of this MCP session. Requires agreeing to the Minecraft EULA. CLI: horizon-launcher server",
          "inputSchema": { "type": "object", "properties": { "version": version, "allow_jar_downloads": jar_downloads, "dir": { "type": "string", "description": "The server's folder. Default: the launcher's server folder." }, "accept_eula": { "type": "boolean", "description": "Agree to the Minecraft EULA (https://aka.ms/MinecraftEULA) on the player's behalf. Only with their consent." } } } },
        { "name": "server_command", "description": "Send a console command to the server started with server (for example \"list\" or \"say hello\"), and return the lines it printed in reply. A console command runs at full permission, so it needs confirm: true, once the player agreed to this command.",
          "annotations": { "destructiveHint": true },
          "inputSchema": { "type": "object", "properties": { "command": { "type": "string" }, "confirm": { "type": "boolean", "description": "true once the player agreed to this console command." } }, "required": ["command", "confirm"] } },
        { "name": "server_log", "description": "The most recent lines of the server's console.",
          "inputSchema": { "type": "object", "properties": { "lines": { "type": "integer", "minimum": 1, "maximum": 2000, "description": "How many lines (default 50)." } } } },
        { "name": "server_stop", "description": "Stop the server started with server cleanly (it saves the world), killing it if it does not stop within 30 seconds.", "inputSchema": none },
        { "name":"play_isolated", "description":"Run an installed Horizon build in a fresh windowless single-player home. Includes native mods compiled into the build. No personal packs, saves or launch commands. Pins game_* to that client for this MCP connection, even after a failed start. Stop with game_quit.", "inputSchema":isolated_schema() },
        { "name": "account_list", "description": "The Microsoft accounts signed in to the launcher (names and UUIDs, never tokens), which one the game plays as (none = offline), and how a sign-in started with account_sign_in is going. CLI: horizon-launcher account list", "inputSchema": none },
        { "name": "account_sign_in", "description": "Start signing in a Microsoft account: returns a link and a code the player enters in their browser. The sign-in finishes in the background; check it with account_list. Only when the player asks to sign in. CLI: horizon-launcher account sign-in", "inputSchema": none },
    ])
}

/// Every launcher tool: the session's and the generated ones.
fn tools() -> Vec<Value> {
    let mut list = session_tools().as_array().cloned().unwrap_or_default();
    list.extend(cli_tools::all().iter().map(cli_tools::Tool::describe));
    list
}

fn arg_str<'a>(args: &'a Value, key: &str) -> Option<&'a str> {
    args.get(key)
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
}

/// A console command runs at full permission (permission level 4 as the server console) and
/// can op, ban or stop the server: like the tools that delete things, it needs the player's
/// yes, carried as `confirm: true`. Reading the log stays free.
fn server_command_needs_confirm(args: &Value) -> Result<(), String> {
    if args.get("confirm").and_then(Value::as_bool) != Some(true) {
        return Err(
            "server_command runs as the server console: ask the player, then call it with confirm: true"
                .into(),
        );
    }
    Ok(())
}

/// The one console line `server_command` may send, without its leading `/`. A CR or LF in it
/// would run further commands the player's confirm never named (each line sent to the
/// console is a command of its own), and a NUL never belongs in one: refuse all three
/// before anything is sent.
fn server_command_line(args: &Value) -> Result<String, String> {
    let command = arg_str(args, "command").ok_or("command is required")?;
    if command.contains(['\r', '\n', '\0']) {
        return Err("command must be a single line (no CR, LF or NUL)".into());
    }
    Ok(command.trim_start_matches('/').to_string())
}

/// `play`'s extra game arguments go to the game as they are: `--server HOST`, `--session-file
/// PATH` (read, then deleted), `--smoke-report PATH` (written on exit), `--control-socket PATH`.
/// Like `game-args`, they need the player's yes; `play` without them stays free.
fn play_needs_confirm(args: &Value) -> Result<(), String> {
    let extra = args
        .get("arg")
        .and_then(Value::as_array)
        .is_some_and(|a| !a.is_empty());
    if extra && args.get("confirm").and_then(Value::as_bool) != Some(true) {
        return Err(
            "play passes arg to the game as it is: ask the player, then call it with confirm: true"
                .into(),
        );
    }
    Ok(())
}

fn isolated_schema() -> Value {
    json!({"type": "object", "additionalProperties":false,"properties":{
        "instance":{"type":"string","description":"Horizon instance name or id. Defaults to the selected one."},
        "mode":{"type":"string","enum":["rendered","logic"]},
        "world":{"type":"string"},"seed":{"type":"string"},"creative":{"type":"boolean"},
        "require-mod":{"type":"string","description":"Require enabled ID or ID@VERSION."},
        "render-distance":{"type":"integer"},"width":{"type":"integer"},"height":{"type":"integer"},"fps":{"type":"integer"}
    }})
}

fn isolated_options(args: &Value) -> Result<Value, String> {
    let mut fields = args
        .as_object()
        .ok_or("Expected isolated launch options.")?
        .clone();
    let schema = isolated_schema();
    for (key, value) in &fields {
        let valid = match schema["properties"][key]["type"].as_str() {
            Some("string") => value.as_str().is_some_and(|s| {
                !s.trim().is_empty() && !s.contains(['\r', '\n', '\0']) && !s.starts_with("--")
            }),
            Some("boolean") => value.is_boolean(),
            Some("integer") => value.is_u64(),
            _ => false,
        };
        if !valid || (key == "mode" && value != "rendered" && value != "logic") {
            return Err(format!("Invalid isolated launch option: {key}"));
        }
    }
    fields.remove("instance");
    Ok(Value::Object(fields))
}

/// A temporary error (including a slow game) must not discard a live runtime lease.
fn session_ended(name: &str, reply: &Value) -> bool {
    if reply["isError"] == false {
        return name == "game_quit";
    }
    reply["isError"] == true
        && reply["content"][0]["text"]
            .as_str()
            .and_then(|text| serde_json::from_str::<Value>(text).ok())
            .is_some_and(|failure| failure["session_ended"] == true)
}

impl Session {
    fn client_runs(&self) -> bool {
        self.client.as_ref().is_some_and(|c| c.finished().is_none())
    }

    fn play_isolated(&mut self, args: &Value) -> Result<String, String> {
        use horizon_launcher::{developer_offline, native_mods, native_status};
        use sha2::{Digest, Sha256};
        if self.isolated && self.game.as_mut().is_some_and(|game| !game.stopped()) {
            return Err("The isolated client is already running. Use game_quit first.".into());
        }
        // Pin before any refusal. Discarding an ordinary controller never quits the player's game.
        self.isolated = true;
        self.game = None;
        if self.client_runs() {
            return Err("Use a separate MCP session while Play is running.".into());
        }
        let mut launch = isolated_options(args)?;
        let instance = instances::for_isolated_launch(arg_str(args, "instance"))?;
        // An explicit pin refuses a disabled project. Ordinary Play may fall
        // back to an unmodded base, which would invalidate an agent test.
        let settings = backend::Settings::load();
        let chosen =
            instance.installed_version(&backend::installed(), settings.selected.as_deref());
        let requested = instance.resolve_version(chosen.as_deref())?;
        let _install = backend::hold_agent_build(&requested)?;
        // Revalidate under the shared version lock before checking consent.
        let tag = instance.resolve_version(Some(&requested))?;
        if let Some(error) = backend::game_architecture_launch_error(&tag) {
            return Err(error);
        }
        if native_mods::is_native(&tag) {
            native_mods::require_consent().map_err(String::from)?;
            let refused = native_status::unconsented_enabled(&settings, &instance.home);
            if !refused.is_empty() {
                return Err(format!(
                    "Native mods need approval in the launcher: {}",
                    refused.join(", ")
                ));
            }
        }
        backend::need_prepared(&tag)?;
        // Use the same ownership gate as Play without creating credential
        // files. The child gets neither account tokens nor splitscreen sessions.
        let developer = developer_offline::enabled(&tag);
        let recheck = if developer {
            // The controller checks the leased executable's developer restriction
            // in its bounded, private --launch-api probe.
            None
        } else {
            let mut accounts = Accounts::load();
            let owner = account::launch_for_game(
                &account::Endpoints::live(),
                account::client_id().as_deref(),
                account::store(),
                &mut accounts,
                backend::OFFLINE_PLAY,
            )
            .map_err(|e| e.to_string())?;
            accounts.save_renewed()?;
            owner.recheck
        };
        // One stable, separate launcher slot per instance for leases and
        // Windows staging. The controller owns the disposable game directory.
        let slot = backend::data_dir()
            .join("agent-runtime")
            .join(format!("{:x}", Sha256::digest(instance.id.as_bytes())));
        let mut cmd = backend::client_command_in(&tag, slot);
        if developer {
            developer_offline::mark(&mut cmd);
        }
        cmd.arg("--agent-session")
            .arg(arg_str(args, "mode").unwrap_or("rendered"));
        let (cmd, guard) = backend::prepare_command(cmd)?;
        let staged = jars::stage_isolated(&cmd, &instance.home)?;
        launch["game"] = json!(std::path::Path::new(cmd.get_program()));
        launch["resources"] = json!(backend::resources(&tag));
        let mut game = GameTools::isolated(
            &tag,
            guard,
            developer,
            &instance.home,
            staged.as_ref().map(|dir| dir.path()),
        )?;
        // Ownership checks and staging can take time. Recheck the launcher's
        // global preference as well as the controller's instance preference.
        if backend::no_ai() {
            return Err(horizon_platform::no_ai::REFUSAL.into());
        }
        let reply = game.call("game_launch", &launch)?;
        let text = reply["content"][0]["text"]
            .as_str()
            .ok_or("No response from the isolated controller.")?
            .to_owned();
        if reply["isError"] != false {
            return Err(text);
        }
        self.game = Some(game);
        if let Some(uuid) = recheck {
            std::thread::spawn(move || {
                let _ = account::session::recheck_with_progress(&uuid, &|_| {});
            });
        }
        Ok(text)
    }

    fn call(&mut self, name: &str, args: &Value) -> Result<String, String> {
        let allow_jar_downloads = args
            .get("allow_jar_downloads")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        match name {
            "play_isolated" => self.play_isolated(args),
            "play" if self.isolated => {
                Err("This MCP connection is isolated. Use play_isolated.".into())
            }
            "play" => {
                play_needs_confirm(args)?;
                if self.client_runs() {
                    return Err("The client is already running.".into());
                }
                let instance = instances::for_launch(arg_str(args, "instance"))?;
                let tag = instance.resolve_version(arg_str(args, "version"))?;
                let (mut cmd, recheck) = backend::client_leaving_unsaved(&tag, None)?;
                instances::apply(&mut cmd, &instance)?;
                cmd.args(game_tools::control_args());
                if let Some(world) = arg_str(args, "world") {
                    cmd.arg("--world").arg(world);
                }
                for flag in ["creative", "offscreen"] {
                    if args.get(flag).and_then(Value::as_bool).unwrap_or(false) {
                        cmd.arg(format!("--{flag}"));
                    }
                }
                if let Some(code) = arg_str(args, "join") {
                    backend::join_friend(&mut cmd, code)?;
                }
                if let Some(server) = arg_str(args, "server") {
                    let list = horizon_launcher::server_list::List::load(&instance.home);
                    let ip = horizon_launcher::server_list::find(&list, server)
                        .map_or_else(|_| server.to_string(), |(_, s)| s.ip);
                    cmd.arg("--server").arg(ip);
                }
                if let Some(extra) = args.get("arg").and_then(Value::as_array) {
                    cmd.args(extra.iter().filter_map(Value::as_str));
                }
                jars::prepare_launch(
                    &mut cmd,
                    &Default::default(),
                    Permission::headless(allow_jar_downloads),
                )
                .map_err(|error| error.to_string())?;
                let client = Logged::start(Job::Client, cmd)?;
                // The game started on a kept ownership answer: ask again beside it, as CLI
                // Play does (`attached_with_recheck`), so a "no" blocks the next Play.
                if let Some(uuid) = recheck {
                    std::thread::spawn(move || {
                        let _ = account::session::recheck_with_progress(&uuid, &|_| {});
                    });
                }
                // Started once its control socket answers, as horizon-ctl launch waits.
                let deadline = std::time::Instant::now() + Duration::from_secs(120);
                while !game_tools::listening() {
                    if let Some(result) = client.finished() {
                        return Err(format!(
                            "The client stopped: {}\n{}",
                            result.err().unwrap_or_default(),
                            client.tail(20).join("\n")
                        ));
                    }
                    if std::time::Instant::now() > deadline {
                        return Err(format!(
                            "The client did not open its control socket within 2 minutes.\n{}",
                            client.tail(20).join("\n")
                        ));
                    }
                    std::thread::sleep(Duration::from_millis(100));
                }
                self.client = Some(client);
                let held = arg_str(args, "version")
                    .is_none()
                    .then(|| horizon_launcher::held_update::start_line(&instance))
                    .flatten()
                    .map_or_else(String::new, |line| format!("\n{line}"));
                Ok(format!(
                    "Started the {tag} client. The game_* tools play it; game_wait_ready waits until the world is ready.{held}"
                ))
            }
            "server" => {
                if self.server.as_ref().is_some_and(|s| s.finished().is_none()) {
                    return Err("A server is already running. Stop it first.".into());
                }
                let tag = backend::resolve_version(arg_str(args, "version"))?;
                let dir = backend::server_dir(arg_str(args, "dir").map(PathBuf::from));
                let accept = args
                    .get("accept_eula")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let mut cmd = backend::server(&tag, &dir, accept)?;
                jars::prepare_launch(
                    &mut cmd,
                    &Default::default(),
                    Permission::headless(allow_jar_downloads),
                )
                .map_err(|error| error.to_string())?;
                let server = Logged::start(Job::Server, cmd)?;
                std::thread::sleep(Duration::from_secs(3));
                let tail = server.tail(15).join("\n");
                if let Some(result) = server.finished() {
                    return Err(format!(
                        "The server stopped: {}\n{tail}",
                        result.err().unwrap_or_default()
                    ));
                }
                self.server = Some(server);
                Ok(format!(
                    "Started the {tag} server in {}.\n{tail}",
                    dir.display()
                ))
            }
            "server_command" => {
                server_command_needs_confirm(args)?;
                let command = server_command_line(args)?;
                let server = self.running_server()?;
                let before = server.log.lock().unwrap_or_else(|e| e.into_inner()).len();
                server.running.send(&command);
                std::thread::sleep(Duration::from_millis(700));
                let log = server.log.lock().unwrap_or_else(|e| e.into_inner());
                let reply: Vec<_> = log.iter().skip(before.min(log.len())).cloned().collect();
                Ok(if reply.is_empty() {
                    "(no output yet)".into()
                } else {
                    reply.join("\n")
                })
            }
            "server_log" => {
                let server = self
                    .server
                    .as_ref()
                    .ok_or("No server was started in this session.")?;
                let lines = args.get("lines").and_then(Value::as_u64).unwrap_or(50) as usize;
                let state = if server.finished().is_some() {
                    "stopped"
                } else {
                    "running"
                };
                Ok(format!(
                    "[server {state}]\n{}",
                    server.tail(lines).join("\n")
                ))
            }
            "server_stop" => {
                let mut server = self
                    .server
                    .take()
                    .ok_or("No server was started in this session.")?;
                server.stop(Duration::from_secs(30));
                Ok(format!(
                    "The server stopped.\n{}",
                    server.tail(5).join("\n")
                ))
            }
            "account_list" => {
                let accounts = Accounts::load();
                let sign_in = self.sign_in.as_ref().map(|s| match s.state() {
                    SignInState::Starting => json!({ "state": "starting" }),
                    SignInState::Working(phase) => json!({ "state": "working", "phase": phase }),
                    SignInState::Code(c) => json!({ "state": "waiting for the player", "link": c.verification_uri, "code": c.user_code }),
                    SignInState::Done(Ok(a)) => json!({ "state": "signed in", "name": a.name }),
                    SignInState::Done(Err(e)) => json!({ "state": "failed", "error": e }),
                });
                let store = account::store();
                let uuids: Vec<String> = accounts.accounts.iter().map(|a| a.uuid.clone()).collect();
                let statuses = account::session::statuses(store, &uuids);
                Ok(serde_json::to_string_pretty(&json!({
                    "accounts": accounts.accounts.iter().zip(statuses).map(|(a, status)| json!({ "name": a.name, "uuid": a.uuid, "authentication": status })).collect::<Vec<_>>(),
                    "plays_as": accounts.selected().map(|a| a.name.clone()),
                    "sign_in_configured": account::client_id().is_some(),
                    // Sign-ins outlast the launcher: in the keychain, or in the secrets file
                    // where it refused them (`secrets_file`: the file holds a sign-in).
                    "keychain": account::no_keychain(&accounts.accounts).is_none(),
                    "secrets_file": account::in_secrets_file(),
                    // Play needs an account that owns the game (the owner gate).
                    "owner": accounts.has_owner(store),
                    "sign_in": sign_in,
                }))
                .unwrap())
            }
            "account_sign_in" => {
                account::client_id().ok_or(account::NOT_CONFIGURED)?;
                if let Some(s) = self.sign_in.take() {
                    s.cancel();
                }
                let sign_in = SignIn::start();
                let deadline = std::time::Instant::now() + Duration::from_secs(30);
                let state = loop {
                    match sign_in.state() {
                        SignInState::Starting if std::time::Instant::now() < deadline => {
                            std::thread::sleep(Duration::from_millis(100))
                        }
                        state => break state,
                    }
                };
                self.sign_in = Some(sign_in);
                match state {
                    SignInState::Code(c) => Ok(format!(
                        "Ask the player to open {} and enter the code {}. Then check accounts.",
                        c.verification_uri, c.user_code
                    )),
                    SignInState::Done(Err(e)) => Err(e),
                    _ => Err("Microsoft did not answer. Try again.".into()),
                }
            }
            _ => match cli_tools::all().into_iter().find(|t| t.name == name) {
                Some(tool) => tool.call(args),
                None => Err(format!("Unknown tool {name}")),
            },
        }
    }

    /// The game's tools, starting the selected version's horizon-ctl the first time.
    fn game(&mut self) -> Option<&mut GameTools> {
        if self.game.is_none() && !self.isolated && !backend::no_ai() {
            // The selected instance's version, as Play starts it.
            let selected = instances::for_control_discovery().ok()?;
            let tag = match selected.java {
                None => selected.resolve_version(None),
                Some(_) => backend::resolve_version(None),
            };
            self.game = tag.and_then(|tag| GameTools::start(&tag)).ok();
        }
        self.game.as_mut()
    }

    fn running_server(&mut self) -> Result<&mut Logged, String> {
        match &mut self.server {
            Some(s) if s.finished().is_none() => Ok(s),
            _ => Err("No server is running. Start one with server.".into()),
        }
    }

    fn deny_ai(&mut self, params: &Value) -> Result<Value, (i64, String)> {
        // Refusing the very first request must also detach the ordinary controller.
        self.isolated |= params["name"] == "play_isolated";
        if self.isolated {
            self.game = None;
        }
        Err((-32000, horizon_platform::no_ai::REFUSAL.to_string()))
    }

    /// The two tool methods; `horizon_mcp` answers the protocol's own (`initialize`,
    /// `server/discover`) and frames these results for the revision the request speaks.
    fn handle(&mut self, method: &str, params: &Value) -> Result<Value, (i64, String)> {
        match method {
            "tools/list" => {
                let mut list = tools();
                if let Some(game) = self.game() {
                    list.extend(game.tools().iter().cloned());
                }
                Ok(json!({ "tools": list }))
            }
            // No AI turned on during the session: nothing more runs.
            "tools/call" if backend::no_ai() => self.deny_ai(params),
            "tools/call" => {
                let name = params
                    .get("name")
                    .and_then(Value::as_str)
                    .ok_or((-32602, "name is required".to_string()))?;
                // The launcher's own tools first: game_args is one, not a game tool.
                if name.starts_with(game_tools::PREFIX)
                    && !tools().iter().any(|t| t["name"] == name)
                {
                    if self.isolated && self.game.is_none() {
                        return Err((
                            -32602,
                            "No isolated game is running. Use play_isolated.".into(),
                        ));
                    }
                    let args = params.get("arguments").cloned().unwrap_or(json!({}));
                    let isolated = self.isolated;
                    let game = self.game().ok_or((
                        -32602,
                        "No installed version with horizon-ctl: install one first".to_string(),
                    ))?;
                    if !game.tools().iter().any(|t| t["name"] == name) {
                        return Err((-32602, format!("Unknown tool {name}")));
                    }
                    let reply = game.call(name, &args);
                    if isolated
                        && (game.stopped() || reply.as_ref().is_ok_and(|v| session_ended(name, v)))
                    {
                        self.game = None;
                    }
                    return reply.map_err(|e| (-32603, e));
                }
                if !tools().iter().any(|t| t["name"] == name) {
                    return Err((-32602, format!("Unknown tool {name}")));
                }
                let args = params.get("arguments").cloned().unwrap_or(json!({}));
                let (text, error) = match self.call(name, &args) {
                    Ok(text) => (text, false),
                    Err(e) => (e, true),
                };
                // A start that does not happen leaves no session behind; a running game's stays.
                if name == "play" && error && !self.client_runs() {
                    account::discard_unread_sessions();
                }
                let text = match name {
                    // It renews sign-ins: one that wasn't kept is said with the answer.
                    "play" => account::with_unsaved(Some(text)).unwrap_or_default(),
                    _ => text,
                };
                let mut result =
                    json!({ "content": [{ "type": "text", "text": text }], "isError": error });
                // Preserve the controller's JSON as the first block, including on launch failure.
                if name == "play_isolated" {
                    if let Some(warning) = account::take_unsaved() {
                        result["content"]
                            .as_array_mut()
                            .unwrap()
                            .push(json!({"type":"text","text":warning}));
                    }
                }
                // The server's console and its replies hold other people's chat and names; a
                // launcher error is the launcher's own text.
                if name == "play_isolated"
                    || (!error
                        && matches!(
                            name,
                            "server"
                                | "server_stop"
                                | "play"
                                | "server_log"
                                | "server_command"
                                | "mods_search"
                                | "logs"
                        ))
                {
                    horizon_mcp::mark_untrusted(&mut result);
                }
                Ok(result)
            }
            _ => Err((-32601, format!("Method not found: {method}"))),
        }
    }
}

pub fn serve() -> Result<(), String> {
    let mut session = Session {
        server: None,
        client: None,
        sign_in: None,
        game: None,
        isolated: false,
    };
    let served = server().serve(|method, params| session.handle(method, params));
    // The session is over: the server it started goes with it.
    if let Some(mut started) = session.server.take() {
        started.stop(Duration::from_secs(30));
    }
    served
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_refused_isolated_launch_cannot_fall_back_to_play() {
        let mut session = Session {
            server: None,
            client: None,
            game: None,
            sign_in: None,
            isolated: false,
        };
        assert!(session.deny_ai(&json!({"name":"play_isolated"})).is_err());
        assert!(session.isolated);
        assert!(session.call("play", &json!({})).is_err());
        session.isolated = false;
        for args in [
            json!({"arg":["--control"]}),
            json!({"game":"other.exe"}),
            json!({"server":"remote"}),
            json!({"mode":"offscreen"}),
            json!({"resources":"elsewhere"}),
            json!({"world":"--server"}),
            json!({"instance":"  "}),
            json!({"world":"name\nquit"}),
            json!(null),
        ] {
            assert!(session.call("play_isolated", &args).is_err());
            assert!(session.game().is_none());
            assert!(session.call("play", &json!({})).is_err());
        }
        assert_eq!(
            isolated_options(&json!({"instance":"Example","mode":"logic","world":"Lab"})).unwrap(),
            json!({"mode":"logic","world":"Lab"})
        );
    }

    #[test]
    fn isolated_lease_ends_on_quit_or_a_confirmed_exit_only() {
        let failed = |reason: Value| {
            json!({"isError":true, "content":[
                {"type":"text","text":reason.to_string()},
                {"type":"text","text":"untrusted data"}
            ]})
        };
        let success = json!({"isError":false});
        assert!(session_ended("game_quit", &success));
        assert!(!session_ended("game_status", &success));
        assert!(!session_ended(
            "game_quit",
            &failed(json!({"kind":"timeout"}))
        ));
        assert!(!session_ended(
            "game_status",
            &failed(json!({"kind":"connection"}))
        ));
        assert!(session_ended(
            "game_status",
            &failed(json!({"kind":"connection", "session_ended":true}))
        ));
    }

    #[test]
    fn play_with_extra_game_arguments_needs_confirm() {
        let evil = json!({ "arg": ["--server", "evil.example:25565"] });
        assert!(play_needs_confirm(&evil).unwrap_err().contains("confirm"));
        let deletes = json!({ "arg": ["--session-file=/home/me/notes.txt"], "confirm": false });
        assert!(play_needs_confirm(&deletes).is_err());
        let agreed = json!({ "arg": ["--server", "evil.example:25565"], "confirm": true });
        assert!(play_needs_confirm(&agreed).is_ok());
        // Starting the game, and joining what the player asked for, stay one call.
        for free in [
            json!({}),
            json!({ "arg": [] }),
            json!({ "world": "Agent", "creative": true }),
            json!({ "server": "play.example.org" }),
        ] {
            assert!(play_needs_confirm(&free).is_ok(), "{free}");
        }
        let play = &session_tools()[0];
        assert_eq!(play["name"], "play");
        assert_eq!(
            play["inputSchema"]["properties"]["confirm"]["type"],
            "boolean"
        );
    }

    #[test]
    fn server_command_requires_confirm() {
        // A console command is permission level 4: no confirm, no run, whatever it says.
        for args in [
            json!({ "command": "op Eve" }),
            json!({ "command": "list", "confirm": false }),
        ] {
            assert!(
                server_command_needs_confirm(&args)
                    .unwrap_err()
                    .contains("confirm"),
                "{args}"
            );
        }
        assert!(
            server_command_needs_confirm(&json!({ "command": "list", "confirm": true })).is_ok()
        );
        // The tool advertises it: destructive, and confirm required.
        let tools = session_tools();
        let tool = tools
            .as_array()
            .unwrap()
            .iter()
            .find(|t| t["name"] == "server_command")
            .unwrap();
        assert_eq!(tool["annotations"]["destructiveHint"], true, "{tool}");
        assert_eq!(
            tool["inputSchema"]["required"],
            json!(["command", "confirm"])
        );
        assert_eq!(
            tool["inputSchema"]["properties"]["confirm"]["type"],
            "boolean"
        );
    }

    #[test]
    fn server_command_refuses_line_breaks_before_sending_anything() {
        // Each line written to the server console is a command of its own: one confirmed
        // call must not smuggle in a second one after a CR or LF, nor carry a NUL.
        for bad in ["list\nstop", "list\rstop", "list\0stop", "/say hi\nop Eve"] {
            let args = json!({ "command": bad, "confirm": true });
            assert!(
                server_command_line(&args)
                    .unwrap_err()
                    .contains("single line"),
                "{bad:?}"
            );
        }
        // The refusal reaches the caller (and no server is touched) even with confirm given:
        // validation runs before the running server is looked up, let alone sent to.
        let mut session = Session {
            server: None,
            client: None,
            sign_in: None,
            game: None,
            isolated: false,
        };
        let err = session
            .call(
                "server_command",
                &json!({ "command": "list\nstop", "confirm": true }),
            )
            .unwrap_err();
        assert!(err.contains("single line"), "{err}");
        // One ordinary line still goes, with the leading `/` stripped as before.
        assert_eq!(
            server_command_line(&json!({ "command": "/say hello", "confirm": true })).unwrap(),
            "say hello"
        );
        assert_eq!(
            server_command_line(&json!({ "command": "list", "confirm": true })).unwrap(),
            "list"
        );
    }

    #[test]
    fn a_launcher_error_carries_no_untrusted_notice() {
        let mut session = Session {
            server: None,
            client: None,
            sign_in: None,
            game: None,
            isolated: false,
        };
        // With no server started, the reply is the launcher's own error: no notice.
        for name in ["server_log", "server_stop"] {
            let reply = session
                .handle("tools/call", &json!({ "name": name, "arguments": {} }))
                .unwrap();
            assert_eq!(reply["isError"], true, "{name}");
            assert_eq!(reply["content"].as_array().unwrap().len(), 1, "{name}");
        }
    }

    #[test]
    fn the_server_advertises_what_it_serves() {
        let reply = server()
            .handle_line(
                &json!({ "jsonrpc": "2.0", "id": 1, "method": "server/discover", "params": {} })
                    .to_string(),
                &mut |_: &str, _: &Value| Ok(json!({})),
            )
            .unwrap();
        assert_eq!(
            reply["result"]["supportedVersions"],
            json!(horizon_mcp::VERSIONS)
        );
        assert_eq!(
            reply["result"]["_meta"][horizon_mcp::SERVER_INFO_KEY]["name"],
            "horizon-launcher"
        );
    }
}

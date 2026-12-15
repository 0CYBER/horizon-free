//! `horizon-server init`: the first run (docs/server.md, section 3). It asks about the EULA, the world, the
//! port and who may join, imports an existing `server.properties`, finds the game, and writes `server.toml`.
//! Every question has a flag, so it also runs unattended (Docker, scripts).

use crate::engine;
use horizon_platform::java_properties::now_millis;
use horizon_platform::server_files::{
    eula,
    user_lists::{OpEntry, OpList, WhiteEntry, WhiteList},
};
use horizon_server_launch::{
    self as launch,
    config::{self, Config},
};
use std::{
    io::{BufRead, IsTerminal, Write},
    path::Path,
};

/// The answers given as flags; what is missing is asked, or defaulted with `yes`.
#[derive(Default)]
pub struct Answers {
    pub eula: bool,
    pub world: Option<String>,
    pub seed: Option<String>,
    /// A new world's preset (`level-type`), and its `generator-settings` JSON.
    pub level_type: Option<String>,
    pub generator_settings: Option<String>,
    pub port: Option<u16>,
    pub whitelist: Option<bool>,
    pub players: Vec<String>,
    pub op: Option<String>,
    /// online-mode (true unless set): players' Minecraft accounts are checked.
    pub online: Option<bool>,
    /// Take the default for every question not answered by a flag.
    pub yes: bool,
}

impl Answers {
    /// The answers in the environment, for containers: `HORIZON_EULA=true`, `HORIZON_WORLD`,
    /// `HORIZON_SEED`, `HORIZON_LEVEL_TYPE`, `HORIZON_GENERATOR_SETTINGS`, `HORIZON_PORT`,
    /// `HORIZON_WHITELIST=true|false` (also on/off, yes/no, 1/0), `HORIZON_PLAYERS` (names separated by commas),
    /// `HORIZON_OP` and `HORIZON_ONLINE=true|false`. Flags given on the command line win.
    pub fn from_env() -> Result<Self, String> {
        Self::from_lookup(|name| std::env::var(name).ok())
    }

    /// `from_env` over any source of variables, so tests need not touch the process environment.
    fn from_lookup(get: impl Fn(&str) -> Option<String>) -> Result<Self, String> {
        let var = |name: &str| get(name).filter(|v| !v.is_empty());
        // The words `config set` takes, plus 1/0. Anything else is an error: reading `HORIZON_ONLINE=1` as
        // false would open the server to unauthenticated players.
        let flag = |name: &str| -> Result<Option<bool>, String> {
            var(name)
                .map(|v| match v.to_ascii_lowercase().as_str() {
                    "true" | "on" | "yes" | "1" => Ok(true),
                    "false" | "off" | "no" | "0" => Ok(false),
                    _ => Err(format!("{name} is {v:?}: use true or false")),
                })
                .transpose()
        };
        Ok(Self {
            eula: flag("HORIZON_EULA")?.unwrap_or(false),
            world: var("HORIZON_WORLD"),
            seed: var("HORIZON_SEED"),
            level_type: var("HORIZON_LEVEL_TYPE"),
            generator_settings: var("HORIZON_GENERATOR_SETTINGS"),
            port: var("HORIZON_PORT")
                .map(|p| {
                    p.parse()
                        .map_err(|_| format!("HORIZON_PORT is {p:?}: use a port number"))
                })
                .transpose()?,
            whitelist: flag("HORIZON_WHITELIST")?,
            players: var("HORIZON_PLAYERS")
                .map(|p| {
                    p.split([',', ' '])
                        .filter(|n| !n.is_empty())
                        .map(str::to_owned)
                        .collect()
                })
                .unwrap_or_default(),
            op: var("HORIZON_OP"),
            online: flag("HORIZON_ONLINE")?,
            yes: false,
        })
    }
}

struct Prompt {
    interactive: bool,
}

impl Prompt {
    fn ask(&self, question: &str, default: &str) -> String {
        if !self.interactive {
            return default.to_owned();
        }
        if default.is_empty() {
            print!("{question}: ");
        } else {
            print!("{question} [{default}]: ");
        }
        let _ = std::io::stdout().flush();
        let mut line = String::new();
        if std::io::stdin().lock().read_line(&mut line).unwrap_or(0) == 0 {
            return default.to_owned();
        }
        match line.trim() {
            "" => default.to_owned(),
            answer => answer.to_owned(),
        }
    }
    fn yes(&self, question: &str, default: bool) -> bool {
        let answer = self.ask(
            &format!("{question} ({})", if default { "Y/n" } else { "y/N" }),
            "",
        );
        match answer.to_ascii_lowercase().as_str() {
            "" => default,
            a => a.starts_with('y'),
        }
    }
}

pub fn run(dir: &Path, answers: Answers) -> Result<(), String> {
    std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let toml_path = dir.join(config::FILE);
    if toml_path.exists() {
        return Err(format!(
            "{} already exists: this server is set up. Edit it, or start the server with `horizon-server run`",
            toml_path.display()
        ));
    }
    let prompt = Prompt {
        interactive: !answers.yes && std::io::stdin().is_terminal(),
    };

    // An existing vanilla server folder: its settings become server.toml.
    let properties = dir.join(config::PROPERTIES);
    let mut cfg = if properties.exists() {
        let source = config::read_properties(&properties)?;
        let cfg = Config::import(&source)?;
        let kept = dir.join("server.properties.imported");
        std::fs::copy(&properties, &kept).map_err(|e| e.to_string())?;
        println!(
            "Imported server.properties into server.toml (the original is kept as {}).",
            kept.display()
        );
        cfg
    } else {
        Config::default()
    };

    // 1. The EULA: only a yes writes eula=true.
    let eula_path = dir.join("eula.txt");
    let agreed = eula::agreed(&eula_path).unwrap_or(false);
    if !agreed {
        println!(
            "Minecraft's End User License Agreement applies to running a server: {}",
            eula::EULA_LINK
        );
        let yes = answers.eula || (prompt.interactive && prompt.yes("Do you agree to it?", false));
        if !yes {
            let _ = std::fs::write(&eula_path, eula::file(now_millis(), false));
            return Err(
                "the server can't run until you agree to the EULA: run init again and answer yes, \
                 or pass --eula"
                    .into(),
            );
        }
        std::fs::write(&eula_path, eula::file(now_millis(), true)).map_err(|e| e.to_string())?;
    }

    // 2. The world: an existing one keeps its seed and its preset.
    cfg.world.name = answers
        .world
        .unwrap_or_else(|| prompt.ask("World name", &cfg.world.name));
    let world = dir.join(&cfg.world.name);
    if world.join("level.dat").exists() || horizon_platform::world::world_storage::is_native(&world)
    {
        println!("Using the existing world in {}.", cfg.world.name);
    } else {
        cfg.world.seed = answers
            .seed
            .unwrap_or_else(|| prompt.ask("Seed (empty for a random one)", &cfg.world.seed));
        if let Some(level_type) = answers.level_type {
            cfg.world.level_type = level_type;
        }
        if let Some(settings) = answers.generator_settings {
            cfg.world.generator_settings = settings;
        }
    }

    // 3. The port, checked free now rather than at the first start.
    cfg.server.port = match answers.port {
        Some(port) => port,
        None => prompt
            .ask("Port", &cfg.server.port.to_string())
            .parse()
            .map_err(|_| "the port must be a number from 1 to 65535".to_owned())?,
    };
    // Validate the prospective server.toml through the launch crate's owning parse boundary,
    // just as a server start does, before writing it or adding players. Config's internal
    // checks stay private to that crate rather than becoming a second public validation API.
    cfg = Config::parse(&config::render(&cfg))?;
    if std::net::TcpListener::bind(("0.0.0.0", cfg.server.port)).is_err() {
        println!(
            "Port {} is in use right now: stop what uses it, or change server.port in server.toml.",
            cfg.server.port
        );
    }

    // 4. Who may join.
    if let Some(online) = answers.online {
        cfg.server.online_mode = online;
    }
    cfg.server.whitelist = answers.whitelist.unwrap_or_else(|| {
        prompt.yes(
            "Only let in players you list (whitelist)?",
            cfg.server.whitelist,
        )
    });
    let mut players = answers.players;
    if players.is_empty() && cfg.server.whitelist {
        players = prompt
            .ask("Players to let in (names, separated by commas)", "")
            .split([',', ' '])
            .filter(|n| !n.is_empty())
            .map(str::to_owned)
            .collect();
    }
    let op = answers.op.or_else(|| {
        let first = players.first()?;
        prompt
            .yes(&format!("Make {first} an operator?"), true)
            .then(|| first.clone())
    });
    let op_level = cfg.op_permission_level(dir);
    add_players(
        dir,
        &players,
        op.as_deref(),
        cfg.server.online_mode,
        op_level,
    )?;

    // 5. The game and its files.
    match launch::program(&cfg, dir) {
        Ok(program) => {
            println!("Game: {}", program.display());
            if let Err(e) = engine::check_starts(&program) {
                println!("Warning: {e}");
            }
            match launch::resources(&cfg, dir, Some(&program)) {
                Ok(resources) => {
                    println!("Game files: {}", resources.display());
                    if let Err(e) = engine::check_prepared(&resources) {
                        println!("Warning: {e}");
                    }
                }
                Err(e) => println!("{e}"),
            }
        }
        Err(e) => println!("{e}"),
    }

    // Owner only: server.toml can hold the API token, the RCON password and the Discord webhook.
    // (Existing files keep their mode when the server rewrites them.)
    horizon_platform::server_files::private_file::write_private(&toml_path, config::render(&cfg))
        .map_err(|e| e.to_string())?;
    println!(
        "Wrote {}. Start the server with: horizon-server run --dir {}",
        toml_path.display(),
        dir.display()
    );
    if !cfg.server.online_mode {
        println!(
            "Note: online mode is off, so anyone can join under any name: keep the whitelist on, or play on a \
             LAN or a tailnet."
        );
    }
    Ok(())
}

/// Adds players to the whitelist (and one as an operator) in vanilla's files, with the profiles the server
/// will see: offline ones, or in online mode their accounts.
fn add_players(
    dir: &Path,
    players: &[String],
    op: Option<&str>,
    online: bool,
    op_level: i32,
) -> Result<(), String> {
    if !players.is_empty() {
        let mut white = WhiteList::new(dir.join("whitelist.json"));
        // A list it can't read would be replaced by only these players: stop instead.
        white.load().map_err(|e| {
            format!("whitelist.json: {e}; fix it or move it away, then run init again")
        })?;
        for name in players {
            white.add(WhiteEntry {
                user: crate::lists::account(name, online)?,
            });
        }
        println!("Whitelisted: {}", players.join(", "));
    }
    if let Some(name) = op {
        let mut ops = OpList::new(dir.join("ops.json"));
        ops.load()
            .map_err(|e| format!("ops.json: {e}; fix it or move it away, then run init again"))?;
        ops.add(OpEntry {
            user: crate::lists::account(name, online)?,
            // PlayerList.op: the level of `op-permission-level`.
            level: op_level,
            bypasses_player_limit: false,
        });
        println!("Operator: {name}");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env_of(pairs: &[(&str, &str)]) -> Result<Answers, String> {
        Answers::from_lookup(|name| {
            pairs
                .iter()
                .find(|(k, _)| *k == name)
                .map(|(_, v)| (*v).to_owned())
        })
    }

    #[test]
    fn environment_booleans_take_the_words_of_config_set() {
        let on = env_of(&[
            ("HORIZON_EULA", "1"),
            ("HORIZON_ONLINE", "Yes"),
            ("HORIZON_WHITELIST", "on"),
        ])
        .unwrap();
        assert!(on.eula);
        assert_eq!(on.online, Some(true));
        assert_eq!(on.whitelist, Some(true));
        let off = env_of(&[("HORIZON_ONLINE", "0"), ("HORIZON_WHITELIST", "FALSE")]).unwrap();
        assert_eq!(off.online, Some(false));
        assert_eq!(off.whitelist, Some(false));
        assert_eq!(env_of(&[]).unwrap().online, None);
    }

    #[test]
    fn an_unknown_environment_boolean_is_an_error_naming_the_variable() {
        let err = env_of(&[("HORIZON_ONLINE", "maybe")]).err().unwrap();
        assert!(err.contains("HORIZON_ONLINE"), "{err}");
        assert!(env_of(&[("HORIZON_EULA", "ture")]).is_err());
    }

    #[test]
    fn a_whitelist_init_cannot_read_is_left_alone() {
        let dir =
            std::env::temp_dir().join(format!("horizon-server-init-list-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let theirs = "[{\"uuid\": \"x\", \"name\": \"Kim\",}]";
        std::fs::write(dir.join("whitelist.json"), theirs).unwrap();
        assert!(add_players(&dir, &["Alex".into()], None, false, 4).is_err());
        assert_eq!(
            std::fs::read_to_string(dir.join("whitelist.json")).unwrap(),
            theirs
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    #[ignore = "daily"]
    fn unattended_init_writes_everything() {
        let dir = std::env::temp_dir().join(format!("horizon-server-init-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let answers = Answers {
            eula: true,
            world: Some("survival".into()),
            seed: Some("12345".into()),
            level_type: Some("minecraft:flat".into()),
            generator_settings: Some(
                r#"{"layers": [{"block": "minecraft:stone", "height": 1}]}"#.into(),
            ),
            port: Some(25599),
            whitelist: Some(true),
            players: vec!["Alex".into(), "Steve".into()],
            op: Some("Alex".into()),
            // Offline: no account lookups in a test.
            online: Some(false),
            yes: true,
        };
        run(&dir, answers).unwrap();
        let cfg = Config::load(&dir).unwrap();
        assert_eq!(
            (
                cfg.world.name.as_str(),
                cfg.world.seed.as_str(),
                cfg.server.port
            ),
            ("survival", "12345", 25599)
        );
        assert_eq!(cfg.world.level_type, "minecraft:flat");
        assert_eq!(
            cfg.world.generator_settings,
            r#"{"layers": [{"block": "minecraft:stone", "height": 1}]}"#
        );
        assert!(eula::agreed(&dir.join("eula.txt")).unwrap());
        assert!(!cfg.server.online_mode);
        let white = std::fs::read_to_string(dir.join("whitelist.json")).unwrap();
        assert!(
            white.contains("\"Alex\"") && white.contains("\"Steve\""),
            "{white}"
        );
        let ops = std::fs::read_to_string(dir.join("ops.json")).unwrap();
        assert!(
            ops.contains("\"Alex\"") && ops.contains("\"level\": 4"),
            "{ops}"
        );
        #[cfg(unix)]
        assert_eq!(
            std::os::unix::fs::PermissionsExt::mode(
                &std::fs::metadata(dir.join(config::FILE))
                    .unwrap()
                    .permissions()
            ) & 0o777,
            0o600,
            "server.toml holds secrets"
        );
        // A second init refuses to overwrite the configuration.
        assert!(run(&dir, Answers::default()).is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    #[ignore = "daily"]
    fn no_eula_no_server() {
        let dir = std::env::temp_dir().join(format!("horizon-server-eula-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let answers = Answers {
            yes: true,
            ..Answers::default()
        };
        assert!(run(&dir, answers).unwrap_err().contains("EULA"));
        assert!(!dir.join(config::FILE).exists());
        assert!(!eula::agreed(&dir.join("eula.txt")).unwrap());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// `Config::check` refuses these at every start, so `init` must not write a `server.toml` that holds them.
    #[test]
    #[ignore = "daily"]
    fn init_refuses_a_port_or_world_name_the_server_would_refuse() {
        for (label, world, port, refusal) in [
            ("port-0", None, Some(0), "server.port"),
            ("world-slash", Some("a/b"), Some(25597), "world.name"),
            ("world-dotdot", Some(".."), Some(25597), "world.name"),
            ("world-logs", Some("logs"), Some(25597), "world.name"),
        ] {
            let dir = std::env::temp_dir().join(format!(
                "horizon-server-init-refuses-{label}-{}",
                std::process::id()
            ));
            let _ = std::fs::remove_dir_all(&dir);
            let answers = Answers {
                eula: true,
                world: world.map(str::to_owned),
                port,
                whitelist: Some(false),
                online: Some(false),
                yes: true,
                ..Default::default()
            };
            match run(&dir, answers) {
                Err(e) => assert!(e.contains(refusal), "{label}: {e}"),
                Ok(()) => panic!("{label}: init accepted it"),
            }
            assert!(
                !dir.join(config::FILE).exists(),
                "{label}: server.toml written"
            );
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    #[test]
    #[ignore = "daily"]
    fn init_op_gets_the_op_permission_level_of_the_imported_properties() {
        // `PlayerList.op` writes `operatorUserPermissions()`, the level of `op-permission-level`.
        let dir = std::env::temp_dir().join(format!(
            "horizon-server-init-op-level-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(config::PROPERTIES), "op-permission-level=2\n").unwrap();
        let answers = Answers {
            eula: true,
            port: Some(25598),
            whitelist: Some(false),
            op: Some("Alex".into()),
            online: Some(false),
            yes: true,
            ..Default::default()
        };
        run(&dir, answers).unwrap();
        let ops = std::fs::read_to_string(dir.join("ops.json")).unwrap();
        assert!(ops.contains("\"level\": 2,"), "{ops}");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}

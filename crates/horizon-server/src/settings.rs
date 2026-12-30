//! `horizon-server config`: read server.toml's settings, and change them the way the server checks them
//! (docs/server.md, section 4). A running server takes what vanilla can change live through its console
//! (difficulty, the default game mode, the whitelist) and through its management settings (the message of the
//! day, the player limit) at once; the rest applies at the next start.

use crate::{api::Client, engine};
use horizon_server_launch::config;
use serde_json::{Value, json};
use std::{collections::BTreeSet, path::Path};

/// `config [--json]` and `config set KEY=VALUE... [--json]`.
pub fn command(dir: &Path, args: &[String]) -> Result<(), String> {
    let as_json = args.iter().any(|a| a == "--json");
    let args: Vec<&str> = args
        .iter()
        .map(String::as_str)
        .filter(|a| *a != "--json")
        .collect();
    match args.as_slice() {
        [] => show(dir, as_json),
        ["set", changes @ ..] if !changes.is_empty() => {
            let outcome = set(dir, changes)?;
            if as_json {
                println!("{}", outcome.to_json());
            } else {
                print!("{}", outcome.describe());
            }
            Ok(())
        }
        _ => Err(
            "config takes no arguments, or `set KEY=VALUE...` (for example: config set world.difficulty=hard)"
                .into(),
        ),
    }
}

fn show(dir: &Path, as_json: bool) -> Result<(), String> {
    let table = shown(dir)?;
    if as_json {
        println!("{table}");
        return Ok(());
    }
    for (section, values) in table.as_object().into_iter().flatten() {
        for (key, value) in values.as_object().into_iter().flatten() {
            println!("{section}.{key} = {value}");
        }
    }
    Ok(())
}

/// What `config set` did.
#[derive(Debug, Default, PartialEq)]
pub struct Outcome {
    /// Every setting written to server.toml.
    pub saved: Vec<String>,
    /// Those the running server took at once.
    pub applied: Vec<String>,
    /// Those that wait for the game's next start, while it runs.
    pub restart: Vec<String>,
    pub running: bool,
}

impl Outcome {
    pub fn to_json(&self) -> Value {
        json!({
            "saved": self.saved,
            "applied": self.applied,
            "restart": self.restart,
            "running": self.running,
        })
    }

    fn describe(&self) -> String {
        if !self.running {
            return format!(
                "Saved {}: the server uses them from its next start.\n",
                self.saved.join(", ")
            );
        }
        let mut out = String::new();
        if !self.applied.is_empty() {
            out += &format!("Applied now: {}\n", self.applied.join(", "));
        }
        if !self.restart.is_empty() {
            out += &format!(
                "Saved; restart the server to apply: {} (`horizon-server restart`)\n",
                self.restart.join(", ")
            );
        }
        out
    }
}

/// One `KEY=VALUE`: the section, the field and the value as server.toml types it.
pub fn parse_change(
    current: &toml::Table,
    change: &str,
) -> Result<(String, String, toml::Value), String> {
    let (key, text) = change
        .split_once('=')
        .ok_or_else(|| format!("{change:?}: write KEY=VALUE, like world.difficulty=hard"))?;
    let (section, field) = key
        .trim()
        .split_once('.')
        .ok_or_else(|| format!("{key:?}: name a setting as section.name, like server.port"))?;
    let text = text.trim();
    // `[engine] parallel_tick` is the one setting that is a boolean or a word (`true`, `false`,
    // `"auto"`), so its own type says nothing about what it takes (config.rs, `ParallelTick`).
    if (section, field) == ("engine", "parallel_tick") {
        let value = match text {
            "true" | "on" | "yes" => toml::Value::Boolean(true),
            "false" | "off" | "no" => toml::Value::Boolean(false),
            "auto" => toml::Value::String("auto".into()),
            _ => {
                return Err(format!(
                    "{key} is {text:?}: use true, false or auto (auto: the game decides)"
                ));
            }
        };
        return Ok((section.to_owned(), field.to_owned(), value));
    }
    let value = if section == "properties" {
        config::loose_value(text)
    } else {
        let like = current
            .get(section)
            .and_then(|s| lookup_field(s, field))
            .cloned()
            .or_else(|| optional_setting_type(current, section, field))
            .ok_or_else(|| {
                format!("{key} is not a setting (`horizon-server config` lists them)")
            })?;
        match like {
            toml::Value::Boolean(_) => toml::Value::Boolean(match text {
                "true" | "on" | "yes" => true,
                "false" | "off" | "no" => false,
                _ => return Err(format!("{key} is on or off: use true or false")),
            }),
            toml::Value::Integer(_) => toml::Value::Integer(
                text.parse()
                    .map_err(|_| format!("{key} is a number, not {text:?}"))?,
            ),
            toml::Value::Array(_) => toml::Value::Array(
                toml::de::ValueDeserializer::parse(text)
                    .and_then(serde::Deserialize::deserialize)
                    .map_err(|_| format!("{key} is a list: use a TOML array literal"))?,
            ),
            _ => toml::Value::String(text.to_owned()),
        }
    };
    if let (Some(range), toml::Value::Integer(n)) = (range(section, field), &value)
        && !range.contains(n)
    {
        return Err(format!(
            "{key} is {n}: use {} to {}",
            range.start(),
            range.end()
        ));
    }
    Ok((section.to_owned(), field.to_owned(), value))
}

/// Looks up a flat key or one-level nested subtable key (`sub.leaf`) inside a section table.
fn lookup_field<'a>(section_val: &'a toml::Value, field: &str) -> Option<&'a toml::Value> {
    if let Some(direct) = section_val.get(field) {
        return Some(direct);
    }
    let (sub, leaf) = field.split_once('.')?;
    section_val.get(sub)?.get(leaf)
}

/// An empty local_hosts is omitted from serialization. Only a mod that already has a rule
/// may acquire this optional grant through config set.
fn existing_local_hosts(current: &toml::Table, section: &str, field: &str) -> bool {
    section == "mod_http"
        && field.split_once('.').is_some_and(|(id, leaf)| {
            leaf == "local_hosts"
                && current
                    .get(section)
                    .and_then(|rules| rules.get(id))
                    .is_some_and(toml::Value::is_table)
        })
}

/// Type prototypes for optional settings omitted from the serialized default table
/// (`skip_serializing_if`), so `config set` accepts them on a default `server.toml`.
fn optional_setting_type(current: &toml::Table, section: &str, field: &str) -> Option<toml::Value> {
    match (section, field) {
        _ if existing_local_hosts(current, section, field) => Some(toml::Value::Array(Vec::new())),
        ("entities", "despawn_range_hard" | "despawn_range_soft") => Some(toml::Value::Integer(0)),
        (
            "entities",
            "spawn_limits.monster"
            | "spawn_limits.creature"
            | "spawn_limits.ambient"
            | "spawn_limits.axolotls"
            | "spawn_limits.underground_water_creature"
            | "spawn_limits.water_creature"
            | "spawn_limits.water_ambient",
        ) => Some(toml::Value::Integer(0)),
        (
            "exploits",
            "disable_rail_duplication"
            | "disable_carpet_duplication"
            | "disable_gravity_block_duplication"
            | "disable_tnt_duplication"
            | "disable_vanilla_chunk_loaders",
        ) => Some(toml::Value::Boolean(false)),
        ("virtual_operator", "enabled") => Some(toml::Value::Boolean(false)),
        ("virtual_operator", "name" | "uuid") => Some(toml::Value::String(String::new())),
        ("virtual_operator", "log_capacity") => Some(toml::Value::Integer(0)),
        _ => None,
    }
}

/// The values vanilla uses for the numbers it clamps (`ChunkMap.setServerViewDistance` keeps the view
/// distance within 2 to 32). The simulation distance has no clamp in vanilla: 0 and 1 tick less than 2, and
/// past 32 the tickets reach no further.
pub(crate) fn range(section: &str, field: &str) -> Option<std::ops::RangeInclusive<i64>> {
    match (section, field) {
        ("server", "view_distance") => Some(2..=32),
        ("server", "simulation_distance") => Some(0..=32),
        // Horizon's own far ring has no vanilla bound: the server owner picks it (the game reads an int).
        ("server", "max_view_distance") => Some(0..=i64::from(i32::MAX)),
        ("server", "max_viewed_loaded_chunks" | "max_viewed_ticking_chunks") => Some(0..=65536),
        (
            "server",
            "max_viewed_loaded_chunks_per_level" | "max_viewed_ticking_chunks_per_level",
        ) => Some(0..=1_048_576),
        ("server", "max_players") => Some(1..=1000),
        ("backups", "keep") => Some(config::BACKUPS_KEEP),
        ("backups", "replaced_keep") => Some(config::BACKUPS_REPLACED_KEEP),
        ("entities", "despawn_range_hard") => Some(1..=128),
        ("entities", "despawn_range_soft") => Some(1..=127),
        (
            "entities",
            "spawn_limits.monster"
            | "spawn_limits.creature"
            | "spawn_limits.ambient"
            | "spawn_limits.axolotls"
            | "spawn_limits.underground_water_creature"
            | "spawn_limits.water_creature"
            | "spawn_limits.water_ambient",
        ) => Some(0..=i64::from(config::MAX_SPAWN_LIMIT)),
        ("virtual_operator", "log_capacity") => Some(16..=4096),
        _ => None,
    }
}

/// The control line that applies a setting to a running game, if there is a way to: a console command, or the
/// management setting (`serversettings/motd/set` and the like) that the management protocol uses;
/// `Some("")` for the settings the supervisor itself reads every time (backups, updates).
pub fn live_line(section: &str, field: &str, value: &toml::Value) -> Option<String> {
    let setting = |name: &str, value: Value| {
        let request = json!({ "method": format!("serversettings/{name}/set"), "value": value });
        // Connection 0: no RPC client made this change, the command line did.
        Some(format!("management 0 {request}"))
    };
    match (section, field, value) {
        ("server", "motd", toml::Value::String(text)) => setting("motd", json!(text)),
        (
            "server",
            "max_players" | "view_distance" | "simulation_distance",
            toml::Value::Integer(n),
        ) => setting(field, json!(n)),
        _ => live_command(section, field, value).map(|line| {
            if line.is_empty() {
                line
            } else {
                format!("console {line}")
            }
        }),
    }
}

/// Sends the running game one control line on its endpoint, and says whether it took it.
pub fn ask_game(dir: &Path, line: &str) -> bool {
    engine::Control::connect(dir)
        .and_then(|mut game| game.ask(line))
        .is_ok_and(|reply| reply.get("error").is_none())
}

/// The console command that applies a setting to a running game, if vanilla has one; `Some("")` for the
/// settings the supervisor itself reads every time (backups, updates).
pub fn live_command(section: &str, field: &str, value: &toml::Value) -> Option<String> {
    let text = match value {
        toml::Value::String(s) => s.clone(),
        other => other.to_string(),
    };
    match (section, field) {
        ("world", "difficulty") => Some(format!("difficulty {text}")),
        ("world", "game_mode") => Some(format!("defaultgamemode {text}")),
        ("server", "whitelist") => Some(format!(
            "whitelist {}",
            if value.as_bool() == Some(true) {
                "on"
            } else {
                "off"
            }
        )),
        ("backups" | "updates", _) => Some(String::new()),
        _ => None,
    }
}

pub fn set(dir: &Path, changes: &[&str]) -> Result<Outcome, String> {
    let client = Client::open(dir)?;
    let up = client.as_ref().is_some_and(|c| {
        c.call("GET", "/api/v1/status", None)
            .is_ok_and(|s| s["phase"] == "running")
    });
    let run = |line: &str| up && ask_game(dir, line);
    apply(dir, changes, client.is_some().then_some(&run))
}

/// Writes the changes to server.toml, then sends a running server (`live` sends the game a control line and
/// says whether it took it) what it can take at once.
pub fn apply(
    dir: &Path,
    changes: &[&str],
    live: Option<&dyn Fn(&str) -> bool>,
) -> Result<Outcome, String> {
    let current = toml::Table::try_from(config::Config::load(dir)?).map_err(|e| e.to_string())?;
    let mut parsed = changes
        .iter()
        .map(|c| parse_change(&current, c))
        .collect::<Result<Vec<_>, _>>()?;
    // The file keeps the last value for each key. Send only those same final values to the game,
    // retaining their order, rather than applying superseded intermediate values.
    let mut seen = BTreeSet::new();
    parsed.reverse();
    parsed.retain(|(section, field, _)| seen.insert((section.clone(), field.clone())));
    parsed.reverse();
    config::update_all(dir, &parsed)?;
    let mut outcome = Outcome {
        saved: parsed.iter().map(|(s, f, _)| format!("{s}.{f}")).collect(),
        ..Outcome::default()
    };
    let Some(live) = live else {
        return Ok(outcome);
    };
    outcome.running = true;
    for (section, field, value) in &parsed {
        let key = format!("{section}.{field}");
        let old = current.get(section).and_then(|s| lookup_field(s, field));
        // A missing canonical local_hosts is an empty grant, not a setting change.
        // Other optional type prototypes do not necessarily describe their actual defaults.
        let unchanged = old == Some(value)
            || (old.is_none()
                && existing_local_hosts(&current, section, field)
                && value.as_array().is_some_and(Vec::is_empty));
        match live_line(section, field, value) {
            _ if unchanged => {}
            Some(line) if line.is_empty() => outcome.applied.push(key),
            Some(line) if live(&line) => outcome.applied.push(key),
            _ => outcome.restart.push(key),
        }
    }
    Ok(outcome)
}

/// The settings the control API may change: none of `[engine]` and `[launch]` (which programs run), `[panel]` and `[api]`
/// (who can reach the server), `[discord]` (its webhook is a secret), nor the vanilla keys that open another remote console.
pub fn changeable_remotely(key: &str) -> bool {
    // Checked as written, but applied trimmed (parse_change): a key with any space in it,
    // " engine.path" for one, would pass here as another section and be written as itself.
    // A `=` is refused too: "{key}={value}" is split at the first one, so "anticheat.strikes="
    // would be judged as the field `strikes=` and applied as the refused `anticheat.strikes`.
    if key
        .chars()
        .any(|c| c.is_whitespace() || c.is_control() || c == '=')
    {
        return false;
    }
    let (section, field) = key.split_once('.').unwrap_or((key, ""));
    !matches!(section, "engine" | "launch" | "panel" | "api" | "discord" | "mod_http")
        // Selecting a backup directory is local server administration, not a remote API setting.
        && !(section == "backups" && field == "path")
        // Files the game writes to.
        && !(matches!(section, "anticheat" | "antidupe") && matches!(field, "log" | "strikes"))
        && !(section == "properties"
            && (field.starts_with("rcon.")
                || field.starts_with("management-server-")
                || matches!(field, "enable-rcon" | "enable-query" | "query.port")))
}

/// The settings as JSON, the API's secrets and the Discord webhook hidden.
pub fn shown(dir: &Path) -> Result<Value, String> {
    let mut table = toml::Table::try_from(config::Config::load(dir)?).map_err(|e| e.to_string())?;
    for (section, field) in [
        ("api", "token"),
        ("api", "tls_keystore_password"),
        ("discord", "webhook"),
    ] {
        if let Some(secret) = table
            .get_mut(section)
            .and_then(|a| a.get_mut(field))
            .filter(|t| t.as_str() != Some(""))
        {
            *secret = toml::Value::String("(set)".into());
        }
    }
    serde_json::to_value(&table).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_the_api_may_not_change_stay_refused_however_spaced() {
        for key in [
            "engine.path",
            "launch.before",
            "launch.wrapper",
            "launch.after",
            "launch.env",
            "mod_http.audit.hosts",
            "mod_http.audit.local_hosts",
            " engine.path",
            "\tapi.allow_public",
            "discord.webhook ",
            " properties.enable-rcon",
            "properties. rcon.password",
            "panel\n.allow_public",
            "anticheat.log",
            "anticheat.strikes",
            "anticheat.strikes=",
            "antidupe.log",
            "engine.path=x",
            "properties.rcon.password=",
            "backups.path",
            " backups.path",
        ] {
            assert!(!changeable_remotely(key), "{key:?}");
        }
        assert!(changeable_remotely("world.difficulty"));
        assert!(changeable_remotely("properties.motd"));
        assert!(changeable_remotely("anticheat.alerts"));
        assert!(changeable_remotely("antidupe.alerts"));
    }

    #[test]
    fn backups_keep_zero_is_refused() {
        let table = toml::Table::try_from(config::Config::default()).unwrap();
        assert!(parse_change(&table, "backups.keep=0").is_err());
        assert!(parse_change(&table, "backups.replaced_keep=1001").is_err());
        assert!(parse_change(&table, "backups.replaced_keep=0").is_ok());
    }

    #[test]
    fn backups_path_is_saved_and_applies_live() {
        let dir = std::env::temp_dir().join(format!(
            "horizon-server-backup-path-setting-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(config::FILE), config::TEMPLATE).unwrap();
        let outcome = apply(
            &dir,
            &["backups.path=/mnt/hdd/backups"],
            Some(&|_: &str| false),
        )
        .unwrap();
        assert_eq!(outcome.saved, ["backups.path"]);
        assert_eq!(outcome.applied, ["backups.path"]);
        assert!(outcome.restart.is_empty());
        assert_eq!(
            config::Config::load(&dir).unwrap().backups.path,
            "/mnt/hdd/backups"
        );
        assert!(shown(&dir).unwrap()["backups"]["path"] == "/mnt/hdd/backups");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    fn table() -> toml::Table {
        toml::Table::try_from(config::Config::default()).unwrap()
    }

    #[test]
    fn changes_take_the_settings_types() {
        let t = table();
        assert_eq!(
            parse_change(&t, "server.max_players=8").unwrap(),
            (
                "server".into(),
                "max_players".into(),
                toml::Value::Integer(8)
            )
        );
        assert_eq!(
            parse_change(&t, "server.whitelist=off").unwrap().2,
            toml::Value::Boolean(false)
        );
        assert_eq!(
            parse_change(&t, "server.motd= Friends only ").unwrap().2,
            toml::Value::String("Friends only".into())
        );
        // Vanilla clamps the view distance only: a simulation distance of 1 is kept.
        assert_eq!(
            parse_change(&t, "server.simulation_distance=1").unwrap().2,
            toml::Value::Integer(1)
        );
        assert_eq!(
            parse_change(&t, "properties.spawn-protection=0").unwrap(),
            (
                "properties".into(),
                "spawn-protection".into(),
                toml::Value::Integer(0)
            )
        );
        // The far ring has no 32-chunk cap, unlike vanilla's view distance.
        assert_eq!(
            parse_change(&t, "server.max_view_distance=96").unwrap().2,
            toml::Value::Integer(96)
        );
        for (bad, says) in [
            ("server.view_distance=40", "use 2 to 32"),
            ("server.view_distance=1", "use 2 to 32"),
            ("server.simulation_distance=33", "use 0 to 32"),
            ("server.max_view_distance=-1", "use 0 to"),
            ("server.max_players=many", "is a number"),
            ("server.online_mode=maybe", "use true or false"),
            ("server.colour=red", "is not a setting"),
            ("difficulty=hard", "section.name"),
            ("world.difficulty", "KEY=VALUE"),
        ] {
            let e = parse_change(&t, bad).unwrap_err();
            assert!(e.contains(says), "{bad}: {e}");
        }
    }

    /// `[engine] parallel_tick` is the one setting whose values are a boolean or a word, so
    /// `config set` takes `true`, `false` and `auto`, and refuses anything else.
    #[test]
    fn parallel_tick_takes_true_false_and_auto() {
        let t = table();
        let value = |change: &str| parse_change(&t, change).unwrap().2;
        assert_eq!(
            value("engine.parallel_tick=true"),
            toml::Value::Boolean(true)
        );
        assert_eq!(
            value("engine.parallel_tick=off"),
            toml::Value::Boolean(false)
        );
        assert_eq!(
            parse_change(&t, "engine.parallel_tick=auto").unwrap(),
            (
                "engine".into(),
                "parallel_tick".into(),
                toml::Value::String("auto".into())
            )
        );
        // What `config set` writes, `server.toml` reads back as Auto.
        assert_eq!(
            config::Config::parse("[engine]\nparallel_tick = \"auto\"\n")
                .unwrap()
                .engine
                .parallel_tick,
            config::ParallelTick::Auto
        );
        let e = parse_change(&t, "engine.parallel_tick=sometimes").unwrap_err();
        assert!(e.contains("true, false or auto"), "{e}");
    }

    #[test]
    fn vanilla_changes_these_live() {
        let s = |v: &str| toml::Value::String(v.into());
        assert_eq!(
            live_command("world", "difficulty", &s("hard")).as_deref(),
            Some("difficulty hard")
        );
        assert_eq!(
            live_command("world", "game_mode", &s("creative")).as_deref(),
            Some("defaultgamemode creative")
        );
        assert_eq!(
            live_command("server", "whitelist", &toml::Value::Boolean(false)).as_deref(),
            Some("whitelist off")
        );
        assert_eq!(
            live_command("backups", "every", &s("1h")).as_deref(),
            Some("")
        );
        assert_eq!(
            live_command("backups", "path", &s("/mnt/hdd/backups")).as_deref(),
            Some("")
        );
        assert_eq!(
            live_command("backups", "replaced_keep", &toml::Value::Integer(2)).as_deref(),
            Some("")
        );
        assert_eq!(
            live_command("server", "max_view_distance", &toml::Value::Integer(8)),
            None
        );
    }

    #[test]
    fn the_message_and_the_limits_go_to_the_management_settings() {
        let s = |v: &str| toml::Value::String(v.into());
        assert_eq!(
            live_line("server", "motd", &s("Friends \"only\"")).as_deref(),
            Some(r#"management 0 {"method":"serversettings/motd/set","value":"Friends \"only\""}"#)
        );
        for (field, line) in [
            (
                "max_players",
                r#"management 0 {"method":"serversettings/max_players/set","value":8}"#,
            ),
            (
                "view_distance",
                r#"management 0 {"method":"serversettings/view_distance/set","value":8}"#,
            ),
            (
                "simulation_distance",
                r#"management 0 {"method":"serversettings/simulation_distance/set","value":8}"#,
            ),
        ] {
            assert_eq!(
                live_line("server", field, &toml::Value::Integer(8)).as_deref(),
                Some(line)
            );
        }
        // The console ones keep their command, the supervisor's own settings need none.
        assert_eq!(
            live_line("world", "difficulty", &s("hard")).as_deref(),
            Some("console difficulty hard")
        );
        assert_eq!(live_line("backups", "every", &s("1h")).as_deref(), Some(""));
        assert_eq!(
            live_line("server", "max_view_distance", &toml::Value::Integer(8)),
            None
        );
    }

    #[test]
    fn a_running_server_is_sent_only_what_changed() {
        let dir = std::env::temp_dir().join(format!("horizon-server-live-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(config::FILE), config::TEMPLATE).unwrap();
        let sent = std::cell::RefCell::new(Vec::new());
        let game = |line: &str| {
            sent.borrow_mut().push(line.to_owned());
            true
        };
        let outcome = apply(
            &dir,
            &[
                "server.motd=Back at noon",
                "server.max_players=5",
                "server.view_distance=9",
                "server.max_view_distance=48",
            ],
            Some(&game),
        )
        .unwrap();
        assert_eq!(
            outcome.applied,
            ["server.motd", "server.max_players", "server.view_distance"]
        );
        assert_eq!(outcome.restart, ["server.max_view_distance"]);
        assert_eq!(
            *sent.borrow(),
            [
                r#"management 0 {"method":"serversettings/motd/set","value":"Back at noon"}"#,
                r#"management 0 {"method":"serversettings/max_players/set","value":5}"#,
                r#"management 0 {"method":"serversettings/view_distance/set","value":9}"#,
            ]
        );
        // The same values again change nothing, so nothing is sent.
        sent.borrow_mut().clear();
        let outcome = apply(
            &dir,
            &["server.motd=Back at noon", "server.max_players=5"],
            Some(&game),
        )
        .unwrap();
        assert!(outcome.applied.is_empty() && outcome.restart.is_empty());
        assert!(sent.borrow().is_empty());
        // A game that refuses leaves the setting for the next start.
        let refuses = |_: &str| false;
        let outcome = apply(&dir, &["server.motd=Closed"], Some(&refuses)).unwrap();
        assert_eq!(outcome.restart, ["server.motd"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn duplicate_arguments_apply_only_the_committed_final_values() {
        let dir = std::env::temp_dir().join(format!(
            "horizon-server-duplicate-settings-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let cases: &[(&str, &[&str], &str, &[&str], &[&str])] = &[
            (
                "restore",
                &["world.difficulty=hard", "world.difficulty=normal"],
                "normal",
                &[],
                &["world.difficulty"],
            ),
            (
                "last",
                &["world.difficulty=hard", "world.difficulty=easy"],
                "easy",
                &["console difficulty easy"],
                &["world.difficulty"],
            ),
            (
                "other",
                &[
                    "world.difficulty=hard",
                    "server.whitelist=on",
                    "world.difficulty=easy",
                ],
                "easy",
                &["console whitelist on", "console difficulty easy"],
                &["server.whitelist", "world.difficulty"],
            ),
        ];
        for &(name, changes, difficulty, lines, saved) in cases {
            let home = dir.join(name);
            std::fs::create_dir_all(&home).unwrap();
            std::fs::write(home.join(config::FILE), config::TEMPLATE).unwrap();
            config::update(&home, "server", "whitelist", toml::Value::Boolean(false)).unwrap();
            config::update(
                &home,
                "world",
                "difficulty",
                toml::Value::String("normal".into()),
            )
            .unwrap();
            assert_eq!(
                config::Config::load(&home).unwrap().world.difficulty,
                "normal"
            );
            let sent = std::cell::RefCell::new(Vec::new());
            let live = |line: &str| {
                sent.borrow_mut().push(line.to_owned());
                true
            };
            let outcome = apply(&home, changes, Some(&live)).unwrap();
            let committed = config::Config::load(&home).unwrap();
            assert_eq!(committed.world.difficulty, difficulty);
            assert_eq!(
                sent.borrow().as_slice(),
                lines,
                "{name}: live changes must match the final file"
            );
            assert_eq!(
                outcome.saved, saved,
                "{name}: report each committed key once"
            );
            assert_eq!(outcome.applied.len(), lines.len());
            assert!(outcome.restart.is_empty());
            assert_eq!(committed.server.whitelist, name == "other");
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn invalid_duplicate_argument_batches_change_neither_file_nor_game() {
        let dir = std::env::temp_dir().join(format!(
            "horizon-server-invalid-duplicates-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(config::FILE);
        std::fs::write(&path, config::TEMPLATE).unwrap();
        let before = std::fs::read(&path).unwrap();
        let sent = std::cell::RefCell::new(Vec::new());
        let live = |line: &str| {
            sent.borrow_mut().push(line.to_owned());
            true
        };
        for changes in [
            &["world.difficulty=hard", "world.difficulty=impossible"][..],
            &["server.max_players=bad", "server.max_players=5"][..],
        ] {
            assert!(apply(&dir, changes, Some(&live)).is_err());
            assert_eq!(std::fs::read(&path).unwrap(), before);
            assert!(sent.borrow().is_empty());
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_stopped_server_saves_and_keeps_comments() {
        let dir =
            std::env::temp_dir().join(format!("horizon-server-settings-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(config::FILE), config::TEMPLATE).unwrap();
        let outcome = set(
            &dir,
            &[
                "world.difficulty=hard",
                "server.max_players=5",
                "backups.every=0",
            ],
        )
        .unwrap();
        assert_eq!(
            outcome,
            Outcome {
                saved: vec![
                    "world.difficulty".into(),
                    "server.max_players".into(),
                    "backups.every".into()
                ],
                ..Outcome::default()
            }
        );
        let text = std::fs::read_to_string(dir.join(config::FILE)).unwrap();
        assert!(
            text.contains("difficulty = \"hard\"          # peaceful, easy, normal or hard"),
            "{text}"
        );
        let cfg = config::Config::load(&dir).unwrap();
        assert_eq!(
            (cfg.server.max_players, cfg.backups.every.as_str()),
            (5, "0")
        );
        // Checked as the server checks it: nothing is written.
        assert!(set(&dir, &["world.difficulty=impossible"]).is_err());
        assert!(set(&dir, &["world.name=a/b", "server.port=1"]).is_err());
        assert_eq!(config::Config::load(&dir).unwrap(), cfg);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// `horizon-server help` says which settings `config set` gives a running server at once; every setting it
    /// names has a way to apply it (`live_line`).
    #[test]
    fn the_help_names_what_config_set_applies_at_once() {
        let help = crate::HELP;
        let paragraph = &help[help.find("  config set").unwrap()..];
        let paragraph = &paragraph[..paragraph.find("  import FILE").unwrap()];
        let (text, number) = (
            |s: &str| toml::Value::String(s.into()),
            |n| toml::Value::Integer(n),
        );
        for (named, section, field, value) in [
            ("difficulty", "world", "difficulty", text("hard")),
            ("default game mode", "world", "game_mode", text("creative")),
            (
                "whitelist",
                "server",
                "whitelist",
                toml::Value::Boolean(true),
            ),
            ("message of the day", "server", "motd", text("Hi")),
            ("player limit", "server", "max_players", number(8)),
            ("view distance", "server", "view_distance", number(8)),
            (
                "simulation distance",
                "server",
                "simulation_distance",
                number(8),
            ),
            ("backup", "backups", "keep", number(3)),
            ("update", "updates", "keep", number(2)),
        ] {
            assert!(
                live_line(section, field, &value).is_some(),
                "{section}.{field} is applied at once"
            );
            assert!(
                paragraph.contains(named),
                "the help names {named:?}: {paragraph}"
            );
        }
    }

    #[test]
    fn optional_entity_spawning_settings_work_with_config_set_on_a_default_file() {
        let dir = std::env::temp_dir().join(format!(
            "horizon-server-entity-settings-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(config::FILE), config::TEMPLATE).unwrap();

        let outcome = apply(&dir, &["entities.despawn_range_soft=24"], None).unwrap();
        assert_eq!(outcome.saved, ["entities.despawn_range_soft"]);
        let cfg = config::Config::load(&dir).unwrap();
        assert_eq!(cfg.entities.despawn_range_soft, Some(24));
        assert_eq!(cfg.entities.despawn_range_hard, None);

        let outcome = apply(
            &dir,
            &[
                "entities.despawn_range_hard=80",
                "entities.spawn_limits.monster=35",
                "entities.spawn_limits.ambient=0",
            ],
            None,
        )
        .unwrap();
        assert_eq!(
            outcome.saved,
            [
                "entities.despawn_range_hard",
                "entities.spawn_limits.monster",
                "entities.spawn_limits.ambient",
            ]
        );
        let cfg = config::Config::load(&dir).unwrap();
        assert_eq!(cfg.entities.despawn_range_soft, Some(24));
        assert_eq!(cfg.entities.despawn_range_hard, Some(80));
        assert_eq!(cfg.entities.spawn_limits.monster, Some(35));
        assert_eq!(cfg.entities.spawn_limits.ambient, Some(0));
        assert_eq!(cfg.entities.spawn_limits.creature, None);

        // Invalid values are refused without overwriting the saved file.
        assert!(apply(&dir, &["entities.despawn_range_hard=20"], None).is_err());
        assert!(apply(&dir, &["entities.despawn_range_hard=0"], None).is_err());
        assert!(apply(&dir, &["entities.spawn_limits.monsters=35"], None).is_err());
        assert_eq!(config::Config::load(&dir).unwrap(), cfg);

        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn config_set_updates_a_nested_inline_spawn_limit_without_losing_its_sibling() {
        let dir = std::env::temp_dir().join(format!(
            "horizon-server-inline-spawn-settings-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join(config::FILE);
        std::fs::write(
            &file,
            "[entities]\nspawn_limits = { monster = 70, ambient = 2 } # my spawn caps\n",
        )
        .unwrap();

        let outcome = apply(&dir, &["entities.spawn_limits.monster=35"], None).unwrap();
        assert_eq!(outcome.saved, ["entities.spawn_limits.monster"]);
        let saved = config::Config::load(&dir).unwrap();
        assert_eq!(saved.entities.spawn_limits.monster, Some(35));
        assert_eq!(saved.entities.spawn_limits.ambient, Some(2));
        assert!(
            std::fs::read_to_string(&file)
                .unwrap()
                .contains("# my spawn caps")
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn config_set_accepts_typed_discord_event_arrays_and_rejects_bad_lists() {
        let dir = std::env::temp_dir().join(format!(
            "horizon-server-event-list-settings-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join(config::FILE);
        std::fs::write(&file, config::TEMPLATE).unwrap();

        let outcome = apply(&dir, &[r#"discord.events=["chat", "kick"]"#], None).unwrap();
        assert_eq!(outcome.saved, ["discord.events"]);
        assert_eq!(
            config::Config::load(&dir).unwrap().discord.events,
            ["chat", "kick"]
        );
        let before = std::fs::read_to_string(&file).unwrap();
        for bad in [
            "discord.events=chat",
            "discord.events=1",
            r#"discord.events=["chat", "unknown-event"]"#,
            r#"discord.events=[1]"#,
            r#"discord.events=["chat""#,
            "discord.events=[\"chat\"]\nenabled = false",
        ] {
            assert!(apply(&dir, &[bad], None).is_err(), "{bad}");
            assert_eq!(std::fs::read_to_string(&file).unwrap(), before, "{bad}");
        }
        // An empty event list is valid too. A vanilla property remains a scalar string,
        // even when the value happens to look like a list.
        apply(
            &dir,
            &["discord.events=[]", r#"properties.horizon-test=["chat"]"#],
            None,
        )
        .unwrap();
        let saved = config::Config::load(&dir).unwrap();
        assert!(saved.discord.events.is_empty());
        assert_eq!(
            saved.properties.get("horizon-test"),
            Some(&toml::Value::String(r#"["chat"]"#.into()))
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn config_set_populates_empty_local_hosts_for_an_existing_mod() {
        let dir = std::env::temp_dir().join(format!(
            "horizon-server-local-host-settings-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join(config::FILE);
        for optional in ["", "local_hosts = [] # keep this grant\n"] {
            std::fs::write(
                &file,
                format!("[mod_http.audit]\nhosts = [\"api.example.com\"] # keep public hosts\n{optional}"),
            )
            .unwrap();
            let key = r#"mod_http.audit.local_hosts=["nas.lan:8080"]"#;
            let outcome = apply(&dir, &[key], None).unwrap();
            assert_eq!(outcome.saved, ["mod_http.audit.local_hosts"]);
            let saved = config::Config::load(&dir).unwrap();
            assert_eq!(saved.mod_http.0["audit"].local_hosts, ["nas.lan:8080"]);
            assert_eq!(saved.mod_http.0["audit"].hosts, ["api.example.com"]);
            assert!(
                std::fs::read_to_string(&file)
                    .unwrap()
                    .contains("# keep public hosts")
            );

            // Clearing a grant removes it from the canonical settings table again,
            // but must not prevent the owner from subsequently setting it.
            apply(&dir, &["mod_http.audit.local_hosts=[]"], None).unwrap();
            assert!(
                config::Config::load(&dir).unwrap().mod_http.0["audit"]
                    .local_hosts
                    .is_empty()
            );
            apply(&dir, &[key], None).unwrap();
            assert_eq!(
                config::Config::load(&dir).unwrap().mod_http.0["audit"].local_hosts,
                ["nas.lan:8080"]
            );
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn config_set_reports_only_effective_local_hosts_changes_for_a_running_server() {
        let dir = std::env::temp_dir().join(format!(
            "horizon-server-running-local-host-settings-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join(config::FILE);
        let live = |line: &str| panic!("local host grants are not live commands: {line}");
        let clear = "mod_http.audit.local_hosts=[]";
        let set = r#"mod_http.audit.local_hosts=["nas.lan:8080"]"#;
        let key = "mod_http.audit.local_hosts";
        for optional in ["", "local_hosts=[]\n"] {
            std::fs::write(
                &file,
                format!("[mod_http.audit]\nhosts = [\"api.example.com\"]\n{optional}"),
            )
            .unwrap();
            for (change, restart, hosts) in [
                (clear, false, &[][..]),
                (set, true, &["nas.lan:8080"][..]),
                (set, false, &["nas.lan:8080"][..]),
                (clear, true, &[][..]),
                (clear, false, &[][..]),
            ] {
                let outcome = apply(&dir, &[change], Some(&live)).unwrap();
                assert!(outcome.running);
                assert_eq!(outcome.saved, [key]);
                assert!(outcome.applied.is_empty());
                assert_eq!(outcome.restart, if restart { vec![key] } else { vec![] });
                let saved = config::Config::load(&dir).unwrap();
                assert_eq!(saved.mod_http.0["audit"].local_hosts, hosts);
                assert_eq!(saved.mod_http.0["audit"].hosts, ["api.example.com"]);
            }
            let before = std::fs::read(&file).unwrap();
            for bad in [
                "mod_http.unknown.local_hosts=[]",
                "mod_http.audit.local_hosts=[1]",
            ] {
                assert!(
                    apply(
                        &dir,
                        &[r#"mod_http.audit.hosts=["api.example.org"]"#, bad],
                        Some(&live),
                    )
                    .is_err()
                );
                assert_eq!(std::fs::read(&file).unwrap(), before);
            }
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn config_set_refuses_invalid_local_hosts_atomically() {
        let dir = std::env::temp_dir().join(format!(
            "horizon-server-invalid-local-host-settings-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join(config::FILE);
        let original = "[mod_http.audit]\nhosts = [\"api.example.com\"]\n";
        std::fs::write(&file, original).unwrap();
        for bad in [
            "mod_http.audit.local_hosts=nas.lan",
            "mod_http.audit.local_hosts=[1]",
            r#"mod_http.audit.local_hosts=["http://nas.lan"]"#,
            r#"mod_http.audit.local_hosts=["nas.lan""#,
            r#"mod_http.unknown.local_hosts=["nas.lan"]"#,
        ] {
            assert!(
                apply(
                    &dir,
                    &[r#"mod_http.audit.hosts=["api.example.org"]"#, bad],
                    None
                )
                .is_err(),
                "{bad}"
            );
            assert_eq!(std::fs::read_to_string(&file).unwrap(), original);
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn config_set_preserves_inline_rules_and_rejects_bad_updates_atomically() {
        let dir =
            std::env::temp_dir().join(format!("horizon-velocity-settings-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join(config::FILE);
        let original =
            "[antidupe]\nenabled = true # keep enabled\n[antidupe.velocity]\nrule = [] # limits\n";
        std::fs::write(&file, original).unwrap();
        let rule = r#"antidupe.velocity.rule=[{items=["minecraft:diamond"],per="player",max=1}]"#;
        apply(&dir, &[rule], None).unwrap();
        let saved = config::Config::load(&dir).unwrap();
        assert_eq!(saved.antidupe.velocity.rule[0].items, ["minecraft:diamond"]);
        let before = std::fs::read_to_string(&file).unwrap();
        assert!(before.contains("enabled = true # keep enabled"));
        assert!(before.contains(" # limits"));
        assert!(
            apply(
                &dir,
                &["antidupe.enabled=false", "antidupe.velocity.rule=[1]"],
                None
            )
            .is_err()
        );
        assert_eq!(std::fs::read_to_string(&file).unwrap(), before);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn config_set_toggles_exploits_from_default_server_toml() {
        let dir = std::env::temp_dir().join(format!(
            "horizon-server-exploit-settings-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(config::FILE), config::TEMPLATE).unwrap();

        let outcome = apply(
            &dir,
            &[
                "exploits.disable_rail_duplication=true",
                "exploits.disable_carpet_duplication=true",
                "exploits.disable_gravity_block_duplication=true",
                "exploits.disable_tnt_duplication=true",
                "exploits.disable_vanilla_chunk_loaders=true",
            ],
            None,
        )
        .unwrap();
        assert_eq!(
            outcome.saved,
            [
                "exploits.disable_rail_duplication",
                "exploits.disable_carpet_duplication",
                "exploits.disable_gravity_block_duplication",
                "exploits.disable_tnt_duplication",
                "exploits.disable_vanilla_chunk_loaders",
            ]
        );
        let cfg = config::Config::load(&dir).unwrap();
        assert!(cfg.exploits.disable_rail_duplication);
        assert!(cfg.exploits.disable_carpet_duplication);
        assert!(cfg.exploits.disable_gravity_block_duplication);
        assert!(cfg.exploits.disable_tnt_duplication);
        assert!(cfg.exploits.disable_vanilla_chunk_loaders);
        assert!(apply(&dir, &["exploits.disable_rail_duplication=maybe"], None).is_err());
        assert!(apply(&dir, &["exploits.unknown_toggle=true"], None).is_err());
        assert_eq!(config::Config::load(&dir).unwrap(), cfg);

        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn config_set_updates_virtual_operator_from_default_server_toml() {
        let dir = std::env::temp_dir().join(format!(
            "horizon-server-vop-settings-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(config::FILE), config::TEMPLATE).unwrap();

        let outcome = apply(
            &dir,
            &[
                "virtual_operator.enabled=true",
                "virtual_operator.name=OpsBot",
                "virtual_operator.uuid=01234567-89ab-cdef-0123-456789abcdef",
                "virtual_operator.log_capacity=512",
            ],
            None,
        )
        .unwrap();
        assert_eq!(
            outcome.saved,
            [
                "virtual_operator.enabled",
                "virtual_operator.name",
                "virtual_operator.uuid",
                "virtual_operator.log_capacity",
            ]
        );
        let cfg = config::Config::load(&dir).unwrap();
        assert!(cfg.virtual_operator.enabled);
        assert_eq!(cfg.virtual_operator.name, "OpsBot");
        assert_eq!(
            cfg.virtual_operator.uuid.as_deref(),
            Some("01234567-89ab-cdef-0123-456789abcdef")
        );
        assert_eq!(cfg.virtual_operator.log_capacity, 512);
        assert!(apply(&dir, &["virtual_operator.log_capacity=4"], None).is_err());
        assert!(apply(&dir, &["virtual_operator.enabled=maybe"], None).is_err());
        assert!(apply(&dir, &["virtual_operator.unknown=1"], None).is_err());
        assert_eq!(config::Config::load(&dir).unwrap(), cfg);

        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn shown_hides_api_tls_keystore_password() {
        let dir = std::env::temp_dir().join(format!(
            "horizon-server-settings-tls-pw-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let toml = config::TEMPLATE.replace(
            "tls_keystore_password = \"\"",
            "tls_keystore_password = \"super-secret-keystore-pass\"",
        );
        std::fs::write(dir.join(config::FILE), toml).unwrap();
        let shown = shown(&dir).unwrap();
        assert!(shown["config"].is_null());
        assert_eq!(shown["api"]["tls_keystore_password"], "(set)");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}

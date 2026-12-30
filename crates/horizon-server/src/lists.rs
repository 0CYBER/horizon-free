//! `op`, `deop`, `whitelist`, `ban`, `pardon`, `ban-ip` and `pardon-ip`. While the server runs, the game
//! owns the lists: the command goes to its console. While it is stopped, they edit vanilla's files with the
//! code the game reads them with (horizon-server-files) and answer with vanilla's console messages.
//!
//! One exception: `whitelist add` on a running offline server. The game asks Mojang for the name first, as
//! vanilla does, so a name someone owns gets that account's UUID, and the player, who joins under the
//! offline UUID, is still refused. There the offline entry is written to whitelist.json and the game
//! reloads it (`whitelist reload`), as it would be written while the server is stopped.

use crate::supervisor;
use horizon_platform::server_files::user_lists::{
    BanEntry, BanList, IpBanList, NameAndId, OpEntry, OpList, WhiteEntry, WhiteList,
};
use horizon_server_launch::config;
use std::path::Path;

pub fn run(dir: &Path, command: &str, args: &[String]) -> Result<(), String> {
    let config = config::Config::load(dir)?;
    // Holding the folder's lock keeps the server from starting halfway through.
    let Some(_lock) = supervisor::lock_if_idle(dir)? else {
        // The supervisor is up but the game stopped (an in-game/RCON stop
        // leaves it so): the lists are file-backed now, as the API's stopped
        // edits do them — the console path below would only refuse.
        if let Ok(Some(client)) = crate::api::Client::open(dir)
            && client
                .call("GET", "/api/v1/status", None)
                .is_ok_and(|status| status["phase"] == "stopped")
        {
            let args: Vec<&str> = args.iter().map(String::as_str).collect();
            let edit = edit_locked(dir, &config, command, &args)?;
            println!("{}", edit.message);
            return Ok(());
        }
        if let ("whitelist", [add, name]) = (command, args)
            && add == "add"
            && !config.server.online_mode
        {
            return add_offline(dir, name);
        }
        let mut words = vec![command.to_owned()];
        words.extend_from_slice(args);
        return crate::cli::command(dir, &words);
    };
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let edit = edit_locked(dir, &config, command, &args)?;
    println!("{}", edit.message);
    Ok(())
}

/// An edit to one of the vanilla lists, with the console line it would print.
pub struct Edit {
    pub changed: bool,
    pub message: String,
}

/// Edits a file-backed list while the supervisor owns the server lock and the game is stopped.
pub fn edit_stopped(dir: &Path, command: &str, args: &[&str]) -> Result<Edit, String> {
    let config = config::Config::load(dir)?;
    edit_locked(dir, &config, command, args)
}

fn edit_locked(
    dir: &Path,
    config: &config::Config,
    command: &str,
    args: &[&str],
) -> Result<Edit, String> {
    // One whole load-mutate-save at a time, across processes: two edits
    // started together (CLI beside the panel, two CLIs) would otherwise each
    // load the same snapshot and the last save would lose the other's entry.
    // The supervisor lock alone does not serialize this: it is held for the
    // supervisor's whole life, including while the game is stopped.
    let _guard = lists_guard(dir)?;
    edit_inner(dir, config, command, args)
}

/// The lists transaction lock (`.horizon/lists.lock`, beside the supervisor's
/// own): held across one whole [`edit_inner`] load-mutate-save.
fn lists_guard(dir: &Path) -> Result<std::fs::File, String> {
    let state = dir.join(".horizon");
    std::fs::create_dir_all(&state).map_err(|e| format!("{}: {e}", state.display()))?;
    let file = std::fs::File::options()
        .create(true)
        .write(true)
        .truncate(false)
        .open(state.join("lists.lock"))
        .map_err(|e| format!("{}: {e}", state.join("lists.lock").display()))?;
    file.lock()
        .map_err(|e| format!("{}: {e}", state.join("lists.lock").display()))?;
    Ok(file)
}

fn edit_inner(
    dir: &Path,
    config: &config::Config,
    command: &str,
    args: &[&str],
) -> Result<Edit, String> {
    let ops_path = dir.join("ops.json");
    let white_path = dir.join("whitelist.json");
    let (changed, message) = match (command, args) {
        ("op", [name]) => {
            let mut ops = load(OpList::new(ops_path))?;
            let user = account(name, config.server.online_mode)?;
            if ops.contains(&user) {
                (
                    false,
                    "Nothing changed. The player already is an operator".to_owned(),
                )
            } else {
                ops.add(OpEntry {
                    user,
                    // PlayerList.op: MinecraftServer.operatorUserPermissions(), the property's level.
                    level: config.op_permission_level(dir),
                    bypasses_player_limit: false,
                });
                saved(&ops)?;
                (true, format!("Made {name} a server operator"))
            }
        }
        ("deop", [name]) => {
            let mut ops = load(OpList::new(ops_path))?;
            let user = listed(ops.entries().iter().map(|e| &e.user), name);
            if user.is_some_and(|user| ops.remove(&user)) {
                saved(&ops)?;
                (true, format!("Made {name} no longer a server operator"))
            } else {
                (
                    false,
                    "Nothing changed. The player is not an operator".to_owned(),
                )
            }
        }
        ("whitelist", ["add", name]) => {
            let mut white = load(WhiteList::new(white_path))?;
            let user = account(name, config.server.online_mode)?;
            return whitelist(&mut white, user, name);
        }
        ("whitelist", ["remove", name]) => {
            let mut white = load(WhiteList::new(white_path))?;
            let user = listed(white.entries().iter().map(|e| &e.user), name);
            if user.is_some_and(|user| white.remove(&user)) {
                saved(&white)?;
                (true, format!("Removed {name} from the whitelist"))
            } else {
                (false, "Player is not whitelisted".to_owned())
            }
        }
        ("whitelist", [state @ ("on" | "off")]) => {
            let on = *state == "on";
            match (on, config.server.whitelist) {
                (true, true) => (false, "Whitelist is already turned on".to_owned()),
                (false, false) => (false, "Whitelist is already turned off".to_owned()),
                _ => {
                    config::update(dir, "server", "whitelist", toml::Value::Boolean(on))?;
                    (true, format!("Whitelist is now turned {state}"))
                }
            }
        }
        ("whitelist", ["list"]) => {
            let white = load(WhiteList::new(white_path))?;
            let names: Vec<String> = white
                .entries()
                .iter()
                .map(|e| e.user.name.clone())
                .collect();
            let state = if config.server.whitelist { "on" } else { "off" };
            if names.is_empty() {
                (
                    false,
                    format!("There are no whitelisted players (the whitelist is {state})"),
                )
            } else {
                (
                    false,
                    format!(
                        "There are {} whitelisted player(s): {} (the whitelist is {state})",
                        names.len(),
                        names.join(", ")
                    ),
                )
            }
        }
        ("ban", [name, rest @ ..]) => {
            let user = account(name, config.server.online_mode)?;
            let reason = reason(rest);
            let mut bans = load(BanList::new(dir.join("banned-players.json")))?;
            // `isBanned`, as `BanPlayerCommands` asks: a ban still in force stays as it is.
            if bans.get(&user).is_none() {
                bans.add(BanEntry::new(
                    user,
                    Some("Server".into()),
                    None,
                    reason.clone(),
                ));
                saved(&bans)?;
                (
                    true,
                    format!(
                        "Banned {name}: {}",
                        reason.as_deref().unwrap_or("Banned by an operator.")
                    ),
                )
            } else {
                (
                    false,
                    "Nothing changed. The player is already banned".to_owned(),
                )
            }
        }
        ("pardon", [name]) => {
            let mut bans = load(BanList::new(dir.join("banned-players.json")))?;
            let user = listed(bans.entries().iter().map(|e| &e.user), name);
            if user.as_ref().is_some_and(|user| bans.remove(user)) {
                saved(&bans)?;
                (true, format!("Unbanned {name}"))
            } else {
                (false, "Nothing changed. The player isn't banned".to_owned())
            }
        }
        ("ban-ip", [ip, rest @ ..]) => {
            if ip.parse::<std::net::IpAddr>().is_err() {
                return Err("Invalid IP address or unknown player".into());
            }
            let reason = reason(rest);
            let mut bans = load(IpBanList::new(dir.join("banned-ips.json")))?;
            let address = (*ip).to_owned();
            if bans.get(&address).is_none() {
                bans.add(BanEntry::new(
                    address,
                    Some("Server".into()),
                    None,
                    reason.clone(),
                ));
                saved(&bans)?;
                (
                    true,
                    format!(
                        "Banned IP {ip}: {}",
                        reason.as_deref().unwrap_or("Banned by an operator.")
                    ),
                )
            } else {
                (
                    false,
                    "Nothing changed. That IP is already banned".to_owned(),
                )
            }
        }
        ("pardon-ip", [ip]) => {
            if ip.parse::<std::net::IpAddr>().is_err() {
                return Err("Invalid IP address".into());
            }
            let mut bans = load(IpBanList::new(dir.join("banned-ips.json")))?;
            if bans.remove(&(*ip).to_owned()) {
                saved(&bans)?;
                (true, format!("Unbanned IP {ip}"))
            } else {
                (false, "Nothing changed. That IP isn't banned".to_owned())
            }
        }
        _ => {
            return Err(
                "use: op NAME, deop NAME, whitelist on|off|list, whitelist add|remove NAME, ban NAME [REASON], pardon NAME, ban-ip ADDRESS [REASON], pardon-ip ADDRESS".into(),
            );
        }
    };
    Ok(Edit { changed, message })
}

/// The optional reason after a moderation target is the rest of the command line as one sentence.
fn reason(words: &[&str]) -> Option<String> {
    (!words.is_empty()).then(|| words.join(" "))
}

/// `whitelist add` on a running offline server: the offline entry, then the game reloads the list.
fn add_offline(dir: &Path, name: &str) -> Result<(), String> {
    let Some(client) = crate::api::Client::open(dir)? else {
        return Err(format!("no server is running in {}", dir.display()));
    };
    // A stopped game takes the entry but cannot reload it, and a retry would
    // find it already listed: refuse before the write, so starting the game and
    // running the command again saves and reloads together.
    crate::cli::game_running(&client)?;
    let edit = add_offline_entry(dir, name)?;
    if edit.changed {
        crate::cli::command(dir, &["whitelist".to_owned(), "reload".to_owned()])?;
    }
    println!("{}", edit.message);
    Ok(())
}

/// Writes `name`'s offline entry to whitelist.json, one edit at a time; a running game must then reload it.
pub fn add_offline_entry(dir: &Path, name: &str) -> Result<Edit, String> {
    let _guard = lists_guard(dir)?;
    let mut white = load(WhiteList::new(dir.join("whitelist.json")))?;
    whitelist(&mut white, account(name, false)?, name)
}

fn whitelist(white: &mut WhiteList, user: NameAndId, name: &str) -> Result<Edit, String> {
    let changed = !white.contains(&user);
    let message = if changed {
        white.add(WhiteEntry { user });
        saved(white)?;
        format!("Added {name} to the whitelist")
    } else {
        "Player is already whitelisted".to_owned()
    };
    Ok(Edit { changed, message })
}

/// The profile a running server would store for `name`: the offline one, or in online mode the account the
/// services know by that name. Asked like vanilla's bulk lookup, three times when the services don't answer
/// (they rate-limit data-center addresses), since `init` and a stopped server's edits run only once.
pub fn account(name: &str, online: bool) -> Result<NameAndId, String> {
    use horizon_platform::server_files::profiles;
    if !online {
        return Ok(NameAndId::offline(name));
    }
    let nobody = || format!("That player does not exist (no Minecraft account is named {name})");
    if !profiles::valid_player_name(name) {
        return Err(nobody());
    }
    match profiles::look_up_by_name_patiently(
        &profiles::discovery_url(),
        &name.to_ascii_lowercase(),
        profiles::LOOKUP_RETRY_DELAY,
    ) {
        Ok(Some(user)) => Ok(user),
        Ok(None) => Err(nobody()),
        Err(why) => Err(format!(
            "Couldn't look up {name}: Mojang's services {why}, after {} tries; try again in a minute",
            profiles::LOOKUP_TRIES
        )),
    }
}

/// The entry already on a list under `name` (any case), so removing needs no lookup.
fn listed<'a>(mut users: impl Iterator<Item = &'a NameAndId>, name: &str) -> Option<NameAndId> {
    users.find(|u| u.name.eq_ignore_ascii_case(name)).cloned()
}

/// A list from its file; a missing file is an empty list, a broken one an error (vanilla would replace it).
/// The list as it now is, on disk: `add` and `remove` save it but only log a failed save, and the
/// operator must not be told a ban or a deop happened when the file still says otherwise.
fn saved<E: horizon_platform::server_files::user_lists::Entry>(
    list: &horizon_platform::server_files::user_lists::UserList<E>,
) -> Result<(), String> {
    list.save()
        .map_err(|e| format!("{}: {e}", list.file.display()))
}

fn load<E: horizon_platform::server_files::user_lists::Entry>(
    mut list: horizon_platform::server_files::user_lists::UserList<E>,
) -> Result<horizon_platform::server_files::user_lists::UserList<E>, String> {
    // UserList::load deliberately tolerates I/O errors for the running game's vanilla behavior.
    // A stopped command must not edit an empty replacement for a file it could not read. Read under
    // the list's lock, so a save the game is making (`whitelist add` while it runs) is waited for.
    let read = horizon_platform::server_files::user_lists::read_locked(&list.file)
        .and_then(|bytes| String::from_utf8(bytes).map_err(std::io::Error::other));
    let text = match read {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(list),
        Err(error) => return Err(format!("{}: {error}", list.file.display())),
    };
    list.load_str(&text)
        .map_err(|e| format!("{}: {e}", list.file.display()))?;
    Ok(list)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unreadable_lists_are_rejected(name: &str, directory: bool, bytes: &[u8]) {
        let dir = std::env::temp_dir().join(format!(
            "horizon-server-unreadable-lists-{name}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let commands: &[(&str, &[&str], &str)] = &[
            ("op", &["Alex"], "ops.json"),
            ("deop", &["Alex"], "ops.json"),
            ("whitelist", &["add", "Alex"], "whitelist.json"),
            ("whitelist", &["remove", "Alex"], "whitelist.json"),
            ("whitelist", &["list"], "whitelist.json"),
            ("ban", &["Alex"], "banned-players.json"),
            ("pardon", &["Alex"], "banned-players.json"),
            ("ban-ip", &["203.0.113.7"], "banned-ips.json"),
            ("pardon-ip", &["203.0.113.7"], "banned-ips.json"),
        ];
        for (i, &(command, args, file)) in commands.iter().enumerate() {
            let home = dir.join(i.to_string());
            std::fs::create_dir_all(&home).unwrap();
            std::fs::write(home.join(config::FILE), config::TEMPLATE).unwrap();
            config::update(&home, "server", "online_mode", toml::Value::Boolean(false)).unwrap();
            let path = home.join(file);
            if directory {
                std::fs::create_dir(&path).unwrap();
                std::fs::write(path.join("sentinel"), bytes).unwrap();
            } else {
                std::fs::write(&path, bytes).unwrap();
            }
            match edit_stopped(&home, command, args) {
                Err(error) => assert!(error.contains(file), "{error}"),
                Ok(edit) => panic!("{command} accepted unreadable {file}: {}", edit.message),
            }
            let contents = if directory {
                path.join("sentinel")
            } else {
                path
            };
            assert_eq!(std::fs::read(contents).unwrap(), bytes);
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn invalid_utf8_lists_are_not_overwritten_by_stopped_commands() {
        unreadable_lists_are_rejected("utf8", false, &[0xff, 0xfe]);
    }

    #[test]
    fn directories_are_not_empty_user_lists() {
        unreadable_lists_are_rejected("directory", true, b"sentinel");
    }

    #[test]
    fn malformed_json_keeps_its_existing_error_and_is_not_overwritten() {
        unreadable_lists_are_rejected("json", false, b"{invalid JSON");
    }

    #[cfg(windows)]
    #[test]
    fn an_exclusively_open_list_is_not_treated_as_empty() {
        use std::os::windows::fs::OpenOptionsExt;
        let dir =
            std::env::temp_dir().join(format!("horizon-server-denied-list-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(config::FILE), config::TEMPLATE).unwrap();
        config::update(&dir, "server", "online_mode", toml::Value::Boolean(false)).unwrap();
        let path = dir.join("ops.json");
        let original = b"[]";
        std::fs::write(&path, original).unwrap();
        let locked = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(&path)
            .unwrap();
        let denied = std::fs::read_to_string(&path).unwrap_err();
        assert_eq!(
            denied.raw_os_error(),
            Some(windows_sys::Win32::Foundation::ERROR_SHARING_VIOLATION as i32)
        );
        let rejected = edit_stopped(&dir, "op", &["Alex"]).is_err();
        drop(locked);
        assert!(
            rejected,
            "an inaccessible existing list must not become an empty list"
        );
        assert_eq!(std::fs::read(path).unwrap(), original);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    #[ignore = "daily"]
    fn edits_the_lists_while_stopped() {
        // The lock is held below without a server behind it: do not wait the full 5 s for its endpoint.
        crate::api::ENDPOINT_WAIT.with(|w| w.set(Some(std::time::Duration::from_millis(300))));
        let dir = std::env::temp_dir().join(format!("horizon-server-lists-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(config::FILE), config::TEMPLATE).unwrap();
        // This test edits local lists; it must not look names up through Mojang's services.
        config::update(&dir, "server", "online_mode", toml::Value::Boolean(false)).unwrap();
        let s = |v: &[&str]| v.iter().map(|a| (*a).to_owned()).collect::<Vec<_>>();
        // Each edit takes the folder's lock: retried past a fork-held descriptor (see supervisor::retried).
        let edit = |v: &[&str]| supervisor::retried(|| run(&dir, v[0], &s(&v[1..])));
        edit(&["op", "Alex"]).unwrap();
        edit(&["whitelist", "add", "Steve"]).unwrap();
        edit(&["whitelist", "off"]).unwrap();
        assert!(
            std::fs::read_to_string(dir.join("ops.json"))
                .unwrap()
                .contains("Alex")
        );
        assert!(
            std::fs::read_to_string(dir.join("whitelist.json"))
                .unwrap()
                .contains("Steve")
        );
        assert!(!config::Config::load(&dir).unwrap().server.whitelist);
        edit(&["deop", "Alex"]).unwrap();
        assert!(
            !std::fs::read_to_string(dir.join("ops.json"))
                .unwrap()
                .contains("Alex")
        );
        // A running server owns the lists: without its API, nothing changes.
        let lock = supervisor::retried(|| supervisor::lock(&dir)).unwrap();
        assert!(run(&dir, "op", &s(&["Alex"])).is_err());
        assert!(run(&dir, "whitelist", &s(&["add", "Kai"])).is_err());
        drop(lock);
        assert!(
            !std::fs::read_to_string(dir.join("ops.json"))
                .unwrap()
                .contains("Alex")
        );
        assert!(
            !std::fs::read_to_string(dir.join("whitelist.json"))
                .unwrap()
                .contains("Kai")
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn stopped_moderation_replies_match_goldens() {
        let golden: serde_json::Value =
            serde_json::from_str(include_str!("../testdata/server-admin-cli.json")).unwrap();
        let dir = std::env::temp_dir().join(format!(
            "horizon-server-stopped-moderation-goldens-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(config::FILE), config::TEMPLATE).unwrap();
        config::update(&dir, "server", "online_mode", toml::Value::Boolean(false)).unwrap();

        let check = |case: &str, command: &str, args: &[&str]| {
            let edit = edit_stopped(&dir, command, args).unwrap();
            let actual = serde_json::json!({
                "changed": edit.changed,
                "output": [edit.message],
            });
            assert_eq!(actual, golden[case], "{case}");
        };

        check("ban", "ban", &["Alex", "griefing"]);
        let mut players = BanList::new(dir.join("banned-players.json"));
        players.load().unwrap();
        assert_eq!(players.entries().len(), 1);
        assert_eq!(players.entries()[0].user.name, "Alex");
        assert_eq!(players.entries()[0].source, "Server");
        assert_eq!(players.entries()[0].reason.as_deref(), Some("griefing"));
        check("ban_again", "ban", &["Alex", "griefing"]);
        check("pardon", "pardon", &["Alex"]);
        check("pardon_again", "pardon", &["Alex"]);
        check("ban_default", "ban", &["Alex"]);

        check("ban_ip", "ban-ip", &["203.0.113.7", "abuse"]);
        let mut addresses = IpBanList::new(dir.join("banned-ips.json"));
        addresses.load().unwrap();
        assert_eq!(addresses.entries().len(), 1);
        assert_eq!(addresses.entries()[0].user, "203.0.113.7");
        assert_eq!(addresses.entries()[0].reason.as_deref(), Some("abuse"));
        check("ban_ip_again", "ban-ip", &["203.0.113.7", "abuse"]);
        check("pardon_ip", "pardon-ip", &["203.0.113.7"]);
        check("pardon_ip_again", "pardon-ip", &["203.0.113.7"]);
        for (command, message) in [
            ("ban-ip", "Invalid IP address or unknown player"),
            ("pardon-ip", "Invalid IP address"),
        ] {
            match edit_stopped(&dir, command, &["not-an-ip"]) {
                Err(error) => assert_eq!(error, message),
                Ok(_) => panic!("{command} accepted an invalid address"),
            }
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// `BanPlayerCommands.banPlayers` and `BanIpCommands.banIp` leave a target `isBanned` finds as it is:
    /// the first ban's reason, source, date and end stay.
    #[test]
    fn a_stopped_ban_keeps_the_ban_already_there() {
        let dir =
            std::env::temp_dir().join(format!("horizon-server-ban-again-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(config::FILE), config::TEMPLATE).unwrap();
        config::update(&dir, "server", "online_mode", toml::Value::Boolean(false)).unwrap();
        let ban = |user: &str, expires: &str| {
            format!(
                r#"[{{{user},"created":"2026-01-02 03:04:05 +0000","source":"Kai","expires":"{expires}","reason":"griefing"}}]"#
            )
        };
        let alex = format!(
            r#""uuid":"{}","name":"Alex""#,
            horizon_platform::protocol::crypto::uuid_string(NameAndId::offline("Alex").id)
        );
        for (command, target, file, user, already) in [
            (
                "ban",
                "Alex",
                "banned-players.json",
                alex.as_str(),
                "Nothing changed. The player is already banned",
            ),
            (
                "ban-ip",
                "203.0.113.7",
                "banned-ips.json",
                r#""ip":"203.0.113.7""#,
                "Nothing changed. That IP is already banned",
            ),
        ] {
            let path = dir.join(file);
            let first = ban(user, "forever");
            std::fs::write(&path, &first).unwrap();
            let again = edit_stopped(&dir, command, &[target, "spam"]).unwrap();
            assert_eq!((again.changed, again.message.as_str()), (false, already));
            assert_eq!(std::fs::read_to_string(&path).unwrap(), first);
            // A ban that ran out is no ban: `StoredUserList.get` drops it first.
            std::fs::write(&path, ban(user, "2026-01-03 03:04:05 +0000")).unwrap();
            assert!(
                edit_stopped(&dir, command, &[target, "spam"])
                    .unwrap()
                    .changed
            );
            let now = std::fs::read_to_string(&path).unwrap();
            assert!(now.contains("spam") && !now.contains("griefing"), "{now}");
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// `PlayerList.op` writes `MinecraftServer.operatorUserPermissions()`: the level of
    /// `op-permission-level`, from `server.toml` or, when that does not set it, `server.properties`.
    /// `whitelist add` on a running offline server whose game is stopped refuses
    /// before the entry is written: a retry after the start then saves and
    /// reloads, instead of finding it already listed and never reloading.
    /// Supervisor up, game stopped: the CLI edits the files directly, as the
    /// API does, instead of refusing through the console path.
    /// Two stopped edits running at once (two CLIs, or CLI beside the panel)
    /// both land: the whole load-mutate-save is serialized, so neither save
    /// overwrites the other's snapshot.
    #[test]
    fn concurrent_stopped_list_edits_do_not_lose_each_other() {
        let dir = std::env::temp_dir().join(format!(
            "horizon-server-lists-concurrent-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join(".horizon")).unwrap();
        std::fs::write(dir.join(crate::config::FILE), crate::config::TEMPLATE).unwrap();
        crate::config::update(&dir, "server", "online_mode", toml::Value::Boolean(false)).unwrap();
        let mut handles = vec![];
        for name in ["Alex", "Steve"] {
            let dir = dir.clone();
            handles.push(std::thread::spawn(move || {
                for _ in 0..10 {
                    edit_stopped(&dir, "op", &[name]).unwrap();
                }
            }));
        }
        for handle in handles {
            handle.join().unwrap();
        }
        let ops = std::fs::read_to_string(dir.join("ops.json")).unwrap();
        assert!(ops.contains("Alex") && ops.contains("Steve"), "{ops}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The offline adds a running server takes (two CLIs, or a CLI beside the control API) all land.
    #[test]
    fn concurrent_offline_whitelist_adds_do_not_lose_each_other() {
        let dir = std::env::temp_dir().join(format!(
            "horizon-server-offline-concurrent-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let names: Vec<String> = (0..16).map(|i| format!("Player{i}")).collect();
        std::thread::scope(|scope| {
            for name in &names {
                let dir = &dir;
                scope.spawn(move || add_offline_entry(dir, name).map(|e| assert!(e.changed)));
            }
        });
        let white = load(WhiteList::new(dir.join("whitelist.json"))).unwrap();
        assert_eq!(white.entries().len(), names.len());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_list_edit_with_the_supervisor_up_and_the_game_stopped_edits_the_files() {
        let dir = std::env::temp_dir().join(format!(
            "horizon-server-lists-stopped-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join(".horizon")).unwrap();
        std::fs::write(dir.join(crate::config::FILE), crate::config::TEMPLATE).unwrap();
        crate::config::update(&dir, "server", "online_mode", toml::Value::Boolean(false)).unwrap();
        {
            let _lock = crate::supervisor::lock(&dir).unwrap();
            let shared = crate::api::Shared::new(&dir);
            shared.set_phase(crate::api::Phase::Stopped);
            let _api = crate::api::start(shared).unwrap();
            run(&dir, "op", &["Alex".into()]).unwrap();
            let ops = std::fs::read_to_string(dir.join("ops.json")).unwrap();
            assert!(ops.contains("Alex"), "{ops}");
            run(&dir, "whitelist", &["on".into()]).unwrap();
            assert!(config::Config::load(&dir).unwrap().server.whitelist);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_offline_whitelist_add_with_the_game_stopped_writes_nothing() {
        let dir = std::env::temp_dir().join(format!(
            "horizon-server-whitelist-stopped-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join(".horizon")).unwrap();
        std::fs::write(dir.join(config::FILE), config::TEMPLATE).unwrap();
        {
            let _lock = crate::supervisor::lock(&dir).unwrap();
            let shared = crate::api::Shared::new(&dir);
            shared.set_phase(crate::api::Phase::Stopped);
            let _api = crate::api::start(shared).unwrap();
            let error = add_offline(&dir, "Alex").unwrap_err();
            assert!(error.contains("`horizon-server start`"), "{error}");
            assert!(
                !dir.join("whitelist.json").exists(),
                "nothing is written while the game is stopped"
            );
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_stopped_op_gets_the_op_permission_level() {
        for (name, toml_level, file_text, expected) in [
            ("default", None, None, 4),
            ("toml-2", Some(2), None, 2),
            ("toml-0", Some(0), None, 0),
            ("toml-9", Some(9), None, 4),
            ("file-3", None, Some("op-permission-level=3\n"), 3),
            ("toml-wins", Some(1), Some("op-permission-level=3\n"), 1),
        ] {
            let dir = std::env::temp_dir().join(format!(
                "horizon-server-op-level-{name}-{}",
                std::process::id()
            ));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join(config::FILE), config::TEMPLATE).unwrap();
            config::update(&dir, "server", "online_mode", toml::Value::Boolean(false)).unwrap();
            if let Some(text) = file_text {
                std::fs::write(dir.join(config::PROPERTIES), text).unwrap();
            }
            if let Some(level) = toml_level {
                config::update(
                    &dir,
                    "properties",
                    "op-permission-level",
                    toml::Value::Integer(level),
                )
                .unwrap();
            }
            edit_stopped(&dir, "op", &["Alex"]).unwrap();
            let ops = std::fs::read_to_string(dir.join("ops.json")).unwrap();
            assert!(
                ops.contains(&format!("\"level\": {expected},")),
                "{name}: {ops}"
            );
            std::fs::remove_dir_all(&dir).unwrap();
        }
    }
}

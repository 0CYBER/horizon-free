//! OldUsersConverter: the pre-1.7 text user lists (`banned-ips.txt`,
//! `banned-players.txt`, `ops.txt`, `white-list.txt`) a server converts when it
//! first starts on a world from those versions, before the json lists are
//! loaded, in `DedicatedServer.convertOldUsers`' order.
use super::{
    profiles::{self, NoAnswer},
    user_lists::{
        BanEntry, BanList, Entry, IpBanList, LoadError, NameAndId, OpEntry, OpList, UserList,
        WhiteEntry, WhiteList, parse_date, read_utf8,
    },
};
use horizon_protocol::crypto::uuid_string;
use std::{cell::OnceCell, path::Path};

/// `OldUsersConverter.OLD_USERBANLIST`.
pub const OLD_USER_BAN_LIST: &str = "banned-players.txt";
/// `OldUsersConverter.OLD_IPBANLIST`.
pub const OLD_IP_BAN_LIST: &str = "banned-ips.txt";
/// `OldUsersConverter.OLD_OPLIST`.
pub const OLD_OP_LIST: &str = "ops.txt";
/// `OldUsersConverter.OLD_WHITELIST`.
pub const OLD_WHITE_LIST: &str = "white-list.txt";

/// `OldUsersConverter.readOldListFormat`: the lines that are not a comment or
/// blank, each split on `|` (Java's split drops the trailing empty fields), the
/// first field lowercased as the map key (Locale.ROOT).
pub fn read_old_list_format(text: &str) -> Vec<(String, Vec<String>)> {
    let mut users = Vec::new();
    for line in text.split(['\n', '\r']) {
        // Java's String.trim: only characters up to U+0020.
        let line = line.trim_matches(|c: char| c <= ' ');
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut parts: Vec<String> = line.split('|').map(str::to_owned).collect();
        while parts.len() > 1 && parts.last().is_some_and(String::is_empty) {
            parts.pop();
        }
        let key = parts[0].to_lowercase();
        users.push((key, parts));
    }
    users
}

/// `Files.readLines` for the lists of bare names (`convertOpsList` and
/// `convertWhiteList`): every line, split as Java splits them; the empty ones
/// are dropped by `lookupPlayers`. Vanilla does not trim these lines or treat
/// `#` specially, unlike `readOldListFormat`.
fn read_old_lines(text: &str) -> Vec<String> {
    text.split(['\n', '\r']).map(str::to_owned).collect()
}

/// Discover only at the first valid name. Each conversion attempt owns its
/// lookup, including the ban list which processes one row at a time.
struct Lookup {
    url: String,
    service: OnceCell<Result<profiles::NameLookup, NoAnswer>>,
}

impl Lookup {
    fn new(url: String) -> Self {
        Self {
            url,
            service: OnceCell::new(),
        }
    }

    fn find(&self, name: &str) -> Result<Option<NameAndId>, NoAnswer> {
        self.service
            .get_or_init(|| profiles::NameLookup::discover(&self.url))
            .as_ref()
            .map_err(|e| *e)?
            .find(name)
    }
}

fn lookup(online: bool) -> Option<Lookup> {
    online.then(|| Lookup::new(profiles::discovery_url()))
}

/// One answer of [`lookup_players_each`].
enum Looked {
    /// The profile of a name.
    Found(NameAndId),
    /// A name the services do not know (`ProfileNotFoundException`).
    NotFound(String),
}

/// Why [`lookup_players_each`] stopped.
enum Stopped<E> {
    /// The services did not answer for this name: vanilla's `ConversionError`.
    Services(String, NoAnswer),
    /// The callback's own error.
    Callback(E),
}

/// `OldUsersConverter.lookupPlayers` with its callback: the names that are not
/// empty, each the offline profile without authentication, else the account
/// the services know (asked for the name in lower case). `each` gets every
/// profile, and every name the services do not know after vanilla's warning,
/// as its lookup comes back, so what it did before a later failure stays done;
/// its error, or services that did not answer, end the lookups.
fn lookup_players_each<E>(
    names: impl IntoIterator<Item = String>,
    discovery: Option<&Lookup>,
    what: &str,
    mut each: impl FnMut(Looked) -> Result<(), E>,
) -> Result<(), Stopped<E>> {
    for name in names.into_iter().filter(|name| !name.is_empty()) {
        let Some(discovery) = discovery else {
            each(Looked::Found(NameAndId::offline(&name))).map_err(Stopped::Callback)?;
            continue;
        };
        // The profile repository skips names that are not valid player names.
        let answer = if profiles::valid_player_name(&name) {
            discovery.find(&name.to_ascii_lowercase())
        } else {
            Ok(None)
        };
        let looked = match answer {
            Ok(Some(user)) => Looked::Found(user),
            Ok(None) => {
                log::warn!("Could not lookup {what} for {name}");
                Looked::NotFound(name)
            }
            Err(e) => {
                log::warn!("Could not lookup {what} for {name}: the services {e}");
                return Err(Stopped::Services(name, e));
            }
        };
        each(looked).map_err(Stopped::Callback)?;
    }
    Ok(())
}

/// `OldUsersConverter.lookupPlayers` for the four lists ([`lookup_players_each`]): the profiles found, the names
/// the services do not know left out; services that did not answer are
/// vanilla's `ConversionError`, which ends the conversion before the json list
/// is saved. The callback's `nameToIdCache().add` is not done here.
fn lookup_players(
    names: impl IntoIterator<Item = String>,
    discovery: Option<&Lookup>,
    what: &str,
) -> Result<Vec<NameAndId>, NoAnswer> {
    let mut found = Vec::new();
    lookup_players_each(names, discovery, what, |looked| {
        if let Looked::Found(user) = looked {
            found.push(user);
        }
        Ok::<(), std::convert::Infallible>(())
    })
    .map_err(|stopped| match stopped {
        Stopped::Services(_, e) => e,
        Stopped::Callback(never) => match never {},
    })?;
    Ok(found)
}

/// The shell of one conversion (`convertUserBanlist`, `convertIpBanlist`,
/// `convertOpsList`, `convertWhiteList`): merge into the json list, as the
/// list's constructor and `load` do, then save it and rename the old file to `.converted`
/// (`renameOldFile`, whose result is ignored). False on a read or save failure,
/// or a profile lookup the services did not answer, which vanilla retries: the
/// json list is then not written and the old file stays for the next start.
fn convert<E: Entry>(
    dir: &Path,
    old_name: &str,
    mut list: UserList<E>,
    what: &str,
    fill: impl FnOnce(&mut UserList<E>, &str) -> Result<(), NoAnswer>,
) -> bool {
    let old = dir.join(old_name);
    if !old.is_file() {
        return true;
    }
    if list.file.exists() {
        match list.load_detailed() {
            Ok(()) => {}
            Err(LoadError::Read(e)) => {
                log::warn!("Could not load existing file {}: {e}", list.file.display());
            }
            Err(LoadError::Parse(e)) => {
                // A fill can save on the very first add. Leave both files for a later retry.
                log::error!("Could not parse existing file {}: {e}", list.file.display());
                return false;
            }
        }
    }
    let text = match std::fs::read(&old) {
        Ok(bytes) => read_utf8(&bytes),
        Err(e) => {
            log::warn!("Could not parse old {what} to convert it! {e}");
            return false;
        }
    };
    if let Err(e) = fill(&mut list, &text) {
        log::warn!("Could not convert {what} because of a lookup failure: the services {e}");
        return false;
    }
    if let Err(e) = list.save() {
        log::warn!("Could not parse old {what} to convert it! {e}");
        return false;
    }
    // Vanilla ignores a rename that fails; the write above is the conversion.
    let _ = std::fs::rename(&old, dir.join(format!("{old_name}.converted")));
    true
}

/// `OldUsersConverter.convertUserBanlist` for the working directory, as
/// vanilla's `File("banned-players.txt")` reads it.
pub fn convert_user_banlist(online: bool) -> bool {
    convert_user_banlist_in(Path::new("."), online)
}

/// `OldUsersConverter.convertUserBanlist` for `dir`: convert `dir/banned-players.txt` into `dir/banned-players.json`, keeping the
/// entries the json file already has, then rename the old file to `.converted`.
/// The profile lookup is `server.usesAuthentication()`: an offline server makes
/// the offline profile of the lower-case key, an online one asks the services.
pub fn convert_user_banlist_in(dir: &Path, online: bool) -> bool {
    let discovery = lookup(online);
    convert(
        dir,
        OLD_USER_BAN_LIST,
        BanList::new(dir.join("banned-players.json")),
        "user banlist",
        |bans, text| {
            for (key, parts) in read_old_list_format(text) {
                let created = parts.get(1).and_then(|s| parse_date(s));
                let source = parts.get(2).cloned();
                let expires = parts.get(3).and_then(|s| parse_date(s));
                let reason = parts.get(4).cloned();
                if let Some(user) =
                    lookup_players([key], discovery.as_ref(), "user banlist entry")?.pop()
                {
                    bans.add(BanEntry::with_created(
                        user, created, source, expires, reason,
                    ));
                }
            }
            Ok(())
        },
    )
}

/// `OldUsersConverter.convertIpBanlist` for the working directory, as vanilla's
/// `File("banned-ips.txt")` reads it.
pub fn convert_ip_banlist() -> bool {
    convert_ip_banlist_in(Path::new("."))
}

/// Convert `dir/banned-ips.txt` into `dir/banned-ips.json`, keeping the entries
/// the json file already has, then rename the old file to `.converted`.
pub fn convert_ip_banlist_in(dir: &Path) -> bool {
    convert(
        dir,
        OLD_IP_BAN_LIST,
        IpBanList::new(dir.join("banned-ips.json")),
        "ip banlist",
        |bans, text| {
            for (ip, parts) in read_old_list_format(text) {
                let created = parts.get(1).and_then(|s| parse_date(s));
                let source = parts.get(2).cloned();
                let expires = parts.get(3).and_then(|s| parse_date(s));
                let reason = parts.get(4).cloned();
                bans.add(BanEntry::with_created(ip, created, source, expires, reason));
            }
            Ok(())
        },
    )
}

/// `OldUsersConverter.convertOpsList` for the working directory, as vanilla's
/// `File("ops.txt")` reads it.
pub fn convert_ops_list(online: bool, level: i32) -> bool {
    convert_ops_list_in(Path::new("."), online, level)
}

/// Convert `dir/ops.txt` into `dir/ops.json`, keeping the entries the json file
/// already has, then rename the old file to `.converted`. Every name gets
/// `server.operatorUserPermissions()` as its level and does not bypass the
/// player limit, as vanilla's `ServerOpListEntry(profile, permissions, false)`.
pub fn convert_ops_list_in(dir: &Path, online: bool, level: i32) -> bool {
    convert_ops_list_with(dir, lookup(online).as_ref(), level)
}

/// `OldUsersConverter.convertOpsList` with the services' discovery document
/// (`None` offline).
fn convert_ops_list_with(dir: &Path, discovery: Option<&Lookup>, level: i32) -> bool {
    convert(
        dir,
        OLD_OP_LIST,
        OpList::new(dir.join("ops.json")),
        "oplist",
        |ops, text| {
            for user in lookup_players(read_old_lines(text), discovery, "oplist entry")? {
                ops.add(OpEntry {
                    user,
                    level,
                    bypasses_player_limit: false,
                });
            }
            Ok(())
        },
    )
}

/// `OldUsersConverter.convertWhiteList` for the working directory, as vanilla's
/// `File("white-list.txt")` reads it.
pub fn convert_white_list(online: bool) -> bool {
    convert_white_list_in(Path::new("."), online)
}

/// `OldUsersConverter.convertWhiteList` for `dir`: convert `dir/white-list.txt` into `dir/whitelist.json`, keeping the entries
/// the json file already has, then rename the old file to `.converted`.
pub fn convert_white_list_in(dir: &Path, online: bool) -> bool {
    let discovery = lookup(online);
    convert(
        dir,
        OLD_WHITE_LIST,
        WhiteList::new(dir.join("whitelist.json")),
        "whitelist",
        |white, text| {
            for user in lookup_players(read_old_lines(text), discovery.as_ref(), "whitelist entry")?
            {
                white.add(WhiteEntry { user });
            }
            Ok(())
        },
    )
}

/// `OldUsersConverter.convertPlayers` for a world: each `<name>.dat` directly
/// in `<world>/players` (`LevelResource.PLAYER_OLD_DATA_DIR`) moves to
/// `<world>/players/data/<uuid>.dat` (`PLAYER_DATA_DIR`) once its name resolves
/// as `lookupPlayers` resolves names, and a name the services do not know
/// moves to `<world>/unknownplayers/<name>.dat`. Every resolved profile is
/// pushed to `resolved` as it is found, for the caller's
/// `nameToIdCache().add`. False on vanilla's `ConversionError`: services that
/// did not answer, a folder that can't be made or a file that can't be moved,
/// and an old player folder that can't be listed. The files moved before the
/// failure stay moved; the rest wait for the next try. True when there is no
/// old player folder.
pub fn convert_players_in(world: &Path, online: bool, resolved: &mut Vec<NameAndId>) -> bool {
    convert_players_with(world, lookup(online).as_ref(), resolved)
}

/// `OldUsersConverter.convertPlayers` with the services' discovery document
/// (`None` offline).
fn convert_players_with(
    world: &Path,
    discovery: Option<&Lookup>,
    resolved: &mut Vec<NameAndId>,
) -> bool {
    let old_dir = world.join("players");
    if !old_dir.is_dir() {
        return true;
    }
    let new_dir = old_dir.join("data");
    let unknown_dir = world.join("unknownplayers");
    let failed = |e: String| {
        log::error!("Conversion failed, please try again later: {e}");
        false
    };
    // `listFiles`: every entry, folders included, whose name ends in `.dat`
    // in any case; the name is what comes before those four characters. A
    // folder that can't be listed (vanilla's `null`, which it does not catch)
    // fails this try instead of passing as one with nothing to convert.
    let entries = match std::fs::read_dir(&old_dir) {
        Ok(entries) => entries,
        Err(e) => return failed(format!("Could not list {}: {e}", old_dir.display())),
    };
    let mut names = Vec::new();
    for entry in entries {
        let entry = match entry {
            Ok(entry) => entry,
            Err(e) => return failed(format!("Could not list {}: {e}", old_dir.display())),
        };
        let file_name = entry.file_name().to_string_lossy().into_owned();
        if file_name.to_lowercase().ends_with(".dat") {
            let name = &file_name[..file_name.len() - ".dat".len()];
            if !name.is_empty() {
                names.push(name.to_owned());
            }
        }
    }
    // The callback's `getFileNameForProfile`: the first listed name equal to
    // the profile's, ignoring case.
    let file_name_for = |profile: &str| {
        names
            .iter()
            .find(|n| n.to_lowercase() == profile.to_lowercase())
            .cloned()
            .ok_or_else(|| format!("Could not find the filename for {profile} anymore"))
    };
    let result = lookup_players_each(names.iter().cloned(), discovery, "user uuid", |looked| {
        match looked {
            // `onProfileLookupSucceeded`.
            Looked::Found(profile) => {
                let file = file_name_for(&profile.name)?;
                let new_name = uuid_string(profile.id);
                resolved.push(profile);
                move_player_file(&old_dir, &new_dir, &file, &new_name)
            }
            // `onProfileLookupFailed` for a `ProfileNotFoundException`.
            Looked::NotFound(name) => {
                let file = file_name_for(&name)?;
                move_player_file(&old_dir, &unknown_dir, &file, &file)
            }
        }
    });
    match result {
        Ok(()) => true,
        Err(Stopped::Services(name, e)) => failed(format!(
            "Could not request user {name} from backend systems: the services {e}"
        )),
        Err(Stopped::Callback(e)) => failed(e),
    }
}

/// `OldUsersConverter.5.movePlayerFile`, the player files' callback's move,
/// with `ensureDirectoryExists`.
fn move_player_file(old_dir: &Path, dir: &Path, old: &str, new: &str) -> Result<(), String> {
    let cant_create = || {
        format!(
            "Can't create directory {} in world save directory.",
            dir.file_name().unwrap_or_default().to_string_lossy()
        )
    };
    if dir.exists() {
        if !dir.is_dir() {
            return Err(cant_create());
        }
    } else if std::fs::create_dir_all(dir).is_err() {
        return Err(cant_create());
    }
    // Java's renameTo, as a Linux server runs it: an existing file is replaced.
    std::fs::rename(
        old_dir.join(format!("{old}.dat")),
        dir.join(format!("{new}.dat")),
    )
    .map_err(|_| format!("Could not convert file for {old}"))
}

/// `OldUsersConverter.areOldUserlistsRemoved` for `dir`: the old lists that are
/// still files there after the conversion, in vanilla's order (user bans, IP
/// bans, ops, whitelist). A server with any left does not start.
pub fn old_userlists_left_in(dir: &Path) -> Vec<&'static str> {
    [
        OLD_USER_BAN_LIST,
        OLD_IP_BAN_LIST,
        OLD_OP_LIST,
        OLD_WHITE_LIST,
    ]
    .into_iter()
    .filter(|name| dir.join(name).is_file())
    .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One old list of names each: the line and field mapping, the profile
    /// lookup (offline, so the lower-case ban key and the raw op/whitelist
    /// lines), the written json and the `.converted` rename.
    #[test]
    fn converts_the_old_name_lists() {
        let dir = std::env::temp_dir().join(format!("horizon-old-users-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let written = |name: &str| std::fs::read_to_string(dir.join(name)).unwrap();

        // banned-players.txt: comments and blank lines skipped, the line
        // trimmed (so the name's surrounding spaces go) but a reason's inner
        // spaces kept. Of the fields after the name: created, source, expires,
        // reason. A line with no fields takes the constructor's defaults.
        std::fs::write(
            dir.join(OLD_USER_BAN_LIST),
            "# old bans\r\n\r\n  Griefer|2020-02-03 04:05:06 +0000|Server|2031-01-01 00:00:00 +0000|a reason with spaces  \nQuiet\n",
        )
        .unwrap();
        assert!(convert_user_banlist_in(&dir, false));
        assert!(!dir.join(OLD_USER_BAN_LIST).exists());
        assert!(dir.join("banned-players.txt.converted").exists());
        let mut bans = BanList::new(dir.join("banned-players.json"));
        bans.load().unwrap();
        let ban = |name: &str| {
            bans.entries()
                .into_iter()
                .find(|e| e.user.name == name)
                .cloned()
                .unwrap()
        };
        let griefer = ban("griefer"); // the lookup's lower-case key
        assert_eq!(griefer.user.id, NameAndId::offline("griefer").id);
        assert_eq!(
            griefer.created,
            parse_date("2020-02-03 04:05:06 +0000").unwrap()
        );
        assert_eq!(griefer.source, "Server");
        assert_eq!(griefer.expires, parse_date("2031-01-01 00:00:00 +0000"));
        assert_eq!(griefer.reason.as_deref(), Some("a reason with spaces"));
        let quiet = ban("quiet");
        assert!(quiet.created > 0);
        assert_eq!(quiet.source, "(Unknown)");
        assert_eq!(quiet.expires, None);
        assert_eq!(quiet.reason, None);
        let bans_text = written("banned-players.json");
        assert!(bans_text.contains(&format!(
            "\"created\": \"{}\"",
            crate::user_lists::format_date(griefer.created)
        )));
        assert!(bans_text.contains("\"expires\": \"forever\""));

        // ops.txt: blank lines dropped, the line not trimmed, every op gets
        // the level given and no player-limit bypass.
        std::fs::write(dir.join(OLD_OP_LIST), "Notch\n\n").unwrap();
        assert!(convert_ops_list_in(&dir, false, 3));
        assert!(!dir.join(OLD_OP_LIST).exists());
        assert!(dir.join("ops.txt.converted").exists());
        let uuid = uuid_string(NameAndId::offline("Notch").id);
        assert_eq!(
            written("ops.json"),
            format!(
                "[\n  {{\n    \"uuid\": \"{uuid}\",\n    \"name\": \"Notch\",\n    \"level\": 3,\n    \"bypassesPlayerLimit\": false\n  }}\n]"
            )
        );

        // white-list.txt: a bare name, looked up as written (offline keeps its
        // case, unlike the ban list's lower-case key).
        std::fs::write(dir.join(OLD_WHITE_LIST), "Alex\n\n").unwrap();
        assert!(convert_white_list_in(&dir, false));
        assert!(!dir.join(OLD_WHITE_LIST).exists());
        assert!(dir.join("white-list.txt.converted").exists());
        let mut white = WhiteList::new(dir.join("whitelist.json"));
        white.load().unwrap();
        let names: Vec<&str> = white
            .entries()
            .iter()
            .map(|e| e.user.name.as_str())
            .collect();
        assert_eq!(names, ["Alex"]);
        assert!(written("whitelist.json").contains(&uuid_string(NameAndId::offline("Alex").id)));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn conversion_keeps_both_files_when_the_existing_list_is_malformed() {
        let dir = crate::durable::scratch_dir("old-users-malformed");
        let text = "192.0.2.9\n";
        let old = dir.join(OLD_IP_BAN_LIST);
        let current = dir.join("banned-ips.json");
        std::fs::write(&old, text).unwrap();
        for rejected in [r#"[{"ip":"192.0.2.8"}] []"#, r#"[{"ip":"192.0.2.8"},1]"#] {
            std::fs::write(&current, rejected).unwrap();
            assert!(!convert_ip_banlist_in(&dir));
            assert_eq!(std::fs::read_to_string(&current).unwrap(), rejected);
            assert_eq!(std::fs::read_to_string(&old).unwrap(), text);
            assert!(!dir.join("banned-ips.txt.converted").exists());
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn one_discovery_serves_names_until_the_first_failure() {
        use std::io::{BufRead, BufReader, Write};

        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let doc = format!(
            r#"{{"discovery":{{"profiles":{{"endpoints":{{"getByName":{{"uri":"{base}/name/{{name}}"}}}}}}}}}}"#
        );
        let server = std::thread::spawn(move || {
            for (path, status, body) in [
                ("/discovery", 200, doc.as_str()),
                ("/name/missing", 404, ""),
                ("/name/alex", 429, ""),
            ] {
                let (mut stream, _) = listener.accept().unwrap();
                let mut reader = BufReader::new(&stream);
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                assert_eq!(line.split_whitespace().nth(1), Some(path));
                while reader.read_line(&mut String::new()).unwrap() > 2 {}
                write!(
                    stream,
                    "HTTP/1.1 {status} X\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                )
                .unwrap();
            }
        });
        let mut unknown = Vec::new();
        let result = lookup_players_each(
            ["Missing", "Alex", "Steve"].map(String::from),
            Some(&Lookup::new(format!("{base}/discovery"))),
            "user uuid",
            |answer| {
                let Looked::NotFound(name) = answer else {
                    panic!("unexpected profile")
                };
                unknown.push(name);
                Ok::<_, ()>(())
            },
        );
        assert!(
            matches!(result, Err(Stopped::Services(name, NoAnswer::Status(429))) if name == "Alex")
        );
        assert_eq!(unknown, ["Missing"]);
        server.join().unwrap();
    }

    /// An online conversion whose profile lookup gets no answer writes no json
    /// list and keeps the old file for the next start, as vanilla's
    /// `ConversionError` makes `convertOpsList` return false.
    #[test]
    fn a_failed_lookup_keeps_the_old_list() {
        let dir = std::env::temp_dir().join(format!("horizon-old-ops-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(OLD_OP_LIST), "Notch\nJeb_\n").unwrap();
        // Nothing listens on port 1, so the discovery request fails at once.
        assert!(!convert_ops_list_with(
            &dir,
            Some(&Lookup::new("http://127.0.0.1:1/discovery".into())),
            4
        ));
        assert_eq!(
            std::fs::read_to_string(dir.join(OLD_OP_LIST)).unwrap(),
            "Notch\nJeb_\n"
        );
        assert!(!dir.join("ops.json").exists());
        assert!(!dir.join("ops.txt.converted").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The old IP line format: comments and blanks skipped, fields split on `|`
    /// with trailing empties dropped, the key lowercased and the whole line
    /// trimmed of characters up to U+0020 only; then a conversion merges into
    /// the json list and renames the old file.
    #[test]
    fn converts_an_old_ip_ban_list() {
        let users = read_old_list_format(
            "# comment\r\n\r\n 10.0.0.1|2020-02-03 04:05:06 +0000|Server|2021-01-01 00:00:00 +0000|grief|  \n10.0.0.2|",
        );
        assert_eq!(
            users,
            [
                (
                    "10.0.0.1".to_owned(),
                    [
                        "10.0.0.1",
                        "2020-02-03 04:05:06 +0000",
                        "Server",
                        "2021-01-01 00:00:00 +0000",
                        "grief"
                    ]
                    .map(str::to_owned)
                    .to_vec()
                ),
                ("10.0.0.2".to_owned(), vec!["10.0.0.2".to_owned()]),
            ]
        );
        let dir = std::env::temp_dir().join(format!("horizon-old-ips-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("banned-ips.json"),
            "[{\"ip\":\"9.9.9.9\",\"created\":\"2020-01-01 00:00:00 +0000\",\"source\":\"Server\",\"expires\":\"forever\",\"reason\":null}]",
        )
        .unwrap();
        std::fs::write(
            dir.join(OLD_IP_BAN_LIST),
            "# old bans\n10.0.0.1|2020-02-03 04:05:06 +0000|Server|2031-01-01 00:00:00 +0000|grief\n10.0.0.2\n",
        )
        .unwrap();
        assert!(convert_ip_banlist_in(&dir));
        assert!(!dir.join(OLD_IP_BAN_LIST).exists());
        assert!(dir.join("banned-ips.txt.converted").exists());
        let mut after = IpBanList::new(dir.join("banned-ips.json"));
        after.load().unwrap();
        let found = |ip: &str| {
            after
                .entries()
                .into_iter()
                .find(|e| e.user == ip)
                .cloned()
                .unwrap()
        };
        assert_eq!(found("9.9.9.9").reason, None);
        let converted = found("10.0.0.1");
        assert_eq!(
            converted.created,
            parse_date("2020-02-03 04:05:06 +0000").unwrap()
        );
        assert_eq!(converted.source, "Server");
        assert_eq!(converted.expires, parse_date("2031-01-01 00:00:00 +0000"));
        assert_eq!(converted.reason.as_deref(), Some("grief"));
        // A line with just the address gets the constructor's defaults.
        let bare = found("10.0.0.2");
        assert_eq!(bare.source, "(Unknown)");
        assert_eq!(bare.expires, None);
        assert_eq!(bare.reason, None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// An offline world's `players/<name>.dat` moves to `players/data/` under
    /// the offline UUID of the file's name, keeping its bytes; the new-format
    /// files already there and the files not ending in `.dat` stay, and the
    /// resolved names are handed back for the name cache. (A `.DAT` file is
    /// listed too, but vanilla then renames `<name>.dat`, which only a
    /// case-insensitive file system finds, so the test leaves it out.)
    #[test]
    fn converts_the_old_player_files() {
        let world =
            std::env::temp_dir().join(format!("horizon-old-players-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&world);
        let old = world.join("players");
        std::fs::create_dir_all(old.join("data")).unwrap();
        std::fs::write(old.join("Admin.dat"), b"admin").unwrap();
        std::fs::write(old.join("Steve.dat"), b"steve").unwrap();
        std::fs::write(old.join("notes.txt"), b"keep").unwrap();
        std::fs::write(old.join("data").join("kept.dat"), b"kept").unwrap();
        let mut resolved = Vec::new();
        assert!(convert_players_in(&world, false, &mut resolved));
        let moved = |name: &str| {
            let id = uuid_string(NameAndId::offline(name).id);
            std::fs::read(old.join("data").join(format!("{id}.dat"))).unwrap()
        };
        assert_eq!(moved("Admin"), b"admin");
        assert_eq!(moved("Steve"), b"steve");
        assert!(!old.join("Admin.dat").exists());
        assert!(!old.join("Steve.dat").exists());
        assert!(old.join("notes.txt").exists());
        assert!(old.join("data").join("kept.dat").exists());
        let mut names: Vec<_> = resolved.iter().map(|u| u.name.as_str()).collect();
        names.sort_unstable();
        assert_eq!(names, ["Admin", "Steve"]);
        // A second start finds nothing left to convert.
        resolved.clear();
        assert!(convert_players_in(&world, false, &mut resolved));
        assert!(resolved.is_empty());
        let _ = std::fs::remove_dir_all(&world);
    }

    /// `areOldUserlistsRemoved`: the old lists still there as files, in
    /// vanilla's order; a folder of the same name is no list.
    #[test]
    fn names_the_old_lists_left() {
        let dir = std::env::temp_dir().join(format!("horizon-old-left-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join(OLD_IP_BAN_LIST)).unwrap();
        assert!(old_userlists_left_in(&dir).is_empty());
        std::fs::write(dir.join(OLD_WHITE_LIST), "Alex\n").unwrap();
        std::fs::write(dir.join(OLD_USER_BAN_LIST), "Griefer\n").unwrap();
        assert_eq!(
            old_userlists_left_in(&dir),
            [OLD_USER_BAN_LIST, OLD_WHITE_LIST]
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}

//! Opt-in data collection from the launcher (`horizon_telemetry`): the player's answer, what
//! would be sent, deleting it, bug reports and benchmark uploads, and sending the outbox when
//! the launcher starts and closes. The window, the CLI and the MCP server all go through here.
//! Also the live count's side here: what the "I'm playing" ping holds, in words, and reading
//! how many play now (`horizon_telemetry::live`).
use std::path::{Path, PathBuf};

use horizon_telemetry::payload::{Bug, Crash, Perf, System, Timings};
use horizon_telemetry::scrub::Scrubber;
use horizon_telemetry::upload::{self, Flush};
use horizon_telemetry::{outbox, Choices, Consent, Item, Kind, Payload, Source};

use crate::{account::Accounts, backend};

/// How the data question and Settings open: the switches are off, the ping is on.
pub const OPENING: &str = "These reports are off until you turn them on. The \"I'm playing\" ping is on until you turn it off.";

/// Each switch: its name, what it is for in one plain sentence, and exactly what it sends.
pub const SWITCHES: [(Kind, &str, &str, &str); 4] = [
    (
        Kind::Perf,
        "Performance statistics",
        "How smoothly Horizon runs on your computer, so slowdowns can be found and fixed.",
        "After each session: how long it lasted, frame-time percentiles and a 14-bucket histogram, tick times, peak memory and startup times, slow frames of 250 ms or more counted by the step of the frame they spent most of their time in (the step's name, how many such frames, and the longest frame and step times), with your machine (OS, CPU and its cores and clocks, memory size, GPU, its memory and driver, drive type, screen size and refresh rate, laptop or desktop, on battery or not) and the settings that change performance.",
    ),
    (
        Kind::Crash,
        "Crash reports",
        "A short report when the game crashes, so the crash can be fixed.",
        "When the game crashes: the game version, the error (naming the native mod and hook, and a converted package's export and call site, when the crash happened in one), stack lines, the crashing thread, your graphics adapter and render settings, and the full machine record (OS, CPU, memory, GPU, its driver, drive type, screen, laptop or desktop, on battery or not). No log, no world or server, no user name in paths.",
    ),
    (
        Kind::Bug,
        "Bug reports",
        "Only the bug reports you write and send yourself.",
        "Only the reports you write and send yourself, with the game's log if you add it after reading it.",
    ),
    (
        Kind::Benchmark,
        "Benchmark uploads",
        "Your benchmark results, for the community results page.",
        "The results of benchmarks you run, for the community results on playhorizon.dev.",
    ),
];

/// Never sent, whatever the switches say.
pub const NEVER: &str = "Never sent: your account name or UUID, world names, server addresses, chat, or your IP address. Each report is dated to the day, under a random install ID you can delete.";

/// The anonymous "I'm playing" ping the game sends (Ludovic's decision, 2026-10-22: count
/// everyone, and tell them). On by default as upstream; this launcher also lets the player turn
/// it off (`Settings::ping_off`), then starts the game with `HORIZON_NO_HEARTBEAT`. Shown on the
/// first-run welcome and question, in Settings, and once on the Play page to players who
/// answered before it existed.
pub const PING_NAME: &str = "\"I'm playing\" ping";
pub const PING_SUMMARY: &str = "Tells Horizon, anonymously, that you're playing, so the launcher can show how many people play right now.";
pub const PING: &str = "While you play, the game sends an anonymous \"I'm playing\" ping once a minute, so the launcher can show how many people play Horizon right now. It holds: a random number made when the game starts and forgotten when it closes, the Horizon version, your OS (Linux, macOS or Windows), and whether you have a world open to LAN or friends. It doesn't hold: your account, your install ID, world or server names, or anything you do in the game, and the server doesn't keep your IP address. It is on unless you turn it off.";

/// The game sends the [`PING`] unless the player turned it off (`Settings::ping_off`).
pub fn ping_only_if_allowed(cmd: &mut std::process::Command, allowed: bool) {
    if !allowed {
        cmd.env("HORIZON_NO_HEARTBEAT", "1");
    }
}

/// How many play Horizon now (exact), if the server says.
pub fn playing_now() -> Option<u64> {
    let endpoint = horizon_telemetry::endpoint()?;
    horizon_telemetry::live::fetch(&endpoint)
        .ok()
        .map(|count| count.playing)
}

/// The page with the count over time and its peaks, on the website `links.json` names; None when
/// it names none.
pub fn stats_url(website: &str) -> Option<String> {
    let site = website.trim().trim_end_matches('/');
    site.starts_with("https://")
        .then(|| format!("{site}/stats"))
}

/// Sends [`playing_now`] to the window as `Msg::Playing` now and every minute, on its own
/// thread. Nothing at all when sending is turned off.
pub fn watch_playing(tx: std::sync::mpsc::Sender<backend::Msg>) {
    if horizon_telemetry::endpoint().is_none() {
        return;
    }
    std::thread::spawn(move || {
        while tx.send(backend::Msg::Playing(playing_now())).is_ok() {
            std::thread::sleep(horizon_telemetry::live::INTERVAL);
        }
    });
}

/// The official server's address from links.json once read (`set_official_server`; empty: none),
/// the built-in one until then.
static OFFICIAL_SERVER: std::sync::RwLock<Option<String>> = std::sync::RwLock::new(None);

/// The official server [`watch_official`] asks from now on: `Links::official_server`.
pub fn set_official_server(address: &str) {
    *OFFICIAL_SERVER.write().unwrap_or_else(|e| e.into_inner()) = Some(address.trim().to_owned());
}

fn official_server() -> String {
    OFFICIAL_SERVER
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
        .unwrap_or_else(|| crate::server_list::OFFICIAL_ADDRESS.to_owned())
}

/// A server's players by its server-list status ping, as the game's Multiplayer list sends it
/// (through the address's SRV record), with a 3-second timeout. None when it doesn't answer.
pub fn server_players(address: &str) -> Option<horizon_telemetry::server_status::Players> {
    let (host, port) = horizon_telemetry::server_status::split_address(address)?;
    let (host, port) = horizon_platform::protocol::server_redirect(&host, port);
    horizon_telemetry::server_status::players_at(
        address,
        (&host, port),
        std::time::Duration::from_secs(3),
    )
    .ok()
}

/// How many play on the official server now ([`server_players`]). None when it doesn't answer
/// or there is no official server.
pub fn official_players(address: &str) -> Option<u64> {
    server_players(address).map(|players| players.online)
}

/// Sends [`official_players`] to the window as `Msg::OfficialPlayers` now and every minute, on
/// its own thread. Nothing when `HORIZON_TELEMETRY_URL=off` (tests and automated runs) turns the
/// live count off too.
pub fn watch_official(tx: std::sync::mpsc::Sender<backend::Msg>) {
    if horizon_telemetry::endpoint().is_none() {
        return;
    }
    std::thread::spawn(move || {
        while tx
            .send(backend::Msg::OfficialPlayers(official_players(
                &official_server(),
            )))
            .is_ok()
        {
            std::thread::sleep(horizon_telemetry::live::INTERVAL);
        }
    });
}

pub fn home() -> PathBuf {
    backend::game_home()
}

pub fn consent() -> Consent {
    Consent::load(&home())
}

/// Whether `dir` is a plain folder: present, a directory, and no link or reparse point
/// (`reject_link` also catches Windows junctions, which `is_symlink` misses).
fn plain(dir: &Path) -> bool {
    std::fs::symlink_metadata(dir)
        .is_ok_and(|m| m.is_dir() && crate::data_location::reject_link(dir, &m).is_ok())
}

/// [`plain`] when present: a missing folder is fine, a linked or non-directory one is not.
fn present_plain(dir: &Path) -> bool {
    match std::fs::symlink_metadata(dir) {
        Ok(m) => m.is_dir() && crate::data_location::reject_link(dir, &m).is_ok(),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => true,
        Err(_) => false,
    }
}

/// Whether `profile`'s telemetry folders are plain folders to touch: both
/// `<profile>/telemetry` and its `outbox`, when present, must be plain directories. A linked
/// one could make a gather or a clear delete files outside the profile (or in the main
/// outbox), so such a profile is skipped entirely.
fn outbox_plain(profile: &Path) -> bool {
    present_plain(&horizon_telemetry::dir(profile)) && present_plain(&outbox::dir(profile))
}

/// Removes `path` only when it is a plain file: a linked waiting item is left where it is
/// rather than deleted through the link.
fn remove_plain_file(path: &Path) {
    let plain_file = std::fs::symlink_metadata(path)
        .is_ok_and(|m| m.is_file() && crate::data_location::reject_link(path, &m).is_ok());
    if plain_file {
        let _ = std::fs::remove_file(path);
    }
}

/// The game's separate profile folders under `main`, sorted: imported packs
/// (`ports/<slug>/home`), registry packs (`horizon-packs/<id>/home`) and launcher instances
/// (`instances/<slug>/`, whose folder is itself the game home). A game played from one of
/// these writes its telemetry outbox there, not in `main`'s. Missing, unreadable and linked
/// folders are skipped, as is `main` itself, as is any profile whose telemetry folders are
/// linked.
fn profile_homes(main: &Path) -> Vec<PathBuf> {
    fn children(main: &Path, sub: &str) -> Vec<PathBuf> {
        let dir = main.join(sub);
        if !plain(&dir) {
            return Vec::new();
        }
        let mut out: Vec<PathBuf> = std::fs::read_dir(&dir)
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path())
            .filter(|p| plain(p))
            .collect();
        out.sort();
        out
    }
    let mut homes: Vec<PathBuf> = children(main, "ports")
        .into_iter()
        .chain(children(main, "horizon-packs"))
        .map(|work| work.join("home"))
        .chain(children(main, "instances"))
        .filter(|home| plain(home) && home != main && outbox_plain(home))
        .collect();
    homes.sort();
    homes.dedup();
    homes
}

/// Moves what is waiting in the profile outboxes into `main`'s, under `main`'s consent, daily
/// caps and file bounds ([`outbox::push`]): the profile copy goes once `main` has taken the
/// item, and at once when `main`'s consent refuses its kind or the item can never be sent.
/// An item over today's cap, or one that could not be written out, stays where it is for the
/// next send.
fn gather_profile_outboxes(main: &Path) {
    let consent = Consent::load(main);
    for profile in profile_homes(main) {
        for (path, item) in outbox::pending(&profile) {
            // Taken by main, refused by main's consent, or never sendable: the profile copy
            // goes. Over today's cap or unwritten, `push` says so and the copy stays.
            if item.validate().is_err()
                || !consent.allows(item.kind())
                || matches!(outbox::push(main, &item), Ok(true))
            {
                remove_plain_file(&path);
            }
        }
    }
}

/// Drops waiting items of kinds `consent` refuses from every profile outbox, so turning a
/// switch off leaves nothing behind in a profile folder (whose own saved answer may lag).
fn retain_allowed_in_profiles(main: &Path, consent: &Consent) {
    for profile in profile_homes(main) {
        for (path, item) in outbox::pending(&profile) {
            if !consent.allows(item.kind()) {
                remove_plain_file(&path);
            }
        }
    }
}

/// Clears every profile outbox, beside `main`'s own ("Delete my data"). An error is the
/// caller's to report: claiming nothing is waiting while a profile copy survived would let
/// the next send gather it under the new install ID.
fn clear_profile_outboxes(main: &Path) -> std::io::Result<()> {
    for profile in profile_homes(main) {
        outbox::clear(&profile)?;
    }
    Ok(())
}

/// How many items are waiting in `main`'s outbox and every profile's.
fn waiting_in(main: &Path) -> usize {
    outbox::pending(main).len()
        + profile_homes(main)
            .iter()
            .map(|p| outbox::pending(p).len())
            .sum::<usize>()
}

/// [`waiting_in`] for the game's home, as Settings shows it.
pub fn waiting_count() -> usize {
    waiting_in(&home())
}

/// Records the player's answer. Waiting items of kinds now off are deleted at once.
pub fn answer(choices: Choices) -> Result<Consent, String> {
    answer_in(&home(), choices)
}

/// [`answer`] for the game folder `main`.
fn answer_in(main: &Path, choices: Choices) -> Result<Consent, String> {
    let mut consent = Consent::load(main);
    consent.answer(choices);
    consent.save(main).map_err(|e| e.to_string())?;
    outbox::retain_allowed(main);
    retain_allowed_in_profiles(main, &consent);
    Ok(consent)
}

/// The exact JSON the next upload would send, under a line saying what it is. With nothing
/// waiting, one example of each kind, made on this machine.
pub fn preview() -> (String, String) {
    let home = home();
    gather_profile_outboxes(&home);
    let waiting = outbox::retain_allowed(&home).len();
    if waiting > 0 {
        let what = format!(
            "{waiting} item{} waiting to be sent, exactly as they will leave (compressed):",
            if waiting == 1 { "" } else { "s" }
        );
        return (what, upload::preview(&home));
    }
    let system = with_example_gpu(System::detect_in(Some(&home)));
    let examples = vec![
        Item::new(
            Source::Game,
            "v2026.10.15",
            Payload::Perf(Perf {
                system: system.clone(),
                seconds: 1800,
                frames: Timings::new().summary(),
                ..Perf::default()
            }),
        ),
        Item::new(
            Source::Game,
            "v2026.10.15",
            Payload::Crash(Crash {
                system: system.clone(),
                error: "panicked at crates/horizon-client/src/game.rs:120:9: …".into(),
                stack: "horizon_client::game::Game::tick (crates/horizon-client/src/game.rs:120:9)"
                    .into(),
                thread: "Render thread".into(),
                details: vec![("Graphics".into(), "Apple M4 Pro (Metal)".into())],
            }),
        ),
        Item::new(
            Source::Launcher,
            backend::VERSION,
            Payload::Bug(Bug {
                system,
                text: "What you write.".into(),
                log: None,
            }),
        ),
    ];
    let json = serde_json::to_string_pretty(&serde_json::json!({
        "schema": horizon_telemetry::SCHEMA,
        "install_id": consent().install_id,
        "items": examples,
    }))
    .unwrap_or_default();
    (
        "Nothing is waiting. One example of each kind, from this machine; the game fills in the GPU and screen it uses where these say example (a benchmark upload is the report itself, see docs/benchmark-report.md):".into(),
        json,
    )
}

/// What only the game knows (the GPU it draws with, the screen its window is on), as an
/// example: the launcher draws with neither.
pub fn with_example_gpu(mut system: System) -> System {
    system.gpu = "example: the GPU the game draws with".into();
    system.gpu_vendor = "nvidia".into();
    system.gpu_kind = "discrete".into();
    system.vram_mb = 8192;
    system.driver = "example: 570.86".into();
    system.backend = "Vulkan".into();
    system.display = Some(horizon_telemetry::payload::Display {
        width: 1920,
        height: 1080,
        refresh_hz: 60,
        scale: 1.0,
    });
    system
}

/// "Delete my data": the server deletes everything sent under this install's ID, the waiting
/// items go (in the main home and every profile's), and the install gets a new ID. If the server can't be reached, refuses (no valid
/// delete proof registered yet), or sending is turned off so it can't be asked, the ID is kept
/// — and, unless sending is off, the waiting items too, so the next upload registers the proof
/// and the deletion can be asked again.
pub fn delete_my_data() -> Result<String, String> {
    delete_my_data_in(
        &home(),
        horizon_telemetry::endpoint(),
        upload::delete_remote,
    )
}

/// [`delete_my_data`] for the game folder `home`, asking the server at `endpoint` (None: sending
/// is turned off) through `delete`.
fn delete_my_data_in(
    home: &Path,
    endpoint: Option<String>,
    delete: impl FnOnce(&str, &str, &str) -> Result<(), String>,
) -> Result<String, String> {
    let mut consent = Consent::load(home);
    // An install saved before delete secrets existed gains and keeps one now, so the deletion
    // below presents the same secret its next upload would register. One that cannot be saved
    // here is dropped again rather than presented — this machine may not retain it, so no
    // upload would register its hash and the server could only refuse it (as in
    // `upload::flush`, which withholds the hash in that case).
    let had_secret = horizon_telemetry::consent::is_delete_secret(&consent.delete_secret);
    let mut unsaved_new_secret = false;
    if consent.ensure_delete_secret() && !had_secret && consent.save(home).is_err() {
        consent.delete_secret.clear();
        unsaved_new_secret = true;
    }
    let remote = match endpoint {
        _ if consent.install_id.is_empty() => {
            outbox::clear(home).map_err(|e| e.to_string())?;
            clear_profile_outboxes(home).map_err(|e| e.to_string())?;
            "Nothing was ever sent from here."
        }
        None => {
            outbox::clear(home).map_err(|e| e.to_string())?;
            clear_profile_outboxes(home).map_err(|e| e.to_string())?;
            return Err(
                "Sending is turned off here (HORIZON_TELEMETRY_URL=off), so the server \
                can't be asked to delete what was sent. Nothing is waiting, and this install keeps \
                its ID so you can ask again with sending on."
                    .into(),
            );
        }
        Some(_) if unsaved_new_secret => {
            return Err(
                "The delete secret for this install could not be saved on this machine, so \
                 the server can't be asked to delete what was sent with a proof it would \
                 refuse. Nothing was deleted, and this install keeps its ID and its waiting \
                 items, so it can be asked again once the secret can be saved."
                    .into(),
            );
        }
        Some(url) => {
            // The waiting items go only once the server has deleted: clearing them first could
            // strand the registration this install still needs on a refused deletion.
            delete(&url, &consent.install_id, &consent.delete_secret).map_err(|e| {
                if e.starts_with("the server refused") {
                    format!(
                        "The server refused the deletion ({e}). Nothing was deleted, and this \
                         install keeps its ID and its waiting items, so it can be asked again \
                         once an upload from here has registered its delete proof."
                    )
                } else {
                    format!("The server could not be reached ({e}). Try again later.")
                }
            })?;
            outbox::clear(home).map_err(|e| e.to_string())?;
            clear_profile_outboxes(home).map_err(|e| e.to_string())?;
            "The server deleted everything sent from here."
        }
    };
    if !consent.reset_install_id() {
        // The deletion happened, but secure randomness failed, so no new ID+secret could be
        // made; the deleted install's ID was dropped with it, so nothing uploads under that
        // ID. Say so rather than reporting a new ID this install does not have: the next
        // answer (a switch turned on again) makes a fresh ID.
        consent.save(home).map_err(|e| e.to_string())?;
        return Err(format!(
            "{remote} Nothing is waiting, but a new install ID could not be made (secure \
             randomness is unavailable), so this install has no ID and nothing will be \
             uploaded under the deleted one. Turn a data switch off and on again to make a \
             fresh ID."
        ));
    }
    consent.save(home).map_err(|e| e.to_string())?;
    Ok(format!(
        "{remote} Nothing is waiting, and this install has a new ID."
    ))
}

/// Hides the player's account names and UUIDs and their worlds' folder names, besides what
/// `Scrubber` finds on its own.
pub fn scrubber() -> Scrubber {
    scrubber_for_home(&home())
}

pub fn scrubber_for_home(game_home: &Path) -> Scrubber {
    let mut s = Scrubber::new();
    for account in Accounts::load().accounts {
        s = s.term(account.name).term(account.uuid);
    }
    let saves = std::fs::read_dir(game_home.join("saves"))
        .into_iter()
        .flatten()
        .flatten();
    for world in saves {
        s = s.term(world.file_name().to_string_lossy());
    }
    s
}

/// What replaces a server's address in a log line.
const SERVER: &str = "<server>";

/// The text around server addresses in game logs. An empty suffix hides through the end of the line.
const ADDRESS_LINES: [(&str, &str); 10] = [
    ("Connecting to ", ", "),
    ("Joining ", " as a "),
    ("reconnecting to ", " in "),
    ("Unknown host ", ": "),
    // The refusal of an address that does not parse (a bad port), to the end of the line. The
    // game logs `<server>` there itself; older games logged what was typed.
    ("Invalid server address: ", ""),
    // A resource-pack URL can carry access credentials, and the HTTP error can repeat the URL.
    ("Horizon: failed to download ", ""),
    ("Horizon: failed to log download of ", ""),
    // The structured field written in a crash report's System Details.
    ("\tServer: ", ""),
    // The older-server adaptation's status ping names the typed address on failure.
    ("older_server ping failed for ", ": "),
    ("older_server ping for ", " returned"),
];

/// The older-server ping lines name the address too: harvested like
/// [`ADDRESS_LINES`], though the lines themselves are hidden by the term.
const PING_LINES: [(&str, &str); 2] = [
    ("older_server ping failed for ", ": "),
    ("older_server ping for ", " returned"),
];

/// `text` with the server addresses of [`ADDRESS_LINES`] replaced; the lines stay.
fn hide_server_addresses(text: &str) -> String {
    let mut out = text.to_owned();
    for (before, after) in ADDRESS_LINES {
        let mut from = 0;
        while let Some(at) = out[from..].find(before) {
            let start = from + at + before.len();
            // The address ends where the text after it starts, else with the line.
            let line_end = out[start..].find('\n').map_or(out.len(), |i| start + i);
            let end = if after.is_empty() {
                line_end
            } else {
                out[start..line_end]
                    .find(after)
                    .map_or(line_end, |i| start + i)
            };
            out.replace_range(start..end, SERVER);
            from = start + SERVER.len();
        }
    }
    out
}

/// A crash report as the clipboard carries it: server addresses and
/// everything [`scrubber`] knows hidden, lines kept (the report is the
/// player's to read before sending, but its `Server` field and raw log
/// lines are not theirs to leak by one copy click).
pub fn scrub_crash_report(text: &str) -> String {
    scrub_crash_report_with(text, &scrubber())
}

/// [`scrub_crash_report`] with the crashed run's own home: a non-default
/// instance's world names are hidden too, not only the default home's.
pub fn scrub_crash_report_for_home(text: &str, game_home: &Path) -> String {
    scrub_crash_report_with(text, &scrubber_for_home(game_home))
}

fn scrub_crash_report_with(text: &str, scrubber: &Scrubber) -> String {
    // Chat goes the way bug-report logs drop it: the tail is recent lines
    // verbatim, other players' chat included, and a clipboard copy is for
    // sharing. The kept lines are masked straight into one output string.
    //
    // The report's own `Server:` connection field names the address
    // plainly, with no address pattern around it to catch: harvest its
    // host first (the embedded log tail may repeat it long after the
    // Connecting line fell out of it), then mask the field itself. The
    // tail is then scrubbed as a bug report log is, hosts it names
    // included.
    let mut scrubber = scrubber.clone();
    for line in text.lines().filter(|l| !l.contains("[CHAT]")) {
        if let Some(value) = line.trim_start().strip_prefix("Server: ") {
            let host = bare_host(value.trim());
            if !host.is_empty() {
                scrubber = with_host(scrubber, host);
            }
        }
    }
    let mut masked = String::with_capacity(text.len());
    let mut first = true;
    for line in text.lines().filter(|l| !l.contains("[CHAT]")) {
        if !first {
            masked.push('\n');
        }
        first = false;
        let trimmed = line.trim_start();
        if trimmed.strip_prefix("Server: ").is_some() {
            masked.push_str(&line[..line.len() - trimmed.len()]);
            masked.push_str("Server: ");
            masked.push_str(SERVER);
        } else {
            masked.push_str(line);
        }
    }
    named_hosts_scrubber(&masked, &scrubber).scrub(&hide_server_addresses(&masked))
}

/// A game log as a bug report carries it: without chat, the server addresses and everything
/// `scrubber` knows hidden.
pub fn report_log(text: &str, scrubber: &Scrubber) -> String {
    report_log_harvesting(text, text, scrubber)
}

/// `report_log` with the named addresses harvested from `harvest_from` too:
/// in a long session the Connecting/Joining line that names the server ages
/// out of the kept tail while a later kick repeating it stays, so the report
/// body is harvested against a wider tail than the one it keeps.
fn report_log_harvesting(text: &str, harvest_from: &str, scrubber: &Scrubber) -> String {
    let kept: Vec<&str> = text.lines().filter(|l| !l.contains("[CHAT]")).collect();
    let joined = kept.join("\n");
    let harvest: Vec<&str> = harvest_from
        .lines()
        .filter(|l| !l.contains("[CHAT]"))
        .collect();
    let harvest = harvest.join("\n");
    named_hosts_scrubber(&harvest, scrubber).scrub(&hide_server_addresses(&joined))
}

/// The bare host of a named address: a Joining line names host and port
/// together, and the bare host is what a later line repeats. A bare IPv6
/// address (`::1`) keeps its whole form: its last segment is not a port,
/// and stripping it would register ":" and mangle every log separator.
fn bare_host(host: &str) -> &str {
    match host.rsplit_once(':') {
        Some((name, port))
            if !port.is_empty()
                && port.bytes().all(|b| b.is_ascii_digit())
                && !name.contains(':') =>
        {
            name
        }
        _ => host,
    }
}

/// `scrubber` with `host` hidden in any case: a server may log the address
/// as typed and later repeat it lower- or uppercased, and term replacement
/// is case-sensitive. A host with fewer than three letters or digits (a
/// bare `::1`) registers no term: as a substring it would mangle every
/// longer address containing it (`fd00::1`).
fn with_host(scrubber: Scrubber, host: &str) -> Scrubber {
    if host.chars().filter(|c| c.is_ascii_alphanumeric()).count() < 3 {
        return scrubber;
    }
    let mut scrubber = scrubber.term(host.to_owned());
    for variant in [host.to_ascii_lowercase(), host.to_ascii_uppercase()] {
        if variant != host {
            scrubber = scrubber.term(variant);
        }
    }
    scrubber
}

/// `scrubber` plus, as terms, the addresses `text` itself names (a
/// Connecting or Joining line, a failed lookup): a server's kick or
/// transfer text repeats them without the lines that introduced them
/// always surviving the report's tail, so every later mention is hidden
/// while the reason text stays readable.
fn named_hosts_scrubber(text: &str, scrubber: &Scrubber) -> Scrubber {
    let mut scrubber = scrubber.clone();
    for (before, after) in ADDRESS_LINES {
        if after.is_empty() {
            continue;
        }
        let mut from = 0;
        while let Some(at) = text[from..].find(before) {
            let start = from + at + before.len();
            let line_end = text[start..].find('\n').map_or(text.len(), |i| start + i);
            let end = text[start..line_end]
                .find(after)
                .map_or(line_end, |i| start + i);
            let host = bare_host(text[start..end].trim());
            if !host.is_empty() {
                scrubber = with_host(scrubber, host);
            }
            from = end;
        }
    }
    for (before, after) in PING_LINES {
        let mut from = 0;
        while let Some(at) = text[from..].find(before) {
            let start = from + at + before.len();
            let line_end = text[start..].find('\n').map_or(text.len(), |i| start + i);
            let end = text[start..line_end]
                .find(after)
                .map_or(line_end, |i| start + i);
            let host = bare_host(text[start..end].trim());
            if !host.is_empty() {
                scrubber = with_host(scrubber, host);
            }
            from = end;
        }
    }
    scrubber
}

/// The end of the game's log as a bug report would carry it: scrubbed, without chat.
pub fn log_for_report() -> Option<String> {
    // Harvest the named server addresses from a wide tail: the line that
    // names the server may have aged out of the 300 lines the report keeps.
    let (_, wide) = backend::read_logs(5000, false).ok()?;
    let wide_lines: Vec<&str> = wide.lines().collect();
    let kept = &wide_lines[wide_lines.len().saturating_sub(300)..];
    let kept = kept.join("\n");
    let mut log = report_log_harvesting(&kept, &wide, &scrubber());
    // Within the item's size, the newest lines first to stay.
    while log.len() > 64 * 1024 {
        let cut = log.find('\n').map_or(log.len(), |i| i + 1);
        log.drain(..cut);
    }
    Some(log)
}

/// A bug report, ready to be read before it is kept.
pub fn bug_report(text: &str, with_log: bool) -> Result<Item, String> {
    let item = Item::new(
        Source::Launcher,
        backend::VERSION,
        Payload::Bug(Bug {
            system: System::detect_in(Some(&home())),
            text: scrubber().scrub(text.trim()),
            log: with_log.then(log_for_report).flatten(),
        }),
    );
    item.validate()?;
    Ok(item)
}

/// An error unless the player allows `kind`.
pub fn ensure_allowed(kind: Kind) -> Result<(), String> {
    if consent().allows(kind) {
        return Ok(());
    }
    Err(format!(
        "{} are off: turn them on in Settings → Data collection first.",
        label(kind)
    ))
}

/// Keeps `item` and sends the outbox; says what happened.
pub fn submit(item: &Item) -> Result<String, String> {
    ensure_allowed(item.kind())?;
    if !outbox::push(&home(), item).map_err(|e| e.to_string())? {
        return Err("Today's limit for these is reached; try again tomorrow.".into());
    }
    Ok(match send() {
        Flush::Sent { .. } => "Sent. Thank you.".into(),
        Flush::Nothing if horizon_telemetry::endpoint().is_none() => {
            "Kept; sending is turned off here (HORIZON_TELEMETRY_URL=off).".into()
        }
        _ => "Kept; it will be sent the next time the launcher starts.".into(),
    })
}

/// `value` with every string in it scrubbed: keys and values alike are what leaves;
/// numbers and structure are not text to scrub.
fn scrub_json(value: &mut serde_json::Value, scrubber: &Scrubber) {
    match value {
        serde_json::Value::String(s) => *s = scrubber.scrub(s),
        serde_json::Value::Array(items) => {
            for item in items {
                scrub_json(item, scrubber);
            }
        }
        serde_json::Value::Object(map) => {
            for (key, mut value) in std::mem::take(map) {
                scrub_json(&mut value, scrubber);
                map.insert(scrubber.scrub(&key), value);
            }
        }
        _ => {}
    }
}

/// A benchmark report file (`docs/benchmark-report.md`), scrubbed, as an upload. The file is
/// parsed as it is read and only the parsed report is kept: the raw text and a second, scrubbed
/// copy of it are never held alongside the value built from them, which matters for the
/// oversized or malformed files this path is handed (a report that passes validation is at
/// most the kind's 128 KiB).
pub fn benchmark_report(path: &Path) -> Result<Item, String> {
    benchmark_report_with(path, &scrubber())
}

fn benchmark_report_with(path: &Path, scrubber: &Scrubber) -> Result<Item, String> {
    let file = std::fs::File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut report: serde_json::Value = serde_json::from_reader(std::io::BufReader::new(file))
        .map_err(|e| format!("{}: not a JSON report ({e})", path.display()))?;
    scrub_json(&mut report, scrubber);
    let item = Item::new(
        Source::Launcher,
        backend::VERSION,
        Payload::Benchmark(report),
    );
    item.validate()?;
    Ok(item)
}

pub fn label(kind: Kind) -> &'static str {
    SWITCHES.iter().find(|s| s.0 == kind).map_or("", |s| s.1)
}

/// Sends what is waiting, if there is a server and the player allows it. With sending turned
/// off nothing is touched, the main outbox included.
pub fn send() -> Flush {
    let home = home();
    match horizon_telemetry::endpoint() {
        Some(url) => {
            gather_profile_outboxes(&home);
            upload::flush(&home, &url)
        }
        None => Flush::Nothing,
    }
}

/// [`send`] on its own thread, at start and when the window closes.
pub fn send_in_background() -> std::thread::JoinHandle<()> {
    std::thread::spawn(|| drop(send()))
}

/// The status as `telemetry status` and the MCP tool give it.
pub fn status_json() -> serde_json::Value {
    status_in(&home())
}

/// [`status_json`] for the game folder `main`.
fn status_in(main: &Path) -> serde_json::Value {
    let consent = Consent::load(main);
    serde_json::json!({
        "asked": !consent.needs_asking(),
        "consent_version": consent.version,
        "answered": consent.answered,
        "choices": consent.choices,
        "install_id": consent.install_id,
        "waiting": waiting_in(main),
        "server": horizon_telemetry::endpoint(),
        "ping": PING,
    })
}

/// [`send`] as the launcher closes, waiting at most a few seconds for it.
pub fn send_before_exit() {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        send();
        let _ = tx.send(());
    });
    let _ = rx.recv_timeout(std::time::Duration::from_secs(3));
}

/// The kinds named as the CLI and MCP take them: `performance`, `crashes`, `bugs`,
/// `benchmarks` (or `perf`, `crash`…), or `all`.
pub fn parse_kinds(names: &[String]) -> Result<Vec<Kind>, String> {
    let mut kinds = Vec::new();
    for name in names {
        match name.as_str() {
            "all" => kinds.extend(Kind::ALL),
            "performance" => kinds.push(Kind::Perf),
            "crashes" => kinds.push(Kind::Crash),
            "bugs" => kinds.push(Kind::Bug),
            "benchmarks" => kinds.push(Kind::Benchmark),
            other => kinds.push(Kind::from_name(other).ok_or_else(|| {
                format!("{other}: one of performance, crashes, bugs, benchmarks, all")
            })?),
        }
    }
    Ok(kinds)
}

/// Turns `kinds` on or off, keeping the other switches as they are (off if never asked).
pub fn set(kinds: &[Kind], on: bool) -> Result<Consent, String> {
    let current = consent();
    let mut choices = if current.needs_asking() {
        Choices::NONE
    } else {
        current.choices
    };
    for &kind in kinds {
        choices.set(kind, on);
    }
    answer(choices)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The official server's count through its SRV record, from the live server (network):
    /// `cargo test --lib official_count -- --ignored`. Its port 25565 is another server.
    #[test]
    #[ignore = "asks the live official server"]
    fn official_count_follows_the_srv_record() {
        let (host, port) = horizon_platform::protocol::server_redirect(
            crate::server_list::OFFICIAL_ADDRESS,
            25565,
        );
        assert_eq!(
            (host.trim_end_matches('.'), port),
            ("play.playhorizon.dev", 24454)
        );
        assert!(official_players(crate::server_list::OFFICIAL_ADDRESS).is_some());
        assert_eq!(official_players(""), None);
    }

    #[test]
    fn the_stats_page_is_on_the_website() {
        assert_eq!(
            stats_url("https://playhorizon.dev").as_deref(),
            Some("https://playhorizon.dev/stats")
        );
        assert_eq!(
            stats_url("https://example.org/horizon/").as_deref(),
            Some("https://example.org/horizon/stats")
        );
        assert_eq!(stats_url(""), None);
        assert_eq!(stats_url("javascript:alert(1)"), None);
    }

    #[test]
    fn kinds_are_named_in_plain_words_or_short() {
        let names = |n: &[&str]| parse_kinds(&n.iter().map(|s| s.to_string()).collect::<Vec<_>>());
        assert_eq!(
            names(&["performance", "crash"]).unwrap(),
            [Kind::Perf, Kind::Crash]
        );
        assert_eq!(names(&["all"]).unwrap(), Kind::ALL);
        assert!(names(&["everything"]).is_err());
    }

    /// "View what would be sent" and `data show` list every hardware field.
    #[test]
    fn the_example_shows_every_hardware_field() {
        let json = serde_json::to_string(&with_example_gpu(System::detect())).unwrap();
        let fields = "os os_version arch cpu threads cores cpu_base_mhz cpu_boost_mhz ram_gb gpu \
            gpu_vendor gpu_kind vram_mb driver backend storage width height refresh_hz scale power form";
        for field in fields.split_whitespace() {
            assert!(
                json.contains(&format!("\"{field}\":")),
                "{field} missing from {json}"
            );
        }
    }

    #[test]
    fn a_copied_crash_report_keeps_diagnostics_and_hides_private_details() {
        let report = "---- Horizon Crash Report ----\n\
            Description: Render thread failed\n\
            -- System Details --\n\
            Details:\n\tServer: private.example.invalid:25565\n\tGraphics: Fixture GPU\n\tPlayer: FixturePlayer\n\
            -- Last 2 log lines --\n\
            [Render/INFO]: [CHAT] FixturePlayer wrote a message\n\
            [Render/INFO]: Joining private.example.invalid:25565 as a 26.3 server";

        assert_eq!(
            report_log(report, &Scrubber::bare().term("FixturePlayer")),
            "---- Horizon Crash Report ----\n\
             Description: Render thread failed\n\
             -- System Details --\n\
             Details:\n\tServer: <server>\n\tGraphics: Fixture GPU\n\tPlayer: <private>\n\
             -- Last 2 log lines --\n\
             [Render/INFO]: Joining <server> as a 26.3 server"
        );
    }

    #[test]
    fn a_copied_report_hides_worlds_from_the_crashed_instance() {
        let root = tempfile::tempdir().unwrap();
        let default = root.path().join("default");
        let crashed = root.path().join("crashed");
        std::fs::create_dir_all(default.join("saves/DefaultWorld")).unwrap();
        std::fs::create_dir_all(crashed.join("saves/FixtureCastle")).unwrap();
        let report = "Failed to load datapacks for FixtureCastle";

        assert_eq!(report_log(report, &scrubber_for_home(&default)), report);
        assert_eq!(
            report_log(report, &scrubber_for_home(&crashed)),
            "Failed to load datapacks for <private>"
        );
        assert_eq!(scrub_crash_report_for_home(report, &default), report);
        assert_eq!(
            scrub_crash_report_for_home(report, &crashed),
            "Failed to load datapacks for <private>"
        );
    }

    #[test]
    fn a_report_log_hides_resource_pack_download_details() {
        let log = "[10:00:00] [Download/ERROR]: Horizon: failed to download https://pack.example.invalid/pack.zip?fixture=one: request failed\n\
            [10:00:01] [Download/ERROR]: Horizon: failed to log download of https://pack.example.invalid/pack.zip?fixture=two: disk full\n\
            [10:00:02] [Render thread/INFO]: Reloading resource packs";

        assert_eq!(
            report_log(log, &Scrubber::bare()),
            "[10:00:00] [Download/ERROR]: Horizon: failed to download <server>\n\
             [10:00:01] [Download/ERROR]: Horizon: failed to log download of <server>\n\
             [10:00:02] [Render thread/INFO]: Reloading resource packs"
        );
    }

    /// The lines the game writes when it joins a server, and a failed lookup, name the address
    /// as the player typed it: a host name no pattern of the scrubber finds.
    #[test]
    fn a_crash_report_masks_its_server_field_and_named_hosts() {
        let report = "-- Connection --\nDetails:\n\tServer: my-private-smp.example.com:25565\n\
            [10:00:00] [Server Connector #1/INFO]: Connecting to my-private-smp.example.com, 25565\n\
            [10:00:01] [Render thread/INFO]: Horizon: disconnected: kicked by my-private-smp.example.com";
        let scrubbed = scrub_crash_report_with(report, &Scrubber::bare());
        assert!(scrubbed.contains("\tServer: <server>"), "{scrubbed}");
        assert!(
            !scrubbed.contains("my-private-smp.example.com"),
            "{scrubbed}"
        );
    }

    #[test]
    fn a_copied_crash_report_keeps_no_chat_lines() {
        let report = "-- Connection --\nDetails:\n\tServer: mc.example.net:25565\n\
            [10:00:00] [Render thread/INFO]: [CHAT] hello from mc.example.net\n\
            [10:00:01] [Render thread/INFO]: Horizon: disconnected: no route";
        let scrubbed = scrub_crash_report_with(report, &Scrubber::bare());
        assert!(!scrubbed.contains("[CHAT]"), "{scrubbed}");
        assert!(scrubbed.contains("no route"), "{scrubbed}");
    }

    #[test]
    fn a_crash_report_harvests_its_server_field_host_without_a_connecting_line() {
        let report = "-- Connection --\nDetails:\n\tServer: MC.Example.Net:25565\n\
            [10:00:01] [Render thread/INFO]: Horizon: disconnected: kicked by mc.example.net";
        let scrubbed = scrub_crash_report_with(report, &Scrubber::bare());
        assert!(scrubbed.contains("\tServer: <server>"), "{scrubbed}");
        assert!(
            !scrubbed.to_lowercase().contains("mc.example.net"),
            "{scrubbed}"
        );
    }

    #[test]
    fn a_report_log_hides_a_named_host_in_any_case() {
        let log = "[10:00:00] [Server Connector #1/INFO]: Connecting to MC.Example.Net, 25565\n\
            [10:00:01] [Render thread/INFO]: Horizon: disconnected: kicked by mc.example.net\n\
            [10:00:02] [Render thread/INFO]: Horizon: disconnected: kicked by MC.EXAMPLE.NET";
        let scrubbed = report_log(log, &Scrubber::bare());
        assert!(
            !scrubbed.to_lowercase().contains("mc.example.net"),
            "{scrubbed}"
        );
    }

    #[test]
    fn a_report_log_hides_a_host_named_only_outside_the_kept_tail() {
        let body =
            "[10:00:01] [Render thread/INFO]: Horizon: disconnected: kicked by mc.example.net";
        let wide = "[09:00:00] [Server Connector #1/INFO]: Connecting to mc.example.net, 25565\n\
            [10:00:01] [Render thread/INFO]: Horizon: disconnected: kicked by mc.example.net";
        let scrubbed = report_log_harvesting(body, wide, &Scrubber::bare());
        assert!(
            !scrubbed.to_lowercase().contains("mc.example.net"),
            "{scrubbed}"
        );
        assert!(scrubbed.contains("kicked by"), "{scrubbed}");
    }

    #[test]
    fn an_ipv6_connecting_line_does_not_mangle_log_separators() {
        let log = "[10:00:00] [Server Connector #1/INFO]: Connecting to ::1, 25565\n\
            [10:00:01] [Render thread/INFO]: Horizon: disconnected: no route";
        assert_eq!(
            report_log(log, &Scrubber::bare()),
            "[10:00:00] [Server Connector #1/INFO]: Connecting to <server>, 25565\n\
             [10:00:01] [Render thread/INFO]: Horizon: disconnected: no route"
        );
    }

    #[test]
    fn a_report_log_keeps_the_lines_but_not_the_server_names() {
        let log = "[10:00:00] [Server Connector #1/INFO]: Connecting to my-private-smp.example.com, 25565\n\
            [10:00:01] [Render thread/INFO]: Joining my-private-smp.example.com:25565 as a 1.20.4 server\n\
            [10:00:02] [Render thread/INFO]: Horizon: could not join server: Unknown host my-private-smp.example.com: failed to lookup\n\
            [10:00:03] [Render thread/INFO]: Horizon: reconnecting to my-private-smp.example.com in 5 s\n\
            [10:00:04] [Render thread/INFO]: [CHAT] <Ana> my-private-smp.example.com\n\
            [10:00:05] [Render thread/INFO]: Horizon: disconnected: Invalid server address: my-private-smp.example.com:99999\n\
            [10:00:06] [Render thread/INFO]: Horizon: disconnected: Connection to my-private-smp.example.com:25565 timed out\n\
            [10:00:07] [Render thread/INFO]: Horizon: older_server ping failed for my-private-smp.example.com: timed out\n\
            [10:00:08] [Render thread/INFO]: Horizon: older_server ping for my-private-smp.example.com returned no valid protocol number\n\
            [10:00:09] [Render thread/INFO]: Reloading resource packs\n";
        let kept = report_log(log, &Scrubber::bare());
        assert!(!kept.contains("example.com"), "{kept}");
        assert!(!kept.contains("CHAT"), "{kept}");
        for line in [
            "Connecting to <server>, 25565",
            "Joining <server> as a 1.20.4 server",
            "could not join server: Unknown host <server>: failed to lookup",
            "reconnecting to <server> in 5 s",
            "disconnected: Invalid server address: <server>",
            "disconnected: Connection to <private>:25565 timed out",
            "older_server ping failed for <server>: timed out",
            "older_server ping for <server> returned no valid protocol number",
            "Reloading resource packs",
        ] {
            assert!(kept.contains(line), "{line} missing from {kept}");
        }
    }

    /// A benchmark report is scrubbed in its strings — keys and values, paths, mail,
    /// addresses, accounts — while its numbers and plain strings stay as written.
    #[test]
    fn a_benchmark_report_is_scrubbed_in_its_strings() {
        let dir = temp_home("benchmark-report");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("report.json");
        std::fs::write(
            &path,
            r#"{"note":"at /home/someuser999/save, mail ana.b@example.org from 192.168.1.20:25565 uuid 069a79f4-44e9-4726-a5be-fca90e38aaf5","seed":"12345","nested":{"k":[1,"vulkan"]},"/home/someuser999":1}"#,
        )
        .unwrap();
        let item = benchmark_report_with(&path, &Scrubber::bare()).unwrap();
        let Payload::Benchmark(report) = item.payload else {
            panic!("a benchmark item");
        };
        assert_eq!(
            report,
            serde_json::json!({
                "note": "at /home/<user>/save, mail <email> from <ip> uuid <uuid>",
                "seed": "12345",
                "nested": {"k": [1, "vulkan"]},
                "/home/<user>": 1,
            })
        );
        std::fs::write(&path, "[1, 2]").unwrap();
        assert!(benchmark_report_with(&path, &Scrubber::bare())
            .unwrap_err()
            .contains("a benchmark report is a JSON object"));
        std::fs::write(&path, "not json").unwrap();
        assert!(benchmark_report_with(&path, &Scrubber::bare())
            .unwrap_err()
            .contains("not a JSON report"));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn every_kind_has_a_switch() {
        assert!(Kind::ALL.iter().all(|&k| !label(k).is_empty()));
    }

    /// The help names what the reports hold beyond the summaries: a perf report's slow
    /// frames by their longest step, and a crash report's stack, thread, version, the
    /// native mod it names, and the full machine record.
    #[test]
    fn the_help_describes_slow_frames_and_the_full_crash_record() {
        let what = |kind: Kind| SWITCHES.iter().find(|s| s.0 == kind).map_or("", |s| s.3);
        let perf = what(Kind::Perf);
        for needle in ["slow frames", "250 ms", "step"] {
            assert!(perf.contains(needle), "{needle:?} missing from: {perf}");
        }
        let crash = what(Kind::Crash);
        for needle in ["version", "stack", "thread", "native mod", "machine record"] {
            assert!(crash.contains(needle), "{needle:?} missing from: {crash}");
        }
        for assurance in ["No log", "no world or server", "no user name in paths"] {
            assert!(
                crash.contains(assurance),
                "{assurance:?} missing from: {crash}"
            );
        }
    }

    /// With sending turned off the server can't be asked, so "Delete my data" keeps the install's
    /// ID, as when the server can't be reached: what was sent under it can still be deleted. Only
    /// a deletion the server answered gives the install a new ID.
    #[test]
    fn deleting_with_sending_off_keeps_the_id_to_ask_again() {
        let home = std::env::temp_dir().join(format!(
            "horizon-launcher-delete-my-data-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&home);
        let mut consent = Consent::load(&home);
        consent.answer(Choices::ALL);
        consent.save(&home).unwrap();
        let id = consent.install_id.clone();
        let off = delete_my_data_in(&home, None, |_, _, _| panic!("the server isn't asked"));
        assert!(off.unwrap_err().contains("HORIZON_TELEMETRY_URL=off"));
        assert_eq!(Consent::load(&home).install_id, id);
        let secret = consent.delete_secret.clone();
        let asked = std::cell::Cell::new(false);
        let said = delete_my_data_in(
            &home,
            Some("https://example.org".into()),
            |_, from, proof| {
                asked.set(from == id && proof == secret && !proof.is_empty());
                Ok(())
            },
        )
        .unwrap();
        assert!(asked.get() && said.contains("deleted everything"), "{said}");
        assert_ne!(Consent::load(&home).install_id, id);
        std::fs::remove_dir_all(&home).unwrap();
    }

    #[test]
    fn a_refused_deletion_keeps_the_id_and_the_waiting_items() {
        let home = std::env::temp_dir().join(format!(
            "horizon-launcher-delete-refused-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&home);
        let mut consent = Consent::load(&home);
        consent.answer(Choices::ALL);
        consent.save(&home).unwrap();
        let id = consent.install_id.clone();
        let item = Item::new(Source::Launcher, "0.1.5", Payload::Crash(Crash::default()));
        assert!(outbox::push(&home, &item).unwrap());
        let refused = delete_my_data_in(&home, Some("https://example.org".into()), |_, _, _| {
            Err(
                "the server refused this deletion (403): no valid delete secret is \
                     registered for this install"
                    .into(),
            )
        })
        .unwrap_err();
        assert!(refused.contains("refused"), "{refused}");
        assert!(
            !refused.contains("could not be reached"),
            "a refusal is not a connection failure: {refused}"
        );
        assert_eq!(Consent::load(&home).install_id, id);
        assert_eq!(outbox::pending(&home).len(), 1, "still waiting to be sent");
        std::fs::remove_dir_all(&home).unwrap();
    }

    #[test]
    fn deleting_a_legacy_install_presents_a_minted_persisted_secret() {
        let home = std::env::temp_dir().join(format!(
            "horizon-launcher-delete-legacy-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&home);
        let mut consent = Consent::load(&home);
        consent.answer(Choices::ALL);
        consent.delete_secret.clear();
        consent.save(&home).unwrap();
        let id = consent.install_id.clone();
        let at_delete = home.clone();
        let presented = std::cell::Cell::new(String::new());
        let persisted = std::cell::Cell::new(false);
        let said = delete_my_data_in(
            &home,
            Some("https://example.org".into()),
            |_, from, proof| {
                persisted.set(Consent::load(&at_delete).delete_secret == proof);
                presented.set(proof.to_owned());
                assert_eq!(from, id);
                Ok(())
            },
        )
        .unwrap();
        assert!(said.contains("deleted everything"), "{said}");
        let presented = presented.take();
        assert!(
            horizon_telemetry::consent::is_delete_secret(&presented),
            "a legacy install mints a real secret: {presented}"
        );
        assert!(persisted.get(), "the presented secret was saved first");
        std::fs::remove_dir_all(&home).unwrap();
    }

    /// A legacy install whose freshly minted secret cannot be saved keeps its ID and
    /// waiting items, and the server is never asked with a secret this machine may not
    /// retain (no upload would ever register its hash).
    #[cfg(unix)]
    #[test]
    fn deleting_a_legacy_install_with_an_unsavable_secret_asks_nothing() {
        use std::os::unix::fs::PermissionsExt;

        let home = std::env::temp_dir().join(format!(
            "horizon-launcher-delete-unsaved-secret-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&home);
        let mut consent = Consent::load(&home);
        consent.answer(Choices::ALL);
        consent.delete_secret.clear();
        consent.save(&home).unwrap();
        let id = consent.install_id.clone();
        let item = Item::new(Source::Launcher, "0.1.5", Payload::Crash(Crash::default()));
        assert!(outbox::push(&home, &item).unwrap());
        let dir = horizon_telemetry::dir(&home);
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o500)).unwrap();
        let asked = std::cell::Cell::new(false);
        let refused = delete_my_data_in(&home, Some("https://example.org".into()), |_, _, _| {
            asked.set(true);
            Ok(())
        })
        .unwrap_err();
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).unwrap();
        assert!(refused.contains("could not be saved"), "{refused}");
        assert!(!asked.get(), "an unsaved secret is never presented");
        assert_eq!(Consent::load(&home).install_id, id);
        assert_eq!(outbox::pending(&home).len(), 1, "still waiting to be sent");
        std::fs::remove_dir_all(&home).unwrap();
    }

    /// An empty main home of its own under the system's temporary folder.
    fn temp_home(name: &str) -> PathBuf {
        let home =
            std::env::temp_dir().join(format!("horizon-launcher-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        home
    }

    fn answer_all(home: &Path) {
        let mut consent = Consent::load(home);
        consent.answer(Choices::ALL);
        consent.save(home).unwrap();
    }

    /// Keeps `item` in the profile at `main/<rel>` (as a game played from there would) and
    /// returns that profile home.
    fn seed_profile(main: &Path, rel: &str, item: &Item) -> PathBuf {
        let profile = main.join(rel);
        answer_all(&profile);
        assert!(outbox::push(&profile, item).unwrap());
        profile
    }

    fn crash() -> Item {
        Item::new(Source::Game, "v1", Payload::Crash(Crash::default()))
    }

    #[test]
    fn reports_waiting_in_profiles_count_as_waiting_and_move_to_the_main_outbox_on_send() {
        let main = temp_home("profile-gather");
        answer_all(&main);
        let port = seed_profile(&main, "ports/small/home", &crash());
        let pack = seed_profile(&main, "horizon-packs/cozy/home", &crash());
        let instance = seed_profile(&main, "instances/quiet", &crash());
        assert_eq!(
            status_in(&main)["waiting"],
            3,
            "all three profiles are waiting"
        );
        gather_profile_outboxes(&main);
        assert!(outbox::pending(&port).is_empty(), "the port copy is gone");
        assert!(outbox::pending(&pack).is_empty(), "the pack copy is gone");
        assert!(
            outbox::pending(&instance).is_empty(),
            "the instance copy is gone"
        );
        assert_eq!(
            outbox::pending(&main).len(),
            3,
            "all three moved to the main outbox"
        );
        assert_eq!(status_in(&main)["waiting"], 3, "still waiting, now in main");
        std::fs::remove_dir_all(&main).unwrap();
    }

    #[test]
    fn a_profile_report_over_the_main_daily_cap_stays_in_its_profile() {
        let main = temp_home("profile-cap");
        answer_all(&main);
        for _ in 0..Kind::Crash.daily_cap() {
            assert!(outbox::push(&main, &crash()).unwrap());
        }
        let port = seed_profile(&main, "ports/small/home", &crash());
        gather_profile_outboxes(&main);
        assert_eq!(
            outbox::pending(&port).len(),
            1,
            "over today's cap, it waits for a later send"
        );
        assert_eq!(
            outbox::pending(&main).len(),
            Kind::Crash.daily_cap() as usize
        );
        std::fs::remove_dir_all(&main).unwrap();
    }

    #[test]
    fn gathering_drops_profile_reports_the_main_answer_refuses() {
        let main = temp_home("profile-refused");
        let mut consent = Consent::load(&main);
        consent.answer(Choices::NONE);
        consent.save(&main).unwrap();
        let port = seed_profile(&main, "ports/small/home", &crash());
        gather_profile_outboxes(&main);
        assert!(outbox::pending(&port).is_empty(), "refused, so dropped");
        assert!(outbox::pending(&main).is_empty(), "and never kept in main");
        std::fs::remove_dir_all(&main).unwrap();
    }

    #[test]
    fn turning_a_kind_off_also_drops_it_from_profile_outboxes() {
        let main = temp_home("profile-answer");
        answer_all(&main);
        let port = seed_profile(&main, "ports/small/home", &crash());
        let bug = Item::new(
            Source::Launcher,
            "0.1.5",
            Payload::Bug(Bug {
                text: "a bug".into(),
                ..Bug::default()
            }),
        );
        assert!(outbox::push(&port, &bug).unwrap());
        answer_in(
            &main,
            Choices {
                crashes: true,
                ..Choices::NONE
            },
        )
        .unwrap();
        let waiting: Vec<Kind> = outbox::pending(&port)
            .iter()
            .map(|(_, i)| i.kind())
            .collect();
        assert_eq!(
            waiting,
            [Kind::Crash],
            "the bug report went, the crash stayed"
        );
        std::fs::remove_dir_all(&main).unwrap();
    }

    #[test]
    fn deleting_my_data_clears_profile_outboxes_only_when_the_deletion_happens() {
        let main = temp_home("profile-delete");
        answer_all(&main);
        assert!(outbox::push(&main, &crash()).unwrap());
        let port = seed_profile(&main, "ports/small/home", &crash());
        let refused = delete_my_data_in(&main, Some("https://example.org".into()), |_, _, _| {
            Err(
                "the server refused this deletion (403): no valid delete secret is registered"
                    .into(),
            )
        })
        .unwrap_err();
        assert!(refused.contains("refused"), "{refused}");
        assert_eq!(
            outbox::pending(&port).len(),
            1,
            "a refused deletion keeps waiting items"
        );
        let said =
            delete_my_data_in(&main, Some("https://example.org".into()), |_, _, _| Ok(())).unwrap();
        assert!(said.contains("deleted everything"), "{said}");
        assert!(
            outbox::pending(&port).is_empty(),
            "the profile copy went too"
        );
        assert!(outbox::pending(&main).is_empty());
        std::fs::remove_dir_all(&main).unwrap();
    }

    #[test]
    fn deleting_with_sending_off_also_clears_profile_outboxes() {
        let main = temp_home("profile-delete-off");
        answer_all(&main);
        let port = seed_profile(&main, "ports/small/home", &crash());
        let off =
            delete_my_data_in(&main, None, |_, _, _| panic!("the server isn't asked")).unwrap_err();
        assert!(off.contains("HORIZON_TELEMETRY_URL=off"), "{off}");
        assert!(
            outbox::pending(&port).is_empty(),
            "nothing is left waiting anywhere"
        );
        std::fs::remove_dir_all(&main).unwrap();
    }

    /// A profile whose `telemetry` folder, or the `outbox` in it, is a link is skipped
    /// entirely: following it could count, gather or delete files outside the profile.
    #[cfg(unix)]
    #[test]
    fn profiles_with_linked_telemetry_folders_are_skipped_and_their_targets_untouched() {
        use std::os::unix::fs::symlink;

        let main = temp_home("profile-linked");
        answer_all(&main);
        let outside = temp_home("profile-linked-outside");
        // Two outside outboxes, each holding one waiting item and one other file.
        let mut targets = Vec::new();
        for name in ["linked-telemetry", "linked-outbox"] {
            let outbox = outside.join(name).join("outbox");
            std::fs::create_dir_all(&outbox).unwrap();
            std::fs::write(
                outbox.join("000001-crash-x.json"),
                serde_json::to_vec(&crash()).unwrap(),
            )
            .unwrap();
            std::fs::write(outbox.join("keep.txt"), b"keep").unwrap();
            targets.push(outbox);
        }
        // ports/<slug>/home with its whole telemetry folder linked outside.
        let linked_telemetry = main.join("ports/linked-telemetry/home");
        std::fs::create_dir_all(&linked_telemetry).unwrap();
        symlink(
            outside.join("linked-telemetry"),
            linked_telemetry.join("telemetry"),
        )
        .unwrap();
        // ports/<slug>/home with only its outbox linked outside.
        let linked_outbox = main.join("ports/linked-outbox/home");
        std::fs::create_dir_all(linked_outbox.join("telemetry")).unwrap();
        symlink(
            outside.join("linked-outbox/outbox"),
            linked_outbox.join("telemetry/outbox"),
        )
        .unwrap();

        assert_eq!(waiting_in(&main), 0, "linked profiles are not counted");
        gather_profile_outboxes(&main);
        assert!(outbox::pending(&main).is_empty(), "nothing was gathered");
        let said =
            delete_my_data_in(&main, Some("https://example.org".into()), |_, _, _| Ok(())).unwrap();
        assert!(said.contains("deleted everything"), "{said}");
        for outbox in &targets {
            assert!(
                outbox.join("000001-crash-x.json").is_file(),
                "the outside item is untouched: {}",
                outbox.display()
            );
            assert_eq!(
                std::fs::read(outbox.join("keep.txt")).unwrap(),
                b"keep",
                "nothing outside the profile was deleted"
            );
        }
        std::fs::remove_dir_all(&main).unwrap();
        std::fs::remove_dir_all(&outside).unwrap();
    }
}

//! Which release a server speaks, found without holding up the join: a recent
//! status ping's answer (the server list's) is reused, and otherwise the ping
//! runs beside the login connection. The last answer is also kept between
//! launches, as a guess the join uses at once while the ping refreshes it.

use super::{
    older_server, older_servers_enabled, pinged_version, pinned_older_server, status_exchange,
};
use horizon_protocol::adapter::ServerVersion;
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{LazyLock, Mutex, mpsc},
    time::{Duration, Instant},
};

/// How long a status answer is trusted. A wrong one costs a second attempt ([`changed`]).
const REMEMBERED_FOR: Duration = Duration::from_secs(10 * 60);
const PING_TIMEOUT: Duration = Duration::from_secs(5);
/// How long the join waits for the ping once the login socket is open.
const GRACE: Duration = Duration::from_secs(2);

/// The older release each address named (`None`: the current one, or an unknown one), and when.
static SEEN: LazyLock<Mutex<HashMap<String, (Option<ServerVersion>, Instant)>>> =
    LazyLock::new(Default::default);

/// How many addresses are kept between launches.
const KEPT: usize = 64;
/// A longer address is not kept, so the file stays small.
const KEPT_ADDRESS: usize = 512;

/// A longer login key is not kept either; an RSA key of 4096 bits is 550 bytes.
const KEPT_KEY: usize = 1024;

/// What is kept of a server between launches: a `protocol address` line, or `protocol:key address`
/// with the key in hex. A protocol, not "current", so an update of Horizon reads it for what it was.
struct KeptServer {
    address: String,
    protocol: i32,
    /// The public key of its last login, for [`super::early_join`]; empty when there is none.
    key: Vec<u8>,
}

impl KeptServer {
    fn parse(line: &str) -> Option<Self> {
        let (release, address) = line.split_once(' ')?;
        let (protocol, key) = release.split_once(':').unwrap_or((release, ""));
        Some(Self {
            address: address.to_owned(),
            protocol: protocol.parse().ok()?,
            key: from_hex(key).unwrap_or_default(),
        })
    }

    fn line(&self) -> String {
        let Self {
            address,
            protocol,
            key,
        } = self;
        if key.is_empty() {
            return format!("{protocol} {address}\n");
        }
        let key: String = key.iter().map(|b| format!("{b:02x}")).collect();
        format!("{protocol}:{key} {address}\n")
    }
}

fn from_hex(text: &str) -> Option<Vec<u8>> {
    let digits: Option<Vec<u8>> = text
        .chars()
        .map(|c| c.to_digit(16).map(|d| d as u8))
        .collect();
    let (pairs, []) = digits.as_deref()?.as_chunks() else {
        return None;
    };
    Some(pairs.iter().map(|[high, low]| high << 4 | low).collect())
}

/// The servers kept between launches, the oldest first.
struct Kept {
    file: PathBuf,
    releases: Vec<KeptServer>,
}

/// `None` until [`keep_releases_in`]: nothing is read or written.
static ON_DISK: Mutex<Option<Kept>> = Mutex::new(None);

impl Kept {
    /// A missing or unreadable file, and any line that says nothing, is no memory.
    fn load(file: PathBuf) -> Self {
        let text = std::fs::read_to_string(&file).unwrap_or_default();
        let mut releases: Vec<_> = text.lines().filter_map(KeptServer::parse).collect();
        releases.drain(..releases.len().saturating_sub(KEPT));
        Self { file, releases }
    }

    /// Keep or forget `address`'s protocol; whether that changed anything. Another release means
    /// the server restarted, and so has another key.
    fn set(&mut self, address: &str, protocol: Option<i32>) -> bool {
        let protocol =
            protocol.filter(|_| address.len() <= KEPT_ADDRESS && !address.contains(['\n', '\r']));
        let at = self.releases.iter().position(|s| s.address == address);
        let unchanged = match (at, protocol) {
            (Some(at), Some(p)) => at + 1 == self.releases.len() && self.releases[at].protocol == p,
            (at, protocol) => at.is_none() && protocol.is_none(),
        };
        if unchanged {
            return false;
        }
        let before = at.map(|at| self.releases.remove(at));
        if let Some(protocol) = protocol {
            self.releases.push(KeptServer {
                address: address.to_owned(),
                protocol,
                key: before
                    .filter(|s| s.protocol == protocol)
                    .map_or_else(Vec::new, |s| s.key),
            });
            self.releases
                .drain(..self.releases.len().saturating_sub(KEPT));
        }
        true
    }
}

/// Keep the releases servers name in `home`'s cache folder, and read those kept before.
pub(super) fn keep_releases_in(home: &Path) {
    let kept = Kept::load(home.join("cache").join("server-releases.txt"));
    *ON_DISK.lock().unwrap() = Some(kept);
}

/// The release kept for `address` (`Some(None)`: the current one).
fn kept(address: &str) -> Option<Option<ServerVersion>> {
    let on_disk = ON_DISK.lock().unwrap();
    let servers = &on_disk.as_ref()?.releases;
    let protocol = servers.iter().find(|s| s.address == address)?.protocol;
    let version = ServerVersion::from_protocol(protocol)?;
    Some((version != ServerVersion::Current).then_some(version))
}

fn keep(address: &str, protocol: Option<i32>) {
    let changed = ON_DISK
        .lock()
        .unwrap()
        .as_mut()
        .is_some_and(|kept| kept.set(address, protocol));
    save_soon(changed);
}

/// Take the public key `address` showed at its last login, for one early join: a login that shows it
/// again keeps it again. So a server that is down, or no longer asks for a session, costs one join in
/// vain, not one each time.
pub(super) fn take_key(address: &str) -> Option<Vec<u8>> {
    let key = {
        let mut on_disk = ON_DISK.lock().unwrap();
        let mut servers = on_disk.iter_mut().flat_map(|kept| &mut kept.releases);
        std::mem::take(&mut servers.find(|s| s.address == address)?.key)
    };
    save_soon(!key.is_empty());
    (!key.is_empty()).then_some(key)
}

/// Keep the public key `address` showed, beside its release: a server without one kept has no
/// early join.
pub(super) fn keep_key(address: &str, key: &[u8]) {
    let mut on_disk = ON_DISK.lock().unwrap();
    let mut servers = on_disk.iter_mut().flat_map(|kept| &mut kept.releases);
    let server = servers.find(|s| s.address == address && s.key != key && key.len() <= KEPT_KEY);
    let changed = server.is_some();
    if let Some(server) = server {
        server.key = key.to_vec();
    }
    drop(on_disk);
    save_soon(changed);
}

fn save_soon(changed: bool) {
    if changed {
        // Off the join's path. A thread that cannot start leaves the file as it was.
        let _ = std::thread::Builder::new()
            .name("horizon-version-save".into())
            .spawn(save);
    }
}

/// Write what is kept now, one writer at a time: the last to run writes the newest.
fn save() {
    static WRITING: Mutex<()> = Mutex::new(());
    let _writing = WRITING.lock().unwrap();
    let Some((file, text)) = ON_DISK.lock().unwrap().as_ref().map(|kept| {
        let text: String = kept.releases.iter().map(KeptServer::line).collect();
        (kept.file.clone(), text)
    }) else {
        return;
    };
    // Unwritable: the same as no memory next launch.
    if let Some(dir) = file.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let _ = horizon_core::settings_file::write_atomic(&file, &text);
}

/// Keep the release `address`'s status answer names; an answer without a protocol forgets it.
/// `keep_on_disk` is false for a LAN game, whose port changes every time it is opened.
pub(super) fn remember(address: &str, status: &serde_json::Value, keep_on_disk: bool) {
    if keep_on_disk {
        keep(address, release_of(status).map(ServerVersion::protocol));
    }
    let mut seen = SEEN.lock().unwrap();
    if protocol_of(status).is_some() {
        let version = release_of(status).filter(|v| *v != ServerVersion::Current);
        seen.insert(address.to_owned(), (version, Instant::now()));
    } else {
        seen.remove(address);
    }
}

/// The release a recent answer named (`Some(None)`: the current one, or an unknown one).
fn remembered(address: &str) -> Option<Option<ServerVersion>> {
    SEEN.lock()
        .unwrap()
        .get(address)
        .filter(|(_, at)| at.elapsed() < REMEMBERED_FOR)
        .map(|(version, _)| *version)
}

fn protocol_of(status: &serde_json::Value) -> Option<i32> {
    status["version"]["protocol"]
        .as_i64()
        .and_then(|p| i32::try_from(p).ok())
}

/// The release a status answer names; `None` for one Horizon doesn't know.
fn release_of(status: &serde_json::Value) -> Option<ServerVersion> {
    pinged_version(protocol_of(status)?, status["version"]["name"].as_str())
}

/// The older release `address` speaks, by a status request (the ping and pong the server list
/// times are not needed here); `None` for the pinned release, an unknown one or no answer.
pub(super) fn ask(address: &str, keep_on_disk: bool) -> Option<ServerVersion> {
    let status = match status_exchange(address, PING_TIMEOUT) {
        Ok((_, status)) => status,
        Err(e) => {
            log::warn!("older_server ping failed for {address}: {e}");
            return None;
        }
    };
    // Read here, not from the cache: another answer may replace it meanwhile.
    let version = release_of(&status);
    remember(address, &status, keep_on_disk);
    if version.is_none() {
        log::warn!(
            "older_server ping for {address} returned no known protocol: {}",
            status["version"]["protocol"]
        );
    }
    version.filter(|v| *v != ServerVersion::Current)
}

pub(super) enum Lookup {
    /// Pinned, or the feature is off.
    Settled(Option<ServerVersion>),
    Remembered(Option<ServerVersion>),
    /// The answer, and whether the server gave one.
    Pinging(mpsc::Receiver<(Option<ServerVersion>, bool)>),
}

impl Lookup {
    /// Start finding `address`'s release; call before connecting the login socket.
    pub(super) fn start(address: &str, keep_on_disk: bool) -> Self {
        // Behind a proxy (Velocity) the ping reports the client's own protocol: the user can pin
        // the server's.
        let pin = std::env::var("HORIZON_SERVER_PROTOCOL").ok();
        if !older_servers_enabled() || pinned_older_server(pin.as_deref()).is_some() {
            return Self::Settled(older_server(address, keep_on_disk));
        }
        if let Some(version) = remembered(address) {
            return Self::Remembered(version);
        }
        if keep_on_disk && let Some(version) = kept(address) {
            // The join goes on with the guess; this answer is for the next one.
            let address = address.to_owned();
            let _ = std::thread::Builder::new()
                .name("horizon-version-ping".into())
                .spawn(move || older_server(&address, true));
            return Self::Remembered(version);
        }
        let (send, recv) = mpsc::channel();
        let address = address.to_owned();
        // A thread that cannot start drops `send`: the same as a failed ping.
        let _ = std::thread::Builder::new()
            .name("horizon-version-ping".into())
            .spawn(move || {
                let version = older_server(&address, keep_on_disk);
                let _ = send.send((version, remembered(&address).is_some()));
            });
        Self::Pinging(recv)
    }

    /// The release to join as, and whether that is a guess worth checking if the login fails.
    pub(super) fn finish(self) -> (Option<ServerVersion>, bool) {
        match self {
            Self::Settled(version) => (version, false),
            Self::Remembered(version) => (version, true),
            Self::Pinging(recv) => match recv.recv_timeout(GRACE) {
                Ok((version, answered)) => (version, !answered),
                Err(_) => (None, true),
            },
        }
    }
}

/// A login that used the guess `used` failed: ask the server again. The release to try once
/// more, when that is another one. A server that doesn't answer is tried as the current release,
/// as one that was never pinged is.
pub(super) fn changed(
    address: &str,
    used: Option<ServerVersion>,
    keep_on_disk: bool,
) -> Option<Option<ServerVersion>> {
    SEEN.lock().unwrap().remove(address);
    if keep_on_disk {
        keep(address, None);
    }
    let version = older_server(address, keep_on_disk);
    (version != used).then_some(version)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::net::ping;
    use horizon_protocol::{PROTOCOL_VERSION, connection::Connection, packets::status};

    /// horizon-server's older proxies answer for a restarting game in the asking client's protocol.
    #[test]
    fn a_restarting_older_server_is_remembered_as_its_own_release() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap().to_string();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let mut c = Connection::from_stream(stream.unwrap()).unwrap();
                c.recv().unwrap(); // the intention
                c.recv().unwrap(); // the status request
                let json =
                    format!(r#"{{"version":{{"name":"26.3","protocol":{PROTOCOL_VERSION}}}}}"#);
                c.send(
                    &status::Clientbound::StatusResponse(status::StatusResponse { json }).encode(),
                )
                .unwrap();
                if c.recv().is_ok() {
                    let _ = c.send(
                        &status::Clientbound::PongResponse(status::Ping { time: 1 }).encode(),
                    );
                }
            }
        });
        // Asked by the join.
        assert_eq!(ask(&address, true), Some(ServerVersion::V26_3));
        assert_eq!(remembered(&address), Some(Some(ServerVersion::V26_3)));
        SEEN.lock().unwrap().remove(&address);
        // Pinged by the server list.
        ping(&address, Duration::from_secs(5)).unwrap();
        assert_eq!(remembered(&address), Some(Some(ServerVersion::V26_3)));
    }

    #[test]
    fn a_remembered_answer_is_reused_until_it_is_disproved() {
        remember(
            "remembered.invalid",
            &serde_json::json!({"version": {"protocol": PROTOCOL_VERSION}}),
            true,
        );
        assert_eq!(remembered("remembered.invalid"), Some(None));
        // The address no longer resolves, so there is nothing new to try.
        assert_eq!(changed("remembered.invalid", None, true), None);
        assert_eq!(remembered("remembered.invalid"), None);
    }

    #[test]
    fn a_release_kept_from_an_earlier_launch_is_used_without_waiting() {
        // Takes connections and never answers them.
        let silent = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = silent.local_addr().unwrap().to_string();
        let home = std::env::temp_dir().join(format!("hz-kept-release-{}", std::process::id()));
        let file = home.join("cache").join("server-releases.txt");
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();

        std::fs::write(&file, b"\xff\xfe not a release\n777").unwrap();
        keep_releases_in(&home);
        assert!(matches!(Lookup::start(&address, true), Lookup::Pinging(_)));

        let status = serde_json::json!({"version": {"protocol": 777, "name": "26.3"}});
        remember(&address, &status, true);
        keep_key(&address, &[0x30, 0x0f]);
        save();
        // The next launch.
        SEEN.lock().unwrap().remove(&address);
        keep_releases_in(&home);
        let lookup = Lookup::start(&address, true);
        assert_eq!(lookup.finish(), (Some(ServerVersion::V26_3), true));
        // The same release again keeps the key, for one early join.
        remember(&address, &status, true);
        assert_eq!(take_key(&address), Some(vec![0x30, 0x0f]));
        assert_eq!(take_key(&address), None);
        // An updated server has made another.
        keep_key(&address, &[0x30, 0x0f]);
        let updated = serde_json::json!({"version": {"protocol": PROTOCOL_VERSION}});
        remember(&address, &updated, true);
        assert_eq!(take_key(&address), None);
        remember(&address, &status, true);
        SEEN.lock().unwrap().remove(&address);
        // A LAN game's join reads and keeps nothing.
        assert!(matches!(Lookup::start(&address, false), Lookup::Pinging(_)));

        *ON_DISK.lock().unwrap() = None;
        let _ = std::fs::remove_dir_all(home);
    }
}

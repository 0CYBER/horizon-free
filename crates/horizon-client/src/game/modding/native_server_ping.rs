//! `ping_server` and `server_ping`: a client mod's status ping (`ServerStatusPinger`), of the
//! player's saved servers and the one they are on.
use super::{Game, server_packs::saves};
use horizon_client::{component, multiplayer, net, text::Text as EngineText};
use horizon_protocol::servers::{self, ServerEntry};
use mod_api::{
    MAX_SERVER_PINGS, SERVER_PING_SECONDS, ServerPing, ServerPingFailure, ServerPingRefusal,
    ServerPlayerCount, ServerStatus, Text,
};
use std::{
    collections::HashMap,
    sync::{Arc, LazyLock, Mutex, MutexGuard},
    time::{Duration, Instant},
};

/// How long a server has to answer, as the Multiplayer screen gives it.
const TIMEOUT: Duration = Duration::from_secs(5);

/// The game's one set of pings, all mods and worlds together. It holds at most the servers of the
/// player's list and those they joined.
static PINGS: LazyLock<Arc<ServerPings>> = LazyLock::new(Default::default);

/// How long a ping may take at all: a name lookup and both kinds of ping. After it the ping has
/// failed, whatever its thread still waits for.
const LONGEST: Duration = Duration::from_secs(60);
/// How long the player's list is taken as read, so that a mod's guesses don't read the file each.
const LIST_KEPT: Duration = Duration::from_secs(1);

#[derive(Default)]
struct ServerPings(Mutex<Pings>);

#[derive(Default)]
struct Pings {
    /// The last ping of each address, and when it was sent.
    sent: HashMap<String, (Instant, ServerPing)>,
    /// The addresses of the player's list, and when they were read.
    list: Option<(Instant, Vec<String>)>,
    /// How many ping threads run, those of failed pings included: a name lookup has no time limit
    /// of its own.
    threads: usize,
}

impl Pings {
    fn running(&self, address: &str, now: Instant) -> bool {
        self.sent.get(address).is_some_and(|ping| waits(ping, now))
    }

    /// The thread that asked `address` at `asked` is done. Its answer counts unless a later ping
    /// took its place or it came after [`LONGEST`], when the ping had failed.
    fn end(&mut self, address: &str, asked: Instant, now: Instant, answer: ServerPing) {
        self.threads -= 1;
        if let Some(ping) = self.sent.get_mut(address)
            && ping.0 == asked
            && waits(ping, now)
        {
            ping.1 = answer;
        }
    }

    fn lists(&mut self, address: &str, now: Instant, read: impl FnOnce() -> Vec<String>) -> bool {
        if (self.list.as_ref()).is_none_or(|(at, _)| now.duration_since(*at) >= LIST_KEPT) {
            self.list = Some((now, read()));
        }
        (self.list.iter()).any(|(_, list)| list.iter().any(|kept| kept == address))
    }
}

fn waits((sent, ping): &(Instant, ServerPing), now: Instant) -> bool {
    *ping == ServerPing::Pinging && now.duration_since(*sent) < LONGEST
}

impl ServerPings {
    fn lock(&self) -> MutexGuard<'_, Pings> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Pings `address` on a thread of its own if the limits let it and it is the server the player
    /// `joined` or one of their `list`.
    fn start(
        self: &Arc<Self>,
        address: &str,
        now: Instant,
        joined: bool,
        list: impl FnOnce() -> Vec<String>,
    ) -> Result<(), ServerPingRefusal> {
        let mut pings = self.lock();
        let soon = Duration::from_secs(SERVER_PING_SECONDS);
        if pings.running(address, now)
            || (pings.sent.get(address)).is_some_and(|(sent, _)| now.duration_since(*sent) < soon)
        {
            return Err(ServerPingRefusal::TooSoon);
        }
        if pings.threads >= MAX_SERVER_PINGS {
            return Err(ServerPingRefusal::TooMany);
        }
        let listed = pings.lists(address, now, list);
        if !listed && !joined {
            return Err(ServerPingRefusal::NotListed);
        }
        let (all, server) = (self.clone(), address.to_owned());
        std::thread::Builder::new()
            .name("horizon-mod-ping".into())
            .spawn(move || {
                // Kept even if an answer panics the reader: a ping always ends.
                let answer = std::panic::catch_unwind(|| ask(&server, listed))
                    .unwrap_or(ServerPing::Failed(ServerPingFailure::NoAnswer));
                all.lock().end(&server, now, Instant::now(), answer);
            })
            .map_err(|_| ServerPingRefusal::Unavailable)?;
        pings.threads += 1;
        (pings.sent).insert(address.to_owned(), (now, ServerPing::Pinging));
        Ok(())
    }

    fn read(&self, address: &str, now: Instant) -> Option<ServerPing> {
        let pings = self.lock();
        let (_, ping) = pings.sent.get(address)?;
        Some(
            if *ping == ServerPing::Pinging && !pings.running(address, now) {
                ServerPing::Failed(ServerPingFailure::NoAnswer)
            } else {
                ping.clone()
            },
        )
    }
}

/// The server's status, else its legacy one (`ClientStatusPacketListener.onDisconnect`). Only a
/// `listed` server's version is kept on disk: another's address, a LAN game's say, is not written.
fn ask(address: &str, listed: bool) -> ServerPing {
    if servers::parse_address_with_query(address).is_none() {
        return ServerPing::Failed(ServerPingFailure::UnknownHost);
    }
    match net::ping_status(address, TIMEOUT, listed) {
        Ok((json, pong)) => ServerPing::Answered(status(&json, pong.ok())),
        Err(e) if e.is_unknown_host() => ServerPing::Failed(ServerPingFailure::UnknownHost),
        Err(_) => match net::ping_legacy(address, TIMEOUT) {
            Ok(old) => ServerPing::Answered(ServerStatus::new(
                api_text(&EngineText::literal(old.motd)),
                Some(ServerPlayerCount::new(old.players, old.max_players)),
                old.version,
                old.protocol,
                None,
            )),
            Err(_) => ServerPing::Failed(ServerPingFailure::NoAnswer),
        },
    }
}

fn status(json: &serde_json::Value, ms: Option<u128>) -> ServerStatus {
    let number = |value: &serde_json::Value| {
        value.as_i64().map_or(0, |n| {
            n.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32
        })
    };
    let players = &json["players"];
    let description = component::to_text(&json["description"], &mut |s| EngineText::literal(s));
    ServerStatus::new(
        api_text(&description),
        (players.is_object())
            .then(|| ServerPlayerCount::new(number(&players["online"]), number(&players["max"]))),
        json["version"]["name"].as_str().unwrap_or_default(),
        number(&json["version"]["protocol"]),
        ms.map(|ms| u32::try_from(ms).unwrap_or(u32::MAX)),
    )
}

/// A description too long or deep for a mod's text comes as its plain words.
fn api_text(text: &EngineText) -> Text {
    use crate::game::api_values::TryIntoApi;
    text.try_into_api()
        .unwrap_or_else(|_| Text::literal(text.plain().chars().take(1024).collect::<String>()))
}

/// The shown entries: the hidden ones are Direct Connection's, not a list the player keeps.
fn listed((shown, _): (Vec<ServerEntry>, Vec<ServerEntry>)) -> Vec<String> {
    shown.into_iter().map(|s| s.ip).collect()
}

impl Game<'_> {
    pub(super) fn ping_server(&mut self, address: &str) -> Result<(), ServerPingRefusal> {
        if horizon_client::desktop::agent_session() {
            return Err(ServerPingRefusal::Unavailable);
        }
        let joined = self.joined_server_is(address);
        PINGS.start(address, Instant::now(), joined, || {
            listed(servers::load_all(&multiplayer::servers_file(&saves())))
        })
    }

    pub(super) fn server_ping(&self, address: &str) -> Option<ServerPing> {
        PINGS.read(address, Instant::now())
    }

    /// Whether the player is on the server at `address`, which a mod has from
    /// `ClientSession::client_server`. A friend's world shows no address to ping.
    fn joined_server_is(&self, address: &str) -> bool {
        self.native_client_server()
            .is_some_and(|s| !s.integrated_local && s.address.as_deref() == Some(address))
            && (self.remote.as_ref()).is_some_and(|r| r.session.address == address)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use horizon_protocol::{connection::Connection, packets::status as packets};
    use std::net::TcpListener;

    /// A server that answers one ping with `json`.
    fn server(json: &'static str) -> (String, std::thread::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap().to_string();
        let thread = std::thread::spawn(move || {
            let mut c = Connection::from_stream(listener.accept().unwrap().0).unwrap();
            c.recv().unwrap(); // Intention.
            c.recv().unwrap(); // StatusRequest.
            let json = json.to_owned();
            c.send(
                &packets::Clientbound::StatusResponse(packets::StatusResponse { json }).encode(),
            )
            .unwrap();
            c.recv().unwrap(); // PingRequest.
            c.send(&packets::Clientbound::PongResponse(packets::Ping { time: 1 }).encode())
                .unwrap();
        });
        (address, thread)
    }

    fn answer(pings: &ServerPings, address: &str) -> ServerPing {
        let end = Instant::now() + Duration::from_secs(20);
        loop {
            match pings.read(address, Instant::now()).unwrap() {
                ServerPing::Pinging if Instant::now() < end => {
                    std::thread::sleep(Duration::from_millis(5));
                }
                ping => return ping,
            }
        }
    }

    #[test]
    fn a_listed_server_is_asked_once_and_its_status_read() {
        let pings = Arc::<ServerPings>::default();
        let (address, thread) = server(
            r#"{"description":{"text":"Hello"},"players":{"online":3,"max":20},"version":{"name":"Paper 26.4.1","protocol":775}}"#,
        );
        let now = Instant::now();
        assert_eq!(pings.read(&address, now), None);
        assert_eq!(
            pings.start(&address, now, false, Vec::new),
            Err(ServerPingRefusal::NotListed)
        );
        assert_eq!(pings.read(&address, now), None);
        // The list stands a moment without another look at the file, for any address.
        assert_eq!(
            pings.start(&address, now, false, || unreachable!()),
            Err(ServerPingRefusal::NotListed)
        );
        assert_eq!(
            pings.start("another", now, false, || unreachable!()),
            Err(ServerPingRefusal::NotListed)
        );
        let list = || vec![address.clone()];
        let now = now + LIST_KEPT;
        assert_eq!(pings.start(&address, now, false, list), Ok(()));
        assert_eq!(
            pings.start(&address, now, false, list),
            Err(ServerPingRefusal::TooSoon)
        );
        let ServerPing::Answered(status) = answer(&pings, &address) else {
            panic!("the server answered");
        };
        thread.join().unwrap();
        let count = Some(ServerPlayerCount::new(3, 20));
        let expected = ServerStatus::new(
            Text::literal("Hello"),
            count,
            "Paper 26.4.1",
            775,
            status.ping_ms,
        );
        assert_eq!(status, expected);
        assert!(status.ping_ms.is_some());
        let soon = now + Duration::from_secs(SERVER_PING_SECONDS);
        assert_eq!(
            pings.start(&address, soon - Duration::from_millis(1), false, list),
            Err(ServerPingRefusal::TooSoon)
        );
        // Nobody listens there any more; the old answer goes with the new question.
        assert_eq!(pings.start(&address, soon, false, list), Ok(()));
        assert_eq!(
            answer(&pings, &address),
            ServerPing::Failed(ServerPingFailure::NoAnswer)
        );
    }

    /// Vanilla shows a status whose ping got no pong.
    #[test]
    fn a_server_that_closes_after_its_status_still_answered() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap().to_string();
        let thread = std::thread::spawn(move || {
            let mut c = Connection::from_stream(listener.accept().unwrap().0).unwrap();
            c.recv().unwrap();
            c.recv().unwrap();
            let json = r#"{"description":"Up"}"#.to_owned();
            c.send(
                &packets::Clientbound::StatusResponse(packets::StatusResponse { json }).encode(),
            )
            .unwrap();
        });
        let expected = ServerStatus::new(Text::literal("Up"), None, "", 0, None);
        assert_eq!(ask(&address, false), ServerPing::Answered(expected));
        thread.join().unwrap();
    }

    /// A server older than the status handshake closes on it and answers the legacy ping; one that
    /// then sends its answer a byte at a time is not waited for past the timeout.
    #[test]
    #[ignore = "daily"]
    fn an_old_server_answers_the_legacy_ping_within_its_time() {
        use std::io::{Read, Write};
        let old = |slow: bool| {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let address = listener.local_addr().unwrap().to_string();
            let thread = std::thread::spawn(move || {
                drop(listener.accept().unwrap());
                let (mut stream, _) = listener.accept().unwrap();
                let _ = stream.read(&mut [0; 512]).unwrap();
                let units: Vec<u16> = "\u{a7}1\u{0}61\u{0}1.5.2\u{0}Old\u{0}2\u{0}10"
                    .encode_utf16()
                    .collect();
                let mut reply = vec![255];
                reply.extend((units.len() as u16).to_be_bytes());
                reply.extend(units.iter().flat_map(|unit| unit.to_be_bytes()));
                if !slow {
                    return stream.write_all(&reply).unwrap();
                }
                for byte in reply {
                    if stream.write_all(&[byte]).is_err() {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(500));
                }
            });
            (address, thread)
        };
        let (address, thread) = old(false);
        let count = Some(ServerPlayerCount::new(2, 10));
        let expected = ServerStatus::new(Text::literal("Old"), count, "1.5.2", 61, None);
        assert_eq!(ask(&address, false), ServerPing::Answered(expected));
        thread.join().unwrap();
        let (address, thread) = old(true);
        let start = Instant::now();
        let none = ServerPing::Failed(ServerPingFailure::NoAnswer);
        assert_eq!(ask(&address, false), none);
        assert!(start.elapsed() < TIMEOUT * 2, "{:?}", start.elapsed());
        thread.join().unwrap();
    }

    #[test]
    #[ignore = "daily"]
    fn only_the_players_list_and_the_joined_server_can_be_pinged() {
        let entry = |ip: &str| ServerEntry::new("", ip);
        let list = (vec![entry("mine.example")], vec![entry("direct.example")]);
        assert_eq!(listed(list), ["mine.example"]);
        crate::game::native_entity_refs::tests::with_client_game(|game| {
            assert!(!game.joined_server_is("play.example"));
            let _server = crate::game::native_client_session::tests::logged_client(game);
            assert!(!game.joined_server_is("local"));
            let join = |game: &mut Game<'_>, address: &str| {
                let remote = game.remote.as_mut().unwrap();
                remote.logged_in = true;
                remote.session.address = address.into();
            };
            join(game, "play.example");
            assert!(game.joined_server_is("play.example"));
            assert!(!game.joined_server_is("other.example"));
            // A friend's world is shown without its invite, and neither can be pinged.
            let friend = format!("{}7-secret", net::FRIEND);
            join(game, &friend);
            assert!(!game.joined_server_is(&friend));
            assert!(!game.joined_server_is(&net::shown_address(&friend)));
        });
    }

    #[test]
    fn running_pings_are_limited_and_a_bare_status_is_read() {
        let pings = Arc::<ServerPings>::default();
        let now = Instant::now();
        for i in 0..MAX_SERVER_PINGS {
            pings
                .lock()
                .sent
                .insert(format!("s{i}"), (now, ServerPing::Pinging));
        }
        pings.lock().threads = MAX_SERVER_PINGS;
        let later = now + Duration::from_secs(30);
        assert_eq!(
            pings.start("s0", later, true, Vec::new),
            Err(ServerPingRefusal::TooSoon)
        );
        assert_eq!(
            pings.start("one-more", later, true, Vec::new),
            Err(ServerPingRefusal::TooMany)
        );
        // One whose thread never came back is over, but its thread still counts.
        let failed = Some(ServerPing::Failed(ServerPingFailure::NoAnswer));
        let over = now + LONGEST;
        assert_eq!(pings.read("s0", over), failed);
        assert_eq!(
            pings.start("not-an-address:x", over, true, Vec::new),
            Err(ServerPingRefusal::TooMany)
        );
        // When it does come back its answer is too late, and its place is free. One in time counts.
        let unknown = ServerPing::Failed(ServerPingFailure::UnknownHost);
        pings.lock().end("s0", now, over, unknown.clone());
        assert_eq!(pings.read("s0", over), failed);
        pings.lock().end("s1", now, later, unknown.clone());
        assert_eq!(pings.read("s1", later), Some(unknown));
        assert_eq!(
            pings.start("not-an-address:x", over, true, Vec::new),
            Ok(())
        );
        assert_eq!(
            answer(&pings, "not-an-address:x"),
            ServerPing::Failed(ServerPingFailure::UnknownHost)
        );
        let bare = status(&serde_json::json!({"description": "Hi"}), Some(7));
        let expected = ServerStatus::new(Text::literal("Hi"), None, "", 0, Some(7));
        assert_eq!(bare, expected);
        let far = status(
            &serde_json::json!({"players": {"online": 1e30, "max": i64::MAX}}),
            Some(7),
        );
        assert_eq!(far.players, Some(ServerPlayerCount::new(0, i32::MAX)));
    }
}

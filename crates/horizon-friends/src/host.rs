//! The host's end. It listens on its direct port, works out how it can be
//! reached (interfaces, a router mapping, STUN) and puts that with a fresh
//! secret into the invite code: guests with the code dial it directly, no
//! server involved. When a relay is configured (the player's own, or any
//! they trust), it also registers there for a short code and serves relayed
//! sessions (with their own direct race, then the relay as fallback).
//! Every session ends at the integrated server's port. Everything runs on
//! its own threads; the game polls [`Host::poll`] and [`Host::state`].
use crate::{
    Code, PathMode,
    crypto::{self, Role},
    direct,
    invite::{Invite, RelayRef, java_key},
    reach::{self, Reach, Verdict},
    resolve_relay, session,
    wire::{self, FromRelay, ToRelay},
};
use std::{
    collections::HashMap,
    io::{self, BufReader, Read, Write},
    net::{IpAddr, Ipv4Addr, Ipv6Addr, Shutdown, SocketAddr, TcpListener, TcpStream},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering},
        mpsc::{Receiver, Sender, channel},
    },
    thread::JoinHandle,
    time::{Duration, Instant},
};

/// Wrong short codes tried at the relay before the host retires it.
pub const MAX_WRONG: u32 = 5;
/// Wrong short codes over one sharing session before the host leaves the
/// relay for good (a guest whose full code carries a reachable direct
/// endpoint can still join directly; a relay-only invite carries none).
/// Each short code has a fresh 20-bit secret, so this caps a relay's
/// chance of guessing one at 50 / 2^20 per session.
///
/// The residual griefing: whoever knows the current short code can force
/// the host to retire it after 5 wrong secrets (friends must be told the
/// new code), and to leave the relay after 50 over the session, by spending
/// the guess budget with wrong secrets of their own. That is accepted,
/// because the alternative -- keeping one code and secret valid through
/// unlimited wrong guesses -- would let the same peer keep guessing online
/// until the 20-bit secret falls (about 2^20 tries), where retirement
/// bounds the session at 50 tries and the growing [`retire_delay`] between
/// codes bounds their rate. The full invite code, whose secret is not
/// 20 bits, keeps working directly throughout where it carries a reachable
/// direct endpoint: after the relay stops, the published invite names no
/// relay either, so it offers no relay fallback then.
pub const MAX_WRONG_TOTAL: u32 = 50;
/// The longest wait before registering again after a retired short code.
const MAX_RETIRE_DELAY: Duration = Duration::from_secs(300);
/// Sessions open at once (IntegratedServer.MAX_PLAYERS).
pub const MAX_SESSIONS: usize = 8;
/// The direct port asked for first, so a port forwarded by hand keeps
/// working from one session to the next (`HORIZON_FRIENDS_PORT`).
pub const DEFAULT_PORT: u16 = 25580;
/// Code handshakes in progress at once (scanners can't pile them up).
const MAX_HANDSHAKES: usize = 8;
/// Of those, the most one source ([`source`]) may hold: a silent peer can't take
/// every slot, while two friends behind one router (plus a retry) still fit.
const MAX_HANDSHAKES_PER_IP: usize = 3;
/// The most an inbound stream's opening (hello, key exchange, confirmation)
/// may take, however slowly its bytes come.
const HANDSHAKE: Duration = Duration::from_secs(10);
/// The longest first packet read from a Minecraft: Java Edition player: a handshake is an
/// address of at most 1024 characters and a few numbers.
const MAX_JAVA_HANDSHAKE: usize = 2048;

/// Reads the connection id (`_id`) in the address of a Minecraft handshake packet.
pub type JavaId = fn(&[u8]) -> Option<String>;

#[derive(Clone)]
pub struct HostConfig {
    /// The integrated server's port (Open to LAN's).
    pub lan: SocketAddr,
    pub protocol: i32,
    pub game: String,
    /// A relay to register with as well (short code, relay fallback).
    pub relay: Option<String>,
    pub path: PathMode,
    /// The direct port to ask for (0: any).
    pub port: u16,
    pub reach: reach::Options,
}

/// What the host's game shows.
#[derive(Clone, Debug, Default)]
pub struct HostState {
    /// The invite code; None while the host is still finding its addresses.
    pub invite: Option<String>,
    /// The relay's short code, when registered with one.
    pub short: Option<Code>,
    /// Who can join, and what to do when friends on the internet can't.
    pub summary: String,
    pub verdict: Option<Verdict>,
    /// Why the relay isn't serving, when one is configured.
    pub relay_problem: Option<String>,
    pub port: u16,
}

#[derive(Debug)]
pub enum HostEvent {
    /// A new invite code (the first, or after the relay's short code changed).
    Code(String),
    /// A guest's session is carried directly or through the relay.
    Connected {
        session: u64,
        direct: bool,
    },
    Disconnected {
        session: u64,
    },
    /// Someone tried a wrong code (`count`: on this code so far).
    WrongCode {
        count: u32,
    },
    /// Too many wrong short codes this session: the host left the relay, and
    /// friends join with the full code only.
    RelayStopped,
}

/// How long to wait before registering again after the `retired`th short
/// code was retired for wrong secrets: 1 s, 2 s, 4 s ... up to 5 minutes.
/// The waits also pace an attacker who knows the code: when each code is
/// retired by five wrong guesses, reaching [`MAX_WRONG_TOTAL`] takes the
/// sum of the waits before it (over eight minutes of them), not 50 instant
/// guesses. A disconnect and re-registration resets the count on the
/// current code (the session total stands), so that path reaches the total
/// without the retirement waits, although reconnect backoff still applies.
pub fn retire_delay(retired: u32) -> Duration {
    let doubling = retired.saturating_sub(1).min(16);
    Duration::from_secs(1 << doubling).min(MAX_RETIRE_DELAY)
}

/// Wrong short-code guesses through the relay. The count for the current
/// code starts over with each registration; the total and the retired codes
/// last for the whole sharing session, so registering again can't buy the
/// relay (or whoever drives its joins) fresh guesses.
#[derive(Debug, Default)]
struct Guesses {
    /// Wrong on the current short code.
    code: u32,
    total: u32,
    /// Key exchanges in progress: each may be one more wrong guess.
    pending: u32,
    retired: u32,
    /// The registration the count for the current code is of.
    round: u32,
}

/// What `run_relay` does once the control connection ended cleanly.
#[derive(Debug, PartialEq)]
enum Next {
    /// Register again now.
    Now,
    /// The code was retired: wait, then register again.
    Wait(Duration),
    /// Too many wrong guesses this session: leave the relay.
    Stop,
}

impl Guesses {
    /// Reserve a guess for one relayed key exchange; false when a wrong
    /// answer from every exchange in progress could pass a limit. Its round goes to [`Self::wrong`].
    fn reserve(&mut self) -> Option<u32> {
        let free =
            self.code + self.pending < MAX_WRONG && self.total + self.pending < MAX_WRONG_TOTAL;
        if free {
            self.pending += 1;
        }
        free.then_some(self.round)
    }
    fn release(&mut self) {
        self.pending = self.pending.saturating_sub(1);
    }
    /// A wrong secret in `round`: the count on this code (none: it was on an earlier one), and
    /// whether to retire it.
    fn wrong(&mut self, round: u32) -> (Option<u32>, bool) {
        self.total += 1;
        let on_this = round == self.round;
        if on_this {
            self.code += 1;
        }
        (on_this.then_some(self.code), self.retiring())
    }
    fn retiring(&self) -> bool {
        self.code >= MAX_WRONG || self.total >= MAX_WRONG_TOTAL
    }
    fn registered(&mut self) {
        self.code = 0;
        self.round += 1;
    }
    fn next(&mut self) -> Next {
        if self.total >= MAX_WRONG_TOTAL {
            Next::Stop
        } else if self.code >= MAX_WRONG {
            self.retired += 1;
            Next::Wait(retire_delay(self.retired))
        } else {
            Next::Now
        }
    }
}

/// A guess reserved in [`Guesses`], released when dropped (count the wrong
/// answer first), and the round it is in.
struct Reserved(Arc<Shared>, u32);
impl Drop for Reserved {
    fn drop(&mut self) {
        self.0.guesses.lock().unwrap().release();
    }
}

struct Shared {
    config: HostConfig,
    stop: AtomicBool,
    state: Mutex<HostState>,
    events: Mutex<Sender<HostEvent>>,
    /// The invite (endpoints and secret), rebuilt when the relay part changes.
    invite: Mutex<Option<Invite>>,
    /// The current relay control connection (shut down to stop).
    control: Mutex<Option<TcpStream>>,
    /// Inbound direct streams waiting for their relayed session.
    routes: Mutex<HashMap<u64, (Sender<TcpStream>, Instant)>>,
    sessions: AtomicUsize,
    /// Handshakes in progress by [`source`].
    handshakes: Mutex<HashMap<IpAddr, usize>>,
    wrong: AtomicU32,
    guesses: Mutex<Guesses>,
    reach: Mutex<Option<Reach>>,
    /// How many codes [`Host::renew`] has ended. Changed only under the `invite` lock, so what
    /// checks it there acts wholly before or wholly after a new code.
    generation: AtomicU32,
    /// None: friends with the official game aren't offered an address.
    java_id: Option<JavaId>,
    /// [`Host::java_address`]: the key and where. The key changes only under the `invite` lock.
    java: Mutex<Option<(String, SocketAddr)>>,
}
impl Shared {
    fn emit(&self, e: HostEvent) {
        let _ = self.events.lock().unwrap().send(e);
    }
    fn stopped(&self) -> bool {
        self.stop.load(Ordering::Relaxed)
    }
    fn generation(&self) -> u32 {
        self.generation.load(Ordering::Relaxed)
    }
    /// Rebuild the code without a short code.
    fn retract(&self) {
        if let Some(invite) = self.invite.lock().unwrap().as_mut() {
            self.publish(invite, None);
        }
    }
    /// Rebuild the code with the relay's short code; false when it was registered for a code
    /// that has ended since.
    fn publish_short(&self, generation: u32, short: Code) -> bool {
        let mut invite = self.invite.lock().unwrap();
        let current = self.generation() == generation;
        if let Some(invite) = invite.as_mut().filter(|_| current) {
            self.publish(invite, Some(short));
        }
        current
    }
    /// With the `invite` lock held to the end: the last code told is the current one.
    fn publish(&self, invite: &mut Invite, short: Option<Code>) {
        invite.relay = match (&short, &self.config.relay) {
            (Some(code), Some(address)) => Some(RelayRef {
                address: address.clone(),
                code: code.clone(),
            }),
            _ => None,
        };
        let text = invite.encode();
        {
            let mut s = self.state.lock().unwrap();
            if s.invite.as_deref() == Some(&text) && s.short == short {
                return;
            }
            s.invite = Some(text.clone());
            s.short = short;
        }
        self.emit(HostEvent::Code(text));
    }
}

pub struct Host {
    shared: Arc<Shared>,
    events: Receiver<HostEvent>,
    threads: Vec<JoinHandle<()>>,
}

impl Host {
    /// Start sharing in the background: the code arrives as an event once
    /// the host knows its addresses (a few seconds).
    pub fn start(config: HostConfig) -> io::Result<Self> {
        Self::launch(config, None)
    }
    /// [`Self::start`], with an address for friends who have the official game
    /// ([`Self::java_address`]). For a server that checks their accounts: nothing else does.
    pub fn start_with_java(config: HostConfig, java_id: JavaId) -> io::Result<Self> {
        Self::launch(config, Some(java_id))
    }
    fn launch(config: HostConfig, java_id: Option<JavaId>) -> io::Result<Self> {
        let (tx, events) = channel();
        let (listeners, port) = direct::listen(config.port).or_else(|_| direct::listen(0))?;
        let shared = Arc::new(Shared {
            config,
            stop: AtomicBool::new(false),
            state: Mutex::new(HostState {
                port,
                ..HostState::default()
            }),
            events: Mutex::new(tx),
            invite: Mutex::new(None),
            control: Mutex::new(None),
            routes: Mutex::new(HashMap::new()),
            sessions: AtomicUsize::new(0),
            handshakes: Mutex::new(HashMap::new()),
            wrong: AtomicU32::new(0),
            guesses: Mutex::new(Guesses::default()),
            reach: Mutex::new(None),
            generation: AtomicU32::new(0),
            java_id,
            java: Mutex::new(None),
        });
        let mut threads = Vec::new();
        let s = shared.clone();
        threads.push(
            std::thread::Builder::new()
                .name("horizon-friends-listen".into())
                .spawn(move || route_inbound(listeners, s))?,
        );
        let s = shared.clone();
        threads.push(
            std::thread::Builder::new()
                .name("horizon-friends-reach".into())
                .spawn(move || share(s, port))?,
        );
        Ok(Self {
            shared,
            events,
            threads,
        })
    }
    pub fn state(&self) -> HostState {
        self.shared.state.lock().unwrap().clone()
    }
    pub fn poll(&self) -> Vec<HostEvent> {
        self.events.try_iter().collect()
    }
    /// Where a port forwarded by hand should point, when there is one answer.
    pub fn lan_ip(&self) -> Option<Ipv4Addr> {
        let reach = self.shared.reach.lock().unwrap_or_else(|e| e.into_inner());
        reach.as_ref().and_then(Reach::lan_ip)
    }
    /// Friends join through the relay only: there is no direct port to open for them.
    pub fn relay_only(&self) -> bool {
        self.shared.config.path == PathMode::RelayOnly
    }
    /// Guests whose sessions are open (connecting or playing).
    pub fn sessions(&self) -> usize {
        self.shared.sessions.load(Ordering::Relaxed)
    }
    /// The server address friends with the official Minecraft: Java Edition type:
    /// `<key>@<address>`. The game sends the key with its handshake, and only a player with it is
    /// let through to the integrated server. None while the host is finding its addresses, when
    /// friends join through the relay only, or without [`Self::start_with_java`].
    pub fn java_address(&self) -> Option<String> {
        let java = self.shared.java.lock().unwrap();
        java.as_ref().map(|(key, at)| format!("{key}@{at}"))
    }
    /// A new code with a new secret, for one that went further than it should: the old one
    /// opens nothing any more (nor does the relay's short code), guests already in play on.
    /// Nothing before the first code.
    pub fn renew(&self) -> io::Result<()> {
        let shared = &self.shared;
        let mut invite = shared.invite.lock().unwrap();
        let Some(old) = invite.as_mut() else {
            return Ok(());
        };
        // Both or neither.
        let (new, key) = (
            Invite::new(old.port, old.endpoints.clone(), None)?,
            java_key()?,
        );
        *old = new;
        if let Some(java) = shared.java.lock().unwrap().as_mut() {
            java.0 = key;
        }
        shared.generation.fetch_add(1, Ordering::Relaxed);
        shared.wrong.store(0, Ordering::Relaxed);
        shared.publish(old, None);
        // `run_relay` registers again, for the next short code.
        if let Some(control) = shared.control.lock().unwrap().take() {
            let _ = control.shutdown(Shutdown::Both);
        }
        Ok(())
    }
    /// End the code: close the direct port, delete the router mapping, leave
    /// the relay. Sessions already playing go on until the integrated server
    /// closes them.
    pub fn stop(&mut self) {
        self.shared.stop.store(true, Ordering::Relaxed);
        if let Some(c) = self.shared.control.lock().unwrap().take() {
            let _ = c.shutdown(Shutdown::Both);
        }
        for t in self.threads.drain(..) {
            let _ = t.join();
        }
        // A panic on a sharing thread must not crash the game at stop.
        if let Some(r) = self
            .shared
            .reach
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_mut()
        {
            r.release();
        }
    }
}
impl Drop for Host {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Find the addresses, publish the code, keep the router mapping alive,
/// serve the relay when there is one.
fn share(shared: Arc<Shared>, port: u16) {
    let config = &shared.config;
    let reach = if config.path == PathMode::RelayOnly {
        Reach {
            port,
            ..Reach::default()
        }
    } else {
        Reach::discover(port, &config.reach)
    };
    let endpoints = if config.path == PathMode::RelayOnly {
        Vec::new()
    } else {
        reach.endpoints()
    };
    let invite = match Invite::new(port, endpoints, None) {
        Ok(i) => i,
        Err(_) => return,
    };
    {
        let mut s = shared.state.lock().unwrap();
        s.summary = if config.path == PathMode::RelayOnly {
            "Friends join through the relay only.".into()
        } else {
            reach.summary()
        };
        s.verdict = Some(reach.verdict());
    }
    if shared.java_id.is_some()
        && config.path != PathMode::RelayOnly
        && let (Some(at), Ok(key)) = (reach.single_endpoint(), java_key())
    {
        *shared.java.lock().unwrap() = Some((key, at));
    }
    *shared.invite.lock().unwrap() = Some(invite);
    *shared.reach.lock().unwrap() = Some(reach);
    if shared.stopped() {
        return;
    }
    shared.retract();
    let relay = match &config.relay {
        Some(r) => {
            let s = shared.clone();
            let r = r.clone();
            std::thread::Builder::new()
                .name("horizon-friends-relay".into())
                .spawn(move || run_relay(s, r))
                .ok()
        }
        None => None,
    };
    // Renew the router mapping at half-lease until stopped.
    while !shared.stopped() {
        std::thread::sleep(Duration::from_millis(100));
        // Renewed without the lock: the router may be slow, and stop() waits for this thread
        // anyway before it releases the mapping, so it is always back by then.
        let due = shared
            .reach
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_mut()
            .and_then(|r| r.mapping.take_if(|m| m.due()));
        if let Some(mut m) = due {
            if m.renew().is_err() {
                // Try again in a minute rather than hammering the router.
                m.renewed = Instant::now() - m.lifetime / 2 + Duration::from_secs(60);
            }
            if let Some(r) = shared
                .reach
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .as_mut()
            {
                r.mapping = Some(m);
            }
        }
    }
    if let Some(t) = relay {
        let _ = t.join();
    }
}

/// Inbound streams on the direct port: a relayed session's direct race, or
/// a guest with the code.
fn route_inbound(listeners: Vec<TcpListener>, shared: Arc<Shared>) {
    while !shared.stopped() {
        let mut idle = true;
        for l in &listeners {
            let Ok((mut s, peer)) = l.accept() else {
                continue;
            };
            idle = false;
            // Given back however the handshake ends, a failed spawn included: a slot lost each
            // time would close the direct port after MAX_HANDSHAKES of them.
            let Some(slot) = Handshake::take(&shared, peer.ip()) else {
                continue;
            };
            let shared = shared.clone();
            let _ = std::thread::Builder::new()
                .name("horizon-friends-inbound".into())
                .spawn(move || {
                    let _ = s.set_nonblocking(false);
                    let Ok(deadline) = crate::deadline(&s, HANDSHAKE) else {
                        return;
                    };
                    match direct::read_hello(&mut s) {
                        Ok(direct::Hello::Relayed(session)) => {
                            drop(slot);
                            let route = {
                                let mut routes = shared.routes.lock().unwrap();
                                routes.retain(|_, (_, until)| *until > Instant::now());
                                routes.get(&session).map(|(tx, _)| tx.clone())
                            };
                            if let Some(tx) = route
                                && direct::answer(&mut s, session).is_ok()
                            {
                                let _ = tx.send(s);
                            }
                        }
                        Ok(direct::Hello::Code(session)) => {
                            serve_code(&shared, s, session, deadline, slot)
                        }
                        Ok(direct::Hello::Other(first)) => {
                            serve_java(&shared, s, first, deadline, slot)
                        }
                        Err(_) => {}
                    }
                });
        }
        if idle {
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

/// What a peer's handshakes are counted by: its IPv4 address (also one written as IPv6), or a
/// public IPv6 address's /64, which one home or host holds whole, so dialling from a new address
/// in it frees no slot. A local network's devices share its link-local or unique local /64: each
/// counts by its own address.
fn source(ip: IpAddr) -> IpAddr {
    match ip.to_canonical() {
        IpAddr::V6(v6)
            if !v6.is_loopback() && !v6.is_unique_local() && !v6.is_unicast_link_local() =>
        {
            let s = v6.segments();
            IpAddr::V6(Ipv6Addr::new(s[0], s[1], s[2], s[3], 0, 0, 0, 0))
        }
        own => own,
    }
}

/// A guest who dialled an endpoint from the code: agree on the key from
/// the code's secret, then carry the session (`deadline` bounds the
/// handshake, not the game).
/// One of the [`MAX_HANDSHAKES`], given back when dropped.
struct Handshake(Arc<Shared>, IpAddr);
impl Handshake {
    /// None when every slot is taken, or the [`source`] of `ip` already holds its share.
    fn take(shared: &Arc<Shared>, ip: IpAddr) -> Option<Self> {
        let ip = source(ip);
        let mut held = shared.handshakes.lock().unwrap_or_else(|e| e.into_inner());
        if held.values().sum::<usize>() >= MAX_HANDSHAKES
            || held.get(&ip).is_some_and(|n| *n >= MAX_HANDSHAKES_PER_IP)
        {
            return None;
        }
        *held.entry(ip).or_default() += 1;
        Some(Self(shared.clone(), ip))
    }
}
impl Drop for Handshake {
    fn drop(&mut self) {
        let mut held = self.0.handshakes.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(n) = held.get_mut(&self.1) {
            *n -= 1;
            if *n == 0 {
                held.remove(&self.1);
            }
        }
    }
}

fn serve_code(
    shared: &Arc<Shared>,
    mut s: TcpStream,
    session: u64,
    deadline: crate::Deadline,
    slot: Handshake,
) {
    let (secret, generation) = {
        let invite = shared.invite.lock().unwrap();
        (
            invite.as_ref().map(Invite::secret_text),
            shared.generation(),
        )
    };
    let secured = (|| -> io::Result<session::Secure> {
        let secret = secret.ok_or_else(|| io::Error::other("not ready"))?;
        direct::answer_code(&mut s, session)?;
        let key = crypto::exchange(&mut s, &secret, "direct", session)?;
        session::secure(s, &key, Role::Host)
    })();
    drop(deadline);
    drop(slot);
    match secured {
        Ok(secure) => carry(shared, generation, session, secure, true),
        Err(e) if crypto::is_wrong_code(&e) && shared.generation() == generation => {
            let count = shared.wrong.fetch_add(1, Ordering::Relaxed) + 1;
            shared.emit(HostEvent::WrongCode { count });
        }
        Err(_) => {}
    }
}

/// A Minecraft: Java Edition player at the direct port. The handshake that opens every connection
/// (the server list's too) carries the address they typed, and in it the key
/// ([`Host::java_address`]): with it they go on to the integrated server, which checks their
/// account and encrypts as for anyone on the LAN. Without it the connection closes unanswered.
fn serve_java(
    shared: &Arc<Shared>,
    mut s: TcpStream,
    first: [u8; 12],
    deadline: crate::Deadline,
    slot: Handshake,
) {
    let Some(java_id) = shared.java_id else {
        return;
    };
    let handshake = read_java_handshake(&mut s, first);
    drop(deadline);
    drop(slot);
    let Ok((handshake, packet)) = handshake else {
        return;
    };
    let Some(id) = java_id(&handshake[packet..]) else {
        return;
    };
    let known = || matches!(&*shared.java.lock().unwrap(), Some((key, _)) if *key == id);
    if !admit(shared, known) {
        return;
    }
    if let Some(mut server) = enter(shared, &s)
        && server.write_all(&handshake).is_ok()
    {
        let _ = crate::splice(s, server);
    }
    shared.sessions.fetch_sub(1, Ordering::Relaxed);
}

/// The first packet with its length before it, as it came, and where the packet starts.
fn read_java_handshake(s: &mut TcpStream, first: [u8; 12]) -> io::Result<(Vec<u8>, usize)> {
    let invalid = || io::Error::from(io::ErrorKind::InvalidData);
    // Varint21FrameDecoder: a VarInt of at most three bytes.
    let last = first[..3].iter().position(|b| b & 0x80 == 0);
    let packet = last.ok_or_else(invalid)? + 1;
    let length = first[..packet]
        .iter()
        .rev()
        .fold(0, |n, b| (n << 7) | usize::from(b & 0x7f));
    let end = packet + length;
    // One with a key is longer than `first`.
    if end < first.len() || length > MAX_JAVA_HANDSHAKE {
        return Err(invalid());
    }
    let mut bytes = first.to_vec();
    bytes.resize(end, 0);
    s.read_exact(&mut bytes[first.len()..])?;
    Ok((bytes, packet))
}

/// Count a guest whose code or key is still `current`, checked as [`Host::renew`] can't change
/// it; false when it has ended, or the world is full. One that ends later leaves them in.
fn admit(shared: &Shared, current: impl FnOnce() -> bool) -> bool {
    let _invite = shared.invite.lock().unwrap();
    let free = current() && shared.sessions.load(Ordering::Relaxed) < MAX_SESSIONS;
    if free {
        shared.sessions.fetch_add(1, Ordering::Relaxed);
    }
    free
}

/// The connection to the integrated server of a guest [`admit`]ted; or `guest` is closed.
fn enter(shared: &Shared, guest: &TcpStream) -> Option<TcpStream> {
    let server = TcpStream::connect_timeout(&shared.config.lan, Duration::from_secs(5)).ok();
    if server.is_none() {
        let _ = guest.shutdown(Shutdown::Both);
    }
    server
}

/// Connect a settled session to the integrated server and carry it.
fn carry(
    shared: &Arc<Shared>,
    generation: u32,
    session: u64,
    (r, w): session::Secure,
    direct: bool,
) {
    if !admit(shared, || shared.generation() == generation) {
        let _ = r.get_ref().shutdown(Shutdown::Both);
        return;
    }
    let Some(server) = enter(shared, r.get_ref()) else {
        shared.sessions.fetch_sub(1, Ordering::Relaxed);
        return;
    };
    shared.emit(HostEvent::Connected { session, direct });
    if let Ok(t) = crate::pump(server, r, w) {
        let _ = t.join();
    }
    shared.sessions.fetch_sub(1, Ordering::Relaxed);
    shared.emit(HostEvent::Disconnected { session });
}

// ----- The relay (optional) ---------------------------------------------------------------------

fn connect_relay(relay: &str, port: Option<u16>) -> io::Result<(TcpStream, SocketAddr)> {
    let wait = Duration::from_secs(5);
    let mut last = io::Error::other("no address");
    let mut timed_out = Vec::new();
    for address in resolve_relay(relay)? {
        match direct::connect_from(port, address, wait) {
            Ok(s) => {
                let _ = s.set_nodelay(true);
                return Ok((s, address));
            }
            Err(e) => {
                if port.is_some() && e.kind() == io::ErrorKind::TimedOut {
                    timed_out.push(address);
                }
                last = e;
            }
        }
    }
    // A relay on Windows ignores a new connection from the address of one it
    // closed less than its TIME_WAIT ago (the last guest's attach from the
    // direct port), where Linux takes it: those get one more try from any
    // port, once every address had its try from the direct port.
    for address in timed_out {
        match direct::connect_from(None, address, wait) {
            Ok(s) => {
                let _ = s.set_nodelay(true);
                return Ok((s, address));
            }
            Err(e) => last = e,
        }
    }
    Err(last)
}

/// Register, serve the control connection, register again when it drops
/// (a new short code) until stopped.
fn run_relay(shared: Arc<Shared>, relay: String) {
    let mut backoff = Duration::from_secs(1);
    while !shared.stopped() {
        match register(&shared, &relay) {
            Ok(()) => {
                backoff = Duration::from_secs(1);
                shared.state.lock().unwrap().relay_problem = None;
                let next = shared.guesses.lock().unwrap().next();
                match next {
                    Next::Now => {}
                    Next::Wait(delay) => {
                        // Retired for wrong secrets: a relay that keeps
                        // guessing waits longer for every new code.
                        shared.retract();
                        let until = Instant::now() + delay;
                        while Instant::now() < until && !shared.stopped() {
                            std::thread::sleep(Duration::from_millis(50));
                        }
                    }
                    Next::Stop => {
                        shared.retract();
                        shared.emit(HostEvent::RelayStopped);
                        break;
                    }
                }
            }
            Err(e) => {
                if shared.stopped() {
                    break;
                }
                shared.state.lock().unwrap().relay_problem =
                    Some(format!("Couldn't reach the relay {relay}: {e}"));
                shared.retract();
                let until = Instant::now() + backoff;
                while Instant::now() < until && !shared.stopped() {
                    std::thread::sleep(Duration::from_millis(50));
                }
                backoff = (backoff * 2).min(Duration::from_secs(30));
            }
        }
    }
}

fn register(shared: &Arc<Shared>, relay_url: &str) -> io::Result<()> {
    let config = &shared.config;
    let generation = {
        let _invite = shared.invite.lock().unwrap();
        shared.generation()
    };
    let port = Some(shared.state.lock().unwrap().port);
    // The control connection uses any port: the direct port stays free for
    // the attach connections, whose observed address is the one that counts.
    let (mut control, relay) = connect_relay(relay_url, None)?;
    control.set_read_timeout(Some(Duration::from_secs(70)))?;
    wire::send(
        &mut control,
        &ToRelay::Host {
            v: wire::VERSION,
            protocol: config.protocol,
            game: config.game.clone(),
        },
    )?;
    let mut reader = BufReader::new(control.try_clone()?);
    let (nameplate, token) = match wire::recv_buffered::<_, FromRelay>(&mut reader)? {
        FromRelay::Registered {
            nameplate, token, ..
        } => (nameplate, token),
        FromRelay::Error { code, .. } => {
            return Err(io::Error::other(format!("it refused ({})", code.as_str())));
        }
        other => return Err(io::Error::other(format!("unexpected answer {other:?}"))),
    };
    let code = Code::new(&nameplate)?;
    shared.guesses.lock().unwrap().registered();
    *shared.control.lock().unwrap() = Some(control.try_clone()?);
    // An earlier code's last guess may have spent the total just now.
    if shared.stopped() || shared.guesses.lock().unwrap().retiring() {
        let _ = control.shutdown(Shutdown::Both);
        return Ok(());
    }
    shared.state.lock().unwrap().relay_problem = None;
    if !shared.publish_short(generation, code.clone()) {
        // Registered for a code that has ended: again, for the new one.
        shared.control.lock().unwrap().take();
        let _ = control.shutdown(Shutdown::Both);
        return Ok(());
    }
    let ended = serve_control(
        shared, generation, relay_url, &code, &token, port, relay, control, reader,
    );
    shared.control.lock().unwrap().take();
    if shared.stopped()
        || shared.generation() != generation
        || shared.guesses.lock().unwrap().retiring()
    {
        Ok(())
    } else {
        ended
    }
}

/// Answer the relay until its connection ends, always with an error.
fn serve_control(
    shared: &Arc<Shared>,
    generation: u32,
    relay_url: &str,
    code: &Code,
    token: &str,
    port: Option<u16>,
    relay: SocketAddr,
    mut control: TcpStream,
    mut reader: BufReader<TcpStream>,
) -> io::Result<()> {
    loop {
        match wire::recv_buffered::<_, FromRelay>(&mut reader)? {
            FromRelay::Ping => wire::send(&mut control, &ToRelay::Pong)?,
            FromRelay::Join { session } => {
                if shared.sessions.load(Ordering::Relaxed) >= MAX_SESSIONS {
                    continue;
                }
                let Some(round) = shared.guesses.lock().unwrap().reserve() else {
                    continue;
                };
                let reserved = Reserved(shared.clone(), round);
                let (shared, code, token, relay_url) = (
                    shared.clone(),
                    code.clone(),
                    token.to_owned(),
                    relay_url.to_owned(),
                );
                let _ = std::thread::Builder::new()
                    .name("horizon-friends-session".into())
                    .spawn(move || {
                        serve_relayed(
                            &shared, reserved, generation, &relay_url, &code, &token, session,
                            port, relay,
                        )
                    });
            }
            _ => {}
        }
    }
}

/// One guest through the relay: attach, agree on the key from the short
/// code, settle on a direct or relayed stream, carry it.
fn serve_relayed(
    shared: &Arc<Shared>,
    reserved: Reserved,
    generation: u32,
    relay_url: &str,
    code: &Code,
    token: &str,
    session: u64,
    port: Option<u16>,
    relay: SocketAddr,
) {
    let config = &shared.config;
    let Ok((mut stream, _)) = connect_relay(relay_url, port) else {
        return;
    };
    // What the relay sees of an attach from another port is no address of
    // this host's: nothing listens there.
    let from_port = stream.local_addr().ok().map(|a| a.port()) == port;
    let _ = stream.set_read_timeout(Some(Duration::from_secs(15)));
    let attach = ToRelay::Attach {
        v: wire::VERSION,
        session,
        token: token.to_owned(),
    };
    if wire::send(&mut stream, &attach).is_err() {
        return;
    }
    let observed = match wire::recv::<_, FromRelay>(&mut stream) {
        Ok(FromRelay::Bridged { observed, .. }) => observed
            .filter(|_| from_port)
            .and_then(|o| o.parse::<SocketAddr>().ok()),
        _ => return,
    };
    let Ok(key) = crypto::exchange(&mut stream, &code.secret, &code.nameplate, session) else {
        return;
    };
    let relayed = match session::secure(stream, &key, Role::Host) {
        Ok(s) => {
            drop(reserved);
            s
        }
        // Not only a wrong confirmation: the host sends its own before it
        // reads the guest's, so a peer that checks it against its guess and
        // hangs up has had its guess as well.
        Err(_) => {
            let (count, retire) = shared.guesses.lock().unwrap().wrong(reserved.1);
            drop(reserved);
            if let Some(count) = count {
                shared.emit(HostEvent::WrongCode { count });
            }
            if retire {
                // Retire the short code: dropping the control connection
                // ends it at the relay, and `run_relay` registers anew.
                if let Some(control) = shared.control.lock().unwrap().as_ref() {
                    let _ = control.shutdown(Shutdown::Both);
                }
            }
            return;
        }
    };
    let candidates = port.map_or_else(Vec::new, |p| direct::candidates(p, Some(relay), observed));
    let routes = shared.clone();
    let settled = session::settle(
        relayed,
        &key,
        Role::Host,
        config.path,
        session,
        port,
        relay.ip().is_loopback(),
        candidates,
        Box::new(move |tx, deadline, _stop| {
            routes
                .routes
                .lock()
                .unwrap()
                .insert(session, (tx, deadline + Duration::from_millis(500)));
        }),
    );
    shared.routes.lock().unwrap().remove(&session);
    if let Ok(settled) = settled {
        carry(shared, generation, session, settled.secure, settled.direct);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One relayed key exchange that ends without a confirmation.
    fn guess_wrong(g: &mut Guesses) -> bool {
        let round = g.reserve().unwrap();
        let (_, retire) = g.wrong(round);
        g.release();
        retire
    }

    #[test]
    fn wrong_guesses_add_up_across_registrations() {
        let mut g = Guesses::default();
        let mut waits = Vec::new();
        loop {
            g.registered();
            let retired: Vec<bool> = (0..MAX_WRONG).map(|_| guess_wrong(&mut g)).collect();
            // Only the fifth wrong secret on a code retires it.
            assert_eq!(retired.iter().filter(|r| **r).count(), 1);
            assert!(retired[MAX_WRONG as usize - 1]);
            // No more guesses on a retired code.
            assert!(g.reserve().is_none());
            match g.next() {
                Next::Wait(d) => waits.push(d.as_secs()),
                Next::Stop => break,
                Next::Now => panic!("a retired code registers again at once"),
            }
        }
        assert_eq!(g.total, MAX_WRONG_TOTAL);
        // Every new code waits twice as long; then the host leaves the relay.
        assert_eq!(waits, [1, 2, 4, 8, 16, 32, 64, 128, 256]);
        g.registered();
        assert!(g.reserve().is_none(), "the total is spent");
    }

    #[test]
    fn exchanges_in_progress_count_against_the_limit() {
        let mut g = Guesses::default();
        for _ in 0..MAX_WRONG {
            assert!(g.reserve().is_some());
        }
        // A sixth at once could be a sixth wrong guess on this code.
        assert!(g.reserve().is_none());
        // A friend who got in frees the guess.
        g.release();
        assert!(g.reserve().is_some());
        // Nothing was wrong: no code retired, no wait.
        assert_eq!(g.next(), Next::Now);
    }

    /// A guess under way as the short code changes is spent, but not on the new code.
    #[test]
    fn a_guess_on_an_earlier_code_counts_only_in_the_total() {
        let mut g = Guesses::default();
        g.registered();
        let round = g.reserve().unwrap();
        g.registered();
        assert_eq!(g.wrong(round), (None, false));
        g.release();
        assert_eq!((g.code, g.total), (0, 1));
    }

    /// Someone who had the code as it was replaced, and a relay that registered for it: neither
    /// gets the world opened, or its short code told, under the new one.
    #[test]
    fn what_began_with_an_ended_code_is_refused() {
        let shared = quiet_shared();
        *shared.invite.lock().unwrap() = Some(Invite::new(1, Vec::new(), None).unwrap());
        let before = shared.generation();
        let under = |generation| admit(&shared, || shared.generation() == generation);
        assert!(under(before));
        let host = Host {
            shared: shared.clone(),
            events: channel().1,
            threads: Vec::new(),
        };
        host.renew().unwrap();
        assert!(!under(before));
        assert!(!shared.publish_short(before, Code::new("7").unwrap()));
        assert_eq!(host.state().short, None);
        assert!(under(shared.generation()));
        assert_eq!(host.sessions(), 2, "who was in stays");
    }

    /// A host with no network: just what `route_inbound` reads.
    fn quiet_shared() -> Arc<Shared> {
        Arc::new(Shared {
            config: HostConfig {
                lan: "127.0.0.1:1".parse().unwrap(),
                protocol: 0,
                game: String::new(),
                relay: None,
                path: PathMode::DirectOnly,
                port: 0,
                reach: reach::Options {
                    map_port: false,
                    stun: Vec::new(),
                    loopback: true,
                },
            },
            stop: AtomicBool::new(false),
            state: Mutex::new(HostState::default()),
            events: Mutex::new(channel().0),
            invite: Mutex::new(None),
            control: Mutex::new(None),
            routes: Mutex::new(HashMap::new()),
            sessions: AtomicUsize::new(0),
            handshakes: Mutex::new(HashMap::new()),
            wrong: AtomicU32::new(0),
            guesses: Mutex::new(Guesses::default()),
            reach: Mutex::new(None),
            generation: AtomicU32::new(0),
            java_id: None,
            java: Mutex::new(None),
        })
    }

    #[test]
    fn one_address_cannot_hold_every_handshake_slot() {
        let shared = quiet_shared();
        let ip = |s: &str| -> IpAddr { s.parse().unwrap() };
        let held: Vec<_> = (0..MAX_HANDSHAKES_PER_IP)
            .map(|_| Handshake::take(&shared, ip("203.0.113.1")).unwrap())
            .collect();
        // The same address gets no more, but others still do.
        assert!(Handshake::take(&shared, ip("203.0.113.1")).is_none());
        let friend = Handshake::take(&shared, ip("203.0.113.2")).unwrap();
        // The total still bounds many addresses together.
        let rest: Vec<_> = (3..)
            .map_while(|n| Handshake::take(&shared, ip(&format!("203.0.113.{n}"))))
            .collect();
        assert_eq!(held.len() + 1 + rest.len(), MAX_HANDSHAKES);
        // A slot freed by its holder is usable again by that address.
        drop(rest);
        drop(held);
        assert!(Handshake::take(&shared, ip("203.0.113.1")).is_some());
        drop(friend);
    }

    /// Whoever holds one public IPv6 address usually holds its whole /64, and can dial from a new
    /// address each time.
    #[test]
    fn one_ipv6_network_cannot_hold_every_handshake_slot() {
        let shared = quiet_shared();
        let take = |ip: &str| Handshake::take(&shared, ip.parse().unwrap());
        let reserve = || {
            (1..=MAX_HANDSHAKES_PER_IP)
                .filter_map(|n| take(&format!("2001:db8::{n:x}")))
                .collect::<Vec<_>>()
        };
        let held = reserve();
        assert_eq!(held.len(), MAX_HANDSHAKES_PER_IP);
        // Change just the first host bit, then just the last network bit.
        assert!(take("2001:db8:0:0:8000::1").is_none());
        let friend = take("2001:db8:0:1::1");
        assert!(friend.is_some(), "a friend elsewhere still gets in");
        drop(held);
        let returned = reserve();
        assert_eq!(returned.len(), MAX_HANDSHAKES_PER_IP);
    }

    /// Everyone on a local network shares its link-local (or unique local) /64: they are counted
    /// one by one, or one silent device would keep the others out.
    #[test]
    fn devices_of_a_local_ipv6_network_are_counted_apart() {
        for prefix in ["fe80::", "fd00:1:2:3::"] {
            let shared = quiet_shared();
            let take = |n| Handshake::take(&shared, format!("{prefix}{n:x}").parse().unwrap());
            let silent: Vec<_> = (0..MAX_HANDSHAKES_PER_IP).filter_map(|_| take(1)).collect();
            assert_eq!(silent.len(), MAX_HANDSHAKES_PER_IP);
            assert!(take(1).is_none());
            assert!(take(2).is_some(), "{prefix}");
        }
    }

    #[test]
    fn silent_peers_cannot_close_the_port_to_others() {
        let shared = quiet_shared();
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        l.set_nonblocking(true).unwrap();
        let addr = l.local_addr().unwrap();
        let s = shared.clone();
        let t = std::thread::spawn(move || route_inbound(vec![l], s));
        // Everything here comes from one address, so the cap applies to the guest too; what
        // matters is that the accept loop still serves it once the silent peers are gone.
        let silent: Vec<_> = (0..MAX_HANDSHAKES_PER_IP + 2)
            .map(|_| TcpStream::connect(addr).unwrap())
            .collect();
        std::thread::sleep(Duration::from_millis(300));
        let held: usize = shared.handshakes.lock().unwrap().values().sum();
        drop(silent);
        std::thread::sleep(Duration::from_millis(300));
        // read_hello sees EOF and the slots come back.
        let freed: usize = shared.handshakes.lock().unwrap().values().sum();
        shared.stop.store(true, Ordering::Relaxed);
        t.join().unwrap();
        assert_eq!(held, MAX_HANDSHAKES_PER_IP);
        assert_eq!(freed, 0);
    }

    #[test]
    fn the_wait_doubles_up_to_five_minutes() {
        let secs: Vec<u64> = (1..=12).map(|n| retire_delay(n).as_secs()).collect();
        assert_eq!(secs, [1, 2, 4, 8, 16, 32, 64, 128, 256, 300, 300, 300]);
        assert_eq!(retire_delay(u32::MAX), MAX_RETIRE_DELAY);
    }
}

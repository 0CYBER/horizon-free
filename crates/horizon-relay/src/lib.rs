//! Play with friends' relay. Hosts register and get a nameplate (the
//! relay-visible half of an invite code); guests resolve it; the relay
//! pairs each guest's connection with a fresh one from the host and copies
//! bytes between them. Those bytes are the end-to-end encrypted session
//! (docs/play-with-friends.md): the relay can't read them, only count them.
//! State is in memory; nothing about players is logged.
pub mod limits;

use horizon_friends::{
    code,
    wire::{self, ErrorCode, FromRelay, ToRelay},
};
use limits::{Bucket, Limiter, Rates};
use std::{
    collections::HashMap,
    io::{self, Read, Write},
    net::{Shutdown, SocketAddr, TcpListener, TcpStream},
    sync::{
        Arc, Mutex, MutexGuard,
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
        mpsc::{Receiver, RecvTimeoutError, Sender, SyncSender, channel, sync_channel},
    },
    thread::JoinHandle,
    time::{Duration, Instant},
};

#[derive(Clone, Debug)]
pub struct Config {
    pub max_hosts: usize,
    pub max_bridges: usize,
    pub max_pending_per_host: usize,
    /// Connections open at once, of every kind (each is a thread).
    pub max_connections: usize,
    /// Bytes a second each way per relayed stream.
    pub session_rate: f64,
    /// Bytes a second for everything relayed.
    pub total_rate: f64,
    pub rates: Rates,
    /// Count limits per client address (off when every client comes from
    /// the same proxy address).
    pub per_address: bool,
    /// Unknown codes a minute across all clients, and the burst.
    pub global_unknown_per_min: f64,
    pub global_unknown_burst: f64,
    /// Read a PROXY protocol v1 line before anything else.
    pub proxy_protocol: bool,
    /// The load balancers allowed to send that line (`RELAY_PROXY_FROM`, addresses or CIDR ranges).
    /// A connection from anywhere else is closed unanswered: its line would be a client choosing its
    /// own address. The relay refuses to start with `proxy_protocol` and none listed ([`Config::check`]).
    pub proxy_from: Vec<Net>,
    pub idle: Duration,
    pub ping_every: Duration,
    pub host_timeout: Duration,
    pub first_line: Duration,
    pub attach_wait: Duration,
    pub ended_kept: Duration,
}
impl Default for Config {
    fn default() -> Self {
        Self {
            max_hosts: 1000,
            max_bridges: 200,
            max_pending_per_host: 8,
            max_connections: 4096,
            session_rate: 1024.0 * 1024.0,
            total_rate: 100.0 * 1_000_000.0 / 8.0,
            rates: Rates::default(),
            per_address: true,
            global_unknown_per_min: 120.0,
            global_unknown_burst: 30.0,
            proxy_protocol: false,
            proxy_from: Vec::new(),
            idle: Duration::from_secs(120),
            ping_every: Duration::from_secs(20),
            host_timeout: Duration::from_secs(60),
            first_line: Duration::from_secs(10),
            attach_wait: Duration::from_secs(10),
            ended_kept: Duration::from_secs(15 * 60),
        }
    }
}
impl Config {
    /// The defaults with the `RELAY_*` environment variables applied: an error for a setting the relay
    /// can't run with as given ([`Config::check`]), and for a value that does not parse.
    pub fn from_env() -> Result<Self, String> {
        Self::from_vars(variable)
    }

    /// [`Config::from_env`] over any source of variables (the tests give a table). A variable that is
    /// unset or empty keeps its default; one that does not parse is an error naming it, not a default kept
    /// without a word (`RELAY_PER_ADDRESS_LIMITS=false` behind a proxy would leave every client counted as
    /// one address).
    pub fn from_vars(get: impl Fn(&str) -> Option<String>) -> Result<Self, String> {
        const COUNT: &str = "a whole number";
        const NUMBER: &str = "a number";
        const FLAG: &str = "0 or 1";
        let mut c = Self::default();
        if let Some(v) = var(&get, "RELAY_MAX_HOSTS", COUNT)? {
            c.max_hosts = v;
        }
        if let Some(v) = var(&get, "RELAY_MAX_HOSTS_PER_ADDRESS", COUNT)? {
            c.rates.hosts_per_address = v;
        }
        if let Some(v) = var(&get, "RELAY_MAX_OPEN_PER_ADDRESS", COUNT)? {
            c.rates.open_per_address = v;
        }
        if let Some(v) = var(&get, "RELAY_MAX_BRIDGES_PER_ADDRESS", COUNT)? {
            c.rates.bridges_per_address = v;
        }
        if let Some(v) = var(&get, "RELAY_MAX_BRIDGES", COUNT)? {
            c.max_bridges = v;
        }
        if let Some(v) = var(&get, "RELAY_MAX_PENDING_PER_HOST", COUNT)? {
            c.max_pending_per_host = v;
        }
        if let Some(v) = var(&get, "RELAY_MAX_CONNECTIONS", COUNT)? {
            c.max_connections = v;
        }
        if let Some(v) = var::<f64>(&get, "RELAY_SESSION_KBPS", NUMBER)? {
            c.session_rate = v * 1024.0;
        }
        if let Some(v) = var::<f64>(&get, "RELAY_TOTAL_MBPS", NUMBER)? {
            c.total_rate = v * 1_000_000.0 / 8.0;
        }
        if let Some(v) = var::<f64>(&get, "RELAY_GLOBAL_UNKNOWN_PER_MIN", NUMBER)? {
            c.global_unknown_per_min = v;
        }
        if let Some(v) = var::<f64>(&get, "RELAY_NAMEPLATE_UNKNOWN_PER_MIN", NUMBER)? {
            c.rates.nameplate_unknown_per_min = v;
        }
        if let Some(v) = var::<f64>(&get, "RELAY_NAMEPLATE_UNKNOWN_BURST", NUMBER)? {
            c.rates.nameplate_unknown_burst = v;
        }
        if let Some(v) = var::<u8>(&get, "RELAY_PER_ADDRESS_LIMITS", FLAG)? {
            c.per_address = v != 0;
        }
        if let Some(v) = var::<u8>(&get, "RELAY_PROXY_PROTOCOL", FLAG)? {
            c.proxy_protocol = v != 0;
        }
        if let Some(list) = get("RELAY_PROXY_FROM") {
            c.proxy_from = Net::parse_list(&list).map_err(|e| format!("RELAY_PROXY_FROM: {e}"))?;
        }
        c.check()?;
        Ok(c)
    }

    /// Why the relay must not start with these settings, if it mustn't.
    pub fn check(&self) -> Result<(), String> {
        for (name, rate) in [
            ("RELAY_SESSION_KBPS", self.session_rate),
            ("RELAY_TOTAL_MBPS", self.total_rate),
        ] {
            if !rate.is_finite() {
                return Err(format!("{name} must be finite"));
            }
        }
        if self.proxy_protocol && self.proxy_from.is_empty() {
            return Err("RELAY_PROXY_PROTOCOL=1 needs RELAY_PROXY_FROM: the load balancers' addresses or \
                        ranges (e.g. 10.0.0.0/8). Without it any client could send a PROXY line and choose \
                        the address its limits count."
                .into());
        }
        Ok(())
    }
}

/// The environment variable `name`. One that isn't Unicode is set all the same: its text, with U+FFFD in it,
/// doesn't parse, so it is refused by name instead of taken for unset.
pub fn variable(name: &str) -> Option<String> {
    std::env::var_os(name).map(|value| value.to_string_lossy().into_owned())
}

/// The TCP port to listen on, from `PORT` as `get` gives it: 7000 when unset or empty, an error when it
/// does not parse, as [`Config::from_vars`] has it.
pub fn listen_port(get: impl Fn(&str) -> Option<String>) -> Result<u16, String> {
    Ok(var(&get, "PORT", "a port from 0 to 65535")?.unwrap_or(7000))
}

/// The variable `name` as a `T`: None when unset or empty, an error naming it when it does not parse.
fn var<T: std::str::FromStr>(
    get: &impl Fn(&str) -> Option<String>,
    name: &str,
    expected: &str,
) -> Result<Option<T>, String> {
    let Some(text) = get(name) else {
        return Ok(None);
    };
    let text = text.trim();
    if text.is_empty() {
        return Ok(None);
    }
    text.parse()
        .map(Some)
        .map_err(|_| format!("{name} is {text:?}: use {expected}"))
}

/// An address or a CIDR range: `10.1.2.3`, `10.0.0.0/8`, `fd00::/8`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Net {
    address: std::net::IpAddr,
    prefix: u8,
}
impl Net {
    pub fn parse(text: &str) -> Result<Self, String> {
        let text = text.trim();
        let (address, prefix) = match text.split_once('/') {
            Some((a, p)) => (a, Some(p)),
            None => (text, None),
        };
        let address: std::net::IpAddr = address
            .parse()
            .map_err(|_| format!("{text:?} is not an address or a range"))?;
        let bits = if address.is_ipv4() { 32 } else { 128 };
        let prefix = match prefix {
            None => bits,
            Some(p) => p
                .parse::<u8>()
                .ok()
                .filter(|p| *p <= bits)
                .ok_or_else(|| format!("{text:?}: the prefix is 0 to {bits}"))?,
        };
        Ok(Self { address, prefix })
    }

    /// A comma-separated list; empty entries are skipped, a bad one is an error.
    pub fn parse_list(text: &str) -> Result<Vec<Self>, String> {
        text.split(',')
            .filter(|t| !t.trim().is_empty())
            .map(Self::parse)
            .collect()
    }

    pub fn contains(&self, ip: std::net::IpAddr) -> bool {
        use std::net::IpAddr;
        // An IPv4 client of a dual-stack listener arrives as ::ffff:a.b.c.d.
        let ip = match ip {
            IpAddr::V6(v6) => v6.to_ipv4_mapped().map_or(ip, IpAddr::V4),
            v4 => v4,
        };
        match (self.address, ip) {
            (IpAddr::V4(net), IpAddr::V4(ip)) => {
                let mask = u32::MAX
                    .checked_shl(32 - u32::from(self.prefix))
                    .unwrap_or(0);
                u32::from(net) & mask == u32::from(ip) & mask
            }
            (IpAddr::V6(net), IpAddr::V6(ip)) => {
                let mask = u128::MAX
                    .checked_shl(128 - u32::from(self.prefix))
                    .unwrap_or(0);
                u128::from(net) & mask == u128::from(ip) & mask
            }
            _ => false,
        }
    }
}

/// What the relay reports (and logs): counts only.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Counts {
    pub hosts: usize,
    /// Bridges open, and joins matched with a host and waiting for its attach (each holds one of
    /// `max_bridges` from the match on).
    pub bridges: usize,
    pub registrations: u64,
    pub joins: u64,
    pub unknown: u64,
    pub rate_limited: u64,
    pub relayed_bytes: u64,
}
impl Counts {
    pub fn json(&self) -> String {
        format!(
            "{{\"ok\":true,\"hosts\":{},\"bridges\":{},\"registrations\":{},\"joins\":{},\"unknown\":{},\"rate_limited\":{},\"relayed_bytes\":{}}}",
            self.hosts,
            self.bridges,
            self.registrations,
            self.joins,
            self.unknown,
            self.rate_limited,
            self.relayed_bytes
        )
    }
}

/// What the host's control connection sends next.
enum Out {
    Line(FromRelay),
    /// The host stopped answering or went away.
    Closed,
}
struct HostEntry {
    token: String,
    protocol: i32,
    game: String,
    to_host: Sender<Out>,
    pending: usize,
}
/// A host's attach connection, with its place in the address's open cap: the stream goes on
/// living in the guest's join thread, so the slot must live as long.
type Attached = (TcpStream, SocketAddr, Option<OpenSlot>);
struct Pending {
    nameplate: String,
    attach: SyncSender<Attached>,
}
#[derive(Default)]
struct Inner {
    hosts: HashMap<String, HostEntry>,
    ended: HashMap<String, Instant>,
    /// `ended`'s entries in the order they were added, so they expire without a scan.
    ended_order: std::collections::VecDeque<(String, Instant)>,
    pending: HashMap<u64, Pending>,
}

struct State {
    config: Config,
    inner: Mutex<Inner>,
    limiter: Mutex<Limiter>,
    global_unknown: Mutex<Bucket>,
    total: Mutex<Bucket>,
    bridges: AtomicUsize,
    connections: AtomicUsize,
    registrations: AtomicU64,
    joins: AtomicU64,
    unknown: AtomicU64,
    rate_limited: AtomicU64,
    relayed_bytes: AtomicU64,
    stop: AtomicBool,
}

/// The state behind `mutex`, even if a connection's thread panicked holding it: one bad connection
/// must not make every later one panic too.
fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

#[derive(Clone)]
pub struct Relay {
    state: Arc<State>,
}

fn random_u64() -> u64 {
    let mut b = [0u8; 8];
    getrandom::fill(&mut b).expect("OS random generator");
    u64::from_le_bytes(b)
}
fn random_token() -> String {
    let mut b = [0u8; 16];
    getrandom::fill(&mut b).expect("OS random generator");
    b.iter().map(|x| format!("{x:02x}")).collect()
}

impl Relay {
    pub fn new(config: Config) -> Self {
        let now = Instant::now();
        Self {
            state: Arc::new(State {
                limiter: Mutex::new(Limiter::new(config.rates.clone(), config.per_address)),
                global_unknown: Mutex::new(Bucket::new(
                    config.global_unknown_per_min / 60.0,
                    config.global_unknown_burst,
                    now,
                )),
                total: Mutex::new(Bucket::new(config.total_rate, config.total_rate / 4.0, now)),
                config,
                inner: Mutex::new(Inner::default()),
                bridges: AtomicUsize::new(0),
                connections: AtomicUsize::new(0),
                registrations: AtomicU64::new(0),
                joins: AtomicU64::new(0),
                unknown: AtomicU64::new(0),
                rate_limited: AtomicU64::new(0),
                relayed_bytes: AtomicU64::new(0),
                stop: AtomicBool::new(false),
            }),
        }
    }
    /// A relay on a free loopback port, served on a thread (tests).
    pub fn spawn_local(config: Config) -> io::Result<(Self, SocketAddr, JoinHandle<()>)> {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let address = listener.local_addr()?;
        let relay = Self::new(config);
        let r = relay.clone();
        let t = std::thread::spawn(move || r.serve(listener));
        Ok((relay, address, t))
    }
    pub fn counts(&self) -> Counts {
        counts(&self.state)
    }
    pub fn stop(&self) {
        self.state.stop.store(true, Ordering::Relaxed);
    }
    /// Accept connections until [`Relay::stop`].
    pub fn serve(&self, listener: TcpListener) {
        let _ = listener.set_nonblocking(true);
        while !self.state.stop.load(Ordering::Relaxed) {
            match listener.accept() {
                Ok((stream, peer)) => {
                    // Beyond the cap the connection is closed unanswered.
                    if self.state.connections.fetch_add(1, Ordering::Relaxed)
                        >= self.state.config.max_connections
                    {
                        self.state.connections.fetch_sub(1, Ordering::Relaxed);
                        continue;
                    }
                    // Given back when the thread ends, a panic included, or with the closure
                    // when the thread can't start.
                    let slot = ConnSlot(self.state.clone());
                    let _ =
                        std::thread::Builder::new()
                            .name("relay-conn".into())
                            .spawn(move || {
                                let _ = stream.set_nonblocking(false);
                                let _ = handle(&slot.0, stream, peer);
                                drop(slot);
                            });
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(10));
                }
                Err(_) => std::thread::sleep(Duration::from_millis(50)),
            }
        }
    }
}

fn counts(s: &State) -> Counts {
    Counts {
        hosts: locked(&s.inner).hosts.len(),
        bridges: s.bridges.load(Ordering::Relaxed),
        registrations: s.registrations.load(Ordering::Relaxed),
        joins: s.joins.load(Ordering::Relaxed),
        unknown: s.unknown.load(Ordering::Relaxed),
        rate_limited: s.rate_limited.load(Ordering::Relaxed),
        relayed_bytes: s.relayed_bytes.load(Ordering::Relaxed),
    }
}

fn refuse(stream: &mut TcpStream, code: ErrorCode) -> io::Result<()> {
    wire::send(stream, &FromRelay::Error { code, game: None })
}

/// `PROXY TCP4 <src> <dst> <sport> <dport>`: the client's address.
fn proxy_line(line: &[u8]) -> Option<SocketAddr> {
    let text = std::str::from_utf8(line).ok()?.trim_end_matches('\r');
    let parts: Vec<&str> = text.split(' ').collect();
    match parts.as_slice() {
        ["PROXY", "TCP4" | "TCP6", src, _, sport, _] => {
            Some(SocketAddr::new(src.parse().ok()?, sport.parse().ok()?))
        }
        _ => None,
    }
}

/// IPv4 clients of a dual-stack listener show up as `::ffff:a.b.c.d`:
/// their address as IPv4, which is what the other end can dial.
fn unmap(peer: SocketAddr) -> SocketAddr {
    match peer {
        SocketAddr::V6(v6) => match v6.ip().to_ipv4_mapped() {
            Some(v4) => SocketAddr::new(v4.into(), v6.port()),
            None => peer,
        },
        v4 => v4,
    }
}

/// A connection counted against its address's cap ([`limits::Limiter::open_connection`]), given
/// back however the connection ends.
struct OpenSlot(Arc<State>, std::net::IpAddr);
impl OpenSlot {
    fn take(state: &Arc<State>, ip: std::net::IpAddr) -> Option<Self> {
        // Decided with the lock released before a slot exists: a refused one must never be built,
        // its Drop would give back a place it never took (and lock the limiter again).
        let open = locked(&state.limiter).open_connection(ip);
        open.then(|| Self(state.clone(), ip))
    }
}
impl Drop for OpenSlot {
    fn drop(&mut self) {
        locked(&self.0.limiter).close_connection(self.1);
    }
}

/// One of an address's bridges ([`limits::Limiter::open_bridge`]), taken for each end of a bridge
/// and given back when it drops.
struct AddressBridge(Arc<State>, std::net::IpAddr);
impl AddressBridge {
    fn take(state: &Arc<State>, ip: std::net::IpAddr) -> Option<Self> {
        // As for `OpenSlot`: a refused one is never built, its Drop would give back a place it
        // never took.
        let open = locked(&state.limiter).open_bridge(ip);
        open.then(|| Self(state.clone(), ip))
    }
}
impl Drop for AddressBridge {
    fn drop(&mut self) {
        locked(&self.0.limiter).close_bridge(self.1);
    }
}

/// One of `max_connections`, given back when dropped.
struct ConnSlot(Arc<State>);
impl Drop for ConnSlot {
    fn drop(&mut self) {
        self.0.connections.fetch_sub(1, Ordering::Relaxed);
    }
}

/// A host's attach token against the one given: every byte compared, whatever differs first.
fn same_token(a: &str, b: &str) -> bool {
    a.len() == b.len()
        && a.bytes()
            .zip(b.bytes())
            .fold(0u8, |acc, (x, y)| acc | (x ^ y))
            == 0
}

fn handle(state: &Arc<State>, mut stream: TcpStream, peer: SocketAddr) -> io::Result<()> {
    if state.stop.load(Ordering::Relaxed) {
        return Ok(());
    }
    let mut peer = unmap(peer);
    // Counted per address before anything is read: past its cap a connection is closed at once,
    // not held for `first_line` with one of the relay's global slots. Behind the PROXY protocol the
    // client's address is the line the load balancer sends on connect, so it's counted after it.
    let mut open = None;
    // Behind the PROXY protocol only the load balancers may connect: anyone else is closed at
    // once, before the relay holds a slot for `first_line` waiting for a line it would refuse.
    let from_balancer =
        |ip: std::net::IpAddr| state.config.proxy_from.iter().any(|net| net.contains(ip));
    if state.config.proxy_protocol && !from_balancer(peer.ip()) {
        return Ok(());
    }
    if !state.config.proxy_protocol {
        let Some(slot) = OpenSlot::take(state, peer.ip()) else {
            return Ok(());
        };
        open = Some(slot);
    }
    // The first line (and an HTTP request) within `first_line` in all.
    let first_line = horizon_friends::deadline(&stream, state.config.first_line)?;
    stream.set_read_timeout(Some(state.config.first_line))?;
    let _ = stream.set_nodelay(true);
    let _ = horizon_friends::set_tcp_keepalive(&stream);
    let mut line = wire::read_line(&mut stream)?.ok_or(io::ErrorKind::UnexpectedEof)?;
    if state.config.proxy_protocol {
        peer = proxy_line(&line)
            .map(unmap)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "no PROXY line"))?;
        let Some(slot) = OpenSlot::take(state, peer.ip()) else {
            return Ok(());
        };
        open = Some(slot);
        line = wire::read_line(&mut stream)?.ok_or(io::ErrorKind::UnexpectedEof)?;
    }
    if line.starts_with(b"GET ") {
        return http(state, &mut stream, &line, peer);
    }
    drop(first_line);
    let Ok(hello) = serde_json::from_slice::<ToRelay>(&line) else {
        return refuse(&mut stream, ErrorCode::BadRequest);
    };
    match hello {
        ToRelay::Host { v, protocol, game } if v == wire::VERSION => {
            host(state, stream, peer, protocol, game)
        }
        ToRelay::Join {
            v,
            nameplate,
            protocol,
            ..
        } if v == wire::VERSION => join(state, stream, peer, &nameplate, protocol),
        ToRelay::Attach { v, session, token } if v == wire::VERSION => {
            attach(state, stream, peer, session, &token, open)
        }
        _ => refuse(&mut stream, ErrorCode::BadRequest),
    }
}

fn http(state: &State, stream: &mut TcpStream, line: &[u8], peer: SocketAddr) -> io::Result<()> {
    // Drain the request headers (bounded) before answering.
    let mut headers = 0;
    while let Some(h) = wire::read_line(stream)? {
        headers += 1;
        if h.is_empty() || h == b"\r" || headers > 64 {
            break;
        }
    }
    let path = std::str::from_utf8(line)
        .ok()
        .and_then(|l| l.split(' ').nth(1))
        .unwrap_or("");
    let (status, body) = match path {
        "/health" => ("200 OK", counts(state).json()),
        // The address the relay sees for the caller: checks that the hosting
        // platform's proxy passes client addresses through.
        "/whoami" => ("200 OK", format!("{{\"address\":\"{peer}\"}}")),
        _ => ("404 Not Found", "{\"ok\":false}".to_owned()),
    };
    let response = format!(
        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    stream.write_all(response.as_bytes())
}

/// One of an address's open hosts, given back when the host's connection
/// ends, however it ends.
struct HostSlot<'a>(&'a State, std::net::IpAddr);
impl Drop for HostSlot<'_> {
    fn drop(&mut self) {
        locked(&self.0.limiter).close_host(self.1);
    }
}

fn host(
    state: &Arc<State>,
    mut stream: TcpStream,
    peer: SocketAddr,
    protocol: i32,
    game: String,
) -> io::Result<()> {
    let now = Instant::now();
    if !locked(&state.limiter).allow_register(peer.ip(), now) {
        state.rate_limited.fetch_add(1, Ordering::Relaxed);
        return refuse(&mut stream, ErrorCode::RateLimited);
    }
    // One client holding its connections open must not take every host slot.
    if !locked(&state.limiter).open_host(peer.ip()) {
        return refuse(&mut stream, ErrorCode::Full);
    }
    let _slot = HostSlot(state, peer.ip());
    let (tx, rx) = channel();
    let token = random_token();
    let nameplate = {
        let mut inner = locked(&state.inner);
        let kept = state.config.ended_kept;
        // Oldest first, stopping at the first one still kept: a registration costs the entries
        // that expired, not a scan of every nameplate ended in the last `ended_kept`.
        while let Some((n, t)) = inner.ended_order.front().cloned() {
            if now.saturating_duration_since(t) < kept {
                break;
            }
            inner.ended_order.pop_front();
            if inner.ended.get(&n) == Some(&t) {
                inner.ended.remove(&n);
            }
        }
        let mut found = None;
        if inner.hosts.len() < state.config.max_hosts {
            for _ in 0..64 {
                let n = code::nameplate(random_u64() as u32);
                if !inner.hosts.contains_key(&n) && !inner.ended.contains_key(&n) {
                    found = Some(n);
                    break;
                }
            }
        }
        if let Some(n) = &found {
            inner.hosts.insert(
                n.clone(),
                HostEntry {
                    token: token.clone(),
                    protocol,
                    game: game.chars().take(32).collect(),
                    to_host: tx.clone(),
                    pending: 0,
                },
            );
        }
        found
    };
    let Some(nameplate) = nameplate else {
        return refuse(&mut stream, ErrorCode::Full);
    };
    state.registrations.fetch_add(1, Ordering::Relaxed);
    let result = serve_host(state, &mut stream, peer, &nameplate, &token, tx, rx);
    {
        let mut inner = locked(&state.inner);
        if inner
            .hosts
            .get(&nameplate)
            .is_some_and(|h| h.token == token)
        {
            inner.hosts.remove(&nameplate);
            let ended = Instant::now();
            inner.ended_order.push_back((nameplate.clone(), ended));
            inner.ended.insert(nameplate, ended);
        }
    }
    let _ = stream.shutdown(Shutdown::Both);
    result
}

/// The host's control connection: joins and pings out, pongs in. A host
/// silent for `host_timeout` is gone.
fn serve_host(
    state: &Arc<State>,
    stream: &mut TcpStream,
    peer: SocketAddr,
    nameplate: &str,
    token: &str,
    tx: Sender<Out>,
    rx: Receiver<Out>,
) -> io::Result<()> {
    wire::send(
        stream,
        &FromRelay::Registered {
            nameplate: nameplate.to_owned(),
            token: token.to_owned(),
            observed: Some(peer.to_string()),
        },
    )?;
    let mut reader = stream.try_clone()?;
    reader.set_read_timeout(Some(state.config.host_timeout))?;
    std::thread::Builder::new()
        .name("relay-host-read".into())
        .spawn(move || {
            while let Ok(Some(_)) = wire::read_line(&mut reader) {}
            let _ = tx.send(Out::Closed);
        })?;
    // A ping every `ping_every`, whatever else is sent meanwhile: the host only speaks to answer a ping, so
    // pings held off by a stream of joins would let `host_timeout` end a host that is alive.
    let mut next_ping = Instant::now() + state.config.ping_every;
    while !state.stop.load(Ordering::Relaxed) {
        match rx.recv_timeout(next_ping.saturating_duration_since(Instant::now())) {
            Ok(Out::Line(m)) => wire::send(stream, &m)?,
            Ok(Out::Closed) | Err(RecvTimeoutError::Disconnected) => break,
            Err(RecvTimeoutError::Timeout) => {}
        }
        if Instant::now() >= next_ping {
            wire::send(stream, &FromRelay::Ping)?;
            next_ping = Instant::now() + state.config.ping_every;
        }
    }
    Ok(())
}

/// One of `max_bridges`, reserved when a guest is matched with its host and given back when it drops:
/// on every way out of the join (no attach, a refusal, an error, a panic) and at the bridge's end. A
/// reservation counts from the match, not from the bridge, so joins waiting for their host's attach
/// can't add up past the cap.
struct BridgeSlot<'a>(&'a AtomicUsize);
impl<'a> BridgeSlot<'a> {
    fn take(count: &'a AtomicUsize, max: usize) -> Option<Self> {
        if count.fetch_add(1, Ordering::AcqRel) >= max {
            count.fetch_sub(1, Ordering::AcqRel);
            return None;
        }
        Some(Self(count))
    }
}
impl Drop for BridgeSlot<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

enum Lookup<'a> {
    Found(Sender<Out>, BridgeSlot<'a>),
    Unknown,
    Ended,
    Version(String),
    Full,
}

fn join(
    state: &Arc<State>,
    mut stream: TcpStream,
    peer: SocketAddr,
    nameplate: &str,
    protocol: i32,
) -> io::Result<()> {
    let now = Instant::now();
    state.joins.fetch_add(1, Ordering::Relaxed);
    // The site's budget for unknown codes is checked before the lookup, so its refusal says
    // nothing about whether the nameplate exists. The relay-wide one only refuses unknown codes:
    // a few sites can keep it empty, and a guest with a real code must still get in then. While
    // it is spent a refusal does tell a prober a code is unknown; guessing a code's secret half
    // stays capped by its host (five tries a code, fifty a session).
    let allowed = {
        let mut limiter = locked(&state.limiter);
        limiter.allow_join(peer.ip(), now) && limiter.site_unknown_has(peer.ip(), now)
    };
    let global_spent = !locked(&state.global_unknown).has(now);
    if !allowed {
        state.rate_limited.fetch_add(1, Ordering::Relaxed);
        return refuse(&mut stream, ErrorCode::RateLimited);
    }
    let Some(nameplate) = code::parse_nameplate(nameplate) else {
        return refuse(&mut stream, ErrorCode::BadRequest);
    };
    // The nameplate's own budget: what one address set can take of the global unknown budget for
    // a single short code. Checked before the lookup like the other budgets, so a refusal says
    // nothing about whether the code exists. It counts unknown short codes only, so a wrong secret
    // for an existing code stays the host's limit (five, then it retires the code), not the
    // relay's.
    if !locked(&state.limiter).nameplate_unknown_has(&nameplate, now) {
        state.rate_limited.fetch_add(1, Ordering::Relaxed);
        return refuse(&mut stream, ErrorCode::RateLimited);
    }
    // The guest's end of the bridge, counted for its address before the lookup and given back
    // however this join ends; a refusal is told after the lookup, so an unknown code still is one.
    let guest_bridge = AddressBridge::take(state, peer.ip());
    let session = random_u64();
    let (atx, arx) = sync_channel(1);
    let lookup = {
        let mut inner = locked(&state.inner);
        let ended = inner
            .ended
            .get(&nameplate)
            .is_some_and(|t| now.saturating_duration_since(*t) < state.config.ended_kept);
        let lookup = match inner.hosts.get_mut(&nameplate) {
            None if ended => Lookup::Ended,
            None => Lookup::Unknown,
            Some(h) if h.protocol != protocol => Lookup::Version(h.game.clone()),
            Some(h) if h.pending >= state.config.max_pending_per_host => Lookup::Full,
            Some(_) if guest_bridge.is_none() => Lookup::Full,
            Some(h) => match BridgeSlot::take(&state.bridges, state.config.max_bridges) {
                Some(slot) => {
                    h.pending += 1;
                    Lookup::Found(h.to_host.clone(), slot)
                }
                None => Lookup::Full,
            },
        };
        if matches!(lookup, Lookup::Found(..)) {
            inner.pending.insert(
                session,
                Pending {
                    nameplate: nameplate.clone(),
                    attach: atx,
                },
            );
        }
        lookup
    };
    let (to_host, slot) = match lookup {
        Lookup::Found(tx, slot) => (tx, slot),
        Lookup::Unknown if global_spent => {
            state.rate_limited.fetch_add(1, Ordering::Relaxed);
            return refuse(&mut stream, ErrorCode::RateLimited);
        }
        Lookup::Unknown => {
            state.unknown.fetch_add(1, Ordering::Relaxed);
            {
                let mut limiter = locked(&state.limiter);
                limiter.unknown(peer.ip(), now);
                limiter.nameplate_unknown_take(&nameplate, now);
                limiter.site_unknown_take(peer.ip(), now);
            }
            locked(&state.global_unknown).try_take(now);
            return refuse(&mut stream, ErrorCode::UnknownCode);
        }
        Lookup::Ended => return refuse(&mut stream, ErrorCode::Ended),
        Lookup::Full => return refuse(&mut stream, ErrorCode::Full),
        Lookup::Version(game) => {
            return wire::send(
                &mut stream,
                &FromRelay::Error {
                    code: ErrorCode::VersionMismatch,
                    game: Some(game),
                },
            );
        }
    };
    let _ = to_host.send(Out::Line(FromRelay::Join { session }));
    let attached = arx.recv_timeout(state.config.attach_wait);
    {
        let mut inner = locked(&state.inner);
        inner.pending.remove(&session);
        if let Some(h) = inner.hosts.get_mut(&nameplate) {
            h.pending = h.pending.saturating_sub(1);
        }
    }
    match attached {
        Ok((host, host_peer, _host_open)) => {
            // The host's end counts for its address too, for as long as the bridge lives.
            let Some(_host_bridge) = AddressBridge::take(state, host_peer.ip()) else {
                return refuse(&mut stream, ErrorCode::Full);
            };
            bridge(state, stream, peer, host, host_peer, session, slot)
        }
        Err(_) => {
            drop(slot);
            refuse(&mut stream, ErrorCode::HostUnreachable)
        }
    }
}

fn attach(
    state: &Arc<State>,
    mut stream: TcpStream,
    peer: SocketAddr,
    session: u64,
    token: &str,
    open: Option<OpenSlot>,
) -> io::Result<()> {
    let target = {
        let inner = locked(&state.inner);
        inner
            .pending
            .get(&session)
            .filter(|p| {
                inner
                    .hosts
                    .get(&p.nameplate)
                    .is_some_and(|h| same_token(&h.token, token))
            })
            .map(|p| p.attach.clone())
    };
    match target {
        Some(tx) => match tx.try_send((stream, peer, open)) {
            Ok(()) => Ok(()),
            Err(
                std::sync::mpsc::TrySendError::Full((mut stream, ..))
                | std::sync::mpsc::TrySendError::Disconnected((mut stream, ..)),
            ) => refuse(&mut stream, ErrorCode::BadRequest),
        },
        None => refuse(&mut stream, ErrorCode::BadRequest),
    }
}

/// Tell both ends they are bridged, then copy each way until either ends. `_slot` (the guest's
/// reservation of one of `max_bridges`) is given back when this returns, however it returns.
fn bridge(
    state: &Arc<State>,
    mut guest: TcpStream,
    guest_peer: SocketAddr,
    mut host: TcpStream,
    host_peer: SocketAddr,
    session: u64,
    _slot: BridgeSlot<'_>,
) -> io::Result<()> {
    (|| -> io::Result<()> {
        wire::send(
            &mut guest,
            &FromRelay::Bridged {
                session,
                observed: Some(guest_peer.to_string()),
            },
        )?;
        wire::send(
            &mut host,
            &FromRelay::Bridged {
                session,
                observed: Some(host_peer.to_string()),
            },
        )?;
        let idle = state.config.idle;
        for s in [&guest, &host] {
            if cfg!(windows) {
                s.set_read_timeout(Some(idle.min(WAITING_TURN)))?;
            } else {
                s.set_read_timeout(Some(idle))?;
            }
            // Both directions can be blocked in write_all, with no pending read to time out.
            s.set_write_timeout(Some(idle))?;
            let _ = s.set_nodelay(true);
            let _ = horizon_friends::set_tcp_keepalive(s);
        }
        let (g, h, st) = (guest.try_clone()?, host.try_clone()?, state.clone());
        let ended = Arc::new(AtomicBool::new(false));
        let other = ended.clone();
        let up = std::thread::Builder::new()
            .name("relay-copy".into())
            .spawn(move || copy(&st, g, h, &other))?;
        copy(state, host, guest, &ended);
        let _ = up.join();
        Ok(())
    })()
}

/// How long a read waits on Windows before looking whether the bridge has ended.
const WAITING_TURN: Duration = Duration::from_millis(100);

/// Whether `from` has something to read, a close included, before `idle` runs out or the other
/// direction ends. For Windows, where `shutdown` wakes neither a read nor a write blocked on another
/// handle of the socket. Peeking, so a wait that times out can't lose bytes.
fn wait_for_data(from: &TcpStream, idle: Duration, ended: &AtomicBool) -> bool {
    let since = Instant::now();
    while !ended.load(Ordering::Relaxed) && since.elapsed() < idle {
        match from.peek(&mut [0]) {
            Ok(_) => return true,
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                ) => {}
            Err(_) => return false,
        }
    }
    false
}

fn copy(state: &State, mut from: TcpStream, mut to: TcpStream, ended: &AtomicBool) {
    let rate = state.config.session_rate;
    let mut bucket = Bucket::new(rate, (rate / 2.0).max(16384.0), Instant::now());
    let mut buf = [0u8; 16 * 1024];
    loop {
        if cfg!(windows) && !wait_for_data(&from, state.config.idle, ended) {
            break;
        }
        let n = match from.read(&mut buf) {
            Ok(0) | Err(_) => break,
            Ok(n) => n,
        };
        let now = Instant::now();
        let wait = bucket
            .take(n as f64, now)
            .max(locked(&state.total).take(n as f64, now));
        if !wait.is_zero() {
            std::thread::sleep(wait);
        }
        if to.write_all(&buf[..n]).is_err() {
            break;
        }
        state.relayed_bytes.fetch_add(n as u64, Ordering::Relaxed);
    }
    ended.store(true, Ordering::Relaxed);
    let _ = from.shutdown(Shutdown::Both);
    let _ = to.shutdown(Shutdown::Both);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_poisoned_lock_still_opens() {
        let mutex = Arc::new(Mutex::new(7));
        let held = mutex.clone();
        let _ = std::thread::spawn(move || {
            let _guard = held.lock().unwrap();
            panic!("a connection's thread panics holding the lock");
        })
        .join();
        assert!(mutex.is_poisoned());
        assert_eq!(*locked(&mutex), 7);
    }

    #[test]
    fn mapped_addresses_become_ipv4() {
        assert_eq!(
            unmap("[::ffff:203.0.113.7]:5000".parse().unwrap()),
            "203.0.113.7:5000".parse().unwrap()
        );
        let v6: SocketAddr = "[2001:db8::1]:5000".parse().unwrap();
        assert_eq!(unmap(v6), v6);
    }

    #[test]
    fn bandwidth_settings_reject_nonfinite_values() {
        for rate in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            for (name, config) in [
                (
                    "RELAY_SESSION_KBPS",
                    Config {
                        session_rate: rate,
                        ..Config::default()
                    },
                ),
                (
                    "RELAY_TOTAL_MBPS",
                    Config {
                        total_rate: rate,
                        ..Config::default()
                    },
                ),
            ] {
                assert_eq!(config.check(), Err(format!("{name} must be finite")));
            }
        }
        for rate in [-1.0, 0.0, 1.0, 1_048_576.0] {
            assert!(
                Config {
                    session_rate: rate,
                    total_rate: rate,
                    ..Config::default()
                }
                .check()
                .is_ok()
            );
        }
    }

    #[test]
    fn proxy_protocol_needs_its_load_balancers() {
        let on = Config {
            proxy_protocol: true,
            ..Config::default()
        };
        assert!(on.check().unwrap_err().contains("RELAY_PROXY_FROM"));
        let listed = Config {
            proxy_from: Net::parse_list("10.0.0.0/8, 2001:db8::/32,192.0.2.7").unwrap(),
            ..on
        };
        assert!(listed.check().is_ok());
        assert!(Config::default().check().is_ok());
        for bad in ["10.0.0.0/33", "nope", "10.0.0.1/x", "::/129"] {
            assert!(Net::parse_list(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn documented_relay_defaults_match_config() {
        // Check the value cells, not the explanations that follow them.
        fn row(name: &str) -> impl Iterator<Item = &'static str> {
            let guide = include_str!("../../../docs/play-with-friends.md");
            let mut rows = guide.lines().filter_map(|line| {
                let mut cells = line.trim().strip_prefix('|')?.split('|').map(str::trim);
                (cells.next()?.trim_matches('`') == name).then_some(cells)
            });
            let cells = rows
                .next()
                .unwrap_or_else(|| panic!("missing row in guide: {name}"));
            assert!(rows.next().is_none(), "duplicate row in guide: {name}");
            cells
        }

        fn check(name: &str, expected: impl std::fmt::Display) {
            let value = row(name).next().expect("missing value");
            assert_eq!(
                value,
                expected.to_string(),
                "{name} in play-with-friends.md"
            );
        }

        fn rate(name: &str, per_minute: f64, burst: f64) {
            let mut cells = row(name);
            assert_eq!(
                cells.next().unwrap(),
                per_minute.to_string(),
                "{name} per minute"
            );
            assert_eq!(cells.next().unwrap(), burst.to_string(), "{name} burst");
        }

        let config = Config::default();
        let rates = &config.rates;
        check("RELAY_MAX_HOSTS", config.max_hosts);
        check("RELAY_MAX_HOSTS_PER_ADDRESS", rates.hosts_per_address);
        check("RELAY_MAX_OPEN_PER_ADDRESS", rates.open_per_address);
        check("RELAY_MAX_BRIDGES_PER_ADDRESS", rates.bridges_per_address);
        check("RELAY_MAX_BRIDGES", config.max_bridges);
        check("RELAY_MAX_PENDING_PER_HOST", config.max_pending_per_host);
        check("RELAY_MAX_CONNECTIONS", config.max_connections);
        check("RELAY_SESSION_KBPS", config.session_rate / 1024.0);
        check("RELAY_TOTAL_MBPS", config.total_rate * 8.0 / 1_000_000.0);
        check(
            "RELAY_GLOBAL_UNKNOWN_PER_MIN",
            config.global_unknown_per_min,
        );
        check(
            "RELAY_NAMEPLATE_UNKNOWN_PER_MIN",
            rates.nameplate_unknown_per_min,
        );
        check(
            "RELAY_NAMEPLATE_UNKNOWN_BURST",
            rates.nameplate_unknown_burst,
        );
        check("RELAY_PER_ADDRESS_LIMITS", u8::from(config.per_address));
        check("RELAY_PROXY_PROTOCOL", u8::from(config.proxy_protocol));

        rate(
            "Host registrations per address",
            rates.register_per_min,
            rates.register_burst,
        );
        rate(
            "Host registrations per site",
            rates.site_register_per_min,
            rates.site_register_burst,
        );
        rate("Joins per address", rates.join_per_min, rates.join_burst);
        rate(
            "Unknown short codes per site",
            rates.site_unknown_per_min,
            rates.site_unknown_burst,
        );
        check("Unknown short codes per address", rates.unknown_limit);

        // Do not round a changed timeout down to the documented minute.
        let minutes = |d: Duration| format!("{} min", d.as_secs_f64() / 60.0);
        let seconds = |d: Duration| format!("{} s", d.as_secs_f64());
        check("Unknown code window", minutes(rates.unknown_window));
        check("Join block", minutes(rates.block));
        check("Stream idle timeout", seconds(config.idle));
        check("First line timeout", seconds(config.first_line));
        check("Ping interval", seconds(config.ping_every));
        check("Host timeout", seconds(config.host_timeout));
        check("Ended code retention", minutes(config.ended_kept));
    }

    /// A `RELAY_*` value that does not parse is an error naming the variable, not a default kept without a
    /// word: `RELAY_PER_ADDRESS_LIMITS=false` behind a proxy left every client counted as one address.
    #[test]
    fn a_setting_that_does_not_parse_is_refused() {
        for (name, value) in [
            ("RELAY_PER_ADDRESS_LIMITS", "false"),
            ("RELAY_PROXY_PROTOCOL", "true"),
            ("RELAY_MAX_HOSTS", "ten"),
            ("RELAY_MAX_HOSTS_PER_ADDRESS", "-1"),
            ("RELAY_SESSION_KBPS", "fast"),
            ("RELAY_TOTAL_MBPS", "100Mbps"),
            ("RELAY_NAMEPLATE_UNKNOWN_BURST", "1,5"),
        ] {
            let error = Config::from_vars(|n| (n == name).then(|| value.to_string())).unwrap_err();
            assert!(error.contains(name) && error.contains(value), "{error}");
        }
        // The same names with values that parse apply, spaces around them are ignored, and an empty
        // or unset one keeps its default.
        let set = |name: &'static str, value: &'static str| {
            Config::from_vars(move |n| (n == name).then(|| value.to_string())).unwrap()
        };
        let defaults = Config::default();
        assert_eq!(set("RELAY_MAX_HOSTS", " 7 ").max_hosts, 7);
        assert!(!set("RELAY_PER_ADDRESS_LIMITS", "0").per_address);
        assert_eq!(set("RELAY_SESSION_KBPS", "2.5").session_rate, 2.5 * 1024.0);
        assert_eq!(set("RELAY_MAX_HOSTS", "").max_hosts, defaults.max_hosts);
        assert_eq!(
            set("RELAY_MAX_BRIDGES", "  ").max_bridges,
            defaults.max_bridges
        );
        assert_eq!(set("RELAY_UNKNOWN", "x").max_hosts, defaults.max_hosts);
        // A list of load balancers still names its variable when it is wrong.
        let error = Config::from_vars(|n| (n == "RELAY_PROXY_FROM").then(|| "nowhere".to_string()))
            .unwrap_err();
        assert!(error.starts_with("RELAY_PROXY_FROM: "), "{error}");
        // `PORT` goes the same way: `PORT=70000` listened on 7000.
        let port =
            |value: &'static str| listen_port(move |n| (n == "PORT").then(|| value.to_string()));
        for value in ["70000", "http", "-1", "7000/tcp"] {
            let error = port(value).unwrap_err();
            assert!(error.contains("PORT") && error.contains(value), "{error}");
        }
        assert_eq!(port(" 7100 "), Ok(7100));
        assert_eq!(port(""), Ok(7000));
        assert_eq!(listen_port(|_| None), Ok(7000));
    }

    #[test]
    fn ranges_hold_their_addresses() {
        let ip = |s: &str| s.parse::<std::net::IpAddr>().unwrap();
        let ten = Net::parse("10.0.0.0/8").unwrap();
        assert!(ten.contains(ip("10.200.3.4")) && !ten.contains(ip("11.0.0.1")));
        assert!(
            ten.contains(ip("::ffff:10.1.1.1")),
            "IPv4 on a dual-stack listener"
        );
        let one = Net::parse("192.0.2.7").unwrap();
        assert!(one.contains(ip("192.0.2.7")) && !one.contains(ip("192.0.2.8")));
        let v6 = Net::parse("2001:db8::/32").unwrap();
        assert!(v6.contains(ip("2001:db8:1::5")) && !v6.contains(ip("2001:db9::1")));
        assert!(!v6.contains(ip("10.0.0.1")));
        assert!(Net::parse("0.0.0.0/0").unwrap().contains(ip("203.0.113.1")));
    }

    #[test]
    fn proxy_lines() {
        assert_eq!(
            proxy_line(b"PROXY TCP4 203.0.113.7 10.0.0.1 51000 7000\r"),
            Some("203.0.113.7:51000".parse().unwrap())
        );
        assert_eq!(
            proxy_line(b"PROXY TCP6 2001:db8::1 2001:db8::2 51000 7000"),
            Some("[2001:db8::1]:51000".parse().unwrap())
        );
        assert_eq!(proxy_line(b"PROXY UNKNOWN"), None);
        assert_eq!(proxy_line(b"{\"op\":\"pong\"}"), None);
    }
}

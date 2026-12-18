//! `http_get`: a server mod's HTTP GET, run on a thread of its own and answered through the `http_response` hook
//! at the start of a later server tick, so the tick never waits for the network. What a mod may reach is the
//! server admin's `[mod_http]` table in `server.toml` (`horizon_server_files::mod_http`) together with the `[native]
//! http` of the mod's own loaded package; both must say yes, and by default neither does. A client mod needs only the
//! package's `[native] http`, and reaches public addresses only.
use super::Game;
use horizon_server_files::mod_http::{
    Allowed, ModHttp, ModHttpRule, Target, UrlRefusal, allow_public,
};
use mod_api::{HttpFailure, HttpOutcome, HttpRefusal, HttpTicket, MAX_PENDING_HTTP};
use std::collections::{HashMap, VecDeque};
use std::io::Read;
use std::net::{SocketAddr, ToSocketAddrs};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, LazyLock, Mutex, RwLock};
use std::time::Instant;

/// The admin's tables, set once by the dedicated server's start. Without them (a client, a singleplayer world)
/// every table is empty and nothing is allowed.
static RULES: RwLock<ModHttp> = RwLock::new(ModHttp(std::collections::BTreeMap::new()));

/// How many requests may be active at once, all mods and worlds together. A request is active until its last thread
/// has exited (a resolver that never answers keeps it) and its answer was handed over or dropped, so a world
/// closing does not free the places of threads still running.
const MAX_ACTIVE_HTTP: usize = 32;
/// The most answers one tick hands over.
const ANSWERS_PER_TICK: usize = 16;
/// The body bytes after which a tick hands over no further answer (it always hands over one).
const ANSWER_BYTES_PER_TICK: usize = 8 << 20;

static ACTIVE: LazyLock<Arc<ActiveLimit>> =
    LazyLock::new(|| Arc::new(ActiveLimit::new(MAX_ACTIVE_HTTP)));

impl Game<'_> {
    /// Installs the admin's `[mod_http]` tables (already checked) when the dedicated server starts.
    pub(in crate::game) fn set_mod_http(&mut self, rules: ModHttp) {
        *RULES.write().unwrap_or_else(|e| e.into_inner()) = rules;
    }
}

pub(super) fn rule_for(owner: &str) -> Option<ModHttpRule> {
    RULES
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .rule(owner)
        .cloned()
}

/// The process-wide count of active requests, in all and per mod.
pub(super) struct ActiveLimit {
    max: usize,
    per_mod: usize,
    /// Active requests in all, and each mod's.
    now: Mutex<(usize, HashMap<&'static str, usize>)>,
}

impl ActiveLimit {
    pub(super) fn new(max: usize) -> Self {
        Self::with_per_mod(max, MAX_PENDING_HTTP)
    }

    pub(super) fn with_per_mod(max: usize, per_mod: usize) -> Self {
        Self {
            max,
            per_mod,
            now: Mutex::new((0, HashMap::new())),
        }
    }

    /// A place for one of `owner`'s requests, or None when every place is taken or the mod holds
    /// `MAX_PENDING_HTTP` already: one mod's stuck resolvers cannot take the other mods' places.
    pub(super) fn take(self: &Arc<Self>, owner: &'static str) -> Option<Arc<Slot>> {
        let mut now = self.now.lock().unwrap_or_else(|e| e.into_inner());
        let (all, mods) = &mut *now;
        let mine = mods.entry(owner).or_insert(0);
        if *all >= self.max || *mine >= self.per_mod {
            return None;
        }
        *all += 1;
        *mine += 1;
        Some(Arc::new(Slot(self.clone(), owner)))
    }

    #[cfg(test)]
    fn active(&self) -> usize {
        self.now.lock().unwrap_or_else(|e| e.into_inner()).0
    }
}

/// A request's place in its [`ActiveLimit`], shared by its threads and its answer: free once all are gone.
pub(super) struct Slot(Arc<ActiveLimit>, &'static str);

impl Drop for Slot {
    fn drop(&mut self) {
        let mut now = self.0.now.lock().unwrap_or_else(|e| e.into_inner());
        let (all, mods) = &mut *now;
        *all -= 1;
        if let Some(mine) = mods.get_mut(self.1) {
            *mine -= 1;
            if *mine == 0 {
                mods.remove(self.1);
            }
        }
    }
}

/// How a name becomes addresses: the system's resolver, or a test's.
type Resolve = fn(&str, u16) -> std::io::Result<Vec<SocketAddr>>;

fn system_resolve(name: &str, port: u16) -> std::io::Result<Vec<SocketAddr>> {
    (name, port).to_socket_addrs().map(Iterator::collect)
}

/// A finished request, on its way back to the mod that made it.
pub(super) struct Done {
    pub(super) owner: &'static str,
    pub(super) ticket: HttpTicket,
    pub(super) token: u64,
    pub(super) outcome: HttpOutcome,
    /// The request stays active until its answer is handed over or dropped.
    _slot: Arc<Slot>,
}

/// The requests of the running world: dropped whenever a world opens or closes, so an answer never reaches the
/// next world (the threads finish and find the channel closed).
pub(super) struct HttpQueue {
    next_id: u64,
    /// How many requests each mod has waiting for their answer.
    pending: HashMap<&'static str, usize>,
    send: Sender<Done>,
    receive: Receiver<Done>,
    /// The answers that had arrived at a tick's start, oldest first, waiting for their tick's turn.
    ready: VecDeque<Done>,
    /// What this tick has handed over so far: answers and body bytes.
    given: (usize, usize),
    active: Arc<ActiveLimit>,
    resolve: Resolve,
}

impl Default for HttpQueue {
    fn default() -> Self {
        Self::with(ACTIVE.clone(), system_resolve)
    }
}

impl HttpQueue {
    fn with(active: Arc<ActiveLimit>, resolve: Resolve) -> Self {
        let (send, receive) = channel();
        Self {
            next_id: 0,
            pending: HashMap::new(),
            send,
            receive,
            ready: VecDeque::new(),
            given: (0, 0),
            active,
            resolve,
        }
    }

    /// The world closed or opened: nothing carries over. Threads still running keep their places.
    pub(super) fn clear(&mut self) {
        *self = Self::with(self.active.clone(), self.resolve);
    }

    /// Starts `url` for `owner` under `rule` (its admin table, none when it has no table) and returns its ticket.
    pub(super) fn start(
        &mut self,
        owner: &'static str,
        url: &str,
        token: u64,
        rule: Option<&ModHttpRule>,
    ) -> Result<HttpTicket, HttpRefusal> {
        // An absent table allows nothing, but a bad URL is still reported as one.
        let none = ModHttpRule::default();
        let rule = rule.unwrap_or(&none);
        let allowed = rule.allow(url).map_err(url_refusal)?;
        self.start_allowed(owner, token, allowed, rule.max_body_bytes(), rule.timeout())
    }

    /// Starts `url` for a client mod: public addresses only, with the default body and time limits.
    pub(super) fn start_public(
        &mut self,
        owner: &'static str,
        url: &str,
        token: u64,
    ) -> Result<HttpTicket, HttpRefusal> {
        let rule = ModHttpRule::default();
        let allowed = allow_public(url).map_err(url_refusal)?;
        self.start_allowed(owner, token, allowed, rule.max_body_bytes(), rule.timeout())
    }

    fn start_allowed(
        &mut self,
        owner: &'static str,
        token: u64,
        allowed: Allowed,
        max_body: u64,
        timeout: std::time::Duration,
    ) -> Result<HttpTicket, HttpRefusal> {
        let waiting = self.pending.entry(owner).or_insert(0);
        if *waiting >= MAX_PENDING_HTTP {
            return Err(HttpRefusal::TooMany);
        }
        let slot = self.active.take(owner).ok_or(HttpRefusal::TooMany)?;
        // One deadline for the whole request, from now: resolving, connecting, TLS and the body.
        let deadline = Instant::now() + timeout;
        let ticket = HttpTicket(self.next_id + 1);
        let (send, resolve) = (self.send.clone(), self.resolve);
        std::thread::Builder::new()
            .name("mod-http".into())
            .spawn(move || {
                let outcome = fetch(owner, &allowed, max_body, deadline, resolve, &slot);
                // A closed channel: the world is gone, nobody to tell.
                let _ = send.send(Done {
                    owner,
                    ticket,
                    token,
                    outcome,
                    _slot: slot,
                });
            })
            // No thread to run it on: the same answer as a full queue.
            .map_err(|_| HttpRefusal::TooMany)?;
        *waiting += 1;
        self.next_id += 1;
        Ok(ticket)
    }

    /// The tick's boundary for answers, once a tick after it handed them over: what has arrived by now is the next
    /// tick's, with a fresh budget. So no answer is handed over in the tick its request was made, whatever hook
    /// made it, and a hook that starts requests cannot keep the drain going.
    pub(super) fn take_arrived(&mut self) {
        self.ready.extend(self.receive.try_iter());
        self.given = (0, 0);
    }

    /// The next answer this tick hands over, in the order they finished. A tick hands over at most
    /// `ANSWERS_PER_TICK`, and none after `ANSWER_BYTES_PER_TICK` of bodies; the rest wait for the next tick. One at
    /// a time, so a hook that panics leaves the rest waiting.
    pub(super) fn pop_ready(&mut self) -> Option<Done> {
        let (count, bytes) = self.given;
        if count >= ANSWERS_PER_TICK || bytes >= ANSWER_BYTES_PER_TICK {
            return None;
        }
        let done = self.ready.pop_front()?;
        let size = match &done.outcome {
            HttpOutcome::Response { body, .. } => body.len(),
            _ => 0,
        };
        self.given = (count + 1, bytes.saturating_add(size));
        if let Some(waiting) = self.pending.get_mut(done.owner) {
            *waiting = waiting.saturating_sub(1);
        }
        Some(done)
    }
}

/// The HTTP queue as every game of a server holds it: a region game shares the server game's
/// (`share_world_from`), so requests started on a worker region are drained and delivered by the
/// server's tick start.
#[derive(Clone, Default)]
pub(super) struct SharedHttpQueue(Arc<Mutex<HttpQueue>>);

impl SharedHttpQueue {
    fn lock(&self) -> std::sync::MutexGuard<'_, HttpQueue> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub(super) fn clear(&self) {
        self.lock().clear();
    }

    pub(super) fn start(
        &self,
        owner: &'static str,
        url: &str,
        token: u64,
        rule: Option<&ModHttpRule>,
    ) -> Result<HttpTicket, HttpRefusal> {
        self.lock().start(owner, url, token, rule)
    }

    pub(super) fn start_public(
        &self,
        owner: &'static str,
        url: &str,
        token: u64,
    ) -> Result<HttpTicket, HttpRefusal> {
        self.lock().start_public(owner, url, token)
    }

    pub(super) fn take_arrived(&self) {
        self.lock().take_arrived();
    }

    pub(super) fn pop_ready(&self) -> Option<Done> {
        self.lock().pop_ready()
    }
}

/// One GET for `owner` to `allowed`. Its host is resolved once, every address checked against the admin's table,
/// and only those addresses dialled, under the URL's own host name for HTTP and TLS. The answer comes by `deadline`,
/// whatever the network does: the lookup and the exchange each run where the wait for them can stop.
fn fetch(
    owner: &str,
    allowed: &Allowed,
    max_body: u64,
    deadline: Instant,
    resolve: Resolve,
    slot: &Arc<Slot>,
) -> HttpOutcome {
    let addresses = match &allowed.host {
        Target::Address(ip) => vec![SocketAddr::new(*ip, allowed.port)],
        Target::Name(name) => match resolve_by(name, allowed.port, deadline, resolve, slot) {
            Ok(addresses) => addresses,
            Err(failure) => return HttpOutcome::Failed(failure),
        },
    };
    if addresses.is_empty() {
        return HttpOutcome::Failed(HttpFailure::Connection);
    }
    if let Some(local) = addresses
        .iter()
        .find(|address| !allowed.may_dial(address.ip()))
    {
        // The host and port only: the URL's path, query and fragment may carry a token.
        let host = match &allowed.host {
            Target::Name(name) => name.clone(),
            Target::Address(ip) => ip.to_string(),
        };
        log::warn!(
            "mod {owner}: http_get to {host} port {}: refused: it resolves to the local address {}, which needs the \
             address itself in `hosts` or the name in `local_hosts`",
            allowed.port,
            local.ip()
        );
        return HttpOutcome::Failed(HttpFailure::Connection);
    }
    let url = allowed.url.clone();
    // ureq bounds each TLS handshake read by the time left at connect, not the handshake as a whole: the wait for the
    // exchange stops at the deadline.
    by_deadline("mod-http-io", deadline, slot, move || {
        get(&url, addresses, max_body, deadline)
    })
    .unwrap_or_else(HttpOutcome::Failed)
}

/// Runs `work` on a thread of its own and waits for it no longer than `deadline`: `Timeout` when the deadline passes
/// first. Work that cannot be stopped (the system resolver, a TLS handshake) and outlives the wait keeps the request's
/// place until it ends.
fn by_deadline<T: Send + 'static>(
    name: &str,
    deadline: Instant,
    slot: &Arc<Slot>,
    work: impl FnOnce() -> T + Send + 'static,
) -> Result<T, HttpFailure> {
    let (send, receive) = channel();
    let slot = slot.clone();
    std::thread::Builder::new()
        .name(name.into())
        .spawn(move || {
            let done = work();
            // Its work is over: the place stays the request's through the waiting thread, so an answer handed
            // over is never followed by a helper still counted.
            let at = Instant::now();
            drop(slot);
            let _ = send.send((done, at));
        })
        .map_err(|_| HttpFailure::Connection)?;
    wait_until(&receive, deadline)
}

/// Waits for a helper's result, finished at the time it carries, no longer than `deadline`. A result finished after
/// the deadline is a `Timeout` too: the receive takes a queued result before it reads the clock, so a waiting thread
/// that wakes late would otherwise hand over what the helper got past the deadline.
fn wait_until<T>(receive: &Receiver<(T, Instant)>, deadline: Instant) -> Result<T, HttpFailure> {
    match receive.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
        Ok((done, at)) if at <= deadline => Ok(done),
        Ok(_) | Err(RecvTimeoutError::Timeout) => Err(HttpFailure::Timeout),
        Err(RecvTimeoutError::Disconnected) => Err(HttpFailure::Connection),
    }
}

/// Resolves `name`, waiting no longer than `deadline` ([`by_deadline`]).
fn resolve_by(
    name: &str,
    port: u16,
    deadline: Instant,
    resolve: Resolve,
    slot: &Arc<Slot>,
) -> Result<Vec<SocketAddr>, HttpFailure> {
    let name = name.to_owned();
    by_deadline("mod-http-dns", deadline, slot, move || resolve(&name, port))?
        .map_err(|_| HttpFailure::Connection)
}

/// The GET itself, to `addresses` only: any status is a response, a redirect is not followed, and the body is read
/// only up to `max_body` bytes.
fn get(url: &str, addresses: Vec<SocketAddr>, max_body: u64, deadline: Instant) -> HttpOutcome {
    let left = deadline.saturating_duration_since(Instant::now());
    if left.is_zero() {
        return HttpOutcome::Failed(HttpFailure::Timeout);
    }
    let agent = ureq::AgentBuilder::new()
        .redirects(0)
        // ureq's own connect limit (30 s unless set) would replace the request's for connecting.
        .timeout_connect(left)
        .timeout(left)
        .resolver(move |_: &str| -> std::io::Result<Vec<SocketAddr>> { Ok(addresses.clone()) })
        .user_agent("Horizon-Mod-Http")
        .build();
    let response = match agent.get(url).call() {
        Ok(response) | Err(ureq::Error::Status(_, response)) => response,
        Err(ureq::Error::Transport(transport)) => {
            return HttpOutcome::Failed(failure(&transport));
        }
    };
    let status = response.status();
    let announced = response
        .header("content-length")
        .and_then(|length| length.trim().parse::<u64>().ok());
    if announced.is_some_and(|length| length > max_body) {
        return HttpOutcome::Failed(HttpFailure::TooLarge);
    }
    let mut body = Vec::new();
    if let Err(error) = response
        .into_reader()
        .take(max_body + 1)
        .read_to_end(&mut body)
    {
        return HttpOutcome::Failed(failure(&error));
    }
    if body.len() as u64 > max_body {
        return HttpOutcome::Failed(HttpFailure::TooLarge);
    }
    HttpOutcome::Response { status, body }
}

fn url_refusal(refusal: UrlRefusal) -> HttpRefusal {
    match refusal {
        UrlRefusal::Invalid => HttpRefusal::InvalidUrl,
        UrlRefusal::HostNotAllowed => HttpRefusal::HostNotAllowed,
    }
}

/// A timeout anywhere in the error's chain is `Timeout`, anything else `Connection`.
fn failure(error: &(dyn std::error::Error + 'static)) -> HttpFailure {
    let mut next = Some(error);
    while let Some(error) = next {
        if let Some(io) = error.downcast_ref::<std::io::Error>()
            && matches!(
                io.kind(),
                std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock
            )
        {
            return HttpFailure::Timeout;
        }
        next = error.source();
    }
    HttpFailure::Connection
}

impl Game<'_> {
    /// `http_get` on a client: a public host, granted by the loaded package, answered through
    /// `client_http_response` later.
    pub(in crate::game) fn client_http_get(
        &mut self,
        url: &str,
        token: u64,
    ) -> Result<HttpTicket, HttpRefusal> {
        let owner = mod_api::content::crash::current_native_mod().ok_or(HttpRefusal::NotInMod)?;
        if !self.options.execution_role.is_client()
            || self.native_grant(|native| native.http).is_none()
        {
            log::warn!(
                "mod {owner}: client http_get: refused (no `[native] http` in its loaded package)"
            );
            return Err(HttpRefusal::NotPermitted);
        }
        let result = self
            .native_lifecycle
            .client_http
            .start_public(owner, url, token);
        if let Err(refusal) = &result {
            log::warn!("mod {owner}: client http_get: refused ({refusal:?})");
        }
        result
    }

    /// `http_get`: check the request now, run it on a thread, answer it through `http_response` later.
    pub(in crate::game) fn http_get(
        &mut self,
        url: &str,
        token: u64,
    ) -> Result<HttpTicket, HttpRefusal> {
        let owner = mod_api::content::crash::current_native_mod().ok_or(HttpRefusal::NotInMod)?;
        // The caller's own loaded package grants it (`native_grant`); only a server makes requests for its mods.
        if self.remote.is_some() || self.native_grant(|native| native.http).is_none() {
            log::warn!("mod {owner}: http_get: refused (no `[native] http` in its loaded package)");
            return Err(HttpRefusal::NotPermitted);
        }
        let result = self.http_start_for(owner, url, token);
        if let Err(refusal) = &result {
            log::warn!("mod {owner}: http_get: refused ({refusal:?})");
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;
    use std::time::Duration;

    /// A local server that answers each connection with `reply` once it has read the request head; with a
    /// `stall`, it holds the connection open that long first.
    fn serve(replies: Vec<(Vec<u8>, Duration)>) -> (String, std::thread::JoinHandle<Vec<String>>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let handle = std::thread::spawn(move || {
            let mut lines = Vec::new();
            for (reply, stall) in replies {
                let (mut stream, _) = listener.accept().unwrap();
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut first = String::new();
                reader.read_line(&mut first).unwrap();
                lines.push(first.trim().to_string());
                while reader.read_line(&mut String::new()).unwrap() > 2 {}
                std::thread::sleep(stall);
                let _ = stream.write_all(&reply);
            }
            lines
        });
        (format!("127.0.0.1:{}", address.port()), handle)
    }

    fn reply(status: &str, extra: &str, body: &[u8]) -> Vec<u8> {
        let mut out = format!(
            "HTTP/1.1 {status}\r\n{extra}Content-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        )
        .into_bytes();
        out.extend_from_slice(body);
        out
    }

    fn rule(hosts: &[&str]) -> ModHttpRule {
        ModHttpRule {
            hosts: hosts.iter().map(|h| h.to_string()).collect(),
            ..Default::default()
        }
    }

    /// A queue with a limit and a resolver of its own, so the tests' requests do not share the game's places.
    fn queue_with(max: usize, resolve: Resolve) -> HttpQueue {
        HttpQueue::with(Arc::new(ActiveLimit::new(max)), resolve)
    }

    fn queue() -> HttpQueue {
        queue_with(MAX_ACTIVE_HTTP, system_resolve)
    }

    /// The next answer, waiting tick after tick for it, as the server's tick drains them.
    fn wait(queue: &mut HttpQueue) -> Done {
        for _ in 0..500 {
            if let Some(done) = queue.pop_ready() {
                return done;
            }
            queue.take_arrived();
            std::thread::sleep(Duration::from_millis(20));
        }
        panic!("no answer in 10 s");
    }

    /// Waits for one owner's answer without assuming which request's network reply wins the race.
    fn wait_for_owner(queue: &mut HttpQueue, owner: &'static str) -> Done {
        let mut later = VecDeque::new();
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let done = match queue
                .receive
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            {
                Ok(done) => done,
                Err(RecvTimeoutError::Timeout) => panic!("no {owner} answer in 10 s"),
                Err(RecvTimeoutError::Disconnected) => panic!("HTTP answer channel closed"),
            };
            if done.owner == owner {
                queue.ready.push_back(done);
                queue.ready.extend(later);
                return queue.pop_ready().unwrap();
            }
            later.push_back(done);
        }
    }

    /// `fetch` of a URL to a literal local address, which the table lists.
    fn fetch_now(url: &str, max_body: u64, timeout: Duration) -> HttpOutcome {
        let authority = url.split("://").nth(1).unwrap().split('/').next().unwrap();
        let allowed = rule(&[authority]).allow(url).unwrap();
        let slot = Arc::new(ActiveLimit::new(1)).take("test").unwrap();
        fetch(
            "test",
            &allowed,
            max_body,
            Instant::now() + timeout,
            system_resolve,
            &slot,
        )
    }

    fn manifest(text: &str) -> horizon_mod_package::Manifest {
        horizon_mod_package::Manifest::parse(text).unwrap()
    }

    /// The grant is the caller's own loaded package: another loaded mod's declaration, or a package without it,
    /// never grants; nothing on disk is read.
    #[test]
    fn only_the_callers_loaded_package_grants_http() {
        let head = |id: &str| {
            format!(
                "id='{id}'\nname='{id}'\nversion='1.0.0'\napi='0.2'\nside='server'\ncapabilities=['registries']\n"
            )
        };
        let native = format!(
            "[native]\ngame='26.3'\nhorizon='{0}'\nmixins='{0}'\n",
            "a".repeat(40)
        );
        let with = manifest(&format!("{}{native}http=true\n", head("asker")));
        let without = manifest(&format!("{}{native}", head("asker")));
        let other = manifest(&format!("{}{native}http=true\n", head("other")));
        let http = |native: &horizon_mod_package::manifest::Native| native.http;
        use crate::game::native_world_request::grant_from;
        assert!(grant_from(Some("asker"), [&other, &with], |_| false, http).is_some());
        assert!(grant_from(Some("asker"), [&other, &without], |_| false, http).is_none());
        assert!(grant_from(Some("asker"), [&other], |_| false, http).is_none());
        assert!(grant_from(Some("asker"), std::iter::empty(), |_| false, http).is_none());
    }

    /// A request is answered later, with its ticket and token, the status and the whole body; a 404 is a response.
    #[test]
    fn a_listed_host_is_fetched_and_answered_later() {
        let (host, server) = serve(vec![
            (reply("200 OK", "", b"hello"), Duration::ZERO),
            (reply("404 Not Found", "", b"gone"), Duration::ZERO),
        ]);
        let rule = rule(&[&host]);
        let mut queue = queue();
        let first = queue
            .start("mod_a", &format!("http://{host}/one?x=1"), 7, Some(&rule))
            .unwrap();
        // Returned at once: nothing is answered before the thread is done and the tick polls.
        let done = wait(&mut queue);
        assert_eq!((done.owner, done.ticket, done.token), ("mod_a", first, 7));
        assert_eq!(
            done.outcome,
            HttpOutcome::Response {
                status: 200,
                body: b"hello".to_vec()
            }
        );
        let second = queue
            .start("mod_a", &format!("http://{host}/two"), 8, Some(&rule))
            .unwrap();
        assert_ne!(first, second);
        let done = wait(&mut queue);
        assert_eq!((done.ticket, done.token), (second, 8));
        assert_eq!(
            done.outcome,
            HttpOutcome::Response {
                status: 404,
                body: b"gone".to_vec()
            }
        );
        assert_eq!(
            server.join().unwrap(),
            ["GET /one?x=1 HTTP/1.1", "GET /two HTTP/1.1"]
        );
    }

    /// Nothing is allowed by default, and nothing outside the list: the listener below is never contacted.
    #[test]
    fn an_unlisted_host_is_refused_before_anything_is_sent() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        listener.set_nonblocking(true).unwrap();
        let url = format!("http://127.0.0.1:{port}/");
        let mut queue = queue();
        assert_eq!(
            queue.start("mod_a", &url, 1, None),
            Err(HttpRefusal::HostNotAllowed)
        );
        let other = rule(&["127.0.0.1:1", "localhost"]);
        assert_eq!(
            queue.start("mod_a", &url, 1, Some(&other)),
            Err(HttpRefusal::HostNotAllowed)
        );
        assert_eq!(
            queue.start("mod_a", "gopher://127.0.0.1/", 1, Some(&other)),
            Err(HttpRefusal::InvalidUrl)
        );
        std::thread::sleep(Duration::from_millis(100));
        assert!(listener.accept().is_err(), "a connection was made");
        queue.take_arrived();
        assert!(queue.pop_ready().is_none());
    }

    /// A client request reaches public addresses only; the listener below is never contacted.
    #[test]
    fn a_client_request_never_dials_a_local_address() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        listener.set_nonblocking(true).unwrap();
        let mut queue = HttpQueue::default();
        let url = format!("http://127.0.0.1:{port}/");
        queue.start_public("mod_a", &url, 1).unwrap();
        let done = wait(&mut queue);
        assert!(listener.accept().is_err(), "a connection was made");
        assert_eq!(done.outcome, HttpOutcome::Failed(HttpFailure::Connection));
    }

    /// A listed name is not a listed address: `localhost` resolves to loopback, which only a literal address or an
    /// explicit opt-in may reach. The listener below is never contacted.
    #[test]
    fn a_listed_name_that_resolves_to_loopback_is_not_dialled() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        listener.set_nonblocking(true).unwrap();
        let rule = ModHttpRule {
            hosts: vec![format!("localhost:{port}")],
            timeout_seconds: 2,
            ..Default::default()
        };
        let mut queue = HttpQueue::default();
        let url = format!("http://localhost:{port}/");
        // The URL names a listed host, so the call starts; the address it resolves to is what is refused.
        assert!(queue.start("mod_a", &url, 1, Some(&rule)).is_ok());
        let done = wait(&mut queue);
        assert!(listener.accept().is_err(), "a connection was made");
        assert_eq!(done.outcome, HttpOutcome::Failed(HttpFailure::Connection));
    }

    /// A name resolved to several addresses is refused when any one is local: a public answer does not carry a
    /// private one along. With the name in `local_hosts`, the same name connects, under its own name in `Host`.
    #[test]
    fn a_name_reaches_a_local_address_only_through_local_hosts() {
        fn mixed(_: &str, port: u16) -> std::io::Result<Vec<SocketAddr>> {
            Ok(vec![
                SocketAddr::from(([1, 1, 1, 1], port)),
                SocketAddr::from(([127, 0, 0, 1], port)),
            ])
        }
        fn loopback(_: &str, port: u16) -> std::io::Result<Vec<SocketAddr>> {
            Ok(vec![SocketAddr::from(([127, 0, 0, 1], port))])
        }
        let (host, server) = serve(vec![(reply("200 OK", "", b"local"), Duration::ZERO)]);
        let port = host.rsplit_once(':').unwrap().1;
        let url = format!("http://service.test:{port}/");
        let named = rule(&[&format!("service.test:{port}")]);
        let mut queue = queue_with(4, mixed);
        queue.start("mod_a", &url, 1, Some(&named)).unwrap();
        assert_eq!(
            wait(&mut queue).outcome,
            HttpOutcome::Failed(HttpFailure::Connection)
        );
        let opted = ModHttpRule {
            local_hosts: vec![format!("service.test:{port}")],
            ..Default::default()
        };
        let mut queue = queue_with(4, loopback);
        queue.start("mod_a", &url, 1, Some(&opted)).unwrap();
        assert_eq!(
            wait(&mut queue).outcome,
            HttpOutcome::Response {
                status: 200,
                body: b"local".to_vec()
            }
        );
        assert_eq!(server.join().unwrap(), ["GET / HTTP/1.1"]);
    }

    /// The time limit covers resolving: a resolver that does not answer times the request out on time, and its
    /// thread keeps the request's place until it returns.
    #[test]
    fn a_result_finished_after_the_deadline_is_a_timeout() {
        let deadline = Instant::now();
        // The helper finished just after the deadline, and the waiting thread looks only now: the queued result is
        // taken before the clock is read, so only its own time can tell it is late.
        let (send, receive) = channel();
        send.send(((), deadline + Duration::from_millis(1)))
            .unwrap();
        assert_eq!(wait_until(&receive, deadline), Err(HttpFailure::Timeout));
        let (send, receive) = channel();
        send.send(((), deadline)).unwrap();
        assert_eq!(wait_until(&receive, deadline), Ok(()));
    }

    #[test]
    #[ignore = "daily"]
    fn the_time_limit_covers_a_slow_resolver() {
        fn slow(_: &str, _: u16) -> std::io::Result<Vec<SocketAddr>> {
            std::thread::sleep(Duration::from_millis(2500));
            Ok(Vec::new())
        }
        let rule = ModHttpRule {
            hosts: vec!["slow.test".into()],
            timeout_seconds: 1,
            ..Default::default()
        };
        let mut queue = queue_with(1, slow);
        let started = Instant::now();
        queue
            .start("mod_a", "http://slow.test/", 1, Some(&rule))
            .unwrap();
        let done = wait(&mut queue);
        assert_eq!(done.outcome, HttpOutcome::Failed(HttpFailure::Timeout));
        assert!(
            started.elapsed() < Duration::from_millis(2000),
            "{:?}",
            started.elapsed()
        );
        drop(done);
        // The answer is handed over, but the resolver's thread still runs: the one place stays taken.
        assert_eq!(
            queue.start("mod_b", "http://slow.test/", 1, Some(&rule)),
            Err(HttpRefusal::TooMany)
        );
        // Once the resolver returns, the place is free again.
        for _ in 0..250 {
            if queue.active.active() == 0 {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(
            queue
                .start("mod_b", "http://slow.test/", 1, Some(&rule))
                .is_ok()
        );
    }

    /// A mod holds at most `MAX_PENDING_HTTP` places, counted by its threads' lives: once its answers are handed
    /// over, resolvers still stuck keep its places, but the other mods' places stay theirs.
    #[test]
    fn one_mod_cannot_take_every_place() {
        fn stuck(_: &str, _: u16) -> std::io::Result<Vec<SocketAddr>> {
            std::thread::sleep(Duration::from_millis(3000));
            Ok(Vec::new())
        }
        let rule = ModHttpRule {
            hosts: vec!["stuck.test".into()],
            timeout_seconds: 1,
            ..Default::default()
        };
        let mut queue = queue_with(MAX_PENDING_HTTP + 1, stuck);
        for _ in 0..MAX_PENDING_HTTP {
            queue
                .start("greedy", "http://stuck.test/", 0, Some(&rule))
                .unwrap();
        }
        for _ in 0..MAX_PENDING_HTTP {
            assert_eq!(
                wait(&mut queue).outcome,
                HttpOutcome::Failed(HttpFailure::Timeout)
            );
        }
        // All answered, but every resolver still runs: the mod is out of places, another mod is not.
        assert_eq!(
            queue.start("greedy", "http://stuck.test/", 0, Some(&rule)),
            Err(HttpRefusal::TooMany)
        );
        assert!(
            queue
                .start("other", "http://stuck.test/", 0, Some(&rule))
                .is_ok()
        );
    }

    /// The time limit covers the whole body, however the bytes trickle in: each read is not given a limit of its own.
    #[test]
    fn the_time_limit_covers_a_body_that_trickles() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let host = format!("127.0.0.1:{}", listener.local_addr().unwrap().port());
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            while reader.read_line(&mut String::new()).unwrap() > 2 {}
            let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 100\r\n\r\n");
            for _ in 0..100 {
                std::thread::sleep(Duration::from_millis(100));
                if stream.write_all(b"x").is_err() {
                    break;
                }
            }
        });
        let started = Instant::now();
        assert_eq!(
            fetch_now(&format!("http://{host}/"), 1024, Duration::from_secs(1)),
            HttpOutcome::Failed(HttpFailure::Timeout)
        );
        assert!(
            started.elapsed() < Duration::from_millis(1800),
            "{:?}",
            started.elapsed()
        );
        server.join().unwrap();
    }

    /// The time limit covers the TLS handshake too: a peer that starts a handshake record and then sends one byte at
    /// a time, each within a read's own limit, still fails the request at the deadline.
    #[test]
    #[ignore = "daily"]
    fn the_time_limit_covers_a_tls_handshake_that_trickles() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let host = format!("127.0.0.1:{}", listener.local_addr().unwrap().port());
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            // A handshake record header announcing 16 KiB, then its body a byte at a time.
            let _ = stream.write_all(&[0x16, 0x03, 0x03, 0x40, 0x00]);
            for _ in 0..25 {
                std::thread::sleep(Duration::from_millis(200));
                if stream.write_all(&[0]).is_err() {
                    break;
                }
            }
        });
        let started = Instant::now();
        assert_eq!(
            fetch_now(&format!("https://{host}/"), 1024, Duration::from_secs(1)),
            HttpOutcome::Failed(HttpFailure::Timeout)
        );
        assert!(
            started.elapsed() < Duration::from_millis(1800),
            "{:?}",
            started.elapsed()
        );
        server.join().unwrap();
    }

    /// A refusal's log line names the mod, the host, the port and the reason, never the URL's path, query or
    /// fragment, which may carry a token. Its own process: it installs the process's logger.
    #[test]
    #[ignore = "daily"]
    fn a_refusal_logs_no_path_query_or_fragment() {
        crate::game::in_own_process(
            "game::native_http::tests::a_refusal_logs_no_path_query_or_fragment",
            || {
                static LOGGED: Mutex<Vec<String>> = Mutex::new(Vec::new());
                struct Keep;
                impl log::Log for Keep {
                    fn enabled(&self, _: &log::Metadata<'_>) -> bool {
                        true
                    }
                    fn log(&self, record: &log::Record<'_>) {
                        LOGGED.lock().unwrap().push(record.args().to_string());
                    }
                    fn flush(&self) {}
                }
                log::set_logger(&Keep).unwrap();
                log::set_max_level(log::LevelFilter::Warn);
                fn loopback(_: &str, port: u16) -> std::io::Result<Vec<SocketAddr>> {
                    Ok(vec![SocketAddr::from(([127, 0, 0, 1], port))])
                }
                let allowed = rule(&["service.test:8080"])
                    .allow("http://service.test:8080/v1/secret-path?token=s3cr3t#frag")
                    .unwrap();
                let slot = Arc::new(ActiveLimit::new(1)).take("mod_a").unwrap();
                let deadline = Instant::now() + Duration::from_secs(5);
                assert_eq!(
                    fetch("mod_a", &allowed, 1024, deadline, loopback, &slot),
                    HttpOutcome::Failed(HttpFailure::Connection)
                );
                let logged = LOGGED.lock().unwrap().join("\n");
                for wanted in ["mod_a", "service.test", "8080"] {
                    assert!(logged.contains(wanted), "{wanted}: {logged}");
                }
                for secret in ["s3cr3t", "token", "secret-path", "frag", "/v1"] {
                    assert!(!logged.contains(secret), "{secret}: {logged}");
                }
            },
        );
    }

    /// A redirect is handed to the mod as it is, never followed to a host the list does not name.
    #[test]
    fn a_redirect_is_not_followed() {
        let (host, server) = serve(vec![(
            reply(
                "302 Found",
                "Location: http://127.0.0.1:1/elsewhere\r\n",
                b"",
            ),
            Duration::ZERO,
        )]);
        let outcome = fetch_now(&format!("http://{host}/"), 1024, Duration::from_secs(5));
        assert_eq!(
            outcome,
            HttpOutcome::Response {
                status: 302,
                body: Vec::new()
            }
        );
        server.join().unwrap();
    }

    #[test]
    fn a_body_over_the_limit_fails_whether_announced_or_not() {
        let big = vec![b'x'; 2048];
        let streamed = {
            // No Content-Length: the body ends when the connection closes.
            let mut r = b"HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n".to_vec();
            r.extend_from_slice(&big);
            r
        };
        let (host, server) = serve(vec![
            (reply("200 OK", "", &big), Duration::ZERO),
            (streamed, Duration::ZERO),
            (reply("200 OK", "", &big[..1024]), Duration::ZERO),
        ]);
        let url = format!("http://{host}/");
        let limit = Duration::from_secs(5);
        assert_eq!(
            fetch_now(&url, 1024, limit),
            HttpOutcome::Failed(HttpFailure::TooLarge)
        );
        assert_eq!(
            fetch_now(&url, 1024, limit),
            HttpOutcome::Failed(HttpFailure::TooLarge)
        );
        // Exactly the limit is fine.
        assert!(matches!(
            fetch_now(&url, 1024, limit),
            HttpOutcome::Response { status: 200, body } if body.len() == 1024
        ));
        server.join().unwrap();
    }

    #[test]
    fn a_slow_host_times_out_and_a_closed_port_is_a_connection_failure() {
        let (host, server) = serve(vec![(
            reply("200 OK", "", b"late"),
            Duration::from_millis(1500),
        )]);
        let url = format!("http://{host}/");
        assert_eq!(
            fetch_now(&url, 1024, Duration::from_millis(300)),
            HttpOutcome::Failed(HttpFailure::Timeout)
        );
        server.join().unwrap();
        // Windows can take just over two seconds to refuse a closed loopback
        // port. Let the refusal arrive before the request deadline.
        assert_eq!(
            fetch_now(&url, 1024, Duration::from_secs(5)),
            HttpOutcome::Failed(HttpFailure::Connection)
        );
    }

    /// A mod has `MAX_PENDING_HTTP` requests waiting at most, counted per mod; an answer frees a place.
    #[test]
    fn a_mod_may_have_only_so_many_requests_waiting() {
        let stall = Duration::from_millis(200);
        let (host, _server) = serve(vec![
            (reply("200 OK", "", b"ok"), stall);
            MAX_PENDING_HTTP + 2
        ]);
        let rule = rule(&[&host]);
        let url = format!("http://{host}/");
        let mut queue = queue();
        for _ in 0..MAX_PENDING_HTTP {
            queue.start("busy", &url, 0, Some(&rule)).unwrap();
        }
        assert_eq!(
            queue.start("busy", &url, 0, Some(&rule)),
            Err(HttpRefusal::TooMany)
        );
        // Another mod's count is its own.
        assert!(queue.start("other", &url, 0, Some(&rule)).is_ok());
        // The other mod's delayed reply may arrive first. Consume a busy answer specifically so this checks that
        // the per-mod waiting count is released for the mod whose answer was handed over.
        let _ = wait_for_owner(&mut queue, "busy");
        assert!(queue.start("busy", &url, 0, Some(&rule)).is_ok());
    }

    /// The active limit holds across all mods, and a world closing does not free the places of requests still
    /// running: only their threads ending does.
    #[test]
    fn active_requests_are_bounded_across_mods_and_worlds() {
        let (host, server) = serve(vec![
            (reply("200 OK", "", b"a"), Duration::from_millis(600)),
            (reply("200 OK", "", b"b"), Duration::from_millis(600)),
        ]);
        let rule = rule(&[&host]);
        let url = format!("http://{host}/");
        let mut queue = queue_with(2, system_resolve);
        queue.start("mod_a", &url, 0, Some(&rule)).unwrap();
        queue.start("mod_b", &url, 0, Some(&rule)).unwrap();
        assert_eq!(
            queue.start("mod_c", &url, 0, Some(&rule)),
            Err(HttpRefusal::TooMany)
        );
        queue.clear();
        assert_eq!(
            queue.start("mod_c", &url, 0, Some(&rule)),
            Err(HttpRefusal::TooMany)
        );
        server.join().unwrap();
        // Both threads end once answered (their answers find the old world's channel closed).
        for _ in 0..100 {
            if queue.active.active() == 0 {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(queue.active.active(), 0);
    }

    /// An answer is handed over only by a tick after the one its request was made in: one that finishes before the
    /// same tick's drain still waits for the boundary that drain ends with. A tick hands over a bounded batch,
    /// oldest first.
    #[test]
    fn answers_wait_for_a_tick_boundary_and_come_in_bounded_batches() {
        let count = ANSWERS_PER_TICK + 3;
        let (host, server) = serve(vec![(reply("200 OK", "", b"ok"), Duration::ZERO); count]);
        let rule = rule(&[&host]);
        let url = format!("http://{host}/");
        let mut queue = queue_with(count, system_resolve);
        // A hook of this tick asks, and the answer is in before the tick's drain: the drain does not hand it over.
        let first = queue.start("mod_a", &url, 0, Some(&rule)).unwrap();
        server_wait(&queue, 1);
        assert!(queue.pop_ready().is_none());
        queue.take_arrived();
        // The next tick's drain does.
        assert_eq!(queue.pop_ready().unwrap().ticket, first);
        let owners: Vec<&'static str> = (0..count - 1)
            .map(|i| Box::leak(format!("mod_{i}").into_boxed_str()) as &'static str)
            .collect();
        for owner in &owners {
            queue.start(owner, &url, 0, Some(&rule)).unwrap();
        }
        server_wait(&queue, count - 1);
        queue.take_arrived();
        let mut tick = 0;
        while queue.pop_ready().is_some() {
            tick += 1;
        }
        assert_eq!(tick, ANSWERS_PER_TICK);
        queue.take_arrived();
        let mut next = 0;
        while queue.pop_ready().is_some() {
            next += 1;
        }
        assert_eq!(next, count - 1 - ANSWERS_PER_TICK);
        server.join().unwrap();
    }

    /// Waits until `n` answers have arrived, and leaves them on the channel, in order, for a later tick's start.
    fn server_wait(queue: &HttpQueue, n: usize) {
        let mut arrived = Vec::new();
        for _ in 0..500 {
            arrived.extend(queue.receive.try_iter());
            if arrived.len() >= n {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(arrived.len(), n, "answers that arrived");
        for done in arrived {
            queue.send.send(done).unwrap();
        }
    }

    /// The world closing drops what is waiting: nothing is answered to the next world.
    #[test]
    fn clearing_the_queue_drops_the_answers() {
        let (host, server) = serve(vec![(reply("200 OK", "", b"x"), Duration::ZERO)]);
        let rule = rule(&[&host]);
        let mut queue = queue();
        queue
            .start("mod_a", &format!("http://{host}/"), 1, Some(&rule))
            .unwrap();
        queue.clear();
        server.join().unwrap();
        std::thread::sleep(Duration::from_millis(100));
        queue.take_arrived();
        assert!(queue.pop_ready().is_none());
    }

    /// A request started on a worker region's cloned `SharedHttpQueue` arrives in and is drained by
    /// the server's global `SharedHttpQueue`.
    #[test]
    fn worker_http_request_is_drained_by_shared_global_queue() {
        let (host, server) = serve(vec![(reply("200 OK", "", b"from-worker"), Duration::ZERO)]);
        let rule = rule(&[&host]);
        let global = SharedHttpQueue(Arc::new(Mutex::new(queue_with(4, system_resolve))));
        let worker = global.clone();
        let ticket = worker
            .start("worker_mod", &format!("http://{host}/"), 99, Some(&rule))
            .unwrap();
        let mut got = None;
        for _ in 0..500 {
            global.take_arrived();
            if let Some(done) = global.pop_ready() {
                got = Some(done);
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        server.join().unwrap();
        let done = got.expect("global queue must drain worker-initiated HTTP response");
        assert_eq!(done.owner, "worker_mod");
        assert_eq!(done.ticket, ticket);
        assert_eq!(done.token, 99);
        assert!(matches!(
            done.outcome,
            HttpOutcome::Response { status: 200, body, .. } if body == b"from-worker"
        ));
    }
}

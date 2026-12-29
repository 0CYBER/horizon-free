//! `websocket_open`, `websocket_send` and `websocket_close`: a client mod's long-lived WebSocket on a thread of
//! its own, its events answered through `websocket_event` at the start of a later client tick.
use super::Game;
use super::native_http::{ActiveLimit, Slot};
use horizon_server_files::mod_http::{Allowed, Target, allow_public_websocket};
use mod_api::{
    MAX_WEBSOCKET_MESSAGE, WebSocketError, WebSocketEvent, WebSocketMessage, WebSocketRefusal,
    WebSocketTicket,
};
use std::collections::{HashMap, VecDeque};
use std::net::{SocketAddr, TcpStream, ToSocketAddrs};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{
    Receiver, RecvTimeoutError, Sender, SyncSender, TryRecvError, TrySendError, channel,
    sync_channel,
};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};
use tungstenite::stream::MaybeTlsStream;
use tungstenite::{Error as WsError, Message, WebSocket, client_tls_with_config};

/// How many WebSockets may be open or connecting at once, all mods together.
const MAX_ACTIVE_WEBSOCKET: usize = 32;
/// How many one mod may hold.
const MAX_OPEN_WEBSOCKETS: usize = 4;
/// How many events one tick hands to mods.
const EVENTS_PER_TICK: usize = 32;
/// How many outgoing messages may wait for one connection.
const OUTGOING_QUEUE: usize = 64;
/// How long a handshake may take.
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);
/// How often the connection thread wakes to send queued messages and check for shutdown.
const READ_POLL: Duration = Duration::from_millis(50);
/// How long a local close frame may take to write and flush.
const CLOSE_TIMEOUT: Duration = Duration::from_secs(1);
/// How many events may wait for delivery across the client.
const MAX_QUEUED_EVENTS: usize = EVENTS_PER_TICK * 4;
/// How many payload bytes may wait in queued events across the client.
const MAX_QUEUED_EVENT_BYTES: usize = 8 * 1024 * 1024;

static ACTIVE: LazyLock<Arc<ActiveLimit>> = LazyLock::new(|| {
    Arc::new(ActiveLimit::with_per_mod(
        MAX_ACTIVE_WEBSOCKET,
        MAX_OPEN_WEBSOCKETS,
    ))
});

enum Command {
    Send(WebSocketMessage),
    Close,
}

pub(super) struct WsEvent {
    pub(super) owner: &'static str,
    pub(super) ticket: WebSocketTicket,
    pub(super) token: u64,
    pub(super) event: WebSocketEvent,
    _permit: Option<EventPermit>,
}

struct EventBudget {
    max_events: usize,
    max_bytes: usize,
    used: Mutex<(usize, usize)>,
}

struct EventPermit {
    budget: Arc<EventBudget>,
    bytes: usize,
}

impl EventBudget {
    fn new() -> Arc<Self> {
        Self::with_limits(MAX_QUEUED_EVENTS, MAX_QUEUED_EVENT_BYTES)
    }

    fn with_limits(max_events: usize, max_bytes: usize) -> Arc<Self> {
        Arc::new(Self {
            max_events,
            max_bytes,
            used: Mutex::new((0, 0)),
        })
    }

    fn take(self: &Arc<Self>, bytes: usize) -> Option<EventPermit> {
        let mut used = self
            .used
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if used.0 >= self.max_events || used.1.saturating_add(bytes) > self.max_bytes {
            return None;
        }
        used.0 += 1;
        used.1 += bytes;
        Some(EventPermit {
            budget: Arc::clone(self),
            bytes,
        })
    }
}

impl Drop for EventPermit {
    fn drop(&mut self) {
        let mut used = self
            .budget
            .used
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        used.0 = used.0.saturating_sub(1);
        used.1 = used.1.saturating_sub(self.bytes);
    }
}

struct Socket {
    owner: &'static str,
    commands: SyncSender<Command>,
    closed: bool,
    retired: Arc<AtomicBool>,
    _slot: Arc<Slot>,
}

impl Drop for Socket {
    fn drop(&mut self) {
        self.retired.store(true, Ordering::Release);
    }
}

/// The connections of the running client world: dropped whenever a world opens or closes, so events never reach
/// the next world; the connection threads wake on the closed channels and exit.
pub(super) struct WebSocketQueue {
    sockets: HashMap<u64, Socket>,
    send: Sender<WsEvent>,
    receive: Receiver<WsEvent>,
    ready: VecDeque<WsEvent>,
    given: usize,
    budget: Arc<EventBudget>,
    active: Arc<ActiveLimit>,
}

impl Default for WebSocketQueue {
    fn default() -> Self {
        Self::with(ACTIVE.clone())
    }
}

impl WebSocketQueue {
    fn with(active: Arc<ActiveLimit>) -> Self {
        let (send, receive) = channel();
        Self {
            sockets: HashMap::new(),
            send,
            receive,
            ready: VecDeque::new(),
            given: 0,
            budget: EventBudget::new(),
            active,
        }
    }

    pub(super) fn clear(&mut self) {
        *self = Self::with(self.active.clone());
    }

    pub(super) fn open(
        &mut self,
        owner: &'static str,
        url: &str,
        token: u64,
    ) -> Result<WebSocketTicket, WebSocketRefusal> {
        let allowed = allow_public_websocket(url).map_err(|_| WebSocketRefusal::InvalidUrl)?;
        self.open_allowed(owner, allowed, token)
    }

    fn open_allowed(
        &mut self,
        owner: &'static str,
        allowed: Allowed,
        token: u64,
    ) -> Result<WebSocketTicket, WebSocketRefusal> {
        let slot = self.active.take(owner).ok_or(WebSocketRefusal::TooMany)?;
        // A mod can keep a ticket across world changes and even replacement of Game.
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let id = NEXT
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |id| id.checked_add(1))
            .map_err(|_| WebSocketRefusal::TooMany)?;
        let ticket = WebSocketTicket(id);
        let (commands, command_rx) = sync_channel(OUTGOING_QUEUE);
        let send = self.send.clone();
        let budget = Arc::clone(&self.budget);
        let retired = Arc::new(AtomicBool::new(false));
        let worker_retired = Arc::clone(&retired);
        let worker_slot = Arc::clone(&slot);
        std::thread::Builder::new()
            .name("mod-websocket".into())
            .spawn(move || {
                run(
                    allowed,
                    owner,
                    ticket,
                    token,
                    send,
                    command_rx,
                    budget,
                    worker_slot,
                    worker_retired,
                )
            })
            .map_err(|_| WebSocketRefusal::TooMany)?;
        self.sockets.insert(
            ticket.0,
            Socket {
                owner,
                commands,
                closed: false,
                retired,
                _slot: slot,
            },
        );
        Ok(ticket)
    }

    fn socket(
        &mut self,
        owner: &'static str,
        ticket: WebSocketTicket,
    ) -> Result<&mut Socket, WebSocketError> {
        let socket = self
            .sockets
            .get_mut(&ticket.0)
            .ok_or(WebSocketError::NotFound)?;
        if socket.owner != owner {
            return Err(WebSocketError::NotFound);
        }
        if socket.closed {
            return Err(WebSocketError::Closed);
        }
        Ok(socket)
    }

    pub(super) fn send(
        &mut self,
        owner: &'static str,
        ticket: WebSocketTicket,
        message: &WebSocketMessage,
    ) -> Result<(), WebSocketError> {
        let size = match message {
            WebSocketMessage::Text(text) => text.len(),
            WebSocketMessage::Binary(data) => data.len(),
            _ => return Err(WebSocketError::TooLarge),
        };
        if size > MAX_WEBSOCKET_MESSAGE {
            return Err(WebSocketError::TooLarge);
        }
        let socket = self.socket(owner, ticket)?;
        match socket.commands.try_send(Command::Send(message.clone())) {
            Ok(()) => Ok(()),
            Err(TrySendError::Full(_)) => Err(WebSocketError::Busy),
            Err(TrySendError::Disconnected(_)) => Err(WebSocketError::Closed),
        }
    }

    pub(super) fn close(
        &mut self,
        owner: &'static str,
        ticket: WebSocketTicket,
    ) -> Result<(), WebSocketError> {
        let socket = self.socket(owner, ticket)?;
        match socket.commands.try_send(Command::Close) {
            Ok(()) => {
                socket.closed = true;
                Ok(())
            }
            Err(TrySendError::Full(_)) => Err(WebSocketError::Busy),
            Err(TrySendError::Disconnected(_)) => Err(WebSocketError::Closed),
        }
    }

    pub(super) fn take_arrived(&mut self) {
        self.ready.extend(self.receive.try_iter());
        self.given = 0;
    }

    pub(super) fn pop_ready(&mut self) -> Option<WsEvent> {
        if self.given >= EVENTS_PER_TICK {
            return None;
        }
        // A retired worker may still have events in either queue after a quick re-enable.
        let mut event = loop {
            let event = self.ready.pop_front()?;
            if self
                .sockets
                .get(&event.ticket.0)
                .is_some_and(|s| s.owner == event.owner)
            {
                break event;
            }
        };
        self.given += 1;
        if terminal(&event.event) {
            self.sockets.remove(&event.ticket.0);
        }
        event._permit = None;
        Some(event)
    }
}

#[derive(Clone, Default)]
pub(super) struct SharedWebSocketQueue(Arc<Mutex<WebSocketQueue>>);

impl SharedWebSocketQueue {
    fn lock(&self) -> std::sync::MutexGuard<'_, WebSocketQueue> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub(super) fn retire_disabled(&self, disabled: &std::collections::BTreeSet<String>) {
        self.lock()
            .sockets
            .retain(|_, socket| !disabled.contains(socket.owner));
    }

    pub(super) fn clear(&self) {
        self.lock().clear();
    }

    pub(super) fn open(
        &self,
        owner: &'static str,
        url: &str,
        token: u64,
    ) -> Result<WebSocketTicket, WebSocketRefusal> {
        self.lock().open(owner, url, token)
    }

    pub(super) fn send(
        &self,
        owner: &'static str,
        ticket: WebSocketTicket,
        message: &WebSocketMessage,
    ) -> Result<(), WebSocketError> {
        self.lock().send(owner, ticket, message)
    }

    pub(super) fn close(
        &self,
        owner: &'static str,
        ticket: WebSocketTicket,
    ) -> Result<(), WebSocketError> {
        self.lock().close(owner, ticket)
    }

    pub(super) fn take_arrived(&self) {
        self.lock().take_arrived();
    }

    pub(super) fn pop_ready(&self) -> Option<WsEvent> {
        self.lock().pop_ready()
    }
}

fn event_bytes(event: &WebSocketEvent) -> usize {
    match event {
        WebSocketEvent::Text { text } => text.len(),
        WebSocketEvent::Binary { data } => data.len(),
        _ => 0,
    }
}

fn terminal(event: &WebSocketEvent) -> bool {
    matches!(
        event,
        WebSocketEvent::Closed { .. } | WebSocketEvent::Failed
    )
}

fn emit(
    budget: &Arc<EventBudget>,
    send: &Sender<WsEvent>,
    owner: &'static str,
    ticket: WebSocketTicket,
    token: u64,
    event: WebSocketEvent,
) -> bool {
    let permit = if terminal(&event) {
        None
    } else {
        match budget.take(event_bytes(&event)) {
            Some(permit) => Some(permit),
            None => return false,
        }
    };
    send.send(WsEvent {
        owner,
        ticket,
        token,
        event,
        _permit: permit,
    })
    .is_ok()
}

fn would_block(error: &WsError) -> bool {
    matches!(
        error,
        WsError::Io(error)
            if matches!(
                error.kind(),
                std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
            )
    )
}

fn set_nonblocking(ws: &mut WebSocket<MaybeTlsStream<TcpStream>>, nonblocking: bool) {
    match ws.get_mut() {
        MaybeTlsStream::Plain(stream) => {
            let _ = stream.set_nonblocking(nonblocking);
        }
        MaybeTlsStream::Rustls(stream) => {
            let _ = stream.sock.set_nonblocking(nonblocking);
        }
        _ => {}
    }
}

fn set_write_timeout(ws: &mut WebSocket<MaybeTlsStream<TcpStream>>, timeout: Option<Duration>) {
    match ws.get_mut() {
        MaybeTlsStream::Plain(stream) => {
            let _ = stream.set_write_timeout(timeout);
        }
        MaybeTlsStream::Rustls(stream) => {
            let _ = stream.sock.set_write_timeout(timeout);
        }
        _ => {}
    }
}

fn close_connection(ws: &mut WebSocket<MaybeTlsStream<TcpStream>>) -> bool {
    set_nonblocking(ws, false);
    set_write_timeout(ws, Some(CLOSE_TIMEOUT));
    ws.close(None).is_ok() && ws.flush().is_ok()
}

fn emit_after_open(
    budget: &Arc<EventBudget>,
    events: &Sender<WsEvent>,
    owner: &'static str,
    ticket: WebSocketTicket,
    token: u64,
    event: WebSocketEvent,
) -> bool {
    if emit(budget, events, owner, ticket, token, event) {
        return true;
    }
    log::warn!("mod {owner}: websocket_open: closed because the client event queue is full");
    let _ = emit(
        budget,
        events,
        owner,
        ticket,
        token,
        WebSocketEvent::Closed {
            code: 1006,
            reason: String::new(),
        },
    );
    false
}

fn connect_task(
    allowed: &Allowed,
    deadline: Instant,
    retired: &AtomicBool,
    owner: &'static str,
) -> Result<WebSocket<MaybeTlsStream<TcpStream>>, ()> {
    if retired.load(Ordering::Acquire) || Instant::now() >= deadline {
        return Err(());
    }
    let addresses = match &allowed.host {
        Target::Address(ip) => vec![SocketAddr::new(*ip, allowed.port)],
        Target::Name(name) => match resolve(name, allowed.port) {
            Ok(addresses) => addresses,
            Err(()) => {
                log::warn!("mod {owner}: websocket_open: could not resolve {name}");
                return Err(());
            }
        },
    };
    if retired.load(Ordering::Acquire) || Instant::now() >= deadline {
        return Err(());
    }
    if addresses.is_empty()
        || addresses
            .iter()
            .any(|address| !allowed.may_dial(address.ip()))
    {
        log::warn!(
            "mod {owner}: websocket_open: refused: the host resolves to a non-public address"
        );
        return Err(());
    }
    let stream = connect_any(&addresses, deadline, retired).ok_or(())?;
    let _ = stream.set_nodelay(true);
    let left = deadline.saturating_duration_since(Instant::now());
    if left.is_zero() || retired.load(Ordering::Acquire) {
        return Err(());
    }
    let _ = stream.set_read_timeout(Some(left));
    let _ = stream.set_write_timeout(Some(left));
    let ws = match client_tls_with_config(&allowed.url, stream, None, None) {
        Ok((ws, _)) => ws,
        Err(error) => {
            if !retired.load(Ordering::Acquire) {
                log::warn!("mod {owner}: websocket_open: handshake failed: {error:?}");
            }
            return Err(());
        }
    };
    if retired.load(Ordering::Acquire) || Instant::now() >= deadline {
        return Err(());
    }
    Ok(ws)
}

fn run(
    allowed: Allowed,
    owner: &'static str,
    ticket: WebSocketTicket,
    token: u64,
    events: Sender<WsEvent>,
    commands: Receiver<Command>,
    budget: Arc<EventBudget>,
    _slot: Arc<Slot>,
    retired: Arc<AtomicBool>,
) {
    let deadline = Instant::now() + HANDSHAKE_TIMEOUT;
    let (result_tx, result_rx) = channel();
    let helper_retired = Arc::clone(&retired);
    let helper_slot = Arc::clone(&_slot);
    if std::thread::Builder::new()
        .name("mod-websocket-connect".into())
        .spawn(move || {
            let result = connect_task(&allowed, deadline, &helper_retired, owner);
            let _ = result_tx.send(result);
            drop(helper_slot);
        })
        .is_err()
    {
        log::warn!("mod {owner}: websocket_open: could not start a connector");
        let _ = emit(
            &budget,
            &events,
            owner,
            ticket,
            token,
            WebSocketEvent::Failed,
        );
        return;
    }
    let mut ws = loop {
        if retired.load(Ordering::Acquire) {
            return;
        }
        let now = Instant::now();
        if now >= deadline {
            let _ = emit(
                &budget,
                &events,
                owner,
                ticket,
                token,
                WebSocketEvent::Failed,
            );
            return;
        }
        match result_rx.recv_timeout((deadline - now).min(Duration::from_millis(50))) {
            Ok(Ok(ws)) => break ws,
            Ok(Err(())) | Err(RecvTimeoutError::Disconnected) => {
                if !retired.load(Ordering::Acquire) {
                    let _ = emit(
                        &budget,
                        &events,
                        owner,
                        ticket,
                        token,
                        WebSocketEvent::Failed,
                    );
                }
                return;
            }
            Err(RecvTimeoutError::Timeout) => {}
        }
    };
    if retired.load(Ordering::Acquire) || Instant::now() >= deadline {
        if !retired.load(Ordering::Acquire) {
            let _ = emit(
                &budget,
                &events,
                owner,
                ticket,
                token,
                WebSocketEvent::Failed,
            );
        }
        return;
    }
    set_nonblocking(&mut ws, true);
    if !emit_after_open(&budget, &events, owner, ticket, token, WebSocketEvent::Open) {
        return;
    }

    loop {
        if retired.load(Ordering::Acquire) {
            return;
        }
        let mut disconnected = false;
        loop {
            if retired.load(Ordering::Acquire) {
                return;
            }
            match commands.try_recv() {
                Ok(Command::Send(WebSocketMessage::Text(text))) => {
                    match ws.send(Message::text(text)) {
                        Ok(()) => {}
                        Err(error) if would_block(&error) => {}
                        Err(error) => {
                            log::warn!("mod {owner}: websocket_open: send failed: {error}");
                            let _ = emit(
                                &budget,
                                &events,
                                owner,
                                ticket,
                                token,
                                WebSocketEvent::Closed {
                                    code: 1006,
                                    reason: String::new(),
                                },
                            );
                            return;
                        }
                    }
                }
                Ok(Command::Send(WebSocketMessage::Binary(data))) => {
                    match ws.send(Message::binary(data)) {
                        Ok(()) => {}
                        Err(error) if would_block(&error) => {}
                        Err(error) => {
                            log::warn!("mod {owner}: websocket_open: send failed: {error}");
                            let _ = emit(
                                &budget,
                                &events,
                                owner,
                                ticket,
                                token,
                                WebSocketEvent::Closed {
                                    code: 1006,
                                    reason: String::new(),
                                },
                            );
                            return;
                        }
                    }
                }
                Ok(Command::Send(_)) => {}
                Ok(Command::Close) => {
                    let code = if close_connection(&mut ws) {
                        1000
                    } else {
                        1006
                    };
                    let _ = emit(
                        &budget,
                        &events,
                        owner,
                        ticket,
                        token,
                        WebSocketEvent::Closed {
                            code,
                            reason: String::new(),
                        },
                    );
                    return;
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    disconnected = true;
                    break;
                }
            }
        }
        if disconnected || retired.load(Ordering::Acquire) {
            return;
        }
        match ws.flush() {
            Ok(()) => {}
            Err(error) if would_block(&error) => {}
            Err(error) => {
                log::warn!("mod {owner}: websocket_open: flush failed: {error}");
                let _ = emit(
                    &budget,
                    &events,
                    owner,
                    ticket,
                    token,
                    WebSocketEvent::Closed {
                        code: 1006,
                        reason: String::new(),
                    },
                );
                return;
            }
        }
        match ws.read() {
            Ok(Message::Text(text)) => {
                let text = text.to_string();
                if text.len() > MAX_WEBSOCKET_MESSAGE {
                    log::warn!("mod {owner}: websocket_open: dropped an over-large text message");
                } else if !emit_after_open(
                    &budget,
                    &events,
                    owner,
                    ticket,
                    token,
                    WebSocketEvent::Text { text },
                ) {
                    return;
                }
            }
            Ok(Message::Binary(data)) => {
                if data.len() > MAX_WEBSOCKET_MESSAGE {
                    log::warn!("mod {owner}: websocket_open: dropped an over-large binary message");
                } else if !emit_after_open(
                    &budget,
                    &events,
                    owner,
                    ticket,
                    token,
                    WebSocketEvent::Binary {
                        data: data.to_vec(),
                    },
                ) {
                    return;
                }
            }
            Ok(Message::Close(frame)) => {
                let (code, reason) = frame
                    .map(|frame| (u16::from(frame.code), frame.reason.to_string()))
                    .unwrap_or((1005, String::new()));
                let _ = close_connection(&mut ws);
                let _ = emit(
                    &budget,
                    &events,
                    owner,
                    ticket,
                    token,
                    WebSocketEvent::Closed { code, reason },
                );
                return;
            }
            Ok(Message::Ping(_) | Message::Pong(_) | Message::Frame(_)) => {}
            Err(error) if would_block(&error) => {
                std::thread::sleep(READ_POLL);
            }
            Err(WsError::ConnectionClosed | WsError::AlreadyClosed) => {
                let _ = emit(
                    &budget,
                    &events,
                    owner,
                    ticket,
                    token,
                    WebSocketEvent::Closed {
                        code: 1006,
                        reason: String::new(),
                    },
                );
                return;
            }
            Err(error) => {
                log::warn!("mod {owner}: websocket_open: connection ended: {error}");
                let _ = emit(
                    &budget,
                    &events,
                    owner,
                    ticket,
                    token,
                    WebSocketEvent::Closed {
                        code: 1006,
                        reason: String::new(),
                    },
                );
                return;
            }
        }
    }
}

fn resolve(name: &str, port: u16) -> Result<Vec<SocketAddr>, ()> {
    (name, port)
        .to_socket_addrs()
        .map(Iterator::collect)
        .map_err(|_| ())
}

fn connect_any(
    addresses: &[SocketAddr],
    deadline: Instant,
    retired: &AtomicBool,
) -> Option<TcpStream> {
    for address in addresses {
        if retired.load(Ordering::Acquire) {
            return None;
        }
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return None;
        }
        if let Ok(stream) = TcpStream::connect_timeout(address, left) {
            return Some(stream);
        }
    }
    None
}

impl Game<'_> {
    fn websocket_owner(&self) -> Result<&'static str, WebSocketError> {
        let owner =
            mod_api::content::crash::current_native_mod().ok_or(WebSocketError::NotInMod)?;
        if !self.options.execution_role.is_client()
            || self.native_grant(|native| native.websocket).is_none()
        {
            log::warn!(
                "mod {owner}: websocket: refused (no `[native] websocket` in its loaded package)"
            );
            return Err(WebSocketError::NotPermitted);
        }
        Ok(owner)
    }

    /// `websocket_open`: a public WebSocket, its events answered through `websocket_event` later.
    pub(in crate::game) fn websocket_open(
        &mut self,
        url: &str,
        token: u64,
    ) -> Result<WebSocketTicket, WebSocketRefusal> {
        let owner =
            mod_api::content::crash::current_native_mod().ok_or(WebSocketRefusal::NotInMod)?;
        if !self.options.execution_role.is_client()
            || self.native_grant(|native| native.websocket).is_none()
        {
            log::warn!(
                "mod {owner}: websocket_open: refused (no `[native] websocket` in its loaded package)"
            );
            return Err(WebSocketRefusal::NotPermitted);
        }
        let result = self.native_lifecycle.websocket.open(owner, url, token);
        if let Err(refusal) = &result {
            log::warn!("mod {owner}: websocket_open: refused ({refusal:?})");
        }
        result
    }

    /// `websocket_send`: queue a message on the calling mod's connection.
    pub(in crate::game) fn websocket_send(
        &mut self,
        socket: WebSocketTicket,
        message: &WebSocketMessage,
    ) -> Result<(), WebSocketError> {
        let owner = self.websocket_owner()?;
        self.native_lifecycle.websocket.send(owner, socket, message)
    }

    /// `websocket_close`: ask the calling mod's connection to close cleanly.
    pub(in crate::game) fn websocket_close(
        &mut self,
        socket: WebSocketTicket,
    ) -> Result<(), WebSocketError> {
        let owner = self.websocket_owner()?;
        self.native_lifecycle.websocket.close(owner, socket)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;
    use tungstenite::accept;

    fn wait(queue: &mut WebSocketQueue, mut done: impl FnMut(&WsEvent) -> bool) -> WsEvent {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            queue.take_arrived();
            while let Some(event) = queue.pop_ready() {
                if done(&event) {
                    return event;
                }
            }
            assert!(
                Instant::now() < deadline,
                "timed out waiting for a websocket event"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn connected(
        queue: &SharedWebSocketQueue,
        owner: &'static str,
    ) -> (WebSocketTicket, WebSocket<TcpStream>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let allowed = Allowed {
            url: format!("ws://127.0.0.1:{port}/"),
            host: Target::Address("127.0.0.1".parse().unwrap()),
            port,
            local: true,
        };
        let ticket = queue.lock().open_allowed(owner, allowed, 0).unwrap();
        let (stream, _) = listener.accept().unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let peer = accept(stream).unwrap();
        wait(&mut queue.lock(), |e| {
            e.ticket == ticket && matches!(e.event, WebSocketEvent::Open)
        });
        (ticket, peer)
    }

    #[test]
    fn old_world_tickets_cannot_close_a_new_connection() {
        let queue = SharedWebSocketQueue::default();
        let (old, _first) = connected(&queue, "travel");
        queue.clear();
        let (new, _second) = connected(&queue, "travel");
        assert_eq!(queue.close("travel", old), Err(WebSocketError::NotFound));
        queue.close("travel", new).unwrap();
    }

    #[test]
    fn disabling_a_mod_closes_its_socket_and_discards_late_events() {
        let queue = SharedWebSocketQueue::default();
        let (old, mut peer) = connected(&queue, "music");
        let (other, _other_peer) = connected(&queue, "chat");
        queue.retire_disabled(&["music".to_owned()].into());
        let (_new, _new_peer) = connected(&queue, "music");
        {
            let q = queue.lock();
            assert!(emit(
                &q.budget,
                &q.send,
                "music",
                old,
                0,
                WebSocketEvent::Failed
            ));
        }
        queue.take_arrived();
        assert!(queue.pop_ready().is_none());
        assert_eq!(queue.close("music", old), Err(WebSocketError::NotFound));
        queue.close("chat", other).unwrap();
        let end = peer.read();
        assert!(matches!(end, Ok(Message::Close(_))) || end.is_err_and(|e| !would_block(&e)));
    }

    #[test]
    fn event_budget_bounds_events_and_bytes() {
        let budget = EventBudget::with_limits(2, 4);
        let first = budget.take(2).unwrap();
        let second = budget.take(2).unwrap();
        assert!(budget.take(0).is_none());
        drop(first);
        let third = budget.take(2).unwrap();
        assert!(budget.take(1).is_none());
        drop(second);
        drop(third);
        assert!(budget.take(4).is_some());
    }

    /// A local echo server stands in for a public host: Open, a text echo, then a clean close, all with the
    /// caller's token and only its owner.
    #[test]
    fn websocket_round_trip_delivers_events_with_the_token() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = std::thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let mut ws = accept(stream).unwrap();
            while let Ok(message) = ws.read() {
                match message {
                    Message::Text(text) => ws.send(Message::text(text)).unwrap(),
                    Message::Close(_) => break,
                    _ => {}
                }
            }
        });
        let mut queue = WebSocketQueue::default();
        let allowed = Allowed {
            url: format!("ws://127.0.0.1:{port}/"),
            host: Target::Address("127.0.0.1".parse().unwrap()),
            port,
            local: true,
        };
        let ticket = queue.open_allowed("mod_a", allowed, 7).unwrap();
        let open = wait(&mut queue, |event| {
            matches!(event.event, WebSocketEvent::Open)
        });
        assert_eq!((open.owner, open.ticket, open.token), ("mod_a", ticket, 7));
        queue
            .send("mod_a", ticket, &WebSocketMessage::Text("hi".into()))
            .unwrap();
        let text = wait(&mut queue, |event| {
            matches!(event.event, WebSocketEvent::Text { .. })
        });
        assert_eq!(text.event, WebSocketEvent::Text { text: "hi".into() });
        assert_eq!(text.token, 7);
        queue.close("mod_a", ticket).unwrap();
        let closed = wait(&mut queue, |event| {
            matches!(event.event, WebSocketEvent::Closed { .. })
        });
        assert_eq!(
            closed.event,
            WebSocketEvent::Closed {
                code: 1000,
                reason: String::new()
            }
        );
        server.join().unwrap();
    }
}

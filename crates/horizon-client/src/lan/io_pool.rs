//! The network threads of the play state: a fixed pool, one thread per two
//! cores, each polling its players' sockets (epoll, kqueue or Windows' AFD,
//! through mio), where every player used to have a reader and a writer thread
//! of its own. The game thread only queues packet bodies in a player's
//! [`Outbox`] (over the network, bounded by [`MAX_PENDING`] bytes); framing, compression,
//! encryption, the socket writes, reading and the keep-alives happen here. A
//! connection stays on one thread, so its bytes keep their order. The
//! integrated server's own player, over an in-memory pipe, is served the same
//! way: the pipe tells the thread when bytes arrive.
#[cfg(feature = "wire-fixture")]
mod fixture;
use super::Body;
use horizon_protocol::connection::{ConnReader, ConnWriter, Pipe, Socket};
use mio::{Events, Interest, Poll, Registry, Token, Waker};
use std::{
    io::{ErrorKind, Read, Write},
    sync::{
        Arc, Mutex, MutexGuard, OnceLock, PoisonError,
        atomic::{AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};

/// Packets queued for one network client beyond this many bytes disconnect it.
pub(super) const MAX_PENDING: usize = 96 << 20;
/// How often a thread looks at its connections' clocks: keep-alives,
/// timeouts and the closes that wait for a disconnect's last bytes.
const SWEEP: Duration = Duration::from_millis(100);
/// Framed bytes a connection may hold unwritten before its thread stops
/// taking more from its outbox: the rest wait there, counted in `pending`, so
/// that a client which reads slowly has the hub hold its far chunks back
/// (`lan_far`'s backlog) and, past [`MAX_PENDING`], is disconnected.
const AHEAD: usize = 256 << 10;
/// How long a disconnect's last bytes are given before the socket closes.
const LINGER: Duration = Duration::from_millis(50);
/// Maximum packets a single [`Conn::read`] turn handles before yielding back to
/// the worker loop so peer connections and scheduled sweeps cannot be starved.
const MAX_PACKETS_PER_TURN: usize = 64;
/// Maximum non-blocking socket reads per [`Conn::read`] turn before yielding,
/// bounding turns that receive large partial frames or empty frames.
const MAX_READS_PER_TURN: usize = 16;
const WAKER: Token = Token(usize::MAX);

/// The play state's side of a connection (conn.rs's `PlayConn`).
pub(super) trait Session: Send {
    #[cfg(feature = "wire-fixture")]
    fn fixture_ordinal(&self) -> Option<u64> {
        None
    }
    /// A packet arrived.
    fn packet(&mut self, id: i32, payload: Vec<u8>) -> Verdict;
    /// Retry an already-decoded packet deferred by ingress backpressure.
    fn flush_deferred(&mut self) -> Verdict {
        Verdict::Go
    }
    /// A packet to send of its own accord now (a keep-alive).
    fn tick(&mut self, now: Instant) -> Option<Vec<u8>>;
    /// The connection is ending, for this reason: no packet arrives after it.
    fn left(&mut self, reason: String);
    /// The connection is closed, after [`Self::left`].
    fn closed(&mut self);
}

/// What becomes of a connection after one of its packets.
pub(super) enum Verdict {
    Go,
    /// Backpressure: pause reads until the deferred packet fits in the ingress budget.
    Defer,
    /// Close it now, for this reason.
    Close(String),
    /// Send this body (a disconnect) after what is queued, then close, for this reason.
    Kick(String, Vec<u8>),
}

/// How an outbox ends, after the bodies queued before.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum End {
    /// Write everything queued (a disconnect last), then close.
    Disconnect,
    /// Close now: what is queued is dropped.
    Close,
}

/// Where an outbox's connection is.
#[derive(Clone, Copy, PartialEq, Eq, Default)]
enum At {
    /// Not on its thread yet: the thread takes what waits when it arrives.
    #[default]
    Coming,
    Slot(usize),
    Closed,
}

#[derive(Default)]
struct Queue {
    bodies: Vec<Queued>,
    end: Option<End>,
    at: At,
    /// In its thread's list of outboxes to serve.
    listed: bool,
}

// Include allocation capacity and geometric queue growth, even for empty bodies.
pub(super) fn charge(retained: usize) -> usize {
    retained.saturating_add(std::mem::size_of::<Queued>() * 2)
}

pub(super) struct Queued {
    body: Body,
    prepared: bool,
    pending: Arc<AtomicUsize>,
    cost: usize,
}
impl Drop for Queued {
    fn drop(&mut self) {
        self.pending.fetch_sub(self.cost, Ordering::Relaxed);
    }
}

/// One player's packets on their way to its network thread.
pub(super) struct Outbox {
    #[cfg(any(test, feature = "test-payload-probe"))]
    // write attempts, nonzero write successes, bytes written, WouldBlock,
    // nonempty buffers fully drained, remaining output bytes,
    // successful body-framing calls since drain, lifetime body-framing calls.
    // Body-framing calls are frames for raw payloads, not necessarily adapters.
    probe: [AtomicUsize; 8],
    queue: Mutex<Queue>,
    /// The bytes queued and not framed yet (`PlayerSender::pending`).
    pending: Arc<AtomicUsize>,
    /// Whether [`MAX_PENDING`] applies. A client in this process (a memory connection) reads
    /// what it is sent as it comes, and a join's first view can pass the limit in one burst.
    /// The reader is this process: if it stopped reading, that would be a bug of its own.
    capped: bool,
    worker: Arc<Worker>,
}
impl Outbox {
    #[cfg(any(test, feature = "test-payload-probe"))]
    pub(super) fn diagnostics(&self) -> String {
        match self.queue.try_lock() {
            Ok(q) => format!(
                "outbox queued_items={} queued_body_bytes={} closed={} end={:?} listed={} write_attempts={} write_ok_calls={} written_bytes={} would_block={} drained_nonempty_buffers={} output_remaining_bytes={} body_frame_ok_since_drain={} body_frame_ok_total={}",
                q.bodies.len(),
                q.bodies.iter().map(|b| b.body.len()).sum::<usize>(),
                matches!(q.at, At::Closed),
                q.end,
                q.listed,
                self.probe[0].load(Ordering::Relaxed),
                self.probe[1].load(Ordering::Relaxed),
                self.probe[2].load(Ordering::Relaxed),
                self.probe[3].load(Ordering::Relaxed),
                self.probe[4].load(Ordering::Relaxed),
                self.probe[5].load(Ordering::Relaxed),
                self.probe[6].load(Ordering::Relaxed),
                self.probe[7].load(Ordering::Relaxed)
            ),
            Err(_) => "outbox busy/poisoned".into(),
        }
    }
    /// An outbox on the least busy network thread, started the first time.
    pub(super) fn new(pending: Arc<AtomicUsize>, capped: bool) -> Result<Arc<Self>, String> {
        let workers = &pool()?.workers;
        let worker = workers
            .iter()
            .min_by_key(|w| w.load.load(Ordering::Relaxed))
            .expect("a pool has a thread");
        Ok(Arc::new(Self {
            #[cfg(any(test, feature = "test-payload-probe"))]
            probe: std::array::from_fn(|_| AtomicUsize::new(0)),
            queue: Mutex::default(),
            pending,
            capped,
            worker: worker.clone(),
        }))
    }
    /// The packets queued and not taken by the thread yet.
    pub(super) fn queued(&self) -> usize {
        self.queue().bodies.len()
    }
    fn queue(&self) -> MutexGuard<'_, Queue> {
        self.queue.lock().unwrap_or_else(PoisonError::into_inner)
    }
    /// Queue `bodies` (already counted in `pending`), then `end`. Nothing
    /// follows an end, but a close overrides a disconnect still writing.
    /// Past [`MAX_PENDING`] a capped connection closes. The thread to wake, if
    /// this is the first news it has since it last looked.
    pub(super) fn push(&self, mut bodies: Vec<Body>, end: Option<End>) -> Option<&Arc<Worker>> {
        self.push_from(&mut bodies, end)
    }
    /// Drain `bodies` into the outbox queue while preserving the caller's vector capacity.
    pub(super) fn push_from(
        &self,
        bodies: &mut Vec<Body>,
        end: Option<End>,
    ) -> Option<&Arc<Worker>> {
        let mut q = self.queue();
        match (q.at, q.end) {
            (At::Closed, _) => {
                bodies.clear();
                return None;
            }
            (_, None) => {
                q.bodies.reserve(bodies.len());
                for body in bodies.drain(..) {
                    q.bodies.push(Queued {
                        cost: charge(body.retained()),
                        body,
                        prepared: false,
                        pending: self.pending.clone(),
                    });
                }
                q.end = if self.capped && self.pending.load(Ordering::Relaxed) > MAX_PENDING {
                    Some(End::Close)
                } else {
                    end
                };
            }
            (_, Some(End::Disconnect)) if end == Some(End::Close) => {
                bodies.clear();
                q.end = end;
            }
            (_, Some(_)) => {
                bodies.clear();
                return None;
            }
        }
        let At::Slot(slot) = q.at else {
            return None;
        };
        if std::mem::replace(&mut q.listed, true) {
            return None;
        }
        drop(q);
        self.worker
            .post(|i| i.serve.push(slot))
            .then_some(&self.worker)
    }
    /// [`Self::push`], waking the thread at once.
    pub(super) fn send(&self, bodies: Vec<Body>, end: Option<End>) {
        if let Some(worker) = self.push(bodies, end) {
            worker.wake();
        }
    }
    /// [`Self::push_from`], waking the thread at once.
    pub(super) fn send_from(&self, bodies: &mut Vec<Body>, end: Option<End>) {
        if let Some(worker) = self.push_from(bodies, end) {
            worker.wake();
        }
    }
    #[cfg(test)]
    pub(super) fn queued_contents(&self) -> Vec<Vec<u8>> {
        self.queue()
            .bodies
            .iter()
            .flat_map(|b| b.body.packets().into_iter().map(<[u8]>::to_vec))
            .collect()
    }
    pub(super) fn alive(&self) -> bool {
        let q = self.queue();
        !matches!(q.at, At::Closed) && q.end.is_none()
    }
    pub(super) fn publish(&self, body: Vec<u8>, cost: usize) -> bool {
        let packet = Queued {
            body: body.into(),
            cost,
            prepared: true,
            pending: self.pending.clone(),
        };
        let mut q = self.queue();
        if matches!(q.at, At::Closed) || q.end.is_some() {
            return false;
        }
        q.bodies.push(packet);
        let At::Slot(slot) = q.at else {
            return true;
        };
        if std::mem::replace(&mut q.listed, true) {
            return true;
        }
        drop(q);
        if self.worker.post(|i| i.serve.push(slot)) {
            self.worker.wake();
        }
        true
    }
    /// Publish every packet of a prepared bundle under one queue lock so no concurrent send can
    /// interleave inside `[BundleDelimiter, entries..., BundleDelimiter]`.
    pub(super) fn publish_many(&self, packets: Vec<(Vec<u8>, usize)>) -> bool {
        let queued: Vec<Queued> = packets
            .into_iter()
            .map(|(body, cost)| Queued {
                body: body.into(),
                cost,
                prepared: true,
                pending: self.pending.clone(),
            })
            .collect();
        let mut q = self.queue();
        if matches!(q.at, At::Closed) || q.end.is_some() {
            return false;
        }
        q.bodies.extend(queued);
        let At::Slot(slot) = q.at else {
            return true;
        };
        if std::mem::replace(&mut q.listed, true) {
            return true;
        }
        drop(q);
        if self.worker.post(|i| i.serve.push(slot)) {
            self.worker.wake();
        }
        true
    }
    /// What waits, for the thread.
    /// What waits, for the thread: the bodies and the end after them with
    /// `room` for them, else only a close. An end stays, so that nothing is
    /// queued after it.
    fn take(&self, room: bool) -> (Vec<Queued>, Option<End>) {
        let mut bodies = Vec::new();
        let end = self.take_into(room, &mut bodies);
        (bodies, end)
    }
    fn take_into(&self, room: bool, out: &mut Vec<Queued>) -> Option<End> {
        out.clear();
        let mut q = self.queue();
        q.listed = false;
        if room {
            std::mem::swap(&mut q.bodies, out);
            q.end
        } else {
            q.end.filter(|e| *e == End::Close)
        }
    }
    fn attach(&self, slot: usize) {
        let mut q = self.queue();
        q.at = At::Slot(slot);
        q.listed = false;
    }
    fn closed(&self) {
        let mut q = self.queue();
        q.at = At::Closed;
        q.bodies = Vec::new();
        q.end = None;
    }
}

/// What a network thread is told between polls.
#[derive(Default)]
struct Inbox {
    /// Connections with something in their outbox.
    serve: Vec<usize>,
    /// Pipes with bytes to read.
    read: Vec<usize>,
    adopt: Vec<Adopted>,
}

/// One network thread, as the others see it.
pub(super) struct Worker {
    waker: Waker,
    inbox: Mutex<Inbox>,
    /// Its connections, to give a new one to the least busy.
    load: AtomicUsize,
}
impl Worker {
    /// Change the inbox: whether the thread needs waking for it (it was empty).
    fn post(&self, f: impl FnOnce(&mut Inbox)) -> bool {
        let mut inbox = self.inbox.lock().unwrap_or_else(PoisonError::into_inner);
        let empty = inbox.serve.is_empty() && inbox.read.is_empty() && inbox.adopt.is_empty();
        f(&mut inbox);
        empty
    }
    pub(super) fn wake(&self) {
        if let Err(e) = self.waker.wake() {
            log::warn!("[lan] waking a network thread: {e}");
        }
    }
}

struct Pool {
    workers: Vec<Arc<Worker>>,
}

/// The pool, started the first time: one thread per two cores, the automatic
/// size Battery Mode halves. It used to count `available_parallelism` itself;
/// through `horizon_threads` now, `HORIZON_WORKER_THREADS` caps it too, as
/// [`horizon_threads::worker_count`] says it caps every pool.
fn pool() -> Result<&'static Pool, String> {
    static POOL: OnceLock<Result<Pool, String>> = OnceLock::new();
    let threads = horizon_threads::sizing::for_pool(horizon_threads::sizing::Pool::Net);
    POOL.get_or_init(|| start(threads).map_err(|e| format!("network threads: {e}")))
        .as_ref()
        .map_err(Clone::clone)
}

fn start(threads: usize) -> std::io::Result<Pool> {
    let mut workers = Vec::new();
    for n in 0..threads {
        let poll = Poll::new()?;
        let worker = Arc::new(Worker {
            waker: Waker::new(poll.registry(), WAKER)?,
            inbox: Mutex::default(),
            load: AtomicUsize::new(0),
        });
        let mine = worker.clone();
        // Payload handlers of wasm mods run on these threads (the server's network root).
        horizon_guest_stack::spawn(format!("horizon-net-{n}"), move || run(poll, &mine))?;
        workers.push(worker);
    }
    Ok(Pool { workers })
}

/// A connection handed to its thread.
struct Adopted {
    socket: Socket,
    reader: ConnReader,
    writer: ConnWriter,
    outbox: Arc<Outbox>,
    session: Box<dyn Session>,
    timeout: Duration,
}

/// Serve a connection from now on, on its outbox's thread: `timeout` is how
/// long it may read nothing, or have a write wait.
pub(super) fn adopt(
    socket: Socket,
    (reader, writer): (ConnReader, ConnWriter),
    outbox: Arc<Outbox>,
    session: Box<dyn Session>,
    timeout: Duration,
) {
    let worker = outbox.worker.clone();
    worker.load.fetch_add(1, Ordering::Relaxed);
    let adopted = Adopted {
        socket,
        reader,
        writer,
        outbox,
        session,
        timeout,
    };
    if worker.post(|i| i.adopt.push(adopted)) {
        worker.wake();
    }
}

struct WorkerLoop {
    events: Events,
    conns: Vec<Option<Conn>>,
    free: Vec<usize>,
    touched: Vec<usize>,
    /// Connections whose previous [`Conn::read`] hit its per-turn budget and must
    /// be polled again without waiting for a new edge-triggered readiness event.
    pending_reads: Vec<usize>,
    read_scratch: Vec<usize>,
    sweep_at: Instant,
    release_seen: u64,
}
impl WorkerLoop {
    fn new(now: Instant) -> Self {
        Self {
            events: Events::with_capacity(1024),
            conns: Vec::new(),
            free: Vec::new(),
            touched: Vec::new(),
            pending_reads: Vec::new(),
            read_scratch: Vec::new(),
            sweep_at: now + SWEEP,
            release_seen: horizon_threads::release_seen(),
        }
    }

    fn step(&mut self, poll: &mut Poll, worker: &Arc<Worker>) {
        let wait = if self.pending_reads.is_empty() {
            self.sweep_at.saturating_duration_since(Instant::now())
        } else {
            Duration::ZERO
        };
        if let Err(e) = poll.poll(&mut self.events, Some(wait))
            && e.kind() != ErrorKind::Interrupted
        {
            log::warn!("[lan] network poll: {e}");
            std::thread::sleep(SWEEP);
        }
        let now = Instant::now();
        self.read_scratch.clear();
        std::mem::swap(&mut self.pending_reads, &mut self.read_scratch);
        for &i in &self.read_scratch {
            if let Some(Some(c)) = self.conns.get_mut(i) {
                c.read_queued = false;
            }
        }
        for event in &self.events {
            let i = event.token().0;
            let Some(Some(c)) = self.conns.get_mut(i) else {
                continue;
            };
            if (event.is_readable() || event.is_read_closed() || event.is_error())
                && !c.read_queued
                && c.read(now)
            {
                c.read_queued = true;
                self.pending_reads.push(i);
            }
            if event.is_writable() || event.is_write_closed() || event.is_error() {
                c.serve(now);
            }
            self.touched.push(i);
        }
        for i in self.read_scratch.drain(..) {
            let Some(Some(c)) = self.conns.get_mut(i) else {
                continue;
            };
            if !c.read_queued && c.read(now) {
                c.read_queued = true;
                self.pending_reads.push(i);
            }
            self.touched.push(i);
        }
        let inbox =
            std::mem::take(&mut *worker.inbox.lock().unwrap_or_else(PoisonError::into_inner));
        for adopted in inbox.adopt {
            let i = self.free.pop().unwrap_or(self.conns.len());
            if i == self.conns.len() {
                self.conns.push(None);
            }
            match Conn::register(adopted, poll.registry(), worker, i, now) {
                Ok(mut c) => {
                    c.outbox.attach(i);
                    if c.read(now) {
                        c.read_queued = true;
                        self.pending_reads.push(i);
                    }
                    c.serve(now);
                    self.conns[i] = Some(c);
                    self.touched.push(i);
                }
                Err(()) => self.free.push(i),
            }
        }
        for i in inbox.read {
            if let Some(Some(c)) = self.conns.get_mut(i) {
                if c.read_queued {
                    c.serve(now);
                } else if c.memory_ready(now) {
                    c.read_queued = true;
                    self.pending_reads.push(i);
                }
                self.touched.push(i);
            }
        }
        for i in inbox.serve {
            if let Some(Some(c)) = self.conns.get_mut(i) {
                c.serve(now);
                self.touched.push(i);
            }
        }
        if now >= self.sweep_at {
            self.sweep_at = now + SWEEP;
            // Give back what was freed into this thread's heap (the packets it
            // read, the buffers of connections gone) when the server asks.
            if horizon_threads::release_asked(&mut self.release_seen) {
                if self.conns.iter().all(Option::is_none) {
                    self.conns = Vec::new();
                    self.free = Vec::new();
                    self.pending_reads = Vec::new();
                    self.read_scratch = Vec::new();
                }
                horizon_threads::release_free_memory();
            }
            self.touched.clear();
            for (i, slot) in self.conns.iter_mut().enumerate() {
                if let Some(c) = slot {
                    if c.sweep(now) && !c.read_queued {
                        c.read_queued = true;
                        self.pending_reads.push(i);
                    }
                    self.touched.push(i);
                }
            }
        }
        for i in self.touched.drain(..) {
            if self.conns[i].as_ref().is_some_and(|c| c.done(now)) {
                let c = self.conns[i].take().expect("checked");
                if c.read_queued {
                    self.pending_reads.retain(|&s| s != i);
                }
                c.close(poll.registry(), worker);
                self.free.push(i);
            }
        }
    }
}

fn run(mut poll: Poll, worker: &Arc<Worker>) {
    let mut state = WorkerLoop::new(Instant::now());
    loop {
        state.step(&mut poll, worker);
    }
}

/// A connection's stream, polled.
enum Io {
    Tcp(mio::net::TcpStream),
    Memory(Pipe),
}
impl Read for Io {
    fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
        match self {
            Self::Tcp(s) => s.read(out),
            Self::Memory(p) => p.read(out),
        }
    }
}
impl Write for Io {
    fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
        match self {
            Self::Tcp(s) => s.write(data),
            Self::Memory(p) => p.write(data),
        }
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// Why a read error ends a connection: a client that closed it is
/// Connection.channelInactive without details, multiplayer.disconnect.generic.
fn read_error(e: std::io::Error) -> String {
    match e.kind() {
        ErrorKind::ConnectionReset | ErrorKind::ConnectionAborted => "Disconnected".to_owned(),
        _ => horizon_protocol::Error::from(e).to_string(),
    }
}

/// A connection on its thread.
struct Conn {
    #[cfg(feature = "wire-fixture")]
    recorder: Option<fixture::Recorder>,
    io: Io,
    reader: ConnReader,
    writer: ConnWriter,
    /// Framed bytes, written from `written` on.
    out: Vec<u8>,
    written: usize,
    outbox: Arc<Outbox>,
    session: Box<dyn Session>,
    timeout: Duration,
    last_read: Instant,
    /// Since when `out` has waited on a client that reads nothing.
    stalled: Option<Instant>,
    /// [`Session::left`] was called: what arrives now is dropped.
    left: bool,
    /// Session holds an already-decoded packet deferred by ingress backpressure.
    deferred: bool,
    /// Queued in the worker's `pending_reads` list after hitting the per-turn read budget.
    read_queued: bool,
    /// A disconnect is in `out`: nothing more is taken from the outbox.
    draining: bool,
    close_at: Option<Instant>,
    /// Reusable scratch buffer swapped in `serve` so high-rate ticks avoid `Vec` allocs.
    serve_buf: Vec<Queued>,
}
impl Conn {
    /// Pipe readiness covers incoming data and capacity returned by peer reads.
    fn memory_ready(&mut self, now: Instant) -> bool {
        let more = self.read(now);
        self.serve(now);
        more && self.close_at.is_none()
    }

    fn register(
        a: Adopted,
        registry: &Registry,
        worker: &Arc<Worker>,
        i: usize,
        now: Instant,
    ) -> Result<Self, ()> {
        let io = match a.socket {
            Socket::Tcp(stream) => {
                let registered = stream.set_nonblocking(true).and_then(|()| {
                    let mut stream = mio::net::TcpStream::from_std(stream);
                    let interest = Interest::READABLE | Interest::WRITABLE;
                    registry.register(&mut stream, Token(i), interest)?;
                    Ok(stream)
                });
                match registered {
                    Ok(stream) => Io::Tcp(stream),
                    Err(e) => {
                        let mut session = a.session;
                        a.outbox.closed();
                        session.left(e.to_string());
                        session.closed();
                        worker.load.fetch_sub(1, Ordering::Relaxed);
                        return Err(());
                    }
                }
            }
            Socket::Memory(mut pipe) => {
                pipe.set_nonblocking(true);
                let worker = worker.clone();
                pipe.on_ready(move || {
                    if worker.post(|inbox| inbox.read.push(i)) {
                        worker.wake();
                    }
                });
                Io::Memory(pipe)
            }
        };
        Ok(Self {
            #[cfg(feature = "wire-fixture")]
            recorder: fixture::Recorder::start(&io, &a.writer, a.session.as_ref()),
            io,
            reader: a.reader,
            writer: a.writer,
            out: Vec::new(),
            written: 0,
            outbox: a.outbox,
            session: a.session,
            timeout: a.timeout,
            last_read: now,
            stalled: None,
            left: false,
            deferred: false,
            read_queued: false,
            draining: false,
            close_at: None,
            serve_buf: Vec::new(),
        })
    }

    fn left(&mut self, reason: String) {
        if !std::mem::replace(&mut self.left, true) {
            self.session.left(reason);
        }
    }
    /// Close now.
    fn end(&mut self, now: Instant, reason: impl Into<String>) {
        self.left(reason.into());
        self.close_at = Some(now);
    }
    fn done(&self, now: Instant) -> bool {
        self.close_at.is_some_and(|at| now >= at)
    }

    /// Read and hand over up to [`MAX_PACKETS_PER_TURN`] packets that arrived.
    /// Returns `true` when the per-turn budget was reached and unread data may
    /// remain, so the worker schedules another read pass without waiting for a
    /// new edge-triggered readiness event.
    fn read(&mut self, now: Instant) -> bool {
        let mut packets = 0usize;
        let mut reads = 0usize;
        loop {
            if self.deferred {
                if !self.left {
                    match self.session.flush_deferred() {
                        Verdict::Go => {
                            self.deferred = false;
                            packets += 1;
                        }
                        Verdict::Defer => {
                            self.last_read = now;
                            return false;
                        }
                        Verdict::Close(reason) => {
                            self.end(now, reason);
                            return false;
                        }
                        Verdict::Kick(reason, body) => {
                            self.deferred = false;
                            self.kick(now, reason, &body);
                            packets += 1;
                        }
                    }
                } else {
                    self.deferred = false;
                }
                if packets >= MAX_PACKETS_PER_TURN {
                    return self.close_at.is_none();
                }
                continue;
            }
            if packets >= MAX_PACKETS_PER_TURN {
                return self.close_at.is_none();
            }
            match self.reader.buffered() {
                Ok(Some((id, payload))) => {
                    self.last_read = now;
                    packets += 1;
                    if !self.left {
                        #[cfg(feature = "wire-fixture")]
                        if id == horizon_protocol::ids::play::serverbound::CLIENT_TICK_END
                            && let Some(log) = &mut self.recorder
                        {
                            log.tick += 1;
                        }
                        match self.session.packet(id, payload) {
                            Verdict::Go => {}
                            Verdict::Defer => {
                                self.deferred = true;
                                self.last_read = now;
                                return false;
                            }
                            Verdict::Close(reason) => {
                                self.end(now, reason);
                                return false;
                            }
                            Verdict::Kick(reason, body) => self.kick(now, reason, &body),
                        }
                    }
                    continue;
                }
                Ok(None) => {}
                Err(e) => {
                    self.end(now, e.to_string());
                    return false;
                }
            }
            if self.close_at.is_some() {
                return false;
            }
            if reads >= MAX_READS_PER_TURN {
                return true;
            }
            match self.reader.read_from(&mut self.io) {
                Ok(0) => {
                    #[cfg(feature = "wire-fixture")]
                    if let Some(log) = &mut self.recorder {
                        log.eof = self.reader.at_frame_boundary();
                    }
                    self.end(now, "Disconnected");
                    return false;
                }
                Ok(_) => {
                    self.last_read = now;
                    reads += 1;
                }
                Err(e) if e.kind() == ErrorKind::WouldBlock => return false,
                Err(e) if e.kind() == ErrorKind::Interrupted => {}
                Err(e) => {
                    self.end(now, read_error(e));
                    return false;
                }
            }
        }
    }

    /// Frame `bodies` into `out`, `queued` ones counted off `pending`: false
    /// if one could not be.
    fn frame(&mut self, now: Instant, mut bodies: Vec<Queued>, _queued: bool) -> bool {
        self.frame_drain(now, &mut bodies)
    }

    fn frame_drain(&mut self, now: Instant, bodies: &mut Vec<Queued>) -> bool {
        #[cfg(feature = "wire-fixture")]
        let start = self.out.len();
        let mut tally = (0, 0);
        // Drain by value so each body is freed once it is framed (#18313), while keeping buffer capacity.
        for body in bodies.drain(..) {
            // A run's packets are framed one by one, each as a body of its own was: the
            // same frames in the same order, shared as a shared body was.
            let (result, _framed) = if body.prepared {
                // A mod's rewriter sees published payloads too (`ConnWriter::rewritten_contents`).
                let result = self.writer.rewritten_contents(&body.body).map(|contents| {
                    for contents in contents {
                        self.writer.frame_into(&contents, &mut self.out);
                    }
                });
                (result, 1)
            } else if let super::Body::Run(run) = &body.body {
                let mut result = Ok(());
                let mut framed = 0;
                for packet in run.packets() {
                    result = super::conn::frame_body_tallied(
                        &mut self.writer,
                        packet,
                        &mut self.out,
                        &mut tally,
                        true,
                    );
                    if result.is_err() {
                        break;
                    }
                    framed += 1;
                }
                (result, framed)
            } else {
                (
                    super::conn::frame_body_tallied(
                        &mut self.writer,
                        &body.body,
                        &mut self.out,
                        &mut tally,
                        matches!(body.body, super::Body::Shared(_)),
                    ),
                    1,
                )
            };
            if let Err(e) = result {
                self.writer.count_frames(tally.0, tally.1);
                self.end(now, e.to_string());
                return false;
            }
            #[cfg(any(test, feature = "test-payload-probe"))]
            {
                self.outbox.probe[6].fetch_add(_framed, Ordering::Relaxed);
                self.outbox.probe[7].fetch_add(_framed, Ordering::Relaxed);
                self.outbox.probe[5].store(self.out.len() - self.written, Ordering::Relaxed);
            }
        }
        self.writer.count_frames(tally.0, tally.1);
        #[cfg(feature = "wire-fixture")]
        if let Some(log) = &mut self.recorder {
            log.frames(&self.out[start..]);
        }
        true
    }

    /// Send `disconnect` after everything queued, then close.
    fn kick(&mut self, now: Instant, reason: String, disconnect: &[u8]) {
        self.left(reason);
        if !self.draining {
            let (bodies, end) = self.outbox.take(true);
            if end == Some(End::Close) {
                return self.end(now, "Disconnected");
            }
            // The hub's own disconnect, if it was the last queued, does for this one.
            let ours = (end.is_none()).then(|| Body::from(disconnect.to_vec()));
            if !self.frame(now, bodies, true)
                || !self.frame(
                    now,
                    ours.into_iter()
                        .map(|body| Queued {
                            body,
                            prepared: false,
                            pending: self.outbox.pending.clone(),
                            cost: 0,
                        })
                        .collect(),
                    false,
                )
            {
                return;
            }
            self.draining = true;
        }
        self.serve(now);
    }

    /// Write what is framed, and frame what the outbox holds, while the
    /// client takes it.
    fn serve(&mut self, now: Instant) {
        let mut bodies = std::mem::take(&mut self.serve_buf);
        let mut finished = false;
        loop {
            if !self.flush(now) || self.close_at.is_some() {
                break;
            }
            // A close is seen even while the client takes nothing.
            let room = !self.draining && self.out.len() - self.written <= AHEAD;
            let end = self.outbox.take_into(room, &mut bodies);
            if end == Some(End::Close) {
                self.end(now, "Disconnected");
                break;
            }
            if bodies.is_empty() {
                finished = true;
                break;
            }
            if !self.frame_drain(now, &mut bodies) {
                break;
            }
            self.draining = end == Some(End::Disconnect);
        }
        bodies.clear();
        if bodies.capacity() > 512 {
            bodies.shrink_to(64);
        }
        self.serve_buf = bodies;
        if finished && self.draining && self.written == self.out.len() && self.close_at.is_none() {
            self.close_at = Some(now + LINGER);
        }
    }

    /// Write what is framed until the client takes no more: false once the
    /// connection failed.
    fn flush(&mut self, now: Instant) -> bool {
        if self.close_at.is_some_and(|at| at <= now) {
            return false;
        }
        #[cfg(any(test, feature = "test-payload-probe"))]
        let had_output = self.written < self.out.len();
        while self.written < self.out.len() {
            #[cfg(any(test, feature = "test-payload-probe"))]
            self.outbox.probe[0].fetch_add(1, Ordering::Relaxed);
            match self.io.write(&self.out[self.written..]) {
                Ok(0) => {
                    self.end(now, "Disconnected");
                    return false;
                }
                Ok(n) => {
                    self.written += n;
                    #[cfg(any(test, feature = "test-payload-probe"))]
                    {
                        self.outbox.probe[1].fetch_add(1, Ordering::Relaxed);
                        self.outbox.probe[2].fetch_add(n, Ordering::Relaxed);
                        self.outbox.probe[5]
                            .store(self.out.len() - self.written, Ordering::Relaxed);
                    }
                    self.stalled = None;
                }
                Err(e) if e.kind() == ErrorKind::WouldBlock => {
                    #[cfg(any(test, feature = "test-payload-probe"))]
                    self.outbox.probe[3].fetch_add(1, Ordering::Relaxed);
                    self.stalled.get_or_insert(now);
                    return true;
                }
                Err(e) if e.kind() == ErrorKind::Interrupted => {}
                Err(_) => {
                    self.end(now, "Disconnected");
                    return false;
                }
            }
        }
        #[cfg(any(test, feature = "test-payload-probe"))]
        {
            if had_output {
                self.outbox.probe[4].fetch_add(1, Ordering::Relaxed);
            }
            self.outbox.probe[6].store(0, Ordering::Relaxed);
        }
        self.out.clear();
        self.written = 0;
        self.stalled = None;
        if self.out.capacity() > 4 * AHEAD {
            self.out.shrink_to(AHEAD);
        }
        true
    }

    /// The connection's clocks: a keep-alive due, a client that sent nothing
    /// or took nothing for too long. Returns `true` if un-deferring hit the
    /// per-turn read budget and needs another read pass.
    fn sweep(&mut self, now: Instant) -> bool {
        if self.close_at.is_some() {
            return false;
        }
        let mut more_to_read = false;
        if !self.left && self.deferred {
            more_to_read = self.read(now);
            if self.close_at.is_some() {
                return false;
            }
        }
        if self
            .stalled
            .is_some_and(|t| now.duration_since(t) > self.timeout)
        {
            self.end(now, "Disconnected");
            return false;
        }
        if !self.left && now.duration_since(self.last_read) > self.timeout {
            self.end(now, horizon_protocol::Error::timed_out().to_string());
            return false;
        }
        if !self.draining
            && let Some(body) = self.session.tick(now)
            && self.frame(
                now,
                vec![Queued {
                    body: body.into(),
                    prepared: false,
                    pending: self.outbox.pending.clone(),
                    cost: 0,
                }],
                false,
            )
        {
            self.serve(now);
        }
        more_to_read && self.close_at.is_none()
    }

    fn close(mut self, registry: &Registry, worker: &Worker) {
        match &mut self.io {
            Io::Tcp(stream) => {
                let _ = registry.deregister(stream);
                let _ = stream.shutdown(std::net::Shutdown::Both);
            }
            Io::Memory(pipe) => {
                pipe.on_ready(|| {});
                pipe.shutdown();
            }
        }
        #[cfg(feature = "wire-fixture")]
        if let Some(log) = self.recorder.take() {
            let ended = self.draining || log.eof;
            log.stop(ended && self.written == self.out.len() && self.outbox.queued() == 0);
        }
        self.outbox.closed();
        self.left("Disconnected".to_owned());
        self.session.closed();
        worker.load.fetch_sub(1, Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use horizon_protocol::connection::Connection;
    use std::sync::mpsc::{Receiver, Sender, channel};

    #[derive(Debug, PartialEq)]
    enum Seen {
        Packet(i32, Vec<u8>),
        Left(String),
        Closed,
    }
    struct Probe {
        seen: Sender<Seen>,
        /// The packet id answered with a kick.
        kick_on: Option<i32>,
        /// Sent at the first sweep.
        unprompted: Option<Vec<u8>>,
    }
    impl Session for Probe {
        fn packet(&mut self, id: i32, payload: Vec<u8>) -> Verdict {
            let _ = self.seen.send(Seen::Packet(id, payload));
            if self.kick_on == Some(id) {
                Verdict::Kick("kicked".into(), body(0x7f, 3))
            } else {
                Verdict::Go
            }
        }
        fn tick(&mut self, _: Instant) -> Option<Vec<u8>> {
            self.unprompted.take()
        }
        fn left(&mut self, reason: String) {
            let _ = self.seen.send(Seen::Left(reason));
        }
        fn closed(&mut self) {
            let _ = self.seen.send(Seen::Closed);
        }
    }

    /// A packet body: a one-byte id, then `len` bytes.
    fn body(id: u8, len: usize) -> Vec<u8> {
        std::iter::once(id)
            .chain((0..len).map(|j| (j * 31 + usize::from(id)) as u8))
            .collect()
    }
    fn packet(body: &[u8]) -> (i32, Vec<u8>) {
        (i32::from(body[0]), body[1..].to_vec())
    }

    struct Served {
        outbox: Arc<Outbox>,
        pending: Arc<AtomicUsize>,
        seen: Receiver<Seen>,
    }
    impl Served {
        fn send(&self, bodies: Vec<Vec<u8>>, end: Option<End>) {
            let bodies: Vec<Body> = bodies.into_iter().map(Body::from).collect();
            let len: usize = bodies.iter().map(|b| charge(b.retained())).sum();
            self.pending.fetch_add(len, Ordering::Relaxed);
            self.outbox.send(bodies, end);
        }
        fn next(&self) -> Seen {
            self.seen.recv_timeout(Duration::from_secs(10)).unwrap()
        }
    }
    fn serve(
        server: Connection,
        probe: impl FnOnce(Sender<Seen>) -> Probe,
        timeout: Duration,
    ) -> Served {
        serve_with(server, probe, timeout, true)
    }
    fn serve_with(
        server: Connection,
        probe: impl FnOnce(Sender<Seen>) -> Probe,
        timeout: Duration,
        capped: bool,
    ) -> Served {
        let pending = Arc::new(AtomicUsize::new(0));
        let outbox = Outbox::new(pending.clone(), capped).unwrap();
        let (tx, seen) = channel();
        let (socket, reader, writer) = server.detach();
        adopt(
            socket,
            (reader, writer),
            outbox.clone(),
            Box::new(probe(tx)),
            timeout,
        );
        Served {
            outbox,
            pending,
            seen,
        }
    }
    fn quiet(seen: Sender<Seen>) -> Probe {
        Probe {
            seen,
            kick_on: None,
            unprompted: None,
        }
    }

    #[test]
    #[ignore = "daily"]
    fn a_socket_carries_packets_both_ways_in_order_then_disconnects() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let mut client = Connection::connect("127.0.0.1", port, Duration::from_secs(5)).unwrap();
        let mut server = Connection::from_stream(listener.accept().unwrap().0).unwrap();
        for c in [&mut client, &mut server] {
            c.set_compression(64);
            c.enable_encryption(&[5; 16]);
        }
        // The second arrives with the first, before the pool has the connection.
        client.send(&body(1, 10)).unwrap();
        client.send(&body(2, 10)).unwrap();
        assert_eq!(server.recv().unwrap(), packet(&body(1, 10)));
        let served = serve(server, quiet, Duration::from_secs(30));
        assert_eq!(served.next(), Seen::Packet(2, body(2, 10)[1..].to_vec()));
        // Small, compressed and shared (past 8 KiB) frames.
        let bodies: Vec<Vec<u8>> = (0..60)
            .map(|i| body(i as u8 + 3, [0, 63, 64, 300, 9000, 70_000][i % 6]))
            .collect();
        served.send(bodies.clone(), None);
        for b in &bodies {
            assert_eq!(client.recv().unwrap(), packet(b));
        }
        for i in 0..20u8 {
            client.send(&body(i + 3, 50)).unwrap();
        }
        for i in 0..20u8 {
            assert_eq!(
                served.next(),
                Seen::Packet(i32::from(i + 3), body(i + 3, 50)[1..].to_vec())
            );
        }
        assert_eq!(served.pending.load(Ordering::Relaxed), 0);
        served.send(vec![body(0x1d, 5)], Some(End::Disconnect));
        assert_eq!(client.recv().unwrap(), packet(&body(0x1d, 5)));
        assert!(client.recv().unwrap_err().is_end_of_stream());
        assert_eq!(served.next(), Seen::Left("Disconnected".into()));
        assert_eq!(served.next(), Seen::Closed);
    }

    /// Real packets of every size around the compression threshold and the length's
    /// VarInt, some past what a shared frame is kept for.
    fn run_packets(count: usize) -> Vec<Vec<u8>> {
        use horizon_protocol::entity_data::{Value, serializer};
        use horizon_protocol::packets::play::{self, Clientbound as C};
        [
            0usize, 1, 3, 20, 21, 22, 40, 60, 100, 300, 3000, 20_000, 2, 2, 7,
        ]
        .iter()
        .cycle()
        .take(count)
        .enumerate()
        .map(|(i, &n)| match i % 4 {
            // A packet every release has, small.
            3 => C::RotateHead(play::RotateHead {
                id: i as i32,
                head_yaw: i as i8,
            })
            .encode(),
            _ => C::SetEntityData(play::SetEntityData {
                id: i as i32,
                values: vec![(0, serializer::BYTE, Value::Byte(i as i8)); n],
            })
            .encode(),
        })
        .collect()
    }

    /// Everything a connection writes for `queue`, until it closes: the bytes on the wire.
    fn wire(
        compression: Option<i32>,
        encrypted: bool,
        queue: impl FnOnce() -> Vec<Body>,
    ) -> Vec<u8> {
        use std::io::Read;
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let mut raw = std::net::TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        raw.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
        let mut server = Connection::from_stream(listener.accept().unwrap().0).unwrap();
        if let Some(t) = compression {
            server.set_compression(t);
        }
        if encrypted {
            server.enable_encryption(&[5; 16]);
        }
        let served = serve(server, quiet, Duration::from_secs(30));
        let bodies = queue();
        let len: usize = bodies.iter().map(|b| charge(b.retained())).sum();
        served.pending.fetch_add(len, Ordering::Relaxed);
        served.outbox.send(bodies, Some(End::Disconnect));
        let mut bytes = Vec::new();
        let _ = raw.read_to_end(&mut bytes);
        bytes
    }

    #[cfg(feature = "wire-fixture")]
    #[test]
    fn wire_fixture_compares_packet_bodies_independently_of_compression() {
        let session = |threshold: Option<i32>, changed: bool| {
            let bytes = wire(threshold, false, || {
                let mut packets = run_packets(12);
                if changed {
                    packets[3][2] ^= 1;
                }
                packets.into_iter().map(Body::from).collect()
            });
            let dir = tempfile::tempdir().unwrap();
            let mut recorder = super::fixture::Recorder::open(
                dir.path().to_owned(),
                1,
                threshold.map(|t| t as usize),
            );
            recorder.frames(&bytes);
            recorder.stop(true);
            std::fs::read_to_string(dir.path().join("1.jsonl")).unwrap()
        };
        let plain = session(None, false);
        assert_eq!(plain, session(Some(64), false));
        let changed = session(Some(64), true);
        let entries = |s: &str| {
            s.lines()
                .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap())
                .collect::<Vec<_>>()
        };
        let (a, b) = (entries(&plain), entries(&changed));
        assert_eq!(a[13]["packets"], 12);
        assert_eq!(a[13]["complete"], true);
        assert_eq!(&a[..4], &b[..4]);
        assert_ne!(a[4]["digest"], b[4]["digest"]);
        assert_eq!(a[5]["digest"], b[5]["digest"]);
        assert_ne!(a[5]["hash"], b[5]["hash"]);
    }

    /// A run of packets (`Body::Run`), framed packet by packet on the connection, is
    /// written as the same bytes as the packets one by one: on the wire (no client
    /// decoding in between), with and without compression and encryption, among bodies of
    /// their own, with some packets that must be compressed in the middle of it, and for
    /// several connections at once that share the chunks. (A client of an older release
    /// takes the same per-packet framing; its session has no play state in a test.)
    #[test]
    fn a_run_is_written_as_its_packets_are() {
        use super::super::body::{Run, RunBuilder};
        let packets = run_packets(300);
        let mut builder = RunBuilder::default();
        for p in &packets {
            builder.push(p);
        }
        let chunks = builder.finish();
        assert!(
            chunks.len() > 1,
            "the packets span chunks ({})",
            chunks.len()
        );
        let own = |i: usize| Body::from(packets[i].clone());
        for compression in [None, Some(64)] {
            for encrypted in [false, true] {
                let by_bodies = wire(compression, encrypted, || {
                    let mut all: Vec<Body> = packets.iter().cloned().map(Body::from).collect();
                    all.insert(0, own(5));
                    all.insert(packets.len() + 1, own(6));
                    all
                });
                let by_runs = || {
                    wire(compression, encrypted, || {
                        let mut all = vec![own(5)];
                        for chunk in &chunks {
                            all.push(Run::new(chunk, 0, chunk.mark()).into_body());
                        }
                        all.push(own(6));
                        all
                    })
                };
                let what = format!("compression {compression:?}, encrypted {encrypted}");
                assert!(
                    by_bodies.len() > 100,
                    "{what}: the packets were written ({})",
                    by_bodies.len()
                );
                // Four connections at once, one set of chunks: the same bytes each.
                let four: Vec<Vec<u8>> = std::thread::scope(|scope| {
                    let handles: Vec<_> = (0..4).map(|_| scope.spawn(by_runs)).collect();
                    handles.into_iter().map(|h| h.join().unwrap()).collect()
                });
                for bytes in four {
                    assert!(bytes == by_bodies, "{what}");
                }
            }
        }
    }

    /// A run is given to a client of this process (a memory connection) as its packets,
    /// in order, when an older/other path reads the channel: the connection frames them.
    #[test]
    fn a_run_reaches_a_memory_client_as_its_packets() {
        use super::super::body::{Run, RunBuilder};
        let packets = run_packets(30);
        let mut builder = RunBuilder::default();
        for p in &packets {
            builder.push(p);
        }
        let chunks = builder.finish();
        let (a, b) = Pipe::pair();
        let mut client = Connection::local(a);
        let served = serve(Connection::local(b), quiet, Duration::from_secs(30));
        let queued: Vec<Body> = chunks
            .iter()
            .map(|chunk| Run::new(chunk, 0, chunk.mark()).into_body())
            .collect();
        let len: usize = queued.iter().map(|b| charge(b.retained())).sum();
        served.pending.fetch_add(len, Ordering::Relaxed);
        served.outbox.send(queued, None);
        for p in &packets {
            assert_eq!(client.recv().unwrap(), packet(p));
        }
    }

    #[test]
    fn a_kick_goes_after_what_was_queued_and_ends_the_packets() {
        let (a, b) = Pipe::pair();
        let mut client = Connection::local(a);
        let probe = |seen| Probe {
            seen,
            kick_on: Some(9),
            unprompted: Some(body(0x21, 2)),
        };
        let served = serve(Connection::local(b), probe, Duration::from_secs(30));
        // The queued packet and the one the session sends of its own accord
        // are framed by different paths (`Outbox::take` and `Session::tick`
        // in `sweep`), so which of the two goes out first is the sweep's
        // timing, not an order the pool promises: take both, then tell them
        // apart. The kick still has to come after the queued one.
        served.send(vec![body(3, 10)], None);
        // The first worker sweep may send the session's unsolicited packet
        // before the test queues its packet. Both must arrive before the kick,
        // but these independent producers have no ordering between them.
        let mut received = [client.recv().unwrap(), client.recv().unwrap()];
        received.sort();
        assert_eq!(received, [packet(&body(3, 10)), packet(&body(0x21, 2))]);
        client.send(&body(9, 1)).unwrap();
        client.send(&body(10, 1)).unwrap();
        assert_eq!(client.recv().unwrap(), packet(&body(0x7f, 3)));
        assert!(client.recv().is_err());
        assert_eq!(served.next(), Seen::Packet(9, body(9, 1)[1..].to_vec()));
        assert_eq!(served.next(), Seen::Left("kicked".into()));
        assert_eq!(served.next(), Seen::Closed);
        // Nothing after the kick, and nothing queued once closed.
        assert!(served.seen.try_recv().is_err());
        assert!(served.outbox.push(vec![body(4, 1).into()], None).is_none());
    }

    #[test]
    fn a_silent_client_times_out() {
        let (a, b) = Pipe::pair();
        let mut client = Connection::local(a);
        let served = serve(Connection::local(b), quiet, Duration::from_millis(300));
        assert_eq!(served.next(), Seen::Left("Timed out".into()));
        assert_eq!(served.next(), Seen::Closed);
        assert!(client.recv().is_err());
    }

    /// A client that reads nothing holds its disconnect unwritten; a close
    /// then ends the connection at once.
    #[test]
    #[ignore = "daily"]
    fn a_close_ends_a_disconnect_the_client_does_not_take() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let client = Connection::connect("127.0.0.1", port, Duration::from_secs(5)).unwrap();
        let mut socket = listener.accept().unwrap().0;
        socket.set_nonblocking(true).unwrap();
        // Windows may buffer an entire large first write. Establish actual backpressure with
        // small framed writes before adoption, rather than assuming the batch below fills it.
        let fill = horizon_protocol::frame::encode(&body(0, 65535), None).unwrap();
        let mut filled = 0;
        let mut offset = 0;
        let fill_until = Instant::now() + Duration::from_secs(5);
        loop {
            assert!(Instant::now() < fill_until, "socket prefill timed out");
            match socket.write(&fill[offset..]) {
                Ok(n) => {
                    assert!(n > 0, "socket closed during prefill");
                    filled += n;
                    assert!(filled < MAX_PENDING, "socket did not apply backpressure");
                    offset = (offset + n) % fill.len();
                }
                Err(e) if e.kind() == ErrorKind::WouldBlock => break,
                Err(e) if e.kind() == ErrorKind::Interrupted => {}
                Err(e) => panic!("socket prefill: {e}"),
            }
        }
        socket.set_nonblocking(false).unwrap();
        let server = Connection::from_stream(socket).unwrap();
        let served = serve(server, quiet, Duration::from_secs(30));
        // Fill the socket until the outbox waits. A fixed amount may all go
        // through: Windows takes a write of any size whole while its buffer
        // has room.
        let full = || {
            std::thread::sleep(Duration::from_millis(50));
            served.pending.load(Ordering::Relaxed) > 0
        };
        for i in 0..=u8::MAX {
            if full() && full() && full() {
                break;
            }
            assert!(i < u8::MAX, "the socket took everything");
            served.send(vec![body(i, 1 << 20)], None);
        }
        served.send(Vec::new(), Some(End::Disconnect));
        std::thread::sleep(Duration::from_millis(300));
        assert!(served.seen.try_recv().is_err(), "still writing");
        served.send(Vec::new(), Some(End::Close));
        assert_eq!(served.next(), Seen::Left("Disconnected".into()));
        assert_eq!(served.next(), Seen::Closed);
        drop(client);
    }

    #[test]
    fn a_close_or_too_much_queued_drops_what_waits() {
        for overflow in [false, true] {
            let (a, b) = Pipe::pair();
            let mut client = Connection::local(a);
            let served = serve(Connection::local(b), quiet, Duration::from_secs(30));
            if overflow {
                served.pending.store(MAX_PENDING, Ordering::Relaxed);
                served.send(vec![body(3, 10)], None);
            } else {
                served.send(Vec::new(), Some(End::Close));
            }
            assert!(client.recv().is_err());
            assert_eq!(served.next(), Seen::Left("Disconnected".into()));
            assert_eq!(served.next(), Seen::Closed);
        }
    }

    /// A client in this process takes a join's whole first view at once: queued past the
    /// limit, it is served and stays connected.
    #[test]
    fn an_uncapped_connection_outlasts_too_much_queued() {
        let (a, b) = Pipe::pair();
        let mut client = Connection::local(a);
        let served = serve_with(Connection::local(b), quiet, Duration::from_secs(30), false);
        served.pending.store(MAX_PENDING, Ordering::Relaxed);
        served.send(vec![body(3, 10)], None);
        assert_eq!(client.recv().unwrap().0, 3);
        assert!(served.seen.try_recv().is_err());
    }

    #[test]
    fn read_budget_yields_to_peer_and_sweeps_then_drains_without_stall() {
        struct RecordingSession {
            packets: Arc<Mutex<Vec<i32>>>,
            ticks: Arc<AtomicUsize>,
            disconnected: Arc<AtomicUsize>,
        }
        impl Session for RecordingSession {
            fn packet(&mut self, id: i32, _: Vec<u8>) -> Verdict {
                self.packets.lock().unwrap().push(id);
                Verdict::Go
            }
            fn tick(&mut self, _: Instant) -> Option<Vec<u8>> {
                self.ticks.fetch_add(1, Ordering::Relaxed);
                None
            }
            fn left(&mut self, _: String) {
                self.disconnected.fetch_add(1, Ordering::Relaxed);
            }
            fn closed(&mut self) {}
        }

        enum ClientEnd {
            Tcp(std::net::TcpStream),
            Memory(Connection),
        }
        impl ClientEnd {
            fn send_burst(&mut self, ids: &[i32]) {
                match self {
                    Self::Tcp(stream) => {
                        let mut framed = Vec::new();
                        for &id in ids {
                            framed.extend_from_slice(
                                &horizon_protocol::frame::encode(&body(id as u8, 4), None).unwrap(),
                            );
                        }
                        stream.write_all(&framed).unwrap();
                    }
                    Self::Memory(conn) => {
                        for &id in ids {
                            conn.send(&body(id as u8, 4)).unwrap();
                        }
                    }
                }
            }
        }

        const TOTAL: usize = MAX_PACKETS_PER_TURN * 3 + 15;
        let expected_a: Vec<i32> = (0..TOTAL).map(|i| (i % 120) as i32).collect();

        for use_tcp in [true, false] {
            let mut poll = Poll::new().unwrap();
            let worker = Arc::new(Worker {
                waker: Waker::new(poll.registry(), WAKER).unwrap(),
                inbox: Mutex::default(),
                load: AtomicUsize::new(0),
            });
            let mut state = WorkerLoop::new(Instant::now());

            let make_pair = || -> (ClientEnd, Connection) {
                if use_tcp {
                    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
                    let client =
                        std::net::TcpStream::connect(listener.local_addr().unwrap()).unwrap();
                    client.set_nodelay(true).unwrap();
                    let server = Connection::from_stream(listener.accept().unwrap().0).unwrap();
                    (ClientEnd::Tcp(client), server)
                } else {
                    let (a, b) = Pipe::pair();
                    (
                        ClientEnd::Memory(Connection::local(a)),
                        Connection::local(b),
                    )
                }
            };

            let (mut client_a, server_a) = make_pair();
            let (mut client_b, server_b) = make_pair();

            let packets_a = Arc::new(Mutex::new(Vec::new()));
            let ticks_a = Arc::new(AtomicUsize::new(0));
            let disconnected_a = Arc::new(AtomicUsize::new(0));
            let packets_b = Arc::new(Mutex::new(Vec::new()));
            let ticks_b = Arc::new(AtomicUsize::new(0));
            let disconnected_b = Arc::new(AtomicUsize::new(0));

            for (server, packets, ticks, disconnected) in [
                (
                    server_a,
                    packets_a.clone(),
                    ticks_a.clone(),
                    disconnected_a.clone(),
                ),
                (
                    server_b,
                    packets_b.clone(),
                    ticks_b.clone(),
                    disconnected_b.clone(),
                ),
            ] {
                let (socket, reader, writer) = server.detach();
                let outbox = Arc::new(Outbox {
                    #[cfg(any(test, feature = "test-payload-probe"))]
                    probe: std::array::from_fn(|_| AtomicUsize::new(0)),
                    queue: Mutex::default(),
                    pending: Arc::default(),
                    capped: true,
                    worker: worker.clone(),
                });
                worker.load.fetch_add(1, Ordering::Relaxed);
                let adopted = Adopted {
                    socket,
                    reader,
                    writer,
                    outbox,
                    session: Box::new(RecordingSession {
                        packets,
                        ticks,
                        disconnected,
                    }),
                    timeout: Duration::from_secs(30),
                };
                if worker.post(|i| i.adopt.push(adopted)) {
                    worker.wake();
                }
            }

            // Adopt and register both connections on this single worker.
            state.step(&mut poll, &worker);
            assert_eq!(state.conns.len(), 2);

            // Send a single burst exceeding MAX_PACKETS_PER_TURN on A, plus one packet on B.
            client_a.send_burst(&expected_a);
            client_b.send_burst(&[0x55]);

            let mut prev_a = 0usize;
            let mut b_seen_while_a_pending = false;
            let mut sweep_ran_while_a_pending = false;
            let mut triggered_sweep = false;
            let started = Instant::now();

            for _ in 0..32 {
                state.step(&mut poll, &worker);
                let count_a = packets_a.lock().unwrap().len();
                let delta_a = count_a - prev_a;
                assert!(
                    delta_a <= MAX_PACKETS_PER_TURN,
                    "use_tcp={use_tcp}: single turn delivered {delta_a} > {MAX_PACKETS_PER_TURN}"
                );
                prev_a = count_a;

                if count_a > 0 && count_a < TOTAL {
                    if !packets_b.lock().unwrap().is_empty() {
                        b_seen_while_a_pending = true;
                    }
                    if ticks_a.load(Ordering::Relaxed) > 0 && ticks_b.load(Ordering::Relaxed) > 0 {
                        sweep_ran_while_a_pending = true;
                    }
                    if !triggered_sweep {
                        assert!(
                            !state.pending_reads.is_empty(),
                            "use_tcp={use_tcp}: budget yield must queue a re-poll"
                        );
                        // Trigger a sweep on the next turn while A still has buffered packets.
                        state.sweep_at = Instant::now();
                        triggered_sweep = true;
                    } else {
                        // Push sweep_at far ahead so draining the rest of A proves zero-timeout
                        // re-poll continuation with no new edge event and no sweep wake.
                        state.sweep_at = Instant::now() + Duration::from_secs(60);
                    }
                }

                if count_a == TOTAL
                    && packets_b.lock().unwrap().len() == 1
                    && state.pending_reads.is_empty()
                {
                    break;
                }
            }

            assert!(
                started.elapsed() < Duration::from_secs(5),
                "use_tcp={use_tcp}: draining remaining buffered bytes stalled"
            );
            assert_eq!(disconnected_a.load(Ordering::Relaxed), 0);
            assert_eq!(disconnected_b.load(Ordering::Relaxed), 0);
            assert!(
                b_seen_while_a_pending,
                "use_tcp={use_tcp}: peer connection B was starved until A finished"
            );
            assert!(
                sweep_ran_while_a_pending,
                "use_tcp={use_tcp}: sweeps were starved until A finished"
            );
            assert_eq!(*packets_a.lock().unwrap(), expected_a);
            assert_eq!(*packets_b.lock().unwrap(), vec![0x55]);
            assert!(state.pending_reads.is_empty());

            for c in state.conns.drain(..).flatten() {
                c.close(poll.registry(), &worker);
            }
        }
    }
}

#[cfg(test)]
mod memory_progress_tests;

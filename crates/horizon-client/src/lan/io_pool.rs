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
        Arc, Condvar, Mutex, MutexGuard, OnceLock, PoisonError,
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

/// Connections told to disconnect whose disconnect is not on the socket yet.
static DISCONNECTING: (Mutex<usize>, Condvar) = (Mutex::new(0), Condvar::new());

/// Waits, up to `limit`, until every connection told to disconnect has written
/// its disconnect to its socket (or closed): a server's stop must not end before
/// the message is on its way. Returns whether none is left.
pub fn wait_for_disconnects(limit: Duration) -> bool {
    let (count, closed) = &DISCONNECTING;
    let count = count.lock().unwrap_or_else(PoisonError::into_inner);
    let (count, _) = closed
        .wait_timeout_while(count, limit, |count| *count > 0)
        .unwrap_or_else(PoisonError::into_inner);
    *count == 0
}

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
    /// Counted in [`DISCONNECTING`].
    disconnecting: bool,
}

// Include allocation capacity and geometric queue growth, even for empty bodies.
pub(super) fn charge(retained: usize) -> usize {
    retained.saturating_add(std::mem::size_of::<Queued>() * 2)
}

pub(super) fn reserve(counter: &AtomicUsize, cost: usize) -> bool {
    counter
        .try_update(Ordering::AcqRel, Ordering::Relaxed, |n| {
            n.checked_add(cost).filter(|n| *n <= MAX_PENDING)
        })
        .is_ok()
}

#[derive(Default)]
pub(super) struct Pending {
    /// All unframed bytes, including prepared payloads, for the hub's chunk throttling.
    total: Arc<AtomicUsize>,
    /// A local player's first view can exceed MAX_PENDING. Bound prepared mod traffic
    /// separately there so that burst cannot starve attachment sync (#28432).
    memory_payloads: Option<AtomicUsize>,
}

impl Pending {
    fn over_limit(&self) -> bool {
        self.memory_payloads.is_none() && self.total.load(Ordering::Relaxed) > MAX_PENDING
    }

    pub(super) fn payload_counter(&self) -> &AtomicUsize {
        self.memory_payloads.as_ref().unwrap_or(&self.total)
    }

    pub(super) fn reserve_payload(&self, cost: usize) -> bool {
        if !reserve(self.payload_counter(), cost) {
            return false;
        }
        if self.memory_payloads.is_some() {
            self.total.fetch_add(cost, Ordering::AcqRel);
        }
        true
    }

    pub(super) fn refund_payload(&self, cost: usize) {
        self.total.fetch_sub(cost, Ordering::Relaxed);
        if let Some(payloads) = &self.memory_payloads {
            payloads.fetch_sub(cost, Ordering::Relaxed);
        }
    }
}

pub(super) struct Queued {
    body: Body,
    prepared: bool,
    pending: Arc<Pending>,
    cost: usize,
}
impl Drop for Queued {
    fn drop(&mut self) {
        if self.prepared {
            self.pending.refund_payload(self.cost);
        } else {
            self.pending.total.fetch_sub(self.cost, Ordering::Relaxed);
        }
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
    pub(super) pending: Arc<Pending>,
    worker: Arc<Worker>,
}
/// An outbox no thread ever took is gone with its disconnect unsent.
impl Drop for Outbox {
    fn drop(&mut self) {
        self.disconnect_sent();
    }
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
            pending: Arc::new(Pending {
                total: pending,
                memory_payloads: (!capped).then(AtomicUsize::default),
            }),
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
                if end == Some(End::Disconnect) {
                    q.disconnecting = true;
                    *DISCONNECTING
                        .0
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner) += 1;
                }
                q.bodies.reserve(bodies.len());
                for body in bodies.drain(..) {
                    q.bodies.push(Queued {
                        cost: charge(body.retained()),
                        body,
                        prepared: false,
                        pending: self.pending.clone(),
                    });
                }
                q.end = if self.pending.over_limit() {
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
    pub(super) fn take(&self, room: bool) -> (Vec<Queued>, Option<End>) {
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
        drop(q);
        self.disconnect_sent();
    }
    /// The connection owes [`wait_for_disconnects`] nothing more.
    fn disconnect_sent(&self) {
        if std::mem::take(&mut self.queue().disconnecting) {
            *DISCONNECTING
                .0
                .lock()
                .unwrap_or_else(PoisonError::into_inner) -= 1;
            DISCONNECTING.1.notify_all();
        }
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
                    horizon_protocol::frame::release_compressor();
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
            self.outbox.disconnect_sent();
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
mod tests;

#[cfg(test)]
mod memory_progress_tests;

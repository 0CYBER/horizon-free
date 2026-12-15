use std::collections::VecDeque;
use std::io::{self, Write};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender, TrySendError};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};

use flate2::Compression;
use flate2::write::GzEncoder;
use prost::Message;

use crate::v1::{self, Capture, Side};

/// `Capture.format` this crate writes: it changes only if the live-follow rules change.
pub const FORMAT: u32 = 1;
/// Messages the writer thread's channel holds before producers start dropping.
pub const CHANNEL_CAPACITY: usize = 4096;
/// Definition fields (`String`, `CounterDef`) queued per writer while the channel is full.
pub const PENDING_DEFINITION_CAPACITY: usize = CHANNEL_CAPACITY * 4;
pub const WRITER_THREAD_NAME: &str = "horizon-perf-writer";

/// One element of one repeated top-level field of `Capture`: the unit a writer appends.
#[derive(Clone, Debug, PartialEq)]
pub enum Field {
    Start(v1::Start),
    String(v1::StringEntry),
    History(v1::HealthWindow),
    SlowHistory(v1::SlowEvent),
    World(v1::WorldSnapshot),
    Mark(v1::Mark),
    Warning(v1::Warning),
    Health(v1::HealthSample),
    CounterDef(v1::CounterDef),
    Counters(v1::CounterSample),
    Slow(v1::SlowEvent),
    SpanBlock(v1::SpanBlock),
    Memory(v1::MemorySnapshot),
    Timeline(v1::TimelineChunk),
    Spans(v1::SpanSummary),
    Workers(v1::Workers),
    Samples(v1::SampleProfile),
    Net(v1::NetTraffic),
    Gpu(v1::GpuPasses),
    GpuFrames(v1::GpuFrames),
    Bench(v1::BenchResult),
    Stop(v1::Stop),
}

impl Field {
    /// Whether this field defines ids referenced by later fields and should retry in order instead of dropping.
    pub fn is_definition(&self) -> bool {
        matches!(self, Field::String(_) | Field::CounterDef(_))
    }

    pub fn side(&self) -> Side {
        match self {
            Field::Start(m) => m.side(),
            Field::String(m) => m.side(),
            Field::History(m) => m.side(),
            Field::SlowHistory(m) | Field::Slow(m) => m.side(),
            Field::World(m) => m.side(),
            Field::Mark(m) => m.side(),
            Field::Warning(m) => m.side(),
            Field::Health(m) => m.side(),
            Field::CounterDef(m) => m.side(),
            Field::Counters(m) => m.side(),
            Field::SpanBlock(m) => m.side(),
            Field::Memory(m) => m.side(),
            Field::Timeline(m) => m.side(),
            Field::Spans(m) => m.side(),
            Field::Workers(m) => m.side(),
            Field::Samples(m) => m.side(),
            Field::Net(m) => m.side(),
            Field::Gpu(m) => m.side(),
            Field::GpuFrames(m) => m.side(),
            Field::Bench(m) => m.side(),
            Field::Stop(m) => m.side(),
        }
    }

    fn into_capture(self) -> Capture {
        let mut c = Capture::default();
        match self {
            Field::Start(m) => c.start.push(m),
            Field::String(m) => c.strings.push(m),
            Field::History(m) => c.history.push(m),
            Field::SlowHistory(m) => c.slow_history.push(m),
            Field::World(m) => c.world.push(m),
            Field::Mark(m) => c.marks.push(m),
            Field::Warning(m) => c.warnings.push(m),
            Field::Health(m) => c.health.push(m),
            Field::CounterDef(m) => c.counter_defs.push(m),
            Field::Counters(m) => c.counters.push(m),
            Field::Slow(m) => c.slow.push(m),
            Field::SpanBlock(m) => c.span_blocks.push(m),
            Field::Memory(m) => c.memory.push(m),
            Field::Timeline(m) => c.timeline.push(m),
            Field::Spans(m) => c.spans.push(m),
            Field::Workers(m) => c.workers.push(m),
            Field::Samples(m) => c.samples.push(m),
            Field::Net(m) => c.net.push(m),
            Field::Gpu(m) => c.gpu.push(m),
            Field::GpuFrames(m) => c.gpu_frames.push(m),
            Field::Bench(m) => c.bench.push(m),
            Field::Stop(m) => c.stop.push(m),
        }
        c
    }
}

/// Writes one capture as a single gzip stream, synchronously, with a sync flush after every field.
pub struct CaptureWriter<W: Write> {
    gz: GzEncoder<W>,
    buf: Vec<u8>,
}

impl<W: Write> CaptureWriter<W> {
    /// Starts the stream with `format`, flushed, so even an empty capture inflates to a whole field.
    pub fn new(out: W) -> io::Result<Self> {
        let mut writer = Self {
            gz: GzEncoder::new(out, Compression::default()),
            buf: Vec::new(),
        };
        writer.append(&Capture {
            format: FORMAT,
            ..Capture::default()
        })?;
        Ok(writer)
    }

    /// Appends one whole top-level field, then sync-flushes it through to `out`.
    pub fn write(&mut self, field: Field) -> io::Result<()> {
        self.append(&field.into_capture())
    }

    fn append(&mut self, single: &Capture) -> io::Result<()> {
        self.buf.clear();
        single.encode(&mut self.buf).map_err(io::Error::other)?;
        self.gz.write_all(&self.buf)?;
        self.gz.flush()
    }

    /// Appends bytes that are whole top-level fields already (another side's stream), then sync-flushes.
    pub fn write_raw(&mut self, fields: &[u8]) -> io::Result<()> {
        self.gz.write_all(fields)?;
        self.gz.flush()
    }

    pub fn get_ref(&self) -> &W {
        self.gz.get_ref()
    }

    /// Ends the deflate stream and writes the gzip trailer.
    pub fn finish(self) -> io::Result<W> {
        self.gz.finish()
    }
}

#[derive(Default)]
struct Dropped([AtomicU64; 3]);

impl Dropped {
    fn slot(&self, side: Side) -> &AtomicU64 {
        &self.0[(side as usize).min(2)]
    }
}

enum Item {
    Field(Field),
    Raw(Vec<u8>),
}

/// What became of bytes offered to [`FieldSender::try_send_raw`].
#[derive(Debug, PartialEq, Eq)]
pub enum RawSend {
    Sent,
    /// The channel had no room; the bytes come back to try again.
    Full(Vec<u8>),
    /// The writer is gone.
    Closed,
}

struct PendingDefs {
    queue: VecDeque<Field>,
    cap: usize,
}

/// The producers' end of a writer thread's bounded channel.
#[derive(Clone)]
pub struct FieldSender {
    tx: SyncSender<Item>,
    dropped: Arc<Dropped>,
    dropped_defs: Arc<Dropped>,
    pending_defs: Arc<Mutex<PendingDefs>>,
    /// Serializes blocking sends without keeping the live retry queue locked.
    blocking: Arc<Mutex<()>>,
    closed: Arc<AtomicBool>,
    writer_failed: Arc<AtomicBool>,
}

impl FieldSender {
    /// Queues `field` without waiting for ordinary samples:
    /// - Definition fields (`String`, `CounterDef`) retry in order through a bounded queue when the channel is full.
    /// - Ordinary fields flush queued definitions first and drop (counted for their side) if definitions remain queued or the channel is full.
    /// - `Stop` flushes all queued definitions and waits for channel room.
    pub fn send(&self, field: Field) -> bool {
        if let Field::Stop(_) = field {
            return self.send_blocking(field);
        }
        if field.is_definition() {
            let mut pending = self.pending_defs.lock().unwrap_or_else(|e| e.into_inner());
            return self.send_definition_locked(&mut pending, field);
        }
        if self.closed.load(Ordering::Acquire) {
            self.record_drop(&field);
            return false;
        }
        let Ok(mut pending) = self.pending_defs.try_lock() else {
            self.record_drop(&field);
            return false;
        };
        match self.drain_pending_try(&mut pending) {
            Ok(true) => {}
            Ok(false) | Err(()) => {
                self.record_drop(&field);
                return false;
            }
        }
        match self.tx.try_send(Item::Field(field)) {
            Ok(()) => true,
            Err(TrySendError::Full(Item::Field(field))) => {
                self.record_drop(&field);
                false
            }
            Err(TrySendError::Full(Item::Raw(_))) => unreachable!(),
            Err(TrySendError::Disconnected(item)) => {
                self.mark_closed(&mut pending, Some(item));
                false
            }
        }
    }

    /// Flushes queued definitions in order, waiting for channel room; returns `false` if the writer is gone.
    pub fn flush_definitions(&self) -> bool {
        let _guard = self.blocking.lock().unwrap_or_else(|e| e.into_inner());
        self.drain_pending_blocking()
    }

    /// Flushes queued definitions and sends `field`, waiting for channel room; returns `false` if the writer is gone.
    pub fn send_blocking(&self, field: Field) -> bool {
        let _guard = self.blocking.lock().unwrap_or_else(|e| e.into_inner());
        if !self.drain_pending_blocking() {
            self.record_drop(&field);
            return false;
        }
        self.send_waiting(field)
    }

    fn send_waiting(&self, field: Field) -> bool {
        if let Err(mpsc::SendError(item)) = self.tx.send(Item::Field(field)) {
            let mut pending = self.pending_defs.lock().unwrap_or_else(|e| e.into_inner());
            self.mark_closed(&mut pending, Some(item));
            return false;
        }
        true
    }

    /// Queues bytes that are whole top-level fields, never dropping them: a full channel hands them back.
    pub fn try_send_raw(&self, fields: Vec<u8>) -> RawSend {
        if self.closed.load(Ordering::Acquire) {
            return RawSend::Closed;
        }
        let Ok(mut pending) = self.pending_defs.try_lock() else {
            return RawSend::Full(fields);
        };
        match self.drain_pending_try(&mut pending) {
            Ok(true) => {}
            Ok(false) => return RawSend::Full(fields),
            Err(()) => return RawSend::Closed,
        }
        match self.tx.try_send(Item::Raw(fields)) {
            Ok(()) => RawSend::Sent,
            Err(TrySendError::Full(Item::Raw(fields))) => RawSend::Full(fields),
            Err(_) => {
                self.mark_closed(&mut pending, None);
                RawSend::Closed
            }
        }
    }

    /// Fields of `side` dropped so far because the channel or definition retry queue was full, or the writer closed.
    pub fn dropped(&self, side: Side) -> u64 {
        self.dropped.slot(side).load(Ordering::Relaxed)
    }

    /// Definition fields (`String`, `CounterDef`) of `side` dropped because the retry queue overflowed or the writer closed.
    pub fn dropped_definitions(&self, side: Side) -> u64 {
        self.dropped_defs.slot(side).load(Ordering::Relaxed)
    }

    /// Definition fields currently queued waiting for channel room.
    pub fn pending_definitions(&self) -> usize {
        self.pending_defs
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .queue
            .len()
    }

    /// Whether the writer thread has stopped accepting fields.
    pub fn is_closed(&self) -> bool {
        self.closed.load(Ordering::Acquire)
    }

    /// Whether the writer thread exited with an I/O error.
    pub fn writer_failed(&self) -> bool {
        self.writer_failed.load(Ordering::Acquire)
    }

    fn send_definition_locked(&self, pending: &mut PendingDefs, field: Field) -> bool {
        if self.closed.load(Ordering::Acquire) {
            self.mark_closed(pending, Some(Item::Field(field)));
            return false;
        }
        match self.drain_pending_try(pending) {
            Ok(true) => match self.tx.try_send(Item::Field(field)) {
                Ok(()) => true,
                Err(TrySendError::Full(Item::Field(field))) => self.enqueue_def(pending, field),
                Err(TrySendError::Full(Item::Raw(_))) => unreachable!(),
                Err(TrySendError::Disconnected(item)) => {
                    self.mark_closed(pending, Some(item));
                    false
                }
            },
            Ok(false) => self.enqueue_def(pending, field),
            Err(()) => {
                self.record_drop(&field);
                false
            }
        }
    }

    fn enqueue_def(&self, pending: &mut PendingDefs, field: Field) -> bool {
        if pending.queue.len() >= pending.cap {
            self.record_drop(&field);
            return false;
        }
        pending.queue.push_back(field);
        true
    }

    fn drain_pending_try(&self, pending: &mut PendingDefs) -> Result<bool, ()> {
        // A blocking sender may have popped a definition but not sent it yet.
        // It must acquire pending_defs before starting a new batch, so the
        // caller's queue lock keeps this check valid through its try_send.
        if self.blocking.try_lock().is_err() {
            return Ok(false);
        }
        while let Some(field) = pending.queue.pop_front() {
            match self.tx.try_send(Item::Field(field)) {
                Ok(()) => {}
                Err(TrySendError::Full(Item::Field(field))) => {
                    pending.queue.push_front(field);
                    return Ok(false);
                }
                Err(TrySendError::Full(Item::Raw(_))) => unreachable!(),
                Err(TrySendError::Disconnected(item)) => {
                    self.mark_closed(pending, Some(item));
                    return Err(());
                }
            }
        }
        Ok(true)
    }

    fn drain_pending_blocking(&self) -> bool {
        // Only this sender can remove entries. New live definitions belong
        // after this batch, even when the channel stays full for a long time.
        for _ in 0..self.pending_definitions() {
            let field = self
                .pending_defs
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .queue
                .pop_front();
            let Some(field) = field else {
                return false; // writer failed and cleared the queue
            };
            if !self.send_waiting(field) {
                return false;
            }
        }
        !self.is_closed()
    }

    fn mark_closed(&self, pending: &mut PendingDefs, failed: Option<Item>) {
        self.closed.store(true, Ordering::Release);
        if let Some(Item::Field(field)) = failed {
            self.record_drop(&field);
        }
        while let Some(field) = pending.queue.pop_front() {
            self.record_drop(&field);
        }
    }

    fn record_drop(&self, field: &Field) {
        let side = field.side();
        self.dropped.slot(side).fetch_add(1, Ordering::Relaxed);
        if field.is_definition() {
            self.dropped_defs.slot(side).fetch_add(1, Ordering::Relaxed);
        }
    }
}

/// A `CaptureWriter` on its own thread, fed through a channel of `CHANNEL_CAPACITY` fields.
pub struct WriterThread<W> {
    sender: FieldSender,
    handle: JoinHandle<io::Result<W>>,
}

impl<W: Write + Send + 'static> WriterThread<W> {
    pub fn spawn(out: W) -> io::Result<Self> {
        Self::spawn_with(out, || {})
    }

    /// [`WriterThread::spawn`], running `on_start` on the writer thread first.
    pub fn spawn_with(out: W, on_start: impl FnOnce() + Send + 'static) -> io::Result<Self> {
        let (tx, rx) = mpsc::sync_channel::<Item>(CHANNEL_CAPACITY);
        let dropped = Arc::new(Dropped::default());
        let dropped_defs = Arc::new(Dropped::default());
        let pending_defs = Arc::new(Mutex::new(PendingDefs {
            queue: VecDeque::new(),
            cap: PENDING_DEFINITION_CAPACITY,
        }));
        let closed = Arc::new(AtomicBool::new(false));
        let writer_failed = Arc::new(AtomicBool::new(false));
        let counts = Arc::clone(&dropped);
        let thread_dropped_defs = Arc::clone(&dropped_defs);
        let thread_pending_defs = Arc::clone(&pending_defs);
        let thread_closed = Arc::clone(&closed);
        let thread_writer_failed = Arc::clone(&writer_failed);
        let handle = thread::Builder::new()
            .name(WRITER_THREAD_NAME.into())
            .spawn(move || {
                on_start();
                let result = run(out, rx, &counts, &thread_dropped_defs, &thread_pending_defs);
                if result.is_err() {
                    thread_writer_failed.store(true, Ordering::Release);
                }
                thread_closed.store(true, Ordering::Release);
                if result.is_err() {
                    let mut pending = thread_pending_defs
                        .lock()
                        .unwrap_or_else(|e| e.into_inner());
                    while let Some(field) = pending.queue.pop_front() {
                        let side = field.side();
                        counts.slot(side).fetch_add(1, Ordering::Relaxed);
                        if field.is_definition() {
                            thread_dropped_defs
                                .slot(side)
                                .fetch_add(1, Ordering::Relaxed);
                        }
                    }
                }
                result
            })?;
        Ok(Self {
            sender: FieldSender {
                tx,
                dropped,
                dropped_defs,
                pending_defs,
                blocking: Arc::new(Mutex::new(())),
                closed,
                writer_failed,
            },
            handle,
        })
    }

    pub fn sender(&self) -> FieldSender {
        self.sender.clone()
    }

    /// Writes what is queued and closes the stream; waits until every other `FieldSender` is dropped.
    pub fn finish(self) -> io::Result<W> {
        drop(self.sender);
        self.handle
            .join()
            .map_err(|_| io::Error::other("the capture writer thread panicked"))?
    }
}

fn run<W: Write>(
    out: W,
    rx: Receiver<Item>,
    dropped: &Dropped,
    dropped_defs: &Dropped,
    pending_defs: &Mutex<PendingDefs>,
) -> io::Result<W> {
    let mut writer = CaptureWriter::new(out)?;
    for item in rx {
        let field = match item {
            Item::Raw(fields) => {
                writer.write_raw(&fields)?;
                continue;
            }
            Item::Field(field) => field,
        };
        let field = match field {
            Field::Stop(mut stop) => {
                let count = dropped.slot(stop.side()).load(Ordering::Relaxed);
                stop.overhead
                    .get_or_insert_with(Default::default)
                    .dropped_messages += count;
                Field::Stop(stop)
            }
            field => field,
        };
        writer.write(field)?;
    }
    // Only disconnection proves no clone can accept another definition.
    let mut pending = pending_defs.lock().unwrap_or_else(|e| e.into_inner());
    while let Some(field) = pending.queue.pop_front() {
        if let Err(e) = writer.write(field.clone()) {
            // Count the field that failed too; the caller counts the rest.
            let side = field.side();
            dropped.slot(side).fetch_add(1, Ordering::Relaxed);
            if field.is_definition() {
                dropped_defs.slot(side).fetch_add(1, Ordering::Relaxed);
            }
            return Err(e);
        }
    }
    writer.finish()
}

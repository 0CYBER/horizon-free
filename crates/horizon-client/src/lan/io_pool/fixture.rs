//! Opt in with `horizon-client-lib/wire-fixture` and HORIZON_WIRE_FIXTURE
//! pointing at a new, empty directory. Only offline loopback test sessions.
//! Record at the final serialization point, not at PlayerSender: a queued
//! packet can still be held, ruled out, or split; the I/O thread can also
//! interleave keep-alives and prepared packets.
use horizon_protocol::{buf::Reader, connection::ConnWriter, fixture::Transcript, frame};
use std::{
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
        mpsc::{SyncSender, sync_channel},
    },
    thread::JoinHandle,
};

const MAX_QUEUED: usize = 16 << 20;

pub(super) struct Recorder {
    tx: SyncSender<(u64, Vec<u8>)>,
    pending: Arc<AtomicUsize>,
    worker: JoinHandle<horizon_protocol::Result<Transcript>>,
    pub tick: u64,
    pub eof: bool,
    dropped: u64,
}

impl Recorder {
    pub fn start(
        io: &super::Io,
        writer: &ConnWriter,
        session: &dyn super::Session,
    ) -> Option<Self> {
        let dir = PathBuf::from(std::env::var_os("HORIZON_WIRE_FIXTURE")?);
        let super::Io::Tcp(socket) = io else {
            return None;
        };
        if !socket.peer_addr().ok()?.ip().is_loopback()
            || writer.encrypted()
            || writer.serves_older_client()
        {
            return None;
        }
        Some(Self::open(
            dir,
            session.fixture_ordinal()?,
            writer.threshold,
        ))
    }

    pub(super) fn open(dir: PathBuf, conn: u64, threshold: Option<usize>) -> Self {
        let (tx, rx) = sync_channel::<(u64, Vec<u8>)>(512);
        let pending = Arc::new(AtomicUsize::new(0));
        let queued = pending.clone();
        let worker = std::thread::Builder::new()
            .name("wire-fixture".into())
            .spawn(move || {
                let mut log = Transcript::create(&dir.join(format!("{conn}.jsonl")), conn)?;
                let mut inflater = frame::Inflater::default();
                for (tick, bytes) in rx {
                    let mut rest = bytes.as_slice();
                    while !rest.is_empty() {
                        // Each message consists of whole frames made by this same writer.
                        let (prefix, len) = frame::header(rest)?.expect("framed length");
                        let (contents, tail) = rest[prefix..].split_at(len);
                        rest = tail;
                        let inflated;
                        let body = match frame::body(contents, threshold, &mut inflater)? {
                            frame::Body::Plain(start) => &contents[start..],
                            frame::Body::Inflated(data) => {
                                inflated = data;
                                &inflated
                            }
                        };
                        let mut reader = Reader::new(body);
                        let id = reader.varint()?;
                        log.record(tick, id, &body[reader.position()..])?;
                    }
                    queued.fetch_sub(bytes.len(), Ordering::Relaxed);
                }
                Ok(log)
            })
            .expect("start fixture writer");
        Self {
            tx,
            pending,
            worker,
            tick: 0,
            eof: false,
            dropped: 0,
        }
    }

    pub fn frames(&mut self, frames: &[u8]) {
        if frames.is_empty() {
            return;
        }
        let before = self.pending.fetch_add(frames.len(), Ordering::Relaxed);
        if before + frames.len() > MAX_QUEUED
            || self.tx.try_send((self.tick, frames.to_vec())).is_err()
        {
            self.pending.fetch_sub(frames.len(), Ordering::Relaxed);
            self.dropped += 1;
        }
    }

    pub fn stop(self, complete: bool) {
        drop(self.tx);
        // A fixture shutdown waits for durable output, never a game tick.
        match self.worker.join() {
            Ok(Ok(log)) if complete => {
                if let Err(e) = log.finish(self.tick, self.dropped) {
                    log::error!("wire fixture seal: {e}");
                }
            }
            Ok(Ok(_)) => log::error!("incomplete wire fixture"),
            Ok(Err(e)) => log::error!("wire fixture: {e}"),
            Err(_) => log::error!("wire fixture writer panicked"),
        }
    }
}

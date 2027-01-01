//! Shared pre-compressed frame cache and packet framing helpers.
use super::*;

/// Packet bodies at least this large are compressed once for every
/// connection: chunk columns, mostly, which every player near them receives.
pub(super) const SHARED_FRAME_MIN: usize = 8 << 10;
/// The compressed frames kept, in bytes; the oldest go first.
pub(super) const SHARED_FRAME_BYTES: usize = 32 << 20;

/// Compressed frame contents by the body they were made from: its length,
/// one 128-bit hash of it keyed by a random secret, and the threshold.
pub(super) struct SharedFrames {
    /// XXH3's secret, random for each run, so that no body can be made to
    /// share its hash with another.
    pub(super) secret: Box<[u8]>,
    pub(super) frames: Mutex<FrameCache>,
    /// [`SHARED_FRAME_BYTES`].
    pub(super) limit: usize,
    /// Whether the frames are kept by `chunk_cache`'s policy (age, and a budget shared with the
    /// chunk encoders') rather than by `limit` alone.
    pub(super) adaptive: bool,
    /// Keep no frame past the moment it is made (`noframes`, a diagnostic).
    pub(super) keep_none: bool,
}
pub(super) type FrameKey = (usize, u128, usize);
/// A frame's contents, made once: whoever asks while another thread
/// compresses the same body waits for it rather than compressing it again.
pub(super) type Frame = Arc<std::sync::OnceLock<Result<Arc<[u8]>, String>>>;
/// A frame, with what `chunk_cache` counts of it.
pub(super) struct FrameEntry {
    pub(super) frame: Frame,
    /// `now_ms` when it was asked for first, and when it was finished.
    pub(super) asked: u32,
    pub(super) made: u32,
    pub(super) hits: u32,
    /// What compressing it took (µs), and its bytes once made (counted in `bytes`).
    pub(super) cost_us: u32,
    pub(super) bytes: usize,
}
#[derive(Default)]
pub(super) struct FrameCache {
    pub(super) frames: crate::fast_hash::FxHashMap<FrameKey, FrameEntry>,
    pub(super) order: std::collections::VecDeque<FrameKey>,
    /// The bytes of the frames made and still here.
    pub(super) bytes: usize,
}
impl FrameCache {
    /// Drop the oldest frame for `why`.
    pub(super) fn pop(&mut self, why: chunk_cache::Why) -> bool {
        let Some(old) = self.order.pop_front() else {
            return false;
        };
        if let Some(entry) = self.frames.remove(&old) {
            self.bytes -= entry.bytes;
            if entry.bytes > 0 {
                chunk_cache::stats()
                    .frames
                    .dropped(why, entry.bytes, entry.hits);
            }
        }
        true
    }
}
impl SharedFrames {
    pub(super) fn get() -> &'static Self {
        static FRAMES: std::sync::OnceLock<SharedFrames> = std::sync::OnceLock::new();
        FRAMES.get_or_init(|| {
            let policy = chunk_cache::Policy::get();
            let mut frames = Self::new(SHARED_FRAME_BYTES);
            frames.adaptive = !policy.legacy;
            frames.keep_none = !policy.frames;
            frames
        })
    }
    pub(super) fn new(limit: usize) -> Self {
        use std::hash::{BuildHasher, Hasher};
        // 192 bytes, as XXH3's default secret.
        let secret = (0..24)
            .flat_map(|i: usize| {
                let mut h = std::hash::RandomState::new().build_hasher();
                h.write_usize(i);
                h.finish().to_le_bytes()
            })
            .collect();
        Self {
            secret,
            frames: Mutex::default(),
            limit,
            adaptive: false,
            keep_none: false,
        }
    }
    pub(super) fn cache(&self) -> std::sync::MutexGuard<'_, FrameCache> {
        self.frames.lock().unwrap_or_else(PoisonError::into_inner)
    }
    /// The frames kept and the bytes of their contents.
    pub(super) fn census(&self) -> (usize, usize) {
        let cache = self.cache();
        (cache.frames.len(), cache.bytes)
    }
    /// Drop the frames nobody has asked for in as long as the policy lets them stay (longer
    /// while players' views overlap, a moment when they do not), and the oldest while the
    /// caches hold more than their shared budget.
    pub(super) fn evict(&self, cache: &mut FrameCache) {
        if !self.adaptive {
            while cache.bytes > self.limit && cache.pop(chunk_cache::Why::Budget) {}
            // `noframes`, a diagnostic: none kept for later, whatever else the policy is.
            if self.keep_none {
                while cache.pop(chunk_cache::Why::Old) {}
            }
            return;
        }
        let policy = chunk_cache::Policy::get();
        let ttl = match (policy.frames, chunk_cache::retaining()) {
            (false, _) => 0,
            (true, true) => policy.frame_ttl_ms,
            (true, false) => policy.frame_idle_ttl_ms,
        };
        let now = chunk_cache::now_ms();
        while let Some(front) = cache.order.front() {
            let old = cache
                .frames
                .get(front)
                .is_some_and(|e| e.bytes > 0 && now.wrapping_sub(e.made.max(e.asked)) > ttl);
            if !old || !cache.pop(chunk_cache::Why::Old) {
                break;
            }
        }
        while cache.bytes > 0
            && chunk_cache::retained_bytes() > chunk_cache::budget()
            && cache.pop(chunk_cache::Why::Budget)
        {}
    }
    /// Whether a writer looks this body up instead of compressing it privately.
    fn uses_cache(&self, shared: bool) -> bool {
        shared || !self.adaptive
    }

    /// Warm only an entry the packet writer can subsequently reuse.
    fn warm(&self, body: &[u8], threshold: usize, shared: bool) {
        if self.uses_cache(shared) {
            let _ = self.contents(body, threshold, shared);
        }
    }

    /// `frame::contents(body, Some(threshold))`, compressed only when no
    /// connection has sent the same body lately or compresses it now.
    pub(super) fn contents(
        &self,
        body: &[u8],
        threshold: usize,
        shared: bool,
    ) -> horizon_protocol::Result<Arc<[u8]>> {
        let stats = chunk_cache::stats();
        if !self.uses_cache(shared) {
            // Sent to one connection: nobody else will ask for it.
            let start = Instant::now();
            let contents = horizon_protocol::frame::contents(body, Some(threshold))?;
            stats.compressions.fetch_add(1, Ordering::Relaxed);
            stats
                .compress_in
                .fetch_add(body.len() as u64, Ordering::Relaxed);
            stats
                .compress_out
                .fetch_add(contents.len() as u64, Ordering::Relaxed);
            stats
                .compress_ns
                .fetch_add(start.elapsed().as_nanos() as u64, Ordering::Relaxed);
            return Ok(contents.into());
        }
        let hash = xxhash_rust::xxh3::xxh3_128_with_secret(body, &self.secret);
        let key = (body.len(), hash, threshold);
        let (frame, made_here) = {
            let mut cache = self.cache();
            stats.frames.lookups.fetch_add(1, Ordering::Relaxed);
            let now = chunk_cache::now_ms();
            match cache.frames.get_mut(&key) {
                Some(entry) => {
                    let frame = entry.frame.clone();
                    match frame.get() {
                        Some(Ok(contents)) => {
                            stats.frames.hit(
                                contents.len(),
                                now.wrapping_sub(entry.made),
                                u64::from(entry.cost_us) * 1000,
                            );
                            entry.hits += 1;
                            // A read keeps it for another while.
                            entry.asked = now;
                        }
                        _ => {
                            // Another thread is compressing it right now.
                            stats.frame_waits.fetch_add(1, Ordering::Relaxed);
                            stats
                                .frames
                                .hit(0, 0, u64::from(entry.cost_us.max(1)) * 1000);
                            entry.hits += 1;
                        }
                    }
                    (frame, false)
                }
                None => {
                    let frame = Frame::default();
                    cache.frames.insert(
                        key,
                        FrameEntry {
                            frame: frame.clone(),
                            asked: now,
                            made: now,
                            hits: 0,
                            cost_us: 0,
                            bytes: 0,
                        },
                    );
                    cache.order.push_back(key);
                    (frame, true)
                }
            }
        };
        let start = Instant::now();
        let contents = frame
            .get_or_init(|| {
                horizon_protocol::frame::contents(body, Some(threshold))
                    .map(Arc::from)
                    .map_err(|e| e.to_string())
            })
            .clone()
            .map_err(horizon_protocol::Error::new)?;
        if made_here {
            let took = start.elapsed();
            stats.compressions.fetch_add(1, Ordering::Relaxed);
            stats
                .compress_in
                .fetch_add(body.len() as u64, Ordering::Relaxed);
            stats
                .compress_out
                .fetch_add(contents.len() as u64, Ordering::Relaxed);
            stats
                .compress_ns
                .fetch_add(took.as_nanos() as u64, Ordering::Relaxed);
            let mut cache = self.cache();
            // Unless pushed out while it was being made.
            if let Some(entry) = cache.frames.get_mut(&key)
                && Arc::ptr_eq(&entry.frame, &frame)
            {
                entry.bytes = contents.len();
                entry.made = chunk_cache::now_ms();
                entry.asked = entry.made;
                entry.cost_us = took.as_micros().min(u128::from(u32::MAX)) as u32;
                stats.frames.stored(contents.len(), took.as_nanos() as u64);
                cache.bytes += contents.len();
            }
            self.evict(&mut cache);
        }
        Ok(contents)
    }
}

/// The compression threshold of the last remote (compressed) connection, or -1 when none
/// has logged in: what [`precompress`] compresses for.
pub(super) static REMOTE_THRESHOLD: AtomicI32 = AtomicI32::new(-1);

/// Warm a frame on the calling (worker) thread when a compressed remote connection has
/// logged in and its writer will use the shared frame cache.
pub(in crate::lan) fn precompress(body: &[u8], shared: bool) {
    let Ok(t) = usize::try_from(REMOTE_THRESHOLD.load(Ordering::Relaxed)) else {
        return;
    };
    if body.len() >= t.max(SHARED_FRAME_MIN) {
        SharedFrames::get().warm(body, t, shared);
    }
}

/// The compressed frames shared by every connection: how many and their bytes.
pub fn shared_frame_census() -> (usize, usize) {
    SharedFrames::get().census()
}

/// Drop the compressed frames kept for other connections, with their table's
/// memory: nobody is on to send them to. A frame being made is still handed to
/// whoever waits for it.
pub fn forget_shared_frames() {
    let mut cache = SharedFrames::get().cache();
    while cache.pop(chunk_cache::Why::Other) {}
    *cache = FrameCache::default();
}

/// Drop the compressed frames nobody has asked for lately (`SharedFrames::evict`), which only
/// a new frame does on its own.
pub fn sweep_shared_frames() {
    let frames = SharedFrames::get();
    let mut cache = frames.cache();
    frames.evict(&mut cache);
}

/// Frame one packet body into `out`: a large one compressed through
/// [`SharedFrames`], so a chunk column sent to fifty players is compressed
/// once, not fifty times. The bytes on the wire are the same.
///
/// `shared`: the body goes to several connections (a `Body::Shared`), so its frame is worth
/// keeping for them; one for a single connection is compressed on its own, nothing hashed or kept.
pub(in crate::lan) fn frame_body(
    writer: &mut ConnWriter,
    body: &[u8],
    out: &mut Vec<u8>,
    shared: bool,
) -> horizon_protocol::Result<()> {
    // Renumbered first for a client of an older release; one with no such packet gets nothing, and what a packet
    // brought with it (a boat's wood, an experience orb's value) follows it.
    // A client of this release no mod rewrites for takes the body as it is: no allocation per packet.
    if writer.for_client_is_plain() {
        return frame_one(writer, body, out, shared);
    }
    for body in writer.for_client(body)? {
        frame_one(writer, &body, out, shared)?;
    }
    Ok(())
}

/// One packet body, already in the client's numbering, framed into `out`.
pub(super) fn frame_one(
    writer: &mut ConnWriter,
    body: &[u8],
    out: &mut Vec<u8>,
    shared: bool,
) -> horizon_protocol::Result<()> {
    match writer.framing() {
        horizon_protocol::connection::Framing::Network(Some(t))
            if body.len() >= t.max(SHARED_FRAME_MIN) =>
        {
            writer.frame_into(&SharedFrames::get().contents(body, t, shared)?, out);
        }
        // At `MAX_FRAME` or over, `contents` refuses it before anything is written (a threshold
        // above 2 MiB).
        horizon_protocol::connection::Framing::Network(Some(t))
            if body.len() < t && body.len() < horizon_protocol::frame::MAX_FRAME =>
        {
            writer.frame_small_into(body, out);
        }
        _ => writer.frame_into(&writer.contents(body)?, out),
    }
    Ok(())
}

/// [`frame_body`] for a run of bodies: a small one is framed without touching the connection's
/// counters, its count and bytes added to `tally`, for the caller to give to
/// `ConnWriter::count_frames` once (two atomic adds for each packet, 32 000 packets a tick).
pub(in crate::lan) fn frame_body_tallied(
    writer: &mut ConnWriter,
    body: &[u8],
    out: &mut Vec<u8>,
    tally: &mut (i64, i64),
    shared: bool,
) -> horizon_protocol::Result<()> {
    if let horizon_protocol::connection::Framing::Network(Some(t)) = writer.framing()
        && body.len() < t
        && body.len() < horizon_protocol::frame::MAX_FRAME
        && writer.for_client_is_plain()
    {
        tally.1 += writer.frame_small_uncounted(body, out);
        tally.0 += 1;
        return Ok(());
    }
    frame_body(writer, body, out, shared)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn warmup_respects_owned_shared_and_legacy_frame_admission() {
        let body = vec![42; SHARED_FRAME_MIN + 1];
        let expected = horizon_protocol::frame::contents(&body, Some(256)).unwrap();
        let mut adaptive = SharedFrames::new(usize::MAX);
        adaptive.adaptive = true;
        adaptive.warm(&body, 256, false);
        assert_eq!(adaptive.census(), (0, 0));
        let owned = adaptive.contents(&body, 256, false).unwrap();
        assert_eq!(&*owned, &*expected);
        assert_eq!(adaptive.census(), (0, 0));

        adaptive.warm(&body, 256, true);
        assert_eq!(adaptive.census(), (1, expected.len()));
        let shared = adaptive.contents(&body, 256, true).unwrap();
        assert_eq!(&*shared, &*expected);
        assert_eq!(adaptive.census(), (1, expected.len()));
        assert!(Arc::ptr_eq(
            &shared,
            &adaptive.contents(&body, 256, true).unwrap()
        ));

        let legacy = SharedFrames::new(usize::MAX);
        legacy.warm(&body, 256, false);
        assert_eq!(legacy.census(), (1, expected.len()));
        let owned = legacy.contents(&body, 256, false).unwrap();
        assert_eq!(&*owned, &*expected);
        assert!(Arc::ptr_eq(
            &owned,
            &legacy.contents(&body, 256, false).unwrap()
        ));
    }
}

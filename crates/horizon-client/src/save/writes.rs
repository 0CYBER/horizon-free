//! The writer thread: what a folder queues to be written, and waiting for it to be on disk.
use super::*;

mod saved_portals;

/// A batch and the claims and completion signal that must travel with it.
pub(super) struct Submission {
    pub(super) batch: WriteBatch,
    // Empty or one per terrain snapshot in `batch`, in the same order.
    pub(super) poi: Vec<Record>,
    pub(super) reply: Option<mpsc::Sender<Vec<String>>>,
    /// Edits of entity records, written with nothing else.
    pub(super) together: Option<super::together::Running>,
    pub(super) receipt: Option<Receipt>,
}

/// Last out of a submission, even when the channel drops queued work.
pub(super) struct Receipt {
    outstanding: Arc<Outstanding>,
    jobs: usize,
    chunks: usize,
    complete: bool,
}
impl Drop for Receipt {
    fn drop(&mut self) {
        if self.jobs == 0 {
            return;
        }
        let out = &self.outstanding;
        let mut count = out.count.lock().unwrap_or_else(|e| e.into_inner());
        if !self.complete {
            *out.error.lock().unwrap_or_else(|e| e.into_inner()) =
                Some("the region writer stopped".into());
        }
        out.chunks.fetch_sub(self.chunks, Ordering::Release);
        *count -= self.jobs;
        out.finished.fetch_add(self.jobs as u64, Ordering::Relaxed);
        out.done.notify_all();
    }
}

/// Returned when a fenced region save is rejected because the region was abandoned before its
/// writes were registered.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WriteFenced;

impl std::fmt::Display for WriteFenced {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("region write fenced: region was abandoned")
    }
}

impl std::error::Error for WriteFenced {}
/// The background thread that encodes chunks and writes them into the region files, in
/// submission order.
pub(super) struct Writer {
    pub(super) send: mpsc::Sender<Submission>,
    pub(super) thread: std::thread::JoinHandle<()>,
}

struct Rejection {
    sequence: u64,
    error: String,
}

/// Writes still queued or running, with a condition to wait for none.
pub(super) struct Outstanding {
    count: Mutex<usize>,
    /// Jobs finished so far. It changes with the count locked.
    finished: AtomicU64,
    chunks: AtomicUsize,
    pub(super) error: Mutex<Option<String>>,
    /// Per-record errors belong to the snapshot still in `pending`, not
    /// to the writer. A successful replacement clears only its own error.
    rejected: Mutex<HashMap<(Folder, i32, i32), Rejection>>,
    done: Condvar,
    #[cfg(test)]
    pub(super) before_flush_wait: OnceLock<mpsc::Sender<()>>,
    /// What the folder's writes make stale: the portal blocks a search read from saved chunks.
    portals: saved_portals::SavedPortals,
    /// And far terrain made from saved chunks (`far_lod`).
    pub(super) far: super::far_changes::FarChanges,
    /// Far summaries of the chunks far terrain read (`far_summaries`).
    pub(super) summaries: OnceLock<Arc<super::far_summaries::FarSummaries>>,
    /// Whether the drain of the writes queued so far already had its final
    /// save-palette-stats line, so polling [`SaveDir::writes_finished`] at no
    /// outstanding writes prints it once, not on every poll. Starts set:
    /// nothing is queued, so there is no save to report yet.
    final_reported: std::sync::atomic::AtomicBool,
}

impl Default for Outstanding {
    fn default() -> Self {
        Self {
            count: Mutex::new(0),
            finished: AtomicU64::new(0),
            chunks: AtomicUsize::new(0),
            error: Mutex::new(None),
            rejected: Mutex::default(),
            done: Condvar::new(),
            #[cfg(test)]
            before_flush_wait: OnceLock::new(),
            portals: saved_portals::SavedPortals::default(),
            far: Default::default(),
            summaries: OnceLock::new(),
            final_reported: std::sync::atomic::AtomicBool::new(true),
        }
    }
}

#[derive(Clone, Copy)]
pub(super) enum Wait<'a> {
    Async,
    All,
    Columns(&'a [(i32, i32)]),
}

impl From<bool> for Wait<'_> {
    fn from(wait: bool) -> Self {
        if wait { Self::All } else { Self::Async }
    }
}

impl Outstanding {
    /// The source still holds a fallback. A whole snapshot queued during
    /// the move still wins, but inherits the same recovery data.
    pub(super) fn defer_transfer(
        &self,
        queue: &PendingWrites,
        (x, z): (i32, i32),
        sequence: u64,
        record: &Record,
        error: &str,
    ) {
        let key = (Folder::Entities, x, z);
        let mut pending = queue.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((at, newer)) = pending.get_mut(&key)
            && *at > sequence
        {
            if let Record::Limbo(_, old, _) = record {
                *newer = newer.clone().inherit_originals(old);
            }
        } else {
            pending.insert(key, (sequence, record.clone()));
        }
        let mut rejected = self.rejected.lock().unwrap_or_else(|e| e.into_inner());
        rejected.insert(
            key,
            Rejection {
                sequence,
                error: error.to_owned(),
            },
        );
    }

    /// Whole snapshots that can still hold the destination of a refused transfer.
    pub(super) fn pending_destinations(&self, queue: &PendingWrites) -> Vec<((i32, i32), Record)> {
        let pending = queue.lock().unwrap_or_else(|e| e.into_inner());
        let rejected = self.rejected.lock().unwrap_or_else(|e| e.into_inner());
        if !rejected.keys().any(|key| key.0 == Folder::Entities) {
            return Vec::new();
        }
        // Registering a whole destination replaces its failed edit before
        // the writer has tried that snapshot, so it need not be rejected yet.
        pending
            .iter()
            .filter(|(key, _)| key.0 == Folder::Entities)
            .map(|(key, (_, record))| ((key.1, key.2), record.clone()))
            .collect()
    }

    /// The entity records whose write failed and that nothing replaced.
    pub(super) fn refused_entities(&self) -> Vec<(i32, i32)> {
        let rejected = self.rejected.lock().unwrap_or_else(|e| e.into_inner());
        (rejected.keys())
            .filter(|key| key.0 == Folder::Entities)
            .map(|key| (key.1, key.2))
            .collect()
    }

    /// What is newer than the record of `key` with number `sequence` is on the disk: that one need not get there.
    pub(super) fn settled(&self, queue: &PendingWrites, key: (Folder, i32, i32), sequence: u64) {
        let mut pending = queue.lock().unwrap_or_else(|e| e.into_inner());
        if pending.get(&key).is_some_and(|p| p.0 == sequence) {
            pending.remove(&key);
            (self.rejected.lock().unwrap_or_else(|e| e.into_inner())).remove(&key);
        }
    }
}

impl SaveDir {
    /// Queue `records` for the writer thread; with `wait`, return once
    /// they and every earlier write are on disk.
    pub(super) fn write_records(
        &self,
        folder: &str,
        records: Vec<((i32, i32), Option<NamedTag>)>,
        wait: bool,
    ) -> Result<()> {
        self.write_records_fenced(folder, records, wait, None)
    }
    pub(super) fn write_records_fenced<'a>(
        &self,
        folder: &str,
        records: Vec<((i32, i32), Option<NamedTag>)>,
        wait: impl Into<Wait<'a>>,
        fence: Option<&std::sync::atomic::AtomicBool>,
    ) -> Result<()> {
        let records = records
            .into_iter()
            .map(|(k, t)| (k, t.map_or(Record::Delete, |t| Record::Tag(Arc::new(t)))))
            .collect();
        self.queue_fenced(Folder::of(folder), records, wait, fence)
    }
    pub(super) fn queue(
        &self,
        folder: Folder,
        records: Vec<((i32, i32), Record)>,
        wait: bool,
    ) -> Result<()> {
        self.queue_fenced(folder, records, wait, None)
    }
    pub(super) fn queue_fenced<'a>(
        &self,
        folder: Folder,
        records: Vec<((i32, i32), Record)>,
        wait: impl Into<Wait<'a>>,
        fence: Option<&std::sync::atomic::AtomicBool>,
    ) -> Result<()> {
        let records = records
            .into_iter()
            .map(|(key, record)| (key, record, None))
            .collect();
        self.queue_fenced_with_poi_and_callbacks(folder, records, Vec::new(), wait, fence)
    }
    pub(super) fn queue_with_poi(
        &self,
        folder: Folder,
        records: Vec<((i32, i32), Record)>,
        poi: Vec<Record>,
        wait: bool,
    ) -> Result<()> {
        let records = records
            .into_iter()
            .map(|(key, record)| (key, record, None))
            .collect();
        self.queue_fenced_with_poi_and_callbacks(folder, records, poi, wait, None)
    }
    pub(super) fn queue_fenced_with_poi_and_callbacks<'a>(
        &self,
        folder: Folder,
        records: Vec<((i32, i32), Record, Option<PersistCallback>)>,
        poi: Vec<Record>,
        wait: impl Into<Wait<'a>>,
        fence: Option<&std::sync::atomic::AtomicBool>,
    ) -> Result<()> {
        self.check_storage()?;
        if fence.is_some_and(|abandoned| abandoned.load(Ordering::Acquire)) {
            return Err(WriteFenced.into());
        }
        let (mut records, mut poi) = (records, poi);
        if folder == Folder::Region {
            self.hold_back_unread(&mut records, &mut poi);
        }
        let wait = wait.into();
        let barrier = || match wait {
            Wait::Async => Ok(()),
            Wait::All => self.flush(),
            Wait::Columns(keys) => self.flush_columns(keys),
        };
        if records.is_empty() {
            return barrier();
        }
        let turn = (folder == Folder::Entities).then(|| {
            #[cfg(test)]
            if self.together.try_lock().is_err() {
                together::faults::refused(&self.root, "waiting for entity submission", (0, 0));
            }
            self.together.lock().unwrap_or_else(|e| e.into_inner())
        });
        let mut batch = self.register_fenced_with_poi_and_callbacks(folder, records, poi, fence)?;
        if matches!(wait, Wait::Async) {
            return self.submit(batch);
        }
        // The current rejection map may already describe a later submission
        // by the time the caller wakes. Keep this submission's own result.
        let (reply, result) = mpsc::channel();
        batch.reply = Some(reply);
        self.submit(batch)?;
        drop(turn);
        if fence.is_some_and(|abandoned| abandoned.load(Ordering::Acquire)) {
            return Err(WriteFenced.into());
        }
        barrier()?;
        let errors = result.recv().map_err(|_| "the region writer stopped")?;
        if errors.is_empty() {
            Ok(())
        } else {
            Err(errors.join("; ").into())
        }
    }
    /// Takes out the stand-ins ([`Chunk::stand_in`]) that would go over a record that did not
    /// read, with their POI.
    fn hold_back_unread(
        &self,
        records: &mut Vec<((i32, i32), Record, Option<PersistCallback>)>,
        poi: &mut Vec<Record>,
    ) {
        let mut snapshots = std::mem::take(poi).into_iter();
        let mut kept = Vec::new();
        records.retain(|((x, z), record, _)| {
            let snapshot = snapshots.next();
            // It tells for itself: a chunk that was there before a failed read is the player's
            // own, and a stand-in stays one when a later read gets the record.
            let keep = match record {
                Record::Chunk(chunk, ..) => !chunk.stand_in,
                Record::Proto(proto, _) => !proto.column.stand_in,
                _ => true,
            };
            if keep {
                poi.extend(snapshot);
            } else {
                kept.push((*x, *z));
            }
            keep
        });
        for (x, z) in kept {
            self.report_held_back(x, z);
        }
    }
    pub(super) fn report_held_back(&self, x: i32, z: i32) {
        let why = "its saved record did not read and is kept";
        crate::chunk_io::report_save_failure(&self.root, x, z, &why);
    }
    #[cfg(test)]
    pub(super) fn register(
        &self,
        folder: Folder,
        records: Vec<((i32, i32), Record)>,
        poi: Vec<Record>,
    ) -> Result<Submission> {
        let records = records
            .into_iter()
            .map(|(key, record)| (key, record, None))
            .collect();
        self.register_fenced_with_poi_and_callbacks(folder, records, poi, None)
    }
    pub(super) fn register_fenced_with_poi_and_callbacks(
        &self,
        folder: Folder,
        records: Vec<((i32, i32), Record, Option<PersistCallback>)>,
        poi: Vec<Record>,
        fence: Option<&std::sync::atomic::AtomicBool>,
    ) -> Result<Submission> {
        let mut batch = Vec::with_capacity(records.len());
        {
            let mut pending = self.pending.lock().map_err(|_| "pending writes poisoned")?;
            if fence.is_some_and(|abandoned| abandoned.load(Ordering::Acquire)) {
                return Err(WriteFenced.into());
            }
            // Registering the snapshot and updating its status must be atomic.
            // A neighbouring streamer can still hold a proto from before this
            // column finished, even after the writer removed the pending entry.
            let mut finished = (folder == Folder::Region)
                .then(|| self.finished_columns.lock())
                .transpose()
                .map_err(|_| "finished columns poisoned")?;
            if folder == Folder::Entities {
                let mut edits = (self.entity_edits.lock()).unwrap_or_else(|e| e.into_inner());
                records.iter().for_each(|(key, ..)| edits.replaced(key));
            }
            let mut entity_records = (folder == Folder::Entities).then(|| {
                self.entity_records
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
            });
            for (key, mut record, on_persisted) in records {
                // A second stop can have read the pending snapshot, which lacks the
                // entity still owed to another file. Keep its original until settled.
                if folder == Folder::Entities
                    && let Some((_, Record::Limbo(_, prior, _))) =
                        pending.get(&(folder, key.0, key.1))
                {
                    record = record.inherit_originals(prior);
                }
                if let Some(records) = entity_records.as_mut()
                    && !record.deletes()
                {
                    records.insert(key);
                }
                if let Some(columns) = finished.as_mut() {
                    let (x, z) = key;
                    let region = (x >> 5, z >> 5);
                    let index = ((z & 31) * 32 + (x & 31)) as usize;
                    let mask = 1_u64 << (index % 64);
                    let word = index / 64;
                    match &record {
                        Record::Proto(..) => {
                            if columns
                                .get(&region)
                                .is_some_and(|bits| bits[word] & mask != 0)
                            {
                                continue;
                            }
                        }
                        Record::Delete => {
                            if let Some(bits) = columns.get_mut(&region) {
                                bits[word] &= !mask;
                            }
                        }
                        Record::Tag(root)
                            if text(root.tag.get("Status"))
                                .is_some_and(|s| s != "minecraft:full" && s != "full") => {}
                        Record::Chunk(..) | Record::Tag(_) => {
                            columns.entry(region).or_default()[word] |= mask;
                        }
                        Record::Poi(..) | Record::Entities(..) | Record::Limbo(..) => {
                            unreachable!()
                        }
                    }
                }
                let seq = self.sequence.fetch_add(1, Ordering::Relaxed);
                pending.insert((folder, key.0, key.1), (seq, record.clone()));
                if folder == Folder::Region {
                    self.old_chunks.lock().unwrap().forget(key);
                }
                if let Some(snapshot) = poi.get(batch.len()) {
                    pending.insert((Folder::Poi, key.0, key.1), (seq, snapshot.clone()));
                }
                batch.push((key, record, seq, on_persisted));
            }
        }
        // After the pending writes: a search reads the new chunks from here on.
        self.outstanding
            .portals
            .written(folder, batch.iter().map(|(key, _, _, _)| *key));
        if folder == Folder::Region {
            self.far_saved(batch.iter().map(|(key, _, _, _)| *key));
        }
        Ok(Submission {
            batch: (folder, batch),
            poi,
            reply: None,
            together: None,
            receipt: None,
        })
    }
    pub(super) fn submit(&self, mut submission: Submission) -> Result<()> {
        // The increment and clearing the reported mark under the one lock, before
        // the batch is sent (so the writer cannot drain it first): this drain
        // still owes its final stats line, and no poll can mistake the gap
        // between the two for an already-reported drain.
        let mut count = self
            .outstanding
            .count
            .lock()
            .map_err(|_| "writer poisoned")?;
        *count += 1;
        self.outstanding
            .final_reported
            .store(false, Ordering::Relaxed);
        drop(count);
        let (kind, batch) = &submission.batch;
        let chunks = if *kind == Folder::Region {
            batch.len()
        } else {
            0
        };
        self.outstanding.chunks.fetch_add(chunks, Ordering::Release);
        submission.receipt = Some(Receipt {
            outstanding: self.outstanding.clone(),
            jobs: 1,
            chunks,
            complete: false,
        });
        let mut writer = self.writer.lock().map_err(|_| "writer poisoned")?;
        let writer = writer.get_or_insert_with(|| self.start_writer());
        if writer.send.send(submission).is_err() {
            return Err("the region writer stopped".into());
        }
        Ok(())
    }
    fn start_writer(&self) -> Writer {
        let (send, receive) = mpsc::channel::<Submission>();
        let root = self.root.clone();
        let (regions, entity_regions, poi_regions) = (
            self.regions.clone(),
            self.entity_regions.clone(),
            self.poi_regions.clone(),
        );
        let pending = self.pending.clone();
        let entity_records = self.entity_records.clone();
        let entity_edits = self.entity_edits.clone();
        let outstanding = self.outstanding.clone();
        let backend = self.backend.clone();
        let damaged_entities = self.damaged_entities.clone();
        // Encoding a record can enter a wasm mod, which needs the guest stack.
        let thread = horizon_guest_stack::spawn("horizon-region-writer".into(), move || {
            let mut buffer: std::collections::VecDeque<Submission> =
                std::collections::VecDeque::new();
            const MAX_BATCH_CHUNKS: usize = 64;
            loop {
                // A writer can sleep for the rest of a server's empty spell. Collect
                // its heap when asked, after dropping the last batch and its locks.
                horizon_threads::release_if_asked();
                let Submission {
                    batch: (kind, mut batch),
                    mut poi,
                    reply,
                    mut together,
                    receipt,
                } = if let Some(next) = buffer.pop_front() {
                    next
                } else {
                    match receive.recv_timeout(horizon_threads::RELEASE_POLL) {
                        Ok(next) => next,
                        Err(mpsc::RecvTimeoutError::Timeout) => continue,
                        Err(mpsc::RecvTimeoutError::Disconnected) => break,
                    }
                };
                let around = super::together::Target {
                    root: &root,
                    cache: &entity_regions,
                    records: &entity_records,
                    edits: &entity_edits,
                    damaged: &damaged_entities,
                    queue: &pending,
                    outstanding: &outstanding,
                };
                let mut receipt = receipt.expect("submitted batch");
                while reply.is_none()
                    && together.is_none()
                    && batch.len() < MAX_BATCH_CHUNKS
                    && let Ok(next) = receive.try_recv()
                {
                    if next.batch.0 == kind
                        && next.reply.is_none()
                        && next.together.is_none()
                        && next.poi.is_empty() == poi.is_empty()
                    {
                        batch.extend(next.batch.1);
                        poi.extend(next.poi);
                        let mut merged = next.receipt.expect("submitted batch");
                        receipt.jobs += std::mem::take(&mut merged.jobs);
                        receipt.chunks += merged.chunks;
                    } else {
                        buffer.push_back(next);
                        break;
                    }
                }
                let cache = match kind {
                    Folder::Region => &regions,
                    Folder::Entities => &entity_regions,
                    Folder::Poi => &poi_regions,
                };
                let folder = kind.name();
                let mut failures = WriteFailures::default();
                let mut poi_failures = WriteFailures::default();
                let mut errors = Vec::new();
                // Encoding can enter a mod, and a panic there must not end the thread: the batches
                // behind this one, and every `flush`, would wait for it forever. The batch fails.
                // Only this writer can change the stored terrain. Keep the
                // selected POI alongside it even if a newer snapshot is
                // registered during the write and that newer encoding fails.
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    if let Some(together) = &mut together {
                        together.losses(&around)?;
                    }
                    let mut resolved = Vec::new();
                    let mut records = Vec::with_capacity(batch.len());
                    let mut claims = Vec::with_capacity(poi.len());
                    let mut current_seqs = std::collections::HashSet::with_capacity(batch.len());
                    {
                        let pending = pending
                            .lock()
                            .map_err(|_| "pending writes poisoned".to_owned())?;
                        for (index, (key, record, seq, _)) in batch.iter_mut().enumerate() {
                            let (key, seq) = (*key, *seq);
                            // Producers can submit out of registration order. A missing entry
                            // means a newer write already finished, including a deletion.
                            let Some((_, current)) =
                                pending.get(&(kind, key.0, key.1)).filter(|p| p.0 == seq)
                            else {
                                if reply.is_some() {
                                    errors.push(format!(
                                        "{folder} record {},{} superseded",
                                        key.0, key.1
                                    ));
                                }
                                continue;
                            };
                            // An earlier move may have failed since registration.
                            if matches!(current, Record::Limbo(..)) {
                                *record = current.clone();
                            }
                            current_seqs.insert(seq);
                            records.push((key, &*record));
                            if let Some(snapshot) = poi.get(index) {
                                claims.push((key, snapshot));
                            }
                        }
                    }
                    if kind == Folder::Entities {
                        records.retain(|&(key, _)| {
                            damaged_entities::keep_copy(&root, cache, &damaged_entities, key)
                                .map_err(|error| failures.reject(folder, key, error))
                                .is_ok()
                        });
                    }
                    write_region_batch(
                        &root,
                        cache,
                        folder,
                        backend.as_deref(),
                        &records,
                        &mut failures,
                    );
                    if !claims.is_empty() {
                        resolved.reserve(claims.len());
                        for (key, snapshot) in claims {
                            if failures.records.contains_key(&key) {
                                continue;
                            }
                            match resolve_poi(
                                &root,
                                &poi_regions,
                                backend.as_deref(),
                                key,
                                snapshot,
                            ) {
                                Ok(Some(record)) => resolved.push((key, record)),
                                Ok(None) => {}
                                Err(error) => poi_failures.reject("poi", key, error),
                            }
                        }
                        records.clear();
                        records.extend(resolved.iter().map(|(k, r)| (*k, r)));
                        write_region_batch(
                            &root,
                            &poi_regions,
                            "poi",
                            backend.as_deref(),
                            &records,
                            &mut poi_failures,
                        );
                    }
                    if kind == Folder::Entities {
                        together::restore_transfers(
                            &around,
                            backend.as_deref(),
                            batch.iter().filter_map(|(key, record, seq, _)| {
                                current_seqs.contains(seq).then_some((*key, record))
                            }),
                            std::iter::empty(),
                            &mut failures,
                        );
                    }
                    Ok::<_, String>(current_seqs)
                }));
                let (current_seqs, fatal) = match result {
                    Ok(Ok(current_seqs)) => (current_seqs, None),
                    Ok(Err(message)) => (std::collections::HashSet::new(), Some(message)),
                    Err(payload) => {
                        let message = payload
                            .downcast_ref::<&str>()
                            .copied()
                            .or_else(|| payload.downcast_ref::<String>().map(String::as_str))
                            .unwrap_or_default();
                        (
                            std::collections::HashSet::new(),
                            Some(format!("the region writer panicked: {message}")),
                        )
                    }
                };
                let edited = fatal.clone().map_or(Ok(()), Err);
                if let Some(error) = fatal
                    && !batch.is_empty()
                {
                    failures.fail(batch.iter().map(|(key, _, _, _)| *key), error);
                }
                // Fire completion callbacks only for current records that actually reached disk,
                // before clearing `pending` or signalling `flush()`, so callers waiting on
                // durability or checking `has_pending_region_write` observe their effects.
                for (k, _, seq, on_persisted) in &mut batch {
                    if current_seqs.contains(seq)
                        && !failures.records.contains_key(k)
                        && let Some(callback) = on_persisted.take()
                        && let Err(payload) =
                            std::panic::catch_unwind(std::panic::AssertUnwindSafe(callback))
                    {
                        let message = payload
                            .downcast_ref::<&str>()
                            .map(|s| (*s).to_owned())
                            .or_else(|| payload.downcast_ref::<String>().cloned())
                            .unwrap_or_default();
                        log::warn!("Horizon: region write completion callback panicked: {message}");
                    }
                }
                let storage_failed = backend
                    .as_deref()
                    .and_then(Backend::storage_failure)
                    .is_some();
                for (folder, outcome) in [(kind, &failures), (Folder::Poi, &poi_failures)] {
                    if let Some(error) = &outcome.batch {
                        let message = format!("failed to write {} files: {error}", folder.name());
                        if !storage_failed {
                            log::warn!("Horizon: {message}");
                        }
                        *outstanding.error.lock().unwrap() = Some(message);
                    }
                    if !storage_failed {
                        for (&(x, z), error) in &outcome.records {
                            if !outcome.deferred.contains(&(x, z)) {
                                crate::chunk_io::report_save_failure(&root, x, z, error);
                            }
                        }
                    }
                    if let Ok(mut pending) = pending.lock() {
                        let mut entity_records = (folder == Folder::Entities).then(|| {
                            entity_records
                                .lock()
                                .unwrap_or_else(std::sync::PoisonError::into_inner)
                        });
                        let mut rejected = outstanding.rejected.lock().unwrap();
                        for (k, record, seq, _) in &batch {
                            if reply.is_some()
                                && let Some(error) = outcome.records.get(k)
                            {
                                errors.push(error.clone());
                            }
                            let key = (folder, k.0, k.1);
                            if pending.get(&key).is_some_and(|p| p.0 == *seq) {
                                // A terrain failure skips the paired POI write.
                                // Keep both snapshots pending, reporting the cause only once.
                                let error = outcome.records.get(k).or_else(|| {
                                    if folder == Folder::Poi {
                                        failures.records.get(k)
                                    } else {
                                        None
                                    }
                                });
                                if let Some(error) = error {
                                    rejected.insert(
                                        key,
                                        Rejection {
                                            sequence: *seq,
                                            error: error.clone(),
                                        },
                                    );
                                } else {
                                    pending.remove(&key);
                                    rejected.remove(&key);
                                    if record.deletes()
                                        && let Some(records) = entity_records.as_mut()
                                    {
                                        records.remove(k);
                                    }
                                }
                            }
                        }
                    }
                    if poi.is_empty() {
                        break;
                    }
                }
                if let Some(reply) = reply {
                    let _ = reply.send(errors);
                }
                if let Some(together) = together {
                    let finish = std::panic::AssertUnwindSafe(|| together.finish(edited, &around));
                    if std::panic::catch_unwind(finish).is_err() {
                        log::warn!("Horizon: an edit of entity records panicked");
                    }
                }
                receipt.complete = true;
                drop(receipt);
            }
        })
        .expect("spawn region writer");
        Writer { send, thread }
    }
    /// Terrain and POI snapshots still needing a save. Entity saves are
    /// selected independently of the level's dirty terrain.
    pub fn failed_chunk_writes(&self) -> HashSet<(i32, i32)> {
        self.outstanding
            .rejected
            .lock()
            .unwrap()
            .keys()
            .filter_map(|&(folder, x, z)| (folder != Folder::Entities).then_some((x, z)))
            .collect()
    }

    /// After draining, a level save or close must account for *all* its
    /// outstanding snapshots, including entities and unloaded chunks. Unlike
    /// a failed store, a rejected record stops blocking once replaced.
    pub fn ensure_durable(&self) -> Result<()> {
        let rejected = self.outstanding.rejected.lock().unwrap();
        if rejected.is_empty() {
            drop(rejected);
            if !self.unwritten_entities().is_empty() || self.owes_records() {
                return Err("unsaved entities that moved to another chunk".into());
            }
            return Ok(());
        }
        let mut errors: Vec<_> = rejected.values().map(|r| r.error.as_str()).collect();
        errors.sort_unstable();
        // A skipped POI write carries its terrain's error.
        errors.dedup();
        Err(format!("unsaved {}", errors.join("; ")).into())
    }

    /// Whether everything registered so far is on the disk: nothing waits, and nothing is rejected. A failed write of
    /// the files rejects its records until a later write has them, so unlike [`Self::flush`] this is true again then.
    /// So does one of an edit ([`super::together`]) until its entities are written. Never waits.
    pub fn settled(&self) -> bool {
        self.outstanding.count.lock().is_ok_and(|count| *count == 0)
            && self.entity_edits.lock().is_ok_and(|edits| edits.are_made())
            && self.pending.lock().is_ok_and(|pending| pending.is_empty())
            && self.ensure_durable().is_ok()
            && self.check_storage().is_ok()
            && (self.backend.as_ref()).is_none_or(|backend| backend.write_status().is_ok())
    }

    /// Wait for a complete level save, not just for the writer to go idle.
    pub fn flush_durable(&self) -> Result<()> {
        self.flush()?;
        self.ensure_durable()
    }

    /// Wait for the terrain, entities, POI and completion callbacks covered by a
    /// provenance census. A replacement keeps its column pending. As with `flush`,
    /// the caller handles individual rejections through `failed_chunk_writes`.
    pub fn flush_columns(&self, columns: &[(i32, i32)]) -> Result<()> {
        let mut count = self
            .outstanding
            .count
            .lock()
            .map_err(|_| "writer poisoned")?;
        loop {
            let writing = {
                let pending = self.pending.lock().map_err(|_| "pending writes poisoned")?;
                let rejected = self.outstanding.rejected.lock().unwrap();
                columns.iter().any(|&(x, z)| {
                    [Folder::Region, Folder::Entities, Folder::Poi]
                        .into_iter()
                        .any(|folder| {
                            let key = (folder, x, z);
                            pending.get(&key).is_some_and(|(seq, _)| {
                                rejected.get(&key).is_none_or(|r| r.sequence != *seq)
                            })
                        })
                })
            };
            if !writing {
                break;
            }
            self.write_result()?;
            count = self
                .outstanding
                .done
                .wait(count)
                .map_err(|_| "writer poisoned")?;
        }
        drop(count);
        self.write_result()
    }

    /// Wait for the writer to drain and sync. Record encoding failures are
    /// reported individually and stay pending; a store or sync error fails
    /// every barrier, including a later shutdown.
    pub fn flush(&self) -> Result<()> {
        self.wait_for_jobs(u64::MAX)?;
        // The writes are on disk: their counters are final for this save.
        self.report_final_stats();
        self.write_result()?;
        self.sync_behind()
    }

    /// [`Self::flush`] for what is queued by now: all of it has been written or refused then. The regions of a level share
    /// its writer and go on queueing, so there may always be something.
    pub fn flush_queued(&self) -> Result<()> {
        let last = {
            let count = (self.outstanding.count.lock()).map_err(|_| "writer poisoned")?;
            self.outstanding.finished.load(Ordering::Relaxed) + *count as u64
        };
        self.wait_for_jobs(last)?;
        self.write_result()?;
        self.sync_behind()
    }

    /// Waits until `last` jobs are finished, or nothing is queued.
    fn wait_for_jobs(&self, last: u64) -> Result<()> {
        let mut count = self
            .outstanding
            .count
            .lock()
            .map_err(|_| "writer poisoned")?;
        while *count > 0 && self.outstanding.finished.load(Ordering::Relaxed) < last {
            #[cfg(test)]
            if let Some(waiting) = self.outstanding.before_flush_wait.get() {
                let _ = waiting.send(());
            }
            count = self
                .outstanding
                .done
                .wait(count)
                .map_err(|_| "writer poisoned")?;
        }
        Ok(())
    }

    /// Put on the disk the chunks saved with `syncChunkWrites` off.
    fn sync_behind(&self) -> Result<()> {
        let mut result = Ok(());
        for (cache, folder) in [
            (&self.regions, Folder::Region),
            (&self.entity_regions, Folder::Entities),
            (&self.poi_regions, Folder::Poi),
        ] {
            // Every folder, even after an error, keeping the first one.
            result = result.and(super::sync_behind(&self.root, cache, folder.name()));
        }
        result
    }
    /// Print the save-palette counters for the writes now on disk, and mark
    /// the drain reported so a later [`Self::writes_finished`] poll at no
    /// outstanding writes does not print them again. The mark is taken under
    /// the count lock, as in [`Self::submit`], and only when no newer write
    /// has been queued since the drain this flush waited for: that drain
    /// still owes (and will get) its own final line.
    fn report_final_stats(&self) {
        if let Ok(count) = self.outstanding.count.lock()
            && *count == 0
        {
            self.outstanding
                .final_reported
                .store(true, Ordering::Relaxed);
        }
        section_nbt::report_final(&self.section_palettes);
    }
    /// Wait until queued chunk writes drop below `unique_limit` (or until unique
    /// pending region keys are below `unique_limit` while total queued submissions
    /// remain below `total_limit`), or until all writes finish.
    pub(super) fn wait_for_chunk_writes_below(
        &self,
        unique_limit: usize,
        total_limit: usize,
    ) -> Result<()> {
        let mut count = self
            .outstanding
            .count
            .lock()
            .map_err(|_| "writer poisoned")?;
        loop {
            let total = self.outstanding.chunks.load(Ordering::Acquire);
            if *count == 0 || total < unique_limit {
                break;
            }
            if total < total_limit {
                let unique = self
                    .pending
                    .lock()
                    .map_err(|_| "pending writes poisoned")?
                    .keys()
                    .filter(|(folder, ..)| *folder == Folder::Region)
                    .count();
                if unique < unique_limit {
                    break;
                }
            }
            count = self
                .outstanding
                .done
                .wait(count)
                .map_err(|_| "writer poisoned")?;
        }
        self.write_result()
    }
    /// `ChunkMap.activeChunkWrites`: chunk records, excluding entity/POI IO.
    pub fn active_chunk_writes(&self) -> usize {
        self.outstanding.chunks.load(Ordering::Acquire)
    }
    /// Whether `key` currently has an in-flight (or failed) `Folder::Region` write pending.
    pub fn has_pending_region_write(&self, key: (i32, i32)) -> bool {
        self.pending
            .lock()
            .ok()
            .is_some_and(|pending| pending.contains_key(&(Folder::Region, key.0, key.1)))
    }
    /// Poll the same drain as `flush` without blocking. Store errors remain visible
    /// to every waiter, including a later synchronous shutdown. The first poll
    /// to find no writes outstanding prints the final save-palette counters
    /// (once per drain), as [`Self::flush`] does: a save awaited only by
    /// polling, such as a control save, still ends with its counters complete.
    pub fn writes_finished(&self) -> Result<bool> {
        let count = self
            .outstanding
            .count
            .lock()
            .map_err(|_| "writer poisoned")?;
        self.write_result()?;
        if *count == 0
            && !self
                .outstanding
                .final_reported
                .swap(true, Ordering::Relaxed)
        {
            section_nbt::report_final(&self.section_palettes);
        }
        Ok(*count == 0)
    }
    fn write_result(&self) -> Result<()> {
        self.check_storage()?;
        match &*self
            .outstanding
            .error
            .lock()
            .map_err(|_| "writer poisoned")?
        {
            Some(error) => Err(error.clone().into()),
            None => self.backend.as_ref().map_or(Ok(()), |b| b.write_status()),
        }
    }
}

impl Drop for SaveDir {
    /// Finish queued writes before the world is let go.
    fn drop(&mut self) {
        if let Some(writer) = self.writer.get_mut().ok().and_then(Option::take) {
            drop(writer.send);
            let _ = writer.thread.join();
        }
        if let Err(error) = self.sync_behind() {
            log::warn!("Horizon: a level closed before its chunks reached the disk: {error}");
        }
    }
}

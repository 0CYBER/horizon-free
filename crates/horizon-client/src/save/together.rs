//! One write for entities that go from one chunk's record to another, so that a crash between two saves does not leave
//! files that don't fit together. A [`Together`] has the edits of all the records it changes, a snapshot of one tick, and
//! is written on the level's writer thread: first what records lose, then what they gain. Records in one region file
//! change at once, as the file does.
//!
//! Entities are changed inside the stored record of their chunk, and everything else in it stays as it is: writing the
//! whole chunk again would drop an entity that walked out of it since its last save and is in no other record yet.
//!
//! An edit and a whole record of the same chunk ([`SaveDir::save_entities`]) reach the disk in the order they were
//! queued, and the newer one counts: a whole record replaces what is on its way, and what a failed edit still owes. That
//! ([`Edits`]) belongs to the folder, not to a game: a chunk can be another region's by the time an edit fails.
//!
//! What a region queued before the watchdog let it go counts, however late it reaches the disk: whoever reads one of the
//! records meanwhile gets it with that. What the region queues later counts nowhere.
//!
//! If a record cannot be written the ones after it are not either, and [`Together::done`] hears of it. The next job then
//! goes [`Together::apart`]: each record on its own, so that one that can never be written holds back nothing else.
use super::*;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

pub type Uuid = [i32; 4];
type Key = (i32, i32);
type Outcome = std::result::Result<(), String>;

/// What changes in one chunk's stored entity record.
#[derive(Clone, Default)]
pub struct EntityEdit {
    /// Entities the record must not hold any more, wherever in a vehicle's tree they are.
    pub remove: HashSet<Uuid>,
    /// Trees to write, in the place of the entities they hold.
    pub add: Vec<Tag>,
}

/// The edits of a folder's entity records that are not on the disk, by their place in the queue. Whoever reads a record
/// makes them. Locked after the pending writes, before the set of chunks with a record.
#[derive(Default)]
pub struct Edits(HashMap<Key, BTreeMap<u64, Edit>>, HashMap<Key, Readers>);

#[derive(Default)]
struct Readers {
    count: usize,
    generation: u64,
}

type Visible = Vec<(Arc<EntityEdit>, EntityData)>;

struct Edit {
    edit: Arc<EntityEdit>,
    data: EntityData,
    state: State,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum State {
    /// Its job may still be refused.
    New,
    Queued,
    /// The next job takes out what it should have. Its entities are written again by whoever has them.
    Failed,
}

impl Edits {
    /// An edit can appear and reach disk entirely within one read. Keep a
    /// generation only for chunks being read, under the same lock as the edits.
    pub(super) fn begin_read(&mut self, key: Key) -> (u64, Visible) {
        let readers = self.1.entry(key).or_default();
        readers.count += 1;
        (readers.generation, self.visible(key))
    }

    pub(super) fn visible(&self, key: Key) -> Visible {
        self.0
            .get(&key)
            .into_iter()
            .flat_map(BTreeMap::values)
            .filter(|edit| edit.state != State::New)
            .map(|edit| (edit.edit.clone(), edit.data.clone()))
            .collect()
    }

    fn changed(&mut self, key: Key) {
        if let Some(readers) = self.1.get_mut(&key) {
            readers.generation += 1;
        }
    }

    pub(super) fn finish_read(&mut self, key: Key, generation: u64) -> bool {
        let readers = self.1.get_mut(&key).unwrap();
        let current = readers.generation == generation;
        readers.count -= 1;
        if readers.count == 0 {
            self.1.remove(&key);
        }
        current
    }

    pub(super) fn on_their_way(&self, key: &Key) -> bool {
        self.0.contains_key(key)
    }
    pub(super) fn are_made(&self) -> bool {
        self.0.is_empty()
    }
    /// The whole record of `key` is queued: it has what edits before it change.
    pub(super) fn replaced(&mut self, key: &Key) {
        self.changed(*key);
        self.0.remove(key);
    }
    /// The edits before `sequence` that failed have no say in what becomes of `entities`.
    fn settle(&mut self, key: Key, sequence: u64, entities: &HashSet<Uuid>) {
        self.changed(key);
        let Some(edits) = self.0.get_mut(&key) else {
            return;
        };
        for (_, failed) in edits.range_mut(..sequence) {
            let survivors = |trees: Vec<Tag>| {
                let (mut freed, mut out) = (Vec::new(), Vec::new());
                let mut add: Vec<_> = trees
                    .into_iter()
                    .filter_map(|tree| without(tree, entities, &mut freed, &mut out))
                    .collect();
                add.append(&mut freed);
                add
            };
            failed
                .data
                .reorder_anonymous([&failed.edit.add], |[trees]| survivors(trees));
            let add = survivors(failed.edit.add.clone());
            let remove = (failed.edit.remove.difference(entities)).copied().collect();
            failed.data = failed.data.subset(&add);
            failed.edit = Arc::new(EntityEdit { remove, add });
        }
        edits.retain(|&at, edit| at >= sequence || !edit.edit.is_empty());
        if edits.is_empty() {
            self.0.remove(&key);
        }
    }
    /// For each chunk with failed edits, what `of` gives for them in turn.
    fn failed(&self, of: impl Fn(&mut HashSet<Uuid>, &EntityEdit)) -> HashMap<Key, HashSet<Uuid>> {
        let mut found = HashMap::new();
        for (key, edits) in &self.0 {
            let mut entities = HashSet::new();
            (edits.values().filter(|edit| edit.state == State::Failed))
                .for_each(|edit| of(&mut entities, &edit.edit));
            if !entities.is_empty() {
                found.insert(*key, entities);
            }
        }
        found
    }
    /// The chunks with an edit that failed.
    fn with_failed(&self) -> HashSet<Key> {
        (self.0.iter())
            .filter(|(_, edits)| edits.values().any(|edit| edit.state == State::Failed))
            .map(|(key, _)| *key)
            .collect()
    }
    /// Entities a failed edit should have taken out of a record.
    fn removed(&self) -> HashMap<Key, HashSet<Uuid>> {
        self.failed(|entities, edit| {
            entities.extend(&edit.remove);
            let added = edit.added();
            entities.retain(|uuid| !added.contains(uuid));
        })
    }
    /// Entities a failed edit should have written.
    fn unwritten(&self) -> HashMap<Key, HashSet<Uuid>> {
        self.failed(|entities, edit| {
            entities.retain(|uuid| !edit.remove.contains(uuid));
            entities.extend(edit.added());
        })
    }
}

impl EntityEdit {
    fn is_empty(&self) -> bool {
        self.remove.is_empty() && self.add.is_empty()
    }
    fn added(&self) -> HashSet<Uuid> {
        let mut out = HashSet::new();
        self.add.iter().for_each(|tag| tree_uuids(tag, &mut out));
        out
    }
}

/// The entities of a record once `edits` are made.
pub(super) fn with_edits(
    stored: Vec<Tag>,
    mut data: EntityData,
    edits: Visible,
) -> (Vec<Tag>, EntityData) {
    if edits.is_empty() {
        return (stored, data);
    }
    let result = edits.into_iter().fold(stored, |stored, (edit, added)| {
        let edit = (*edit).clone();
        // As with a whole pending record, the reader gets one copy of
        // each queued addition. Stored entities were copied on read.
        data.extend(&added.copy_payloads());
        let chunk = StoredEdit { stored, edit };
        let added = chunk.edit.added();
        chunk.order_payloads(&mut data, &added);
        edited_with(&[chunk], &added).remove(0).1
    });
    let payloads = data.subset(&result);
    (result, payloads)
}

/// What a job does to the entity records, from when it is queued until it is over.
struct Registered {
    live: EntityData,
    edits: Arc<Mutex<Edits>>,
    /// Its place among the writes of the folder.
    sequence: u64,
    /// The entities each record loses and gets.
    chunks: HashMap<Key, (HashSet<Uuid>, HashSet<Uuid>)>,
    /// The chunks whose record is on the disk.
    written: HashSet<Key>,
}

impl Registered {
    /// The job is queued: whoever reads a record gets it with this edit.
    fn queued(&self) {
        let mut edits = self.edits.lock().unwrap_or_else(|e| e.into_inner());
        for key in self.chunks.keys() {
            if let Some(edit) = (edits.0.get_mut(key)).and_then(|e| e.get_mut(&self.sequence)) {
                edit.state = State::Queued;
                edits.changed(*key);
            }
        }
    }
    /// The job is refused: nothing of it counts.
    fn refused(&mut self) {
        let mut edits = self.edits.lock().unwrap_or_else(|e| e.into_inner());
        for (key, _) in self.chunks.drain() {
            if let Some(of) = edits.0.get_mut(&key) {
                of.remove(&self.sequence);
                if of.is_empty() {
                    edits.0.remove(&key);
                }
            }
        }
    }
}

impl Drop for Registered {
    fn drop(&mut self) {
        let mut edits = self.edits.lock().unwrap_or_else(|e| e.into_inner());
        for (key, (mut lost, got)) in std::mem::take(&mut self.chunks) {
            // A whole record queued since then has it all.
            let Some(of) = edits.0.get_mut(&key) else {
                continue;
            };
            let Some(mine) = of.get_mut(&self.sequence) else {
                continue;
            };
            if self.written.contains(&key) {
                of.remove(&self.sequence);
            } else {
                mine.state = State::Failed;
                // Not what earlier ones owe: that is still theirs.
                lost.clone_from(&mine.edit.remove);
            }
            lost.extend(got);
            edits.settle(key, self.sequence, &lost);
        }
    }
}

/// Told on the writer thread once all is on the disk, or with why not.
pub type Done = Box<dyn FnOnce(Outcome) + Send>;

pub struct Together {
    pub entities: HashMap<(i32, i32), EntityEdit>,
    /// The job before it failed: a part that cannot be written does not hold back the others.
    pub apart: bool,
    pub done: Option<Done>,
}

impl Drop for Together {
    /// The writer thread never got to it.
    fn drop(&mut self) {
        if let Some(done) = self.done.take() {
            done(Err("the region writer stopped".into()));
        }
    }
}

/// What the writer thread needs of the folder's state.
pub(super) struct Target<'a> {
    pub root: &'a Path,
    pub cache: &'a RegionCache,
    pub records: &'a Mutex<HashSet<Key>>,
    pub edits: &'a Mutex<Edits>,
    pub damaged: &'a damaged_entities::Marks,
    pub queue: &'a PendingWrites,
    pub outstanding: &'a writes::Outstanding,
}

/// A [`Together`] on the writer thread.
pub(super) struct Running {
    /// Dropped before the job, whose end the game hears of.
    registered: Registered,
    job: Together,
    /// The entity records as they end up, where that is not what [`Self::losses`] wrote: first without what is new to
    /// their file.
    gains: Vec<(Key, Vec<Tag>, Vec<Tag>)>,
    /// Whole records whose own write failed, by their place in the queue: the edits were made to those.
    older: HashMap<Key, u64>,
    originals: HashMap<Key, Arc<Originals>>,
    snapshot: EntitySnapshot,
    /// With a fallback in play we need the last successful version of each
    /// record across both phases, even if its own loss was the final write.
    written: HashMap<Key, Record>,
    complete: Vec<Key>,
    /// Keep earlier removals visible until the pending record they mask
    /// has been replaced or retired, including during recovery writes.
    settling: HashMap<Key, HashSet<Uuid>>,
    failed: Option<String>,
    held: HashSet<Uuid>,
}

impl Running {
    fn new(job: Together, registered: Registered) -> Self {
        Self {
            snapshot: EntitySnapshot {
                live: registered.live.clone(),
                ..Default::default()
            },
            registered,
            job,
            gains: Vec::new(),
            older: HashMap::new(),
            originals: HashMap::new(),
            written: HashMap::new(),
            complete: Vec::new(),
            settling: HashMap::new(),
            failed: None,
            held: HashSet::new(),
        }
    }

    /// Whether to go on after a part.
    fn go_on(&mut self, part: Outcome) -> Outcome {
        let Err(error) = part else {
            return Ok(());
        };
        self.failed.get_or_insert(error.clone());
        if self.job.apart { Ok(()) } else { Err(error) }
    }

    /// Something is left for a later job: this one did not do all it was for.
    fn wait(&mut self) {
        (self.failed)
            .get_or_insert_with(|| "an entity waits until it is out of its old record".into());
    }

    /// First what records have no more.
    pub(super) fn losses(&mut self, target: &Target<'_>) -> Outcome {
        let mut edits = std::mem::take(&mut self.job.entities);
        let mut owed = self.owed(target, &mut edits);
        let removals: HashMap<Key, HashSet<Uuid>> = (edits.iter())
            .map(|(key, edit)| (*key, &edit.remove - &edit.added()))
            .collect();
        // What may still be where it was: it is not written where it goes.
        let mut held = HashSet::new();
        let mut losses = Vec::new();
        // One file's records change at once: what moves within it needs no order.
        let mut files: HashMap<Key, Vec<(Key, StoredEdit)>> = HashMap::new();
        for (key, edit) in edits {
            match self.stored_entities(target, key) {
                Ok(stored) => (files.entry((key.0 >> 5, key.1 >> 5)).or_default())
                    .push((key, StoredEdit { stored, edit })),
                Err(error) => {
                    held.extend(&removals[&key]);
                    // Still owed: whether it is in there is not known.
                    if owed.remove(&key).is_none() {
                        self.failed.get_or_insert_with(|| error.to_string());
                    }
                }
            }
        }
        // A refused whole snapshot can be either a source or a destination
        // that never reached disk. On a second move, the original source
        // wins for every UUID it already protects, regardless of file order.
        let mut protected = HashSet::new();
        for old in self.originals.values() {
            for tree in &old.trees {
                tree_uuids(tree, &mut protected);
            }
        }
        if !self.job.apart
            && let Some(error) = &self.failed
        {
            // Even a failed destination read can be followed by a whole
            // source save which has already seen the queued removal. Hand
            // it the originals without committing any part of this job.
            for (key, chunk) in files.into_values().flatten() {
                let mut leaving = &removals[&key] - &protected;
                if !leaving.is_empty() {
                    let old = take_entities(chunk.stored.iter().cloned(), &mut leaving);
                    if old.is_empty() {
                        continue;
                    }
                    let originals = self.originals.entry(key).or_default();
                    Arc::make_mut(originals).append(key, old, &self.snapshot);
                    let prior = self
                        .snapshot
                        .record(key, chunk.stored)
                        .inherit_originals(originals);
                    target.outstanding.defer_transfer(
                        target.queue,
                        key,
                        self.registered.sequence,
                        &prior,
                        error,
                    );
                }
            }
            return Err(error.clone());
        }
        let retried = target
            .edits
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .with_failed();
        for (keys, chunks) in files.into_values().map(|file| file.into_iter().unzip()) {
            let (keys, chunks): (Vec<Key>, Vec<StoredEdit>) = (keys, chunks);
            let local: HashSet<_> = keys
                .iter()
                .filter_map(|key| self.registered.chunks.get(key))
                .flat_map(|(_, got)| got.iter().copied())
                .collect();
            let added = added_uuids(&chunks);
            let changes = edited_with(&chunks, &added);
            for ((key, chunk), (less, full)) in keys.into_iter().zip(chunks).zip(changes) {
                if let Some(data) = self.snapshot.stored.get_mut(&key) {
                    // New live objects have UUIDs. The same stored riders are
                    // released in the loss and gain records, and on pending reads.
                    chunk.order_payloads(data, &added);
                }
                // One that loses something, or whose last edit failed, is written although it reads as before: the
                // header in memory can be ahead of the file, after a write of it failed.
                // A supplied map can have a new traversal with equal fields.
                let due = less != chunk.stored
                    || (!self.snapshot.live.is_empty()
                        && full == less
                        && !self.snapshot.live.subset(&chunk.edit.add).is_empty())
                    || !removals[&key].is_empty()
                    || retried.contains(&key)
                    || self.older.contains_key(&key);
                if full != less {
                    self.gains.push((key, less.clone(), full));
                } else if !due {
                    self.registered.written.insert(key);
                    // It is on the disk already: what moved here needs no fallback in its old record.
                    self.written.insert(key, self.snapshot.record(key, full));
                }
                if due {
                    // A moved item can leave the file here, before the whole
                    // level save ever reads the source. Keep its old tree
                    // through the gain phase, including any passengers.
                    let mut leaving = &removals[&key] - &local;
                    leaving.retain(|id| !protected.contains(id));
                    if !leaving.is_empty() {
                        let old = take_entities(chunk.stored, &mut leaving);
                        if !old.is_empty() {
                            Arc::make_mut(self.originals.entry(key).or_default()).append(
                                key,
                                old,
                                &self.snapshot,
                            );
                        }
                    }
                    losses.push((key, self.snapshot.record(key, less)));
                }
            }
        }
        let failures = write_entity_records(
            target,
            self.registered.sequence,
            &losses,
            !self.originals.is_empty(),
        );
        let mut failed = failures.records;
        for key in failed.keys() {
            held.extend(&removals[key]);
            if let Some(old) = self.originals.get(key) {
                for tree in &old.trees {
                    tree_uuids(tree, &mut held);
                }
            }
        }
        self.held = held;
        let more: HashSet<Key> = self.gains.iter().map(|(key, _, _)| *key).collect();
        // Where a loss did not get to the disk nothing is added either: what moves within a file counts as there.
        let file = |(x, z): Key| (x >> 5, z >> 5);
        let unwritten: HashSet<Key> = failed.keys().map(|&key| file(key)).collect();
        let gains = self.gains.len();
        self.gains
            .retain(|(key, _, _)| !unwritten.contains(&file(*key)));
        if self.gains.len() < gains {
            self.wait();
        }
        let whole = (losses.iter().map(|(key, _)| *key))
            .filter(|key| !more.contains(key))
            .collect();
        self.wrote(target, losses, whole, &failed);
        for (key, entities) in owed {
            // Tried again by the next job; nothing in this one waits for it.
            if failed.remove(&key).is_none() && !entities.is_empty() {
                self.settling.insert(key, entities);
            }
        }
        self.go_on(failed.into_values().next().map_or(Ok(()), Err))
    }

    /// Adds to `edits` what failed ones before them should have taken out of a record, and the records that failed whole.
    /// Gives back those of chunks this job has nothing else to do with.
    fn owed(
        &mut self,
        target: &Target<'_>,
        edits: &mut HashMap<Key, EntityEdit>,
    ) -> HashMap<Key, HashSet<Uuid>> {
        let mut alone = target
            .edits
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .removed();
        // And whole records that failed: the entities that came from there or went there may be written already.
        for key in target.outstanding.refused_entities() {
            alone.entry(key).or_default();
        }
        alone.retain(|key, entities| {
            let own = self.registered.chunks.get_mut(key);
            let alone = own.is_none();
            if let Some((lost, got)) = own {
                entities.retain(|uuid| !got.contains(uuid));
                lost.extend(entities.iter());
            }
            edits
                .entry(*key)
                .or_default()
                .remove
                .extend(entities.iter());
            alone
        });
        alone
    }

    fn wrote(
        &mut self,
        target: &Target<'_>,
        records: Vec<(Key, Record)>,
        whole: Vec<Key>,
        failed: &HashMap<Key, String>,
    ) {
        if self.originals.is_empty() {
            self.on_disk(target, whole, failed);
            return;
        }
        self.written.extend(
            records
                .into_iter()
                .filter(|(key, _)| !failed.contains_key(key)),
        );
        self.complete
            .extend(whole.into_iter().filter(|key| !failed.contains_key(key)));
    }

    /// The records of `keys` are as this job leaves them, but for the `failed` ones.
    fn on_disk(&mut self, target: &Target<'_>, keys: Vec<Key>, failed: &HashMap<Key, String>) {
        for key in keys.into_iter().filter(|key| !failed.contains_key(key)) {
            self.registered.written.insert(key);
            if let Some(sequence) = self.older.remove(&key) {
                let record = (Folder::Entities, key.0, key.1);
                (target.outstanding).settled(target.queue, record, sequence);
            }
        }
    }

    /// What the record of `key` holds once all that was queued before this job is written.
    fn stored_entities(&mut self, target: &Target<'_>, key: Key) -> Result<Vec<Tag>> {
        let record = (Folder::Entities, key.0, key.1);
        let older = (target.queue.lock().unwrap_or_else(|e| e.into_inner()))
            .get(&record)
            .filter(|(sequence, _)| *sequence < self.registered.sequence)
            .map(|(sequence, record)| {
                if let Record::Limbo(_, old, _) = record {
                    self.originals.insert(key, old.clone());
                }
                self.snapshot.keep(key, record.entity_data());
                (*sequence, record.tag())
            });
        if let Some((sequence, record)) = older {
            // It is still there although its turn is over: its write failed.
            self.older.insert(key, sequence);
            return Ok(record
                .as_ref()
                .and_then(|record| record_entities(&record.tag))
                .unwrap_or_default());
        }
        let mut data = EntityData::default();
        let trees = stored_entities(target, key, &mut data)?;
        self.snapshot.keep(key, data);
        Ok(trees)
    }

    /// Then what they have more of, unless something `before` did not reach the disk.
    pub(super) fn finish(mut self, before: Outcome, target: &Target<'_>) {
        let gains = std::mem::take(&mut self.gains);
        let _ = (self.go_on(before)).and_then(|()| {
            let mut whole = Vec::new();
            let gains: Vec<(Key, Record)> = (gains.into_iter())
                .map(|(key, less, full)| {
                    let (full, all) = hold_back(full, &less, &self.held);
                    whole.extend(all.then_some(key));
                    (key, self.snapshot.record(key, full))
                })
                .collect();
            if whole.len() < gains.len() {
                self.wait();
            }
            let failed = write_entity_records(
                target,
                self.registered.sequence,
                &gains,
                !self.originals.is_empty(),
            )
            .records;
            self.wrote(target, gains, whole, &failed);
            self.go_on(failed.into_values().next().map_or(Ok(()), Err))
        });
        if !self.originals.is_empty() {
            // A transfer can move on from a refused destination to a third
            // file. Account for gains skipped or held back as well as errors.
            for (key, old) in self.originals.drain() {
                if let Some(record) = self.written.get_mut(&key) {
                    *record = Record::Limbo(record.tag(), old, record.entity_data());
                }
            }
            let mut failed = WriteFailures {
                whole_files: true,
                ..Default::default()
            };
            restore_transfers(
                target,
                None,
                self.written.iter().map(|(key, record)| (*key, record)),
                self.registered
                    .chunks
                    .iter()
                    .map(|(&key, (lost, got))| (key, lost, got)),
                &mut failed,
            );
            let complete = std::mem::take(&mut self.complete);
            // The edit has no pending whole record of its own. Leave the
            // intended source pending so reads hide the fallback and even
            // an empty barrier job can retry its removal.
            for &key in &failed.deferred {
                target.outstanding.defer_transfer(
                    target.queue,
                    key,
                    self.registered.sequence,
                    &self.written[&key],
                    &failed.records[&key],
                );
            }
            self.registered.written.extend(
                complete
                    .iter()
                    .copied()
                    .filter(|key| failed.deferred.contains(key)),
            );
            self.on_disk(target, complete, &failed.records);
            // A refused whole record picked up by owed() can wait for the
            // next job. It must not fail unrelated edits that reached disk.
            if let Some((_, error)) = failed
                .records
                .into_iter()
                .find(|(key, _)| self.registered.chunks.contains_key(key))
            {
                self.failed.get_or_insert(error);
            }
        }
        if !self.settling.is_empty() {
            let mut edits = target.edits.lock().unwrap_or_else(|e| e.into_inner());
            for (key, entities) in self.settling {
                if self.registered.written.contains(&key) {
                    edits.settle(key, self.registered.sequence, &entities);
                }
            }
        }
        let Self {
            registered,
            mut job,
            failed,
            ..
        } = self;
        drop(registered);
        if let Some(done) = job.done.take() {
            done(failed.map_or(Ok(()), Err));
        }
    }
}

fn tree_uuids(tag: &Tag, out: &mut HashSet<Uuid>) {
    out.extend(crate::entity_nbt::uuid(tag));
    crate::entity_nbt::riders(tag).for_each(|rider| tree_uuids(rider, out));
}

impl Record {
    /// A later merge may have seen only the pending trees. Preserve the
    /// earlier ones too, without keeping two versions of the same entity.
    pub(super) fn inherit_originals(self, prior: &Arc<Originals>) -> Self {
        let Self::Limbo(tag, mut old, data) = self else {
            return Self::Limbo(self.tag(), prior.clone(), self.entity_data());
        };
        let mut seen = HashSet::new();
        for tree in &old.trees {
            tree_uuids(tree, &mut seen);
        }
        let originals = Arc::make_mut(&mut old);
        let mut extra = Vec::new();
        for tree in &prior.trees {
            let root = filter_tree(
                tree.clone(),
                &mut |id| id.is_some_and(|id| seen.insert(id)),
                &mut extra,
                &mut Vec::new(),
            );
            extra.extend(root);
        }
        originals.data.extend(&prior.data.subset(&extra));
        originals.trees.extend(extra);
        Self::Limbo(tag, old, data)
    }
}

/// `tag` without the entities in `gone`, which go to `out`. What rode one of them goes to `freed`: it is still in the
/// chunk.
fn without(
    tag: Tag,
    gone: &HashSet<Uuid>,
    freed: &mut Vec<Tag>,
    out: &mut Vec<Tag>,
) -> Option<Tag> {
    filter_tree(
        tag,
        &mut |uuid| uuid.is_none_or(|id| !gone.contains(&id)),
        freed,
        out,
    )
}

fn filter_tree(
    mut tag: Tag,
    keep: &mut impl FnMut(Option<Uuid>) -> bool,
    freed: &mut Vec<Tag>,
    out: &mut Vec<Tag>,
) -> Option<Tag> {
    let leaves = !keep(crate::entity_nbt::uuid(&tag));
    for &key in crate::entity_nbt::rider_keys(&tag) {
        if let Tag::Compound(fields) = &mut tag
            && let Some(Tag::List(list)) = fields.remove(&key.into())
        {
            let riders: Vec<Tag> = (list.into_iter())
                .filter_map(|rider| filter_tree(rider, keep, freed, out))
                .collect();
            if leaves {
                freed.extend(riders);
            } else if !riders.is_empty() {
                fields.insert(key.into(), Tag::List(riders));
            }
        }
    }
    if leaves {
        out.push(tag);
        return None;
    }
    Some(tag)
}

/// A chunk's stored entities and what becomes of them.
struct StoredEdit {
    stored: Vec<Tag>,
    edit: EntityEdit,
}

impl StoredEdit {
    fn order_payloads(&self, data: &mut EntityData, added: &HashSet<Uuid>) {
        data.reorder_anonymous([&self.stored, &self.edit.add], |[stored, add]| {
            let edit = EntityEdit {
                remove: self.edit.remove.clone(),
                add,
            };
            edited_with(&[StoredEdit { stored, edit }], added)
                .remove(0)
                .1
        });
    }
}

fn added_uuids(chunks: &[StoredEdit]) -> HashSet<Uuid> {
    let mut added = HashSet::new();
    (chunks.iter().flat_map(|chunk| &chunk.edit.add)).for_each(|tag| tree_uuids(tag, &mut added));
    added
}

/// The records of chunks in one file once their edits are made: each first with only the entities that are in the file
/// already, then in full.
fn edited_with(chunks: &[StoredEdit], added: &HashSet<Uuid>) -> Vec<(Vec<Tag>, Vec<Tag>)> {
    let mut had = Vec::new();
    // What stays in each record, with a gap for every tree that is written again, and where that one goes.
    let kept: Vec<_> = (chunks.iter())
        .map(|chunk| {
            let (mut kept, mut freed, mut places) = (Vec::new(), Vec::new(), HashMap::new());
            for tag in chunk.stored.iter().cloned() {
                let uuid = crate::entity_nbt::uuid(&tag);
                let tag = without(tag, &chunk.edit.remove, &mut freed, &mut had)
                    .and_then(|tag| without(tag, added, &mut freed, &mut had));
                if let (None, Some(uuid)) = (&tag, uuid) {
                    places.insert(uuid, kept.len());
                }
                kept.push(tag);
            }
            // What rode one that is gone can be written again as well.
            let mut loose = Vec::new();
            for tag in freed {
                let tag = without(tag, added, &mut loose, &mut had);
                loose.extend(tag);
            }
            (kept, loose, places)
        })
        .collect();
    let had: HashSet<Uuid> = had.iter().filter_map(crate::entity_nbt::uuid).collect();
    let new: HashSet<Uuid> = added.difference(&had).copied().collect();
    let put = |(kept, freed, places): &(Vec<Option<Tag>>, Vec<Tag>, HashMap<Uuid, usize>),
               trees| {
        let (mut record, mut more) = (kept.clone(), freed.clone());
        for tree in trees {
            match crate::entity_nbt::uuid(&tree).and_then(|uuid| places.get(&uuid)) {
                Some(&place) if record[place].is_none() => record[place] = Some(tree),
                _ => more.push(tree),
            }
        }
        record.into_iter().flatten().chain(more).collect()
    };
    (kept.iter().zip(chunks))
        .map(|(kept, chunk)| {
            let mut known = Vec::new();
            for tree in chunk.edit.add.iter().cloned() {
                let tree = without(tree, &new, &mut known, &mut Vec::new());
                known.extend(tree);
            }
            (put(kept, known), put(kept, chunk.edit.add.clone()))
        })
        .collect()
}

/// `full` without what is `held` and not in `less`, and whether that is all of it.
fn hold_back(full: Vec<Tag>, less: &[Tag], held: &HashSet<Uuid>) -> (Vec<Tag>, bool) {
    let mut there = HashSet::new();
    less.iter().for_each(|tag| tree_uuids(tag, &mut there));
    let held = held - &there;
    let (mut freed, mut out) = (Vec::new(), Vec::new());
    let mut kept: Vec<Tag> = (full.into_iter())
        .filter_map(|tree| without(tree, &held, &mut freed, &mut out))
        .collect();
    kept.append(&mut freed);
    (kept, out.is_empty())
}

impl Originals {
    fn append(&mut self, key: Key, trees: Vec<Tag>, snapshot: &EntitySnapshot) {
        if let Some(data) = snapshot.stored.get(&key) {
            self.data.extend(&data.subset(&trees));
        }
        self.trees.extend(trees);
    }
}

fn stored_entities(
    target: &Target<'_>,
    (x, z): (i32, i32),
    data: &mut EntityData,
) -> Result<Vec<Tag>> {
    #[cfg(any(test, feature = "test-failing-writes"))]
    if faults::refused(target.root, faults::READ, (x >> 5, z >> 5)) {
        return Err("not read for a test".into());
    }
    let mut list = || {
        let record = read_entity_record(target.root, target.cache, None, x, z, data)?;
        let Some(mut record) = record else {
            // None, or one that is cut off: that one is marked, to be copied before it is written over.
            damaged_entities::mark_damage(target.root, target.cache, target.damaged, (x, z))?;
            return Ok(Vec::new());
        };
        upgrade_record(Folder::Entities, &mut record, || None)?;
        // The record written from these says that they have their effects' modifiers.
        record_entities(&record.tag)
            .ok_or_else(|| format!("the entities of chunk {x},{z} cannot be read").into())
    };
    list().or_else(|error| {
        // As a load of it: a damaged record has no entities, and any other that does not read stays as it is.
        let damaged =
            damaged_entities::mark_damage(target.root, target.cache, target.damaged, (x, z));
        damaged?.then(Vec::new).ok_or(error)
    })
}

/// Select each UUID once, keeping riders attached when their vehicle also moves.
fn take_entities(trees: impl IntoIterator<Item = Tag>, wanted: &mut HashSet<Uuid>) -> Vec<Tag> {
    let mut moved = Vec::new();
    for tree in trees {
        let root = filter_tree(
            tree,
            &mut |uuid| uuid.is_some_and(|id| wanted.remove(&id)),
            &mut moved,
            &mut Vec::new(),
        );
        moved.extend(root);
        if wanted.is_empty() {
            break;
        }
    }
    moved
}

/// A failed destination has no copy of a moved entity. Put only those entities back
/// alongside the source's new arrivals. Keep both intended records pending so a retry
/// removes the fallback as well. A successful transfer needs no cleanup write.
pub(super) fn restore_transfers<'a>(
    target: &Target<'_>,
    backend: Option<&dyn Backend>,
    records: impl Iterator<Item = (Key, &'a Record)> + Clone,
    changes: impl Iterator<Item = (Key, &'a HashSet<Uuid>, &'a HashSet<Uuid>)>,
    failures: &mut WriteFailures,
) {
    if !records
        .clone()
        .any(|(_, record)| matches!(record, Record::Limbo(..)))
    {
        return;
    }
    // An empty barrier job can retry the source before the failed additions
    // are resubmitted. Those UUIDs still need their fallback during the gap.
    let mut edits = target
        .edits
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .unwritten();
    // Registered drops after recovery. Apply this job's removals now so a
    // picked-up item cannot be restored for a superseded failed addition.
    let mut missing = HashSet::new();
    for (key, lost, got) in changes {
        if let Some(earlier) = edits.get_mut(&key) {
            earlier.retain(|id| !lost.contains(id));
        }
        missing.extend(got.iter().copied());
    }
    missing.extend(edits.into_values().flatten());
    // A reloaded source can be saved on its own while the destination is
    // still waiting in the rejected queue. This batch wins for keys it covers.
    let pending = target.outstanding.pending_destinations(target.queue);
    if failures.records.is_empty() && pending.is_empty() && missing.is_empty() {
        return;
    }
    if !pending.is_empty() {
        let current: HashSet<_> = records.clone().map(|(key, _)| key).collect();
        for (key, record) in pending {
            if !current.contains(&key)
                && let Some(tag) = record.tag()
                && let Some(Tag::List(entities)) = tag.tag.get("Entities")
            {
                for tree in entities {
                    tree_uuids(tree, &mut missing);
                }
            }
        }
    }
    // A repaired column can retain a stored copy of an entity that is also
    // in the failed record. Never restore one that was written successfully.
    let mut saved = HashSet::new();
    for (key, record) in records.clone() {
        if let Some(tag) = record.tag()
            && let Some(Tag::List(entities)) = tag.tag.get("Entities")
        {
            let ids = if failures.records.contains_key(&key) {
                &mut missing
            } else {
                &mut saved
            };
            for tree in entities {
                tree_uuids(tree, ids);
            }
        }
    }
    missing.retain(|uuid| !saved.contains(uuid));
    let mut restore = Vec::new();
    for (key, record) in records {
        let Record::Limbo(full, old, current) = record else {
            continue;
        };
        if failures.records.contains_key(&key) {
            continue;
        }
        if missing.is_empty() {
            break;
        }
        let moved = take_entities(old.trees.iter().cloned(), &mut missing);
        if !moved.is_empty() {
            let mut entities = match full {
                Some(tag) => {
                    let Some(entities) = record_entities(&tag.tag) else {
                        continue;
                    };
                    entities
                }
                None => Vec::new(),
            };
            let mut snapshot = EntitySnapshot {
                live: current.clone(),
                ..Default::default()
            };
            snapshot.live.extend(&old.data.subset(&moved));
            entities.extend(moved);
            restore.push((key, snapshot.record(key, entities)));
        }
    }
    let batch: Vec<_> = restore.iter().map(|(key, record)| (*key, record)).collect();
    write_region_batch(
        target.root,
        target.cache,
        "entities",
        backend,
        &batch,
        failures,
    );
    for (key, _) in restore {
        if !failures.records.contains_key(&key) {
            target
                .records
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(key);
            failures.deferred.insert(key);
            failures.reject("entities", key, "waiting for a moved entity's destination");
        }
    }
}

/// Gives back the chunks whose record is not on the disk, with why.
fn write_entity_records(
    target: &Target<'_>,
    sequence: u64,
    records: &[(Key, Record)],
    transfers: bool,
) -> WriteFailures {
    if records.is_empty() {
        return WriteFailures::default();
    }
    let mut failures = WriteFailures {
        whole_files: true,
        ..Default::default()
    };
    let mut batch: Vec<_> = records.iter().map(|(key, record)| (*key, record)).collect();
    batch.retain(|&(key, _)| {
        damaged_entities::keep_copy(target.root, target.cache, target.damaged, key)
            .map_err(|error| failures.reject("entities", key, error))
            .is_ok()
    });
    // A record that could not be copied holds back its file as well.
    let spoiled: HashSet<Key> = (failures.records.keys())
        .map(|&(x, z)| (x >> 5, z >> 5))
        .collect();
    batch.retain(|&((x, z), _)| {
        let held = spoiled.contains(&(x >> 5, z >> 5));
        if held {
            failures.reject(
                "entities",
                (x, z),
                "another record of its file cannot be written",
            );
        }
        !held
    });
    write_region_batch(
        target.root,
        target.cache,
        "entities",
        None,
        &batch,
        &mut failures,
    );
    // Recovery needs the per-file result, including successful writes in
    // other regions. Never discard that information before the gain phase.
    if !transfers && let Some(error) = failures.batch.take() {
        failures.fail(records.iter().map(|(key, _)| *key), error);
    }
    // A newer whole record marks itself present at registration. Keep its
    // mark even if this earlier edit has just erased the record on disk.
    let pending = target.queue.lock().unwrap_or_else(|e| e.into_inner());
    let mut present = target.records.lock().unwrap_or_else(|e| e.into_inner());
    for (key, record) in records {
        if failures.records.contains_key(key) {
            continue;
        }
        if record.deletes() {
            if pending
                .get(&(Folder::Entities, key.0, key.1))
                .is_none_or(|(at, _)| *at < sequence)
            {
                present.remove(key);
            }
        } else {
            present.insert(*key);
        }
    }
    failures
}

impl SaveDir {
    /// Whether [`Self::save_together`] works here: only region files can be changed in part.
    pub fn saves_together(&self) -> bool {
        self.backend.is_none()
    }

    /// Queues `job` as one write. Nothing is queued once `fence` is set, and `job` is forgotten then.
    /// A removal can overlap another region's whole save of the source chunk.
    /// Additions go only to chunks the submitting region holds.
    pub fn save_together(&self, job: Together, fence: Option<&AtomicBool>) -> Result<()> {
        self.save_together_with_data(job, fence, EntityData::default())
    }

    pub fn save_together_with_data(
        &self,
        mut job: Together,
        fence: Option<&AtomicBool>,
        data: EntityData,
    ) -> Result<()> {
        let _turn = self.together.lock().unwrap_or_else(|e| e.into_inner());
        let mut registered = self.register_edits_with_data(&job.entities, data);
        let write = (self.check_storage()).and_then(|()| self.nothing_to_write(fence));
        if write.is_err() && fence.is_some_and(|fence| fence.load(Ordering::Acquire)) {
            job.done = None;
            registered.refused();
        } else {
            registered.queued();
        }
        let mut write = write?;
        write.together = Some(Running::new(job, registered));
        self.submit(write)
    }

    fn nothing_to_write(&self, fence: Option<&AtomicBool>) -> Result<writes::Submission> {
        self.register_fenced_with_poi_and_callbacks(Folder::Entities, Vec::new(), Vec::new(), fence)
    }

    /// Before anything newer is queued: the records `entities` changes are not what is on the disk or in the queue.
    #[cfg(test)]
    fn register_edits(&self, entities: &HashMap<Key, EntityEdit>) -> Registered {
        self.register_edits_with_data(entities, EntityData::default())
    }

    fn register_edits_with_data(
        &self,
        entities: &HashMap<Key, EntityEdit>,
        live: EntityData,
    ) -> Registered {
        let chunks: HashMap<_, _> = (entities.iter())
            .map(|(key, edit)| (*key, (edit.remove.clone(), edit.added())))
            .collect();
        let copies: Vec<_> = (entities.iter())
            .map(|(key, edit)| (*key, Arc::new(edit.clone()), live.subset(&edit.add)))
            .collect();
        let _pending = self.pending.lock().unwrap_or_else(|e| e.into_inner());
        let mut edits = self.entity_edits.lock().unwrap_or_else(|e| e.into_inner());
        let sequence = self.sequence.fetch_add(1, Ordering::Relaxed);
        for (key, edit, data) in copies {
            let state = State::New;
            (edits.0.entry(key).or_default()).insert(sequence, Edit { edit, state, data });
        }
        Registered {
            live,
            edits: self.entity_edits.clone(),
            sequence,
            chunks,
            written: HashSet::new(),
        }
    }

    /// The entities a failed write should have put into a record and no later one did.
    pub fn unwritten_entities(&self) -> HashSet<Uuid> {
        let edits = self.entity_edits.lock().unwrap_or_else(|e| e.into_inner());
        edits.unwritten().into_values().flatten().collect()
    }

    /// Whether a record still has an entity a failed write should have taken out, or was not written whole: the next job
    /// does both.
    pub fn owes_records(&self) -> bool {
        if !self.outstanding.refused_entities().is_empty() {
            return true;
        }
        let edits = self.entity_edits.lock().unwrap_or_else(|e| e.into_inner());
        !edits.removed().is_empty()
    }

    /// As a level closes: what was refused and nobody loaded again since is written once more. With `wait`, what is
    /// being written now counts too. While an edit is still on its way nothing is written, as it may undo part of
    /// what was refused; the caller learns of that from [`Self::ensure_durable`].
    pub fn write_refused(&self, wait: bool) -> Result<()> {
        if wait {
            self.wait_for_saves_together(Duration::from_secs(60));
        }
        let _turn = self.together.lock().unwrap_or_else(|e| e.into_inner());
        let mut entities: HashMap<Key, EntityEdit> = HashMap::new();
        let edits = self.entity_edits.lock().unwrap_or_else(|e| e.into_inner());
        if (edits.0.values().flat_map(BTreeMap::values)).any(|edit| edit.state != State::Failed) {
            return Ok(());
        }
        let mut data = EntityData::default();
        for (key, edits) in &edits.0 {
            // No two of them have a say in the same entity.
            for failed in edits.values().filter(|edit| edit.state == State::Failed) {
                let edit = entities.entry(*key).or_default();
                edit.remove.extend(&failed.edit.remove);
                edit.add.extend(failed.edit.add.iter().cloned());
                data.extend(&failed.data);
            }
        }
        drop(edits);
        // Any job writes refused entity records again.
        let records = self.outstanding.refused_entities();
        if entities.is_empty() && records.is_empty() {
            return Ok(());
        }
        let registered = self.register_edits_with_data(&entities, data);
        let mut write = self.nothing_to_write(None)?;
        registered.queued();
        let job = Together {
            entities,
            apart: true,
            done: None,
        };
        write.together = Some(Running::new(job, registered));
        self.submit(write)
    }

    /// Once a region's fence is set: waits for what it queued before, up to `limit`. Its entities can be read
    /// again after that.
    pub fn wait_for_saves_together(&self, limit: Duration) -> bool {
        // Whatever is being queued right now is in the queue after this.
        let turn = self.together.lock();
        let (tell, done) = mpsc::channel();
        let job = Together {
            entities: HashMap::new(),
            apart: false,
            done: Some(Box::new(move |_| {
                let _ = tell.send(());
            })),
        };
        let write = writes::Submission {
            receipt: None,
            batch: (Folder::Entities, Vec::new()),
            poi: Vec::new(),
            reply: None,
            together: Some(Running::new(
                job,
                self.register_edits_with_data(&HashMap::new(), EntityData::default()),
            )),
        };
        let submitted = self.submit(write).is_ok();
        drop(turn);
        submitted && done.recv_timeout(limit).is_ok()
    }
}

/// Writes, and reads before an edit, that a test refuses.
#[cfg(any(test, feature = "test-failing-writes"))]
pub mod faults {
    use super::*;

    /// The kind of a read of stored entities.
    pub const READ: &str = "read entities";
    /// The kind of a write of one record; the fault gets its chunk instead of its region.
    pub const RECORD: &str = "write record";
    /// Asked before a region file is written, with the level's folder, the kind and the region: whether to refuse. It can
    /// wait.
    pub type Fault = Arc<dyn Fn(&Path, &str, Key) -> bool + Send + Sync>;
    static FAULTS: Mutex<Vec<(PathBuf, Fault)>> = Mutex::new(Vec::new());

    /// Asks `fault` before every write below `root`; `None` ends that.
    pub fn set(root: &Path, fault: Option<Fault>) {
        let mut faults = FAULTS.lock().unwrap();
        faults.retain(|(at, _)| at != root);
        faults.extend(fault.map(|fault| (root.to_owned(), fault)));
    }

    pub(crate) fn refused(root: &Path, folder: &str, file: Key) -> bool {
        let faults = FAULTS.lock().unwrap();
        let below = faults.iter().filter(|(at, _)| root.starts_with(at));
        let fault = below.max_by_key(|(at, _)| at.as_os_str().len());
        let fault = fault.map(|(_, fault)| fault.clone());
        drop(faults);
        fault.is_some_and(|fault| fault(root, folder, file))
    }
}

#[cfg(test)]
#[path = "together_tests.rs"]
mod tests;

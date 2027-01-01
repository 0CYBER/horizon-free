//! Horizon's far ring (docs/hosting.md), off by default: past a dedicated server's view distance, up to
//! its `max_view_distance`, each player is sent the chunks the world has saved. Nothing is generated, loaded or
//! ticked for them, and only their positions stay (the player's `sent_chunks`). The threads that read
//! them, and the bodies read, are the whole server's ([`pool`]): a ring is one hub's side of it. A
//! brake pulls the ring in while ticks run long and lets it out slowly once they are short again.

mod pool;

use super::{
    brake::{Brake, Pace},
    chunks::ChunkEncoder,
    terrain_view::{self, Faces, Neighbours, Rules},
};
use crate::world::World;
use crate::{
    biome::Biomes,
    fast_hash::FxHashMap,
    save::{FarRead, SaveDir, Unsaved},
};
use horizon_world::registry::BlockRegistry;
use std::{
    collections::VecDeque,
    sync::{Arc, atomic::Ordering},
    time::Instant,
};

/// The fewest queued columns a player's batch looks at before resuming at the next one on its next
/// tick (it looks further the more it needs). Waiting or missing chunks cannot block the rest of
/// the ring.
pub const LOOKS: usize = 64;

/// A level's place in `Far::levels`, and a chunk of it.
type ColumnKey = (usize, i32, i32);
type SavedBody = (Instant, Arc<[u8]>, Faces);
type Variants = FxHashMap<u64, SavedBody>;
fn protected_bytes((_, body, faces): &SavedBody) -> usize {
    body.len() + faces.bytes()
}

type ReadBody = (Vec<u8>, Option<Faces>);

/// What the readers read a level from.
pub struct Source {
    save: Arc<SaveDir>,
    /// The hub's encoder for the level, with caches of its own (`ChunkEncoder::detached`).
    encoder: ChunkEncoder,
}

/// Why a column read has no body.
#[derive(Clone, Copy, PartialEq)]
enum Empty {
    /// It was saved before it was finished.
    Unfinished,
    /// Not saved, or not readable just now.
    Unread,
}

/// Reads a saved chunk's body: the game's reads it with `SaveDir::read_far`, encoded by
/// `ChunkEncoder::body_alone`.
type ReadOne =
    Arc<dyn Fn(&Source, i32, i32, Option<&View>) -> Result<ReadBody, Empty> + Send + Sync>;
/// What the save doesn't hold of a column's region (`SaveDir::far_unsaved`), none when it can't say.
type FindUnsaved = Arc<dyn Fn(&Source, i32, i32) -> Option<Unsaved> + Send + Sync>;

struct Reader {
    read: ReadOne,
    unsaved: FindUnsaved,
}

struct View {
    rules: Arc<Rules>,
    neighbours: Neighbours,
}

struct Level {
    name: String,
    /// The level's id in the pool: the same for every ring reading the same save.
    id: u32,
    source: Arc<Source>,
    /// Bodies with blocks concealed, each for the terrain rules of one player: this ring's alone.
    protected: FxHashMap<(i32, i32), Variants>,
}

/// A far chunk as [`Far::saved`] finds it.
pub enum Saved {
    Body(Arc<[u8]>),
    /// The save has none to send: not sent.
    Missing,
    /// Being read, or to be asked for once there is room.
    Waiting,
}

pub struct Far {
    /// `max_view_distance`.
    pub max: i32,
    brake: Reach,
    levels: Vec<Level>,
    /// The level in place (`set_level`).
    here: Option<usize>,
    pool: Arc<pool::Pool>,
    /// This ring among the server's.
    id: u32,
    /// The player the batch being made is for, and the columns its list may hold.
    player: u32,
    window: usize,
    /// The batch is full: what is found from here on is read ahead, not taken.
    pub ahead: bool,
    /// Every protected body kept, oldest first (a later read of one leaves its entry behind).
    order: VecDeque<(ColumnKey, u64, Instant)>,
    bytes: usize,
}

impl Far {
    /// A far ring out to `max`, its readers decoding with the game's blocks and biomes.
    pub fn new(max: i32, registry: &BlockRegistry, biomes: Arc<Biomes>) -> Self {
        let registry = registry.clone();
        Self::start(
            max,
            Arc::new(move |source: &Source, x, z, view| {
                let chunk = match source.save.read_far(x, z, &registry, &biomes) {
                    FarRead::Full(chunk) => chunk,
                    FarRead::Unfinished => return Err(Empty::Unfinished),
                    FarRead::Unread => return Err(Empty::Unread),
                };
                Ok(match view {
                    Some(view) => {
                        let (body, faces) = source.encoder.terrain_body_alone(
                            &chunk,
                            &view.neighbours,
                            &view.rules,
                        );
                        (body, Some(faces))
                    }
                    None => (source.encoder.body_alone(&chunk), None),
                })
            }),
            Arc::new(|source, x, z| source.save.far_unsaved(x, z)),
        )
    }

    #[cfg(test)]
    pub(super) fn reading(
        max: i32,
        read_one: Arc<dyn Fn(&Source, i32, i32) -> Option<Vec<u8>> + Send + Sync>,
    ) -> Self {
        Self::start(
            max,
            Arc::new(move |source, x, z, _| {
                let body = read_one(source, x, z).ok_or(Empty::Unread)?;
                Ok((body, None))
            }),
            Arc::new(|_, _, _| None),
        )
    }

    fn start(max: i32, read: ReadOne, unsaved: FindUnsaved) -> Self {
        Self::with_pool(max, pool::Pool::start(Reader { read, unsaved }))
    }

    fn with_pool(max: i32, pool: Arc<pool::Pool>) -> Self {
        pool.rings.fetch_add(1, Ordering::Relaxed);
        Self {
            max,
            brake: Reach {
                limit: max,
                brake: Brake::default(),
            },
            levels: Vec::new(),
            here: None,
            id: pool.id(),
            pool,
            player: 0,
            window: usize::MAX,
            ahead: false,
            order: VecDeque::new(),
            bytes: 0,
        }
    }

    /// A ring with the same reach, for a region's hub: the same readers, bodies and budget.
    pub fn sibling(&self) -> Self {
        Self::with_pool(self.max, self.pool.clone())
    }

    /// The batch of the player on connection `conn` begins: the columns asked for from here on are
    /// listed for them, in the order asked, in place of what the last batch listed.
    pub fn serve(&mut self, conn: u32) {
        self.player = conn;
        self.window = usize::MAX;
        self.ahead = false;
        self.pool.serve((self.id, conn));
    }

    /// How many columns not sent yet the player's batch looks for, when their client takes `quota`
    /// chunks now: this batch's, and the next's, read while this one is on its way. Fewer when the
    /// bytes are short of that for every player.
    pub fn window(&mut self, quota: usize) -> usize {
        self.window = (2 * quota).min(self.pool.share());
        self.window
    }

    /// Whether the server has time to spare for more than vanilla's pace.
    pub fn spare(&self) -> bool {
        self.pool.spare()
    }

    #[cfg(test)]
    pub fn set_spare(&self, spare: bool) {
        self.pool.set_spare(spare);
    }

    /// How far the ring reaches now, the brake's: from the view distance up to `max`.
    pub fn limit(&self) -> i32 {
        self.brake.limit
    }

    /// The level the hub has in place, its saves, and the hub's encoder as set for it.
    pub fn set_level(&mut self, name: &str, save: &Arc<SaveDir>, encoder: &ChunkEncoder) {
        let source = || {
            Arc::new(Source {
                save: save.clone(),
                encoder: encoder.detached(),
            })
        };
        let i = match self.levels.iter().position(|l| l.name == name) {
            Some(i) if Arc::ptr_eq(&self.levels[i].source.save, save) => i,
            Some(i) => {
                // Another world's level of the same name.
                self.here = Some(i);
                self.forget_level();
                self.levels[i].id = self.pool.level(&save.root);
                self.levels[i].source = source();
                i
            }
            None => {
                self.levels.push(Level {
                    name: name.to_owned(),
                    id: self.pool.level(&save.root),
                    source: source(),
                    protected: Default::default(),
                });
                self.levels.len() - 1
            }
        };
        self.here = Some(i);
    }

    /// A saved chunk of the level in place, asking for it to be read when there is room.
    pub fn saved(&mut self, x: i32, z: i32) -> Saved {
        self.find_saved(x, z, 0, None, || None)
    }

    /// What the kept protected body of a saved column concealed (`Faces::saved`), none once it is gone.
    pub(super) fn concealed(&self, x: i32, z: i32, generation: u64) -> &[terrain_view::Concealed] {
        let Some(level) = self.here else {
            return &[];
        };
        self.levels[level]
            .protected
            .get(&(x, z))
            .and_then(|variants| variants.get(&generation))
            .map_or(&[], |(_, _, faces)| faces.concealed())
    }

    pub(super) fn saved_for_view(
        &mut self,
        x: i32,
        z: i32,
        rules: &Arc<Rules>,
        world: &World,
    ) -> Saved {
        self.find_saved(x, z, rules.generation, Some((world, rules)), || {
            Some(View {
                rules: rules.clone(),
                neighbours: terrain_view::neighbours(world, (x, z)),
            })
        })
    }

    fn find_saved(
        &mut self,
        x: i32,
        z: i32,
        generation: u64,
        world: Option<(&World, &Rules)>,
        view: impl FnOnce() -> Option<View>,
    ) -> Saved {
        let Some(level) = self.here else {
            return Saved::Missing;
        };
        let column = (self.levels[level].id, x, z);
        let variant = if generation == 0 {
            (0, 0)
        } else {
            (self.id, generation)
        };
        if generation == 0 {
            match self.pool.find(column, self.id, !self.ahead) {
                pool::Found::Body(body) => return Saved::Body(body),
                pool::Found::Missing => return Saved::Missing,
                pool::Found::Unread => {}
            }
        } else {
            match self.pool.claim(column, variant) {
                Some(Some((body, faces))) => self.keep((level, x, z), generation, body, faces),
                Some(None) => return Saved::Missing,
                None => {}
            }
            if let Some((at, body, faces)) = self.levels[level]
                .protected
                .get_mut(&(x, z))
                .and_then(|v| v.get_mut(&generation))
            {
                if at.elapsed() < pool::KEPT_FOR
                    && world.is_some_and(|(world, rules)| faces.current(world, rules, (x, z)))
                {
                    return Saved::Body(body.clone());
                }
                self.remove((level, x, z), generation);
            }
        }
        self.pool.want(
            (self.id, self.player),
            self.window,
            (column, variant),
            &self.levels[level].source,
            view,
        );
        Saved::Waiting
    }

    #[cfg(test)]
    pub(super) fn finish_reads(&mut self) {
        let deadline = Instant::now() + std::time::Duration::from_secs(5);
        while !self.pool.idle() {
            assert!(Instant::now() < deadline);
            std::thread::yield_now();
        }
    }

    /// Once a pass: the server's readers follow what it can spare (`Pool::step`).
    pub fn poll(&mut self) {
        self.pool.step();
    }

    fn keep(&mut self, column: ColumnKey, generation: u64, body: Arc<[u8]>, faces: Faces) {
        let (level, x, z) = column;
        let now = Instant::now();
        let saved = (now, body, faces);
        self.count(protected_bytes(&saved), 0);
        let old = self.levels[level]
            .protected
            .entry((x, z))
            .or_default()
            .insert(generation, saved);
        self.count(0, old.as_ref().map_or(0, protected_bytes));
        self.order.push_back((column, generation, now));
        // The newest stays, whatever the others hold.
        while self.order.len() > 1 && self.pool.protected.load(Ordering::Relaxed) > pool::BYTES / 2
        {
            self.drop_oldest();
        }
    }

    /// The protected bodies kept grew by `more` bytes and shrank by `less`.
    fn count(&mut self, more: usize, less: usize) {
        self.bytes = self.bytes + more - less;
        self.pool.protected.fetch_add(more, Ordering::Relaxed);
        self.pool.protected.fetch_sub(less, Ordering::Relaxed);
    }

    /// Lets go of the oldest protected body kept (none when there is none).
    fn drop_oldest(&mut self) {
        let Some(((level, x, z), generation, at)) = self.order.pop_front() else {
            return;
        };
        let kept = self.levels[level]
            .protected
            .get(&(x, z))
            .and_then(|v| v.get(&generation));
        if kept.is_some_and(|k| k.0 == at) {
            self.remove((level, x, z), generation);
        }
    }

    fn remove(&mut self, (level, x, z): ColumnKey, generation: u64) {
        let protected = &mut self.levels[level].protected;
        let Some(variants) = protected.get_mut(&(x, z)) else {
            return;
        };
        let body = variants.remove(&generation);
        if variants.is_empty() {
            protected.remove(&(x, z));
        }
        self.count(0, body.as_ref().map_or(0, protected_bytes));
    }

    /// A column of the level in place changed: what was read of it is out of date.
    pub fn changed(&mut self, x: i32, z: i32) {
        let Some(level) = self.here else {
            return;
        };
        if let Some(variants) = self.levels[level].protected.remove(&(x, z)) {
            self.count(0, variants.values().map(protected_bytes).sum());
        }
        self.pool.changed((self.levels[level].id, x, z));
    }

    /// The level in place has no players here: what changes in it goes unlogged (`tick_level`), so
    /// nothing read of it is kept, unless another ring's players are being sent it.
    pub fn forget_level(&mut self) {
        let Some(level) = self.here else {
            return;
        };
        let bytes = std::mem::take(&mut self.levels[level].protected)
            .values()
            .flat_map(|v| v.values())
            .map(protected_bytes)
            .sum();
        self.count(0, bytes);
        self.pool.forget(self.levels[level].id, self.id);
    }

    /// Let go of every level this ring read, its saves and what is queued to be read of them: a level's terrain
    /// is about to be removed, or the ring's game no longer holds a level. `set_level` takes one up again. A read
    /// already running ends by itself.
    pub fn release(&mut self) {
        for level in 0..self.levels.len() {
            let level = &self.levels[level];
            self.pool.release(level.id, self.id, &level.source);
        }
        self.count(0, self.bytes);
        self.here = None;
        self.levels.clear();
        self.order.clear();
    }

    /// Once a second, with the average tick (`Brake::step`); what was kept too long is let go.
    pub fn brake(&mut self, mspt: f64, view: i32) {
        self.brake.step(mspt, view, self.max);
        self.pool.report(mspt);
        while self
            .order
            .front()
            .is_some_and(|(.., at)| at.elapsed() >= pool::KEPT_FOR)
        {
            self.drop_oldest();
        }
    }
}

impl Drop for Far {
    fn drop(&mut self) {
        self.release();
        self.pool.leave(self.id);
        if self.pool.rings.fetch_sub(1, Ordering::Relaxed) == 1 {
            self.pool.stop();
        }
    }
}

/// How far the ring reaches, and the server's brake that moves it.
struct Reach {
    limit: i32,
    brake: Brake,
}

impl Reach {
    /// While the brake says in the ring pulls in by two chunks, never inside `view`; and out, it
    /// grows back by one chunk up to `max`.
    fn step(&mut self, mspt: f64, view: i32, max: i32) {
        match self.brake.step(mspt) {
            Pace::In => self.limit -= 2,
            Pace::Out => self.limit += 1,
            Pace::Hold => {}
        }
        self.limit = self.limit.min(max).max(view);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lan::brake::{CALM_SECONDS, GROW_EVERY};
    use crate::save::LevelShape;
    use horizon_protocol::registry::Builtin;
    use std::{
        sync::{Mutex, atomic::AtomicUsize},
        time::Duration,
    };

    #[test]
    fn the_brake_pulls_in_fast_and_lets_out_slowly() {
        let mut b = Reach {
            limit: 24,
            brake: Brake::default(),
        };
        let step = |b: &mut Reach, mspt| {
            b.step(mspt, 10, 24);
            b.limit
        };
        assert_eq!(step(&mut b, 60.0), 22);
        for _ in 0..10 {
            step(&mut b, 60.0);
        }
        // Never inside the view distance.
        assert_eq!(b.limit, 10);
        // Between the two marks it holds.
        for _ in 0..100 {
            assert_eq!(step(&mut b, 47.0), 10);
        }
        for _ in 0..CALM_SECONDS - 1 {
            assert_eq!(step(&mut b, 5.0), 10);
        }
        assert_eq!(step(&mut b, 5.0), 11);
        for _ in 0..GROW_EVERY - 1 {
            assert_eq!(step(&mut b, 5.0), 11);
        }
        assert_eq!(step(&mut b, 5.0), 12);
        // One long second starts the wait again.
        assert_eq!(step(&mut b, 55.0), 10);
        for _ in 0..CALM_SECONDS + 100 * GROW_EVERY {
            step(&mut b, 5.0);
        }
        assert_eq!(b.limit, 24);
    }

    /// Reads (x, z) as a body of x when x is even, none otherwise; counts them.
    pub(super) fn far(reads: Arc<AtomicUsize>) -> Far {
        far_reading(Arc::new(move |_: &Source, x, _| {
            reads.fetch_add(1, Ordering::Relaxed);
            (x % 2 == 0).then(|| vec![x as u8])
        }))
    }

    /// A far ring out to 16 over an empty overworld save, reading with `read_one`.
    fn far_reading(
        read_one: Arc<dyn Fn(&Source, i32, i32) -> Option<Vec<u8>> + Send + Sync>,
    ) -> Far {
        on_a_save(Far::reading(16, read_one))
    }

    fn on_a_save(mut far: Far) -> Far {
        let save = Arc::new(SaveDir::new(
            std::env::temp_dir().join("horizon-far-ring-test"),
            LevelShape::OVERWORLD,
        ));
        let encoder = ChunkEncoder::new(
            [(Arc::<str>::from("minecraft:air"), false)],
            &Builtin::default(),
            &[],
            &[],
        );
        far.set_level("overworld", &save, &encoder);
        far
    }

    /// `saved` until the read is in.
    fn read(far: &mut Far, x: i32, z: i32) -> Saved {
        for _ in 0..1000 {
            match far.saved(x, z) {
                Saved::Waiting => std::thread::sleep(Duration::from_millis(1)),
                done => return done,
            }
        }
        panic!("({x}, {z}) was never read");
    }

    #[test]
    fn reads_are_kept_until_their_column_changes() {
        let reads = Arc::new(AtomicUsize::new(0));
        let mut far = far(reads.clone());
        let count = || reads.load(Ordering::Relaxed);
        assert!(matches!(read(&mut far, 4, 1), Saved::Body(b) if *b == [4]));
        assert!(matches!(read(&mut far, 3, 1), Saved::Missing));
        assert_eq!(count(), 2);
        // Walking back: neither is read again.
        assert!(matches!(far.saved(4, 1), Saved::Body(_)));
        assert!(matches!(far.saved(3, 1), Saved::Missing));
        assert_eq!(count(), 2);
        // A block placed in it: read again.
        far.changed(4, 1);
        assert!(matches!(far.saved(4, 1), Saved::Waiting));
        assert!(matches!(read(&mut far, 4, 1), Saved::Body(_)));
        assert_eq!(count(), 3);
        // Nobody left in the level: nothing kept.
        far.forget_level();
        assert_eq!(far.pool.kept(), (0, 0));
    }

    /// A region's ring finds what another ring read: each column is read once for the server.
    #[test]
    fn rings_share_what_is_read() {
        let reads = Arc::new(AtomicUsize::new(0));
        let mut first = far(reads.clone());
        let mut region = first.sibling();
        let save = first.levels[0].source.save.clone();
        region.set_level("overworld", &save, &first.levels[0].source.encoder);
        assert!(matches!(read(&mut first, 4, 1), Saved::Body(_)));
        assert!(matches!(region.saved(4, 1), Saved::Body(_)));
        assert_eq!(reads.load(Ordering::Relaxed), 1);
        // The ring that read it has no players left; the other's still do.
        region.serve(1);
        region.window(1);
        let _ = region.saved(6, 1);
        first.forget_level();
        assert!(matches!(region.saved(4, 1), Saved::Body(_)));
    }

    /// A ring whose readers are held until the lock is let go, and the reads made.
    fn held(gate: &Arc<Mutex<()>>) -> (Far, Arc<Mutex<Vec<i32>>>) {
        let gate = gate.clone();
        let reads = Arc::new(Mutex::new(Vec::new()));
        let made = reads.clone();
        let far = far_reading(Arc::new(move |_: &Source, x, _| {
            made.lock().unwrap().push(x);
            drop(gate.lock());
            Some(vec![0])
        }));
        (far, reads)
    }

    /// Asks for `count` chunks along x from `from`.
    pub(super) fn ask(far: &mut Far, from: i32, count: i32) {
        for x in from..from + count {
            let _ = far.saved(x, 0);
        }
    }

    /// A level let go before its terrain is removed, by a region's ring that goes on or one that is dropped: what
    /// is being read of it is not kept, and what is only listed is not read.
    #[test]
    fn nothing_read_of_a_released_level_is_kept() {
        for dropped in [false, true] {
            let gate = Arc::new(Mutex::new(()));
            let held_reads = gate.lock().unwrap();
            let (mut far, reads) = held(&gate);
            let threads = far.pool.threads;
            let mut region = far.sibling();
            let source = &far.levels[0].source;
            region.set_level("overworld", &source.save, &source.encoder);
            region.serve(1);
            region.window(64);
            ask(&mut region, 0, threads as i32 + 5);
            while reads.lock().unwrap().len() < threads {
                std::thread::yield_now();
            }
            let region = if dropped {
                drop(region);
                None
            } else {
                region.release();
                Some(region)
            };
            far.release();
            drop(held_reads);
            far.finish_reads();
            assert_eq!(reads.lock().unwrap().len(), threads, "dropped {dropped}");
            assert_eq!(far.pool.kept(), (0, 0), "dropped {dropped}");
            drop(region);
        }
    }

    /// The readers take the players in turn, closest column first, and no count of reads stops
    /// a player listing everything its batches need.
    #[test]
    fn players_take_turns_and_lists_have_no_fixed_length() {
        let gate = Arc::new(Mutex::new(()));
        let held_reads = gate.lock().unwrap();
        let (mut far, reads) = held(&gate);
        // Holds every reader, so the lists are all in before the next read starts.
        far.serve(9);
        far.window(64);
        let threads = far.pool.threads;
        ask(&mut far, -100, threads as i32);
        while reads.lock().unwrap().len() < threads {
            std::thread::yield_now();
        }
        for conn in [1, 2] {
            far.serve(conn);
            assert_eq!(far.window(300), 600);
            ask(&mut far, conn as i32 * 1000, 600);
        }
        drop(held_reads);
        far.finish_reads();
        let reads = reads.lock().unwrap();
        let made = &reads[threads..];
        assert_eq!(made.len(), 1200);
        // A reader can log late. At most the other readers took a turn without logging yet.
        for (i, &x) in made.iter().enumerate() {
            let column = (x % 1000) as usize;
            assert!(2 * column < i + threads, "{i}: {x}");
        }
    }

    #[test]
    fn reads_of_places_a_player_left_are_not_made() {
        let gate = Arc::new(Mutex::new(()));
        let held_reads = gate.lock().unwrap();
        let (mut far, reads) = held(&gate);
        far.serve(1);
        far.window(64);
        ask(&mut far, 0, 128);
        // Its next batch, somewhere else.
        far.serve(1);
        far.window(64);
        ask(&mut far, 500, 1);
        drop(held_reads);
        far.finish_reads();
        let reads = reads.lock().unwrap();
        // Only those a reader had already started, and the one asked for since.
        assert!(reads.len() <= far.pool.threads + 1);
        assert!(reads.contains(&500));
    }

    #[test]
    fn a_missing_chunk_is_looked_for_again_after_a_while() {
        let reads = Arc::new(AtomicUsize::new(0));
        let mut far = far(reads.clone());
        assert!(matches!(read(&mut far, 3, 1), Saved::Missing));
        far.pool.age(pool::MISSING_FOR);
        assert!(matches!(read(&mut far, 3, 1), Saved::Missing));
        assert_eq!(reads.load(Ordering::Relaxed), 2);
    }

    /// One look at a region's header answers for every column it doesn't hold. A saved column that is not finished
    /// is read once, and again only after the region was written; one that could not be read is tried again.
    #[test]
    fn a_region_is_asked_once_for_all_it_does_not_hold() {
        let reads = Arc::new(Mutex::new(Vec::new()));
        let looks = Arc::new(AtomicUsize::new(0));
        let revision = Arc::new(AtomicUsize::new(0));
        let (made, looked, written) = (reads.clone(), looks.clone(), revision.clone());
        // The save holds the columns at z 0: those at even x are full, at 3 not finished, at 1 unreadable.
        let mut far = on_a_save(Far::start(
            16,
            Arc::new(move |_, x, _, _| {
                made.lock().unwrap().push(x);
                match x % 4 {
                    0 | 2 => Ok((vec![x as u8], None)),
                    3 => Err(Empty::Unfinished),
                    _ => Err(Empty::Unread),
                }
            }),
            Arc::new(move |_, _, _| {
                looked.fetch_add(1, Ordering::Relaxed);
                let mut unsaved = [u64::MAX; 16];
                unsaved[0] &= !u64::from(u32::MAX);
                Some(Unsaved {
                    revision: written.load(Ordering::Relaxed) as u64,
                    unsaved,
                    queued: [0; 16],
                })
            }),
        ));
        let reads = || std::mem::take(&mut *reads.lock().unwrap());
        for z in 1..32 {
            assert!(matches!(read(&mut far, 3, z), Saved::Missing));
        }
        assert_eq!((looks.load(Ordering::Relaxed), reads()), (1, vec![]));
        assert!(matches!(read(&mut far, 4, 0), Saved::Body(_)));
        assert!(matches!(read(&mut far, 3, 0), Saved::Missing));
        assert!(matches!(read(&mut far, 1, 0), Saved::Missing));
        assert_eq!(reads(), [4, 3, 1]);
        far.pool.age(pool::MISSING_FOR);
        assert!(matches!(read(&mut far, 3, 0), Saved::Missing));
        assert_eq!((looks.load(Ordering::Relaxed), reads()), (2, vec![]));
        assert!(matches!(read(&mut far, 1, 0), Saved::Missing));
        assert_eq!(reads(), [1]);
        revision.store(1, Ordering::Relaxed);
        far.pool.age(pool::MISSING_FOR);
        assert!(matches!(read(&mut far, 3, 0), Saved::Missing));
        assert_eq!((looks.load(Ordering::Relaxed), reads()), (3, vec![3]));
    }

    /// A column found unfinished by a read that began before its region was written is not held to be unfinished in
    /// the written one: it runs out, and is read again.
    #[test]
    fn an_unfinished_read_from_before_a_write_is_tried_again() {
        let revision = Arc::new(AtomicUsize::new(0));
        let (at, read_at) = (revision.clone(), revision.clone());
        let gate = Arc::new(Mutex::new(()));
        let (held, started) = (gate.clone(), Arc::new(AtomicUsize::new(0)));
        let begun = started.clone();
        let mut far = on_a_save(Far::start(
            16,
            Arc::new(move |_, x, _, _| {
                let finished = read_at.load(Ordering::Relaxed) > 0 || x != 0;
                if x == 0 {
                    begun.fetch_add(1, Ordering::Relaxed);
                    drop(held.lock());
                }
                finished.then(|| (vec![1], None)).ok_or(Empty::Unfinished)
            }),
            Arc::new(move |_, _, _| {
                Some(Unsaved {
                    revision: at.load(Ordering::Relaxed) as u64,
                    unsaved: [0; 16],
                    queued: [0; 16],
                })
            }),
        ));
        let holding = gate.lock().unwrap();
        assert!(matches!(far.saved(0, 0), Saved::Waiting));
        while started.load(Ordering::Relaxed) == 0 {
            std::thread::yield_now();
        }
        // The region is written, and looked at again for another column, while the read goes on.
        revision.store(1, Ordering::Relaxed);
        far.pool.age(pool::MISSING_FOR);
        assert!(matches!(read(&mut far, 1, 0), Saved::Body(_)));
        drop(holding);
        assert!(matches!(read(&mut far, 0, 0), Saved::Missing));
        far.pool.age(pool::MISSING_FOR);
        assert!(matches!(read(&mut far, 0, 0), Saved::Body(_)));
    }

    /// The readers can enter a wasm mod (a block entity's update tag): they run on the guest stack.
    #[test]
    fn readers_run_on_the_guest_stack() {
        let mut far = far_reading(Arc::new(|_: &Source, x, _| {
            horizon_guest_stack::check_current()
                .is_ok()
                .then(|| vec![x as u8])
        }));
        assert!(matches!(read(&mut far, 2, 0), Saved::Body(b) if *b == [2]));
    }

    /// A read that a change overtook is not kept.
    #[test]
    fn a_read_overtaken_by_a_change_is_dropped() {
        let gate = Arc::new(Mutex::new(()));
        let held_reads = gate.lock().unwrap();
        let (mut far, reads) = held(&gate);
        assert!(matches!(far.saved(6, 0), Saved::Waiting));
        while reads.lock().unwrap().is_empty() {
            std::thread::yield_now();
        }
        far.changed(6, 0);
        drop(held_reads);
        far.finish_reads();
        assert_eq!(far.pool.kept(), (0, 0));
        assert!(matches!(read(&mut far, 6, 0), Saved::Body(_)));
    }
}

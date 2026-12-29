//! What a level holds besides its chunks and entities, and which game of the server owns each part of it with
//! regions on (docs/hosting.md, "Shared level data"):
//!
//! - **a raid** belongs to the game that owns the section of its centre: a region, or the server's game for a
//!   village no region holds. The region keeps the raid's area whole ([`RAID_ANCHOR`] chunks around the centre: the
//!   96 blocks a raid finds its players in and the 112 it keeps its raiders in), so its waves, raiders, heroes and
//!   bar are all its own; a region that reaches into that area merges with it. A raid whose centre a region no
//!   longer owns goes back to the server's game, which sends it, as a task, to the region that owns that ground
//!   next. Raid ids come from one counter per level, so two regions never number two raids alike;
//! - **the End's dragon fight** belongs to the game that owns the island's centre, kept whole ([`FIGHT_ANCHOR`]
//!   chunks, the 192 blocks `EnderDragonFight.validPlayer` reaches) while the dragon lives or a respawn runs. The
//!   region that owns it ticks the fight, the dragon, its crystals and breath on its own thread; every other game of
//!   the End holds a fight marked as elsewhere, which neither ticks nor writes. Any other dragon goes with the
//!   ground it stands in, as every entity does;
//! - **the raids file** (`raids.dat`) is written by whichever game saves its raids, from every game's last copy
//!   under one lock, so no save drops a raid another region holds.
//!
//! Maps are the level's one table, each map behind its own lock (`game/blocks/maps/store.rs`). Points of interest,
//! village data and lightning are read from the chunks a region holds. Every section next to a ticking one is its
//! region's (`searches_stay_in_the_region` in regions.rs's tests), so what vanilla looks up within 64 blocks of a
//! ticking chunk (job sites, beds, meeting points, `isVillage`) is all the region's own. A search that reaches
//! further, a lightning rod's 128 blocks or `/locate poi`'s 256, sees only the chunks of its region
//! (docs/hosting.md). Structure lookups read the shared generator; an exploration map's search holds one lock from
//! its check to the reference it adds (`VanillaTerrain::locate_for_map`). The world border is the global tick's.
use super::Dim;
use super::Game;
use super::region_map::RegionId;
use super::region_tasks::SERVER;
use horizon_client::raid::Raids;
use horizon_core::fast_hash::FxHashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};

/// Chunks around a raid's centre that stay in one region: 128 blocks, past `Raid`'s 96-block player range and
/// its 112-block hold on its raiders.
pub(super) const RAID_ANCHOR: i32 = 8;
/// Chunks around the End's centre that stay in one region while the fight runs: `EnderDragonFight.validPlayer`'s
/// 192 blocks.
pub(super) const FIGHT_ANCHOR: i32 = 12;
/// Chunks around a forced chunk (`/forceload` or a mod's forced ticket) that stay in one region: its 1-chunk
/// block-ticking ring plus one full region section (`1 << SECTION_SHIFT` chunks), so every section overlapping
/// its 3×3 block-ticking (and 1×1 entity-ticking) footprint has all eight neighbour sections owned by the same
/// region and is never paused by [`Game::pause_border_sections`], and its 5×5 `FULL` ring stays whole.
pub(super) const FORCED_ANCHOR: i32 = 1 + (1 << super::regions::SECTION_SHIFT);

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// The chunk of a block position.
fn chunk_of(p: [i32; 3]) -> (i32, i32) {
    (p[0] >> 4, p[2] >> 4)
}

/// What a game gave up because it no longer owns the ground under it, for the server's game to take.
#[derive(Default)]
struct Homecoming {
    raids: Vec<Raids>,
    fight: Option<FightMove>,
}

/// The End's fight on its way from one game to another, with its dragon.
pub(super) struct FightMove {
    fight: super::dragon::Fight,
    dragon: Option<super::dragon::Dragon>,
    memory: Vec<(u32, DragonMemory)>,
    pending_gateways: Vec<[i32; 3]>,
}

/// What a game keeps of one of the dragon's ids besides the dragon.
#[derive(Default)]
struct DragonMemory {
    uuid: Option<[i32; 4]>,
    raw: Option<horizon_core::nbt::Tag>,
    custom: Option<std::sync::Arc<horizon_core::nbt::SavedTag>>,
    attached: Option<horizon_mod_runtime::attachments::Attachments>,
    live: Option<String>,
}

/// In-memory ownership and recovery epoch for each level's End dragon fight.
/// Never held across disk I/O so watchdog recovery cannot block on a stalled writer.
#[derive(Default)]
struct FightState {
    holders: FxHashMap<Dim, RegionId>,
    /// Incremented whenever watchdog recovery revokes fight ownership for a dimension so any
    /// already-queued commit from an abandoned worker fails its commit-time epoch check.
    epochs: FxHashMap<Dim, u64>,
}

struct FightWriteJob {
    dim: Dim,
    path: PathBuf,
    tag: horizon_core::nbt::Tag,
    fence: Option<Arc<AtomicBool>>,
    expected_epoch: u64,
    reply: mpsc::SyncSender<bool>,
}

/// Single-threaded fenced save coordinator for `ender_dragon_fight.dat`: serializes commits and
/// re-checks both region abandonment and the recovery epoch before staging and before rename,
/// without holding `fight_holders` across disk I/O.
struct FightWriter {
    sender: Option<mpsc::Sender<FightWriteJob>>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl FightWriter {
    fn spawn(state: Arc<Mutex<FightState>>) -> Self {
        let (tx, rx) = mpsc::channel::<FightWriteJob>();
        let thread = std::thread::Builder::new()
            .name("horizon-fight-writer".into())
            .spawn(move || {
                while let Ok(job) = rx.recv() {
                    let allow_commit = || {
                        if job
                            .fence
                            .as_deref()
                            .is_some_and(|abandoned| abandoned.load(Ordering::Acquire))
                        {
                            return false;
                        }
                        let guard = lock(&state);
                        guard.epochs.get(&job.dim).copied().unwrap_or(0) == job.expected_epoch
                    };
                    let ok = horizon_client::save::write_dat_fenced(
                        &job.path,
                        job.tag,
                        false,
                        allow_commit,
                    )
                    .unwrap_or(false);
                    let _ = job.reply.send(ok);
                }
            })
            .expect("spawn horizon-fight-writer");
        Self {
            sender: Some(tx),
            thread: Some(thread),
        }
    }
}

impl Drop for FightWriter {
    fn drop(&mut self) {
        self.sender.take();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// What every game of a server shares of the level's own data with regions on.
#[derive(Default)]
pub(super) struct SharedLevelData {
    /// Each level's last raid id handed out.
    raid_ids: Mutex<FxHashMap<Dim, i32>>,
    /// Each game's raids as it last told them, by level and game ([`SERVER`] for the server's): what a save of
    /// `raids.dat` writes. Held while the file is written, so two saves never interleave.
    raid_copies: Mutex<FxHashMap<(Dim, RegionId), Raids>>,
    /// The region that holds each level's dragon fight and its recovery epoch: pure in-memory
    /// state (never held across disk I/O) so watchdog recovery never waits on a stalled writer.
    fight_holders: Arc<Mutex<FightState>>,
    /// Dedicated fenced save coordinator for `ender_dragon_fight.dat` writes.
    fight_writer: Mutex<Option<FightWriter>>,
    /// What regions gave up, by level.
    home: Mutex<FxHashMap<Dim, Homecoming>>,
}

impl SharedLevelData {
    /// The id the next raid of `dim` takes: past every id handed out, and past `local` (the game's own next id).
    pub(super) fn next_raid_id(&self, dim: Dim, local: i32) -> i32 {
        let mut ids = lock(&self.raid_ids);
        let last = ids.entry(dim).or_insert(local);
        *last = (*last).max(local) + 1;
        *last
    }

    fn commit_fight_write(
        &self,
        dim: Dim,
        path: PathBuf,
        tag: horizon_core::nbt::Tag,
        fence: Option<Arc<AtomicBool>>,
        expected_epoch: u64,
    ) -> bool {
        let sender = {
            let mut slot = lock(&self.fight_writer);
            slot.get_or_insert_with(|| FightWriter::spawn(Arc::clone(&self.fight_holders)))
                .sender
                .as_ref()
                .expect("fight writer alive")
                .clone()
        };
        let (reply_tx, reply_rx) = mpsc::sync_channel(1);
        if sender
            .send(FightWriteJob {
                dim,
                path,
                tag,
                fence,
                expected_epoch,
                reply: reply_tx,
            })
            .is_err()
        {
            return false;
        }
        reply_rx.recv().unwrap_or(false)
    }
}

impl Game<'_> {
    /// Whether this game shares the level's data with other games: it is a region's, or the level in place has
    /// regions out.
    pub(super) fn shares_level_data(&self) -> bool {
        self.region_id().is_some() || (!self.regions.worker && self.level_has_residents(self.dim))
    }

    /// The key this game's copies are kept under.
    fn level_data_key(&self) -> (Dim, RegionId) {
        (self.dim, self.region_id().unwrap_or(SERVER))
    }

    /// The areas this game must keep whole in one region: each raid whose centre it holds, the End's island
    /// while it holds a fight that runs, and each forced chunk's ticking footprint and non-pause border. As
    /// (chunk, radius in chunks) for [`super::regions::Regions::with_anchors`].
    pub(super) fn level_anchors(&self) -> Vec<((i32, i32), i32)> {
        let mut out = Vec::new();
        if self.raiding.raids_in(self.dim) {
            for raid in self.raiding.raids.map.values() {
                let c = chunk_of(raid.center);
                if !raid.is_stopped() && self.world.chunks.get(&c).is_some() {
                    out.push((c, RAID_ANCHOR));
                }
            }
        }
        if self.dimension_type().has_ender_dragon_fight && self.fight.keeps_arena_whole() {
            out.push(((0, 0), FIGHT_ANCHOR));
        }
        if let Some(link) = &self.regions.link {
            link.shared
                .extend_forced_anchors(&self.streaming.forced, &mut out);
        } else {
            for &c in &self.streaming.forced {
                out.push((c, FORCED_ANCHOR));
            }
        }
        out
    }

    /// Lends region game `w` what of the level this game holds on ground `owns` gives it: the raids centred
    /// there and the End's fight if the island is. A region game of the End that is not given the fight holds one
    /// marked as elsewhere: `w` is a spare, or came home and gave back what it held, so the fight it has is none of
    /// the level's.
    pub(super) fn lend_level_owned(&mut self, w: &mut Game<'_>, owns: &dyn Fn((i32, i32)) -> bool) {
        // The level's raids read from its file first: a region never writes `raids.dat` without the raids in it,
        // nor numbers a raid from an id the file already has.
        self.load_raids();
        w.raiding.raids.next_id = w.raiding.raids.next_id.max(self.raiding.raids.next_id);
        if self.raiding.raids_in(self.dim) {
            let mine = self
                .raiding
                .raids
                .split_off(|_, r| owns(chunk_of(r.center)));
            if !mine.map.is_empty() {
                w.raiding.raids.absorb(mine);
            }
        }
        if self.dimension_type().has_ender_dragon_fight {
            if !self.fight.is_elsewhere() && owns((0, 0)) {
                self.load_fight();
                let moving = self.take_fight_out();
                w.put_fight_in(moving);
            } else {
                // A game as made holds a blank fight, which would pass for the level's: the real one offered to
                // it was sent back, and the blank one made a new dragon.
                w.fight = super::dragon::Fight::elsewhere();
            }
        }
        self.post_raids_copy();
        w.post_raids_copy();
    }

    /// Region game `w`'s raids and fight back in this game: `w` came home, or merged into this one.
    pub(super) fn take_level_owned_back(&mut self, w: &mut Game<'_>) {
        // The server keeps the End's fight across level swaps. A fresh Overworld
        // worker's default fight must not take ownership while the island is away.
        if w.dimension_type().has_ender_dragon_fight && w.holds_fight() && !self.holds_fight() {
            let moving = w.take_fight_out();
            self.put_fight_in(moving);
        }
        let key = w.level_data_key();
        lock(&self.regions.global.data.raid_copies).remove(&key);
        self.post_raids_copy();
    }

    /// Whether this game holds the End's fight (loaded or not yet read).
    pub(super) fn holds_fight(&self) -> bool {
        !self.fight.is_elsewhere()
    }

    /// The fight and its dragon out of this game, which then holds a fight marked as elsewhere.
    pub(super) fn take_fight_out(&mut self) -> FightMove {
        let own = self.fight.dragon_uuid;
        let fight = std::mem::replace(&mut self.fight, super::dragon::Fight::elsewhere());
        let uuids = &self.persist.uuids;
        let dragon = self
            .dragon
            .extract_if(|d| own.is_some() && uuids.get(&d.id).copied() == own)
            .pop();
        let mut memory = Vec::new();
        if let Some(d) = &dragon
            && d.id != 0
        {
            for id in d.id..=d.id.saturating_add(8) {
                let live = self
                    .persist
                    .live
                    .binary_search_by_key(&id, |entry| entry.0)
                    .ok()
                    .map(|i| self.persist.live.remove(i).1);
                memory.push((
                    id,
                    DragonMemory {
                        uuid: self.persist.uuids.remove(&id),
                        raw: self.persist.raw.remove(&id),
                        custom: self.persist.custom.remove(&id),
                        attached: self.entity_attachments.remove(&id),
                        live,
                    },
                ));
            }
        }
        let pending_gateways = std::mem::take(&mut self.end.pending_gateways);
        FightMove {
            fight,
            dragon,
            memory,
            pending_gateways,
        }
    }

    /// The fight and its dragon into this game.
    pub(super) fn put_fight_in(&mut self, moving: FightMove) {
        self.fight = moving.fight;
        for (id, m) in moving.memory {
            if let Some(u) = m.uuid {
                self.persist.uuids.insert(id, u);
            }
            if let Some(t) = m.raw {
                self.persist.raw.insert(id, t);
            }
            if let Some(t) = m.custom {
                self.persist.custom.insert(id, t);
            }
            if let Some(a) = m.attached {
                self.entity_attachments.insert(id, a);
            }
            if let Some(kind) = m.live
                && let Err(i) = self.persist.live.binary_search_by_key(&id, |entry| entry.0)
            {
                self.persist.live.insert(i, (id, kind, true));
            }
        }
        if let Some(d) = moving.dragon {
            let unannounced = d.id == 0
                || self
                    .persist
                    .live
                    .binary_search_by_key(&d.id, |entry| entry.0)
                    .is_err();
            if unannounced && d.join.is_joined() {
                self.persist.joined_seq = self.persist.joined_seq.min(d.join.saturating_prev());
            }
            self.dragon.push(d);
        }
        for pos in moving.pending_gateways {
            if !self.end.pending_gateways.contains(&pos) {
                self.end.pending_gateways.push(pos);
            }
        }
    }

    /// The end of a region's topology pass: what it holds on ground it no longer owns goes to the server's game.
    pub(super) fn send_level_owned_home(&mut self) {
        let Some(id) = self.region_id() else {
            return;
        };
        let area = &self.regions.area;
        let owned = |c: (i32, i32)| {
            area.contains_key(&(
                c.0 >> super::regions::SECTION_SHIFT,
                c.1 >> super::regions::SECTION_SHIFT,
            ))
        };
        let raids = if self.raiding.raids_in(self.dim) {
            self.raiding
                .raids
                .split_off(|_, r| !owned(chunk_of(r.center)))
        } else {
            Raids::default()
        };
        let fight =
            (self.dimension_type().has_ender_dragon_fight && self.holds_fight() && !owned((0, 0)))
                .then(|| self.take_fight_out());
        if raids.map.is_empty() && fight.is_none() {
            return;
        }
        log::info!(
            "regions: region {id} gives {} raids{} back to the server",
            raids.map.len(),
            if fight.is_some() {
                " and the dragon fight"
            } else {
                ""
            }
        );
        let global = std::sync::Arc::clone(&self.regions.global);
        {
            let mut home = lock(&global.data.home);
            // The server's game has taken them over.
            if self.region_abandoned() {
                return;
            }
            let h = home.entry(self.dim).or_default();
            if !raids.map.is_empty() {
                h.raids.push(raids);
            }
            if let Some(f) = fight {
                h.fight = Some(f);
            }
        }
        self.post_raids_copy();
    }

    /// What regions of the level in place gave up to the server's game, taken in.
    pub(super) fn take_in_level_owned(&mut self) {
        let global = std::sync::Arc::clone(&self.regions.global);
        let back = lock(&global.data.home).remove(&self.dim);
        if let Some(back) = back {
            for raids in back.raids {
                self.raiding.raids.absorb(raids);
            }
            if let Some(f) = back.fight {
                self.put_fight_in(f);
            }
            self.post_raids_copy();
        }
    }

    /// Every dimension that currently has raids or a dragon fight returned to `global.data.home`.
    pub(super) fn level_owned_home_dims(&self) -> Vec<Dim> {
        lock(&self.regions.global.data.home)
            .keys()
            .copied()
            .collect()
    }

    #[cfg(test)]
    pub(super) fn push_returned_raids_for_test(&self, dim: Dim, raids: Raids) {
        lock(&self.regions.global.data.home)
            .entry(dim)
            .or_default()
            .raids
            .push(raids);
    }

    /// The server's turn with the regions of the level in place: it takes in what they gave up, then sends each raid
    /// and the fight it holds on ground a region owns to that region, as a task its next tick runs.
    pub(super) fn offer_level_owned(&mut self, shared: &super::regions::SetShared) {
        self.take_in_level_owned();
        let owner = |c: (i32, i32)| shared.map.owner_of_chunk(c).map(|o| o.id);
        if self.raiding.raids_in(self.dim) && !self.raiding.raids.map.is_empty() {
            let mut by_region: FxHashMap<RegionId, Vec<i32>> = FxHashMap::default();
            for (&id, raid) in &self.raiding.raids.map {
                if let Some(r) = owner(chunk_of(raid.center)) {
                    by_region.entry(r).or_default().push(id);
                }
            }
            let dim = self.dim;
            for (region, ids) in by_region {
                let raids = self.raiding.raids.split_off(|id, _| ids.contains(&id));
                self.regions.tasks.region(
                    region,
                    move |g| {
                        // As with the fight below: the server's game, which may have another level in place.
                        if g.dim != dim {
                            let global = std::sync::Arc::clone(&g.regions.global);
                            let mut home = lock(&global.data.home);
                            home.entry(dim).or_default().raids.push(raids);
                            return;
                        }
                        g.raiding.raids.absorb(raids);
                        g.post_raids_copy();
                    },
                    self.regions.abandoned.as_deref(),
                );
            }
            self.post_raids_copy();
        }
        if self.dimension_type().has_ender_dragon_fight
            && self.holds_fight()
            && let Some(region) = owner((0, 0))
        {
            self.load_fight();
            let moving = self.take_fight_out();
            let dim = self.dim;
            self.regions.tasks.region(
                region,
                move |g| {
                    // A region that ended before it ran this leaves it to the server's game, which may have another
                    // level in place then.
                    if g.dim != dim || g.holds_fight() {
                        // Two fights would be one too many: the one it has is kept, and this one goes back.
                        let global = std::sync::Arc::clone(&g.regions.global);
                        lock(&global.data.home).entry(dim).or_default().fight = Some(moving);
                    } else {
                        g.put_fight_in(moving);
                    }
                },
                self.regions.abandoned.as_deref(),
            );
        }
    }

    /// The end of a region's tick: its raids as they are now, and whether it holds the End's fight, are told to
    /// the shared data. The watchdog gives them to the server's game when it lets the region go
    /// ([`Self::recover_level_owned`]), whatever state the region's game was left in.
    pub(super) fn post_level_owned_copies(&self) {
        let Some(id) = self.region_id() else {
            return;
        };
        let data = &self.regions.global.data;
        if self.raiding.raids_in(self.dim) {
            if self.raiding.raids.map.is_empty() {
                let mut copies = lock(&data.raid_copies);
                if !self.region_abandoned() {
                    copies.remove(&(self.dim, id));
                }
            } else {
                self.post_raids_copy();
            }
        }
        if self.dimension_type().has_ender_dragon_fight {
            let mut state = lock(&data.fight_holders);
            if self.region_abandoned() {
                return;
            }
            if self.holds_fight() {
                state.holders.insert(self.dim, id);
            } else if state.holders.get(&self.dim) == Some(&id) {
                state.holders.remove(&self.dim);
            }
        }
    }

    /// The watchdog let region `uid` go: the raids it last told are this game's again (a raid whose region is gone
    /// goes on where its centre is next), and the End's fight, if it held it, is read again from its file. What
    /// the region did since its last tick's end, and the fight since its last save, is lost.
    pub(super) fn recover_level_owned(&mut self, uid: RegionId) {
        let global = std::sync::Arc::clone(&self.regions.global);
        let raids = lock(&global.data.raid_copies).remove(&(self.dim, uid));
        let mut recovered = (0, false);
        if let Some(raids) = raids {
            self.load_raids();
            recovered.0 = raids.map.len();
            self.raiding.raids.absorb(raids);
            self.raiding.raids.dirty = true;
            self.post_raids_copy();
        }
        let held = {
            // Only hold `fight_holders` for in-memory state updates (never across disk I/O) so
            // watchdog recovery stays independent of any stalled fight writer. Bumping the
            // dimension's recovery epoch fences any already-queued commit from `uid`.
            let mut state = lock(&global.data.fight_holders);
            let held = state.holders.get(&self.dim) == Some(&uid)
                && state.holders.remove(&self.dim).is_some();
            let epoch = state.epochs.entry(self.dim).or_insert(0);
            *epoch = epoch.wrapping_add(1);
            held
        };
        if held && self.fight.is_elsewhere() && self.dimension_type().has_ender_dragon_fight {
            self.fight = super::dragon::Fight::default();
            self.load_fight();
            recovered.1 = true;
        }
        if recovered.0 > 0 || recovered.1 {
            log::warn!(
                "regions: the server's game took back {} raids{} of region {uid}, which was let go",
                recovered.0,
                if recovered.1 {
                    " and the dragon fight"
                } else {
                    ""
                }
            );
        }
    }

    /// Tells the other games what raids this one holds now, for the next write of `raids.dat`.
    pub(super) fn post_raids_copy(&self) {
        if !self.shares_level_data() || !self.raiding.raids_in(self.dim) {
            return;
        }
        let key = self.level_data_key();
        let mut copies = lock(&self.regions.global.data.raid_copies);
        if self.region_abandoned() {
            return;
        }
        copies.insert(key, self.raiding.raids.clone());
    }

    /// `raids.dat` as every game of the level last told its raids, this one's as they are now: what a save writes
    /// with regions on. The copies' lock is held for the write, and the region-abandonment fence is re-checked
    /// under that lock so a resuming thread after watchdog recovery cannot overwrite newer recovered state.
    pub(super) fn write_shared_raids(&mut self, path: &std::path::Path) -> bool {
        let key = self.level_data_key();
        let global = std::sync::Arc::clone(&self.regions.global);
        let mut copies = lock(&global.data.raid_copies);
        if !self.region_write_allowed() {
            return false;
        }
        let mut all = self.raiding.raids.clone();
        let mut others: Vec<_> = copies
            .iter()
            .filter(|((dim, region), _)| *dim == key.0 && *region != key.1)
            .collect();
        others.sort_unstable_by_key(|((_, region), _)| *region);
        for (_, raids) in others {
            all.add_missing(raids);
        }
        let tag = horizon_core::nbt::Tag::compound([
            ("data", all.to_nbt()),
            (
                "DataVersion",
                horizon_core::nbt::Tag::Int(horizon_world::DATA_VERSION),
            ),
        ]);
        if !self.region_write_allowed() {
            return false;
        }
        copies.insert(key, self.raiding.raids.clone());
        horizon_client::save::write_dat(path, tag).is_ok()
    }

    /// Writes `ender_dragon_fight.dat` through the fenced save coordinator without holding
    /// `fight_holders` across disk I/O, preserving commit-time abandonment and epoch fencing
    /// while keeping watchdog recovery non-blocking.
    pub(super) fn write_shared_fight(
        &self,
        path: &std::path::Path,
        tag: horizon_core::nbt::Tag,
    ) -> bool {
        if !self.region_write_allowed() {
            return false;
        }
        let global = std::sync::Arc::clone(&self.regions.global);
        let expected_epoch = lock(&global.data.fight_holders)
            .epochs
            .get(&self.dim)
            .copied()
            .unwrap_or(0);
        if !self.region_write_allowed() {
            return false;
        }
        global.data.commit_fight_write(
            self.dim,
            path.to_path_buf(),
            tag,
            self.regions.abandoned.clone(),
            expected_epoch,
        )
    }

    /// The id a new raid of this game takes with regions on: from the level's one counter.
    pub(super) fn reserve_raid_id(&mut self) {
        if !self.shares_level_data() {
            return;
        }
        let id = self
            .regions
            .global
            .data
            .next_raid_id(self.dim, self.raiding.raids.next_id);
        // `Raids.create_or_extend` takes `next_id + 1`.
        self.raiding.raids.next_id = id - 1;
    }

    /// A region's own save of what it owns of the level's data: its raids (into `raids.dat`, with every other
    /// game's) and the End's fight when it holds it.
    pub(super) fn save_region_level_data(&mut self) {
        if self.region_abandoned() {
            return;
        }
        self.save_raids();
        if self.region_abandoned() {
            return;
        }
        self.save_fight();
    }
}

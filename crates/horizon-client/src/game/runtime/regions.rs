//! Regions: the parts of a level that tick on threads of their own.
//!
//! A level is cut into sections of `4×4` chunks. A section is *ticking* when a chunk in it ticks (or a player
//! stands in it) and a *view* section when it is only inside a player's view distance. Ticking sections
//! [`MERGE_RADIUS`] sections apart or closer are one region; a view section is one region with the sections it
//! touches. A region owns its sections and a ring of one section around each ticking one, so two regions' chunks
//! never meet and a region's ticks find the chunks next to theirs.
//!
//! [`Regions`] decides which region owns what when a level is first split. The rest of the module ticks them
//! (`[regions]`, off by default): a level with players in two or more separate areas is split, and each
//! region's chunks, entities, block entities and players are lent to a pooled region game (`region_pool.rs`)
//! that ticks them on a thread of its own, its players' packets included.
//!
//! A region then keeps its part of the level. Who owns each section is in a [`SectionMap`]
//! (`region_map.rs`) that every region thread reads and claims from. At the end of its own tick a region works
//! out the area its players and ticking chunks need: a region whose sections fall into separate groups splits
//! itself ([`Game::split_off_groups`], the new region takes a spare game from [`Spares`]), and a region that
//! comes within the merge radius of another is merged with it at the next tick boundary, one absorbing the other
//! ([`Game::absorb_region`]). Nothing in play brings a region home to the server's game: closing the world and the
//! exit save land every region ([`Game::land_residents`]). A region has a streamer of its own
//! ([`Streaming::fork`]) that loads, generates, lights and unloads the chunks of the sections it owns on its own
//! thread, with its jobs on the pool every streamer shares, and the server's streamer keeps to the chunks no region
//! owns ([`SetShared::server_owns`]).
//!
//! Each region ticks on its own schedule (`region_cell.rs`): its own tick count, a 50 ms budget, and a slow region
//! falls behind alone. The server's thread never waits for one: at each of its ticks it reads what the regions
//! reported (the night skip's sleep counts, `/tps`' numbers, the players they hold), leaves work for their next
//! ticks, and takes home only the games that are between two ticks. A region whose tick panics or hangs is let go
//! alone by the watchdog ([`Game::let_region_go`]).
#[path = "regions/animations.rs"]
mod animations;
#[cfg(test)]
#[path = "regions/legacy_combat_tests.rs"]
mod legacy_combat_tests;
#[cfg(test)]
#[path = "regions/portal_ticket_tests.rs"]
mod portal_ticket_tests;
#[path = "regions/transfer.rs"]
mod transfer;

use self::transfer::Transfer;
use super::region_cell::{RegionCell, Watch};
use super::region_map::{Area, Claim, Kind, RegionId, Section, SectionMap};
use super::region_profile::{SplitLaps, Step};
use super::{Dim, Game, Mob, Resources};
use horizon_client::Result;
use horizon_client::join_seq::{JoinList, Joined, ResidentList};
use horizon_client::streaming::{Own, Tenure};
use horizon_client::ticket_levels::PortalTicket;
use horizon_core::fast_hash::{FxHashMap, FxHashSet};
use horizon_core::position::ChunkPos;
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};

/// A region's game moves to a thread of its own: `Game` has to be `Send` (checked when this compiles).
const _: fn() = || {
    fn send<T: Send>() {}
    send::<Game<'static>>();
};

/// Chunks per side of a region section, as a shift: 2^2 = 4.
pub(super) const SECTION_SHIFT: i32 = 2;
/// Ticking sections this many sections apart or closer are one region.
pub(super) const MERGE_RADIUS: i32 = 2;
/// How much further apart than a merge needs a region's parts must be before it splits itself, in sections: the
/// gap between the two keeps a player who walks to and fro across the merge distance from splitting and merging
/// their region at every step, each split and merge moving all its chunks, entities and players (#16273).
pub(super) const SPLIT_SLACK: i32 = 2;

/// Which region each loaded chunk belongs to.
pub(super) struct Regions {
    /// The region of each owned section.
    owned: FxHashMap<(i32, i32), usize>,
    /// How many regions the level has.
    pub count: usize,
    /// The sections each region owns (`owned` by region): a split restricted to one region reads only these, not
    /// the level's every chunk.
    by_region: Vec<Vec<(i32, i32)>>,
    /// `owned` as a flat table over the sections' bounds, when that is small enough: every split of the level asks
    /// for each chunk's and entity's region (tens of thousands a tick), one array read each.
    grid: Option<Grid>,
    /// The kind of each section a region owns (`by_region` with its kinds): what a region claims in the
    /// [`SectionMap`] when it is lent.
    kinds: Vec<Area>,
    /// Added to the number of the first part a split makes, so the regions of a split made later keep ranges of
    /// their own for sub-ticks and block entity ids ([`Game::split_level`]).
    band: usize,
    /// While one region is split out alone: the only region that owns anything (`usize::MAX`: all of them).
    /// Read by the thread that splits only.
    only: std::sync::atomic::AtomicUsize,
}

/// The owned sections' regions in one array over their bounding box (`u16::MAX`: no region).
struct Grid {
    x0: i32,
    z0: i32,
    w: i32,
    h: i32,
    cells: Vec<u16>,
}

impl Grid {
    /// Sections in the table at most (4 M cells, 8 MB): players spread wider than that keep the map.
    const MAX_CELLS: i64 = 1 << 22;
    fn of(owned: &FxHashMap<(i32, i32), usize>) -> Option<Self> {
        if owned.is_empty() {
            return None;
        }
        let (mut x0, mut z0, mut x1, mut z1) = (i32::MAX, i32::MAX, i32::MIN, i32::MIN);
        for &(x, z) in owned.keys() {
            x0 = x0.min(x);
            z0 = z0.min(z);
            x1 = x1.max(x);
            z1 = z1.max(z);
        }
        let (w, h) = (
            i64::from(x1) - i64::from(x0) + 1,
            i64::from(z1) - i64::from(z0) + 1,
        );
        if w * h > Self::MAX_CELLS || owned.values().any(|&r| r >= usize::from(u16::MAX)) {
            return None;
        }
        let (w, h) = (w as i32, h as i32);
        let mut cells = vec![u16::MAX; (w * h) as usize];
        for (&(x, z), &r) in owned {
            cells[((z - z0) * w + (x - x0)) as usize] = r as u16;
        }
        Some(Self {
            x0,
            z0,
            w,
            h,
            cells,
        })
    }
    #[inline]
    fn get(&self, x: i32, z: i32) -> Option<usize> {
        let (dx, dz) = (x.wrapping_sub(self.x0), z.wrapping_sub(self.z0));
        if dx < 0 || dz < 0 || dx >= self.w || dz >= self.h {
            return None;
        }
        match self.cells[(dz * self.w + dx) as usize] {
            u16::MAX => None,
            r => Some(usize::from(r)),
        }
    }
}

/// How long the server waits for what a region that is let go had queued for the disk.
const LAST_WRITES: std::time::Duration = std::time::Duration::from_secs(5);

const TICKING: u8 = 1;
const VIEW: u8 = 2;

impl Regions {
    /// The regions for the chunks that tick (`ticking`) and the players' chunks (`players`), each seeing `view`
    /// chunks around it (`view <= 0`: a player stands in a ticking section and sees nothing of its own).
    ///
    /// Only regions with a player in them are kept when there are players: a region without one gets no thread, its
    /// chunks tick with the rest no region owns.
    pub(super) fn new(
        ticking: impl IntoIterator<Item = (i32, i32)>,
        players: &[(i32, i32)],
        view: i32,
    ) -> Self {
        Self::with_anchors(ticking, players, view, &[])
    }

    /// [`Regions::new`] with areas that stay whole in one region: each anchor's chunk and the chunks within its
    /// radius (a raid's area, the End's island during its fight: game/runtime/region_level_data.rs). An anchor's
    /// sections join any region whose sections touch them, so a region that reaches into a raid's area merges
    /// with the raid's; an anchor no player is near keeps nothing (its region has no player).
    pub(super) fn with_anchors(
        ticking: impl IntoIterator<Item = (i32, i32)>,
        players: &[(i32, i32)],
        view: i32,
        anchors: &[((i32, i32), i32)],
    ) -> Self {
        Self::joined_within(ticking, players, view, anchors, 0)
    }

    /// [`Regions::with_anchors`] with sections up to `slack` sections further apart than a merge needs still one
    /// region: the cut a region splits itself by ([`SPLIT_SLACK`]). The sections and their kinds are the same;
    /// only how they group differs.
    pub(super) fn joined_within(
        ticking: impl IntoIterator<Item = (i32, i32)>,
        players: &[(i32, i32)],
        view: i32,
        anchors: &[((i32, i32), i32)],
        slack: i32,
    ) -> Self {
        let mut kind: FxHashMap<(i32, i32), u8> = FxHashMap::default();
        for (x, z) in ticking {
            kind.insert((x >> SECTION_SHIFT, z >> SECTION_SHIFT), TICKING);
        }
        for &(x, z) in players {
            if view <= 0 {
                kind.insert((x >> SECTION_SHIFT, z >> SECTION_SHIFT), TICKING);
                continue;
            }
            for sx in (x - view) >> SECTION_SHIFT..=(x + view) >> SECTION_SHIFT {
                for sz in (z - view) >> SECTION_SHIFT..=(z + view) >> SECTION_SHIFT {
                    kind.entry((sx, sz)).or_insert(VIEW);
                }
            }
        }
        for &((x, z), r) in anchors {
            for sx in (x - r) >> SECTION_SHIFT..=(x + r) >> SECTION_SHIFT {
                for sz in (z - r) >> SECTION_SHIFT..=(z + r) >> SECTION_SHIFT {
                    kind.entry((sx, sz)).or_insert(VIEW);
                }
            }
        }
        // The same numbering every tick for the same sections: regions in the order of their first section.
        let mut keys: Vec<(i32, i32)> = kind.keys().copied().collect();
        keys.sort_unstable();
        let mut region: FxHashMap<(i32, i32), usize> = FxHashMap::default();
        let mut count = 0;
        for start in keys {
            if region.contains_key(&start) {
                continue;
            }
            region.insert(start, count);
            let mut stack = vec![start];
            while let Some((x, z)) = stack.pop() {
                let mine = kind[&(x, z)];
                let reach = if mine == TICKING { MERGE_RADIUS } else { 1 } + slack;
                for dx in -reach..=reach {
                    for dz in -reach..=reach {
                        let next = (x + dx, z + dz);
                        let Some(&theirs) = kind.get(&next) else {
                            continue;
                        };
                        if region.contains_key(&next) {
                            continue;
                        }
                        let apart = dx.abs().max(dz.abs());
                        let joins = if mine == TICKING && theirs == TICKING {
                            apart <= MERGE_RADIUS + slack
                        } else {
                            apart <= 1 + slack
                        };
                        if joins {
                            region.insert(next, count);
                            stack.push(next);
                        }
                    }
                }
            }
            count += 1;
        }
        if !players.is_empty() {
            let mut has_player = vec![false; count];
            for &(x, z) in players {
                if let Some(&r) = region.get(&(x >> SECTION_SHIFT, z >> SECTION_SHIFT)) {
                    has_player[r] = true;
                }
            }
            if has_player.iter().any(|p| !p) {
                let mut renumber = vec![usize::MAX; count];
                let mut kept = 0;
                for (r, _) in has_player.iter().enumerate().filter(|(_, p)| **p) {
                    renumber[r] = kept;
                    kept += 1;
                }
                region.retain(|_, r| renumber[*r] != usize::MAX);
                for r in region.values_mut() {
                    *r = renumber[*r];
                }
                count = kept;
            }
        }
        let mut owned = FxHashMap::default();
        for (&(x, z), &r) in &region {
            if kind[&(x, z)] == TICKING {
                for dx in -1..=1 {
                    for dz in -1..=1 {
                        owned.insert((x + dx, z + dz), r);
                    }
                }
            }
        }
        for (&key, &r) in &region {
            owned.insert(key, r);
        }
        let grid = Grid::of(&owned);
        let mut by_region: Vec<Vec<(i32, i32)>> = vec![Vec::new(); count];
        let mut kinds: Vec<Area> = vec![Area::default(); count];
        for (&key, &r) in &owned {
            by_region[r].push(key);
            kinds[r].insert(
                key,
                match kind.get(&key) {
                    Some(&TICKING) => Kind::Ticking,
                    Some(_) => Kind::View,
                    None => Kind::Ring,
                },
            );
        }
        Self {
            owned,
            count,
            by_region,
            grid,
            kinds,
            band: 0,
            only: std::sync::atomic::AtomicUsize::new(usize::MAX),
        }
    }

    /// The one region that owns `area`, split out alone: the layout of a region that is lent again, or carved out
    /// of another (`band`: see [`Regions::band`]).
    pub(super) fn for_area(area: &Area, band: usize) -> Self {
        let owned: FxHashMap<(i32, i32), usize> = area.keys().map(|&s| (s, 0)).collect();
        Self {
            by_region: vec![area.keys().copied().collect()],
            kinds: vec![area.clone()],
            owned,
            count: 1,
            grid: None,
            band,
            only: std::sync::atomic::AtomicUsize::new(0),
        }
    }

    /// The sections region `k` owns, with their kinds.
    pub(super) fn area_of(&self, k: usize) -> Area {
        self.kinds.get(k).cloned().unwrap_or_default()
    }

    /// The region a split is restricted to, if it is ([`Regions::for_area`]).
    fn only_region(&self) -> Option<usize> {
        match self.only.load(Ordering::Relaxed) {
            usize::MAX => None,
            k => Some(k),
        }
    }

    /// How many parts a split makes: one while it is restricted to a region (its chunks are number 0), else every
    /// region's.
    pub(super) fn parts(&self) -> usize {
        if self.only_region().is_some() {
            1
        } else {
            self.count
        }
    }

    /// Every chunk position in the sections region `k` owns: all the chunks it can hold, loaded or not.
    pub(super) fn chunk_keys(&self, k: usize) -> Vec<(i32, i32)> {
        let side = 1 << SECTION_SHIFT;
        let mut keys =
            Vec::with_capacity(self.by_region.get(k).map_or(0, Vec::len) << (2 * SECTION_SHIFT));
        for &(sx, sz) in self.by_region.get(k).into_iter().flatten() {
            for dx in 0..side {
                for dz in 0..side {
                    keys.push(((sx << SECTION_SHIFT) + dx, (sz << SECTION_SHIFT) + dz));
                }
            }
        }
        keys
    }

    /// The region that owns chunk `(x, z)`.
    #[inline]
    pub(super) fn of_chunk(&self, (x, z): (i32, i32)) -> Option<usize> {
        let (sx, sz) = (x >> SECTION_SHIFT, z >> SECTION_SHIFT);
        let r = match &self.grid {
            Some(g) => g.get(sx, sz),
            None => self.owned.get(&(sx, sz)).copied(),
        };
        match self.only.load(Ordering::Relaxed) {
            usize::MAX => r,
            k => r.filter(|&r| r == k).map(|_| 0),
        }
    }
}

/// What a game keeps for ticking by regions: whether it is a region's game, its handle on the resources that
/// outlives the server's borrow, the end of its block of entity ids, and the games made for regions and kept.
#[derive(Default)]
pub(super) struct RegionState {
    /// This game is a region's: it has no level, players or connections of its own, they are lent in for a tick.
    pub worker: bool,
    /// The entity passes this game takes on its region's thread: what its own save waits for
    /// (`Game::admit_entity_save` on its thread), whatever the other regions hold meanwhile.
    pub(super) pass_owner: horizon_client::join_seq::visibility::PassOwner,
    /// The saves the server asked of its regions, and a region's own part in them (region_saves.rs).
    pub(super) saves: super::region_saves::SaveRounds,
    /// The resources as a region game holds them, made once and kept for the server's life.
    static_res: Option<&'static Arc<Resources>>,
    /// The end of the block of entity ids this game hands out (a region game's, [`Game::refill_entity_ids`]).
    pub entity_id_end: u32,
    /// The server's shared counter the blocks of entity ids come from.
    pub entity_pool: Option<Arc<AtomicU32>>,
    /// Region games made and not in use: the server's thread stocks them, region threads take one to split off a
    /// region of their own.
    pub spares: Arc<Spares>,
    /// The ids of the regions made so far, shared by every region ([`RegionId`]).
    pub(super) ids: Arc<AtomicU64>,
    /// Region games being made on threads of their own (making one reads files and builds a whole game: a stall
    /// of seconds on the server's thread), taken in once made.
    factory: Vec<std::sync::mpsc::Receiver<std::result::Result<Box<Game<'static>>, String>>>,
    /// Each level's resident regions: their games keep their parts of the level and their players.
    pub resident: std::collections::HashMap<Dim, ResidentSet>,
    /// A region game's: set when the watchdog lets its region go, after which it writes nothing
    /// ([`Game::region_abandoned`]).
    pub(super) abandoned: Option<Arc<std::sync::atomic::AtomicBool>>,
    /// How many entities the level held (here and in resident regions) when the save began, before the regions
    /// landed: [`Game::save_entities`] warns when it then writes none.
    pub(super) entities_before_save: Option<usize>,
    /// Until when regions that are let go wait for their last writes: one wait for all let go in one pass.
    last_writes_by: Option<std::time::Instant>,
    /// What native mods sent to players who are away in a region (a clientbound packet, whether it is for a
    /// Horizon client only): delivered to the region's player before its next tick.
    pub(super) away_out: Vec<(u128, horizon_protocol::packets::play::Clientbound, bool)>,
    /// Where the server thread's tick time goes while regions are resident.
    pub(super) prof: super::region_profile::TickProfile,
    /// A region game's own part: where it stands among its level's regions.
    pub(super) link: Option<RegionLink>,
    /// The sections this region game owns, as it last claimed them in the level's [`SectionMap`].
    pub(super) area: Area,
    /// What the area was worked out from last (players' places, ticking chunks), so a tick where nothing moved
    /// skips the work.
    pub(super) topology_seen: Option<u64>,
    /// The task queues and hand-offs every game of the server shares (game/runtime/region_tasks.rs).
    pub(super) tasks: Arc<super::region_tasks::Tasks>,
    /// What this game asked other regions and waits for, by the player asked about.
    pub(super) questions: HashMap<u128, super::region_tasks::Question>,
    /// The command now running may be held for an answer ([`Game::defer_command`]).
    pub(super) deferrable: bool,
    /// The command that just ran asked for an answer and is held.
    pub(super) command_deferred: bool,
    /// A player came to or left this region game during its tick (a hand-off): the server's thread is told its
    /// connections.
    pub(super) conns_dirty: bool,
    /// A region's: the chunks it keeps loaded for joins the server's game is waiting to place.
    pub(super) join_load: Vec<(i32, i32)>,
    /// The server's: chunks of waiting joins' areas that their region holds loaded and lit.
    pub(super) join_ready: FxHashSet<(i32, i32)>,
    /// The tick a command run again first ran in, while it is.
    pub(super) deferred_since: Option<u64>,
    /// Who typed the command this game now runs for another region (game/administration/commands/
    /// region_scatter.rs): the source it takes its name, permission and position from.
    pub(super) remote_source: Option<super::commands::region_scatter::RemoteSource>,
    /// The numbers of the last commands this game ran for other regions, so one it is handed twice (a region
    /// merged into it) runs once.
    pub(super) ran_scatters: std::collections::VecDeque<u64>,
    /// What the command now running here sent to other regions, and how many answers it is owed: taken by the
    /// code that ran it (a player's command, the console), which holds the command for them.
    pub(super) scatter_rx: Vec<(
        std::sync::mpsc::Receiver<super::region_tasks::Outcome>,
        usize,
    )>,
    /// The commands that wait for every game's candidates for a selector that picks a few (`@n`, `limit=`,
    /// `sort=`), a filter the shared roster cannot check, or an `execute if` test (region_scatter.rs, `ask_picks`).
    pub(super) picks: Vec<super::commands::region_scatter::PendingPick>,
    /// The command now running here gave its work to another game whole (`route_out`): what it did here is not
    /// what it did, and the sender is told what that game answers.
    pub(super) routed_away: bool,
    /// The console's command that also ran in other regions: their channels and the console's own outcome, until
    /// the code that ran it holds the command for them ([`Game::hold_console_scatter`]).
    pub(super) console_scattered: Option<(
        Vec<(
            std::sync::mpsc::Receiver<super::region_tasks::Outcome>,
            usize,
        )>,
        super::region_tasks::Outcome,
    )>,
    /// The global tick every game of the server shares: the snapshots a region reads, the messages it sends
    /// (game/runtime/global_tick.rs).
    pub(super) global: Arc<super::global_tick::GlobalTick>,
    /// What only the global tick keeps: the censuses it was sent and the changes it applied. The server's own
    /// game holds it.
    pub(super) gstate: super::global_tick::GlobalState,
    /// This region's changes to the level that the snapshot does not hold yet, by their message number.
    pub(super) unacked: Vec<(u64, super::global_tick::Change)>,
    /// Messages this region sent that change the level.
    pub(super) change_seq: u64,
    /// The server tick of the snapshot this region read last, and the level data it took from it.
    pub(super) global_seen: Option<u64>,
    pub(super) level_seen: Option<Arc<horizon_client::save::Level>>,
    /// What vanilla's mob caps counted in this game's own chunks in its last spawning pass: spawnable chunks and
    /// mobs per category, sent to the global tick as a census.
    pub(super) last_caps: Option<(i32, [i32; 8])>,
    /// Entities crossing between this game's region and the others (game/runtime/region_entities.rs).
    pub(super) crossing: super::region_entities::Crossing,
    /// Sections this region gave up and still holds chunks of: it owns them in the map until its streamer has
    /// unloaded (and saved) them, so no other game loads a chunk and its entities while this one still holds
    /// them. Its streamer keeps none of their chunks.
    pub(super) leaving: Arc<std::sync::RwLock<FxHashSet<super::region_map::Section>>>,
    /// The scoreboard, boss bars and storage as this region read them and the changes it sent, or the global
    /// tick's record of what it took in (global_scores.rs).
    pub(super) scores: super::global_scores::RegionScores,
    /// The ops, bans and whitelist as this game last checked its players against them (region_players.rs).
    pub(super) lists_seen: u64,
    pub(super) reconciling_lists: bool,
    /// Every open dimension's world border as last synced from the server (for cross-dimension
    /// lookups on a region worker, whose `levels.parked` is empty).
    pub(super) dim_borders: FxHashMap<Dim, horizon_client::worldborder::WorldBorder>,
}

/// Drop a `Send + 'static` value (such as a retired `Streaming` whose `Registration::drop` waits
/// for in-flight generation jobs, or an excess spare `Game`) on a single background reaper thread
/// so the server tick thread never blocks on teardown.
static REAPER: std::sync::OnceLock<std::sync::mpsc::Sender<Box<dyn FnOnce() + Send>>> =
    std::sync::OnceLock::new();

fn drop_off_thread<T: Send + 'static>(value: T) {
    let tx = REAPER.get_or_init(|| {
        let (tx, rx) = std::sync::mpsc::channel::<Box<dyn FnOnce() + Send>>();
        let _ = std::thread::Builder::new()
            .name("region-reaper".into())
            .spawn(move || {
                while let Ok(job) = rx.recv() {
                    job();
                }
            });
        tx
    });
    if let Err(err) = tx.send(Box::new(move || drop(value))) {
        (err.0)();
    }
}

/// Wait until every value previously queued on [`drop_off_thread`] has finished dropping.
pub(in crate::game) fn drain_reaper() {
    let Some(tx) = REAPER.get() else {
        return;
    };
    let (done_tx, done_rx) = std::sync::mpsc::sync_channel::<()>(0);
    if tx
        .send(Box::new(move || {
            let _ = done_tx.send(());
        }))
        .is_ok()
    {
        let _ = done_rx.recv();
    }
}

/// Region games made and not in use.
#[derive(Default)]
pub(super) struct Spares {
    games: std::sync::Mutex<Vec<Box<Game<'static>>>>,
    /// How many more a region thread found missing when it wanted to split: the server's thread makes them.
    wanted: AtomicUsize,
    /// Pending initial split size so `give` does not discard factory games when `regions.count > MAX_SPARES`.
    initial_demand: AtomicUsize,
}

impl Spares {
    fn lock(&self) -> std::sync::MutexGuard<'_, Vec<Box<Game<'static>>>> {
        self.games
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
    fn cap(&self) -> usize {
        MAX_SPARES.max(self.initial_demand.load(Ordering::Relaxed))
    }
    pub(super) fn set_initial_demand(&self, count: usize) {
        self.initial_demand.store(count, Ordering::Relaxed);
    }
    /// A game for a region that splits off.
    pub(super) fn take(&self) -> Option<Box<Game<'static>>> {
        let game = self.lock().pop();
        if game.is_none() {
            self.wanted.fetch_add(1, Ordering::Relaxed);
        }
        game
    }
    pub(super) fn give(&self, mut game: Box<Game<'static>>) {
        let cap = self.cap();
        // Drop excess spare shells off-thread and outside the mutex lock so the pool stays bounded
        // without blocking the server thread on `Streaming`'s `Registration::drop`.
        if self.lock().len() >= cap {
            drop_off_thread(game);
            return;
        }
        // Invariant for every game that had a life: it is given back with no waiting ender pearls
        // in its host shell (taken back first: `Game::take_waiting_pearls_back` at the give sites
        // that end a region's life, and by the take-backs that empty the shell on a landing or a
        // merge). A shell that rides into the pool with pearls strands them between levels.
        // A recycled shell runs no old tests: clear them and any active test environment.
        game.reset_game_tests_on_recycle();
        game.debug_charts.reset();
        // Replace the level's streamer with a dormant placeholder and tear down the old streamer
        // (generator workers, protos, light views, in-flight job registration) off the server thread.
        let dormant = game.streaming.dormant();
        let old_streaming = std::mem::replace(&mut game.streaming, dormant);
        drop_off_thread(old_streaming);
        game.release_region_layout();
        if let Some(host) = game.lan.as_mut() {
            host.hub.reset_region_shell();
            host.region_fakes.clear();
            host.hub.abandoned = None;
            // A shell in the pool holds no level, so its far ring keeps no level's save open.
            if let Some(far) = host.hub.far.as_mut() {
                far.release();
            }
            host.hub.wake_request.clear();
            host.hub.away_sleep.clear();
            host.hub.wake_epoch = 0;
            host.mob_state.clear();
            host.mob_players.clear();
            host.silent_mob_revisions.clear();
            host.states = Default::default();
            host.states_next_entity = None;
            host.idle_states = Default::default();
        }
        game.persist.uuids.clear();
        game.persist.raw.clear();
        game.persist.custom.clear();
        game.persist.stored_items = Default::default();
        game.persist.passenger_slots.clear();
        game.entity_attachments.clear();
        game.died.clear();
        game.love_cause.clear();
        game.last_hurt_by_player.clear();
        game.lead_killers.clear();
        game.guest_combat.clear();
        game.portals.level.entities.clear();
        game.stand_states.clear();
        game.world = super::World::new(game.world.air, 0);
        game.resident_entities.table.get_mut().reset();
        let journal = game.resident_entities.table.borrow().producer();
        game.bind_resident_owners(&journal, game.dim.key(), true);
        game.bind_specialized_resident_owners(&journal);
        let _ = game.resident_entities.table.get_mut().end_tick();
        game.regions.link = None;
        game.regions.area.clear();
        game.tickets.set_paused(None);
        game.tickets.take_portal_tickets(|_| true);
        game.regions
            .leaving
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clear();
        game.regions.topology_seen = None;
        game.regions.global_seen = None;
        game.regions.level_seen = None;
        game.regions.unacked.clear();
        game.regions.dim_borders.clear();
        game.player_beds.clear();
        game.regions.crossing = super::region_entities::Crossing::default();
        game.regions.saves = super::region_saves::SaveRounds::default();
        game.regions.abandoned = None;
        game.player_autosaves.abandoned = None;
        game.regions.entities_before_save = None;
        game.server_trips.clear();
        game.persist.unknown.clear();
        game.persist.unknown_custom.clear();
        game.persist.anon.clear();
        game.persist.unsaved.clear();
        game.persist.no_physics.clear();
        game.persist.forced_meta.clear();
        game.persist.restored.clear();
        game.postprocess_ready = Default::default();
        game.end.clear_region_state();
        game.bosses.clear_transient();
        game.streaming.extra.clear();
        game.streaming.forced.clear();
        game.streaming.compact_forced.clear();
        game.world.block_log_held.clear();
        game.sculk.swap_level(&mut Default::default());
        game.clear_client_particles();
        game.ordered = Default::default();
        game.watched_vehicles.clear();
        game.mod_container_viewers.clear();
        game.resident_entities.general.rows.clear();
        game.resident_entities.general.walked.clear();
        game.attachment_indexes.clear();
        game.ticked_entities_through = u32::MAX;
        game.persist.live.clear();
        game.persist.joined_seq = horizon_client::join_seq::JoinSeq::default();
        game.persist.leaves_full_at = None;
        game.persist.score_destroyed.clear();
        game.persist.removals.clear();
        animations::clear_spare(&mut game.be_anims);
        let excess = {
            let mut games = self.lock();
            if games.len() < self.cap() {
                games.push(game);
                None
            } else {
                Some(game)
            }
        };
        if let Some(excess) = excess {
            drop_off_thread(excess);
        }
    }
    fn len(&self) -> usize {
        self.lock().len()
    }
    /// Synchronously drop any pooled spare game whose level or save folder matches `dims`/`roots`
    /// so no spare retains an open `SaveDir` / native store across a terrain reset.
    pub(super) fn drop_for_dims(&self, dims: &[Dim], roots: &[std::path::PathBuf]) {
        let drop_now: Vec<Box<Game<'static>>> = {
            let mut games = self.lock();
            let mut keep = Vec::with_capacity(games.len());
            let mut remove = Vec::new();
            for game in games.drain(..) {
                if dims.contains(&game.dim) || roots.iter().any(|root| root == &game.save.root) {
                    remove.push(game);
                } else {
                    keep.push(game);
                }
            }
            *games = keep;
            remove
        };
        drop(drop_now);
    }
}

/// Where a resident region stands among its level's: what its own thread needs to claim sections, split and ask
/// for a merge without the server's thread.
#[derive(Clone)]
pub(super) struct RegionLink {
    pub(super) shared: Arc<SetShared>,
    pub(super) id: RegionId,
    pub(super) spares: Arc<Spares>,
    pub(super) ids: Arc<AtomicU64>,
    pub(super) pool: Arc<AtomicU32>,
}

/// What the server's game may still hold of the regions' ground.
#[derive(Default)]
struct ServerHeld {
    /// The chunks it said it holds.
    chunks: FxHashSet<(i32, i32)>,
    /// Sections claimed since it last said so, each with the number of its claim: it may hold any chunk of them,
    /// so none is read from disk before it has answered.
    unanswered: FxHashMap<Section, u64>,
    claims: u64,
}

impl ServerHeld {
    fn is_empty(&self) -> bool {
        self.chunks.is_empty() && self.unanswered.is_empty()
    }
}

/// What one level's resident regions share.
#[derive(Default)]
pub(in crate::game) struct SetShared {
    /// Who owns each section.
    pub(super) map: SectionMap,
    /// Pairs of regions within the merge radius of each other (the smaller id first), found by their own threads:
    /// the server's thread merges them at the next tick boundary.
    pub(super) merges: std::sync::Mutex<std::collections::BTreeSet<(RegionId, RegionId)>>,
    /// Chunks the server's game still holds in sections a region owns now (it claimed them since): the region's
    /// streamer loads none of them until the server's has unloaded (and saved) it.
    server_held: std::sync::RwLock<ServerHeld>,
    /// False only while the server holds no columns and no nonempty update is pending.
    check_server_held: AtomicBool,
    /// Forced chunks of the level as the server's game holds them: worker regions anchor them in
    /// [`Game::region_topology`] even before owning their centre section, so a player's view approaching a
    /// root-owned forced chunk cannot claim part of its footprint without its centre.
    forced: std::sync::RwLock<FxHashSet<(i32, i32)>>,
}

impl SetShared {
    /// What the server's own streamer holds while the set stays out: the ground no region owns.
    fn vacant_ground(shared: &Arc<Self>) -> Own {
        let shared = Arc::clone(shared);
        Arc::new(move |x, z| {
            let since = shared.map.vacant_since((x, z))?;
            Some(Tenure { since, open: true })
        })
    }

    /// Updates the level's shared forced chunks when they changed on the server's game.
    pub(super) fn set_forced(&self, forced: &std::collections::HashSet<(i32, i32)>) {
        {
            let current = self
                .forced
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if current.len() == forced.len() && forced.iter().all(|c| current.contains(c)) {
                return;
            }
        }
        let mut slot = self
            .forced
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        slot.clear();
        slot.extend(forced.iter().copied());
    }

    /// Appends every forced chunk of the level (and any worker-local forced chunk not yet published) as a
    /// [`super::region_level_data::FORCED_ANCHOR`] anchor.
    pub(super) fn extend_forced_anchors(
        &self,
        local: &std::collections::HashSet<(i32, i32)>,
        out: &mut Vec<((i32, i32), i32)>,
    ) {
        let shared = self
            .forced
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for &c in shared.iter() {
            out.push((c, super::region_level_data::FORCED_ANCHOR));
        }
        for &c in local {
            if !shared.contains(&c) {
                out.push((c, super::region_level_data::FORCED_ANCHOR));
            }
        }
    }

    /// Whether any shared forced chunk satisfies `pred`.
    fn any_forced_in(&self, pred: impl Fn((i32, i32)) -> bool) -> bool {
        let shared = self
            .forced
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        !shared.is_empty() && shared.iter().copied().any(pred)
    }

    /// [`SectionMap::claim`] for a region that takes ground it was not lent. A section nobody owned may still be
    /// the server's in part: its chunks count as held by the server until its next [`Self::set_server_held`].
    pub(super) fn claim(&self, id: RegionId, section: Section, kind: Kind) -> Claim {
        #[cfg(test)]
        ownership_tests::meanwhile();
        // Under the section's lock: whoever sees the new owner also sees that the server has not answered.
        self.map.claim_with(id, section, kind, || {
            let mut held = self
                .server_held
                .write()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            held.claims += 1;
            let number = held.claims;
            held.unanswered.insert(section, number);
            self.check_server_held.store(true, Ordering::Release);
        })
    }

    /// Whether the server's game still holds chunk `(x, z)` of a region's section, or may hold it.
    pub(super) fn server_holds(&self, chunk: (i32, i32)) -> bool {
        if !self.check_server_held.load(Ordering::Acquire) {
            return false;
        }
        let held = self
            .server_held
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        held.chunks.contains(&chunk)
            || held
                .unanswered
                .contains_key(&(chunk.0 >> SECTION_SHIFT, chunk.1 >> SECTION_SHIFT))
    }

    /// The chunks the server's game holds that are not its own any more (`chunks`: all it holds).
    pub(super) fn set_server_held(&self, chunks: impl Iterator<Item = (i32, i32)>) {
        // Read before the owners: a claim made after this waits for the next answer.
        let answered = if self.check_server_held.load(Ordering::Acquire) {
            self.server_held
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .claims
        } else {
            0
        };
        let chunks: FxHashSet<(i32, i32)> = chunks.filter(|&c| !self.server_owns(c)).collect();
        // Make readers take the lock before acquiring it for the first held column, so none bypass a pending
        // write.
        if !chunks.is_empty() {
            self.check_server_held.store(true, Ordering::Release);
        }
        let mut held = self
            .server_held
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if held.chunks != chunks {
            held.chunks = chunks;
        }
        held.unanswered.retain(|_, claim| *claim > answered);
        self.check_server_held
            .store(!held.is_empty(), Ordering::Release);
    }

    /// Whether the server's own streaming may hold chunk `(x, z)`: no resident region owns its section.
    pub(super) fn server_owns(&self, chunk: (i32, i32)) -> bool {
        self.map.owner_of_chunk(chunk).is_none()
    }
    pub(super) fn ask_merge(&self, a: RegionId, b: RegionId) {
        if a != b {
            self.merges
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .insert((a.min(b), a.max(b)));
        }
    }
}

/// A level's regions that stay on their threads between ticks.
pub(super) struct ResidentSet {
    pub(super) games: Vec<Slot>,
    /// All of the regions' chunks, for the streamer: lent columns are loaded, only not in the server's world.
    pub(super) lent: Arc<horizon_client::fast_hash::FxHashSet<(i32, i32)>>,
    /// The sections' owners.
    pub(super) shared: Arc<SetShared>,
}

/// What a region's ticks found for the server's thread, since it last read them.
#[derive(Default)]
pub(super) struct Report {
    /// Regions it split off.
    pub(super) born: Vec<Born>,
    /// The connections of its players after that, when it split or a player came or left.
    pub(super) conns: Option<Vec<u32>>,
    /// Why it waits for the server's thread: it has no player left, so it may end. (An area that grew or shrank is
    /// no reason: the region loads the chunks of its new sections itself and unloads those of the sections it gave
    /// up.)
    pub(super) wants: Option<&'static str>,
    /// The chat lines its players said, for the players elsewhere.
    pub(super) chat: Vec<horizon_client::lan::hub::chat::RegionChat>,
    /// What it holds and who is in it, as of its last tick.
    pub(super) seen: Option<Seen>,
    /// The last save round this region completed (`Game::regions.saves.saved`).
    pub(super) saved: Option<u64>,
}

/// A region as its last tick left it, for the server's thread: `/tps`, the night skip, native mods and
/// `server-status` read it between the region's ticks.
pub(super) struct Seen {
    pub(super) chunks: usize,
    pub(super) entities: usize,
    pub(super) entity_types: Vec<(String, u32)>,
    pub(super) places: Vec<(i32, i32)>,
    pub(super) sleep: (i64, i64, i64),
    pub(super) wake_epoch: u64,
    pub(super) players: Vec<AwayPlayer>,
    pub(super) status: Vec<AwayStatus>,
    pub(super) portal: Vec<PortalTicket>,
}

impl Report {
    /// The report of a later tick added to this one.
    pub(super) fn absorb(&mut self, later: Report) {
        self.born.extend(later.born);
        if later.conns.is_some() {
            self.conns = later.conns;
        }
        if later.wants.is_some() {
            self.wants = later.wants;
        }
        self.chat.extend(later.chat);
        if later.seen.is_some() {
            self.seen = later.seen;
        }
        if later.saved.is_some() {
            self.saved = later.saved;
        }
    }
}

/// A region a region split off: its game with its players, and its id in the map.
pub(super) struct Born {
    pub(super) game: Box<Game<'static>>,
    pub(super) id: RegionId,
    pub(super) conns: Vec<u32>,
}

/// One resident region: its game when the server's thread holds it, or the cell its own thread ticks it in.
pub(super) struct Slot {
    /// Its game while the server's thread holds it (between two of the region's ticks): the region does not tick
    /// until it is given back ([`Slot::release`]).
    pub(super) game: Option<Box<Game<'static>>>,
    /// Where its game lives while it is the region's own (region_cell.rs).
    pub(super) cell: Arc<RegionCell>,
    /// Server ticks in a row the region was in its tick when the server's thread looked: past
    /// [`MISSED_LOOKS`] the server sends a settings update or asks it to park for work needing its game.
    pub(super) missed: u32,
    /// Where its players stood, as it last reported: the areas the server keeps loaded for them.
    pub(super) places: Vec<(i32, i32)>,
    /// When the watchdog last told of a long tick.
    pub(super) told: Option<std::time::Instant>,
    /// How many chunks it held, as it last reported.
    pub(super) chunks: usize,
    /// Just lent or split off: its game takes the tick's settings.
    pub(super) fresh: bool,
    /// The connections of its players.
    pub(super) conns: Vec<u32>,
    /// Its players as native mods see them (`native_server_players`), as it last reported them.
    pub(super) players: Vec<AwayPlayer>,
    /// Its players' sleep counts as it last reported them.
    pub(super) sleep: (i64, i64, i64),
    /// The latest night-skip wake epoch posted to this region; reports older than this
    /// have their sleeping/deep counts ignored so an in-flight tick cannot re-trigger morning.
    pub(super) wake_sent: u64,
    /// Its id in the level's [`SectionMap`], and the name it has among the regions ([`Game::route_region_chat`]).
    pub(super) uid: RegionId,
    /// Why its own thread asked for the server's ([`Report::wants`]).
    pub(super) wants: Option<&'static str>,
    /// The regions it split off, until the set takes them in.
    pub(super) born: Vec<Born>,
    /// The chat lines its players said, until the server's thread carries them to the others.
    pub(super) chat: Vec<horizon_client::lan::hub::chat::RegionChat>,
    /// Its players as `server-status` tells of them, and what it held, as it last reported.
    pub(super) status: Vec<AwayStatus>,
    /// Its `PORTAL` tickets as it last had them: the server saves the level's (`Game::save_chunk_tickets`).
    portal: Vec<PortalTicket>,
    pub(super) entities: usize,
    pub(super) entity_types: Vec<(String, u32)>,
    /// The last save request posted to it ([`Game::save_ask`]).
    pub(super) save_sent: u64,
    /// The last save round this region reported as completed.
    pub(super) save_saved: u64,
    /// Whether `stop_regions` already ran `stop_region` and parked this slot for shutdown.
    pub(super) stopped: bool,
    /// Held by the server's thread for a merge at its next turn.
    pub(super) keep: bool,
}

/// A player away in a region, as `server-status` reports them: the supervisor asks every second, and a region
/// that had to come home for each answer would never stay out.
pub(super) struct AwayStatus {
    pub name: String,
    pub uuid: u128,
    pub address: std::net::SocketAddr,
    pub latency: Arc<std::sync::atomic::AtomicI32>,
    pub dimension: horizon_core::LevelName,
    pub position: [f64; 3],
}

pub(super) struct AwayPlayer {
    pub conn: u32,
    pub id: u32,
    pub uuid: u128,
    pub sender: horizon_client::lan::PlayerSender,
}

/// Server ticks a region may be found in its tick before it must be given a settings update.
const MISSED_LOOKS: u32 = 10;

impl Slot {
    pub(super) fn new(mut game: Box<Game<'static>>, uid: RegionId) -> Self {
        let cell = Arc::new(RegionCell::default());
        let save_saved = game.regions.saves.saved;
        let wake_sent = game.lan.as_ref().map_or(0, |h| h.hub.wake_epoch);
        cell.saved.store(save_saved, Ordering::Release);
        game.regions.abandoned = Some(Arc::clone(&cell.abandoned));
        game.player_autosaves.abandoned = Some(Arc::clone(&cell.abandoned));
        if let Some(host) = game.lan.as_mut() {
            host.hub.abandoned = Some(Arc::clone(&cell.abandoned));
        }
        // A capture can read this slot before the first worker tick.
        let mut report = Report::default();
        game.fill_region_report(&mut report);
        let mut slot = Self {
            uid,
            game: Some(game),
            cell,
            missed: 0,
            places: Vec::new(),
            told: None,
            chunks: 0,
            fresh: false,
            conns: Vec::new(),
            players: Vec::new(),
            sleep: (0, 0, 0),
            wake_sent,
            wants: None,
            born: Vec::new(),
            chat: Vec::new(),
            status: Vec::new(),
            portal: Vec::new(),
            entities: 0,
            entity_types: Vec::new(),
            save_sent: 0,
            save_saved,
            stopped: false,
            keep: false,
        };
        slot.take_in(report);
        slot
    }

    /// The latest save round this region is known to have completed.
    pub(super) fn saved_round(&self) -> u64 {
        match self.game.as_deref() {
            Some(w) => self.save_saved.max(w.regions.saves.saved),
            None => self.save_saved.max(self.cell.saved.load(Ordering::Acquire)),
        }
    }

    /// The `PORTAL` tickets of its ground.
    pub(in crate::game) fn portal_tickets(&self) -> &[PortalTicket] {
        match self.game.as_deref() {
            Some(w) => w.tickets.portal_tickets(),
            None => &self.portal,
        }
    }

    /// Whether it split off regions the set has not taken in yet.
    pub(super) fn has_born(&self) -> bool {
        !self.born.is_empty() || !self.cell.lock().report.born.is_empty()
    }

    /// What the region's ticks found, taken in.
    fn take_in(&mut self, report: Report) {
        let Report {
            born,
            conns,
            wants,
            chat,
            seen,
            saved,
        } = report;
        if let Some(conns) = conns {
            self.conns = conns;
        }
        if wants.is_some() {
            self.wants = wants;
        }
        self.born.extend(born);
        self.chat.extend(chat);
        if let Some(seen) = seen {
            self.chunks = seen.chunks;
            self.entities = seen.entities;
            self.entity_types = seen.entity_types;
            self.places = seen.places;
            self.sleep = if seen.wake_epoch < self.wake_sent {
                (seen.sleep.0, 0, 0)
            } else {
                seen.sleep
            };
            self.players = seen.players;
            self.status = seen.status;
            self.portal = seen.portal;
        }
        if let Some(saved) = saved {
            self.save_saved = self.save_saved.max(saved);
        }
    }

    /// Reads what the region's ticks found since, without its game.
    pub(super) fn look(&mut self) {
        if self.game.is_none() {
            let report = self.cell.take_report();
            self.take_in(report);
        }
    }

    /// Takes the region's game in (`slot.game`) if it is between two ticks, waiting for the tick it is in until
    /// `until` (or for good when None); false while it still ticks. Err when its last tick failed.
    pub(super) fn home(
        &mut self,
        until: Option<std::time::Instant>,
    ) -> std::result::Result<bool, String> {
        if self.game.is_some() {
            return Ok(true);
        }
        let wait = match until {
            Some(t) if t <= std::time::Instant::now() => None,
            other => Some(other),
        };
        match self.cell.take(wait)? {
            Some((game, report)) => {
                self.take_in(report);
                self.missed = 0;
                // What was left for its next tick runs now, before the server's thread does anything with it.
                let mut game = game;
                self.cell.run_inbox(&mut game);
                self.game = Some(game);
                Ok(true)
            }
            None => {
                self.look();
                Ok(false)
            }
        }
    }

    /// Takes the game now if it is between two ticks; asks the region to park after the tick it is in otherwise.
    pub(super) fn at_rest(&mut self) -> bool {
        let rest = self.home(Some(std::time::Instant::now())).unwrap_or(false);
        if !rest {
            self.cell.want();
        }
        rest
    }

    /// Gives the game the server's thread holds back to the region, which ticks it when its next tick is due.
    /// Err when no thread could start for it.
    pub(super) fn release(&mut self) -> std::result::Result<(), String> {
        let Some(game) = self.game.take() else {
            return Ok(());
        };
        self.portal = game.tickets.portal_tickets().to_vec();
        if let Err(game) = self.cell.put(game) {
            self.game = Some(game);
            return Err("a region thread could not start".to_owned());
        }
        Ok(())
    }

    /// Posts `work` for the region's next tick (or runs it now when the server's thread holds the game).
    pub(super) fn post(
        &mut self,
        work: impl for<'a, 'b> FnOnce(&'a mut Game<'b>) + Send + 'static,
    ) {
        match self.game.as_deref_mut() {
            Some(w) => work(w),
            None => self.cell.post(work),
        }
    }
}

impl Drop for Slot {
    fn drop(&mut self) {
        // The region is gone (landed, merged, ended, let go): its thread ends.
        self.cell.retire();
    }
}

impl ResidentSet {
    /// The regions the slots' threads split off since, as slots of their own.
    fn take_in_born(&mut self) {
        let mut born = Vec::new();
        for slot in &mut self.games {
            born.append(&mut slot.born);
        }
        for b in born {
            let mut slot = Slot::new(b.game, b.id);
            slot.conns = b.conns;
            slot.fresh = true;
            self.games.push(slot);
        }
    }
}

/// Entity ids a region game takes from the one global counter at a time, and how few it may have left before a
/// tick before it takes more (no tick hands out anywhere near that many). The counter only goes up, as vanilla's
/// `Entity.nextEntityId` does: a block is never given back, so what a game leaves of one is lost, at most
/// `ID_REFILL` of a block.
const ID_BLOCK: u32 = 1 << 16;
const ID_REFILL: u32 = 1 << 14;

/// Sections a region may hold that its players and ticking chunks no longer need before it gives them up: the
/// area follows the players in steps, not at every section they cross.
const SHRINK_SLACK: usize = 24;

/// Region games kept ready for a region to split off into.
const SPARE_GAMES: usize = 1;
/// Maximum idle region shells retained in [`Spares`]; excess shells are dropped outside the lock.
const MAX_SPARES: usize = 4;

/// Whether region game `w` has nothing left to tick: no player, no chunk, no entity (including
/// End crystals, dragon, breath clouds, ominous spawners, lightning bolts, fangs, leash knots,
/// unknown/unsimulated entities, and pending loaded entities), no pending portal arrivals or
/// player trips, no held/waiting/queued crossing parcels or player transfers, no occupied bed
/// left to free, and its streamer has nothing in flight (the unloaded chunks are written).
pub(super) fn region_is_spent(w: &Game<'_>) -> bool {
    let (has_queued_parcels, has_queued_transfers) =
        w.regions.link.as_ref().map_or((false, false), |l| {
            (
                w.regions.tasks.has_parcels(l.id),
                w.regions.tasks.has_transfers(l.id),
            )
        });
    w.lan
        .as_ref()
        .is_none_or(|h| h.hub.guests.iter().all(|g| !h.hub.here(g)))
        && w.world.chunks.is_empty()
        && w.entity_count() == 0
        && w.crystals.is_empty()
        && w.breath_clouds.is_empty()
        && w.ominous_spawners.is_empty()
        && w.others.is_empty()
        && w.bolts.is_empty()
        && w.fangs.list.is_empty()
        && w.dragon.is_none()
        && w.resident_entities.knots.is_empty()
        && w.world.loaded_entities.is_empty()
        && w.persist.unknown.is_empty()
        && !w.has_portal_arrivals()
        && w.server_trips.is_empty()
        && !w.regions.crossing.has_parcels()
        && !has_queued_parcels
        && !has_queued_transfers
        && !w.player_beds.iter().any(|(d, _)| *d == w.dim)
        && !w.streaming.busy()
}

impl Game<'_> {
    /// `n` more region games made on threads of their own.
    fn request_region_games(&mut self, n: usize) {
        let res = self.static_resources();
        for _ in 0..n {
            let (tx, rx) = std::sync::mpsc::channel();
            let (pack, options, settings) = (
                self.pack.clone(),
                self.options.clone(),
                self.settings.clone(),
            );
            let spawned = std::thread::Builder::new()
                .name("Region game maker".into())
                .spawn(move || {
                    let made = super::integrated::server_game(res, pack, options, settings)
                        .map(Box::new)
                        .map_err(|e| e.to_string());
                    let _ = tx.send(made);
                });
            if spawned.is_ok() {
                self.regions.factory.push(rx);
            }
        }
    }

    /// Keeps [`SPARE_GAMES`] ready, and as many more as region threads found missing: a region splits itself at
    /// the end of its tick and takes a game for the new region from them.
    fn stock_spares(&mut self) {
        self.collect_region_games();
        let wanted = self.regions.spares.wanted.swap(0, Ordering::Relaxed);
        let have = self.regions.spares.len() + self.regions.factory.len();
        let want = (SPARE_GAMES + wanted).min(MAX_SPARES);
        if have < want {
            self.request_region_games(want - have);
        }
    }

    /// The region games made since, set up for the level in place and kept.
    fn collect_region_games(&mut self) {
        let mut i = 0;
        while i < self.regions.factory.len() {
            match self.regions.factory[i].try_recv() {
                Ok(made) => {
                    self.regions.factory.remove(i);
                    match made {
                        Ok(mut w) => {
                            // On the server's thread, whichever step asked: a slow one is logged by name.
                            let mut laps = SplitLaps::new("spare game");
                            w.copy_world_settings_from(self);
                            laps.lap("settings");
                            w.regions.worker = true;
                            w.next_entity = 0;
                            w.regions.entity_id_end = 0;
                            self.regions.spares.give(w);
                            laps.lap("give");
                            laps.finish();
                        }
                        Err(e) => log::warn!("a region game could not be made: {e}"),
                    }
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => i += 1,
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    self.regions.factory.remove(i);
                }
            }
        }
    }

    /// The resources as a region game holds them: its own handle, made once and kept for the server's life.
    pub(super) fn static_resources(&mut self) -> &'static Arc<Resources> {
        match self.regions.static_res {
            Some(r) => r,
            None => {
                let r: &'static Arc<Resources> = Box::leak(Box::new(Arc::clone(&self.res)));
                self.regions.static_res = Some(r);
                r
            }
        }
    }

    /// What every region game shares with the server's: the world's settings and tables, as they are now
    /// (copied again when they change: `/gamerule`, `/difficulty`, `/reload`).
    pub(super) fn copy_world_settings_from(&mut self, from: &Game<'_>) {
        self.level.clone_from(&from.level);
        self.level_shapes.clone_from(&from.level_shapes);
        self.world_root.clone_from(&from.world_root);
        // The level's save folder: the region saves the chunks and entities it unloads itself.
        self.save = Arc::clone(&from.save);
        self.world_biomes = from.world_biomes.clone();
        self.end.set_locator(from.end.locator());
        if self.dim != from.dim {
            self.dim = from.dim;
            // Its entities are the level's it now holds: bound under the level it was made for (a spare game is
            // made in the Overworld), a lookup by id in another level's region looked for them in a level it does
            // not hold and found nothing (`/kill` of the End's dragon in the island's region).
            let journal = self.resident_entities.table.borrow().producer();
            self.bind_resident_owners(&journal, self.dim.key(), true);
        }
        // The task queues are the server's, one set for all its games, and so is the global tick.
        self.regions.tasks = Arc::clone(&from.regions.tasks);
        self.regions.global = Arc::clone(&from.regions.global);
        self.serving_flags = from
            .serving_flags
            .clone()
            .or_else(|| from.serving.as_ref().map(|s| s.debug_flags()));
        // The native mods' open world: the same handles, delayed tasks, HTTP queue and detached command replies on every thread.
        self.native_lifecycle
            .share_world_from(&from.native_lifecycle);
        self.refresh_prediction_epoch();
        self.native_commands.replies = from.native_commands.replies.clone();
        self.world_flat = from.world_flat;
        self.world_debug = from.world_debug;
        self.copy_distances_from(from);
        // The server's tables, shared: building them reads every item and recipe file from disk.
        self.world_tables = from.world_tables.clone();
        self.server_loot = from.server_loot.clone();
        self.server_items.clone_from(&from.server_items);
        // The ban, op and whitelist lists, shared: a ban the anticheat makes on a region's thread is the server's.
        self.server_lists.clone_from(&from.server_lists);
        self.copy_region_permissions(from);
        self.share_spawn_conditions();
        self.copy_tick_settings_from(from);
        self.lend_scoreboard_from(from);
        self.copy_command_tables_from(from);
    }

    /// The view and simulation distance its players' tickets reach (`update_chunk_tickets`), which a running
    /// server may be given anew (`config set`, the management protocol, a mod).
    fn copy_distances_from(&mut self, from: &Game<'_>) {
        self.settings.render_distance = from.settings.render_distance;
        self.settings.simulation_distance = from.settings.simulation_distance;
    }

    /// Whether `chunk` of the current dimension is owned or held by another game of this server
    /// (another resident region, the server's still-held set, a lent region on the server, or a
    /// section this region is leaving): saved-chunk deletion (`level_delete_chunks`) must never
    /// erase it from disk.
    pub(in crate::game) fn chunk_owned_elsewhere(&self, chunk: (i32, i32)) -> bool {
        let leaving = self
            .regions
            .leaving
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        is_chunk_owned_elsewhere(
            self.regions.link.as_ref(),
            &leaving,
            self.regions.resident.get(&self.dim),
            chunk,
        )
    }

    /// What a command is parsed against, as the server's game has it: the command tree and the registries (item
    /// ids, effects, recipes, functions, loot tables...). A region runs its players' commands itself, so
    /// `/give Bob minecraft:diamond` must find the item there. Built once by the server and copied when a
    /// datapack reload changes the server's revision, not at every lend.
    fn copy_command_tables_from(&mut self, from: &Game<'_>) {
        // The functions a command runs (`/function`, a command block's), loaded by the server's game.
        let fns_changed = self.fns.share_from(&from.fns);
        let (a, b) = (&self.ui.registries, &from.ui.registries);
        let same = a.items.len() == b.items.len()
            && a.functions.len() == b.functions.len()
            && a.recipes.len() == b.recipes.len()
            && a.loot_tables.len() == b.loot_tables.len()
            && a.effects.len() == b.effects.len();
        if same && !fns_changed && !a.items.is_empty() {
            return;
        }
        let permission = self.ui.registries.permission;
        self.ui.registries.clone_from(&from.ui.registries);
        self.ui.registries.permission = permission;
        self.ui.registries.sender = None;
        self.ui.dispatcher =
            crate::game::chat::SessionDispatcher(Arc::clone(&from.ui.dispatcher.0));
    }

    /// What can change from tick to tick that a region reads but never writes: the rules, the difficulty, the
    /// clock, the border, the ticket levels.
    pub(super) fn copy_tick_settings_from(&mut self, from: &Game<'_>) {
        self.copy_clock_from(from);
        self.tickets
            .copy_region_state_from(&from.tickets, self.creatures.projectiles.iter());
    }

    /// [`Self::copy_tick_settings_from`] but the ticket levels, which a resident region keeps for its own players.
    pub(super) fn copy_clock_from(&mut self, from: &Game<'_>) {
        // Every region, every tick, on the server's thread: what rarely changes (the rules are a map, the
        // border a shape) is compared, and copied only when it differs; the clock is a few hundred bytes.
        if self.ui.rules != from.ui.rules {
            self.ui.rules.clone_from(&from.ui.rules);
        }
        self.ui.difficulty = from.ui.difficulty;
        self.clock.clone_from(&from.clock);
        self.ticks = from.ticks;
        if self.border != from.border {
            self.border.clone_from(&from.border);
        }
        from.copy_dim_borders_into(&mut self.regions.dim_borders);
        self.level.difficulty_locked = from.level.difficulty_locked;
    }

    /// Whether `borders` already matches this game's active border and every parked level's border.
    pub(super) fn dim_borders_match(
        &self,
        borders: &FxHashMap<Dim, horizon_client::worldborder::WorldBorder>,
    ) -> bool {
        borders.len() == 1 + self.levels.parked.len()
            && borders.get(&self.dim) == Some(&self.border)
            && self
                .levels
                .parked
                .iter()
                .all(|(dim, level)| borders.get(dim) == Some(&level.border))
    }

    /// Copies every open dimension's world border from `self` into `out` (skipping allocation when
    /// unchanged).
    pub(super) fn copy_dim_borders_into(
        &self,
        out: &mut FxHashMap<Dim, horizon_client::worldborder::WorldBorder>,
    ) {
        if self.regions.worker {
            if *out != self.regions.dim_borders {
                out.clone_from(&self.regions.dim_borders);
            }
            if out.get(&self.dim) != Some(&self.border) {
                out.insert(self.dim, self.border.clone());
            }
            return;
        }
        if self.dim_borders_match(out) {
            return;
        }
        out.clear();
        out.insert(self.dim, self.border.clone());
        for (&dim, level) in &self.levels.parked {
            out.insert(dim, level.border.clone());
        }
    }

    /// The next entity ids this region game hands out: a block of its own from `pool` (the one global counter)
    /// when the one it has runs low, so no two threads ever give out the same id. An id is handed out once in
    /// the server's life, so nothing remembered under an id in a fresh block can belong to an earlier entity.
    pub(super) fn refill_entity_ids(&mut self, pool: &AtomicU32) {
        refill_id_block(pool, &mut self.next_entity, &mut self.regions.entity_id_end);
    }
}

/// Takes a new block of ids from `pool` into (`next`, `end`) when fewer than [`ID_REFILL`] are left in the
/// current one. The counter saturates below `u32::MAX` instead of wrapping onto ids in use, so a world that
/// really runs out of ids says so (`Game::entity_ids_exhausted`) and spawns nothing.
fn refill_id_block(pool: &AtomicU32, next: &mut u32, end: &mut u32) {
    if end.saturating_sub(*next) >= ID_REFILL {
        return;
    }
    let start = pool
        .try_update(Ordering::Relaxed, Ordering::Relaxed, |at| {
            Some(at.saturating_add(ID_BLOCK))
        })
        .unwrap_or(u32::MAX);
    *next = start;
    *end = start.saturating_add(ID_BLOCK);
}

impl Game<'_> {
    /// Makes this game's streamer the region's `link` stands for: it holds the chunks of the sections the region
    /// owns in the level's map and no others, so a chunk is never finished in two games, and it runs.
    pub(super) fn own_region_streaming(&mut self, link: &RegionLink) {
        let (shared, id) = (Arc::clone(&link.shared), link.id);
        let leaving = Arc::clone(&self.regions.leaving);
        self.streaming.set_own(Some(Arc::new(move |x, z| {
            let owner = shared.map.owner_of_chunk((x, z)).filter(|o| o.id == id)?;
            Some(Tenure {
                since: owner.since,
                open: !shared.server_holds((x, z))
                    && !leaving
                        .read()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .contains(&(x >> SECTION_SHIFT, z >> SECTION_SHIFT)),
            })
        })));
        self.streaming.paused = false;
        self.streaming.remote = false;
    }

    /// Takes a player kit from this game's host together with their `CombatTracker`.
    pub(super) fn take_player_kit(&mut self, conn: u32, dim: Dim) -> Option<super::lan::PlayerKit> {
        let mut kit = self.lan.as_mut()?.take_player_kit(conn, dim)?;
        kit.combat = self.guest_combat.remove(&conn);
        Some(kit)
    }

    /// Gives a player kit to this game's host together with their `CombatTracker`.
    pub(super) fn give_player_kit(&mut self, mut kit: super::lan::PlayerKit, dim: Dim) {
        let conn = kit.guest.conn;
        if let Some(combat) = kit.combat.take() {
            self.guest_combat.insert(conn, combat);
        } else {
            self.guest_combat.remove(&conn);
        }
        if let Some(host) = self.lan.as_mut() {
            host.give_player_kit(kit, dim);
        }
    }

    /// Moves `guest_combat` trackers for `conns` into a newly split region game `dest`.
    pub(super) fn lend_guest_combat(&mut self, dest: &mut Game<'_>, conns: &[u32]) {
        for &conn in conns {
            if let Some(combat) = self.guest_combat.remove(&conn) {
                dest.guest_combat.insert(conn, combat);
            }
        }
    }

    /// Region `part` of the level in place, moved into region game `w`: its chunks with their block entities,
    /// block and fluid ticks and random-tick caches, every entity that stands in it, and what is kept by block or
    /// by entity in it.
    pub(super) fn lend_region(&mut self, w: &mut Game<'_>, mut part: RegionPart) {
        // The region streams its own chunks (it loads, generates, lights and unloads them on its thread): its
        // streamer is one more of the level's, with the same generator and workers, and takes in what the lender's
        // had for the chunks that move. A game that was a region of this level before keeps its streamer.
        if w.regions.link.is_none() {
            w.streaming = self.streaming.fork();
        }
        let unlit = self
            .streaming
            .release_columns(part.world.chunks.keys().copied());
        w.streaming.adopt_columns(part.world.chunks.values());
        part.world.dirty_light.extend(unlit);
        w.world = part.world;
        w.block_ticks = part.ticks;
        w.tick_chunks.clear();
        for &key in w.world.chunks.keys() {
            if w.block_ticks.has_pending(ChunkPos::new(key.0, key.1)) {
                w.tick_chunks.wait(key);
            }
        }
        w.random_tick_sections = part.sections;
        w.rand_sequences = part.sequences;
        w.mobs.extend(part.mobs);
        w.creaking.lend_scanned(part.scanned);
        w.dropped.extend(part.dropped);
        w.orbs.extend(part.orbs);
        w.creatures.projectiles.extend(part.projectiles);
        w.falling.extend(part.falling);
        w.paintings.extend(part.paintings);
        w.item_frames.extend(part.item_frames);
        w.armor_stands.extend(part.armor_stands);
        w.cushions.extend(part.cushions);
        w.others.append(&mut part.others.into_iter().collect());
        let mut general = part.general;
        w.boats.extend(part.boats);
        w.carts.extend(part.carts);
        w.bolts = part.bolts;
        w.crystals.extend(part.crystals);
        for d in part.dragons {
            w.dragon.push(d);
        }
        w.breath_clouds
            .append(&mut part.breath_clouds.into_iter().collect());
        w.tridents.extend(part.tridents);
        w.rockets.extend(part.rockets);
        w.ominous_spawners
            .append(&mut part.ominous_spawners.into_iter().collect());
        w.tnts.extend(part.tnts);
        w.hoppers = part.hoppers;
        w.jukebox_sounds = part.jukebox_sounds;
        w.lid_openers = part.lid_openers;
        w.knot_ids = part.knot_ids;
        w.lectern_pulses = part.lectern_pulses;
        animations::install(&mut w.be_anims, &mut part.anims);
        // The ids of the region's entities: what is remembered of each goes with them.
        let mut ids: Vec<u32> = w.mobs.iter().map(|m| m.id).collect();
        ids.extend(w.dropped.iter().map(|d| d.id));
        ids.extend(w.boats.iter().map(|b| b.id));
        ids.extend(w.carts.iter().map(|c| c.id));
        ids.extend(w.armor_stands.iter().map(|s| s.id));
        ids.extend(w.orbs.iter().map(|o| o.id));
        ids.extend(w.creatures.projectiles.iter().map(|p| p.id));
        ids.extend(w.falling.iter().map(|f| f.id));
        ids.extend(w.tnts.iter().map(|t| t.id));
        ids.extend(w.tridents.iter().map(|t| t.id));
        ids.extend(w.rockets.iter().map(|r| r.id));
        ids.extend(w.crystals.iter().map(|c| c.id));
        ids.extend(w.dragon.iter().flat_map(|d| d.entity_ids()));
        ids.extend(w.bolts.iter().map(|b| b.id));
        ids.extend(w.ominous_spawners.iter().map(|o| o.id));
        ids.extend(w.breath_clouds.iter().map(|b| b.id));
        ids.extend(w.paintings.iter().map(|p| p.id));
        ids.extend(w.item_frames.iter().map(|f| f.id));
        ids.extend(w.cushions.iter().map(|c| c.id));
        ids.extend(w.others.iter().map(|o| o.id));
        ids.extend(general.iter().map(|g| g.id));
        let moved_ids: FxHashSet<u32> = ids.iter().copied().collect();
        for id in ids {
            (self.persist.stored_items).move_to(id, &mut w.persist.stored_items);
            if let Some(attached) = self.entity_attachments.remove(&id) {
                w.entity_attachments.insert(id, attached);
            }
            if let Some(u) = self.persist.uuids.remove(&id) {
                w.persist.uuids.insert(id, u);
            }
            if let Some(t) = self.persist.raw.remove(&id) {
                w.persist.raw.insert(id, t);
            }
            if let Some(t) = self.persist.custom.remove(&id) {
                w.persist.custom.insert(id, t);
            }
            if let Some(slots) = self.persist.passenger_slots.remove(&id) {
                w.persist.passenger_slots.insert(id, slots);
            }
            if self.persist.unsaved.remove(&id) {
                w.persist.unsaved.insert(id);
            }
            if let Some(v) = self.persist.no_physics.remove(&id) {
                w.persist.no_physics.insert(id, v);
            }
            if let Some(v) = self.persist.forced_meta.remove(&id) {
                w.persist.forced_meta.insert(id, v);
            }
            if self.persist.score_destroyed.remove(&id) {
                w.persist.score_destroyed.insert(id);
            }
            if let Ok(i) = self.persist.live.binary_search_by_key(&id, |e| e.0) {
                let (id, kind, _) = self.persist.live.remove(i);
                if let Err(j) = w.persist.live.binary_search_by_key(&id, |e| e.0) {
                    w.persist.live.insert(j, (id, kind, true));
                }
            }
            if self.died.remove(&id) {
                w.died.insert(id);
            }
            if let Some(v) = self.love_cause.remove(&id) {
                w.love_cause.insert(id, v);
            }
            if let Some(v) = self.last_hurt_by_player.remove(&id) {
                w.last_hurt_by_player.insert(id, v);
            }
            // Who led it to its death: the server's lead tick would drop it for a mob it does not hold.
            if let Some(v) = self.lead_killers.remove(&id) {
                w.lead_killers.insert(id, v);
            }
            // In a portal or cooling down from one: it goes on where it ticks now.
            if let Some(v) = self.portals.level.entities.remove(&id) {
                w.portals.level.entities.insert(id, v);
            }
        }
        // Unsimulated entities (`persist.unknown`) and anonymous entity NBT (`persist.anon`)
        // travel with the chunks that hold them; restored vehicle UUIDs are copied so neither
        // side spawns a duplicate chunk copy.
        for &chunk_key in w.world.chunks.keys() {
            if let Some(tags) = self.persist.unknown.remove(&chunk_key) {
                w.persist.unknown.entry(chunk_key).or_default().extend(tags);
                if let Some(data) = self.persist.unknown_custom.remove(&chunk_key) {
                    w.persist
                        .unknown_custom
                        .entry(chunk_key)
                        .or_default()
                        .extend(&data);
                }
            }
        }
        let anon_keys: Vec<_> = self
            .persist
            .anon
            .iter()
            .filter_map(|(k, (pos, _))| {
                let c = ((pos.x.floor() as i32) >> 4, (pos.z.floor() as i32) >> 4);
                w.world.chunks.contains_key(&c).then(|| k.clone())
            })
            .collect();
        for key in anon_keys {
            if let Some(entry) = self.persist.anon.remove(&key) {
                w.persist.anon.insert(key, entry);
            }
        }
        w.persist
            .restored
            .extend(self.persist.restored.iter().copied());
        if !general.is_empty() {
            if let Some(level) = self.level(self.dim.id()).or_else(|| w.level(self.dim.id())) {
                for row in &mut general {
                    w.rebind_transferred_entity_in(self.dim, level.epoch(), row.id, row);
                }
            }
            w.resident_entities.general.rows.extend(general);
            w.resident_entities.general.mount_writes =
                w.resident_entities.general.mount_writes.wrapping_add(1);
        }
        // Occupied player beds in the lent chunks move with them, so the region
        // holding each bed frees it when its sleeper leaves.
        let dim = self.dim;
        self.player_beds.retain(|&(d, head)| {
            let chunk = (head[0].div_euclid(16), head[2].div_euclid(16));
            if d == dim && w.world.chunks.contains_key(&chunk) {
                if !w.player_beds.contains(&(d, head)) {
                    w.player_beds.push((d, head));
                }
                false
            } else {
                true
            }
        });
        if w.persist.joined_seq == horizon_client::join_seq::JoinSeq::default() {
            w.persist.joined_seq = self.persist.joined_seq;
        } else {
            w.persist.joined_seq = w.persist.joined_seq.min(self.persist.joined_seq);
        }
        self.end
            .lend_region_state(&mut w.end, &moved_ids, |c| w.world.chunks.contains_key(&c));
        for watched in self
            .watched_vehicles
            .extract_if(.., |v| v.dim == dim && moved_ids.contains(&v.id))
        {
            w.watched_vehicles.push(watched);
        }
        let dim_id = self.dim.id();
        for (key, viewers) in self.mod_container_viewers.extract_if(|&(d, pos), _| {
            d == dim_id && w.world.chunks.contains_key(&(pos.0 >> 4, pos.2 >> 4))
        }) {
            w.mod_container_viewers.insert(key, viewers);
        }
        w.lend_raids_from(self);
        w.world.game_time = self.world.game_time;
        w.world.day_time = self.world.day_time;
        w.world.weather = self.world.weather;
        w.world.health_rules = self.world.health_rules;
        w.world.watched = self.world.watched.clone();
    }

    /// The players this game's host holds, and their fishing hooks, bound to this game's own entity table: after
    /// a region's were lent to it, or came home. A lent player left bound to the server's table had its turns on
    /// the region's thread take it out of the server's table and put it back there, and a server tick that ended
    /// in between found it still out and stopped the server (`UnbalancedPass`).
    pub(super) fn bind_lan_residents(&mut self) {
        let journal = self.resident_entities.table.borrow().producer();
        self.bind_specialized_resident_owners(&journal);
    }

    /// Region game `w`'s `PORTAL` tickets, this game's again with its ground.
    fn take_portal_tickets_back(&mut self, w: &mut Game<'_>) {
        self.tickets
            .give_portal_tickets(w.tickets.take_portal_tickets(|_| true));
    }

    /// Region game `w`'s part of the level back in place (after the level's own data, in region order), with
    /// what its tick left for the server: level events, spills, sounds and particles for the network.
    pub(super) fn take_region_back(&mut self, w: &mut Game<'_>, chunks: &[ChunkPos]) {
        // Complete a deferred routine save while the region still owns all of its chunks,
        // entities, players, and pending portal arrivals (before landing resets its save state).
        if !self.regions.worker {
            w.flush_pending_save_for_landing();
        }
        // What the region remembers of entities that died there dies with them, before it is handed back: a
        // stale record would outlive its id and be inherited by whichever entity reuses it.
        w.prune_entity_memory();
        // Its game is recycled: what its commands still owe an answer for comes here.
        self.take_pending_answers(w);
        // Live pearls moved here keep their ticking ticket across the merge or landing.
        self.tickets.absorb_ender_pearls(&mut w.tickets);
        self.take_portal_tickets_back(w);
        self.merge_region_scores(w);
        self.take_maps_back(w);
        self.take_raids_back(w);
        self.take_level_owned_back(w);
        let stand_in = self.world.stand_in();
        let mut region_world = std::mem::replace(&mut w.world, stand_in);
        // Entities the region's chunks loaded that it has not added yet go to the server's list: its next
        // spawn step adds them, into the chunks that are home now.
        let waiting = std::mem::take(&mut region_world.loaded_entities);
        self.world.loaded_entities.extend(waiting);
        let region_ticks = std::mem::take(&mut w.block_ticks);
        let region_sections = std::mem::take(&mut w.random_tick_sections);
        let world = &mut self.world;
        std::thread::scope(|scope| {
            let back = Transfer::start(scope, move || world.take_back(region_world));
            self.block_ticks.take_back(region_ticks, chunks);
            self.random_tick_sections.take_back(region_sections);
            if let Err(e) = back.join() {
                std::panic::resume_unwind(e);
            }
        });
        w.tick_chunks.clear();
        for &pos in chunks {
            if self.block_ticks.has_pending(pos) {
                self.tick_chunks.wait((pos.x, pos.z));
            }
        }
        // The chunks are this game's streamer's now, as they were its lender's before.
        let unlit = w
            .streaming
            .release_columns(chunks.iter().map(|c| (c.x, c.z)));
        self.world.dirty_light.extend(unlit);
        self.streaming.adopt_columns(
            chunks
                .iter()
                .filter_map(|c| self.world.chunks.get(&(c.x, c.z))),
        );
        self.mobs.append(&mut w.mobs);
        self.guest_combat.extend(w.guest_combat.drain());
        self.creaking.take_scanned_back(&mut w.creaking);
        self.dropped.append(&mut w.dropped);
        self.orbs.append(&mut w.orbs);
        self.creatures
            .projectiles
            .append(&mut w.creatures.projectiles);
        self.falling.append(&mut w.falling);
        self.paintings.append(&mut w.paintings);
        self.item_frames.append(&mut w.item_frames);
        self.armor_stands.append(&mut w.armor_stands);
        self.cushions.append(&mut w.cushions);
        self.others.append(&mut w.others);
        self.boats.append(&mut w.boats);
        self.carts.append(&mut w.carts);
        self.bolts.append(&mut w.bolts);
        self.crystals.append(&mut w.crystals);
        // The End fight's own goes with the fight (`take_level_owned_back`).
        let fight_dragon = w.fight_dragon_id();
        for d in w.dragon.extract_if(|d| Some(d.id) != fight_dragon) {
            self.dragon.push(d);
        }
        self.breath_clouds.append(&mut w.breath_clouds);
        self.tridents.append(&mut w.tridents);
        self.rockets.append(&mut w.rockets);
        self.ominous_spawners.append(&mut w.ominous_spawners);
        self.tnts.append(&mut w.tnts);
        self.hoppers.extend(w.hoppers.drain());
        self.jukebox_sounds.extend(w.jukebox_sounds.drain());
        self.lid_openers.extend(w.lid_openers.drain());
        self.knot_ids.extend(w.knot_ids.drain());
        self.lectern_pulses.append(&mut w.lectern_pulses);
        animations::absorb(&mut self.be_anims, &mut w.be_anims);
        self.persist.uuids.append(&mut w.persist.uuids);
        (self.persist.stored_items).absorb(&mut w.persist.stored_items);
        self.persist.raw.extend(w.persist.raw.drain());
        self.persist.custom.extend(w.persist.custom.drain());
        self.persist
            .passenger_slots
            .extend(w.persist.passenger_slots.drain());
        for (key, tags) in w.persist.unknown.drain() {
            self.persist.unknown.entry(key).or_default().extend(tags);
            if let Some(data) = w.persist.unknown_custom.remove(&key) {
                self.persist
                    .unknown_custom
                    .entry(key)
                    .or_default()
                    .extend(&data);
            }
        }
        self.persist.anon.extend(w.persist.anon.drain());
        self.persist.unsaved.extend(w.persist.unsaved.drain());
        self.persist.no_physics.extend(w.persist.no_physics.drain());
        self.persist
            .forced_meta
            .extend(w.persist.forced_meta.drain());
        self.persist.restored.extend(w.persist.restored.drain());
        self.persist
            .score_destroyed
            .extend(w.persist.score_destroyed.drain());
        for (id, kind, _) in w.persist.live.drain(..) {
            if let Err(i) = self.persist.live.binary_search_by_key(&id, |e| e.0) {
                self.persist.live.insert(i, (id, kind, true));
            }
        }
        self.persist.joined_seq = self.persist.joined_seq.min(w.persist.joined_seq);
        self.persist.removals.append(&mut w.persist.removals);
        self.entity_attachments.extend(w.entity_attachments.drain());
        if !w.resident_entities.general.rows.is_empty() {
            w.resident_entities.general.rows.for_each_quiet(|row| {
                self.rebind_transferred_entity(row.id, row);
            });
            self.resident_entities
                .general
                .rows
                .append(&mut w.resident_entities.general.rows);
            self.resident_entities.general.mount_writes =
                self.resident_entities.general.mount_writes.wrapping_add(1);
        }
        self.died.extend(w.died.drain());
        self.love_cause.extend(w.love_cause.drain());
        self.last_hurt_by_player
            .extend(w.last_hurt_by_player.drain());
        self.lead_killers.extend(w.lead_killers.drain());
        self.portals
            .level
            .entities
            .extend(w.portals.level.entities.drain());
        for bed in w.player_beds.drain(..) {
            if !self.player_beds.contains(&bed) {
                self.player_beds.push(bed);
            }
        }
        self.end.take_region_state_back(&mut w.end);
        self.watched_vehicles.append(&mut w.watched_vehicles);
        self.mod_container_viewers
            .extend(w.mod_container_viewers.drain());
        // Portal arrivals still waiting for the region's ground, and its far references, are the server's now.
        for (_, parcel) in w.take_arrivals_by(|_, _| Some(())) {
            self.give_arrivals(parcel);
        }
        self.regions.crossing.absorb(&mut w.regions.crossing);
        if !self.regions.worker {
            self.arrivals_region_home(w.regions.saves.saved);
        } else if self.regions.saves.saved != w.regions.saves.saved {
            let mine = self.regions.saves.saved > w.regions.saves.saved;
            let ahead = if mine { self.queue_id() } else { w.queue_id() };
            self.regions.tasks.arrivals.merges_ahead(ahead);
        }
        self.regions
            .saves
            .absorb(&mut w.regions.saves, self.regions.worker);
        if !self.regions.worker {
            // Landing back onto the server game: its chunks are home and entity files are
            // per-chunk, so adopt held/waiting parcels and preserve `resave` for any parcel
            // written in an earlier round than the server's last completed round.
            self.adopt_parcels_for_landing();
        }
        // What the region's tick left for the server's game, after the server's own.
        self.level_events.append(&mut w.level_events);
        self.pending.absorb(std::mem::take(&mut w.pending));
        self.spill.absorb(std::mem::take(&mut w.spill));
        self.creatures
            .lan_sounds
            .append(&mut w.creatures.lan_sounds);
        self.creatures
            .lan_particles
            .append(&mut w.creatures.lan_particles);
        self.lan_events.append(&mut w.lan_events);
        self.lan_block_events.append(&mut w.lan_block_events);
        self.lan_entity_events.append(&mut w.lan_entity_events);
        self.lan_critical_hits.append(&mut w.lan_critical_hits);
        self.lan_cushion_breaks.append(&mut w.lan_cushion_breaks);
        self.lan_songs.append(&mut w.lan_songs);
        self.lan_kinetic_hits.append(&mut w.lan_kinetic_hits);
        self.lan_global_events.append(&mut w.lan_global_events);
        self.level_teleports.append(&mut w.level_teleports);
        self.server_trips.append(&mut w.server_trips);
        // The region's running game tests move with its chunks and its test block.
        self.take_game_tests_back(w);
        w.rand_sequences = Default::default();
    }
}

/// Whether the level's world phases run by regions on threads of their own. Off unless asked for by name:
/// `HORIZON_REGIONS=1` (`[regions] enabled = true` in `server.toml` sets it; `0` or unset is off), so the generic
/// parallel tick setting never splits a world. It also needs the parallel tick on (`HORIZON_PARALLEL_TICK=0`
/// keeps every tick serial) and `HORIZON_REGION_THREADS=0` turns it off.
pub(super) fn region_threads_on() -> bool {
    #[cfg(test)]
    if tests::REGIONS_FORCED.with(std::cell::Cell::get) {
        return true;
    }
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        std::env::var("HORIZON_REGIONS").is_ok_and(|v| matches!(v.trim(), "1" | "on" | "true"))
            && std::env::var("HORIZON_REGION_THREADS").map_or(true, |v| v.trim() != "0")
    }) && horizon_client::parallel::parallel_tick() > 0
}

impl Game<'_> {
    /// The world phases of this tick by regions, on threads of their own. With players in two or more separate
    /// areas of the level, it is split into regions: each region's chunks, entities and players move into a
    /// region game that keeps them (a resident region) and ticks them on a thread of its own, its players' packets
    /// and network turn included. They stay there, splitting and merging by themselves: nothing in ordinary
    /// play (chat, commands, joins, leaves, deaths, saves) brings a region home; only closing the world and
    /// the save on exit land them. The serial phases that follow always run, on what this thread still holds:
    /// what no region owns, and the whole level in a tick the regions are back (regions off, or every level
    /// landed).
    pub(super) fn tick_world_regions(&mut self) -> Result<()> {
        if self.regions.worker {
            return Ok(());
        }
        // The raids and the fight its regions gave up, with or without a region left to ask for them.
        self.take_in_level_owned();
        // Entities regions handed to this level while another was in place, and its mobs' far references.
        self.adopt_waiting_parcels();
        // Retry any landed region save obligation or crossed-entity resave that failed earlier.
        self.retry_pending_landed_saves();
        self.resolve_far_refs();
        // The global tick: what the regions sent since, applied to the level before it ticks.
        if region_threads_on() {
            self.record_home_census();
            self.tick_global();
            // The dead players regions handed over to respawn in another level, who died in this one.
            self.deliver_respawn_handoffs();
            // A player away in a region who logged in again; the server's lists as changed since.
            self.kick_away_duplicates();
            self.reconcile_server_lists();
        }
        // The server's own ids come from the shared pool whenever its block runs low, whichever level ticks and
        // split or not: a level that is never split (the End) spawning past its block would hand out the ids
        // the region games of other levels are about to take.
        if self.regions.entity_id_end != 0
            && let Some(pool) = self.regions.entity_pool.clone()
        {
            self.refill_entity_ids(&pool);
        }
        if !region_threads_on() {
            // The parallel tick went off with regions out: they come back, or their chunks, entities and players
            // stay frozen away from the server.
            self.land_level_residents();
            return Ok(());
        }
        let dim = self.dim;
        let entered = std::time::Instant::now();
        // `/tick step` counts the ticks it runs; a region on its own schedule would not. A step that arrives with
        // the freeze finds the regions still out.
        if self.clock.frozen() {
            self.land_frozen_level();
            return Ok(());
        }
        if let Some(set) = self.regions.resident.remove(&dim) {
            self.regions.prof.note_resident();
            // What the server's own tick left in ground a resident region owns goes to that region, and the chunks
            // it still holds there are kept from the region's streamer until its own has unloaded them.
            self.hand_off_strays(Some(&set.shared));
            self.route_portal_arrivals(Some(&set.shared));
            self.route_end_gateway_arrivals(Some(&set.shared));
            set.shared
                .set_server_held(self.world.chunks.keys().copied());
            if let Some(set) = self.resident_turn(set, false) {
                // They tick on their own threads, on their own schedules: nothing here waits for them.
                self.regions.resident.insert(dim, set);
            }
            // Landed whole (something needs the server's thread): the level ticks on this thread, and is split
            // again at the start of the next tick.
            return Ok(());
        }
        // A player a command or a native mod just sent to another level waits for the server's hand to move them
        // (`run_level_teleports`, later in this tick): lent to a region now, they would not be found and the
        // teleport would be lost. The same for a portal trip whose vehicle waits in a parked level on this
        // thread (`arrive_vehicle`). The level is split again once they have run.
        if !self.level_teleports.is_empty() || self.has_parked_vehicle_trip(dim) {
            return Ok(());
        }
        let Some(host) = self.lan.as_ref() else {
            return Ok(());
        };
        let view = host.hub.config.view_distance.clamp(2, 32);
        let players: Vec<(i32, i32)> = host
            .hub
            .guests
            .iter()
            .filter(|g| host.hub.here(g) && !g.is_virtual_operator())
            .map(|g| {
                (
                    (g.position[0].floor() as i32) >> 4,
                    (g.position[2].floor() as i32) >> 4,
                )
            })
            .collect();
        if players.len() < 2 {
            self.regions.spares.set_initial_demand(0);
            return Ok(());
        }
        // A raid's area and the End's island in its fight stay whole in one region.
        if self.dimension_type().has_ender_dragon_fight && self.holds_fight() {
            self.load_fight();
        }
        let mut laps = SplitLaps::new("split");
        let anchors = self.level_anchors();
        let levels = self.tickets.levels();
        let ticking = self
            .world
            .chunks
            .keys()
            .copied()
            .filter(|&(x, z)| levels.block_ticking(x, z));
        // One chunk wider than a player's view: a player standing still
        // never counts as having left its region.
        let regions = Regions::with_anchors(ticking, &players, view + 1, &anchors);
        if regions.count < 2 {
            self.regions.spares.set_initial_demand(0);
            return Ok(());
        }
        static LAST: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        if LAST.swap(regions.count, Ordering::Relaxed) != regions.count {
            log::info!(
                "ticking {} regions for {} players",
                regions.count,
                players.len()
            );
        }
        laps.lap("cut");
        // Games for the regions: made on demand, kept for the next ticks.
        self.regions.spares.set_initial_demand(regions.count);
        self.collect_region_games();
        let have = self.regions.spares.len();
        if have < regions.count {
            // Not enough games yet: they are made meanwhile, and this tick runs as one.
            let coming = self.regions.factory.len();
            let wanted = (regions.count - have).saturating_sub(coming).min(4);
            if wanted > 0 {
                self.request_region_games(wanted);
            }
            return Ok(());
        }
        self.regions.spares.set_initial_demand(0);
        let games: Vec<Box<Game<'static>>> = (0..regions.count)
            .filter_map(|_| self.regions.spares.take())
            .collect();
        let pool = Arc::clone(
            self.regions
                .entity_pool
                .get_or_insert_with(|| Arc::new(AtomicU32::new(self.next_entity + 1))),
        );
        if self.regions.entity_id_end == 0 {
            self.regions.entity_id_end = self.next_entity;
        }
        self.refill_entity_ids(&pool);
        laps.lap("games");
        // Each region's players, by connection, split off once.
        let region_of_conn: HashMap<u32, usize> = self
            .lan
            .as_ref()
            .map(|h| {
                h.hub
                    .guests
                    .iter()
                    .filter(|g| h.hub.here(g) && !g.is_virtual_operator())
                    .filter_map(|g| {
                        let chunk = (
                            (g.position[0].floor() as i32) >> 4,
                            (g.position[2].floor() as i32) >> 4,
                        );
                        Some((g.conn, regions.of_chunk(chunk)?))
                    })
                    .collect()
            })
            .unwrap_or_default();
        // Wait for any in-flight server-thread async player autosave before lending players out
        // to worker regions so an older snapshot can never overwrite a newer region save.
        let _ = self.finish_player_autosaves(true);
        let mut host = self.lan.take().expect("checked above");
        let mut split_guests = host
            .hub
            .split_guests(regions.count, |conn| region_of_conn.get(&conn).copied());
        let mut trackers = host
            .hub
            .lend_trackers(regions.count, |chunk| regions.of_chunk(chunk))
            .into_iter();
        laps.lap("guests");
        let split = self.split_level(&regions, false);
        laps.lap("split_level");
        let shared = Arc::new(SetShared::default());
        shared.set_forced(&self.streaming.forced);
        // A command on a place of this level runs in the region that owns it (region_scatter.rs).
        self.regions
            .tasks
            .set_level_map(dim, Some(Arc::clone(&shared)));
        let mut set = ResidentSet {
            games: Vec::with_capacity(regions.count),
            lent: Default::default(),
            shared: Arc::clone(&shared),
        };
        let mut lent: FxHashSet<(i32, i32)> = FxHashSet::default();
        for (k, ((part, mut w), (chunks, guests))) in split
            .parts
            .into_iter()
            .zip(games)
            .zip(
                split
                    .chunks
                    .into_iter()
                    .zip(split_guests.iter_mut().map(std::mem::take)),
            )
            .enumerate()
        {
            let mob_ids: Vec<u32> = part.mobs.iter().map(|m| m.id).collect();
            self.lend_region(&mut w, part);
            laps.lap("lend_region");
            // The level's own settings: a game made for another dimension earlier is this one's now.
            w.copy_world_settings_from(self);
            w.regions.saves.inherit_from(&self.regions.saves, false);
            w.refill_entity_ids(&pool);
            self.lend_maps(&mut w);
            self.lend_level_owned(&mut w, &|c| regions.of_chunk(c) == Some(k));
            laps.lap("settings");
            let conns: Vec<u32> = guests.iter().map(|g| g.conn).collect();
            host.hub.away.extend(conns.iter().copied());
            let mut shell = w.lan.take().unwrap_or_else(|| host.region_shell());
            host.lend_region(&mut shell, &conns, &mob_ids, dim, guests);
            if let Some(tracker) = trackers.next() {
                shell.hub.set_tracker(tracker);
            }
            w.lan = Some(shell);
            w.bind_lan_residents();
            self.lend_server_trips(&mut w, &conns);
            self.lend_guest_combat(&mut w, &conns);
            laps.lap("hub");
            // The region claims its sections in the level's map: from here on it owns them.
            let id = self.regions.ids.fetch_add(1, Ordering::Relaxed) + 1;
            let area = regions.area_of(k);
            for (&section, &kind) in &area {
                shared.map.claim(id, section, kind);
            }
            w.regions.area = area;
            w.regions.topology_seen = None;
            w.regions.link = Some(RegionLink {
                shared: Arc::clone(&shared),
                id,
                spares: Arc::clone(&self.regions.spares),
                ids: Arc::clone(&self.regions.ids),
                pool: Arc::clone(&pool),
            });
            if let Some(link) = w.regions.link.clone() {
                w.own_region_streaming(&link);
            }
            for (_, parcel) in self
                .take_arrivals_by(|d, c| (d == dim && regions.of_chunk(c) == Some(k)).then_some(()))
            {
                w.give_arrivals(parcel);
            }
            lent.extend(chunks.iter().map(|c| (c.x, c.z)));
            let mut slot = Slot::new(w, id);
            slot.conns = conns;
            slot.fresh = true;
            set.games.push(slot);
            laps.lap("claim");
        }
        set.lent = Arc::new(lent);
        laps.finish();
        self.lan = Some(host);
        self.regions.prof.note_resident();
        self.regions.prof.add(Step::Split, entered);
        if let Some(set) = self.resident_turn(set, true) {
            self.regions.resident.insert(dim, set);
        }
        Ok(())
    }

    /// The server's turn with the resident regions `set` of the level in place, once a server tick: what their
    /// ticks reported, the watchdog, merges, players handed between them, what is for each region's next tick, and
    /// the server's settings for each region between two ticks.
    /// Each region then goes on with its own schedule on its own thread: nothing here starts a region's tick or
    /// waits for one. `None` once they are back (the tick ran by landing them).
    fn resident_turn(&mut self, mut set: ResidentSet, first: bool) -> Option<ResidentSet> {
        // What their ticks found since the last turn, and the regions that failed or hang, each let go alone.
        for slot in &mut set.games {
            slot.look();
        }
        self.watch_regions(&mut set);
        set.take_in_born();
        if !first {
            if set.games.is_empty() {
                // The watchdog let the last region go.
                self.land_resident_set(set);
                return None;
            }
            self.route_region_chat(Some(&mut set));
            // Players handed off to this level's regions, and those that arrived in it (a command, a portal):
            // each goes to the region that owns where they stand.
            self.deliver_set_handoffs(&mut set);
            // A connection the server holds a guest for is not away, whatever marked it: its packets are the
            // server's again.
            if let Some(host) = self.lan.as_mut() {
                let owned: FxHashSet<u32> = set
                    .games
                    .iter()
                    .flat_map(|s| s.conns.iter().copied())
                    .collect();
                host.hub.release_unowned_away(&owned);
            }
            self.route_strays(&mut set);
            // Raids and the dragon fight a region gave up go on to the region that owns their ground now.
            self.offer_level_owned(&set.shared);
            // The regions with nothing left in them end where they are.
            let mut k = 0;
            while k < set.games.len() {
                if set.games[k].wants.is_some() && self.end_spent_region(&mut set, k) {
                    continue;
                }
                k += 1;
            }
            if set.games.is_empty() {
                self.land_resident_set(set);
                return None;
            }
            if self.lan.is_none() {
                self.regions.prof.landed_because("no host");
                horizon_client::spans::time("regions_land", || self.land_resident_set(set));
                return None;
            }
            // Regions within the merge radius of each other, both between two ticks: one absorbs the other.
            let merging = std::time::Instant::now();
            if self.merge_regions(&mut set) {
                self.regions.prof.add(Step::Split, merging);
            }
        }
        self.stock_spares();
        // Ground a region gave up is the server's to load again, for a join, a portal trip or a forced chunk there.
        if set.shared.map.take_vacated() {
            self.streaming.lent = None;
            let shared = &set.shared;
            Arc::make_mut(&mut set.lent).retain(|&c| !shared.server_owns(c));
            self.streaming.rescan_generation();
        }
        self.streaming.lent = Some(Arc::clone(&set.lent));
        // The server's own streamer keeps to what no resident region owns; a region's streamer loads, lights and
        // saves its own.
        self.streaming
            .set_own(Some(SetShared::vacant_ground(&set.shared)));
        // The level as its regions read it at the start of their ticks.
        set.shared.set_forced(&self.streaming.forced);
        self.publish_global();
        self.deliver_away_out_home();
        let pool = Arc::clone(
            self.regions
                .entity_pool
                .get_or_insert_with(|| Arc::new(AtomicU32::new(self.next_entity + 1))),
        );
        // The server's own game runs on past its block while the set stays out: it takes a new one from the pool
        // whenever it runs low, as the region games do, so its ids never reach a region game's block.
        if self.regions.entity_id_end == 0 {
            self.regions.entity_id_end = self.next_entity;
        }
        self.refill_entity_ids(&pool);
        let copying = std::time::Instant::now();
        let now = std::time::Instant::now();
        let save = self.save_ask();
        let dim_id = self.dim.id();
        let wake = self
            .lan
            .as_ref()
            .is_some_and(|h| h.hub.has_wake_request(dim_id));
        let mut away_out = std::mem::take(&mut self.regions.away_out);
        // The waiting joins' areas where regions hold the ground: only their streamers may load it.
        let joins = self.join_area_in_regions(&set.shared);
        self.regions.join_ready.retain(|c| joins.contains(c));
        for slot in &mut set.games {
            // What is for its next tick, whether or not it is in a tick now: the night skip's wake-up, a save the
            // server ran since, a native mod's packets for its players.
            if wake {
                slot.wake_sent += 1;
                let epoch = slot.wake_sent;
                slot.sleep.1 = 0;
                slot.sleep.2 = 0;
                slot.post(move |w| {
                    if let Some(shell) = w.lan.as_mut() {
                        shell.hub.request_wake(dim_id);
                        shell.hub.wake_epoch = shell.hub.wake_epoch.max(epoch);
                    }
                });
            }
            if save.0 > slot.save_sent {
                slot.save_sent = save.0;
                slot.post(move |w| {
                    if w.regions.saves.needs_ask(save) {
                        w.take_save_ask(save);
                    }
                });
            }
            let (mine, rest): (Vec<_>, Vec<_>) = std::mem::take(&mut away_out)
                .into_iter()
                .partition(|(uuid, ..)| slot.players.iter().any(|p| p.uuid == *uuid));
            away_out = rest;
            if !mine.is_empty() {
                slot.post(move |w| w.send_away_out(mine));
            }
            // Its game, if it is between two ticks: the server's settings and its streamer's forced chunks.
            let held = slot.home(Some(now)).unwrap_or(false);
            if !held {
                slot.missed += 1;
                if slot.missed >= MISSED_LOOKS {
                    if !first && self.post_region_settings(slot, &pool) {
                        slot.missed = 0;
                    } else {
                        slot.cell.want();
                    }
                }
                continue;
            }
            if std::mem::take(&mut slot.keep) {
                // Held for a merge at the next turn.
                continue;
            }
            let Some(w) = slot.game.as_deref_mut() else {
                continue;
            };
            // The clock, the weather, the rules and the border are the global tick's: the region reads its
            // snapshot at the start of its own tick (`Game::read_global`). A game just lent is given the
            // tick's other settings (its ticket levels) here.
            if first || std::mem::take(&mut slot.fresh) {
                w.copy_tick_settings_from(self);
            }
            if save.0 > slot.save_sent {
                w.take_save_ask(save);
                slot.save_sent = save.0;
            }
            w.refill_entity_ids(&pool);
            // The chunks kept loaded whatever the distance (`/forceload`, a mod's ticket) in the sections this
            // region owns are its streamer's to keep.
            sync_region_forced(&self.streaming, &set.shared, slot.uid, w);
            hand_portal_tickets(&mut self.tickets, &set.shared, slot.uid, w);
            self.serve_waiting_joins(w, slot.uid, &set.shared, &joins);
            w.copy_distances_from(self);
            if let (Some(shell), Some(host)) = (w.lan.as_mut(), self.lan.as_ref()) {
                shell.hub.copy_region_settings(&host.hub);
            }
            if let Err(e) = slot.release() {
                log::error!("a region of {} could not start: {e}", self.dim.id());
            }
        }
        // A packet for a player no region reported yet waits for the next turn.
        self.regions.away_out.extend(away_out);
        if wake && let Some(host) = self.lan.as_mut() {
            host.hub.take_wake_request(dim_id);
            host.hub.set_away_sleep(dim_id, (0, 0, 0));
        }
        self.regions.prof.add(Step::Copy, copying);
        // The regions a region split off before this turn read it.
        set.take_in_born();
        for slot in set.games.iter_mut().filter(|s| s.fresh && s.game.is_some()) {
            if let Some(w) = slot.game.as_deref_mut() {
                w.copy_tick_settings_from(self);
                if w.regions.saves.needs_ask(save) {
                    w.take_save_ask(save);
                }
                sync_region_forced(&self.streaming, &set.shared, slot.uid, w);
                // What split off with it may be ground a join waits on.
                self.serve_waiting_joins(w, slot.uid, &set.shared, &joins);
            }
            slot.fresh = false;
            slot.save_sent = save.0;
            if let Err(e) = slot.release() {
                log::error!("a region of {} could not start: {e}", self.dim.id());
            }
        }
        self.record_region_health(&set);
        Some(set)
    }

    /// A busy worker can finish just after the server asks it to park, losing almost a whole tick
    /// waiting for the next turn. Send the routine work through its inbox instead. Things that move
    /// between games or need the server to read the region's ground still have to park.
    fn post_region_settings(&self, slot: &mut Slot, pool: &Arc<AtomicU32>) -> bool {
        if slot.fresh
            || slot.keep
            || slot.wants.is_some()
            || slot.cell.hangs()
            || !self.streaming.forced.is_empty()
            || !self.tickets.portal_tickets().is_empty()
            || !self.pending_spawns.is_empty()
        {
            return false;
        }
        let Some(settings) = self
            .lan
            .as_ref()
            .and_then(|host| host.hub.queued_region_settings())
        else {
            return false;
        };
        let pool = Arc::clone(pool);
        let view = self.settings.render_distance;
        let simulation = self.settings.simulation_distance;
        slot.post(move |w| {
            w.refill_entity_ids(&pool);
            // The server has no forced chunks or joins. Drop any left from its last update.
            w.streaming.forced.clear();
            w.streaming.compact_forced.clear();
            w.regions.join_load.clear();
            w.settings.render_distance = view;
            w.settings.simulation_distance = simulation;
            if let Some(shell) = w.lan.as_mut() {
                settings(&mut shell.hub);
            }
        });
        true
    }

    /// What the waiting joins need of region `uid`, asked while its game `w` is between two ticks: it goes on
    /// with a new player's spawn search where that reached its ground, keeps the ground loading that the search
    /// or a join's area waits on, and reports the area's chunks that are there.
    fn serve_waiting_joins(
        &mut self,
        w: &mut Game<'_>,
        uid: u64,
        shared: &SetShared,
        joins: &FxHashSet<(i32, i32)>,
    ) {
        let owned = |c| shared.map.owner_of_chunk(c).is_some_and(|o| o.id == uid);
        w.regions.join_load.clear();
        if self.dim == super::Dim::Overworld {
            // A search the server's game started: it reads the finder's columns wherever they are, so each game
            // takes it as far as its own ground goes.
            for p in &mut self.pending_spawns {
                if p.5.is_some() || p.1.is_none() {
                    continue;
                }
                match w.server_player_spawn(p.3, &mut p.1) {
                    Ok(feet) => p.5 = Some(feet),
                    Err(c) if owned(c) => w.regions.join_load.push(c),
                    Err(_) => {}
                }
            }
        }
        for &c in joins {
            if owned(c) {
                w.regions.join_load.push(c);
                if w.world.chunks.get(&c).is_some_and(|chunk| chunk.lit) {
                    self.regions.join_ready.insert(c);
                }
            }
        }
    }

    /// The chunks of the Overworld joins' 7x7 areas (`spawn_area_to_load`) that `shared`'s regions own.
    fn join_area_in_regions(&self, shared: &SetShared) -> FxHashSet<(i32, i32)> {
        if self.dim != super::Dim::Overworld {
            return FxHashSet::default();
        }
        self.pending_spawns
            .iter()
            .filter_map(|p| p.5)
            .flat_map(super::initial_spawn::spawn_area)
            .filter(|&c| !shared.server_owns(c))
            .collect()
    }

    /// `/tps`' regions and the night skip's sleep counts, from what the regions last reported.
    fn record_region_health(&mut self, set: &ResidentSet) {
        let rate = self.clock.rate();
        super::health::record_regions(
            self.dim.id(),
            set.games
                .iter()
                .map(|s| {
                    let (tps, _, ms, late) = s.cell.health(rate);
                    super::health::RegionStat {
                        level: self.dim.id().to_owned(),
                        at: s.places.first().map_or((0, 0), |c| (c.0 << 4, c.1 << 4)),
                        chunks: s.chunks,
                        players: s.places.len(),
                        ms,
                        late,
                        tps,
                    }
                })
                .collect(),
        );
        let (mut a, mut s, mut d) = (0, 0, 0);
        for slot in &set.games {
            a += slot.sleep.0;
            s += slot.sleep.1;
            d += slot.sleep.2;
        }
        if let Some(host) = self.lan.as_mut() {
            host.hub.set_away_sleep(self.dim.id(), (a, s, d));
        }
    }

    /// The watchdog: a region whose last tick failed, or whose tick has run past the limit, is let go alone
    /// ([`Game::let_region_go`]); one past five seconds is told of every five seconds.
    fn watch_regions(&mut self, set: &mut ResidentSet) {
        self.regions.last_writes_by = None;
        let mut k = 0;
        while k < set.games.len() {
            if set.games[k].game.is_some() {
                k += 1;
                continue;
            }
            match set.games[k].cell.watch() {
                Watch::Fine(late_ms) => {
                    let slot = &mut set.games[k];
                    if let Some(ms) = late_ms
                        && ms >= 5000.0
                        && slot
                            .told
                            .is_none_or(|t| t.elapsed() >= std::time::Duration::from_secs(5))
                    {
                        slot.told = Some(std::time::Instant::now());
                        let at = slot.places.first().copied().unwrap_or_default();
                        log::warn!(
                            "region {} near chunk {},{} has ticked for {:.1} s ({} players)",
                            slot.uid,
                            at.0,
                            at.1,
                            ms / 1000.0,
                            slot.places.len()
                        );
                    }
                    k += 1;
                }
                Watch::Failed(e, game) => {
                    self.let_region_go(set, k, game, &format!("its tick failed ({e})"));
                }
                Watch::Hung(t) => {
                    let why = format!("its tick has run for {:.1} s", t.as_secs_f32());
                    self.let_region_go(set, k, None, &why);
                }
            }
        }
    }

    /// A spare or abandoned game no longer reads its world's layout. Both the simulation
    /// and its packet encoder's hub would otherwise keep the old snapshot alive.
    fn release_region_layout(&mut self) {
        self.level_shapes = horizon_client::chunk::LevelShapes::VANILLA;
        if let Some(host) = self.lan.as_mut() {
            host.hub.config.levels = horizon_client::chunk::LevelShapes::VANILLA;
        }
    }

    /// Region `k` of `set`, let go by the watchdog, alone: its players are disconnected (not saved: their files
    /// are as the last save left them) and the others told they left; its sections are freed, so its chunks and
    /// entities are read again from disk by whichever game needs them next. `game` is its game as its failed tick
    /// left it, or `None` while its thread still holds it (a hang): nothing of it is ever saved, and it is never
    /// used again. The other regions tick on.
    pub(super) fn let_region_go(
        &mut self,
        set: &mut ResidentSet,
        k: usize,
        game: Option<Box<Game<'static>>>,
        why: &str,
    ) {
        let mut slot = set.games.remove(k);
        slot.cell
            .abandoned
            .store(true, std::sync::atomic::Ordering::Release);
        slot.cell.retire();
        let uid = slot.uid;
        let now = std::time::Instant::now();
        let by = *(self.regions.last_writes_by).get_or_insert(now + LAST_WRITES);
        if !(self.save).wait_for_saves_together(by.saturating_duration_since(now)) {
            // Whoever reads what it queued gets it from the queue.
            log::warn!(
                "regions: region {uid}'s last writes are not on the disk yet: they are still queued"
            );
        }
        // The regions it split off before it failed are whole: they stay.
        for b in std::mem::take(&mut slot.born) {
            let mut born = Slot::new(b.game, b.id);
            born.conns = b.conns;
            born.fresh = true;
            set.games.push(born);
        }
        let reason = horizon_protocol::text::translatable("multiplayer.disconnect.generic", &[]);
        let mut kicked = 0;
        match game.or_else(|| slot.game.take()) {
            Some(mut w) => {
                // Its maps are the server's to save (the shared table holds what its players made):
                // bring its ids home before it is forgotten, as a normal landing does
                // (`take_region_back`), or the next map made reuses one of theirs.
                self.take_maps_back(&mut w);
                // What can still be saved of it is: its waiting pearls go back to the game that
                // owns their chunk, before the game is forgotten below.
                self.take_waiting_pearls_back(&mut w);
                // Rescue held/waiting crossing parcels back to the server game so entities handed
                // over by another region (never written to disk yet) aren't dropped with the dead
                // game.
                let dim = w.dim;
                for mut parcel in w.regions.crossing.drain_parcels() {
                    if parcel.dim.is_none() {
                        parcel.dim = Some(dim);
                    }
                    self.regions.crossing.waiting.push(parcel);
                }
                for (_, parcel) in w.take_arrivals_by(|_, _| Some(())) {
                    self.give_arrivals(parcel);
                }
                if let Some(shell) = w.lan.as_mut() {
                    kicked = shell.hub.drop_all_unsaved(&reason);
                }
                w.release_region_layout();
                // It may hold anything half done: it is not dropped (a drop may write), only forgotten.
                std::mem::forget(w);
            }
            None => {
                if let Some(host) = self.lan.as_mut() {
                    let gone: Vec<(u32, u128, i32, String, horizon_client::lan::PlayerSender)> =
                        slot.players
                            .iter()
                            .map(|p| {
                                let name = slot
                                    .status
                                    .iter()
                                    .find(|s| s.uuid == p.uuid)
                                    .map(|s| s.name.clone())
                                    .unwrap_or_default();
                                (p.conn, p.uuid, p.id as i32, name, p.sender.clone())
                            })
                            .collect();
                    kicked = gone.len();
                    host.hub.drop_away_players(gone, &reason);
                }
            }
        }
        // Their connections' events are the server's again: it holds no player for them, so they go nowhere.
        let conns = std::mem::take(&mut slot.conns);
        if let Some(host) = self.lan.as_mut() {
            host.hub.release_away_conns(&conns);
        }
        for &c in &conns {
            self.forget_away_conn(c);
        }
        // Its chunks are nobody's: the server's streamer, or the region that grows over them, reads them from
        // disk.
        self.streaming.lent = None;
        let shared = Arc::clone(&set.shared);
        Arc::make_mut(&mut set.lent)
            .retain(|&c| shared.map.owner_of_chunk(c).is_none_or(|o| o.id != uid));
        self.streaming.lent = Some(Arc::clone(&set.lent));
        // First the queues, then the ground: whoever finds no owner there any more gets behind what waited for it.
        self.regions
            .tasks
            .merge_region(uid, super::region_tasks::SERVER);
        set.shared.map.release_all(uid);
        // Nothing can be queued for it now: the portal arrivals its game still holds are this game's.
        self.take_over_arrivals(uid);
        self.tickets
            .give_portal_tickets(std::mem::take(&mut slot.portal));
        // The raids and the End's fight it held go on in the server's game, and in the region that owns their
        // ground when one does.
        self.recover_level_owned(uid);
        // Hung path: its game is still on its thread and nothing of it could be taken back above, but
        // the shared map-id counter it advanced is the server's: the saved last id follows it, so the
        // next map made (here or after a restart) does not collide with one its players made.
        self.sync_map_ids();
        log::error!(
            "regions: region {uid} of {} was let go: {why}; its {kicked} players were disconnected and its \
             chunks will be read again from disk; the other regions tick on",
            self.dim.id()
        );
        drop(slot);
    }

    /// Region `k`'s own thread found nothing left in it ([`region_is_spent`]): it ends where it is. Its sections are
    /// nobody's, the tasks queued for it are the server's, and its game goes back to the spares. False while it is
    /// in its tick, or when someone came to it since (a join, a hand-off): it lives on.
    fn end_spent_region(&mut self, set: &mut ResidentSet, k: usize) -> bool {
        if !set.games[k].at_rest() {
            return false;
        }
        let slot = &mut set.games[k];
        if !slot.born.is_empty() || slot.game.as_deref().is_none_or(|w| !region_is_spent(w)) {
            slot.wants = None;
            return false;
        }
        let mut slot = set.games.remove(k);
        let uid = slot.uid;
        let game = slot.game.take();
        self.streaming.lent = None;
        let shared = Arc::clone(&set.shared);
        Arc::make_mut(&mut set.lent)
            .retain(|&c| shared.map.owner_of_chunk(c).is_none_or(|o| o.id != uid));
        self.streaming.lent = Some(Arc::clone(&set.lent));
        // First the queues, as in `let_region_go`.
        self.regions
            .tasks
            .merge_region(uid, super::region_tasks::SERVER);
        set.shared.map.release_all(uid);
        if let Some(host) = self.lan.as_mut() {
            host.hub.release_away_conns(&slot.conns);
            host.hub
                .take_away_sleep(self.dim.id(), std::mem::take(&mut slot.sleep));
        }
        if let Some(mut w) = game {
            // The raids and the End's fight it still holds (its players left, and its ground unloaded) are the
            // server's game's again: a spare keeps nothing of the level.
            // What its commands still owe an answer for: a player asked, then left.
            self.take_pending_answers(&mut w);
            self.take_raids_back(&mut w);
            self.take_level_owned_back(&mut w);
            self.take_maps_back(&mut w);
            self.take_portal_tickets_back(&mut w);
            // Its waiting pearls are its host shell's, not the level's: they go back to the game
            // that owns their chunk (here, this one) before the shell rides into the spares.
            self.take_waiting_pearls_back(&mut w);
            // Defence in depth: absorb any remaining portal arrivals, trips and crossing/save
            // state before recycling the game.
            for (_, parcel) in w.take_arrivals_by(|_, _| Some(())) {
                self.give_arrivals(parcel);
            }
            self.server_trips.append(&mut w.server_trips);
            self.regions.crossing.absorb(&mut w.regions.crossing);
            self.arrivals_region_home(w.regions.saves.saved);
            self.regions.saves.absorb(&mut w.regions.saves, false);
            self.adopt_parcels_for_landing();
            self.regions.spares.give(w);
        }
        self.regions.prof.ended_empty();
        log::info!(
            "regions: region {uid} of {} ended: nobody and nothing is left in it",
            self.dim.id()
        );
        true
    }

    /// The resident regions of the level in place back: their parts of the level and their players.
    fn land_resident_set(&mut self, mut set: ResidentSet) {
        // The level's ground is the server's game's again.
        self.regions.tasks.forget_level_map(&set.shared);
        self.route_region_chat(Some(&mut set));
        self.streaming.lent = None;
        self.regions.join_ready.clear();
        // Everything is home: the server's streamer owns the level again, once the regions' chunks are in.
        self.streaming.set_own(None);
        // One still ticking is waited for (the watchdog's limit at most: one that hangs or failed is let go alone),
        // and the regions it split off are among the set.
        self.regions.last_writes_by = None;
        let until = std::time::Instant::now() + super::region_cell::hang_limit();
        let mut k = 0;
        while k < set.games.len() {
            match set.games[k].home(Some(until)) {
                Ok(true) => k += 1,
                Ok(false) => {
                    self.let_region_go(&mut set, k, None, "it did not end its tick to come home")
                }
                Err(e) => {
                    let game = match set.games[k].cell.watch() {
                        Watch::Failed(_, game) => game,
                        _ => None,
                    };
                    self.let_region_go(&mut set, k, game, &format!("its tick failed ({e})"));
                }
            }
        }
        set.take_in_born();
        self.take_in_level_owned();
        let mut back = Vec::with_capacity(set.games.len());
        // Whose packets were held for this set's regions: only theirs are released below. Another level's resident
        // regions keep theirs away.
        let mut conns: Vec<u32> = Vec::new();
        for mut slot in set.games {
            conns.extend(slot.conns.iter().copied());
            // The region is home for good: what was queued for it is the server's game's now.
            self.regions
                .tasks
                .merge_region(slot.uid, super::region_tasks::SERVER);
            let Some(mut w) = slot.game.take() else {
                continue;
            };
            let chunks = chunks_of(&w);
            self.take_region_back(&mut w, &chunks);
            if let (Some(host), Some(shell)) = (self.lan.as_mut(), w.lan.as_mut()) {
                host.hub.park_tracker(&mut shell.hub);
                host.take_region_back(shell);
            }
            if let Some(host) = self.lan.as_mut() {
                host.hub
                    .take_away_sleep(self.dim.id(), std::mem::take(&mut slot.sleep));
            }
            back.push(w);
        }
        if let Some(host) = self.lan.as_mut() {
            // Not `release_away`: it frees every away connection, those of another level's resident regions too,
            // whose players' packets (their commands among them) then found no guest at the next poll and were
            // dropped.
            host.hub.release_away_conns(&conns);
            host.hub.restore_guest_order();
        }
        self.adopt_parcels_for_landing();
        self.bind_lan_residents();
        for w in back {
            self.regions.spares.give(w);
        }
        self.deliver_away_out_home();
        self.wake_returned_guests();
        // The regions of this level are home: /tps has no last ticks of them to show.
        super::health::record_regions(self.dim.id(), Vec::new());
    }

    /// A night skip's wake-up request that no region took (it came after their start) wakes the players now home.
    fn wake_returned_guests(&mut self) {
        let dim_id = self.dim.id();
        if self
            .lan
            .as_mut()
            .is_some_and(|h| h.hub.take_wake_request(dim_id))
        {
            self.wake_guests();
        }
    }

    /// The players native mods can see: those away in a resident region, as it last reported them.
    pub(super) fn away_server_players(&self) -> impl Iterator<Item = &AwayPlayer> {
        self.regions
            .resident
            .values()
            .flat_map(|set| set.games.iter())
            .flat_map(|s| s.players.iter())
    }

    /// The players away in a resident region, for `server-status`, as the region last reported them.
    pub(super) fn away_status_players(&self) -> impl Iterator<Item = &AwayStatus> {
        self.regions
            .resident
            .values()
            .flat_map(|set| set.games.iter())
            .flat_map(|s| s.status.iter())
    }

    /// The chunks and entities the resident regions of level `dim` hold, as they last reported them: what the
    /// level in place lacks for `server-status` while they are away.
    pub(super) fn resident_totals(&self, dim: Dim) -> (usize, usize) {
        self.regions
            .resident
            .get(&dim)
            .into_iter()
            .flat_map(|set| set.games.iter())
            .fold((0, 0), |(c, e), s| (c + s.chunks, e + s.entities))
    }

    /// Queues `packet` for a player away in a region, for its next tick; false when `uuid` is not away.
    /// `horizon_only`: only a Horizon client gets it.
    pub(super) fn queue_for_away(
        &mut self,
        uuid: u128,
        packet: horizon_protocol::packets::play::Clientbound,
        horizon_only: bool,
    ) -> bool {
        let away = self.away_server_players().any(|player| player.uuid == uuid);
        if away {
            // Never dropped: they wait for the region's next tick or for its landing.
            self.regions.away_out.push((uuid, packet, horizon_only));
        }
        away
    }

    /// Carries the chat lines players said to the players who were not there: a line a region's hub relayed to its
    /// own players goes to the server's own players and to every other resident region, for its next tick; a line
    /// the server's hub relayed while regions were out goes to every region. `mine` is the resident set being
    /// ticked, which is not among `self.regions.resident`.
    fn route_region_chat(&mut self, mine: Option<&mut ResidentSet>) {
        // (the region it was said in, 0 for the server's hub; the line)
        let mut lines: Vec<(u64, horizon_client::lan::hub::chat::RegionChat)> = Vec::new();
        if let Some(host) = self.lan.as_mut() {
            lines.extend(host.hub.region_chat_out.drain(..).map(|l| (0, l)));
        }
        let mut sets: Vec<&mut ResidentSet> = Vec::new();
        sets.extend(mine);
        sets.extend(self.regions.resident.values_mut());
        for set in &mut sets {
            for slot in &mut set.games {
                let uid = slot.uid;
                lines.extend(slot.chat.drain(..).map(|l| (uid, l)));
                if let Some(shell) = slot.game.as_mut().and_then(|w| w.lan.as_mut()) {
                    lines.extend(shell.hub.region_chat_out.drain(..).map(|l| (uid, l)));
                }
            }
        }
        if lines.is_empty() {
            return;
        }
        for (origin, line) in &lines {
            if *origin != 0
                && let Some(host) = self.lan.as_mut()
            {
                host.hub.deliver_chat(line);
            }
        }
        let lines = Arc::new(lines);
        for slot in sets.iter_mut().flat_map(|set| set.games.iter_mut()) {
            let uid = slot.uid;
            let lines = Arc::clone(&lines);
            slot.post(move |w| {
                if let Some(shell) = w.lan.as_mut() {
                    for (_, line) in lines.iter().filter(|(o, _)| *o != uid) {
                        shell.hub.deliver_chat(line);
                    }
                }
            });
        }
    }

    /// What was queued for players who are home now goes out.
    fn deliver_away_out_home(&mut self) {
        let Some(host) = self.lan.as_ref() else {
            return;
        };
        self.regions.away_out.retain(|(uuid, packet, horizon)| {
            let Some(g) = host.hub.guests.iter().find(|g| g.placed && g.uuid == *uuid) else {
                return true;
            };
            if !*horizon || g.brand == "horizon" {
                host.hub.send_to(g.conn, packet);
            }
            false
        });
    }

    /// How many entities the level in place holds now, with those lent to its resident regions (as a region holds
    /// them when the server's thread holds its game, as it last reported them otherwise). Only this level's:
    /// another level's regions hold entities this level's save never writes. `None` while none of its regions is
    /// out.
    #[allow(dead_code)]
    pub(super) fn entities_with_residents(&self) -> Option<usize> {
        let set = self
            .regions
            .resident
            .get(&self.dim)
            .filter(|set| !set.games.is_empty())?;
        let lent: usize = set
            .games
            .iter()
            .map(|s| {
                s.game
                    .as_ref()
                    .map_or(s.entities, |w| w.live_entity_ids().len())
            })
            .sum();
        Some(self.live_entity_ids().len() + lent)
    }

    /// Whether region multithreading or region state is active for this game.
    /// When false (single-threaded mode with `[regions]` off), live saves skip region entity
    /// reconciliation and inventory scans completely for zero overhead.
    pub(super) fn regions_active(&self) -> bool {
        self.regions.worker
            || self.regions_hold_levels()
            || self.streaming.lent.is_some()
            || self.regions.crossing.has_parcels()
            || self.regions.crossing.adopted.load(Ordering::Relaxed) > 0
            || region_threads_on()
    }

    /// Whether any non-stopped resident region currently holds part of a level.
    pub(super) fn has_active_resident_regions(&self) -> bool {
        !self.regions.worker
            && self
                .regions
                .resident
                .values()
                .any(|set| set.games.iter().any(|s| !s.stopped))
    }

    /// Whether chunk `key` is owned by another resident region (so this game must not write its
    /// entity file or count its entities as this game's own responsibility). A chunk the server's game holds in
    /// a region's ground is the server's until it has unloaded and saved it: the region reads it from disk then,
    /// so entities left out of that save came back as they were saved before, beside the ones the server handed
    /// over.
    pub(super) fn chunk_owned_by_other_region(&self, key: (i32, i32)) -> bool {
        if self.regions.worker {
            self.regions.link.as_ref().is_some_and(|link| {
                link.shared
                    .map
                    .owner_of_chunk(key)
                    .is_some_and(|o| o.id != link.id)
            })
        } else {
            let set = self.regions.resident.get(&self.dim);
            // The owner first: a region that claims the section between the two reads is only seen to hold it
            // where its claim is seen to be unanswered too, and only this thread answers.
            let taken = self
                .streaming
                .lent
                .as_deref()
                .is_some_and(|lent| lent.contains(&key))
                || set.is_some_and(|set| !set.shared.server_owns(key));
            #[cfg(test)]
            ownership_tests::meanwhile();
            taken && !set.is_some_and(|set| set.shared.server_holds(key))
        }
    }

    /// The ids of the resident regions of every level: where a command that reaches every region sends its tasks.
    pub(super) fn live_region_ids(&self) -> Vec<super::region_map::RegionId> {
        self.regions
            .resident
            .values()
            .flat_map(|set| set.games.iter())
            .map(|s| s.uid)
            .collect()
    }

    /// Whether a region has been in one tick for a while ([`RegionCell::hangs`](super::region_cell::RegionCell::hangs)).
    pub(super) fn a_region_hangs(&self) -> bool {
        (self.regions.resident.values()).any(|set| set.games.iter().any(|s| s.cell.hangs()))
    }

    /// Whether resident regions hold part of a level now (on their threads or home between ticks).
    pub(super) fn regions_hold_levels(&self) -> bool {
        !self.regions.worker
            && self
                .regions
                .resident
                .values()
                .any(|set| !set.games.is_empty())
    }

    /// Whether `dim` has resident regions (lent players, entities and chunks).
    pub(super) fn level_has_residents(&self, dim: Dim) -> bool {
        self.regions
            .resident
            .get(&dim)
            .is_some_and(|set| !set.games.is_empty())
    }

    /// `/tick freeze`: a region ticks on its own schedule and hears of the server's clock only at its turn, so the
    /// level's come home for a frozen tick. The server's thread then holds the world still, and loads the ground
    /// and answers the players that join, until the level is split again.
    pub(super) fn land_frozen_level(&mut self) {
        if self.level_has_residents(self.dim) {
            self.regions.prof.landed_because("a frozen level");
            self.land_level_residents();
        }
    }

    /// The resident regions of the level being ticked back.
    fn land_level_residents(&mut self) {
        let dim = self.dim;
        if let Some(set) = self.regions.resident.remove(&dim) {
            self.land_resident_set(set);
        }
    }

    /// Every resident region of every level back (before a save or a stop).
    pub(super) fn land_residents(&mut self) {
        let home = self.dim;
        let dims: Vec<Dim> = self.regions.resident.keys().copied().collect();
        for dim in dims {
            if dim != self.dim && self.enter_level(dim).is_err() {
                continue;
            }
            if let Some(set) = self.regions.resident.remove(&dim) {
                self.land_resident_set(set);
            }
        }
        if self.dim != home {
            let _ = self.enter_level(home);
        }
    }

    /// Land any resident regions belonging to `dims` back into their levels, leaving other
    /// dimensions' resident regions untouched.
    pub(in crate::game) fn land_regions_for_dims(&mut self, dims: &[Dim]) {
        let home = self.dim;
        for &dim in dims {
            if !self.regions.resident.contains_key(&dim) {
                continue;
            }
            if dim != self.dim && self.enter_level(dim).is_err() {
                continue;
            }
            if let Some(set) = self.regions.resident.remove(&dim) {
                self.land_resident_set(set);
            }
        }
        if self.dim != home {
            let _ = self.enter_level(home);
        }
    }

    /// Release pooled spare games and off-thread reaper teardowns that may still retain
    /// `SaveDir` handles for `dims` before their terrain folders are removed.
    pub(in crate::game) fn release_region_stores_for_dims(&mut self, dims: &[Dim]) {
        let roots: Vec<std::path::PathBuf> = dims
            .iter()
            .map(|dim| horizon_client::save::dimension_dir(&self.world_root, dim.id()))
            .collect();
        self.regions.spares.drop_for_dims(dims, &roots);
        drain_reaper();
    }

    /// The stop's part of every resident region, with none brought home: each region's game is taken while it rests
    /// between two ticks and ticks no more, and its own players leave, are saved and sent away, and its part of the
    /// level is written ([`Game::stop_region`]). The sets stay resident: the server's own save writes what it holds
    /// and leaves the regions' ground to them. A region that does not come to rest within the watchdog's limit, or
    /// whose last tick failed, is let go, as the watchdog does.
    pub(super) fn stop_regions(&mut self) {
        let home = self.dim;
        self.regions.last_writes_by = None;
        let until = std::time::Instant::now() + super::region_cell::hang_limit();
        let dims: Vec<Dim> = self.regions.resident.keys().copied().collect();
        let park = horizon_client::spans::startup::quiet_step("stop.regions.park");
        // Pass 1: park every worker region across every dimension, repeatedly adopting any child
        // regions born during a worker's final tick (`slot.born`) until no worker is running.
        let mut parked: Vec<(Dim, ResidentSet)> = Vec::with_capacity(dims.len());
        for dim in dims {
            if dim != self.dim && self.enter_level(dim).is_err() {
                continue;
            }
            let Some(mut set) = self.regions.resident.remove(&dim) else {
                continue;
            };
            let mut k = 0;
            loop {
                set.take_in_born();
                if k >= set.games.len() {
                    break;
                }
                match set.games[k].home(Some(until)) {
                    Ok(true) => {
                        set.take_in_born();
                        k += 1;
                    }
                    Ok(false) => {
                        self.let_region_go(&mut set, k, None, "it did not end its tick to stop")
                    }
                    Err(e) => {
                        let game = match set.games[k].cell.watch() {
                            Watch::Failed(_, game) => game,
                            _ => None,
                        };
                        self.let_region_go(&mut set, k, game, &format!("its tick failed ({e})"));
                    }
                }
            }
            parked.push((dim, set));
        }
        drop(park);
        let transfers_step = horizon_client::spans::startup::quiet_step("stop.regions.transfers");
        // Now that every worker thread is parked, drain any in-flight player transfers and
        // handoffs back into the server game so their sole live `PlayerKit` (inventory, stats,
        // advancements) is saved and disconnected by `remove_all_players` instead of stranded.
        self.take_in_travellers(&mut parked);
        drop(transfers_step);
        // The server's tasks run in the level a tick would run them in, not in the last one parked.
        if self.dim != home {
            let _ = self.enter_level(home);
        }
        self.run_tasks_left_at_the_stop(&mut parked);
        // One of them may have sent somebody on their way.
        self.take_in_travellers(&mut parked);
        let _save = horizon_client::spans::startup::quiet_step("stop.regions.save");
        // Pass 2: stop and save every parked region, merge its shutdown player-save ledger back
        // into the server's `stop_players`, and pull back any raids/fight returned on the final tick.
        for (dim, mut set) in parked {
            if dim != self.dim && self.enter_level(dim).is_err() {
                self.regions.tasks.arrivals.keep_landed();
                self.regions.resident.insert(dim, set);
                continue;
            }
            let mut workers: Vec<_> = set
                .games
                .iter_mut()
                .filter(|slot| !slot.stopped)
                .filter_map(|slot| slot.game.as_deref_mut())
                .filter(|w| w.region_write_allowed())
                .collect();
            self.stop_handover(&mut workers, &set.shared);
            for slot in &mut set.games {
                if let Some(w) = slot.game.as_deref_mut() {
                    for (_, parcel) in w.take_arrivals_by(|_, _| Some(())) {
                        self.give_arrivals(parcel);
                    }
                    let stop_res =
                        horizon_client::spans::startup::quiet_time("stop.regions.region", || {
                            w.stop_region()
                        });
                    self.stop_ledger().absorb_region(w.stop_ledger());
                    if let Err(e) = stop_res {
                        log::error!("regions: stop_region failed in {}: {e}", dim.id());
                    }
                }
                slot.stopped = true;
            }
            self.regions.resident.insert(dim, set);
            self.take_in_level_owned();
        }
        // Drain any remaining dimensions that returned raids or a dragon fight to `global.data.home`
        // (for example, a level whose last region went spent on its final tick).
        for dim in self.level_owned_home_dims() {
            if dim == self.dim || self.enter_level(dim).is_ok() {
                self.take_in_level_owned();
            }
        }
        if self.dim != home {
            let _ = self.enter_level(home);
        }
    }

    /// The part of [`Self::tick_region_phases`] in which its entities and blocks tick, from the chunk tickets to
    /// the sleepers: what the server's tick does for a level in `tick_first_level` and `tick_world`.
    fn tick_region_level(&mut self, steps: &mut horizon_client::spans::Laps) -> Result<()> {
        use super::region_profile::{Phase, lap};
        self.update_chunk_tickets();
        steps.lap("region_tickets");
        self.tier_terrain();
        self.score_destroyed_entities();
        // Prime sculk trackers before any entity moves this tick, so a listener that arrived between ticks
        // baselines start-of-tick state rather than folding this tick's movement into the baseline.
        self.sculk_prime_if_listening();
        // The lingering potions' clouds age, dose and expire with the ground they stand on, before its
        // entities, as in the server's tick (`tick_effects`).
        self.tick_potion_clouds();
        self.postprocess_chunks()?;
        lap(Phase::Stream);
        steps.lap("region_postprocess");
        if self.region_abandoned() {
            return Ok(());
        }
        // The anticheat's timer is given its players' time since their last tick here: a region's hub does not
        // poll the network, where the server's hub does it. Advance `hub.ticks` monotonically on every region
        // tick so ACW steps, velocity/push change stamps, and anticheat pings never repeat a frozen tick ID
        // while the server thread has not paused the region to sync settings.
        if let Some(host) = self.lan.as_mut() {
            host.hub.ticks = host.hub.ticks.saturating_add(1);
            host.hub.anticheat_tick(self.clock.rate());
        }
        // Its players' packets first, before its block ticks, as vanilla.
        self.tick_lan_packets();
        steps.lap("region_packets");
        lap(Phase::Network);
        if self.region_abandoned() {
            return Ok(());
        }
        let sent = self.tick_blocks()?;
        lap(Phase::Blocks);
        steps.lap("region_blocks");
        if self.region_abandoned() {
            return Ok(());
        }
        // What the blocks spawned (a dispensed minecart, a lit TNT, a placed boat) joins before entities tick.
        self.native_joins_flush(false, 0);
        self.lan_mark_synced();
        // Arrivals join before both entity-pass cutoffs, as in `tick_world`.
        self.tick_portal_arrivals();
        self.ticked_entities_through = self.next_entity;
        self.begin_ordered_ticks();
        self.tick_paintings();
        self.tick_item_frames();
        self.tick_explicit_knots();
        self.tick_summoned_eyes();
        self.handle_vehicle_portals();
        self.ordered_before(super::ordered_tick::Batch::ArmorStands)?;
        let late_stands = self.late_armor_stand_joins();
        self.ordered.hold_after_late_stands(&late_stands);
        self.tick_armor_stands_if(|a| !late_stands.contains(&a.join))?;
        self.tick_cushions();
        self.ordered_before(super::ordered_tick::Batch::Boats)?;
        self.tick_ordered_boats()?;
        self.ordered_before(super::ordered_tick::Batch::Carts)?;
        self.tick_ordered_carts()?;
        self.tick_vehicle_watch();
        self.tick_thunder();
        self.tick_lecterns();
        self.tick_bolts();
        self.tick_fishing();
        self.ordered_before(super::ordered_tick::Batch::Tridents)?;
        self.tick_tridents();
        self.ordered_before(super::ordered_tick::Batch::Rockets)?;
        self.tick_rockets();
        self.tick_ominous_item_spawners();
        self.handle_entity_portals();
        self.handle_end_gateway_portals();
        self.items_before_mobs()?;
        self.native_leaves_flush();
        self.native_joins_flush(false, 0);
        self.touch_arrows();
        // The saved and generated entities of the chunks its streamer loaded join the level, as in the server's
        // tick (`tick_world`): without it they waited in the world until the region split or came home.
        self.spawn_loaded_entities();
        // The players' ender pearls whose chunks have loaded here, after the chunks' own entities.
        self.land_waiting_ender_pearls();
        self.ordered_before(super::ordered_tick::Batch::Mobs)?;
        lap(Phase::Entities);
        steps.lap("region_entities");
        if self.region_abandoned() {
            return Ok(());
        }
        self.tick_mobs()?;
        lap(Phase::Mobs);
        steps.lap("region_mobs");
        if self.region_abandoned() {
            return Ok(());
        }
        let late_cut = self.ordered.late_stand_cut();
        let mut late_joins: Vec<_> = late_stands.iter().copied().collect();
        late_joins.sort_unstable();
        let born = self.ordered.born;
        let mut moved_stands = Vec::new();
        for join in late_joins {
            let cut = join.min(self.ordered.general_min());
            self.ordered_before_cut(cut)?;
            let moved = self.tick_armor_stands_if(|a| a.join == join && a.join < born)?;
            moved_stands.extend(moved);
        }
        if !moved_stands.is_empty() {
            self.position_stand_riders(&moved_stands);
        }
        if late_cut < horizon_client::join_seq::JoinSeq::MAX {
            let late_projectile_min = self
                .creatures
                .projectiles
                .iter()
                .filter(|p| p.join >= late_cut)
                .map(|p| p.join)
                .min()
                .unwrap_or(horizon_client::join_seq::JoinSeq::MAX);
            let cut = late_projectile_min.min(self.ordered.general_min());
            self.ordered_before_cut(cut)?;
            self.tick_projectiles_until(late_cut, horizon_client::join_seq::JoinSeq::MAX, false)?;
        }
        self.native_leaves_flush();
        self.recheck_golem_openers();
        self.tick_mod_container_viewers();
        self.ordered_before(super::ordered_tick::Batch::General)?;
        self.tick_general()?;
        self.finish_ordered_ticks()?;
        self.tick_experience();
        self.native_leaves_flush();
        self.find_entity_portals();
        self.resolve_arrivals();
        self.native_joins_flush(false, 0);
        self.native_leaves_flush();
        // Broadcast block changes from scheduled/random ticks before entity and block-entity writes (#8430).
        if let (Some(sent), Some(log)) = (sent, self.world.block_log.as_mut()) {
            self.world.block_log_held = log.split_off(sent.min(log.len()));
        }
        lap(Phase::Entities);
        steps.lap("region_entities");
        if self.region_abandoned() {
            return Ok(());
        }
        // Its players' turn: their own ticks, entities, chunks and block changes, from its own world.
        self.tick_lan(false);
        let held = std::mem::take(&mut self.world.block_log_held);
        if let Some(log) = self.world.block_log.as_mut() {
            log.extend(held);
        }
        // A player who went through a portal into another level goes to the server thread for the trip.
        self.send_portal_trips();
        steps.lap("region_network");
        lap(Phase::Network);
        if self.region_abandoned() {
            return Ok(());
        }
        // The End's fight when this region holds the island (game/runtime/region_level_data.rs), its crystals,
        // breath and thrown eyes, and End gateway travel/arrivals, after its players as on the server's tick.
        self.tick_end()?;
        self.find_end_gateway_portals();
        self.resolve_end_gateway_arrivals()?;
        self.route_end_gateway_arrivals(None);
        self.keep_gateway_destinations();
        // Primed TNT and falling blocks that joined since the spawn packets (the early pass leaves them
        // out until `announced` passes them), then everything joined counts as announced, as the server's
        // tick does (#10063).
        self.run_ordered_ticks(horizon_client::join_seq::JoinSeq::MAX, true)?;
        self.apply_late_wind_pushes();
        self.ordered.announced = horizon_client::join_seq::JoinSeq::upcoming();
        lap(Phase::Entities);
        steps.lap("region_entities");
        if self.region_abandoned() {
            return Ok(());
        }
        self.tick_moving_pistons()?;
        self.tick_block_entities()?;
        // Sculk in its own chunks: the vibrations its players and mobs make, and the sensors, shriekers and
        // catalysts that answer them.
        self.tick_sculk_entities();
        self.tick_sculk_blocks()?;
        // The bells' and conduits' server tickers, then hurt teleports (e.g. conduit hurting an enderman).
        self.tick_block_entity_servers();
        self.settle_hurt_teleports()?;
        self.take_vehicle_baselines();
        lap(Phase::BlockEntities);
        steps.lap("region_block_entities");
        if self.region_abandoned() {
            return Ok(());
        }
        self.tick_particles();
        // `entityManager.tick()` after every block entity ticker, as the server's tick ends its level pass
        // (`tick_world`): the chunks its own streamer loaded before this pass have their entities loaded from the
        // next, and block-tick from then on. Without it they stayed pending: no furnace or hopper there ever ticked.
        self.world.entities_pending.clear();
        self.tick_game_tests();
        // Sleep: the night is skipped by the server, which sums what the regions report; a skipped night wakes
        // this region's players too.
        let dim_id = self.dim.id();
        if self
            .lan
            .as_mut()
            .is_some_and(|h| h.hub.take_wake_request(dim_id))
        {
            self.wake_guests();
        }
        self.free_left_beds();
        if let Some(h) = self.lan.as_mut() {
            h.hub.set_away_sleep(dim_id, (0, 0, 0));
        }
        let counts = self.sleep_counts();
        if let Some(h) = self.lan.as_mut() {
            h.hub.set_away_sleep(dim_id, counts);
        }
        lap(Phase::Finish);
        steps.lap("region_sleep");
        Ok(())
    }

    /// The players still in the queues are the server's game's: no region takes them in at the stop.
    fn take_in_travellers(&mut self, parked: &mut [(Dim, ResidentSet)]) {
        let transfers = self.regions.tasks.take_all_transfers();
        let handoffs = self.regions.tasks.take_handoffs(|_| true);
        if !transfers.is_empty() || !handoffs.is_empty() {
            let mut restored_conns = Vec::new();
            if self.lan.is_some() {
                for (_, transfer) in transfers {
                    let conn = transfer.kit.guest.conn;
                    self.give_player_kit(transfer.kit, transfer.arrival.dim);
                    restored_conns.push(conn);
                }
                for handoff in handoffs {
                    let conn = handoff.kit.guest.conn;
                    self.give_player_kit(handoff.kit, handoff.from);
                    restored_conns.push(conn);
                }
                if let Some(host) = self.lan.as_mut() {
                    host.hub.release_away_conns(&restored_conns);
                }
            }
            for &conn in &restored_conns {
                for (_, set) in parked.iter_mut() {
                    for slot in &mut set.games {
                        slot.conns.retain(|&c| c != conn);
                    }
                }
                self.forget_away_conn(conn);
            }
            self.bind_lan_residents();
        }
    }

    /// What the last ticks queued for a region or for the server's game is run now, with every region parked and before
    /// any of them is written: no tick will come for it. A raid, a pearl or a command on its way would be lost.
    /// A task may queue another one, for a game that has had its turn: a few rounds, as many as such a chain is long.
    fn run_tasks_left_at_the_stop(&mut self, parked: &mut [(Dim, ResidentSet)]) {
        const ROUNDS: usize = 5;
        for _ in 0..ROUNDS {
            let mut ran = self.run_queued_tasks();
            for slot in parked.iter_mut().flat_map(|(_, set)| &mut set.games) {
                if let Some(w) = slot.game.as_deref_mut() {
                    let _scope = w.regions.pass_owner.scope();
                    ran |= w.run_queued_tasks();
                }
            }
            if !ran {
                return;
            }
        }
        let left = self.regions.tasks.region_tasks();
        if left > 0 {
            log::warn!("regions: {left} tasks queued during the stop were not run");
        }
    }

    /// One region game's phases of the tick: the level's entities and blocks in its chunks, around its players.
    ///
    /// The watchdog may let the region go in the middle of it. It is asked about between the phases, so that a tick
    /// that goes on after a hang does as little as can be: no more of its players' packets, commands or mods' hooks.
    /// What still gets through is refused where it would reach another game or the disk.
    pub(super) fn tick_region_phases(&mut self) -> Result<()> {
        use super::region_profile::{Phase, detail_lap, lap};
        let mut steps = horizon_client::spans::laps();
        // Keep `change_cause::active()` synced on the worker thread before any tasks, hooks,
        // player packets, or block ticks run (including tick 1).
        Self::sync_block_change_causes();
        // The level's clock, weather, rules and border as the global tick last published them, and the server's
        // scoreboard, boss bars and storage.
        self.read_global();
        self.read_shared_scores();
        // The ops, bans and whitelist, as changed anywhere since its last tick.
        self.reconcile_server_lists();
        steps.lap("region_global");
        // What other regions asked of this one, before the tick's own work.
        self.run_region_tasks();
        steps.lap("region_tasks");
        if self.region_abandoned() {
            return Ok(());
        }
        // Its mobs' targets and leads in other regions, as far as their regions answered.
        self.resolve_far_refs();
        self.level_pass = super::levels::Pass {
            first: false,
            last: false,
            running: Some(true),
            packets_drained: false,
        };
        lap(Phase::Setup);
        steps.lap("region_references");
        // The native mods' tasks for its entities and chunks, then its part of the level's tick hooks: a level's
        // `level_tick_pre` and `level_tick_post` run for the server's part and for each region's, each reading the
        // chunks and entities it holds.
        self.run_native_placed_tasks();
        let level = self.level(self.dim.id());
        if let Some(level) = level {
            self.native_level_tick_pre(level);
        }
        lap(Phase::Hooks);
        steps.lap("region_hooks");
        // A sleeper handed off by a task above (or before this tick) must free
        // their bed before `update_world` can unload and save its chunk.
        self.free_left_beds();
        // Entities added since the last tick join the level before it ticks, and sulfur cubes on this
        // worker thread see this level's `tnt_explodes` game rule.
        self.native_joins_flush(false, 0);
        horizon_client::mobs::sulfur_cube::set_tnt_explodes(
            self.ui
                .rules
                .bool_at(horizon_client::gamerules::vanilla::TNT_EXPLODES),
        );
        // Its own chunks: the ones its players' areas need are loaded, generated, lit and unloaded here, on this
        // thread and the shared workers, as the server's tick does for the chunks no region owns.
        self.update_dedicated_streaming();
        // The holds on chunks a command or a mod asked for time out here, as in the server's tick: one that stayed
        // kept its chunk loaded and ticking, and the regions of the players on either side of it one region.
        self.streaming.purge_unknown_tickets();
        self.update_world();
        steps.lap("region_stream");
        self.with_block_contacts(true, |w| w.tick_region_level(&mut steps))?;
        if self.region_abandoned() {
            return Ok(());
        }
        if let Some(level) = level {
            self.native_level_tick_post(level);
        }
        lap(Phase::Hooks);
        steps.lap("region_hooks");
        if self.region_abandoned() {
            return Ok(());
        }
        self.kick_idle_players();
        // Where its players stand now, for the other games: a command's target, a native mod's far players (the
        // server's hub does this at its own tick's end, which a region's pass never is).
        if let Some(h) = self.lan.as_ref() {
            h.hub.publish_places();
            h.hub.encoder.maintain();
        }
        // The light its block changes made is worked out by its own streamer at the start of the next tick
        // (`update_world`), as the server's is for the chunks it holds: small edits at once, a big batch (a
        // `/fill`) by the workers.
        // ServerBossEvent broadcasts to its own players, after its entities have ticked: the custom bars of its copy
        // of the global tick's, its withers', and the raids and the fight it holds.
        self.publish_boss_bars();
        self.lan_note_joined();
        // What its players' commands left for a later tick, as the server's `tick_world` does.
        self.tick_command_extras();
        // What the global tick needs of this region: its living players and its mob counts.
        self.send_census();
        steps.lap("region_publish");
        // What left its ground for another region's this tick goes to that region (region_entities.rs), and
        // what went through a portal to where it lands.
        detail_lap(Phase::Finish);
        self.hand_off_strays(None);
        detail_lap(Phase::Handoff);
        steps.lap("region_handoff");
        self.route_portal_arrivals(None);
        // What its commands and players changed of the scoreboard, the boss bars and the storage.
        self.send_score_changes();
        steps.lap("region_portals_scores");
        // A save the server asked for: the region writes its own chunks, entities and players (region_saves.rs).
        detail_lap(Phase::Finish);
        self.save_region_if_due();
        detail_lap(Phase::Save);
        steps.lap("region_save");
        self.publish_server_debug(self.dim);
        Ok(())
    }
}

impl Game<'_> {
    /// The sections this region gave up whose chunks its streamer has unloaded: released in the map, for another
    /// region or the server's game to load.
    fn release_left_sections(&mut self, link: &RegionLink) {
        let mut leaving = self
            .regions
            .leaving
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if leaving.is_empty() {
            return;
        }
        let side = 1 << SECTION_SHIFT;
        let chunks = &self.world.chunks;
        leaving.retain(|&(sx, sz)| {
            let held = (0..side).any(|dx| {
                (0..side).any(|dz| {
                    chunks.contains_key(&((sx << SECTION_SHIFT) + dx, (sz << SECTION_SHIFT) + dz))
                })
            });
            if !held {
                link.shared.map.release(link.id, (sx, sz));
            }
            held
        });
    }

    /// Keeps still the sections of this region with a neighbour section it does not own (another region's, until
    /// the two merge, or nobody's): a block update, redstone, a fluid or a piston there would reach a chunk only
    /// the other game holds. Every section next to a ticking one is owned (its ring), so in the steady state none
    /// of the region's ticking chunks is kept still (docs/hosting.md, "Block updates at borders").
    pub(super) fn pause_border_sections(&mut self) {
        let sections = paused_border_sections(&self.regions.area);
        self.tickets
            .set_paused(Some(horizon_client::ticket_levels::Paused {
                shift: SECTION_SHIFT,
                sections,
            }));
    }

    /// The end of a region game's own tick: the sections its players and ticking chunks need now, worked out on
    /// its own thread against the level's [`SectionMap`] that every region reads.
    ///
    /// - A region whose sections fall into separate groups, [`SPLIT_SLACK`] sections further apart than a merge
    ///   needs, splits itself: each group but the one with most players is handed to a spare game
    ///   ([`Game::carve_into`]). A game for it may be missing; the region then tries again at the end of its next
    ///   tick.
    /// - Sections it needs and no region owns are claimed; a section another region owns, or one within the merge
    ///   radius of another region's, asks for a merge with that region, done at the next tick boundary
    ///   ([`Game::merge_regions`]).
    /// - Sections it no longer needs are rings until they are given up, once enough pile up ([`SHRINK_SLACK`]); the
    ///   ones it needs take the kinds this cut gives them.
    ///
    /// The chunks of an area that grew are loaded by the region's own streamer; no landing is needed for them.
    pub(super) fn region_topology(&mut self) -> Report {
        let mut report = Report::default();
        let Some(link) = self.regions.link.clone() else {
            return report;
        };
        self.release_left_sections(&link);
        // A running game test stays on one game: do not split its region until it ends.
        if self.has_active_game_tests() {
            return report;
        }
        let Some(host) = self.lan.as_ref() else {
            return report;
        };
        let view = host.hub.config.view_distance.clamp(2, 32) + 1;
        let players: Vec<(i32, i32)> = host
            .hub
            .guests
            .iter()
            .filter(|g| host.hub.here(g) && !g.is_virtual_operator())
            .map(|g| g.chunk())
            .collect();
        if players.is_empty() {
            // Nobody left in it (a leave, a player sent away): its own streamer unloads and saves the chunks they
            // kept loaded, and its entities with them. Once nothing is left the server's thread ends it, with nothing
            // to bring home; one that keeps chunks loaded by itself (`/forceload`, a portal's ticket) ticks on.
            if region_is_spent(self) {
                report.wants = Some("empty");
            }
            return report;
        }
        // Nothing to work out while no player has moved to another chunk and the chunks that tick are the
        // same: the common tick costs a pass over the chunks.
        let levels = self.tickets.levels_unpaused();
        let mix = |a: i32, b: i32| {
            (a as u32 as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15)
                ^ (b as u32 as u64).wrapping_mul(0xC2B2_AE3D_27D4_EB4F)
        };
        let mut seen = u64::from(view as u32);
        for &(x, z) in &players {
            seen = seen.wrapping_add(mix(x, z).rotate_left(11));
        }
        let ticking = self
            .world
            .chunks
            .keys()
            .copied()
            .filter(|&(x, z)| levels.block_ticking(x, z));
        let mut count = 0u64;
        for (x, z) in ticking.clone() {
            seen = seen.wrapping_add(mix(x >> SECTION_SHIFT, z >> SECTION_SHIFT));
            count += 1;
        }
        seen = seen.wrapping_add(count.rotate_left(32));
        // The raids and the fight it holds keep their areas whole (game/runtime/region_level_data.rs),
        // along with any portal tickets, spawn-search chunks, and in-flight trip targets so portal
        // exit searches and landings can claim and load the sections they wait on.
        let mut anchors = self.level_anchors();
        anchors.extend(self.portal_ticket_areas());
        anchors.extend(
            self.spawn_wait
                .iter()
                .filter(|&&(dim, _)| dim == self.dim)
                .map(|&(_, chunk)| (chunk, 1)),
        );
        anchors.extend(self.server_trip_anchors());
        for &((x, z), r) in &anchors {
            seen = seen.wrapping_add(mix(x, z).rotate_left(23) ^ u64::from(r as u32));
        }
        let unchanged = self.regions.topology_seen == Some(seen);
        super::region_profile::topology_scan(self.world.chunks.len(), !unchanged);
        if unchanged {
            return report;
        }
        // Split only past the slack: parts that come within the merge radius merge, and parts between the two
        // distances stay as they are.
        let cut = Regions::joined_within(ticking, &players, view, &anchors, SPLIT_SLACK);
        let mut players_in = vec![0usize; cut.count];
        for &p in &players {
            if let Some(r) = cut.of_chunk(p) {
                players_in[r] += 1;
            }
        }
        let keep = (0..cut.count)
            .max_by_key(|&g| (players_in[g], std::cmp::Reverse(g)))
            .unwrap_or(0);
        let mut carved_all = true;
        for g in (0..cut.count).filter(|&g| g != keep) {
            let Some(dest) = link.spares.take() else {
                carved_all = false;
                break;
            };
            let started = std::time::Instant::now();
            match self.carve_into(dest, cut.area_of(g), &link) {
                Ok(born) => {
                    log::info!(
                        "regions: region {} split off region {} in {:.3} ms",
                        link.id,
                        born.id,
                        started.elapsed().as_secs_f64() * 1000.0
                    );
                    report.born.push(born)
                }
                Err(mut dest) => {
                    self.take_waiting_pearls_back(&mut dest);
                    link.spares.give(dest);
                    carved_all = false;
                    break;
                }
            }
        }
        if !report.born.is_empty() {
            report.conns = self
                .lan
                .as_ref()
                .map(|h| h.hub.guests.iter().map(|g| g.conn).collect());
        }
        if !carved_all {
            // Tried again at the end of the next tick, with the games the server's thread makes meanwhile.
            return report;
        }
        self.regions.topology_seen = Some(seen);
        let desired = cut.area_of(keep);
        // What it needs and does not own yet: claimed now, or a merge with whoever owns it.
        let mut owners: FxHashSet<RegionId> = FxHashSet::default();
        for (&section, &kind) in &desired {
            if let Some(have) = self.regions.area.get_mut(&section) {
                // Its kind is what the cut says now, weaker too: a section that ticked once and is now only in
                // a view does not reach a region two sections away.
                if *have != kind && link.shared.map.set_kind(link.id, section, kind) {
                    *have = kind;
                }
                if *have == kind {
                    continue;
                }
            }
            match link.shared.claim(link.id, section, kind) {
                Claim::Held => {
                    self.regions.area.insert(section, kind);
                    // Needed again before it was unloaded: it stays.
                    self.regions
                        .leaving
                        .write()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .remove(&section);
                }
                Claim::Taken(o) => {
                    owners.insert(o.id);
                }
            }
        }
        // What it holds and no longer needs, once it is a lot.
        let stale: Vec<_> = self
            .regions
            .area
            .keys()
            .filter(|s| !desired.contains_key(s))
            .copied()
            .collect();
        // Until it is given up, a section it no longer needs is a ring: nothing in it ticks (`pause_border_sections`
        // keeps rings still) and it asks for no merge, here or in another region's check. Kept at its old kind, it
        // drew a region this one had just split off back into it, and the merged region split again at its next
        // check, over and over (#16273).
        for &section in &stale {
            if self.regions.area.get(&section) != Some(&super::region_map::Kind::Ring)
                && link
                    .shared
                    .map
                    .set_kind(link.id, section, super::region_map::Kind::Ring)
            {
                self.regions
                    .area
                    .insert(section, super::region_map::Kind::Ring);
            }
        }
        let release_stale = stale.len() >= SHRINK_SLACK
            || (!stale.is_empty()
                && forced_footprint_dropped(
                    &link.shared,
                    &self.streaming.forced,
                    &self.regions.area,
                    &desired,
                ));
        if release_stale {
            // Given up once its streamer has unloaded their chunks ([`Game::release_left_sections`]).
            let mut leaving = self
                .regions
                .leaving
                .write()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            for section in stale {
                self.regions.area.remove(&section);
                leaving.insert(section);
            }
            self.streaming.forced.retain(|&c| {
                self.regions
                    .area
                    .contains_key(&(c.0 >> SECTION_SHIFT, c.1 >> SECTION_SHIFT))
            });
        }
        // A raid or the fight whose ground went to a region carved off, or let go: the server's game hands it on.
        self.send_level_owned_home();
        // A player standing in a chunk another region owns: they ran into its area before this check could run.
        for &p in players.iter().filter(|&&p| cut.of_chunk(p) == Some(keep)) {
            if let Some(o) = link.shared.map.owner_of_chunk(p)
                && o.id != link.id
            {
                owners.insert(o.id);
            }
        }
        self.pause_border_sections();
        // Claimed first and read after, so of two regions that grow towards each other at once, at least one
        // sees the other.
        owners.extend(link.shared.map.neighbours(link.id, &self.regions.area));
        for other in owners {
            link.shared.ask_merge(link.id, other);
        }
        report
    }

    /// What the end of a region game's own tick tells the server's thread besides its topology: its players' chat
    /// lines and what it holds (for `/tps`, `server-status`,
    /// native mods and the night skip).
    pub(super) fn fill_region_report(&mut self, report: &mut Report) {
        report.saved = Some(self.regions.saves.saved);
        let chunks = self.world.chunks.len();
        let entity_types = self.active_perf_view().registry_counts();
        let entities = entity_types.iter().map(|(_, n)| *n as usize).sum();
        let Some(shell) = self.lan.as_mut() else {
            return;
        };
        report.chat.append(&mut shell.hub.region_chat_out);
        let hub = &shell.hub;
        report.conns = Some(hub.guests.iter().map(|g| g.conn).collect());
        report.seen = Some(Seen {
            chunks,
            entities,
            entity_types,
            portal: self.tickets.portal_tickets().to_vec(),
            places: hub.guests.iter().map(|g| g.chunk()).collect(),
            sleep: hub.away_sleep_for(self.dim.id()),
            wake_epoch: hub.wake_epoch,
            players: hub
                .guests
                .iter()
                .filter(|g| g.placed && g.participates_online())
                .map(|g| AwayPlayer {
                    conn: g.conn,
                    id: g.entity_id as u32,
                    uuid: g.uuid,
                    sender: g.sender.clone(),
                })
                .collect(),
            status: hub
                .guests
                .iter()
                .filter(|g| g.participates_online())
                .map(|g| AwayStatus {
                    name: g.name.clone(),
                    uuid: g.uuid,
                    address: g.address,
                    latency: Arc::clone(&g.latency),
                    dimension: g.dimension,
                    position: g.position,
                })
                .collect(),
        });
    }

    /// Packets a native mod queued for this region's players ([`Game::queue_for_away`]); one for a player who is
    /// no longer here goes back to the server's thread, which finds where they are now.
    pub(super) fn send_away_out(
        &mut self,
        packets: Vec<(u128, horizon_protocol::packets::play::Clientbound, bool)>,
    ) {
        let mut back = Vec::new();
        for (uuid, packet, horizon) in packets {
            let Some(g) = self
                .lan
                .as_ref()
                .and_then(|h| h.hub.guests.iter().find(|g| g.placed && g.uuid == uuid))
            else {
                back.push((uuid, packet, horizon));
                continue;
            };
            if !horizon || g.brand == "horizon" {
                let conn = g.conn;
                if let Some(h) = self.lan.as_ref() {
                    h.hub.send_to(conn, &packet);
                }
            }
        }
        if !back.is_empty() {
            self.regions.tasks.region(
                super::region_tasks::SERVER,
                move |w| w.regions.away_out.extend(back),
                self.regions.abandoned.as_deref(),
            );
        }
    }

    /// Splits region `area` off this region game into `dest`, a spare game: the area's chunks, entities, block
    /// ticks and players, with the sections handed over in the map. The existing lend primitives do it, with this
    /// game as the one that lends. The game back, when nobody can be lent to it.
    fn carve_into(
        &mut self,
        mut dest: Box<Game<'static>>,
        area: Area,
        link: &RegionLink,
    ) -> std::result::Result<Born, Box<Game<'static>>> {
        let _ = self.finish_player_autosaves(true);
        let Some(mut host) = self.lan.take() else {
            return Err(dest);
        };
        let id = link.ids.fetch_add(1, Ordering::Relaxed) + 1;
        let dim = self.dim;
        let mut claimed = Area::default();
        let mut neighbours: FxHashSet<RegionId> = FxHashSet::default();
        for (&section, &kind) in &area {
            if link.shared.map.hand(link.id, id, section, kind) {
                claimed.insert(section, kind);
            } else {
                match link.shared.claim(id, section, kind) {
                    Claim::Held => {
                        claimed.insert(section, kind);
                    }
                    Claim::Taken(other) => {
                        if other.id != id {
                            neighbours.insert(other.id);
                        }
                    }
                }
            }
        }
        if claimed.is_empty() {
            for other in neighbours {
                if other != link.id {
                    link.shared.ask_merge(link.id, other);
                }
            }
            self.lan = Some(host);
            return Err(dest);
        }
        for &section in area.keys() {
            self.regions.area.remove(&section);
        }
        let layout = Regions::for_area(&claimed, (id as usize) << 20);
        let conns: Vec<u32> = host
            .hub
            .guests
            .iter()
            .filter(|g| {
                host.hub.here(g) && !g.is_virtual_operator() && layout.of_chunk(g.chunk()).is_some()
            })
            .map(|g| g.conn)
            .collect();
        let guests = host.hub.hand_guests(&conns);
        let tracker = host
            .hub
            .lend_trackers(1, |chunk| layout.of_chunk(chunk))
            .into_iter()
            .next();
        // Every chunk of the area goes: a region game's chunks are all finished.
        let split = self.split_level(&layout, false);
        let part = split
            .parts
            .into_iter()
            .next()
            .expect("a part for the region");
        let mob_ids: Vec<u32> = part.mobs.iter().map(|m| m.id).collect();
        self.lend_region(&mut dest, part);
        dest.copy_world_settings_from(self);
        dest.regions.saves.inherit_from(&self.regions.saves, true);
        dest.refill_entity_ids(&link.pool);
        self.lend_maps(&mut dest);
        self.lend_level_owned(&mut dest, &|c| layout.of_chunk(c).is_some());
        dest.tickets.give_portal_tickets(
            self.tickets
                .take_portal_tickets(|c| layout.of_chunk(c).is_some()),
        );
        let mut shell = dest.lan.take().unwrap_or_else(|| host.region_shell());
        host.lend_region(&mut shell, &conns, &mob_ids, dim, guests);
        if let Some(tracker) = tracker {
            shell.hub.set_tracker(tracker);
        }
        dest.lan = Some(shell);
        self.lan = Some(host);
        dest.bind_lan_residents();
        self.bind_lan_residents();
        self.lend_server_trips(&mut dest, &conns);
        self.lend_guest_combat(&mut dest, &conns);
        for other in neighbours {
            link.shared.ask_merge(id, other);
        }
        dest.regions.area = claimed;
        dest.streaming.forced = self
            .streaming
            .forced
            .iter()
            .copied()
            .filter(|&c| layout.of_chunk(c).is_some())
            .collect();
        self.streaming
            .forced
            .retain(|&c| layout.of_chunk(c).is_none());
        dest.streaming.compact_forced.clear();
        self.streaming.compact_forced.retain(|c, footprint| {
            if dest.streaming.forced.contains(c) {
                dest.streaming.compact_forced.insert(*c, *footprint);
                false
            } else {
                true
            }
        });
        dest.regions.topology_seen = None;
        let born_link = RegionLink { id, ..link.clone() };
        dest.own_region_streaming(&born_link);
        dest.regions.link = Some(born_link);
        for (_, parcel) in
            self.take_arrivals_by(|d, c| (d == dim && layout.of_chunk(c).is_some()).then_some(()))
        {
            dest.give_arrivals(parcel);
        }
        Ok(Born {
            game: dest,
            id,
            conns,
        })
    }

    /// Region game `b`, merged into this one: everything it holds (its part of the level, its entities, its
    /// players and what is kept for them) and its sections. The existing take-back primitive does it, with this
    /// game as the one that takes: nothing passes through the server's game.
    pub(super) fn absorb_region(&mut self, b: &mut Game<'_>) {
        let chunks = chunks_of(b);
        self.take_region_back(b, &chunks);
        if let (Some(host), Some(shell)) = (self.lan.as_mut(), b.lan.as_mut()) {
            host.hub.park_tracker(&mut shell.hub);
            host.take_peer_region(shell);
        }
        for (section, kind) in b.regions.area.drain() {
            let have = self.regions.area.entry(section).or_insert(kind);
            *have = (*have).max(kind);
        }
        self.streaming.forced.extend(b.streaming.forced.drain());
        self.streaming
            .compact_forced
            .extend(b.streaming.compact_forced.drain());
        // Its sections on their way out are this game's now (the map reassigns them), and leave from here.
        let left: Vec<_> = b
            .regions
            .leaving
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .drain()
            .collect();
        self.regions
            .leaving
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .extend(
                left.into_iter()
                    .filter(|s| !self.regions.area.contains_key(s)),
            );
        self.regions.topology_seen = None;
        // The commands it ran for other games are this one's: one queued for both runs once.
        for id in std::mem::take(&mut b.regions.ran_scatters) {
            self.note_ran_scatter(id);
        }
        self.bind_lan_residents();
    }

    /// The regions that asked for a merge ([`Game::region_topology`]), merged where both are at their tick
    /// boundary: held by the server's thread, not still ticking. One that is not waits for the next tick. The one
    /// with more chunks absorbs the other. Whether any merged.
    fn merge_regions(&mut self, set: &mut ResidentSet) -> bool {
        let asked: Vec<(RegionId, RegionId)> = set
            .shared
            .merges
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .copied()
            .collect();
        let mut merged = false;
        for (a, b) in asked {
            let position =
                |set: &ResidentSet, id: RegionId| set.games.iter().position(|s| s.uid == id);
            let forget = |set: &ResidentSet| {
                set.shared
                    .merges
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .remove(&(a, b));
            };
            let (Some(ia), Some(ib)) = (position(set, a), position(set, b)) else {
                // One of them is gone (merged into another, or let go): the next area check asks again if need be.
                forget(set);
                continue;
            };
            // A command one of them has run and the other has still queued would run twice for the entities of
            // the first: the merge waits for the other's next tick.
            if self.regions.tasks.merge_would_repeat(a, b) {
                continue;
            }
            // Two active test runners cannot share one game: keep both regions ticking until one finishes.
            if set.games[ia]
                .game
                .as_ref()
                .is_some_and(|g| g.has_active_game_tests())
                && set.games[ib]
                    .game
                    .as_ref()
                    .is_some_and(|g| g.has_active_game_tests())
            {
                continue;
            }
            let now = std::time::Instant::now();
            for i in [ia, ib] {
                let _ = set.games[i].home(Some(now));
            }
            set.take_in_born();
            let ready = |s: &Slot| s.game.is_some();
            if !(ready(&set.games[ia]) && ready(&set.games[ib])) {
                // The one between two ticks is held for the next turn, the other parks after the tick it is in.
                for i in [ia, ib] {
                    let s = &mut set.games[i];
                    if ready(s) {
                        s.keep = true;
                    } else {
                        s.cell.want();
                    }
                }
                continue;
            }
            forget(set);
            let (keep, gone) = if set.games[ia].chunks >= set.games[ib].chunks {
                (ia, ib)
            } else {
                (ib, ia)
            };
            let mut gone_slot = set.games.remove(gone);
            let keep = if gone < keep { keep - 1 } else { keep };
            let slot = &mut set.games[keep];
            let (Some(mut big), Some(mut small)) = (slot.game.take(), gone_slot.game.take()) else {
                continue;
            };
            let mut laps = SplitLaps::new("merge");
            big.absorb_region(&mut small);
            laps.lap("absorb");
            // First the queues, as in `let_region_go`.
            self.regions.tasks.merge_region(gone_slot.uid, slot.uid);
            set.shared.map.reassign(gone_slot.uid, slot.uid);
            slot.conns.append(&mut gone_slot.conns);
            slot.chat.append(&mut gone_slot.chat);
            slot.born.append(&mut gone_slot.born);
            slot.status.append(&mut gone_slot.status);
            slot.entities += gone_slot.entities;
            slot.entity_types.append(&mut gone_slot.entity_types);
            slot.keep = false;
            slot.players.append(&mut gone_slot.players);
            slot.places.append(&mut gone_slot.places);
            slot.sleep = (
                slot.sleep.0 + gone_slot.sleep.0,
                slot.sleep.1 + gone_slot.sleep.1,
                slot.sleep.2 + gone_slot.sleep.2,
            );
            slot.chunks += gone_slot.chunks;
            slot.wants = slot.wants.or(gone_slot.wants);
            slot.save_saved = big.regions.saves.saved;
            slot.save_sent = slot.save_sent.min(gone_slot.save_sent);
            slot.game = Some(big);
            self.regions.spares.give(small);
            laps.lap("slot");
            laps.finish();
            log::info!(
                "regions: region {} merged into region {} in {:.3} ms",
                gone_slot.uid,
                slot.uid,
                now.elapsed().as_secs_f64() * 1000.0
            );
            merged = true;
        }
        merged
    }
}

/// Whether region `uid` actively owns the section of chunk `c`.
fn region_owns(shared: &SetShared, uid: RegionId, area: &Area, c: (i32, i32)) -> bool {
    shared.map.owner_of_chunk(c).is_some_and(|o| o.id == uid)
        && area.contains_key(&(c.0 >> SECTION_SHIFT, c.1 >> SECTION_SHIFT))
}

/// Moves the server's `PORTAL` tickets on ground region `uid` owns into its game `w`: only there do they count
/// down. The server has them from before the region took the ground, or placed them there itself.
fn hand_portal_tickets(
    server: &mut horizon_client::ticket_levels::ChunkTickets,
    shared: &SetShared,
    uid: RegionId,
    w: &mut Game<'_>,
) {
    let handed = server.take_portal_tickets(|c| region_owns(shared, uid, &w.regions.area, c));
    w.tickets.give_portal_tickets(handed);
}

impl Game<'_> {
    /// Read the latest published inputs on this region's ground at every tick,
    /// even when the server could not borrow the region between ticks.
    pub(super) fn read_region_fakes(&mut self, fakes: &[super::lan::PresentFake]) {
        let (Some(link), Some(shell)) = (&self.regions.link, &mut self.lan) else {
            return;
        };
        shell.region_fakes.clear();
        shell.region_fakes.extend(
            fakes
                .iter()
                .filter(|p| region_owns(&link.shared, link.id, &self.regions.area, p.at))
                .cloned(),
        );
    }
}

/// Copies the forced chunks whose centre section `uid` actively owns into worker region `w`.
fn sync_region_forced(
    server: &horizon_client::streaming::Streaming,
    shared: &SetShared,
    uid: RegionId,
    w: &mut Game<'_>,
) {
    let server_forced = &server.forced;
    if server_forced.is_empty()
        && w.streaming.forced.is_empty()
        && w.streaming.compact_forced.is_empty()
    {
        return;
    }
    let mine: std::collections::HashSet<(i32, i32)> = server_forced
        .iter()
        .copied()
        .filter(|&c| region_owns(shared, uid, &w.regions.area, c))
        .collect();
    // Footprints can change even if the same centre remains forced.
    w.streaming.compact_forced.clear();
    w.streaming
        .compact_forced
        .extend(mine.iter().filter_map(|c| {
            server
                .compact_forced
                .get(c)
                .map(|&footprint| (*c, footprint))
        }));
    if w.streaming.forced != mine {
        w.streaming.forced = mine;
    }
}

/// Sections of `area` kept still by [`Game::pause_border_sections`]: every ring section, and every non-ring
/// section missing at least one of its eight neighbour sections in `area`.
fn paused_border_sections(area: &Area) -> FxHashSet<(i32, i32)> {
    let sections = area
        .iter()
        .filter(|&(_, &kind)| kind != super::region_map::Kind::Ring)
        .map(|(&s, _)| s)
        .filter(|&(sx, sz)| {
            (-1..=1).any(|dx| (-1..=1).any(|dz| !area.contains_key(&(sx + dx, sz + dz))))
        });
    // A ring section's own neighbours are not the region's: its chunks tick only when they are a ticking
    // section's, which then has a ring of its own.
    let rings = area
        .iter()
        .filter(|&(_, &kind)| kind == super::region_map::Kind::Ring)
        .map(|(&s, _)| s);
    sections.chain(rings).collect()
}

/// Whether any forced chunk's 5×5 `FULL` footprint overlaps a section in `area` that `desired` dropped.
fn forced_footprint_dropped(
    shared: &SetShared,
    local: &std::collections::HashSet<(i32, i32)>,
    area: &Area,
    desired: &Area,
) -> bool {
    let dropped = |c: (i32, i32)| {
        let (x0, x1) = ((c.0 - 2) >> SECTION_SHIFT, (c.0 + 2) >> SECTION_SHIFT);
        let (z0, z1) = ((c.1 - 2) >> SECTION_SHIFT, (c.1 + 2) >> SECTION_SHIFT);
        (x0..=x1).any(|sx| {
            (z0..=z1).any(|sz| !desired.contains_key(&(sx, sz)) && area.contains_key(&(sx, sz)))
        })
    };
    shared.any_forced_in(dropped) || local.iter().copied().any(dropped)
}

/// The chunks region game `w` holds.
fn chunks_of(w: &Game<'_>) -> Vec<ChunkPos> {
    w.world
        .chunks
        .keys()
        .map(|&(x, z)| ChunkPos::new(x, z))
        .collect()
}

/// Takes the reported sleep counts of a region that ended or landed out of the total the server's hub keeps for
/// the regions away.
#[allow(dead_code)]
fn take_sleep(total: &mut (i64, i64, i64), region: (i64, i64, i64)) {
    total.0 = (total.0 - region.0).max(0);
    total.1 = (total.1 - region.1).max(0);
    total.2 = (total.2 - region.2).max(0);
}

fn split<T>(v: &mut Vec<T>, regions: &Lending<'_>, at: impl Fn(&T) -> (f64, f64)) -> Vec<Vec<T>> {
    let places: Vec<Option<usize>> = v
        .iter()
        .map(|item| {
            let (x, z) = at(item);
            regions.of_block(x, z)
        })
        .collect();
    let mut sizes = vec![0usize; regions.parts()];
    for r in places.iter().flatten() {
        sizes[*r] += 1;
    }
    let mut out: Vec<Vec<T>> = sizes.iter().map(|&n| Vec::with_capacity(n)).collect();
    let mut kept = Vec::new();
    for (item, place) in v.drain(..).zip(places) {
        match place {
            Some(r) => out[r].push(item),
            None => kept.push(item),
        }
    }
    *v = kept;
    out
}

/// What a split lends of `layout`: each region's part of the level, but for the chunks the server's streaming has
/// not finished (`held`: not lit, or not post-processed yet) and what stands or is kept in them, which stay with the
/// level. A region game neither lights nor post-processes chunks, and its hub sends its players only finished ones:
/// a chunk lent unfinished was never sent while its region stayed resident, and a player teleported to new ground
/// waited for it for ever. A held chunk goes to its region with the region's next relend once it is finished.
pub(super) struct Lending<'a> {
    layout: &'a Regions,
    held: &'a FxHashSet<(i32, i32)>,
}

/// Where a split sends what it splits: how many parts it makes, and the part an item at a block goes to (None: it
/// stays). A level split goes by its layout ([`Lending`]); entities that left their region's ground by the region
/// that owns it now (region_entities.rs).
pub(super) trait Route {
    fn parts(&self) -> usize;
    fn of_block(&self, x: f64, z: f64) -> Option<usize>;
}

impl Route for Lending<'_> {
    fn parts(&self) -> usize {
        self.layout.parts()
    }

    fn of_block(&self, x: f64, z: f64) -> Option<usize> {
        self.of_chunk(((x.floor() as i32) >> 4, (z.floor() as i32) >> 4))
    }
}

impl Lending<'_> {
    fn parts(&self) -> usize {
        self.layout.parts()
    }

    fn only_region(&self) -> Option<usize> {
        self.layout.only_region()
    }

    /// The region chunk `key` and what is in it are lent to, if any.
    fn of_chunk(&self, key: (i32, i32)) -> Option<usize> {
        if self.held.contains(&key) {
            return None;
        }
        self.layout.of_chunk(key)
    }

    fn of_block(&self, x: f64, z: f64) -> Option<usize> {
        self.of_chunk(((x.floor() as i32) >> 4, (z.floor() as i32) >> 4))
    }
}

/// What goes to each region from the items `take` removes: `at` an item's place, `lend` takes the items
/// whose place a region owns out of the list (in its order) and says which region each went to.
pub(super) fn by_region<T>(
    regions: &impl Route,
    at: impl Fn(&T) -> (f64, f64),
    lend: impl FnOnce(&mut dyn FnMut(&T) -> bool) -> Vec<T>,
) -> Vec<Vec<T>> {
    let mut places: Vec<usize> = Vec::new();
    let taken = lend(&mut |item| {
        let (x, z) = at(item);
        match regions.of_block(x, z) {
            Some(r) => {
                places.push(r);
                true
            }
            None => false,
        }
    });
    let mut out: Vec<Vec<T>> = (0..regions.parts()).map(|_| Vec::new()).collect();
    for (item, r) in taken.into_iter().zip(places) {
        out[r].push(item);
    }
    out
}

/// Split a joined list without replacing the list's residency binding. Only the items that move are touched:
/// the ones that stay keep their place and their membership.
pub(super) fn split_list<T: Joined, const DIRECT: bool>(
    list: &mut JoinList<T, DIRECT>,
    regions: &impl Route,
    at: impl Fn(&T) -> (f64, f64),
) -> Vec<Vec<T>> {
    by_region(regions, at, |take| list.extract_if(take).collect())
}

pub(super) fn split_resident<T: Joined>(
    list: &mut ResidentList<T>,
    regions: &impl Route,
    at: impl Fn(&T) -> (f64, f64),
) -> Vec<Vec<T>> {
    by_region(regions, at, |take| list.extract_if(take).collect())
}

/// A map's entries whose block a region owns, moved into that region's map.
fn split_map<K: std::hash::Hash + Eq + Copy, V>(
    m: &mut HashMap<K, V>,
    regions: &Lending<'_>,
    at: impl Fn(&K) -> (i32, i32),
) -> Vec<HashMap<K, V>> {
    let mut out: Vec<HashMap<K, V>> = (0..regions.parts()).map(|_| HashMap::new()).collect();
    for (k, v) in m.extract_if(|k, _| regions.of_chunk(at(k)).is_some()) {
        let r = regions.of_chunk(at(&k)).expect("filtered");
        out[r].insert(k, v);
    }
    out
}

fn fx_split<K: std::hash::Hash + Eq + Copy, V>(
    m: &mut FxHashMap<K, V>,
    regions: &Lending<'_>,
    at: impl Fn(&K) -> (i32, i32),
) -> Vec<FxHashMap<K, V>> {
    let mut out: Vec<FxHashMap<K, V>> = (0..regions.parts()).map(|_| Default::default()).collect();
    for (k, v) in m.extract_if(|k, _| regions.of_chunk(at(k)).is_some()) {
        let r = regions.of_chunk(at(&k)).expect("filtered");
        out[r].insert(k, v);
    }
    out
}

fn block_chunk(p: (i32, i32, i32)) -> (i32, i32) {
    (p.0 >> 4, p.2 >> 4)
}
fn array_chunk(p: &[i32; 3]) -> (i32, i32) {
    (p[0] >> 4, p[2] >> 4)
}

/// One region's part of a level, split out of the server's game ([`Game::split_level`]).
pub(super) struct RegionPart {
    /// The chunks of the part already scanned for creaking hearts.
    pub(super) scanned: horizon_client::fast_hash::FxHashSet<(i32, i32)>,
    pub(super) world: horizon_client::world::World,
    pub(super) ticks: horizon_world::level::Ticks,
    pub(super) sections: horizon_client::random_tick_sections::RandomTickSections,
    pub(super) sequences: horizon_client::random_sequences::RandomSequences,
    pub(super) mobs: Vec<Mob>,
    pub(super) dropped: Vec<super::ItemEntity>,
    pub(super) orbs: Vec<super::ExperienceOrb>,
    pub(super) projectiles: Vec<horizon_client::projectiles::Projectile>,
    #[expect(
        clippy::vec_box,
        reason = "split_list moves already-boxed rows; reboxing would allocate again"
    )]
    pub(super) falling: Vec<Box<super::FallingBlock>>,
    pub(super) paintings: Vec<horizon_client::entities::Painting>,
    pub(super) item_frames: Vec<horizon_client::entities::ItemFrame>,
    pub(super) armor_stands: Vec<horizon_client::entities::ArmorStand>,
    pub(super) cushions: Vec<horizon_client::entities::Cushion>,
    pub(super) others: Vec<super::commands::OtherEntity>,
    pub(super) general: Vec<super::general::GeneralRow>,
    pub(super) boats: Vec<super::boats::Boat>,
    pub(super) carts: Vec<super::minecarts::Minecart>,
    pub(super) bolts: Vec<super::lightning::Bolt>,
    pub(super) crystals: Vec<super::dragon::Crystal>,
    /// Without the End fight's own, which goes with the fight.
    pub(super) dragons: Vec<super::dragon::Dragon>,
    pub(super) breath_clouds: Vec<super::dragon::Breath>,
    pub(super) tridents: Vec<super::trident::ThrownTrident>,
    pub(super) rockets: Vec<super::fireworks::Rocket>,
    pub(super) ominous_spawners: Vec<super::ominous_item_spawner::OminousItemSpawner>,
    pub(super) tnts: Vec<super::tnt::PrimedTnt>,
    pub(super) hoppers: FxHashMap<(i32, i32, i32), super::machines::HopperState>,
    pub(super) jukebox_sounds: HashMap<(i32, i32, i32), super::jukebox::PlayingSong>,
    pub(super) lid_openers: HashMap<(i32, i32, i32), i32>,
    pub(super) knot_ids: HashMap<[i32; 3], u32>,
    pub(super) lectern_pulses: Vec<((i32, i32, i32), i32)>,
    pub(super) anims: horizon_client::block_entity_anim::BlockEntityAnims,
}

/// A level split into its regions' parts, and the chunks each region holds (for the block ticks' return).
pub(super) struct LevelSplit {
    pub parts: Vec<RegionPart>,
    pub chunks: Vec<Vec<ChunkPos>>,
}

impl Game<'_> {
    /// The level in place split into `layout`'s parts: each region's chunks, block entities, ticks and
    /// entities moved out of this game's level; what no region owns stays, and so do the chunks the streaming has
    /// not finished, with what is in them ([`Lending`]).
    ///
    /// `hold_unfinished`: the streaming of this game's level has chunks it has not finished (the server's game).
    /// A region game's chunks are all finished: a part split out of one moves every chunk it owns.
    pub(super) fn split_level(&mut self, layout: &Regions, hold_unfinished: bool) -> LevelSplit {
        // A split restricted to one region reads the chunks of its sections alone, not the level's every chunk: the
        // cost of a relend follows the region, not the level.
        let scope: Option<Vec<(i32, i32)>> = layout.only_region().map(|k| layout.chunk_keys(k));
        let unfinished = |c: &horizon_client::chunk::Chunk| !c.lit || !c.postprocess.is_empty();
        let held: FxHashSet<(i32, i32)> = match &scope {
            _ if !hold_unfinished => FxHashSet::default(),
            Some(keys) => keys
                .iter()
                .filter(|key| self.world.chunks.get(key).is_some_and(|c| unfinished(c)))
                .copied()
                .collect(),
            None => self
                .world
                .chunks
                .iter()
                .filter(|(_, c)| unfinished(c))
                .map(|(&key, _)| key)
                .collect(),
        };
        let regions = &Lending {
            layout,
            held: &held,
        };
        let n = regions.parts();
        let first = layout.band + regions.only_region().unwrap_or(0);
        let of_chunk = |key: (i32, i32)| regions.of_chunk(key);
        // Entities read from chunk files still wait in the world: they join the level first (the step a tick
        // takes), or they would be added to chunks this game no longer holds once those went to a region.
        self.spawn_loaded_entities();
        // The fight names its own dragon, which `lend_level_owned` moves with it.
        if self.dimension_type().has_ender_dragon_fight && self.holds_fight() {
            self.load_fight();
        }
        let fight_dragon = self.fight_dragon_id();
        let mut chunks: Vec<Vec<ChunkPos>> = vec![Vec::new(); n];
        match &scope {
            Some(keys) => {
                for &(x, z) in keys {
                    if self.world.chunks.contains_key(&(x, z))
                        && let Some(r) = of_chunk((x, z))
                    {
                        chunks[r].push(ChunkPos::new(x, z));
                    }
                }
            }
            None => {
                for &(x, z) in self.world.chunks.keys() {
                    if let Some(r) = of_chunk((x, z)) {
                        chunks[r].push(ChunkPos::new(x, z));
                    }
                }
            }
        }
        let seeds: Vec<i64> = (0..n)
            .map(|_| horizon_core::random::RandomSource::next_long(&mut self.world.random))
            .collect();
        let tick_seeds: Vec<i32> = seeds.iter().map(|s| *s as i32).collect();
        // The world's chunks, the scheduled ticks and the random-tick sections move on threads of their own at
        // once (each touches only its own part of the level), the entities are sorted meanwhile on this one.
        // `sequences` below is split after: it reads no entity.
        let (world, block_ticks, sections_of) = (
            &mut self.world,
            &mut self.block_ticks,
            &mut self.random_tick_sections,
        );
        let (chunks_ref, seeds_ref, tick_seeds_ref) = (&chunks, &seeds, &tick_seeds);
        let scope_ref = scope.as_deref();
        let parts = std::thread::scope(|scope| {
            let worlds =
                Transfer::start(scope, move || world.lend(n, of_chunk, seeds_ref, scope_ref));
            let ticks = Transfer::start(scope, move || {
                block_ticks.lend(chunks_ref, tick_seeds_ref, first)
            });
            let sections = Transfer::start(scope, move || sections_of.lend(n, of_chunk, scope_ref));
            let v3 = |p: &horizon_core::geometry::Vec3| (p.x, p.z);
            let a3 = |p: &[f64; 3]| (p[0], p[2]);
            let b3 = |p: &[i32; 3]| (f64::from(p[0]), f64::from(p[2]));
            let mut mobs = split_list(&mut self.mobs, regions, |m| v3(&m.position));
            let mut dropped = split_list(&mut self.dropped, regions, |d| v3(&d.position));
            let mut orbs = split_list(&mut self.orbs, regions, |o| v3(&o.position));
            let mut projectiles =
                split_list(
                    &mut self.creatures.projectiles,
                    regions,
                    |p| v3(&p.position),
                );
            let mut falling = split_list(&mut self.falling, regions, |f| v3(&f.position));
            let mut paintings = split_list(&mut self.paintings, regions, |p| b3(&p.pos));
            let mut item_frames = split_list(&mut self.item_frames, regions, |f| b3(&f.pos));
            let mut armor_stands = split_list(&mut self.armor_stands, regions, |s| v3(&s.position));
            let mut cushions = split_list(&mut self.cushions, regions, |c| v3(&c.position));
            let mut others = split_resident(&mut self.others, regions, |o| v3(&o.position));
            let mut general = split_list(&mut self.resident_entities.general.rows, regions, |g| {
                v3(&g.position)
            });
            let mut boats = split_list(&mut self.boats, regions, |b| v3(&b.position));
            let mut carts = split_list(&mut self.carts, regions, |c| v3(&c.position));
            let mut bolts = split(&mut self.bolts, regions, |b| a3(&b.at));
            let mut crystals = split_list(&mut self.crystals, regions, |c| v3(&c.position));
            let mut dragons = by_region(
                regions,
                |d: &super::dragon::Dragon| v3(&d.position),
                |take| {
                    self.dragon
                        .extract_if(|d| Some(d.id) != fight_dragon && take(d))
                },
            );
            let mut breath_clouds = split_resident(&mut self.breath_clouds, regions, |b| a3(&b.at));
            let mut tridents = split_list(&mut self.tridents, regions, |t| v3(&t.position));
            let mut rockets = split_list(&mut self.rockets, regions, |r| v3(&r.position));
            let mut ominous_spawners =
                split_resident(&mut self.ominous_spawners, regions, |o| a3(&o.position));
            let mut tnts = split_list(&mut self.tnts, regions, |t| v3(&t.position));
            let mut hoppers = fx_split(&mut self.hoppers, regions, |p| block_chunk(*p));
            let mut jukebox_sounds =
                split_map(&mut self.jukebox_sounds, regions, |p| block_chunk(*p));
            let mut lid_openers = split_map(&mut self.lid_openers, regions, |p| block_chunk(*p));
            let mut knot_ids = split_map(&mut self.knot_ids, regions, array_chunk);
            let mut scanned =
                self.creaking
                    .split_scanned(n, |key| regions.of_chunk(key), scope_ref);
            let mut lectern_pulses: Vec<Vec<((i32, i32, i32), i32)>> =
                (0..n).map(|_| Vec::new()).collect();
            self.lectern_pulses
                .retain(|&(p, t)| match regions.of_chunk(block_chunk(p)) {
                    Some(r) => {
                        lectern_pulses[r].push((p, t));
                        false
                    }
                    None => true,
                });
            let mut animations = animations::split(&mut self.be_anims, regions);
            let (worlds, ticks, sections) = match (worlds.join(), ticks.join(), sections.join()) {
                (Ok(w), Ok(t), Ok(s)) => (w, t, s),
                (Err(e), _, _) | (_, Err(e), _) | (_, _, Err(e)) => std::panic::resume_unwind(e),
            };
            let mut sequences = self.rand_sequences.split(n + 1);
            // The level's own sequences stay with the level (the first of the split).
            self.rand_sequences = sequences.remove(0);
            let mut parts = Vec::with_capacity(n);
            for (r, ((world, ticks), sections)) in
                worlds.into_iter().zip(ticks).zip(sections).enumerate()
            {
                parts.push(RegionPart {
                    world,
                    ticks,
                    sections,
                    sequences: sequences.remove(0),
                    mobs: std::mem::take(&mut mobs[r]),
                    dropped: std::mem::take(&mut dropped[r]),
                    orbs: std::mem::take(&mut orbs[r]),
                    projectiles: std::mem::take(&mut projectiles[r]),
                    falling: std::mem::take(&mut falling[r]),
                    paintings: std::mem::take(&mut paintings[r]),
                    item_frames: std::mem::take(&mut item_frames[r]),
                    armor_stands: std::mem::take(&mut armor_stands[r]),
                    cushions: std::mem::take(&mut cushions[r]),
                    others: std::mem::take(&mut others[r]),
                    general: std::mem::take(&mut general[r]),
                    boats: std::mem::take(&mut boats[r]),
                    carts: std::mem::take(&mut carts[r]),
                    bolts: std::mem::take(&mut bolts[r]),
                    crystals: std::mem::take(&mut crystals[r]),
                    dragons: std::mem::take(&mut dragons[r]),
                    breath_clouds: std::mem::take(&mut breath_clouds[r]),
                    tridents: std::mem::take(&mut tridents[r]),
                    rockets: std::mem::take(&mut rockets[r]),
                    ominous_spawners: std::mem::take(&mut ominous_spawners[r]),
                    tnts: std::mem::take(&mut tnts[r]),
                    hoppers: std::mem::take(&mut hoppers[r]),
                    jukebox_sounds: std::mem::take(&mut jukebox_sounds[r]),
                    lid_openers: std::mem::take(&mut lid_openers[r]),
                    knot_ids: std::mem::take(&mut knot_ids[r]),
                    lectern_pulses: std::mem::take(&mut lectern_pulses[r]),
                    scanned: std::mem::take(&mut scanned[r]),
                    anims: animations(r),
                });
            }
            parts
        });
        LevelSplit { parts, chunks }
    }
}

/// Pure ownership check behind [`Game::chunk_owned_elsewhere`].
fn is_chunk_owned_elsewhere(
    link: Option<&RegionLink>,
    leaving: &FxHashSet<super::region_map::Section>,
    resident: Option<&ResidentSet>,
    chunk: (i32, i32),
) -> bool {
    if leaving.contains(&(chunk.0 >> SECTION_SHIFT, chunk.1 >> SECTION_SHIFT)) {
        return true;
    }
    if let Some(link) = link
        && (link
            .shared
            .map
            .owner_of_chunk(chunk)
            .is_some_and(|o| o.id != link.id)
            || link.shared.server_holds(chunk))
    {
        return true;
    }
    if let Some(set) = resident
        && (set.shared.map.owner_of_chunk(chunk).is_some() || set.lent.contains(&chunk))
    {
        return true;
    }
    false
}

#[cfg(test)]
#[path = "regions/block_contact_tests.rs"]
mod block_contact_tests;

#[cfg(test)]
mod ownership_tests {
    use super::*;
    use horizon_core::nbt::Tag;

    thread_local! {
        static MEANWHILE: std::cell::RefCell<Option<Box<dyn FnOnce()>>> = const { std::cell::RefCell::new(None) };
    }

    /// Where another thread could get in between two steps of this one: runs what a test set for it.
    pub(super) fn meanwhile() {
        if let Some(other) = MEANWHILE.with(|m| m.borrow_mut().take()) {
            other();
        }
    }

    pub(super) fn set_meanwhile(other: impl FnOnce() + 'static) {
        MEANWHILE.with(|m| *m.borrow_mut() = Some(Box::new(other)));
    }

    /// A section its owner gives up just as another region claims it is a vacant one, which the server may have
    /// loaded a chunk of.
    #[test]
    fn a_section_released_while_another_region_claims_it_waits_for_the_server_too() {
        let shared = Arc::new(SetShared::default());
        assert_eq!(shared.claim(1, (0, 0), Kind::View), Claim::Held);
        shared.set_server_held(std::iter::empty());
        assert!(!shared.server_holds((1, 1)));
        let other = Arc::clone(&shared);
        set_meanwhile(move || other.map.release(1, (0, 0)));
        assert_eq!(shared.claim(2, (0, 0), Kind::View), Claim::Held);
        assert!(shared.server_holds((1, 1)), "the server has not answered");
        shared.set_server_held(std::iter::empty());
        assert!(!shared.server_holds((1, 1)));
    }

    /// Regions that claim while the server answers: whatever the server had said before a claim, the claimer
    /// waits for the answer after it.
    #[test]
    fn no_claim_is_answered_by_what_the_server_said_before_it() {
        let shared = Arc::new(SetShared::default());
        // The answer that is being worked out as the claim comes: it looked at the chunks before.
        let other = Arc::clone(&shared);
        let chunks = [(1, 1)].into_iter().inspect(move |_| {
            assert_eq!(other.claim(1, (0, 0), Kind::View), Claim::Held);
        });
        shared.set_server_held(chunks);
        assert!(shared.server_holds((1, 1)) && shared.server_holds((2, 2)));
        shared.set_server_held(std::iter::empty());
        assert!(!shared.server_holds((1, 1)));
    }

    /// A region that claims ground nobody owns reads no chunk of it before the server has said which it holds:
    /// the server may have loaded one since it last did.
    #[test]
    fn a_claimed_chunk_is_the_servers_until_it_answers() {
        let shared = SetShared::default();
        let (held, free) = ((1, 1), (2, 2));
        shared.set_server_held([held].into_iter());
        assert!(!shared.server_holds(held), "nobody claimed it");
        assert_eq!(shared.claim(1, (0, 0), Kind::View), Claim::Held);
        assert!(shared.server_holds(held) && shared.server_holds(free));
        shared.set_server_held([held].into_iter());
        assert!(shared.server_holds(held) && !shared.server_holds(free));
        // The owner claims it again: the answer stands.
        assert_eq!(shared.claim(1, (0, 0), Kind::Ticking), Claim::Held);
        assert!(!shared.server_holds(free));
        shared.set_server_held(std::iter::empty());
        assert!(!shared.server_holds(held));
    }

    /// A region that claims a chunk's section just as the server unloads the chunk: its entities are saved with it.
    #[test]
    #[ignore = "daily"]
    fn entities_of_a_chunk_claimed_while_it_unloads_are_saved_with_it() {
        crate::game::native_entity_refs::tests::with_game(|game| {
            let key = (0, 0);
            let shared = Arc::new(SetShared::default());
            let set = ResidentSet {
                games: Vec::new(),
                lent: Default::default(),
                shared: Arc::clone(&shared),
            };
            game.regions.resident.insert(game.dim, set);
            let pos = [5.5f64, 65.0, 5.5].map(|v| Tag::Double(v.to_bits()));
            let stand = Tag::compound([
                ("id", Tag::String("minecraft:armor_stand".into())),
                ("UUID", Tag::IntArray(vec![26, 12, 22, 1])),
                ("Pos", Tag::List(pos.into())),
            ]);
            game.world.queue_entity_nbt(key, vec![stand]);
            game.spawn_loaded_entities();
            assert_eq!(game.armor_stands.len(), 1);

            set_meanwhile(move || {
                assert_eq!(shared.claim(1, (0, 0), Kind::View), Claim::Held);
            });
            assert!(
                !game.chunk_owned_by_other_region(key),
                "the server has it, so it saves it"
            );
            let saved = game.entity_chunks(&[key].into_iter().collect(), true);
            let records: usize = saved.iter().map(|(_, tags)| tags.len()).sum();
            assert_eq!((records, game.armor_stands.len()), (1, 0));
            game.regions.resident.clear();
        });
    }

    /// The save of a level whose chunk (1, 0) a region changes: 7 before, 42 after. Its first read waits.
    struct Rewritten {
        saved: AtomicU32,
        reads: AtomicUsize,
        closed: AtomicBool,
    }
    impl horizon_client::streaming::ChunkGenerator for Rewritten {
        type Worker = ();
        fn worker(&self) {}
        fn proto(&self, _: &mut (), _: i32, _: i32) -> horizon_client::streaming::Proto {
            unreachable!("every chunk is saved")
        }
        fn finish(&self, _: horizon_client::streaming::Proto) -> horizon_client::chunk::Chunk {
            unreachable!("every chunk is saved")
        }
        fn load(&self, x: i32, z: i32) -> Option<horizon_client::chunk::Chunk> {
            let mut chunk = horizon_client::chunk::Chunk::empty(x, z);
            (chunk.lit, chunk.light_loaded) = (true, true);
            if (x, z) == (1, 0) {
                chunk.set(0, 64, 0, self.saved.load(Ordering::SeqCst));
                self.reads.fetch_add(1, Ordering::SeqCst);
                let start = std::time::Instant::now();
                while self.closed.load(Ordering::SeqCst) && start.elapsed().as_secs() < 30 {
                    std::thread::sleep(std::time::Duration::from_millis(1));
                }
            }
            Some(chunk)
        }
    }

    /// The server reads a chunk of vacant ground, a region claims, changes and saves it, the level's regions come
    /// home and it is split anew: ground vacant in the new split is not ground that stayed vacant.
    #[test]
    #[ignore = "daily"]
    fn a_read_from_before_the_level_landed_is_not_used_after_it_split_again() {
        use horizon_client::{streaming::Streaming, world::World};
        crate::game::native_entity_refs::tests::with_game(|game| {
            let save = Arc::new(Rewritten {
                saved: AtomicU32::new(7),
                reads: AtomicUsize::new(0),
                closed: AtomicBool::new(true),
            });
            let mut streaming = Streaming::new(Arc::clone(&save), game.pack.context.clone(), 2);
            streaming.mesh = false;
            streaming.radius = 0;
            streaming.center = (1, 0);
            let mut world = World::new(horizon_world::registry::BlockStateId(0), 0);
            let start = std::time::Instant::now();
            let mut run = |streaming: &mut Streaming, until: &dyn Fn(&World) -> bool| {
                while !until(&world) {
                    assert!(start.elapsed().as_secs() < 25, "the chunk never came");
                    let _ = streaming.update(&mut world);
                    streaming.wait(std::time::Duration::from_millis(5));
                }
                world.block(16, 64, 0).0
            };

            let first = Arc::new(SetShared::default());
            streaming.set_own(Some(SetShared::vacant_ground(&first)));
            run(&mut streaming, &|_| save.reads.load(Ordering::SeqCst) == 1);
            assert_eq!(first.claim(1, (0, 0), Kind::View), Claim::Held);
            save.saved.store(42, Ordering::SeqCst);
            first.map.release_all(1);
            streaming.set_own(None);
            drop(first);

            let second = Arc::new(SetShared::default());
            streaming.set_own(Some(SetShared::vacant_ground(&second)));
            save.closed.store(false, Ordering::SeqCst);
            let got = run(&mut streaming, &|w| w.chunks.contains_key(&(1, 0)));
            assert_eq!(got, 42, "what the region saved");
            assert_eq!(save.reads.load(Ordering::SeqCst), 2);
        });
    }

    /// `level_delete_chunks` skips chunks owned by any other resident region, held by the server,
    /// lent to a resident region, or in a section this region is leaving.
    #[test]
    fn chunk_owned_elsewhere_protects_other_regions_and_server_held_chunks() {
        let shared = Arc::new(SetShared::default());
        let sec_a = (0 >> SECTION_SHIFT, 0 >> SECTION_SHIFT);
        let sec_b = (64 >> SECTION_SHIFT, 0 >> SECTION_SHIFT);
        shared.map.claim(1, sec_a, Kind::Ticking);
        shared.map.claim(2, sec_b, Kind::Ticking);
        shared.set_server_held([(1, 1)].into_iter());

        let empty_leaving = FxHashSet::default();
        let link_a = RegionLink {
            id: 1,
            shared: Arc::clone(&shared),
            spares: Arc::new(Spares::default()),
            ids: Arc::new(AtomicU64::new(2)),
            pool: Arc::new(AtomicU32::new(1)),
        };
        assert!(
            is_chunk_owned_elsewhere(Some(&link_a), &empty_leaving, None, (64, 0)),
            "region A must not delete region B's chunk"
        );
        assert!(
            is_chunk_owned_elsewhere(Some(&link_a), &empty_leaving, None, (1, 1)),
            "region A must not delete a chunk still held by the server"
        );
        assert!(
            !is_chunk_owned_elsewhere(Some(&link_a), &empty_leaving, None, (0, 0)),
            "region A may delete its own unloaded chunk"
        );

        shared.set_server_held(std::iter::empty());
        assert!(
            !is_chunk_owned_elsewhere(Some(&link_a), &empty_leaving, None, (1, 1)),
            "the region may delete the chunk after the server releases it"
        );

        let mut leaving = FxHashSet::default();
        leaving.insert(sec_a);
        assert!(
            is_chunk_owned_elsewhere(Some(&link_a), &leaving, None, (0, 0)),
            "region A must not delete a chunk in a section it is leaving"
        );

        let mut lent = horizon_client::fast_hash::FxHashSet::default();
        lent.insert((128, 0));
        let resident = ResidentSet {
            games: Vec::new(),
            lent: Arc::new(lent),
            shared: Arc::clone(&shared),
        };
        assert!(
            is_chunk_owned_elsewhere(None, &empty_leaving, Some(&resident), (64, 0)),
            "server must not delete a resident region's chunk"
        );
        assert!(
            is_chunk_owned_elsewhere(None, &empty_leaving, Some(&resident), (128, 0)),
            "server must not delete a lent chunk"
        );
        assert!(
            !is_chunk_owned_elsewhere(None, &empty_leaving, Some(&resident), (256, 0)),
            "server may delete an unowned, unloaded chunk"
        );
    }
}

#[cfg(test)]
#[path = "regions/idle_kick_tests.rs"]
mod idle_kick_tests;
#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use horizon_core::geometry::Vec3;

    thread_local! {
        /// A test that ticks a whole server by regions turns them on for its own thread: the environment
        /// variable is read once for the process.
        pub(in crate::game) static REGIONS_FORCED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    }

    #[test]
    fn thousands_of_lends_across_seventy_regions_take_ids_only_as_they_are_used() {
        let pool = AtomicU32::new(1);
        // Every region game's (next id, end of its block).
        let mut games = vec![(0u32, 0u32); 70];
        let mut blocks: Vec<(u32, u32)> = Vec::new();
        let mut used = 0u64;
        for cycle in 0..5000usize {
            for (k, (next, end)) in games.iter_mut().enumerate() {
                // A lend: the game tops up its block when it runs low.
                let before = *end;
                refill_id_block(&pool, next, end);
                if *end != before {
                    blocks.push((*next, *end));
                }
                // Its tick spawns a few entities; the landing gives nothing back.
                for _ in 0..1 + (cycle * 7 + k * 13) % 40 {
                    *next += 1;
                    assert!(*next < *end, "a tick ran past its block");
                    used += 1;
                }
            }
        }
        let handed = u64::from(pool.load(Ordering::Relaxed));
        assert!(
            handed < u64::from(u32::MAX) / 100,
            "{handed} ids handed out for {used} used"
        );
        // Whatever a game leaves of its blocks is lost, never reused: no two blocks share an id.
        blocks.sort_unstable();
        assert!(blocks.windows(2).all(|w| w[0].1 <= w[1].0));
        assert!(blocks.len() > 70, "the games took more than one block each");
    }

    #[test]
    #[ignore = "daily"]
    fn tps_and_mspt_are_answered_by_the_region_of_the_player_who_typed_them() {
        crate::game::region_teleport_tests::on_server_stack(|| {
            use horizon_protocol::packets::play::{ChatCommand, Serverbound};
            crate::game::native_guest_turn_tests::with_guests(|game| {
                let hub = &game.lan.as_ref().unwrap().hub;
                let typed = |line: &str| {
                    Serverbound::ChatCommand(ChatCommand {
                        command: line.to_owned(),
                    })
                };
                assert!(hub.region_handles(&typed("tps")));
                assert!(hub.region_handles(&typed("mspt")));
                // Every command is the region's: what it works on elsewhere is sent to the game that holds it.
                assert!(hub.region_handles(&typed("fill 0 0 0 1 1 1 stone")));
                assert!(hub.region_handles(&typed("scoreboard players add @a points 1")));
                assert!(hub.region_handles(&typed("kill @a")));
                // Chat, respawning and settings are the region's own.
                assert!(hub.region_handles(&Serverbound::ClientCommand(
                    horizon_protocol::packets::play::ClientCommand { action: 0 }
                )));
            });
        });
    }

    #[test]
    fn a_landed_regions_sleepers_leave_the_away_count() {
        let mut total = (5, 3, 2);
        take_sleep(&mut total, (2, 1, 1));
        assert_eq!(total, (3, 2, 1));
        take_sleep(&mut total, (9, 9, 9));
        assert_eq!(total, (0, 0, 0));
    }

    #[test]
    fn players_far_apart_are_separate_regions() {
        let players = [(0, 0), (400, 0)];
        let r = Regions::new(players, &players, 0);
        assert_eq!(r.count, 2);
        assert_ne!(r.of_chunk((0, 0)), r.of_chunk((400, 0)));
        assert_eq!(r.of_chunk((200, 0)), None);
    }

    #[test]
    fn a_regions_chunk_keys_are_the_chunks_of_the_sections_it_owns() {
        let players = [(0, 0), (400, 0)];
        let r = Regions::new(players, &players, 0);
        for k in 0..r.count {
            let keys = r.chunk_keys(k);
            // A ticking section and the ring around it: 9 sections of 4 x 4 chunks.
            assert_eq!(keys.len(), 9 * 16);
            assert!(keys.iter().all(|&key| r.of_chunk(key) == Some(k)));
        }
    }

    #[test]
    fn ticking_sections_two_apart_merge_three_apart_do_not() {
        // Sections are 4 chunks wide: chunk 0 is section 0, chunk 8 is section 2, chunk 12 is section 3.
        let two = Regions::new([(0, 0), (8, 0)], &[(0, 0), (8, 0)], 0);
        assert_eq!(two.count, 1);
        let three = Regions::new([(0, 0), (12, 0)], &[(0, 0), (12, 0)], 0);
        assert_eq!(three.count, 2);
    }

    #[test]
    fn a_ticking_section_owns_the_ring_around_it() {
        let r = Regions::new([(0, 0)], &[(0, 0)], 0);
        // Section 0 and its eight neighbours: chunks -4..=7 on each side.
        assert_eq!(r.of_chunk((-4, 7)), Some(0));
        assert_eq!(r.of_chunk((7, -4)), Some(0));
        assert_eq!(r.of_chunk((8, 0)), None);
        assert_eq!(r.of_chunk((-5, 0)), None);
    }

    #[test]
    fn a_region_without_a_player_is_dropped() {
        let r = Regions::new([(0, 0), (400, 0)], &[(0, 0)], 0);
        assert_eq!(r.count, 1);
        assert_eq!(r.of_chunk((400, 0)), None);
    }

    #[test]
    fn views_that_touch_merge_and_numbering_is_stable() {
        // Two players 20 chunks apart with a view of 8 chunks: their views reach 4 sections each way and touch.
        let players = [(0, 0), (20, 0)];
        let r = Regions::new([], &players, 8);
        assert_eq!(r.count, 1);
        let again = Regions::new([], &players, 8);
        assert_eq!(again.count, 1);
        assert_eq!(again.of_chunk((-1, 0)), r.of_chunk((-1, 0)));
        assert_eq!(r.of_chunk((-1, 0)), r.of_chunk((0, 0)));
    }

    #[test]
    fn splitting_a_list_keeps_what_no_region_owns() {
        // One region around chunk 0 (blocks -64..128); the entity at x = 1000 stands in no region's chunks.
        let regions = Regions::new([(0, 0)], &[(0, 0)], 0);
        struct TestEntity {
            id: u32,
            x: f64,
            join: horizon_client::join_seq::JoinSeq,
        }
        horizon_client::impl_joined!(TestEntity);
        let mut mobs: JoinList<_> = [(1, 5.0), (2, 1000.0), (3, 20.0)]
            .into_iter()
            .map(|(id, x)| TestEntity {
                id,
                x,
                join: Default::default(),
            })
            .collect();
        let lending = Lending {
            layout: &regions,
            held: &Default::default(),
        };
        let parts = split_list(&mut mobs, &lending, |m| (m.x, 0.0));
        assert_eq!(parts.len(), 1);
        let lent: Vec<u32> = parts[0].iter().map(|m| m.id).collect();
        assert_eq!(lent, [1, 3]);
        // The level keeps the far entity: a save of its chunk still writes it.
        let kept: Vec<u32> = mobs.iter().map(|m| m.id).collect();
        assert_eq!(kept, [2]);
        // A chunk the streaming has not finished (chunk 1, x = 16..32) stays with the level, and so does what
        // stands in it.
        let mut mobs: JoinList<_> = parts.into_iter().flatten().collect();
        let held = [(1, 0)].into_iter().collect();
        let lending = Lending {
            layout: &regions,
            held: &held,
        };
        let parts = split_list(&mut mobs, &lending, |m| (m.x, 0.0));
        let lent: Vec<u32> = parts[0].iter().map(|m| m.id).collect();
        assert_eq!(lent, [1]);
        let kept: Vec<u32> = mobs.iter().map(|m| m.id).collect();
        assert_eq!(kept, [3]);
    }

    #[test]
    fn a_regions_area_says_which_sections_tick_which_are_view_and_which_are_ring() {
        // One player with a view of 8 chunks: the ticking section under them and the view sections around it.
        let r = Regions::new([(0, 0)], &[(0, 0)], 8);
        let area = r.area_of(0);
        assert_eq!(area.get(&(0, 0)), Some(&Kind::Ticking));
        assert_eq!(area.get(&(2, 2)), Some(&Kind::View));
        assert_eq!(area.get(&(1, 0)), Some(&Kind::View));
        // With no view of their own, the ticking section is owned with the ring of one section around it.
        let r = Regions::new([(0, 0)], &[(0, 0)], 0);
        let area = r.area_of(0);
        assert_eq!(area.len(), 9);
        assert_eq!(area.values().filter(|&&k| k == Kind::Ticking).count(), 1);
        assert_eq!(area.values().filter(|&&k| k == Kind::Ring).count(), 8);
    }

    #[test]
    fn players_who_walk_apart_are_separate_groups_and_the_region_keeps_the_one_it_chooses() {
        // The same ticking chunks and two players: together while they stand 6 chunks apart, two groups at 40.
        let together = Regions::new([(0, 0), (6, 0)], &[(0, 0), (6, 0)], 3);
        assert_eq!(together.count, 1);
        let apart = Regions::new([(0, 0), (40, 0)], &[(0, 0), (40, 0)], 3);
        assert_eq!(apart.count, 2);
        // Each group's area is disjoint from the other's: what a split hands over is exactly one group's.
        let (a, b) = (apart.area_of(0), apart.area_of(1));
        assert!(a.keys().all(|s| !b.contains_key(s)));
        // A region carved out of another owns exactly the area it was given, as one region.
        let carved = Regions::for_area(&b, 9 << 20);
        assert_eq!(carved.parts(), 1);
        assert_eq!(carved.of_chunk((40, 0)), Some(0));
        assert_eq!(carved.of_chunk((0, 0)), None);
        assert_eq!(carved.chunk_keys(0).len(), b.len() * 16);
    }

    /// A region game holding two players far apart, each with chunks around them, a cow and an item, claiming
    /// the union of their areas as one region: what a region looks like when its players have walked apart.
    /// `test` gets that game and a spare game to split into.
    pub(in crate::game) fn region_of_two_far_players(
        test: impl FnOnce(&mut Game<'_>, Box<Game<'static>>, Arc<SetShared>, Arc<Spares>),
    ) {
        region_of_two_players(300, test);
    }

    /// [`region_of_two_far_players`] with the second player in chunk `(far_chunk, 0)`.
    pub(in crate::game) fn region_of_two_players(
        far_chunk: i32,
        test: impl FnOnce(&mut Game<'_>, Box<Game<'static>>, Arc<SetShared>, Arc<Spares>),
    ) {
        crate::game::native_guest_turn_tests::with_guests(|game| {
            let far = f64::from(far_chunk * 16);
            game.lan
                .as_mut()
                .unwrap()
                .hub
                .update_guest(13, |g| {
                    g.position = [far, 64.0, 5.0];
                    g.health = 7.5;
                })
                .unwrap();
            for (cx, cz) in [(0, 0), (far_chunk, 0)] {
                for dx in -1..=1 {
                    for dz in -1..=1 {
                        game.world.chunks.insert(
                            (cx + dx, cz + dz),
                            Arc::new(horizon_client::chunk::Chunk::empty(cx + dx, cz + dz)),
                        );
                    }
                }
            }
            let cow = game.res.mob_types().get("minecraft:cow").unwrap().clone();
            let mut near = Mob::new(101, cow.clone(), Vec3::new(3.5, 64.0, 5.5), 0.0);
            near.health = 4.0;
            let mut away = Mob::new(202, cow, Vec3::new(far + 0.5, 64.0, 5.5), 0.0);
            away.health = 3.0;
            game.mobs.push(near);
            game.mobs.push(away);
            game.persist.uuids.insert(202, [1, 2, 3, 4]);
            // The spare a region splits into: made as the server's thread makes them.
            let res = game.static_resources();
            let spare = Box::new(
                super::super::integrated::server_game(
                    res,
                    game.pack.clone(),
                    game.options.clone(),
                    game.settings.clone(),
                )
                .unwrap(),
            );
            // The players' areas as one region claimed them.
            let ticking: Vec<(i32, i32)> = game.world.chunks.keys().copied().collect();
            let cut = Regions::new(
                ticking,
                &[(0, 0), (far_chunk, 0)],
                game.lan.as_ref().unwrap().hub.config.view_distance + 1,
            );
            assert_eq!(cut.count, 2);
            let shared = Arc::new(SetShared::default());
            let spares = Arc::<Spares>::default();
            let mut area = cut.area_of(0);
            area.extend(cut.area_of(1));
            for (&section, &kind) in &area {
                assert_eq!(shared.map.claim(7, section, kind), Claim::Held);
            }
            game.regions.area = area;
            game.regions.worker = true;
            game.regions.link = Some(RegionLink {
                shared: Arc::clone(&shared),
                id: 7,
                spares: Arc::clone(&spares),
                ids: Arc::new(AtomicU64::new(7)),
                pool: Arc::new(AtomicU32::new(1_000_000)),
            });
            test(game, spare, shared, spares);
        });
    }

    #[test]
    #[ignore = "daily"]
    fn a_region_loads_only_the_ticket_areas_on_its_own_ground() {
        crate::game::region_teleport_tests::on_server_stack(|| {
            region_of_two_far_players(|game, spare, shared, spares| {
                // The level's tickets, of which every region holds a copy: one by each player.
                game.tickets.add_player_spawn((2, 0));
                game.tickets.add_player_spawn((302, 0));
                game.update_chunk_tickets();
                spares.give(spare);
                let mut other = game.region_topology().born.into_iter().next().unwrap().game;
                assert_ne!(
                    shared.map.owner_of_chunk((2, 0)).unwrap().id,
                    shared.map.owner_of_chunk((302, 0)).unwrap().id
                );
                other.tick_lan(false);
                let loads = |chunk| {
                    other
                        .streaming
                        .extra
                        .iter()
                        .any(|&(center, _)| center == chunk)
                };
                assert!(loads((302, 0)), "its own player's ticket");
                assert!(!loads((2, 0)), "the other region's");
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn vanished_staff_keep_a_view_across_a_region_split() {
        use horizon_client::lan::guest::SPECTATOR;
        use mod_api::{PermissionNode, PermissionValueType};

        crate::game::region_teleport_tests::on_server_stack(|| {
            region_of_two_far_players(|game, spare, shared, spares| {
                let hub = &mut game.lan.as_mut().unwrap().hub;
                hub.update_guest(13, |g| g.game_mode = 0).unwrap();
                let node =
                    PermissionNode::new("staff-tools.vanish.see", PermissionValueType::Boolean);
                hub.set_node_hidden(13, Some(node));
                game.update_chunk_tickets();
                spares.give(spare);
                let mut observer = game.region_topology().born.into_iter().next().unwrap().game;
                assert_eq!(
                    shared.map.owner_of_chunk((300, 0)).unwrap().kind,
                    Kind::View
                );
                assert_eq!(
                    shared.map.owner_of_chunk((0, 0)).unwrap().kind,
                    Kind::Ticking
                );
                observer.update_chunk_tickets();
                assert!(!observer.tickets.levels().entity_ticking(300, 0));
                observer
                    .world
                    .chunks
                    .mutate_chunk((300, 0), |chunk| {
                        Arc::make_mut(chunk).lit = true;
                    })
                    .unwrap();
                observer.lan.as_mut().unwrap().hub.ticks = 3;
                observer.tick_lan(false);
                let guest = observer.lan.as_ref().unwrap().hub.guest(13).unwrap();
                assert!(guest.sent_chunks.contains(&(300, 0)));
                assert!(observer.streaming.extra.contains(&((300, 0), 3)));

                observer
                    .lan
                    .as_mut()
                    .unwrap()
                    .hub
                    .update_guest(13, |g| g.game_mode = SPECTATOR)
                    .unwrap();
                observer.update_chunk_tickets();
                assert!(!observer.tickets.levels().entity_ticking(300, 0));

                // The original hub changes the hide before the next network pass.
                game.lan.as_mut().unwrap().hub.set_node_hidden(13, None);
                observer.update_chunk_tickets();
                assert!(observer.tickets.levels().entity_ticking(300, 0));
                observer.region_topology();
                assert_eq!(
                    shared.map.owner_of_chunk((300, 0)).unwrap().kind,
                    Kind::Ticking
                );
            });
        });
    }

    /// A spare region game made as the server's thread makes them, for the abandonment tests below.
    pub(in crate::game) fn spare_game(game: &mut Game<'_>) -> Box<Game<'static>> {
        let res = game.static_resources();
        Box::new(
            super::super::integrated::server_game(
                res,
                game.pack.clone(),
                game.options.clone(),
                game.settings.clone(),
            )
            .unwrap(),
        )
    }

    /// A map made in a region the watchdog lets go (its failed tick's game handed over, `hung`
    /// false; or its thread still holding it, `hung` true) is still there afterwards: in the
    /// server's shared table, usable, and its id spent in the server's saved counter, so the
    /// next map made does not reuse it. A normal landing (`take_region_back`) is not involved.
    fn a_map_survives_the_watchdog_letting_go(hung: bool) {
        crate::game::region_teleport_tests::on_server_stack(move || {
            crate::game::native_guest_turn_tests::with_guests(|game| {
                let mut spent = spare_game(game);
                game.lend_maps(&mut spent);
                let id = spent.new_map_id(crate::game::maps::MapData::fresh(
                    8.0,
                    8.0,
                    0,
                    "minecraft:overworld",
                ));
                let mut slot = Slot::new(spent, 9);
                if hung {
                    // As when its tick hangs: the thread still holds the game, the slot none.
                    std::mem::forget(slot.game.take());
                }
                let mut set = ResidentSet {
                    games: vec![slot],
                    lent: Arc::default(),
                    shared: Arc::new(SetShared::default()),
                };
                game.let_region_go(&mut set, 0, None, "its tick failed (test)");
                assert!(set.games.is_empty(), "the region was not let go");
                assert_eq!(
                    game.with_map(id, |m| m.dimension.clone()),
                    Some("minecraft:overworld".to_owned()),
                    "the watchdog region's map did not survive in the server's table"
                );
                assert!(
                    game.known_last_map_id() >= id,
                    "the server's saved last map id {} is behind the abandoned region's map {id}",
                    game.known_last_map_id()
                );
                let next = game.new_map_id(crate::game::maps::MapData::fresh(
                    0.0,
                    0.0,
                    0,
                    "minecraft:overworld",
                ));
                assert_ne!(next, id, "the next map reuses the abandoned region's id");
                assert!(next > id, "the next map id {next} is not past {id}");
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn a_map_made_in_a_region_whose_tick_failed_survives_the_watchdog() {
        a_map_survives_the_watchdog_letting_go(false);
    }

    #[test]
    #[ignore = "daily"]
    fn a_map_made_in_a_hung_region_survives_the_watchdog() {
        a_map_survives_the_watchdog_letting_go(true);
    }

    /// A spent region's waiting pearl goes back to the server's game (its chunk's owner here)
    /// instead of riding its shell into the spares: the server holds it waiting, ticketed.
    #[test]
    #[ignore = "daily"]
    fn a_spent_regions_waiting_pearl_goes_back_to_the_server() {
        crate::game::region_teleport_tests::on_server_stack(|| {
            crate::game::native_guest_turn_tests::with_guests(|game| {
                let mut spent = spare_game(game);
                spent.world.chunks.clear();
                let shell = game.lan.as_ref().unwrap().region_shell();
                spent.lan = Some(shell);
                let tag = horizon_core::nbt::parse_snbt(
                    "{id:\"minecraft:ender_pearl\",Pos:[1000.5d,101.0d,2000.5d],Motion:[0d,0d,0d],\
                 UUID:[I;7,7,7,3],Owner:[I;0,0,0,1]}",
                )
                .unwrap()
                .0;
                spent.lan.as_mut().unwrap().ender_pearls.push(
                    crate::game::lan_ender_pearls::WaitingPearl {
                        owner: [0, 0, 0, 1],
                        dim: Dim::Overworld,
                        chunk: (62, 125),
                        tag,
                    },
                );
                let mut set = ResidentSet {
                    games: vec![Slot::new(spent, 9)],
                    lent: Arc::default(),
                    shared: Arc::new(SetShared::default()),
                };
                assert!(
                    game.end_spent_region(&mut set, 0),
                    "the spent region did not end"
                );
                let host = game.lan.as_ref().unwrap();
                assert_eq!(
                    host.ender_pearls.len(),
                    1,
                    "the pearl did not come back to the server's host"
                );
                assert_eq!(host.ender_pearls[0].chunk, (62, 125));
                assert!(
                    host.ender_pearls[0].dim == Dim::Overworld
                        && game
                            .tickets
                            .ender_pearl_tickets()
                            .iter()
                            .any(|t| t.chunk == (62, 125)),
                    "the pearl back home lost its ticket or level"
                );
            });
        });
    }

    pub(in crate::game) fn mob_ids(game: &Game<'_>) -> Vec<u32> {
        let mut ids: Vec<u32> = game.mobs.iter().map(|m| m.id).collect();
        ids.sort_unstable();
        ids
    }

    pub(in crate::game) fn guest_conns(game: &Game<'_>) -> Vec<u32> {
        let mut conns: Vec<u32> = game.lan.as_ref().map_or(Vec::new(), |h| {
            h.hub.guests.iter().map(|g| g.conn).collect()
        });
        conns.sort_unstable();
        conns
    }

    #[test]
    #[ignore = "daily"]
    fn performance_capture_keeps_the_far_players_chunks_and_cow_after_a_split() {
        crate::game::region_teleport_tests::on_server_stack(|| {
            let drone = mod_api::__private::GeneralEntityTypeDeclaration {
                mod_id: "regiontest".into(),
                id: "regiontest:drone".into(),
                ..Default::default()
            };
            crate::game::general::with_test_general_catalog(&[drone], || {
                region_of_two_far_players(|home, spare, shared, spares| {
                    home.spawn_fresh_general_row(0, [4800.5, 64.0, 5.5], [0.0; 3], [0.0; 2])
                        .unwrap();
                    spares.give(spare);
                    let worker = home.region_topology().born.pop().unwrap().game;
                    assert_eq!(worker.entity_count(), 2);
                    let slot = Slot::new(worker, 8);
                    home.regions.resident.insert(
                        Dim::Overworld,
                        ResidentSet {
                            shared,
                            games: vec![slot],
                            lent: Arc::default(),
                        },
                    );

                    let counts = home.perf_world_counts();
                    assert_eq!((counts.players, counts.chunks, counts.entities), (2, 18, 3));
                    let levels = home.level_counts();
                    let level = levels
                        .iter()
                        .find(|l| l.dimension == Dim::Overworld.id())
                        .unwrap();
                    assert_eq!(level.chunks, 18);
                    assert_eq!(
                        level.entities,
                        [("minecraft:cow".into(), 2), ("regiontest:drone".into(), 1)]
                    );
                });
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn a_region_whose_players_walked_apart_splits_itself_and_each_part_keeps_its_state() {
        crate::game::region_teleport_tests::on_server_stack(|| {
            region_of_two_far_players(|a, spare, shared, spares| {
                spares.give(spare);
                let report = a.region_topology();
                assert_eq!(report.born.len(), 1, "one new region for the far player");
                let mut born = report.born.into_iter().next().unwrap();
                // The player with more... both have one: the first group keeps, the far one is carved out.
                assert_eq!(born.conns, [13]);
                assert_eq!(report.conns, Some(vec![12]));
                let b = &mut born.game;
                // Entities and players: each in the region that owns their place, with what they held.
                assert_eq!(mob_ids(a), [101]);
                assert_eq!(mob_ids(b), [202]);
                assert_eq!(b.mobs[0].health, 3.0);
                assert_eq!(b.persist.uuids.get(&202), Some(&[1, 2, 3, 4]));
                assert_eq!(guest_conns(a), [12]);
                assert_eq!(guest_conns(b), [13]);
                let moved = b.lan.as_ref().unwrap().hub.guest(13).unwrap();
                assert_eq!((moved.health, moved.position[0]), (7.5, 4800.0));
                // Chunks: the 3 x 3 around each player, none shared.
                assert_eq!(a.world.chunks.len(), 9);
                assert_eq!(b.world.chunks.len(), 9);
                assert!(b.world.chunks.contains_key(&(300, 0)));
                // The sections: the far ones are the new region's in the map, and the region's own area lost them.
                let link = a.regions.link.clone().unwrap();
                assert_eq!(
                    shared.map.owner_of_chunk((300, 0)).map(|o| o.id),
                    Some(born.id)
                );
                assert_eq!(
                    shared.map.owner_of_chunk((0, 0)).map(|o| o.id),
                    Some(link.id)
                );
                assert!(
                    a.regions
                        .area
                        .keys()
                        .all(|s| shared.map.owner(*s).map(|o| o.id) == Some(link.id))
                );
                assert!(
                    b.regions
                        .area
                        .keys()
                        .all(|s| shared.map.owner(*s).map(|o| o.id) == Some(born.id))
                );
                // Both are regions that stand on their own: nobody asks for anything more.
                assert!(report.wants.is_none());
                assert_eq!(*shared.merges.lock().unwrap(), Default::default());
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn a_region_that_finds_no_spare_game_keeps_everything_and_asks_for_one() {
        crate::game::region_teleport_tests::on_server_stack(|| {
            region_of_two_far_players(|a, _spare, _shared, spares| {
                let report = a.region_topology();
                assert!(report.born.is_empty());
                assert_eq!(spares.wanted.load(Ordering::Relaxed), 1);
                // Nothing moved, and the next tick works it out again.
                assert_eq!(mob_ids(a), [101, 202]);
                assert_eq!(guest_conns(a), [12, 13]);
                assert_eq!(a.regions.topology_seen, None);
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn a_region_that_split_is_not_drawn_back_by_the_ground_it_no_longer_needs() {
        crate::game::region_teleport_tests::on_server_stack(|| {
            region_of_two_far_players(|a, spare, shared, spares| {
                // Ground the far player walked away from: sections the region still holds as it held them (ticking),
                // next to the far player's area, with nobody in them and nothing ticking now.
                let link = a.regions.link.clone().unwrap();
                let edge = a
                    .regions
                    .area
                    .keys()
                    .filter(|s| s.0 > 50)
                    .map(|s| s.0)
                    .min()
                    .unwrap();
                for sz in -1..=1 {
                    for sx in [edge - 2, edge - 1] {
                        assert_eq!(
                            shared.map.claim(link.id, (sx, sz), Kind::Ticking),
                            Claim::Held
                        );
                        a.regions.area.insert((sx, sz), Kind::Ticking);
                    }
                }
                spares.give(spare);
                let report = a.region_topology();
                assert_eq!(report.born.len(), 1, "the far player's region splits off");
                // The two stand apart: neither asks to merge with the other, so the split is not undone at the next
                // tick boundary (it was, about five times a second, on a world with 20 roaming players).
                assert_eq!(*shared.merges.lock().unwrap(), Default::default());
                let born = &report.born[0];
                assert!(shared.map.neighbours(link.id, &a.regions.area).is_empty());
                assert!(
                    shared
                        .map
                        .neighbours(born.id, &born.game.regions.area)
                        .is_empty()
                );
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn a_region_whose_players_stand_just_past_the_merge_distance_does_not_split() {
        crate::game::region_teleport_tests::on_server_stack(|| {
            // The chunks round each player tick: the first player's in section 0, the second's (chunks 12 to 14) in
            // section 3, one section past the merge radius. Two regions if they had come from two places; one that
            // does not split if they walked apart from one. A player walking to and fro across the merge distance
            // would otherwise split and merge their region at every step.
            region_of_two_players(13, |a, spare, shared, spares| {
                assert_eq!(MERGE_RADIUS, 2);
                assert_eq!(a.lan.as_ref().unwrap().hub.config.view_distance, 2);
                spares.give(spare);
                let report = a.region_topology();
                assert!(report.born.is_empty(), "nothing splits off");
                assert_eq!(spares.wanted.load(Ordering::Relaxed), 0);
                assert_eq!(guest_conns(a), [12, 13]);
                assert_eq!(*shared.merges.lock().unwrap(), Default::default());
                // The second player walks on, far away: now it splits.
                a.lan
                    .as_mut()
                    .unwrap()
                    .hub
                    .update_guest(13, |g| g.position[0] += 1600.0)
                    .unwrap();
                let report = a.region_topology();
                assert_eq!(report.born.len(), 1);
                assert_eq!(report.born[0].conns, [13]);
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn a_cartographers_roll_survives_region_merges_and_a_save_while_away() {
        use horizon_core::random::RandomSource;
        const ID: &str = "minecraft:trade_set/cartographer/level_2";
        crate::game::region_teleport_tests::on_server_stack(|| {
            region_of_two_far_players(|home, spare, shared, spares| {
                // Generate the same two villagers without a split for comparison.
                let mut serial = spare_game(home);
                serial.level = home.level.clone();
                let roll = |game: &mut Game<'_>| {
                    game.open_merchant("cartographer", "plains", 2);
                    let merchant = game.station.take().unwrap().merchant.unwrap();
                    // Without terrain the explorer maps are discarded. Panes still roll.
                    assert!(
                        merchant
                            .session
                            .offers
                            .iter()
                            .any(|o| &*o.base_cost_a.stack.item == "minecraft:glass_pane")
                    );
                    merchant
                        .session
                        .offers
                        .into_iter()
                        .map(|o| o.base_cost_a.stack.item)
                        .collect::<Vec<_>>()
                };
                let expected = [roll(&mut serial), roll(&mut serial)];
                let root = tempfile::tempdir().unwrap();
                spares.give(spare);
                let mut actual = Vec::new();
                for _ in 0..2 {
                    let mut born = home.region_topology().born.into_iter().next().unwrap();
                    actual.push(roll(&mut born.game));
                    super::super::trading::write_random_sequences(
                        root.path(),
                        &mut home.rand_sequences,
                    )
                    .unwrap();
                    shared
                        .map
                        .reassign(born.id, home.regions.link.as_ref().unwrap().id);
                    home.absorb_region(&mut born.game);
                    spares.give(born.game);
                }
                let mut saved = super::super::trading::read_random_sequences(root.path());
                let seed = home.level.seed;
                let next = serial.rand_sequences.get(ID, seed).next_long();
                assert_eq!(actual, expected);
                assert_eq!(home.rand_sequences.get(ID, seed).next_long(), next);
                assert_eq!(saved.get(ID, seed).next_long(), next);
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn a_region_absorbed_by_another_hands_over_its_entities_players_chunks_and_sections() {
        crate::game::region_teleport_tests::on_server_stack(|| {
            region_of_two_far_players(|a, spare, shared, spares| {
                spares.give(spare);
                let mut born = a.region_topology().born.into_iter().next().unwrap();
                let link = a.regions.link.clone().unwrap();
                let whole = a.regions.area.len() + born.game.regions.area.len();
                // The region that split off is within the merge radius of the first again: the one asks the other,
                // and the server's thread merges at the tick boundary (`merge_regions`).
                shared.map.reassign(born.id, link.id);
                a.absorb_region(&mut born.game);
                assert_eq!(mob_ids(a), [101, 202]);
                assert_eq!(a.mobs.iter().find(|m| m.id == 202).unwrap().health, 3.0);
                assert_eq!(a.persist.uuids.get(&202), Some(&[1, 2, 3, 4]));
                assert_eq!(guest_conns(a), [12, 13]);
                let moved = a.lan.as_ref().unwrap().hub.guest(13).unwrap();
                assert_eq!((moved.health, moved.position[0]), (7.5, 4800.0));
                assert_eq!(a.world.chunks.len(), 18);
                assert_eq!(a.regions.area.len(), whole);
                // What was absorbed holds nothing any more.
                assert!(born.game.mobs.is_empty());
                assert!(born.game.world.chunks.is_empty());
                assert!(guest_conns(&born.game).is_empty());
                assert!(born.game.persist.uuids.is_empty());
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn a_player_teleported_onto_another_regions_ground_is_handed_to_that_region_by_a_task() {
        crate::game::region_teleport_tests::on_server_stack(|| {
            use super::super::region_tasks::Arrival;
            region_of_two_far_players(|a, spare, _shared, spares| {
                spares.give(spare);
                let born = a.region_topology().born.into_iter().next().unwrap();
                let mut b = born.game;
                assert!(
                    Arc::ptr_eq(&a.regions.tasks, &b.regions.tasks),
                    "one set of queues for the server"
                );
                let arrival = Arrival {
                    dim: a.dim,
                    position: [4800.5, 70.0, 5.5],
                    rotation: Some([90.0, 10.0]),
                    keep_motion: false,
                };
                // Load a custom icon before the handoff; the new owner must keep its
                // style when the player edits just the colour in their own turn.
                use horizon_client::lan::playerdata;
                use horizon_core::nbt::Tag;
                let level = horizon_client::save::Level {
                    dimension: a.dim.id().into(),
                    player_extra: Some(Tag::compound([(
                        "locator_bar_icon",
                        Tag::compound([("style", Tag::String("example:flag".into()))]),
                    )])),
                    ..Default::default()
                };
                a.lan
                    .as_mut()
                    .unwrap()
                    .hub
                    .update_guest(12, |g| {
                        playerdata::apply(g, &level, &Default::default());
                        g.permission = 4;
                    })
                    .unwrap();
                // The command that teleports player 12 queues a task for them; their region runs it at its tick.
                a.regions.tasks.entity(
                    12,
                    move |owner| owner.teleport_player_task(12, arrival),
                    None,
                    None,
                );
                assert_eq!(a.regions.tasks.entity_len(12), 1);
                b.run_region_tasks();
                assert_eq!(
                    a.regions.tasks.entity_len(12),
                    1,
                    "the region that does not hold them leaves it"
                );
                a.run_region_tasks();
                // They left A's game with what is kept for them and wait in the queue of the region that owns the
                // place; B takes them in at its own next tick.
                assert_eq!(guest_conns(a), Vec::<u32>::new());
                assert!(a.regions.conns_dirty);
                assert!(a.regions.tasks.has_transfers(born.id));
                // A task for the player queued meanwhile follows them: B runs it, not A.
                let ran = Arc::new(AtomicU32::new(0));
                let seen = Arc::clone(&ran);
                a.regions.tasks.entity(
                    12,
                    move |_| {
                        seen.fetch_add(1, Ordering::Relaxed);
                    },
                    None,
                    None,
                );
                a.run_region_tasks();
                assert_eq!(ran.load(Ordering::Relaxed), 0);
                b.run_region_tasks();
                assert_eq!(guest_conns(&b), [12, 13]);
                assert_eq!(
                    ran.load(Ordering::Relaxed),
                    1,
                    "their new region ran the task queued for them"
                );
                let g = b.lan.as_ref().unwrap().hub.guest(12).unwrap();
                assert_eq!(g.position, [4800.5, 70.0, 5.5]);
                assert_eq!((g.yaw, g.pitch), (90.0, 10.0));
                assert!(b.regions.conns_dirty);
                b.as_guest(12, |game| {
                    assert!(game.run_command("waypoint modify @s color red"));
                })
                .unwrap();
                let guest = b.command_guest(12).unwrap();
                let saved = playerdata::player_tag(guest);
                let icon = Game::waypoint_icon_from_saved(Some(&saved)).unwrap();
                assert_eq!(icon.style.to_string(), "example:flag");
                assert_eq!(icon.color, Some(0xFF5555));
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn a_region_asks_the_region_of_a_player_for_their_place_and_gets_it_a_tick_later() {
        crate::game::region_teleport_tests::on_server_stack(|| {
            use super::super::region_tasks::Answer;
            region_of_two_far_players(|a, spare, _shared, spares| {
                spares.give(spare);
                let born = a.region_topology().born.into_iter().next().unwrap();
                let mut b = born.game;
                assert!(matches!(a.place_of_remote(13), Answer::Asked));
                assert!(
                    matches!(a.place_of_remote(13), Answer::Asked),
                    "asked once, still waiting"
                );
                assert_eq!(a.regions.tasks.entity_len(13), 1);
                // The player's own region answers at the start of its tick.
                b.run_region_tasks();
                let Answer::Ready(place) = a.place_of_remote(13) else {
                    panic!("answered");
                };
                assert_eq!(place.name, "guest13");
                assert_eq!(place.position, [4800.0, 64.0, 5.0]);
                assert_eq!(place.dim, a.dim);
                // The answer is used up: a later question is a new one.
                assert!(matches!(a.place_of_remote(13), Answer::Asked));
            });
        });
    }
    #[test]
    #[ignore = "daily"]
    fn time_weather_and_gamerule_run_in_the_region_of_the_player_who_typed_them() {
        crate::game::region_teleport_tests::on_server_stack(|| {
            use horizon_protocol::packets::play::{ChatCommand, Serverbound};
            crate::game::native_guest_turn_tests::with_guests(|game| {
                let hub = &game.lan.as_ref().unwrap().hub;
                let typed = |line: &str| {
                    Serverbound::ChatCommand(ChatCommand {
                        command: line.to_owned(),
                    })
                };
                for line in [
                    "time set day",
                    "/time add 100",
                    "weather rain 600",
                    "gamerule keep_inventory true",
                    "time query daytime",
                ] {
                    assert!(
                        hub.region_handles(&typed(line)),
                        "{line} stays in its region"
                    );
                }
                // Every other typed command stays in its region too: one that names a block or an area is sent from
                // there to the game that owns it (game/administration/commands/region_scatter.rs).
                for line in [
                    "execute as @a run time set day",
                    "setblock 1 2 3 stone",
                    "fill 0 0 0 1 1 1 stone",
                ] {
                    assert!(
                        hub.region_handles(&typed(line)),
                        "{line} stays in its region"
                    );
                }
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn a_resident_region_refreshes_template_hits_and_misses_after_reload() {
        crate::game::region_teleport_tests::on_server_stack(|| {
            region_of_two_far_players(|region, mut home, _, _| {
                let root = tempfile::tempdir().unwrap();
                home.world_root = root.path().to_owned();
                home.reload_datapacks(false, &[]).unwrap();
                region.copy_world_settings_from(&home);
                let house = "minecraft:village/plains/houses/plains_small_house_7";
                assert!(region.template_entry(house).is_some());
                assert!(region.template_entry("example:probe").is_none());

                // Keep this same region out through both publications. A new
                // file on disk alone must not undo the cached miss.
                let pack = root.path().join("datapacks/templates");
                let dir = pack.join("data/example/structure");
                std::fs::create_dir_all(&dir).unwrap();
                std::fs::write(
                    pack.join("pack.mcmeta"),
                    r#"{"pack":{"description":"Templates"},
                        "filter":{"block":[{"path":"^structure/.*[.]nbt$"}]}}"#,
                )
                .unwrap();
                home.reload_datapacks(true, &[]).unwrap();
                assert!(region.template_entry(house).is_none());
                assert!(region.template_entry("example:probe").is_none());
                std::fs::copy(
                    home.options.resources.join(
                        "data/minecraft/structure/village/plains/houses/plains_small_house_7.nbt",
                    ),
                    dir.join("probe.nbt"),
                )
                .unwrap();
                assert!(region.template_entry("example:probe").is_none());
                home.reload_datapacks(true, &[]).unwrap();
                assert!(region.template_entry("example:probe").is_some());
                assert!(region.template_entry(house).is_none());
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn a_regions_time_weather_and_rules_are_the_global_ticks_and_its_changes_reach_every_region() {
        crate::game::region_teleport_tests::on_server_stack(|| {
            use super::super::global_tick::Change;
            region_of_two_far_players(|a, mut home, _shared, _spares| {
                home.regions.worker = false;
                home.regions.global = Arc::clone(&a.regions.global);
                home.regions.tasks = Arc::clone(&a.regions.tasks);
                home.dim = a.dim;
                // The global tick publishes the level: the region reads it at the start of its tick.
                home.world.day_time = 1000;
                home.world.game_time = 5000;
                home.publish_global();
                a.read_global();
                assert_eq!((a.world.day_time, a.world.game_time), (1000, 5000));
                // The region's /weather and /gamerule change its own copy at once and tell the global tick.
                let rain = Change::Weather {
                    clear: 0,
                    time: 600,
                    raining: true,
                    thundering: false,
                };
                rain.apply(a);
                a.global_change(rain);
                let rule = Change::Rule {
                    name: "minecraft:keep_inventory".to_owned(),
                    value: horizon_client::gamerules::Value::Bool(true),
                };
                rule.apply(a);
                a.global_change(rule);
                assert!(a.world.weather.raining);
                assert!(
                    !home.world.weather.raining,
                    "the level has not heard of it yet"
                );
                // The global tick takes the messages in, applies them and publishes: the change is acknowledged.
                home.tick_global();
                home.publish_global();
                assert!(home.world.weather.raining);
                assert_eq!(home.world.weather.rain_time, 600);
                assert!(
                    home.ui
                        .rules
                        .bool_at(horizon_client::gamerules::vanilla::KEEP_INVENTORY)
                );
                // The region read what it sent back, and has nothing left to apply again.
                a.read_global();
                assert!(a.regions.unacked.is_empty());
                assert!(a.world.weather.raining);
                // Another region that never sent anything reads the same level at its next tick.
                let view = home.regions.global.snapshot(home.dim).unwrap();
                assert!(view.weather.raining);
                assert!(
                    view.rules
                        .bool_at(horizon_client::gamerules::vanilla::KEEP_INVENTORY)
                );
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn a_level_wide_spawn_is_granted_to_one_region_and_run_there_once() {
        crate::game::region_teleport_tests::on_server_stack(|| {
            use super::super::global_tick::{Census, SpawnerKind};
            region_of_two_far_players(|a, mut home, _shared, _spares| {
                home.regions.worker = false;
                home.regions.global = Arc::clone(&a.regions.global);
                home.regions.tasks = Arc::clone(&a.regions.tasks);
                home.dim = a.dim;
                // The global tick knows the region (7) holds the only living players.
                home.regions.gstate.record(
                    home.dim,
                    7,
                    Census {
                        alive: 2,
                        ..Census::default()
                    },
                    0,
                );
                assert_eq!(
                    home.grant_spawn(SpawnerKind::Cat),
                    None,
                    "sent, not run here"
                );
                assert_eq!(a.regions.tasks.region_len(7), 1);
                assert_eq!(a.regions.global.open_grants(), 1);
                // The region claims it at the start of its next tick, and it is used up.
                a.run_region_tasks();
                assert_eq!(a.regions.global.open_grants(), 0);
                assert_eq!(a.regions.tasks.region_len(7), 0);
            });
        });
    }

    /// A raid's area keeps whole in one region: two players whose areas are apart are two regions, and one region
    /// when a raid's area lies between them and touches both. An area no player is near makes no region.
    #[test]
    fn a_raids_area_joins_the_regions_whose_areas_reach_it() {
        let players = [(4, 0), (32, 0)];
        let none: [(i32, i32); 0] = [];
        assert_eq!(Regions::new(none, &players, 3).count, 2);
        let raid = [((18, 0), super::super::region_level_data::RAID_ANCHOR)];
        let joined = Regions::with_anchors(none, &players, 3, &raid);
        assert_eq!(joined.count, 1);
        assert_eq!(
            joined.of_chunk((18, 0)),
            Some(0),
            "the raid's centre is the region's"
        );
        assert_eq!(joined.of_chunk((26, 0)), Some(0), "and its whole area");
        let far = [((400, 0), super::super::region_level_data::RAID_ANCHOR)];
        let apart = Regions::with_anchors(none, &players, 3, &far);
        assert_eq!(apart.count, 2);
        assert_eq!(apart.of_chunk((400, 0)), None);
    }

    /// A forced chunk at `(963, 1015)` (section `(240, 253)`) whose 3×3/5×5 ticking footprint crosses into
    /// section `(241, 254)` stays whole and unpaused when a player's view reaches `(241, 254)` without
    /// `(240, 253)`, merges two workers approaching from opposite sides, and stays on the root level when no
    /// player is near.
    #[test]
    fn forced_chunk_footprint_stays_unsplit_and_unpaused_across_section_boundaries() {
        let center = (963, 1015);
        let border_ticking = (964, 1016);
        assert_eq!(
            (center.0 >> SECTION_SHIFT, center.1 >> SECTION_SHIFT),
            (240, 253)
        );
        assert_eq!(
            (
                border_ticking.0 >> SECTION_SHIFT,
                border_ticking.1 >> SECTION_SHIFT
            ),
            (241, 254)
        );
        // Player at (975, 1027) with view = view_distance + 1 = 11 claims sections 241..=246 x 254..=259:
        // it reaches (241, 254) without reaching (240, 253). A second player at (0, 0) keeps two regions.
        let view = 11;
        let players = [(0, 0), (975, 1027)];
        let none: [(i32, i32); 0] = [];

        // Baseline without forced anchors: the footprint splits across the section boundary and (241, 254)
        // is paused as a border section.
        let unanchored = Regions::new(none, &players, view);
        let near_r = unanchored
            .of_chunk(border_ticking)
            .expect("player view claims (241, 254)");
        assert_eq!(
            unanchored.of_chunk(center),
            None,
            "without forced anchors the forced centre stays on the root level"
        );
        assert!(
            paused_border_sections(&unanchored.area_of(near_r)).contains(&(241, 254)),
            "without forced anchors (241, 254) is paused on the region border"
        );

        // Publish the forced chunk through `SetShared` (as `resident_turn` / initial split does for worker
        // regions whose own `streaming.forced` is still empty).
        let shared = SetShared::default();
        let server_forced: std::collections::HashSet<(i32, i32)> = [center].into_iter().collect();
        shared.set_forced(&server_forced);
        let mut anchors = Vec::new();
        shared.extend_forced_anchors(&std::collections::HashSet::new(), &mut anchors);
        assert_eq!(
            anchors,
            vec![(center, super::super::region_level_data::FORCED_ANCHOR)]
        );

        // With forced anchors, the player's region claims the entire 5x5 FULL footprint (including the
        // forced centre in (240, 253)) and its surrounding border sections, while the far player stays
        // in a separate region.
        let anchored = Regions::with_anchors(none, &players, view, &anchors);
        assert_eq!(anchored.count, 2);
        let owner = anchored
            .of_chunk(center)
            .expect("forced centre joins the approaching player's region");
        assert_ne!(owner, anchored.of_chunk((0, 0)).unwrap());
        for dx in -2..=2 {
            for dz in -2..=2 {
                assert_eq!(
                    anchored.of_chunk((center.0 + dx, center.1 + dz)),
                    Some(owner),
                    "5x5 FULL footprint chunk ({}, {}) must stay in the same region",
                    center.0 + dx,
                    center.1 + dz
                );
            }
        }

        // `pause_border_sections` must leave every section of the 3x3 block-ticking (and 1x1
        // entity-ticking) footprint unpaused so the forced ticket ticks all of it.
        let area = anchored.area_of(owner);
        let paused = paused_border_sections(&area);
        for sx in 240..=241 {
            for sz in 253..=254 {
                assert!(
                    !paused.contains(&(sx, sz)),
                    "forced ticking section ({sx}, {sz}) must not be paused"
                );
            }
        }
        let mut tickets = horizon_client::ticket_levels::ChunkTickets::default();
        tickets.set_paused(Some(horizon_client::ticket_levels::Paused {
            shift: SECTION_SHIFT,
            sections: paused,
        }));
        tickets.update(Some(horizon_client::ticket_levels::Sources {
            players: vec![(975, 1027)],
            forced: vec![center],
            view_distance: 10,
            simulation_distance: 4,
            ..Default::default()
        }));
        let levels = tickets.levels();
        assert!(
            levels.entity_ticking(center.0, center.1),
            "forced centre must stay entity-ticking"
        );
        for dx in -1..=1 {
            for dz in -1..=1 {
                assert!(
                    levels.block_ticking(center.0 + dx, center.1 + dz),
                    "forced 3x3 chunk ({}, {}) must stay block-ticking",
                    center.0 + dx,
                    center.1 + dz
                );
            }
        }

        // Two players approaching the forced chunk from opposite sides merge into one region instead of
        // splitting the forced footprint between two workers.
        let flanking = Regions::with_anchors(none, &[(950, 1002), (975, 1027)], view, &anchors);
        assert_eq!(flanking.count, 1);
        assert_eq!(flanking.of_chunk(center), flanking.of_chunk(border_ticking));

        // When no player is near the forced chunk, no worker region claims any part of its footprint.
        let far_only = Regions::with_anchors(none, &[(0, 0), (400, 0)], view, &anchors);
        assert_eq!(far_only.count, 2);
        for dx in -2..=2 {
            for dz in -2..=2 {
                assert_eq!(far_only.of_chunk((center.0 + dx, center.1 + dz)), None);
            }
        }

        // Dropping the forced area after the player walks away flags immediate release so the forced
        // sections do not linger paused as `Kind::Ring` waiting for `SHRINK_SLACK`.
        let walked_away = Regions::with_anchors(none, &[(1200, 1200)], view, &anchors).area_of(0);
        assert!(forced_footprint_dropped(
            &shared,
            &std::collections::HashSet::new(),
            &area,
            &walked_away
        ));
        assert!(!forced_footprint_dropped(
            &shared,
            &std::collections::HashSet::new(),
            &area,
            &area
        ));
    }

    /// What vanilla looks up near a ticking chunk within one section (64 blocks: a villager's job site and
    /// meeting point, a bed, `isVillage`, a golem's or a cat's village check) is in the chunk's own region: every
    /// section next to a ticking one belongs to its region, however the ticking chunks lie.
    #[test]
    fn searches_stay_in_the_region() {
        let mut seed = 0x2545_F491_4F6C_DD1Du64;
        let mut next = move || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed % 400) as i32 - 200
        };
        for _ in 0..50 {
            let ticking: Vec<(i32, i32)> = (0..40).map(|_| (next(), next())).collect();
            let cut = Regions::new(ticking.iter().copied(), &[], 2);
            for &(x, z) in &ticking {
                let own = cut.of_chunk((x, z)).expect("a ticking chunk has a region");
                for dx in -16..=16 {
                    for dz in -16..=16 {
                        let (sx, sz) = ((x >> SECTION_SHIFT), (z >> SECTION_SHIFT));
                        let (nx, nz) = ((x + dx) >> SECTION_SHIFT, (z + dz) >> SECTION_SHIFT);
                        if (nx - sx).abs() > 1 || (nz - sz).abs() > 1 {
                            continue;
                        }
                        assert_eq!(cut.of_chunk((x + dx, z + dz)), Some(own));
                    }
                }
            }
        }
    }

    fn place_test_bed(game: &mut Game<'_>, head: [i32; 3]) -> [i32; 3] {
        let registry = &game.pack.assets.registry;
        let stone = registry.default_state("minecraft:stone").unwrap();
        for dx in -1..=1 {
            for dz in -1..=2 {
                game.world
                    .set(head[0] + dx, head[1] - 1, head[2] + dz, stone)
                    .unwrap();
            }
        }
        let make = |part: &str| {
            let mut state = registry
                .state(registry.default_state("minecraft:red_bed").unwrap())
                .unwrap()
                .clone();
            state.properties.insert("facing".into(), "north".into());
            state.properties.insert("part".into(), part.into());
            state.properties.insert("occupied".into(), "false".into());
            registry.id(&state).unwrap()
        };
        let foot = [head[0], head[1], head[2] + 1];
        game.world
            .set(foot[0], foot[1], foot[2], make("foot"))
            .unwrap();
        game.world
            .set(head[0], head[1], head[2], make("head"))
            .unwrap();
        foot
    }

    fn bed_occupied<'a>(game: &'a Game<'_>, pos: [i32; 3]) -> Option<&'a str> {
        game.pack
            .assets
            .registry
            .state(game.world.block(pos[0], pos[1], pos[2]))
            .and_then(|s| s.properties.get("occupied"))
            .map(String::as_str)
    }

    #[test]
    #[ignore = "daily"]
    fn a_worker_region_frees_beds_after_leave_and_morning_wake() {
        crate::game::region_teleport_tests::on_server_stack(|| {
            use horizon_protocol::packets::play::{PlayerCommand, Serverbound, UseItemOn};
            region_of_two_far_players(|a, _spare, _shared, _spares| {
                let head = [5, 64, 5];
                let foot = place_test_bed(a, head);
                a.world.day_time = 18000;
                a.lan
                    .as_mut()
                    .unwrap()
                    .hub
                    .update_guest(12, |g| {
                        g.position = [5.5, 64.0, 6.5];
                        g.previous_position = [5.5, 64.0, 6.5];
                    })
                    .unwrap();

                let use_bed = |game: &mut Game<'_>, sequence: i32| {
                    // Simulate the client accepting any wake-up teleport before right-clicking again.
                    game.lan
                        .as_mut()
                        .unwrap()
                        .hub
                        .update_guest(12, |g| g.awaiting_teleport = None)
                        .unwrap();
                    game.lan_guest_packet(
                        12,
                        Serverbound::UseItemOn(UseItemOn {
                            hand: 0,
                            pos: head,
                            face: 1,
                            cursor: [0.5, 0.5625, 0.5],
                            inside: false,
                            world_border: false,
                            sequence,
                        }),
                    );
                };

                // First sleep succeeds and marks head and foot occupied.
                use_bed(a, 1);
                assert_eq!(a.command_guest(12).unwrap().bed, Some(head));
                assert_eq!(bed_occupied(a, head), Some("true"));
                assert_eq!(bed_occupied(a, foot), Some("true"));
                assert!(a.player_beds.contains(&(Dim::Overworld, head)));

                // Leave Bed packet followed by a region tick clears occupied=false.
                let id = a.command_guest(12).unwrap().entity_id;
                a.lan_guest_packet(
                    12,
                    Serverbound::PlayerCommand(PlayerCommand {
                        id,
                        action: 0,
                        data: 0,
                    }),
                );
                a.tick_region_phases().unwrap();
                assert_eq!(a.command_guest(12).unwrap().bed, None);
                assert_eq!(bed_occupied(a, head), Some("false"));
                assert_eq!(bed_occupied(a, foot), Some("false"));
                assert!(a.player_beds.is_empty());

                // Second sleep attempt succeeds because occupied was cleared.
                use_bed(a, 2);
                assert_eq!(a.command_guest(12).unwrap().bed, Some(head));
                assert_eq!(bed_occupied(a, head), Some("true"));

                // Morning wake via wake_request also clears occupied=false in the same tick.
                let dim_id = a.dim.id();
                a.lan.as_mut().unwrap().hub.request_wake(dim_id);
                a.tick_region_phases().unwrap();
                assert_eq!(a.command_guest(12).unwrap().bed, None);
                assert_eq!(bed_occupied(a, head), Some("false"));
                assert_eq!(bed_occupied(a, foot), Some("false"));
                assert!(a.player_beds.is_empty());

                // A third sleep attempt succeeds as well.
                use_bed(a, 3);
                assert_eq!(a.command_guest(12).unwrap().bed, Some(head));
                assert_eq!(bed_occupied(a, head), Some("true"));
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn a_disconnected_last_sleeper_and_stop_region_free_occupied_beds_before_saving() {
        crate::game::region_teleport_tests::on_server_stack(|| {
            region_of_two_far_players(|a, spare, _shared, spares| {
                spares.give(spare);
                let mut born = a.region_topology().born.into_iter().next().unwrap();
                let b = &mut born.game;
                b.regions.worker = true;
                b.save = Arc::clone(&a.save);

                // Part 1: last sleeper disconnects; region tick frees the bed before chunks unload,
                // and a region with a pending player_bed is not considered spent until freed.
                let head_a = [5, 64, 5];
                let foot_a = place_test_bed(a, head_a);
                a.lan
                    .as_mut()
                    .unwrap()
                    .hub
                    .update_guest(12, |g| {
                        g.bed = Some(head_a);
                        g.sleeping = true;
                    })
                    .unwrap();
                a.occupy_bed(head_a);
                assert_eq!(bed_occupied(a, head_a), Some("true"));
                assert_eq!(bed_occupied(a, foot_a), Some("true"));

                // Remove the last guest (disconnect) and tick the region once.
                a.lan.as_mut().unwrap().hub.guests.clear();
                a.tick_region_phases().unwrap();
                assert_eq!(bed_occupied(a, head_a), Some("false"));
                assert_eq!(bed_occupied(a, foot_a), Some("false"));
                assert!(a.player_beds.is_empty());

                // Even with no players, chunks, or entities left, a region still tracking a bed
                // for its level is not spent until a tick frees it.
                a.world.chunks.clear();
                a.mobs.clear();
                a.player_beds.push((a.dim, head_a));
                assert!(
                    !region_is_spent(a),
                    "region with pending player_beds must not end as spent"
                );
                a.tick_region_phases().unwrap();
                assert!(a.player_beds.is_empty());
                assert!(region_is_spent(a));

                // Part 2: stop_region frees occupied beds before writing chunks to disk.
                let head_b = [4805, 64, 5];
                let foot_b = place_test_bed(b, head_b);
                b.lan
                    .as_mut()
                    .unwrap()
                    .hub
                    .update_guest(13, |g| {
                        g.bed = Some(head_b);
                        g.sleeping = true;
                    })
                    .unwrap();
                b.occupy_bed(head_b);
                assert_eq!(bed_occupied(b, head_b), Some("true"));
                assert_eq!(bed_occupied(b, foot_b), Some("true"));

                b.stop_region().unwrap();
                assert!(b.player_beds.is_empty());
                assert_eq!(bed_occupied(b, head_b), Some("false"));
                assert_eq!(bed_occupied(b, foot_b), Some("false"));

                let saved = b
                    .save
                    .load(300, 0, &b.pack.assets.registry, b.res.biomes())
                    .expect("stop_region saved chunk (300, 0)");
                let saved_occupied = |local_x: i32, y: i32, local_z: i32| {
                    b.pack
                        .assets
                        .registry
                        .state(saved.block(local_x, y, local_z))
                        .and_then(|s| s.properties.get("occupied"))
                        .map(String::as_str)
                };
                assert_eq!(
                    saved_occupied(5, 64, 5),
                    Some("false"),
                    "saved bed head must have occupied=false on disk"
                );
                assert_eq!(
                    saved_occupied(5, 64, 6),
                    Some("false"),
                    "saved bed foot must have occupied=false on disk"
                );
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn region_split_merge_and_take_back_preserve_player_beds_with_their_chunk() {
        crate::game::region_teleport_tests::on_server_stack(|| {
            region_of_two_far_players(|a, mut spare, shared, spares| {
                // Spares::give clears stale player_beds so a recycled shell cannot inherit them.
                spare.player_beds.push((Dim::Overworld, [99, 64, 99]));
                spares.give(spare);

                let head_near = [5, 64, 5];
                let head_far = [4805, 64, 5];
                place_test_bed(a, head_near);
                place_test_bed(a, head_far);
                a.occupy_bed(head_near);
                a.occupy_bed(head_far);

                // Split (`carve_into` -> `lend_region`): each bed stays with the region owning its chunk.
                let mut born = a.region_topology().born.into_iter().next().unwrap();
                assert_eq!(a.player_beds, vec![(Dim::Overworld, head_near)]);
                assert_eq!(born.game.player_beds, vec![(Dim::Overworld, head_far)]);

                // Merge (`absorb_region`): absorbed region's beds merge back without duplicates.
                let link = a.regions.link.clone().unwrap();
                shared.map.reassign(born.id, link.id);
                a.absorb_region(&mut born.game);
                assert!(born.game.player_beds.is_empty());
                assert_eq!(
                    a.player_beds,
                    vec![(Dim::Overworld, head_near), (Dim::Overworld, head_far)]
                );

                // Take-back (`take_region_back`): server game receives all beds without duplicates.
                let mut home = spare_game(a);
                home.dim = a.dim;
                home.player_beds.push((Dim::Overworld, head_near));
                let chunks = chunks_of(a);
                home.take_region_back(a, &chunks);
                assert!(a.player_beds.is_empty());
                assert_eq!(
                    home.player_beds,
                    vec![(Dim::Overworld, head_near), (Dim::Overworld, head_far)]
                );
            });
        });
    }

    /// The watchdog lets a region go while it runs the first of three tasks, of its own or of a cow it holds: the game
    /// that goes on in its place runs the other two, once and in order. The first is not run again.
    #[test]
    #[ignore = "daily"]
    fn tasks_after_the_one_a_region_hung_in_are_run_by_the_game_that_takes_its_place() {
        crate::game::region_teleport_tests::on_server_stack(|| {
            region_of_two_far_players(|a, _spare, _shared, _spares| {
                let id = a.regions.link.as_ref().unwrap().id;
                let mut server = spare_game(a);
                server.dim = Dim::Overworld;
                server.regions.tasks = Arc::clone(&a.regions.tasks);
                server.regions.global = Arc::clone(&a.regions.global);
                server.lan = a.lan.as_ref().map(|h| h.region_shell());
                // The cow is in both: the server's game has read it again from the disk.
                let cow = a.res.mob_types().get("minecraft:cow").unwrap().clone();
                for game in [&mut *a, &mut *server] {
                    let at = horizon_core::geometry::Vec3::new(4.5, 64.0, 4.5);
                    game.mobs
                        .push(crate::game::Mob::new(77_003, cow.clone(), at, 0.0));
                    game.persist.uuids.insert(77_003, [0, 0, 0, 0xC03]);
                }
                let tasks = Arc::clone(&a.regions.tasks);
                for of_the_cow in [false, true] {
                    let mark = Arc::new(std::sync::atomic::AtomicBool::new(false));
                    a.regions.abandoned = Some(Arc::clone(&mark));
                    let ran = Arc::new(std::sync::Mutex::new(Vec::new()));
                    for n in 1..=3 {
                        let (ran, mark, queues) =
                            (Arc::clone(&ran), Arc::clone(&mark), Arc::clone(&tasks));
                        let run = move |w: &mut Game<'_>| {
                            ran.lock().unwrap().push((w.regions.abandoned.is_some(), n));
                            if n == 1 {
                                mark.store(true, std::sync::atomic::Ordering::Release);
                                queues.merge_region(id, crate::game::region_tasks::SERVER);
                            }
                        };
                        if of_the_cow {
                            tasks.entity(0xC03, run, None, None);
                        } else {
                            tasks.region(id, run, None);
                        }
                    }
                    a.run_region_tasks();
                    assert_eq!(*ran.lock().unwrap(), [(true, 1)], "the region that hung");
                    server.run_region_tasks();
                    a.run_region_tasks();
                    server.run_region_tasks();
                    let all = [(true, 1), (false, 2), (false, 3)];
                    assert_eq!(*ran.lock().unwrap(), all, "of the cow: {of_the_cow}");
                }
            });
        });
    }

    /// The watchdog has marked a region but not moved its queues on yet, and the region wakes up: a player and a cow on
    /// their way to it are left to the server's game, which has both once the queues are its own.
    #[test]
    #[ignore = "daily"]
    fn a_region_that_wakes_before_its_queues_are_moved_on_takes_in_nobody() {
        crate::game::region_teleport_tests::on_server_stack(|| {
            region_of_two_far_players(|a, _spare, _shared, _spares| {
                let id = a.regions.link.as_ref().unwrap().id;
                let mut server = spare_game(a);
                server.dim = Dim::Overworld;
                server.regions.tasks = Arc::clone(&a.regions.tasks);
                server.regions.global = Arc::clone(&a.regions.global);
                server.lan = a.lan.as_ref().map(|h| h.region_shell());
                let kit = (a.lan.as_mut().unwrap())
                    .take_player_kit(12, Dim::Overworld)
                    .expect("guest 12 kit");
                let player = kit.guest.uuid;
                let arrival = crate::game::region_tasks::Arrival {
                    dim: Dim::Overworld,
                    position: [4.5, 64.0, 4.5],
                    rotation: None,
                    keep_motion: false,
                };
                let cow = a.res.mob_types().get("minecraft:cow").unwrap().clone();
                let mut parcel = crate::game::region_entities::Parcel::default();
                parcel.mobs.push(crate::game::Mob::new(
                    77_002,
                    cow,
                    horizon_core::geometry::Vec3::new(4.5, 64.0, 4.5),
                    0.0,
                ));
                let tasks = Arc::clone(&a.regions.tasks);
                tasks.transfer_player(id, kit, arrival, None);
                tasks.parcel(id, parcel, None);
                let holds = |g: &Game<'_>| {
                    let hub = &g.lan.as_ref().unwrap().hub;
                    (
                        hub.guests.iter().any(|p| p.uuid == player),
                        g.mobs.iter().any(|m| m.id == 77_002),
                    )
                };

                a.regions.abandoned = Some(Arc::new(std::sync::atomic::AtomicBool::new(true)));
                a.run_region_tasks();
                assert_eq!(holds(a), (false, false), "the region that woke up");
                tasks.merge_region(id, crate::game::region_tasks::SERVER);
                server.run_region_tasks();
                assert_eq!(
                    holds(&server),
                    (true, true),
                    "the game that goes on with it"
                );
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn stop_regions_adopts_born_drains_transfers_and_takes_returned_raids() {
        crate::game::region_teleport_tests::on_server_stack(|| {
            region_of_two_far_players(|a, mut spare, shared, _spares| {
                // Prepare a server game with a resident set containing region `a` (id 1) and a
                // child region born during `a`'s final tick in `slot.born`.
                let mut server = spare_game(a);
                server.dim = Dim::Overworld;
                server.regions.tasks = Arc::clone(&a.regions.tasks);
                server.regions.global = Arc::clone(&a.regions.global);
                server.lan = a.lan.as_ref().map(|h| h.region_shell());
                let born_chunk = (300, 0);
                spare.dim = Dim::Overworld;
                spare.world.chunks.insert(
                    born_chunk,
                    Arc::new(horizon_client::chunk::Chunk::empty(
                        born_chunk.0,
                        born_chunk.1,
                    )),
                );
                spare.world.modified.insert(born_chunk);
                spare.save = a.save.clone();
                spare.world_root = a.world_root.clone();

                // Take a live player kit out of `a` and queue it as an in-flight direct transfer
                // to region 2 (which will never tick again because shutdown starts now).
                let kit = a
                    .lan
                    .as_mut()
                    .unwrap()
                    .take_player_kit(12, Dim::Overworld)
                    .expect("guest 12 kit");
                let transfer_uuid = kit.guest.uuid;
                server.regions.tasks.transfer_player(
                    2,
                    kit,
                    crate::game::region_tasks::Arrival {
                        dim: Dim::Overworld,
                        position: [4805.0, 64.0, 5.0],
                        rotation: None,
                        keep_motion: false,
                    },
                    None,
                );

                // Simulate a raid handed back to `global.data.home` on the final worker tick.
                let mut returned = horizon_client::raid::Raids::default();
                // Use the normal insertion path so the raid participates in save order.
                returned.next_id = 5;
                returned.create_or_extend([16, 64, 16], 2, None, 100);
                server.push_returned_raids_for_test(Dim::Overworld, returned);

                // Put `a` into a ResidentSet with `spare` queued in `slot.born`.
                let mut a_game = spare_game(a);
                a_game.dim = Dim::Overworld;
                a_game.save = a.save.clone();
                a_game.world_root = a.world_root.clone();
                let mut slot = Slot::new(a_game, 1);
                slot.born.push(Born {
                    id: 2,
                    game: spare,
                    conns: Vec::new(),
                });
                let set = ResidentSet {
                    games: vec![slot],
                    lent: Default::default(),
                    shared,
                };
                server.regions.resident.insert(Dim::Overworld, set);

                server.stop_regions();

                // 1. Final-tick born child region was adopted, stopped, and saved.
                let set = server.regions.resident.get(&Dim::Overworld).unwrap();
                assert_eq!(set.games.len(), 2, "born child region must be adopted");
                assert!(
                    set.games.iter().all(|s| s.stopped),
                    "both parent and born child must be stopped"
                );
                assert!(
                    a.save
                        .load(
                            born_chunk.0,
                            born_chunk.1,
                            &a.pack.assets.registry,
                            a.res.biomes()
                        )
                        .is_some(),
                    "born child region's modified chunk must be saved on stop_regions"
                );

                // 2. In-flight player transfer kit was drained back into the server game.
                let server_guests = &server.lan.as_ref().unwrap().hub.guests;
                assert!(
                    server_guests.iter().any(|g| g.uuid == transfer_uuid),
                    "in-flight player kit must be restored to server game on stop_regions"
                );

                // 3. Raid returned to `global.data.home` on final tick was taken in for saving.
                assert!(
                    server.raiding.raids.map.contains_key(&6),
                    "final-tick returned raid must be absorbed into server raids on stop_regions"
                );
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn a_farm_bot_activates_spawners_only_on_the_region_that_owns_its_chunk() {
        crate::game::region_teleport_tests::on_server_stack(|| {
            region_of_two_far_players(|worker, mut home, _, _| {
                home.regions.worker = false;
                home.regions.global = Arc::clone(&worker.regions.global);
                home.regions.tasks = Arc::clone(&worker.regions.tasks);
                home.dim = worker.dim;
                let mut root = worker.lan.as_ref().unwrap().region_shell();
                let pos = Vec3::new(0.5, 64.0, 12.5);
                let motion = horizon_client::motion::PlayerMotion::new(worker.motion, pos).unwrap();
                let mut bot = horizon_client::lan::guest::Guest::connectionless(
                    900,
                    900,
                    "farm".into(),
                    900,
                    pos.components(),
                    motion,
                );
                bot.dimension = worker.dim.id().into();
                bot.fake_presence.spawners = true;
                bot.fake_presence.natural_spawning = true;
                root.hub.guests.push(bot);
                home.lan = Some(root);
                let near = |game: &Game<'_>, x| game.alive_player_near(x, 64.0, 12.5, 1.0);
                assert!(!near(worker, 0.5));
                // The region keeps ticking without ever handing its game back to the server.
                home.publish_global();
                worker.read_global();
                assert!(near(worker, 0.5));
                assert!(worker.spawning_players().iter().any(|p| p.uuid == 900));
                assert!(worker.level_players().iter().all(|p| p.uuid != 900));
                let guests = &mut home.lan.as_mut().unwrap().hub.guests;
                guests.update(0, |g| g.position[0] = 2048.5);
                home.publish_global();
                worker.read_global();
                assert!(!near(worker, 0.5));
                assert!(!near(worker, 2048.5));
                assert!(worker.spawning_players().iter().all(|p| p.uuid != 900));
                let guests = &mut home.lan.as_mut().unwrap().hub.guests;
                guests.update(0, |g| g.position[0] = 0.5);
                home.publish_global();
                worker.read_global();
                assert!(near(worker, 0.5));
                home.lan.as_mut().unwrap().hub.guests.remove(0);
                home.publish_global();
                worker.read_global();
                assert!(!near(worker, 0.5));
            });
        });
    }

    /// Sets up a single worker region over a 3x3 lit chunk grid around `(0, 0)` with guests resident,
    /// pausing chunk streaming so synthetic test chunks stay loaded while `tick_region_phases()` runs.
    pub(in crate::game) fn with_worker_region(
        dim: Dim,
        test: impl FnOnce(&mut Game<'_>, Arc<Spares>) + Send + 'static,
    ) {
        with_worker_region_view(dim, 2, test);
    }

    /// [`with_worker_region`] with a view distance in chunks around the player's chunk.
    pub(super) fn with_worker_region_view(
        dim: Dim,
        view: i32,
        test: impl FnOnce(&mut Game<'_>, Arc<Spares>) + Send + 'static,
    ) {
        crate::game::region_teleport_tests::on_server_stack(move || {
            on_worker_region_view(dim, view, test)
        });
    }

    /// [`with_worker_region`] on the thread it is called on, for a test that installs mods there first.
    pub(super) fn on_worker_region(dim: Dim, test: impl FnOnce(&mut Game<'_>, Arc<Spares>)) {
        on_worker_region_view(dim, 2, test);
    }

    pub(super) fn on_worker_region_view(
        dim: Dim,
        view: i32,
        test: impl FnOnce(&mut Game<'_>, Arc<Spares>),
    ) {
        crate::game::native_guest_turn_tests::with_guests(|game| {
            if game.dim != dim {
                game.dim = dim;
                let journal = game.resident_entities.table.borrow().producer();
                game.bind_resident_owners(&journal, dim.key(), true);
            }
            if let Some(host) = game.lan.as_mut() {
                let dim_id = dim.id();
                let conns: Vec<u32> = host.hub.guests.iter().map(|g| g.conn).collect();
                for conn in conns {
                    host.hub
                        .update_guest(conn, |g| {
                            g.dimension = dim_id.into();
                            g.position = [8.5, 64.0, 8.5];
                            g.loaded = true;
                        })
                        .unwrap();
                }
                host.hub.config.dimension = dim_id.to_owned();
            }
            game.world.chunks.clear();
            for dx in -1..=1 {
                for dz in -1..=1 {
                    let mut chunk = horizon_client::chunk::Chunk::empty(dx, dz);
                    chunk.lit = true;
                    game.world.chunks.insert((dx, dz), Arc::new(chunk));
                }
            }
            game.streaming.paused = true;
            let cut = Regions::new([(0, 0)], &[(0, 0)], view);
            let shared = Arc::new(SetShared::default());
            let spares = Arc::<Spares>::default();
            let area = cut.area_of(0);
            for (&section, &kind) in &area {
                assert_eq!(shared.map.claim(7, section, kind), Claim::Held);
            }
            game.regions.area = area;
            game.regions.worker = true;
            game.regions.link = Some(RegionLink {
                shared: Arc::clone(&shared),
                id: 7,
                spares: Arc::clone(&spares),
                ids: Arc::new(AtomicU64::new(7)),
                pool: Arc::new(AtomicU32::new(1_000_000)),
            });
            game.bind_lan_residents();
            test(game, spares);
        });
    }

    #[test]
    #[ignore = "daily"]
    fn custom_entity_data_moves_with_lent_parceled_and_returned_actors() {
        use horizon_core::nbt::{Limits, NamedTag, Tag};
        fn check(game: &mut Game<'_>, chunk: (i32, i32)) {
            let trees = game.entity_trees_standing_in(&[chunk].into_iter().collect());
            let record = NamedTag {
                name: "".into(),
                tag: Tag::compound([(
                    "Entities",
                    Tag::List(trees.into_iter().flat_map(|(_, tags)| tags).collect()),
                )]),
            };
            let mut raw = Vec::new();
            horizon_client::entity_nbt::write_entity_chunk_with_data(
                &record,
                &game.persist.custom_snapshot(),
                Limits::default(),
                &mut raw,
            )
            .unwrap();
            // The equal-bucket pair saved in its original insertion order.
            let expected = b"\x0a\0\x04data\x03\0\x01q\0\0\0\x05\x03\0\x01a\0\0\0\x04\0";
            assert!(raw.windows(expected.len()).any(|bytes| bytes == expected));
        }

        crate::game::region_teleport_tests::on_server_stack(|| {
            region_of_two_far_players(|a, spare, _shared, spares| {
                spares.give(spare);
                a.summon_with_nbt(
                    "minecraft:armor_stand",
                    [4805.5, 65.0, 4.5],
                    "{UUID:[I;352,0,0,1],NoGravity:1b,data:{q:3,a:4,q:5}}",
                )
                .unwrap();
                check(a, (300, 0));
                let mut b = a.region_topology().born.into_iter().next().unwrap().game;
                check(&mut b, (300, 0));

                b.armor_stands[0].position.x = 4.5;
                b.hand_off_strays(None);
                a.run_region_tasks();
                check(a, (0, 0));
                a.armor_stands[0].position.x = 4805.5;
                a.hand_off_strays(None);
                b.run_region_tasks();
                check(&mut b, (300, 0));

                let chunks = chunks_of(&b);
                a.take_region_back(&mut b, &chunks);
                check(a, (300, 0));
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn persist_unknown_unsaved_and_spent_entity_families() {
        crate::game::region_teleport_tests::on_server_stack(|| {
            region_of_two_far_players(|a, mut spare, _shared, spares| {
                // Seed `persist.unknown`, `persist.unsaved`, `persist.no_physics`,
                // `persist.forced_meta`, `persist.restored`, and `persist.anon` on `a`.
                let chunk_far = (300, 0);
                let unknown_tag = horizon_core::nbt::Tag::compound([(
                    "id",
                    horizon_core::nbt::Tag::String("minecraft:custom_unsimulated".into()),
                )]);
                a.persist
                    .unknown
                    .entry(chunk_far)
                    .or_default()
                    .push(unknown_tag.clone());
                let mob_id = 77_001;
                let cow = a.res.mob_types().get("minecraft:cow").unwrap().clone();
                a.mobs.push(crate::game::Mob::new(
                    mob_id,
                    cow,
                    horizon_core::geometry::Vec3::new(4805.0, 64.0, 5.0),
                    0.0,
                ));
                a.persist.unsaved.insert(mob_id);
                a.persist.no_physics.insert(mob_id, true);
                a.persist.forced_meta.insert(mob_id, [1, 2, 3, 4]);
                let restored_uuid = [11, 22, 33, 44];
                a.persist.restored.insert(restored_uuid);
                let anon_pos = horizon_core::geometry::Vec3::new(4805.0, 64.0, 5.0);
                let anon_key = (
                    "minecraft:end_crystal".to_owned(),
                    [
                        anon_pos.x.to_bits(),
                        anon_pos.y.to_bits(),
                        anon_pos.z.to_bits(),
                    ],
                );
                a.persist
                    .anon
                    .insert(anon_key.clone(), (anon_pos, unknown_tag.clone()));

                // Spares::give must clear stale persist entries.
                spare
                    .persist
                    .unknown
                    .insert((99, 99), vec![unknown_tag.clone()]);
                spare.persist.unsaved.insert(999);
                spare.end.pending_gateways.push([1, 2, 3]);
                spares.give(spare);
                let recycled = spares.take().unwrap();
                assert!(recycled.persist.unknown.is_empty());
                assert!(recycled.persist.unsaved.is_empty());
                assert!(recycled.end.pending_gateways.is_empty());
                spares.give(recycled);

                // Split (`carve_into` -> `lend_region`): far chunk's unknown/anon and mob's
                // persist flags move into the born child region.
                let mut born = a.region_topology().born.into_iter().next().unwrap();
                assert!(!a.persist.unknown.contains_key(&chunk_far));
                assert_eq!(
                    born.game.persist.unknown.get(&chunk_far).map(Vec::len),
                    Some(1)
                );
                assert!(born.game.persist.unsaved.contains(&mob_id));
                assert_eq!(born.game.persist.no_physics.get(&mob_id), Some(&true));
                assert_eq!(
                    born.game.persist.forced_meta.get(&mob_id),
                    Some(&[1, 2, 3, 4])
                );
                assert!(born.game.persist.restored.contains(&restored_uuid));
                assert!(born.game.persist.anon.contains_key(&anon_key));

                // Take-back (`take_region_back`): everything returns without data loss.
                let mut home = spare_game(a);
                home.dim = a.dim;
                let chunks = chunks_of(&born.game);
                home.take_region_back(&mut born.game, &chunks);
                assert_eq!(home.persist.unknown.get(&chunk_far).map(Vec::len), Some(1));
                assert!(home.persist.unsaved.contains(&mob_id));
                assert_eq!(home.persist.no_physics.get(&mob_id), Some(&true));
                assert_eq!(home.persist.forced_meta.get(&mob_id), Some(&[1, 2, 3, 4]));
                assert!(home.persist.restored.contains(&restored_uuid));
                assert!(home.persist.anon.contains_key(&anon_key));

                // `region_is_spent` stays false while any previously uncounted entity family is non-empty.
                let mut g = spare_game(a);
                g.dim = Dim::Overworld;
                g.lan = None;
                g.world.chunks.clear();
                assert!(region_is_spent(&g), "empty region starts spent");
                assert_eq!(g.entity_count(), 0, "empty region has 0 entities");

                g.crystals.push(crate::game::dragon::Crystal::new(
                    1,
                    horizon_core::geometry::Vec3::new(0.5, 64.0, 0.5),
                    true,
                    0,
                ));
                assert!(!region_is_spent(&g), "crystals prevent spent");
                assert_eq!(g.entity_count(), 1, "crystals counted in entity_count");
                g.crystals.clear();

                g.others.push(crate::game::commands::OtherEntity {
                    attachment_lifetime: Default::default(),
                    join: Default::default(),
                    id: 2,
                    kind: "minecraft:marker".into(),
                    position: horizon_core::geometry::Vec3::new(0.5, 64.0, 0.5),
                    yaw: 0.0,
                    pitch: 0.0,
                    item_transformation: None,
                    interaction: None,
                    knot_check: None,
                    eye: None,
                });
                assert!(!region_is_spent(&g), "others prevent spent");
                assert_eq!(g.entity_count(), 1, "others counted in entity_count");
                g.others.clear();

                g.dragon.replace(crate::game::dragon::Dragon::new(
                    horizon_core::geometry::Vec3::ZERO,
                    0.0,
                    3,
                ));
                assert!(!region_is_spent(&g), "dragon prevents spent");
                assert_eq!(g.entity_count(), 1, "dragon counted in entity_count");
                let _ = g.dragon.extract();

                g.resident_entities.knots.push(crate::game::leads::Knot {
                    attachment_lifetime: Default::default(),
                    id: 4,
                    join: Default::default(),
                    fence: [0, 70, 0],
                    base: Default::default(),
                });
                assert!(!region_is_spent(&g), "knots prevent spent");
                assert_eq!(g.entity_count(), 1, "knots counted in entity_count");
                g.resident_entities.knots.clear();

                g.world.loaded_entities.push(((0, 0), Vec::new()));
                assert!(!region_is_spent(&g), "world.loaded_entities prevent spent");
                g.world.loaded_entities.clear();

                g.persist.unknown.insert((0, 0), vec![unknown_tag]);
                assert!(!region_is_spent(&g), "persist.unknown prevents spent");
                g.persist.unknown.clear();

                assert!(
                    region_is_spent(&g),
                    "region is spent once all families are empty"
                );
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn worker_region_packs_out_of_simulation_range_terrain() {
        with_worker_region_view(Dim::Overworld, 4, |game, _| {
            game.settings.simulation_distance = 2;
            let stone = game
                .pack
                .assets
                .registry
                .default_state("minecraft:stone")
                .unwrap();
            let mut far = horizon_client::chunk::Chunk::empty(8, 0);
            far.lit = true;
            game.world.chunks.insert((8, 0), Arc::new(far));
            game.world.set(128, 64, 0, stone).unwrap();
            let packed = |game: &Game<'_>| {
                game.world
                    .chunks
                    .get(&(8, 0))
                    .is_some_and(|chunk| chunk.sections.iter().any(|s| s.blocks.is_compressed()))
            };
            assert!(!packed(game), "precondition: the far chunk starts unpacked");
            game.ticks = 0;
            game.tick_region_phases().unwrap();
            game.ticks = 250;
            game.tick_region_phases().unwrap();
            assert!(
                packed(game),
                "a worker region tick must pack terrain out of simulation range"
            );
        });
    }

    #[test]
    #[ignore = "daily"]
    fn worker_region_does_not_emit_dedicated_tick_sample() {
        use horizon_protocol::packets::play::debug_subscription::DEDICATED_SERVER_TICK_TIME;
        with_worker_region(Dim::Overworld, |game, _| {
            game.options.execution_role =
                crate::game::execution_role::ExecutionRole::DedicatedServer;
            let hub = &mut game.lan.as_mut().unwrap().hub;
            hub.update_guest(12, |g| g.permission = 4).unwrap();
            hub.request_debug_subscriptions(12, &[DEDICATED_SERVER_TICK_TIME]);
            game.tick_region_phases().unwrap();
            assert_eq!(
                game.debug_charts.tick_times.len(),
                0,
                "a worker region tick must not log a region-scoped tick-time sample"
            );
        });
    }

    #[test]
    #[ignore = "daily"]
    fn worker_region_publishes_server_debug_values() {
        with_worker_region(Dim::Overworld, |game, _| {
            game.share_debug_request_for_test([8, 64, 8], false);
            assert!(!game.shared_debug_has_heights_for_test());
            game.tick_region_phases().unwrap();
            assert!(
                game.shared_debug_has_heights_for_test(),
                "a worker region must publish its F3 server values to the shared flags"
            );
        });
    }

    #[test]
    #[ignore = "daily"]
    fn worker_region_invalidates_and_clears_unloaded_server_debug_values() {
        with_worker_region(Dim::Overworld, |game, _| {
            game.share_debug_request_for_test([8, 64, 8], false);
            game.tick_region_phases().unwrap();
            assert!(game.shared_debug_has_heights_for_test());

            // Moving F3 to another chunk drops the old response before the next tick.
            game.change_shared_debug_request_for_test(Some([648, 64, 8]), false);
            assert!(
                !game.shared_debug_has_heights_for_test(),
                "a changed request must not show the previous chunk's values"
            );
            game.tick_region_phases().unwrap();
            assert!(
                !game.shared_debug_has_heights_for_test(),
                "a worker that owns no requested chunk must not publish stale values"
            );

            // A non-owning worker sharing the flags must not clear another worker's valid response.
            game.change_shared_debug_request_for_test(Some([8, 64, 8]), false);
            game.tick_region_phases().unwrap();
            assert!(game.shared_debug_has_heights_for_test());
            let mut other = spare_game(game);
            other.dim = game.dim;
            other.regions.worker = true;
            other.world.chunks.clear();
            let mut link = game.regions.link.as_ref().unwrap().clone();
            link.id = 8;
            other.regions.link = Some(link);
            other.copy_shared_debug_flags_for_test(game);
            other.publish_server_debug_for_test();
            assert!(
                game.shared_debug_has_heights_for_test(),
                "a non-owning worker must not clear another worker's response"
            );

            // The owning worker clears old values when its requested chunk unloads.
            game.world.chunks.remove(&(0, 0));
            game.tick_region_phases().unwrap();
            assert!(
                !game.shared_debug_has_heights_for_test(),
                "an owning worker publishes the unloaded fallback for its own unloaded chunk"
            );
        });
    }

    #[test]
    #[ignore = "daily"]
    fn worker_region_ticks_game_tests() {
        with_worker_region(Dim::Overworld, |game, _| {
            game.install_region_game_test();
            assert!(!game.region_game_test_passed());
            game.tick_region_phases().unwrap();
            assert!(
                game.region_game_test_passed(),
                "a worker region tick must progress its game tests"
            );
        });
    }

    #[test]
    #[ignore = "daily"]
    fn guest_started_game_test_defers_region_split_until_it_finishes() {
        crate::game::region_teleport_tests::on_server_stack(|| {
            region_of_two_far_players(|a, spare, shared, spares| {
                let world = tempfile::tempdir().unwrap();
                a.world_root = world.path().to_path_buf();
                let generated = world.path().join("generated/minecraft/structures");
                std::fs::create_dir_all(&generated).unwrap();
                std::fs::copy(
                    a.options
                        .resources
                        .join("data/minecraft/structure/empty.nbt"),
                    generated.join("empty.nbt"),
                )
                .unwrap();
                spares.give(spare);
                a.streaming.paused = true;
                a.ensure_datapacks();
                a.snapshot_test_defs().unwrap();
                let hub = &mut a.lan.as_mut().unwrap().hub;
                hub.config.guest_commands = true;
                hub.update_guest(12, |g| {
                    g.permission = 2;
                    g.placed = true;
                    g.loaded = true;
                })
                .unwrap();
                assert!(
                    a.run_guest_command(crate::game::lan_actions::GuestCommand {
                        conn: 12,
                        command: "test run minecraft:always_pass".into(),
                        permission: 2,
                        integrated: false,
                        quiet: false,
                    }),
                    "the guest starts a game test in its region"
                );
                assert!(a.region_has_active_game_tests_for_test());

                let id = a.regions.link.as_ref().unwrap().id;
                let report = a.region_topology();
                assert!(
                    report.born.is_empty(),
                    "an active game test must keep its region whole"
                );
                assert_eq!(
                    shared.map.owner_of_chunk((300, 0)).unwrap().id,
                    id,
                    "the far chunks stay in the test's region"
                );

                let mut result_lines = Vec::new();
                let mut passed = false;
                for _ in 0..20 {
                    a.tick_region_phases().unwrap();
                    result_lines.extend(a.region_game_test_result_lines_for_test());
                    if a.region_game_test_passed() {
                        passed = true;
                        break;
                    }
                }
                assert!(passed, "the test finishes in its region");
                for _ in 0..3 {
                    a.tick_region_phases().unwrap();
                    result_lines.extend(a.region_game_test_result_lines_for_test());
                }
                assert_eq!(
                    result_lines
                        .iter()
                        .filter(|line| line.contains("passed!"))
                        .count(),
                    1,
                    "the test result is reported exactly once: {result_lines:?}"
                );

                let report = a.region_topology();
                assert_eq!(
                    report.born.len(),
                    1,
                    "the region splits normally after the test finishes"
                );
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn guest_started_game_test_survives_region_merge_and_reports_once() {
        crate::game::region_teleport_tests::on_server_stack(|| {
            region_of_two_far_players(|a, spare, shared, spares| {
                let world = tempfile::tempdir().unwrap();
                a.world_root = world.path().to_path_buf();
                let generated = world.path().join("generated/minecraft/structures");
                std::fs::create_dir_all(&generated).unwrap();
                std::fs::copy(
                    a.options
                        .resources
                        .join("data/minecraft/structure/empty.nbt"),
                    generated.join("empty.nbt"),
                )
                .unwrap();
                spares.give(spare);
                a.streaming.paused = true;
                let mut born = a.region_topology().born.into_iter().next().unwrap();
                born.game.streaming.paused = true;
                born.game.build_registries();
                born.game.ensure_datapacks();
                born.game.snapshot_test_defs().unwrap();
                let hub = &mut born.game.lan.as_mut().unwrap().hub;
                hub.config.guest_commands = true;
                hub.update_guest(13, |g| {
                    g.permission = 2;
                    g.placed = true;
                    g.loaded = true;
                })
                .unwrap();
                assert!(
                    born.game
                        .run_guest_command(crate::game::lan_actions::GuestCommand {
                            conn: 13,
                            command: "test run minecraft:always_pass".into(),
                            permission: 2,
                            integrated: false,
                            quiet: false,
                        }),
                    "the guest starts a game test in its region"
                );
                assert!(born.game.region_has_active_game_tests_for_test());
                assert!(!a.region_has_active_game_tests_for_test());

                let id = a.regions.link.as_ref().unwrap().id;
                shared.map.reassign(born.id, id);
                a.absorb_region(&mut born.game);
                assert!(
                    born.game.region_game_tests_empty_for_test(),
                    "the absorbed shell keeps no test runner"
                );
                assert!(
                    a.region_has_active_game_tests_for_test(),
                    "the active runner moves to the absorbing region with its test block"
                );

                let mut result_lines = Vec::new();
                let mut passed = false;
                for _ in 0..20 {
                    a.tick_region_phases().unwrap();
                    result_lines.extend(a.region_game_test_result_lines_for_test());
                    if a.region_game_test_passed() {
                        passed = true;
                        break;
                    }
                }
                assert!(passed, "the merged region finishes the guest's test");
                for _ in 0..3 {
                    a.tick_region_phases().unwrap();
                    result_lines.extend(a.region_game_test_result_lines_for_test());
                }
                assert_eq!(
                    result_lines
                        .iter()
                        .filter(|line| line.contains("passed!"))
                        .count(),
                    1,
                    "the test result is reported exactly once: {result_lines:?}"
                );

                // Spares::give also clears a stale runner and the tick-chart clock.
                let mut dirty = spare_game(a);
                dirty.install_region_game_test();
                dirty.debug_charts.log_tick(
                    std::time::Instant::now(),
                    std::time::Duration::from_millis(1),
                );
                assert_eq!(dirty.debug_charts.tick_times.len(), 1);
                spares.give(dirty);
                let recycled = spares.take().unwrap();
                assert!(recycled.region_game_tests_empty_for_test());
                assert_eq!(recycled.debug_charts.tick_times.len(), 0);
                spares.give(recycled);
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn worker_region_ticks_bell_and_conduit_block_entity_servers() {
        with_worker_region(Dim::Overworld, |game, _| {
            let reg = &game.pack.assets.registry;
            let bell = reg.default_state("minecraft:bell").unwrap();
            let water = reg.default_state("minecraft:water").unwrap();
            let prismarine = reg.default_state("minecraft:prismarine").unwrap();
            let conduit = reg.default_state("minecraft:conduit").unwrap();

            // Place a ringing bell at [2, 64, 2].
            game.world.set(2, 64, 2, bell).unwrap();
            game.be_anims.bells.insert(
                [2, 64, 2],
                horizon_client::block_entity_anim::Bell {
                    shaking: true,
                    ticks: 0,
                    ..Default::default()
                },
            );

            // Place a conduit at [6, 64, 6] inside a 3x3x3 water cube and a 16-block prismarine ring.
            for ox in -1..=1 {
                for oy in -1..=1 {
                    for oz in -1..=1 {
                        game.world.set(6 + ox, 64 + oy, 6 + oz, water).unwrap();
                    }
                }
            }
            for ox in -2i32..=2 {
                for oz in -2i32..=2 {
                    if ox.abs() == 2 || oz.abs() == 2 {
                        game.world.set(6 + ox, 64, 6 + oz, prismarine).unwrap();
                    }
                }
            }
            game.world.set(6, 64, 6, conduit).unwrap();
            game.world
                .block_entities
                .get_or_insert_with((6, 64, 6), || {
                    horizon_client::containers::BlockEntity::Conduit(None)
                });
            // Stand guest 12 inside the conduit's water volume so it receives conduit_power.
            let mut motion = horizon_client::motion::PlayerMotion::new(
                game.motion,
                horizon_core::geometry::Vec3::new(6.5, 64.0, 7.5),
            )
            .unwrap();
            motion.fluids.was_touching_water = true;
            game.lan
                .as_mut()
                .unwrap()
                .hub
                .update_guest(12, |g| {
                    g.position = [6.5, 64.0, 7.5];
                    g.motion = Some(Box::new(motion));
                })
                .unwrap();
            game.world.game_time = 40;

            game.tick_region_phases().unwrap();

            assert_eq!(
                game.be_anims.bells.get(&[2, 64, 2]).map(|b| b.ticks),
                Some(1),
                "bell server ticker must advance in a worker region"
            );
            assert!(
                game.be_anims.conduit_servers.contains_key(&[6, 64, 6]),
                "conduit server ticker must discover and tick conduits in a worker region"
            );
            let has_conduit_power = game
                .lan
                .as_ref()
                .unwrap()
                .hub
                .guest(12)
                .is_some_and(|g| g.effects.get("conduit_power").is_some());
            assert!(
                has_conduit_power,
                "active conduit in a worker region must grant conduit_power to a guest in water"
            );
        });
    }

    #[test]
    #[ignore = "daily"]
    fn worker_region_postprocesses_newly_lit_chunk_marks() {
        with_worker_region(Dim::Overworld, |game, _| {
            let water = game
                .pack
                .assets
                .registry
                .default_state("minecraft:water")
                .unwrap();
            game.world.set(4, 65, 4, water).unwrap();
            game.world.chunks.mutate_chunk((0, 0), |chunk| {
                Arc::make_mut(chunk).postprocess.push([4, 65, 4]);
            });

            game.tick_region_phases().unwrap();

            let remaining = game
                .world
                .chunks
                .get(&(0, 0))
                .map_or(usize::MAX, |c| c.postprocess.len());
            assert_eq!(
                remaining, 0,
                "postprocess_chunks must drain postprocess marks on lit chunks in a worker region"
            );
            for _ in 0..6 {
                game.world.game_time += 1;
                game.tick_region_phases().unwrap();
            }
            assert_eq!(
                game.res.facts().get(game.world.block(4, 64, 4)).fluid,
                horizon_client::blocks::Fluid::Water,
                "postprocessed water mark must schedule fluid ticks and flow downward"
            );
        });
    }

    #[test]
    #[ignore = "daily"]
    fn worker_region_resolves_end_gateway_travel_and_arrivals() {
        with_worker_region(Dim::End, |game, _| {
            let gateway = game
                .pack
                .assets
                .registry
                .default_state("minecraft:end_gateway")
                .unwrap();
            game.world.set(4, 70, 4, gateway).unwrap();
            game.world
                .block_entities
                .get_or_insert_with((4, 70, 4), || {
                    horizon_client::containers::BlockEntity::EndGateway(
                        horizon_client::containers::EndGateway {
                            age: 200,
                            exact_teleport: true,
                            exit_portal: Some([10, 72, 10]),
                        },
                    )
                });
            let item = horizon_client::entities::ItemEntity {
                attachment_lifetime: Default::default(),
                fall_distance: 0.0,
                random: horizon_core::random::EntityRandom::own(
                    horizon_core::random::LegacyRandom::new(0),
                ),
                rotation: [0.0, 0.0],
                join: Default::default(),
                section_order: 0,
                no_gravity: true,
                id: 501,
                thrower: None,
                target: None,
                stack: horizon_client::items::ItemStack::new("minecraft:diamond", 1),
                health: 5,
                destroyed: false,
                fire_ticks: 0,
                position: Vec3::new(4.5, 70.2, 4.5),
                previous: Vec3::new(4.5, 70.2, 4.5),
                velocity: Vec3::ZERO,
                on_ground: false,
                vertical_collision: false,
                horizontal_collision: false,
                age: 0,
                pickup_delay: 40,
                bob_offset: 0.0,
                ticks: 0,
                needs_sync: false,
                stuck: Vec3::ZERO,
                was_touching_water: false,
                support: Default::default(),
                size_answer: None,
            };
            game.dropped.push(item);

            // Tick 1: find_end_gateway_portals detects the item inside the gateway.
            game.tick_region_phases().unwrap();
            assert!(
                game.end.travel.travellers.contains_key(&501),
                "worker region must detect entities entering an End gateway"
            );
            // Tick 2: handle_end_gateway_portals + resolve_end_gateway_arrivals teleports it to the exit.
            game.tick_region_phases().unwrap();
            let landed = game
                .dropped
                .iter()
                .find(|d| d.id == 501)
                .expect("item remains live after same-level End gateway teleport")
                .position;
            assert!(
                (landed.x - 10.5).abs() < 0.01
                    && (landed.y - 72.0).abs() < 0.01
                    && (landed.z - 10.5).abs() < 0.01,
                "expected item to arrive at End gateway exit (10.5, 72.0, 10.5), got {landed:?}"
            );
        });
    }

    #[test]
    #[ignore = "daily"]
    fn worker_region_ticks_knots_eyes_general_and_spares_give_clears_state() {
        struct RegionTestMod(Arc<AtomicU32>);
        #[mod_api::__subscriptions]
        impl mod_api::Hooks for RegionTestMod {
            fn register(&self, r: &mut dyn mod_api::Registrar, _: &mod_api::RegistrationContext) {
                r.declare_general_entity(
                    "drone",
                    mod_api::GeneralEntityCategory::Misc,
                    0.6,
                    0.6,
                    mod_api::GeneralSavePolicy::NoSave,
                    true,
                    8,
                    3,
                    1,
                    &[],
                )
                .unwrap();
            }
            fn entity_join_level(
                &self,
                _: &mut dyn mod_api::ServerHost,
                _: &mut mod_api::EntityJoinLevelEvent<'_>,
            ) -> mod_api::Flow {
                self.0.fetch_add(1, Ordering::Relaxed);
                mod_api::Flow::Continue
            }
        }
        crate::game::region_teleport_tests::on_server_stack(|| {
            let joins = Arc::new(AtomicU32::new(0));
            mod_platform::__private::initialize()
                .expect("test registration requires the mod API runtime");
            let _reg =
                mod_api::__private::PhaseOwner::scope(mod_api::__private::ModPhase::Registration);
            let mods: mod_api::Mods = vec![mod_api::ModEntry::new(
                "regiontest",
                Box::new(RegionTestMod(Arc::clone(&joins))),
            )]
            .into();
            mod_platform::testing::with_mods(mods, || {
                crate::game::native_guest_turn_tests::with_guests(|game| {
                    game.build_registries();
                    let _world =
                        mod_api::__private::PhaseOwner::scope(mod_api::__private::ModPhase::World);
                    game.world.chunks.clear();
                    for dx in -1..=1 {
                        for dz in -1..=1 {
                            let mut chunk = horizon_client::chunk::Chunk::empty(dx, dz);
                            chunk.lit = true;
                            game.world.chunks.insert((dx, dz), Arc::new(chunk));
                        }
                    }
                    game.streaming.paused = true;
                    let cut = Regions::new([(0, 0)], &[(0, 0)], 2);
                    let shared = Arc::new(SetShared::default());
                    let spares = Arc::<Spares>::default();
                    let area = cut.area_of(0);
                    for (&section, &kind) in &area {
                        assert_eq!(shared.map.claim(7, section, kind), Claim::Held);
                    }
                    game.regions.area = area;
                    game.regions.worker = true;
                    game.regions.link = Some(RegionLink {
                        shared: Arc::clone(&shared),
                        id: 7,
                        spares: Arc::clone(&spares),
                        ids: Arc::new(AtomicU64::new(7)),
                        pool: Arc::new(AtomicU32::new(1_000_000)),
                    });
                    game.bind_lan_residents();

                    // 1. Explicit leash knot on air with check counter at 100 -> untied on tick.
                    game.others.push(crate::game::commands::OtherEntity {
                        attachment_lifetime: Default::default(),
                        join: Default::default(),
                        id: 601,
                        kind: "minecraft:leash_knot".into(),
                        position: Vec3::new(3.5, 65.0, 3.5),
                        yaw: 0.0,
                        pitch: 0.0,
                        item_transformation: None,
                        interaction: None,
                        knot_check: Some(100),
                        eye: None,
                    });
                    // 2. Summoned eye of ender moving +0.5 on X per tick.
                    let mut eye_tag = horizon_core::nbt::parse_snbt("{Motion:[0.5d,0.0d,0.0d]}")
                        .unwrap()
                        .0;
                    game.others.push(crate::game::commands::OtherEntity {
                        attachment_lifetime: Default::default(),
                        join: Default::default(),
                        id: 602,
                        kind: "minecraft:eye_of_ender".into(),
                        position: Vec3::new(5.5, 65.0, 5.5),
                        yaw: 0.0,
                        pitch: 0.0,
                        item_transformation: None,
                        interaction: None,
                        knot_check: None,
                        eye: Some(crate::game::end::SummonedEye::load(&mut eye_tag)),
                    });
                    // 3. General entity row in the ticking chunk -> age advances by 1 and native_joins_flush announces it.
                    let slot = crate::game::general::general_type_catalog()
                        .slot("regiontest:drone")
                        .expect("registered general entity slot");
                    game.resident_entities
                        .general
                        .rows
                        .push(crate::game::general::GeneralRow {
                            id: 603,
                            uuid: [9, 8, 7, 6],
                            join: horizon_client::join_seq::JoinSeq::UNJOINED,
                            type_slot: slot,
                            position: Vec3::new(2.5, 65.0, 2.5),
                            previous: Vec3::new(2.5, 65.0, 2.5),
                            velocity: Vec3::ZERO,
                            rotation: [0.0, 0.0],
                            previous_rotation: [0.0, 0.0],
                            on_ground: false,
                            age: 0,
                            dimensions_override: None,
                            render_bounds_override: None,
                            pickable_override: None,
                            fall_distance: 0.0,
                            payload_version: 1,
                            payload_bytes: Vec::new(),
                            custom_name: None,
                            custom_name_visible: false,
                            mount: None,
                            vehicle_order: 0,
                            boarding_cooldown: 0,
                            attachment_lifetime: Default::default(),
                            base: Default::default(),
                        });

                    game.tick_region_phases().unwrap();

                    assert!(
                        !game.others.iter().any(|o| o.id == 601),
                        "explicit leash knot without a fence must be removed in a worker region"
                    );
                    let eye_x = game
                        .others
                        .iter()
                        .find(|o| o.id == 602)
                        .expect("summoned eye remains alive on tick 1")
                        .position
                        .x;
                    assert!(
                        (eye_x - 6.0).abs() < 1e-6,
                        "summoned eye must advance by its motion in a worker region (got x={eye_x})"
                    );
                    let general_age = game
                        .resident_entities
                        .general
                        .rows
                        .iter()
                        .find(|r| r.id == 603)
                        .expect("general row stays live")
                        .age;
                    assert_eq!(
                        general_age, 1,
                        "general entity row must tick in a worker region"
                    );
                    assert!(
                        joins.load(Ordering::Relaxed) >= 1,
                        "native_joins_flush must announce new entities in a worker region"
                    );
                    assert!(
                        game.lan.as_ref().unwrap().states_next_entity.is_none(),
                        "lan_note_joined must flush and clear states_next_entity at tick end"
                    );

                    // 4. Verify Spares::give clears transient worker state so nothing leaks to the next region.
                    let mut spare = spare_game(game);
                    spare
                        .end
                        .travel
                        .travellers
                        .insert(700, horizon_client::end_gateway::Traveller::default());
                    spare.streaming.extra.push(((1, 2), 1));
                    spare
                        .mod_container_viewers
                        .insert(("minecraft:overworld", (1, 2, 3)), (1, 5));
                    spare.persist.live.push((701, "minecraft:pig".into(), true));
                    spare.persist.score_destroyed.insert(702);
                    spare.be_anims.bells.insert(
                        [1, 2, 3],
                        horizon_client::block_entity_anim::Bell::default(),
                    );
                    spare.be_anims.conduit_servers.insert(
                        [1, 2, 3],
                        horizon_client::block_entity_anim::ConduitServer::default(),
                    );
                    spare
                        .watched_vehicles
                        .push(crate::game::lan_vehicles::WatchedVehicle::stub(
                            703,
                            Dim::Overworld,
                        ));
                    spares.give(spare);
                    let clean = spares.take().expect("spare returned from pool");
                    assert!(clean.end.travel.travellers.is_empty());
                    assert!(clean.streaming.extra.is_empty());
                    assert!(clean.mod_container_viewers.is_empty());
                    assert!(clean.persist.live.is_empty());
                    assert!(clean.persist.score_destroyed.is_empty());
                    assert!(clean.be_anims.bells.is_empty());
                    assert!(clean.be_anims.conduit_servers.is_empty());
                    assert!(clean.watched_vehicles.is_empty());
                    assert!(clean.resident_entities.general.rows.is_empty());
                });
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn an_overworld_region_return_cannot_reopen_a_won_dragon_fight() {
        crate::game::region_teleport_tests::on_server_stack(|| {
            crate::game::native_guest_turn_tests::with_guests(|server| {
                let mut island = spare_game(server);
                let mut overworld = spare_game(server);
                server.dim = Dim::End;
                island.dim = Dim::End;
                server.lend_level_owned(&mut island, &|_| true);
                assert!(!server.holds_fight());

                // While the island is ticking, an unrelated Overworld worker comes home.
                server.dim = Dim::Overworld;
                server.lend_level_owned(&mut overworld, &|_| true);
                server.take_level_owned_back(&mut overworld);
                server.dim = Dim::End;

                // The next split loads the fight if the server thinks it owns it.
                if server.holds_fight() {
                    server.load_fight();
                }
                island.fight.killed = true;
                island.fight.previously_killed = true;
                server.take_level_owned_back(&mut island);
                assert!(server.holds_fight());
                assert!(server.fight.killed);
                assert_eq!(server.dragon_boss_progress([0.0, 80.0, 0.0], true), None);
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn fight_move_preserves_pending_gateways() {
        crate::game::region_teleport_tests::on_server_stack(|| {
            region_of_two_far_players(|a, mut spare, _shared, _spares| {
                let gateways = vec![[96, 75, 0], [-96, 75, 0]];
                a.end.pending_gateways = gateways.clone();
                let moving = a.take_fight_out();
                assert!(
                    a.end.pending_gateways.is_empty(),
                    "take_fight_out drains pending_gateways from source"
                );
                spare.put_fight_in(moving);
                assert_eq!(
                    spare.end.pending_gateways, gateways,
                    "put_fight_in restores pending_gateways on destination"
                );
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn spares_give_caps_pool_and_clears_recycled_state() {
        crate::game::region_teleport_tests::on_server_stack(|| {
            crate::game::native_guest_turn_tests::with_guests(|game| {
                let spares = Spares::default();
                let mut spare = spare_game(game);

                // Populate world, LAN encoder cache & tracking maps, entity maps, and residency journal.
                let chunk = Arc::new(horizon_client::chunk::Chunk::empty(3, 4));
                spare.world.chunks.insert((3, 4), Arc::clone(&chunk));
                let mut shell = game.lan.as_ref().unwrap().region_shell();
                let pocket = horizon_client::chunk::ExtraLevel {
                    id: "test:pocket",
                    dimension_type: "minecraft:overworld",
                    shape: horizon_client::chunk::LevelShape::OVERWORLD,
                };
                spare.level_shapes.set_extra(&[pocket]);
                shell.hub.config.levels.clone_from(&spare.level_shapes);
                shell.hub.set_dimension(pocket.id);
                shell.hub.encoder.set_zones(vec![(-128, -128, 128, 128)]);
                let _ = shell.hub.encoder.body_in(&chunk, &spare.world);
                assert!(
                    shell.hub.encoder.cache_census()[0].0 > 0
                        || shell.hub.encoder.cache_census()[1].0 > 0,
                    "encoding a chunk should populate encoder cache"
                );
                shell
                    .mob_state
                    .entry(spare.dim)
                    .or_default()
                    .insert(501, (1, false, None));
                shell.mob_players.insert(501, 1);
                shell.silent_mob_revisions.insert(spare.dim, vec![1]);
                spare.lan = Some(shell);

                spare.persist.uuids.insert(501, [1, 2, 3, 4]);
                spare.bosses.set_test_transient_state();
                assert!(spare.bosses.has_transient_state());
                spare
                    .persist
                    .raw
                    .insert(501, horizon_core::nbt::Tag::Compound(Default::default()));
                spare.persist.passenger_slots.insert(501, Vec::new());
                spare.died.insert(501);
                spare.love_cause.insert(501, None);
                spare.lead_killers.insert(501, (42, spare.dim));
                spare.portals.level.entities.insert(501, Default::default());
                let cow = game.res.mob_types().get("minecraft:cow").unwrap().clone();
                spare.mobs.push(Mob::new(501, cow.clone(), Vec3::ZERO, 0.0));
                spare.mobs.clear();

                spares.give(spare);
                assert_eq!(spares.len(), 1);

                let mut reused = spares.take().expect("recycled spare");
                assert!(reused.world.chunks.is_empty(), "world chunks cleared");
                assert!(reused.streaming.paused, "dormant streamer is paused");
                assert!(reused.streaming.own.is_none());
                let reused_lan = reused.lan.as_ref().expect("region shell retained");
                assert!(reused.level_shapes.extra().is_empty());
                assert!(reused_lan.hub.config.levels.extra().is_empty());
                assert_eq!(
                    reused_lan.hub.encoder.cache_census(),
                    [(0, 0), (0, 0)],
                    "encoder cache forgotten"
                );
                assert!(reused_lan.mob_state.is_empty());
                assert!(reused_lan.mob_players.is_empty());
                assert!(reused_lan.silent_mob_revisions.is_empty());
                assert!(reused.persist.uuids.is_empty());
                assert!(reused.persist.raw.is_empty());
                assert!(reused.persist.passenger_slots.is_empty());
                assert!(reused.died.is_empty());
                assert!(reused.love_cause.is_empty());
                assert!(reused.last_hurt_by_player.is_empty());
                assert!(reused.lead_killers.is_empty());
                assert!(reused.portals.level.entities.is_empty());
                assert!(reused.stand_states.is_empty());
                assert!(
                    !reused.bosses.has_transient_state(),
                    "Spares::give must clear transient boss-bar state"
                );

                // Reset cleared pending journal events and rebound owners to the fresh epoch.
                let producer = reused.resident_entities.table.borrow().producer();
                let mut drained = Vec::new();
                producer.drain_into(&mut drained);
                assert!(drained.is_empty(), "residency journal reset");
                reused.mobs.push(Mob::new(502, cow, Vec3::ZERO, 0.0));
                producer.drain_into(&mut drained);
                assert!(
                    !drained.is_empty(),
                    "rebound owners still emit residency events after reset"
                );

                // Reopen the same id with a different shape. The recycled encoder must now
                // send the new number of sections, even though the dimension name matches.
                game.level_shapes
                    .set_extra(&[horizon_client::chunk::ExtraLevel {
                        dimension_type: "minecraft:the_nether",
                        shape: horizon_client::chunk::LevelShape::NETHER,
                        ..pocket
                    }]);
                reused.copy_world_settings_from(game);
                let host = game.lan.as_mut().unwrap();
                host.hub.config.levels.clone_from(&game.level_shapes);
                host.hub.set_dimension(pocket.id);
                let shell = reused.lan.as_mut().unwrap();
                host.lend_region(shell, &[], &[], game.dim, Vec::new());
                assert_eq!(shell.hub.config.levels, reused.level_shapes);
                assert_eq!(
                    shell.hub.encoder.body_alone(&chunk),
                    host.hub.encoder.body_alone(&chunk)
                );

                // Giving more than MAX_SPARES caps retained shells at MAX_SPARES when idle,
                // while an initial split demand above MAX_SPARES can stage the extra games.
                spares.give(reused);
                for _ in 0..(MAX_SPARES + 2) {
                    spares.give(spare_game(game));
                }
                assert_eq!(spares.len(), MAX_SPARES);
                spares.set_initial_demand(MAX_SPARES + 2);
                for _ in 0..3 {
                    spares.give(spare_game(game));
                }
                assert_eq!(spares.len(), MAX_SPARES + 2);
                spares.set_initial_demand(0);
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn worker_region_tick_drains_residency_journal_and_maintains_encoder_cache() {
        crate::game::region_teleport_tests::on_server_stack(|| {
            region_of_two_far_players(|a, _spare, _shared, _spares| {
                let cow = a.res.mob_types().get("minecraft:cow").unwrap().clone();
                let producer = a.resident_entities.table.borrow().producer();
                for id in 900..910 {
                    a.mobs
                        .push(Mob::new(id, cow.clone(), Vec3::new(3.5, 64.0, 5.5), 0.0));
                }
                a.mobs.retain(|m| m.id < 900);

                // Encode a temporary chunk with a unique non-empty section through the region hub's
                // encoder, then drop the chunk so its weak section reference becomes dead and is
                // evicted by `encoder.maintain()` during `tick_region_phases()`.
                let stone = a.world.air.0.wrapping_add(1);
                let before_census = {
                    let mut transient = horizon_client::chunk::Chunk::empty(99, 99);
                    transient.set(0, 64, 0, stone);
                    let encoder = &a.lan.as_ref().unwrap().hub.encoder;
                    encoder.set_zones(vec![(-128, -128, 128, 128)]);
                    let _ = encoder.body_in(&transient, &a.world);
                    let census = encoder.cache_census();
                    assert!(
                        census[0].0 >= 2 && census[1].0 == 1,
                        "expected unique section and heightmap in encoder cache, got {census:?}"
                    );
                    census
                };
                // Ensure `ChunkEncoder::maintain()`'s 2-second cadence is due.
                std::thread::sleep(std::time::Duration::from_millis(2_100));

                a.with_residency_tick(|w| w.tick_region_phases()).unwrap();

                let mut remaining = Vec::new();
                producer.drain_into(&mut remaining);
                assert!(
                    remaining.is_empty(),
                    "worker region tick must drain residency journal events"
                );
                let after_census = a.lan.as_ref().unwrap().hub.encoder.cache_census();
                assert!(
                    after_census[0].0 < before_census[0].0 && after_census[1].0 == 0,
                    "worker region tick must maintain encoder cache and evict dead weak sections (before={before_census:?}, after={after_census:?})"
                );
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn nether_worker_respawn_without_bed_hands_off_to_overworld_and_routes_trip() {
        crate::game::region_teleport_tests::on_server_stack(|| {
            region_of_two_far_players(|a, mut spare, _shared, _spares| {
                // Put worker region `a` in the Nether with guest 12 dead and no bed/anchor.
                a.dim = Dim::Nether;
                a.lan.as_mut().unwrap().hub.config.dimension = Dim::Nether.id().to_owned();
                a.lan
                    .as_mut()
                    .unwrap()
                    .hub
                    .update_guest(12, |g| {
                        g.dimension = Dim::Nether.id().into();
                        g.dead = true;
                        g.health = 0.0;
                        g.respawn_elsewhere = None;
                        g.spawn = None;
                    })
                    .unwrap();

                a.guest_respawn(12);

                // Worker must never open Overworld locally; it hands the dead player off to the server.
                assert_eq!(a.dim, Dim::Nether);
                assert!(a.lan.as_ref().unwrap().hub.guest(12).is_none());

                // Server thread receives the respawn handoff in the Nether pass and respawns in Overworld.
                let mut home = spare_game(a);
                home.regions.worker = false;
                home.regions.link = None;
                home.regions.tasks = Arc::clone(&a.regions.tasks);
                home.level.world_spawn = Some([0, 64, 0]);
                let mut home_host = a.lan.as_ref().unwrap().region_shell();
                home_host.hub.region_shell = false;
                home.lan = Some(home_host);
                home.enter_level(Dim::Nether).unwrap();
                home.lan.as_mut().unwrap().hub.config.dimension = Dim::Nether.id().to_owned();

                home.deliver_respawn_handoffs();

                let g = home
                    .lan
                    .as_ref()
                    .unwrap()
                    .hub
                    .guest(12)
                    .expect("server thread holds respawned guest");
                assert!(!g.dead);
                assert_eq!(g.dimension, Dim::Overworld.id());
                assert!(
                    home.on_server_trip(12),
                    "server thread queued Overworld world-spawn trip"
                );

                // On Overworld's pass, route_strays moves both the player and their server_trip into
                // the owning Overworld worker region so it resolves with loaded chunks.
                home.enter_level(Dim::Overworld).unwrap();
                home.lan.as_mut().unwrap().hub.config.dimension = Dim::Overworld.id().to_owned();
                let ow_shared = Arc::new(SetShared::default());
                let section = (0, 0);
                assert_eq!(ow_shared.map.claim(42, section, Kind::Ticking), Claim::Held);
                spare.dim = Dim::Overworld;
                spare.regions.worker = true;
                let mut ow_shell = home.lan.as_ref().unwrap().region_shell();
                ow_shell.hub.config.dimension = Dim::Overworld.id().to_owned();
                spare.lan = Some(ow_shell);
                let mut set = ResidentSet {
                    shared: ow_shared,
                    games: vec![Slot::new(spare, 42)],
                    lent: Arc::default(),
                };

                home.route_strays(&mut set);

                assert!(home.lan.as_ref().unwrap().hub.guest(12).is_none());
                assert!(home.server_trips.is_empty());
                let ow = set.games[0].game.as_deref().unwrap();
                assert!(ow.lan.as_ref().unwrap().hub.guest(12).is_some());
                assert!(
                    ow.on_server_trip(12),
                    "owning Overworld worker region received the respawn trip"
                );
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn route_strays_keeps_virtual_operator_pinned_to_server_hub() {
        use horizon_client::lan::{guest::Guest, virtual_op::CaptureSink};
        crate::game::native_guest_turn_tests::with_guests(|home| {
            let vop_conn = 9060;
            let sink = Arc::new(CaptureSink::new(16, None));
            {
                let host = home.lan.as_mut().unwrap();
                host.hub.guests.push(Guest::virtual_operator(
                    vop_conn,
                    0xDEAD_BEEF_CAFE_0060u128,
                    "VirtualOp".into(),
                    9061,
                    (Dim::Overworld.id().to_owned(), [0.5, 64.0, 0.5]),
                    None,
                    sink,
                ));
                host.play
                    .insert(vop_conn, crate::game::lan_actions::GuestPlay::default());
            }
            let ow_shared = Arc::new(SetShared::default());
            assert_eq!(ow_shared.map.claim(42, (0, 0), Kind::Ticking), Claim::Held);
            let mut spare = spare_game(home);
            spare.dim = Dim::Overworld;
            spare.regions.worker = true;
            let mut ow_shell = home.lan.as_ref().unwrap().region_shell();
            ow_shell.hub.config.dimension = Dim::Overworld.id().to_owned();
            spare.lan = Some(ow_shell);
            let mut set = ResidentSet {
                shared: ow_shared,
                games: vec![Slot::new(spare, 42)],
                lent: Arc::default(),
            };

            home.route_strays(&mut set);

            let host = home.lan.as_ref().unwrap();
            assert_eq!(
                host.hub.virtual_operator().map(|g| g.conn),
                Some(vop_conn),
                "virtual operator must remain on the server hub after route_strays"
            );
            assert!(
                !host.hub.away.contains(&vop_conn),
                "virtual operator must never be marked away"
            );
            assert!(
                host.play.contains_key(&vop_conn),
                "virtual operator GuestPlay must stay on the server hub"
            );
            assert!(
                !set.games[0].conns.contains(&vop_conn),
                "worker region slot must not claim virtual operator conn"
            );
            assert_eq!(set.games.len(), 1);
        });
    }

    #[test]
    #[ignore = "daily"]
    fn night_skip_across_worker_regions_advances_one_morning_and_reaches_overworld_only() {
        use crate::game::native_sound_refs::tests::packets;
        use horizon_client::lan::PlayerSender;
        use horizon_protocol::packets::play::Clientbound;
        use std::sync::mpsc;

        fn overlays(rx: &mpsc::Receiver<horizon_client::lan::Out>) -> usize {
            packets(rx)
                .into_iter()
                .filter(|p| matches!(p, Clientbound::SystemChat(chat) if chat.overlay))
                .count()
        }

        crate::game::region_teleport_tests::on_server_stack(|| {
            region_of_two_far_players(|a, mut spare, _shared, _spares| {
                let (tx_ow, rx_ow) = mpsc::channel();
                let (tx_nether, rx_nether) = mpsc::channel();
                a.lan
                    .as_mut()
                    .unwrap()
                    .hub
                    .update_guest(12, |g| {
                        g.sender = PlayerSender::new(tx_ow, Arc::new(AtomicUsize::new(0)));
                        g.dimension = Dim::Overworld.id().into();
                    })
                    .unwrap();
                a.lan
                    .as_mut()
                    .unwrap()
                    .hub
                    .update_guest(13, |g| {
                        g.sender = PlayerSender::new(tx_nether, Arc::new(AtomicUsize::new(0)));
                        g.dimension = Dim::Nether.id().into();
                    })
                    .unwrap();
                a.lan.as_ref().unwrap().hub.publish_roster();
                a.lan.as_ref().unwrap().hub.publish_places();

                let mut home = spare_game(a);
                home.regions.worker = false;
                home.regions.link = None;
                let mut home_host = a.lan.as_ref().unwrap().region_shell();
                home_host.hub.region_shell = false;
                home_host.hub.config.dimension = Dim::Overworld.id().to_owned();
                home_host.hub.set_away_sleep(Dim::Overworld.id(), (1, 1, 1));
                home_host.hub.set_away_sleep(Dim::Nether.id(), (1, 0, 0));
                home.lan = Some(home_host);
                home.dim = Dim::Overworld;
                home.set_command_clock_time(Dim::Overworld.id(), 13_000);

                // Away sleep is keyed per dimension and actionbars reach Overworld workers only.
                assert_eq!(home.sleep_counts(), (1, 1, 1));
                home.announce_sleep_status();
                assert_eq!(
                    overlays(&rx_ow),
                    1,
                    "Overworld worker player receives sleep status actionbar"
                );
                assert_eq!(
                    overlays(&rx_nether),
                    0,
                    "Nether worker player does not receive Overworld sleep actionbar"
                );

                home.dim = Dim::Nether;
                assert_eq!(
                    home.sleep_counts(),
                    (1, 0, 0),
                    "Overworld away_sleep must not bleed into Nether"
                );
                home.dim = Dim::Overworld;

                // Night skip advances exactly one morning and queues Overworld wake_request.
                home.tick_sleep();
                assert_eq!(home.command_clock_time(Dim::Overworld.id()), 24_000);
                assert!(
                    home.lan
                        .as_ref()
                        .unwrap()
                        .hub
                        .has_wake_request(Dim::Overworld.id())
                );

                // Nether resident_turn must NOT consume Overworld's wake_request.
                let mut nether_game = spare_game(a);
                nether_game.dim = Dim::Nether;
                nether_game.regions.worker = true;
                let mut nether_shell = home.lan.as_ref().unwrap().region_shell();
                nether_shell.hub.config.dimension = Dim::Nether.id().to_owned();
                nether_game.lan = Some(nether_shell);
                let mut nether_slot = Slot::new(nether_game, 51);
                nether_slot.sleep = (1, 0, 0);
                nether_slot.keep = true;
                let nether_set = ResidentSet {
                    shared: Arc::new(SetShared::default()),
                    games: vec![nether_slot],
                    lent: Arc::default(),
                };
                home.dim = Dim::Nether;
                let _ = home.resident_turn(nether_set, false);
                assert!(
                    home.lan
                        .as_ref()
                        .unwrap()
                        .hub
                        .has_wake_request(Dim::Overworld.id()),
                    "Nether resident_turn must not steal Overworld wake_request"
                );

                // Overworld resident_turn posts wake, clears stale sleeping/deep counts, and
                // ignores any pre-wake in-flight report so a second morning never triggers.
                spare.dim = Dim::Overworld;
                spare.regions.worker = true;
                let mut ow_shell = home.lan.as_ref().unwrap().region_shell();
                ow_shell.hub.config.dimension = Dim::Overworld.id().to_owned();
                spare.lan = Some(ow_shell);
                let mut ow_slot = Slot::new(spare, 52);
                ow_slot.sleep = (1, 1, 1);
                ow_slot.keep = true;
                let ow_set = ResidentSet {
                    shared: Arc::new(SetShared::default()),
                    games: vec![ow_slot],
                    lent: Arc::default(),
                };
                home.dim = Dim::Overworld;
                let mut ow_set = home.resident_turn(ow_set, false).unwrap();
                assert!(
                    !home
                        .lan
                        .as_ref()
                        .unwrap()
                        .hub
                        .has_wake_request(Dim::Overworld.id())
                );
                assert_eq!(ow_set.games[0].sleep, (1, 0, 0));
                assert_eq!(
                    home.lan
                        .as_ref()
                        .unwrap()
                        .hub
                        .away_sleep_for(Dim::Overworld.id()),
                    (1, 0, 0)
                );

                // Even if an in-flight worker report from before the wake arrives, stale
                // sleeping/deep counts are suppressed by wake_epoch < wake_sent.
                ow_set.games[0].take_in(Report {
                    seen: Some(Seen {
                        chunks: 1,
                        entities: 0,
                        entity_types: Vec::new(),
                        places: vec![(0, 0)],
                        sleep: (1, 1, 1),
                        wake_epoch: 0,
                        players: Vec::new(),
                        status: Vec::new(),
                        portal: Vec::new(),
                    }),
                    ..Default::default()
                });
                assert_eq!(ow_set.games[0].sleep, (1, 0, 0));
                home.record_region_health(&ow_set);
                home.tick_sleep();
                assert_eq!(
                    home.command_clock_time(Dim::Overworld.id()),
                    24_000,
                    "night skip must not advance a second day from stale slot.sleep"
                );
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn cross_region_teleport_dismounts_vehicle_discards_hook_and_closes_menu() {
        crate::game::region_teleport_tests::on_server_stack(|| {
            region_of_two_far_players(|a, spare, _shared, spares| {
                spares.give(spare);
                let mut born = a.region_topology().born.into_iter().next().unwrap();
                let b = &mut born.game;
                b.regions.worker = true;

                let chest_pos = [5, 64, 5];
                let chest = a
                    .pack
                    .assets
                    .registry
                    .default_state("minecraft:chest")
                    .unwrap();
                let air = a
                    .pack
                    .assets
                    .registry
                    .default_state("minecraft:air")
                    .unwrap();
                a.world
                    .set(chest_pos[0], chest_pos[1], chest_pos[2], chest)
                    .unwrap();
                a.world
                    .set(chest_pos[0], chest_pos[1] + 1, chest_pos[2], air)
                    .unwrap();
                a.world.block_entities.insert(
                    chest_pos.into(),
                    crate::game::BlockEntity::Chest(vec![None; 27]),
                );
                a.lan
                    .as_mut()
                    .unwrap()
                    .hub
                    .update_guest(12, |g| {
                        g.position = [5.5, 64.0, 6.5];
                        g.previous_position = [5.5, 64.0, 6.5];
                    })
                    .unwrap();
                let uuid12 = a.lan.as_ref().unwrap().hub.guest(12).unwrap().uuid;

                // 1. Mount guest 12 on a boat in source region `a`.
                let boat_id = 9001;
                a.boats.push(crate::game::boats::Boat::new(
                    boat_id,
                    "oak".into(),
                    horizon_core::geometry::Vec3::new(5.5, 64.0, 6.5),
                    0.0,
                ));
                a.as_guest(12, |g| {
                    g.ride_mount(
                        crate::game::commands::Target::Player,
                        crate::game::commands::Target::Boat(boat_id),
                    )
                })
                .unwrap()
                .unwrap();
                assert_eq!(a.boat_passengers(boat_id), 1);
                assert_eq!(
                    a.lan.as_ref().unwrap().hub.guest(12).unwrap().vehicle,
                    Some(boat_id)
                );

                // 2. Cast a fishing rod for guest 12 in source region `a`.
                let rod = crate::game::ItemStack::new("minecraft:fishing_rod", 1);
                a.as_guest(12, |g| g.use_fishing_rod(&rod));
                assert!(
                    a.lan
                        .as_ref()
                        .unwrap()
                        .play
                        .get(&12)
                        .unwrap()
                        .hook
                        .is_some()
                );

                // 3. Open the chest in source region `a`.
                assert_eq!(
                    a.open_block_menu(12, chest_pos.into()),
                    crate::game::lan_actions::MenuOpen::Opened
                );
                assert_eq!(a.lid_openers.get(&(5, 64, 5)), Some(&1));

                // Cross-region teleport guest 12 into region `b`.
                a.teleport_player_task(
                    uuid12,
                    crate::game::region_tasks::Arrival {
                        dim: Dim::Overworld,
                        position: [4805.5, 64.0, 5.5],
                        rotation: None,
                        keep_motion: false,
                    },
                );

                // Source region `a` cleaned up boat rider and chest opener count.
                assert_eq!(a.boat_passengers(boat_id), 0);
                assert_eq!(a.lid_openers.get(&(5, 64, 5)), None);

                // Destination region `b` adopts guest 12 with no vehicle, hook, or menu.
                b.run_region_tasks();
                let g12 = b
                    .lan
                    .as_ref()
                    .unwrap()
                    .hub
                    .guest(12)
                    .expect("guest 12 adopted by region b");
                assert_eq!(g12.vehicle, None);
                assert!(g12.menu.is_none());
                assert!(
                    b.lan
                        .as_ref()
                        .unwrap()
                        .play
                        .get(&12)
                        .is_none_or(|p| p.hook.is_none()),
                    "fishing hook must be discarded before cross-region handoff"
                );
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn carve_into_skips_sections_taken_by_another_region_and_requests_merge() {
        crate::game::region_teleport_tests::on_server_stack(|| {
            region_of_two_far_players(|a, spare, shared, _spares| {
                let link = a.regions.link.clone().unwrap();
                let ticking: Vec<(i32, i32)> = a.world.chunks.keys().copied().collect();
                let cut = Regions::new(
                    ticking,
                    &[(0, 0), (300, 0)],
                    a.lan.as_ref().unwrap().hub.config.view_distance + 1,
                );
                let mut area = cut.area_of(1);
                let taken_section = (50, 50);
                let other_id = 999;
                assert_eq!(
                    shared.map.claim(other_id, taken_section, Kind::Ticking),
                    Claim::Held
                );
                area.insert(taken_section, Kind::View);

                let born = a
                    .carve_into(spare, area, &link)
                    .ok()
                    .expect("carve_into succeeds with remaining owned sections");
                assert!(
                    !born.game.regions.area.contains_key(&taken_section),
                    "carved child must not record a section owned by another region"
                );
                assert_eq!(
                    shared.map.owner(taken_section).map(|o| o.id),
                    Some(other_id)
                );
                let merges = shared.merges.lock().unwrap();
                assert!(
                    merges.contains(&(born.id.min(other_id), born.id.max(other_id))),
                    "carve_into must request a merge with the region owning the taken section"
                );
                drop(merges);

                // If every section in the requested area is already taken, carve_into aborts cleanly.
                let mut taken_only = Area::default();
                taken_only.insert(taken_section, Kind::Ticking);
                let spare2 = spare_game(a);
                assert!(a.carve_into(spare2, taken_only, &link).is_err());
            });
        });
    }

    fn dropped_item(
        id: u32,
        pos: horizon_core::geometry::Vec3,
        item: &str,
    ) -> crate::game::ItemEntity {
        crate::game::ItemEntity {
            attachment_lifetime: Default::default(),
            fall_distance: 0.0,
            random: horizon_core::random::EntityRandom::own(
                horizon_core::random::LegacyRandom::new(0),
            ),
            rotation: [0.0, 0.0],
            join: horizon_client::join_seq::JoinSeq::UNJOINED,
            section_order: 0,
            no_gravity: true,
            id,
            thrower: None,
            target: None,
            stack: horizon_client::items::ItemStack::new(item, 1),
            health: 5,
            destroyed: false,
            fire_ticks: 0,
            position: pos,
            previous: pos,
            velocity: horizon_core::geometry::Vec3::ZERO,
            on_ground: false,
            vertical_collision: false,
            horizontal_collision: false,
            age: 0,
            pickup_delay: 40,
            bob_offset: 0.0,
            ticks: 0,
            needs_sync: false,
            stuck: horizon_core::geometry::Vec3::ZERO,
            was_touching_water: false,
            support: Default::default(),
            size_answer: None,
        }
    }

    #[test]
    #[ignore = "daily"]
    fn region_handoff_preserves_join_lifecycle_dragon_live_and_gateway_arrivals() {
        use std::sync::Mutex;

        struct LifecycleMod {
            joins: Arc<Mutex<Vec<u32>>>,
            leaves: Arc<Mutex<Vec<u32>>>,
        }
        #[mod_api::__subscriptions]
        impl mod_api::Hooks for LifecycleMod {
            fn entity_join_level(
                &self,
                _: &mut dyn mod_api::ServerHost,
                event: &mut mod_api::EntityJoinLevelEvent<'_>,
            ) -> mod_api::Flow {
                self.joins.lock().unwrap().push(event.entity);
                mod_api::Flow::Continue
            }
            fn entity_leave_level(
                &self,
                _: &mut dyn mod_api::ServerHost,
                event: &mut mod_api::EntityLeaveLevelEvent<'_>,
            ) {
                self.leaves.lock().unwrap().push(event.entity);
            }
        }

        crate::game::region_teleport_tests::on_server_stack(|| {
            let joins = Arc::new(Mutex::new(Vec::new()));
            let leaves = Arc::new(Mutex::new(Vec::new()));
            mod_platform::__private::initialize()
                .expect("test registration requires the mod API runtime");
            let _reg =
                mod_api::__private::PhaseOwner::scope(mod_api::__private::ModPhase::Registration);
            let mods: mod_api::Mods = vec![mod_api::ModEntry::new(
                "handofftest",
                Box::new(LifecycleMod {
                    joins: Arc::clone(&joins),
                    leaves: Arc::clone(&leaves),
                }),
            )]
            .into();
            mod_platform::testing::with_mods(mods, || {
                region_of_two_far_players(|a, spare, _shared, spares| {
                    let _world =
                        mod_api::__private::PhaseOwner::scope(mod_api::__private::ModPhase::World);
                    spares.give(spare);
                    let mut b = a.region_topology().born.into_iter().next().unwrap().game;

                    // 1. Spawn item 801 in `a` and announce it via `native_joins_flush`.
                    a.dropped.push(dropped_item(
                        801,
                        Vec3::new(4.5, 65.0, 4.5),
                        "minecraft:diamond",
                    ));
                    a.native_joins_flush(false, 0);
                    assert_eq!(
                        joins
                            .lock()
                            .unwrap()
                            .iter()
                            .filter(|&&id| id == 801)
                            .count(),
                        1,
                        "801 must be announced once in source region"
                    );

                    // 2. Spawn item 802 in `a` (unannounced), then flush `b` so `b.persist.joined_seq`
                    // advances past 802's `join_seq` via the process-global `JoinSeq::latest()`.
                    a.dropped.push(dropped_item(
                        802,
                        Vec3::new(4.5, 65.0, 4.5),
                        "minecraft:diamond",
                    ));
                    let seq_802 = a
                        .dropped
                        .iter()
                        .find(|d| d.id == 802)
                        .expect("802 in a")
                        .join;
                    b.native_joins_flush(false, 0);
                    assert!(
                        b.persist.joined_seq >= seq_802,
                        "destination joined_seq must have overtaken unannounced 802"
                    );

                    // 3. Also attach a pending `Arriving::Live(801)` gateway arrival to 801,
                    // then cross both 801 and 802 from `a` into `b` via a Parcel.
                    a.end
                        .travel
                        .arrivals
                        .push(crate::game::end::GatewayArrival::live_for_test(
                            801,
                            [4805, 70, 5],
                        ));
                    for d in a.dropped.iter_mut().filter(|d| d.id == 801 || d.id == 802) {
                        d.position.x = 4805.5;
                        d.previous.x = 4805.5;
                    }
                    a.hand_off_strays(None);
                    b.run_region_tasks();

                    // Gateway arrival must move with 801 across the Parcel.
                    assert!(
                        !a.end
                            .travel
                            .arrivals
                            .iter()
                            .any(|arr| arr.live_id() == Some(801)),
                        "source region must not retain crossed Arriving::Live(801)"
                    );
                    assert!(
                        b.end
                            .travel
                            .arrivals
                            .iter()
                            .any(|arr| arr.live_id() == Some(801)),
                        "destination region must receive crossed Arriving::Live(801)"
                    );

                    // Flush `b` on the indexed fast path: 801 (already live) must NOT re-fire
                    // `entity_join_level`, while unannounced 802 MUST fire `entity_join_level`.
                    b.native_joins_flush(false, 0);
                    assert_eq!(
                        joins
                            .lock()
                            .unwrap()
                            .iter()
                            .filter(|&&id| id == 801)
                            .count(),
                        1,
                        "already-live 801 must not emit duplicate entity_join_level on indexed fast path"
                    );
                    assert_eq!(
                        joins
                            .lock()
                            .unwrap()
                            .iter()
                            .filter(|&&id| id == 802)
                            .count(),
                        1,
                        "unannounced 802 arriving with join_seq <= dest.joined_seq must still emit entity_join_level"
                    );

                    // 4. Dragon fight handoff preserves `persist.live` membership for `dragon.id`:
                    // no spurious `entity_leave_level` on sender, no duplicate `entity_join_level` on receiver.
                    let mut dragon =
                        crate::game::dragon::Dragon::new(Vec3::new(0.0, 90.0, 0.0), 0.0, 1);
                    dragon.id = 810;
                    a.dragon.replace(dragon);
                    a.fight.dragon_uuid = Some(a.uuid_for(810));
                    a.native_joins_flush(false, 0);
                    assert_eq!(
                        joins
                            .lock()
                            .unwrap()
                            .iter()
                            .filter(|&&id| id == 810)
                            .count(),
                        1
                    );
                    assert!(a.persist.live.binary_search_by_key(&810, |e| e.0).is_ok());

                    let moving = a.take_fight_out();
                    assert!(
                        a.persist.live.binary_search_by_key(&810, |e| e.0).is_err(),
                        "take_fight_out must remove dragon id from sender persist.live"
                    );
                    a.native_leaves_flush();
                    assert_eq!(
                        leaves
                            .lock()
                            .unwrap()
                            .iter()
                            .filter(|&&id| id == 810)
                            .count(),
                        0,
                        "sender must not emit spurious entity_leave_level after fight handoff"
                    );

                    b.put_fight_in(moving);
                    assert!(
                        b.persist.live.binary_search_by_key(&810, |e| e.0).is_ok(),
                        "put_fight_in must preserve dragon id in receiver persist.live"
                    );
                    b.native_joins_flush(false, 0);
                    assert_eq!(
                        joins
                            .lock()
                            .unwrap()
                            .iter()
                            .filter(|&&id| id == 810)
                            .count(),
                        1,
                        "receiver must not emit duplicate entity_join_level for handed-off dragon"
                    );
                });
            });
        });
    }

    /// A dragon that is not the End fight's own goes with the ground it stands in, as any entity
    /// does; the fight takes its own dragon and leaves the others where they are.
    #[test]
    #[ignore = "daily"]
    fn dragons_cross_regions_by_where_they_stand() {
        use crate::game::dragon::Dragon;

        crate::game::region_teleport_tests::on_server_stack(|| {
            region_of_two_far_players(|a, spare, _shared, spares| {
                let add = |game: &mut Game<'_>, id: u32, x: f64| {
                    let mut dragon = Dragon::new(Vec3::new(x, 90.0, 5.0), 0.0, 1);
                    dragon.id = id;
                    game.dragon.push(dragon);
                    game.persist.uuids.insert(id, [id as i32, 0, 0, 0]);
                };
                let held = |game: &Game<'_>| {
                    game.dragon
                        .iter()
                        .map(|d| (d.id, game.persist.uuids.get(&d.id).copied()))
                        .collect::<Vec<_>>()
                };
                let of = |id: u32| (id, Some([id as i32, 0, 0, 0]));
                add(a, 810, 4805.5);
                add(a, 820, 5.5);
                spares.give(spare);
                // The split: 810 stands in the far player's ground.
                let mut b = a.region_topology().born.into_iter().next().unwrap().game;
                assert_eq!((held(a), held(&b)), (vec![of(820)], vec![of(810)]));

                // 820 flies over there: handed off at the end of the tick.
                a.dragon.get_mut(820).unwrap().position.x = 4805.5;
                a.hand_off_strays(None);
                b.run_region_tasks();
                assert_eq!((held(a), held(&b)), (vec![], vec![of(810), of(820)]));

                // The fight leaves with its own dragon alone.
                b.fight.dragon_uuid = of(820).1;
                let moving = b.take_fight_out();
                assert_eq!(held(&b), [of(810)]);
                a.put_fight_in(moving);
                assert_eq!(held(a), [of(820)]);

                // And the region comes home with the rest.
                a.absorb_region(&mut b);
                assert_eq!(held(a), [of(820), of(810)]);
            });
        });
    }

    /// Regression for PR #24849 CodeRabbit Major (4936678224):
    /// Items and projectiles transferred from another region with a higher ID block
    /// (`id > local next_entity`) must still tick in a worker region, while entities
    /// allocated mid-pass on this worker stay deferred until the next tick and
    /// `next_entity` never advances into another region's block.
    #[test]
    #[ignore = "daily"]
    fn worker_region_ticks_higher_block_entities_and_defers_mid_pass_spawns() {
        use horizon_client::projectiles::{Projectile, ProjectileKind};

        crate::game::region_teleport_tests::on_server_stack(|| {
            region_of_two_far_players(|a, spare, _shared, spares| {
                spares.give(spare);
                let pool = AtomicU32::new(ID_BLOCK);
                a.next_entity = 0;
                a.regions.entity_id_end = 0;
                a.refill_entity_ids(&pool);
                let block_start = a.next_entity;
                let block_end = a.regions.entity_id_end;
                assert!(block_end > block_start);

                // Higher-block transferred item & projectile already present before the pass.
                let higher_item_id = block_end + 10_001;
                let higher_proj_id = block_end + 10_002;
                a.dropped.push(dropped_item(
                    higher_item_id,
                    Vec3::new(4.5, 65.0, 4.5),
                    "minecraft:diamond",
                ));
                let mut higher_proj =
                    Projectile::new(ProjectileKind::Snowball, Vec3::new(6.5, 68.0, 4.5), None);
                higher_proj.id = higher_proj_id;
                higher_proj.velocity = Vec3::new(0.25, 0.0, 0.0);
                a.creatures.projectiles.push(higher_proj);

                // Begin the entity pass at `next_entity`, then spawn a mid-pass item & projectile
                // from this worker's own block.
                a.ticked_entities_through = a.next_entity;
                let mid_item_id = a.take_entity_id();
                let mid_proj_id = a.take_entity_id();
                a.dropped.push(dropped_item(
                    mid_item_id,
                    Vec3::new(8.5, 65.0, 4.5),
                    "minecraft:diamond",
                ));
                let mut mid_proj =
                    Projectile::new(ProjectileKind::Snowball, Vec3::new(10.5, 68.0, 4.5), None);
                mid_proj.id = mid_proj_id;
                mid_proj.velocity = Vec3::new(0.25, 0.0, 0.0);
                a.creatures.projectiles.push(mid_proj);

                assert!(
                    !a.entity_joined_this_pass(higher_item_id),
                    "higher-block transferred item must not be treated as joined mid-pass"
                );
                assert!(
                    !a.entity_joined_this_pass(higher_proj_id),
                    "higher-block transferred projectile must not be treated as joined mid-pass"
                );
                assert!(
                    a.entity_joined_this_pass(mid_item_id),
                    "locally spawned mid-pass item must be deferred"
                );
                assert!(
                    a.entity_joined_this_pass(mid_proj_id),
                    "locally spawned mid-pass projectile must be deferred"
                );

                a.tick_items();
                a.tick_projectiles().unwrap();

                let higher_item = a.dropped.iter().find(|d| d.id == higher_item_id).unwrap();
                let mid_item = a.dropped.iter().find(|d| d.id == mid_item_id).unwrap();
                assert_eq!(higher_item.age, 1, "higher-block item must tick");
                assert_eq!(mid_item.age, 0, "mid-pass item must stay deferred");

                let higher_proj = a
                    .creatures
                    .projectiles
                    .iter()
                    .find(|p| p.id == higher_proj_id)
                    .unwrap();
                let mid_proj = a
                    .creatures
                    .projectiles
                    .iter()
                    .find(|p| p.id == mid_proj_id)
                    .unwrap();
                assert!(
                    higher_proj.position.x > 6.5,
                    "higher-block projectile must advance during tick"
                );
                assert_eq!(
                    mid_proj.position.x, 10.5,
                    "mid-pass projectile must stay deferred"
                );
                assert!(
                    a.next_entity < block_end,
                    "local allocator must remain within its own ID block"
                );
            });
        });
    }

    /// Regression for PR #24849 CodeRabbit Major (4936678206):
    /// Indexed attachments on `GeneralRow` must rebind to the recipient's attachment index
    /// (retiring the sender's registration and preserving values) across `Parcel` adoption,
    /// `take_region_back`, and `lend_region`.
    #[test]
    #[ignore = "daily"]
    fn general_row_indexed_attachments_rebind_across_lend_parcel_and_return() {
        use mod_api::{AttachmentQueries, AttachmentType, Holder};

        static TAG: AttachmentType<i32> = AttachmentType {
            namespace: "rebindtest",
            name: "general_tag",
            default: || 0,
            codec: None,
            copy_on_death: false,
            sync: false,
        };

        struct GeneralMod;
        #[mod_api::__subscriptions]
        impl mod_api::Hooks for GeneralMod {
            fn register(&self, r: &mut dyn mod_api::Registrar, _: &mod_api::RegistrationContext) {
                r.declare_general_entity(
                    "rebind_drone",
                    mod_api::GeneralEntityCategory::Misc,
                    0.5,
                    0.5,
                    mod_api::GeneralSavePolicy::NoSave,
                    true,
                    8,
                    3,
                    1,
                    &[],
                )
                .unwrap();
            }
        }

        crate::game::region_teleport_tests::on_server_stack(|| {
            mod_platform::__private::initialize()
                .expect("test registration requires the mod API runtime");
            let _reg =
                mod_api::__private::PhaseOwner::scope(mod_api::__private::ModPhase::Registration);
            let mods: mod_api::Mods =
                vec![mod_api::ModEntry::new("rebindtest", Box::new(GeneralMod))].into();
            mod_platform::testing::with_mods(mods, || {
                region_of_two_far_players(|a, spare, _shared, spares| {
                    let _world =
                        mod_api::__private::PhaseOwner::scope(mod_api::__private::ModPhase::World);
                    spares.give(spare);
                    a.native_level_opened(Dim::Overworld);

                    let slot = crate::game::general::general_type_catalog()
                        .slot("rebindtest:rebind_drone")
                        .expect("registered general entity slot");
                    let id = 950u32;
                    a.resident_entities
                        .general
                        .rows
                        .push(crate::game::general::GeneralRow {
                            id,
                            uuid: [11, 12, 13, 14],
                            join: horizon_client::join_seq::JoinSeq::UNJOINED,
                            type_slot: slot,
                            position: Vec3::new(4805.5, 65.0, 4.5),
                            previous: Vec3::new(4805.5, 65.0, 4.5),
                            velocity: Vec3::ZERO,
                            rotation: [0.0, 0.0],
                            previous_rotation: [0.0, 0.0],
                            on_ground: false,
                            age: 0,
                            dimensions_override: None,
                            render_bounds_override: None,
                            pickable_override: None,
                            fall_distance: 0.0,
                            payload_version: 1,
                            payload_bytes: Vec::new(),
                            custom_name: None,
                            custom_name_visible: false,
                            mount: None,
                            vehicle_order: 0,
                            boarding_cooldown: 0,
                            attachment_lifetime: Default::default(),
                            base: Default::default(),
                        });
                    TAG.set(a, Holder::Entity(id), 42).unwrap();
                    a.bind_resident_entity_attachments(id).unwrap();

                    let query_val = |g: &Game<'_>| -> Vec<i32> {
                        g.query(&TAG)
                            .unwrap()
                            .iter()
                            .map(|r| *r.unwrap().value)
                            .collect()
                    };
                    assert_eq!(query_val(a), vec![42]);

                    // 1. Lend (`region_topology` -> `carve_into` -> `lend_region`: `a` -> `b`).
                    let mut b = a.region_topology().born.into_iter().next().unwrap().game;
                    assert!(
                        query_val(a).is_empty(),
                        "lender index must retire GeneralRow registration on lend_region"
                    );
                    assert_eq!(
                        query_val(&b),
                        vec![42],
                        "worker attachment_query must find GeneralRow after lend_region"
                    );

                    // 2. Parcel adoption (`b` -> `a`).
                    for row in b.resident_entities.general.rows.iter_mut() {
                        if row.id == id {
                            row.position.x = 4.5;
                            row.previous.x = 4.5;
                        }
                    }
                    b.hand_off_strays(None);
                    a.run_region_tasks();
                    assert!(
                        query_val(&b).is_empty(),
                        "sender index must retire GeneralRow registration after Parcel handoff"
                    );
                    assert_eq!(
                        query_val(a),
                        vec![42],
                        "recipient attachment_query must find transferred GeneralRow after Parcel adoption"
                    );

                    // 3. Move back to `b` via Parcel, then return (`take_region_back`: `b` -> `a`).
                    for row in a.resident_entities.general.rows.iter_mut() {
                        if row.id == id {
                            row.position.x = 4805.5;
                            row.previous.x = 4805.5;
                        }
                    }
                    a.hand_off_strays(None);
                    b.run_region_tasks();
                    assert_eq!(query_val(&b), vec![42]);

                    let b_chunks: Vec<ChunkPos> = b
                        .world
                        .chunks
                        .keys()
                        .map(|&(x, z)| ChunkPos { x, z })
                        .collect();
                    a.take_region_back(&mut b, &b_chunks);
                    assert!(
                        query_val(&b).is_empty(),
                        "worker index must retire GeneralRow registration on take_region_back"
                    );
                    assert_eq!(
                        query_val(a),
                        vec![42],
                        "server attachment_query must find GeneralRow after take_region_back"
                    );
                });
            });
        });
    }

    /// Regression for PR #24849 CodeRabbit Major (4936678240):
    /// An End gateway arrival targeting an unloaded distant exit outside the worker's
    /// owned area must route to `SERVER` (when unowned) or to the destination region
    /// (when owned by another region) rather than stalling in the source worker.
    #[test]
    #[ignore = "daily"]
    fn worker_region_routes_foreign_end_gateway_arrival_to_server_or_owner() {
        crate::game::region_teleport_tests::on_server_stack(|| {
            region_of_two_far_players(|a, spare, _shared, spares| {
                spares.give(spare);
                a.build_registries();
                let mut b = a.region_topology().born.into_iter().next().unwrap().game;
                b.build_registries();

                // 1. Unowned distant exit [10000, 70, 0] (chunk (625, 0)): routes to SERVER.
                let gateway = a
                    .pack
                    .assets
                    .registry
                    .default_state("minecraft:end_gateway")
                    .unwrap();
                a.world.set(4, 70, 4, gateway).unwrap();
                a.world.block_entities.insert(
                    (4, 70, 4),
                    horizon_client::containers::BlockEntity::EndGateway(
                        horizon_client::containers::EndGateway {
                            age: 0,
                            exit_portal: Some([10000, 70, 0]),
                            exact_teleport: true,
                        },
                    ),
                );
                a.dropped.push(dropped_item(
                    901,
                    Vec3::new(4.5, 70.5, 4.5),
                    "minecraft:ender_pearl",
                ));
                a.find_end_gateway_portals();
                a.handle_item_gateway_portals();
                a.resolve_end_gateway_arrivals().unwrap();
                a.route_end_gateway_arrivals(None);
                a.keep_gateway_destinations();

                assert!(
                    !a.end
                        .travel
                        .arrivals
                        .iter()
                        .any(|arr| arr.live_id() == Some(901)),
                    "worker must not retain foreign End gateway arrival for unowned exit"
                );
                assert!(
                    !a.dropped.iter().any(|d| d.id == 901),
                    "worker must hand off the travelling item with its foreign gateway arrival"
                );
                assert!(
                    !a.streaming.extra.iter().any(|&(c, _)| c == (625, 0)),
                    "worker must not queue unowned distant gateway chunk in its own streaming.extra"
                );
                let server_parcels = a
                    .regions
                    .tasks
                    .take_parcels(crate::game::region_tasks::SERVER, None)
                    .collect::<Vec<_>>();
                assert!(
                    server_parcels
                        .iter()
                        .any(|p| p.memory_has_gateway_arrival_for_test(901)
                            && p.has_dropped_for_test(901)),
                    "foreign unowned End gateway arrival must be routed to SERVER"
                );

                // 2. Exit owned by Region `b` at [4805, 70, 5] (chunk (300, 0)): routes to `b`,
                // does not ping-pong back on `b.hand_off_strays`, and resolves in `b`.
                // Use a distinct gateway block `(6, 70, 4)` so the 40-tick cooldown on `(4, 70, 4)` does not block entry.
                a.world.set(6, 70, 4, gateway).unwrap();
                a.world.block_entities.insert(
                    (6, 70, 4),
                    horizon_client::containers::BlockEntity::EndGateway(
                        horizon_client::containers::EndGateway {
                            age: 0,
                            exit_portal: Some([4805, 70, 5]),
                            exact_teleport: true,
                        },
                    ),
                );
                a.dropped.push(dropped_item(
                    902,
                    Vec3::new(6.5, 70.5, 4.5),
                    "minecraft:ender_pearl",
                ));
                a.find_end_gateway_portals();
                a.handle_item_gateway_portals();
                a.resolve_end_gateway_arrivals().unwrap();
                a.route_end_gateway_arrivals(None);
                b.run_region_tasks();

                assert!(
                    b.end
                        .travel
                        .arrivals
                        .iter()
                        .any(|arr| arr.live_id() == Some(902)),
                    "destination region must receive End gateway arrival for its owned exit"
                );
                // Must not bounce back to `a` before resolving!
                b.hand_off_strays(None);
                assert!(
                    b.dropped.iter().any(|d| d.id == 902),
                    "destination region must keep waiting gateway traveller instead of straying it back"
                );
                b.resolve_end_gateway_arrivals().unwrap();
                let landed = b
                    .dropped
                    .iter()
                    .find(|d| d.id == 902)
                    .expect("item 902 remains live in destination region");
                assert!(
                    (landed.position.x - 4805.5).abs() < 1e-6
                        && (landed.position.y - 70.0).abs() < 1e-6
                        && (landed.position.z - 5.5).abs() < 1e-6,
                    "destination region must teleport item 902 to gateway exit, got {:?}",
                    landed.position
                );
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn unsaved_distant_end_gateway_find_resolves_across_owner_and_updates_source() {
        crate::game::region_teleport_tests::on_server_stack(|| {
            region_of_two_far_players(|a, _spare, shared, _spares| {
                a.dim = Dim::End;
                let a_journal = a.resident_entities.table.borrow().producer();
                a.bind_resident_owners(&a_journal, Dim::End.key(), true);
                a.build_registries();
                if let Some(host) = a.lan.as_mut() {
                    let dim_id = Dim::End.id();
                    let conns: Vec<u32> = host.hub.guests.iter().map(|g| g.conn).collect();
                    for conn in conns {
                        host.hub
                            .update_guest(conn, |g| {
                                g.dimension = dim_id.into();
                            })
                            .unwrap();
                    }
                    host.hub.config.dimension = dim_id.to_owned();
                }
                a.regions
                    .tasks
                    .set_level_map(Dim::End, Some(Arc::clone(&shared)));

                // Place an unsaved End gateway at [4, 70, 0] in worker `a`'s chunk (0, 0).
                // Its GatewayJob::Find target is ~[1024, 75, 0] (chunk (64, 0)), unowned -> SERVER.
                let gateway_state = a
                    .pack
                    .assets
                    .registry
                    .default_state("minecraft:end_gateway")
                    .unwrap();
                let end_stone = a
                    .pack
                    .assets
                    .registry
                    .default_state("minecraft:end_stone")
                    .unwrap();
                a.world.set(4, 70, 0, gateway_state).unwrap();
                a.world.block_entities.insert(
                    (4, 70, 0),
                    horizon_client::containers::BlockEntity::EndGateway(
                        horizon_client::containers::EndGateway {
                            age: 0,
                            exit_portal: None,
                            exact_teleport: true,
                        },
                    ),
                );
                a.dropped.push(dropped_item(
                    905,
                    Vec3::new(4.5, 70.5, 0.5),
                    "minecraft:ender_pearl",
                ));

                a.find_end_gateway_portals();
                a.handle_item_gateway_portals();
                a.resolve_end_gateway_arrivals().unwrap();
                a.route_end_gateway_arrivals(None);
                assert!(
                    a.end.travel.arrivals.is_empty() && !a.dropped.iter().any(|d| d.id == 905),
                    "worker must route unsaved distant GatewayJob::Find arrival to SERVER"
                );

                // Prepare SERVER without source chunk (0, 0), with destination/search chunks around (64, 0).
                let mut server = spare_game(a);
                server.dim = Dim::End;
                let s_journal = server.resident_entities.table.borrow().producer();
                server.bind_resident_owners(&s_journal, Dim::End.key(), true);
                server.build_registries();
                server.regions.tasks = Arc::clone(&a.regions.tasks);
                server.regions.global = Arc::clone(&a.regions.global);
                server.world.chunks.clear();
                for cx in 62..=66 {
                    for cz in -2..=2 {
                        let mut chunk = horizon_client::chunk::Chunk::empty(cx, cz);
                        chunk.lit = true;
                        server.world.chunks.insert((cx, cz), Arc::new(chunk));
                    }
                }
                server.world.set(1024, 60, 0, end_stone).unwrap();

                server.run_region_tasks();
                assert!(
                    server
                        .end
                        .travel
                        .arrivals
                        .iter()
                        .any(|arr| arr.live_id() == Some(905)),
                    "SERVER must adopt routed GatewayJob::Find arrival"
                );
                server.keep_gateway_destinations();
                assert!(
                    !server.streaming.extra.iter().any(|&(c, _)| c == (0, 0)),
                    "SERVER must not queue worker-owned source chunk (0, 0) in streaming.extra"
                );

                // Resolve without source chunk (0, 0) loaded on SERVER: must not stall.
                server.resolve_end_gateway_arrivals().unwrap();
                assert!(
                    server.end.travel.arrivals.is_empty(),
                    "GatewayJob::Find must resolve without stalling on foreign source chunk"
                );
                let landed = server
                    .dropped
                    .iter()
                    .find(|d| d.id == 905)
                    .expect("item 905 remains live on SERVER");
                assert!(
                    (landed.position.x - 1024.5).abs() < 1e-6
                        && (landed.position.y - 70.0).abs() < 1e-6
                        && (landed.position.z - 0.5).abs() < 1e-6,
                    "item 905 must land at newly created exit [1024, 70, 0], got {:?}",
                    landed.position
                );
                assert!(
                    matches!(
                        server.world.block_entities.get(&(1024, 70, 0)),
                        Some(horizon_client::containers::BlockEntity::EndGateway(g))
                            if g.exit_portal == Some([4, 70, 0])
                    ),
                    "exit gateway must point back to source [4, 70, 0]"
                );

                // Worker `a` receives the propagated exit update on its next task pass.
                a.world.modified.clear();
                a.run_region_tasks();
                assert!(
                    matches!(
                        a.world.block_entities.get(&(4, 70, 0)),
                        Some(horizon_client::containers::BlockEntity::EndGateway(g))
                            if g.exit_portal == Some([1024, 70, 0]) && g.exact_teleport
                    ),
                    "source gateway on worker `a` must record discovered exit [1024, 70, 0]"
                );
                assert!(
                    a.world.modified.contains(&(0, 0)),
                    "source chunk (0, 0) must be marked dirty after exit update"
                );

                // Cached foreign resolved exit expires after RESOLVED_EXIT_TTL ticks.
                assert_eq!(
                    server.end.resolved_exit_for_test([4, 70, 0]),
                    Some([1024, 70, 0])
                );
                for _ in 0..crate::game::end::RESOLVED_EXIT_TTL {
                    server.keep_gateway_destinations();
                }
                assert_eq!(
                    server.end.resolved_exit_for_test([4, 70, 0]),
                    None,
                    "resolved_exits entry must expire after RESOLVED_EXIT_TTL ticks"
                );
            });
        });
    }

    /// A `RegionCell` worker thread binds `api_values::block_state::INDEX` and syncs
    /// `change_cause::active()`, so `block_state::current()`, `BreakBlockEvent` cancellation, and
    /// `BlockChangedByEvent` all execute on the worker thread.
    #[test]
    #[ignore = "daily"]
    fn region_worker_thread_installs_block_state_tls_and_fires_block_hooks() {
        use std::time::{Duration, Instant};

        const PROTECTED: [i32; 3] = [2, 64, 2];
        const ALLOWED: [i32; 3] = [4, 64, 2];

        struct ClaimAndLog;
        static BREAK_HEARD: AtomicUsize = AtomicUsize::new(0);
        static CHANGED_HEARD: AtomicUsize = AtomicUsize::new(0);

        #[mod_api::__subscriptions]
        impl mod_api::Hooks for ClaimAndLog {
            fn break_block(
                &self,
                _: &mut dyn mod_api::ServerHost,
                event: &mut mod_api::BreakBlockEvent<'_>,
            ) -> mod_api::Flow {
                BREAK_HEARD.fetch_add(1, Ordering::Relaxed);
                if event.pos == PROTECTED {
                    mod_api::Flow::Cancel
                } else {
                    mod_api::Flow::Continue
                }
            }

            fn block_changed_by(
                &self,
                _: &dyn mod_api::LevelHost,
                event: &mut mod_api::BlockChangedByEvent<'_>,
            ) {
                if [event.pos.x, event.pos.y, event.pos.z] == ALLOWED {
                    CHANGED_HEARD.fetch_add(1, Ordering::Relaxed);
                }
            }
        }

        BREAK_HEARD.store(0, Ordering::Relaxed);
        CHANGED_HEARD.store(0, Ordering::Relaxed);

        with_worker_region(Dim::Overworld, |a, _| {
            crate::game::api_values::resolve_block_definitions(&a.pack.assets.registry).unwrap();
            let stone = a
                .pack
                .assets
                .registry
                .default_state("minecraft:stone")
                .unwrap();
            let air = a
                .pack
                .assets
                .registry
                .default_state("minecraft:air")
                .unwrap();

            let mut worker = spare_game(a);
            worker.dim = Dim::Overworld;
            worker.streaming.paused = true;
            worker.regions.worker = true;
            for dx in -1..=1 {
                for dz in -1..=1 {
                    let mut chunk = horizon_client::chunk::Chunk::empty(dx, dz);
                    chunk.lit = true;
                    worker.world.chunks.insert((dx, dz), Arc::new(chunk));
                }
            }
            worker
                .world
                .set(PROTECTED[0], PROTECTED[1], PROTECTED[2], stone)
                .unwrap();
            worker
                .world
                .set(ALLOWED[0], ALLOWED[1], ALLOWED[2], stone)
                .unwrap();
            let mut shell = a.lan.as_ref().unwrap().region_shell();
            let (tx, _rx) = std::sync::mpsc::channel();
            let mut guest = horizon_client::lan::guest::Guest::new(
                horizon_client::lan::Joined {
                    conn: 77,
                    uuid: 77,
                    name: "WorkerGuest".into(),
                    properties: Vec::new(),
                    info: horizon_protocol::packets::configuration::ClientInformation::new(8),
                    brand: String::new(),
                    sender: horizon_client::lan::PlayerSender::new(
                        tx,
                        Arc::new(AtomicUsize::new(0)),
                    ),
                    latency: Arc::new(std::sync::atomic::AtomicI32::new(0)),
                    address: "127.0.0.1:1".parse().unwrap(),
                    expected: false,
                },
                7700,
                [3.5, 64.0, 2.5],
                0,
            );
            guest.placed = true;
            guest.loaded = true;
            guest.game_mode = 1; // creative instant break
            shell.hub.guests.push(guest);
            worker.lan = Some(shell);
            worker.bind_lan_residents();

            let main_thread = std::thread::current().id();
            let ran_on_worker = Arc::new(AtomicBool::new(false));
            let tls_ok = Arc::new(AtomicBool::new(false));
            let cause_ok = Arc::new(AtomicBool::new(false));
            let protected_broken = Arc::new(AtomicBool::new(true));
            let allowed_broken = Arc::new(AtomicBool::new(false));

            let mut slot = Slot::new(worker, 91);
            // Run on the real `Region worker` thread (`RegionCell::run`). `testing::with_mods`
            // installs test mods into a thread-local (`TEST_MODS`), so bind it on the worker
            // thread while leaving `block_state::INDEX` bound solely by `RegionCell::run`.
            let (done_tx, done_rx) = std::sync::mpsc::channel();
            let r_worker = Arc::clone(&ran_on_worker);
            let r_tls = Arc::clone(&tls_ok);
            let r_cause = Arc::clone(&cause_ok);
            let r_prot = Arc::clone(&protected_broken);
            let r_allow = Arc::clone(&allowed_broken);
            slot.cell.post(move |w| {
                r_worker.store(
                    std::thread::current().id() != main_thread,
                    Ordering::Relaxed,
                );
                r_tls.store(
                    crate::game::api_values::block_state::current().is_ok(),
                    Ordering::Relaxed,
                );
                let mods: mod_api::Mods = vec![mod_api::ModEntry::new(
                    "claim-and-log",
                    Box::new(ClaimAndLog),
                )]
                .into();
                mod_platform::testing::with_mods(mods, || {
                    w.tick_region_phases().unwrap();
                    r_cause.store(
                        horizon_world::level::change_cause::active(),
                        Ordering::Relaxed,
                    );
                    let p_res = w.as_guest(77, |g| g.player_break_block(PROTECTED));
                    r_prot.store(matches!(p_res, Some(Ok(true))), Ordering::Relaxed);
                    let a_res = w.as_guest(77, |g| g.player_break_block(ALLOWED));
                    r_allow.store(matches!(a_res, Some(Ok(true))), Ordering::Relaxed);
                });
                let _ = done_tx.send(());
            });
            slot.release().unwrap();
            done_rx
                .recv_timeout(Duration::from_secs(5))
                .expect("worker thread must run job");
            let deadline = Instant::now() + Duration::from_secs(5);
            assert!(
                slot.home(Some(deadline)).unwrap(),
                "worker region must finish tick"
            );

            let w = slot.game.as_ref().expect("worker returned home");
            assert!(
                ran_on_worker.load(Ordering::Relaxed),
                "job must execute on a Region worker thread, not the test thread"
            );
            assert!(
                tls_ok.load(Ordering::Relaxed),
                "block_state::current() must succeed on the Region worker thread"
            );
            assert!(
                cause_ok.load(Ordering::Relaxed),
                "change_cause::active() must be synced on the Region worker thread"
            );
            assert!(
                !protected_broken.load(Ordering::Relaxed),
                "protected block break must be canceled by BreakBlockEvent on worker thread"
            );
            assert!(
                allowed_broken.load(Ordering::Relaxed),
                "allowed block break must succeed on worker thread"
            );
            assert_eq!(
                w.world.block(PROTECTED[0], PROTECTED[1], PROTECTED[2]),
                stone
            );
            assert_eq!(w.world.block(ALLOWED[0], ALLOWED[1], ALLOWED[2]), air);
            assert!(
                BREAK_HEARD.load(Ordering::Relaxed) >= 2,
                "BreakBlockEvent must fire on worker thread"
            );
            assert!(
                CHANGED_HEARD.load(Ordering::Relaxed) >= 1,
                "BlockChangedByEvent must fire on worker thread"
            );
        });
    }

    #[test]
    #[ignore = "daily"]
    fn console_ban_ip_reaches_away_worker_players() {
        use horizon_client::server::user_lists::{BanList, IpBanList, OpList, WhiteList};
        crate::game::region_teleport_tests::on_server_stack(|| {
            region_of_two_far_players(|a, mut worker, _shared, _spares| {
                let dir = std::env::temp_dir().join(format!(
                    "horizon-console-ban-ip-worker-{}",
                    std::process::id()
                ));
                let _ = std::fs::create_dir_all(&dir);
                let lists = Arc::new(std::sync::Mutex::new(crate::game::dedicated::Lists {
                    ops: OpList::new(dir.join("ops.json")),
                    white: WhiteList::new(dir.join("whitelist.json")),
                    bans: BanList::new(dir.join("banned-players.json")),
                    ip_bans: IpBanList::new(dir.join("banned-ips.json")),
                    use_whitelist: false,
                    enforce_whitelist: false,
                    op_level: 4,
                    player_idle_timeout: 0,
                    stop: false,
                    autosave: true,
                    whitelist_bypass: Vec::new(),
                }));

                // Place player 12 ("Bob") at 198.51.100.42 in `worker`, while `home` is the server thread
                // with `worker` registered as a resident region reporting `AwayStatus`.
                let mut home = spare_game(a);
                home.regions.worker = false;
                home.regions.link = None;
                home.regions.global = Arc::clone(&a.regions.global);
                home.regions.tasks = Arc::clone(&a.regions.tasks);
                home.server_lists = Some(Arc::clone(&lists));
                let mut home_host = a.lan.as_ref().unwrap().region_shell();
                home_host.hub.region_shell = false;
                home.lan = Some(home_host);

                let bob_addr: std::net::SocketAddr = "198.51.100.42:25565".parse().unwrap();
                let mut worker_shell = a.lan.as_ref().unwrap().region_shell();
                let mut kit = a.take_player_kit(12, Dim::Overworld).unwrap();
                kit.guest.name = "Bob".into();
                kit.guest.address = bob_addr;
                let bob_uuid = kit.guest.uuid;
                worker_shell.give_player_kit(kit, Dim::Overworld);
                worker.lan = Some(worker_shell);
                worker.regions.worker = true;
                worker.regions.global = Arc::clone(&home.regions.global);
                worker.regions.tasks = Arc::clone(&home.regions.tasks);
                worker.server_lists = Some(Arc::clone(&lists));

                let mut slot = Slot::new(worker, 7);
                slot.status.push(AwayStatus {
                    name: "Bob".into(),
                    uuid: bob_uuid,
                    address: bob_addr,
                    latency: Arc::new(std::sync::atomic::AtomicI32::new(0)),
                    dimension: Dim::Overworld.id().into(),
                    position: [0.0, 64.0, 0.0],
                });
                home.regions.resident.insert(
                    Dim::Overworld,
                    ResidentSet {
                        shared: Arc::new(SetShared::default()),
                        games: vec![slot],
                        lent: Arc::default(),
                    },
                );

                // Console `/ban-ip Bob` resolves Bob's IP from the away worker region, bans it,
                // bumps `regions.global.lists`, and triggers worker reconciliation to kick Bob.
                assert_eq!(home.ban_ip_target("Bob").as_deref(), Some("198.51.100.42"));
                assert_eq!(home.ip_ban_players("198.51.100.42"), vec![bob_uuid]);
                let rev_before = home.regions.global.lists.load(Ordering::Relaxed);
                home.console_ban_ip(&lists, &["Bob", "griefing"]);
                assert!(
                    lists
                        .lock()
                        .unwrap()
                        .ip_bans
                        .contains(&"198.51.100.42".to_owned())
                );
                assert!(
                    home.regions.global.lists.load(Ordering::Relaxed) > rev_before,
                    "console /ban-ip must notify worker regions via server_lists_changed"
                );

                let set = home.regions.resident.get_mut(&Dim::Overworld).unwrap();
                let w = set.games[0].game.as_deref_mut().unwrap();
                assert!(
                    w.lan
                        .as_ref()
                        .unwrap()
                        .hub
                        .guest(12)
                        .is_some_and(|g| !g.disconnect_pending && !g.leaving)
                );
                w.reconcile_server_lists();
                assert!(
                    w.lan
                        .as_ref()
                        .unwrap()
                        .hub
                        .guest(12)
                        .is_none_or(|g| g.disconnect_pending || g.leaving),
                    "worker region must kick IP-banned player on list reconciliation"
                );
                let _ = std::fs::remove_dir_all(&dir);
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn guest_combat_survives_region_handoff_split_merge_and_clears_on_spare_give() {
        crate::game::region_teleport_tests::on_server_stack(|| {
            region_of_two_far_players(|a, mut spare, _shared, spares| {
                // 1. Spares::give clears stale `guest_combat` entries.
                spare
                    .guest_combat
                    .entry(99)
                    .or_default()
                    .arm_death_leave_for_test(10);
                spares.give(spare);
                let recycled = spares.take().unwrap();
                assert!(
                    recycled.guest_combat.is_empty(),
                    "Spares::give must clear guest_combat"
                );
                spares.give(recycled);

                // 2. Split (`carve_into`) and take-back (`take_region_back`) transfer `guest_combat`.
                a.guest_combat
                    .entry(13)
                    .or_default()
                    .arm_death_leave_for_test(77);
                let mut born = a.region_topology().born.into_iter().next().unwrap();
                assert!(!a.guest_combat.contains_key(&13));
                assert!(born.game.guest_combat.contains_key(&13));

                let chunks = chunks_of(&born.game);
                a.take_region_back(&mut born.game, &chunks);
                assert!(!born.game.guest_combat.contains_key(&13));
                assert_eq!(
                    a.guest_combat
                        .get_mut(&13)
                        .and_then(|c| c.take_death_leave()),
                    Some(77),
                    "take_region_back must restore guest_combat with its pending death leave"
                );

                // 3. Cross-dim respawn handoff preserves `guest_combat` (`death_leave_pending`)
                //    so `deliver_respawn_handoffs` -> `guest_respawn` consumes it and sends `PlayerCombatEnd`.
                a.guest_combat
                    .entry(12)
                    .or_default()
                    .arm_death_leave_for_test(45);
                a.dim = Dim::Nether;
                a.lan.as_mut().unwrap().hub.config.dimension = Dim::Nether.id().to_owned();
                a.lan
                    .as_mut()
                    .unwrap()
                    .hub
                    .update_guest(12, |g| {
                        g.dimension = Dim::Nether.id().into();
                        g.dead = true;
                        g.health = 0.0;
                        g.respawn_elsewhere = None;
                        g.spawn = None;
                    })
                    .unwrap();

                a.guest_respawn(12);
                assert!(
                    !a.guest_combat.contains_key(&12),
                    "worker must move guest_combat into PlayerKit on respawn handoff"
                );

                let mut home = spare_game(a);
                home.regions.worker = false;
                home.regions.link = None;
                home.regions.tasks = Arc::clone(&a.regions.tasks);
                home.level.world_spawn = Some([0, 64, 0]);
                let mut home_host = a.lan.as_ref().unwrap().region_shell();
                home_host.hub.region_shell = false;
                home.lan = Some(home_host);
                home.enter_level(Dim::Nether).unwrap();
                home.lan.as_mut().unwrap().hub.config.dimension = Dim::Nether.id().to_owned();

                home.deliver_respawn_handoffs();
                assert!(
                    home.guest_combat.contains_key(&12),
                    "server must receive guest_combat from respawn handoff"
                );
                assert_eq!(
                    home.guest_combat
                        .get_mut(&12)
                        .and_then(|c| c.take_death_leave()),
                    None,
                    "guest_respawn must have consumed death_leave_pending and sent PlayerCombatEnd"
                );
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn take_region_back_reregisters_tick_and_sculk_while_preserving_live_state() {
        crate::game::region_teleport_tests::on_server_stack(|| {
            region_of_two_far_players(|a, spare, _shared, spares| {
                spares.give(spare);
                a.sync_tick_chunks();
                a.sculk_sync_index();

                let mut born = a.region_topology().born.into_iter().next().unwrap();
                let chunks = chunks_of(&born.game);
                let target_chunk = chunks[0];
                let key = (target_chunk.x, target_chunk.z);

                // Server observes departure before landing.
                a.sync_tick_chunks();
                a.sculk_sync_index();
                assert!(!a.sculk.known.contains(&key));
                assert!(a.block_ticks.blocks.chunk(target_chunk).is_none());

                let base_x = target_chunk.x * 16;
                let base_z = target_chunk.z * 16;
                let hopper_pos = (base_x + 2, 64, base_z + 2);
                let comp_pos = horizon_core::position::BlockPos::new(base_x + 4, 64, base_z + 4);
                let sculk_pos = (base_x + 6, 64, base_z + 6);

                let hopper_id = born
                    .game
                    .pack
                    .assets
                    .registry
                    .default_state("minecraft:hopper")
                    .unwrap()
                    .0;
                let comp_id = born
                    .game
                    .pack
                    .assets
                    .registry
                    .default_state("minecraft:comparator")
                    .unwrap()
                    .0;
                let sculk_id = born
                    .game
                    .pack
                    .assets
                    .registry
                    .default_state("minecraft:sculk_sensor")
                    .unwrap()
                    .0;

                // Stale saved NBT on the returned chunk (InhabitedTime=100, hopper cooldown=3,
                // comparator OutputSignal=4) must NOT overwrite the region's live values.
                let mut extras = horizon_client::chunk::ChunkExtras::default();
                extras
                    .root
                    .insert("InhabitedTime".into(), horizon_core::nbt::Tag::Long(100));
                extras.block_entity_sources.push((
                    hopper_pos,
                    horizon_core::nbt::Tag::compound([
                        (
                            "id",
                            horizon_core::nbt::Tag::String("minecraft:hopper".into()),
                        ),
                        ("x", horizon_core::nbt::Tag::Int(hopper_pos.0)),
                        ("y", horizon_core::nbt::Tag::Int(hopper_pos.1)),
                        ("z", horizon_core::nbt::Tag::Int(hopper_pos.2)),
                        ("TransferCooldown", horizon_core::nbt::Tag::Int(3)),
                    ]),
                ));
                extras
                    .block_entities
                    .push(horizon_core::nbt::Tag::compound([
                        (
                            "id",
                            horizon_core::nbt::Tag::String("minecraft:comparator".into()),
                        ),
                        ("x", horizon_core::nbt::Tag::Int(comp_pos.x)),
                        ("y", horizon_core::nbt::Tag::Int(comp_pos.y)),
                        ("z", horizon_core::nbt::Tag::Int(comp_pos.z)),
                        ("OutputSignal", horizon_core::nbt::Tag::Int(4)),
                    ]));
                born.game.world.chunks.mutate_chunk(key, |c| {
                    let c = Arc::make_mut(c);
                    c.set(
                        hopper_pos.0 & 15,
                        hopper_pos.1,
                        hopper_pos.2 & 15,
                        hopper_id,
                    );
                    c.set(comp_pos.x & 15, comp_pos.y, comp_pos.z & 15, comp_id);
                    c.set(sculk_pos.0 & 15, sculk_pos.1, sculk_pos.2 & 15, sculk_id);
                    c.saved = Some(Arc::new(extras));
                });

                // Live region state advanced beyond the stale saved NBT.
                born.game.world.inhabited.insert(key, 500);
                born.game.hoppers.insert(
                    hopper_pos,
                    crate::game::machines::HopperState::with_cooldown(7),
                );
                born.game
                    .block_ticks
                    .comparator_outputs
                    .insert(comp_pos, 12);

                let rev_before = a.world.chunks.membership_revision();
                a.take_region_back(&mut born.game, &chunks);
                assert_ne!(
                    a.world.chunks.membership_revision(),
                    rev_before,
                    "take_region_back must bump membership_revision"
                );

                // Post-landing sync re-registers ticking & sculk without clobbering live state.
                a.sync_tick_chunks();
                a.sculk_sync_index();

                assert!(
                    a.block_ticks.blocks.chunk(target_chunk).is_some(),
                    "returned chunk must be registered in block_ticks"
                );
                assert!(
                    a.sculk.known.contains(&key),
                    "sculk index must track returned chunk"
                );
                assert_eq!(
                    a.sculk.known_revision,
                    Some(a.world.chunks.membership_revision()),
                    "sculk revision must advance to post-landing membership_revision"
                );
                assert_eq!(
                    a.world.inhabited.get(&key),
                    Some(&500),
                    "live InhabitedTime must not be overwritten by stale saved NBT"
                );
                assert_eq!(
                    a.hoppers.get(&hopper_pos).map(|h| h.cooldown),
                    Some(7),
                    "live hopper cooldown must not be overwritten by stale saved NBT"
                );
                assert_eq!(
                    a.block_ticks.comparator_outputs.get(&comp_pos),
                    Some(&12),
                    "live comparator output must not be overwritten by stale saved NBT"
                );
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn pending_chunk_ticks_unpack_after_region_lend_and_take_back() {
        use horizon_core::position::BlockPos;
        use horizon_core::ticks::{SavedTick, ScheduleResult, TickPriority, TickTypeId};
        use horizon_world::level::BlockId;

        crate::game::region_teleport_tests::on_server_stack(|| {
            region_of_two_far_players(|a, spare, _shared, spares| {
                spares.give(spare);

                // Ensure both (300, 0) and (301, 0) are surrounded (3x3 neighbours loaded) inside
                // the far player's region, while starting unlit (FULL, not yet ticking).
                for dz in -1..=1 {
                    let key = (302, dz);
                    a.world
                        .chunks
                        .insert(key, Arc::new(horizon_client::chunk::Chunk::empty(302, dz)));
                }

                let lend_key = (300, 0);
                let return_key = (301, 0);
                let lend_chunk = ChunkPos::new(lend_key.0, lend_key.1);
                let return_chunk = ChunkPos::new(return_key.0, return_key.1);
                let lend_block = BlockPos::new(lend_key.0 * 16 + 3, 64, 5);
                let return_block = BlockPos::new(return_key.0 * 16 + 4, 64, 6);
                let tick_block_id = BlockId(1);
                let saved_lend = SavedTick {
                    kind: TickTypeId(u32::from(tick_block_id.0)),
                    pos: lend_block,
                    delay: 1,
                    priority: TickPriority::Normal,
                };
                let saved_return = SavedTick {
                    kind: TickTypeId(u32::from(tick_block_id.0)),
                    pos: return_block,
                    delay: 1,
                    priority: TickPriority::Normal,
                };

                for (key, saved) in [(lend_key, saved_lend), (return_key, saved_return)] {
                    a.world.chunks.mutate_chunk(key, |c| {
                        let c = Arc::make_mut(c);
                        c.lit = false;
                        c.saved = Some(Arc::new(horizon_client::chunk::ChunkExtras {
                            block_ticks: vec![saved],
                            ..Default::default()
                        }));
                    });
                }

                // Register at FULL (not yet ticking): saved ticks move into ChunkTicks.pending and
                // saved.block_ticks is consumed.
                a.sync_tick_chunks();
                a.start_ticking_chunks();
                assert!(a.block_ticks.has_pending(lend_chunk));
                assert!(a.block_ticks.has_pending(return_chunk));
                assert!(
                    a.world.chunks[&lend_key]
                        .saved
                        .as_ref()
                        .unwrap()
                        .block_ticks
                        .is_empty()
                );
                assert_eq!(
                    a.block_ticks.schedule_block(
                        10,
                        lend_block,
                        tick_block_id,
                        2,
                        TickPriority::Normal,
                    ),
                    ScheduleResult::Duplicate,
                    "unpacked pending tick must still block duplicate schedules before unpack"
                );

                // Transfer the far region into a worker via region_topology (carve_into -> lend_region).
                let mut born = a.region_topology().born.into_iter().next().unwrap();
                let chunks = chunks_of(&born.game);
                assert!(chunks.contains(&lend_chunk));
                assert!(chunks.contains(&return_chunk));

                // Server observes departure before landing.
                a.sync_tick_chunks();
                assert!(a.block_ticks.blocks.chunk(lend_chunk).is_none());
                assert!(a.block_ticks.blocks.chunk(return_chunk).is_none());

                // On the worker while both chunks remain FULL (unlit), pending ticks stay unpacked.
                born.game.world.game_time = 100;
                born.game.update_chunk_tickets();
                born.game.sync_tick_chunks();
                born.game.start_ticking_chunks();
                assert!(born.game.block_ticks.has_pending(lend_chunk));
                assert!(born.game.block_ticks.has_pending(return_chunk));

                // Promote only lend_key to ticking on the worker: its pending tick must unpack,
                // run, and free the position for future schedules.
                born.game.world.chunks.mutate_chunk(lend_key, |c| {
                    Arc::make_mut(c).lit = true;
                });
                assert!(crate::game::ticking_chunk(
                    &born.game.world,
                    lend_key.0,
                    lend_key.1
                ));
                assert!(
                    born.game
                        .tickets
                        .levels()
                        .loaded_ticking(lend_key.0, lend_key.1)
                );
                born.game.sync_tick_chunks();
                born.game.start_ticking_chunks();
                assert!(
                    !born.game.block_ticks.has_pending(lend_chunk),
                    "lend_region must preserve waiting registration so pending ticks unpack"
                );
                assert!(
                    born.game.block_ticks.has_pending(return_chunk),
                    "non-ticking chunk must stay unpacked until it becomes ticking"
                );

                let mut ran = Vec::new();
                born.game
                    .block_ticks
                    .blocks
                    .tick(100, 100, |_| true, |_, t| ran.push((t.pos, t.trigger_tick)))
                    .unwrap();
                assert_eq!(ran, vec![(lend_block, 100)]);
                assert_eq!(
                    born.game.block_ticks.schedule_block(
                        101,
                        lend_block,
                        tick_block_id,
                        2,
                        TickPriority::Normal,
                    ),
                    ScheduleResult::Added,
                    "scheduling at the unpacked position must succeed instead of returning Duplicate"
                );
                let mut ran_rescheduled = Vec::new();
                born.game
                    .block_ticks
                    .blocks
                    .tick(
                        103,
                        100,
                        |_| true,
                        |_, t| {
                            ran_rescheduled.push((t.pos, t.trigger_tick));
                        },
                    )
                    .unwrap();
                assert_eq!(ran_rescheduled, vec![(lend_block, 103)]);

                // Return the worker's chunks back via take_region_back with return_chunk still
                // holding unpacked pending ticks.
                a.take_region_back(&mut born.game, &chunks);
                assert!(a.block_ticks.has_pending(return_chunk));

                // Still unlit on the server: must remain unpacked across sync + start_ticking.
                a.world.game_time = 200;
                a.sync_tick_chunks();
                a.start_ticking_chunks();
                assert!(a.block_ticks.has_pending(return_chunk));

                // Now promote return_key to ticking on the server: its pending tick must unpack,
                // run, and allow subsequent schedules at the same position.
                a.world.chunks.mutate_chunk(return_key, |c| {
                    Arc::make_mut(c).lit = true;
                });
                assert!(a.streaming.set_forced(return_key.0, return_key.1, true));
                a.update_chunk_tickets();
                assert!(crate::game::ticking_chunk(
                    &a.world,
                    return_key.0,
                    return_key.1
                ));
                assert!(
                    a.tickets
                        .levels()
                        .loaded_ticking(return_key.0, return_key.1)
                );
                a.sync_tick_chunks();
                a.start_ticking_chunks();
                assert!(
                    !a.block_ticks.has_pending(return_chunk),
                    "take_region_back must preserve waiting registration so pending ticks unpack"
                );

                let mut ran_back = Vec::new();
                a.block_ticks
                    .blocks
                    .tick(
                        200,
                        100,
                        |_| true,
                        |_, t| {
                            ran_back.push((t.pos, t.trigger_tick));
                        },
                    )
                    .unwrap();
                assert_eq!(ran_back, vec![(return_block, 200)]);
                assert_eq!(
                    a.block_ticks.schedule_block(
                        201,
                        return_block,
                        tick_block_id,
                        2,
                        TickPriority::Normal,
                    ),
                    ScheduleResult::Added,
                    "scheduling after take_region_back unpack must succeed instead of returning Duplicate"
                );
            });
        });
    }

    #[test]
    fn drain_reaper_waits_for_queued_off_thread_drops() {
        struct DropSignal(Arc<AtomicBool>);
        impl Drop for DropSignal {
            fn drop(&mut self) {
                std::thread::sleep(std::time::Duration::from_millis(15));
                self.0.store(true, Ordering::Release);
            }
        }
        let dropped = Arc::new(AtomicBool::new(false));
        drop_off_thread(DropSignal(Arc::clone(&dropped)));
        drain_reaper();
        assert!(dropped.load(Ordering::Acquire));
    }
}

//! Work that crosses regions: the task queues, and the questions one region asks another.
//!
//! A region never reaches into another region's game. What it needs done there it sends as a task, and the owner
//! runs it at the start of its next tick, on its own thread, as Folia's schedulers do:
//!
//! - a **region queue** (one per [`RegionId`](super::region_map::RegionId); [`SERVER`] is the server thread's own
//!   game): what is for the region and not for one thing in it;
//! - an **entity queue** (one per entity UUID): follows the entity wherever it goes. The queue is not kept in
//!   any region, so a region that hands the entity to another, or merges into it, takes nothing with it and
//!   loses nothing: whichever game holds the entity at its next tick runs the task. A task whose entity is gone
//!   for good (it left the server, or died) runs its `retired` half instead, on the server thread.
//!
//! What crosses with its own kind of cargo has a queue of its own per region: entity parcels, players, portal
//! arrivals (region_arrivals.rs). A region that merged into another, or is gone, is remembered for a while
//! ([`Tasks::goes_to`]): what is sent to it goes to the one that took its place. The sender asks while it holds the
//! queue's lock, and [`Tasks::merge_region`] holds the locks of all of them while it moves what waits in them and notes
//! the merge, so nothing is left in the queue of a region that no longer takes from it. Lock order: the queues as
//! [`Tasks::merge_region`] takes them (everything else holds one at a time), then the note of merged regions. The
//! commands on their way ([`Spread`]) have locks of their own, which come before all of these: the regions that tick,
//! those just born, the list of commands, then one command's.
//!
//! A task is a closure over the owner's [`Game`]. It may queue more tasks, send an answer back through a channel
//! it captured, or hand a player to another region ([`HandOff`], delivered by `region_handoff.rs`).
//!
//! A region the watchdog let go may still finish the tick it hung in. Whoever queues or takes something names the
//! mark of its game (`abandoned`), which is read under the queue's lock: the mark comes before the let-go region's
//! queues are moved on, so nothing it does later reaches a live game, and what it holds is dropped with it.
use super::region_map::RegionId;
use super::{Dim, Game};
use horizon_client::command::args::Selector;
use horizon_core::fast_hash::FxHashMap;
use std::collections::VecDeque;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

/// The region queue of the server thread's own game: what no region owns.
pub(super) const SERVER: RegionId = 0;

/// Server ticks an entity's task waits for its owner before it is retired: a player who left, an entity that
/// died or sits in a level nobody holds. Five seconds, in which every region goes on: a region that hangs, or the one
/// that takes its place, may still have the entity ([`Tasks::waited`]).
const ENTITY_TASK_TICKS: u64 = 100;

/// Server ticks a question to another region may take before it is taken as unanswered.
const QUESTION_TICKS: u64 = 100;

/// Server ticks a command that ran in several regions waits for the regions' answers before it tells what it has:
/// a region that does not answer (it merged, or came home, or lags far behind) is not waited for longer.
const GATHER_TICKS: u64 = 40;

/// How long a merged region is remembered. A sender looks an owner up and sends in the same tick, and a region whose
/// tick runs for longer than [`hang_limit`](super::region_cell::hang_limit) is let go, so this is far more than any
/// sender can need.
const MERGED_FOR: Duration = Duration::from_secs(600);

/// [`MERGED_FOR`], or longer where a server allows its regions longer ticks.
fn merges_kept_for() -> Duration {
    MERGED_FOR.max(super::region_cell::hang_limit() * 2)
}

/// What a task does with its owner's game.
pub(super) type Work = Box<dyn for<'a, 'b> FnOnce(&'a mut Game<'b>) + Send + 'static>;

/// One queued task: what to run, and what to run instead when its owner is gone.
pub(super) struct Task {
    run: Work,
    retired: Option<Work>,
    /// [`Tasks::waited`] when it was queued.
    since: u64,
}

/// What one region made of a command that ran in several (game/administration/commands/region_scatter.rs): whether
/// it did anything, and what it told the person who typed it.
#[derive(Default)]
pub(super) struct Outcome {
    pub ok: bool,
    pub lines: Vec<horizon_client::text::Text>,
    /// The command's result there (what `execute store result` stores), added up over the regions.
    pub result: i32,
    /// The answers the region that ran it is still owed by the games it sent the command on to (a command routed
    /// to the server's game that reaches players in regions): the gather waits for them too.
    pub more: Vec<(std::sync::mpsc::Receiver<Outcome>, usize)>,
}

/// One command on its way to several games (region_scatter.rs): where it was typed, where it was sent, and which
/// have run it. A merge of two regions waits while one of them has run it and the other has not, or the survivor
/// would run it again on the entities that already had it.
///
/// For players it counts player by player, as they change games meanwhile: each has it once. It reaches them in the
/// game that runs it while it has them, or goes after them ([`Tasks::send_after`]).
pub(super) struct Spread {
    origin: RegionId,
    targets: Mutex<Vec<RegionId>>,
    ran: Mutex<Vec<RegionId>>,
    players: Mutex<Option<Players>>,
    /// Makes the task again, for a player or for a region.
    again: std::sync::OnceLock<Again>,
    /// The tasks made again, by number, each with its answer: the next game that runs it waits for them too.
    more: Mutex<Vec<(u64, std::sync::mpsc::Receiver<Outcome>)>>,
    made: AtomicU64,
}

/// The players a command on its way may be for.
struct Players {
    /// Those it has reached, or goes after.
    reached: Vec<u128>,
    /// Those who were on the server when it was sent. None if it is sent to the players it names: it goes after no
    /// other.
    everybody: Option<Vec<u128>>,
}

type Again = Box<
    dyn Fn(Option<u128>, u64) -> Option<(Work, std::sync::mpsc::Receiver<Outcome>)> + Send + Sync,
>;

impl Spread {
    pub(super) fn new(origin: RegionId) -> Self {
        Spread {
            origin,
            targets: Mutex::default(),
            ran: Mutex::default(),
            players: Mutex::default(),
            again: std::sync::OnceLock::new(),
            more: Mutex::default(),
            made: AtomicU64::new(0),
        }
    }
    pub(super) fn set_again(&self, again: Again) {
        let _ = self.again.set(again);
    }
    /// It may be for players: those `here` have it from the game that sends it.
    pub(super) fn for_players(&self, here: Vec<u128>, everybody: Option<Vec<u128>>) {
        *lock(&self.players) = Some(Players {
            reached: here,
            everybody,
        });
    }
    /// A game that has the players `here` runs it: those it reaches now. None when it isn't for players. In a game that
    /// `ran` it before, who came to the server later is none of them.
    pub(super) fn reach(&self, here: impl Iterator<Item = u128>, ran: bool) -> Option<Vec<u128>> {
        let mut players = lock(&self.players);
        let Players { reached, everybody } = players.as_mut()?;
        let late = |uuid: &u128| ran && everybody.as_ref().is_some_and(|all| !all.contains(uuid));
        let new: Vec<u128> = here
            .filter(|uuid| !reached.contains(uuid) && !late(uuid))
            .collect();
        reached.extend(&new);
        Some(new)
    }
    /// Goes after the player with `send`, if they have not had it: only once, and not if that fails.
    fn goes_after(&self, uuid: u128, send: impl FnOnce() -> bool) {
        let mut players = lock(&self.players);
        let Some(players) = players.as_mut() else {
            return;
        };
        let after = (players.everybody.iter().flatten()).any(|&all| all == uuid)
            && !players.reached.contains(&uuid);
        if after && send() {
            players.reached.push(uuid);
        }
    }
    /// What the games it went on to are to answer. A task made again (`made`) asks only for those made after it: its
    /// own and the ones before are for who runs the command it was made from.
    pub(super) fn take_more(
        &self,
        made: Option<u64>,
    ) -> Vec<(std::sync::mpsc::Receiver<Outcome>, usize)> {
        let mut more = lock(&self.more);
        let all = std::mem::take(&mut *more).into_iter();
        let (later, others): (Vec<_>, Vec<_>) = all.partition(|(id, _)| Some(*id) > made);
        *more = others;
        later.into_iter().map(|(_, answer)| (answer, 1)).collect()
    }
    fn make_again(&self, player: Option<u128>) -> Option<Work> {
        let made = self.made.fetch_add(1, Ordering::Relaxed);
        let (work, answer) = self.again.get()?(player, made)?;
        lock(&self.more).push((made, answer));
        Some(work)
    }
    /// The game `id` has run the command.
    pub(super) fn ran_in(&self, id: RegionId) {
        lock(&self.ran).push(id);
    }
    fn has_run(&self, id: RegionId) -> bool {
        id == self.origin || lock(&self.ran).contains(&id)
    }
    fn waits_in(&self, id: RegionId) -> bool {
        lock(&self.targets).contains(&id) && !lock(&self.ran).contains(&id)
    }
}

/// What a command that ran in several regions tells in the end, from every region's [`Outcome`]: the lines of the
/// regions where it did something, or, where it did nothing anywhere, those of the region that was asked first.
pub(super) fn merged_lines(local: Outcome, got: Vec<Outcome>) -> Vec<horizon_client::text::Text> {
    if local.ok || got.iter().any(|o| o.ok) {
        std::iter::once(local)
            .chain(got)
            .filter(|o| o.ok)
            .flat_map(|o| o.lines)
            .collect()
    } else if local.lines.is_empty() {
        got.into_iter()
            .find(|o| !o.lines.is_empty())
            .map(|o| o.lines)
            .unwrap_or_default()
    } else {
        local.lines
    }
}

/// How a held command ends: with its own region's outcome and every other region's that came in time.
pub(super) type Finish =
    Box<dyn for<'a, 'b> FnOnce(&'a mut Game<'b>, Outcome, Vec<Outcome>) + Send + 'static>;

/// A command that ran in several regions, waiting for their answers.
pub(super) struct Gather {
    /// The channels the regions answer on, and how many answers each still owes.
    pub parts: Vec<(std::sync::mpsc::Receiver<Outcome>, usize)>,
    got: Vec<Outcome>,
    since: u64,
    local: Outcome,
    finish: Finish,
}

/// A player on their way to the region that holds `arrival`'s place.
pub(super) struct HandOff {
    pub kit: super::lan::PlayerKit,
    /// The level the player left.
    pub from: Dim,
    pub arrival: Arrival,
    /// A trip through a portal into another level the player began in a region: the server's game makes it
    /// (`start_server_trip`), from the player's place in `from`.
    pub trip: Option<PortalTrip>,
    /// A dead player whose respawn point is in another level: the server thread's game respawns them there, in
    /// the level they died in (`arrival` is where they lie).
    pub respawn: bool,
}

/// A player transferred directly from one region to another within the same level.
/// Kept separate from opaque region task closures so shutdown, spent checks, and merges can
/// inspect or drain them without losing the player's sole live [`PlayerKit`].
pub(super) struct PlayerTransfer {
    pub kit: super::lan::PlayerKit,
    pub arrival: Arrival,
}

/// A player's trip through a nether or end portal, handed from a region to the server thread.
#[derive(Clone, Copy, Debug)]
pub(super) struct PortalTrip {
    pub target: Dim,
    pub plan: Option<super::nether_portal::Plan>,
    pub credits_respawn: bool,
    /// Out of the End: the player's own point, which the trip takes them to.
    pub respawn: Option<super::respawn_anchor::RespawnConfig>,
}

/// An End gateway's jump a region began for a player whose exit is not in its own ground. The player is handed off
/// to the place the jump lands ([`Game::teleport_player_task`]); the game that holds them there makes the jump's
/// trip from this note (`Game::adopt_gateway_trips`: it finds or builds the exit once its chunks have loaded).
#[derive(Clone, Copy, Debug)]
pub(super) struct GatewayHandoff {
    pub conn: u32,
    pub dim: Dim,
    pub job: super::end::GatewayJob,
    pub destination: [f64; 3],
    /// Where the player stood when they entered the gateway.
    pub origin: [f64; 3],
    /// The server tick it was noted in: a note for a player who left before arriving is dropped.
    pub since: u64,
}

/// How many server ticks a gateway note waits for its player to arrive.
const GATEWAY_NOTE_TICKS: u64 = 1200;

/// Where a handed-off player appears: a place in a level, with the rotation they keep (None: their own).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Arrival {
    pub dim: Dim,
    pub position: [f64; 3],
    pub rotation: Option<[f32; 2]>,
    /// The player keeps their motion and look, as an End gateway's jump keeps them (`Relative.DELTA` and
    /// `Relative.ROTATION`); every other arrival leaves them still.
    pub keep_motion: bool,
}

/// Every queue of a server, shared by all its games.
#[derive(Default)]
pub(super) struct Tasks {
    pub(super) profile: std::sync::Arc<horizon_client::server_perf::RegionFeed>,
    regions: Mutex<FxHashMap<RegionId, VecDeque<Task>>>,
    /// Crossing entity parcels queued for each region (oldest first), kept separate from opaque
    /// task closures so terminal stops, spent checks, and watchdog recovery can drain them safely.
    parcels: Mutex<FxHashMap<RegionId, VecDeque<super::region_entities::Parcel>>>,
    /// Direct same-level player transfers queued for each region (oldest first), kept separate
    /// from opaque task closures so shutdown and spent checks never strand a player's sole live kit.
    transfers: Mutex<FxHashMap<RegionId, VecDeque<PlayerTransfer>>>,
    /// The entities on their way through a portal, with their queues.
    pub(super) arrivals: super::region_arrivals::ArrivalList,
    /// The regions that are gone, with the one that took their place and since when.
    merged: Mutex<FxHashMap<RegionId, (RegionId, Instant)>>,
    entities: Mutex<FxHashMap<u128, VecDeque<Task>>>,
    /// Players handed off by a region's task, for the server thread to deliver at a tick boundary.
    handoffs: Mutex<Vec<HandOff>>,
    /// End gateway jumps handed off with a player, for the game that holds them at the exit to finish.
    gateways: Mutex<Vec<GatewayHandoff>>,
    /// Entity tasks queued: a tick with none does not look at who its game holds.
    queued: AtomicUsize,
    /// Server ticks so far.
    clock: AtomicU64,
    /// Server ticks so far without those in which a region hung (for the age of a task).
    waited: AtomicU64,
    /// The regions that tick on a thread of their own this tick (the server thread's game, [`SERVER`], besides),
    /// as the server thread last counted them: where a command that reaches every region sends its tasks.
    live: Mutex<Vec<RegionId>>,
    /// Commands that ran in several regions and wait for their answers (the server thread tells them).
    gathers: Mutex<Vec<Gather>>,
    /// Numbers a command that ran in several regions, so a game that gets its task twice runs it once.
    scatters: AtomicU64,
    /// Numbers the sidebars mods send, so one that follows its player to another game and finds a later one
    /// there is dropped.
    sidebars: AtomicU64,
    /// The commands on their way to several games that some game may still run.
    spreads: Mutex<Vec<std::sync::Weak<Spread>>>,
    /// The regions that split off another one (the second) and that `live` counts before the server's thread knows
    /// them.
    born: Mutex<Vec<(RegionId, RegionId)>>,
    /// Each level's map of who owns which section, while its regions tick on their own threads: where a command
    /// on a place runs (`owner`).
    maps: Mutex<FxHashMap<Dim, std::sync::Arc<super::regions::SetShared>>>,
    /// What a test does between a teleport's look at who owns the place and the player's hand-over to it, once.
    #[cfg(test)]
    pub(super) before_hand_over: Mutex<Option<Box<dyn FnOnce() + Send>>>,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Whether the watchdog let the asking game go. Read under the lock of what it is about to change.
pub(super) fn let_go(abandoned: Option<&AtomicBool>) -> bool {
    abandoned.is_some_and(|a| a.load(Ordering::Acquire))
}

/// What waits in `queues` for `region` now, oldest first. Each is taken only as it is asked for, so what is still queued
/// when the watchdog lets the asking game go (`abandoned`), or its tick fails, is left to the game that goes on with it.
/// What is queued meanwhile waits for the next call.
fn take<'a, T>(
    queues: &'a Mutex<FxHashMap<RegionId, VecDeque<T>>>,
    region: RegionId,
    abandoned: Option<&'a AtomicBool>,
) -> impl Iterator<Item = T> + 'a {
    let waiting = lock(queues).get(&region).map_or(0, VecDeque::len);
    (0..waiting).map_while(move |_| take_first(&mut lock(queues), region, abandoned))
}

/// The oldest of what `queues` holds for `key`, with their lock held. None once the watchdog let the asking game go.
fn take_first<K: Copy + Eq + std::hash::Hash, T>(
    queues: &mut FxHashMap<K, VecDeque<T>>,
    key: K,
    abandoned: Option<&AtomicBool>,
) -> Option<T> {
    if let_go(abandoned) {
        return None;
    }
    let queue = queues.get_mut(&key)?;
    let first = queue.pop_front();
    if queue.is_empty() {
        queues.remove(&key);
    }
    first
}

impl Tasks {
    /// A task for `region`: it runs at that region's next tick.
    pub(super) fn region(
        &self,
        region: RegionId,
        run: impl for<'a, 'b> FnOnce(&'a mut Game<'b>) + Send + 'static,
        abandoned: Option<&AtomicBool>,
    ) {
        let task = Task {
            run: Box::new(run),
            retired: None,
            since: self.waited.load(Ordering::Relaxed),
        };
        let mut regions = lock(&self.regions);
        if !let_go(abandoned) {
            (regions.entry(self.goes_to(region)))
                .or_default()
                .push_back(task);
        }
    }

    /// A task for the entity with `uuid`: it runs at the next tick of the game that holds it, whichever that is
    /// by then. `retired` runs instead, on the server thread, when no game holds the entity for good.
    pub(super) fn entity(
        &self,
        uuid: u128,
        run: impl for<'a, 'b> FnOnce(&'a mut Game<'b>) + Send + 'static,
        retired: Option<Work>,
        abandoned: Option<&AtomicBool>,
    ) {
        self.queue_entity(uuid, Box::new(run), retired, abandoned);
    }

    /// Whether it was queued: not by a region that the watchdog let go.
    fn queue_entity(
        &self,
        uuid: u128,
        run: Work,
        retired: Option<Work>,
        abandoned: Option<&AtomicBool>,
    ) -> bool {
        let task = Task {
            run,
            retired,
            since: self.waited.load(Ordering::Relaxed),
        };
        let mut entities = lock(&self.entities);
        if let_go(abandoned) {
            return false;
        }
        entities.entry(uuid).or_default().push_back(task);
        self.queued.fetch_add(1, Ordering::Relaxed);
        true
    }

    /// The region's queued tasks, oldest first.
    ///
    /// This and the takes below leave a region's queue to the one that goes on with it once the region was let go
    /// (`abandoned`).
    pub(super) fn take_region<'a>(
        &'a self,
        region: RegionId,
        abandoned: Option<&'a AtomicBool>,
    ) -> impl Iterator<Item = Task> + 'a {
        take(&self.regions, region, abandoned)
    }

    /// The next sidebar's number, from 1.
    pub(super) fn next_sidebar(&self) -> u64 {
        self.sidebars.fetch_add(1, Ordering::Relaxed) + 1
    }

    /// Whether any entity has a task queued.
    pub(super) fn has_entity_tasks(&self) -> bool {
        self.queued.load(Ordering::Relaxed) > 0
    }

    /// The entities with tasks queued that `holds` says the asking game holds, and how many each has.
    pub(super) fn held_with_tasks(&self, holds: impl Fn(u128) -> bool) -> Vec<(u128, usize)> {
        (lock(&self.entities).iter())
            .filter(|&(&uuid, _)| holds(uuid))
            .map(|(&uuid, queue)| (uuid, queue.len()))
            .collect()
    }

    /// The oldest task of the entity `uuid`, for the game that holds it.
    pub(super) fn take_entity(&self, uuid: u128, abandoned: Option<&AtomicBool>) -> Option<Task> {
        let task = take_first(&mut lock(&self.entities), uuid, abandoned)?;
        self.queued.fetch_sub(1, Ordering::Relaxed);
        Some(task)
    }

    /// Queues an entity crossing parcel for `region`.
    pub(super) fn parcel(
        &self,
        region: RegionId,
        parcel: super::region_entities::Parcel,
        abandoned: Option<&AtomicBool>,
    ) {
        let mut parcels = lock(&self.parcels);
        if !let_go(abandoned) {
            (parcels.entry(self.goes_to(region)))
                .or_default()
                .push_back(parcel);
        }
    }

    /// Takes every crossing parcel queued for `region`, oldest first.
    pub(super) fn take_parcels<'a>(
        &'a self,
        region: RegionId,
        abandoned: Option<&'a AtomicBool>,
    ) -> impl Iterator<Item = super::region_entities::Parcel> + 'a {
        take(&self.parcels, region, abandoned)
    }

    /// Whether `region` has any crossing parcel waiting in its queue.
    pub(super) fn has_parcels(&self, region: RegionId) -> bool {
        lock(&self.parcels)
            .get(&region)
            .is_some_and(|q| !q.is_empty())
    }

    /// Queues a direct same-level player transfer for `region`.
    pub(super) fn transfer_player(
        &self,
        region: RegionId,
        kit: super::lan::PlayerKit,
        arrival: Arrival,
        abandoned: Option<&AtomicBool>,
    ) -> bool {
        let mut transfers = lock(&self.transfers);
        if let_go(abandoned) {
            return false;
        }
        let uuid = kit.guest.uuid;
        (transfers.entry(self.goes_to(region)))
            .or_default()
            .push_back(PlayerTransfer { kit, arrival });
        drop(transfers);
        self.send_after(&[uuid], abandoned);
        true
    }

    /// Takes every player transfer queued for `region`, oldest first.
    pub(super) fn take_transfers<'a>(
        &'a self,
        region: RegionId,
        abandoned: Option<&'a AtomicBool>,
    ) -> impl Iterator<Item = PlayerTransfer> + 'a {
        take(&self.transfers, region, abandoned)
    }

    /// Queues portal arrivals for `region`.
    pub(super) fn send_arrivals(
        &self,
        region: RegionId,
        parcel: super::nether_portal::ArrivalParcel,
    ) {
        self.arrivals.send(parcel, || self.goes_to(region));
    }

    /// Whether `region` has any player transfer waiting in its queue.
    pub(super) fn has_transfers(&self, region: RegionId) -> bool {
        lock(&self.transfers)
            .get(&region)
            .is_some_and(|q| !q.is_empty())
    }

    /// Drains every queued direct player transfer across all regions (for server shutdown).
    pub(super) fn take_all_transfers(&self) -> Vec<(RegionId, PlayerTransfer)> {
        let mut out = Vec::new();
        for (region, list) in lock(&self.transfers).drain() {
            for transfer in list {
                out.push((region, transfer));
            }
        }
        out
    }

    /// The region that takes what is sent to `region`: itself, or the one it merged into. Asked with the lock of the
    /// queue it is for held.
    fn goes_to(&self, region: RegionId) -> RegionId {
        lock(&self.merged).get(&region).map_or(region, |m| m.0)
    }

    /// Notes that `to` takes the place of `from`, and forgets the notes older than [`MERGED_FOR`].
    fn note_merged(&self, from: RegionId, to: RegionId, now: Instant) {
        let kept = merges_kept_for();
        let mut merged = lock(&self.merged);
        merged.retain(|_, (_, since)| now.saturating_duration_since(*since) < kept);
        // What went to `from` goes straight on.
        for (target, _) in merged.values_mut() {
            if *target == from {
                *target = to;
            }
        }
        merged.insert(from, (to, now));
    }

    /// The queues of `from` are `to`'s: the region merged into it, or is gone. What is sent to `from` after this
    /// goes to `to` as well. All of it happens under the locks of the queues, so nothing gets in front of what waited
    /// longer, and nothing is left in a queue nobody takes from.
    pub(super) fn merge_region(&self, from: RegionId, to: RegionId) {
        let mut live = lock(&self.live);
        live.retain(|id| *id != from);
        lock(&self.born).retain(|(id, _)| *id != from);
        for spread in self.open_spreads() {
            if spread.waits_in(from) {
                lock(&spread.targets).push(to);
            } else if spread.has_run(from) && !spread.waits_in(to) {
                spread.ran_in(to);
            }
        }
        drop(live);
        let mut regions = lock(&self.regions);
        let mut parcels = lock(&self.parcels);
        let mut transfers = lock(&self.transfers);
        if let Some(mut queue) = regions.remove(&from) {
            regions.entry(to).or_default().append(&mut queue);
        }
        if let Some(mut queue) = parcels.remove(&from) {
            parcels.entry(to).or_default().append(&mut queue);
        }
        if let Some(mut queue) = transfers.remove(&from) {
            transfers.entry(to).or_default().append(&mut queue);
        }
        let note = || self.note_merged(from, to, Instant::now());
        self.arrivals.merge(from, to, note);
    }

    /// The entity tasks nobody has run in [`ENTITY_TASK_TICKS`]: their owner is gone.
    pub(super) fn expired(&self) -> Vec<Task> {
        let now = self.waited.load(Ordering::Relaxed);
        let mut out = Vec::new();
        let mut entities = lock(&self.entities);
        entities.retain(|_, queue| {
            while queue
                .front()
                .is_some_and(|t| now.saturating_sub(t.since) >= ENTITY_TASK_TICKS)
            {
                out.extend(queue.pop_front());
            }
            !queue.is_empty()
        });
        self.queued.fetch_sub(out.len(), Ordering::Relaxed);
        out
    }

    /// How many tasks wait in the regions' queues, the server's and those of entities.
    pub(super) fn tasks_left(&self) -> usize {
        let regions: usize = lock(&self.regions).values().map(VecDeque::len).sum();
        regions
            + lock(&self.entities)
                .values()
                .map(VecDeque::len)
                .sum::<usize>()
    }

    /// The entities with tasks that nobody has run, and how many.
    pub(super) fn entity_tasks_left(&self) -> Vec<(u128, usize)> {
        let entities = lock(&self.entities);
        entities.iter().map(|(&uuid, q)| (uuid, q.len())).collect()
    }

    /// How many tasks wait in the queue of `region`.
    #[cfg(test)]
    pub(super) fn region_len(&self, region: RegionId) -> usize {
        lock(&self.regions).get(&region).map_or(0, VecDeque::len)
    }

    /// How many tasks wait in the queue of the entity `uuid`.
    #[cfg(test)]
    pub(super) fn entity_len(&self, uuid: u128) -> usize {
        lock(&self.entities).get(&uuid).map_or(0, VecDeque::len)
    }

    /// The regions ticking on their own threads, as of the server thread's last count.
    pub(super) fn set_live(&self, ids: Vec<RegionId>) {
        let mut live = lock(&self.live);
        let mut born = lock(&self.born);
        // One the server's thread has not been given yet.
        born.retain(|(id, _)| !ids.contains(id));
        *live = ids;
        live.extend(born.iter().map(|(id, _)| id));
    }

    /// The regions that split off `from`, which the watchdog let go, and that the server's thread has not been given.
    pub(super) fn born_of(&self, from: RegionId) -> Vec<RegionId> {
        // One that `region_born` is adding now is among them: it read the mark before.
        let _live = lock(&self.live);
        let born = lock(&self.born);
        (born.iter().filter(|(_, of)| *of == from))
            .map(|(id, _)| *id)
            .collect()
    }

    /// The regions ticking on their own threads.
    pub(super) fn live(&self) -> Vec<RegionId> {
        lock(&self.live).clone()
    }

    /// Whether any region ticks on a thread of its own: a command has other games to look in.
    pub(super) fn any_live(&self) -> bool {
        !lock(&self.live).is_empty()
    }

    /// A number for a command that runs in several regions.
    pub(super) fn next_scatter(&self) -> u64 {
        self.scatters.fetch_add(1, Ordering::Relaxed) + 1
    }

    /// Sends a command to the games `to`, or to every one: where it goes. Kept while some task holds it.
    pub(super) fn spread(
        &self,
        spread: &std::sync::Arc<Spread>,
        to: Option<Vec<RegionId>>,
    ) -> Vec<RegionId> {
        // No region splits off in between (`region_born`).
        let live = lock(&self.live);
        let mut ids = to.unwrap_or_else(|| live.iter().copied().chain([SERVER]).collect());
        ids.retain(|id| *id != spread.origin);
        ids.sort_unstable();
        ids.dedup();
        lock(&spread.targets).clone_from(&ids);
        let mut all = lock(&self.spreads);
        all.retain(|w| w.strong_count() > 0);
        all.push(std::sync::Arc::downgrade(spread));
        ids
    }

    /// The commands on their way that some game may still run.
    fn open_spreads(&self) -> Vec<std::sync::Arc<Spread>> {
        (lock(&self.spreads).iter())
            .filter_map(std::sync::Weak::upgrade)
            .collect()
    }

    /// These players change games: the commands that have not reached them yet go after them, wherever they are by
    /// then. The game that has them next may have run them already.
    pub(super) fn send_after(&self, players: &[u128], abandoned: Option<&AtomicBool>) {
        if players.is_empty() {
            return;
        }
        for spread in self.open_spreads() {
            for &uuid in players {
                spread.goes_after(uuid, || {
                    (spread.make_again(Some(uuid)))
                        .is_some_and(|work| self.queue_entity(uuid, work, None, abandoned))
                });
            }
        }
    }

    /// The players on their way from one game to another.
    pub(super) fn on_the_way(&self) -> Vec<u128> {
        let transfers = lock(&self.transfers);
        let mut players: Vec<u128> = (transfers.values().flatten())
            .map(|t| t.kit.guest.uuid)
            .collect();
        drop(transfers);
        players.extend(lock(&self.handoffs).iter().map(|h| h.kit.guest.uuid));
        players
    }

    /// The region `id` has split off the game `from`: what that one has run for other games, it has too, and what
    /// waits there waits for both. Not if the watchdog let that game go: nobody is given the new one then.
    pub(super) fn region_born(&self, id: RegionId, from: RegionId, abandoned: Option<&AtomicBool>) {
        let mut live = lock(&self.live);
        if let_go(abandoned) {
            return;
        }
        live.push(id);
        lock(&self.born).push((id, from));
        for spread in self.open_spreads() {
            if spread.has_run(from) {
                spread.ran_in(id);
            } else if spread.waits_in(from)
                && let Some(work) = spread.make_again(None)
            {
                lock(&spread.targets).push(id);
                self.region(id, work, abandoned);
            }
        }
    }

    /// Whether merging regions `a` and `b` now would run a command twice for some entity: one of them has run it,
    /// the other has it queued still.
    pub(super) fn merge_would_repeat(&self, a: RegionId, b: RegionId) -> bool {
        let mut all = lock(&self.spreads);
        all.retain(|w| w.strong_count() > 0);
        all.iter()
            .filter_map(std::sync::Weak::upgrade)
            .any(|s| (s.has_run(a) && s.waits_in(b)) || (s.has_run(b) && s.waits_in(a)))
    }

    /// The map of the level `dim`'s regions (None: its regions are home, or it has none).
    pub(super) fn set_level_map(
        &self,
        dim: Dim,
        shared: Option<std::sync::Arc<super::regions::SetShared>>,
    ) {
        let mut maps = lock(&self.maps);
        match shared {
            Some(s) => {
                maps.insert(dim, s);
            }
            None => {
                maps.remove(&dim);
            }
        }
    }

    /// The level whose regions share `shared` has none out any more.
    pub(super) fn forget_level_map(&self, shared: &std::sync::Arc<super::regions::SetShared>) {
        lock(&self.maps).retain(|_, s| !std::sync::Arc::ptr_eq(s, shared));
    }

    /// The game that owns the chunk `chunk` of the level `dim`: the region that holds it, or [`SERVER`] for the
    /// ground no region owns (and every chunk of a level with no region out).
    pub(super) fn owner(&self, dim: Dim, chunk: (i32, i32)) -> RegionId {
        let maps = lock(&self.maps);
        let Some(shared) = maps.get(&dim) else {
            return SERVER;
        };
        if shared.server_owns(chunk) || shared.server_holds(chunk) {
            return SERVER;
        }
        shared.map.owner_of_chunk(chunk).map_or(SERVER, |o| o.id)
    }

    /// A command that ran in several regions waits for what they answer.
    pub(super) fn gather(
        &self,
        parts: Vec<(std::sync::mpsc::Receiver<Outcome>, usize)>,
        local: Outcome,
        finish: Finish,
        abandoned: Option<&AtomicBool>,
    ) {
        let since = self.now();
        let mut gathers = lock(&self.gathers);
        if !let_go(abandoned) {
            gathers.push(Gather {
                parts,
                got: Vec::new(),
                since,
                local,
                finish,
            });
        }
    }

    pub(in crate::game) fn pending_gathers_len(&self) -> usize {
        lock(&self.gathers).len()
    }

    /// The gathered commands that have every answer, or have waited long enough, with what came in.
    fn finished_gathers(&self) -> Vec<(Finish, Outcome, Vec<Outcome>)> {
        let now = self.now();
        let mut gathers = lock(&self.gathers);
        if gathers.is_empty() {
            return Vec::new();
        }
        let mut done = Vec::new();
        let mut waiting = Vec::new();
        for mut g in gathers.drain(..) {
            let mut owed = 0;
            // An answer may bring channels of its own: the games its region sent the command on to.
            let mut k = 0;
            while k < g.parts.len() {
                loop {
                    match g.parts[k].0.try_recv() {
                        Ok(mut o) => {
                            g.parts[k].1 = g.parts[k].1.saturating_sub(1);
                            g.parts.append(&mut o.more);
                            g.got.push(o);
                        }
                        Err(std::sync::mpsc::TryRecvError::Empty) => break,
                        // Whoever was to answer is gone.
                        Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                            g.parts[k].1 = 0;
                            break;
                        }
                    }
                }
                owed += g.parts[k].1;
                k += 1;
            }
            if owed == 0 || now.saturating_sub(g.since) >= GATHER_TICKS {
                done.push((g.finish, g.local, g.got));
            } else {
                waiting.push(g);
            }
        }
        *gathers = waiting;
        done
    }

    /// One more server tick has begun. `hung`: a region has been in one tick for a while.
    pub(super) fn tick(&self, hung: bool) {
        self.clock.fetch_add(1, Ordering::Relaxed);
        if !hung {
            self.waited.fetch_add(1, Ordering::Relaxed);
        }
    }

    pub(super) fn now(&self) -> u64 {
        self.clock.load(Ordering::Relaxed)
    }

    /// A player a region's task handed off.
    pub(super) fn hand_off(&self, hand_off: HandOff, abandoned: Option<&AtomicBool>) -> bool {
        let mut handoffs = lock(&self.handoffs);
        if let_go(abandoned) {
            return false;
        }
        let uuid = hand_off.kit.guest.uuid;
        handoffs.push(hand_off);
        drop(handoffs);
        self.send_after(&[uuid], abandoned);
        true
    }

    /// A gateway jump handed off with its player.
    pub(super) fn note_gateway(&self, note: GatewayHandoff, abandoned: Option<&AtomicBool>) {
        let mut all = lock(&self.gateways);
        if let_go(abandoned) {
            return;
        }
        all.retain(|n| n.conn != note.conn);
        all.push(note);
    }

    /// The gateway notes `wanted` says are for the caller; notes that waited too long are dropped.
    pub(super) fn take_gateways(
        &self,
        wanted: impl Fn(&GatewayHandoff) -> bool,
        abandoned: Option<&AtomicBool>,
    ) -> Vec<GatewayHandoff> {
        let mut all = lock(&self.gateways);
        if all.is_empty() || let_go(abandoned) {
            return Vec::new();
        }
        let now = self.now();
        all.retain(|n| now.saturating_sub(n.since) <= GATEWAY_NOTE_TICKS);
        let (take, keep): (Vec<_>, Vec<_>) =
            std::mem::take(&mut *all).into_iter().partition(wanted);
        *all = keep;
        take
    }

    /// Whether an unexpired gateway jump is still noted for `conn` in `dim`. The hold a
    /// handed-off player carries (`landing`/`tp_held`) is kept while it is: the game
    /// holding them adopts the note as a trip that holds them itself, and an expired note
    /// releases them rather than leaving them held for good. Scoped to the note's
    /// dimension so a player teleported to another dimension (an operator's `/tp`, a
    /// portal) is not held by a note for the level they left.
    pub(super) fn has_gateway(&self, conn: u32, dim: Dim) -> bool {
        let all = lock(&self.gateways);
        let now = self.now();
        all.iter().any(|n| {
            n.conn == conn && n.dim == dim && now.saturating_sub(n.since) <= GATEWAY_NOTE_TICKS
        })
    }

    /// The handed-off players `wanted` says are for the caller, in the order they were handed off.
    pub(super) fn take_handoffs(&self, wanted: impl Fn(&HandOff) -> bool) -> Vec<HandOff> {
        let mut all = lock(&self.handoffs);
        if all.is_empty() {
            return Vec::new();
        }
        let (take, keep): (Vec<_>, Vec<_>) =
            std::mem::take(&mut *all).into_iter().partition(wanted);
        *all = keep;
        take
    }
}

/// Where a player another region holds stands, as that region reports it.
pub(super) struct Place {
    pub name: String,
    pub dim: Dim,
    pub position: [f64; 3],
    pub rotation: [f32; 2],
}

/// What asking another region about a player has come to.
pub(super) enum Answer {
    Ready(Place),
    /// Asked, no answer yet: the command that wants it tries again next tick.
    Asked,
    /// The player is gone, or their region never answered.
    Gone,
}

/// A question waiting for its answer: the channel the region answers on, and the server tick it was asked in.
pub(super) type Question = (std::sync::mpsc::Receiver<Option<Place>>, u64);

impl Game<'_> {
    /// Runs what is queued for this game at the start of its tick: the tasks of its region, then those of the
    /// entities it holds (a player in its hub, an entity of its level).
    pub(super) fn run_region_tasks(&mut self) {
        let tasks = std::sync::Arc::clone(&self.regions.tasks);
        let id = self.regions.link.as_ref().map_or(SERVER, |l| l.id);
        // A command that ran in several regions has been held by its tick's end or never will be.
        self.regions.scatter_rx.clear();
        self.regions.routed_away = false;
        let abandoned = self.regions.abandoned.clone();
        let mark = abandoned.as_deref();
        for task in tasks.take_region(id, mark) {
            (task.run)(self);
        }
        for parcel in tasks.arrivals.take(id, mark) {
            self.add_arrivals(parcel);
        }
        for transfer in tasks.take_transfers(id, mark) {
            self.adopt_player(transfer.kit, transfer.arrival);
        }
        for parcel in tasks.take_parcels(id, mark) {
            self.adopt_parcel(parcel);
        }
        if tasks.has_entity_tasks() {
            for (uuid, waiting) in tasks.held_with_tasks(|uuid| self.holds_entity(uuid)) {
                for _ in 0..waiting {
                    // Once it has gone to another game, or died, the rest of its queue is no longer this game's.
                    if !self.holds_entity(uuid) {
                        break;
                    }
                    let Some(task) = tasks.take_entity(uuid, mark) else {
                        break;
                    };
                    (task.run)(self);
                }
            }
        }
        if self.region_abandoned() {
            return;
        }
        // The commands whose picks every game has answered (region_scatter.rs).
        self.run_answered_picks();
        // Parcels held for a save round written since, and the entities parcels brought after one.
        self.release_held_parcels();
        self.write_crossed_entities();
    }

    /// Runs the tasks queued for this game's region and for the entities it holds, and the teleports into other levels
    /// they begin, for the stop, where one that fails must not keep the rest from being saved. Whether there were any.
    pub(super) fn run_queued_tasks(&mut self) -> bool {
        let id = self.queue_id();
        let tasks = std::sync::Arc::clone(&self.regions.tasks);
        let abandoned = self.regions.abandoned.clone();
        let mut any = false;
        let mut run = |game: &mut Self, work: Work| {
            any = true;
            // The teleports into other levels it begins are made before the next one runs.
            let run = std::panic::AssertUnwindSafe(|| {
                work(game);
                game.run_level_teleports();
            });
            if std::panic::catch_unwind(run).is_err() {
                log::error!("regions: a task queued for region {id} failed at the stop");
            }
        };
        for task in tasks.take_region(id, abandoned.as_deref()) {
            run(self, task.run);
        }
        for (uuid, waiting) in tasks.held_with_tasks(|uuid| self.holds_entity(uuid)) {
            for _ in 0..waiting {
                // It may have gone to another game with the task before.
                if !self.holds_entity(uuid) {
                    break;
                }
                let Some(task) = tasks.take_entity(uuid, abandoned.as_deref()) else {
                    break;
                };
                run(self, task.run);
            }
        }
        any
    }

    /// The server thread's tick: counts it, and retires the entity tasks whose entity nobody holds any more.
    pub(super) fn run_server_tasks(&mut self) {
        self.regions.tasks.tick(self.a_region_hangs());
        self.regions.tasks.set_live(self.live_region_ids());
        for task in self.regions.tasks.expired() {
            if let Some(retired) = task.retired {
                retired(self);
            }
        }
        self.run_region_tasks();
        // The commands that asked another region something, run again with what it answered since.
        self.retry_deferred_commands();
        // The commands that ran in several regions, told with what the regions answered.
        for (finish, local, got) in self.regions.tasks.finished_gathers() {
            finish(self, local, got);
        }
    }

    /// Whether this game holds the entity `uuid`: a player placed in its hub, or an entity of its level.
    pub(super) fn holds_entity(&self, uuid: u128) -> bool {
        self.lan
            .as_ref()
            .is_some_and(|h| h.hub.guests.iter().any(|g| g.uuid == uuid && g.placed))
            || self.target_by_uuid(uuid).is_some()
    }

    /// Whether this game owns chunk `chunk` of `dim` for the tasks queued on it: the region that owns it, or the
    /// server's game for a chunk no region owns (and every chunk with regions off).
    pub(super) fn owns_chunk_for_tasks(&self, dim: Dim, chunk: (i32, i32)) -> bool {
        let id = self.regions.link.as_ref().map_or(SERVER, |l| l.id);
        self.regions.tasks.owner(dim, chunk) == id
    }

    /// Owner of `chunk` in `dim` when it is not owned by this game; `None` when this game owns
    /// `chunk` locally (including when regions are inactive for `dim`).
    pub(super) fn foreign_chunk_owner(&self, dim: Dim, chunk: (i32, i32)) -> Option<RegionId> {
        if let Some(link) = self.regions.link.as_ref() {
            if self.dim != dim {
                return Some(SERVER);
            }
            if link.shared.server_holds(chunk) {
                return Some(SERVER);
            }
            match link.shared.map.owner_of_chunk(chunk) {
                Some(o) if o.id == link.id => None,
                Some(o) => Some(o.id),
                None => Some(SERVER),
            }
        } else if let Some(set) = self.regions.resident.get(&dim) {
            if set.shared.server_owns(chunk) || set.shared.server_holds(chunk) {
                None
            } else {
                set.shared.map.owner_of_chunk(chunk).map(|o| o.id)
            }
        } else {
            let owner = self.regions.tasks.owner(dim, chunk);
            (owner != SERVER).then_some(owner)
        }
    }

    /// Where the player `uuid` stands, when this game holds them.
    pub(super) fn place_of_player(&self, uuid: u128) -> Option<Place> {
        let g = self
            .lan
            .as_ref()?
            .hub
            .guests
            .iter()
            .find(|g| g.uuid == uuid && g.placed)?;
        Some(Place {
            name: g.name.clone(),
            dim: Dim::from_id(&g.dimension),
            position: g.position,
            rotation: [g.yaw, g.pitch],
        })
    }

    /// The place of a player in another region, asked of the region that holds them: the answer comes with a
    /// later call, once their region has run the question at its next tick. `Gone` when they left or their region
    /// does not answer.
    pub(super) fn place_of_remote(&mut self, uuid: u128) -> Answer {
        let now = self.regions.tasks.now();
        let Some((rx, asked)) = self.regions.questions.get(&uuid) else {
            let (tx, rx) = std::sync::mpsc::channel();
            let gone = tx.clone();
            self.regions.tasks.entity(
                uuid,
                move |owner| {
                    let _ = tx.send(owner.place_of_player(uuid));
                },
                Some(Box::new(move |_| {
                    let _ = gone.send(None);
                })),
                self.regions.abandoned.as_deref(),
            );
            self.regions.questions.insert(uuid, (rx, now));
            return Answer::Asked;
        };
        let answer = match rx.try_recv() {
            Ok(Some(place)) => Answer::Ready(place),
            Ok(None) | Err(std::sync::mpsc::TryRecvError::Disconnected) => Answer::Gone,
            Err(std::sync::mpsc::TryRecvError::Empty)
                if now.saturating_sub(*asked) >= QUESTION_TICKS =>
            {
                Answer::Gone
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => return Answer::Asked,
        };
        self.regions.questions.remove(&uuid);
        answer
    }

    /// A selector that names a player who is in another region (by name or UUID) and is not here: their UUID and
    /// name.
    pub(super) fn remote_player_of(&self, selector: &Selector) -> Option<(u128, String)> {
        if selector.player_name.is_none() && selector.uuid.is_none() {
            return None;
        }
        self.lan
            .as_ref()?
            .hub
            .roster_other_player(selector.player_name.as_deref(), selector.uuid)
    }

    /// The command being run waits for another region's answer: it is held and run again next tick, without
    /// the error its failed run would tell. Only a command typed by a player and made of nothing but the
    /// teleport is held (`deferrable`): one run again from the start must not repeat what it did before.
    pub(super) fn defer_command(&mut self) -> bool {
        std::mem::take(&mut self.regions.deferrable) && {
            self.regions.command_deferred = true;
            true
        }
    }

    /// A command that asked another region something, held to run again.
    pub(super) fn hold_command(&mut self, c: super::lan_actions::GuestCommand) {
        let now = self.regions.tasks.now();
        let first = self.regions.deferred_since.unwrap_or(now);
        if let Some(host) = self.lan.as_mut() {
            host.deferred_commands.push((c, first, now));
        }
    }

    /// The commands held for another region's answer, run again: once per server tick each.
    pub(super) fn retry_deferred_commands(&mut self) {
        let now = self.regions.tasks.now();
        let Some(host) = self.lan.as_mut() else {
            return;
        };
        if host.deferred_commands.is_empty() {
            return;
        }
        let (due, wait): (Vec<_>, Vec<_>) = std::mem::take(&mut host.deferred_commands)
            .into_iter()
            .partition(|(_, _, last)| *last < now);
        host.deferred_commands = wait;
        for (mut c, first, _) in due {
            // Held since an earlier tick: the player runs it with no more than the level they have now.
            if let Some(guest) = self.lan.as_ref().and_then(|h| h.hub.guest(c.conn)) {
                c.permission = c.permission.min(guest.permission);
            }
            self.regions.deferred_since = Some(first);
            self.run_guest_command(c);
        }
        self.regions.deferred_since = None;
    }

    /// Teleports the player `uuid`, a player of this game, to `arrival`:
    ///
    /// - at once when the place is in this game's own part of the level;
    /// - in the part of another region of the level: handed to that region, as a task it runs at its next tick
    ///   (`adopt_player`), without the server thread;
    /// - in no region's part, or in another level: handed to the server thread ([`HandOff`]), which makes the
    ///   region or the level teleport.
    pub(super) fn teleport_player_task(&mut self, uuid: u128, arrival: Arrival) {
        let Some(conn) = self
            .lan
            .as_ref()
            .and_then(|h| {
                h.hub
                    .guests
                    .iter()
                    .find(|g| g.uuid == uuid && g.placed && !g.is_virtual_operator())
            })
            .map(|g| g.conn)
        else {
            return;
        };
        let chunk = (
            (arrival.position[0].floor() as i32) >> 4,
            (arrival.position[2].floor() as i32) >> 4,
        );
        let target = super::commands::Target::Guest(conn);
        let Some(link) = self.regions.link.clone() else {
            // The server thread's game holds the level it ticks; a place in another level is a level
            // teleport.
            self.arrive_player(target, arrival);
            return;
        };
        let owner = (arrival.dim == self.dim)
            .then(|| link.shared.map.owner_of_chunk(chunk))
            .flatten();
        if owner.is_some_and(|o| o.id == link.id) && self.world.chunks.contains_key(&chunk) {
            self.arrive_player(target, arrival);
            return;
        }
        // Clean up source-region attachments before handing the player off: dismount any
        // vehicle (clearing mount rider & guest.vehicle), discard any active fishing bobber,
        // and close any open container menu (decrementing opener counts in this region).
        self.as_guest(conn, |g| g.stop_riding());
        if let Some(play) = self.lan.as_mut().and_then(|h| h.play.get_mut(&conn)) {
            play.hook.discard();
        }
        self.guest_close_menus_and_tell(conn);
        let dim = self.dim;
        let Some(kit) = self.take_player_kit(conn, dim) else {
            return;
        };
        self.bind_lan_residents();
        self.regions.conns_dirty = true;
        #[cfg(test)]
        {
            let wait = lock(&self.regions.tasks.before_hand_over).take();
            wait.into_iter().for_each(|wait| wait());
        }
        // The owner may be gone by now: `transfer_player` asks for the one in its place.
        let abandoned = self.regions.abandoned.as_deref();
        let sent = match owner {
            Some(o) if o.id != link.id => {
                (self.regions.tasks).transfer_player(o.id, kit, arrival, abandoned)
            }
            _ => self.regions.tasks.hand_off(
                HandOff {
                    kit,
                    from: dim,
                    arrival,
                    trip: None,
                    respawn: false,
                },
                abandoned,
            ),
        };
        self.handed_over(conn, sent);
    }

    /// After a hand-over of the player on `conn`: one that was not `sent`, because the watchdog let this region go
    /// meanwhile, leaves them with no game, so they are disconnected.
    pub(super) fn handed_over(&self, conn: u32, sent: bool) {
        if let Some(host) = self.lan.as_ref().filter(|_| !sent) {
            let reason =
                horizon_protocol::text::translatable("multiplayer.disconnect.generic", &[]);
            host.hub.drop_on_the_way(conn, &reason);
        }
    }

    /// A player another region handed to this one, put at `arrival`. Run by the region that owns the place at
    /// its next tick; when that region has gone home meanwhile, by the server thread's game.
    pub(super) fn adopt_player(&mut self, kit: super::lan::PlayerKit, arrival: Arrival) {
        let conn = kit.guest.conn;
        let dim = self.dim;
        let on_server = self.regions.link.is_none();
        if self.lan.is_none() {
            return;
        }
        self.give_player_kit(kit, dim);
        // Let go since the queue was asked: whoever took this game's players out may have looked before this one
        // was marked as its own.
        if self.region_abandoned() {
            self.handed_over(conn, false);
            return;
        }
        if on_server {
            if let Some(host) = self.lan.as_mut() {
                host.hub.release_away_conns(&[conn]);
            }
            self.forget_away_conn(conn);
        }
        self.bind_lan_residents();
        self.regions.conns_dirty = true;
        self.arrive_player(super::commands::Target::Guest(conn), arrival);
    }

    /// Puts the player `target` (held by this game) at `arrival`: within the level in place, or into another
    /// level.
    pub(super) fn arrive_player(&mut self, target: super::commands::Target, arrival: Arrival) {
        // The same teleport as an End gateway's jump within a game (`start_gateway_trip`): the hub moves the
        // player and tells their client to keep its motion and look, and the game's own body is left as it is.
        if arrival.keep_motion
            && let super::commands::Target::Guest(conn) = target
            && let Some(host) = self.lan.as_mut()
            && let Some(i) = host
                .hub
                .guests
                .iter()
                .position(|g| g.conn == conn && g.dimension == arrival.dim.id())
        {
            host.hub.teleport_keeping_motion(i, arrival.position);
            return;
        }
        let rotation = arrival.rotation;
        let moved = self
            .teleport_across(
                target,
                arrival.dim,
                arrival.position,
                rotation,
                true,
                super::vehicle_teleport::TeleportMotion::Stop,
            )
            .unwrap_or(false);
        if !moved {
            self.teleport_to(target, arrival.position, rotation, true, false);
        }
    }
}

/// Whether a command line is a teleport (`/tp`, `/teleport`, with or without the namespace).
pub(super) fn is_teleport_command(line: &str) -> bool {
    let word = line
        .trim_start_matches('/')
        .split(' ')
        .next()
        .unwrap_or_default();
    matches!(
        word,
        "tp" | "teleport" | "minecraft:tp" | "minecraft:teleport"
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::sync::atomic::AtomicU32;

    /// Counts how often a closure ran, the one way to see a task's effect without a game.
    fn counter() -> (Arc<AtomicU32>, impl Fn() -> u32) {
        let n = Arc::new(AtomicU32::new(0));
        let read = Arc::clone(&n);
        (n, move || read.load(Ordering::Relaxed))
    }

    fn hit(n: &Arc<AtomicU32>) -> impl for<'a, 'b> FnOnce(&'a mut Game<'b>) + Send + 'static {
        let n = Arc::clone(n);
        move |_| {
            n.fetch_add(1, Ordering::Relaxed);
        }
    }

    /// Between the watchdog's mark and the merge that moves its queues on, a region that wakes up takes nothing: all
    /// that waited for it is there for the one that goes on with it.
    #[test]
    fn a_region_that_wakes_before_its_queues_are_moved_on_leaves_them_whole() {
        let tasks = Tasks::default();
        let (n, _read) = counter();
        let mark = AtomicBool::new(false);
        let waiting = |region, mark: Option<&AtomicBool>| {
            [
                tasks.take_region(region, mark).count(),
                tasks.take_parcels(region, mark).count(),
                tasks.take_transfers(region, mark).count(),
            ]
        };
        let send = || {
            tasks.region(7, hit(&n), None);
            tasks.parcel(7, Default::default(), None);
        };
        send();
        assert_eq!(waiting(7, Some(&mark)), [1, 1, 0], "its own until then");
        send();
        mark.store(true, Ordering::Release);
        assert_eq!(waiting(7, Some(&mark)), [0; 3]);
        tasks.merge_region(7, SERVER);
        assert_eq!(waiting(SERVER, None), [1, 1, 0]);
    }

    #[test]
    fn a_region_queue_hands_its_tasks_over_once_in_order() {
        let tasks = Tasks::default();
        let (n, _read) = counter();
        tasks.region(4, hit(&n), None);
        tasks.region(4, hit(&n), None);
        tasks.region(5, hit(&n), None);
        assert_eq!(tasks.region_len(4), 2);
        assert_eq!(tasks.take_region(4, None).count(), 2);
        assert!(
            tasks.take_region(4, None).next().is_none(),
            "a task is taken once"
        );
        assert_eq!(
            tasks.region_len(5),
            1,
            "another region's queue is untouched"
        );
    }

    #[test]
    fn a_region_the_watchdog_let_go_queues_and_takes_nothing() {
        let tasks = Tasks::default();
        let (n, _read) = counter();
        let mark = AtomicBool::new(false);
        let note = |conn| GatewayHandoff {
            conn,
            dim: Dim::End,
            job: crate::game::end::GatewayJob::Known {
                exit: [0, 64, 0],
                exact: false,
            },
            destination: [0.5, 64.0, 0.5],
            origin: [0.5, 64.0, 0.5],
            since: 0,
        };
        let queue = |conn| {
            let abandoned = Some(&mark);
            tasks.region(4, hit(&n), abandoned);
            tasks.entity(0xA, hit(&n), None, abandoned);
            tasks.note_gateway(note(conn), abandoned);
            let finish: Finish = Box::new(|_, _, _| {});
            tasks.gather(Vec::new(), Outcome::default(), finish, abandoned);
        };
        let queued = || {
            let gateways = lock(&tasks.gateways).len();
            let (region, entity) = (tasks.region_len(4), tasks.entity_len(0xA));
            [region, entity, gateways, tasks.pending_gathers_len()]
        };
        queue(1);
        assert_eq!(queued(), [1; 4]);
        mark.store(true, Ordering::Release);
        queue(2);
        assert!(tasks.take_entity(0xA, Some(&mark)).is_none());
        assert!(tasks.take_gateways(|_| true, Some(&mark)).is_empty());
        assert_eq!(
            queued(),
            [1; 4],
            "what live games have queued is left to them"
        );
    }

    #[test]
    fn merged_regions_keep_the_tasks_queued_for_the_one_that_went() {
        let tasks = Tasks::default();
        let (n, _read) = counter();
        tasks.region(4, hit(&n), None);
        tasks.region(7, hit(&n), None);
        tasks.merge_region(7, 4);
        assert_eq!(tasks.region_len(7), 0);
        assert_eq!(tasks.region_len(4), 2);
    }

    #[test]
    fn what_is_sent_to_a_region_that_merged_away_goes_to_the_one_that_has_its_place() {
        use crate::game::nether_portal::ArrivalParcel;
        let tasks = Tasks::default();
        let (n, _read) = counter();
        // 7 merged into 4, which then ended: the server's game has its place.
        tasks.merge_region(7, 4);
        tasks.merge_region(4, SERVER);
        for (sent, gone) in [7, 4].into_iter().enumerate() {
            tasks.region(gone, hit(&n), None);
            tasks.parcel(gone, Default::default(), None);
            let ticket = tasks.arrivals.leave(9, None, None);
            tasks.send_arrivals(gone, ArrivalParcel::of(ticket));
            assert_eq!(tasks.region_len(SERVER), sent + 1);
        }
        assert_eq!(tasks.take_parcels(SERVER, None).count(), 2);
        assert_eq!(tasks.arrivals.take(SERVER, None).len(), 2);
    }

    #[test]
    fn merged_regions_are_forgotten_in_time() {
        let tasks = Tasks::default();
        let start = Instant::now();
        // A region ends every second, for ten times as long as each is remembered.
        let kept = merges_kept_for().as_secs() + 1;
        let end = 10 * kept;
        for second in 0..end {
            tasks.note_merged(second + 1, SERVER, start + Duration::from_secs(second));
        }
        assert!(lock(&tasks.merged).len() as u64 <= kept);
        assert_eq!(tasks.goes_to(end), SERVER);
    }

    #[test]
    fn an_entity_queue_follows_the_entity_to_whichever_game_holds_it() {
        let tasks = Tasks::default();
        let (n, _read) = counter();
        tasks.entity(0xA, hit(&n), None, None);
        tasks.entity(0xA, hit(&n), None, None);
        tasks.entity(0xB, hit(&n), None, None);
        assert!(tasks.has_entity_tasks());
        // A game that holds neither takes nothing and leaves everything queued.
        assert!(tasks.held_with_tasks(|_| false).is_empty());
        assert_eq!(tasks.entity_len(0xA), 2);
        // The entity is handed to another game: that one holds it now, and takes its tasks.
        assert_eq!(tasks.held_with_tasks(|uuid| uuid == 0xA), [(0xA, 2)]);
        while tasks.take_entity(0xA, None).is_some() {}
        assert_eq!(tasks.entity_len(0xA), 0);
        assert_eq!(tasks.entity_len(0xB), 1);
        assert!(tasks.take_entity(0xB, None).is_some());
        assert!(tasks.held_with_tasks(|_| true).is_empty());
        assert!(!tasks.has_entity_tasks(), "nothing is left queued");
    }

    /// A command for everybody, sent to region 4, that notes the numbers of its tasks made again.
    fn for_everybody(
        tasks: &Tasks,
        all: &[u128],
    ) -> (std::sync::Arc<Spread>, Arc<Mutex<Vec<u64>>>) {
        let spread = std::sync::Arc::new(Spread::new(3));
        spread.for_players(Vec::new(), Some(all.to_vec()));
        let numbers = Arc::new(Mutex::new(Vec::new()));
        let noted = Arc::clone(&numbers);
        spread.set_again(Box::new(move |_, made| {
            let (answer, answers) = std::sync::mpsc::channel();
            lock(&noted).push(made);
            let run: Work = Box::new(move |_| answer.send(said(true, "again")).unwrap());
            Some((run, answers))
        }));
        tasks.spread(&spread, Some(vec![4]));
        (spread, numbers)
    }

    #[test]
    fn a_command_made_again_leaves_its_own_answer_to_the_next_game_that_runs_it() {
        let tasks = Tasks::default();
        let (spread, numbers) = for_everybody(&tasks, &[]);
        tasks.region_born(9, 4, None);
        tasks.region_born(10, 4, None);
        let made = lock(&numbers).clone();
        let (first, second) = (made[0], made[1]);
        assert_eq!(spread.take_more(Some(first)).len(), 1, "the second's");
        assert_eq!(spread.take_more(Some(second)).len(), 0);
        assert_eq!(spread.take_more(None).len(), 1, "the first's");
    }

    #[test]
    fn a_region_that_was_let_go_sends_no_command_after_a_player_and_they_can_still_have_it() {
        let tasks = Tasks::default();
        let (spread, _) = for_everybody(&tasks, &[12]);
        tasks.send_after(&[12], Some(&AtomicBool::new(true)));
        assert_eq!(tasks.entity_len(12), 0);
        assert_eq!(spread.reach([12].into_iter(), false), Some(vec![12]));
    }

    #[test]
    fn two_regions_merge_only_when_neither_has_run_a_command_the_other_still_has_queued() {
        let tasks = Tasks::default();
        // Typed in region 3, sent to 4 and 5.
        let spread = std::sync::Arc::new(Spread::new(3));
        tasks.spread(&spread, Some(vec![4, 5]));
        assert!(
            tasks.merge_would_repeat(3, 4),
            "3 ran it, 4 has it queued: merged, 4 would run it again on 3's entities"
        );
        assert!(
            !tasks.merge_would_repeat(4, 5),
            "neither ran it: the survivor runs it once"
        );
        spread.ran_in(4);
        assert!(!tasks.merge_would_repeat(3, 4), "both have run it");
        assert!(tasks.merge_would_repeat(4, 5), "4 ran it, 5 has not yet");
        spread.ran_in(5);
        assert!(!tasks.merge_would_repeat(4, 5));
        drop(spread);
        let again = std::sync::Arc::new(Spread::new(3));
        tasks.spread(&again, Some(vec![4]));
        drop(again);
        assert!(
            !tasks.merge_would_repeat(3, 4),
            "a command no task holds any more holds no merge back"
        );
    }

    fn said(ok: bool, what: &str) -> Outcome {
        Outcome {
            ok,
            lines: vec![horizon_client::text::Text::literal(what)],
            ..Outcome::default()
        }
    }

    fn plain(lines: Vec<horizon_client::text::Text>) -> Vec<String> {
        lines.iter().map(|l| l.plain()).collect()
    }

    #[test]
    fn a_command_that_did_something_in_a_region_tells_what_those_regions_said_and_not_the_failures()
    {
        // Alpha's own region found nobody: its "No entity was found" is dropped for the region that gave.
        let told = merged_lines(
            said(false, "No entity was found"),
            vec![
                said(true, "Gave 3 [Diamond] to Bob"),
                said(false, "No entity was found"),
            ],
        );
        assert_eq!(plain(told), ["Gave 3 [Diamond] to Bob"]);
        // Done in two regions: both are told, the sender's own first.
        let told = merged_lines(said(true, "Killed Alpha"), vec![said(true, "Killed Bob")]);
        assert_eq!(plain(told), ["Killed Alpha", "Killed Bob"]);
    }

    #[test]
    fn a_command_that_did_nothing_anywhere_tells_its_own_regions_failure() {
        let told = merged_lines(
            said(false, "No entity was found"),
            vec![said(false, "another region's"), Outcome::default()],
        );
        assert_eq!(plain(told), ["No entity was found"]);
        // Its own region said nothing (it never looked): the first failure that came in stands.
        let told = merged_lines(
            Outcome::default(),
            vec![
                Outcome::default(),
                said(false, "Unknown or incomplete command"),
            ],
        );
        assert_eq!(plain(told), ["Unknown or incomplete command"]);
    }

    #[test]
    fn a_held_command_is_told_once_every_region_answered_or_after_its_wait() {
        let tasks = Tasks::default();
        let (tx_a, rx_a) = std::sync::mpsc::channel();
        let (tx_b, rx_b) = std::sync::mpsc::channel();
        tasks.gather(
            vec![(rx_a, 1), (rx_b, 2)],
            said(true, "here"),
            Box::new(|_, _, _| {}),
            None,
        );
        assert!(tasks.finished_gathers().is_empty(), "nobody answered yet");
        tx_a.send(said(true, "a")).unwrap();
        tx_b.send(said(false, "b1")).unwrap();
        assert!(
            tasks.finished_gathers().is_empty(),
            "one answer of three is owed still"
        );
        tx_b.send(said(true, "b2")).unwrap();
        let done = tasks.finished_gathers();
        assert_eq!(done.len(), 1);
        assert_eq!(done[0].2.len(), 3, "all three answers came with it");
        assert!(tasks.finished_gathers().is_empty(), "it is told once");

        // Nor one that was dropped with its task.
        let (gone, rx) = std::sync::mpsc::channel::<Outcome>();
        let local = said(false, "x");
        tasks.gather(vec![(rx, 1)], local, Box::new(|_, _, _| {}), None);
        assert!(tasks.finished_gathers().is_empty());
        drop(gone);
        assert_eq!(tasks.finished_gathers().len(), 1);

        // A region that never answers is not waited for beyond GATHER_TICKS.
        let (_keep, rx) = std::sync::mpsc::channel::<Outcome>();
        tasks.gather(
            vec![(rx, 4)],
            said(false, "x"),
            Box::new(|_, _, _| {}),
            None,
        );
        for _ in 0..GATHER_TICKS - 1 {
            tasks.tick(false);
        }
        assert!(tasks.finished_gathers().is_empty());
        tasks.tick(false);
        let done = tasks.finished_gathers();
        assert_eq!(done.len(), 1);
        assert!(done[0].2.is_empty());
    }

    #[test]
    fn an_entity_task_nobody_runs_is_retired_after_its_time() {
        let tasks = Tasks::default();
        let (n, _read) = counter();
        tasks.entity(0xA, hit(&n), Some(Box::new(hit(&n))), None);
        for _ in 0..ENTITY_TASK_TICKS - 1 {
            tasks.tick(false);
        }
        assert!(tasks.expired().is_empty(), "not yet");
        tasks.tick(false);
        let gone = tasks.expired();
        assert_eq!(gone.len(), 1);
        assert!(gone[0].retired.is_some());
        assert!(!tasks.has_entity_tasks());
    }
}

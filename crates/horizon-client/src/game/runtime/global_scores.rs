//! The scoreboard, the teams, the custom boss bars and the command storage on the global tick
//! (docs/server-levels.md#the-global-tick).
//!
//! They belong to the server, not to a level or a region. With regions on, the server thread's game holds them and
//! publishes a snapshot ([`Shared`]) whenever they change; a region:
//!
//! - **reads the snapshot** at the start of its tick ([`Game::read_shared_scores`]) into its own copy, with its own
//!   changes the snapshot does not hold yet applied on top, so its players never see an old value come back;
//! - **changes its copy freely** during its tick: commands (`/scoreboard`, `/team`, `/bossbar`, `/data … storage`,
//!   `execute store`), criteria that follow its players (health, deaths, kills, statistics), a function's writes;
//! - **sends what it changed** at the end of its tick ([`Game::send_score_changes`]): a diff of its copy against
//!   what it read, as operations ([`BoardOp`], [`StorageOp`], [`BarOp`]) that say how each thing changed. A score is
//!   sent as how far it moved, so two regions that change the same score in one tick both count.
//!
//! The global tick takes them in at the start of its next pass ([`Game::take_in_score_changes`]) and never waits
//! for a region, nor a region for it. The scoreboard's packets to every player (the server's own and the regions')
//! are sent from the server's board (`lan_sync_scoreboard`, through the shared roster); a region sends its own
//! players the boss bars of its copy.
//!
//! For commands run in a region this is the whole API: change `score.board`, `score.storage` or `bosses.bars` as
//! with regions off; reads see the snapshot plus the region's own changes.
use super::Game;
use super::region_map::RegionId;
use super::region_tasks::let_go;
use horizon_client::bossbar::{BarOp, BossBars};
use horizon_client::command_storage::{CommandStorage, StorageOp, StorageOrders};
use horizon_client::scoreboard::Scoreboard;
use horizon_client::scoreboard::sync::{self as board_sync, BoardOp};
use horizon_core::fast_hash::FxHashMap;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex, RwLock};

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// What one region changed in one tick.
#[derive(Debug, Default)]
pub(super) struct ScoreOps {
    pub board: Vec<BoardOp>,
    pub storage: Vec<StorageOp>,
    storage_orders: StorageOrders,
    pub bars: Vec<BarOp>,
}

impl ScoreOps {
    fn is_empty(&self) -> bool {
        self.board.is_empty()
            && self.storage.is_empty()
            && self.storage_orders.is_empty()
            && self.bars.is_empty()
    }

    fn apply_storage(&self, storage: &mut CommandStorage) {
        self.storage_orders
            .apply_with_values(storage, &self.storage);
    }

    fn apply(&self, board: &mut Scoreboard, storage: &mut CommandStorage, bars: &mut BossBars) {
        for op in &self.board {
            board_sync::apply(board, op);
        }
        self.apply_storage(storage);
        for op in &self.bars {
            bars.apply(op);
        }
    }
}

/// The global tick's board, storage and bars as regions read them. Each part is its own `Arc`: a part that did not
/// change is the same one, and a region copies only what did.
pub(super) struct Shared {
    /// Counts the snapshots published.
    pub version: u64,
    pub board: Arc<Scoreboard>,
    pub storage: Arc<CommandStorage>,
    pub bars: Arc<BossBars>,
    /// The last message of each region the global tick has taken in.
    pub acked: Arc<FxHashMap<RegionId, u64>>,
}

type ScoreMessage = (RegionId, u64, Arc<ScoreOps>);

/// What every game of a server shares: the snapshot and the inbox of changes.
#[derive(Default)]
pub(super) struct GlobalScores {
    shared: RwLock<Option<Arc<Shared>>>,
    inbox: Mutex<Vec<ScoreMessage>>,
}

impl GlobalScores {
    pub(super) fn snapshot(&self) -> Option<Arc<Shared>> {
        self.shared
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    fn publish(&self, shared: Shared) {
        *self
            .shared
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(Arc::new(shared));
    }

    /// A region's changes of one tick. Never blocks on the global tick: the inbox is a list the sender appends to.
    /// A region the watchdog let go (`abandoned`) sends nothing.
    fn send(&self, region: RegionId, seq: u64, ops: Arc<ScoreOps>, abandoned: Option<&AtomicBool>) {
        let mut inbox = lock(&self.inbox);
        if !let_go(abandoned) {
            inbox.push((region, seq, ops));
        }
    }

    fn drain(&self) -> Vec<ScoreMessage> {
        std::mem::take(&mut *lock(&self.inbox))
    }
}

/// A game's own part: a region's copy and what it sent, or the global tick's record of what it took in.
#[derive(Default)]
pub(super) struct RegionScores {
    /// The snapshot this region last read, and the parts it read then.
    seen: Option<Seen>,
    /// The board, storage and bars as this region read them, its own changes sent since applied: what the next
    /// diff is taken against. None until it has read a snapshot (it sends nothing before).
    base: Option<(Scoreboard, CommandStorage, BossBars)>,
    /// This region's changes the snapshot does not hold yet, by message number.
    unacked: Vec<(u64, Arc<ScoreOps>)>,
    seq: u64,
    /// The global tick's: the last message of each region taken in, and the snapshots published.
    acked: FxHashMap<RegionId, u64>,
    version: u64,
}

struct Seen {
    version: u64,
    board: Arc<Scoreboard>,
    storage: Arc<CommandStorage>,
    bars: Arc<BossBars>,
}

/// Whether the part `new` of a snapshot is not the one read before.
fn fresh<T>(old: Option<&Arc<T>>, new: &Arc<T>) -> bool {
    old.is_none_or(|o| !Arc::ptr_eq(o, new))
}

impl RegionScores {
    /// The region game was lent again: it reads the next snapshot whole.
    pub(super) fn forget_snapshot(&mut self) {
        self.seen = None;
        self.base = None;
        self.unacked.clear();
    }
}

impl Game<'_> {
    /// A region reads the global tick's board, storage and bars at the start of its tick: the parts that changed
    /// since it last read them are copied, and its own changes the snapshot does not hold yet are applied again.
    pub(super) fn read_shared_scores(&mut self) {
        let Some(id) = self.region_id() else {
            return;
        };
        let Some(s) = self.regions.global.scores.snapshot() else {
            return;
        };
        if self
            .regions
            .scores
            .seen
            .as_ref()
            .is_some_and(|seen| seen.version == s.version)
            && self.regions.scores.base.is_some()
        {
            return;
        }
        // What changed here since the last diff (between two ticks: a task, a merge) is sent first, so the copy
        // read now has it on top and nothing is lost.
        self.send_score_changes();
        let rs = &mut self.regions.scores;
        let acked = s.acked.get(&id).copied().unwrap_or(0);
        rs.unacked.retain(|(seq, _)| *seq > acked);
        let seen = rs.seen.as_ref();
        let (board, storage, bars) = (
            fresh(seen.map(|x| &x.board), &s.board) || rs.base.is_none(),
            fresh(seen.map(|x| &x.storage), &s.storage) || rs.base.is_none(),
            fresh(seen.map(|x| &x.bars), &s.bars) || rs.base.is_none(),
        );
        rs.seen = Some(Seen {
            version: s.version,
            board: Arc::clone(&s.board),
            storage: Arc::clone(&s.storage),
            bars: Arc::clone(&s.bars),
        });
        if !(board || storage || bars) {
            return;
        }
        // The parts that changed: the snapshot's, with this region's own changes on top. A part that did not change
        // is as the region left it at the end of its last tick, which its base already holds.
        let (mut b, mut st, mut bb) = rs.base.take().unwrap_or_default();
        if board {
            b = (*s.board).clone();
        }
        if storage {
            st = (*s.storage).clone();
        }
        if bars {
            bb = (*s.bars).clone();
        }
        // Only the parts read again take the region's changes again: the others hold them already.
        for (_, ops) in &rs.unacked {
            if board {
                ops.board
                    .iter()
                    .for_each(|op| board_sync::apply(&mut b, op));
            }
            if storage {
                ops.apply_storage(&mut st);
            }
            if bars {
                ops.bars.iter().for_each(|op| bb.apply(op));
            }
        }
        if board || storage {
            self.adopt_shared_scores(board.then_some(&b), storage.then_some(&st));
            self.sync_score_registries();
        }
        if bars {
            self.adopt_shared_bars(&bb);
        }
        self.regions.scores.base = Some((b, st, bb));
    }

    /// The end of a region's tick: what it changed of the board, the storage and the bars since it read them, sent
    /// to the global tick as one message.
    pub(super) fn send_score_changes(&mut self) {
        let Some(id) = self.region_id() else {
            return;
        };
        let Some((base_board, base_storage, base_bars)) = self.regions.scores.base.as_mut() else {
            return;
        };
        let ops = ScoreOps {
            board: board_sync::diff(base_board, &self.score.board),
            storage: base_storage.diff(&self.score.storage),
            storage_orders: base_storage.order_changes(&self.score.storage),
            bars: base_bars.diff(&self.bosses.bars),
        };
        if ops.is_empty() {
            return;
        }
        // The base is what the region holds now, so the next diff has only the next tick's changes.
        ops.apply(base_board, base_storage, base_bars);
        if !ops.board.is_empty() {
            self.sync_hub_teams();
        }
        let rs = &mut self.regions.scores;
        rs.seq += 1;
        let seq = rs.seq;
        let ops = Arc::new(ops);
        rs.unacked.push((seq, Arc::clone(&ops)));
        let abandoned = self.regions.abandoned.as_deref();
        self.regions.global.scores.send(id, seq, ops, abandoned);
    }

    /// The global tick takes in what the regions changed, oldest first. Runs on the server thread's game.
    pub(super) fn take_in_score_changes(&mut self) {
        if self.regions.worker {
            return;
        }
        let messages = self.regions.global.scores.drain();
        if messages.is_empty() {
            return;
        }
        self.load_scoreboard();
        self.load_bossbars();
        let (mut bars, mut bars_touched) = (std::mem::take(&mut self.bosses.bars), false);
        for (region, seq, ops) in messages {
            bars_touched |= !ops.bars.is_empty();
            ops.apply(&mut self.score.board, &mut self.score.storage, &mut bars);
            let acked = self.regions.scores.acked.entry(region).or_default();
            *acked = (*acked).max(seq);
        }
        self.bosses.bars = bars;
        if bars_touched {
            self.bars_changed_elsewhere();
        }
        self.sync_score_registries();
    }

    /// Publishes the board, the storage and the bars for the regions to read at the start of their next tick, when
    /// any of them (or what the global tick took in) changed since the last snapshot.
    pub(super) fn publish_shared_scores(&mut self) {
        if self.regions.worker {
            return;
        }
        self.load_scoreboard();
        self.load_bossbars();
        let global = Arc::clone(&self.regions.global);
        let prev = global.scores.snapshot();
        let board = match &prev {
            Some(p) if p.board.same_snapshot(&self.score.board) => Arc::clone(&p.board),
            _ => Arc::new(self.score.board.clone()),
        };
        let storage = match &prev {
            Some(p) if p.storage.same_snapshot(&self.score.storage) => Arc::clone(&p.storage),
            _ => Arc::new(self.score.storage.clone()),
        };
        let bars = match &prev {
            Some(p) if *p.bars == self.bosses.bars => Arc::clone(&p.bars),
            _ => Arc::new(self.bosses.bars.clone()),
        };
        let acked = match &prev {
            Some(p) if *p.acked == self.regions.scores.acked => Arc::clone(&p.acked),
            _ => Arc::new(self.regions.scores.acked.clone()),
        };
        if let Some(p) = &prev
            && Arc::ptr_eq(&p.board, &board)
            && Arc::ptr_eq(&p.storage, &storage)
            && Arc::ptr_eq(&p.bars, &bars)
            && Arc::ptr_eq(&p.acked, &acked)
        {
            return;
        }
        self.regions.scores.version += 1;
        global.scores.publish(Shared {
            version: self.regions.scores.version,
            board,
            storage,
            bars,
            acked,
        });
    }
}

#[cfg(test)]
#[test]
#[ignore = "daily"]
fn a_regions_score_delta_survives_new_snapshots_only_until_acknowledged() {
    use horizon_client::scoreboard::{RenderType, literal};
    crate::game::region_teleport_tests::on_server_stack(|| {
        super::regions::tests::region_of_two_far_players(|region, mut home, _, _| {
            home.regions.worker = false;
            home.regions.global = Arc::clone(&region.regions.global);
            home.load_scoreboard();
            home.score.board.add_objective(
                "points",
                "dummy",
                literal("Points"),
                RenderType::Integer,
                false,
                None,
            );
            home.score.board.set("Shared", "points", 10);
            home.publish_shared_scores();
            region.read_shared_scores();
            region.score.board.set("Shared", "points", 13);
            region.send_score_changes();

            // The server publishes a competing write before draining the region's +3.
            home.score.board.set("Shared", "points", 20);
            home.publish_shared_scores();
            region.read_shared_scores();
            let points =
                |game: &Game<'_>| game.score.board.score("Shared", "points").unwrap().value;
            assert_eq!(points(region), 23);
            home.take_in_score_changes();
            home.publish_shared_scores();
            region.read_shared_scores();
            assert_eq!(points(&home), 23);
            assert_eq!(points(region), 23);
        });
    });
}

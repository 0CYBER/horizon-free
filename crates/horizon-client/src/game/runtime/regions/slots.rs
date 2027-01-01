//! Shared section ownership, worker slot handles, and tick reports.

use super::*;

/// Where a resident region stands among its level's: what its own thread needs to claim sections, split and ask
/// for a merge without the server's thread.
#[derive(Clone)]
pub(in crate::game) struct RegionLink {
    pub(in crate::game) shared: Arc<SetShared>,
    pub(in crate::game) id: RegionId,
    pub(in crate::game) spares: Arc<Spares>,
    pub(in crate::game) ids: Arc<AtomicU64>,
    pub(in crate::game) pool: Arc<AtomicU32>,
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
    pub(in crate::game) map: SectionMap,
    /// Pairs of regions within the merge radius of each other (the smaller id first), found by their own threads:
    /// the server's thread merges them at the next tick boundary.
    pub(in crate::game) merges: std::sync::Mutex<std::collections::BTreeSet<(RegionId, RegionId)>>,
    /// Chunks the server's game still holds in sections a region owns now (it claimed them since): the region's
    /// streamer loads none of them until the server's has unloaded (and saved) it.
    server_held: std::sync::RwLock<ServerHeld>,
    /// False only while the server holds no columns and no nonempty update is pending.
    pub(super) check_server_held: AtomicBool,
    /// Forced chunks of the level as the server's game holds them: worker regions anchor them in
    /// [`Game::region_topology`] even before owning their centre section, so a player's view approaching a
    /// root-owned forced chunk cannot claim part of its footprint without its centre.
    pub(super) forced: std::sync::RwLock<FxHashSet<(i32, i32)>>,
}

impl SetShared {
    /// What the server's own streamer holds while the set stays out: the ground no region owns.
    pub(super) fn vacant_ground(shared: &Arc<Self>) -> Own {
        let shared = Arc::clone(shared);
        Arc::new(move |x, z| {
            let since = shared.map.vacant_since((x, z))?;
            Some(Tenure { since, open: true })
        })
    }

    /// Updates the level's shared forced chunks when they changed on the server's game.
    pub(in crate::game) fn set_forced(&self, forced: &std::collections::HashSet<(i32, i32)>) {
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
    /// [`crate::game::region_level_data::FORCED_ANCHOR`] anchor.
    pub(in crate::game) fn extend_forced_anchors(
        &self,
        local: &std::collections::HashSet<(i32, i32)>,
        out: &mut Vec<((i32, i32), i32)>,
    ) {
        let shared = self
            .forced
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for &c in shared.iter() {
            out.push((c, crate::game::region_level_data::FORCED_ANCHOR));
        }
        for &c in local {
            if !shared.contains(&c) {
                out.push((c, crate::game::region_level_data::FORCED_ANCHOR));
            }
        }
    }

    /// Whether any shared forced chunk satisfies `pred`.
    pub(super) fn any_forced_in(&self, pred: impl Fn((i32, i32)) -> bool) -> bool {
        let shared = self
            .forced
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        !shared.is_empty() && shared.iter().copied().any(pred)
    }

    /// [`SectionMap::claim`] for a region that takes ground it was not lent. A section nobody owned may still be
    /// the server's in part: its chunks count as held by the server until its next [`Self::set_server_held`].
    pub(in crate::game) fn claim(&self, id: RegionId, section: Section, kind: Kind) -> Claim {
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
    pub(in crate::game) fn server_holds(&self, chunk: (i32, i32)) -> bool {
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
    pub(in crate::game) fn set_server_held(&self, chunks: impl Iterator<Item = (i32, i32)>) {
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
    pub(in crate::game) fn server_owns(&self, chunk: (i32, i32)) -> bool {
        self.map.owner_of_chunk(chunk).is_none()
    }
    pub(in crate::game) fn ask_merge(&self, a: RegionId, b: RegionId) {
        if a != b {
            self.merges
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .insert((a.min(b), a.max(b)));
        }
    }
}

/// A level's regions that stay on their threads between ticks.
pub(in crate::game) struct ResidentSet {
    pub(in crate::game) games: Vec<Slot>,
    /// All of the regions' chunks, for the streamer: lent columns are loaded, only not in the server's world.
    pub(in crate::game) lent: Arc<horizon_client::fast_hash::FxHashSet<(i32, i32)>>,
    /// The sections' owners.
    pub(in crate::game) shared: Arc<SetShared>,
}

/// What a region's ticks found for the server's thread, since it last read them.
#[derive(Default)]
pub(in crate::game) struct Report {
    /// Regions it split off.
    pub(in crate::game) born: Vec<Born>,
    /// The connections of its players after that, when it split or a player came or left.
    pub(in crate::game) conns: Option<Vec<u32>>,
    /// Why it waits for the server's thread: it has no player left, so it may end. (An area that grew or shrank is
    /// no reason: the region loads the chunks of its new sections itself and unloads those of the sections it gave
    /// up.)
    pub(in crate::game) wants: Option<&'static str>,
    /// The chat lines its players said, for the players elsewhere.
    pub(in crate::game) chat: Vec<horizon_client::lan::hub::chat::RegionChat>,
    /// What it holds and who is in it, as of its last tick.
    pub(in crate::game) seen: Option<Seen>,
    /// The last save round this region completed (`Game::regions.saves.saved`).
    pub(in crate::game) saved: Option<u64>,
}

/// A region as its last tick left it, for the server's thread: `/tps`, the night skip, native mods and
/// `server-status` read it between the region's ticks.
pub(in crate::game) struct Seen {
    pub(in crate::game) chunks: usize,
    pub(in crate::game) entities: usize,
    pub(in crate::game) entity_types: Vec<(String, u32)>,
    pub(in crate::game) places: Vec<(i32, i32)>,
    pub(in crate::game) sleep: (i64, i64, i64),
    pub(in crate::game) wake_epoch: u64,
    pub(in crate::game) players: Vec<AwayPlayer>,
    pub(in crate::game) status: Vec<AwayStatus>,
    pub(in crate::game) portal: Vec<PortalTicket>,
}

impl Report {
    /// The report of a later tick added to this one.
    pub(in crate::game) fn absorb(&mut self, later: Report) {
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
pub(in crate::game) struct Born {
    pub(in crate::game) game: Box<Game<'static>>,
    pub(in crate::game) id: RegionId,
    pub(in crate::game) conns: Vec<u32>,
}

/// One resident region: its game when the server's thread holds it, or the cell its own thread ticks it in.
pub(in crate::game) struct Slot {
    /// Its game while the server's thread holds it (between two of the region's ticks): the region does not tick
    /// until it is given back ([`Slot::release`]).
    pub(in crate::game) game: Option<Box<Game<'static>>>,
    /// Where its game lives while it is the region's own (region_cell.rs).
    pub(in crate::game) cell: Arc<RegionCell>,
    /// Server ticks in a row the region was in its tick when the server's thread looked: past
    /// [`MISSED_LOOKS`] the server sends a settings update or asks it to park for work needing its game.
    pub(in crate::game) missed: u32,
    /// Where its players stood, as it last reported: the areas the server keeps loaded for them.
    pub(in crate::game) places: Vec<(i32, i32)>,
    /// When the watchdog last told of a long tick.
    pub(in crate::game) told: Option<std::time::Instant>,
    /// How many chunks it held, as it last reported.
    pub(in crate::game) chunks: usize,
    /// Just lent or split off: its game takes the tick's settings.
    pub(in crate::game) fresh: bool,
    /// The connections of its players.
    pub(in crate::game) conns: Vec<u32>,
    /// Its players as native mods see them (`native_server_players`), as it last reported them.
    pub(in crate::game) players: Vec<AwayPlayer>,
    /// Its players' sleep counts as it last reported them.
    pub(in crate::game) sleep: (i64, i64, i64),
    /// The latest night-skip wake epoch posted to this region; reports older than this
    /// have their sleeping/deep counts ignored so an in-flight tick cannot re-trigger morning.
    pub(in crate::game) wake_sent: u64,
    /// Its id in the level's [`SectionMap`], and the name it has among the regions ([`Game::route_region_chat`]).
    pub(in crate::game) uid: RegionId,
    /// Why its own thread asked for the server's ([`Report::wants`]).
    pub(in crate::game) wants: Option<&'static str>,
    /// The regions it split off, until the set takes them in.
    pub(in crate::game) born: Vec<Born>,
    /// The chat lines its players said, until the server's thread carries them to the others.
    pub(in crate::game) chat: Vec<horizon_client::lan::hub::chat::RegionChat>,
    /// Its players as `server-status` tells of them, and what it held, as it last reported.
    pub(in crate::game) status: Vec<AwayStatus>,
    /// Its `PORTAL` tickets as it last had them: the server saves the level's (`Game::save_chunk_tickets`).
    pub(super) portal: Vec<PortalTicket>,
    pub(in crate::game) entities: usize,
    pub(in crate::game) entity_types: Vec<(String, u32)>,
    /// The last save request posted to it ([`Game::save_ask`]).
    pub(in crate::game) save_sent: u64,
    /// The last save round this region reported as completed.
    pub(in crate::game) save_saved: u64,
    /// Whether `stop_regions` already ran `stop_region` and parked this slot for shutdown.
    pub(in crate::game) stopped: bool,
    /// Held by the server's thread for a merge at its next turn.
    pub(in crate::game) keep: bool,
}

/// A player away in a region, as `server-status` reports them: the supervisor asks every second, and a region
/// that had to come home for each answer would never stay out.
pub(in crate::game) struct AwayStatus {
    pub name: String,
    pub uuid: u128,
    pub address: std::net::SocketAddr,
    pub latency: Arc<std::sync::atomic::AtomicI32>,
    pub dimension: horizon_core::LevelName,
    pub position: [f64; 3],
}

pub(in crate::game) struct AwayPlayer {
    pub conn: u32,
    pub uuid: u128,
    pub sender: horizon_client::lan::PlayerSender,
}

/// Server ticks a region may be found in its tick before it must be given a settings update.
pub(super) const MISSED_LOOKS: u32 = 10;

impl Slot {
    pub(in crate::game) fn new(mut game: Box<Game<'static>>, uid: RegionId) -> Self {
        let cell = Arc::new(RegionCell::default());
        let save_saved = game.regions.saves.saved;
        let wake_sent = game.lan.as_ref().map_or(0, |h| h.hub.wake_epoch);
        cell.saved.store(save_saved, Ordering::Release);
        game.regions.abandoned = Some(Arc::clone(&cell.abandoned));
        game.player_autosaves.abandoned = Some(Arc::clone(&cell.abandoned));
        if let Some(host) = game.lan.as_mut() {
            host.hub.abandoned = Some(Arc::clone(&cell.abandoned));
            host.hub.hold_guests();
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
    pub(in crate::game) fn saved_round(&self) -> u64 {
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
    pub(in crate::game) fn has_born(&self) -> bool {
        !self.born.is_empty() || !self.cell.lock().report.born.is_empty()
    }

    /// What the region's ticks found, taken in.
    pub(super) fn take_in(&mut self, report: Report) {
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
    pub(in crate::game) fn look(&mut self) {
        if self.game.is_none() {
            let report = self.cell.take_report();
            self.take_in(report);
        }
    }

    /// Takes the region's game in (`slot.game`) if it is between two ticks, waiting for the tick it is in until
    /// `until` (or for good when None); false while it still ticks. Err when its last tick failed.
    pub(in crate::game) fn home(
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
    pub(in crate::game) fn at_rest(&mut self) -> bool {
        let rest = self.home(Some(std::time::Instant::now())).unwrap_or(false);
        if !rest {
            self.cell.want();
        }
        rest
    }

    /// Gives the game the server's thread holds back to the region, which ticks it when its next tick is due.
    /// Err when no thread could start for it.
    pub(in crate::game) fn release(&mut self) -> std::result::Result<(), String> {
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
    pub(in crate::game) fn post(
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
    pub(in crate::game) fn take_in_born(&mut self) {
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

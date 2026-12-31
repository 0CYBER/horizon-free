//! Background reaper thread and spare region `Game` pool.

use super::*;

/// Drop a `Send + 'static` value (such as a retired `Streaming` whose `Registration::drop` waits
/// for in-flight generation jobs, or an excess spare `Game`) on a single background reaper thread
/// so the server tick thread never blocks on teardown.
static REAPER: std::sync::OnceLock<std::sync::mpsc::Sender<Box<dyn FnOnce() + Send>>> =
    std::sync::OnceLock::new();

pub(super) fn drop_off_thread<T: Send + 'static>(value: T) {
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
pub(in crate::game) struct Spares {
    pub(super) games: std::sync::Mutex<Vec<Box<Game<'static>>>>,
    /// How many more a region thread found missing when it wanted to split: the server's thread makes them.
    pub(super) wanted: AtomicUsize,
    /// Pending initial split size so `give` does not discard factory games when `regions.count > MAX_SPARES`.
    pub(super) initial_demand: AtomicUsize,
}

impl Spares {
    pub(super) fn lock(&self) -> std::sync::MutexGuard<'_, Vec<Box<Game<'static>>>> {
        self.games
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
    pub(super) fn cap(&self) -> usize {
        MAX_SPARES.max(self.initial_demand.load(Ordering::Relaxed))
    }
    pub(in crate::game) fn set_initial_demand(&self, count: usize) {
        self.initial_demand.store(count, Ordering::Relaxed);
    }
    /// A game for a region that splits off.
    pub(in crate::game) fn take(&self) -> Option<Box<Game<'static>>> {
        let game = self.lock().pop();
        if game.is_none() {
            self.wanted.fetch_add(1, Ordering::Relaxed);
        }
        game
    }
    pub(in crate::game) fn give(&self, mut game: Box<Game<'static>>) {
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
        game.world = crate::game::World::new(game.world.air, 0);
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
        game.regions.crossing = crate::game::region_entities::Crossing::default();
        game.regions.saves = crate::game::region_saves::SaveRounds::default();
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
    pub(super) fn len(&self) -> usize {
        self.lock().len()
    }
    /// Synchronously drop any pooled spare game whose level or save folder matches `dims`/`roots`
    /// so no spare retains an open `SaveDir` / native store across a terrain reset.
    pub(in crate::game) fn drop_for_dims(&self, dims: &[Dim], roots: &[std::path::PathBuf]) {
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

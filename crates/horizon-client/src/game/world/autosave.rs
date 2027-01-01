//! The world's save on a timer (`MinecraftServer.computeNextAutosaveInterval`,
//! `onTickRateChanged`), the players' autosaves, and the world's metadata (level.dat).
use super::*;

impl Game<'_> {
    /// Whether no entity pass of this game's is outstanding, so a snapshot of its entities misses none: those
    /// taken in the scope this thread is in ([`PassOwner`](horizon_client::join_seq::visibility::PassOwner): a
    /// region's thread counts its game's own), or the server's own outside every region's, which with regions off
    /// are all of them.
    pub(super) fn admit_entity_save() -> Result<()> {
        let (outstanding, sites) = horizon_client::join_seq::visibility::pass_report_here();
        if outstanding != 0 {
            // Which ones, when HORIZON_TRACE_PASSES is set (the place and thread that took each).
            let sites = if sites.is_empty() {
                String::new()
            } else {
                format!(": {}", sites.join("; "))
            };
            return Err(format!("entity pass is lifted ({outstanding} outstanding{sites})").into());
        }
        Ok(())
    }

    pub(super) fn save_game(&mut self) -> Result<()> {
        self.save_game_with(true)
    }

    /// `MinecraftServer.computeNextAutosaveInterval`: three hundred seconds
    /// of ticks at the rate the server runs at now - its measured rate while
    /// a `/tick sprint` runs - never fewer than a hundred.
    pub(super) fn next_autosave_interval(&self) -> i64 {
        let rate = if self.clock.sprinting() {
            1.0e9 / (self.clock.average_nanos() + 1) as f32
        } else {
            self.clock.rate()
        };
        autosave_interval(rate)
    }

    /// `MinecraftServer.onTickRateChanged`: mods hear of it, then a rate that
    /// asks for a shorter wait than the one already running shortens it.
    pub(super) fn on_tick_rate_changed(&mut self) {
        self.native_server_tick_rate_changed();
        let interval = self.next_autosave_interval();
        if interval < self.ticks_until_autosave {
            self.ticks_until_autosave = interval;
        }
    }

    /// Offline inventory access needs the player files, independently of
    /// level.dat and arrivals. Leave world completion to the save coordinator.
    pub(super) fn drain_player_writes(&mut self, wait: bool) -> Result<bool> {
        let saved = self.player_autosaves.completed(wait);
        if !saved.is_empty() {
            let directory = horizon_client::lan::playerdata::directory(&self.world_root);
            for player in saved {
                self.native_player_save_to_file(player.uuid, &player.name, &directory);
            }
        }
        let result = self.player_autosaves.writes_finished();
        if result.is_err() && std::mem::take(&mut self.pending_autosave_notification) {
            self.retry_deferred_save();
        }
        result
    }

    /// A pause save is an autosave. Do not turn a transient write error into a
    /// server shutdown. The countdown resumes with the first unpaused tick.
    pub(super) fn save_on_pause(&mut self) {
        if let Err(error) = self.save_game_if_storage_healthy(false) {
            log::error!("Pause save failed, retrying after resume: {error}");
            self.retry_deferred_save();
        }
    }

    fn retry_deferred_save(&mut self) {
        let retry = i64::from(super::levels::AUTOSAVE_RETRY_TICKS);
        self.ticks_until_autosave = self.ticks_until_autosave.min(retry);
    }

    pub(super) fn finish_player_autosaves(&mut self, wait: bool) -> Result<bool> {
        let finished = self.drain_player_writes(wait)?;
        if std::mem::take(&mut self.pending_autosave_notification) {
            self.publish_saved_chunks(finished);
            return self
                .complete_autosave(finished, wait)
                .inspect_err(|_| self.retry_deferred_save());
        }
        Ok(finished)
    }

    /// The initial poll and later ticks judge the same batch. Only unfinished work arms
    /// another poll: neither a failure nor a success can be announced by a later tick.
    /// The tick queues the final arrivals snapshot after the regions report their round.
    fn complete_autosave(&mut self, players_finished: bool, wait: bool) -> Result<bool> {
        let metadata_finished = if wait {
            self.world_writes.flush()?;
            true
        } else {
            self.world_writes.writes_finished()?
        };
        // A failed quarantine has no metadata completion, and can already be known
        // while the player or level.dat writer is still running.
        self.check_portal_arrivals_saved()?;
        if !players_finished || !metadata_finished || self.portal_arrivals_save_pending() {
            arm_autosave_notification(&self.save, &mut self.pending_autosave_notification)?;
            return Ok(false);
        }
        self.save.check_storage()?;
        self.check_player_saves()?;
        self.notify_game_saved(false);
        Ok(true)
    }

    // Completion errors are consumed once, including by tick polling. A later save
    // can supersede them only by actually replacing the affected players' files.
    // The check is scoped to the players this save covers (the placed guests and
    // the owner): an earlier failure of a player who has since left was already
    // reported by the batch or logout write that failed, and must not fail every
    // later save. `unsaved_players()` stays the unscoped anti-dupe ledger.
    pub(super) fn check_player_saves(&self) -> Result<()> {
        let covered = self.save_player_uuids();
        let failed = self.failed_stop_saves_among(&covered);
        if failed > 0 {
            return Err(format!("player files not saved: {failed}").into());
        }
        if self.player_autosaves.unsaved_among(covered) {
            return Err("player files not saved".into());
        }
        Ok(())
    }

    /// The players a save covers now: every placed guest, plus the owner (whose
    /// file the level names even when a panic displaced them from `placed`).
    fn save_player_uuids(&self) -> Vec<u128> {
        let Some(host) = self.lan.as_ref() else {
            return Vec::new();
        };
        let mut uuids: Vec<u128> = host
            .hub
            .guests
            .iter()
            .filter(|guest| guest.placed)
            .map(|guest| guest.uuid)
            .collect();
        if let Some(owner) = host.owner.as_ref()
            && !uuids.contains(&owner.uuid)
        {
            uuids.push(owner.uuid);
        }
        uuids
    }

    /// `wait` makes this save synchronous: `level.dat` is written here, and a pending autosave
    /// write of it is waited for. The autosave queues the tag its tick built and lets the
    /// metadata writer put the file in place.
    /// Closing and control saves queue level.dat but still sync every player record.
    pub(super) fn save_game_metadata(&mut self, wait: bool, full_records: bool) -> Result<()> {
        // A closing or control save also supersedes any deferred announcement.
        self.pending_autosave_notification = false;
        self.save.check_storage()?;
        // An earlier autosave's `level.dat` may still be in flight: it goes before this
        // tick's, so the tag built below and any synchronous write cannot be overtaken.
        // The writer reports failures as it collects them. A retry can still replace the file.
        let _ = self.world_writes.flush();
        self.save_maps();
        self.save_random_sequences();
        self.save_fight();
        self.save_wandering_trader();
        self.save_portal_arrivals(wait);
        if !self.keep_owner_files {
            self.save_stats(full_records);
            self.save_advancements(full_records);
        }
        self.save_scoreboard();
        self.save_bossbars();
        self.save_schedule();
        self.save_warden_tracker();
        self.sync_level();
        // Finish the previous batch before replacing the owner file or starting
        // a retry. Check outstanding failures after the newer snapshots land.
        let previous = self.finish_player_autosaves(true);
        if let Err(error) = previous {
            log::warn!("Horizon: previous player save failed: {error}");
        }
        // A stop's player phase saved the owner before the world, or could not
        // (`save_leaving_guests`): level.dat keeps that, and no player file follows it. An
        // owner a panic displaced is unplaced, which `store_owner` skips, and `keep_owner_files`
        // keeps their files.
        let owner_saved = self
            .lan
            .as_ref()
            .and_then(|host| host.owner.as_ref())
            .is_some_and(|o| self.stop_save(o.uuid) != super::lan::StopSave::Unsaved);
        let stored_owner = if owner_saved {
            None
        } else {
            self.store_owner(full_records)
        };
        // An owner still waiting for the land around them (`lan_guest_joined`) is not saved, like
        // any player who is not placed: the level has no position or level of theirs, and their
        // file is as they left it.
        let owner_waits =
            stored_owner.is_none() && self.lan.as_ref().is_some_and(|host| host.owner.is_some());
        if self.keep_owner_files || owner_saved || owner_waits {
            // Crash teardown: `sync_level` filled the player from whatever is in place, not
            // from the owner's last consistent state.
            self.level.write_keeping_player(&self.world_root)?;
            self.world_writes.clear_error();
            self.drop_legacy_pack_selection();
        } else if wait {
            write_level_for_role(
                &mut self.level,
                &self.world_root,
                self.options.execution_role,
            )?;
            self.world_writes.clear_error();
            self.drop_legacy_pack_selection();
        } else {
            let mut dat = build_level_for_role(
                &mut self.level,
                &self.world_root,
                self.options.execution_role,
            )?;
            if let Some(path) = self.legacy_pack_selection_to_drop() {
                dat = dat.remove_after_write(path);
            }
            self.world_writes.write(dat)?;
        }
        // PlayerEvent.SaveToFile for the owner, once level.dat is written.
        let mut saved_stats = None;
        if let Some((uuid, name)) = stored_owner {
            // With a listener, keep the second snapshot after the hook as well.
            if !full_records
                && !self.adv.tree.list.is_empty()
                && !mod_api::__private::listened(mod_api::HookId::PlayerSaveToFile)
            {
                saved_stats = Some(uuid);
            }
            let directory = horizon_client::lan::playerdata::directory(&self.world_root);
            self.native_player_save_to_file(uuid, &name, &directory);
        }
        // PlayerList.saveAll: every placed player saves with the server, to
        // their own file (`PlayerDataStorage.save`); the owner is also in the
        // file level.dat names, which is the one it loads from
        // (`playerdata::load_owner`).
        // A stop saved its players before the world and writes none after it.
        if self.options.execution_role == execution_role::ExecutionRole::DedicatedServer
            && self.stop_players.is_none()
            && let Some(host) = self.lan.as_mut()
        {
            // The vehicle tree goes into a player's file when they leave
            // (`take_parent_vehicle`); here it stays in the chunk saves.
            use horizon_core::provenance::{Pass, Place};
            let tick = host.hub.ticks;
            let max_stack = |stack: &ItemStack| stack.max_stack_size(world_items!(self));
            let (guests, mut provenance) = host.hub.provenance_parts();
            // With provenance the files are written to the disk all at once below, and each seal
            // observed once its file is there: the same view, in the same tick.
            let mut sealed = Vec::new();
            guests.update_all(|g| {
                if g.placed && g.participates_in_player_simulation() {
                    // Read-only fixture input, correlated with the real save receipt.
                    // Keep this identical on the untouched/fixed selector builds.
                    if std::env::var_os("HORIZON_DEV_ADVANCEMENT_SELECTOR_AUDIT").is_some() {
                        eprintln!(
                            "advancement selector model raw: {}",
                            serde_json::json!({"conn":g.conn,"name":g.name,
                                "uuid":horizon_protocol::crypto::uuid_string(g.uuid),
                                "game_time":self.world.game_time,
                                "progress":g.advancements.to_json(&self.adv.tree, horizon_world::WORLD_DATA_VERSION)})
                        );
                    }
                    if let Some(provenance) = provenance.as_deref_mut() {
                        let mut view = provenance.census_view(&max_stack);
                        view.player(g, true, false);
                        view.saved_vehicle(g);
                        sealed.push((g.conn, view.finish()));
                    } else {
                        self.player_autosaves.enqueue(g, &self.world_root);
                    }
                }
            });
            if let Some(provenance) = provenance {
                let players: Vec<_> = (sealed.into_iter())
                    .filter_map(|(conn, held)| {
                        guests.iter().find(|g| g.conn == conn).map(|g| (g, held))
                    })
                    .collect();
                self.player_autosaves.save_disk_sealed(
                    players,
                    &self.world_root,
                    |player, held| {
                        provenance.census(tick, Pass::Save, Place::Player(player.uuid), &held)
                    },
                );
            }
        }
        // `PlayerList.saveAll` saves every player's statistics and
        // advancements on either server kind: an integrated server's LAN
        // guests are written here too, not only when they leave
        // (`save_guest_records`). The owner's own records went above
        // (`save_stats`/`save_advancements`) and are skipped below.
        if self.options.execution_role.is_logical_server()
            && let Some(host) = self.lan.as_ref()
        {
            self.save_connected_guest_statistics(host, full_records, saved_stats);
            for guest in host.hub.guests.iter() {
                if host
                    .owner
                    .as_ref()
                    .is_some_and(|owner| owner.uuid == guest.uuid)
                    || !host.play.contains_key(&guest.conn)
                {
                    continue;
                }
                self.save_guest_advancements(host, guest, full_records);
            }
        }
        self.save_world_state();
        Ok(())
    }

    /// The autosave doesn't `wait` for the chunks to be on disk: every
    /// generated chunk is saved, hundreds at a time, encoded and written on
    /// the region writer meanwhile.
    pub(super) fn save_game_with(&mut self, wait: bool) -> Result<()> {
        self.save_game_inner(wait, false)
    }

    fn save_game_inner(&mut self, wait: bool, terminal_shutdown: bool) -> Result<()> {
        if self.remote.is_some() {
            return Ok(());
        }
        let tick_due = (!terminal_shutdown).then(|| self.tick_was_due());
        // Supersede the old announcement even if this save fails before reaching metadata.
        self.pending_autosave_notification = false;
        self.admit_level_save()?;
        // `DedicatedServer.saveAllChunks` tells the management protocol's clients when a save starts and when
        // it ends without failing, for every save: the command, the autosave, the pause.
        let dedicated = self.is_dedicated_server();
        if dedicated {
            dedicated::events::record_server("saving", serde_json::json!({}));
        }
        self.native_world_save_start(wait);
        // The chunk bytes are written first, as vanilla does. Keep their ledger seals pending
        // until save_game_metadata has durably written the matching player files, so a crash in
        // between cannot make an older player file look authoritative without an alert.
        use horizon_client::spans::startup;
        let mut limbo_error = None;
        let arrivals = self.regions.tasks.arrivals.begin_save();
        if let Err(error) = startup::quiet_time("save.level", || {
            self.save_level_pass_inner(wait, wait, false, false, terminal_shutdown)
        }) {
            if super::persist::is_partial_save(error.as_ref()) {
                limbo_error = Some(error);
            } else {
                return Err(error);
            }
        }
        if let Err(error) = startup::quiet_time("save.parked_levels", || {
            self.save_parked_levels_inner(wait, false, false, terminal_shutdown)
        }) {
            if super::persist::is_partial_save(error.as_ref()) {
                if limbo_error.is_none() {
                    limbo_error = Some(error);
                }
            } else {
                return Err(error);
            }
        }
        // Only after all server-side level writes succeed (or report only protected unreadable
        // limbo chunks), advance the save round once and post it to every active resident region
        // so regions can save in parallel with metadata/players.
        let region_round = if self.has_active_resident_regions() {
            let round = self.ask_regions_to_save(wait);
            self.dispatch_region_save_ask(false, !wait);
            Some(round)
        } else {
            None
        };
        // A chunk whose stored entities do not read holds up nobody who landed elsewhere.
        self.arrivals_saved_here(arrivals, region_round.unwrap_or(0));
        startup::quiet_time("save.metadata", || self.save_game_metadata(wait, wait))?;
        let players_finished =
            startup::quiet_time("save.players", || self.finish_player_autosaves(wait))
                .inspect_err(|_| {
                    if let Some(partial) = &limbo_error {
                        log::error!("the save also failed in part: {partial}");
                    }
                })?;
        self.publish_saved_chunks(players_finished);
        if wait {
            let mut region_flush = Ok(());
            let mut regions_saved = Ok(());
            if let Some(round) = region_round {
                regions_saved = startup::quiet_time("save.region_wait", || {
                    self.wait_for_region_saves(round, tick_due)
                });
                for save in self.level_saves() {
                    // Drain every level even after an error, keeping the first failure. Until nothing is queued at all:
                    // only then `finish_arrivals_save` takes off its list what has landed.
                    region_flush = region_flush.and(save.flush());
                }
                // An entity may have landed in a region between that region's save and the file above.
                self.finish_arrivals_save();
                self.save_portal_arrivals(true);
            }
            if let Err(error) = region_flush {
                if let Some(partial) = limbo_error {
                    log::error!("the save also failed in part: {partial}");
                }
                return Err(error);
            }
            self.save.check_storage()?;
            self.check_player_saves()?;
            if let Some(error) = limbo_error {
                return Err(error);
            }
            self.check_portal_arrivals_saved()?;
            // After all the rest is on the disk: a region that missed the save keeps nothing else back.
            regions_saved?;
            self.notify_game_saved(true);
        } else {
            if let Some(error) = limbo_error {
                return Err(error);
            }
            self.complete_autosave(players_finished, false)?;
        }
        Ok(())
    }

    /// Publish the chunks alongside their player files. While metadata or a region is
    /// outstanding a later tick can already change or unload one of these chunks.
    fn publish_saved_chunks(&mut self, players_finished: bool) {
        if players_finished {
            let pending = std::mem::take(&mut self.pending_provenance_saves);
            self.publish_provenance_census(horizon_core::provenance::Pass::Save, &pending);
        }
    }

    fn notify_game_saved(&mut self, wait: bool) {
        // A worker can roll and save offers after the initial metadata snapshot.
        // Both explicit saves and autosaves have the region reports by now.
        self.save_random_sequences();
        self.autosave_failures = 0;
        // Only a successful world save can checkpoint the ledger.
        if let Some(sink) = self.lan.as_ref().and_then(|host| host.hub.provenance()) {
            sink.flush(horizon_core::provenance::Flush::Save);
        }
        self.message = Some(("Saved the game".into(), Instant::now()));
        self.native_world_saved(wait);
        if self.is_dedicated_server() {
            dedicated::events::record_server("saved", serde_json::json!({}));
        }
    }

    pub(super) fn save_game_if_storage_healthy(&mut self, wait: bool) -> Result<bool> {
        self.save_game_if_storage_healthy_inner(wait, false)
    }

    /// Final shutdown save (`finish_server_save`, `save_for_exit`): enables `terminal_shutdown`
    /// so held parcels and unheld limbo entities are flushed before the world leaves memory.
    pub(super) fn save_game_for_shutdown_if_storage_healthy(&mut self) -> Result<bool> {
        self.save_game_if_storage_healthy_inner(true, true)
    }

    fn save_game_if_storage_healthy_inner(
        &mut self,
        wait: bool,
        terminal_shutdown: bool,
    ) -> Result<bool> {
        if self.save.storage_failure().is_some() {
            return Ok(false);
        }
        match self.save_game_inner(wait, terminal_shutdown) {
            Err(error) if error.is::<horizon_client::save::StorageFailed>() => Ok(false),
            // A region that missed this save writes its part with the next one, or the watchdog lets it go.
            Err(error)
                if !terminal_shutdown && error.is::<super::region_saves::RegionsNotSaved>() =>
            {
                log::error!("{error}; the next save tries again");
                Ok(false)
            }
            // A running server keeps unsaved tickets and attachments in memory for the
            // next save. A shutdown must report the incomplete save.
            Err(error) if !terminal_shutdown && super::persist::is_partial_save(error.as_ref()) => {
                log::error!("{error}; the next save tries again");
                Ok(false)
            }
            result => result.map(|()| true),
        }
    }
}

impl Game<'_> {
    pub(super) fn admit_level_save(&self) -> Result<()> {
        self.save.check_storage()?;
        // A carrier transfer that broke after `prepared` stopped the
        // session (`carrier_stop_session`): its recovery replays the
        // affected regions from the disk state the transfer itself
        // wrote, so no later save — the autosave a later tick would
        // run, or any exit path's — may write over them.
        if self.world.carrier_fences.is_broken() {
            return Err(
                "a carrier transfer did not finish; the world is left for recovery at reopen"
                    .into(),
            );
        }
        Self::admit_entity_save()?;
        Ok(())
    }
}

fn arm_autosave_notification(
    save: &horizon_client::save::SaveDir,
    pending: &mut bool,
) -> Result<()> {
    // The earlier metadata check did not cover a storage failure that latched
    // while this batch was being queued. The tick poll checks again later.
    save.check_storage()?;
    *pending = true;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use mod_api::{
        Hooks, LevelSaveEvent, ModEntry, Mods, ServerHost, WorldSaveStartEvent, WorldSavedEvent,
    };
    use std::sync::{Arc, Mutex};

    #[test]
    fn periodic_save_does_not_arm_after_storage_failure() {
        use horizon_client::save::{
            Backend, BackendChunk, BackendContext, BackendRecord, LevelShape, SaveDir,
        };
        use horizon_core::nbt::NamedTag;
        use std::sync::atomic::{AtomicBool, Ordering};

        #[derive(Default)]
        struct LatchedStorage(AtomicBool);

        impl Backend for LatchedStorage {
            fn storage_failure(&self) -> Option<&str> {
                self.0
                    .load(Ordering::Acquire)
                    .then_some("late storage failure")
            }

            fn load_chunk(
                &self,
                _: i32,
                _: i32,
                _: &BackendContext<'_>,
            ) -> Result<Option<BackendChunk>> {
                unreachable!("arming must not perform chunk I/O")
            }

            fn read_tag(&self, _: &str, _: i32, _: i32) -> Result<Option<NamedTag>> {
                unreachable!("arming must not perform chunk I/O")
            }

            fn write_batch(
                &self,
                _: &str,
                _: &[((i32, i32), BackendRecord<'_>)],
                _: &mut dyn FnMut((i32, i32), &std::io::Error),
            ) -> Result<()> {
                unreachable!("arming must not perform chunk I/O")
            }

            fn region_chunks(&self, _: i32, _: i32) -> Result<Vec<(i32, i32)>> {
                unreachable!("arming must not perform chunk I/O")
            }
        }

        let root = tempfile::tempdir().unwrap();
        let latch = Arc::new(LatchedStorage::default());
        let save =
            SaveDir::with_backend(root.path().to_owned(), LevelShape::OVERWORLD, latch.clone());
        let mut pending = false;
        arm_autosave_notification(&save, &mut pending).unwrap();
        assert!(pending);

        pending = false;
        save.check_storage().unwrap();
        latch.0.store(true, Ordering::Release);
        let error = arm_autosave_notification(&save, &mut pending).unwrap_err();
        assert!(error.is::<horizon_client::save::StorageFailed>());
        assert!(!pending);
    }

    struct SaveOrderProbe {
        events: Arc<Mutex<Vec<String>>>,
        marker_path: PathBuf,
    }

    #[mod_api::__subscriptions]
    impl Hooks for SaveOrderProbe {
        fn world_save_start(&self, _: &mut dyn ServerHost, event: &mut WorldSaveStartEvent) {
            std::fs::write(&self.marker_path, b"written-before-save").unwrap();
            self.events
                .lock()
                .unwrap()
                .push(format!("world_save_start:{}", event.wait));
        }

        fn level_save(&self, _: &mut dyn ServerHost, event: &mut LevelSaveEvent<'_>) {
            let content = std::fs::read_to_string(&self.marker_path).unwrap_or_default();
            assert_eq!(
                content, "written-before-save",
                "file written in world_save_start must be on disk when level_save runs"
            );
            self.events
                .lock()
                .unwrap()
                .push(format!("level_save:{}", event.dimension));
        }

        fn world_saved(&self, _: &mut dyn ServerHost, event: &mut WorldSavedEvent) {
            self.events
                .lock()
                .unwrap()
                .push(format!("world_saved:{}", event.wait));
        }
    }

    #[test]
    #[ignore = "daily"]
    fn a_blocked_sequence_file_does_not_skip_the_level_and_players() {
        use horizon_core::random::RandomSource;
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        visibility_unwind_tests::with_save_game(root, |game| {
            let blocked = root.join("data/minecraft/random_sequences.dat_new");
            std::fs::create_dir_all(&blocked).unwrap();
            game.rand_sequences.get("minecraft:test", 42).next_long();
            game.save_game().unwrap();
            assert!(root.join("level.dat").is_file());
            assert!(horizon_client::lan::playerdata::path(root, 12).is_file());

            std::fs::remove_dir(blocked).unwrap();
            game.save_game().unwrap();
            let saved = trading::read_random_sequences(root);
            assert_eq!(saved.to_nbt(), game.rand_sequences.to_nbt());
        });
    }

    #[test]
    #[ignore = "daily"]
    fn a_blocked_sequence_file_still_closes_the_world() {
        use horizon_core::random::RandomSource;

        struct CloseProbe(Arc<std::sync::atomic::AtomicBool>);
        #[mod_api::__subscriptions]
        impl Hooks for CloseProbe {
            fn world_lifecycle(
                &self,
                _: &mut dyn ServerHost,
                event: &mut mod_api::WorldLifecycleEvent<'_>,
            ) {
                if event.phase == mod_api::WorldPhase::WorldCloseFinal {
                    self.0.store(true, std::sync::atomic::Ordering::Relaxed);
                }
            }
        }

        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        visibility_unwind_tests::with_save_game(root, |game| {
            game.world_adopted = true;
            game.session_lock = Some(horizon_client::save::SessionLock::acquire(root).unwrap());
            game.native_lifecycle_open_started();
            game.native_lifecycle_world_ready();
            game.rand_sequences.get("minecraft:test", 42).next_long();
            std::fs::create_dir_all(root.join("data/minecraft/random_sequences.dat_new")).unwrap();
            let closed = Arc::new(std::sync::atomic::AtomicBool::new(false));
            let mods: Mods = vec![ModEntry::new(
                "close-probe",
                Box::new(CloseProbe(closed.clone())),
            )]
            .into();
            mod_platform::testing::with_mods(mods, || {
                mod_api::__private::mark_game_thread();
                let result = game.run_server_lifecycle(true, |_, started| {
                    *started = true;
                    Ok(())
                });
                assert!(
                    closed.load(std::sync::atomic::Ordering::Relaxed),
                    "{result:?}"
                );
                result.unwrap();
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn a_failed_new_save_supersedes_a_pending_autosave_announcement() {
        use horizon_client::join_seq::visibility::{PassLease, PassOwner};
        let dir = tempfile::tempdir().unwrap();
        visibility_unwind_tests::with_save_game(dir.path(), |game| {
            let owner = PassOwner::default();
            let _scope = owner.scope();
            game.message = None;
            assert!(!game.complete_autosave(false, false).unwrap());
            let lease = PassLease::enter();
            game.save_game().unwrap_err();
            drop(lease);
            game.finish_player_autosaves(true).unwrap();
            assert!(game.message.is_none());
        });
    }

    #[test]
    #[ignore = "daily"]
    fn chunk_census_reaches_the_ledger_while_level_dat_is_pending() {
        use horizon_core::nbt::Tag;
        use horizon_core::provenance::{BLOCK_SELF_SLOT, Loaded, Location, StackId};
        use std::sync::mpsc;

        let dir = tempfile::tempdir().unwrap();
        visibility_unwind_tests::with_save_game(dir.path(), |game| {
            let Loaded::Active(sink) = horizon_antidupe::load_from_server_toml(
                "[antidupe]\nenabled=true\nlog=''\ncheckpoint_mb=0",
                dir.path(),
            ) else {
                panic!("expected ledger")
            };
            game.lan
                .as_mut()
                .unwrap()
                .hub
                .set_provenance(Some(sink.clone()));
            game.save.set_provenance(true);
            let state = game
                .pack
                .assets
                .registry
                .default_state("minecraft:shulker_box")
                .unwrap();
            let id = StackId::from_raw(sink.reserve(1).start);
            let at = Location::Block {
                dim: horizon_client::lan::provenance::dimension_id(game.dim.id()),
                pos: [2, 64, 2],
                slot: BLOCK_SELF_SLOT,
            };
            game.world.set(2, 64, 2, state).unwrap();
            game.world.set_block_stack_id((2, 64, 2), id);
            game.message = None;

            // Hold the rename of level.dat while the autosave writes the player files.
            let path = dir.path().join("level.dat");
            std::thread::scope(|scope| {
                let (held, ready) = mpsc::channel();
                let (release, released) = mpsc::channel();
                scope.spawn(move || {
                    let staging = std::cell::Cell::new(true);
                    horizon_client::save::write_dat_fenced(&path, Tag::Int(0), false, || {
                        if staging.replace(false) {
                            return true;
                        }
                        held.send(()).unwrap();
                        let _ = released.recv_timeout(Duration::from_secs(30));
                        false
                    })
                    .unwrap();
                });
                ready.recv_timeout(Duration::from_secs(30)).unwrap();
                game.save_game_with(false).unwrap();
                assert!(!game.world_writes.writes_finished().unwrap());
                assert!(sink.live_at(id, at));
                assert!(sink.last_checkpoint_write().is_none());
                assert!(game.message.is_none());
                release.send(()).unwrap();
            });
            game.save.flush().unwrap();
            if game.finish_arrivals_save() {
                game.save_portal_arrivals(false);
            }
            assert!(game.finish_player_autosaves(true).unwrap());
            assert!(game.message.is_some());
            assert!(dir.path().join("level.dat").is_file());
        });
    }

    #[test]
    #[ignore = "daily"]
    fn failed_arrivals_cancel_immediate_and_deferred_autosave_notifications() {
        let dir = tempfile::tempdir().unwrap();
        let events = Arc::new(Mutex::new(Vec::new()));
        visibility_unwind_tests::with_save_game(dir.path(), |game| {
            let mods: Mods = vec![ModEntry::new(
                "save-order-probe",
                Box::new(SaveOrderProbe {
                    events: events.clone(),
                    marker_path: dir.path().join("mod_before_save.txt"),
                }),
            )]
            .into();
            mod_platform::testing::with_mods(mods, || {
                mod_api::__private::mark_game_thread();
                game.message = None;
                game.load_portal_arrivals();
                let path = dir.path().join("data/horizon_portal_arrivals.dat");
                let blocker = path.with_extension("dat_new");
                std::fs::create_dir_all(&blocker).unwrap();
                // Players still in flight on the first poll. Finish the real metadata
                // write before draining players, independent of worker scheduling.
                assert!(!game.complete_autosave(false, false).unwrap());
                game.regions.tasks.arrivals.clear();
                game.save_portal_arrivals(false);
                game.world_writes.flush().unwrap_err();
                game.ticks_until_autosave = 6000;
                assert!(game.drain_player_writes(true).unwrap());
                assert!(game.pending_autosave_notification);
                game.finish_player_autosaves(false).unwrap_err();
                assert_eq!(
                    game.ticks_until_autosave,
                    i64::from(super::super::levels::AUTOSAVE_RETRY_TICKS)
                );
                assert!(!game.pending_autosave_notification);
                // The same failure with players already finished must not announce either.
                game.complete_autosave(true, false).unwrap_err();
                assert!(game.message.is_none());
                assert!(events.lock().unwrap().is_empty());

                std::fs::remove_dir(blocker).unwrap();
                game.save_game_with(false).unwrap();
                game.save.flush().unwrap();
                if game.finish_arrivals_save() {
                    game.save_portal_arrivals(false);
                }
                game.finish_player_autosaves(true).unwrap();
                game.finish_player_autosaves(false).unwrap();
                assert!(path.is_file());
                assert!(game.message.is_some());
                assert_eq!(
                    *events.lock().unwrap(),
                    vec![
                        "world_save_start:false",
                        "level_save:minecraft:overworld",
                        "world_saved:false",
                    ]
                );
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn pending_save_retries_mod_attachments_after_storage_recovers() {
        let dir = tempfile::tempdir().unwrap();
        visibility_unwind_tests::with_save_game(dir.path(), |game| {
            use horizon_core::nbt::{Compound, Tag};
            game.world.attachments = horizon_mod_runtime::attachments::Attachments::from_nbt(
                Compound::from_iter([("example:count".into(), Tag::Int(7))]),
            );
            let expected = game.world.attachments.to_nbt();
            let (reply, _rx) = std::sync::mpsc::channel();
            game.begin_control_save(false, reply).unwrap();
            let blocker = game.save.root.join("data/horizon/attachments.dat_new");
            std::fs::create_dir_all(&blocker).unwrap();
            let deadline = Instant::now() + Duration::from_secs(30);
            while game.poll_closing_save().is_ok() {
                assert!(game.pending_save.is_some() && Instant::now() < deadline);
            }
            assert!(game.pending_save.is_some());
            std::fs::remove_dir_all(&blocker).unwrap();
            while game.pending_save.is_some() {
                assert!(Instant::now() < deadline);
                game.poll_closing_save().unwrap();
            }
            assert_eq!(game.save.load_attachments().to_nbt(), expected);
        });
    }

    #[test]
    #[ignore = "daily"]
    fn world_save_start_precedes_level_save_and_world_saved() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_path_buf();
        let marker_path = root.join("mod_before_save.txt");
        let events = Arc::new(Mutex::new(Vec::new()));

        visibility_unwind_tests::with_save_game(&root, |game| {
            // Whole-world save-all cycle with a listening mod.
            let mods: Mods = vec![ModEntry::new(
                "save-order-probe",
                Box::new(SaveOrderProbe {
                    events: events.clone(),
                    marker_path: marker_path.clone(),
                }),
            )]
            .into();
            mod_platform::testing::with_mods(mods, || {
                mod_api::__private::mark_game_thread();
                game.save_game().unwrap();
                assert_eq!(
                    *events.lock().unwrap(),
                    vec![
                        "world_save_start:true",
                        "level_save:minecraft:overworld",
                        "world_saved:true",
                    ]
                );

                // Autosave cycle forwards wait = false.
                events.lock().unwrap().clear();
                std::fs::remove_file(&marker_path).unwrap();
                game.save_game_with(false).unwrap();
                // Drive the tick's arrivals replacement before draining the writers.
                game.save.flush().unwrap();
                if game.finish_arrivals_save() {
                    game.save_portal_arrivals(false);
                }
                game.finish_player_autosaves(true).unwrap();
                assert_eq!(
                    *events.lock().unwrap(),
                    vec![
                        "world_save_start:false",
                        "level_save:minecraft:overworld",
                        "world_saved:false",
                    ]
                );

                // Per-level save must not fire world_save_start or world_saved.
                events.lock().unwrap().clear();
                game.save_level(true).unwrap();
                assert_eq!(
                    *events.lock().unwrap(),
                    vec!["level_save:minecraft:overworld"]
                );
            });

            // Without any listener, saving completes with no behaviour change.
            std::fs::remove_file(&marker_path).unwrap();
            mod_platform::testing::with_mods(Mods::default(), || {
                mod_api::__private::mark_game_thread();
                game.level.name = "unlistened save".into();
                game.save_game().unwrap();
            });
            assert!(!marker_path.exists());
            let saved = horizon_client::save::Level::read(&root).unwrap();
            assert_eq!(saved.name, "unlistened save");
        });
    }
}

#[cfg(test)]
mod autosave_retry_tests {
    use super::super::levels::AUTOSAVE_RETRY_TICKS;
    use crate::game::native_guest_turn_tests::with_guests;
    use horizon_client::join_seq::visibility::{PassLease, PassOwner};

    #[test]
    #[ignore = "daily"]
    fn repeated_metadata_failures_count_until_a_save_finishes() {
        crate::game::region_teleport_tests::on_server_stack(|| {
            let dir = tempfile::tempdir().unwrap();
            crate::game::visibility_unwind_tests::with_save_game(dir.path(), |game| {
                let blocker = dir.path().join("level.dat_new");
                std::fs::create_dir(&blocker).unwrap();
                for attempt in 1..=2 {
                    game.ticks_until_autosave = 1;
                    game.tick_server(false).unwrap();
                    game.world_writes.flush().unwrap_err();
                    game.tick_server(false).unwrap();
                    assert_eq!(game.autosave_failures, attempt);
                    assert!(game.ticks_until_autosave <= i64::from(AUTOSAVE_RETRY_TICKS));
                }
                std::fs::remove_dir(blocker).unwrap();
                game.ticks_until_autosave = 1;
                game.tick_server(false).unwrap();
                game.save.flush().unwrap();
                if game.finish_arrivals_save() {
                    game.save_portal_arrivals(false);
                }
                game.finish_player_autosaves(true).unwrap();
                assert!(dir.path().join("level.dat").is_file());
                assert_eq!(game.autosave_failures, 0);
            });
        });
    }

    /// An autosave that finds an entity pass lifted fails without ending the server's tick (which would stop the
    /// server), and is tried again until it writes the world.
    #[test]
    #[ignore = "daily"]
    fn an_autosave_that_finds_a_pass_lifted_is_tried_again_and_ends_no_tick() {
        crate::game::region_teleport_tests::on_server_stack(|| {
            with_guests(|game| {
                // This thread's passes are counted apart from the other tests' of the process.
                let owner = PassOwner::default();
                let _scope = owner.scope();
                let lease = PassLease::enter();
                game.ticks_until_autosave = 1;
                game.tick_server(false)
                    .expect("an autosave that failed ended the server's tick");
                assert_eq!(game.autosave_failures, 1);
                assert_eq!(game.ticks_until_autosave, i64::from(AUTOSAVE_RETRY_TICKS));
                drop(lease);
                for _ in 0..AUTOSAVE_RETRY_TICKS {
                    game.tick_server(false).unwrap();
                }
                game.save.flush().unwrap();
                if game.finish_arrivals_save() {
                    game.save_portal_arrivals(false);
                }
                game.finish_player_autosaves(true).unwrap();
                assert_eq!(game.autosave_failures, 0, "the autosave never ran again");
                assert!(game.ticks_until_autosave > i64::from(AUTOSAVE_RETRY_TICKS));
            });
        });
    }
}

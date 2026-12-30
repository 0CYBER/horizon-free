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

    pub(super) fn finish_player_autosaves(&mut self, wait: bool) -> Result<bool> {
        let saved = self.player_autosaves.completed(wait);
        if !saved.is_empty() {
            let directory = horizon_client::lan::playerdata::directory(&self.world_root);
            for player in saved {
                self.native_player_save_to_file(player.uuid, &player.name, &directory);
            }
        }
        let result = self.player_autosaves.writes_finished();
        if self.pending_autosave_notification && !matches!(result, Ok(false)) {
            self.pending_autosave_notification = false;
            // A storage failure latched while this batch was queued (the
            // asynchronous chunk flush) must not be announced as saved.
            if matches!(result, Ok(true))
                && self.save.check_storage().is_ok()
                && self.check_player_saves().is_ok()
            {
                self.notify_game_saved(false);
            }
        }
        result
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
    pub(super) fn save_game_metadata(&mut self, wait: bool) -> Result<()> {
        self.save.check_storage()?;
        // An earlier autosave's `level.dat` may still be in flight: it goes before this
        // tick's, so the tag built below and any synchronous write cannot be overtaken.
        // An earlier failure is logged rather than blocking this newer save from replacing it.
        if let Err(error) = self.world_writes.flush() {
            log::warn!("Horizon: an earlier autosave's level.dat did not reach the disk: {error}");
        }
        self.save_maps();
        self.save_random_sequences();
        self.save_fight();
        self.save_wandering_trader();
        self.save_portal_arrivals(wait);
        if !self.keep_owner_files {
            self.save_stats();
            self.save_advancements();
        }
        self.save_scoreboard();
        self.save_bossbars();
        self.save_schedule();
        self.save_warden_tracker();
        self.sync_level();
        // Finish the previous batch before replacing the owner file or starting
        // a retry. Check outstanding failures after the newer snapshots land.
        // Take any deferred notification first: announcing the previous save
        // here would interleave its "saved" between this save's "saving" and
        // "saved". This save announces itself (or defers its own), so a drained
        // batch's notification is superseded (a waiting finish drains every write).
        self.pending_autosave_notification = false;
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
            self.store_owner()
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
        if let Some((uuid, name)) = stored_owner {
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
            self.save_connected_guest_statistics(host);
            for guest in host.hub.guests.iter() {
                if host
                    .owner
                    .as_ref()
                    .is_some_and(|owner| owner.uuid == guest.uuid)
                    || !host.play.contains_key(&guest.conn)
                {
                    continue;
                }
                self.save_guest_advancements(host, guest);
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
        startup::quiet_time("save.metadata", || self.save_game_metadata(wait))?;
        // A limbo-read failure fails this save below, after metadata and
        // players, so it must not fire the deferred "saved" notification.
        // Take the flag so `finish_player_autosaves` cannot notify: below, the
        // notification fires only after `check_storage` and the limbo check
        // pass. An unfinished batch restores it for the tick poll.
        let notify_when_saved = !wait && limbo_error.is_none();
        self.pending_autosave_notification = false;
        let players = startup::quiet_time("save.players", || self.finish_player_autosaves(wait));
        if wait {
            let players_finished = match (players, &limbo_error) {
                (Err(error), Some(partial)) => {
                    log::error!("the save also failed in part: {partial}");
                    return Err(error);
                }
                (players, _) => players?,
            };
            let mut region_flush = Ok(());
            if let Some(round) = region_round {
                startup::quiet_time("save.region_wait", || self.wait_for_region_saves(round));
                for save in self.level_saves() {
                    // Drain every level even after an error, keeping the first failure.
                    region_flush = region_flush.and(save.flush());
                }
                // An entity may have landed in a region between that region's save and the file above.
                self.finish_arrivals_save();
                self.save_portal_arrivals(true);
            }
            if players_finished {
                let pending = std::mem::take(&mut self.pending_provenance_saves);
                self.publish_provenance_census(horizon_core::provenance::Pass::Save, &pending);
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
            self.notify_game_saved(true);
            if players_finished
                && let Some(sink) = self.lan.as_ref().and_then(|host| host.hub.provenance())
            {
                sink.flush(horizon_core::provenance::Flush::Save);
            }
        } else if let Err(error) = players {
            // Taken by `writes_finished`: not a success the caller may count.
            if let Some(partial) = limbo_error {
                log::error!("the save also failed in part: {partial}");
            }
            return Err(error);
        } else if matches!(players, Ok(true)) {
            // Publish the held census and flush its seals, then announce:
            // after `check_storage` and the limbo check above, never before.
            let pending = std::mem::take(&mut self.pending_provenance_saves);
            self.publish_provenance_census(horizon_core::provenance::Pass::Save, &pending);
            self.save.check_storage()?;
            if let Some(error) = limbo_error {
                return Err(error);
            }
            // As the waiting save: a covered player's missing write fails this save (no
            // announcement, no seals), rather than being swallowed.
            self.check_player_saves()?;
            if notify_when_saved {
                self.notify_game_saved(false);
            }
            if let Some(sink) = self.lan.as_ref().and_then(|host| host.hub.provenance()) {
                sink.flush(horizon_core::provenance::Flush::Save);
            }
        } else if matches!(players, Ok(false)) {
            // A failed save must not arm the tick poll's notification.
            if let Some(error) = limbo_error {
                return Err(error);
            }
            arm_autosave_notification(&self.save, &mut self.pending_autosave_notification)?;
        }
        Ok(())
    }

    fn notify_game_saved(&mut self, wait: bool) {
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
                // Told once the players' files are written: a tick's poll, waited for here.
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
                for _ in 0..=AUTOSAVE_RETRY_TICKS {
                    game.tick_server(false).unwrap();
                    if game.autosave_failures == 0 {
                        break;
                    }
                }
                assert_eq!(game.autosave_failures, 0, "the autosave never ran again");
                assert!(game.ticks_until_autosave > i64::from(AUTOSAVE_RETRY_TICKS));
            });
        });
    }
}

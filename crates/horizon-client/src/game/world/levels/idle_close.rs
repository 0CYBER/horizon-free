impl Game<'_> {
    /// The players of the levels left out of the tick, counted when the levels' turn would be, as
    /// `ServerLevel.tick` does with nobody there too. Mostly they are gone, and whoever comes back
    /// joins, and does not jump there from where they left; but a level before it may just have
    /// sent some back, who can leave again before it is ticked.
    fn players_left_levels(&mut self, left_out: &[Dim]) {
        let rule = self.spectators_generate_chunks();
        let Some(host) = self.lan.as_ref() else {
            return;
        };
        for &dim in left_out {
            if let Some(parked) = self.levels.parked.get_mut(&dim) {
                let here = host.loading_players(dim.id(), rule);
                parked.streaming.count_moves(here, |_| true);
            }
        }
    }

    /// `ServerLevel.tick` runs its chunk source even past the 300 empty ticks.
    /// No tick or view pass will do that for these levels. Recheck for a new
    /// arrival, ticket or view acquired during the tick before dropping a view.
    /// Like `run_view_passes`, leave the caller to restore the first level.
    fn drain_idle_levels(&mut self, ticked: &[Dim]) -> Result<()> {
        for dim in [Dim::Overworld, Dim::Nether, Dim::End] {
            if ticked.contains(&dim)
                || !self
                    .levels
                    .parked
                    .get(&dim)
                    .is_some_and(|p| p.streaming.has_parked_work(&p.world))
                || self.level_in_use(dim)
                // A fake that still loads chunks is covered by level_in_use.
                // Keeping its handle after it opts out must let its old view drain.
                || self.level_has_players_where(dim, |g| !g.is_fake())
            {
                continue;
            }
            // `ChunkMap.tick` skips processUnloads under /save-off. Keep the
            // work, including late generation and dirty entities, for /save-on.
            if !self.automatic_saves_enabled() {
                break;
            }
            self.enter_level(dim)?;
            // Not even the integrated server's spawn view belongs here. Keep
            // the level's own gateway areas, not the previous players' squares.
            self.streaming.radius = -1;
            self.streaming.extra.clear();
            self.streaming
                .extra
                .extend(self.end.travel.areas.iter().map(|&chunk| (chunk, 1)));
            self.streaming.hold_unknown_tickets();
            self.drain_parked_chunks();
        }
        Ok(())
    }

    /// Count parked extra levels' empty ticks, and save and close unused ones.
    ///
    /// A close takes two ticks. The first queues the level's save and does not wait for the
    /// disk (`save_level_queued`): waiting for it here made every idle close a p99 spike in
    /// the tick (`SaveDir::flush`). The level leaves memory on a later tick, once
    /// `SaveDir::writes_finished` says the writer has done everything that save queued.
    pub(super) fn close_idle_levels(&mut self) -> Result<()> {
        if self.save.storage_failure().is_some()
            || !self
                .levels
                .parked
                .keys()
                .any(|d| matches!(d, Dim::Extra(_)))
        {
            return Ok(());
        }
        let mut occupied = self.levels_to_tick();
        // A level a viewed area names, ticked or not, or one a client still holds chunks of.
        occupied.extend(Dim::all().into_iter().filter(|d| self.needs_view_pass(*d)));
        // A vehicle waiting there for its rider's arrival in another level.
        let waiting: Vec<Dim> = self
            .levels
            .parked
            .keys()
            .copied()
            .filter(|d| matches!(d, Dim::Extra(_)) && self.vehicle_waits_in(*d))
            .collect();
        // A level at its idle limit, and one whose queued save may be on disk.
        let (mut to_save, mut to_finish) = (Vec::new(), Vec::new());
        for (dim, p) in &mut self.levels.parked {
            if !matches!(dim, Dim::Extra(_)) {
                continue;
            }
            // A level whose border is moving stays open, so that its border keeps ticking
            // (`tick_idle_borders`): vanilla never closes a level, and a closed one's border
            // would stand still until it opened again.
            if occupied.contains(dim)
                || waiting.contains(dim)
                || p.border.remaining_ticks() > 0
                || p.streaming.has_unknown_tickets()
            {
                p.not_closing();
                continue;
            }
            if p.closing {
                to_finish.push(*dim);
                continue;
            }
            p.idle += 1;
            if p.idle >= IDLE_TICKS {
                to_save.push(*dim);
            }
        }
        for dim in to_save {
            self.begin_closing_parked_level(dim)?;
        }
        for dim in to_finish {
            self.finish_closing_parked_level(dim)?;
        }
        Ok(())
    }

    /// The first half of a close: queue the level's save without waiting for the disk, and mark
    /// the level `closing`. It stays parked, with its `SaveDir`, until the second half.
    fn begin_closing_parked_level(&mut self, dim: Dim) -> Result<()> {
        let back = self.dim;
        self.enter_level(dim)?;
        // Vanilla saves the level's chunks before their unload hooks, and before the entities
        // `save_entities` brings back hear their load.
        self.native_chunks_loaded();
        let saved = self.save_level_queued();
        // Whatever the save did, the level in place is the one before.
        self.enter_level(back)?;
        let save_incomplete = match saved {
            Err(error)
                if error.is::<super::persist::TicketSaveError>()
                    || error.is::<super::persist::AttachmentSaveError>() =>
            {
                log::error!("{error}; the level stays open and its next close tries again");
                true
            }
            saved => {
                saved?;
                false
            }
        };
        if let Some(p) = self.levels.parked.get_mut(&dim) {
            if save_incomplete {
                p.not_closing();
            } else {
                p.closing = true;
            }
        }
        Ok(())
    }

    /// The second half of a close: the pass that finds the level's queued save done ends the
    /// close and its chunks and entities leave memory. A level that came back into use keeps
    /// open, and the writes it queued land on their own; so does a level whose close a write
    /// cancelled after the pass listed it.
    fn finish_closing_parked_level(&mut self, dim: Dim) -> Result<()> {
        let written = match self.levels.parked.get(&dim) {
            None => return Ok(()),
            Some(p) => p.save.writes_finished().and_then(|finished| {
                if finished {
                    p.save.ensure_durable()?;
                }
                Ok(finished)
            }),
        };
        match written {
            Ok(true) => {}
            Ok(false) => return Ok(()),
            Err(why) => {
                // Not saved, as a save that fails: the level stays parked. The error stays on
                // its folder, so it is not asked for again on every tick.
                if let Some(p) = self.levels.parked.get_mut(&dim) {
                    p.not_closing();
                }
                if !why.is::<horizon_client::save::StorageFailed>() {
                    log::warn!("Horizon: closing {} was not saved: {why}", dim.id());
                }
                return Err(why);
            }
        }
        // Back in use while its save was queued: a ticket or a viewed area came with it, or a
        // vehicle waits there. It stays open, and the writes it queued land on their own.
        if self.level_in_use(dim) {
            if let Some(p) = self.levels.parked.get_mut(&dim) {
                p.not_closing();
            }
            return Ok(());
        }
        // The pass listed this level for the drop on its `closing` flag, but the two happen
        // apart in the pass: another level's save hooks run between them
        // (`begin_closing_parked_level`), and a write they make through a parked accessor
        // cancels this close. What such a write left must not go with the save already on
        // disk: the level stays parked, and is saved again on its next close.
        if !self.levels.parked.get(&dim).is_some_and(|p| p.closing) {
            return Ok(());
        }
        let back = self.dim;
        self.drop_parked_level(dim, back)
    }

    /// Whether `dim`'s level is in use now: ticked, named by a viewed area, or holding a vehicle
    /// that waits for its rider (`close_idle_levels`). A level in use is not closed.
    fn level_in_use(&self, dim: Dim) -> bool {
        self.needs_level_tick(dim) || self.needs_view_pass(dim) || self.vehicle_waits_in(dim)
    }

    /// Take `dim` out of memory and put `back` in place: the tail of a close, once the level's
    /// save is queued or on disk. The mods hear its chunks unload, then the level.
    fn drop_parked_level(&mut self, dim: Dim, back: Dim) -> Result<()> {
        self.enter_level(dim)?;
        // A chunk that loaded while the level was parked hears its load here, before its unload.
        self.native_chunks_loaded();
        let chunks: Vec<_> = self.world.chunks.values().cloned().collect();
        self.native_chunks_unloaded(&chunks);
        let census = self
            .collect_chunk_provenance(chunks.iter().map(|c| (c.x, c.z)))
            .map(|mut census| {
                self.empty_stand_ins(&mut census);
                let keys = chunks.iter().map(|c| (c.x, c.z)).collect();
                census.extend(self.collect_entity_provenance(&keys).into_iter().flatten());
                census
            });
        // Its entities' attachments are saved with them; they leave memory too.
        for id in self.persist.uuids.keys() {
            self.entity_attachments.remove(id);
        }
        self.enter_level(back)?;
        self.levels.parked.remove(&dim);
        if let Some(census) = census {
            self.publish_provenance_census(horizon_core::provenance::Pass::Unload, &census);
        }
        self.native_level_closed(dim);
        Ok(())
    }

    /// Save the parked level `dim` and drop it: the mods hear its chunks and the level unload. A
    /// level a mod opened at run time stays known, and opens again when entered, as any other.
    pub(super) fn close_parked_level(&mut self, dim: Dim) -> Result<()> {
        // A level whose close is waiting for its queued save is saved again here: whatever
        // reached it since that save (a mod's raid, a forced chunk) must not go with the level.
        // Entering it clears `closing`, so the close this finishes is the save made below.
        let back = self.dim;
        self.enter_level(dim)?;
        // Vanilla saves the level's chunks before their unload hooks.
        self.native_chunks_loaded();
        if let Err(why) = self.save_level_pass_inner(true, true, true, true, true) {
            // Not saved: the level stays parked, and the level in place is the one before.
            self.enter_level(back)?;
            return Err(why);
        }
        self.drop_parked_level(dim, back)
    }

    /// A server's world opened: level.dat is read and no chunk is loaded. The
    /// mods hear its saved mod list's differences (NeoForge's
    /// `ModMismatchEvent`), then the level it opens in.
    pub(super) fn native_world_opened(&mut self, dim: Dim) {
        self.native_level_opened(dim);
    }

    /// The mods hear `dim`'s level open (`LevelEvent.Load`), on a server.
    pub(super) fn native_level_opened(&mut self, dim: Dim) {
        if self.remote.is_some()
            || self.options.execution_role.is_client()
            || self.levels.heard_open.contains(&dim)
        {
            return;
        }
        let journal = self.resident_entities.table.borrow().producer();
        if dim == self.dim {
            self.bind_resident_owners(&journal, dim.key(), true);
        } else if let Some(parked) = self.levels.parked.get_mut(&dim) {
            parked.bind_resident_owners(&journal, dim.key(), true);
        }
        self.bind_dimension_attachments(dim);
        self.levels.heard_open.push(dim);
        self.native_level_load(dim.id());
        self.validate_mod_chunk_tickets(dim);
    }

    /// The mods hear `dim`'s level close (`LevelEvent.Unload`), once for
    /// each open they heard.
    pub(super) fn native_level_closed(&mut self, dim: Dim) {
        self.remove_level_fake_players(dim.id());
        if let Some(i) = self.levels.heard_open.iter().position(|d| *d == dim) {
            self.levels.heard_open.remove(i);
            self.native_level_unload(dim.id());
        }
        if dim == self.dim {
            self.world.water_tickets.clear();
        } else if let Some(world) = self.levels.parked_world_mut_of(dim.id()) {
            world.water_tickets.clear();
        }
        self.attachment_indexes.remove(&dim);
        self.passages.retire_level(dim.key());
    }

    /// Every level still open closes with the server, however it ends
    /// (`MinecraftServer.stopServer`'s `level.close()` loop), in vanilla's
    /// order of its levels: the Overworld, the Nether, the End.
    pub(super) fn native_levels_closing(&mut self) {
        for dim in Dim::all() {
            self.native_level_closed(dim);
        }
    }

    /// The save folder of every open level.
    pub(in crate::game) fn level_saves(&self) -> impl Iterator<Item = &SaveDir> {
        let parked = self.levels.parked.values().map(|level| &*level.save);
        parked.chain([&*self.save])
    }

    /// Save the levels mods asked for since the last tick, each as an autosave does but with its
    /// chunks on disk when it ends: `level_save` fires for each that was written, and one that
    /// could not be is logged. A level not open any more is opened to be saved, like a parked one.
    /// The level in place is put back.
    pub(super) fn run_requested_saves(&mut self) {
        if Self::admit_entity_save().is_err() {
            return;
        }
        let requested = std::mem::take(&mut self.levels.requested_saves);
        if requested.is_empty() || self.remote.is_some() {
            return;
        }
        let back = self.dim;
        for dim in requested {
            if let Err(e) = self.enter_level(dim).and_then(|()| self.save_level(true)) {
                log::error!("saving {} on a mod's request failed: {e}", dim.id());
            }
        }
        if let Err(e) = self.enter_level(back) {
            log::error!(
                "returning to {} after a requested save failed: {e}",
                back.id()
            );
        }
    }

    /// Save every parked level (`MinecraftServer.saveAllChunks`); the level
    /// in place is the caller's to save.
    #[allow(dead_code)]
    pub(super) fn save_parked_levels(
        &mut self,
        wait: bool,
        publish_provenance: bool,
        notify_regions: bool,
    ) -> Result<()> {
        self.save_parked_levels_inner(wait, publish_provenance, notify_regions, false)
    }

    pub(super) fn save_parked_levels_inner(
        &mut self,
        wait: bool,
        publish_provenance: bool,
        notify_regions: bool,
        terminal_shutdown: bool,
    ) -> Result<()> {
        if self.levels.parked.is_empty() {
            return Ok(());
        }
        let back = self.dim;
        let dims: Vec<Dim> = self.levels.parked.keys().copied().collect();
        let mut limbo_error = None;
        for dim in dims {
            // A level whose close is queued is saved here like any other, and the close goes
            // with `enter_level`: this path cannot tell whether the level came back into use
            // (a ticket from another level's save hook, a viewed area), so the drop stays with
            // `close_idle_levels`, which checks. It re-saves and re-closes at its next pass.
            self.enter_level(dim)?;
            if let Err(error) = self.save_level_pass_inner(
                wait,
                wait,
                publish_provenance,
                notify_regions,
                terminal_shutdown,
            ) {
                if super::persist::is_partial_save(error.as_ref()) {
                    log::warn!(
                        "regions: parked level {} was saved in part: {error}",
                        dim.id()
                    );
                    if limbo_error.is_none() {
                        limbo_error = Some(error);
                    }
                    continue;
                }
                if error.is::<horizon_client::save::StorageFailed>() {
                    self.enter_level(back)?;
                }
                return Err(error);
            }
        }
        self.enter_level(back)?;
        if let Some(error) = limbo_error {
            return Err(error);
        }
        Ok(())
    }
}

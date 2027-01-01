//! The frame's world update (`update_world`), in phases with one owner each, in this order:
//! network polling and the renderer's dropped sections, far terrain's source
//! (`prepare_lod`), the integrated handoff's edits to far terrain, the chunk
//! lifecycle (`advance_chunk_streaming`: plan, save departing chunks, commit),
//! the loaded chunks' fixups, the viewed levels' meshing, unload persistence
//! (`persist_unloaded_chunks`, then `unload_chunk_contents`), far terrain's
//! summaries of what changed, and presentation (`present_chunks`: uploads,
//! view arrival and far tiles). The server thread and the window run the same
//! phases; the lifecycle and persistence phases are the server's, the
//! polling, far-terrain and presentation phases the client's, and the
//! streamer's `remote`/`mesh` flags (set from the execution role at load)
//! say which work each phase finds to do.
use super::*;

/// How long to wait after the first view's columns arrive or a smaller view's columns leave.
const RELEASE_QUIET: std::time::Duration = std::time::Duration::from_secs(3);
/// How often [`Game::trim_room`] looks for room a peak left behind.
const TRIM_EVERY: std::time::Duration = std::time::Duration::from_secs(10);

/// Whether a pending release (`pending`) is due at `now`: armed by an unload (`last_unload`), and
/// [`RELEASE_QUIET`] has passed since the last one. Without an unload nothing was freed yet, so
/// nothing is released however settled the smaller view looks.
fn release_settled(pending: bool, last_unload: Option<Instant>, now: Instant) -> bool {
    pending && last_unload.is_some_and(|last| now.saturating_duration_since(last) >= RELEASE_QUIET)
}

/// Wait for the initial columns, then collect on an idle frame. Ordinary packet traffic
/// and remeshing can delay that frame but must not keep restarting the quiet period.
fn release_joined_view(
    pending: &mut Option<Instant>,
    waiting_for_columns: bool,
    idle: bool,
    now: Instant,
) -> bool {
    let Some(last) = pending else {
        return false;
    };
    if waiting_for_columns {
        *last = now;
        return false;
    }
    if !idle || now.saturating_duration_since(*last) < RELEASE_QUIET {
        return false;
    }
    *pending = None;
    true
}

/// Whether a settled release of level `here` may drop the structure starts it keeps: not while a
/// `/pregen` task, paused or not, is left in it. Its next chunks ask for them, and one built again
/// has lost what its pieces placed.
fn release_drops_starts<L: PartialEq>(pregen: Option<L>, here: L) -> bool {
    pregen != Some(here)
}

/// Start a fresh wait on a distance decrease, or cancel it on release or world close.
/// A timestamp from the previous view must never count toward the new one.
pub(super) fn set_release_pending(armed: &mut bool, last: &mut Option<Instant>, pending: bool) {
    *armed = pending;
    *last = None;
}

/// Records an unload timestamp when a settled release is armed and an unload
/// occurred (far terrain turned off in `prepare_lod`, or far tiles / columns
/// removed, #19332).
fn record_release_unload(
    release_when_settled: bool,
    release_last_unload: &mut Option<Instant>,
    had_unload: bool,
    now: Instant,
) {
    if release_when_settled && had_unload {
        *release_last_unload = Some(now);
    }
}

/// Evicts expired `lod_decoded` entries on the server at most once per 30s
/// (`LOD_DECODED_TTL`) so entries reclaim even when LOD stays enabled past
/// `RELEASE_QUIET` (#19332).
fn prune_server_lod_decoded_periodically(save: &SaveDir, levels: &levels::Levels, now: Instant) {
    use std::sync::{
        OnceLock,
        atomic::{AtomicU64, Ordering},
    };
    const PERIOD_MS: u64 = 30_000;
    static EPOCH: OnceLock<Instant> = OnceLock::new();
    static LAST_PRUNE_MS: AtomicU64 = AtomicU64::new(0);
    let epoch = *EPOCH.get_or_init(|| now);
    let now_ms = now
        .saturating_duration_since(epoch)
        .as_millis()
        .min(u128::from(u64::MAX)) as u64;
    let last_ms = LAST_PRUNE_MS.load(Ordering::Relaxed);
    if now_ms.saturating_sub(last_ms) >= PERIOD_MS
        && LAST_PRUNE_MS
            .compare_exchange(last_ms, now_ms, Ordering::Relaxed, Ordering::Relaxed)
            .is_ok()
    {
        save.prune_expired_lod_decoded();
        levels.prune_expired_lod_decoded();
    }
}

/// Meshes a streaming commit hands to the presentation phase.
type Uploads = Vec<((i32, i32, i32), horizon_client::mesher::SectionMesh)>;

impl Game<'_> {
    /// Local streaming and the server's chunk cache both report departing
    /// columns. Avoid reading the clock on frames without a pending unload.
    pub(in crate::game) fn record_column_unload(&mut self, unloaded: bool) {
        if self.release_when_settled && unloaded {
            self.release_last_unload = Some(Instant::now());
        }
    }

    /// Whether a pending release (`release_when_settled`) has seen unloads and then a quiet spell of
    /// [`RELEASE_QUIET`] since the last one.
    fn release_settled_now(&self, now: Instant) -> bool {
        release_settled(self.release_when_settled, self.release_last_unload, now)
    }
    /// A saved stack as this world takes it in (`ItemStack.CODEC`, `applyPatch`):
    /// a value equal to its item's prototype in this world's item table leaves the
    /// patch.
    pub(in crate::game) fn clean_stack(&self, stack: &mut horizon_client::items::ItemStack) {
        horizon_client::item_data::clean_stack(stack, &self.items().component_defaults);
    }
    /// `ItemStack.CODEC` ([`Self::clean_stack`]) on the stack a saved compound keeps under `key`, for the
    /// holders whose compound stays the source of their next save. True when it changed.
    pub(in crate::game) fn clean_saved_stack(
        &self,
        tag: &mut horizon_core::nbt::Tag,
        key: &str,
    ) -> bool {
        use horizon_core::nbt::Tag;
        let Some(mut stack) = tag.get(key).and_then(horizon_client::save::item_from_nbt) else {
            return false;
        };
        let Some(Tag::Compound(saved)) = tag.get_mut(key) else {
            return false;
        };
        let Some(Tag::Compound(components)) = saved.get_mut(&"components".into()) else {
            return false;
        };
        // Decoding can already omit defaults such as empty writable book content.
        // Compare with the saved patch after both steps, retaining the original
        // values so that nested stacks keep their tracked identities.
        self.clean_stack(&mut stack);
        let encoded = horizon_client::save::item_to_nbt(&stack);
        let before = components.len();
        if let Some(Tag::Compound(kept)) = encoded.get("components") {
            components.retain(|key, _| {
                let Ok(key) = key.to_string() else {
                    return false;
                };
                let (removal, id) = match key.strip_prefix('!') {
                    Some(id) => ("!", id),
                    None => ("", &*key),
                };
                let id = horizon_world::datafix::dynamic::namespaced(id);
                kept.contains_key(&format!("{removal}{id}").as_str().into())
            });
            if !components.is_empty() {
                return components.len() != before;
            }
        }
        saved.remove(&"components".into());
        true
    }
    /// `ItemStack.CODEC` (`applyPatch`) on the stacks of the block entities in the
    /// chunks loaded this frame: a value equal to its item's prototype in this
    /// world's item table leaves the patch (`BlockEntity::clean_stacks`).
    pub(in crate::game) fn clean_loaded_stacks(&mut self) {
        if self.remote.is_some() {
            return;
        }
        let prototypes = self.items().component_defaults.clone();
        use horizon_core::nbt::Tag;
        // A decorated pot is kept as its saved compound, which the next save writes again.
        let mut pots = Vec::new();
        for &(x, z, _) in &self.world.loaded_chunks {
            let Some(saved) = self
                .world
                .chunks
                .get(&(x, z))
                .and_then(|chunk| chunk.saved.as_deref())
            else {
                continue;
            };
            for (index, tag) in saved.block_entities.iter().enumerate() {
                if tag.get("id") == Some(&Tag::String("minecraft:decorated_pot".into())) {
                    let mut pot = tag.clone();
                    if self.clean_saved_stack(&mut pot, "item") {
                        pots.push(((x, z), index, pot));
                    }
                }
            }
            for (at, _) in &saved.block_entity_sources {
                // `get_mut` wakes a sleeping entity: only one with a stack to clean.
                let stale = self
                    .world
                    .block_entities
                    .get(at)
                    .is_some_and(|entity| entity.clone().clean_stacks(&prototypes));
                if stale && let Some(entity) = self.world.block_entities.get_mut(at) {
                    entity.clean_stacks(&prototypes);
                }
            }
        }
        // The saved lists have not changed since the scan. Keep each entry in its
        // original chunk and slot, regardless of how its coordinates were encoded.
        for (key, index, pot) in pots {
            self.world.chunks.mutate_chunk(key, |chunk| {
                let saved = Arc::make_mut(chunk).saved.as_mut().unwrap();
                Arc::make_mut(saved).block_entities[index] = pot;
            });
        }
    }
    /// Clears far terrain and waits until its workers let go of the level: before the level's
    /// save closes or its files are deleted.
    pub(super) fn release_lod(&mut self) {
        self.clear_lod();
        self.ending_lod.wait();
    }
    /// Clears far terrain. On the integrated server its workers, which may be generating a chunk,
    /// end off the frame (`EndingLod`), and `prepare_lod` makes the next one once they have.
    /// Another server's changed columns can unload meanwhile, and no handoff keeps those for the
    /// next one: there its workers, which generate nothing, end here.
    pub(super) fn clear_lod(&mut self) {
        // The samplers waiting on the server stop first: dropping the far
        // terrain joins them.
        if let Some(remote) = &self.remote {
            remote.session.cancel_far_terrain();
        }
        if let Some(lod) = self.lod.take() {
            // After the drop: its samplers fill these caches until they end.
            if let Some(server) = &self.integrated {
                let clear_caches = server.poster(|g| {
                    g.save.clear_lod_caches();
                    g.levels.clear_lod_caches();
                });
                self.ending_lod.end(move || {
                    drop(lod);
                    clear_caches();
                });
            }
        }
        if let Some(request) = self.lod_request.take() {
            // The server may already have published edits for the next level.
            drop(horizon_client::lan::handoff::take_changed(request.dim.id()));
        }
        self.lod_source_attempted = false;
        self.lod_observe.clear();
        self.far_beacons.clear();
        self.lod_covered_at = None;
        if let Some(renderer) = &mut self.renderer {
            renderer.clear_lods();
        }
    }
    /// Clears far terrain for a world or dimension change, arming the next
    /// far terrain's world-entry first-load hold.
    pub(super) fn clear_lod_for_world_entry(&mut self) {
        self.clear_lod();
        self.lod_first_load = true;
        self.lod_cache_invalidated = false;
        self.lod_cache_validated = false;
    }
    pub(super) fn service_integrated_lod_eviction(&mut self) {
        let Some(target) = self
            .integrated
            .as_ref()
            .and_then(super::integrated::Integrated::pending_lod_eviction)
        else {
            return;
        };
        self.release_lod();
        if let Some(server) = &self.integrated {
            server.ack_lod_eviction(target);
        }
    }
    /// Local disk-backed `ServerTerrain` for the current remote level (with
    /// optional read-only Bobby fallback and seedless validation). Returns
    /// `None` for friend worlds and splitscreen guests.
    fn server_terrain_source(
        &mut self,
    ) -> Option<Arc<horizon_client::server_terrain::ServerTerrain>> {
        let remote = self.remote.as_ref()?;
        if self.options.split_guest
            || remote
                .session
                .address
                .starts_with(horizon_client::net::FRIEND)
        {
            return None;
        }
        let home = std::env::current_dir().ok()?;
        use horizon_client::server_terrain as terrain;
        let address = &remote.session.address;
        let root = home.join("server-terrain");
        let dir = terrain::level_dir(&root, address, remote.hashed_seed, &remote.level);
        self.lod_level = Some(remote.level.clone());
        // Past them, the player's Bobby cache of the level, only read.
        let bobby = terrain::bobby_level_dir(
            &terrain::minecraft_dir().join(".bobby"),
            address,
            remote.hashed_seed,
            &remote.level,
        )
        .map(|bobby| {
            log::info!(
                "Horizon: far terrain also reads Bobby's chunks of {}",
                remote.level
            );
            let registry = self.pack.assets.registry.clone();
            let biomes = self.res.biomes().clone();
            let dimension = &remote.dimension;
            let layout =
                horizon_client::chunk::ColumnLayout::of_level(dimension.min_y, dimension.height);
            let sky_light = dimension.has_skylight;
            let decode: terrain::DecodeChunk =
                Box::new(move |root: &horizon_core::nbt::NamedTag| {
                    horizon_client::save::decode_lit(root, &registry, &biomes, layout, sky_light)
                });
            terrain::Bobby::new(bobby, decode, self.res.facts())
        });
        let validate = remote.session.biome_seed().is_none() && !self.lod_cache_validated;
        Some(terrain::ServerTerrain::with_bobby_and_validation(
            dir, bobby, validate,
        ))
    }
    fn in_drawn_world(&self) -> bool {
        self.renderer.is_some() && self.player.is_some() && self.title.is_none()
    }
    fn wants_lod(&self) -> bool {
        self.in_drawn_world() && self.far_terrain_choice().0 > 0
    }
    pub(super) fn prepare_lod(&mut self) {
        self.service_integrated_lod_eviction();
        if !self.wants_lod() {
            if self.lod.is_some() || self.lod_source_attempted || self.lod_request.is_some() {
                // Turning far terrain off drops its tiles here, not through
                // `Lod::removed`: that drop is the unload the pending
                // release waits to go quiet after (#19332).
                record_release_unload(
                    self.release_when_settled,
                    &mut self.release_last_unload,
                    self.lod.is_some(),
                    Instant::now(),
                );
                self.clear_lod();
            }
            if self.in_drawn_world() {
                // Far terrain is off in an already-entered world: toggling it
                // on later must not start a world-entry first-load hold.
                self.lod_first_load = false;
            }
            return;
        }
        // Another level: its own kept chunks. (Another world at the same
        // address, a proxy's next server, comes through a new login; a seed
        // changed at a respawn of the same level is a plugin hiding it.)
        if self
            .lod_level
            .as_ref()
            .is_some_and(|level| self.remote.as_ref().is_some_and(|r| r.level != *level))
        {
            self.clear_lod_for_world_entry();
        }
        if (self.lod_cache_invalidated && self.server_far_terrain().is_none())
            || self.lod_source_attempted
            || self.export_server_calls_blocked()
            // One at a time: they would share the level's files and caches.
            || self.ending_lod.running()
        {
            return;
        }
        self.lod_level = None;
        let dim = self.dim;
        let offer = self.server_far_terrain();
        let source = if let Some(server) = &self.integrated {
            let Some(source) = server.poll_lod_source(dim, &mut self.lod_request) else {
                return;
            };
            Some(source)
        } else if let (Some(offer), Some(remote)) = (offer, &self.remote) {
            let states = self.res.facts().states.len() as u32;
            let biomes = self.res.biomes().index.clone();
            let remote_source: Arc<dyn horizon_client::streaming::LodSource> =
                remote.session.far_terrain(offer, biomes, states);
            let source = if self.lod_cache_invalidated {
                remote_source
            } else if let Some(local) = self.server_terrain_source() {
                local.overlay(remote_source)
            } else {
                remote_source
            };
            Some(source)
        } else if self.remote.is_some() {
            // No offer from a server: draw what it sent, on this visit and before.
            self.server_terrain_source().map(|local| local as _)
        } else {
            Some(self.streaming.lod_source())
        };
        self.lod_source_attempted = true;
        let arm_first_load = std::mem::take(&mut self.lod_first_load);
        if let Some(source) = source {
            let mut lod = horizon_client::lod::Lod::new(source, self.worker_context());
            if arm_first_load {
                lod.arm_first_load();
            }
            lod.set_biome_blend(self.streaming.biome_blend);
            // Far tiles are never in the ray scene: the arenas' looks alone.
            lod.set_looks(self.streaming.looks, self.streaming.nether_shading);
            lod.set_shader_pack(self.streaming.shader_pack);
            lod.set_leaf_faces(self.streaming.cutout_leaves, self.streaming.leaf_culling);
            self.lod = Some(lod);
            let resident: Vec<_> = self.world.chunks.keys().copied().collect();
            self.lod_observe_later(resident);
        }
    }
    pub(in crate::game) fn update_world(&mut self) {
        self.poll_network();
        self.handle_dropped_sections();
        horizon_client::spans::time("prepare_lod", || self.prepare_lod());
        if self
            .lod
            .as_ref()
            .is_some_and(|lod| lod.source_invalidated())
        {
            self.lod_cache_invalidated = true;
            self.clear_lod();
            if self.server_far_terrain().is_some() {
                self.prepare_lod();
            }
        } else if self
            .lod
            .as_ref()
            .is_some_and(|lod| lod.source_validation_accepted())
        {
            self.lod_cache_validated = true;
            self.clear_lod();
            self.prepare_lod();
        }
        self.apply_handoff_lod_edits();
        self.swap_repacked_sections();
        let (uploads, unloaded) = self.advance_chunk_streaming();
        self.finish_loaded_chunks();
        self.mesh_viewed_levels();
        self.persist_unloaded_chunks(&unloaded);
        self.observe_lod_unloaded(&uploads, &unloaded);
        self.unload_chunk_contents(&unloaded);
        self.present_chunks(uploads, &unloaded);
    }
    /// The server's part of `update_world`: what the workers finished taken in and the next jobs
    /// handed out, with nothing a client draws.
    pub(in crate::game) fn pump_chunk_lifecycle(&mut self) {
        let (_, unloaded) = self.advance_chunk_streaming();
        self.finish_loaded_chunks();
        self.persist_unloaded_chunks(&unloaded);
        self.unload_chunk_contents(&unloaded);
    }
    /// Network ingress for this frame or tick: what a server sent, in order
    /// (a no-op on the server's own `Game`, which has no `remote`), and a
    /// studio replay's next step. Client work; nothing here simulates.
    fn poll_network(&mut self) {
        if let Err(e) = horizon_client::spans::time("poll_remote", || self.poll_remote()) {
            log::warn!("Horizon: {e}");
        }
        if self.export.is_none()
            && let Err(e) = self.advance_studio_replay()
        {
            log::warn!("Horizon Studio replay: {e}");
        }
    }
    /// The renderer dropped every section and far tile (its looks changed
    /// under it): the streamer meshes them again with the looks it takes now
    /// (`shader_pack_inputs` would otherwise mesh them all again for the
    /// looks). Client presentation; a game with no renderer skips it.
    fn handle_dropped_sections(&mut self) {
        // The renderer laid translucent quads out again (a shader pack's flat terrain came
        // or went), or its pages couldn't take the quads' looks it turned on, and dropped every
        // section and far tile: meshed again, as for a new one, with the looks it takes now
        // (`shader_pack_inputs` would otherwise mesh them all again for the looks).
        if self
            .renderer
            .as_mut()
            .is_some_and(Renderer::take_dropped_sections)
        {
            let r = self.renderer.as_ref();
            self.streaming.looks = r.is_some_and(|r| r.terrain_looks());
            self.streaming.ray_looks = r.is_some_and(|r| r.ray_looks());
            self.clear_lod();
            self.all_sections_changed();
        }
    }
    /// The integrated handoff: the columns the single-player server changed
    /// in bulk without sending them, which far terrain still drew as this
    /// window last saw them, summarized again. Keep the latest edits in the
    /// bounded handoff until the next far terrain is made: it may still wait
    /// for the last one to end, or for its source. These columns aren't
    /// resident, so the initial replay of loaded chunks can't recover them.
    fn apply_handoff_lod_edits(&mut self) {
        // Only the owner has the integrated server. A split-screen guest
        // updates in the same process while the owner's lookup is pending.
        let waiting = self.lod.is_none() && !self.lod_source_attempted && self.wants_lod();
        if self.integrated.is_some() && self.remote.is_some() && !waiting {
            let changed = horizon_client::lan::handoff::take_changed(self.dim.id());
            if let Some(lod) = &mut self.lod {
                for chunk in changed {
                    // A forgotten slot is no longer the source of far
                    // terrain, even while we keep its blocks for a return.
                    if self.streaming.is_lit(chunk.x, chunk.z) {
                        continue;
                    }
                    lod.observe(&chunk, self.res.facts());
                }
            }
        }
    }
    /// The integrated handoff: the sections the single-player server packed or unpacked,
    /// taken where this window holds the ones they replaced (`terrain_tiers`).
    fn swap_repacked_sections(&mut self) {
        // As above: only the owner has the integrated server.
        if self.integrated.is_none() || self.remote.is_none() {
            return;
        }
        // Not waited for: the server's sweep holds it while it packs.
        if let Ok(mut swaps) = horizon_client::lan::handoff::SWAPS.try_lock() {
            let dirty = self.streaming.mesh.then_some(&self.world.dirty_sections);
            horizon_client::spans::time("swap_sections", || {
                swaps.apply(&mut [(&mut self.world.chunks, dirty)])
            });
        }
    }
    /// The chunk lifecycle: one streaming plan and commit. Generation,
    /// decoration, lighting and proto saves are the server's (a remote
    /// client's streamer generates nothing and unloads only what the server
    /// forgets); meshing, when the streamer's `mesh` is on, is the client's
    /// and its meshes come back to upload. A late-generated column yields
    /// the plan so its mod snapshot runs before its save job starts, and the
    /// proto saves are snapshotted between the commit's two halves for the
    /// same reason. Returns the finished meshes and the columns this commit
    /// unloaded after their save.
    fn advance_chunk_streaming(&mut self) -> (Uploads, Vec<Arc<horizon_client::chunk::Chunk>>) {
        self.observe_light_edits();
        self.ask_edited_light_emission();
        self.world.remesh_opened_ghosts();
        if let Some(p) = &self.player {
            let own = super::player_chunk(p.position);
            self.streaming.center = self
                .remote
                .as_ref()
                .map_or(own, |r| view_center(own, r.chunk_center));
        }
        horizon_client::spans::time("tick_pregen", || self.tick_pregen());
        // A headless game has nothing to draw sections with: like a server's, they aren't
        // meshed while it has no renderer.
        if self.options.headless {
            self.streaming.mesh = self.renderer.is_some();
        }
        // Before the first frame too: most of the view is meshed behind the loading screen.
        self.streaming.defer_hidden(self.cave_culling_decides());
        let areas = self.streaming.extra.len();
        // Only this level's waiting chunks load here; another level's stay
        // queued for their own update, instead of being drained (and lost
        // to their search) by this level's streamer.
        let mut waiting = Vec::new();
        self.spawn_wait.retain(|(dim, chunk)| {
            if *dim == self.dim {
                waiting.push(*chunk);
                false
            } else {
                true
            }
        });
        self.streaming
            .extra
            .extend(waiting.into_iter().map(|chunk| (chunk, 0)));
        // A region's: kept, not taken, as the server's game asks for them between this region's ticks.
        self.streaming
            .extra
            .extend(self.regions.join_load.iter().map(|&chunk| (chunk, 0)));
        self.streaming.hold_unknown_tickets();
        self.streaming.upload_backlog = self.pending_uploads.len();
        let result = self.commit_chunk_streaming();
        self.streaming.extra.truncate(areas);
        result
    }
    /// Whether cave culling decides everything drawn, so a far section's
    /// geometry may wait for it; `HORIZON_DEFER_HIDDEN=0` says never.
    fn cave_culling_decides(&self) -> bool {
        static ENABLED: std::sync::LazyLock<bool> = std::sync::LazyLock::new(|| {
            std::env::var_os("HORIZON_DEFER_HIDDEN").is_none_or(|v| v != "0")
        });
        *ENABLED
            && self.title.is_none()
            && self
                .renderer
                .as_ref()
                .is_some_and(|r| !r.draws_hidden_sections())
    }
    /// Has the waiting sections meshed that cave culling, on or off this frame,
    /// now needs. Without a graph they stay until one lands, as in the first
    /// frames of a world.
    pub(crate) fn wake_hidden_meshes(&mut self, camera: glam::DVec3, cave_culling: bool) {
        let all = self.streaming.cave_culling_gone(cave_culling) || !self.cave_culling_decides();
        let Some(renderer) = self.renderer.as_mut() else {
            return;
        };
        for key in renderer.take_reached_sections(camera, all) {
            self.streaming.wake_deferred(&mut self.world, key);
        }
    }
    /// Run just the server's chunk lifecycle. A parked level has no camera,
    /// pregeneration or player spawn search: don't consume another level's
    /// `spawn_wait` or add it to this level's empty view.
    pub(super) fn drain_parked_chunks(&mut self) {
        let (_, unloaded) = self.commit_chunk_streaming();
        self.finish_loaded_chunks();
        self.persist_unloaded_chunks(&unloaded);
        self.unload_chunk_contents(&unloaded);
        if !self.streaming.has_parked_work(&self.world) {
            self.streaming.shrink_to_fit();
        }
    }
    fn commit_chunk_streaming(&mut self) -> (Uploads, Vec<Arc<horizon_client::chunk::Chunk>>) {
        let timing = Instant::now();
        let mut plan = horizon_client::spans::time("streaming_plan", || {
            let mut step = self.streaming.begin_plan_update(&mut self.world);
            loop {
                match step {
                    horizon_client::streaming::PlanStep::Ready(plan) => break plan,
                    horizon_client::streaming::PlanStep::Save { chunk, resume } => {
                        self.native_late_full_chunk_snapshot(&chunk);
                        self.streaming.save_finished(chunk);
                        step = self.streaming.resume_plan_update(&mut self.world, resume);
                    }
                }
            }
        });
        if !plan.planned_unloads().is_empty() {
            self.save_departing_chunks(&mut plan);
        }
        let (commit, protos) = self.streaming.prepare_commit(&mut self.world, plan);
        self.native_proto_snapshots(&protos);
        self.streaming.submit_protos(protos);
        let (uploads, unloaded) = horizon_client::spans::time("streaming", || {
            if self.settings.prioritize_chunk_updates >= 2
                && self.streaming.mesh
                && self.streaming.remote
                && self.title.is_none()
                && self.export.is_none()
                && let Some((camera, ..)) = self.locator_camera
            {
                self.streaming.complete_nearby_commit(
                    &mut self.world,
                    commit,
                    camera.map(|v| v.floor() as i32),
                )
            } else {
                self.streaming.complete_commit(&mut self.world, commit)
            }
        });
        self.regions
            .prof
            .add(super::region_profile::Step::StreamUpdate, timing);
        // A render distance shrink releases its memory only once the unloads it causes are over:
        // the smaller view is resident already, so the first update after the change has nothing
        // left to wait for, and the unloads come later (remotely, only when the server sends them).
        self.record_column_unload(!unloaded.is_empty());
        (uploads, unloaded)
    }
    /// Synchronously load or generate `key` to `FULL` status (resident and lit) in any open
    /// server level (`dimension`), in place or parked, without switching the acting level.
    /// Pumps generation and light jobs until ready, asks `dynamic_light` cells, and fires
    /// `chunk_load` for any newly loaded columns while they are resident and before returning.
    pub(in crate::game) fn load_full_chunk(&mut self, dimension: &str, key: (i32, i32)) -> bool {
        use horizon_client::streaming::{FullColumnStart, PumpColumn};
        if dimension == self.dim.id() {
            match self.streaming.begin_full_column(&mut self.world, key) {
                FullColumnStart::Ready => return true,
                FullColumnStart::Unavailable => return false,
                FullColumnStart::Loading => {}
            }
            loop {
                let step = self.streaming.pump_column(&mut self.world, key);
                if !self.world.loaded_chunks.is_empty() {
                    self.finish_loaded_chunks();
                    self.ask_loaded_light_emission();
                    self.native_chunks_loaded();
                }
                match step {
                    // The emission asks above may have queued a relight of a column pump
                    // already counted ready; succeed only once that relight has landed.
                    PumpColumn::Ready if self.streaming.full_column_ready(&self.world, key) => {
                        self.streaming.end_full_column(key, true);
                        return true;
                    }
                    PumpColumn::Failed => {
                        self.streaming.end_full_column(key, false);
                        return false;
                    }
                    PumpColumn::Ready | PumpColumn::Progress => {}
                }
            }
        }
        let start = {
            let Some(parked) = self.levels.parked_mut_of(dimension) else {
                return false;
            };
            parked.streaming.begin_full_column(&mut parked.world, key)
        };
        match start {
            FullColumnStart::Ready => return true,
            FullColumnStart::Unavailable => return false,
            FullColumnStart::Loading => {}
        }
        loop {
            let (step, newly_loaded) = {
                let Some(parked) = self.levels.parked_mut_of(dimension) else {
                    return false;
                };
                let step = parked.streaming.pump_column(&mut parked.world, key);
                let newly_loaded = std::mem::take(&mut parked.world.loaded_chunks);
                (step, newly_loaded)
            };
            if !newly_loaded.is_empty() {
                self.finish_parked_loaded_chunks(dimension, &newly_loaded);
            }
            for &(x, z, _) in &newly_loaded {
                self.ask_parked_chunk_light_emission(dimension, (x, z));
            }
            for (x, z, new) in newly_loaded {
                self.native_chunk_load(dimension, [x, z], new);
            }
            match step {
                // As in place: succeed only once any relight the emission asks queued
                // has landed.
                PumpColumn::Ready
                    if self.levels.parked_of(dimension).is_some_and(|parked| {
                        parked.streaming.full_column_ready(&parked.world, key)
                    }) =>
                {
                    if let Some(parked) = self.levels.parked_mut_of(dimension) {
                        parked.streaming.end_full_column(key, true);
                    }
                    return true;
                }
                PumpColumn::Failed => {
                    if let Some(parked) = self.levels.parked_mut_of(dimension) {
                        parked.streaming.end_full_column(key, false);
                    }
                    return false;
                }
                PumpColumn::Ready | PumpColumn::Progress => {}
            }
        }
    }
    /// [`Self::finish_loaded_chunks`] for a parked level's just-loaded columns: swap the
    /// parked world in, run the same stack-cleanup and lectern fixups against its chunks,
    /// block entities and entities, and swap back. The acting level (dim, streaming) never
    /// changes; the fixups cannot close a level, so the parked world is still there to
    /// swap back.
    fn finish_parked_loaded_chunks(&mut self, dimension: &str, newly_loaded: &[(i32, i32, bool)]) {
        {
            let Some(parked) = self.levels.parked_mut_of(dimension) else {
                return;
            };
            std::mem::swap(&mut self.world, &mut parked.world);
        }
        self.world.loaded_chunks = newly_loaded.to_vec();
        self.finish_loaded_chunks();
        self.world.loaded_chunks.clear();
        if let Some(parked) = self.levels.parked_mut_of(dimension) {
            std::mem::swap(&mut self.world, &mut parked.world);
        }
    }
    /// The fixups a just-loaded chunk needs the game for, before anything
    /// reads it: its saved stacks cleaned against this world's item
    /// prototypes (the worker that decoded it had no item table) and its
    /// lecterns' book pages resolved (`LecternBlockEntity.loadAdditional`:
    /// the worker had no game to read a selector or a score with).
    fn finish_loaded_chunks(&mut self) {
        self.clean_loaded_stacks();
        horizon_client::spans::time("resolve_loaded_lecterns", || self.resolve_loaded_lecterns());
    }
    /// The viewed levels' meshing, queued after the player's level's
    /// (nothing while no view names one). Client presentation: a server's
    /// streamer does not mesh, and only a remote client views levels.
    fn mesh_viewed_levels(&mut self) {
        if self.streaming.mesh
            && let Some(remote) = &mut self.remote
        {
            let streaming = &self.streaming;
            remote
                .viewed
                .mesh_frame(|| streaming.viewed_mesh_source(), std::time::Instant::now());
        }
    }
    /// Save before the streamer retires any state. Only accepted writes
    /// (durable writes when a provenance census is watching) may unload.
    fn save_departing_chunks(&mut self, plan: &mut horizon_client::streaming::StreamingUpdate) {
        let keys = plan.planned_unloads();
        if !self.save_departing_chunk_keys(keys) {
            plan.defer_dirty_unloads(&self.world);
        }
    }
    /// Save departing columns while they are still resident in `self.world.chunks`,
    /// publishing `Pass::Save` (for dirty writes) and `Pass::Unload` provenance censuses.
    /// Returns `false` if saving failed so the caller can keep dirty columns resident.
    pub(in crate::game) fn save_departing_chunk_keys(&mut self, keys: &[(i32, i32)]) -> bool {
        use horizon_core::provenance::{Pass, Place};
        self.sync_dirty_tick_chunks();
        self.save_items_of(keys);
        let mut census = self.collect_chunk_provenance(keys.iter().copied());
        let timing = Instant::now();
        let modified = horizon_client::spans::time("with_entities", || {
            self.with_entities(
                keys.iter()
                    .filter(|key| self.world.modified.contains(*key))
                    .filter_map(|key| self.world.chunks.get(key)),
            )
        });
        self.regions
            .prof
            .add(super::region_profile::Step::StreamEntities, timing);
        self.native_full_chunk_snapshots(&modified);
        let saved: Result<()> = if modified.is_empty() {
            if census.is_some() {
                self.save.flush_columns(keys)
            } else {
                Ok(())
            }
        } else {
            horizon_client::spans::time("save_chunks", || {
                let poi_claims = self.poi_claim_snapshot();
                self.save.save_later_with_poi_claims(
                    &modified,
                    &self.pack.assets.registry,
                    world_biomes!(self),
                    self.regions.abandoned.as_deref(),
                    Some(poi_claims),
                )?;
                if census.is_some() {
                    self.save.flush_columns(keys)?;
                }
                Ok(())
            })
        };
        let rejected = census.is_some() && {
            let failed = self.restore_failed_chunks();
            keys.iter().any(|key| failed.contains(key))
        };
        if let Err(e) = &saved
            && !e.is::<horizon_client::save::StorageFailed>()
        {
            log::warn!("Horizon: keeping dirty chunks after a failed unload save: {e}");
        }
        let ok = saved.is_ok() && !rejected;
        if let Some(census) = &mut census {
            if ok {
                for entry in census {
                    if matches!(entry.0, Place::Chunk { cx, cz, .. }
                        if self.world.modified.contains(&(cx, cz)) && !self.is_stand_in((cx, cz)))
                    {
                        self.publish_provenance_census(Pass::Save, std::slice::from_ref(entry));
                    }
                }
            } else {
                census.retain(|(place, _)| {
                    !matches!(*place, Place::Chunk { cx, cz, .. } if self.world.modified.contains(&(cx, cz)))
                });
            }
        }
        if let Some(mut census) = census {
            self.empty_stand_ins(&mut census);
            self.publish_provenance_census(Pass::Unload, &census);
        }
        ok
    }
    /// Complete persistence only for the columns the commit actually removed.
    /// Vanilla saves before the unload hook and drops block entities afterwards.
    /// A remote client has no dirty marks but still runs the hooks.
    pub(in crate::game) fn persist_unloaded_chunks(
        &mut self,
        unloaded: &[Arc<horizon_client::chunk::Chunk>],
    ) {
        if !self.world.modified.is_empty() {
            for chunk in unloaded {
                self.world.modified.remove(&(chunk.x, chunk.z));
            }
        }
        horizon_client::spans::time("spawn_fresh_chunks", || self.spawn_fresh_chunks());
        self.ask_loaded_light_emission();
        // `ServerLevel.unload`: the saved chunks' block entities go, a jukebox telling the
        // players around it that its song stops.
        if self.remote.is_none() && !unloaded.is_empty() {
            self.server_jukeboxes_unloaded(unloaded);
        }
        // Vanilla saves the chunk before its unload hook and drops its block entities afterwards.
        horizon_client::spans::time("mods_chunks_changed", || {
            self.native_chunks_loaded();
            self.native_chunks_unloaded(unloaded);
        });
        for chunk in unloaded {
            self.world.modified.unloaded(&(chunk.x, chunk.z));
        }
    }
    /// Far terrain summarizes what this commit changed: the uploaded
    /// columns are queued for observation, the unloaded ones lose their
    /// queued observation and are summarized at once (their summaries are
    /// all that remains), then resident ones that left the full-detail area
    /// (their sections are held until their summary is drawn), then a few
    /// other resident ones (the snapshot shares sections, so an edit copies
    /// only the touched section). A worker summarizes them. Client
    /// presentation: a game with no far terrain skips it whole.
    fn observe_lod_unloaded(
        &mut self,
        uploads: &Uploads,
        unloaded: &[Arc<horizon_client::chunk::Chunk>],
    ) {
        self.lod_observe_later(uploads.iter().map(|(key, _)| (key.0, key.2)));
        if let Some(lod) = &mut self.lod {
            for chunk in unloaded {
                self.lod_observe.remove(&(chunk.x, chunk.z));
            }
            horizon_client::spans::time("lod_observe", || {
                for chunk in unloaded {
                    lod.observe(chunk, self.res.facts());
                }
                let mut remaining =
                    horizon_client::lod::OBSERVE_AHEAD.saturating_sub(lod.observing());
                while remaining > 0 {
                    let asks = lod.take_summary_asks(remaining);
                    if asks.is_empty() {
                        break;
                    }
                    for key in asks {
                        if (self.remote.is_none() || self.streaming.is_lit(key.0, key.1))
                            && let Some(chunk) = self.world.chunks.get(&key)
                        {
                            self.lod_observe.remove(&key);
                            lod.observe(chunk, self.res.facts());
                            remaining -= 1;
                        }
                    }
                }
                while lod.observing() < horizon_client::lod::OBSERVE_AHEAD
                    && let Some(&key) = self.lod_observe.iter().next()
                {
                    self.lod_observe.remove(&key);
                    if (self.remote.is_none() || self.streaming.is_lit(key.0, key.1))
                        && let Some(chunk) = self.world.chunks.get(&key)
                    {
                        lod.observe(chunk, self.res.facts());
                    }
                }
            });
        }
    }
    /// Drop what the unloaded columns held, after their save: their
    /// entities, their block entities and block names, then register every
    /// resident chunk's tick containers (`LevelChunk.registerTickContainerInLevel`:
    /// a chunk that became resident has them before a command can schedule
    /// into it, even in a frozen level that runs no world tick; the unloaded
    /// chunks were saved with their ticks first). Server unload, plus the
    /// same drop on a remote client whose server forgot the columns.
    fn unload_chunk_contents(&mut self, unloaded: &[Arc<horizon_client::chunk::Chunk>]) {
        horizon_client::spans::time("unload_entities", || self.unload_entities(unloaded));
        if !unloaded.is_empty() {
            let _span = horizon_client::spans::guard("unload_block_entities");
            let gone_chunks: Vec<(i32, i32)> = unloaded.iter().map(|c| (c.x, c.z)).collect();
            self.world.unload_chunk_contents(&gone_chunks);
        }
        if self.remote.is_none() {
            horizon_client::spans::time("sync_tick_chunks", || self.sync_tick_chunks());
        }
    }
    /// Presentation: far terrain's choice, the view's arrival, the
    /// uploads to the renderer (within the chunk-update and upload
    /// budgets, nearest first), the unloaded columns' sections removed,
    /// upload retries, terrain loading, the settled-shrink release and
    /// far tiles. Client work, whole: a game with no renderer uploads
    /// nothing, drops the meshes it was handed and only runs the
    /// headless release at the end.
    fn present_chunks(&mut self, uploads: Uploads, unloaded: &[Arc<horizon_client::chunk::Chunk>]) {
        let (far_distance, far_reduced) =
            horizon_client::spans::time("far_terrain_choice", || self.far_terrain_choice());
        // Terrain still on its way from the server (single player's integrated one
        // too): the view's outermost columns not all in, or its events not all handled.
        let radius = match &self.remote {
            // As far as the server fills it: its view distance and one.
            Some(r) => self.streaming.radius.min(r.view_distance + 1),
            None => self.streaming.radius,
        };
        let view = (self.streaming.center, radius);
        let has = |column: (i32, i32)| self.world.chunks.contains_key(&column);
        let now = Instant::now();
        let release_due = self.release_settled_now(now);
        let view_arriving = {
            let _span = horizon_client::spans::guard("view_arrival");
            self.view_arrival.arriving(view, now, has)
        };
        self.view_arriving = view_arriving;
        let arriving = view_arriving || self.remote_backlog_delays_frame();
        // Whether a smaller view has settled in this call.
        let mut settled = false;
        // Which far tiles a zoom magnifies (`lod::ZoomAim`), read before
        // `self.renderer.as_mut()` below borrows self mutably for the rest of
        // this function. Cheap: trigonometry on one angle, or None when the
        // view is not zoomed.
        let lod_aim = self
            .player
            .as_ref()
            .map(|p| [p.position.x, p.position.y, p.position.z])
            .and_then(|camera| self.lod_aim(camera));
        if let Some(renderer) = self.renderer.as_mut() {
            let g = &self.settings.horizon;
            let budgeted = g.chunk_updates > 0 || g.upload_budget_kib > 0;
            // The meshes, once copied, are freed by a worker (`Streaming::free`).
            if !budgeted && self.pending_uploads.is_empty() && uploads.len() <= AUTO_UPLOADS_AT_ONCE
            {
                horizon_client::spans::time("upload", || {
                    for (key, mesh) in &uploads {
                        renderer.upload(*key, mesh);
                    }
                });
                self.streaming.free(uploads);
            } else {
                // Horizon's chunk-update and upload budgets: the nearest
                // sections go first, the rest wait for later frames; a newer
                // mesh of a waiting section replaces it, and sections of
                // chunks no longer loaded are dropped.
                let pending = &mut self.pending_uploads;
                let chunks = &self.world.chunks;
                let mut spent = Vec::new();
                let centre = self.streaming.center;
                // Section keys count from the world's bottom (`origin`'s min_y + y * 16).
                let bottom = f64::from(self.world.bottom_y());
                let cam_y = self
                    .player
                    .as_ref()
                    .map_or(4, |p| ((p.position.y - bottom) / 16.0).floor() as i32);
                pending.push_batch_for_chunks(uploads, chunks, (centre, cam_y), &mut spent);
                let (limit, budget) = if budgeted {
                    (
                        g.chunk_updates as usize,
                        u64::from(g.upload_budget_kib) * 1024,
                    )
                } else {
                    (0, 0)
                };
                let (mut count, mut bytes) = (0, 0u64);
                // Without the player's budgets, uploads stop once they took this
                // frame's share (`UploadPace::budget`: a quarter of the recent frame
                // time, more with a backlog, at most 2 ms; at least one goes): a burst
                // of finished meshes spreads over frames, nearest first.
                let auto = (!budgeted).then(|| self.upload_pace.budget(pending.len(), arriving));
                let started = Instant::now();
                let upload_span = horizon_client::spans::guard("upload_queue");
                while !pending.is_empty() {
                    if (limit > 0 && count >= limit)
                        || auto.is_some_and(|time| !spent.is_empty() && started.elapsed() >= time)
                    {
                        break;
                    }
                    let Some((_, mesh)) = pending.peek_nearest() else {
                        break;
                    };
                    let size = horizon_client::streaming::upload_mesh_bytes(mesh);
                    if budget > 0 && bytes > 0 && bytes + size > budget {
                        break;
                    }
                    let (key, mesh) = pending.pop_nearest().expect("checked above");
                    renderer.upload(key, &mesh);
                    // A deferred section uploads nothing: not a chunk update.
                    count += usize::from(!mesh.deferred);
                    spent.push((key, mesh));
                    bytes += size;
                }
                drop(upload_span);
                self.streaming.free(spent);
            }
            renderer.remove_columns(unloaded.iter().map(|c| (c.x, c.z)));
            // Sections whose mesh the arena refused: meshed again, as an edit's section
            // is, once their retry comes due. The mesh is dropped with the uploads above,
            // so this is the only way back for them.
            renderer.queue_upload_retries(&mut self.world.dirty_sections, now);
            // Meshes in the works are the view's terrain while it is new, then edits'.
            let meshing = self.streaming.busy() || !self.pending_uploads.is_empty();
            let sampling = self.lod.as_ref().is_some_and(|lod| lod.sampling());
            let lod_removals_pending = self
                .lod
                .as_ref()
                .is_some_and(|lod| lod.has_pending_removals());
            renderer.set_terrain_loading(
                arriving || (meshing && self.view_arrival.recent(now)) || sampling,
            );
            // A distance drop already requested a release and will do so again
            // when the smaller view settles (#19332). It covers the join too.
            if self.release_when_settled {
                self.release_after_join = None;
            }
            // Far-tile removals wait in `Lod::removed_pending` for replacement
            // meshes, then upload and fade out in `Renderer` (`lod_batch_pending`),
            // so none of those states are settled yet.
            let idle = (release_due || self.release_after_join.is_some())
                && !arriving
                && !meshing
                && !sampling
                && !lod_removals_pending
                && !renderer.lod_batch_pending();
            if release_due && idle {
                set_release_pending(
                    &mut self.release_when_settled,
                    &mut self.release_last_unload,
                    false,
                );
                renderer.release_settled_memory();
                self.pending_uploads.shrink_to_fit();
                settled = true;
            } else if release_joined_view(
                &mut self.release_after_join,
                radius < 0 || view_arriving,
                idle,
                now,
            ) {
                // Workers idle with pages freed by other threads after the initial load.
                // Collect those pages, keeping the tables and renderer sized for this view.
                horizon_threads::release_everywhere();
            }
            if let (Some(lod), Some(player)) = (&mut self.lod, &self.player) {
                let lod_distance = far_distance.min(horizon_client::lod::MAX_CHUNKS);
                lod.set_near_loading(self.streaming.terrain_loading());
                lod.set_reduced_detail(far_reduced);
                // The covered columns change only with the complete ones and
                // the render area: rebuilt then, not every frame.
                let at = (
                    renderer.lod_detail_revision(),
                    self.streaming.center,
                    self.streaming.radius,
                );
                let covered = (self.lod_covered_at != Some(at)).then(|| {
                    self.lod_covered_at = Some(at);
                    horizon_client::spans::time("lod_covered_set", || {
                        renderer
                            .lod_detail_columns()
                            .filter(|&(x, z)| {
                                horizon_client::streaming::in_view_distance(at.1, at.2, x, z)
                            })
                            .collect()
                    })
                });
                // Far terrain's finest tiles stand where full-detail terrain
                // ends: on a server, where it stops sending chunks, often well
                // inside the render distance. Thousands of chunk-sized tiles
                // between the two filled in long after the coarser ones.
                let detail = self.remote.as_ref().map_or(self.streaming.radius, |r| {
                    self.streaming.radius.min(r.sent_radius())
                });
                let camera = [player.position.x, player.position.y, player.position.z];
                let meshes = horizon_client::spans::time("lod_update", || {
                    lod.update(camera, detail, lod_distance, covered, lod_aim)
                });
                let removed = lod.removed();
                // Far tiles leaving are this shrink's unload, as a column
                // leaving is a render distance shrink's (`release_settled`,
                // #19332): a LOD-only shrink arms no column unload.
                record_release_unload(
                    self.release_when_settled,
                    &mut self.release_last_unload,
                    !removed.is_empty(),
                    now,
                );
                renderer.queue_lods(meshes, removed, lod.take_cutout());
                // A finished job can hold hundreds of tiles: spread them
                // over frames rather than stall one.
                horizon_client::spans::time("lod_upload", || {
                    renderer.upload_lods(std::time::Duration::from_millis(2))
                });
            }
        }
        // A headless server has no renderer block above: its own view settled
        // after a render-distance drop (`follow_distances`), so shrink its
        // streaming maps and collect its heap, as the window does (#19332).
        if self.renderer.is_none() && self.release_settled_now(now) && !self.streaming.busy() {
            set_release_pending(
                &mut self.release_when_settled,
                &mut self.release_last_unload,
                false,
            );
            if release_drops_starts(self.pregen_level(), self.dim) {
                self.streaming.forget_kept_starts();
            }
            if let Some(host) = self.lan.as_mut() {
                host.hub.encoder.shrink_to_fit();
                host.states.shrink_to_fit();
            }
            settled = true;
        }
        if settled {
            self.shrink_level_tables();
            horizon_threads::release_everywhere();
            log::info!("{}", horizon_threads::release_summary());
        }
        if now.duration_since(self.trimmed_at) >= TRIM_EVERY {
            self.trimmed_at = now;
            horizon_client::spans::time("trim_room", || self.trim_room());
        }
        if self.renderer.is_none() && self.remote.is_none() && self.level_pass.first {
            prune_server_lod_decoded_periodically(&self.save, &self.levels, now);
        }
    }
    /// A map or list keeps the room of its fullest moment. These hold an entry for each column,
    /// mob or block entity of the level, so a smaller view that has settled needs far less of it.
    pub(in crate::game) fn shrink_level_tables(&mut self) {
        self.streaming.shrink_to_fit();
        self.world.chunks.shrink_to_fit();
        self.world.inhabited.shrink_to_fit();
        self.world.block_entities.shrink_to_fit();
        self.block_ticks.shrink_to_fit();
        self.random_tick_sections.shrink_to_fit();
        self.portals.level.shrink_to_fit();
        self.mobs.shrink_to_fit();
        self.spawners.shrink_to_fit();
    }
    /// A list or table keeps the room of its fullest moment: a crowd that has left, or players who
    /// spread out and logged off, held that memory until a restart. Give back what is far above the
    /// need ([`horizon_core::room`]); anything in ordinary use keeps its room.
    fn trim_room(&mut self) {
        levels::trim_entity_lists!(
            self,
            creatures.projectiles,
            resident_entities.knots,
            resident_entities.general
        );
        self.block_ticks.trim();
        self.world.block_entities.trim();
        self.random_tick_sections.trim();
        self.portals.level.trim();
        for level in self.levels.parked.values_mut() {
            level.trim_room();
        }
        // One set of mob buffers serves every level in turn, so the busiest level sizes them.
        let parked = self.levels.parked.values().map(|level| level.mobs.len());
        let mobs = parked.fold(self.mobs.len(), usize::max);
        self.creatures.trim_scratch(mobs);
        self.particles.trim();
        self.resident_entities.table.get_mut().trim();
    }
    /// Run `f` inside a local player block-edit scope so writes record `World::immediate_sections`.
    pub(in crate::game) fn with_player_block_edit<T>(
        &mut self,
        f: impl FnOnce(&mut Self) -> T,
    ) -> T {
        self.world.begin_player_edit();
        let out = f(self);
        self.world.end_player_edit();
        out
    }

    /// Rebuild sections dirtied by player block edits and upload them before the current frame
    /// renders, matching vanilla's `LevelRenderer.compileSections`. With
    /// `prioritizeChunkUpdates == 2` nearby dirty sections follow, nearest first, within
    /// `NEARBY_MESH_BUDGET` (paused for `NEARBY_COOLDOWN_FRAMES` after an overrun); the rest
    /// stay with the workers. Under Threaded (`0`, default), no main-thread meshing occurs.
    pub(in crate::game) fn flush_immediate_meshes(&mut self, camera_block: Option<[i32; 3]>) {
        use horizon_client::streaming::immediate_mesh::{
            IMMEDIATE_MESH_LIMIT, NEARBY_IMMEDIATE_DIST_SQ,
        };
        let mode = self.settings.prioritize_chunk_updates;
        if mode == 0 || self.title.is_some() || self.renderer.is_none() {
            self.world.immediate_sections.clear();
            return;
        }
        let nearby = if mode >= 2
            && let Some(camera) = camera_block
            && self.player.is_some()
            && self.streaming.nearby_meshing_due()
        {
            self.world
                .nearby_dirty_sections(camera, NEARBY_IMMEDIATE_DIST_SQ, IMMEDIATE_MESH_LIMIT)
        } else {
            Vec::new()
        };
        if self.world.immediate_sections.is_empty() && nearby.is_empty() {
            return;
        }
        self.observe_light_edits();
        self.ask_edited_light_emission();
        let uploads = self
            .streaming
            .mesh_immediate(&mut self.world, mode, &nearby);
        if uploads.is_empty() {
            return;
        }
        if !self.pending_uploads.is_empty() {
            let mut spent = Vec::new();
            self.pending_uploads
                .remove_keys(uploads.iter().map(|(k, _)| *k), &mut spent);
            self.streaming.free(spent);
        }
        self.lod_observe_later(uploads.iter().map(|(key, _)| (key.0, key.2)));
        if let Some(renderer) = self.renderer.as_mut() {
            for (key, mesh) in &uploads {
                renderer.upload(*key, mesh);
            }
        }
        self.streaming.free(uploads);
    }
}

/// The chunk the window meshes and draws around: the player's own, unless the server centred
/// their chunk cache well away from them (a mod's view centre, horizon-rust/horizon#19219), where
/// the chunks it sends are. Within two chunks it is the player's: the cache centre lags a move
/// across a chunk border by a tick, and vanilla's view area follows the camera there anyway.
pub(in crate::game) fn view_center(own: (i32, i32), cache: (i32, i32)) -> (i32, i32) {
    // A server may send any `i32` centre: measured in `i64`, which no pair of them overflows.
    let away = (i64::from(cache.0) - i64::from(own.0))
        .abs()
        .max((i64::from(cache.1) - i64::from(own.1)).abs());
    if away > 2 { cache } else { own }
}

#[cfg(test)]
mod release_settled_tests {
    use super::{
        record_release_unload, release_drops_starts, release_joined_view, release_settled,
    };
    use std::time::{Duration, Instant};

    #[test]
    fn first_view_releases_once_even_with_intermittent_updates() {
        let start = Instant::now();
        let mut pending = Some(start);
        let mut update = |waiting, idle, secs| {
            release_joined_view(
                &mut pending,
                waiting,
                idle,
                start + Duration::from_secs(secs),
            )
        };
        assert!(!update(true, false, 3));
        assert!(!update(false, true, 5));
        assert!(!update(false, false, 6));
        assert!(update(false, true, 7));
        assert!(!update(true, false, 8));
        assert!(!update(false, true, 20));
    }

    /// A render distance shrink is released only after its unloads: a smaller view already
    /// resident, with nothing unloaded yet, is not settled; an unload arms it, and the release
    /// waits three quiet seconds after the last one (#19332).
    #[test]
    fn a_shrink_releases_only_after_its_unloads_go_quiet() {
        let start = Instant::now();
        assert!(!release_settled(
            false,
            Some(start),
            start + Duration::from_secs(60)
        ));
        assert!(
            !release_settled(true, None, start + Duration::from_secs(60)),
            "nothing unloaded yet: nothing has been freed to give back"
        );
        assert!(
            !release_settled(true, Some(start), start + Duration::from_millis(2999)),
            "unloads may still be coming"
        );
        assert!(release_settled(
            true,
            Some(start),
            start + Duration::from_secs(3)
        ));
    }

    /// A release that settles while a `/pregen` task is paused leaves its level's starts, and
    /// drops those of the other levels.
    #[test]
    fn a_release_keeps_the_starts_of_a_level_under_pregeneration() {
        assert!(!release_drops_starts(Some("overworld"), "overworld"));
        assert!(release_drops_starts(Some("the_nether"), "overworld"));
        assert!(release_drops_starts(None, "overworld"));
    }

    /// Turning far terrain off or draining `Lod::removed()` records an unload
    /// timestamp only when a release is armed and an active LOD/removal exists
    /// (#19332).
    #[test]
    fn far_unload_records_timestamp_only_when_armed_and_non_empty() {
        let t0 = Instant::now();
        let t1 = t0 + Duration::from_secs(1);
        let mut last = None;

        // Unarmed: nothing recorded even if LOD was active.
        record_release_unload(false, &mut last, true, t0);
        assert_eq!(last, None);

        // Armed, but no LOD / no removals: nothing recorded.
        record_release_unload(true, &mut last, false, t0);
        assert_eq!(last, None);

        // Armed and LOD turned off / tiles removed: timestamp recorded and refreshed.
        record_release_unload(true, &mut last, true, t0);
        assert_eq!(last, Some(t0));
        record_release_unload(true, &mut last, true, t1);
        assert_eq!(last, Some(t1));
    }
}

#[cfg(test)]
mod view_center_tests {
    use super::view_center;

    #[test]
    fn follows_the_cache_centre_only_when_it_moved_away() {
        assert_eq!(view_center((0, 0), (0, 0)), (0, 0));
        // A border crossing the server has not answered yet.
        assert_eq!(view_center((5, 5), (4, 5)), (5, 5));
        assert_eq!(view_center((5, 5), (7, 3)), (5, 5));
        // A mod's view centre far from the player.
        assert_eq!(view_center((5, 5), (8, 5)), (8, 5));
        assert_eq!(view_center((0, 0), (-40, 120)), (-40, 120));
        // Any centre a server sends, however far, measures without overflowing.
        assert_eq!(view_center((0, 0), (i32::MIN, 0)), (i32::MIN, 0));
        assert_eq!(
            view_center((-1, 0), (i32::MAX, i32::MIN)),
            (i32::MAX, i32::MIN)
        );
    }
}

#[cfg(test)]
mod inhabited_unload_tests {
    use super::super::persist::{read_inhabited_time, write_inhabited_time};
    use horizon_client::{
        biome::Biomes,
        chunk::Chunk,
        save::{self, ChunkExtras},
        tick_chunk_membership::TickChunkMembership,
        world::World,
    };
    use horizon_world::registry::{BlockRegistry, BlockStateId};
    use std::sync::Arc;

    fn test_registry_and_biomes() -> (BlockRegistry, Biomes) {
        let facts: &[u8] = br#"{
            "defaults": {"minecraft:air": 0},
            "states": [["minecraft:air", true, false, "air", "minecraft:air"]]
        }"#;
        let registry = BlockRegistry::from_facts_json(facts).unwrap();
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("data/minecraft/worldgen/biome");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("plains.json"), br#"{"effects":{"water_color":0}}"#).unwrap();
        let resources =
            horizon_assets::resource_source::ResourceRoot::directory(root.path().to_path_buf());
        let biomes = Biomes::load_for_server(&resources).unwrap();
        (registry, biomes)
    }

    #[test]
    fn unloading_a_chunk_prunes_inhabited_and_preserves_saved_round_trip() {
        let (registry, biomes) = test_registry_and_biomes();
        let mut world = World::new(BlockStateId(0), 0);
        let mut tick_chunks = TickChunkMembership::default();
        tick_chunks.synchronize(&world.chunks);

        let key = (3, -2);
        let other = (4, -2);
        world
            .chunks
            .insert(key, Arc::new(Chunk::empty(key.0, key.1)));
        world
            .chunks
            .insert(other, Arc::new(Chunk::empty(other.0, other.1)));
        world.inhabited.insert(key, 4321);
        world.inhabited.insert(other, 77);

        // Save runs synchronously before unload drops per-chunk world state.
        let mut saved_chunk = (*world.chunks[&key]).clone();
        let mut extras = ChunkExtras::default();
        write_inhabited_time(&world.inhabited, key, &mut extras);
        saved_chunk.saved = Some(Arc::new(extras));
        let encoded = save::encode(&saved_chunk, &registry, &biomes);

        // Unload before `tick_chunks` observes the addition: `TickChunkMembership`
        // cancels Added+Removed, yet `unload_chunk_contents` still prunes `inhabited`.
        assert!(world.unload_chunk(key).is_some());
        world.unload_chunk_contents(&[key]);
        tick_chunks.synchronize(&world.chunks);
        assert!(tick_chunks.removed().is_empty());
        assert!(!world.inhabited.contains_key(&key));
        assert_eq!(world.inhabited.get(&other), Some(&77));

        // Reloading the encoded chunk restores `InhabitedTime`.
        let reloaded = save::decode(&encoded, &registry, &biomes).unwrap();
        read_inhabited_time(&mut world.inhabited, key, reloaded.saved.as_deref());
        world.chunks.insert(key, Arc::new(reloaded));
        assert_eq!(world.inhabited.get(&key), Some(&4321));

        // Unsaved increments on an unmodified chunk drop on unload and are not kept on reload.
        *world.inhabited.entry(key).or_insert(0) += 679;
        assert_eq!(world.inhabited.get(&key), Some(&5000));
        assert!(world.unload_chunk(key).is_some());
        world.unload_chunk_contents(&[key]);
        assert!(!world.inhabited.contains_key(&key));

        let reloaded_again = save::decode(&encoded, &registry, &biomes).unwrap();
        read_inhabited_time(&mut world.inhabited, key, reloaded_again.saved.as_deref());
        assert_eq!(world.inhabited.get(&key), Some(&4321));
    }
}

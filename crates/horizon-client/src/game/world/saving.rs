//! The save screen freezes simulation, but keeps pumping window events while
//! snapshots are prepared in small batches and the region workers drain.
use super::{ClientQuit, Game, loading_frame};
use horizon_client::{Result, fast_hash::FxHashSet, hud::HudBatch, text::Text};
use mod_api::{ClosingSaveOperation, ClosingSaveStage};
use std::{
    collections::{HashSet, VecDeque},
    time::{Duration, Instant},
};

pub(super) struct ClosingSave {
    pub quit: bool,
    close: bool,
    reply: Option<std::sync::mpsc::Sender<String>>,
    started: Instant,
    /// When the quit exit started waiting for an in-flight screenshot;
    /// the wait is bounded (`SCREENSHOT_EXIT_HOLD`) so no capture state
    /// can hang the exit.
    screenshot_hold_started: Option<Instant>,
    stage: Stage,
    disconnect_reason: Option<Text>,
}
/// Snapshots of the `owed` columns are saved as not lit. The level's own chunks are left as
/// they are.
fn unlit(
    chunks: &mut [std::sync::Arc<horizon_client::chunk::Chunk>],
    owed: &FxHashSet<(i32, i32)>,
) {
    for chunk in chunks {
        if chunk.lit && owed.contains(&(chunk.x, chunk.z)) {
            std::sync::Arc::make_mut(chunk).lit = false;
        }
    }
}

impl ClosingSave {
    pub(super) fn disconnecting(&self) -> bool {
        self.disconnect_reason.is_some()
    }

    /// The integrated server is saving the world as it stops.
    #[cfg(target_os = "ios")]
    pub(super) fn server_stopping(&self) -> bool {
        matches!(self.stage, Stage::Server)
    }
}

enum Stage {
    Generation,
    /// The chunks left to snapshot, and the columns that owed light when the stage began. No
    /// tick, streaming update or light result runs while a closing save is pending, so that set
    /// holds for the whole stage.
    Chunks(VecDeque<(i32, i32)>, FxHashSet<(i32, i32)>),
    // No simulation between batches. Keep the same payload histories for
    // all chunks in the frozen level, including across frame boundaries.
    Entities(VecDeque<(i32, i32)>, Box<save::EntitySnapshot>),
    Writes {
        retry_attachments: bool,
    },
    Server,
    Quit,
}

/// Joining a stopped server can surface its tick error and immediately end
/// the event loop. Keep polling export output and its manifest first.
pub(super) fn integrated_save_ready(stopped: bool, pending_mod_export: bool) -> bool {
    stopped && !pending_mod_export
}

// Bound the work in both sparse and block-entity-heavy worlds. A single chunk
// is indivisible; check the time budget after each snapshot, not each batch.
const SNAPSHOTS_PER_FRAME: usize = 16;
const SNAPSHOT_BUDGET: Duration = Duration::from_millis(2);

/// How long a quit may wait for an in-flight screenshot before dropping
/// it and exiting anyway. A readback and its PNG write take well under
/// this; the bound only fires when no frame can ever complete the
/// capture (a suspended renderer, a lost device), paths that must not
/// hang the exit.
const SCREENSHOT_EXIT_HOLD: Duration = Duration::from_secs(10);

fn screenshot_hold_expired(started: Option<Instant>, now: Instant) -> bool {
    started.is_some_and(|started| now.duration_since(started) > SCREENSHOT_EXIT_HOLD)
}

use horizon_client::{lan::provenance::maybe_disk_codec, save};
use horizon_core::{
    nbt::Tag,
    provenance::{Held, Location, Pass, Place},
};
type ChunkProvenance = Vec<(Place, Vec<Held>)>;

/// The item of the decorated pot at `pos` as slot 0 of the block, in `view`. An ID the view
/// gives a stack without one goes into the pot's saved data.
pub(in crate::game) fn provenance_pot(
    view: &mut horizon_client::lan::provenance::View<'_>,
    world: &mut horizon_client::world::World,
    items: &horizon_client::items::Items,
    at: Location,
) {
    let Location::Block { pos, .. } = at else {
        return;
    };
    let Some(mut tag) = super::spill::saved_entity(world, pos) else {
        return;
    };
    let mut item = maybe_disk_codec(true, || super::machines::pot_item(&tag, items));
    let before = item.as_ref().map(|item| item.stack_id);
    view.slot(at, &mut item);
    if let Some(item) = &item
        && before.is_some_and(|id| !id.same_id(item.stack_id))
        && let Tag::Compound(map) = &mut tag
    {
        let saved = maybe_disk_codec(true, || save::item_to_nbt(item));
        map.insert("item".into(), saved);
        super::spill::put_saved_entity(world, pos, tag);
    }
}

pub(in crate::game) fn placed_shulker(
    dim: u32,
    pos: [i32; 3],
    id: horizon_core::provenance::StackId,
    item: std::sync::Arc<str>,
) -> Held {
    Held {
        at: Location::Block {
            dim,
            pos,
            slot: horizon_core::provenance::BLOCK_SELF_SLOT,
        },
        id,
        item,
        count: 1,
        max: 1,
        origin: horizon_core::provenance::Origin::Kept,
    }
}

impl Game<'_> {
    pub(in crate::game) fn collect_chunk_provenance(
        &mut self,
        chunks: impl IntoIterator<Item = (i32, i32)>,
    ) -> Option<ChunkProvenance> {
        let mut host = self.lan.as_mut()?.hub.provenance_host_mut()?;
        let dim = horizon_client::lan::provenance::dimension_id(self.dim.id());
        let max_stack =
            |stack: &horizon_client::items::ItemStack| stack.max_stack_size(world_items!(self));
        let mut census = Vec::new();
        for (cx, cz) in chunks {
            let mut self_ids = Vec::new();
            if let Some(extras) = self
                .world
                .chunks
                .get_chunk(cx, cz)
                .and_then(|chunk| chunk.saved.as_ref())
            {
                for &((x, y, z), id) in &extras.block_stack_ids {
                    let state = self.world.block(x, y, z);
                    self_ids.push(placed_shulker(
                        dim,
                        [x, y, z],
                        id,
                        self.res.facts().get(state).item.clone(),
                    ));
                }
            }
            let mut view = host.census_view(&max_stack);
            let blocks = &mut self.world.block_entities;
            let positions: Vec<_> = blocks.in_chunk((cx, cz)).copied().collect();
            for (x, y, z) in positions {
                let pos = (x, y, z);
                if blocks
                    .get(&pos)
                    .is_none_or(|entity| entity.slots().is_empty())
                {
                    continue;
                }
                let asleep = blocks.is_asleep(&pos);
                if let Some(entity) = blocks.get_mut(&pos) {
                    for (slot, stack) in entity.slots_mut().iter_mut().enumerate() {
                        view.slot(
                            Location::Block {
                                dim,
                                pos: [x, y, z],
                                slot: slot as u16,
                            },
                            stack,
                        );
                    }
                }
                if asleep {
                    blocks.sleep(pos);
                }
            }
            // A decorated pot keeps its item in the chunk's saved data, not in a block entity.
            // One that still has its loot table rolls it at its first use: no item is there yet.
            let pot = Tag::String("minecraft:decorated_pot".into());
            let pots: Vec<Tag> = (self.world.chunks.get_chunk(cx, cz))
                .and_then(|chunk| chunk.saved.as_ref())
                .into_iter()
                .flat_map(|saved| &saved.block_entities)
                .filter(|tag| tag.get("id") == Some(&pot) && tag.get("LootTable").is_none())
                .cloned()
                .collect();
            for tag in pots {
                let at = |key| match tag.get(key) {
                    Some(&Tag::Int(v)) => Some(v),
                    _ => None,
                };
                let (Some(x), Some(y), Some(z)) = (at("x"), at("y"), at("z")) else {
                    continue;
                };
                // As pot_data: a tag left where the block is no longer a pot is not a pot's.
                let state = self.world.block(x, y, z);
                if &*self.res.facts().get(state).name != "minecraft:decorated_pot" {
                    continue;
                }
                let at = Location::Block {
                    dim,
                    pos: [x, y, z],
                    slot: 0,
                };
                provenance_pot(&mut view, &mut self.world, world_items!(self), at);
            }
            if view.changed_ids() {
                // The IDs assigned by this census belong in the same save.
                self.world.modified.insert((cx, cz));
            }
            self_ids.extend(view.finish());
            census.push((Place::Chunk { dim, cx, cz }, self_ids));
        }
        Some(census)
    }

    /// Whether the chunk at `key` is a stand-in ([`horizon_client::chunk::Chunk::stand_in`]): no
    /// save writes it, so none may tell that what it holds is on the disk.
    pub(in crate::game) fn is_stand_in(&self, key: (i32, i32)) -> bool {
        (self.world.chunks.get(&key)).is_some_and(|chunk| chunk.stand_in)
    }

    /// Takes the stand-ins out of a census of chunks that were saved.
    fn keep_saved_places(&self, census: &mut ChunkProvenance) {
        census.retain(|(place, _)| {
            !matches!(*place, Place::Chunk { cx, cz, .. } if self.is_stand_in((cx, cz)))
        });
    }

    /// Empties the stand-ins of a census of chunks that unload: nothing keeps what they hold.
    pub(in crate::game) fn empty_stand_ins(&self, census: &mut ChunkProvenance) {
        for (place, held) in census {
            if matches!(*place, Place::Chunk { cx, cz, .. } if self.is_stand_in((cx, cz))) {
                held.clear();
            }
        }
    }

    pub(in crate::game) fn publish_provenance_census(
        &self,
        pass: Pass,
        census: &[(Place, Vec<Held>)],
    ) {
        let Some(host) = self.lan.as_ref() else {
            return;
        };
        for (place, held) in census {
            let Some(ledger) = host.hub.provenance_host() else {
                return;
            };
            ledger.census(host.hub.ticks, pass, *place, held);
        }
    }
}

impl Game<'_> {
    /// Save the level's chunk tickets: `/forceload`'s in vanilla's `chunk_tickets.dat`, the
    /// mods' in Horizon's own `mod_chunk_tickets.dat`. Either that fails to write leaves its file
    /// as it was and is a `TicketSaveError`: the caller saves the rest first.
    pub(super) fn save_chunk_tickets(&self) -> Result<()> {
        // A portal's ticket is held by the region that owns its ground; one the server has for that ground too
        // waits for the region to take it.
        let mut portal = self.tickets.portal_tickets().to_vec();
        for slot in self
            .regions
            .resident
            .get(&self.dim)
            .iter()
            .flat_map(|s| &s.games)
        {
            for ticket in slot.portal_tickets().iter().cloned() {
                horizon_client::ticket_levels::carry_timed(&mut portal, ticket);
            }
        }
        let commanded = self
            .save
            .save_chunk_tickets(self.streaming.commanded(), &portal);
        let mods = self
            .save
            .save_mod_tickets(self.streaming.mod_tickets(), |slot| {
                mod_api::TicketController::from_slot(slot).map(|c| c.id())
            });
        commanded.and(mods).map_err(|error| {
            super::persist::TicketSaveError(format!("{}: {error}", self.dim.id())).into()
        })
    }
    fn save_level_attachments(&self) -> Result<()> {
        self.save
            .save_attachments(&self.world.attachments)
            .map_err(|error| {
                super::persist::AttachmentSaveError(format!("{}: {error}", self.dim.id())).into()
            })
    }

    /// Drop the history of released mod tickets a save has taken in.
    fn forget_saved_ticket_releases(&mut self) {
        if let Some(carried) = self.save.carries_mod_tickets() {
            self.streaming.forget_released_mod_tickets(carried);
        }
    }
    pub(super) fn begin_closing_save(&mut self, quit: bool) -> Result<()> {
        if quit {
            self.cancel_export_on_quit();
            self.client_quit.set(ClientQuit::ShuttingDown);
        } else {
            self.interrupt_export_for_world_exit("export interrupted because the world closed");
        }
        if let Some(save) = &mut self.pending_save {
            save.quit |= quit;
            return Ok(());
        }
        if self.title.is_some() || self.saved_for_exit {
            // A quit from the title still needs the event loop to finish.
            self.pending_save = Some(ClosingSave {
                quit,
                close: true,
                reply: None,
                started: Instant::now(),
                screenshot_hold_started: None,
                stage: Stage::Quit,
                disconnect_reason: None,
            });
            return Ok(());
        }
        self.pending_autosave_notification = false;
        if self.integrated.is_some() {
            // Minecraft.disconnect: the client logs out before its server halts.
            self.client_logging_out();
        }
        // Stop client-side terrain work before the integrated server is shut down. The
        // server's own stop path aborts its workers, but the window's streaming registration
        // is dropped only after the event loop exits and would otherwise wait for queued work.
        self.streaming.abort_generation();
        if let Some(integrated) = &self.integrated {
            integrated.request_stop();
            self.pending_save = Some(ClosingSave {
                quit,
                close: true,
                reply: None,
                started: Instant::now(),
                screenshot_hold_started: None,
                stage: Stage::Server,
                disconnect_reason: None,
            });
        } else if self.remote.is_some() {
            if !quit {
                return self.leave_server(None);
            }
            self.client_logging_out();
            if let Some(mut remote) = self.remote.take() {
                remote.session.disconnect();
            }
            self.saved_for_exit = true;
            self.pending_save = Some(ClosingSave {
                quit,
                close: true,
                reply: None,
                started: Instant::now(),
                screenshot_hold_started: None,
                stage: Stage::Quit,
                disconnect_reason: None,
            });
        } else {
            self.close_container();
            // The inventory's 2x2 that waited behind a crafting table.
            self.return_menu_items();
            self.award_custom_stat("leave_game", 1);
            self.lan_close(false);
            self.free_player_beds()?;
            self.pending_save = Some(ClosingSave {
                quit,
                close: true,
                reply: None,
                started: Instant::now(),
                screenshot_hold_started: None,
                stage: Stage::Generation,
                disconnect_reason: None,
            });
        }
        self.capture(false);
        Ok(())
    }

    pub(super) fn begin_integrated_disconnect(&mut self, reason: Text) -> Result<()> {
        self.begin_closing_save(false)?;
        if let Some(save) = &mut self.pending_save {
            save.disconnect_reason = Some(reason);
        }
        Ok(())
    }

    /// Control saves acknowledge only after durable completion, while their
    /// snapshot work is spread across event-loop turns too.
    pub(super) fn begin_control_save(
        &mut self,
        all: bool,
        reply: std::sync::mpsc::Sender<String>,
    ) -> Result<()> {
        self.save.check_storage()?;
        if self.pending_save.is_some() {
            return Err("a world save is already in progress".into());
        }
        self.pending_autosave_notification = false;
        if all {
            self.world
                .modified
                .extend(self.world.chunks.keys().copied());
        }
        self.keys.clear();
        self.physical_keys.clear();
        self.left = false;
        self.right = false;
        self.pending_save = Some(ClosingSave {
            quit: false,
            close: false,
            reply: Some(reply),
            started: Instant::now(),
            screenshot_hold_started: None,
            stage: Stage::Generation,
            disconnect_reason: None,
        });
        Ok(())
    }

    /// The columns whose light is behind their blocks (`Streaming::owed_light`), marked to be
    /// saved: a draining save writes them without `isLightOn`, so loading lights them again.
    /// Nothing is lit here: blocks reach the disk without waiting for light.
    fn mark_owed_light(&mut self) -> FxHashSet<(i32, i32)> {
        let owed = self.streaming.owed_light(&self.world);
        for &key in &owed {
            self.world.mark_dirty(key);
        }
        owed
    }

    /// `true` means the window can exit. The session lock stays in Game until
    /// every snapshot has been queued and every writer has synced its files.
    pub(super) fn poll_closing_save(&mut self) -> Result<bool> {
        let Some(mut save) = self.pending_save.take() else {
            return Ok(false);
        };
        let mut result = (|| -> Result<bool> {
            if !matches!(save.stage, Stage::Server | Stage::Quit) {
                self.save.check_storage()?;
            }
            match &mut save.stage {
                Stage::Quit => Ok(true),
                Stage::Server => {
                    let server = self
                        .integrated
                        .as_ref()
                        .ok_or("the integrated server stopped with an error")?;
                    if !integrated_save_ready(server.stopped(), self.pending_mod_export()) {
                        return Ok(false);
                    }
                    // Drop/join only after completion; leave_server's teardown
                    // can then run without blocking on the server's writes.
                    if save.quit {
                        self.integrated.take().unwrap().stop()?;
                    } else {
                        self.leave_server(save.disconnect_reason.take())?;
                    }
                    Ok(true)
                }
                Stage::Generation => {
                    if save.started.elapsed() > Duration::from_secs(30) {
                        return Err("chunk generation did not finish before saving".into());
                    }
                    let deadline = Instant::now() + Duration::from_millis(2);
                    loop {
                        match self.streaming.prepare_poll_save(&mut self.world, deadline) {
                            horizon_client::streaming::SaveStep::Pending => break,
                            horizon_client::streaming::SaveStep::Full(chunk) => {
                                self.native_late_full_chunk_snapshot(&chunk);
                                self.streaming.save_finished(chunk);
                            }
                            horizon_client::streaming::SaveStep::Protos(protos) => {
                                self.native_proto_snapshots(&protos);
                                if self.streaming.submit_protos(protos) {
                                    self.sync_dirty_tick_chunks();
                                    self.restore_failed_chunks();
                                    let owed = self.mark_owed_light();
                                    save.stage = Stage::Chunks(
                                        self.world.modified.iter().copied().collect(),
                                        owed,
                                    );
                                }
                                break;
                            }
                        }
                    }
                    Ok(false)
                }
                Stage::Chunks(keys, owed) => {
                    let poi_claims = self.poi_claim_snapshot();
                    let started = Instant::now();
                    for _ in 0..SNAPSHOTS_PER_FRAME {
                        let Some(&key) = keys.front() else { break };
                        let mut chunks = self.with_entities(self.world.chunks.get(&key));
                        unlit(&mut chunks, owed);
                        self.native_full_chunk_snapshots(&chunks);
                        self.save.save_later_with_poi_claims(
                            &chunks,
                            &self.pack.assets.registry,
                            world_biomes!(self),
                            None,
                            Some(poi_claims.clone()),
                        )?;
                        self.world.modified.remove(&key);
                        keys.pop_front();
                        if started.elapsed() >= SNAPSHOT_BUDGET {
                            break;
                        }
                    }
                    if keys.is_empty() {
                        self.spawn_loaded_entities();
                        self.sweep_removals_before_save();
                        self.unique_entity_uuids();
                        save.stage = Stage::Entities(
                            self.world.chunks.keys().copied().collect(),
                            Box::new(self.persist.entity_snapshot()),
                        );
                    }
                    Ok(false)
                }
                Stage::Entities(keys, snapshot) => {
                    let started = Instant::now();
                    for _ in 0..SNAPSHOTS_PER_FRAME {
                        let Some(&key) = keys.front() else { break };
                        if self.world.chunks.get(&key).is_some_and(|c| {
                            c.entity_read != horizon_client::chunk::EntityRead::Unreadable
                        }) {
                            let chunks = self.entity_chunks(&HashSet::from([key]), false);
                            self.save.save_entity_snapshot(
                                chunks,
                                Default::default(),
                                false,
                                None,
                                None,
                                snapshot,
                            )?;
                        }
                        keys.pop_front();
                        if started.elapsed() >= SNAPSHOT_BUDGET {
                            break;
                        }
                    }
                    if keys.is_empty() {
                        self.prune_entity_memory();
                        self.save_raids();
                        let attachments = self.save_level_attachments();
                        let tickets = self.save_chunk_tickets();
                        // Nothing ticks during this save. It writes the level in place alone.
                        if self.levels.parked.is_empty() {
                            let save = self.regions.tasks.arrivals.begin_save();
                            self.arrivals_saved_here(save, 0);
                        }
                        self.save_game_metadata(false, true)?;
                        tickets?;
                        save.stage = Stage::Writes {
                            retry_attachments: attachments.is_err(),
                        };
                    }
                    Ok(false)
                }
                Stage::Writes { retry_attachments } => {
                    let players = self.finish_player_autosaves(false)?;
                    let chunks = self.save.writes_finished()?;
                    let metadata = self.world_writes.writes_finished()?;
                    if !chunks || !players || !metadata {
                        return Ok(false);
                    }
                    self.restore_failed_chunks();
                    self.save.ensure_durable()?;
                    self.check_player_saves()?;
                    if self.finish_arrivals_save() {
                        self.save_portal_arrivals(false);
                        return Ok(false);
                    }
                    self.check_portal_arrivals_saved()?;
                    self.save_random_sequences();
                    if *retry_attachments {
                        self.save_level_attachments()?;
                    }
                    self.message = Some(("Saved the game".into(), Instant::now()));
                    Ok(true)
                }
            }
        })();
        if let Err(error) = &result
            && save.close
            && !matches!(save.stage, Stage::Server | Stage::Quit)
            && error.is::<horizon_client::save::StorageFailed>()
        {
            self.save.flush().ok();
            if let Err(error) = self.world_writes.flush() {
                log::warn!("Horizon: an autosave's level.dat did not reach the disk: {error}");
            }
            result = self.finish_player_autosaves(true);
        }
        match result {
            Ok(true) => {
                if let Some(reply) = save.reply.take() {
                    let _ = reply.send(serde_json::json!({ "ok": true }).to_string());
                }
                if save.quit && !save.close {
                    // A window close during a control save still has to close
                    // containers and save the resulting inventory changes.
                    self.begin_closing_save(true)?;
                    return Ok(false);
                }
                if save.quit {
                    // A screenshot accepted above the pending-save gate (the
                    // keyboard's globals, and now the mouse's) is still in
                    // flight on the renderer or its writer: hold the exit
                    // (the caller keeps requesting redraws, which complete
                    // it) rather than dropping the accepted capture. The
                    // save is durable, so the rest of it only needs the
                    // `Quit` stage to be polled again.
                    if self.screenshot_outstanding() {
                        let hold_started = *save
                            .screenshot_hold_started
                            .get_or_insert_with(Instant::now);
                        if !screenshot_hold_expired(Some(hold_started), Instant::now()) {
                            save.stage = Stage::Quit;
                            self.pending_save = Some(save);
                            return Ok(false);
                        }
                        log::warn!(
                            "Horizon: quitting with a screenshot still in flight after \
                             {SCREENSHOT_EXIT_HOLD:?}; dropping it"
                        );
                    }
                    self.saved_for_exit = true;
                    Ok(true)
                } else {
                    if save.close && self.title.is_none() {
                        self.finish_perf();
                        self.finish_close_world()?;
                    }
                    self.clock.reset();
                    self.previous = Instant::now();
                    Ok(false)
                }
            }
            other => {
                if let Err(error) = &other
                    && let Some(reply) = save.reply.take()
                {
                    let _ =
                        reply.send(serde_json::json!({ "error": error.to_string() }).to_string());
                }
                // Keep ownership (and the lock) on errors too. Native shutdown
                // sees the same durable-write failure instead of declaring success.
                self.pending_save = Some(save);
                other
            }
        }
    }

    pub(super) fn render_closing_save(&mut self) -> Result<()> {
        let Some(save) = &self.pending_save else {
            return Ok(());
        };
        // A quit with no saving screen draws nothing — unless a screenshot
        // accepted above the gate is still queued or being read back, which
        // only a drawn frame completes; the exit waits for it in
        // `poll_closing_save`.
        if matches!(save.stage, Stage::Quit)
            && !self
                .renderer
                .as_ref()
                .is_some_and(|r| r.screenshot_in_flight())
        {
            return Ok(());
        }
        // disconnectWithSavingScreen: a GenericMessageScreen, its title and
        // no navigation.
        horizon_client::widgets::begin_screen(|| {
            horizon_client::widgets::ScreenInfo::new(
                "saving",
                super::screen_info::tr("menu.savingLevel", &[]),
            )
            .without_navigation()
        });
        let Some(renderer) = &self.renderer else {
            return Ok(());
        };
        let mut hud = HudBatch::new(
            [renderer.config.width, renderer.config.height],
            self.settings.gui_scale_inputs(),
        );
        let progress = match save.stage {
            Stage::Chunks(..) => Some(0.25),
            Stage::Entities(..) => Some(0.5),
            Stage::Writes { .. } => Some(0.9),
            _ => None,
        };
        let mut replacement = None;
        if !renderer.suspended
            && !matches!(save.stage, Stage::Quit)
            && mod_api::__private::listened(mod_api::HookId::ClosingSaveScreenDraw)
        {
            let operation = if !save.close {
                ClosingSaveOperation::ExplicitSave
            } else if save.quit {
                ClosingSaveOperation::QuitClient
            } else {
                ClosingSaveOperation::LeaveWorld
            };
            let stage = match save.stage {
                Stage::Generation => ClosingSaveStage::Generation,
                Stage::Chunks(..) => ClosingSaveStage::Chunks,
                Stage::Entities(..) => ClosingSaveStage::Entities,
                Stage::Writes { .. } => ClosingSaveStage::Writes,
                Stage::Server => ClosingSaveStage::Server,
                Stage::Quit => unreachable!("quit without a saving screen"),
            };
            self.native_closing_save_screen_draw(
                operation,
                stage,
                progress,
                &mut hud,
                &mut replacement,
            );
        }
        if replacement.is_none() {
            horizon_client::level_loading::draw_progress(
                &mut hud,
                &self.gui.atlas,
                "Saving world...",
                progress.unwrap_or(0.0),
            );
        }
        self.renderer
            .as_mut()
            .unwrap()
            .render(&loading_frame(&hud))?;
        Ok(())
    }

    /// `GameRenderer.tryTakeScreenshotIfNeeded`: while a local world without a
    /// saved icon is on the screen, grab the rendered frame once a second until
    /// the save has one. The Select World list shows it as the world's preview.
    pub(super) fn tick_world_icon(&mut self) {
        // Its grab would take a sequence's frame.
        if self.screenshot_sequence.is_some() || self.export.is_some() {
            return;
        }
        let Some(icon) = self.world_icon.as_ref() else {
            return;
        };
        if icon
            .last_attempt
            .is_some_and(|at| at.elapsed() < Duration::from_secs(1))
        {
            return;
        }
        if icon.path.is_file() {
            // tryTakeScreenshotIfNeeded's hasWorldScreenshot: it has one, stop asking.
            self.world_icon = None;
            return;
        }
        // takeAutoScreenshot only saves with every loaded section rendered, or
        // the icon would picture the holes the streamer has not filled yet.
        if self.streaming.pending() != 0
            || !self.pending_uploads.is_empty()
            || self.remote_backlog() != 0
        {
            return;
        }
        let Some(renderer) = self.renderer.as_mut() else {
            return;
        };
        // countRenderedSections() > 10: a client that joined its server
        // thread has nothing pending before the first chunks arrive, and the
        // icon would be only sky.
        if renderer.drawn_sections <= 10 {
            return;
        }
        if renderer.screenshot.is_some() || renderer.suspended {
            // F2's or an agent's screenshot owns the frame this time; ours
            // comes around again with the next attempt. A suspended
            // (minimised) renderer draws no frame to take ours either.
            return;
        }
        let path = icon.path.clone();
        if let Some(icon) = self.world_icon.as_mut() {
            icon.last_attempt = Some(Instant::now());
        }
        renderer.screenshot = Some(horizon_client::gfx::ScreenshotRequest {
            path,
            size: Some([64, 64]),
            scaled: false,
            background: true,
        });
    }
}

impl Game<'_> {
    /// Eager saves and asynchronous passes take their dirty keys before the
    /// encoder runs. Retry rejected snapshots that are still resident on the
    /// next level save, not on every tick.
    pub(super) fn restore_failed_chunks(&mut self) -> HashSet<(i32, i32)> {
        let failed = self.save.failed_chunk_writes();
        for &key in &failed {
            if self.world.chunks.contains_key(&key) {
                self.world.modified.insert(key);
            }
        }
        failed
    }

    /// Save the level in place: its changed chunks, its entities and its raids.
    pub(super) fn save_level(&mut self, wait: bool) -> Result<()> {
        self.save_level_pass(wait, wait, true)
    }

    /// Queue the level's snapshots for the writer and drain its generation, without waiting for
    /// the disk: what an idle close needs before it drops the level.
    pub(super) fn save_level_queued(&mut self) -> Result<()> {
        self.save_level_pass_inner(true, false, true, true, true)
    }

    /// Snapshot the tickets the living villagers in this game currently hold so a
    /// queued POI write records each block's live `free_tickets` (`PoiSection.pack`)
    /// without mutating a shared global slot across concurrent regions.
    pub(crate) fn poi_claim_snapshot(
        &self,
    ) -> std::sync::Arc<std::collections::HashMap<[i32; 3], i32>> {
        std::sync::Arc::new(crate::mobs::villager_brain::taken_poi_tickets(&self.mobs))
    }

    /// Publish the tickets the living villagers hold, so the POI records a
    /// chunk save queues write each record's live `free_tickets`
    /// (`PoiSection.pack`) instead of its type's max.
    #[allow(dead_code)]
    pub(crate) fn install_poi_claim_snapshot(&self) {
        self.save
            .install_poi_claim_snapshot(self.poi_claim_snapshot());
    }

    /// With `drain`, the generation and the saves in flight are waited for, and their proto
    /// chunks are saved here rather than by a worker (a save job of the streamer's pool is not
    /// the writer's, and nothing else would wait for it before the level goes). With `durable`,
    /// the writer is waited for too: the level's chunks, entities and attachments are on disk
    /// when this returns.
    ///
    /// With resident regions, none is brought home: each saves its own part on its own thread
    /// (region_saves.rs), and this writes what this game holds. A region's game writes its
    /// chunks and entities only; the level's own files are the server's.
    pub(super) fn save_level_pass(
        &mut self,
        drain: bool,
        durable: bool,
        publish_provenance: bool,
    ) -> Result<()> {
        self.save_level_pass_inner(drain, durable, publish_provenance, true, false)
    }

    pub(super) fn save_level_pass_inner(
        &mut self,
        drain: bool,
        durable: bool,
        publish_provenance: bool,
        notify_regions: bool,
        terminal_shutdown: bool,
    ) -> Result<()> {
        let region = self.regions.worker;
        if !self.region_write_allowed() {
            return Err(super::region_saves::RegionAbandoned.into());
        }
        // Check save admission before advancing any save round or touching state.
        self.admit_level_save()?;
        if terminal_shutdown {
            // Only on real shutdown / level close / `stop_region`: force-adopt every queued,
            // held, and waiting parcel for this dimension so no crossed entity is left stranded
            // outside disk. Non-shutdown `save-all` / `drain` must NOT bypass round gating or
            // write live limbo entities to unheld chunks.
            self.adopt_parcels_for_terminal_write();
        }
        if !region && !self.regions_hold_levels() {
            self.land_residents();
        }
        self.regions.entities_before_save = None;
        let mut partial_error = None;
        let mut attachments_failed = false;
        if !region {
            self.save_border();
            partial_error = self.save_chunk_tickets().err();
            self.forget_saved_ticket_releases();
        }
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            match self
                .streaming
                .prepare_save(&mut self.world, drain, deadline)
            {
                horizon_client::streaming::SaveStep::Full(chunk) => {
                    if !self.region_write_allowed() {
                        return Err(super::region_saves::RegionAbandoned.into());
                    }
                    self.native_late_full_chunk_snapshot(&chunk);
                    self.streaming.save_finished(chunk);
                }
                horizon_client::streaming::SaveStep::Protos(protos) => {
                    if !self.region_write_allowed() {
                        return Err(super::region_saves::RegionAbandoned.into());
                    }
                    self.native_proto_snapshots(&protos);
                    self.streaming.finish_save(protos, drain);
                    break;
                }
                horizon_client::streaming::SaveStep::Pending => unreachable!(),
            }
        }
        self.sync_dirty_tick_chunks();
        self.restore_failed_chunks();
        self.save_moved_items(|_, _, _| true);
        let owed = if drain {
            self.mark_owed_light()
        } else {
            FxHashSet::default()
        };
        let keys: Vec<_> = self.world.modified.iter().copied().collect();
        let census = self.collect_chunk_provenance(keys.iter().copied());
        // The level's attachments stay with the server's game (`World::lend` leaves them).
        if !region && let Err(error) = self.save_level_attachments() {
            attachments_failed = true;
            partial_error.get_or_insert(error);
        }
        if !self.region_write_allowed() {
            return Err(super::region_saves::RegionAbandoned.into());
        }
        let mut chunks = self.with_entities(keys.iter().filter_map(|k| self.world.chunks.get(k)));
        unlit(&mut chunks, &owed);
        self.native_full_chunk_snapshots(&chunks);
        let poi_claims = self.poi_claim_snapshot();
        if !self.region_write_allowed() {
            return Err(super::region_saves::RegionAbandoned.into());
        }
        let fence = self.regions.abandoned.as_deref();
        self.save.save_later_with_poi_claims(
            &chunks,
            &self.pack.assets.registry,
            world_biomes!(self),
            fence,
            Some(poi_claims),
        )?;
        // A refused submission must leave the next sweep or save able to retry.
        for key in &keys {
            self.world.modified.remove(key);
        }
        // Prepare entities while the chunk writer runs, then use one barrier.
        if !drain {
            self.world.modified.autosaved(&keys, Instant::now());
        }
        if let Err(error) = self.save_entities_with(false, terminal_shutdown) {
            if !error.is::<super::persist::LimboEntityReadError>() {
                return Err(error);
            }
            // The ticket error comes first: an idle close handles it.
            if partial_error.is_some() {
                log::warn!("Horizon: the save also failed to read limbo entities: {error}");
            } else {
                partial_error = Some(error);
            }
        }
        if !region {
            self.save_raids();
        }
        if terminal_shutdown && !region {
            self.save.write_refused(durable)?;
        }
        if durable || census.is_some() {
            if !self.region_write_allowed() {
                return Err(super::region_saves::RegionAbandoned.into());
            }
            let result = if durable && (region || self.has_active_resident_regions()) {
                // A neighbour may have replaced a record of these meanwhile: that is waited for too.
                (self.save.flush_queued()).and_then(|()| self.save.flush_columns(&keys))
            } else if durable {
                self.save.flush()
            } else {
                self.save.flush_columns(&keys)
            };
            let failed = self.restore_failed_chunks();
            result?;
            if let Some(mut census) = census {
                self.keep_saved_places(&mut census);
                if !failed.is_empty() {
                    census.retain(|(place, _)| {
                        !matches!(place, Place::Chunk { cx, cz, .. } if failed.contains(&(*cx, *cz)))
                    });
                }
                if publish_provenance {
                    self.publish_provenance_census(Pass::Save, &census);
                } else {
                    self.pending_provenance_saves.extend(census);
                }
            }
            if durable {
                self.save.ensure_durable()?;
            }
        }
        if !region
            && !attachments_failed
            && mod_api::__private::listened(mod_api::HookId::LevelSave)
        {
            self.native_level_save(self.dim.id());
        }
        // Only after the server's own write succeeds, advance the save round and notify resident
        // regions (waiting boundedly when `durable` is set).
        if notify_regions && !region && self.has_active_resident_regions() {
            self.ask_regions_to_save(durable);
            self.dispatch_region_save_ask(durable, !durable && !terminal_shutdown);
        }
        if let Some(error) = partial_error {
            return Err(error);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_screenshot_exit_hold_expires() {
        let now = Instant::now();
        // No hold in progress, and a hold just started: the exit waits.
        assert!(!screenshot_hold_expired(None, now));
        assert!(!screenshot_hold_expired(Some(now), now));
        // A hold older than the bound: the exit gives up the capture
        // instead of polling for it forever.
        assert!(screenshot_hold_expired(
            Some(now - SCREENSHOT_EXIT_HOLD - Duration::from_secs(1)),
            now
        ));
    }
}

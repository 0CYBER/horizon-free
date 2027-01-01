//! Forced chunks, tickets, synchronous full-column loading, level alias, and band control.
use super::*;
use crate::{
    mod_chunk_tickets::{ModTicket, ModTickets},
    world::World,
};
use horizon_core::chunk_alias::LevelAlias;
use horizon_world::worldgen::decoration_order::PlayerChunks;
use std::collections::HashSet;

/// An update paused before removing its out-of-range live chunks.
/// `ChunkPos.isValid` / `ChunkPyramid.MAX_CHUNK_COORDINATE_VALUE`: the largest chunk coordinate
/// `Level.isInValidBounds` accepts on x or z.
pub const MAX_CHUNK_COORDINATE: i32 = 2_097_061;

/// Whether `(x, z)` lies within `ChunkPos.isValid` (`MAX_CHUNK_COORDINATE` on both axes).
pub fn chunk_pos_is_valid(x: i32, z: i32) -> bool {
    x.unsigned_abs().max(z.unsigned_abs()) <= MAX_CHUNK_COORDINATE as u32
}

/// Extra-area radius pushed while synchronously loading a column to `FULL`: `0` finishes the
/// column's 3x3 (`radius + 1 = 1`) so its light job can run and complete.
pub(super) const FULL_WAIT_RADIUS: i32 = 0;

/// Initial ticks left on a vanilla `TicketType.UNKNOWN` ticket (`timeout = 1`).
/// Decremented on each normal chunk tick and removed once `< 0`, so a ticket placed during
/// tick T survives T+1 and expires at T+2.
pub(super) const UNKNOWN_TICKET_TIMEOUT: i32 = 1;

/// Result of starting a synchronous `FULL` column load (`Streaming::begin_full_column`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FullColumnStart {
    /// Already resident and lit (`FULL`).
    Ready,
    /// Streaming is paused or generation was aborted; the column cannot be loaded now.
    Unavailable,
    /// Temporary wait area and `UNKNOWN` ticket placed; pump with [`Streaming::pump_column`]
    /// and finish with [`Streaming::end_full_column`].
    Loading,
}

/// Result of one turn of [`Streaming::pump_column`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PumpColumn {
    /// The column is now resident and lit (`FULL`).
    Ready,
    /// Work is still in progress (or newly loaded columns need game-side fixups/hooks).
    Progress,
    /// Generation failed, was aborted, or cannot make further progress.
    Failed,
}

/// Short-lived `TicketType.UNKNOWN` tickets (timeout 1) and `ServerChunkCache.getChunk`'s
/// 4-slot recent `FULL` lookup cache.
#[derive(Default)]
pub(super) struct UnknownTickets {
    /// Live tickets: `(chunk_pos, ticks_left)`. Starts at `UNKNOWN_TICKET_TIMEOUT` (1),
    /// decremented on each normal chunk tick and dropped once `< 0`.
    pub(super) tickets: Vec<((i32, i32), i32)>,
    /// 4-slot MRU cache of recent `FULL` lookups (index 0 most recent).
    pub(super) recent_full: [Option<(i32, i32)>; 4],
}

impl UnknownTickets {
    pub(super) fn is_empty(&self) -> bool {
        self.tickets.is_empty()
    }
    pub(super) fn contains(&self, key: (i32, i32)) -> bool {
        self.tickets.iter().any(|&(k, _)| k == key)
    }
    pub(super) fn is_recent(&self, key: (i32, i32)) -> bool {
        self.recent_full.contains(&Some(key))
    }
    pub(super) fn touch_recent(&mut self, key: (i32, i32)) {
        self.recent_full.rotate_right(1);
        self.recent_full[0] = Some(key);
    }
    pub(super) fn clear_recent(&mut self) {
        self.recent_full = [None; 4];
    }
    pub(super) fn add(&mut self, key: (i32, i32)) {
        if let Some((_, ticks_left)) = self.tickets.iter_mut().find(|(k, _)| *k == key) {
            *ticks_left = UNKNOWN_TICKET_TIMEOUT;
        } else {
            self.tickets.push((key, UNKNOWN_TICKET_TIMEOUT));
        }
    }
    pub(super) fn remove(&mut self, key: (i32, i32)) {
        self.tickets.retain(|&(k, _)| k != key);
    }
    pub(super) fn purge(&mut self) {
        self.clear_recent();
        self.tickets.retain_mut(|(_, ticks_left)| {
            *ticks_left -= 1;
            *ticks_left >= 0
        });
    }
}

impl Streaming {
    pub(super) fn in_range(&self, x: i32, z: i32, margin: i32) -> bool {
        self.ranges().in_range(x, z, margin)
    }
    /// See [`DecorationOrder::move_players`].
    pub fn move_players(
        &mut self,
        here: impl Iterator<Item = (u32, Option<impl Into<PlayerChunks>>)>,
    ) {
        self.decoration_order.move_players(here);
    }
    /// See [`DecorationOrder::count_moves`].
    pub fn count_moves(
        &mut self,
        here: impl Iterator<Item = (u32, Option<impl Into<PlayerChunks>>)>,
        gone: impl Fn(u32) -> bool,
    ) {
        self.decoration_order.count_moves(here, gone);
    }
    /// See [`DecorationOrder::ticket_slots`].
    pub fn ticket_slots(&self) -> u64 {
        self.decoration_order.ticket_slots()
    }
    /// Rank the 3x3 a chunk loaded to FULL decorates, in one generation
    /// task's order (`ChunkGenerationTask`: x-outer, z-inner), after every
    /// chunk ranked before.
    pub fn rank_full_task(&mut self, x: i32, z: i32) {
        for dx in -1..=1 {
            for dz in -1..=1 {
                let (x, z) = self.stored(x + dx, z + dz);
                self.decoration_order.rank_or_append(x, z);
            }
        }
    }
    /// Whether `key` is resident in `world` and lit (`ChunkStatus::FULL`), with no relight
    /// of it queued or in flight: a saved column whose dynamic emission answers changed is
    /// `light_loaded` but stale until its relight lands, so it is not ready yet.
    pub fn full_column_ready(&self, world: &World, key: (i32, i32)) -> bool {
        !world.dirty_light.contains(&key)
            && !self.lighting.contains_key(&key)
            && world
                .chunks
                .get(&key)
                .is_some_and(|chunk| self.lit.contains(&key) || chunk.lit || chunk.light_loaded)
    }
    /// Whether any live `UNKNOWN` ticket is held on this level.
    pub fn has_unknown_tickets(&self) -> bool {
        !self.unknown_tickets.is_empty()
    }
    /// Whether `key` holds a live `UNKNOWN` ticket on this level.
    pub fn has_unknown_ticket(&self, key: (i32, i32)) -> bool {
        self.unknown_tickets.contains(key)
    }
    /// Push all live `UNKNOWN` tickets into `self.extra` at radius `-3` for one streaming
    /// update. The ranges ask with margins up to 3 (`Ranges::unloaded`), so `-3 + 3 = 0`
    /// holds only each ticket column itself, not its 8 neighbours.
    pub fn hold_unknown_tickets(&mut self) {
        self.extra.extend(
            self.unknown_tickets
                .tickets
                .iter()
                .map(|&(key, _)| (key, -3)),
        );
    }
    /// `TicketStorage.purgeStaleTickets` + `ServerChunkCache.clearCache`: clear the recent-lookup
    /// cache, decrement each `UNKNOWN` ticket's ticks left, and drop expired ones (`< 0`).
    pub fn purge_unknown_tickets(&mut self) {
        self.unknown_tickets.purge();
    }

    /// `ServerChunkCache.getChunkNow`: a resident lookup warms the FULL cache without a ticket.
    pub fn probe_full_column(&mut self, world: &World, key: (i32, i32)) -> bool {
        let key = world.chunks.canonical(key);
        let resident = world.chunks.contains_key(&key);
        if resident && !self.unknown_tickets.is_recent(key) {
            self.unknown_tickets.touch_recent(key);
        }
        resident
    }

    pub fn clear_full_column_cache(&mut self) {
        self.unknown_tickets.clear_recent();
    }

    /// Record `ServerChunkCache.getChunk(FULL, true)` for an already resident column.
    /// A recent lookup returns the same chunk without refreshing its `UNKNOWN` ticket.
    pub fn record_full_column_access(&mut self, world: &World, key: (i32, i32)) {
        let key = world.chunks.canonical(key);
        if !self.unknown_tickets.is_recent(key) {
            self.unknown_tickets.add(key);
            self.unknown_tickets.touch_recent(key);
        }
    }

    pub(super) fn aborted_or_emergency(&self) -> bool {
        self.shared
            .aborted
            .load(std::sync::atomic::Ordering::Relaxed)
            || self
                .shared
                .emergency
                .get()
                .is_some_and(|e| e.load(std::sync::atomic::Ordering::Relaxed))
    }
    /// Begin a mod's synchronous `FULL` load of `key`. Even a recent command lookup
    /// needs an `UNKNOWN` ticket (timeout 1) for the mod's hold. If the column is not yet resident
    /// and lit, clears the recent cache and pushes a temporary 3x3 wait area so its light job
    /// can complete; pair every `Loading` return with [`Self::end_full_column`].
    pub fn begin_full_column(&mut self, world: &mut World, key: (i32, i32)) -> FullColumnStart {
        if self.full_column_ready(world, key) {
            let key = world.chunks.canonical(key);
            self.unknown_tickets.add(key);
            if !self.unknown_tickets.is_recent(key) {
                self.unknown_tickets.touch_recent(key);
            }
            return FullColumnStart::Ready;
        }
        if self.paused || self.aborted_or_emergency() {
            return FullColumnStart::Unavailable;
        }
        self.unknown_tickets.add(key);
        self.unknown_tickets.clear_recent();
        if world.chunks.contains_key(&key) {
            world.dirty_light.insert(key);
        }
        self.rank_full_task(key.0, key.1);
        self.extra.push((key, FULL_WAIT_RADIUS));
        FullColumnStart::Loading
    }
    // Pump the existing generation queue. Keep unloads for the
    // normal owner update, which saves entities and notifies mods.
    pub(super) fn pump_generation(&mut self, world: &mut World, key: (i32, i32)) {
        let mut plan = self.plan_update(world);
        plan.sweep = false;
        plan.far.clear();
        self.pumping = Some(key);
        let (meshes, unloaded) = self.finish_update(world, plan);
        self.pumping = None;
        debug_assert!(unloaded.is_empty());
        self.free(meshes);
    }
    /// One turn of pumping generation and light for a synchronous `FULL` load started by
    /// [`Self::begin_full_column`]. Leaves unloads for normal `update_world`.
    pub fn pump_column(&mut self, world: &mut World, key: (i32, i32)) -> PumpColumn {
        if self.full_column_ready(world, key) {
            return PumpColumn::Ready;
        }
        if self.paused || self.aborted_or_emergency() {
            return PumpColumn::Failed;
        }
        self.pump_generation(world, key);
        if self.full_column_ready(world, key) {
            return PumpColumn::Ready;
        }
        if !world.loaded_chunks.is_empty() {
            return PumpColumn::Progress;
        }
        if !self.chunks_in_flight()
            && self.lighting.is_empty()
            && blocked_by_a_failed_generation(&self.failed, world, self.decorates, key.0, key.1)
        {
            return PumpColumn::Failed;
        }
        if !self.chunks_in_flight()
            && self.saving == 0
            && self.pending() == 0
            && self.lighting.is_empty()
            && self
                .shared
                .done
                .try_lock()
                .is_some_and(|done| done.is_empty())
        {
            return PumpColumn::Failed;
        }
        self.wait(std::time::Duration::from_millis(5));
        PumpColumn::Progress
    }
    /// Finish a synchronous `FULL` load started by [`Self::begin_full_column`]: drop its
    /// temporary 3x3 wait area and, on success, record `key` in the recent lookup cache.
    pub fn end_full_column(&mut self, key: (i32, i32), loaded: bool) {
        if let Some(index) = self
            .extra
            .iter()
            .rposition(|&entry| entry == (key, FULL_WAIT_RADIUS))
        {
            self.extra.remove(index);
        }
        if loaded {
            self.unknown_tickets.touch_recent(key);
        } else {
            self.unknown_tickets.remove(key);
        }
    }
    /// Make a column resident for an immediate read, returning whether the column
    /// finished. A column whose generation failed returns false; the caller may
    /// select another candidate.
    /// The temporary request serves the same purpose as `ServerChunkCache.getChunk(FULL)`.
    pub fn load_full_chunk(&mut self, world: &mut World, key: (i32, i32)) -> bool {
        if world.chunks.contains_key(&key) {
            return true;
        }
        self.rank_full_task(key.0, key.1);
        // Full columns finish out to radius + 1. This request is for one column.
        self.extra.push((key, -1));
        let loaded = self.wait_for_full_chunk(world, key, false);
        self.extra.pop();
        loaded
    }
    pub fn band(&self) -> Option<Band> {
        self.band
    }
    /// Update one saved forced ticket without waiting for generation. An add
    /// ranks decoration; gameplay uses `set_forced_loaded` for the load barrier.
    pub fn set_forced(&mut self, x: i32, z: i32, forced: bool) -> bool {
        let (x, z) = self.stored(x, z);
        let mut changed = false;
        self.set_forced_area((x, z), (x, z), forced, |_, _, c| changed = c);
        changed
    }
    /// `ServerLevel.setChunkForced`: a newly forced column is present before
    /// returning. Repeated adds and removals only report the set change.
    pub fn set_forced_loaded(&mut self, world: &mut World, x: i32, z: i32, forced: bool) -> bool {
        let (x, z) = self.stored(x, z);
        let changed = self.set_forced(x, z, forced);
        if forced && changed {
            self.wait_for_full_chunk(world, (x, z), true);
        }
        changed
    }

    /// Pump Horizon's generation and disk reads for a requested column,
    /// returning whether the column finished. A column whose generation failed
    /// or whose dependencies cannot progress returns false: the caller may
    /// select another candidate. The wait exits when generation is aborted so
    /// the server can reach its emergency save.
    pub(super) fn wait_for_full_chunk(
        &mut self,
        world: &mut World,
        key: (i32, i32),
        forced: bool,
    ) -> bool {
        let (x, z) = key;
        while !world.chunks.contains_key(&key) {
            assert!(
                !self.paused,
                "{}chunk load before streaming started",
                if forced { "forced " } else { "" }
            );
            if self.aborted_or_emergency() {
                break;
            }
            self.pump_generation(world, key);
            if world.chunks.contains_key(&key) {
                return true;
            }
            // A failed column stays unloaded (and forced, if requested) until its mark clears.
            if !self.chunks_in_flight()
                && blocked_by_a_failed_generation(&self.failed, world, self.decorates, x, z)
            {
                if forced {
                    log::warn!(
                        "Horizon: the forced chunk ({x}, {z}) did not generate; it stays unloaded"
                    );
                }
                break;
            }
            // Nothing can change the next pass's plan: no chunk is in
            // flight, no save is out, nothing is queued, and the pump
            // above took every finished job. A stage the column needs can
            // no longer progress (a failed predecessor past the reach of
            // the check above, for one), so waiting again would never end.
            // A mailbox a worker holds is not read: wait for the next pass
            // rather than call it empty.
            if !self.chunks_in_flight()
                && self.saving == 0
                && self.pending() == 0
                && self
                    .shared
                    .done
                    .try_lock()
                    .is_some_and(|done| done.is_empty())
            {
                if forced {
                    log::warn!(
                        "Horizon: the forced chunk ({x}, {z}) cannot progress; it stays unloaded"
                    );
                }
                break;
            }
            self.wait(std::time::Duration::from_millis(5));
        }
        world.chunks.contains_key(&key)
    }

    /// Whether the columns within `reach` of `center` stopped loading without
    /// all of them being there: a failed generation blocks a missing one, and
    /// nothing in flight could still bring it. False while a load is only slow.
    pub fn load_failed(&self, world: &World, center: (i32, i32), reach: i32) -> bool {
        !self.chunks_in_flight()
            && area_blocked_by_a_failed_generation(
                &self.failed,
                world,
                self.decorates,
                center,
                reach,
            )
    }

    /// Whether column (`x`, `z`) cannot be loaded, lit and sent to a player while it is asked for,
    /// because its generation failed or that of one it needs did. Unlike [`Self::load_failed`] this
    /// answers while other chunks of the level are in flight, which on a server with players they
    /// nearly always are, and says no while anything it depends on may still come. Another
    /// streamer's column is that one's to judge.
    pub fn never_ready(&self, world: &World, x: i32, z: i32) -> bool {
        let key = self.stored(x, z);
        if self.failed.is_empty() || !self.owns(key.0, key.1) {
            return false;
        }
        let (there, begun) = (
            |n| world.chunks.contains_key(&n),
            |n| self.protos.contains_key(&n),
        );
        // Of a proto chunk beside it, which its own sending needs. One a worker has is not judged.
        let without_sections = |n| match self.protos.get(&n) {
            Some(proto) => (proto.as_ref()).is_some_and(|p| (self.non_air_sections)(p).is_none()),
            None => true,
        };
        // It is sent beside neighbours that are there or proto chunks, also if it was saved lit.
        // One not read yet may be that, and needs no neighbour finished.
        (self.around(key)).any(|n| self.never_finished(world, n) && without_sections(n))
            || (there(key) || begun(key))
                && !self.is_lit(x, z)
                && !self.lighting.contains_key(&key)
                && self.around(key).any(|n| self.never_finished(world, n))
    }
    /// Whether column (`x`, `z`) cannot be loaded while a failure stands, lit or not. Saved finished
    /// it can be, also right beside the failed one.
    pub fn never_loaded(&self, world: &World, x: i32, z: i32) -> bool {
        !self.failed.is_empty() && self.never_finished(world, self.stored(x, z))
    }
    /// The stored 3x3 chunks around `key`.
    fn around(&self, (x, z): (i32, i32)) -> impl Iterator<Item = (i32, i32)> + '_ {
        (-1..=1).flat_map(move |dz| (-1..=1).map(move |dx| self.stored(x + dx, z + dz)))
    }
    /// [`Self::never_ready`] of what `finishable` waits for. A column without a proto chunk was not
    /// read or generated yet: its record may hold it finished, which needs no neighbour.
    fn never_finished(&self, world: &World, key: (i32, i32)) -> bool {
        !world.chunks.contains_key(&key)
            && !self.finishing.contains(&key)
            && self.owns(key.0, key.1)
            && (self.failed.contains(&key)
                || self.protos.contains_key(&key)
                    && self.around(key).any(|n| self.never_decorated(world, n)))
    }
    /// [`Self::never_ready`] of a proto chunk's decoration, which needs the 3x3 around it generated.
    /// Beside a finished chunk, a generator that cannot decorate there leaves it out.
    fn never_decorated(&self, world: &World, key: (i32, i32)) -> bool {
        let there = |n| world.chunks.contains_key(&n);
        !there(key)
            && !self.decorated.contains(&key)
            && (self.failed.contains(&key)
                || self.decorates
                    && self.protos.contains_key(&key)
                    && (self.saves_beside_final || !self.around(key).any(there))
                    && (self.around(key)).any(|n| {
                        self.failed.contains(&n) && !there(n) && !self.protos.contains_key(&n)
                    }))
    }

    /// Release every `/forceload`ed chunk (`/forceload remove all`, a game-test
    /// batch's end). Chunks a mod holds a ticket for stay forced.
    pub fn clear_forced(&mut self) {
        let cleared: Vec<_> = self.commanded.drain().collect();
        for chunk in cleared {
            self.settle(chunk);
        }
    }
    /// The level's chunk alias, given when the level opens: what [`Streaming::load_forced`] keeps
    /// its chunks by, and far terrain's samplers their columns. Each plan update takes the world's
    /// alias again.
    pub fn set_alias(&mut self, alias: LevelAlias) {
        *self.lod_alias.lock().unwrap_or_else(|e| e.into_inner()) = alias.clone();
        self.alias = alias;
        self.generation_scan.invalidate();
    }
    /// The level's chunk alias.
    pub fn alias(&self) -> &LevelAlias {
        &self.alias
    }
    /// The level's saved forced state: `/forceload`'s chunks, and the mods'
    /// tickets (of controllers that are registered), which wait in
    /// `take_loaded_tickets`.
    pub fn load_forced(&mut self, commanded: HashSet<(i32, i32)>, tickets: Vec<ModTicket>) {
        self.mod_tickets = ModTickets::from_saved(tickets);
        // Kept by stored chunk, as `set_forced` keeps them.
        self.commanded = commanded
            .into_iter()
            .map(|(x, z)| self.stored(x, z))
            .collect();
        self.forced.clear();
        self.compact_forced.clear();
        let held: Vec<_> = self.commanded.iter().copied().collect();
        for chunk in held {
            self.settle(chunk);
        }
    }
    /// The mods' tickets read from the save, which hold nothing until the
    /// mods have validated them and the survivors are put back with
    /// `set_mod_forced`.
    pub fn take_loaded_tickets(&mut self) -> Vec<ModTicket> {
        self.mod_tickets.take_loaded()
    }
    /// The level's saved mod tickets did not read (`ModTickets::track_released`).
    pub fn track_released_mod_tickets(&mut self) {
        self.mod_tickets.track_released();
    }
    /// A save has read the level's mod tickets (`ModTickets::forget_released`).
    pub fn forget_released_mod_tickets(&mut self, carried: bool) {
        self.mod_tickets.forget_released(carried);
    }
    /// The `/forceload`ed chunks.
    pub fn commanded(&self) -> &HashSet<(i32, i32)> {
        &self.commanded
    }
    /// Whether `/forceload` holds chunk (`x`, `z`), named at any alias: `commanded` is kept by
    /// stored chunk.
    pub fn is_commanded(&self, x: i32, z: i32) -> bool {
        self.commanded.contains(&self.stored(x, z))
    }
    /// Whether a mod's ticket holds chunk (`x`, `z`): on an aliased level a ticket placed at any
    /// alias of its stored chunk.
    pub fn mod_holds(&self, x: i32, z: i32) -> bool {
        mod_holds_at(&self.mod_tickets, &self.alias, x, z)
    }
    /// The chunk tickets of mods.
    pub fn mod_tickets(&self) -> &ModTickets {
        &self.mod_tickets
    }
    /// Hold or release a mod's ticket: true when the ticket set changed. A
    /// chunk stays forced while `/forceload` or any ticket holds it; one
    /// newly forced is ranked for decoration as `/forceload add` does.
    pub fn set_mod_forced(
        &mut self,
        ticket: ModTicket,
        footprint: crate::mod_chunk_tickets::TicketFootprint,
        forced: bool,
    ) -> bool {
        let chunk = ticket.chunk;
        let changed = if forced {
            self.mod_tickets.insert_with_footprint(ticket, footprint)
        } else {
            self.mod_tickets.remove(&ticket)
        };
        if self.settle(chunk) {
            self.rank_forced(chunk.0, chunk.1, chunk.0, chunk.1);
        }
        changed
    }
    /// Hold or release a runtime-only mod ticket ([`TransientTicket`]), as
    /// [`Self::set_mod_forced`] does a saved one: true when it changed.
    pub fn set_transient_forced(
        &mut self,
        ticket: crate::mod_chunk_tickets::TransientTicket,
        footprint: crate::mod_chunk_tickets::TicketFootprint,
        forced: bool,
    ) -> bool {
        let chunk = ticket.chunk;
        let changed = if forced {
            self.mod_tickets
                .insert_transient_with_footprint(ticket, footprint)
        } else {
            self.mod_tickets.remove_transient(&ticket)
        };
        if self.settle(chunk) {
            self.rank_forced(chunk.0, chunk.1, chunk.0, chunk.1);
        }
        changed
    }
    /// [`Self::set_transient_forced`]'s hold for a ticket that the loader block at `loader`
    /// holds ([`crate::mod_chunk_tickets::CompactForced::loader`]). Released like any other.
    pub fn hold_transient_loader(
        &mut self,
        ticket: crate::mod_chunk_tickets::TransientTicket,
        footprint: crate::mod_chunk_tickets::TicketFootprint,
        loader: mod_api::ChunkLoader,
    ) -> bool {
        let chunk = ticket.chunk;
        let changed = self
            .mod_tickets
            .insert_transient_at(ticket, footprint, Some(loader));
        if self.settle(chunk) {
            self.rank_forced(chunk.0, chunk.1, chunk.0, chunk.1);
        }
        changed
    }
    /// Bring `forced` and `compact_forced` in line with who holds `chunk`: true
    /// when it just became forced. The one writer of both sets, which are kept
    /// by stored chunk, as `commanded` is: a mod's ticket may be placed at any
    /// alias of the chunk it holds.
    pub(super) fn settle(&mut self, chunk: (i32, i32)) -> bool {
        let key = self.stored(chunk.0, chunk.1);
        let commanded = self.commanded.contains(&key);
        if let Some(mut compact) = compact_at_alias(&self.mod_tickets, &self.alias, key) {
            compact.also_vanilla |= commanded;
            self.compact_forced.insert(key, compact);
        } else {
            self.compact_forced.remove(&key);
        }
        if commanded || self.mod_holds(key.0, key.1) {
            self.forced.insert(key)
        } else {
            self.forced.remove(&key);
            false
        }
    }
    /// `ServerLevel.setChunkForced` over chunks `(x0, z0)..=(x1, z1)`, x then
    /// z: `each` hears whether each chunk changed in `/forceload`'s set. An
    /// add then ranks the area once for decoration (`forced_order`).
    pub fn set_forced_area(
        &mut self,
        (x0, z0): (i32, i32),
        (x1, z1): (i32, i32),
        forced: bool,
        mut each: impl FnMut(i32, i32, bool),
    ) {
        for x in x0..=x1 {
            for z in z0..=z1 {
                // Kept by stored chunk: an area may be named at any alias.
                let key = self.stored(x, z);
                let changed = if forced {
                    self.commanded.insert(key)
                } else {
                    self.commanded.remove(&key)
                };
                self.settle(key);
                each(x, z, changed);
            }
        }
        if forced {
            self.rank_forced(x0, z0, x1, z1);
        }
    }
    /// Rank the chunks `/forceload add` over chunks `(x0, z0)..=(x1, z1)`
    /// decorates in vanilla's order (`forced_order`), after every chunk
    /// ranked before.
    pub(super) fn rank_forced(&mut self, x0: i32, z0: i32, x1: i32, z1: i32) {
        for (x, z) in horizon_world::worldgen::decoration_order::forced_order(x0, z0, x1, z1) {
            let (x, z) = self.stored(x, z);
            self.decoration_order.rank_or_append(x, z);
        }
    }
    /// Generate, light and keep the chunks of `band` (none: stop), and let
    /// go of what earlier bands held as it falls out of range. The chunks a
    /// band reaches are ranked for decoration row by row, as they first come
    /// within reach, so that a task decorates in the same order however its
    /// work is timed and shared among the workers.
    pub fn set_band(&mut self, band: Option<Band>) {
        if self.band == band {
            return;
        }
        self.band = band;
        self.generation_scan.exhausted = false;
        match band {
            Some(band) => self.rank_band(band),
            None => self.band_ranked = None,
        }
    }

    /// Whether at least one finished worker job is waiting to be adopted.
    pub fn has_done(&self) -> bool {
        !self.deferred.is_empty() || self.shared.done.has_pending()
    }
    /// Wait up to `timeout` for a worker to finish a job; the next `update`
    /// takes it. A server pumps generation with this between its ticks.
    pub fn wait(&mut self, timeout: std::time::Duration) {
        if !self.deferred.is_empty() {
            return;
        }
        if let Some(done) = self.shared.done.recv_timeout(timeout) {
            self.deferred.push(done);
        }
    }
}

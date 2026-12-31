// Included in lan/hub.rs to preserve its existing module scope.
// Per-guest chunk view tracking, pacing, batch encoding, biome resends, and block-change broadcasts.

/// User-space outbound backlog at which chunk batches pause completely.
pub(super) const CHUNK_BACKPRESSURE_BYTES: usize = 256 << 10;

/// User-space outbound backlog at which chunk batches throttle to small single-batch steps.
pub(super) const CHUNK_THROTTLE_BYTES: usize = 64 << 10;

/// Excess unanswered per-tick pings (above the connection's observed RTT floor) at which chunk
/// batches pause so the end-to-end TCP/proxy buffer can drain.
pub(super) const CHUNK_BACKPRESSURE_PINGS: u64 = 12;

/// Excess unanswered per-tick pings at which chunk batches throttle to one small batch in flight.
pub(super) const CHUNK_THROTTLE_PINGS: u64 = 6;

/// Maximum chunks per batch while a network link shows moderate queue buildup.
pub(super) const CHUNK_THROTTLE_BATCH: usize = 4;

/// Chebyshev chunk-distance jump treated as a teleport / view reset for chunk pacing.
pub(super) const CHUNK_TELEPORT_JUMP_DISTANCE: i32 = 4;

/// Vanilla initial chunks-per-tick ceiling before ACK-driven slow-start ramps up.
pub(super) const CHUNK_INITIAL_PER_TICK: f32 = 9.0;

/// Maximum multiplicative step per `ChunkBatchReceived` ACK on network links so a single small
/// batch cannot jump immediately from 9 to 64 chunks in one tick.
pub(super) const CHUNK_MAX_RATE_GROWTH: f32 = 2.0;

/// `PlayerChunkSender.MAX_CHUNKS_PER_TICK`: the most a vanilla client is sent in a tick, whatever it asks for.
pub(super) const MAX_CHUNKS_PER_TICK: f32 = 64.0;

/// The most a Horizon client is sent in a tick, while the far ring says the server has time to spare
/// (`Far::spare`). The rate it asks for and its link set the pace; the rate is the client's word, so this
/// keeps one that asks for anything well inside the bytes a connection may have waiting.
pub(super) const HORIZON_MAX_CHUNKS_PER_TICK: f32 = 512.0;

/// The single-player game's own pace (the memory connection). The view arrives in batches this size, so
/// loading a saved world is not held to 64 columns a tick: at render distance 32 that alone takes two
/// seconds. Nothing in normal travel reaches either figure.
pub(super) const MEMORY_CHUNKS_PER_TICK: f32 = 128.0;

pub(super) fn chunk_excess_pings(g: &Guest) -> u64 {
    let unanswered = g.record.as_deref().map_or(0, |r| r.unanswered());
    unanswered.saturating_sub(g.chunk_baseline_pings.unwrap_or(0))
}

pub(super) fn chunk_is_throttled(g: &Guest) -> bool {
    g.address != super::conn::MEMORY_ADDRESS
        && (g.sender.pending.load(std::sync::atomic::Ordering::Relaxed) >= CHUNK_THROTTLE_BYTES
            || chunk_excess_pings(g) >= CHUNK_THROTTLE_PINGS)
}

/// Maximum number of chunks the next batch may carry for `g`, or `None` when outbound congestion
/// (user-space queue depth or end-to-end unanswered ping backlog above the link's RTT floor)
/// should pause sending another batch. Memory connections are never throttled.
pub(in crate::lan) fn chunk_pacing_cap(g: &Guest) -> Option<usize> {
    if g.address == super::conn::MEMORY_ADDRESS {
        return Some(usize::MAX);
    }
    let pending = g.sender.pending.load(std::sync::atomic::Ordering::Relaxed);
    let excess = chunk_excess_pings(g);
    if pending >= CHUNK_BACKPRESSURE_BYTES || excess >= CHUNK_BACKPRESSURE_PINGS {
        return None;
    }
    if pending >= CHUNK_THROTTLE_BYTES || excess >= CHUNK_THROTTLE_PINGS {
        if g.unacknowledged >= 1 {
            return None;
        }
        return Some(CHUNK_THROTTLE_BATCH);
    }
    Some(usize::MAX)
}

/// ChunkTrackingView.contains: the chunks a player at (cx, cz) with view
/// distance `r` is sent (isWithinDistance with the neighbours' buffer).
pub(in crate::lan) fn tracked(cx: i32, cz: i32, r: i32, x: i32, z: i32) -> bool {
    let dx = i64::from(((x - cx).abs() - 2).max(0));
    let dz = i64::from(((z - cz).abs() - 2).max(0));
    dx * dx + dz * dz < i64::from(r) * i64::from(r)
}

/// The view's queue around a new centre: the queued chunks still tracked, then
/// the tracked ones neither sent nor queued, closest first (a stable sort, so
/// equally close chunks keep their order).
pub(super) fn requeue(
    queue: &mut Vec<(i32, i32)>,
    sent: &crate::fast_hash::FxHashSet<(i32, i32)>,
    center: (i32, i32),
    r: i32,
) {
    requeue_ring(queue, sent, center, 0, r);
}

/// `requeue` for the chunks tracked at `r` and not at `inner` (0: none): the far ring's.
pub(super) fn requeue_ring(
    queue: &mut Vec<(i32, i32)>,
    sent: &crate::fast_hash::FxHashSet<(i32, i32)>,
    (cx, cz): (i32, i32),
    inner: i32,
    r: i32,
) {
    let tracked = |x, z| tracked(cx, cz, r, x, z) && !tracked(cx, cz, inner, x, z);
    queue.retain(|&(x, z)| tracked(x, z));
    // A walking player changes chunk every few ticks with hundreds of chunks
    // queued: a set, not a scan of the queue for each of the view's chunks.
    let mut queued: crate::fast_hash::FxHashSet<(i32, i32)> = queue.iter().copied().collect();
    for dz in -r - 2..=r + 2 {
        for dx in -r - 2..=r + 2 {
            let key = (cx + dx, cz + dz);
            if tracked(key.0, key.1) && !sent.contains(&key) && queued.insert(key) {
                queue.push(key);
            }
        }
    }
    queue.sort_by_key(|&(x, z)| i64::from(x - cx).pow(2) + i64::from(z - cz).pow(2));
}

/// Remove sorted, distinct batch indices, moving each surviving run at most once.
pub(super) fn remove_batch(queue: &mut Vec<(i32, i32)>, indices: &[usize]) {
    let Some((&first, rest)) = indices.split_first() else {
        return;
    };
    let mut write = first;
    let mut read = first + 1;
    for &index in rest {
        if read < index {
            queue.copy_within(read..index, write);
            write += index - read;
        }
        read = index + 1;
    }
    queue.copy_within(read.., write);
    queue.truncate(queue.len() - indices.len());
}

/// A player's next chunks (`Hub::next_batch`), with their places in its queues: the view's, then
/// the far ring's. Missing saved columns stay queued for a later retry.
pub(super) struct Batch<'w> {
    pub(super) near: Vec<(usize, &'w Chunk)>,
    pub(super) far: Vec<(usize, Column<'w>)>,
}

/// A far chunk to send: the level's own while it holds it, else what the save's readers made.
pub(super) enum Column<'w> {
    Level(&'w Chunk),
    Saved(Arc<[u8]>),
}

/// A body in a batch: a column of `Columns`, a reference to one the client holds, by its hash, or
/// one read from the save.
pub(super) enum Body {
    Level(usize),
    Reference((i32, i32), u64, Vec<u8>),
    Saved(Arc<[u8]>),
}

/// The level's columns a tick's batches send, each once, with the number of batches taking it.
#[derive(Default)]
pub(super) struct Columns<'w> {
    chunks: Vec<&'w Chunk>,
    uses: Vec<usize>,
    index: crate::fast_hash::FxHashMap<(i32, i32), usize>,
}

impl<'w> Columns<'w> {
    fn add(&mut self, chunk: &'w Chunk) -> usize {
        let j = *self.index.entry((chunk.x, chunk.z)).or_insert_with(|| {
            self.chunks.push(chunk);
            self.uses.push(0);
            self.chunks.len() - 1
        });
        self.uses[j] += 1;
        j
    }
}

/// The original neighbour check of `next_batch`'s readiness: each of the nine
/// columns around `c` (itself included) is a full chunk in `chunks` or a proto
/// chunk `proto` reports.
pub(super) fn neighbours_scanned(
    chunks: &crate::chunk_map::ChunkMap,
    proto: impl Fn(i32, i32) -> bool,
    c: &Chunk,
) -> bool {
    (-1..=1).all(|dz| {
        (-1..=1).all(|dx| {
            let (x, z) = (c.x + dx, c.z + dz);
            chunks.contains_key(&(x, z)) || proto(x, z)
        })
    })
}

/// `neighbours_scanned`, with the resident-neighbourhood index as a fast path:
/// a column whose nine columns are all resident (`ChunkMap::surrounded`) is ready
/// without the nine lookups. Anything else takes the scan, so the answer is the
/// scan's in every case.
pub(super) fn neighbours_ready(
    chunks: &crate::chunk_map::ChunkMap,
    proto: impl Fn(i32, i32) -> bool,
    c: &Chunk,
) -> bool {
    chunks.surrounded((c.x, c.z)) || neighbours_scanned(chunks, proto, c)
}

impl Hub {
    /// PlayerList.setViewDistance: every player is told the new radius,
    /// and each one's chunks follow it, up to what they asked for
    /// (ChunkMap.getPlayerViewDistance).
    pub fn set_view_distance(&mut self, distance: i32) {
        self.config.view_distance = distance;
        let distance = self.chunk_radius();
        self.broadcast(&C::SetChunkCacheRadius(play::Distance { distance }));
        self.guests.update_all(|g| {
            // Mth.clamp(requested, 2, serverViewDistance): Java's max then min order also
            // handles a management value below two without panicking when the bounds cross.
            g.view_distance = i32::from(g.info.view_distance)
                .max(2)
                .min(self.config.view_distance);
            g.center = None;
            if let Some(told) = &mut g.distances_told {
                (told.view, told.radius) = (self.config.view_distance, distance);
            }
        });
    }
    /// The distances in force here, as a player is told them.
    pub(super) fn distances(&self) -> super::guest::Distances {
        super::guest::Distances {
            view: self.config.view_distance,
            radius: self.chunk_radius(),
            simulation: self.config.simulation_distance,
        }
    }
    /// Tells the players that were in another hub, or on their way between two, while the distances changed:
    /// neither hub's [`Self::set_view_distance`] reached them.
    pub(super) fn tell_missed_distances(&mut self) {
        let now = self.distances();
        self.guests.update_where(
            |g| g.distances_told.is_some_and(|told| told != now),
            |g| {
                let Some(told) = g.distances_told.replace(now) else {
                    return;
                };
                if told.radius != now.radius {
                    let distance = now.radius;
                    g.send(&C::SetChunkCacheRadius(play::Distance { distance }));
                }
                if told.simulation != now.simulation {
                    let distance = now.simulation;
                    g.send(&C::SetSimulationDistance(play::Distance { distance }));
                }
                g.view_distance = i32::from(g.info.view_distance).max(2).min(now.view);
                g.center = None;
            },
        );
    }
    /// The radius the players are told (Login, SetChunkCacheRadius): with the far ring on, its
    /// `max_view_distance`, so that a client keeps and draws what it is sent past the view.
    pub(super) fn chunk_radius(&self) -> i32 {
        let view = self.config.view_distance;
        self.far.as_ref().map_or(view, |far| far.max.max(view))
    }
    /// How far a player is sent chunks: its view, and with the far ring on, as far as it asked for
    /// up to `max_view_distance`.
    pub(super) fn reach(&self, g: &Guest) -> i32 {
        self.far.as_ref().map_or(g.view_distance, |far| {
            i32::from(g.info.view_distance)
                .min(far.max)
                .max(g.view_distance)
        })
    }
    /// The areas of this level the players are sent: each placed (or held) player's view, and the
    /// areas of those looking at it from another level.
    pub(super) fn level_areas(&self) -> Vec<super::chunk_cache::Area> {
        let dimension = &self.config.dimension;
        let mut areas = Vec::new();
        for (i, g) in self.guests.iter().enumerate() {
            if self.watches(g) {
                areas.push((i, g.center.unwrap_or_else(|| g.view_chunk()), self.reach(g)));
            } else if g.views_level(dimension)
                && let Some(view) = g.viewed.views.get(dimension)
            {
                areas.extend(
                    view.sources
                        .iter()
                        .map(|&(centre, reach)| (i, centre, reach)),
                );
            }
        }
        areas
    }
    /// Tell the chunk encoder which columns two or more players are sent: what is sent there may
    /// be sent again, and nothing else is kept. Once a tick.
    pub(in crate::lan) fn update_retention(&mut self) {
        use super::chunk_cache::{Gate, Policy};
        let policy = Policy::get();
        if policy.legacy || policy.gate != Gate::Overlap {
            self.encoder.set_retain_wire(self.guests.len() > 1);
            return;
        }
        if self.views_checked == self.ticks {
            return;
        }
        self.views_checked = self.ticks;
        let mut areas = self.level_areas();
        let zones = super::chunk_cache::overlap_zones(&mut areas);
        // The players behind the zones size the caches' budget (a crowd's overlap is every pair
        // of it, so the count is made once the zones are many, from the areas).
        let sharing = if zones.is_empty() {
            0
        } else if areas.len() > 256 {
            areas.len()
        } else {
            super::chunk_cache::overlapping_players(&areas)
        };
        super::chunk_cache::set_overlapping(sharing);
        self.encoder.set_zones(zones);
    }
    /// Once a tick: age the chunk caches, and now and then record how they and the players'
    /// views stand (`HORIZON_CHUNK_STATS`).
    pub(super) fn maintain_chunk_caches(&mut self) {
        self.encoder.maintain();
        super::conn::sweep_shared_frames();
        if super::chunk_cache::Policy::get().stats_every != 0 && self.ticks.is_multiple_of(20) {
            let stats = super::chunk_cache::stats();
            let areas = self.level_areas();
            stats.guests.store(self.guests.len(), Ordering::Relaxed);
            stats.guests_overlapping.store(
                super::chunk_cache::overlapping_players(&areas),
                Ordering::Relaxed,
            );
            let queued: usize = self.guests.iter().map(|g| g.sender.queued().1).sum();
            stats.queued_bytes.store(queued, Ordering::Relaxed);
            stats.peak_queued_bytes.fetch_max(queued, Ordering::Relaxed);
            super::chunk_cache::log_if_due();
        }
    }
    /// Where the far ring reads the level in place from: its saves, before each of its ticks.
    pub fn far_level(&mut self, save: &Arc<crate::save::SaveDir>) {
        if let Some(far) = self.far.as_mut() {
            far.set_level(&self.config.dimension, save, &self.encoder);
        }
    }
    /// PlayerList.setSimulationDistance.
    pub fn set_simulation_distance(&mut self, distance: i32) {
        self.config.simulation_distance = distance;
        self.broadcast(&C::SetSimulationDistance(play::Distance { distance }));
        self.guests.update_where(
            |g| g.distances_told.is_some(),
            |g| {
                if let Some(told) = &mut g.distances_told {
                    told.simulation = distance;
                }
            },
        );
    }
    // ---- chunks --------------------------------------------------------

    /// Every player's chunks here: their views, then the next batch of each
    /// (PlayerChunkSender.sendNextChunks). The batches are chosen first, the
    /// columns in them encoded once each, their new sections and their light
    /// on the warm-up threads too (`ChunkEncoder::warm`, `bodies_with`), then
    /// sent: nothing changes the level in between, and each player's packets
    /// keep their order. The far ring's chunks the level doesn't hold go as
    /// the save's readers made them.
    pub(super) fn update_chunks(&mut self, ctx: &TickCtx) {
        self.update_chunks_in(&*ctx.world, ctx.streaming);
    }
    pub(super) fn update_chunks_in(
        &mut self,
        world: &World,
        streaming: Option<&crate::streaming::Streaming>,
    ) {
        self.prepare_terrain_pass();
        if let Some(far) = self.far.as_mut() {
            far.poll();
        }
        let watching = self.chunk_watches.recording();
        let mut batches = Vec::new();
        let terrain_active = self.terrain_active();
        for i in 0..self.guests.len() {
            if self.watches(&self.guests[i]) && !self.guests[i].credits_pending {
                let moved =
                    terrain_active && self.guests[i].center != Some(self.guests[i].view_chunk());
                self.update_view(i, watching);
                if moved || terrain_active && self.ticks <= self.guests[i].placed_at + 1 {
                    self.warm_first_terrain(i, world, streaming);
                }
                if let Some(batch) = self.next_batch(i, world, streaming) {
                    batches.push((i, batch));
                }
            }
        }
        // Encoded sections and heightmaps are kept across sends only while two players' views
        // overlap: one receiver, or players far apart, would only fill RAM with them. Update
        // before the empty-batch return so that the original rule's departing guest releases
        // the multiplayer cache even if the remaining player stands still.
        self.update_retention();
        if batches.is_empty() {
            return;
        }
        // Each column once, however many players it goes to, with the
        // number of batches that take it.
        let mut columns = Columns::default();
        let mut far_bodies = crate::fast_hash::FxHashMap::default();
        let mut protected = terrain::Bodies::default();
        let protos = |x, z| streaming.and_then(|s| s.proto_sections(x, z));
        // Columns a client that keeps chunks is sent in full: their hashes are wanted.
        let mut hashed = crate::fast_hash::FxHashSet::default();
        // Of those, the ones a returning client is sent, which it may turn out to hold.
        let mut returning = crate::fast_hash::FxHashSet::default();
        let batches: Vec<_> = batches
            .into_iter()
            .map(|(i, batch)| {
                let rules = self.terrain_rules(self.guests[i].conn);
                let holds = self.chunk_holds(i);
                let (taken, mut bodies): (Vec<_>, Vec<_>) = batch
                    .near
                    .into_iter()
                    .filter_map(|(idx, chunk)| {
                        let at = (chunk.x, chunk.z);
                        match rules.as_ref() {
                            None => Some((
                                idx,
                                match holds.as_deref().and_then(|holds| {
                                    self.chunk_reference(chunk, world, &protos, holds)
                                }) {
                                    Some((hash, body)) => Body::Reference(at, hash, body),
                                    None => {
                                        let j = columns.add(chunk);
                                        if let Some(holds) = &holds {
                                            hashed.insert(j);
                                            if !holds.is_empty() {
                                                returning.insert(j);
                                            }
                                        }
                                        Body::Level(j)
                                    }
                                },
                            )),
                            Some(rules) => match self.protected_ready(rules, world, &protos, at)? {
                                super::terrain_view::Ready::Ordinary => {
                                    Some((idx, Body::Level(columns.add(chunk))))
                                }
                                ready => self
                                    .finish_protected_body(
                                        &mut protected,
                                        (rules.generation, at, false),
                                        chunk,
                                        world,
                                        &protos,
                                        ready,
                                    )
                                    .map(|body| (idx, Body::Saved(body))),
                            },
                        }
                    })
                    .unzip();
                let mut far = Vec::new();
                for (idx, column) in batch.far {
                    let body = match column {
                        Column::Level(chunk) if rules.is_some() => {
                            let Some(body) = self.protected_body(
                                &mut protected,
                                rules.as_ref().unwrap(),
                                chunk,
                                world,
                                &protos,
                                true,
                            ) else {
                                // The shared per-pass body budget filled after selection (it
                                // caps every body that is not a static shared one). Keep the
                                // nearest waiting column as the retry, but let the next scan
                                // advance past it first so a rejected column cannot starve
                                // the columns behind it.
                                self.guests.update(i, |g| {
                                    g.far_retry = Some(g.far_retry.map_or(idx, |old| old.min(idx)));
                                    g.far_retry_deferred = true;
                                });
                                continue;
                            };
                            body
                        }
                        Column::Level(chunk) => far_bodies
                            .entry((chunk.x, chunk.z))
                            .or_insert_with(|| {
                                Arc::<[u8]>::from(self.encoder.body_far(chunk, world))
                            })
                            .clone(),
                        Column::Saved(body) => body,
                    };
                    far.push(idx);
                    bodies.push(Body::Saved(body));
                }
                (i, taken, far, bodies)
            })
            .collect();
        let chunks = &columns.chunks;
        let encoding = std::time::Instant::now();
        self.encoder.warm(chunks);
        // A column one batch takes keeps its own buffer. One that several take is
        // copied into shared storage once, and each batch queues a reference to it. Shared also
        // when another player is, or will be, sent the column: its frame is compressed once for
        // them all.
        let shared =
            |j: usize| columns.uses[j] != 1 || self.encoder.in_zone((chunks[j].x, chunks[j].z));
        returning.retain(|&j| !shared(j));
        let mut encoded = self
            .encoder
            .bodies_sending(chunks, world, &protos, shared, returning);
        super::chunk_cache::stats()
            .body_ns
            .fetch_add(encoding.elapsed().as_nanos() as u64, Ordering::Relaxed);
        // Before the sections' bytes are dropped: the hash lists their block entity blocks.
        let hashes: Vec<_> = encoded
            .iter()
            .enumerate()
            .map(|(j, body)| {
                hashed
                    .contains(&j)
                    .then(|| self.chunk_hash(chunks[j], world, &protos, body))
                    .flatten()
            })
            .collect();
        self.encoder.clear_batch_wire(chunks);
        super::chunk_cache::stats()
            .bodies
            .fetch_add(chunks.len() as u64, Ordering::Relaxed);
        for (i, taken, far, batch) in batches {
            let g = &self.guests[i];
            let keys = taken
                .iter()
                .map(|&i| g.chunk_queue[i])
                .chain(far.iter().map(|&i| g.far_queue[i]));
            let overlays = self.terrain_overlays(g.conn, world, keys);
            let protected = self.terrain_protected(g.conn, &g.dimension);
            let batch = self.tag_chunks(i, batch, chunks, &hashes, world, &protos);
            self.guests.update(i, |g| {
                for (_, body) in &batch {
                    match body {
                        Body::Reference(at, hash, _) => {
                            g.referenced.insert(*at, *hash);
                        }
                        Body::Level(j) => {
                            g.referenced.remove(&(chunks[*j].x, chunks[*j].z));
                        }
                        Body::Saved(_) => {}
                    }
                }
                let size = batch.len();
                // The single-player window shares the sections it is sent (handoff.rs).
                let memory = g.address == super::conn::MEMORY_ADDRESS;
                if size > 0 {
                    g.batch_quota -= size as f32;
                    g.send(&C::ChunkBatchStart(horizon_protocol::packets::Empty));
                    g.sender
                        .send_many(batch.into_iter().flat_map(|(tag, body)| {
                            tag.map(super::Body::Owned).into_iter().chain([match body {
                                Body::Level(j) => {
                                    if memory && !protected {
                                        super::handoff::offer(chunks[j]);
                                    }
                                    match &mut encoded[j] {
                                        super::Body::Owned(body) => {
                                            super::Body::Owned(std::mem::take(body))
                                        }
                                        super::Body::Shared(body) => {
                                            super::Body::Shared(Arc::clone(body))
                                        }
                                        super::Body::FromMod(body) => {
                                            super::Body::FromMod(std::mem::take(body))
                                        }
                                        super::Body::Run(run) => super::Body::Run(run.clone()),
                                    }
                                }
                                Body::Reference(_, _, body) => super::Body::Owned(body),
                                Body::Saved(body) => super::Body::Shared(body),
                            }])
                        }));
                    g.send(&C::ChunkBatchFinished(play::ChunkBatchFinished {
                        size: size as i32,
                    }));
                    g.first_batch_sent = true;
                    g.unacknowledged += 1;
                }
                if !overlays.is_empty() {
                    g.sender.send_many(overlays);
                }
                if watching {
                    // ChunkMap.markChunkPendingToSend, then PlayerChunkSender.sendChunk's end:
                    // Horizon picks a chunk only as it sends it.
                    for &idx in &taken {
                        let key = g.chunk_queue[idx];
                        if g.watched.insert(key) {
                            self.chunk_watches.push(g, ChunkWatchKind::Watch, key);
                        }
                    }
                    for &idx in &taken {
                        let key = g.chunk_queue[idx];
                        self.chunk_watches.push(g, ChunkWatchKind::Sent, key);
                    }
                }
                // Keep the original reverse order for snapshots and sent-chunk tracking.
                let near_keys = taken.iter().rev().map(|&idx| g.chunk_queue[idx]);
                let far_keys = far.iter().rev().map(|&idx| g.far_queue[idx]);
                if self.sync_attachments {
                    queue_snapshots(
                        &mut self.attachment_snapshots,
                        g.uuid,
                        near_keys.clone().map(|(x, z)| Holder::Chunk([x, z])),
                    );
                    if g.negotiated_attachment_sync() {
                        g.far_sent_chunks.extend(far_keys.clone());
                    }
                }
                if self.singleplayer_owner == Some(g.uuid) {
                    super::handoff::sent(g.dimension, near_keys.clone().chain(far_keys.clone()));
                }
                g.sent_chunks.extend(near_keys.chain(far_keys));
                g.far_cursor -= far.partition_point(|&idx| idx < g.far_cursor);
                if let Some(index) = &mut g.far_retry {
                    *index -= far.partition_point(|idx| *idx < *index);
                }
                remove_batch(&mut g.chunk_queue, &taken);
                g.view_sent |= g.chunk_queue.is_empty();
                remove_batch(&mut g.far_queue, &far);
            });
        }
    }
    /// ChunkMap.move's view change: the new centre, the chunks that left
    /// the view forgotten and the ones that entered it queued, closest first;
    /// past the view, the far ring's.
    pub(super) fn update_view(&mut self, i: usize, watching: bool) {
        let (cx, cz) = self.guests[i].view_chunk();
        let r = self.guests[i].view_distance;
        let reach = self.reach(&self.guests[i]);
        if self.guests[i].center != Some((cx, cz)) {
            self.lan.shared.terrain.retain_reveals(
                self.guests[i].conn,
                &self.config.dimension,
                |&(x, _, z)| tracked(cx, cz, reach, x >> 4, z >> 4),
            );
        }
        self.guests.update(i, |g| {
            let old_center = g.center;
            if old_center == Some((cx, cz)) {
                return;
            }
            g.center = Some((cx, cz));
            // A teleport or dimension change queues a fresh view of hundreds of chunks.
            // Reset network guests back to ACK-paced slow-start instead of blasting
            // `max_unacknowledged * chunks_per_tick` (up to 640 chunks) unacknowledged.
            let jumped = match old_center {
                Some((ox, oz)) => {
                    (cx - ox).abs().max((cz - oz).abs()) > CHUNK_TELEPORT_JUMP_DISTANCE
                }
                None => g.first_batch_sent,
            };
            if jumped && g.address != super::conn::MEMORY_ADDRESS {
                g.max_unacknowledged = g.max_unacknowledged.min(1);
                g.chunks_per_tick = g.chunks_per_tick.min(CHUNK_INITIAL_PER_TICK);
                g.batch_quota = g.batch_quota.min(CHUNK_INITIAL_PER_TICK);
                g.stale_batches = g.unacknowledged;
            }
            if g.center_sent.take() != Some((cx, cz)) {
                g.send(&C::SetChunkCacheCenter(play::SetChunkCacheCenter {
                    x: cx,
                    z: cz,
                }));
            }
            // Chunks that left the view.
            let forget: Vec<_> = g
                .sent_chunks
                .iter()
                .copied()
                .filter(|&(x, z)| !tracked(cx, cz, reach, x, z))
                .collect();
            for (x, z) in forget {
                g.sent_chunks.remove(&(x, z));
                g.far_sent_chunks.remove(&(x, z));
                super::chunk_watch::unwatch(&mut self.chunk_watches, g, (x, z));
                g.send(&C::ForgetLevelChunk(play::ForgetLevelChunk { pos: [x, z] }));
            }
            g.referenced.retain(|key, _| g.sent_chunks.contains(key));
            // Far columns have no attachment snapshots. Resend them as near chunks
            // after they enter the view, once the level has loaded them.
            g.far_sent_chunks.retain(|&(x, z)| {
                if tracked(cx, cz, r, x, z) {
                    g.sent_chunks.remove(&(x, z));
                    false
                } else {
                    true
                }
            });
            if watching && reach > r {
                // A far column the client keeps as it comes into the view is watched from here.
                let mut entered: Vec<_> = g
                    .sent_chunks
                    .iter()
                    .copied()
                    .filter(|&(x, z)| tracked(cx, cz, r, x, z) && !g.watched.contains(&(x, z)))
                    .collect();
                entered.sort_unstable();
                for key in entered {
                    g.watched.insert(key);
                    self.chunk_watches.push(g, ChunkWatchKind::Watch, key);
                }
            }
            g.far_cursor = 0;
            g.far_retry = None;
            g.far_retry_deferred = false;
            requeue(&mut g.chunk_queue, &g.sent_chunks, (cx, cz), r);
            // A smaller view may leave nothing to send.
            g.view_sent |= g.chunk_queue.is_empty();
            if reach > r {
                requeue_ring(&mut g.far_queue, &g.sent_chunks, (cx, cz), r, reach);
            } else {
                g.far_queue.clear();
            }
        });
    }
    /// PlayerChunkSender.sendNextChunks' choice: ready chunks, closest first,
    /// as many as the batch quota the client's acknowledgements pace allows,
    /// with their places in the queue. What the view leaves of the quota goes
    /// to the far ring, as far as its brake lets it reach. A memory connection
    /// that has not loaded yet sends every ready view column in that one
    /// batch; the quota recorded for it covers them, so the tick after
    /// `PlayerLoaded` is capped again.
    pub(super) fn next_batch<'w>(
        &mut self,
        i: usize,
        world: &'w World,
        streaming: Option<&crate::streaming::Streaming>,
    ) -> Option<Batch<'w>> {
        let spare = self.far.as_ref().is_some_and(|far| far.spare());
        let budget = self.guests.update(i, |g| {
            let most = if spare {
                HORIZON_MAX_CHUNKS_PER_TICK
            } else if g.address == super::conn::MEMORY_ADDRESS {
                MEMORY_CHUNKS_PER_TICK
            } else {
                MAX_CHUNKS_PER_TICK
            };
            // The first ticks after a placement send no chunks, keeping the packet order a
            // vanilla client is compared against. A Horizon client over a socket needs none of
            // that; the memory connection's one full batch waits for more columns to be ready.
            let holds = !g.is_horizon() || g.address == super::conn::MEMORY_ADDRESS;
            if holds && self.ticks <= g.placed_at + 1 || g.unacknowledged >= g.max_unacknowledged {
                return None;
            }
            let pace_cap = chunk_pacing_cap(g)?;
            let rate = g.chunks_per_tick.min(most);
            g.batch_quota = (g.batch_quota + rate).min(rate.max(1.0));
            if g.batch_quota < 1.0 || (g.chunk_queue.is_empty() && g.far_queue.is_empty()) {
                return None;
            }
            Some((g.batch_quota.floor() as usize).min(pace_cap))
        })?;
        let g = &self.guests[i];
        // The integrated server's own player, still on the loading screen.
        // LAN guests and a client that has loaded keep the quota above.
        let burst = g.address == super::conn::MEMORY_ADDRESS && !g.loaded;
        let near_take = if burst { g.chunk_queue.len() } else { budget };
        // ChunkStatus.LIGHT needs its neighbours at INITIALIZE_LIGHT: a
        // column whose light layers would leave one out waits for it.
        let ready = |c: &Chunk| {
            c.lit
                && streaming.is_none_or(|streaming| {
                    neighbours_ready(
                        &world.chunks,
                        |x, z| streaming.proto_sections(x, z).is_some(),
                        c,
                    )
                })
        };
        let rules = self.terrain_rules(g.conn);
        let protos = |x, z| streaming.and_then(|s| s.proto_sections(x, z));
        let encode = super::terrain_view::EncodeContext {
            dimension: &self.config.dimension,
            encoder: &self.encoder,
            world,
            protos: &protos,
            include_far: self.far.is_some(),
        };
        let mut resident = rules
            .is_some()
            .then(|| self.terrain_resident.get_or_insert_default());
        let mut terrain_ready = |c: &Chunk| {
            rules.as_ref().is_none_or(|rules| {
                resident
                    .as_deref_mut()
                    .unwrap()
                    .get(&encode, rules, (c.x, c.z))
                    .is_some()
            })
        };
        let near: Vec<_> = g
            .chunk_queue
            .iter()
            .enumerate()
            .filter_map(|(idx, key)| Some((idx, &**world.chunks.get(key)?)))
            .filter(|(_, c)| ready(c))
            .take(if rules.is_some() {
                near_take.saturating_add(32)
            } else {
                usize::MAX
            })
            .filter(|(_, c)| terrain_ready(c))
            .take(near_take)
            .collect();
        let mut far = Vec::new();
        let mut cursor = g.far_cursor;
        let mut retry = None;
        if let (Some(ring), Some((cx, cz))) = (self.far.as_mut(), g.center) {
            // What the view left of the vanilla quota. A first-view burst can take more than that.
            let mut left = budget.saturating_sub(near.len());
            let len = g.far_queue.len();
            ring.serve(g.conn);
            // The columns not sent yet that the next batches need are looked for, unless the view
            // filled this one.
            let window = ring.window(if near.len() < budget { budget } else { 0 });
            let looks = super::far::LOOKS.max(2 * window);
            let mut pending = 0;
            // Walk from the first waiting column, including reads that could not join
            // the full queue. Reserve half the scan for advancing past stalled reads.
            // Offsets from the retry point keep both ranges disjoint across a wrap.
            let start = g.far_retry.unwrap_or(g.far_cursor) % len.max(1);
            let forward = (g.far_cursor + len - start) % len.max(1);
            // A column turned away at encode time sits behind the cursor; scanning from the
            // cursor this pass (and retrying it next pass) keeps one slot from selecting it
            // ahead of every later column on every pass. The skipped offsets below keep it
            // as the retry.
            let revisit = if g.far_retry_deferred {
                0
            } else {
                forward.min(looks / 2)
            };
            let mut next = 0;
            // Where the scan stood when the batch filled: the cursor goes no further for
            // what is only read ahead.
            let mut filled = (left == 0).then_some(0);
            for offset in (0..revisit).chain(forward..len).take(looks) {
                // A batch with quota left scans on whatever is waiting.
                if left == 0 && pending >= window {
                    break;
                }
                if next < offset {
                    retry.get_or_insert((start + next) % len);
                }
                next = offset + 1;
                let idx = (start + offset) % len;
                let (x, z) = g.far_queue[idx];
                if !tracked(cx, cz, ring.limit(), x, z) {
                    continue;
                }
                ring.ahead = left == 0;
                let column = match world.chunks.get(&(x, z)) {
                    // Far columns carry all their own saved light layers. They need no
                    // neighbour views, including at the edge of the level's loading buffer.
                    Some(c) if c.lit && terrain_ready(c) => Column::Level(c),
                    // A protected resident column may still need light or a worker's
                    // filtered body. Keep its place just like a pending disk read.
                    Some(_) if rules.is_some() => {
                        if len > looks || window > 0 {
                            retry.get_or_insert(idx);
                        }
                        pending += 1;
                        continue;
                    }
                    _ => match if let Some(rules) = &rules {
                        ring.saved_for_view(x, z, rules, world)
                    } else {
                        ring.saved(x, z)
                    } {
                        super::far::Saved::Body(body) => Column::Saved(body),
                        super::far::Saved::Missing => continue,
                        super::far::Saved::Waiting => {
                            if len > looks || window > 0 {
                                retry.get_or_insert(idx);
                            }
                            pending += 1;
                            continue;
                        }
                    },
                };
                if left == 0 {
                    // Read ahead: it waits for the next batch, which starts here.
                    retry.get_or_insert(idx);
                    pending += 1;
                    continue;
                }
                left -= 1;
                if left == 0 {
                    filled = Some(next);
                }
                far.push((idx, column));
            }
            if next < forward {
                retry.get_or_insert((start + next) % len);
            }
            cursor = (start + filled.unwrap_or(next).max(forward)) % len.max(1);
            // Keep delivery and batch removal in queue order even when the scan wrapped.
            far.sort_unstable_by_key(|(idx, _)| *idx);
        }
        // `update_chunks` subtracts the batch. Covering the near columns keeps that from going
        // negative, so the next tick's `.min(chunks_per_tick)` cap holds again.
        self.guests.update(i, |g| {
            g.far_cursor = cursor;
            g.far_retry = retry;
            // This scan took the deferred turn, if any; an encode rejection in
            // `update_chunks` sets it again for the next one.
            g.far_retry_deferred = false;
            if burst {
                g.batch_quota = g.batch_quota.max(near.len() as f32);
            }
        });
        (!near.is_empty() || !far.is_empty()).then_some(Batch { near, far })
    }
    /// `ChunkMap.resendBiomesForChunks`: each player in the level is sent,
    /// in one packet, the biomes of those of `columns` it has been sent
    /// (`getPlayers(pos, false)`), in the order given.
    pub fn resend_biomes(&mut self, world: &World, columns: &[(i32, i32)]) {
        if let Some(far) = self.far.as_mut() {
            for &(x, z) in columns {
                far.changed(x, z);
            }
        }
        let data: Vec<_> = columns
            .iter()
            .filter_map(|key| Some((*key, self.encoder.biome_data(world.chunks.get(key)?))))
            .collect();
        let watching: Vec<_> = self
            .guests
            .simulation_iter()
            .filter(|g| self.watches(g))
            .collect();
        let bodies = super::biome_resend::bodies(watching.iter().map(|g| &g.sent_chunks), &data);
        for (g, body) in watching.into_iter().zip(bodies) {
            if let Some(body) = body {
                g.send_chunks_biomes_body(body);
            }
        }
    }
    /// `ChunkHolder.broadcastChanges` where `ServerChunkCache.tick` runs it,
    /// before the block events: what changed since the last time (the last
    /// tick's block events, entities and block entities, this tick's
    /// scheduled and random ticks), as it is now.
    pub fn broadcast_changes(&mut self, world: &mut World) {
        if self.guests.iter().any(|g| self.here(g)) || self.viewed_here() {
            self.broadcast_light_changes(world);
            self.broadcast_block_changes(world);
        }
    }
}

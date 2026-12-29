//! The order in which chunks around a player are decorated.
//!
//! Biome decoration is order dependent: a chunk's features write into its
//! eight neighbours, and a tree, ore blob or sculk patch placed first changes
//! where (and whether) the next chunk's features fit, and so how many random
//! draws they take. Vanilla decorates on a single `worldgen` executor, in an
//! order its chunk system makes nearly deterministic: player loading tickets
//! are added nearest first, four at a time (`ThrottlingChunkTaskDispatcher`),
//! generation tasks run by ticket level, and each `ChunkGenerationTask`
//! decorates its square layer x-outer, z-inner. Two vanilla runs on the same
//! seed decorate the same chunks around a teleported player with about 6% of
//! the overlapping chunk pairs swapped; a world decorated in any other order
//! grows visibly different forests, ore veins and sculk.
//!
//! [`DecorationOrder`] replays that scheduler for a player standing still,
//! with every asynchronous step finishing at once: player tickets in rings of
//! Chebyshev distance, each ring in the iteration order of the fastutil hash
//! map that collects them (`PlayerTicketTracker.toUpdateFromLevel`: 8192
//! slots around one player, more once a jump has queued two areas at once),
//! at most four in flight; each
//! ticket raises the levels around it, a chunk at level 33 or less gets a
//! FULL task that decorates its 3x3 square, one at level 34 an
//! INITIALIZE_LIGHT task that decorates itself; tasks run by level, then in
//! the order they were queued, and a ticket is released once the 5x5 square
//! around it is FULL. Against vanilla's own order (JFR
//! `minecraft.ChunkGeneration` events) it swaps as many overlapping pairs as
//! a second vanilla run does.
//!
//! Only chunks within two of each other interact (their write regions
//! overlap), so a chunk may be decorated as soon as no lower-ranked chunk
//! within two of it is still waiting: [`DecorationOrder::blocked`]. Chunks
//! further apart still decorate in parallel.
use horizon_core::chunk_alias::LevelAlias;
use horizon_core::fast_hash::FxHashMap;
use std::collections::VecDeque;
use std::sync::{Arc, Mutex, PoisonError};

#[derive(Default)]
pub struct DecorationOrder {
    /// Looked up 24 times per chunk `blocked` is asked about, each time the
    /// streamer schedules decoration: a fast hasher, not SipHash.
    rank: FxHashMap<(i32, i32), u64>,
    next: u64,
    tickets: Arc<Mutex<PlayerTickets>>,
    /// The batch this part's latest moves are counted in.
    batch: u64,
    ranked: Option<Ranked>,
}

/// What [`DecorationOrder::reassign`] ranked last.
struct Ranked {
    center: (i32, i32),
    radius: i32,
    /// The batch of moves that led to it, and the ticket map's slots as known then.
    batch: u64,
    slots: u64,
}

/// Where a player is, and the chunk their tickets are at: a teleport leaves those behind until the
/// client confirms it.
#[derive(Clone, Copy, PartialEq)]
pub struct PlayerChunks {
    pub at: (i32, i32),
    pub tickets: (i32, i32),
}

impl From<(i32, i32)> for PlayerChunks {
    fn from(at: (i32, i32)) -> Self {
        Self { at, tickets: at }
    }
}

/// A level's players and what their moves made of its ticket map.
#[derive(Default)]
struct PlayerTickets {
    /// The chunks of each player last ([`DecorationOrder::move_players`]).
    players: FxHashMap<u32, PlayerChunks>,
    /// `players` when moves were counted last.
    counted_players: FxHashMap<u32, PlayerChunks>,
    /// The chunks with a player's tickets when moves were counted last, sorted, each once.
    counted: Vec<(i32, i32)>,
    /// The batch that brought tickets to each of `counted`.
    arrived: FxHashMap<(i32, i32), u64>,
    /// How many batches of moves were counted: one a tick.
    batches: u64,
    /// The batches that grew `PlayerTicketTracker.toUpdateFromLevel`, and its slots from then on.
    /// It is only ever `clear`ed, so it never shrinks.
    sizes: Vec<(u64, u64)>,
    /// The slots it will have once the teleports under way are confirmed, as things stand.
    expected: u64,
}

impl PlayerTickets {
    /// Whether one of `players` is somewhere else than when moves were counted last.
    fn place(
        &mut self,
        players: impl Iterator<Item = (u32, Option<impl Into<PlayerChunks>>)>,
    ) -> bool {
        let mut moved = false;
        for (player, chunks) in players {
            let chunks = chunks.map(Into::into);
            moved |= self.counted_players.get(&player) != chunks.as_ref();
            match chunks {
                Some(chunks) => self.players.insert(player, chunks),
                None => self.players.remove(&player),
            };
        }
        moved
    }

    fn slots(&self) -> u64 {
        self.slots_after(u64::MAX)
    }

    /// The chunks `of` the players, sorted, each once.
    fn chunks(&self, of: impl Fn(&PlayerChunks) -> (i32, i32)) -> Vec<(i32, i32)> {
        let mut chunks: Vec<_> = self.players.values().map(of).collect();
        chunks.sort_unstable();
        chunks.dedup();
        chunks
    }

    /// The map's slots once the tickets counted last have moved to `now`.
    fn slots_with(&self, now: &[(i32, i32)]) -> u64 {
        let slots = self.slots();
        if *now == *self.counted {
            return slots;
        }
        grown_capacity(slots, changed_chunks(&self.counted, now, slots / 4 * 3))
    }

    /// The slots to rank the area around `center`, a stored chunk, with, which the moves of `batch`
    /// led to. A teleport's end is loaded, and so ranked, before its tickets arrive: with the slots
    /// expected then, until they do. Players are where they walked, which can be an alias.
    fn slots_for(&self, center: (i32, i32), batch: u64, alias: &LevelAlias) -> u64 {
        let is_center = |chunk: (i32, i32)| alias.chunk(chunk.0, chunk.1) == center;
        let arrived = if alias.is_some() {
            let there = self.arrived.iter().filter(|(chunk, _)| is_center(**chunk));
            there.map(|(_, &batch)| batch).max()
        } else {
            self.arrived.get(&center).copied()
        };
        match arrived {
            Some(arrived) => self.slots_after(batch.max(arrived)),
            None if self.players.values().any(|player| is_center(player.at)) => {
                self.expected.max(TICKET_SET_CAPACITY)
            }
            None => self.slots_after(batch),
        }
    }

    /// The slots after `batch`.
    fn slots_after(&self, batch: u64) -> u64 {
        let size = self.sizes.iter().rfind(|size| size.0 <= batch);
        size.map_or(TICKET_SET_CAPACITY, |size| size.1)
    }
}

impl DecorationOrder {
    /// The rank of a chunk; lower ranks decorate first.
    pub fn rank(&self, x: i32, z: i32) -> Option<u64> {
        self.rank.get(&(x, z)).copied()
    }

    /// Rank the chunks a player at `center` (its stored chunk by `alias`) with view distance `radius`
    /// gets decorated, in the order vanilla decorates them, after every chunk
    /// ranked before; `decorated` ones are skipped. Ranked chunks that are
    /// still undecorated are ranked again, as vanilla re-sorts queued tickets
    /// when the player moves.
    pub fn reassign(
        &mut self,
        center: (i32, i32),
        radius: i32,
        alias: &LevelAlias,
        decorated: impl Fn(i32, i32) -> bool,
    ) {
        // The same area again: for the moves that led to it, not for those since.
        let again = self.ranked.as_ref();
        let again = again.filter(|r| (r.center, r.radius) == (center, radius));
        let batch = again.map_or(self.batch, |ranked| ranked.batch);
        let tickets = self.tickets.lock().unwrap_or_else(PoisonError::into_inner);
        let slots = tickets.slots_for(center, batch, alias);
        drop(tickets);
        self.ranked = Some(Ranked {
            center,
            radius,
            batch,
            slots,
        });
        for (x, z) in order_with(center, radius, slots) {
            if !decorated(x, z) {
                self.rank.insert((x, z), self.next);
                self.next += 1;
            }
        }
    }

    /// An order of its own for another part of the same level, whose players and ticket map it
    /// shares.
    pub fn fork(&self) -> Self {
        let tickets = self.tickets.lock().unwrap_or_else(PoisonError::into_inner);
        Self {
            tickets: Arc::clone(&self.tickets),
            batch: tickets.batches,
            ..Self::default()
        }
    }

    /// Where the players of a part of the level with a thread of its own are now (None: not in the
    /// level), given at each of its ticks. The next [`Self::count_moves`] counts it, unless nobody
    /// moved since the last: what is ranked then is for the moves counted already.
    pub fn move_players(
        &mut self,
        here: impl Iterator<Item = (u32, Option<impl Into<PlayerChunks>>)>,
    ) {
        let mut tickets = self.tickets.lock().unwrap_or_else(PoisonError::into_inner);
        let moved = tickets.place(here);
        self.batch = tickets.batches + u64::from(moved);
    }

    /// Counts the whole level's moves since the last call, once a server tick: a long jump, or
    /// several players at once, grows the ticket map. `here` are the players no other part gives,
    /// and `gone` says which of the others have left the level.
    pub fn count_moves(
        &mut self,
        here: impl Iterator<Item = (u32, Option<impl Into<PlayerChunks>>)>,
        gone: impl Fn(u32) -> bool,
    ) {
        let mut tickets = self.tickets.lock().unwrap_or_else(PoisonError::into_inner);
        tickets.players.retain(|&player, _| !gone(player));
        tickets.place(here);
        let PlayerTickets {
            players,
            counted_players,
            ..
        } = &mut *tickets;
        counted_players.clone_from(players);
        tickets.batches += 1;
        self.batch = tickets.batches;
        let now = tickets.chunks(|player| player.tickets);
        let slots = tickets.slots_with(&now);
        if slots != tickets.slots() {
            tickets.sizes.push((self.batch, slots));
        }
        tickets
            .arrived
            .retain(|chunk, _| now.binary_search(chunk).is_ok());
        for &chunk in &now {
            tickets.arrived.entry(chunk).or_insert(self.batch);
        }
        tickets.counted = now;
        tickets.expected = tickets.slots_with(&tickets.chunks(|player| player.at));
    }

    /// Whether the last [`Self::reassign`] used another size than the ticket map had after the moves
    /// that led to it, as it can before they are counted or a teleport is confirmed: the same area
    /// is then to be ranked again. Other moves leave queued tickets as they are.
    pub fn outgrown(&self, alias: &LevelAlias) -> bool {
        let tickets = self.tickets.lock().unwrap_or_else(PoisonError::into_inner);
        self.ranked.as_ref().is_some_and(|ranked| {
            ranked.slots != tickets.slots_for(ranked.center, ranked.batch, alias)
        })
    }

    /// Whether the last [`Self::reassign`] stands: the moves that led to it are counted, and the
    /// ticket map had the size it used. Chunks decorated sooner could come out of vanilla's order.
    pub fn settled(&self, alias: &LevelAlias) -> bool {
        let tickets = self.tickets.lock().unwrap_or_else(PoisonError::into_inner);
        self.ranked.as_ref().is_none_or(|ranked| {
            ranked.batch <= tickets.batches
                && ranked.slots == tickets.slots_for(ranked.center, ranked.batch, alias)
        })
    }

    /// Slots of `PlayerTicketTracker.toUpdateFromLevel` after the moves counted so far.
    pub fn ticket_slots(&self) -> u64 {
        let tickets = self.tickets.lock().unwrap_or_else(PoisonError::into_inner);
        tickets.slots()
    }

    /// Rank a chunk that no ticket reached (forced or extra areas), after
    /// every ranked one.
    pub fn rank_or_append(&mut self, x: i32, z: i32) -> u64 {
        let next = &mut self.next;
        *self.rank.entry((x, z)).or_insert_with(|| {
            *next += 1;
            *next - 1
        })
    }

    /// Whether a lower-ranked chunk within two of `(x, z)` still has to be
    /// decorated (`pending`) first.
    pub fn blocked(&self, x: i32, z: i32, pending: impl Fn(i32, i32) -> bool) -> bool {
        self.blocked_stored(x, z, |x, z| (x, z), pending)
    }

    /// [`Self::blocked`] on an aliased level (`horizon_core::chunk_alias`): each neighbour is
    /// looked up at its stored chunk (`stored`), so the ranks across an aliased edge are the
    /// stored chunks' and the order stays acyclic (an alias's key and its stored chunk's could
    /// each wait for the other).
    pub fn blocked_stored(
        &self,
        x: i32,
        z: i32,
        stored: impl Fn(i32, i32) -> (i32, i32),
        pending: impl Fn(i32, i32) -> bool,
    ) -> bool {
        let Some(own) = self.rank(x, z) else {
            return false;
        };
        (-2..=2).any(|dz| {
            (-2..=2).any(|dx| {
                let n = stored(x + dx, z + dz);
                n != (x, z) && self.rank(n.0, n.1).is_some_and(|r| r < own) && pending(n.0, n.1)
            })
        })
    }

    /// Forget the ranks `keep` rejects.
    pub fn retain(&mut self, mut keep: impl FnMut(i32, i32) -> bool) {
        self.rank.retain(|&(x, z), _| keep(x, z));
    }

    /// Shrinks backing storage after a large view settles.
    pub fn shrink_to_fit(&mut self) {
        if self.rank.is_empty() || self.rank.capacity() > self.rank.len().saturating_mul(2).max(256)
        {
            self.rank.shrink_to_fit();
        }
    }

    /// Every ranked chunk, lowest rank first.
    pub fn ordered(&self) -> Vec<(i32, i32)> {
        let mut all: Vec<_> = self.rank.iter().map(|(&k, &r)| (r, k)).collect();
        all.sort_unstable();
        all.into_iter().map(|(_, k)| k).collect()
    }
}

/// `ThrottlingChunkTaskDispatcher`'s limit for player loading tickets.
const TICKETS_IN_FLIGHT: usize = 4;
/// Slots of `PlayerTicketTracker.toUpdateFromLevel` around one player.
const TICKET_SET_CAPACITY: u64 = 8192;
/// `PlayerTicketTracker`'s reach, whatever the view distance.
const TRACKED: i32 = 32;
/// `ChunkLevel.byStatus(ENTITY_TICKING)`, the player loading ticket's level.
const TICKET_LEVEL: i32 = 31;
/// The highest level that gets a FULL task, and the INITIALIZE_LIGHT level.
const FULL_LEVEL: i32 = 33;
const LIGHT_LEVEL: i32 = 34;

/// `HashCommon.mix(ChunkPos.pack(x, z))`.
fn ticket_hash(x: i32, z: i32) -> u64 {
    let packed = u64::from(x as u32) | (u64::from(z as u32) << 32);
    let h = packed.wrapping_mul(0x9E37_79B9_7F4A_7C15);
    let h = h ^ (h >> 32);
    h ^ (h >> 16)
}

/// The chunks whose distance to the nearest player changes when the players' chunks (sorted,
/// each once) go from `old` to `new`: `DistanceManager` moves every player before the tracker
/// runs, so these are the entries of one batch of `toUpdateFromLevel`. May say 0 for a number
/// up to `enough`.
fn changed_chunks(old: &[(i32, i32)], new: &[(i32, i32)], enough: u64) -> u64 {
    const SIDE: usize = 2 * TRACKED as usize + 1;
    let mut moved: Vec<_> = old
        .iter()
        .filter(|p| new.binary_search(p).is_err())
        .chain(new.iter().filter(|p| old.binary_search(p).is_err()))
        .copied()
        .collect();
    moved.sort_unstable();
    // Two squares that all but coincide hold hardly more chunks than one: a step stays small.
    let spread = |axis: fn(&(i32, i32)) -> i32| {
        let (low, high) = (moved.iter().map(axis).min(), moved.iter().map(axis).max());
        SIDE as u64 + u64::from(high.unwrap_or(0).abs_diff(low.unwrap_or(0)))
    };
    let most = (spread(|p| p.0) * spread(|p| p.1)).min((SIDE * SIDE * moved.len()) as u64);
    if most <= enough {
        return 0;
    }
    // The players whose squares meet the one around `(x, z)`.
    let near = |players: &[(i32, i32)], (x, z): (i32, i32), found: &mut Vec<(i32, i32)>| {
        found.clear();
        let from = players.partition_point(|p| p.0 < x - 2 * TRACKED);
        let meets = players[from..]
            .iter()
            .take_while(|p| p.0 <= x + 2 * TRACKED)
            .filter(|p| (p.1 - z).abs() <= 2 * TRACKED);
        found.extend(meets);
    };
    // The distances along row `z` of the square that starts at `left`.
    let row = |players: &[(i32, i32)], left: i32, z: i32| {
        let mut nearest = [TRACKED + 1; SIDE];
        for p in players.iter().filter(|p| (p.1 - z).abs() <= TRACKED) {
            for (x, nearest) in (left..).zip(&mut nearest) {
                *nearest = (*nearest).min((x - p.0).abs().max((z - p.1).abs()));
            }
        }
        nearest
    };
    let (mut before, mut after, mut earlier) = (Vec::new(), Vec::new(), Vec::new());
    let mut changed = 0;
    for (i, &around) in moved.iter().enumerate() {
        near(old, around, &mut before);
        near(new, around, &mut after);
        near(&moved[..i], around, &mut earlier);
        let left = around.0 - TRACKED;
        for z in around.1 - TRACKED..=around.1 + TRACKED {
            // A chunk counts with the first square that holds it. Those squares start no further
            // right, so of this row they hold the beginning.
            let held = earlier.iter().filter(|p| (p.1 - z).abs() <= TRACKED);
            let from = held.map(|p| p.0 + TRACKED + 1 - left).max().unwrap_or(0);
            if from < SIDE as i32 {
                let (was, is) = (row(&before, left, z), row(&after, left, z));
                let pairs = was.iter().zip(&is).skip(from as usize);
                changed += pairs.filter(|(was, is)| was != is).count() as u64;
            }
        }
    }
    changed
}

/// The slots of a fastutil open hash map (load factor 0.75) of `slots` slots after holding
/// `entries`.
fn grown_capacity(mut slots: u64, entries: u64) -> u64 {
    while entries > slots / 4 * 3 {
        slots *= 2;
    }
    slots
}

/// The chunks decorated around a player at `center`, in vanilla's order.
pub fn vanilla_order(center: (i32, i32), radius: i32) -> Vec<(i32, i32)> {
    order_with(center, radius, TICKET_SET_CAPACITY)
}

/// [`vanilla_order`] with `capacity` slots in the ticket map.
fn order_with(center: (i32, i32), radius: i32, capacity: u64) -> Vec<(i32, i32)> {
    use std::cmp::Reverse;
    // A fastutil open hash set iterates its slots from the last to the first;
    // equal keys keep the x-outer, z-inner order a stable sort gives them,
    // through the position in the key rather than a stable sort. The hash is
    // read once per ticket, not once per comparison.
    let mut tickets: Vec<((i32, Reverse<u64>, u32), (i32, i32))> = (-radius..=radius)
        .flat_map(|dx| (-radius..=radius).map(move |dz| (center.0 + dx, center.1 + dz)))
        .enumerate()
        .map(|(i, (x, z))| {
            (
                (
                    (x - center.0).abs().max((z - center.1).abs()),
                    Reverse(ticket_hash(x, z) & (capacity - 1)),
                    i as u32,
                ),
                (x, z),
            )
        })
        .collect();
    tickets.sort_unstable_by_key(|&(key, _)| key);
    let tickets: VecDeque<(i32, i32)> = tickets.into_iter().map(|(_, t)| t).collect();
    // Every chunk this touches lies within `half` of the centre: tickets
    // reach `LIGHT_LEVEL - TICKET_LEVEL` further, and FULL tasks decorate
    // one more ring.
    let half = radius.max(0) + LIGHT_LEVEL - TICKET_LEVEL + 1;
    ticket_order(
        tickets,
        TICKETS_IN_FLIGHT,
        (center.0 - half, center.1 - half),
        (2 * half + 1) as usize,
    )
}

/// The decoration order of `tickets` (level 31) added in turn, at most
/// `in_flight` at a time. Dense grids of `side` chunks from `origin` hold
/// every chunk this touches, in place of hash maps.
fn ticket_order(
    mut tickets: VecDeque<(i32, i32)>,
    in_flight: usize,
    origin: (i32, i32),
    side: usize,
) -> Vec<(i32, i32)> {
    const REACH: i32 = LIGHT_LEVEL - TICKET_LEVEL;
    const DIAM: usize = (2 * REACH + 1) as usize;
    let cell = |(x, z): (i32, i32)| ((x - origin.0) as usize) * side + (z - origin.1) as usize;
    // In-flight tickets with the number of chunks in their 5x5 still not
    // full: a ticket is released once that reaches zero, so the per-task
    // release check is a counter test instead of 25 grid lookups per ticket.
    let mut active: Vec<((i32, i32), u8)> = Vec::new();
    // Queued task per chunk (level, sequence), `NONE` when there is none;
    // stale entries are skipped.
    const NONE: (i32, u64) = (i32::MAX, 0);
    let mut queued = vec![NONE; side * side];
    // A task's level is `TICKET_LEVEL` to `LIGHT_LEVEL`: one FIFO queue per
    // level pops in the `(level, sequence)` order a heap gave, without its log.
    let mut queues: Vec<VecDeque<(i32, i32, u64)>> = (TICKET_LEVEL..=LIGHT_LEVEL)
        .map(|_| VecDeque::new())
        .collect();
    let mut sequence = 0u64;
    let mut full = vec![false; side * side];
    let mut seen = vec![false; side * side];
    let mut order = Vec::new();
    // Each ticket lowers the levels around it to 31 + its Chebyshev distance.
    let mut levels = vec![i32::MAX; side * side];
    // The level of each cell of the 7x7 around a ticket: the same walk for
    // every ticket, so no `abs`, `max` or cell arithmetic per visited block.
    let own: [[i32; DIAM]; DIAM] = std::array::from_fn(|dx| {
        std::array::from_fn(|dz| {
            TICKET_LEVEL + (dx as i32 - REACH).abs().max((dz as i32 - REACH).abs())
        })
    });
    let mut add = |ticket: (i32, i32),
                   active: &mut Vec<((i32, i32), u8)>,
                   queued: &mut [(i32, u64)],
                   queues: &mut [VecDeque<(i32, i32, u64)>],
                   full: &[bool]| {
        let base = cell((ticket.0 - 2, ticket.1 - 2));
        let mut remaining = 0u8;
        for dx in 0..5 {
            for dz in 0..5 {
                if !full[base + dx * side + dz] {
                    remaining += 1;
                }
            }
        }
        active.push((ticket, remaining));
        for dx in -REACH..=REACH {
            let x = ticket.0 + dx;
            let base = cell((x, ticket.1 - REACH));
            for dz in -REACH..=REACH {
                let i = base + (dz + REACH) as usize;
                let own = own[(dx + REACH) as usize][(dz + REACH) as usize];
                // A level that did not go down queues nothing: the cell is
                // already queued at it, or already handled it.
                if own >= levels[i] {
                    continue;
                }
                levels[i] = own;
                if full[i] || own >= queued[i].0 {
                    continue;
                }
                sequence += 1;
                queued[i] = (own, sequence);
                queues[(own - TICKET_LEVEL) as usize].push_back((x, ticket.1 + dz, sequence));
            }
        }
    };
    while active.len() < in_flight {
        let Some(t) = tickets.pop_front() else { break };
        add(t, &mut active, &mut queued, &mut queues, &full);
    }
    while let Some(bucket) = (0..queues.len()).find(|&b| !queues[b].is_empty()) {
        let (x, z, s) = queues[bucket].pop_front().expect("the bucket is not empty");
        let l = TICKET_LEVEL + bucket as i32;
        let chunk = (x, z);
        let i = cell(chunk);
        if queued[i] != (l, s) {
            continue;
        }
        queued[i] = NONE;
        let r = i32::from(l <= FULL_LEVEL);
        for x in chunk.0 - r..=chunk.0 + r {
            for z in chunk.1 - r..=chunk.1 + r {
                let seen = &mut seen[cell((x, z))];
                if !*seen {
                    *seen = true;
                    order.push((x, z));
                }
            }
        }
        if l <= FULL_LEVEL {
            full[i] = true;
            for (t, remaining) in active.iter_mut() {
                if (chunk.0 - t.0).abs() <= 2 && (chunk.1 - t.1).abs() <= 2 {
                    *remaining -= 1;
                }
            }
        }
        active.retain(|&(_, remaining)| remaining > 0);
        while active.len() < in_flight {
            let Some(t) = tickets.pop_front() else { break };
            add(t, &mut active, &mut queued, &mut queues, &full);
        }
    }
    order
}

/// The chunks `/forceload add` over chunks `(x0, z0)..=(x1, z1)` decorates,
/// in vanilla's order: ForceLoadCommand adds a FORCED ticket (level 31) per
/// chunk, x-outer, z-inner, all at once.
pub fn forced_order(x0: i32, z0: i32, x1: i32, z1: i32) -> Vec<(i32, i32)> {
    let tickets = (x0..=x1)
        .flat_map(|x| (z0..=z1).map(move |z| (x, z)))
        .collect();
    let pad = LIGHT_LEVEL - TICKET_LEVEL + 1;
    let side = ((x1 - x0).max(z1 - z0) + 2 * pad + 1) as usize;
    ticket_order(tickets, usize::MAX, (x0 - pad, z0 - pad), side)
}

#[cfg(test)]
mod tests {
    use super::*;
    use horizon_core::chunk_alias::{ChunkAlias, RepeatX};
    use std::collections::HashMap;

    /// Seed 8675309's geodes in chunks (-26, -1) and (14, -20) run into the
    /// trial chambers of (-26, 0) and (14, -19); vanilla decorates the lower
    /// z first, wherever the batch lies, so the chambers are drawn over them.
    #[test]
    fn forced_chunks_decorate_x_outer_z_inner() {
        let rank = |order: &[(i32, i32)], c| order.iter().position(|&o| o == c).unwrap();
        let west = forced_order(-32, -16, -17, -1);
        assert!(rank(&west, (-26, -1)) < rank(&west, (-26, 0)));
        let east = forced_order(0, -32, 15, -17);
        assert!(rank(&east, (14, -20)) < rank(&east, (14, -19)));
        assert_eq!(west[0], (-33, -17));
        assert_eq!(west.len(), 22 * 22);
    }

    /// The hash map version this module had before its dense grids.
    fn hashed_order(center: (i32, i32), radius: i32) -> Vec<(i32, i32)> {
        use std::cmp::Reverse;
        use std::collections::{BinaryHeap, HashSet, VecDeque};
        let mut tickets: Vec<(i32, i32)> = (-radius..=radius)
            .flat_map(|dx| (-radius..=radius).map(move |dz| (center.0 + dx, center.1 + dz)))
            .collect();
        // A fastutil open hash set iterates its slots from the last to the first.
        tickets.sort_by_key(|&(x, z)| {
            (
                (x - center.0).abs().max((z - center.1).abs()),
                Reverse(ticket_hash(x, z) & (TICKET_SET_CAPACITY - 1)),
            )
        });
        let mut tickets: VecDeque<_> = tickets.into();
        let mut active: Vec<(i32, i32)> = Vec::new();
        // Queued task per chunk (level, sequence); stale heap entries are skipped.
        let mut queued: HashMap<(i32, i32), (i32, u64)> = HashMap::new();
        let mut heap = BinaryHeap::new();
        let mut sequence = 0u64;
        let mut full = HashSet::new();
        let mut seen = HashSet::new();
        let mut order = Vec::new();
        // Each ticket lowers the levels around it to 31 + its Chebyshev distance.
        let mut levels: HashMap<(i32, i32), i32> = HashMap::new();
        let mut add = |ticket: (i32, i32),
                       active: &mut Vec<(i32, i32)>,
                       queued: &mut HashMap<(i32, i32), (i32, u64)>,
                       heap: &mut BinaryHeap<Reverse<(i32, u64, (i32, i32))>>,
                       full: &HashSet<(i32, i32)>| {
            active.push(ticket);
            let reach = LIGHT_LEVEL - TICKET_LEVEL;
            for x in ticket.0 - reach..=ticket.0 + reach {
                for z in ticket.1 - reach..=ticket.1 + reach {
                    let own = TICKET_LEVEL + (x - ticket.0).abs().max((z - ticket.1).abs());
                    let l = levels.entry((x, z)).or_insert(i32::MAX);
                    *l = (*l).min(own);
                    let l = *l;
                    if full.contains(&(x, z)) {
                        continue;
                    }
                    if queued.get(&(x, z)).is_none_or(|&(old, _)| l < old) {
                        sequence += 1;
                        queued.insert((x, z), (l, sequence));
                        heap.push(Reverse((l, sequence, (x, z))));
                    }
                }
            }
        };
        for _ in 0..TICKETS_IN_FLIGHT {
            if let Some(t) = tickets.pop_front() {
                add(t, &mut active, &mut queued, &mut heap, &full);
            }
        }
        while let Some(Reverse((l, s, chunk))) = heap.pop() {
            if queued.get(&chunk) != Some(&(l, s)) {
                continue;
            }
            queued.remove(&chunk);
            let r = i32::from(l <= FULL_LEVEL);
            for x in chunk.0 - r..=chunk.0 + r {
                for z in chunk.1 - r..=chunk.1 + r {
                    if seen.insert((x, z)) {
                        order.push((x, z));
                    }
                }
            }
            if l <= FULL_LEVEL {
                full.insert(chunk);
            }
            active.retain(|t| {
                !(-2..=2).all(|dx| (-2..=2).all(|dz| full.contains(&(t.0 + dx, t.1 + dz))))
            });
            while active.len() < TICKETS_IN_FLIGHT {
                let Some(t) = tickets.pop_front() else { break };
                add(t, &mut active, &mut queued, &mut heap, &full);
            }
        }
        order
    }

    #[test]
    fn dense_grids_keep_the_hashed_order() {
        for (center, radius) in [
            ((0, 0), -1),
            ((0, 0), 0),
            ((0, 0), 1),
            ((12, -15), 8),
            ((-30_000, 29_999), 5),
            ((7, 3), 12),
            ((-61, 1234), 32),
        ] {
            assert_eq!(
                vanilla_order(center, radius),
                hashed_order(center, radius),
                "{center:?} radius {radius}"
            );
        }
    }

    #[test]
    fn first_wave_matches_vanilla() {
        // Seed 1891623539983467248, player teleported into chunk 12,-15 with
        // view distance 8: vanilla (JFR) decorates the player's 3x3 square,
        // then the rest of the squares of the tickets at 12,-14, 11,-15 and
        // 13,-14.
        let order = vanilla_order((12, -15), 8);
        let rel: Vec<_> = order
            .iter()
            .take(18)
            .map(|&(x, z)| (x - 12, z + 15))
            .collect();
        assert_eq!(
            rel,
            [
                (-1, -1),
                (-1, 0),
                (-1, 1),
                (0, -1),
                (0, 0),
                (0, 1),
                (1, -1),
                (1, 0),
                (1, 1),
                (-1, 2),
                (0, 2),
                (1, 2),
                (-2, -1),
                (-2, 0),
                (-2, 1),
                (2, 0),
                (2, 1),
                (2, 2),
            ]
        );
        let unique: std::collections::HashSet<_> = order.iter().collect();
        assert_eq!(unique.len(), order.len());
        assert_eq!(order.len(), 23 * 23);
    }

    #[test]
    fn ranks_across_an_aliased_edge_never_block_each_other_in_a_circle() {
        // X repeating every 1024 chunks: -2 is 1022 and 1024 is 0. Ranked under both keys, 1022
        // waited for "1024" and 0 for "-2": each blocked the other for ever.
        let mut order = DecorationOrder::default();
        for x in [1024, -2, 1022, 0] {
            order.rank_or_append(x, 0);
        }
        assert!(order.blocked(1022, 0, |_, _| true) && order.blocked(0, 0, |_, _| true));
        let stored = |x: i32, z: i32| (x.rem_euclid(1024), z);
        assert!(!order.blocked_stored(1022, 0, stored, |_, _| true));
    }

    #[test]
    fn blocked_by_lower_ranks_within_two() {
        let mut order = DecorationOrder::default();
        order.reassign((0, 0), 2, &LevelAlias::NONE, |_, _| false);
        let first = order.ordered()[0];
        assert!(!order.blocked(first.0, first.1, |_, _| true));
        let last = *order.ordered().last().unwrap();
        assert!(order.blocked(last.0, last.1, |_, _| true));
        assert!(!order.blocked(last.0, last.1, |_, _| false));
    }

    /// Seed 1234, view distance 8: the player spawns in chunk -33,4 and is
    /// teleported to -73,-27, which queues 7566 chunks at once, more than the
    /// ticket map holds in 8192 slots. Each pair is in the order three vanilla
    /// runs (JFR `minecraft.ChunkGeneration`) decorated it; 8192 slots give
    /// the reverse.
    #[test]
    fn a_long_jump_grows_the_ticket_map_as_vanilla() {
        let mut order = DecorationOrder::default();
        order.count_moves([(1, Some((-33, 4)))].into_iter(), |_| false);
        order.reassign((-33, 4), 8, &LevelAlias::NONE, |_, _| false);
        let spawn: std::collections::HashSet<_> = order.ordered().into_iter().collect();
        order.count_moves([(1, Some((-73, -27)))].into_iter(), |_| false);
        order.reassign((-73, -27), 8, &LevelAlias::NONE, |x, z| {
            spawn.contains(&(x, z))
        });
        let rank = |(dx, dz): (i32, i32)| order.rank(-73 + dx, -27 + dz).unwrap();
        for (first, then) in [
            ((-2, 0), (0, 2)),
            ((-1, 2), (1, 2)),
            ((0, -2), (2, 0)),
            ((-3, 1), (-1, 3)),
        ] {
            assert!(rank(first) < rank(then), "{first:?} before {then:?}");
        }
    }

    const NOBODY: std::iter::Empty<(u32, Option<PlayerChunks>)> = std::iter::empty();

    /// A teleport moves the tickets once it is confirmed. Its end is ranked before that, as it will
    /// be then; one taken back unconfirmed has moved nothing.
    #[test]
    fn an_unconfirmed_teleport_does_not_grow_the_ticket_map() {
        let (from, to) = ((-33, 4), (-73, -27));
        let mut order = DecorationOrder::default();
        let mut tick = |at, tickets| {
            order.count_moves(
                [(1, Some(PlayerChunks { at, tickets }))].into_iter(),
                |_| false,
            );
            order.reassign(at, 8, &LevelAlias::NONE, |_, _| false);
            // Vanilla's order at `to` after this jump; 8192 slots reverse the pair.
            let rank = |dx, dz| order.rank(to.0 + dx, to.1 + dz);
            (order.ticket_slots(), rank(-2, 0) < rank(0, 2))
        };
        tick(from, from);
        assert_eq!(tick(to, from), (8192, true));
        assert_eq!(tick(from, from).0, 8192);
        assert_eq!(tick(to, from), (8192, true));
        assert_eq!(tick(to, to), (16_384, true));
        assert!(order.settled(&LevelAlias::NONE));
    }

    /// What counts for a teleport's end is the map once its own tickets arrive there, whatever was
    /// expected before: players who trade places grow it if they confirm one after the other, and
    /// another's jump grows it only once that one is confirmed.
    #[test]
    fn a_confirmed_teleport_is_ranked_again_if_it_found_another_size() {
        // Each player's chunk and the end of their teleport, the first one's being ranked.
        for (first, second, expected, found, aliased) in [
            (
                ((0, 0), (1020, 0)),
                ((1000, 0), (0, 0)),
                8192,
                16_384,
                false,
            ),
            (
                ((-2048, 0), (-1028, 0)),
                ((-1048, 0), (-2048, 0)),
                8192,
                16_384,
                true,
            ),
            (
                ((0, 0), (20, 0)),
                ((1000, 0), (2000, 0)),
                32_768,
                8192,
                false,
            ),
        ] {
            let repeat = aliased.then(|| Arc::new(RepeatX(1024)) as Arc<dyn ChunkAlias>);
            let alias = &LevelAlias::new(repeat);
            let center = alias.chunk(first.1.0, first.1.1);
            let mut order = DecorationOrder::default();
            let count = |order: &mut DecorationOrder, first, second: Option<PlayerChunks>| {
                order.count_moves([(1, Some(first)), (2, second)].into_iter(), |_| false);
            };
            let on_the_way = |(tickets, at)| PlayerChunks { at, tickets };
            count(&mut order, first.0.into(), None);
            count(&mut order, first.0.into(), Some(second.0.into()));
            assert_eq!(order.ticket_slots(), 8192);
            count(&mut order, on_the_way(first), Some(on_the_way(second)));
            order.reassign(center, 8, alias, |_, _| false);
            let slots = |order: &DecorationOrder| order.ranked.as_ref().unwrap().slots;
            assert_eq!((slots(&order), order.settled(alias)), (expected, true));
            count(&mut order, first.1.into(), Some(on_the_way(second)));
            assert_eq!((order.ticket_slots(), order.outgrown(alias)), (found, true));
            order.reassign(center, 8, alias, |_, _| false);
            assert_eq!((slots(&order), order.settled(alias)), (found, true));
            // The other's confirmation comes too late to matter here.
            count(&mut order, first.1.into(), Some(second.1.into()));
            assert_eq!((slots(&order), order.settled(alias)), (found, true));
        }
    }

    /// Two parts of a level move a player each in one tick, in either order. Trading places moves
    /// nobody far; a jump does, and is ranked again once it is counted.
    #[test]
    fn parts_of_a_level_count_their_moves_together() {
        for swapped in [false, true] {
            let mut level = DecorationOrder::default();
            let mut parts = [level.fork(), level.fork()];
            let mut tick = |level: &mut DecorationOrder, mut moves: [(usize, (i32, i32)); 2]| {
                if swapped {
                    moves.reverse();
                }
                for (part, chunk) in moves {
                    parts[part].move_players([(part as u32, Some(chunk))].into_iter());
                    parts[part].reassign(chunk, 8, &LevelAlias::NONE, |_, _| false);
                }
                level.count_moves(NOBODY, |_| false);
                (
                    level.ticket_slots(),
                    [0, 1].map(|p| parts[p].outgrown(&LevelAlias::NONE)),
                )
            };
            // One after the other, so that joining does not grow the map either.
            level.count_moves([(0, Some((0, 0)))].into_iter(), |_| false);
            assert_eq!(
                tick(&mut level, [(0, (0, 0)), (1, (1000, 0))]),
                (8192, [false; 2])
            );
            assert_eq!(
                tick(&mut level, [(0, (1020, 0)), (1, (0, 0))]),
                (8192, [false; 2])
            );
            assert_eq!(
                tick(&mut level, [(0, (5000, 0)), (1, (0, 0))]),
                (16_384, [true, false])
            );
            assert_eq!(
                tick(&mut level, [(0, (5000, 0)), (1, (0, 0))]),
                (16_384, [false; 2])
            );
        }
    }

    #[test]
    fn who_stands_still_keeps_their_order_when_the_next_moves_grow_the_map() {
        let alias = LevelAlias::NONE;
        let still = (1, Some((0, 0)));
        let mut order = DecorationOrder::default();
        order.count_moves([still].into_iter(), |_| false);
        // Seen again after the count, as in a view pass, and only then ranked.
        order.move_players([still].into_iter());
        order.reassign((0, 0), 10, &alias, |_, _| false);
        assert!(order.settled(&alias), "nothing is left to count");
        let far = [still, (2, Some((1000, 0))), (3, Some((0, 1000)))];
        order.count_moves(far.into_iter(), |_| false);
        assert_eq!(order.ticket_slots(), 16384);
        assert!(
            !order.outgrown(&alias),
            "ranked with the map of its own move"
        );

        // Who did move is ranked for the count to come.
        order.move_players([(1, Some((40, 0)))].into_iter());
        order.reassign((40, 0), 10, &alias, |_, _| false);
        assert!(!order.settled(&alias));
    }

    #[test]
    fn decorated_chunks_keep_their_place() {
        let mut order = DecorationOrder::default();
        order.reassign((0, 0), 1, &LevelAlias::NONE, |_, _| false);
        let before = order.rank(0, 0);
        order.reassign((10, 0), 1, &LevelAlias::NONE, |x, _| x < 5);
        assert_eq!(order.rank(0, 0), before);
        assert!(order.rank(10, 0) > order.rank(2, 2));
    }

    #[test]
    fn shrink_to_fit_releases_excess_rank_capacity() {
        let mut order = DecorationOrder::default();
        order.reassign((0, 0), 20, &LevelAlias::NONE, |_, _| false);
        let cap_before = order.rank.capacity();
        assert!(cap_before >= 1600);
        order.retain(|x, z| x.abs() <= 2 && z.abs() <= 2);
        order.shrink_to_fit();
        assert!(order.rank.capacity() < cap_before);
        order.retain(|_, _| false);
        order.shrink_to_fit();
        assert_eq!(order.rank.capacity(), 0);
    }
}

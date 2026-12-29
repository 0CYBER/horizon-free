//! An entity with items (a chest cart, a donkey, an item frame, a dropped item) that went to another chunk since it was
//! saved is still in the record of the old one. If the two chunks are then written at different times, a crash in between
//! leaves files that don't fit together. So before either chunk is written or unloads both records are changed as one
//! write ([`horizon_client::save::together`]).
//!
//! An entity that goes to another region stays in its old record until that region has it, which then changes both. The
//! region it leaves never writes it where it goes: the other one could load that record before it is handed the entity.
//!
//! For this [`StoredItems`] knows in which chunk's record each such entity is. Losing an entry is harmless: the entity
//! counts as one that was never saved. Trips to another level have a list of their own (`region_arrivals.rs`).
use super::*;
use horizon_client::{
    fast_hash::{FxHashMap, FxHashSet},
    save::{
        SaveDir,
        together::{EntityEdit, Together, Uuid},
    },
};
use std::{collections::VecDeque, sync::mpsc};

type ChunkKey = (i32, i32);
type Outcome = std::result::Result<(), String>;

/// How soon a write that failed is tried again.
const AGAIN: Duration = Duration::from_secs(10);
/// How soon an entity from another region is looked for again when its chunk is not loaded yet.
const LOOK: Duration = Duration::from_secs(1);

/// Where the stored record of an entity is.
#[derive(Clone, Copy)]
struct Stored {
    uuid: Uuid,
    chunk: ChunkKey,
}

#[derive(Default)]
pub(super) struct StoredItems {
    entities: FxHashMap<u32, Stored>,
    /// Those another region handed over whose record is still where that one had them, and when to look for them.
    crossed: FxHashSet<u32>,
    look: Option<Instant>,
    /// The writes on their way to the disk.
    writing: VecDeque<mpsc::Receiver<Outcome>>,
    /// The last one failed, and is tried again then.
    again: Option<Instant>,
}

impl StoredItems {
    /// This level's old record must be rewritten by one of the source
    /// columns. A third column (or region) would be outside the exchange.
    pub(super) fn can_exchange(&self, id: u32, owns: impl FnOnce(ChunkKey) -> bool) -> bool {
        !self.crossed.contains(&id)
            && self.again.is_none()
            && self
                .entities
                .get(&id)
                .is_none_or(|stored| owns(stored.chunk))
    }

    pub(super) fn move_to(&mut self, id: u32, to: &mut Self) {
        if let Some(stored) = self.entities.remove(&id) {
            to.entities.insert(id, stored);
        }
        if self.crossed.remove(&id) {
            to.crossed.insert(id);
            to.look = None;
        }
    }
    /// What another region remembers of the entities it hands over.
    pub(super) fn crossed(&mut self, other: &mut Self) {
        self.crossed.extend(other.entities.keys());
        self.look = None;
        self.absorb(other);
    }
    /// Whether nothing waits to be written.
    #[cfg(test)]
    pub(super) fn at_rest(&mut self, save: &SaveDir) -> bool {
        self.settle(save);
        self.crossed.is_empty() && self.writing.is_empty() && self.again.is_none()
    }
    pub(super) fn absorb(&mut self, other: &mut Self) {
        self.entities.extend(other.entities.drain());
        self.crossed.extend(other.crossed.drain());
        self.writing.append(&mut other.writing);
        self.again = self.again.or(other.again);
    }
    /// What came of the writes sent off: one warning when they begin to fail, and a line when they work again. One
    /// that works does not make up for what another still owes.
    fn settle(&mut self, save: &SaveDir) {
        let owed = || !save.unwritten_entities().is_empty() || save.owes_records();
        while let Some(first) = self.writing.front() {
            let result = match first.try_recv() {
                Err(mpsc::TryRecvError::Empty) => return,
                answer => answer.unwrap_or_else(|_| Err("the region was let go".into())),
            };
            self.writing.pop_front();
            let retry = result.is_err() || (self.again.is_some() && owed());
            match &result {
                Err(error) if self.again.is_none() => log::warn!(
                    "Horizon: entities that moved to another chunk are not saved: {error}; tried again every {} s",
                    AGAIN.as_secs()
                ),
                Ok(()) if self.again.is_some() && !retry => {
                    log::info!("Horizon: entities that move to another chunk are saved again");
                }
                _ => {}
            }
            self.again = retry.then(|| Instant::now() + AGAIN);
        }
        if self.writing.is_empty() && self.again.is_some() && !owed() {
            self.again = None;
        }
    }
}

/// An entity that is or holds items, or whose record is out of date until it is written, and the chunk it is saved in:
/// where it stands, or what it rides.
struct Holder {
    id: u32,
    chunk: ChunkKey,
    /// Whether it has items now.
    holds: bool,
}

fn chunk_at(x: f64, z: f64) -> ChunkKey {
    ((x.floor() as i32) >> 4, (z.floor() as i32) >> 4)
}

impl Game<'_> {
    fn items_are_followed(&self) -> bool {
        self.remote.is_none()
            && !self.world_root.as_os_str().is_empty()
            && self.save.saves_together()
    }

    /// [`Game::item_holders_indexed`], with the save index so that the vehicles of many are found at once.
    fn item_holders(&mut self, pick: impl Fn(&Self, u32, ChunkKey) -> bool) -> Vec<Holder> {
        self.with_save_index(|game| game.item_holders_indexed(pick))
    }

    /// The entities that are or hold items, of those `pick` wants by ID and chunk. A mob that was emptied stays one
    /// while its record is followed: that one is out of date until it is written.
    ///
    /// Left out on purpose: arrows that can be picked up, thrown items and potions, item displays and `others`.
    fn item_holders_indexed(&self, pick: impl Fn(&Self, u32, ChunkKey) -> bool) -> Vec<Holder> {
        let mut out = Vec::new();
        let mut add = |id: u32, x: f64, z: f64, holds: bool| {
            let mut chunk = chunk_at(x, z);
            let root = self.save_root(id);
            if root != id
                && let Some(at) =
                    (self.level_entity(root as i32)).and_then(|t| self.target_position(t))
            {
                chunk = chunk_at(at[0], at[2]);
            }
            let chunk = self.world.chunks.canonical(chunk);
            if pick(self, id, chunk) && !self.persist.unsaved.contains(&id) {
                out.push(Holder { id, chunk, holds });
            }
        };
        let middle =
            |(lo, hi): ([f64; 3], [f64; 3])| ((lo[0] + hi[0]) / 2.0, (lo[2] + hi[2]) / 2.0);
        for d in &self.dropped {
            if d.stack.count > 0 && (d.pickup_delay != 32767 || d.age != 5999) {
                add(d.id, d.position.x, d.position.z, true);
            }
        }
        for f in &self.item_frames {
            let (x, z) = middle(f.bounds());
            add(f.id, x, z, true);
        }
        for s in &self.armor_stands {
            add(s.id, s.position.x, s.position.z, true);
        }
        for b in &self.boats {
            add(b.id, b.position.x, b.position.z, true);
        }
        for t in &self.tridents {
            add(t.id, t.position.x, t.position.z, true);
        }
        for c in &self.carts {
            add(c.id, c.position.x, c.position.z, true);
        }
        for m in self.mobs.iter().filter(|m| !m.removed) {
            let e = &m.extra;
            let mut slots = e.equipment.iter().chain(&e.items);
            let holds = slots.any(Option::is_some) || !e.inventory.is_empty();
            if holds || self.persist.stored_items.entities.contains_key(&m.id) {
                add(m.id, m.position.x, m.position.z, holds);
            }
        }
        out
    }

    /// Before the entities of `chunks` are written: their records are found again by UUID, so each one that holds items
    /// has one.
    pub(super) fn name_item_holders(&mut self, chunks: &HashSet<ChunkKey>) {
        if self.items_are_followed() {
            for h in self.item_holders(|_, _, chunk| chunks.contains(&chunk)) {
                let uuid = self.uuid_for(h.id);
                self.persist.uuids.get_or_insert_with(h.id, || uuid);
            }
        }
    }

    /// The entity records of `chunks` are, or are about to be, what this game holds there: a whole save, a load, or an
    /// unload, after which the game holds none of them.
    pub(super) fn note_entities_stored(&mut self, chunks: &HashSet<ChunkKey>) {
        if !self.items_are_followed() || chunks.is_empty() {
            return;
        }
        let holders = self.item_holders(|_, _, chunk| chunks.contains(&chunk));
        let stored = &mut self.persist.stored_items;
        stored.entities.retain(|_, s| !chunks.contains(&s.chunk));
        for Holder { id, chunk, .. } in holders.into_iter().filter(|h| h.holds) {
            if let Some(&uuid) = self.persist.uuids.get(&id) {
                stored.entities.insert(id, Stored { uuid, chunk });
            }
        }
    }

    /// Before the chunks `keys` unload: what went from one of them to another chunk, or came from there.
    pub(super) fn save_items_of(&mut self, keys: &[ChunkKey]) {
        self.save_moved_items(|_, record, chunk| keys.contains(&record) || keys.contains(&chunk));
    }

    /// Writes the entities with items that are in another chunk than their record, of those `pick` wants by ID, the chunk
    /// of their record and the one they are in: out of the one record and into the other. Only into chunks this game has.
    pub(super) fn save_moved_items(&mut self, pick: impl Fn(u32, ChunkKey, ChunkKey) -> bool) {
        self.persist.stored_items.settle(&self.save);
        if !self.items_are_followed()
            || self.world.carrier_fences.is_broken()
            || !self.region_write_allowed()
            || Self::admit_entity_save().is_err()
        {
            return;
        }
        let unwritten = self.save.unwritten_entities();
        let holders = self.item_holders(|game, id, chunk| {
            (game.persist.stored_items.entities.get(&id)).is_some_and(|s| {
                (s.chunk != chunk && pick(id, s.chunk, chunk)) || unwritten.contains(&s.uuid)
            }) && game.world.chunks.contains_key(&chunk)
                && !game.chunk_owned_by_other_region(chunk)
        });
        let moved: FxHashMap<Uuid, Holder> = (holders.into_iter())
            .map(|h| (self.persist.stored_items.entities[&h.id].uuid, h))
            .collect();
        if moved.is_empty() && !self.save.owes_records() {
            return;
        }
        let chunks: HashSet<ChunkKey> = moved.values().map(|h| h.chunk).collect();
        let mut entities: HashMap<ChunkKey, EntityEdit> = HashMap::new();
        let mut now = Vec::new();
        if !chunks.is_empty() {
            for (chunk, trees) in self.entity_trees_standing_in(&chunks) {
                for tree in trees {
                    let mut uuids = FxHashSet::default();
                    persist::collect_tag_uuids(&tree, &mut uuids);
                    let holders: Vec<_> = uuids.iter().filter_map(|uuid| moved.get(uuid)).collect();
                    if holders.is_empty() {
                        continue;
                    }
                    for h in holders {
                        let old = self.persist.stored_items.entities[&h.id];
                        if old.chunk != chunk {
                            // With whatever it rides or carries.
                            (entities.entry(old.chunk).or_default().remove).extend(&uuids);
                        }
                        now.push((h.id, Stored { chunk, ..old }));
                    }
                    entities.entry(chunk).or_default().add.push(tree);
                }
            }
        }
        let (tell, done) = mpsc::channel();
        let job = Together {
            entities,
            apart: self.persist.stored_items.again.is_some(),
            done: Some(Box::new(move |result| drop(tell.send(result)))),
        };
        // Refused, nothing has changed: the next save finds the same.
        if self
            .save
            .save_together_with_data(
                job,
                self.regions.abandoned.as_deref(),
                self.persist.custom_snapshot(),
            )
            .is_ok()
        {
            let stored = &mut self.persist.stored_items;
            stored.entities.extend(now);
            stored.writing.push_back(done);
        }
    }

    /// Every tick: what came from another region is written where it is now, and a write that failed is tried again.
    pub(super) fn save_items_that_crossed(&mut self) {
        let stored = &mut self.persist.stored_items;
        stored.settle(&self.save);
        let now = Instant::now();
        if stored.again.is_some_and(|at| now >= at) {
            stored.again = Some(now + AGAIN);
            self.save_moved_items(|_, _, _| false);
        }
        let stored = &mut self.persist.stored_items;
        if !stored.crossed.is_empty() && stored.look.is_none_or(|at| now >= at) {
            stored.look = Some(now + LOOK);
            let mut crossed = std::mem::take(&mut stored.crossed);
            self.save_moved_items(|id, _, _| crossed.contains(&id));
            let waits: FxHashMap<u32, ChunkKey> = (self
                .item_holders(|_, id, _| crossed.contains(&id)))
            .into_iter()
            .map(|h| (h.id, h.chunk))
            .collect();
            let stored = &mut self.persist.stored_items;
            crossed.retain(|id| {
                let record = stored.entities.get(id).map(|stored| stored.chunk);
                record.is_some() && waits.get(id).is_some_and(|chunk| record != Some(*chunk))
            });
            stored.crossed.extend(crossed);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A region splits before what another one handed over is written.
    #[test]
    fn what_waits_to_be_written_moves_with_its_entity() {
        let (mut from, mut to) = (StoredItems::default(), StoredItems::default());
        from.crossed.extend([1, 2]);
        from.move_to(1, &mut to);
        assert!(to.crossed.contains(&1) && !from.crossed.contains(&1));
        assert!(from.crossed.contains(&2) && !to.crossed.contains(&2));
    }
}

#[cfg(test)]
#[path = "save_together/mob_riders.rs"]
mod mob_riders;

//! Entities for native server mods (docs/modding/src/how-to/native-mods.md, "Entities"): spawn
//! any entity from its compound as `/summon` does, and move, show or remove
//! the entities Horizon keeps without simulating them (displays, markers,
//! interactions); `native_display_refs.rs` poses displays. They act where
//! the world is simulated, in the level in place, which each names by its
//! `dimension` (`minecraft:overworld`) as `native_set_block` does.
use super::{
    Game,
    commands::{Target, place_summoned, strip_finalize_tree},
};
use horizon_core::geometry::Vec3;
use horizon_core::nbt::{Compound, Tag};

/// Whether a position is one `/summon` takes.
fn position_ok(pos: [f64; 3]) -> bool {
    pos.iter().all(|v| v.is_finite())
        && pos[0].abs() < 30_000_000.0
        && pos[2].abs() < 30_000_000.0
        && (-20_000_000.0..20_000_000.0).contains(&pos[1])
}

/// The id of a summoned stack's root: its command target's, else `first`,
/// the first id handed out, when an entity no command target stands for
/// (`live`) holds it.
fn root_id(target: Option<Target>, first: u32, live: impl Fn(u32) -> bool) -> Option<u32> {
    match target {
        Some(t) => target_id(t),
        None => live(first).then_some(first),
    }
}

/// The entity id a summoned stack's root is known by.
pub(super) fn target_id(t: Target) -> Option<u32> {
    match t {
        Target::Mob(id)
        | Target::Item(id)
        | Target::Orb(id)
        | Target::Projectile(id)
        | Target::Stand(id)
        | Target::Frame(id)
        | Target::Painting(id)
        | Target::Boat(id)
        | Target::Cart(id)
        | Target::Other(id)
        | Target::Fangs(id)
        | Target::Crystal(id)
        | Target::Dragon(id)
        | Target::DragonPart(id)
        | Target::Tnt(id)
        | Target::Cushion(id)
        | Target::Falling(id)
        | Target::Rocket(id)
        | Target::Trident(id)
        | Target::Spawner(id)
        | Target::Cloud(id)
        | Target::Hook(id)
        | Target::Knot(id)
        | Target::General(id) => Some(id),
        Target::Player | Target::Guest(_) => None,
    }
}

#[allow(dead_code)]
impl Game<'_> {
    /// Whether this game simulates the level `dimension`.
    fn native_simulates_level(&self, dimension: &str) -> bool {
        self.is_logical_server() && dimension == self.dim.id()
    }
    /// Spawns an entity of `kind` (`minecraft:item_display`) at `pos` in the
    /// level in place, `dimension`, from `nbt` (its compound, as `/summon
    /// <kind> <pos> <nbt>` takes it; passengers included): its id. None on a
    /// client's copy of the world, for another dimension, a position outside
    /// `/summon`'s bounds, a chunk that isn't loaded, a kind Horizon can't
    /// load, one a mod kept out (`native_entity_join_level`), or with the entity ids exhausted.
    /// Inside a transaction the id comes back at once: a join a mod cancels at the root commit
    /// leaves its handle stale.
    pub(super) fn summon(
        &mut self,
        dimension: &str,
        kind: &str,
        pos: [f64; 3],
        nbt: Compound,
    ) -> Option<u32> {
        if self.entity_ids_exhausted() {
            return None;
        }
        if !self.native_simulates_level(dimension) || !position_ok(pos) {
            return None;
        }
        let chunk = ((pos[0].floor() as i32) >> 4, (pos[2].floor() as i32) >> 4);
        if !self.world.chunks.contains_key(&chunk) {
            return None;
        }
        let mut tag = nbt;
        tag.insert("id".into(), Tag::String(kind.into()));
        // As `/summon <kind> <pos> <nbt>` takes it: with an NBT argument vanilla
        // does not finalize the mob (`SummonCommand.createEntity`), so a
        // `horizon:finalize` in it is not the caller's to set.
        let mut tag = Tag::Compound(tag);
        strip_finalize_tree(&mut tag);
        // As `/summon` does: every entity of the stack, passengers included,
        // stands at `pos`.
        place_summoned(&mut tag, pos);
        let from = self.mobs.len();
        let first = self.next_entity + 1;
        let deferred = (self.tnts.len(), self.falling.len(), self.rockets.len());
        let target = self.spawn_entity_from_nbt(tag);
        // These roots take their id as they load, and a rocket has no command
        // Target variant. Select the newly appended root, never an older waiting entity.
        let root = match kind {
            "minecraft:tnt" if deferred.0 < self.tnts.len() => {
                Some(super::entity_residency::assign_resident_id!(
                    self.tnts,
                    deferred.0,
                    e,
                    &mut self.next_entity,
                    None
                ))
            }
            "minecraft:falling_block" if deferred.1 < self.falling.len() => {
                Some(super::entity_residency::assign_resident_id!(
                    self.falling,
                    deferred.1,
                    f,
                    &mut self.next_entity,
                    Some(&f.attachment_lifetime)
                ))
            }
            "minecraft:firework_rocket" if deferred.2 < self.rockets.len() => {
                Some(super::entity_residency::assign_resident_id!(
                    self.rockets,
                    deferred.2,
                    e,
                    &mut self.next_entity,
                    None
                ))
            }
            _ => None,
        };
        self.native_mobs_joined(from, false);
        // Otherwise the root is the first entity spawned, also for kinds no
        // command target stands for (experience orbs, end crystals, cushions). An id handed out to an
        // entity a mod then kept out is not given back, so the root must be
        // there.
        root.or_else(|| {
            root_id(target, first, |id| {
                self.orbs.iter().any(|o| o.id == id)
                    || self.crystals.iter().any(|c| c.id == id)
                    || self.cushions.iter().any(|c| c.id == id)
            })
        })
    }
}

/// Whether an `OtherEntity` kind joins and leaves the level through the entity
/// lifecycle hooks (`entity_join_level`, `entity_leave_level`): displays, markers,
/// and interactions.
pub(super) fn is_joinable_other(kind: &str) -> bool {
    matches!(
        kind,
        "minecraft:block_display"
            | "minecraft:item_display"
            | "minecraft:text_display"
            | "minecraft:marker"
            | "minecraft:interaction"
    )
}

/// The entities the walk does not hold: Horizon keeps these in lists of their own.
#[derive(Clone, Copy)]
enum Apart {
    Crystal(usize),
    Cushion(usize),
    Painting(usize),
    Frame(usize),
    Other(usize),
    Dragon(usize),
}

/// One entity a mod is told of: in the walk, or apart from it.
#[derive(Clone, Copy)]
enum Slot {
    Walk(super::entity::EntityHandle),
    Apart(Apart),
}

/// Entities joining and leaving the level (`native_entity_join_level`,
/// `native_entity_leave_level`), for every kind in the entity walk and the
/// lists kept apart from it. Kept out of `native_hooks.rs`, whose lines may not hold macros.
impl Game<'_> {
    /// Whether an entity may have joined since the last announcement. A join
    /// in another level may cause one harmless walk of this level.
    fn joins_pending(&self) -> bool {
        horizon_client::join_seq::JoinSeq::latest() > self.persist.joined_seq
    }
    /// Tells `native_entity_join_level` once for every entity added since the
    /// last call, of any kind, in insertion order. A mod that cancels takes
    /// the entity back out here,
    /// before it ticks again, and `/summon` of it fails (`joins_canceled`).
    /// `loaded_from_disk` is for the entities that came with a chunk. Returns
    /// whether `watch` (an id, or 0) is still in the level. Walks the lists
    /// with static dispatch and allocates nothing but the kind name of an
    /// entity it announces; nothing runs when no mod is loaded, on a client
    /// of a server (which tells nothing), or when nothing is new.
    /// Inside a transaction open in this level, construction is still told now, and the join
    /// at its root commit (`transactions/entities.rs`), with this call's `loaded_from_disk`, in
    /// insertion order and before the transaction's removals take effect; the entity is kept
    /// until then. The same holds for a call a listener makes while that commit is told: its
    /// joins are told after the batch being told. A `through` is the commit's own flush of one
    /// batch, never held.
    pub(super) fn native_joins_flush(&mut self, loaded_from_disk: bool, watch: u32) -> bool {
        self.flush_joins(loaded_from_disk, watch, &[], None)
    }
    /// [`Self::native_joins_flush`], never announcing the entities `removed` names and, with a
    /// `through`, none that joined after it: a root commit's, for the entities its transaction
    /// added and removed, each held flush keeping its own `loaded_from_disk`.
    pub(in crate::game) fn flush_joins(
        &mut self,
        loaded_from_disk: bool,
        watch: u32,
        removed: &[u32],
        through: Option<horizon_client::join_seq::JoinSeq>,
    ) -> bool {
        if self.remote.is_some() || mod_api::__private::mods().is_empty() || !self.joins_pending() {
            return true;
        }
        self.assign_pending_join_ids();
        // Read before this call's own announcement is held: it reaches the entities to construct.
        let held_before = self.held_joins_through();
        if through.is_none()
            && self.hold_announcement(super::transactions::Announcement::Joins {
                loaded_from_disk,
                through: horizon_client::join_seq::JoinSeq::latest(),
            })
        {
            // What an earlier held flush of this level told is constructed already; with a toss
            // still asked it may have stopped short, so then everything since the mark is looked at.
            let mut mark = self.persist.joined_seq;
            if self.native_lifecycle.held_joins.is_empty() {
                mark = mark.max(held_before);
            }
            while let Some((slot, id, seq)) = self.next_unannounced(mark, &[], None) {
                mark = seq;
                let kind = self.slot_kind_and_position(slot).0;
                self.construct_joining(id, &kind);
            }
            return true;
        }
        let latest = horizon_client::join_seq::JoinSeq::latest();
        let observed = through.map_or(latest, |through| through.min(latest));
        let mut kept = true;
        while let Some((slot, id, seq)) =
            self.next_unannounced(self.persist.joined_seq, removed, through)
        {
            self.persist.joined_seq = seq;
            let (kind, at) = self.slot_kind_and_position(slot);
            let mut canceled = false;
            let dimension = self.dim.id();
            self.construct_joining(id, &kind);
            self.native_entity_join_level(
                dimension,
                id,
                &kind,
                [at.x, at.y, at.z],
                loaded_from_disk,
                &mut canceled,
            );
            let spawn = self
                .native_lifecycle
                .pending_item_spawns
                .iter()
                .position(|entry| entry.0 == id)
                .map(|index| self.native_lifecycle.pending_item_spawns.remove(index));
            if canceled {
                self.persist.joins_canceled += 1;
                self.forget_entity(id);
                // Handles are indexes: the entity is taken out before any
                // other change to its list.
                self.discard_slot(slot);
                kept &= id != watch;
            } else {
                self.remember_join(id, kind.into_owned());
                // `addEntity` files it under its section, untold.
                self.entity_section_joined(id, [at.x, at.y, at.z]);
                if let Some((id, item, count, position)) = spawn {
                    self.native_item_spawn(id, &item, count, position);
                }
            }
        }
        // A held toss is not past yet: the mark stays before it.
        if self.native_lifecycle.held_joins.is_empty() {
            self.persist.joined_seq = self.persist.joined_seq.max(observed);
        }
        kept
    }

    /// `Entity.<init>` comes before `addFreshEntity`: an entity that started on a path that
    /// doesn't tell it (`entity_initialization.rs`) is told here.
    fn construct_joining(&mut self, id: u32, kind: &str) {
        self.initialize_entity(mod_api::Holder::Entity(id), kind);
        // Constructor writes were canonical but unbound before insertion.
        // The real lifetime is now resident, before join listeners query it.
        if self
            .entity_attachments
            .get(&id)
            .is_some_and(|map| map.has_index_entries())
            && let Err(error) = self.bind_resident_entity_attachments(id)
        {
            log::warn!("constructor attachment binding failed for entity {id}: {error:?}");
        }
    }

    /// Gives every stored entity without an id its id, list by list. A list that was not written since a pass
    /// over it left none without an id (its `ListStamp` is the same) holds none now, and is not walked: a blast
    /// that drops thousands of items flushes the joins once per item.
    fn assign_pending_join_ids(&mut self) {
        self.assign_dragon_and_crystal_ids();
        use super::entity_residency::assign_resident_ids;
        macro_rules! pass {
            ($slot:expr, $($list:ident).+, $entity:ident, $lifetime:expr) => {
                let unwritten =
                    self.native_lifecycle.ids_assigned[$slot] == Some(self.$($list).+.stamp());
                if !unwritten {
                    assign_resident_ids!(self.$($list).+, $entity, &mut self.next_entity, $lifetime);
                    let all = self.$($list).+.iter().all(|entity| entity.id != 0);
                    self.native_lifecycle.ids_assigned[$slot] =
                        all.then(|| self.$($list).+.stamp());
                }
            };
        }
        pass!(0, tnts, t, None);
        pass!(1, falling, f, Some(&f.attachment_lifetime));
        pass!(2, creatures.projectiles, p, Some(&p.attachment_lifetime));
        pass!(3, tridents, t, None);
        pass!(4, rockets, r, None);
    }
    /// The entity inserted earliest after `mark` (and, with a `through`, no later than it), but
    /// the `skipped`. Through the resident table's join order when it can say, else by a walk of every list.
    fn next_unannounced(
        &self,
        mark: horizon_client::join_seq::JoinSeq,
        skipped: &[u32],
        through: Option<horizon_client::join_seq::JoinSeq>,
    ) -> Option<(Slot, u32, horizon_client::join_seq::JoinSeq)> {
        if let Some(fast) = self.next_unannounced_indexed(mark, skipped, through) {
            return fast;
        }
        self.next_unannounced_scan(mark, skipped, through)
    }
    /// [`Self::next_unannounced`] by the resident table: the rows above `mark` in join order, the first one the
    /// walk lists hold in the level in place, then the kept-apart lists (small) as the walk does. The outer None:
    /// the table is busy and the walk decides.
    fn next_unannounced_indexed(
        &self,
        mark: horizon_client::join_seq::JoinSeq,
        skipped: &[u32],
        through: Option<horizon_client::join_seq::JoinSeq>,
    ) -> Option<Option<(Slot, u32, horizon_client::join_seq::JoinSeq)>> {
        use horizon_client::join_seq::JoinSeq;
        let refused = |id: u32| {
            skipped.contains(&id)
                || self
                    .persist
                    .live
                    .binary_search_by_key(&id, |entry| entry.0)
                    .is_ok()
                || self
                    .persist
                    .removals
                    .iter()
                    .chain(self.persist.destroying_vehicles.iter())
                    .any(|target| {
                        matches!(*target, super::commands::Target::Boat(n) | super::commands::Target::Cart(n) if n == id)
                    })
        };
        let dimension = self.dim.key();
        let found = self
            .resident_entities
            .table
            .try_borrow_mut()
            .ok()?
            .first_joined_after(mark, through, |id, at| {
                if at.owner.dimension != dimension || refused(id) {
                    return None;
                }
                self.resident_handle_at(at, id)
            });
        let mut best: Option<(Slot, u32, JoinSeq)> =
            found.map(|(seq, id, handle)| (Slot::Walk(handle), id, seq));
        let mut offer = |slot: Slot, id: u32, seq: JoinSeq| {
            if refused(id) {
                return;
            }
            if seq > mark
                && through.is_none_or(|through| seq <= through)
                && best.is_none_or(|(_, _, previous)| seq < previous)
            {
                best = Some((slot, id, seq));
            }
        };
        for (i, c) in self.crystals.iter().enumerate() {
            offer(Slot::Apart(Apart::Crystal(i)), c.id, c.join);
        }
        for (i, c) in self.cushions.iter().enumerate() {
            offer(Slot::Apart(Apart::Cushion(i)), c.id, c.join);
        }
        for (i, p) in self.paintings.iter().enumerate() {
            offer(Slot::Apart(Apart::Painting(i)), p.id, p.join);
        }
        for (i, f) in self.item_frames.iter().enumerate() {
            offer(Slot::Apart(Apart::Frame(i)), f.id, f.join);
        }
        for (i, o) in self.others.iter().enumerate() {
            if is_joinable_other(&o.kind) {
                offer(Slot::Apart(Apart::Other(i)), o.id, o.join);
            }
        }
        for (index, d) in self.dragon.iter().enumerate() {
            offer(Slot::Apart(Apart::Dragon(index)), d.id, d.join);
        }
        // A toss still being asked (`item_toss`) ends the flush: it and what joined after wait.
        Some(best.filter(|&(_, id, _)| !self.native_lifecycle.held_joins.contains(&id)))
    }
    /// The entity inserted earliest after `mark` (and, with a `through`, no later than it), but
    /// the `skipped`.
    fn next_unannounced_scan(
        &self,
        mark: horizon_client::join_seq::JoinSeq,
        skipped: &[u32],
        through: Option<horizon_client::join_seq::JoinSeq>,
    ) -> Option<(Slot, u32, horizon_client::join_seq::JoinSeq)> {
        use super::entity::Entity;
        use horizon_client::join_seq::{JoinSeq, Joined};
        let mut best: Option<(Slot, u32, JoinSeq)> = None;
        let mut offer = |slot: Slot, id: u32, seq: JoinSeq| {
            if skipped.contains(&id)
                || self
                    .persist
                    .live
                    .binary_search_by_key(&id, |entry| entry.0)
                    .is_ok()
                || self
                    .persist
                    .removals
                    .iter()
                    .chain(self.persist.destroying_vehicles.iter())
                    .any(|target| {
                        matches!(*target, super::commands::Target::Boat(n) | super::commands::Target::Cart(n) if n == id)
                    })
            {
                return;
            }
            if seq > mark
                && through.is_none_or(|through| seq <= through)
                && best.is_none_or(|(_, _, previous)| seq < previous)
            {
                best = Some((slot, id, seq));
            }
        };
        for handle in self.entity_handles() {
            let (id, seq) = super::entity::with_entity!(self, handle, e => (e.id(), e.join_seq()));
            offer(Slot::Walk(handle), id, seq);
        }
        for (i, c) in self.crystals.iter().enumerate() {
            offer(Slot::Apart(Apart::Crystal(i)), c.id, c.join);
        }
        for (i, c) in self.cushions.iter().enumerate() {
            offer(Slot::Apart(Apart::Cushion(i)), c.id, c.join);
        }
        for (i, p) in self.paintings.iter().enumerate() {
            offer(Slot::Apart(Apart::Painting(i)), p.id, p.join);
        }
        for (i, f) in self.item_frames.iter().enumerate() {
            offer(Slot::Apart(Apart::Frame(i)), f.id, f.join);
        }
        for (i, o) in self.others.iter().enumerate() {
            if is_joinable_other(&o.kind) {
                offer(Slot::Apart(Apart::Other(i)), o.id, o.join);
            }
        }
        for (index, d) in self.dragon.iter().enumerate() {
            offer(Slot::Apart(Apart::Dragon(index)), d.id, d.join);
        }
        // A toss still being asked (`item_toss`) ends the flush: it and what joined after wait.
        best.filter(|&(_, id, _)| !self.native_lifecycle.held_joins.contains(&id))
    }

    fn remember_join(&mut self, id: u32, kind: String) {
        if let Err(index) = self.persist.live.binary_search_by_key(&id, |entry| entry.0) {
            self.persist.live.insert(index, (id, kind, true));
        }
    }
    /// The type id and position a mod is told of.
    fn slot_kind_and_position(&self, slot: Slot) -> (std::borrow::Cow<'static, str>, Vec3) {
        use super::entity::Entity;
        let block = |p: [i32; 3]| {
            Vec3::new(
                f64::from(p[0]) + 0.5,
                f64::from(p[1]) + 0.5,
                f64::from(p[2]) + 0.5,
            )
        };
        match slot {
            Slot::Walk(h) => {
                super::entity::with_entity!(self, h, e => (e.native_type(), e.position()))
            }
            Slot::Apart(Apart::Crystal(i)) => {
                ("minecraft:end_crystal".into(), self.crystals[i].position)
            }
            Slot::Apart(Apart::Cushion(i)) => {
                ("minecraft:cushion".into(), self.cushions[i].position)
            }
            Slot::Apart(Apart::Painting(i)) => {
                ("minecraft:painting".into(), block(self.paintings[i].pos))
            }
            Slot::Apart(Apart::Frame(i)) => {
                let f = &self.item_frames[i];
                let kind = if f.glow {
                    "minecraft:glow_item_frame"
                } else {
                    "minecraft:item_frame"
                };
                (kind.into(), block(f.pos))
            }
            Slot::Apart(Apart::Other(i)) => {
                let o = &self.others[i];
                (o.kind.clone().into(), o.position)
            }
            Slot::Apart(Apart::Dragon(index)) => (
                "minecraft:ender_dragon".into(),
                self.dragon
                    .iter()
                    .nth(index)
                    .map_or(Vec3::ZERO, |d| d.position),
            ),
        }
    }
    /// Takes the entity out of the level, before it ever ticked.
    fn discard_slot(&mut self, slot: Slot) {
        match slot {
            Slot::Walk(h) => self.discard_entity(h),
            Slot::Apart(Apart::Crystal(i)) => drop(self.crystals.remove(i)),
            Slot::Apart(Apart::Cushion(i)) => drop(self.cushions.remove(i)),
            Slot::Apart(Apart::Painting(i)) => drop(self.paintings.remove(i)),
            Slot::Apart(Apart::Frame(i)) => drop(self.item_frames.remove(i)),
            Slot::Apart(Apart::Other(i)) => drop(self.others.remove(i)),
            Slot::Apart(Apart::Dragon(index)) => {
                if let Some(id) = self.dragon.iter().nth(index).map(|d| d.id) {
                    self.remove_resident_dragon(id);
                }
            }
        }
    }
    /// Entities that were moved, not added (a portal's arrival keeps being
    /// silent): everything now in the level counts as announced, and will
    /// be told when it leaves.
    pub(super) fn native_joins_skip(&mut self) {
        let observed = horizon_client::join_seq::JoinSeq::latest();
        if self.remote.is_none() && !mod_api::__private::mods().is_empty() {
            self.assign_pending_join_ids();
            while let Some((slot, id, seq)) =
                self.next_unannounced(self.persist.joined_seq, &[], None)
            {
                self.persist.joined_seq = seq;
                let kind = self.slot_kind_and_position(slot).0.into_owned();
                self.remember_join(id, kind);
            }
        }
        self.persist.joined_seq = self.persist.joined_seq.max(observed);
    }
    /// An entity taken out of the level without leaving it (an item through
    /// an End gateway): forgotten, not told of.
    pub(super) fn native_leave_skip(&mut self, id: u32) {
        self.entity_section_forget(id);
        if let Ok(i) = self.persist.live.binary_search_by_key(&id, |l| l.0) {
            self.persist.live.remove(i);
        }
        self.persist.leave_reasons.remove(&id);
        self.persist.leave_items.remove(&id);
    }
    /// Remembers that announced entity `id` leaves for `reason`, and an item
    /// entity's stack when `stack` is given (or, without it, the stack the
    /// level still holds for it), for its leave. Nothing is remembered for an
    /// entity no join announced, or after its leave was told; a reason or
    /// stack already remembered stays.
    pub(in crate::game) fn note_leave(
        &mut self,
        id: u32,
        reason: mod_api::LeaveReason,
        stack: Option<&horizon_client::items::ItemStack>,
    ) {
        if self
            .persist
            .live
            .binary_search_by_key(&id, |l| l.0)
            .is_err()
        {
            return;
        }
        self.persist.leave_reasons.entry(id).or_insert(reason);
        let stack = stack.cloned().or_else(|| {
            self.dropped
                .iter()
                .find(|e| e.id == id)
                .map(|e| e.stack.clone())
        });
        if let Some(stack) = stack.filter(|stack| !stack.is_empty()) {
            self.persist.leave_items.entry(id).or_insert(stack);
        }
    }
    /// Entity `id` has left the level for `reason`: told once, if mods were
    /// told it joined. An item entity's stack is remembered now, while its
    /// list may still hold it, for the leave.
    pub(super) fn native_entity_left(&mut self, id: u32, reason: mod_api::LeaveReason) {
        self.note_leave(id, reason, None);
        if self.remote.is_some()
            || self.hold_announcement(super::transactions::Announcement::Left(id))
        {
            return;
        }
        self.entity_left_now(id);
    }
    /// [`Self::native_entity_left`] told now, though a transaction or a commit holds the rest:
    /// the root commit's own telling.
    pub(in crate::game) fn entity_left_now(&mut self, id: u32) {
        self.entity_section_forget(id);
        if let Ok(i) = self.persist.live.binary_search_by_key(&id, |l| l.0) {
            let (id, kind, _) = self.persist.live.remove(i);
            let dimension = self.dim.id();
            let reason = self
                .persist
                .leave_reasons
                .remove(&id)
                .unwrap_or(mod_api::LeaveReason::Discarded);
            let item = self.persist.leave_items.remove(&id);
            self.native_entity_leave_level(dimension, id, &kind, reason, item.as_ref());
        }
    }
    /// Tells `native_entity_leave_level` for every announced entity that is
    /// no longer in any list (died, despawned, picked up, burnt, blown up, gone
    /// through a portal, unloaded), lowest id first. Marks the entities still
    /// there in the registry and tells the rest: no allocation, and nothing
    /// runs when no mod is loaded or none was announced.
    pub(super) fn native_leaves_flush(&mut self) {
        self.native_removals_flush();
        if self.persist.live.is_empty()
            || self.remote.is_some()
            || self.hold_announcement(super::transactions::Announcement::Leaves)
        {
            return;
        }
        self.leaves_now();
    }
    /// [`Self::native_leaves_flush`] for the end of a blast: the entities that may have left are the ids the
    /// resident table retired since the last look (the blast removed its own TNT, the items and orbs it destroyed),
    /// so only those are checked, not every entity of the level. The first blast of a game tick takes the full
    /// sweep, so anything that left by a way the table does not see waits at most for it.
    pub(super) fn native_leaves_flush_after_blast(&mut self) {
        self.native_removals_flush();
        if self.persist.live.is_empty()
            || self.remote.is_some()
            || self.hold_announcement(super::transactions::Announcement::Leaves)
        {
            return;
        }
        if self.leaves_from_removals() {
            return;
        }
        self.leaves_now();
    }
    /// The quick check of [`Self::native_leaves_flush_after_blast`]: false when it cannot be trusted (no full sweep
    /// yet this tick, the log was dropped, an id it names is of a kind the check does not know) and nothing was told.
    fn leaves_from_removals(&mut self) -> bool {
        if self.persist.leaves_full_at != Some(self.world.game_time) {
            return false;
        }
        let dimension = self.dim.key();
        let Some(mut ids) = self
            .resident_entities
            .table
            .get_mut()
            .take_removed(dimension)
        else {
            return false;
        };
        ids.sort_unstable();
        ids.dedup();
        let mut gone = Vec::new();
        for id in ids {
            if self
                .persist
                .live
                .binary_search_by_key(&id, |l| l.0)
                .is_err()
            {
                continue;
            }
            let at = self.resident_entities.table.get_mut().peek_location(id);
            match at {
                None => gone.push(id),
                Some(at) if at.owner.dimension != dimension => gone.push(id),
                Some(at) => match self.resident_present_at(at, id) {
                    Some(true) => {}
                    Some(false) => gone.push(id),
                    // A kind the check does not know: look at everything. The ids taken from the log are
                    // still told by that sweep, which finds them gone or here.
                    None => return false,
                },
            }
        }
        for id in gone {
            if let Ok(i) = self.persist.live.binary_search_by_key(&id, |l| l.0) {
                let (id, kind, _) = self.persist.live.remove(i);
                self.entity_section_forget(id);
                let dimension = self.dim.id();
                let reason = self
                    .persist
                    .leave_reasons
                    .remove(&id)
                    .unwrap_or(mod_api::LeaveReason::Discarded);
                let item = self.persist.leave_items.remove(&id);
                self.native_entity_leave_level(dimension, id, &kind, reason, item.as_ref());
            }
        }
        true
    }
    /// Whether entity `id` is in the list its table row names (Some), or None for a kind this does not know.
    fn resident_present_at(
        &self,
        at: horizon_client::join_seq::residency::table::Location,
        id: u32,
    ) -> Option<bool> {
        use horizon_client::join_seq::residency::Kind;
        let join = at.join;
        Some(match at.owner.kind {
            Kind::Crystal => self
                .crystals
                .locate(join)
                .is_some_and(|i| self.crystals[i].id == id),
            Kind::Cushion => self
                .cushions
                .locate(join)
                .is_some_and(|i| self.cushions[i].id == id),
            Kind::Painting => self
                .paintings
                .locate(join)
                .is_some_and(|i| self.paintings[i].id == id),
            Kind::Frame => self
                .item_frames
                .locate(join)
                .is_some_and(|i| self.item_frames[i].id == id),
            Kind::Dragon => self.dragon.get(id).is_some(),
            kind => match kind {
                Kind::Mob
                | Kind::Item
                | Kind::Boat
                | Kind::Cart
                | Kind::Stand
                | Kind::Tnt
                | Kind::Falling
                | Kind::Orb
                | Kind::Projectile
                | Kind::Rocket
                | Kind::Trident
                | Kind::General => self.resident_handle_at(at, id).is_some(),
                _ => return None,
            },
        })
    }
    /// [`Self::native_leaves_flush`] past its guards and told now, though a transaction or a
    /// commit holds the rest: the root commit's own telling.
    pub(in crate::game) fn leaves_now(&mut self) {
        use super::entity::Entity;
        // A full look: what the removal log holds is seen by it, and a blast's quick check may trust the log for
        // the rest of this tick.
        self.persist.leaves_full_at = Some(self.world.game_time);
        let dimension = self.dim.key();
        self.resident_entities
            .table
            .get_mut()
            .clear_removed(dimension);
        for l in &mut self.persist.live {
            l.2 = false;
        }
        let live = &mut self.persist.live;
        let mut seen = |id: u32| {
            if let Ok(i) = live.binary_search_by_key(&id, |l| l.0) {
                live[i].2 = true;
            }
        };
        super::entity::for_each_entity!(super::entity::entity_lists_of!(self), e => {
            seen(e.id());
        });
        self.crystals.iter().for_each(|c| seen(c.id));
        self.cushions.iter().for_each(|c| seen(c.id));
        self.paintings.iter().for_each(|p| seen(p.id));
        self.item_frames.iter().for_each(|f| seen(f.id));
        self.others.iter().for_each(|o| seen(o.id));
        self.dragon.iter().for_each(|d| seen(d.id));
        while let Some(i) = self.persist.live.iter().position(|l| !l.2) {
            let (id, kind, _) = self.persist.live.remove(i);
            self.entity_section_forget(id);
            let dimension = self.dim.id();
            let reason = self
                .persist
                .leave_reasons
                .remove(&id)
                .unwrap_or(mod_api::LeaveReason::Discarded);
            let item = self.persist.leave_items.remove(&id);
            self.native_entity_leave_level(dimension, id, &kind, reason, item.as_ref());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mod_api::ServerHost;

    // NBT loads assign ids; reinstall an unbound payload as a pending owner.
    macro_rules! pending {
        ($list:expr) => {{
            let mut owner = $list.pop().unwrap();
            owner.id = 0;
            $list.push(owner);
        }};
    }

    #[test]
    #[ignore = "daily"]
    fn pending_ids_keep_counter_order_and_assign_zero_only_once() {
        super::super::native_entity_refs::tests::with_game(|game| {
            for (kind, nbt) in [
                ("minecraft:tnt", "{fuse:80s}"),
                (
                    "minecraft:falling_block",
                    "{BlockState:{Name:\"minecraft:sand\"},Time:1}",
                ),
                ("minecraft:arrow", "{}"),
                ("minecraft:trident", "{}"),
                ("minecraft:firework_rocket", "{LifeTime:20}"),
            ] {
                game.summon_with_nbt(kind, [1.0, 70.0, 1.0], nbt).unwrap();
            }
            pending!(game.tnts);
            pending!(game.falling);
            pending!(game.creatures.projectiles);
            pending!(game.tridents);
            pending!(game.rockets);
            let base = game.next_entity;
            let joined = game.persist.joined_seq;
            let announced = game.persist.live.clone();
            game.assign_pending_join_ids();
            let ids = [
                game.tnts[0].id,
                game.falling[0].id,
                game.creatures.projectiles[0].id,
                game.tridents[0].id,
                game.rockets[0].id,
            ];
            assert_eq!(ids, [base + 1, base + 2, base + 3, base + 4, base + 5]);
            let mut identities = super::super::entity::taken_pass_tests::SlotIdentities::default();
            identities.observe(
                &mut game.falling,
                game.native_lifecycle.epoch().unwrap(),
                |f| f.id,
            );
            game.assign_pending_join_ids();
            identities.observe(
                &mut game.falling,
                game.native_lifecycle.epoch().unwrap(),
                |f| f.id,
            );
            assert_eq!(game.next_entity, base + 5);
            assert_eq!(game.persist.joined_seq, joined);
            assert_eq!(game.persist.live, announced);
            assert_eq!(
                [
                    game.tnts[0].id,
                    game.falling[0].id,
                    game.creatures.projectiles[0].id,
                    game.tridents[0].id,
                    game.rockets[0].id
                ],
                ids
            );
        });
    }

    #[test]
    #[ignore = "daily"]
    fn native_roots_keep_the_loaded_id_and_do_not_allocate_twice() {
        use horizon_client::chunk::Chunk;
        for (kind, nbt) in [
            ("minecraft:tnt", "{fuse:80s}"),
            (
                "minecraft:falling_block",
                "{BlockState:{Name:\"minecraft:sand\"},Time:1}",
            ),
            ("minecraft:firework_rocket", "{LifeTime:20}"),
        ] {
            super::super::native_entity_refs::tests::with_game(|game| {
                game.options.dedicated = Some(Vec::new());
                game.world
                    .chunks
                    .insert((0, 0), std::sync::Arc::new(Chunk::empty(0, 0)));
                game.summon_with_nbt(kind, [2.0, 70.0, 1.0], nbt).unwrap();
                match kind {
                    "minecraft:tnt" => pending!(game.tnts),
                    "minecraft:falling_block" => pending!(game.falling),
                    _ => pending!(game.rockets),
                }
                let base = game.next_entity;
                let (Tag::Compound(tag), _) = horizon_core::nbt::parse_snbt(nbt).unwrap() else {
                    unreachable!()
                };
                let id = game
                    .summon(game.dim.id(), kind, [1.0, 70.0, 1.0], tag)
                    .unwrap();
                assert_eq!(id, base + 1);
                assert_eq!(game.next_entity, base + 1);
                assert!(game.entity(id).is_some());
                let waiting = match kind {
                    "minecraft:tnt" => game.tnts[0].id,
                    "minecraft:falling_block" => game.falling[0].id,
                    _ => game.rockets[0].id,
                };
                assert_eq!(waiting, 0);
                if kind == "minecraft:falling_block" {
                    let (Tag::Compound(unknown_state), _) = horizon_core::nbt::parse_snbt(
                        "{BlockState:{Name:\"test:missing\"},Time:1}",
                    )
                    .unwrap() else {
                        unreachable!()
                    };
                    let fallback = game
                        .summon(game.dim.id(), kind, [1.0, 70.0, 1.0], unknown_state)
                        .unwrap();
                    assert_eq!(fallback, base + 2);
                    assert_eq!(game.next_entity, base + 2);
                    assert_eq!(game.falling.len(), 3);
                    assert_eq!(game.falling[0].id, 0);
                    assert_eq!(game.falling[1].id, id);
                    assert_eq!(game.falling[2].id, fallback);
                    assert_eq!(
                        game.falling[2].state,
                        game.pack
                            .assets
                            .registry
                            .default_state("minecraft:sand")
                            .unwrap()
                    );
                }
            });
        }
    }

    #[test]
    #[ignore = "daily"]
    fn portal_ids_follow_only_the_existing_moving_entity_filters() {
        super::super::native_entity_refs::tests::with_game(|game| {
            for _ in 0..3 {
                game.summon_with_nbt("minecraft:trident", [1.0, 70.0, 1.0], "{}")
                    .unwrap();
                game.summon_with_nbt(
                    "minecraft:firework_rocket",
                    [1.0, 70.0, 1.0],
                    "{LifeTime:20}",
                )
                .unwrap();
            }
            for t in &mut game.tridents {
                t.id = 0;
                t.in_ground = true;
                t.previous = t.position;
            }
            game.tridents[0].in_ground = false;
            game.tridents[2].previous.x -= 1.0;
            for r in &mut game.rockets {
                r.id = 0;
                r.attached = false;
                r.attached_to = None;
            }
            game.rockets[1].attached_to = Some(123);
            game.rockets[2].attached = true;
            let base = game.next_entity;
            game.find_ridden_vehicle_portals(&[999]);
            assert_eq!(game.next_entity, base);
            game.find_entity_portals();
            assert_eq!(
                game.tridents.iter().map(|t| t.id).collect::<Vec<_>>(),
                [base + 1, 0, base + 2]
            );
            assert_eq!(
                game.rockets.iter().map(|r| r.id).collect::<Vec<_>>(),
                [base + 3, 0, 0]
            );
            game.find_entity_portals();
            assert_eq!(game.next_entity, base + 3);
        });
    }

    #[test]
    #[ignore = "daily"]
    fn pending_assignment_refuses_a_bound_zero_owner_before_consuming_an_id() {
        use horizon_mod_runtime::attachments::{
            AttachmentType, Attachments, Holder, index::AttachmentIndex,
        };
        use std::sync::{Arc, Mutex};
        static VALUE: AttachmentType<i32> = AttachmentType {
            namespace: "test",
            name: "pending_id",
            default: || 0,
            codec: None,
            copy_on_death: false,
            sync: false,
        };
        for (kind, nbt) in [
            (
                "minecraft:falling_block",
                "{BlockState:{Name:\"minecraft:sand\"},Time:1}",
            ),
            ("minecraft:arrow", "{}"),
        ] {
            super::super::native_entity_refs::tests::with_game(|game| {
                game.summon_with_nbt(kind, [1.0, 70.0, 1.0], nbt).unwrap();
                let mut values = Attachments::default();
                VALUE.set(&mut values, Holder::Entity(0), 7).unwrap();
                let index = Arc::new(Mutex::new(AttachmentIndex::default()));
                let holder = mod_api::EntityRef::new(game.native_lifecycle.epoch().unwrap(), 0);
                macro_rules! bind_zero {
                    ($list:expr) => {{
                        let mut owner = $list.pop().unwrap();
                        owner.id = 0;
                        owner.attachment_lifetime.bind(&mut values, &index, holder);
                        $list.push(owner);
                    }};
                }
                if kind == "minecraft:arrow" {
                    bind_zero!(game.creatures.projectiles);
                } else {
                    bind_zero!(game.falling);
                }
                let before = game.next_entity;
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    game.assign_pending_join_ids()
                }));
                assert!(result.is_err());
                assert_eq!(game.next_entity, before);
                assert!(game.falling.iter().all(|owner| owner.id == 0));
                assert!(game.creatures.projectiles.iter().all(|owner| owner.id == 0));
            });
        }
    }

    #[test]
    #[ignore = "daily"]
    fn joins_follow_insertion_order_and_canceled_entities_never_leave() {
        use horizon_client::mobs::Mob;
        use horizon_core::geometry::Vec3;
        use mod_api::{self, EntityJoinLevelEvent, EntityLeaveLevelEvent, Flow, Hooks};
        use std::sync::{Arc, Mutex};

        type Joins = Arc<Mutex<Vec<(u32, String, bool)>>>;
        struct Observer {
            joins: Joins,
            leaves: Arc<Mutex<Vec<u32>>>,
        }
        #[mod_api::__subscriptions]
        impl Hooks for Observer {
            fn entity_join_level(
                &self,
                _: &mut dyn ServerHost,
                event: &mut EntityJoinLevelEvent<'_>,
            ) -> Flow {
                self.joins.lock().unwrap().push((
                    event.entity,
                    event.kind.into(),
                    event.loaded_from_disk,
                ));
                if event.kind == "minecraft:sheep" {
                    Flow::Cancel
                } else {
                    Flow::Continue
                }
            }
            fn entity_leave_level(
                &self,
                _: &mut dyn ServerHost,
                event: &mut EntityLeaveLevelEvent<'_>,
            ) {
                self.leaves.lock().unwrap().push(event.entity);
            }
        }
        let joins = Joins::default();
        let leaves = Arc::new(Mutex::new(Vec::new()));
        let mods: mod_api::Mods = vec![mod_api::ModEntry::new(
            "join-order-observer",
            Box::new(Observer {
                joins: joins.clone(),
                leaves: leaves.clone(),
            }),
        )]
        .into();
        mod_platform::testing::with_mods(mods, || {
            super::super::native_entity_refs::tests::with_game(|game| {
                game.native_joins_skip();
                let base = game.next_entity;
                let cow = game.res.mob_types().get("minecraft:cow").unwrap().clone();
                let sheep = game.res.mob_types().get("minecraft:sheep").unwrap().clone();
                let child = Mob::new(base + 1, cow.clone(), Vec3::ZERO, 0.0);
                game.next_entity += 2;
                game.mobs.push(Mob::new(base + 2, cow, Vec3::ZERO, 0.0));
                game.native_joins_flush(false, 0);
                game.mobs.push(child);
                game.native_joins_flush(false, 0);
                game.native_joins_flush(false, 0);
                assert_eq!(
                    *joins.lock().unwrap(),
                    vec![
                        (base + 2, "minecraft:cow".into(), false),
                        (base + 1, "minecraft:cow".into(), false)
                    ]
                );
                game.next_entity += 1;
                game.mobs.push(Mob::new(base + 3, sheep, Vec3::ZERO, 0.0));
                assert!(!game.native_joins_flush(true, base + 3));
                assert!(!game.mobs.iter().any(|mob| mob.id == base + 3));
                game.native_entity_left(base + 3, mod_api::LeaveReason::Discarded);
                assert!(leaves.lock().unwrap().is_empty());
                assert_eq!(
                    joins.lock().unwrap().last(),
                    Some(&(base + 3, "minecraft:sheep".into(), true))
                );

                game.crystals.push(super::super::dragon::Crystal {
                    fall: Default::default(),
                    attachment_lifetime: Default::default(),
                    join: Default::default(),
                    id: base + 4,
                    position: Vec3::ZERO,
                    show_bottom: true,
                    time: 0,
                    beam: None,
                    invulnerable: false,
                    fire_ticks: 0,
                    motion: Vec3::ZERO,
                    rotation: [0.0; 2],
                });
                game.cushions.push(horizon_client::entities::Cushion {
                    attachment_lifetime: Default::default(),
                    join: Default::default(),
                    id: base + 5,
                    position: Vec3::ZERO,
                    pos: [0; 3],
                    yaw: 0.0,
                    color: 0,
                    check_interval: 0,
                    custom_name: None,
                    size_answer: None,
                });
                game.paintings.push(horizon_client::entities::Painting {
                    attachment_lifetime: Default::default(),
                    join: Default::default(),
                    id: base + 6,
                    pos: [0; 3],
                    facing: 0,
                    variant: "minecraft:kebab".into(),
                    width: 1,
                    height: 1,
                    check_interval: 0,
                    size_answer: None,
                });
                game.item_frames.push(horizon_client::entities::ItemFrame {
                    attachment_lifetime: Default::default(),
                    join: Default::default(),
                    id: base + 7,
                    pos: [0; 3],
                    facing: 0,
                    glow: false,
                    item: None,
                    rotation: 0,
                    drop_chance: 1.0,
                    fixed: false,
                    invisible: false,
                    custom_name: None,
                    random: horizon_core::random::EntityRandom::own(
                        horizon_core::random::LegacyRandom::new(0),
                    ),
                    check_interval: 0,
                    size_answer: None,
                });
                let mut dragon = super::super::dragon::Dragon::new(Vec3::ZERO, 0.0, 0);
                dragon.id = base + 8;
                dragon.join = horizon_client::join_seq::JoinSeq::next();
                game.dragon.replace(dragon);
                // The dragon's eight parts hold the ids after its own.
                game.next_entity = base + 16;
                game.native_joins_flush(true, 0);
                game.native_joins_flush(true, 0);
                let seen = joins.lock().unwrap();
                assert_eq!(
                    &seen[3..],
                    &[
                        (base + 4, "minecraft:end_crystal".into(), true),
                        (base + 5, "minecraft:cushion".into(), true),
                        (base + 6, "minecraft:painting".into(), true),
                        (base + 7, "minecraft:item_frame".into(), true),
                        (base + 8, "minecraft:ender_dragon".into(), true)
                    ]
                );
                drop(seen);
                let (tnt, _) = super::super::tnt::PrimedTnt::new_with_uuid(0, Vec3::ZERO);
                game.tnts.push(tnt);
                game.native_joins_flush(false, 0);
                game.native_joins_flush(false, 0);
                assert_eq!(game.tnts.last().unwrap().id, base + 17);
                assert_eq!(
                    joins.lock().unwrap().last(),
                    Some(&(base + 17, "minecraft:tnt".into(), false))
                );
                assert_eq!(joins.lock().unwrap().len(), 9);
            });
        });
        assert_displays_markers_and_interactions_join_and_cancel();
    }

    #[test]
    fn a_passenger_without_a_position_stands_where_the_stack_is_summoned() {
        let mut rider = Compound::new();
        rider.insert("id".into(), Tag::String("minecraft:pig".into()));
        let mut root = Compound::new();
        root.insert("id".into(), Tag::String("minecraft:pig".into()));
        root.insert("Passengers".into(), Tag::List(vec![Tag::Compound(rider)]));
        let mut tag = Tag::Compound(root);
        place_summoned(&mut tag, [1.5, 70.0, -2.5]);
        let pos = Tag::List(
            [1.5, 70.0, -2.5]
                .map(|v: f64| Tag::Double(v.to_bits()))
                .to_vec(),
        );
        let Tag::Compound(root) = &tag else { panic!() };
        assert_eq!(root.get(&"Pos".into()), Some(&pos));
        let Some(Tag::List(riders)) = root.get(&"Passengers".into()) else {
            panic!("no passengers");
        };
        let Tag::Compound(rider) = &riders[0] else {
            panic!()
        };
        assert_eq!(rider.get(&"Pos".into()), Some(&pos));
    }

    #[test]
    fn an_orb_root_has_an_id_only_while_it_is_in_the_level() {
        // Spawned: the orb holds the first id.
        assert_eq!(root_id(None, 36, |id| id == 36), Some(36));
        // A mod kept it out: id 36 was handed out, but no entity holds it.
        assert_eq!(root_id(None, 36, |_| false), None);
        // A command target answers for itself.
        assert_eq!(root_id(Some(Target::Mob(40)), 36, |_| false), Some(40));
        assert_eq!(root_id(Some(Target::Player), 36, |_| true), None);
    }

    #[test]
    fn summon_positions_are_summons() {
        assert!(position_ok([0.5, 64.0, 0.5]));
        assert!(!position_ok([3.0e7, 64.0, 0.5]));
        assert!(!position_ok([0.5, f64::NAN, 0.5]));
    }

    fn assert_displays_markers_and_interactions_join_and_cancel() {
        use horizon_client::chunk::Chunk;
        use mod_api::{EntityJoinLevelEvent, EntityLeaveLevelEvent, Flow, Hooks, Host};
        use std::sync::{Arc, Mutex};

        #[derive(Clone, Default)]
        struct Observer {
            joins: Arc<Mutex<Vec<(u32, String, [f64; 3], bool, bool)>>>,
            leaves: Arc<Mutex<Vec<(u32, String)>>>,
            cancel_kind: Arc<Mutex<Option<String>>>,
        }
        #[mod_api::__subscriptions]
        impl Hooks for Observer {
            fn entity_join_level(
                &self,
                host: &mut dyn ServerHost,
                event: &mut EntityJoinLevelEvent<'_>,
            ) -> Flow {
                let added_during = {
                    let host: &dyn Host = host;
                    host.entity(event.entity)
                        .is_some_and(|entity| entity.added_to_level(host))
                };
                self.joins.lock().unwrap().push((
                    event.entity,
                    event.kind.into(),
                    event.pos,
                    event.loaded_from_disk,
                    added_during,
                ));
                if self.cancel_kind.lock().unwrap().as_deref() == Some(event.kind) {
                    Flow::Cancel
                } else {
                    Flow::Continue
                }
            }
            fn entity_leave_level(
                &self,
                _: &mut dyn ServerHost,
                event: &mut EntityLeaveLevelEvent<'_>,
            ) {
                self.leaves
                    .lock()
                    .unwrap()
                    .push((event.entity, event.kind.into()));
            }
        }

        let kinds = [
            "minecraft:block_display",
            "minecraft:item_display",
            "minecraft:text_display",
            "minecraft:marker",
            "minecraft:interaction",
        ];
        let observer = Observer::default();
        let mods: mod_api::Mods = vec![mod_api::ModEntry::new(
            "utility-entity-join-observer",
            Box::new(observer.clone()),
        )]
        .into();

        mod_platform::testing::with_mods(mods, || {
            super::super::native_entity_refs::tests::with_game(|game| {
                game.options.dedicated = Some(Vec::new());
                game.world
                    .chunks
                    .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
                game.native_joins_skip();

                // Fresh spawns fire `entity_join_level` with `loaded_from_disk = false`.
                let mut fresh_ids = Vec::new();
                for (index, kind) in kinds.iter().enumerate() {
                    let pos = [1.5 + index as f64, 65.0, 2.5];
                    let id = game
                        .summon("minecraft:overworld", kind, pos, Compound::new())
                        .expect("fresh display/marker/interaction should spawn");
                    fresh_ids.push((id, *kind, pos));
                    let entity = game.entity(id).expect("spawned entity handle");
                    assert!(entity.added_to_level(game));
                }
                let expected_fresh: Vec<_> = fresh_ids
                    .iter()
                    .map(|&(id, kind, pos)| (id, kind.to_owned(), pos, false, false))
                    .collect();
                assert_eq!(*observer.joins.lock().unwrap(), expected_fresh);

                // Discarding a joined utility entity fires `entity_leave_level` once.
                let first_id = fresh_ids[0].0;
                let first_handle = game.entity(first_id).unwrap();
                assert!(first_handle.discard(game));
                assert!(!first_handle.added_to_level(game));
                game.native_leaves_flush();
                assert_eq!(
                    *observer.leaves.lock().unwrap(),
                    vec![(first_id, kinds[0].to_owned())]
                );

                // Canceling a fresh spawn rejects the entity and never fires leave.
                observer.joins.lock().unwrap().clear();
                observer.leaves.lock().unwrap().clear();
                *observer.cancel_kind.lock().unwrap() = Some("minecraft:text_display".into());
                let pos = [3.5, 66.0, 4.5];
                assert!(
                    game.summon(
                        "minecraft:overworld",
                        "minecraft:text_display",
                        pos,
                        Compound::new()
                    )
                    .is_none()
                );
                assert!(
                    game.summon_with_nbt("minecraft:text_display", pos, "{}")
                        .is_err()
                );
                let canceled_fresh_ids: Vec<u32> = observer
                    .joins
                    .lock()
                    .unwrap()
                    .iter()
                    .map(|entry| entry.0)
                    .collect();
                assert_eq!(canceled_fresh_ids.len(), 2);
                for id in canceled_fresh_ids {
                    assert!(!game.others.iter().any(|o| o.id == id));
                    assert!(!game.persist.raw.contains_key(&id));
                }
                game.native_leaves_flush();
                assert!(observer.leaves.lock().unwrap().is_empty());

                // Disk restore fires `entity_join_level` with `loaded_from_disk = true`
                // and honors cancellation (here `minecraft:marker` is canceled).
                observer.joins.lock().unwrap().clear();
                *observer.cancel_kind.lock().unwrap() = Some("minecraft:marker".into());
                let disk_tags: Vec<Tag> = kinds
                    .iter()
                    .enumerate()
                    .map(|(index, kind)| {
                        let mut compound = Compound::new();
                        compound.insert("id".into(), Tag::String((*kind).into()));
                        compound.insert(
                            "Pos".into(),
                            Tag::List(
                                [4.5 + index as f64, 70.0, 5.5]
                                    .map(|v: f64| Tag::Double(v.to_bits()))
                                    .to_vec(),
                            ),
                        );
                        Tag::Compound(compound)
                    })
                    .collect();
                game.world.queue_entity_nbt((0, 0), disk_tags);
                game.spawn_loaded_entities();

                let disk_joins = observer.joins.lock().unwrap().clone();
                assert_eq!(disk_joins.len(), kinds.len());
                for (index, (id, kind, pos, loaded_from_disk, added_during)) in
                    disk_joins.into_iter().enumerate()
                {
                    assert_eq!(kind, kinds[index]);
                    assert_eq!(pos, [4.5 + index as f64, 70.0, 5.5]);
                    assert!(loaded_from_disk);
                    assert!(!added_during);
                    if kind == "minecraft:marker" {
                        assert!(!game.others.iter().any(|o| o.id == id));
                        assert!(!game.persist.raw.contains_key(&id));
                    } else {
                        assert!(game.others.iter().any(|o| o.id == id));
                        let handle = game.entity(id).unwrap();
                        assert!(handle.added_to_level(game));
                    }
                }
                game.native_leaves_flush();
                assert!(observer.leaves.lock().unwrap().is_empty());
            });
        });
    }
}

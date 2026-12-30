//! Ordered guests with indexes for connection and exact player identity.
use super::guest::Guest;
use crate::fast_hash::FxHashMap;
use std::ops::Deref;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

// The rows by where their boxes stand (`GuestList::each_meeting`).
#[path = "guest_boxes.rs"]
mod boxes;

/// Layout stamps are unique across lists, so a reader never takes one list's stamp for another's.
static LAYOUTS: AtomicU64 = AtomicU64::new(1);

/// What a reader that keeps a copy of the simulation rows needs to know, without scanning them:
/// when the set or order of the rows changed, and which rows were written since it last looked.
#[derive(Default)]
struct Written {
    rows: Vec<usize>,
    seen: Vec<bool>,
    scratch: Vec<usize>,
}
impl Written {
    fn mark(&mut self, row: usize) {
        if self.seen.len() <= row {
            self.seen.resize(row + 1, false);
        }
        if !std::mem::replace(&mut self.seen[row], true) {
            self.rows.push(row);
        }
    }
    fn reset(&mut self) {
        self.rows.clear();
        self.seen.clear();
    }
}

/// Collection-owned mutation keeps identity and material-body indexes current.
/// Ordinary state writes compare only the indexed fields; membership or key
/// changes rebuild indexes while preserving join order and first-match lookup.
pub struct GuestList {
    rows: Vec<Guest>,
    simulation: Vec<usize>,
    /// Only fakes opted in to at least one simulation query. Never part of `simulation`.
    present_fakes: Vec<usize>,
    /// The rows by connection id: the first row with the connection and how many rows have it
    /// (two rows can share a connection, e.g. fake actors with conn 0). See [`GuestList::find_index_by_conn`].
    connections: FxHashMap<u32, (usize, u32)>,
    /// The rows by entity id: the first row with the id and how many rows have it (two rows can share an id,
    /// e.g. a fake player). See [`GuestList::entity_row`].
    entities: FxHashMap<i32, (usize, u32)>,
    identities: FxHashMap<(u128, u32), usize>,
    /// The rows by player UUID: the first row with the UUID and how many rows have it (two rows can share a
    /// UUID, e.g. during a duplicate login takeover or with fake players). See [`GuestList::find_index_by_uuid`].
    uuids: FxHashMap<u128, (usize, u32)>,
    /// The rows by [`name_key`] (a hash of the name in ASCII lower case), ascending: the rows a name can match in
    /// any ASCII case (`PlayerList.getPlayerByName`) without a visit of every row. A lookup checks each row's name,
    /// so two names with one key cost a comparison, never a wrong answer.
    names: FxHashMap<u64, Vec<usize>>,
    /// The key each row is filed under in `names` (as long as `rows`): an edit that renames a row is noticed by
    /// its name's key no longer being this one.
    name_keys: Vec<u64>,
    residency: Option<(
        crate::join_seq::residency::Journal,
        fn(&str) -> mod_api::DimensionKey,
    )>,
    layout: AtomicU64,
    has_written: AtomicBool,
    written: Mutex<Written>,
    /// The rows by their boxes, built by the first [`GuestList::each_meeting`] and told of every row lent
    /// out for writing since.
    boxes: Mutex<boxes::GuestBoxes>,
}
impl Default for GuestList {
    fn default() -> Self {
        Self {
            rows: Vec::new(),
            simulation: Vec::new(),
            present_fakes: Vec::new(),
            connections: FxHashMap::default(),
            entities: FxHashMap::default(),
            identities: FxHashMap::default(),
            uuids: FxHashMap::default(),
            names: FxHashMap::default(),
            name_keys: Vec::new(),
            residency: None,
            layout: AtomicU64::new(LAYOUTS.fetch_add(1, Ordering::Relaxed)),
            has_written: AtomicBool::new(false),
            written: Mutex::default(),
            boxes: Mutex::default(),
        }
    }
}
impl GuestList {
    fn mark_written(&mut self, index: usize) {
        // The row's box may change.
        self.note_box(index);
        self.written
            .get_mut()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .mark(index);
        self.has_written.store(true, Ordering::Release);
    }
    /// Row `index` is lent out for writing: the index of the boxes files it again at its next query.
    #[inline]
    fn note_box(&mut self, index: usize) {
        self.boxes
            .get_mut()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .note(index);
    }
    /// Hands `f` every row (its index and the guest) whose box (`Guest::bounds`) meets `area`
    /// (`Aabb::intersects`), each once and in no set order: the rows a walk over every row testing
    /// `bounds().intersects(area)` finds, read from an index of the rows' boxes that the first query builds and
    /// every write lent out for a row since brings up to date (see `guest_boxes.rs`). Queries from several
    /// threads take turns; a query made from inside another (from `f`) walks the rows.
    pub fn each_meeting(
        &self,
        area: horizon_core::geometry::Aabb,
        mut f: impl FnMut(usize, &Guest),
    ) {
        let indexed = self.rows.len() > boxes::FEW
            && self
                .with_boxes(|index| index.each_meeting(&self.rows, self.layout(), area, &mut f))
                .is_some();
        if !indexed {
            boxes::walk(&self.rows, area, &mut f);
        }
    }
    /// At least as many rows as [`Self::each_meeting`] hands over for `area`, read from the index without a
    /// visit to a row (a quick no for a box no crowd can fill); the number of rows when the index does not
    /// answer.
    pub fn meeting_at_most(&self, area: horizon_core::geometry::Aabb) -> usize {
        if self.rows.len() <= boxes::FEW {
            return self.rows.len();
        }
        self.with_boxes(|index| index.at_most(&self.rows, self.layout(), area))
            .unwrap_or(self.rows.len())
    }
    /// `f` with the index of the boxes; None from inside another query whose index is held (the caller
    /// walks), so a query never waits for a lock its own thread holds.
    fn with_boxes<R>(&self, f: impl FnOnce(&mut boxes::GuestBoxes) -> R) -> Option<R> {
        let held = if boxes::querying() {
            self.boxes.try_lock()
        } else {
            self.boxes.lock().map_err(std::sync::TryLockError::Poisoned)
        };
        let mut index = match held {
            Ok(index) => index,
            Err(std::sync::TryLockError::Poisoned(poisoned)) => {
                // A query panicked in its `f`, or while it filed rows: the index may be half done.
                self.boxes.clear_poison();
                let mut index = poisoned.into_inner();
                index.forget();
                index
            }
            Err(std::sync::TryLockError::WouldBlock) => return None,
        };
        let _querying = boxes::Querying::enter();
        Some(f(&mut index))
    }
    fn reset_written(&mut self) {
        self.layout
            .store(LAYOUTS.fetch_add(1, Ordering::Relaxed), Ordering::Release);
        self.written
            .get_mut()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .reset();
        self.has_written.store(false, Ordering::Release);
    }
    /// A stamp that changes whenever the simulation rows are added, removed, reordered or
    /// switch kind: a copy of them taken at one stamp stays row for row valid until it changes.
    pub fn layout(&self) -> u64 {
        self.layout.load(Ordering::Acquire)
    }
    /// Hands `f` each simulation row (its place among them, and the guest) written through
    /// this list since the last call, once each. The writes that can change a row's position,
    /// pose, mode, dimension or liveness are `update*` and `motion_mut`; the other `*_mut`
    /// borrows reach only fields apart from those, and a change of the rows' set or order
    /// changes `layout` instead.
    pub fn drain_written(&self, mut f: impl FnMut(usize, &Guest)) {
        if !self.has_written.load(Ordering::Acquire) {
            return;
        }
        let mut rows = {
            let mut w = self
                .written
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let w = &mut *w;
            for &row in &w.rows {
                w.seen[row] = false;
            }
            let mut rows = std::mem::take(&mut w.scratch);
            rows.clear();
            std::mem::swap(&mut w.rows, &mut rows);
            self.has_written.store(false, Ordering::Release);
            rows
        };
        for &row in &rows {
            if let Ok(place) = self.simulation.binary_search(&row) {
                f(place, &self.rows[row]);
            }
        }
        rows.clear();
        if rows.capacity() <= 4096 {
            let mut w = self
                .written
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if w.scratch.capacity() < rows.capacity() {
                w.scratch = rows;
            }
        }
    }
    /// Bind actual player records, including non-network fake actors. Readiness
    /// and material simulation participation do not decide identity existence.
    pub fn bind_residency(
        &mut self,
        journal: &crate::join_seq::residency::Journal,
        dimension: fn(&str) -> mod_api::DimensionKey,
    ) {
        self.residency = Some((journal.clone(), dimension));
        for index in 0..self.rows.len() {
            self.bind_guest(index);
        }
    }
    fn bind_guest(&mut self, index: usize) -> bool {
        let Some((journal, dimension)) = &self.residency else {
            return false;
        };
        let guest = &mut self.rows[index];
        if guest.released {
            guest.attachments.retire();
            guest.residency.retire();
            return false;
        }
        let uuid = crate::lan::playerdata::uuid_ints(guest.uuid);
        let source = crate::join_seq::residency::Source::Guest(guest.conn);
        if guest.residency.identity().is_some_and(|identity| {
            identity.id.get() != guest.entity_id as u32
                || identity.source != source
                || identity.details.known_uuid != Some(uuid)
        }) {
            guest.attachments.retire();
        }
        guest.residency.bind(
            journal,
            crate::join_seq::residency::Owner {
                dimension: dimension(&guest.dimension),
                kind: crate::join_seq::residency::Kind::Player,
            },
            guest.entity_id as u32,
            source,
            Some(uuid),
        )
    }
    /// Edit one row without lending a mutable row or slice outside this call.
    /// Indexed-key changes are published before the caller can use the list
    /// again, including when the callback unwinds. Ordinary state writes do
    /// not scan the collection or rebuild its indexes.
    pub fn update<T>(&mut self, index: usize, update: impl FnOnce(&mut Guest) -> T) -> T {
        self.update_named(index, true, update)
    }

    /// [`Self::update`] for an edit that does not write the row's `name` (the closure must not touch it, in place
    /// or by assignment): the edit's end does not look the name up in the name index again (`follow_rename` hashes
    /// the name and reads its buffer and its filed key). Everything else is `update`: the same guards, the same
    /// publication. A debug build checks that the name's key is still the one filed.
    pub fn update_nameless<T>(&mut self, index: usize, update: impl FnOnce(&mut Guest) -> T) -> T {
        self.update_named(index, false, update)
    }

    fn update_named<T>(
        &mut self,
        index: usize,
        rename: bool,
        update: impl FnOnce(&mut Guest) -> T,
    ) -> T {
        self.mark_written(index);
        let before = index_fields(&self.rows[index]);
        let registration = self.rows[index].attachments.registration();
        let dimension = self.residency.as_ref().map(|_| self.rows[index].dimension);
        let released = self.rows[index].released;
        let edit = Edit {
            list: self,
            index,
            before,
            registration,
            dimension,
            released,
            rename,
        };
        update(&mut edit.list.rows[index])
    }

    /// Edit the first guest for a connection using the indexed lookup.
    pub fn update_connection<T>(
        &mut self,
        conn: u32,
        update: impl FnOnce(&mut Guest) -> T,
    ) -> Option<T> {
        let index = self.connection_index(conn)?;
        Some(self.update(index, update))
    }

    /// Edit the first guest matching `uuid` and `keep` using the indexed lookup.
    pub fn update_by_uuid<T>(
        &mut self,
        uuid: u128,
        keep: impl Fn(&Guest) -> bool,
        update: impl FnOnce(&mut Guest) -> T,
    ) -> Option<T> {
        let index = self.find_index_by_uuid(uuid, keep)?;
        Some(self.update(index, update))
    }

    /// Edit rows in join order, through the same bounded mutation scope.
    pub fn update_all(&mut self, mut update: impl FnMut(&mut Guest)) {
        for index in 0..self.rows.len() {
            self.update(index, &mut update);
        }
    }

    /// [`Self::update_all`] for the rows `needs` picks, read without an edit: a pass whose closure
    /// leaves most rows as they are (a scan every tick over thousands of players) edits and notes as
    /// written only the rows it changes. `needs` is asked in join order, each row after the edits
    /// of the rows before it, and must say yes for every row `update` would change.
    pub fn update_where(
        &mut self,
        mut needs: impl FnMut(&Guest) -> bool,
        mut update: impl FnMut(&mut Guest),
    ) {
        for index in 0..self.rows.len() {
            if needs(&self.rows[index]) {
                self.update(index, &mut update);
            }
        }
    }

    /// [`Self::update_where`] for an edit that follows from what `find` read in the row: `find`
    /// works out the change (None: leave the row), `update` applies it, so the work is done once.
    pub fn update_with<C>(
        &mut self,
        mut find: impl FnMut(&Guest) -> Option<C>,
        mut update: impl FnMut(&mut Guest, C),
    ) {
        for index in 0..self.rows.len() {
            if let Some(change) = find(&self.rows[index]) {
                self.update(index, |g| update(g, change));
            }
        }
    }

    /// Borrow only the tracker and its read-only view inputs for a tracking pass.
    /// The predicate cannot mutate indexed keys, and no whole mutable guest escapes.
    ///
    /// `outs`, and `gone` when `recording`, are given one row per `visible` guest here, in the
    /// guests' order: a caller that sized them by another rule would hand one client's packets to
    /// another. After them come the clients that view level `views.0` from another
    /// (arismoko/horizon#3716, `viewed_levels::entities`), each with its view's tracker, chunks and areas and
    /// one of `views.1` (`Hub::view_outs`).
    pub(super) fn tracking_viewers<'a>(
        &'a mut self,
        visible: impl Fn(&Guest) -> bool,
        outs: &'a mut Vec<Vec<super::Body>>,
        (gone, recording): (&'a mut Vec<Vec<[f64; 3]>>, bool),
        take_moved: bool,
        (dimension, views): (&str, &'a mut [Vec<super::Body>]),
    ) -> Vec<super::entity::Viewer<'a>> {
        use super::viewed_levels::entities::tracks_view;
        let viewing = !views.is_empty();
        let count = self.rows.iter().filter(|g| visible(g)).count();
        outs.resize_with(count, Vec::new);
        gone.resize_with(count, Vec::new);
        let mut outputs = outs
            .iter_mut()
            .zip(gone.iter_mut())
            .map(|(out, gone)| (out, recording.then_some(gone)));
        let mut views = views.iter_mut();
        let mut viewers = Vec::with_capacity(self.rows.len());
        for g in self.rows.iter_mut() {
            let (spectator, horizon, negotiated_general) =
                (g.spectator(), g.is_horizon(), g.negotiated_general_entity());
            // The exact head yaw goes to a client in this level that negotiated it; a
            // client viewing the level from another is not sent it.
            let head_sync = visible(g) && g.negotiated_head_rotation_sync();
            let (chunks, sources, tracker, out, gone, moved) = if visible(g) {
                let (out, gone) = outputs.next().expect("one output per visible guest");
                let moved = take_moved && std::mem::take(&mut g.moved);
                (&g.sent_chunks, None, &mut g.tracker, out, gone, moved)
            } else if viewing && tracks_view(g, dimension) {
                let (Some(out), Some(view)) = (views.next(), g.viewed.views.get_mut(dimension))
                else {
                    continue;
                };
                // Its own entity is not in the level: every pair is checked each tick.
                (
                    &view.sent,
                    Some(&view.sources[..]),
                    &mut view.tracker,
                    out,
                    None,
                    true,
                )
            } else {
                continue;
            };
            let general_entity = sources.is_none() && negotiated_general;
            viewers.push(super::entity::Viewer {
                entity_id: g.entity_id,
                spectator,
                permission: g.permission,
                horizon,
                head_sync,
                general_entity,
                moved,
                position: g.position,
                view_distance: g.view_distance,
                chunks,
                sources,
                tracker,
                out,
                gone,
            });
        }
        viewers
    }

    /// Borrow only queued packets, without exposing the guest's indexed fields.
    pub fn inbox_mut(
        &mut self,
        index: usize,
    ) -> Option<&mut std::collections::VecDeque<super::guest::InboxItem>> {
        Some(&mut self.rows.get_mut(index)?.inbox)
    }

    /// Borrow saved data without exposing indexed identity fields.
    pub fn saved_data_mut(&mut self, conn: u32) -> Option<&mut Option<horizon_core::nbt::Tag>> {
        let index = self.connection_index(conn)?;
        Some(&mut self.rows[index].saved)
    }

    /// Borrow a player's canonical attachments without exposing identity fields.
    pub fn attachments_mut(
        &mut self,
        conn: u32,
    ) -> Option<&mut horizon_mod_runtime::attachments::ResidentAttachments> {
        let index = self.connection_index(conn)?;
        Some(&mut self.rows[index].attachments)
    }

    /// Borrow only the stored menu items at this collection index.
    pub fn ender_items_mut(
        &mut self,
        index: usize,
    ) -> Option<&mut [Option<crate::items::ItemStack>]> {
        Some(&mut self.rows.get_mut(index)?.ender_items)
    }

    /// Borrow only the player's warden spawn tracker at this collection index.
    pub fn warden_mut(&mut self, index: usize) -> Option<&mut crate::sculk::WardenSpawnTracker> {
        Some(&mut self.rows.get_mut(index)?.warden)
    }

    /// Borrow only the stored menu items at this collection index.
    pub fn craft_grid_mut(
        &mut self,
        index: usize,
    ) -> Option<&mut [Option<crate::items::ItemStack>]> {
        Some(&mut self.rows.get_mut(index)?.craft_grid)
    }

    /// Borrow only the stored menu items at this collection index.
    pub fn native_menu_mut(
        &mut self,
        index: usize,
    ) -> Option<&mut [Option<crate::items::ItemStack>]> {
        Some(&mut self.rows.get_mut(index)?.native_menu)
    }

    /// Borrow a body without exposing the guest's indexed fields or row replacement.
    pub fn motion_mut(&mut self, conn: u32) -> Option<&mut crate::motion::PlayerMotion> {
        let index = self.connection_index(conn)?;
        self.mark_written(index);
        self.rows[index].motion.as_deref_mut()
    }

    /// Borrow only advancement state; indexed identity and kind stay inaccessible.
    pub(super) fn advancement_state(
        &mut self,
        index: usize,
    ) -> Option<super::hub::advancements::AdvancementState<'_>> {
        let guest = self.rows.get_mut(index)?;
        Some(super::hub::advancements::AdvancementState {
            progress: &mut guest.advancements,
            changed: &mut guest.advancements_changed,
            unlocked: &mut guest.recipes_unlocked,
            book: &mut guest.recipe_book,
        })
    }

    /// Reorder rows without exposing a mutable slice.
    pub fn swap(&mut self, a: usize, b: usize) {
        self.rows.swap(a, b);
        self.reindex();
    }

    pub fn connection_index(&self, conn: u32) -> Option<usize> {
        self.connections.get(&conn).map(|&(first, _)| first)
    }
    /// The first row with `conn` and how many rows share it.
    pub fn connection_row_info(&self, conn: u32) -> Option<(usize, u32)> {
        self.connections.get(&conn).copied()
    }
    /// The first row, in row order, whose connection is `conn` and for which `keep` holds: what
    /// `iter().position(|g| g.conn == conn && keep(g))` finds, in O(1) when the connection is unique.
    /// `keep` must have no side effects.
    pub fn find_index_by_conn(&self, conn: u32, keep: impl Fn(&Guest) -> bool) -> Option<usize> {
        let walked = || self.rows.iter().position(|g| g.conn == conn && keep(g));
        let found = match self.connections.get(&conn) {
            None => None,
            Some(&(first, 1)) => Some(first).filter(|&row| keep(&self.rows[row])),
            Some(&(first, _)) => self.rows[first..]
                .iter()
                .position(|g| g.conn == conn && keep(g))
                .map(|offset| first + offset),
        };
        debug_assert_eq!(
            found,
            walked(),
            "the connection index disagrees with a walk for connection {conn}"
        );
        found
    }
    /// [`Self::find_index_by_conn`]'s guest.
    pub fn find_by_conn(&self, conn: u32, keep: impl Fn(&Guest) -> bool) -> Option<&Guest> {
        self.find_index_by_conn(conn, keep)
            .map(|row| &self.rows[row])
    }
    /// The first row, in row order, whose entity id is `id` and for which `keep` holds: what
    /// `iter().position(|g| g.entity_id == id && keep(g))` finds, without a visit to every row (a hit on a
    /// player, a projectile landing, a use of an entity: each walked every row). The id's first row answers when
    /// it is the only row with the id; when several rows share it the walk answers. `keep` must have no effect.
    pub fn entity_row(&self, id: i32, keep: impl Fn(&Guest) -> bool) -> Option<usize> {
        let walked = || self.rows.iter().position(|g| g.entity_id == id && keep(g));
        let found = match self.entities.get(&id) {
            None => None,
            Some(&(first, 1)) => Some(first).filter(|&row| keep(&self.rows[row])),
            Some(_) => return walked(),
        };
        debug_assert_eq!(
            found,
            walked(),
            "the entity index disagrees with a walk for entity {id}"
        );
        found
    }
    /// [`Self::entity_row`]'s guest.
    pub fn find_entity(&self, id: i32, keep: impl Fn(&Guest) -> bool) -> Option<&Guest> {
        self.entity_row(id, keep).map(|row| &self.rows[row])
    }
    pub fn identity_index(&self, uuid: u128, entity: u32) -> Option<usize> {
        self.identities.get(&(uuid, entity)).copied()
    }
    pub fn uuid_index(&self, uuid: u128) -> Option<usize> {
        self.uuids.get(&uuid).map(|&(first, _)| first)
    }
    /// The first row with `uuid` and how many rows share it.
    pub fn uuid_row_info(&self, uuid: u128) -> Option<(usize, u32)> {
        self.uuids.get(&uuid).copied()
    }
    /// The first row, in row order, whose UUID is `uuid` and for which `keep` holds: what
    /// `iter().position(|g| g.uuid == uuid && keep(g))` finds, in O(1) when the UUID is unique.
    /// `keep` must have no side effects.
    pub fn find_index_by_uuid(&self, uuid: u128, keep: impl Fn(&Guest) -> bool) -> Option<usize> {
        let walked = || self.rows.iter().position(|g| g.uuid == uuid && keep(g));
        let found = match self.uuids.get(&uuid) {
            None => None,
            Some(&(first, 1)) => Some(first).filter(|&row| keep(&self.rows[row])),
            Some(&(first, _)) => self.rows[first..]
                .iter()
                .position(|g| g.uuid == uuid && keep(g))
                .map(|offset| first + offset),
        };
        debug_assert_eq!(
            found,
            walked(),
            "the uuid index disagrees with a walk for uuid {uuid}"
        );
        found
    }
    /// [`Self::find_index_by_uuid`]'s guest.
    pub fn find_by_uuid(&self, uuid: u128, keep: impl Fn(&Guest) -> bool) -> Option<&Guest> {
        self.find_index_by_uuid(uuid, keep)
            .map(|row| &self.rows[row])
    }
    /// The rows whose name is `name` in any ASCII case (`str::eq_ignore_ascii_case`), ascending: what a walk of
    /// every row comparing names finds, from the name index.
    pub fn name_indexes(&self, name: &str) -> impl Iterator<Item = usize> {
        self.names
            .get(&name_key(name))
            .map(Vec::as_slice)
            .unwrap_or(&[])
            .iter()
            .copied()
            .filter(move |&row| self.rows[row].name.eq_ignore_ascii_case(name))
    }
    /// Row `index` was edited: when its name's key changed, it moves to its new key in `names`.
    fn follow_rename(&mut self, index: usize) {
        let key = name_key(&self.rows[index].name);
        if key == self.name_keys[index] {
            return;
        }
        let old = std::mem::replace(&mut self.name_keys[index], key);
        if let Some(rows) = self.names.get_mut(&old) {
            rows.retain(|&row| row != index);
            if rows.is_empty() {
                self.names.remove(&old);
            }
        }
        let rows = self.names.entry(key).or_default();
        if let Err(at) = rows.binary_search(&index) {
            rows.insert(at, index);
        }
    }
    /// Material player bodies in join order, without visiting connectionless actors.
    pub fn simulation_iter(&self) -> impl Iterator<Item = &Guest> {
        self.simulation_indexed_iter().map(|(_, guest)| guest)
    }
    /// Live, placed fakes with one or more simulation choices in `dimension`.
    pub fn present_fakes_in(&self, dimension: &str) -> impl Iterator<Item = &Guest> {
        self.present_fakes
            .iter()
            .map(|&index| &self.rows[index])
            .filter(move |g| g.fake_present_in(dimension))
    }
    /// Material players and their collection indexes, without visiting connectionless actors.
    pub fn simulation_indexed_iter(&self) -> impl Iterator<Item = (usize, &Guest)> {
        self.simulation
            .iter()
            .map(|&index| (index, &self.rows[index]))
    }
    pub fn as_slice(&self) -> &[Guest] {
        &self.rows
    }
    pub fn push(&mut self, guest: Guest) {
        let index = self.rows.len();
        self.connections.entry(guest.conn).or_insert((index, 0)).1 += 1;
        self.entities.entry(guest.entity_id).or_insert((index, 0)).1 += 1;
        self.identities
            .entry((guest.uuid, guest.entity_id as u32))
            .or_insert(index);
        self.uuids.entry(guest.uuid).or_insert((index, 0)).1 += 1;
        let key = name_key(&guest.name);
        self.names.entry(key).or_default().push(index);
        self.name_keys.push(key);
        if guest.participates_in_player_simulation() {
            self.simulation.push(index);
        }
        if guest.has_fake_presence() {
            self.present_fakes.push(index);
        }
        self.rows.push(guest);
        self.reset_written();
        if !self.bind_guest(index) {
            self.rows[index].residency.put_back();
        }
    }
    pub fn extend(&mut self, guests: impl IntoIterator<Item = Guest>) {
        for guest in guests {
            self.push(guest);
        }
    }
    /// Move a still-resident record out while saving it; its binding travels with it.
    pub fn take_for_save(&mut self, index: usize) -> Guest {
        let guest = self.rows.remove(index);
        guest.residency.extract();
        self.reindex();
        guest
    }

    pub fn remove(&mut self, index: usize) -> Guest {
        let mut guest = self.take_for_save(index);
        guest.attachments.retire();
        guest.residency.retire();
        guest
    }
    pub fn retain(&mut self, keep: impl FnMut(&Guest) -> bool) {
        // Vec::retain may have removed earlier rows when the predicate unwinds.
        // Publish the surviving order on both the success and unwind paths.
        let repair = Reindex(self);
        repair.0.rows.retain(keep);
    }
    pub fn insert(&mut self, index: usize, guest: Guest) {
        self.rows.insert(index, guest);
        if !self.bind_guest(index) {
            self.rows[index].residency.put_back();
        }
        self.reindex();
    }
    pub fn replace(&mut self, index: usize, guest: Guest) -> Guest {
        let mut old = std::mem::replace(&mut self.rows[index], guest);
        old.residency.retire();
        if !self.bind_guest(index) {
            self.rows[index].residency.put_back();
        }
        self.reindex();
        old.attachments.retire();
        old
    }
    pub fn clear(&mut self) {
        for guest in &mut self.rows {
            guest.attachments.retire();
        }
        self.rows.clear();
        self.simulation.clear();
        self.present_fakes.clear();
        self.connections.clear();
        self.entities.clear();
        self.identities.clear();
        self.uuids.clear();
        self.names.clear();
        self.name_keys.clear();
        self.reset_written();
    }
    pub(super) fn take_rows(&mut self) -> Vec<Guest> {
        let rows = std::mem::take(&mut self.rows);
        self.reindex();
        rows
    }

    pub(super) fn sort_by_connection(&mut self) {
        self.rows.sort_by_key(|guest| guest.conn);
        self.reindex();
    }

    pub fn reverse(&mut self) {
        self.rows.reverse();
        self.reindex();
    }
    fn reindex(&mut self) {
        self.reset_written();
        self.simulation.clear();
        self.present_fakes.clear();
        self.connections.clear();
        self.entities.clear();
        self.identities.clear();
        self.uuids.clear();
        self.names.clear();
        self.name_keys.clear();
        for (index, guest) in self.rows.iter().enumerate() {
            if guest.participates_in_player_simulation() {
                self.simulation.push(index);
            }
            if guest.has_fake_presence() {
                self.present_fakes.push(index);
            }
            self.connections.entry(guest.conn).or_insert((index, 0)).1 += 1;
            self.entities.entry(guest.entity_id).or_insert((index, 0)).1 += 1;
            self.identities
                .entry((guest.uuid, guest.entity_id as u32))
                .or_insert(index);
            self.uuids.entry(guest.uuid).or_insert((index, 0)).1 += 1;
            let key = name_key(&guest.name);
            self.names.entry(key).or_default().push(index);
            self.name_keys.push(key);
        }
    }
}
impl Drop for GuestList {
    fn drop(&mut self) {
        self.clear();
    }
}
impl Deref for GuestList {
    type Target = [Guest];
    fn deref(&self) -> &Self::Target {
        &self.rows
    }
}
impl<'a> IntoIterator for &'a GuestList {
    type Item = &'a Guest;
    type IntoIter = std::slice::Iter<'a, Guest>;
    fn into_iter(self) -> Self::IntoIter {
        self.rows.iter()
    }
}
struct Reindex<'a>(&'a mut GuestList);
impl Drop for Reindex<'_> {
    fn drop(&mut self) {
        self.0.reindex();
    }
}

// The guard stays private: callers cannot forget it to bypass publication.
struct Edit<'a> {
    list: &'a mut GuestList,
    index: usize,
    before: (u32, u128, i32, bool, bool),
    registration: Option<horizon_mod_runtime::attachments::AttachmentRegistration>,
    /// The row's dimension as the edit found it (None: the list has no residency to rebind).
    dimension: Option<horizon_core::LevelName>,
    released: bool,
    /// Whether the edit may have changed the name (false: `update_nameless`, which says it did not).
    rename: bool,
}
/// The key a name is filed under in [`GuestList::names`]: a hash of its bytes in ASCII lower case, so every
/// spelling `str::eq_ignore_ascii_case` takes for it has the same key. It runs at every row edit, so the lower-cased
/// name goes to the hasher whole (eight bytes a step) from a stack buffer; a name too long for it (not a
/// player's) is hashed byte by byte.
fn name_key(name: &str) -> u64 {
    use std::hash::Hasher;
    let mut hash = crate::fast_hash::FxHasher::default();
    let mut lower = [0u8; 32];
    if let Some(buf) = lower.get_mut(..name.len()) {
        buf.copy_from_slice(name.as_bytes());
        buf.make_ascii_lowercase();
        hash.write(buf);
    } else {
        for byte in name.bytes() {
            hash.write_u8(byte.to_ascii_lowercase());
        }
    }
    hash.write_usize(name.len());
    hash.finish()
}
fn index_fields(guest: &Guest) -> (u32, u128, i32, bool, bool) {
    (
        guest.conn,
        guest.uuid,
        guest.entity_id,
        guest.participates_in_player_simulation(),
        guest.has_fake_presence(),
    )
}
impl Drop for Edit<'_> {
    fn drop(&mut self) {
        if let Some(old) = &self.registration
            && !self.list.rows[self.index]
                .attachments
                .registration_ref()
                .is_some_and(|current| old.same_registration(current))
        {
            old.unregister();
        }
        let after = index_fields(&self.list.rows[self.index]);
        let identity_changed =
            (after.0, after.1, after.2) != (self.before.0, self.before.1, self.before.2);
        if (after.0, after.1) != (self.before.0, self.before.1)
            || (self.before.2 != 0 && after.2 != self.before.2)
        {
            if self.registration.as_ref().is_some_and(|old| {
                self.list.rows[self.index]
                    .attachments
                    .registration_ref()
                    .is_some_and(|current| old.same_registration(current))
            }) {
                self.list.rows[self.index].attachments.retire();
            }
            self.list.rows[self.index].residency.renew();
        }
        // The key of a name is worked out from the name alone: the same name has the same key.
        let dimension_changed = match (self.dimension, &self.list.residency) {
            (Some(before), Some((_, key))) => {
                let now = self.list.rows[self.index].dimension;
                before != now && key(&before) != key(&now)
            }
            _ => false,
        };
        if identity_changed
            || dimension_changed
            || self.list.rows[self.index].released != self.released
        {
            self.list.bind_guest(self.index);
        }
        if after != self.before {
            self.list.reindex();
        } else if self.rename {
            self.list.follow_rename(self.index);
        } else {
            debug_assert_eq!(
                name_key(&self.list.rows[self.index].name),
                self.list.name_keys[self.index],
                "update_nameless changed the name"
            );
        }
    }
}

#[cfg(test)]
mod tests;

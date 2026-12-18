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
    pub(super) fn tracking_viewers<'a>(
        &'a mut self,
        visible: impl Fn(&Guest) -> bool,
        outputs: impl IntoIterator<Item = (&'a mut Vec<super::Body>, Option<&'a mut Vec<[f64; 3]>>)>,
        take_moved: bool,
    ) -> Vec<super::entity::Viewer<'a>> {
        self.tracking_viewers_and_views(visible, outputs, take_moved, ("", &mut []))
    }

    /// [`Self::tracking_viewers`], then the clients that view level `views.0` from another
    /// (arismoko/horizon#3716, `viewed_levels::entities`), each with its view's tracker, chunks and areas and
    /// one of `views.1`, in the guests' order.
    pub(super) fn tracking_viewers_and_views<'a>(
        &'a mut self,
        visible: impl Fn(&Guest) -> bool,
        outputs: impl IntoIterator<Item = (&'a mut Vec<super::Body>, Option<&'a mut Vec<[f64; 3]>>)>,
        take_moved: bool,
        (dimension, views): (&str, &'a mut [Vec<super::Body>]),
    ) -> Vec<super::entity::Viewer<'a>> {
        use super::viewed_levels::entities::tracks_view;
        let viewing = !views.is_empty();
        let (mut outputs, mut views) = (outputs.into_iter(), views.iter_mut());
        let mut viewers = Vec::with_capacity(self.rows.len());
        for g in self.rows.iter_mut() {
            let (spectator, horizon, negotiated_general) =
                (g.spectator(), g.is_horizon(), g.negotiated_general_entity());
            // The exact head yaw goes to a client in this level that negotiated it; a
            // client viewing the level from another is not sent it.
            let head_sync = visible(g) && g.negotiated_head_rotation_sync();
            let (chunks, sources, tracker, out, gone, moved) = if visible(g) {
                let Some((out, gone)) = outputs.next() else {
                    continue;
                };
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
    before: (u32, u128, i32, bool),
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
fn index_fields(guest: &Guest) -> (u32, u128, i32, bool) {
    (
        guest.conn,
        guest.uuid,
        guest.entity_id,
        guest.participates_in_player_simulation(),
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
mod tests {
    use super::*;
    fn guest(conn: u32) -> Guest {
        let (tx, _) = std::sync::mpsc::channel();
        Guest::new(
            super::super::Joined {
                conn,
                uuid: u128::from(conn) + 100,
                name: format!("guest{conn}"),
                properties: vec![],
                info: horizon_protocol::packets::configuration::ClientInformation::new(8),
                brand: "horizon".into(),
                sender: super::super::PlayerSender::new(tx, Default::default()),
                latency: Default::default(),
                address: "127.0.0.1:25565".parse().unwrap(),
                expected: false,
            },
            conn as i32 + 10,
            [0.0, 64.0, 0.0],
            8,
        )
    }
    fn check(list: &GuestList) {
        for (index, guest) in list.iter().enumerate() {
            assert_eq!(list.connection_index(guest.conn), Some(index));
            assert_eq!(
                list.identity_index(guest.uuid, guest.entity_id as u32),
                Some(index)
            );
            assert_eq!(list.uuid_index(guest.uuid), Some(index));
        }
    }

    #[test]
    fn uuid_index_and_lock_free_written_tracking_match_linear_scan() {
        let mut list = GuestList::default();
        for conn in 0..500_u32 {
            list.push(guest(conn));
        }
        check(&list);

        // Verify O(1) uuid_index matches linear scan across insert, replace, remove, reverse.
        list.insert(0, guest(900));
        check(&list);
        let _ = list.replace(10, guest(901));
        check(&list);
        let _ = list.remove(250);
        check(&list);
        list.reverse();
        check(&list);

        // Verify lock-free drain_written fast path returns nothing when clean, then yields edited rows.
        let mut seen = Vec::new();
        list.drain_written(|place, g| seen.push((place, g.conn)));
        assert!(seen.is_empty());

        let layout_before = list.layout();
        list.update(0, |g| g.position[0] += 1.0);
        assert_eq!(list.layout(), layout_before);
        list.drain_written(|place, g| seen.push((place, g.conn)));
        assert_eq!(seen.len(), 1);
        seen.clear();
        list.drain_written(|place, g| seen.push((place, g.conn)));
        assert!(seen.is_empty());

        // Benchmark: 20,000 UUID lookups over 500 guests (linear scan vs O(1) uuid_index).
        let queries: Vec<u128> = (0..500_u32).map(|c| u128::from(c) + 100).collect();
        let t0 = std::time::Instant::now();
        let mut acc_lin = 0usize;
        for _ in 0..40 {
            for &u in &queries {
                if let Some(i) = list.iter().position(|g| g.uuid == u) {
                    acc_lin = acc_lin.wrapping_add(i);
                }
            }
        }
        let dt_lin = t0.elapsed();

        let t1 = std::time::Instant::now();
        let mut acc_idx = 0usize;
        for _ in 0..40 {
            for &u in &queries {
                if let Some(i) = list.uuid_index(u) {
                    acc_idx = acc_idx.wrapping_add(i);
                }
            }
        }
        let dt_idx = t1.elapsed();
        assert_eq!(acc_lin, acc_idx);
        eprintln!(
            "BENCH guest_list uuid lookup (20k queries / 500 guests): linear={:.3}ms indexed={:.3}ms speedup={:.2}x",
            dt_lin.as_secs_f64() * 1e3,
            dt_idx.as_secs_f64() * 1e3,
            dt_lin.as_secs_f64() / dt_idx.as_secs_f64().max(1e-9),
        );
    }
    const VALUE: horizon_mod_runtime::attachments::AttachmentType<i32> =
        horizon_mod_runtime::attachments::AttachmentType {
            namespace: "guest_test",
            name: "value",
            default: || 0,
            codec: None,
            copy_on_death: false,
            sync: false,
        };

    #[test]
    fn canonical_attachment_retirement_does_not_wait_for_removed_records_or_clones() {
        use horizon_mod_runtime::attachments::{Holder, index::AttachmentIndex};
        use std::sync::{Arc, Mutex};

        for action in ["remove", "replace", "retain", "clear", "drop", "update"] {
            let index = Arc::new(Mutex::new(AttachmentIndex::default()));
            let key = ("guest_test".into(), "value".into());
            let mut player = guest(1);
            VALUE
                .set(&mut player.attachments, Holder::Level, 7)
                .unwrap();
            player.attachments.bind_index(&index, player.uuid);
            let mut saved = player.attachments.clone();
            let before = index.lock().unwrap().snapshot(&key);
            let mut list = GuestList::default();
            list.push(player);
            drop(saved.clone());
            assert_eq!(index.lock().unwrap().snapshot(&key).len(), 1);
            let mut removed = match action {
                "remove" => Some(list.remove(0)),
                "replace" => Some(list.replace(0, guest(2))),
                "retain" => {
                    list.retain(|_| false);
                    None
                }
                "clear" => {
                    list.clear();
                    None
                }
                "drop" => {
                    drop(std::mem::take(&mut list));
                    None
                }
                "update" => {
                    list.update(0, |g| *g = guest(2));
                    None
                }
                _ => unreachable!(),
            };
            if let Some(player) = &mut removed {
                VALUE
                    .set(&mut player.attachments, Holder::Level, 9)
                    .unwrap();
            }
            assert!(index.lock().unwrap().snapshot(&key).is_empty(), "{action}");
            assert_eq!(before[0].entry.read(&VALUE), Ok(&7));
            assert_eq!(VALUE.get_existing(&mut saved, Holder::Level), Ok(Some(7)));
        }
    }

    #[test]
    fn identity_edits_retire_only_the_retained_old_attachment_registration() {
        use horizon_mod_runtime::attachments::{Holder, index::AttachmentIndex};
        use std::sync::{Arc, Mutex};
        for field in ["connection", "uuid", "entity"] {
            for replace_registration in [false, true] {
                let index = Arc::new(Mutex::new(AttachmentIndex::default()));
                let key = ("guest_test".into(), "value".into());
                let mut player = guest(1);
                VALUE
                    .set(&mut player.attachments, Holder::Level, 7)
                    .unwrap();
                let old = player.attachments.bind_index(&index, player.uuid);
                let mut table =
                    crate::join_seq::residency::table::EntityTable::new(Default::default());
                let mut list = GuestList::default();
                list.bind_residency(&table.producer(), |_| mod_api::DimensionKey::OVERWORLD);
                list.push(player);
                list.update(0, |g| {
                    match field {
                        "connection" => g.conn = 9,
                        "uuid" => g.uuid = 909,
                        _ => g.entity_id = 19,
                    }
                    if replace_registration {
                        g.attachments = Default::default();
                        VALUE.set(&mut g.attachments, Holder::Level, 9).unwrap();
                        g.attachments.bind_index(&index, g.uuid);
                    }
                });
                let entries = index.lock().unwrap().snapshot(&key);
                assert!(
                    !old.unregister(),
                    "old binding already retired: {field}, replacement={replace_registration}"
                );
                if replace_registration {
                    assert_eq!(entries.len(), 1);
                    assert_eq!(entries[0].entry.read(&VALUE), Ok(&9));
                } else {
                    assert!(entries.is_empty(), "{field}");
                }
                assert!(
                    table
                        .server_admitted_identity(list[0].entity_id as u32, |at| resident(
                            &list, at
                        ))
                        .is_some()
                );
            }
        }
    }

    #[test]
    fn displaced_updates_retire_retained_owners() {
        use horizon_mod_runtime::attachments::{Holder, index::AttachmentIndex};
        use std::sync::{Arc, Mutex};

        for action in ["replace", "swap", "capture", "connection", "unwind"] {
            let index = Arc::new(Mutex::new(AttachmentIndex::default()));
            let key = ("guest_test".into(), "value".into());
            let mut player = guest(1);
            VALUE
                .set(&mut player.attachments, Holder::Level, 7)
                .unwrap();
            player.attachments.bind_index(&index, player.uuid);
            let mut list = GuestList::default();
            list.push(player);
            let mut retained = guest(2);
            match action {
                "replace" => retained = list.update(0, |g| std::mem::replace(g, guest(2))),
                "swap" => list.update(0, |g| std::mem::swap(g, &mut retained)),
                "capture" => list.update_all(|g| retained = std::mem::replace(g, guest(2))),
                "connection" => {
                    retained = list
                        .update_connection(1, |g| std::mem::replace(g, guest(2)))
                        .unwrap()
                }
                "unwind" => {
                    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        list.update(0, |g| {
                            std::mem::swap(g, &mut retained);
                            panic!("fixture")
                        })
                    }));
                }
                _ => unreachable!(),
            }
            assert!(index.lock().unwrap().snapshot(&key).is_empty(), "{action}");
            VALUE
                .set(&mut retained.attachments, Holder::Level, 9)
                .unwrap();
            assert!(index.lock().unwrap().snapshot(&key).is_empty(), "{action}");
        }
    }

    #[test]
    fn a_save_take_moves_canonical_binding_and_destruction_retires_it() {
        use horizon_mod_runtime::attachments::{Holder, index::AttachmentIndex};
        use std::sync::{Arc, Mutex};

        let index = Arc::new(Mutex::new(AttachmentIndex::default()));
        let key = ("guest_test".into(), "value".into());
        let mut player = guest(1);
        VALUE
            .set(&mut player.attachments, Holder::Level, 7)
            .unwrap();
        let binding = player.attachments.bind_index(&index, player.uuid);
        let mut list = GuestList::default();
        list.push(player);
        let player = list.take_for_save(0);
        assert_eq!(index.lock().unwrap().snapshot(&key).len(), 1);
        list.insert(0, player);
        assert!(binding.unregister(), "the move did not replace the binding");
        list.attachments_mut(1).unwrap().bind_index(&index, 101);
        let mut borrowed = std::mem::take(&mut **list.attachments_mut(1).unwrap());
        let player = list.take_for_save(0);
        drop(player);
        VALUE.set(&mut borrowed, Holder::Level, 9).unwrap();
        assert!(index.lock().unwrap().snapshot(&key).is_empty());
    }

    #[test]
    fn connectionless_actors_do_not_expand_the_material_body_index() {
        let mut list = GuestList::default();
        list.push(guest(1));
        for conn in 2..=257 {
            let mut fake = guest(conn);
            fake.kind = crate::lan::guest::GuestKind::Fake;
            list.push(fake);
        }
        assert_eq!(
            list.simulation_iter().map(|g| g.conn).collect::<Vec<_>>(),
            [1]
        );
        assert_eq!(
            list.simulation_indexed_iter()
                .map(|(i, g)| (i, g.conn))
                .collect::<Vec<_>>(),
            [(0, 1)]
        );
        list.reverse();
        assert_eq!(
            list.simulation_iter().map(|g| g.conn).collect::<Vec<_>>(),
            [1]
        );
        assert_eq!(
            list.simulation_indexed_iter()
                .map(|(i, g)| (i, g.conn))
                .collect::<Vec<_>>(),
            [(256, 1)]
        );
        list.remove(256);
        assert_eq!(list.simulation_iter().count(), 0);
        check(&list);
    }

    #[test]
    fn a_panicking_retain_preserves_surviving_lookup_indexes() {
        let mut list = GuestList::default();
        list.extend([guest(1), guest(2), guest(3)]);
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            list.retain(|row| match row.conn {
                1 => false,
                2 => panic!("retain predicate failed"),
                _ => true,
            });
        }));
        assert!(result.is_err());
        assert_eq!(list.iter().map(|g| g.conn).collect::<Vec<_>>(), [2, 3]);
        assert_eq!(list.connection_index(1), None);
        assert_eq!(list.identity_index(101, 11), None);
        check(&list);
        assert_eq!(
            list.simulation_indexed_iter()
                .map(|(i, g)| (i, g.conn))
                .collect::<Vec<_>>(),
            [(0, 2), (1, 3)]
        );
    }

    #[test]
    fn membership_changes_keep_both_indexes_and_iteration_order() {
        let mut list = GuestList::default();
        list.extend([guest(1), guest(2), guest(3)]);
        check(&list);
        let removed = list.remove(1);
        check(&list);
        assert_eq!(list.connection_index(2), None);
        assert_eq!(list.identity_index(102, 12), None);
        assert_eq!(list.iter().map(|g| g.conn).collect::<Vec<_>>(), [1, 3]);
        list.insert(1, removed);
        check(&list);
        list.replace(0, guest(4));
        check(&list);
        assert_eq!(list.connection_index(1), None);
        list.reverse();
        check(&list);
        list.update(0, |guest| {
            guest.placed = true;
            guest.position[0] = 42.0;
        });
        check(&list);
        list.retain(|g| g.conn != 2);
        check(&list);
        assert_eq!(list.connection_index(2), None);
        assert_eq!(list.identity_index(102, 12), None);
        list.clear();
        assert!(list.is_empty());
        assert_eq!(list.connection_index(3), None);
        assert_eq!(list.identity_index(103, 13), None);
    }

    fn resident(
        list: &GuestList,
        at: crate::join_seq::residency::table::Location,
    ) -> Option<crate::join_seq::residency::table::SourceEntity<u32>> {
        use crate::join_seq::residency::{Source, table::SourceEntity};
        let Source::Guest(conn) = at.source else {
            return None;
        };
        let guest = &list[list.connection_index(conn)?];
        (guest.residency.location() == Some(at)).then_some(SourceEntity {
            id: guest.entity_id as u32,
            value: conn,
        })
    }

    #[test]
    fn actual_guest_loans_keep_cold_profile_identity_and_retire_before_id_reuse() {
        use crate::join_seq::residency::{
            Journal,
            table::{EntityLookup, EntityTable},
        };
        let mut list = GuestList::default();
        let mut table = EntityTable::new(Journal::default());
        list.bind_residency(&table.producer(), |_| mod_api::DimensionKey::OVERWORLD);
        list.extend([guest(1), guest(2)]);
        list.update(1, |g| g.kind = crate::lan::guest::GuestKind::Fake);
        assert!(!list[0].placed);
        let (original, state, details) = table
            .server_admitted_identity(11, |at| resident(&list, at))
            .unwrap();
        assert!(matches!(state, EntityLookup::Found { value: 1, .. }));
        assert_eq!(details.known_uuid, Some([0, 0, 0, 101]));
        let held = list.take_for_save(0);
        let (at, state, details) = table
            .server_admitted_identity(11, |at| resident(&list, at))
            .unwrap();
        assert_eq!(at, original);
        assert_eq!(state, EntityLookup::Taken);
        assert_eq!(details.known_uuid, Some([0, 0, 0, 101]));
        assert!(matches!(
            table.server_entity_lookup(12, |at| resident(&list, at)),
            EntityLookup::Found { value: 2, .. }
        ));
        list.insert(1, held);
        assert!(
            matches!(table.server_entity_lookup(11, |at| resident(&list, at)), EntityLookup::Found { location, value: 1 } if location == original)
        );
        drop(list.take_for_save(1));
        assert_eq!(
            table.server_entity_lookup::<()>(11, |_| panic!("retired guest must not resolve")),
            EntityLookup::Missing
        );
        list.update(0, |g| {
            g.entity_id = 11;
            g.uuid = 909;
        });
        let (replacement, state, details) = table
            .server_admitted_identity(11, |at| resident(&list, at))
            .unwrap();
        assert_ne!(replacement.join, original.join);
        assert!(matches!(state, EntityLookup::Found { value: 2, .. }));
        assert_eq!(details.known_uuid, Some([0, 0, 0, 909]));
        assert_eq!(
            table.server_entity_lookup::<()>(12, |_| panic!("old key must retire")),
            EntityLookup::Missing
        );
        list.clear();
        assert_eq!(
            table.server_entity_lookup::<()>(11, |_| panic!("cleared guest must not resolve")),
            EntityLookup::Missing
        );
        assert!(table.end_tick().is_ok());
    }

    #[test]
    fn pending_guest_admits_once_and_a_real_saved_record_rebinds_after_epoch_reset() {
        use crate::join_seq::residency::{
            Journal,
            table::{EntityLookup, EntityTable},
        };
        let mut list = GuestList::default();
        let mut pending = guest(1);
        pending.entity_id = 0;
        let join = pending.residency.join();
        let mut table = EntityTable::new(Journal::default());
        list.bind_residency(&table.producer(), |_| mod_api::DimensionKey::OVERWORLD);
        list.push(pending);
        assert_eq!(
            table.server_entity_lookup::<()>(0, |_| panic!("pending id is not admitted")),
            EntityLookup::Missing
        );
        list.update(0, |g| g.entity_id = 31);
        let (at, state, details) = table
            .server_admitted_identity(31, |at| resident(&list, at))
            .unwrap();
        assert_eq!(at.join, join);
        assert!(matches!(state, EntityLookup::Found { value: 1, .. }));
        assert_eq!(details.known_uuid, Some([0, 0, 0, 101]));
        let saved = list.take_for_save(0);
        table.reset();
        list.bind_residency(&table.producer(), |_| mod_api::DimensionKey::OVERWORLD);
        list.push(saved);
        let (at, state, details) = table
            .server_admitted_identity(31, |at| resident(&list, at))
            .unwrap();
        assert_eq!(at.join, join);
        assert!(matches!(state, EntityLookup::Found { value: 1, .. }));
        assert_eq!(details.known_uuid, Some([0, 0, 0, 101]));
        assert!(table.end_tick().is_ok());
    }

    #[test]
    fn key_and_kind_changes_repair_lookups_before_return_and_after_unwind() {
        let mut list = GuestList::default();
        list.extend([guest(1), guest(2)]);
        list.update(0, |row| {
            row.conn = 9;
            row.uuid = 900;
            row.entity_id = 90;
            row.kind = crate::lan::guest::GuestKind::Fake;
        });
        assert_eq!(list.connection_index(1), None);
        assert_eq!(list.identity_index(101, 11), None);
        assert_eq!(list.connection_index(9), Some(0));
        assert_eq!(list.identity_index(900, 90), Some(0));
        assert_eq!(
            list.simulation_iter()
                .map(|row| row.conn)
                .collect::<Vec<_>>(),
            [2]
        );
        let failed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            list.update(0, |row| {
                *row = guest(3);
                panic!("mutation fixture");
            });
        }));
        assert!(failed.is_err());
        assert_eq!(list.connection_index(9), None);
        assert_eq!(list.identity_index(900, 90), None);
        assert_eq!(list.connection_index(3), Some(0));
        assert_eq!(
            list.simulation_iter()
                .map(|row| row.conn)
                .collect::<Vec<_>>(),
            [3, 2]
        );
    }

    /// Every entity id any row has (and a few nobody has), asked with and without a condition, gets the walk's
    /// answer.
    fn check_entities(list: &GuestList) {
        let mut ids: Vec<i32> = list.iter().map(|g| g.entity_id).collect();
        ids.extend([-7, 0, 1_000_000]);
        ids.sort_unstable();
        ids.dedup();
        for id in ids {
            let first = list.iter().position(|g| g.entity_id == id);
            assert_eq!(list.entity_row(id, |_| true), first, "entity {id}");
            let odd = |g: &Guest| g.conn % 2 == 1;
            let wanted = list.iter().position(|g| g.entity_id == id && odd(g));
            assert_eq!(list.entity_row(id, odd), wanted, "odd conn of entity {id}");
            assert_eq!(
                list.find_entity(id, |_| true).map(|g| g.conn),
                first.map(|row| list[row].conn)
            );
        }
    }

    #[test]
    fn the_entity_index_finds_the_rows_a_walk_finds() {
        let mut list = GuestList::default();
        for conn in 0..40_u32 {
            list.push(guest(conn));
        }
        check_entities(&list);
        // Rows sharing one id: the walk answers, also with a condition that skips the first.
        list.update(5, |g| g.entity_id = 0);
        list.update(9, |g| g.entity_id = 0);
        list.update(12, |g| g.entity_id = 0);
        check_entities(&list);
        list.update(5, |g| g.entity_id = 77);
        check_entities(&list);
        list.insert(3, guest(100));
        check_entities(&list);
        let _ = list.replace(10, guest(101));
        check_entities(&list);
        let _ = list.remove(20);
        check_entities(&list);
        let _ = list.remove(list.len() - 1);
        check_entities(&list);
        let last = list.take_for_save(list.len() - 1);
        check_entities(&list);
        list.push(last);
        check_entities(&list);
        list.reverse();
        check_entities(&list);
        list.retain(|g| g.conn % 3 != 0);
        check_entities(&list);
        list.clear();
        check_entities(&list);
        assert_eq!(list.entity_row(10, |_| true), None);
    }

    /// The rows the name index gives for `name`, and what a walk of every row comparing names finds.
    fn named(list: &GuestList, name: &str) -> (Vec<usize>, Vec<usize>) {
        let walked = list
            .iter()
            .enumerate()
            .filter(|(_, g)| g.name.eq_ignore_ascii_case(name))
            .map(|(index, _)| index)
            .collect();
        (list.name_indexes(name).collect(), walked)
    }

    /// Every row's name, in any case, and some names nobody has, answered as the walk answers.
    fn check_names(list: &GuestList) {
        let mut probes: Vec<String> = list.iter().map(|g| g.name.clone()).collect();
        probes.extend(list.iter().map(|g| g.name.to_ascii_uppercase()));
        probes.extend(["nobody".to_owned(), String::new(), "GUEST1".to_owned()]);
        for probe in &probes {
            let (indexed, walked) = named(list, probe);
            assert_eq!(indexed, walked, "{probe}");
        }
        assert_eq!(list.name_keys.len(), list.len());
    }

    /// The name index answers as a walk of every row does, in row order, through every way the rows change:
    /// joins, the last row leaving and coming back, a row leaving from the middle, retain, insert, replace, swap,
    /// reverse, renames (in case only, to a new name, to another row's name), an edit of an indexed key, and clear.
    #[test]
    fn the_name_index_finds_the_rows_a_walk_finds() {
        let mut list = GuestList::default();
        for conn in 0..12_u32 {
            list.push(guest(conn));
            check_names(&list);
        }
        // Two rows with one name.
        list.push(guest(3));
        check_names(&list);
        let last = list.len() - 1;
        let back = list.take_for_save(last);
        check_names(&list);
        list.push(back);
        check_names(&list);
        let _ = list.remove(4);
        check_names(&list);
        list.retain(|g| g.conn != 7);
        check_names(&list);
        list.insert(1, guest(40));
        check_names(&list);
        let _ = list.replace(2, guest(41));
        check_names(&list);
        list.swap(0, 3);
        check_names(&list);
        list.reverse();
        check_names(&list);
        list.update(0, |g| g.name = g.name.to_ascii_uppercase());
        check_names(&list);
        list.update(1, |g| g.name = "Renamed".into());
        check_names(&list);
        let other = list[2].name.to_ascii_lowercase();
        list.update(3, |g| g.name = other.clone());
        check_names(&list);
        let found: Vec<usize> = list.name_indexes(&other.to_ascii_uppercase()).collect();
        assert!(found.contains(&2) && found.contains(&3), "{found:?}");
        list.update(1, |g| g.name.make_ascii_lowercase());
        check_names(&list);
        list.update(1, |g| g.name.push('x'));
        check_names(&list);
        list.update_all(|g| {
            if g.conn % 2 == 0 {
                g.name = format!("All{}", g.conn);
            }
        });
        check_names(&list);
        list.update(0, |g| {
            g.conn = 900;
            g.name = "Moved".into();
        });
        check_names(&list);
        list.clear();
        check_names(&list);
        assert!(list.names.is_empty());
        list.push(guest(1));
        check_names(&list);
    }

    /// 10 000 joins, each followed by a lookup of the newcomer by name in another case (every join runs commands
    /// by name): the newcomer is the only row of its name.
    #[test]
    fn ten_thousand_joins_find_each_newcomer_by_name() {
        let mut list = GuestList::default();
        for conn in 0..10_000_u32 {
            list.push(guest(conn));
            let upper = list[conn as usize].name.to_ascii_uppercase();
            assert!(list.name_indexes(&upper).eq([conn as usize]));
        }
    }

    #[test]
    fn a_name_has_one_key_in_every_ascii_case() {
        let long = "L".repeat(40);
        let names: Vec<&str> = vec![
            "Notch",
            "x",
            "",
            "Steve_1",
            "a_name_of_exactly_sixteen",
            &long,
        ];
        for name in &names {
            assert_eq!(
                name_key(name),
                name_key(&name.to_ascii_uppercase()),
                "{name}"
            );
            assert_eq!(
                name_key(name),
                name_key(&name.to_ascii_lowercase()),
                "{name}"
            );
        }
        let keys: std::collections::HashSet<u64> = names.iter().map(|n| name_key(n)).collect();
        assert_eq!(
            keys.len(),
            names.len(),
            "distinct names have distinct keys here"
        );
        // A trailing NUL is another name, not padding.
        assert_ne!(name_key("ab"), name_key("ab\0"));
    }

    /// An edit that leaves the name alone (`update_nameless`) writes what `update` writes, with the name index and
    /// every other index as they were.
    #[test]
    fn a_nameless_edit_writes_as_update_does_and_leaves_the_name_index_alone() {
        let mut nameless = GuestList::default();
        let mut plain = GuestList::default();
        for conn in 1..=6_u32 {
            nameless.push(guest(conn));
            plain.push(guest(conn));
        }
        let write = |g: &mut Guest| {
            g.sneaking = !g.sneaking;
            g.input = 33;
            g.last_action_tick = g.last_action_tick.wrapping_add(7);
        };
        for _ in 0..5 {
            for index in [0, 3, 5] {
                nameless.update_nameless(index, write);
                plain.update(index, write);
            }
            check_names(&nameless);
            check_names(&plain);
            for index in 0..nameless.len() {
                assert_eq!(nameless[index].sneaking, plain[index].sneaking);
                assert_eq!(nameless[index].input, plain[index].input);
                assert_eq!(
                    nameless[index].last_action_tick,
                    plain[index].last_action_tick
                );
            }
        }
        // The indexes still find every row, by connection and name.
        for (index, guest) in nameless.iter().enumerate() {
            assert_eq!(nameless.connection_index(guest.conn), Some(index));
            assert!(
                nameless
                    .name_indexes(&guest.name.to_ascii_uppercase())
                    .any(|row| row == index)
            );
        }
        // A nameless edit is a write all the same.
        nameless.drain_written(|_, _| {});
        nameless.update_nameless(1, |g| g.sneaking = !g.sneaking);
        let mut written = Vec::new();
        nameless.drain_written(|row, _| written.push(row));
        assert_eq!(written, [1]);
    }

    /// An edit that renames a row through `update_nameless` is a mistake the debug build catches.
    #[cfg(debug_assertions)]
    #[test]
    #[should_panic(expected = "update_nameless changed the name")]
    fn a_nameless_edit_that_renames_is_caught() {
        let mut list = GuestList::default();
        list.push(guest(1));
        list.update_nameless(0, |g| g.name = "Renamed".into());
    }

    thread_local! {
        static KEY_CALLS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    }
    /// The dimension key the residency tests bind: the nether and the end by name, a name longer
    /// than 64 bytes as the end too, the rest the overworld. Counts its calls.
    fn counted_key(id: &str) -> mod_api::DimensionKey {
        KEY_CALLS.with(|calls| calls.set(calls.get() + 1));
        match id {
            "minecraft:the_nether" => mod_api::DimensionKey::NETHER,
            "minecraft:the_end" => mod_api::DimensionKey::END,
            _ if id.len() > 64 => mod_api::DimensionKey::END,
            _ => mod_api::DimensionKey::OVERWORLD,
        }
    }

    /// An edit that leaves a guest's dimension name as it was does not resolve the name to a key
    /// (a hundred thousand edits a tick at 6000 players), and one that changes it rebinds the
    /// guest's residency to the new key: a short name, a long one, and back.
    #[test]
    fn an_edit_resolves_the_dimension_only_when_the_name_changed() {
        let journal = crate::join_seq::residency::Journal::default();
        let mut list = GuestList::default();
        list.extend((0..6_u32).map(guest));
        list.bind_residency(&journal, counted_key);
        let owner =
            |list: &GuestList, i: usize| list[i].residency.location().unwrap().owner.dimension;
        assert!((0..6).all(|i| owner(&list, i) == mod_api::DimensionKey::OVERWORLD));

        KEY_CALLS.with(|calls| calls.set(0));
        list.update_all(|g| g.position[0] += 1.0);
        // The same name written again (a fresh handle of it, not a self-assignment).
        list.update(3, |g| {
            g.dimension = horizon_core::LevelName::new(g.dimension.as_str())
        });
        list.update_where(
            |g| g.conn < 4,
            |g| g.dimension = "minecraft:overworld".into(),
        );
        assert_eq!(KEY_CALLS.with(std::cell::Cell::get), 0);

        list.update(2, |g| g.dimension = "minecraft:the_nether".into());
        assert_eq!(owner(&list, 2), mod_api::DimensionKey::NETHER);
        assert!(
            (0..6)
                .filter(|&i| i != 2)
                .all(|i| owner(&list, i) == mod_api::DimensionKey::OVERWORLD)
        );

        // The same name again, in a new string: no new key.
        KEY_CALLS.with(|calls| calls.set(0));
        list.update(2, |g| {
            g.dimension = String::from("minecraft:the_nether").into()
        });
        assert_eq!(KEY_CALLS.with(std::cell::Cell::get), 0);
        assert_eq!(owner(&list, 2), mod_api::DimensionKey::NETHER);

        // A long name: a change to and from it is still seen.
        let long = format!("pack:{}", "d".repeat(80));
        list.update(4, |g| g.dimension = long.as_str().into());
        assert_eq!(owner(&list, 4), mod_api::DimensionKey::END);
        list.update(4, |g| g.position[2] += 1.0);
        assert_eq!(owner(&list, 4), mod_api::DimensionKey::END);
        list.update(4, |g| g.dimension = "minecraft:overworld".into());
        assert_eq!(owner(&list, 4), mod_api::DimensionKey::OVERWORLD);

        // Back from the nether, and into the end by a new value.
        list.update(2, |g| g.dimension = "".into());
        assert_eq!(owner(&list, 2), mod_api::DimensionKey::OVERWORLD);
        list.update(2, |g| g.dimension = "minecraft:the_end".into());
        assert_eq!(owner(&list, 2), mod_api::DimensionKey::END);
        check(&list);
    }

    /// `update_where` and `update_with` edit exactly the rows they pick, in join order, and note
    /// no write for the rows they leave alone (a pass that changes nothing marks nothing written).
    #[test]
    fn update_where_edits_only_the_rows_it_picks() {
        let mut list = GuestList::default();
        for conn in 0..20_u32 {
            list.push(guest(conn));
        }
        list.drain_written(|_, _| {});
        let mut order = Vec::new();
        list.update_where(
            |g| g.conn % 4 == 1,
            |g| {
                order.push(g.conn);
                g.position[0] += 1.0;
            },
        );
        assert_eq!(order, [1, 5, 9, 13, 17]);
        assert!(
            list.iter()
                .all(|g| (g.position[0] == 1.0) == (g.conn % 4 == 1))
        );
        let mut written = Vec::new();
        list.drain_written(|place, g| written.push((place, g.conn)));
        assert_eq!(written, [(1, 1), (5, 5), (9, 9), (13, 13), (17, 17)]);
        check(&list);

        // Nothing picked: nothing written, nothing edited.
        list.update_where(|_| false, |_| unreachable!());
        let mut any = false;
        list.drain_written(|_, _| any = true);
        assert!(!any);

        // `update_with` hands each picked row what the finder worked out.
        let mut asked = 0;
        list.update_with(
            |g| {
                asked += 1;
                (g.conn < 3).then_some(f64::from(g.conn) * 10.0)
            },
            |g, y| g.position[1] = y,
        );
        assert_eq!(asked, 20);
        assert_eq!(list[1].position[1], 10.0);
        assert_eq!(list[2].position[1], 20.0);
        assert_eq!(list[3].position[1], 64.0);

        // An edit that changes an indexed key still reindexes, as `update` does.
        list.update_where(|g| g.conn == 7, |g| g.conn = 700);
        assert_eq!(list.connection_index(700), Some(7));
        assert_eq!(list.connection_index(7), None);
    }

    #[test]
    fn duplicate_keys_keep_first_match_after_supported_reorders_and_replacement() {
        let mut list = GuestList::default();
        list.extend([guest(1), guest(2), guest(1)]);
        list.swap(0, 1);
        assert_eq!(list.connection_index(1), Some(1));
        assert_eq!(list.identity_index(101, 11), Some(1));
        list.update(0, |row| *row = guest(1));
        assert_eq!(list.connection_index(1), Some(0));
        list.remove(0);
        assert_eq!(list.connection_index(1), Some(0));
        list.replace(0, guest(4));
        assert_eq!(list.connection_index(1), Some(1));
        list.update_all(|row| row.position[0] += 1.0);
        assert!(list.iter().all(|row| row.position[0] == 1.0));
        assert_eq!(list.connection_index(1), Some(1));
    }

    #[test]
    fn count_aware_uuid_and_conn_indexes_handle_duplicates_and_match_linear_scan() {
        let mut list = GuestList::default();

        // Duplicate UUID (42): row 0 unplaced, row 2 placed.
        let mut g0 = guest(1);
        g0.uuid = 42;
        g0.placed = false;

        let mut g1 = guest(2);
        g1.uuid = 99;
        g1.placed = true;

        let mut g2 = guest(3);
        g2.uuid = 42;
        g2.placed = true;

        // Duplicate conn (0, e.g. fake actors): row 3 unplaced, row 4 placed.
        let mut g3 = guest(0);
        g3.uuid = 1001;
        g3.placed = false;

        let mut g4 = guest(0);
        g4.uuid = 1002;
        g4.placed = true;

        list.extend([g0, g1, g2, g3, g4]);

        assert_eq!(list.uuid_row_info(42), Some((0, 2)));
        assert_eq!(list.uuid_row_info(99), Some((1, 1)));
        assert_eq!(list.uuid_row_info(777), None);
        assert_eq!(list.uuid_index(42), Some(0));
        assert_eq!(list.find_index_by_uuid(42, |g| g.placed), Some(2));
        assert_eq!(list.find_index_by_uuid(42, |g| !g.placed), Some(0));
        assert_eq!(list.find_by_uuid(42, |g| g.placed).map(|g| g.conn), Some(3));
        assert_eq!(list.find_index_by_uuid(99, |g| g.placed), Some(1));
        assert_eq!(list.find_index_by_uuid(99, |g| !g.placed), None);

        // `update_by_uuid` updates the first matching row (row 2), not row 0.
        assert_eq!(
            list.update_by_uuid(
                42,
                |g| g.placed,
                |g| {
                    g.moved = true;
                    g.conn
                }
            ),
            Some(3)
        );
        assert!(!list[0].moved);
        assert!(list[2].moved);

        assert_eq!(list.connection_row_info(0), Some((3, 2)));
        assert_eq!(list.connection_index(0), Some(3));
        assert_eq!(list.find_index_by_conn(0, |g| g.placed), Some(4));
        assert_eq!(
            list.find_by_conn(0, |g| g.placed).map(|g| g.uuid),
            Some(1002)
        );
        assert_eq!(list.find_index_by_conn(0, |g| !g.placed), Some(3));
        assert_eq!(list.find_index_by_conn(2, |g| g.placed), Some(1));
        assert_eq!(list.find_index_by_conn(2, |g| !g.placed), None);

        // Removing row 0 drops UUID 42 count back to 1 (O(1) fast path).
        let _ = list.remove(0);
        assert_eq!(list.uuid_row_info(42), Some((1, 1)));
        assert_eq!(list.find_index_by_uuid(42, |g| g.placed), Some(1));
        assert_eq!(list.find_index_by_uuid(42, |g| !g.placed), None);
        assert_eq!(list.connection_row_info(0), Some((2, 2)));
        assert_eq!(list.find_index_by_conn(0, |g| g.placed), Some(3));
    }
}

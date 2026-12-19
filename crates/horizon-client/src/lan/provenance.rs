//! The dedicated host's adapter from live item holders to the portable ledger.
use super::{guest::Guest, hub::Hub};
use crate::{fast_hash::FxHashSet, items::ItemStack};
use horizon_core::provenance::{
    Actor, Cause, Census, Flush, Held, Location, MintSource, Minted, Origin, Pass, Place, Policy,
    Query, Report, Sink, StackId, Transaction,
};
use std::{
    sync::Arc,
    time::{Duration, Instant},
};

const REPORT_TTL: Duration = Duration::from_secs(30);
const MAX_PENDING_REPORTS: usize = 64;

pub fn maybe_disk_codec<R>(active: bool, f: impl FnOnce() -> R) -> R {
    if active {
        horizon_core::provenance::with_disk_codec(f)
    } else {
        f()
    }
}

pub struct ProvenanceHost {
    sink: Arc<dyn Sink>,
    policy: Policy,
    ids: std::sync::Mutex<(u64, u64)>,
    minted_items: FxHashSet<Arc<str>>,
    held: Arc<FxHashSet<u64>>,
    standing: Vec<(StackId, bool)>,
    mod_writes: FxHashSet<u128>,
    next_ticket: u64,
    pending_reports: std::collections::HashMap<u64, (ProvenanceRequester, Instant)>,
}

impl ProvenanceHost {
    pub fn new(sink: Arc<dyn Sink>) -> Self {
        let policy = sink.policy();
        let minted_items = policy
            .mint_items
            .iter()
            .chain(&*policy.watched)
            .chain(&*policy.tracked)
            .cloned()
            .collect();
        let mut host = Self {
            policy,
            sink,
            ids: std::sync::Mutex::new((0, 0)),
            minted_items,
            held: Default::default(),
            standing: Vec::new(),
            mod_writes: Default::default(),
            next_ticket: 0,
            pending_reports: Default::default(),
        };
        host.refresh_standing();
        host
    }

    fn refresh_standing(&mut self) {
        self.sink.standing(&mut self.standing);
        if self.standing.is_empty() || !self.policy.quarantine {
            self.standing.clear();
            return;
        }
        let held = Arc::make_mut(&mut self.held);
        for (id, add) in self.standing.drain(..) {
            if add {
                held.insert(id.raw());
            } else {
                held.remove(&id.raw());
            }
        }
    }

    pub fn mod_held(&self) -> Option<Arc<FxHashSet<u64>>> {
        (!self.held.is_empty()).then(|| self.held.clone())
    }

    pub fn held_items(&self) -> bool {
        !self.held.is_empty()
    }

    pub fn holds(&self, stack: &ItemStack) -> bool {
        if !self.held_items() {
            return false;
        }
        let mut held = false;
        stack.visit_provenance(&mut |id| held |= self.held.contains(&id.raw()));
        held
    }

    fn expire_reports(&mut self, now: Instant) {
        self.pending_reports
            .retain(|_, (_, issued)| now.saturating_duration_since(*issued) < REPORT_TTL);
    }

    fn mint(&self) -> StackId {
        let mut ids = self.ids.lock().unwrap();
        if ids.0 == ids.1 {
            let range = self.sink.reserve(256);
            if range.is_empty() {
                return StackId::NONE;
            }
            *ids = (range.start, range.end);
        }
        let id = ids.0;
        ids.0 += 1;
        StackId::from_raw(id)
    }

    pub fn prepare_mint(
        &self,
        stack: &mut ItemStack,
        max: u32,
        mut event: Minted,
        stamp: bool,
    ) -> Option<Minted> {
        if event.count == 0 || stack.item.as_ref() == "minecraft:air" {
            return None;
        }
        let tracked =
            self.policy.track_stackables || max == 1 || self.policy.tracked.contains(&stack.item);
        if !tracked && !self.minted_items.contains(&stack.item) {
            return None;
        }
        if stamp {
            if stack.stack_id.is_tracked() {
                return None;
            }
            if tracked {
                stack.stack_id = self.mint();
            }
            event.id = stack.stack_id;
        }
        Some(event)
    }

    pub fn report_mint(&self, event: &Minted) {
        self.sink.minted(event);
    }

    pub fn snapshot<'a>(&self, max_stack: &'a dyn Fn(&ItemStack) -> u32) -> View<'a> {
        View::new(self.policy.clone(), None, max_stack)
    }

    pub fn hygiene_and_collect<'a>(
        &'a mut self,
        max_stack: &'a dyn Fn(&ItemStack) -> u32,
    ) -> View<'a> {
        View::new(self.policy.clone(), Some(self), max_stack)
    }

    /// Adopt legacy stacks while preserving every persisted ID for the ledger.
    pub fn census_view<'a>(&'a mut self, max_stack: &'a dyn Fn(&ItemStack) -> u32) -> View<'a> {
        let mut view = View::new(self.policy.clone(), Some(self), max_stack);
        view.rekey_duplicates = false;
        view
    }

    /// Whether the ledger has `id` live with `at` as its home.
    pub fn live_at(&self, id: StackId, at: Location) -> bool {
        self.sink.live_at(id, at)
    }

    pub fn transaction(&self, transaction: &Transaction<'_>) {
        let _ = self.sink.transaction(transaction);
    }

    pub fn census(&self, tick: u64, pass: Pass, place: Place, held: &[Held]) {
        self.sink.census(&Census {
            tick,
            pass,
            place,
            held,
        });
    }
}

/// Dropped, the host makes what it gave the ledger durable but never marks it clean: a drop can be
/// a panic's unwinding (the network tick with the hub out of the game) before the world is saved.
/// The stop's explicit shutdown does that, once the world's last save is on the disk
/// (`Game::stop_dedicated`).
impl Drop for ProvenanceHost {
    fn drop(&mut self) {
        self.sink.flush(Flush::Save);
    }
}

#[derive(Clone, Copy)]
pub enum ProvenanceRequester {
    Console,
    Guest { conn: u32, uuid: u128 },
}

impl Hub {
    pub fn set_provenance(&mut self, sink: Option<Arc<dyn Sink>>) {
        self.provenance =
            sink.map(|sink| Arc::new(std::sync::Mutex::new(ProvenanceHost::new(sink))));
    }

    /// The shared host itself, locked: the server's hub and its regions' hold the same one.
    fn provenance_lock(&self) -> Option<std::sync::MutexGuard<'_, ProvenanceHost>> {
        self.provenance.as_ref().map(|host| {
            host.lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
        })
    }

    pub fn provenance(&self) -> Option<Arc<dyn Sink>> {
        self.provenance_lock().map(|host| host.sink.clone())
    }

    /// The ledger itself, for a stop that marks it clean after the hub is gone.
    pub fn provenance_sink(&self) -> Option<Arc<dyn Sink>> {
        self.provenance()
    }

    pub fn provenance_on(&self) -> bool {
        self.provenance.is_some()
    }

    pub fn provenance_host(&self) -> Option<std::sync::MutexGuard<'_, ProvenanceHost>> {
        self.provenance_lock()
    }

    /// The shared host itself, for a caller that locks it per use instead of holding the guard
    /// across its work (`MintHost` in the game): the server's and its regions' one host.
    pub fn provenance_shared(&self) -> Option<Arc<std::sync::Mutex<ProvenanceHost>>> {
        self.provenance.clone()
    }

    pub fn provenance_host_mut(&mut self) -> Option<std::sync::MutexGuard<'_, ProvenanceHost>> {
        self.provenance_lock()
    }

    pub fn provenance_parts(
        &mut self,
    ) -> (
        &mut super::guest_list::GuestList,
        Option<std::sync::MutexGuard<'_, ProvenanceHost>>,
    ) {
        // The guard borrows `self.provenance` shared, the guests mutably: disjoint fields.
        let host = self
            .provenance
            .as_ref()
            .map(|h| h.lock().unwrap_or_else(std::sync::PoisonError::into_inner));
        (&mut self.guests, host)
    }

    pub fn quarantine_enabled(&self) -> bool {
        self.provenance_lock()
            .is_some_and(|host| host.policy.quarantine)
    }

    pub fn query_provenance(
        &mut self,
        requester: ProvenanceRequester,
        query: &Query,
    ) -> Option<Report> {
        let shared = self.provenance.clone()?;
        let mut host = shared
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let now = Instant::now();
        host.expire_reports(now);
        if matches!(query, Query::Trace(_)) && host.pending_reports.len() >= MAX_PENDING_REPORTS {
            return Some(Report {
                lines: vec!["Anti-dupe history queries are busy. Retry shortly.".into()],
                done: true,
            });
        }
        host.next_ticket = host.next_ticket.wrapping_add(1);
        let ticket = host.next_ticket;
        let actor = match requester {
            ProvenanceRequester::Console => Actor::Command { by: None },
            ProvenanceRequester::Guest { uuid, .. } => Actor::Command { by: Some(uuid) },
        };
        let report = host.sink.query_as(ticket, query, self.ticks, actor);
        if !report.done {
            host.pending_reports.insert(ticket, (requester, now));
        }
        Some(report)
    }

    pub fn drain_provenance_reports(&mut self, mut console: impl FnMut(&str)) {
        let Some(shared) = self.provenance.clone() else {
            return;
        };
        let mut host = shared
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        host.expire_reports(Instant::now());
        if host.pending_reports.is_empty() {
            return;
        }
        let mut reports = Vec::new();
        host.sink.reports(&mut reports);
        let permission = host.sink.alert_level().max(1);
        let pending = &mut host.pending_reports;
        for (ticket, report) in reports {
            let requester = if report.done {
                pending.remove(&ticket)
            } else {
                pending.get(&ticket).copied()
            };
            match requester {
                Some((ProvenanceRequester::Console, _)) => {
                    for line in &report.lines {
                        console(line);
                    }
                }
                Some((ProvenanceRequester::Guest { conn, uuid }, _)) => {
                    use horizon_protocol::packets::play::{Clientbound, SystemChat};
                    if let Some(guest) = self.guests.iter().find(|g| {
                        g.conn == conn && g.placed && g.uuid == uuid && g.permission >= permission
                    }) && self.ops.contains_key(&uuid)
                    {
                        for line in report.lines {
                            let text = crate::text::Text::literal(line);
                            guest.send(&Clientbound::SystemChat(SystemChat {
                                content: super::data::component_nbt(&text.component()),
                                overlay: false,
                            }));
                        }
                    }
                }
                None => {}
            }
        }
    }

    pub(super) fn send_operator_alert(
        &self,
        content: horizon_core::nbt::Tag,
        hears: impl Fn(&Guest) -> bool,
    ) {
        use horizon_protocol::packets::play::{Clientbound, SystemChat};
        let packet = Clientbound::SystemChat(SystemChat {
            content,
            overlay: false,
        });
        for guest in self
            .guests
            .iter()
            .filter(|g| g.placed && g.participates_online() && hears(g))
        {
            guest.send(&packet);
        }
    }

    pub fn drain_provenance_alerts(&mut self) {
        use horizon_core::nbt::Tag;
        let Some(shared) = self.provenance.clone() else {
            return;
        };
        let mut host = shared
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        host.refresh_standing();
        let sink = host.sink.as_ref();
        let mut alerts = Vec::new();
        sink.alerts(&mut alerts);
        let level = sink.alert_level();
        for alert in alerts {
            let line = format!(
                "Horizon antidupe: {:?} {:?} {} (tick {}, actor {:?}, post-crash {}): {}",
                alert.kind,
                alert.id,
                alert.item,
                alert.tick,
                alert.actor,
                alert.post_crash,
                alert.detail,
            );
            log::warn!("{line}");
            self.send_operator_alert(
                Tag::compound([("text", Tag::String(line.as_str().into()))]),
                |guest| self.ops.contains_key(&guest.uuid) && guest.permission >= level,
            );
        }
    }

    pub fn provenance_player_before(
        &mut self,
        index: usize,
        max_stack: &dyn Fn(&ItemStack) -> u32,
    ) -> Option<Vec<Held>> {
        if self.guests[index].is_virtual_operator() {
            return None;
        }
        let shared = self.provenance.clone()?;
        let host = shared
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut view = host.snapshot(max_stack);
        self.guests
            .update(index, |guest| view.player(guest, true, true));
        Some(view.finish())
    }

    pub fn mark_provenance_mod_write(&mut self, uuid: u128) {
        if self.virtual_operator().is_some_and(|g| g.uuid == uuid) {
            return;
        }
        if let Some(mut host) = self.provenance_lock() {
            host.mod_writes.insert(uuid);
        }
    }

    pub fn provenance_turn_pending(&self, index: usize) -> bool {
        let guest = &self.guests[index];
        if guest.is_virtual_operator() {
            return false;
        }
        !(guest
            .provenance_observation
            .as_ref()
            .is_some_and(|token| Arc::strong_count(token) > 1)
            || guest.provenance_print == player_print(guest))
    }

    pub fn provenance_turn(&mut self, index: usize, max_stack: &dyn Fn(&ItemStack) -> u32) {
        let uuid = self.guests[index].uuid;
        if !self.provenance_turn_pending(index) {
            if let Some(mut host) = self.provenance_lock()
                && self.guests[index]
                    .provenance_observation
                    .as_ref()
                    .is_none_or(|token| Arc::strong_count(token) <= 1)
            {
                host.mod_writes.remove(&uuid);
            }
            return;
        }
        if self.guests[index].is_virtual_operator() {
            return;
        }
        let Some(shared) = self.provenance.clone() else {
            return;
        };
        let mut host = shared
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mod_write = host.mod_writes.remove(&uuid);
        let mut view = host.hygiene_and_collect(max_stack);
        let actor = self.guests.update(index, |guest| {
            view.player(guest, true, true);
            guest.provenance_print = player_print(guest);
            player_actor(guest)
        });
        let after = view.finish();
        let (actor, cause) = if mod_write {
            (Actor::Mod, Cause::ModWrite)
        } else {
            (actor, Cause::Tick)
        };
        host.transaction(
            &Transaction::new(self.ticks, actor, cause)
                .player_view(uuid)
                .after(&after),
        );
    }

    #[allow(clippy::too_many_arguments)]
    pub fn provenance_player_after(
        &mut self,
        index: usize,
        max_stack: &dyn Fn(&ItemStack) -> u32,
        cause: Cause,
        by: Option<Actor>,
        before: &[Held],
        closed: bool,
        visit: impl FnMut(&mut View<'_>),
    ) {
        self.provenance_player_after_with_destroyed(
            index,
            max_stack,
            cause,
            by,
            before,
            closed,
            &[],
            MintSource::Unattributed,
            visit,
        );
    }

    #[allow(clippy::too_many_arguments)]
    pub fn provenance_player_after_with_destroyed(
        &mut self,
        index: usize,
        max_stack: &dyn Fn(&ItemStack) -> u32,
        cause: Cause,
        by: Option<Actor>,
        before: &[Held],
        closed: bool,
        destroyed: &[Held],
        mint: MintSource,
        mut visit: impl FnMut(&mut View<'_>),
    ) {
        if self.guests[index].is_virtual_operator() {
            return;
        }
        let Some(shared) = self.provenance.clone() else {
            return;
        };
        let mut host = shared
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mod_write = host.mod_writes.remove(&self.guests[index].uuid);
        let (cause, by, closed) = if mod_write {
            (Cause::ModWrite, Some(Actor::Mod), false)
        } else {
            (cause, by, closed)
        };
        if matches!(cause, Cause::Click { .. } | Cause::ModWrite) {
            let mut candidate = host.snapshot(max_stack);
            self.guests
                .update(index, |guest| candidate.player(guest, true, true));
            visit(&mut candidate);
            if same_view(before, &candidate.finish()) {
                self.guests
                    .update(index, |guest| guest.provenance_print = player_print(guest));
                return;
            }
        }
        let mut view = host.hygiene_and_collect(max_stack);
        let actor = self.guests.update(index, |guest| {
            view.player(guest, true, true);
            guest.provenance_print = player_print(guest);
            player_actor(guest)
        });
        visit(&mut view);
        let after = view.finish();
        host.transaction(
            &Transaction::new(self.ticks, by.unwrap_or(actor), cause)
                .closed(closed)
                .player_view(self.guests[index].uuid)
                .before(before)
                .after(&after)
                .destroyed(destroyed)
                .mint(mint),
        );
    }
}

fn player_stacks(guest: &Guest) -> impl Iterator<Item = &Option<ItemStack>> {
    guest
        .inventory
        .iter()
        .chain(&guest.armor)
        .chain([&guest.offhand, &guest.carried])
        .chain(&guest.craft_grid)
        .chain(&guest.ender_items)
        .chain([
            &guest.equipment[horizon_items::equipment::BODY],
            &guest.equipment[horizon_items::equipment::SADDLE],
        ])
}

fn player_print(guest: &Guest) -> u64 {
    fn add(stack: &ItemStack, mut bits: u64) -> u64 {
        bits = (bits ^ stack.stack_id.raw()).wrapping_mul(0x9e37_79b1_85eb_ca87)
            ^ u64::from(stack.count);
        // An unobserved replacement may have the same count as the previous item.
        if !stack.stack_id.is_tracked() {
            for byte in stack.item.bytes() {
                bits = (bits ^ u64::from(byte)).wrapping_mul(0x100_0000_01b3);
            }
        }
        if let Some(data) = stack.extra.as_deref() {
            for (slot, child) in &data.container {
                bits = add(child, bits.rotate_left(11) ^ u64::from(*slot));
            }
            for child in &data.bundle_contents {
                bits = add(child, bits.rotate_left(11));
            }
        }
        bits
    }
    let mut bits = 0u64;
    for (slot, stack) in player_stacks(guest).enumerate() {
        if let Some(stack) = stack {
            bits = add(stack, bits.rotate_left(11) ^ (slot as u64 + 1));
        }
    }
    bits
}

pub fn player_has_stack(guest: &Guest, id: StackId) -> bool {
    fn contains(stack: &ItemStack, id: StackId) -> bool {
        stack.stack_id.same_id(id)
            || stack.extra.as_deref().is_some_and(|data| {
                data.container.iter().any(|(_, stack)| contains(stack, id))
                    || data.bundle_contents.iter().any(|stack| contains(stack, id))
            })
    }
    player_stacks(guest)
        .flatten()
        .any(|stack| contains(stack, id))
}

pub fn same_view(before: &[Held], after: &[Held]) -> bool {
    before.len() == after.len()
        && before.iter().zip(after).all(|(a, b)| {
            a.at.same_slot(b.at)
                && a.id.same_id(b.id)
                && a.count == b.count
                && a.item == b.item
                && a.max == b.max
        })
}

pub fn player_actor(guest: &Guest) -> Actor {
    Actor::Player {
        uuid: guest.uuid,
        creative: guest.game_mode == 1,
        op: guest.permission,
    }
}

// The player's saved slot numbers leave room for transient menu storage.
pub const CURSOR_SLOT: u16 = 256;

/// Persisted location keys must survive registry reordering across restarts.
pub fn dimension_id(name: &str) -> u32 {
    name.bytes().fold(2_166_136_261, |hash, byte| {
        (hash ^ u32::from(byte)).wrapping_mul(16_777_619)
    })
}

pub struct View<'a> {
    policy: Policy,
    pool: Option<&'a mut ProvenanceHost>,
    max_stack: &'a dyn Fn(&ItemStack) -> u32,
    seen: FxHashSet<u64>,
    changed: bool,
    rekey_duplicates: bool,
    rekey_copies: bool,
    held: Vec<Held>,
}

impl<'a> View<'a> {
    fn new(
        policy: Policy,
        pool: Option<&'a mut ProvenanceHost>,
        max_stack: &'a dyn Fn(&ItemStack) -> u32,
    ) -> Self {
        Self {
            policy,
            pool,
            max_stack,
            seen: FxHashSet::default(),
            changed: false,
            rekey_duplicates: true,
            rekey_copies: false,
            held: Vec::new(),
        }
    }

    pub fn rekey_copies(&mut self) {
        self.rekey_copies = true;
    }

    pub fn len(&self) -> usize {
        self.held.len()
    }

    pub fn is_empty(&self) -> bool {
        self.held.is_empty()
    }

    pub fn changed_ids(&self) -> bool {
        self.changed
    }

    pub fn finish(self) -> Vec<Held> {
        self.held
    }

    pub fn stack(&mut self, at: Location, stack: &mut ItemStack) {
        if stack.count == 0 {
            return;
        }
        let max = (self.max_stack)(stack);
        let track =
            self.policy.track_stackables || max == 1 || self.policy.tracked.contains(&stack.item);
        let mut origin = Origin::Kept;
        if track && let Some(pool) = self.pool.as_deref_mut() {
            let previous = stack.stack_id;
            if self.rekey_copies
                || !previous.is_tracked()
                || (self.rekey_duplicates && !self.seen.insert(previous.raw()))
            {
                let id = pool.mint();
                if id.is_tracked() {
                    stack.stack_id = id;
                    self.seen.insert(id.raw());
                    self.changed = true;
                    origin = if previous.is_tracked() {
                        Origin::CopyOf(previous)
                    } else {
                        Origin::Fresh
                    };
                }
            }
        }
        let id = if track { stack.stack_id } else { StackId::NONE };
        self.held.push(Held {
            at,
            id,
            item: stack.item.clone(),
            count: stack.count,
            max,
            origin,
        });
        // Components are shared between clones (`Arc`): only a stack holding stacks is copied
        // out to edit its children's ids.
        let nested = stack
            .extra
            .as_deref()
            .is_some_and(|d| !d.container.is_empty() || !d.bundle_contents.is_empty());
        if nested && let Some(data) = stack.extra.as_mut().map(std::sync::Arc::make_mut) {
            for (index, child) in &mut data.container {
                let at = if id.is_tracked() {
                    Location::Nested {
                        within: id,
                        index: u16::from(*index),
                    }
                } else {
                    at
                };
                self.stack(at, child);
            }
            for (index, child) in data.bundle_contents.iter_mut().enumerate() {
                let at = if id.is_tracked() {
                    Location::Nested {
                        within: id,
                        index: 256 + index as u16,
                    }
                } else {
                    at
                };
                self.stack(at, child);
            }
        }
    }

    pub fn slot(&mut self, at: Location, stack: &mut Option<ItemStack>) {
        if let Some(stack) = stack {
            self.stack(at, stack);
        }
    }

    pub fn saved_vehicle(&mut self, guest: &mut Guest) {
        if let Some(root) = guest
            .saved
            .as_mut()
            .and_then(|tag| tag.get_mut("RootVehicle"))
            .and_then(|tag| tag.get_mut("Entity"))
        {
            self.saved_vehicle_tree(root);
        }
    }

    pub fn saved_vehicle_tree(&mut self, tag: &mut horizon_core::nbt::Tag) {
        maybe_disk_codec(true, || self.vehicle_tree(tag));
    }

    fn vehicle_tree(&mut self, tag: &mut horizon_core::nbt::Tag) {
        use horizon_core::nbt::Tag;
        let uuid = crate::entity_nbt::uuid(tag).map(super::playerdata::ints_uuid);
        let vehicle = crate::save::text(tag.get("id")).is_some_and(|id| {
            id.ends_with("_boat") || id.ends_with("_raft") || id.ends_with("minecart")
        });
        if let Some(uuid) = uuid {
            if let Some(Tag::List(items)) = tag.get_mut("Items") {
                for (index, item) in items.iter_mut().enumerate() {
                    let slot = crate::save::number(item.get("Slot"))
                        .map_or(index as u16, |n| u16::from(n as u8));
                    self.saved_entity_stack(uuid, if vehicle { slot } else { 256 + slot }, item);
                }
            }
            if let Some(Tag::List(items)) = tag.get_mut("Inventory") {
                for (index, item) in items.iter_mut().enumerate() {
                    self.saved_entity_stack(uuid, 512 + index as u16, item);
                }
            }
            if let Some(equipment) = tag.get_mut("equipment") {
                for (slot, name) in horizon_items::equipment::SLOT_NAMES.iter().enumerate() {
                    if let Some(item) = equipment.get_mut(name) {
                        self.saved_entity_stack(uuid, slot as u16, item);
                    }
                }
            }
        }
        if let Some(Tag::List(passengers)) = tag.get_mut("Passengers") {
            for passenger in passengers {
                self.vehicle_tree(passenger);
            }
        }
    }

    fn saved_entity_stack(&mut self, uuid: u128, slot: u16, tag: &mut horizon_core::nbt::Tag) {
        use horizon_core::nbt::Tag;
        let Some(mut item) = crate::save::item_from_nbt(tag) else {
            return;
        };
        let start = self.held.len();
        self.stack(Location::Entity { uuid, slot }, &mut item);
        if self.held[start..]
            .iter()
            .any(|held| matches!(held.origin, Origin::Fresh))
            && let Tag::Compound(fields) = tag
            && let Tag::Compound(encoded) = crate::save::item_to_nbt(&item)
        {
            fields.extend(encoded);
        }
    }

    pub fn player(&mut self, guest: &mut Guest, ender: bool, cursor: bool) {
        let player = guest.uuid;
        for (slot, stack) in guest.inventory.iter_mut().enumerate() {
            self.slot(
                Location::PlayerSlot {
                    player,
                    slot: slot as u16,
                },
                stack,
            );
        }
        for (index, stack) in guest.armor.iter_mut().enumerate() {
            self.slot(
                Location::PlayerSlot {
                    player,
                    slot: 103 - index as u16,
                },
                stack,
            );
        }
        self.slot(
            Location::PlayerSlot { player, slot: 150 },
            &mut guest.offhand,
        );
        for index in [
            horizon_items::equipment::BODY,
            horizon_items::equipment::SADDLE,
        ] {
            if let Some(slot) = crate::save::saved_slot(index) {
                self.slot(
                    Location::PlayerSlot {
                        player,
                        slot: u16::from(slot),
                    },
                    &mut guest.equipment[index],
                );
            }
        }
        // Keep these locations outside the ordinary inventory and menu slots.
        for (slot, stack) in (1024..=u16::MAX).zip(&mut guest.retained_inputs) {
            self.stack(Location::PlayerSlot { player, slot }, stack);
        }
        if cursor || guest.retained_cursor {
            self.slot(
                Location::PlayerSlot {
                    player,
                    slot: CURSOR_SLOT,
                },
                &mut guest.carried,
            );
        }
        if cursor {
            for (slot, stack) in guest.craft_grid.iter_mut().enumerate() {
                self.slot(
                    Location::PlayerSlot {
                        player,
                        slot: CURSOR_SLOT + 1 + slot as u16,
                    },
                    stack,
                );
            }
        }
        if ender {
            for (slot, stack) in guest.ender_items.iter_mut().enumerate() {
                self.slot(
                    Location::EnderChest {
                        player,
                        slot: slot as u16,
                    },
                    stack,
                );
            }
        }
    }
}

#[cfg(test)]
mod report_tests {
    use super::*;

    #[derive(Default)]
    struct Flushes(std::sync::Mutex<Vec<String>>);

    impl Sink for Flushes {
        fn policy(&self) -> Policy {
            Policy::default()
        }
        fn reserve(&self, count: u32) -> std::ops::Range<u64> {
            1..1 + u64::from(count)
        }
        fn transaction(&self, _: &Transaction<'_>) -> horizon_core::provenance::Verdict {
            horizon_core::provenance::Verdict::Allow
        }
        fn census(&self, _: &Census<'_>) {}
        fn alerts(&self, _: &mut Vec<horizon_core::provenance::Alert>) {}
        fn flush(&self, why: Flush) {
            self.0.lock().unwrap().push(format!("{why:?}"));
        }
    }

    /// A host dropped by a panic (the network tick unwinding with the hub out of the game) or by
    /// any other drop never tells the ledger to shut down clean: the crash save comes after it.
    #[test]
    fn a_dropped_host_never_marks_the_ledger_clean() {
        let sink = Arc::new(Flushes::default());
        let host = ProvenanceHost::new(sink.clone());
        let unwound = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
            let _host = host;
            panic!("the network tick panicked");
        }));
        assert!(unwound.is_err());
        drop(ProvenanceHost::new(sink.clone()));
        assert_eq!(*sink.0.lock().unwrap(), ["Save", "Save"]);
    }

    #[test]
    fn provenance_pending_reports_expire_if_the_worker_never_replies() {
        let dir = tempfile::tempdir().unwrap();
        let horizon_core::provenance::Loaded::Active(sink) =
            horizon_antidupe::load_from_server_toml("[antidupe]\nenabled=true\nlog=''", dir.path())
        else {
            panic!("ledger did not open");
        };
        let mut host = ProvenanceHost::new(sink);
        let now = Instant::now();
        host.pending_reports
            .insert(1, (ProvenanceRequester::Console, now));
        host.pending_reports.insert(
            2,
            (ProvenanceRequester::Console, now + Duration::from_secs(1)),
        );
        host.expire_reports(now + REPORT_TTL);
        assert!(!host.pending_reports.contains_key(&1));
        assert!(host.pending_reports.contains_key(&2));
    }
}

//! Inspect physical owners in place, including the ones a parked LevelRef
//! cannot resolve. Use the same physical boxes as selectors. A passenger,
//! leash or open inventory can prevent departure from outside the box.

use super::{
    Aabb, BlockPos, Dim, Error, FxHashMap, FxHashSet, Game, HashMap, ItemEntity, Mob, Read, Result,
    Vec3, Write, boats, persist,
};
use crate::game::{commands::Target, entity::Entity, fishing};
use horizon_client::{
    join_seq::JoinSeq,
    lan::{
        menu::{Slots, VEHICLE_KEY_Y},
        playerdata::uuid_ints,
    },
    mobs::leash::{self, Holder as Lead, Pending},
    nether_portal::PortalState,
};
use horizon_mod_runtime::attachments::Holder;
use mod_api::WorldEpoch;

type Uuid = [i32; 4];

#[derive(Default)]
pub(super) struct Occupants {
    present: bool,
    blocked: bool,
    busy: bool,
    conflict: bool,
    selected: FxHashMap<u32, Target>,
    ids: FxHashSet<u32>,
    departing: FxHashSet<Uuid>,
    parents: FxHashMap<u32, u32>,
}

fn from([x, y, z]: [f64; 3]) -> Vec3 {
    Vec3::new(x, y, z)
}

fn body(p: Vec3, width: f64, height: f64) -> Aabb {
    let half = 0.5 * width;
    Aabb::new(
        Vec3::new(p.x - half, p.y, p.z - half),
        Vec3::new(p.x + half, p.y + height, p.z + half),
    )
}

impl Occupants {
    pub(super) fn present(&self) -> bool {
        self.present
    }

    fn observe(&mut self, area: Aabb, id: u32, bounds: Aabb, mover: Option<Target>) -> Result<()> {
        if id != 0 && !self.ids.insert(id) {
            self.conflict = true;
        }
        let (lo, hi) = (bounds.min_position(), bounds.max_position());
        if !lo.is_finite() || !hi.is_finite() {
            return Err(Error::Unsupported);
        }
        // Include point entities such as markers on the low face.
        if !area.intersects(bounds) && !area.contains(lo) {
            return Ok(());
        }
        self.present = true;
        let edge = area.max_position();
        if let Some(target) = mover
            && id != 0
            && area.contains(lo)
            && hi.x <= edge.x
            && hi.y <= edge.y
            && hi.z <= edge.z
        {
            self.selected.insert(id, target);
            if self.selected.len() > 128 {
                return Err(Error::BudgetExceeded);
            }
        } else {
            self.blocked = true;
        }
        Ok(())
    }

    fn rider(&mut self, child: u32, parent: Option<u32>) {
        if let Some(parent) = parent {
            let riding = self.selected.contains_key(&child);
            self.blocked |= riding != self.selected.contains_key(&parent)
                || (riding
                    && self
                        .parents
                        .insert(child, parent)
                        .is_some_and(|p| p != parent));
        }
    }

    fn lead(&mut self, holder: Option<Lead>, pending: Option<Pending>) {
        self.blocked |= matches!(holder, Some(Lead::Mob(id) | Lead::Boat(id)) if self.selected.contains_key(&id))
            || matches!(pending, Some(Pending::Uuid(uuid)) if self.departing.contains(&uuid));
    }

    pub(super) fn can_leave(&self, view: &Read<'_>) -> Result<()> {
        if self.blocked {
            return Err(Error::Occupied);
        }
        if self.busy {
            return Err(Error::Busy);
        }
        if self.conflict {
            return Err(Error::IdentityConflict);
        }
        if self.selected.is_empty() {
            return Ok(());
        }
        let memory = view.memory;
        if !view.world.loaded_entities.is_empty()
            || !memory.off_level.is_empty()
            || !memory.removed_vehicles.is_empty()
            || !memory.mount_notifications.is_empty()
            || !memory.destroying_vehicles.is_empty()
            || !memory.removals.is_empty()
        {
            return Err(Error::Busy);
        }
        if memory
            .uuids
            .iter()
            .any(|(id, uuid)| !self.selected.contains_key(id) && self.departing.contains(uuid))
        {
            return Err(Error::IdentityConflict);
        }
        for &id in self.selected.keys() {
            if memory.unsaved.contains(&id)
                || memory.leave_reasons.contains_key(&id)
                || memory.leave_items.contains_key(&id)
                || memory.notified_vehicle_removals.contains(&id)
                || (!mod_api::__private::mods().is_empty()
                    && memory
                        .live
                        .binary_search_by_key(&id, |entry| entry.0)
                        .is_err())
                || !memory
                    .stored_items
                    .can_exchange(id, |key| view.region.columns().any(|k| k == key))
            {
                return Err(Error::Busy);
            }
            // All links were checked in both directions. A cyclic graph
            // cannot be saved as a RootVehicle/Passengers tree.
            let mut cursor = id;
            for _ in 0..=self.selected.len() {
                let Some(&next) = self.parents.get(&cursor) else {
                    break;
                };
                cursor = next;
                if cursor == id {
                    return Err(Error::Occupied);
                }
            }
        }
        Ok(())
    }

    pub(super) fn can_arrive(&self, game: &Game<'_>, view: &Read<'_>, other: &Self) -> Result<()> {
        let memory = view.memory;
        if self.selected.is_empty() {
            return Ok(());
        }
        if !view.world.loaded_entities.is_empty() {
            return Err(Error::Busy);
        }
        for &id in self.selected.keys() {
            // An entity may come back before this level has saved the
            // departure. Its earlier record must not be in a third column.
            if !memory
                .stored_items
                .can_exchange(id, |key| view.region.columns().any(|k| k == key))
            {
                return Err(Error::Busy);
            }
            if other.ids.contains(&id)
                || memory.uuids.contains_key(&id)
                || memory
                    .live
                    .binary_search_by_key(&id, |entry| entry.0)
                    .is_ok()
                || memory.raw.contains_key(&id)
                || memory.off_level.contains_key(&id)
                || memory.removed_vehicles.contains_key(&id)
                || memory.unsaved.contains(&id)
                || memory.passenger_slots.contains_key(&id)
                || memory.leave_reasons.contains_key(&id)
                || memory.no_physics.contains_key(&id)
                || memory.forced_meta.contains_key(&id)
            {
                return Err(Error::IdentityConflict);
            }
        }
        let mut table = game
            .resident_entities
            .table
            .try_borrow_mut()
            .map_err(|_| Error::Busy)?;
        if self.departing.iter().any(|&uuid| {
            table
                .level_uuid_candidate(view.region.dim.key(), uuid, None)
                .is_some()
                || memory.restored.contains(&uuid)
        }) || memory
            .uuids
            .values()
            .any(|uuid| self.departing.contains(uuid))
        {
            return Err(Error::IdentityConflict);
        }
        Ok(())
    }
}

impl Game<'_> {
    pub(super) fn region_occupants(&self, view: &Read<'_>) -> Result<Occupants> {
        let region = view.region;
        let dim = region.dim;
        let area = region.bounds();
        let memory = view.memory;
        let mut budget = 32_768usize;
        let mut account = |count| {
            budget = budget.checked_sub(count).ok_or(Error::BudgetExceeded)?;
            Ok::<_, Error>(())
        };
        account(memory.uuids.len())?;
        account(memory.live.len())?;
        account(memory.passenger_slots.len())?;
        let mut out = Occupants::default();
        macro_rules! scan {
            ($l:ident, $projectiles:expr, $general:expr, $knots:expr, $portals:expr, $gates:expr, $arrivals:expr) => {{
                let (shots, general, knots) = ($projectiles, $general, $knots);
                account(super::super::entity_count_view!($l, shots, general, knots).total())?;
                if !$arrivals.is_empty() {
                    return Err(Error::Busy);
                }
                for m in $l.mobs.iter() {
                    let eligible = !m.removed
                        && m.health > 0.
                        && m.death_time == 0
                        && matches!(
                            m.kind.id.as_str(),
                            "minecraft:pig"
                                | "minecraft:cow"
                                | "minecraft:sheep"
                                | "minecraft:chicken"
                        )
                        && m.extra.home.is_none()
                        && m.extra.leash.is_none()
                        && m.extra.leash_pending.is_none();
                    out.observe(
                        area,
                        m.id,
                        Entity::bounds(m),
                        eligible.then_some(Target::Mob(m.id)),
                    )?;
                }
                for b in $l.boats.iter() {
                    let eligible = !b.chest
                        && b.leash.is_none()
                        && b.leash_pending.is_none()
                        && !b.paddle_controller
                        && !b.eject_riders
                        && b.listed_passengers.is_empty();
                    out.observe(
                        area,
                        b.id,
                        Entity::bounds(b),
                        eligible.then_some(Target::Boat(b.id)),
                    )?;
                }
                for item in $l.dropped.iter() {
                    out.observe(
                        area,
                        item.id,
                        Entity::bounds(item),
                        Some(Target::Item(item.id)),
                    )?;
                }
                // Ordered removal can shift the remainder of a typed list.
                // Bound that cost as well as the number of inspected rows.
                let mut move_bytes = 128 * 1024 * 1024usize;
                for (&id, &target) in &out.selected {
                    let bytes = match target {
                        Target::Mob(_) => std::mem::size_of_val(&$l.mobs[..]),
                        Target::Boat(_) => std::mem::size_of_val(&$l.boats[..]),
                        _ => std::mem::size_of_val(&$l.dropped[..]),
                    };
                    move_bytes = move_bytes.checked_sub(bytes).ok_or(Error::BudgetExceeded)?;
                    if self.resident_target_dimension(target) != Some(dim) {
                        out.conflict = true;
                    }
                    if let Some(uuid) = self
                        .known_resident_entity_uuid_at(dim.key(), id)
                        .or_else(|| memory.uuids.get(&id).copied())
                    {
                        out.conflict |= !out.departing.insert(uuid);
                    }
                    out.busy |= $portals.get(&id).is_some_and(|s| s.process.is_some())
                        || $gates.contains_key(&id)
                        || self.portals.carried_at.contains_key(&id);
                }
                for m in $l.mobs.iter() {
                    out.rider(m.id, m.extra.mount);
                    out.lead(m.extra.leash, m.extra.leash_pending);
                }
                for b in $l.boats.iter() {
                    out.lead(b.leash, b.leash_pending);
                }
                for e in general.iter() {
                    out.observe(area, e.id, Entity::bounds(e), None)?;
                    out.rider(e.id, e.mount);
                }
                for e in $l.armor_stands.iter() {
                    out.observe(area, e.id, Entity::bounds(e), None)?;
                    out.rider(e.id, e.vehicle);
                }
                for e in shots.iter() {
                    out.observe(area, e.id, Entity::bounds(e), None)?;
                }
                for e in $l.orbs.iter() {
                    out.observe(area, e.id, Entity::bounds(e), None)?;
                }
                for e in $l.carts.iter() {
                    out.observe(area, e.id, Entity::bounds(e), None)?;
                }
                for e in $l.tnts.iter() {
                    out.observe(area, e.id, Entity::bounds(e), None)?;
                }
                for e in $l.falling.iter() {
                    out.observe(area, e.id, Entity::bounds(e), None)?;
                }
                for e in $l.rockets.iter() {
                    out.observe(area, e.id, Entity::bounds(e), None)?;
                }
                for e in $l.tridents.iter() {
                    out.observe(area, e.id, Entity::bounds(e), None)?;
                }
                for e in $l.crystals.iter() {
                    out.observe(area, e.id, e.bounds(), None)?;
                }
                let corners = |(min, max)| Aabb::new(from(min), from(max));
                for e in $l.item_frames.iter() {
                    out.observe(area, e.id, corners(e.bounds()), None)?;
                }
                for e in $l.paintings.iter() {
                    out.observe(area, e.id, corners(e.bounds()), None)?;
                }
                for e in $l.cushions.iter() {
                    out.observe(area, e.id, corners(e.bounds()), None)?;
                }
                for e in knots.iter() {
                    let knot = leash::knot_state(e.fence);
                    out.observe(
                        area,
                        e.id,
                        body(knot.position, knot.width, knot.height),
                        None,
                    )?;
                }
                for e in $l.dragon.iter() {
                    out.observe(area, e.id, body(e.position, 16., 8.), None)?;
                    for bounds in e.part_boxes() {
                        out.observe(area, 0, bounds, None)?;
                    }
                }
                for e in $l.breath_clouds.iter() {
                    out.observe(
                        area,
                        e.id,
                        body(from(e.at), 2. * f64::from(e.radius), 0.5),
                        None,
                    )?;
                }
                for e in $l.fangs.list.iter() {
                    out.observe(area, e.id, body(from(e.pos), 0.5, 0.8), None)?;
                }
                for e in $l.bolts.iter() {
                    out.observe(area, e.id, body(from(e.at), 0., 0.), None)?;
                }
                for e in $l.ominous_spawners.iter() {
                    out.observe(area, e.id, body(from(e.position), 0.25, 0.25), None)?;
                }
                for e in $l.others.iter() {
                    let bounds = if let Some(state) = e.interaction {
                        state.bounds(e.position)
                    } else if let Some(bounds) = e.display_bounds() {
                        bounds
                    } else {
                        match e.kind.as_str() {
                            "minecraft:marker" => body(e.position, 0., 0.),
                            "minecraft:leash_knot" => body(e.position, 0.375, 0.5),
                            "minecraft:eye_of_ender" => body(e.position, 0.25, 0.25),
                            _ => return Err(Error::Unsupported),
                        }
                    };
                    out.observe(area, e.id, bounds, None)?;
                }
            }};
        }
        if dim == self.dim {
            scan!(
                self,
                &self.creatures.projectiles,
                &self.resident_entities.general.rows,
                &self.resident_entities.knots,
                self.portals.level.entities,
                self.end.travel.travellers,
                self.end.travel.arrivals
            );
        } else {
            let p = &self.levels.parked[&dim];
            scan!(
                p,
                &p.projectiles,
                &p.general.rows,
                &p.knots,
                p.portals.entities,
                p.gateways.travellers,
                p.gateways.arrivals
            );
        }
        let mut saved_riders = FxHashSet::default();
        for (&parent, slots) in memory.passenger_slots.iter() {
            account(slots.len())?;
            for slot in slots {
                match slot {
                    persist::PassengerSlot::Live(id) => {
                        if out.selected.contains_key(id) || out.selected.contains_key(&parent) {
                            // A retained slot may outlive its rider. Only
                            // authoritative, unique live links can travel.
                            out.blocked |=
                                out.parents.get(id) != Some(&parent) || !saved_riders.insert(*id);
                        }
                    }
                    persist::PassengerSlot::Saved(_) => {
                        out.blocked |= out.selected.contains_key(&parent)
                    }
                }
            }
        }
        account(self.native_lifecycle.held_joins.len())?;
        account(self.native_lifecycle.pending_item_spawns.len())?;
        out.busy |= self
            .native_lifecycle
            .held_joins
            .iter()
            .any(|id| out.selected.contains_key(id))
            || self
                .native_lifecycle
                .pending_item_spawns
                .iter()
                .any(|(id, ..)| out.selected.contains_key(id));
        if dim == self.dim {
            out.busy |= self.container.is_some_and(|at| region.contains(at));
            if self.options.dedicated.is_none()
                && let Some(p) = &self.player
            {
                out.observe(area, 0, p.bounds(), None)?;
                out.rider(0, self.riding);
                out.blocked |= self
                    .pending_vehicle
                    .is_some_and(|uuid| out.departing.contains(&uuid));
            }
        }
        if let Some(hook) = fishing::hook_in(&self.hook, dim) {
            out.observe(area, hook.id(), hook.bounds(), None)?;
            out.rider(hook.id(), hook.hooked_in());
        }
        if let Some(host) = &self.lan {
            account(host.hub.guests.as_slice().len())?;
            for guest in host.hub.guests.as_slice() {
                let play = host.play.get(&guest.conn);
                if let Some(hook) = play.and_then(|p| fishing::hook_in(&p.hook, dim)) {
                    out.observe(area, hook.id(), hook.bounds(), None)?;
                    out.rider(hook.id(), hook.hooked_in());
                }
                out.blocked |= guest
                    .camera_target
                    .is_some_and(|uuid| out.departing.contains(&uuid_ints(uuid)))
                    || guest
                        .saved_vehicle
                        .is_some_and(|uuid| out.departing.contains(&uuid));
                if guest.dimension != dim.id() {
                    continue;
                }
                out.observe(area, guest.entity_id as u32, guest.bounds(), None)?;
                out.rider(0, guest.vehicle);
                if let Some(menu) = &guest.menu {
                    account(menu.links.len())?;
                    let exposed = |at: super::Pos| {
                        region.contains(at)
                            || (at.1 == VEHICLE_KEY_Y && out.selected.contains_key(&(at.0 as u32)))
                    };
                    out.busy |= menu.pos.is_some_and(exposed)
                        || menu.links.iter().any(|&at| exposed(at))
                        || match menu.slots {
                            Slots::Block(at) => exposed(at),
                            Slots::Double(a, b) => exposed(a) || exposed(b),
                            _ => false,
                        };
                }
                out.busy |= host
                    .menus
                    .get(&guest.conn)
                    .and_then(|m| m.station.as_ref())
                    .is_some_and(|s| {
                        let [x, y, z] = s.pos;
                        region.contains((x, y, z))
                    })
                    || play
                        .and_then(|p| p.lectern.as_ref())
                        .is_some_and(|l| region.contains(l.key));
            }
        }
        Ok(out)
    }
}

#[derive(Default)]
pub(super) struct Travellers {
    ids: Vec<u32>,
    mobs: Vec<Mob>,
    items: Vec<ItemEntity>,
    boats: Vec<boats::Boat>,
    memory: Box<persist::EntityMemory>,
    portals: HashMap<u32, PortalState>,
    players: FxHashMap<u32, u32>,
    syncs: Vec<Holder>,
}

impl Occupants {
    pub(super) fn take(self, store: &mut Write<'_>) -> Travellers {
        let mut moved = Travellers::default();
        for &id in self.selected.keys() {
            store.memory.move_object_to(id, &mut moved.memory);
            if let Some(value) = store.memory.no_physics.remove(&id) {
                moved.memory.no_physics.insert(id, value);
            }
            if let Ok(i) = store.memory.live.binary_search_by_key(&id, |entry| entry.0) {
                moved.memory.live.push(store.memory.live.remove(i));
            }
            if let Some(state) = store.portals.remove(&id) {
                moved.portals.insert(id, state);
            }
            if let Some(conn) = store.mob_players.as_mut().and_then(|p| p.remove(&id)) {
                moved.players.insert(id, conn);
            }
            let holder = Holder::Entity(id);
            if store.world.attachment_syncs.remove(&holder) {
                moved.syncs.push(holder);
            }
            moved.ids.push(id);
        }
        // Remove in reverse, retaining the relative order within each list.
        macro_rules! take {
            ($list:ident) => {
                for i in (0..store.$list.len()).rev() {
                    if self.selected.contains_key(&store.$list[i].id) {
                        moved.$list.push(store.$list.remove_for_transfer(i));
                    }
                }
            };
        }
        take!(items);
        take!(mobs);
        take!(boats);
        moved
    }
}

impl Travellers {
    pub(super) fn install(
        mut self,
        game: &mut Game<'_>,
        dim: Dim,
        epoch: WorldEpoch,
        offset: BlockPos,
    ) {
        if self.ids.is_empty() {
            return;
        }
        let delta = Vec3::new(offset.x as f64, offset.y as f64, offset.z as f64);
        macro_rules! relocate {
            ($entity:ident) => {{
                $entity.position = $entity.position.add_vector(delta);
                $entity.previous = $entity.position;
                $entity.join = JoinSeq::UNJOINED;
                let id = $entity.id;
                game.rebind_transferred_entity_in(dim, epoch, id, $entity);
                let Vec3 { x, y, z } = $entity.position;
                game.native_lifecycle
                    .entity_sections
                    .transferred(epoch, dim.key(), id, [x, y, z]);
            }};
        }
        for item in &mut self.items {
            relocate!(item);
            item.section_order = 0;
            item.support.supporting_block = None;
            item.last_move = None;
            item.needs_sync = true;
        }
        for m in &mut self.mobs {
            relocate!(m);
            m.supporting = None;
            m.ai.nav.reset_for_level_change();
            m.sync_position = true;
            m.impulse_impact_pos = m.impulse_impact_pos.map(|pos| pos.add_vector(delta));
        }
        for b in &mut self.boats {
            relocate!(b);
            b.support.supporting_block = None;
            b.water_level += delta.y;
        }
        let mut store = game.write_region(dim);
        for id in self.ids {
            self.memory.move_object_to(id, store.memory);
        }
        store.memory.no_physics.extend(self.memory.no_physics);
        // As with portal arrivals, the original entity stays announced. A
        // fresh cancellable join after returning success could delete it.
        for mut entry in self.memory.live {
            entry.2 = true;
            let index = store.memory.live.partition_point(|other| other.0 < entry.0);
            store.memory.live.insert(index, entry);
        }
        store.portals.extend(self.portals);
        if let Some(players) = store.mob_players.take() {
            players.extend(self.players);
        }
        store.world.attachment_syncs.extend(self.syncs);
        for item in self.items.into_iter().rev() {
            store.items.push(item);
        }
        for mob in self.mobs.into_iter().rev() {
            store.mobs.push(mob);
        }
        for boat in self.boats.into_iter().rev() {
            store.boats.push(boat);
        }
    }
}

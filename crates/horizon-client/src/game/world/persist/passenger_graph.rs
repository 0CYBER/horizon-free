//! The ordered relationship shared by saved entity trees and live non-mob riders.
//! Creation, boarding, joining the level and saving are separate decisions.
use super::{Game, PassengerSlot, Tag, entity_nbt, write_attachments};
use crate::game::{commands::Target, native_entities::target_id};

impl Game<'_> {
    pub(in crate::game) fn rider_ids(&self) -> Vec<u32> {
        let mut ids = std::collections::HashSet::new();
        ids.extend(
            self.mob_objects()
                .filter_map(|m| m.extra.mount.map(|_| m.id)),
        );
        ids.extend(
            self.resident_entities
                .general
                .rows
                .iter()
                .filter_map(|r| r.mount.map(|_| r.id)),
        );
        ids.extend(
            self.persist
                .passenger_slots
                .values()
                .flatten()
                .filter_map(|slot| match slot {
                    PassengerSlot::Live(id) => Some(*id),
                    PassengerSlot::Saved(_) => None,
                }),
        );
        ids.into_iter().collect()
    }

    /// Object-backed vehicles load their entire ordered tree themselves.
    pub(super) fn take_unmodeled_passengers(&self, tag: &mut Tag, own_loader: bool) -> Option<Tag> {
        if own_loader {
            None
        } else {
            take_passengers(tag)
        }
    }
}

pub(super) fn take_passengers(tag: &mut Tag) -> Option<Tag> {
    take_riders(tag, "Passengers")
}

/// What `tag` has under `key`, one of the [`entity_nbt::rider_keys`].
pub(super) fn take_riders(tag: &mut Tag, key: &str) -> Option<Tag> {
    if let Tag::Compound(c) = tag {
        c.remove(&key.into())
    } else {
        None
    }
}

impl Game<'_> {
    pub(in crate::game) fn passenger_present(&self, id: u32) -> bool {
        self.level_entity(id as i32).is_some_and(|t| match t {
            Target::Mob(id) => match self.save_index() {
                Some(index) => index.has_live_mob(id),
                None => self
                    .mobs
                    .iter()
                    .any(|m| m.id == id && m.alive() && !m.removed),
            },
            _ => true,
        })
    }

    pub(in crate::game) fn passenger_object_present(&self, id: u32) -> bool {
        self.mob_object(id).is_some_and(|mob| !mob.removed)
            || self.boat_object(id).is_some()
            || self.cart_object(id).is_some()
            || self.passenger_present(id)
    }

    pub(in crate::game) fn passenger_object_vehicle(&self, id: u32) -> Option<u32> {
        if let Some(mob) = self.mob_object(id) {
            return (!mob.removed)
                .then_some(mob.extra.mount)
                .flatten()
                .filter(|vehicle| self.passenger_object_present(*vehicle));
        }
        if !self.passenger_object_present(id) {
            return None;
        }
        if !self.resident_entities.general.rows.is_empty()
            && matches!(self.level_entity(id as i32), Some(Target::General(_)))
        {
            return self
                .general_row(id)?
                .mount
                .filter(|&v| self.passenger_object_present(v));
        }
        if let Some(index) = self.save_index() {
            return index
                .slot_vehicles(id)
                .iter()
                .copied()
                .find(|&vehicle| self.passenger_object_present(vehicle));
        }
        // The slot test first: presence walks the level's mobs, boats and carts, so asking it of
        // every vehicle with riders made each lookup cost all vehicles times all entities.
        self.persist
            .passenger_slots
            .iter()
            .find_map(|(&vehicle, slots)| {
                (slots
                    .iter()
                    .any(|slot| matches!(slot, PassengerSlot::Live(rider) if *rider == id))
                    && self.passenger_object_present(vehicle))
                .then_some(vehicle)
            })
    }

    /// Public riding queries still exclude objects refused level residency.
    pub(in crate::game) fn passenger_vehicle(&self, id: u32) -> Option<u32> {
        self.passenger_present(id)
            .then(|| self.passenger_object_vehicle(id))
            .flatten()
    }

    /// The vehicle whose saved passenger slots hold `id`, with none of
    /// `passenger_vehicle`'s residency gates: the slot is the link
    /// `link_loaded_passenger` made, so a slot-linked boat, cart or primed
    /// TNT rides that vehicle even before residency publishes it.
    pub(in crate::game) fn slot_passenger_vehicle(&self, id: u32) -> Option<u32> {
        self.persist.passenger_slots.vehicle(id)
    }

    /// Whether a server's boat or cart rides something: such a vehicle rides through its slot only.
    pub(in crate::game) fn vehicle_rides(&self, id: u32) -> bool {
        self.remote.is_none()
            && self
                .slot_passenger_vehicle(id)
                .is_some_and(|vehicle| self.passenger_object_present(vehicle))
    }

    /// Merge fresh riders by boarding order only on mixed vehicles. The
    /// normal mob-only save keeps its indexed object walk.
    fn linked_passenger_ids(&self, vehicle: u32) -> Vec<u32> {
        if self.resident_entities.general.rows.is_empty()
            || self.general_riders(vehicle).next().is_none()
        {
            return self.mob_passenger_ids(vehicle);
        }
        self.seated_passengers(vehicle)
            .into_iter()
            .filter_map(|(_, id, player)| (!player).then_some(id))
            .collect()
    }

    /// One ordered relation for saving, transfer and resident tracking. A mob's
    /// mount is authoritative; object-memory-only riders follow the saved slots.
    pub(in crate::game) fn ordered_passenger_slots(&self, vehicle: u32) -> Vec<PassengerSlot> {
        let mut slots = Vec::new();
        let mut seen = std::collections::HashSet::new();
        if let Some(loaded) = self.persist.passenger_slots.get(&vehicle) {
            for slot in loaded {
                match slot {
                    PassengerSlot::Live(id)
                        if self.passenger_object_vehicle(*id) == Some(vehicle)
                            && seen.insert(*id) =>
                    {
                        slots.push(PassengerSlot::Live(*id));
                    }
                    PassengerSlot::Saved(tag) => slots.push(PassengerSlot::Saved(tag.clone())),
                    _ => {}
                }
            }
        }
        for id in self.linked_passenger_ids(vehicle) {
            if seen.insert(id) {
                slots.push(PassengerSlot::Live(id));
            }
        }
        slots
    }

    /// `put_mob_passengers` for a projectile whose hit lands after it has left
    /// the level's list (`Projectile.onHit` runs before the discard). Its
    /// vehicle no longer counts as present, so its riders are walked from the
    /// saved slots in boarding order, then the ones only the mount indexes
    /// know follow; each rider is written once.
    pub(in crate::game) fn put_landed_projectile_passengers(&mut self, tag: &mut Tag, id: u32) {
        if self.level_entity(id as i32).is_some() {
            self.put_mob_passengers(tag, id);
            return;
        }
        let mut seen = std::collections::HashSet::new();
        let mut slots = Vec::new();
        for slot in self
            .persist
            .passenger_slots
            .get(&id)
            .cloned()
            .unwrap_or_default()
        {
            match slot {
                PassengerSlot::Live(rider) => {
                    let aboard = self
                        .passenger_object_vehicle(rider)
                        .is_none_or(|vehicle| vehicle == id);
                    if aboard && seen.insert(rider) {
                        slots.push(PassengerSlot::Live(rider));
                    }
                }
                saved => slots.push(saved),
            }
        }
        for slot in self.ordered_passenger_slots(id) {
            if let PassengerSlot::Live(rider) = slot
                && seen.insert(rider)
            {
                slots.push(PassengerSlot::Live(rider));
            }
        }
        self.put_passenger_slots(tag, slots);
    }

    /// The part of [`Self::ordered_live_passengers`] that the passenger slots alone give.
    pub(in crate::game) fn slot_live_passengers(&self, vehicle: u32) -> Vec<u32> {
        let mut ids = Vec::new();
        if let Some(slots) = self.persist.passenger_slots.get(&vehicle) {
            for slot in slots {
                if let PassengerSlot::Live(id) = slot
                    && self.passenger_vehicle(*id) == Some(vehicle)
                    && !ids.contains(id)
                {
                    ids.push(*id);
                }
            }
        }
        ids
    }

    pub(in crate::game) fn ordered_live_passengers(&self, vehicle: u32) -> Vec<u32> {
        let mut ids = self.slot_live_passengers(vehicle);
        for id in self.linked_passenger_ids(vehicle) {
            if self.passenger_present(id) && !ids.contains(&id) {
                ids.push(id);
            }
        }
        ids
    }

    pub(in crate::game) fn unlink_passenger(&mut self, id: u32) {
        if let Some(stand) = self.armor_stands.iter_mut().find(|a| a.id == id) {
            stand.vehicle = None;
        }
        for slots in self.persist.passenger_slots.values_mut() {
            slots.retain(|s| !matches!(s, PassengerSlot::Live(rider) if *rider == id));
        }
    }

    /// Pinned EntityType: player has a null factory; FishingHook has a real
    /// factory, but its type cannot serialize. Registry authority stays shared.
    pub(in crate::game) fn passenger_creatable(&self, tag: &Tag) -> bool {
        entity_nbt::kind(tag).is_some_and(|kind| {
            kind != "minecraft:player"
                && (self.entity_type_exists(&kind)
                    || self.res.mob_types().contains_key(&kind)
                    || crate::game::general::general_type_catalog()
                        .slot(&kind)
                        .is_some())
        })
    }

    pub(in crate::game) fn saved_vehicle_accepts(&self, tag: &Tag) -> bool {
        entity_nbt::kind(tag).is_some_and(|kind| {
            kind != "minecraft:marker" && crate::game::spawner::entity_type_saves(&kind)
        })
    }

    pub(super) fn load_passengers(&mut self, vehicle: u32, passengers: Tag) {
        self.load_ordered_passengers(vehicle, passengers, Default::default());
    }

    pub(super) fn load_ordered_passengers(
        &mut self,
        vehicle: u32,
        passengers: Tag,
        data: entity_nbt::EntityData,
    ) {
        let Tag::List(list) = passengers else { return };
        let kind = if let Some(mob) = self.mob_object(vehicle) {
            mob.kind.id.to_string()
        } else if let Some(boat) = self.boat_object(vehicle) {
            boat.entity_type()
        } else if let Some(cart) = self.cart_object(vehicle) {
            cart.kind.id().to_owned()
        } else if let Some(target) = self.level_entity(vehicle as i32) {
            self.target_type(target)
        } else {
            return;
        };
        // Marker.couldAcceptPassenger refuses even forced boarding. A no-save
        // vehicle is refused on a server too. Its unlinked children never join.
        if kind == "minecraft:marker" || !crate::game::spawner::entity_type_saves(&kind) {
            return;
        }
        self.load_entity_types();
        let mut cursor = 0;
        for mut tag in list {
            // Reserve this entire source subtree before any filter. A skipped
            // rider must not lend its history to the next equal compound.
            let mut child_data = data.for_pending(&tag, &mut cursor);
            let Some(kind) = entity_nbt::kind(&tag) else {
                continue;
            };
            // A missing mod does not supply a factory. As for chunk roots,
            // keep its entire record opaque, subject to the quarantine bounds.
            if !self.passenger_creatable(&tag) {
                let payload = child_data.take_anonymous(&tag);
                if crate::game::general::quarantined_kind(&kind)
                    && let Some(at) = entity_nbt::position(&tag)
                    && !self.uuid_admission_refused(entity_nbt::uuid(&tag))
                    && self.general_quarantine_admits(&tag, &kind, at)
                    && let Some(id) = self.load_other(tag, &kind)
                {
                    self.attach_anonymous_data(id, payload);
                    self.link_loaded_passenger(id, vehicle);
                }
                continue;
            }
            // Whoever rode one that is in the level already rides `vehicle` itself.
            if let Some(rest) = self.rest_of_general_tree(&tag, &mut child_data) {
                log::warn!(
                    "loading the saved {kind} on a vehicle without those of it that are live"
                );
                self.load_ordered_passengers(vehicle, Tag::List(rest), child_data);
                continue;
            }
            let is_mob = self.res.mob_types().contains_key(&kind);
            if !is_mob && entity_nbt::uuid(&tag).is_some_and(|u| self.target_with_uuid(u).is_some())
            {
                // Non-mob disk duplicates retain their saved slot, not a new resident.
                self.persist
                    .passenger_slots
                    .entry(vehicle)
                    .or_default()
                    .push(PassengerSlot::Saved(tag));
                continue;
            }
            if tag.get("Pos").is_none()
                && let Tag::Compound(c) = &mut tag
            {
                c.insert("Pos".into(), Tag::List(vec![Tag::Double(0); 3]));
            }
            let Some(at) = entity_nbt::position(&tag) else {
                continue;
            };
            horizon_items::saved_items::drop_undecodable(
                &mut tag,
                &self.items().component_registry,
            );
            // The general codec validates and joins the entire subtree atomically.
            let children = if crate::game::general::general_type_catalog()
                .slot(&kind)
                .is_some()
            {
                None
            } else {
                take_passengers(&mut tag)
            };
            let payload = child_data.take_anonymous(&tag);
            let before = self.next_entity;
            let key = self.world.chunks.canonical(super::chunk_of(at));
            let uuid = entity_nbt::uuid(&tag);
            let unknown_before = self.persist.unknown.get(&key).map_or(0, Vec::len);
            if is_mob {
                self.load_mob(tag, Some(vehicle));
            } else if let Err(tag) = self.load_unlisted(key, &kind, uuid, tag)
                && let Err(tag) = self.load_listed(&kind, uuid, self.level.player_uuid, tag)
                // The missing-mod gate decides whether an unknown kind may be kept.
                && self.general_quarantine_admits(&tag, &kind, at)
            {
                self.load_other(tag, &kind);
            }
            let Some(id) =
                ((before + 1)..=self.next_entity).find(|id| self.passenger_object_present(*id))
            else {
                if let Some(unknown) = self.persist.unknown.get_mut(&key) {
                    unknown.truncate(unknown_before);
                }
                continue;
            };
            self.attach_anonymous_data(id, payload);
            self.link_loaded_passenger(id, vehicle);
            if let Some(children) = children {
                self.load_ordered_passengers(id, children, child_data);
            }
        }
    }

    pub(in crate::game) fn link_loaded_passenger(&mut self, id: u32, vehicle: u32) {
        self.unlink_passenger(id);
        let general = !self.resident_entities.general.rows.is_empty()
            && matches!(self.level_entity(id as i32), Some(Target::General(_)));
        if general {
            self.set_general_mount(id, vehicle, i64::from(id));
        }
        if let Some(m) = self.mob_object_mut(id) {
            m.extra.mount = Some(vehicle);
            m.extra.passenger = true;
            // The object id keeps load order, including refused resident copies.
            m.extra.vehicle_order = i64::from(m.id);
        }
        if let Some(a) = self.armor_stands.iter_mut().find(|a| a.id == id) {
            a.vehicle = Some(vehicle);
        }
        // `extra.rider` caches a mob controller, not an arbitrary entity.
        if self.mob_object(id).is_some()
            && self.mob_can_lead_seats(vehicle, i64::from(id))
            && let Some(m) = self.mob_object_mut(vehicle)
        {
            m.extra.rider.get_or_insert(id);
        }
        self.persist
            .passenger_slots
            .entry(vehicle)
            .or_default()
            .push(PassengerSlot::Live(id));
    }

    /// Entity.rideTick: non-mob carriers use the same position writer and
    /// attachment authority as existing riders. Walk parents before children.
    pub(in crate::game) fn position_saved_passengers(&mut self) {
        let mut riders: Vec<u32> = self
            .persist
            .passenger_slots
            .values()
            .flatten()
            .filter_map(|slot| match slot {
                PassengerSlot::Live(id) => Some(*id),
                _ => None,
            })
            .collect();
        if riders.is_empty() {
            return;
        }
        riders.sort_unstable();
        riders.dedup();
        // The same freeze as `position_riders`, for the saved tree: a mob
        // passenger of a lazy vehicle (or below one) keeps its place until
        // the vehicle ticks again.
        let lazy = self.lazy_vehicle_passengers(&self.creatures.ticked);
        let entity_ticking = self.entity_ticking_area();
        let mut depths = std::collections::HashMap::new();
        riders.retain(|id| {
            if lazy.contains(id) {
                return false;
            }
            let mut path = vec![*id];
            let mut next = self.passenger_vehicle(*id);
            while let Some(parent) = next {
                if path.contains(&parent) {
                    break;
                }
                // ServerLevel.tickPassenger: only a ticked vehicle's riders
                // ride-tick, and a retained off-level root never ticks, so
                // nothing below it is seated again.
                if self.persist.off_level.contains_key(&parent)
                    || self
                        .mob_object(parent)
                        .is_some_and(|mob| self.mob_vehicle_is_lazy(mob, &lazy, &entity_ticking))
                    || !self.passenger_vehicle_ticked(parent)
                {
                    return false;
                }
                path.push(parent);
                next = self.passenger_vehicle(parent);
            }
            depths.insert(*id, path.len());
            true
        });
        riders.sort_by_key(|id| depths[id]);
        let mut moved = std::collections::HashSet::new();
        let index: std::collections::HashMap<u32, usize> = self
            .mobs
            .iter()
            .enumerate()
            .map(|(i, m)| (m.id, i))
            .collect();
        for id in riders {
            let Some(parent) = self.passenger_vehicle(id) else {
                self.unlink_passenger(id);
                continue;
            };
            if let Some(&i) = index.get(&id) {
                // Parents that this pass moved need the specialized seat update. A rider
                // mounted during the live pass is already seated, so repeating it would
                // apply boat rotation twice.
                let parent_moved = moved.contains(&parent);
                self.position_saved_mob_rider(i, &index, parent_moved);
                moved.insert(id);
                continue;
            }
            let Some(target) = self.level_entity(id as i32) else {
                continue;
            };
            if matches!(target, Target::General(_)) {
                // The general ride tick owns mixed-family seat placement.
                continue;
            }
            let seat = self.passenger_riding_position(parent, None, None, &index);
            if let Some(at) = seat {
                self.place_saved_passenger(
                    target,
                    horizon_core::geometry::Vec3::new(at.x, at.y, at.z),
                );
                moved.insert(id);
            }
        }
    }

    /// `ServerLevel.tickPassenger` seats a passenger only after its vehicle
    /// has had its own tick. Loading or retaining a tree must leave the saved
    /// position alone until that boundary, including for boats and minecarts.
    fn passenger_vehicle_ticked(&self, id: u32) -> bool {
        if self.mob_object(id).is_some() {
            return self.creatures.ticked.contains(&id);
        }
        if let Some(boat) = self.boat_object(id) {
            return boat.last_tick == Some(self.ticks);
        }
        if let Some(cart) = self.cart_object(id) {
            return cart.last_tick == Some(self.ticks);
        }
        // General entities and the local player have their own tick paths.
        // Their existing seating path remains authoritative.
        true
    }

    /// Entity.positionRider's MoveFunction is setPos, not a teleport: no
    /// teleport hook, player transition or recursively repeated displacement.
    pub(in crate::game) fn place_saved_passenger(
        &mut self,
        target: Target,
        at: horizon_core::geometry::Vec3,
    ) {
        use crate::game::entity::{Entity, with_entity_mut};
        let Some(id) = target_id(target) else { return };
        for handle in self.entity_handles() {
            with_entity_mut!(self, handle, entity => {
                if entity.id() == id {
                    entity.set_position(at);
                    // These start their riding tick from rest and keep the motion it leaves.
                    if !matches!(
                        target,
                        Target::Stand(_) | Target::Boat(_) | Target::Cart(_)
                    ) {
                        *entity.velocity_mut() = horizon_core::geometry::Vec3::ZERO;
                    }
                }
            });
        }
        match target {
            Target::Other(id) => {
                if let Some(i) = self.others.iter().position(|e| e.id == id) {
                    self.others.update(i, |e| e.position = at);
                }
            }
            // BlockAttachedEntity.setPos floors the anchor then recalculates
            // the bounding-box centre; it does not retain the requested point.
            Target::Frame(id) => {
                if let Some(e) = self.item_frames.iter_mut().find(|e| e.id == id) {
                    e.pos = [
                        at.x.floor() as i32,
                        at.y.floor() as i32,
                        at.z.floor() as i32,
                    ];
                }
            }
            Target::Painting(id) => {
                if let Some(e) = self.paintings.iter_mut().find(|e| e.id == id) {
                    e.pos = [
                        at.x.floor() as i32,
                        at.y.floor() as i32,
                        at.z.floor() as i32,
                    ];
                }
            }
            Target::Fangs(id) => {
                if let Some(i) = self.fangs.list.iter().position(|e| e.id == id) {
                    self.fangs.list.update(i, |e| e.pos = [at.x, at.y, at.z]);
                }
            }
            Target::Crystal(id) => {
                if let Some(e) = self.crystals.iter_mut().find(|e| e.id == id) {
                    e.position = at;
                }
            }
            Target::Dragon(id) => {
                if let Some(e) = self.dragon.get_mut(id) {
                    e.position = at;
                }
            }
            Target::Cushion(id) => {
                if let Some(e) = self.cushions.iter_mut().find(|e| e.id == id) {
                    e.position = at;
                }
            }
            Target::Spawner(id) => {
                if let Some(i) = self.ominous_spawners.iter().position(|e| e.id == id) {
                    self.ominous_spawners
                        .update(i, |e| e.position = [at.x, at.y, at.z]);
                }
            }
            Target::Cloud(id) => {
                if let Some(i) = self.breath_clouds.iter().position(|e| e.id == id) {
                    self.breath_clouds.update(i, |e| e.at = [at.x, at.y, at.z]);
                }
            }
            _ => {}
        }
    }

    pub(in crate::game) fn passenger_tree(&self, root: u32) -> Vec<u32> {
        let mut tree = vec![root];
        let mut cursor = 0;
        while cursor < tree.len() {
            let vehicle = tree[cursor];
            if let Some(slots) = self.persist.passenger_slots.get(&vehicle) {
                for slot in slots {
                    if let PassengerSlot::Live(id) = slot
                        && self.passenger_object_vehicle(*id) == Some(vehicle)
                        && !tree.contains(id)
                    {
                        tree.push(*id);
                    }
                }
            }
            for id in self.linked_passenger_ids(vehicle) {
                if !tree.contains(&id) {
                    tree.push(id);
                }
            }
            cursor += 1;
        }
        tree
    }

    /// Remove a saved subtree without running death/loot adapters. The typed
    /// entity walk supplies listed kinds; the existing off-walk carriers leave too.
    pub(super) fn discard_passenger_entities(&mut self, gone: &[u32]) {
        self.take_passenger_entities(gone, false);
    }
    pub(in crate::game) fn take_passenger_entities(&mut self, gone: &[u32], travelling: bool) {
        use crate::game::entity::{Entity, with_entity};
        for handle in self.entity_handles_rev() {
            if with_entity!(self, handle, entity => gone.contains(&entity.id())) {
                self.discard_entity(handle);
            }
        }
        self.item_frames.retain(|e| !gone.contains(&e.id));
        self.paintings.retain(|e| !gone.contains(&e.id));
        self.others.retain(|e| !gone.contains(&e.id));
        self.cushions.retain(|e| !gone.contains(&e.id));
        self.fangs.list.retain(|e| !gone.contains(&e.id));
        self.crystals.retain(|e| !gone.contains(&e.id));
        self.breath_clouds.retain(|e| !gone.contains(&e.id));
        self.ominous_spawners.retain(|e| !gone.contains(&e.id));
        let dragon_ids: Vec<_> = self
            .dragon
            .iter()
            .filter(|dragon| gone.contains(&dragon.id))
            .map(|dragon| dragon.id)
            .collect();
        for id in dragon_ids {
            self.remove_resident_dragon(id);
        }
        for &id in gone {
            self.release_vehicle_container(id);
            self.unlink_passenger(id);
            self.persist.passenger_slots.remove(&id);
            if travelling {
                self.detach_entity(id);
            } else {
                self.forget_entity(id);
            }
        }
    }

    pub(super) fn saved_passenger_body(&mut self, id: u32) -> Option<Tag> {
        if self.persist.off_level.contains_key(&id)
            && (self.boat_object(id).is_some() || self.cart_object(id).is_some())
        {
            return self.vehicle_tree_nbt(id);
        }
        let target = self.level_entity(id as i32)?;
        if !self.passenger_present(id)
            || !crate::game::spawner::entity_type_saves(&self.target_type(target))
        {
            return None;
        }
        if matches!(target, Target::Other(_))
            && let Some(raw) = self.persist.raw.get(&id)
            && entity_nbt::kind(raw).is_some_and(|k| crate::game::general::quarantined_kind(&k))
        {
            return Some(raw.clone());
        }
        let mut tag = self.command_target_nbt(target)?;
        write_attachments(&mut tag, id, &self.entity_attachments);
        Some(tag)
    }

    pub(super) fn saved_entity_is_root(&self, tag: &Tag) -> bool {
        if entity_nbt::kind(tag).is_some_and(|k| !crate::game::spawner::entity_type_saves(&k)) {
            return false;
        }
        let id = entity_nbt::uuid(tag)
            .and_then(|u| self.target_with_uuid(u))
            .and_then(target_id);
        // An entity a mod kept out of the saves (`entity_set_saved`) is not written.
        id.is_none_or(|id| {
            !self.persist.unsaved.contains(&id) && self.save_vehicle_of(id).is_none()
        })
    }
}

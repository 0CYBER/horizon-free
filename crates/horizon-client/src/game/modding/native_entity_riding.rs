//! Vehicles and passengers for native mods, through an `EntityRef`
//! (docs/modding/src/how-to/native-mods.md, "Entity and level handles", #7387): what an entity
//! rides, who rides it, getting off, and who holds its lead. Players ride
//! boats, minecarts and mounts; mobs ride mobs, boats and minecarts. Vehicle,
//! passenger and root queries answer on both sides; other reads return `None`
//! for a stale handle or on a client.
use super::{Game, commands::Target, mounts::steering_item};
use horizon_client::{
    lan::playerdata::ints_uuid,
    mobs::{Mob, Species, equine, happy_ghast, leash::Holder, nautilus},
};
use mod_api::{EntityRef, LeashDistanceError, LeashHolder, LivingRef};

impl Game<'_> {
    /// The dismount search with a vehicle or passenger lent out of `self.mobs`.
    pub(super) fn scoped_mob_dismount_location(
        &self,
        vehicle: Option<&Mob>,
        vehicle_id: u32,
        rider: Option<&Mob>,
        passenger: EntityRef,
    ) -> Option<[f64; 3]> {
        let at = if let Some(rider) = rider {
            if let Some(boat) = self.boats.iter().find(|boat| boat.id == vehicle_id) {
                Some(self.boat_mob_dismount(boat, rider))
            } else if let Some(mount) = vehicle {
                Some(self.mount_mob_dismount(mount, rider).0)
            } else {
                self.cart_dismount_mob(vehicle_id, rider)
            }
        } else if let Some(mount) = vehicle {
            match self.native_entity_target(passenger)? {
                Target::Player => {
                    Some(self.player_dismount_from_lent_mob(mount, self.yaw, self.player.as_ref()?))
                }
                Target::Guest(conn) => {
                    let guest = self.command_guest(conn)?;
                    Some(self.player_dismount_from_lent_mob(
                        mount,
                        guest.yaw,
                        guest.motion.as_deref()?,
                    ))
                }
                _ => None,
            }
        } else {
            let vehicle = self.entity(vehicle_id)?;
            return self.entity_dismount_location(vehicle, LivingRef::new(passenger));
        };
        if let Some(at) = at {
            return Some([at.x, at.y, at.z]);
        }
        let vehicle = self.entity(vehicle_id)?;
        let [x, _, z] = self.entity_position(vehicle)?;
        let [_, [_, top, _]] = self.entity_bounding_box(vehicle)?;
        Some([x, top, z])
    }

    /// The id of the entity `t` rides, if it rides one.
    pub(super) fn native_vehicle_id(&self, t: Target) -> Option<u32> {
        match t {
            Target::Player => self.riding,
            Target::Guest(conn) => self.command_guest(conn)?.vehicle,
            Target::Mob(id) => self.mob_object(id).filter(|m| !m.removed)?.extra.mount,
            Target::General(id) => self
                .general_row(id)
                .filter(|_| !self.target_removed(&t))
                .and_then(|row| row.mount),
            Target::Stand(id) => {
                let stand = self.armor_stands.iter().find(|stand| stand.id == id)?;
                stand.vehicle
            }
            _ => None,
        }
    }
    /// The entity's vehicle as a handle, if it rides one in this level.
    fn native_vehicle(&self, entity: EntityRef) -> Option<Option<EntityRef>> {
        let t = self.native_entity_target(entity)?;
        Some(self.native_vehicle_id(t).and_then(|v| self.entity(v)))
    }
    /// Whether `entity` resolves to a live entity in the current client level,
    /// matching `Game::entity` (local player, dragon parts, tracked entities).
    fn client_entity_exists(&self, entity: EntityRef) -> bool {
        self.native_client_entity_target(entity).is_some()
            || self.native_client_tracked(entity).is_some()
    }

    /// Direct vehicle id of a live client entity, ignoring stale, dragon-part,
    /// and self-referential links.
    fn client_direct_vehicle_id(&self, entity_id: u32) -> Option<u32> {
        let remote = self.remote.as_ref().filter(|remote| remote.logged_in)?;
        let id = i32::try_from(entity_id).ok()?;
        if self.level_dragon_part(entity_id).is_some() {
            return None;
        }
        let vehicle_id = if id == remote.entity_id {
            self.riding
        } else {
            remote
                .passenger_vehicles
                .get(&entity_id)
                .map(|seat| seat.vehicle)
        }?;
        if vehicle_id == entity_id || self.level_dragon_part(vehicle_id).is_some() {
            return None;
        }
        self.entity(vehicle_id).map(EntityRef::id)
    }

    /// Walk applied client parent links to the root vehicle, returning `None` on a cycle.
    fn client_root_vehicle_id(&self, entity_id: u32) -> Option<u32> {
        let mut slow = entity_id;
        let mut fast = entity_id;
        loop {
            let Some(next) = self.client_direct_vehicle_id(fast) else {
                return Some(fast);
            };
            if let Some(next2) = self.client_direct_vehicle_id(next) {
                fast = next2;
                slow = self.client_direct_vehicle_id(slow)?;
                if slow == fast {
                    return None;
                }
            } else {
                return Some(next);
            }
        }
    }

    /// What the entity rides (`Entity.getVehicle`): `None` when it rides
    /// nothing, its actual vehicle is off-level, or the input handle is stale.
    /// Client-side reads use applied passenger packets and the local player's ride.
    pub(super) fn entity_vehicle(&self, entity: EntityRef) -> Option<EntityRef> {
        if !self.is_logical_server() {
            if !self.client_entity_exists(entity) {
                return None;
            }
            return self
                .client_direct_vehicle_id(entity.id())
                .and_then(|vehicle_id| self.entity(vehicle_id));
        }
        self.native_vehicle(entity).flatten()
    }
    /// Whether the entity rides another object, including a retained off-level vehicle
    /// on the server. On a client, reads applied `SetPassengers` relationships.
    pub(super) fn entity_is_passenger(&self, entity: EntityRef) -> Option<bool> {
        if !self.is_logical_server() {
            if !self.client_entity_exists(entity) {
                return None;
            }
            return Some(self.client_direct_vehicle_id(entity.id()).is_some());
        }
        Some(
            self.native_vehicle_id(self.native_entity_target(entity)?)
                .is_some(),
        )
    }
    /// The lowest vehicle under the entity (`Entity.getRootVehicle`): the
    /// entity itself when it rides nothing. Off-level intermediaries are traversed on
    /// the server; an off-level root or a cycle returns no handle, never a descendant substitute.
    pub(super) fn entity_root_vehicle(&self, entity: EntityRef) -> Option<EntityRef> {
        if !self.is_logical_server() {
            if !self.client_entity_exists(entity) {
                return None;
            }
            let root = self.client_root_vehicle_id(entity.id())?;
            return self.entity(root);
        }
        let target = self.native_entity_target(entity)?;
        self.entity(self.native_root_vehicle_id(entity.id(), target)?)
    }

    /// Follow full object links, returning no root for a cycle. Only mobs and
    /// general rows can be intermediate vehicles. Their counts plus the
    /// non-Mob endpoints bounds the walk without truncating valid trees or
    /// allocating a visited set.
    pub(super) fn native_root_vehicle_id(&self, id: u32, target: Target) -> Option<u32> {
        let mut root = id;
        let mut next = self.native_vehicle_id(target);
        for _ in 0..=self.mobs.len()
            + self.resident_entities.general.rows.len()
            + self.persist.off_level.len()
            + 1
        {
            let Some(vehicle) = next else {
                return Some(root);
            };
            root = vehicle;
            next = self
                .native_vehicle_id(Target::Mob(vehicle))
                .or_else(|| self.native_vehicle_id(Target::General(vehicle)))
                .or_else(|| self.native_vehicle_id(Target::Stand(vehicle)));
        }
        None
    }
    /// A live portal root carries a direct or indirect mount through complete objects.
    pub(super) fn vehicle_tree_contains_mount(&self, root: u32, mount: u32) -> bool {
        self.entity(root).is_some()
            && (self.mob_object(mount).is_some_and(|mob| !mob.removed)
                || self.entity(mount).is_some())
            && self.native_root_vehicle_id(mount, Target::Mob(mount)) == Some(root)
    }

    /// The entities riding this one (`Entity.getPassengers`), in `addPassenger`'s order
    /// on the server or packet order on a client.
    pub(super) fn entity_passengers(&self, entity: EntityRef) -> Option<Vec<EntityRef>> {
        if !self.is_logical_server() {
            if !self.client_entity_exists(entity) {
                return None;
            }
            if self.level_dragon_part(entity.id()).is_some() {
                return Some(Vec::new());
            }
            let remote = self.remote.as_ref().filter(|remote| remote.logged_in)?;
            let vehicle_id = entity.id();
            let me = u32::try_from(remote.entity_id).ok();
            let mut seated: Vec<(usize, u32, EntityRef)> = remote
                .passenger_vehicles
                .iter()
                .filter_map(|(&passenger_id, &seat)| {
                    if seat.vehicle != vehicle_id
                        || passenger_id == vehicle_id
                        || self.level_dragon_part(passenger_id).is_some()
                    {
                        return None;
                    }
                    if me == Some(passenger_id) && self.riding != Some(vehicle_id) {
                        return None;
                    }
                    let handle = self.entity(passenger_id)?;
                    Some((seat.index, passenger_id, handle))
                })
                .collect();
            seated.sort_unstable_by_key(|&(index, id, _)| (index, id));
            return Some(seated.into_iter().map(|(_, _, handle)| handle).collect());
        }
        self.native_entity_target(entity)?;
        let seats = self.seated_passengers(entity.id()).into_iter();
        Some(seats.filter_map(|(_, id, _)| self.entity(id)).collect())
    }
    /// Whether any object rides the entity, including retained off-level passengers
    /// on the server. On a client, reads applied `SetPassengers` relationships.
    pub(super) fn entity_is_vehicle(&self, entity: EntityRef) -> Option<bool> {
        if !self.is_logical_server() {
            if !self.client_entity_exists(entity) {
                return None;
            }
            if self.level_dragon_part(entity.id()).is_some() {
                return Some(false);
            }
            let remote = self.remote.as_ref().filter(|remote| remote.logged_in)?;
            let vehicle_id = entity.id();
            let me = u32::try_from(remote.entity_id).ok();
            let has_passenger = remote
                .passenger_vehicles
                .iter()
                .any(|(&passenger_id, &seat)| {
                    seat.vehicle == vehicle_id
                        && passenger_id != vehicle_id
                        && self.level_dragon_part(passenger_id).is_none()
                        && (me != Some(passenger_id) || self.riding == Some(vehicle_id))
                        && self.entity(passenger_id).is_some()
                });
            return Some(has_passenger);
        }
        self.native_entity_target(entity)?;
        Some(self.seat_counts(entity.id()).0 != 0)
    }
    /// Every entity riding this one, at any depth (`Entity.getIndirectPassengers`): each
    /// passenger in boarding order, followed by those riding it. Traverse off-level
    /// intermediaries but return only resident handles.
    pub(super) fn entity_indirect_passengers(&self, entity: EntityRef) -> Option<Vec<EntityRef>> {
        self.native_entity_target(entity)?;
        let mut all: Vec<EntityRef> = Vec::new();
        // This vector allocates only when a retained, unrepresentable object is
        // actually encountered; ordinary resident-only trees keep two buffers.
        let mut visited_off_level = Vec::new();
        let mut next: Vec<u32> = self
            .seated_passengers(entity.id())
            .into_iter()
            .rev()
            .map(|(_, id, _)| id)
            .collect();
        while let Some(passenger) = next.pop() {
            if passenger == entity.id()
                || all.iter().any(|r| r.id() == passenger)
                || visited_off_level.contains(&passenger)
            {
                continue;
            }
            if let Some(handle) = self.entity(passenger) {
                all.push(handle);
            } else {
                visited_off_level.push(passenger);
            }
            next.extend(
                self.seated_passengers(passenger)
                    .into_iter()
                    .rev()
                    .map(|(_, id, _)| id),
            );
        }
        Some(all)
    }
    /// Whether the player `t` holds the stick that steers `species` in either hand.
    fn native_player_steers(&self, species: Species, t: Target) -> bool {
        let (main, offhand) = match t {
            Target::Player => (self.held(), self.offhand.as_ref()),
            Target::Guest(conn) => {
                let Some(guest) = self.command_guest(conn) else {
                    return false;
                };
                (
                    guest.inventory.get(guest.selected).and_then(Option::as_ref),
                    guest.offhand.as_ref(),
                )
            }
            _ => return false,
        };
        steering_item(
            species,
            main.map(|s| s.item.as_ref()),
            offhand.map(|s| s.item.as_ref()),
        )
    }
    /// The overrides of `getControllingPassenger` on `mob`: whether the player `rider`, its
    /// first passenger, steers it.
    pub(super) fn native_player_controls(&self, mob: &Mob, rider: Target) -> bool {
        let species = mob.species();
        match species {
            Species::Pig | Species::Strider => {
                mob.extra.saddled() && self.native_player_steers(species, rider)
            }
            Species::HappyGhast => {
                happy_ghast::wearing_harness(mob) && !happy_ghast::on_still_timeout(mob)
            }
            s if equine::is_equine(s) || nautilus::is_nautilus(s) => mob.extra.saddled(),
            _ => false,
        }
    }
    /// The first passenger, when it steers the entity (`Entity.getControllingPassenger`): a
    /// player in a boat, a player on a mount that is ready for one, or a mob on a mob with AI
    /// unless `#non_controlling_rider` names it. `None` when nothing steers it, or for a stale
    /// handle.
    pub(super) fn entity_controlling_passenger(&self, entity: EntityRef) -> Option<LivingRef> {
        let vehicle = self.native_entity_target(entity)?;
        let first_id = self.seated_passengers(entity.id()).first()?.1;
        let first = self.entity(first_id)?;
        let rider = self.native_entity_target(first)?;
        let is_player = matches!(rider, Target::Player | Target::Guest(_));
        match vehicle {
            Target::Boat(_) if is_player => Some(LivingRef::new(first)),
            Target::Mob(id) => {
                let mob = self.mobs.iter().find(|m| m.id == id)?;
                if is_player {
                    return self
                        .native_player_controls(mob, rider)
                        .then(|| LivingRef::new(first));
                }
                let rider = self.mobs.iter().find(|m| m.id == first.id())?;
                let tagged = self.entity_type_is("minecraft:non_controlling_rider", &rider.kind.id);
                (!mob.no_ai && !tagged).then(|| LivingRef::new(first))
            }
            _ => None,
        }
    }
    /// Whether both entities share a root vehicle (`Entity.isPassengerOfSameVehicle`): true for
    /// an entity and itself, false for two entities riding nothing. `None` for a stale handle.
    pub(super) fn entity_is_passenger_of_same_vehicle(
        &self,
        entity: EntityRef,
        other: EntityRef,
    ) -> Option<bool> {
        let target = self.native_entity_target(entity)?;
        let other_target = self.native_entity_target(other)?;
        Some(
            self.native_root_vehicle_id(entity.id(), target)?
                == self.native_root_vehicle_id(other.id(), other_target)?,
        )
    }
    /// Where getting off this vehicle puts `passenger` as it stands now, riding it or not. This
    /// is the game's own placement, from the code `stop_riding` runs, so it can differ from
    /// `Entity.getDismountLocationForPassenger`. A player leaves a boat ahead of them or on top
    /// of it, a cart beside or on top of it, a strider by vanilla's search, a happy ghast on
    /// top, and any other mob beside or on top of it. A mob leaves a boat as a player does, a
    /// cart by vanilla's search, a horse, camel, llama or strider by the vehicle's own
    /// search, any other animal beside it, and any other mob on top. Nothing rides anything
    /// else, so there it is the top of the box. Reads only: no `mob_ride` or dismount veto is asked and
    /// the passenger's pose stays. `None` for a stale handle, a passenger other than a player
    /// or a mob, a player with no motion state, or a vehicle whose box Horizon does not keep.
    pub(super) fn entity_dismount_location(
        &self,
        vehicle: EntityRef,
        passenger: LivingRef,
    ) -> Option<[f64; 3]> {
        self.native_entity_target(vehicle)?;
        let id = vehicle.id();
        let at = match self.native_entity_target(passenger.entity())? {
            Target::Mob(rider) => self.mob_dismount_point(id, rider),
            Target::Player => self.player_dismount_point(id, self.yaw, self.player.as_ref()?),
            Target::Guest(conn) => {
                let guest = self.command_guest(conn)?;
                self.player_dismount_point(id, guest.yaw, guest.motion.as_deref()?)
            }
            _ => return None,
        };
        if let Some(at) = at {
            return Some([at.x, at.y, at.z]);
        }
        let [x, _, z] = self.entity_position(vehicle)?;
        let [_, [_, top, _]] = self.entity_bounding_box(vehicle)?;
        Some([x, top, z])
    }
    /// A lead's live holder as a handle: `None` when it is out of reach.
    fn native_leash_holder(
        &self,
        holder: Option<Holder>,
        player: Option<[i32; 4]>,
    ) -> Option<LeashHolder> {
        Some(match holder {
            None => LeashHolder::Unleashed,
            Some(Holder::Knot(pos)) => LeashHolder::Knot(pos),
            Some(Holder::Mob(id)) => {
                let entity = self.entity(id)?;
                if !matches!(self.native_entity_target(entity), Some(Target::Mob(_))) {
                    return None;
                }
                LeashHolder::Entity(entity)
            }
            Some(Holder::Boat(id)) => {
                let entity = self.entity(id)?;
                if !matches!(self.native_entity_target(entity), Some(Target::Boat(_))) {
                    return None;
                }
                LeashHolder::Entity(entity)
            }
            Some(Holder::Player) => LeashHolder::Entity(self.player(ints_uuid(player?))?.entity()),
        })
    }
    /// The live holder of a mob's or boat's lead (`Leashable.getLeashHolder`), or `Unleashed`
    /// when no lead exists. `None` means an entity that takes no lead, or that the entity,
    /// holder or saved holder is unavailable, stale or in a parked level. Does not load a level.
    pub(super) fn entity_leash_holder(&self, entity: EntityRef) -> Option<LeashHolder> {
        match self.native_entity_target(entity)? {
            Target::Mob(id) => {
                let mob = self.mobs.iter().find(|m| m.id == id)?;
                if mob.extra.leash_pending.is_some() {
                    return None;
                }
                self.native_leash_holder(mob.extra.leash, mob.extra.leash_player)
            }
            Target::Boat(id) => {
                let boat = self.boats.iter().find(|b| b.id == id)?;
                if boat.leash_pending.is_some() {
                    return None;
                }
                self.native_leash_holder(boat.leash, self.boat_leash_player(boat))
            }
            _ => None,
        }
    }
    /// Gives the holder the mob's or boat's lead (`Leashable.setLeashedTo`): the entity lets go
    /// of any other holder and gets off its vehicle, where a mod's `mob_ride` lets it. As
    /// there, neither `canBeLeashed` nor the distance is asked: a holder too far away snaps
    /// the lead on the next tick. False for a stale handle, the entity itself, a holder other
    /// than a player, mob or boat, or an entity that takes no lead.
    pub(super) fn entity_leash_to(&mut self, entity: EntityRef, holder: EntityRef) -> bool {
        let (Some(target), Some(by)) = (
            self.native_entity_target(entity),
            self.native_entity_target(holder),
        ) else {
            return false;
        };
        if entity == holder {
            return false;
        }
        let (holder, player) = match by {
            Target::Mob(id) => (Holder::Mob(id), None),
            Target::Boat(id) => (Holder::Boat(id), None),
            Target::Player | Target::Guest(_) => match self.native_player_facts(by) {
                Some(facts) => (Holder::Player, Some(facts.uuid)),
                None => return false,
            },
            _ => return false,
        };
        self.native_set_leash(entity, target, holder, player)
    }

    /// Set the distances on the entity so a change of holder leaves them alone.
    pub(super) fn entity_set_leash_distance(
        &mut self,
        entity: EntityRef,
        distances: Option<(f64, f64)>,
    ) -> Result<(), LeashDistanceError> {
        use LeashDistanceError::{InvalidDistance, SnapBeforeElastic, Stale, UnsupportedEntity};
        use horizon_client::mobs::{behaviour_flags::range_accepted, leash::Distances};

        let target = self.native_entity_target(entity).ok_or(Stale)?;
        let distances = match distances {
            Some((elastic, snap)) => {
                if !range_accepted(elastic) || !range_accepted(snap) {
                    return Err(InvalidDistance);
                }
                if snap < elastic {
                    return Err(SnapBeforeElastic);
                }
                Some(Distances { elastic, snap })
            }
            None => None,
        };
        match target {
            Target::Mob(id) => {
                let mob = self
                    .mobs
                    .iter_mut()
                    .find(|m| m.id == id && !m.removed)
                    .ok_or(Stale)?;
                mob.extra.leash_distances = distances.map(std::sync::Arc::new);
            }
            Target::Boat(id) => {
                let i = self
                    .boats
                    .iter()
                    .position(|boat| boat.id == id)
                    .ok_or(Stale)?;
                self.boats.update(i, |b| {
                    b.leash_distances = distances.unwrap_or(Distances::DEFAULT)
                });
            }
            _ => return Err(UnsupportedEntity),
        }
        Ok(())
    }

    /// Ties the mob's or boat's lead to the fence at `pos`, as `entity_leash_to` does to
    /// an entity; the knot is there while a lead hangs on it. False for a stale handle, an
    /// entity that takes no lead, or no fence at `pos`.
    pub(super) fn entity_leash_to_knot(&mut self, entity: EntityRef, pos: [i32; 3]) -> bool {
        let Some(target) = self.native_entity_target(entity) else {
            return false;
        };
        let block = self
            .res
            .facts()
            .get(self.world.block(pos[0], pos[1], pos[2]));
        if !self.named_block_in_tag("minecraft:fences", &block.name) {
            return false;
        }
        self.native_set_leash(entity, target, Holder::Knot(pos), None)
    }
    /// `Leashable.setLeashedTo` from a handle: the lead first, then off the vehicle.
    /// `set_leash` already asks once for a mob (its `stopRiding`): a listener
    /// that cancels that one attempt must not be asked again here, so the
    /// extra attempt survives only for a boat, whose path makes none.
    fn native_set_leash(
        &mut self,
        entity: EntityRef,
        target: Target,
        holder: Holder,
        player: Option<[i32; 4]>,
    ) -> bool {
        let leashed = self.set_leash(target, holder, player);
        if leashed && matches!(target, Target::Boat(_)) {
            self.entity_stop_riding(entity);
        }
        leashed
    }
    /// Takes the lead off a mob or boat: the lead falls as an item with `drop_lead`
    /// (`Leashable.dropLeash`), and is gone without it (`removeLeash`). A mob's removal is heard
    /// by `entity_unleash`. False when no holder has the lead, for a stale handle, or for an
    /// entity that takes no lead. A holder still unresolved from a save is left alone.
    pub(super) fn entity_detach_leash(&mut self, entity: EntityRef, drop_lead: bool) -> bool {
        self.native_entity_target(entity)
            .is_some_and(|target| self.detach_leash(target, drop_lead))
    }
    /// Attempts one mount, shared by handle writes and the ride command.
    pub(super) fn start_riding_target(
        &mut self,
        rider: Target,
        vehicle: Target,
        force: bool,
    ) -> bool {
        if let Target::Guest(conn) = rider {
            if self
                .command_guest(conn)
                .is_none_or(|guest| guest.dimension != self.dim.id())
            {
                return false;
            }
            return self
                .for_player(rider, |game| {
                    game.start_riding_target(Target::Player, vehicle, force)
                })
                .unwrap_or(false);
        }
        let Some(vehicle_id) = self.native_riding_preconditions(rider, vehicle, force) else {
            return false;
        };
        let previous_vehicle = self.native_vehicle_id(rider);
        let allowed = match rider {
            Target::Player => self.native_may_board(vehicle_id),
            Target::Mob(id) | Target::General(id) => self.native_mob_may_ride(id, vehicle_id, true),
            _ => false,
        };
        if !allowed
            || self.native_vehicle_id(rider) != previous_vehicle
            || self
                .native_riding_preconditions(rider, vehicle, force)
                .is_none()
        {
            return false;
        }
        if let Some(previous) = previous_vehicle {
            match rider {
                Target::Player => self.stop_riding(),
                Target::General(id) => {
                    // Only an explicit callback reparent may complete an
                    // in-flight leave; a nested discard must await its veto.
                    if self
                        .persist
                        .mount_notifications
                        .contains(&(id, previous, false))
                        && (self
                            .persist
                            .removals
                            .iter()
                            .chain(&self.persist.destroying_vehicles)
                            .any(|&t| super::native_entities::target_id(t) == Some(previous))
                            || self.mob_object(previous).is_some_and(|m| m.removed))
                    {
                        self.unlink_general_rider(id, previous);
                    } else {
                        self.stop_general_riding(id, previous);
                    }
                }
                Target::Mob(id) => {
                    if self.persist.mount_notifications.contains(&(id, previous, false))
                        && self.persist.removals.iter().any(|target| {
                            matches!(*target, Target::Boat(n) | Target::Cart(n) if n == previous)
                        })
                    {
                        // This explicit callback mutation completes the in-flight edge,
                        // rather than recursively notifying it a second time.
                        self.dismount_mob_reentrant(id);
                    } else {
                        self.dismount_mob(id);
                    }
                }
                _ => return false,
            }
            if self.native_vehicle_id(rider).is_some() {
                return false;
            }
        }
        // Dismount dispatch can also discard, remount or fill the target vehicle.
        if self
            .native_riding_preconditions(rider, vehicle, force)
            .is_none()
        {
            return false;
        }
        // `HappyGhast.addPassenger`: the goggles go down for the first rider
        // aboard, before the rider joins (any rider kind, player or mob).
        self.happy_ghast_goggles_down(vehicle_id);
        match rider {
            Target::Player => {
                match vehicle {
                    // `ServerPlayer.startRiding` teleports with `Relative.ROTATION`: the
                    // rider keeps their view, whatever the vehicle's yaw.
                    Target::Boat(_) => {}
                    Target::Mob(id) => {
                        if let Some(mob) = self.mobs.iter_mut().find(|m| m.id == id) {
                            mob.extra.flag = false;
                            mob.extra.counter = 0;
                        }
                        self.mount.jump_ticks = 0;
                        self.mount.jump_scale = 0.0;
                    }
                    Target::Stand(id) | Target::Other(id) | Target::General(id) => {
                        let Some(seat) = self.seat(id) else {
                            return false;
                        };
                        self.board_seat(id, seat);
                        return self.native_vehicle_id(rider) == Some(vehicle_id);
                    }
                    _ => {}
                }
                self.riding = Some(vehicle_id);
                self.seat_acting_player(vehicle_id);
                self.trigger_player("minecraft:started_riding");
            }
            Target::Mob(id) => {
                horizon_client::mobs::riders::link(&mut self.mobs, id, vehicle_id);
                self.seat_mob(id);
                // Keep automatic and command mounts in their boarding order. The
                // live links contain riders that have no saved slot yet.
                let live = self.ordered_live_passengers(vehicle_id);
                let slots = self.persist.passenger_slots.entry(vehicle_id).or_default();
                let mut seen = std::collections::HashSet::new();
                for rider in live {
                    if seen.insert(rider)
                        && !slots.iter().any(
                            |slot| matches!(slot, crate::game::persist::PassengerSlot::Live(id) if *id == rider),
                        )
                    {
                        slots.push(crate::game::persist::PassengerSlot::Live(rider));
                    }
                }
                // `Mob.startRiding`: `dropLeash()`, before the rider is seated.
                self.break_leash(id, true, false);
            }
            Target::General(id) => {
                let order = self.boarding_order(vehicle_id, id, false);
                self.set_general_mount(id, vehicle_id, order);
                self.note_started_riding(vehicle_id);
            }
            _ => return false,
        }
        self.native_vehicle_id(rider) == Some(vehicle_id)
    }

    /// Validate the captured relationship at each callback boundary.
    fn native_riding_preconditions(
        &self,
        rider: Target,
        vehicle: Target,
        force: bool,
    ) -> Option<u32> {
        let vehicle_id = match vehicle {
            Target::Mob(id)
            | Target::Boat(id)
            | Target::Cart(id)
            | Target::Stand(id)
            | Target::Other(id)
            | Target::General(id) => id,
            _ => return None,
        };
        // Entity.startRiding refuses vehicles whose entity type is not serializable.
        if self.entity(vehicle_id).is_none()
            || self.no_save_general(vehicle_id)
            || matches!(rider, Target::Mob(id) if self.mobs.iter().all(|m| m.id != id || m.removed))
            || matches!(rider, Target::General(id)
                if self.level_entity(id as i32) != Some(rider)
                    || !matches!(
                        vehicle,
                        Target::Boat(_) | Target::Cart(_) | Target::Mob(_) | Target::General(_)
                    )
                    || (!force && self.general_row(id)?.boarding_cooldown > 0))
            || !matches!(rider, Target::Player | Target::Mob(_) | Target::General(_))
            || rider == vehicle
            || self.native_vehicle_id(rider) == Some(vehicle_id)
        {
            return None;
        }
        // Intermediate vehicles can be retained objects, not ordinary handles.
        let mut current = Some(vehicle_id);
        for _ in 0..=self.mobs.len()
            + self.resident_entities.general.rows.len()
            + self.persist.off_level.len()
            + 1
        {
            let Some(id) = current else { break };
            if rider == Target::Mob(id) || rider == Target::General(id) {
                return None;
            }
            current = self
                .native_vehicle_id(Target::Mob(id))
                .or_else(|| self.native_vehicle_id(Target::General(id)))
                .or_else(|| self.native_vehicle_id(Target::Stand(id)));
        }
        if current.is_some() || self.general_stack_too_deep(rider, vehicle) {
            return None;
        }
        if !force {
            match rider {
                Target::Player if self.keys.held(horizon_client::actions::Action::Sneak) => {
                    return None;
                }
                Target::Mob(id)
                    if self.mobs.iter().find(|m| m.id == id).is_none_or(|m| {
                        m.extra.boarding_cooldown > 0
                            || matches!(
                                m.species(),
                                horizon_client::mobs::Species::Warden
                                    | horizon_client::mobs::Species::Wither
                            )
                    }) =>
                {
                    return None;
                }
                _ => {}
            }
        }
        match vehicle {
            Target::Boat(id) => {
                let index = self.boats.iter().position(|b| b.id == id)?;
                if !force
                    && (self.boat_passengers(id) >= self.boats[index].max_passengers()
                        || self.boats[index].under_water())
                {
                    return None;
                }
            }
            Target::Cart(id) => {
                if !self.carts.iter().any(|cart| cart.id == id)
                    || (!force && self.seat_counts(id).0 != 0)
                {
                    return None;
                }
            }
            Target::Mob(id) => {
                let mob = self.mobs.iter().find(|m| m.id == id && m.alive())?;
                let (total, players) = self.seat_counts(id);
                let passengers = total + usize::from(players == 0 && mob.rider.is_some());
                if !force && !horizon_client::mobs::riders::can_add_passenger(mob, passengers) {
                    return None;
                }
            }
            Target::Stand(id) | Target::Other(id) | Target::General(id) => {
                if self.seat(id).is_none() || (!force && self.seat_counts(id).0 != 0) {
                    return None;
                }
            }
            _ => return None,
        }
        Some(vehicle_id)
    }

    /// General entities riding each other save as one nested record, which
    /// loads at most `MAX_PASSENGER_DEPTH` riders deep. A deeper stack would
    /// be lost on reload, so no mount may build one.
    fn general_stack_too_deep(&self, rider: Target, vehicle: Target) -> bool {
        fn height(game: &Game<'_>, id: u32, left: usize) -> usize {
            if left == 0 {
                return 0;
            }
            let above = game.general_riders(id);
            1 + above
                .map(|row| height(game, row.id, left - 1))
                .max()
                .unwrap_or(0)
        }
        let (Target::General(rider), Target::General(vehicle)) = (rider, vehicle) else {
            return false;
        };
        // One vehicle at the bottom plus the riders above it.
        let most = mod_api::general_entity_limits::MAX_PASSENGER_DEPTH as usize + 1;
        let below = std::iter::successors(self.general_row(vehicle), |row| {
            self.general_row(row.mount?)
        })
        .take(most)
        .count();
        below + height(self, rider, most) > most
    }

    pub(in crate::game) fn set_general_mount(&mut self, id: u32, vehicle: u32, order: i64) {
        let store = &mut self.resident_entities.general;
        let row = store.rows.iter_mut().find(|row| row.id == id).unwrap();
        row.mount = Some(vehicle);
        row.vehicle_order = order;
        store.mount_writes += 1;
    }

    /// `Entity.stopRiding`: the hook can discard the rider or move it off
    /// this edge. Never apply the old decision to its new vehicle.
    pub(in crate::game) fn stop_general_riding(&mut self, id: u32, vehicle: u32) -> bool {
        let target = Target::General(id);
        if self.native_vehicle_id(target) != Some(vehicle)
            || !self.native_mob_may_ride(id, vehicle, false)
            || self.native_vehicle_id(target) != Some(vehicle)
        {
            return false;
        }
        self.unlink_general_rider(id, vehicle);
        true
    }

    fn unlink_general_rider(&mut self, id: u32, vehicle: u32) {
        self.unlink_passenger(id);
        let store = &mut self.resident_entities.general;
        let row = store.rows.iter_mut().find(|row| row.id == id).unwrap();
        row.mount = None;
        row.boarding_cooldown = super::boat_passengers::BOARDING_COOLDOWN;
        store.mount_writes += 1;
        self.happy_ghast_passenger_left(vehicle);
        self.release_removed_vehicle(vehicle);
    }

    /// Attempts to board a vehicle through the shared server mount path.
    ///
    /// Players and mobs can ride a mob, boat, minecart or generic seat entity.
    /// General entities can board a mob, boat, minecart or general entity. Returns false for
    /// unsupported entity pairs, stale or held-out handles, a full stored
    /// vehicle, a cycle, or a canceled mount or dismount. Normal mob capacity
    /// follows its species and is bypassed by force; minecarts store one passenger and boats store one
    /// mob and up to two passengers in total for ordinary boarding. Generic seats admit one passenger
    /// unless forced. `force` bypasses normal admission checks, including vehicle capacity.
    /// Player boarding cooldown and the strider's
    /// eye-in-lava admission check are not yet represented by the game.
    pub(super) fn entity_start_riding(
        &mut self,
        entity: EntityRef,
        vehicle: EntityRef,
        force: bool,
    ) -> bool {
        let Some(rider) = self.native_entity_target(entity) else {
            return false;
        };
        let Some(vehicle) = self.native_entity_target(vehicle) else {
            return false;
        };
        self.start_riding_target(rider, vehicle, force)
    }

    /// Gets the entity off its vehicle (`Entity.stopRiding`), where the
    /// vehicle lets it out, as `/ride ... dismount` does. False when it rode
    /// nothing, a mod's `mob_ride` hook kept it on, or for a stale handle.
    pub(super) fn entity_stop_riding(&mut self, entity: EntityRef) -> bool {
        let Some(t) = self.native_entity_target(entity) else {
            return false;
        };
        let Some(vehicle) = self.native_vehicle_id(t) else {
            return false;
        };
        match t {
            Target::Mob(id) => self.dismount_mob(id),
            Target::Player | Target::Guest(_) => {
                self.for_player(t, |g| g.stop_riding());
            }
            Target::General(id) => return self.stop_general_riding(id, vehicle),
            Target::Stand(id) => self.dismount_stand(id, None, None),
            _ => return false,
        }
        let stopped = self.native_vehicle_id(t).is_none();
        if stopped {
            self.release_removed_vehicle(vehicle);
        }
        stopped
    }
    /// `Entity.setRemoved` walks a snapshot in forward passenger order (not
    /// ejectPassengers' reverse order). A callback can change later edges.
    pub(in crate::game) fn dismount_removed_passengers(&mut self, vehicle: u32, y: Option<f64>) {
        for (_, rider, player) in self.seated_passengers(vehicle) {
            if player {
                self.dismount_destroyed_vehicle_players(vehicle, rider);
            } else if self.general_row(rider).is_some() {
                self.stop_general_riding(rider, vehicle);
            } else {
                self.dismount_destroyed_vehicle_mobs(vehicle, rider, y);
            }
        }
        // A client's vehicle links are the server's (`SetPassengers`).
        if self.remote.is_some() {
            return;
        }
        for stand in self.stands_riding(vehicle) {
            let y = y
                .or_else(|| self.removed_vehicle_y(vehicle))
                // A vehicle that is no mob, boat or cart is below its rider.
                .unwrap_or(f64::NEG_INFINITY);
            self.dismount_stand(stand, None, Some(y));
        }
    }

    /// Gets every passenger off the entity (`Entity.ejectPassengers`), last
    /// first as vanilla walks the list, so `mob_ride` hears them in its
    /// order. False when nothing rode it, or for a stale handle.
    pub(super) fn entity_eject_passengers(&mut self, entity: EntityRef) -> bool {
        let Some(passengers) = self.entity_passengers(entity) else {
            return false;
        };
        let mut any = false;
        for p in passengers.into_iter().rev() {
            any |= self.entity_stop_riding(p);
        }
        any
    }
}

#[cfg(test)]
#[path = "native_entity_riding/tests.rs"]
mod tests;

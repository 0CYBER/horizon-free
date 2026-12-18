//! Boats, minecarts, item frames, armor stands and paintings for a server's
//! client: single player on its server thread, a LAN guest, a player on a
//! dedicated server.
//!
//! The client aims at them like at mobs (`Minecraft.hitResult`, then
//! `ServerboundInteractPacket`), and rides the vehicle the server seats it in
//! (`ClientPacketListener.handleSetEntityPassengersPacket`). A boat is
//! controlled by its rider's client: it ticks here and its moves go to the
//! server (`LocalPlayer.tick`: `ServerboundMoveVehiclePacket`,
//! `AbstractBoat.tick`: `ServerboundPaddleBoatPacket`). So is a saddled horse,
//! donkey, mule or camel: its rider's client moves it and reports the moves,
//! and tells the server of a riding jump (`START_RIDING_JUMP`). Pigs and striders
//! also move on their rider's client when saddled and steered with the right stick.
//! A minecart
//! moves on the server with the rider's input, and the rider sits in it.
use super::{Game, Keys, ray_box};
use crate::Result;
use horizon_client::mobs::{Mob, MobEvent, equine, happy_ghast};
use horizon_core::geometry::{Aabb, Vec3};
use horizon_protocol::packets::play::{self, Serverbound as S};

#[path = "remote_vehicles/passengers.rs"]
mod passengers;

/// An object under the crosshair: its entity id, how far along the view it
/// was hit, and where (`EntityHitResult.getLocation` minus the entity's
/// position, the interact packet's location).
pub(super) struct ObjectHit {
    pub id: i32,
    pub distance: f64,
    pub location: [f64; 3],
}

/// What the crosshair's entity is, for the turn that follows: one of the objects
/// [`Game::remote_object_hit`] knows, a mob (by index), a projectile a blow turns (by index
/// in `creatures.projectiles`), or anything else vanilla can pick (an End crystal or dragon
/// part on a use, a fence knot on an attack, a falling block).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum PickKind {
    Object,
    Mob(usize),
    Projectile(usize),
    Other,
}

/// The crosshair's entity (`Minecraft.hitResult` as an `EntityHitResult`): its id, how far
/// along the view, where it was hit (`getLocation` minus its position, the interact
/// packet's location) and what it is.
#[derive(Clone, Copy, Debug)]
pub(super) struct EntityPick {
    pub id: i32,
    pub distance: f64,
    pub location: [f64; 3],
    pub kind: PickKind,
}

fn knot_box(block: [i32; 3]) -> (Vec3, Aabb) {
    let knot = horizon_client::mobs::leash::knot_state(block);
    let p = knot.position;
    let half = knot.width / 2.0;
    (
        p,
        Aabb::new(
            Vec3::new(p.x - half, p.y, p.z - half),
            Vec3::new(p.x + half, p.y + knot.height, p.z + half),
        ),
    )
}

impl EntityPick {
    /// The pick as one of the objects [`Game::remote_object_hit`] knows.
    pub(super) fn object_hit(&self) -> ObjectHit {
        ObjectHit {
            id: self.id,
            distance: self.distance,
            location: self.location,
        }
    }
}

/// Whether seating `passenger_id` on `vehicle_id` would create a cycle in the
/// client's riding graph (`Entity.startRiding` ancestor walk).
fn would_form_client_cycle(
    passenger_vehicles: &std::collections::HashMap<u32, super::remote::PassengerSeat>,
    vehicle_id: u32,
    passenger_id: u32,
) -> bool {
    if passenger_id == vehicle_id {
        return true;
    }
    let mut cur = vehicle_id;
    for _ in 0..=passenger_vehicles.len() {
        let Some(seat) = passenger_vehicles.get(&cur) else {
            return false;
        };
        if seat.vehicle == passenger_id {
            return true;
        }
        cur = seat.vehicle;
    }
    true
}

impl Game<'_> {
    /// `MultiPlayerGameMode.interact` on `pick`: the click goes to the server whatever
    /// comes of it, carrying the hand and where the view met the entity.
    pub(super) fn send_interact(&mut self, pick: &EntityPick, hand: i32, secondary: bool) {
        self.send(S::Interact(play::Interact {
            id: pick.id,
            hand,
            location: pick.location,
            secondary,
        }));
    }

    /// `GameRenderer.pick`'s entity: the nearest entity vanilla can pick
    /// (`EntitySelector.CAN_BE_PICKED`) along the view within reach and before the block
    /// aimed at, of every kind at once. Attacks and uses both go to it, so a click reaches
    /// the server for every entity a vanilla client's would, and never passes through one
    /// to what is behind. `attacking` keeps the special cases of each turn's own hit tests.
    pub(super) fn crosshair_entity(&self, attacking: bool) -> Option<EntityPick> {
        self.crosshair_entity_with_mob(attacking, || self.mob_hit())
    }

    pub(super) fn crosshair_entity_with_mob(
        &self,
        attacking: bool,
        mob: impl FnOnce() -> Option<(usize, f64, [f64; 3])>,
    ) -> Option<EntityPick> {
        let (eye, dir) = self.aim()?;
        let reach = self.entity_interaction_range();
        let at = |d: f64, origin: Vec3| {
            [
                eye[0] + dir[0] * d - origin.x,
                eye[1] + dir[1] * d - origin.y,
                eye[2] + dir[2] * d - origin.z,
            ]
        };
        let mut best: Option<EntityPick> = None;
        let mut offer = |p: EntityPick| {
            if best.is_none_or(|b| p.distance < b.distance) {
                best = Some(p);
            }
        };
        if let Some(hit) = self.remote_object_hit(attacking) {
            offer(EntityPick {
                id: hit.id,
                distance: hit.distance,
                location: hit.location,
                kind: PickKind::Object,
            });
        }
        if attacking {
            // LeashFenceKnotEntity is pickable for a blow as for a use.
            if let Some((id, d, p)) = self.remote_knot_hit() {
                offer(EntityPick {
                    id,
                    distance: d,
                    location: at(d, Vec3::new(p[0], p[1], p[2])),
                    kind: PickKind::Other,
                });
            }
        } else {
            // EndCrystal and EnderDragonPart are pickable for a use too; their interact
            // passes (`Entity.interact`), so the item is used after it.
            for c in self
                .crystals
                .iter()
                .filter(|c| c.id != 0 && !self.same_camera_vehicle_chain(c.id))
            {
                let p = c.position;
                let bounds = self.client_crystal_bounds(c);
                if let Some(d) = ray_box(eye, dir, reach, bounds) {
                    offer(EntityPick {
                        id: c.id as i32,
                        distance: d,
                        location: at(d, p),
                        kind: PickKind::Other,
                    });
                }
            }
            if let Some((id, d, p)) = self.remote_dragon_part_hit(eye, dir, reach) {
                offer(EntityPick {
                    id,
                    distance: d,
                    location: at(d, Vec3::new(p[0], p[1], p[2])),
                    kind: PickKind::Other,
                });
            }
        }
        if let Some((i, d, location)) = mob() {
            offer(EntityPick {
                id: self.mobs[i].id as i32,
                distance: d,
                location,
                kind: PickKind::Mob(i),
            });
        }
        // AbstractHurtingProjectile (a wind charge, a fireball) and ShulkerBullet are
        // pickable, the former with a pick radius of 1 around its box.
        if let Some((i, d)) = self.redirectable_hit()
            && self.creatures.projectiles[i].id != 0
        {
            let p = &self.creatures.projectiles[i];
            offer(EntityPick {
                id: p.id as i32,
                distance: d,
                location: at(d, p.position),
                kind: PickKind::Projectile(i),
            });
        }
        // FallingBlockEntity and PrimedTnt are both among the objects `remote_object_hit` knows.
        best.filter(|b| self.before_block(b.distance))
    }

    /// BlockAttachedEntity.isPickable: the nearest fence knot's box the view meets, with its id,
    /// distance and position. Its box is wider than the post inside it, so the crosshair meets it
    /// first and LeashFenceKnotEntity.interact takes the click. The fence block behind only ties
    /// the player's own mobs (LeadItem.useOn), it never takes one back.
    fn remote_knot_hit(&self) -> Option<(i32, f64, [f64; 3])> {
        let (eye, dir) = self.aim()?;
        self.remote_knots
            .iter()
            .filter(|&(&id, _)| !self.same_camera_vehicle_chain(id))
            .filter_map(|(&id, &block)| {
                let (p, bounds) = knot_box(block);
                ray_box(eye, dir, self.entity_interaction_range(), bounds)
                    .map(|d| (id as i32, d, [p.x, p.y, p.z]))
            })
            .min_by(|a, b| a.1.total_cmp(&b.1))
    }

    /// Non-mob candidates from `EntitySelector.CAN_BE_PICKED`. The ordinary
    /// pick measures from the eye. This one starts at the minimum reach and
    /// can graze an entity by the item's margin, so it needs the boxes.
    pub(super) fn camera_object_boxes(&self, boxes: &mut Vec<(usize, Aabb)>) {
        let mut offer = |id: u32, bounds: Aabb| {
            if !self.same_camera_vehicle_chain(id) {
                boxes.push((id as usize, bounds));
            }
        };
        for stand in self.armor_stands.iter().filter(|a| !a.marker) {
            offer(stand.id, self.client_armor_stand_bounds(stand));
        }
        for t in self.tnts.iter().filter(|t| t.id != 0) {
            offer(
                t.id,
                self.client_copy_box(t.id, t.position, [0.98, 0.98, 0.15], t.bounds()),
            );
        }
        for f in self.falling.iter().filter(|f| f.id != 0) {
            offer(f.id, self.client_falling_block_bounds(f));
        }
        for b in &self.boats {
            offer(b.id, self.client_boat_bounds(b));
        }
        for c in &self.carts {
            offer(c.id, self.client_cart_bounds(c));
        }
        for (&id, i) in &self.interactions {
            offer(id as u32, self.client_interaction_bounds(id as u32, i));
        }
        for c in self.crystals.iter().filter(|c| c.id != 0) {
            offer(c.id, self.client_crystal_bounds(c));
        }
        if let Some(d) = self.dragon.as_ref().filter(|d| d.alive() && d.id != 0) {
            for i in 0..8 {
                offer(d.id + 1 + i as u32, d.part_geometry(i).1);
            }
        }
        for (&id, &block) in &self.remote_knots {
            offer(id, knot_box(block).1);
        }
        for p in self
            .creatures
            .projectiles
            .iter()
            .filter(|p| p.id != 0 && self.attackable_projectile(p))
        {
            offer(p.id, self.client_projectile_bounds(p));
        }
        let extents = |(lo, hi): ([f64; 3], [f64; 3])| {
            Aabb::new(
                Vec3::new(lo[0], lo[1], lo[2]),
                Vec3::new(hi[0], hi[1], hi[2]),
            )
        };
        for c in &self.cushions {
            offer(c.id, extents(c.bounds()));
        }
        let paintings = self
            .paintings
            .iter()
            .map(|p| (p.id, "painting", p.bounds()));
        let frames = self.item_frames.iter().map(|f| {
            (
                f.id,
                if f.glow {
                    "glow_item_frame"
                } else {
                    "item_frame"
                },
                f.bounds(),
            )
        });
        for (id, kind, b) in paintings.chain(frames) {
            if self.same_camera_vehicle_chain(id) {
                continue;
            }
            let mut canceled = false;
            self.native_client_targeting(kind, id as i32, &mut canceled);
            if !canceled {
                boxes.push((id as usize, extents(b)));
            }
        }
    }

    /// Whether a use starts on an entity: the crosshair's `EntityHitResult`.
    pub(super) fn remote_use_targets_entity(&self) -> bool {
        if self.targeting().entity.is_some() {
            return self.entity_targeted();
        }
        self.crosshair_entity(false).is_some() || self.entity_targeted()
    }

    /// The nearest pickable non-mob object within reach; also End crystals when attacking,
    /// and fence knots when using.
    pub(super) fn remote_object_hit(&self, attacking: bool) -> Option<ObjectHit> {
        let (eye, dir) = self.aim()?;
        let at = |d: f64| {
            [
                eye[0] + dir[0] * d,
                eye[1] + dir[1] * d,
                eye[2] + dir[2] * d,
            ]
        };
        let block_centre = |p: [i32; 3]| {
            [
                f64::from(p[0]) + 0.5,
                f64::from(p[1]) + 0.5,
                f64::from(p[2]) + 0.5,
            ]
        };
        let mut hits: Vec<(i32, f64, [f64; 3])> = Vec::new();
        if let Some((i, d)) = self.painting_hit() {
            let p = &self.paintings[i];
            hits.push((p.id as i32, d, block_centre(p.pos)));
        }
        if let Some((i, d)) = self.frame_hit() {
            let f = &self.item_frames[i];
            hits.push((f.id as i32, d, block_centre(f.pos)));
        }
        if let Some((i, d, _)) = self.armor_stand_hit() {
            let a = &self.armor_stands[i];
            let p = a.position;
            hits.push((a.id as i32, d, [p.x, p.y, p.z]));
        }
        if let Some((i, d, _)) = self.cushion_hit() {
            let c = &self.cushions[i];
            let p = c.position;
            hits.push((c.id as i32, d, [p.x, p.y, p.z]));
        }
        if let Some((i, d)) = self.boat_hit() {
            let p = self.boats[i].position;
            hits.push((self.boats[i].id as i32, d, [p.x, p.y, p.z]));
        }
        if let Some((i, d)) = self.cart_hit() {
            let p = self.carts[i].position;
            hits.push((self.carts[i].id as i32, d, [p.x, p.y, p.z]));
        }
        if let Some((tnt, distance)) = self.primed_tnt_hit(self.entity_interaction_range()) {
            let p = tnt.position;
            hits.push((tnt.id as i32, distance, [p.x, p.y, p.z]));
        }
        if let Some((falling, distance)) = self.falling_block_hit(self.entity_interaction_range()) {
            let p = falling.position;
            hits.push((falling.id as i32, distance, [p.x, p.y, p.z]));
        }
        // Interaction.isPickable: an invisible box the server clicks through
        // to its scripts, for both uses and attacks.
        let reach = self.entity_interaction_range();
        for (&id, i) in &self.interactions {
            if self.same_camera_vehicle_chain(id as u32) {
                continue;
            }
            let bounds = self.client_interaction_bounds(id as u32, i);
            if let Some(d) = ray_box(eye, dir, reach, bounds) {
                let p = i.position;
                hits.push((id, d, [p.x, p.y, p.z]));
            }
        }
        if !attacking && let Some((id, d, p)) = self.remote_knot_hit() {
            hits.push((id, d, p));
        }
        if attacking {
            // EndCrystal.isPickable: its 2 x 2 box, with the server's entity
            // id, not special_targets' local projectile target id.
            // Entity.interact passes on a crystal, so right clicks use the item.
            let reach = self.entity_interaction_range();
            for c in self
                .crystals
                .iter()
                .filter(|c| c.id != 0 && !self.same_camera_vehicle_chain(c.id))
            {
                let p = c.position;
                let bounds = self.client_crystal_bounds(c);
                if let Some(d) = ray_box(eye, dir, reach, bounds) {
                    hits.push((c.id as i32, d, [p.x, p.y, p.z]));
                }
            }
            // EnderDragonPart.isPickable: the server's dragon hurts by part.
            hits.extend(self.remote_dragon_part_hit(eye, dir, reach));
        }
        let (id, distance, origin) = hits.into_iter().min_by(|a, b| a.1.total_cmp(&b.1))?;
        let point = at(distance);
        Some(ObjectHit {
            id,
            distance,
            location: [
                point[0] - origin[0],
                point[1] - origin[1],
                point[2] - origin[2],
            ],
        })
    }

    /// Whether `id` names a live entity in the current client level that can
    /// participate in a `SetPassengers` packet (the local player or a tracked/resident
    /// entity, never a dragon part).
    fn client_packet_entity_exists(&self, id: i32) -> bool {
        let Some(remote) = self.remote.as_ref() else {
            return false;
        };
        if id == remote.entity_id {
            return true;
        }
        if self.level_dragon_part(id as u32).is_some() {
            return false;
        }
        remote.tracked(id).is_some() || self.level_entity(id).is_some()
    }

    /// `Entity.couldAcceptPassenger` on a client: markers and ominous item
    /// spawners never accept passengers.
    fn client_vehicle_accepts_passengers(&self, id: i32) -> bool {
        let Some(remote) = self.remote.as_ref() else {
            return false;
        };
        if let Some((kind, _)) = remote.tracked(id) {
            return !matches!(kind, "minecraft:marker" | "minecraft:ominous_item_spawner");
        }
        if let Some(target) = self.level_entity(id) {
            return !matches!(target, super::commands::Target::Spawner(_))
                && self.target_type(target) != "minecraft:marker";
        }
        id == remote.entity_id
    }

    /// `ClientLevel.addEntity` discards the old entity, detaching both sides
    /// of its riding links, including when a respawn replaces the local player.
    pub(super) fn detach_replaced_rider(&mut self, old_id: i32) {
        let old_u32 = old_id as u32;
        let Some(remote) = self.remote.as_ref() else {
            return;
        };
        let local = old_id == remote.entity_id;
        let old_vehicle = if local { self.riding.take() } else { None }.or_else(|| {
            remote
                .passenger_vehicles
                .get(&old_u32)
                .map(|seat| seat.vehicle)
        });
        let mut remaining_first: Option<u32> = None;
        if let Some(r) = self.remote.as_mut() {
            r.passenger_vehicles.remove(&old_u32);
            if local || self.riding == Some(old_u32) {
                self.riding = None;
                r.first_passenger = false;
                r.passenger_index = 0;
            }
            if let Some(vehicle_id) = old_vehicle {
                remaining_first = r
                    .passenger_vehicles
                    .iter()
                    .filter(|(_, seat)| seat.vehicle == vehicle_id)
                    .min_by_key(|(id, seat)| (seat.index, **id))
                    .map(|(&id, _)| id);
            }
            r.passenger_vehicles
                .retain(|_, seat| seat.vehicle != old_u32);
            for tracked in r.entities.values_mut() {
                if tracked.vehicle == Some(old_u32) {
                    tracked.vehicle = None;
                }
            }
        }
        if let Some(vehicle_id) = old_vehicle {
            if let Some(i) = self.boats.iter().position(|b| b.id == vehicle_id) {
                let first_is_player = remaining_first.is_some_and(|id| {
                    self.remote
                        .as_ref()
                        .is_some_and(|r| r.level_player(id as i32).is_some())
                });
                self.boats.update(i, |boat| {
                    boat.listed_passengers.retain(|&p| p != old_u32);
                    boat.paddle_controller = first_is_player;
                });
            }
            if let Some(m) = self.mob_index.get_mut(&mut self.mobs, vehicle_id) {
                if local {
                    m.rider = None;
                }
                m.extra.rider = remaining_first;
            }
        }
        for m in &mut self.mobs {
            if m.extra.rider == Some(old_u32) {
                m.extra.rider = None;
            }
            if m.extra.mount == Some(old_u32) {
                m.extra.mount = None;
                m.extra.passenger = false;
            }
        }
        for display in self.text_displays.values_mut() {
            if display.vehicle == Some(old_u32) {
                display.vehicle = None;
            }
        }
        for stand in &mut self.armor_stands {
            if stand.vehicle == Some(old_u32) {
                stand.vehicle = None;
            }
        }
        for interaction in self.interactions.values_mut() {
            if interaction.vehicle == Some(old_u32) {
                interaction.vehicle = None;
            }
        }
    }

    /// Camera.alignWithEntity's NewMinecartBehavior branch: sample the
    /// vehicle's curved path at this frame, then apply the player's seat
    /// attachment. Camera's own eye-height interpolation still runs afterwards.
    pub(super) fn remote_minecart_rider_position(&self, partial: f32) -> Option<[f64; 3]> {
        if !self.minecart_improvements() {
            return None;
        }
        let id = self.riding?;
        self.carts
            .iter()
            .find(|c| c.id == id && c.kind == super::minecarts::CartKind::Rideable)?;
        let (mut position, _, _) = self.remote_minecart_lerp(id, partial)?;
        position[1] += super::minecarts::SEAT;
        Some(position)
    }

    /// AbstractBoat.getControllingPassenger: only the first player steers a boat.
    /// A non-remote world retains its existing local movement ownership.
    pub(super) fn controls_boat(&self, id: u32) -> bool {
        self.riding == Some(id) && self.remote.as_ref().is_none_or(|r| r.first_passenger)
    }

    /// `LocalPlayer.rideTick`: the vehicle moves on the last tick's input;
    /// the player travels on this tick's input before taking its seat.
    pub(super) fn remote_ride(&mut self, keys: Keys, sprint_window: i32) -> Result<bool> {
        let Some(id) = self.riding else {
            return Ok(false);
        };
        self.adjust_vehicle_target();
        // LocalPlayer.aiStep's pending auto-jump: `canAutoJump` needs a walking
        // player, so one cannot start in a vehicle, but the tick after boarding
        // still counts the last one down, presses jump (`input.makeJump`) and
        // keeps that jump from toggling flight (`!wasAutoJump`).
        let mut keys = keys;
        if let Some(p) = self.player.as_mut() {
            p.was_auto_jump = p.auto_jump_time > 0;
            if p.was_auto_jump {
                p.auto_jump_time -= 1;
                keys.jump = true;
            }
        }
        // LocalPlayer.aiStep runs its sprint decisions in a vehicle too: `canSprint` and
        // this client's authority stand in for food (`isSprintingPossible`).
        let (can_sprint, local) = self
            .driven_mount()
            .map_or((false, false), |m| (equine::can_sprint(m.species()), true));
        if let Some(p) = self.player.as_mut() {
            p.sprint_input_tick_riding(keys, sprint_window, can_sprint, local)?;
        }
        // Settle an invisible seat riding a moving avatar before reading it.
        // The normal end-of-tick pass alone leaves the local rider a tick behind.
        self.position_riders();
        if let Some(i) = self.mobs.iter().position(|m| m.id == id) {
            // LocalPlayer.aiStep: the jump bar charges while jump is held.
            let jump = self.charge_mount_jump(i, keys);
            if self.drives(&self.mobs[i]) {
                self.drive_mount(i, keys, jump);
            }
            // Another animal moves on the server with the rider's input
            // (PlayerInput); the rider sits where `positionRider` puts it.
            self.travel_rider(keys)?;
            self.position_rider();
            return Ok(true);
        }
        // Generic entities are valid vehicles too (plugins use displays as seats).
        // Keep riding set so sendChanges sends rotation, never a walking position.
        if !self.cushions.iter().any(|c| c.id == id)
            && !self.boats.iter().any(|b| b.id == id)
            && !self.carts.iter().any(|c| c.id == id)
        {
            let index = std::collections::HashMap::new();
            if let Some(at) = self.passenger_riding_position(id, None, None, &index) {
                let before = self
                    .text_displays
                    .get(&(id as i32))
                    .map(|d| d.seat().1)
                    .or_else(|| {
                        self.armor_stands.iter().find(|a| a.id == id).map(|a| {
                            let delta = a.previous.subtract(a.position);
                            at + glam::DVec3::new(delta.x, delta.y, delta.z)
                        })
                    });
                self.travel_rider(keys)?;
                if let Some(p) = self.player.as_mut() {
                    let scale = p.dimensions.width
                        / horizon_client::pose::Pose::Standing.dimensions(1.0).width;
                    let (seat, previous) = generic_player_seat(at, before.unwrap_or(at), scale);
                    let previous = if before.is_some() {
                        previous
                    } else {
                        p.position
                    };
                    self.previous_position = if self.posed_rider != self.riding {
                        seat
                    } else {
                        previous
                    };
                    self.posed_rider = self.riding;
                    p.position = seat;
                    p.fall_distance = 0.0;
                }
                return Ok(true);
            }
        }
        let seat = if let Some(c) = self.cushions.iter().find(|c| c.id == id) {
            // The seat does not move; the rider sits on the cushion.
            Some(c.seat())
        } else if let Some(i) = self.boats.iter().position(|b| b.id == id) {
            // AbstractBoat.tick on the controlling client: steer and move.
            // It steers with the input `LocalPlayer.rideTick` latched on the
            // previous tick, so the paddle packet describes the motion the
            // server is sent; this tick's keys are latched after it ticked.
            let mut b = self.boats[i].clone();
            if self.controls_boat(id) {
                let before = (b.position, b.yaw);
                self.step_driven_boat(&mut b);
                b = self.tick_boat(b, true);
                (b.previous, b.previous_yaw) = before;
                b.input = [keys.left, keys.right, keys.forward, keys.backward];
            }
            // positionRider: the seat turns with the boat; clampRotation,
            // which moves `yRotO` (the held lead's old look) with the view.
            self.yaw += b.delta_rotation;
            self.rope_rot_old.0 += super::boats::clamp_rider_yaw(&mut self.yaw, b.yaw);
            self.store_boat_back(i, b);
            // In front of a mob that shares the boat.
            Some(self.player_boat_seat(i))
        } else if self.carts.iter().any(|c| c.id == id) {
            // Minecart.positionRider runs on the client after the cart tick.
            // The offset belongs to the cart, so switching vehicles cannot
            // transfer the previous vehicle's pending turn.
            let rotate =
                self.minecart_improvements() && self.settings.file.bool("rotateWithMinecart");
            if let Some(i) = self.carts.iter().position(|c| c.id == id) {
                self.carts.update(i, |c| {
                    c.passenger_yaw_delta = 0.0;
                    if rotate && c.kind == super::minecarts::CartKind::Rideable {
                        c.rotate_passenger(&mut self.yaw);
                    }
                });
            }
            // A minecart: the server moves it, the rider sits in it.
            self.carts.iter().find(|c| c.id == id).map(|c| {
                c.position
                    .add_vector(Vec3::new(0.0, super::minecarts::SEAT, 0.0))
            })
        } else if let Some(at) =
            self.passenger_riding_position(id, None, None, &std::collections::HashMap::new())
        {
            let scale = self.player.as_ref().map_or(1.0, |p| {
                p.dimensions.width / horizon_client::pose::Pose::Standing.dimensions(1.0).width
            });
            Some(Vec3::new(at.x, at.y - f64::from(0.6_f32 * scale), at.z))
        } else {
            // Entity.baseTick: a passenger whose vehicle is gone stops
            // riding it. Nothing with the id is in the level any more (it
            // died, or the world it rode in was left), so the seat goes.
            self.riding = None;
            if let Some(r) = self.remote.as_mut() {
                let me = r.entity_id as u32;
                r.passenger_vehicles.remove(&me);
            }
            return Ok(false);
        };
        self.travel_rider(keys)?;
        if let Some(p) = self.player.as_mut() {
            // The tick a rider takes its seat is a teleport (`Entity.moveTo`,
            // which sets the old position too): the camera must not sweep from
            // where the player stood to the cushion, boat or cart. The ticks
            // after it move with the vehicle and interpolate as usual.
            let first = self.posed_rider != self.riding;
            self.posed_rider = self.riding;
            if let Some(v) = seat {
                self.previous_position = if first { v } else { p.position };
                p.position = v;
            } else {
                self.previous_position = p.position;
            }
            p.fall_distance = 0.0;
        }
        Ok(true)
    }

    /// `LocalPlayer.aiStep`: only a jumpable vehicle allows a rider to
    /// toggle flight. The passenger's base tick already cleared swimming
    /// and ground; the new flying state affects this tick's vertical input.
    fn rider_flight_toggle(&mut self, jumping: bool) {
        let vehicle_jumpable = self.jumpable_mount();
        if let Some(player) = self.player.as_mut() {
            player.creative_flight_toggle(jumping, vehicle_jumpable);
        }
    }

    /// `Entity.rideTick`: the passenger's move leaves its velocity and
    /// collision flags, but positionRider replaces the position. Keep the
    /// prior seat as the camera's interpolation origin.
    fn travel_rider(&mut self, keys: Keys) -> Result<()> {
        let boat = self
            .riding
            .and_then(|id| self.boats.iter().find(|b| b.id == id))
            .map(|b| horizon_client::motion::RiddenBoat {
                under_water: b.under_water(),
                max_y: b.bounds().max_position().y,
            });
        let entities = self.player_entity_collisions();
        let Some(player) = self.player.as_mut() else {
            return Ok(());
        };
        let previous = player.position;
        player.client_side = true;
        player.fluids.boat = boat;
        self.rider_motion(&entities).begin_passenger_tick(keys)?;
        self.rider_flight_toggle(keys.jump);
        let mut motion = self.rider_motion(&entities);
        let result = motion.passenger_movement_tick(keys);
        motion.player.position = previous;
        result
    }

    fn rider_motion<'a>(
        &'a mut self,
        entities: &'a [Aabb],
    ) -> horizon_client::motion::MotionWorld<'a, 'a, 'a> {
        horizon_client::motion::MotionWorld {
            entities,
            player: self.player.as_mut().unwrap(),
            scene: &mut self.world,
            assets: &self.pack.assets,
            collision_binding: self.collision,
            resources: self.motion,
            health: &self.health_resources,
            loop_context: &self.loop_context,
            damage_hooks: &self.damage_hooks,
            tag_items: None,
            block_registries: None,
        }
    }

    /// `LocalPlayer.tick` for a passenger: the boat it controls goes to the
    /// server every tick with its paddles (the rider's own position does not).
    pub(super) fn remote_vehicle_packets(&self) -> Vec<S> {
        if let Some(m) = self.driven_mount() {
            return vec![self.vehicle_move(m.id, mount_move(m))];
        }
        let Some(b) = self
            .riding
            .filter(|&id| self.controls_boat(id))
            .and_then(|id| self.boats.iter().find(|b| b.id == id))
        else {
            return Vec::new();
        };
        vec![
            self.vehicle_move(b.id, boat_move(b)),
            S::PaddleBoat(play::PaddleBoat {
                left: b.paddling[0],
                right: b.paddling[1],
            }),
        ]
    }

    /// `Entity.getRootVehicle` of this player: the vehicles from the one
    /// it rides (`self.riding`) up to the root, direct vehicle first. A
    /// mob's vehicle is its mount; any tracked kind's is the vehicle
    /// `SetPassengers` seated it on.
    fn riding_chain(&self) -> Vec<u32> {
        let mut chain = Vec::new();
        let mut next = self.riding;
        while let Some(id) = next {
            if chain.contains(&id) {
                break;
            }
            chain.push(id);
            next = self
                .mobs
                .iter()
                .find(|m| m.id == id)
                .and_then(|m| m.extra.mount)
                .or_else(|| {
                    self.remote
                        .as_ref()
                        .and_then(|r| r.entities.get(&(id as i32)))
                        .and_then(|t| t.vehicle)
                });
        }
        chain
    }

    /// `Entity.isLocalInstanceAuthoritative` of the root of `chain`
    /// (direct vehicle first), as the controlling-passenger recursion
    /// resolves it (`Entity.isLocalClientAuthoritative`): each vehicle's
    /// controller is the player (the direct vehicle: its mount or boat
    /// checks) or the vehicle below it. Above the direct vehicle a mob's
    /// controller is the mob below it when the fallback
    /// `Mob.getControllingPassenger` gives one — it is this vehicle's
    /// first passenger (`extra.rider`, from `SetPassengers`), this vehicle
    /// not NoAI, the rider a mob not tagged `#non_controlling_rider` —
    /// while a boat takes only a player as controller, so nothing above a
    /// boat (or a boat above anything) qualifies.
    fn root_vehicle_authoritative(&self, chain: &[u32]) -> bool {
        let mut authoritative = true;
        for (i, &id) in chain.iter().enumerate() {
            let controller_is_player = i == 0;
            if let Some(m) = self.mobs.iter().find(|m| m.id == id) {
                authoritative = if controller_is_player {
                    self.drives(m)
                } else {
                    let rider = chain[i - 1];
                    authoritative
                        && !m.no_ai
                        && m.extra.rider == Some(rider)
                        && self.mobs.iter().find(|r| r.id == rider).is_some_and(|r| {
                            !self
                                .res
                                .mob_data()
                                .entity_has("minecraft:non_controlling_rider", &r.kind.id)
                        })
                };
            } else if self.boats.iter().any(|b| b.id == id) {
                authoritative = controller_is_player && self.controls_boat(id);
            } else {
                authoritative = false;
            }
            if !authoritative {
                return false;
            }
        }
        authoritative
    }

    /// `ClientPacketListener.handleMoveVehicle`: the server put the boat or
    /// the mount the player drives back. The vehicle is snapped there
    /// (`absSnapTo`, which keeps its motion) unless it is already within
    /// 1e-5 of it, and the client answers at once with where its vehicle now
    /// is (`ServerboundMoveVehiclePacket.fromEntity`), outside its tick's own.
    pub(super) fn remote_move_vehicle(&mut self, position: [f64; 3], yaw: f32, pitch: f32) {
        let at = Vec3::new(position[0], position[1], position[2]);
        // `player.getRootVehicle()`: the correction names the root of the
        // player's stack, and only answers when that root is this client's
        // to move (`isLocalInstanceAuthoritative`).
        let chain = self.riding_chain();
        let Some(&root) = chain.last() else {
            return;
        };
        if !self.root_vehicle_authoritative(&chain) {
            return;
        }
        let reply = if self.mobs.iter().any(|m| m.id == root) {
            let id = root;
            let i = self.mobs.iter().position(|m| m.id == id).unwrap();
            if self.correct_vehicle(id, self.mobs[i].position, at) {
                let m = &mut self.mobs[i];
                let (yaw, pitch) = snapped_rotation(yaw, pitch);
                m.position = snapped_position(at);
                m.previous = m.position;
                (m.yaw, m.previous_yaw) = (yaw, yaw);
                (m.head_pitch, m.previous_head_pitch) = (pitch, pitch);
            }
            let m = &self.mobs[i];
            self.vehicle_move(id, mount_move(m))
        } else {
            let Some(i) = self.boats.iter().position(|b| b.id == root) else {
                return;
            };
            let b = &self.boats[i];
            if self.correct_vehicle(b.id, b.position, at) {
                self.boats.update(i, |b| {
                    let (yaw, pitch) = snapped_rotation(yaw, pitch);
                    b.position = snapped_position(at);
                    b.previous = b.position;
                    (b.yaw, b.previous_yaw) = (yaw, yaw);
                    b.pitch = pitch;
                    b.previous_pitch = pitch;
                });
            }
            let b = &self.boats[i];
            self.vehicle_move(b.id, boat_move(b))
        };
        self.send(reply);
    }

    /// `ClientPacketListener.handleTeleportEntity`: only the driver handles
    /// a correction here. Observers take the normal entity packet path.
    pub(super) fn remote_teleport_vehicle(&mut self, p: &play::TeleportEntity) -> bool {
        let id = p.id as u32;
        if self.riding != Some(id) {
            return false;
        }
        if self.driven_mount().is_some() {
            self.remote_teleport_driven_mount(p);
            return true;
        }
        if !self.controls_boat(id) {
            return false;
        }
        let Some(i) = self.boats.iter().position(|b| b.id == id) else {
            return false;
        };
        if self.teleport_driven_vehicle(p, Some(i)) {
            let seat = self.player_boat_seat(i);
            if let Some(player) = self.player.as_mut() {
                player.position = seat;
                self.previous_position = seat;
            }
            self.send(self.vehicle_move(id, boat_move(&self.boats[i])));
        }
        true
    }

    /// `ClientPacketListener.handleTeleportEntity`: an interpolated mount
    /// carries its rider on subsequent ticks. A snap seats and answers now.
    pub(super) fn remote_teleport_driven_mount(&mut self, p: &play::TeleportEntity) {
        if self.teleport_driven_vehicle(p, None) {
            self.position_rider();
            if let Some(player) = &self.player {
                self.previous_position = player.position;
            }
            let m = self.mob_index.get(&self.mobs, p.id as u32).unwrap();
            self.send(self.vehicle_move(m.id, mount_move(m)));
        }
    }

    /// `AbstractBoat.handleEntityEvent`: 71 and 72, a bubble column dragging
    /// the boat down or throwing it up (`handleBubbleColumnEffect`, which the
    /// client applies to the boat it drives).
    pub(super) fn remote_boat_event(&mut self, id: i32, event: i8) {
        let drag_down = event == super::boats::BUBBLE_DOWN_EVENT;
        if !drag_down && event != super::boats::BUBBLE_UP_EVENT {
            return;
        }
        if let Some(i) = self.boats.iter().position(|b| b.id == id as u32) {
            self.handle_bubble_column_effect(i, drag_down);
        }
    }

    /// `AbstractBoat.tick`: the part that reaches bubble columns, for every
    /// boat on a client: `status`, the two `applyEffectsFromBlocks` (a boat
    /// above a column may splash; the boat the player drives is lifted or
    /// dragged by a column it is inside) and `tickBubbleColumn`'s wobble from
    /// the synched bubble time, followed by the oars on boats this client does not drive.
    pub(super) fn tick_remote_boat_bubbles(&mut self) {
        for i in 0..self.boats.len() {
            let driven = self.controls_boat(self.boats[i].id);
            if !driven {
                // `AbstractBoat.tick`: the non-authoritative copy carries no
                // cached motion into the next time this player drives it.
                self.boats.update(i, |b| b.velocity = Vec3::ZERO);
                self.boats.update(i, |b| b.delta_rotation = 0.0);
                self.refresh_boat_status(i);
            }
            let touches = self.boat_bubble_columns(i);
            for _ in 0..2 {
                for &column in &touches {
                    if column.surface {
                        if self.boat_splash_roll(i) {
                            self.boat_bubble_splash(i);
                        }
                    } else if driven {
                        self.boat_inside_bubble_column(i, column);
                    }
                }
            }
            self.boats.update(i, super::boats::Boat::tick_bubble_wobble);
            if !driven {
                self.boats
                    .update(i, |b| Self::tick_boat_paddles(b, &mut self.audio, false));
            }
        }
    }

    /// `Entity.getKnownMovement` for a camera pick. The server's motion is
    /// independent of the client's interpolation between position updates.
    pub(super) fn camera_pick_movement(&self, id: u32) -> Vec3 {
        use super::entity::{Entity as _, EntityHandle, with_entity};

        let Some(handle) = self.native_walk_entity(id) else {
            return Vec3::ZERO;
        };
        let velocity = with_entity!(self, handle, e => e.velocity());
        let rider = match handle {
            EntityHandle::Cart(_) => return super::vehicle_teleport::cart_known_movement(velocity),
            EntityHandle::Mob(i) => self.mobs[i].extra.rider,
            EntityHandle::Boat(i) => self.boats[i].listed_passengers.first().copied(),
            _ => None,
        };
        let Some(rider) = rider else { return velocity };
        let Some(remote) = &self.remote else {
            return velocity;
        };
        if rider == remote.entity_id as u32 {
            if matches!(handle, EntityHandle::Boat(_))
                || self.driven_mount().is_some_and(|m| m.id == id)
            {
                return self.player.as_ref().map_or(velocity, |p| p.velocity);
            }
            return velocity;
        }
        if remote.player_uuid(rider).is_some()
            && let Some(player) = self.mobs.iter().find(|m| m.id == rider)
        {
            if let EntityHandle::Mob(i) = handle {
                let m = &self.mobs[i];
                let steer = super::mounts::steering_item(
                    m.species(),
                    player.extra.main_hand_id(),
                    player.extra.off_hand_id(),
                );
                if !client_moves(m, true, steer) {
                    return velocity;
                }
            }
            return player.velocity;
        }
        velocity
    }

    /// Whether this client moves `m`, the mount the player rides: as its
    /// first passenger (`AbstractHorse.getControllingPassenger`), on its
    /// saddle (`isLocalInstanceAuthoritative`).
    fn drives(&self, m: &Mob) -> bool {
        self.riding == Some(m.id)
            && client_moves(
                m,
                self.remote.as_ref().is_some_and(|r| r.first_passenger),
                self.steers_mount(m),
            )
    }

    fn steers_mount(&self, m: &Mob) -> bool {
        super::mounts::steering_item(
            m.species(),
            self.held().map(|s| s.item.as_ref()),
            self.offhand.as_ref().map(|s| s.item.as_ref()),
        )
    }

    /// The mount this client moves, if the player rides one.
    pub(super) fn driven_mount(&self) -> Option<&Mob> {
        let id = self.riding?;
        self.mobs.iter().find(|m| m.id == id && self.drives(m))
    }

    /// `LivingEntity.travelRidden`, then `LocalPlayer.aiStep`, on the
    /// controlling client. The vehicle ticks before its passenger
    /// (`ClientLevel.tickNonPassenger`), so the mount moves (`tickRidden`,
    /// then `travel`) on what the rider's previous tick left: `xxa`/`zza` from
    /// `applyInput` (the keys through `modifyInput`: ×0.98, square movement),
    /// the sprint and the jump `onPlayerJump` set. Only then does this tick's
    /// aiStep read the keys, send a released jump (`sendRidingJump`) and run
    /// `onPlayerJump`, for the mount's next tick. Moving on this tick's keys
    /// put every ridden move a tick ahead of the server's view of the input.
    fn drive_mount(&mut self, i: usize, keys: Keys, jump: f32) {
        self.native_client_mob_size_at(i);
        let steer = self.steers_mount(&self.mobs[i]);
        let (yaw, pitch) = (self.yaw, self.pitch);
        // The first ridden tick reads what the player's last walking tick applied.
        let walked = self.player.as_ref().map_or([0.0; 2], |p| p.applied_input);
        let m = &mut self.mobs[i];
        let last = m.rider.unwrap_or(equine::Rider {
            strafe: walked[0],
            forward: walked[1],
            ..Default::default()
        });
        // tickRidden reads the controller's look as it is now.
        m.rider = Some(equine::Rider {
            yaw,
            pitch,
            steer,
            client: false,
            ..last
        });
        let before = self.step_driven_mount(i);
        let mut mob = self.mobs.remove(i);
        mob.extra.client_side = true;
        let mut events = Vec::new();
        self.with_client_motion_random(|game| {
            let mut lent = horizon_client::health::LentLevel::take(&mut game.world);
            let hooks = game.damage_hooks.client_side();
            let world = game.mob_world_base(&[]);
            let mut level = game.predicting_damage_level(&mut lent, &hooks);
            mob.tick(&world, &mut level, &mut events);
            lent.give_back(&mut game.world);
        });
        if let Some(old) = before {
            let [x, y, z] = old.position;
            mob.previous = Vec3::new(x, y, z);
            mob.previous_yaw = old.yaw;
            mob.previous_head_pitch = old.pitch;
        }
        // Only the server's packets take the mount away.
        mob.removed = false;
        self.mobs.insert(i, mob);
        // LocalPlayer.aiStep, after the vehicle's tick.
        if jump > 0.0
            && let Some(id) = self.remote.as_ref().map(|r| r.entity_id)
        {
            self.send(riding_jump(id, self.mount.jump_scale));
        }
        let [strafe, forward] = horizon_client::input::modify_input(keys.direction(), None, None);
        // The rider's sprint state, not the key: Camel.getRiddenSpeed reads
        // `controller.isSprinting()`, which keeps the double-tapped sprint
        // after the key is let go (`shouldStopRunSprinting` decides the end).
        let sprinting = self.player.as_ref().is_some_and(|p| p.sprinting);
        let m = &mut self.mobs[i];
        if jump > 0.0 && equine::is_equine(m.species()) {
            // `onPlayerJump`: the mount slides on the rider's keys and rears
            // while the server does the same.
            equine::on_player_jump(m);
        }
        // playerJumpPendingScale waits for the ground (the tick spends it).
        let pending = m.rider.map_or(0.0, |r| r.jump);
        m.rider = Some(equine::Rider {
            strafe,
            forward,
            yaw,
            pitch,
            jump: if jump > 0.0 { jump } else { pending },
            steer,
            sprint: sprinting,
            jumping: keys.jump,
            sneak: keys.shift,
            client: false,
        });
        // What the mount's tick shows on this client: its particles and its
        // local sounds. Its footsteps, gallops, breaths and splashes are the
        // server's (#20784).
        events.retain(heard_on_client);
        let _ = self.handle_mob_events(events);
    }
    /// The client-side `DamageLevel` a predicted mount tick runs with, carrying the synced tags.
    pub(in crate::game) fn predicting_damage_level<'a>(
        &'a self,
        lent: &'a mut horizon_client::health::LentLevel,
        hooks: &'a horizon_client::health::DamageHooks,
    ) -> horizon_client::health::DamageLevel<'a> {
        horizon_client::health::DamageLevel::lent(
            &self.world,
            self.pack.assets.registry,
            lent,
            self.native_tag_items(),
            None,
            hooks,
        )
        .on_client(true)
    }
}

/// Whether an event of the mount this client moves takes effect on this
/// client. `Entity.playSound` is `level().playSound(null, ...)`, and
/// `ClientLevel.playSeededSound` plays only what excludes the local player,
/// so a `null` one is silent here: the rider hears the copy the server
/// broadcasts from its own `vehicle.move` (`handleMoveVehicle`).
/// `ClientLevel.gameEvent` does nothing. Particles (`addParticle`),
/// `playLocalSound` and level events stay.
fn heard_on_client(e: &MobEvent) -> bool {
    !matches!(
        e,
        MobEvent::Sound(..)
            | MobEvent::SourcedSound(..)
            | MobEvent::SoundId(..)
            | MobEvent::ProfessionWorkSound(..)
            | MobEvent::BoundSound { .. }
            | MobEvent::GameEvent { .. }
            | MobEvent::LandingGameEvent { .. }
    )
}

/// Whether a player's client moves `m`, the mount it rides
/// (`isLocalInstanceAuthoritative`): a saddled horse, donkey, mule or camel
/// it is the first passenger of (`AbstractHorse.getControllingPassenger`),
/// or a harnessed adult Happy Ghast it is the first passenger of
/// (`HappyGhast.getControllingPassenger`: wearing body armor, player on
/// top, not on a still timeout — the rider steers it with `travelRidden`
/// on their own client, and the mount goes to the server as `MoveVehicle`),
/// or a saddled nautilus it is the first passenger of
/// (`AbstractNautilus.getControllingPassenger`: a vanilla server zeroes its
/// own copy's motion and waits for those moves).
fn client_moves(m: &Mob, first_passenger: bool, steer: bool) -> bool {
    if !first_passenger || !m.alive() {
        return false;
    }
    if equine::moved_by_rider(m.species()) && m.extra.saddled() {
        return !matches!(
            m.species(),
            horizon_client::mobs::Species::Pig | horizon_client::mobs::Species::Strider
        ) || steer;
    }
    if horizon_client::mobs::nautilus::is_nautilus(m.species()) {
        return m.extra.saddled();
    }
    m.species() == horizon_client::mobs::Species::HappyGhast
        && happy_ghast::harnessed_adult(m)
        && !happy_ghast::on_still_timeout(m)
}

/// `LocalPlayer.sendRidingJump`: START_RIDING_JUMP with
/// `floor(getJumpRidingScale() * 100)`, as `onPlayerJump` gets it.
fn riding_jump(player: i32, scale: f32) -> S {
    S::PlayerCommand(play::PlayerCommand {
        id: player,
        action: 3,
        data: (scale * 100.0).floor() as i32,
    })
}

/// `ServerboundMoveVehiclePacket.fromEntity`: the boat supplies its own
/// pitch and ground flag. An active handler overrides the placed pose.
fn boat_move(b: &super::boats::Boat) -> S {
    S::MoveVehicle(play::MoveVehicleRequest {
        position: b.position.components(),
        yaw: b.yaw,
        pitch: b.pitch,
        on_ground: b.on_ground,
    })
}

/// `ServerboundMoveVehiclePacket.fromEntity` for a living mount.
fn mount_move(m: &Mob) -> S {
    S::MoveVehicle(play::MoveVehicleRequest {
        position: m.position.components(),
        yaw: m.yaw,
        pitch: m.head_pitch,
        on_ground: m.on_ground,
    })
}

/// `ClientPacketListener.handleMoveVehicle`: compare to the client target,
/// with the same widened float threshold as the packet listener.
pub(super) fn snap_needed(position: Vec3, target: Vec3) -> bool {
    target.distance(position) > f64::from(1.0e-5_f32)
}

/// `Entity.absSnapTo(x, y, z)`: X and Z kept inside the world's 3e7 border.
fn snapped_position(at: Vec3) -> Vec3 {
    Vec3::new(at.x.clamp(-3.0e7, 3.0e7), at.y, at.z.clamp(-3.0e7, 3.0e7))
}

/// `Entity.absSnapRotationTo`: the yaw wrapped by 360, the pitch clamped to
/// ±90 first.
fn snapped_rotation(yaw: f32, pitch: f32) -> (f32, f32) {
    (yaw % 360.0, pitch.clamp(-90.0, 90.0) % 360.0)
}

#[cfg(test)]
#[path = "remote_vehicles/creative_flight_tests.rs"]
mod creative_flight_tests;

#[cfg(test)]
#[path = "remote_vehicles/boat_boarding_tests.rs"]
mod boat_boarding_tests;
#[cfg(test)]
#[path = "remote_vehicles/correction_tests.rs"]
mod correction_tests;

/// Avatar's VEHICLE attachment scales independently of the vehicle's seat.
fn generic_player_seat(at: glam::DVec3, before: glam::DVec3, scale: f32) -> (Vec3, Vec3) {
    let offset = 0.6 * f64::from(scale);
    (
        Vec3::new(at.x, at.y - offset, at.z),
        Vec3::new(before.x, before.y - offset, before.z),
    )
}

#[cfg(test)]
mod tests {
    #[test]
    fn local_player_on_block_display_and_interaction() {
        for kind in ["minecraft:block_display", "minecraft:interaction"] {
            let at = glam::DVec3::new(10.5, -59.5, 0.5);
            let before = glam::DVec3::new(10.0, -59.0, 0.5);
            let (seat, previous) = super::generic_player_seat(at, before, 1.0);
            assert_eq!(
                seat,
                horizon_core::geometry::Vec3::new(10.5, -60.1, 0.5),
                "{kind}"
            );
            assert_eq!(
                previous,
                horizon_core::geometry::Vec3::new(10.0, -59.6, 0.5),
                "{kind}"
            );
            let (scaled, _) = super::generic_player_seat(at, before, 2.0);
            assert_eq!(scaled.y, -60.7, "{kind}");
        }
    }

    use super::*;
    use horizon_client::mobs::MobTypes;

    #[test]
    #[ignore = "requires prepared resources and the vanilla mount-control reference"]
    fn steering_mount_control_matches_vanilla() {
        use super::super::{
            Audio, Options, Progress, Settings, execution_role::ExecutionRole, load_resources,
        };
        use horizon_client::{items::ItemStack, motion::PlayerMotion};
        use horizon_protocol::connection::Pipe;
        let root = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
        // The harness supplies a fresh oracle result; ordinary ignored-test runs use
        // the same 26.3 oracle's recorded cases.
        let reference = std::env::var_os("HORIZON_MOUNT_CONTROL_REFERENCE")
            .map(|path| std::fs::read(path).unwrap())
            .unwrap_or_else(|| include_bytes!("mount_control_reference.json").to_vec());
        let rows: Vec<serde_json::Value> = serde_json::from_slice(&reference).unwrap();
        assert_eq!(rows.len(), 32, "missing vanilla control cases");
        let settings = Settings::default();
        let loaded = load_resources(
            horizon_assets::resource_source::ResourceRoot::directory(root.clone()),
            Vec::new(),
            None,
            &root,
            &settings,
            std::time::Instant::now(),
            false,
            crate::game::execution_role::ExecutionRole::IntegratedServer,
            &Progress::new(),
            &mut |_, _| unreachable!("no menu handoff"),
        )
        .unwrap();
        let mut options = Options::parse(std::iter::empty()).unwrap().unwrap();
        options.resources = root.clone();
        options.execution_role = ExecutionRole::Client;
        let mut game = Game::new(
            &loaded.resources,
            loaded.pack,
            loaded.gui.unwrap(),
            options,
            settings,
            Audio::silent(&horizon_assets::resource_source::ResourceSource::directory(
                root.clone(),
            )),
            None,
        )
        .unwrap();
        let (client, _server) = Pipe::pair();
        game.connect_local(client, "SteeringTest").unwrap();
        game.remote.as_mut().unwrap().joined = true;
        game.player = Some(PlayerMotion::new(game.motion, Vec3::new(0.5, 300.0, 0.5)).unwrap());
        let types = MobTypes::load(&root).unwrap();
        for row in rows {
            let kind = row["kind"].as_str().unwrap();
            let t = std::sync::Arc::new(types.types[&format!("minecraft:{kind}")].clone());
            let mut m = Mob::new(7, t, Vec3::new(0.5, 300.0, 0.5), 0.0);
            if row["saddled"].as_bool().unwrap() {
                m.set_saddle(Some(ItemStack::new("minecraft:saddle", 1)));
            }
            let stick = if kind == "pig" {
                "minecraft:carrot_on_a_stick"
            } else {
                "minecraft:warped_fungus_on_a_stick"
            };
            let wrong = if kind == "pig" {
                "minecraft:warped_fungus_on_a_stick"
            } else {
                "minecraft:carrot_on_a_stick"
            };
            let hand = row["hand"].as_str().unwrap();
            game.inventory[game.selected] = match hand {
                "main" => Some(ItemStack::new(stick, 1)),
                "wrong" => Some(ItemStack::new(wrong, 1)),
                _ => None,
            };
            game.offhand = (hand == "off").then(|| ItemStack::new(stick, 1));
            game.mobs.clear();
            game.mobs.push(m);
            game.riding = Some(7);
            game.remote.as_mut().unwrap().first_passenger = row["first"].as_bool().unwrap();
            let controlled = row["controlled"].as_bool().unwrap();
            assert_eq!(game.driven_mount().is_some(), controlled, "{row}");
            let packets = game.remote_vehicle_packets();
            assert_eq!(packets.len(), usize::from(controlled), "{row}");
            if controlled {
                assert!(matches!(packets[0], S::MoveVehicle(_)), "{row}");
                let before = game.mobs[0].position;
                assert!(game.remote_ride(Keys::default(), 0).unwrap());
                let m = &game.mobs[0];
                assert_eq!(
                    f64::from(m.ai.zza),
                    row["forward"].as_f64().unwrap(),
                    "{row}"
                );
                assert!(m.position.z > before.z, "{row}: mount did not move forward");
                match &game.remote_vehicle_packets()[0] {
                    S::MoveVehicle(p) => assert_eq!(
                        p.position,
                        [m.position.x, m.position.y, m.position.z],
                        "{row}"
                    ),
                    packet => panic!("wrong movement packet: {packet:?}"),
                }
            }
            // The server reads the same held-item requirement, then waits for
            // this controlling client's MoveVehicle rather than traveling twice.
            if row["first"].as_bool().unwrap() {
                assert!(game.tick_mount_riding(Keys::default()));
                game.mobs[0].rider.as_mut().unwrap().client = true;
            } else {
                game.mobs[0].rider = None;
            }
            assert_eq!(
                equine::moved_by_client(&game.mobs[0]),
                !row["server_simulates"].as_bool().unwrap(),
                "{row}"
            );
            if controlled {
                let mut server_mount = game.mobs[0].clone();
                let before = server_mount.position;
                let mut test_level = horizon_client::health::TestLevel::new(0);
                *test_level.random() = game.world.random.clone();
                let mut events = Vec::new();
                server_mount.tick(
                    &game.mob_world_base(&[]),
                    &mut test_level.level(),
                    &mut events,
                );
                assert_eq!(
                    server_mount.position, before,
                    "server traveled twice: {row}"
                );
            }
        }
    }

    /// A mob of the prepared resources' type `kind` (None without them).
    fn mob(kind: &str) -> Option<Mob> {
        let root = std::env::var_os("HORIZON_TEST_RESOURCES")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| {
                std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                    .join("../../.local/horizon-client")
                    .join(horizon_core::VANILLA_VERSION)
            });
        let types = MobTypes::load(&root).ok()?;
        let t = std::sync::Arc::new(types.types.get(kind)?.clone());
        Some(Mob::new(7, t, Vec3::new(1.5, 64.0, -2.5), 0.0))
    }

    /// #2920: on a vanilla server the rider's client moves a saddled horse,
    /// donkey, mule or camel; a pig without its stick, a llama, an unsaddled horse or a second
    /// passenger's ride is the server's.
    #[test]
    fn the_rider_moves_a_saddled_horse_on_its_client() {
        for kind in ["horse", "donkey", "mule", "camel", "pig", "llama"] {
            let Some(mut m) = mob(&format!("minecraft:{kind}")) else {
                return;
            };
            assert!(!client_moves(&m, true, false), "{kind} without a saddle");
            m.set_saddle(Some(horizon_client::items::ItemStack::new(
                "minecraft:saddle",
                1,
            )));
            let horse = matches!(kind, "horse" | "donkey" | "mule" | "camel");
            assert_eq!(client_moves(&m, true, false), horse, "{kind}");
            assert!(
                !client_moves(&m, false, false),
                "{kind} behind another rider"
            );
        }
    }

    /// #4107: on a vanilla server the rider's client moves a harnessed adult
    /// Happy Ghast (`getControllingPassenger`); an unharnessed one, a baby
    /// or a second passenger's ride is the server's.
    #[test]
    fn the_rider_moves_a_harnessed_ghast_on_its_client() {
        let Some(mut m) = mob("minecraft:happy_ghast") else {
            return;
        };
        assert!(!client_moves(&m, true, false), "ghast without a harness");
        m.extra
            .set_body(Some("minecraft:white_happy_ghast_harness".into()));
        assert!(client_moves(&m, true, false), "harnessed adult");
        assert!(!client_moves(&m, false, false), "behind another rider");
        m.extra.age = -1;
        assert!(!client_moves(&m, true, false), "baby ghast");
    }

    /// #20756: on a vanilla server the rider's client moves a saddled
    /// nautilus or zombie nautilus (`AbstractNautilus.getControllingPassenger`);
    /// the server zeroes its own copy and waits for `MoveVehicle`. An
    /// unsaddled one or a second passenger's ride is the server's.
    #[test]
    fn the_rider_moves_a_saddled_nautilus_on_its_client() {
        for kind in ["minecraft:nautilus", "minecraft:zombie_nautilus"] {
            let Some(mut m) = mob(kind) else {
                return;
            };
            assert!(!client_moves(&m, true, false), "{kind} without a saddle");
            m.extra.set_saddled(true);
            assert!(client_moves(&m, true, false), "saddled {kind}");
            assert!(
                !client_moves(&m, false, false),
                "{kind} behind another rider"
            );
        }
    }

    /// The mount ticks before its rider (`ClientLevel.tickNonPassenger`): it
    /// moves on the input the rider's previous tick applied (`zza`, the key
    /// ×0.98 through `LocalPlayer.modifyInput`), so a press reaches it a tick
    /// late and a release a tick late too, as the server's anticheats expect.
    #[test]
    #[ignore = "daily"]
    fn a_driven_horse_moves_on_the_riders_last_tick_input() {
        use super::super::{
            Audio, Options, Progress, Settings, execution_role::ExecutionRole, load_resources,
        };
        use horizon_client::{items::ItemStack, motion::PlayerMotion};
        use horizon_protocol::connection::Pipe;
        let root = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
        let settings = Settings::default();
        let loaded = load_resources(
            horizon_assets::resource_source::ResourceRoot::directory(root.clone()),
            Vec::new(),
            None,
            &root,
            &settings,
            std::time::Instant::now(),
            false,
            ExecutionRole::IntegratedServer,
            &Progress::new(),
            &mut |_, _| unreachable!("no menu handoff"),
        )
        .unwrap();
        let mut options = Options::parse(std::iter::empty()).unwrap().unwrap();
        options.resources = root.clone();
        options.execution_role = ExecutionRole::Client;
        let mut game = Game::new(
            &loaded.resources,
            loaded.pack,
            loaded.gui.unwrap(),
            options,
            settings,
            Audio::silent(&horizon_assets::resource_source::ResourceSource::directory(
                root.clone(),
            )),
            None,
        )
        .unwrap();
        let (client, _server) = Pipe::pair();
        game.connect_local(client, "RiderTest").unwrap();
        game.remote.as_mut().unwrap().joined = true;
        game.remote.as_mut().unwrap().first_passenger = true;
        game.player = Some(PlayerMotion::new(game.motion, Vec3::new(0.5, 300.0, 0.5)).unwrap());
        let types = MobTypes::load(&root).unwrap();
        let t = std::sync::Arc::new(types.types["minecraft:horse"].clone());
        let mut horse = Mob::new(7, t, Vec3::new(0.5, 300.0, 0.5), 0.0);
        horse.set_saddle(Some(ItemStack::new("minecraft:saddle", 1)));
        game.mobs.push(horse);
        game.riding = Some(7);
        let forward = Keys {
            forward: true,
            ..Keys::default()
        };
        let zza = |game: &mut Game, keys| {
            assert!(game.remote_ride(keys, 0).unwrap());
            game.mobs[0].ai.zza
        };
        assert_eq!(zza(&mut game, forward), 0.0, "the press waits a tick");
        assert_eq!(zza(&mut game, forward), 0.98, "modifyInput's 0.98");
        assert_eq!(
            zza(&mut game, Keys::default()),
            0.98,
            "the release waits a tick"
        );
        assert_eq!(zza(&mut game, Keys::default()), 0.0);
    }

    /// The rider's client walks its horse (`Entity.move` runs there too, as
    /// it is authoritative), but `AbstractHorse.playStepSound` is
    /// `level().playSound(null, ...)`, which `ClientLevel.playSeededSound`
    /// leaves silent: the steps the rider hears are the server's (#20784).
    #[test]
    #[ignore = "daily"]
    fn a_driven_horse_leaves_its_steps_to_the_server() {
        use super::super::{
            Audio, Options, Progress, Settings, execution_role::ExecutionRole, load_resources,
        };
        use horizon_client::{items::ItemStack, motion::PlayerMotion};
        use horizon_protocol::connection::Pipe;
        let root = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
        let settings = Settings::default();
        let loaded = load_resources(
            horizon_assets::resource_source::ResourceRoot::directory(root.clone()),
            Vec::new(),
            None,
            &root,
            &settings,
            std::time::Instant::now(),
            false,
            ExecutionRole::IntegratedServer,
            &Progress::new(),
            &mut |_, _| unreachable!("no menu handoff"),
        )
        .unwrap();
        let mut options = Options::parse(std::iter::empty()).unwrap().unwrap();
        options.resources = root.clone();
        options.execution_role = ExecutionRole::Client;
        let mut game = Game::new(
            &loaded.resources,
            loaded.pack,
            loaded.gui.unwrap(),
            options,
            settings,
            Audio::silent(&horizon_assets::resource_source::ResourceSource::directory(
                root.clone(),
            )),
            None,
        )
        .unwrap();
        let (client, _server) = Pipe::pair();
        game.connect_local(client, "StepTest").unwrap();
        game.remote.as_mut().unwrap().joined = true;
        game.remote.as_mut().unwrap().first_passenger = true;
        let stone = game
            .pack
            .assets
            .registry
            .default_state("minecraft:stone")
            .unwrap()
            .0;
        let mut chunk = horizon_client::chunk::Chunk::empty(0, 0);
        for x in 0..16 {
            for z in 0..16 {
                chunk.set(x, 63, z, stone);
            }
        }
        game.world.chunks.insert((0, 0), std::sync::Arc::new(chunk));
        let start = Vec3::new(0.5, 64.0, 0.5);
        game.player = Some(PlayerMotion::new(game.motion, start).unwrap());
        let types = MobTypes::load(&root).unwrap();
        let t = std::sync::Arc::new(types.types["minecraft:horse"].clone());
        let mut horse = Mob::new(7, t, start, 0.0);
        horse.set_saddle(Some(ItemStack::new("minecraft:saddle", 1)));
        horse.on_ground = true;
        game.mobs.push(horse);
        game.riding = Some(7);
        // Facing +z (yaw 0), the horse walks south along the chunk.
        game.yaw = 0.0;
        game.audio.heard.clear();
        let forward = Keys {
            forward: true,
            ..Keys::default()
        };
        for _ in 0..30 {
            assert!(game.remote_ride(forward, 0).unwrap());
        }
        let walked = game.mobs[0].position.z - start.z;
        assert!(walked > 2.0, "the client walks the horse: {walked}");
        assert!(game.mobs[0].ai.steps.move_dist > 1.5, "it walked steps");
        let heard: Vec<_> = game
            .audio
            .heard
            .keys()
            .filter(|k| k.starts_with("minecraft:entity.horse."))
            .collect();
        assert!(heard.is_empty(), "the client plays no step: {heard:?}");
    }

    /// #2920: a released jump with the bar's percentage (`sendRidingJump`).
    #[test]
    fn the_rider_sends_its_mounts_moves_and_jumps() {
        match riding_jump(42, 0.75) {
            S::PlayerCommand(p) => assert_eq!((p.id, p.action, p.data), (42, 3, 75)),
            other => panic!("{other:?}"),
        }
    }
}

#[cfg(test)]
mod plugin_seat_tests {
    #[test]
    #[ignore = "daily"]
    fn controlling_client_copies_sneak_press_and_release_into_rider() {
        use horizon_client::sprint::Keys;
        crate::game::mounts::sneak_dismount_tests::with_horse(|game, horse, _, _| {
            game.riding = Some(horse);
            for shift in [true, false] {
                let i = game.mobs.iter().position(|m| m.id == horse).unwrap();
                // Exercise client prediction itself, not the server input assignment.
                game.drive_mount(
                    i,
                    Keys {
                        shift,
                        ..Keys::default()
                    },
                    0.0,
                );
                let input = game.mobs[i]
                    .rider
                    .expect("prediction stores next tick's input");
                assert_eq!(input.sneak, shift);
                assert!(!input.client, "the controlling client simulates this mount");
            }
        });
    }

    #[test]
    #[ignore = "daily"]
    fn local_rider_uses_attachments_and_follows_a_moving_seat_chain() {
        use crate::game::{Audio, Game, Options, Progress, Settings, load_resources};
        use horizon_client::{mobs::Mob, motion::PlayerMotion, sprint::Keys};
        use horizon_core::geometry::Vec3;
        let root = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
        let settings = Settings::default();
        let loaded = load_resources(
            horizon_assets::resource_source::ResourceRoot::directory(root.clone()),
            Vec::new(),
            None,
            &root,
            &settings,
            std::time::Instant::now(),
            false,
            crate::game::execution_role::ExecutionRole::IntegratedServer,
            &Progress::new(),
            &mut |_, _| unreachable!(),
        )
        .unwrap();
        let mut options = Options::parse(std::iter::empty()).unwrap().unwrap();
        options.resources = root.clone();
        options.execution_role = crate::game::execution_role::ExecutionRole::IntegratedServer;
        let mut game = Game::new(
            &loaded.resources,
            loaded.pack,
            loaded.gui.unwrap(),
            options,
            settings,
            Audio::silent(&horizon_assets::resource_source::ResourceSource::directory(
                root.clone(),
            )),
            None,
        )
        .unwrap();
        game.player = Some(PlayerMotion::new(game.motion, Vec3::ZERO).unwrap());
        let mut stand =
            horizon_client::entities::ArmorStand::new(42, Vec3::new(2.0, 64.0, 3.0), 0.0);
        stand.marker = true;
        game.armor_stands.push(stand);
        game.riding = Some(42);
        assert!(game.remote_ride(Keys::default(), 0).unwrap());
        let close = |actual: f64, expected: f64| {
            assert!((actual - expected).abs() < 1e-6, "{actual} != {expected}")
        };
        // EntityAttachments: zero-height marker minus Avatar's 0.6 attachment.
        close(game.player.as_ref().unwrap().position.y, 63.4);
        game.armor_stands[0].marker = false;
        game.armor_stands[0].small = true;
        game.remote_ride(Keys::default(), 0).unwrap();
        close(game.player.as_ref().unwrap().position.y, 64.3875);
        game.armor_stands[0].small = false;
        game.remote_ride(Keys::default(), 0).unwrap();
        close(game.player.as_ref().unwrap().position.y, 65.375);
        let kind = game.res.player_type().clone().unwrap();
        game.mobs
            .push(Mob::new(43, kind, Vec3::new(5.0, 70.0, 6.0), 0.0));
        game.armor_stands[0].marker = true;
        game.armor_stands[0].vehicle = Some(43);
        for at in [Vec3::new(5.0, 70.0, 6.0), Vec3::new(12.0, 72.0, -4.0)] {
            game.mobs[0].position = at;
            // No manual position_riders call: local ride must resolve the chain itself.
            game.remote_ride(Keys::default(), 0).unwrap();
            let p = game.player.as_ref().unwrap().position;
            close(p.x, at.x);
            close(p.z, at.z);
            close(p.y, at.y + 1.2);
        }
        // Direct riding and a scaled avatar share the same attachment calculation.
        game.riding = Some(43);
        game.mobs[0].extra.model_scale = 1.5;
        game.remote_ride(Keys::default(), 0).unwrap();
        close(game.player.as_ref().unwrap().position.y, 74.1);
        game.mobs.clear();
        game.armor_stands.clear();
        assert!(!game.remote_ride(Keys::default(), 0).unwrap());
        assert_eq!(game.riding, None);
    }

    #[test]
    fn client_cycle_check_rejects_self_ancestors_and_existing_loops() {
        use super::super::remote::PassengerSeat;
        use std::collections::HashMap;

        let mut graph = HashMap::new();
        graph.insert(
            2,
            PassengerSeat {
                vehicle: 1,
                index: 0,
            },
        );
        graph.insert(
            3,
            PassengerSeat {
                vehicle: 2,
                index: 0,
            },
        );

        assert!(super::would_form_client_cycle(&graph, 3, 3));
        assert!(super::would_form_client_cycle(&graph, 3, 2));
        assert!(super::would_form_client_cycle(&graph, 3, 1));
        assert!(!super::would_form_client_cycle(&graph, 3, 4));
        assert!(!super::would_form_client_cycle(&graph, 1, 4));

        // Pre-existing loop terminates and refuses new attachments.
        graph.insert(
            1,
            PassengerSeat {
                vehicle: 3,
                index: 0,
            },
        );
        assert!(super::would_form_client_cycle(&graph, 3, 4));
    }
}

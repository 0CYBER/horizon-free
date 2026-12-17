//! `ClientPacketListener.handleSetEntityPassengersPacket`: passenger-list
//! rebuilds, equine mount view snaps (`AbstractHorse.addPassenger`), and boat
//! boarding yaw adoption.

use super::{Game, snapped_rotation, would_form_client_cycle};
use horizon_client::{keybinds, mobs::equine, text::Text};
use horizon_core::geometry::Vec3;

/// `Entity.absSnapRotationTo` through `Entity.setYRot`/`setXRot`: each axis
/// discards a non-finite value independently, then copies the resulting angle
/// into its previous-tick counterpart (`yRotO`/`xRotO`).
pub(super) fn snap_entity_rotation(
    yaw: &mut f32,
    previous_yaw: &mut f32,
    pitch: &mut f32,
    previous_pitch: &mut f32,
    target_yaw: f32,
    target_pitch: f32,
) {
    let (y, x) = snapped_rotation(target_yaw, target_pitch);
    if y.is_finite() {
        *yaw = y;
    }
    *previous_yaw = *yaw;
    // Guard on the target itself: `snapped_rotation` clamps an infinite
    // pitch to ±90, which would otherwise pass the finite check below.
    if target_pitch.is_finite() && x.is_finite() {
        *pitch = x;
    }
    *previous_pitch = *pitch;
}

impl Game<'_> {
    /// `ClientPacketListener.handleSetEntityPassengersPacket`: who rides
    /// `vehicle` now. The local player gets in or out; mobs and other
    /// players sit where the server keeps them.
    pub(in crate::game) fn remote_set_passengers(&mut self, vehicle: i32, passengers: &[i32]) {
        let Some(me) = self.remote.as_ref().map(|r| r.entity_id) else {
            return;
        };
        // An unknown vehicle, dragon part, marker or ominous item spawner
        // cannot accept passengers and leaves existing rides alone.
        if !self.client_packet_entity_exists(vehicle)
            || !self.client_vehicle_accepts_passengers(vehicle)
        {
            return;
        }
        let vehicle_id = vehicle as u32;
        // `AbstractHorse.addPassenger` snaps every passenger to
        // `(getViewYRot(0.0F), getViewXRot(0.0F))` = `(yHeadRotO, xRotO)` on
        // every passenger-list rebuild (`ejectPassengers` then `startRiding`).
        let equine_view = self
            .mobs
            .iter()
            .find(|m| m.id == vehicle_id && equine::is_equine(m.species()))
            .map(|m| (m.previous_head_yaw, m.previous_head_pitch));
        // Who rode it before, from the riders-only map, so seating the new
        // list looks up just them and the listed ids instead of scanning
        // every tracked entity (thousands of falling blocks included).
        let previous: Vec<i32> = self
            .remote
            .as_ref()
            .map(|r| {
                r.passenger_vehicles
                    .iter()
                    .filter(|(_, seat)| seat.vehicle == vehicle_id)
                    .map(|(passenger, _)| *passenger as i32)
                    .collect()
            })
            .unwrap_or_default();
        if let Some(r) = self.remote.as_mut() {
            r.passenger_vehicles
                .retain(|_, seat| seat.vehicle != vehicle_id);
        }
        let mut accepted: Vec<i32> = Vec::with_capacity(passengers.len());
        let mut riders = std::collections::HashSet::with_capacity(passengers.len());
        for &passenger in passengers {
            if !self.client_packet_entity_exists(passenger) || !riders.insert(passenger) {
                continue;
            }
            let passenger_id = passenger as u32;
            let cyclic = self.remote.as_ref().is_none_or(|r| {
                would_form_client_cycle(&r.passenger_vehicles, vehicle_id, passenger_id)
            });
            if cyclic {
                riders.remove(&passenger);
                continue;
            }
            let index = accepted.len();
            accepted.push(passenger);
            if let Some(r) = self.remote.as_mut() {
                r.passenger_vehicles.insert(
                    passenger_id,
                    super::super::remote::PassengerSeat {
                        vehicle: vehicle_id,
                        index,
                    },
                );
            }
        }
        self.remote_seat_passengers(vehicle_id, &accepted, &previous);
        let player_controls = accepted.first().is_some_and(|&id| {
            self.remote
                .as_ref()
                .is_some_and(|r| r.level_player(id).is_some())
        });
        let listed: Vec<u32> = accepted.iter().map(|&p| p as u32).collect();
        if let Some(i) = self.boats.iter().position(|b| b.id == vehicle_id) {
            self.boats.update(i, |boat| {
                boat.paddle_controller = player_controls;
                // AbstractBoat.positionRider seats each by its place in this list.
                boat.listed_passengers = listed;
            });
        }

        for m in &mut self.mobs {
            // `Entity.isVehicle` (the saddle reins of a ridden horse): the
            // server sends no rider on the mob itself, only this list.
            if m.id == vehicle_id {
                m.extra.rider = accepted.first().map(|&p| p as u32);
            }
            if m.extra.mount == Some(vehicle_id) && !riders.contains(&(m.id as i32)) {
                m.extra.mount = None;
                m.extra.passenger = false;
            } else if riders.contains(&(m.id as i32)) {
                m.extra.mount = Some(vehicle_id);
                m.extra.passenger = true;
                if m.id != me as u32
                    && let Some((mount_yaw, mount_pitch)) = equine_view
                {
                    snap_entity_rotation(
                        &mut m.yaw,
                        &mut m.previous_yaw,
                        &mut m.head_pitch,
                        &mut m.previous_head_pitch,
                        mount_yaw,
                        mount_pitch,
                    );
                }
            }
        }
        for (id, display) in &mut self.text_displays {
            if riders.contains(id) {
                display.vehicle = Some(vehicle_id);
            } else if display.vehicle == Some(vehicle_id) {
                display.vehicle = None;
            }
        }
        for a in &mut self.armor_stands {
            if riders.contains(&(a.id as i32)) {
                a.vehicle = Some(vehicle_id);
                // `AbstractHorse.addPassenger` snaps every `Entity` passenger,
                // armor stands included; a stand keeps no `xRotO`, so its
                // previous pitch snaps into a scratch copy.
                if let Some((mount_yaw, mount_pitch)) = equine_view {
                    let mut scratch_pitch = a.pitch;
                    snap_entity_rotation(
                        &mut a.yaw,
                        &mut a.previous_yaw,
                        &mut a.pitch,
                        &mut scratch_pitch,
                        mount_yaw,
                        mount_pitch,
                    );
                }
            } else if a.vehicle == Some(vehicle_id) {
                a.vehicle = None;
            }
        }
        for (&id, i) in &mut self.interactions {
            if riders.contains(&id) {
                i.vehicle = Some(vehicle_id);
            } else if i.vehicle == Some(vehicle_id) {
                i.vehicle = None;
            }
        }
        let aboard = riders.contains(&me);
        if aboard && let Some(r) = self.remote.as_mut() {
            r.first_passenger = accepted.first() == Some(&me);
            r.passenger_index = accepted.iter().position(|&p| p == me).unwrap_or(0);
        }
        if aboard {
            if let Some((mount_yaw, mount_pitch)) = equine_view {
                snap_entity_rotation(
                    &mut self.yaw,
                    &mut self.rope_rot_old.0,
                    &mut self.pitch,
                    &mut self.rope_rot_old.1,
                    mount_yaw,
                    mount_pitch,
                );
                self.snap_player_model_rotation();
            }
            if self.riding != Some(vehicle_id) {
                self.riding = Some(vehicle_id);
                // ClientPacketListener.handleSetEntityPassengersPacket: getting
                // into a boat (any wood, chest boat or raft) turns the view to
                // its heading: `yRotO`, `yRot` and `yHeadRot` take its yaw.
                if let Some(boat) = self.boats.iter().find(|b| b.id == vehicle_id) {
                    let yaw = boat.yaw;
                    if yaw.is_finite() {
                        self.yaw = yaw;
                        self.rope_rot_old.0 = yaw;
                    }
                    if let Some(m) = self.player_model.as_mut() {
                        if yaw.is_finite() {
                            m.previous_yaw = yaw;
                            m.head_yaw = yaw;
                        }
                        m.yaw = self.yaw;
                        m.extra.mount = None;
                        m.extra.vehicle_body = None;
                    }
                } else if let Some(mount) = self.mobs.iter().find(|m| m.id == vehicle_id) {
                    let (prev_body, body) = (mount.previous_body_yaw, mount.body_yaw);
                    if let Some(m) = self.player_model.as_mut() {
                        m.extra.mount = Some(vehicle_id);
                        m.extra.vehicle_body = Some((vehicle_id, prev_body, body));
                    }
                } else if let Some(m) = self.player_model.as_mut() {
                    m.extra.mount = None;
                    m.extra.vehicle_body = None;
                }
                // ClientPacketListener.handleSetEntityPassengersPacket: boarding says how to get off,
                // on the overlay and to the narrator.
                let key = if self.cushions.iter().any(|c| c.id == vehicle_id) {
                    "mount.sit"
                } else {
                    "mount.onboard"
                };
                let message = Text::translate(
                    key,
                    &[keybinds::display_name(self.settings.keys.get("key.sneak"))],
                );
                self.say_system_now(&message);
                self.titles.set_overlay(message, false);
                if let Some(i) = self.carts.iter().position(|c| c.id == vehicle_id) {
                    self.carts.update(i, |c| c.passenger_yaw_delta = 0.0);
                }
                if let Some(p) = self.player.as_mut() {
                    p.velocity = Vec3::ZERO;
                    p.fall_distance = 0.0;
                }
            }
        } else if self.riding == Some(vehicle_id) {
            // The server takes the player out, then teleports it.
            self.riding = None;
            if let Some(m) = self.player_model.as_mut() {
                m.extra.mount = None;
                m.extra.vehicle_body = None;
            }
            if let Some(m) = self.mob_index.get_mut(&mut self.mobs, vehicle_id) {
                m.rider = None;
            }
            // HappyGhast.removePassenger: a still timeout of 10 (the server's
            // STAYS_STILL confirms it), and the rider lands on top of the ghast
            // (`place_ghast_under`).
            if let Some(m) = self.mobs.iter_mut().find(|m| {
                m.id == vehicle_id && m.species() == horizon_client::mobs::Species::HappyGhast
            }) {
                m.extra.counter = 10;
                if let Some(r) = self.remote.as_mut() {
                    r.ghast_dismount = Some(vehicle_id);
                }
            }
        }
    }

}

#[cfg(test)]
mod tests {
    use super::snap_entity_rotation;

    #[test]
    fn snap_entity_rotation_wraps_clamps_and_discards_non_finite_per_axis() {
        let (mut yaw, mut prev_yaw, mut pitch, mut prev_pitch) = (10.0, 5.0, 25.0, 20.0);
        snap_entity_rotation(
            &mut yaw,
            &mut prev_yaw,
            &mut pitch,
            &mut prev_pitch,
            530.5,
            100.0,
        );
        assert_eq!(
            (yaw, prev_yaw, pitch, prev_pitch),
            (170.5, 170.5, 90.0, 90.0)
        );

        // Non-finite pitch leaves pitch untouched while still snapping yaw.
        snap_entity_rotation(
            &mut yaw,
            &mut prev_yaw,
            &mut pitch,
            &mut prev_pitch,
            -45.0,
            f32::NAN,
        );
        assert_eq!(
            (yaw, prev_yaw, pitch, prev_pitch),
            (-45.0, -45.0, 90.0, 90.0)
        );

        // An infinite pitch is discarded, not clamped to ±90, while yaw snaps.
        snap_entity_rotation(
            &mut yaw,
            &mut prev_yaw,
            &mut pitch,
            &mut prev_pitch,
            30.0,
            f32::INFINITY,
        );
        assert_eq!((yaw, prev_yaw, pitch, prev_pitch), (30.0, 30.0, 90.0, 90.0));

        // Non-finite yaw leaves yaw untouched while still snapping pitch.
        snap_entity_rotation(
            &mut yaw,
            &mut prev_yaw,
            &mut pitch,
            &mut prev_pitch,
            f32::INFINITY,
            -120.0,
        );
        assert_eq!(
            (yaw, prev_yaw, pitch, prev_pitch),
            (30.0, 30.0, -90.0, -90.0)
        );
    }
}

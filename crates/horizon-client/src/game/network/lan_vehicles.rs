//! Boats and minecarts for a server's players: LAN guests, players on a
//! dedicated server, and single player's window on its server thread.
//!
//! A player aims at a vehicle, item frame, armor stand or painting as at a
//! mob (`ServerGamePacketListenerImpl.handleInteract`), and the game's own
//! code for it runs as that player (`AbstractBoat.interact` seats it,
//! `VehicleEntity.hurtServer` breaks the vehicle). A boat is driven by its
//! rider's client (`handleMoveVehicle`, `handlePaddleBoat`); a minecart moves
//! here with the rider's input (`ServerPlayer.getLastClientMoveIntent`).
//! Sneaking gets out (`Player.rideTick`: `wantsToStopRiding`), and the client
//! is teleported where the player lands (`ServerPlayer.dismountTo`).
use super::{Dim, Game, Keys, lan::LanHost, minecarts};
use horizon_client::collisions::SceneCollisions;
use horizon_client::lan::guest::Guest;
use horizon_client::lan::hub::{VehicleEffect, no_blocks_in};
use horizon_core::geometry::{Aabb, Axis, Vec3};
use horizon_protocol::{
    packets::play::{self, Clientbound as C},
    text::translatable,
};
use horizon_world::entity_move::MoverType;

/// `PlayerInput` flags, as the server player's client last sent them.
pub(super) fn input_keys(flags: u8) -> Keys {
    Keys {
        forward: flags & 1 != 0,
        backward: flags & 2 != 0,
        left: flags & 4 != 0,
        right: flags & 8 != 0,
        jump: flags & 16 != 0,
        shift: flags & 32 != 0,
        sprint: flags & 64 != 0,
        ..Keys::default()
    }
}

fn corners(b: Aabb) -> ([f64; 3], [f64; 3]) {
    let (lo, hi) = (b.min_position(), b.max_position());
    ([lo.x, lo.y, lo.z], [hi.x, hi.y, hi.z])
}

/// A boat or minecart a server player rode, followed for
/// `native_vehicle_moved`.
pub(super) struct WatchedVehicle {
    pub(super) id: u32,
    pub(super) dim: Dim,
    /// The server player it carries now.
    rider: Option<u128>,
    /// Where the hook last heard of it.
    at: [f64; 3],
    /// Ticks it has stood still.
    still: u32,
}

#[cfg(test)]
impl WatchedVehicle {
    pub(super) fn stub(id: u32, dim: Dim) -> Self {
        Self {
            id,
            dim,
            rider: None,
            at: [0.0; 3],
            still: 0,
        }
    }
}

impl Game<'_> {
    /// Where the boat or minecart `id` of this level is.
    fn watched_vehicle_position(&self, id: u32) -> Option<[f64; 3]> {
        let at = |v: Vec3| [v.x, v.y, v.z];
        self.boats
            .iter()
            .find(|b| b.id == id)
            .map(|b| at(b.position))
            .or_else(|| {
                self.carts
                    .iter()
                    .find(|c| c.id == id)
                    .map(|c| at(c.position))
            })
    }

    /// `VehicleMoveEvent` for the boats and minecarts server players ride
    /// (and left less than ten seconds ago): once a tick, after they moved.
    pub(super) fn tick_vehicle_watch(&mut self) {
        let riders: Vec<(u32, u32, u128)> = self.lan.as_ref().map_or_else(Vec::new, |h| {
            h.hub
                .guests
                .iter()
                .filter_map(|g| Some((g.vehicle?, g.conn, g.uuid)))
                .collect()
        });
        if riders.is_empty() && self.watched_vehicles.is_empty() {
            return;
        }
        let dim = self.dim;
        for &(id, _, uuid) in &riders {
            let Some(at) = self.watched_vehicle_position(id) else {
                continue;
            };
            match self.watched_vehicles.iter_mut().find(|w| w.id == id) {
                Some(w) => (w.dim, w.rider) = (dim, Some(uuid)),
                None => self.watched_vehicles.push(WatchedVehicle {
                    id,
                    dim,
                    rider: Some(uuid),
                    at,
                    still: 0,
                }),
            }
        }
        let mut kept = Vec::new();
        // (rider's connection and UUID, vehicle type, from, to)
        let mut moved = Vec::new();
        for mut w in std::mem::take(&mut self.watched_vehicles) {
            // Another level's vehicle is told of on that level's tick.
            if w.dim != dim {
                kept.push(w);
                continue;
            }
            // Broken, or gone from this level.
            let Some(now) = self.watched_vehicle_position(w.id) else {
                continue;
            };
            let rider = riders.iter().find(|r| r.0 == w.id);
            w.rider = rider.map(|r| r.2);
            if now != w.at {
                let from = std::mem::replace(&mut w.at, now);
                w.still = 0;
                let kind = self.target_type(
                    self.level_entity(w.id as i32)
                        .unwrap_or(super::commands::Target::Boat(w.id)),
                );
                moved.push((rider.map(|r| (r.1, r.2)), kind, from, now));
            } else {
                w.still += 1;
                if w.rider.is_none() && w.still > 200 {
                    continue;
                }
            }
            kept.push(w);
        }
        self.watched_vehicles = kept;
        // The rider's state is swapped in for the call, so the helpers reach
        // them; a vehicle nobody rides is told of with nobody swapped in.
        for (rider, kind, from, to) in moved {
            let Some((conn, uuid)) = rider else {
                self.native_vehicle_moved(None, &kind, from, to);
                continue;
            };
            let hook = |game: &mut Self| game.native_vehicle_moved(Some(uuid), &kind, from, to);
            if self.lan_acting == Some(conn) {
                hook(self);
            } else {
                self.as_guest(conn, hook);
            }
        }
    }

    /// The box of a pickable non-mob object, and
    /// the point an interact packet's location is measured from (the
    /// client's `remote_object_hit` uses the same points).
    pub(super) fn object_target(&self, id: i32) -> Option<([f64; 3], [f64; 3], [f64; 3])> {
        let at = |v: Vec3| [v.x, v.y, v.z];
        let centre = |p: [i32; 3]| p.map(|v| f64::from(v) + 0.5);
        if let Some(i) = self.interactions.get(&id) {
            let (lo, hi) = corners(i.bounds());
            return Some((lo, hi, at(i.position)));
        }
        if let Some(row) = self
            .remote
            .as_ref()
            .and_then(|r| r.general_entities.shown(id))
        {
            let (width, height) = super::general::general_type_catalog().dimensions(row.type_slot);
            let half = width / 2.0;
            let p = row.position;
            return Some((
                [p[0] - half, p[1], p[2] - half],
                [p[0] + half, p[1] + height, p[2] + half],
                p,
            ));
        }
        let id = crate::game::wire_entity_id_to_u32(id);
        if let Some(row) = self.general_row(id)
            && !self
                .persist
                .removals
                .contains(&crate::game::commands::Target::General(id))
        {
            use super::entity::Entity as _;
            let (lo, hi) = corners(row.bounds());
            return Some((lo, hi, at(row.position)));
        }
        // The level's own `minecraft:interaction`: on a server this game holds the
        // entity itself, with the width and height it was summoned with.
        if let Some(o) = self.others.iter().find(|o| o.id == id)
            && let Some(state) = o.interaction
        {
            let (lo, hi) = corners(state.bounds(o.position));
            return Some((lo, hi, at(o.position)));
        }
        if let Some(b) = self.boats.iter().find(|b| b.id == id) {
            let (lo, hi) = corners(b.bounds());
            return Some((lo, hi, at(b.position)));
        }
        if let Some(c) = self.carts.iter().find(|c| c.id == id) {
            let (lo, hi) = corners(c.bounds());
            return Some((lo, hi, at(c.position)));
        }
        if let Some(tnt) = self.tnts.iter().find(|tnt| tnt.id == id) {
            let (lo, hi) = corners(tnt.bounds());
            return Some((lo, hi, at(tnt.position)));
        }
        if let Some(a) = self.armor_stands.iter().find(|a| a.id == id) {
            let (lo, hi) = corners(a.bounds());
            return Some((lo, hi, at(a.position)));
        }
        if let Some(c) = self.cushions.iter().find(|c| c.id == id) {
            let (lo, hi) = corners(Aabb::new(
                Vec3::new(c.position.x - 0.5, c.position.y, c.position.z - 0.5),
                Vec3::new(c.position.x + 0.5, c.position.y + 0.25, c.position.z + 0.5),
            ));
            return Some((lo, hi, at(c.position)));
        }
        if let Some(f) = self.item_frames.iter().find(|f| f.id == id) {
            let (lo, hi) = f.bounds();
            return Some((lo, hi, centre(f.pos)));
        }
        let p = self.paintings.iter().find(|p| p.id == id)?;
        let (lo, hi) = p.bounds();
        Some((lo, hi, centre(p.pos)))
    }

    /// The vehicles the server's players ride: they move with their riders,
    /// not in `tick_boats` and `tick_carts`.
    pub(super) fn guest_vehicles(&self) -> Vec<u32> {
        self.lan.as_ref().map_or_else(Vec::new, |h| {
            h.hub.guests.iter().filter_map(|g| g.vehicle).collect()
        })
    }

    /// Returns the live vehicle for guest `conn`, checking suspended outer turns in `lan_outer_ridings`.
    pub(super) fn guest_current_vehicle(&self, conn: u32) -> Option<u32> {
        if let Some(pos) = self.lan_guest_swaps.iter().position(|&c| c == conn) {
            if pos + 1 < self.lan_outer_ridings.len() {
                return self.lan_outer_ridings[pos + 1];
            } else if Some(conn) == self.lan_acting {
                return self.riding;
            }
        }
        self.lan.as_ref()?.hub.guest(conn)?.vehicle
    }

    /// Returns the live vehicle for the host.
    pub(super) fn host_current_vehicle(&self) -> Option<u32> {
        if self.lan_acting.is_some() {
            self.lan_outer_ridings.first().copied().flatten()
        } else {
            self.riding
        }
    }

    /// Whether a server player other than the one acting rides `vehicle`
    /// (`Entity.canAddPassenger`: a boat or minecart seats one player here).
    pub(super) fn ridden_by_guest(&self, vehicle: u32) -> bool {
        let other_guest = self.lan.as_ref().is_some_and(|h| {
            h.hub.guests.iter().any(|g| {
                Some(g.conn) != self.lan_acting
                    && self.guest_current_vehicle(g.conn) == Some(vehicle)
            })
        });
        let host_rides = self.lan_acting.is_some() && self.host_current_vehicle() == Some(vehicle);
        other_guest || host_rides
    }
    /// Whether a server player rides `vehicle` (`Entity.isPassenger`: a
    /// passenger does not use a portal on its own, the vehicle carries it
    /// across, `Entity.teleportCrossDimension`).
    pub(super) fn guest_rides(&self, vehicle: u32) -> bool {
        self.lan
            .as_ref()
            .is_some_and(|h| h.hub.guests.iter().any(|g| g.vehicle == Some(vehicle)))
    }

    /// The first passenger controls the mount according to its current equipment.
    fn guest_drives_mount(&self, g: &Guest, m: &horizon_client::mobs::Mob) -> bool {
        if !m.rider.is_some_and(|r| r.client) || !self.first_player_on(m.id, g.entity_id as u32) {
            return false;
        }
        let main = g.inventory.get(g.selected).and_then(Option::as_ref);
        let steer = self.mount_steering(
            m,
            main.map(|s| s.item.as_ref()),
            g.offhand.as_ref().map(|s| s.item.as_ref()),
        );
        super::remote_vehicles::client_moves(m, true, steer)
    }

    /// The boats and mounts a server player's client moves (`Entity.getControllingPassenger` is a
    /// `ServerPlayer`), each with that player's connection.
    pub(super) fn vehicles_clients_move(&self) -> Vec<(u32, u32)> {
        let boat = |vehicle| self.boats.iter().any(|b| b.id == vehicle);
        let mut driven = Vec::new();
        // The acting player's vehicle and hands are in the player's place for the turn.
        if let (Some(conn), Some(vehicle), Some(player)) =
            (self.lan_acting, self.riding, self.lan_acting_entity)
            && self.first_player_on(vehicle, player)
            && (boat(vehicle)
                || self.mobs.iter().any(|m| {
                    m.id == vehicle
                        && super::remote_vehicles::client_moves(m, true, self.steers_mount(m))
                }))
        {
            driven.push((vehicle, conn));
        }
        let Some(host) = self.lan.as_ref() else {
            return driven;
        };
        for g in host.hub.guests.iter().filter(|g| host.hub.here(g)) {
            if let Some(vehicle) = g.vehicle
                && Some(g.conn) != self.lan_acting
                && (boat(vehicle) && self.first_player_on(vehicle, g.entity_id as u32)
                    || self
                        .mobs
                        .iter()
                        .any(|m| m.id == vehicle && self.guest_drives_mount(g, m)))
            {
                driven.push((vehicle, g.conn));
            }
        }
        driven
    }

    /// `ServerGamePacketListenerImpl.tickPlayer`: the vehicle's last good
    /// position is where it is now, so a move the server made (a piston, a
    /// push) is not held against the rider's next move, which would fail, be
    /// sent back, and fail again on every answer. The first good position is
    /// this tick's too, and only its controlling passenger's (`lastVehicle`).
    fn take_vehicle_baseline(&mut self, conn: u32) {
        let Some(g) = self.lan.as_ref().and_then(|host| host.hub.guest(conn)) else {
            return;
        };
        let vehicle = g.vehicle;
        let at = vehicle.and_then(|v| {
            let boat = self.boats.iter().find(|b| b.id == v);
            boat.map(|b| b.position).or_else(|| {
                self.mobs
                    .iter()
                    .find(|m| m.id == v && self.guest_drives_mount(g, m))
                    .map(|m| m.position)
            })
        });
        let good = at.map(|p| [p.x, p.y, p.z]);
        let first = vehicle
            .filter(|&v| self.guest_controls_vehicle(conn, v))
            .zip(good);
        if let Some(host) = self.lan.as_mut() {
            host.hub.update_guest(conn, |g| {
                g.vehicle_good = good.or(g.vehicle_good);
                g.vehicle_first_good = first;
            });
        }
    }

    /// Vanilla's connections tick after the level's: what moved a ridden
    /// vehicle since its rider's turn (a gateway arrival, a moving piston) is
    /// in the position the next moves are measured from.
    pub(in crate::game) fn take_vehicle_baselines(&mut self) {
        let riders: Vec<u32> = self.lan.as_ref().map_or_else(Vec::new, |host| {
            host.hub
                .guests
                .iter()
                .filter(|g| g.vehicle.is_some() && host.hub.here(g))
                .map(|g| g.conn)
                .collect()
        });
        for conn in riders {
            self.take_vehicle_baseline(conn);
        }
    }

    /// `Player.rideTick` for a server player, before its moves this tick:
    /// it stays in its seat, steers its minecart, or gets out.
    pub(super) fn guest_vehicle_tick(&mut self, conn: u32) {
        let Some(host) = self.lan.as_ref() else {
            return;
        };
        let Some(gi) = host.hub.guests.iter().position(|g| g.conn == conn) else {
            return;
        };
        let g = &host.hub.guests[gi];
        let Some(vehicle) = g.vehicle else {
            if g.vehicle_first_good.is_some() {
                let host = self.lan.as_mut().unwrap();
                host.hub.guests.update(gi, |g| g.vehicle_first_good = None);
            }
            return;
        };
        if self.persist.removed_vehicles.contains_key(&vehicle)
            || self.target_removed(&super::commands::Target::General(vehicle))
        {
            // A canceled destruction dismount still owns the removed object.
            // Retry in the player's tick, not by silently dropping the edge.
            self.as_guest(conn, |game| game.stop_riding());
            return;
        }
        let (keys, dead) = (input_keys(g.input), g.dead || g.health <= 0.0);
        let seat_y = g.seat_y;
        let boat = self.boats.iter().position(|b| b.id == vehicle);
        // Choose the seat before swapping this guest into the window player's slot.
        let boat_seat = usize::from(boat.is_some() && !self.guest_controls_vehicle(conn, vehicle));
        let cart = self.carts.iter().any(|c| c.id == vehicle);
        let mount = self.mobs.iter().any(|m| m.id == vehicle);
        let cushion = self.cushions.iter().any(|c| c.id == vehicle);
        let seat = self.player_vehicle_seat(vehicle).is_some();
        let gone = boat.is_none() && !cart && !mount && !cushion && !seat;
        // `LivingEntity.dismountVehicle` off a removed vehicle: out of the floor a seat on a
        // dropped item or an arrow is sunk into.
        if gone
            && !dead
            && let Some((_, y)) = seat_y.filter(|&(id, _)| id == vehicle)
        {
            self.as_guest(conn, |game| game.dismount_removed_vehicle(y));
            return;
        }
        let Some(host) = self.lan.as_mut() else {
            return;
        };
        // The vehicle is gone (broken, in another level) or the rider died:
        // its client drops it with the entity or the death screen.
        if dead || gone {
            host.hub.guests.update(gi, |g| {
                g.stop_riding();
            });
            return;
        }
        let mut ejected = false;
        if let Some(i) = boat {
            // `Entity.ejectPassengers`: every player in the boat must see
            // the request; the common boat tick clears it once nobody rides.
            ejected = self.boats[i].eject_riders;
        }
        // Getting out goes through leave_guest, which tells the client and
        // teleports it (ServerPlayer.dismountTo).
        let seat = self.as_guest(conn, |game| {
            // A cushion does not move: the rider sits on it until it sneaks
            // (`Cushion.removePassenger` plays the get-up sound).
            if game.cushions.iter().any(|c| Some(c.id) == game.riding) {
                if keys.shift {
                    game.tick_cushion_riding(keys);
                    return None;
                }
                let c = game.cushions.iter().find(|c| Some(c.id) == game.riding)?;
                let p = c.seat(game.rider_attachment());
                return Some([p.x, p.y, p.z]);
            }
            // An armor stand, a display, a marker...: the rider keeps its seat as the vehicle is
            // moved (/tp, a mod) until it sneaks.
            if game
                .riding
                .is_some_and(|id| game.player_vehicle_seat(id).is_some())
            {
                let p = game.tick_seat_riding(keys)?;
                return Some([p.x, p.y, p.z]);
            }
            if let Some(i) = game.boats.iter().position(|b| Some(b.id) == game.riding) {
                if keys.shift || ejected {
                    game.dismount(i);
                    return None;
                }
                let p = game.boat_seat(i, boat_seat, game.rider_attachment());
                return Some([p.x, p.y, p.z]);
            }
            // The minecart moves with the rider's input, and lets it out when
            // it sneaks or the cart breaks. An animal takes the rider's input
            // for its own tick (`travelRidden`), or lets it off.
            if !game.tick_cart_riding(keys) && game.tick_mount_riding(keys) {
                game.riding?;
                game.position_rider();
            }
            game.riding?;
            let p = game.player.as_ref()?.position;
            Some([p.x, p.y, p.z])
        });
        if let Some(Some(at)) = seat
            && let Some(host) = self.lan.as_mut()
        {
            host.hub.guests.update(gi, |g| {
                g.previous_position = g.position;
                g.position = at;
                // Use the vehicle's final rotation after positioning the rider.
                if let Some(yaw) = boat.map(|i| self.boats[i].yaw).or_else(|| {
                    self.mobs
                        .iter()
                        .find(|m| m.id == vehicle)
                        .filter(|m| horizon_client::mobs::riders::positions_living_body(m))
                        .map(|m| m.body_yaw)
                }) {
                    g.body_yaw = yaw;
                }
                // LivingEntity.rideTick: no vehicle's rider keeps a fall, so one that
                // boards in mid-air gets out unhurt. A rider getting out skips it.
                if let Some(m) = g.motion.as_mut() {
                    m.fall_distance = 0.0;
                }
            });
        }
        // `tickPlayer` takes the positions after `doTick`, so after the ride
        // tick that makes a new rider's client drive its mount.
        self.take_vehicle_baseline(conn);
    }

    /// The maximum passenger capacity of `vehicle`.
    pub(super) fn vehicle_capacity(&self, vehicle: u32) -> usize {
        if let Some(b) = self.boats.iter().find(|b| b.id == vehicle) {
            if b.chest { 1 } else { 2 }
        } else if let Some(m) = self.mobs.iter().find(|m| m.id == vehicle) {
            Self::mount_capacity(m.species())
        } else {
            1
        }
    }

    /// After an interaction: a player that got into a vehicle sits in it,
    /// and its last good vehicle position is where the vehicle is.
    pub(super) fn guest_boarded(&mut self, conn: u32, before: Option<u32>) {
        let Some((gi, vehicle)) = self.lan.as_ref().and_then(|host| {
            let gi = host.hub.guests.iter().position(|g| g.conn == conn)?;
            let vehicle = host.hub.guests[gi].vehicle?;
            Some((gi, vehicle))
        }) else {
            return;
        };
        if before == Some(vehicle) {
            return;
        }
        let capacity = self.vehicle_capacity(vehicle);
        let host_riders = usize::from(self.host_current_vehicle() == Some(vehicle));
        let guest_riders = self.lan.as_ref().map_or(0, |host| {
            host.hub
                .guests
                .iter()
                .filter(|g| self.guest_current_vehicle(g.conn) == Some(vehicle))
                .count()
        });
        let mob_riders = self
            .mobs
            .iter()
            .filter(|m| m.extra.mount == Some(vehicle) && !m.removed && m.alive())
            .count();
        if host_riders + guest_riders + mob_riders > capacity {
            if let Some(host) = self.lan.as_mut() {
                let value = before;
                host.hub.guests.update(gi, |guest| guest.vehicle = value);
            }
            return;
        }
        let below = self.guest_attachment(conn);
        let at = self
            .boats
            .iter()
            .position(|b| b.id == vehicle)
            .map(|i| {
                let seat = usize::from(!self.guest_controls_vehicle(conn, vehicle));
                (self.boats[i].position, self.boat_seat(i, seat, below))
            })
            .or_else(|| {
                self.carts
                    .iter()
                    .find(|c| c.id == vehicle)
                    .map(|c| (c.position, minecarts::player_seat(c.position, below)))
            })
            .or_else(|| {
                self.cushions
                    .iter()
                    .find(|c| c.id == vehicle)
                    .map(|c| (c.position, c.seat(below)))
            })
            .or_else(|| {
                self.player_vehicle_seat(vehicle)
                    .map(|s| (s.position, s.player_seat(below)))
            });
        if let Some((p, seat)) = at {
            let Some(host) = self.lan.as_mut() else {
                return;
            };
            host.hub.guests.update(gi, |g| {
                g.vehicle_good = Some([p.x, p.y, p.z]);
                g.previous_position = g.position;
                g.position = [seat.x, seat.y, seat.z];
                g.on_ground = false;
            });
            return;
        }
        // An animal: the rider sits where `positionRider` puts it.
        let seat = self.as_guest(conn, |game| {
            game.position_rider();
            game.player
                .as_ref()
                .map(|p| [p.position.x, p.position.y, p.position.z])
        });
        if let Some(Some(at)) = seat
            && let Some(host) = self.lan.as_mut()
        {
            host.hub.guests.update(gi, |g| {
                g.previous_position = g.position;
                g.position = at;
                g.on_ground = false;
            });
        }
    }

    /// `ServerGamePacketListenerImpl.handleMoveVehicle`: the boat or the
    /// saddled horse its rider drives goes where the client says, unless it
    /// moved too quickly or wrongly; then it stays, and the client is told
    /// where it is.
    pub(super) fn guest_move_vehicle(&mut self, conn: u32, p: &play::MoveVehicleRequest) {
        let controls_vehicle = self
            .lan
            .as_ref()
            .and_then(|host| host.hub.guest(conn))
            .and_then(|g| g.vehicle)
            .is_none_or(|v| self.guest_controls_vehicle(conn, v));
        let Some(host) = self.lan.as_ref() else {
            return;
        };
        let Some(gi) = host.hub.guests.iter().position(|g| g.conn == conn) else {
            return;
        };
        let [x, y, z] = p.position;
        if contains_invalid_values(p.position, p.yaw, p.pitch) {
            self.lan.as_mut().unwrap().hub.kick(
                conn,
                translatable("multiplayer.disconnect.invalid_vehicle_movement", &[]),
            );
            return;
        }
        let g = &host.hub.guests[gi];
        if g.awaiting_teleport.is_some() || !g.client_loaded() {
            return;
        }
        // Only the vehicle's controlling passenger moves it: the move of a
        // player in a boat's second seat is ignored (#11541).
        if !controls_vehicle {
            return;
        }
        let owner = host.hub.singleplayer_owner == Some(g.uuid);
        let allow_flight = host.hub.config.allow_flight;
        let (vehicle, good, first) = (g.vehicle, g.vehicle_good, g.vehicle_first_good);
        let back = |host: &mut LanHost, position: Vec3, yaw: f32| {
            let packet = play::MoveVehicle {
                position: [position.x, position.y, position.z],
                yaw,
                pitch: 0.0,
            };
            host.hub.send_to(conn, &C::MoveVehicle(packet));
        };
        // Only a boat, and a mount its rider's client moves (a horse, a
        // harnessed happy ghast, a saddled nautilus), are driven by their
        // rider (getControllingPassenger); a minecart that is elsewhere
        // on the client is put back.
        let boat = vehicle.and_then(|v| self.boats.iter().position(|b| b.id == v));
        let mount = vehicle.and_then(|v| {
            self.mobs
                .iter()
                .position(|m| m.id == v && self.guest_drives_mount(g, m))
        });
        // The vehicle's id, kind, position, rotation, motion, box, step height
        // and ground.
        let (id, old, yaw, velocity, bounds, step, on_ground) = if let Some(i) = boat {
            let b = &self.boats[i];
            (
                b.id,
                b.position,
                b.yaw,
                b.velocity,
                b.bounds(),
                0.0,
                b.on_ground,
            )
        } else if let Some(i) = mount {
            let m = &self.mobs[i];
            // `maxUpStep`: its rider controls it, so at least 1.
            let step = m.max_up_step(&self.motion.attributes);
            (
                m.id,
                m.position,
                m.yaw,
                m.velocity,
                m.bounds(),
                step,
                m.on_ground,
            )
        } else {
            if let Some(c) = vehicle.and_then(|v| self.carts.iter().find(|c| c.id == v))
                && c.position.distance_squared(Vec3::new(x, y, z)) > 1.0
            {
                back(self.lan.as_mut().unwrap(), c.position, c.yaw);
            }
            return;
        };
        // `vehicle != lastVehicle`: until a tick has taken this vehicle, as on
        // the tick its rider got in, the move is ignored.
        let Some((_, first)) = first.filter(|&(taken, _)| taken == id) else {
            return;
        };
        let first = Vec3::new(first[0], first[1], first[2]);
        let good = good.map_or(old, |g| Vec3::new(g[0], g[1], g[2]));
        let target = Vec3::new(
            x.clamp(-3.0E7, 3.0E7),
            y.clamp(-2.0E7, 2.0E7),
            z.clamp(-3.0E7, 3.0E7),
        );
        // Moved too quickly: more than 10 blocks past its own motion since the tick.
        let moved = target.distance_squared(first) - velocity.length_squared();
        if moved > 100.0 && !owner {
            log::warn!("vehicle {id} moved too quickly! {moved}");
            back(self.lan.as_mut().unwrap(), old, yaw);
            return;
        }
        // A living mount on a climbable has no fall, before its move: a move
        // put back below keeps that.
        if let Some(i) = mount
            && self.mobs[i].on_climbable(&self.mob_world_base(&[]))
        {
            self.mobs[i].fall_distance = 0.0;
        }
        // vehicle.move(PLAYER, target - lastGood) with the vehicle's
        // collisions: where it can't follow the client (a quarter block off,
        // the height aside), it moved wrongly. A Player-cause move through
        // the move gate (arismoko/horizon#2414); PR 1a records the movement unchanged.
        let mut scene = SceneCollisions {
            world: &self.world,
            binding: self.collision,
            subject: None,
        };
        let wanted = target.subtract(good);
        // The vehicle's type name only if a listener asks for it (arismoko/horizon#2414: no
        // string on a move nobody listens to).
        let kind = || match (boat, mount) {
            (Some(i), _) => std::borrow::Cow::Owned(self.boats[i].entity_type()),
            (None, Some(i)) => std::borrow::Cow::Borrowed(&*self.mobs[i].kind.id),
            // Unreachable: the vehicle was a boat or a mount, or it returned.
            (None, None) => std::borrow::Cow::Borrowed(""),
        };
        let mut gate = horizon_client::move_gate::armed_with(
            &self.loop_context,
            id,
            kind,
            MoverType::Player,
            wanted,
        );
        let wanted = gate.delta();
        // A listener's decision that is not the request (arismoko/horizon#2414, ruling 5):
        // the driver is put back whatever the distance - the flag comes from
        // the gate, not from the numbers.
        let overridden = gate.overridden();
        let moved_box = bounds.move_by(target.subtract(old));
        let (resolved, free_before, free_after) =
            horizon_world::dynamic_support::with_icicle_as_dripstone(
                g.sees_icicles_as_dripstone(),
                || {
                    let resolved = horizon_client::move_gate::scene_resolve(
                        &mut gate, &mut scene, bounds, wanted, step, on_ground,
                    )
                    .unwrap_or(wanted);
                    let free_before = scene.unobstructed(bounds).unwrap_or(true);
                    // isEntityCollidingWithAnythingNew: a box that was free is not there.
                    let free_after = scene
                        .unobstructed(moved_box.deflate(Vec3::new(1.0E-5, 1.0E-5, 1.0E-5)))
                        .unwrap_or(true);
                    (resolved, free_before, free_after)
                },
            );
        let reached = old.add_vector(resolved);
        let wrongly =
            overridden || (target.x - reached.x).powi(2) + (target.z - reached.z).powi(2) > 0.0625;
        // Entity.move's applyMovementEmissionAndPlaySound runs on the server,
        // before the checks: a living mount's hoof steps, gallops and swim
        // strokes go from here to every player in range, its rider too, and
        // its step game event to the sculk around (#20784). A move put back
        // below has already stepped.
        if let Some(i) = mount {
            let mut m = self.mobs[i].clone();
            let mut steps = Vec::new();
            m.client_moved_emission(&self.mob_world_base(&[]), old, wanted, resolved, &mut steps);
            self.mobs[i] = m;
            let _ = self.handle_mob_events(steps);
        }
        // An overridden decision is put back from wherever the vehicle starts:
        // the free-old-box exemption is the distance test's (review round 1),
        // like the hub's unobstructed-start check.
        if overridden || (free_before && (wrongly || !free_after)) {
            log::warn!("vehicle {id} moved wrongly");
            back(self.lan.as_mut().unwrap(), old, yaw);
            return;
        }
        // clientVehicleIsFloating: the move didn't go down a step, the vehicle hadn't come down onto
        // something on its last move (`verticalCollisionBelow` before this one), and nothing but air is
        // around its box grown by 0.0625 and stretched 0.55 down (water holds a boat up). A flying or
        // no-gravity mount, and a server that allows flight, never float: an adult happy ghast is a
        // flying vehicle (`HappyGhast.isFlyingVehicle`). With `[anticheat] lenient_floating` (off by
        // default, the Season 3 server's rule) neither does any flying or levitating mount, nor a
        // vehicle resting on a happy ghast or a shulker.
        let lenient = self
            .lan
            .as_ref()
            .and_then(|lan| lan.hub.anticheat.as_ref())
            .is_some_and(|ac| ac.config.lenient_floating);
        let (gravity, never_floats) = match mount {
            Some(i) => {
                let m = &self.mobs[i];
                let flying =
                    m.species() == horizon_client::mobs::Species::HappyGhast && !m.is_baby();
                (
                    m.gravity_in(&self.motion.attributes),
                    m.no_gravity
                        || flying
                        || (lenient
                            && (m.kind.flags.flying || m.has_effect("minecraft:levitation"))),
                )
            }
            None => (0.04, boat.is_some_and(|i| self.boats[i].no_gravity)),
        };
        let around = moved_box
            .inflate(Vec3::new(0.0625, 0.0625, 0.0625))
            .expand_towards(Vec3::new(0.0, -0.55, 0.0));
        let corner = |max: bool| {
            [Axis::X, Axis::Y, Axis::Z].map(|a| if max { around.max(a) } else { around.min(a) })
        };
        let no_blocks = no_blocks_in(
            &self.world,
            corner(false),
            corner(true),
            &self.lan.as_ref().unwrap().hub.encoder,
        );
        let v_min = corner(false);
        let v_max = corner(true);
        let vehicle_on_solid_mob = lenient
            && self.mobs.iter().enumerate().any(|(mi, m)| {
                if mount == Some(mi) || !m.alive() {
                    return false;
                }
                let (half, top_lo, top_hi) = match m.species() {
                    horizon_client::mobs::Species::HappyGhast if !m.is_baby() => (2.0, 4.0, 4.0),
                    horizon_client::mobs::Species::Shulker => (0.5, 1.0, 1.5),
                    _ => return false,
                };
                let v_cx = (v_min[0] + v_max[0]) * 0.5;
                let v_cz = (v_min[2] + v_max[2]) * 0.5;
                let v_half = ((v_max[0] - v_min[0]) * 0.5).max((v_max[2] - v_min[2]) * 0.5);
                let reach = v_half + half;
                (v_cx - m.position.x).abs() <= reach
                    && (v_cz - m.position.z).abs() <= reach
                    && moved_box.min(Axis::Y) >= m.position.y + top_lo - 0.15
                    && moved_box.min(Axis::Y) <= m.position.y + top_hi + 0.55
            });
        self.lan.as_mut().unwrap().hub.guests.update(gi, |g| {
            // `ServerChunkCache.move` after `absSnapTo` of the accepted move.
            g.release_tickets();
            g.vehicle_good = Some([target.x, target.y, target.z]);
            let rested = std::mem::replace(
                &mut g.vehicle_rests,
                wanted.y < 0.0 && resolved.y != wanted.y,
            );
            g.vehicle_floating = wanted.y >= -0.03125
                && !rested
                && !allow_flight
                && !never_floats
                && no_blocks
                && !vehicle_on_solid_mob;
            g.vehicle_gravity = gravity;
            // handleMoveVehicle's `handlePlayerKnownMovement(clientDeltaMovement)`:
            // a rider sends no position of its own, so the move it gave its vehicle
            // is the player's known movement (ServerPlayer.getKnownSpeed), which a
            // spear charge reads as the speed it stabs with. `ClientTickEnd` keeps
            // it for the tick like any other move.
            g.set_known_movement([target.x - old.x, target.y - old.y, target.z - old.z], true);
        });
        // Entity.move records the collision-resolved path. A rejected
        // packet removes that record, so only keep accepted moves.
        let movement = horizon_client::entities::move_applies(wanted, resolved).then_some(
            horizon_world::entity_move::MovementRecord {
                from: old,
                to: reached,
                original: Some(wanted),
            },
        );
        if let Some(i) = mount {
            let mut m = self.mobs[i].clone();
            let mut events = Vec::new();
            let mut lent = horizon_client::health::LentLevel::take(&mut self.world);
            let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let w = self.mob_world_base(&[]);
                if !m.no_physics
                    && let Some(record) = movement
                {
                    m.extra.client_moves.get_or_insert_default().add(record);
                }
                // absSnapTo: where and how its rider's client turned it; the
                // rider sits on it from its own ride tick.
                let delta = target.subtract(m.position);
                m.position = target;
                m.extra.turned_from.get_or_insert([m.yaw, m.head_pitch]);
                m.yaw = p.yaw;
                m.head_pitch = p.pitch;
                // setOnGroundWithMovement and the fall check with the client's
                // ground and move: a landing hurts the horse and its riders.
                let mut level = horizon_client::health::DamageLevel::lent(
                    &self.world,
                    &self.pack.assets.registry,
                    &mut lent,
                    Some(self.items()),
                    Some(&self.pack.block_registries),
                    &self.damage_hooks,
                )
                .with_attributes(&self.motion.attributes)
                .with_epoch(self.native_lifecycle.epoch())
                .with_entity_attachments(&self.entity_attachments);
                m.client_moved_fall(&w, &mut level, delta, p.on_ground, &mut events);
            }));
            lent.give_back(&mut self.world);
            if let Err(panic) = outcome {
                std::panic::resume_unwind(panic);
            }
            self.mobs[i] = m;
            // propagateFallToPassengers reaches the guests through `host`: it is out
            // of `self.lan` while their packet is handled.
            let falls: Vec<_> = events
                .iter()
                .filter_map(|e| match *e {
                    horizon_client::mobs::MobEvent::FallToPassengers {
                        mob,
                        distance,
                        modifier,
                        source,
                    } => Some((mob, distance, modifier, source)),
                    _ => None,
                })
                .collect();
            // LivingEntity.checkFallDamage's landing crumbs go to every player
            // (`sendParticles`), the guests too.
            let (dust, events): (Vec<_>, Vec<_>) = events
                .into_iter()
                .partition(|e| matches!(e, horizon_client::mobs::MobEvent::LandingDust { .. }));
            for e in dust {
                if let horizon_client::mobs::MobEvent::LandingDust {
                    state,
                    at,
                    count,
                    speed,
                } = e
                {
                    self.landing_dust(state, Vec3::new(at[0], at[1], at[2]), count, speed);
                }
            }
            let _ = self.handle_mob_events(events);
            for (mob, distance, modifier, source) in falls {
                let riders: Vec<u32> = self
                    .lan
                    .as_ref()
                    .unwrap()
                    .hub
                    .guests
                    .iter()
                    .filter(|g| g.vehicle == Some(mob))
                    .map(|g| g.conn)
                    .collect();
                for conn in riders {
                    self.guest_hit_by(conn, |g| g.rider_fall_damage(distance, modifier, source));
                }
            }
            return;
        }
        let Some(i) = boat else {
            return;
        };
        self.boats.update(i, |b| {
            if let Some(record) = movement {
                b.client_moves.get_or_insert_default().add(record);
            }
            b.previous = old;
            // A player-driven boat keeps no delta movement on the server:
            // `AbstractBoat.tick`'s non-authoritative branch zeroes it every
            // tick and `vehicle.move(PLAYER, …)` restitutes from that zero.
            // Storing the client's displacement here instead would broadcast
            // it as `SetEntityMotion` (the tracker's velocity), and the
            // `floatBoat` snap displacement on land→water entry then plunges
            // the driver's boat under water, where it sticks.
            b.velocity = Vec3::ZERO;
            b.position = target;
            b.previous_yaw = b.yaw;
            b.previous_pitch = b.pitch;
            b.yaw = p.yaw;
            b.on_ground = p.on_ground;
            horizon_client::entities::check_body_support(
                &mut SceneCollisions {
                    world: &self.world,
                    binding: self.collision,
                    subject: None,
                },
                b.position,
                b.bounds(),
                b.on_ground,
                Some(target.subtract(old)),
                None,
                &mut b.support,
            );
        });
        self.record_boat_end_portal_contact(id, old, reached, target, moved_box);
        // The fall check uses the client's actual displacement and the
        // last fluid sample. The server walks the accepted moves at tick time.
        let fall = self.boat_fall(&self.boats[i], target.y - old.y);
        self.boats.update(i, |b| b.fall_distance = fall);
        let below = self.guest_attachment(conn);
        let seat = self.boat_seat(i, 0, below);
        let Some(host) = self.lan.as_mut() else {
            return;
        };
        host.hub.guests.update(gi, |g| {
            g.previous_position = g.position;
            g.position = [seat.x, seat.y, seat.z];
        });
    }

    /// How far below a vehicle's passenger point the guest `conn` sits.
    fn guest_attachment(&mut self, conn: u32) -> f64 {
        self.as_guest_here(conn, |game| game.rider_attachment())
            .unwrap_or(horizon_client::mobs::riders::attachment_points::AVATAR_VEHICLE)
    }

    /// `Entity.getControllingPassenger` of a vehicle a server player rides: a
    /// boat has two seats, and only its first player passenger drives it. The
    /// window player sits first when it rides; of the server's players it is
    /// the one that got in first.
    pub(super) fn guest_controls_vehicle(&self, conn: u32, vehicle: u32) -> bool {
        self.riding != Some(vehicle)
            && self
                .lan
                .as_ref()
                .is_some_and(|host| vehicle_driver(&host.hub.guests, vehicle) == Some(conn))
    }

    /// `AbstractBoat.onAboveBubbleColumn`'s splash source when a guest drives
    /// the boat: `Entity.gameEvent(SPLASH, getControllingPassenger())` names
    /// the controlling player, guest or window player alike. `None` when no
    /// guest drives it (the window player, a mob, or nobody: the caller
    /// answers those itself).
    pub(super) fn boat_guest_driver_context(
        &self,
        vehicle: u32,
    ) -> Option<horizon_client::sculk::Context> {
        let conn = self
            .lan
            .as_ref()
            .and_then(|host| vehicle_driver(&host.hub.guests, vehicle))?;
        self.guest_controls_vehicle(conn, vehicle)
            .then(|| self.guest_player_context(conn, None))
            .flatten()
    }

    /// `handlePaddleBoat`: the paddles of the boat the player controls
    /// (`player.getControlledVehicle()`); a passenger in the second seat moves
    /// no paddle.
    pub(super) fn guest_paddle_boat(&mut self, conn: u32, paddles: [bool; 2]) {
        let Some(host) = self.lan.as_ref() else {
            return;
        };
        let vehicle = host
            .hub
            .guests
            .iter()
            .find(|g| g.conn == conn)
            .and_then(|g| g.vehicle);
        let Some(vehicle) = vehicle.filter(|&v| self.guest_controls_vehicle(conn, v)) else {
            return;
        };
        if let Some(i) = self.boats.iter().position(|b| b.id == vehicle) {
            self.boats.update(i, |b| {
                b.paddling = paddles;
                b.paddle_controller = true;
            });
        }
    }
}

/// `Entity.getControllingPassenger` of a vehicle a server player rides: a
/// boat has two seats, and only its first player passenger drives it. The
/// window player sits first when it rides — `guest_boarded` keeps a guest off
/// a vehicle the window player rides — and of the server's players it is the
/// one that got in first.
pub(super) fn vehicle_driver(guests: &[Guest], vehicle: u32) -> Option<u32> {
    guests
        .iter()
        .filter(|g| g.vehicle == Some(vehicle))
        .min_by_key(|g| g.vehicle_order)
        .map(|g| g.conn)
}

/// `ServerPlayer.getKnownMovement` of a rider whose vehicle one of the
/// window's players drives: that driver's move (`Entity.getKnownSpeed`), the
/// move its client sent for the vehicle (`handleMoveVehicle` →
/// `handlePlayerKnownMovement`). `None` when `conn` is that driver itself, or
/// rides nothing: then its own move is its known movement.
///
/// What [`vehicle_driver`] counts is the first of the server's players on the
/// vehicle, which vanilla's `Entity.getControllingPassenger` is not whenever
/// it hands no player the reins: a minecart (`AbstractMinecart` has none), a
/// pig or a strider whose rider holds no carrot on a stick
/// (`Pig.getControllingPassenger`, `Strider.getControllingPassenger`), a mount
/// nobody saddled or anything else a `/ride` puts a player on. Vanilla reads
/// `Entity.getKnownSpeed`'s own `lastKnownSpeed` there, the vehicle's move per
/// tick, which the caller has to find: `Game::known_player_movement` reads a
/// mob's with `Game::mob_speed` and keeps no source for a boat or a minecart
/// yet. The caller must check that a player actually controls the vehicle
/// before borrowing the first guest's client movement.
pub(super) fn ridden_known_movement(guests: &[Guest], conn: u32, vehicle: u32) -> Option<Vec3> {
    let driver = vehicle_driver(guests, vehicle).filter(|&driver| driver != conn)?;
    let [x, y, z] = guests.iter().find(|g| g.conn == driver)?.known_movement;
    Some(Vec3::new(x, y, z))
}

/// `ServerGamePacketListenerImpl.containsInvalidValues(DDDFF)`: a NaN coordinate or a rotation
/// that is not finite. An infinite coordinate is valid there: `handleMoveVehicle` clamps it and
/// goes on with the usual checks, so it does not disconnect.
fn contains_invalid_values([x, y, z]: [f64; 3], yaw: f32, pitch: f32) -> bool {
    x.is_nan() || y.is_nan() || z.is_nan() || !yaw.is_finite() || !pitch.is_finite()
}

/// A mob's effects as its riders' clients are told them (`ClientboundUpdateMobEffectPacket`).
fn vehicle_effects(m: &horizon_client::mobs::Mob) -> Vec<VehicleEffect> {
    (m.extra.effects.iter())
        .map(|e| VehicleEffect {
            id: e.id,
            amplifier: e.amplifier,
            duration: e.duration,
            flags: i8::from(m.extra.ambient_effects.contains(&e.id))
                | i8::from(!m.extra.hidden_effects.contains(&e.id)) << 1
                | i8::from(e.show_icon) << 2,
        })
        .collect()
}

impl Game<'_> {
    /// `ServerPlayer.startRiding` / `removeVehicle` and `LivingEntity.sendEffectToPassengers`
    /// for the players in this level: each one's client learns the effects of the mob it rides,
    /// which its copy of that mob moves by.
    pub(super) fn lan_vehicle_effects(&mut self) {
        let Some(host) = self.lan.as_mut() else {
            return;
        };
        for i in 0..host.hub.guests.len() {
            let g = &host.hub.guests[i];
            if !host.hub.here(g) {
                continue;
            }
            let ridden = g.vehicle.and_then(|id| {
                let m = self.mob_index.get(&self.mobs, id)?;
                (!m.removed).then(|| (id, vehicle_effects(m)))
            });
            host.hub
                .sync_vehicle_effects(i, ridden.as_ref().map(|(id, e)| (*id, e.as_slice())));
        }
    }
}

#[cfg(test)]
#[path = "lan_vehicles/controller_tests.rs"]
mod controller_tests;

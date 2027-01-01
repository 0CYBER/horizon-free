//! Vehicles with nothing of their own to steer or seat with: armor stands, display entities,
//! interactions and the other entities Horizon keeps as their compound (a marker, which takes no rider at
//! all, is not one of them). `RideCommand.mount` forces the ride
//! (`startRiding(vehicle, true, true)`), so any of them takes a rider; the rider then sits at the vehicle's
//! default passenger attachment and gets off on sneak, as vanilla's `Entity` does for a vehicle that
//! overrides neither.
use super::entity::{Entity, with_entity};
use super::{Game, Keys, commands::Target, interactions::InteractionState};
use horizon_client::mobs::riders::attachment_points::AVATAR_VEHICLE;
use horizon_core::geometry::Vec3;

/// Such a vehicle: where it is, and how tall and wide its box is.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Seat {
    pub position: Vec3,
    pub height: f64,
    pub width: f32,
}

impl Seat {
    /// `Entity.positionRider` for a player: the default passenger attachment `(0, height, 0)`
    /// (`EntityAttachments.createDefault`), less the player's vehicle attachment, `below`.
    pub fn player_seat(&self, below: f64) -> Vec3 {
        Vec3::new(
            self.position.x,
            self.position.y + self.height - below,
            self.position.z,
        )
    }
    /// `Entity.getDismountLocationForPassenger`: `(getX(), getBoundingBox().maxY, getZ())`.
    pub fn dismount(&self) -> Vec3 {
        Vec3::new(
            self.position.x,
            self.position.y + self.height,
            self.position.z,
        )
    }
}

/// The box height of an entity Horizon keeps as its compound, from its type's `EntityDimensions` (the
/// passenger attachment sits on top of it): displays and markers are `sized(0, 0)`, an interaction is as
/// tall as its `height` once that or its width was set, an area effect cloud half a block.
fn other_height(kind: &str, interaction: Option<InteractionState>) -> (f64, f32) {
    match kind {
        "minecraft:interaction" => {
            let [width, height] = interaction.map_or([0.0; 2], |i| i.seat_size());
            (f64::from(height), width)
        }
        "minecraft:area_effect_cloud" => (0.5, 6.0),
        "minecraft:eye_of_ender" => (0.25, 0.25),
        _ => (0.0, 0.0),
    }
}

/// How far above its position an entity of type `kind`, `height` tall, carries a passenger: on top, unless
/// its `EntityType.Builder.passengerAttachments` says otherwise.
pub(super) fn passenger_height(kind: &str, height: f64) -> f64 {
    match kind {
        "minecraft:ender_dragon" => 3.0,
        _ => height,
    }
}

impl Game<'_> {
    /// The armor stand or kept entity `id` as a vehicle, if it is one.
    pub(super) fn seat(&self, id: u32) -> Option<Seat> {
        if let Some(a) = self.armor_stands.iter().find(|a| a.id == id) {
            return Some(Seat {
                position: a.position,
                height: a.seat_height(),
                width: a.dims()[0],
            });
        }
        if let Some(row) = self.general_row(id)
            && !self.target_removed(&Target::General(id))
        {
            let (width, height) = row.effective_dimensions();
            return Some(Seat {
                position: row.position,
                height,
                width: width as f32,
            });
        }
        if let Some(row) = self
            .remote
            .as_ref()
            .and_then(|r| r.general_entities.shown(id as i32))
        {
            let (width, height) = super::general::general_type_catalog().dimensions(row.type_slot);
            return Some(Seat {
                position: Vec3::new(row.position[0], row.position[1], row.position[2]),
                height,
                width: width as f32,
            });
        }
        let o = self.others.iter().find(|o| o.id == id)?;
        // `Marker.couldAcceptPassenger` is false: not even `/ride`'s forced
        // `startRiding(vehicle, true, true)` puts a rider on a marker.
        if matches!(o.kind.as_str(), "minecraft:marker" | "marker") {
            return None;
        }
        let (height, width) = other_height(&o.kind, o.interaction);
        Some(Seat {
            position: o.position,
            height,
            width,
        })
    }

    /// What a player sits on when the vehicle `id` is no mob, boat or minecart: [`Self::seat`], or any
    /// other entity of the level, as `/ride` takes them all.
    pub(super) fn player_vehicle_seat(&self, id: u32) -> Option<Seat> {
        self.seat(id).or_else(|| self.plain_vehicle_seat(id))
    }

    /// The seat on a [`Self::plain_vehicle`]: its height above its position, wherever its box is.
    pub(super) fn plain_vehicle_seat(&self, id: u32) -> Option<Seat> {
        let target = self.plain_vehicle(id)?;
        let [x, y, z] = self.target_position(target)?;
        let kind = self.target_type(target);
        // A mod can resize the entity itself (`entity_size`). The size of a hanging entity's type is
        // not its box's.
        let (width, height) = match target {
            Target::Frame(_) | Target::Painting(_) => None,
            Target::Falling(_) => (self.falling.iter().find(|f| f.id == id)).map(|f| {
                let [width, height, _] = f.dims();
                (width, height)
            }),
            _ => self
                .native_walk_entity(id)
                .and_then(|handle| with_entity!(self, handle, e => e.portal_size())),
        }
        .or_else(|| {
            self.registered_entity_dimensions(&kind)
                .map(|[width, height]| (width, height))
        })?;
        Some(Seat {
            position: Vec3::new(x, y, z),
            height: passenger_height(&kind, f64::from(height)),
            width,
        })
    }

    /// The entity `id` of this server level, if it seats a passenger only as `Entity` itself does.
    fn plain_vehicle(&self, id: u32) -> Option<Target> {
        if self.remote.is_some() {
            return None;
        }
        self.level_entity(id as i32).filter(|target| {
            !self.target_removed(target)
                && matches!(
                    target,
                    Target::Item(_)
                        | Target::Orb(_)
                        | Target::Projectile(_)
                        | Target::Frame(_)
                        | Target::Painting(_)
                        | Target::Fangs(_)
                        | Target::Crystal(_)
                        | Target::Dragon(_)
                        | Target::Tnt(_)
                        | Target::Cushion(_)
                        | Target::Falling(_)
                        | Target::Rocket(_)
                        | Target::Trident(_)
                        | Target::Cloud(_)
                )
        })
    }

    /// `Entity.getDismountLocationForPassenger` of a [`Self::seat`] or a [`Self::plain_vehicle`]:
    /// on top of its box. A hanging entity's position is the middle of its box,
    /// so that is not its passenger point.
    pub(super) fn plain_vehicle_dismount(&self, id: u32) -> Option<Vec3> {
        if let Some(a) = self.armor_stands.iter().find(|a| a.id == id) {
            let up = Vec3::new(0.0, f64::from(a.dims()[1]), 0.0);
            return Some(a.position.add_vector(up));
        }
        if let Some(o) = self.others.iter().find(|o| o.id == id)
            && let Some(state) = o.interaction
        {
            let top = state.bounds(o.position).max_position().y;
            return Some(Vec3::new(o.position.x, top, o.position.z));
        }
        if let Some(seat) = self.seat(id) {
            return Some(seat.dismount());
        }
        let target = self.plain_vehicle(id)?;
        let [x, _, z] = self.target_position(target)?;
        let top = match target {
            Target::Frame(id) => self.item_frames.iter().find(|f| f.id == id)?.bounds().1[1],
            Target::Painting(id) => self.paintings.iter().find(|p| p.id == id)?.bounds().1[1],
            _ => self.local_passenger_vehicle_bounds(id)?.max_position().y,
        };
        Some(Vec3::new(x, top, z))
    }

    /// Keeps the height of the acting player's vehicle, for when it is gone at their next tick.
    fn note_seat_height(&mut self, id: u32, y: f64) {
        if let (Some(conn), Some(host)) = (self.lan_acting, self.lan.as_mut()) {
            host.hub.update_guest(conn, |g| g.seat_y = Some((id, y)));
        }
    }

    /// The height `vehicle` left the level at, for the players who sit on it.
    pub(super) fn note_removed_seat_height(&mut self, vehicle: u32, y: f64) {
        let Some(host) = self.lan.as_mut() else {
            return;
        };
        for i in 0..host.hub.guests.len() {
            let guest = &host.hub.guests[i];
            if guest.vehicle == Some(vehicle) || guest.seat_y.is_some_and(|(id, _)| id == vehicle) {
                host.hub.guests.update(i, |g| g.seat_y = Some((vehicle, y)));
            }
        }
    }

    /// The last height of the acting player's vehicle `id`, which is no longer there.
    pub(super) fn gone_seat_height(&self, id: u32) -> Option<f64> {
        let guest = self.lan.as_ref()?.hub.guest(self.lan_acting?)?;
        guest.seat_y.filter(|&(seat, _)| seat == id).map(|(_, y)| y)
    }

    /// How far below a vehicle's passenger point the acting player sits.
    pub(super) fn rider_attachment(&self) -> f64 {
        self.player
            .as_ref()
            .map_or(AVATAR_VEHICLE, |p| p.vehicle_attachment())
    }

    /// Seats the player in place on such a vehicle (`ServerPlayer.startRiding`: at once, as a teleport).
    pub(super) fn board_seat(&mut self, id: u32, seat: Seat) {
        let at = seat.player_seat(self.rider_attachment());
        if let Some(player) = self.player.as_mut() {
            player.position = at;
            player.velocity = Vec3::ZERO;
            player.fall_distance = 0.0;
            player.teleported = true;
        }
        self.previous_position = at;
        self.note_seat_height(id, seat.position.y);
        self.start_riding(id);
    }

    /// `LivingEntity.stopRiding` off such a vehicle: `dismountVehicle` on top of it. A vehicle that is
    /// gone lets the rider go where it is.
    pub(super) fn get_off_seat(&mut self) {
        let Some(id) = self.riding else {
            return;
        };
        if !self.native_may_leave(id) {
            return;
        }
        self.riding = None;
        let Some(seat) = self.player_vehicle_seat(id) else {
            return;
        };
        if self.dismount_in_portal(seat.position) {
            return;
        }
        let at = self
            .plain_vehicle_dismount(id)
            .unwrap_or_else(|| seat.dismount());
        if let Some(p) = self.player.as_mut() {
            self.previous_position = p.position;
            p.position = at;
            p.velocity = Vec3::ZERO;
            p.fall_distance = 0.0;
        }
    }

    /// `Player.rideTick` on such a vehicle: keep the seat (the vehicle may have been moved), get off on
    /// sneak. The seat, or None once off.
    pub(super) fn tick_seat_riding(&mut self, keys: Keys) -> Option<Vec3> {
        let id = self.riding?;
        let seat = self.player_vehicle_seat(id)?;
        if keys.shift {
            self.get_off_seat();
            return None;
        }
        self.note_seat_height(id, seat.position.y);
        let at = seat.player_seat(self.rider_attachment());
        if let Some(p) = self.player.as_mut() {
            self.previous_position = p.position;
            p.position = at;
            p.velocity = Vec3::ZERO;
            p.fall_distance = 0.0;
        }
        Some(at)
    }

    /// `Entity.positionRider` for the mobs riding such a vehicle: its passenger attachment less the
    /// rider's own vehicle attachment. A server sends no position for a passenger, so every client seats
    /// it here.
    pub(super) fn seat_static_mobs(&mut self, riding: &super::passengers::Riders) {
        for (&vehicle, js) in riding {
            let Some(seat) = self.seat(vehicle) else {
                continue;
            };
            for &j in js {
                let m = &mut self.mobs[j];
                let offset = horizon_client::mobs::riders::vehicle_attachment(m, seat.width);
                let at = Vec3::new(
                    seat.position.x,
                    seat.position.y + seat.height - offset,
                    seat.position.z,
                );
                m.position = at;
                m.previous = at;
                m.velocity = Vec3::ZERO;
                m.fall_distance = 0.0;
                m.on_ground = false;
                m.extra.passenger = true;
                m.ai.nav.stop();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use horizon_core::nbt::Tag;

    #[test]
    fn a_player_sits_on_the_passenger_point_and_gets_off_on_top() {
        // A display: sized(0, 0), its passenger point at its position.
        let display = Seat {
            position: Vec3::new(1.5, 64.0, -2.5),
            height: 0.0,
            width: 0.0,
        };
        assert_eq!(display.player_seat(0.6), Vec3::new(1.5, 63.4, -2.5));
        assert_eq!(display.dismount(), Vec3::new(1.5, 64.0, -2.5));
        // An armor stand: its passenger point on top of its 1.975 box.
        let stand = Seat {
            position: Vec3::new(0.5, 64.0, 0.5),
            height: 1.975,
            width: 0.5,
        };
        assert!((stand.player_seat(0.6).y - 65.375).abs() < 1e-9);
        assert!((stand.dismount().y - 65.975).abs() < 1e-9);
    }

    #[test]
    fn kept_entities_are_as_tall_as_their_type() {
        assert_eq!(other_height("minecraft:item_display", None), (0.0, 0.0));
        assert_eq!(other_height("minecraft:marker", None), (0.0, 0.0));
        // `Interaction` keeps its type's 0 by 0 until a size is set, even to the default again.
        let mut interaction = InteractionState::from_tag(&Tag::Compound(Default::default()));
        let seat = |state| other_height("minecraft:interaction", Some(state));
        assert_eq!(seat(interaction), (0.0, 0.0));
        interaction.resized = true;
        assert_eq!(seat(interaction), (1.0, 1.0));
        let wide = Tag::compound([("width", Tag::Float(2.0_f32.to_bits()))]);
        assert_eq!(seat(InteractionState::from_tag(&wide)), (1.0, 2.0));
        assert_eq!(
            other_height("minecraft:area_effect_cloud", None),
            (0.5, 6.0)
        );
    }
}

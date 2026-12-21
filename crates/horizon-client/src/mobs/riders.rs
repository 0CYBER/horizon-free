//! Mobs riding mobs (`Entity.getPassengers`): where a rider sits on its
//! vehicle (`EntityAttachments`), the rider steering the vehicle toward its
//! target (`Mob.getControllingPassenger`, whose navigation and move control
//! the rider's goals use), and the saved jockey fields. The game links the
//! two (`game/entities/passengers.rs`) and spawns the jockeys.
use super::{
    Mob, MobWorld, Seen, Species,
    goals::{JUMP, LOOK, MOVE, TARGET},
};
use crate::join_seq::JoinList;
use horizon_core::geometry::{Aabb, Vec3, trig};
use horizon_core::nbt::{Compound, Tag};

pub(super) mod query;
pub use query::RidingQuery;

/// The goal flags a controlling passenger takes from its vehicle.
const CONTROLLED: u8 = MOVE | JUMP | LOOK;
/// `Entity.removePassenger`: a passenger that got off cannot board for 60 ticks.
const BOARDING_COOLDOWN: i32 = 60;
/// `Piglin.startRiding`: how many baby piglins stack on one hoglin.
const MAX_PASSENGERS_ON_ONE_HOGLIN: i32 = 3;

/// `LivingEntity.getScale`: the `minecraft:scale` the server sent on any
/// living entity, 1 when unset (`Mob::model_scale`).
pub(super) fn scale(m: &Mob) -> f64 {
    f64::from(m.model_scale())
}
/// Players and mannequins (`Avatar`).
fn avatar(m: &Mob) -> bool {
    matches!(&*m.kind.id, "minecraft:player" | "minecraft:mannequin")
}
/// `instanceof Mob` for an entity in the mob list: all but players and mannequins (an
/// `Avatar` is a `LivingEntity`, not a `Mob`).
pub fn is_mob(m: &Mob) -> bool {
    !avatar(m)
}
/// `EntityType` passenger attachment of a vehicle (before rotation): where a
/// rider's attachment point sits relative to the vehicle's feet, in its
/// scale (`getDimensions` scales the attachments with the box).
pub fn passenger_attachment(v: &Mob) -> [f64; 3] {
    passenger_attachment_at(v, 0)
}
/// Passenger attachment for seat `index`, clamped to the vehicle's last seat.
pub fn passenger_attachment_at(v: &Mob, index: usize) -> [f64; 3] {
    let [x, y, z] = base_attachment_at(v, index);
    let s = scale(v);
    // AbstractHorse.getPassengerAttachmentPoint: a rearing horse slides it,
    // after the scaled attachment (`rear_offset` scales with age itself).
    let rear = super::equine::rear_offset(v);
    [x * s + rear[0], y * s + rear[1], z * s + rear[2]]
}
pub(crate) fn parse_passenger_attachments(value: &serde_json::Value) -> Vec<[f32; 3]> {
    value.as_array().map_or_else(Vec::new, |a| {
        a.iter()
            .filter_map(|p| match p {
                serde_json::Value::Array(c) if c.len() == 3 => Some([
                    c[0].as_f64()? as f32,
                    c[1].as_f64()? as f32,
                    c[2].as_f64()? as f32,
                ]),
                serde_json::Value::Number(y) => Some([0.0, y.as_f64()? as f32, 0.0]),
                _ => None,
            })
            .collect()
    })
}
/// The type's attachment alone, in its scale: what a vehicle's own
/// `getPassengerAttachmentPoint` adds its offset to (a rearing horse's slide).
pub fn type_attachment(v: &Mob) -> [f64; 3] {
    let [x, y, z] = base_attachment_at(v, 0);
    let s = scale(v);
    [x * s, y * s, z * s]
}
/// `EntityAttachments.getAverage(PASSENGER)`: the mean of the type's passenger
/// points in its scale, unturned (where `Mob.shearItem` drops sheared equipment).
pub fn average_attachment(v: &Mob) -> [f64; 3] {
    // A camel's type lists none: `EntityAttachment.PASSENGER` falls back to the
    // top of its box (`Camel.getPassengerAttachmentPoint` places the riders).
    if matches!(v.species(), Species::Camel | Species::CamelHusk) {
        return [0.0, f64::from(v.height()), 0.0];
    }
    let count = if !v.kind.passenger_attachments.is_empty() {
        v.kind.passenger_attachments.len()
    } else if v.species() == Species::HappyGhast {
        4
    } else {
        1
    };
    let s = scale(v);
    let mut sum = [0.0; 3];
    for i in 0..count {
        for (total, c) in sum.iter_mut().zip(base_attachment_at(v, i)) {
            *total += c * s;
        }
    }
    // `Vec3.scale(1.0F / points.size())`: the float's widening.
    let share = f64::from(1.0_f32 / count as f32);
    sum.map(|c| c * share)
}
/// An `EntityType` attachment point from `passengerAttachments(float... offsetYs)`:
/// the builder takes floats, so the double the position math sees is the
/// float's widening (`0.86875F` is `0.8687499761581421`).
fn up(y: f32) -> [f64; 3] {
    [0.0, f64::from(y), 0.0]
}
/// An attachment point the type attaches from `Vec3` doubles
/// (`passengerAttachments(new Vec3(0.0, 1.37, -0.3))` keeps them).
fn pt(x: f64, y: f64, z: f64) -> [f64; 3] {
    [x, y, z]
}
/// An attachment point from the builder's float form
/// (`attach(PASSENGER, 0.0F, 0.81F, -0.15F)`), widened like `up`.
fn pt32(x: f32, y: f32, z: f32) -> [f64; 3] {
    [f64::from(x), f64::from(y), f64::from(z)]
}
/// `EntityType.HAPPY_GHAST` `passengerAttachments`: four seats at the corners
/// of the back (front, left, back, right), picked by the rider's place in
/// `getPassengers` (`EntityAttachments.get` clamps the index to the last).
pub fn happy_ghast_attachment(index: usize) -> [f64; 3] {
    const SEATS: [[f64; 3]; 4] = [
        [0.0, 4.0, 1.7],
        [-1.7, 4.0, 0.0],
        [0.0, 4.0, -1.7],
        [1.7, 4.0, 0.0],
    ];
    let [x, y, z] = SEATS[index.min(SEATS.len() - 1)];
    pt(x, y, z)
}
/// `Pig.getDefaultDimensions` and other species' age-specific passenger attachments.
fn base_attachment_at(v: &Mob, index: usize) -> [f64; 3] {
    let baby = v.is_baby();
    // Players and mannequins have no `passengerAttachments`: their box top.
    if avatar(v) {
        return [0.0, f64::from(v.height()) / scale(v), 0.0];
    }
    if !v.kind.passenger_attachments.is_empty() {
        let i = index.min(v.kind.passenger_attachments.len() - 1);
        let [x, y, z] = v.kind.passenger_attachments[i];
        return pt32(x, y, z);
    }
    match v.species() {
        Species::Chicken => pt(0.0, 0.7, -0.1),
        Species::Spider => up(0.765),
        Species::Ravager => pt(0.0, 2.2625, -0.0625),
        Species::Horse => up(1.44375),
        Species::Donkey => up(1.1125),
        Species::Mule => up(1.2125),
        Species::SkeletonHorse | Species::ZombieHorse => up(1.31875),
        Species::Pig if baby => up(0.5),
        Species::Pig => up(0.86875),
        // `Hoglin.BABY_DIMENSIONS` and `EntityType.HOGLIN`.
        Species::Hoglin if baby => up(0.875),
        Species::Hoglin => up(1.49375),
        Species::Zoglin if !baby => up(1.49375),
        Species::Nautilus | Species::ZombieNautilus => up(1.1375),
        Species::Camel | Species::CamelHusk => super::camel::passenger_attachment(v),
        // The rest of the `passengerAttachments(...)` in `EntityTypes`. The
        // humanoids' babies carry their own dimensions (the default below).
        Species::Cat => up(0.5125),
        Species::Cow | Species::Mooshroom => up(1.36875),
        Species::Sheep => up(1.2375),
        Species::Goat => up(1.1125),
        Species::Ocelot => up(0.6375),
        Species::Parrot => up(0.4625),
        Species::Phantom => up(0.3375),
        Species::Vex => up(0.7375),
        Species::Guardian => up(0.975),
        Species::ElderGuardian => up(2.350625),
        Species::Endermite | Species::Silverfish => up(0.2375),
        Species::Enderman => up(2.80625),
        Species::Ghast => up(4.0625),
        Species::HappyGhast => happy_ghast_attachment(index),
        Species::Warden => up(3.15),
        Species::Sniffer => up(2.09375),
        Species::Fox => pt(0.0, 0.6375, -0.25),
        Species::Frog => pt(0.0, 0.375, -0.25),
        Species::Llama | Species::TraderLlama if baby => {
            // `Llama.BABY_DIMENSIONS`: `(1.87F - 0.25F) * 0.5F`, `-0.3F * 0.5F`.
            pt32(0.0, 0.81, -0.15)
        }
        Species::Llama | Species::TraderLlama => pt(0.0, 1.37, -0.3),
        Species::Turtle => pt(0.0, 0.55625, -0.25),
        Species::Wolf => pt(0.0, 0.81875, -0.0625),
        Species::Witch => up(2.2625),
        Species::Evoker | Species::Illusioner | Species::Pillager | Species::Vindicator => up(2.0),
        Species::ZombifiedPiglin if !baby => up(2.0),
        Species::Zombie | Species::Drowned | Species::Piglin | Species::PiglinBrute if !baby => {
            up(2.0125)
        }
        Species::Husk if !baby => up(2.075),
        Species::ZombieVillager if !baby => up(2.125),
        // The default attachments: the top of the bounding box, before
        // `passenger_attachment`'s scale — `height()` carries
        // `minecraft:scale` since `getDimensions` grew every living entity's
        // box, so the box's own height divides it out again.
        _ => [0.0, f64::from(v.height()) / scale(v), 0.0],
    }
}
/// The rider's own `VEHICLE` attachment height (`ridingOffset`): how far
/// below the vehicle's attachment point its feet hang, in its scale.
/// `vehicle_width` is the vehicle's `getBbWidth`, which a spider's own rule
/// reads.
pub fn vehicle_attachment(r: &Mob, vehicle_width: f32) -> f64 {
    unscaled_vehicle_attachment(r, vehicle_width) * scale(r)
}
fn unscaled_vehicle_attachment(r: &Mob, vehicle_width: f32) -> f64 {
    use Species as S;
    // Avatar.DEFAULT_VEHICLE_ATTACHMENT: a `Vec3(0.0, 0.6, 0.0)` of doubles.
    if avatar(r) {
        return 0.6;
    }
    // `Spider.getVehicleAttachmentPoint` and `CaveSpider.getVehicleAttachmentPoint`:
    // a vehicle no wider than the rider takes the spider's fixed seat, and a
    // wider one the type's default. A cave spider's super call reaches the
    // spider's rule, which then sees the same width and takes the default too.
    if vehicle_width <= r.width() {
        match r.species() {
            S::CaveSpider => return 0.21875,
            S::Spider => return 0.3125,
            _ => {}
        }
    }
    match r.species() {
        S::Zombie | S::Husk | S::Drowned if r.is_baby() => 0.1875,
        S::ZombieVillager if r.is_baby() => 0.125,
        // `Piglin.BABY_DIMENSIONS`' vehicle attachment.
        S::Piglin if r.is_baby() => 0.1875,
        S::Zombie
        | S::Husk
        | S::Drowned
        | S::ZombieVillager
        | S::ZombifiedPiglin
        | S::Piglin
        | S::PiglinBrute
        | S::Skeleton
        | S::Stray
        | S::Bogged
        | S::Parched => f64::from(0.7_f32),
        S::WitherSkeleton => f64::from(0.875_f32),
        // `ridingOffset(0.5F)` and kin: a negative seat offset lifts the rider.
        S::Ghast | S::HappyGhast => f64::from(-0.5_f32),
        S::Allay | S::Vex => f64::from(-0.04_f32),
        S::Phantom => f64::from(0.125_f32),
        S::Giant => f64::from(3.75_f32),
        S::Pillager | S::Vindicator | S::Evoker | S::Illusioner => f64::from(0.6_f32),
        _ => 0.0,
    }
}
/// `Vec3.yRot(-yaw)` of an attachment point.
fn rotated([x, y, z]: [f64; 3], yaw: f32) -> [f64; 3] {
    let v = Vec3::new(x, y, z).rotate_y(-yaw * trig::DEG_TO_RAD);
    [v.x, v.y, v.z]
}
/// `Entity.positionRider`: the vehicle's position plus its rotated passenger
/// attachment, less the rider's own vehicle attachment.
pub fn seat(attachment: [f64; 3], rider_offset: f64, at: Vec3, yaw: f32) -> Vec3 {
    let [x, y, z] = rotated(attachment, yaw);
    Vec3::new(at.x + x, at.y + y - rider_offset, at.z + z)
}

/// `EntitySelector.notRiding(mob)`: whether the player the mobs see is the
/// mob's rider, through any chain of vehicles (`isPassenger`).
pub fn player_rides(m: &Mob, w: &MobWorld) -> bool {
    let mut up = w.selected_player().and_then(|p| p.riding_vehicle);
    while let Some(id) = up {
        if id == m.id {
            return true;
        }
        up = w.seen(id).and_then(|s| s.vehicle);
    }
    false
}

/// `Entity.startRiding`: the link it makes, `rider` on `vehicle` as its first
/// passenger (`addPassenger`).
pub fn link(mobs: &mut JoinList<Mob>, rider: u32, vehicle: u32) {
    link_slots(mobs, rider, vehicle);
}
pub fn link_slots<L: super::mob_slot::MobSlots + ?Sized>(mobs: &mut L, rider: u32, vehicle: u32) {
    if rider == vehicle {
        return;
    }
    if let Some(m) = mobs.mob_by_id_mut(rider) {
        super::shulker::on_start_riding(m);
        m.extra.mount = Some(vehicle);
        m.extra.passenger = true;
    }
    if let Some(m) = mobs.mob_by_id_mut(vehicle)
        && m.extra.rider.is_none()
    {
        m.extra.rider = Some(rider);
    }
}
/// `canAddPassenger` with `aboard` passengers on `v`: a camel takes another
/// while it carries at most two (`Camel`: `getPassengers().size() <= 2`, a baby
/// too), a happy ghast up to four, anything else only when empty (`Entity`).
pub fn can_add_passenger(v: &Mob, aboard: usize) -> bool {
    match v.species() {
        s if super::camel::is_camel(s) => aboard <= 2,
        Species::HappyGhast => aboard < 4,
        _ => aboard == 0,
    }
}
/// `Piglin.getTopPassenger`: down the chain of first passengers from
/// `vehicle`, stopping at the `counter`th seat.
fn top_passenger<L: super::mob_slot::MobSlots + ?Sized>(
    mobs: &L,
    vehicle: u32,
    counter: i32,
) -> u32 {
    let first = mobs
        .iter_mobs()
        .find(|m| m.id == vehicle)
        .and_then(|m| m.extra.rider);
    match first {
        Some(passenger) if counter != 1 => top_passenger(mobs, passenger, counter - 1),
        _ => vehicle,
    }
}
/// `Piglin.startRiding` over `Entity.startRiding` for two mobs: a baby piglin
/// that boards a hoglin sits on the top of up to three piglins stacked on it.
/// Not the vehicle it is on already, nor one it carries itself, and only
/// after its boarding cooldown, onto a vehicle with no passenger
/// (`canRide`, `canAddPassenger`). Returns whether it boarded.
pub fn start_riding(mobs: &mut JoinList<Mob>, rider: u32, vehicle: u32) -> bool {
    start_riding_slots(mobs, rider, vehicle)
}
pub fn start_riding_slots<L: super::mob_slot::MobSlots + ?Sized>(
    mobs: &mut L,
    rider: u32,
    vehicle: u32,
) -> bool {
    let Some(vehicle) = riding_target(mobs, rider, vehicle) else {
        return false;
    };
    let Some(v) = mobs.iter_mobs().find(|m| m.id == vehicle) else {
        return false;
    };
    let count = usize::from(v.rider.is_some())
        + mobs
            .iter_mobs()
            .filter(|m| m.extra.mount == Some(vehicle))
            .count()
            .max(usize::from(v.extra.rider.is_some()));
    if !can_add_passenger(v, count) {
        return false;
    }
    link_slots(mobs, rider, vehicle);
    true
}

/// Resolve the actual vehicle (including the piglin stack) before the
/// caller checks occupancy against its own passenger storage.
pub fn riding_target<L: super::mob_slot::MobSlots + ?Sized>(
    mobs: &mut L,
    rider: u32,
    vehicle: u32,
) -> Option<u32> {
    // `Shulker.startRiding` puts its attach face back before the ride is
    // decided, so a shulker that is refused still ends up lid up.
    if let Some(m) = mobs.mob_by_id_mut(rider) {
        super::shulker::on_start_riding(m);
    }
    let r = mobs.iter_mobs().find(|m| m.id == rider)?;
    let on_hoglin = mobs
        .iter_mobs()
        .any(|m| m.id == vehicle && m.species() == Species::Hoglin);
    let vehicle = if r.species() == Species::Piglin && r.is_baby() && on_hoglin {
        top_passenger(mobs, vehicle, MAX_PASSENGERS_ON_ONE_HOGLIN)
    } else {
        vehicle
    };
    if rider == vehicle || r.extra.mount == Some(vehicle) || r.extra.boarding_cooldown > 0 {
        return None;
    }
    // Nothing that rides the rider (through any number of vehicles) can be
    // its vehicle.
    let mut up = Some(vehicle);
    while let Some(v) = up {
        up = mobs
            .iter_mobs()
            .find(|m| m.id == v)
            .and_then(|m| m.extra.mount);
        if up == Some(rider) {
            return None;
        }
    }
    Some(vehicle)
}
/// `Mob.startRiding` for a brain's `StartRiding` event: link the rider, and
/// when it is leashed replace the event with the `LeashBreak` the game applies
/// (`dropLeash()`: the lead item at the mob). The game seats riders
/// (`positionRider`) before it handles events, so the event keeps where the
/// mob stood when it boarded. Returns the index after the event: one past it
/// when kept, the same when removed.
pub fn start_riding_event(
    mobs: &mut JoinList<Mob>,
    events: &mut Vec<super::MobEvent>,
    i: usize,
    rider: u32,
    vehicle: u32,
) -> usize {
    start_riding_event_slots(mobs, events, i, rider, vehicle)
}
pub fn start_riding_event_slots<L: super::mob_slot::MobSlots + ?Sized>(
    mobs: &mut L,
    events: &mut Vec<super::MobEvent>,
    i: usize,
    rider: u32,
    vehicle: u32,
) -> usize {
    let leashed_at = mobs
        .iter_mobs()
        .find(|m| m.id == rider && m.extra.leash.is_some())
        .map(|m| [m.position.x, m.position.y, m.position.z]);
    let boarded = start_riding_slots(mobs, rider, vehicle);
    if let Some(at) = leashed_at.filter(|_| boarded) {
        events[i] = super::MobEvent::LeashBreak {
            mob: rider,
            drop: true,
            sound: false,
            at: Some(at),
        };
        i + 1
    } else {
        events.remove(i);
        i
    }
}
/// `LivingEntity.stopRiding` for the mob itself: it leaves its vehicle (which
/// forgets it when the riders are next synced), cannot board again for 60
/// ticks (`Entity.removePassenger`) and is set down at `at`, where
/// `dismountVehicle` puts it (`dismountTo`), or stays where it is. A fitting
/// dismount pose is the mob's (`Entity.setPose`), as the vehicle's own search
/// sets it.
pub fn stop_riding(m: &mut Mob, at: Option<(Vec3, Option<mod_api::Pose>)>) {
    if m.extra.mount.take().is_none() {
        return;
    }
    m.extra.passenger = false;
    m.extra.boarding_cooldown = BOARDING_COOLDOWN;
    if let Some((at, pose)) = at {
        // `dismountTo` is a `setPos` off the vehicle: a shulker centres on its block.
        let at = super::shulker::server_dismount_pos(m, at);
        super::living::teleports::snap_to(m, at);
        if let Some(pose) = pose {
            apply_dismount_pose(m, pose);
        }
    }
}
/// `Entity.setPose` for a mob: the synced pose id (`Entity.DATA_POSE`), and an
/// avatar's stance (`Avatar.setPose`). Species that keep their stance in
/// their own state (a sitting camel, a warden's animation) read that instead,
/// as their synced id does.
pub fn apply_dismount_pose(m: &mut Mob, pose: mod_api::Pose) {
    use mod_api::Pose as P;
    m.extra.pose = match pose {
        P::Standing => super::sync::STANDING,
        P::FallFlying => 1,
        P::Sleeping => super::sync::SLEEPING,
        P::Swimming => 3,
        P::SpinAttack => 4,
        P::Crouching => super::sync::CROUCHING,
        P::LongJumping => super::sync::LONG_JUMPING,
        P::Dying => 7,
        P::Croaking => super::sync::CROAKING,
        P::UsingTongue => super::sync::USING_TONGUE,
        P::Sitting => super::sync::SITTING,
        P::Roaring => super::sync::ROARING,
        P::Sniffing => super::sync::SNIFFING,
        P::Emerging => super::sync::EMERGING,
        P::Digging => super::sync::DIGGING,
        P::Sliding => super::sync::SLIDING,
        P::Shooting => super::sync::SHOOTING,
        P::Inhaling => super::sync::INHALING,
    };
    if avatar(m) {
        m.extra.avatar_pose = crate::pose::Pose::from(pose);
    }
}
/// `getDismountLocationForPassenger` for a mob passenger of `width` by
/// `height` facing `rider_yaw`, and the pose it takes there: the vehicle's
/// own rule (`Strider`'s lava-avoiding search, `AbstractHorse`'s sides,
/// `Animal`'s ring of blocks), each setting the fitting pose of
/// `LivingEntity.getDismountPoses` — standing, the only one a mob has. A
/// happy ghast (`HappyGhast.getDismountLocationForPassenger`) and every
/// other vehicle (`Entity.getDismountLocationForPassenger`) let the rider
/// out on top of its box, pose unchanged. Boats and minecarts are not mobs
/// a tick sees as vehicles; the game seats and sets down their riders.
pub fn dismount_location(
    w: &MobWorld,
    vehicle: &Seen,
    width: f32,
    height: f32,
    rider_yaw: f32,
    main_arm_left: bool,
) -> (Vec3, Option<mod_api::Pose>) {
    // `Entity.getDismountLocationForPassenger`.
    let on_top = Vec3::new(
        vehicle.position.x,
        vehicle.bounds.max_position().y,
        vehicle.position.z,
    );
    let standing = |at: Vec3| (at, Some(mod_api::Pose::Standing));
    match vehicle.species {
        Species::Strider => {
            strider_dismount(w, vehicle, width, height, rider_yaw).map_or((on_top, None), standing)
        }
        s if super::equine::is_equine(s) => {
            horse_dismount(w, vehicle, width, height, main_arm_left)
                .map_or((vehicle.position, None), standing)
        }
        Species::HappyGhast => (on_top, None),
        s if super::drops::is_animal(s) => {
            animal_dismount(w, vehicle, width, height).map_or((on_top, None), standing)
        }
        _ => (on_top, None),
    }
}
/// The passenger's standing box at `at` (`getLocalBoundsForPose(STANDING)`).
fn standing_box(at: Vec3, width: f32, height: f32) -> Aabb {
    // `EntityDimensions.makeBoundingBox`: the half width is a float.
    let half = f64::from(width / 2.0);
    Aabb::new(
        Vec3::new(at.x - half, at.y, at.z - half),
        Vec3::new(at.x + half, at.y + f64::from(height), at.z + half),
    )
}
/// `Entity.getCollisionHorizontalEscapeVector`: out of the vehicle's box
/// along `yaw`, to the edge of the square it spans.
fn escape_vector(vehicle_width: f64, passenger_width: f64, yaw: f32) -> Vec3 {
    // 1.0E-5F: a float literal widened to double.
    let distance = (vehicle_width + passenger_width + f64::from(1.0e-5_f32)) / 2.0;
    let radians = f64::from(yaw * 0.017_453_292);
    let (sin, cos) = (-trig::sin(radians), trig::cos(radians));
    let max = f64::from(sin.abs().max(cos.abs()));
    Vec3::new(
        f64::from(sin) * distance / max,
        0.0,
        f64::from(cos) * distance / max,
    )
}
/// The vehicle's `getBbWidth` from its box's span.
fn vehicle_width(vehicle: &Seen) -> f64 {
    vehicle.bounds.max_position().x - vehicle.bounds.min_position().x
}
/// `Strider.getDismountLocationForPassenger`: the columns along the rider's
/// facing and 22.5 and 45 degrees either side of it, each from the top of
/// the strider's box down to half a block below its feet. The first block
/// with no lava, a valid floor (`DismountHelper.isBlockFloorValid`) and
/// room for the passenger's standing box wins.
fn strider_dismount(
    w: &MobWorld,
    vehicle: &Seen,
    width: f32,
    height: f32,
    rider_yaw: f32,
) -> Option<Vec3> {
    let top = vehicle.bounds.max_position().y;
    let bottom = vehicle.bounds.min_position().y - 0.5;
    // A LinkedHashSet: each block once, in the order first reached.
    let mut blocks: Vec<[i32; 3]> = Vec::new();
    for turn in [0.0, -22.5, 22.5, -45.0, 45.0] {
        let offset = escape_vector(vehicle_width(vehicle), f64::from(width), rider_yaw + turn);
        let (x, z) = (
            (vehicle.position.x + offset.x).floor() as i32,
            (vehicle.position.z + offset.z).floor() as i32,
        );
        let mut y = top;
        let mut block_y = top.floor() as i32;
        while y > bottom {
            if !blocks.contains(&[x, block_y, z]) {
                blocks.push([x, block_y, z]);
            }
            block_y -= 1;
            y -= 1.0;
        }
    }
    for [x, by, z] in blocks {
        if w.fluid(x, by, z) == crate::blocks::Fluid::Lava {
            continue;
        }
        let floor = w.block_floor_height(x, by, z);
        // `DismountHelper.isBlockFloorValid`.
        if floor.is_infinite() || floor >= 1.0 {
            continue;
        }
        // `Vec3.upFromBottomCenterOf`.
        let at = Vec3::new(
            f64::from(x) + 0.5,
            f64::from(by) + floor,
            f64::from(z) + 0.5,
        );
        if w.no_collision(standing_box(at, width, height)) {
            return Some(at);
        }
    }
    None
}
/// `AbstractHorse.getDismountLocationForPassenger`: out of the horse's box
/// to the main hand's side first, then the other, from its feet up to 0.75
/// above its box, where the passenger's standing box fits.
fn horse_dismount(
    w: &MobWorld,
    vehicle: &Seen,
    width: f32,
    height: f32,
    main_arm_left: bool,
) -> Option<Vec3> {
    // HumanoidArm: the main hand is the right one unless left-handed.
    let main = if main_arm_left { -90.0 } else { 90.0 };
    for turn in [main, -main] {
        let direction = escape_vector(vehicle_width(vehicle), f64::from(width), vehicle.yaw + turn);
        let (x, z) = (
            vehicle.position.x + direction.x,
            vehicle.position.z + direction.z,
        );
        let bottom = vehicle.bounds.min_position().y.floor() as i32;
        let limit = vehicle.bounds.max_position().y + 0.75;
        let mut y = bottom;
        loop {
            let floor = w.block_floor_height(x.floor() as i32, y, z.floor() as i32);
            if f64::from(y) + floor > limit {
                break;
            }
            // `DismountHelper.isBlockFloorValid`.
            if !floor.is_infinite() && floor < 1.0 {
                let at = Vec3::new(x, f64::from(y) + floor, z);
                if w.no_collision(standing_box(at, width, height)) {
                    return Some(at);
                }
            }
            y += 1;
            if f64::from(y) >= limit {
                break;
            }
        }
    }
    None
}
/// `Animal.getDismountLocationForPassenger`: on the floor of the first
/// block around the vehicle's, going right, left, behind right, behind
/// left, ahead right, ahead left, behind and ahead of its facing, where
/// the passenger's standing box fits (`DismountHelper.canDismountTo`,
/// without the world border).
fn animal_dismount(w: &MobWorld, vehicle: &Seen, width: f32, height: f32) -> Option<Vec3> {
    let (bx, by, bz) = (
        vehicle.position.x.floor() as i32,
        vehicle.position.y.floor() as i32,
        vehicle.position.z.floor() as i32,
    );
    // `Direction.fromYRot` of the vehicle's yaw: south, west, north, east.
    let facing = (f64::from(vehicle.yaw) / 90.0 + 0.5).floor() as i32;
    let (fx, fz) = [(0, 1), (-1, 0), (0, -1), (1, 0)][(facing & 3) as usize];
    // `DismountHelper.offsetsForDirection`; `right` is `Direction.getClockWise`.
    let (rx, rz) = (-fz, fx);
    let offsets = [
        (rx, rz),
        (-rx, -rz),
        (rx - fx, rz - fz),
        (-rx - fx, -rz - fz),
        (fx + rx, fz + rz),
        (fx - rx, fz - rz),
        (-fx, -fz),
        (fx, fz),
    ];
    for (dx, dz) in offsets {
        let (x, z) = (bx + dx, bz + dz);
        let floor = w.block_floor_height(x, by, z);
        // `DismountHelper.isBlockFloorValid`.
        if floor.is_infinite() || floor >= 1.0 {
            continue;
        }
        // `Vec3.upFromBottomCenterOf`.
        let at = Vec3::new(
            f64::from(x) + 0.5,
            f64::from(by) + floor,
            f64::from(z) + 0.5,
        );
        if w.no_collision(standing_box(at, width, height)) {
            return Some(at);
        }
    }
    None
}

/// Ranged riders keep this far from their target instead of closing in.
const RANGED_DISTANCE: f64 = 8.0;
fn ranged(s: Species) -> bool {
    matches!(
        s,
        Species::Skeleton
            | Species::Stray
            | Species::Bogged
            | Species::Parched
            | Species::Frostbite
            | Species::Pillager
            | Species::Witch
            | Species::Piglin
    )
}
/// `Mob.getControllingPassenger`: NoAI belongs to the vehicle, not its rider.
fn controller<'a>(m: &Mob, w: &'a MobWorld) -> Option<&'a Seen> {
    if m.no_ai {
        return None;
    }
    m.extra
        .rider
        .and_then(|id| w.passenger_object(id))
        .filter(|r| {
            r.alive
                && !w.data.entity_has(
                    "minecraft:non_controlling_rider",
                    &format!("minecraft:{}", super::species::def(r.species).name),
                )
        })
}
/// Vehicle goal flags are independent of whether the rider has a combat target.
/// Ravager.updateControlFlags permits riders in `minecraft:raiders`, unlike Mob.updateControlFlags.
pub fn drive(m: &mut Mob, w: &MobWorld) {
    let rider = controller(m, w);
    let ravager = m.species() == Species::Ravager;
    let disabled =
        rider.is_some_and(|r| !ravager || !w.entity_type_is("minecraft:raiders", &r.kind.id));
    let flags = CONTROLLED | if ravager { TARGET } else { 0 };
    if disabled {
        m.ai.goals.disabled |= flags;
    } else {
        m.ai.goals.disabled &= !flags;
    }
    // Keep the existing combat steering and ranged stopping distance.
    let Some((seen, t)) = rider.and_then(|r| {
        r.target
            .and_then(|target| w.target_info(target))
            .map(|t| (r, t))
    }) else {
        return;
    };
    if t.is_player && !t.can_be_seen_as_enemy {
        m.nav_stop();
        return;
    }
    if !t.alive || (t.is_player && t.creative) {
        return;
    }
    m.look_at_speed([t.position.x, t.eye_y, t.position.z], 30.0, 30.0);
    let close =
        ranged(seen.species) && m.distance_sqr(t.position) < RANGED_DISTANCE * RANGED_DISTANCE;
    if close {
        m.nav_stop();
    } else if m.ai.nav.is_done() || (m.age + m.id).is_multiple_of(10) {
        m.nav_move_to_entity(w, [t.position.x, t.position.y, t.position.z], 0, 1.0);
    }
}
pub fn mob_controlled(m: &Mob, w: &MobWorld) -> bool {
    controller(m, w).is_some()
}
/// `Mob.getControllingPassenger` is `rider`: the vehicle's first passenger (a
/// player aboard sits first, `Entity.addPassenger`), the vehicle not NoAI,
/// and a rider able to steer (`Entity.canControlVehicle`: not tagged
/// `non_controlling_rider`). The overrides in `AbstractHorse`, `Pig`,
/// `Strider`, `HappyGhast` and `AbstractNautilus` fall back to it for a mob.
pub fn controls_vehicle(
    vehicle: &Mob,
    rider: &Mob,
    player_aboard: bool,
    non_controlling: bool,
) -> bool {
    !vehicle.no_ai && !player_aboard && !non_controlling && vehicle.extra.rider == Some(rider.id)
}
/// Whether a mob rider takes its mob vehicle's `yBodyRot` each tick, as
/// 26.3 does in `AbstractHorse.positionRider` and `Chicken.positionRider`
/// (any living rider), and in `AbstractSkeleton.rideTick` and
/// `Drowned.rideTick` for a rider steering a `PathfinderMob`
/// (`getControlledVehicle`: the vehicle's `getControllingPassenger`, which
/// `controlling` says). Any other rider's body turns on its own
/// (`BodyRotationControl`).
pub fn takes_vehicle_body(vehicle: &Mob, rider: &Mob, controlling: bool) -> bool {
    let steers = matches!(
        rider.species(),
        Species::Skeleton
            | Species::Stray
            | Species::Bogged
            | Species::Parched
            | Species::WitherSkeleton
            | Species::Drowned
            | Species::Frostbite
    );
    // Bat, Ghast and Phantom are the Mobs that are not PathfinderMobs (the
    // ender dragon is no `Mob` here).
    let pathfinder = !matches!(
        vehicle.species(),
        Species::Bat | Species::Ghast | Species::Phantom
    );
    positions_living_body(vehicle) || (steers && controlling && pathfinder)
}

/// `AbstractHorse.positionRider` and `Chicken.positionRider` assign their
/// raw body yaw to every living passenger, including players.
pub fn positions_living_body(vehicle: &Mob) -> bool {
    super::equine::is_equine(vehicle.species()) || vehicle.species() == Species::Chicken
}
/// `LivingEntityRenderer.solveBodyRot` for the rider of a living vehicle:
/// the body drawn from the vehicle's, at most 85 degrees off the head, and
/// past 50 degrees turned a fifth of the way back toward it.
pub fn solve_body_rot(head: f32, vehicle_body: f32) -> f32 {
    let diff = super::living::wrap(head - vehicle_body).clamp(-85.0, 85.0);
    let mut body = head - diff;
    if diff.abs() > 50.0 {
        body += diff * 0.2;
    }
    body
}

// The navigation loan must end even if passenger AI unwinds. Move the live
// navigation back, including any progress made before the unwind.
struct NavigationLoan<'a> {
    rider: &'a mut Mob,
    vehicle: &'a mut Mob,
}

impl<'a> NavigationLoan<'a> {
    fn new(
        rider: &'a mut Mob,
        vehicle: &'a mut Mob,
        catalog: &std::sync::Arc<horizon_world::attributes::entity::Catalog>,
        difficulty: u8,
    ) -> Self {
        let body = vehicle.path_mob(catalog, difficulty);
        std::mem::swap(&mut rider.ai.nav, &mut vehicle.ai.nav);
        rider.ai.navigation_redirect = Some(Box::new(super::nav::Redirect {
            own: std::mem::take(&mut vehicle.ai.nav),
            body,
            follow_range: vehicle.attrs.follow_range as f32,
            passenger: vehicle.extra.mount.is_some(),
            in_liquid: vehicle.is_in_liquid(),
        }));
        Self { rider, vehicle }
    }
}

impl Drop for NavigationLoan<'_> {
    fn drop(&mut self) {
        let redirect = self
            .rider
            .ai
            .navigation_redirect
            .take()
            .expect("navigation loan lasts for the tick");
        self.vehicle.ai.nav = std::mem::replace(&mut self.rider.ai.nav, redirect.own);
    }
}

/// Read-only view of entities disjoint from the mob currently ticking.
struct LiveOthers<'a> {
    before: &'a [Mob],
    between: &'a [Mob],
    after: &'a [Mob],
    vehicle: Option<&'a Mob>,
}

impl super::LiveMobs for LiveOthers<'_> {
    fn find(&self, id: u32) -> Option<&Mob> {
        self.before
            .iter()
            .chain(self.between)
            .chain(self.after)
            .chain(self.vehicle)
            .find(|mob| mob.id == id)
    }

    fn for_each(&self, visitor: &mut dyn FnMut(&Mob)) {
        self.before
            .iter()
            .chain(self.between)
            .chain(self.after)
            .chain(self.vehicle)
            .for_each(visitor);
    }
}

/// Tick a passenger with Mob.getNavigation's recursive vehicle redirection.
/// Navigation is lent, not copied: goal start/stop/path progress all address
/// the same object the vehicle ticks. The pathfinder sees the vehicle body.
pub fn tick(
    mobs: &mut JoinList<Mob>,
    index: usize,
    w: &MobWorld,
    level: &mut super::DamageLevel<'_>,
    events: &mut Vec<super::MobEvent>,
) -> bool {
    tick_with(mobs, index, w, level, events, Mob::tick)
}

/// Slot-slice variant of [`tick`] for grouped mob lanes (`Group<M: MobSlot>`), which only run
/// when no native mods are loaded.
pub fn tick_slots<M: super::MobSlot>(
    mobs: &mut [M],
    index: usize,
    w: &MobWorld,
    level: &mut super::DamageLevel<'_>,
    events: &mut Vec<super::MobEvent>,
) -> bool {
    let mut owner = index;
    if !mobs[index].mob().no_ai {
        for _ in 0..mobs.len() {
            let Some(vehicle) = mobs[owner]
                .mob()
                .extra
                .mount
                .and_then(|id| mobs.iter().position(|m| m.mob().id == id))
            else {
                break;
            };
            if vehicle == index
                || controller(mobs[vehicle].mob(), w).is_none_or(|r| r.id != mobs[owner].mob().id)
            {
                break;
            }
            owner = vehicle;
        }
    }
    if owner == index {
        return Mob::tick(mobs[index].mob_mut(), w, level, events);
    }
    let [rider, vehicle] = mobs.get_disjoint_mut([index, owner]).unwrap();
    Mob::tick(
        NavigationLoan::new(
            rider.mob_mut(),
            vehicle.mob_mut(),
            w.attributes,
            w.difficulty.id,
        )
        .rider,
        w,
        level,
        events,
    )
}

/// Return an inline consumption pause only after restoring a rider's navigation loan.
pub fn tick_until_consumption(
    mobs: &mut JoinList<Mob>,
    index: usize,
    w: &MobWorld,
    level: &mut super::DamageLevel<'_>,
    events: &mut Vec<super::MobEvent>,
) -> super::ai::TickProgress {
    tick_with(mobs, index, w, level, events, Mob::tick_until_consumption)
}

/// Resume a mob after its paused `living_breathe` hook with the current
/// vehicle/navigation owner.
pub fn resume_after_breathing(
    mobs: &mut JoinList<Mob>,
    index: usize,
    w: &MobWorld,
    level: &mut super::DamageLevel<'_>,
    pause: super::ai::BreathingPause,
    answer: Option<crate::breathing::Breath>,
    events: &mut Vec<super::MobEvent>,
) -> super::ai::TickProgress {
    tick_with(mobs, index, w, level, events, |m, w, level, events| {
        let progress = super::ai::resume_after_breathing(m, w, level, pause, answer, events);
        if matches!(progress, super::ai::TickProgress::Complete(_)) {
            super::neutral_anger::after_tick(m, w.game_time);
        }
        progress
    })
}

/// Resume the paused living AI step with the current vehicle/navigation owner.
pub fn resume_after_consumption(
    mobs: &mut JoinList<Mob>,
    index: usize,
    w: &MobWorld,
    level: &mut super::DamageLevel<'_>,
    was_on_fire: bool,
    events: &mut Vec<super::MobEvent>,
) -> bool {
    tick_with(mobs, index, w, level, events, |m, w, level, events| {
        let kept = super::ai::resume_after_consumption(m, w, level, was_on_fire, events);
        super::neutral_anger::after_tick(m, w.game_time);
        kept
    })
}

fn tick_with<R>(
    mobs: &mut JoinList<Mob>,
    index: usize,
    w: &MobWorld,
    level: &mut super::DamageLevel<'_>,
    events: &mut Vec<super::MobEvent>,
    step: impl FnOnce(&mut Mob, &MobWorld, &mut super::DamageLevel<'_>, &mut Vec<super::MobEvent>) -> R,
) -> R {
    let mut owner = index;
    if !mobs[index].no_ai {
        for _ in 0..mobs.len() {
            let Some(vehicle) = mobs[owner]
                .extra
                .mount
                .and_then(|id| mobs.iter().position(|m| m.id == id))
            else {
                break;
            };
            if vehicle == index
                || controller(&mobs[vehicle], w).is_none_or(|r| r.id != mobs[owner].id)
            {
                break;
            }
            owner = vehicle;
        }
    }
    if !mod_api::__private::listened(mod_api::HookId::LivingChangeTarget) {
        if owner == index {
            return step(&mut mobs[index], w, level, events);
        }
        let [rider, vehicle] = mobs.get_disjoint_mut([index, owner]).unwrap();
        return step(
            NavigationLoan::new(rider, vehicle, w.attributes, w.difficulty.id).rider,
            w,
            level,
            events,
        );
    }
    if owner == index {
        return mobs
            .with_one_and_rest(index, |mob, before, after| {
                let live = LiveOthers {
                    before,
                    between: &[],
                    after,
                    vehicle: None,
                };
                let mut scoped = w.clone();
                scoped.live_mobs = Some(&live);
                step(mob, &scoped, level, events)
            })
            .expect("tick index is present");
    }
    mobs.with_two_and_rest(index, owner, |rider, vehicle, before, between, after| {
        let loan = NavigationLoan::new(rider, vehicle, w.attributes, w.difficulty.id);
        let live = LiveOthers {
            before,
            between,
            after,
            vehicle: Some(&*loan.vehicle),
        };
        let mut scoped = w.clone();
        scoped.live_mobs = Some(&live);
        step(loan.rider, &scoped, level, events)
    })
    .expect("rider and vehicle are distinct and present")
}
/// `Mob.requiresCustomPersistence`: a passenger never despawns.
pub fn keeps_alive(m: &Mob) -> bool {
    m.extra.mount.is_some()
}

/// `IsChickenJockey`, `SkeletonTrap` and `SkeletonTrapTime`.
pub fn write_nbt(m: &Mob, map: &mut Compound) {
    match m.species() {
        Species::Chicken => {
            map.insert(
                "IsChickenJockey".into(),
                Tag::Byte(i8::from(m.extra.jockey)),
            );
        }
        Species::SkeletonHorse => {
            map.insert("SkeletonTrap".into(), Tag::Byte(i8::from(m.extra.trap)));
            map.insert("SkeletonTrapTime".into(), Tag::Int(m.extra.trap_time));
        }
        _ => {}
    }
}
pub fn read_nbt(m: &mut Mob, tag: &Tag) {
    let int = |key: &str| match tag.get(key) {
        Some(Tag::Int(v)) => *v,
        Some(Tag::Byte(v)) => i32::from(*v),
        Some(Tag::Short(v)) => i32::from(*v),
        _ => 0,
    };
    match m.species() {
        Species::Chicken => m.extra.jockey = int("IsChickenJockey") != 0,
        Species::SkeletonHorse => {
            m.extra.trap = int("SkeletonTrap") != 0;
            m.extra.trap_time = int("SkeletonTrapTime");
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "daily"]
    fn actual_tick_restores_navigation_after_goal_unwind() {
        use super::super::goals::{Cx, Goal};
        use std::sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        };
        #[derive(Debug, Clone)]
        struct UnwindGoal(Arc<AtomicUsize>, Arc<i32>);
        impl Goal for UnwindGoal {
            fn flags(&self) -> u8 {
                0
            }
            fn can_use(&mut self, _: &mut Mob, _: &mut Cx) -> bool {
                true
            }
            fn every_tick(&self) -> bool {
                true
            }
            fn box_clone(&self) -> Box<dyn Goal> {
                Box::new(self.clone())
            }
            fn tick(&mut self, m: &mut Mob, _: &mut Cx) {
                self.0.fetch_add(1, Ordering::SeqCst);
                assert_eq!(
                    m.ai.nav.speed_modifier, 9.25,
                    "actual tick must loan vehicle navigation"
                );
                m.ai.nav.speed_modifier = 1.25;
                m.ai.nav.target_pos = Some([7, 8, 9]);
                m.ai.navigation_redirect.as_mut().unwrap().own.stuck = true;
                eprintln!("RIDER_SITE_GOAL_PROGRESS");
                std::panic::resume_unwind(Box::new(self.1.clone()));
            }
        }
        let mut kind = (*crate::mobs::sensor_scan_tests::kind()).clone();
        kind.species = Species::Zombie;
        kind.id = "minecraft:zombie".into();
        let mut rider = Mob::new(72, Arc::new(kind), Vec3::new(2.0, 80.0, 0.5), 0.0);
        rider.extra.mount = Some(71);
        rider.on_ground = true;
        rider.ai.nav.speed_modifier = 3.75;
        rider.ai.nav.target_pos = Some([1, 2, 3]);
        rider.ai.goals.clear();
        rider.ai.targets.clear();
        let calls = Arc::new(AtomicUsize::new(0));
        let payload = Arc::new(17);
        rider
            .ai
            .goals
            .add(0, UnwindGoal(calls.clone(), payload.clone()));
        let seen = [rider.seen(None, &crate::items::Items::empty())];
        let mut vehicle = Mob::new(71, crate::mobs::sensor_scan_tests::kind(), Vec3::ZERO, 0.0);
        vehicle.extra.rider = Some(72);
        vehicle.ai.nav.speed_modifier = 9.25;
        let mut mobs: JoinList<_> = [rider, vehicle].into_iter().collect();
        let root = std::env::var_os("HORIZON_TEST_RESOURCES").expect("prepared resources required");
        assert!(crate::mobs::world::with_resource_test_world(
            std::path::Path::new(&root),
            &seen,
            true,
            true,
            |_, _| {},
            |w, _| {
                assert!(mob_controlled(&mobs[1], w));
                let mut health = crate::health::TestLevel::new(0);
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    tick(&mut mobs, 0, w, &mut health.level(), &mut Vec::new());
                }));
                assert_eq!(
                    calls.load(Ordering::SeqCst),
                    1,
                    "real goal was not executed"
                );
                let caught = result.unwrap_err().downcast::<Arc<i32>>().unwrap();
                assert!(Arc::ptr_eq(&caught, &payload));
                assert_eq!(
                    mobs[1].ai.nav.speed_modifier, 1.25,
                    "vehicle navigation progress not returned"
                );
                assert_eq!(mobs[1].ai.nav.target_pos, Some([7, 8, 9]));
                assert_eq!(
                    mobs[0].ai.nav.speed_modifier, 3.75,
                    "private rider navigation not returned"
                );
                assert_eq!(mobs[0].ai.nav.target_pos, Some([1, 2, 3]));
                assert!(mobs[0].ai.nav.stuck, "private navigation progress lost");
                assert!(mobs[0].ai.navigation_redirect.is_none());
                eprintln!("RIDER_SITE_RESTORED");
            }
        ));
    }

    // Lower-layer loan test, not a native GoalContext integration test.
    #[test]
    #[ignore = "daily"]
    fn retained_controller_disables_goals_without_becoming_a_target() {
        let mut vehicle = of(71, Species::Spider);
        let mut rider = of(72, Species::Skeleton);
        rider.extra.mount = Some(vehicle.id);
        vehicle.extra.rider = Some(rider.id);
        let retained = [rider.seen(None, &crate::items::Items::empty())];
        let root = std::env::var_os("HORIZON_TEST_RESOURCES").expect("prepared resources required");
        assert!(crate::mobs::world::with_resource_test_world(
            std::path::Path::new(&root),
            &[],
            true,
            true,
            |_, _| {},
            |w, _| {
                let w = MobWorld {
                    passenger_objects: &retained,
                    ..w.clone()
                };
                drive(&mut vehicle, &w);
                assert_eq!(vehicle.ai.goals.disabled & CONTROLLED, CONTROLLED);
                assert!(w.seen(rider.id).is_none());
                assert!(w.target_info(super::super::Who::Mob(rider.id)).is_none());
                assert_eq!(w.others_near(vehicle.bounds()).count(), 0);
                vehicle.extra.rider = None;
                drive(&mut vehicle, &w);
                assert_eq!(vehicle.ai.goals.disabled & CONTROLLED, 0);
                vehicle.extra.rider = Some(rider.id);
                vehicle.no_ai = true;
                drive(&mut vehicle, &w);
                assert_eq!(vehicle.ai.goals.disabled & CONTROLLED, 0);
            }
        ));
    }

    #[test]
    fn navigation_loan_restores_both_owners_after_unwind() {
        for unwind in [false, true] {
            let kind = crate::mobs::sensor_scan_tests::kind();
            let mut rider = Mob::new(1, kind.clone(), Vec3::ZERO, 0.0);
            let mut vehicle = Mob::new(2, kind, Vec3::ZERO, 0.0);
            rider.ai.nav.target_pos = Some([1, 2, 3]);
            rider.ai.nav.speed_modifier = 1.25;
            vehicle.ai.nav.target_pos = Some([4, 5, 6]);
            vehicle.ai.nav.speed_modifier = 2.5;
            let payload = std::sync::Arc::new(17);
            let catalog = std::sync::Arc::new(
                horizon_world::attributes::entity::Catalog::from_json(&serde_json::json!({
                    "data_version": horizon_world::DATA_VERSION,
                    "attributes": [],
                    "entities": {}
                }))
                .unwrap(),
            );
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let loan = NavigationLoan::new(&mut rider, &mut vehicle, &catalog, 2);
                assert_eq!(loan.rider.ai.nav.target_pos, Some([4, 5, 6]));
                loan.rider.ai.nav.target_pos = Some([7, 8, 9]);
                loan.rider.ai.nav.speed_modifier = 3.75;
                // The rider's private navigation can also progress during AI.
                loan.rider
                    .ai
                    .navigation_redirect
                    .as_mut()
                    .unwrap()
                    .own
                    .stuck = true;
                if unwind {
                    std::panic::resume_unwind(Box::new(payload.clone()));
                }
            }));
            if unwind {
                let caught = result
                    .unwrap_err()
                    .downcast::<std::sync::Arc<i32>>()
                    .unwrap();
                assert!(std::sync::Arc::ptr_eq(&caught, &payload));
            } else {
                assert!(result.is_ok());
            }
            assert!(rider.ai.navigation_redirect.is_none());
            assert_eq!(rider.ai.nav.target_pos, Some([1, 2, 3]));
            assert_eq!(rider.ai.nav.speed_modifier, 1.25);
            assert!(rider.ai.nav.stuck);
            assert_eq!(vehicle.ai.nav.target_pos, Some([7, 8, 9]));
            assert_eq!(vehicle.ai.nav.speed_modifier, 3.75);
        }
    }

    #[test]
    fn attachments_turn_with_the_vehicle() {
        // A ravager's seat sits a sixteenth behind its centre.
        let behind = [0.0, 2.2625, -0.0625];
        let [x, y, z] = rotated(behind, 0.0);
        assert!(x.abs() < 1e-9 && (z + 0.0625).abs() < 1e-9 && y == 2.2625);
        // Facing west (yaw 90), behind is to the east.
        let [x, _, z] = rotated(behind, 90.0);
        assert!((x - 0.0625).abs() < 1e-9 && z.abs() < 1e-9);
        // 26.4 Vec3.yRot at a non-cardinal yaw.
        assert_eq!(
            seat(behind, 0.0, Vec3::ZERO, 37.42),
            Vec3::new(0.037977829575538635, 2.2625, -0.049638036638498306)
        );
    }
    fn of(id: u32, species: Species) -> Mob {
        let mut kind = (*crate::mobs::sensor_scan_tests::kind()).clone();
        kind.species = species;
        Mob::new(id, std::sync::Arc::new(kind), Vec3::ZERO, 0.0)
    }
    /// 26.3 bytecode (`javap -c`): `AbstractHorse.positionRider` and
    /// `Chicken.positionRider` set every living rider's `yBodyRot` to the
    /// vehicle's; `AbstractSkeleton.rideTick` and `Drowned.rideTick` take it
    /// from a `PathfinderMob` they control; no other vehicle or rider does.
    #[test]
    fn only_horses_chickens_and_steering_skeletons_take_the_vehicles_body() {
        let takes = |vehicle, rider, controlling| {
            takes_vehicle_body(&of(1, vehicle), &of(2, rider), controlling)
        };
        for vehicle in [
            Species::Horse,
            Species::SkeletonHorse,
            Species::Camel,
            Species::Llama,
            Species::Chicken,
        ] {
            assert!(takes(vehicle, Species::Zombie, false), "{vehicle:?}");
        }
        assert!(takes(Species::Spider, Species::Skeleton, true));
        assert!(takes(Species::Spider, Species::Drowned, true));
        assert!(!takes(Species::Spider, Species::Skeleton, false));
        // Not a PathfinderMob.
        assert!(!takes(Species::Ghast, Species::Skeleton, true));
        // Their own BodyRotationControl turns these.
        assert!(!takes(Species::Pig, Species::Zombie, true));
        assert!(!takes(Species::Ravager, Species::Pillager, true));
        assert!(!takes(Species::Hoglin, Species::Piglin, true));
        assert!(!takes(Species::Strider, Species::ZombifiedPiglin, true));
    }
    /// `Mob.getControllingPassenger` (26.3 bytecode): the first passenger,
    /// and only while no player is aboard, the vehicle has AI and the rider
    /// can steer.
    #[test]
    fn a_skeleton_steers_its_spider_only_as_its_first_passenger() {
        let mut spider = of(1, Species::Spider);
        let skeleton = of(2, Species::Skeleton);
        spider.extra.rider = Some(2);
        assert!(controls_vehicle(&spider, &skeleton, false, false));
        assert!(!controls_vehicle(&spider, &skeleton, true, false));
        assert!(!controls_vehicle(&spider, &skeleton, false, true));
        spider.extra.rider = Some(3);
        assert!(!controls_vehicle(&spider, &skeleton, false, false));
        spider.extra.rider = Some(2);
        spider.no_ai = true;
        assert!(!controls_vehicle(&spider, &skeleton, false, false));
    }
    /// `LivingEntityRenderer.extractRenderState` draws a rider of a living
    /// vehicle from `solveBodyRot` (the vehicle's body, interpolated with
    /// `rotLerp`), and anything else from its own body.
    #[test]
    fn a_rider_of_a_living_vehicle_is_drawn_from_the_vehicles_body() {
        let mut m = of(2, Species::Pillager);
        m.body_yaw = 0.0;
        m.previous_body_yaw = 0.0;
        m.head_yaw = 100.0;
        m.previous_head_yaw = 100.0;
        m.extra.mount = Some(7);
        m.extra.vehicle_body = Some((7, 30.0, 50.0));
        let close = |a: f32, b: f32| (a - b).abs() < 1e-4;
        // Halfway, the vehicle's body is at 40: the head is 60 off, so the
        // body is 85-clamped to 40 and turned a fifth of 60 toward the head.
        assert!(close(super::super::anim::body_rot(&m, 0.5), 52.0));
        assert!(close(super::super::anim::state(&m, 0.5).y_rot, 48.0));
        // Off that vehicle (or onto a boat), its own body again.
        m.extra.mount = Some(8);
        assert!(close(super::super::anim::body_rot(&m, 0.5), 0.0));
        m.extra.mount = None;
        assert!(close(super::super::anim::body_rot(&m, 0.5), 0.0));
    }
    fn npc(scale: f32) -> Mob {
        let mut kind = (*crate::mobs::sensor_scan_tests::kind()).clone();
        kind.id = "minecraft:player".into();
        let mut m = Mob::new(1, std::sync::Arc::new(kind), Vec3::ZERO, 0.0);
        m.extra.model_scale = scale;
        m
    }
    /// An NPC plugin's enlarged fake player: the name it carries sits on the
    /// top of its scaled box, and on a seat it hangs `Avatar`'s 0.6 lower, scaled too.
    #[test]
    fn a_scaled_player_carries_and_sits_in_its_scale() {
        let close = |a: f64, b: f64| (a - b).abs() < 1e-6;
        assert!(close(passenger_attachment(&npc(0.0))[1], 1.8));
        assert!(close(passenger_attachment(&npc(1.5))[1], 2.7));
        assert!(close(vehicle_attachment(&npc(0.0), 1.375), 0.6));
        assert!(close(vehicle_attachment(&npc(1.5), 1.375), 0.9));
        // On a seat at y 55 (a text display, whose attachment is its feet):
        // a 1.5 NPC's feet at 54.1, where the server puts it.
        let seat = seat(
            [0.0; 3],
            vehicle_attachment(&npc(1.5), 1.375),
            Vec3::new(0.0, 55.0, 0.0),
            0.0,
        );
        assert!(close(seat.y, 54.1));
    }
    /// A scaled vehicle that is not an avatar: `remote_mob_attributes` puts
    /// `minecraft:scale` on any living entity, so the seat rides at the scaled
    /// box height on a cow as on a fake player.
    #[test]
    fn a_scaled_vehicle_seat_stays_scaled() {
        let close = |a: f64, b: f64| (a - b).abs() < 1e-6;
        let mut cow = Mob::new(1, crate::mobs::sensor_scan_tests::kind(), Vec3::ZERO, 0.0);
        // `EntityTypes.COW`: passengerAttachments(1.36875F).
        assert!(close(passenger_attachment(&cow)[1], 1.36875));
        cow.extra.model_scale = 2.0;
        assert!(close(passenger_attachment(&cow)[1], 2.7375));
    }
    /// The attachments are `EntityTypes` floats widened to double, and a
    /// zombie's seat (2.0125) is above its box (1.95).
    #[test]
    fn seats_are_the_entity_type_floats() {
        let close = |a: f64, b: f64| (a - b).abs() < 1e-12;
        assert!(close(up(0.86875)[1], 0.868_749_976_158_142_1));
        assert!(close(f64::from(0.7_f32), 0.699_999_988_079_071));
        assert!(close(
            up(2.0125)[1] - f64::from(0.7_f32),
            1.312_500_059_604_645
        ));
    }
    /// `Pig.getDefaultDimensions`: BABY_DIMENSIONS overrides PASSENGER.
    #[test]
    fn a_baby_pig_uses_its_own_passenger_attachment() {
        let mut kind = (*crate::mobs::sensor_scan_tests::kind()).clone();
        kind.id = "minecraft:pig".into();
        kind.species = Species::Pig;
        let kind = std::sync::Arc::new(kind);
        let mut vehicle = Mob::new(1, kind.clone(), Vec3::new(4.5, 200.0, 4.5), 0.0);
        let rider = Mob::new(2, kind, Vec3::ZERO, 0.0);
        for (scale, baby_y, adult_y) in [
            (0.0, 0.5, 0.868_749_976_158_142_1),
            (1.0, 0.5, 0.868_749_976_158_142_1),
            (2.0, 1.0, 1.737_499_952_316_284_2),
        ] {
            vehicle.extra.model_scale = scale;
            for (age, expected) in [(-24000, baby_y), (-1, baby_y), (0, adult_y), (42, adult_y)] {
                vehicle.extra.age = age;
                let attachment = passenger_attachment(&vehicle);
                assert_eq!(attachment, [0.0, expected, 0.0], "age={age}, scale={scale}");
                let offset = vehicle_attachment(&rider, vehicle.width());
                assert_eq!(offset, 0.0);
                assert_eq!(
                    seat(attachment, offset, vehicle.position, vehicle.yaw),
                    Vec3::new(4.5, 200.0 + expected, 4.5)
                );
            }
        }
    }

    #[test]
    fn archers_keep_their_distance_and_brawlers_close_in() {
        assert!(ranged(Species::Skeleton) && ranged(Species::Pillager));
        assert!(!ranged(Species::Zombie) && !ranged(Species::Vindicator));
    }
    /// `Spider.getVehicleAttachmentPoint` and
    /// `CaveSpider.getVehicleAttachmentPoint`: a vehicle no wider than the
    /// spider takes the spider's fixed seat — 0.3125 of its scale, and a cave
    /// spider's 0.21875 — and a wider one the type's default.
    #[test]
    #[ignore = "daily"]
    fn a_spider_sits_by_its_own_rule_on_a_narrow_vehicle() {
        // World-gated: without the extracted data the body never runs.
        let _ = crate::mobs::world::with_test_world(&[], |_, types| {
            let new = |kind: &str| {
                Mob::new(
                    1,
                    std::sync::Arc::new(types.types[kind].clone()),
                    Vec3::ZERO,
                    0.0,
                )
            };
            let close = |a: f64, b: f64| (a - b).abs() < 1e-9;
            let chicken = 0.4_f32;
            // Wider than either spider (the boat's 1.375 is not).
            let wide = 2.0_f32;
            let spider = new("minecraft:spider");
            let cave = new("minecraft:cave_spider");
            assert!(spider.width() > chicken && cave.width() > chicken);
            assert!(spider.width() < wide && cave.width() < wide);
            assert!(close(vehicle_attachment(&spider, chicken), 0.3125));
            assert!(close(vehicle_attachment(&cave, chicken), 0.21875));
            assert!(close(vehicle_attachment(&spider, wide), 0.0));
            assert!(close(vehicle_attachment(&cave, wide), 0.0));
            let mut big = new("minecraft:cave_spider");
            big.extra.model_scale = 2.0;
            assert!(close(vehicle_attachment(&big, chicken), 0.4375));
        });
    }

    /// `Shulker.startRiding`: `setAttachFace(Direction.DOWN)` runs before
    /// `Entity.startRiding` decides, so a shulker that boards a vehicle sits
    /// lid up whatever face it was stuck to - and one whose board is refused
    /// still ends up lid up. No other rider's face data moves.
    #[test]
    fn a_shulker_that_boards_sits_lid_up() {
        let mob = |id: u32, name: &str, species: Species, face: u8| {
            let mut kind = (*crate::mobs::sensor_scan_tests::kind()).clone();
            kind.id = name.into();
            kind.species = species;
            let mut m = Mob::new(id, std::sync::Arc::new(kind), Vec3::ZERO, 0.0);
            m.extra.variant3 = face;
            m
        };
        // Attached to the block to its east (face 5) and saddled by nobody.
        let mut mobs: JoinList<_> = [
            mob(1, "minecraft:shulker", Species::Shulker, 5),
            mob(2, "minecraft:pig", Species::Pig, 0),
        ]
        .into_iter()
        .collect();
        assert!(start_riding(&mut mobs, 1, 2), "the shulker boards");
        assert_eq!(mobs[0].extra.variant3, 0, "riding lid up");
        assert_eq!(mobs[1].extra.rider, Some(1));

        // A vehicle that already carries someone refuses the board, but the
        // face has already gone back to `DOWN`.
        let mut refused: JoinList<_> = [
            mob(1, "minecraft:shulker", Species::Shulker, 3),
            mob(2, "minecraft:pig", Species::Pig, 0),
            mob(9, "minecraft:zombie", Species::Zombie, 0),
        ]
        .into_iter()
        .collect();
        refused[1].extra.rider = Some(9);
        assert!(!start_riding(&mut refused, 1, 2));
        assert_eq!(refused[0].extra.variant3, 0);
        assert_eq!(refused[0].extra.mount, None);

        // `Entity.startRiding` for anything else leaves the data alone.
        let mut others: JoinList<_> = [
            mob(1, "minecraft:cow", Species::Cow, 4),
            mob(2, "minecraft:pig", Species::Pig, 0),
        ]
        .into_iter()
        .collect();
        assert!(start_riding(&mut others, 1, 2));
        assert_eq!(others[0].extra.variant3, 4);

        // A camel takes riders while it carries at most two: the first stays
        // extra.rider, and a fourth is refused.
        let mut camel_ride: JoinList<_> = [
            mob(1, "minecraft:husk", Species::Husk, 0),
            mob(2, "minecraft:parched", Species::Parched, 0),
            mob(3, "minecraft:zombie", Species::Zombie, 0),
            mob(4, "minecraft:husk", Species::Husk, 0),
            mob(10, "minecraft:camel_husk", Species::CamelHusk, 0),
        ]
        .into_iter()
        .collect();
        assert!(start_riding(&mut camel_ride, 1, 10), "first rider boards");
        assert_eq!(camel_ride[4].extra.rider, Some(1), "first rider is driver");
        assert!(start_riding(&mut camel_ride, 2, 10), "second rider boards");
        assert_eq!(camel_ride[1].extra.mount, Some(10));
        assert_eq!(camel_ride[4].extra.rider, Some(1), "driver stays");
        assert!(start_riding(&mut camel_ride, 3, 10), "a third still fits");
        assert!(!start_riding(&mut camel_ride, 4, 10), "a fourth is refused");
        assert_eq!(camel_ride[3].extra.mount, None);

        // Any other mob carries one.
        let mut single: JoinList<_> = [
            mob(1, "minecraft:zombie", Species::Zombie, 0),
            mob(2, "minecraft:husk", Species::Husk, 0),
            mob(10, "minecraft:chicken", Species::Chicken, 0),
        ]
        .into_iter()
        .collect();
        assert!(start_riding(&mut single, 1, 10));
        assert!(!start_riding(&mut single, 2, 10));
    }

    /// `Entity.setPose` on a mob getting off: a sitting cat that leaves its
    /// horse is standing afterwards (`stop_riding` with the pose the horse
    /// search fit), at the spot it was set down.
    #[test]
    fn a_sitting_cat_stands_when_it_gets_off() {
        let mut cat = of(2, Species::Cat);
        cat.extra.pose = super::super::sync::SITTING;
        cat.extra.mount = Some(1);
        assert_eq!(
            super::super::sync::pose_id(&cat),
            super::super::sync::SITTING
        );
        stop_riding(
            &mut cat,
            Some((Vec3::new(1.0, 64.0, 1.0), Some(mod_api::Pose::Standing))),
        );
        assert_eq!(cat.extra.mount, None);
        assert_eq!(cat.position, Vec3::new(1.0, 64.0, 1.0));
        assert_eq!(
            super::super::sync::pose_id(&cat),
            super::super::sync::STANDING
        );
    }

    /// `stop_riding`'s placement is a `setPos` off the vehicle: a shulker
    /// lands centred on its block, a pig at the raw dismount point.
    #[test]
    fn a_shulker_getting_off_is_centred_but_a_pig_keeps_the_raw_point() {
        let at = Vec3::new(2.9, 64.4, -0.2);
        let mut shulker = of(2, Species::Shulker);
        shulker.extra.mount = Some(1);
        shulker.extra.passenger = true;
        stop_riding(&mut shulker, Some((at, None)));
        assert_eq!(shulker.position, Vec3::new(2.5, 64.0, -0.5));
        assert_eq!(shulker.previous, shulker.position);
        let mut pig = of(2, Species::Pig);
        pig.extra.mount = Some(1);
        pig.extra.passenger = true;
        stop_riding(&mut pig, Some((at, None)));
        assert_eq!(pig.position, at);
    }

    /// `Strider.getDismountLocationForPassenger` for a mob passenger: the
    /// columns along the rider's facing, skipping lava. With lava over the
    /// straight-ahead column the rider lands elsewhere on the floor,
    /// standing.
    #[test]
    #[ignore = "daily"]
    fn a_mob_gets_off_a_strider_clear_of_the_lava() {
        let items = crate::items::Items::empty();
        let run = |lava: &[[i32; 3]]| {
            let lava = lava.to_vec();
            let mut found = None;
            crate::mobs::world::with_built_test_world(
                &[],
                |world, registry| {
                    world.chunks.insert(
                        (0, 0),
                        std::sync::Arc::new(crate::chunk::Chunk::empty(0, 0)),
                    );
                    let stone = registry.default_state("minecraft:stone").unwrap();
                    let lava_state = registry.default_state("minecraft:lava").unwrap();
                    for x in 6..=10 {
                        for z in 6..=10 {
                            world.set(x, 63, z, stone).unwrap();
                        }
                    }
                    for [x, y, z] in &lava {
                        world.set(*x, *y, *z, lava_state).unwrap();
                    }
                },
                |w, types| {
                    let kind = std::sync::Arc::new(types.types["minecraft:strider"].clone());
                    let strider = Mob::new(1, kind, Vec3::new(8.5, 64.0, 8.5), 0.0);
                    let seen = strider.seen(None, &items);
                    found = Some(dismount_location(w, &seen, 0.6, 1.95, 0.0, false));
                },
            );
            found
        };
        // No lava: straight ahead of the rider's facing (south), on the floor.
        let (at, pose) = run(&[]).expect("test world");
        assert_eq!(at, Vec3::new(8.5, 64.0, 9.5));
        assert_eq!(pose, Some(mod_api::Pose::Standing));
        // Lava over the straight-ahead column: not there, still standing.
        let (at, pose) = run(&[[8, 64, 9]]).expect("test world");
        assert_ne!(at, Vec3::new(8.5, 64.0, 9.5), "not into the lava");
        assert_eq!(at.y, 64.0);
        assert_eq!(pose, Some(mod_api::Pose::Standing));
    }

    /// `AbstractHorse.getDismountLocationForPassenger` for a mob passenger:
    /// out of the horse's box to the main hand's side (the right, west of a
    /// south-facing horse), standing.
    #[test]
    #[ignore = "daily"]
    fn a_mob_gets_off_a_horse_at_its_side_standing() {
        let items = crate::items::Items::empty();
        let mut found = None;
        crate::mobs::world::with_built_test_world(
            &[],
            |world, registry| {
                world.chunks.insert(
                    (0, 0),
                    std::sync::Arc::new(crate::chunk::Chunk::empty(0, 0)),
                );
                let stone = registry.default_state("minecraft:stone").unwrap();
                for x in 6..=10 {
                    for z in 6..=10 {
                        world.set(x, 63, z, stone).unwrap();
                    }
                }
            },
            |w, types| {
                let kind = std::sync::Arc::new(types.types["minecraft:horse"].clone());
                let horse = Mob::new(1, kind, Vec3::new(8.5, 64.0, 8.5), 0.0);
                let seen = horse.seen(None, &items);
                found = Some(dismount_location(w, &seen, 0.6, 0.5, 0.0, false));
            },
        );
        let (at, pose) = found.expect("test world");
        // `(1.3964844 + 0.6 + 1e-5) / 2` west of the horse's centre: the
        // edge of the square the two boxes span.
        assert!(
            (at.x - (8.5 - (1.396_484_4 + 0.6 + 1e-5) / 2.0)).abs() < 1e-4,
            "{at:?}"
        );
        assert_eq!(at.y, 64.0);
        assert!((at.z - 8.5).abs() < 1e-6, "{at:?}");
        assert_eq!(pose, Some(mod_api::Pose::Standing));
    }
}

#[cfg(test)]
mod happy_ghast_seat_tests {
    use super::happy_ghast_attachment;

    #[test]
    fn passengers_take_separate_seats() {
        assert_eq!(happy_ghast_attachment(0), [0.0, 4.0, 1.7]);
        let seats: Vec<_> = (0..4).map(happy_ghast_attachment).collect();
        for (i, a) in seats.iter().enumerate() {
            assert!(seats[i + 1..].iter().all(|b| a != b));
        }
        assert_eq!(happy_ghast_attachment(9), seats[3]);
    }

    #[test]
    fn content_mod_mob_uses_configured_passenger_attachments() {
        let close = |a: f64, b: f64| (a - b).abs() < 1e-6;
        let mut kind = (*crate::mobs::sensor_scan_tests::kind()).clone();
        kind.id = "ruby:bird".into();
        kind.species = super::Species::Zombie;
        kind.passenger_attachments = vec![[0.0, 0.7, -0.1], [0.0, 0.9, 0.2]];
        let kind = std::sync::Arc::new(kind);

        let vehicle = super::Mob::new(1, kind.clone(), horizon_core::geometry::Vec3::ZERO, 0.0);
        let first = super::passenger_attachment(&vehicle);
        assert!(close(first[0], 0.0));
        assert!(close(first[1], 0.7));
        assert!(close(first[2], -0.1));

        let second = super::passenger_attachment_at(&vehicle, 1);
        assert!(close(second[0], 0.0));
        assert!(close(second[1], 0.9));
        assert!(close(second[2], 0.2));

        // Clamps to last seat
        let clamped = super::passenger_attachment_at(&vehicle, 5);
        assert_eq!(clamped, second);

        // Scale scales the attachments
        let mut scaled = super::Mob::new(2, kind, horizon_core::geometry::Vec3::ZERO, 0.0);
        scaled.extra.model_scale = 2.0;
        let scaled_first = super::passenger_attachment(&scaled);
        assert!(close(scaled_first[1], 1.4));
        assert!(close(scaled_first[2], -0.2));
    }
}

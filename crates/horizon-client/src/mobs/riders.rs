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

pub mod attachment_points;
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
    let [x, y, z] = type_point(v, index);
    // AbstractHorse.getPassengerAttachmentPoint: a rearing horse slides it,
    // after the scaled attachment (`rear_offset` scales itself).
    let rear = super::equine::rear_offset(v);
    [x + rear[0], y + rear[1], z + rear[2]]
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
    type_point(v, 0)
}
/// Passenger point `index` of the type in the size the mob has now: its scale, and what
/// `getDefaultDimensions` makes of its state (a phantom's size, a goat's leap).
fn type_point(v: &Mob, index: usize) -> [f64; 3] {
    // `Camel.getPassengerAttachmentPoint` takes the scaled box and the scale itself.
    if super::camel::is_camel(v.species()) {
        return super::camel::passenger_attachment(v);
    }
    let [x, y, z] = base_attachment_at(v, index);
    let ([across, up], s) = (attachment_points::state_scale(v), scale(v));
    [x * across * s, y * up * s, z * across * s]
}
/// `EntityAttachments.getAverage(PASSENGER)`: the mean of the type's passenger
/// points in its scale, unturned (where `Mob.shearItem` drops sheared equipment).
pub fn average_attachment(v: &Mob) -> [f64; 3] {
    // A camel's type lists none: `EntityAttachment.PASSENGER` falls back to the
    // top of its box (`Camel.getPassengerAttachmentPoint` places the riders).
    if matches!(v.species(), Species::Camel | Species::CamelHusk) {
        return [0.0, f64::from(v.height()), 0.0];
    }
    let count = type_seats(v);
    let mut sum = [0.0; 3];
    for i in 0..count {
        for (total, c) in sum.iter_mut().zip(type_point(v, i)) {
            *total += c;
        }
    }
    // `Vec3.scale(1.0F / points.size())`: the float's widening.
    let share = f64::from(1.0_f32 / count as f32);
    sum.map(|c| c * share)
}
/// How many passenger points the type lists.
fn type_seats(v: &Mob) -> usize {
    if !v.kind.passenger_attachments.is_empty() {
        v.kind.passenger_attachments.len()
    } else if v.species() == Species::HappyGhast {
        4
    } else {
        1
    }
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
/// The seat of a baby whose class has a `BABY_DIMENSIONS` with a passenger attachment of its own;
/// the rest sit their rider on the top of the box or scale the adult's point.
fn baby_attachment_at(species: Species, index: usize) -> Option<[f64; 3]> {
    // `EntityDimensions.scale`: the points are doubles, the factor a float.
    let scaled = |[x, y, z]: [f64; 3], by: f32| [x, y, z].map(|c| c * f64::from(by));
    // `AbstractChestedHorse.babyDimensions`: the adult's height and `0.03125F`, halved.
    let chested = |height: f32| scaled(pt32(0.0, height + 0.031_25, -0.312_5), 0.5);
    Some(match species {
        Species::Axolotl => up(0.1875),
        Species::Chicken | Species::Fox => up(0.375),
        Species::Cow | Species::Mooshroom => up(0.75),
        Species::Sheep => up(0.5625),
        Species::Goat => up(0.53125),
        Species::Pig | Species::Nautilus => up(0.5),
        Species::Cat | Species::Ocelot | Species::Dolphin => up(0.3125),
        Species::Panda => up(0.5625),
        Species::PolarBear => up(0.625),
        Species::Strider => up(0.65625),
        Species::Hoglin | Species::Zoglin => up(0.875),
        Species::Wolf => up(0.4375),
        Species::Horse => scaled(up(1.475), 0.7),
        Species::SkeletonHorse | Species::ZombieHorse => scaled(up(1.35), 0.7),
        Species::Donkey => chested(1.5),
        Species::Mule => chested(1.6),
        // `(1.87F - 0.25F) * 0.5F` and `-0.3F * 0.5F`.
        Species::Llama | Species::TraderLlama => pt32(0.0, 0.81, -0.15),
        Species::Turtle => scaled(pt(0.0, 0.4, -0.25), 0.3),
        Species::HappyGhast => scaled(happy_ghast_attachment(index), 0.2375),
        _ => return None,
    })
}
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
    if baby && let Some(point) = baby_attachment_at(v.species(), index) {
        return point;
    }
    match v.species() {
        Species::Chicken => pt(0.0, 0.7, -0.1),
        Species::Spider => up(0.765),
        Species::Ravager => pt(0.0, 2.2625, -0.0625),
        Species::Horse => up(1.44375),
        Species::Donkey => up(1.1125),
        Species::Mule => up(1.2125),
        Species::SkeletonHorse | Species::ZombieHorse => up(1.31875),
        Species::Pig => up(0.86875),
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
        Species::Llama | Species::TraderLlama => pt(0.0, 1.37, -0.3),
        Species::Turtle => pt(0.0, 0.55625, -0.25),
        Species::Wolf => pt(0.0, 0.81875, -0.0625),
        Species::Witch => up(2.2625),
        Species::Evoker | Species::Illusioner | Species::Pillager | Species::Vindicator => up(2.0),
        Species::ZombifiedPiglin if !baby => up(2.0),
        Species::Zombie | Species::Drowned | Species::Frostbite if !baby => up(2.0125),
        Species::Piglin | Species::PiglinBrute if !baby => up(2.0125),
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
    unscaled_vehicle_attachment(r, vehicle_width) * attachment_points::state_scale(r)[1] * scale(r)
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
        S::Zombie | S::Husk | S::Drowned | S::Frostbite | S::ZombifiedPiglin if r.is_baby() => {
            0.1875
        }
        S::ZombieVillager if r.is_baby() => 0.125,
        // `Piglin.BABY_DIMENSIONS`' vehicle attachment.
        S::Piglin if r.is_baby() => 0.1875,
        S::Zombie
        | S::Husk
        | S::Drowned
        | S::Frostbite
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
        S::HappyGhast if r.is_baby() => f64::from(-0.5_f32) * f64::from(0.2375_f32),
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

/// Ranged riders keep this far from their target instead of closing in. A
/// frostbite is not one of them: `RangedZombieRangedAttackGoal(..., false,
/// false)` passes `stopWhenInRange = false`, and `Mob.getNavigation` of a
/// rider that controls its vehicle is the vehicle's, so its chicken walks up
/// to the target, ice ball or none.
const RANGED_DISTANCE: f64 = 8.0;
fn ranged(s: Species) -> bool {
    matches!(
        s,
        Species::Skeleton
            | Species::Stray
            | Species::Bogged
            | Species::Parched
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
        .filter(|r| r.alive && !w.entity_type_is("minecraft:non_controlling_rider", &r.kind.id))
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
            vehicle: vehicle.id,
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
mod tests;

#[cfg(test)]
mod happy_ghast_seat_tests;

#[cfg(test)]
mod frostbite_seat_tests {
    use super::*;
    use crate::mobs::Mob;
    use std::sync::Arc;

    fn mob_of(species: Species, baby: bool) -> Mob {
        let mut kind = (*crate::mobs::sensor_scan_tests::kind()).clone();
        kind.species = species;
        let mut m = Mob::new(1, Arc::new(kind), horizon_core::geometry::Vec3::ZERO, 0.0);
        if baby {
            m.extra.age = -1;
        }
        m
    }

    /// `Zombie`'s attachment points are the frostbite's: a passenger sits at
    /// 2.0125 on an adult, and the rider's own seat is 0.1875 up as a baby and
    /// 0.7 grown (the lists hold `f32` values).
    #[test]
    fn a_frostbite_sits_and_carries_like_a_zombie() {
        for baby in [false, true] {
            let (frostbite, zombie) = (
                mob_of(Species::Frostbite, baby),
                mob_of(Species::Zombie, baby),
            );
            assert_eq!(
                base_attachment_at(&frostbite, 0),
                base_attachment_at(&zombie, 0),
                "baby {baby}"
            );
            assert_eq!(
                unscaled_vehicle_attachment(&frostbite, 1.0),
                unscaled_vehicle_attachment(&zombie, 1.0),
                "baby {baby}"
            );
        }
        assert_eq!(
            base_attachment_at(&mob_of(Species::Frostbite, false), 0)[1],
            f64::from(2.0125_f32)
        );
        assert_eq!(
            unscaled_vehicle_attachment(&mob_of(Species::Frostbite, false), 1.0),
            f64::from(0.7_f32)
        );
        assert_eq!(
            unscaled_vehicle_attachment(&mob_of(Species::Frostbite, true), 1.0),
            0.1875
        );
        // The baby zombified piglin is a baby `Zombie` in vanilla too.
        assert_eq!(
            unscaled_vehicle_attachment(&mob_of(Species::ZombifiedPiglin, true), 1.0),
            0.1875
        );
    }
}

//! `Entity.getAttachments()`: the named points of an entity's size, for a mod that asks where a
//! rider sits, where a name tag hangs or where a warden's sonic boom starts. They are the points
//! of the type and pose alone, so what a vehicle's `getPassengerAttachmentPoint` adds for its
//! riders (a rearing horse's slide, a camel's sinking back) isn't in them.
use super::{avatar, rotated, scale, type_point, type_seats, unscaled_vehicle_attachment};
use crate::mobs::{Mob, Species, camel, polar_bear, sniffer, warden};
use mod_api::{EntityAttachment, Pose};

/// `Avatar.DEFAULT_VEHICLE_ATTACHMENT`.
pub const AVATAR_VEHICLE: f64 = 0.6;

/// `EntityAttachment.createFallbackPoints`: the only point of a size that lists none.
pub fn fallback(attachment: EntityAttachment, height: f32) -> [f64; 3] {
    let y = match attachment {
        EntityAttachment::Passenger | EntityAttachment::NameTag => f64::from(height),
        EntityAttachment::Vehicle => 0.0,
        EntityAttachment::WardenChest => f64::from(height) / 2.0,
    };
    [0.0, y, 0.0]
}

/// The only point of a player's or mannequin's size (`Avatar.POSES`): standing and crouching
/// carry the vehicle attachment, the lying poses don't.
pub fn avatar_point(attachment: EntityAttachment, pose: Pose, height: f32, scale: f32) -> [f64; 3] {
    let lies = matches!(
        pose,
        Pose::Sleeping | Pose::FallFlying | Pose::Swimming | Pose::SpinAttack | Pose::Dying
    );
    if attachment == EntityAttachment::Vehicle && !lies {
        return [0.0, AVATAR_VEHICLE * f64::from(scale), 0.0];
    }
    fallback(attachment, height)
}

/// `EntityAttachments.getNullable` of a mob's current size, not yet turned with it
/// ([`turned`]). `None` past the last point.
pub fn mob_point(m: &Mob, attachment: EntityAttachment, index: usize) -> Option<[f64; 3]> {
    if avatar(m) {
        let point = avatar_point(attachment, m.pose(), m.height(), m.model_scale());
        return (index == 0).then_some(point);
    }
    if attachment == EntityAttachment::Passenger && !bare_size(m) {
        if index >= type_seats(m) {
            return None;
        }
        return Some(type_point(m, index));
    }
    if index > 0 {
        return None;
    }
    Some(match attachment {
        EntityAttachment::Vehicle if !bare_size(m) => {
            // No vehicle is this wide: a spider's own rule for narrow ones isn't its size's.
            let y = unscaled_vehicle_attachment(m, f32::INFINITY);
            [0.0, y * state_scale(m)[1] * scale(m), 0.0]
        }
        EntityAttachment::NameTag if !bare_size(m) => [0.0, m.name_tag_height(), 0.0],
        // `EntityTypes.WARDEN`: `.attach(EntityAttachment.WARDEN_CHEST, 0.0F, 1.6F, 0.0F)`.
        EntityAttachment::WardenChest if m.species() == Species::Warden && !bare_size(m) => {
            [0.0, f64::from(1.6_f32) * scale(m), 0.0]
        }
        _ => fallback(attachment, m.height()),
    })
}

/// `EntityAttachments.transformPoint`: a point turned with an entity that faces `yaw`.
pub fn turned(point: [f64; 3], yaw: f32) -> [f64; 3] {
    rotated(point, yaw)
}

/// Whether the mob's size right now lists no points of its own: `SLEEPING_DIMENSIONS`,
/// `Sniffer.DIGGING_DIMENSIONS`, a warden underground, and every size of a camel, which
/// places its riders in `getPassengerAttachmentPoint`.
fn bare_size(m: &Mob) -> bool {
    m.pose() == Pose::Sleeping
        || camel::is_camel(m.species())
        || m.species() == Species::Sniffer && sniffer::digging(m)
        || m.species() == Species::Warden && warden::digging_or_emerging(m)
}

/// What `getDefaultDimensions` multiplies the type's listed points by, across and up. Points at
/// the top of the box come from the box, which has it.
pub(super) fn state_scale(m: &Mob) -> [f64; 2] {
    let both = |s: f32| [f64::from(s); 2];
    match m.species() {
        Species::Goat if m.pose() == Pose::LongJumping => both(0.7),
        Species::Phantom => both(1.0 + 0.15 * m.extra.size as f32),
        // `getAgeScale`: a baby sniffer has no size of its own.
        Species::Sniffer if m.is_baby() => both(0.5),
        // An adult polar bear lists no seat, so its box is the seat's height.
        Species::PolarBear if m.is_baby() => [1.0, f64::from(polar_bear::stand_box_scale(m))],
        _ => [1.0; 2],
    }
}

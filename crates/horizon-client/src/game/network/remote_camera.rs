//! A server's spectator camera (`ClientPacketListener.handleSetCamera`,
//! `Minecraft.cameraEntity`): `/spectate` or a spectator's click (sent as
//! `MultiPlayerGameMode.spectate`) attaches the view to another entity. The
//! view follows that entity while the player stands still and sends no moves
//! (`LocalPlayer.isControlledCamera`); the server keeps its player on the
//! camera and lets go when the player sneaks.
#[cfg(test)]
#[path = "tests/remote_camera_tests.rs"]
mod camera_tests;
#[cfg(test)]
#[path = "tests/remote_camera_display_tests.rs"]
mod display_camera_tests;

use super::Game;
use horizon_client::{
    camera::{CameraEntity, LivingCamera},
    entities::{ArmorStand, Cushion, ExperienceOrb, ItemEntity, ItemFrame, Painting},
    mobs::{Mob, Species},
};

/// `Minecraft.setCameraEntity` from a ClientboundSetCameraPacket: the player's
/// own id puts the view back on the player; an id the level does not hold
/// changes nothing (`ClientboundSetCameraPacket.getEntity` is null).
pub(super) fn camera_after_packet(
    current: Option<ServerCamera>,
    player_id: i32,
    camera_id: i32,
    in_level: bool,
) -> Option<ServerCamera> {
    if camera_id == player_id {
        None
    } else if in_level {
        Some(ServerCamera::Entity(camera_id))
    } else {
        current
    }
}

/// `Minecraft.cameraEntity` when a server put the view on another entity.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum ServerCamera {
    /// An entity of the level.
    Entity(i32),
    /// One the level has dropped since. `Camera.entity` is the object itself, and neither
    /// `ClientLevel.removeEntity` nor an `AddEntity` that takes over its id calls
    /// `Minecraft.setCameraEntity`: the view stays as that entity left it until a packet names
    /// another one. The entity that takes its id is neither followed nor hidden as the camera.
    Left(LeftCamera),
}

/// What is still read of a camera entity the level has dropped.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct LeftCamera {
    id: i32,
    uuid: Option<u128>,
    view: CameraEntity,
    /// Its `entity_post_effect`, for when the view comes back to first person.
    post_effect: Option<&'static str>,
}

impl ServerCamera {
    pub(super) fn id(self) -> i32 {
        match self {
            Self::Entity(id) => id,
            Self::Left(left) => left.id,
        }
    }
}

/// `LivingEntity.isSleeping` as the mobs this client tracks keep it, with
/// `getBedOrientation().toYRot()` (`Direction.toYRot`: south 0, west 90,
/// north 180, east 270) as the inner value: a villager or wandering trader
/// in its bed and another player in theirs (`bed_facing_code` in
/// `extra.ints[1]`, set from `SLEEPING_POS_ID`), or a fox asleep with no
/// bed (`Fox.isSleeping` overrides against its flag, and its
/// `getBedOrientation` is empty).
fn mob_sleeping(m: &Mob) -> Option<Option<f32>> {
    let bed_yaw = |code: i32| match code {
        1 => Some(180.0),
        2 => Some(0.0),
        3 => Some(90.0),
        4 => Some(270.0),
        _ => None,
    };
    if horizon_client::mobs::villager::sleeping(m) {
        return Some(bed_yaw(m.extra.ints[1]));
    }
    if &*m.kind.id == "minecraft:player" && m.extra.ints[1] != 0 {
        return Some(bed_yaw(m.extra.ints[1]));
    }
    if m.species() == Species::Fox
        && horizon_client::mobs::fox::flag(m, horizon_client::mobs::fox::SLEEPING)
    {
        return Some(None);
    }
    None
}

/// `Camera.alignWithEntity`'s view of a mob or another player: its
/// interpolated position, `getViewYRot`/`getViewXRot` and eye height, with
/// its scale and camera distance for a detached view. A living entity's
/// `getViewYRot` is its head's yaw (`yHeadRot`), not its body's `yRot`.
pub(super) fn mob_camera_entity(m: &Mob) -> CameraEntity {
    let attribute =
        |name: &str, default: f64| m.kind.attributes.get(name).copied().unwrap_or(default);
    CameraEntity {
        position: [m.position.x, m.position.y, m.position.z],
        previous: [m.previous.x, m.previous.y, m.previous.z],
        x_rot: m.head_pitch,
        y_rot: m.head_yaw,
        x_rot_o: m.previous_head_pitch,
        y_rot_o: m.previous_head_yaw,
        eye_height: m.eye_height() as f32,
        living: Some(LivingCamera {
            scale: attribute("minecraft:scale", 1.0) as f32,
            camera_distance: attribute("minecraft:camera_distance", 4.0),
            sleeping: mob_sleeping(m),
            dead: None,
        }),
        mount: None,
    }
}

/// `Camera.alignWithEntity`'s view of an armor stand, the usual camera of a
/// server's cutscene or menu scene. `ArmorStand.setYHeadRot` keeps its head
/// on `yRot`, so its view turns with its yaw; its eyes are its dimensions'
/// (`getDimensionsMarker`): none for a marker, `BABY_DIMENSIONS`' 0.9875 for
/// a small stand, the type's 1.7775 otherwise.
pub(super) fn stand_camera_entity(a: &ArmorStand) -> CameraEntity {
    let eye_height = if a.marker {
        0.0
    } else {
        a.probe_dimensions().2 as f32
    };
    CameraEntity {
        position: [a.position.x, a.position.y, a.position.z],
        previous: [a.previous.x, a.previous.y, a.previous.z],
        x_rot: a.pitch,
        y_rot: a.yaw,
        x_rot_o: a.pitch,
        y_rot_o: a.previous_yaw,
        eye_height,
        living: Some(LivingCamera {
            scale: 1.0,
            camera_distance: 4.0,
            sleeping: None,
            dead: None,
        }),
        mount: None,
    }
}

/// `Camera.alignWithEntity`'s view of a boat, which is not living (no
/// `getScale`, no camera distance): its interpolated position and `Entity`'s
/// view rotation, with `EntityType.BOAT`'s `eyeHeight(0.5625F)`.
pub(super) fn boat_camera_entity(b: &super::boats::Boat) -> CameraEntity {
    CameraEntity {
        position: [b.position.x, b.position.y, b.position.z],
        previous: [b.previous.x, b.previous.y, b.previous.z],
        x_rot: b.pitch,
        y_rot: b.yaw,
        x_rot_o: b.pitch,
        y_rot_o: b.previous_yaw,
        eye_height: 0.5625_f32,
        living: None,
        mount: None,
    }
}
/// `Camera.alignWithEntity`'s view of an item frame: a hanging entity sits at
/// the centre of its box, the block's centre pulled 0.46875 out of the wall
/// (`HangingEntity.recalculateBoundingBox` of `ItemFrame.createBoundingBox`),
/// does not move, and has `EntityType.ITEM_FRAME`'s zero eye height.
/// `ItemFrame.setDirection` turns it: `get2DDataValue() * 90` in yaw (south 0,
/// west 1, north 2, east 3), or `-90 * getAxisDirection().getStep()` in pitch
/// on the floor and ceiling.
pub(super) fn frame_camera_entity(f: &ItemFrame) -> CameraEntity {
    let step = f.step().map(f64::from);
    let at: [f64; 3] = std::array::from_fn(|i| f64::from(f.pos[i]) + 0.5 - step[i] * 0.46875);
    let (y_rot, x_rot) = match f.facing {
        0 => (0.0, 90.0),
        1 => (0.0, -90.0),
        2 => (180.0, 0.0),
        4 => (90.0, 0.0),
        5 => (270.0, 0.0),
        _ => (0.0, 0.0),
    };
    CameraEntity {
        position: at,
        previous: at,
        x_rot,
        y_rot,
        x_rot_o: x_rot,
        y_rot_o: y_rot,
        eye_height: 0.0,
        living: None,
        mount: None,
    }
}
/// `Camera.alignWithEntity`'s view of primed TNT: its interpolated position
/// and `Entity`'s view rotation (priming never changes it), with
/// `EntityType.TNT`'s `eyeHeight(0.15F)`.
pub(super) fn tnt_camera_entity(t: &super::tnt::PrimedTnt) -> CameraEntity {
    CameraEntity {
        position: [t.position.x, t.position.y, t.position.z],
        previous: [t.previous.x, t.previous.y, t.previous.z],
        x_rot: t.rotation[1],
        y_rot: t.rotation[0],
        x_rot_o: t.rotation[1],
        y_rot_o: t.rotation[0],
        eye_height: 0.15,
        living: None,
        mount: None,
    }
}

/// A non-living entity's view: its interpolated position and `Entity`'s
/// view rotation (`getViewYRot`/`getViewXRot` are `yRot`/`xRot`), with its
/// type's eye height and no camera distance.
fn plain_camera(
    position: [f64; 3],
    previous: [f64; 3],
    y_rot: f32,
    x_rot: f32,
    y_rot_o: f32,
    x_rot_o: f32,
    eye_height: f32,
) -> CameraEntity {
    CameraEntity {
        position,
        previous,
        x_rot,
        y_rot,
        x_rot_o,
        y_rot_o,
        eye_height,
        living: None,
        mount: None,
    }
}
fn at(p: horizon_core::geometry::Vec3) -> [f64; 3] {
    [p.x, p.y, p.z]
}
/// `EntityType.ITEM`'s `eyeHeight(0.2125F)`.
fn item_camera_entity(i: &ItemEntity) -> CameraEntity {
    plain_camera(
        at(i.position),
        at(i.previous),
        i.rotation[0],
        i.rotation[1],
        i.rotation[0],
        i.rotation[1],
        0.2125,
    )
}
/// `EntityType.EXPERIENCE_ORB`'s `sized(0.5F, 0.5F)`: the default eye height,
/// 0.85 of its height.
fn orb_camera_entity(o: &ExperienceOrb) -> CameraEntity {
    plain_camera(
        at(o.position),
        at(o.previous),
        o.rotation[0],
        o.rotation[1],
        o.rotation[0],
        o.rotation[1],
        0.425,
    )
}
/// `EntityType.FALLING_BLOCK`'s `sized(0.98F, 0.98F)`: the default eye height.
fn falling_camera_entity(f: &super::FallingBlock) -> CameraEntity {
    plain_camera(
        at(f.position),
        at(f.previous),
        f.rotation[0],
        f.rotation[1],
        f.rotation[0],
        f.rotation[1],
        0.98_f32 * 0.85,
    )
}
/// A painting (`Painting`, a `HangingEntity`): its position is its bounding
/// box's centre (`HangingEntity.recalculateBoundingBox`), turned
/// `get2DDataValue() * 90` as a frame's is, with `EntityType.PAINTING`'s
/// `sized(0.5F, 0.5F)` default eye height.
fn painting_camera_entity(p: &Painting) -> CameraEntity {
    let (lo, hi) = p.bounds();
    let at: [f64; 3] = std::array::from_fn(|i| (lo[i] + hi[i]) / 2.0);
    let y_rot = f64::from(p.facing & 3) as f32 * 90.0;
    plain_camera(at, at, y_rot, 0.0, y_rot, 0.0, 0.425)
}
/// `EntityType.CUSHION`'s `sized(1.0F, 0.25F)`: the default eye height.
fn cushion_camera_entity(c: &Cushion) -> CameraEntity {
    plain_camera(
        at(c.position),
        at(c.position),
        c.yaw,
        0.0,
        c.yaw,
        0.0,
        0.2125,
    )
}
/// Every minecart kind is `sized(0.98F, 0.7F)`: the default eye height.
fn cart_camera_entity(c: &super::minecarts::Minecart) -> CameraEntity {
    plain_camera(
        at(c.position),
        at(c.previous),
        c.yaw,
        c.pitch,
        c.previous_yaw,
        c.previous_pitch,
        0.7_f32 * 0.85,
    )
}
/// `EntityType.END_CRYSTAL`'s `sized(2.0F, 2.0F)`: the default eye height. A
/// crystal never moves itself, so it has no previous position of its own.
fn crystal_camera_entity(c: &super::dragon::Crystal) -> CameraEntity {
    plain_camera(
        at(c.position),
        at(c.position),
        c.rotation[0],
        c.rotation[1],
        c.rotation[0],
        c.rotation[1],
        1.7,
    )
}
/// `EntityType.AREA_EFFECT_CLOUD`'s `sized(6.0F, 0.5F)`: the default eye
/// height, and no stored rotation or previous position.
fn breath_camera_entity(b: &super::dragon::Breath) -> CameraEntity {
    plain_camera(b.at, b.at, 0.0, 0.0, 0.0, 0.0, 0.425)
}
fn cloud_camera_entity(c: &super::remote_projectiles::RemoteCloud) -> CameraEntity {
    plain_camera(c.at, c.at, 0.0, 0.0, 0.0, 0.0, 0.425)
}
/// `EntityType.LIGHTNING_BOLT`'s `sized(0.0F, 0.0F)`: eyes at its feet.
fn bolt_camera_entity(b: &super::lightning::Bolt) -> CameraEntity {
    plain_camera(b.at, b.at, 0.0, 0.0, 0.0, 0.0, 0.0)
}
/// `EntityType.EVOKER_FANGS`' `sized(0.5F, 0.8F)`: the default eye height.
fn fang_camera_entity(f: &super::fangs::Fangs) -> CameraEntity {
    plain_camera(f.pos, f.pos, f.yaw, 0.0, f.yaw, 0.0, 0.8_f32 * 0.85)
}
/// `EntityType.OMINOUS_ITEM_SPAWNER`'s `sized(0.25F, 0.25F)`: the default
/// eye height; the renderer turns it, the entity's rotation stays.
fn ominous_camera_entity(o: &super::ominous_item_spawner::OminousItemSpawner) -> CameraEntity {
    plain_camera(o.position, o.position, 0.0, 0.0, 0.0, 0.0, 0.2125)
}
/// `EntityType.FISHING_BOBBER`'s `sized(0.25F, 0.25F)`: the default eye
/// height; a hook's rotation is never stored.
fn hook_camera_entity(
    position: horizon_core::geometry::Vec3,
    previous: horizon_core::geometry::Vec3,
) -> CameraEntity {
    plain_camera(at(position), at(previous), 0.0, 0.0, 0.0, 0.0, 0.2125)
}
/// `EntityType.INTERACTION`'s dynamic dimensions (`scalable(width, height)`):
/// the default eye height of its synced height.
fn interaction_camera_entity(i: &super::interactions::RemoteInteraction) -> CameraEntity {
    plain_camera(
        at(i.position),
        at(i.position),
        0.0,
        0.0,
        0.0,
        0.0,
        i.height.max(0.0) * 0.85,
    )
}
/// `LeashFenceKnotEntity.recalculateBoundingBox` (`OFFSET_Y` 0.375) and
/// `EntityType.LEASH_KNOT`'s `eyeHeight(0.0625F)`.
fn knot_at(block: [i32; 3]) -> [f64; 3] {
    [
        f64::from(block[0]) + 0.5,
        f64::from(block[1]) + 0.375,
        f64::from(block[2]) + 0.5,
    ]
}
fn knot_camera_entity(block: [i32; 3]) -> CameraEntity {
    let at = knot_at(block);
    plain_camera(at, at, 0.0, 0.0, 0.0, 0.0, 0.0625)
}
/// An entity Horizon keeps as its compound: its stored position and
/// rotation, with its type's eye height (displays and markers are
/// `sized(0.0F, 0.0F)`, an interaction is 0.85 of its height).
fn other_camera_entity(o: &super::commands::OtherEntity) -> CameraEntity {
    let eye_height = match o.kind.as_str() {
        "minecraft:interaction" => o
            .interaction
            .as_ref()
            .map_or(0.85, |s| s.height.max(0.0) * 0.85),
        "minecraft:leash_knot" => 0.0625,
        "minecraft:eye_of_ender" => 0.2125,
        "minecraft:area_effect_cloud" | "minecraft:painting" => 0.425,
        _ => 0.0,
    };
    plain_camera(
        at(o.position),
        at(o.position),
        o.yaw,
        o.pitch,
        o.yaw,
        o.pitch,
        eye_height,
    )
}
/// `EntityType.TRIDENT`'s `eyeHeight(0.13F)`.
fn trident_camera_entity(t: &super::trident::ThrownTrident) -> CameraEntity {
    plain_camera(
        at(t.position),
        at(t.previous),
        t.yaw,
        t.pitch,
        t.yaw,
        t.pitch,
        0.13,
    )
}
/// `EntityType.FIREWORK_ROCKET`'s `sized(0.25F, 0.25F)`: the default eye height.
fn rocket_camera_entity(r: &super::fireworks::Rocket) -> CameraEntity {
    plain_camera(
        at(r.position),
        at(r.previous),
        r.rotation[0],
        r.rotation[1],
        r.rotation[0],
        r.rotation[1],
        0.2125,
    )
}
/// A projectile of the kind's own type (`ProjectileKind::eye_height` is its
/// builder's eye height, explicit or the 0.85 default).
fn projectile_camera_entity(p: &horizon_client::projectiles::Projectile) -> CameraEntity {
    plain_camera(
        at(p.position),
        at(p.previous),
        p.yaw,
        p.pitch,
        p.previous_yaw,
        p.previous_pitch,
        p.kind.eye_height() as f32,
    )
}
/// `ThrownSplashPotion`/`ThrownLingeringPotion`/`ThrownExperienceBottle`,
/// all `sized(0.25F, 0.25F)`: the default eye height; no rotation is stored.
fn thrown_potion_camera_entity(t: &super::potions::ThrownPotion) -> CameraEntity {
    plain_camera(at(t.position), at(t.previous), 0.0, 0.0, 0.0, 0.0, 0.2125)
}
/// A mod-declared general entity: its declared height's default eye height
/// (the builder's 0.6 x 1.8 when no declaration resolves).
fn general_camera_entity(r: &super::general::GeneralRow) -> CameraEntity {
    let catalog = super::general::general_type_catalog();
    let eye_height = if r.type_slot < catalog.len() {
        catalog.dimensions(r.type_slot).1 as f32 * 0.85
    } else {
        1.8 * 0.85
    };
    plain_camera(
        at(r.position),
        at(r.previous),
        r.rotation[0],
        r.rotation[1],
        r.rotation[0],
        r.rotation[1],
        eye_height,
    )
}
/// `EntityType.ENDER_DRAGON`'s `sized(16.0F, 8.0F)`: the default eye height.
/// The dragon is a living entity whose `createAttributes` sets
/// `CAMERA_DISTANCE` 16.0 (the scale stays at its 1.0 default); both read
/// from its live map when one is built and clean, else the defaults.
fn dragon_camera_entity(d: &super::dragon::Dragon) -> CameraEntity {
    let attribute = |name: &str, default: f64| {
        d.live
            .built()
            .and_then(|live| live.clean_value_of(name))
            .unwrap_or(default)
    };
    CameraEntity {
        position: at(d.position),
        previous: at(d.previous),
        x_rot: 0.0,
        y_rot: d.yaw,
        x_rot_o: 0.0,
        y_rot_o: d.previous_yaw,
        eye_height: 6.8,
        living: Some(LivingCamera {
            scale: attribute("minecraft:scale", 1.0) as f32,
            camera_distance: attribute("minecraft:camera_distance", 16.0),
            sleeping: None,
            dead: None,
        }),
        mount: None,
    }
}
/// `EnderDragonPart` heights, in sub-entity order (head, neck, body, three
/// tails, two wings; `EnderDragon`'s constructor): the default eye height of
/// each part's `scalable` dimensions. A part's rotation is never set.
const DRAGON_PART_HEIGHTS: [f32; 8] = [1.0, 3.0, 3.0, 2.0, 2.0, 2.0, 2.0, 2.0];
fn dragon_part_camera_entity(d: &super::dragon::Dragon, part: usize) -> CameraEntity {
    plain_camera(
        at(d.parts[part].0),
        at(d.parts[part].1),
        0.0,
        0.0,
        0.0,
        0.0,
        DRAGON_PART_HEIGHTS[part] * 0.85,
    )
}

/// The entity lists a server's camera can name (`Level.getEntity`): every
/// resident list on `Game`, so any tracked kind can hold the camera. The
/// dragon's set is borrowed whole for its parts, whose ids follow its own.
pub(super) struct CameraEntities<'a> {
    pub mobs: &'a [Mob],
    pub stands: &'a [ArmorStand],
    pub boats: &'a [super::boats::Boat],
    pub frames: &'a [ItemFrame],
    pub tnts: &'a [super::tnt::PrimedTnt],
    /// Text, block and item displays (`Display`), by entity id.
    pub displays: &'a std::collections::HashMap<i32, super::text_displays::RemoteTextDisplay>,
    pub dropped: &'a [ItemEntity],
    pub orbs: &'a [ExperienceOrb],
    pub falling: &'a [Box<super::FallingBlock>],
    pub paintings: &'a [Painting],
    pub cushions: &'a [Cushion],
    pub others: &'a [super::commands::OtherEntity],
    pub carts: &'a [super::minecarts::Minecart],
    pub bolts: &'a [super::lightning::Bolt],
    pub crystals: &'a [super::dragon::Crystal],
    pub breaths: &'a [super::dragon::Breath],
    /// Server `minecraft:interaction` boxes, by entity id.
    pub interactions: &'a std::collections::HashMap<i32, super::interactions::RemoteInteraction>,
    /// A server's leash knots by entity id, at their fence block.
    pub remote_knots: &'a std::collections::HashMap<u32, [i32; 3]>,
    /// This level's own leash knots, at their fence blocks.
    pub knots: &'a [super::leads::Knot],
    /// The local player's fishing hook.
    pub hook: Option<&'a super::fishing::Hook>,
    /// Other players' fishing hooks a server tracks to this client.
    pub remote_hooks: &'a [super::fishing::RemoteHook],
    pub tridents: &'a [super::trident::ThrownTrident],
    pub rockets: &'a [super::fireworks::Rocket],
    pub ominous: &'a [super::ominous_item_spawner::OminousItemSpawner],
    pub fangs: &'a [super::fangs::Fangs],
    pub projectiles: &'a [horizon_client::projectiles::Projectile],
    pub thrown_potions: &'a [super::potions::ThrownPotion],
    /// Area effect clouds a server tracks to this client.
    pub clouds: &'a [super::remote_projectiles::RemoteCloud],
    /// Mod-declared general entities.
    pub general: &'a [super::general::GeneralRow],
    /// The level's ender dragons, with their parts' reserved ids.
    pub dragons: &'a super::native_entity_refs::dragon_parts_table::DragonSet,
}

impl CameraEntities<'_> {
    /// `Camera.alignWithEntity`: the view out of the entity, `None` when the
    /// level does not hold it (`ClientboundSetCameraPacket.getEntity`).
    pub(super) fn view(&self, id: u32) -> Option<CameraEntity> {
        if let Some(m) = self.mobs.iter().find(|m| m.id == id) {
            return Some(mob_camera_entity(m));
        }
        if let Some(a) = self.stands.iter().find(|a| a.id == id) {
            return Some(stand_camera_entity(a));
        }
        if let Some(b) = self.boats.iter().find(|b| b.id == id) {
            return Some(boat_camera_entity(b));
        }
        if let Some(f) = self.frames.iter().find(|f| f.id == id) {
            return Some(frame_camera_entity(f));
        }
        if let Some(t) = self.tnts.iter().find(|t| t.id == id) {
            return Some(tnt_camera_entity(t));
        }
        if let Some(d) = self.displays.get(&(id as i32)) {
            return Some(d.camera_view());
        }
        if let Some(c) = self.carts.iter().find(|c| c.id == id) {
            return Some(cart_camera_entity(c));
        }
        if let Some(f) = self.falling.iter().find(|f| f.id == id) {
            return Some(falling_camera_entity(f));
        }
        if let Some(p) = self.paintings.iter().find(|p| p.id == id) {
            return Some(painting_camera_entity(p));
        }
        if let Some(c) = self.cushions.iter().find(|c| c.id == id) {
            return Some(cushion_camera_entity(c));
        }
        if let Some(o) = self.others.iter().find(|o| o.id == id) {
            return Some(other_camera_entity(o));
        }
        if let Some(t) = self.tridents.iter().find(|t| t.id == id) {
            return Some(trident_camera_entity(t));
        }
        if let Some(r) = self.rockets.iter().find(|r| r.id == id) {
            return Some(rocket_camera_entity(r));
        }
        if let Some(p) = self.projectiles.iter().find(|p| p.id == id) {
            return Some(projectile_camera_entity(p));
        }
        if let Some(t) = self.thrown_potions.iter().find(|t| t.id == id) {
            return Some(thrown_potion_camera_entity(t));
        }
        if let Some(c) = self.clouds.iter().find(|c| c.id == id) {
            return Some(cloud_camera_entity(c));
        }
        if let Some(b) = self.breaths.iter().find(|b| b.id == id) {
            return Some(breath_camera_entity(b));
        }
        if let Some(c) = self.crystals.iter().find(|c| c.id == id) {
            return Some(crystal_camera_entity(c));
        }
        if let Some(b) = self.bolts.iter().find(|b| b.id == id) {
            return Some(bolt_camera_entity(b));
        }
        if let Some(f) = self.fangs.iter().find(|f| f.id == id) {
            return Some(fang_camera_entity(f));
        }
        if let Some(o) = self.ominous.iter().find(|o| o.id == id) {
            return Some(ominous_camera_entity(o));
        }
        if let Some(i) = self.dropped.iter().find(|i| i.id == id) {
            return Some(item_camera_entity(i));
        }
        if let Some(o) = self.orbs.iter().find(|o| o.id == id) {
            return Some(orb_camera_entity(o));
        }
        if let Some(i) = self.interactions.get(&(id as i32)) {
            return Some(interaction_camera_entity(i));
        }
        if let Some(block) = self.remote_knots.get(&id) {
            return Some(knot_camera_entity(*block));
        }
        if let Some(k) = self.knots.iter().find(|k| k.id == id) {
            return Some(knot_camera_entity(k.fence));
        }
        if let Some(h) = self.hook.filter(|h| h.id == id) {
            return Some(hook_camera_entity(h.position, h.previous));
        }
        if let Some(h) = self.remote_hooks.iter().find(|h| h.id == id) {
            return Some(hook_camera_entity(h.position, h.previous));
        }
        if let Some(g) = self.general.iter().find(|g| g.id == id) {
            return Some(general_camera_entity(g));
        }
        for dragon in self.dragons.iter() {
            if dragon.id == 0 {
                continue;
            }
            if dragon.id == id {
                return Some(dragon_camera_entity(dragon));
            }
            if let Some(offset) = id.checked_sub(dragon.id)
                && (1..=8).contains(&offset)
            {
                return Some(dragon_part_camera_entity(dragon, offset as usize - 1));
            }
        }
        None
    }
}

/// `GameRenderer.checkEntityPostEffect`: the chain a spectated creeper, spider or
/// enderman puts on the screen, or one a mod registered for its own entity type
/// (`Hooks::register_entity_spectator_shaders`).
pub(super) fn entity_post_effect(kind: &str) -> Option<&'static str> {
    horizon_client_render::spectator_shaders::chain(kind)
}

impl Game<'_> {
    /// `ClientPacketListener.handleSetCamera`.
    pub(in crate::game) fn remote_set_camera(&mut self, camera_id: i32) {
        let id = camera_id as u32;
        let view = self.camera_entities().view(id);
        let in_level = view.is_some();
        let player = self
            .remote
            .as_ref()
            .is_some_and(|r| r.entity_id == camera_id);
        if let Some(r) = self.remote.as_mut() {
            r.camera = camera_after_packet(r.camera, r.entity_id, camera_id, in_level);
        }
        // Seed the retained view with the packet itself, so an entity
        // removed in the same tick (or any later one) keeps its view;
        // naming the player clears it.
        self.spectated_camera_last.set(seeded_camera_last(
            id,
            view,
            in_level,
            player,
            self.spectated_camera_last.get(),
        ));
        // Minecraft.setCameraEntity, for an entity the level holds.
        if in_level || player {
            self.check_entity_post_effect(true);
        }
    }
    /// The level is about to drop `id`: a view on it stays as the entity is now, its post
    /// effect too ([`ServerCamera::Left`]).
    pub(in crate::game) fn keep_leaving_camera(&mut self, id: i32) {
        let Some(r) = self.remote.as_ref() else {
            return;
        };
        if r.camera != Some(ServerCamera::Entity(id)) {
            return;
        }
        // Not `tracked_uuid`: an `AddEntity` for a player has put its profile under the id by now.
        let uuid = r.entities.get(&id).map(|t| t.uuid);
        let post_effect = self.camera_post_effect();
        let left = self.spectated_camera_snapshot().map(|view| {
            ServerCamera::Left(LeftCamera {
                id,
                uuid,
                view,
                post_effect,
            })
        });
        if let Some(r) = self.remote.as_mut() {
            r.camera = left;
        }
    }
    /// The chain of the entity a server put the view on.
    fn camera_post_effect(&self) -> Option<&'static str> {
        match self.remote.as_ref()?.camera? {
            ServerCamera::Entity(_) => entity_post_effect(&self.camera_mob()?.kind.id),
            ServerCamera::Left(left) => left.post_effect,
        }
    }
    /// `GameRenderer.checkEntityPostEffect` for the camera entity, or for none
    /// (`first_person` false: the third-person view clears it).
    pub(super) fn check_entity_post_effect(&mut self, first_person: bool) {
        self.spectated_post_effect = self.camera_post_effect().filter(|_| first_person);
        // setSpectatedEntityPostEffect turns the effect on, clearSpectatedEntityPostEffect off.
        self.spectated_effect_active = self.spectated_post_effect.is_some();
    }
    /// `GameRenderer.toggleSpectatorPostEffect`, for `key.toggleSpectatorShaderEffects`.
    pub(in crate::game) fn toggle_spectator_post_effect(&mut self) {
        self.spectated_effect_active = !self.spectated_effect_active;
    }
    /// The spectated entity's chain while it is on (`GameRenderer.update`'s
    /// `requestedPostEffects`).
    pub(in crate::game) fn active_spectated_post_effect(&self) -> Option<&'static str> {
        self.spectated_post_effect
            .filter(|_| self.spectated_effect_active)
    }
    /// The entity of the level a server attached the view to, when it is not the player.
    pub(in crate::game) fn remote_camera_id(&self) -> Option<u32> {
        match self.remote.as_ref()?.camera? {
            ServerCamera::Entity(id) => Some(id as u32),
            ServerCamera::Left(_) => None,
        }
    }
    /// The UUID of the entity a server attached the view to, whether or not the level still
    /// holds it.
    pub(in crate::game) fn remote_camera_uuid(&self) -> Option<u128> {
        let remote = self.remote.as_ref()?;
        match remote.camera? {
            ServerCamera::Entity(id) => remote.tracked_uuid(id as u32),
            ServerCamera::Left(left) => left.uuid,
        }
    }
    /// `LocalPlayer.isControlledCamera`: the view is the player's own.
    pub(super) fn controls_camera(&self) -> bool {
        self.remote.as_ref().is_none_or(|r| r.camera.is_none())
    }
    /// `camera.entity() instanceof LocalPlayer` for the frame's camera: the
    /// local player when no spectated snapshot is selected (`camera_view`'s
    /// selection, retained view included).
    pub(super) fn camera_is_local_player(&self) -> bool {
        self.spectated_camera_snapshot().is_none()
    }
    /// The mob the view follows, while the level still holds it.
    pub(super) fn camera_mob(&self) -> Option<&Mob> {
        let id = self.remote_camera_id()?;
        self.mobs.iter().find(|m| m.id == id)
    }
    /// The view of the entity a server attached the camera to. Vanilla's
    /// `Minecraft.cameraEntity` is the entity object itself, which keeps
    /// its last state after the level drops it, so a removed subject's
    /// resolved view is retained until another is resolved.
    pub(super) fn spectated_camera_snapshot(&self) -> Option<CameraEntity> {
        let id = match self.remote.as_ref()?.camera? {
            ServerCamera::Entity(id) => id as u32,
            ServerCamera::Left(left) => return Some(left.view),
        };
        let view = self.camera_entities().view(id);
        if let Some(v) = view {
            self.spectated_camera_last.set(Some((id, v)));
        }
        retained_spectated_camera(id, view, self.spectated_camera_last.get())
    }
    /// The level's entities a server camera may name.
    pub(in crate::game) fn camera_entities(&self) -> CameraEntities<'_> {
        CameraEntities {
            mobs: &self.mobs,
            stands: &self.armor_stands,
            boats: &self.boats,
            frames: &self.item_frames,
            tnts: &self.tnts,
            displays: &self.text_displays,
            dropped: &self.dropped,
            orbs: &self.orbs,
            falling: &self.falling,
            paintings: &self.paintings,
            cushions: &self.cushions,
            others: &self.others,
            carts: &self.carts,
            bolts: &self.bolts,
            crystals: &self.crystals,
            breaths: &self.breath_clouds,
            interactions: &self.interactions,
            remote_knots: &self.remote_knots,
            knots: &self.resident_entities.knots,
            hook: self.hook.as_ref(),
            remote_hooks: &self.remote_hooks,
            tridents: &self.tridents,
            rockets: &self.rockets,
            ominous: &self.ominous_spawners,
            fangs: &self.fangs.list,
            projectiles: &self.creatures.projectiles,
            thrown_potions: &self.potions.thrown,
            clouds: &self.potions.clouds,
            general: &self.resident_entities.general.rows,
            dragons: &self.dragon,
        }
    }
    /// The entity under a spectator's crosshair (`Minecraft.hitResult` as an
    /// `EntityHitResult`): the nearest mob or object before any block.
    pub(super) fn spectator_click_target(&self) -> Option<i32> {
        let mob = self.mob_hit().map(|(i, d, _)| (self.mobs[i].id as i32, d));
        let object = self.remote_object_hit(false).map(|h| (h.id, h.distance));
        [mob, object]
            .into_iter()
            .flatten()
            .filter(|(_, d)| self.before_block(*d))
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .map(|(id, _)| id)
    }
    /// `LevelRenderer`: a camera entity is hidden while the view stays attached to it.
    pub(super) fn hides_as_camera(&self, id: u32) -> bool {
        hides_camera_entity(self.view.detached, self.remote_camera_id(), id)
    }
}

fn hides_camera_entity(view_detached: bool, remote_camera_id: Option<u32>, id: u32) -> bool {
    !view_detached && remote_camera_id == Some(id)
}

/// Retention seeding for `ClientPacketListener.handleSetCamera`: a packet
/// naming a held entity seeds its view at once (the same tick can drop the
/// entity), naming the player clears any retained view, and naming an
/// entity the level does not hold changes nothing.
fn seeded_camera_last(
    id: u32,
    view: Option<CameraEntity>,
    in_level: bool,
    player: bool,
    current: Option<(u32, CameraEntity)>,
) -> Option<(u32, CameraEntity)> {
    if player {
        None
    } else if in_level {
        view.map(|v| (id, v))
    } else {
        current
    }
}

/// `Minecraft.cameraEntity` retention: the resolved view while the level
/// holds the id, else the last view resolved for that same id.
fn retained_spectated_camera(
    id: u32,
    view: Option<CameraEntity>,
    retained: Option<(u32, CameraEntity)>,
) -> Option<CameraEntity> {
    view.or_else(|| retained.filter(|(kept, _)| *kept == id).map(|(_, v)| v))
}

#[cfg(test)]
mod tests {
    use super::{
        ServerCamera, camera_after_packet, entity_post_effect, hides_camera_entity, plain_camera,
        retained_spectated_camera, seeded_camera_last, stand_camera_entity,
    };
    use horizon_client::entities::ArmorStand;
    use horizon_core::geometry::Vec3;

    /// A server's camera on an armor stand looks out of the stand's eyes
    /// (EntityType.ARMOR_STAND `eyeHeight(1.7775F)`, `BABY_DIMENSIONS`
    /// 0.9875F for a small one, nothing for a marker), along its yaw.
    #[test]
    fn an_armor_stand_holds_the_camera_at_its_eyes() {
        let mut stand = ArmorStand::new(7, Vec3::new(10.5, 64.0, -3.5), 90.0);
        stand.yaw = 135.0;
        stand.pitch = -20.0;
        let view = stand_camera_entity(&stand);
        assert_eq!(view.position, [10.5, 64.0, -3.5]);
        assert_eq!(view.eye_height, 1.7775f32);
        assert_eq!((view.y_rot_o, view.y_rot), (90.0, 135.0));
        assert_eq!(view.x_rot, -20.0);
        stand.small = true;
        assert_eq!(stand_camera_entity(&stand).eye_height, 0.9875f32);
        stand.marker = true;
        assert_eq!(stand_camera_entity(&stand).eye_height, 0.0);
    }

    /// Only a creeper, spider or enderman has a spectator chain.
    #[test]
    fn spectated_entities_pick_their_chain() {
        assert_eq!(
            entity_post_effect("minecraft:creeper"),
            Some("minecraft:creeper")
        );
        assert_eq!(
            entity_post_effect("minecraft:spider"),
            Some("minecraft:spider")
        );
        assert_eq!(
            entity_post_effect("minecraft:enderman"),
            Some("minecraft:invert")
        );
        assert_eq!(
            entity_post_effect("minecraft:cave_spider"),
            Some("minecraft:spider")
        );
        assert_eq!(entity_post_effect("minecraft:cow"), None);
    }

    /// The camera goes to a known entity, back to the player on its own id,
    /// and stays where it is for an entity the level does not hold.
    #[test]
    fn set_camera_follows_vanilla() {
        let nine = Some(ServerCamera::Entity(9));
        assert_eq!(camera_after_packet(None, 5, 9, true), nine);
        assert_eq!(camera_after_packet(nine, 5, 5, false), None);
        assert_eq!(camera_after_packet(nine, 5, 12, false), nine);
        assert_eq!(camera_after_packet(None, 5, 12, false), None);
    }

    #[test]
    fn a_detached_camera_keeps_its_entity_visible() {
        assert!(hides_camera_entity(false, Some(31), 31));
        assert!(!hides_camera_entity(true, Some(31), 31));
        assert!(!hides_camera_entity(false, Some(31), 32));
    }

    /// Vanilla keeps `Minecraft.cameraEntity` after the level drops it: the
    /// last resolved view serves while the id is gone, a fresh resolve
    /// wins, and another id's retention never leaks across.
    #[test]
    fn a_removed_subject_keeps_its_last_resolved_view() {
        let view = plain_camera([1.0, 2.0, 3.0], [1.0, 2.0, 3.0], 90.0, 0.0, 90.0, 0.0, 1.62);
        let retained = Some((31, view));
        assert_eq!(retained_spectated_camera(31, None, retained), Some(view));
        assert_eq!(retained_spectated_camera(32, None, retained), None);
        let fresh = plain_camera([4.0, 5.0, 6.0], [4.0, 5.0, 6.0], 0.0, 0.0, 0.0, 0.0, 1.62);
        assert_eq!(
            retained_spectated_camera(31, Some(fresh), retained),
            Some(fresh)
        );
    }

    /// `handleSetCamera` seeds the retained view with the packet itself, so
    /// an entity removed in the same tick keeps it; naming an entity the
    /// level does not hold changes nothing, and returning the camera to
    /// the player clears the retention so no stale view can leak.
    #[test]
    fn set_camera_seeds_its_view_and_naming_the_player_clears_it() {
        let view = plain_camera([1.0, 2.0, 3.0], [1.0, 2.0, 3.0], 90.0, 0.0, 90.0, 0.0, 1.62);
        let seeded = seeded_camera_last(31, Some(view), true, false, None);
        assert_eq!(seeded, Some((31, view)));
        assert_eq!(retained_spectated_camera(31, None, seeded), Some(view));

        assert_eq!(seeded_camera_last(99, None, false, false, seeded), seeded);

        let cleared = seeded_camera_last(5, None, false, true, seeded);
        assert_eq!(cleared, None);
        assert_eq!(retained_spectated_camera(31, None, cleared), None);
    }
}

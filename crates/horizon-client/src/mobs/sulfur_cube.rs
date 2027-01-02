//! Sulfur cubes (`SulfurCube` on `AbstractCubeMob`): hopping like a slime
//! but harmless, size 1 babies growing into size 2 adults, swallowing a
//! block (by hand, from the ground or a dispenser) that stops it in place
//! and gives it the block's archetype (`SulfurCubeArchetype`: buoyancy,
//! knockback, sounds, contact damage, a TNT fuse), shearing the block out,
//! buckets, and the outer/inner models and their render scale.
use super::{
    Damage, DamageKind, Mob, MobEvent, MobWorld,
    control::MoveKind,
    goals::{Cx, Goal, JUMP, LOOK, MOVE, goal_clone},
};
use crate::health::DamageLevel;
use horizon_core::{geometry::Vec3, random::RandomSource};
use horizon_world::attributes::{Modifier, Operation, Packed};
use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::sync::OnceLock;
mod registry;
pub use registry::Archetypes;

// Sulfur cube state (on top of `cube`'s `size`, `counter` jump delay,
// `flag` aggressive, `flag2` was on ground, `vector[0]` direction):
// `head` the swallowed block, `counter2` the fuse plus one (0 unprimed),
// `ints[3]` the pickup timer, `scratch[2]` the push sound cooldown,
// `scratch[3]` from a bucket, `point` the item it is after.
pub const PICKUP_TIMER: i32 = 100;

/// One `SulfurCubeArchetype` (the parts Horizon's physics can use).
#[derive(Clone, Copy, Debug)]
pub struct Archetype {
    pub name: &'static str,
    pub buoyant: bool,
    /// `explosion`: fuse ticks, power, causes fire.
    pub explosion: Option<(i32, f32, bool)>,
    /// `contact_damage` amount (`sulfur_cube_hot`).
    pub contact_damage: Option<f32>,
    /// The knockback resistance modifier (the attribute range is -2..1; negative values add knockback).
    pub knockback_resistance: f64,
    /// The explosion knockback resistance modifier (its own entry in the
    /// archetype's `attribute_modifiers`).
    pub explosion_knockback_resistance: f32,
    /// `Attributes.BOUNCINESS` (the modifier added to a base of 0).
    pub bounciness: f32,
    /// `Attributes.FRICTION_MODIFIER` and `AIR_DRAG_MODIFIER` (base 1 times
    /// the archetype's factor).
    pub friction_modifier: f32,
    pub air_drag_modifier: f32,
    pub horizontal_power: f32,
    pub vertical_power: f32,
    pub hit_sound: &'static str,
    pub push_sound: &'static str,
    pub push_cooldown: f32,
    pub push_threshold: f32,
}
macro_rules! arch {
    ($n:literal, $b:expr, $e:expr, $c:expr, $k:expr, $ek:expr, $phys:expr, $h:expr, $v:expr, $cd:expr, $t:expr) => {
        Archetype {
            name: $n,
            buoyant: $b,
            explosion: $e,
            contact_damage: $c,
            knockback_resistance: $k,
            explosion_knockback_resistance: $ek,
            bounciness: $phys.0,
            friction_modifier: $phys.1,
            air_drag_modifier: $phys.2,
            horizontal_power: $h,
            vertical_power: $v,
            hit_sound: concat!("entity.sulfur_cube.", $n, ".hit"),
            push_sound: concat!("entity.sulfur_cube.", $n, ".push"),
            push_cooldown: $cd,
            push_threshold: $t,
        }
    };
}
const FAST_SLIDING: Archetype = arch!(
    "fast_sliding",
    false,
    None,
    None,
    0.5,
    0.5,
    (0.1, 0.05, 0.01),
    0.6625,
    0.09,
    1.0,
    0.05
);
/// `data/minecraft/sulfur_cube_archetype/*.json`.
pub const ARCHETYPES: [Archetype; 13] = [
    arch!(
        "bouncy",
        true,
        None,
        None,
        -2.0,
        -2.0,
        (0.9, 0.3, 0.01),
        0.4125,
        0.105,
        0.7,
        0.3
    ),
    // Its physics and sounds are `fast_sliding`'s; its location effects come with the data.
    Archetype {
        name: "cold",
        ..FAST_SLIDING
    },
    arch!(
        "explosive",
        true,
        Some((120, 3.0, false)),
        None,
        -1.0,
        -1.0,
        (0.5, 0.3, 0.3),
        0.4125,
        0.09,
        0.7,
        0.1
    ),
    arch!(
        "fast_flat",
        false,
        None,
        None,
        -1.0,
        -1.0,
        (0.5, 0.2, 0.01),
        0.9125,
        0.09,
        0.9,
        0.03
    ),
    FAST_SLIDING,
    arch!(
        "high_resistance",
        false,
        None,
        None,
        0.7,
        0.7,
        (0.2, 1.0, 0.01),
        0.4125,
        0.09,
        0.7,
        0.03
    ),
    arch!(
        "hot",
        true,
        None,
        Some(1.0),
        -1.0,
        -1.0,
        (0.5, 0.3, 0.1),
        0.4125,
        0.09,
        0.7,
        0.2
    ),
    arch!(
        "light",
        true,
        None,
        None,
        -1.0,
        -1.0,
        (1.0, 0.3, 1.8),
        0.4125,
        0.18,
        0.7,
        0.2
    ),
    arch!(
        "regular",
        true,
        None,
        None,
        -1.0,
        -1.0,
        (0.5, 0.3, 0.1),
        0.4125,
        0.09,
        0.5,
        0.2
    ),
    arch!(
        "slow_bouncy",
        false,
        None,
        None,
        0.4,
        0.4,
        (0.6, 0.3, 0.05),
        0.4125,
        0.24,
        0.5,
        0.05
    ),
    arch!(
        "slow_flat",
        false,
        None,
        None,
        0.5,
        0.5,
        (0.4, 0.4, 0.1),
        0.4125,
        0.105,
        0.9,
        0.03
    ),
    arch!(
        "slow_sliding",
        false,
        None,
        None,
        0.8,
        0.8,
        (0.1, 0.05, 0.01),
        0.4125,
        0.09,
        1.0,
        0.02
    ),
    arch!(
        "sticky",
        false,
        None,
        None,
        -2.0,
        -2.0,
        (0.0, 2.0, 0.01),
        0.4125,
        0.09,
        0.5,
        0.05
    ),
];
/// `SulfurCubeArchetype.DEFAULT_*`: no block swallowed.
const DEFAULT_PUSH: (&str, f32, f32) = ("entity.sulfur_cube.regular.push", 0.5, 0.2);
static ITEMS: OnceLock<Vec<HashSet<String>>> = OnceLock::new();
/// The items of each archetype's `#sulfur_cube_archetype/<name>` tag. Tags that name no
/// archetype item leave the table unset, which reads the same: the first call that sets it
/// wins, and a test's small resource root would empty it for every later test.
pub fn load_archetype_items(tags: &HashMap<String, HashSet<String>>) {
    let items: Vec<HashSet<String>> = ARCHETYPES
        .iter()
        .map(|a| {
            tags.get(&format!("minecraft:sulfur_cube_archetype/{}", a.name))
                .cloned()
                .unwrap_or_default()
        })
        .collect();
    if items.iter().any(|set| !set.is_empty()) {
        let _ = ITEMS.set(items);
    }
}
// These unit fixtures share a process-wide item lookup. Whichever initializes
// it first must include both the explosive and hot bodies exercised below.
#[cfg(test)]
fn test_archetype_items() {
    load_archetype_items(&HashMap::from([
        (
            "minecraft:sulfur_cube_archetype/explosive".into(),
            HashSet::from(["minecraft:tnt".into()]),
        ),
        (
            "minecraft:sulfur_cube_archetype/hot".into(),
            HashSet::from(["minecraft:magma_block".into()]),
        ),
    ]));
}
/// `matchingArchetypes`: the last one wins (as `collectEquipmentChanges`
/// leaves it), buoyancy if any.
pub fn archetype_of(item: &str) -> Option<Archetype> {
    if let Some(table) = registry::current() {
        return table.body(item);
    }
    let items = ITEMS.get()?;
    ARCHETYPES
        .iter()
        .zip(items)
        .rev()
        .find(|(_, set)| set.contains(item))
        .map(|(a, _)| *a)
}
/// `matchingArchetypes`: every archetype whose tag holds the item, in
/// registry order.
fn matching(item: &str) -> impl Iterator<Item = &'static Archetype> + '_ {
    ITEMS
        .get()
        .into_iter()
        .flat_map(move |items| {
            ARCHETYPES
                .iter()
                .zip(items)
                .filter(move |(_, set)| set.contains(item))
        })
        .map(|(a, _)| a)
}
/// `SulfurCubeArchetype.attributeModifiers`: attribute, modifier id, amount
/// (the table's floats as the JSON's doubles) and operation.
pub fn attribute_modifiers(a: &Archetype) -> [(&'static str, String, f64, Operation); 5] {
    let id = |op: &str, attr: &str| format!("minecraft:{}_{op}_{attr}", a.name);
    [
        (
            "minecraft:knockback_resistance",
            id("add", "knockback_resistance"),
            // The data's float, widened (the physics table keeps a decimal double).
            f64::from(a.knockback_resistance as f32),
            Operation::AddValue,
        ),
        (
            "minecraft:explosion_knockback_resistance",
            id("add", "explosion_knockback_resistance"),
            f64::from(a.explosion_knockback_resistance),
            Operation::AddValue,
        ),
        (
            "minecraft:bounciness",
            id("add", "bounciness"),
            f64::from(a.bounciness),
            Operation::AddValue,
        ),
        (
            "minecraft:friction_modifier",
            id("mul", "friction_modifier"),
            f64::from(a.friction_modifier) - 1.0,
            Operation::AddMultipliedTotal,
        ),
        (
            "minecraft:air_drag_modifier",
            id("mul", "air_drag_modifier"),
            f64::from(a.air_drag_modifier) - 1.0,
            Operation::AddMultipliedTotal,
        ),
    ]
}
/// The attributes `attribute_modifiers` touch, routed to the cube's own map.
pub const ARCHETYPE_ATTRIBUTES: [&str; 5] = [
    "minecraft:knockback_resistance",
    "minecraft:explosion_knockback_resistance",
    "minecraft:bounciness",
    "minecraft:friction_modifier",
    "minecraft:air_drag_modifier",
];
/// `SulfurCube.collectEquipmentChanges` (from `LivingEntity.tick`'s
/// `detectEquipmentUpdates`), its attribute part: when the body changed,
/// removes the previous body's archetype modifiers and adds the new body's
/// as transient ones (`addOrUpdateTransientModifier`).
pub fn adopt_body(m: &mut Mob) {
    if m.species() != super::Species::SulfurCube
        || m.extra.adopted_body.as_deref() == m.extra.body_id()
    {
        return;
    }
    let new = m.extra.body_id().map(std::sync::Arc::<str>::from);
    let Some(map) = m.extra.armor_attributes.as_deref_mut() else {
        return;
    };
    let old = std::mem::replace(&mut m.extra.adopted_body, new.clone());
    if let Some(table) = registry::current() {
        for (attr, modifier) in old
            .as_deref()
            .into_iter()
            .flat_map(|id| table.modifiers(id))
        {
            if let Some(key) = map.catalog().id(attr) {
                let _ = map.edit(key, |inst, observer| inst.remove(modifier.id(), observer));
            }
        }
        for (attr, modifier) in new
            .as_deref()
            .into_iter()
            .flat_map(|id| table.modifiers(id))
        {
            if let Some(key) = map.catalog().id(attr) {
                let _ = map.edit(key, |inst, observer| {
                    inst.add_or_update_transient(modifier.clone(), observer)
                });
            }
        }
        return;
    }
    for a in old.as_deref().into_iter().flat_map(matching) {
        for (attribute, id, _, _) in attribute_modifiers(a) {
            if let Some(key) = map.catalog().id(attribute) {
                let _ = map.edit(key, |inst, observer| inst.remove(&id, observer));
            }
        }
    }
    for a in new.as_deref().into_iter().flat_map(matching) {
        for (attribute, id, amount, op) in attribute_modifiers(a) {
            let (Some(key), Ok(modifier)) =
                (map.catalog().id(attribute), Modifier::new(&id, amount, op))
            else {
                continue;
            };
            let _ = map.edit(key, |inst, observer| {
                inst.add_or_update_transient(modifier, observer)
            });
        }
    }
}
/// Whether the body item's archetypes have `location_based_effects`.
pub fn has_location_effects(m: &Mob) -> bool {
    m.species() == super::Species::SulfurCube
        && m.extra.body_id().is_some_and(|item| {
            registry::current().is_some_and(|t| t.location_effects(item, None).next().is_some())
        })
}
/// The `location_based_effects` of `item`'s archetypes that `previous` is not in.
pub fn location_effects(item: &str, previous: Option<&str>) -> Vec<serde_json::Value> {
    registry::current().map_or_else(Vec::new, |t| {
        t.location_effects(item, previous).cloned().collect()
    })
}
/// `isSwallowableItem`: the `sulfur_cube_swallowable` tag.
pub fn swallowable(m: &Mob, item: &str) -> bool {
    if let Some(table) = registry::current() {
        return table.swallowable(item);
    }
    m.kind.tempt.iter().any(|t| t == item)
}
pub fn has_body(m: &Mob) -> bool {
    m.extra.body_id().is_some()
}

/// Added controls (H192): the attribute part of `collectEquipmentChanges` on
/// the cube's own map, with the amounts and ids of the pinned 26.3
/// `sulfur_cube_archetype/{explosive,hot}.json`.
#[cfg(test)]
pub(crate) mod adopt_body_tests;
#[cfg(test)]
mod knockback_sync_tests;
pub fn archetype(m: &Mob) -> Option<Archetype> {
    m.extra.body_id().and_then(archetype_of)
}
/// The explosion data `SulfurCube.explosionData` caches: the adopted body's,
/// as `collectEquipmentChanges` last took it.
pub fn adopted_explosion(m: &Mob) -> Option<(i32, f32, bool)> {
    m.extra
        .adopted_body
        .as_deref()
        .and_then(archetype_of)
        .and_then(|a| a.explosion)
}
/// The archetype whose bounciness, friction and air drag attributes a
/// sulfur cube's physics use (no other mob has those modifiers).
pub fn physics(m: &Mob) -> Option<Archetype> {
    if m.species() == super::Species::SulfurCube {
        archetype(m)
    } else {
        None
    }
}
pub fn fuse(m: &Mob) -> i32 {
    m.extra.counter2 - 1
}
pub fn primed(m: &Mob) -> bool {
    fuse(m) >= 0
}
/// `SulfurCube.tick`: tickFuse removes the cube before super.tick can handle
/// its portal. This happens even when the TNT explosion gamerule is off.
pub fn removes_before_portal_tick(m: &Mob) -> bool {
    if m.species() != super::Species::SulfurCube {
        return false;
    }
    let fuse = fuse(m);
    let next_fuse = if fuse > 0 { fuse - 1 } else { fuse };
    next_fuse == 0 && archetype(m).is_some_and(|a| a.explosion.is_some())
}
#[cfg(test)]
mod body_sound_tests;
#[cfg(test)]
mod burning_arrow_tests;
/// Client copy of `tickFuse`: count the fuse down for the renderer. The
/// server alone explodes (`tick_fuse`); a guest never fires `Explode` here.
pub fn client_tick(m: &mut Mob) {
    if m.extra.counter2 > 1 {
        m.extra.counter2 -= 1;
    }
}
fn can_explode(m: &Mob) -> bool {
    archetype(m).is_some_and(|a| a.explosion.is_some()) && m.alive() && !primed(m)
}

#[cfg(test)]
mod immune_tests;
pub fn register(m: &mut Mob) {
    use super::cube;
    m.ai.goals.add(1, cube::CubeFloat);
    m.ai.goals.add(2, SulfurTempt { player: None });
    m.ai.goals.add(3, SearchForItems);
    m.ai.goals.add(4, cube::CubeRandomDirection::default());
    m.ai.goals.add(5, cube::CubeKeepJumping);
    m.ai.mov.kind = MoveKind::Custom;
    m.ai.nav.can_float = true;
    m.extra.vector[0] = f64::from(180.0 * m.yaw / std::f32::consts::PI);
    // Created at size 1 (finalizeSpawn sizes it); not made a baby here.
    set_size(m, 1, false);
    m.health = m.attrs.max_health;
}
/// `setSize`: the max health (`setCubeMobHealth`, 4 per size) and movement
/// speed (0.2 + 0.1 * size, in floats) bases, which the save then holds;
/// size 1 makes an adult a baby.
pub fn set_size(m: &mut Mob, size: i32, update_health: bool) {
    use super::finalize::{Attr, set_base};
    let size = size.clamp(1, 127);
    m.extra.size = size;
    set_base(m, Attr::MaxHealth, f64::from(4 * size));
    set_base(
        m,
        Attr::MovementSpeed,
        f64::from(0.2f32 + 0.1f32 * size as f32),
    );
    if update_health {
        m.health = m.attrs.max_health;
        if size == 1 && !m.is_baby() {
            m.extra.age = -24000;
        }
    }
}
/// `setSpawnSize`: babies are size 1, adults size 2.
pub fn finalize(m: &mut Mob) {
    let size = if m.is_baby() { 1 } else { 2 };
    set_size(m, size, true);
}
/// `getSplitCount`: two babies, none from a primed cube.
pub fn split_count(m: &Mob) -> i32 {
    if primed(m) { 0 } else { 2 }
}
pub fn tiny(m: &Mob) -> bool {
    m.extra.size <= 1
}
pub fn jump_sound(m: &Mob) -> &'static str {
    if tiny(m) {
        "entity.small_sulfur_cube.jump"
    } else {
        "entity.sulfur_cube.jump"
    }
}
pub fn squish_sound(m: &Mob) -> &'static str {
    if tiny(m) {
        "entity.small_sulfur_cube.squish"
    } else if has_body(m) {
        "entity.sulfur_cube.bounce"
    } else {
        "entity.sulfur_cube.squish"
    }
}
/// The hurt and death sounds by size.
pub fn sounds(m: &Mob) -> [&'static str; 3] {
    if tiny(m) {
        [
            "",
            "entity.small_sulfur_cube.hurt",
            "entity.small_sulfur_cube.death",
        ]
    } else {
        ["", "entity.sulfur_cube.hurt", "entity.sulfur_cube.death"]
    }
}
thread_local! {
    /// The `tnt_explodes` game rule of the level this thread ticks, which
    /// `primeTime` and `tickFuse` read (shared by the game each tick and on
    /// a rule change).
    static TNT_EXPLODES: Cell<bool> = const { Cell::new(true) };
}
/// The `tnt_explodes` rule this thread's sulfur cubes read.
pub fn tnt_explodes() -> bool {
    TNT_EXPLODES.get()
}
/// Share the `tnt_explodes` rule with this thread's sulfur cubes.
pub fn set_tnt_explodes(on: bool) {
    TNT_EXPLODES.set(on);
}
/// `primeTime`: light the fuse (short when an explosion did it), only
/// while `tnt_explodes` is on.
pub fn prime(m: &mut Mob, imminent: bool) -> bool {
    let Some((fuse, _, _)) = archetype(m).and_then(|a| a.explosion) else {
        return false;
    };
    prime_with_fuse(m, imminent, fuse)
}
/// `primeTime` with the fuse of the cached `explosionData` (the body
/// `collectEquipmentChanges` last adopted), which is not the live body's
/// when the body changed since.
pub fn prime_with_fuse(m: &mut Mob, imminent: bool, fuse: i32) -> bool {
    if !m.alive() || !TNT_EXPLODES.get() || primed(m) {
        return false;
    }
    let t = if imminent {
        m.random.next_int_bound((fuse / 4).max(1)).unwrap_or(0) + fuse / 8
    } else {
        fuse
    };
    m.invulnerable_flag = true;
    m.extra.counter2 = t + 1;
    // `primeTime`: `makeSound(TNT_PRIMED)` and `gameEvent(PRIME_FUSE)` at
    // once, as the fuse lights — not deferred to `ai_step`. `makeSound`
    // draws the voice pitch even for a silent cube, whose `playSound` then
    // plays nothing; the game event goes out either way.
    let pitch = m.voice_pitch();
    if !m.silent {
        m.outbox
            .push(m.played_sound("entity.tnt.primed", super::ai::sound_volume(m), pitch));
    }
    m.outbox.push(MobEvent::GameEvent {
        event: "minecraft:prime_fuse",
        at: [m.position.x, m.position.y, m.position.z],
        source: m.id,
        state: horizon_world::registry::BlockStateId(0),
    });
    true
}
/// `#sulfur_cube_with_block_immune_to`: the damage a cube with a block shrugs off and is only
/// knocked by.
pub fn immune_to(source: &Damage) -> bool {
    source.sulfur_cube_with_block_immune_to()
}
/// `hurtServer`: fire, a burning `AbstractArrow` direct hit (an arrow or a
/// thrown trident on fire, flagged on the source without making its damage
/// type fire) or `#is_explosion` (a firework rocket's burst too) light an
/// explosive cube, before any knockback below; with a block it shrugs off
/// blows, falls and explosions and is only knocked about.
pub fn accepts_damage(
    m: &mut Mob,
    level: &mut DamageLevel<'_>,
    source: &Damage,
    amount: f32,
) -> bool {
    if !has_body(m) {
        return true;
    }
    if can_explode(m) && !primed(m) {
        if source.is_fire() || source.direct_on_fire {
            prime(m, false);
        } else if matches!(source.kind, DamageKind::Explosion | DamageKind::Fireworks) {
            prime(m, true);
        }
    }
    if immune_to(source) {
        // `dealDefaultKnockback`, unless the damage type is tagged no_knockback.
        if !source.no_knockback() {
            deal_default_knockback(m, level, source, amount);
        }
        return false;
    }
    true
}
/// `Vec2.rotate`: `Mth.sin`/`Mth.cos` of the angle, in floats.
fn rotate(x: f32, y: f32, angle: f64) -> (f32, f32) {
    let (cosine, sine) = (
        horizon_core::geometry::trig::cos(angle),
        horizon_core::geometry::trig::sin(angle),
    );
    (x * cosine - y * sine, y * cosine + x * sine)
}
fn normalize(v: [f64; 3]) -> [f64; 3] {
    let length = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
    if length < f64::from(1.0e-5_f32) {
        [0.0; 3]
    } else {
        [v[0] / length, v[1] / length, v[2] / length]
    }
}
/// `SulfurCube.applyHorizontalHitAngleScale`: the knock's direction turned by how far the
/// attacker's aim is from the cube, in the horizontal plane, times the scale.
fn horizontal_hit_angle_scale(
    scale: f32,
    angle: (f32, f32),
    eye: [f64; 3],
    aim: [f64; 3],
    center: [f64; 3],
) -> (f32, f32) {
    let to_target = normalize([center[0] - eye[0], center[1] - eye[1], center[2] - eye[2]]);
    let diff = horizon_core::jmath::atan2(
        aim[0] * to_target[2] - aim[2] * to_target[0],
        aim[0] * to_target[0] + aim[2] * to_target[2],
    ) as f32;
    rotate(angle.0, angle.1, f64::from(diff * scale))
}
/// `SulfurCube.applyVerticalHitAnglePowerTransfer`: power moved between the horizontal and the
/// vertical launch by where the attacker aims between the cube's top and bottom.
fn vertical_hit_angle_power_transfer(
    scale: f32,
    powers: (f32, f32),
    eye: [f64; 3],
    aim: [f64; 3],
    center: [f64; 3],
    height: f32,
) -> (f32, f32) {
    let half = f64::from(0.5 * height);
    let top = normalize([
        center[0] - eye[0],
        center[1] + half - eye[1],
        center[2] - eye[2],
    ]);
    let bottom = normalize([
        center[0] - eye[0],
        center[1] - half - eye[1],
        center[2] - eye[2],
    ]);
    // Mth.clampedMap(aim.y, top.y, bottom.y, -1, 1): clampedLerp(inverseLerp(..), -1, 1).
    let t = (aim[1] - top[1]) / (bottom[1] - top[1]);
    let factor = if t < 0.0 {
        -1.0
    } else if t > 1.0 {
        1.0
    } else {
        -1.0 + t * 2.0
    } as f32;
    let mut ratio = (factor * scale).abs();
    if factor < 0.0 {
        ratio = -ratio;
    }
    (powers.0 * (1.0 - ratio), powers.1 * (1.0 + ratio))
}
/// The `knockback_resistance` attribute's value: vanilla clamps it to -2..1, and a negative one
/// (an explosive or bouncy block) adds knockback.
fn resistance(attribute: f64) -> f32 {
    attribute.clamp(-2.0, 1.0) as f32
}
/// `playerPush`'s scale: `Math.max(0, 1 - knockback_resistance)`, in double like vanilla.
fn push_factor(attribute: f64) -> f64 {
    (1.0 - attribute.clamp(-2.0, 1.0)).max(0.0)
}
/// `SulfurCube.knockback`'s and `playerPush`'s resistance:
/// `getAttributeValue(KNOCKBACK_RESISTANCE)` on the cube's own map (the
/// archetype's transient modifier with a save's or `/attribute`'s
/// permanent ones beside it), falling back to the archetype's amount
/// while no map stands, and to the mob's own value with no body.
pub fn knockback_resistance(m: &Mob) -> f64 {
    if let Some(map) = m.extra.armor_attributes.as_deref()
        && let Some(key) = map.catalog().id("minecraft:knockback_resistance")
        && let Some(instance) = map.instance(key)
    {
        return instance.value();
    }
    archetype(m).map_or_else(|| m.knockback_resistance(), |a| a.knockback_resistance)
}
/// Seeds a fresh archetype map with the saved base and permanent modifiers
/// a load restored, before `adopt_body` adds the archetype's transient ones:
/// knockback resistance from the finalize store (`read_attribute_modifiers`
/// puts its permanent modifiers there; its base only when one was set), the
/// other archetype attributes from the loaded entries the live map kept.
/// Without this a reloaded cube loses a permanent `+0.25` knockback
/// resistance (`-0.75` before the reload, the archetype's `-1` after it).
pub fn seed_saved_attributes(
    map: &mut horizon_world::attributes::entity::EntityAttributes,
    m: &Mob,
) {
    use super::finalize::{Attr, Op};
    use horizon_core::nbt::Tag;
    for id in ARCHETYPE_ATTRIBUTES {
        let (base, modifiers): (Option<f64>, Vec<Modifier>) =
            if id == "minecraft:knockback_resistance" {
                let Some(attrs) = m.extra.attributes.as_deref() else {
                    continue;
                };
                let base = attrs
                    .bases
                    .iter()
                    .find(|(attr, _)| *attr == Attr::KnockbackResistance)
                    .map(|(_, value)| *value);
                let modifiers: Vec<Modifier> = attrs
                    .modifiers
                    .iter()
                    .filter(|x| x.attr == Attr::KnockbackResistance)
                    .filter_map(|x| {
                        let operation = match x.op {
                            Op::AddValue => Operation::AddValue,
                            Op::AddMultipliedBase => Operation::AddMultipliedBase,
                            Op::AddMultipliedTotal => Operation::AddMultipliedTotal,
                        };
                        Modifier::new(&x.id, x.amount, operation).ok()
                    })
                    .collect();
                if base.is_none() && modifiers.is_empty() {
                    continue;
                }
                (base, modifiers)
            } else if let Some(entry) = m.extra.live.saved_entry(id) {
                let modifiers = match entry.get("modifiers") {
                    Some(Tag::List(list)) => list
                        .iter()
                        .filter_map(|x| {
                            let operation = match crate::save::text(x.get("operation")).as_deref() {
                                Some("add_value") => Operation::AddValue,
                                Some("add_multiplied_base") => Operation::AddMultipliedBase,
                                Some("add_multiplied_total") => Operation::AddMultipliedTotal,
                                _ => return None,
                            };
                            Modifier::new(
                                &crate::save::text(x.get("id"))?,
                                crate::save::float(x.get("amount"))?,
                                operation,
                            )
                            .ok()
                        })
                        .collect(),
                    _ => Vec::new(),
                };
                (crate::save::float(entry.get("base")), modifiers)
            } else {
                continue;
            };
        let Some(key) = map.catalog().id(id) else {
            continue;
        };
        let base = base
            .map(|value| {
                map.catalog().definition(id).map_or(value, |definition| {
                    crate::living_attributes::loaded_base(id, definition, value)
                })
            })
            .or_else(|| map.base_value(key).ok())
            .unwrap_or(0.0);
        map.edit(key, |instance, observer| {
            let _ = instance.apply(&Packed { base, modifiers }, observer);
        });
    }
}
/// What `SulfurCube.knockback` adds to the cube's movement for a blow of `damage`: the
/// archetype's `powers` (horizontal, vertical) turned by where the blow came from (`from`, the
/// direct entity: the direction of the knock) and, with the causing entity's `aim` (eye, view
/// direction), by where it points; the rotation by height uses its feet (`attacker_feet`).
fn launch(
    powers: (f32, f32),
    resistance: f32,
    damage: f32,
    (xd, zd): (f64, f64),
    attacker_feet: [f64; 3],
    position: [f64; 3],
    center: [f64; 3],
    height: f32,
    aim: Option<([f64; 3], [f64; 3])>,
    effect_scale: f32,
) -> [f64; 3] {
    let (h0, v0) = powers;
    let (mut xd, mut zd) = (xd as f32, zd as f32);
    let (mut h, mut v) = (h0, v0);
    if let Some((eye, look)) = aim {
        let look = normalize(look);
        (xd, zd) = horizontal_hit_angle_scale(1.6, (xd, zd), eye, look, center);
        (h, v) = vertical_hit_angle_power_transfer(0.5, (h, v), eye, look, center, height);
    }
    // applyVerticalPositionAnglePowerRotation from feet to feet.
    let d = [
        position[0] - attacker_feet[0],
        position[1] - attacker_feet[1],
        position[2] - attacker_feet[2],
    ];
    let angle = horizon_core::jmath::atan2(-d[1], (d[0] * d[0] + d[2] * d[2]).sqrt()) as f32;
    let (mut h, mut v) = rotate(h, v, f64::from(-angle * 0.8));
    let hr = if h0 > 0.0 { h.abs() / h0 } else { 0.0 };
    let vr = if v0 > 0.0 { v.abs() / v0 } else { 0.0 };
    let max = hr.max(vr);
    if max > 1.0 {
        h *= 1.0 / max;
        v *= 1.0 / max;
    }
    // `Mth.sqrt(damage) * (comesFromEffect ? power * 0.25 : 1)`.
    let k = damage.sqrt() * effect_scale;
    h *= k;
    v *= k;
    h *= 1.0 - resistance;
    v *= 1.0 - resistance;
    h *= 0.4;
    let (h, v) = (h.clamp(-128.0, 128.0), v.clamp(-128.0, 128.0));
    let (xd, zd) = (f64::from(xd), f64::from(zd));
    let len = (xd * xd + zd * zd).sqrt();
    let (kx, kz) = if len < f64::from(1.0e-5_f32) {
        (0.0, 0.0)
    } else {
        (xd / len * f64::from(h), zd / len * f64::from(h))
    };
    [-kx, f64::from(v) * 1.2, -kz]
}
/// `LivingEntity.dealDefaultKnockback` for a cube with a block: from where the blow came
/// (`source.getSourcePosition()`) with `knockback(0.4, ...)`. A source with a causing entity goes
/// through `SulfurCube.knockback`; one with none (a cactus, a fall) through `super.knockback`.
fn deal_default_knockback(m: &mut Mob, level: &mut DamageLevel<'_>, source: &Damage, damage: f32) {
    // A projectile knocks the way it travelled (`calculateHorizontalHurtKnockbackDirection`),
    // else from the source's position.
    let (xd, zd) = match m.projectile_motion.take() {
        Some([x, z]) => (-x, -z),
        None => source
            .from
            .map_or((0.0, 0.0), |f| (f[0] - m.position.x, f[2] - m.position.z)),
    };
    if source.attacker.is_some() {
        knockback(m, (xd, zd), source.from, damage, None);
    } else {
        m.knockback(level, f64::from(0.4_f32), xd, zd, source, damage);
    }
}
/// `SulfurCube.knockback` with a block and a causing entity: the archetype's powers, turned by
/// where the blow came from and by the entity's aim (`Mob::attacker_aim`, from the game).
pub fn knockback(
    m: &mut Mob,
    direction: (f64, f64),
    from: Option<[f64; 3]>,
    damage: f32,
    effect_power: Option<f64>,
) -> bool {
    let Some(a) = archetype(m) else {
        return false;
    };
    let aim = m.attacker_aim.take();
    let from = from.unwrap_or([m.position.x, m.position.y, m.position.z]);
    let delta = launch(
        (a.horizontal_power, a.vertical_power),
        resistance(knockback_resistance(m)),
        damage,
        direction,
        aim.map_or(from, |a| a.feet),
        [m.position.x, m.position.y, m.position.z],
        m.center(),
        m.height(),
        aim.map(|a| (a.eye, a.look)),
        effect_power.map_or(1.0, |p| p as f32 * 0.25),
    );
    m.velocity = Vec3::new(
        m.velocity.x + delta[0],
        m.velocity.y + delta[1],
        m.velocity.z + delta[2],
    );
    // `playSound(hitSound)`, where the cube stands as the blow lands.
    if !m.silent {
        m.outbox.push(m.played_sound(a.hit_sound, 1.0, 1.0));
    }
    // needsSync: the push reaches the other players at once.
    m.needs_sync = true;
    true
}
/// `SulfurCube.tickFuse`: count down and discard at zero before the living
/// tick, including NoAI cubes. Pickup and push cooldowns belong to AI
/// instead. At zero vanilla drops the lead and runs the death effects
/// (`dropLeash`, `triggerOnDeathMobEffects(KILLED)`) before the discard;
/// the marker (`fuse_discarded`) carries both to the game's corpses pass,
/// the discarded cube keeping no death corpse or loot of its own.
pub fn tick_fuse(m: &mut Mob, events: &mut Vec<MobEvent>) {
    if m.extra.counter2 > 1 {
        m.extra.counter2 -= 1;
    }
    if fuse(m) == 0
        && let Some((_, power, _)) = archetype(m).and_then(|a| a.explosion)
    {
        // With `tnt_explodes` off the cube still goes, without a blast.
        if TNT_EXPLODES.get() {
            // `level.explode(this, ..., TNT)`: the cube is the blast's source and its
            // causing entity, so its entity query leaves it out.
            let name = match &m.custom_name {
                Some(name) => crate::text::Text::literal(name.clone()),
                None => crate::text::Text::translate("entity.minecraft.sulfur_cube", &[]),
            };
            events.push(MobEvent::ExplosionSource {
                mob: m.id,
                charged: false,
                name,
                in_water: m.fluids.in_water,
                kind: m.kind.id.clone(),
                bounds: m.bounds(),
            });
            events.push(MobEvent::Explode(
                [m.position.x, m.position.y + 0.0625, m.position.z],
                power,
                m.species(),
                m.silent,
            ));
        }
        m.extra.fuse_discarded = true;
        m.removed = true;
    }
}

/// `SulfurCube.customServerAiStep` and the remaining cube additions:
/// the timers, a swallowed block's stillness, buoyancy and
/// facing, growing up, and players pushing it.
pub fn ai_step(m: &mut Mob, w: &MobWorld, events: &mut Vec<MobEvent>) {
    if m.extra.ints[3] > 0 {
        m.extra.ints[3] -= 1;
    }
    if m.extra.scratch[2] > 0 {
        m.extra.scratch[2] -= 1;
    }
    // Growing to size 2 is `ageBoundaryReached`, run only where `setAge` crosses
    // the baby boundary (`finalize::set_age`), never by the tick (#14916).
    let body = has_body(m);
    // collectEquipmentChanges: a swallowed block takes every goal away.
    if body {
        m.ai.goals.disabled |= MOVE | LOOK | JUMP;
        m.ai.speed = 0.0;
        // SulfurCubeLookControl: square to the nearest quarter turn.
        let close = (m.yaw + 45.0).rem_euclid(90.0) - 45.0;
        m.yaw -= close;
        m.head_yaw = m.yaw;
    } else {
        m.ai.goals.disabled &= !(MOVE | LOOK | JUMP);
    }
    // travelInFluid: a buoyant block bobs up.
    if body && m.is_in_liquid() && archetype(m).is_some_and(|a| a.buoyant) {
        let vibe = 0.2 * (m.age as f32 * 0.4).sin();
        let height = if m.fluids.in_water {
            m.fluids.water
        } else {
            m.fluids.lava
        };
        let immersion = height - f64::from(m.height()) * 0.2 + f64::from(vibe);
        if immersion > 0.0 {
            m.velocity.y += immersion.min(1.0) * f64::from(0.04f32);
        }
    }
    if body && let Some(p) = w.selected_player() {
        player_push(m, p, w, events);
    }
}
/// `SulfurCube.doPush` / `applyContactDamage`, for ordinary mob targets.
/// Use the same overlap, pushability and team predicate as pushEntities; the
/// contact still happens when Entity.push produces no impulse at equal centres.
/// The built-in hot archetype has attribute_to_source=false for nonplayers.
pub fn mob_contacts(m: &mut Mob, w: &MobWorld, events: &mut Vec<MobEvent>) {
    if archetype(m).and_then(|a| a.contact_damage).is_none() {
        return;
    };
    let bounds = m.bounds();
    let own_team = w.teams.of(super::Who::Mob(m.id));
    for other in w.others_near(bounds) {
        if other.id != m.id
            && other.alive
            && other.pushable
            && other.bounds.intersects(bounds)
            && crate::scoreboard::pushable_by(own_team, w.teams.of(super::Who::Mob(other.id)), true)
        {
            registry::contacts(m, |amount, source, _| {
                events.push(MobEvent::DamageMob {
                    target: other.id,
                    amount,
                    source,
                });
            });
        }
    }
}

/// `playerTouch` / `playerPush`: a cube holding a block is shoved by a
/// player walking into it (and burns them when hot).
fn player_push(m: &mut Mob, p: &super::PlayerView, w: &MobWorld, events: &mut Vec<MobEvent>) {
    if !p.alive || p.spectator || p.hidden {
        return;
    }
    let touch = p.bounds.inflate(Vec3::new(1.0, 0.5, 1.0));
    if !m.bounds().intersects(touch) {
        return;
    }
    let (dx, dz) = (m.position.x - p.position.x, m.position.z - p.position.z);
    let horizontal = (dx * dx + dz * dz).sqrt();
    let (bottom, top) = (m.position.y, m.position.y + f64::from(m.height()));
    let player_top = p.bounds.max_position().y;
    if !(horizontal < f64::from(1.3f32) && p.position.y <= top && player_top > bottom) {
        return;
    }
    let a = archetype(m);
    let kb = push_factor(knockback_resistance(m));
    let len = horizontal.max(1.0e-4);
    let speed = (p.velocity.length() * 2.0 * f64::from(0.3f32)).clamp(0.0, 0.5);
    let push = Vec3::new(
        dx / len * kb * speed,
        if m.on_ground {
            kb * f64::from(0.3f32) * speed
        } else {
            0.0
        },
        dz / len * kb * speed,
    );
    let (sound, cooldown, threshold) = a.map_or(DEFAULT_PUSH, |a| {
        (a.push_sound, a.push_cooldown, a.push_threshold)
    });
    if push.length_squared() > f64::from(threshold * threshold) && m.extra.scratch[2] <= 0 {
        m.extra.scratch[2] = (cooldown * 20.0) as i32;
        // `SulfurCube`: `playSound(pushSound)`, with the cooldown set either way.
        if !m.silent {
            events.push(m.played_sound(sound, 1.0, 1.0));
        }
    }
    m.velocity = m.velocity.add_vector(push);
    let from = [m.position.x, m.position.y, m.position.z];
    registry::contacts(m, |amount, _, kind| {
        events.push(w.route_player_event(MobEvent::DamagePlayer {
            amount,
            from,
            kind,
            // `applyContactDamage`: `hurtServer` only.
            attack: false,
            wielder: None,
        }));
    });
}
/// `SulfurCubeRenderer.scale` (after the cube's size and squish, flat when
/// holding a block): the fuse swell, half size for an adult and the lift.
pub fn scale(m: &Mob, alpha: f32) -> glam::Mat4 {
    let size = m.extra.size.max(1) as f32;
    let squish = if has_body(m) {
        0.0
    } else {
        m.anim.lerp(0, alpha) / (size * 0.5 + 1.0)
    };
    let w = 1.0 / (squish + 1.0);
    let mut t = glam::Mat4::from_scale(glam::Vec3::splat(0.999))
        * glam::Mat4::from_translation(glam::Vec3::new(0.0, 0.001, 0.0))
        * glam::Mat4::from_scale(glam::Vec3::new(w * size, 1.0 / w * size, w * size));
    let fuse = if primed(m) {
        fuse(m) as f32 - alpha + 1.0
    } else {
        0.0
    };
    if fuse < 10.0 && fuse > 0.0 {
        let g = (1.0 - fuse / 10.0).clamp(0.0, 1.0);
        let s = 1.0 + g * g * g * g * 0.3;
        t *= glam::Mat4::from_scale(glam::Vec3::splat(s));
    }
    let baby = m.is_baby();
    let (offset, down) = if baby { (1.24, 1.0) } else { (0.98, 0.5) };
    t * glam::Mat4::from_scale(glam::Vec3::splat(down))
        * glam::Mat4::from_translation(glam::Vec3::new(0.0, offset - 1.0 / 16.0, 0.0))
}
/// The outer body model and texture.
pub fn body(m: &Mob) -> (String, String) {
    if m.is_baby() {
        (
            "sulfur_cube_small#main".into(),
            "entity/sulfur_cube/sulfur_cube_outer_small".into(),
        )
    } else {
        (
            "sulfur_cube#main".into(),
            "entity/sulfur_cube/sulfur_cube_outer".into(),
        )
    }
}
/// `SulfurCubeInnerLayer.submit`: the inner cube when no block is held and the cube is visible.
pub fn inner(m: &Mob) -> Option<(&'static str, &'static str)> {
    if has_body(m) || m.is_invisible() {
        return None;
    }
    Some(if m.is_baby() {
        (
            "sulfur_cube_small#inner",
            "entity/sulfur_cube/sulfur_cube_inner_small",
        )
    } else {
        ("sulfur_cube#inner", "entity/sulfur_cube/sulfur_cube_inner")
    })
}
/// `SulfurCubeTemptGoal` (`TemptGoal.ForNonPathfinders`): face a player
/// holding slime balls (babies) or something to swallow (adults) and hop.
#[derive(Clone, Debug)]
struct SulfurTempt {
    /// `TemptGoal.player`.
    player: Option<super::PlayerKey>,
}
impl SulfurTempt {
    /// The tempt conditions for the tick's player.
    fn tempted_by(m: &Mob, w: &MobWorld) -> bool {
        let Some(p) = w.selected_player() else {
            return false;
        };
        let wants = |i: &Option<std::sync::Arc<str>>| {
            i.as_deref().is_some_and(|i| {
                if m.is_baby() {
                    m.kind.food.iter().any(|f| f == i)
                } else {
                    swallowable(m, i)
                }
            })
        };
        // Attributes.TEMPT_RANGE 8, scaled by visibility (floor 2).
        let range = (8.0 * p.visibility_percent(&m.kind.id).clamp(0.0, 10.0)).max(2.0);
        p.alive
            && !p.spectator
            && (wants(&p.main_hand) || wants(&p.off_hand))
            && m.distance_sqr(p.position) <= range * range
    }
}
impl Goal for SulfurTempt {
    goal_clone!();
    fn flags(&self) -> u8 {
        LOOK
    }
    fn can_use(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        // The nearest of every player of the level that tempts it.
        let at = m.position;
        self.player = cx.w.nearest_player(m, at, |m, w| Self::tempted_by(m, w));
        self.player.is_some()
    }
    fn tick(&mut self, m: &mut Mob, cx: &mut Cx) {
        let Some(p) = self.player.and_then(|key| cx.w.player_view(key)) else {
            return;
        };
        if m.distance_sqr(p.position) < 1.0 {
            super::cube::set_wanted(m, 0.0);
            return;
        }
        m.turn_to(p.eye, 10.0, 10.0);
        let yaw = m.yaw;
        super::cube::set_direction(m, yaw, true);
    }
    fn stop(&mut self, m: &mut Mob, _: &mut Cx) {
        super::cube::set_wanted(m, 0.0);
    }
}
/// `SulfurCubeSearchForItemsGoal`: hop toward the nearest thing it could
/// swallow (the game marks it in `point`).
#[derive(Clone, Debug)]
struct SearchForItems;
impl Goal for SearchForItems {
    goal_clone!();
    fn flags(&self) -> u8 {
        LOOK
    }
    fn can_use(&mut self, m: &mut Mob, _: &mut Cx) -> bool {
        !m.is_baby() && m.extra.ints[3] <= 0 && m.extra.point.is_some()
    }
    fn tick(&mut self, m: &mut Mob, _: &mut Cx) {
        let Some(p) = m.extra.point else { return };
        m.turn_to(p, 10.0, 10.0);
        let yaw = m.yaw;
        super::cube::set_direction(m, yaw, true);
    }
}
/// `addAdditionalSaveData`: the cube's size, the timers and the fuse.
pub fn to_nbt(m: &Mob, map: &mut horizon_core::nbt::Compound) {
    use horizon_core::nbt::Tag;
    map.insert("Size".into(), Tag::Int(m.extra.size.max(1) - 1));
    map.insert("wasOnGround".into(), Tag::Byte(i8::from(m.extra.flag2)));
    map.insert("pickup_timer".into(), Tag::Int(m.extra.ints[3]));
    map.insert(
        "from_bucket".into(),
        Tag::Byte(i8::from(m.extra.scratch[3] != 0)),
    );
    map.insert("fuse".into(), Tag::Int(fuse(m)));
    for (key, value) in [
        ("Age", Tag::Int(m.extra.age)),
        ("AgeLocked", Tag::Byte(i8::from(m.extra.age_locked))),
    ] {
        map.insert(key.into(), value);
    }
    map.entry("ForcedAge".into()).or_insert(Tag::Int(0));
}
/// `SulfurCube.readAdditionalSaveData`: size precedes the living health default.
pub fn from_nbt(m: &mut Mob, tag: &horizon_core::nbt::Tag) {
    use horizon_core::nbt::Tag;
    let int = |k: &str| match tag.get(k) {
        Some(Tag::Int(v)) => Some(*v),
        Some(Tag::Byte(v)) => Some(i32::from(*v)),
        _ => None,
    };
    m.extra.age = int("Age").unwrap_or(0);
    m.extra.age_locked = int("AgeLocked").unwrap_or(0) != 0;
    set_size(m, int("Size").unwrap_or(0) + 1, false);
    // LivingEntity's load applies the saved bases after the size, so they win.
    if let Some(Tag::List(saved)) = tag.get("attributes") {
        use super::finalize::{Attr, set_base};
        for a in saved {
            let attr = match crate::save::text(a.get("id")).as_deref() {
                Some("minecraft:max_health") => Attr::MaxHealth,
                Some("minecraft:movement_speed") => Attr::MovementSpeed,
                _ => continue,
            };
            if let Some(base) = crate::save::float(a.get("base")) {
                set_base(m, attr, base);
            }
        }
    }
    // The saved Health, not the one the living load's Health Boost clamp cut
    // to the unsized maximum: vanilla sizes the cube before `setHealth`.
    m.health = crate::save::float(tag.get("Health"))
        .map_or(m.attrs.max_health, |h| h as f32)
        .min(super::finalize::loaded_max_health(m));
    m.extra.flag2 = int("wasOnGround").unwrap_or(0) != 0;
    m.extra.ints[3] = int("pickup_timer").unwrap_or(0);
    m.extra.scratch[3] = int("from_bucket").unwrap_or(0);
    // `SulfurCube.readAdditionalSaveData`: `setFuse(getIntOr("fuse", -1))`
    // verbatim — a fuse below -1 round-trips, and loading never touches
    // `Invulnerable` (only `primeTime` during play makes the cube
    // permanently invulnerable). `counter2` holds the fuse plus one, so
    // the default -1 is the unprimed 0.
    m.extra.counter2 = int("fuse").unwrap_or(-1) + 1;
}

#[cfg(test)]
mod tnt_rule_tests;

#[cfg(test)]
mod fuse_anim_tests;

#[cfg(test)]
mod fuse_load_tests;

#[cfg(test)]
mod launch_tests;

#[cfg(test)]
mod resistance_tests;

#[cfg(test)]
mod mob_contact_tests;

#[cfg(test)]
mod inner_tests;

#[cfg(test)]
mod tempt_range_tests;

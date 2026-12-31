//! Enchantment effects on gameplay, read from the data-driven effect
//! components: efficiency and aqua affinity (`Player.getDestroySpeed`),
//! unbreaking (`minecraft:item_damage`), sharpness/smite/bane and power
//! (`minecraft:damage`), knockback, fire aspect, infinity (`minecraft:ammo_use`),
//! thorns (`minecraft:post_attack`), mending (`minecraft:repair_with_xp`) and
//! the armor attribute effects (respiration, depth strider, ...), Soul
//! Speed's `location_changed` and `tick` effects and the
//! `minecraft:location_changed` disk effect (frost walker).
use super::Game;
use super::durability::Wearer;
use horizon_client::{
    enchant::{EffectContext, Enchantments, level_value},
    items::{ItemStack, Items},
    mobs::{Damage, DamageKind, Who},
    random_source,
};
use horizon_core::{
    geometry::Vec3,
    position::BlockPos,
    random::{LegacyRandom, RandomSource},
};
use horizon_world::{
    fluid::FluidKind, level::LevelAccess, loot::LootPlace, registry::BlockStateId,
};
use serde_json::Value;

pub(super) struct MobWeapon {
    id: u32,
    kind: String,
    stack: ItemStack,
    /// `(fall_distance, fall_flying)` captured with the stack, so the
    /// requirement context still reads the attacker's motion when
    /// retaliation (thorns) has already killed or removed the mob.
    motion: (f64, bool),
}

/// Selected `minecraft:post_attack` (attacker -> victim) effects for one melee hit.
pub(super) struct WeaponPostAttack {
    pub(super) ignite: f32,
    pub(super) mob_effects: Vec<(Value, u32)>,
    pub(super) hook_calls: Vec<(String, String, std::sync::Arc<horizon_core::nbt::Tag>, u32)>,
}

/// Canonicalizes a bare mob kind id to `minecraft:<id>` while leaving already
/// namespaced ids untouched.
fn canonical_entity_id(id: &str) -> std::borrow::Cow<'_, str> {
    if id.contains(':') {
        std::borrow::Cow::Borrowed(id)
    } else {
        std::borrow::Cow::Owned(format!("minecraft:{id}"))
    }
}

/// Evaluates `minecraft:post_attack` (`enchanted = attacker`, `affected = victim`)
/// entries for a weapon's pre-resolved enchantment `levels`.
///
/// Only enchantments whose `slots` cover `mainhand` (`runIterationOnItem`) are
/// checked. When `include_builtin` is true (the player -> mob path), built-in
/// `minecraft:ignite` and `minecraft:apply_mob_effect` entries are evaluated in
/// the same pass to preserve vanilla RNG draw order; otherwise only mod-owned
/// kinds are judged.
pub(super) fn weapon_post_attack(
    enchantments: &Enchantments,
    levels: &[(std::sync::Arc<str>, u32)],
    ctx: &EffectContext<'_>,
    random: &mut LegacyRandom,
    include_builtin: bool,
) -> WeaponPostAttack {
    let mut ignite = 0.0f32;
    let mut mob_effects = Vec::new();
    let mut hook_calls = Vec::new();
    for (id, level) in levels {
        let Some(def) = enchantments.get(id) else {
            continue;
        };
        if !def
            .slots
            .iter()
            .any(|group| crate::game::equipment_modifier_applies(group, "mainhand"))
        {
            continue;
        }
        for (effect_index, effect) in def.effects["minecraft:post_attack"]
            .as_array()
            .into_iter()
            .flatten()
            .enumerate()
        {
            if effect["enchanted"] != "attacker" || effect["affected"] != "victim" {
                continue;
            }
            let e = &effect["effect"];
            let Some(raw_type) = e["type"].as_str() else {
                continue;
            };
            let native_data = def.native_post_attack.get(&effect_index);
            let builtin_kind = if native_data.is_some() {
                None
            } else if !include_builtin {
                continue;
            } else {
                match raw_type.strip_prefix("minecraft:").unwrap_or(raw_type) {
                    "ignite" => Some(true),
                    "apply_mob_effect" => Some(false),
                    _ => continue,
                }
            };
            let ok = effect
                .get("requirements")
                .is_none_or(|r| enchantments.condition(r, *level, ctx, random));
            if !ok {
                continue;
            }
            if let Some(data) = native_data {
                hook_calls.push((id.to_string(), raw_type.to_owned(), data.clone(), *level));
            } else if builtin_kind == Some(true) {
                ignite = ignite.max(level_value(&e["duration"], *level));
            } else {
                mob_effects.push((e.clone(), *level));
            }
        }
    }
    WeaponPostAttack {
        ignite,
        mob_effects,
        hook_calls,
    }
}

/// Shared weapon damage effects; callers choose live RNG for an attack or a snapshot for a read.
pub(super) fn stack_enchanted_damage(
    enchantments: &Enchantments,
    stack: &ItemStack,
    ctx: &EffectContext<'_>,
    random: &mut horizon_core::random::LegacyRandom,
    base: f32,
) -> f32 {
    enchantments.modify_value(Some(stack), "minecraft:damage", ctx, random, base)
}

/// `damage` after `stack`'s `minecraft:damage` effects against no particular target:
/// `EnchantmentHelper.modifyDamage` with the effects whose requirements ask for no
/// victim, attacker or damage source (Sharpness, not Smite, Bane of Arthropods, Impaling or
/// Power). `random` is cloned so the live stream never advances.
pub(in crate::game) fn untargeted_enchanted_damage(
    enchantments: &Enchantments,
    stack: &ItemStack,
    random: &horizon_core::random::LegacyRandom,
    damage: f32,
) -> f32 {
    let mut random = random.clone();
    enchantments.modify_value_without_target(stack, "minecraft:damage", &mut random, damage)
}

/// `EnchantmentHelper.modifyKnockback`: run `stack`'s `minecraft:knockback` effects over
/// `base`, checking requirements against `level_random` and applying value effects with
/// `entity_random` (`victim.getRandom()`).
pub(in crate::game) fn stack_enchanted_knockback(
    enchantments: &Enchantments,
    stack: &ItemStack,
    ctx: &EffectContext<'_>,
    level_random: &mut horizon_core::random::LevelRandom,
    entity_random: &mut horizon_core::random::EntityRandom,
    base: f32,
) -> f32 {
    enchantments.modify_entity_value(
        stack,
        "minecraft:knockback",
        ctx,
        level_random,
        entity_random,
        base,
    )
}

/// `EquipmentSlot.getName` of each `mobs::finalize` slot (hands, feet to head).
const MOB_SLOTS: [&str; 6] = ["mainhand", "offhand", "feet", "legs", "chest", "head"];

/// One of the player's equipment slots (`EnchantedItemInUse.inSlot`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PlayerSlot {
    Main,
    Off,
    /// An `armor` index (head first).
    Armor(usize),
}

/// `EquipmentSlot.VALUES` over what the player holds and wears: the main
/// hand, the off hand, then feet, legs, chest and head (`armor` holds head
/// first).
const PLAYER_SLOTS: [PlayerSlot; 6] = [
    PlayerSlot::Main,
    PlayerSlot::Off,
    PlayerSlot::Armor(3),
    PlayerSlot::Armor(2),
    PlayerSlot::Armor(1),
    PlayerSlot::Armor(0),
];

impl PlayerSlot {
    /// `EquipmentSlot.getName`.
    fn name(self) -> &'static str {
        match self {
            Self::Main => "mainhand",
            Self::Off => "offhand",
            Self::Armor(i) => ["head", "chest", "legs", "feet"][i],
        }
    }
    fn equipment_slot(self) -> mod_api::EquipmentSlot {
        use mod_api::EquipmentSlot;
        match self {
            Self::Main => EquipmentSlot::MainHand,
            Self::Off => EquipmentSlot::OffHand,
            Self::Armor(i) => [
                EquipmentSlot::Head,
                EquipmentSlot::Chest,
                EquipmentSlot::Legs,
                EquipmentSlot::Feet,
            ][i],
        }
    }
}

/// `ApplyEntityImpulse`'s impulse for an entity looking along `yaw` and
/// `pitch`: the effect's `direction` turned by the look
/// (`Entity.getLookQuaternion`: pitch about x, then yaw about y), scaled by
/// `coordinate_scale` and the level's `magnitude`.
pub(super) fn look_impulse(effect: &Value, level: u32, yaw: f32, pitch: f32) -> Vec3 {
    let vec3 = |key: &str| [0, 1, 2].map(|i| effect[key][i].as_f64().unwrap_or(0.0));
    let (d, scale) = (vec3("direction"), vec3("coordinate_scale"));
    let magnitude = f64::from(level_value(&effect["magnitude"], level));
    // JOML Quaternionf.rotationY(...).rotateX(...).transform(Vector3d):
    // quaternion and matrix coefficients round to float before multiplying
    // the double direction. Do not replace this with double Euler rotation.
    let half_y = (-yaw * (std::f32::consts::PI / 180.0)) * 0.5;
    let half_x = (pitch * (std::f32::consts::PI / 180.0)) * 0.5;
    let sy = f64::from(half_y).sin() as f32;
    let sx = f64::from(half_x).sin() as f32;
    let cy = horizon_assets::math::cos_from_sin(sy, half_y);
    let cx = horizon_assets::math::cos_from_sin(sx, half_x);
    let (x, y, z, w) = (cy * sx, sy * cx, -sy * sx, cy * cx);
    let (xx, yy, zz) = (x * x, y * y, z * z);
    let (xy, xz, yz, xw, yw, zw) = (x * y, x * z, y * z, x * w, y * w, z * w);
    let matrix = [
        [1.0 - 2.0 * (yy + zz), 2.0 * (xy - zw), 2.0 * (xz + yw)],
        [2.0 * (xy + zw), 1.0 - 2.0 * (xx + zz), 2.0 * (yz - xw)],
        [2.0 * (xz - yw), 2.0 * (yz + xw), 1.0 - 2.0 * (xx + yy)],
    ];
    let result = matrix
        .map(|row| f64::from(row[0]) * d[0] + f64::from(row[1]) * d[1] + f64::from(row[2]) * d[2]);
    Vec3::new(
        result[0] * scale[0] * magnitude,
        result[1] * scale[1] * magnitude,
        result[2] * scale[2] * magnitude,
    )
}
/// `Player.getDestroySpeed` multiplies by `BLOCK_BREAK_SPEED`; a player
/// without the attribute keeps the vanilla default of 1.0.
fn block_break_speed_factor(value: Option<f64>) -> f32 {
    value.map_or(1.0, |value| value as f32)
}

/// Says once per item that its parts' `xp_repair_ratio` answered `ratio`,
/// which isn't finite.
fn refuse_xp_repair_ratio(item: &str, ratio: f32) {
    static REFUSED: std::sync::Mutex<std::collections::BTreeSet<String>> =
        std::sync::Mutex::new(std::collections::BTreeSet::new());
    if REFUSED
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .insert(item.to_owned())
    {
        log::warn!(
            "Horizon: an xp_repair_ratio part of {item} answered {ratio}, which isn't finite; Mending's own repair is used"
        );
    }
}

/// What a caller knows of a hit's `DamageSource` for the `post_attack` requirements. A motion is
/// the entity's fall distance and whether it flies; None matches no `movement` or `flags`.
#[derive(Clone, Copy, Default)]
pub(in crate::game) struct HitSource<'a> {
    /// The direct entity's type.
    pub direct: Option<&'a str>,
    /// `DamageSource.isDirect`, when the caller knows it from the entities.
    pub is_direct: Option<bool>,
    pub victim_motion: Option<(f64, bool)>,
    pub attacker_motion: Option<(f64, bool)>,
    pub direct_motion: Option<(f64, bool)>,
}

include!("enchant_effects/combat_damage.rs");
include!("enchant_effects/post_attack.rs");
include!("enchant_effects/retaliation.rs");
include!("enchant_effects/location_and_repair.rs");

#[cfg(test)]
#[path = "enchant_effects/tests.rs"]
mod tests;

#[cfg(test)]
#[path = "enchant_effects/impulse_rounding_tests.rs"]
mod impulse_rounding_tests;

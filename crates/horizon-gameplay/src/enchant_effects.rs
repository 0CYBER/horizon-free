//! Enchantment effects on gameplay, read from the data-driven effect
//! components: efficiency and aqua affinity (`Player.getDestroySpeed`),
//! unbreaking (`minecraft:item_damage`), sharpness/smite/bane and power
//! (`minecraft:damage`), knockback, fire aspect, infinity (`minecraft:ammo_use`),
//! thorns (`minecraft:post_attack`), mending (`minecraft:repair_with_xp`) and
//! the armor attribute effects (respiration, depth strider, ...), Soul
//! Speed's `location_changed` and `tick` effects and the
//! `minecraft:location_changed` disk effect (frost walker).

pub mod combat_damage;
pub mod location_and_repair;
pub mod post_attack;
pub mod retaliation;

use horizon_client::{
    enchant::{EffectContext, Enchantments, level_value},
    entities::ArmorStand,
    items::{ItemStack, Items},
    mobs::{Damage, DamageKind, Mob, Who},
    motion::PlayerMotion,
};
use horizon_core::{
    geometry::Vec3,
    nbt::Tag,
    position::BlockPos,
    random::{EntityRandom, LegacyRandom, LevelRandom},
};
use horizon_world::{
    level::Behaviours,
    loot::LootPlace,
    registry::{BlockRegistry, BlockStateId},
};
use serde_json::Value;
use std::sync::Arc;

pub use combat_damage::{
    apply_mob_piercing_effect, block_break_speed, durability_loss, enchant_damage_bonus,
    enchanted_damage, evaluate_weapon_damage, extra_knockback, extra_knockback_direction,
    mining_efficiency, mob_melee_amount_on_player, mob_post_piercing_attack, mob_weapon_damage,
    mob_weapon_damage_for_mob, stop_sprint_after_extra_knockback, submerged_mining_speed,
    unbreaking_loss, weapon_enchanted_damage, wear,
};
pub use location_and_repair::{
    apply_enchantment_attributes, armor_stand_location_effects, cell_offset, disk_predicate,
    equipment_changes, location_changed_effects, location_disks, location_requirements, mending,
    mending_entries, pick_mending_slot, process_ammo_use, repair_from_xp, repaired_and_left,
    replace_disk, soul_speed_modifiers, soul_speed_tick, stack_broken, stack_is_broken,
    tick_soul_speed, wear_boots, wears_burn_from_stepping_immunity, xp_repair,
};
pub use post_attack::{
    apply_hit_block_effect, apply_mob_effect, apply_piercing_effect, apply_player_mob_effect,
    dispatch_weapon_post_attack, hit_block_enchantment_effects, item_post_attack,
    item_post_attack_from, mob_weapon_post_attack_on_mob, mob_weapon_post_attack_on_player,
    mob_weapon_snapshot, post_attack, post_piercing_attack, projectile_weapon_post_attack,
};
pub use retaliation::{
    mob_post_attack, mob_post_attack_from, player_thorns, post_attack_bursts,
    post_attack_bursts_from, stab_post_attack, thorns, thorns_damage, thorns_effect, victim_effect,
    wear_mob_piece, wear_player_piece,
};

/// Who wears or uses a stack as it takes wear: `ItemStack.hurtAndBreak`'s entity.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Wearer {
    /// The acting player (a server's player is swapped in).
    Player,
    /// The living entity with this id: a mob, an armour stand, the dragon.
    Living(u32),
    /// No entity: a dispenser's tool, a stack nobody holds.
    Nobody,
}

/// Captured mob weapon snapshot for post-attack dispatch after retaliation.
pub struct MobWeapon {
    pub id: u32,
    pub kind: String,
    pub stack: ItemStack,
    /// `(fall_distance, fall_flying)` captured with the stack, so the
    /// requirement context still reads the attacker's motion when
    /// retaliation (thorns) has already killed or removed the mob.
    pub motion: (f64, bool),
}

/// Selected `minecraft:post_attack` (attacker -> victim) effects for one melee hit.
pub struct WeaponPostAttack {
    pub ignite: f32,
    pub mob_effects: Vec<(Value, u32)>,
    pub hook_calls: Vec<(String, String, Arc<Tag>, u32)>,
}

/// Whether an enchantment or equipment modifier slot `group` covers `slot`.
pub fn equipment_modifier_applies(group: &str, slot: &str) -> bool {
    group == slot
        || group == "any"
        || (group == "armor" && slot != "mainhand" && slot != "offhand")
        || (group == "hand" && (slot == "mainhand" || slot == "offhand"))
}

/// Canonicalizes a bare mob kind id to `minecraft:<id>` while leaving already
/// namespaced ids untouched.
pub(crate) fn canonical_entity_id(id: &str) -> std::borrow::Cow<'_, str> {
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
pub fn weapon_post_attack(
    enchantments: &Enchantments,
    levels: &[(Arc<str>, u32)],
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
            .any(|group| equipment_modifier_applies(group, "mainhand"))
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
pub fn stack_enchanted_damage(
    enchantments: &Enchantments,
    stack: &ItemStack,
    ctx: &EffectContext<'_>,
    random: &mut LegacyRandom,
    base: f32,
) -> f32 {
    enchantments.modify_value(Some(stack), "minecraft:damage", ctx, random, base)
}

/// `damage` after `stack`'s `minecraft:damage` effects against no particular target:
/// `EnchantmentHelper.modifyDamage` with the effects whose requirements ask for no
/// victim, attacker or damage source (Sharpness, not Smite, Bane of Arthropods, Impaling or
/// Power). `random` is cloned so the live stream never advances.
pub fn untargeted_enchanted_damage(
    enchantments: &Enchantments,
    stack: &ItemStack,
    random: &LegacyRandom,
    damage: f32,
) -> f32 {
    let mut random = random.clone();
    enchantments.modify_value_without_target(stack, "minecraft:damage", &mut random, damage)
}

/// `EnchantmentHelper.modifyKnockback`: run `stack`'s `minecraft:knockback` effects over
/// `base`, checking requirements against `level_random` and applying value effects with
/// `entity_random` (`victim.getRandom()`).
pub fn stack_enchanted_knockback(
    enchantments: &Enchantments,
    stack: &ItemStack,
    ctx: &EffectContext<'_>,
    level_random: &mut LevelRandom,
    entity_random: &mut EntityRandom,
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
pub const MOB_SLOTS: [&str; 6] = ["mainhand", "offhand", "feet", "legs", "chest", "head"];

/// One of the player's equipment slots (`EnchantedItemInUse.inSlot`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlayerSlot {
    Main,
    Off,
    /// An `armor` index (head first).
    Armor(usize),
}

/// `EquipmentSlot.VALUES` over what the player holds and wears: the main
/// hand, the off hand, then feet, legs, chest and head (`armor` holds head
/// first).
pub const PLAYER_SLOTS: [PlayerSlot; 6] = [
    PlayerSlot::Main,
    PlayerSlot::Off,
    PlayerSlot::Armor(3),
    PlayerSlot::Armor(2),
    PlayerSlot::Armor(1),
    PlayerSlot::Armor(0),
];

impl PlayerSlot {
    /// `EquipmentSlot.getName`.
    pub fn name(self) -> &'static str {
        match self {
            Self::Main => "mainhand",
            Self::Off => "offhand",
            Self::Armor(i) => ["head", "chest", "legs", "feet"][i],
        }
    }
    pub fn equipment_slot(self) -> mod_api::EquipmentSlot {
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
pub fn look_impulse(effect: &Value, level: u32, yaw: f32, pitch: f32) -> Vec3 {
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
pub fn block_break_speed_factor(value: Option<f64>) -> f32 {
    value.map_or(1.0, |value| value as f32)
}

/// Says once per item that its parts' `xp_repair_ratio` answered `ratio`,
/// which isn't finite.
pub(crate) fn refuse_xp_repair_ratio(item: &str, ratio: f32) {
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
pub struct HitSource<'a> {
    /// The direct entity's type.
    pub direct: Option<&'a str>,
    /// `DamageSource.isDirect`, when the caller knows it from the entities.
    pub is_direct: Option<bool>,
    pub victim_motion: Option<(f64, bool)>,
    pub attacker_motion: Option<(f64, bool)>,
    pub direct_motion: Option<(f64, bool)>,
}

/// Host surface needed by enchantment effects to read/mutate the player,
/// mobs, armor stands, world state, and dispatch game/mod callbacks.
pub trait EnchantEffectsHost {
    fn player(&self) -> Option<&PlayerMotion>;
    fn player_mut(&mut self) -> Option<&mut PlayerMotion>;
    fn armor(&self) -> &[Option<ItemStack>; 4];
    fn held(&self) -> Option<&ItemStack>;
    fn offhand(&self) -> Option<&ItemStack>;
    fn player_slot(&self, slot: PlayerSlot) -> &Option<ItemStack>;
    fn player_slot_mut(&mut self, slot: PlayerSlot) -> &mut Option<ItemStack>;
    fn player_body_equipment(&self) -> Option<&ItemStack>;
    fn player_saddle_equipment(&self) -> Option<&ItemStack>;
    fn location_equipment_changes(&mut self) -> Vec<bool>;
    fn mobs(&self) -> &[Mob];
    fn mob_mut(&mut self, index: usize) -> Option<&mut Mob>;
    fn mob_mut_by_id(&mut self, id: u32) -> Option<&mut Mob>;
    fn mob_index_find(&mut self, id: u32) -> Option<usize>;
    fn armor_stands(&self) -> &[ArmorStand];
    fn armor_stand_mut(&mut self, index: usize) -> Option<&mut ArmorStand>;
    fn world_random_clone(&self) -> LevelRandom;
    fn world_random_mut(&mut self) -> &mut LevelRandom;
    fn set_world_random(&mut self, random: LevelRandom);
    fn world_block(&self, x: i32, y: i32, z: i32) -> BlockStateId;
    fn world_items(&self) -> &Items;
    fn world_enchantments(&self) -> &Enchantments;
    fn res_items(&self) -> &Items;
    fn res_enchantments(&self) -> &Enchantments;
    fn res_behaviours(&self) -> &Behaviours;
    fn block_registry(&self) -> &BlockRegistry;
    fn is_remote(&self) -> bool;
    fn is_logical_server(&self) -> bool;
    fn is_client_execution_role(&self) -> bool;
    fn is_creative(&self) -> bool;
    fn is_riding(&self) -> bool;
    fn yaw_pitch(&self) -> (f32, f32);
    fn own_entity_id(&self) -> i32;
    fn has_dragon(&self, id: u32) -> bool;
    fn is_staff_vanished(&self) -> bool;
    fn mending_acting_player(&mut self) -> Option<u128>;
    fn native_lifecycle_epoch(&self) -> Option<mod_api::WorldEpoch>;
    fn take_enchant_modifiers(&mut self) -> Vec<(String, String, f64, String)>;
    fn set_enchant_modifiers(&mut self, modifiers: Vec<(String, String, f64, String)>);

    fn hit_place(&self, origin: Option<[f64; 3]>) -> LootPlace;
    fn entity_origin(&self, id: u32) -> Option<[f64; 3]>;
    fn item_combat_stack(&self, stack: &ItemStack) -> ItemStack;
    fn stack_melee_damage_type(
        &self,
        held: Option<&ItemStack>,
        motion: (f64, bool),
        player: bool,
    ) -> String;
    fn item_durability_cancel_loss(&mut self, stack: &ItemStack, loss: u32, wearer: Wearer) -> u32;
    fn damage_item_loss(&mut self, stack: &ItemStack, loss: u32, wearer: Wearer) -> u32;
    fn trigger_item_durability(&mut self, stack: &ItemStack, damage: i32);
    fn apply_custom_damage_effect(
        &self,
        slot: usize,
        attacker: mod_api::EntityRef,
        victim: mod_api::EntityRef,
        weapon: &mod_api::ItemStack,
        level: u32,
        config: &Tag,
        value: f32,
    ) -> f32;
    fn can_mace_smash(&self, fall_distance: f64, fall_flying: bool) -> bool;
    fn mace_smash_damage(
        &mut self,
        held: &ItemStack,
        fall_distance: f64,
        ctx: &EffectContext<'_>,
    ) -> f32;
    fn damage_kind(&self, id: &str) -> DamageKind;
    fn play_audio(&mut self, sound: &str, at: Option<[f64; 3]>, volume: f32, pitch: f32);
    fn native_enchant_effect(
        &mut self,
        enchantment: &str,
        kind: &str,
        data: &Tag,
        level: u32,
        victim: u32,
    );
    fn native_enchant_effect_v2(&mut self, call: mod_api::__private::EnchantEffectV2Call<'_>);
    fn mob_effect_id(&self, raw: &str) -> Option<&'static str>;
    fn add_player_effect_by(
        &mut self,
        effect: horizon_client::effects::EffectInstance,
        cause: &str,
    );
    fn on_mob_effect_added(&mut self, id: &str, entity: i32, amplifier: i32, ticks: i32, new: bool);
    fn spawn_lightning_bolt(&mut self, at: [f64; 3], cause: Option<Option<u32>>);
    fn level_sound_from_effect<'a>(&self, effect: &'a Value, level: u32) -> Option<&'a str>;
    fn sample_float_provider(&mut self, value: &Value) -> Option<f32>;
    fn damage_held(&mut self, amount: u32);
    fn trigger_wind_burst(&mut self, feet: [f64; 3], radius: f32, knockback: f32, attributed: bool);
    fn dragon_thorns(&mut self, attacker: u32, min: f32, max: f32);
    fn hurt_mob_by_player_thorns(
        &mut self,
        index: usize,
        damage: f32,
        source: Damage,
        attacker: u32,
    );
    fn damage_player_equipment(&mut self, slot: mod_api::EquipmentSlot, amount: i32);
    fn dragon_effect_random(&mut self, id: u32) -> Option<f32>;
    fn mob_hits_player_caused(
        &mut self,
        damage: f32,
        from: [f64; 3],
        kind: &str,
        wearer: Option<u32>,
    );
    fn mob_hits_mob(&mut self, id: u32, damage: f32, source: Damage);
    fn lan_entity_event(&mut self, id: i32, event: i8, at: [f64; 3]);
    fn native_xp_repair_ratio(
        &self,
        player: u128,
        stack: &ItemStack,
        experience: u32,
        ratio: &mut f32,
    );
    fn native_player_item_mend(
        &mut self,
        player: u128,
        item: &str,
        repair: &mut u32,
        experience: &mut u32,
    );
    fn native_living_equipment_change(
        &mut self,
        id: u32,
        kind: &str,
        slot: &str,
        from: Option<&ItemStack>,
        to: Option<&ItemStack>,
    );
    fn stand_soul_speed(&mut self, index: usize, changed: [bool; 8], run: [bool; 8]);
    fn is_unobstructed(&mut self, pos: BlockPos, placed: BlockStateId) -> bool;
    fn level_set(&mut self, pos: [i32; 3], state: BlockStateId) -> bool;
    fn post_block_game_event(
        &mut self,
        event: &'static str,
        pos: [i32; 3],
        who: Option<Who>,
        state: Option<BlockStateId>,
    );
    fn lan_acting(&self) -> Option<u32>;
    fn has_active_dragon_with_id(&self, id: u32) -> bool;
    fn stack_to_api(&self, stack: &ItemStack) -> Option<mod_api::ItemStack>;
}

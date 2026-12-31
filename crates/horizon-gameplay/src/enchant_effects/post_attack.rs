//! Post-attack, projectile hit-block, piercing attack, and mob effect
//! enchantment dispatch.

use super::{
    EnchantEffectsHost, HitSource, MobWeapon, canonical_entity_id, look_impulse, weapon_post_attack,
};
use horizon_client::{
    enchant::{EffectContext, level_value},
    items::ItemStack,
    mobs::Who,
    random_source,
};
use horizon_core::{geometry::Vec3, nbt::Tag, position::BlockPos, random::RandomSource};
use serde_json::Value;
use std::sync::Arc;

/// `EnchantmentHelper.doPostAttackEffectsWithItemSource` after a successful
/// melee hit (`Player.itemAttackInteraction`, the sweep's
/// `doPostAttackEffects`): the victim's equipment first (Thorns), then the
/// attacker's weapon on the victim (fire aspect, bane of arthropods, custom
/// post-attack effects, and wind burst).
pub fn post_attack<H: EnchantEffectsHost + ?Sized>(
    h: &mut H,
    mob: usize,
    weapon: Option<&ItemStack>,
    damage_type: &str,
) {
    if let Some(id) = h.mobs().get(mob).map(|m| m.id) {
        super::retaliation::mob_post_attack(
            h,
            id,
            Some(Who::Player),
            Some("minecraft:player"),
            Some(damage_type),
        );
    }
    let Some(held) = weapon.cloned().or_else(|| h.held().cloned()) else {
        return;
    };
    let Some(id) = h.mobs().get(mob).map(|m| m.id) else {
        return;
    };
    item_post_attack(
        h,
        &held,
        Who::Mob(id),
        Some(Who::Player),
        "minecraft:player",
        damage_type,
        true,
    );
}

/// `EnchantmentHelper.doPostAttackEffectsWithItemSourceOnBreak`'s
/// attacker loop for one weapon `stack`.
pub fn item_post_attack<H: EnchantEffectsHost + ?Sized>(
    h: &mut H,
    stack: &ItemStack,
    victim: Who,
    attacker: Option<Who>,
    direct: &str,
    damage_type: &str,
    bursts: bool,
) {
    let source = HitSource {
        direct: Some(direct),
        direct_motion: h
            .player()
            .filter(|_| direct == "minecraft:player")
            .map(|p| (p.fall_distance, p.fall_flying || p.flying)),
        ..Default::default()
    };
    item_post_attack_from(h, stack, victim, attacker, source, damage_type, bursts);
}

/// [`item_post_attack`] for a caller that knows the entities themselves and may have no
/// direct one. A None `is_direct` compares the types.
pub fn item_post_attack_from<H: EnchantEffectsHost + ?Sized>(
    h: &mut H,
    stack: &ItemStack,
    victim: Who,
    attacker: Option<Who>,
    source: HitSource<'_>,
    damage_type: &str,
    bursts: bool,
) {
    let direct = source.direct;
    let Who::Mob(victim_id) = victim else {
        return;
    };
    let Some(mob) = h.mobs().iter().position(|m| m.id == victim_id) else {
        return;
    };
    let kind = canonical_entity_id(&h.mobs()[mob].kind.id).into_owned();
    let origin = Some([
        h.mobs()[mob].position.x,
        h.mobs()[mob].position.y,
        h.mobs()[mob].position.z,
    ]);
    let place = h.hit_place(origin);
    let levels = stack.all_enchantments();
    let attacker_kind = match attacker {
        Some(Who::Player) => Some("minecraft:player".to_owned()),
        Some(Who::Mob(id)) => h
            .mobs()
            .iter()
            .find(|m| m.id == id && !m.removed)
            .map(|m| canonical_entity_id(&m.kind.id).into_owned())
            .or_else(|| {
                h.has_dragon(id)
                    .then(|| "minecraft:ender_dragon".to_owned())
            })
            // An owner that no longer resolves: the direct entity is
            // the causing one, as for an ownerless trident below.
            .or_else(|| direct.map(str::to_owned)),
        // No resolved attacker: vanilla builds the source with the
        // direct entity as its own causing entity, so it is direct.
        None => direct.map(str::to_owned),
    };
    let is_direct = source
        .is_direct
        .unwrap_or_else(|| attacker_kind.as_deref() == direct);
    let mut random = h.world_random_clone();
    let ctx = EffectContext {
        place: Some(&place),
        this_motion: source.victim_motion,
        attacker_motion: source.attacker_motion,
        direct_motion: source.direct_motion,
        this: Some(&kind),
        attacker: attacker_kind.as_deref(),
        direct_attacker: direct,
        is_direct,
        damage_type: Some(damage_type),
        items: Some(h.world_items()),
        // `Enchantment.damageContext`: ORIGIN is the victim's position.
        origin,
        ..Default::default()
    };
    // minecraft:post_attack effects of the attacker's weapon on the victim:
    // ignite (fire aspect), apply_mob_effect (bane of arthropods), and mod-owned kinds.
    let out = weapon_post_attack(h.world_enchantments(), &levels, &ctx, &mut random, true);
    h.set_world_random(random);
    if out.ignite > 0.0
        && let Some(m) = h.mob_mut(mob)
        && !m.kind.flags.fire_immune
    {
        m.ignite_for_ticks((out.ignite * 20.0) as i32);
    }
    for (effect, level) in out.mob_effects {
        apply_mob_effect(h, mob, &effect, level);
    }
    if matches!(attacker, Some(Who::Player)) {
        for (id, kind_of, data, level) in &out.hook_calls {
            h.native_enchant_effect(id, kind_of, data, *level, victim_id);
        }
        if !out.hook_calls.is_empty()
            && let Some(epoch) = h.native_lifecycle_epoch()
            && let Some(weapon) = h.stack_to_api(stack)
        {
            let attacker = mod_api::EntityRef::new(epoch, h.own_entity_id() as u32);
            let victim = mod_api::EntityRef::new(epoch, victim_id);
            for (id, kind_of, data, level) in out.hook_calls {
                h.native_enchant_effect_v2(mod_api::__private::EnchantEffectV2Call {
                    enchantment: &id,
                    kind: &kind_of,
                    data: &data,
                    level,
                    attacker,
                    victim,
                    weapon: &weapon,
                });
            }
        }
    }
    if bursts {
        let origin = h
            .mobs()
            .get(mob)
            .map(|m| [m.position.x, m.position.y, m.position.z]);
        // A native effect may have moved the victim since the hit.
        let place = if place.origin == origin {
            place
        } else {
            h.hit_place(origin)
        };
        super::retaliation::post_attack_bursts_from(
            h,
            stack,
            &kind,
            &place,
            attacker_kind.as_deref(),
            HitSource {
                is_direct: Some(is_direct),
                ..source
            },
        );
    }
}

/// `EnchantmentHelper.doPostAttackEffectsWithItemSource`'s attacker loop
/// for a projectile's hit.
pub fn projectile_weapon_post_attack<H: EnchantEffectsHost + ?Sized>(
    h: &mut H,
    owner: Option<Who>,
    weapon: &ItemStack,
    victim: Who,
    direct: &str,
    damage_type: &str,
) {
    let ownerless_trident_player_hit =
        matches!(victim, Who::Player) && direct == "minecraft:trident";
    let attacker_kind = match owner {
        Some(Who::Player) => Some("minecraft:player".to_owned()),
        Some(Who::Mob(id)) => h
            .mobs()
            .iter()
            .find(|m| m.id == id && !m.removed)
            .map(|m| m.kind.id.clone())
            .or_else(|| {
                (ownerless_trident_player_hit && h.has_active_dragon_with_id(id))
                    .then(|| "minecraft:ender_dragon".to_owned())
            }),
        None => None,
    }
    .or_else(|| ownerless_trident_player_hit.then(|| direct.to_owned()));
    let Some(attacker_kind) = attacker_kind else {
        return;
    };
    let (victim_index, victim_kind) = match victim {
        Who::Mob(id) => match h.mob_index_find(id) {
            Some(i) => (Some(i), Some(h.mobs()[i].kind.id.clone())),
            None => (None, None),
        },
        Who::Player => (None, Some("minecraft:player".to_owned())),
    };
    let Some(victim_kind) = victim_kind else {
        return;
    };
    let origin = match victim_index {
        Some(i) => h
            .mobs()
            .get(i)
            .map(|m| [m.position.x, m.position.y, m.position.z]),
        None => h
            .player()
            .map(|p| [p.position.x, p.position.y, p.position.z]),
    };
    let place = h.hit_place(origin);
    let mut ignite = 0.0f32;
    let mut mob_effects = Vec::new();
    let mut hook_calls: Vec<(String, String, Arc<Tag>, u32)> = Vec::new();
    let mut random = h.world_random_clone();
    {
        let ctx = EffectContext {
            place: Some(&place),
            this: Some(&victim_kind),
            attacker: Some(&attacker_kind),
            direct_attacker: Some(direct),
            is_direct: attacker_kind == direct,
            damage_type: Some(damage_type),
            items: Some(h.world_items()),
            origin,
            ..Default::default()
        };
        let enchantments = h.world_enchantments();
        for (id, level) in weapon.all_enchantments().iter() {
            let Some(def) = enchantments.get(id) else {
                continue;
            };
            for (effect_index, effect) in def.effects["minecraft:post_attack"]
                .as_array()
                .into_iter()
                .flatten()
                .enumerate()
            {
                if effect["enchanted"] != "attacker" || effect["affected"] != "victim" {
                    continue;
                }
                let mut leaves: Vec<Value> = Vec::new();
                let mut pending = vec![effect["effect"].clone()];
                while let Some(e) = pending.pop() {
                    let is_all_of = e["type"].as_str().is_some_and(|t| {
                        t.trim_start_matches("minecraft:") == "all_of"
                            && (!t.contains(':') || t.starts_with("minecraft:"))
                    });
                    if is_all_of {
                        let mut children: Vec<Value> = e["effects"]
                            .as_array()
                            .into_iter()
                            .flatten()
                            .cloned()
                            .collect();
                        children.reverse();
                        pending.extend(children);
                    } else {
                        leaves.push(e);
                    }
                }
                let mut supported: Vec<(Value, String, bool)> = Vec::new();
                for e in leaves {
                    let kind_of = match e["type"].as_str() {
                        Some(k) if k.contains(':') => k.to_owned(),
                        Some(k) => format!("minecraft:{k}"),
                        None => continue,
                    };
                    let own = !kind_of.starts_with("minecraft:");
                    if !own
                        && !matches!(&*kind_of, "minecraft:ignite" | "minecraft:apply_mob_effect")
                    {
                        continue;
                    }
                    supported.push((e, kind_of, own));
                }
                if supported.is_empty() {
                    continue;
                }
                let ok = effect
                    .get("requirements")
                    .is_none_or(|r| enchantments.condition(r, *level, &ctx, &mut random));
                if !ok {
                    continue;
                }
                for (e, kind_of, own) in supported {
                    if own {
                        if let Some(data) = def.native_post_attack.get(&effect_index) {
                            hook_calls.push((id.to_string(), kind_of, data.clone(), *level));
                        }
                    } else if kind_of == "minecraft:ignite" {
                        ignite = ignite.max(level_value(&e["duration"], *level));
                    } else {
                        mob_effects.push((e, *level));
                    }
                }
            }
        }
    }
    h.set_world_random(random);
    if ignite > 0.0 {
        match (victim, victim_index) {
            (Who::Mob(_), Some(i)) => {
                if !h.mobs()[i].kind.flags.fire_immune
                    && let Some(m) = h.mob_mut(i)
                {
                    m.ignite_for_ticks((ignite * 20.0) as i32);
                }
            }
            (Who::Player, _) => {
                let creative = h.is_creative();
                if let Some(p) = h.player_mut()
                    && !creative
                {
                    let _ = p.ignite_for_ticks((ignite * 20.0) as i32);
                }
            }
            _ => {}
        }
    }
    for (effect, level) in &mob_effects {
        match (victim, victim_index) {
            (Who::Mob(_), Some(i)) => apply_mob_effect(h, i, effect, *level),
            (Who::Player, _) => apply_player_mob_effect(h, effect, *level),
            _ => {}
        }
    }
    if let Who::Mob(victim_id) = victim {
        for (eid, kind_of, data, level) in hook_calls {
            h.native_enchant_effect(&eid, &kind_of, &data, level, victim_id);
        }
    }
}

/// `ApplyMobEffect.apply` on the host player: one of `to_apply` picked
/// and timed from the player's own random (`ApplyMobEffect` rolls on the
/// affected entity), as `apply_mob_effect` does for a mob.
pub fn apply_player_mob_effect<H: EnchantEffectsHost + ?Sized>(
    h: &mut H,
    effect: &Value,
    level: u32,
) {
    let ids: Vec<&str> = match &effect["to_apply"] {
        Value::String(id) => vec![id.as_str()],
        Value::Array(list) => list.iter().filter_map(|v| v.as_str()).collect(),
        _ => Vec::new(),
    };
    if ids.is_empty() || h.player().is_none() {
        return;
    }
    let pick = random_source::entity()
        .next_int_bound(ids.len() as i32)
        .unwrap_or(0) as usize;
    let between = |min: &str, max: &str| {
        let (lo, hi) = (
            level_value(&effect[min], level),
            level_value(&effect[max], level),
        );
        random_source::entity().next_float() * (hi - lo) + lo
    };
    let ticks = (between("min_duration", "max_duration") * 20.0).round() as i32;
    let amplifier = (between("min_amplifier", "max_amplifier").round() as i32).max(0);
    if let Some(id) = h.mob_effect_id(ids[pick]) {
        let id = id.strip_prefix("minecraft:").unwrap_or(id);
        h.add_player_effect_by(
            horizon_client::effects::EffectInstance::new(id, ticks, amplifier),
            "unknown",
        );
    }
}

/// `AbstractArrow.hitBlockEnchantmentEffects`: the firing weapon's
/// `minecraft:hit_block` effects where its projectile stuck in a block.
pub fn hit_block_enchantment_effects<H: EnchantEffectsHost + ?Sized>(
    h: &mut H,
    weapon: &ItemStack,
    pos: BlockPos,
    location: Vec3,
    projectile: &str,
    owner: Option<Who>,
    guest: Option<u32>,
) {
    let edge = f64::from(1.0e-5f32);
    let clamp =
        |v: f64, origin: i32| v.clamp(f64::from(origin) + edge, f64::from(origin) + 1.0 - edge);
    let at = [
        clamp(location.x, pos.x),
        clamp(location.y, pos.y),
        clamp(location.z, pos.z),
    ];
    let place = h.hit_place(Some(at));
    let mut run = Vec::new();
    let mut random = h.world_random_clone();
    {
        let ctx = EffectContext {
            this: Some(projectile),
            items: Some(h.world_items()),
            origin: Some(at),
            place: Some(&place),
            ..Default::default()
        };
        let enchantments = h.world_enchantments();
        for (id, level) in weapon.all_enchantments().iter() {
            let Some(def) = enchantments.get(id) else {
                continue;
            };
            for effect in def.effects["minecraft:hit_block"]
                .as_array()
                .into_iter()
                .flatten()
            {
                let ok = effect
                    .get("requirements")
                    .is_none_or(|r| enchantments.condition(r, *level, &ctx, &mut random));
                if ok {
                    run.push((effect["effect"].clone(), *level));
                }
            }
        }
    }
    h.set_world_random(random);
    let cause = (owner == Some(Who::Player)).then_some(guest);
    for (effect, level) in &run {
        apply_hit_block_effect(h, effect, *level, at, cause);
    }
}

/// One `minecraft:hit_block` effect at the block its projectile hit.
pub fn apply_hit_block_effect<H: EnchantEffectsHost + ?Sized>(
    h: &mut H,
    effect: &Value,
    level: u32,
    at: [f64; 3],
    cause: Option<Option<u32>>,
) {
    match effect["type"]
        .as_str()
        .map(|t| t.trim_start_matches("minecraft:"))
    {
        Some("all_of") => {
            for e in effect["effects"].as_array().into_iter().flatten() {
                apply_hit_block_effect(h, e, level, at, cause);
            }
        }
        Some("summon_entity") if effect["entity"] == "minecraft:lightning_bolt" => {
            h.spawn_lightning_bolt(at, cause);
        }
        Some("play_sound") => {
            let Some(sound) = h.level_sound_from_effect(effect, level).map(str::to_owned) else {
                return;
            };
            let volume = if effect["volume"].is_null() {
                1.0
            } else {
                match h.sample_float_provider(&effect["volume"]) {
                    Some(v) => v,
                    None => return,
                }
            };
            let pitch = if effect["pitch"].is_null() {
                1.0
            } else {
                match h.sample_float_provider(&effect["pitch"]) {
                    Some(p) => p,
                    None => return,
                }
            };
            h.play_audio(&sound, Some(at), volume, pitch);
        }
        _ => {}
    }
}

/// Dispatches custom `minecraft:post_attack` enchantment entries on
/// `weapon` for a landed melee hit (`attacker` -> `victim`) judged against
/// `damage_type`.
pub fn dispatch_weapon_post_attack<H: EnchantEffectsHost + ?Sized>(
    h: &mut H,
    weapon: &ItemStack,
    attacker_id: u32,
    attacker_kind: &str,
    victim_id: u32,
    victim_kind: &str,
    victim_origin: Option<[f64; 3]>,
    damage_type: &str,
    captured_motion: Option<(f64, bool)>,
) {
    if !h.world_enchantments().has_native_post_attack() {
        return;
    }
    let Some(epoch) = h.native_lifecycle_epoch() else {
        return;
    };
    let levels = weapon.all_enchantments();
    if levels.is_empty() {
        return;
    }
    let place = h.hit_place(victim_origin);
    let direct_motion = captured_motion.or_else(|| {
        if attacker_kind == "minecraft:player" {
            h.player()
                .map(|p| (p.fall_distance, p.fall_flying || p.flying))
        } else {
            h.mobs()
                .iter()
                .find(|m| m.id == attacker_id)
                .map(|m| (m.fall_distance, m.extra.fall_flying))
        }
    });
    let mut random = h.world_random_clone();
    let ctx = EffectContext {
        place: Some(&place),
        direct_motion,
        this: Some(victim_kind),
        attacker: Some(attacker_kind),
        direct_attacker: Some(attacker_kind),
        is_direct: true,
        damage_type: Some(damage_type),
        items: Some(h.world_items()),
        origin: victim_origin,
        ..Default::default()
    };
    let out = weapon_post_attack(h.world_enchantments(), &levels, &ctx, &mut random, false);
    h.set_world_random(random);
    if out.hook_calls.is_empty() {
        return;
    }
    let Some(weapon) = h.stack_to_api(weapon) else {
        return;
    };
    let attacker = mod_api::EntityRef::new(epoch, attacker_id);
    let victim = mod_api::EntityRef::new(epoch, victim_id);
    for (id, kind_of, data, level) in out.hook_calls {
        h.native_enchant_effect_v2(mod_api::__private::EnchantEffectV2Call {
            enchantment: &id,
            kind: &kind_of,
            data: &data,
            level,
            attacker,
            victim,
            weapon: &weapon,
        });
    }
}

/// Capture the resolved weapon before retaliation can consume it.
pub fn mob_weapon_snapshot<H: EnchantEffectsHost + ?Sized>(h: &H, id: u32) -> Option<MobWeapon> {
    if !h.world_enchantments().has_native_post_attack() {
        return None;
    }
    let mob = h.mobs().iter().find(|mob| mob.id == id)?;
    let stack =
        horizon_client::mobs::finalize::item_stack(mob, horizon_items::equipment::MAINHAND)?;
    Some(MobWeapon {
        id,
        kind: canonical_entity_id(&mob.kind.id).into_owned(),
        stack,
        motion: (mob.fall_distance, mob.extra.fall_flying),
    })
}

pub fn mob_weapon_post_attack_on_mob<H: EnchantEffectsHost + ?Sized>(
    h: &mut H,
    attacker: MobWeapon,
    victim_id: u32,
    damage_type: &str,
) {
    let Some((victim_kind, origin)) = h.mobs().iter().find(|m| m.id == victim_id).map(|m| {
        (
            canonical_entity_id(&m.kind.id).into_owned(),
            Some([m.position.x, m.position.y, m.position.z]),
        )
    }) else {
        return;
    };
    dispatch_weapon_post_attack(
        h,
        &attacker.stack,
        attacker.id,
        &attacker.kind,
        victim_id,
        &victim_kind,
        origin,
        damage_type,
        Some(attacker.motion),
    );
}

pub fn mob_weapon_post_attack_on_player<H: EnchantEffectsHost + ?Sized>(
    h: &mut H,
    attacker: MobWeapon,
    damage_type: &str,
) {
    let victim_id = h.own_entity_id() as u32;
    let origin = h
        .player()
        .map(|p| [p.position.x, p.position.y, p.position.z]);
    dispatch_weapon_post_attack(
        h,
        &attacker.stack,
        attacker.id,
        &attacker.kind,
        victim_id,
        "minecraft:player",
        origin,
        damage_type,
        Some(attacker.motion),
    );
}

/// `EnchantmentHelper.doPostPiercingAttackEffects`: the
/// `minecraft:post_piercing_attack` effects of the weapon in hand after a
/// jab (Lunge's dash).
pub fn post_piercing_attack<H: EnchantEffectsHost + ?Sized>(h: &mut H) {
    let Some(held) = h.held().cloned() else {
        return;
    };
    let mut effects = Vec::new();
    for (id, level) in held.all_enchantments().iter() {
        let Some(def) = h.res_enchantments().get(id) else {
            continue;
        };
        for entry in def.effects["minecraft:post_piercing_attack"]
            .as_array()
            .into_iter()
            .flatten()
        {
            effects.push((*level, entry["effect"].clone()));
        }
    }
    let Some(p) = h.player() else {
        return;
    };
    if effects.is_empty()
        || h.is_riding()
        || p.fall_flying
        || p.fluids.was_touching_water
        || !(h.is_creative() || p.health.food.food >= 7)
    {
        return;
    }
    for (level, effect) in effects {
        apply_piercing_effect(h, &effect, level);
    }
}

/// One `post_piercing_attack` effect on the player: `AllOf`,
/// `ChangeItemDamage`, `ApplyExhaustion`, `ApplyEntityImpulse` and
/// `PlaySoundEffect`.
pub fn apply_piercing_effect<H: EnchantEffectsHost + ?Sized>(
    h: &mut H,
    effect: &serde_json::Value,
    level: u32,
) {
    let amount = || level_value(&effect["amount"], level);
    match effect["type"].as_str() {
        Some("minecraft:all_of") => {
            for e in effect["effects"].as_array().into_iter().flatten() {
                apply_piercing_effect(h, e, level);
            }
        }
        Some("minecraft:change_item_damage") => h.damage_held(amount() as u32),
        Some("minecraft:apply_exhaustion") => {
            if let Some(p) = h.player_mut() {
                p.cause_food_exhaustion(amount());
            }
        }
        Some("minecraft:apply_impulse") => {
            let (yaw, pitch) = h.yaw_pitch();
            let impulse = look_impulse(effect, level, yaw, pitch);
            if let Some(p) = h.player_mut() {
                p.velocity = p.velocity.add_vector(impulse);
            }
        }
        Some("minecraft:play_sound") => {
            let sounds: Vec<&str> = match &effect["sound"] {
                serde_json::Value::Array(list) => list.iter().filter_map(|s| s.as_str()).collect(),
                one => one.as_str().into_iter().collect(),
            };
            let index = (level as usize).saturating_sub(1);
            if let Some(sound) = sounds.get(index.min(sounds.len().saturating_sub(1))) {
                let float = |key: &str| effect[key].as_f64().unwrap_or(1.0) as f32;
                let at = h
                    .player()
                    .map(|p| [p.position.x, p.position.y, p.position.z]);
                h.play_audio(sound, at, float("volume"), float("pitch"));
            }
        }
        _ => {}
    }
}

/// `ApplyMobEffect.apply`: one of `to_apply` (a single id or a list) for a
/// random duration and amplifier between the level-based bounds.
pub fn apply_mob_effect<H: EnchantEffectsHost + ?Sized>(
    h: &mut H,
    mob: usize,
    effect: &serde_json::Value,
    level: u32,
) {
    let ids: Vec<&str> = match &effect["to_apply"] {
        serde_json::Value::String(id) => vec![id.as_str()],
        serde_json::Value::Array(list) => list.iter().filter_map(|v| v.as_str()).collect(),
        _ => Vec::new(),
    };
    if ids.is_empty() {
        return;
    }
    let Some((picked_raw, ticks, amplifier)) = h.mob_mut(mob).map(|m| {
        let pick = m.random.next_int_bound(ids.len() as i32).unwrap_or(0) as usize;
        let mut between = |min: &str, max: &str| {
            let (lo, hi) = (
                level_value(&effect[min], level),
                level_value(&effect[max], level),
            );
            m.random.next_float() * (hi - lo) + lo
        };
        let ticks = (between("min_duration", "max_duration") * 20.0).round() as i32;
        let amplifier = (between("min_amplifier", "max_amplifier").round() as i32).max(0);
        (ids[pick], ticks, amplifier)
    }) else {
        return;
    };
    if let Some(id) = h.mob_effect_id(picked_raw) {
        let (new, entity) = {
            let Some(m) = h.mob_mut(mob) else {
                return;
            };
            let res = (!m.has_effect(id), m.id as i32);
            m.add_effect(id, ticks, amplifier);
            res
        };
        h.on_mob_effect_added(id, entity, amplifier, ticks, new);
    }
}

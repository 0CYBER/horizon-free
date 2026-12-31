//! Retaliation (Thorns), wind bursts, spear stab post-attack, and worn
//! equipment durability wear.

use super::{EnchantEffectsHost, HitSource, MOB_SLOTS, PLAYER_SLOTS, PlayerSlot, Wearer};
use horizon_client::{
    enchant::{EffectContext, level_value},
    items::ItemStack,
    mobs::{Damage, DamageKind, Who},
    random_source,
};
use horizon_core::random::RandomSource;
use horizon_world::loot::LootPlace;
use serde_json::Value;

/// `minecraft:post_attack` explode effects on the attacker (wind burst):
/// a burst at the player's feet that only knocks back and triggers
/// blocks (`ExplodeEffect` with `block_interaction: trigger`).
pub fn post_attack_bursts<H: EnchantEffectsHost + ?Sized>(
    h: &mut H,
    held: &ItemStack,
    victim: &str,
    origin: Option<[f64; 3]>,
    attacker: Option<&str>,
    direct: &str,
) {
    let source = HitSource {
        direct: Some(direct),
        // EntityFlagsPredicate.isFlying: gliding or flying.
        direct_motion: h
            .player()
            .map(|p| (p.fall_distance, p.fall_flying || p.flying)),
        ..Default::default()
    };
    let place = h.hit_place(origin);
    post_attack_bursts_from(h, held, victim, &place, attacker, source);
}

/// [`post_attack_bursts`] for a hit whose source is already known.
pub fn post_attack_bursts_from<H: EnchantEffectsHost + ?Sized>(
    h: &mut H,
    held: &ItemStack,
    victim: &str,
    place: &LootPlace,
    attacker: Option<&str>,
    source: HitSource<'_>,
) {
    let Some(feet) = h
        .player()
        .map(|p| [p.position.x, p.position.y, p.position.z])
    else {
        return;
    };
    let mut bursts = Vec::new();
    let mut random = h.world_random_clone();
    {
        let ctx = EffectContext {
            this: Some(victim),
            attacker,
            direct_attacker: source.direct,
            is_direct: source
                .is_direct
                .unwrap_or_else(|| attacker == source.direct),
            items: Some(h.world_items()),
            this_motion: source.victim_motion,
            attacker_motion: source.attacker_motion,
            direct_motion: source.direct_motion,
            // `Enchantment.damageContext`: ORIGIN is the victim's position.
            origin: place.origin,
            place: Some(place),
            ..Default::default()
        };
        let enchantments = h.world_enchantments();
        for (id, level) in held.all_enchantments().iter() {
            let Some(def) = enchantments.get(id) else {
                continue;
            };
            for effect in def.effects["minecraft:post_attack"]
                .as_array()
                .into_iter()
                .flatten()
            {
                let e = &effect["effect"];
                if effect["enchanted"] != "attacker"
                    || effect["affected"] != "attacker"
                    || e["type"] != "minecraft:explode"
                    || e["block_interaction"] != "trigger"
                {
                    continue;
                }
                let ok = effect
                    .get("requirements")
                    .is_none_or(|r| enchantments.condition(r, *level, &ctx, &mut random));
                if !ok {
                    continue;
                }
                let radius = level_value(&e["radius"], *level).max(0.0);
                // ExplosionDamageCalculator.getKnockbackMultiplier: 1 unless given.
                let knockback = if e["knockback_multiplier"].is_null() {
                    1.0
                } else {
                    level_value(&e["knockback_multiplier"], *level)
                };
                // ExplodeEffect.attribute_to_user: the wielder is the source.
                bursts.push((radius, knockback, e["attribute_to_user"] == true));
            }
        }
    }
    h.set_world_random(random);
    for (radius, knockback, attributed) in bursts {
        h.trigger_wind_burst(feet, radius, knockback, attributed);
    }
}

/// `EnchantmentHelper.doPostAttackEffects`' `VICTIM` loop after the mob
/// `attacker` hurt the player: Thorns on what the player holds or wears
/// hurts the mob by `thorns` damage the player caused.
pub fn thorns<H: EnchantEffectsHost + ?Sized>(h: &mut H, attacker: u32) {
    player_thorns(h, |g, min, max| {
        // DamageEntity: Mth.randomBetween from the hurt entity's own random.
        let Some(index) = g.mob_index_find(attacker) else {
            g.dragon_thorns(attacker, min, max);
            return;
        };
        let Some(damage) = g
            .mob_mut(index)
            .map(|m| m.random.next_float() * (max - min) + min)
        else {
            return;
        };
        let Some(from) = g
            .player()
            .map(|p| [p.position.x, p.position.y, p.position.z])
        else {
            return;
        };
        let source = Damage {
            kind: DamageKind::Thorns,
            attacker: Some(Who::Player),
            from: Some(from),
            attacker_species: None,
            direct: true,
            direct_on_fire: false,
        };
        g.hurt_mob_by_player_thorns(index, damage, source, attacker);
    });
}

/// The victim's side of thorns when another player hit this one: the
/// damage each piece deals that player, rolled from the attacker's own
/// random (a player's, which no level draw shares).
pub fn thorns_damage<H: EnchantEffectsHost + ?Sized>(h: &mut H) -> Vec<f32> {
    let mut hits = Vec::new();
    player_thorns(h, |_, min, max| {
        hits.push(random_source::entity().next_float() * (max - min) + min);
    });
    hits
}

/// `EnchantmentHelper.runIterationOnEquipment` over the player's hands and
/// armor, in `EquipmentSlot` order, running `Enchantment.doPostAttack` for
/// the `minecraft:post_attack` effects with `enchanted: victim` and
/// `affected: attacker` (Thorns).
pub fn player_thorns<H: EnchantEffectsHost + ?Sized>(
    h: &mut H,
    mut hit: impl FnMut(&mut H, f32, f32),
) {
    let origin = h
        .player()
        .map(|p| [p.position.x, p.position.y, p.position.z]);
    let mut place = None;
    for slot in PLAYER_SLOTS {
        let Some(stack) = h.player_slot(slot).clone() else {
            continue;
        };
        let mut effects = Vec::new();
        for (enchantment, level) in stack.enchantments() {
            let Some(def) = h.world_enchantments().get(enchantment) else {
                continue;
            };
            // Enchantment.matchingSlot
            let (name, hand) = (
                slot.name(),
                matches!(slot, PlayerSlot::Main | PlayerSlot::Off),
            );
            if !def.slots.iter().any(|s| {
                s == name || s == "any" || (s == "armor" && !hand) || (s == "hand" && hand)
            }) {
                continue;
            }
            for effect in def.effects["minecraft:post_attack"]
                .as_array()
                .into_iter()
                .flatten()
            {
                if effect["enchanted"] == "victim" && effect["affected"] == "attacker" {
                    effects.push((effect.clone(), *level));
                }
            }
        }
        for (effect, level) in effects {
            let place_ref = place.get_or_insert_with(|| h.hit_place(origin));
            let mut random = h.world_random_clone();
            let ctx = EffectContext {
                place: Some(place_ref),
                this: Some("minecraft:player"),
                items: Some(h.world_items()),
                origin,
                ..Default::default()
            };
            let ok = effect.get("requirements").is_none_or(|r| {
                h.world_enchantments()
                    .condition(r, level, &ctx, &mut random)
            });
            h.set_world_random(random);
            if ok {
                thorns_effect(h, &effect["effect"], level, slot, &mut hit);
            }
        }
    }
}

/// `AllOf.apply`, `DamageEntity.apply` and `ChangeItemDamage.apply` of one
/// Thorns-like effect of the piece in `slot`.
pub fn thorns_effect<H: EnchantEffectsHost + ?Sized>(
    h: &mut H,
    effect: &Value,
    level: u32,
    slot: PlayerSlot,
    hit: &mut impl FnMut(&mut H, f32, f32),
) {
    match effect["type"]
        .as_str()
        .map(|t| t.trim_start_matches("minecraft:"))
    {
        Some("all_of") => {
            for e in effect["effects"].as_array().into_iter().flatten() {
                thorns_effect(h, e, level, slot, hit);
            }
        }
        Some("damage_entity") => {
            let min = level_value(&effect["min_damage"], level);
            let max = level_value(&effect["max_damage"], level);
            hit(h, min, max);
        }
        Some("change_item_damage") => {
            let amount = level_value(&effect["amount"], level) as u32;
            wear_player_piece(h, slot, amount);
        }
        _ => {}
    }
}

/// `EnchantmentHelper.doPostAttackEffects` of a mob's spear stab
/// (`LivingEntity.stabAttack`, only once its damage landed).
pub fn stab_post_attack<H: EnchantEffectsHost + ?Sized>(
    h: &mut H,
    attacker: u32,
    target: u32,
    damage_type: &'static str,
) {
    use horizon_client::mobs::finalize as f;
    let Some(victim_index) = h.mobs().iter().position(|m| m.id == target) else {
        return;
    };
    let (attacker_kind, held) = match h.mobs().iter().find(|m| m.id == attacker) {
        Some(m) => (m.kind.id.clone(), f::item_stack(m, f::MAINHAND)),
        None => return,
    };
    let Some(held) = held else { return };
    let (kind, origin) = {
        let victim_mob = &h.mobs()[victim_index];
        (
            victim_mob.kind.id.clone(),
            [
                victim_mob.position.x,
                victim_mob.position.y,
                victim_mob.position.z,
            ],
        )
    };
    let place = h.hit_place(Some(origin));
    let mut ignite = 0.0f32;
    let mut mob_effects = Vec::new();
    let mut random = h.world_random_clone();
    {
        let ctx = EffectContext {
            place: Some(&place),
            this: Some(&kind),
            attacker: Some(&attacker_kind),
            direct_attacker: Some(&attacker_kind),
            damage_type: Some(damage_type),
            is_direct: true,
            items: Some(h.world_items()),
            origin: Some(origin),
            ..Default::default()
        };
        let world_ench = h.world_enchantments();
        let res_ench = h.res_enchantments();
        for (id, level) in held.all_enchantments().iter() {
            let Some(def) = world_ench.get(id) else {
                continue;
            };
            for effect in def.effects["minecraft:post_attack"]
                .as_array()
                .into_iter()
                .flatten()
            {
                let e = &effect["effect"];
                if effect["enchanted"] != "attacker" || effect["affected"] != "victim" {
                    continue;
                }
                let kind_of = match e["type"].as_str() {
                    Some(k) if k.contains(':') => k.to_owned(),
                    Some(k) => format!("minecraft:{k}"),
                    None => continue,
                };
                if !matches!(&*kind_of, "minecraft:ignite" | "minecraft:apply_mob_effect") {
                    continue;
                }
                let ok = effect
                    .get("requirements")
                    .is_none_or(|r| res_ench.condition(r, *level, &ctx, &mut random));
                if !ok {
                    continue;
                }
                if kind_of == "minecraft:ignite" {
                    ignite = ignite.max(level_value(&e["duration"], *level));
                } else {
                    mob_effects.push((e.clone(), *level));
                }
            }
        }
    }
    h.set_world_random(random);
    if ignite > 0.0
        && let Some(m) = h.mob_mut(victim_index)
        && !m.kind.flags.fire_immune
    {
        m.ignite_for_ticks((ignite * 20.0) as i32);
    }
    for (effect, level) in mob_effects {
        super::post_attack::apply_mob_effect(h, victim_index, &effect, level);
    }
}

/// `ItemStack.hurtAndBreak` for what the player has in `slot`.
pub fn wear_player_piece<H: EnchantEffectsHost + ?Sized>(h: &mut H, slot: PlayerSlot, amount: u32) {
    h.damage_player_equipment(slot.equipment_slot(), amount.min(i32::MAX as u32) as i32);
}

/// `EnchantmentHelper.doPostAttackEffectsWithItemSource`'s victim loop:
/// each equipment slot's chance, damage from the attacker's random, then wear.
pub fn mob_post_attack<H: EnchantEffectsHost + ?Sized>(
    h: &mut H,
    target: u32,
    attacker: Option<Who>,
    direct: Option<&str>,
    damage_type: Option<&str>,
) {
    let source = HitSource {
        direct,
        ..Default::default()
    };
    mob_post_attack_from(h, target, attacker, source, damage_type);
}

/// [`mob_post_attack`] for a caller that knows the entities themselves.
pub fn mob_post_attack_from<H: EnchantEffectsHost + ?Sized>(
    h: &mut H,
    target: u32,
    attacker: Option<Who>,
    source: HitSource<'_>,
    damage_type: Option<&str>,
) {
    let attacker_kind = match attacker {
        Some(Who::Player) => h.player().map(|_| "minecraft:player".to_owned()),
        Some(Who::Mob(id)) => h
            .mobs()
            .iter()
            .find(|m| m.id == id && !m.removed)
            .map(|m| m.kind.id.clone())
            .or_else(|| {
                h.has_dragon(id)
                    .then(|| "minecraft:ender_dragon".to_owned())
            }),
        None => None,
    };
    let attacker = attacker.filter(|_| attacker_kind.is_some());
    let (direct, is_direct) = match source.is_direct {
        Some(is_direct) => (source.direct, is_direct),
        None => {
            let direct = source.direct.or(attacker_kind.as_deref());
            let same = direct.is_some() && direct == attacker_kind.as_deref();
            (direct, same)
        }
    };
    use horizon_client::mobs::finalize as f;
    let Some((id, kind, origin)) = h.mobs().iter().find(|m| m.id == target).map(|m| {
        (
            m.id,
            m.kind.id.clone(),
            Some([m.position.x, m.position.y, m.position.z]),
        )
    }) else {
        return;
    };
    let mut place = None;
    for slot in [f::MAINHAND, f::OFFHAND, f::FEET, f::LEGS, f::CHEST, f::HEAD] {
        let Some(stack) = h
            .mobs()
            .iter()
            .find(|m| m.id == id)
            .and_then(|m| f::item_stack(m, slot))
        else {
            continue;
        };
        let name = MOB_SLOTS[slot];
        let hand = slot == f::MAINHAND || slot == f::OFFHAND;
        let mut effects = Vec::new();
        for (enchantment, level) in stack.enchantments() {
            let Some(def) = h.world_enchantments().get(enchantment) else {
                continue;
            };
            if !def.slots.iter().any(|s| {
                s == name || s == "any" || (s == "armor" && !hand) || (s == "hand" && hand)
            }) {
                continue;
            }
            for effect in def.effects["minecraft:post_attack"]
                .as_array()
                .into_iter()
                .flatten()
            {
                if effect["enchanted"] == "victim" {
                    effects.push((effect.clone(), *level));
                }
            }
        }
        for (effect, level) in effects {
            let place_ref = place.get_or_insert_with(|| h.hit_place(origin));
            let mut random = h.world_random_clone();
            let ctx = EffectContext {
                place: Some(place_ref),
                this: Some(&kind),
                attacker: attacker_kind.as_deref(),
                direct_attacker: direct,
                is_direct,
                this_motion: source.victim_motion,
                attacker_motion: source.attacker_motion,
                direct_motion: source.direct_motion,
                damage_type,
                items: Some(h.world_items()),
                origin,
                ..Default::default()
            };
            let ok = effect.get("requirements").is_none_or(|r| {
                h.world_enchantments()
                    .condition(r, level, &ctx, &mut random)
            });
            h.set_world_random(random);
            if ok
                && effect["affected"] == "attacker"
                && let Some(attacker) = attacker
            {
                victim_effect(h, &effect["effect"], level, id, slot, attacker);
            }
        }
    }
}

/// `DamageEntity.apply`, `ChangeItemDamage.apply` (on the piece) and
/// `AllOf` for one `post_attack` effect of the piece the mob `wearer` has
/// in `slot`, on the entity that hit it.
pub fn victim_effect<H: EnchantEffectsHost + ?Sized>(
    h: &mut H,
    effect: &Value,
    level: u32,
    wearer: u32,
    slot: usize,
    attacker: Who,
) {
    match effect["type"]
        .as_str()
        .map(|t| t.trim_start_matches("minecraft:"))
    {
        Some("all_of") => {
            for e in effect["effects"].as_array().into_iter().flatten() {
                victim_effect(h, e, level, wearer, slot, attacker);
            }
        }
        Some("damage_entity") => {
            let min = level_value(&effect["min_damage"], level);
            let max = level_value(&effect["max_damage"], level);
            let random = match attacker {
                Who::Player => random_source::entity().next_float(),
                Who::Mob(id) => match h.mob_index_find(id) {
                    Some(index) => match h.mob_mut(index) {
                        Some(m) => m.random.next_float(),
                        None => return,
                    },
                    None => match h.dragon_effect_random(id) {
                        Some(random) => random,
                        None => return,
                    },
                },
            };
            let damage = random * (max - min) + min;
            let Some((from, species)) = h
                .mobs()
                .iter()
                .find(|m| m.id == wearer)
                .map(|m| ([m.position.x, m.position.y, m.position.z], m.species()))
            else {
                return;
            };
            let kind = effect["damage_type"].as_str().unwrap_or("minecraft:thorns");
            match attacker {
                Who::Player => {
                    h.mob_hits_player_caused(damage, from, kind, Some(wearer));
                }
                Who::Mob(id) => {
                    let source = Damage {
                        kind: h.damage_kind(kind),
                        attacker: Some(Who::Mob(wearer)),
                        from: Some(from),
                        attacker_species: Some(species),
                        direct: true,
                        direct_on_fire: false,
                    };
                    h.mob_hits_mob(id, damage, source);
                }
            }
        }
        Some("change_item_damage") => {
            let amount = level_value(&effect["amount"], level) as u32;
            wear_mob_piece(h, wearer, slot, amount);
        }
        _ => {}
    }
}

/// `ItemStack.hurtAndBreak` with no player for what the mob `id` has in
/// `slot`: Unbreaking takes its share from the level's random, and a
/// piece worn out leaves the slot with its break event.
pub fn wear_mob_piece<H: EnchantEffectsHost + ?Sized>(
    h: &mut H,
    id: u32,
    slot: usize,
    amount: u32,
) {
    use horizon_client::mobs::finalize as f;
    let Some((at, stack)) = h.mobs().iter().find(|m| m.id == id).and_then(|m| {
        let at = [m.position.x, m.position.y, m.position.z];
        let stack = f::item_stack(m, slot).filter(|s| {
            amount > 0 && horizon_client::stations::is_damageable(h.world_items(), s)
        })?;
        Some((at, stack))
    }) else {
        return;
    };
    let loss = super::combat_damage::durability_loss(h, &stack, amount, Wearer::Living(id));
    if loss == 0 {
        return;
    }
    let damage = stack.damage + loss;
    let max = horizon_client::stations::max_damage(h.world_items(), &stack);
    let Some(m) = h.mob_mut_by_id(id) else {
        return;
    };
    if max > 0 && damage < max as u32 {
        f::set_slot_damage(m, slot, damage);
        return;
    }
    horizon_client::mobs::drops::clear_slot(m, MOB_SLOTS[slot]);
    // LivingEntity.entityEventForEquipmentBreak
    let event = [47, 48, 52, 51, 50, 49][slot];
    h.lan_entity_event(id as i32, event, at);
}

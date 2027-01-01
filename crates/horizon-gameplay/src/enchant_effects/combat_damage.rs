//! Combat damage, mining speed, durability wear, knockback, and mob piercing
//! enchantment effects.

use super::{EnchantEffectsHost, Wearer, block_break_speed_factor, look_impulse};
use horizon_client::{
    enchant::{EffectContext, level_value},
    items::ItemStack,
    mobs::{Damage, Who},
};

/// `Attributes.MINING_EFFICIENCY` (efficiency), which `Player.getDestroySpeed`
/// adds to a tool speed above 1: 0 without a player or attribute.
pub fn mining_efficiency<H: EnchantEffectsHost + ?Sized>(h: &mut H) -> f32 {
    h.player_mut()
        .and_then(|player| player.attribute("minecraft:mining_efficiency").ok())
        .unwrap_or(0.0) as f32
}

/// `Player.getDestroySpeed`'s final `Attributes.BLOCK_BREAK_SPEED` factor:
/// 1.0 by default, so a missing player or attribute changes nothing.
pub fn block_break_speed<H: EnchantEffectsHost + ?Sized>(h: &mut H) -> f32 {
    block_break_speed_factor(
        h.player_mut()
            .and_then(|p| p.attribute("minecraft:block_break_speed").ok()),
    )
}

/// `Attributes.SUBMERGED_MINING_SPEED` (0.2, raised by aqua affinity).
pub fn submerged_mining_speed<H: EnchantEffectsHost + ?Sized>(h: &H) -> f32 {
    let mut total = 0.0;
    for stack in h.armor().iter().flatten() {
        for (attr, _, amount, op) in h.res_enchantments().attributes(stack) {
            if attr == "minecraft:submerged_mining_speed" && op == "add_multiplied_total" {
                total += amount;
            }
        }
    }
    (0.2 * (1.0 + total)) as f32
}

/// The wear `ItemStack.hurtAndBreak` goes on to apply for `amount` points
/// on the stack `wearer` wears or uses: what Unbreaking leaves
/// (`EnchantmentHelper.processDurabilityChange`), then what the item's
/// parts make of it (`IItemExtension.damageItem`).
pub fn durability_loss<H: EnchantEffectsHost + ?Sized>(
    h: &mut H,
    stack: &ItemStack,
    amount: u32,
    wearer: Wearer,
) -> u32 {
    let loss = unbreaking_loss(h, stack, amount);
    if loss == 0 || h.is_remote() {
        return loss;
    }
    // A mod's `item_durability_cancel` hears every item's wear, before the item's own parts.
    let loss = h.item_durability_cancel_loss(stack, loss, wearer);
    if loss == 0 {
        return 0;
    }
    // One table lookup tells whether any part of this item listens; with none,
    // the stack is not converted and no host is made.
    if !mod_api::__private::item_listens(mod_api::HookId::DamageItem, &stack.item) {
        return loss;
    }
    h.damage_item_loss(stack, loss, wearer)
}

/// `EnchantmentHelper.processDurabilityChange` (unbreaking) for `amount` points.
pub fn unbreaking_loss<H: EnchantEffectsHost + ?Sized>(
    h: &mut H,
    stack: &ItemStack,
    amount: u32,
) -> u32 {
    if !h
        .world_enchantments()
        .has_component(stack, "minecraft:item_damage")
    {
        return amount;
    }
    let place = h.hit_place(None);
    let mut random = h.world_random_clone();
    let ctx = EffectContext {
        place: Some(&place),
        tool: Some(stack),
        items: Some(h.world_items()),
        ..Default::default()
    };
    let value = h
        .world_enchantments()
        .modify_value(
            Some(stack),
            "minecraft:item_damage",
            &ctx,
            &mut random,
            amount as f32,
        )
        .max(0.0) as u32;
    h.set_world_random(random);
    value
}

/// `ItemStack.hurtAndBreak` for the player's `stack`: the wear Unbreaking
/// leaves, and `ItemDurabilityTrigger` when some is left (`applyDamage`).
pub fn wear<H: EnchantEffectsHost + ?Sized>(h: &mut H, stack: &ItemStack, amount: u32) -> u32 {
    // ItemStack.isDamageableItem: an unbreakable stack, or one without
    // damage/max_damage, takes no wear before Unbreaking or mods are asked.
    let component = |id| stack.data().and_then(|data| data.other(id));
    if component("minecraft:unbreakable").is_some()
        || component("!minecraft:max_damage").is_some()
        || component("!minecraft:damage").is_some()
    {
        return 0;
    }
    let loss = durability_loss(h, stack, amount, Wearer::Player);
    if loss > 0 {
        h.trigger_item_durability(stack, (stack.damage as i32).wrapping_add(loss as i32));
    }
    loss
}

/// `getEnchantedDamage - base`: damage bonus of the held weapon against a mob type.
pub fn enchant_damage_bonus<H: EnchantEffectsHost + ?Sized>(
    h: &mut H,
    target: &str,
    victim: Option<u32>,
) -> f32 {
    enchanted_damage(h, target, 0.0, victim)
}

/// `Player.getEnchantedDamage`: `base` run through the held weapon's
/// damage effects against a mob type.
pub fn enchanted_damage<H: EnchantEffectsHost + ?Sized>(
    h: &mut H,
    target: &str,
    base: f32,
    victim: Option<u32>,
) -> f32 {
    let Some(held) = h.held().map(|stack| h.item_combat_stack(stack)) else {
        return base;
    };
    let actors = h
        .player()
        .and_then(|player| victim.map(|victim| (player.entity_id as u32, victim)));
    let motion = h.player().map(|p| (p.fall_distance, p.fall_flying));
    let damage_type = h.stack_melee_damage_type(Some(&held), motion.unwrap_or((0.0, false)), true);
    weapon_enchanted_damage(h, &held, actors, target, &damage_type, base, motion)
}

/// Evaluate a pre-hit weapon snapshot with actual actor identities supplied by the hit.
pub fn weapon_enchanted_damage<H: EnchantEffectsHost + ?Sized>(
    h: &mut H,
    held: &ItemStack,
    actors: Option<(u32, u32)>,
    target: &str,
    damage_type: &str,
    base: f32,
    direct_motion: Option<(f64, bool)>,
) -> f32 {
    let ctx = EffectContext {
        this: Some(target),
        attacker: Some("minecraft:player"),
        direct_attacker: Some("minecraft:player"),
        is_direct: true,
        damage_type: Some(damage_type),
        direct_motion,
        attacker_motion: direct_motion,
        items: None,
        ..Default::default()
    };
    evaluate_weapon_damage(h, held, actors, ctx, base)
}

pub fn evaluate_weapon_damage<H: EnchantEffectsHost + ?Sized>(
    h: &mut H,
    held: &ItemStack,
    actors: Option<(u32, u32)>,
    ctx: EffectContext<'_>,
    base: f32,
) -> f32 {
    // Read effective levels once: get_enchantment_level may itself be mod-provided.
    let levels = held.all_enchantments();
    if levels.is_empty() {
        return base;
    }
    // `Enchantment.damageContext` samples the level at the victim's
    // position. A caller sharing that sample with another effect keeps it.
    let origin = ctx
        .origin
        .or_else(|| ctx.place.and_then(|p| p.origin))
        .or_else(|| actors.and_then(|(_, victim)| h.entity_origin(victim)));
    let sampled = ctx.place.is_none().then(|| h.hit_place(origin));
    let custom = !h.is_remote()
        && h.is_logical_server()
        && h.world_enchantments().has_custom_damage(&levels);
    let actors = actors.filter(|_| custom).and_then(|(attacker, victim)| {
        let epoch = h.native_lifecycle_epoch()?;
        Some((
            mod_api::EntityRef::new(epoch, attacker),
            mod_api::EntityRef::new(epoch, victim),
        ))
    });
    let weapon = actors.and_then(|_| h.stack_to_api(held));
    let mut random = h.world_random_clone();
    let ctx = EffectContext {
        items: Some(h.world_items()),
        origin,
        place: ctx.place.or(sampled.as_ref()),
        ..ctx
    };
    let value = h.world_enchantments().modify_damage(
        &levels,
        &ctx,
        &mut random,
        base,
        &mut |slot, config, level, value| {
            let Some(((attacker, victim), weapon)) = actors.zip(weapon.as_ref()) else {
                return value;
            };
            h.apply_custom_damage_effect(slot, attacker, victim, weapon, level, config, value)
        },
    );
    h.set_world_random(random);
    value
}

/// `Mob.doHurtTarget` on the player: with a recorded blow (`motion`
/// `Some`) the weapon's effects run over the base amount; without, the
/// event already carries its final amount.
pub fn mob_melee_amount_on_player<H: EnchantEffectsHost + ?Sized>(
    h: &mut H,
    attacker: u32,
    amount: f32,
    motion: Option<(f64, bool)>,
) -> (f32, String) {
    let Some(motion) = motion else {
        return (amount, "minecraft:mob_attack".to_owned());
    };
    let victim = h.player().map(|p| p.entity_id as u32);
    mob_weapon_damage(h, attacker, "minecraft:player", victim, amount, motion)
}

/// `Mob.doHurtTarget`'s damage: the attacker's held weapon runs
/// `EnchantmentHelper.modifyDamage` over the base amount
/// (`getAttributeValue(ATTACK_DAMAGE)`, weapon modifiers included),
/// every damage-effect enchantment the registry holds — the shipped
/// Sharpness, Smite and Bane of Arthropods and a datapack's own alike —
/// then the weapon's `getAttackDamageBonus` is added (a mace's smash
/// bonus by fall distance, Density included). Returns the amount and
/// the damage type the weapon's source carries (`minecraft:mace_smash`
/// for a smash, `minecraft:mob_attack` otherwise).
pub fn mob_weapon_damage<H: EnchantEffectsHost + ?Sized>(
    h: &mut H,
    attacker: u32,
    victim: &str,
    victim_id: Option<u32>,
    base: f32,
    motion: (f64, bool),
) -> (f32, String) {
    use horizon_client::mobs::finalize as f;
    let Some((held, kind)) = h.mobs().iter().find(|m| m.id == attacker).and_then(|m| {
        let held = f::item_stack(m, f::MAINHAND)?;
        Some((held, m.kind.id.clone()))
    }) else {
        return (base, "minecraft:mob_attack".into());
    };
    let damage_type = h.stack_melee_damage_type(Some(&held), motion, false);
    // The mace bonus and regular damage share the same victim sample.
    let smash = &*held.item == "minecraft:mace" && h.can_mace_smash(motion.0, motion.1);
    let origin = victim_id.and_then(|v| h.entity_origin(v));
    let place = smash.then(|| h.hit_place(origin));
    let ctx = EffectContext {
        place: place.as_ref(),
        this: Some(victim),
        attacker: Some(&kind),
        direct_attacker: Some(&kind),
        is_direct: true,
        damage_type: Some(&damage_type),
        attacker_motion: Some(motion),
        direct_motion: Some(motion),
        origin,
        ..Default::default()
    };
    let actors = victim_id.map(|v| (attacker, v));
    let mut amount = evaluate_weapon_damage(h, &held, actors, ctx, base);
    if smash {
        amount += h.mace_smash_damage(&held, motion.0, &ctx);
    }
    (amount, damage_type)
}

/// `Mob.doHurtTarget` against a mob victim: `mob_weapon_damage` over
/// the base amount, with the source's kind replaced by the weapon's
/// resolved damage type.
pub fn mob_weapon_damage_for_mob<H: EnchantEffectsHost + ?Sized>(
    h: &mut H,
    source: Damage,
    target: u32,
    amount: f32,
    motion: Option<(f64, bool)>,
) -> (f32, Damage) {
    let attacker = match source.attacker {
        Some(Who::Mob(id)) => Some(id),
        _ => None,
    };
    let victim = h
        .mobs()
        .iter()
        .find(|m| m.id == target)
        .map(|m| m.kind.id.clone());
    match (attacker, victim, motion) {
        (Some(id), Some(victim), Some(motion)) => {
            let (amount, kind) = mob_weapon_damage(h, id, &victim, Some(target), amount, motion);
            let kind = h.damage_kind(&kind);
            (amount, Damage { kind, ..source })
        }
        _ => (amount, source),
    }
}

/// `LivingEntity.postPiercingAttack` for a mob (`Mob.doHurtTarget`'s
/// last step, unconditional): the `post_piercing_attack` effects of the
/// weapon in its main hand on itself.
pub fn mob_post_piercing_attack<H: EnchantEffectsHost + ?Sized>(h: &mut H, attacker: u32) {
    use horizon_client::mobs::finalize as f;
    let Some(held) = h.mobs().iter().find(|m| m.id == attacker).and_then(|m| {
        if m.extra.mount.is_some() || m.extra.fall_flying || m.fluids.in_water {
            return None;
        }
        f::item_stack(m, f::MAINHAND)
    }) else {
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
    for (level, effect) in effects {
        apply_mob_piercing_effect(h, attacker, &effect, level);
    }
}

/// One `post_piercing_attack` effect on the mob `attacker`: `AllOf`,
/// `ChangeItemDamage` (the weapon's wear), `ApplyEntityImpulse` along
/// its look and `PlaySoundEffect`; `ApplyExhaustion` has no mob side.
pub fn apply_mob_piercing_effect<H: EnchantEffectsHost + ?Sized>(
    h: &mut H,
    attacker: u32,
    effect: &serde_json::Value,
    level: u32,
) {
    use horizon_client::mobs::finalize as f;
    let amount = || level_value(&effect["amount"], level);
    match effect["type"].as_str() {
        Some("minecraft:all_of") => {
            for e in effect["effects"].as_array().into_iter().flatten() {
                apply_mob_piercing_effect(h, attacker, e, level);
            }
        }
        Some("minecraft:change_item_damage") => {
            super::retaliation::wear_mob_piece(h, attacker, f::MAINHAND, amount() as u32)
        }
        Some("minecraft:apply_impulse") => {
            let Some((yaw, head_pitch)) = h
                .mobs()
                .iter()
                .find(|m| m.id == attacker)
                .map(|m| (m.yaw, m.head_pitch))
            else {
                return;
            };
            let impulse = look_impulse(effect, level, yaw, head_pitch);
            if let Some(m) = h.mob_mut_by_id(attacker) {
                m.velocity = m.velocity.add_vector(impulse);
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
                if let Some(at) = h
                    .mobs()
                    .iter()
                    .find(|m| m.id == attacker && !m.silent)
                    .map(|m| [m.position.x, m.position.y, m.position.z])
                {
                    h.play_audio(sound, Some(at), float("volume"), float("pitch"));
                }
            }
        }
        _ => {}
    }
}

/// `Player.attack`'s extra knockback: `getKnockback` (the ATTACK_KNOCKBACK
/// attribute, plus the weapon's knockback enchantment, halved) plus 0.5 for a
/// sprinting full-strength hit, and whether the hit is that knockback attack.
pub fn extra_knockback<H: EnchantEffectsHost + ?Sized>(
    h: &mut H,
    target_kind: &str,
    origin: Option<[f64; 3]>,
    scale: f32,
) -> (f32, bool) {
    let sprinting = h.player().is_some_and(|p| p.sprinting);
    // LivingEntity.getKnockback: `(float)getAttributeValue(ATTACK_KNOCKBACK)`, which
    // the weapon's knockback enchantment then adds to (EnchantmentHelper.modifyKnockback).
    let base = h
        .player_mut()
        .and_then(|p| p.attribute("minecraft:attack_knockback").ok())
        .unwrap_or(0.0) as f32;
    let enchanted = match h.held().cloned() {
        Some(held) => {
            let place = h.hit_place(origin);
            let mut random = h.world_random_clone();
            let ctx = EffectContext {
                place: Some(&place),
                this: Some(target_kind),
                attacker: Some("minecraft:player"),
                direct_attacker: Some("minecraft:player"),
                is_direct: true,
                items: Some(h.world_items()),
                // `Enchantment.modifyKnockback` -> `damageContext`:
                // ORIGIN is the victim's position.
                origin,
                ..Default::default()
            };
            let value = h.world_enchantments().modify_value(
                Some(&held),
                "minecraft:knockback",
                &ctx,
                &mut random,
                base,
            );
            h.set_world_random(random);
            value
        }
        None => base,
    };
    horizon_client::attack_strength::extra_knockback(enchanted, scale, sprinting)
}

/// `causeExtraKnockback`'s direction, `(sin yRot, -cos yRot)` from Mth's
/// sine table: the target flies where the attacker looks, not away from
/// it (straight along an axis when the attacker faces one).
pub fn extra_knockback_direction<H: EnchantEffectsHost + ?Sized>(h: &H) -> (f64, f64) {
    let rotation = h.player().map(|p| p.movement_trig).unwrap_or_default();
    let (sin, cos) = rotation.sin_cos(h.yaw_pitch().0);
    (f64::from(sin), -f64::from(cos))
}

/// The attacker's side of `causeExtraKnockback` as the attacking client
/// sees it after a hit on a mob: the server's player stops sprinting, and
/// its flag reaches the client.
pub fn stop_sprint_after_extra_knockback<H: EnchantEffectsHost + ?Sized>(h: &mut H) {
    if let Some(p) = h.player_mut() {
        let _ = p.set_sprinting(false);
    }
}

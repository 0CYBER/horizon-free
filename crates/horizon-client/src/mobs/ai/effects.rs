//! Flower contact effects and per-tick mob status effect progression (`LivingEntity.tickEffects`).
use super::can_freeze;
use crate::health::DamageLevel;
use crate::mobs::{Damage, DamageKind, Mob, MobWorld, Species};
use horizon_core::geometry::Vec3;
use horizon_world::native_load_context::LoopContext;

/// `Entity.applyEffectsFromBlocks` for the flowers that give an effect:
/// `WitherRoseBlock.entityInside` (wither for 40 ticks on a living mob that
/// can take it, not in peaceful) and `EyeblossomBlock.entityInside` (poison
/// for 25 ticks on a bee, when the open flower attracts bees, not in
/// peaceful). The blocks are the ones the mob's box passes through along this
/// tick's move, as `Entity.checkInsideBlocks` sweeps it, so a mob falling past
/// a flower is inside it on the way.
pub(crate) fn flower_contact_effects(m: &mut Mob, w: &MobWorld) {
    if !m.alive()
        || ((w.difficulty.base == 0 || m.invulnerable_flag) && m.species() != Species::Bee)
    {
        return;
    }
    let inset = f64::from(1.0e-5_f32);
    let box_at_end = m
        .bounds_at(m.position)
        .deflate(Vec3::new(inset, inset, inset));
    // Most sweeps cross sections without either flower: no cell to read.
    let (lo, hi) = crate::block_contact::swept_cells(
        box_at_end.move_by(m.previous.subtract(m.position)),
        box_at_end,
    );
    if !crate::block_contact::may_touch(
        w.world,
        w.facts,
        lo,
        hi,
        horizon_items::blocks::contact::WITHER_ROSE
            | horizon_items::blocks::contact::OPEN_EYEBLOSSOM,
    ) {
        return;
    }
    let _ = horizon_core::geometry::sweep_intersected_blocks(
        m.previous,
        m.position,
        box_at_end,
        1 << 22,
        |p, _| {
            match w.block_name(p.x, p.y, p.z) {
                "minecraft:wither_rose" => {
                    // World difficulty, not the regional one, and
                    // isInvulnerableTo(wither) (the invulnerable
                    // flag, not the hit timer); a wither and a wither
                    // skeleton refuse the effect in `addEffect`.
                    if w.difficulty.base != 0 && !m.invulnerable_flag {
                        m.add_effect("minecraft:wither", 40, 0);
                    }
                }
                "minecraft:open_eyeblossom"
                    if w.difficulty.base != 0
                        && m.species() == Species::Bee
                        && crate::mobs::bee::attracts_bees(w, [p.x, p.y, p.z])
                        && !m.has_effect("minecraft:poison") =>
                {
                    m.add_effect("minecraft:poison", 25, 0);
                }
                _ => {}
            }
            // `checkInsideBlocks` stops the sweep once the entity is dead.
            m.alive()
        },
    );
}

#[cfg(test)]
pub(crate) fn tick_effects(
    m: &mut Mob,
    context: &LoopContext,
    level: &mut DamageLevel<'_>,
    mods: Option<&dyn crate::mobs::ModEffectTicks>,
    after_hurt: impl FnMut(&mut Mob),
) {
    tick_effects_in_world(m, context, level, mods, None, after_hurt);
}

/// `LivingEntity.tickEffects`: tick active effects in place, including the
/// consequences of each effect's hurt before starting the next effect.
pub(super) fn tick_effects_in_world(
    m: &mut Mob,
    context: &LoopContext,
    level: &mut DamageLevel<'_>,
    mods: Option<&dyn crate::mobs::ModEffectTicks>,
    world: Option<&MobWorld<'_>>,
    mut after_hurt: impl FnMut(&mut Mob),
) {
    // LivingEntity.tickEffects ticks each active effect with the mob's list
    // still in place: the damage a Poison or Wither tick deals reads the
    // list it finds (Resistance softens the hit, Infested spawns silverfish,
    // a totem adds its effects to it). An effect a tick appends ticks from
    // the next tick on, and any structural edit during a tick callback stops
    // the rest of the pass after the current entry counts down (matching
    // Java's ConcurrentModificationException catch).
    let first = m.extra.effects.len();
    for (slot, entry) in m.extra.effects.iter_mut().enumerate() {
        entry.pass_slot = Some(slot);
    }
    let mut revision = m.effects_revision;
    let old_max_absorption = crate::mobs::armor::max_absorption(m);
    let old_boost_amp = m
        .extra
        .effects
        .iter()
        .find(|e| e.id == "minecraft:health_boost")
        .map(|e| e.amplifier);
    for slot in 0..first {
        let Some(pos) = m
            .extra
            .effects
            .iter()
            .position(|e| e.pass_slot == Some(slot))
        else {
            continue;
        };
        let (effect, amp) = (m.extra.effects[pos].id, m.extra.effects[pos].amplifier);
        // MobEffectInstance.tickServer: an infinite (-1) effect times its
        // ticks by the mob's tickCount and never counts down.
        let infinite = m.extra.effects[pos].duration == -1;
        // MobEffectInstance.tickServer: hasRemainingDuration is false at 0, so the
        // instance ticks nothing; LivingEntity.tickEffects drops it below.
        if !infinite && m.extra.effects[pos].duration == 0 {
            continue;
        }
        let count = if infinite {
            m.age as i32
        } else {
            m.extra.effects[pos].duration
        };
        let interval = |base: i32| base.wrapping_shr(amp as u32).max(1);
        // A refused mod effect is left at 0 ticks for the retain below.
        let mut expired = false;
        match effect {
            // FreezingMobEffect.applyEffectTick runs even on the last tick.
            // LivingEntity.aiStep can then thaw the mob if the effect expired.
            "minecraft:freezing"
                if (infinite || count > 0) && world.is_some_and(|w| can_freeze(m, w)) =>
            {
                m.ticks_frozen = m
                    .ticks_frozen
                    .wrapping_add(1)
                    .min(crate::motion::PlayerMotion::TICKS_REQUIRED_TO_FREEZE);
            }
            // PoisonMobEffect.applyEffectTick: hurts any mob above 1 HP. Only
            // `canBeAffected` (asked by addEffect) keeps poison off an undead
            // mob; one loaded with it from its saved data is hurt (#20836).
            "minecraft:poison" if count % interval(25) == 0 && m.health > 1.0 => {
                m.damage(level, 1.0, Damage::of(DamageKind::Magic));
                after_hurt(m);
            }
            "minecraft:wither" if count % interval(40) == 0 => {
                // WitherMobEffect.applyEffectTick: damageSources().wither().
                m.damage(level, 1.0, Damage::of(DamageKind::Wither));
                after_hurt(m);
            }
            // InstantenousMobEffect: applied on every tick it has time left
            // (`/effect give` keeps the effect listed for its few ticks; the hit
            // frames let a harming one through once).
            "minecraft:instant_damage" | "minecraft:instant_health" if count >= 1 => {
                m.apply_heal_or_harm(
                    context,
                    level,
                    effect == "minecraft:instant_damage",
                    m.kind.flags.undead,
                    amp,
                    1.0,
                );
                after_hurt(m);
            }
            // RegenerationMobEffect.applyEffectTick: heals any mob, undead
            // included when its saved data carries the effect (#20836).
            "minecraft:regeneration" if count % interval(50) == 0 && m.alive() => {
                m.heal(context, 1.0);
            }
            // AbsorptionMobEffect.applyEffectTick (asked on every tick): false
            // once the absorption is used up, so tickServer drops the effect
            // before it counts down.
            "minecraft:absorption" if m.absorption <= 0.0 => {
                expired = true;
            }
            id if horizon_client_core::potions::is_mod_effect(id) => {
                // tickServer: one with no ticks left goes unasked.
                if !infinite && m.extra.effects[pos].duration <= 0 {
                    continue;
                }
                if let Some(mods) = mods
                    && let Some(index) = m.extra.effects[pos].registry_index
                {
                    m.mod_effect_ticks = m.mod_effect_ticks.wrapping_add(1);
                    // Removed before it counts down.
                    expired = !mods.tick_mod_effect(world, level, index, m, count, amp);
                    after_hurt(m);
                }
            }
            _ => {}
        }
        let structural_edit = m.effects_revision != revision;
        if let Some(pos) = m
            .extra
            .effects
            .iter()
            .position(|e| e.pass_slot == Some(slot))
        {
            if !expired {
                if let Some(hidden) = m.extra.effect_chains.iter_mut().find(|e| e.id == effect) {
                    hidden.tick_down();
                }
                if m.extra.effects[pos].duration != -1 {
                    m.extra.effects[pos].duration -= 1;
                }
            } else {
                m.extra.effects[pos].duration = 0;
            }
            if !expired
                && m.extra.effects[pos].duration == 0
                && let Some(chain) = m.extra.effect_chains.iter().position(|e| e.id == effect)
            {
                let hidden = m.extra.effect_chains.remove(chain);
                // The maximum after promotion includes the mob's base,
                // equipment and modifiers. The clamp below uses that value.
                m.extra.effects[pos] = crate::mobs::StoredEffect::from_instance(effect, &hidden);
                m.extra.effects[pos].pass_slot = Some(slot);
                m.bump_effects_revision();
                // onEffectUpdated: the promoted effect's own modifiers.
                crate::mobs::finalize::add_effect_modifiers(m, effect, hidden.amplifier);
                if !structural_edit {
                    revision = m.effects_revision;
                }
                if effect == "minecraft:health_boost" {
                    crate::mobs::finalize::health_boost_changed(m);
                }
                crate::mobs::store_effect_details(
                    effect,
                    hidden,
                    &mut m.extra.ambient_effects,
                    &mut m.extra.hidden_effects,
                    &mut m.extra.effect_chains,
                );
                m.effects_dirty = true;
            }
            // LivingEntity.tickEffects refreshes a surviving effect every 600 ticks.
            let current = &m.extra.effects[pos];
            if current.duration > 0 && current.duration % 600 == 0 {
                m.effects_dirty = true;
            }
        }
        if structural_edit {
            break;
        }
    }
    for entry in &mut m.extra.effects {
        entry.pass_slot = None;
    }
    let mob_id = m.id;
    m.retain_effects(|e| {
        if e.duration > 0 || e.duration == -1 {
            return true;
        }
        // `MobEffectEvent.Expired`: canceling the expiry keeps the effect.
        let mut cancel = false;
        if let Some(mods) = mods
            && let Some(index) = e.registry_index
        {
            mods.effect_expired(mob_id, index, e.amplifier, &mut cancel);
        }
        cancel
    });
    let max_absorption = crate::mobs::armor::max_absorption(m);
    if max_absorption != old_max_absorption {
        m.absorption = m.absorption.min(max_absorption);
    }

    if old_boost_amp
        != m.extra
            .effects
            .iter()
            .find(|e| e.id == "minecraft:health_boost")
            .map(|e| e.amplifier)
    {
        crate::mobs::finalize::health_boost_changed(m);
    }
}

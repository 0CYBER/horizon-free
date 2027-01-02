//! Base tick, breathing/air supply, drowning, freezing, wetness extinguishing, and swing timing.
use super::{
    BreathingPause, MobAirDecision, ai_step::hurt_teleports, block_contact::block_contact_damage,
    can_freeze, effects::tick_effects_in_world, freezing, mob_in_wall,
};
use crate::breathing::{AirStep, Breath};
use crate::health::DamageLevel;
use crate::mobs::{Damage, DamageKind, Mob, MobEvent, MobWorld, Species};
use horizon_core::{
    geometry::{Aabb, Vec3},
    jmath::Floor,
    random::RandomSource,
};

/// LivingEntity.updateSwingTime.
pub fn tick_swing(m: &mut Mob) {
    let duration = m.swing_duration();
    if m.ai.swinging {
        m.ai.swing_time += 1;
        if m.ai.swing_time >= duration {
            m.ai.swing_time = 0;
            m.ai.swinging = false;
            m.ai.swing_duration = 0;
            m.extra.swing_right_arm = None;
            m.extra.swing_stab = false;
        }
    } else {
        m.ai.swing_time = 0;
    }
    m.anim.attack_anim = m.ai.swing_time as f32 / duration as f32;
}
/// `Entity.isInRain`: rain at the block position, or at the top of the box.
pub(in crate::mobs) fn in_rain(m: &Mob, w: &MobWorld) -> bool {
    let (x, y, z) = (
        m.position.x.floor_i32(),
        m.position.y.floor_i32(),
        m.position.z.floor_i32(),
    );
    let top = (m.position.y + f64::from(m.height())).floor_i32();
    w.raining_at(x, y, z) || w.raining_at(x, top, z)
}
/// `LivingEntity.baseTick`'s refill (`increaseAirSupply`) for a mob whose
/// own air handler a NoAI tick skips: four air a tick, up to the maximum,
/// and only while the air is below it. Air loaded above the maximum (a
/// saved value) is left alone, never clamped down to the cap.
/// `LivingEntity.baseTick` runs this only for a living entity, so a
/// dead NoAI mob is not refilled (callers guard on `alive`).
pub(super) fn noai_refill_air(air: i32, max: i32) -> i32 {
    if air < max { (air + 4).min(max) } else { air }
}
/// Decide `LivingEntity.baseTick` / `Axolotl` / `Nautilus` / `WaterAnimal` air
/// update for `m`. NoAI axolotls and nautiluses refill inline without firing
/// `living_breathe`, returning `None`.
pub(super) fn decide_mob_air(m: &mut Mob, w: &MobWorld) -> Option<MobAirDecision> {
    if m.species() == Species::Axolotl {
        // NoAI scope: a dead NoAI axolotl keeps its air (`base_tick` only
        // reaches the AI handler below while alive).
        if !m.alive() {
            return None;
        }
        if m.no_ai {
            m.air = noai_refill_air(m.air, crate::mobs::axolotl::MAX_AIR);
            return None;
        }
        let breathes = m.fluids.in_water || in_rain(m, w);
        let max = crate::mobs::axolotl::MAX_AIR;
        return Some(MobAirDecision {
            step: AirStep {
                air: m.air,
                max_air: max,
                breath: Breath {
                    can_breathe: breathes,
                    consume: 1,
                    refill: max,
                },
                own_air: true,
            },
            dry_out: true,
        });
    }
    if m.species() == Species::Nautilus {
        const MAX_AIR: i32 = 300;
        // NoAI scope: a dead NoAI nautilus keeps its air (`base_tick` only
        // reaches the AI handler below while alive).
        if !m.alive() {
            return None;
        }
        if m.no_ai {
            m.air = noai_refill_air(m.air, MAX_AIR);
            return None;
        }
        let wet = m.fluids.in_water;
        return Some(MobAirDecision {
            step: AirStep {
                air: m.air,
                max_air: MAX_AIR,
                breath: Breath {
                    can_breathe: wet,
                    consume: 1,
                    refill: MAX_AIR,
                },
                own_air: true,
            },
            dry_out: true,
        });
    }
    if m.kind.flags.needs_water {
        let wet = m.fluids.in_water;
        return Some(MobAirDecision {
            step: AirStep {
                air: m.air,
                max_air: 300,
                breath: Breath {
                    can_breathe: wet,
                    consume: 1,
                    refill: 300,
                },
                own_air: true,
            },
            dry_out: false,
        });
    }
    // LivingEntity.baseTick / MobEffectUtil: bubble columns and breathing
    // effects protect submerged mobs. Nautilus alone holds air rather
    // than refilling it; Water Breathing or Conduit Power still refill.
    let submerged = (m.fluids.eye_in_water || m.fluids.eye_in_drowning)
        && w.block_name(
            m.position.x.floor_i32(),
            m.eye_y().floor_i32(),
            m.position.z.floor_i32(),
        ) != "minecraft:bubble_column";
    let water_breathing =
        m.has_effect("minecraft:water_breathing") || m.has_effect("minecraft:conduit_power");
    let nautilus = m.has_effect("minecraft:breath_of_the_nautilus");
    let drowns = submerged
        && !can_breathe_under_water(m, w.entity_type_tags())
        && !water_breathing
        && !nautilus;
    let held = submerged && nautilus && !water_breathing;
    let max = m.max_air_supply();
    // `decreaseAirSupply` runs, and draws, only while the mob drowns.
    let consume = if keeps_its_air(m) {
        0
    } else if drowns {
        decrease_air_supply(m, w)
    } else {
        1
    };
    let vanilla = Breath {
        can_breathe: !drowns,
        consume,
        // `increaseAirSupply`: four a tick, except the dolphin's own, which
        // hands back the whole 4800 maximum however little air it has.
        refill: if drowns || held {
            0
        } else if m.species() == Species::Dolphin {
            max.saturating_sub(m.air)
        } else {
            4
        },
    };
    Some(MobAirDecision {
        step: AirStep {
            air: m.air,
            max_air: max,
            breath: vanilla,
            own_air: false,
        },
        dry_out: false,
    })
}

pub(super) fn apply_mob_air(
    m: &mut Mob,
    w: &MobWorld,
    level: &mut DamageLevel<'_>,
    events: &mut Vec<MobEvent>,
    decision: MobAirDecision,
    answer: Breath,
) {
    let Some(drowning) =
        decision
            .step
            .finish(w.loop_context, m.id, &m.kind.id, &mut m.air, answer, true)
    else {
        return;
    };
    if !decision.step.own_air {
        events.push(MobEvent::Drown {
            mob: m.id,
            at: [m.position.x, m.position.y, m.position.z],
            bubbles: drowning.bubbles,
        });
    }
    if let Some(damage) = drowning.damage {
        let kind = if decision.dry_out {
            DamageKind::DryOut
        } else {
            DamageKind::Drown
        };
        m.damage(level, damage, Damage::of(kind));
    }
}

pub(in crate::mobs) fn extinguish_if_wet(
    m: &mut Mob,
    w: &MobWorld,
    was_on_fire: bool,
    events: &mut Vec<MobEvent>,
) {
    // Entity.applyEffectsFromBlocks snapshots burning before contact ignition.
    // Rain also clears newly ignited fire, but only a previously burning mob
    // plays the hiss and consumes its two pitch draws. This includes NoAI mobs.
    let put_out = m.fluids.in_water || m.fluids.modded.is_some_and(|f| f.rules.can_extinguish);
    if m.fire_ticks > 0 && (put_out || in_rain(m, w)) {
        m.fire_ticks = 0;
        if was_on_fire {
            // Entity.playEntityOnFireExtinguishedSound: on the mob's own source.
            let pitch = 1.6 + (m.random.next_float() - m.random.next_float()) * 0.4;
            events.push(m.played_sound("entity.generic.extinguish_fire", 0.7, pitch));
        }
    }
}

/// `EntityTypeTags.CAN_BREATHE_UNDER_WATER`.
pub const CAN_BREATHE_UNDER_WATER: &str = "minecraft:can_breathe_under_water";

/// `getType().is(EntityTypeTags.CAN_BREATHE_UNDER_WATER)` (`LivingEntity.canBreatheUnderwater`)
/// against the loaded entity type tags `tags`, which a data pack can add a type to or take
/// one out of. A content mod's type the tag doesn't name answers as its template's vanilla
/// type does. Resources without the tag keep the species' own rule
/// (`MobFlags::breathes_water`, the vanilla tag's members).
pub fn type_breathes_under_water(
    kind: &crate::mobs::MobType,
    tags: &std::collections::HashMap<String, std::collections::HashSet<String>>,
) -> bool {
    let Some(members) = tags.get(CAN_BREATHE_UNDER_WATER) else {
        return kind.flags.breathes_water;
    };
    let template = crate::mobs::species::vanilla_id(kind.species);
    members.contains(&kind.id) || kind.id != template && members.contains(template)
}

/// `LivingEntity.canBreatheUnderwater`: the world's `can_breathe_under_water` tag
/// ([`type_breathes_under_water`]), and the two overrides — a baby happy ghast and a
/// sulfur cube with a block in its body breathe under water too.
pub fn can_breathe_under_water(
    m: &Mob,
    tags: &std::collections::HashMap<String, std::collections::HashSet<String>>,
) -> bool {
    type_breathes_under_water(&m.kind, tags)
        || m.species() == Species::HappyGhast && m.is_baby()
        || m.species() == Species::SulfurCube && crate::mobs::sulfur_cube::has_body(m)
}

/// `IronGolem.decreaseAirSupply` hands back the air it is given (`iload_1;
/// ireturn`), so a golem under water is in `baseTick`'s drowning branch with a
/// consume of 0: it never loses a bubble, never reaches the -20 that hurts, and
/// never refills either, though the tag does not list its type.
fn keeps_its_air(m: &Mob) -> bool {
    m.species() == Species::IronGolem
}

/// `LivingEntity.decreaseAirSupply`: the air one tick of drowning costs. With
/// an `oxygen_bonus` (a Respiration helmet's), a draw of the mob's random keeps
/// the air when it is at least `1 / (bonus + 1)`; with none, nothing is drawn.
/// Reading the bonus goes through `getAttribute` (`AttributeMap.getInstance`),
/// so the first drowning tick creates the instance at its base value and the
/// save keeps that entry from then on, enchanted or not.
fn decrease_air_supply(m: &mut Mob, w: &MobWorld) -> i32 {
    m.ensure_attribute_instance(w.attributes, "minecraft:oxygen_bonus");
    let default = m
        .kind
        .attributes
        .get("minecraft:oxygen_bonus")
        .copied()
        .unwrap_or(0.0);
    let bonus = m.live_attribute(w.attributes, "minecraft:oxygen_bonus", default);
    i32::from(!(bonus > 0.0 && m.random.next_double() >= 1.0 / (bonus + 1.0)))
}

pub(super) enum BaseTickProgress {
    Done(bool),
    Breathing(BreathingPause),
}

#[cfg(test)]
pub(in crate::mobs) fn base_tick(
    m: &mut Mob,
    w: &MobWorld,
    level: &mut DamageLevel<'_>,
    events: &mut Vec<MobEvent>,
) -> bool {
    match base_tick_until_breathing(m, w, level, events, Vec3::ZERO) {
        BaseTickProgress::Done(was_on_fire) => was_on_fire,
        BaseTickProgress::Breathing(pause) => {
            apply_mob_air(
                m,
                w,
                level,
                events,
                pause.decision,
                pause.decision.step.breath,
            );
            finish_base_tick(
                m,
                w,
                level,
                events,
                pause.fire,
                pause.lava,
                pause.contact_at,
            )
        }
    }
}

/// Entity.baseTick + LivingEntity.baseTick + Mob.baseTick, pausing before
/// applying air when a mod listens to `living_breathe`.
pub(super) fn base_tick_until_breathing(
    m: &mut Mob,
    w: &MobWorld,
    level: &mut DamageLevel<'_>,
    events: &mut Vec<MobEvent>,
    known_speed: Vec3,
) -> BaseTickProgress {
    if m.first_tick {
        crate::mobs::villager::refresh_sleeping_position(m, w);
    }
    // Entity.canSpawnSprintParticle / spawnSprintParticle (a dashing cat or
    // ocelot): a server level drops the particle, but its spot is drawn
    // from the mob's random first.
    // `IronGolem.canSpawnSprintParticle`: moving, and a one in five draw, sprinting or not.
    let spawn = if m.species() == Species::IronGolem {
        let horizontal = m.velocity.x * m.velocity.x + m.velocity.z * m.velocity.z;
        horizontal > f64::from(2.500_000_3e-7_f32) && m.random.next_int_bound(5).unwrap_or(1) == 0
    } else {
        m.extra.sprinting && !m.fluids.in_water && !m.fluids.in_lava && m.alive()
    };
    if spawn {
        let at = m.block_on_legacy(w);
        let state = w.world.block(at[0], at[1], at[2]);
        if w.facts.get(state).render_shape != crate::blocks::RenderShape::Invisible {
            let _ = (m.random.next_double(), m.random.next_double());
        }
    }
    m.was_in_powder_snow = m.in_powder_snow;
    m.in_powder_snow = false;
    m.was_eye_in_water = m.fluids.eye_in_water;
    m.update_fluids(w, events);
    if m.species() == Species::Drowned {
        crate::mobs::undead::drowned_update_swimming(m, w);
    }
    let contact_at = (m.bounds(), w.world.revision);
    let near = crate::block_contact::contacts_around(w.world, w.facts, contact_at.0);
    let fire = crate::motion::environment::fire_contact_gated(w.world, w.facts, contact_at.0, near);
    let lava = m.fluids.in_lava;
    if fire > 0.0 {
        m.ticks_frozen = 0;
    }
    // Entity.baseTick counts burn damage and the timer before a wet mob is put out.
    if m.fire_ticks > 0 {
        if m.kind.flags.fire_immune {
            m.fire_ticks = 0;
        } else {
            // `Entity.isInLava` is false on the first tick (`!firstTick && ...`),
            // and `firstTick` clears below, after this check: a mob loaded
            // burning into lava takes this hit on tick 1 only.
            if m.fire_ticks % 20 == 0 && (m.first_tick || !m.fluids.in_lava) {
                m.damage(level, 1.0, Damage::of(DamageKind::OnFire));
                // Entity.baseTick's hurt teleports before later contact is
                // checked, so the old spot's fire cannot ignite the landing.
                hurt_teleports(m, w, events);
            }
            m.fire_ticks -= 1;
        }
    }
    // Entity.checkBelowWorld: LivingEntity.onBelowWorld hurts 4 a tick.
    if m.position.y < f64::from(w.world.bottom_y() - 64) {
        m.damage(level, 4.0, Damage::of(DamageKind::OutOfWorld));
    }
    m.first_tick = false;
    if m.alive() {
        // LivingEntity.baseTick: a suffocating shape intersects the eye. Entity.isInWall
        // is false under noPhysics, which Vex.tick holds while it ticks.
        if m.species() != Species::Vex && mob_in_wall(m, w) {
            m.damage(level, 1.0, Damage::of(DamageKind::InWall));
        }
        // Air supply and drowning (WaterAnimal.handleAirSupply for aquatic mobs).
        if let Some(decision) = decide_mob_air(m, w) {
            if mod_api::__private::listened(mod_api::HookId::LivingBreathe) {
                return BaseTickProgress::Breathing(BreathingPause {
                    mob: m.id,
                    decision,
                    known_speed,
                    fire,
                    lava,
                    contact_at,
                });
            }
            apply_mob_air(m, w, level, events, decision, decision.step.breath);
        }
    }
    BaseTickProgress::Done(finish_base_tick(
        m, w, level, events, fire, lava, contact_at,
    ))
}

pub(super) fn finish_base_tick(
    m: &mut Mob,
    w: &MobWorld,
    level: &mut DamageLevel<'_>,
    events: &mut Vec<MobEvent>,
    fire: f32,
    lava: bool,
    contact_at: (Aabb, u64),
) -> bool {
    if m.species() == Species::Illusioner {
        crate::mobs::illusioner::tick(m, events);
    }
    if matches!(m.species(), Species::Evoker | Species::Illusioner) {
        crate::mobs::illager::cast_particles(m, events);
    }
    crate::mobs::hurt_by::base_tick(m, w);
    // LivingEntity.baseTick runs tickEffects after the timers count down.
    // Enderman.hurtServer can teleport even when LivingEntity rejects the
    // damage. Settle each attempt before the next effect uses its position or RNG.
    tick_effects_in_world(m, w.loop_context, level, w.mod_effects, Some(w), |m| {
        hurt_teleports(m, w, events);
    });
    // Entity.applyEffectsFromBlocks runs in LivingEntity.aiStep, after
    // baseTick has counted the fire and the hurt timers down: a fire block or
    // lava ignites to the full 160 / 300 ticks and its hit lands after the
    // invulnerable time of that tick has already dropped.
    let was_on_fire = m.fire_ticks > 0;
    // A breathing callback can change a block, teleport or resize the mob.
    let (fire, lava) = if (m.bounds(), w.world.revision) == contact_at {
        (fire, lava)
    } else {
        let near = crate::block_contact::contacts_around(w.world, w.facts, m.bounds());
        (
            crate::motion::environment::fire_contact_gated(w.world, w.facts, m.bounds(), near),
            touches_lava(m, w, near),
        )
    };
    // LavaCauldronBlock.entityInside (LAVA_IGNITE and lavaHurt, as in lava)
    // is the inside walk's arm now, in step order; it is not re-read here.
    // A dead mob's fire is not lit again, and a death from this contact is
    // counted from the next tick: the parity fuzzer's rows show a pig killed
    // in fire with DeathTime 0 on that tick and its Fire running down after.
    let alive = m.alive();
    if alive {
        block_contact_damage(m, w, level, fire, lava);
    }
    // Enderman.hurtServer and Shulker.hurtServer teleport inside the hurt
    // (fire, lava, a block, an effect).
    hurt_teleports(m, w, events);
    if !alive {
        m.death_time += 1;
    }
    // Hurt sounds of the damage above come before the ambient sound.
    events.append(&mut m.outbox);
    // Mob.baseTick: ambient sounds.
    if m.alive() {
        let roll = m.random.next_int_bound(1000).unwrap_or(999);
        let t = m.ambient_timer;
        m.ambient_timer = m.ambient_timer.wrapping_add(1);
        if roll < t {
            m.ambient_timer = m.ambient_interval().wrapping_neg();
            crate::mobs::entity_sounds::ambient(m, w, events);
        }
    }
    // Entity.baseTick ends with Leashable.tickLeash.
    crate::mobs::leash::tick(m, w, events);
    was_on_fire
}
/// Freezing runs after movement and block effects, reading the `in_powder_snow`
/// flag set by the block walk.
pub(super) fn freeze_tick(
    m: &mut Mob,
    w: &MobWorld,
    level: &mut DamageLevel<'_>,
    events: &mut Vec<MobEvent>,
) {
    let in_snow = m.in_powder_snow;
    let freezing = m.has_effect("minecraft:freezing");
    if !in_snow && !freezing && m.ticks_frozen == 0 {
        return;
    }
    let can_freeze = can_freeze(m, w);
    let cap = crate::motion::PlayerMotion::TICKS_REQUIRED_TO_FREEZE;
    // PowderSnowBlock.entityInside adds its own tick after the effects pass.
    if in_snow && can_freeze {
        m.ticks_frozen = (m.ticks_frozen + 1).min(cap);
    } else if !can_freeze || (!in_snow && !freezing) {
        m.ticks_frozen = (m.ticks_frozen - 2).max(0);
    }
    if m.age.is_multiple_of(40) && m.is_fully_frozen() && can_freeze {
        m.damage(
            level,
            if freezing { 1.5 } else { 1.0 },
            Damage::of(DamageKind::Freeze),
        );
        hurt_teleports(m, w, events);
    }
}
/// Whether the mob's box (shrunk by `1.0E-5`) touches a lava block: the
/// LAVA_IGNITE contact read where a teleport landed, whose own fluid check
/// (`Enderman.canRandomlyTeleportTo`, a shulker's empty spot) keeps lava
/// from the feet. `near` is the box's [`crate::block_contact::contacts_around`].
pub(super) fn touches_lava(m: &Mob, w: &MobWorld, near: u16) -> bool {
    freezing::touches_in(m, w, horizon_items::blocks::contact::LAVA, near)
}

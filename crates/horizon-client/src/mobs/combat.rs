//! A mob's `CombatTracker`: the hits it took lately, which its death message
//! is built from (`TamableAnimal.die` sends it to the owner).
use super::{Damage, Mob, MobEvent, Species, Who, goals::Cx};
use crate::blocks::Fluid;
use horizon_core::random::RandomSource;

/// `CombatEntry`: one hit, with where the mob was falling from when it landed.
#[derive(Clone, Copy, Debug)]
pub struct Entry {
    pub source: Damage,
    pub damage: f32,
    /// `FallLocation.getCurrentFallLocation` is `WATER`. Horizon keeps no
    /// `lastClimbablePos` for mobs, so the climbable locations are not known.
    pub in_water: bool,
    pub fall_distance: f32,
}

/// `CombatTracker` for a mob, timed by its `tickCount` (`Mob::age`).
#[derive(Clone, Debug, Default)]
pub struct Tracker {
    pub entries: Vec<Entry>,
    last_damage_time: u32,
    /// Health-taking hits recorded so far. Each `CombatTracker.recordDamage`
    /// call sits inside `actuallyHurt`'s `if (dmg != 0.0F)` and raises one
    /// `GameEvent.ENTITY_DAMAGE`, so this count is the number of vibrations
    /// the hit has due.
    damage_count: u64,
    pub in_combat: bool,
    taking_damage: bool,
}

impl Tracker {
    /// `CombatTracker.recordDamage`: the hit after forgetting an old fight; a
    /// living cause (`shouldEnterCombat`) starts a fight. It runs before the
    /// hit takes the health (`actuallyHurt`), so the mob is still alive.
    pub fn record(&mut self, entry: Entry, tick: u32) {
        self.recheck(true, tick);
        let living_cause = entry.source.attacker.is_some();
        self.entries.push(entry);
        self.last_damage_time = tick;
        self.damage_count += 1;
        self.taking_damage = true;
        if !self.in_combat && living_cause {
            self.in_combat = true;
        }
    }
    /// How many health-taking hits this tracker has recorded, monotonically:
    /// the sculk scan posts one vibration per count it has not posted yet.
    pub fn damage_count(&self) -> u64 {
        self.damage_count
    }
    /// `CombatTracker.recheckStatus`: 100 ticks without a hit (300 in a
    /// fight) forget them all. Vanilla also forgets them once the mob is
    /// dead, after `die` has read them; Horizon's `die` runs after the tick,
    /// so a dead mob's hits stay for it.
    pub fn recheck(&mut self, alive: bool, tick: u32) {
        let reset = if self.in_combat { 300 } else { 100 };
        if alive && self.taking_damage && tick.wrapping_sub(self.last_damage_time) > reset {
            self.taking_damage = false;
            self.in_combat = false;
            self.entries.clear();
        }
    }
}

/// `Mob.doHurtTarget` with species overrides (`Creeper.doHurtTarget` returns `true` without
/// hurting; `Warden.doHurtTarget` plays its impact animation/sound and sets sonic-boom cooldown
/// before calling `Mob.doHurtTarget`). Returns `true` when the species override answered `true`
/// immediately without emitting a hit event; otherwise the caller reads `combat.hit_landed` after
/// dispatching `cx.events`.
pub fn do_hurt_target_any(m: &mut Mob, who: Who, cx: &mut Cx) -> bool {
    if m.species() == Species::Creeper {
        return true;
    }
    if m.species() == Species::Warden {
        super::warden::do_hurt_target(m, who, cx.w, cx.level, cx.events);
        return false;
    }
    do_hurt_target(m, who, cx);
    false
}

pub fn do_hurt_target(m: &mut Mob, who: Who, cx: &mut Cx) {
    if m.species() == Species::IronGolem {
        return super::golem::iron_hurt_target(m, who, cx);
    }
    if m.species() == Species::Bee {
        return super::bee::sting(m, who, cx);
    }
    if matches!(m.species(), Species::Hoglin | Species::Zoglin) {
        return super::piglin::hoglin_hurt_target(m, who, cx);
    }
    if m.species() == Species::Ravager {
        super::ravager::on_attack(m, cx.events);
    }
    if m.species() == Species::Panda {
        super::panda::bit(m);
    }
    if super::creaking::is_creaking(m) {
        super::creaking::on_attack(m, cx.events);
    }
    let amount = super::gear::attack_damage(m, cx.w.items);
    // The fall state the blow is struck at: the game's weapon-effects pass
    // runs at event delivery, after this tick's travel may have grown the
    // fall or a landing reset it, so the attack events carry it recorded
    // here, as `MaceHurtEnemyIfHit`'s `fall` does below.
    let motion = (m.fall_distance, m.extra.fall_flying);
    let from = [m.position.x, m.position.y, m.position.z];
    let source = Damage::mob(m.id, from).with_species(m.species());
    let first_event = cx.events.len();
    // `CaveSpider`, `Husk` and `WitherSkeleton.doHurtTarget` all test
    // `target instanceof LivingEntity`, so the effect reaches a mob the hit
    // lands on and not only the player.
    match m.species() {
        // CaveSpider.doHurtTarget: poison for 7 s on normal, 15 s on hard.
        Species::CaveSpider if cx.w.difficulty.base >= 2 => {
            cx.events.push(MobEvent::EffectPlayer {
                effect: "minecraft:poison",
                ticks: if cx.w.difficulty.base == 2 { 7 } else { 15 } * 20,
                amplifier: 0,
                ambient: false,
            })
        }
        // Husk.doHurtTarget: hunger for 140 ticks per whole point of the
        // local difficulty, only with an empty main hand.
        Species::Husk if m.extra.main_hand_id().is_none() => {
            let ticks = 140 * cx.w.difficulty.effective as i32;
            if ticks > 0 {
                cx.events.push(MobEvent::EffectPlayer {
                    effect: "minecraft:hunger",
                    ticks,
                    amplifier: 0,
                    ambient: false,
                })
            }
        }
        // Frostbite.doHurtTarget: freezing for 3 s on a living target.
        Species::Frostbite => cx.events.push(MobEvent::EffectPlayer {
            effect: "minecraft:freezing",
            ticks: 60,
            amplifier: 0,
            ambient: false,
        }),
        Species::WitherSkeleton => cx.events.push(MobEvent::EffectPlayer {
            effect: "minecraft:wither",
            ticks: 200,
            amplifier: 0,
            ambient: false,
        }),
        _ => {}
    }
    // `Mob.doHurtTarget`: the amount so far is
    // `getAttributeValue(ATTACK_DAMAGE)` (the mob's own value plus its held
    // weapon's attack-damage modifiers, in `gear::attack_damage`).
    // `EnchantmentHelper.modifyDamage` and the weapon's
    // `getAttackDamageBonus` (a mace's smash bonus) run over it in the
    // game, which reads the weapon's enchantments from the registry: the
    // attack events below carry this base amount with `motion` set.
    // The effect picked above goes with the hit: it applies only when the
    // target takes damage (a shield-blocked hit gives none), for a mob as for
    // the player, since those `doHurtTarget`s take any `LivingEntity`.
    let effect = cx.events[first_event..]
        .iter()
        .position(|e| matches!(e, MobEvent::EffectPlayer { .. }))
        .and_then(|k| match cx.events.remove(first_event + k) {
            MobEvent::EffectPlayer {
                effect,
                ticks,
                amplifier,
                ..
            } => Some((effect, ticks, amplifier)),
            _ => None,
        });
    match who {
        Who::Player => cx.events.push(cx.w.route_player_event(match effect {
            Some((effect, ticks, amplifier)) => MobEvent::AttackPlayerWithEffect {
                attacker: m.id,
                amount,
                from,
                effect,
                ticks,
                amplifier,
                motion: Some(motion),
            },
            None => MobEvent::AttackPlayer(amount, from, m.id, Some(motion)),
        })),
        Who::Mob(id) => cx.events.push(match effect {
            Some((effect, ticks, amplifier)) => MobEvent::AttackMobWithEffect {
                target: id,
                amount,
                source,
                effect,
                ticks,
                amplifier,
                motion: Some(motion),
            },
            None => MobEvent::AttackMob {
                target: id,
                amount,
                source,
                motion: Some(motion),
            },
        }),
    }
    // `Mob.doHurtTarget`, once `hurtServer` accepted the hit (`if (wasHurt)`):
    // `causeExtraKnockback(target, getKnockback(...))`, then
    // `EnchantmentHelper.doPostAttackEffects` (Fire Aspect's ignite). Both
    // follow the attack event and run only if it hurt. `getKnockback` is the
    // `attack_knockback` attribute plus the Knockback enchantment, halved; the
    // push goes along the attacker's facing through `LivingEntity.knockback`
    // (so the target's resistance applies), and slows the attacker.
    let power = (m.attrs.attack_knockback as f32 + super::gear::knockback(m) as f32) / 2.0;
    if power > 0.0 {
        use horizon_core::geometry::trig::Mth;
        cx.events
            .push(cx.w.route_player_event(MobEvent::KnockbackIfHit {
                attacker: m.id,
                target: who,
                power: f64::from(power),
                x: f64::from(m.yaw.to_radians().msin()),
                z: f64::from(-m.yaw.to_radians().mcos()),
                source,
            }));
    }
    // `weaponItem.hurtEnemy(target, this)` between the knockback and the
    // post-attack effects: only `MaceItem.hurtEnemy` acts (the fall stop of
    // a smash), and only when the blow landed and the target is living.
    // The fall stop itself runs here, at blow time and before this tick's
    // travel, as vanilla's does; the game confirms the blow landed (the
    // event below) and, if it did not, puts back the fall speed and the
    // impulse context the tick found (`hurtEnemy` never ran in vanilla).
    // The pre-blow state rides the event for that rollback.
    if super::gear::can_smash_attack(m) {
        // `MaceItem.calculateImpactPosition`: an earlier impact at or below
        // the attacker stays, else the attacker's own position.
        let impact = match m.impulse_impact_pos {
            Some(at) if m.is_ignoring_fall_damage() && at.y <= m.position.y => at,
            _ => m.position,
        };
        let prev_impulse = m.impulse_impact_pos.map(|at| [at.x, at.y, at.z]);
        let prev_grace = m.impulse_grace_time;
        let fall_velocity_y = m.velocity.y;
        m.velocity =
            horizon_core::geometry::Vec3::new(m.velocity.x, f64::from(0.01f32), m.velocity.z);
        m.set_ignore_fall_damage(true, Some(impact));
        cx.events
            .push(cx.w.route_player_event(MobEvent::MaceHurtEnemyIfHit {
                attacker: m.id,
                target: who,
                fall: m.fall_distance,
                impact: [impact.x, impact.y, impact.z],
                fall_velocity_y,
                prev_impulse,
                prev_grace,
            }));
    }
    let burn = super::gear::fire_aspect(m);
    if burn > 0 {
        cx.events
            .push(cx.w.route_player_event(MobEvent::IgniteIfHit(who, burn)));
    }
    // Overrides that don't call super (sting, ram, etc.) don't set this.
    // Creeper.doHurtTarget just returns true.
    if m.species() != Species::Creeper {
        cx.events.push(cx.w.set_last_hurt_mob(m.id, who, true));
    }
    // Mob.doHurtTarget ends with playAttackSound once the hit landed.
    if super::creaking::is_creaking(m) {
        m.voice("entity.creaking.attack", cx.events);
    }
    // Rabbit.playAttackSound: only the killer bunny.
    if m.species() == Species::Rabbit {
        super::rabbit::attack_sound(m, cx.events);
    }
    // Panda.playAttackSound: playSound(PANDA_BITE, 1.0, 1.0).
    if m.species() == Species::Panda && !m.silent {
        let at = [m.position.x, m.position.y, m.position.z];
        cx.events
            .push(MobEvent::Sound("entity.panda.bite", at, 1.0, 1.0));
    }
    // Axolotl.playAttackSound: playSound(AXOLOTL_ATTACK, 1.0, 1.0). For a mob
    // target `mob_hits_mob` plays it, once the bite hurt.
    if m.species() == Species::Axolotl && !m.silent && !matches!(who, Who::Mob(_)) {
        let at = [m.position.x, m.position.y, m.position.z];
        cx.events
            .push(MobEvent::Sound("entity.axolotl.attack", at, 1.0, 1.0));
    }
    // Dolphin.playAttackSound: playSound(DOLPHIN_ATTACK, 1.0, 1.0), once
    // the blow landed. A dolphin that is hurt takes its attacker as a target
    // and strikes with the melee goal, so its bite is heard as it lands.
    if m.species() == Species::Dolphin && !m.silent {
        let at = [m.position.x, m.position.y, m.position.z];
        cx.events
            .push(MobEvent::Sound("entity.dolphin.attack", at, 1.0, 1.0));
    }
    // `Zombie.doHurtTarget` (every zombie): drawn here, lit if the blow hurt.
    // Queue this after the attack so the handler reads this blow's hit outcome.
    let difficulty = cx.w.difficulty.effective;
    if m.is_on_fire()
        && m.extra.main_hand_id().is_none()
        && super::doors::is_zombie(m.species())
        && m.random.next_float() < difficulty * 0.3
    {
        cx.events
            .push(cx.w.route_player_event(MobEvent::IgniteIfHit(who, 2 * difficulty as i32)));
    }
    // `Mob.doHurtTarget` ends with `postPiercingAttack()`, unconditional on
    // the blow landing: the held weapon's `post_piercing_attack` effects
    // (Lunge's dash) run in the game, which reads the enchantment
    // definitions. Gated here only on the main hand carrying enchantments
    // at all, as vanilla's helper finds none to run on a plain weapon.
    if super::gear::main_hand_enchanted(m) {
        cx.events
            .push(cx.w.route_player_event(MobEvent::PostPiercingAttack {
                attacker: m.id,
                player_target: who == Who::Player,
            }));
    }
    let _ = Fluid::None;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mobs::{DamageKind, Who};

    fn hit(attacker: Option<Who>) -> Entry {
        Entry {
            source: Damage {
                kind: DamageKind::MobAttack,
                attacker,
                from: None,
                attacker_species: None,
                direct: false,
                direct_on_fire: false,
            },
            damage: 2.0,
            in_water: false,
            fall_distance: 0.0,
        }
    }

    #[test]
    fn old_hits_are_forgotten_after_100_ticks_or_300_in_a_fight() {
        let mut t = Tracker::default();
        t.record(hit(None), 10);
        t.recheck(true, 110);
        assert_eq!(t.entries.len(), 1, "100 ticks later it still remembers");
        t.recheck(true, 111);
        assert!(t.entries.is_empty());
        t.record(hit(Some(Who::Mob(7))), 200);
        assert!(t.in_combat);
        t.recheck(true, 500);
        assert_eq!(t.entries.len(), 1, "a fight is remembered for 300 ticks");
        t.record(hit(None), 501);
        assert_eq!(t.entries.len(), 1, "the new hit comes after forgetting");
        assert!(!t.in_combat);
    }

    #[test]
    fn a_dead_mob_keeps_its_hits_for_its_death_message() {
        let mut t = Tracker::default();
        t.record(hit(Some(Who::Mob(7))), 0);
        t.recheck(false, 1000);
        assert_eq!(t.entries.len(), 1);
    }
}

//! Axolotl-specific damage, animation and prey rules; activities live in animal_brain.
use super::{Mob, MobEvent, MobWorld, Species, Who, animal_brain, keyframes::AnimationState};
use horizon_core::random::RandomSource;
pub const PLAY_DEAD_TICKS: i32 = 200;
pub const HUNTING_COOLDOWN: i64 = 2400;
/// `Axolotl.getMaxAirSupply`.
pub const MAX_AIR: i32 = 6000;

/// AxolotlAttackablesSensor: always-hostile targets bypass the hunting cooldown.
pub fn prey_eligible(
    distance: f64,
    water: bool,
    hostile: bool,
    hunt: bool,
    cooldown: bool,
    attackable: bool,
) -> bool {
    distance <= 64.0 && water && (hostile || hunt && !cooldown) && attackable
}
/// Preserve the ordered random draws in Axolotl.hurtServer, even out of water.
fn roll_play_dead(
    random: &mut impl RandomSource,
    no_ai: bool,
    health: f32,
    max: f32,
    damage: f32,
    water: bool,
    entity_source: bool,
    already: bool,
) -> bool {
    !no_ai
        && random.next_int_bound(3).unwrap_or(0) == 0
        && ((random.next_int_bound(3).unwrap_or(0) as f32) < damage || health / max < 0.5)
        && damage < health
        && water
        && entity_source
        && !already
}
pub fn before_damage(m: &mut Mob, damage: f32, source: &super::Damage) {
    if m.species() != Species::Axolotl {
        return;
    }
    let playing = m.extra.axolotl.playing_dead;
    if roll_play_dead(
        &mut m.random,
        m.no_ai,
        m.health,
        m.attrs.max_health,
        damage,
        m.fluids.in_water,
        // `Axolotl.hurtServer`: `getEntity() != null || getDirectEntity() != null`.
        source.attacker.is_some() || source.has_direct_entity(),
        playing,
    ) {
        animal_brain::set_play_dead(m);
    }
}
pub fn is_playing_dead(m: &Mob) -> bool {
    m.species() == Species::Axolotl && m.extra.axolotl.playing_dead
}
/// Axolotl.onStopAttacking: help the player whose last damage killed the
/// target (`lastDamageSource.getEntity()`, the player who last hurt it), when
/// they are among the players within 20 blocks of its box.
pub fn on_stop_attacking(m: &Mob, w: &MobWorld, target: Who, events: &mut Vec<MobEvent>) {
    if let Who::Mob(id) = target
        && let Some(s) = w.seen(id)
        && !s.alive
        && s.last_damage
            .is_some_and(|d| d.attacker == Some(Who::Player))
        && let Some(killer) = w.hurt_by_player(id)
        && w.player_view(killer).is_some_and(|p| {
            m.bounds()
                .inflate(horizon_core::geometry::Vec3::new(20.0, 20.0, 20.0))
                .intersects(p.bounds)
        })
    {
        events.push(w.route_to_player(killer, MobEvent::AxolotlSupportPlayer { mob: m.id }));
    }
}
/// BinaryAnimator(10, IN_OUT_SINE), plus the seven exclusive baby animation states.
#[derive(Clone, Debug, Default)]
pub struct Animation {
    pub playing_dead: bool,
    old: [u8; 4],
    value: [u8; 4],
    pub states: [AnimationState; 7],
}
impl Animation {
    pub fn tick(&mut self, baby: bool, water: bool, ground: bool, moving: bool, age: f32) {
        self.old = self.value;
        let flags = [
            self.playing_dead,
            !self.playing_dead && water,
            !self.playing_dead && !water && ground,
            moving,
        ];
        for (v, on) in self.value.iter_mut().zip(flags) {
            *v = if on {
                (*v + 1).min(10)
            } else {
                v.saturating_sub(1)
            };
        }
        if baby {
            let selected = if self.playing_dead {
                6
            } else if moving {
                if water && !ground {
                    1
                } else if !water && ground {
                    0
                } else {
                    2
                }
            } else if water && !ground {
                4
            } else if water && ground {
                5
            } else {
                3
            };
            for (i, state) in self.states.iter_mut().enumerate() {
                if i == selected {
                    state.start_if_stopped(age);
                } else {
                    state.stop();
                }
            }
        }
    }
    pub fn factor(&self, i: usize, partial: f32) -> f32 {
        let x = (f32::from(self.old[i])
            + (f32::from(self.value[i]) - f32::from(self.old[i])) * partial)
            / 10.0;
        ((1.0 - horizon_core::jmath::cos(f64::from(x) * std::f64::consts::PI)) / 2.0) as f32
    }
}
pub fn tick_animation(m: &mut Mob) {
    if m.species() != Species::Axolotl {
        return;
    }
    let moving =
        m.limb_speed > 1.0e-5 || m.yaw != m.previous_yaw || m.head_pitch != m.previous_head_pitch;
    let baby = m.is_baby();
    m.extra
        .axolotl
        .tick(baby, m.fluids.in_water, m.on_ground, moving, m.age as f32);
}
#[cfg(test)]
mod axolotl_parity_tests {
    use super::*;
    use horizon_core::random::LegacyRandom;
    #[test]
    fn prey_water_range_and_cooldown_match_native() {
        assert!(prey_eligible(64.0, true, false, true, false, true));
        assert!(!prey_eligible(64.01, true, false, true, false, true));
        assert!(!prey_eligible(4.0, false, true, true, false, true));
        assert!(!prey_eligible(4.0, true, false, true, true, true));
        assert!(prey_eligible(4.0, true, true, false, true, true));
        assert!(!prey_eligible(4.0, true, false, false, false, true));
        assert!(!prey_eligible(4.0, true, true, true, false, false));
    }
    #[test]
    fn damage_roll_matches_native_draw_order_and_gates() {
        for seed in 0..100 {
            for (water, entity, already, no_ai) in [
                (true, true, false, false),
                (false, true, false, false),
                (true, false, false, false),
                (true, true, true, false),
                (true, true, false, true),
            ] {
                let mut expected = LegacyRandom::new(seed);
                let mut actual = LegacyRandom::new(seed);
                let result = !no_ai
                    && expected.next_int_bound(3).unwrap() == 0
                    && ((expected.next_int_bound(3).unwrap() as f32) < 2.0 || 4.0f32 / 14.0 < 0.5)
                    && 2.0 < 4.0
                    && water
                    && entity
                    && !already;
                assert_eq!(
                    roll_play_dead(&mut actual, no_ai, 4.0, 14.0, 2.0, water, entity, already),
                    result
                );
                assert_eq!(actual.next_int(), expected.next_int());
            }
        }
    }
    /// `Axolotl.hurtServer` reads `getEntity() != null || getDirectEntity()
    /// != null`: a falling block or anvil is its own direct entity, so it
    /// counts even with no living attacker once the falling walk records it
    /// (`direct`), while the bare kind — `/damage` with no `by`/`cause` —
    /// and environmental and fall damage have neither.
    #[test]
    fn direct_entity_covers_falling_sources_without_an_attacker() {
        use crate::mobs::{Damage, DamageKind};
        for kind in [
            DamageKind::FallingBlock,
            DamageKind::FallingAnvil,
            DamageKind::FallingStalactite,
        ] {
            assert!(!Damage::of(kind).has_direct_entity(), "{kind:?}");
            assert!(
                Damage {
                    direct: true,
                    ..Damage::of(kind)
                }
                .has_direct_entity(),
                "{kind:?}"
            );
        }
        for kind in [
            DamageKind::Fall,
            DamageKind::Lava,
            DamageKind::Drown,
            DamageKind::Generic,
            DamageKind::Magic,
            DamageKind::IndirectMagic,
        ] {
            assert!(!Damage::of(kind).has_direct_entity(), "{kind:?}");
        }
        // A melee factory's direct entity is its attacker; without one (a
        // bare kind) there is none.
        assert!(!Damage::of(DamageKind::MobAttack).has_direct_entity());
        assert!(Damage::mob(3, [0.0, 0.0, 0.0]).has_direct_entity());
        // A potion is its own direct entity, a dispenser's too.
        assert!(Damage::indirect_magic(None, [0.0; 3]).has_direct_entity());
    }
    /// An ownerless primed TNT's blast has the TNT itself as its direct
    /// entity and no causing entity (`DamageSources.explosion(tnt, null)`),
    /// so an axolotl in water rolls play-dead for it exactly as for a melee
    /// hit; a blast with neither (a bed) does not.
    #[test]
    fn an_ownerless_tnt_blast_rolls_play_dead() {
        use crate::mobs::{Damage, DamageKind, Species};
        use horizon_core::geometry::Vec3;
        use std::sync::Arc;
        fn axolotl() -> Mob {
            let mut kind = crate::mobs::sensor_scan_tests::kind();
            let def = Arc::make_mut(&mut kind);
            def.id = "minecraft:axolotl".into();
            def.species = Species::Axolotl;
            let mut m = Mob::new(7, kind, Vec3::ZERO, 0.0);
            m.fluids.in_water = true;
            m.health = 4.0;
            m
        }
        let tnt = Damage {
            kind: DamageKind::Explosion,
            attacker: None,
            from: Some([0.0, 0.0, 0.0]),
            attacker_species: None,
            direct: true,
            direct_on_fire: false,
        };
        assert!(tnt.has_direct_entity());
        let mut m = axolotl();
        let mut seed = None;
        for try_seed in 0..200 {
            m.random.set_seed(try_seed);
            before_damage(&mut m, 2.0, &tnt);
            if crate::mobs::animal_brain::mem_ref(&m)
                .is_some_and(|mem| mem.play_dead_ticks.present())
            {
                seed = Some(try_seed);
                break;
            }
        }
        let seed = seed.expect("a seed whose roll plays dead");
        // The same blast with no direct entity (a bed) never rolls it.
        let mut m = axolotl();
        m.random.set_seed(seed);
        before_damage(
            &mut m,
            2.0,
            &Damage {
                direct: false,
                ..tnt
            },
        );
        assert!(
            crate::mobs::animal_brain::mem_ref(&m).is_none_or(|mem| !mem.play_dead_ticks.present()),
            "a blast with neither entity does not play dead"
        );
    }
    #[test]
    fn playing_dead_eases_and_selects_exclusive_baby_pose() {
        let mut x = Animation {
            playing_dead: true,
            ..Animation::default()
        };
        for _ in 0..10 {
            x.tick(true, true, true, true, 20.0);
        }
        assert_eq!(x.factor(0, 1.0), 1.0);
        assert_eq!(x.factor(1, 1.0), 0.0);
        assert_eq!(x.states.iter().filter(|s| s.started.is_some()).count(), 1);
        assert!(x.states[6].started.is_some());
        x.playing_dead = false;
        for _ in 0..10 {
            x.tick(true, true, false, true, 30.0);
        }
        assert_eq!(x.factor(0, 1.0), 0.0);
        assert_eq!(x.factor(1, 1.0), 1.0);
        assert!(x.states[1].started.is_some());
    }
}

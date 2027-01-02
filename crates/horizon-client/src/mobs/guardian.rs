//! Guardians and elder guardians (`Guardian`, `ElderGuardian`): the laser
//! charging for 80 (60) ticks before it strikes, spikes that hurt melee
//! attackers while still, flopping on land, the swimming move control, and
//! the elder's mining fatigue curse every minute.
use super::{
    Damage, DamageKind, Mob, MobEvent, MobWorld, Species, Who,
    anim::{Poses, State},
    control::{MoveKind, Operation, rotlerp},
    goals::{
        Cx, Goal, LOOK, LookAtPlayer, MOVE, NearestTarget, Prey, RandomLookAround, Stroll,
        goal_clone,
    },
    nav::NavKind,
    path::PathType,
    trader::MoveTowardsRestriction,
};
use crate::health::DamageLevel;
use horizon_core::{
    geometry::{
        Vec3,
        trig::{self, Mth},
    },
    jmath,
    random::RandomSource,
};
use horizon_world::move_gate::MoveGate;
use std::f32::consts::PI;

// Guardian state: `flag` an active beam target (DATA_ID_ATTACK_TARGET),
// `flag2` moving (DATA_ID_MOVING), `counter2` the client attack time.
// AnimState slots: tail animation, its speed, spikes animation.
pub const TAIL: usize = 0;
const TAIL_SPEED: usize = 1;
pub const SPIKES: usize = 2;
const EYE_X: usize = 3;
const EYE_Y: usize = 4;

pub fn is_elder(m: &Mob) -> bool {
    m.species() == Species::ElderGuardian
}
/// `Guardian.class` for `LookAtPlayerGoal`: an elder guardian is a guardian.
const GUARDIAN_CLASS: &[Species] = &[Species::Guardian, Species::ElderGuardian];
fn attack_duration(m: &Mob) -> i32 {
    if is_elder(m) { 60 } else { 80 }
}
pub fn register(m: &mut Mob) {
    m.ai.mov.kind = MoveKind::Custom;
    m.ai.nav.kind = NavKind::Water { breach: false };
    m.set_malus(PathType::Water, 0.0);
    let t = m.random.next_float();
    m.anim.v[TAIL] = t;
    m.anim.vo[TAIL] = t;
    let elder = is_elder(m);
    if elder {
        m.persistent = true;
    }
    let g = &mut m.ai.goals;
    g.add(4, GuardianAttack { attack_time: 0 });
    g.add(5, MoveTowardsRestriction::new(1.0).looking());
    g.add(
        7,
        Stroll::new(1.0)
            .interval(if elder { 400 } else { 80 })
            .looking(),
    );
    g.add(8, LookAtPlayer::new(8.0));
    // `LookAtPlayerGoal(this, Guardian.class, 12.0F, 0.01F)`: the elder
    // guardians inherit the goal, so its class matches them too.
    g.add(
        8,
        LookAtPlayer::species(GUARDIAN_CLASS, 12.0).probability(0.01),
    );
    g.add(9, RandomLookAround::default());
    // `NearestAttackableTargetGoal<>(this, LivingEntity.class, 10, true,
    // false, GuardianAttackSelector)`: one search over players, squid and
    // axolotls beyond 3 blocks, keeping the nearest of them all.
    m.ai.targets.add(
        1,
        NearestTarget::new(
            Prey::PlayerOrSpecies(vec![Species::Squid, Species::GlowSquid, Species::Axolotl]),
            true,
        )
        .beyond(9.0),
    );
}
/// `GuardianAttackGoal`.
#[derive(Clone, Debug)]
struct GuardianAttack {
    attack_time: i32,
}
impl Goal for GuardianAttack {
    goal_clone!();
    fn flags(&self) -> u8 {
        MOVE | LOOK
    }
    fn every_tick(&self) -> bool {
        true
    }
    /// `GuardianAttackGoal.stop`: the guardian strolls as soon as the beam ends.
    fn strolls_on_stop(&self) -> bool {
        true
    }
    fn can_use(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        m.target_info(cx.w).is_some_and(|t| t.alive)
    }
    fn can_continue(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        self.can_use(m, cx)
            && (is_elder(m)
                || m.target_info(cx.w)
                    .is_some_and(|t| t.position.distance_squared(m.position) > 9.0))
    }
    fn start(&mut self, m: &mut Mob, cx: &mut Cx) {
        self.attack_time = -10;
        m.ai.nav.stop();
        if let Some(t) = m.target_info(cx.w) {
            m.look_at_speed([t.position.x, t.eye_y, t.position.z], 90.0, 90.0);
        }
    }
    fn stop(&mut self, m: &mut Mob, cx: &mut Cx) {
        m.extra.flag = false;
        m.set_ai_target(cx.w, None);
    }
    fn tick(&mut self, m: &mut Mob, cx: &mut Cx) {
        let (Some(who), Some(t)) = (m.ai.target, m.target_info(cx.w)) else {
            return;
        };
        m.ai.nav.stop();
        m.look_at_speed([t.position.x, t.eye_y, t.position.z], 90.0, 90.0);
        if !m.sees(cx.w, who) {
            m.set_ai_target(cx.w, None);
            return;
        }
        self.attack_time += 1;
        if self.attack_time == 0 {
            m.extra.flag = true;
            m.extra.counter2 = 0;
            // Entity event 21: the attack sound loop starts on the clients.
            if !m.silent {
                cx.events.push(MobEvent::EntityEvent {
                    mob: m.id,
                    event: 21,
                    at: [m.position.x, m.position.y, m.position.z],
                });
            }
        } else if self.attack_time >= attack_duration(m) {
            // Indirect magic (1, +2 on Hard, +2 for the elder), then
            // doHurtTarget.
            let magic = 1.0
                + if cx.w.difficulty.hard { 2.0 } else { 0.0 }
                + if is_elder(m) { 2.0 } else { 0.0 };
            let from = [m.position.x, m.position.y, m.position.z];
            match who {
                Who::Player => cx
                    .events
                    .push(cx.w.route_player_event(MobEvent::DamagePlayer {
                        amount: magic,
                        from,
                        kind: "minecraft:indirect_magic",
                        // The laser is `hurtServer` only; `doHurtTarget`'s
                        // melee hit that follows runs the post-attack effects.
                        attack: false,
                        wielder: None,
                    })),
                Who::Mob(id) => cx.events.push(MobEvent::DamageMob {
                    target: id,
                    amount: magic,
                    source: Damage {
                        kind: DamageKind::Magic,
                        attacker: Some(Who::Mob(m.id)),
                        from: Some(from),
                        attacker_species: Some(m.species()),
                        direct: false,
                        direct_on_fire: false,
                    },
                }),
            }
            super::ai::do_hurt_target(m, who, cx);
            m.set_ai_target(cx.w, None);
        }
    }
}
/// `GuardianMoveControl`: swim straight at the wanted point with a wobble,
/// looking ahead.
pub fn move_control(m: &mut Mob) {
    let moving = m.ai.mov.operation == Operation::MoveTo && !m.ai.nav.is_done();
    if !moving {
        m.set_speed(0.0);
        m.extra.flag2 = false;
        return;
    }
    let [wx, wy, wz] = m.ai.mov.wanted;
    let d = Vec3::new(wx - m.position.x, wy - m.position.y, wz - m.position.z);
    let length = (d.x * d.x + d.y * d.y + d.z * d.z).sqrt();
    let (xd, yd, zd) = (d.x / length, d.y / length, d.z / length);
    let y_rot = (trig::atan2(d.z, d.x) * f64::from(trig::RAD_TO_DEG)) as f32 - 90.0;
    m.yaw = rotlerp(m.yaw, y_rot, 90.0);
    m.body_yaw = m.yaw;
    let target = (m.ai.mov.speed_modifier * m.movement_speed()) as f32;
    let speed = m.ai.speed + (target - m.ai.speed) * 0.125;
    m.set_speed(speed);
    let t = f64::from(m.age as i32 + m.id as i32);
    let push = jmath::sin(t * 0.5) * 0.05;
    // `Math.cos` and `Math.sin`, not the `Mth` table.
    let yaw = f64::from(m.yaw * trig::DEG_TO_RAD);
    let (cos, sin) = (jmath::cos(yaw), jmath::sin(yaw));
    let y_push = jmath::sin(t * 0.75) * 0.05;
    m.velocity = m.velocity.add_vector(Vec3::new(
        push * cos,
        y_push * (sin + cos) * 0.25 + f64::from(speed) * yd * 0.1,
        push * sin,
    ));
    let new_look = [
        m.position.x + xd * 2.0,
        m.eye_y() + yd / length,
        m.position.z + zd * 2.0,
    ];
    let old = if m.ai.look.cooldown > 0 {
        m.ai.look.wanted
    } else {
        new_look
    };
    let lerp = |a: f64, b: f64| a + (b - a) * 0.125;
    m.look_at_speed(
        [
            lerp(old[0], new_look[0]),
            lerp(old[1], new_look[1]),
            lerp(old[2], new_look[2]),
        ],
        10.0,
        40.0,
    );
    m.extra.flag2 = true;
}
/// `Guardian.travelInWater`; on land the usual travel.
pub fn travel(
    m: &mut Mob,
    w: &MobWorld,
    level: &mut DamageLevel<'_>,
    input: Vec3,
    events: &mut Vec<MobEvent>,
) -> bool {
    if !m.moves_as_in_water() {
        return false;
    }
    m.move_relative(0.1, input);
    m.do_move(w, level, events, &mut MoveGate::new());
    m.velocity = m.velocity.scale(0.9);
    if !m.extra.flag2 && m.ai.target.is_none() {
        m.velocity.y -= 0.005;
    }
    true
}
/// `Guardian.aiStep`'s `clientSideTailAnimation` and
/// `clientSideSpikesAnimation` (the server's and a client's).
pub fn tail_and_spikes(m: &mut Mob) {
    let moving = m.extra.flag2;
    let in_water = m.fluids.in_water;
    // Tail and spikes (clientSideTailAnimation / clientSideSpikesAnimation).
    let a = &mut m.anim;
    let speed = &mut a.v[TAIL_SPEED];
    if !in_water {
        *speed = 2.0;
    } else if moving {
        if *speed < 0.5 {
            *speed = 4.0;
        } else {
            *speed += (0.5 - *speed) * 0.1;
        }
    } else {
        *speed += (0.125 - *speed) * 0.2;
    }
    a.v[TAIL] += a.v[TAIL_SPEED];
    if !in_water {
        a.v[SPIKES] = m.random.next_float();
    } else if moving {
        a.v[SPIKES] += (0.0 - a.v[SPIKES]) * 0.25;
    } else {
        a.v[SPIKES] += (1.0 - a.v[SPIKES]) * 0.06;
    }
}
/// `Guardian.aiStep`'s client flop sound (`getFlopSound` by kind):
/// out of water, moving up after the ground was touched while falling
/// (`clientSideTouchedGround`), and not silent, `playLocalSound` at the
/// guardian. A server's `playLocalSound` is empty, so both this copy (the
/// window's own, in `ai_step`) and a remote client's copy play a
/// `LocalSound`; nobody is sent the sound. `can_stand_below` is vanilla's
/// `loadedAndEntityCanStandOn(blockPosition().below(), this)`.
pub fn client_flop(m: &mut Mob, can_stand_below: bool, events: &mut Vec<MobEvent>) {
    if m.fluids.in_water {
        return;
    }
    let up = m.velocity.y;
    if up > 0.0 && m.extra.guardian_touched_ground && !m.silent {
        events.push(MobEvent::LocalSound(
            if is_elder(m) {
                "entity.elder_guardian.flop"
            } else {
                "entity.guardian.flop"
            },
            [m.position.x, m.position.y, m.position.z],
            1.0,
            1.0,
        ));
    }
    m.extra.guardian_touched_ground = up < 0.0 && can_stand_below;
}
/// Whether `pos` (the block below the feet) can be stood on, as
/// `loadedAndEntityCanStandOnFace(pos, entity, UP)` asks it.
fn can_stand_below(m: &Mob, w: &MobWorld) -> bool {
    let below = horizon_core::position::BlockPos::new(
        m.position.x.floor() as i32,
        m.position.y.floor() as i32 - 1,
        m.position.z.floor() as i32,
    );
    crate::collisions::projectile_can_stand_on(w.world, w.collision, below, m.position.y)
}
/// `Guardian.aiStep`: the client animations, air, flopping on land and the
/// beam's clock. The spikes are in [`hurt_server`].
pub fn ai_step(m: &mut Mob, w: &MobWorld, events: &mut Vec<MobEvent>) {
    if !m.alive() {
        return;
    }
    let in_water = m.fluids.in_water;
    tail_and_spikes(m);
    client_tick(m);
    // The client branch's flop check runs before the on-ground bounce
    // below, as in vanilla's `aiStep`.
    let standable = !in_water && can_stand_below(m, w);
    client_flop(m, standable, events);
    if in_water {
        m.air = 300;
    } else if m.on_ground {
        let r = &mut m.random;
        let (x, z) = (r.next_float() * 2.0 - 1.0, r.next_float() * 2.0 - 1.0);
        m.velocity = m
            .velocity
            .add_vector(Vec3::new(f64::from(x) * 0.4, 0.5, f64::from(z) * 0.4));
        m.yaw = m.random.next_float() * 360.0;
        m.on_ground = false;
    }
    if m.extra.flag {
        m.yaw = m.head_yaw;
    }
    // The eye follows the active target, else the player (the camera).
    let look = match m.target_info(w).filter(|_| m.extra.flag) {
        Some(t) => Some([t.position.x, t.eye_y, t.position.z]),
        None => w.selected_player().map(|p| p.eye),
    };
    if let Some(look) = look {
        look_at(m, look);
    }
}
/// `Guardian.hurtServer`: a guardian that is not moving hurts the living thing
/// that hit it for 2, before `LivingEntity.hurtServer`'s guards (a blow it
/// refuses draws the spikes too). `#avoids_guardian_thorns` (magic, thorns,
/// explosions) is exempt, and so is a projectile: its direct entity is not
/// living, though its owner is what `Damage::attacker` names. The kinds below
/// are the ones whose direct entity is the living attacker itself (a player's
/// blow, a mob's melee, a bee's sting, a warden's boom).
pub fn hurt_server(m: &mut Mob, d: &Damage) {
    if !m.extra.flag2
        && matches!(
            d.kind,
            DamageKind::PlayerAttack
                | DamageKind::MaceSmash
                | DamageKind::Spear
                | DamageKind::MobAttack
                | DamageKind::MobAttackNoAggro
                | DamageKind::Sting
                | DamageKind::SonicBoom
        )
    {
        let from = [m.position.x, m.position.y, m.position.z];
        match d.attacker {
            Some(Who::Player) => m.outbox.push(MobEvent::DamagePlayer {
                amount: 2.0,
                from,
                kind: "minecraft:thorns",
                attack: false,
                wielder: None,
            }),
            Some(Who::Mob(id)) => m.outbox.push(MobEvent::DamageMob {
                target: id,
                amount: 2.0,
                source: Damage {
                    kind: DamageKind::Thorns,
                    attacker: Some(Who::Mob(m.id)),
                    from: Some(from),
                    attacker_species: Some(m.species()),
                    direct: true,
                    direct_on_fire: false,
                },
            }),
            None => {}
        }
    }
    // `Guardian.hurtServer`: after the spikes, any hurt at all triggers the
    // stroll, before `super.hurtServer`'s guards.
    m.ai.goals.trigger_stroll();
}
/// `GuardianModel.setupAnim`'s eye: it follows `look` (the attack target's
/// eye, else the camera's), from where the guardian faces.
pub fn look_at(m: &mut Mob, look: [f64; 3]) {
    m.anim.v[EYE_Y] = if look[1] - m.eye_y() > 0.0 { 0.0 } else { 1.0 };
    let yaw = m.head_yaw.to_radians();
    let pitch = m.head_pitch.to_radians();
    let view = [-yaw.msin() * pitch.mcos(), yaw.mcos() * pitch.mcos()];
    let d = [m.position.x - look[0], m.position.z - look[2]];
    let len = (d[0] * d[0] + d[1] * d[1]).sqrt().max(1e-9);
    let (dx, dz) = ((d[0] / len) as f32, (d[1] / len) as f32);
    // Vec3.yRot(pi / 2) of the direction from the target.
    let side = [dz, -dx];
    let dot = view[0] * side[0] + view[1] * side[1];
    m.anim.v[EYE_X] = dot.abs().sqrt() * 2.0 * dot.signum();
}
/// The GUARDIAN_ELDER_EFFECT parameter of an elder's curse
/// (`isSilent() ? 0.0F : 1.0F`); the client plays the curse sound only for 1.
pub fn elder_curse_param(silent: bool) -> f32 {
    if silent { 0.0 } else { 1.0 }
}
/// `ElderGuardian.customServerAiStep`: every minute, mining fatigue III for
/// players within 50 blocks; a home within 16 blocks.
pub fn elder_server_ai_step(m: &mut Mob, cx: &mut Cx) {
    let delta = i64::from(super::dab::ai_step_ticks(m));
    let end = i64::from(m.age) + i64::from(m.id);
    if end.div_euclid(1200) > (end - delta).div_euclid(1200) {
        cx.events.push(MobEvent::ElderCurse {
            mob: m.id,
            at: [m.position.x, m.position.y, m.position.z],
            silent: m.silent,
        });
    }
    if m.ai.home.is_none() {
        m.ai.home = Some((
            [
                m.position.x.floor() as i32,
                m.position.y.floor() as i32,
                m.position.z.floor() as i32,
            ],
            16,
        ));
    }
}
#[cfg(test)]
mod elder_home_tests {
    use super::*;
    use crate::mobs::world::with_test_world;
    use std::sync::Arc;

    /// `ElderGuardian.customServerAiStep`: with no home yet, `setHomeTo(blockPosition(), 16)`,
    /// the restriction its wandering goals read (`Mob::restricted`); a home it has is kept.
    #[test]
    #[ignore = "daily"]
    fn an_elder_guardian_homes_where_it_stands() {
        assert!(
            with_test_world(&[], |w, types| {
                let kind = Arc::new(types.types["minecraft:elder_guardian"].clone());
                let mut test_level = crate::health::TestLevel::new(0);
                let mut level = test_level.level();
                let mut events = Vec::new();
                let mut m = Mob::new(1, kind.clone(), Vec3::new(10.7, 64.2, -20.9), 0.0);
                elder_server_ai_step(
                    &mut m,
                    &mut Cx {
                        w,
                        level: &mut level,
                        events: &mut events,
                    },
                );
                assert_eq!(m.ai.home, Some(([10, 64, -21], 16)));
                assert!(!m.restricted(0.0, [20, 64, -21]));
                assert!(m.restricted(0.0, [27, 64, -21]));

                let mut kept = Mob::new(2, kind, Vec3::new(10.0, 64.0, 20.0), 0.0);
                kept.ai.home = Some(([100, 50, 100], 24));
                elder_server_ai_step(
                    &mut kept,
                    &mut Cx {
                        w,
                        level: &mut level,
                        events: &mut events,
                    },
                );
                assert_eq!(kept.ai.home, Some(([100, 50, 100], 24)));
            }),
            "vanilla data is missing"
        );
    }

    /// `ElderGuardian.customServerAiStep`: on its minute (`(tickCount + getId()) % 1200 == 0`)
    /// the curse goes out with `isSilent() ? 0.0F : 1.0F`, and
    /// `ClientPacketListener.handleGameEvent` plays the curse sound only for 1.
    #[test]
    #[ignore = "daily"]
    fn a_silent_elder_guardian_curses_without_the_sound() {
        assert!(
            with_test_world(&[], |w, types| {
                let kind = Arc::new(types.types["minecraft:elder_guardian"].clone());
                let mut fixture = crate::health::TestLevel::new(0);
                let mut level = fixture.level();
                for silent in [false, true] {
                    let mut events = Vec::new();
                    let mut m = Mob::new(1200, kind.clone(), Vec3::new(0.5, 64.0, 0.5), 0.0);
                    m.silent = silent;
                    elder_server_ai_step(
                        &mut m,
                        &mut Cx {
                            w,
                            level: &mut level,
                            events: &mut events,
                        },
                    );
                    let curses: Vec<_> = events
                        .iter()
                        .filter_map(|e| match e {
                            MobEvent::ElderCurse { silent, .. } => Some(*silent),
                            _ => None,
                        })
                        .collect();
                    assert_eq!(curses, [silent]);
                }
            }),
            "vanilla data is missing"
        );
        assert_eq!(elder_curse_param(false), 1.0);
        assert_eq!(elder_curse_param(true), 0.0);
    }
}
#[cfg(test)]
mod flop_tests {
    use super::*;

    fn guardian(species: Species, id: &str) -> Mob {
        let mut kind = crate::mobs::sensor_scan_tests::kind();
        let guardian = std::sync::Arc::make_mut(&mut kind);
        guardian.id = id.into();
        guardian.species = species;
        Mob::new(1, kind, Vec3::new(0.5, 64.0, 0.5), 0.0)
    }

    /// `Guardian.aiStep`'s client flop: falling onto standable ground sets
    /// `clientSideTouchedGround`, and the next tick moving up plays the
    /// local flop once — not while silent, not in water.
    #[test]
    fn falling_then_rising_flops_once() {
        let mut m = guardian(Species::Guardian, "minecraft:guardian");
        let mut events = Vec::new();
        m.velocity = Vec3::new(0.0, -1.0, 0.0);
        client_flop(&mut m, true, &mut events);
        assert!(events.is_empty(), "{events:?}");
        assert!(m.extra.guardian_touched_ground);
        m.velocity = Vec3::new(0.0, 0.5, 0.0);
        client_flop(&mut m, true, &mut events);
        assert_eq!(events.len(), 1, "{events:?}");
        assert!(matches!(
            &events[0],
            MobEvent::LocalSound("entity.guardian.flop", _, 1.0, 1.0)
        ));
        assert!(!m.extra.guardian_touched_ground);
        // Still rising, but the ground touch is spent.
        client_flop(&mut m, true, &mut events);
        assert_eq!(events.len(), 1, "{events:?}");
        // A silent guardian touches and rises without the sound.
        m.silent = true;
        m.velocity = Vec3::new(0.0, -1.0, 0.0);
        client_flop(&mut m, true, &mut events);
        m.velocity = Vec3::new(0.0, 0.5, 0.0);
        client_flop(&mut m, true, &mut events);
        assert_eq!(events.len(), 1, "{events:?}");
        // In water the touch is never taken.
        m.silent = false;
        m.fluids.in_water = true;
        m.velocity = Vec3::new(0.0, -1.0, 0.0);
        client_flop(&mut m, true, &mut events);
        assert!(!m.extra.guardian_touched_ground);
    }

    #[test]
    fn an_elder_flops_with_its_own_sound() {
        let mut m = guardian(Species::ElderGuardian, "minecraft:elder_guardian");
        m.extra.guardian_touched_ground = true;
        m.velocity = Vec3::new(0.0, 0.5, 0.0);
        let mut events = Vec::new();
        client_flop(&mut m, true, &mut events);
        assert!(matches!(
            &events[..],
            [MobEvent::LocalSound(
                "entity.elder_guardian.flop",
                _,
                1.0,
                1.0
            )]
        ));
    }
}

/// Guardian.aiStep's visual attack clock, also used by server clients.
/// Does not run attack goals, movement, damage or random draws.
pub fn client_tick(m: &mut Mob) {
    if m.extra.flag && m.extra.counter2 < attack_duration(m) {
        m.extra.counter2 += 1;
    }
}
/// `Guardian.aiStep`'s client branch for the active attack target:
/// `getLookControl().setLookAt(target, 90.0F, 90.0F)` and `tick()`, turning
/// the head toward the target's eyes from this client's own positions — the
/// synced head rotation only lerps the head afterwards. The body's yaw
/// follows the head while the beam is active (`setYRot(yHeadRot)`).
pub fn client_aim(m: &mut Mob, look_eye: [f64; 3]) {
    m.look_at_speed(look_eye, 90.0, 90.0);
    m.look_control_tick();
    if m.extra.flag {
        m.yaw = m.head_yaw;
    }
}
/// The beam's clock for rendering: (attack time with the partial tick,
/// attack scale), while a target is locked.
pub fn beam(m: &Mob, partial: f32) -> Option<(f32, f32)> {
    let guardian = matches!(m.species(), Species::Guardian | Species::ElderGuardian);
    if !guardian || !m.extra.flag || m.ai.target.is_none() {
        return None;
    }
    let time = m.extra.counter2 as f32 + partial;
    Some((time, time / attack_duration(m) as f32))
}
/// `GuardianRenderer.renderBeam` from `eye` to `target` (world minus
/// camera): the four rotating sides and the end cap. The texture's V
/// repeats along the beam, so the sides are cut at each repeat.
pub fn beam_geometry(
    eye: glam::Vec3,
    target: glam::Vec3,
    time: f32,
    scale: f32,
    uv: [f32; 4],
    out: &mut Vec<crate::mesher::Vertex>,
) {
    let v = target - eye;
    let length = v.length() + 1.0;
    let dir = v.normalize_or_zero();
    let x_rot = dir.y.clamp(-1.0, 1.0).acos();
    let y_rot = std::f32::consts::FRAC_PI_2 - dir.z.atan2(dir.x);
    let pose = glam::Mat4::from_translation(eye)
        * glam::Mat4::from_rotation_y(y_rot)
        * glam::Mat4::from_rotation_x(x_rot);
    let rot = time * 0.05 * -1.5;
    let cs = scale * scale;
    let (r, g, b) = (
        64 + (cs * 191.0) as u32,
        32 + (cs * 191.0) as u32,
        128u32.saturating_sub((cs * 64.0) as u32),
    );
    let color = 0xFF00_0000 | (b.min(255) << 16) | (g.min(255) << 8) | r.min(255);
    let at = |a: f32, radius: f32| (a.mcos() * radius, a.msin() * radius);
    let quarter = std::f32::consts::FRAC_PI_4;
    let (wx, wz) = at(rot + PI, 0.2);
    let (ex, ez) = at(rot, 0.2);
    let (nx, nz) = at(rot + PI / 2.0, 0.2);
    let (sx, sz) = at(rot + PI * 1.5, 0.2);
    let (wnx, wnz) = at(rot + quarter * 3.0, 0.282);
    let (enx, enz) = at(rot + quarter, 0.282);
    let (wsx, wsz) = at(rot + quarter * 5.0, 0.282);
    let (esx, esz) = at(rot + quarter * 7.0, 0.282);
    let tex_off = (time * 0.5) % 1.0;
    let min_v = -1.0 + tex_off;
    let max_v = min_v + length * 2.5;
    let atlas = |u: f32, v: f32| [uv[0] + (uv[2] - uv[0]) * u, uv[1] + (uv[3] - uv[1]) * v];
    let mut push = |p: [f32; 3], t: [f32; 2]| {
        out.push(crate::mesher::Vertex {
            normal: [0; 4],
            pos: pose.transform_point3(glam::Vec3::from(p)).to_array(),
            uv: t,
            layer: 0,
            color,
            light: 240 | 240 << 8,

            glint_uv: [0.0, 0.0],
        });
    };
    // Sides: one quad per texture repeat.
    let mut k = min_v.floor();
    while k < max_v {
        let (v0, v1) = (min_v.max(k), max_v.min(k + 1.0));
        let (y0, y1) = (
            (v0 - min_v) / (max_v - min_v) * length,
            (v1 - min_v) / (max_v - min_v) * length,
        );
        let (t0, t1) = (v0 - k, v1 - k);
        for (a, c) in [((wx, wz), (ex, ez)), ((nx, nz), (sx, sz))] {
            push([a.0, y1, a.1], atlas(0.4999, t1));
            push([a.0, y0, a.1], atlas(0.4999, t0));
            push([c.0, y0, c.1], atlas(0.0, t0));
            push([c.0, y1, c.1], atlas(0.0, t1));
        }
        k += 1.0;
    }
    let base = if (time.floor() as i32) % 2 == 0 {
        0.5
    } else {
        0.0
    };
    push([wnx, length, wnz], atlas(0.5, base + 0.5));
    push([enx, length, enz], atlas(1.0, base + 0.5));
    push([esx, length, esz], atlas(1.0, base));
    push([wsx, length, wsz], atlas(0.5, base));
}
/// `GuardianModel.setupAnim`: head, spikes by withdrawal, the eye toward
/// what it looks at, and the tail.
pub fn anim(m: &Mob, s: &State, p: &mut Poses) {
    p.yrot("head", s.y_rot.to_radians());
    p.xrot("head", s.x_rot.to_radians());
    let spikes = m.anim.lerp(SPIKES, s.partial);
    let withdrawal = (1.0 - spikes) * 0.55;
    const X: [f32; 12] = [
        0.0, 0.0, 8.0, -8.0, -8.0, 8.0, 8.0, -8.0, 0.0, 0.0, 8.0, -8.0,
    ];
    const Y: [f32; 12] = [
        -8.0, -8.0, -8.0, -8.0, 0.0, 0.0, 0.0, 0.0, 8.0, 8.0, 8.0, 8.0,
    ];
    const Z: [f32; 12] = [
        8.0, -8.0, 0.0, 0.0, -8.0, -8.0, 8.0, 8.0, 8.0, -8.0, 0.0, 0.0,
    ];
    const SPIKE_PARTS: [&str; 12] = [
        "spike0", "spike1", "spike2", "spike3", "spike4", "spike5", "spike6", "spike7", "spike8",
        "spike9", "spike10", "spike11",
    ];
    for i in 0..12 {
        let offset = 1.0 + (s.age * 1.5 + i as f32).mcos() * 0.01 - withdrawal;
        let part = p.get(SPIKE_PARTS[i]);
        part[0] = X[i] * offset;
        part[1] = 16.0 + Y[i] * offset;
        part[2] = Z[i] * offset;
    }
    let e = p.get("eye");
    e[0] = m.anim.v[EYE_X];
    e[1] = m.anim.v[EYE_Y];
    let tail = m.anim.lerp(TAIL, s.partial);
    p.yrot("tail0", tail.msin() * PI * 0.05);
    p.yrot("tail1", tail.msin() * PI * 0.1);
    p.yrot("tail2", tail.msin() * PI * 0.15);
}
/// `Guardian.getAttackAnimationScale(0)`: how far the beam has charged. A
/// beam that ended counts from zero again.
pub fn attack_scale(m: &Mob) -> f32 {
    if m.extra.flag {
        m.extra.counter2 as f32 / attack_duration(m) as f32
    } else {
        0.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mobs::{
        path::{Path, PathNode, PathType},
        world::with_built_test_world,
    };
    use std::sync::Arc;

    /// `GuardianMoveControl.tick` pushes a guardian about with `Math.sin` and `Math.cos`, not with
    /// `Mth`'s table. The push is what the same steps give in Java, with the game's `Mth.atan2`.
    #[test]
    fn a_swimming_guardian_wobbles_by_javas_sine() {
        let mut kind = crate::mobs::sensor_scan_tests::kind();
        let k = Arc::make_mut(&mut kind);
        k.id = "minecraft:guardian".into();
        k.species = Species::Guardian;
        k.speed = 0.5;
        let mut m = Mob::new(1, kind, Vec3::new(0.5, 40.0, 0.5), 10.0);
        m.age = 7;
        m.ai.nav.path = Some(Path {
            nodes: vec![PathNode {
                x: 3,
                y: 41,
                z: 4,
                kind: PathType::Water,
            }],
            next: 0,
            target: [3, 41, 4],
            dist_to_target: 0.0,
            reached: true,
        });
        m.ai.mov.set_wanted(3.5, 41.0, 4.5, 1.0);
        move_control(&mut m);
        assert_eq!(
            [m.velocity.x, m.velocity.y, m.velocity.z],
            [
                -0.030272208116588588,
                5.271637735848437E-4,
                0.02270393045282502
            ]
        );
    }

    fn flop(kind: &str, silent: bool) -> Option<(Mob, Vec<MobEvent>, Vec<MobEvent>)> {
        let mut result = None;
        let ran = with_built_test_world(
            &[],
            |world, registry| {
                world
                    .chunks
                    .insert((0, 0), Arc::new(crate::chunk::Chunk::empty(0, 0)));
                let stone = registry.default_state("minecraft:stone").unwrap();
                world.set(0, 63, 0, stone).unwrap();
            },
            |w, types| {
                let mut mob = Mob::new(
                    1,
                    Arc::new(types.types[kind].clone()),
                    Vec3::new(0.5, 64.0, 0.5),
                    0.0,
                );
                register(&mut mob);
                mob.on_ground = true;
                mob.fluids.in_water = false;
                mob.velocity = Vec3::new(0.0, -0.1, 0.0);
                mob.silent = silent;
                let mut first = Vec::new();
                ai_step(&mut mob, w, &mut first);
                // The bounce is the premise this fixture exists for: a
                // guardian that stops bouncing must fail here, never pass
                // by having no result to assert on.
                assert!(
                    mob.velocity.y > 0.0 && !mob.on_ground,
                    "{kind} silent={silent} did not bounce off the ground \
                     (velocity.y={}, on_ground={})",
                    mob.velocity.y,
                    mob.on_ground
                );
                let mut second = Vec::new();
                ai_step(&mut mob, w, &mut second);
                result = Some((mob, first, second));
            },
        );
        assert!(ran, "{kind} silent={silent} fixture world did not build");
        result
    }

    /// `Guardian.aiStep`: falling onto the ground bounces, and the tick
    /// after, moving up with the ground touched, the flop plays as a local
    /// sound (the elder's own) unless the guardian is silent (`!isSilent()`
    /// at the client call site). No flop rides the bounce tick itself.
    #[test]
    #[ignore = "daily"]
    fn a_silent_guardian_flops_without_a_sound() {
        for (kind, sound) in [
            ("minecraft:guardian", "entity.guardian.flop"),
            ("minecraft:elder_guardian", "entity.elder_guardian.flop"),
        ] {
            for silent in [false, true] {
                let (_, first, second) =
                    flop(kind, silent).expect("the flop fixture must run and bounce");
                let flops = |events: &[MobEvent]| {
                    events
                        .iter()
                        .filter_map(|e| match e {
                            MobEvent::LocalSound(s, ..) => Some(*s),
                            _ => None,
                        })
                        .collect::<Vec<_>>()
                };
                assert!(
                    flops(&first).is_empty(),
                    "{kind} silent={silent} bounce tick"
                );
                let heard: &[&str] = if silent { &[] } else { &[sound] };
                assert_eq!(flops(&second), heard, "{kind} silent={silent}");
            }
        }
    }

    /// `Guardian.aiStep`'s client branch: with an active attack target the
    /// client's own look control turns the head toward the target's eyes
    /// (90 degrees a tick, either axis), whatever the synced head rotation
    /// says, and the body yaw follows the head while the beam is active.
    #[test]
    fn a_remote_guardian_aims_its_head_at_the_target_eye_locally() {
        let mut kind = (*crate::mobs::sensor_scan_tests::kind()).clone();
        kind.species = Species::Guardian;
        let kind = Arc::new(kind);
        // The test kind's eye height is 1.3: at (0, 64, 0) the eyes are 65.3.
        let mut m = Mob::new(1, kind.clone(), Vec3::new(0.0, 64.0, 0.0), 10.0);
        m.head_yaw = 80.0;
        m.head_pitch = 30.0;
        m.extra.flag = true;
        // Ten ahead and ten above: yaw direction 0, pitch direction -45.
        client_aim(&mut m, [0.0, 75.3, 10.0]);
        assert!((m.head_yaw - 0.0).abs() < 0.01, "head yaw {}", m.head_yaw);
        assert!(
            (m.head_pitch + 45.0).abs() < 0.01,
            "head pitch {}",
            m.head_pitch
        );
        assert!(
            (m.yaw - m.head_yaw).abs() < 0.01,
            "body yaw follows the head"
        );

        // Ten to the side level with the eyes: yaw direction -90 (a full
        // 90-degree turn in one tick), pitch direction 0.
        let mut m = Mob::new(2, kind.clone(), Vec3::new(0.0, 64.0, 0.0), 0.0);
        m.extra.flag = true;
        client_aim(&mut m, [10.0, 65.3, 0.0]);
        assert!((m.head_yaw + 90.0).abs() < 0.01, "head yaw {}", m.head_yaw);
        assert!(m.head_pitch.abs() < 0.01, "head pitch {}", m.head_pitch);

        // Without an active target the body yaw is left alone.
        let mut m = Mob::new(3, kind, Vec3::new(0.0, 64.0, 0.0), 42.0);
        client_aim(&mut m, [10.0, 65.3, 0.0]);
        assert_eq!(m.yaw, 42.0, "body yaw without an active target");
    }
}

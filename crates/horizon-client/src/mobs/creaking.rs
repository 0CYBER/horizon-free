//! Creakings (`Creaking`): they freeze while any player looks at them, wake
//! up when one looks from within 12 blocks, then hunt the nearest visible
//! player and hit every 40 ticks (the brain, `CreakingAi`, is in
//! `monster_brain`). One bound to a creaking heart takes no damage (it only
//! sways and hurts the heart's resin spreader), dies when the heart no
//! longer protects it and falls apart with the heart.
use super::{
    Damage, Mob, MobEvent, MobWorld, PlayerKey, PlayerView, Species, Who,
    anim::{Poses, State},
    keyframes::Animation,
    monster_brain,
    path::PathType,
};
use crate::containers::BlockEntity;
use crate::health::Attack;
use horizon_core::{geometry::Vec3, random::RandomSource};
use std::collections::HashMap;

/// `Extra.ints` slots.
const INVULNERABLE: usize = 0;
const ATTACKING: usize = 1;
const STUCK: usize = 2;
const TEARING_DOWN: usize = 3;
const EYES: usize = 4;
const NEXT_FLICKER: usize = 5;
/// `Extra.counter` bits: hurt while protected, and by a player.
const HURT: i32 = 1;
const HURT_BY_PLAYER: i32 = 2;

/// `Creaking.ACTIVATION_RANGE_SQ`.
const ACTIVATION_RANGE_SQ: f64 = 144.0;
/// `Creaking.INVULNERABILITY_ANIMATION_DURATION` and the attack animation.
const INVULNERABILITY_TICKS: i32 = 8;
const ATTACK_TICKS: i32 = 15;
/// `Creaking.TWITCH_DEATH_DURATION`.
const TWITCH_TICKS: i32 = 45;

/// `Creaking`'s constructor: no goals (the brain thinks), a navigation that
/// floats.
pub fn register(m: &mut Mob) {
    m.ai.nav.can_float = true;
}
/// Bound to a heart (`getHomePos() != null`).
pub fn heart_bound(m: &Mob) -> bool {
    is_creaking(m) && m.extra.home.is_some()
}
pub fn tearing_down(m: &Mob) -> bool {
    is_creaking(m) && m.extra.ints[TEARING_DOWN] != 0
}
/// `Creaking.canMove`: false while a player looks at it.
pub fn can_move(m: &Mob) -> bool {
    !m.extra.flag2
}
/// `Creaking.isActive`.
pub fn is_active(m: &Mob) -> bool {
    m.extra.flag
}
/// `Creaking.setTransient`: bind to the heart at `pos` and avoid damage.
pub fn set_transient(m: &mut Mob, pos: [i32; 3]) {
    m.extra.home = Some(pos);
    m.set_malus(PathType::Damaging, 8.0);
    m.set_malus(PathType::PowderSnow, 8.0);
    m.set_malus(PathType::Lava, 8.0);
    m.set_malus(PathType::Fire, 0.0);
    m.set_malus(PathType::FireInNeighbor, 0.0);
}
/// `Creaking.setTearingDown`: the heart was broken by someone.
pub fn set_tearing_down(m: &mut Mob) {
    m.extra.ints[TEARING_DOWN] = 1;
}
/// `Creaking.hasGlowingEyes` / `isActive`: the eyes layer shows.
pub fn eyes_glowing(m: &Mob) -> bool {
    if tearing_down(m) {
        m.extra.ints[EYES] != 0
    } else {
        is_active(m)
    }
}
/// Ticks of death animation before the mob is removed (`tickDeath`).
pub fn death_limit(m: &Mob) -> i32 {
    if heart_bound(m) && tearing_down(m) {
        TWITCH_TICKS + 1
    } else {
        20
    }
}
/// `Creaking.tearDown`: crumbles away.
pub fn tear_down(m: &mut Mob, events: &mut Vec<MobEvent>) {
    let b = m.bounds();
    let (lo, hi) = (b.min_position(), b.max_position());
    events.push(MobEvent::CreakingTearDown {
        center: [
            (lo.x + hi.x) / 2.0,
            (lo.y + hi.y) / 2.0,
            (lo.z + hi.z) / 2.0,
        ],
        spread: [
            (hi.x - lo.x) * 0.3,
            (hi.y - lo.y) * 0.3,
            (hi.z - lo.z) * 0.3,
        ],
    });
    m.voice("entity.creaking.death", events);
    m.removed = true;
}
/// `Creaking.hurtServer` for a heart-bound creaking: no damage, only the
/// invulnerability animation and the heart's reaction. Returns whether the
/// normal damage path should run.
pub fn accepts_damage(m: &mut Mob, source: &Damage, attack: &Attack) -> bool {
    if !heart_bound(m) || source.kind.bypasses_invulnerability() {
        return true;
    }
    if source.is_fire() || !m.alive() || m.extra.ints[INVULNERABLE] > 0 {
        return false;
    }
    let entities = attack.mob_entities(source);
    // `Creaking.blameSourceForDamage` runs even on a hit that only sways
    // the protector. A recent player's credit can outlast the first flash.
    super::hurt_by::resolve(
        m,
        &Damage {
            attacker: entities.causing,
            ..*source
        },
    );
    let by_player = m.ai.last_hurt_by_player > 0;
    if !entities.living_direct && !entities.projectile && !by_player {
        return false;
    }
    m.extra.ints[INVULNERABLE] = INVULNERABILITY_TICKS;
    m.extra.counter |= HURT | if by_player { HURT_BY_PLAYER } else { 0 };
    false
}
/// Whether a heart-bound creaking has a pending hurt reaction from
/// [`accepts_damage`].
pub fn hurt_pending(m: &Mob) -> bool {
    is_creaking(m) && m.extra.counter & HURT != 0
}
/// The rest of `Creaking.hurtServer` for a heart-bound creaking, run by the
/// host right after the damage: broadcasts entity event 66 and `ENTITY_ACTION`,
/// clears the pending hurt flags, and returns the heart position and whether a
/// player is to blame if its heart still protects it (the caller then runs
/// `creakingHurt` and [`sway`]).
pub fn take_hurt(
    m: &mut Mob,
    world: &crate::world::World,
    events: &mut Vec<MobEvent>,
) -> Option<([i32; 3], bool)> {
    if m.extra.counter & HURT == 0 {
        return None;
    }
    let by_player = m.extra.counter & HURT_BY_PLAYER != 0;
    m.extra.counter &= !(HURT | HURT_BY_PLAYER);
    broadcast(m, 66, events);
    entity_action(m, events);
    let home = m.extra.home?;
    protected(m, world).then_some((home, by_player))
}
/// `Mob.playHurtSound` of a heart-bound creaking: the ambient sound clock
/// restarts and it sways.
pub fn sway(m: &mut Mob, events: &mut Vec<MobEvent>) {
    m.ambient_timer = m.kind.ambient_interval.wrapping_neg();
    m.voice("entity.creaking.sway", events);
}
/// `Creaking.doHurtTarget`: the attack animation (the sound is the
/// `playAttackSound` that ends `Mob.doHurtTarget`).
pub fn on_attack(m: &mut Mob, events: &mut Vec<MobEvent>) {
    m.extra.ints[ATTACKING] = ATTACK_TICKS;
    broadcast(m, 4, events);
}
/// `Level.broadcastEntityEvent` for a creaking (guests run `entity_event`).
fn broadcast(m: &Mob, event: i8, events: &mut Vec<MobEvent>) {
    events.push(MobEvent::EntityEvent {
        mob: m.id,
        event,
        at: [m.position.x, m.position.y, m.position.z],
    });
}
/// `Creaking.handleEntityEvent` on a client: 66 the invulnerability flash,
/// 4 the attack swing (the sounds are the server's).
pub fn entity_event(m: &mut Mob, event: u8) {
    match event {
        66 => m.extra.ints[INVULNERABLE] = INVULNERABILITY_TICKS,
        4 => m.extra.ints[ATTACKING] = ATTACK_TICKS,
        _ => {}
    }
}
/// The heart this creaking is bound to protects it (`isProtector`); a link
/// read from a save is trusted until the heart resolves it.
fn protected(m: &Mob, world: &crate::world::World) -> bool {
    let Some(home) = m.extra.home else {
        return true;
    };
    match world.block_entities.get(&(home[0], home[1], home[2])) {
        Some(BlockEntity::CreakingHeart(h)) => match h.creaking {
            Some((Some(id), _)) => id == m.id,
            Some((None, _)) => true,
            None => false,
        },
        _ => false,
    }
}
/// `Creaking.tick` and the start of `aiStep`: protection, timers, freezing.
pub fn update(m: &mut Mob, w: &MobWorld, events: &mut Vec<MobEvent>) {
    // Creaking.tick: without its heart's protection it dies.
    if heart_bound(m) && m.alive() && !protected(m, w.world) {
        m.health = 0.0;
    }
    // Fallback if a hurt path did not settle `take_hurt` at hurt time.
    let pending_hurt = take_hurt(m, w.world, events);
    animate(m);
    if let Some((home, by_player)) = pending_hurt {
        events.push(MobEvent::CreakingHurt {
            home,
            by_player,
            id: m.id,
        });
        sway(m, events);
    }
    if !m.alive() {
        return;
    }
    let now = check_can_move(m, w, events);
    if now != can_move(m) {
        // Creaking.aiStep: ENTITY_ACTION, then the sound.
        entity_action(m, events);
        if now {
            m.voice("entity.creaking.unfreeze", events);
        } else {
            stop_in_place(m);
            m.voice("entity.creaking.freeze", events);
        }
        m.extra.flag2 = !now;
    }
}
/// The clocks and keyframe states `Creaking.aiStep`, `setupAnimationStates`
/// and `checkEyeBlink` run (the server's and a client's).
pub fn animate(m: &mut Mob) {
    for slot in [INVULNERABLE, ATTACKING] {
        if m.extra.ints[slot] > 0 {
            m.extra.ints[slot] -= 1;
        }
    }
    let age = m.age as f32;
    m.anim.states[0].animate_when(m.extra.ints[ATTACKING] > 0, age);
    m.anim.states[1].animate_when(m.extra.ints[INVULNERABLE] > 0, age);
    m.anim.states[2].animate_when(tearing_down(m), age);
    // checkEyeBlink: the eyes of a creaking falling apart flicker.
    if m.death_time > m.extra.ints[NEXT_FLICKER] {
        let glowing = m.extra.ints[EYES] != 0;
        let (lo, hi) = if glowing {
            (2, 8)
        } else {
            (m.death_time / 4, m.death_time / 2)
        };
        let span = (hi - lo + 1).max(1);
        m.extra.ints[NEXT_FLICKER] = m.death_time + lo + m.random.next_int_bound(span).unwrap_or(0);
        m.extra.ints[EYES] = i32::from(!glowing);
    }
}
/// `Mob.stopInPlace`.
pub fn stop_in_place(m: &mut Mob) {
    m.nav_stop();
    m.ai.xxa = 0.0;
    m.ai.yya = 0.0;
    m.ai.zza = 0.0;
    m.ai.speed = 0.0;
    m.velocity = horizon_core::geometry::Vec3::ZERO;
    m.extra.leash_spin = 0.0;
}
/// `Entity.gameEvent(GameEvent.ENTITY_ACTION)` at the creaking.
fn entity_action(m: &Mob, events: &mut Vec<MobEvent>) {
    events.push(MobEvent::GameEvent {
        event: "minecraft:entity_action",
        at: [m.position.x, m.position.y, m.position.z],
        source: m.id,
        state: horizon_world::registry::BlockStateId(0),
    });
}
/// `Creaking.activate`.
fn activate(m: &mut Mob, w: &MobWorld, events: &mut Vec<MobEvent>) {
    if let super::TargetChange::Set(target) = w.change_target(m, true, Some(Who::Player)) {
        monster_brain::set_attack_target(m, target);
    }
    activation_effects(m, true, events);
}
/// `Creaking.deactivate`.
fn deactivate(m: &mut Mob, w: &MobWorld, events: &mut Vec<MobEvent>) {
    if let super::TargetChange::Set(target) = w.change_target(m, true, None) {
        monster_brain::set_attack_target(m, target);
    }
    activation_effects(m, false, events);
}
/// The independent game event, sound and active flag of either transition.
fn activation_effects(m: &mut Mob, active: bool, events: &mut Vec<MobEvent>) {
    entity_action(m, events);
    m.voice(
        if active {
            "entity.creaking.activate"
        } else {
            "entity.creaking.deactivate"
        },
        events,
    );
    m.extra.flag = active;
}
/// `LivingEntity.isLookingAtMe(player, 0.5, false, true, eyeY,
/// y + 0.5 * getScale(), (eyeY + y) / 2)`: within the player's view cone
/// and seen through transparent blocks.
fn looked_at_by(m: &Mob, p: &PlayerView, w: &MobWorld) -> bool {
    let look = normalize(p.look);
    let eye = m.eye_y();
    [
        eye,
        m.position.y + 0.5 * f64::from(m.model_scale()),
        (eye + m.position.y) / 2.0,
    ]
    .into_iter()
    .any(|y| {
        let d = normalize([
            m.position.x - p.position.x,
            y - p.eye[1],
            m.position.z - p.position.z,
        ]);
        let dot = look[0] * d[0] + look[1] * d[1] + look[2] * d[2];
        if dot <= 0.5 {
            return false;
        }
        // Player.hasLineOfSight(this, VISUAL, NONE, y).
        let from = Vec3::new(p.position.x, p.eye[1], p.position.z);
        let to = Vec3::new(m.position.x, y, m.position.z);
        to.distance(from) <= 128.0 && w.visual_clear_between(from, to)
    })
}
/// `Vec3.normalize`.
fn normalize(v: [f64; 3]) -> [f64; 3] {
    let len = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
    if len < f64::from(1.0e-5_f32) {
        [0.0; 3]
    } else {
        [v[0] / len, v[1] / len, v[2] / len]
    }
}
/// `Creaking.checkCanMove`: false while looked at; also wakes and calms it.
/// It loops over `NEAREST_PLAYERS`, every player of the level the
/// `PlayerSensor` found (not a spectator, within the follow range), nearest
/// first: any one of them looking at it freezes it.
fn check_can_move(m: &mut Mob, w: &MobWorld, events: &mut Vec<MobEvent>) -> bool {
    let active = is_active(m);
    if monster_brain::nearest_players(m).is_empty() {
        if active {
            deactivate(m, w, events);
        }
        return true;
    }
    let range = m.attrs.follow_range;
    let mut players: Vec<(PlayerKey, f64)> = w
        .level_players()
        .filter(|(_, p)| !p.spectator)
        .map(|(key, p)| (key, m.distance_sqr(p.position)))
        .filter(|&(_, d)| d < range * range)
        .collect();
    players.sort_by(|a, b| a.1.total_cmp(&b.1));
    let mut potential = false;
    for (key, d) in players {
        let Some(p) = w.player_view(key) else {
            continue;
        };
        // canAttack (not creative, spectator or dead) and not allied:
        // `canAttack(player) && !isAlliedTo(player)`.
        if !p.alive || p.creative || p.spectator || p.hidden || p.allies.contains(&m.id) {
            continue;
        }
        potential = true;
        // GAZE_DISGUISE_EQUIPMENT hides the player once the creaking is awake.
        let disguised = super::ai::wears_gaze_disguise(p.head.as_deref(), w);
        if (!active || !disguised) && looked_at_by(m, p, w) {
            if active {
                return false;
            }
            if d < ACTIVATION_RANGE_SQ {
                // `activate(player)`: that player is the one it hunts.
                w.see_player(m, key, 0, events);
                activate(m, w, events);
                return false;
            }
        }
    }
    if !potential && active {
        deactivate(m, w, events);
    }
    true
}
/// `Creaking.playerIsStuckInYou`: the eyes of a player in its
/// `NEAREST_PLAYERS` (`eyes`) inside it for more than 4 ticks.
pub fn player_is_stuck(m: &mut Mob, eyes: &[[f64; 3]]) -> bool {
    let b = m.bounds();
    let (lo, hi) = (b.min_position(), b.max_position());
    // AABB.contains: the far faces are outside.
    let inside = eyes.iter().any(|eye| {
        eye[0] >= lo.x
            && eye[0] < hi.x
            && eye[1] >= lo.y
            && eye[1] < hi.y
            && eye[2] >= lo.z
            && eye[2] < hi.z
    });
    if inside {
        m.extra.ints[STUCK] += 1;
        m.extra.ints[STUCK] > 4
    } else {
        m.extra.ints[STUCK] = 0;
        false
    }
}
/// `CreakingModel.setupAnim`.
pub fn anim(m: &Mob, s: &State, p: &mut Poses, animations: &HashMap<String, Animation>) {
    p.xrot("head", s.x_rot.to_radians());
    p.yrot("head", s.y_rot.to_radians());
    let get = |n: &str| animations.get(&format!("CreakingAnimation.CREAKING_{n}"));
    if can_move(m)
        && let Some(walk) = get("WALK")
    {
        walk.apply_walk(s.pos, s.speed, 1.0, 1.0, p);
    }
    for (state, name) in [
        (&m.anim.states[0], "ATTACK"),
        (&m.anim.states[1], "INVULNERABLE"),
        (&m.anim.states[2], "DEATH"),
    ] {
        if let (Some(ms), Some(a)) = (state.millis(s.age), get(name)) {
            a.apply(ms, 1.0, p);
        }
    }
}
/// The creaking species exists in the species table.
pub fn is_creaking(m: &Mob) -> bool {
    m.species() == Species::Creaking
}
/// `Creaking.canUsePortal`: a creaking bound to a heart never travels through
/// a portal, since its heart stays behind; one without a heart goes through
/// like any other monster.
pub fn can_use_portal(m: &Mob) -> bool {
    !heart_bound(m)
}
#[cfg(test)]
mod portal_tests {
    use super::*;
    use crate::mobs::sensor_scan_tests::kind;
    use std::sync::Arc;

    fn mob(species: Species) -> Mob {
        let mut kind = (*kind()).clone();
        kind.species = species;
        Mob::new(1, Arc::new(kind), Vec3::ZERO, 0.0)
    }

    /// `Creaking.canUsePortal`: the creaking's own `!isHeartBound()`; a home
    /// point another species keeps (a wolf's bed) is not a heart, so it does
    /// not stop that mob from travelling.
    #[test]
    fn only_a_creaking_bound_to_a_heart_is_refused_the_portal() {
        let mut m = mob(Species::Creaking);
        assert!(!heart_bound(&m), "born free");
        assert!(
            crate::mobs::mob_can_use_portal(&m),
            "a free creaking travels"
        );
        m.extra.home = Some([4, 64, -7]);
        assert!(heart_bound(&m));
        assert!(
            !crate::mobs::mob_can_use_portal(&m),
            "a creaking bound to its heart must not leave it behind"
        );
        let mut wolf = mob(Species::Wolf);
        wolf.extra.home = Some([4, 64, -7]);
        assert!(!heart_bound(&wolf));
        assert!(crate::mobs::mob_can_use_portal(&wolf));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mobs::{DamageKind, sensor_scan_tests::kind};
    use std::sync::Arc;

    fn with_world(
        others: &[super::super::Seen],
        f: impl FnOnce(&MobWorld<'_>, &super::super::MobTypes),
    ) -> bool {
        if let Some(root) = std::env::var_os("HORIZON_TEST_RESOURCES") {
            crate::mobs::world::with_resource_test_world(
                std::path::Path::new(&root),
                others,
                true,
                true,
                |_, _| {},
                f,
            )
        } else {
            crate::mobs::world::with_test_world(others, f)
        }
    }

    /// Creaking.activate and deactivate post ENTITY_ACTION, for the sculk sensors and
    /// wardens nearby, independently of whether their target change is accepted.
    #[test]
    fn activating_and_deactivating_post_entity_action() {
        let mut m = creaking();
        let id = m.id;
        let action = |events: &[MobEvent]| {
            events.iter().any(|e| {
                matches!(e, MobEvent::GameEvent { event, source, .. }
                    if *event == "minecraft:entity_action" && *source == id)
            })
        };
        let mut events = Vec::new();
        activation_effects(&mut m, true, &mut events);
        assert!(action(&events), "activating posts entity_action");
        let mut events = Vec::new();
        activation_effects(&mut m, false, &mut events);
        assert!(action(&events), "deactivating posts entity_action");
    }

    /// `Creaking.checkCanMove`: `canAttack(player) && !isAlliedTo(player)` —
    /// a player on the creaking's team neither freezes nor activates it.
    #[test]
    #[ignore = "daily"]
    fn an_allied_player_neither_freezes_nor_activates_a_creaking() {
        let others = [creaking().seen(None, &crate::items::Items::empty())];
        assert!(with_world(&others, |world, types| {
            let staring = |allied: bool, active: bool| {
                let mut m = Mob::new(
                    1,
                    Arc::new(types.types["minecraft:creaking"].clone()),
                    Vec3::new(0.5, 64.0, 0.5),
                    0.0,
                );
                monster_brain::init(&mut m, 0);
                monster_brain::mem(&mut m)
                    .nearest_players
                    .set_list(vec![Who::Player]);
                m.extra.flag = active;
                let mut p = crate::mobs::world::test_player(Vec3::new(2.5, 64.0, 0.5));
                if allied {
                    p.allies = Arc::new(std::collections::HashSet::from([1]));
                }
                let dy = m.eye_y() - p.eye[1];
                let len = (4.0 + dy * dy).sqrt();
                p.look = [-2.0 / len, dy / len, 0.0];
                let mut world = world.clone();
                world.player = Some(p);
                let can_move = check_can_move(&mut m, &world, &mut Vec::new());
                (can_move, is_active(&m))
            };
            assert_eq!(
                staring(false, false),
                (false, true),
                "a staring stranger activates an inactive creaking"
            );
            assert_eq!(
                staring(false, true),
                (false, true),
                "a staring stranger freezes an active creaking"
            );
            assert_eq!(
                staring(true, true),
                (true, false),
                "an allied starer does not freeze the creaking"
            );
            assert_eq!(
                staring(true, false),
                (true, false),
                "an allied starer does not activate the creaking"
            );
        }));
    }

    /// `Creaking.checkCanMove`'s middle gaze sample is
    /// `getY() + 0.5 * getScale()`. The player stands 0.1 blocks away at the
    /// scale-8 sample's height (y + 4), looking straight at it, so at
    /// scale 8 only that sample is inside the view cone (every other sample
    /// is over 80° off), while at scale 1 every sample is.
    #[test]
    #[ignore = "daily"]
    fn a_scaled_creaking_is_seen_at_its_scaled_mid_height() {
        let others = [creaking().seen(None, &crate::items::Items::empty())];
        assert!(with_world(&others, |world, types| {
            let seen_at_scale = |scale: f32| {
                let mut m = Mob::new(
                    1,
                    Arc::new(types.types["minecraft:creaking"].clone()),
                    Vec3::new(0.5, 64.0, 0.5),
                    0.0,
                );
                m.extra.model_scale = scale;
                monster_brain::init(&mut m, 0);
                monster_brain::mem(&mut m)
                    .nearest_players
                    .set_list(vec![Who::Player]);
                let mut p = crate::mobs::world::test_player(Vec3::new(0.6, 68.0 - 1.62, 0.5));
                p.look = [-1.0, 0.0, 0.0];
                let mut world = world.clone();
                world.player = Some(p);
                let can_move = check_can_move(&mut m, &world, &mut Vec::new());
                (can_move, is_active(&m))
            };
            assert_eq!(
                seen_at_scale(8.0),
                (false, true),
                "seen at the scaled mid sample: freezes and activates"
            );
            assert_eq!(
                seen_at_scale(1.0),
                (true, false),
                "the same player and aim see nothing at scale 1"
            );
        }));
    }

    struct TargetHook {
        outcome: super::super::TargetChange,
        calls: std::sync::Mutex<Vec<(bool, Option<Who>)>>,
    }
    impl super::super::MobHooks for TargetHook {
        fn enderman_anger_suppressed(&self, _: u32, _: &super::super::PlayerView) -> bool {
            false
        }
        fn can_grief(&self, _: u32, rule: bool) -> bool {
            rule
        }
        fn grief_hooked(&self) -> bool {
            false
        }
        fn living_visibility(&self, _: &super::super::PlayerView, _: u32, visibility: f64) -> f64 {
            visibility
        }
        fn living_change_target(
            &self,
            _: &mut Mob,
            _: &MobWorld<'_>,
            brain: bool,
            proposed: Option<Who>,
        ) -> super::super::TargetChange {
            self.calls.lock().unwrap().push((brain, proposed));
            self.outcome
        }
    }

    #[test]
    #[ignore = "daily"]
    fn activation_target_hook_cancels_and_redirects_without_suppressing_side_effects() {
        use super::super::TargetChange;
        let others = [creaking().seen(None, &crate::items::Items::empty())];
        assert!(with_world(&others, |world, _| {
            for outcome in [
                TargetChange::Keep,
                TargetChange::Set(Some(Who::Mob(1))),
                TargetChange::Set(Some(Who::Mob(999))),
                TargetChange::Set(None),
            ] {
                for activating in [true, false] {
                    let hook = TargetHook {
                        outcome,
                        calls: Default::default(),
                    };
                    let mut world = world.clone();
                    world.mob_hooks = Some(&hook);
                    let mut m = creaking();
                    m.id = 2;
                    let previous = (!activating).then_some(Who::Player);
                    monster_brain::set_attack_target(&mut m, previous);
                    let expected = match outcome {
                        TargetChange::Keep | TargetChange::Set(Some(Who::Mob(999))) => previous,
                        TargetChange::Set(target) => target,
                    };
                    let mut events = Vec::new();
                    if activating {
                        activate(&mut m, &world, &mut events);
                    } else {
                        deactivate(&mut m, &world, &mut events);
                    }
                    assert_eq!(monster_brain::attack_target(&m), expected);
                    assert_eq!(m.ai.target, expected);
                    assert_eq!(is_active(&m), activating);
                    assert!(events.iter().any(|event| matches!(
                        event,
                        MobEvent::GameEvent {
                            event: "minecraft:entity_action",
                            source: 2,
                            ..
                        }
                    )));
                    let sound = if activating {
                        "entity.creaking.activate"
                    } else {
                        "entity.creaking.deactivate"
                    };
                    assert!(
                        events.iter().any(
                            |event| matches!(event, MobEvent::Sound(name, ..) if *name == sound)
                        )
                    );
                    assert_eq!(
                        *hook.calls.lock().unwrap(),
                        [(true, activating.then_some(Who::Player))]
                    );
                    hook.calls.lock().unwrap().clear();
                    m.extra.flag = false;
                    assert!(check_can_move(&mut m, &world, &mut events));
                    assert!(
                        hook.calls.lock().unwrap().is_empty(),
                        "an inactive creaking with no players changes no target"
                    );
                }
            }
        }));
    }

    #[test]
    #[ignore = "daily"]
    fn heart_hurt_requires_a_living_direct_projectile_or_responsible_player() {
        use crate::mobs::NamedDamage;
        let home = [0, 64, 0];
        let build = |world: &mut crate::world::World,
                     _: &horizon_world::registry::BlockRegistry| {
            let mut heart = Box::<crate::containers::CreakingHeart>::default();
            heart.creaking = Some((Some(1), [1; 4]));
            world
                .block_entities
                .insert((0, 64, 0), BlockEntity::CreakingHeart(heart));
        };
        assert!(crate::mobs::world::with_built_test_world(
            &[],
            build,
            |world, _| {
                let named = DamageKind::Named(NamedDamage::new("test:impact", 0));
                let mob = Some(Who::Mob(9));
                let player = Some(Who::Player);
                for (kind, cause, direct, shot, living, credit) in [
                    (DamageKind::MobAttack, mob, None, None, false, Some(false)),
                    (DamageKind::Arrow, None, None, Some(12), false, Some(false)),
                    (DamageKind::Arrow, None, Some(0), None, false, None),
                    (DamageKind::Magic, None, None, Some(12), false, None),
                    (
                        DamageKind::Explosion,
                        mob,
                        Some(9),
                        None,
                        false,
                        Some(false),
                    ),
                    (DamageKind::Explosion, mob, Some(13), None, false, None),
                    (
                        DamageKind::Explosion,
                        player,
                        Some(13),
                        None,
                        false,
                        Some(true),
                    ),
                    (named, mob, Some(12), Some(12), false, Some(false)),
                    (named, mob, Some(8), None, true, Some(false)),
                    (named, mob, Some(13), Some(12), false, None),
                    (named, player, Some(12), Some(12), false, Some(true)),
                ] {
                    let mut m = creaking();
                    set_transient(&mut m, home);
                    let source = Damage {
                        attacker: cause.filter(|_| direct.is_none()),
                        ..Damage::of(kind)
                    };
                    let attack = Attack {
                        attacker: if cause == player { 7 } else { 9 },
                        living_cause: cause.filter(|_| direct.is_some()),
                        direct,
                        projectile: shot,
                        direct_is_living: living,
                        ..Default::default()
                    };
                    let mut level = crate::health::TestLevel::new(0);
                    m.damage(&mut level.level().attacked_by(&attack), 1.0, source);
                    assert_eq!(
                        take_hurt(&mut m, world.world, &mut Vec::new()),
                        credit.map(|player| (home, player)),
                        "{source:?}"
                    );
                    if credit == Some(true) {
                        // Once the flash is over, the remembered player is still
                        // responsible for a hit with no entities of its own.
                        m.extra.ints[INVULNERABLE] = 0;
                        m.damage(&mut level.level(), 1.0, Damage::of(DamageKind::Generic));
                        assert_eq!(
                            take_hurt(&mut m, world.world, &mut Vec::new()),
                            Some((home, true))
                        );
                    }
                }
            }
        ));
    }

    /// `Creaking.checkCanMove` loops over every player the sensor found: one
    /// of two staring at it freezes it, whichever one the tick started with.
    #[test]
    #[ignore = "daily"]
    fn any_player_looking_at_a_creaking_freezes_it() {
        use crate::mobs::player_selection::{PlayerSelection, TickPlayer};
        let look = |x: f64, look_x: f64| {
            let mut p = crate::mobs::world::test_player(Vec3::new(x, 0.0, 0.0));
            p.look = [look_x, 0.0, 0.0];
            p
        };
        // A beside it looking away, B further off looking at it.
        let (a, b) = (look(3.0, 1.0), look(-5.0, 1.0));
        let selection = PlayerSelection::new(
            vec![
                TickPlayer {
                    entity_id: 100,
                    connection: None,
                    view: a.clone(),
                },
                TickPlayer {
                    entity_id: 200,
                    connection: Some(7),
                    view: b,
                },
            ],
            Some(100),
        )
        .unwrap();
        assert!(with_world(&[], |world, _| {
            let mut world = world.clone();
            world.player = Some(a);
            world.player_selection = Some(&selection);
            let mut m = creaking();
            monster_brain::init(&mut m, 0);
            m.extra.flag = true;
            monster_brain::mem(&mut m)
                .nearest_players
                .set_opt(Some(vec![Who::Player]));
            let mut events = Vec::new();
            assert!(
                !check_can_move(&mut m, &world, &mut events),
                "B's stare freezes it"
            );
        }));
    }

    /// A creaking with no heart bound to it, at the origin.
    fn creaking() -> Mob {
        let mut kind = kind();
        let k = Arc::make_mut(&mut kind);
        k.id = "minecraft:creaking".into();
        k.species = Species::Creaking;
        // The creaking row of the species table, hurt sound and all.
        k.sounds = [
            "entity.creaking.ambient",
            "entity.generic.hurt",
            "entity.creaking.death",
        ];
        Mob::new(1, kind, Vec3::ZERO, 0.0)
    }

    /// The sounds a hit on `m` left in its outbox.
    fn hurt_sounds(m: &Mob) -> Vec<&'static str> {
        m.outbox
            .iter()
            .filter_map(|e| match e {
                MobEvent::Sound(s, ..) => Some(*s),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn a_creaking_with_no_heart_hurts_like_a_monster() {
        let mut test_level = crate::health::TestLevel::new(0);
        let level = &mut test_level.level();
        // Creaking.hurtServer: without a home the blow goes to
        // Monster.hurtServer, whose getHurtSound is the hostile hurt — not
        // the generic one.
        let mut m = creaking();
        assert!(m.damage(level, 1.0, Damage::player([0.0, 0.0, 1.0])));
        assert_eq!(
            hurt_sounds(&m),
            ["entity.hostile.hurt"],
            "an unbound creaking is hurt like a monster"
        );
    }

    /// `Creaking.hurtServer`: a `Projectile`'s direct entity gets through the
    /// heart's guard, and a thrown trident is one.
    #[test]
    fn a_trident_starts_a_heart_bound_creaking_invulnerability_animation() {
        let mut m = creaking();
        m.extra.home = Some([0, 64, 0]);
        let attack = Attack {
            projectile: Some(2),
            projectile_is_arrow: true,
            ..Default::default()
        };
        assert!(!accepts_damage(
            &mut m,
            &Damage::of(DamageKind::Trident),
            &attack
        ));
        assert!(
            m.extra.ints[INVULNERABLE] > 0,
            "the hit starts the invulnerability animation"
        );
    }

    #[test]
    #[ignore = "daily"]
    fn take_hurt_completes_heart_reaction_once_and_update_does_not_repeat_it() {
        let home = [0, 64, 0];
        let mut m = creaking();
        m.id = 7;
        m.extra.home = Some(home);
        assert!(!accepts_damage(
            &mut m,
            &Damage::player([0.0, 0.0, 1.0]),
            &Attack::default()
        ));
        assert!(hurt_pending(&m));
        let id = m.id;
        let others = [m.seen(None, &crate::items::Items::empty())];
        assert!(crate::mobs::world::with_built_test_world(
            &others,
            |world, _| {
                world.block_entities.insert(
                    (home[0], home[1], home[2]),
                    BlockEntity::CreakingHeart(Box::new(crate::containers::CreakingHeart {
                        creaking: Some((Some(id), [0; 4])),
                        ..Default::default()
                    })),
                );
            },
            |w, _| {
                let mut hurt_events = Vec::new();
                assert_eq!(
                    take_hurt(&mut m, w.world, &mut hurt_events),
                    Some((home, true))
                );
                assert!(!hurt_pending(&m));
                assert!(
                    matches!(
                        hurt_events.as_slice(),
                        [
                            MobEvent::EntityEvent {
                                mob: 7,
                                event: 66,
                                ..
                            },
                            MobEvent::GameEvent {
                                event: "minecraft:entity_action",
                                source: 7,
                                ..
                            }
                        ]
                    ),
                    "expected event 66 then ENTITY_ACTION: {hurt_events:?}"
                );

                let mut tick_events = Vec::new();
                update(&mut m, w, &mut tick_events);
                assert!(
                    !tick_events.iter().any(|e| matches!(
                        e,
                        MobEvent::EntityEvent { event: 66, .. }
                            | MobEvent::CreakingHurt { .. }
                            | MobEvent::Sound("entity.creaking.sway", ..)
                    )),
                    "next mob tick must not repeat the hurt reaction: {tick_events:?}"
                );
            },
        ));
    }

    #[test]
    fn a_heart_bound_creaking_sways_when_a_blow_gets_through() {
        let mut test_level = crate::health::TestLevel::new(0);
        let level = &mut test_level.level();
        // Only #bypasses_invulnerability reaches a bound creaking
        // (Creaking.hurtServer hands those straight to Monster), and that is
        // the blow whose hurt sound Creaking.getHurtSound answers with the sway.
        let mut m = creaking();
        m.extra.home = Some([0, 64, 0]);
        assert!(m.damage(level, 1.0, Damage::of(DamageKind::OutOfWorld)));
        assert_eq!(
            hurt_sounds(&m),
            ["entity.creaking.sway"],
            "a heart-bound creaking sways"
        );
    }

    #[test]
    fn a_giant_hurts_and_dies_like_a_monster() {
        let mut test_level = crate::health::TestLevel::new(0);
        let level = &mut test_level.level();
        // Giant overrides none of Monster's sounds, so its hurt and death are
        // the hostile pair.
        let mut m = creaking();
        let k = Arc::make_mut(&mut m.kind);
        k.id = "minecraft:giant".into();
        k.species = Species::Giant;
        k.sounds = ["", "entity.generic.hurt", "entity.generic.death"];
        m.health = 100.0;
        assert!(m.damage(level, 1.0, Damage::player([0.0, 0.0, 1.0])));
        assert_eq!(hurt_sounds(&m), ["entity.hostile.hurt"], "a giant's hurt");
        m.outbox.clear();
        // The invulnerability frames are over: the next blow is a full one.
        m.invulnerable = 0;
        assert!(m.damage(level, 200.0, Damage::player([0.0, 0.0, 1.0])));
        assert!(!m.alive());
        assert_eq!(hurt_sounds(&m), ["entity.hostile.death"], "a giant's death");
    }
}

#[cfg(test)]
#[path = "gaze_disguise_tests.rs"]
mod gaze_disguise_tests;

//! Armadillos (`Armadillo`, `ArmadilloAi`): a player who sprints or rides
//! nearby, an undead mob or the last attacker scares one into a ball (IDLE,
//! ROLLING, SCARED, UNROLLING); it peeks out now and then, and a ball takes
//! less damage. The brain's `ARMADILLO_SCARE_DETECTED` sensor, its
//! `DANGER_DETECTED_RECENTLY` memory and the `ArmadilloBallUp` behaviour are
//! kept in `State`; the walking behaviours are the goals of `register`.
//! AnimState states: roll out, roll up, peek.
use super::{
    Damage, DamageKind, Mob, MobEvent, MobWorld, Species, Who,
    goals::{
        AnimalPanic, BrainLookAround, Breed, Cx, Float, Goal, LOOK, LookAtPlayer, MOVE, Stroll,
        Tempt, goal_clone,
    },
};
use horizon_core::{geometry::Vec3, random::RandomSource};

pub const IDLE: u8 = 0;
pub const ROLLING: u8 = 1;
pub const SCARED: u8 = 2;
pub const UNROLLING: u8 = 3;

const ROLL_OUT: usize = 0;
const ROLL_UP: usize = 1;
const PEEK: usize = 2;

/// `ArmadilloState.animationDuration`.
fn animation_duration(state: u8) -> i32 {
    match state {
        ROLLING => 10,
        SCARED => 50,
        UNROLLING => 30,
        _ => 0,
    }
}

/// `Armadillo.ARMADILLO_STATE` and the brain's memory and behaviour.
#[derive(Clone, Debug, Default)]
pub struct State {
    pub state: u8,
    /// `inStateTicks`.
    pub in_state_ticks: i32,
    /// `DANGER_DETECTED_RECENTLY`: ticks to live, 0 when absent.
    danger: i32,
    /// Ticks to the sensor's next scan.
    sensor: i32,
    /// `ArmadilloBallUp`: running, its peek timer and whether it saw the
    /// danger around last tick.
    ball_up: bool,
    /// `ArmadilloBallUp`'s `Behavior.endTimestamp`: started at the mob's age
    /// plus its 6000-tick duration, so `timedOut` once the age passes it.
    ball_up_end: i64,
    next_peek: i32,
    danger_was_around: bool,
    /// Whether the PANIC activity was the active one after the last tick.
    panic_activity: bool,
    /// `peekReceivedClient`.
    peek_received: bool,
}

pub fn register(m: &mut Mob) {
    let mut panic = AnimalPanic::new(2.0);
    panic.environmental = true;
    let g = &mut m.ai.goals;
    g.add(0, Float);
    g.add(1, ArmadilloPanic(panic));
    g.add(2, Rolled);
    // ArmadilloAi.initIdleActivity: AnimalMakeLove(1.0), then RunOne of
    // FollowTemptation(1.25, armadillo_food) and BabyFollowAdult(5..16, 1.25).
    g.add(3, Idle(Breed::new(1.0)));
    let tempt = Tempt::new(1.25, m.kind.food.clone(), false);
    g.add(4, Idle(ArmadilloTempt(tempt)));
    g.add(4, Idle(BabyFollowAdult::default()));
    // `SetWalkTargetFromLookTarget.create(1.0, 3)` shares the idle movement
    // RunOne with the plain stroll; ahead of it here, as the goal selector
    // starts the first goal that may run.
    g.add(
        5,
        Idle(WalkToLookTarget {
            speed: 1.0,
            target_block: None,
        }),
    );
    g.add(5, Stroll::avoiding_water(1.0));
    g.add(6, LookAtPlayer::new(6.0));
    // ArmadilloAi: the brain's `RandomLookAround`, not the goal of that name.
    g.add(7, BrainLookAround::new((150, 250), 30.0, 0.0, 0.0));
    // LivingEntity(): `makeBrain` after the yaw; then Armadillo(), after
    // `setCanFloat`, `scuteTime = pickNextScuteDropTime()`. All from the
    // armadillo's own random.
    delay_sensors(m);
    m.extra.egg_time = super::ai::next_scute_time(m);
}

/// `Armadillo.readAdditionalSaveData`, after `LivingEntity`'s, which makes the
/// brain again (its sensors delayed) when the tag has a `Brain`: the saved
/// state through `switchToState` (`onSyncedDataUpdated` then restarts the time
/// in that state), idle for a save that names none; then the time to the next
/// scute when saved. Absent, it stays the constructor's draw: no second draw
/// from the armadillo's random.
pub fn load(m: &mut Mob, brain: bool, state: Option<&str>, scute_time: Option<i32>) {
    if brain {
        delay_sensors(m);
    }
    set_state(m, state_by_name(state));
    if let Some(t) = scute_time {
        m.extra.egg_time = t;
    }
}

/// `Brain.Provider.makeBrain`: `Sensor.randomlyDelayStart` for each sensor of
/// `BRAIN_PROVIDER`, in its order, from the armadillo's own random: nearest
/// living entities, hurt by, food temptations and nearest adult (`nextInt(20)`
/// each), then the scare sensor (`nextInt(5)`), whose draw is the time to its
/// first scan. The constructor runs it, and a load whose tag has a `Brain`
/// (`LivingEntity.readAdditionalSaveData` makes the brain again).
pub fn delay_sensors(m: &mut Mob) {
    for _ in 0..4 {
        let _ = m.random.next_int_bound(20);
    }
    m.extra.armadillo.sensor = m.random.next_int_bound(5).unwrap_or(0);
}

/// The brain's active activities and memories, as the mob AI oracle prints
/// them: CORE always, PANIC while `ArmadilloBallUp`'s danger memory stands,
/// IDLE otherwise (`ArmadilloAi.updateActivity`).
pub fn describe(m: &Mob) -> Option<(String, String)> {
    if m.species() != Species::Armadillo {
        return None;
    }
    let a = &m.extra.armadillo;
    let acts = if a.panic_activity {
        "core|panic"
    } else {
        "core|idle"
    };
    let mem = if a.danger > 0 {
        format!("danger_detected_recently=u@{}", a.danger)
    } else {
        String::new()
    };
    Some((acts.to_owned(), mem))
}

/// `AdultSensor` and `BabyFollowAdult.create(5..16, 1.25)`: a baby with no walk
/// target walks towards the nearest adult of its kind in sight that is 5 to 17
/// blocks away, until it is within 4.
#[derive(Clone, Debug, Default)]
struct BabyFollowAdult {
    adult: Option<u32>,
}
/// `UniformInt.of(5, 16)`'s bounds and `speedModifier`.
const FOLLOW_MIN: f64 = 5.0;
const FOLLOW_MAX: f64 = 16.0;
const FOLLOW_SPEED: f64 = 1.25;
/// The armadillo's `FOLLOW_RANGE` attribute, the sensor's reach.
const FOLLOW_RANGE: f64 = 16.0;
impl BabyFollowAdult {
    /// `NearestVisibleLivingEntities.findClosest(same type and not a baby)`, of the living
    /// entities `NearestLivingEntitySensor.doTick` finds: those whose boxes meet the baby's box
    /// inflated by its `FOLLOW_RANGE` (16, `Mob.createMobAttributes`).
    fn nearest_adult(m: &mut Mob, cx: &mut Cx) -> Option<u32> {
        let species = m.species();
        let area = m
            .bounds()
            .inflate(Vec3::new(FOLLOW_RANGE, FOLLOW_RANGE, FOLLOW_RANGE));
        let ids: Vec<(u32, f64)> =
            cx.w.others_near(area)
                .filter(|s| s.alive && !s.baby && s.species == species && s.bounds.intersects(area))
                .map(|s| (s.id, m.distance_sqr(s.position)))
                .collect();
        let mut best: Option<(u32, f64)> = None;
        for (id, d) in ids {
            if best.is_none_or(|b| d < b.1) && m.sees(cx.w, Who::Mob(id)) {
                best = Some((id, d));
            }
        }
        best.map(|b| b.0)
    }
    fn target(&self, m: &Mob, cx: &Cx) -> Option<([f64; 3], f64)> {
        let s = cx.w.seen(self.adult?)?;
        Some((
            [s.position.x, s.position.y, s.position.z],
            m.distance_sqr(s.position),
        ))
    }
}
impl Goal for BabyFollowAdult {
    goal_clone!();
    fn flags(&self) -> u8 {
        MOVE | LOOK
    }
    fn can_use(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        if !m.is_baby() || !m.ai.nav.is_done() {
            return false;
        }
        self.adult = Self::nearest_adult(m, cx);
        self.target(m, cx).is_some_and(|(_, d)| {
            (FOLLOW_MIN * FOLLOW_MIN..(FOLLOW_MAX + 1.0) * (FOLLOW_MAX + 1.0)).contains(&d)
        })
    }
    fn can_continue(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        m.is_baby()
            && !m.ai.nav.is_done()
            && self
                .target(m, cx)
                .is_some_and(|(_, d)| d > (FOLLOW_MIN - 1.0) * (FOLLOW_MIN - 1.0))
    }
    fn start(&mut self, m: &mut Mob, cx: &mut Cx) {
        if let Some((at, _)) = self.target(m, cx) {
            m.nav_move_to_entity(cx.w, at, FOLLOW_MIN as i32 - 1, FOLLOW_SPEED);
        }
    }
    fn stop(&mut self, m: &mut Mob, _cx: &mut Cx) {
        m.nav_stop();
        self.adult = None;
    }
    fn every_tick(&self) -> bool {
        true
    }
    fn tick(&mut self, m: &mut Mob, cx: &mut Cx) {
        if let Some(s) = self.adult.and_then(|a| cx.w.seen(a)) {
            m.look_at([s.position.x, s.eye_y, s.position.z]);
        }
    }
}

/// `Armadillo.isScared`.
pub fn scared(m: &Mob) -> bool {
    m.extra.armadillo.state != IDLE
}
/// `Armadillo.mobInteract` on a client: a rolled-up armadillo returns FAIL
/// before `Animal.mobInteract`, so its food does not consume the click. A
/// brush still goes on to `brushOffScute`.
pub fn client_rejects_food(m: &Mob, item: &str) -> bool {
    scared(m) && item != "minecraft:brush"
}
/// `ArmadilloState.shouldHideInShell`: the model shows its shell.
pub fn hiding_in_shell(m: &Mob) -> bool {
    let a = &m.extra.armadillo;
    match a.state {
        ROLLING => a.in_state_ticks > 5,
        SCARED => true,
        UNROLLING => a.in_state_ticks < 26,
        _ => false,
    }
}
/// `Armadillo.getState`, as it is synched.
pub fn state(m: &Mob) -> u8 {
    m.extra.armadillo.state
}
/// `Armadillo.switchToState` and `onSyncedDataUpdated(ARMADILLO_STATE)`.
pub fn set_state(m: &mut Mob, state: u8) {
    let a = &mut m.extra.armadillo;
    if a.state != state {
        a.state = state;
        a.in_state_ticks = 0;
    }
}
/// `ArmadilloState`'s name (`StringRepresentable`, which its `CODEC` writes):
/// what `Armadillo.addAdditionalSaveData` stores under `state`.
pub fn state_name(state: u8) -> &'static str {
    match state {
        ROLLING => "rolling",
        SCARED => "scared",
        UNROLLING => "unrolling",
        _ => "idle",
    }
}
/// `ArmadilloState.CODEC` read back: a name that is no state, and no name at
/// all, are `IDLE` (`read("state", CODEC).orElse(IDLE)`).
pub fn state_by_name(name: Option<&str>) -> u8 {
    match name {
        Some("rolling") => ROLLING,
        Some("scared") => SCARED,
        Some("unrolling") => UNROLLING,
        _ => IDLE,
    }
}
/// `Armadillo.canStayRolledUp`.
fn can_stay_rolled_up(m: &Mob) -> bool {
    !m.ai.panicking
        && !m.fluids.in_water
        && !m.fluids.in_lava
        && m.extra.leash.is_none()
        && m.extra.mount.is_none()
        && m.extra.rider.is_none()
}
/// `Entity.playSound(sound)`.
fn play(m: &Mob, events: &mut Vec<MobEvent>, sound: &'static str) {
    if !m.silent {
        let at = [m.position.x, m.position.y, m.position.z];
        events.push(MobEvent::Sound(sound, at, 1.0, 1.0));
    }
}
/// `Entity.gameEvent(GameEvent.ENTITY_ACTION)` at the armadillo, silent or not.
fn entity_action(m: &Mob, events: &mut Vec<MobEvent>) {
    events.push(MobEvent::GameEvent {
        event: "minecraft:entity_action",
        at: [m.position.x, m.position.y, m.position.z],
        source: m.id,
        state: horizon_world::registry::BlockStateId(0),
    });
}
/// `Armadillo.rollUp`.
fn roll_up(m: &mut Mob, events: &mut Vec<MobEvent>) {
    if !scared(m) {
        super::creaking::stop_in_place(m);
        m.extra.in_love = 0;
        entity_action(m, events);
        if !m.silent {
            m.voice("entity.armadillo.roll", events);
        }
        set_state(m, ROLLING);
    }
}
/// `Armadillo.rollOut`.
fn roll_out(m: &mut Mob, events: &mut Vec<MobEvent>) {
    if scared(m) {
        entity_action(m, events);
        if !m.silent {
            m.voice("entity.armadillo.unroll_finish", events);
        }
        set_state(m, IDLE);
    }
}

/// `Armadillo.hurtServer`: a ball takes half of the damage past the first
/// point (below it a negative amount, which `LivingEntity.hurtServer` makes 0).
pub fn reduce_damage(m: &Mob, amount: f32) -> f32 {
    if scared(m) {
        (amount - 1.0) / 2.0
    } else {
        amount
    }
}
/// `Armadillo.actuallyHurt`: a hit by a living thing curls it up (and keeps
/// the danger in mind for 80 ticks), a hit by fire and the like unrolls it.
pub fn after_hurt(m: &mut Mob, source: &Damage) {
    if m.no_ai || m.health <= 0.0 {
        return;
    }
    let mut events = Vec::new();
    if source.attacker.is_some() {
        m.extra.armadillo.danger = 80;
        if can_stay_rolled_up(m) {
            roll_up(m, &mut events);
        }
    } else if environmental(source.kind) {
        roll_out(m, &mut events);
    }
    m.outbox.append(&mut events);
}
/// `DamageTypeTags.PANIC_ENVIRONMENTAL_CAUSES`.
pub fn environmental(kind: DamageKind) -> bool {
    matches!(
        kind,
        DamageKind::Cactus
            | DamageKind::OnFire
            | DamageKind::InFire
            | DamageKind::Lava
            | DamageKind::LightningBolt
            | DamageKind::HotFloor
            | DamageKind::Freeze
            | DamageKind::SulfurCubeHot
    )
}
/// The hurt sound: a ball's is muffled, and it has no ambient sound
/// (`getAmbientSound`, `getHurtSound`); empty is none.
pub fn sounds(m: &Mob) -> [&'static str; 3] {
    let [ambient, hurt, death] = m.kind.sounds;
    if scared(m) {
        ["", "entity.armadillo.hurt_reduced", death]
    } else {
        [ambient, hurt, death]
    }
}

/// `EntityTypeTags.UNDEAD`.
fn undead(s: Species) -> bool {
    matches!(
        s,
        Species::Skeleton
            | Species::Stray
            | Species::WitherSkeleton
            | Species::SkeletonHorse
            | Species::Bogged
            | Species::Parched
            | Species::ZombieHorse
            | Species::CamelHusk
            | Species::Zombie
            | Species::ZombieVillager
            | Species::ZombifiedPiglin
            | Species::Zoglin
            | Species::Drowned
            | Species::Husk
            | Species::ZombieNautilus
            | Species::Wither
            | Species::Phantom
    )
}
/// `Armadillo.isScaredBy` for the nearby living entities: within 7 blocks
/// sideways and 2 up and down, an undead mob, the last attacker, or a
/// player who sprints or rides.
fn scared_by_someone(m: &Mob, w: &MobWorld) -> bool {
    let area = m.bounds().inflate(Vec3::new(7.0, 2.0, 7.0));
    let attacker =
        m.ai.last_hurt_by
            .filter(|_| m.age as i32 - m.ai.last_hurt_by_time <= 100);
    if let Some(p) = w.selected_player()
        && p.alive
        && !p.spectator
        && p.bounds.intersects(area)
        && (attacker == Some(Who::Player) || p.sprinting || p.riding)
    {
        return true;
    }
    w.others_near(area).any(|s| {
        s.id != m.id
            && s.alive
            && s.bounds.intersects(area)
            && (undead(s.species) || attacker == Some(Who::Mob(s.id)))
    })
}

/// `Armadillo.customServerAiStep`'s brain: memories expire, the scare
/// sensor scans every fifth tick, the core's rolling out, then the
/// `ArmadilloBallUp` behaviour of the PANIC activity.
pub fn server_ai_step(m: &mut Mob, cx: &mut Cx) {
    let events = &mut *cx.events;
    let a = &mut m.extra.armadillo;
    if a.danger > 0 {
        a.danger -= 1;
    }
    a.sensor -= 1;
    if a.sensor <= 0 {
        a.sensor = 5;
        if !can_stay_rolled_up(m) {
            m.extra.armadillo.danger = 0;
        } else if scared_by_someone(m, cx.w) {
            m.extra.armadillo.danger = 80;
        }
    }
    // ARMADILLO_ROLLING_OUT: no danger left in mind.
    if m.extra.armadillo.danger == 0 && scared(m) {
        roll_out(m, events);
    }
    if m.extra.armadillo.panic_activity && !m.extra.armadillo.ball_up && m.on_ground && !liquid(m) {
        // ArmadilloBallUp.start: `Behavior.tryStart` draws the duration from
        // the level random even though 6000 cannot vary (`nextInt(1)` still
        // advances the LCG), and ends it that many ticks on.
        let _ = cx.level.random().next_int_bound(1);
        m.extra.armadillo.ball_up = true;
        m.extra.armadillo.ball_up_end = i64::from(m.age) + BALL_UP_DURATION;
        roll_up(m, events);
    }
    if m.extra.armadillo.ball_up {
        ball_up_tick(m, events);
    }
    let a = &mut m.extra.armadillo;
    a.panic_activity = a.danger > 0 && !m.ai.panicking;
}
fn liquid(m: &Mob) -> bool {
    m.fluids.in_water || m.fluids.in_lava
}
/// `ArmadilloBallUp`'s duration, in ticks (`ArmadilloAi`).
const BALL_UP_DURATION: i64 = 6000;
/// `ArmadilloBallUp.tickOrStop`.
fn ball_up_tick(m: &mut Mob, events: &mut Vec<MobEvent>) {
    // `Behavior.tickOrStop` stops on `timedOut` as on a failed `canStillUse`;
    // `ArmadilloBallUp.stop` rolls out only when it cannot stay rolled up.
    if !scared(m) || i64::from(m.age) > m.extra.armadillo.ball_up_end {
        m.extra.armadillo.ball_up = false;
        if !can_stay_rolled_up(m) {
            roll_out(m, events);
        }
        return;
    }
    let a = &mut m.extra.armadillo;
    if a.next_peek > 0 {
        a.next_peek -= 1;
    }
    if a.state == ROLLING && a.in_state_ticks > animation_duration(ROLLING) {
        set_state(m, SCARED);
        if m.on_ground {
            play(m, events, "entity.armadillo.land");
        }
        return;
    }
    let danger = m.extra.armadillo.danger;
    let around = danger > 75;
    if around != m.extra.armadillo.danger_was_around {
        m.extra.armadillo.next_peek = next_peek_timer(m);
    }
    m.extra.armadillo.danger_was_around = around;
    let state = m.extra.armadillo.state;
    if state == SCARED {
        if m.extra.armadillo.next_peek == 0 && m.on_ground && around {
            peek(m, events);
            m.extra.armadillo.next_peek = next_peek_timer(m);
        }
        if danger < animation_duration(UNROLLING) {
            play(m, events, "entity.armadillo.unroll_start");
            set_state(m, UNROLLING);
        }
    } else if state == UNROLLING && danger > animation_duration(UNROLLING) {
        set_state(m, SCARED);
    }
}
/// `ArmadilloBallUp.pickNextPeekTimer`.
fn next_peek_timer(m: &mut Mob) -> i32 {
    animation_duration(SCARED) + m.random.next_int_between_inclusive(100, 400).unwrap_or(100)
}
/// `level.broadcastEntityEvent(body, 64)`. The server plays nothing: each
/// client plays the peek sound from the event (`peek_sound`).
fn peek(m: &mut Mob, events: &mut Vec<MobEvent>) {
    entity_event(m, 64);
    let at = [m.position.x, m.position.y, m.position.z];
    events.push(MobEvent::EntityEvent {
        mob: m.id,
        event: 64,
        at,
    });
}
/// `Armadillo.handleEntityEvent`: 64 is a peek.
pub fn entity_event(m: &mut Mob, event: u8) {
    if event == 64 {
        m.extra.armadillo.peek_received = true;
    }
}
/// `Armadillo.handleEntityEvent(64)` on a client: `playLocalSound` of
/// `ARMADILLO_PEEK` at the armadillo, 1.0 and 1.0, not distance-delayed.
pub fn peek_sound(m: &Mob, event: u8) -> Option<MobEvent> {
    (event == 64 && m.species() == Species::Armadillo).then(|| {
        MobEvent::Sound(
            "entity.armadillo.peek",
            [m.position.x, m.position.y, m.position.z],
            1.0,
            1.0,
        )
    })
}

/// `Armadillo.tick`: the animation states on a client, the ball's head held
/// to its body, and `inStateTicks`. Server and client both run it.
pub fn tick(m: &mut Mob) {
    animate(m);
    if scared(m) {
        // clampHeadRotationToBody with getMaxHeadYRot 0.
        m.head_yaw += super::living::wrap(m.body_yaw - m.head_yaw);
    }
    m.extra.armadillo.in_state_ticks += 1;
}
/// `Armadillo.setupAnimationStates`.
fn animate(m: &mut Mob) {
    let age = m.age as f32;
    let a = &mut m.extra.armadillo;
    let s = &mut m.anim.states;
    match a.state {
        ROLLING => {
            s[ROLL_OUT].stop();
            s[ROLL_UP].start_if_stopped(age);
            s[PEEK].stop();
        }
        SCARED => {
            s[ROLL_OUT].stop();
            s[ROLL_UP].stop();
            if a.peek_received {
                s[PEEK].stop();
                a.peek_received = false;
            }
            if a.in_state_ticks == 0 {
                s[PEEK].start(age);
                s[PEEK].fast_forward(animation_duration(SCARED));
            } else {
                s[PEEK].start_if_stopped(age);
            }
        }
        UNROLLING => {
            s[ROLL_OUT].start_if_stopped(age);
            s[ROLL_UP].stop();
            s[PEEK].stop();
        }
        _ => {
            s[ROLL_OUT].stop();
            s[ROLL_UP].stop();
            s[PEEK].stop();
        }
    }
}

/// `ArmadilloAi.ArmadilloPanic`: it unrolls, then runs.
#[derive(Clone, Debug)]
struct ArmadilloPanic(AnimalPanic);
impl Goal for ArmadilloPanic {
    goal_clone!();
    fn flags(&self) -> u8 {
        self.0.flags()
    }
    fn name(&self) -> &'static str {
        "Panic"
    }
    fn can_use(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        self.0.can_use(m, cx)
    }
    fn can_continue(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        self.0.can_continue(m, cx)
    }
    fn start(&mut self, m: &mut Mob, cx: &mut Cx) {
        roll_out(m, cx.events);
        self.0.start(m, cx);
    }
    fn tick(&mut self, m: &mut Mob, cx: &mut Cx) {
        self.0.tick(m, cx);
    }
    fn stop(&mut self, m: &mut Mob, cx: &mut Cx) {
        self.0.stop(m, cx);
    }
    fn every_tick(&self) -> bool {
        self.0.every_tick()
    }
}
/// A behaviour of the IDLE activity: `ArmadilloAi.updateActivity` picks
/// PANIC over it while danger is in mind and it is not panicking, and a
/// ball does not walk (`ArmadilloAi$1`, its `MoveToTargetSink`).
#[derive(Clone, Debug)]
struct Idle<G>(G);
fn idle(m: &Mob) -> bool {
    !scared(m) && !m.extra.armadillo.panic_activity
}
impl<G: Goal + Clone + 'static> Goal for Idle<G> {
    goal_clone!();
    fn flags(&self) -> u8 {
        self.0.flags()
    }
    fn name(&self) -> &'static str {
        self.0.name()
    }
    fn can_use(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        idle(m) && self.0.can_use(m, cx)
    }
    fn can_continue(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        idle(m) && self.0.can_continue(m, cx)
    }
    fn start(&mut self, m: &mut Mob, cx: &mut Cx) {
        self.0.start(m, cx);
    }
    fn stop(&mut self, m: &mut Mob, cx: &mut Cx) {
        self.0.stop(m, cx);
    }
    fn every_tick(&self) -> bool {
        self.0.every_tick()
    }
    fn tick(&mut self, m: &mut Mob, cx: &mut Cx) {
        self.0.tick(m, cx);
    }
}
/// `FollowTemptation` with `ArmadilloAi.initIdleActivity`'s close enough
/// distance: 1 block for a baby, 2 for an adult.
#[derive(Clone, Debug)]
struct ArmadilloTempt(Tempt);
impl Goal for ArmadilloTempt {
    goal_clone!();
    fn flags(&self) -> u8 {
        self.0.flags()
    }
    fn name(&self) -> &'static str {
        self.0.name()
    }
    fn can_use(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        self.0.can_use(m, cx)
    }
    fn can_continue(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        self.0.can_continue(m, cx)
    }
    fn start(&mut self, m: &mut Mob, cx: &mut Cx) {
        self.0.start(m, cx);
    }
    fn stop(&mut self, m: &mut Mob, cx: &mut Cx) {
        self.0.stop(m, cx);
    }
    fn tick(&mut self, m: &mut Mob, cx: &mut Cx) {
        self.0.stop_distance = if m.is_baby() { 1.0 } else { 2.0 };
        self.0.tick(m, cx);
    }
}
/// `SetWalkTargetFromLookTarget.create(speed, 3)` of `ArmadilloAi`'s idle
/// movement behaviours: walk toward the player being looked at
/// (`SetEntityLookTargetSometimes(PLAYER, 6.0, 30..60)`) while farther than
/// 3 blocks from it, at the behaviour's speed. The random look point sits
/// ~1 block away — inside the close-enough distance — so it draws no walk.
#[derive(Clone, Debug)]
struct WalkToLookTarget {
    speed: f64,
    /// The block the current walk targets (the player's, refreshed in `tick`
    /// as in the behaviour, which re-reads the look target every tick).
    target_block: Option<[i32; 3]>,
}
impl WalkToLookTarget {
    /// Whether the current look target is the selected player's eye (some
    /// look goal aimed there recently): a random look point, or none, does
    /// not count — the behaviour walks only to what is being looked at.
    fn looking_at_player(m: &Mob, cx: &Cx) -> bool {
        // `cooldown` is the look control's recently-aimed timer (`set_look_at`
        // refreshes it): an expired look leaves stale coordinates behind, and
        // only a live one counts.
        m.ai.look.cooldown > 0
            && cx.w.selected_player().is_some_and(|p| {
                let wanted = Vec3::new(
                    m.ai.look.wanted[0],
                    m.ai.look.wanted[1],
                    m.ai.look.wanted[2],
                );
                wanted.distance_squared(Vec3::new(p.eye[0], p.eye[1], p.eye[2])) <= 0.25
            })
    }
    fn block_of(at: Vec3) -> [i32; 3] {
        [
            at.x.floor() as i32,
            at.y.floor() as i32,
            at.z.floor() as i32,
        ]
    }
}
impl Goal for WalkToLookTarget {
    goal_clone!();
    fn flags(&self) -> u8 {
        MOVE
    }
    fn can_use(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        if !Self::looking_at_player(m, cx) || !m.can_see_player(cx.w, 6.0) {
            return false;
        }
        let Some(at) = cx.w.selected_player().map(|p| p.position) else {
            return false;
        };
        if m.distance_sqr(at) <= 3.0 * 3.0 {
            return false;
        }
        let block = Self::block_of(at);
        // Within the path's arrival tolerance (block-Manhattan, as the
        // pathfinder measures it) the path would be just the current node:
        // starting it would spin in place instead of approaching.
        let from = Self::block_of(m.position);
        let manhattan =
            (block[0] - from[0]).abs() + (block[1] - from[1]).abs() + (block[2] - from[2]).abs();
        if manhattan <= 3 {
            return false;
        }
        m.ai.pending_path = m.create_path_to(cx.w, block, 3);
        if m.ai.pending_path.is_some() {
            self.target_block = Some(block);
        }
        m.ai.pending_path.is_some()
    }
    fn can_continue(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        !m.ai.nav.is_done()
            && Self::looking_at_player(m, cx)
            && cx.w.selected_player().is_some_and(|p| {
                let distance = m.distance_sqr(p.position);
                distance > 3.0 * 3.0 && distance <= 6.0 * 6.0
            })
    }
    fn start(&mut self, m: &mut Mob, cx: &mut Cx) {
        let path = m.ai.pending_path.take();
        m.nav_move_to_path(cx.w, path, self.speed);
    }
    fn tick(&mut self, m: &mut Mob, cx: &mut Cx) {
        // The behaviour re-reads the look target every tick: follow the
        // player to its current block instead of the one at goal start.
        if !Self::looking_at_player(m, cx) {
            return;
        }
        let Some(at) = cx.w.selected_player().map(|p| p.position) else {
            return;
        };
        let block = Self::block_of(at);
        if self.target_block != Some(block)
            && let Some(path) = m.create_path_to(cx.w, block, 3)
        {
            m.nav_move_to_path(cx.w, Some(path), self.speed);
            self.target_block = Some(block);
        }
    }
    fn stop(&mut self, m: &mut Mob, _: &mut Cx) {
        self.target_block = None;
        m.nav_stop();
    }
}

/// The behaviours that do not run while the armadillo is a ball: its
/// `MoveToTargetSink` and the idle activity's walking and looking.
#[derive(Clone, Debug)]
struct Rolled;
impl Goal for Rolled {
    goal_clone!();
    fn flags(&self) -> u8 {
        MOVE | LOOK
    }
    fn can_use(&mut self, m: &mut Mob, _cx: &mut Cx) -> bool {
        scared(m)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mobs::sensor_scan_tests::kind;
    use std::sync::Arc;

    /// An armadillo on the ground.
    fn armadillo() -> Mob {
        let mut kind = kind();
        let k = Arc::make_mut(&mut kind);
        k.id = "minecraft:armadillo".into();
        k.species = Species::Armadillo;
        let mut m = Mob::new(1, kind, Vec3::ZERO, 0.0);
        m.on_ground = true;
        m
    }

    /// ArmadilloBallUp's peek sends only entity event 64; the sound is each
    /// client's `Armadillo.handleEntityEvent` (#20923), so a vanilla server's
    /// armadillo is heard and a Horizon server's isn't heard twice.
    #[test]
    fn a_peek_is_heard_from_the_event_on_the_client() {
        let mut m = armadillo();
        m.position = Vec3::new(1.0, 2.0, 3.0);
        set_state(&mut m, SCARED);
        let a = &mut m.extra.armadillo;
        a.ball_up = true;
        a.danger = 80;
        a.danger_was_around = true;
        a.next_peek = 1;
        let mut events = Vec::new();
        ball_up_tick(&mut m, &mut events);
        assert!(
            events
                .iter()
                .any(|e| matches!(e, MobEvent::EntityEvent { event: 64, .. })),
            "the server broadcasts the peek event"
        );
        assert!(
            !events
                .iter()
                .any(|e| matches!(e, MobEvent::Sound(s, ..) if *s == "entity.armadillo.peek")),
            "the server plays no peek sound itself"
        );
        let Some(MobEvent::Sound(name, at, volume, pitch)) = peek_sound(&m, 64) else {
            panic!("event 64 plays the peek sound on the client");
        };
        assert_eq!(
            (name, at, volume, pitch),
            ("entity.armadillo.peek", [1.0, 2.0, 3.0], 1.0, 1.0)
        );
        assert!(peek_sound(&m, 63).is_none(), "only event 64 peeks");
    }

    /// `ArmadilloBallUp` lasts 6000 ticks (`Behavior.timedOut`): stopped at
    /// the timeout it rolls out only when it cannot stay rolled up, so a
    /// threatened armadillo past 6000 ticks that has just lost the ground
    /// under it (here, water) unrolls instead of staying a ball.
    #[test]
    fn a_ball_up_that_times_out_rolls_out_only_when_it_cannot_stay_rolled_up() {
        let mut m = armadillo();
        set_state(&mut m, SCARED);
        m.age = 100;
        let a = &mut m.extra.armadillo;
        a.ball_up = true;
        a.ball_up_end = 100 + BALL_UP_DURATION;
        a.danger = 80;
        a.danger_was_around = true;
        a.next_peek = 400;
        // At the end tick itself `timedOut` is still false (`now > end`).
        m.age = 100 + BALL_UP_DURATION as u32;
        let mut events = Vec::new();
        ball_up_tick(&mut m, &mut events);
        assert!(m.extra.armadillo.ball_up, "still running at the end tick");
        assert_eq!(state(&m), SCARED);
        // One tick past: stopped, but a ball that can stay rolled up stays a
        // ball (`ArmadilloBallUp.stop` rolls out only when it cannot).
        m.age += 1;
        ball_up_tick(&mut m, &mut events);
        assert!(!m.extra.armadillo.ball_up, "timed out");
        assert_eq!(state(&m), SCARED, "able to stay rolled up, still a ball");
        // Running again past its end while it cannot stay rolled up (in
        // water): the stop rolls it out.
        m.extra.armadillo.ball_up = true;
        m.fluids.in_water = true;
        ball_up_tick(&mut m, &mut events);
        assert!(!m.extra.armadillo.ball_up);
        assert_eq!(state(&m), IDLE, "cannot stay rolled up, so it unrolls");
    }

    /// `Behavior.tryStart` draws the duration from the level random at every
    /// start, made even when it cannot vary: `nextInt(6000 + 1 - 6000)` is
    /// `nextInt(1)`, which still advances the LCG one primitive draw.
    /// Starting `ArmadilloBallUp` consumes exactly that one draw from the
    /// level stream (and no other level draw happens on that tick).
    #[test]
    #[ignore = "daily"]
    fn a_started_ball_up_draws_the_duration_from_the_level_random() {
        use horizon_core::random::RandomSource;
        let ran = crate::mobs::world::with_test_world(&[], |w, types| {
            let kind = Arc::new(types.types["minecraft:armadillo"].clone());
            let mut m = Mob::new(1, kind, Vec3::new(0.5, 64.0, 0.5), 0.0);
            m.on_ground = true;
            let a = &mut m.extra.armadillo;
            a.panic_activity = true;
            a.danger = 80;
            a.sensor = 5;
            let mut test_level = crate::health::TestLevel::new(99);
            let mut expected = test_level.random().clone();
            let mut events = Vec::new();
            {
                let mut level = test_level.level();
                server_ai_step(
                    &mut m,
                    &mut Cx {
                        w,
                        level: &mut level,
                        events: &mut events,
                    },
                );
            }
            assert!(m.extra.armadillo.ball_up, "the ball-up started");
            assert_eq!(
                m.extra.armadillo.ball_up_end,
                i64::from(m.age) + BALL_UP_DURATION,
                "6000 ticks on"
            );
            // The level stream advanced by exactly the one duration draw.
            assert_eq!(expected.next_int_bound(1), Ok(0));
            assert_eq!(
                test_level.random().next_int(),
                expected.next_int(),
                "one primitive level draw consumed at the start"
            );
        });
        assert!(ran, "vanilla data is missing");
    }

    /// Spider eyes are armadillo food. Rolled up, the click fails; a brush
    /// does not. Idle, food is left to `Animal.mobInteract`.
    #[test]
    fn a_rolled_up_armadillo_refuses_food() {
        let mut m = armadillo();
        set_state(&mut m, SCARED);
        assert!(client_rejects_food(&m, "minecraft:spider_eye"));
        assert!(!client_rejects_food(&m, "minecraft:brush"));
        set_state(&mut m, IDLE);
        assert!(!client_rejects_food(&m, "minecraft:spider_eye"));
    }

    #[test]
    fn a_hit_rolls_it_up_into_a_ball() {
        // Armadillo.actuallyHurt: a hit by a living thing curls it up and
        // keeps the danger in mind for 80 ticks, so the model shows the
        // shell instead of the armadillo (#2759).
        let mut m = armadillo();
        after_hurt(&mut m, &Damage::player([0.0, 0.0, 0.0]));
        assert_eq!(state(&m), ROLLING);
        // Armadillo.rollUp: the roll sound.
        assert!(
            m.outbox
                .iter()
                .any(|e| matches!(e, MobEvent::Sound(s, ..) if *s == "entity.armadillo.roll")),
            "the roll plays its sound"
        );
        // ArmadilloState.shouldHideInShell: the shell shows after five ticks.
        for _ in 0..6 {
            tick(&mut m);
        }
        assert!(hiding_in_shell(&m), "the model shows the shell");
    }

    /// Armadillo.rollUp and rollOut post `GameEvent.ENTITY_ACTION` (#8714),
    /// silent or not, for the sculk sensors and wardens nearby.
    #[test]
    fn rolling_up_and_out_posts_entity_action() {
        let action = |events: &[MobEvent]| {
            events.iter().any(|e| {
                matches!(e, MobEvent::GameEvent { event, source: 1, .. }
                    if *event == "minecraft:entity_action")
            })
        };
        let mut m = armadillo();
        m.silent = true;
        let mut events = Vec::new();
        roll_up(&mut m, &mut events);
        assert_eq!(state(&m), ROLLING);
        assert!(action(&events), "rolling up posts entity_action");
        let mut events = Vec::new();
        roll_out(&mut m, &mut events);
        assert_eq!(state(&m), IDLE);
        assert!(action(&events), "rolling out posts entity_action");
        // Neither posts anything when it doesn't change state.
        let mut events = Vec::new();
        roll_out(&mut m, &mut events);
        assert!(!action(&events));
    }

    /// Runs the goals of `m` for `ticks` ticks; the events.
    fn run_goals(m: &mut Mob, w: &MobWorld, ticks: u32) -> Vec<MobEvent> {
        let mut events = Vec::new();
        let mut goals = std::mem::take(&mut m.ai.goals);
        let mut test_level = crate::health::TestLevel::new(0);
        let level = &mut test_level.level();
        let mut cx = Cx {
            w,
            level,
            events: &mut events,
        };
        for _ in 0..ticks {
            goals.tick(m, &mut cx);
        }
        m.ai.goals = goals;
        events
    }
    /// Real armadillos from the vanilla data, with their goals, at these
    /// spots; `None` without the data.
    fn real<const N: usize>(at: [[f64; 3]; N]) -> Option<[Mob; N]> {
        let mut out = None;
        crate::mobs::world::with_test_world(&[], |_, types| {
            let kind = Arc::new(types.types["minecraft:armadillo"].clone());
            let mut id = 0;
            out = Some(at.map(|[x, y, z]| {
                id += 1;
                let mut m = Mob::new(id, kind.clone(), Vec3::new(x, y, z), 0.0);
                m.on_ground = true;
                m
            }));
        });
        out
    }

    /// `SetWalkTargetFromLookTarget.create(1.0, 3)`: an armadillo walks
    /// toward the player it looks at (within 6) while farther than 3 away,
    /// and stops the approach once within 3.
    #[test]
    #[ignore = "daily"]
    fn an_armadillo_walks_toward_the_player_it_looks_at() {
        fn build(
            world: &mut crate::world::World,
            registry: &horizon_world::registry::BlockRegistry,
        ) {
            let stone = registry.default_state("minecraft:stone").unwrap();
            for cx in -4..4 {
                for cz in -4..4 {
                    world
                        .chunks
                        .insert((cx, cz), Arc::new(crate::chunk::Chunk::empty(cx, cz)));
                }
            }
            for x in -16..16 {
                for z in -16..16 {
                    world.set(x, -1, z, stone).unwrap();
                }
            }
        }
        let ran = crate::mobs::world::with_built_test_world(&[], build, |w, _| {
            let mut test_level = crate::health::TestLevel::new(0);
            let mut events = Vec::new();
            let scenario = |player_x: f64| {
                let mut w = w.clone();
                w.player = Some(crate::mobs::world::test_player(Vec3::new(
                    player_x, 0.0, 0.5,
                )));
                w
            };
            // Player 5 blocks away: the walk starts at 1.0, and stops inside 3.
            let w = scenario(5.5);
            let mut m = armadillo();
            m.position = Vec3::new(0.5, 0.0, 0.5);
            m.ai.look.wanted = [5.5, 1.62, 0.5];
            m.ai.look.cooldown = 2;
            let mut cx = Cx {
                w: &w,
                level: &mut test_level.level(),
                events: &mut events,
            };
            let mut goal = WalkToLookTarget {
                speed: 1.0,
                target_block: None,
            };
            assert!(goal.can_use(&mut m, &mut cx), "a player 5 blocks away");
            goal.start(&mut m, &mut cx);
            assert_eq!(m.ai.nav.speed_modifier, 1.0, "walks at 1.0");
            m.position = Vec3::new(4.5, 0.0, 0.5);
            assert!(!goal.can_continue(&mut m, &mut cx), "within 3: stop");
            m.position = Vec3::new(0.5, 0.0, 0.5);
            assert!(
                goal.can_continue(&mut m, &mut cx),
                "still approaching from 5"
            );
            // The player sidesteps: the walk re-targets to its new block.
            let mut w2 = w.clone();
            w2.player = Some(crate::mobs::world::test_player(Vec3::new(0.5, 0.0, 5.5)));
            m.ai.look.wanted = [0.5, 1.62, 5.5];
            m.ai.look.cooldown = 2;
            let mut cx = Cx {
                w: &w2,
                level: &mut test_level.level(),
                events: &mut events,
            };
            goal.tick(&mut m, &mut cx);
            assert_eq!(
                m.ai.nav.path.as_ref().map(|path| path.target),
                Some([0, 0, 5]),
                "the walk follows the player to its new block"
            );
            // Looking at a random point instead: no walk starts, though the
            // player is visible 5 blocks away.
            let mut m = armadillo();
            m.position = Vec3::new(0.5, 0.0, 0.5);
            m.ai.look.wanted = [1.5, 1.62, 0.5];
            m.ai.look.cooldown = 2;
            let mut goal = WalkToLookTarget {
                speed: 1.0,
                target_block: None,
            };
            assert!(
                !goal.can_use(&mut m, &mut cx),
                "the look target is a random point, not the player"
            );
            // The look at the player has expired (cooldown 0) though its
            // stale coordinates still name the player's eye: no walk starts.
            let mut m = armadillo();
            m.position = Vec3::new(0.5, 0.0, 0.5);
            m.ai.look.wanted = [5.5, 1.62, 0.5];
            m.ai.look.cooldown = 0;
            let mut cx = Cx {
                w: &w,
                level: &mut test_level.level(),
                events: &mut events,
            };
            let mut goal = WalkToLookTarget {
                speed: 1.0,
                target_block: None,
            };
            assert!(
                !goal.can_use(&mut m, &mut cx),
                "the look at the player has expired"
            );
            // Within 3 already, or past the look range: no walk starts.
            for player_x in [2.5, 3.6, 20.5] {
                let w = scenario(player_x);
                let mut m = armadillo();
                m.position = Vec3::new(0.5, 0.0, 0.5);
                m.ai.look.wanted = [player_x, 1.62, 0.5];
                m.ai.look.cooldown = 2;
                let mut cx = Cx {
                    w: &w,
                    level: &mut test_level.level(),
                    events: &mut events,
                };
                let mut goal = WalkToLookTarget {
                    speed: 1.0,
                    target_block: None,
                };
                assert!(!goal.can_use(&mut m, &mut cx), "player at {player_x}");
            }
        });
        assert!(ran, "vanilla data is missing");
    }

    #[test]
    #[ignore = "daily"]
    fn two_armadillos_in_love_make_a_baby() {
        // ArmadilloAi.initIdleActivity: AnimalMakeLove(ARMADILLO, 1.0), so two
        // armadillos fed spider eyes breed (#3512).
        let Some([mut a, mut b, mut c]) =
            real([[0.5, 64.0, 0.5], [2.5, 64.0, 0.5], [0.5, 64.0, 1.5]])
        else {
            return;
        };
        for m in [&mut a, &mut b, &mut c] {
            m.extra.in_love = 600;
        }
        let partner = [b.seen(None, &crate::items::Items::empty())];
        crate::mobs::world::with_test_world(&partner, |w, _| {
            let events = run_goals(&mut a, w, 80);
            assert!(
                events.iter().any(|e| matches!(
                    e,
                    MobEvent::Breed {
                        parent: 1,
                        partner: 2,
                        ..
                    }
                )),
                "the pair breeds"
            );
            assert_eq!(a.extra.in_love, 0);
            assert_eq!(a.extra.age, 6000, "the parent rests");

            // ArmadilloAi.updateActivity: with danger in mind and no panic,
            // PANIC replaces IDLE and its behaviours do not run, nor do a
            // ball's.
            c.extra.armadillo.panic_activity = true;
            let events = run_goals(&mut c, w, 80);
            assert!(!events.iter().any(|e| matches!(e, MobEvent::Breed { .. })));
            assert!(!c.ai.goals.is_running("Breed"));
            c.extra.armadillo.panic_activity = false;
            set_state(&mut c, SCARED);
            run_goals(&mut c, w, 1);
            assert!(!c.ai.goals.is_running("Breed"), "a ball does not breed");
            set_state(&mut c, IDLE);
            run_goals(&mut c, w, 1);
            assert!(c.ai.goals.is_running("Breed"), "it looks for its mate");
        });
    }

    #[test]
    #[ignore = "daily"]
    fn a_baby_armadillo_follows_an_adult() {
        // BabyFollowAdult(5..16, 1.25) in the idle activity.
        let Some([mut baby, adult]) = real([[0.5, 64.0, 0.5], [8.5, 64.0, 0.5]]) else {
            return;
        };
        baby.extra.age = -24000;
        crate::mobs::world::with_test_world(
            &[adult.seen(None, &crate::items::Items::empty())],
            |w, _| {
                run_goals(&mut baby, w, 1);
                assert!(baby.ai.goals.is_running("BabyFollowAdult"));
                set_state(&mut baby, SCARED);
                run_goals(&mut baby, w, 1);
                assert!(
                    !baby.ai.goals.is_running("BabyFollowAdult"),
                    "not as a ball"
                );
            },
        );
    }

    #[test]
    #[ignore = "daily"]
    fn a_baby_follows_only_adults_its_sensor_box_meets() {
        // NearestLivingEntitySensor.doTick: the entities whose boxes meet the baby's box inflated
        // by FOLLOW_RANGE (16). Both adults are within BabyFollowAdult's 17 blocks. The baby's box
        // (0.35 to 0.7 wide, by its age scale) inflated reaches x = 16.675 to 16.85: the adult at
        // x = 17.0 (0.7 wide, its box from 16.65) is found, the one at x = 17.2 (from 16.85) is
        // not, though a scan of every mob returns it.
        for (x, follows) in [(17.0, true), (17.2, false)] {
            let Some([mut baby, adult]) = real([[0.5, 64.0, 0.5], [x, 64.0, 0.5]]) else {
                return;
            };
            baby.extra.age = -24000;
            crate::mobs::world::with_test_world(
                &[adult.seen(None, &crate::items::Items::empty())],
                |w, _| {
                    run_goals(&mut baby, w, 1);
                    assert_eq!(
                        baby.ai.goals.is_running("BabyFollowAdult"),
                        follows,
                        "x = {x}"
                    );
                },
            );
        }
    }

    #[test]
    #[ignore = "daily"]
    fn a_baby_stays_when_the_adult_is_within_five_blocks() {
        // BabyFollowAdult: `!closerThan(adult, 5)`.
        let Some([mut baby, adult]) = real([[0.5, 64.0, 0.5], [4.5, 64.0, 0.5]]) else {
            return;
        };
        baby.extra.age = -24000;
        crate::mobs::world::with_test_world(
            &[adult.seen(None, &crate::items::Items::empty())],
            |w, _| {
                run_goals(&mut baby, w, 1);
                assert!(!baby.ai.goals.is_running("BabyFollowAdult"));
            },
        );
    }

    #[test]
    #[ignore = "daily"]
    fn a_tempted_baby_comes_closer_than_an_adult() {
        // ArmadilloAi.initIdleActivity: FollowTemptation is close enough at
        // 1 block for a baby and 2 for an adult.
        let Some([mut baby, mut adult]) = real([[0.5, 64.0, 0.5], [4.5, 64.0, 0.5]]) else {
            return;
        };
        baby.extra.age = -24000;
        crate::mobs::world::with_test_world(&[], |w, _| {
            let mut events = Vec::new();
            let mut test_level = crate::health::TestLevel::new(0);
            let level = &mut test_level.level();
            let mut cx = Cx {
                w,
                level,
                events: &mut events,
            };
            let mut tempt = ArmadilloTempt(Tempt::new(1.25, baby.kind.food.clone(), false));
            tempt.tick(&mut baby, &mut cx);
            assert_eq!(tempt.0.stop_distance, 1.0);
            tempt.tick(&mut adult, &mut cx);
            assert_eq!(tempt.0.stop_distance, 2.0);
        });
    }

    #[test]
    fn campfire_damage_is_fire_and_has_no_knockback_but_does_not_cause_panic() {
        // `campfire` is in #is_fire and #no_knockback, but in neither
        // #panic_causes nor #panic_environmental_causes (#4037).
        let source = Damage::of(DamageKind::Campfire);
        assert!(source.is_fire());
        assert!(source.no_knockback());
        assert!(!source.causes_panic());
        assert!(!environmental(DamageKind::Campfire));
    }
    /// `Armadillo.addAdditionalSaveData` writes `state` (the `ArmadilloState`
    /// name, always) and `readAdditionalSaveData` switches to it, `idle` when
    /// the save names none. Horizon models the state and wrote only
    /// `scute_time`, so a rolled-up armadillo unloaded with its chunk came back
    /// idle: hits it took for half the damage past the first point cost it the
    /// whole amount, and its shell went away.
    #[test]
    fn a_rolled_up_armadillo_keeps_its_state_through_the_chunk_save() {
        use crate::entity_nbt::{mob_from_nbt, mob_to_nbt};
        use horizon_core::nbt::Tag;
        fn armadillo_tag(state: Option<&str>) -> Tag {
            let mut fields = vec![
                ("id", Tag::String("minecraft:armadillo".into())),
                (
                    "Pos",
                    Tag::List(vec![
                        Tag::Double(0.5_f64.to_bits()),
                        Tag::Double(64.0_f64.to_bits()),
                        Tag::Double(0.5_f64.to_bits()),
                    ]),
                ),
            ];
            if let Some(state) = state {
                fields.push(("state", Tag::String(state.into())));
            }
            Tag::compound(fields)
        }
        let types = [("minecraft:armadillo".into(), armadillo().kind.clone())].into();
        // A ball takes half of the damage past the first point, and hides in
        // its shell once the roll is five ticks in.
        let mut ball = mob_from_nbt(&armadillo_tag(Some("rolling")), &types, 1, None).unwrap();
        assert_eq!(state(&ball), ROLLING, "the loaded state");
        assert_eq!(reduce_damage(&ball, 10.0), 4.5, "a rolling armadillo");
        ball.extra.armadillo.in_state_ticks = 6;
        assert!(hiding_in_shell(&ball), "six ticks into the roll");
        // The save names the state the armadillo is in now, not the one its
        // compound came in with (`store`, not `storeNullable`).
        let saved = mob_to_nbt(
            &ball,
            [0; 4],
            Some(&armadillo_tag(Some("idle"))),
            None,
            |_| None,
        );
        assert_eq!(saved.get("state"), Some(&Tag::String("rolling".into())));
        let back = mob_from_nbt(&saved, &types, 2, None).unwrap();
        assert_eq!(state(&back), ROLLING, "the reloaded state");
        assert_eq!(reduce_damage(&back, 10.0), 4.5);
        // `switchToState` restarts the time in the state
        // (`onSyncedDataUpdated`), so the shell goes in again six ticks later.
        assert_eq!(back.extra.armadillo.in_state_ticks, 0);
        assert!(!hiding_in_shell(&back), "a reload restarts the roll");
        // No state, or a name that is no state: `orElse(IDLE)`, full damage.
        for absent in [None, Some("sneaking")] {
            let idle = mob_from_nbt(&armadillo_tag(absent), &types, 3, None).unwrap();
            assert_eq!(state(&idle), IDLE, "{absent:?}");
            assert_eq!(reduce_damage(&idle, 10.0), 10.0, "{absent:?}");
        }
    }
}

#[cfg(test)]
mod panic_environmental_tests {
    use super::*;

    /// `#panic_environmental_causes` from the vanilla data: every type in it
    /// panics the armadillo (`Armadillo.actuallyHurt` rolls out).
    #[test]
    fn the_environmental_causes_are_vanillas_tag() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../.local/horizon-client")
            .join(horizon_core::VANILLA_VERSION)
            .join("data/minecraft/tags/damage_type/panic_environmental_causes.json");
        let Ok(text) = std::fs::read_to_string(path) else {
            return;
        };
        let json: serde_json::Value = serde_json::from_str(&text).unwrap();
        let mut ids: Vec<&str> = json["values"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap())
            .collect();
        ids.sort_unstable();
        let kinds = [
            ("minecraft:cactus", DamageKind::Cactus),
            ("minecraft:freeze", DamageKind::Freeze),
            ("minecraft:hot_floor", DamageKind::HotFloor),
            ("minecraft:in_fire", DamageKind::InFire),
            ("minecraft:lava", DamageKind::Lava),
            ("minecraft:lightning_bolt", DamageKind::LightningBolt),
            ("minecraft:on_fire", DamageKind::OnFire),
            ("minecraft:sulfur_cube_hot", DamageKind::SulfurCubeHot),
        ];
        assert_eq!(ids, kinds.map(|(id, _)| id).to_vec());
        for (id, kind) in kinds {
            assert!(environmental(kind), "{id}");
        }
        assert!(!environmental(DamageKind::Drown));
    }
}

#[cfg(test)]
mod armadillo_scute_time_tests {
    use crate::entity_nbt::mob_from_nbt_with_random;
    use crate::mobs::{Mob, MobType};
    use horizon_core::nbt::Tag;
    use horizon_core::{
        geometry::Vec3,
        random::{LegacyRandom, RandomSource},
    };
    use std::{collections::HashMap, sync::Arc};

    /// #15784: `Armadillo`'s constructor draws `scuteTime` from its own random, and
    /// `readAdditionalSaveData` replaces it only with a saved `scute_time`. A load without the
    /// key keeps the constructor's draw (never 0, #12559) and draws nothing more.
    #[test]
    #[ignore = "daily"]
    fn an_armadillo_loaded_without_scute_time_keeps_the_constructors_draw() {
        let ran = crate::mobs::world::with_test_world(&[], |_, all| {
            check(Arc::new(all.types["minecraft:armadillo"].clone()));
        });
        if !ran {
            eprintln!("Prepared mob data unavailable; the armadillo load did not run");
        }
    }

    fn check(armadillo: Arc<MobType>) {
        let types: HashMap<String, Arc<MobType>> =
            [("minecraft:armadillo".to_string(), armadillo.clone())].into();
        let random = || horizon_core::random::EntityRandom::own(LegacyRandom::new(15_784));
        let built = Mob::with_random(1, armadillo, Vec3::ZERO, 0.0, random());
        assert!(
            (6000..12000).contains(&built.extra.egg_time),
            "the constructor's pickNextScuteDropTime: {}",
            built.extra.egg_time
        );
        for (saved, expected) in [(None, built.extra.egg_time), (Some(4321), 4321)] {
            let mut tag = Tag::compound([
                ("id", Tag::String("minecraft:armadillo".into())),
                (
                    "Pos",
                    Tag::List([0.5f64, 64.0, 0.5].map(|v| Tag::Double(v.to_bits())).into()),
                ),
            ]);
            if let (Some(t), Tag::Compound(map)) = (saved, &mut tag) {
                map.insert("scute_time".into(), Tag::Int(t));
            }
            let mut loaded = mob_from_nbt_with_random(&tag, &types, 1, None, random()).unwrap();
            assert_eq!(loaded.extra.egg_time, expected, "saved {saved:?}");
            // The random is where the constructor left it: the load drew nothing more.
            let mut after = built.random.clone();
            assert_eq!(
                loaded.random.next_int(),
                after.next_int(),
                "saved {saved:?}"
            );
        }
    }
}

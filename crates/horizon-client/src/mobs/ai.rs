//! The per-tick mob update in vanilla order (`Entity.baseTick`,
//! `LivingEntity.baseTick/tick/aiStep`, `Mob.serverAiStep`) and the
//! dispatch to each species family's goals and special behaviour.
mod ai_step;
mod block_contact;
mod breathing;
mod despawn;
mod effects;
mod feeding;
mod freezing;
mod register;
mod server_step;
#[cfg(test)]
mod sink_tests;
mod sounds;
mod step;
mod walk_target;

pub use breathing::{
    CAN_BREATHE_UNDER_WATER, can_breathe_under_water, tick_swing, type_breathes_under_water,
};
pub use despawn::{despawn_check, requires_custom_persistence};
pub use feeding::{
    age_up, can_age_up, can_use_golden_dandelion, feed_animal, feed_animal_with_love_decision,
    make_age_locked_particle, set_age_locked_data, takes_food,
};
pub use freezing::{can_freeze, wears_gaze_disguise};
pub(crate) use freezing::{in_powder_snow, wears_freeze_immune};
pub use register::{
    Family, brain_target, custom_move_control, family, hostile_species, is_monster, register,
    set_brain_target, writes_brain_target,
};
pub use sounds::{
    ambient_sound, eating_sound, eating_sound_is_bound, emits_movement, movement_sounds,
    sound_volume, swim_sound,
};
pub use walk_target::{walk_target_ceiling, walk_target_value};

pub(super) use ai_step::push_entities;
#[cfg(test)]
pub(crate) use block_contact::effects_from_blocks;
pub(super) use breathing::in_rain;
#[cfg(test)]
pub(super) use despawn::check_despawn_at;
pub(crate) use effects::flower_contact_effects;
#[cfg(test)]
pub(crate) use effects::tick_effects;
pub(super) use register::drop_invalid_player_target;
pub(super) use server_step::{armadillo_server_ai_step, next_scute_time, server_ai_step};
pub(super) use sounds::{inherited_voice_sounds, play_ambient};
pub(super) use step::inherited_step_sound;

use ai_step::{
    ageable_animal_step, ai_step, burn_undead, count_fall_fly_ticks, drop_tiny_motion,
    grew_up_aboard, hurt_by_water, hurt_teleports, no_ai_navigation_step,
    reset_effect_fall_distance, witch_ai_step,
};
#[cfg(test)]
use ai_step::{hurt, sun_burn_tick};
#[cfg(test)]
use block_contact::apply_entity_write;
use block_contact::walk_and_freeze;
#[cfg(test)]
pub(super) use breathing::base_tick;
pub(super) use breathing::extinguish_if_wet;
use breathing::{BaseTickProgress, apply_mob_air, base_tick_until_breathing, finish_base_tick};
#[cfg(test)]
use breathing::{freeze_tick, noai_refill_air, touches_lava};
use despawn::check_despawn;
#[cfg(test)]
use despawn::{feline_removed_when_far, never_removed_when_far};
use register::pre_tick;
#[cfg(test)]
use server_step::BorrowedGoalSelectors;
#[cfg(test)]
use sounds::turtle_ambient_silent;

#[cfg(test)]
use super::DamageKind;
use super::{
    Damage, Mob, MobEvent, MobWorld, Species, Who, aquatic,
    control::{BodyRotation, LookControl, MoveControl},
    farm,
    goals::{Cx, GoalSelector},
    nav::Navigation,
    path::{PATH_TYPES, Path},
    suffocation::in_wall,
    undead,
};
use crate::breathing::{AirStep, Breath};
use crate::first_person::SwingAnimation;
use crate::health::DamageLevel;
#[cfg(test)]
use crate::powder_snow::particle_velocity as powder_snow_particle_velocity;
use horizon_core::geometry::{Aabb, Vec3};
use horizon_core::jmath::Floor;
use horizon_core::random::RandomSource;

#[cfg(test)]
#[path = "ai/tests/inside_walk_tests.rs"]
mod inside_walk_tests;
#[cfg(test)]
#[path = "ai/tests/noai_refill_air_tests.rs"]
mod noai_refill_air_tests;
#[cfg(test)]
#[path = "ai/tests/powder_snow_particle_tests.rs"]
mod powder_snow_particle_tests;
#[cfg(test)]
#[path = "ai/tests/selector_restore_tests.rs"]
mod selector_restore_tests;

#[cfg(test)]
#[path = "fall_flying_tests.rs"]
mod fall_flying_tests;
#[cfg(test)]
#[path = "fall_immunity_tests.rs"]
mod fall_immunity_tests;
#[path = "ai_glide.rs"]
mod glide;
#[cfg(test)]
#[path = "no_ai_chicken_tests.rs"]
mod no_ai_chicken_tests;
#[cfg(test)]
#[path = "no_ai_species_tests.rs"]
mod no_ai_species_tests;
use glide::update_fall_flying;
#[cfg(test)]
#[path = "cramming_tests.rs"]
mod cramming_tests;
#[cfg(test)]
#[path = "gear_attribute_tests.rs"]
mod gear_attribute_tests;
#[cfg(test)]
#[path = "wet_fire_tests.rs"]
mod wet_fire_tests;

#[derive(Clone, Debug, Default)]
pub struct Ai {
    /// `Mob.homePosition` and `homeRadius`: where a restricted mob stays
    /// (a lead's holder, a happy ghast's float area).
    pub home: Option<([i32; 3], i32)>,
    /// Mob keeps homePosition even when clearHome makes homeRadius -1.
    /// Active homes still use `home`; this only retains its hidden position.
    last_home_position: [i32; 3],
    pub goals: GoalSelector,
    pub targets: GoalSelector,
    pub nav: Navigation,
    pub(super) navigation_redirect: Option<Box<super::nav::Redirect>>,
    pub mov: MoveControl,
    pub look: LookControl,
    pub body: BodyRotation,
    /// JumpControl.jump (requested this tick).
    pub jump: bool,
    /// LivingEntity.jumping
    pub jumping: bool,
    pub no_jump_delay: i32,
    pub xxa: f32,
    pub yya: f32,
    pub zza: f32,
    pub speed: f32,
    pub target: Option<Who>,
    /// Last guest lent to this mob. Only used to reconnect the same combat
    /// binding when a player returns on a new connection.
    pub guest_identity: Option<(u32, [i32; 4])>,
    pub last_hurt_by: Option<Who>,
    pub last_hurt_by_time: i32,
    /// The bare UUID of an unresolved `lastHurtByMob` (see `hurt_by`).
    pub last_hurt_by_ref: Option<[i32; 4]>,
    /// Who a `last_hurt_by` of `Who::Player` is. Not `last_hurt_by_player_ref`,
    /// the kill credit: a pet's hit or a save can name another player there.
    pub last_hurt_by_uuid: Option<[i32; 4]>,
    /// `LivingEntity.lastHurtByPlayerMemoryTime`: ticks left during which
    /// kills count as player kills.
    pub last_hurt_by_player: i32,
    /// The age until which a goal's or sensor's choice keeps the tick's
    /// player on this mob (`MobWorld::see_player`, `lan_mobs::player_for`).
    pub player_hold: i32,
    /// `LivingEntity.lastHurtByPlayer`: the player reference (its UUID), saved
    /// beside the memory time above; `baseTick` drops it once that runs out.
    pub last_hurt_by_player_ref: Option<[i32; 4]>,
    pub no_action_time: i32,
    pub ai_paused: bool, // A mod paused serverAiStep (`MobRef::set_ai_paused`): mobs/ai_pause.rs.
    pub dab_turns: u32,
    /// Ticks skipped by DAB since the previous AI turn (0 when DAB is off).
    pub dab_skipped: u32,
    /// Elapsed ticks represented by the current AI turn (0/1 when DAB is off).
    pub dab_step: u32,
    pub aggressive: bool,
    pub panicking: bool,
    pub malus: [Option<f32>; PATH_TYPES],
    /// A path computed in canUse and consumed by start.
    pub pending_path: Option<Path>,
    /// Sensing: line-of-sight results cached for one tick.
    pub seen_cache: Vec<(Who, bool)>,
    /// Swing animation progress (attackAnim) and ticks.
    pub swing_time: i32,
    pub swinging: bool,
    /// The current swing's `SwingDescription.durationTicks`; 0 is the default 6.
    pub swing_duration: i32,
    /// Walked distance and the next footstep.
    pub steps: super::living::Steps,
}
impl Ai {
    /// `Mob.getHomePosition`, including the position retained by clearHome.
    pub fn home_position(&self) -> [i32; 3] {
        self.home.map_or(self.last_home_position, |(pos, _)| pos)
    }
    /// Adopt only the two persistent home fields after loading Mob data.
    pub fn restore_home(&mut self, pos: [i32; 3], radius: i32) {
        self.last_home_position = pos;
        self.home = (radius != -1).then_some((pos, radius));
    }
    /// `Mob.clearHome`: clear the radius, retaining the position.
    pub fn clear_home(&mut self) {
        self.last_home_position = self.home_position();
        self.home = None;
    }
    /// `Mob.isWithinRestriction(pos)`: an unrestricted mob is within
    /// everywhere.
    pub fn is_within_home(&self, p: [i32; 3]) -> bool {
        self.home
            .is_none_or(|(c, r)| super::goals::within_home(c, r, p))
    }
}
impl Mob {
    /// `LivingEntity.getCurrentSwingDuration`: 6 ticks unless a swing set its own.
    pub fn swing_duration(&self) -> i32 {
        if self.ai.swing_duration > 0 {
            self.ai.swing_duration
        } else {
            6
        }
    }
    /// `SwingState.startIfAble`: a swing inside the first half of the current
    /// one is refused. `swing_time` counts one behind `SwingState.ticks` (a
    /// swing starts at -1 and `tick_swing` counts it up at the end of the
    /// mob's tick, where vanilla's `SwingState.tick` runs at the start of
    /// `baseTick`), so vanilla's `ticks > 0 && ticks <= durationTicks / 2` is
    /// `swing_time >= 0 && swing_time < durationTicks / 2`.
    fn start_swing(&mut self, animation: SwingAnimation, duration: i32) -> bool {
        let half = self.swing_duration() / 2;
        let ticks = self.ai.swing_time + 1;
        if self.ai.swinging && ticks > 0 && ticks <= half {
            return false;
        }
        self.ai.swing_time = -1;
        self.ai.swinging = true;
        self.ai.swing_duration = duration.max(1);
        self.anim.swing_animation = animation;
        true
    }
    /// Whether the current swing is the off hand's (`swing_hand`'s arm
    /// inverted); a swing that named no hand is the main hand's.
    pub fn swing_is_off_hand(&self) -> bool {
        self.extra
            .swing_right_arm
            .is_some_and(|right| right == self.main_arm_left())
    }
    /// LivingEntity.swing
    pub fn swing(&mut self) {
        if self.start_swing(SwingAnimation::DEFAULT, 6) {
            self.extra.swing_right_arm = None;
            self.extra.swing_stab = false;
        }
    }
    /// `LivingEntity.swing(hand, animation, false)` for a swing of `duration`
    /// ticks (`getModifiedSwingDuration`): the arm is `hand.asArm(mainArm)`.
    pub fn swing_hand(&mut self, off_hand: bool, duration: i32) {
        if self.start_swing(SwingAnimation::DEFAULT, duration) {
            self.extra.swing_right_arm = Some(!off_hand != self.main_arm_left());
            self.extra.swing_stab = false;
        }
    }
    /// `swing_hand` for a swing of `animation`, lengthened or shortened by
    /// this mob's haste, conduit power or mining fatigue
    /// (`LivingEntity.getModifiedSwingDuration`). Whether the swing started
    /// (`SwingState.startIfAble`).
    pub fn swing_hand_modified(&mut self, off_hand: bool, animation: SwingAnimation) -> bool {
        let amplifier = |id: &str| {
            self.extra
                .effects
                .iter()
                .find(|e| e.id == id)
                .map(|e| e.amplifier)
        };
        let dig_speed = amplifier("minecraft:haste").max(amplifier("minecraft:conduit_power"));
        let fatigue = amplifier("minecraft:mining_fatigue");
        let duration = crate::first_person::swing_duration(animation, dig_speed, fatigue);
        if self.start_swing(animation, duration) {
            self.extra.swing_right_arm = Some(!off_hand != self.main_arm_left());
            self.extra.swing_stab = animation.kind == 2;
            return true;
        }
        false
    }
}

/// A mob's decided breathing update for this tick.
#[derive(Clone, Copy, Debug)]
pub struct MobAirDecision {
    pub step: AirStep,
    /// True for axolotls and nautiluses (drying out damage), false for drowning.
    pub dry_out: bool,
}

/// State carried across an inline `living_breathe` pause in `base_tick`.
#[derive(Clone, Copy, Debug)]
pub struct BreathingPause {
    pub mob: u32,
    pub decision: MobAirDecision,
    known_speed: Vec3,
    fire: f32,
    lava: bool,
    contact_at: (Aabb, u64),
}

/// A tick either completed or paused at an inline owning-host boundary.
#[derive(Debug)]
pub enum TickProgress {
    Complete(bool),
    Breathing(BreathingPause),
    Consumption {
        decision: super::fox::Consumption,
        /// The base-tick snapshot, before contact ignition or listener writes.
        was_on_fire: bool,
    },
}

/// Run a whole mob tick when no owning-host pause is needed by the caller.
pub fn tick(
    m: &mut Mob,
    w: &MobWorld,
    level: &mut DamageLevel<'_>,
    events: &mut Vec<MobEvent>,
) -> bool {
    let mut progress = tick_until_consumption(m, w, level, events);
    loop {
        match progress {
            TickProgress::Complete(kept) => return kept,
            TickProgress::Breathing(pause) => {
                let answer = Some(pause.decision.step.breath);
                progress = resume_after_breathing(m, w, level, pause, answer, events);
            }
            TickProgress::Consumption {
                decision,
                was_on_fire,
            } => {
                super::fox::apply_consumption(&decision, w, m, level, events);
                return resume_after_consumption(m, w, level, was_on_fire, events);
            }
        }
    }
}

/// Stop before a fox's effect draws so its owner can provide a mutable host.
pub fn tick_until_consumption(
    m: &mut Mob,
    w: &MobWorld,
    level: &mut DamageLevel<'_>,
    events: &mut Vec<MobEvent>,
) -> TickProgress {
    if m.removed {
        return TickProgress::Complete(false);
    }
    // ServerLevel.tick checks despawning before ticking the entity.
    if !check_despawn(m, w, w.nearest_player, w.difficulty.effective == 0.0) {
        m.removed = true;
        return TickProgress::Complete(false);
    }
    // Entity.commonTick: `invulnerableTime` counts down before setOldPosAndRot.
    if m.invulnerable_time > 0 {
        m.invulnerable_time -= 1;
    }
    // `Entity.computeSpeed`: what it moved in the last tick.
    let known_speed = m.position.subtract(m.previous);
    m.previous = m.position;
    m.previous_yaw = m.yaw;
    m.previous_body_yaw = m.body_yaw;
    m.previous_head_yaw = m.head_yaw;
    m.previous_head_pitch = m.head_pitch;
    m.previous_swell = m.swell;
    m.anim.begin_tick();
    super::camel::tick_age(m, w.game_time);
    m.ai.seen_cache.clear();
    if m.ai.last_hurt_by_player > 0 {
        m.ai.last_hurt_by_player -= 1;
    } else {
        // `LivingEntity.baseTick`: the memory spent, the reference goes too.
        m.ai.last_hurt_by_player_ref = None;
    }
    drop_invalid_player_target(m, w);
    if m.species() == Species::ZombifiedPiglin {
        super::undead::validate_piglin_anger(m, w);
    }
    // Mob.tick pre-update hooks (Creeper.tick swells before super.tick).
    pre_tick(m, w, events);
    if m.removed {
        return TickProgress::Complete(false);
    }
    if m.species() == Species::ZombieVillager {
        // ZombieVillager.tick counts the cure down before super.tick, with
        // or without AI (NoAI only skips serverAiStep).
        super::zombie_villager::step(m, &mut Cx { w, level, events });
    }
    super::warden::pre_tick(m, w, events);
    if m.species() == Species::Strider {
        super::strider::pre_tick(m, w, events);
    }
    let was_on_fire = match base_tick_until_breathing(m, w, level, events, known_speed) {
        BaseTickProgress::Done(was_on_fire) => was_on_fire,
        BaseTickProgress::Breathing(pause) => return TickProgress::Breathing(pause),
    };
    after_base_tick(m, w, level, was_on_fire, known_speed, events)
}

/// Resume a mob after its paused `living_breathe` hook, finishing `base_tick`
/// and the rest of the tick (which for a fox may pause again at consumption).
pub fn resume_after_breathing(
    m: &mut Mob,
    w: &MobWorld,
    level: &mut DamageLevel<'_>,
    pause: BreathingPause,
    answer: Option<Breath>,
    events: &mut Vec<MobEvent>,
) -> TickProgress {
    if m.removed {
        return TickProgress::Complete(false);
    }
    if let Some(breath) = answer {
        apply_mob_air(m, w, level, events, pause.decision, breath);
    }
    let was_on_fire = finish_base_tick(
        m,
        w,
        level,
        events,
        pause.fire,
        pause.lava,
        pause.contact_at,
    );
    after_base_tick(m, w, level, was_on_fire, pause.known_speed, events)
}

fn after_base_tick(
    m: &mut Mob,
    w: &MobWorld,
    level: &mut DamageLevel<'_>,
    was_on_fire: bool,
    known_speed: Vec3,
    events: &mut Vec<MobEvent>,
) -> TickProgress {
    if m.impulse_grace_time > 0 {
        m.impulse_grace_time -= 1;
    }
    if m.species() == Species::Rabbit {
        super::rabbit::base_tick(m);
    }
    if !m.alive() && m.death_time >= super::creaking::death_limit(m) {
        // Creaking.tickDeath: a heart's creaking crumbles away.
        if super::creaking::is_creaking(m) && super::creaking::tearing_down(m) {
            super::creaking::tear_down(m, events);
        }
        return TickProgress::Complete(false);
    }
    // LivingEntity.tick: updatingUsingItem, the stab of a spear in use and
    // the wandering trader's drink (its `UseItemGoal` has no tick).
    if m.alive() {
        super::spear_use::update_using_item(m, w, known_speed, events);
        super::trader::update_using_item(m, &mut Cx { w, level, events });
    }
    super::sulfur_cube::adopt_body(m);
    let sleep_answer = m
        .extra
        .villager
        .as_deref_mut()
        .and_then(|e| e.may_continue_sleeping.take());
    // LivingEntity.tick checks the bed even for mobs without AI.
    if super::villager::sleeping(m)
        && !sleep_answer.unwrap_or_else(|| {
            super::villager::sleeping_pos(m).is_some_and(|p| super::villager::is_bed(w, p))
        })
    {
        super::villager::stop_sleeping(m, w, events);
        super::villager_brain::woken(m, w.game_time);
    }
    // Fox.aiStep consumes before its super.aiStep, so the hook and its RNG
    // precede goals, travel and block effects at the resumed position.
    if m.species() == Species::Fox
        && !m.no_ai
        && let Some(decision) = super::fox::ai_step_until_consumption(m, w, events)
    {
        return TickProgress::Consumption {
            decision,
            was_on_fire,
        };
    }
    let kept = ai_and_finish_tick(m, w, level, was_on_fire, events);
    // LivingEntity.tick, after aiStep: a sleeper's xRot is 0 — whatever
    // the tick's look control turned its head toward.
    if super::villager::sleeping(m) {
        m.head_pitch = 0.0;
    }
    TickProgress::Complete(kept)
}

/// Resume a fox after its item effect, before the living AI/movement step.
pub fn resume_after_consumption(
    m: &mut Mob,
    w: &MobWorld,
    level: &mut DamageLevel<'_>,
    was_on_fire: bool,
    events: &mut Vec<MobEvent>,
) -> bool {
    if m.removed {
        return false;
    }
    super::fox::before_living_ai_step(m, w);
    ai_and_finish_tick(m, w, level, was_on_fire, events)
}

fn ai_and_finish_tick(
    m: &mut Mob,
    w: &MobWorld,
    level: &mut DamageLevel<'_>,
    was_on_fire: bool,
    events: &mut Vec<MobEvent>,
) -> bool {
    if m.no_ai {
        // Witch.aiStep picks and drinks its potions before super.aiStep():
        // LivingEntity.tick calls aiStep without AI too, so a NoAI witch
        // on fire still drinks fire resistance.
        witch_ai_step(m, w, events);
        update_fall_flying(m, w, events);
        reset_effect_fall_distance(m);
        // Mob.aiStep still runs without AI: undead burn, endermites age.
        burn_undead(m, w, events);
        if m.species() == Species::Endermite {
            super::hostile::endermite_lifetime(m);
        }
        // AbstractHorse.aiStep (it overrides LivingEntity.aiStep, which NoAI
        // doesn't skip) and AbstractHorse.tick: a NoAI horse still swishes
        // its tail before super.aiStep, then heals, grazes and runs its
        // stand counter and animations. Camel.aiStep calls that super step
        // first too, so a NoAI camel swishes its tail the same way.
        let horse = super::equine::is_equine(m.species())
            && !super::camel::is_camel(m.species())
            && !super::llama::is_llama(m.species());
        let camel = super::camel::is_camel(m.species());
        if horse || camel {
            super::equine::tail_tick(m);
        }
        // AbstractFish.aiStep flops out-of-water fish and tadpoles before
        // super.aiStep(), including when NoAI skips serverAiStep and travel.
        if family(m.species()) == Family::Aquatic {
            aquatic::pre_ai_step(m, events);
        }
        // LivingEntity.aiStep: without AI there is no serverAiStep and no
        // travel, but the motion below 0.003 is still dropped, the blocks'
        // effects still apply (a bubble column's lift, kept for the next
        // tick's move) and pushEntities still runs, so a NoAI mob pushes what
        // it overlaps (and is pushed back by its own push). A mount its rider
        // controls is the exception: the ridden step `serverAiStep` runs for
        // it, and the jump and travel that follow it in `aiStep`, still run
        // here as they do in an AI mob's tick, so a NoAI saddled mount turns
        // and moves under its rider — moved by the rider's client, it only
        // turns and stops, waiting for the client's vehicle moves.
        drop_tiny_motion(m);
        let ridden = m.alive() && !m.ai.ai_paused && super::equine::controlled(m);
        if ridden {
            super::equine::ridden_step(m, w.loop_context, Some(w));
        }
        // A mod asked this mob's navigation and move control to run on (`BehaviourFlags::
        // navigation_ticks`): what `serverAiStep` does after the decisions, then the jump and
        // `travel` of `aiStep`, as an AI mob's tick has them, and the same order.
        if ridden {
            m.handle_jumping(w);
            let input = Vec3::new(
                f64::from(m.ai.xxa),
                f64::from(m.ai.yya),
                f64::from(m.ai.zza),
            );
            if super::equine::moved_by_client(m) {
                // LivingEntity.travelRidden, as in `ai_step`: the rider's
                // client moves it, so the server only stops it.
                m.velocity = Vec3::ZERO;
            } else {
                m.travel(w, level, input, events);
                // A fall's hurt (checkFallDamage) teleports at once.
                hurt_teleports(m, w, events);
            }
            super::equine::drop_ridden_input(m);
        } else if m.behaviour.navigation_ticks && m.alive() && !m.ai.ai_paused {
            no_ai_navigation_step(m, w, level, events);
        }
        walk_and_freeze(m, w, level, events);
        push_entities(m, w, level, events);
        ageable_animal_step(m, w, level, events);
        if m.species() == Species::Chicken {
            // Chicken.aiStep runs without AI too: the wings, the slowed fall
            // (a chicken summoned falling stops by 0.6 a tick) and the eggs.
            farm::chicken_ai_step(m, w, events);
        }
        if m.species() == Species::Allay {
            super::allay::passive_heal(m, w.loop_context);
            super::allay::update_duplication_cooldown(m);
        }
        // Bee.aiStep, Guardian.aiStep and WanderingTrader.aiStep run after
        // their super step with or without AI, after the block effects
        // above: a NoAI bee's hive and flower cooldowns still run down, a
        // guardian out of water still flops (and in water still refills its
        // air), and a wandering trader's despawn delay still counts down to
        // discarding it. Their serverAiStep parts stay AI-only.
        if m.species() == Species::Bee {
            super::bee::ai_step(m, w);
        }
        if matches!(m.species(), Species::Guardian | Species::ElderGuardian) {
            super::guardian::ai_step(m, w, events);
        }
        if m.species() == Species::WanderingTrader {
            super::villager::ai_step(m, w, events);
            super::trader::ai_step(m, w);
        }
        if horse || camel {
            super::equine::ai_step(m, w, events);
        }
        // LivingEntity.aiStep ends in the water's hurt with or without AI;
        // a NoAI enderman's or shulker's hurts still teleport it (hurtServer).
        hurt_by_water(m, w, level, events);
        hurt_teleports(m, w, events);
        // Ravager.aiStep runs outside serverAiStep: NoAI still advances
        // attack/stun/roar, including the stun-to-roar transition.
        if m.species() == Species::Ravager {
            super::ravager::ai_step(m, w, events);
        }
        if family(m.species()) == Family::Aquatic {
            aquatic::no_ai_step(m, w, events);
        }
        super::cube::no_ai_tick(m, w, events); // AbstractCubeMob.tick
        // Shulker.tick after its living tick: a NoAI shell still keeps a
        // face and eases its lid, pushing what the lid opens into.
        if m.species() == Species::Shulker {
            super::shulker::shell_tick(m, w, events);
        }
        // TraderLlama.aiStep still calls maybeDespawn after its super step.
        // Keep unrelated llama healing and its random draw in the AI path.
        if m.species() == Species::TraderLlama {
            super::caravan::trader_llama_tick(m, w);
        }
    } else {
        ai_step(m, w, level, events);
    }
    if m.no_ai && m.species() == Species::Fox {
        super::fox::finish_ai_step(m, w, events);
    }
    finish_tick(m, w, level, was_on_fire, events)
}

/// Resume the living tick after species AI, before block effects and animation.
/// Kept as one continuation so an inline action can regain its owning host and
/// then run the same remaining work, in the original order.
#[inline]
pub fn finish_tick(
    m: &mut Mob,
    w: &MobWorld,
    level: &mut DamageLevel<'_>,
    was_on_fire: bool,
    events: &mut Vec<MobEvent>,
) -> bool {
    count_fall_fly_ticks(m);
    super::finalize::refresh_dirty_attributes(m); // LivingEntity.tick: refreshDirtyAttributes
    extinguish_if_wet(m, w, was_on_fire, events);
    m.reset_unlit_fire();
    if m.species() == Species::SulfurCube && m.alive() {
        // SulfurCube.doPush applies the body's contact damage even with NoAI.
        // Player contact keeps its existing player_push route.
        super::sulfur_cube::mob_contacts(m, w, events);
    }
    // Also refreshDirtyAttributes, after the cube's contacts, which belong to its aiStep.
    // The caller resizes a mob with gear, once it has collected the worn modifiers.
    if !m.has_gear() {
        m.refresh_scale(w);
    }
    if m.species() == Species::Rabbit {
        super::rabbit::post_tick(m);
    }
    // Mob.tickHeadTurn -> BodyRotationControl.clientTick (a frozen creaking's waits).
    if m.alive()
        && (!super::creaking::is_creaking(m) || super::creaking::can_move(m))
        && !super::armadillo::scared(m)
    {
        m.body_rotation_tick();
    }
    events.append(&mut m.outbox);
    m.update_walk_animation();
    super::axolotl::tick_animation(m);
    m.anim.end_tick(m.ai.swinging);
    tick_swing(m);
    flower_contact_effects(m, w);
    // The species' own tick after the living tick, with or without AI.
    match m.species() {
        // CopperGolem.tick: updateWeathering.
        Species::CopperGolem => {
            super::copper_golem::update_weathering(m, w, level.random(), events)
        }
        Species::Strider => super::strider::float(m, w),
        Species::Bat => super::bat::tick(m),
        Species::Bee => super::bee::tick(m, level.random()),
        Species::Allay => super::allay::tick(m, w, events),
        Species::Panda => super::panda::tick(m, w, events),
        Species::Villager => super::villager::tick(m, w.game_time),
        // Vex.tick: gravity off on every tick, AI or not.
        Species::Vex => m.no_gravity = true,
        _ => {}
    }
    aquatic::school_tick(m, w, level.random());
    // Dolphin.tick: after super.tick, NoAI restores the species maximum.
    if m.no_ai && m.species() == Species::Dolphin {
        m.air = m.max_air_supply();
    }
    if m.species() == Species::Mannequin {
        m.extra.static_env_stamp = if m.is_static_mannequin() {
            let at = m.position;
            let [bx, by, bz] = m.block_on_legacy(w);
            let below = w.world.block(bx, by, bz);
            let mut inert = is_inert_static_mannequin_below(&w.facts.get(below).name)
                && !crate::block_contact::step_listens(below);
            if inert {
                let body = m.bounds_at(at).deflate(Vec3::new(1.0e-5, 1.0e-5, 1.0e-5));
                let lo = body.min_position();
                let hi = body.max_position();
                'body_scan: for x in lo.x.floor_i32()..=hi.x.floor_i32() {
                    for y in lo.y.floor_i32()..=hi.y.floor_i32() {
                        for z in lo.z.floor_i32()..=hi.z.floor_i32() {
                            let state = w.world.block(x, y, z);
                            if !is_inert_static_mannequin_inside(&w.facts.get(state).name) {
                                inert = false;
                                break 'body_scan;
                            }
                        }
                    }
                }
            }
            if inert && mob_in_wall(m, w) {
                inert = false;
            }
            inert.then_some((
                w.world.revision,
                [at.x.to_bits(), at.y.to_bits(), at.z.to_bits()],
                [m.width().to_bits(), m.height().to_bits()],
            ))
        } else {
            None
        };
    }
    // TraderLlama.maybeDespawn discards the llama in its aiStep: it leaves the
    // level's entity list in this tick, after the rest of its tick ran.
    !(m.removed && m.species() == Species::TraderLlama)
}

/// `Entity.isInWall`: whether a suffocating block collision shape intersects the mob's eye box.
fn mob_in_wall(m: &Mob, w: &MobWorld) -> bool {
    in_wall(
        m.width(),
        [m.position.x, m.eye_y(), m.position.z],
        |x, y, z, eye_bounds| {
            crate::mobs::suffocation::suffocating_shape_intersects(
                w.world,
                w.suffocation,
                [x, y, z],
                eye_bounds,
            )
        },
    )
}

/// Returns `true` when the supporting block under a static mannequin is a vanilla block with no
/// `step_on` hazard or mod callback that requires running the full tick.
fn is_inert_static_mannequin_below(name: &str) -> bool {
    name.starts_with("minecraft:")
        && !matches!(
            name,
            "minecraft:turtle_egg"
                | "minecraft:magma_block"
                | "minecraft:cactus"
                | "minecraft:sweet_berry_bush"
                | "minecraft:campfire"
                | "minecraft:soul_campfire"
                | "minecraft:pointed_dripstone"
                | "minecraft:wither_rose"
        )
}

/// Returns `true` when a block overlapping a static mannequin's bounding box is a vanilla block
/// with no `entity_inside` hazard or mod callback that requires running the full tick.
fn is_inert_static_mannequin_inside(name: &str) -> bool {
    name.starts_with("minecraft:")
        && !matches!(
            name,
            "minecraft:cactus"
                | "minecraft:sweet_berry_bush"
                | "minecraft:wither_rose"
                | "minecraft:fire"
                | "minecraft:soul_fire"
                | "minecraft:powder_snow"
                | "minecraft:cobweb"
                | "minecraft:honey_block"
        )
}

/// Lightweight tick for an immovable, invulnerable mannequin verified stationary in an inert
/// environment at `(world_revision, m.position, [width, height])`. Falls back to a full tick
/// automatically on any world edit (`world_revision` change), any teleport (position bit change
/// even when `previous` matches `position`), any pose/scale box change, or any flag, velocity,
/// or effect change.
pub fn tick_static_mannequin(m: &mut Mob, world_revision: u64, bottom_y: i32) -> bool {
    let stamp = (
        world_revision,
        [
            m.position.x.to_bits(),
            m.position.y.to_bits(),
            m.position.z.to_bits(),
        ],
        [m.width().to_bits(), m.height().to_bits()],
    );
    if m.extra.static_env_stamp != Some(stamp)
        || !m.is_static_mannequin()
        || m.position.y < f64::from(bottom_y - 64)
    {
        return false;
    }
    m.prepare_tick();
    m.age += 1;
    m.previous = m.position;
    m.previous_yaw = m.yaw;
    m.previous_body_yaw = m.body_yaw;
    m.previous_head_yaw = m.head_yaw;
    m.previous_head_pitch = m.head_pitch;
    m.previous_swell = m.swell;
    m.anim.begin_tick();
    super::finalize::refresh_dirty_attributes(m);
    m.body_rotation_tick();
    m.update_walk_animation();
    m.anim.end_tick(false);
    tick_swing(m);
    true
}

/// The movement speed multiplier of the mob's transient `minecraft:baby`
/// modifier (`Zombie.SPEED_MODIFIER_BABY` +0.5, `Piglin.SPEED_MODIFIER_BABY`
/// +0.2, both `ADD_MULTIPLIED_BASE`): the same modifier `/attribute` reads, so
/// one taken away with `modifier remove` no longer speeds the baby up.
pub fn speed_bonus(m: &Mob) -> f64 {
    match super::finalize::transient(m, super::finalize::Attr::MovementSpeed) {
        Some((amount, super::finalize::Op::AddMultipliedBase)) => 1.0 + amount,
        _ => 1.0,
    }
}

/// Species damage filters (LivingEntity.hurtServer overrides).
pub fn accepts_damage(
    m: &mut Mob,
    source: &Damage,
    _amount: f32,
    attack: &crate::health::Attack,
) -> bool {
    match m.species() {
        Species::Breeze => super::breeze::accepts_damage(m, source),
        Species::Allay => !attack
            .player_uuid
            .is_some_and(|uuid| super::allay::is_liked_player(m, source.attacker, uuid)),
        Species::Creaking => super::creaking::accepts_damage(m, source, attack),
        Species::Wither => super::wither::accepts(m, source, attack, false),
        Species::Warden => super::warden::accepts_damage(m, source),
        Species::Shulker => super::shulker::accepts(m, source, attack),
        // Bat.hurtServer: a hit wakes it.
        Species::Bat => {
            super::bat::hurt(m);
            true
        }
        Species::Bee => {
            super::bee::hurt(m);
            true
        }
        // Wolf.hurtServer, Parrot.hurtServer: a hit it isn't invulnerable to
        // stands it up before LivingEntity.hurtServer, even one the hurt
        // frames then turn away.
        Species::Wolf | Species::Parrot => {
            super::tame::stand_when_hurt(m);
            true
        }
        // Panda.hurtServer: up first, whatever the damage.
        Species::Panda => {
            super::panda::hurt(m);
            true
        }
        Species::Silverfish => {
            super::hostile::silverfish_hurt(m, source);
            true
        }
        Species::Enderman => super::enderman::on_damage(m, source),
        Species::WitherSkeleton | Species::Blaze | Species::MagmaCube | Species::Strider
            if source.is_fire() =>
        {
            false
        }
        _ => true,
    }
}
/// Reactions after taking damage (sounds, anger).
pub fn after_hurt(m: &mut Mob, source: &Damage) {
    m.ai.no_action_time = 0;
    match m.species() {
        Species::Armadillo => super::armadillo::after_hurt(m, source),
        Species::Nautilus | Species::ZombieNautilus => super::nautilus::after_hurt(m, source),
        Species::Zombie
        | Species::Husk
        | Species::Drowned
        | Species::Frostbite
        | Species::ZombieVillager
        | Species::ZombifiedPiglin => super::undead::after_hurt(m, source),
        // PiglinAi.wasHurtBy: drop what is being admired, no admiring for
        // a while after a player's hit, and anger.
        Species::Piglin if source.attacker == Some(Who::Player) => {
            super::piglin::stop_admiring(m);
            m.extra.egg_time = 400;
            m.extra.anger = 600;
        }
        _ => {}
    }
}
/// Mob.doHurtTarget: attack damage (+ species extras) to the target.
pub use super::combat::{do_hurt_target, do_hurt_target_any};
/// Mob.ate: `gameEvent(GameEvent.EAT)`, then (Sheep.ate) the wool grows back and a baby
/// grows.
pub fn ate(m: &mut Mob, events: &mut Vec<MobEvent>) {
    events.push(MobEvent::GameEvent {
        event: "minecraft:eat",
        at: [m.position.x, m.position.y, m.position.z],
        source: m.id,
        state: horizon_world::registry::BlockStateId(0),
    });
    if m.species() == Species::Sheep {
        m.extra.sheared = false;
        // Sheep.ate: only a baby `canAgeUp` (no age lock holds it) grows.
        if can_age_up(m) {
            // AgeableMob.ageUp(60)
            age_up(m, 60, false);
            grew_up_aboard(m, events);
        }
    }
}
/// `NeutralMob.playerDied` for a mob that is neutral: the anger at the
/// player who died ends. The caller checks `forgive_dead_players`.
pub fn forgives_dead_player(m: &Mob) -> bool {
    match m.species() {
        Species::Bee => super::bee::get(m).and_then(|bee| bee.angry_at) == Some(Who::Player),
        Species::PolarBear => m.extra.flag2,
        Species::Enderman | Species::ZombifiedPiglin => {
            m.ai.target == Some(Who::Player) || m.extra.angry_at == Some(Who::Player)
        }
        _ => m.extra.angry_at == Some(Who::Player),
    }
}

/// Apply forgiveness after the caller has dispatched the target change. Anger
/// bookkeeping still occurs if a listener cancels the target change.
pub fn forgive_dead_player_with_change(m: &mut Mob, change: super::TargetChange) {
    if !forgives_dead_player(m) {
        return;
    }
    let previous = m.ai.target;
    forgive_dead_player(m);
    match change {
        super::TargetChange::Keep => m.ai.target = previous,
        super::TargetChange::Set(target) => m.set_target(target),
    }
}

pub fn forgive_dead_player(m: &mut Mob) {
    match m.species() {
        Species::Bee => super::bee::forgive_dead_player(m),
        Species::PolarBear => super::polar_bear::forgive_dead_player(m),
        // The enderman's and zombified piglin's anger is the target they hold
        // (the stare goal, the hurt-by path) and the anger target and timer
        // that outlast it: vanilla's `NeutralMob.playerDied` ends all of it
        // through `stopBeingAngry` when it is the player who died, the last
        // hurt by with it.
        Species::Enderman | Species::ZombifiedPiglin => {
            if forgives_dead_player(m) {
                m.ai.forget_hurt_by(m.age as i32);
                m.ai.target = None;
                super::neutral_anger::stop(m);
            }
        }
        // The iron golem keeps its anger's target as a wolf does
        // (`tame::update_persistent_anger`): `playerDied` ends the anger at
        // that player whether or not it is the golem's target now.
        _ => super::tame::forgive_dead_player(m),
    }
}
/// Species-specific travel (fish, squid, dolphins swim with their own rules).
pub fn custom_travel(
    m: &mut Mob,
    w: &MobWorld,
    level: &mut DamageLevel<'_>,
    input: Vec3,
    events: &mut Vec<MobEvent>,
) -> bool {
    if m.species() == Species::Drowned {
        return undead::drowned_travel(m, w, level, input, events);
    }
    if m.species() == Species::Turtle {
        return super::turtle::travel(m, w, level, input, events);
    }
    if m.species() == Species::Frog {
        return super::frog::travel(m, w, level, input, events);
    }
    match family(m.species()) {
        Family::Aquatic => aquatic::travel(m, w, level, input, events),
        Family::Guardian => super::guardian::travel(m, w, level, input, events),
        // Shulkers never move on their own.
        Family::Shulker => true,
        Family::Allay => super::allay::travel(m, w, level, input, events),
        Family::Vex => super::vex::travel(m, w),
        Family::Nautilus => super::nautilus::travel(m, w, level, input, events),
        _ => false,
    }
}

/// `LivingEntity.updateDataBeforeSync` → `updateDirtyEffects` →
/// `updateInvisibilityStatus`: the shared invisible flag follows the
/// effects only when the mob's data is about to sync (vanilla's
/// `ServerEntity.sendChanges`, after its tick), not inside the tick, so a
/// goal predicate reading `isInvisible` sees the flag as of the last sync.
pub fn update_data_before_sync(m: &mut Mob) {
    if m.effects_dirty {
        let invisible = m.has_effect("minecraft:invisibility");
        m.needs_sync |= m.invisible != invisible;
        m.invisible = invisible;
        m.effects_dirty = false;
    }
}

#[cfg(test)]
#[path = "ai/tests/bucket_axolotl_tests.rs"]
mod bucket_axolotl_tests;
#[cfg(test)]
#[path = "ai/tests/despawn_tests.rs"]
mod despawn_tests;

#[cfg(test)]
fn test_mob_types() -> Option<crate::mobs::MobTypes> {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../.local/horizon-client")
        .join(horizon_core::VANILLA_VERSION);
    if !root.join("entity-types.json").exists() {
        return None;
    }
    Some(crate::mobs::MobTypes::load(&root).unwrap())
}

#[cfg(test)]
#[path = "ai/tests/frog_tests.rs"]
mod frog_tests;

#[cfg(test)]
#[path = "ai/tests/poison_effect_tests.rs"]
mod poison_effect_tests;

#[cfg(test)]
#[path = "ai/tests/hit_effect_tests.rs"]
mod hit_effect_tests;

#[cfg(test)]
#[path = "ai/tests/attack_sound_tests.rs"]
mod attack_sound_tests;

#[cfg(test)]
#[path = "ai/tests/same_vehicle_push_tests.rs"]
mod same_vehicle_push_tests;

#[cfg(test)]
#[path = "ai/tests/warden_push_tests.rs"]
mod warden_push_tests;

#[cfg(test)]
#[path = "ai/tests/ridden_tests.rs"]
mod ridden_tests;

#[cfg(test)]
#[path = "ai/tests/bed_wake_tests.rs"]
mod bed_wake_tests;

#[cfg(test)]
#[path = "ai/tests/turtle_ambient_tests.rs"]
mod turtle_ambient_tests;

#[cfg(test)]
#[path = "ai/tests/feed_tests.rs"]
mod feed_tests;

#[cfg(test)]
#[path = "ai/tests/forgiveness_tests.rs"]
mod forgiveness_tests;

#[cfg(test)]
#[path = "ai/tests/endermite_goal_tests.rs"]
mod endermite_goal_tests;

#[cfg(test)]
#[path = "ai/tests/villager_ambient_tests.rs"]
mod villager_ambient_tests;

#[cfg(test)]
#[path = "ai/tests/fox_screech_tests.rs"]
mod fox_screech_tests;

#[cfg(test)]
#[path = "ai/tests/age_up_tests.rs"]
mod age_up_tests;

#[cfg(test)]
#[path = "ai/tests/in_wall_tests.rs"]
mod in_wall_tests;

#[cfg(test)]
fn build_with(
    block: &'static str,
) -> impl FnOnce(&mut crate::world::World, &horizon_world::registry::BlockRegistry) {
    use std::sync::Arc;

    move |world, registry| {
        let stone = registry.default_state("minecraft:stone").unwrap();
        let state = registry.default_state(block).unwrap();
        for cx in -1..1 {
            for cz in -1..1 {
                world
                    .chunks
                    .insert((cx, cz), Arc::new(crate::chunk::Chunk::empty(cx, cz)));
            }
        }
        for x in -4..4 {
            for z in -4..4 {
                world.set(x, 63, z, stone).unwrap();
            }
        }
        world.set(0, 64, 0, state).unwrap();
    }
}

#[cfg(test)]
#[path = "ai/tests/burn_and_rose_tests.rs"]
mod burn_and_rose_tests;

#[cfg(test)]
#[path = "ai/tests/wither_block_slowdown_tests.rs"]
mod wither_block_slowdown_tests;

#[cfg(test)]
#[path = "ai/tests/silverfish_walk_target_tests.rs"]
mod silverfish_walk_target_tests;

#[cfg(test)]
#[path = "ai/tests/walk_target_ceiling_tests.rs"]
mod walk_target_ceiling_tests;

#[cfg(test)]
#[path = "ai/tests/iron_golem_push_tests.rs"]
mod iron_golem_push_tests;

#[cfg(test)]
#[path = "ai/tests/allay_healing_tests.rs"]
mod allay_healing_tests;

#[cfg(test)]
#[path = "ai/tests/ravager_noai_tests.rs"]
mod ravager_noai_tests;

#[cfg(test)]
#[path = "ai/tests/witch_noai_tests.rs"]
mod witch_noai_tests;

#[cfg(test)]
#[path = "ai/tests/air_tests.rs"]
mod air_tests;

#[cfg(test)]
#[path = "ai/tests/flight_effect_fall_tests.rs"]
mod flight_effect_fall_tests;

#[cfg(test)]
#[path = "ai/tests/breathing_effect_tests.rs"]
mod breathing_effect_tests;

#[cfg(test)]
fn with_air_test_world(water: bool, check: impl FnOnce(&MobWorld<'_>, &super::MobTypes)) -> bool {
    use std::sync::Arc;

    let build = |world: &mut crate::world::World,
                 registry: &horizon_world::registry::BlockRegistry| {
        world
            .chunks
            .insert((0, 0), Arc::new(crate::chunk::Chunk::empty(0, 0)));
        if water {
            let state = registry.default_state("minecraft:water").unwrap();
            for x in 0..=4 {
                for z in 0..=4 {
                    for y in 0..=8 {
                        world.set(x, y, z, state).unwrap();
                    }
                }
            }
        }
    };
    crate::mobs::world::with_built_test_world(&[], build, check)
}

#[cfg(test)]
fn check_dead_air(id: &str, water: bool, no_ai: bool, initial: i32) -> bool {
    with_air_test_world(water, |w, types| {
        let kind = std::sync::Arc::new(types.types[id].clone());
        let mut mob = Mob::new(1, kind, Vec3::new(2.5, 3.0, 2.5), 0.0);
        mob.no_ai = no_ai;
        mob.no_gravity = true;
        mob.persistent = true;
        mob.attrs.speed = 0.0;
        mob.health = 0.0;
        mob.air = initial;
        let mut events = Vec::new();
        let mut test_level = crate::health::TestLevel::new(0);
        base_tick(&mut mob, w, &mut test_level.level(), &mut events);
        assert_eq!(mob.air, initial, "water={water}, NoAI={no_ai}");
        assert_eq!(mob.health, 0.0);
    })
}

#[cfg(test)]
#[path = "ai/tests/dolphin_noai_air_tests.rs"]
mod dolphin_noai_air_tests;

#[cfg(test)]
#[path = "ai/tests/nautilus_noai_air_tests.rs"]
mod nautilus_noai_air_tests;

#[cfg(test)]
#[path = "ai/tests/axolotl_noai_air_tests.rs"]
mod axolotl_noai_air_tests;

#[cfg(test)]
#[path = "ai/tests/freeze_tests.rs"]
mod freeze_tests;
#[cfg(test)]
#[path = "ai/tests/happy_ghast_ambient_tests.rs"]
mod happy_ghast_ambient_tests;

#[cfg(test)]
#[path = "ai/tests/hidden_speed_causal_tests.rs"]
mod hidden_speed_causal_tests;

#[cfg(test)]
#[path = "ai/tests/trader_llama_no_ai_tests.rs"]
mod trader_llama_no_ai_tests;

#[cfg(test)]
#[path = "hurt_teleport_contact_tests.rs"]
mod hurt_teleport_contact_tests;

#[cfg(test)]
#[path = "slime_step_tests.rs"]
mod slime_step_tests;

#[cfg(test)]
#[path = "careful_step_tests.rs"]
mod careful_step_tests;

#[cfg(test)]
#[path = "contact_scan_tests.rs"]
mod contact_scan_tests;

#[cfg(test)]
#[path = "ai/tests/hidden_absorption_promotion_tests.rs"]
mod hidden_absorption_promotion_tests;

#[cfg(test)]
#[path = "ai/tests/baby_speed_tests.rs"]
mod baby_speed_tests;

#[cfg(test)]
#[path = "ai/tests/walk_target_tests.rs"]
mod walk_target_tests;

#[cfg(test)]
#[path = "ai/tests/no_ai_block_effect_tests.rs"]
mod no_ai_block_effect_tests;

#[cfg(test)]
mod damage_order_tests;

//! Mob.serverAiStep, borrowed goal selector guard, and species-specific AI steps.
use super::{Family, family};
use crate::health::DamageLevel;
use crate::mobs::{
    Mob, MobEvent, MobWorld, Species, aquatic, farm,
    goals::{Cx, GoalSelector},
    undead,
};
use horizon_core::random::RandomSource;

// Keep the actual selectors (including partially updated goal state) attached to
// their mob even when a goal callback unwinds. Drop does not invoke goal code.
pub(super) struct BorrowedGoalSelectors<'a> {
    mob: &'a mut Mob,
    pub(super) targets: GoalSelector,
    pub(super) goals: GoalSelector,
}

impl<'a> BorrowedGoalSelectors<'a> {
    pub(super) fn new(mob: &'a mut Mob) -> Self {
        Self {
            targets: std::mem::take(&mut mob.ai.targets),
            goals: std::mem::take(&mut mob.ai.goals),
            mob,
        }
    }
}

impl Drop for BorrowedGoalSelectors<'_> {
    fn drop(&mut self) {
        self.mob.ai.targets = std::mem::take(&mut self.targets);
        self.mob.ai.goals = std::mem::take(&mut self.goals);
    }
}

/// Mob.serverAiStep
pub(in crate::mobs) fn server_ai_step(
    m: &mut Mob,
    w: &MobWorld,
    level: &mut DamageLevel<'_>,
    events: &mut Vec<MobEvent>,
) {
    // A Java `int`: past `i32::MAX` it wraps, as there.
    m.ai.no_action_time = m.ai.no_action_time.wrapping_add(1);
    // A happy ghast set up for its age (ageBoundaryReached runs at once).
    if m.species() == Species::HappyGhast {
        crate::mobs::happy_ghast::ensure_setup(m, Some(w));
    }
    // A saddled mount follows its rider instead of its goals.
    if crate::mobs::equine::controlled(m) {
        crate::mobs::equine::ridden_step(m, w.loop_context, Some(w));
        return;
    }
    // React to hits and dead targets before the selectors can replace them,
    // but only on the turns that will actually run the brain.
    if matches!(m.species(), Species::Piglin | Species::Hoglin) {
        crate::mobs::piglin::before_goals(m, w, level.random(), events);
    }
    crate::mobs::riders::drive(m, w);
    let tick_count = crate::mobs::dab::selector_tick(m);
    let id_based = tick_count + i64::from(m.id);
    {
        let BorrowedGoalSelectors {
            mob,
            targets,
            goals,
        } = &mut BorrowedGoalSelectors::new(m);
        let mut cx = Cx { w, level, events };
        if id_based % 2 != 0 && tick_count > 1 {
            targets.tick_running(mob, &mut cx, false);
            goals.tick_running(mob, &mut cx, false);
        } else {
            targets.tick(mob, &mut cx);
            goals.tick(mob, &mut cx);
        }
    }
    // A creaking looked at stands still: its navigation, move, look and jump
    // controls wait (CreakingPathNavigation and the Creaking*Control).
    let frozen = crate::mobs::creaking::is_creaking(m) && !crate::mobs::creaking::can_move(m);
    // The bee's navigation waits while it pollinates.
    if !frozen && !crate::mobs::bee::pollinating(m) {
        m.nav_tick(w);
    }
    if crate::mobs::monster_brain::has_brain(m.species()) {
        // Breeze/Creaking.customServerAiStep: the brain, then updateActivity.
        crate::mobs::monster_brain::tick(m, w, level, events);
    }
    if m.species() == Species::Villager {
        // Villager.customServerAiStep: the brain, then the raid sound roll.
        crate::mobs::villager::lobotomy::brain_tick(m, w, level, events);
        if let Some(player) = crate::mobs::villager::ext_mut(m).last_traded_player.take() {
            events.push(MobEvent::VillagerTrade { mob: m.id, player });
        }
        let _ = m.random.next_int_bound(100);
    }
    if m.species() == Species::Warden {
        // Warden.customServerAiStep: the brain and its bookkeeping.
        crate::mobs::warden::server_ai_step(m, w, level, events);
    }
    // Sniffer and HappyGhast.customServerAiStep: the brain (a happy ghast's
    // only while it is a ghastling), then updateActivity.
    if m.species() == Species::Sniffer
        || m.species() == Species::HappyGhast && m.is_baby()
        || m.species() == Species::CopperGolem
        || m.species() == Species::Axolotl
        || m.species() == Species::Tadpole
    {
        crate::mobs::animal_brain::tick(m, w, level, events);
    }
    {
        let mut cx = Cx { w, level, events };
        custom_server_ai_step(m, &mut cx);
    }
    if frozen {
        m.ai.jumping = false;
        return;
    }
    if !crate::mobs::axolotl::is_playing_dead(m) {
        m.move_control_tick(w, events);
        // BeeLookControl: still while angry.
        if !(m.species() == Species::Bee && crate::mobs::bee::angry(m, w)) {
            m.look_control_tick();
        }
    }
    m.jump_control_tick();
}
/// `Armadillo.pickNextScuteDropTime`: 5 to 10 minutes.
pub(in crate::mobs) fn next_scute_time(m: &mut Mob) -> i32 {
    m.random.next_int_bound(20 * 60 * 5).unwrap_or(0) + 20 * 60 * 5
}
/// `Armadillo.customServerAiStep`: the scute timer keeps counting down and is
/// only reset once `shouldDropLoot` (not a baby, `mob_drops` on) lets it shed.
pub(in crate::mobs) fn armadillo_server_ai_step(
    m: &mut Mob,
    mob_drops: bool,
    events: &mut Vec<MobEvent>,
) {
    if !m.alive() {
        return;
    }
    m.extra.egg_time -= 1;
    if m.extra.egg_time <= 0 && !m.is_baby() && mob_drops {
        let pitch = (m.random.next_float() - m.random.next_float()) * 0.2 + 1.0;
        events.push(MobEvent::ShedScute {
            mob: m.id,
            at: [m.position.x, m.position.y, m.position.z],
            pitch,
        });
        m.extra.egg_time = next_scute_time(m);
    }
}
pub(super) fn custom_server_ai_step(m: &mut Mob, cx: &mut Cx) {
    match m.species() {
        Species::Rabbit => {
            let target = m.target_info(cx.w).map(|t| t.position);
            crate::mobs::rabbit::server_ai_step(m, target)
        }
        Species::Cat | Species::Ocelot => crate::mobs::tame::feline_server_ai_step(m),
        // Armadillo.customServerAiStep: the brain and its activity, then the scute.
        Species::Armadillo => {
            crate::mobs::armadillo::server_ai_step(m, cx);
            armadillo_server_ai_step(m, cx.w.mob_drops, cx.events);
        }
        Species::Sheep => {}
        Species::Zombie
        | Species::Husk
        | Species::Drowned
        | Species::Frostbite
        | Species::ZombieVillager
        | Species::Skeleton
        | Species::Stray
        | Species::Bogged
        | Species::Parched
        | Species::WitherSkeleton
        | Species::ZombifiedPiglin => undead::custom_server_ai_step(m, cx),
        Species::Vindicator => crate::mobs::illager::vindicator_server_ai_step(m),
        Species::Enderman => crate::mobs::enderman::custom_server_ai_step(m, cx),
        Species::Blaze => crate::mobs::nether::blaze_server_ai_step(m, cx),
        Species::ElderGuardian => crate::mobs::guardian::elder_server_ai_step(m, cx),
        Species::Wither if m.alive() => {
            crate::mobs::wither::custom_server_ai_step(m, cx.w, cx.events)
        }
        // SpellcasterIllager.customServerAiStep.
        Species::Evoker | Species::Illusioner if m.extra.counter > 0 => m.extra.counter -= 1,
        Species::Bat => crate::mobs::bat::server_ai_step(m, cx.w, cx.events),
        Species::Bee => crate::mobs::bee::server_ai_step(m, cx),
        Species::Frog => crate::mobs::frog::server_ai_step(m, cx.w),
        // Hoglin and Piglin.customServerAiStep: brain, activity, conversion.
        Species::Piglin | Species::Hoglin => crate::mobs::piglin::brain_step(m, cx),
        Species::Zoglin => crate::mobs::piglin::zoglin_step(m, cx),
        _ => {}
    }
}
pub(super) fn species_ai_step(
    m: &mut Mob,
    w: &MobWorld,
    level: &mut DamageLevel<'_>,
    events: &mut Vec<MobEvent>,
) {
    if family(m.species()) == Family::Aquatic {
        aquatic::ai_step(m, w, level, events);
    }
    match m.species() {
        Species::Enderman => crate::mobs::enderman::ai_step(m, w, events),
        // Endermite.aiStep: `counter` is the life; an endermite not required
        // to persist is discarded at 2400.
        Species::Endermite => crate::mobs::hostile::endermite_lifetime(m),
        Species::Wolf => crate::mobs::tame::ai_step(m, w, events),
        Species::Cat => crate::mobs::tame::cat_ai_step(m, events),
        Species::IronGolem => crate::mobs::golem::iron_ai_step(m, w),
        Species::Piglin | Species::PiglinBrute | Species::Hoglin | Species::Zoglin => {
            if m.extra.anim_ticks > 0 {
                m.extra.anim_ticks -= 1;
            }
            if m.species() == Species::PiglinBrute && m.alive() {
                crate::mobs::piglin::brute_step(m, w, level.random(), events);
            }
        }
        s if crate::mobs::equine::is_equine(s) => crate::mobs::equine::ai_step(m, w, events),
        Species::Phantom => crate::mobs::phantom::flap_sound_server(m, events),
        Species::Warden => crate::mobs::warden::ai_step(m, events),
        Species::Guardian | Species::ElderGuardian => crate::mobs::guardian::ai_step(m, w, events),
        Species::Vex => crate::mobs::vex::ai_step(m, w, level),
        Species::Ravager => crate::mobs::ravager::ai_step(m, w, events),
        Species::Wither => crate::mobs::wither::ai_step(m, w, level.random(), events),
        Species::Allay => crate::mobs::allay::ai_step(m, w),
        Species::Bee => crate::mobs::bee::ai_step(m, w),
        Species::PolarBear => crate::mobs::polar_bear::ai_step(m, w),
        Species::Breeze => crate::mobs::breeze::ai_step(m),
        Species::Sniffer => crate::mobs::sniffer::ai_step(m, events),
        Species::HappyGhast => crate::mobs::happy_ghast::ai_step(m, w),
        Species::Villager => crate::mobs::villager::ai_step(m, w, events),
        Species::WanderingTrader => {
            crate::mobs::villager::ai_step(m, w, events);
            crate::mobs::trader::ai_step(m, w);
        }
        Species::Shulker => {
            crate::mobs::shulker::tick(m, w, events);
            crate::mobs::shulker::ai_step(m, w, level.random(), events);
        }
        Species::SnowGolem => crate::mobs::golem::snow_ai_step(m, w, events),
        Species::CopperGolem => crate::mobs::copper_golem::ai_step(m, w, events),
        Species::Slime | Species::MagmaCube => crate::mobs::cube::ai_step(m, w, events),
        Species::SulfurCube => {
            crate::mobs::cube::ai_step(m, w, events);
            crate::mobs::sulfur_cube::ai_step(m, w, events);
        }
        Species::Nautilus | Species::ZombieNautilus => {
            crate::mobs::nautilus::ai_step(m, w, level.random(), events)
        }
        Species::Chicken => farm::chicken_ai_step(m, w, events),
        Species::Parrot => crate::mobs::parrot::calculate_flapping(m),
        Species::Armadillo => crate::mobs::armadillo::tick(m),
        Species::Frog => crate::mobs::frog::tick(m),
        Species::Goat => crate::mobs::goat::tick(m),
        Species::Fox => crate::mobs::fox::finish_ai_step(m, w, events),
        Species::Turtle => crate::mobs::turtle::ai_step(m, w, events),
        Species::Sheep if m.extra.anim_ticks > 0 => {
            m.extra.anim_ticks -= 1;
        }
        _ => {}
    }
}

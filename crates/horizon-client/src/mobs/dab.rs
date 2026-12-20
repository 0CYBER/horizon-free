//! Dynamic activation of brain (DAB), an opt-in server setting (`server.toml` `[entities]`, off by
//! default): a mob farther from the nearest player runs its AI on fewer ticks, like Pufferfish's
//! setting of that name. This is not vanilla behaviour, so nothing here runs unless the host turns
//! it on (`HORIZON_DAB=1`, set by `horizon-server` from `[entities] dab`).
//!
//! Only the AI decisions are skipped (`Mob.serverAiStep`: target and goal selectors, the brains,
//! `customServerAiStep`). Navigation, move, look and jump controls, gravity, fluids, pushes, damage,
//! effects, despawn checks, riding and leashes tick as always, and the mob's own random draws of the
//! skipped decisions are not made.
use super::{Mob, MobEvent, MobWorld, Species};
use horizon_core::geometry::Vec3;

/// The four settings. `start` is in blocks.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Dab {
    start_squared: i64,
    max_tick_freq: i64,
    dist_mod: u32,
}

impl Dab {
    /// Pufferfish's defaults are 12, 20 and 8. A frequency below 1 counts as 1, a shift past 62 as 62.
    pub fn new(start_distance: f64, max_tick_freq: i64, activation_dist_mod: u32) -> Self {
        let start = start_distance.max(0.0);
        Self {
            start_squared: (start * start) as i64,
            max_tick_freq: max_tick_freq.max(1),
            dist_mod: activation_dist_mod.min(62),
        }
    }

    /// How many ticks pass between two AI ticks of a mob whose squared distance to the nearest
    /// player is `distance_squared`: 1 within the start distance, else `d² >> mod` between 1 and
    /// the maximum (Pufferfish's formula, on whole squared distances).
    pub fn interval(&self, distance_squared: f64) -> i64 {
        self.interval_from(distance_squared, self.start_squared)
    }

    /// [`Self::interval`] for a mob a mod gave its own start distance (`BehaviourFlags::activation_range`,
    /// in blocks; a non-finite or negative one counts as 0).
    pub fn interval_within(&self, distance_squared: f64, start: f64) -> i64 {
        let start = if start.is_finite() {
            start.max(0.0)
        } else {
            0.0
        };
        self.interval_from(distance_squared, (start * start) as i64)
    }

    fn interval_from(&self, distance_squared: f64, start_squared: i64) -> i64 {
        let d2 = distance_squared as i64; // saturates for huge and NaN values
        if d2 <= start_squared {
            return 1;
        }
        (d2 >> self.dist_mod).clamp(1, self.max_tick_freq)
    }
}

/// The host's setting: `HORIZON_DAB` on (`1`, `on`, `true`), with `HORIZON_DAB_START_DISTANCE`,
/// `HORIZON_DAB_MAX_TICK_FREQ` and `HORIZON_DAB_ACTIVATION_DIST_MOD` over the defaults. Read once.
pub fn settings() -> Option<Dab> {
    static ON: std::sync::OnceLock<Option<Dab>> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        let var = |name: &str| std::env::var(name).ok();
        if !matches!(var("HORIZON_DAB").as_deref(), Some("1" | "on" | "true")) {
            return None;
        }
        let num = |name: &str, default: f64| {
            var(name)
                .and_then(|v| v.trim().parse::<f64>().ok())
                .filter(|v| v.is_finite())
                .unwrap_or(default)
        };
        Some(Dab::new(
            num("HORIZON_DAB_START_DISTANCE", 12.0),
            num("HORIZON_DAB_MAX_TICK_FREQ", 20.0) as i64,
            num("HORIZON_DAB_ACTIVATION_DIST_MOD", 8.0) as u32,
        ))
    })
}

/// A mob hurt this recently keeps its full AI: ~2 s (`Mob.getLastHurtByMobTimestamp`).
const HURT_TICKS: i32 = 40;

/// Whether the mob's AI always runs, however far the player is. Each one keeps a behaviour a
/// player sees or relies on at any distance:
/// - Wither and warden: bosses whose fights and anger would stutter.
/// - A target or anger: it is hunting or being hunted, and a slowed attack is a visible lag.
/// - Hurt in the last ~2 s: it flees, retaliates or calls for help at once.
/// - In a fluid deep enough to float in: `FloatGoal` and the brains' `Swim` jump every tick, or it
///   sinks, drowns or burns.
/// - In a raid: raids are balanced around raiders that act every tick.
/// - Ridden, riding, with passengers, or led: a rider's input and a lead's pull expect a reply.
/// - Tamed and not sitting: it follows or defends its owner, and teleports to them.
/// - A villager actively breeding (`BREED_TARGET` or running `VillagerMakeLove`), claiming a job
///   site (`POTENTIAL_JOB_SITE`), or actively panicking (`HURT_BY`, `NEAREST_HOSTILE`, or
///   `Act::Panic` while not lobotomized): `VillagerMakeLove` gives birth only on an exact tick,
///   job acquisition stalls under multi-tick throttling, and `VillagerPanicTrigger` emits
///   `GolemCheck` only when `game_time % 100 == 0` while `GOLEM_DETECTED_RECENTLY` decays per
///   brain tick. Lobotomized villagers are excluded from the panic exemption so frozen panic state
///   does not keep spinning their server AI ticks.
pub fn exempt(m: &Mob) -> bool {
    matches!(m.species(), Species::Wither | Species::Warden)
        || m.ai.target.is_some()
        || m.extra.anger > 0
        || m.extra.angry_at.is_some()
        || m.hurt_time > 0
        || m.floats()
        || ((m.ai.last_hurt_by.is_some() || m.ai.last_hurt_by_ref.is_some())
            && (m.age as i32).wrapping_sub(m.ai.last_hurt_by_time) <= HURT_TICKS)
        || super::raider::in_raid(m)
        || m.rider.is_some()
        || m.extra.rider.is_some()
        || m.extra.mount.is_some()
        || m.extra.leash.is_some()
        || m.extra.leash_pending.is_some()
        || m.extra.leash_player.is_some()
        || ((m.extra.tame || m.extra.owner.is_some()) && !m.extra.sitting)
        || farm_active_task(m)
        || (m.species() == Species::Villager && villager_active_task(m))
}

fn villager_active_task(m: &Mob) -> bool {
    super::villager_brain::has_breed_target(m)
        || super::villager_brain::is_making_love(m)
        || super::villager_brain::has_potential_job_site(m)
        || (super::villager::ext(m).and_then(|e| e.lobotomized) != Some(true)
            && super::villager_brain::is_panicking(m))
}

/// Whether the mob runs its AI this tick (`tick_count % interval == 0`). Always, with the setting
/// off. A level without a player counts as far away: the longest interval.
pub fn runs_ai(m: &Mob, w: &MobWorld) -> bool {
    let Some(dab) = settings() else {
        return true;
    };
    runs_ai_with(&dab, m, w.nearest_player)
}

/// Non-villager farm and lure behaviours whose timers or movement break if throttled:
/// - Frogs locked onto or sensing a slime/magma cube (`ShootTongue` stores its target in
///   `m.extra.frog`, not `m.ai.target`).
/// - Piglins admiring gold or holding a gold ingot in the off hand (`ADMIRE = 119`).
/// - Bees actively pollinating a flower, carrying nectar back to a hive, or angry.
/// - Sheep actively grazing (`EatBlock` 40-tick graze animation).
/// - Turtles actively laying eggs (`TurtleLayEggGoal` 200-tick dig animation and stay timer).
/// - Copper golems actively transporting items between chests.
/// - Mobs actively fleeing via `AvoidEntity` (e.g. creepers from cats) or lured to a turtle egg
///   (`AttackTurtleEgg`).
fn farm_active_task(m: &Mob) -> bool {
    let species = m.species();
    (species == Species::Frog && super::frog::dab_active(m))
        || (species == Species::Piglin && super::piglin::dab_bartering(m))
        || (species == Species::Bee
            && (super::bee::pollinating(m)
                || super::bee::has_nectar(m)
                || super::bee::get(m).is_some_and(|b| b.angry_at.is_some())))
        || (species == Species::Sheep
            && (m.extra.anim_ticks > 0 || m.ai.goals.is_running("EatBlock")))
        || (species == Species::Turtle
            && super::turtle::has_egg(m)
            && (super::turtle::is_laying_egg(m) || m.ai.goals.is_running("TurtleLayEggGoal")))
        || (species == Species::CopperGolem && super::animal_brain::copper_golem_transporting(m))
        || m.ai.goals.is_running("AvoidEntity")
        || m.ai.goals.is_running("AttackTurtleEgg")
}

/// Elapsed game ticks represented by the current AI turn (1 when DAB is off or on consecutive AI
/// ticks, or `1 + skipped` when DAB skipped ticks since the previous AI turn).
pub(super) fn ai_step_ticks(m: &Mob) -> i32 {
    m.ai.dab_step.max(1) as i32
}

/// `Mob.serverAiStep` for a mob in `LivingEntity.aiStep`: all of it on an AI tick, and on the others only
/// what keeps the mob moving along its decisions of the last one.
pub(super) fn step(
    m: &mut Mob,
    w: &MobWorld,
    level_random: &mut crate::health::DamageLevel<'_>,
    events: &mut Vec<MobEvent>,
) {
    step_with(settings(), m, w, level_random, events);
}

fn step_with(
    dab: Option<Dab>,
    m: &mut Mob,
    w: &MobWorld,
    level_random: &mut crate::health::DamageLevel<'_>,
    events: &mut Vec<MobEvent>,
) {
    if dab.is_none_or(|d| runs_ai_with(&d, m, w.nearest_player)) {
        let step = if dab.is_some() {
            count_turn(m);
            std::mem::take(&mut m.ai.dab_skipped).saturating_add(1)
        } else {
            m.ai.dab_skipped = 0;
            1
        };
        m.ai.dab_step = step;
        super::ai::server_ai_step(m, w, level_random, events);
        m.ai.dab_step = 1;
        return;
    }
    // Neither the goals and targets, nor the brains, nor `customServerAiStep`, so no draw of theirs.
    m.ai.dab_skipped = m.ai.dab_skipped.saturating_add(1);
    m.ai.no_action_time += 1;
    if m.species() == Species::HappyGhast {
        super::happy_ghast::ensure_setup(m, Some(w));
    }
    // Armadillo scute countdown runs every tick like chicken eggs so scute farms keep vanilla pace.
    if m.species() == Species::Armadillo {
        super::ai::armadillo_server_ai_step(m, w.mob_drops, events);
    }
    // CubeMobMoveControl resets `Operation::MoveTo` to `Wait` each tick; preserve the active hop
    // request across DAB-skipped ticks at the running goal's vanilla cadence (`CubeFloat` has
    // `every_tick() == true`; `CubeKeepJumping` uses the default `every_tick() == false` so it
    // only renews on alternating selector ticks, keeping mid-air movement and grounded jump-delay
    // countdown at the DAB-off rate).
    if matches!(
        m.species(),
        Species::Slime | Species::MagmaCube | Species::SulfurCube
    ) && !m.extra.passenger
    {
        let floating = m.ai.goals.is_running("CubeFloat");
        let keep_jumping = !floating && m.ai.goals.is_running("CubeKeepJumping");
        let renew = floating
            || (keep_jumping && {
                let tick = if m.ai.dab_turns == 0 {
                    u64::from(m.age)
                } else {
                    u64::from(m.ai.dab_turns) + u64::from(m.ai.dab_skipped)
                };
                (tick + u64::from(m.id)).is_multiple_of(2)
            });
        if renew {
            m.ai.mov.speed_modifier = if floating { 1.2 } else { 1.0 };
            m.ai.mov.operation = super::control::Operation::MoveTo;
        }
    }
    // Then the rest of `serverAiStep`: the navigation follows its path, the controls carry it out.
    navigation_and_controls(m, w, events);
}

/// What `Mob.serverAiStep` does after the decisions: the navigation follows its path and the
/// move, look and jump controls carry it out. A far mob under DAB runs only this, and so does a
/// `NoAI` mob whose navigation ticks (`BehaviourFlags::navigation_ticks`).
pub(super) fn navigation_and_controls(m: &mut Mob, w: &MobWorld, events: &mut Vec<MobEvent>) {
    let frozen = super::creaking::is_creaking(m) && !super::creaking::can_move(m);
    if !frozen && !super::bee::pollinating(m) {
        m.nav_tick(w);
    }
    if frozen {
        m.ai.jumping = false;
        return;
    }
    if !super::axolotl::is_playing_dead(m) {
        m.move_control_tick(w, events);
        if !(m.species() == Species::Bee && super::bee::angry(m, w)) {
            m.look_control_tick();
        }
    }
    m.jump_control_tick();
}

/// The tick `Mob.serverAiStep` alternates its full and partial selector updates by (`tickCount`,
/// plus the id). With the setting on it counts the mob's AI turns instead (`count_turn`): a far
/// mob's turns fall on ages that are all even at an even interval, which would leave an odd-id mob
/// on the partial update forever.
pub(super) fn selector_tick(m: &Mob) -> i64 {
    if m.ai.dab_turns == 0 {
        i64::from(m.age)
    } else {
        i64::from(m.ai.dab_turns)
    }
}

fn count_turn(m: &mut Mob) {
    m.ai.dab_turns = m.ai.dab_turns.checked_add(1).unwrap_or(1);
}

fn runs_ai_with(dab: &Dab, m: &Mob, nearest: Option<Vec3>) -> bool {
    let distance_squared = nearest.map_or(f64::INFINITY, |p| p.distance_squared(m.position));
    let interval = match m.behaviour.activation_range {
        Some(start) => dab.interval_within(distance_squared, start),
        None => dab.interval(distance_squared),
    };
    // The exemptions are looked up only for a mob that would skip.
    interval == 1 || i64::from(m.age) % interval == 0 || exempt(m)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mobs::Who;
    use std::sync::Arc;

    const DEFAULTS: Dab = Dab {
        start_squared: 144,
        max_tick_freq: 20,
        dist_mod: 8,
    };

    #[test]
    fn interval_follows_pufferfishs_formula() {
        let d = |blocks: f64| DEFAULTS.interval(blocks * blocks);
        assert_eq!(d(5.0), 1);
        assert_eq!(d(12.0), 1); // at the start distance
        assert_eq!(d(13.0), 1); // 169 >> 8 = 0, raised to 1
        assert_eq!(d(60.0), 14); // 3600 >> 8
        assert_eq!(d(200.0), 20); // 40000 >> 8 = 156, capped
        assert_eq!(DEFAULTS.interval(f64::INFINITY), 20);
        assert_eq!(Dab::new(12.0, 0, 99).interval(1e9), 1);
    }

    /// A data-free evoker (`sensor_scan_tests::kind`) `distance` blocks from the nearest player.
    fn evoker() -> Mob {
        let mut kind = crate::mobs::sensor_scan_tests::kind();
        let def = Arc::make_mut(&mut kind);
        def.id = "minecraft:evoker".into();
        def.species = Species::Evoker;
        Mob::new(1, kind, Vec3::new(0.5, 64.0, 0.5), 0.0)
    }
    fn deciding(m: &mut Mob, distance: f64) -> i32 {
        let nearest = Some(Vec3::new(0.5 + distance, 64.0, 0.5));
        (0..280)
            .filter(|&tick| {
                m.age = tick;
                runs_ai_with(&DEFAULTS, m, nearest)
            })
            .count() as i32
    }

    #[test]
    fn a_far_mob_runs_its_ai_one_tick_in_n_and_a_near_one_every_tick() {
        let mut m = evoker();
        // 60 blocks: interval 14, so ticks 0, 14, ..., 266 of 280.
        assert_eq!(deciding(&mut m, 60.0), 20);
        assert_eq!(deciding(&mut m, 5.0), 280);
    }

    /// Every AI turn over 280 ticks, as `step` would number them: whether its selectors update in full.
    fn full_selector_turns(m: &mut Mob, distance: f64) -> Vec<bool> {
        let nearest = Some(Vec3::new(0.5 + distance, 64.0, 0.5));
        let mut turns = Vec::new();
        for age in 0..280 {
            m.age = age;
            if runs_ai_with(&DEFAULTS, m, nearest) {
                count_turn(m);
                turns.push((selector_tick(m) + i64::from(m.id)) % 2 == 0 || m.age <= 1);
            }
        }
        turns
    }

    #[test]
    fn an_odd_id_far_mob_still_gets_full_selector_updates() {
        let mut m = evoker(); // id 1
        // 60 blocks: interval 14, every AI turn on an even age.
        let turns = full_selector_turns(&mut m, 60.0);
        assert_eq!(turns.len(), 20);
        assert_eq!(turns.iter().filter(|full| **full).count(), 10);
    }

    #[test]
    fn a_start_distance_of_a_mods_own_replaces_the_settings_for_one_mob() {
        let d = |blocks: f64, start: f64| DEFAULTS.interval_within(blocks * blocks, start);
        assert_eq!(d(60.0, 100.0), 1, "inside its own range");
        assert_eq!(d(60.0, 60.0), 1, "at it");
        assert_eq!(d(60.0, 59.0), 14, "past it");
        assert_eq!(d(60.0, 0.0), 14);
        assert_eq!(d(60.0, -5.0), 14, "a negative range counts as 0");
        assert_eq!(d(60.0, f64::NAN), 14, "so does one that is no number");
        assert_eq!(d(5.0, 0.0), 1, "the formula still raises 1");
    }

    #[test]
    fn a_mob_with_an_activation_range_runs_its_ai_by_that_range() {
        let mut m = evoker();
        assert_eq!(deciding(&mut m, 60.0), 20, "the setting's 12 blocks");
        m.behaviour.activation_range = Some(100.0);
        assert_eq!(deciding(&mut m, 60.0), 280, "inside its own range");
        m.behaviour.activation_range = Some(10.0);
        assert_eq!(deciding(&mut m, 60.0), 20);
        m.behaviour.activation_range = None;
        assert_eq!(deciding(&mut m, 60.0), 20, "the setting's again");
    }

    #[test]
    fn a_far_mob_swimming_keeps_its_ai_every_tick() {
        let mut m = evoker();
        m.fluids.in_lava = true;
        assert_eq!(deciding(&mut m, 60.0), 280);
    }

    #[test]
    fn a_mob_hurt_by_a_departed_attacker_keeps_its_recent_hurt_exemption() {
        let mut m = evoker();
        // The attacker changed dimension: the id memory is gone, only its
        // preserved UUID reference and the hurt timestamp remain.
        m.ai.last_hurt_by = None;
        m.ai.last_hurt_by_ref = Some([1, 2, 3, 4]);
        m.ai.last_hurt_by_time = 0;
        m.age = HURT_TICKS as u32;
        assert!(exempt(&m), "still inside the recent-hurt window");
        m.age = HURT_TICKS as u32 + 1;
        assert!(!exempt(&m), "the exemption ends with the window");
    }

    #[test]
    fn a_mob_with_a_target_keeps_its_ai_every_tick() {
        let mut m = evoker();
        m.ai.target = Some(Who::Player);
        assert_eq!(deciding(&mut m, 60.0), 280);
    }

    #[test]
    fn breeding_and_job_claiming_villagers_are_exempt_from_dab() {
        let mut v = crate::mobs::villager_brain::test_world::villager(1, Vec3::new(0.5, 64.0, 0.5));
        assert!(!exempt(&v));
        assert_eq!(deciding(&mut v, 60.0), 20);

        crate::mobs::villager_brain::mem(&mut v)
            .breed_target
            .set(Who::Mob(2));
        assert!(exempt(&v), "breed_target exempts villager from DAB");
        assert_eq!(deciding(&mut v, 60.0), 280);
        crate::mobs::villager_brain::mem(&mut v)
            .breed_target
            .clear();

        crate::mobs::villager_brain::mem(&mut v)
            .potential_job_site
            .set([1, 64, 0]);
        assert!(exempt(&v), "potential_job_site exempts villager from DAB");
        assert_eq!(deciding(&mut v, 60.0), 280);
        crate::mobs::villager_brain::mem(&mut v)
            .potential_job_site
            .clear();

        crate::mobs::villager_brain::mem(&mut v)
            .nearest_hostile
            .set(Who::Mob(99));
        assert!(exempt(&v), "nearest_hostile exempts villager from DAB");
        assert_eq!(deciding(&mut v, 60.0), 280);

        // Frozen panic state on a lobotomized villager must not bypass DAB throttling.
        crate::mobs::villager::ext_mut(&mut v).lobotomized = Some(true);
        assert!(
            !exempt(&v),
            "lobotomized villager with stale panic state must stay DAB-throttled"
        );
        assert_eq!(deciding(&mut v, 60.0), 20);
    }

    #[test]
    fn far_panicking_villager_triggers_golem_check_with_dab_enabled() {
        // 32 blocks away with defaults -> interval 4, which divides 100. With
        // `(game_time - v.age) % 4 != 0`, a non-exempt villager would never run
        // its brain on `game_time % 100 == 0` and would never emit `GolemCheck`.
        let nearest = Some(Vec3::new(32.5, 64.0, 0.5));
        assert_eq!(DEFAULTS.interval(32.0 * 32.0), 4);

        let mut fx = crate::mobs::villager_brain::test_world::Fixture::new();
        let mut lent = crate::health::LentLevel::take(&mut fx.world);

        let mut v = crate::mobs::villager_brain::test_world::villager(1, Vec3::new(0.5, 64.0, 0.5));
        let mut zombie_kind = (*crate::mobs::sensor_scan_tests::kind()).clone();
        zombie_kind.id = "minecraft:zombie".into();
        zombie_kind.species = Species::Zombie;
        zombie_kind.width = 0.6;
        zombie_kind.height = 1.95;
        zombie_kind.eye_height = 1.74;
        let zombie = Mob::new(2, Arc::new(zombie_kind), Vec3::new(3.5, 64.0, 0.5), 0.0);

        let mut golem_check_ticks = Vec::new();
        for tick in 1_i64..=400 {
            // Offset `v.age` by 1 so `v.age % 4 == 0` never coincides with `tick % 100 == 0`.
            v.age = (tick + 1) as u32;
            let others = [v.seen(None, fx.items()), zombie.seen(None, fx.items())];
            let mut w = fx.mob_world(&others, tick, 6_000 + tick);
            w.nearest_player = nearest;
            let mut events = Vec::new();
            let mut lr = fx.damage_level(&mut lent);
            step_with(Some(DEFAULTS), &mut v, &w, &mut lr, &mut events);
            if events
                .iter()
                .any(|e| matches!(e, MobEvent::GolemCheck { mob: 1, needed: 3 }))
            {
                golem_check_ticks.push(tick);
            }
        }
        assert!(
            exempt(&v),
            "panicking villager near a zombie must stay exempt from DAB"
        );
        assert_eq!(
            golem_check_ticks,
            vec![100, 200, 300, 400],
            "panicking villager 32 blocks from player must emit GolemCheck on every game_time % 100 == 0 \
             despite (game_time - age) % 4 != 0"
        );

        // Once the zombie is gone, the villager calms down and returns to DAB throttling.
        for tick in 401_i64..=500 {
            v.age = (tick + 1) as u32;
            let others = [v.seen(None, fx.items())];
            let mut w = fx.mob_world(&others, tick, 6_000 + tick);
            w.nearest_player = nearest;
            let mut events = Vec::new();
            let mut lr = fx.damage_level(&mut lent);
            step_with(Some(DEFAULTS), &mut v, &w, &mut lr, &mut events);
        }
        assert!(
            !exempt(&v),
            "villager must return to DAB throttling after the hostile leaves"
        );
    }

    #[test]
    fn far_villagers_produce_a_baby_with_dab_enabled() {
        use horizon_core::random::RandomSource;

        // Live-SMP DAB profile: beyond ~12.6 blocks interval saturates at 20 ticks.
        let dab = Dab::new(12.0, 20, 3);
        let nearest = Some(Vec3::new(25.5, 64.0, 0.5));
        assert_eq!(dab.interval(25.0 * 25.0), 20);

        // Across 5 distinct seeds, 20-tick throttling without exemption misses ~94% of births
        // because VillagerMakeLove only births on `now == birth`. With exemption, all 5 succeed.
        for seed in 1_i64..=5 {
            let mut fx = crate::mobs::villager_brain::test_world::Fixture::new();
            // Three beds: two for the parents (`AcquirePoi(Home)`) and one vacant for the child.
            for z in 0..=2 {
                fx.set(2, 64, z, "minecraft:red_bed");
            }
            let mut lent = crate::health::LentLevel::take(&mut fx.world);

            let mut a =
                crate::mobs::villager_brain::test_world::villager(1, Vec3::new(0.5, 64.0, 0.5));
            let mut b =
                crate::mobs::villager_brain::test_world::villager(2, Vec3::new(1.5, 64.0, 0.5));
            a.random.set_seed(seed * 101);
            b.random.set_seed(seed * 211);
            crate::mobs::villager::ext_mut(&mut a).food_level = 12;
            crate::mobs::villager::ext_mut(&mut b).food_level = 12;

            let mut born = false;
            for tick in 1_i64..=1_890 {
                a.age = tick as u32;
                b.age = tick as u32;
                let seen_a = a.seen(None, fx.items());
                let seen_b = b.seen(None, fx.items());
                let others = [seen_a, seen_b];
                let mut w = fx.mob_world(&others, tick, 10 + tick);
                w.nearest_player = nearest;
                let mut events = Vec::new();
                let mut lr = fx.damage_level(&mut lent);
                step_with(Some(dab), &mut a, &w, &mut lr, &mut events);
                step_with(Some(dab), &mut b, &w, &mut lr, &mut events);
                if events.iter().any(|e| {
                    matches!(
                        e,
                        MobEvent::VillagerBirth {
                            child: Some(([2, 64, 0..=2], _)),
                            ..
                        }
                    )
                }) {
                    born = true;
                    break;
                }
            }
            assert!(
                born,
                "seed {seed}: breeding pair 25 blocks from player must produce a baby under DAB"
            );
        }
    }

    fn mob_of(id: u32, kind_id: &str, species: Species) -> Mob {
        let mut kind = crate::mobs::sensor_scan_tests::kind();
        let def = Arc::make_mut(&mut kind);
        def.id = kind_id.into();
        def.species = species;
        Mob::new(id, kind, Vec3::new(0.5, 64.0, 0.5), 0.0)
    }

    #[test]
    fn slime_and_magma_cube_keep_momentum_and_jump_cadence_under_dab() {
        let mut fx = crate::mobs::villager_brain::test_world::Fixture::new();
        let mut lent = crate::health::LentLevel::take(&mut fx.world);

        // Paired DAB-on vs DAB-off grounded jump-delay countdown across odd/even IDs and
        // even/odd DAB intervals: `CubeKeepJumping` has `every_tick() == false`, so grounded
        // cubes must decrement their jump delay at the exact same alternating cadence as DAB-off.
        for (distance, expected_interval) in [(32.0_f64, 4_i64), (36.0, 5), (200.0, 20)] {
            assert_eq!(DEFAULTS.interval(distance * distance), expected_interval);
            let nearest = Some(Vec3::new(0.5 + distance, 64.0, 0.5));
            for (name, species) in [
                ("minecraft:slime", Species::Slime),
                ("minecraft:magma_cube", Species::MagmaCube),
            ] {
                for id in [1_u32, 2] {
                    let mut off = mob_of(id, name, species);
                    let mut on = mob_of(id, name, species);
                    crate::mobs::cube::register(&mut off);
                    crate::mobs::cube::register(&mut on);
                    off.on_ground = true;
                    on.on_ground = true;
                    off.extra.counter = 200;
                    on.extra.counter = 200;
                    let mut events = Vec::new();
                    // Bootstrap ticks 0..=1 so `CubeKeepJumping` is running on both.
                    for tick in 0_u32..=1 {
                        off.age = tick;
                        on.age = tick;
                        let mut w = fx.mob_world(&[], i64::from(tick), i64::from(tick));
                        w.nearest_player = nearest;
                        let mut lr = fx.damage_level(&mut lent);
                        step_with(None, &mut off, &w, &mut lr, &mut events);
                        step_with(Some(DEFAULTS), &mut on, &w, &mut lr, &mut events);
                    }
                    assert!(off.ai.goals.is_running("CubeKeepJumping"));
                    assert!(on.ai.goals.is_running("CubeKeepJumping"));

                    // Measure steady-state countdown over 40 ticks (a common multiple of 2*4, 2*5, 2*20).
                    off.extra.counter = 100;
                    on.extra.counter = 100;
                    for tick in 2_u32..42 {
                        off.age = tick;
                        on.age = tick;
                        let mut w = fx.mob_world(&[], i64::from(tick), i64::from(tick));
                        w.nearest_player = nearest;
                        let mut lr = fx.damage_level(&mut lent);
                        step_with(None, &mut off, &w, &mut lr, &mut events);
                        step_with(Some(DEFAULTS), &mut on, &w, &mut lr, &mut events);
                    }
                    assert_eq!(off.extra.counter, 80, "{name} id={id}: DAB-off baseline");
                    assert_eq!(
                        on.extra.counter, off.extra.counter,
                        "{name} id={id} interval={expected_interval}: DAB-on grounded jump-delay countdown must match DAB-off"
                    );
                }
            }
        }

        // 32 blocks away with defaults (start=12, mod=8): 1024 >> 8 = interval 4.
        let nearest = Some(Vec3::new(32.5, 64.0, 0.5));
        for (id, name, species) in [
            (1, "minecraft:slime", Species::Slime),
            (2, "minecraft:magma_cube", Species::MagmaCube),
        ] {
            let mut off = mob_of(id, name, species);
            let mut on = mob_of(id, name, species);
            crate::mobs::cube::register(&mut off);
            crate::mobs::cube::register(&mut on);
            off.on_ground = false;
            on.on_ground = false;

            // Bootstrap ticks 0..=7 and then compare mid-air forward cadence over 8 ticks.
            let mut events = Vec::new();
            for tick in 0_u32..8 {
                off.age = tick;
                on.age = tick;
                let mut w = fx.mob_world(&[], i64::from(tick), i64::from(tick));
                w.nearest_player = nearest;
                let mut lr = fx.damage_level(&mut lent);
                step_with(None, &mut off, &w, &mut lr, &mut events);
                step_with(Some(DEFAULTS), &mut on, &w, &mut lr, &mut events);
            }
            assert!(on.ai.goals.is_running("CubeKeepJumping"));
            let (mut off_thrust, mut on_thrust) = (0_u32, 0_u32);
            for tick in 8_u32..16 {
                off.age = tick;
                on.age = tick;
                off.ai.zza = 0.0;
                on.ai.zza = 0.0;
                let mut w = fx.mob_world(&[], i64::from(tick), i64::from(tick));
                w.nearest_player = nearest;
                let mut lr = fx.damage_level(&mut lent);
                step_with(None, &mut off, &w, &mut lr, &mut events);
                step_with(Some(DEFAULTS), &mut on, &w, &mut lr, &mut events);
                off_thrust += u32::from(off.ai.zza > 0.0);
                on_thrust += u32::from(on.ai.zza > 0.0);
            }
            assert_eq!(off_thrust, 4, "{name}: DAB-off mid-air thrust cadence");
            assert_eq!(
                on_thrust, off_thrust,
                "{name}: DAB-on mid-air thrust cadence must match DAB-off"
            );

            // On the ground, jump delay counts down and fires across DAB-skipped ticks.
            on.on_ground = true;
            on.extra.counter = 1;
            on.ai.jumping = false;
            let mut jumped = false;
            for tick in 16_u32..24 {
                on.age = tick;
                let mut w = fx.mob_world(&[], i64::from(tick), i64::from(tick));
                w.nearest_player = nearest;
                let mut lr = fx.damage_level(&mut lent);
                step_with(Some(DEFAULTS), &mut on, &w, &mut lr, &mut events);
                jumped |= on.ai.jumping;
            }
            assert!(
                jumped,
                "{name}: jump delay must count down and jump across DAB-skipped ticks"
            );

            // `CubeFloat` has `every_tick() == true` and renews `MoveTo` every skipped tick.
            let mut floater = mob_of(id, name, species);
            crate::mobs::cube::register(&mut floater);
            floater.on_ground = false;
            floater.fluids.in_water = true;
            floater.fluids.water = 0.0;
            assert!(
                !exempt(&floater),
                "shallow water does not exempt via floats()"
            );
            {
                floater.age = 0;
                let mut w = fx.mob_world(&[], 0, 0);
                w.nearest_player = nearest;
                let mut lr = fx.damage_level(&mut lent);
                step_with(Some(DEFAULTS), &mut floater, &w, &mut lr, &mut events);
            }
            assert!(floater.ai.goals.is_running("CubeFloat"));
            for tick in 1_u32..=3 {
                floater.age = tick;
                floater.ai.zza = 0.0;
                let mut w = fx.mob_world(&[], i64::from(tick), i64::from(tick));
                w.nearest_player = nearest;
                let mut lr = fx.damage_level(&mut lent);
                step_with(Some(DEFAULTS), &mut floater, &w, &mut lr, &mut events);
                assert!(
                    floater.ai.zza > 0.0,
                    "{name}: CubeFloat must renew MoveTo on every DAB-skipped tick {tick}"
                );
            }

            // A passenger cube does not keep jumping on skipped ticks.
            on.extra.passenger = true;
            on.on_ground = false;
            on.ai.zza = 1.0;
            on.ai.mov.operation = crate::mobs::control::Operation::Wait;
            on.age = 25;
            {
                let mut w = fx.mob_world(&[], 25, 25);
                w.nearest_player = nearest;
                let mut lr = fx.damage_level(&mut lent);
                step_with(Some(DEFAULTS), &mut on, &w, &mut lr, &mut events);
            }
            assert_eq!(on.ai.zza, 0.0, "{name}: riding cube must stay still");
        }
    }

    #[test]
    fn frog_tongue_attack_exempt_and_cooldowns_advance_under_dab() {
        let nearest = Some(Vec3::new(32.5, 64.0, 0.5));
        let mut m = mob_of(1, "minecraft:frog", Species::Frog);
        assert!(!exempt(&m));
        assert_eq!(deciding(&mut m, 32.0), 70);

        // Active tongue target exempts the frog from DAB.
        crate::mobs::frog::set_dab_test_state(&mut m, Some(2), 10, Vec::new());
        assert!(exempt(&m));
        assert_eq!(deciding(&mut m, 32.0), 280);

        // Idle frog under DAB interval=4 advances scan and unreachable timers by elapsed ticks.
        crate::mobs::frog::set_dab_test_state(&mut m, None, 12, vec![(99, 12)]);
        assert!(!exempt(&m));
        let mut fx = crate::mobs::villager_brain::test_world::Fixture::new();
        let mut lent = crate::health::LentLevel::take(&mut fx.world);
        let mut events = Vec::new();
        for tick in 1_u32..=12 {
            m.age = tick;
            let mut w = fx.mob_world(&[], i64::from(tick), i64::from(tick));
            w.nearest_player = nearest;
            let mut lr = fx.damage_level(&mut lent);
            step_with(Some(DEFAULTS), &mut m, &w, &mut lr, &mut events);
        }
        // After 12 ticks (3 AI turns of delta=4), unreachable TTL 12 expired and scan reset to 20.
        let (scan, unreachable_len) = crate::mobs::frog::dab_test_timers(&m);
        assert_eq!(
            unreachable_len, 0,
            "unreachable TTL must expire in 12 ticks"
        );
        assert_eq!(scan, 20, "scan timer must fire and reset after 12 ticks");
    }

    #[test]
    fn piglin_bartering_exempt_and_completes_at_vanilla_speed_under_dab() {
        let nearest = Some(Vec3::new(32.5, 64.0, 0.5));
        let mut m = mob_of(1, "minecraft:piglin", Species::Piglin);
        assert!(!exempt(&m));
        assert_eq!(deciding(&mut m, 32.0), 70);

        // Holding a non-gold item (e.g. shield) without admiring does not exempt.
        crate::mobs::piglin::hold_in_offhand(
            &mut m,
            crate::items::ItemStack::new("minecraft:shield", 1),
        );
        assert!(!exempt(&m));

        // Admiring gold ingot exempts and finishes in exact vanilla 119 ticks.
        crate::mobs::piglin::hold_in_offhand(
            &mut m,
            crate::items::ItemStack::new("minecraft:gold_ingot", 1),
        );
        assert!(exempt(&m), "holding gold ingot in offhand exempts piglin");
        m.extra.using_item = crate::mobs::piglin::ADMIRE;
        assert!(exempt(&m));

        let mut fx = crate::mobs::villager_brain::test_world::Fixture::new();
        let mut lent = crate::health::LentLevel::take(&mut fx.world);
        let mut finish_tick = None;
        for tick in 1_u32..=130 {
            m.age = tick;
            let mut w = fx.mob_world(&[], i64::from(tick), i64::from(tick));
            w.nearest_player = nearest;
            let mut events = Vec::new();
            let mut lr = fx.damage_level(&mut lent);
            step_with(Some(DEFAULTS), &mut m, &w, &mut lr, &mut events);
            if events
                .iter()
                .any(|e| matches!(e, MobEvent::FinishAdmiring { mob: 1 }))
            {
                finish_tick = Some(tick);
                break;
            }
        }
        assert_eq!(
            finish_tick,
            Some(crate::mobs::piglin::ADMIRE as u32),
            "piglin bartering must finish at exact vanilla ADMIRE ticks under DAB"
        );
    }

    #[test]
    fn armadillo_scute_countdown_runs_on_dab_skipped_ticks() {
        let nearest = Some(Vec3::new(32.5, 64.0, 0.5));
        let mut m = mob_of(1, "minecraft:armadillo", Species::Armadillo);
        m.extra.egg_time = 6;

        let mut fx = crate::mobs::villager_brain::test_world::Fixture::new();
        let mut lent = crate::health::LentLevel::take(&mut fx.world);
        let mut shed_tick = None;
        for tick in 1_u32..=10 {
            m.age = tick;
            let mut w = fx.mob_world(&[], i64::from(tick), i64::from(tick));
            w.nearest_player = nearest;
            let mut events = Vec::new();
            let mut lr = fx.damage_level(&mut lent);
            step_with(Some(DEFAULTS), &mut m, &w, &mut lr, &mut events);
            if events
                .iter()
                .any(|e| matches!(e, MobEvent::ShedScute { mob: 1, .. }))
            {
                shed_tick = Some(tick);
                break;
            }
        }
        assert_eq!(
            shed_tick,
            Some(6),
            "armadillo scute timer must count down every tick even when DAB skips ticks"
        );
    }

    #[test]
    fn bee_pollinating_and_nectar_exempt_and_stung_does_not_phase_lock() {
        let mut m = mob_of(1, "minecraft:bee", Species::Bee);
        assert!(!exempt(&m));

        crate::mobs::bee::set_pollinating(&mut m, true);
        assert!(exempt(&m), "pollinating bee is exempt");
        crate::mobs::bee::set_pollinating(&mut m, false);
        assert!(!exempt(&m));

        crate::mobs::bee::set_has_nectar(&mut m, true);
        assert!(exempt(&m), "bee carrying nectar is exempt");
        crate::mobs::bee::set_has_nectar(&mut m, false);
        assert!(!exempt(&m));

        // With interval=5 (distance=36 -> 1296 >> 8 = 5) and initial time_since_sting=1,
        // `t % 5 == 0` would permanently phase-lock without delta crossing; verify the bee dies.
        let nearest = Some(Vec3::new(36.5, 64.0, 0.5));
        assert_eq!(DEFAULTS.interval(36.0 * 36.0), 5);
        crate::mobs::bee::set_has_stung(&mut m, true);
        m.extra.bee.as_mut().unwrap().time_since_sting = 1;
        let mut fx = crate::mobs::villager_brain::test_world::Fixture::new();
        let mut lent = crate::health::LentLevel::take(&mut fx.world);
        let mut events = Vec::new();
        for tick in 1_u32..=1205 {
            m.age = tick;
            let mut w = fx.mob_world(&[], i64::from(tick), i64::from(tick));
            w.nearest_player = nearest;
            let mut lr = fx.damage_level(&mut lent);
            step_with(Some(DEFAULTS), &mut m, &w, &mut lr, &mut events);
            if !m.alive() {
                break;
            }
        }
        assert!(
            !m.alive(),
            "stung bee must still die within ~1200 ticks even when DAB interval divides 5"
        );
    }

    #[test]
    fn sheep_grazing_is_exempt_from_dab() {
        let mut m = mob_of(1, "minecraft:sheep", Species::Sheep);
        assert!(!exempt(&m));

        m.extra.anim_ticks = 40;
        assert!(exempt(&m), "grazing sheep is exempt during 40-tick graze");
        m.extra.anim_ticks = 0;
        assert!(!exempt(&m));
    }

    #[test]
    fn sniffer_cooldown_and_copper_golem_transport_work_under_dab() {
        let nearest = Some(Vec3::new(32.5, 64.0, 0.5));
        let mut fx = crate::mobs::villager_brain::test_world::Fixture::new();
        let mut lent = crate::health::LentLevel::take(&mut fx.world);

        // Sniffer: sniff_cooldown TTL advances by elapsed DAB ticks (not 1 per AI turn).
        let mut sniffer = mob_of(1, "minecraft:sniffer", Species::Sniffer);
        crate::mobs::animal_brain::init(&mut sniffer, 1);
        crate::mobs::animal_brain::mem(&mut sniffer)
            .sniff_cooldown
            .set_ttl((), 16);
        let mut events = Vec::new();
        for tick in 1_u32..=20 {
            sniffer.age = tick;
            let mut w = fx.mob_world(&[], i64::from(tick), i64::from(tick));
            w.nearest_player = nearest;
            let mut lr = fx.damage_level(&mut lent);
            step_with(Some(DEFAULTS), &mut sniffer, &w, &mut lr, &mut events);
        }
        assert!(
            !crate::mobs::animal_brain::mem(&mut sniffer)
                .sniff_cooldown
                .present(),
            "sniffer sniff_cooldown must expire in ~16 game ticks under DAB interval=4"
        );

        // Copper golem: idle is throttled and transport cooldown counts down at vanilla speed;
        // holding an item exempts it from DAB.
        let mut golem = mob_of(2, "minecraft:copper_golem", Species::CopperGolem);
        crate::mobs::animal_brain::init(&mut golem, 2);
        assert!(!exempt(&golem));
        crate::mobs::animal_brain::mem(&mut golem)
            .transport_items_cooldown_ticks
            .set(16);
        let mut cooldown_cleared = false;
        for tick in 1_u32..=20 {
            golem.age = tick;
            let mut w = fx.mob_world(&[], i64::from(tick), i64::from(tick));
            w.nearest_player = nearest;
            let mut lr = fx.damage_level(&mut lent);
            step_with(Some(DEFAULTS), &mut golem, &w, &mut lr, &mut events);
            if !crate::mobs::animal_brain::mem(&mut golem)
                .transport_items_cooldown_ticks
                .present()
            {
                cooldown_cleared = true;
                break;
            }
        }
        assert!(
            cooldown_cleared,
            "copper golem transport cooldown must expire at vanilla speed under DAB"
        );

        crate::mobs::transport_items::set_held(
            &mut golem,
            Some(crate::items::ItemStack::new("minecraft:iron_ingot", 1)),
        );
        assert!(
            exempt(&golem),
            "copper golem carrying an item to sort is exempt from DAB"
        );
    }

    #[test]
    fn elder_guardian_mining_fatigue_never_phase_locks_under_dab() {
        let mut fx = crate::mobs::villager_brain::test_world::Fixture::new();
        let mut lent = crate::health::LentLevel::take(&mut fx.world);

        for (distance, expected_interval) in [(32.0_f64, 4_i64), (200.0_f64, 20_i64)] {
            assert_eq!(DEFAULTS.interval(distance * distance), expected_interval);
            let nearest = Some(Vec3::new(0.5 + distance, 64.0, 0.5));
            for id in 1_u32..=4 {
                let mut m = mob_of(id, "minecraft:elder_guardian", Species::ElderGuardian);
                let mut curses = 0;
                for tick in 1_u32..=2400 {
                    m.age = tick;
                    let mut w = fx.mob_world(&[], i64::from(tick), i64::from(tick));
                    w.nearest_player = nearest;
                    let mut events = Vec::new();
                    let mut lr = fx.damage_level(&mut lent);
                    step_with(Some(DEFAULTS), &mut m, &w, &mut lr, &mut events);
                    curses += events
                        .iter()
                        .filter(|e| matches!(e, MobEvent::ElderCurse { mob, .. } if *mob == id))
                        .count();
                }
                assert_eq!(
                    curses, 2,
                    "elder guardian id={id} at interval={expected_interval} must curse twice in 2400 ticks"
                );
            }
        }
    }

    #[test]
    fn avoid_entity_and_turtle_egg_lures_work_under_dab() {
        use crate::mobs::goals::{Avoid, AvoidEntity, Cx, Goal, MoveToBlock};

        let mut fx = crate::mobs::villager_brain::test_world::Fixture::new();
        for x in -15..=15 {
            for z in -15..=15 {
                fx.set(x, 63, z, "minecraft:stone");
            }
        }
        let mut lent = crate::health::LentLevel::take(&mut fx.world);

        // Creeper fleeing a nearby cat runs AvoidEntity and becomes DAB-exempt.
        let mut creeper = mob_of(1, "minecraft:creeper", Species::Creeper);
        creeper.on_ground = true;
        creeper.ai.goals.add(
            3,
            AvoidEntity::new(Avoid::Species(vec![Species::Cat]), 6.0, 1.0, 1.2),
        );
        assert!(!exempt(&creeper));
        let mut cat = mob_of(2, "minecraft:cat", Species::Cat);
        cat.position = Vec3::new(2.5, 64.0, 0.5);
        cat.on_ground = true;
        let seen_cat = cat.seen(None, fx.items());
        let others = [seen_cat];
        let mut events = Vec::new();
        for tick in 0_u32..=40 {
            creeper.age = tick;
            creeper.ai.seen_cache.clear();
            let mut w = fx.mob_world(&others, i64::from(tick), i64::from(tick));
            w.nearest_player = Some(Vec3::new(32.5, 64.0, 0.5));
            let mut lr = fx.damage_level(&mut lent);
            step_with(Some(DEFAULTS), &mut creeper, &w, &mut lr, &mut events);
            if creeper.ai.goals.is_running("AvoidEntity") {
                break;
            }
        }
        assert!(
            creeper.ai.goals.is_running("AvoidEntity"),
            "creeper must start AvoidEntity when a cat is within 6 blocks"
        );
        assert!(
            exempt(&creeper),
            "creeper actively fleeing a cat via AvoidEntity is exempt from DAB"
        );

        // Running AttackTurtleEgg exempts undead lured by a turtle egg.
        #[derive(Clone, Debug)]
        struct StubTurtleEgg;
        impl Goal for StubTurtleEgg {
            fn flags(&self) -> u8 {
                0
            }
            fn can_use(&mut self, _: &mut Mob, _: &mut Cx) -> bool {
                true
            }
            fn box_clone(&self) -> Box<dyn Goal> {
                Box::new(self.clone())
            }
            fn name(&self) -> &'static str {
                "AttackTurtleEgg"
            }
        }
        let mut zombie = mob_of(3, "minecraft:zombie", Species::Zombie);
        zombie.ai.goals.add(4, StubTurtleEgg);
        assert!(!exempt(&zombie));
        {
            let mut w = fx.mob_world(&[], 0, 0);
            w.nearest_player = Some(Vec3::new(32.5, 64.0, 0.5));
            let mut lr = fx.damage_level(&mut lent);
            zombie.age = 0;
            step_with(Some(DEFAULTS), &mut zombie, &w, &mut lr, &mut events);
        }
        assert!(
            exempt(&zombie),
            "zombie running AttackTurtleEgg must be exempt from DAB"
        );

        // MoveToBlock cooldown and repath tick_within advance cleanly by DAB step ticks.
        let mut mtb = MoveToBlock::new(1.0, 24, 3);
        mtb.next_start = 10;
        let mut lure_mob = mob_of(4, "minecraft:zombified_piglin", Species::ZombifiedPiglin);
        lure_mob.on_ground = true;
        lure_mob.ai.dab_step = 4;
        assert!(mtb.cooling_down(&lure_mob));
        assert_eq!(mtb.next_start, 6);
        assert!(mtb.cooling_down(&lure_mob));
        assert_eq!(mtb.next_start, 2);
        assert!(!mtb.cooling_down(&lure_mob));
        assert_eq!(mtb.next_start, 0);

        // Repath at try_ticks crossing 40 does not phase-lock when dab_step=4.
        mtb.block = [5, 63, 0];
        mtb.try_ticks = 38;
        lure_mob.ai.nav.path = None;
        let w = fx.mob_world(&[], 1, 1);
        mtb.tick_within(&mut lure_mob, &w, 1.14);
        assert_eq!(mtb.try_ticks, 42);
        assert!(
            lure_mob.ai.nav.path.is_some(),
            "MoveToBlock must repath when try_ticks crosses a multiple of 40 under DAB"
        );
    }

    #[test]
    fn turtle_egg_laying_completes_without_timeout_under_dab_interval_20() {
        use std::collections::{HashMap, HashSet};

        // 200 blocks away -> max DAB interval 20.
        let nearest = Some(Vec3::new(200.5, 64.0, 0.5));
        assert_eq!(DEFAULTS.interval(200.0 * 200.0), 20);

        let mut fx = crate::mobs::villager_brain::test_world::Fixture::new();
        let sand_tags = HashMap::from([(
            "minecraft:sand".to_string(),
            HashSet::from(["minecraft:stone".to_string()]),
        )]);
        let mut lent = crate::health::LentLevel::take(&mut fx.world);

        let mut turtle = mob_of(1, "minecraft:turtle", Species::Turtle);
        crate::mobs::turtle::register(&mut turtle);
        turtle.on_ground = true;
        turtle.extra.home = Some([0, 64, 0]);
        assert!(!exempt(&turtle), "idle turtle is not exempt from DAB");

        // Run ticks 0..=19 idle so tick 20 enters AI with 19 DAB-skipped ticks (`dab_step == 20`).
        let mut events = Vec::new();
        for tick in 0_u32..20 {
            turtle.age = tick;
            let mut w = fx.mob_world(&[], i64::from(tick), i64::from(tick));
            w.nearest_player = nearest;
            w.block_tags = &sand_tags;
            let mut lr = fx.damage_level(&mut lent);
            step_with(Some(DEFAULTS), &mut turtle, &w, &mut lr, &mut events);
        }
        assert_eq!(turtle.ai.dab_skipped, 19);

        // Give the turtle an egg at home over sand; `TurtleLayEggGoal` starts on the next full
        // selector turn (tick 40 for odd id=1, entering with `dab_step == 20`) and must finish
        // digging without timing out or being interrupted.
        turtle.extra.flag = true;
        let mut started_at = None;
        let mut laid_at = None;
        for tick in 20_u32..=280 {
            turtle.age = tick;
            let mut w = fx.mob_world(&[], i64::from(tick), i64::from(tick));
            w.nearest_player = nearest;
            w.block_tags = &sand_tags;
            let mut lr = fx.damage_level(&mut lent);
            events.clear();
            step_with(Some(DEFAULTS), &mut turtle, &w, &mut lr, &mut events);
            if events
                .iter()
                .any(|e| matches!(e, MobEvent::SourcedSound("entity.turtle.lay_egg", ..)))
            {
                laid_at = Some(tick);
                break;
            }
            if started_at.is_none() && turtle.ai.goals.is_running("TurtleLayEggGoal") {
                started_at = Some(tick);
            }
            if started_at.is_some() {
                assert!(
                    turtle.ai.goals.is_running("TurtleLayEggGoal"),
                    "tick {tick}: TurtleLayEggGoal must stay uninterrupted until digging finishes"
                );
                assert!(
                    exempt(&turtle),
                    "tick {tick}: turtle actively laying eggs must be exempt from DAB"
                );
            }
        }
        let started_at = started_at.expect("TurtleLayEggGoal must start under DAB");
        assert!(
            laid_at.is_some_and(|t| t <= started_at + 205),
            "turtle must finish laying eggs in ~200 ticks without timing out (started={started_at}, laid={laid_at:?})"
        );
        assert!(!crate::mobs::turtle::has_egg(&turtle));
        assert!(!crate::mobs::turtle::is_laying_egg(&turtle));
        assert!(
            !exempt(&turtle),
            "turtle returns to DAB throttling once egg laying finishes"
        );
    }
}

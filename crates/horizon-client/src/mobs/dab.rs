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
        if dab.is_some() {
            count_turn(m);
        }
        super::ai::server_ai_step(m, w, level_random, events);
        return;
    }
    // Neither the goals and targets, nor the brains, nor `customServerAiStep`, so no draw of theirs.
    m.ai.no_action_time += 1;
    if m.species() == Species::HappyGhast {
        super::happy_ghast::ensure_setup(m, Some(w));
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
}

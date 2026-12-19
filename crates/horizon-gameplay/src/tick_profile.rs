//! What each kind of mob costs the server tick, for `horizon-report` (dedicated/report.rs): while
//! a report records, one tick in [`SAMPLE_EVERY`] times every mob's own tick and adds it up by
//! level and mob type.
//! Off, a mob costs one thread-local read; sampled, two clock reads and a map update.
//! A mob's riders tick inside its own tick, so they count for it. The server tick's
//! spans stay enabled while the report or slow-tick ring needs them ([`want_spans`]).
//! A server mod samples apart from the report (`mob_cost_sampling`), into sums of its own, so both
//! can run; a timed profiler session (`profiler_start`) has a third set.
use horizon_client::{fast_hash::FxHashMap, mobs::MobType};
use std::{
    cell::{Cell, RefCell},
    sync::{
        Arc,
        atomic::{AtomicU8, Ordering},
    },
    time::Instant,
};

/// One server tick in this many is sampled while a report records.
pub const SAMPLE_EVERY: usize = 4;

/// The report sampling bit.
const REPORT: u8 = 1;

/// The mod sampling bit (`mob_cost_sampling`), apart from the report's.
const MOD: u8 = 2;

/// The profiler session's sampling bit (`profiler_start`), apart from the other two.
const SESSION: u8 = 4;

/// The sums kept: the report's, the mod's, the session's.
const SETS: usize = 3;

/// The time and the ticks of one mob type in one level.
#[derive(Default)]
struct Cost {
    nanos: u64,
    mob_ticks: u64,
}

/// Sums by level, then by the type's registry id: one entry per type, found without allocating.
type Totals = FxHashMap<&'static str, FxHashMap<String, Cost>>;

thread_local! {
    /// The report and mod bits, set while each samples.
    static SAMPLING: Cell<u8> = const { Cell::new(0) };
    /// The report's sums, then the mod's.
    static COSTS: RefCell<[Totals; SETS]> = RefCell::default();
}

/// Who wants the tick's spans recorded besides nobody: `HORIZON_SPIKES` (the slow ring's steps),
/// a report's recording.
pub const SPANS_SPIKES: u8 = 1;
/// The dedicated server's own slow ring (no `HORIZON_SPIKES`): wall times only, no CPU clock reads.
pub const SPANS_RING: u8 = 16;
pub const SPANS_REPORT: u8 = 2;
/// A profiler session (`profiler_start`) wants them.
pub const SPANS_SESSION: u8 = 8;
#[cfg(test)]
const SPANS_MOD: u8 = 4;
static SPAN_USERS: AtomicU8 = AtomicU8::new(0);

/// `user` wants the spans recorded, or no longer does: they stay on while anyone does.
pub fn want_spans(user: u8, on: bool) {
    let users = if on {
        SPAN_USERS.fetch_or(user, Ordering::Relaxed) | user
    } else {
        SPAN_USERS.fetch_and(!user, Ordering::Relaxed) & !user
    };
    horizon_client::spans::enable_with(users != 0, users & !SPANS_RING != 0);
}

/// Whether `user` has spans on (for horizon-client's tests, which now sit in another crate).
#[doc(hidden)]
pub fn wanted(user: u8) -> bool {
    SPAN_USERS.load(Ordering::Relaxed) & user != 0
}

/// Sample (or stop sampling) the mob ticks this thread runs next, for the report.
pub fn set_sampling(on: bool) {
    set(REPORT, on);
}

/// Sample (or stop sampling) the mob ticks this thread runs next, for a mod, apart from the
/// report; off drops what it sampled.
pub fn set_mod_sampling(on: bool) {
    set(MOD, on);
    if !on {
        COSTS.with(|c| c.borrow_mut()[1] = Totals::default());
    }
}

/// Sample (or stop sampling) every mob tick this thread runs next, for a profiler session; off
/// drops what it sampled.
pub fn set_session_sampling(on: bool) {
    set(SESSION, on);
    if !on {
        COSTS.with(|c| c.borrow_mut()[2] = Totals::default());
    }
}

fn set(who: u8, on: bool) {
    SAMPLING.with(|s| s.set(if on { s.get() | who } else { s.get() & !who }));
}

/// Who samples on this thread: what a helper thread running part of its mob loop samples for.
#[cfg(any(test, feature = "upstream-parallel-mobs"))]
pub fn sampling() -> u8 {
    SAMPLING.with(Cell::get)
}

/// A helper thread's sums, for the thread whose mob loop it ran part of ([`merge`]).
#[cfg(any(test, feature = "upstream-parallel-mobs"))]
pub struct Sums([Totals; SETS]);

/// This helper thread samples for `who` ([`sampling`] of the thread it helps), from empty sums.
#[cfg(any(test, feature = "upstream-parallel-mobs"))]
pub fn begin_helper(who: u8) {
    SAMPLING.with(|s| s.set(who));
    COSTS.with(|c| *c.borrow_mut() = Default::default());
}

/// What this helper thread sampled since [`begin_helper`]; it samples nothing more.
#[cfg(any(test, feature = "upstream-parallel-mobs"))]
pub fn end_helper() -> Sums {
    SAMPLING.with(|s| s.set(0));
    Sums(COSTS.with(|c| std::mem::take(&mut *c.borrow_mut())))
}

/// Add a helper thread's sums to this thread's.
#[cfg(any(test, feature = "upstream-parallel-mobs"))]
pub fn merge(sums: Sums) {
    COSTS.with(|c| {
        let mut costs = c.borrow_mut();
        for (into, from) in costs.iter_mut().zip(sums.0) {
            for (dim, kinds) in from {
                let into = into.entry(dim).or_default();
                for (kind, cost) in kinds {
                    let sum = into.entry(kind).or_default();
                    sum.nanos += cost.nanos;
                    sum.mob_ticks += cost.mob_ticks;
                }
            }
        }
    });
}

/// When this tick is sampled, the start of a mob's tick.
#[inline]
pub fn start() -> Option<Instant> {
    (SAMPLING.with(Cell::get) != 0).then(Instant::now)
}

/// A sampled mob of type `kind` in level `dim` ticked since `started`.
#[inline]
pub fn add(dim: &'static str, kind: &MobType, started: Instant) {
    add_kind(dim, &kind.id, started);
}

/// A mob of type `kind` at `pos` starts its tick: the CPU sampler's work, and `horizon-report`'s cost by mob type when sampled.
pub fn start_mob(
    kind: &Arc<MobType>,
    pos: horizon_core::geometry::Vec3,
) -> Option<(Instant, Arc<MobType>)> {
    horizon_threads::work::set_chunk(
        horizon_core::jmath::floor_i32(pos.x) >> 4,
        horizon_core::jmath::floor_i32(pos.z) >> 4,
    );
    horizon_threads::work::set_entity(horizon_threads::work::entity_id(&kind.id));
    start().map(|t| (t, Arc::clone(kind)))
}

/// The mob [`start_mob`] started ended its tick in level `dim`.
pub fn end_mob(dim: &'static str, sampled: Option<(Instant, Arc<MobType>)>) {
    horizon_threads::work::clear_work();
    if let Some((started, kind)) = sampled {
        add(dim, &kind, started);
    }
}

/// [`add`] for the type with registry id `id`.
fn add_kind(dim: &'static str, id: &str, started: Instant) {
    let nanos = started.elapsed().as_nanos() as u64;
    let who = SAMPLING.with(Cell::get);
    COSTS.with(|c| {
        let mut costs = c.borrow_mut();
        for (sums, bit) in costs.iter_mut().zip([REPORT, MOD, SESSION]) {
            if who & bit == 0 {
                continue;
            }
            let kinds = sums.entry(dim).or_default();
            // The id is copied once, for a type's first sample in a level.
            if !kinds.contains_key(id) {
                kinds.insert(id.to_owned(), Cost::default());
            }
            let cost = kinds.get_mut(id).expect("just inserted");
            cost.nanos += nanos;
            cost.mob_ticks += 1;
        }
    });
}

/// One level's mob type: its sampled time and mob ticks.
#[derive(Clone, Debug, PartialEq)]
pub struct MobCost {
    pub dimension: &'static str,
    pub kind: String,
    pub nanos: u64,
    pub mob_ticks: u64,
}

/// The report's costs sampled since the last call, costliest first; clears them.
pub fn take() -> Vec<MobCost> {
    take_of(0)
}

/// [`take`] of the mod's own samples.
pub fn take_mod() -> Vec<MobCost> {
    take_of(1)
}

/// [`take`] of the profiler session's samples.
pub fn take_session() -> Vec<MobCost> {
    take_of(2)
}

fn take_of(sums: usize) -> Vec<MobCost> {
    let costs = COSTS.with(|c| std::mem::take(&mut c.borrow_mut()[sums]));
    let mut out: Vec<MobCost> = costs
        .into_iter()
        .flat_map(|(dimension, kinds)| {
            kinds.into_iter().map(move |(kind, c)| MobCost {
                dimension,
                kind,
                nanos: c.nanos,
                mob_ticks: c.mob_ticks,
            })
        })
        .collect();
    out.sort_by(|a, b| b.nanos.cmp(&a.nanos).then_with(|| a.kind.cmp(&b.kind)));
    out
}

/// What sampling one mob costs on this machine, in nanoseconds: the report's own overhead.
pub fn sample_cost_nanos() -> f64 {
    const N: u32 = 20_000;
    let was = SAMPLING.with(Cell::get);
    let kept = COSTS.with(|c| std::mem::take(&mut c.borrow_mut()[0]));
    SAMPLING.with(|s| s.set(REPORT));
    let timer = Instant::now();
    for _ in 0..N {
        if let Some(started) = start() {
            add_kind("calibration", "calibration", started);
        }
    }
    let per = timer.elapsed().as_nanos() as f64 / f64::from(N);
    SAMPLING.with(|s| s.set(was));
    COSTS.with(|c| c.borrow_mut()[0] = kept);
    per
}

#[cfg(test)]
mod tests {
    use super::*;

    fn add(dim: &'static str, id: &str, started: Instant) {
        add_kind(dim, id, started);
    }

    /// Mobs add up by level and type, only on sampled ticks; taking them clears them.
    #[test]
    fn costs_add_up_by_level_and_type_while_sampling() {
        let (zombie, cow) = ("minecraft:zombie", "minecraft:cow");
        set_sampling(false);
        assert!(start().is_none(), "nothing is timed while off");
        set_sampling(true);
        for _ in 0..3 {
            let t = start().expect("sampled");
            std::thread::sleep(std::time::Duration::from_millis(1));
            add("minecraft:overworld", zombie, t);
        }
        add("minecraft:overworld", cow, Instant::now());
        add("minecraft:the_nether", zombie, Instant::now());
        set_sampling(false);
        let costs = take();
        assert_eq!(costs.len(), 3, "{costs:?}");
        assert_eq!(costs[0].kind, "minecraft:zombie");
        assert_eq!(costs[0].dimension, "minecraft:overworld");
        assert_eq!(costs[0].mob_ticks, 3);
        assert!(costs[0].nanos >= 3_000_000, "{}", costs[0].nanos);
        let nether = costs
            .iter()
            .find(|c| c.dimension == "minecraft:the_nether")
            .unwrap();
        assert_eq!(
            (nether.kind.as_str(), nether.mob_ticks),
            ("minecraft:zombie", 1)
        );
        assert!(take().is_empty());
    }

    /// A mod's sampling is kept apart from the report's: each takes only its own, and turning
    /// the mod's off drops what it had.
    #[test]
    fn a_mods_sampling_is_apart_from_the_reports() {
        let pig = "minecraft:pig";
        set_sampling(false);
        set_mod_sampling(true);
        add(
            "minecraft:overworld",
            pig,
            start().expect("sampled for the mod"),
        );
        assert!(take().is_empty(), "the report sampled nothing");
        set_sampling(true);
        add("minecraft:overworld", pig, Instant::now());
        set_sampling(false);
        assert_eq!(take().len(), 1);
        let costs = take_mod();
        assert_eq!(costs.len(), 1);
        assert_eq!(
            (costs[0].kind.as_str(), costs[0].mob_ticks),
            ("minecraft:pig", 2)
        );
        add("minecraft:overworld", pig, Instant::now());
        set_mod_sampling(false);
        assert!(take_mod().is_empty());
        assert!(start().is_none());
    }

    /// A helper thread running part of the mob loop samples for whoever samples on the thread
    /// it helps, and its sums join that thread's.
    #[test]
    fn a_helper_threads_samples_join_the_server_threads() {
        let zombie = "minecraft:zombie";
        set_sampling(true);
        add("minecraft:overworld", zombie, Instant::now());
        let who = sampling();
        let helped = std::thread::spawn(move || {
            begin_helper(who);
            for _ in 0..2 {
                add("minecraft:overworld", zombie, start().expect("sampled"));
            }
            let sums = end_helper();
            assert!(start().is_none(), "the helper stops sampling");
            sums
        })
        .join()
        .unwrap();
        merge(helped);
        set_sampling(false);
        let costs = take();
        assert_eq!(costs.len(), 1, "{costs:?}");
        assert_eq!(costs[0].mob_ticks, 3);
    }

    /// Many mobs of one type over several ticks, some ticked on helper threads and merged back,
    /// make one row for the type in each level, with every tick counted.
    #[test]
    fn one_row_per_type_however_many_mobs_and_threads() {
        let who = {
            set_sampling(true);
            sampling()
        };
        let chicken = "minecraft:chicken";
        let mut helpers = Vec::new();
        for _ in 0..4 {
            // A sampled server tick: mobs on this thread, mobs on two helpers.
            for _ in 0..5 {
                add("minecraft:overworld", chicken, start().unwrap());
            }
            add("minecraft:the_nether", chicken, Instant::now());
            add("minecraft:overworld", "minecraft:bee", Instant::now());
            for _ in 0..2 {
                helpers.push(
                    std::thread::spawn(move || {
                        begin_helper(who);
                        for _ in 0..3 {
                            add("minecraft:overworld", chicken, start().unwrap());
                        }
                        end_helper()
                    })
                    .join()
                    .unwrap(),
                );
            }
            for sums in helpers.drain(..) {
                merge(sums);
            }
        }
        set_sampling(false);
        let costs = take();
        let ticks = |dim: &str, kind: &str| {
            let rows: Vec<_> = costs
                .iter()
                .filter(|c| c.dimension == dim && c.kind == kind)
                .collect();
            assert_eq!(rows.len(), 1, "{costs:?}");
            rows[0].mob_ticks
        };
        assert_eq!(ticks("minecraft:overworld", chicken), 4 * (5 + 2 * 3));
        assert_eq!(ticks("minecraft:the_nether", chicken), 4);
        assert_eq!(ticks("minecraft:overworld", "minecraft:bee"), 4);
        assert_eq!(costs.len(), 3, "{costs:?}");
    }

    /// The profiler session samples apart from the report and the mod: each set keeps its own sums.
    #[test]
    fn the_session_samples_apart_from_the_other_two() {
        set_session_sampling(true);
        add("minecraft:overworld", "minecraft:cow", Instant::now());
        assert!(take().is_empty() && take_mod().is_empty());
        set_session_sampling(false);
        assert!(take_session().is_empty(), "off drops what was sampled");
        set_session_sampling(true);
        add("minecraft:overworld", "minecraft:cow", Instant::now());
        add("minecraft:the_nether", "minecraft:cow", Instant::now());
        let costs = take_session();
        set_session_sampling(false);
        assert_eq!(costs.len(), 2, "{costs:?}");
        assert!(
            costs
                .iter()
                .all(|c| c.kind == "minecraft:cow" && c.mob_ticks == 1)
        );
        assert!(take_session().is_empty(), "taking clears");
    }

    /// Spans stay on while anyone wants them.
    #[test]
    fn spans_stay_on_while_anyone_wants_them() {
        // Only the mod's bit: other tests may want them as the report meanwhile.
        want_spans(SPANS_MOD, true);
        assert!(horizon_client::spans::enabled());
        assert_ne!(SPAN_USERS.load(Ordering::Relaxed) & SPANS_MOD, 0);
        want_spans(SPANS_MOD, false);
        assert_eq!(SPAN_USERS.load(Ordering::Relaxed) & SPANS_MOD, 0);
    }

    /// Calibrating leaves what was sampled, and the switch, as they were.
    #[test]
    fn calibration_keeps_the_samples() {
        set_sampling(true);
        add("minecraft:overworld", "minecraft:pig", Instant::now());
        let per = sample_cost_nanos();
        assert!(per > 0.0 && per < 100_000.0, "{per}");
        assert!(start().is_some(), "still sampling");
        set_sampling(false);
        let costs = take();
        assert_eq!(costs.len(), 1);
        assert_eq!(costs[0].kind, "minecraft:pig");
    }

    /// `start_mob` records the mob's chunk (including negative coordinates) and entity type
    /// for CPU sampler context, and `end_mob` clears both back to zero.
    #[cfg(target_os = "linux")]
    #[test]
    fn start_mob_records_chunk_and_end_mob_clears_it() {
        use horizon_client::mobs::{Anim, Brain, Part, Species};
        use horizon_core::geometry::Vec3;

        let kind = Arc::new(MobType {
            shadow: None,
            id: "minecraft:zombie".into(),
            species: Species::Zombie,
            width: 0.6,
            height: 1.95,
            eye_height: 1.74,
            category: "monster".into(),
            max_health: 20.0,
            speed: 0.23,
            flying_speed: 0.4,
            attack_damage: 3.0,
            attack_knockback: 0.0,
            follow_range: 35.0,
            step_height: 0.6,
            armor: 2.0,
            armor_toughness: 0.0,
            knockback_resistance: 0.0,
            jump_strength: 0.42,
            spawn_reinforcements: 0.0,
            attributes: Arc::default(),
            item_stack_limits: Arc::default(),
            attribute_bounds: Default::default(),
            gravity: 0.08,
            safe_fall_distance: 3.0,
            fall_damage_multiplier: 1.0,
            water_efficiency: 0.0,
            water_slowdown: 0.8,
            air_speed: 0.02,
            baby_scale: 0.5,
            head_rot_speed: 10.0,
            max_head_x_rot: 40.0,
            max_head_y_rot: 75.0,
            ambient_interval: 80,
            flags: Default::default(),
            model: Arc::new(Part {
                name: "root".into(),
                pose: [0.0; 9],
                polygons: Vec::new(),
                children: Vec::new(),
            }),
            layers: Default::default(),
            texture: String::new(),
            brain: Brain::Passive,
            anim: Anim::Humanoid { zombie_arms: true },
            sounds: ["entity.zombie.ambient"; 3],
            sound_overrides: Default::default(),
            food: Arc::default(),
            tempt: Arc::default(),
            passenger_attachments: Vec::new(),
        });

        let sampled = start_mob(&kind, Vec3::new(-16.1, 64.0, -0.1));
        let ctx = horizon_threads::sampler::context();
        assert_eq!(ctx.chunk, (-2, -1));
        assert_eq!(
            horizon_threads::work::name(horizon_threads::work::Space::Entity, ctx.entity_type),
            Some("minecraft:zombie")
        );

        let sampled = start_mob(&kind, Vec3::new(32.0, 64.0, 15.9)).or(sampled);
        assert_eq!(horizon_threads::sampler::context().chunk, (2, 0));

        end_mob("minecraft:overworld", sampled);
        let cleared = horizon_threads::sampler::context();
        assert_eq!(cleared.chunk, (0, 0));
        assert_eq!(cleared.entity_type, 0);
    }
}

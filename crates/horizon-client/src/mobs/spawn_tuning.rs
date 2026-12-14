//! Server-configured `[entities]` mob-spawning and despawn tuning (`server.toml`, docs/server.md).
//!
//! Off by default: when `server.toml` leaves `[entities.spawn_limits]`, `despawn_range_hard` and
//! `despawn_range_soft` unset, every query returns vanilla 26.3's exact constants.

use horizon_server_files::mob_spawning::{
    SpawnLimitsConfig, VANILLA_DESPAWN_HARD, VANILLA_DESPAWN_SOFT,
    VANILLA_WATER_AMBIENT_DESPAWN_HARD,
};
use mod_api::SpawnLimits;
use std::sync::atomic::{AtomicU32, Ordering};

static LIMIT_MONSTER: AtomicU32 = AtomicU32::new(SpawnLimits::VANILLA.monster);
static LIMIT_CREATURE: AtomicU32 = AtomicU32::new(SpawnLimits::VANILLA.creature);
static LIMIT_AMBIENT: AtomicU32 = AtomicU32::new(SpawnLimits::VANILLA.ambient);
static LIMIT_AXOLOTLS: AtomicU32 = AtomicU32::new(SpawnLimits::VANILLA.axolotls);
static LIMIT_UNDERGROUND_WATER_CREATURE: AtomicU32 =
    AtomicU32::new(SpawnLimits::VANILLA.underground_water_creature);
static LIMIT_WATER_CREATURE: AtomicU32 = AtomicU32::new(SpawnLimits::VANILLA.water_creature);
static LIMIT_WATER_AMBIENT: AtomicU32 = AtomicU32::new(SpawnLimits::VANILLA.water_ambient);

/// 0 means unset (vanilla: 128, or 64 for `water_ambient`).
static DESPAWN_HARD: AtomicU32 = AtomicU32::new(0);
/// 0 means unset (vanilla: 32).
static DESPAWN_SOFT: AtomicU32 = AtomicU32::new(0);

/// Resolves `server.toml`'s optional `[entities.spawn_limits]` overrides onto
/// [`SpawnLimits::VANILLA`].
pub fn resolve_spawn_limits(cfg: &SpawnLimitsConfig) -> SpawnLimits {
    let v = SpawnLimits::VANILLA;
    SpawnLimits {
        monster: cfg.monster.unwrap_or(v.monster),
        creature: cfg.creature.unwrap_or(v.creature),
        ambient: cfg.ambient.unwrap_or(v.ambient),
        axolotls: cfg.axolotls.unwrap_or(v.axolotls),
        underground_water_creature: cfg
            .underground_water_creature
            .unwrap_or(v.underground_water_creature),
        water_creature: cfg.water_creature.unwrap_or(v.water_creature),
        water_ambient: cfg.water_ambient.unwrap_or(v.water_ambient),
    }
}

/// Installs the dedicated server's starting per-category natural spawn limits (`server.toml`
/// `[entities.spawn_limits]`).
pub fn configure_spawn_limits(limits: SpawnLimits) {
    LIMIT_MONSTER.store(limits.monster, Ordering::Relaxed);
    LIMIT_CREATURE.store(limits.creature, Ordering::Relaxed);
    LIMIT_AMBIENT.store(limits.ambient, Ordering::Relaxed);
    LIMIT_AXOLOTLS.store(limits.axolotls, Ordering::Relaxed);
    LIMIT_UNDERGROUND_WATER_CREATURE.store(limits.underground_water_creature, Ordering::Relaxed);
    LIMIT_WATER_CREATURE.store(limits.water_creature, Ordering::Relaxed);
    LIMIT_WATER_AMBIENT.store(limits.water_ambient, Ordering::Relaxed);
}

/// The starting per-category natural spawn limits for a level that no mod has overridden.
pub fn default_spawn_limits() -> SpawnLimits {
    SpawnLimits {
        monster: LIMIT_MONSTER.load(Ordering::Relaxed),
        creature: LIMIT_CREATURE.load(Ordering::Relaxed),
        ambient: LIMIT_AMBIENT.load(Ordering::Relaxed),
        axolotls: LIMIT_AXOLOTLS.load(Ordering::Relaxed),
        underground_water_creature: LIMIT_UNDERGROUND_WATER_CREATURE.load(Ordering::Relaxed),
        water_creature: LIMIT_WATER_CREATURE.load(Ordering::Relaxed),
        water_ambient: LIMIT_WATER_AMBIENT.load(Ordering::Relaxed),
    }
}

/// Installs the dedicated server's optional despawn distances (`server.toml` `[entities]`).
/// `None` (or `Some(0)`) leaves vanilla's distance in place.
pub fn configure_despawn_ranges(soft: Option<u32>, hard: Option<u32>) {
    DESPAWN_SOFT.store(soft.unwrap_or(0), Ordering::Relaxed);
    DESPAWN_HARD.store(hard.unwrap_or(0), Ordering::Relaxed);
}

fn configured_despawn_hard() -> Option<u32> {
    #[cfg(test)]
    if let Some((_, hard)) = TEST_DESPAWN.with(std::cell::Cell::get) {
        return hard.filter(|&v| v > 0);
    }
    let v = DESPAWN_HARD.load(Ordering::Relaxed);
    (v > 0).then_some(v)
}

fn configured_despawn_soft() -> Option<u32> {
    #[cfg(test)]
    if let Some((soft, _)) = TEST_DESPAWN.with(std::cell::Cell::get) {
        return soft.filter(|&v| v > 0);
    }
    let v = DESPAWN_SOFT.load(Ordering::Relaxed);
    (v > 0).then_some(v)
}

/// Effective hard despawn distance in blocks (`MobCategory.getDespawnDistance`): vanilla's 128
/// (64 for `water_ambient`), shrunk to `despawn_range_hard` when configured lower. Never expands
/// `water_ambient` past vanilla's 64.
pub fn despawn_hard_distance(water_ambient: bool) -> i32 {
    let vanilla = if water_ambient {
        VANILLA_WATER_AMBIENT_DESPAWN_HARD
    } else {
        VANILLA_DESPAWN_HARD
    };
    let effective = match configured_despawn_hard() {
        Some(hard) => vanilla.min(hard),
        None => vanilla,
    };
    effective as i32
}

/// Effective soft despawn distance in blocks (`MobCategory.getNoDespawnDistance`): vanilla's 32
/// or `despawn_range_soft` when configured, never exceeding [`despawn_hard_distance`].
pub fn despawn_soft_distance(water_ambient: bool) -> i32 {
    let hard = despawn_hard_distance(water_ambient);
    let configured = configured_despawn_soft().unwrap_or(VANILLA_DESPAWN_SOFT) as i32;
    configured.min(hard)
}

#[cfg(test)]
thread_local! {
    static TEST_DESPAWN: std::cell::Cell<Option<(Option<u32>, Option<u32>)>> =
        const { std::cell::Cell::new(None) };
}

/// Runs `f` on this thread with temporary despawn range overrides, restoring the previous state
/// even on panic.
#[cfg(test)]
pub(crate) fn with_despawn_ranges<T>(
    soft: Option<u32>,
    hard: Option<u32>,
    f: impl FnOnce() -> T,
) -> T {
    struct Guard(Option<(Option<u32>, Option<u32>)>);
    impl Drop for Guard {
        fn drop(&mut self) {
            TEST_DESPAWN.with(|c| c.set(self.0));
        }
    }
    let prev = TEST_DESPAWN.with(|c| c.replace(Some((soft, hard))));
    let _guard = Guard(prev);
    f()
}

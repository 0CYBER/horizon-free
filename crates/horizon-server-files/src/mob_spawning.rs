//! Shared `[entities]` mob-spawning and despawn tuning settings (`server.toml`), read by both
//! `horizon-server` and the dedicated game engine (`horizon-client --dedicated`).
//!
//! Every field is optional and defaults to `None`, leaving vanilla 26.3's spawn caps and despawn
//! distances untouched.

use serde::{Deserialize, Serialize};

/// The highest per-category natural spawn limit `server.toml` accepts.
pub const MAX_SPAWN_LIMIT: u32 = 10_000;

/// Vanilla's hard despawn distance (`MobCategory.getDespawnDistance`) for all categories except
/// `water_ambient`.
pub const VANILLA_DESPAWN_HARD: u32 = 128;

/// Vanilla's hard despawn distance for `water_ambient`.
pub const VANILLA_WATER_AMBIENT_DESPAWN_HARD: u32 = 64;

/// Vanilla's soft despawn distance (`MobCategory.getNoDespawnDistance`).
pub const VANILLA_DESPAWN_SOFT: u32 = 32;

/// `[entities.spawn_limits]`: opt-in per-category natural mob spawn caps
/// (`MobCategory.getMaxInstancesPerChunk`). Any omitted field (`None`) keeps vanilla's default;
/// `0` disables natural spawning of that category.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SpawnLimitsConfig {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub monster: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub creature: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ambient: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub axolotls: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub underground_water_creature: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub water_creature: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub water_ambient: Option<u32>,
}

impl SpawnLimitsConfig {
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }

    pub fn check(&self) -> Result<(), String> {
        for (name, value) in [
            ("monster", self.monster),
            ("creature", self.creature),
            ("ambient", self.ambient),
            ("axolotls", self.axolotls),
            (
                "underground_water_creature",
                self.underground_water_creature,
            ),
            ("water_creature", self.water_creature),
            ("water_ambient", self.water_ambient),
        ] {
            if let Some(limit) = value
                && limit > MAX_SPAWN_LIMIT
            {
                return Err(format!(
                    "entities.spawn_limits.{name} must be {MAX_SPAWN_LIMIT} or less"
                ));
            }
        }
        Ok(())
    }
}

/// Validates optional `despawn_range_soft` and `despawn_range_hard` under `[entities]`.
///
/// Both must be greater than zero when set, `hard` must not exceed vanilla's 128-block spawning
/// sphere, and the effective `soft` distance (defaulting to vanilla 32) must be strictly less than
/// the effective `hard` distance (defaulting to vanilla 128).
pub fn check_despawn_ranges(soft: Option<u32>, hard: Option<u32>) -> Result<(), String> {
    if let Some(s) = soft
        && s == 0
    {
        return Err("entities.despawn_range_soft must be above zero".into());
    }
    if let Some(h) = hard {
        if h == 0 {
            return Err("entities.despawn_range_hard must be above zero".into());
        }
        if h > VANILLA_DESPAWN_HARD {
            return Err(format!(
                "entities.despawn_range_hard must be {VANILLA_DESPAWN_HARD} or less"
            ));
        }
    }
    let effective_soft = soft.unwrap_or(VANILLA_DESPAWN_SOFT);
    let effective_hard = hard.unwrap_or(VANILLA_DESPAWN_HARD);
    if effective_soft >= effective_hard {
        let soft_note = if soft.is_none() {
            ", vanilla default"
        } else {
            ""
        };
        let hard_note = if hard.is_none() {
            ", vanilla default"
        } else {
            ""
        };
        return Err(format!(
            "entities.despawn_range_soft ({effective_soft}{soft_note}) must be less than entities.despawn_range_hard ({effective_hard}{hard_note})"
        ));
    }
    Ok(())
}

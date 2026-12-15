//! Refusals when a server mod previews a living entity's death loot.

use crate::StackWriteError;

/// Why `EntityRef::roll_death_loot` refused before making any draw.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub enum DeathLootRefusal {
    /// The call was made on a client; death loot rolls are server-only.
    Client,
    /// The target entity handle no longer identifies a loaded entity in this level.
    StaleEntity,
    /// The target entity is not a living entity (`LivingEntity`).
    NotLiving,
    /// The supplied `direct` entity handle no longer identifies a loaded entity.
    StaleDirect,
    /// The supplied `causing` entity handle no longer identifies a loaded entity.
    StaleCausing,
    /// The supplied credited `player` handle no longer identifies an online player.
    StalePlayer,
    /// `damage_type` is not a registered damage type id.
    UnknownDamageType,
    /// The explicit `table` id does not name a loaded loot table.
    UnknownTable,
    /// A generated stack could not cross the mod API boundary.
    Stack(StackWriteError),
}

impl From<StackWriteError> for DeathLootRefusal {
    fn from(error: StackWriteError) -> Self {
        Self::Stack(error)
    }
}

impl crate::NoBackend for DeathLootRefusal {
    fn no_backend() -> Self {
        Self::StaleEntity
    }
}

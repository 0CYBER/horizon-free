use std::cell::Cell;

use super::*;

thread_local! {
    static ENCHANT_POWER_BONUS_ACTIVE: Cell<bool> = const { Cell::new(false) };
}

struct EnchantPowerBonusGuard;

impl EnchantPowerBonusGuard {
    fn enter() -> Option<Self> {
        if ENCHANT_POWER_BONUS_ACTIVE.with(|active| active.get()) {
            return None;
        }
        ENCHANT_POWER_BONUS_ACTIVE.with(|active| active.set(true));
        Some(Self)
    }
}

impl Drop for EnchantPowerBonusGuard {
    fn drop(&mut self) {
        ENCHANT_POWER_BONUS_ACTIVE.with(|active| active.set(false));
    }
}

impl Game<'_> {
    pub(in crate::game) fn enchant_power_bonus_active() -> bool {
        ENCHANT_POWER_BONUS_ACTIVE.with(|active| active.get())
    }

    /// `IBlockExtension.getEnchantPowerBonus`: the power `state` at `pos` gives the enchanting
    /// table at `table_pos`. `power` is the block's own answer, which its parts may change.
    pub(in crate::game) fn native_enchant_power_bonus(
        &self,
        state: BlockStateId,
        pos: BlockPos,
        table_pos: BlockPos,
        power: &mut f32,
    ) {
        let Some(_guard) = EnchantPowerBonusGuard::enter() else {
            return;
        };
        self.fire_enchant_power_bonus(state, pos, table_pos, power);
    }

    /// Dispatch `enchant_power_bonus` against a lightweight read-only host (such as `BlockTables`
    /// when a level view answers `BlockStates::enchant_power_bonus` without `&Game`).
    pub(in crate::game) fn dispatch_enchant_power_bonus_with_host(
        host: &dyn mod_api::Host,
        state: BlockStateId,
        pos: BlockPos,
        table_pos: BlockPos,
        power: &mut f32,
    ) {
        let Some(_guard) = EnchantPowerBonusGuard::enter() else {
            return;
        };
        use crate::game::api_values::TryIntoApi;
        let Ok(state) = state.try_into_api() else {
            return;
        };
        mod_api::dispatch_enchant_power_bonus(host, state, pos, table_pos, power);
    }
}

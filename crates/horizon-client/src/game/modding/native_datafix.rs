//! Saved data from older versions upgraded for mods: one block state's, block entity's, entity's, or item stack's
//! NBT through the datafixers (`data_fix`, `upgrade_block_state_nbt`, `upgrade_block_entity_nbt`,
//! `upgrade_entity_nbt`).
use super::Game;
use horizon_core::nbt::Compound;
use horizon_world::datafix::{self, UpgradeError};
use mod_api::{DataFixError, DataKind, NbtUpgradeError};

impl Game<'_> {
    /// A block entity's NBT saved at `data_version`, upgraded as the chunk loader upgrades it, or the refusal.
    pub(in crate::game) fn upgrade_block_entity_nbt(
        &self,
        data_version: i32,
        nbt: Compound,
    ) -> Result<Compound, NbtUpgradeError> {
        datafix::upgrade_block_entity(data_version, nbt).map_err(refusal)
    }

    /// One saved value of `kind` at `from_version`, upgraded up to the game's DataVersion, or the refusal.
    pub(in crate::game) fn data_fix(
        &self,
        kind: DataKind,
        nbt: Compound,
        from_version: i32,
        to_version: i32,
    ) -> Result<Compound, DataFixError> {
        if to_version != horizon_core::version::DATA_VERSION {
            return Err(DataFixError::TargetNotCurrent(to_version));
        }
        match kind {
            DataKind::BlockState => self.upgrade_block_state_nbt(from_version, nbt),
            DataKind::BlockEntity => self.upgrade_block_entity_nbt(from_version, nbt),
            DataKind::Entity => self.upgrade_entity_nbt(from_version, nbt),
            DataKind::ItemStack => datafix::upgrade_item_stack(from_version, nbt).map_err(refusal),
            _ => return Err(DataFixError::Upgrade(NbtUpgradeError::TooDeep)),
        }
        .map_err(DataFixError::Upgrade)
    }

    /// A block state's NBT saved at `data_version`, upgraded as the datafixers upgrade it, or the refusal.
    pub(in crate::game) fn upgrade_block_state_nbt(
        &self,
        data_version: i32,
        nbt: Compound,
    ) -> Result<Compound, NbtUpgradeError> {
        datafix::upgrade_block_state(data_version, nbt).map_err(refusal)
    }

    /// An entity's NBT saved at `data_version`, upgraded as the entity chunk loader upgrades it, or the refusal.
    pub(in crate::game) fn upgrade_entity_nbt(
        &self,
        data_version: i32,
        nbt: Compound,
    ) -> Result<Compound, NbtUpgradeError> {
        datafix::upgrade_entity(data_version, nbt).map_err(refusal)
    }
}

/// The API's name for the datafixer's refusal.
fn refusal(error: UpgradeError) -> NbtUpgradeError {
    match error {
        UpgradeError::NegativeVersion(v) => NbtUpgradeError::NegativeVersion(v),
        UpgradeError::FutureVersion(v) => NbtUpgradeError::FutureVersion(v),
        UpgradeError::TooDeep => NbtUpgradeError::TooDeep,
        UpgradeError::UpgradedTooDeep => NbtUpgradeError::UpgradedTooDeep,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::game::native_entity_refs::tests::with_game;
    use horizon_core::nbt::{Tag, parse_snbt};

    fn state() -> Compound {
        match parse_snbt("{Name: \"minecraft:stone\"}").unwrap().0 {
            Tag::Compound(c) => c,
            other => panic!("expected a compound, got {other:?}"),
        }
    }

    /// `data_fix` refuses a target that is not the game's version, by name, and otherwise gives
    /// the refusal of the upgrade it runs.
    #[test]
    #[ignore = "daily"]
    fn data_fix_names_its_refusals_and_keeps_current_data() {
        let current = horizon_core::version::DATA_VERSION;
        with_game(|game| {
            assert_eq!(
                game.data_fix(DataKind::BlockState, state(), current, current + 1),
                Err(DataFixError::TargetNotCurrent(current + 1))
            );
            assert_eq!(
                game.data_fix(DataKind::BlockState, state(), -1, current),
                Err(DataFixError::Upgrade(NbtUpgradeError::NegativeVersion(-1)))
            );
            assert_eq!(
                game.data_fix(DataKind::BlockState, state(), current, current),
                Ok(state())
            );
            let old_item =
                match parse_snbt("{id: \"minecraft:diamond_sword\", Count: 1b, tag: {Damage: 5}}")
                    .unwrap()
                    .0
                {
                    Tag::Compound(c) => c,
                    other => panic!("expected a compound, got {other:?}"),
                };
            assert_eq!(
                game.data_fix(DataKind::ItemStack, old_item.clone(), current, current),
                Ok(old_item.clone())
            );
            assert_eq!(
                game.data_fix(DataKind::ItemStack, old_item.clone(), 3700, current + 1),
                Err(DataFixError::TargetNotCurrent(current + 1))
            );
            let upgraded = game
                .data_fix(DataKind::ItemStack, old_item, 3700, current)
                .unwrap();
            assert_eq!(upgraded.get(&"count".into()), Some(&Tag::Int(1)));
        });
    }
}

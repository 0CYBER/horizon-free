//! Internal bitmask of built-in (stock) living-entity render layers (`StockLayer`).
//!
//! Engine state for `horizon-client` only; never part of the mod API.
use super::Species;
use mod_api::{ArmorLayerPass, ArmorLayerSlot, EquipmentRenderSlot, Hand, StockLayer};
use std::cell::Cell;

/// All 23 stock layers in canonical order.
pub const ALL_STOCK_LAYERS: [StockLayer; 23] = [
    StockLayer::Armor(ArmorLayerSlot::Head, ArmorLayerPass::Base),
    StockLayer::Armor(ArmorLayerSlot::Head, ArmorLayerPass::Trim),
    StockLayer::Armor(ArmorLayerSlot::Head, ArmorLayerPass::Glint),
    StockLayer::Armor(ArmorLayerSlot::Chest, ArmorLayerPass::Base),
    StockLayer::Armor(ArmorLayerSlot::Chest, ArmorLayerPass::Trim),
    StockLayer::Armor(ArmorLayerSlot::Chest, ArmorLayerPass::Glint),
    StockLayer::Armor(ArmorLayerSlot::Legs, ArmorLayerPass::Base),
    StockLayer::Armor(ArmorLayerSlot::Legs, ArmorLayerPass::Trim),
    StockLayer::Armor(ArmorLayerSlot::Legs, ArmorLayerPass::Glint),
    StockLayer::Armor(ArmorLayerSlot::Feet, ArmorLayerPass::Base),
    StockLayer::Armor(ArmorLayerSlot::Feet, ArmorLayerPass::Trim),
    StockLayer::Armor(ArmorLayerSlot::Feet, ArmorLayerPass::Glint),
    StockLayer::Wings,
    StockLayer::Cape,
    StockLayer::CustomHead,
    StockLayer::HeldItem(Hand::Main),
    StockLayer::HeldItem(Hand::Off),
    StockLayer::SnowGolemHead,
    StockLayer::ParrotOnShoulder,
    StockLayer::Arrow,
    StockLayer::BeeStinger,
    StockLayer::SpinAttackEffect,
    StockLayer::Deadmau5Ears,
];

/// Compact `u32` bitmask of [`StockLayer`] entries.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct StockLayerMask(u32);

impl StockLayerMask {
    /// No stock layers.
    pub const EMPTY: Self = Self(0);
    /// Every stock layer.
    pub const ALL: Self = Self((1u32 << ALL_STOCK_LAYERS.len()) - 1);
    /// All twelve armour slot/pass combinations.
    pub const ALL_ARMOR: Self = Self((1u32 << 12) - 1);
    /// Both main-hand and off-hand held items.
    pub const BOTH_HANDS: Self = Self(
        Self::bit(StockLayer::HeldItem(Hand::Main)) | Self::bit(StockLayer::HeldItem(Hand::Off)),
    );

    /// Exhaustive bit mapping for every [`StockLayer`] variant.
    pub const fn bit(layer: StockLayer) -> u32 {
        match layer {
            StockLayer::Armor(slot, pass) => {
                let s = match slot {
                    ArmorLayerSlot::Head => 0,
                    ArmorLayerSlot::Chest => 1,
                    ArmorLayerSlot::Legs => 2,
                    ArmorLayerSlot::Feet => 3,
                };
                let p = match pass {
                    ArmorLayerPass::Base => 0,
                    ArmorLayerPass::Trim => 1,
                    ArmorLayerPass::Glint => 2,
                };
                1u32 << (s * 3 + p)
            }
            StockLayer::Wings => 1u32 << 12,
            StockLayer::Cape => 1u32 << 13,
            StockLayer::CustomHead => 1u32 << 14,
            StockLayer::HeldItem(Hand::Main) => 1u32 << 15,
            StockLayer::HeldItem(Hand::Off) => 1u32 << 16,
            StockLayer::SnowGolemHead => 1u32 << 17,
            StockLayer::ParrotOnShoulder => 1u32 << 18,
            StockLayer::Arrow => 1u32 << 19,
            StockLayer::BeeStinger => 1u32 << 20,
            StockLayer::SpinAttackEffect => 1u32 << 21,
            StockLayer::Deadmau5Ears => 1u32 << 22,
        }
    }

    #[inline]
    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }

    #[inline]
    pub const fn contains(self, layer: StockLayer) -> bool {
        self.0 & Self::bit(layer) != 0
    }

    #[inline]
    pub const fn with(self, layer: StockLayer) -> Self {
        Self(self.0 | Self::bit(layer))
    }

    #[inline]
    pub fn insert(&mut self, layer: StockLayer) {
        self.0 |= Self::bit(layer);
    }

    #[inline]
    pub const fn without(self, layer: StockLayer) -> Self {
        Self(self.0 & !Self::bit(layer))
    }

    #[inline]
    pub const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    /// Returns `(show_base, show_trim, show_glint)` when `self` represents the hidden mask.
    #[inline]
    pub const fn armor_visibility(self, slot: ArmorLayerSlot) -> (bool, bool, bool) {
        (
            !self.contains(StockLayer::Armor(slot, ArmorLayerPass::Base)),
            !self.contains(StockLayer::Armor(slot, ArmorLayerPass::Trim)),
            !self.contains(StockLayer::Armor(slot, ArmorLayerPass::Glint)),
        )
    }

    /// Materializes the layers in this mask in canonical order.
    pub fn to_vec(self) -> Vec<StockLayer> {
        ALL_STOCK_LAYERS
            .into_iter()
            .filter(|&layer| self.contains(layer))
            .collect()
    }
}

/// Converts an `EquipmentRenderSlot` armour slot to an [`ArmorLayerSlot`].
pub const fn armor_layer_slot(slot: EquipmentRenderSlot) -> Option<ArmorLayerSlot> {
    match slot {
        EquipmentRenderSlot::Head => Some(ArmorLayerSlot::Head),
        EquipmentRenderSlot::Chest => Some(ArmorLayerSlot::Chest),
        EquipmentRenderSlot::Legs => Some(ArmorLayerSlot::Legs),
        EquipmentRenderSlot::Feet => Some(ArmorLayerSlot::Feet),
        _ => None,
    }
}

/// Built-in stock layers of vanilla's `AvatarRenderer` (wide and slim player models).
pub const fn supported_for_player() -> StockLayerMask {
    StockLayerMask::ALL_ARMOR
        .with(StockLayer::Wings)
        .with(StockLayer::Cape)
        .with(StockLayer::CustomHead)
        .union(StockLayerMask::BOTH_HANDS)
        .with(StockLayer::ParrotOnShoulder)
        .with(StockLayer::Arrow)
        .with(StockLayer::BeeStinger)
        .with(StockLayer::SpinAttackEffect)
        .with(StockLayer::Deadmau5Ears)
}

/// Built-in stock layers of vanilla's renderer for a living mob `species`.
pub const fn supported_for_species(species: Species) -> StockLayerMask {
    match species {
        Species::Zombie
        | Species::Husk
        | Species::Drowned
        | Species::Frostbite
        | Species::ZombieVillager
        | Species::Skeleton
        | Species::Stray
        | Species::WitherSkeleton
        | Species::Bogged
        | Species::Parched
        | Species::Piglin
        | Species::PiglinBrute
        | Species::ZombifiedPiglin => StockLayerMask::ALL_ARMOR
            .with(StockLayer::Wings)
            .with(StockLayer::CustomHead)
            .union(StockLayerMask::BOTH_HANDS),
        Species::Mannequin => StockLayerMask::ALL_ARMOR
            .with(StockLayer::Wings)
            .with(StockLayer::CustomHead)
            .union(StockLayerMask::BOTH_HANDS),
        Species::Giant => StockLayerMask::ALL_ARMOR.union(StockLayerMask::BOTH_HANDS),
        Species::Pillager
        | Species::Vindicator
        | Species::Evoker
        | Species::Illusioner
        | Species::CopperGolem => StockLayerMask::BOTH_HANDS.with(StockLayer::CustomHead),
        Species::Villager | Species::WanderingTrader => StockLayerMask::EMPTY
            .with(StockLayer::CustomHead)
            .with(StockLayer::HeldItem(Hand::Main)),
        Species::Witch | Species::Panda | Species::Fox | Species::Dolphin => {
            StockLayerMask::EMPTY.with(StockLayer::HeldItem(Hand::Main))
        }
        Species::Allay | Species::Vex => StockLayerMask::BOTH_HANDS,
        Species::SulfurCube => StockLayerMask::EMPTY.with(StockLayer::CustomHead),
        Species::SnowGolem => StockLayerMask::EMPTY.with(StockLayer::SnowGolemHead),
        _ => StockLayerMask::EMPTY,
    }
}

/// Human-readable name of a [`StockLayer`] for error messages.
pub fn stock_layer_name(layer: StockLayer) -> String {
    match layer {
        StockLayer::Armor(slot, pass) => format!("Armor({slot:?}, {pass:?})"),
        StockLayer::HeldItem(hand) => format!("HeldItem({hand:?})"),
        other => format!("{other:?}"),
    }
}

thread_local! {
    static HIDDEN_STOCK: Cell<StockLayerMask> = const { Cell::new(StockLayerMask::EMPTY) };
}

/// Scopes the hidden [`StockLayerMask`] for the living entity currently being drawn.
/// Restores the previous mask on drop (panic-safe).
#[must_use]
pub struct StockLayerScope(StockLayerMask);

impl StockLayerScope {
    /// Applies `hidden` as the active hidden-stock-layer mask until dropped.
    pub fn enter(hidden: StockLayerMask) -> Self {
        Self(HIDDEN_STOCK.replace(hidden))
    }
}

impl Drop for StockLayerScope {
    fn drop(&mut self) {
        HIDDEN_STOCK.set(self.0);
    }
}

/// The hidden [`StockLayerMask`] for the entity currently being drawn.
#[inline]
pub fn hidden_stock_layers() -> StockLayerMask {
    HIDDEN_STOCK.get()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_stock_layer_has_a_distinct_bit() {
        let mut seen = StockLayerMask::EMPTY;
        for layer in ALL_STOCK_LAYERS {
            assert!(!seen.contains(layer), "duplicate bit for {layer:?}");
            seen.insert(layer);
        }
        assert_eq!(seen, StockLayerMask::ALL);
        assert_eq!(seen.to_vec(), ALL_STOCK_LAYERS);
    }

    #[test]
    fn the_wings_and_head_bits_follow_the_renderer_tables() {
        use super::super::renderer_facts::{has_wings_layer, head_transforms};
        for def in super::super::species::ALL {
            let species = def.species;
            let mask = supported_for_species(species);
            assert_eq!(
                mask.contains(StockLayer::Wings),
                has_wings_layer(species),
                "{species:?}: the mask's Wings bit and the wings table disagree"
            );
            // The mannequin's head layer is the player renderer's, which the mask names
            // without a table entry.
            if species != Species::Mannequin {
                assert_eq!(
                    mask.contains(StockLayer::CustomHead),
                    head_transforms(species).is_some(),
                    "{species:?}: the mask's CustomHead bit and the head transforms table disagree"
                );
            }
            assert!(
                !mask.contains(StockLayer::HeldItem(Hand::Off))
                    || mask.contains(StockLayer::HeldItem(Hand::Main)),
                "{species:?}: an off-hand item without a main-hand one"
            );
        }
    }

    #[test]
    fn scope_restores_previous_mask_on_drop() {
        assert_eq!(hidden_stock_layers(), StockLayerMask::EMPTY);
        {
            let _outer = StockLayerScope::enter(StockLayerMask::EMPTY.with(StockLayer::Cape));
            assert!(hidden_stock_layers().contains(StockLayer::Cape));
            {
                let _inner =
                    StockLayerScope::enter(StockLayerMask::EMPTY.with(StockLayer::SnowGolemHead));
                assert!(!hidden_stock_layers().contains(StockLayer::Cape));
                assert!(hidden_stock_layers().contains(StockLayer::SnowGolemHead));
            }
            assert!(hidden_stock_layers().contains(StockLayer::Cape));
            assert!(!hidden_stock_layers().contains(StockLayer::SnowGolemHead));
        }
        assert_eq!(hidden_stock_layers(), StockLayerMask::EMPTY);
    }
}

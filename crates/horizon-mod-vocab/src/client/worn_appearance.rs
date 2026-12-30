//! What a mod has worn armour drawn as (`render_worn_appearance`): per armour slot, another dye
//! colour, trim or item. Drawing only: the worn stack and what the server sees stay as they are.

use crate::EquipmentRenderSlot;

/// An armour trim to draw, by its registry ids (`minecraft:gold`, `minecraft:coast`).
#[derive(Clone, Debug, PartialEq, Eq, horizon_mod_api_macros::Wire)]
#[non_exhaustive]
pub struct TrimAppearance {
    /// The trim material's id.
    pub material: String,
    /// The trim pattern's id.
    pub pattern: String,
}

impl TrimAppearance {
    /// A trim from its material and pattern ids.
    pub fn new(material: impl Into<String>, pattern: impl Into<String>) -> Self {
        Self {
            material: material.into(),
            pattern: pattern.into(),
        }
    }
}

/// What one armour slot is drawn with in place of the worn stack's own; None keeps the stack's.
#[derive(Clone, Debug, Default, PartialEq, Eq, horizon_mod_api_macros::Wire)]
#[non_exhaustive]
pub struct SlotAppearance {
    /// The dye colour, `0xRRGGBB`, in place of the stack's (`minecraft:dyed_color`).
    pub dye: Option<u32>,
    /// The trim in place of the stack's (`minecraft:trim`).
    pub trim: Option<TrimAppearance>,
    /// The id of the item the piece is drawn as.
    pub item: Option<String>,
}

impl SlotAppearance {
    /// Nothing replaced.
    pub fn new() -> Self {
        Self::default()
    }

    /// Whether nothing is replaced.
    pub fn is_empty(&self) -> bool {
        self.dye.is_none() && self.trim.is_none() && self.item.is_none()
    }
}

/// Why [`WornAppearance`] refused a change. Nothing is changed then.
#[derive(Clone, Copy, Debug, PartialEq, Eq, horizon_mod_api_macros::Wire)]
#[non_exhaustive]
pub enum WornAppearanceError {
    /// The slot is not one of the four armour slots.
    NotArmor,
    /// An id is empty.
    EmptyId,
}

impl std::fmt::Display for WornAppearanceError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::NotArmor => "not an armour slot",
            Self::EmptyId => "an empty id",
        })
    }
}

impl std::error::Error for WornAppearanceError {}

/// What a living entity's worn armour is drawn with this frame, slot by slot. It starts with
/// nothing replaced; a later listener sees what an earlier one set and may set over it.
#[derive(Clone, Debug, Default, PartialEq, Eq, horizon_mod_api_macros::Wire)]
#[non_exhaustive]
pub struct WornAppearance {
    head: SlotAppearance,
    chest: SlotAppearance,
    legs: SlotAppearance,
    feet: SlotAppearance,
}

impl WornAppearance {
    /// Nothing replaced.
    pub fn new() -> Self {
        Self::default()
    }

    /// What `slot` is drawn with; None for a slot that is not armour.
    pub fn slot(&self, slot: EquipmentRenderSlot) -> Option<&SlotAppearance> {
        match slot {
            EquipmentRenderSlot::Head => Some(&self.head),
            EquipmentRenderSlot::Chest => Some(&self.chest),
            EquipmentRenderSlot::Legs => Some(&self.legs),
            EquipmentRenderSlot::Feet => Some(&self.feet),
            _ => None,
        }
    }

    fn slot_mut(
        &mut self,
        slot: EquipmentRenderSlot,
    ) -> Result<&mut SlotAppearance, WornAppearanceError> {
        match slot {
            EquipmentRenderSlot::Head => Ok(&mut self.head),
            EquipmentRenderSlot::Chest => Ok(&mut self.chest),
            EquipmentRenderSlot::Legs => Ok(&mut self.legs),
            EquipmentRenderSlot::Feet => Ok(&mut self.feet),
            _ => Err(WornAppearanceError::NotArmor),
        }
    }

    /// Draws `slot`'s piece dyed `rgb` (`0xRRGGBB`; the high byte is dropped), replacing its own
    /// colour. Only the layers the armour dyes (leather's) take it, as with a dyed stack.
    pub fn set_dye(
        &mut self,
        slot: EquipmentRenderSlot,
        rgb: u32,
    ) -> Result<(), WornAppearanceError> {
        self.slot_mut(slot)?.dye = Some(rgb & 0xFF_FFFF);
        Ok(())
    }

    /// Draws `slot`'s piece with this trim, in place of its own or where it has none. A material
    /// or pattern the game does not have draws no trim.
    pub fn set_trim(
        &mut self,
        slot: EquipmentRenderSlot,
        trim: TrimAppearance,
    ) -> Result<(), WornAppearanceError> {
        let target = self.slot_mut(slot)?;
        if trim.material.is_empty() || trim.pattern.is_empty() {
            return Err(WornAppearanceError::EmptyId);
        }
        target.trim = Some(trim);
        Ok(())
    }

    /// Draws `slot`'s piece as the item `id` would be drawn there, keeping the worn stack's
    /// enchantment glint where vanilla draws one on that item (a worn skull has none); the dye
    /// and trim are then this appearance's, or none. An id the game does not have leaves the
    /// worn item.
    pub fn set_item(
        &mut self,
        slot: EquipmentRenderSlot,
        id: impl Into<String>,
    ) -> Result<(), WornAppearanceError> {
        let id = id.into();
        let target = self.slot_mut(slot)?;
        if id.is_empty() {
            return Err(WornAppearanceError::EmptyId);
        }
        target.item = Some(id);
        Ok(())
    }

    /// Whether nothing is replaced in any slot.
    pub fn is_empty(&self) -> bool {
        [&self.head, &self.chest, &self.legs, &self.feet]
            .into_iter()
            .all(SlotAppearance::is_empty)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_armour_slots_and_named_ids_are_taken() {
        let mut shown = WornAppearance::new();
        for slot in EquipmentRenderSlot::ALL {
            let armor = shown.slot(slot).is_some();
            assert_eq!(shown.clone().set_dye(slot, 1).is_ok(), armor, "{slot:?}");
        }
        let head = EquipmentRenderSlot::Head;
        assert_eq!(shown.set_item(head, ""), Err(WornAppearanceError::EmptyId));
        assert_eq!(
            shown.set_trim(head, TrimAppearance::new("minecraft:gold", "")),
            Err(WornAppearanceError::EmptyId)
        );
        assert!(shown.is_empty());
        assert_eq!(shown.set_dye(head, 0xAB12_3456), Ok(()));
        assert_eq!(shown.slot(head).unwrap().dye, Some(0x12_3456));
        assert!(!shown.is_empty());
    }
}

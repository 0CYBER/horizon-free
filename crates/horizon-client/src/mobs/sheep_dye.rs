//! `Sheep.mobInteract` dyeing (26.4 moved it off `DyeItem`): the client hears it, the server changes wool.
use super::{Mob, Species, render::DYE_NAMES};
use crate::items::ItemStack;
use horizon_core::nbt::Tag;

/// The effective `minecraft:dye` colour id of a stack (`ItemStack.get(DYE)`):
/// a removal patch means no colour, a value patch wins over the item's own
/// default dye colour name, and anything else falls back to that default.
pub fn dye_color(stack: &ItemStack, default: Option<&str>) -> Option<u8> {
    if stack.count == 0 {
        return None;
    }
    if let Some(data) = stack.data() {
        if data.other("!minecraft:dye").is_some() {
            return None;
        }
        if let Some(value) = data.other("minecraft:dye") {
            let Tag::String(name) = value else {
                return None;
            };
            return DYE_NAMES
                .iter()
                .position(|&d| d == name.to_string_lossy())
                .map(|i| i as u8);
        }
    }
    let default = default?;
    DYE_NAMES
        .iter()
        .position(|&d| d == default)
        .map(|i| i as u8)
}

/// The sixteen vanilla DyeItems dispatch this interaction. Their DYE component
/// can be overridden or removed without changing the underlying Item class.
fn color(stack: &ItemStack) -> Option<u8> {
    let name = stack
        .item
        .strip_prefix("minecraft:")?
        .strip_suffix("_dye")?;
    DYE_NAMES.iter().position(|&d| d == name)?;
    dye_color(stack, Some(name))
}

/// Whether this invocation plays DYE_USE. Client state is deliberately left
/// untouched, so repeated client clicks keep playing until metadata arrives.
/// Player.interactOn's creative count restoration belongs to the caller.
pub fn interact(mob: &mut Mob, stack: &mut ItemStack, client: bool) -> bool {
    if mob.species() != Species::Sheep || !mob.alive() || mob.extra.sheared {
        return false;
    }
    let Some(color) = color(stack).filter(|&c| c != mob.extra.color) else {
        return false;
    };
    if !client {
        mob.extra.color = color;
        stack.count -= 1;
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use horizon_core::geometry::Vec3;
    use std::sync::Arc;

    fn sheep() -> Mob {
        let mut kind = crate::mobs::sensor_scan_tests::kind();
        Arc::make_mut(&mut kind).species = Species::Sheep;
        Mob::new(37, kind, Vec3::ZERO, 0.0)
    }

    #[test]
    fn client_repeats_without_consuming_or_predicting_the_color() {
        let mut mob = sheep();
        let mut stack = ItemStack::new("minecraft:red_dye", 2);
        for _ in 0..2 {
            assert!(interact(&mut mob, &mut stack, true));
            assert_eq!(mob.extra.color, 0);
            assert_eq!(stack.count, 2);
        }
        assert!(interact(&mut mob, &mut stack, false));
        assert_eq!(mob.extra.color, 14);
        assert_eq!(stack.count, 1);
        assert!(!interact(&mut mob, &mut stack, true));
        assert!(!interact(&mut mob, &mut stack, false));
    }

    #[test]
    fn component_patch_controls_color_but_does_not_make_a_stone_a_dye_item() {
        let mut stack = ItemStack::new("minecraft:red_dye", 1);
        stack
            .data_mut()
            .set_other("minecraft:dye", Some(Tag::String("blue".into())));
        assert_eq!(color(&stack), Some(11));
        stack
            .data_mut()
            .set_other("!minecraft:dye", Some(Tag::Compound(Default::default())));
        assert_eq!(color(&stack), None);
        let mut stone = ItemStack::new("minecraft:stone", 1);
        stone
            .data_mut()
            .set_other("minecraft:dye", Some(Tag::String("red".into())));
        assert_eq!(color(&stone), None);
    }

    #[test]
    fn effective_dye_component_patch_wins_removal_clears_and_default_fills_in() {
        // A custom item with no dye of its own: only a value patch colours it.
        let mut stone = ItemStack::new("minecraft:stone", 1);
        assert_eq!(dye_color(&stone, None), None);
        stone
            .data_mut()
            .set_other("minecraft:dye", Some(Tag::String("blue".into())));
        assert_eq!(dye_color(&stone, None), Some(11));
        // The patch wins over the item's default dye colour.
        let mut red = ItemStack::new("minecraft:red_dye", 1);
        assert_eq!(dye_color(&red, Some("red")), Some(14));
        red.data_mut()
            .set_other("minecraft:dye", Some(Tag::String("blue".into())));
        assert_eq!(dye_color(&red, Some("red")), Some(11));
        // A removed component means no colour, whatever the default.
        red.data_mut()
            .set_other("!minecraft:dye", Some(Tag::Compound(Default::default())));
        assert_eq!(dye_color(&red, Some("red")), None);
        // An unknown or malformed patch colour is no colour either.
        let mut mauve = ItemStack::new("minecraft:red_dye", 1);
        mauve
            .data_mut()
            .set_other("minecraft:dye", Some(Tag::String("mauve".into())));
        assert_eq!(dye_color(&mauve, Some("red")), None);
        mauve
            .data_mut()
            .set_other("minecraft:dye", Some(Tag::Int(3)));
        assert_eq!(dye_color(&mauve, Some("red")), None);
    }
}

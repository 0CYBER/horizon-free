//! `Sheep.mobInteract` (26.4 moved dyeing off `DyeItem`): the client hears the dye, the server changes wool.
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

/// The item in a hand, as `Sheep.mobInteract` tells items apart.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Held {
    /// Shears, or a mod's item that shears like them.
    Shears,
    /// In `#minecraft:sheep_wool_dyes`, with its [`dye_color`].
    WoolDye(Option<u8>),
    Other,
}

/// What `Sheep.mobInteract` answers for the item in a hand.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Answer {
    /// `SUCCESS`: the wool takes this colour, and DYE_USE plays.
    Dyed(u8),
    /// `CONSUME`: nothing happens and the hand does not swing, but the click
    /// ends here, so the other hand gets no turn.
    Consumed,
    /// Left to the caller: `Animal.mobInteract`, or a server's shearing.
    Passed,
}

/// The answer, changing nothing.
pub fn answer(mob: &Mob, held: Held, client: bool) -> Answer {
    if mob.species() != Species::Sheep || !mob.alive() {
        return Answer::Passed;
    }
    match held {
        // Only a server shears a sheep that is `readyForShearing`; a client answers CONSUME.
        Held::Shears if !client && !mob.extra.sheared && !mob.is_baby() => Answer::Passed,
        Held::Shears => Answer::Consumed,
        Held::WoolDye(_) if mob.extra.sheared => Answer::Passed,
        Held::WoolDye(Some(color)) if color != mob.extra.color => Answer::Dyed(color),
        Held::WoolDye(_) => Answer::Consumed,
        Held::Other => Answer::Passed,
    }
}

/// Client state is deliberately left untouched, so repeated client clicks keep
/// playing DYE_USE until metadata arrives.
/// Player.interactOn's creative count restoration belongs to the caller.
pub fn interact(mob: &mut Mob, stack: &mut ItemStack, held: Held, client: bool) -> Answer {
    let answer = answer(mob, held, client);
    if let Answer::Dyed(color) = answer
        && !client
    {
        mob.extra.color = color;
        stack.count -= 1;
    }
    answer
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
        let held = Held::WoolDye(Some(14));
        for _ in 0..2 {
            assert_eq!(interact(&mut mob, &mut stack, held, true), Answer::Dyed(14));
            assert_eq!(mob.extra.color, 0);
            assert_eq!(stack.count, 2);
        }
        assert_eq!(
            interact(&mut mob, &mut stack, held, false),
            Answer::Dyed(14)
        );
        assert_eq!(mob.extra.color, 14);
        assert_eq!(stack.count, 1);
        for client in [true, false] {
            assert_eq!(
                interact(&mut mob, &mut stack, held, client),
                Answer::Consumed
            );
        }
        assert_eq!(stack.count, 1);
    }

    /// Vanilla's oracle has no ServerLevel, so the server's half is here.
    #[test]
    fn a_server_shears_only_a_woolly_adult_and_ends_the_click_on_any_other() {
        for (sheared, age, server) in [
            (false, 0, Answer::Passed),
            (true, 0, Answer::Consumed),
            (false, -24_000, Answer::Consumed),
        ] {
            let mut mob = sheep();
            mob.extra.sheared = sheared;
            mob.extra.age = age;
            assert_eq!(answer(&mob, Held::Shears, false), server, "{sheared} {age}");
            assert_eq!(answer(&mob, Held::Shears, true), Answer::Consumed);
        }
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

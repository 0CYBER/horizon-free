#[test]
fn loot_replace_normalises_air_and_zero_positions_while_preserving_later_items() {
    let drops = [
        super::ItemStack::new("minecraft:air", 1),
        super::ItemStack::new("minecraft:iron_ingot", 0),
        super::ItemStack::new("minecraft:diamond", 2),
    ];
    assert_eq!(super::loot_replace_slot_item(&drops, 0), None);
    assert_eq!(super::loot_replace_slot_item(&drops, 1), None);
    assert_eq!(
        super::loot_replace_slot_item(&drops, 2),
        Some(super::ItemStack::new("minecraft:diamond", 2))
    );
    assert_eq!(super::loot_replace_slot_item(&drops, 3), None);
}
/// `LootCommand.getSourceHandItem`: a living source's hand; `permissions.requires.entity` for a source
/// without an entity; `commands.drop.no_held_items` for any other entity. The player in place's own command
/// (no source) reads its own hand.
#[test]
fn only_a_living_source_has_a_hand_to_mine_or_fish_with() {
    use super::{HandSource, Target, hand_source};
    assert_eq!(hand_source(None, ""), HandSource::Holder(Target::Player));
    assert_eq!(hand_source(Some(None), ""), HandSource::NoEntity);
    for living in [
        Target::Player,
        Target::Guest(3),
        Target::Mob(4),
        Target::Stand(5),
        Target::Dragon(6),
    ] {
        assert_eq!(
            hand_source(Some(Some(living)), ""),
            HandSource::Holder(living)
        );
    }
    for thing in [
        Target::Item(7),
        Target::Frame(8),
        Target::Cart(9),
        Target::Boat(10),
        Target::Projectile(11),
        Target::Cushion(12),
    ] {
        assert_eq!(
            hand_source(Some(Some(thing)), ""),
            HandSource::CannotHold(thing)
        );
    }
    let other = Target::Other(13);
    for kind in [
        "minecraft:marker",
        "minecraft:text_display",
        "minecraft:interaction",
    ] {
        assert_eq!(
            hand_source(Some(Some(other)), kind),
            HandSource::CannotHold(other)
        );
    }
    // A type Horizon doesn't simulate and that isn't known to be lifeless keeps its hand read.
    assert_eq!(
        hand_source(Some(Some(other)), "example:golem"),
        HandSource::Holder(other)
    );
}

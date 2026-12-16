//! `Mob.dropPreservedEquipment` as `CopperGolem.turnToStatue` and
//! `CopperGolem.dropEquipment` run it: every slot whose drop chance is
//! preserved (> 1.0) drops, in `EquipmentSlot.VALUES` order; the rest stay
//! worn. The held stack is preserved the way
//! `TransportItemsBetweenContainers.pickUpItems` leaves it
//! (`setGuaranteedDrop(MAINHAND)`).
use super::*;
use horizon_client::mobs::transport_items::{held, set_held};
use horizon_core::geometry::Vec3;
use std::sync::Arc;

/// The slot indices of `EquipmentSlot.VALUES`: mainhand, offhand, feet,
/// legs, chest, head, body, saddle.
const MAINHAND: usize = 0;
const OFFHAND: usize = 1;
const HEAD: usize = 5;
const SADDLE: usize = 7;

fn golem(game: &Game<'_>) -> Mob {
    let kind = game
        .res
        .mob_types()
        .get("minecraft:copper_golem")
        .unwrap()
        .clone();
    Mob::new(71, kind, Vec3::new(0.5, 70.0, 0.5), 0.0)
}

#[test]
#[ignore = "daily"]
fn preserved_equipment_drops_from_every_slot() {
    super::super::native_entity_refs::tests::with_game(|game| {
        game.world
            .chunks
            .insert((0, 0), Arc::new(horizon_client::chunk::Chunk::empty(0, 0)));
        let mut m = golem(game);
        set_held(&mut m, Some(ItemStack::new("minecraft:diamond", 1)));
        m.extra.set_slot_stack(
            horizon_items::equipment::OFFHAND,
            Some(ItemStack::new("minecraft:emerald", 1)),
        );
        m.extra.set_slot_stack(
            horizon_items::equipment::HEAD,
            Some(ItemStack::new("minecraft:iron_helmet", 1)),
        );
        m.set_saddle(Some(ItemStack::new("minecraft:poppy", 1)));
        let mut chances = [horizon_client::mobs::drops::DEFAULT_DROP_CHANCE; 8];
        chances[MAINHAND] = 2.0;
        chances[HEAD] = 2.0;
        chances[SADDLE] = 2.0;
        m.extra.drop_chances = Some(Box::new(chances));

        let dropped = Game::golem_preserved_equipment(&mut m);
        let items: Vec<&str> = dropped.iter().map(|s| &*s.item).collect();
        assert_eq!(
            items,
            [
                "minecraft:diamond",
                "minecraft:iron_helmet",
                "minecraft:poppy"
            ],
            "every preserved slot drops, in EquipmentSlot order"
        );
        assert!(held(&m).is_none(), "the held stack left the golem");
        assert_eq!(
            m.extra.slot_stack(horizon_items::equipment::HEAD),
            None,
            "the preserved helmet left the golem"
        );
        assert!(m.saddle_item().is_none(), "the preserved antenna left");
        assert_eq!(
            m.extra
                .slot_stack(horizon_items::equipment::OFFHAND)
                .map(|s| &*s.item),
            Some("minecraft:emerald"),
            "the unpreserved offhand stays worn"
        );
    });
}

/// Statue conversion drops the carried stack itself: a count-1 tracked held
/// stack keeps its provenance id on the ground, instead of the plain stack
/// the generic port synthesizes for it.
#[test]
#[ignore = "daily"]
fn a_tracked_held_stack_keeps_its_identity_on_statue_conversion() {
    super::super::native_entity_refs::tests::with_game(|game| {
        game.world
            .chunks
            .insert((0, 0), Arc::new(horizon_client::chunk::Chunk::empty(0, 0)));
        let mut m = golem(game);
        let identity = horizon_core::provenance::StackId::from_raw(0x5eed_0000_0000_0001);
        let mut held_stack = ItemStack::new("minecraft:diamond", 1);
        held_stack.stack_id = identity;
        set_held(&mut m, Some(held_stack));
        let mut chances = [horizon_client::mobs::drops::DEFAULT_DROP_CHANCE; 8];
        chances[MAINHAND] = 2.0;
        m.extra.drop_chances = Some(Box::new(chances));
        game.mobs.push(m);

        game.golem_become_statue(71);
        assert!(game.mobs[0].removed, "the golem became a statue");
        let dropped = game
            .dropped
            .iter()
            .find(|d| &*d.stack.item == "minecraft:diamond")
            .expect("the held diamond drops on statue conversion");
        assert!(
            dropped.stack.stack_id.same_id(identity),
            "the dropped stack is the tracked held stack: {:?}",
            dropped.stack.stack_id
        );
    });
}

/// On the death path `finish_death` has already dropped and cleared a
/// preserved main hand when this wrapper runs, but the transport copy
/// remains. The first generic drop is then a later preserved slot and
/// must keep its own stack, even when it carries the same item.
#[test]
#[ignore = "daily"]
fn a_later_preserved_slot_is_not_overwritten_by_the_held_stack() {
    super::super::native_entity_refs::tests::with_game(|game| {
        game.world
            .chunks
            .insert((0, 0), Arc::new(horizon_client::chunk::Chunk::empty(0, 0)));
        let mut m = golem(game);
        let held_id = horizon_core::provenance::StackId::from_raw(0x5eed_0000_0000_0002);
        let mut held_stack = ItemStack::new("minecraft:diamond", 1);
        held_stack.stack_id = held_id;
        set_held(&mut m, Some(held_stack));
        let head_id = horizon_core::provenance::StackId::from_raw(0x5eed_0000_0000_0003);
        let mut head_stack = ItemStack::new("minecraft:diamond", 1);
        head_stack.stack_id = head_id;
        head_stack.damage = 7;
        m.extra.set_slot_stack(
            horizon_items::equipment::HEAD,
            Some(head_stack),
        );
        // `finish_death` dropped the preserved main hand and cleared its
        // slot; the transport copy it does not clear is still held here.
        m.extra.set_main_hand_stack(None);
        let mut chances = [horizon_client::mobs::drops::DEFAULT_DROP_CHANCE; 8];
        chances[MAINHAND] = 2.0;
        chances[HEAD] = 2.0;
        m.extra.drop_chances = Some(Box::new(chances));

        let dropped = Game::golem_preserved_equipment(&mut m);
        assert_eq!(dropped.len(), 1, "only the preserved head slot drops here");
        assert!(
            dropped[0].stack_id.same_id(head_id),
            "the head stack keeps its identity: {:?}",
            dropped[0].stack_id
        );
        assert!(held(&m).is_none(), "the transport copy left the golem");
    });
}

#[test]
#[ignore = "daily"]
fn unpreserved_equipment_stays_on_the_golem() {
    super::super::native_entity_refs::tests::with_game(|game| {
        // A held stack nothing guaranteed (the default chance 0.085):
        // vanilla's `dropPreservedEquipment` leaves it worn.
        let mut m = golem(game);
        set_held(&mut m, Some(ItemStack::new("minecraft:diamond", 1)));
        let mut chances = [horizon_client::mobs::drops::DEFAULT_DROP_CHANCE; 8];
        chances[OFFHAND] = 2.0;
        m.extra.drop_chances = Some(Box::new(chances));
        assert!(
            Game::golem_preserved_equipment(&mut m).is_empty(),
            "nothing is preserved"
        );
        assert_eq!(
            held(&m).map(|s| &*s.item),
            Some("minecraft:diamond"),
            "the held stack stays"
        );
    });
}

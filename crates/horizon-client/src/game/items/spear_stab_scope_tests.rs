use super::*;
use horizon_core::geometry::Vec3;

/// Only a spear's use builds the list of the players it could stab.
#[test]
fn only_a_spear_in_use_needs_the_players_to_stab() {
    let mut inventory = vec![None; 36];
    inventory[0] = Some(ItemStack::new("minecraft:iron_spear", 1));
    inventory[1] = Some(ItemStack::new("minecraft:shield", 1));
    let spear = ItemStack::new("minecraft:wooden_spear", 1);
    assert!(spear_players::uses_spear(&inventory, None, 0));
    assert!(!spear_players::uses_spear(&inventory, None, 1));
    assert!(!spear_players::uses_spear(&inventory, None, 2));
    assert!(!spear_players::uses_spear(&inventory, None, 99));
    assert!(spear_players::uses_spear(
        &inventory,
        Some(&spear),
        shield::OFFHAND_SLOT
    ));
    assert!(!spear_players::uses_spear(
        &inventory,
        Some(&inventory[1].clone().unwrap()),
        shield::OFFHAND_SLOT
    ));
    assert!(!spear_players::uses_spear(
        &inventory,
        None,
        shield::OFFHAND_SLOT
    ));
}

/// `PiercingWeapon.canHitEntity`'s last rule (`isPassengerOfSameVehicle`:
/// equal root vehicles) binds a player's spear on mob and player targets
/// alike: nobody on the attacker's stack is hittable — not the root
/// vehicle above the mount, not a co-rider — while an unrelated rider and
/// a bystander are; unmounted, a mob on the attacker itself is skipped.
#[test]
#[ignore = "daily"]
fn a_players_spear_skips_everyone_sharing_its_root_vehicle() {
    let mut resources = None;
    let mut game = crate::game::native_machines::tests::server_game(&mut resources);
    let own = game.player.as_ref().map_or(0, |p| p.entity_id as u32);
    let kind = game.res.mob_types().get("minecraft:cow").unwrap().clone();
    let at = |id: u32, mount: Option<u32>| {
        let mut m = Mob::new(id, kind.clone(), Vec3::ZERO, 0.0);
        m.extra.mount = mount;
        m
    };
    // The attacker's stack: the player on cow 2 on horse 3, co-rider 4 on
    // the cow. Off it: rider 5 on horse 6, bystander 7, and mob 8 on the
    // player itself.
    game.mobs = [
        at(3, None),
        at(2, Some(3)),
        at(4, Some(2)),
        at(6, None),
        at(5, Some(6)),
        at(7, None),
        at(8, Some(own)),
    ]
    .into_iter()
    .collect();
    let hittable = |game: &Game<'_>| {
        game.hittable_mob_boxes()
            .iter()
            .map(|(i, _)| game.mobs[*i].id)
            .collect::<Vec<u32>>()
    };
    game.riding = Some(2);
    assert_eq!(
        hittable(&game),
        [6, 5, 7, 8],
        "the whole stack is skipped, the unrelated rider is not"
    );
    game.riding = None;
    assert_eq!(
        hittable(&game),
        [3, 2, 4, 6, 5, 7],
        "unmounted, only the mob on the attacker shares its root"
    );
    // The same rule on the player side (`stab_players_for`'s filter): a
    // fellow player on the same stack is skipped, one on the other horse
    // is not.
    assert!(spear::shares_root_vehicle(
        &game.mobs,
        (own, Some(2)),
        (own + 100, Some(2))
    ));
    assert!(!spear::shares_root_vehicle(
        &game.mobs,
        (own, Some(2)),
        (own + 101, Some(6))
    ));
}

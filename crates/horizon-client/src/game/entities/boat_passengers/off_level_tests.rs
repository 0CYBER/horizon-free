use super::*;

#[test]
#[ignore = "daily"]
fn retained_boat_passenger_occupies_a_seat_without_being_positioned() {
    crate::game::native_entity_refs::tests::with_game(|game| {
        let pig = game.res.mob_types().get("minecraft:pig").unwrap().clone();
        let boat = Boat::new(71, "oak".into(), Vec3::new(1.0, 80.0, 0.5), 0.0);
        let mut ghost = horizon_client::mobs::Mob::new(72, pig.clone(), Vec3::ZERO, 0.0);
        ghost.extra.mount = Some(71);
        ghost.extra.vehicle_order = 0;
        let mut resident = horizon_client::mobs::Mob::new(73, pig, Vec3::ZERO, 0.0);
        resident.extra.mount = Some(71);
        resident.extra.vehicle_order = 1;
        let offset = riders::vehicle_attachment(&resident, 1.375);
        let expected = boat.seat(1, 2, true, offset, false);
        game.boats.push(boat);
        game.mobs.push(resident);
        game.persist
            .off_level
            .insert(72, crate::game::persist::OffLevel::Mob(ghost));
        game.position_riders();
        assert_eq!(game.mob_object(73).unwrap().position, expected);
        assert_eq!(game.mob_object(72).unwrap().position, Vec3::ZERO);
    });
}

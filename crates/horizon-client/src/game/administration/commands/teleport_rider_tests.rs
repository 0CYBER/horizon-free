#[test]
#[ignore = "daily"]
fn a_vehicle_carries_its_riders_and_a_rider_leaves_its_vehicle() {
    use super::Target;
    use horizon_core::geometry::Vec3;
    crate::game::native_entity_refs::tests::with_game(|game| {
        let horse = game.res.mob_types().get("minecraft:horse").unwrap().clone();
        let villager = game
            .res
            .mob_types()
            .get("minecraft:villager")
            .unwrap()
            .clone();
        // A villager riding a horse, 30 degrees off it.
        game.mobs.push(horizon_client::mobs::Mob::new(
            42,
            horse,
            Vec3::new(3.0, 64.0, 5.0),
            0.0,
        ));
        let mut rider =
            horizon_client::mobs::Mob::new(43, villager, Vec3::new(3.0, 64.5, 5.0), 30.0);
        rider.extra.mount = Some(42);
        game.mobs.push(rider);
        // Entity.teleportPassengers: the rider keeps its offset from the
        // vehicle and turns by what the vehicle turned.
        game.teleport_to_in_level(
            Target::Mob(42),
            [10.0, 70.0, -4.0],
            Some([90.0, 0.0]),
            [false; 3],
            true,
            false,
        );
        let vehicle = game.mobs.iter().find(|m| m.id == 42).unwrap();
        assert_eq!(vehicle.position, Vec3::new(10.0, 70.0, -4.0));
        let rider = game.mobs.iter().find(|m| m.id == 43).unwrap();
        assert_eq!(rider.position, Vec3::new(10.0, 70.5, -4.0));
        assert_eq!(rider.yaw, 120.0, "the rider keeps its angle to the vehicle");
        assert_eq!(
            rider.extra.mount,
            Some(42),
            "a teleported vehicle keeps its riders"
        );
        // A relative yaw (`~90`) is the same turn: the transition carries the
        // 90-degree delta and the rider adds it to its own angle.
        game.teleport_to_in_level(
            Target::Mob(42),
            [10.0, 70.0, -4.0],
            Some([180.0, 0.0]),
            [false; 3],
            true,
            false,
        );
        let rider = game.mobs.iter().find(|m| m.id == 43).unwrap();
        assert_eq!(rider.yaw, 210.0, "the rider turns by the vehicle's turn");
        // `facing` keeps the transition's rotation: the vehicle looks, the rider does not turn.
        game.teleport_to_in_level(
            Target::Mob(42),
            [10.0, 70.0, -4.0],
            Some([0.0, 0.0]),
            [false; 3],
            false,
            false,
        );
        let rider = game.mobs.iter().find(|m| m.id == 43).unwrap();
        assert_eq!(
            rider.yaw, 210.0,
            "a vehicle turned by `facing` leaves its rider"
        );
        // Entity.teleport's stopRiding(): a target that is itself a passenger
        // leaves its vehicle, or the next sync seats it where it was.
        game.teleport_to_in_level(
            Target::Mob(43),
            [0.0, 64.0, 0.0],
            None,
            [false; 3],
            false,
            false,
        );
        let rider = game.mobs.iter().find(|m| m.id == 43).unwrap();
        assert_eq!(rider.extra.mount, None, "the teleported rider dismounted");
        assert_eq!(rider.position, Vec3::new(0.0, 64.0, 0.0));
        // #9335 (2): a rider keeps its angle to the vehicle through an
        // absolute turn, and a relative turn adds the delta: a villager 30
        // degrees off a horse turning 0 -> 40 ends at 70.
        let horse2 = game.res.mob_types().get("minecraft:horse").unwrap().clone();
        let villager2 = game
            .res
            .mob_types()
            .get("minecraft:villager")
            .unwrap()
            .clone();
        game.mobs.push(horizon_client::mobs::Mob::new(
            50,
            horse2,
            Vec3::new(10.0, 64.0, 10.0),
            0.0,
        ));
        let mut rider2 =
            horizon_client::mobs::Mob::new(51, villager2, Vec3::new(10.0, 64.5, 10.0), 30.0);
        rider2.extra.mount = Some(50);
        game.mobs.push(rider2);
        // Absolute turn: vehicle 0 -> 40, rider keeps its 30-degree offset.
        game.teleport_to_in_level(
            Target::Mob(50),
            [10.0, 64.0, 10.0],
            Some([40.0, 0.0]),
            [false; 3],
            true,
            false,
        );
        let rider2 = game.mobs.iter().find(|m| m.id == 51).unwrap();
        assert_eq!(
            rider2.yaw, 70.0,
            "absolute turn keeps the rider's angle to the vehicle"
        );
        // Relative turn (~10 on the vehicle): the transition carries the
        // 10-degree delta and the rider adds it to its own angle (70 -> 80).
        game.teleport_to_in_level(
            Target::Mob(50),
            [10.0, 64.0, 10.0],
            Some([50.0, 0.0]),
            [false; 3],
            true,
            false,
        );
        let rider2 = game.mobs.iter().find(|m| m.id == 51).unwrap();
        assert_eq!(
            rider2.yaw, 80.0,
            "relative turn shifts the rider by the delta"
        );
        // `facing` (turn_riders = false) leaves the rider's angle alone.
        game.teleport_to_in_level(
            Target::Mob(50),
            [10.0, 64.0, 10.0],
            Some([0.0, 0.0]),
            [false; 3],
            false,
            false,
        );
        let rider2 = game.mobs.iter().find(|m| m.id == 51).unwrap();
        assert_eq!(
            rider2.yaw, 80.0,
            "a vehicle turned by `facing` leaves its rider"
        );
    });
}

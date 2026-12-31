use super::*;
use crate::game::{commands::Target, native_entity_refs::tests::with_game};
use horizon_core::nbt::Tag;

fn pig(uuid: i32, children: Vec<Tag>) -> Tag {
    Tag::compound([
        ("id", Tag::String("minecraft:pig".into())),
        ("UUID", Tag::IntArray(vec![0, 2175, 0, uuid])),
        (
            "Pos",
            Tag::List(vec![
                Tag::Double(8.0f64.to_bits()),
                Tag::Double(64.0f64.to_bits()),
                Tag::Double(8.0f64.to_bits()),
            ]),
        ),
        ("Passengers", Tag::List(children)),
    ])
}

#[test]
#[ignore = "daily"]
fn general_rider_blocks_cart_pickup_and_player_interaction_until_ejected() {
    crate::game::general::save_load_tests::with_types(|game| {
        game.options.dedicated = Some(Vec::new());
        let cart = 5000;
        game.carts.push(Minecart::new(
            cart,
            CartKind::Rideable,
            Vec3::new(8.0, 64.0, 8.0),
        ));
        let candidate = game.load_mob(pig(3, vec![]), None).unwrap();
        let slot = crate::game::general::general_type_catalog()
            .slot("mymod:robot")
            .unwrap();
        let rider = game
            .spawn_fresh_general_row(slot, [8.0, 64.0, 8.0], [0.0; 3], [0.0; 2])
            .unwrap();
        assert!(game.start_riding_target(Target::General(rider), Target::Cart(cart), false));
        game.carts
            .update(0, |c| c.velocity = Vec3::new(0.2, 0.0, 0.0));
        game.pickup_from_cart(0, &mut CartIndex::default());
        assert_eq!(game.mob_object(candidate).unwrap().extra.mount, None);
        assert!(!game.interact_cart(Some(InteractTarget {
            id: cart as i32,
            location: [0.0; 3]
        })));
        assert_eq!(game.riding, None);
        let mut active = game.carts[0].clone();
        game.activate_cart(&mut active, true);
        assert_eq!(game.general_row(rider).unwrap().mount, None);
        game.pickup_from_cart(0, &mut CartIndex::default());
        assert_eq!(game.mob_object(candidate).unwrap().extra.mount, Some(cart));
    });
}

#[test]
#[ignore = "daily"]
fn rejected_cart_passenger_occupies_capacity_physics_pickup_and_interaction() {
    with_game(|game| {
        game.world.chunks.insert(
            (0, 0),
            std::sync::Arc::new(horizon_client::chunk::Chunk::empty(0, 0)),
        );
        let cart = 5000;
        game.carts.push(Minecart::new(
            cart,
            CartKind::Rideable,
            Vec3::new(8.0, 64.0, 8.0),
        ));
        game.load_mob(pig(1, vec![]), None).unwrap();
        let ghost = game
            .load_mob(pig(1, vec![pig(2, vec![])]), Some(cart))
            .unwrap();
        assert!(game.persist.off_level.contains_key(&ghost));
        let candidate = game.load_mob(pig(3, vec![]), None).unwrap();
        assert!(game.cart_is_vehicle(cart));
        let mut copy = game.carts[0].clone();
        copy.velocity = Vec3::new(1.0, 0.0, 0.0);
        assert_eq!(
            game.natural_slowdown(&mut copy, game.cart_is_vehicle(cart), 0.96)
                .x,
            0.997
        );
        assert!(!game.start_riding_target(Target::Mob(candidate), Target::Cart(cart), false));
        game.carts
            .update(0, |c| c.velocity = Vec3::new(0.2, 0.0, 0.0));
        game.pickup_from_cart(0, &mut CartIndex::default());
        assert_eq!(game.mob_object(candidate).unwrap().extra.mount, None);
        assert!(!game.interact_cart(Some(InteractTarget {
            id: cart as i32,
            location: [0.0; 3]
        })));
        assert_eq!(game.riding, None);
        let mut camel = pig(4, vec![]);
        if let Tag::Compound(c) = &mut camel {
            c.insert("id".into(), Tag::String("minecraft:camel".into()));
        }
        let camel = game.load_mob(camel, None).unwrap();
        game.load_mob(pig(1, vec![]), Some(camel)).unwrap();
        game.load_mob(pig(1, vec![]), Some(camel)).unwrap();
        game.load_mob(pig(1, vec![]), Some(camel)).unwrap();
        assert_eq!(game.seated_passengers(camel).len(), 3);
        assert!(!game.start_riding_target(Target::Mob(candidate), Target::Mob(camel), false));
        let mut active = game.carts[0].clone();
        active.position = Vec3::new(40.0, 70.0, 40.0);
        active.yaw = 90.0;
        active.flipped = true;
        game.activate_cart(&mut active, true);
        let rider = game.mob_object(ghost).unwrap();
        assert_eq!(rider.extra.mount, None);
        assert_eq!(rider.position, Vec3::new(40.0, 70.0 + HEIGHT, 40.0));
        assert_eq!(rider.previous, rider.position);
        let leaf = game.mob_passenger_ids(ghost)[0];
        assert_eq!(game.mob_object(leaf).unwrap().position.x, 40.0);
        assert!(game.mob_object(leaf).unwrap().position.y >= 70.0);
        assert_eq!(game.carts[0].position, Vec3::new(8.0, 64.0, 8.0));
    });
}

#[test]
#[ignore = "daily"]
fn cart_destruction_ejects_rejected_rider_and_snaps_frozen_descendant() {
    with_game(|game| {
        game.world.chunks.insert(
            (0, 0),
            std::sync::Arc::new(horizon_client::chunk::Chunk::empty(0, 0)),
        );
        game.carts.push(Minecart::new(
            5000,
            CartKind::Rideable,
            Vec3::new(8.0, 70.0, 8.0),
        ));
        game.load_mob(pig(1, vec![]), None).unwrap();
        let ghost = game
            .load_mob(pig(1, vec![pig(2, vec![])]), Some(5000))
            .unwrap();
        let leaf = game.mob_passenger_ids(ghost)[0];
        assert!(game.mobs_below_off_level().contains(&leaf));
        game.eject_cart_mobs(0);
        let rider = game.mob_object(ghost).unwrap();
        assert_eq!(rider.extra.mount, None);
        assert!(!rider.extra.passenger);
        assert_eq!(rider.position.y, 70.0);
        assert_eq!(rider.position, rider.previous);
        assert_eq!(game.mob_object(leaf).unwrap().extra.mount, Some(ghost));
        assert!(game.mob_object(leaf).unwrap().position.y >= 70.0);
    });
}

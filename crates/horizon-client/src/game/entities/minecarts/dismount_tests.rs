//! Where a player gets out of a cart (`AbstractMinecart.getDismountLocationForPassenger`).
use super::*;
use crate::game::native_entity_refs::tests::{bind_local_player, with_game};
use horizon_client::{chunk::Chunk, motion::PlayerMotion};

/// Ride a cart at `cart` facing south (`getMotionDirection`, so its right is
/// west, x − 1) in a 3×3 column of stone at y 63 with `blocks` set, press
/// Shift, and say where the player stands and in which pose.
fn dismount(game: &mut Game<'_>, cart: Vec3, blocks: &[([i32; 3], BlockStateId)]) -> (Vec3, Pose) {
    let registry = &game.pack.assets.registry;
    let (air, stone) = (
        registry.default_state("minecraft:air").unwrap(),
        registry.default_state("minecraft:stone").unwrap(),
    );
    for x in -1..=1 {
        for z in -1..=1 {
            for y in 62..=68 {
                game.world
                    .set(x, y, z, if y == 63 { stone } else { air })
                    .unwrap();
            }
        }
    }
    for &([x, y, z], state) in blocks {
        game.world.set(x, y, z, state).unwrap();
    }
    game.player = Some(PlayerMotion::new(game.motion, cart).unwrap());
    bind_local_player(game, 70, 70);
    let mut minecart = Minecart::new(71, CartKind::Rideable, cart);
    minecart.yaw = 270.0;
    game.carts.clear();
    game.carts.push(minecart);
    game.riding = Some(71);
    game.dismount_cart(0);
    assert_eq!(game.riding, None);
    let player = game.player.as_ref().unwrap();
    (player.position, player.pose)
}

#[test]
#[ignore = "daily"]
fn a_player_leaves_a_cart_by_floor_heights_and_the_box_of_each_pose() {
    with_game(|game| {
        for (cx, cz) in [(-1, -1), (-1, 0), (0, -1), (0, 0)] {
            game.world
                .chunks
                .insert((cx, cz), Arc::new(Chunk::empty(cx, cz)));
        }
        game.options.dedicated = Some(Vec::new());
        let registry = &game.pack.assets.registry.clone();
        let slab = |half| {
            registry
                .id_by_properties(
                    "minecraft:smooth_stone_slab",
                    &[("type", half), ("waterlogged", "false")],
                )
                .unwrap()
        };
        let water = registry.default_state("minecraft:water").unwrap();
        let stone = registry.default_state("minecraft:stone").unwrap();
        let seat = Vec3::new(0.5, 64.0625, 0.5);
        let beside = [
            (-1, -1),
            (-1, 0),
            (-1, 1),
            (0, -1),
            (0, 1),
            (1, -1),
            (1, 0),
            (1, 1),
        ];

        // Water beside the cart holds no block collision: the player gets out into it.
        let (at, pose) = dismount(game, seat, &[([-1, 64, 0], water), ([1, 64, 0], water)]);
        assert_eq!((at, pose), (Vec3::new(-0.5, 64.0, 0.5), Pose::Standing));

        // A bottom slab beside the cart: on top of it, not inside it.
        let (at, _) = dismount(game, seat, &[([-1, 64, 0], slab("bottom"))]);
        assert_eq!(at, Vec3::new(-0.5, 64.5, 0.5));

        // A ceiling 1.5 blocks up all round: no room standing, so the player
        // crouches beside the cart.
        let ceiling: Vec<_> = beside
            .iter()
            .map(|&(x, z)| ([x, 65, z], slab("top")))
            .collect();
        let (at, pose) = dismount(game, seat, &ceiling);
        assert_eq!((at, pose), (Vec3::new(-0.5, 64.0, 0.5), Pose::Crouching));

        // Walled in, with a top slab two blocks over the cart: on top of the
        // cart, crouching, since standing would reach into the slab.
        let mut walled: Vec<_> = beside
            .iter()
            .flat_map(|&(x, z)| [([x, 64, z], stone), ([x, 65, z], stone)])
            .collect();
        walled.push(([0, 66, 0], slab("top")));
        let (at, pose) = dismount(game, seat, &walled);
        assert_eq!(
            (at, pose),
            (Vec3::new(0.5, 64.0625 + HEIGHT, 0.5), Pose::Crouching)
        );
    });
}

/// A mob walled in by its cart gets out on top of it, in the standing pose
/// when that fits under the ceiling there — and in its own pose when it
/// does not (`AbstractMinecart`'s fallback poses a mob only ever standing).
#[test]
#[ignore = "daily"]
fn a_mob_walled_in_by_a_cart_gets_out_on_top_in_the_pose_that_fits() {
    use horizon_client::mobs::{Mob, sync};
    with_game(|game| {
        for (cx, cz) in [(-1, -1), (-1, 0), (0, -1), (0, 0)] {
            game.world
                .chunks
                .insert((cx, cz), Arc::new(Chunk::empty(cx, cz)));
        }
        let registry = &game.pack.assets.registry;
        let (air, stone) = (
            registry.default_state("minecraft:air").unwrap(),
            registry.default_state("minecraft:stone").unwrap(),
        );
        for x in -1..=1 {
            for z in -1..=1 {
                for y in 62..=68 {
                    game.world
                        .set(x, y, z, if y == 63 { stone } else { air })
                        .unwrap();
                }
            }
        }
        // Stone all round the cart at sitting height and above: no cell
        // beside it fits the cat.
        for x in -1..=1 {
            for z in -1..=1 {
                if x != 0 || z != 0 {
                    game.world.set(x, 64, z, stone).unwrap();
                    game.world.set(x, 65, z, stone).unwrap();
                }
            }
        }
        let seat = Vec3::new(0.5, 64.0625, 0.5);
        let mut cart = Minecart::new(71, CartKind::Rideable, seat);
        cart.yaw = 270.0;
        game.carts.clear();
        game.carts.push(cart);
        let kind = game.res.mob_types().get("minecraft:cat").unwrap().clone();
        let mut cat = Mob::new(72, kind, seat, 0.0);
        cat.extra.mount = Some(71);
        cat.extra.pose = sync::SITTING;
        game.mobs.push(cat);
        game.dismount_mob(72);
        let top = Vec3::new(0.5, 64.0625 + HEIGHT, 0.5);
        let cat = game.mobs.iter().find(|m| m.id == 72).unwrap();
        assert_eq!(cat.position, top, "on top of the cart");
        assert_eq!(sync::pose_id(cat), sync::STANDING, "standing fits above");

        // A stone over the cart: standing reaches into it, so the cat keeps
        // its sitting pose on top.
        let cat = game.mobs.iter_mut().find(|m| m.id == 72).unwrap();
        cat.extra.mount = Some(71);
        cat.extra.pose = sync::SITTING;
        game.world.set(0, 65, 0, stone).unwrap();
        game.dismount_mob(72);
        let cat = game.mobs.iter().find(|m| m.id == 72).unwrap();
        assert_eq!(cat.position, top, "still on top of the cart");
        assert_eq!(sync::pose_id(cat), sync::SITTING, "no pose fits above");
    });
}

/// The walled-in cart above at a fractional position: the shulker's on-top
/// spot is centred on its block (`Shulker.setPos` after `removePassenger`),
/// while a pig keeps the raw point on top of the cart.
#[test]
#[ignore = "daily"]
fn a_shulker_walled_in_by_a_cart_lands_on_the_block_centre_on_top() {
    use horizon_client::mobs::Mob;
    with_game(|game| {
        for (cx, cz) in [(-1, -1), (-1, 0), (0, -1), (0, 0)] {
            game.world
                .chunks
                .insert((cx, cz), Arc::new(Chunk::empty(cx, cz)));
        }
        let registry = &game.pack.assets.registry;
        let (air, stone) = (
            registry.default_state("minecraft:air").unwrap(),
            registry.default_state("minecraft:stone").unwrap(),
        );
        for x in -1..=1 {
            for z in -1..=1 {
                for y in 62..=68 {
                    game.world
                        .set(x, y, z, if y == 63 { stone } else { air })
                        .unwrap();
                }
            }
        }
        for x in -1..=1 {
            for z in -1..=1 {
                if x != 0 || z != 0 {
                    game.world.set(x, 64, z, stone).unwrap();
                    game.world.set(x, 65, z, stone).unwrap();
                }
            }
        }
        let seat = Vec3::new(0.3, 64.0625, 0.7);
        let mut cart = Minecart::new(71, CartKind::Rideable, seat);
        cart.yaw = 270.0;
        game.carts.clear();
        game.carts.push(cart);
        let top = Vec3::new(0.3, 64.0625 + HEIGHT, 0.7);
        for (id, kind_id, expected) in [
            (72, "minecraft:shulker", Vec3::new(0.5, 65.0, 0.5)),
            (73, "minecraft:pig", top),
        ] {
            let kind = game.res.mob_types().get(kind_id).unwrap().clone();
            let mut rider = Mob::new(id, kind, seat, 0.0);
            rider.extra.mount = Some(71);
            game.mobs.push(rider);
            game.dismount_mob(id);
            let rider = game.mobs.iter().find(|m| m.id == id).unwrap();
            assert_eq!(rider.position, expected, "{kind_id} off the cart");
            assert_eq!(rider.extra.mount, None);
        }
    });
}

/// A horse walled in on both sides lets its rider out at its own feet
/// (`AbstractHorse`'s fallback): fractional, so a shulker centres on its
/// block there instead of keeping the horse's raw point.
#[test]
#[ignore = "daily"]
fn a_shulker_getting_off_a_walled_in_horse_lands_on_the_block_centre() {
    use horizon_client::mobs::Mob;
    with_game(|game| {
        for (cx, cz) in [(-1, -1), (-1, 0), (0, -1), (0, 0)] {
            game.world
                .chunks
                .insert((cx, cz), Arc::new(Chunk::empty(cx, cz)));
        }
        let stone = game
            .pack
            .assets
            .registry
            .default_state("minecraft:stone")
            .unwrap();
        for x in [7, 9] {
            for y in 64..=67 {
                game.world.set(x, y, 8, stone).unwrap();
            }
        }
        let at = Vec3::new(8.3, 64.2, 8.7);
        let horse = game.res.mob_types().get("minecraft:horse").unwrap().clone();
        game.mobs.push(Mob::new(71, horse, at, 0.0));
        let shulker = game
            .res
            .mob_types()
            .get("minecraft:shulker")
            .unwrap()
            .clone();
        let mut rider = Mob::new(72, shulker, at, 0.0);
        rider.extra.mount = Some(71);
        game.mobs.push(rider);
        game.dismount_mob(72);
        let rider = game.mobs.iter().find(|m| m.id == 72).unwrap();
        assert_eq!(rider.position, Vec3::new(8.5, 64.0, 8.5));
        assert_eq!(rider.extra.mount, None);
    });
}

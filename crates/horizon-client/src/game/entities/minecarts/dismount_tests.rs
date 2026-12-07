//! Where a player gets out of a cart (`AbstractMinecart.getDismountLocationForPassenger`).
use super::*;
use crate::game::native_entity_refs::tests::{bind_local_player, with_game};
use horizon_client::{chunk::Chunk, motion::PlayerMotion};

/// Ride a cart at `cart` facing south (`getMotionDirection`, so its right is
/// west, x − 1) in a 3×3 column of stone at y 63 with `blocks` set, press
/// Shift, and say where the player stands and in which pose.
fn dismount(game: &mut Game<'_>, cart: Vec3, blocks: &[([i32; 3], BlockStateId)]) -> (Vec3, Pose) {
    let registry = game.pack.assets.registry;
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
        let registry = game.pack.assets.registry;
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

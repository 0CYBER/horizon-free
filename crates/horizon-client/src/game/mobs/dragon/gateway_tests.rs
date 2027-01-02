//! `EnderDragonFight.setDragonKilled` → `spawnNewGateway`: the only place vanilla puts an End
//! gateway. Nothing rebuilds one that is later removed (#20802).
use crate::game::Dim;
use horizon_client::chunk::Chunk;
use std::sync::Arc;

#[test]
#[ignore = "daily"]
fn a_gateway_waits_for_its_chunks_and_a_removed_one_stays_removed() {
    super::super::native_entity_refs::tests::with_game(|game| {
        game.options.dedicated = Some(Vec::new());
        game.dim = Dim::End;
        // The centre of the main island, lit; the gateway ring, 96 blocks out, not loaded.
        for (x, z) in [(-1, -1), (-1, 0), (0, -1), (0, 0)] {
            game.streaming
                .insert_remote(&mut game.world, Chunk::empty(x, z));
        }
        game.load_fight();
        game.fight.players = true;
        let registry = &game.pack.assets.registry;
        let gateway = registry.default_state("minecraft:end_gateway").unwrap();
        let air = registry.default_state("minecraft:air").unwrap();

        game.dragon_killed();
        assert_eq!(game.end.pending_gateways.len(), 1);
        let pos = game.end.pending_gateways[0];
        assert_eq!(pos[1], 75);
        let radius = f64::from(pos[0]).hypot(f64::from(pos[2]));
        assert!((94.0..=97.0).contains(&radius), "on the ring: {pos:?}");

        // Its chunks load: the pending gateway is placed, once.
        for cz in (pos[2] - 1) >> 4..=(pos[2] + 1) >> 4 {
            for cx in (pos[0] - 1) >> 4..=(pos[0] + 1) >> 4 {
                game.world
                    .chunks
                    .insert((cx, cz), Arc::new(Chunk::empty(cx, cz)));
            }
        }
        game.ensure_exit_portal().unwrap();
        game.tick_pending_gateways().unwrap();
        assert_eq!(game.world.block(pos[0], pos[1], pos[2]), gateway);
        assert!(game.end.pending_gateways.is_empty());

        // `/fill` air over it: vanilla never places it again.
        for y in -2..=2 {
            for z in -1..=1 {
                for x in -1..=1 {
                    game.world
                        .set(pos[0] + x, pos[1] + y, pos[2] + z, air)
                        .unwrap();
                }
            }
        }
        for _ in 0..3 {
            game.ensure_exit_portal().unwrap();
            game.tick_pending_gateways().unwrap();
        }
        assert_eq!(game.world.block(pos[0], pos[1], pos[2]), air);
        assert_eq!(game.world.block(pos[0], pos[1] + 2, pos[2]), air);
    });
}

/// `EnderDragonFight.spawnExitPortal` without a known place: the top block of
/// MOTION_BLOCKING_NO_LEAVES, which counts a bottom slab.
#[test]
#[ignore = "daily"]
fn a_won_fight_places_and_remembers_its_portal_at_the_heightmaps_top() {
    super::super::native_entity_refs::tests::with_game(|game| {
        let world = tempfile::tempdir().unwrap();
        game.world_root = world.path().to_path_buf();
        game.options.dedicated = Some(Vec::new());
        game.dim = Dim::End;
        for (x, z) in [(-1, -1), (-1, 0), (0, -1), (0, 0)] {
            game.streaming
                .insert_remote(&mut game.world, Chunk::empty(x, z));
        }
        game.load_fight();
        assert_eq!(game.exit_portal(), None);
        for (y, name) in [
            (60, "minecraft:end_stone"),
            (80, "minecraft:smooth_stone_slab"),
            (90, "minecraft:oak_leaves"),
        ] {
            let state = game.pack.assets.registry.default_state(name).unwrap();
            game.world.set(0, y, 0, state).unwrap();
        }
        game.dragon_killed();
        assert_eq!(game.exit_portal(), Some([0, 80, 0]));
        let portal = game.world.block(1, 80, 0);
        let name = &game.res.facts().get(portal).name;
        assert_eq!(&**name, "minecraft:end_portal");
    });
}

/// `EndPodiumFeature.dropPreviousAndSetBlock`: the active podium drops the blocks that its
/// portal, air and end stone replace, the torches of the podium before it included; its bedrock
/// and the inactive podium drop nothing.
#[test]
#[ignore = "daily"]
fn a_lit_exit_portal_drops_the_blocks_it_replaces() {
    use horizon_client::{containers::BlockEntity, items::ItemStack};
    super::super::native_entity_refs::tests::with_game(|game| {
        game.options.dedicated = Some(Vec::new());
        game.dim = Dim::End;
        for (x, z) in [(-1, -1), (-1, 0), (0, -1), (0, 0)] {
            game.world
                .chunks
                .insert((x, z), Arc::new(Chunk::empty(x, z)));
        }
        let fill = |game: &mut crate::game::Game<'_>| {
            for ([x, y, z], name) in [
                ([1, 62, 1], "minecraft:oak_planks"), // above the portal: air
                ([3, 60, 0], "minecraft:white_wool"), // below the rim: end stone
                ([3, 61, 0], "minecraft:dirt"),       // the rim: bedrock
            ] {
                let state = game.pack.assets.registry.default_state(name).unwrap();
                game.world.set(x, y, z, state).unwrap();
            }
            game.dropped.clear();
        };
        let dropped = |game: &crate::game::Game<'_>| {
            let mut items: Vec<_> = game
                .dropped
                .iter()
                .map(|d| (d.stack.item.to_string(), d.stack.count))
                .collect();
            items.sort();
            items
        };
        let origin = [0, 61, 0];

        fill(game);
        game.place_podium(origin, false).unwrap();
        assert!(dropped(game).is_empty());

        // A filled shulker box where the portal goes.
        fill(game);
        let registry = &game.pack.assets.registry;
        let shulker = registry.default_state("minecraft:shulker_box").unwrap();
        game.world.set(1, 61, 0, shulker).unwrap();
        let mut slots = vec![None; 27];
        slots[0] = Some(ItemStack::new("minecraft:diamond", 5));
        game.world
            .block_entities
            .insert((1, 61, 0), BlockEntity::Chest(slots));
        game.place_podium(origin, true).unwrap();
        assert_eq!(
            dropped(game),
            [
                ("minecraft:oak_planks".to_owned(), 1),
                ("minecraft:shulker_box".to_owned(), 1),
                ("minecraft:torch".to_owned(), 1),
                ("minecraft:torch".to_owned(), 1),
                ("minecraft:torch".to_owned(), 1),
                ("minecraft:torch".to_owned(), 1),
                ("minecraft:white_wool".to_owned(), 1),
            ]
        );
        let kept: u32 = game
            .dropped
            .iter()
            .filter_map(|d| d.stack.data())
            .flat_map(|data| data.container.iter())
            .map(|(_, stack)| stack.count)
            .sum();
        assert_eq!(kept, 5, "the box keeps its contents");
        assert_eq!(&*game.block_name([1, 61, 0]), "minecraft:end_portal");
        assert_eq!(&*game.block_name([3, 60, 0]), "minecraft:end_stone");
        assert_eq!(&*game.block_name([1, 62, 1]), "minecraft:air");
        assert_eq!(&*game.block_name([3, 61, 0]), "minecraft:bedrock");
    });
}

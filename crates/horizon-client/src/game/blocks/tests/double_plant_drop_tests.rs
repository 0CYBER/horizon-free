//! `tall_grass` and `large_fern` drop once however they break: each pool of their loot tables
//! asks for the other half one block up or down, and `DoublePlantBlock.playerWillDestroy`
//! drops a player's break before the removal (#27322).
use crate::game::{Game, native_entity_refs::tests::with_game};
use horizon_client::{
    chunk::Chunk,
    items::{ItemStack, Items},
    motion::PlayerMotion,
};
use horizon_core::{
    geometry::Vec3,
    position::{BlockPos, ChunkPos},
};
use std::sync::Arc;

const LOWER: [i32; 3] = [5, 64, 5];
const UPPER: [i32; 3] = [5, 65, 5];

/// The real tables with the seeds' 1 in 8 chance made certain, so a drop counts.
fn certain_seeds(game: &Game<'_>) -> Arc<Items> {
    let root = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
    let files = ["tall_grass", "large_fern"].map(|block| {
        let path = root.join(format!("data/minecraft/loot_table/blocks/{block}.json"));
        let table: serde_json::Value =
            serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
        let text = table.to_string();
        assert_eq!(text.matches("0.125").count(), 2, "{text}");
        (
            format!("loot_table/minecraft:blocks/{block}"),
            vec![text.replace("0.125", "1.0").into_bytes()],
        )
    });
    Arc::new(
        Items::load(
            &root,
            &game.pack.assets.registry,
            game.res.facts(),
            &horizon_world::loot::PackOverlay {
                files: &files,
                conditions: &horizon_world::conditions::LoadConditions::default(),
                hidden: &[],
            },
            game.res.item_defaults(),
        )
        .unwrap(),
    )
}

/// Stand `plant` on dirt, run `break_it` and return what dropped, by item.
#[track_caller]
fn drops(
    game: &mut Game<'_>,
    plant: &str,
    break_it: impl FnOnce(&mut Game<'_>),
) -> Vec<(String, u32)> {
    // Wide enough that water beside the plant finds no hole to run to instead.
    game.run_command("fill -2 63 -1 11 63 12 dirt strict");
    assert!(game.run_command(&format!("setblock 5 64 5 {plant}[half=lower] strict")));
    assert!(game.run_command(&format!("setblock 5 65 5 {plant}[half=upper] strict")));
    game.dropped.clear();
    break_it(game);
    game.process_level_events().unwrap();
    for y in [64, 65] {
        let left = format!("execute if block 5 {y} 5 {plant}");
        assert!(!game.run_command(&left), "{plant} still stands at {y}");
    }
    let mut out: Vec<(String, u32)> = Vec::new();
    for drop in game.dropped.iter() {
        let item = drop.stack.item.to_string();
        match out.iter_mut().find(|(have, _)| *have == item) {
            Some((_, count)) => *count += drop.stack.count,
            None => out.push((item, drop.stack.count)),
        }
    }
    out.retain(|(item, _)| item != "minecraft:dirt");
    out
}

#[test]
#[ignore = "daily"]
fn a_double_plant_drops_once_on_every_way_to_break_it() {
    with_game(|game| {
        game.options.dedicated = Some(Vec::new());
        game.build_registries();
        game.set_allow_commands(true);
        for x in -1..2 {
            for z in -1..2 {
                let mut chunk = Chunk::empty(x, z);
                chunk.lit = true;
                game.world.chunks.insert((x, z), Arc::new(chunk));
                game.block_ticks
                    .add_empty_chunk(ChunkPos::new(x, z))
                    .unwrap();
            }
        }
        game.settings.simulation_distance = 4;
        game.settings.render_distance = 8;
        game.player = Some(PlayerMotion::new(game.motion, Vec3::new(4.5, 64.0, 4.5)).unwrap());
        game.update_chunk_tickets();
        assert!(game.run_command("gamerule block_explosion_drop_decay false"));
        assert!(game.run_command("gamerule mob_explosion_drop_decay false"));
        let items: &'static Arc<Items> = Box::leak(Box::new(certain_seeds(game)));
        game.server_items = Some(items.clone());

        for (plant, sheared) in [
            ("minecraft:tall_grass", "minecraft:short_grass"),
            ("minecraft:large_fern", "minecraft:fern"),
        ] {
            let seeds = [("minecraft:wheat_seeds".to_owned(), 1)];
            for half in [LOWER, UPPER] {
                let case = format!("{plant} broken at {half:?}");
                game.creative = false;
                game.inventory[game.selected] = None;
                let by_hand = drops(game, plant, |g| g.break_block(half).unwrap());
                assert_eq!(by_hand, seeds, "{case} by hand");

                game.inventory[game.selected] = Some(ItemStack::new("minecraft:shears", 1));
                let by_shears = drops(game, plant, |g| g.break_block(half).unwrap());
                assert_eq!(by_shears, [(sheared.to_owned(), 2)], "{case} with shears");

                game.creative = true;
                let creative = drops(game, plant, |g| g.break_block(half).unwrap());
                assert_eq!(creative, [], "{case} in creative");

                let [x, y, z] = half;
                let command = format!("setblock {x} {y} {z} air destroy");
                let destroyed = drops(game, plant, |g| assert!(g.run_command(&command)));
                assert_eq!(destroyed, seeds, "{case} by /setblock destroy");
            }
            let unsupported = drops(game, plant, |g| {
                assert!(g.run_command("setblock 5 63 5 air"));
            });
            assert_eq!(unsupported, seeds, "{plant} without its support");

            let blown_up = drops(game, plant, |g| {
                let center = [5.5, 65.0, 5.5];
                g.explode(None, center, 2.0, Default::default()).unwrap();
            });
            assert_eq!(blown_up, seeds, "{plant} blown up");

            let washed_away = drops(game, plant, |g| {
                assert!(g.run_command("setblock 4 64 5 water strict"));
                let source = BlockPos::new(4, 64, 5);
                g.with_level(|b, level, ticks| b.scheduled_fluid_tick(level, ticks, source));
            });
            assert_eq!(washed_away, seeds, "{plant} washed away");
            assert!(game.run_command("fill 3 64 4 6 65 6 air strict"));

            let pushed = drops(game, plant, |g| {
                assert!(g.run_command("setblock 4 64 5 piston[facing=east] strict"));
                assert!(g.run_command("setblock 3 64 5 redstone_block"));
                g.with_level(|b, level, ticks| b.run_block_events(level, ticks));
            });
            assert_eq!(pushed, seeds, "{plant} pushed by a piston");
            assert!(game.run_command("fill 3 64 4 6 65 6 air strict"));
        }
    });
}

//! Added after baseline: source-backed slots and preservation, not new runtime breadth.
use super::Game;
use horizon_client::{chunk::Chunk, entities::ArmorStand, items::ItemStack};
use horizon_core::position::BlockPos;
use std::sync::Arc;

fn stack<'g>(game: &'g Game<'_>, id: u32, slot: usize) -> &'g ItemStack {
    game.armor_stands
        .iter()
        .find(|a| a.id == id)
        .unwrap()
        .equipment[slot]
        .as_ref()
        .unwrap()
}
fn has_target(stack: &ItemStack) -> bool {
    stack
        .data()
        .unwrap()
        .other("minecraft:lodestone_tracker")
        .unwrap()
        .get("target")
        .is_some()
}
fn item(id: &str, tracker: &str, marker: usize, count: usize) -> String {
    format!(
        "{{id:\"{id}\",count:{count},components:{{\"minecraft:lodestone_tracker\":{{{tracker}}},\"minecraft:custom_data\":{{marker:{marker}}}}}}}"
    )
}

#[test]
#[ignore = "daily"]
fn postbaseline_six_slots_noncompass_guard_and_dimension_preservation() {
    let mut resources = None;
    let mut game = crate::game::game_tests::tests::server_game(&mut resources);
    game.build_registries();
    game.set_allow_commands(true);
    game.block_ticks
        .add_empty_chunk(BlockPos::new(0, 0, 0).chunk())
        .unwrap();
    assert!(game.run_command("forceload add 0 0"));
    assert!(game.run_command("fill 0 199 0 15 199 15 stone"));
    assert!(game.run_command("setblock 12 200 12 lodestone"));
    let tracked = "target:{dimension:\"minecraft:overworld\",pos:[I;12,200,12]},tracked:true";
    let slots = ArmorStand::SLOTS
        .iter()
        .enumerate()
        .map(|(slot, key)| format!("{key}:{}", item("minecraft:compass", tracked, slot, 1)))
        .collect::<Vec<_>>()
        .join(",");
    assert!(game.run_command(&format!("summon armor_stand 4.5 200.0 4.5 {{UUID:[I;42321,0,0,100],Health:20f,NoGravity:1b,equipment:{{{slots}}}}}")));
    let mixed = format!(
        "mainhand:{},offhand:{},head:{},feet:{}",
        item("minecraft:stone", tracked, 66, 3),
        item(
            "minecraft:compass",
            "target:{dimension:\"minecraft:the_nether\",pos:[I;12,200,12]},tracked:true",
            77,
            1
        ),
        item(
            "minecraft:compass",
            "target:{dimension:\"minecraft:overworld\",pos:[I;12,200,12]},tracked:false",
            88,
            1
        ),
        item("minecraft:compass", "tracked:true", 99, 1)
    );
    assert!(game.run_command(&format!("summon armor_stand 8.5 200.0 8.5 {{UUID:[I;42321,0,0,101],Health:20f,NoGravity:1b,equipment:{{{mixed}}}}}")));
    game.world
        .chunks
        .insert((4, 4), Arc::new(Chunk::empty(4, 4)));
    game.block_ticks
        .add_empty_chunk(BlockPos::new(64, 0, 64).chunk())
        .unwrap();
    game.load_ticking_neighbourhood(0, 0);
    assert!(game.run_command("fill 64 199 64 79 199 79 stone"));
    assert!(game.run_command(&format!("summon armor_stand 65.5 200.0 65.5 {{UUID:[I;42321,0,0,102],Health:20f,NoGravity:1b,equipment:{{mainhand:{}}}}}",item("minecraft:compass",tracked,100,1))));
    let id = |n| {
        game.armor_stands
            .iter()
            .find(|a| game.persist.uuid_of(a.id) == Some([42321, 0, 0, n]))
            .unwrap()
            .id
    };
    let (all, mixed, inactive) = (id(100), id(101), id(102));
    // Direct class ticks do not refresh the headless fixture's tickets.
    // Use the existing ticket model: only chunk zero is forced to tick.
    game.tickets.update(Some(crate::ticket_levels::Sources {
        forced: vec![(0, 0)],
        ..Default::default()
    }));
    assert!(game.entity_ticking_area()(4, 4));
    assert!(!game.entity_ticking_area()(65, 65));
    assert!(game.world.loaded(65, 65));
    let before: Vec<_> = (0..6)
        .map(|slot| {
            game.armor_stands
                .iter()
                .find(|a| a.id == mixed)
                .unwrap()
                .equipment[slot]
                .as_ref()
                .map(horizon_items::item_nbt::item_to_nbt)
        })
        .collect();
    assert!(has_target(stack(&game, mixed, 0)));
    assert!(has_target(stack(&game, mixed, 1)));
    assert!(has_target(stack(&game, mixed, 5)));
    assert!(!has_target(stack(&game, mixed, 2)));
    assert!(has_target(stack(&game, inactive, 0)));
    for slot in 0..6 {
        assert!(has_target(stack(&game, all, slot)));
    }
    let dimension = game.dim;
    let chunks: std::collections::HashSet<_> = game.world.chunks.keys().copied().collect();
    assert!(game.run_command("setblock 12 200 12 air"));
    game.world.game_time += 1;
    game.tick_armor_stands().unwrap();
    assert!(
        !game
            .armor_stands
            .iter()
            .find(|a| a.id == all)
            .unwrap()
            .first_tick,
        "active stand really ticked"
    );
    assert!(
        game.armor_stands
            .iter()
            .find(|a| a.id == inactive)
            .unwrap()
            .first_tick,
        "non-ticking guard unchanged"
    );
    for slot in 0..6 {
        let s = stack(&game, all, slot);
        assert!(!has_target(s), "source-backed equipment slot {slot}");
        assert_eq!(s.count, 1);
        assert_eq!(
            s.data()
                .unwrap()
                .other("minecraft:custom_data")
                .unwrap()
                .get("marker"),
            Some(&horizon_core::nbt::Tag::Int(slot as i32))
        );
    }
    let after: Vec<_> = (0..6)
        .map(|slot| {
            game.armor_stands
                .iter()
                .find(|a| a.id == mixed)
                .unwrap()
                .equipment[slot]
                .as_ref()
                .map(horizon_items::item_nbt::item_to_nbt)
        })
        .collect();
    assert_eq!(
        before, after,
        "actual non-compass/untracked/other-dimension/targetless stacks preserved"
    );
    assert!(has_target(stack(&game, inactive, 0)));
    assert_eq!(game.dim, dimension);
    assert_eq!(
        game.world
            .chunks
            .keys()
            .copied()
            .collect::<std::collections::HashSet<_>>(),
        chunks
    );
}

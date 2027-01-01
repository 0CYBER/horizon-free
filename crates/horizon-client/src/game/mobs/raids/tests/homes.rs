//! `Raider.RaiderMoveThroughVillageGoal` walks to `PoiTypes.HOME`.
use horizon_client::chunk::Chunk;
use std::sync::Arc;

/// `PoiTypes.BEDS` holds the coloured beds' heads: a straw bed is not a home.
#[test]
#[ignore = "daily"]
fn raiders_look_for_coloured_beds_and_not_straw_beds() {
    let mut resources = None;
    let mut game = Box::new(crate::game::game_tests::tests::server_game(&mut resources));
    game.world
        .chunks
        .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
    let registry = &game.pack.assets.registry;
    for (name, z) in [("minecraft:white_bed", 2), ("minecraft:straw_bed", 5)] {
        let mut state = registry
            .state(registry.default_state(name).unwrap())
            .unwrap()
            .clone();
        for (part, z) in [("head", z), ("foot", z + 1)] {
            state.properties.insert("part".into(), part.into());
            let state = registry.id(&state).unwrap();
            game.world.set(2, 200, z, state).unwrap();
        }
    }
    assert!(game.raid_command_create([8, 200, 8], 1));
    let id = game.raiding.raids.ids()[0];
    game.raiding.raids.get_mut(id).unwrap().started = true;
    let homes = game.raid_homes();
    assert_eq!(**homes[&id], [[2, 200, 2]]);
}

use crate::game::Game;
use horizon_client::{chunk::Chunk, containers::BlockEntity, mobs::Who, sculk::Info};
use horizon_core::position::ChunkPos;
use std::sync::Arc;

fn candidate(game: &Game<'_>) -> Option<Info> {
    let Some(BlockEntity::Sculk(sensor)) = game.world.block_entities.get(&(9, 200, 10)) else {
        panic!("actual sensor must be registered")
    };
    sensor.vibration.selector.current.map(|(info, _)| info)
}

#[test]
#[ignore = "daily"]
fn commands_post_stand_equipment_events_after_its_first_tick() {
    let root = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
    crate::game::resource_load::integrated_test_game!(
        game,
        root,
        std::env::temp_dir().join(format!("horizon-h130-unit-{}", std::process::id()))
    );
    game.build_registries();
    game.set_allow_commands(true);
    let registry = &game.pack.assets.registry;
    let sensor = registry.default_state("minecraft:sculk_sensor").unwrap();
    let mut chunk = Chunk::empty(0, 0);
    chunk.set(9, 200, 10, sensor.0);
    game.world.chunks.insert((0, 0), Arc::new(chunk));
    game.block_ticks
        .add_empty_chunk(ChunkPos::new(0, 0))
        .unwrap();
    assert!(game.run_command("forceload add 0 0"));
    assert!(game.run_command("summon armor_stand 6.5 200 10.5 {UUID:[I;130,0,0,1],NoGravity:1b,attributes:[{id:\"minecraft:movement_speed\",base:0.1d}]}"));
    let id = game.armor_stands[0].id;
    assert_eq!(game.uuid_for(id), [130, 0, 0, 1]);
    assert!(
        game.armor_stands[0].speed_instance,
        "a loaded attribute is not firstTick"
    );
    game.sculk_prepare();
    game.sculk_sync_index();
    assert!(candidate(&game).is_none());
    let prefix = "item replace entity 00000082-0000-0000-0000-000000000001 ";
    for item in ["iron_helmet", "air"] {
        assert!(game.run_command(&format!("{prefix}armor.head with {item}")));
        assert!(candidate(&game).is_none(), "first-tick suppression");
    }
    game.tick_armor_stands().unwrap();
    assert!(
        game.run_command("data merge entity 00000082-0000-0000-0000-000000000001 {ShowArms:1b}")
    );
    for (slot, item, event) in [
        ("armor.head", "iron_helmet", Some("minecraft:equip")),
        ("armor.head", "iron_helmet", None),
        ("armor.head", "air", Some("minecraft:unequip")),
        ("armor.head", "air", None),
        ("weapon.mainhand", "stick", Some("minecraft:unequip")),
    ] {
        let Some(BlockEntity::Sculk(sensor)) = game.world.block_entities.get_mut(&(9, 200, 10))
        else {
            unreachable!()
        };
        sensor.vibration = Default::default();
        assert!(game.run_command(&format!("{prefix}{slot} with {item}")));
        let heard = candidate(&game);
        assert_eq!(heard.map(|info| info.event), event, "{slot} -> {item}");
        if let Some(info) = heard {
            assert_eq!(info.source, Some(Who::Mob(id).into()));
            assert_eq!(info.pos, [6.5, 200.0, 10.5]);
            assert!(info.owner.is_none());
        }
    }
}

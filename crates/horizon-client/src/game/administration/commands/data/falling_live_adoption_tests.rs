use crate::game::{Game, commands::Target};
use horizon_client::chunk::Chunk;
use horizon_core::nbt::Tag;
use horizon_core::{
    geometry::Vec3,
    position::{BlockPos, ChunkPos},
};
use std::sync::Arc;
fn with_game(test: impl FnOnce(&mut Game<'_>)) {
    let root = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
    crate::game::resource_load::integrated_test_game!(
        game,
        root,
        std::path::PathBuf::from(std::env::var_os("HORIZON_HOME").unwrap())
            .join(format!("h098-{:?}", std::thread::current().id()))
    );
    game.build_registries();
    game.set_allow_commands(true);

    game.world
        .chunks
        .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
    game.block_ticks
        .add_empty_chunk(ChunkPos::new(0, 0))
        .unwrap();
    assert!(game.run_command("difficulty normal"));
    if !game.streaming.forced.contains(&(0, 0)) {
        assert!(game.run_command("forceload add 0 0"));
    }
    test(&mut game);
}

#[test]
#[ignore = "daily"]
fn commands_mutate_the_resident_falling_model_without_rejoining() {
    with_game(|game| {
        let uuid = "000003d4-0000-0000-0000-000000000001";
        assert!(game.run_command("summon falling_block 4.5 200 5.5 {UUID:[I;980,0,0,1],BlockState:\"minecraft:gravel\",Time:5,DropItem:1b,NoGravity:1b,Motion:[0d,0d,0d],Tags:[keep],Silent:1b}"));
        assert!(game.run_command(&format!(
            "execute as {uuid} if entity @s[type=falling_block]"
        )));
        let index = game
            .falling
            .iter()
            .position(|f| game.persist.uuid_of(f.id) == Some([980, 0, 0, 1]))
            .unwrap();
        game.falling.update(index, |falling| {
            falling.start_pos = BlockPos::new(9, 201, 11);
            falling.stuck = Vec3::new(0.2, 0.3, 0.4);
            falling.portal.cooldown = 17;
            falling.portal.process = Some(horizon_client::nether_portal::Process {
                entry: BlockPos::new(8, 199, 8),
                time: 7,
                inside: true,
            });
        });
        let before = game.falling[index].clone();
        assert!(before.join.is_joined());
        assert_eq!((before.age, before.drop_item), (5, true));
        let next_id = game.next_entity;
        let clock = game.world.game_time;
        assert!(!game.run_command(&format!("data merge entity {uuid} {{Time:5}}")));
        assert!(
            game.run_command(&format!("data merge entity {uuid} {{Time:12}}")),
            "valid Time update must reach model"
        );
        assert_eq!(game.falling[index].age, 12);
        assert!(game.run_command(&format!("data merge entity {uuid} {{DropItem:0b}}")));
        assert!(!game.falling[index].drop_item);
        let f = &game.falling[index];
        assert_eq!(
            (f.id, f.join, f.start_pos, f.stuck),
            (before.id, before.join, before.start_pos, before.stuck)
        );
        assert_eq!(
            (
                f.position,
                f.previous,
                f.velocity,
                f.rotation,
                f.state,
                f.no_gravity,
                f.damage,
                f.fall_distance
            ),
            (
                before.position,
                before.position,
                before.velocity,
                before.rotation,
                before.state,
                before.no_gravity,
                before.damage,
                before.fall_distance
            )
        );
        assert_eq!(f.portal.cooldown, before.portal.cooldown);
        let (a, b) = (f.portal.process.unwrap(), before.portal.process.unwrap());
        assert_eq!((a.entry, a.time, a.inside), (b.entry, b.time, b.inside));
        assert_eq!(f.saved.as_ref().unwrap().0, [980, 0, 0, 1]);
        assert_eq!(game.persist.uuid_of(f.id), Some([980, 0, 0, 1]));
        let saved = game.command_target_nbt(Target::Falling(f.id)).unwrap();
        assert_eq!(saved.get("Time"), Some(&Tag::Int(12)));
        assert_eq!(saved.get("DropItem"), Some(&Tag::Byte(0)));
        assert_eq!(
            saved.get("BlockState"),
            Some(&Tag::String("minecraft:gravel".into()))
        );
        assert_eq!(
            saved.get("Tags"),
            Some(&Tag::List(vec![Tag::String("keep".into())]))
        );
        assert_eq!(saved.get("Silent"), Some(&Tag::Byte(1)));
        assert_eq!(game.falling.len(), 1);
        assert_eq!(game.next_entity, next_id);
        assert_eq!(game.world.game_time, clock);
    });
}

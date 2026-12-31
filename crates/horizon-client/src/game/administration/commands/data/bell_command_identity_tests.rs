use super::*;
use horizon_client::{chunk::Chunk, motion::PlayerMotion};
use horizon_core::{geometry::Vec3, position::ChunkPos};
use std::sync::Arc;
pub(super) fn with_game(test: impl FnOnce(&mut Game<'_>)) {
    crate::game::native_entity_refs::tests::with_game(|game| {
        game.build_registries();
        game.set_allow_commands(true);

        game.world
            .chunks
            .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        game.block_ticks
            .add_empty_chunk(ChunkPos::new(0, 0))
            .unwrap();
        game.player = Some(PlayerMotion::new(game.motion, Vec3::new(2.5, 200.0, 2.5)).unwrap());
        game.creative = true;
        assert!(game.run_command("forceload add 0 0"));
        assert!(game.run_command("tick freeze"));
        assert!(game.run_command("fill 0 198 0 15 199 15 stone"));
        test(game);
    });
}

#[test]
#[ignore = "daily"]
fn the_players_live_ticks_frozen_is_in_its_command_data() {
    with_game(|game| {
        for (ticks, saved) in [(120, Some(horizon_core::nbt::Tag::Int(120))), (0, None)] {
            game.player.as_mut().unwrap().ticks_frozen = ticks;
            game.sync_level();
            let extra = game.level.player_extra.as_ref().unwrap();
            assert_eq!(extra.get("TicksFrozen"), saved.as_ref(), "ticks={ticks}");
        }
    });
}

#[test]
#[ignore = "daily"]
fn data_get_finds_no_block_entity_in_the_tick_its_block_is_broken() {
    with_game(|game| {
        let pos = [4, 200, 4];
        for block in [
            "sculk_catalyst",
            "creaking_heart",
            "sculk_sensor",
            "calibrated_sculk_sensor",
            "sculk_shrieker",
        ] {
            assert!(game.run_command(&format!("setblock 4 200 4 {block} strict")));
            assert!(
                game.run_command("data get block 4 200 4"),
                "{block}: placed"
            );
            assert!(game.player_break_block(pos).unwrap(), "{block}: broken");
            assert!(
                !game.run_command("data get block 4 200 4"),
                "{block}: broken"
            );
            assert!(game.block_entity_nbt(pos).is_none(), "{block}: saved data");
        }
    });
}

#[test]
#[ignore = "daily"]
fn placed_bell_is_a_real_stored_entity_with_command_metadata() {
    with_game(|game| {
        let clock = game.world.game_time;
        assert!(game.run_command("setblock 8 200 4 chest[facing=north] strict"));
        assert!(game.world.block_entities.contains_key(&(8, 200, 4)));
        assert!(game.run_command("setblock 10 200 4 stone strict"));
        assert!(game.block_entity_nbt([10, 200, 4]).is_none());
        assert!(game.run_command(
            "setblock 4 200 4 bell[facing=north,attachment=floor,powered=false] strict"
        ));
        assert!(game.run_command(
            "execute if block 4 200 4 bell[facing=north,attachment=floor,powered=false]"
        ));
        assert!(game.world.chunks.contains_key(&(0, 0)));
        let entity = game
            .world
            .block_entities
            .get(&(4, 200, 4))
            .expect("actual placed bell stored in collection");
        assert_eq!(entity.id(), "minecraft:bell");
        assert!(entity.fits("minecraft:bell"));
        assert!(!entity.fits("minecraft:chest"));
        for _ in 0..2 {
            let tag = game.block_entity_nbt([4, 200, 4]).unwrap();
            for (key, value) in [
                ("id", Tag::String("minecraft:bell".into())),
                ("x", Tag::Int(4)),
                ("y", Tag::Int(200)),
                ("z", Tag::Int(4)),
            ] {
                assert_eq!(tag.get(key), Some(&value));
            }
            assert!(game.run_command(
                "execute if data block 4 200 4 {id:\"minecraft:bell\",x:4,y:200,z:4}"
            ));
        }
        // No raw input: factory/model and the real common writer supply metadata.
        let fresh = BlockEntity::for_block("minecraft:bell").unwrap();
        let tag = save::block_entity_data((-3, 204, 11), &fresh, "minecraft:bell", None);
        assert_eq!(tag.get("x"), Some(&Tag::Int(-3)));
        assert_eq!(tag.get("y"), Some(&Tag::Int(204)));
        assert_eq!(tag.get("z"), Some(&Tag::Int(11)));
        let (pos, back) = save::decode_block_entity(&tag).unwrap();
        assert_eq!(pos, (-3, 204, 11));
        assert_eq!(back.id(), "minecraft:bell");
        assert!(game.run_command(
            "setblock 4 200 4 bell[facing=east,attachment=floor,powered=false] strict"
        ));
        assert_eq!(
            game.world.block_entities.get(&(4, 200, 4)).unwrap().id(),
            "minecraft:bell"
        );
        assert!(game.run_command("setblock 4 200 4 air strict"));
        assert!(!game.world.block_entities.contains_key(&(4, 200, 4)));
        assert!(game.world.block_entities.contains_key(&(8, 200, 4)));
        assert!(game.run_command(
            "setblock 4 200 4 bell[facing=south,attachment=floor,powered=false] strict"
        ));
        assert_eq!(
            game.world.block_entities.get(&(4, 200, 4)).unwrap().id(),
            "minecraft:bell"
        );
        assert_eq!(game.world.game_time, clock);
    });
}

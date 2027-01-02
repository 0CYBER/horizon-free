//! `/data` on a live ender dragon, end crystal, cushion and ominous item spawner
//! (`EntityDataAccessor.setData`): `Entity.load` on the resident entity.
use super::saved_tag_tests::with_command_game;
use super::*;

const UUID: &str = "00005da7-0000-0000-0000-000000000001";
const INTS: [i32; 4] = [0x5da7, 0, 0, 1];

fn summon(game: &mut Game<'_>, kind: &str, data: &str) -> Target {
    assert!(game.run_command(&format!(
        "summon {kind} 4.5 200 4.5 {{UUID:[I;23975,0,0,1]{data}}}"
    )));
    game.target_with_uuid(INTS).expect("summoned")
}

fn saved(game: &mut Game<'_>, target: Target, key: &str) -> Option<Tag> {
    game.command_target_nbt(target)?.get(key).cloned()
}

#[test]
#[ignore = "daily"]
fn data_merge_loads_over_the_live_dragon() {
    with_command_game("dragon-merge", |game| {
        let target = summon(game, "ender_dragon", ",Silent:1b,NoAI:1b,DragonPhase:10");
        let Target::Dragon(id) = target else {
            panic!("a dragon");
        };
        let join = game.dragon.get(id).unwrap().join;
        assert!(game.run_command(&format!(
            "data merge entity {UUID} {{CustomName:\"Bob\",Health:900f,DragonPhase:3,NoAI:0b,Silent:0b,\
             Pos:[5.5d,201d,6.5d],Rotation:[90f,0f],UUID:[I;1,2,3,4],\
             attributes:[{{id:\"minecraft:max_health\",base:80d}}]}}"
        )));
        assert_eq!(game.target_with_uuid(INTS), Some(target));
        let dragon = game.dragon.get(id).unwrap();
        assert_eq!(dragon.join, join);
        assert_eq!(dragon.health, 80.0);
        assert_eq!(dragon.native_phase().id(), 3);
        assert_eq!(
            dragon.position,
            horizon_core::geometry::Vec3::new(5.5, 201.0, 6.5)
        );
        assert_eq!(
            (dragon.yaw, dragon.head_yaw, dragon.body_yaw),
            (90.0, 90.0, 90.0)
        );
        assert_eq!(
            saved(game, target, "CustomName"),
            Some(Tag::String("Bob".into()))
        );
        // The values it was summoned with do not come back.
        assert_eq!(saved(game, target, "Silent"), None);
        assert_eq!(saved(game, target, "NoAI"), None);
        assert!(game.run_command(&format!("data remove entity {UUID} CustomName")));
        assert_eq!(saved(game, target, "CustomName"), None);
        assert!(!game.run_command(&format!("data merge entity {UUID} {{DragonPhase:3}}")));
        // A write leaves the dying phase too.
        for phase in [9, 0] {
            assert!(game.run_command(&format!("data merge entity {UUID} {{DragonPhase:{phase}}}")));
            assert_eq!(game.dragon.get(id).unwrap().native_phase().id(), phase);
        }
    });
}

#[test]
#[ignore = "daily"]
fn data_merge_loads_over_a_live_crystal_cushion_and_item_spawner() {
    with_command_game("object-merge", |game| {
        let crystal = summon(game, "end_crystal", ",beam_target:[I;1,2,3],Silent:1b");
        assert!(game.run_command(&format!(
            "data merge entity {UUID} {{ShowBottom:0b,Silent:0b,beam_target:\"none\"}}"
        )));
        assert!(!game.crystals[0].show_bottom);
        assert_eq!(game.crystals[0].beam, None);
        assert_eq!(saved(game, crystal, "Silent"), None);
        assert_eq!(saved(game, crystal, "beam_target"), None);
        assert!(game.run_command(&format!("kill {UUID}")));

        let cushion = summon(game, "cushion", ",color:\"red\"");
        assert!(game.run_command(&format!(
            "data merge entity {UUID} {{color:\"blue\",Pos:[40.5d,200d,4.5d]}}"
        )));
        assert_eq!(game.cushions[0].color_name(), "blue");
        // `block_pos` is 36 blocks from the new place: refused.
        assert_eq!(game.cushions[0].pos, [40, 200, 4]);
        assert_eq!(game.target_with_uuid(INTS), Some(cushion));
        assert!(game.run_command(&format!("kill {UUID}")));

        let spawner = summon(
            game,
            "ominous_item_spawner",
            ",spawn_item_after_ticks:5000L,item:{id:\"minecraft:stone\",count:1}",
        );
        assert!(game.run_command(&format!(
            "data merge entity {UUID} {{spawn_item_after_ticks:6000L,item:{{id:\"minecraft:dirt\"}}}}"
        )));
        assert_eq!(game.ominous_spawners[0].spawn_item_after, 6000);
        assert_eq!(&*game.ominous_spawners[0].item.item, "minecraft:dirt");
        assert_eq!(game.target_with_uuid(INTS), Some(spawner));
    });
}

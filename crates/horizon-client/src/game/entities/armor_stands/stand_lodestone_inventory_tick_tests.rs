use horizon_client::motion::PlayerMotion;
use horizon_core::{geometry::Vec3, position::BlockPos};

#[test]
#[ignore = "daily"]
fn actual_stand_equipment_compasses_tick_after_loaded_lodestone_removal() {
    let mut resources = None;
    let mut game = crate::game::game_tests::tests::server_game(&mut resources);
    game.build_registries();
    game.set_allow_commands(true);
    game.level.health = 20.0;
    game.player = Some(PlayerMotion::new(game.motion, Vec3::new(14.5, 200.0, 14.5)).unwrap());
    game.block_ticks
        .add_empty_chunk(BlockPos::new(0, 0, 0).chunk())
        .unwrap();
    assert!(game.run_command("forceload add 0 0"));
    assert!(game.run_command("fill 0 199 0 15 199 15 stone"));
    assert!(game.run_command("setblock 12 200 12 lodestone"));
    assert!(game.world.loaded(12, 12));
    let mut ids = Vec::new();
    for (n, dim, tracked, target) in [
        (1, "minecraft:overworld", true, true),
        (2, "minecraft:overworld", false, true),
        (3, "minecraft:the_nether", true, true),
        (4, "minecraft:overworld", true, false),
    ] {
        let who = format!("0000a551-0000-0000-0000-{n:012x}");
        let x = f64::from(n * 2) + 0.5;
        assert!(game.run_command(&format!(
            "summon armor_stand {x} 200.0 4.5 {{UUID:[I;42321,0,0,{n}],Health:20f,NoGravity:1b}}"
        )));
        let id = game
            .armor_stands
            .iter()
            .find(|a| game.persist.uuid_of(a.id) == Some([42321, 0, 0, n]))
            .unwrap()
            .id;
        let tracker = format!(
            "{}tracked:{tracked}",
            if target {
                format!("target:{{dimension:\"{dim}\",pos:[I;12,200,12]}},")
            } else {
                String::new()
            }
        );
        for hand in ["mainhand", "offhand"] {
            assert!(game.run_command(&format!("item replace entity {who} weapon.{hand} with compass[minecraft:lodestone_tracker={{{tracker}}},minecraft:custom_data={{marker:{n}}}] 1")));
        }
        let a = game.armor_stands.iter().find(|a| a.id == id).unwrap();
        assert_eq!(a.position, Vec3::new(x, 200.0, 4.5));
        assert!(a.no_gravity);
        assert!(a.first_tick, "fresh actual stand has not ticked yet");
        assert_eq!(a.health, 20.0);
        for stack in a.equipment.iter().take(2).flatten() {
            assert_eq!(&*stack.item, "minecraft:compass");
            assert_eq!(stack.count, 1);
            assert_eq!(
                stack
                    .data()
                    .unwrap()
                    .other("minecraft:lodestone_tracker")
                    .unwrap()
                    .get("target")
                    .is_some(),
                target
            );
        }
        assert!(game.persist.raw.remove(&id).is_some());
        ids.push((id, n, target));
    }
    for hand in ["mainhand", "offhand"] {
        assert!(game.run_command(&format!("item replace entity @s weapon.{hand} with compass[minecraft:lodestone_tracker={{target:{{dimension:\"minecraft:overworld\",pos:[I;12,200,12]}},tracked:true}}] 1")));
    }
    assert!(game.run_command("setblock 12 200 12 air"));
    assert_eq!(
        &*game.res.facts().get(game.world.block(12, 200, 12)).name,
        "minecraft:air"
    );
    game.world.game_time += 1;
    game.tick_lodestone_compasses();
    for slot in [0, crate::game::shield::OFFHAND_SLOT] {
        assert!(
            game.stack_in(slot)
                .unwrap()
                .data()
                .unwrap()
                .other("minecraft:lodestone_tracker")
                .unwrap()
                .get("target")
                .is_none(),
            "actual player tick positive control"
        );
    }
    assert!(
        game.entity_ticking_area()(2, 4),
        "actual entity-ticking chunk admission"
    );
    game.tick_armor_stands().unwrap();
    let mut mismatches = Vec::new();
    for (id, n, target) in ids {
        let a = game.armor_stands.iter().find(|a| a.id == id).unwrap();
        assert_eq!(a.position, Vec3::new(f64::from(n * 2) + 0.5, 200.0, 4.5));
        assert_eq!(a.health, 20.0);
        assert!(a.no_gravity);
        for (slot, stack) in a.equipment.iter().take(2).enumerate() {
            let stack = stack.as_ref().unwrap();
            assert_eq!(stack.count, 1);
            let data = stack.data().unwrap();
            assert_eq!(
                data.other("minecraft:custom_data").unwrap().get("marker"),
                Some(&horizon_core::nbt::Tag::Int(n))
            );
            let present = data
                .other("minecraft:lodestone_tracker")
                .unwrap()
                .get("target")
                .is_some();
            if present != (target && n != 1) {
                mismatches.push((n, slot, present));
            }
        }
        let saved = horizon_client::entity_nbt::armor_stand_to_nbt(a, [42321, 0, 0, n], None);
        assert!(
            saved.get("equipment").is_some(),
            "actual no-raw model writer"
        );
        for slot in 0..2 {
            let key = horizon_client::entities::ArmorStand::SLOTS[slot];
            let saved_target = saved
                .get("equipment")
                .unwrap()
                .get(key)
                .unwrap()
                .get("components")
                .unwrap()
                .get("minecraft:lodestone_tracker")
                .unwrap()
                .get("target")
                .is_some();
            let modeled_target = a.equipment[slot]
                .as_ref()
                .unwrap()
                .data()
                .unwrap()
                .other("minecraft:lodestone_tracker")
                .unwrap()
                .get("target")
                .is_some();
            assert_eq!(
                saved_target, modeled_target,
                "no-raw writer preserves actual tracker state"
            );
        }
    }
    assert!(
        mismatches.is_empty(),
        "actual stand equipment inventory tick mismatches: {mismatches:?}"
    );
}

use crate::game::Game;
use crate::game::commands::{Target, data::DataRef};
use horizon_client::{chunk::Chunk, mobs::finalize};
use horizon_core::nbt::Tag;
use horizon_core::position::ChunkPos;
use std::sync::Arc;
fn with_game(test: impl FnOnce(&mut Game<'_>)) {
    let root = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
    crate::game::resource_load::integrated_test_game!(
        game,
        root,
        std::path::PathBuf::from(std::env::var_os("HORIZON_HOME").unwrap())
            .join(format!("h023-{:?}", std::thread::current().id()))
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
    assert!(game.run_command("forceload add 0 0"));
    test(&mut game);
}

fn actor(game: &mut Game<'_>, kind: &str, n: i32) -> (String, u32) {
    let uuid = format!("00000017-0000-0000-0000-{n:012x}");
    assert!(game.run_command(&format!("summon {kind} 4.5 200 5.5 {{UUID:[I;23,0,0,{n}],NoAI:1b,NoGravity:1b,Silent:1b,h023_raw:7,Tags:[h023]}}")), "{kind}/{n}: {:?}", game.ui.chat.recent_lines(3));
    let mob = game
        .mobs
        .iter()
        .find(|m| game.persist.uuid_of(m.id) == Some([23, 0, 0, n]))
        .unwrap();
    assert!(mob.no_ai);
    (uuid, mob.id)
}

fn saved(game: &mut Game<'_>, id: u32) -> Tag {
    game.data_of(&DataRef::Entity(Target::Mob(id))).unwrap()
}
fn audit(stack: &horizon_client::items::ItemStack, value: i32) {
    assert_eq!(
        stack.custom_data().and_then(|c| c.get(&"audit".into())),
        Some(&Tag::Int(value))
    );
}
#[test]
#[ignore = "daily"]
fn offhand_commands_adopt_and_copy_the_whole_stack() {
    use super::Slot;
    with_game(|game| {
        let (uuid, id) = actor(game, "husk", 1);
        assert!(game.run_command("setblock 4 200 4 chest"));
        assert!(game.slot_get(&Slot::Mob(id, "offhand")).is_none());
        assert!(game.run_command(&format!(
            "item replace entity {uuid} weapon.mainhand with stone"
        )));
        assert!(game.run_command(&format!(
            "item replace entity {uuid} weapon.offhand with stick[custom_data={{audit:7}}] 3"
        )));
        let mob = game.mobs.iter().find(|m| m.id == id).unwrap();
        assert_eq!(mob.extra.off_hand_id(), Some("minecraft:stick"));
        let adopted = finalize::item_stack(mob, finalize::OFFHAND).unwrap();
        assert_eq!(
            adopted.count, 3,
            "actual command adoption must retain count"
        );
        audit(&adopted, 7);
        let tag = saved(game, id);
        assert_eq!(
            tag.get("equipment")
                .unwrap()
                .get("offhand")
                .unwrap()
                .get("count"),
            Some(&Tag::Int(3))
        );
        assert_eq!(
            tag.get("equipment")
                .unwrap()
                .get("mainhand")
                .unwrap()
                .get("id"),
            Some(&Tag::String("minecraft:stone".into()))
        );
        assert!(game.run_command(&format!(
            "item replace block 4 200 4 container.0 from entity {uuid} weapon.offhand"
        )));
        let copied = game.slot_get(&Slot::Block([4, 200, 4], 0)).unwrap();
        assert_eq!(copied.count, 3);
        audit(&copied, 7);
        assert!(game.run_command(&format!(
            "item replace entity {uuid} weapon.offhand with air"
        )));
        assert!(game.slot_get(&Slot::Mob(id, "offhand")).is_none());
        assert!(game.run_command(&format!(
            "item replace entity {uuid} weapon.offhand with stick"
        )));
        let plain = game.slot_get(&Slot::Mob(id, "offhand")).unwrap();
        assert_eq!(plain.count, 1);
        assert!(
            plain.custom_data().is_none(),
            "stale components must not return for the same id"
        );
    });
}
#[test]
#[ignore = "daily"]
fn armor_command_copy_keeps_the_already_adopted_stack() {
    use super::Slot;
    with_game(|game| {
        let (uuid, id) = actor(game, "husk", 2);
        assert!(game.run_command("setblock 4 200 4 chest"));
        assert!(game.run_command(&format!("item replace entity {uuid} armor.head with iron_helmet[damage=3,custom_data={{audit:8}}]")));
        let mob = game.mobs.iter().find(|m| m.id == id).unwrap();
        let stacks = mob.equipment_stacks();
        let adopted = stacks[5].as_ref().unwrap();
        assert_eq!(
            adopted.damage, 3,
            "existing armor state already adopts the full stack"
        );
        audit(adopted, 8);
        assert!(game.run_command(&format!(
            "item replace block 4 200 4 container.0 from entity {uuid} armor.head"
        )));
        let copied = game.slot_get(&Slot::Block([4, 200, 4], 0)).unwrap();
        assert_eq!(
            copied.damage, 3,
            "actual command copy must use the full stack"
        );
        audit(&copied, 8);
        let tag = saved(game, id);
        let components = tag
            .get("equipment")
            .unwrap()
            .get("head")
            .unwrap()
            .get("components")
            .unwrap();
        assert_eq!(components.get("minecraft:damage"), Some(&Tag::Int(3)));
        assert_eq!(
            components
                .get("minecraft:custom_data")
                .unwrap()
                .get("audit"),
            Some(&Tag::Int(8))
        );
        assert!(game.run_command(&format!(
            "item replace entity {uuid} armor.head with iron_helmet"
        )));
        let plain = game.slot_get(&Slot::Mob(id, "head")).unwrap();
        assert_eq!(plain.damage, 0);
        assert!(plain.custom_data().is_none());
        assert!(game.run_command(&format!("item replace entity {uuid} armor.head with air")));
        assert!(game.slot_get(&Slot::Mob(id, "head")).is_none());
    });
}

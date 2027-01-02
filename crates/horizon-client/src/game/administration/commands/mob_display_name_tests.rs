//! A mob named in a command reply carries `Entity.getDisplayName`'s hover and
//! insertion (#14220): `HoverEvent.ShowEntity` of its type, UUID and name, and
//! its UUID string to insert.
use crate::game::commands::Target;
use crate::game::*;
use horizon_client::chunk::Chunk;
use horizon_core::position::ChunkPos;
use std::sync::Arc;

fn game<'a>(resources: &'a mut Option<std::sync::Arc<crate::game::Resources>>) -> Game<'a> {
    let root = std::path::PathBuf::from(
        std::env::var_os("HORIZON_TEST_RESOURCES")
            .expect("set HORIZON_TEST_RESOURCES to prepared resources"),
    );
    let mut game = crate::game::game_tests::tests::loaded_game(
        resources,
        root.clone(),
        crate::game::execution_role::ExecutionRole::IntegratedServer,
    );
    game.build_registries();
    game.set_allow_commands(true);
    game.world
        .chunks
        .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
    game.block_ticks
        .add_empty_chunk(ChunkPos::new(0, 0))
        .unwrap();
    for command in ["forceload add 0 0", "fill 0 63 0 15 63 15 stone"] {
        assert!(game.run_command(command), "{command}");
    }
    game
}

#[test]
#[ignore = "daily"]
fn a_summoned_mobs_name_shows_the_entity_on_hover() {
    let mut resources = None;
    let mut game = game(&mut resources);
    assert!(game.run_command("summon minecraft:pig 4.5 64 4.5 {NoAI:1b}"));
    let id = game.mobs.last().unwrap().id;
    let uuid = horizon_client::save::uuid_text(game.persist.uuid_of(id).expect("a UUID"));
    let name = game.target_name(Target::Mob(id)).component();
    assert_eq!(name["translate"], "entity.minecraft.pig");
    assert_eq!(name["insertion"], uuid.as_str());
    let hover = &name["hover_event"];
    assert_eq!(hover["action"], "show_entity");
    assert_eq!(hover["id"], "minecraft:pig");
    assert_eq!(hover["uuid"], uuid.as_str());
    assert_eq!(hover["name"]["translate"], "entity.minecraft.pig");
    // On a team the name is the team's formatting of it, the hover on the whole.
    assert!(game.run_command("team add reds"));
    assert!(game.run_command("team modify reds color red"));
    assert!(game.run_command("team join reds @e[type=minecraft:pig]"));
    let name = game.target_name(Target::Mob(id)).component();
    assert_eq!(name["color"], "red");
    assert_eq!(name["insertion"], uuid.as_str());
    assert_eq!(name["hover_event"]["uuid"], uuid.as_str());
}

/// On the vanilla server the stone on a team reads "P Stone" in chat, with the same hover and
/// insertion as a mob, and `@e[name=Stone]` finds it.
#[test]
#[ignore = "daily"]
fn a_dropped_items_name_shows_its_team_and_the_entity_on_hover() {
    let mut resources = None;
    let mut game = game(&mut resources);
    for command in [
        r#"summon item 4.5 64 4.5 {UUID:[I;1,2,3,4],Item:{id:"stone"}}"#,
        "team add reds",
        r#"team modify reds prefix "P ""#,
        "team join reds @e[type=item]",
        "execute if entity @e[type=item,name=Stone]",
    ] {
        assert!(game.run_command(command), "{command}");
    }
    let name = game.target_name(Target::Item(game.dropped[0].id));
    assert_eq!(name.plain(), "P Stone");
    let name = name.component();
    let uuid = "00000001-0000-0002-0000-000300000004";
    assert_eq!(name["insertion"], uuid);
    assert_eq!(
        name["hover_event"],
        serde_json::json!({"action": "show_entity", "id": "minecraft:item", "uuid": uuid,
            "name": {"translate": "block.minecraft.stone"}})
    );
}

/// `getDisplayName` puts the entity's hover and insertion over those of its CustomName, which the
/// hover still shows whole.
#[test]
#[ignore = "daily"]
fn a_custom_names_own_hover_and_insertion_give_way_to_the_entitys() {
    let mut resources = None;
    let mut game = game(&mut resources);
    assert!(game.run_command(
        r#"summon armor_stand 4.5 64 4.5 {UUID:[I;1,2,3,4],CustomName:{text:"X",insertion:"own",hover_event:{action:"show_text",value:"tip"}}}"#
    ));
    let stand = Target::Stand(game.armor_stands.last().expect("a stand").id);
    let name = game.target_name(stand).component();
    assert_eq!(name["text"], "X");
    assert_eq!(name["insertion"], "00000001-0000-0002-0000-000300000004");
    assert_eq!(name["hover_event"]["action"], "show_entity");
    assert_eq!(name["hover_event"]["name"]["insertion"], "own");
}

/// A hit takes the projectile off the level's list before the death message names it. The hover
/// of that name must keep its entity type, or a Java client refuses the message.
#[test]
#[ignore = "daily"]
fn a_projectile_that_hit_is_named_by_its_type() {
    let mut resources = None;
    let mut game = game(&mut resources);
    assert!(game.run_command("summon arrow 4.5 70 4.5 {UUID:[I;1,2,3,4]}"));
    let arrow = game.creatures.projectiles.pop().expect("an arrow");
    let name = game.projectile_display_name(&arrow).component();
    assert_eq!(name["translate"], "entity.minecraft.arrow");
    assert_eq!(name["hover_event"]["id"], "minecraft:arrow");
    assert_eq!(
        name["hover_event"]["name"]["translate"],
        "entity.minecraft.arrow"
    );
}

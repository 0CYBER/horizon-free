use crate::game::Game;
use horizon_client::chunk::Chunk;
use horizon_client::motion::PlayerMotion;
use horizon_client_core::nbt_value::text;
use horizon_core::geometry::Vec3;
use horizon_core::nbt::Tag;
use horizon_core::position::ChunkPos;
use std::sync::Arc;

fn with_game(test: impl FnOnce(&mut Game<'_>)) {
    let root = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
    crate::game::resource_load::integrated_test_game!(
        game,
        root,
        std::path::PathBuf::from(std::env::var_os("HORIZON_HOME").unwrap()).join(format!(
            "attribute-modifier-{:?}",
            std::thread::current().id()
        ))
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

/// `AttributeCommand.addModifier` uses `AttributeInstance.addPermanentModifier`;
/// `AttributeInstance.pack` saves only permanent modifiers. A command
/// modifier must therefore be in the player's saved list and survive a reload.
#[test]
#[ignore = "daily"]
fn a_command_modifier_is_saved_with_the_player() {
    with_game(|game| {
        game.player = Some(PlayerMotion::new(game.motion, Vec3::new(0.5, 64.0, 0.5)).unwrap());
        game.reset_entity_residency();
        game.native_lifecycle
            .begin_open(mod_api::Authority::IntegratedServer);
        crate::game::native_entity_refs::tests::bind_local_player(game, 1, 1);
        assert!(
            game.run_command(
                "attribute @s minecraft:step_height modifier add test:a 0.4 add_value"
            )
        );
        assert_eq!(
            game.player
                .as_mut()
                .unwrap()
                .attribute("minecraft:step_height")
                .unwrap(),
            1.0
        );
        let saved = game.player.as_ref().unwrap().saved_attributes();
        let holds = match &saved {
            Tag::List(instances) => instances.iter().any(|entry| {
                text(entry.get("id")).as_deref() == Some("minecraft:step_height")
                    && matches!(
                        entry.get("modifiers"),
                        Some(Tag::List(modifiers))
                            if modifiers
                                .iter()
                                .any(|m| text(m.get("id")).as_deref() == Some("test:a"))
                    )
            }),
            _ => false,
        };
        assert!(holds, "saved attributes: {saved:?}");
        let mut back = PlayerMotion::new(game.motion, Vec3::ZERO).unwrap();
        back.apply_saved_attributes(Some(&saved)).unwrap();
        assert_eq!(
            back.attribute("minecraft:step_height").unwrap(),
            1.0,
            "saved attributes: {saved:?}"
        );
    });
}

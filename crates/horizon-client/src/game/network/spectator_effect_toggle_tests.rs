//! `key.toggleSpectatorShaderEffects` (F4, #20926): `Minecraft.handleKeybinds` calls
//! `GameRenderer.toggleSpectatorPostEffect`, and the frame requests the spectated entity's
//! chain only while `spectatedEntityEffectActive` is set. Moving the camera to a new
//! creeper, spider or enderman turns it back on.
use super::native_client_session::tests::logged_client;
use super::native_entity_refs::tests::with_client_game;
use super::{Game, Screen};
use winit::keyboard::KeyCode;

/// A remote client with entity `id` of type `kind` added.
fn add_entity(game: &mut Game<'_>, id: i32, kind: &str) {
    use horizon_protocol::packets::play::{self, Clientbound as C};
    let kind = game
        .remote
        .as_ref()
        .unwrap()
        .builtin
        .get("minecraft:entity_type")
        .unwrap()
        .id(kind)
        .unwrap();
    game.handle_packet(C::AddEntity(play::AddEntity {
        id,
        uuid: id as u128,
        kind,
        position: [10.0, 64.0, 12.0],
        velocity: [0.0; 3],
        pitch: 0,
        yaw: 0,
        head_yaw: 0,
        data: 0,
    }))
    .unwrap();
}

/// F4 pressed and released on the keyboard, through the key mappings.
fn press_f4(game: &mut Game<'_>) {
    game.mapped_key_event(KeyCode::F4, true, false).unwrap();
    game.mapped_key_event(KeyCode::F4, false, false).unwrap();
}

fn shows(game: &Game<'_>, chain: &str) -> bool {
    game.requested_post_effects().iter().any(|c| c == chain)
}

#[test]
#[ignore = "daily"]
fn f4_turns_a_spectated_mobs_view_shader_off_and_on() {
    use horizon_client::motion::PlayerMotion;
    use horizon_core::geometry::Vec3;

    with_client_game(|game| {
        let _server = logged_client(game);
        game.player = Some(PlayerMotion::new(game.motion, Vec3::ZERO).unwrap());
        game.title = None;
        game.screen = Screen::Playing;

        add_entity(game, 31, "minecraft:creeper");
        game.remote_set_camera(31);
        assert!(shows(game, "minecraft:creeper"));
        press_f4(game);
        assert!(!shows(game, "minecraft:creeper"), "F4 turns it off");
        press_f4(game);
        assert!(
            shows(game, "minecraft:creeper"),
            "F4 again turns it back on"
        );

        // Off, then the camera moves to an enderman: setSpectatedEntityPostEffect turns it on.
        press_f4(game);
        add_entity(game, 32, "minecraft:enderman");
        game.remote_set_camera(32);
        assert!(shows(game, "minecraft:invert"));
        assert!(!shows(game, "minecraft:creeper"));

        // A spider's too; with a screen open the mapping isn't clicked.
        add_entity(game, 33, "minecraft:spider");
        game.remote_set_camera(33);
        game.screen = Screen::Paused;
        press_f4(game);
        game.screen = Screen::Playing;
        assert!(shows(game, "minecraft:spider"), "a screen keeps F4 away");
        press_f4(game);
        assert!(!shows(game, "minecraft:spider"));
    });
}

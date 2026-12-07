//! `AbstractBoat.tick`'s paddle sound is `level.playSound(null, …)`: the server
//! plays it for every player, a client's own copy plays nothing.
use super::{Boat, Game, Status};
use crate::game::game_tests::tests::server_game;
use horizon_client::chunk::Chunk;
use horizon_core::geometry::Vec3;
use std::sync::Arc;

/// A boat whose both oars are at the top of a stroke this tick
/// (`paddlePositions[i] % 2π <= π/4` and `(paddlePositions[i] + π/8) % 2π >= π/4`).
fn mid_stroke(position: Vec3) -> Boat {
    let mut b = Boat::new(1, Arc::from("oak"), position, 0.0);
    b.paddling = [true, true];
    b.paddle_controller = true;
    b.paddles = [0.5, 0.5];
    b
}

/// On a client, `ClientLevel.playSeededSound` plays only a sound whose `except`
/// is the local player; the paddle's is `null`, so the oars move and the pitch
/// is drawn, but the client hears the stroke only from the server's packet.
#[test]
fn a_clients_oars_turn_without_playing_the_paddle_sound() {
    let mut audio =
        crate::game::Audio::silent(&horizon_assets::resource_source::ResourceSource::directory(
            "paddle-sound-test-no-resources".into(),
        ));
    audio.capture = Some(Vec::new());
    let mut b = mid_stroke(Vec3::ZERO);
    b.status = Status::InWater;
    Game::tick_boat_paddles(&mut b, &mut audio, false);
    let sounds = audio.capture.take().unwrap();
    assert!(sounds.is_empty(), "{sounds:?}");
    assert_eq!(b.paddles, [0.5 + std::f32::consts::PI / 8.0; 2]);
}

/// `AbstractBoat.tick` runs the paddle loop on the server for the boat a
/// player drives too, with the paddles its `ServerboundPaddleBoatPacket` set:
/// each stroke goes to every player in range, the driver included.
#[test]
#[ignore = "daily"]
fn the_server_plays_the_paddle_sound_of_a_boat_its_player_drives() {
    let mut resources = None;
    let mut game = server_game(&mut resources);
    let water = game
        .pack
        .assets
        .registry
        .default_state("minecraft:water")
        .unwrap();
    game.world
        .chunks
        .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
    for x in 6..11 {
        for z in 6..11 {
            game.world.set(x, 64, z, water).unwrap();
        }
    }
    let b = mid_stroke(Vec3::new(8.5, 64.5, 8.5));
    game.boats.push(b);
    game.audio.capture = Some(Vec::new());
    let round = game.native_tick_round();
    game.boat_server_passes(1, &[1], &|_, _| true, &round);
    let sounds = game.audio.capture.take().unwrap();
    let paddles: Vec<_> = sounds
        .iter()
        .filter(|s| s.event == "minecraft:entity.boat.paddle_water")
        .collect();
    assert_eq!(paddles.len(), 2, "one stroke per oar: {sounds:?}");
    assert!(paddles.iter().all(|s| s.except_entity.is_none()));
    assert_eq!(game.boats[0].paddles, [0.5 + std::f32::consts::PI / 8.0; 2]);
}

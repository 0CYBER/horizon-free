// Included as fishing's child so fixtures can reach the remote hooks' state.
use super::*;
use horizon_client::{mobs::Mob, motion::PlayerMotion};
use horizon_protocol::{
    connection::Pipe,
    packets::play::{Clientbound as C, EntityEvent},
};

/// `FishingHook.handleEntityEvent(31)` on a vanilla server's client: the
/// reeled-in hook adds a tenth of hook-to-owner to what it holds when this
/// client simulates it (this player, the boat it steers), not to a mob the
/// server moves.
#[test]
#[ignore = "daily"]
fn a_reeled_in_hook_pulls_this_player_and_the_boat_it_steers() {
    use super::super::native_entity_refs::tests::with_client_game;

    with_client_game(|game| {
        let (client, _server) = Pipe::pair();
        game.connect_local(client, "hook-pull").unwrap();
        game.remote.as_mut().unwrap().entity_id = 7;
        game.player = Some(PlayerMotion::new(game.motion, Vec3::new(0.0, 64.0, 0.0)).unwrap());
        // The angler, 8 east and 2 above the hook.
        game.spawn_entity(40, 40, "minecraft:player", [10.0, 66.0, 0.0], [0.0; 3]);
        let zombie = game
            .res
            .mob_types()
            .get("minecraft:zombie")
            .unwrap()
            .clone();
        game.mobs
            .push(Mob::new(60, zombie, Vec3::new(2.0, 64.0, 0.0), 0.0));
        game.boats.push(super::super::boats::Boat::new(
            50,
            "oak".into(),
            Vec3::new(2.0, 64.0, 0.0),
            0.0,
        ));
        game.spawn_remote_hook(90, [0, 0, 0, 90], Vec3::new(2.0, 64.0, 0.0), Vec3::ZERO, 40);
        let reel = |game: &mut Game<'_>, hooked: i32| {
            game.remote_hook_data(90, &[(8, serializer::INT, Value::Int(hooked + 1))]);
            game.handle_packet(C::EntityEvent(EntityEvent { id: 90, event: 31 }))
                .unwrap();
        };
        let close = |v: Vec3, want: [f64; 3]| {
            assert!(
                (v.x - want[0]).abs() < 1e-9
                    && (v.y - want[1]).abs() < 1e-9
                    && (v.z - want[2]).abs() < 1e-9,
                "{v:?}, expected {want:?}"
            );
        };

        reel(game, 7);
        close(game.player.as_ref().unwrap().velocity, [0.8, 0.2, 0.0]);

        // A mob's movement is the server's: the client leaves it alone.
        reel(game, 60);
        close(
            game.mobs.iter().find(|m| m.id == 60).unwrap().velocity,
            [0.0, 0.0, 0.0],
        );

        // The boat this player steers moves on this client.
        game.riding = Some(50);
        game.remote.as_mut().unwrap().first_passenger = true;
        reel(game, 50);
        close(
            game.boats.iter().find(|b| b.id == 50).unwrap().velocity,
            [0.8, 0.2, 0.0],
        );
        close(game.player.as_ref().unwrap().velocity, [0.8, 0.2, 0.0]);
    });
}

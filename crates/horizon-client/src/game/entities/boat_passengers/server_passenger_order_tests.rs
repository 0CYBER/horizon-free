use super::*;
use crate::game::native_client_session::tests::logged_client;
use crate::game::native_entity_refs::tests::with_client_game;
use horizon_client::{motion::PlayerMotion, sprint::Keys};
use horizon_protocol::packets::play::{self, Clientbound as C};

fn add(game: &mut Game<'_>, id: i32, name: &str) {
    let kind = game
        .remote
        .as_ref()
        .unwrap()
        .builtin
        .get("minecraft:entity_type")
        .unwrap()
        .id(name)
        .unwrap();
    // Facing west: yaw 90, packed 64.
    game.handle_packet(C::AddEntity(play::AddEntity {
        id,
        uuid: id as u128,
        kind,
        position: [0.0, 64.0, 0.0],
        velocity: [0.0; 3],
        pitch: 0,
        yaw: 64,
        head_yaw: 64,
        data: 0,
    }))
    .unwrap();
}

fn set(game: &mut Game<'_>, vehicle: i32, passengers: Vec<i32>) {
    game.handle_packet(C::SetPassengers(play::SetPassengers {
        vehicle,
        passengers,
    }))
    .unwrap();
}

/// The x of this window's player, and of player 41, after one ride tick.
fn seats(game: &mut Game<'_>) -> (f64, f64) {
    assert!(game.remote_ride(Keys::default(), 0).unwrap());
    game.position_riders();
    let me = game.player.as_ref().unwrap().position.x;
    let other = game.mobs.iter().find(|m| m.id == 41).map(|m| m.position.x);
    (me, other.unwrap_or(f64::NAN))
}

fn assert_x(got: f64, want: f64) {
    assert!((got - want).abs() < 1e-5, "seat x {got}, expected {want}");
}

/// #14812: a server's client seats both players where the server's
/// `SetPassengers` list does, and keeps that list as
/// `handleSetEntityPassengersPacket` made it: an entity it didn't have then
/// takes no seat when it arrives later, and one that left the level or rides
/// another vehicle takes none either.
///
/// Expected seats are worked out from `AbstractBoat.getPassengerAttachmentPoint`
/// (the first of two at z 0.2, the second at z -0.6, a lone one at 0), turned
/// by the boat's yaw 90: `Vec3(0, y, z).yRot(-90 deg)`, so x = -z.
#[test]
#[ignore = "daily"]
fn a_servers_client_seats_its_boat_players_in_the_servers_order() {
    with_client_game(|game| {
        let _server = logged_client(game);
        game.player = Some(PlayerMotion::new(game.motion, Vec3::new(5.0, 64.0, 5.0)).unwrap());
        add(game, 30, "minecraft:oak_boat");
        add(game, 31, "minecraft:oak_boat");
        // Vanilla refuses a player entity with no player-info entry, so
        // the riders' roster entries land before their spawns.
        game.handle_packet(C::PlayerInfoUpdate(play::PlayerInfoUpdate {
            actions: 1,
            entries: [41, 42]
                .into_iter()
                .map(|uuid| play::PlayerInfo {
                    uuid,
                    name: Some(format!("Player{uuid}")),
                    ..Default::default()
                })
                .collect(),
        }))
        .unwrap();
        add(game, 41, "minecraft:player");

        set(game, 30, vec![41, 7]);
        let (me, other) = seats(game);
        assert_x(me, 0.6);
        assert_x(other, -0.2);
        set(game, 30, vec![7, 41]);
        let (me, other) = seats(game);
        assert_x(me, -0.2);
        assert_x(other, 0.6);

        // Player 41 leaves the level with no new list (Entity.setRemoved
        // stops its ride): alone, this one sits in the middle.
        game.handle_packet(C::RemoveEntities(play::RemoveEntities { ids: vec![41] }))
            .unwrap();
        assert_x(seats(game).0, 0.0);

        // [unknown 42, this player]: the packet seats only this player, and
        // 42 arriving afterwards with no new packet seats nobody.
        set(game, 30, vec![42, 7]);
        add(game, 42, "minecraft:player");
        assert_x(seats(game).0, 0.0);

        // Player 41 back and seated first, then listed on the other boat:
        // the first boat stops counting it.
        add(game, 41, "minecraft:player");
        set(game, 30, vec![41, 7]);
        assert_x(seats(game).0, 0.6);
        set(game, 31, vec![41]);
        assert_x(seats(game).0, 0.0);
    });
}

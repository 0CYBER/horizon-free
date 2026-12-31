#[test]
#[ignore = "daily"]
fn a_client_finds_the_entities_it_tracks_and_its_own_player_in_a_box() {
    use super::super::execution_role::ExecutionRole;
    use mod_api::Host;
    with_game(|game| {
        game.options.execution_role = ExecutionRole::Client;
        game.options.dedicated = None;
        let (client, _server) = Pipe::pair();
        game.connect_local(client, "EntitiesInTest").unwrap();
        let remote = game.remote.as_mut().unwrap();
        remote.logged_in = true;
        remote.entity_id = 7;
        remote.profile = 42;
        game.player = Some(PlayerMotion::new(game.motion, Vec3::ZERO).unwrap());
        game.spawn_entity(15, 15, "minecraft:pig", [2.0, 0.0, 0.0], [0.0; 3]);
        game.spawn_entity(16, 16, "minecraft:pig", [40.0, 0.0, 0.0], [0.0; 3]);
        let level = game.level("minecraft:overworld").unwrap();
        let ids = |host: &dyn Host, level: LevelRef, min, max| {
            level
                .entities_in(host, min, max)
                .map(|found| found.into_iter().map(|e| e.id()).collect::<Vec<_>>())
        };
        // The tracked pig, then the window's own player; the other pig is far away.
        assert_eq!(
            ids(game, level, [-1.0, -1.0, -1.0], [3.0, 2.0, 1.0]),
            Some(vec![15, 7])
        );
        assert_eq!(
            ids(game, level, [39.0, -1.0, -1.0], [41.0, 2.0, 1.0]),
            Some(vec![16])
        );
        // The pig's box ends at x 2.45.
        assert_eq!(
            ids(game, level, [2.5, 0.0, -1.0], [4.0, 1.0, 1.0]),
            Some(vec![])
        );
        game.set_mode_id(3);
        assert_eq!(
            ids(game, level, [-1.0, -1.0, -1.0], [3.0, 2.0, 1.0]),
            Some(vec![15])
        );
        let nether = LevelRef::new(level.epoch(), mod_api::DimensionKey::NETHER);
        assert_eq!(ids(game, nether, [-1.0; 3], [3.0; 3]), None);
        let stale = LevelRef::new(WorldEpoch::new(level.epoch().get() + 1), level.dimension());
        assert_eq!(ids(game, stale, [-1.0; 3], [3.0; 3]), None);
        game.remote.as_mut().unwrap().logged_in = false;
        assert_eq!(ids(game, level, [-1.0; 3], [3.0; 3]), None);
    });
}

#[test]
#[ignore = "daily"]
fn client_entity_lookups_resolve_high_bit_entity_and_player_ids() {
    use super::super::execution_role::ExecutionRole;

    with_game(|game| {
        let player_id: u32 = 0x8000_0007;
        let mob_id: u32 = 0x8000_0015;
        game.options.execution_role = ExecutionRole::Client;
        game.options.dedicated = None;
        let (client, _server) = Pipe::pair();
        game.connect_local(client, "HighBitClientTest").unwrap();
        let remote = game.remote.as_mut().unwrap();
        remote.logged_in = true;
        remote.entity_id = super::super::entity_id_to_wire(player_id);
        remote.profile = 42;
        game.player = Some(PlayerMotion::new(game.motion, Vec3::ZERO).unwrap());
        game.spawn_entity(
            super::super::entity_id_to_wire(mob_id),
            u128::from(mob_id),
            "minecraft:pig",
            [2.0, 0.0, 0.0],
            [0.0; 3],
        );

        let player_entity = game.entity(player_id).expect("high-bit local player");
        let mob_entity = game.entity(mob_id).expect("high-bit tracked mob");
        assert_eq!(player_entity.id(), player_id);
        assert_eq!(mob_entity.id(), mob_id);
        assert_eq!(game.player(42).map(|p| p.entity().id()), Some(player_id),);
        assert_eq!(game.entity_known_uuid(player_entity), Some(42));
        assert!(game.entity_name(player_entity).is_some());

        let level = game.level("minecraft:overworld").unwrap();
        let found: Vec<u32> = level
            .entities_in(game, [-1.0, -1.0, -1.0], [3.0, 2.0, 1.0])
            .expect("client entities_in")
            .into_iter()
            .map(|e| e.id())
            .collect();
        assert_eq!(found, vec![mob_id, player_id]);
    });
}

/// A client's `entities_in` lists another player standing in the box (added through the
/// real `AddEntity` packet), after the entities the server tracks and before the window's
/// own player; a player outside the box, and one the server removed, are not listed.
#[test]
#[ignore = "daily"]
fn a_client_lists_another_player_in_the_box_after_the_tracked_entities() {
    use super::super::execution_role::ExecutionRole;
    use horizon_protocol::packets::play::{
        AddEntity, Clientbound as C, PlayerInfo, PlayerInfoUpdate, RemoveEntities,
    };
    use mod_api::Host;
    with_game(|game| {
        game.options.execution_role = ExecutionRole::Client;
        game.options.dedicated = None;
        let (client, _server) = Pipe::pair();
        game.connect_local(client, "EntitiesInTest").unwrap();
        let remote = game.remote.as_mut().unwrap();
        remote.logged_in = true;
        remote.entity_id = 7;
        remote.profile = 42;
        let player = remote
            .builtin
            .get("minecraft:entity_type")
            .unwrap()
            .id("minecraft:player")
            .unwrap();
        game.player = Some(PlayerMotion::new(game.motion, Vec3::ZERO).unwrap());
        game.spawn_entity(15, 15, "minecraft:pig", [2.0, 0.0, 0.0], [0.0; 3]);
        let add_player = |game: &mut crate::game::Game<'_>, id, uuid, x| {
            game.handle_packet(C::AddEntity(AddEntity {
                id,
                uuid,
                kind: player,
                position: [x, 0.0, 0.0],
                velocity: [0.0; 3],
                pitch: 0,
                yaw: 0,
                head_yaw: 0,
                data: 0,
            }))
            .unwrap();
        };
        // Vanilla refuses a player entity with no player-info entry, so
        // the roster entries land before the spawns.
        game.handle_packet(C::PlayerInfoUpdate(PlayerInfoUpdate {
            actions: 1,
            entries: [9, 10, 11]
                .into_iter()
                .map(|uuid| PlayerInfo {
                    uuid,
                    name: Some(format!("Player{uuid}")),
                    ..Default::default()
                })
                .collect(),
        }))
        .unwrap();
        // 18 stands in the box, 19 far outside it, 20 in it until the server removes it.
        add_player(game, 18, 9, 1.0);
        add_player(game, 19, 10, 40.0);
        add_player(game, 20, 11, 0.5);
        assert!(
            [18, 19, 20]
                .iter()
                .all(|id| game.mobs.iter().any(|m| m.id == *id))
        );
        let level = game.level("minecraft:overworld").unwrap();
        let ids = |host: &dyn Host, level: LevelRef, min, max| {
            level
                .entities_in(host, min, max)
                .map(|found| found.into_iter().map(|e| e.id()).collect::<Vec<_>>())
        };
        // Entity-list order: the pig, then the other players, then the window's own.
        assert_eq!(
            ids(game, level, [-1.0, -1.0, -1.0], [3.0, 2.0, 1.0]),
            Some(vec![15, 18, 20, 7])
        );
        // A box around only the far player finds it, and the near box did not.
        assert_eq!(
            ids(game, level, [39.0, -1.0, -1.0], [41.0, 2.0, 1.0]),
            Some(vec![19])
        );
        game.handle_packet(C::RemoveEntities(RemoveEntities { ids: vec![20] }))
            .unwrap();
        assert_eq!(
            ids(game, level, [-1.0, -1.0, -1.0], [3.0, 2.0, 1.0]),
            Some(vec![15, 18, 7])
        );
    });
}

#[test]
#[ignore = "daily"]
fn a_client_refuses_a_box_with_a_bound_that_is_not_finite_and_swaps_an_inverted_one() {
    use super::super::execution_role::ExecutionRole;
    use mod_api::Host;
    with_game(|game| {
        game.options.execution_role = ExecutionRole::Client;
        game.options.dedicated = None;
        let (client, _server) = Pipe::pair();
        game.connect_local(client, "EntitiesInTest").unwrap();
        let remote = game.remote.as_mut().unwrap();
        remote.logged_in = true;
        remote.entity_id = 7;
        remote.profile = 42;
        game.player = Some(PlayerMotion::new(game.motion, Vec3::ZERO).unwrap());
        game.spawn_entity(15, 15, "minecraft:pig", [2.0, 0.0, 0.0], [0.0; 3]);
        let level = game.level("minecraft:overworld").unwrap();
        let ids = |host: &dyn Host, level: LevelRef, min, max| {
            level
                .entities_in(host, min, max)
                .map(|found| found.into_iter().map(|e| e.id()).collect::<Vec<_>>())
        };
        // Mod code chooses the bounds: one that is not finite is refused, never panics,
        // and nothing is walked by the box's size.
        for (min, max) in [
            ([f64::NAN, -1.0, -1.0], [3.0, 2.0, 1.0]),
            ([-1.0, -1.0, -1.0], [3.0, f64::NAN, 1.0]),
            ([f64::NEG_INFINITY, -1.0, -1.0], [3.0, 2.0, 1.0]),
            ([-1.0, -1.0, -1.0], [3.0, 2.0, f64::INFINITY]),
            ([f64::NEG_INFINITY; 3], [f64::INFINITY; 3]),
        ] {
            assert_eq!(ids(game, level, min, max), None, "{min:?} {max:?}");
        }
        // A minimum above its maximum on one axis is the same box swapped (vanilla's
        // AABB): the tracked pig, then the window's own player.
        assert_eq!(
            ids(game, level, [3.0, -1.0, -1.0], [-1.0, 2.0, 1.0]),
            Some(vec![15, 7])
        );
        assert_eq!(
            ids(game, level, [3.0, 2.0, 1.0], [-1.0, -1.0, -1.0]),
            Some(vec![15, 7])
        );
    });
}

#[test]
#[ignore = "daily"]
fn mob_previous_pose_interpolated_position_and_is_alive() {
    use horizon_core::position::ChunkPos;
    use mod_api::EntityRef;
    with_game(|game| {
        prepare_entity_ticking_neighborhood(game, ChunkPos::new(0, 0));
        let pig_kind = game
            .res
            .mob_types()
            .get("minecraft:pig")
            .expect("pig mob type")
            .clone();
        let start = Vec3::new(0.5, 64.0, 0.5);
        let mut mob = Mob::new(12, pig_kind, start, 30.0);
        mob.previous = start;
        mob.head_pitch = 15.0;
        mob.previous_yaw = 30.0;
        mob.previous_head_pitch = 15.0;
        mob.velocity = Vec3::new(0.4, 0.0, -0.2);
        game.mobs.push(mob);

        game.tick_mobs().unwrap();

        let entity = game.entity(12).expect("live pig handle");
        let prev = entity
            .previous_position(game)
            .expect("pig previous position");
        let curr = entity.position(game).expect("pig current position");
        assert_eq!(prev, [0.5, 64.0, 0.5]);
        assert_ne!(curr, prev, "mob should move during the tick");

        let prev_rot = entity
            .previous_rotation(game)
            .expect("pig previous rotation");
        assert_eq!(prev_rot, [30.0, 15.0]);
        // Turn the mob after the tick's snapshot to confirm current and previous stay distinct.
        let m = game.mobs.iter_mut().find(|m| m.id == 12).unwrap();
        m.yaw = 90.0;
        m.head_pitch = -20.0;
        assert_eq!(entity.previous_rotation(game), Some([30.0, 15.0]));
        assert_eq!(entity.rotation(game), Some([90.0, -20.0]));

        assert_eq!(entity.position_at(game, 0.0), Some(prev));
        assert_eq!(entity.position_at(game, 1.0), Some(curr));
        let quarter = entity.position_at(game, 0.25).expect("interpolated pos");
        for axis in 0..3 {
            let expected = prev[axis] + 0.25 * (curr[axis] - prev[axis]);
            assert!((quarter[axis] - expected).abs() < 1e-12);
        }

        assert_eq!(entity.is_alive(game), Some(true));
        game.mobs.iter_mut().find(|m| m.id == 12).unwrap().health = 0.0;
        assert_eq!(entity.is_alive(game), Some(false));

        let stale = EntityRef::new(WorldEpoch::new(entity.epoch().get() + 1), entity.id());
        assert_eq!(stale.previous_position(game), None);
        assert_eq!(stale.previous_rotation(game), None);
        assert_eq!(stale.position_at(game, 0.5), None);
        assert_eq!(stale.is_alive(game), None);
    });
}

#[test]
#[ignore = "daily"]
fn kinds_without_stored_previous_rotation_return_none() {
    use super::super::commands::OtherEntity;
    with_game(|game| {
        game.others.push(OtherEntity {
            attachment_lifetime: Default::default(),
            join: Default::default(),
            id: 14,
            kind: "minecraft:marker".into(),
            position: Vec3::new(2.0, 64.0, 3.0),
            yaw: 45.0,
            pitch: 10.0,
            item_transformation: None,
            interaction: None,
            knot_check: None,
            eye: None,
        });
        let marker = game.entity(14).expect("marker handle");
        assert_eq!(marker.previous_position(game), Some([2.0, 64.0, 3.0]));
        assert_eq!(marker.previous_rotation(game), None);
        assert_eq!(marker.is_alive(game), Some(true));

        let mut orb = horizon_client::entities::ExperienceOrb::new(
            15,
            Vec3::new(6.0, 65.0, 8.0),
            Vec3::ZERO,
            5,
        );
        orb.previous = Vec3::new(4.0, 65.0, 8.0);
        orb.rotation = [120.0, 5.0];
        game.orbs.push(orb);
        let orb_ref = game.entity(15).expect("orb handle");
        assert_eq!(orb_ref.previous_position(game), Some([4.0, 65.0, 8.0]));
        assert_eq!(orb_ref.position_at(game, 0.5), Some([5.0, 65.0, 8.0]));
        assert_eq!(orb_ref.previous_rotation(game), None);
        assert_eq!(orb_ref.is_alive(game), Some(true));
    });
}

#[test]
#[ignore = "daily"]
fn client_previous_pose_and_is_alive() {
    use super::super::execution_role::ExecutionRole;
    with_game(|game| {
        game.options.execution_role = ExecutionRole::Client;
        game.options.dedicated = None;
        let (client, _server) = Pipe::pair();
        game.connect_local(client, "PreviousPoseClient").unwrap();
        let remote = game.remote.as_mut().unwrap();
        remote.logged_in = true;
        remote.entity_id = 7;
        remote.profile = 42;
        game.player = Some(PlayerMotion::new(game.motion, Vec3::new(10.0, 64.0, 2.0)).unwrap());
        game.previous_position = Vec3::new(8.0, 64.0, 2.0);
        game.rope_rot_old = (45.0, -10.0);
        game.yaw = 90.0;
        game.pitch = 5.0;

        let player = game.entity(7).expect("client player handle");
        assert_eq!(player.previous_position(game), Some([8.0, 64.0, 2.0]));
        assert_eq!(player.position(game), Some([10.0, 64.0, 2.0]));
        assert_eq!(player.position_at(game, 0.5), Some([9.0, 64.0, 2.0]));
        assert_eq!(player.previous_rotation(game), Some([45.0, -10.0]));
        assert_eq!(player.rotation(game), Some([90.0, 5.0]));
        assert_eq!(player.is_alive(game), Some(true));

        game.player.as_mut().unwrap().health.dead = true;
        assert_eq!(player.is_alive(game), Some(false));

        game.spawn_entity(15, 15, "minecraft:zombie", [2.0, 64.0, 0.0], [0.0; 3]);
        let zombie = game.entity(15).expect("client zombie handle");
        assert_eq!(zombie.is_alive(game), Some(true));
        game.mobs.iter_mut().find(|m| m.id == 15).unwrap().health = 0.0;
        assert_eq!(zombie.is_alive(game), Some(false));
        game.mobs.iter_mut().find(|m| m.id == 15).unwrap().removed = true;
        assert_eq!(zombie.is_alive(game), None);
    });
}

#[test]
#[ignore = "daily"]
fn boat_and_stand_previous_rotation_uses_stored_previous_pitch() {
    use horizon_client::entities::ArmorStand;
    with_game(|game| {
        let mut boat =
            crate::game::boats::Boat::new(21, "oak".into(), Vec3::new(0.5, 64.0, 0.5), 0.0);
        boat.pitch = 30.0;
        boat.previous_pitch = 10.0;
        game.boats.push(boat);
        let boat_ref = game.entity(21).expect("boat handle");
        // The stored tick-start pitch, not the current pitch.
        assert_eq!(boat_ref.previous_rotation(game), Some([0.0, 10.0]));

        let mut stand = ArmorStand::new(22, Vec3::new(2.5, 64.0, 0.5), 45.0);
        stand.pitch = -20.0;
        stand.previous_pitch = 5.0;
        game.armor_stands.push(stand);
        let stand_ref = game.entity(22).expect("stand handle");
        assert_eq!(stand_ref.previous_rotation(game), Some([45.0, 5.0]));
    });
}

#[test]
#[ignore = "daily"]
fn acting_guest_previous_pose_reads_the_guest_record_not_the_outer_player() {
    with_game(|game| {
        game.player = Some(PlayerMotion::new(game.motion, Vec3::new(102.0, 64.0, 50.0)).unwrap());
        game.previous_position = Vec3::new(0.0, 64.0, 0.0);
        game.rope_rot_old = (11.0, 12.0);
        // Not `bind_local_player`: registering the LocalPlayer residency
        // for id 1 as well as the guest's panics on the duplicate id.
        game.player.as_mut().unwrap().entity_id = 1;
        game.lan_acting_entity = Some(1);
        game.lan_acting_uuid = Some(1);
        game.lan_acting = Some(7);
        game.lan_acting_name = Some("GuestPreviousPose".into());
        bind_acting_guest(game);
        game.lan
            .as_mut()
            .unwrap()
            .hub
            .guests
            .update(0, |g| g.previous_position = [100.0, 64.0, 50.0]);

        let guest = game.entity(1).expect("acting guest handle");
        assert_eq!(guest.previous_position(game), Some([100.0, 64.0, 50.0]));
        assert_eq!(guest.position_at(game, 0.5), Some([101.0, 64.0, 50.0]));
        // The guest record stores no previous rotation; the outer player's
        // `rope_rot_old` must not answer for the guest.
        assert_eq!(guest.previous_rotation(game), None);
    });
}

#[test]
#[ignore = "daily"]
fn level_entity_by_uuid_resolves_in_place_and_refuses_parked_other_and_stale() {
    use crate::game::execution_role::ExecutionRole;
    use mod_api::{DimensionKey, EntityUuid, Host};

    with_game(|game| {
        let _phase = mod_api::__private::PhaseOwner::scope(mod_api::__private::ModPhase::World);
        let kind = game.res.mob_types().get("minecraft:pig").unwrap().clone();
        game.mobs.push(Mob::new(90, kind, Vec3::ZERO, 0.0));
        let pig = game.entity(90).expect("spawned pig handle");
        let uuid = EntityUuid(pig.uuid(game).expect("pig UUID"));
        let overworld = game.level("minecraft:overworld").expect("overworld handle");
        let stale = LevelRef::new(
            WorldEpoch::new(overworld.epoch().get() + 1),
            overworld.dimension(),
        );

        // Resolves through the in-place level handle; another level and stale handle return None.
        let host: &dyn Host = game;
        assert_eq!(overworld.entity_by_uuid(host, uuid), Some(pig));
        assert_eq!(overworld.entity_by_uuid(host, EntityUuid(u128::MAX)), None);
        assert_eq!(
            LevelRef::new(overworld.epoch(), DimensionKey::NETHER).entity_by_uuid(host, uuid),
            None
        );
        assert_eq!(stale.entity_by_uuid(host, uuid), None);

        // Parking the overworld by switching to the nether makes both the parked overworld
        // handle and the active nether handle return None for the overworld pig.
        assert!(
            game.enter_command_level(super::super::Dim::Nether)
                .is_some()
        );
        let nether = game.level("minecraft:the_nether").expect("nether handle");
        let host: &dyn Host = game;
        assert_eq!(overworld.entity_by_uuid(host, uuid), None);
        assert_eq!(nether.entity_by_uuid(host, uuid), None);

        // Switching back restores lookup through the overworld handle, while a client role refuses.
        assert!(
            game.enter_command_level(super::super::Dim::Overworld)
                .is_some()
        );
        assert_eq!(overworld.entity_by_uuid(game, uuid), Some(pig));
        game.options.execution_role = ExecutionRole::Client;
        assert_eq!(overworld.entity_by_uuid(game, uuid), None);
    });
}

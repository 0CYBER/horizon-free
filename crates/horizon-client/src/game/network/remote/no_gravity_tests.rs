use horizon_core::position::BlockPos;
use horizon_protocol::{
    entity_data::{Value, serializer},
    item::Stack,
    packets::play::{self, Clientbound as C},
};

/// `Entity.DATA_NO_GRAVITY` (index 5) applies to remote mobs, dropped items, and
/// `pending_items` whose stack arrives later (in the same packet or a later packet),
/// keeping flagged entities suspended between position updates until cleared.
#[test]
#[ignore = "daily"]
fn client_applies_no_gravity_to_mobs_dropped_items_and_pending_items() {
    super::super::native_entity_refs::tests::with_client_game(|game| {
        let (client, _server) = horizon_protocol::connection::Pipe::pair();
        game.connect_local(client, "no-gravity").unwrap();
        let (item_kind, pig_kind, stone_id) = {
            let r = game.remote.as_ref().unwrap();
            let entities = r.builtin.registries.get("minecraft:entity_type").unwrap();
            let items = r.builtin.registries.get("minecraft:item").unwrap();
            (
                entities.id("minecraft:item").unwrap(),
                entities.id("minecraft:pig").unwrap(),
                items.id("minecraft:stone").unwrap(),
            )
        };
        let add = |id: i32, kind: i32, x: f64| {
            C::AddEntity(play::AddEntity {
                id,
                uuid: id as u128,
                kind,
                position: [x, 70.0, 0.5],
                velocity: [0.0; 3],
                pitch: 0,
                yaw: 0,
                head_yaw: 0,
                data: 0,
            })
        };
        // Spawn two dropped items (one gets index 5 before stack in the same packet,
        // the other gets index 5 in a separate packet before stack) and a pig.
        game.handle_packet(add(101, item_kind, 0.5)).unwrap();
        game.handle_packet(add(102, item_kind, 2.5)).unwrap();
        game.handle_packet(add(103, pig_kind, 4.5)).unwrap();

        let stone = Some(Stack::new(stone_id, 1));
        // Item 101: DATA_NO_GRAVITY arrives before DATA_ITEM in the same packet.
        game.handle_packet(C::SetEntityData(play::SetEntityData {
            id: 101,
            values: vec![
                (5, serializer::BOOLEAN, Value::Bool(true)),
                (8, serializer::ITEM_STACK, Value::Item(stone.clone())),
            ],
        }))
        .unwrap();
        // Item 102: DATA_NO_GRAVITY arrives in an earlier packet while still pending.
        game.handle_packet(C::SetEntityData(play::SetEntityData {
            id: 102,
            values: vec![(5, serializer::BOOLEAN, Value::Bool(true))],
        }))
        .unwrap();
        assert!(game.remote.as_ref().unwrap().pending_items[&102].no_gravity);
        game.handle_packet(C::SetEntityData(play::SetEntityData {
            id: 102,
            values: vec![(8, serializer::ITEM_STACK, Value::Item(stone))],
        }))
        .unwrap();
        // Mob 103: DATA_NO_GRAVITY true.
        game.handle_packet(C::SetEntityData(play::SetEntityData {
            id: 103,
            values: vec![(5, serializer::BOOLEAN, Value::Bool(true))],
        }))
        .unwrap();

        assert!(
            game.dropped
                .iter()
                .find(|d| d.id == 101)
                .unwrap()
                .no_gravity
        );
        assert!(
            game.dropped
                .iter()
                .find(|d| d.id == 102)
                .unwrap()
                .no_gravity
        );
        let pig = game.mobs.iter().find(|m| m.id == 103).unwrap();
        assert!(pig.no_gravity);
        assert_eq!(pig.gravity(), 0.0);

        // Tick several times without any server position update: flagged entities stay suspended.
        for _ in 0..5 {
            game.tick_remote_entities(true);
        }
        assert_eq!(
            game.dropped
                .iter()
                .find(|d| d.id == 101)
                .unwrap()
                .position
                .y,
            70.0
        );
        assert_eq!(
            game.dropped
                .iter()
                .find(|d| d.id == 102)
                .unwrap()
                .position
                .y,
            70.0
        );
        assert_eq!(
            game.mobs.iter().find(|m| m.id == 103).unwrap().position.y,
            70.0
        );

        // Clearing NoGravity reaches both dropped items and the mob, and items resume falling.
        for id in [101, 102, 103] {
            game.handle_packet(C::SetEntityData(play::SetEntityData {
                id,
                values: vec![(5, serializer::BOOLEAN, Value::Bool(false))],
            }))
            .unwrap();
        }
        assert!(
            !game
                .dropped
                .iter()
                .find(|d| d.id == 101)
                .unwrap()
                .no_gravity
        );
        assert!(
            !game
                .dropped
                .iter()
                .find(|d| d.id == 102)
                .unwrap()
                .no_gravity
        );
        let pig = game.mobs.iter().find(|m| m.id == 103).unwrap();
        assert!(!pig.no_gravity);
        assert!(pig.gravity() > 0.0);

        for _ in 0..5 {
            game.tick_remote_entities(true);
        }
        assert!(
            game.dropped
                .iter()
                .find(|d| d.id == 101)
                .unwrap()
                .position
                .y
                < 70.0,
            "dropped item falls once NoGravity is cleared"
        );
    });
}

#[test]
#[ignore = "daily"]
fn a_falling_block_waits_for_the_server_to_clear_no_gravity() {
    super::super::native_entity_refs::tests::with_client_game(|game| {
        let (client, _server) = horizon_protocol::connection::Pipe::pair();
        game.connect_local(client, "no-gravity").unwrap();
        let kind = game
            .remote
            .as_ref()
            .unwrap()
            .builtin
            .registries
            .get("minecraft:entity_type")
            .unwrap()
            .id("minecraft:falling_block")
            .unwrap();
        let sand = game
            .pack
            .assets
            .registry
            .default_state("minecraft:sand")
            .unwrap();
        game.handle_packet(C::AddEntity(play::AddEntity {
            id: 101,
            uuid: 101,
            kind,
            position: [0.5, 70.0, 0.5],
            velocity: [0.0; 3],
            pitch: 0,
            yaw: 0,
            head_yaw: 0,
            data: sand.0 as i32,
        }))
        .unwrap();
        game.handle_packet(C::SetEntityData(play::SetEntityData {
            id: 101,
            values: vec![
                (5, serializer::BOOLEAN, Value::Bool(true)),
                (8, serializer::BLOCK_POS, Value::Pos([3, 80, -7])),
            ],
        }))
        .unwrap();

        // No position updates arrive between these ticks.
        for _ in 0..5 {
            game.tick_remote_entities(true);
        }
        assert_eq!(game.falling[0].position.y, 70.0);

        game.handle_packet(C::SetEntityData(play::SetEntityData {
            id: 101,
            values: vec![(5, serializer::BOOLEAN, Value::Bool(false))],
        }))
        .unwrap();
        game.tick_remote_entities(true);
        assert_eq!(game.falling[0].position.y, 69.96);
        assert_eq!(game.falling[0].start_pos, BlockPos::new(3, 80, -7));
    });
}

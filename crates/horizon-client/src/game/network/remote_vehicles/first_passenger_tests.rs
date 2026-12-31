use crate::game::{
    Game, native_client_session::tests::logged_client, native_entity_refs::tests::with_client_game,
};
use horizon_protocol::{
    item::Stack,
    packets::play::{self, Clientbound as C, Serverbound as S},
};

fn id_of(game: &Game<'_>, registry: &str, name: &str) -> i32 {
    let builtin = &game.remote.as_ref().unwrap().builtin;
    builtin.get(registry).unwrap().id(name).unwrap()
}

fn add(game: &mut Game<'_>, id: i32, uuid: u128, name: &str) {
    let kind = id_of(game, "minecraft:entity_type", name);
    game.handle_packet(C::AddEntity(play::AddEntity {
        id,
        uuid,
        kind,
        position: [0.0, 64.0, 0.0],
        velocity: [0.0; 3],
        pitch: 0,
        yaw: 0,
        head_yaw: 0,
        data: 0,
    }))
    .unwrap();
}

/// This client on a saddled horse (id 31, UUID 1) behind an item display (id 32, UUID 2).
fn with_display_in_front(test: impl FnOnce(&mut Game<'_>)) {
    with_client_game(|game| {
        let _server = logged_client(game);
        add(game, 31, 1, "minecraft:horse");
        let item = id_of(game, "minecraft:item", "minecraft:saddle");
        game.handle_packet(C::SetEquipment(play::SetEquipment {
            id: 31,
            slots: vec![(7, Some(Stack::new(item, 1)))],
        }))
        .unwrap();
        add(game, 32, 2, "minecraft:item_display");
        seat(game, 31, vec![32, 7]);
        assert_eq!(game.riding, Some(31));
        assert!(!drives(game), "the display is the first passenger");
        test(game);
    });
}

fn seat(game: &mut Game<'_>, vehicle: i32, passengers: Vec<i32>) {
    game.handle_packet(C::SetPassengers(play::SetPassengers {
        vehicle,
        passengers,
    }))
    .unwrap();
}

fn remove(game: &mut Game<'_>, id: i32) {
    game.handle_packet(C::RemoveEntities(play::RemoveEntities { ids: vec![id] }))
        .unwrap();
}

/// `LocalPlayer.sendChanges`: the horse is this client's to move.
fn drives(game: &Game<'_>) -> bool {
    matches!(game.remote_vehicle_packets()[..], [S::MoveVehicle(_)])
}

/// #27976: `EntityLookup.add` leaves an entity whose UUID is taken out of `byId`, so
/// `handleSetEntityPassengersPacket` skips it and the player behind it is the horse's first
/// passenger, which `AbstractHorse.getControllingPassenger` gives the reins.
#[test]
#[ignore = "daily"]
fn an_entity_with_a_taken_uuid_does_not_take_the_reins() {
    with_display_in_front(|game| {
        remove(game, 32);
        add(game, 32, 1, "minecraft:item_display");
        seat(game, 31, vec![32, 7]);
        assert!(drives(game));
        add(game, 32, 42, "minecraft:item_display");
        assert!(game.remote.as_ref().unwrap().tracked(32).is_none());
        // The UUID is free again once its holder leaves.
        remove(game, 31);
        add(game, 32, 1, "minecraft:item_display");
        assert!(game.remote.as_ref().unwrap().tracked(32).is_some());
    });
}

/// #27976: `Entity.setRemoved` and a new vehicle's `startRiding` both take a passenger off its
/// vehicle's list (`Entity.removePassenger`), and the player behind it gets the reins.
#[test]
#[ignore = "daily"]
fn the_reins_pass_to_the_player_when_the_passenger_before_it_leaves() {
    with_display_in_front(|game| {
        remove(game, 32);
        assert!(drives(game), "the display left the level");
    });
    with_display_in_front(|game| {
        add(game, 33, 3, "minecraft:item_display");
        seat(game, 33, vec![32]);
        assert!(drives(game), "the display rides another entity");
    });
}

/// #27976: a server can give a llama a saddle whose equippable component
/// allows it. A regular saddle in that slot does not give the rider control.
#[test]
#[ignore = "daily"]
fn a_llama_with_a_matching_saddle_sends_vehicle_moves() {
    use horizon_protocol::item::{WirePatch, component::EQUIPPABLE};

    with_client_game(|game| {
        let _server = logged_client(game);
        add(game, 31, 1, "minecraft:llama");
        seat(game, 31, vec![7]);
        let item = id_of(game, "minecraft:item", "minecraft:saddle");
        let equip = |game: &mut Game<'_>, stack| {
            game.handle_packet(C::SetEquipment(play::SetEquipment {
                id: 31,
                slots: vec![(7, stack)],
            }))
            .unwrap();
        };
        let mut actual = Vec::new();
        let mut check = |game: &mut Game<'_>, stack, expected| {
            equip(game, Some(stack));
            actual.push([drives(game), game.jumpable_mount()]);
            let keys = horizon_client::sprint::Keys {
                jump: true,
                ..Default::default()
            };
            let index = game.mount_index().unwrap();
            game.charge_mount_jump(index, keys);
            game.charge_mount_jump(index, keys);
            assert_eq!(game.mount_jump_charging(), expected);
        };
        let patched = |patch: Vec<u8>| {
            let mut saddle = Stack::new(item, 1);
            (saddle.added, saddle.removed) = WirePatch::decode(&patch).unwrap();
            saddle.wire = WirePatch(Some(patch.into()));
            saddle
        };
        check(game, Stack::new(item, 1), false);
        // Equippable.STREAM_CODEC: saddle slot, no sound, asset, overlay or
        // entity restrictions, five flags and no shearing sound.
        let patch = vec![1, 0, EQUIPPABLE as u8, 11, 7, 0, 0, 0, 0, 1, 1, 1, 1, 0, 0];
        check(game, patched(patch), true);
        check(game, patched(vec![0, 1, EQUIPPABLE as u8]), false);
        assert_eq!(actual, [[false, false], [true, true], [false, false]]);
        if let Some(path) = std::env::var_os("HORIZON_LLAMA_CONTROL_REFERENCE") {
            let expected: Vec<[bool; 2]> =
                serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
            assert_eq!(actual, expected);
        }
        equip(game, None);
        assert!(!drives(game));
    });
}

/// An integrated client retains its prepared item table when the server reloads tags.
#[test]
#[ignore = "daily"]
fn a_reload_can_allow_an_ordinary_saddle_on_a_llama() {
    with_client_game(|game| {
        let _server = logged_client(game);
        add(game, 31, 1, "minecraft:llama");
        seat(game, 31, vec![7]);
        let index = game.mount_index().unwrap();
        game.mobs[index].extra.set_saddled(true);
        assert!(!drives(game));
        let llama = id_of(game, "minecraft:entity_type", "minecraft:llama");
        let set_tag = |game: &mut Game<'_>, members| {
            let remote = game.remote.as_mut().unwrap();
            std::sync::Arc::make_mut(&mut remote.registries)
                .tags
                .entry("minecraft:entity_type".into())
                .or_default()
                .insert("minecraft:can_equip_saddle".into(), members);
        };
        set_tag(game, vec![llama]);
        assert!(drives(game));
        set_tag(game, vec![]);
        assert!(!drives(game));
    });
}

use super::ItemStack;
use crate::game::{Audio, Game, Options, Progress, Settings, load_resources};
use horizon_client::chunk::Chunk;
use horizon_client::lan::{Joined, Out, PlayerSender, guest::Guest};
use horizon_core::position::ChunkPos;
use horizon_protocol::packets::{
    configuration::ClientInformation,
    play::{self, Clientbound, Serverbound},
};
use std::sync::{Arc, atomic::AtomicI32, mpsc};

// Actual registered guest packet route, with real loaded block facts.
fn placement_control(check_start: Option<bool>) {
    let root = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
    let settings = Settings::default();
    let loaded = load_resources(
        horizon_assets::resource_source::ResourceRoot::directory(root.clone()),
        Vec::new(),
        None,
        &root,
        &settings,
        std::time::Instant::now(),
        false,
        crate::game::execution_role::ExecutionRole::IntegratedServer,
        &Progress::new(),
        &mut |_, _| unreachable!(),
    )
    .unwrap();
    let mut options = Options::parse(std::iter::empty()).unwrap().unwrap();
    options.resources = root.clone();
    options.game_dir = Some(
        std::env::temp_dir().join(format!("horizon-use-cooldown-unit-{}", std::process::id())),
    );
    options.execution_role = crate::game::execution_role::ExecutionRole::IntegratedServer;
    let mut game = Game::new(
        &loaded.resources,
        loaded.pack,
        loaded.gui.unwrap(),
        options,
        settings,
        Audio::silent(&horizon_assets::resource_source::ResourceSource::directory(
            root.clone(),
        )),
        None,
    )
    .unwrap();
    game.build_registries();
    game.set_allow_commands(true);
    let stone = game
        .pack
        .assets
        .registry
        .default_state("minecraft:stone")
        .unwrap()
        .0;
    let mut chunk = Chunk::empty(0, 0);
    for x in 0..16 {
        for z in 0..16 {
            chunk.set(x, 199, z, stone);
        }
    }
    game.world.chunks.insert((0, 0), Arc::new(chunk));
    game.block_ticks
        .add_empty_chunk(ChunkPos::new(0, 0))
        .unwrap();
    assert!(game.run_command("forceload add 0 0"));
    super::host_action_test(&mut game, "use-cooldown-test", 2);
    let (tx, rx) = mpsc::channel();
    let mut guest = Guest::new(
        Joined {
            conn: 2,
            uuid: 331,
            name: "SwingGuest".into(),
            properties: Vec::new(),
            info: ClientInformation::new(2),
            brand: "test".into(),
            sender: PlayerSender::new(tx, Arc::default()),
            latency: Arc::new(AtomicI32::new(0)),
            address: "127.0.0.1:25565".parse().unwrap(),
            expected: false,
        },
        2,
        [4.5, 200.0, 4.5],
        2,
    );
    guest.dimension = "minecraft:overworld".into();
    guest.placed = true;
    guest.loaded = true;
    guest.inventory[0] = Some(ItemStack::new("minecraft:stone", 16));
    guest.selected = 0;

    game.lan.as_mut().unwrap().hub.guests.push(guest);
    assert_eq!(game.lan.as_mut().unwrap().hub.guests[0].uuid, 331);
    assert!(
        game.lan.as_mut().unwrap().hub.guests[0].placed
            && game.lan.as_mut().unwrap().hub.guests[0].loaded
    );
    assert_eq!(game.lan.as_mut().unwrap().hub.guests[0].game_mode, 0);
    let mut planks = ItemStack::new("minecraft:oak_planks", 5);
    planks.data_mut().set_other(
        "minecraft:use_cooldown",
        Some(horizon_core::nbt::Tag::compound([
            ("seconds", horizon_core::nbt::Tag::Float(30.0f32.to_bits())),
            (
                "cooldown_group",
                horizon_core::nbt::Tag::String("probe:group".into()),
            ),
        ])),
    );
    game.lan
        .as_mut()
        .unwrap()
        .hub
        .guests
        .update(0, |guest| guest.inventory[0] = Some(planks));
    let use_on = |x, sequence| {
        Serverbound::UseItemOn(play::UseItemOn {
            hand: 0,
            pos: [x, 199, 6],
            face: 1,
            cursor: [0.5, 1.0, 0.5],
            inside: false,
            world_border: false,
            sequence,
        })
    };
    assert!(game.world.is_air(game.world.block(5, 200, 6)));
    if check_start.is_none() {
        let mut stick = game.lan.as_mut().unwrap().hub.guests[0].inventory[0]
            .as_ref()
            .unwrap()
            .clone();
        stick.item = "minecraft:stick".into();
        stick.count = 1;
        game.lan
            .as_mut()
            .unwrap()
            .hub
            .guests
            .update(0, |guest| guest.inventory[0] = Some(stick));
        game.lan_guest_packet(2, use_on(5, 1));
        assert!(
            game.world.is_air(game.world.block(5, 200, 6)),
            "failed stick use"
        );
        assert!(
            !game.lan.as_mut().unwrap().play[&2]
                .cooldowns
                .is_on_cooldown("probe:group")
        );
        let mut planks = game.lan.as_mut().unwrap().hub.guests[0].inventory[0]
            .as_ref()
            .unwrap()
            .clone();
        planks.item = "minecraft:oak_planks".into();
        planks.count = 5;
        game.lan
            .as_mut()
            .unwrap()
            .hub
            .guests
            .update(0, |guest| guest.inventory[0] = Some(planks));
    }
    game.lan_guest_packet(2, use_on(5, 2));
    let oak = game
        .pack
        .assets
        .registry
        .default_state("minecraft:oak_planks")
        .unwrap();
    assert_eq!(game.world.block(5, 200, 6), oak, "actual first placement");
    assert_eq!(
        game.lan.as_mut().unwrap().hub.guests[0].inventory[0]
            .as_ref()
            .unwrap()
            .count,
        4
    );
    assert!(
        game.lan.as_mut().unwrap().play.contains_key(&2),
        "real acting guest context installed"
    );
    if check_start == Some(true) {
        assert!(
            game.lan.as_mut().unwrap().play[&2]
                .cooldowns
                .is_on_cooldown("probe:group"),
            "successful use starts the actual guest's group"
        );
        assert!(rx.try_iter().any(|out| {
            let bodies = match out { Out::Packet(body) => vec![body], Out::Packets(bodies) => bodies, Out::Disconnect(_) => panic!("disconnect") };
            bodies.iter().any(|body| {
                let mut r = horizon_protocol::buf::Reader::new(body);
                matches!(Clientbound::decode(r.varint().unwrap(),r.rest()), Ok(Clientbound::Cooldown(p)) if p.group == "probe:group" && p.duration == 600)
            })
        }), "existing helper's actual cooldown packet");
    } else if check_start == Some(false) {
        game.lan_guest_packet(2, use_on(6, 2));
        assert!(
            game.world.is_air(game.world.block(6, 200, 6)),
            "same-group second placement is rejected"
        );
        assert_eq!(
            game.lan.as_mut().unwrap().hub.guests[0].inventory[0]
                .as_ref()
                .unwrap()
                .count,
            4
        );
    }
}
#[test]
#[ignore = "daily"]
fn failed_stick_use_keeps_group_available_for_placement() {
    placement_control(None);
}
#[test]
#[ignore = "daily"]
fn actual_guest_placement_starts_its_cooldown() {
    placement_control(Some(true));
}
#[test]
#[ignore = "daily"]
fn actual_guest_second_placement_is_rejected() {
    placement_control(Some(false));
}

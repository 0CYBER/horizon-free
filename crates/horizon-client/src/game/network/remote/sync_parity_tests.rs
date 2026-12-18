//! Connected-client probe for tools/test_remote_sync_parity.py. No server corrections
//! arrive between input and observation; ClientTickEnd fences the loopback packets.
use super::super::*;
use super::{connect_menu_test, spawn_menu_test};
use crate::game::{Hit, native_entity_refs::tests::with_client_game, stations};
use horizon_protocol::connection::ConnReader;
use serde_json::json;

fn receive(reader: &mut ConnReader) -> Vec<S> {
    let mut packets = Vec::new();
    loop {
        let (id, body) = reader.recv().unwrap();
        let packet = S::decode(id, &body).unwrap();
        if matches!(packet, S::ClientTickEnd(_)) {
            return packets;
        }
        packets.push(packet);
    }
}

fn flush(game: &Game<'_>, reader: &mut ConnReader) -> Vec<S> {
    game.send(S::ClientTickEnd(Empty));
    receive(reader)
}

fn ready(game: &mut Game<'_>) {
    game.handle_packet(C::PlayerPosition(play::PlayerPosition {
        teleport: 1,
        position: [0.5, 64.0, 3.5],
        delta: [0.0; 3],
        yaw: 0.0,
        pitch: 0.0,
        relatives: 0,
    }))
    .unwrap();
    game.streaming
        .insert_remote(&mut game.world, Chunk::empty(0, 0));
    let r = game.remote.as_mut().unwrap();
    r.loaded_sent = true;
    r.level_load.finish();
}

fn slot(game: &mut Game<'_>, container: i32, slot: i16, stack: ItemStack) {
    let item = game.to_network(&Some(stack)).unwrap();
    game.handle_packet(C::ContainerSetSlot(play::ContainerSetSlot {
        container,
        state: 1,
        slot,
        item: Some(item),
    }))
    .unwrap();
}

fn open(game: &mut Game<'_>, name: &str) {
    let menu = game
        .remote
        .as_ref()
        .unwrap()
        .builtin
        .get("minecraft:menu")
        .unwrap()
        .id(name)
        .unwrap();
    game.handle_packet(C::OpenScreen(play::OpenScreen {
        container: 5,
        menu,
        title: Tag::String("Station".into()),
    }))
    .unwrap();
}

fn result(game: &Game<'_>) -> Option<String> {
    game.station_slot(stations::RESULT)
        .as_ref()
        .map(|s| s.item.to_string())
}

fn menus(game: &mut Game<'_>, peer: &mut ConnReader) -> serde_json::Value {
    open(game, "minecraft:smithing");
    for (i, item) in [
        "minecraft:netherite_upgrade_smithing_template",
        "minecraft:diamond_sword",
        "minecraft:netherite_ingot",
    ]
    .into_iter()
    .enumerate()
    {
        slot(game, 5, i as i16, ItemStack::new(item, 1));
    }
    let smithing = result(game);
    assert!(!game.station.as_ref().unwrap().smithing_error);
    slot(game, 5, 3, ItemStack::new("minecraft:diamond", 1));
    let confirmed = result(game);
    slot(game, 5, 1, ItemStack::new("minecraft:diamond_pickaxe", 1));
    assert_eq!(result(game), None);
    assert!(!game.station.as_ref().unwrap().smithing_error);
    for value in [1, 0] {
        game.handle_packet(C::ContainerSetData(play::ContainerSetData {
            container: 5,
            id: 0,
            value,
        }))
        .unwrap();
        assert_eq!(game.station.as_ref().unwrap().smithing_error, value != 0);
    }

    open(game, "minecraft:stonecutter");
    slot(game, 5, 0, ItemStack::new("minecraft:stone", 3));
    assert!(game.menu_session(|menu, env, _| Some(menu.button(env, 0))));
    assert_eq!(game.station.as_ref().unwrap().selected, Some(0));
    let stone = result(game);
    slot(game, 5, 1, ItemStack::new("minecraft:stone_bricks", 1));
    assert_eq!(result(game).as_deref(), Some("minecraft:stone_bricks"));
    assert!(game.click_open_inventory(Some(stations::RESULT), 0, Input::QuickMove));
    let left = game
        .station_slot(stations::INPUT)
        .as_ref()
        .map_or(0, |s| s.count);

    open(game, "minecraft:merchant");
    let stack = |name, count| game.to_network(&Some(ItemStack::new(name, count))).unwrap();
    let offer = play::NetOffer {
        cost_a: stack("minecraft:emerald", 2).into(),
        cost_b: Some(stack("minecraft:book", 1).into()),
        result: stack("minecraft:glass", 3),
        uses: 0,
        max_uses: 12,
        xp: 1,
        special_price: 0,
        demand: 0,
        price_multiplier: 0.0,
        out_of_stock: false,
    };
    game.handle_packet(C::MerchantOffers(play::MerchantOffers {
        container: 5,
        offers: vec![offer],
        level: 1,
        xp: 0,
        show_progress: true,
        can_restock: true,
    }))
    .unwrap();
    game.inventory[9] = Some(ItemStack::new("minecraft:emerald", 8));
    game.inventory[0] = Some(ItemStack::new("minecraft:book", 4));
    assert!(game.merchant_click((0.0, 20.0)));
    let trades: Vec<_> = flush(game, peer)
        .into_iter()
        .filter_map(|p| match p {
            S::SelectTrade(t) => Some(t.item),
            _ => None,
        })
        .collect();
    assert_eq!(trades, [0]);
    let payments = [stations::INPUT, stations::INPUT + 1, stations::RESULT]
        .map(|s| game.station_slot(s).as_ref().map_or(0, |i| i.count));
    let inventory = [9, 0].map(|s| game.inventory[s].as_ref().map_or(0, |i| i.count));
    game.handle_packet(C::ContainerClose(play::ContainerClose { container: 5 }))
        .unwrap();
    json!({"smithing": [smithing, confirmed], "stone": stone, "left": left, "trade": [payments, inventory]})
}

fn aim(game: &mut Game<'_>, x: i32, item: &str) {
    let state = game.pack.assets.registry.default_state(item).unwrap();
    game.world.set(x, 64, 1, state).unwrap();
    game.tick_hit.set(Some(Some(Hit {
        pos: [x, 64, 1],
        face: [0, 1, 0],
        point: [f64::from(x) + 0.5, 65.0, 1.5],
        inside: false,
    })));
}

fn actions(game: &Game<'_>, peer: &mut ConnReader) -> Vec<(i32, i32)> {
    flush(game, peer)
        .into_iter()
        .filter_map(|p| match p {
            S::PlayerAction(a) => Some((a.action, a.pos[0])),
            _ => None,
        })
        .collect()
}

fn mining(game: &mut Game<'_>, peer: &mut ConnReader) -> serde_json::Value {
    game.selected = 0;
    game.player.as_mut().unwrap().ground.on_ground = true;
    let mut tool = ItemStack::new("minecraft:diamond_pickaxe", 1);
    slot(game, 0, 36, tool.clone());
    aim(game, 0, "minecraft:stone");
    game.remote_mining(true);
    game.remote_mining(false);
    assert_eq!(actions(game, peer), [(0, 0)]);
    tool.count = 2;
    slot(game, 0, 36, tool.clone());
    game.remote_mining(false);
    let count = actions(game, peer);
    tool.damage = 3;
    slot(game, 0, 36, tool);
    game.remote_mining(false);
    let damage = actions(game, peer);
    aim(game, 1, "minecraft:torch");
    game.remote_mining(false);
    let instant = actions(game, peer);
    // The held input can still see the tick's hit on the just-broken torch.
    assert!(game.res.facts().is_air(game.world.block(1, 64, 1)));
    game.remote_continue_attack(true);
    assert!(actions(game, peer).is_empty());
    game.remote_continue_attack(false);
    let stop = actions(game, peer);
    json!([count, damage, instant, stop])
}

fn bucket(game: &mut Game<'_>, creative: bool, hand: Hand, x: i32) -> Option<String> {
    game.set_mode_id(i32::from(creative));
    aim(game, x, "minecraft:stone");
    game.with_hand(hand, |g| {
        *g.held_mut() = Some(ItemStack::new("minecraft:powder_snow_bucket", 1))
    });
    assert!(game.remote_use_item_on(hand));
    assert_eq!(&*game.block_name([x, 65, 1]), "minecraft:powder_snow");
    game.with_hand(hand, |g| g.held().map(|s| s.item.to_string()))
}

/// `LivingEntity.aiStep` thaws and refreshes the movement modifier on ServerLevel
/// only. In the clear, the local body must retain both server values independently.
fn frost(game: &mut Game<'_>) {
    let me = game.remote.as_ref().unwrap().entity_id;
    let speed = "minecraft:movement_speed";
    let attribute = game.motion.attributes.id(speed).unwrap().registry_id();
    game.handle_packet(C::UpdateAttributes(play::UpdateAttributes {
        id: me,
        values: vec![play::AttributeSnapshot {
            attribute,
            base: 0.1,
            modifiers: vec![play::AttributeModifier {
                id: "minecraft:powder_snow".into(),
                amount: -0.02,
                operation: 0,
            }],
        }],
    }))
    .unwrap();
    game.spawn_entity(
        90,
        90,
        "minecraft:area_effect_cloud",
        [0.5, 64.0, 3.5],
        [0.0; 3],
    );
    for (riding, frozen) in [(false, 96), (true, 42)] {
        if riding {
            game.handle_packet(C::SetPassengers(play::SetPassengers {
                vehicle: 90,
                passengers: vec![me],
            }))
            .unwrap();
            assert_eq!(game.riding, Some(90));
        }
        game.handle_packet(C::SetEntityData(play::SetEntityData {
            id: me,
            values: vec![(
                7,
                horizon_protocol::entity_data::serializer::INT,
                Value::Int(frozen),
            )],
        }))
        .unwrap();
        game.tick_remote_player(true, false).unwrap();
        let body = game.player.as_ref().unwrap();
        assert_eq!(body.ticks_frozen, frozen);
        assert_eq!(body.attribute(speed).unwrap(), 0.1 - 0.02);
    }
}

/// A mod can cancel death and restore the same guest's health after the
/// server has already sent zero. No Respawn or new position accompanies it.
#[test]
#[ignore = "daily"]
fn restored_health_restarts_the_same_body_after_death_removal() {
    with_client_game(|game| {
        let (mut peer, _writer) = connect_menu_test(game);
        spawn_menu_test(game);
        ready(game);
        flush(game, &mut peer);
        let health = |value| {
            C::SetHealth(play::SetHealth {
                health: value,
                food: 20,
                saturation: 5.0,
            })
        };
        let turn = |game: &mut Game<'_>, peer: &mut ConnReader| {
            game.yaw += 1.0;
            game.tick_remote().unwrap();
            receive(peer)
                .iter()
                .any(|p| matches!(p, S::MovePlayerRot(_) | S::MovePlayerPosRot(_)))
        };
        for _ in 0..2 {
            game.handle_packet(health(0.0)).unwrap();
            for tick in 1..=21 {
                assert_eq!(turn(game, &mut peer), tick < 20, "dead tick {tick}");
            }
            game.handle_packet(health(5.0)).unwrap();
            let body = game.player.as_mut().unwrap();
            let before = body.position.y;
            body.velocity.y = -0.5;
            assert!(turn(game, &mut peer), "the server receives the new look");
            assert!(game.player.as_ref().unwrap().position.y < before);
            assert_eq!(game.screen, Screen::Playing);
        }
    });
}

#[test]
#[ignore = "parity harness: tools/test_remote_sync_parity.py runs it"]
fn connected_player_sync() {
    let Some(path) = std::env::var_os("HORIZON_REMOTE_SYNC_TRACE") else {
        return;
    };
    with_client_game(|game| {
        let (mut peer, _writer) = connect_menu_test(game);
        let spawn = spawn_menu_test(game);
        ready(game);
        flush(game, &mut peer);
        let closes = [
            (Screen::Paused, Some(KeyCode::Escape)),
            (Screen::Inventory, Some(KeyCode::Escape)),
            (Screen::Creative, Some(KeyCode::Escape)),
            (Screen::Creative, Some(KeyCode::KeyE)),
            (Screen::Creative, None),
        ]
        .map(|(screen, key)| {
            game.set_screen(screen);
            if let Some(key) = key {
                game.key_pressed(key, key).unwrap();
                assert_eq!(game.screen, Screen::Playing);
            } else {
                game.toggle_debug_options();
                assert_eq!(game.screen, Screen::DebugOptions);
                game.close_debug_options();
            }
            flush(game, &mut peer)
                .into_iter()
                .filter_map(|p| match p {
                    S::ContainerClose(c) => Some(c.container),
                    _ => None,
                })
                .collect::<Vec<_>>()
        });
        let menus = menus(game, &mut peer);
        let mining = mining(game, &mut peer);
        let buckets = [
            bucket(game, false, Hand::Main, 0),
            bucket(game, false, Hand::Off, 1),
            bucket(game, true, Hand::Main, 2),
        ];
        game.set_mode_id(0);
        game.handle_packet(C::SetHealth(play::SetHealth {
            health: 0.0,
            food: 20,
            saturation: 5.0,
        }))
        .unwrap();
        assert_eq!(game.screen, Screen::Dead);
        flush(game, &mut peer);
        let mut sync = Vec::new();
        for tick in 1..=22 {
            if tick == 21 {
                game.handle_packet(C::ContainerClose(play::ContainerClose { container: 0 }))
                    .unwrap();
            }
            if tick == 22 {
                game.handle_packet(C::Respawn(play::Respawn {
                    spawn: spawn.clone(),
                    keep: 0,
                }))
                .unwrap();
                ready(game);
                flush(game, &mut peer);
            }
            game.yaw = tick as f32;
            game.tick_remote().unwrap();
            let sent = receive(&mut peer);
            if tick >= 19 {
                sync.push(sent.iter().any(|p| {
                    matches!(
                        p,
                        S::MovePlayerRot(_)
                            | S::MovePlayerPosRot(_)
                            | S::MovePlayerPos(_)
                            | S::MovePlayerStatus(_)
                            | S::PlayerInput(_)
                    )
                }));
            }
        }
        frost(game);
        let trace = json!({"closes": closes, "menus": menus, "mining": mining, "buckets": buckets, "sync": sync});
        std::fs::write(path, trace.to_string()).unwrap();
    });
}

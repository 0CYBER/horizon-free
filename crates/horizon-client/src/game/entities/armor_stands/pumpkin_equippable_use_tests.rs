use super::*;
use horizon_client::lan::{Joined, NetConfig, PlayerSender, guest::Guest, hub::HubConfig};
use horizon_core::position::ChunkPos;
use horizon_protocol::packets::{
    configuration::ClientInformation,
    play::{Serverbound, UseItem},
};
use std::sync::{atomic::AtomicI32, mpsc};

#[test]
#[ignore = "daily"]
fn h207_connected_use_item_adopts_actual_pumpkin_equippable_and_preserves_controls() {
    crate::game::native_entity_refs::tests::with_game(|game| {
        game.build_registries();
        game.set_allow_commands(true);
        game.world.chunks.insert(
            (0, 0),
            std::sync::Arc::new(horizon_client::chunk::Chunk::empty(0, 0)),
        );
        game.block_ticks
            .add_empty_chunk(ChunkPos::new(0, 0))
            .unwrap();
        assert!(game.run_command("fill 0 199 0 15 199 15 stone"));
        assert!(game.world.loaded(8, 8));
        game.lan_host(
            crate::game::lan::LanSettings {
                port: 0,
                guest_commands: true,
                force_game_mode: false,
            },
            NetConfig {
                announce: false,
                ..NetConfig::loopback(0, "pumpkin-use-test".into(), 2)
            },
            HubConfig {
                default_game_mode: 0,
                guest_commands: true,
                force_game_mode: false,
                hardcore: false,
                view_distance: 2,
                simulation_distance: 2,
                dimension: "minecraft:overworld".into(),
                allow_flight: false,
                seed: 0,
                max_players: 2,
                integrated: false,
                levels: Default::default(),
                level_seeds: Default::default(),
            },
        )
        .unwrap();
        let (tx, _rx) = mpsc::channel();
        let mut guest = Guest::new(
            Joined {
                conn: 2,
                uuid: 207,
                name: "PumpkinGuest".into(),
                properties: Vec::new(),
                info: ClientInformation::new(2),
                brand: "test".into(),
                sender: PlayerSender::new(tx, Arc::default()),
                latency: Arc::new(AtomicI32::new(0)),
                address: "127.0.0.1:25565".parse().unwrap(),
                expected: false,
            },
            2,
            [8.5, 200.0, 8.5],
            2,
        );
        guest.dimension = "minecraft:overworld".into();
        guest.placed = true;
        guest.loaded = true;
        guest.selected = 0;
        guest.permission = 2;
        game.lan.as_mut().unwrap().hub.guests.push(guest);
        let clock = game.world.game_time;
        let eq = "minecraft:equippable={slot:\"head\"}";
        let marker = "minecraft:custom_data={h207:207}";
        let helmet = "minecraft:diamond_helmet[minecraft:custom_data={old:1}]";
        let mut failures = Vec::new();
        for (i, (label, mode, component, count, old, changed)) in [
        ("empty", "survival", Some(eq), 3, None, true),
        ("swap", "survival", Some(eq), 1, Some(helmet), true),
        ("creative", "creative", Some(eq), 3, None, true),
        ("prototype", "survival", None, 3, None, false),
        ("false", "survival", Some("minecraft:equippable={slot:\"head\",swappable:0b}"), 3, None, false),
        ("binding", "survival", Some(eq), 3, Some("minecraft:diamond_helmet[minecraft:enchantments={\"minecraft:binding_curse\":1},minecraft:custom_data={old:1}]"), false),
        ("same", "survival", Some(eq), 3, Some("minecraft:carved_pumpkin[minecraft:equippable={slot:\"head\"},minecraft:custom_data={h207:207}]"), false),
    ].into_iter().enumerate() {
        let held = format!("minecraft:carved_pumpkin[{}{}{}]", component.unwrap_or(""), if component.is_some() { "," } else { "" }, marker);
        let before = game.as_guest(2, |g| {
            assert_eq!(g.ui.registries.permission, 2);
            assert!(g.run_command("clear @s") || g.inventory.iter().all(Option::is_none));
            g.run_command("item replace entity @s armor.head with air");
            g.run_command(&format!("gamemode {mode}"));
            assert!(g.run_command(&format!("item replace entity @s weapon.mainhand with {held} {count}")));
            if let Some(old) = old { assert!(g.run_command(&format!("item replace entity @s armor.head with {old}"))); }
            assert_eq!(g.player.as_ref().unwrap().position, Vec3::new(8.5, 200.0, 8.5));
            let hand = g.held().unwrap().clone();
            assert_eq!(hand.item.as_ref(), "minecraft:carved_pumpkin");
            assert_eq!(hand.count, count);
            assert!(hand.data().unwrap().other("minecraft:custom_data").is_some());
            let actual = hand.data().unwrap().other("minecraft:equippable");
            assert_eq!(actual.is_some(), component.is_some());
            if let Some(actual) = actual {
                assert_eq!(actual.get("slot"), Some(&horizon_core::nbt::Tag::String("head".into())));
                assert_eq!(actual.get("swappable").and_then(horizon_client::item_data::component_bool), if label == "false" { Some(false) } else { None });
            }
            if label == "binding" { assert_eq!(g.armor[0].as_ref().unwrap().enchantment_level("minecraft:binding_curse"), 1); }
            if label == "same" { assert!(g.armor[0].as_ref().unwrap().same_item_same_components(&hand)); }
            (g.inventory.clone(), g.armor.clone(), hand)
        }).unwrap();
        let sequence = 207 + i as i32;
        game.lan_guest_packet(2, Serverbound::UseItem(UseItem { hand: 0, yaw: 0.0, pitch: 0.0, sequence }));
        assert!(game.lan.as_ref().unwrap().hub.guest(2).unwrap().ack_up_to.get() >= sequence);
        game.as_guest(2, |g| {
            let mut expected_inventory = before.0.clone();
            let mut expected_armor = before.1.clone();
            if changed {
                let mut worn = before.2.clone();
                worn.count = 1;
                expected_armor[0] = Some(worn);
                if label == "swap" { expected_inventory[0] = before.1[0].clone(); }
                else if label == "empty" { expected_inventory[0].as_mut().unwrap().count = 2; }
            }
            if g.inventory != expected_inventory || g.armor != expected_armor {
                failures.push((label, g.inventory.clone(), g.armor.clone()));
            }
            assert_eq!(g.world.game_time, clock);
        }).unwrap();
    }
        assert!(
            failures.is_empty(),
            "actual connected UseItem Equippable adoption failures: {failures:?}"
        );
    });
}

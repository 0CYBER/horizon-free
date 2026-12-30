#[cfg(test)]
mod merchant_restock_tests {
    #[test]
    #[ignore = "daily"]
    fn restock_refreshes_the_open_guest_menu_and_survives_close() {
        let mut resources = None;
        let mut game = super::super::native_machines::tests::server_game(&mut resources);
        game.build_registries();
        game.set_allow_commands(true);
        let rx = super::world_spawn_sync_tests::host_for(&mut game);
        let mut host = game.lan.take().unwrap();
        host.hub
            .guests
            .update(0, |guest| guest.dimension = "minecraft:overworld".into());
        game.lan = Some(host);
        assert!(game.run_command(concat!(
            "summon villager 0.5 80 2.5 {NoAI:1b,Silent:1b,Xp:20,",
            "VillagerData:{profession:\"minecraft:cleric\",level:2,type:\"minecraft:plains\"},",
            "Offers:{Recipes:[{buy:{id:\"minecraft:emerald\",count:4},",
            "sell:{id:\"minecraft:glass\",count:3},uses:12,maxUses:12,",
            "rewardExp:0b,xp:1,priceMultiplier:0f,demand:0,specialPrice:0}]}}"
        )));
        let mob = game.mobs.last().unwrap();
        let id = mob.id;
        let mut session = horizon_client::merchant::Session::new(
            mob.extra.trade.as_ref().unwrap().offers.clone(),
            true,
        );
        session.xp = 20;
        session.level = 2;
        game.lan_open_merchant(
            1,
            super::super::trading::MerchantState {
                session: Box::new(session),
                scroll: 0,
                dragging: false,
                focused: None,
                mob: Some(id),
                name: Some("Restock".into()),
            },
        );
        let offers = || {
            rx.try_iter()
                .filter_map(|out| {
                    let horizon_client::lan::Out::Packet(body) = out else {
                        return None;
                    };
                    let mut reader = horizon_protocol::buf::Reader::new(&body);
                    let id = reader.varint().unwrap();
                    match horizon_protocol::packets::play::Clientbound::decode(id, reader.rest())
                        .unwrap()
                    {
                        horizon_protocol::packets::play::Clientbound::MerchantOffers(packet) => {
                            Some(packet)
                        }
                        _ => None,
                    }
                })
                .collect::<Vec<_>>()
        };
        let opened = offers();
        assert_eq!(opened.len(), 1);
        assert_eq!(opened[0].offers[0].uses, 12);
        let live = game.mobs[0].extra.trade.as_mut().unwrap();
        live.offers[0].uses = 0;
        live.offers[0].demand = 12;
        game.lan.as_mut().unwrap().hub.guests.update(0, |guest| {
            guest
                .effects
                .add(horizon_client::effects::EffectInstance::new(
                    "hero_of_the_village",
                    1000,
                    0,
                ));
        });
        game.merchant_restocked(id);
        let restocked = offers();
        assert_eq!(restocked.len(), 1);
        assert_eq!(restocked[0].offers[0].uses, 0);
        assert_eq!(restocked[0].offers[0].demand, 12);
        assert_eq!(restocked[0].offers[0].special_price, -1);
        assert!(game.lan_merchant_closed(1, Some(opened[0].container)));
        let saved = game.mobs[0].extra.trade.as_ref().unwrap();
        assert_eq!(saved.offers[0].uses, 0);
        assert_eq!(saved.offers[0].demand, 12);
    }
}
#[cfg(test)]
mod merchant_packet_tests {
    //! Vanilla notifyTrade changes the live offer while its frozen owner retains
    //! the last outbound offer packet. No sockets, server loop or world generation.

    #[test]
    #[ignore = "daily"]
    fn merchant_take_keeps_packet_snapshot_until_price_refresh() {
        use horizon_client::lan::{Joined, NetConfig, PlayerSender, guest::Guest};
        use std::sync::{Arc, atomic::AtomicI32, mpsc};

        crate::game::native_entity_refs::tests::with_game(|game| {
            game.world_root = std::env::temp_dir()
                .join(format!("horizon-merchant-packet-{}", std::process::id()));
            game.build_registries();
            game.set_allow_commands(true);

            let mut sync = horizon_client::lan::data::SyncData::empty();
            for (registry, names) in [
                ("minecraft:menu", vec!["minecraft:merchant".to_owned()]),
                (
                    "minecraft:item",
                    vec![
                        "minecraft:air".to_owned(),
                        "minecraft:emerald".to_owned(),
                        "minecraft:glass".to_owned(),
                        "minecraft:rabbit_foot".to_owned(),
                        "minecraft:glowstone".to_owned(),
                    ],
                ),
            ] {
                sync.builtin.registries.insert(
                    registry.to_owned(),
                    horizon_protocol::registry::Ids::from_names(names),
                );
            }
            let sync = Arc::new(sync);
            let net = NetConfig {
                listen: false,
                announce: false,
                ..NetConfig::loopback(0, String::new(), 2)
            };
            let lan = horizon_client::lan::Lan::start_with(sync.clone(), net).unwrap();
            let encoder = horizon_client::lan::chunks::ChunkEncoder::new(
                [] as [(Arc<str>, bool); 0],
                &horizon_protocol::registry::Builtin::default(),
                &[],
                &[],
            );
            let config = horizon_client::lan::hub::HubConfig {
                default_game_mode: 0,
                guest_commands: false,
                force_game_mode: false,
                hardcore: false,
                view_distance: 10,
                simulation_distance: 10,
                dimension: "minecraft:overworld".into(),
                allow_flight: false,
                seed: 0,
                max_players: 20,
                integrated: true,
                levels: Default::default(),
                level_seeds: Default::default(),
            };
            let mut hub = horizon_client::lan::hub::Hub::new(
                lan,
                sync,
                encoder,
                config,
                game.loop_context.clone(),
            );
            let (tx, rx) = mpsc::channel();
            let mut guest = Guest::new(
                Joined {
                    conn: 1,
                    uuid: 1,
                    name: "Test".into(),
                    properties: Vec::new(),
                    info: horizon_protocol::packets::configuration::ClientInformation::new(8),
                    brand: String::new(),
                    sender: PlayerSender::new(tx, Arc::default()),
                    latency: Arc::new(AtomicI32::new(0)),
                    address: "127.0.0.1:1".parse().unwrap(),
                    expected: false,
                },
                1,
                [0.5, 4.0, 0.5],
                8,
            );
            guest.placed = true;
            guest.dimension = "minecraft:overworld".into();
            guest.inventory[0] = Some(horizon_client::items::ItemStack::new(
                "minecraft:emerald",
                8,
            ));
            hub.guests.push(guest);
            game.lan = Some(super::LanHost {
                region_fakes: Vec::new(),
                placing: None,
                hub,
                players_told_left: false,
                braked: std::time::Instant::now(),
                settings: super::LanSettings {
                    port: 0,
                    guest_commands: false,
                    force_game_mode: false,
                },
                play: Default::default(),
                menus: Default::default(),
                broken: Default::default(),
                mob_state: Default::default(),
                poses: Default::default(),
                mob_players: Default::default(),
                owner: None,
                waypoints: Default::default(),
                waypoint_dead: Default::default(),
                silent_mob_revisions: Default::default(),
                border_sent: None,
                commands: Default::default(),
                deferred_commands: Default::default(),
                events: Default::default(),
                quiet: Default::default(),
                far: None,
                native_commands_sent: None,
                sleep_ignored: Default::default(),
                states: Default::default(),
                states_next_entity: None,
                states_prev_next_entity: None,
                joined_early: Default::default(),
                idle_states: Default::default(),
                ender_pearls: Vec::new(),
            });

            use crate::game::trading::MerchantState;
            use horizon_client::{
                items::ItemStack,
                merchant::{ItemCost, MerchantOffer, Session},
            };
            let offer = MerchantOffer {
                base_cost_a: ItemCost {
                    stack: ItemStack::new("minecraft:emerald", 4),
                },
                cost_b: None,
                result: ItemStack::new("minecraft:glass", 3),
                uses: 0,
                max_uses: 100,
                reward_exp: false,
                special_price_diff: 0,
                demand: 0,
                price_multiplier: 0.0,
                xp: 1,
            };
            let mut session = Session::new(vec![offer], true);
            session.xp = 20;
            session.level = 2;
            let kind = game
                .res
                .mob_types()
                .get("minecraft:villager")
                .unwrap()
                .clone();
            let mut mob = horizon_client::mobs::Mob::new(
                77,
                kind,
                horizon_core::geometry::Vec3::new(0.5, 4.0, 2.5),
                0.0,
            );
            mob.extra.trade = Some(Box::new(horizon_client::merchant::Trader {
                xp: 20,
                offers: session.offers.clone(),
                ..Default::default()
            }));
            game.mobs.push(mob);
            game.lan_open_merchant(
                1,
                MerchantState {
                    session: Box::new(session),
                    scroll: 0,
                    dragging: false,
                    focused: None,
                    mob: Some(77),
                    name: Some(crate::text::Text::literal("Packet timing")),
                },
            );
            fn packets(
                rx: &std::sync::mpsc::Receiver<horizon_client::lan::Out>,
            ) -> (
                Vec<horizon_protocol::packets::play::MerchantOffers>,
                Vec<horizon_protocol::packets::play::ContainerSetContent>,
            ) {
                let mut offers = Vec::new();
                let mut contents = Vec::new();
                for out in rx.try_iter() {
                    let horizon_client::lan::Out::Packet(body) = out else {
                        continue;
                    };
                    let mut reader = horizon_protocol::buf::Reader::new(&body);
                    let id = reader.varint().unwrap();
                    match horizon_protocol::packets::play::Clientbound::decode(id, reader.rest())
                        .unwrap()
                    {
                        horizon_protocol::packets::play::Clientbound::MerchantOffers(packet) => {
                            offers.push(packet)
                        }
                        horizon_protocol::packets::play::Clientbound::ContainerSetContent(
                            packet,
                        ) => contents.push(packet),
                        _ => {}
                    }
                }
                (offers, contents)
            }
            let initial = packets(&rx).0;
            assert_eq!(initial.len(), 1);
            assert_eq!(initial[0].offers[0].uses, 0);
            game.lan_select_trade(1, 0);
            assert!(
                packets(&rx).0.is_empty(),
                "selecting does not resend offers"
            );
            let window = initial[0].container;
            // Real ContainerClick on the merchant result slot, through the same
            // native path as the parity harness. Vanilla notifyTrade increments
            // uses/XP but sends no offers until the later reputation AI phase.
            let click = horizon_protocol::packets::play::ContainerClick {
                container: window,
                state: 0,
                slot: 2,
                button: 0,
                input: 0,
                changed: Vec::new(),
                carried: None,
            };
            assert!(game.lan_merchant_click(1, &click));
            let state = &game.lan.as_ref().unwrap().play[&1]
                .merchant
                .as_ref()
                .unwrap()
                .merchant
                .session;
            assert_eq!(state.offers[0].uses, 1);
            assert_eq!(state.xp, 21);
            let (offers, contents) = packets(&rx);
            assert!(
                offers.is_empty(),
                "a take leaves the last offer packet untouched"
            );
            let content = contents.last().expect("take sends real inventory contents");
            assert_eq!(content.items[0].as_ref().unwrap().count, 4);
            assert_eq!(content.items[2].as_ref().unwrap().count, 3);
            assert_eq!(content.carried.as_ref().unwrap().count, 3);
            let second = horizon_protocol::packets::play::ContainerClick {
                state: content.state,
                ..click
            };
            assert!(game.lan_merchant_click(1, &second));
            let (offers, contents) = packets(&rx);
            assert!(offers.is_empty(), "the second take also keeps the snapshot");
            let content = contents.last().expect("second take sends contents");
            assert!(content.items[0].is_none());
            assert!(content.items[2].is_none());
            assert_eq!(content.carried.as_ref().unwrap().count, 6);
            let state = &game.lan.as_ref().unwrap().play[&1]
                .merchant
                .as_ref()
                .unwrap()
                .merchant
                .session;
            assert_eq!(state.offers[0].uses, 2);
            assert_eq!(state.xp, 22);
            // An actual price refresh sends the snapshot even if only uses/XP
            // changed, and even a repeated refresh must reach the client.
            game.lan_merchant_reputation(0);
            assert!(
                packets(&rx).0.is_empty(),
                "unrelated merchants do not refresh this menu"
            );
            game.lan_merchant_reputation(77);
            let refreshed = packets(&rx).0;
            assert_eq!(refreshed.len(), 1);
            assert_eq!(refreshed[0].offers[0].uses, 2);
            assert_eq!(refreshed[0].xp, 22);
            game.lan_merchant_reputation(77);
            assert_eq!(
                packets(&rx).0.len(),
                1,
                "price refresh sends even an unchanged offer"
            );
            assert!(game.lan_merchant_closed(1, Some(window)));
            assert!(packets(&rx).0.is_empty(), "closing does not resend offers");

            // Crossing the real level-two boundary runs updateSpecialPrices while
            // taking the result, so the new level's offers must reach the guest.
            let mut session = Session::new(
                game.mobs[0].extra.trade.as_ref().unwrap().offers.clone(),
                true,
            );
            session.offers[0].uses = 0;
            session.xp = 69;
            session.level = 2;
            session.profession = "minecraft:cleric".into();
            let sequences = Session::sequences_needed(
                &game.stations().trades,
                &session.profession,
                session.level,
            );
            assert!(!sequences.is_empty(), "prepared cleric trade sets exist");
            for id in sequences {
                let random = game.rand_sequences.lend(&id, game.level.seed);
                session.sequences.insert(id, random);
            }
            // The villager owns its XP: a menu click reads it (`merchant_sync_in`).
            game.mobs[0].extra.trade.as_mut().unwrap().xp = 69;
            game.lan.as_mut().unwrap().hub.guests.update(0, |g| {
                g.inventory[0] = Some(ItemStack::new("minecraft:emerald", 8));
                g.carried = None;
            });
            game.lan_open_merchant(
                1,
                MerchantState {
                    session: Box::new(session),
                    scroll: 0,
                    dragging: false,
                    focused: None,
                    mob: Some(77),
                    name: Some(crate::text::Text::literal("Level-up packet timing")),
                },
            );
            let opened = packets(&rx).0;
            assert_eq!(opened.len(), 1);
            game.lan_select_trade(1, 0);
            assert!(packets(&rx).0.is_empty());
            let click = horizon_protocol::packets::play::ContainerClick {
                container: opened[0].container,
                state: 0,
                ..second
            };
            assert!(game.lan_merchant_click(1, &click));
            let (offers, contents) = packets(&rx);
            assert_eq!(offers.len(), 1, "level-up price refresh sends new offers");
            assert_eq!(offers[0].level, 3);
            assert_eq!(offers[0].xp, 70);
            assert_eq!(offers[0].offers[0].uses, 1);
            assert!(offers[0].offers.len() > opened[0].offers.len());
            let content = contents.last().expect("level-up take sends contents");
            assert_eq!(content.items[0].as_ref().unwrap().count, 4);
            assert_eq!(content.carried.as_ref().unwrap().count, 3);
        });
    }
}

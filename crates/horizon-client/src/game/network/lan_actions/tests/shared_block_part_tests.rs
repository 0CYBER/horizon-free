#[test]
#[ignore = "daily"]
fn block_parts_pick_and_use_on_the_server_and_for_a_guest() {
    use super::super::lan::LanSettings;
    use horizon_client::lan::{Joined, NetConfig, PlayerSender, guest::Guest, hub::HubConfig};
    use horizon_protocol::packets::{configuration::ClientInformation, play};
    use mod_api::{
        self, CloneItemStackEvent, Hooks, Host, ItemPart, ItemStack, ServerHost, UseItemOnEvent,
        UseOnEvent, UseWithoutItemEvent,
    };
    use std::sync::{
        Mutex,
        atomic::{AtomicI32, AtomicUsize},
    };

    struct Picker(Arc<Mutex<Vec<(bool, u128, Option<mod_api::GameMode>)>>>);
    #[mod_api::horizon_part]
    impl BlockPart for Picker {
        fn clone_item_stack(
            &self,
            host: &dyn Host,
            event: &mut CloneItemStackEvent<'_>,
        ) -> Option<ItemStack> {
            let player = host.acting_player()?;
            let uuid = player.uuid();
            let mode = player.game_mode(host);
            self.0
                .lock()
                .unwrap()
                .push((event.include_data, uuid, mode));
            if !event.include_data {
                return None;
            }
            let item = match uuid {
                12 => "minecraft:diamond",
                13 => "minecraft:emerald",
                _ => return None,
            };
            Some(mod_api::ItemStack::new(mod_api::__private::item_key(item).unwrap(), 1).unwrap())
        }
    }
    #[derive(Clone)]
    struct User {
        answer: Arc<Mutex<Option<Answer>>>,
        replace_with: Arc<Mutex<Option<horizon_world::registry::BlockStateId>>>,
        empty_answer: Arc<Mutex<Option<Answer>>>,
        empty_food: Arc<Mutex<Option<i32>>>,
        empty_clicks: Arc<Mutex<Vec<(horizon_world::registry::BlockStateId, u128)>>>,
        clicks: Arc<Mutex<Vec<(u128, mod_api::client::first_person::Hand)>>>,
        item_uses: Arc<AtomicUsize>,
    }
    #[mod_api::horizon_part]
    impl BlockPart for User {
        fn use_item_on(
            &self,
            host: &mut dyn ServerHost,
            event: &mut UseItemOnEvent<'_>,
        ) -> Option<Answer> {
            let replacement = self.replace_with.lock().unwrap().take();
            if let Some(state) = replacement {
                let level = host.level("minecraft:overworld").unwrap();
                assert_eq!(
                    level.set_block(
                        host,
                        event.click.pos,
                        state.try_into_api().unwrap(),
                        mod_api::BlockUpdateFlags::KNOWN_SHAPE,
                    ),
                    Ok(true)
                );
            }
            self.clicks
                .lock()
                .unwrap()
                .push((event.click.player, event.click.hand));
            *self.answer.lock().unwrap()
        }
        fn use_without_item(
            &self,
            host: &mut dyn ServerHost,
            event: &mut UseWithoutItemEvent<'_>,
        ) -> Option<Answer> {
            assert_eq!(event.click.hand, mod_api::client::first_person::Hand::Main);
            if let Some(level) = self.empty_food.lock().unwrap().take() {
                let player = host.player(event.click.player).unwrap();
                assert!(player.set_food_level(host, level));
            }
            self.empty_clicks.lock().unwrap().push((
                crate::game::api_values::TryIntoEngine::try_into_engine(&event.state, &()).unwrap(),
                event.click.player,
            ));
            *self.empty_answer.lock().unwrap()
        }
    }
    // The held items' own `Item.useOn`, counted, taking the click.
    #[mod_api::horizon_part]
    impl ItemPart for User {
        fn use_on(&self, _: mod_api::HostSide<'_>, _: &mut UseOnEvent<'_>) -> Option<Answer> {
            self.item_uses
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Some(Answer::SuccessServer)
        }
    }
    struct Mod {
        picks: Arc<Mutex<Vec<(bool, u128, Option<mod_api::GameMode>)>>>,
        user: User,
    }
    #[mod_api::__subscriptions]
    impl Hooks for Mod {
        fn register(&self, r: &mut dyn Registrar, _: &mod_api::RegistrationContext) {
            let block_key = r.block_key("minecraft:stone");
            r.block_part(block_key, Picker(self.picks.clone()));
            let block_key = r.block_key("minecraft:beehive");
            r.block_part(block_key, Picker(self.picks.clone()));
            let block_key = r.block_key("minecraft:chest");
            r.block_part(block_key, Picker(self.picks.clone()));
            let block_key = r.block_key("minecraft:lever");
            r.block_part(block_key, self.user.clone());
            let block_key = r.block_key("minecraft:cauldron");
            r.block_part(block_key, self.user.clone());
            let block_key = r.block_key("minecraft:jukebox");
            r.block_part(block_key, self.user.clone());
            let block_key = r.block_key("minecraft:decorated_pot");
            r.block_part(block_key, self.user.clone());
            let block_key = r.block_key("minecraft:redstone_ore");
            r.block_part(block_key, self.user.clone());
            let block_key = r.block_key("minecraft:chiseled_bookshelf");
            r.block_part(block_key, self.user.clone());
            let block_key = r.block_key("minecraft:cake");
            r.block_part(block_key, self.user.clone());
            let item = r.item_key("minecraft:stick");
            r.item_part(item, self.user.clone());
            let item = r.item_key("minecraft:water_bucket");
            r.item_part(item, self.user.clone());
            let item = r.item_key("minecraft:stone");
            r.item_part(item, self.user.clone());
        }
    }
    let seen = Arc::new(Mutex::new(Vec::new()));
    let user = User {
        answer: Arc::new(Mutex::new(Some(Answer::Success))),
        replace_with: Arc::new(Mutex::new(None)),
        empty_answer: Arc::new(Mutex::new(None)),
        empty_food: Arc::new(Mutex::new(None)),
        empty_clicks: Arc::new(Mutex::new(Vec::new())),
        clicks: Arc::new(Mutex::new(Vec::new())),
        item_uses: Arc::new(AtomicUsize::new(0)),
    };
    let mods: mod_api::Mods = vec![mod_api::ModEntry::new(
        "picker",
        Box::new(Mod {
            picks: seen.clone(),
            user: user.clone(),
        }),
    )]
    .into();
    crate::game::api_values::install_parts(&mods).unwrap();
    mod_platform::testing::with_mods(mods, || {
        with_game(|game| {
            game.options.dedicated = Some(Vec::new());
            game.world
                .chunks
                .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
            let state = |name| game.pack.assets.registry.default_state(name).unwrap();
            let stone = state("minecraft:stone");
            let crop = state("minecraft:wheat");
            let chest = state("minecraft:chest");
            game.world.set(0, 64, 0, stone).unwrap();
            game.world.set(1, 64, 0, crop).unwrap();
            let settings = LanSettings {
                port: 0,
                guest_commands: false,
                force_game_mode: false,
            };
            let net = NetConfig {
                listen: false,
                announce: false,
                lod_distance: 0,
                ..NetConfig::lan(0, String::new(), 2)
            };
            let config = HubConfig {
                default_game_mode: 1,
                guest_commands: false,
                force_game_mode: false,
                hardcore: false,
                view_distance: 2,
                simulation_distance: 2,
                dimension: game.dim.id().to_owned(),
                allow_flight: true,
                seed: 0,
                max_players: 2,
                integrated: true,
                levels: game.level_shapes.clone(),
                level_seeds: game.levels.runtime.seeds(),
            };
            game.lan_host(settings, net, config).unwrap();
            let (tx, _rx) = std::sync::mpsc::channel();
            let mut guest = Guest::new(
                Joined {
                    conn: 12,
                    uuid: 12,
                    name: "guest12".into(),
                    properties: Vec::new(),
                    info: ClientInformation::new(8),
                    brand: String::new(),
                    sender: PlayerSender::new(tx, Arc::new(AtomicUsize::new(0))),
                    latency: Arc::new(AtomicI32::new(0)),
                    address: "127.0.0.1:1".parse().unwrap(),
                    expected: false,
                },
                12,
                [0.5, 64.0, 2.0],
                10,
            );
            guest.placed = true;
            guest.game_mode = 1;
            game.lan.as_mut().unwrap().hub.guests.push(guest);

            // BlockState.useItemOn replaces the template. Only TryWithEmptyHand
            // reaches useWithoutItem, which toggles this lever on the main hand.
            use mod_api::client::first_person::Hand;
            use std::sync::atomic::Ordering::SeqCst;
            let lever = game
                .pack
                .assets
                .registry
                .default_state("minecraft:lever")
                .unwrap();
            let hit = super::super::Hit {
                pos: [0, 64, 4],
                face: [0, 1, 0],
                point: [0.5, 65.0, 4.5],
                inside: false,
            };
            game.world.set(0, 64, 4, lever).unwrap();
            game.inventory[game.selected] =
                Some(horizon_client::items::ItemStack::new("minecraft:stick", 1));
            for (answer, item_uses, powered, swings) in [
                (Answer::Success, 0, false, 1),
                (Answer::SuccessServer, 0, false, 1),
                (Answer::Consume, 0, false, 0),
                (Answer::Pass, 1, false, 1),
                (Answer::Fail, 2, false, 1),
                (Answer::TryWithEmptyHand, 2, true, 1),
            ] {
                *user.answer.lock().unwrap() = Some(answer);
                game.swing = Default::default();
                let before = game.swings_started;
                let empty_before = user.empty_clicks.lock().unwrap().len();
                assert!(game.use_hand(Some(&hit)).unwrap());
                assert_eq!(
                    user.empty_clicks.lock().unwrap().len() - empty_before,
                    usize::from(answer == Answer::TryWithEmptyHand),
                );
                assert_eq!(game.inventory[game.selected].as_ref().unwrap().count, 1);
                assert_eq!(game.swings_started - before, swings);
                assert_eq!(user.item_uses.load(SeqCst), item_uses);
                assert_eq!(game.world.block(0, 64, 4) != lever, powered);
            }
            let calls = user.clicks.lock().unwrap().len();
            game.world.set(0, 64, 4, stone).unwrap();
            assert!(game.use_hand(Some(&hit)).unwrap());
            assert_eq!(user.item_uses.load(SeqCst), 3);
            assert_eq!(user.clicks.lock().unwrap().len(), calls);

            // A block-specific useItemOn is replaced too, before its bucket exchange.
            let cauldron = game
                .pack
                .assets
                .registry
                .default_state("minecraft:cauldron")
                .unwrap();
            let full = game
                .with_props(
                    game.pack
                        .assets
                        .registry
                        .default_state("minecraft:water_cauldron")
                        .unwrap(),
                    &[("level", "3")],
                )
                .unwrap();
            let cauldron_hit = super::super::Hit {
                pos: [5, 64, 4],
                point: [5.5, 65.0, 4.5],
                ..hit
            };
            game.creative = false;
            for (answer, expected, bucket, item_calls) in [
                (Some(Answer::Success), cauldron, "minecraft:water_bucket", 3),
                (None, full, "minecraft:bucket", 3),
                (Some(Answer::Pass), cauldron, "minecraft:water_bucket", 4),
            ] {
                game.world.set(5, 64, 4, cauldron).unwrap();
                game.inventory[game.selected] = Some(horizon_client::items::ItemStack::new(
                    "minecraft:water_bucket",
                    1,
                ));
                *user.answer.lock().unwrap() = answer;
                assert!(game.use_hand(Some(&cauldron_hit)).unwrap());
                assert_eq!(game.world.block(5, 64, 4), expected);
                let held = game.inventory[game.selected].as_ref().unwrap();
                assert_eq!((&*held.item, held.count), (bucket, 1));
                assert_eq!(user.item_uses.load(SeqCst), item_calls);
            }

            // TRY_WITH_EMPTY_HAND still ejects a jukebox's disc, not just its
            // level-only success result: the game owns that side effect.
            let jukebox = game
                .with_props(
                    game.pack
                        .assets
                        .registry
                        .default_state("minecraft:jukebox")
                        .unwrap(),
                    &[("has_record", "true")],
                )
                .unwrap();
            game.world.set(6, 64, 4, jukebox).unwrap();
            game.world.block_entities.insert(
                (6, 64, 4),
                horizon_client::containers::BlockEntity::Jukebox(
                    horizon_client::containers::Jukebox {
                        items: [Some(horizon_client::items::ItemStack::new(
                            "minecraft:music_disc_13",
                            1,
                        ))],
                        ticks: 0,
                        playing: false,
                        song_clock_present: false,
                        loaded_clock: false,
                        playlist_slot: None,
                    },
                ),
            );
            let jukebox_hit = super::super::Hit {
                pos: [6, 64, 4],
                point: [6.5, 65.0, 4.5],
                ..hit
            };
            *user.answer.lock().unwrap() = Some(Answer::TryWithEmptyHand);
            *user.empty_answer.lock().unwrap() = Some(Answer::Success);
            assert!(game.use_hand(Some(&jukebox_hit)).unwrap());
            assert!(matches!(
                game.world.block_entities.get(&(6, 64, 4)),
                Some(horizon_client::containers::BlockEntity::Jukebox(j)) if j.record().is_some()
            ));
            *user.empty_answer.lock().unwrap() = None;
            let calls = user.clicks.lock().unwrap().len();
            assert!(game.use_hand(Some(&jukebox_hit)).unwrap());
            assert_eq!(user.clicks.lock().unwrap().len(), calls + 1);
            assert!(matches!(
                game.world.block_entities.get(&(6, 64, 4)),
                Some(horizon_client::containers::BlockEntity::Jukebox(j)) if j.record().is_none()
            ));
            assert!(
                game.dropped
                    .iter()
                    .any(|item| &*item.stack.item == "minecraft:music_disc_13")
            );
            assert_eq!(user.item_uses.load(SeqCst), 4);

            // ServerPlayerGameMode uses the state it read before useItemOn,
            // even when that method replaces the block before asking for empty use.
            let floor_lever = game.with_props(lever, &[("face", "floor")]).unwrap();
            let powered = game
                .with_props(floor_lever, &[("powered", "true")])
                .unwrap();
            let cobblestone = game
                .pack
                .assets
                .registry
                .default_state("minecraft:cobblestone")
                .unwrap();
            let replaced_hit = super::super::Hit {
                pos: [8, 64, 4],
                point: [8.5, 65.0, 4.5],
                ..hit
            };
            game.world.set(8, 63, 4, stone).unwrap();
            game.world.set(8, 64, 4, floor_lever).unwrap();
            *user.replace_with.lock().unwrap() = Some(cobblestone);
            *user.answer.lock().unwrap() = Some(Answer::TryWithEmptyHand);
            assert!(game.use_hand(Some(&replaced_hit)).unwrap());
            assert_eq!(game.world.block(8, 64, 4), powered);
            assert_eq!(user.item_uses.load(SeqCst), 4);

            assert_eq!(
                user.empty_clicks
                    .lock()
                    .unwrap()
                    .last()
                    .map(|(state, _)| *state),
                Some(floor_lever)
            );

            // Every supplied empty result replaces the lever; TRY is not retried.
            let mut item_uses = 4;
            for answer in [
                Answer::Success,
                Answer::SuccessServer,
                Answer::Consume,
                Answer::Pass,
                Answer::Fail,
                Answer::TryWithEmptyHand,
            ] {
                game.world.set(8, 64, 4, floor_lever).unwrap();
                *user.empty_answer.lock().unwrap() = Some(answer);
                let calls = user.empty_clicks.lock().unwrap().len();
                let before = game.swings_started;
                assert!(game.use_hand(Some(&replaced_hit)).unwrap());
                assert_eq!(
                    game.swings_started - before,
                    u32::from(answer != Answer::Consume)
                );
                assert_eq!(game.world.block(8, 64, 4), floor_lever);
                assert_eq!(user.empty_clicks.lock().unwrap().len(), calls + 1);
                if matches!(
                    answer,
                    Answer::Pass | Answer::Fail | Answer::TryWithEmptyHand
                ) {
                    item_uses += 1;
                }
                assert_eq!(user.item_uses.load(SeqCst), item_uses);
            }

            // The template's TRY reaches the part too; the off hand never does.
            *user.answer.lock().unwrap() = None;
            *user.empty_answer.lock().unwrap() = Some(Answer::Success);
            assert!(game.use_hand(Some(&replaced_hit)).unwrap());
            assert_eq!(game.world.block(8, 64, 4), floor_lever);
            *user.answer.lock().unwrap() = Some(Answer::TryWithEmptyHand);
            game.hand = Hand::Off;
            game.offhand = Some(horizon_client::items::ItemStack::new("minecraft:stick", 1));
            let calls = user.empty_clicks.lock().unwrap().len();
            assert!(game.use_hand(Some(&replaced_hit)).unwrap());
            assert_eq!(user.empty_clicks.lock().unwrap().len(), calls);
            item_uses += 1;
            assert_eq!(user.item_uses.load(SeqCst), item_uses);
            game.hand = Hand::Main;
            game.offhand = None;

            // Ore's item-method PASS must not be mistaken for TRY.
            let ore = game
                .pack
                .assets
                .registry
                .default_state("minecraft:redstone_ore")
                .unwrap();
            game.world.set(11, 64, 4, ore).unwrap();
            game.inventory[game.selected] =
                Some(horizon_client::items::ItemStack::new("minecraft:stone", 1));
            let ore_hit = super::super::Hit {
                pos: [11, 64, 4],
                point: [11.5, 65.0, 4.5],
                ..hit
            };
            *user.answer.lock().unwrap() = None;
            let calls = user.empty_clicks.lock().unwrap().len();
            assert!(game.use_hand(Some(&ore_hit)).unwrap());
            assert_eq!(user.empty_clicks.lock().unwrap().len(), calls);
            item_uses += 1;
            assert_eq!(user.item_uses.load(SeqCst), item_uses);
            assert_eq!(
                game.world.block(11, 64, 4),
                game.with_props(ore, &[("lit", "true")]).unwrap()
            );
            *user.answer.lock().unwrap() = Some(Answer::TryWithEmptyHand);
            game.inventory[game.selected] =
                Some(horizon_client::items::ItemStack::new("minecraft:stick", 1));

            // The hook precedes the pot's wobble and the bookshelf's removal.
            let pot = game
                .pack
                .assets
                .registry
                .default_state("minecraft:decorated_pot")
                .unwrap();
            game.world.set(10, 64, 4, pot).unwrap();
            let pot_hit = super::super::Hit {
                pos: [10, 64, 4],
                point: [10.5, 65.0, 4.5],
                ..hit
            };
            assert!(game.use_hand(Some(&pot_hit)).unwrap());
            assert!(!game.be_anims.pots.contains_key(&pot_hit.pos));
            *user.empty_answer.lock().unwrap() = None;
            assert!(game.use_hand(Some(&pot_hit)).unwrap());
            assert!(game.be_anims.pots.contains_key(&pot_hit.pos));
            let shelf = game
                .with_props(
                    game.pack
                        .assets
                        .registry
                        .default_state("minecraft:chiseled_bookshelf")
                        .unwrap(),
                    &[("facing", "north"), ("slot_0_occupied", "true")],
                )
                .unwrap();
            game.world.set(9, 64, 4, shelf).unwrap();
            let mut books = Box::<horizon_client::containers::ChiseledBookshelf>::default();
            books.items[0] = Some(horizon_client::items::ItemStack::new("minecraft:book", 1));
            game.world.block_entities.insert(
                (9, 64, 4),
                horizon_client::containers::BlockEntity::ChiseledBookshelf(books),
            );
            let shelf_hit = super::super::Hit {
                pos: [9, 64, 4],
                face: [0, 0, -1],
                point: [9.75, 64.75, 4.0],
                inside: false,
            };
            *user.empty_answer.lock().unwrap() = Some(Answer::Success);
            assert!(game.use_hand(Some(&shelf_hit)).unwrap());
            assert!(matches!(
                game.world.block_entities.get(&(9, 64, 4)),
                Some(horizon_client::containers::BlockEntity::ChiseledBookshelf(b)) if b.items[0].is_some()
            ));
            *user.empty_answer.lock().unwrap() = None;
            assert!(game.use_hand(Some(&shelf_hit)).unwrap());
            assert!(matches!(
                game.world.block_entities.get(&(9, 64, 4)),
                Some(horizon_client::containers::BlockEntity::ChiseledBookshelf(b)) if b.items[0].is_none()
            ));

            // The real guest packet reaches empty use with the guest's UUID.
            game.world.set(0, 64, 4, lever).unwrap();
            {
                let value = Some(horizon_client::items::ItemStack::new("minecraft:stick", 1));
                game.lan
                    .as_mut()
                    .unwrap()
                    .hub
                    .guests
                    .update(0, |g| g.inventory[0] = value);
            }
            *user.answer.lock().unwrap() = Some(Answer::TryWithEmptyHand);
            *user.empty_answer.lock().unwrap() = Some(Answer::Success);
            game.lan_guest_packet(
                12,
                play::Serverbound::UseItemOn(play::UseItemOn {
                    hand: 0,
                    pos: hit.pos,
                    face: 1,
                    cursor: [0.5, 1.0, 0.5],
                    inside: false,
                    world_border: false,
                    sequence: 1,
                }),
            );
            assert_eq!(user.clicks.lock().unwrap().last(), Some(&(12, Hand::Main)));
            assert_eq!(user.empty_clicks.lock().unwrap().last(), Some(&(lever, 12)));
            assert_eq!(user.item_uses.load(SeqCst), item_uses);
            assert_eq!(game.world.block(0, 64, 4), lever);

            // A delegating Part's food write precedes vanilla's canEat check.
            let cake = game
                .pack
                .assets
                .registry
                .default_state("minecraft:cake")
                .unwrap();
            let bitten = game.with_props(cake, &[("bites", "1")]).unwrap();
            *user.empty_answer.lock().unwrap() = None;
            for (food_write, expected, food, item_calls) in [
                (None, bitten, 12, item_uses),
                (Some(20), cake, 20, item_uses + 1),
            ] {
                game.world.set(0, 64, 4, cake).unwrap();
                game.lan.as_mut().unwrap().hub.guests.update(0, |guest| {
                    guest.game_mode = 0;
                    guest.food = 10;
                });
                *user.empty_food.lock().unwrap() = food_write;
                game.lan_guest_packet(
                    12,
                    play::Serverbound::UseItemOn(play::UseItemOn {
                        hand: 0,
                        pos: hit.pos,
                        face: 1,
                        cursor: [0.5, 1.0, 0.5],
                        inside: false,
                        world_border: false,
                        sequence: 2,
                    }),
                );
                assert_eq!(game.world.block(0, 64, 4), expected);
                assert_eq!(game.lan.as_ref().unwrap().hub.guests[0].food, food);
                assert_eq!(user.item_uses.load(SeqCst), item_calls);
            }
            {
                let value = 1;
                game.lan
                    .as_mut()
                    .unwrap()
                    .hub
                    .guests
                    .update(0, |guest| guest.game_mode = value);
            }
            game.world.set(0, 64, 4, stone).unwrap();
            game.lan_guest_packet(
                12,
                play::Serverbound::PickItemFromBlock(play::PickItemFromBlock {
                    pos: [0, 64, 0],
                    include_data: true,
                }),
            );
            let guest = &game.lan.as_ref().unwrap().hub.guests[0];
            assert_eq!(
                &*guest.inventory[guest.selected].as_ref().unwrap().item,
                "minecraft:diamond"
            );
            game.lan_guest_packet(
                12,
                play::Serverbound::PickItemFromBlock(play::PickItemFromBlock {
                    pos: [0, 64, 0],
                    include_data: false,
                }),
            );
            let guest = &game.lan.as_ref().unwrap().hub.guests[0];
            assert_eq!(
                &*guest.inventory[guest.selected].as_ref().unwrap().item,
                "minecraft:stone"
            );
            game.lan_guest_packet(
                12,
                play::Serverbound::PickItemFromBlock(play::PickItemFromBlock {
                    pos: [1, 64, 0],
                    include_data: true,
                }),
            );
            let guest = &game.lan.as_ref().unwrap().hub.guests[0];
            assert_eq!(
                &*guest.inventory[guest.selected].as_ref().unwrap().item,
                "minecraft:wheat_seeds"
            );
            assert_eq!(
                *seen.lock().unwrap(),
                [
                    (true, 12, Some(mod_api::GameMode::Creative)),
                    (false, 12, Some(mod_api::GameMode::Creative)),
                ]
            );

            // A second guest runs as its own acting player and per-player stack,
            // while declining falls back to the block's vanilla clone stack.
            let (tx13, _rx13) = std::sync::mpsc::channel();
            let mut guest13 = Guest::new(
                Joined {
                    conn: 13,
                    uuid: 13,
                    name: "guest13".into(),
                    properties: Vec::new(),
                    info: ClientInformation::new(8),
                    brand: String::new(),
                    sender: PlayerSender::new(tx13, Arc::new(AtomicUsize::new(0))),
                    latency: Arc::new(AtomicI32::new(0)),
                    address: "127.0.0.1:2".parse().unwrap(),
                    expected: false,
                },
                13,
                [0.5, 64.0, 2.0],
                10,
            );
            guest13.placed = true;
            guest13.game_mode = 1;
            game.lan.as_mut().unwrap().hub.guests.push(guest13);
            game.lan_guest_packet(
                13,
                play::Serverbound::PickItemFromBlock(play::PickItemFromBlock {
                    pos: [0, 64, 0],
                    include_data: true,
                }),
            );
            let guest13 = &game.lan.as_ref().unwrap().hub.guests[1];
            assert_eq!(
                &*guest13.inventory[guest13.selected].as_ref().unwrap().item,
                "minecraft:emerald"
            );
            game.lan_guest_packet(
                13,
                play::Serverbound::PickItemFromBlock(play::PickItemFromBlock {
                    pos: [0, 64, 0],
                    include_data: false,
                }),
            );
            let guest13 = &game.lan.as_ref().unwrap().hub.guests[1];
            assert_eq!(
                &*guest13.inventory[guest13.selected].as_ref().unwrap().item,
                "minecraft:stone"
            );

            // addBlockDataToItem runs on the part's item: a chest picked with
            // its data gives the part's diamond carrying the chest's contents.
            game.world.set(3, 64, 0, chest).unwrap();
            let mut slots = vec![None; 27];
            slots[0] = Some(horizon_client::items::ItemStack::new("minecraft:apple", 2));
            game.world.block_entities.insert(
                (3, 64, 0),
                horizon_client::containers::BlockEntity::Chest(slots),
            );
            game.lan_guest_packet(
                12,
                play::Serverbound::PickItemFromBlock(play::PickItemFromBlock {
                    pos: [3, 64, 0],
                    include_data: true,
                }),
            );
            let guest = &game.lan.as_ref().unwrap().hub.guests[0];
            let picked = guest.inventory[guest.selected].as_ref().unwrap();
            assert_eq!(&*picked.item, "minecraft:diamond");
            let Some(horizon_core::nbt::Tag::Compound(components)) =
                horizon_client::item_data::encode_components(picked)
            else {
                panic!("the chest's data is on the diamond");
            };
            assert!(components.contains_key(&"minecraft:container".into()));
            assert_eq!(
                *seen.lock().unwrap(),
                [
                    (true, 12, Some(mod_api::GameMode::Creative)),
                    (false, 12, Some(mod_api::GameMode::Creative)),
                    (true, 13, Some(mod_api::GameMode::Creative)),
                    (false, 13, Some(mod_api::GameMode::Creative)),
                    (true, 12, Some(mod_api::GameMode::Creative)),
                ]
            );

            let hive = game
                .pack
                .assets
                .registry
                .default_state("minecraft:beehive")
                .unwrap();
            let hive = game.with_props(hive, &[("honey_level", "1")]).unwrap();
            game.world.set(2, 64, 0, hive).unwrap();
            game.world.block_entities.insert(
                (2, 64, 0),
                horizon_client::containers::BlockEntity::Beehive(Box::default()),
            );
            game.creative = true;
            game.break_block([2, 64, 0]).unwrap();
            assert!(
                game.dropped
                    .iter()
                    .any(|item| &*item.stack.item == "minecraft:beehive")
            );
            assert_eq!(
                *seen.lock().unwrap(),
                [
                    (true, 12, Some(mod_api::GameMode::Creative)),
                    (false, 12, Some(mod_api::GameMode::Creative)),
                    (true, 13, Some(mod_api::GameMode::Creative)),
                    (false, 13, Some(mod_api::GameMode::Creative)),
                    (true, 12, Some(mod_api::GameMode::Creative)),
                ]
            );

            // When no requesting player can be resolved, the part is not called
            // and vanilla's clone item is kept.
            game.native_lifecycle = Default::default();
            game.lan_guest_packet(
                12,
                play::Serverbound::PickItemFromBlock(play::PickItemFromBlock {
                    pos: [0, 64, 0],
                    include_data: true,
                }),
            );
            let guest = &game.lan.as_ref().unwrap().hub.guests[0];
            assert_eq!(
                &*guest.inventory[guest.selected].as_ref().unwrap().item,
                "minecraft:stone"
            );
            assert_eq!(seen.lock().unwrap().len(), 5);
        })
    });
}

#[test]
#[ignore = "daily"]
fn block_part_use_item_on_consumes_once() {
    use mod_api::{self, Hooks, ServerHost, UseItemOnEvent};
    use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};

    #[derive(Clone)]
    struct BlockUse(Arc<AtomicUsize>);
    #[mod_api::horizon_part]
    impl BlockPart for BlockUse {
        fn use_item_on(
            &self,
            _: &mut dyn ServerHost,
            _: &mut UseItemOnEvent<'_>,
        ) -> Option<Answer> {
            self.0.fetch_add(1, SeqCst);
            Some(Answer::Success)
        }
    }
    #[mod_api::__subscriptions]
    impl Hooks for BlockUse {
        fn register(&self, r: &mut dyn Registrar, _: &mod_api::RegistrationContext) {
            let block_key = r.block_key("minecraft:lever");
            r.block_part(block_key, self.clone());
        }
    }
    let calls = Arc::new(AtomicUsize::new(0));
    let mods: mod_api::Mods = vec![mod_api::ModEntry::new(
        "block_use",
        Box::new(BlockUse(calls.clone())),
    )]
    .into();
    crate::game::api_values::install_parts(&mods).unwrap();
    mod_platform::testing::with_mods(mods, || {
        with_game(|game| {
            game.options.dedicated = Some(Vec::new());
            game.world
                .chunks
                .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
            let registry = &game.pack.assets.registry;
            let stone = registry.default_state("minecraft:stone").unwrap();
            let lever = game
                .with_props(
                    registry.default_state("minecraft:lever").unwrap(),
                    &[("face", "floor")],
                )
                .unwrap();
            game.world.set(0, 63, 4, stone).unwrap();
            game.world.set(0, 64, 4, lever).unwrap();
            let hit = super::super::Hit {
                pos: [0, 64, 4],
                face: [0, 1, 0],
                point: [0.5, 65.0, 4.5],
                inside: false,
            };
            assert!(game.use_hand(Some(&hit)).unwrap());
            assert_eq!(game.world.block(0, 64, 4), lever);
            assert_eq!(calls.load(SeqCst), 1);
        });
    });
}

/// `Minecraft.startUseItem` stops at a block that took the click. A client can't run a
/// `BlockPart`, so it goes on to the held item and the off hand, and the server ends the click.
#[test]
#[ignore = "daily"]
fn a_click_a_block_part_took_places_nothing_from_the_off_hand() {
    use horizon_client::items::ItemStack;
    use horizon_client::lan::{Joined, PlayerSender, guest::Guest};
    use horizon_protocol::packets::{
        configuration::ClientInformation,
        play::{self, Serverbound as S},
    };
    use mod_api::{self, Hooks, ServerHost, UseWithoutItemEvent};
    use std::sync::atomic::{AtomicI32, AtomicUsize, Ordering::SeqCst};

    #[derive(Clone)]
    struct Machine(Arc<AtomicUsize>);
    #[mod_api::horizon_part]
    impl BlockPart for Machine {
        fn use_without_item(
            &self,
            _: &mut dyn ServerHost,
            _: &mut UseWithoutItemEvent<'_>,
        ) -> Option<Answer> {
            self.0.fetch_add(1, SeqCst);
            Some(Answer::Success)
        }
    }
    #[mod_api::__subscriptions]
    impl Hooks for Machine {
        fn register(&self, r: &mut dyn Registrar, _: &mod_api::RegistrationContext) {
            let block_key = r.block_key("minecraft:iron_block");
            r.block_part(block_key, self.clone());
        }
    }
    let uses = Arc::new(AtomicUsize::new(0));
    let mods: mod_api::Mods = vec![mod_api::ModEntry::new(
        "machine",
        Box::new(Machine(uses.clone())),
    )]
    .into();
    crate::game::api_values::install_parts(&mods).unwrap();
    mod_platform::testing::with_mods(mods, || {
        with_game(|game| {
            game.world
                .chunks
                .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
            let state = |name| game.pack.assets.registry.default_state(name).unwrap();
            let (machine, stone, dirt) = (
                state("minecraft:iron_block"),
                state("minecraft:stone"),
                state("minecraft:dirt"),
            );
            game.world.set(0, 64, 4, machine).unwrap();
            game.world.set(4, 64, 4, stone).unwrap();
            super::host_action_test(game, "taken-click-test", 2);
            let (tx, rx) = std::sync::mpsc::channel();
            let joined = Joined {
                conn: 12,
                uuid: 12,
                name: "guest12".into(),
                properties: Vec::new(),
                info: ClientInformation::new(8),
                brand: String::new(),
                sender: PlayerSender::new(tx, Arc::new(AtomicUsize::new(0))),
                latency: Arc::new(AtomicI32::new(0)),
                address: "127.0.0.1:1".parse().unwrap(),
                expected: false,
            };
            let mut guest = Guest::new(joined, 12, [2.5, 64.0, 2.5], 10);
            guest.dimension = game.dim.id().into();
            (guest.placed, guest.loaded) = (true, true);
            guest.offhand = Some(ItemStack::new("minecraft:dirt", 8));
            game.lan.as_mut().unwrap().hub.guests.push(guest);
            let use_on = |x: i32, hand, sequence| {
                S::UseItemOn(play::UseItemOn {
                    hand,
                    pos: [x, 64, 4],
                    face: 1,
                    cursor: [0.5, 1.0, 0.5],
                    inside: false,
                    world_border: false,
                    sequence,
                })
            };
            let dirt_left = |game: &crate::game::Game<'_>| {
                let guest = &game.lan.as_ref().unwrap().hub.guests[0];
                guest.offhand.as_ref().map(|stack| stack.count)
            };

            game.lan_guest_packet(12, use_on(0, 0, 1));
            game.lan_guest_packet(12, use_on(0, 1, 2));
            assert_eq!(uses.load(SeqCst), 1);
            assert!(game.world.is_air(game.world.block(0, 65, 4)));
            assert_eq!(dirt_left(game), Some(8));
            // What the client began to use by itself ends: it is told its flags again.
            let use_item = play::UseItem {
                hand: 1,
                sequence: 3,
                yaw: 0.0,
                pitch: 0.0,
            };
            let hub = &mut game.lan.as_mut().unwrap().hub;
            hub.guests.update(0, |g| g.sent_living = Some(0));
            game.lan_guest_packet(12, S::UseItem(use_item));
            let hub = &game.lan.as_ref().unwrap().hub;
            assert_eq!(hub.guests[0].sent_living, None);
            // A refused click tells nothing about a block out of reach.
            while rx.try_recv().is_ok() {}
            let mut far = use_on(0, 1, 4);
            if let S::UseItemOn(p) = &mut far {
                p.pos = [14, 64, 14];
            }
            game.lan_guest_packet(12, far);
            let told = rx.try_iter().any(|out| {
                let horizon_client::lan::Out::Packet(body) = out else {
                    return false;
                };
                let mut r = horizon_protocol::buf::Reader::new(&body);
                let id = r.varint().unwrap();
                matches!(
                    play::Clientbound::decode(id, r.rest()),
                    Ok(play::Clientbound::BlockUpdate(_))
                )
            });
            assert!(!told);

            // Another click of the same tick, on a block that takes none.
            game.lan_guest_packet(12, use_on(4, 0, 5));
            game.lan_guest_packet(12, use_on(4, 1, 6));
            assert_eq!(game.world.block(4, 65, 4), dirt);
            assert_eq!(dirt_left(game), Some(7));

            // The client's tick ended: the off hand's next packet is a click of its own.
            game.lan_guest_packet(12, use_on(0, 0, 7));
            let hub = &mut game.lan.as_mut().unwrap().hub;
            hub.client_tick_end(12, None);
            game.lan_guest_packet(12, use_on(0, 1, 8));
            assert_eq!(game.world.block(0, 65, 4), dirt);
            assert_eq!(uses.load(SeqCst), 2);
        });
    });
}

#[test]
#[ignore = "daily"]
fn replacing_empty_note_block_use_does_not_award_vanilla_stats() {
    use mod_api::{self, Hooks, ServerHost, UseWithoutItemEvent};
    use std::sync::atomic::{AtomicBool, Ordering::SeqCst};

    #[derive(Clone)]
    struct Replacement(Arc<AtomicBool>);
    #[mod_api::horizon_part]
    impl BlockPart for Replacement {
        fn use_without_item(
            &self,
            _: &mut dyn ServerHost,
            _: &mut UseWithoutItemEvent<'_>,
        ) -> Option<Answer> {
            self.0.load(SeqCst).then_some(Answer::Success)
        }
    }
    #[mod_api::__subscriptions]
    impl Hooks for Replacement {
        fn register(&self, r: &mut dyn Registrar, _: &mod_api::RegistrationContext) {
            let block_key = r.block_key("minecraft:note_block");
            r.block_part(block_key, self.clone());
        }
    }
    let replace = Arc::new(AtomicBool::new(true));
    let mods: mod_api::Mods = vec![mod_api::ModEntry::new(
        "empty_note_replacement",
        Box::new(Replacement(replace.clone())),
    )]
    .into();
    crate::game::api_values::install_parts(&mods).unwrap();
    mod_platform::testing::with_mods(mods, || {
        with_game(|game| {
            game.options.dedicated = Some(Vec::new());
            game.world
                .chunks
                .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
            let note = game
                .pack
                .assets
                .registry
                .default_state("minecraft:note_block")
                .unwrap();
            game.world.set(0, 64, 4, note).unwrap();
            let hit = super::super::Hit {
                pos: [0, 64, 4],
                face: [0, 1, 0],
                point: [0.5, 65.0, 4.5],
                inside: false,
            };
            assert!(game.use_hand(Some(&hit)).unwrap());
            assert_eq!(game.world.block(0, 64, 4), note);
            assert_eq!(game.stats.get("custom", "minecraft:tune_noteblock"), 0);

            // Delegating still runs the actual method and awards its stat.
            replace.store(false, SeqCst);
            assert!(game.use_hand(Some(&hit)).unwrap());
            assert_ne!(game.world.block(0, 64, 4), note);
            assert_eq!(game.stats.get("custom", "minecraft:tune_noteblock"), 1);
        });
    });
}

#[test]
#[ignore = "daily"]
fn fake_body_does_not_count_toward_sleep() {
    super::super::native_entity_refs::tests::with_game(|game| {
        game.player = Some(
            horizon_client::motion::PlayerMotion::new(
                game.motion,
                horizon_core::geometry::Vec3::ZERO,
            )
            .unwrap(),
        );
        game.lan_acting_fake = false;
        let real = game.sleep_counts();
        assert_eq!(real.0, 1);
        game.lan_acting_fake = true;
        assert_eq!(game.sleep_counts(), (0, 0, 0));
        game.lan_acting_fake = false;
        assert_eq!(game.sleep_counts(), real);
    });
}

/// `copyRespawnPosition` copies an Overworld forced point, not none; a
/// point with a block is left to its block check.
#[test]
fn respawn_copies_the_forced_point() {
    assert_eq!(
        copied_respawn_point(false, Some([12.5, 64.0, -3.5])),
        Some(Some([12, 64, -4]))
    );
    assert_eq!(copied_respawn_point(false, None), Some(None));
    assert_eq!(copied_respawn_point(true, Some([0.5, 64.0, 0.5])), None);
}

/// arismoko/horizon#4124: a STOP is measured from the START that named its block (`destroyPos`) —
/// an abort ends the dig the guest's button held but leaves that clock — and
/// breaks the block at 70 % of the dig, or the server finishes it alone from the same START.
/// A guest that reaches a block only at a jump's apex keeps its dig this way, and no other
/// block or new body inherits the clock.
#[test]
fn a_stop_after_a_fall_is_measured_from_the_starts_clock() {
    use super::{GuestPlay, Mining, StopDig, stop_dig};
    let pos = [12, 70, -5];
    let mut play = GuestPlay {
        digging: Some((pos, [0, 1, 0])),
        mining: Some(Mining {
            pos,
            progress: 0.5,
            per_tick: 0.0,
            ticks: 8,
        }),
        destroy_pos: Some(pos),
        dig_start: 1000,
        ..GuestPlay::default()
    };
    // The landing: the dig the button held is gone, the clock the START set is not.
    play.dig_ended();
    assert!(play.digging.is_none() && play.mining.is_none());
    // 13 ticks of 0.05: 65 % of the dig, so the server finishes it from tick 1000 itself.
    assert_eq!(
        stop_dig(&play, pos, false, 1012, 0.05),
        StopDig::Delay(1000)
    );
    // 16 ticks: 80 %, the STOP breaks the block outright.
    assert_eq!(stop_dig(&play, pos, false, 1015, 0.05), StopDig::Break);
    // A block the START did not name never gets the clock, and a broken one only its crack.
    assert_eq!(
        stop_dig(&play, [12, 71, -5], false, 1015, 0.05),
        StopDig::Other
    );
    assert_eq!(stop_dig(&play, pos, true, 1015, 0.05), StopDig::Gone);
    // A respawn's new ServerPlayerGameMode starts from no clock at all.
    play.destroy_pos = None;
    assert_eq!(stop_dig(&play, pos, false, 1015, 0.05), StopDig::Other);
}

/// arismoko/horizon#3684: a player shrunk to `minecraft:scale` 0.1 who stands 0.05 from a
/// wall has eyes 0.048 wide, which don't reach into it: they don't
/// suffocate there, as a full-sized player 0.3 from the wall doesn't.
#[test]
fn a_small_player_checks_only_the_blocks_at_their_small_eyes() {
    use horizon_client::mobs::suffocation::in_wall;
    // A wall of full cubes from x 206 on.
    let wall = |x: i32, _: i32, _: i32, eye: &horizon_core::geometry::Aabb| {
        x >= 206 && eye.max(horizon_core::geometry::Axis::X) > 206.0
    };
    let eyes = |at: [f64; 3], scale: f32| {
        let body = Pose::Standing.dimensions(scale);
        in_wall(
            body.width,
            [at[0], at[1] + f64::from(body.eye_height), at[2]],
            wall,
        )
    };
    assert!(!eyes([205.95, 100.0, 530.5], 0.1));
    assert!(eyes([205.95, 100.0, 530.5], 1.0));
    assert!(!eyes([205.7, 100.0, 530.5], 1.0));
}

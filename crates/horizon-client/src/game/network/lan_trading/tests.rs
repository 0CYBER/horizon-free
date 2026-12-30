use super::super::api_values::TryIntoApi;
use super::super::native_entity_refs::tests::with_game;
use super::super::native_merchant_refs::tests::{offer, spawn};
use super::*;
use crate::game::lan::LanSettings;
use horizon_client::{
    lan::{Joined, NetConfig, PlayerSender, guest::Guest, hub::HubConfig},
    merchant::{MerchantOffer, Trader},
};
use horizon_protocol::packets::configuration::ClientInformation;
use mod_api::ServerHost;
use std::sync::{
    Arc,
    atomic::{AtomicI32, AtomicUsize},
};

/// A hub with one guest (conn 12) trading with a farmer villager (mob 40)
/// at `level`; the guest's channel comes back with the villager.
fn open_trade(
    game: &mut Game<'_>,
    level: i32,
) -> (
    mod_api::MerchantRef,
    std::sync::mpsc::Receiver<horizon_client::lan::Out>,
    MerchantOffer,
) {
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
        default_game_mode: 0,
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
    let (tx, rx) = std::sync::mpsc::channel();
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
        [3.0, 64.0, 5.0],
        10,
    );
    guest.placed = true;
    game.lan.as_mut().unwrap().hub.guests.push(guest);

    let villager = spawn(game, 40, "minecraft:villager");
    game.mobs[0].extra.profession = horizon_client::mobs::villager::ProfessionState::from_index(5);
    let profession = "minecraft:farmer".to_owned();
    let first = offer("minecraft:wheat", "minecraft:emerald");
    game.mobs[0].extra.trade = Some(Box::new(Trader {
        offers: vec![first.clone()],
        ..Trader::default()
    }));
    game.mobs[0].extra.flag2 = true;
    let mut session = merchant::Session::new(vec![first.clone()], true);
    session.level = level;
    session.profession = profession;
    session.xp = 0;
    session.variant = "minecraft:plains".into();
    for id in
        merchant::Session::sequences_needed(&game.stations().trades, &session.profession, level)
    {
        let random = game.rand_sequences.lend(&id, game.level.seed);
        session.sequences.insert(id, random);
    }
    let gm = GuestMerchant {
        window: 3,
        state: 0,
        slots: [None, None, None],
        merchant: Box::new(MerchantState {
            session: Box::new(session),
            scroll: 0,
            dragging: false,
            focused: None,
            mob: Some(40),
            name: None,
        }),
        sent: vec![first.clone()],
        sent_level: level,
        sent_xp: 0,
    };
    game.lan
        .as_mut()
        .unwrap()
        .play
        .entry(12)
        .or_default()
        .merchant = Some(gm);
    (villager, rx, first)
}

fn merchant_slot<'a>(game: &'a mut Game<'_>) -> &'a mut Option<GuestMerchant> {
    &mut game
        .lan
        .as_mut()
        .unwrap()
        .play
        .get_mut(&12)
        .unwrap()
        .merchant
}

#[test]
#[ignore = "daily"]
fn changing_an_open_merchant_to_an_unknown_profession_closes_without_trading() {
    use horizon_core::nbt::Tag;
    with_game(|game| {
        let (_villager, rx, mut offer) = open_trade(game, 1);
        offer.uses = 3;
        {
            let gm = merchant_slot(game).as_mut().unwrap();
            gm.merchant.session.offers[0] = offer.clone();
            gm.merchant.session.xp = 17;
            gm.slots[1] = Some(ItemStack::new("minecraft:coal", 2));
        }
        game.lan.as_mut().unwrap().hub.guests.update(0, |g| {
            g.carried = Some(ItemStack::new("minecraft:apple", 3))
        });
        let wheat = ItemStack::new("minecraft:wheat", 1);
        game.lan
            .as_mut()
            .unwrap()
            .play
            .get_mut(&12)
            .unwrap()
            .merchant
            .as_mut()
            .unwrap()
            .slots[0] = Some(wheat);
        let mut tag = game
            .command_target_nbt(super::super::commands::Target::Mob(40))
            .unwrap();
        if let Tag::Compound(data) = &mut tag {
            data.insert(
                "VillagerData".into(),
                Tag::compound([
                    ("type", Tag::String("minecraft:plains".into())),
                    ("profession", Tag::String("example:engineer".into())),
                    ("level", Tag::Int(4)),
                ]),
            );
        }
        game.apply_entity_nbt(super::super::commands::Target::Mob(40), tag)
            .unwrap();
        assert!(game.lan.as_ref().unwrap().play[&12].merchant.is_none());
        game.lan_guest_packet(
            12,
            play::Serverbound::SelectTrade(play::SelectTrade { item: 0 }),
        );
        for input in [0, 1] {
            game.lan_guest_packet(
                12,
                play::Serverbound::ContainerClick(play::ContainerClick {
                    container: 3,
                    state: 0,
                    slot: 2,
                    button: 0,
                    input,
                    changed: vec![],
                    carried: None,
                }),
            );
        }
        assert_eq!(game.mobs[0].extra.profession.id(), "example:engineer");
        assert_eq!(game.mobs[0].extra.villager_level, 4);
        assert_eq!(game.mobs[0].extra.trade.as_ref().unwrap().xp, 17);
        assert!(rx.try_iter().any(|out| match out {
            horizon_client::lan::Out::Packet(body) => matches!(
                play::Clientbound::decode(body[0] as i32, &body[1..]),
                Ok(play::Clientbound::ContainerClose(_))
            ),
            _ => false,
        }));
        assert_eq!(game.missing_professions.len(), 1);
        let tag = horizon_client::entity_nbt::mob_to_nbt(
            &game.mobs[0],
            [0; 4],
            None,
            Some(&game.pack.assets.registry),
            |_| None,
        );
        game.apply_entity_nbt(super::super::commands::Target::Mob(40), tag)
            .unwrap();
        assert_eq!(game.missing_professions.len(), 1);
        let second = spawn(game, 41, "minecraft:villager");
        let mut tag = horizon_client::entity_nbt::mob_to_nbt(
            &game.mobs[1],
            [0; 4],
            None,
            Some(&game.pack.assets.registry),
            |_| None,
        );
        if let Tag::Compound(data) = &mut tag {
            data.insert(
                "VillagerData".into(),
                Tag::compound([
                    ("type", Tag::String("minecraft:plains".into())),
                    ("profession", Tag::String("example:engineer".into())),
                    ("level", Tag::Int(1)),
                ]),
            );
        }
        game.apply_entity_nbt(
            super::super::commands::Target::Mob(second.entity().id()),
            tag.clone(),
        )
        .unwrap();
        assert_eq!(game.missing_professions.len(), 1);
        game.missing_professions.clear();
        game.apply_entity_nbt(
            super::super::commands::Target::Mob(second.entity().id()),
            tag,
        )
        .unwrap();
        assert_eq!(game.missing_professions.len(), 1);
        assert_eq!(
            game.mobs[0].extra.trade.as_ref().unwrap().offers,
            vec![offer]
        );
        let inventory = &game.lan.as_ref().unwrap().hub.guests[0].inventory;
        for (id, count) in [
            ("minecraft:wheat", 1),
            ("minecraft:coal", 2),
            ("minecraft:apple", 3),
        ] {
            assert_eq!(
                inventory
                    .iter()
                    .flatten()
                    .filter(|s| &*s.item == id)
                    .map(|s| s.count)
                    .sum::<u32>(),
                count
            );
        }
    });
}

#[test]
#[ignore = "daily"]
fn explicit_nbt_offers_and_xp_override_the_live_trade() {
    use horizon_core::nbt::Tag;
    with_game(|game| {
        let (_, _, _) = open_trade(game, 1);
        let session = &mut game
            .lan
            .as_mut()
            .unwrap()
            .play
            .get_mut(&12)
            .unwrap()
            .merchant
            .as_mut()
            .unwrap()
            .merchant
            .session;
        session.offers[0].uses = 3;
        session.xp = 17;
        let target = super::super::commands::Target::Mob(40);
        let old = game.command_target_nbt(target).unwrap();
        let replacement = offer("minecraft:coal", "minecraft:diamond");
        let patch = Tag::compound([
            (
                "VillagerData",
                Tag::compound([
                    ("profession", Tag::String("example:engineer".into())),
                    ("level", Tag::Int(4)),
                ]),
            ),
            (
                "Offers",
                horizon_client::entity_nbt::offers_to_nbt(std::slice::from_ref(&replacement)),
            ),
            ("Xp", Tag::Int(9)),
        ]);
        game.apply_entity_nbt(target, horizon_client::data_cmd::merged(&old, &patch))
            .unwrap();
        let trade = game.mobs[0].extra.trade.as_ref().unwrap();
        assert_eq!(trade.offers, vec![replacement]);
        assert_eq!(trade.xp, 9);
        assert_eq!(game.mobs[0].extra.villager_level, 4);
    });
}

#[test]
#[ignore = "daily"]
fn a_merchant_edit_reaches_the_guest_trading_with_it() {
    with_game(|game| {
        let (villager, rx, first) = open_trade(game, 1);

        // MerchantOffers packets the guest was sent since last asked.
        let offers = u8::try_from(horizon_protocol::ids::play::clientbound::MERCHANT_OFFERS);
        let sent_offers = || {
            let mut n = 0;
            while let Ok(out) = rx.try_recv() {
                let bodies = match out {
                    horizon_client::lan::Out::Packet(body) => vec![body],
                    horizon_client::lan::Out::Packets(bodies) => bodies,
                    _ => Vec::new(),
                };
                n += bodies
                    .iter()
                    .filter(|b| b.first() == offers.as_ref().ok())
                    .count();
            }
            n
        };
        sent_offers();
        let player = villager.trading_player(game).unwrap();
        assert_eq!(player.uuid(), 12);
        let second = offer("minecraft:coal", "minecraft:diamond");
        assert!(
            villager
                .add_offer(game, second.try_into_api().unwrap())
                .unwrap()
        );
        assert_eq!(sent_offers(), 1);
        let mut changed = first.clone();
        changed.uses = 9;
        assert!(
            villager
                .set_offer(game, 0, changed.try_into_api().unwrap())
                .unwrap()
        );
        assert!(villager.set_xp(game, 40));
        assert!(villager.set_level(game, 3));
        // The profession cannot change under an open screen.
        assert!(!villager.set_profession(game, "minecraft:cleric"));
        assert!(
            !villager
                .set_offer(game, 7, changed.try_into_api().unwrap())
                .unwrap()
        );
        assert_eq!(sent_offers(), 3);
        // The mob and the open screen have the one list of offers, as in vanilla.
        let live = vec![changed.clone(), second.clone()];
        assert_eq!(game.mobs[0].extra.trade.as_ref().unwrap().offers, live);
        assert_eq!(villager.offers(game), Some(live.try_into_api().unwrap()));
        assert_eq!(villager.xp(game), Some(40));
        assert_eq!(villager.level(game), Some(3));
        {
            let gm = game.lan.as_ref().unwrap().play[&12]
                .merchant
                .as_ref()
                .unwrap();
            assert_eq!(gm.sent, live);
            assert_eq!(gm.sent_level, 3);
            assert_eq!(gm.merchant.session.offers, live);
        }
        assert!(villager.remove_offer(game, 1));
        let gm = game.lan.as_ref().unwrap().play[&12]
            .merchant
            .as_ref()
            .unwrap();
        assert_eq!(gm.sent, vec![changed.clone()]);
        assert_eq!(sent_offers(), 1);

        // Closing the screen gives the mob the edited trades.
        let mut gm = merchant_slot(game).take().unwrap();
        game.merchant_closed(&mut gm.merchant);
        let trade = game.mobs[0].extra.trade.as_ref().unwrap();
        assert_eq!((trade.offers.clone(), trade.xp), (vec![changed], 40));
        assert_eq!(game.mobs[0].extra.villager_level, 3);
        assert_eq!(villager.trading_player(game), None);
    });
}

#[test]
#[ignore = "daily"]
fn a_lowered_level_still_levels_up_with_the_next_trade_set() {
    with_game(|game| {
        let (villager, _rx, first) = open_trade(game, 3);
        let before = game.lan_trade_session(12).unwrap().sequences.len();
        assert_eq!(before, 2, "levels 4 and 5 were lent");
        assert!(villager.set_level(game, 1));
        assert!(villager.set_xp(game, 5));
        assert_eq!(game.lan_trade_session(12).unwrap().sequences.len(), 4);
        // The trade makes 12 experience: past level 1's 10, so level 2 is rolled.
        let mut gm = merchant_slot(game).take().unwrap();
        let items = game.items();
        let trade_env = merchant::TradeEnv {
            trades: &game.stations().trades,
            enchantments: &game.stations().enchantments,
            maps: None,
        };
        let session = &mut gm.merchant.session;
        session.origin = [0.0; 3];
        assert!(session.notify_trade(0, Some(&trade_env), items));
        assert_eq!(session.level, 2);
        assert!(session.offers.len() > 1, "level 2 offers were added");
        assert_eq!(session.offers[0].uses, first.uses + 1);
        game.lan
            .as_mut()
            .unwrap()
            .play
            .get_mut(&12)
            .unwrap()
            .merchant = Some(gm);
        // Level 7: nothing more to lend, and no further level-up.
        assert!(villager.set_level(game, 7));
        assert_eq!(villager.level(game), Some(7));
        assert!(game.lan_trade_session(12).unwrap().sequences.is_empty());
        assert!(villager.set_level(game, i32::MAX));
        assert_eq!(villager.level(game), Some(i32::MAX));
        assert!(game.lan_trade_session(12).unwrap().sequences.is_empty());
    });
}

#[test]
#[ignore = "daily"]
fn a_type_change_reaches_the_open_session_before_a_level_up() {
    with_game(|game| {
        let (villager, _rx, _) = open_trade(game, 4);
        assert!(villager.set_villager_type(game, "minecraft:swamp"));
        assert_eq!(
            game.lan_trade_session(12).unwrap().variant,
            "minecraft:swamp"
        );
        assert_eq!(game.mobs[0].extra.variant, 5);
        assert_eq!(
            villager.villager_type(game).as_deref(),
            Some("minecraft:swamp")
        );
    });
}

/// What the `trade_select` observer saw: the villager and offer index it
/// was told, and what the merchant handle answered inside the hook.
type Seen = Arc<std::sync::Mutex<Vec<(Option<u32>, usize, bool, bool)>>>;

#[test]
#[ignore = "daily"]
fn a_trade_hook_fired_by_a_real_select_can_write_the_open_trade() {
    use mod_api::{self, Hooks, TradeSelectEvent};
    struct Observer(Seen);
    #[mod_api::__subscriptions]
    impl Hooks for Observer {
        fn trade_select(&self, host: &mut dyn ServerHost, event: &mut TradeSelectEvent<'_>) {
            let merchant = event
                .villager
                .and_then(|id| host.entity(id))
                .and_then(|entity| host.merchant(entity));
            let wrote = merchant.is_some_and(|m| {
                m.add_offer(
                    host,
                    offer("minecraft:wheat", "minecraft:emerald")
                        .try_into_api()
                        .unwrap(),
                )
                .unwrap()
            });
            let player = merchant.is_some_and(|m| m.trading_player(host).is_some());
            self.0
                .lock()
                .unwrap()
                .push((event.villager, event.index, wrote, player));
        }
    }
    let seen = Seen::default();
    let mods: mod_api::Mods = vec![mod_api::ModEntry::new(
        "merchant-observer",
        Box::new(Observer(seen.clone())),
    )]
    .into();
    mod_platform::testing::with_mods(mods, || {
        with_game(|game| {
            let (villager, _rx, first) = open_trade(game, 1);
            let second = offer("minecraft:coal", "minecraft:diamond");
            assert!(
                villager
                    .add_offer(game, second.try_into_api().unwrap())
                    .unwrap()
            );
            game.lan_select_trade(12, 1);
            // The selected menu is restored before the hook, so its live
            // session and trading player are readable and writable there.
            let seen = seen.lock().unwrap();
            assert_eq!(seen.len(), 1);
            assert_eq!(seen[0], (Some(40), 1, true, true));
            assert_eq!(
                villager.offers(game),
                Some(
                    vec![first, second, offer("minecraft:wheat", "minecraft:emerald")]
                        .try_into_api()
                        .unwrap()
                )
            );
        });
    });
}

fn dead_trader(game: &mut Game<'_>, wheat: ItemStack) -> usize {
    let gm = merchant_slot(game).as_mut().unwrap();
    gm.slots[0] = Some(wheat);
    gm.slots[1] = Some(ItemStack::new("minecraft:coal", 2));
    let dimension = game.dim.id().to_owned();
    game.lan.as_mut().unwrap().hub.guests.update(0, |g| {
        g.dimension = dimension.into();
        g.carried = Some(ItemStack::new("minecraft:apple", 3));
        g.health = 0.0;
        g.dead = true;
    });
    game.dropped.len()
}

fn drops_since(game: &Game<'_>, since: usize) -> Vec<(String, u32)> {
    let mut ground: Vec<(String, u32)> = game
        .dropped
        .iter()
        .skip(since)
        .map(|e| (e.stack.item.to_string(), e.stack.count))
        .collect();
    ground.sort();
    ground
}

/// `MerchantMenu.removed` for a player who is not alive: the cursor stack and both
/// payment slots drop where it died, none goes back into its inventory.
#[test]
#[ignore = "daily"]
fn a_dead_traders_payment_and_cursor_drop_where_it_died() {
    with_game(|game| {
        let _ = open_trade(game, 1);
        let since = dead_trader(game, ItemStack::new("minecraft:wheat", 20));
        // The close a dead player's menu gets (the tick after its death, or its respawn).
        game.guest_close_menus_and_tell(12);
        assert!(game.lan.as_ref().unwrap().play[&12].merchant.is_none());
        let g = &game.lan.as_ref().unwrap().hub.guests[0];
        assert!(g.carried.is_none());
        assert!(g.inventory.iter().all(Option::is_none), "{:?}", g.inventory);
        let ground = drops_since(game, since);
        assert_eq!(
            ground,
            [
                ("minecraft:apple".to_owned(), 3),
                ("minecraft:coal".to_owned(), 2),
                ("minecraft:wheat".to_owned(), 20),
            ]
        );
    });
}

/// A held payment stays in the dead trader's custody through the close, as
/// `drop_inventory` keeps held stacks through the death; the other payment
/// slot and the cursor stack drop where it died.
#[test]
#[ignore = "daily"]
fn a_dead_traders_held_payment_stays_in_custody_while_the_rest_drops() {
    use horizon_core::provenance::{Actor, Loaded, Location, MintSource, Minted, Query, StackId};
    with_game(|game| {
        let _ = open_trade(game, 1);
        let dir = tempfile::tempdir().unwrap();
        let Loaded::Active(sink) = horizon_antidupe::load_from_server_toml(
            "[antidupe]\nenabled=true\nmode='quarantine'\nlog=''",
            dir.path(),
        ) else {
            panic!("expected quarantine ledger")
        };
        let mut wheat = ItemStack::new("minecraft:wheat", 20);
        wheat.stack_id = StackId::from_raw(sink.reserve(1).start);
        sink.minted(&Minted {
            tick: 0,
            id: wheat.stack_id,
            item: wheat.item.clone(),
            count: wheat.count,
            actor: Actor::Server,
            source: MintSource::Command,
            at: Location::PlayerSlot {
                player: 12,
                slot: 0,
            },
        });
        assert!(
            sink.query_as(0, &Query::Quarantine(wheat.stack_id), 1, Actor::Server)
                .lines[0]
                .ends_with("held.")
        );
        let wheat_id = wheat.stack_id.raw();
        game.lan
            .as_mut()
            .unwrap()
            .hub
            .set_provenance(Some(sink.clone()));
        let since = dead_trader(game, wheat);
        game.guest_close_menus_and_tell(12);
        assert!(game.lan.as_ref().unwrap().play[&12].merchant.is_none());
        let g = &game.lan.as_ref().unwrap().hub.guests[0];
        assert!(g.carried.is_none());
        let mut custody: Vec<u64> = g
            .inventory
            .iter()
            .chain([&g.carried])
            .flatten()
            .map(|s| s.stack_id.raw())
            .collect();
        custody.extend(g.retained_inputs.iter().map(|s| s.stack_id.raw()));
        assert_eq!(custody.iter().filter(|&&id| id == wheat_id).count(), 1);
        let ground = drops_since(game, since);
        assert_eq!(
            ground,
            [
                ("minecraft:apple".to_owned(), 3),
                ("minecraft:coal".to_owned(), 2),
            ]
        );
    });
}

/// The level-up's offers, the mod's own in their place: nothing of what was rolled is sold.
#[test]
#[ignore = "daily"]
fn a_level_ups_offers_are_the_mods_before_one_is_sold() {
    use mod_api::{Hooks, MerchantOffersRolledEvent, TradeWithVillagerEvent};
    struct Swapper(Arc<std::sync::Mutex<Vec<i32>>>);
    #[mod_api::__subscriptions]
    impl Hooks for Swapper {
        fn merchant_offers_rolled(
            &self,
            _: &mut dyn ServerHost,
            event: &mut MerchantOffersRolledEvent<'_>,
        ) {
            self.0.lock().unwrap().push(event.level);
            assert!(!event.offers.is_empty(), "a farmer's level 2 set");
            let mut mine = offer("minecraft:wheat", "minecraft:diamond");
            mine.base_cost_a.stack.count = 2;
            mine.special_price_diff = 0;
            *event.offers = vec![mine.try_into_api().unwrap()];
        }
        fn trade_with_villager(
            &self,
            _: &mut dyn ServerHost,
            event: &mut TradeWithVillagerEvent<'_>,
        ) {
            event.offer.max_uses = 99;
        }
    }
    let levels = Arc::new(std::sync::Mutex::new(Vec::new()));
    let swapper = Box::new(Swapper(levels.clone()));
    let mods: mod_api::Mods = vec![mod_api::ModEntry::new("swapper", swapper)].into();
    mod_platform::testing::with_mods(mods, || {
        with_game(|game| {
            let (_, _rx, first) = open_trade(game, 1);
            // A trade of 7 experience more is level 2, and leaves 2 of the wheat.
            game.mobs[0].extra.trade.as_mut().unwrap().xp = 5;
            // In the guest's reach, or a click closes the menu.
            game.mobs[0].position = horizon_core::geometry::Vec3::new(3.0, 64.0, 5.0);
            let paid = first.cost_a_count(game.items());
            let gm = merchant_slot(game).as_mut().unwrap();
            gm.slots[0] = Some(ItemStack::new("minecraft:wheat", paid as _));
            game.lan_select_trade(12, 0);
            game.lan.as_mut().unwrap().hub.guests.update(0, |g| {
                g.inventory[0] = None;
            });
            let gm = merchant_slot(game).as_mut().unwrap();
            assert_eq!(&*gm.slots[2].as_ref().unwrap().item, "minecraft:emerald");
            gm.slots[0].as_mut().unwrap().count += 2;
            assert!(levels.lock().unwrap().is_empty());
            game.lan_guest_packet(
                12,
                play::Serverbound::ContainerClick(play::ContainerClick {
                    container: 3,
                    state: 0,
                    slot: 2,
                    button: 0,
                    input: 0,
                    changed: vec![],
                    carried: None,
                }),
            );
            assert_eq!(*levels.lock().unwrap(), [2]);
            let offers = &game.mobs[0].extra.trade.as_ref().unwrap().offers;
            let results: Vec<&str> = offers.iter().map(|o| &*o.result.item).collect();
            assert_eq!(results, ["minecraft:emerald", "minecraft:diamond"]);
            assert_eq!(offers[0].max_uses, 99);
            let gm = merchant_slot(game).as_ref().unwrap();
            assert_eq!(gm.merchant.session.offers[0].max_uses, 99, "it stands");
            assert_eq!(gm.merchant.session.level, 2);
            assert!(!gm.merchant.session.unheard);
            assert_eq!(gm.slots[0].as_ref().unwrap().count, 2);
            assert_eq!(&*gm.slots[2].as_ref().unwrap().item, "minecraft:diamond");
            assert_eq!(gm.sent.len(), 2, "the guest sees the mod's offer");
        });
    });
}
